//! Small, fast yes/no judgments made by the decision model (Julia when it is
//! configured, otherwise the built-in decider). Every function returns a
//! probability from 0 to 1 and never matches words itself: no word lists,
//! phrase tables or language rules belong in this file. Callers compare the
//! probability with the constants below, which are measured on a labelled set
//! (see `examples/judge_bench.rs` and `examples/judge_cases.json`), not guessed.
//!
//! Measured with Julia on the 'tune' split of judge_cases.json, then checked
//! once on the 'held' split. Held numbers are in the comments beside each
//! constant. Two-option judgments are asked in both option orders by the
//! Julia decider (two server calls, about 70 ms when idle); the noul judgments
//! take one call.
use crate::decide::{Decider, Question, classify};
use crate::net::Stopper;

/// At or above this, a spoken step may start while the person still talks.
/// Tune 69.4% at 0.5; held 56.0%. Below the 85% goal: the Julia model does not
/// separate cut-off phrases from whole ones on this data.
pub const READY: f64 = 0.5;
/// At or above this, the recent words cancel the running work. Precision is
/// preferred: tune 78.4%, precision 0.92, recall 0.63 at 0.5; held 80.0%.
/// Below the 85% goal.
pub const CANCEL: f64 = 0.5;
/// At or above this, the words ask the computer to do something.
/// Tune 75.6% at 0.70; held 71.4%. Below the 85% goal.
pub const ACTION: f64 = 0.70;
/// At or above this, a request is more than one step.
/// Tune 66.7% at 0.85; held 55.6%. Near chance: not usable yet.
pub const SEVERAL: f64 = 0.85;
/// At or above this, a visible condition counts as met.
/// Tune 61.1% at 0.5; held 52.0%. Near chance: not usable yet.
pub const MET: f64 = 0.5;

/// Two options, asked in both orders by the Julia decider.
fn two(d: &dyn Decider, state: &str, question: &str, yes: &str, no: &str, stop: &Stopper) -> Result<f64, String> {
    let criteria = vec![("yes".to_string(), yes.to_string()), ("no".to_string(), no.to_string())];
    Ok(classify(d, state, question, criteria, stop)?.prob("yes"))
}
/// A true/false question about the state. Returns the probability of true.
fn fact(d: &dyn Decider, state: &str, question: &str, stop: &Stopper) -> Result<f64, String> {
    let q = Question::Noul { instructions: question.into() };
    let answers = d.ask(state, &[("q".to_string(), q)], stop)?;
    Ok(answers.first().map(|(_, a)| a.prob("yes")).unwrap_or(0.0))
}
/// `step` was cut out of `heard`, the words so far. Is it whole, or is the rest of it still being said?
/// The wording asks whether the words so far end abruptly; it measured better
/// on the words so far than on the step alone, so the step is not sent.
pub fn step_ready(d: &dyn Decider, heard: &str, step: &str, stop: &Stopper) -> Result<f64, String> {
    let _ = step;
    two(d, heard, "Does the phrase end abruptly?", "No, it ends properly.", "Yes, it ends abruptly, mid-thought.", stop)
}
/// Do the latest words cancel what is being done (and not only mention stopping something)?
pub fn cancels(d: &dyn Decider, doing: &str, recent: &str, stop: &Stopper) -> Result<f64, String> {
    two(
        d,
        &format!("The task in progress is: {doing}.\nThe person now says: \"{recent}\""),
        "Is the person cancelling the task in progress?",
        "The task is cancelled.",
        "The task continues.",
        stop,
    )
}
/// The same question to the action model on this computer. Measured on 57 ways
/// to cancel and 188 other things said while something runs, a third of them
/// not looked at before: it hears 51 and stops wrongly 5 times, each time at
/// words about stopping something else. A separate decision model heard half.
pub fn cancels_by(m: &crate::net::Model, doing: &str, recent: &str, stop: &Stopper) -> Option<f64> {
    let question = format!(
        "The computer is doing: {}\nThe person now says: {}\n\nDoes the person want to stop or cancel what the computer is doing? Answer only yes or no.",
        crate::words::safe(doing),
        crate::words::safe(recent)
    );
    own_yes(m, &question, stop)
}
/// From here on it is a cancel for `cancels_by`.
pub const CANCEL_BY: f64 = 0.16;
/// Do these words ask the computer to do something, or is it talk?
pub fn asks_for_action(d: &dyn Decider, words: &str, stop: &Stopper) -> Result<f64, String> {
    fact(d, &format!("A person says to the computer: \"{words}\""), "Is the person asking the computer to do something?", stop)
}
/// The same question to the action model on this computer, with the words as
/// a whole sentence. Measured on 77 requests and 65 remarks in several
/// languages: below `TALK_BY` it drops 52 remarks and one request ("again").
pub fn asks_by(m: &crate::net::Model, words: &str, stop: &Stopper) -> Option<f64> {
    let words = crate::words::safe(words);
    let words = words.trim_end_matches(|c: char| !c.is_alphanumeric());
    let mut letters = words.chars();
    let sentence = letters.next().map(|c| c.to_uppercase().chain(letters).collect::<String>())?;
    own_yes(m, &format!("The person says: {sentence}.\n\nIs the person telling the computer to do something? Answer only yes or no."), stop)
}
/// Below this it is a remark for `asks_by`.
pub const TALK_BY: f64 = 0.2;
/// The person cut in, everything stopped, and these are the words: was that
/// all they wanted ("never mind")? Two questions, because each alone also
/// drops short requests like "Quit the app". Measured on 38 ways to call
/// something off and 46 new requests: it hears 30 and loses one request.
pub fn only_called_off(m: &crate::net::Model, words: &str, stop: &Stopper) -> Option<bool> {
    let new = own_yes(m, &format!("The person stopped the computer and said: {}\n\nIs there something new the computer has to do now? Answer only yes or no.", crate::words::safe(words)), stop)?;
    Some(new <= 0.08 && asks_by(m, words, stop)? < 0.6)
}
/// Do these words mean the app itself, or the control that carries its name
/// ("About TextEdit")? Asked side by side, once in each order, because the
/// model leans to the first one. Measured on 48 requests in six languages:
/// 47 right, and all of the 24 that the limit was not set on.
pub fn rather_app(m: &crate::net::Model, said: &str, app: &str, control: &str, stop: &Stopper) -> Option<bool> {
    let safe = crate::words::safe;
    Some(rather(m, said, &format!("Open the app {}", safe(app)), &format!("Click the {}", safe(control)), stop)? > APP_BY)
}
/// How much more the first of two actions fits what the person said than the
/// second one, asked once in each order.
fn rather(m: &crate::net::Model, said: &str, one: &str, other: &str, stop: &Stopper) -> Option<f64> {
    let first = |a: &str, b: &str| {
        let question = format!("The person said: {}\n\nA: {a}\nB: {b}\n\nWhich one does what the person said? Answer only A or B.", crate::words::safe(said));
        let ask = format!("<|im_start|>system\nYou answer A or B.<|im_end|>\n<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n");
        crate::decide::lean(&m.first_logits(&ask, stop).ok()?, "a", "b")
    };
    Some((first(one, other)? - first(other, one)?) / 2.0)
}
/// Above this it is the app for `rather_app`: the model leans to the control.
const APP_BY: f64 = -2.1;
/// Is `name`, a piece of this request, one particular website ("YouTube"), or
/// only a word like "search" or "the web"? Measured on 16, which the limit was
/// also set on: all right. Without the empty thinking part only 12 are.
pub fn names_site(m: &crate::net::Model, said: &str, name: &str, stop: &Stopper) -> Option<bool> {
    let safe = crate::words::safe;
    let question = format!("The person said: {}\nIs “{}” the name of one particular website? Answer only yes or no.", safe(said), safe(name));
    let ask = format!("<|im_start|>system\nYou answer yes or no.<|im_end|>\n<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n<think></think>");
    Some(crate::decide::yes_of(&m.first_logits(&ask, stop).ok()?)? >= 0.3)
}
/// Does the person want a video to start, or a control that has to do with
/// videos? Measured on 19 requests, which the limit was also set on: 18 right.
pub fn starts_video(m: &crate::net::Model, said: &str, stop: &Stopper) -> Option<bool> {
    Some(rather(m, said, "Start playing a video", "Click a button or a menu", stop)? > 0.6)
}
fn own_yes(m: &crate::net::Model, question: &str, stop: &Stopper) -> Option<f64> {
    let ask = format!("<|im_start|>system\nYou answer yes or no.<|im_end|>\n<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n");
    crate::decide::yes_of(&m.first_logits(&ask, stop).ok()?)
}
/// Does this request need more than one step?
pub fn several_steps(d: &dyn Decider, request: &str, stop: &Stopper) -> Result<f64, String> {
    fact(d, &format!("Request: \"{request}\""), "Would this request need two or more separate steps to finish?", stop)
}
/// Is this condition visibly true on this screen?
pub fn condition_met(d: &dyn Decider, condition: &str, screen: &str, stop: &Stopper) -> Result<f64, String> {
    two(
        d,
        &format!("Screen:\n{screen}"),
        &format!("Is the following statement true about this screen? {condition}"),
        "True.",
        "False.",
        stop,
    )
}
