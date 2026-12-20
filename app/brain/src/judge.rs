//! Small, fast yes/no judgments made by the decision model (Julia when it is
//! configured, otherwise the built-in decider). Every function returns a
//! probability from 0 to 1 and never matches words itself: no word lists,
//! phrase tables or language rules belong in this file. Callers compare the
//! probability with the constants below, which are measured on a labelled set
//! (see `examples/judge_bench.rs`), not guessed.
use crate::decide::{Decider, classify};
use crate::net::Stopper;

/// At or above this, a spoken step may start while the person still talks.
pub const READY: f64 = 0.5;
/// At or above this, the recent words cancel the running work.
pub const CANCEL: f64 = 0.5;
/// At or above this, the words ask the computer to do something.
pub const ACTION: f64 = 0.5;
/// At or above this, a request is more than one step.
pub const SEVERAL: f64 = 0.5;
/// At or above this, a visible condition counts as met.
pub const MET: f64 = 0.5;

fn two(d: &dyn Decider, state: &str, question: &str, yes: &str, no: &str, stop: &Stopper) -> Result<f64, String> {
    let criteria = vec![("yes".to_string(), yes.to_string()), ("no".to_string(), no.to_string())];
    Ok(classify(d, state, question, criteria, stop)?.prob("yes"))
}
/// `step` was cut out of `heard`, the words so far. Is it whole, or is the rest of it still being said?
pub fn step_ready(d: &dyn Decider, heard: &str, step: &str, stop: &Stopper) -> Result<f64, String> {
    two(d, &format!("Words so far: {heard}\nStep: {step}"), "Can the step be done now?", "The step is whole.", "The step is cut off.", stop)
}
/// Do the latest words cancel what is being done (and not only mention stopping something)?
pub fn cancels(d: &dyn Decider, doing: &str, recent: &str, stop: &Stopper) -> Result<f64, String> {
    two(d, &format!("The assistant is doing: {doing}\nPerson: {recent}"), "Does the person want the assistant to stop?", "Yes, stop.", "No, go on.", stop)
}
/// Do these words ask the computer to do something, or is it talk?
pub fn asks_for_action(d: &dyn Decider, words: &str, stop: &Stopper) -> Result<f64, String> {
    two(d, words, "Do these words ask the computer to do something?", "Yes, a request.", "No, only talk.", stop)
}
/// Does this request need more than one step?
pub fn several_steps(d: &dyn Decider, request: &str, stop: &Stopper) -> Result<f64, String> {
    two(d, request, "Does this request have more than one step?", "More than one step.", "One step.", stop)
}
/// Is this condition visibly true on this screen?
pub fn condition_met(d: &dyn Decider, condition: &str, screen: &str, stop: &Stopper) -> Result<f64, String> {
    two(d, screen, &format!("Is this true on the screen: {condition}"), "Yes, it is visible.", "No, not yet.", stop)
}
