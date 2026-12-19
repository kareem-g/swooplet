//! The 3-lane root coordinator, in the spirit of OpenSkydive's canonical runtime.
//!
//! OpenSkydive splits real-time control into three lanes under one root coordinator:
//! a voice/intent lane (priority Stop/Quiet/Resume/Goal interrupts), an asynchronous
//! slow planner lane that emits `Directive`s tagged with the observation and control
//! generation it was computed from, and a fast motor lane that only acts while it holds
//! an atomic motor lease. The coordinator owns the mode (`ACT` / `QUIET_HOLD` /
//! `DONE_QUIET`), the monotonic control generation (epoch) and observation sequence, and
//! fences any stale planner directive after a stop, a new goal or a control transition.
//!
//! This module is deliberately model-free and pure state: Brain and Stopper can use it
//! as the single source of truth for generation/epoch fencing without changing the
//! model-first routing or action protocol.

use std::fmt;

/// Root control mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Actively working towards the objective.
    Act,
    /// Holding still (stop, pause, waiting for the rest of the request).
    QuietHold,
    /// The objective is complete; hold quiet and fence any late directives.
    DoneQuiet,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Act => "ACT",
            Mode::QuietHold => "QUIET_HOLD",
            Mode::DoneQuiet => "DONE_QUIET",
        }
    }
}
impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Priority voice/intent lane commands. Ordering is explicit: `Stop` outranks `Quiet`,
/// which outranks `Resume`, which outranks `Goal`. Emergency intents (`Stop`, `Quiet`)
/// are handled before any ordinary goal and are never dropped for staleness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Intent {
    Stop,
    Quiet,
    Resume,
    Goal,
}
impl Intent {
    /// Higher number = more urgent. `Stop` is the highest-priority interrupt.
    pub fn priority(self) -> u8 {
        match self {
            Intent::Stop => 4,
            Intent::Quiet => 3,
            Intent::Resume => 2,
            Intent::Goal => 1,
        }
    }
    /// Emergency interrupts jump ordinary work (OpenSkydive's `priority: immediate`).
    pub fn is_immediate(self) -> bool {
        matches!(self, Intent::Stop | Intent::Quiet)
    }
    pub fn is_emergency(self) -> bool {
        self.is_immediate()
    }
}
impl PartialOrd for Intent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Intent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.priority().cmp(&other.priority())
    }
}

/// Atomic motor lease (the fast motor lane holds it while a stroke/key sequence is in
/// flight). Directives that arrive while a lease is active are fenced rather than racing
/// the motor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lease {
    pub active: bool,
    /// Control generation at the moment the lease was acquired.
    pub generation: u64,
    /// Latest observation sequence when the lease was acquired.
    pub obs_seq: u64,
}
impl Lease {
    pub fn is_active(&self) -> bool {
        self.active
    }
    pub fn acquire(&mut self, generation: u64, obs_seq: u64) {
        self.active = true;
        self.generation = generation;
        self.obs_seq = obs_seq;
    }
    /// Returns true when a lease was actually held.
    pub fn release(&mut self) -> bool {
        let was = self.active;
        self.active = false;
        was
    }
}

/// One asynchronous planner directive (slow brain -> fast lane). Mirrors OpenSkydive's
/// `handoff` payload: a mode, a concrete hint/directive, optional objective override,
/// an optional observable stop condition (`until`), and `complete` for `DONE_QUIET`.
/// `generation` and `obs_seq` bind it to the exact control epoch and observation it was
/// computed from so stale or forged directives can be fenced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directive {
    pub mode: Mode,
    pub hint: String,
    pub objective: String,
    pub until: String,
    pub complete: bool,
    pub generation: u64,
    pub obs_seq: u64,
}

impl Directive {
    /// A directive tagged with the control generation and observation sequence it came from.
    pub fn new(mode: Mode, hint: impl Into<String>, generation: u64, obs_seq: u64) -> Self {
        Directive {
            mode,
            hint: hint.into(),
            objective: String::new(),
            until: String::new(),
            complete: matches!(mode, Mode::DoneQuiet),
            generation,
            obs_seq,
        }
    }
    /// Fluent constructors for the optional fields.
    pub fn with_objective(mut self, objective: impl Into<String>) -> Self {
        self.objective = objective.into();
        self
    }
    pub fn with_until(mut self, until: impl Into<String>) -> Self {
        self.until = until.into();
        self
    }
    pub fn with_complete(mut self, complete: bool) -> Self {
        self.complete = complete;
        self
    }
    /// Contradictory mode/complete pairs are rejected, as in OpenSkydive's handoff
    /// validation: `ACT` needs a non-empty hint and cannot be complete, `QUIET_HOLD`
    /// cannot be complete, `DONE_QUIET` must be complete.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self.mode {
            Mode::Act if self.hint.trim().is_empty() => Err("ACT directive must not be empty"),
            Mode::Act | Mode::QuietHold if self.complete => Err("only DONE_QUIET can be complete"),
            Mode::Act | Mode::QuietHold => Ok(()),
            Mode::DoneQuiet if !self.complete => Err("DONE_QUIET must be complete"),
            Mode::DoneQuiet => Ok(()),
        }
    }
    pub fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }
}

/// Why a directive was fenced (dropped without changing control state).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FenceReason {
    LeaseActive,
    StaleGeneration,
    StaleObsSeq,
    UnissuedObsSeq,
    Paused,
    InvalidDirective,
}
impl fmt::Display for FenceReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            FenceReason::LeaseActive => "lease_active",
            FenceReason::StaleGeneration => "stale_generation",
            FenceReason::StaleObsSeq => "stale_obs_seq",
            FenceReason::UnissuedObsSeq => "unissued_obs_seq",
            FenceReason::Paused => "paused",
            FenceReason::InvalidDirective => "invalid_directive",
        })
    }
}

/// Public snapshot of coordinator state for UI/diagnostics/tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub mode: Mode,
    pub objective: String,
    pub hint: String,
    pub until: String,
    pub complete: bool,
    pub paused: bool,
    pub generation: u64,
    pub obs_seq: u64,
    pub fence_seq: u64,
    pub lease: Lease,
    pub active: Option<Directive>,
}

/// Root coordinator: owns canonical mode/objective, control generation ("epoch"),
/// observation fencing, the motor lease, and transition methods for priority intents
/// and planner directives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Coordinator {
    mode: Mode,
    objective: String,
    hint: String,
    until: String,
    complete: bool,
    paused: bool,
    /// Monotonic control generation (a.k.a. epoch). Bumped on stop/quiet/resume/new
    /// goal/lease release and on committed planner control transitions.
    control_gen: u64,
    /// Latest issued observation sequence (directives must match the latest one).
    obs_seq: u64,
    /// Fence floor: any directive with obs_seq below this is stale.
    fence_seq: u64,
    lease: Lease,
    active: Option<Directive>,
    /// Monotonic order of accepted intents, for diagnostics.
    intent_seq: u64,
}

impl Default for Coordinator {
    fn default() -> Self {
        Coordinator::new("")
    }
}

impl Coordinator {
    /// Starts in `ACT` with the given root objective and generation 0.
    pub fn new(objective: impl Into<String>) -> Self {
        let objective = objective.into();
        Coordinator {
            mode: Mode::Act,
            hint: objective.clone(),
            objective,
            until: String::new(),
            complete: false,
            paused: false,
            control_gen: 0,
            obs_seq: 0,
            fence_seq: 0,
            lease: Lease::default(),
            active: None,
            intent_seq: 0,
        }
    }

    // -- getters
    pub fn mode(&self) -> Mode { self.mode }
    pub fn objective(&self) -> &str { &self.objective }
    pub fn hint(&self) -> &str { &self.hint }
    pub fn until(&self) -> &str { &self.until }
    pub fn complete(&self) -> bool { self.complete }
    pub fn paused(&self) -> bool { self.paused }
    pub fn control_gen(&self) -> u64 { self.control_gen }
    /// Alias for `control_gen`: the coordinator epoch.
    pub fn epoch(&self) -> u64 { self.control_gen }
    /// Alias for `control_gen`: the generation carried by directives.
    pub fn generation(&self) -> u64 { self.control_gen }
    pub fn obs_seq(&self) -> u64 { self.obs_seq }
    pub fn fence_seq(&self) -> u64 { self.fence_seq }
    pub fn lease(&self) -> &Lease { &self.lease }
    pub fn active(&self) -> Option<&Directive> { self.active.as_ref() }
    pub fn intent_seq(&self) -> u64 { self.intent_seq }
    pub fn state(&self) -> State {
        State {
            mode: self.mode,
            objective: self.objective.clone(),
            hint: self.hint.clone(),
            until: self.until.clone(),
            complete: self.complete,
            paused: self.paused,
            generation: self.control_gen,
            obs_seq: self.obs_seq,
            fence_seq: self.fence_seq,
            lease: self.lease.clone(),
            active: self.active.clone(),
        }
    }

    /// Advance the control fence: bump generation/epoch, observation sequence and
    /// fence floor together, and drop any cached active directive/lease.
    fn advance_fence(&mut self) -> u64 {
        self.control_gen += 1;
        self.obs_seq += 1;
        self.fence_seq = self.obs_seq;
        self.active = None;
        self.control_gen
    }

    /// Issue a new observation sequence. Directives produced for an older observation
    /// are stale once this returns (they must be tagged with the returned `obs_seq`).
    pub fn observe(&mut self) -> u64 {
        self.obs_seq += 1;
        self.obs_seq
    }

    /// A planner directive tagged with the current generation and latest observation.
    pub fn directive(&self, mode: Mode, hint: impl Into<String>) -> Directive {
        Directive::new(mode, hint, self.control_gen, self.obs_seq).with_objective(self.objective.clone())
    }

    /// Build a directive explicitly tagged with an observation sequence captured earlier.
    pub fn directive_for(&self, mode: Mode, hint: impl Into<String>, obs_seq: u64) -> Directive {
        Directive::new(mode, hint, self.control_gen, obs_seq).with_objective(self.objective.clone())
    }

    /// True when a directive must be dropped instead of applied: the motor holds a lease,
    /// its generation or observation is stale/forged, or the coordinator is paused/not ACT.
    pub fn fenced(&self, d: &Directive) -> bool {
        self.fence_reason(d).is_some()
    }

    /// The reason a directive is fenced, or `None` if it may be applied.
    pub fn fence_reason(&self, d: &Directive) -> Option<FenceReason> {
        if self.lease.active {
            return Some(FenceReason::LeaseActive);
        }
        if d.generation != self.control_gen {
            return Some(FenceReason::StaleGeneration);
        }
        if d.obs_seq < self.obs_seq || d.obs_seq < self.fence_seq {
            return Some(FenceReason::StaleObsSeq);
        }
        if d.obs_seq > self.obs_seq {
            return Some(FenceReason::UnissuedObsSeq);
        }
        if self.paused || self.mode != Mode::Act {
            return Some(FenceReason::Paused);
        }
        None
    }

    /// Apply a planner directive if it is not fenced and is structurally valid.
    /// Returns the control generation in effect after the transition.
    ///
    /// `ACT` updates the active hint without changing control state; `QUIET_HOLD` and
    /// `DONE_QUIET` suspend the motor and advance the control fence, so every directive
    /// computed before the transition becomes stale.
    pub fn apply_directive(&mut self, d: Directive) -> Result<u64, FenceReason> {
        if let Some(reason) = self.fence_reason(&d) {
            return Err(reason);
        }
        if let Err(_why) = d.validate() {
            return Err(FenceReason::InvalidDirective);
        }
        self.hint = d.hint.clone();
        self.until = d.until.clone();
        if !d.objective.trim().is_empty() {
            self.objective = d.objective.clone();
        }
        match d.mode {
            Mode::Act => {
                self.mode = Mode::Act;
                self.paused = false;
                self.complete = false;
                self.active = Some(d);
                Ok(self.control_gen)
            }
            Mode::QuietHold => {
                self.mode = Mode::QuietHold;
                self.paused = true;
                self.complete = false;
                self.until.clear();
                self.lease.release();
                Ok(self.advance_fence())
            }
            Mode::DoneQuiet => {
                self.mode = Mode::DoneQuiet;
                self.paused = true;
                self.complete = true;
                self.lease.release();
                Ok(self.advance_fence())
            }
        }
    }

    /// Apply a priority voice/intent command and return the new control generation.
    /// Emergency intents (`Stop`, `Quiet`) always take effect and advance the epoch.
    pub fn apply_intent(&mut self, intent: Intent) -> u64 {
        self.intent_seq += 1;
        match intent {
            Intent::Stop => self.stop(),
            Intent::Quiet => self.quiet(),
            Intent::Resume => self.resume(),
            Intent::Goal => {
                let objective = self.objective.clone();
                self.begin_goal(objective)
            }
        }
    }

    /// Stop everything: hold quiet, clear completion, drop the lease and advance the epoch.
    pub fn stop(&mut self) -> u64 {
        self.mode = Mode::QuietHold;
        self.paused = true;
        self.complete = false;
        self.hint.clear();
        self.until.clear();
        self.lease.release();
        self.advance_fence()
    }

    /// Quiet hold: same control state as Stop (a polite pause/takeover).
    pub fn quiet(&mut self) -> u64 {
        self.mode = Mode::QuietHold;
        self.paused = true;
        self.complete = false;
        self.hint.clear();
        self.until.clear();
        self.lease.release();
        self.advance_fence()
    }

    /// Resume after a stop/quiet hold: back to ACT at a fresh epoch, so anything planned
    /// before the pause is fenced and the planner needs a new observation.
    pub fn resume(&mut self) -> u64 {
        self.mode = Mode::Act;
        self.paused = false;
        self.complete = false;
        self.until.clear();
        self.lease.release();
        if self.hint.trim().is_empty() {
            self.hint = self.objective.clone();
        }
        self.advance_fence()
    }

    /// Begin a new goal (or pivot): replace the objective, go ACT at a fresh epoch, and
    /// fence all pre-goal directives/observations.
    pub fn begin_goal(&mut self, objective: impl Into<String>) -> u64 {
        let objective = objective.into();
        self.objective = objective.clone();
        self.hint = objective;
        self.until.clear();
        self.mode = Mode::Act;
        self.paused = false;
        self.complete = false;
        self.lease.release();
        self.advance_fence()
    }

    /// Mark the objective complete and hold quiet at a fresh epoch.
    pub fn done_quiet(&mut self) -> u64 {
        self.mode = Mode::DoneQuiet;
        self.paused = true;
        self.complete = true;
        self.lease.release();
        self.advance_fence()
    }

    /// Acquire the atomic motor lease at the current generation/observation.
    pub fn acquire_lease(&mut self) -> Lease {
        self.lease.acquire(self.control_gen, self.obs_seq);
        self.lease.clone()
    }

    /// Release the motor lease. A committed release advances the control fence (like
    /// OpenSkydive's confirmed lease release); a rollback with nothing committed clears
    /// the lease without bumping generation. Returns the current generation.
    pub fn release_lease(&mut self, committed: bool) -> u64 {
        let held = self.lease.release();
        if held && committed {
            self.advance_fence()
        } else {
            self.control_gen
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_act_and_accepts_fresh_act_directive() {
        let mut c = Coordinator::new("open notes");
        assert_eq!((c.mode(), c.paused(), c.control_gen(), c.epoch()), (Mode::Act, false, 0, 0));
        let obs = c.observe();
        let d = c.directive(Mode::Act, "click the New Note button").with_until("a note appears");
        assert_eq!((d.generation, d.obs_seq), (0, obs));
        assert!(!c.fenced(&d));
        assert_eq!(c.apply_directive(d.clone()), Ok(0));
        assert_eq!((c.mode(), c.hint(), c.until(), c.complete()), (Mode::Act, "click the New Note button", "a note appears", false));
        assert_eq!(c.active(), Some(&d));
    }

    #[test]
    fn stop_new_goal_and_quiet_bump_epoch_and_fence_stale_directives() {
        let mut c = Coordinator::new("open notes");
        let obs = c.observe();
        let old = c.directive(Mode::Act, "click Notes");
        assert!(!c.fenced(&old));
        let g = c.apply_intent(Intent::Stop);
        assert!(g > 0 && g == c.control_gen());
        assert_eq!((c.mode(), c.paused(), c.complete()), (Mode::QuietHold, true, false));
        assert_eq!(c.fence_reason(&old), Some(FenceReason::StaleGeneration));
        assert!(c.fenced(&old));
        // Resume needs a fresh observation and generation; old obs is stale too.
        let g2 = c.apply_intent(Intent::Resume);
        assert!(g2 > g && c.mode() == Mode::Act && !c.paused());
        let old_obs = Directive::new(Mode::Act, "click Notes", c.control_gen(), obs);
        assert_eq!(c.fence_reason(&old_obs), Some(FenceReason::StaleObsSeq));
        let obs2 = c.observe();
        let fresh = c.directive(Mode::Act, "click Notes");
        assert_eq!(fresh.obs_seq, obs2);
        assert!(c.apply_directive(fresh).is_ok());
        // Quiet behaves like a pause and bumps again.
        let before = c.control_gen();
        let g3 = c.apply_intent(Intent::Quiet);
        assert!(g3 > before);
        assert_eq!(c.mode(), Mode::QuietHold);
        // New goal bumps epoch and sets ACT with the new objective.
        let old2 = c.directive(Mode::Act, "click Notes");
        let g4 = c.apply_intent(Intent::Goal);
        assert!(g4 > g3);
        assert!(c.fenced(&old2));
        let g5 = c.begin_goal("book dinner");
        assert!(g5 > g4);
        assert_eq!((c.mode(), c.paused(), c.objective(), c.hint()), (Mode::Act, false, "book dinner", "book dinner"));
    }

    #[test]
    fn done_quiet_must_be_complete_and_is_fenced_after_transition() {
        let mut c = Coordinator::new("save the file");
        let obs = c.observe();
        let bad = Directive::new(Mode::DoneQuiet, "done", c.control_gen(), obs).with_complete(false);
        assert!(bad.validate().is_err());
        assert_eq!(c.apply_directive(bad), Err(FenceReason::InvalidDirective));
        let incomplete_act = Directive::new(Mode::Act, "click Save", c.control_gen(), obs).with_complete(true);
        assert!(incomplete_act.validate().is_err());
        let bad_quiet = Directive::new(Mode::QuietHold, "hold", c.control_gen(), obs).with_complete(true);
        assert!(bad_quiet.validate().is_err());
        let empty_act = Directive::new(Mode::Act, "  ", c.control_gen(), obs);
        assert!(empty_act.validate().is_err());
        let done = Directive::new(Mode::DoneQuiet, "saved", c.control_gen(), obs);
        let before = c.control_gen();
        let g = c.apply_directive(done.clone()).unwrap();
        assert!(g > before);
        assert_eq!((c.mode(), c.paused(), c.complete()), (Mode::DoneQuiet, true, true));
        assert_eq!(c.fence_reason(&done), Some(FenceReason::StaleGeneration));
    }

    #[test]
    fn lease_fences_directives_until_committed_release() {
        let mut c = Coordinator::new("drag the file");
        let obs = c.observe();
        let d = c.directive(Mode::Act, "drag left");
        let lease = c.acquire_lease();
        assert!(lease.is_active());
        assert_eq!((lease.generation, lease.obs_seq), (0, obs));
        assert_eq!(c.fence_reason(&d), Some(FenceReason::LeaseActive));
        assert_eq!(c.apply_directive(d.clone()), Err(FenceReason::LeaseActive));
        let g = c.release_lease(true);
        assert!(g > 0 && !c.lease().is_active());
        assert_eq!(c.fence_reason(&d), Some(FenceReason::StaleGeneration));
        // Rollback (nothing committed) clears the lease without bumping generation.
        let obs2 = c.observe();
        let before = c.control_gen();
        let _ = c.acquire_lease();
        assert_eq!(c.release_lease(false), before);
        assert!(!c.lease().is_active());
        let fresh = Directive::new(Mode::Act, "click elsewhere", c.control_gen(), obs2);
        assert!(c.apply_directive(fresh).is_ok());
    }

    #[test]
    fn quiet_hold_directive_suspends_and_advances_the_fence() {
        let mut c = Coordinator::new("watch the screen");
        let obs = c.observe();
        let hold = Directive::new(Mode::QuietHold, "hold still", c.control_gen(), obs);
        let before = c.control_gen();
        let g = c.apply_directive(hold.clone()).unwrap();
        assert!(g > before);
        assert_eq!((c.mode(), c.paused(), c.complete(), c.hint()), (Mode::QuietHold, true, false, "hold still"));
        assert_eq!(c.fence_reason(&hold), Some(FenceReason::StaleGeneration));
    }

    #[test]
    fn paused_and_observation_order_fence_directives() {
        let mut c = Coordinator::new("type hello");
        let obs1 = c.observe();
        let early = c.directive(Mode::Act, "type hello");
        let _obs2 = c.observe();
        assert_eq!(c.fence_reason(&early), Some(FenceReason::StaleObsSeq));
        let future = Directive::new(Mode::Act, "type hello", c.control_gen(), obs1 + 99);
        assert_eq!(c.fence_reason(&future), Some(FenceReason::UnissuedObsSeq));
        let _ = c.stop();
        let obs3 = c.observe();
        let while_quiet = Directive::new(Mode::Act, "type hello", c.control_gen(), obs3);
        assert_eq!(c.fence_reason(&while_quiet), Some(FenceReason::Paused));
        let quiet_directive = Directive::new(Mode::QuietHold, "hold still", c.control_gen(), obs3);
        assert_eq!(c.fence_reason(&quiet_directive), Some(FenceReason::Paused));
    }

    #[test]
    fn intent_priority_orders_interrupts_ahead_of_goals() {
        assert!(Intent::Stop > Intent::Quiet);
        assert!(Intent::Quiet > Intent::Resume);
        assert!(Intent::Resume > Intent::Goal);
        assert_eq!(Intent::Stop.priority(), 4);
        assert!(Intent::Stop.is_immediate() && Intent::Quiet.is_emergency());
        assert!(!Intent::Resume.is_immediate() && !Intent::Goal.is_immediate());
    }

    #[test]
    fn snapshot_reflects_transitions() {
        let mut c = Coordinator::new("open notes");
        let obs = c.observe();
        let _ = c.apply_directive(Directive::new(Mode::Act, "click Notes", c.control_gen(), obs));
        let s = c.state();
        assert_eq!((s.mode, s.generation, s.obs_seq), (Mode::Act, 0, obs));
        assert_eq!(s.active.unwrap().hint, "click Notes");
        let _ = c.done_quiet();
        let s = c.state();
        assert_eq!((s.mode, s.complete, s.paused), (Mode::DoneQuiet, true, true));
        assert!(s.active.is_none());
    }
}
