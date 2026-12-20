//! Speech hand-off while words are still arriving. No word lists or phrase
//! rules live here: partial speech is shown live, and when the sentence ends
//! the whole request goes to the model once (which can itself decide on
//! multiple steps). An interruption swaps the running task for the new one.
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a line may wait without news before it finishes by itself.
const IDLE: Duration = Duration::from_secs(90);

#[derive(Clone, Default)]
pub struct Line(Arc<(Mutex<State>, Condvar)>);
impl PartialEq for Line { fn eq(&self, other: &Self) -> bool { Arc::ptr_eq(&self.0, &other.0) } }
impl std::fmt::Debug for Line { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Line") } }
#[derive(Default)]
struct State {
    all: Vec<String>,
    next: usize,
    over: bool,
    shown: bool,
    left: bool,
    /// nobody takes steps from it any more
    closed: bool,
}
#[derive(Debug, PartialEq)]
pub enum Next {
    Step(usize, String),
    Maybe(String),
}
impl Line {
    fn change<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let r = f(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
        r
    }
    /// Blocks until `f` yields a value, the line is left or dead, or `idle`
    /// of waiting without news has passed. Only time spent blocked here
    /// counts: a step that is being executed is not waiting.
    fn wait<T>(&self, alive: impl Fn() -> bool, idle: Duration, mut f: impl FnMut(&mut State) -> Option<T>) -> Option<T> {
        let mut waited = Duration::ZERO;
        let mut s = self.0.0.lock().unwrap();
        loop {
            if let Some(r) = f(&mut s) {
                return Some(r);
            }
            if !alive() || s.left || waited >= idle {
                return None;
            }
            let since = Instant::now();
            s = self.0.1.wait_timeout(s, Duration::from_millis(20)).unwrap().0;
            waited += since.elapsed();
        }
    }
    pub fn push(&self, step: String) {
        self.change(|s| s.all.push(step));
    }
    pub fn end(&self) {
        self.change(|s| s.over = true);
    }
    /// The next step, in order. None once the line is over and drained, left,
    /// or idle (no news) for `IDLE`. A step being executed does not count.
    pub fn next(&self, alive: impl Fn() -> bool) -> Option<Next> {
        self.next_within(alive, IDLE)
    }
    fn next_within(&self, alive: impl Fn() -> bool, idle: Duration) -> Option<Next> {
        let mut waited = Duration::ZERO;
        let mut s = self.0.0.lock().unwrap();
        loop {
            if s.left || !alive() {
                s.closed = true;
                return None;
            }
            if let Some(p) = s.all.get(s.next).cloned() {
                let i = s.next;
                s.next += 1;
                return Some(Next::Step(i, p));
            }
            if s.over || waited >= idle {
                s.closed = true;
                return None;
            }
            let since = Instant::now();
            s = self.0.1.wait_timeout(s, Duration::from_millis(20)).unwrap().0;
            waited += since.elapsed();
        }
    }
    /// The person goes on while this is still being done: open it to more
    /// steps. False when it is over already; what comes is a request of its own.
    pub fn rejoin(&self) -> bool {
        self.change(|s| {
            let open = !s.left && !s.closed;
            if open {
                s.over = false;
            }
            open
        })
    }
    /// Is there another step? Waits while one may still be coming.
    pub fn more(&self, alive: impl Fn() -> bool) -> bool {
        let found = self.wait(alive, IDLE, |s| {
            let next = s.next < s.all.len();
            (next || s.over).then(|| {
                s.closed |= !next;
                next
            })
        });
        found.unwrap_or_else(|| self.change(|s| {
            s.closed = true;
            false
        }))
    }
    /// The step after the one being done, if it is known already.
    pub fn upcoming(&self) -> Option<String> {
        let s = self.0.0.lock().unwrap();
        s.all.get(s.next).filter(|_| !s.left).cloned()
    }
    pub fn take(&self, step: &str) -> Option<usize> {
        self.change(|s| {
            let at = s.next;
            if s.all.get(at).is_some_and(|p| p == step) {
                s.next += 1;
                Some(at)
            } else {
                None
            }
        })
    }
    pub fn not_yet(&self, _step: &str) {}
    pub fn all(&self) -> Vec<String> {
        self.0.0.lock().unwrap().all.clone()
    }
    pub fn only(&self) -> Option<String> {
        let s = self.0.0.lock().unwrap();
        (s.over && !s.left && s.all.len() == 1 && s.next == 0).then(|| s.all[0].clone())
    }
    pub fn until_over(&self, alive: impl Fn() -> bool) {
        self.wait(alive, IDLE, |s| (s.over || s.left).then_some(()));
    }
    pub fn leave(&self) {
        self.change(|s| (s.left, s.shown) = (true, false));
    }
    pub fn show(&self) {
        self.change(|s| s.shown = true);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Hold,
    Go,
    Stop,
    Swap,
    Start(Line),
    More(Vec<String>),
    Ask,
}
/// Kept for callers: stopping is now decided by barge-in and the model, not
/// by matching a fixed list of stop words in code.
pub fn stops(_said: &str) -> bool {
    false
}
fn has_words(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric())
}
#[derive(Default)]
pub struct Talk {
    key: (u64, usize),
    asked: bool,
    spent: bool,
    line: Option<Line>,
    /// this sentence already took over from a task that was running before it
    took_over: bool,
}
impl Talk {
    fn turn_to(&mut self, key: (u64, usize)) {
        if key != self.key {
            self.finish();
            *self = Talk { key, ..Default::default() };
        }
    }
    pub fn finish(&mut self) {
        if let Some(l) = self.line.take() {
            l.end();
        }
        self.spent = true;
    }
    /// Does this sentence itself own what is running (asked for or already
    /// interrupted the old task)?
    pub fn own(&self, turn: u64) -> bool {
        turn == self.key.0 && (self.asked || self.took_over)
    }
    pub fn stopping(&self) -> bool {
        false
    }
    /// A partial line was started from a sentence still being spoken: later
    /// partial words of this same sentence belong to that line, not a swap.
    pub fn claim_line(&mut self, key: (u64, usize)) {
        self.turn_to(key);
        self.took_over = true;
    }
    /// This sentence was fully handled mid-sentence (stop/replace/line ended):
    /// the final pause must not ask the model a second time.
    pub fn handled(&mut self, key: (u64, usize)) {
        self.turn_to(key);
        self.spent = true;
        self.asked = true;
    }
    pub fn is_handled(&self) -> bool {
        self.spent
    }
    pub fn not_done(&mut self, key: (u64, usize)) {
        if key == self.key {
            self.asked = false;
        }
    }
    /// Partial words while the person speaks. They are shown live by the
    /// caller and never start an action before the sentence is over. As soon
    /// as real words arrive over a running task, stop that task once so stale
    /// work is fenced while the person finishes; more words of the same
    /// sentence do not swap it again.
    pub fn words(&mut self, key: (u64, usize), text: &str, other: bool) -> Vec<Do> {
        self.turn_to(key);
        if self.spent || !has_words(text) {
            return vec![];
        }
        if other && !self.took_over && !self.asked {
            self.took_over = true;
            return vec![Do::Swap];
        }
        vec![]
    }
    /// A pause. Only a final pause starts the request. If another task is
    /// running, swap it out first so the model's new decision takes over;
    /// when partial words already swapped it, only the request is handed over.
    pub fn pause(&mut self, key: (u64, usize), text: &str, last: bool, other: bool) -> Vec<Do> {
        self.turn_to(key);
        if self.spent || !last || !has_words(text) {
            return vec![];
        }
        let mut out = Vec::new();
        if other && !self.took_over && !self.asked {
            self.took_over = true;
            out.push(Do::Swap);
        }
        self.asked = true;
        self.spent = true;
        out.push(Do::Ask);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn line_delivers_steps_in_order() {
        let l = Line::default();
        l.push("open notes".into());
        l.push("save it".into());
        l.end();
        assert_eq!(l.next(|| true), Some(Next::Step(0, "open notes".into())));
        assert_eq!(l.next(|| true), Some(Next::Step(1, "save it".into())));
        assert_eq!(l.next(|| true), None);
        assert_eq!(l.all(), ["open notes", "save it"]);
    }
    #[test]
    fn a_line_opens_again_only_while_it_is_being_done() {
        let l = Line::default();
        l.push("open notes".into());
        l.end();
        assert_eq!(l.next(|| true), Some(Next::Step(0, "open notes".into())));
        assert!(l.rejoin());
        l.push("save it".into());
        l.end();
        assert_eq!(l.next(|| true), Some(Next::Step(1, "save it".into())));
        assert_eq!(l.next(|| true), None);
        assert!(!l.rejoin(), "nobody would do what is added now");
        let left = Line::default();
        left.leave();
        assert!(!left.rejoin());
        let one = Line::default();
        one.push("save it".into());
        one.end();
        one.take("save it");
        assert!(!one.more(|| true) && !one.rejoin());
    }
    #[test]
    fn idle_budget_is_spent_only_while_waiting_for_news() {
        let l = Line::default();
        l.push("open notes".into());
        assert_eq!(l.next_within(|| true, Duration::from_millis(40)), Some(Next::Step(0, "open notes".into())));
        // Executing the step takes longer than the budget, but that is not waiting:
        // the next step pushed afterwards is still delivered.
        std::thread::sleep(Duration::from_millis(80));
        l.push("save it".into());
        assert_eq!(l.next_within(|| true, Duration::from_millis(40)), Some(Next::Step(1, "save it".into())));
        // Waiting without news and without an end finishes after the budget.
        let t = Instant::now();
        assert_eq!(l.next_within(|| true, Duration::from_millis(40)), None);
        assert!(t.elapsed() >= Duration::from_millis(40));
    }
    #[test]
    fn news_during_the_wait_delivers_the_step() {
        let l = Line::default();
        let waiting = l.clone();
        let t = std::thread::spawn(move || waiting.next_within(|| true, Duration::from_millis(2000)));
        std::thread::sleep(Duration::from_millis(30));
        l.push("late step".into());
        assert_eq!(t.join().unwrap(), Some(Next::Step(0, "late step".into())));
    }
    #[test]
    fn leaving_a_line_wakes_a_waiting_step_and_drops_pending_ones() {
        // Even a queued step is fenced once the line is abandoned.
        let stale = Line::default();
        stale.push("stale step".into());
        stale.leave();
        assert_eq!(stale.next(|| true), None);
        let l = Line::default();
        let waiting = l.clone();
        let t = std::thread::spawn(move || waiting.next(|| true));
        std::thread::sleep(Duration::from_millis(30));
        l.leave();
        assert_eq!(t.join().unwrap(), None);
        assert_eq!(l.next(|| true), None);
    }
    #[test]
    fn whole_sentence_is_handed_to_the_model_at_the_end() {
        let mut t = Talk::default();
        let k = (1, 0);
        assert!(t.words(k, "open", false).is_empty());
        assert!(t.pause(k, "open", false, false).is_empty());
        assert_eq!(t.pause(k, "open notes", true, false), [Do::Ask]);
        assert!(t.own(1));
        t.not_done(k);
        assert!(!t.own(1));
    }
    #[test]
    fn interruption_swaps_the_running_task_first() {
        let mut t = Talk::default();
        assert_eq!(t.pause((2, 0), "something else", true, true), [Do::Swap, Do::Ask]);
    }
    #[test]
    fn partial_words_swap_a_running_task_once_and_wait_to_ask() {
        let mut t = Talk::default();
        let k = (2, 0);
        // Partial words over a running task stop it at once, never act on the fragment.
        assert_eq!(t.words(k, "open", true), [Do::Swap]);
        assert!(t.own(2));
        assert!(t.words(k, "open notes", true).is_empty());
        // A breath in the middle does not ask or swap again.
        assert!(t.pause(k, "open", false, true).is_empty());
        assert!(t.pause(k, "open notes", false, true).is_empty());
        // The final pause hands the whole sentence over without swapping twice.
        assert_eq!(t.pause(k, "open notes", true, true), [Do::Ask]);
    }
    #[test]
    fn partial_words_without_a_running_task_do_not_act() {
        let mut t = Talk::default();
        let k = (4, 0);
        assert!(t.words(k, "open", false).is_empty());
        assert!(!t.own(4));
        assert!(t.pause(k, "open", false, false).is_empty());
        assert!(!t.own(4));
        assert_eq!(t.pause(k, "open notes", true, false), [Do::Ask]);
        assert!(t.own(4));
    }
    #[test]
    fn empty_or_punctuation_fragments_never_interrupt() {
        let mut t = Talk::default();
        for text in ["", "   ", "...", "---", "!!!"] {
            assert!(t.words((5, 0), text, true).is_empty(), "{text:?}");
            assert!(t.pause((5, 0), text, true, true).is_empty(), "{text:?}");
        }
        assert_eq!(t.pause((5, 0), "real words", true, true), [Do::Swap, Do::Ask]);
    }
    #[test]
    fn a_new_sentence_resets_the_old_one() {
        let mut t = Talk::default();
        assert_eq!(t.pause((1, 0), "first request", true, false), [Do::Ask]);
        assert!(t.pause((1, 0), "again", true, false).is_empty(), "one request per sentence");
        assert_eq!(t.pause((2, 0), "second request", true, false), [Do::Ask]);
        // Leaving a sentence midway discards its remaining words.
        assert!(t.words((2, 0), "more", false).is_empty());
        t.finish();
        assert!(t.words((2, 0), "ignored", false).is_empty());
        assert!(t.pause((2, 0), "ignored", true, false).is_empty());
        assert_eq!(t.pause((3, 0), "fresh", true, false), [Do::Ask]);
    }
}
