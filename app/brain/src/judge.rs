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
    rather_when(m, "", said, one, other, false, stop)
}
/// The same with something to know first, and with the empty thinking part
/// (`blank`), which some questions need and others are worse with.
fn rather_when(m: &crate::net::Model, known: &str, said: &str, one: &str, other: &str, blank: bool, stop: &Stopper) -> Option<f64> {
    let first = |a: &str, b: &str| {
        let question = format!("{known}The person said: {}\n\nA: {a}\nB: {b}\n\nWhich one does what the person said? Answer only A or B.", crate::words::safe(said));
        lean_to_a(m, &question, blank, stop)
    };
    Some((first(one, other)? - first(other, one)?) / 2.0)
}
fn lean_to_a(m: &crate::net::Model, question: &str, blank: bool, stop: &Stopper) -> Option<f64> {
    let think = if blank { "<think></think>" } else { "" };
    let ask = format!("<|im_start|>system\nYou answer A or B.<|im_end|>\n<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n{think}");
    crate::decide::lean(&m.first_logits(&ask, stop).ok()?, "a", "b")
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
/// A video is open: go on with that one, or open another? Measured on 24
/// requests in four languages, which the limit was also set on: all right,
/// from 3.0 up for the one and to 2.1 for the other.
pub fn resumes_video(m: &crate::net::Model, said: &str, stop: &Stopper) -> Option<bool> {
    Some(rather(m, said, "Continue the video that is open", "Open another video", stop)? > 2.6)
}
/// Is the button with this name the one that starts a video? Measured on 10
/// that are and 20 that are not, which the limit was also set on: 28 right.
pub fn starts_playing(m: &crate::net::Model, button: &str, stop: &Stopper) -> Option<bool> {
    let button = format!("Click the button {}", crate::words::safe(button));
    Some(rather(m, "Press play", &button, "Click another button", stop)? > 4.0)
}
/// "Move it over to the left": the window, or what is in it? Measured on 18,
/// which the limit was also set on: 16 right.
pub fn moves_window(m: &crate::net::Model, said: &str, stop: &Stopper) -> Option<bool> {
    Some(rather(m, said, "Put the window on that side of the screen", "Scroll what is in the window", stop)? > 2.4)
}
/// Does the person want to end up on one page, or to see what there is?
/// Measured on 18, which the limit was also set on: all right.
pub fn opens_page(m: &crate::net::Model, said: &str, stop: &Stopper) -> Option<bool> {
    Some(rather_when(m, "", said, "Open one particular page", "Show search results", true, stop)? > -3.4)
}
/// A website was just opened for this very request. Is this part of it meant
/// there, or on another website? `site` is what could be the name of another
/// one. Measured on 25 parts, which the limits were also set on: 23 right.
pub fn stays_on_site(m: &crate::net::Model, goal: &str, said: &str, site: Option<&str>, stop: &Stopper) -> Option<bool> {
    let safe = crate::words::safe;
    if let Some(site) = site {
        let named = own_yes(m, &format!("The person said: {}\nIs “{}” the name of one particular website? Answer only yes or no.", safe(goal), safe(site)), stop)?;
        if named >= 0.27 { return Some(false); }
    }
    Some(rather_when(m, "A website is open.\n", said, "Find it on the website that is open", "Go to another website", true, stop)? > 11.0)
}
/// A website was just opened for this request, and the name of an app is in the
/// next part ("open the Notes dataset"): is it a page there that is meant?
/// Measured on 24, which the limit was also set on: 22 right.
pub fn page_not_app(m: &crate::net::Model, said: &str, app: &str, stop: &Stopper) -> Option<bool> {
    let app = crate::words::safe(app);
    Some(rather_when(m, "A website is open.\n", said, &format!("Open the web page of {app}"), &format!("Start the program {app}"), false, stop)? > -0.3)
}
/// From here on it is the control for `opens_search`.
pub const SEARCH_BY: f64 = 0.3;
/// Is this the control that brings up the search box of a website? On seven
/// pages the right ones had 0.49 or more, and all others 0.17 or less.
pub fn opens_search(m: &crate::net::Model, role: &str, name: &str, stop: &Stopper) -> Option<f64> {
    own_yes(m, &format!("A website is open. One of its controls is the {role} \"{}\".\n\nIs this the control to press to search the website? Answer only yes or no.", crate::words::safe(name)), stop)
}
/// "Make it full screen", and not just larger: measured on 18 requests, which
/// the limit was also set on: 16 right.
pub fn full_screen(m: &crate::net::Model, said: &str, stop: &Stopper) -> Option<bool> {
    Some(rather_when(m, "", said, "Show the window in full screen mode", "Make the window larger", false, stop)? > 2.0)
}
/// A window fills the screen: do they want out of that? On 7 ways to say so
/// and 11 other requests, which the limit was also set on, all 18 were right.
pub fn leaves_full_screen(m: &crate::net::Model, said: &str, stop: &Stopper) -> Option<bool> {
    Some(rather_when(m, "A window is in full screen.\n", said, "Leave full screen", "Do something else", true, stop)? > 2.5)
}
/// Does the last word of what is looked for ("Swooplet model") only say what
/// kind of thing it is? Then the search box is better off without it. Measured
/// on 29, which the limit was also set on: 25 right.
pub fn last_word_is_kind(m: &crate::net::Model, name: &str, stop: &Stopper) -> Option<bool> {
    let (short, _) = name.trim().rsplit_once(char::is_whitespace)?;
    let first = |a: &str, b: &str| {
        let safe = crate::words::safe;
        lean_to_a(m, &format!("Someone looks for the {} on a website. What is the name of it?\n\nA: {}\nB: {}\n\nAnswer only A or B.", safe(name), safe(a), safe(b)), false, stop)
    };
    Some((first(short, name)? - first(name, short)?) / 2.0 > -1.1)
}
/// Right after an answer comes another question. Does it go on with that
/// answer ("and who wrote it?"), or is it a new one, about what is on the
/// screen now ("what does this text say?")? The small model repeats an earlier
/// answer whenever it is shown one, so it must only see it for the first kind.
/// The limit is where neither is likelier; it has not been measured yet.
pub fn goes_on(m: &crate::net::Model, asked: &str, answered: &str, said: &str, stop: &Stopper) -> Option<bool> {
    let safe = crate::words::safe;
    let answered: String = answered.chars().take(400).collect();
    let known = format!("Before, the person asked: {}\nThe computer answered: {}\n\n", safe(asked), safe(&answered));
    Some(rather_when(m, &known, said, "Say more about the earlier answer", "Look at the screen and answer from that", false, stop)? > 0.0)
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
