//! Rolling context window: what just happened on this computer, kept small
//! enough for the 2B model and long enough that "that tab", "that app" and
//! "tell him" still mean something many steps later.
//!
//! Clean-room implementation inspired by MiniSkydive (Apache-2.0) and
//! Freefall: a fast executor records commands, actions and screen changes
//! as they happen, while a slow pass (idle time, never in the way of acting)
//! verifies the task and compacts the oldest events into episodic memory.
//! No code was copied from either project; only those ideas are borrowed,
//! adapted to a local model with a 4096-token window instead of a cloud one.
//!
//! The assembled block has a hard token budget: it never overflows, however
//! much history or long-term memory recall is offered to it. Screen
//! observations are change-gated (an unchanged screen is counted, not
//! stored again) and only thumbnail metadata is kept, never pictures.
//! Anything that looks like a secret is refused, as in [`crate::memory`].

use crate::apps::AppUsage;
use crate::memory::{
    BoundaryDecision, boundary_guidance_block, decode_boundary_text, encode_boundary,
    looks_secret, prepare_boundary,
};
use crate::policy::{redact_fields, redact_text};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// File inside the memory folder, beside `memory.json`.
pub const FILE_NAME: &str = "context.json";
/// The local model's whole window (llama-server `-c 4096`).
pub const MODEL_TOKENS: usize = 4096;
/// Kept free for the system head, the person's words and the answer.
pub const RESERVED_TOKENS: usize = 384;
/// Most the context-plus-memory block may take in a prompt. With the screen
/// list (at most 90 rows) this leaves the 4096 window comfortably unfilled.
pub const DEFAULT_BUDGET: usize = 768;
/// Events kept verbatim; older ones are distilled into episodes.
pub const MAX_EVENTS: usize = 96;
/// Newest events compaction never touches.
pub const KEEP_RECENT: usize = 24;
/// Episodes kept; older ones merge into one.
pub const MAX_EPISODES: usize = 24;

const MAX_COMMAND_CHARS: usize = 300;
const MAX_ACTION_CHARS: usize = 160;
const MAX_OBSERVATION_CHARS: usize = 420;
const MAX_EPISODE_CHARS: usize = 480;

/// Conservative token estimate, no tokenizer needed: about four ASCII
/// characters per token, and one token per non-ASCII character (non-ASCII
/// scripts tokenize denser, so this errs on the safe side).
/// The budget is enforced against this measure, so the real prompt
/// is never larger than planned by more than the estimate's error.
pub fn approx_tokens(s: &str) -> usize {
    let mut tokens = 0usize;
    let mut run = 0usize; // current run of ASCII word characters
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            run += 1;
        } else {
            tokens += run.div_ceil(4);
            run = 0;
            if !c.is_whitespace() {
                tokens += 1;
            }
        }
    }
    tokens + run.div_ceil(4)
}

/// `s` cut down to at most `budget` approximate tokens.
pub fn fit_tokens(s: &str, budget: usize) -> String {
    if approx_tokens(s) <= budget {
        return s.to_string();
    }
    // Binary search the longest prefix that fits.
    let chars: Vec<char> = s.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let prefix: String = chars[..mid].iter().collect();
        if approx_tokens(&prefix) <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>().trim_end().to_string()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Current Unix time in seconds, for callers that checkpoint a plan.
pub fn now_secs() -> u64 {
    now()
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut(s: &str, most: usize) -> String {
    if s.chars().count() <= most {
        s.to_string()
    } else {
        s.chars().take(most).collect::<String>().trim_end().to_string()
    }
}

/// Text safe to keep: structurally redacted, tidied, bounded, and never a
/// secret that survived redaction.
fn clean(s: &str, most: usize) -> String {
    let s = cut(&tidy(&redact_text(s)), most);
    if looks_secret(&s) {
        "[not kept: it looked like a secret]".to_string()
    } else {
        s
    }
}

fn hash_of(parts: &[&str]) -> u64 {
    // FNV-1a: enough to tell whether the screen changed.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in parts {
        for b in part.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn words(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in s.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if w.chars().count() >= 2 && !out.iter().any(|x| x == w) {
            out.push(w.to_string());
        }
    }
    out
}

fn overlap(asked: &[String], text: &str) -> usize {
    let have = words(text);
    asked.iter().filter(|q| have.iter().any(|w| w == *q || (q.chars().count() >= 4 && w.starts_with(q.as_str())))).count()
}

/// What sort of thing happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    Command,
    Action,
    Observation,
    Answer,
    Task,
    Interrupt,
    /// A boundary/consent/verification choice the person made.
    Boundary,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Command => "asked",
            EventKind::Action => "did",
            EventKind::Observation => "saw",
            EventKind::Answer => "answered",
            EventKind::Task => "task",
            EventKind::Interrupt => "interrupted",
            EventKind::Boundary => "boundary",
        }
    }
    fn parse(s: &str) -> Option<EventKind> {
        match s {
            "asked" => Some(EventKind::Command),
            "did" => Some(EventKind::Action),
            "saw" => Some(EventKind::Observation),
            "answered" => Some(EventKind::Answer),
            "task" => Some(EventKind::Task),
            "interrupted" => Some(EventKind::Interrupt),
            "boundary" => Some(EventKind::Boundary),
            _ => None,
        }
    }
}

/// One thing that happened. Times are seconds since the Unix epoch.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub id: u64,
    pub at: u64,
    pub session: u64,
    pub kind: EventKind,
    pub text: String,
    /// Front app and window title, for observations.
    pub app: String,
    pub title: String,
}

/// Metadata about a screen thumbnail. The picture itself is never stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    /// Hash of the frame, from the host's change detection.
    pub hash: u64,
    pub bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Idle,
    Running,
    /// The sentence was not finished, or the slow verifier wants more.
    Waiting,
    /// Stopped or talked over; the goal and what was done are kept.
    Interrupted,
    Done,
    Failed,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskStatus::Idle => "idle",
            TaskStatus::Running => "running",
            TaskStatus::Waiting => "waiting",
            TaskStatus::Interrupted => "interrupted",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
        }
    }
    fn parse(s: &str) -> TaskStatus {
        match s {
            "running" => TaskStatus::Running,
            "waiting" => TaskStatus::Waiting,
            "interrupted" => TaskStatus::Interrupted,
            "done" => TaskStatus::Done,
            "failed" => TaskStatus::Failed,
            _ => TaskStatus::Idle,
        }
    }
}

/// The job in hand, pinned above the rolling events so it is never
/// compacted away while it still matters.
#[derive(Clone, Debug, PartialEq)]
pub struct TaskState {
    pub goal: String,
    pub status: TaskStatus,
    pub started: u64,
    pub updated: u64,
    /// What was done towards the goal, in a few words each.
    pub done: Vec<String>,
    /// What the person said when they interrupted, if anything.
    pub pending: String,
    pub note: String,
    /// Checkpoint of a multi-step plan, in order. Kept across a failure,
    /// an interruption and an app restart, so "continue" never repeats a
    /// step that already succeeded.
    pub steps: Vec<String>,
    /// Index of the next step to run (0-based). On failure it stays on the
    /// failed step; on success it advances past it.
    pub next: usize,
    /// Full structured plan checkpoint (subgoals, visible conditions, semantic
    /// verification evidence) when the task uses the goal planner.
    pub plan: Option<serde_json::Value>,
}

impl Default for TaskState {
    fn default() -> Self {
        TaskState { goal: String::new(), status: TaskStatus::Idle, started: 0, updated: 0, done: Vec::new(), pending: String::new(), note: String::new(), steps: Vec::new(), next: 0, plan: None }
    }
}

/// Oldest events, distilled into one short paragraph of episodic memory.
#[derive(Clone, Debug, PartialEq)]
pub struct Episode {
    pub from: u64,
    pub to: u64,
    pub events: usize,
    pub text: String,
}

/// The slow verifier's judgement on the task.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Done,
    Continue,
    Failed(String),
}

/// Slow work waiting for idle time. The fast executor only sets these;
/// [`Context::run_slow`] does the work when nothing is being acted on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SlowWork {
    pub compact: bool,
    pub verify: bool,
    pub persist: bool,
}

impl SlowWork {
    pub fn any(self) -> bool {
        self.compact || self.verify || self.persist
    }
}

/// What one slow pass did. `episodes` are newly distilled, for the caller
/// to also file into long-term memory as [`crate::memory::Kind::Episode`].
#[derive(Clone, Debug, Default)]
pub struct SlowReport {
    pub compacted: usize,
    pub episodes: Vec<Episode>,
    pub verdict: Option<Verdict>,
    pub saved: bool,
}

/// The rolling context window.
pub struct Context {
    folder: Option<PathBuf>,
    budget: usize,
    events: Vec<Event>,
    episodes: Vec<Episode>,
    task: TaskState,
    next_id: u64,
    session: u64,
    last_hash: u64,
    last_thumb_hash: u64,
    last_lines: Vec<String>,
    /// Lines already stored in some observation, so alternating screens
    /// do not store the same rows over and over.
    seen_lines: Vec<String>,
    last_app: String,
    last_title: String,
    /// Screens seen, including unchanged ones that were not stored.
    pub observations_seen: u64,
    /// Persisted snapshot of reusable approval grants (surface/always only).
    permissions: Value,
    /// Local per-app usage by stable app id (never sent anywhere).
    app_usage: BTreeMap<String, AppUsage>,
    dirty: bool,
    verify_pending: bool,
    new_episodes: Vec<Episode>,
}

impl Default for Context {
    fn default() -> Self {
        Context::new(DEFAULT_BUDGET)
    }
}

impl Context {
    /// In-memory only, until [`Context::open`] gives it a folder.
    pub fn new(budget: usize) -> Context {
        Context {
            folder: None,
            budget: budget.max(64),
            events: Vec::new(),
            episodes: Vec::new(),
            task: TaskState::default(),
            next_id: 1,
            session: 1,
            last_hash: 0,
            last_thumb_hash: 0,
            last_lines: Vec::new(),
            seen_lines: Vec::new(),
            last_app: String::new(),
            last_title: String::new(),
            observations_seen: 0,
            permissions: Value::Null,
            app_usage: BTreeMap::new(),
            dirty: false,
            verify_pending: false,
            new_episodes: Vec::new(),
        }
    }

    /// Open (creating if needed) the folder and restore the last session:
    /// events, episodes and the task come back, a task that was running
    /// when the app stopped comes back interrupted, never silently resumed.
    /// A corrupt file is an error rather than being silently overwritten.
    pub fn open(folder: &Path) -> Result<Context, String> {
        Self::open_with_budget(folder, DEFAULT_BUDGET)
    }

    pub fn open_with_budget(folder: &Path, budget: usize) -> Result<Context, String> {
        std::fs::create_dir_all(folder)
            .map_err(|e| format!("cannot make the context folder {}: {e}", folder.display()))?;
        let mut ctx = Context::new(budget);
        ctx.folder = Some(folder.to_path_buf());
        let path = folder.join(FILE_NAME);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ctx),
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        if raw.trim().is_empty() {
            return Ok(ctx);
        }
        let v: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("{} is not readable context: {e}", path.display()))?;
        ctx.session = v["session"].as_u64().unwrap_or(0) + 1;
        ctx.next_id = v["next_id"].as_u64().unwrap_or(1).max(1);
        ctx.observations_seen = v["observations_seen"].as_u64().unwrap_or(0);
        ctx.permissions = v.get("permissions").cloned().unwrap_or(Value::Null);
        if let Some(map) = v.get("app_usage").and_then(|u| u.as_object()) {
            for (id, item) in map {
                let id = id.trim();
                if id.is_empty() || id.chars().count() > 256 || looks_secret(id) {
                    continue;
                }
                let opens = item["opens_count"].as_u64().unwrap_or(0);
                let last = item["last_used"].as_u64().unwrap_or(0);
                if opens > 0 {
                    ctx.app_usage.insert(
                        id.to_string(),
                        AppUsage { opens_count: opens, last_used: last },
                    );
                }
            }
        }
        if let Some(list) = v["events"].as_array() {
            for item in list {
                let (Some(id), Some(kind), Some(text)) = (
                    item["id"].as_u64(),
                    item["kind"].as_str().and_then(EventKind::parse),
                    item["text"].as_str(),
                ) else {
                    continue;
                };
                if kind == EventKind::Boundary {
                    let Some(d) = decode_boundary_text(text, 0) else { continue };
                    if [&d.app, &d.title, &d.surface, &d.what, &d.choice]
                        .iter()
                        .any(|f| looks_secret(f))
                    {
                        continue;
                    }
                } else if looks_secret(text) {
                    continue; // never resurrect a secret, however it got in
                }
                ctx.events.push(Event {
                    id,
                    at: item["at"].as_u64().unwrap_or(0),
                    session: item["session"].as_u64().unwrap_or(0),
                    kind,
                    text: text.to_string(),
                    app: item["app"].as_str().unwrap_or("").to_string(),
                    title: item["title"].as_str().unwrap_or("").to_string(),
                });
                ctx.next_id = ctx.next_id.max(id + 1);
            }
        }
        if let Some(list) = v["episodes"].as_array() {
            for item in list {
                if let Some(text) = item["text"].as_str().filter(|t| !looks_secret(t)) {
                    ctx.episodes.push(Episode {
                        from: item["from"].as_u64().unwrap_or(0),
                        to: item["to"].as_u64().unwrap_or(0),
                        events: item["events"].as_u64().unwrap_or(0) as usize,
                        text: text.to_string(),
                    });
                }
            }
        }
        let t = &v["task"];
        let steps: Vec<String> = t["steps"].as_array().map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let next = (t["next"].as_u64().unwrap_or(0) as usize).min(steps.len());
        let plan = t.get("plan").filter(|p| !p.is_null()).cloned();
        ctx.task = TaskState {
            goal: t["goal"].as_str().unwrap_or("").to_string(),
            status: TaskStatus::parse(t["status"].as_str().unwrap_or("")),
            started: t["started"].as_u64().unwrap_or(0),
            updated: t["updated"].as_u64().unwrap_or(0),
            done: t["done"].as_array().map(|a| a.iter().filter_map(|d| d.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            pending: t["pending"].as_str().unwrap_or("").to_string(),
            note: t["note"].as_str().unwrap_or("").to_string(),
            steps,
            next,
            plan,
        };
        if matches!(ctx.task.status, TaskStatus::Running | TaskStatus::Waiting) {
            ctx.task.status = TaskStatus::Interrupted;
            ctx.task.note = "restored after a restart".to_string();
            ctx.dirty = true;
        }
        if let Some(last) = ctx.events.iter().rev().find(|e| e.kind == EventKind::Observation) {
            ctx.last_app = last.app.clone();
            ctx.last_title = last.title.clone();
        }
        ctx.compact_if_needed();
        Ok(ctx)
    }

    /// Take in events recorded before a folder was attached (the host
    /// assigns memory after the brain is built), keeping both histories.
    pub fn absorb(&mut self, other: Context) {
        for ep in other.episodes {
            if !self.episodes.contains(&ep) {
                self.episodes.push(ep);
            }
        }
        for mut e in other.events {
            e.id = self.next_id;
            self.next_id += 1;
            e.session = self.session;
            self.events.push(e);
        }
        if self.task.goal.is_empty() && !other.task.goal.is_empty() {
            self.task = other.task;
        }
        for (id, usage) in other.app_usage {
            let slot = self.app_usage.entry(id).or_default();
            slot.opens_count = slot.opens_count.saturating_add(usage.opens_count);
            slot.last_used = slot.last_used.max(usage.last_used);
        }
        self.observations_seen += other.observations_seen;
        self.dirty = true;
        self.compact_if_needed();
    }

    pub fn budget(&self) -> usize {
        self.budget
    }
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget.max(64);
    }
    pub fn session(&self) -> u64 {
        self.session
    }
    pub fn events(&self) -> &[Event] {
        &self.events
    }
    pub fn episodes(&self) -> &[Episode] {
        &self.episodes
    }
    pub fn task(&self) -> &TaskState {
        &self.task
    }
    /// Anything worth telling the model about earlier moments?
    pub fn has_prior(&self) -> bool {
        self.events.iter().any(|e| e.kind != EventKind::Boundary)
            || !self.episodes.is_empty()
            || !self.task.goal.is_empty()
    }
    pub fn path(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|f| f.join(FILE_NAME))
    }
    /// Approval-grant snapshot carried inside the persisted context.
    pub fn permission_snapshot(&self) -> Value {
        self.permissions.clone()
    }
    /// Update the approval-grant snapshot persisted with the context.
    pub fn set_permission_snapshot(&mut self, snapshot: Value) {
        if self.permissions != snapshot {
            self.permissions = snapshot;
            self.dirty = true;
        }
    }
    /// Record a successful open or choice pick for a stable app id at `now`
    /// (epoch seconds). Usage stays local in this context file.
    pub fn record_app_open(&mut self, id: &str, now: u64) {
        let id = id.trim();
        if id.is_empty() || id.chars().count() > 256 || looks_secret(id) {
            return;
        }
        let slot = self.app_usage.entry(id.to_string()).or_default();
        slot.record_open(now);
        self.dirty = true;
    }
    /// Alias for recording a user-confirmed app choice (same local frecency).
    pub fn record_app_choice(&mut self, id: &str, now: u64) {
        self.record_app_open(id, now);
    }
    /// Alias for recording a successful launch/use of an app.
    pub fn record_app_success(&mut self, id: &str, now: u64) {
        self.record_app_open(id, now);
    }
    /// Local usage map keyed by stable app id.
    pub fn app_usage(&self) -> &BTreeMap<String, AppUsage> {
        &self.app_usage
    }
    /// Decayed frecency for `id` at `now`; zero when never recorded.
    pub fn app_frecency(&self, id: &str, now: u64) -> f64 {
        self.app_usage
            .get(id.trim())
            .map(|usage| usage.frecency(now))
            .unwrap_or(0.0)
    }

    fn push(&mut self, at: u64, kind: EventKind, text: String, app: &str, title: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.events.push(Event { id, at, session: self.session, kind, text, app: app.to_string(), title: title.to_string() });
        self.dirty = true;
        self.compact_if_needed();
        id
    }

    // --- fast path: record as it happens, never wait on the model ---

    pub fn begin_task(&mut self, goal: &str) {
        self.begin_task_at(now(), goal);
    }

    /// A new goal, or the interrupted one picked up again when the person
    /// repeats it or says what they interrupted with.
    pub fn begin_task_at(&mut self, at: u64, goal: &str) -> bool {
        let goal = clean(goal, MAX_COMMAND_CHARS);
        if goal.is_empty() {
            return false;
        }
        // Resume an interrupted or failed task when the same goal is asked
        // again (or its pending "what the person wanted instead"). The
        // plan checkpoint survives, so completed steps are not repeated.
        let resumable = matches!(self.task.status, TaskStatus::Interrupted | TaskStatus::Failed | TaskStatus::Waiting);
        let resumed = resumable
            && (goal.eq_ignore_ascii_case(&self.task.goal) || goal.eq_ignore_ascii_case(&self.task.pending));
        if !resumed {
            self.task.done.clear();
            self.task.pending.clear();
            self.task.note.clear();
            self.task.steps.clear();
            self.task.next = 0;
            self.task.plan = None;
            self.task.started = at;
        } else {
            self.task.note = if self.task.steps.is_empty() { "resumed".to_string() } else { format!("resumed at step {}/{}", self.task.next + 1, self.task.steps.len()) };
        }
        self.task.goal = goal.clone();
        self.task.status = TaskStatus::Running;
        self.task.updated = at;
        self.dirty = true;
        let already = self.events.last().is_some_and(|e| e.kind == EventKind::Task && e.text == goal);
        if !already {
            self.push(at, EventKind::Task, goal, "", "");
        }
        resumed
    }

    /// Persist a full structured plan checkpoint with the plain step labels
    /// and exact next position. Never truncates the structured plan JSON.
    pub fn checkpoint_plan_at(&mut self, at: u64, goal: &str, steps: &[String], next: usize, plan: Option<serde_json::Value>) {
        if steps.is_empty() && plan.is_none() {
            return;
        }
        if self.task.goal.is_empty() {
            self.task.goal = clean(goal, MAX_COMMAND_CHARS);
        }
        self.task.steps = steps.iter().map(|s| clean(s, MAX_COMMAND_CHARS)).collect();
        self.task.next = next.min(self.task.steps.len());
        self.task.plan = plan;
        self.task.updated = at;
        self.dirty = true;
    }

    /// Checkpoint a multi-step plan. Returns the index to start at: the
    /// saved one when the same plan is resumed, else 0. Never moves the
    /// checkpoint backwards, so a retry or restart cannot redo done steps.
    pub fn plan_task_at(&mut self, at: u64, goal: &str, steps: &[String]) -> usize {
        if steps.is_empty() {
            return 0;
        }
        let same_goal = self.task.goal.eq_ignore_ascii_case(goal.trim());
        let same_steps = self.task.steps.len() == steps.len()
            && self.task.steps.iter().zip(steps).all(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()));
        if same_goal && same_steps && self.task.next <= steps.len() {
            self.task.updated = at;
            self.dirty = true;
            return self.task.next;
        }
        self.task.steps = steps.iter().map(|s| clean(s, MAX_COMMAND_CHARS)).collect();
        self.task.next = 0;
        self.task.updated = at;
        self.dirty = true;
        0
    }

    /// A plan step succeeded: advance the durable checkpoint past it.
    pub fn advance_step_at(&mut self, at: u64, index: usize) -> usize {
        let next = (index + 1).min(self.task.steps.len());
        if next > self.task.next {
            self.task.next = next;
        }
        self.task.updated = at;
        self.dirty = true;
        self.task.next
    }

    /// A plan step failed: keep the checkpoint on that step so "continue"
    /// retries exactly where it stopped.
    pub fn checkpoint_failed_at(&mut self, at: u64, index: usize, why: &str) -> usize {
        if !self.task.steps.is_empty() {
            self.task.next = index.min(self.task.steps.len());
            self.task.updated = at;
            self.task.note = clean(why, MAX_ACTION_CHARS);
            self.dirty = true;
        }
        self.task.next
    }

    /// Is there a saved plan with steps still to do?
    pub fn can_resume(&self) -> bool {
        !self.task.steps.is_empty()
            && self.task.next < self.task.steps.len()
            && matches!(self.task.status, TaskStatus::Interrupted | TaskStatus::Failed | TaskStatus::Waiting)
    }

    /// Steps still to do, in order, from the saved checkpoint.
    pub fn remaining_steps(&self) -> &[String] {
        let at = self.task.next.min(self.task.steps.len());
        &self.task.steps[at..]
    }

    pub fn finish_task(&mut self, status: TaskStatus, note: &str) {
        self.finish_task_at(now(), status, note);
    }

    pub fn finish_task_at(&mut self, at: u64, status: TaskStatus, note: &str) {
        if self.task.goal.is_empty() {
            return;
        }
        self.task.status = status;
        self.task.updated = at;
        if !note.is_empty() {
            self.task.note = clean(note, MAX_ACTION_CHARS);
        }
        if status != TaskStatus::Interrupted {
            self.task.pending.clear();
        }
        if status == TaskStatus::Done {
            self.task.next = self.task.steps.len();
        }
        self.verify_pending = true;
        self.dirty = true;
    }

    /// The person talked over the task, or stopped it. The goal and what
    /// was already done stay pinned; `said` is what they want instead.
    /// Returns true when something was actually running.
    pub fn barge_in(&mut self, said: &str) -> bool {
        self.barge_in_at(now(), said)
    }

    pub fn barge_in_at(&mut self, at: u64, said: &str) -> bool {
        let was_running = matches!(self.task.status, TaskStatus::Running | TaskStatus::Waiting);
        let said = clean(said, MAX_COMMAND_CHARS);
        if !self.task.goal.is_empty() {
            self.task.status = TaskStatus::Interrupted;
            self.task.updated = at;
            if !said.is_empty() {
                self.task.pending = said.clone();
            }
            let done = if self.task.done.is_empty() { "nothing yet".to_string() } else { self.task.done.join(", ") };
            let text = clean(
                &format!("{} (done before that: {done}){}", self.task.goal, if said.is_empty() { String::new() } else { format!("; person said instead: {said}") }),
                MAX_OBSERVATION_CHARS,
            );
            self.push(at, EventKind::Interrupt, text, "", "");
        } else if !said.is_empty() {
            self.task.pending = said;
        }
        self.dirty = true;
        was_running
    }

    /// Pick the interrupted task up: what the person asked for instead,
    /// or the goal itself. None when nothing is interrupted.
    pub fn resume_at(&mut self, at: u64) -> Option<String> {
        if self.task.status != TaskStatus::Interrupted {
            return None;
        }
        let next = if self.task.pending.is_empty() { self.task.goal.clone() } else { self.task.pending.clone() };
        self.task.status = TaskStatus::Running;
        self.task.updated = at;
        self.task.pending.clear();
        self.dirty = true;
        Some(next)
    }

    pub fn record_command(&mut self, text: &str) {
        self.record_command_at(now(), text);
    }
    pub fn record_command_at(&mut self, at: u64, text: &str) {
        let text = clean(text, MAX_COMMAND_CHARS);
        if text.is_empty() {
            return;
        }
        // The same words twice in a row are one command said twice.
        if self.events.last().is_some_and(|e| e.kind == EventKind::Command && e.text.eq_ignore_ascii_case(&text)) {
            return;
        }
        self.push(at, EventKind::Command, text, "", "");
    }

    pub fn record_action(&mut self, text: &str) {
        self.record_action_at(now(), text);
    }
    pub fn record_action_at(&mut self, at: u64, text: &str) {
        self.record_action_inner(at, text, &[]);
    }

    /// Record an action while supplying structured field metadata; values
    /// whose role is structurally sensitive (a password/secret/token role)
    /// are redacted before the action is kept.
    pub fn record_action_with_fields(&mut self, text: &str, fields: &[(&str, &str)]) {
        self.record_action_with_fields_at(now(), text, fields);
    }
    pub fn record_action_with_fields_at(&mut self, at: u64, text: &str, fields: &[(&str, &str)]) {
        self.record_action_inner(at, text, fields);
    }
    fn record_action_inner(&mut self, at: u64, text: &str, fields: &[(&str, &str)]) {
        let text = clean(&redact_fields(text, fields), MAX_ACTION_CHARS);
        if text.is_empty() {
            return;
        }
        if matches!(self.task.status, TaskStatus::Running | TaskStatus::Waiting | TaskStatus::Interrupted)
            && !self.task.done.contains(&text)
        {
            self.task.done.push(text.clone());
            if self.task.done.len() > 16 {
                self.task.done.remove(0);
            }
        }
        self.push(at, EventKind::Action, text, "", "");
    }

    pub fn record_answer_at(&mut self, at: u64, text: &str) {
        let text = clean(text, MAX_COMMAND_CHARS);
        if !text.is_empty() {
            self.push(at, EventKind::Answer, text, "", "");
        }
    }

    /// Record a boundary/consent/verification decision in the rolling
    /// context as a `Boundary` event (plain data, never an action filter).
    /// Uses `decision.at` when non-zero, else now. Returns the event id;
    /// secrets and empty `what`/`choice` are refused. The event is carried
    /// by the normal context save/load; use
    /// [`crate::memory::Memory::remember_boundary`] for the durable copy.
    pub fn record_boundary(&mut self, decision: &BoundaryDecision) -> Result<u64, String> {
        let at = if decision.at == 0 { now() } else { decision.at };
        self.record_boundary_at(at, decision)
    }

    /// Like [`Context::record_boundary`] with an explicit event time.
    pub fn record_boundary_at(&mut self, at: u64, decision: &BoundaryDecision) -> Result<u64, String> {
        let at = if at == 0 { now() } else { at };
        let d = prepare_boundary(decision, at)?;
        let app = clean(&d.app, 60);
        let title = clean(&d.title, 120);
        let text = cut(&encode_boundary(&d), MAX_OBSERVATION_CHARS);
        Ok(self.push(at, EventKind::Boundary, text, &app, &title))
    }

    /// Prior boundary choices recorded in this rolling context that match
    /// the current app/title/surface, as plain prompt data with the same
    /// data-only restriction as
    /// [`crate::memory::Memory::recall_boundaries`]. Matching uses only
    /// normalized generic surface keys and normalized app/title tokens, so
    /// there are no hardcoded site names or phrase lists. Empty when nothing
    /// matches. Only boundary events still in the rolling window are
    /// searched; long-term memory holds the durable record.
    pub fn recall_boundaries(
        &self,
        app: &str,
        title: &str,
        surface: &str,
        what: &str,
        max_chars: usize,
    ) -> String {
        let candidates: Vec<(u64, BoundaryDecision)> = self
            .events
            .iter()
            .filter(|e| e.kind == EventKind::Boundary)
            .filter_map(|e| decode_boundary_text(&e.text, e.at).map(|d| (e.id, d)))
            .collect();
        let (block, _) = boundary_guidance_block(candidates, app, title, surface, what, max_chars);
        block
    }

    /// A screen observation: front app, window title, the accessibility
    /// text, and thumbnail metadata when the host has a frame. Change-gated:
    /// an unchanged screen, or one where only a clock or badge moved, is
    /// counted and not stored. Returns true when it was stored. Only the
    /// lines that are new since the last observation are kept, so a tab
    /// title or a person's name survives without storing the whole tree.
    pub fn observe(&mut self, app: &str, title: &str, ax_text: &str, thumb: Option<Thumb>) -> bool {
        self.observe_at(now(), app, title, ax_text, thumb)
    }

    pub fn observe_at(&mut self, at: u64, app: &str, title: &str, ax_text: &str, thumb: Option<Thumb>) -> bool {
        self.observe_inner(at, app, title, ax_text, &[], thumb)
    }

    /// Like [`Context::observe`], with structured field metadata so values
    /// belonging to password/secret/token roles are redacted before being
    /// considered for storage.
    pub fn observe_with_fields(
        &mut self,
        app: &str,
        title: &str,
        ax_text: &str,
        fields: &[(&str, &str)],
        thumb: Option<Thumb>,
    ) -> bool {
        self.observe_with_fields_at(now(), app, title, ax_text, fields, thumb)
    }

    pub fn observe_with_fields_at(
        &mut self,
        at: u64,
        app: &str,
        title: &str,
        ax_text: &str,
        fields: &[(&str, &str)],
        thumb: Option<Thumb>,
    ) -> bool {
        self.observe_inner(at, app, title, ax_text, fields, thumb)
    }

    fn observe_inner(
        &mut self,
        at: u64,
        app: &str,
        title: &str,
        ax_text: &str,
        fields: &[(&str, &str)],
        thumb: Option<Thumb>,
    ) -> bool {
        self.observations_seen += 1;
        let app = clean(&redact_fields(app, fields), 60);
        let title = clean(&redact_fields(title, fields), 120);
        let ax_text = redact_fields(&redact_text(ax_text), fields);
        let thumb_hash = thumb.map(|t| t.hash.to_string()).unwrap_or_default();
        let hash = hash_of(&[&app, &title, &ax_text, &thumb_hash]);
        if hash == self.last_hash {
            return false;
        }
        let mut lines: Vec<String> = Vec::new();
        for line in ax_text.lines() {
            let line = cut(&tidy(line), 90);
            if line.chars().count() >= 3 && !looks_secret(&line) && !lines.contains(&line) {
                lines.push(line);
            }
            if lines.len() >= 120 {
                break;
            }
        }
        let fresh: Vec<String> = lines.iter().filter(|l| !self.seen_lines.contains(l)).cloned().collect();
        let moved = app != self.last_app || title != self.last_title;
        let trivial = !fresh.is_empty()
            && fresh.iter().all(|l| l.chars().all(|c| c.is_ascii_digit() || ":%., ".contains(c)));
        // A frame the host judged worth passing, with a new hash, is a
        // visual change even when the accessibility text stood still.
        let thumb_changed = thumb.is_some_and(|t| t.hash != self.last_thumb_hash);
        if let Some(t) = thumb {
            self.last_thumb_hash = t.hash;
        }
        self.last_hash = hash;
        self.last_lines = lines;
        if !moved && (fresh.is_empty() || trivial) && !thumb_changed {
            return false;
        }
        for line in &fresh {
            self.seen_lines.push(line.clone());
        }
        if self.seen_lines.len() > 240 {
            self.seen_lines.drain(..self.seen_lines.len() - 240);
        }
        self.last_app = app.clone();
        self.last_title = title.clone();
        let mut text = if title.is_empty() { app.clone() } else { format!("{app} — {title}") };
        let salient: Vec<String> = fresh.into_iter().take(6).collect();
        if !salient.is_empty() {
            text = format!("{text}: {}", salient.join("; "));
        }
        if let Some(t) = thumb {
            text = format!("{text} [thumb {}x{} #{:x} {}KB]", t.width, t.height, t.hash & 0xffff, t.bytes / 1024);
        }
        let text = clean(&text, MAX_OBSERVATION_CHARS);
        self.push(at, EventKind::Observation, text, &app, &title);
        true
    }

    // --- assembling the block the model reads ---

    /// The context block for `query`, with long-term `memory_block` folded
    /// in, at most [`Context::budget`] approximate tokens. Task state and
    /// earlier moments the query refers to come first, then the recent
    /// rolling window, then distilled episodes, then memory. Empty when
    /// there is nothing earlier worth saying.
    pub fn assemble(&self, query: &str, memory_block: &str) -> String {
        self.assemble_budget(query, memory_block, self.budget)
    }

    /// Like [`Context::assemble`], but the block also shrinks to whatever
    /// the 4096-token window has left after the current screen list, the
    /// person's words and the reserved answer space. The screen list is
    /// never cut (its row numbers must stay true); the context gives way.
    pub fn assemble_within(&self, query: &str, memory_block: &str, screen_text: &str) -> String {
        let left = MODEL_TOKENS
            .saturating_sub(RESERVED_TOKENS)
            .saturating_sub(approx_tokens(screen_text))
            .saturating_sub(approx_tokens(query));
        self.assemble_budget(query, memory_block, self.budget.min(left))
    }

    pub fn assemble_budget(&self, query: &str, memory_block: &str, budget: usize) -> String {
        if budget < 24 {
            return String::new();
        }
        if !self.has_prior() {
            // Nothing earlier: memory alone, exactly as before context existed.
            return fit_tokens(memory_block.trim(), budget);
        }
        let asked = words(query);
        let mut used_events: Vec<u64> = Vec::new();
        let mut used_episodes: Vec<usize> = Vec::new();

        // Pinned task state, unless it is just the current request again.
        let mut task_line = String::new();
        if !self.task.goal.is_empty() && self.task.status != TaskStatus::Idle {
            let same = self.task.goal.eq_ignore_ascii_case(query.trim());
            if !(same && self.task.done.is_empty() && self.task.status == TaskStatus::Running) {
                task_line = format!("Task ({}): {}", self.task.status.as_str(), self.task.goal);
                if !self.task.done.is_empty() {
                    task_line += &format!("; done: {}", self.task.done.join(", "));
                }
                if !self.task.pending.is_empty() {
                    task_line += &format!("; person then said: {}", self.task.pending);
                }
                if !self.task.steps.is_empty() {
                    let at = self.task.next.min(self.task.steps.len());
                    task_line += &format!("; plan: {}", self.task.steps.join(" -> "));
                    if at < self.task.steps.len() && matches!(self.task.status, TaskStatus::Interrupted | TaskStatus::Failed | TaskStatus::Waiting) {
                        task_line += &format!("; next step {}/{}: {}", at + 1, self.task.steps.len(), self.task.steps[at]);
                    }
                }
                if !self.task.note.is_empty() {
                    task_line += &format!("; {}", self.task.note);
                }
                task_line = cut(&task_line, 480);
            }
        }

        // Earlier moments the query refers to, however long ago: this is
        // what keeps "that page tab" and "tell Mesut" alive.
        let mut relevant: Vec<(usize, u64, String)> = Vec::new();
        if !asked.is_empty() {
            for e in &self.events {
                if matches!(e.kind, EventKind::Task | EventKind::Boundary) {
                    continue;
                }
                let score = overlap(&asked, &format!("{} {} {}", e.text, e.app, e.title));
                if score > 0 {
                    relevant.push((score, e.id, format!("- [{}] {}", e.kind.as_str(), e.text)));
                }
            }
            for (i, ep) in self.episodes.iter().enumerate() {
                let score = overlap(&asked, &ep.text);
                if score > 0 {
                    relevant.push((score, u64::MAX - i as u64, format!("- [earlier] {}", ep.text)));
                }
            }
            relevant.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        }
        let mut relevant_lines: Vec<String> = Vec::new();
        let mut relevant_tokens = 0usize;
        for (_, id, line) in relevant {
            let cost = approx_tokens(&line) + 1;
            if relevant_tokens + cost > budget * 35 / 100 && !relevant_lines.is_empty() {
                continue;
            }
            relevant_tokens += cost;
            if id >= u64::MAX - self.episodes.len() as u64 {
                used_episodes.push((u64::MAX - id) as usize);
            } else {
                used_events.push(id);
            }
            if !relevant_lines.contains(&line) {
                relevant_lines.push(line);
            }
            if relevant_lines.len() >= 6 {
                break;
            }
        }

        // The recent rolling window, newest kept when space is tight.
        let recent: Vec<&Event> = self
            .events
            .iter()
            .filter(|e| !matches!(e.kind, EventKind::Task | EventKind::Boundary))
            .collect();
        let mut recent_lines: Vec<String> = Vec::new();
        let mut recent_tokens = 0usize;
        for e in recent.iter().rev().take(KEEP_RECENT) {
            if used_events.contains(&e.id) {
                continue;
            }
            let line = format!("- [{}] {}", e.kind.as_str(), e.text);
            let cost = approx_tokens(&line) + 1;
            if recent_tokens + cost > budget * 45 / 100 && !recent_lines.is_empty() {
                break;
            }
            recent_tokens += cost;
            recent_lines.push(line);
        }
        recent_lines.reverse();

        // Distilled episodes not already pulled in as relevant.
        let mut episode_lines: Vec<String> = Vec::new();
        let mut episode_tokens = 0usize;
        for (i, ep) in self.episodes.iter().enumerate().rev() {
            if used_episodes.contains(&i) {
                continue;
            }
            let line = format!("- [earlier] {}", ep.text);
            let cost = approx_tokens(&line) + 1;
            if episode_tokens + cost > budget * 20 / 100 && !episode_lines.is_empty() {
                break;
            }
            episode_tokens += cost;
            episode_lines.push(line);
            if episode_lines.len() >= 3 {
                break;
            }
        }
        episode_lines.reverse();

        let header = "Context from earlier (use it for references like that tab, that app, that person):";
        let mut block = header.to_string();
        let add = |block: &mut String, line: &str| {
            let cost = approx_tokens(line) + 1;
            if approx_tokens(block) + cost <= budget {
                block.push('\n');
                block.push_str(line);
                true
            } else {
                false
            }
        };
        if !task_line.is_empty() {
            add(&mut block, &task_line);
        }
        for line in &relevant_lines {
            add(&mut block, line);
        }
        for line in &recent_lines {
            add(&mut block, line);
        }
        for line in &episode_lines {
            add(&mut block, line);
        }
        // Long-term memory last, line by line, in whatever room is left.
        for line in memory_block.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if approx_tokens(&block) + approx_tokens(line) + 1 > budget {
                continue;
            }
            add(&mut block, line);
        }
        if block == header {
            return String::new();
        }
        debug_assert!(approx_tokens(&block) <= budget, "context block over budget");
        block
    }

    /// Recall by time range, MiniSkydive-style: everything recorded
    /// between `from` and `to` (epoch seconds, inclusive), episodes that
    /// overlap the range included, optionally narrowed to `query`, in
    /// chronological order and within `max_tokens`.
    pub fn recall_range(&self, from: u64, to: u64, query: &str, max_tokens: usize) -> String {
        if max_tokens < 16 || from > to {
            return String::new();
        }
        let asked = words(query);
        let mut lines: Vec<(u64, usize, String)> = Vec::new(); // at, relevance, line
        for ep in &self.episodes {
            if ep.to >= from && ep.from <= to {
                let score = if asked.is_empty() { 1 } else { overlap(&asked, &ep.text) };
                if score > 0 {
                    lines.push((ep.from, score, format!("- [earlier] {}", ep.text)));
                }
            }
        }
        for e in &self.events {
            if e.at >= from && e.at <= to && !matches!(e.kind, EventKind::Task | EventKind::Boundary) {
                let score = if asked.is_empty() { 1 } else { overlap(&asked, &format!("{} {} {}", e.text, e.app, e.title)) };
                if score > 0 {
                    lines.push((e.at, score, format!("- [{}] {}", e.kind.as_str(), e.text)));
                }
            }
        }
        lines.sort_by_key(|l| l.0);
        // Over budget: drop the least relevant, oldest first, keep order.
        let total = |ls: &[(u64, usize, String)]| ls.iter().map(|l| approx_tokens(&l.2) + 1).sum::<usize>();
        while total(&lines) > max_tokens && lines.len() > 1 {
            let worst = lines
                .iter()
                .enumerate()
                .min_by_key(|(_, l)| (l.1, std::cmp::Reverse(l.0)))
                .map(|(i, _)| i)
                .unwrap_or(0);
            lines.remove(worst);
        }
        let block = lines.into_iter().map(|l| l.2).collect::<Vec<_>>().join("\n");
        fit_tokens(&block, max_tokens)
    }

    /// Events in a time range, for a host that wants them typed.
    pub fn events_between(&self, from: u64, to: u64) -> Vec<Event> {
        self.events.iter().filter(|e| e.at >= from && e.at <= to).cloned().collect()
    }

    // --- slow path: verify, compact, persist, in idle time ---

    pub fn needs_slow_work(&self) -> SlowWork {
        SlowWork {
            compact: self.events.len() > MAX_EVENTS / 2,
            verify: self.verify_pending,
            persist: self.dirty && self.folder.is_some(),
        }
    }

    /// One slow pass. `compactor` may distill a batch of old events into
    /// one paragraph (a model summary, when the host has one to spare);
    /// returning `None`, or passing `None`, uses the built-in extractive
    /// distillation. `verifier` judges whether the task really finished;
    /// without one, the recorded outcome stands. Never called by the fast
    /// executor while acting: the host calls it when idle.
    pub fn run_slow(
        &mut self,
        compactor: Option<&dyn Fn(&[Event]) -> Option<String>>,
        verifier: Option<&dyn Fn(&TaskState, &[Event]) -> Verdict>,
    ) -> SlowReport {
        let mut report = SlowReport::default();
        if self.events.len() > MAX_EVENTS / 2 {
            report.compacted = self.compact_oldest(self.events.len() - KEEP_RECENT, compactor);
        }
        if self.verify_pending {
            self.verify_pending = false;
            let verdict = match verifier {
                Some(v) => Some(v(&self.task, &self.events)),
                None => match self.task.status {
                    TaskStatus::Done => Some(Verdict::Done),
                    TaskStatus::Failed => Some(Verdict::Failed(self.task.note.clone())),
                    TaskStatus::Running | TaskStatus::Waiting if !self.task.done.is_empty() => Some(Verdict::Continue),
                    _ => None,
                },
            };
            if let Some(v) = &verdict {
                match v {
                    Verdict::Done if matches!(self.task.status, TaskStatus::Running | TaskStatus::Waiting) => {
                        self.task.status = TaskStatus::Done;
                    }
                    Verdict::Continue if self.task.status == TaskStatus::Running => {
                        self.task.status = TaskStatus::Waiting;
                    }
                    Verdict::Failed(why) if matches!(self.task.status, TaskStatus::Running | TaskStatus::Waiting) => {
                        self.task.status = TaskStatus::Failed;
                        self.task.note = clean(why, MAX_ACTION_CHARS);
                    }
                    _ => {}
                }
                self.dirty = true;
            }
            report.verdict = verdict;
        }
        report.episodes = self.take_new_episodes();
        if self.dirty {
            report.saved = self.save().unwrap_or(false);
        }
        report
    }

    /// Episodes distilled since the last drain, for long-term memory.
    pub fn take_new_episodes(&mut self) -> Vec<Episode> {
        std::mem::take(&mut self.new_episodes)
    }

    /// Compact when the verbatim window is full. Amortized and bounded:
    /// a handful of string joins every few dozen events, safe on the
    /// recording path; the deeper pass is [`Context::run_slow`].
    pub fn compact_if_needed(&mut self) -> usize {
        let mut done = 0;
        while self.events.len() > MAX_EVENTS {
            let n = (self.events.len() - KEEP_RECENT).max(1);
            let got = self.compact_oldest(n, None);
            if got == 0 {
                break;
            }
            done += got;
        }
        done
    }

    fn compact_oldest(&mut self, n: usize, compactor: Option<&dyn Fn(&[Event]) -> Option<String>>) -> usize {
        let n = n.min(self.events.len().saturating_sub(KEEP_RECENT.min(self.events.len())));
        if n == 0 {
            return 0;
        }
        let batch: Vec<Event> = self.events.drain(..n).collect();
        let text = compactor
            .and_then(|c| c(&batch))
            .map(|t| clean(&t, MAX_EPISODE_CHARS))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| distill(&batch));
        let episode = Episode {
            from: batch.first().map(|e| e.at).unwrap_or(0),
            to: batch.last().map(|e| e.at).unwrap_or(0),
            events: batch.len(),
            text,
        };
        self.episodes.push(episode.clone());
        self.new_episodes.push(episode);
        // Bound the episodes themselves: the oldest merge into one.
        while self.episodes.len() > MAX_EPISODES {
            let old: Vec<Episode> = self.episodes.drain(..8.min(self.episodes.len())).collect();
            let merged = Episode {
                from: old.first().map(|e| e.from).unwrap_or(0),
                to: old.last().map(|e| e.to).unwrap_or(0),
                events: old.iter().map(|e| e.events).sum(),
                text: cut(&old.iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join(" "), MAX_EPISODE_CHARS),
            };
            self.episodes.insert(0, merged);
        }
        self.dirty = true;
        batch.len()
    }

    /// Forget everything: events, episodes and the task, on disk too.
    pub fn forget_all(&mut self) -> Result<(), String> {
        self.events.clear();
        self.episodes.clear();
        self.new_episodes.clear();
        self.task = TaskState::default();
        self.last_hash = 0;
        self.last_thumb_hash = 0;
        self.last_lines.clear();
        self.seen_lines.clear();
        self.permissions = Value::Null;
        self.app_usage.clear();
        self.dirty = true;
        self.save().map(|_| ())
    }

    /// Persist, atomically (write beside, rename over), like memory.
    /// False when there is no folder: context then lives for the session.
    pub fn save(&mut self) -> Result<bool, String> {
        let Some(folder) = self.folder.clone() else {
            return Ok(false);
        };
        let v = json!({
            "version": 1,
            "session": self.session,
            "next_id": self.next_id,
            "observations_seen": self.observations_seen,
            "events": self.events.iter().map(|e| json!({
                "id": e.id, "at": e.at, "session": e.session,
                "kind": e.kind.as_str(), "text": e.text,
                "app": e.app, "title": e.title,
            })).collect::<Vec<_>>(),
            "episodes": self.episodes.iter().map(|e| json!({
                "from": e.from, "to": e.to, "events": e.events, "text": e.text,
            })).collect::<Vec<_>>(),
            "task": {
                "goal": self.task.goal, "status": self.task.status.as_str(),
                "started": self.task.started, "updated": self.task.updated,
                "done": self.task.done, "pending": self.task.pending,
                "note": self.task.note,
                "steps": self.task.steps, "next": self.task.next,
                "plan": self.task.plan,
            },
            "permissions": self.permissions,
            "app_usage": self.app_usage.iter().map(|(id, usage)| {
                (id.clone(), json!({
                    "opens_count": usage.opens_count,
                    "last_used": usage.last_used,
                }))
            }).collect::<serde_json::Map<String, Value>>(),
        });
        let body = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
        let path = folder.join(FILE_NAME);
        let tmp = folder.join(format!(".{FILE_NAME}.tmp-{}", std::process::id()));
        let write = (|| -> std::io::Result<()> {
            use std::io::Write;
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &path)
        })();
        if let Err(e) = write {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("cannot save context in {}: {e}", folder.display()));
        }
        self.dirty = false;
        Ok(true)
    }
}

/// Extractive distillation: the goal, where it happened (apps and window
/// titles, so tabs and people survive), and what was done. No model call.
fn distill(batch: &[Event]) -> String {
    let mut asked: Vec<String> = Vec::new();
    let mut places: Vec<String> = Vec::new();
    let mut did: Vec<String> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    for e in batch {
        match e.kind {
            EventKind::Command | EventKind::Task => {
                let t = cut(&e.text, 90);
                if !asked.contains(&t) && asked.len() < 3 {
                    asked.push(t);
                }
            }
            EventKind::Observation => {
                let place = if e.title.is_empty() { e.app.clone() } else { format!("{} ({})", e.app, cut(&e.title, 60)) };
                if !place.trim().is_empty() && !places.contains(&place) && places.len() < 6 {
                    places.push(place);
                }
                // Salient lines after the colon carry names and tab titles.
                if let Some((_, rest)) = e.text.split_once(": ") {
                    let t = cut(rest, 70);
                    if !other.contains(&t) && other.len() < 3 {
                        other.push(t);
                    }
                }
            }
            EventKind::Action => {
                let t = cut(&e.text, 60);
                if !did.contains(&t) && did.len() < 6 {
                    did.push(t);
                }
            }
            EventKind::Answer | EventKind::Interrupt | EventKind::Boundary => {
                let t = cut(&e.text, 90);
                if !other.contains(&t) && other.len() < 3 {
                    other.push(t);
                }
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if !asked.is_empty() {
        parts.push(format!("asked {}", asked.join("; then ")));
    }
    if !places.is_empty() {
        parts.push(format!("in {}", places.join(", ")));
    }
    if !did.is_empty() {
        parts.push(format!("did {}", did.join(", ")));
    }
    if !other.is_empty() {
        parts.push(other.join("; "));
    }
    if parts.is_empty() {
        parts.push(format!("{} earlier moments", batch.len()));
    }
    clean(&format!("Earlier: {}", parts.join("; ")), MAX_EPISODE_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn folder(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("swooplet-context-test-{}-{name}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn long_sequence_still_knows_that_tab_app_and_person() {
        let mut c = Context::new(512);
        let mut at = 1_000u64;
        let mut tick = || {
            at += 10;
            at
        };
        c.begin_task_at(tick(), "open the YouTube tab in Chrome, then tell Mesut the cat story on WhatsApp");
        c.observe_at(tick(), "Google Chrome", "YouTube - Google Chrome", "button Play\nlink Subscriptions\ntab YouTube", None);
        c.record_command_at(tick(), "open the YouTube tab");
        c.record_action_at(tick(), "Clicked YouTube tab");
        c.observe_at(tick(), "Google Chrome", "WhatsApp Web", "chat Mesut\ntextbox Type a message", None);
        c.record_command_at(tick(), "tell Mesut the cat story");
        c.record_action_at(tick(), "Clicked Mesut chat");
        // A long detour through other apps and steps.
        for i in 0..40 {
            c.observe_at(tick(), &format!("App{i}"), &format!("Window {i}"), &format!("button Thing{i}\nlink Page{i}"), None);
            c.record_command_at(tick(), &format!("do step {i} in the other program"));
            c.record_action_at(tick(), &format!("Clicked Thing{i}"));
        }
        let block = c.assemble("go back to that YouTube tab in Chrome and tell Mesut I finished", "");
        assert!(block.contains("YouTube"), "{block}");
        assert!(block.contains("Chrome"), "{block}");
        assert!(block.contains("Mesut"), "{block}");
        assert!(approx_tokens(&block) <= 512, "{} tokens:\n{block}", approx_tokens(&block));
    }

    #[test]
    fn compaction_distills_oldest_into_episodes() {
        let mut c = Context::new(512);
        c.observe_at(100, "Google Chrome", "YouTube - Google Chrome", "tab YouTube\nbutton Play", None);
        c.record_command_at(110, "make the YouTube video fullscreen");
        for i in 0..160u64 {
            c.record_command_at(200 + i, &format!("filler command number {i} about spreadsheets"));
            c.record_action_at(200 + i, &format!("Clicked cell {i}"));
        }
        assert!(c.events().len() <= MAX_EVENTS, "{} events kept", c.events().len());
        assert!(!c.episodes().is_empty(), "oldest events became episodes");
        let first = &c.episodes()[0];
        assert!(first.text.contains("YouTube"), "{}", first.text);
        assert!(first.events > 0 && first.to >= first.from);
        // And the distilled past is still reachable by reference.
        let block = c.assemble("back to the YouTube video", "");
        assert!(block.contains("YouTube"), "{block}");
        assert!(approx_tokens(&block) <= 512);
        // Episodes are handed out once, for long-term memory.
        assert!(!c.take_new_episodes().is_empty());
        assert!(c.take_new_episodes().is_empty());
    }

    #[test]
    fn budget_is_never_exceeded() {
        let mut c = Context::new(256);
        c.begin_task_at(100, &"a very long goal ".repeat(30));
        for i in 0..60u64 {
            c.record_command_at(200 + i, &format!("command {i} {}", "with lots of words ".repeat(10)));
            c.observe_at(200 + i, "Browser", &format!("Tab {i}"), &"line of accessibility text ".repeat(20), None);
        }
        let memory = (0..40).map(|i| format!("- [rule] remembered thing {i} with several words")).collect::<Vec<_>>().join("\n");
        for budget in [24usize, 64, 128, 256, 768, 4096] {
            let block = c.assemble_budget("command tab browser", &memory, budget);
            assert!(approx_tokens(&block) <= budget, "budget {budget}: {} tokens", approx_tokens(&block));
        }
        // With a huge screen list the context gives way, never the rows.
        let screen = (0..90).map(|i| format!("{i:03} button Some fairly long button name {i}")).collect::<Vec<_>>().join("\n");
        let block = c.assemble_within("command tab", &memory, &screen);
        assert!(
            approx_tokens(&screen) + approx_tokens(&block) + RESERVED_TOKENS <= MODEL_TOKENS,
            "screen {} + block {} + reserve overflows the window",
            approx_tokens(&screen),
            approx_tokens(&block)
        );
        // Non-ASCII text counts conservatively, so it fits too.
        let non_ascii = c.assemble_budget("ouvrir le document et continuer", "règle mémorisée", 128);
        assert!(approx_tokens(&non_ascii) <= 128);
    }

    #[test]
    fn restart_restores_session_and_interrupted_task() {
        let dir = folder("restart");
        {
            let mut c = Context::open(&dir).unwrap();
            c.begin_task_at(1_000, "tell Mesut the cat story on WhatsApp");
            c.observe_at(1_010, "Google Chrome", "WhatsApp Web", "chat Mesut\ntextbox Type a message", None);
            c.record_action_at(1_020, "Clicked Mesut chat");
            c.save().unwrap();
            // App stops mid-task: no finish_task.
        }
        let c = Context::open(&dir).unwrap();
        assert_eq!(c.session(), 2);
        assert_eq!(c.task().status, TaskStatus::Interrupted, "running at shutdown comes back interrupted");
        assert_eq!(c.task().note, "restored after a restart");
        assert!(c.task().goal.contains("Mesut"));
        assert_eq!(c.task().done, vec!["Clicked Mesut chat".to_string()]);
        let block = c.assemble("continue telling Mesut", "");
        assert!(block.contains("Mesut") && block.contains("interrupted"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_checkpoint_advances_stays_on_failure_and_survives_restart() {
        let dir = folder("checkpoint");
        let steps = vec!["open notes".to_string(), "click save".to_string(), "press tab".to_string()];
        {
            let mut c = Context::open(&dir).unwrap();
            assert!(!c.begin_task_at(100, "open notes, then click save, then press tab"));
            assert_eq!(c.plan_task_at(101, "open notes, then click save, then press tab", &steps), 0);
            c.advance_step_at(102, 0);
            assert_eq!(c.task().next, 1);
            c.checkpoint_failed_at(103, 1, "that is gone");
            c.finish_task_at(104, TaskStatus::Failed, "that is gone");
            assert!(c.can_resume());
            assert_eq!(c.remaining_steps(), &steps[1..]);
            assert!(c.assemble("continue", "").contains("click save"), "{}", c.assemble("continue", ""));
            c.save().unwrap();
        }
        let mut c = Context::open(&dir).unwrap();
        assert_eq!(c.task().status, TaskStatus::Failed);
        assert_eq!((c.task().next, c.task().steps.len()), (1, 3));
        // repeating the same goal resumes (does not clear the checkpoint)
        assert!(c.begin_task_at(200, "open notes, then click save, then press tab"));
        assert_eq!(c.task().next, 1, "checkpoint preserved across restart");
        // a new task clears it
        assert!(!c.begin_task_at(300, "open calculator"));
        assert!(c.task().steps.is_empty() && c.task().next == 0 && !c.can_resume());
        // old context files without steps still load
        let old = folder("oldctx");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(FILE_NAME), r#"{"version":1,"task":{"goal":"x","status":"interrupted","done":[]}}"#).unwrap();
        let c = Context::open(&old).unwrap();
        assert!(c.task().steps.is_empty() && c.task().next == 0);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&old);
    }

    #[test]
    fn recall_by_time_range() {
        let mut c = Context::new(512);
        c.record_command_at(100, "open the news in Chrome");
        c.record_action_at(110, "Clicked News tab");
        c.record_command_at(200, "tell Mesut the cat story");
        c.observe_at(210, "WhatsApp", "Mesut", "chat Mesut\ntextbox Type a message", None);
        c.record_command_at(300, "play some music");
        let middle = c.recall_range(150, 250, "", 512);
        assert!(middle.contains("Mesut"), "{middle}");
        assert!(!middle.contains("news") && !middle.contains("music"), "{middle}");
        let narrowed = c.recall_range(0, 1_000, "music", 512);
        assert!(narrowed.contains("music") && !narrowed.contains("Mesut"), "{narrowed}");
        assert_eq!(c.events_between(150, 250).len(), 2);
        assert_eq!(c.recall_range(250, 150, "", 512), "");
        let capped = c.recall_range(0, 1_000, "", 24);
        assert!(approx_tokens(&capped) <= 24, "{capped}");
    }

    #[test]
    fn observations_are_change_gated() {
        let mut c = Context::new(512);
        let thumb = Some(Thumb { width: 320, height: 200, hash: 0xabcd, bytes: 12_288 });
        assert!(c.observe_at(100, "Chrome", "YouTube", "button Play\nlink Home", thumb));
        assert!(!c.observe_at(110, "Chrome", "YouTube", "button Play\nlink Home", thumb), "unchanged screen not stored again");
        assert!(!c.observe_at(120, "Chrome", "YouTube", "button Play\nlink Home\n12:45", thumb), "a clock ticking is not a change");
        assert!(c.observe_at(130, "Chrome", "WhatsApp Web", "chat Mesut\ntextbox Type a message", None));
        assert_eq!(c.observations_seen, 4);
        let seen: Vec<_> = c.events().iter().filter(|e| e.kind == EventKind::Observation).collect();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].text.contains("thumb 320x200"), "{}", seen[0].text);
        assert!(seen[1].text.contains("Mesut"), "{}", seen[1].text);
    }

    #[test]
    fn barge_in_keeps_goal_done_and_what_was_said_instead() {
        let mut c = Context::new(512);
        c.begin_task_at(100, "write the report in Notes");
        c.record_action_at(110, "Opened Notes");
        c.record_action_at(120, "Typed the title");
        assert!(c.barge_in_at(130, "actually send it to Mesut first"));
        assert_eq!(c.task().status, TaskStatus::Interrupted);
        assert_eq!(c.task().pending, "actually send it to Mesut first");
        let block = c.assemble("send it to Mesut", "");
        assert!(block.contains("write the report"), "{block}");
        assert!(block.contains("Opened Notes"), "{block}");
        assert!(block.contains("Mesut"), "{block}");
        assert_eq!(c.resume_at(140).as_deref(), Some("actually send it to Mesut first"));
        assert_eq!(c.task().status, TaskStatus::Running);
        // Repeating the interrupted goal resumes it with its done list.
        c.barge_in_at(150, "");
        c.begin_task_at(160, "write the report in Notes");
        assert_eq!(c.task().status, TaskStatus::Running);
        assert!(c.task().done.contains(&"Opened Notes".to_string()));
    }

    #[test]
    fn secrets_are_never_kept_or_saved() {
        let dir = folder("secrets");
        let mut c = Context::open(&dir).unwrap();
        c.record_command_at(100, "the wifi password is hunter2");
        c.observe_at(110, "Settings", "Wi-Fi", "field password hunter2\nbutton Join", None);
        c.record_action_at(120, "Clicked Join");
        c.save().unwrap();
        let saved = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(!saved.contains("hunter2"), "{saved}");
        assert!(!c.assemble("wifi", "").contains("hunter2"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slow_hooks_verify_and_compact() {
        let mut c = Context::new(512);
        c.begin_task_at(100, "open the browser");
        for i in 0..80u64 {
            c.record_action_at(200 + i, &format!("step {i}"));
        }
        c.finish_task_at(400, TaskStatus::Done, "");
        let work = c.needs_slow_work();
        assert!(work.compact && work.verify && work.any(), "{work:?}");
        let compactor = |batch: &[Event]| Some(format!("summary of {} moments in the browser", batch.len()));
        let verifier = |task: &TaskState, _events: &[Event]| {
            if task.done.is_empty() { Verdict::Failed("nothing was done".into()) } else { Verdict::Done }
        };
        let report = c.run_slow(Some(&compactor), Some(&verifier));
        assert!(report.compacted > 0);
        assert_eq!(report.verdict, Some(Verdict::Done));
        assert!(report.episodes.iter().any(|e| e.text.contains("summary of")), "{:?}", report.episodes);
        assert!(!c.needs_slow_work().verify, "verification is not repeated");
        // Without hooks the deterministic path still compacts and verifies.
        for i in 0..30u64 {
            c.record_action_at(500 + i, &format!("more {i}"));
        }
        let report = c.run_slow(None, None);
        assert!(report.compacted > 0 && !report.episodes.is_empty());
    }

    #[test]
    fn corrupt_file_is_an_error_and_forget_all_clears() {
        let dir = folder("corrupt");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(FILE_NAME), "{not json").unwrap();
        assert!(Context::open(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        let dir = folder("forget");
        let mut c = Context::open(&dir).unwrap();
        c.record_command_at(100, "open the browser");
        c.save().unwrap();
        c.forget_all().unwrap();
        assert!(!c.has_prior());
        let reopened = Context::open(&dir).unwrap();
        assert!(!reopened.has_prior());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_context_leaves_memory_exactly_as_before() {
        let c = Context::default();
        let memory = "Remembered from before (follow corrections and rules):\n- [rule] Use Firefox";
        assert_eq!(c.assemble("open the browser", memory), memory);
        assert_eq!(c.assemble("open the browser", ""), "");
    }

    #[test]
    fn boundary_events_persist_and_guide_only_matching_surface() {
        let dir = folder("boundaries");
        let a = BoundaryDecision::new(
            "Quuxpad", "Flimflam Gate", "Zorbly.One/Consent",
            "unfamiliar interstitial", "asked a human and left it alone",
        ).with_at(1_700_000_001);
        let b = BoundaryDecision::new(
            "Blorptool", "Wibble Panel", "Narwhal.Two/Prompt",
            "different interstitial", "dismissed automatically",
        ).with_at(1_700_000_002);
        let id = {
            let mut c = Context::open(&dir).unwrap();
            let id = c.record_boundary(&a).unwrap();
            c.record_boundary(&b).unwrap();
            assert_eq!(c.events().iter().filter(|e| e.kind == EventKind::Boundary).count(), 2);
            assert!(c.save().unwrap());
            let block = c.recall_boundaries("Quuxpad", "Flimflam Gate", "zorbly.one/consent", "", 600);
            assert!(block.contains("do not auto-act") && block.contains("asked a human"), "{block}");
            assert!(!block.contains("dismissed automatically"), "{block}");
            id
        };
        let c = Context::open(&dir).unwrap();
        assert!(c.events().iter().any(|e| e.id == id && e.kind == EventKind::Boundary));
        let block = c.recall_boundaries("", "", "ZORBLY.ONE / CONSENT", "", 600);
        assert!(block.contains("asked a human"), "{block}");
        assert!(!block.contains("dismissed"), "{block}");
        assert_eq!(c.recall_boundaries("Otherapp", "Other", "other.example", "", 600), "");
        // Boundary records are surfaced by the boundary API, not dumped into generic context.
        let generic = c.assemble("Quuxpad Flimflam", "");
        assert!(!generic.contains("unfamiliar interstitial"), "{generic}");
        // Actual secret material and empty fields are refused; naming a credential prompt is fine.
        let mut c = Context::open(&dir).unwrap();
        assert!(c.record_boundary(&BoundaryDecision::new("Quuxpad", "", "", "password: hunter2", "left it alone")).is_err());
        assert!(c.record_boundary(&BoundaryDecision::new("Quuxpad", "", "", "", "left it alone")).is_err());
        c.record_boundary(&BoundaryDecision::new("Quuxpad", "", "", "password prompt", "left it alone")).unwrap();
        // forget_all clears boundary events too.
        c.forget_all().unwrap();
        assert_eq!(c.recall_boundaries("Quuxpad", "Flimflam Gate", "zorbly.one/consent", "", 600), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_usage_frecency_persists_decays_and_clears() {
        let dir = folder("appusage");
        {
            let mut c = Context::open(&dir).unwrap();
            assert!(c.app_usage().is_empty());
            assert_eq!(c.app_frecency("fixture.example.quux", 1_000), 0.0);
            c.record_app_open("fixture.example.quux", 1_000);
            c.record_app_choice("fixture.example.quux", 2_000);
            assert_eq!(c.app_usage().len(), 1);
            let usage = c.app_usage().get("fixture.example.quux").unwrap();
            assert_eq!(usage.opens_count, 2);
            assert_eq!(usage.last_used, 2_000);
            assert_eq!(c.app_frecency("fixture.example.quux", 2_000), 2.0);
            let half = 2_000 + crate::apps::FREQUENCY_HALF_LIFE_SECS as u64;
            assert!((c.app_frecency("fixture.example.quux", half) - 1.0).abs() < 1e-9);
            c.save().unwrap();
        }
        {
            let c = Context::open(&dir).unwrap();
            let usage = c.app_usage().get("fixture.example.quux").unwrap();
            assert_eq!((usage.opens_count, usage.last_used), (2, 2_000));
            assert_eq!(c.app_frecency("fixture.example.quux", 2_000), 2.0);
        }
        {
            let mut c = Context::open(&dir).unwrap();
            c.forget_all().unwrap();
            assert!(c.app_usage().is_empty());
        }
        let c = Context::open(&dir).unwrap();
        assert!(c.app_usage().is_empty());
        let _ = std::fs::remove_dir_all(&dir);

        // Old context files without app_usage still load.
        let old = folder("oldusage");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join(FILE_NAME), r#"{"version":1,"task":{"goal":"x","status":"idle"}}"#).unwrap();
        let c = Context::open(&old).unwrap();
        assert!(c.app_usage().is_empty());
        let _ = std::fs::remove_dir_all(&old);
    }

    #[test]
    fn observations_and_actions_redact_structural_and_field_secrets() {
        let dir = folder("redaction");
        let mut c = Context::open(&dir).unwrap();
        assert!(c.observe_at(
            100,
            "Browser",
            "Callback",
            "Authorization: Bearer TOKEN_abcdef1234567890\nhttps://example.test/cb?api_key=SECRET42&q=ok\nbutton Continue",
            None,
        ));
        let observation = c.events().iter().find(|e| e.kind == EventKind::Observation).unwrap().text.clone();
        assert!(!observation.contains("TOKEN_abcdef1234567890"), "{observation}");
        assert!(!observation.contains("SECRET42"), "{observation}");
        assert!(observation.contains("[redacted]") && observation.contains("api_key=[redacted]"), "{observation}");
        assert!(observation.contains("q=ok") && observation.contains("button Continue"), "{observation}");

        c.record_action_with_fields_at(
            110,
            "Typed hunter2 into password field and clicked Continue",
            &[("password field", "hunter2"), ("text", "Continue")],
        );
        c.record_action_at(120, "Opened https://example.test/?token=SHORT_TOKEN&view=home");
        c.record_command_at(130, "go to https://example.test/?api_key=TOP_SECRET_123456&q=docs");
        let all = c.events().iter().map(|e| e.text.as_str()).collect::<Vec<_>>().join("\n");
        for secret in ["hunter2", "SHORT_TOKEN", "TOP_SECRET_123456"] {
            assert!(!all.contains(secret), "leaked {secret} in:\n{all}");
        }
        assert!(all.contains("button Continue") || all.contains("password field"), "{all}");
        assert!(all.contains("q=docs"), "{all}");
        c.save().unwrap();
        let saved = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(!saved.contains("hunter2") && !saved.contains("SHORT_TOKEN") && !saved.contains("TOP_SECRET_123456"), "{saved}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
