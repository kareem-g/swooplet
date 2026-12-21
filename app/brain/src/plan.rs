//! Structured goal plans with visible completion conditions.
//!
//! A plan is an ordered list of subgoals. Every subgoal carries a visible
//! completion condition (`until ...`) and a small state machine
//! (`pending -> active -> done|failed|skipped`) with bounded attempt and
//! verification evidence. The plan is deliberately model-free: a semantic
//! planner/verifier can propose subgoals or judge conditions, while the
//! deterministic fallback still yields a usable plan and every transition is
//! gated by fresh screen evidence rather than by a screen change alone.
//!
//! Integration seams:
//! - `needs_plan` / `needs_plan_with_complexity` decide whether a request is
//!   non-trivial; a trivial single-step request may take the fast path.
//! - `make_fallback_plan` builds a deterministic plan from explicit structural
//!   clauses or one whole-objective subgoal when no planner model is present.
//! - `GoalPlan::validate_model_output` / `parse_model_plan_text` validate the
//!   JSON proposal schema used by `planner`.
//! - `GoalPlan::verify_current`, `apply_verification` and `skip_already_done`
//!   advance only on semantic `VerificationResult::Verified` on a fresh
//!   observation sequence. `record_attempt` never completes a subgoal.
//! - `GoalPlan::replan` replaces only the unfinished tail when a screen differs
//!   from the expected plan state, preserving completed/skipped prefix.
//! - `GoalPlan::checkpoint` / `checkpoint_json` / `from_checkpoint` /
//!   `from_checkpoint_json` preserve the plan and exact next subgoal across an
//!   interruption or restart.
//! - `GoalPlan::to_json` / `from_json`, `to_task_state_json` /
//!   `from_task_state_json`, and `to_task_steps` / `from_task_steps` persist the
//!   plan and its state; `step_labels` feeds the existing `Tell::plan` UI.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Maximum subgoals retained in a plan.
pub const MAX_SUBGOALS: usize = 16;
/// Maximum steps a request may be split into. They are done one after the
/// other as they were said, so there can be more of them than subgoals that
/// are each verified; still fewer than the controller's own limit.
pub const MAX_STEPS: usize = 32;
/// Maximum characters kept in a subgoal description.
pub const MAX_DESCRIPTION_CHARS: usize = 280;
/// Maximum characters kept in a normalized visible completion condition.
pub const MAX_CONDITION_CHARS: usize = 320;
/// Maximum characters kept in a plan objective.
pub const MAX_OBJECTIVE_CHARS: usize = 800;
/// Bounded attempts kept per subgoal.
pub const MAX_SUBGOAL_ATTEMPTS: usize = 12;
/// Bounded evidence records kept per subgoal.
pub const MAX_SUBGOAL_EVIDENCE: usize = 12;

/// Lifecycle state of one subgoal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubgoalState {
    /// Not started and not yet observed as already done.
    Pending,
    /// The current subgoal is being worked on.
    Active,
    /// Semantically verified true on fresh screen evidence after work.
    Done,
    /// The screen contradicted the expected plan state; replanning is needed.
    Failed,
    /// The visible condition was already true on screen before any attempt.
    Skipped,
}

impl SubgoalState {
    pub fn as_str(self) -> &'static str {
        match self {
            SubgoalState::Pending => "pending",
            SubgoalState::Active => "active",
            SubgoalState::Done => "done",
            SubgoalState::Failed => "failed",
            SubgoalState::Skipped => "skipped",
        }
    }

    /// True only for states that never need work again. A failed subgoal is
    /// not finished; it blocks completion until verified or replanned.
    pub fn is_finished(self) -> bool {
        matches!(self, SubgoalState::Done | SubgoalState::Skipped)
    }
}

/// Semantic verdict for a subgoal's visible completion condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationResult {
    /// The visible condition is true on the supplied fresh screen observation.
    Verified,
    /// The screen was observed freshly but the condition is not true yet.
    Unmet,
    /// The screen contradicts the expected plan state or lacks an expected
    /// intermediate state, so the unfinished plan should be reconsidered.
    Blocked,
}

impl VerificationResult {
    pub fn as_str(self) -> &'static str {
        match self {
            VerificationResult::Verified => "verified",
            VerificationResult::Unmet => "unmet",
            VerificationResult::Blocked => "blocked",
        }
    }

    pub fn is_verified(self) -> bool {
        self == VerificationResult::Verified
    }
}

impl std::fmt::Display for VerificationResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A semantic verdict plus its short visible evidence note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationVerdict {
    pub result: VerificationResult,
    pub detail: String,
}

impl VerificationVerdict {
    pub fn new(result: VerificationResult, detail: impl Into<String>) -> Self {
        VerificationVerdict { result, detail: tidy(&detail.into()) }
    }
}

/// The screen observation that semantic verification must judge.
///
/// `text` is untrusted data for the verifier; `obs_seq` makes evidence fresh
/// and `key` identifies the observed screen/frame. A changed key alone never
/// completes anything.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenObservation {
    /// Monotonic observation sequence from the coordinator/perception lane.
    pub obs_seq: u64,
    /// Stable identity key for the observed screen or frame.
    pub key: String,
    /// Visible screen content (untrusted data).
    pub text: String,
}

impl ScreenObservation {
    pub fn new(obs_seq: u64, key: impl Into<String>, text: impl Into<String>) -> Self {
        ScreenObservation { obs_seq, key: key.into(), text: text.into() }
    }

    /// True when there is a usable screen identity for evidence.
    pub fn has_key(&self) -> bool {
        !self.key.trim().is_empty()
    }
}

/// Semantic verifier seam used by the closed loop and by mocks/decision models.
///
/// Implementations must judge only the supplied fresh screen observation and
/// return `Verified` only when the subgoal's visible condition is true, never
/// merely because the screen changed.
pub trait ConditionVerifier {
    fn verify(&mut self, subgoal: &Subgoal, screen: &ScreenObservation) -> VerificationResult;
}

impl<F> ConditionVerifier for F
where
    F: FnMut(&Subgoal, &ScreenObservation) -> VerificationResult,
{
    fn verify(&mut self, subgoal: &Subgoal, screen: &ScreenObservation) -> VerificationResult {
        self(subgoal, screen)
    }
}

/// One ordered subgoal with its visible condition and bounded history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subgoal {
    /// Stable identifier within the plan.
    pub id: String,
    /// Short imperative description shown in the plan UI.
    pub description: String,
    /// Visible completion condition, normalized to start with `until `.
    pub until: String,
    pub state: SubgoalState,
    #[serde(default)]
    pub attempts: Vec<SubgoalAttempt>,
    #[serde(default)]
    pub evidence: Vec<SubgoalEvidence>,
    /// Latest observation sequence at which this subgoal was checked.
    #[serde(default)]
    last_checked_obs: Option<u64>,
}

impl Subgoal {
    /// Latest observation sequence used to judge this subgoal, if any.
    pub fn last_checked_obs(&self) -> Option<u64> {
        self.last_checked_obs
    }
}

/// One recorded action attempt for a subgoal. A changed screen is recorded
/// but never changes the subgoal's completion state by itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubgoalAttempt {
    pub action: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub changed: bool,
    pub detail: String,
}

/// One semantic verification record for a subgoal with fresh observation
/// sequence and screen identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubgoalEvidence {
    pub obs_seq: u64,
    pub screen_key: String,
    pub result: VerificationResult,
    pub detail: String,
}

/// A proposed subgoal before validation and plan assignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubgoalDraft {
    pub description: String,
    pub until: String,
}

impl SubgoalDraft {
    pub fn new(description: impl Into<String>, until: impl Into<String>) -> Self {
        SubgoalDraft { description: description.into(), until: until.into() }
    }
}

/// One semantic verification transition returned by the plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationUpdate {
    pub subgoal_id: String,
    /// Verdict supplied (also present when stale evidence was ignored).
    pub result: VerificationResult,
    /// State after applying a fresh verdict (unchanged when `fresh` is false).
    pub state: SubgoalState,
    /// True when a fresh `Verified` marked an untouched subgoal `Skipped`.
    pub skipped: bool,
    /// False when the observation was stale/missing or had no screen identity;
    /// stale evidence never marks a subgoal done.
    pub fresh: bool,
    /// True when every subgoal is `Done` or `Skipped`.
    pub goal_complete: bool,
    /// True when the screen contradicted the expected state and the unfinished
    /// tail should be replanned.
    pub needs_replan: bool,
}

/// Persisted interruption checkpoint: the full plan plus the exact next
/// subgoal position/identity to resume at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanCheckpoint {
    pub reason: String,
    /// Index of the first unfinished subgoal when checkpointed, or the number
    /// of subgoals when the plan was complete.
    pub next_index: usize,
    /// Identity of that next subgoal, when one remained.
    pub next_subgoal_id: Option<String>,
    pub plan: GoalPlan,
}

/// Ordered subgoals with visible conditions and closed-loop state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalPlan {
    pub objective: String,
    pub subgoals: Vec<Subgoal>,
    /// Set when the screen contradicts the expected plan state and the
    /// unfinished tail needs replanning.
    #[serde(default)]
    pub replan_reason: Option<String>,
    #[serde(default = "default_next_id")]
    next_id: u64,
    #[serde(default)]
    evidence_seq: u64,
}

fn default_next_id() -> u64 {
    1
}

impl GoalPlan {
    /// Build and validate a fresh plan from proposed subgoals. Every subgoal
    /// starts `Pending`; conditions are normalized to `until ...`.
    pub fn from_drafts(objective: &str, drafts: Vec<SubgoalDraft>) -> Result<Self, String> {
        let objective = clip_chars(&tidy(objective), MAX_OBJECTIVE_CHARS);
        if objective.is_empty() {
            return Err("a plan needs a non-empty objective".to_string());
        }
        if drafts.is_empty() {
            return Err("a plan needs at least one subgoal".to_string());
        }
        if drafts.len() > MAX_SUBGOALS {
            return Err(format!("a plan may have at most {MAX_SUBGOALS} subgoals"));
        }
        let mut subgoals = Vec::with_capacity(drafts.len());
        for (i, draft) in drafts.into_iter().enumerate() {
            let (description, until) = validate_draft(draft, i)?;
            subgoals.push(Subgoal {
                id: format!("s{}", i + 1),
                description,
                until,
                state: SubgoalState::Pending,
                attempts: Vec::new(),
                evidence: Vec::new(),
                last_checked_obs: None,
            });
        }
        let next_id = subgoals.len() as u64 + 1;
        Ok(GoalPlan { objective, subgoals, replan_reason: None, next_id, evidence_seq: 0 })
    }

    /// Validate a planner model's parsed JSON proposal of the shape
    /// `{"subgoals":[{"description":"...","until":"until ..."}]}`.
    pub fn validate_model_output(objective: &str, value: &Value) -> Result<Self, String> {
        validate_model_plan(objective, value)
    }

    /// Parse and validate a model's raw plan answer, tolerating a thinking
    /// prefix and markdown fences around one JSON object.
    pub fn parse_model_text(objective: &str, raw: &str) -> Result<Self, String> {
        parse_model_plan_text(objective, raw)
    }

    /// Validate a restored plan without changing it.
    pub fn validate(&self) -> Result<(), String> {
        if self.subgoals.is_empty() {
            if self.objective.trim().is_empty() {
                return Ok(());
            }
            return Err("a plan with an objective needs at least one subgoal".to_string());
        }
        if self.objective.trim().is_empty() {
            return Err("a plan needs a non-empty objective".to_string());
        }
        if tidy(&self.objective).is_empty() || self.objective.chars().count() > MAX_OBJECTIVE_CHARS {
            return Err(format!("a plan objective must be at most {MAX_OBJECTIVE_CHARS} characters"));
        }
        if self.subgoals.len() > MAX_SUBGOALS {
            return Err(format!("a plan may have at most {MAX_SUBGOALS} subgoals"));
        }
        let mut ids = std::collections::HashSet::new();
        for (i, sg) in self.subgoals.iter().enumerate() {
            if sg.id.trim().is_empty() || !ids.insert(sg.id.as_str()) {
                return Err(format!("subgoal {} has a missing or duplicate id", i + 1));
            }
            if tidy(&sg.description).is_empty() || sg.description.chars().count() > MAX_DESCRIPTION_CHARS {
                return Err(format!("subgoal {} has an invalid description", i + 1));
            }
            let until = normalize_visible_condition(&sg.until).map_err(|e| format!("subgoal {}: {e}", i + 1))?;
            if until != sg.until {
                return Err(format!("subgoal {} condition is not normalized", i + 1));
            }
            if sg.attempts.len() > MAX_SUBGOAL_ATTEMPTS || sg.evidence.len() > MAX_SUBGOAL_EVIDENCE {
                return Err(format!("subgoal {} history is not bounded", i + 1));
            }
            if sg.state.is_finished()
                && !sg.evidence.iter().any(|e| e.result == VerificationResult::Verified)
            {
                return Err(format!(
                    "subgoal {} is marked {} without verified screen evidence",
                    i + 1,
                    sg.state.as_str()
                ));
            }
        }
        Ok(())
    }

    /// Index of the first unfinished subgoal (pending, active or failed).
    pub fn current_index(&self) -> Option<usize> {
        self.subgoals.iter().position(|s| !s.state.is_finished())
    }

    /// The next subgoal needing work.
    pub fn current_subgoal(&self) -> Option<&Subgoal> {
        self.current_index().and_then(|i| self.subgoals.get(i))
    }

    /// The next subgoal needing work, mutably.
    pub fn current_subgoal_mut(&mut self) -> Option<&mut Subgoal> {
        let i = self.current_index()?;
        self.subgoals.get_mut(i)
    }

    /// True only when the plan has subgoals and every one is semantically
    /// `Done` or `Skipped`; any pending, active or failed subgoal keeps the
    /// goal incomplete.
    pub fn is_complete(&self) -> bool {
        !self.subgoals.is_empty() && self.subgoals.iter().all(|s| s.state.is_finished())
    }

    /// Mark the first unfinished subgoal `Active` when it is still `Pending`.
    pub fn activate_current(&mut self) -> Option<usize> {
        let idx = self.current_index()?;
        let sg = &mut self.subgoals[idx];
        if sg.state == SubgoalState::Pending {
            sg.state = SubgoalState::Active;
        }
        Some(idx)
    }

    /// Resume after an interruption/restart at the exact next subgoal. Pending
    /// becomes active; an active subgoal stays active; a failed subgoal stays
    /// failed so replanning/retry remains visible.
    pub fn resume(&mut self) -> Option<usize> {
        self.activate_current()
    }

    /// Retry the current subgoal after a failure, clearing its failed state and
    /// the pending replan request when no failed subgoal remains.
    pub fn retry_current(&mut self) -> Option<usize> {
        let idx = self.current_index()?;
        let sg = &mut self.subgoals[idx];
        if matches!(sg.state, SubgoalState::Pending | SubgoalState::Failed) {
            sg.state = SubgoalState::Active;
        }
        if !self.subgoals.iter().any(|s| s.state == SubgoalState::Failed) {
            self.replan_reason = None;
        }
        Some(idx)
    }

    /// True when the current screen contradicted the expected plan state.
    pub fn needs_replan(&self) -> bool {
        self.replan_reason.is_some()
            || self.current_subgoal().is_some_and(|s| s.state == SubgoalState::Failed)
    }

    /// Record an action attempt on the current subgoal. A screen key change is
    /// stored as an attempt fact but never completes the subgoal; semantic
    /// verification must still judge the visible condition on fresh evidence.
    pub fn record_attempt(
        &mut self,
        action: &str,
        before: Option<&str>,
        after: Option<&str>,
        detail: &str,
    ) -> Option<bool> {
        let idx = self.current_index()?;
        let changed = matches!((before, after), (Some(a), Some(b)) if !a.trim().is_empty() && !b.trim().is_empty() && a != b);
        let attempt = SubgoalAttempt {
            action: clip_chars(&tidy(action), 160),
            before: before.map(|s| clip_chars(s.trim(), 180)),
            after: after.map(|s| clip_chars(s.trim(), 180)),
            changed,
            detail: clip_chars(&tidy(detail), 220),
        };
        let sg = &mut self.subgoals[idx];
        if sg.state == SubgoalState::Pending {
            sg.state = SubgoalState::Active;
        }
        sg.attempts.push(attempt);
        let overflow = sg.attempts.len().saturating_sub(MAX_SUBGOAL_ATTEMPTS);
        if overflow > 0 {
            sg.attempts.drain(0..overflow);
        }
        Some(changed)
    }

    /// Apply an explicit semantic verdict for the current subgoal. Stale or
    /// identity-less observations are ignored (`fresh == false`). A fresh
    /// `Verified` marks an untouched pending subgoal `Skipped` (already visible)
    /// and an attempted/active one `Done`, then the next unfinished subgoal
    /// becomes current. `Unmet` never advances; `Blocked` marks the subgoal
    /// `Failed` and requests replanning of the unfinished tail.
    pub fn apply_verification(
        &mut self,
        screen: &ScreenObservation,
        result: VerificationResult,
        detail: &str,
    ) -> Option<VerificationUpdate> {
        let idx = self.current_index()?;
        let fresh = screen.has_key()
            && self.subgoals[idx].last_checked_obs.is_none_or(|last| screen.obs_seq > last);
        let detail = tidy(detail);
        if !fresh {
            let state = self.subgoals[idx].state;
            return Some(self.make_update(idx, result, state, false, false));
        }
        self.evidence_seq = self.evidence_seq.saturating_add(1);
        let detail_text = if detail.is_empty() { result.as_str().to_string() } else { detail.clone() };
        let evidence = SubgoalEvidence {
            obs_seq: screen.obs_seq,
            screen_key: clip_chars(screen.key.trim(), 180),
            result,
            detail: clip_chars(&detail_text, 220),
        };
        let mut skipped = false;
        {
            let sg = &mut self.subgoals[idx];
            sg.last_checked_obs = Some(screen.obs_seq);
            sg.evidence.push(evidence);
            let overflow = sg.evidence.len().saturating_sub(MAX_SUBGOAL_EVIDENCE);
            if overflow > 0 {
                sg.evidence.drain(0..overflow);
            }
            match result {
                VerificationResult::Verified => {
                    if sg.state == SubgoalState::Pending && sg.attempts.is_empty() {
                        sg.state = SubgoalState::Skipped;
                        skipped = true;
                    } else {
                        sg.state = SubgoalState::Done;
                    }
                }
                VerificationResult::Unmet => {
                    if sg.state == SubgoalState::Pending {
                        sg.state = SubgoalState::Active;
                    }
                }
                VerificationResult::Blocked => {
                    sg.state = SubgoalState::Failed;
                }
            }
        }
        if result == VerificationResult::Verified && !self.subgoals.iter().any(|s| s.state == SubgoalState::Failed) {
            self.replan_reason = None;
        }
        if result == VerificationResult::Blocked {
            self.replan_reason = Some(if detail.is_empty() {
                "screen state contradicts the expected plan state".to_string()
            } else {
                clip_chars(&detail, 220)
            });
        }
        let state = self.subgoals[idx].state;
        Some(self.make_update(idx, result, state, skipped, true))
    }

    fn make_update(
        &self,
        idx: usize,
        result: VerificationResult,
        state: SubgoalState,
        skipped: bool,
        fresh: bool,
    ) -> VerificationUpdate {
        VerificationUpdate {
            subgoal_id: self.subgoals[idx].id.clone(),
            result,
            state,
            skipped,
            fresh,
            goal_complete: self.is_complete(),
            needs_replan: self.needs_replan(),
        }
    }

    /// Ask a semantic verifier about the current subgoal using a fresh screen
    /// observation, then apply the verdict. Missing identity or stale
    /// observation sequence returns a non-fresh update without consulting the
    /// verifier or changing any subgoal state.
    pub fn verify_current(
        &mut self,
        screen: &ScreenObservation,
        verifier: &mut dyn ConditionVerifier,
    ) -> Option<VerificationUpdate> {
        let idx = self.current_index()?;
        let fresh = screen.has_key()
            && self.subgoals[idx].last_checked_obs.is_none_or(|last| screen.obs_seq > last);
        if !fresh {
            let state = self.subgoals[idx].state;
            return Some(self.make_update(idx, VerificationResult::Unmet, state, false, false));
        }
        let result = verifier.verify(&self.subgoals[idx], screen);
        self.apply_verification(screen, result, "semantic verifier")
    }

    /// Skip leading subgoals whose visible conditions are already true on this
    /// screen, stopping at the first unmet/blocked condition. Verification
    /// still uses fresh semantic checks; later subgoals on the same screen each
    /// have their own observation history.
    pub fn skip_already_done(
        &mut self,
        screen: &ScreenObservation,
        verifier: &mut dyn ConditionVerifier,
    ) -> Vec<VerificationUpdate> {
        let mut updates = Vec::new();
        while self.current_index().is_some() {
            let Some(update) = self.verify_current(screen, verifier) else {
                break;
            };
            let done = update.fresh && update.result == VerificationResult::Verified;
            updates.push(update);
            if !done {
                break;
            }
            if self.is_complete() || updates.len() >= MAX_SUBGOALS {
                break;
            }
        }
        updates
    }

    /// Re-check every subgoal's condition against one fresh screen observation
    /// without mutating the plan. Useful as a final all-subgoal end-state gate.
    pub fn end_state_visible(&self, screen: &ScreenObservation, verifier: &mut dyn ConditionVerifier) -> bool {
        !self.subgoals.is_empty()
            && screen.has_key()
            && self.subgoals.iter().all(|sg| verifier.verify(sg, screen) == VerificationResult::Verified)
    }

    /// Mark the current subgoal failed/blocked and request a replan.
    pub fn mark_current_blocked(&mut self, reason: &str) -> bool {
        let Some(idx) = self.current_index() else {
            return false;
        };
        self.subgoals[idx].state = SubgoalState::Failed;
        let reason = tidy(reason);
        self.replan_reason = Some(if reason.is_empty() {
            "screen state contradicts the expected plan state".to_string()
        } else {
            clip_chars(&reason, 220)
        });
        true
    }

    /// Replace the unfinished tail with validated proposed subgoals, preserving
    /// the completed/skipped prefix and all of its evidence. The current failed
    /// or pending subgoal and everything after it are replaced.
    pub fn replan(&mut self, drafts: Vec<SubgoalDraft>) -> Result<(), String> {
        if self.objective.trim().is_empty() {
            return Err("cannot replan a plan with no objective".to_string());
        }
        if drafts.is_empty() {
            return Err("a replan needs at least one subgoal".to_string());
        }
        if drafts.len() > MAX_SUBGOALS {
            return Err(format!("a plan may have at most {MAX_SUBGOALS} subgoals"));
        }
        let keep = self.subgoals.iter().take_while(|s| s.state.is_finished()).count();
        if keep == self.subgoals.len() && !self.subgoals.is_empty() {
            return Err("cannot replan a completed plan".to_string());
        }
        if keep + drafts.len() > MAX_SUBGOALS {
            return Err(format!(
                "replan would exceed {MAX_SUBGOALS} subgoals (keeping {keep} finished)"
            ));
        }
        let mut validated = Vec::with_capacity(drafts.len());
        for (i, draft) in drafts.into_iter().enumerate() {
            validated.push(validate_draft(draft, i)?);
        }
        let mut next_id = self.next_id.max(self.subgoals.len() as u64 + 1);
        let mut fresh = Vec::with_capacity(validated.len());
        for (description, until) in validated {
            fresh.push(Subgoal {
                id: format!("s{next_id}"),
                description,
                until,
                state: SubgoalState::Pending,
                attempts: Vec::new(),
                evidence: Vec::new(),
                last_checked_obs: None,
            });
            next_id = next_id.saturating_add(1);
        }
        self.subgoals.truncate(keep);
        self.subgoals.extend(fresh);
        self.next_id = next_id;
        self.replan_reason = None;
        Ok(())
    }

    /// Snapshot the full plan and exact next subgoal for an interruption
    /// checkpoint. States, attempts and verification evidence are preserved.
    pub fn checkpoint(&self, reason: &str) -> PlanCheckpoint {
        let next_index = self.current_index().unwrap_or(self.subgoals.len());
        PlanCheckpoint {
            reason: clip_chars(&tidy(reason), 220),
            next_index,
            next_subgoal_id: self.current_subgoal().map(|s| s.id.clone()),
            plan: self.clone(),
        }
    }

    /// JSON wrapper around [`GoalPlan::checkpoint`].
    pub fn checkpoint_json(&self, reason: &str) -> Value {
        serde_json::to_value(self.checkpoint(reason)).unwrap_or(Value::Null)
    }

    /// Restore a checkpointed plan and resume at its exact next subgoal.
    pub fn from_checkpoint(cp: &PlanCheckpoint) -> Result<Self, String> {
        let mut plan = cp.plan.clone();
        plan.validate()?;
        let current = plan.current_index().unwrap_or(plan.subgoals.len());
        if current != cp.next_index {
            return Err(format!(
                "checkpoint next subgoal index {} does not match plan position {current}",
                cp.next_index
            ));
        }
        let current_id = plan.current_subgoal().map(|s| s.id.as_str());
        if current_id != cp.next_subgoal_id.as_deref() {
            return Err("checkpoint next subgoal id does not match plan position".to_string());
        }
        plan.resume();
        Ok(plan)
    }

    /// Restore a checkpoint from JSON produced by [`GoalPlan::checkpoint_json`].
    pub fn from_checkpoint_json(value: &Value) -> Result<Self, String> {
        let cp: PlanCheckpoint = serde_json::from_value(value.clone())
            .map_err(|e| format!("checkpoint JSON was not understood ({e})"))?;
        Self::from_checkpoint(&cp)
    }

    /// Full-fidelity JSON serialization of the plan.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Restore and validate a full-fidelity plan JSON value.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let plan: GoalPlan = serde_json::from_value(value.clone())
            .map_err(|e| format!("plan JSON was not understood ({e})"))?;
        plan.validate()?;
        Ok(plan)
    }

    /// Display labels for the existing `Tell::plan` / `Tell::more` UI, one
    /// line per subgoal with its visible completion condition.
    pub fn step_labels(&self) -> Vec<String> {
        self.subgoals.iter().map(|s| format!("{} — {}", s.description, s.until)).collect()
    }

    /// Encode each subgoal as a compact JSON string for `TaskState::steps`.
    /// Prefer [`GoalPlan::to_task_state_json`] when a full plan record can be
    /// stored; this helper keeps compatibility with a plain string list.
    pub fn to_task_steps(&self) -> Vec<String> {
        self.subgoals.iter().filter_map(|s| serde_json::to_string(s).ok()).collect()
    }

    /// Restore a plan from persisted `TaskState` steps. Encoded subgoal JSON
    /// entries preserve states, attempts and evidence. Legacy plain labels are
    /// restored `Pending` (with visible conditions) without fabricating
    /// completion evidence; `next` is accepted for TaskState compatibility.
    pub fn from_task_steps(goal: &str, steps: &[String], next: usize) -> Result<Self, String> {
        let _ = next;
        if steps.is_empty() {
            return Err("no persisted plan steps".to_string());
        }
        if steps.len() > MAX_SUBGOALS {
            return Err(format!("a plan may have at most {MAX_SUBGOALS} subgoals"));
        }
        let mut subgoals = Vec::with_capacity(steps.len());
        for (i, step) in steps.iter().enumerate() {
            if let Ok(sg) = serde_json::from_str::<Subgoal>(step) {
                subgoals.push(sg);
                continue;
            }
            let description = clip_chars(&tidy(step), MAX_DESCRIPTION_CHARS);
            if description.is_empty() {
                continue;
            }
            let prefix = "until the screen visibly shows: ";
            let remaining = MAX_CONDITION_CHARS.saturating_sub(prefix.chars().count());
            let until = normalize_visible_condition(&format!("{prefix}{}", clip_chars(&description, remaining)))
                .map_err(|e| format!("step {}: {e}", i + 1))?;
            subgoals.push(Subgoal {
                id: format!("step{}", i + 1),
                description,
                until,
                state: SubgoalState::Pending,
                attempts: Vec::new(),
                evidence: Vec::new(),
                last_checked_obs: None,
            });
        }
        if subgoals.is_empty() {
            return Err("no usable persisted plan steps".to_string());
        }
        let objective = clip_chars(&tidy(goal), MAX_OBJECTIVE_CHARS);
        let plan = GoalPlan {
            objective,
            next_id: subgoals.len() as u64 + 1,
            subgoals,
            replan_reason: None,
            evidence_seq: 0,
        };
        plan.validate()?;
        Ok(plan)
    }

    /// JSON-friendly task checkpoint containing both the full plan and a
    /// `Tell`-ready step list. `goal`, `steps` and `next` mirror TaskState.
    pub fn to_task_state_json(&self) -> Value {
        json!({
            "goal": self.objective,
            "steps": self.step_labels(),
            "next": self.current_index(),
            "plan": self.to_json(),
        })
    }

    /// Restore a plan from [`GoalPlan::to_task_state_json`], or from a legacy
    /// `{goal, steps, next}` record using [`GoalPlan::from_task_steps`].
    pub fn from_task_state_json(value: &Value) -> Result<Self, String> {
        if let Some(plan) = value.get("plan").filter(|p| !p.is_null()) {
            return Self::from_json(plan);
        }
        let goal = value.get("goal").and_then(Value::as_str).unwrap_or("");
        let steps: Vec<String> = value
            .get("steps")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let next = value.get("next").and_then(Value::as_u64).unwrap_or(0) as usize;
        Self::from_task_steps(goal, &steps, next)
    }
}

/// Whether a request is non-trivial enough to build an ordered plan first.
///
/// No keyword or verb list is consulted. Callers may pass a model/parser step
/// estimate in `provided_steps` (0 when unknown); two or more provided steps
/// need a plan. Otherwise explicit structural clauses in the objective
/// (newlines, `;`, sentence punctuation, structural arrows) are counted, and
/// more than one clause needs a plan. A single explicit clause with no
/// multi-step signal is the trivial fast path and may bypass the planner.
pub fn needs_plan(objective: &str, provided_steps: usize) -> bool {
    if objective.trim().is_empty() {
        return false;
    }
    provided_steps >= 2 || objective_clauses(objective).len() > 1
}

/// [`needs_plan`] with an explicit semantic-complexity flag from a model or
/// caller. A flagged complex objective builds a plan even when structurally
/// it looks like one clause.
pub fn needs_plan_with_complexity(objective: &str, provided_steps: usize, complex: bool) -> bool {
    complex || needs_plan(objective, provided_steps)
}

/// Split an objective into explicit structural clauses using punctuation and
/// line boundaries only (no lexical keyword/verb matching). Decimal dots and
/// dotted names without surrounding whitespace are not split.
pub fn objective_clauses(objective: &str) -> Vec<String> {
    let chars: Vec<char> = objective.chars().collect();
    let mut clauses = Vec::new();
    let mut current = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let arrow = (c == '-' && next == Some('>')) || (c == '=' && next == Some('>'));
        if arrow {
            push_clause(&mut clauses, &mut current);
            i += 2;
            continue;
        }
        let sentence_end = matches!(c, '.' | '!' | '?')
            && next.is_none_or(|n| n.is_whitespace() || matches!(n, '"' | '\'' | ')' | ']' | '}' | '”' | '’'));
        if matches!(c, '\n' | '\r' | ';' | '→' | '⇒') || sentence_end {
            push_clause(&mut clauses, &mut current);
            i += 1;
            continue;
        }
        current.push(c);
        i += 1;
    }
    push_clause(&mut clauses, &mut current);
    clauses
}

/// Deterministic fallback plan when no planner model is available.
///
/// Uses explicit structural clauses when present; otherwise the whole
/// objective becomes one subgoal whose visible condition asks for the full
/// requested end state on screen. Intermediate steps implied semantically are
/// supplied by a planner model when configured, never by keyword rules here.
pub fn make_fallback_plan(objective: &str) -> GoalPlan {
    let objective_clean = clip_chars(&tidy(objective), MAX_OBJECTIVE_CHARS);
    if objective_clean.is_empty() {
        return GoalPlan {
            objective: String::new(),
            subgoals: Vec::new(),
            replan_reason: None,
            next_id: 1,
            evidence_seq: 0,
        };
    }
    let clauses = objective_clauses(objective);
    let segments: Vec<String> = if clauses.is_empty() { vec![objective_clean.clone()] } else { clauses };
    let grouped: Vec<String> = if segments.len() <= MAX_SUBGOALS {
        segments
    } else {
        let mut out: Vec<String> = segments[..MAX_SUBGOALS - 1].to_vec();
        out.push(segments[MAX_SUBGOALS - 1..].join("; "));
        out
    };
    let prefix = "until the screen visibly shows: ";
    let remaining = MAX_CONDITION_CHARS.saturating_sub(prefix.chars().count());
    let drafts: Vec<SubgoalDraft> = grouped
        .into_iter()
        .map(|segment| {
            let description = clip_chars(&segment, MAX_DESCRIPTION_CHARS);
            let until = format!("{prefix}{}", clip_chars(&segment, remaining));
            SubgoalDraft::new(description, until)
        })
        .collect();
    match GoalPlan::from_drafts(&objective_clean, drafts) {
        Ok(plan) => plan,
        Err(_) => {
            // Defensive single-subgoal fallback; all fields are clipped and
            // normalized by construction, so this path should be unreachable.
            let description = clip_chars(&objective_clean, MAX_DESCRIPTION_CHARS);
            let until = format!("{prefix}{}", clip_chars(&objective_clean, remaining));
            let until = normalize_visible_condition(&until)
                .unwrap_or_else(|_| "until the requested end state is visibly shown".to_string());
            GoalPlan {
                objective: objective_clean,
                subgoals: vec![Subgoal {
                    id: "s1".to_string(),
                    description,
                    until,
                    state: SubgoalState::Pending,
                    attempts: Vec::new(),
                    evidence: Vec::new(),
                    last_checked_obs: None,
                }],
                replan_reason: None,
                next_id: 2,
                evidence_seq: 0,
            }
        }
    }
}

/// Lowercase word tokens of a text: maximal runs of letters or digits.
/// Punctuation and spacing are the only separators, so no language rules apply.
pub fn word_tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Structural check of a model's split of a request into ordered steps.
///
/// The steps' words, joined in order, must be an in-order subsequence of the
/// request's words: nothing invented, nothing repeated beyond what was said.
/// Words the split leaves out (joining words, side remarks) are fine. A single
/// step is kept only when it is a prefix of the request (the rest is a remark);
/// any other single step means the whole request is the one step.
pub fn validate_split(request: &str, steps: &[String]) -> Result<Vec<String>, String> {
    if steps.is_empty() {
        return Err("the split has no steps".into());
    }
    if steps.len() > MAX_STEPS {
        return Err(format!("the split has {} steps, more than {MAX_STEPS}", steps.len()));
    }
    let request_words = word_tokens(request);
    if request_words.is_empty() {
        return Err("the request has no words".into());
    }
    let mut cleaned = Vec::with_capacity(steps.len());
    let mut joined: Vec<String> = Vec::new();
    for step in steps {
        let text = tidy(step);
        let tokens = word_tokens(&text);
        if tokens.is_empty() {
            return Err("a step has no words".into());
        }
        joined.extend(tokens);
        cleaned.push(text);
    }
    // In-order subsequence: every step word must be matched by a later request word.
    let mut at = 0usize;
    for word in &joined {
        match request_words[at..].iter().position(|w| w == word) {
            Some(offset) => at += offset + 1,
            None => return Err(format!("the steps add or repeat a word the request does not say: {word}")),
        }
    }
    if cleaned.len() == 1 && !request_words.starts_with(&joined) {
        return Ok(vec![tidy(request)]);
    }
    Ok(cleaned)
}

/// A structured plan whose subgoals are the given steps, in order. Each step
/// is verified by its own visible condition, built from the step text.
pub fn plan_from_steps(objective: &str, steps: &[String]) -> Option<GoalPlan> {
    let objective_clean = clip_chars(&tidy(objective), MAX_OBJECTIVE_CHARS);
    let prefix = "until the screen visibly shows: ";
    let remaining = MAX_CONDITION_CHARS.saturating_sub(prefix.chars().count());
    let drafts: Vec<SubgoalDraft> = steps
        .iter()
        .map(|step| {
            let description = clip_chars(&tidy(step), MAX_DESCRIPTION_CHARS);
            let until = format!("{prefix}{}", clip_chars(&tidy(step), remaining));
            SubgoalDraft::new(description, until)
        })
        .collect();
    GoalPlan::from_drafts(&objective_clean, drafts).ok()
}

/// Validate parsed planner JSON against the subgoal proposal schema.
pub fn validate_model_plan(objective: &str, value: &Value) -> Result<GoalPlan, String> {
    let items = value
        .get("subgoals")
        .and_then(Value::as_array)
        .ok_or_else(|| "plan JSON needs a \"subgoals\" array".to_string())?;
    if items.is_empty() {
        return Err("plan JSON has no subgoals".to_string());
    }
    if items.len() > MAX_SUBGOALS {
        return Err(format!("plan JSON has more than {MAX_SUBGOALS} subgoals"));
    }
    let mut drafts = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("subgoal {} needs a description string", i + 1))?;
        let until = item
            .get("until")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("subgoal {} needs an until condition string", i + 1))?;
        drafts.push(SubgoalDraft::new(description, until));
    }
    GoalPlan::from_drafts(objective, drafts)
}

/// Parse and validate a raw model plan answer (one JSON object, optionally
/// preceded by a thinking marker or wrapped in markdown fences).
pub fn parse_model_plan_text(objective: &str, raw: &str) -> Result<GoalPlan, String> {
    let value = json_object_from_text(raw)?;
    validate_model_plan(objective, &value)
}

/// Normalize a visible condition so it is non-empty and starts with `until `.
pub fn normalize_visible_condition(condition: &str) -> Result<String, String> {
    let raw = tidy(condition);
    if raw.is_empty() {
        return Err("visible completion condition is empty".to_string());
    }
    let prefixed = raw.get(..5).filter(|p| p.eq_ignore_ascii_case("until")).and_then(|_| {
        let rest = &raw[5..];
        let boundary = rest.chars().next().is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        if boundary {
            Some(rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ':' | ',' | '-' | '—')).trim())
        } else {
            None
        }
    });
    let body = prefixed.unwrap_or(raw.as_str());
    if body.is_empty() || !body.chars().any(|c| c.is_alphanumeric()) {
        return Err("visible completion condition needs a visible end state".to_string());
    }
    let normalized = format!("until {body}");
    if normalized.chars().count() > MAX_CONDITION_CHARS {
        return Err(format!("visible completion condition is longer than {MAX_CONDITION_CHARS} characters"));
    }
    Ok(normalized)
}

fn validate_draft(draft: SubgoalDraft, index: usize) -> Result<(String, String), String> {
    let description = tidy(&draft.description);
    if description.is_empty() {
        return Err(format!("subgoal {} has no description", index + 1));
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "subgoal {} description is longer than {MAX_DESCRIPTION_CHARS} characters",
            index + 1
        ));
    }
    let until = normalize_visible_condition(&draft.until).map_err(|e| format!("subgoal {}: {e}", index + 1))?;
    Ok((description, until))
}

fn push_clause(clauses: &mut Vec<String>, current: &mut String) {
    let t = tidy(current);
    if !t.is_empty() {
        clauses.push(t);
    }
    current.clear();
}

fn json_object_from_text(raw: &str) -> Result<Value, String> {
    let mut text = raw.trim();
    for p in ["thinking\n", "thinking\r\n", "thinking"] {
        if let Some(r) = text.strip_prefix(p) {
            text = r.trim_start();
        }
    }
    for fence in ["```json", "```text", "```"] {
        if text.starts_with(fence) && text.ends_with("```") && text.len() >= fence.len() + 3 {
            text = text[fence.len()..text.len() - 3].trim();
        }
    }
    let start = text.find('{').ok_or_else(|| "the model did not answer with a JSON object".to_string())?;
    let end = text.rfind('}').filter(|e| *e >= start).ok_or_else(|| "the model JSON was incomplete".to_string())?;
    serde_json::from_str(&text[start..=end]).map_err(|e| format!("the model JSON was not understood ({e})"))
}

fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip_chars(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_verifier(subgoal: &Subgoal, screen: &ScreenObservation) -> VerificationResult {
        if screen.text.contains("contradiction-marker") {
            return VerificationResult::Blocked;
        }
        let marker = match subgoal.until.as_str() {
            "until the Zorblax panel is shown" => "zorblax-ready",
            "until the Vexilith value reads ready" => "vexilith-ready",
            "until the Quorb banner is visible" => "quorb-ready",
            "until the Mimble finish marker is visible" => "mimble-ready",
            _ => return VerificationResult::Unmet,
        };
        if screen.text.contains(marker) {
            VerificationResult::Verified
        } else {
            VerificationResult::Unmet
        }
    }

    #[test]
    fn split_validation_allows_dropped_joining_words_and_rejects_invented_or_repeated_words() {
        let request = "open the calculator, then press 1, then press 2";
        let steps: Vec<String> = ["open the calculator", "press 1", "press 2"].iter().map(|s| s.to_string()).collect();
        assert_eq!(validate_split(request, &steps).unwrap(), steps, "joining words left out is fine");
        let invented: Vec<String> = ["open the calculator", "press 1", "press 2 now"].iter().map(|s| s.to_string()).collect();
        assert!(validate_split(request, &invented).is_err(), "an invented word is rejected");
        let repeated: Vec<String> = ["press five", "press five"].iter().map(|s| s.to_string()).collect();
        assert_eq!(validate_split("press five, press five", &repeated).unwrap(), repeated, "said twice, so twice");
        assert!(validate_split("press five", &repeated).is_err(), "a step said once is not repeated");
    }

    #[test]
    fn split_validation_accepts_arabic_words_in_order() {
        let request = "افتح الحاسبة ثم اضغط واحد";
        let steps: Vec<String> = ["افتح الحاسبة", "اضغط واحد"].iter().map(|s| s.to_string()).collect();
        assert_eq!(validate_split(request, &steps).unwrap(), steps);
        assert_eq!(word_tokens(request).len(), 5);
    }

    #[test]
    fn one_step_split_is_kept_only_when_it_is_a_prefix_otherwise_the_whole_request_is_one_step() {
        let prefix = validate_split("open the calculator, thanks for that", &["open the calculator".to_string()]).unwrap();
        assert_eq!(prefix, vec!["open the calculator".to_string()], "the rest is a remark");
        let whole = validate_split("what is 509 times 100", &["509 times 100".to_string()]).unwrap();
        assert_eq!(whole, vec!["what is 509 times 100".to_string()], "not a prefix, so the request stays whole");
    }

    #[test]
    fn needs_plan_bypasses_trivial_single_step_and_uses_structure_or_step_count() {
        let trivial = "Adjust the Flamber dial to the center";
        assert!(!needs_plan(trivial, 0));
        assert!(!needs_plan(trivial, 1));
        assert!(!needs_plan("", 4));
        let multi = "Prepare the Zorblax panel; confirm the Vexilith value";
        assert!(needs_plan(multi, 0));
        assert!(needs_plan(multi, 1));
        assert!(needs_plan(trivial, 2));
        assert!(needs_plan_with_complexity(trivial, 1, true));
        assert!(!needs_plan_with_complexity(trivial, 1, false));
        let clauses = objective_clauses("First Zorblax line.\nSecond Vexilith line -> Third Quorb line");
        assert_eq!(clauses.len(), 3);
    }

    #[test]
    fn fallback_plan_has_ordered_subgoals_each_with_until_condition() {
        let objective = "Prepare the Zorblax panel; confirm the Vexilith value\nReview the Quorb banner.";
        let plan = make_fallback_plan(objective);
        assert_eq!(plan.subgoals.len(), 3);
        assert!(plan.subgoals.iter().all(|s| s.state == SubgoalState::Pending && s.until.starts_with("until ")));
        assert!(plan.subgoals[0].description.contains("Zorblax"));
        assert!(plan.subgoals[1].description.contains("Vexilith"));
        assert!(plan.subgoals[2].description.contains("Quorb"));
        assert_eq!(plan.current_index(), Some(0));
        assert!(!plan.is_complete());
        let single = make_fallback_plan("Adjust the Flamber dial to the center");
        assert_eq!(single.subgoals.len(), 1);
        assert!(single.subgoals[0].until.starts_with("until "));
        assert_eq!(make_fallback_plan("   ").subgoals.len(), 0);
    }

    #[test]
    fn model_plan_validation_normalizes_conditions_and_rejects_bad_shapes() {
        let objective = "Prepare the Zorblax handoff with its implied Vexilith step";
        let proposal = json!({
            "subgoals": [
                {"description": "Prepare the Zorblax surface", "until": "the Zorblax panel is shown"},
                {"description": "Carry the implied Vexilith handoff", "until": "until the Vexilith value reads ready"},
                {"description": "Finish the Quorb end state", "until": "UNTIL: the Quorb banner is visible"}
            ]
        });
        let plan = validate_model_plan(objective, &proposal).expect("valid model plan");
        assert_eq!(plan.subgoals.len(), 3);
        assert_eq!(plan.subgoals[0].until, "until the Zorblax panel is shown");
        assert_eq!(plan.subgoals[1].until, "until the Vexilith value reads ready");
        assert_eq!(plan.subgoals[2].until, "until the Quorb banner is visible");
        assert!(plan.subgoals.iter().all(|s| s.state == SubgoalState::Pending));
        assert_eq!(plan.subgoals[1].description, "Carry the implied Vexilith handoff");

        let raw = "thinking\n```json\n{\"subgoals\":[{\"description\":\"Hold the Mimble shell\",\"until\":\"until the Mimble finish marker is visible\"}]}\n```";
        let parsed = parse_model_plan_text("Hold the Mimble shell", raw).expect("fenced plan");
        assert_eq!(parsed.subgoals.len(), 1);

        for bad in [
            json!({}),
            json!({"subgoals": []}),
            json!({"subgoals": [{"description": "No condition"}]}),
            json!({"subgoals": [{"until": "until only a condition"}]}),
            json!({"subgoals": [{"description": "Empty condition", "until": "until ..."}]}),
        ] {
            assert!(validate_model_plan("bad fixture", &bad).is_err(), "{bad}");
        }
        assert!(parse_model_plan_text("bad fixture", "not json").is_err());
    }

    #[test]
    fn semantic_loop_skips_already_done_and_requires_each_condition() {
        let plan_drafts = vec![
            SubgoalDraft::new("Prepare the Zorblax surface", "until the Zorblax panel is shown"),
            SubgoalDraft::new("Carry the implied Vexilith step", "until the Vexilith value reads ready"),
            SubgoalDraft::new("Finish the Mimble marker", "until the Mimble finish marker is visible"),
        ];
        let mut plan = GoalPlan::from_drafts("Complete the invented Zorblax task", plan_drafts).unwrap();
        let mut verifier = fixture_verifier;

        // First subgoal is already visibly true before any action: skip it and
        // stop at the first unmet intermediate subgoal.
        let screen1 = ScreenObservation::new(1, "frame-one", "zorblax-ready");
        let skipped = plan.skip_already_done(&screen1, &mut verifier);
        assert_eq!(skipped.len(), 2);
        assert!(skipped[0].skipped && skipped[0].fresh);
        assert_eq!(plan.subgoals[0].state, SubgoalState::Skipped);
        assert_eq!(plan.subgoals[1].state, SubgoalState::Active);
        assert_eq!(plan.subgoals[2].state, SubgoalState::Pending);
        assert_eq!(plan.current_index(), Some(1));
        assert!(plan.subgoals[0].attempts.is_empty());
        assert_eq!(plan.subgoals[0].evidence.last().unwrap().result, VerificationResult::Verified);

        // A changed screen without semantic proof of the condition does not
        // complete the intermediate subgoal.
        assert_eq!(plan.record_attempt("Worked in Zorblax", Some("frame-one"), Some("frame-two"), "surface changed"), Some(true));
        let screen2 = ScreenObservation::new(2, "frame-two", "unrelated-change zorblax-ready");
        let unmet = plan.verify_current(&screen2, &mut verifier).unwrap();
        assert_eq!(unmet.result, VerificationResult::Unmet);
        assert!(unmet.fresh);
        assert!(!unmet.goal_complete);
        assert_eq!(plan.subgoals[1].state, SubgoalState::Active);
        assert!(!plan.is_complete());

        // Intermediate state becomes semantically true, but the final subgoal
        // is still pending, so the goal is not complete yet.
        let screen3 = ScreenObservation::new(3, "frame-three", "zorblax-ready vexilith-ready");
        let intermediate = plan.verify_current(&screen3, &mut verifier).unwrap();
        assert_eq!(intermediate.result, VerificationResult::Verified);
        assert_eq!(intermediate.state, SubgoalState::Done);
        assert!(intermediate.fresh);
        assert!(!intermediate.goal_complete);
        assert!(!plan.is_complete());
        assert_eq!(plan.current_index(), Some(2));
        assert!(plan.subgoals[2].state == SubgoalState::Pending);

        // Starting the final subgoal then semantically verifying it finishes
        // the plan on fresh evidence.
        assert_eq!(plan.activate_current(), Some(2));
        assert_eq!(plan.record_attempt("Finished Mimble", Some("frame-three"), Some("frame-four"), "marker draw"), Some(true));
        let screen4 = ScreenObservation::new(4, "frame-four", "zorblax-ready vexilith-ready mimble-ready");
        let done = plan.verify_current(&screen4, &mut verifier).unwrap();
        assert_eq!(done.result, VerificationResult::Verified);
        assert_eq!(done.state, SubgoalState::Done);
        assert!(done.goal_complete);
        assert!(plan.is_complete());
        assert_eq!(plan.current_index(), None);
        assert!(plan.end_state_visible(&screen4, &mut verifier));
    }

    #[test]
    fn unrelated_screen_change_never_completes_and_stale_evidence_is_ignored() {
        let mut verifier = fixture_verifier;
        let mut plan = GoalPlan::from_drafts(
            "Show the Quorb banner",
            vec![SubgoalDraft::new("Show the Quorb banner", "until the Quorb banner is visible")],
        )
        .unwrap();
        let screen1 = ScreenObservation::new(10, "key-a", "initial view");
        assert!(plan.skip_already_done(&screen1, &mut verifier).iter().all(|u| u.result == VerificationResult::Unmet));
        assert_eq!(plan.current_index(), Some(0));
        assert_eq!(plan.record_attempt("Changed something", Some("key-a"), Some("key-b"), "unrelated change"), Some(true));
        // Fresh screen after the action, but condition still unmet.
        let screen2 = ScreenObservation::new(11, "key-b", "other content");
        let update = plan.verify_current(&screen2, &mut verifier).unwrap();
        assert_eq!(update.result, VerificationResult::Unmet);
        assert!(!plan.is_complete());

        // Same observation sequence again is stale even if a verifier claims
        // success; it must not complete the subgoal.
        let same_obs = ScreenObservation::new(11, "key-b", "stale claim");
        let stale = plan.apply_verification(&same_obs, VerificationResult::Verified, "stale verifier").unwrap();
        assert!(!stale.fresh);
        assert_eq!(stale.state, SubgoalState::Active);
        assert!(!plan.is_complete());

        // Missing screen identity is also not fresh evidence.
        let no_key = ScreenObservation::new(12, "  ", "quorb-ready");
        let missing = plan.apply_verification(&no_key, VerificationResult::Verified, "no identity").unwrap();
        assert!(!missing.fresh);
        assert!(!plan.is_complete());

        // A fresh observation judged semantically true completes it.
        let screen3 = ScreenObservation::new(13, "key-c", "quorb-ready");
        let done = plan.apply_verification(&screen3, VerificationResult::Verified, "banner visible").unwrap();
        assert!(done.fresh && done.goal_complete);
        assert!(plan.is_complete());
    }

    #[test]
    fn replan_on_contradiction_preserves_finished_prefix_and_replaces_tail() {
        let mut verifier = fixture_verifier;
        let mut plan = GoalPlan::from_drafts(
            "Complete the Zorblax and Quorb task",
            vec![
                SubgoalDraft::new("Prepare the Zorblax surface", "until the Zorblax panel is shown"),
                SubgoalDraft::new("Set the Quorb value", "until the Quorb banner is visible"),
            ],
        )
        .unwrap();
        let first = ScreenObservation::new(1, "f1", "zorblax-ready");
        let update = plan.verify_current(&first, &mut verifier).unwrap();
        assert!(update.skipped && update.goal_complete == false);
        assert_eq!(plan.subgoals[0].state, SubgoalState::Skipped);

        // The screen contradicts the expected intermediate state for the second
        // subgoal, so the plan asks for a replan.
        let mismatch = ScreenObservation::new(2, "f2", "contradiction-marker");
        let blocked = plan.verify_current(&mismatch, &mut verifier).unwrap();
        assert_eq!(blocked.result, VerificationResult::Blocked);
        assert_eq!(plan.subgoals[1].state, SubgoalState::Failed);
        assert!(blocked.needs_replan && plan.needs_replan());
        assert!(!plan.is_complete());

        plan.replan(vec![
            SubgoalDraft::new("Restore the expected Quorb view", "until the Quorb banner is visible"),
            SubgoalDraft::new("Finish the Mimble marker", "until the Mimble finish marker is visible"),
        ])
        .expect("replan validates");
        assert_eq!(plan.subgoals.len(), 3);
        assert_eq!(plan.subgoals[0].state, SubgoalState::Skipped);
        assert_eq!(plan.subgoals[0].evidence.last().unwrap().result, VerificationResult::Verified);
        assert!(plan.subgoals[1..].iter().all(|s| s.state == SubgoalState::Pending));
        assert!(plan.subgoals[1].id != plan.subgoals[0].id);
        assert!(!plan.needs_replan());
        assert_eq!(plan.current_index(), Some(1));

        let tail1 = ScreenObservation::new(3, "f3", "quorb-ready");
        assert_eq!(plan.verify_current(&tail1, &mut verifier).unwrap().result, VerificationResult::Verified);
        let tail2 = ScreenObservation::new(4, "f4", "mimble-ready");
        assert!(plan.verify_current(&tail2, &mut verifier).unwrap().goal_complete);
        assert!(plan.is_complete());
        assert!(plan.replan(Vec::new()).is_err());
    }

    #[test]
    fn interruption_checkpoint_restores_plan_and_resumes_at_next_subgoal() {
        let mut verifier = fixture_verifier;
        let mut plan = GoalPlan::from_drafts(
            "Complete the Zorblax flow",
            vec![
                SubgoalDraft::new("Prepare the Zorblax surface", "until the Zorblax panel is shown"),
                SubgoalDraft::new("Set the Vexilith value", "until the Vexilith value reads ready"),
                SubgoalDraft::new("Show the Mimble marker", "until the Mimble finish marker is visible"),
            ],
        )
        .unwrap();
        let s1 = ScreenObservation::new(1, "o1", "zorblax-ready");
        assert!(plan.verify_current(&s1, &mut verifier).unwrap().skipped);
        plan.activate_current();
        assert_eq!(plan.record_attempt("Set Vexilith", Some("o1"), Some("o2"), "typed value"), Some(true));
        assert_eq!(plan.subgoals[1].state, SubgoalState::Active);

        let checkpoint = plan.checkpoint("person interrupted");
        assert_eq!(checkpoint.next_index, 1);
        assert_eq!(checkpoint.next_subgoal_id.as_deref(), Some(plan.subgoals[1].id.as_str()));
        let json = plan.checkpoint_json("person interrupted");
        let restored = GoalPlan::from_checkpoint_json(&json).expect("restore checkpoint");
        assert_eq!(restored.subgoals[0].state, SubgoalState::Skipped);
        assert_eq!(restored.subgoals[1].state, SubgoalState::Active);
        assert_eq!(restored.subgoals[2].state, SubgoalState::Pending);
        assert_eq!(restored.current_index(), Some(1));
        assert_eq!(restored.subgoals[1].attempts.len(), 1);
        assert_eq!(restored.subgoals[0].evidence.len(), 1);

        // "continue" resumes at subgoal 2, not from the completed prefix.
        let mut resumed = restored;
        assert_eq!(resumed.resume(), Some(1));
        let s2 = ScreenObservation::new(2, "o2", "zorblax-ready vexilith-ready");
        let second = resumed.verify_current(&s2, &mut verifier).unwrap();
        assert_eq!(second.result, VerificationResult::Verified);
        assert_eq!(resumed.current_index(), Some(2));
        let s3 = ScreenObservation::new(3, "o3", "mimble-ready");
        assert!(resumed.verify_current(&s3, &mut verifier).unwrap().goal_complete);

        // Tampered/mismatched checkpoint position is rejected.
        let mut bad = checkpoint;
        bad.next_index = 0;
        assert!(GoalPlan::from_checkpoint(&bad).is_err());
    }

    #[test]
    fn plan_json_task_state_and_step_round_trips_preserve_state() {
        let mut plan = make_fallback_plan("Prepare the Zorblax panel; confirm the Quorb banner");
        let screen = ScreenObservation::new(1, "r1", "zorblax-ready");
        // The fallback condition is a full-clause condition, so use an explicit
        // semantic verdict for this fixture.
        let update = plan
            .apply_verification(&screen, VerificationResult::Unmet, "first clause not enough")
            .unwrap();
        assert!(update.fresh && update.result == VerificationResult::Unmet);
        let done = plan
            .apply_verification(
                &ScreenObservation::new(2, "r2", "second screen"),
                VerificationResult::Verified,
                "fixture clause visible",
            )
            .unwrap();
        assert!(done.fresh);
        assert_eq!(plan.current_index(), Some(1));

        let json = plan.to_json();
        let restored = GoalPlan::from_json(&json).expect("full JSON round trip");
        assert_eq!(restored, plan);
        assert_eq!(restored.subgoals[0].state, SubgoalState::Done);
        assert_eq!(restored.subgoals[0].evidence.len(), 2);

        let task = plan.to_task_state_json();
        assert_eq!(task["goal"], plan.objective);
        assert_eq!(task["next"], 1);
        assert_eq!(task["steps"].as_array().unwrap().len(), 2);
        let restored_task = GoalPlan::from_task_state_json(&task).expect("task JSON restore");
        assert_eq!(restored_task, plan);

        // Small subgoals fit the string-step encoding used by legacy TaskState.
        let small = GoalPlan::from_drafts(
            "Keep the Mimble marker",
            vec![SubgoalDraft::new("Show Mimble", "until Mimble marker visible")],
        )
        .unwrap();
        let steps = small.to_task_steps();
        let from_steps = GoalPlan::from_task_steps(&small.objective, &steps, 0).expect("step restore");
        assert_eq!(from_steps, small);

        // Legacy plain labels restore pending with visible conditions and never
        // fabricate semantic completion from an old next index.
        let legacy = GoalPlan::from_task_steps(
            "Legacy fixture",
            &["First Zorblax label".to_string(), "Second Quorb label".to_string()],
            2,
        )
        .unwrap();
        assert_eq!(legacy.subgoals.len(), 2);
        assert!(legacy.subgoals.iter().all(|s| s.state == SubgoalState::Pending));
        assert!(legacy.subgoals.iter().all(|s| s.until.starts_with("until ")));
        assert!(!legacy.is_complete());
    }
}
