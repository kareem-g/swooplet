//! Evidence-based task progress ledger.
//!
//! A long task can take many actions and survive interruptions. This module
//! keeps a bounded record of what the harness tried, what the screen actually
//! showed before and after each attempt, and the checkpoints needed to resume.
//! It is deliberately model-free: callers pass observations and claims, and
//! the ledger records them with JSON-friendly serde types.

use crate::plan::VerificationResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Upper bound on retained action attempts.
pub const MAX_ATTEMPTS: usize = 48;
/// Steps kept in the ledger of a longer task, how many of them a model is
/// shown, and how long the line of one can be.
pub const MAX_NOTES: usize = 48;
const SHOWN_NOTES: usize = 8;
const MAX_NOTE_LINE: usize = 240;
/// Upper bound on retained evidence records.
pub const MAX_EVIDENCE: usize = 96;
/// Upper bound on retained checkpoint choices.
pub const MAX_CHECKPOINT_OPTIONS: usize = 8;
const MAX_ACTION_CHARS: usize = 160;
const MAX_KEY_CHARS: usize = 180;
const MAX_GOAL_CHARS: usize = 400;
const MAX_NOTE_CHARS: usize = 220;

/// The kind of evidence recorded for an action or a model decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    /// The observable screen identity or frame key changed.
    ScreenChanged,
    /// A screen or frame identity was observed and did not change.
    ScreenIdentity,
    /// Visible motion was measured (for example between two screenshots).
    Motion,
    /// The model made a claim about the task state.
    ModelClaim,
    /// A semantic check judged a visible condition true on fresh screen evidence.
    VerifiedCondition,
    /// A semantic check judged the visible condition not true yet.
    Unmet,
    /// The screen contradicts the expected plan state (needs replan/intervention).
    Blocked,
}

impl EvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceKind::ScreenChanged => "screen_changed",
            EvidenceKind::ScreenIdentity => "screen_identity",
            EvidenceKind::Motion => "motion",
            EvidenceKind::ModelClaim => "model_claim",
            EvidenceKind::VerifiedCondition => "verified_condition",
            EvidenceKind::Unmet => "unmet",
            EvidenceKind::Blocked => "blocked",
        }
    }

    /// Semantic verification result carried by this kind, if any.
    pub fn verification_result(self) -> Option<VerificationResult> {
        match self {
            EvidenceKind::VerifiedCondition => Some(VerificationResult::Verified),
            EvidenceKind::Unmet => Some(VerificationResult::Unmet),
            EvidenceKind::Blocked => Some(VerificationResult::Blocked),
            _ => None,
        }
    }
}

/// One JSON-friendly evidence record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub kind: EvidenceKind,
    /// Monotonic action sequence number when this evidence was recorded.
    pub step: u64,
    /// Action or observation that produced this evidence, if any.
    pub action: Option<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    /// True when the observation supports visible progress.
    pub changed: bool,
    pub detail: String,
    /// Visible condition judged by a semantic verification, if any.
    #[serde(default)]
    pub condition: Option<String>,
    /// Screen identity/key on which semantic evidence was observed, if any.
    #[serde(default)]
    pub screen_key: Option<String>,
}

impl EvidenceRecord {
    pub fn new(kind: EvidenceKind, changed: bool, detail: impl Into<String>) -> Self {
        EvidenceRecord {
            kind,
            step: 0,
            action: None,
            before: None,
            after: None,
            changed,
            detail: clip(&detail.into(), MAX_NOTE_CHARS),
            condition: None,
            screen_key: None,
        }
    }
}

/// Whether an action line was only attempted or backed by evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    /// Executed (or failed) without observable confirmation.
    Attempted,
    /// Backed by observable screen/frame change or motion evidence.
    Verified,
}

impl AttemptStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            AttemptStatus::Attempted => "attempted",
            AttemptStatus::Verified => "verified",
        }
    }
}

/// What became of one step of a longer task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcome {
    /// done, and the screen changed with it
    Seen,
    /// done, but nothing on the screen has shown it yet
    Unknown,
    Failed,
}

/// One line of the ledger of a longer task: what the later steps need to know
/// about this one, instead of everything that was on the screen.
/// (The idea of such a ledger is from NVIDIA NOCA, see docs/NOTICES.md.)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepNote {
    pub step: String,
    pub outcome: StepOutcome,
    /// what was in front once it was done
    pub left: String,
    /// what was done exactly: names and values that later steps may need
    pub facts: Vec<String>,
    /// the attempt it ended with
    pub seq: u64,
}

/// One recorded attempt and its verification status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub seq: u64,
    pub action: String,
    pub status: AttemptStatus,
    pub changed: bool,
    pub before: Option<String>,
    pub after: Option<String>,
    pub note: String,
}

/// A blocker/pause checkpoint preserved across block and resume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InterruptionCheckpoint {
    pub goal: String,
    pub why: String,
    pub options: Vec<String>,
    pub remaining: Option<String>,
    pub step: usize,
    pub total_steps: usize,
    pub attempts: u64,
    pub resumed: bool,
}

pub type Checkpoint = InterruptionCheckpoint;
pub type Evidence = EvidenceRecord;
pub type Attempt = AttemptRecord;

/// Compact, serializable view used for traces and diagnostics.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressSummary {
    pub goal: String,
    /// Retained attempts in the bounded history.
    pub attempts: usize,
    /// Cumulative attempts since the task started (including trimmed ones).
    pub total_attempts: u64,
    /// Cumulative verified attempts since the task started.
    pub verified: u64,
    /// Cumulative attempts without an observable proof of change.
    pub attempted: u64,
    /// Retained evidence records in the bounded history.
    pub evidence: usize,
    pub positive_evidence: bool,
    pub last_changed: Option<bool>,
    pub completion_supported: bool,
    pub step: usize,
    pub total_steps: usize,
    pub continuations: u32,
    pub last_remaining: Option<String>,
    pub checkpoint: Option<InterruptionCheckpoint>,
    pub recent: Vec<String>,
}

/// Bounded evidence-based progress state for one task.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProgressLedger {
    goal: String,
    attempts: Vec<AttemptRecord>,
    evidence: Vec<EvidenceRecord>,
    checkpoint: Option<InterruptionCheckpoint>,
    step: usize,
    total_steps: usize,
    continuations: u32,
    last_remaining: Option<String>,
    seq: u64,
    total_attempts: u64,
    verified_attempts: u64,
    last_changed: Option<bool>,
    #[serde(default)]
    notes: Vec<StepNote>,
}

impl Default for ProgressLedger {
    fn default() -> Self {
        ProgressLedger {
            goal: String::new(),
            attempts: Vec::new(),
            evidence: Vec::new(),
            checkpoint: None,
            step: 0,
            total_steps: 0,
            continuations: 0,
            last_remaining: None,
            seq: 0,
            total_attempts: 0,
            verified_attempts: 0,
            last_changed: None,
            notes: Vec::new(),
        }
    }
}

impl ProgressLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start (or restart) the ledger for a genuinely new task.
    /// Clears attempts, evidence, checkpoints, steps and continuation counts.
    pub fn start_task(&mut self, goal: &str) {
        *self = ProgressLedger {
            goal: clip(goal.trim(), MAX_GOAL_CHARS),
            ..ProgressLedger::default()
        };
    }

    /// Alias for starting a fresh task ledger.
    pub fn reset(&mut self, goal: &str) {
        self.start_task(goal);
    }

    /// Keep the existing task state through a blocker and mark its checkpoint
    /// as resumed. Attempts, evidence, step and continuation info are kept.
    pub fn resume_checkpoint(&mut self, goal: &str) {
        if self.goal.is_empty() {
            self.goal = clip(goal.trim(), MAX_GOAL_CHARS);
        }
        if let Some(cp) = self.checkpoint.as_mut() {
            cp.resumed = true;
            if self.goal.is_empty() {
                self.goal = cp.goal.clone();
            }
        }
    }

    /// Save an interruption checkpoint without dropping task history.
    pub fn checkpoint_interruption(&mut self, why: &str, options: &[String], remaining: Option<&str>) {
        let options = options
            .iter()
            .take(MAX_CHECKPOINT_OPTIONS)
            .map(|o| clip(o.trim(), MAX_ACTION_CHARS))
            .filter(|o| !o.is_empty())
            .collect();
        self.checkpoint = Some(InterruptionCheckpoint {
            goal: self.goal.clone(),
            why: clip(why.trim(), MAX_NOTE_CHARS),
            options,
            remaining: remaining.map(|r| clip(r.trim(), MAX_GOAL_CHARS)),
            step: self.step,
            total_steps: self.total_steps,
            attempts: self.total_attempts,
            resumed: false,
        });
    }

    pub fn goal(&self) -> &str {
        &self.goal
    }

    pub fn attempts(&self) -> &[AttemptRecord] {
        &self.attempts
    }

    pub fn evidence(&self) -> &[EvidenceRecord] {
        &self.evidence
    }

    pub fn checkpoint(&self) -> Option<&InterruptionCheckpoint> {
        self.checkpoint.as_ref()
    }

    pub fn active_checkpoint(&self) -> Option<&InterruptionCheckpoint> {
        self.checkpoint.as_ref().filter(|c| !c.resumed)
    }

    pub fn step(&self) -> usize {
        self.step
    }

    pub fn total_steps(&self) -> usize {
        self.total_steps
    }

    pub fn continuations(&self) -> u32 {
        self.continuations
    }

    pub fn last_remaining(&self) -> Option<&str> {
        self.last_remaining.as_deref()
    }

    pub fn last_attempt(&self) -> Option<&AttemptRecord> {
        self.attempts.last()
    }

    pub fn last_evidence(&self) -> Option<&EvidenceRecord> {
        self.evidence.last()
    }

    pub fn total_attempts(&self) -> u64 {
        self.total_attempts
    }

    pub fn verified_attempts(&self) -> u64 {
        self.verified_attempts
    }

    /// Step/plan position within the current task plan.
    pub fn set_step(&mut self, step: usize) {
        self.step = step;
    }

    /// Total steps known for the current task plan.
    pub fn set_total_steps(&mut self, total: usize) {
        self.total_steps = total;
    }

    /// Record a bounded automatic continuation with its remaining instruction.
    pub fn record_continuation(&mut self, remaining: &str) {
        self.continuations = self.continuations.saturating_add(1);
        let rem = clip(remaining.trim(), MAX_GOAL_CHARS);
        if !rem.is_empty() {
            self.last_remaining = Some(rem);
        }
    }

    /// Record one action attempt with its pre/post screen identity and/or
    /// frame keys. Returns true when an observable change was verified.
    pub fn record_action(
        &mut self,
        action: &str,
        screen_before: Option<&str>,
        screen_after: Option<&str>,
        frame_before: Option<u64>,
        frame_after: Option<u64>,
    ) -> bool {
        let screen_changed = matches!((screen_before, screen_after), (Some(a), Some(b)) if a != b);
        let frame_changed = matches!((frame_before, frame_after), (Some(a), Some(b)) if a != b);
        let changed = screen_changed || frame_changed;
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        let action_clip = clip(action.trim(), MAX_ACTION_CHARS);

        let evidence = if screen_changed {
            let detail = if frame_changed { "screen and frame changed" } else { "screen identity changed" };
            Some(EvidenceRecord {
                kind: EvidenceKind::ScreenChanged,
                step: seq,
                action: Some(action_clip.clone()),
                before: screen_before.map(|s| clip(s, MAX_KEY_CHARS)),
                after: screen_after.map(|s| clip(s, MAX_KEY_CHARS)),
                changed: true,
                detail: detail.into(),
                condition: None,
                screen_key: None,
            })
        } else if frame_changed {
            Some(EvidenceRecord {
                kind: EvidenceKind::ScreenChanged,
                step: seq,
                action: Some(action_clip.clone()),
                before: frame_before.map(|f| format!("frame:{f}")),
                after: frame_after.map(|f| format!("frame:{f}")),
                changed: true,
                detail: "frame key changed".into(),
                condition: None,
                screen_key: None,
            })
        } else if let (Some(b), Some(a)) = (screen_before, screen_after) {
            Some(EvidenceRecord {
                kind: EvidenceKind::ScreenIdentity,
                step: seq,
                action: Some(action_clip.clone()),
                before: Some(clip(b, MAX_KEY_CHARS)),
                after: Some(clip(a, MAX_KEY_CHARS)),
                changed: false,
                detail: "screen identity unchanged".into(),
                condition: None,
                screen_key: None,
            })
        } else if let (Some(b), Some(a)) = (frame_before, frame_after) {
            Some(EvidenceRecord {
                kind: EvidenceKind::ScreenIdentity,
                step: seq,
                action: Some(action_clip.clone()),
                before: Some(format!("frame:{b}")),
                after: Some(format!("frame:{a}")),
                changed: false,
                detail: "frame key unchanged".into(),
                condition: None,
                screen_key: None,
            })
        } else {
            None
        };
        if let Some(ev) = evidence {
            self.push_evidence(ev);
        }

        let status = if changed { AttemptStatus::Verified } else { AttemptStatus::Attempted };
        self.total_attempts = self.total_attempts.saturating_add(1);
        if changed {
            self.verified_attempts = self.verified_attempts.saturating_add(1);
        }
        self.last_changed = Some(changed);
        let screen_identity = screen_changed || (screen_before.is_some() && screen_after.is_some());
        let (before_label, after_label) = if screen_identity {
            (screen_before.map(|s| clip(s, MAX_KEY_CHARS)), screen_after.map(|s| clip(s, MAX_KEY_CHARS)))
        } else if frame_before.is_some() || frame_after.is_some() {
            (frame_before.map(|f| format!("frame:{f}")), frame_after.map(|f| format!("frame:{f}")))
        } else {
            (screen_before.map(|s| clip(s, MAX_KEY_CHARS)), screen_after.map(|s| clip(s, MAX_KEY_CHARS)))
        };
        let attempt = AttemptRecord {
            seq,
            action: action_clip,
            status,
            changed,
            before: before_label,
            after: after_label,
            note: if changed { "observable change".into() } else { "no observable change".into() },
        };
        self.push_attempt(attempt);
        changed
    }

    /// A step of a longer task ended.
    pub fn note_step(&mut self, step: &str, failed: bool, facts: &[String]) {
        let last = self.attempts.last();
        let outcome = match last {
            _ if failed => StepOutcome::Failed,
            Some(a) if a.changed => StepOutcome::Seen,
            _ => StepOutcome::Unknown,
        };
        let seq = last.map_or(0, |a| a.seq);
        self.notes.push(StepNote {
            step: clip(step.trim(), MAX_ACTION_CHARS),
            outcome,
            left: String::new(),
            facts: facts.iter().rev().take(4).rev().map(|f| clip(f, MAX_ACTION_CHARS)).collect(),
            seq,
        });
        let over = self.notes.len().saturating_sub(MAX_NOTES);
        self.notes.drain(..over);
    }
    /// What is in front when the screen is read again after a step.
    pub fn note_left(&mut self, in_front: &str) {
        if let Some(n) = self.notes.last_mut().filter(|n| n.left.is_empty()) {
            n.left = clip(in_front, MAX_ACTION_CHARS);
        }
    }
    pub fn notes(&self) -> &[StepNote] {
        &self.notes
    }
    /// The ledger for a model, a line for each step. Short, however long the task is.
    pub fn notes_text(&self) -> String {
        let old = self.notes.len().saturating_sub(SHOWN_NOTES);
        let mut out = if old > 0 { format!("({old} earlier steps are done)\n") } else { String::new() };
        for n in &self.notes[old..] {
            let outcome = match n.outcome {
                StepOutcome::Seen => "done, seen on the screen",
                StepOutcome::Unknown => "done, nothing seen yet",
                StepOutcome::Failed => "failed",
            };
            let mut line = format!("- {}: {outcome}", n.step);
            if !n.facts.is_empty() {
                line.push_str(&format!("; {}", n.facts.join(", ")));
            }
            if !n.left.is_empty() {
                line.push_str(&format!("; in front: {}", n.left));
            }
            out.push_str(&clip(&line, MAX_NOTE_LINE));
            out.push('\n');
        }
        out
    }

    /// The screen was read after the last action, by the step that follows it:
    /// a live desktop does not read it once more for every action. A change
    /// counts for that action the same way as one seen at once.
    pub fn observe_after(&mut self, before: &str, now: &str) -> bool {
        if before == now {
            return false;
        }
        let Some(last) = self.attempts.last_mut() else { return false };
        if last.changed {
            return true;
        }
        last.changed = true;
        last.status = AttemptStatus::Verified;
        last.after = Some(clip(now, MAX_KEY_CHARS));
        last.note = "observable change".into();
        let (step, action) = (last.seq, last.action.clone());
        if let Some(note) = self.notes.iter_mut().rev().find(|n| n.seq == step && n.outcome == StepOutcome::Unknown) {
            note.outcome = StepOutcome::Seen;
        }
        self.verified_attempts = self.verified_attempts.saturating_add(1).min(self.total_attempts);
        self.last_changed = Some(true);
        self.push_evidence(EvidenceRecord {
            kind: EvidenceKind::ScreenChanged,
            step,
            action: Some(action),
            before: Some(clip(before, MAX_KEY_CHARS)),
            after: Some(clip(now, MAX_KEY_CHARS)),
            changed: true,
            detail: "screen changed when it was read again".into(),
            condition: None,
            screen_key: None,
        });
        true
    }

    /// Record an action that failed or could not be verified at all.
    pub fn record_failed_attempt(&mut self, action: &str, note: &str) {
        self.seq = self.seq.saturating_add(1);
        let seq = self.seq;
        self.total_attempts = self.total_attempts.saturating_add(1);
        self.last_changed = Some(false);
        self.push_attempt(AttemptRecord {
            seq,
            action: clip(action.trim(), MAX_ACTION_CHARS),
            status: AttemptStatus::Attempted,
            changed: false,
            before: None,
            after: None,
            note: clip(note.trim(), MAX_NOTE_CHARS),
        });
    }

    /// Record motion evidence (for example measured video motion between two
    /// frames). Active motion verifies the latest unverified attempt.
    pub fn record_motion(&mut self, active: bool, fraction: f64) -> EvidenceRecord {
        let fraction = if fraction.is_finite() { fraction.clamp(0.0, 1.0) } else { 0.0 };
        let mut record = EvidenceRecord {
            kind: EvidenceKind::Motion,
            step: self.seq,
            action: None,
            before: None,
            after: None,
            changed: active,
            detail: format!("motion fraction {fraction:.3}"),
            condition: None,
            screen_key: None,
        };
        if active {
            self.last_changed = Some(true);
            if let Some(last) = self.attempts.last_mut() {
                if !last.changed {
                    last.changed = true;
                    last.status = AttemptStatus::Verified;
                    last.note = if last.note.is_empty() {
                        "motion verified".into()
                    } else {
                        clip(&format!("{}; motion verified", last.note), MAX_NOTE_CHARS)
                    };
                    if self.verified_attempts < self.total_attempts {
                        self.verified_attempts = self.verified_attempts.saturating_add(1);
                    }
                }
            }
            record.action = self.attempts.last().map(|a| a.action.clone());
        }
        self.push_evidence(record.clone());
        record
    }

    /// Record a model claim (for example a completion decision) and whether
    /// independent evidence supported it.
    pub fn record_claim(&mut self, claim: &str, verified: bool) -> EvidenceRecord {
        let record = EvidenceRecord {
            kind: EvidenceKind::ModelClaim,
            step: self.seq,
            action: None,
            before: None,
            after: None,
            changed: verified,
            detail: clip(claim.trim(), MAX_NOTE_CHARS),
            condition: None,
            screen_key: None,
        };
        self.push_evidence(record.clone());
        record
    }

    /// Record a semantic judgment of one visible completion condition on a
    /// screen identity. `Verified` maps to `EvidenceKind::VerifiedCondition`,
    /// `Unmet`/`Blocked` to their respective kinds. Only a fresh semantic
    /// `VerifiedCondition` supports completion once semantic evidence exists;
    /// a bare screen change cannot complete a semantically gated task.
    pub fn record_verification(
        &mut self,
        condition: &str,
        result: VerificationResult,
        screen_key: Option<&str>,
        detail: &str,
    ) -> EvidenceRecord {
        let kind = match result {
            VerificationResult::Verified => EvidenceKind::VerifiedCondition,
            VerificationResult::Unmet => EvidenceKind::Unmet,
            VerificationResult::Blocked => EvidenceKind::Blocked,
        };
        let condition = clip(condition.trim(), MAX_GOAL_CHARS);
        let detail_clean = clip(detail.trim(), MAX_NOTE_CHARS);
        let detail_text = if detail_clean.is_empty() {
            result.as_str().to_string()
        } else {
            clip(&format!("{}: {}", result.as_str(), detail_clean), MAX_NOTE_CHARS)
        };
        let screen_key = screen_key.map(|k| clip(k.trim(), MAX_KEY_CHARS)).filter(|k| !k.is_empty());
        let record = EvidenceRecord {
            kind,
            step: self.seq,
            action: None,
            before: None,
            after: None,
            changed: result == VerificationResult::Verified,
            detail: detail_text,
            condition: if condition.is_empty() { None } else { Some(condition) },
            screen_key,
        };
        self.push_evidence(record.clone());
        record
    }

    /// Most recent semantic verification record, if any.
    pub fn latest_verification(&self) -> Option<&EvidenceRecord> {
        self.evidence.iter().rev().find(|e| e.kind.verification_result().is_some())
    }

    /// Latest semantic verification for `screen_key` if it is still fresh with
    /// respect to the latest action attempt (no later attempt exists).
    pub fn fresh_verification(&self, screen_key: &str) -> Option<VerificationResult> {
        let check = self.latest_verification()?;
        let key = clip(screen_key.trim(), MAX_KEY_CHARS);
        if check.screen_key.as_deref() != Some(key.as_str()) {
            return None;
        }
        if self.attempts.last().is_some_and(|last| check.step < last.seq) {
            return None;
        }
        check.kind.verification_result()
    }

    /// True when completion is supported by evidence. Existing observable
    /// change/motion behavior is preserved when no semantic verification has
    /// been recorded; once semantic evidence exists it is authoritative and
    /// must be a fresh `VerifiedCondition` at/after the latest attempt.
    pub fn completion_supported(&self) -> bool {
        if let Some(check) = self.latest_verification() {
            let fresh = self.attempts.last().is_none_or(|last| check.step >= last.seq);
            return fresh && check.kind == EvidenceKind::VerifiedCondition && check.changed;
        }
        let Some(last) = self.attempts.last() else {
            return true;
        };
        if last.changed && last.status == AttemptStatus::Verified {
            return true;
        }
        self.evidence.iter().any(|e| {
            e.changed
                && e.step >= last.seq
                && matches!(e.kind, EvidenceKind::ScreenChanged | EvidenceKind::Motion)
        })
    }

    pub fn has_positive_evidence(&self) -> bool {
        self.evidence.iter().any(|e| {
            e.changed
                && matches!(
                    e.kind,
                    EvidenceKind::ScreenChanged | EvidenceKind::Motion | EvidenceKind::VerifiedCondition
                )
        })
    }

    /// Compact snapshot for traces, diagnostics and tests.
    pub fn summarize(&self) -> ProgressSummary {
        let verified = self.verified_attempts;
        let attempted = self.total_attempts.saturating_sub(verified);
        let start = self.attempts.len().saturating_sub(5);
        let recent: Vec<String> = self.attempts[start..]
            .iter()
            .map(|a| format!("{} [{}]", a.action, a.status.as_str()))
            .collect();
        ProgressSummary {
            goal: self.goal.clone(),
            attempts: self.attempts.len(),
            total_attempts: self.total_attempts,
            verified,
            attempted,
            evidence: self.evidence.len(),
            positive_evidence: self.has_positive_evidence(),
            last_changed: self.last_changed,
            completion_supported: self.completion_supported(),
            step: self.step,
            total_steps: self.total_steps,
            continuations: self.continuations,
            last_remaining: self.last_remaining.clone(),
            checkpoint: self.checkpoint.clone(),
            recent,
        }
    }

    pub fn summary_json(&self) -> Value {
        serde_json::to_value(self.summarize()).unwrap_or_else(|_| Value::Object(Default::default()))
    }

    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| Value::Object(Default::default()))
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        serde_json::from_value(value.clone()).ok()
    }

    fn push_attempt(&mut self, attempt: AttemptRecord) {
        self.attempts.push(attempt);
        let overflow = self.attempts.len().saturating_sub(MAX_ATTEMPTS);
        if overflow > 0 {
            self.attempts.drain(0..overflow);
        }
    }

    fn push_evidence(&mut self, evidence: EvidenceRecord) {
        self.evidence.push(evidence);
        let overflow = self.evidence.len().saturating_sub(MAX_EVIDENCE);
        if overflow > 0 {
            self.evidence.drain(0..overflow);
        }
    }
}

impl std::fmt::Display for ProgressLedger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.summarize();
        write!(
            f,
            "goal={:?} attempts={}/{} verified={} evidence={} step={}/{} continuations={}{}",
            s.goal,
            s.attempts,
            s.total_attempts,
            s.verified,
            s.evidence,
            s.step,
            s.total_steps,
            s.continuations,
            if s.checkpoint.is_some() { " [checkpoint]" } else { "" }
        )
    }
}

fn clip(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ledger_of_a_long_task_stays_short_and_exact() {
        let mut l = ProgressLedger::new();
        l.start_task("many things");
        assert_eq!(l.notes_text(), "");
        l.record_action("Typed 509.20", Some("a"), None, None, None);
        l.note_step("copy the price", false, &["Typed 509.20".into()]);
        assert_eq!(l.notes()[0].outcome, StepOutcome::Unknown);
        l.note_left("Notes, Prices");
        assert!(l.observe_after("a", "b"), "it showed when the screen was read again");
        assert_eq!(l.notes_text(), "- copy the price: done, seen on the screen; Typed 509.20; in front: Notes, Prices\n");
        l.note_step("press the elephant", true, &[]);
        assert!(l.notes_text().contains("- press the elephant: failed\n"));
        for i in 0..200 {
            l.note_step(&format!("step {i} {}", "long ".repeat(100)), false, &["fact ".repeat(100)]);
        }
        assert_eq!(l.notes().len(), MAX_NOTES);
        assert!(l.notes_text().chars().count() <= SHOWN_NOTES * (MAX_NOTE_LINE + 1) + 40);
        // One that was saved by an older version can still be read.
        let mut old = l.to_json();
        old.as_object_mut().unwrap().remove("notes");
        assert!(ProgressLedger::from_json(&old).unwrap().notes().is_empty());
    }

    #[test]
    fn serde_round_trip_is_json_friendly() {
        let mut l = ProgressLedger::new();
        l.start_task("open notes");
        l.record_action("Clicked Save", Some("a|b"), Some("a|c"), Some(1), Some(2));
        l.record_motion(true, 0.25);
        l.record_claim("complete", true);
        let value = l.to_json();
        assert_eq!(value["goal"], "open notes");
        assert_eq!(value["evidence"][0]["kind"], "screen_changed");
        let back = ProgressLedger::from_json(&value).expect("round trip");
        assert_eq!(back, l);
        let summary = l.summarize();
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["verified"], 1);
        assert_eq!(json["completion_supported"], true);
    }

    #[test]
    fn attempted_versus_verified_and_completion_gate() {
        let mut l = ProgressLedger::new();
        l.start_task("click a control");
        assert!(l.completion_supported(), "no attempt yet allows a direct answer");
        assert!(!l.record_action("Clicked", Some("app|same"), Some("app|same"), None, None));
        let last = l.last_attempt().unwrap();
        assert_eq!(last.status, AttemptStatus::Attempted);
        assert!(!last.changed);
        assert!(!l.completion_supported(), "no observable change rejects an unverified claim");
        assert_eq!(l.evidence().last().unwrap().kind, EvidenceKind::ScreenIdentity);
        assert!(l.record_action("Clicked", Some("app|old"), Some("app|new"), None, None));
        let last = l.last_attempt().unwrap();
        assert_eq!(last.status, AttemptStatus::Verified);
        assert!(l.completion_supported());
        assert_eq!(l.evidence().last().unwrap().kind, EvidenceKind::ScreenChanged);
    }

    #[test]
    fn frame_key_and_motion_count_as_evidence() {
        let mut l = ProgressLedger::new();
        l.start_task("play");
        assert!(l.record_action("Pressed play", None, None, Some(10), Some(11)));
        assert_eq!(l.last_evidence().unwrap().kind, EvidenceKind::ScreenChanged);
        assert!(!l.record_action("Moved pointer", None, None, Some(11), Some(11)));
        assert!(!l.completion_supported());
        let ev = l.record_motion(true, 0.42);
        assert_eq!(ev.kind, EvidenceKind::Motion);
        assert!(ev.changed);
        assert!(l.completion_supported(), "active motion verifies the latest attempt");
        assert_eq!(l.last_attempt().unwrap().status, AttemptStatus::Verified);
    }

    #[test]
    fn checkpoint_and_resume_preserve_history_and_new_task_resets() {
        let mut l = ProgressLedger::new();
        l.start_task("long task");
        l.set_total_steps(3);
        l.set_step(1);
        l.record_continuation("second part");
        l.record_action("Clicked", Some("a"), Some("b"), None, None);
        l.checkpoint_interruption("A dialog asks something.", &["One".into(), "Two".into()], Some("second part"));
        let cp = l.checkpoint().unwrap();
        assert_eq!(cp.step, 1);
        assert_eq!(cp.total_steps, 3);
        assert_eq!(cp.attempts, 1);
        assert!(!cp.resumed);
        assert!(l.active_checkpoint().is_some());
        l.resume_checkpoint("long task");
        assert_eq!(l.goal(), "long task");
        assert_eq!(l.attempts().len(), 1);
        assert_eq!(l.evidence().len(), 1);
        assert_eq!(l.step(), 1);
        assert_eq!(l.total_steps(), 3);
        assert_eq!(l.continuations(), 1);
        assert!(l.checkpoint().unwrap().resumed);
        assert!(l.active_checkpoint().is_none());
        l.start_task("a new task");
        assert_eq!(l.goal(), "a new task");
        assert!(l.attempts().is_empty());
        assert!(l.evidence().is_empty());
        assert!(l.checkpoint().is_none());
        assert_eq!(l.step(), 0);
        assert_eq!(l.continuations(), 0);
    }

    #[test]
    fn semantic_verification_gates_completion_and_evidence_round_trips() {
        let mut l = ProgressLedger::new();
        l.start_task("Finish the invented Zorblax flow");
        assert!(l.completion_supported(), "no attempt yet allows a direct answer");
        assert!(l.record_action("Touched Zorblax", Some("z-screen-1"), Some("z-screen-2"), None, None));
        assert!(l.completion_supported(), "legacy behavior unchanged without semantic evidence");

        // A bare screen change is not completion once a visible condition is
        // semantically judged unmet.
        let unmet = l.record_verification(
            "until the Zorblax panel is shown",
            crate::plan::VerificationResult::Unmet,
            Some("z-screen-2"),
            "panel not visible yet",
        );
        assert_eq!(unmet.kind, EvidenceKind::Unmet);
        assert!(!unmet.changed);
        assert_eq!(unmet.screen_key.as_deref(), Some("z-screen-2"));
        assert_eq!(
            unmet.condition.as_deref(),
            Some("until the Zorblax panel is shown")
        );
        assert!(!l.completion_supported(), "unrelated screen change must not complete");
        l.record_claim("complete", true);
        assert!(!l.completion_supported(), "a model claim cannot override semantic unmet");

        // Fresh semantic verified evidence supports completion.
        let verified = l.record_verification(
            "until the Zorblax panel is shown",
            crate::plan::VerificationResult::Verified,
            Some("z-screen-3"),
            "Zorblax panel reads ready",
        );
        assert_eq!(verified.kind, EvidenceKind::VerifiedCondition);
        assert!(verified.changed);
        assert_eq!(verified.kind.as_str(), "verified_condition");
        assert_eq!(l.fresh_verification("z-screen-3"), Some(crate::plan::VerificationResult::Verified));
        assert_eq!(l.fresh_verification("z-screen-2"), None);
        assert!(l.completion_supported());
        assert!(l.has_positive_evidence());

        // A later attempt makes previous semantic evidence stale until checked
        // again on fresh screen evidence.
        assert!(l.record_action("Moved Vexilith", Some("z-screen-3"), Some("z-screen-4"), None, None));
        assert!(!l.completion_supported());
        assert_eq!(l.fresh_verification("z-screen-3"), None);
        let blocked = l.record_verification(
            "until the Zorblax panel is shown",
            crate::plan::VerificationResult::Blocked,
            Some("z-screen-4"),
            "expected intermediate state missing",
        );
        assert_eq!(blocked.kind, EvidenceKind::Blocked);
        assert_eq!(blocked.kind.as_str(), "blocked");
        assert!(!l.completion_supported());

        // Evidence kinds and semantic fields survive JSON round trips.
        let value = l.to_json();
        let back = ProgressLedger::from_json(&value).expect("round trip");
        assert_eq!(back, l);
        let last = back.latest_verification().expect("semantic evidence retained");
        assert_eq!(last.kind, EvidenceKind::Blocked);
        assert_eq!(last.screen_key.as_deref(), Some("z-screen-4"));
    }

    #[test]
    fn long_tasks_stay_bounded() {
        let mut l = ProgressLedger::new();
        l.start_task("a very long task");
        let long = "x".repeat(2000);
        for i in 0..500u64 {
            l.record_action(&format!("action {i} {long}"), Some(&long), Some(&long), Some(i), Some(i + 1));
            l.record_motion(i % 2 == 0, 0.1);
            l.record_claim("complete", i % 2 == 0);
        }
        assert!(l.attempts().len() <= MAX_ATTEMPTS);
        assert!(l.evidence().len() <= MAX_EVIDENCE);
        assert_eq!(l.total_attempts(), 500);
        assert!(l.summarize().attempts <= MAX_ATTEMPTS);
        assert!(l.attempts().iter().all(|a| a.action.chars().count() <= MAX_ACTION_CHARS));
        assert!(l.evidence().iter().all(|e| e.before.as_ref().is_none_or(|k| k.chars().count() <= MAX_KEY_CHARS)));
        let json = l.to_json().to_string();
        assert!(json.len() < 200_000, "bounded JSON: {}", json.len());
        assert!(l.summarize().recent.len() <= 5);
    }
}
