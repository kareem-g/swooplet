//! Speech hand-off while words are still arriving. No word lists or phrase
//! rules live here: partial speech is shown live, and when the sentence ends
//! the whole request goes to the model once (which can itself decide on
//! multiple steps). An interruption swaps the running task for the new one.
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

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
    fn wait<T>(&self, alive: impl Fn() -> bool, mut f: impl FnMut(&mut State) -> Option<T>) -> Option<T> {
        let (t, mut s) = (Instant::now(), self.0.0.lock().unwrap());
        loop {
            if let Some(r) = f(&mut s) {
                return Some(r);
            }
            if !alive() || s.left || t.elapsed() > Duration::from_secs(90) {
                return None;
            }
            s = self.0.1.wait_timeout(s, Duration::from_millis(20)).unwrap().0;
        }
    }
    pub fn push(&self, step: String) {
        self.change(|s| s.all.push(step));
    }
    pub fn end(&self) {
        self.change(|s| s.over = true);
    }
    pub fn next(&self, alive: impl Fn() -> bool) -> Option<Next> {
        let t = Instant::now();
        let mut s = self.0.0.lock().unwrap();
        loop {
            if let Some(p) = s.all.get(s.next).cloned() {
                let i = s.next;
                s.next += 1;
                return Some(Next::Step(i, p));
            }
            if s.over || s.left || !alive() || t.elapsed() > Duration::from_secs(90) {
                return None;
            }
            s = self.0.1.wait_timeout(s, Duration::from_millis(20)).unwrap().0;
        }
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
        (s.over && s.all.len() == 1 && s.next == 0).then(|| s.all[0].clone())
    }
    pub fn until_over(&self, alive: impl Fn() -> bool) {
        self.wait(alive, |s| (s.over || s.left).then_some(()));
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
#[derive(Default)]
pub struct Talk {
    key: (u64, usize),
    asked: bool,
    spent: bool,
    line: Option<Line>,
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
    pub fn own(&self, turn: u64) -> bool {
        turn == self.key.0 && self.asked
    }
    pub fn stopping(&self) -> bool {
        false
    }
    pub fn not_done(&mut self, key: (u64, usize)) {
        if key == self.key {
            self.asked = false;
        }
    }
    /// Partial words while speaking: no early action and no word rules; the
    /// final sentence is handed to the model whole.
    pub fn words(&mut self, key: (u64, usize), _text: &str, _other: bool) -> Vec<Do> {
        self.turn_to(key);
        vec![]
    }
    /// A pause. Only a final pause starts the request. If another task is
    /// running, swap it out first so the model's new decision takes over.
    pub fn pause(&mut self, key: (u64, usize), text: &str, last: bool, other: bool) -> Vec<Do> {
        self.turn_to(key);
        if self.spent || !last || text.trim().is_empty() {
            return vec![];
        }
        let mut out = Vec::new();
        if other {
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
}
