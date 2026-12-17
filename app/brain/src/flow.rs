//! Follows a sentence while it is still being said. Steps that are complete are done at once, and an interruption counts at once:
//! "open the calculator, then press five, no wait, open notes instead".
//! The live words still change for a moment ("calculus" becomes "calculator"), so something only counts when it was heard twice.
use crate::words::{steps_at, verb, writes};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

// ---------- the steps on their way to the brain ----------

/// Steps that the brain works on while more of them are still being said.
#[derive(Clone, Default)]
pub struct Line(Arc<(Mutex<Steps>, Condvar)>);
#[derive(Default)]
struct Steps {
    all: Vec<String>,
    next: usize,
    /// the person made a pause: this is a step if a rule knows it. If not, more words may follow
    maybe: Option<String>,
    took: bool,
    /// nothing more will come
    over: bool,
    /// the panel shows these steps
    shown: bool,
    /// nobody works on it any more
    left: bool,
}
#[derive(Debug, PartialEq)]
pub enum Next {
    Step(usize, String),
    Maybe(String),
}
impl Line {
    fn change<T>(&self, f: impl FnOnce(&mut Steps) -> T) -> T {
        let r = f(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
        r
    }
    fn wait<T>(&self, alive: impl Fn() -> bool, mut f: impl FnMut(&mut Steps) -> Option<T>) -> Option<T> {
        let (t, mut s) = (Instant::now(), self.0.0.lock().unwrap());
        loop {
            if let Some(r) = f(&mut s) {
                return Some(r);
            }
            // a sentence never takes this long: the microphone must be gone
            if !alive() || t.elapsed() > Duration::from_secs(90) {
                return None;
            }
            s = self.0.1.wait_timeout(s, Duration::from_millis(20)).unwrap().0;
        }
    }
    pub fn push(&self, step: String) {
        self.change(|s| {
            s.maybe = None;
            s.all.push(step);
        });
    }
    /// The sentence is over.
    pub fn end(&self) {
        self.change(|s| s.over = true);
    }
    fn maybe(&self, step: String) {
        self.change(|s| s.maybe = Some(step));
    }
    /// The person goes on talking. True: what may have been a step was done by now.
    fn go_on(&self) -> bool {
        self.change(|s| {
            s.maybe = None;
            std::mem::take(&mut s.took)
        })
    }
    fn took(&self) -> bool {
        std::mem::take(&mut self.0.0.lock().unwrap().took)
    }
    /// The offered step was neither done nor turned down yet.
    fn still_open(&self) -> bool {
        self.0.0.lock().unwrap().maybe.is_some()
    }
    /// The next thing to do; waits for it. None: there is nothing more, or it was stopped.
    pub fn next(&self, alive: impl Fn() -> bool) -> Option<Next> {
        let mut looked = None;
        self.wait(alive, |s| {
            if let Some(p) = s.all.get(s.next) {
                s.next += 1;
                return Some(Some(Next::Step(s.next - 1, p.clone())));
            }
            if s.over {
                return Some(None);
            }
            if s.maybe.is_none() {
                looked = None;
            }
            (s.maybe.is_some() && looked != s.maybe).then(|| {
                looked = s.maybe.clone();
                looked.clone().map(Next::Maybe)
            })
        })
        .flatten()
    }
    /// A rule knows the step of `Maybe`: it counts, unless the person went on talking. Gives its place.
    pub fn take(&self, step: &str) -> Option<usize> {
        self.change(|s| {
            (s.maybe.as_deref() == Some(step)).then(|| {
                s.maybe = None;
                s.took = true;
                s.all.push(step.into());
                s.next = s.all.len();
                s.next - 1
            })
        })
    }
    /// This was no step yet: do not offer it again.
    pub fn not_yet(&self, step: &str) {
        self.change(|s| {
            if s.maybe.as_deref() == Some(step) {
                s.maybe = None;
            }
        });
    }
    pub fn all(&self) -> Vec<String> {
        self.0.0.lock().unwrap().all.clone()
    }
    /// The whole request is this one step.
    pub fn only(&self) -> Option<String> {
        let s = self.0.0.lock().unwrap();
        (s.over && s.all.len() == 1 && s.next == 0).then(|| s.all[0].clone())
    }
    /// Waits until the person has finished: a question in the middle of a sentence would be answered by the rest of it.
    pub fn until_over(&self, alive: impl Fn() -> bool) {
        self.wait(alive, |s| s.over.then_some(()));
    }
    /// Nobody works on it any more.
    pub fn leave(&self) {
        self.change(|s| (s.left, s.shown) = (true, false));
    }
    /// The panel shows the steps from now on.
    pub fn show(&self) {
        self.change(|s| s.shown = true);
    }
    fn news(&self) -> Option<Do> {
        let s = self.0.0.lock().unwrap();
        s.shown.then(|| Do::More(s.all.clone()))
    }
    fn left(&self) -> bool {
        self.0.0.lock().unwrap().left
    }
}

// ---------- interruptions ----------

#[derive(Clone, Debug, PartialEq)]
enum Cut {
    No,
    Stop,
    /// what counts begins at this word; the text goes in front of it ("open safari, i mean notes" is "open" + "notes")
    Instead(usize, String),
}
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// stops by itself
    Halt,
    /// stops by itself, but only at the start or after a comma: "wait" is also an ordinary word
    Weak,
    No,
    Swap,
    Mean,
}
const PHRASES: [(&[&str], Kind); 28] = [
    (&["forget", "about", "it"], Kind::Halt), (&["dont", "do", "that"], Kind::Halt), (&["dont", "do", "it"], Kind::Halt), (&["never", "mind"], Kind::Halt), (&["forget", "it"], Kind::Halt), (&["forget", "that"], Kind::Halt), (&["scratch", "that"], Kind::Halt), (&["hold", "on"], Kind::Halt),
    (&["hang", "on"], Kind::Halt), (&["no", "no"], Kind::Halt), (&["thats", "enough"], Kind::Halt), (&["quit", "it"], Kind::Halt), (&["i", "mean"], Kind::Mean), (&["i", "meant"], Kind::Mean), (&["not", "that"], Kind::Weak), (&["thats", "wrong"], Kind::Weak),
    (&["stop"], Kind::Halt), (&["cancel"], Kind::Halt), (&["abort"], Kind::Halt), (&["nevermind"], Kind::Halt), (&["wait"], Kind::Weak), (&["enough"], Kind::Weak), (&["no"], Kind::No), (&["nope"], Kind::No), (&["actually"], Kind::Swap), (&["instead"], Kind::Swap), (&["rather"], Kind::Swap), (&["sorry"], Kind::Swap),
];
/// Words that may stand in front of an interruption
const LEAD: [&str; 15] = ["hey", "swooplet", "ok", "okay", "oh", "um", "uh", "please", "so", "well", "just", "and", "but", "hmm", "yeah"];
/// Words that may follow it without a meaning of their own
const FILL: [&str; 46] = [
    "it", "that", "this", "now", "please", "there", "right", "everything", "all", "what", "youre", "you", "are", "doing", "just", "ok", "okay", "oh", "um", "uh", "swooplet", "typing", "writing", "clicking", "scrolling", "working", "searching", "reading", "looking", "drawing", "thanks", "and", "then", "lets", "can", "could", "already",
    "immediately", "here", "i", "said", "so", "but", "well", "sorry", "go",
];
/// After these words, "stop" or "cancel" is a thing or a part of the text: "click cancel", "the bus stop", "don't stop"
const BEFORE: [&str; 62] = [
    "click", "press", "hit", "tap", "select", "choose", "find", "the", "a", "an", "on", "to", "dont", "not", "never", "cant", "cannot", "wont", "will", "would", "can", "could", "should", "must", "i", "we", "you", "he", "she", "they", "it", "say", "says", "said", "saying", "word", "words", "called", "named", "type", "write",
    "for", "and", "or", "then", "bus", "full", "non", "with", "my", "your", "his", "her", "their", "of", "at", "in", "is", "big", "red", "button", "didnt",
];
/// "then save it" adds to what is being done; everything else is a new request
const ADDS: [&str; 7] = ["then", "and", "also", "next", "finally", "plus", "afterwards"];
/// Requests that take over from what is being done. Others, such as "save it", wait for it
const TAKES_OVER: [&str; 13] = ["open", "launch", "start", "switch", "write", "make", "draft", "search", "find", "look", "play", "draw", "tell"];
/// "Open Safari, I mean Notes": only these mean the same with another word behind them
const PLAIN: [&str; 12] = ["open", "launch", "start", "click", "press", "tap", "hit", "select", "close", "show", "play", "find"];

/// A word as it counts: small letters, no signs, numbers as digits.
fn norm(w: &str) -> String {
    const NUMBERS: [&str; 13] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    let s: String = w.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
    NUMBERS.iter().position(|n| *n == s).map_or(s, |n| n.to_string())
}
fn phrase(n: &[String], i: usize) -> Option<(usize, Kind)> {
    // "no wait" is often heard as "no weight"
    let is = |k: usize, want: &str| n.get(k).is_some_and(|w| w == want || (want == "wait" && w.starts_with("weight") && (k == 0 || n[k - 1] == "no")));
    PHRASES.iter().find(|(p, _)| p.iter().enumerate().all(|(k, w)| is(i + k, w))).map(|(p, k)| (p.len(), *k))
}
/// Looks for an interruption. `going`: something is being done. `before`: the last plain action.
fn cut(w: &[&str], n: &[String], going: bool, before: &str) -> Cut {
    for i in 0..n.len() {
        let Some((long, kind)) = phrase(n, i) else { continue };
        let start = n[..i].iter().all(|x| LEAD.contains(&x.as_str()));
        let comma = i > 0 && w[i - 1].ends_with([',', '.', ';', '!', '?', '-', '\u{2014}', '\u{2026}']);
        let text = !start && steps_at(&w[..i].join(" ")).last().is_some_and(|p| writes(&p.1));
        if !start && ((!comma && BEFORE.contains(&n[i - 1].as_str())) || (kind == Kind::Weak && !comma) || (text && !comma)) {
            continue;
        }
        let (mut j, mut halt) = (i + long, matches!(kind, Kind::Halt | Kind::Weak));
        while j < n.len() {
            match phrase(n, j) {
                Some((l, k)) => {
                    halt |= matches!(k, Kind::Halt | Kind::Weak);
                    j += l;
                }
                None if FILL.contains(&n[j].as_str()) => j += 1,
                None => break,
            }
        }
        if j == n.len() {
            // "go" alone may be the beginning of "go to the end"
            if n.last().is_some_and(|l| l == "go") {
                return Cut::No;
            }
            // with nothing going on, "cancel" may be a button
            let button = start && !going && long == 1 && matches!(n[i].as_str(), "stop" | "cancel" | "abort");
            return if (halt && !button) || (kind == Kind::No && start && going) { Cut::Stop } else { Cut::No };
        }
        // "go" was counted as a filler, but here it is the action
        if n[j - 1] == "go" && j > i + long {
            j -= 1;
        }
        match verb(&n[j]) {
            Some(v) if !(text && writes(v)) && !(text && v == "add") => return Cut::Instead(j, String::new()),
            None if !before.is_empty() && !text && (i..j).any(|k| matches!(phrase(n, k), Some((_, Kind::Mean)))) => return Cut::Instead(j, before.into()),
            _ => {}
        }
    }
    Cut::No
}
/// Does this only mean "stop what you are doing"?
pub fn stops(said: &str) -> bool {
    let w: Vec<&str> = said.split_whitespace().collect();
    cut(&w, &w.iter().map(|w| norm(w)).collect::<Vec<_>>(), true, "") == Cut::Stop
}
/// "opened notes instead" is "open notes"
fn clean(step: &str) -> String {
    let s = step.trim().trim_end_matches([',', ';']);
    let low = s.to_lowercase();
    let end = [" instead.", " instead", " rather"].iter().find(|e| low.ends_with(**e) && low.len() == s.len()).map_or(s.len(), |e| s.len() - e.len());
    let s = s[..end].trim_end_matches([',', ' ']);
    let (first, rest) = s.split_once(' ').unwrap_or((s, ""));
    match verb(&norm(first)) {
        Some(v) if v != norm(first) && !rest.is_empty() => format!("{v} {rest}"),
        _ => s.into(),
    }
}

// ---------- the sentence ----------

/// What to do now, in this order.
#[derive(Clone)]
pub enum Do {
    /// do nothing new for a moment: this sounds like an interruption
    Hold,
    /// it was none: go on
    Go,
    Stop,
    /// stop what is being done; something else comes instead
    Swap,
    /// begin with these steps; more may follow
    Start(Line),
    /// the panel can show these steps
    More(Vec<String>),
    /// an ordinary request: the model listens to it
    Ask,
}
/// The sentence that is being said. All times are the ears' business: this only sees words and pauses.
#[derive(Default)]
pub struct Talk {
    key: (u64, usize),
    /// words that were dealt with, as they were heard
    gone: Vec<String>,
    lead: String,
    line: Option<Line>,
    /// complete steps and interruptions as they were a moment ago
    heard: Vec<String>,
    heard_cut: Option<(usize, String)>,
    /// the words up to the end of what was offered as a step
    offered: Vec<String>,
    /// the offer stays good while more words come: "open safari and ..."
    firm: bool,
    stopping: bool,
    /// the rest of this sentence does not count
    spent: bool,
    /// the model has this sentence already
    asked: bool,
    /// the last plain action, for "I mean ..."
    before: String,
}
impl Talk {
    fn turn_to(&mut self, key: (u64, usize)) {
        if key != self.key {
            self.finish();
            *self = Talk { key, before: std::mem::take(&mut self.before), ..Default::default() };
        }
    }
    /// The microphone was closed in the middle of a sentence.
    pub fn finish(&mut self) {
        if let Some(l) = self.line.take() {
            l.end();
        }
        self.spent = true;
    }
    /// Is this sentence itself the reason why something is being done?
    pub fn own(&self, turn: u64) -> bool {
        turn == self.key.0 && (self.line.is_some() || self.asked)
    }
    /// It sounds like "stop", and the person is still talking.
    pub fn stopping(&self) -> bool {
        self.stopping && !self.spent
    }
    /// The model wants to hear more of this sentence, or it was interrupted.
    pub fn not_done(&mut self, key: (u64, usize)) {
        if key == self.key {
            self.asked = false;
        }
    }
    /// Where the words begin that were not dealt with. Words in front of it may have changed a little since.
    fn place(&self, n: &[String]) -> usize {
        let (all, back) = (self.gone.len(), self.gone.len().min(2));
        let end = &self.gone[all - back..];
        [0i32, -1, 1, -2, 2, -3, 3].iter().map(|d| all as i32 + d).filter(|&at| at >= back as i32 && at <= n.len() as i32).map(|at| at as usize).find(|&at| n[at - back..at] == *end).unwrap_or(all.min(n.len()))
    }
    /// The words that are left: without "and then" in front, and how many words that were.
    fn rest(&self, w: &[&str], n: &[String], at: usize) -> (String, usize) {
        let skip = n[at..].iter().take_while(|x| x.is_empty() || ADDS.contains(&x.as_str())).count();
        (format!("{} {}", self.lead, w[at + skip..].join(" ")).trim().into(), skip)
    }
    /// `other`: something that was asked for before is still being done. `sure`: a pause, so the words do not change any more.
    fn follow(&mut self, text: &str, mut other: bool, sure: bool) -> Vec<Do> {
        let w: Vec<&str> = text.split_whitespace().collect();
        let n: Vec<String> = w.iter().map(|w| norm(w)).collect();
        let mut out = vec![];
        if let Some(l) = &self.line {
            if l.left() {
                self.spent = true; // a step did not work: the rest of the chain is left alone
                return out;
            }
            if !self.offered.is_empty() {
                // it counts as long as the person adds nothing to it, or for good when it was surely complete
                let same = n == self.offered || (self.firm && l.still_open());
                if if same { l.took() } else { l.go_on() } {
                    self.gone = std::mem::take(&mut self.offered);
                    self.lead.clear();
                } else if !same {
                    self.offered.clear();
                }
            }
        }
        loop {
            let at = self.place(&n);
            match cut(&w[at..], &n[at..], other || self.line.is_some(), &self.before) {
                Cut::No => {
                    self.heard_cut = None;
                    if std::mem::take(&mut self.stopping) {
                        out.push(Do::Go); // "stop" became "stop the music"
                    }
                    break;
                }
                Cut::Stop => {
                    if !std::mem::replace(&mut self.stopping, true) {
                        out.push(Do::Hold);
                    }
                    return out;
                }
                Cut::Instead(i, lead) => {
                    if !sure && self.heard_cut.replace((at + i, lead.clone())) != Some((at + i, lead.clone())) {
                        out.push(Do::Hold);
                        return out;
                    }
                    self.heard_cut = None;
                    if self.line.is_some() || other || self.asked {
                        out.push(Do::Swap);
                    }
                    self.line = None;
                    (self.gone, self.lead) = (n[..at + i].to_vec(), lead);
                    self.heard.clear();
                    self.offered.clear();
                    (self.stopping, self.asked, other) = (false, false, false);
                }
            }
        }
        let at = self.place(&n);
        let (rest, skip) = self.rest(&w, &n, at);
        if let Some(v) = rest.split(' ').next().and_then(|f| verb(&norm(f))) {
            self.before = if PLAIN.contains(&v) { v.into() } else { String::new() };
        }
        if self.asked {
            return out;
        }
        let parts = steps_at(&rest);
        let now: Vec<String> = parts[..parts.len().saturating_sub(1)].iter().map(|p| p.1.split(' ').map(norm).collect::<Vec<_>>().join(" ")).collect();
        let same = if sure { now.len() } else { now.iter().zip(&self.heard).take_while(|(a, b)| a == b).count() };
        self.heard = now[same..].to_vec();
        if same == 0 {
            if now.is_empty() && !sure && self.offered.is_empty() {
                self.offer(&rest, &n, at + skip, other && skip == 0, &mut out);
            }
            return out;
        }
        if !self.offered.is_empty() {
            // the first half of this step may be done by now
            let end = std::mem::take(&mut self.offered);
            if self.line.as_ref().is_some_and(Line::go_on) {
                self.gone = end;
                self.lead.clear();
                self.heard.clear();
                out.extend(self.follow(text, other, sure));
                return out;
            }
        }
        if self.line.is_none() {
            if other && skip == 0 && takes_over(&rest) {
                out.push(Do::Swap);
            }
            let l = Line::default();
            self.line = Some(l.clone());
            out.push(Do::Start(l));
        }
        let l = self.line.as_ref().unwrap();
        parts[..same].iter().for_each(|p| l.push(clean(&p.1)));
        out.extend(l.news());
        let words = rest[..parts[same].0].split_whitespace().count() - self.lead.split_whitespace().count();
        self.gone = n[..at + skip + words].to_vec();
        self.lead.clear();
        out
    }
    /// "open safari and look for ...": the program can open now, if there is one with that name.
    fn offer(&mut self, rest: &str, n: &[String], from: usize, other: bool, out: &mut Vec<Do>) {
        let low = rest.to_lowercase();
        let Some((open, next)) = low.split_once(" and ").filter(|_| low.len() == rest.len()) else { return };
        let (words, first) = (open.split_whitespace().count(), next.split(' ').next().unwrap_or(""));
        if !matches!(open.split(' ').next().and_then(verb), Some("open" | "launch" | "start")) || words > 5 || verb(&norm(first)).is_none() || next.split_whitespace().count() < 2 {
            return;
        }
        let words = words - self.lead.split_whitespace().count();
        let l = self.line.clone().unwrap_or_else(|| {
            if other {
                out.push(Do::Swap);
            }
            let l = Line::default();
            out.push(Do::Start(l.clone()));
            l
        });
        self.line = Some(l.clone());
        (self.offered, self.firm) = (n[..from + words].to_vec(), true);
        l.maybe(clean(&rest[..open.len()]));
    }
    /// New words while the person speaks.
    pub fn words(&mut self, key: (u64, usize), text: &str, other: bool) -> Vec<Do> {
        self.turn_to(key);
        if self.spent { vec![] } else { self.follow(text, other, false) }
    }
    /// A pause. `last`: the sentence is over.
    pub fn pause(&mut self, key: (u64, usize), text: &str, last: bool, other: bool) -> Vec<Do> {
        self.turn_to(key);
        if self.spent {
            return vec![];
        }
        if text.trim().is_empty() {
            // a noise, or a word that only the model can hear
            return if self.line.is_some() { vec![Do::Go] } else { vec![Do::Go, Do::Ask] };
        }
        let mut out = self.follow(text, other, true);
        if self.spent {
            return out;
        }
        if self.stopping {
            (self.line, self.spent) = (None, true); // not ended: that would look like "done"
            out.push(Do::Stop);
            return out;
        }
        let swapped = out.iter().any(|d| matches!(d, Do::Swap));
        let w: Vec<&str> = text.split_whitespace().collect();
        let n: Vec<String> = w.iter().map(|w| norm(w)).collect();
        let (rest, skip) = self.rest(&w, &n, self.place(&n));
        if self.line.is_none() && self.gone.is_empty() {
            if other && !swapped && skip == 0 && takes_over(&rest) {
                out.push(Do::Swap);
            }
            self.asked = true;
            self.spent = last;
            out.extend([Do::Go, Do::Ask]);
            return out;
        }
        let new = self.line.is_none().then(Line::default);
        let l = self.line.get_or_insert_with(|| new.clone().unwrap()).clone();
        let step = clean(&rest);
        if last {
            if !step.is_empty() {
                l.push(step);
            }
            l.end();
            self.spent = true;
        } else if !step.is_empty() && n != self.offered {
            (self.offered, self.firm) = (n, false);
            l.maybe(step);
        }
        if let Some(l) = new {
            out.push(Do::Start(l));
        }
        out.extend(l.news());
        out.push(Do::Go);
        out
    }
}
fn takes_over(rest: &str) -> bool {
    rest.split(' ').next().and_then(|f| verb(&norm(f))).is_some_and(|v| TAKES_OVER.contains(&v))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Says the words one after the other and does every step as soon as it is there.
    /// Gives what was done after how many words. `|` is a short pause, `||` the end.
    fn say(said: &str, other: bool) -> Vec<String> {
        let (mut t, mut did, mut words, mut line, mut key) = (Talk::default(), vec![], String::new(), None::<Line>, (1, 0));
        let mut now = |t: &mut Talk, what: Vec<Do>, at: usize, did: &mut Vec<String>| {
            let mut again = false;
            for d in what {
                match d {
                    Do::Hold => did.push(format!("{at} hold")),
                    Do::Go | Do::More(_) => {}
                    Do::Stop => did.push(format!("{at} STOP")),
                    Do::Swap => {
                        line = None;
                        did.push(format!("{at} swap"));
                    }
                    Do::Start(l) => line = Some(l),
                    Do::Ask => {
                        did.push(format!("{at} ask"));
                        t.not_done(t.key);
                    }
                }
            }
            while let Some(l) = &line {
                let Some(n) = l.next(|| false) else { break };
                match n {
                    Next::Step(_, s) => did.push(format!("{at} {s}")),
                    Next::Maybe(s) if ["open safari", "open the calculator", "save it"].contains(&s.to_lowercase().trim_end_matches('.')) => {
                        if l.take(&s).is_some() {
                            did.push(format!("{at} {s}"));
                        }
                    }
                    Next::Maybe(s) => l.not_yet(&s),
                }
                again = true;
            }
            again
        };
        let mut at = 0;
        for w in said.split(' ') {
            if w == "|" || w == "||" {
                let what = t.pause(key, &words, w == "||", other);
                now(&mut t, what, at, &mut did);
                if w == "||" {
                    words.clear();
                    key.0 += 1;
                }
                continue;
            }
            at += 1;
            words = format!("{words} {w}").trim().into();
            for _ in 0..2 {
                let what = t.words(key, &words, other);
                now(&mut t, what, at, &mut did);
            }
        }
        did
    }
    #[test]
    fn begins_before_the_sentence_is_over() {
        assert_eq!(say("Open the calculator, then press seven, then press times, and then press 8. ||", false), ["5 Open the calculator", "8 press seven", "12 press times", "13 press 8."]);
        assert_eq!(say("make a list with milk, then eggs, then save it ||", false), ["9 make a list with milk, then eggs", "10 save it"], "eggs are not an action");
        assert_eq!(say("open Safari and look for cats ||", false), ["5 open Safari", "6 look for cats"]);
        assert_eq!(say("open blue and look for cats, then save it ||", false), ["8 open blue and look for cats", "9 save it"], "no program has this name");
        assert_eq!(say("open Safari and look for cats, then save it ||", false), ["5 open Safari", "8 look for cats", "9 save it"]);
    }
    #[test]
    fn pauses_in_the_sentence() {
        assert_eq!(say("scroll down | ||", false), ["2 ask", "2 ask"], "one request: as before");
        assert_eq!(say("press one, then save it | then press two | and three ||", false), ["4 press one", "5 save it", "10 press two and three"]);
        assert_eq!(say("press one, then save it | ||", false), ["4 press one", "5 save it"], "only once");
        assert_eq!(say("press one, I mean save it. | ||", false), ["5 hold", "6 save it."]);
        assert_eq!(say("open blue, I mean Safari | ||", false), ["5 hold", "5 open Safari"]);
        assert_eq!(say("open the | calculator, then press one ||", false), ["2 ask", "5 open the calculator", "6 press one"]);
    }
    #[test]
    fn stops_at_once() {
        assert_eq!(say("open the calculator, then press five, then open notes no stop ||", false), ["5 open the calculator", "8 press five", "11 hold", "11 STOP"], "notes never open");
        for s in ["stop", "Cancel that.", "Never mind.", "Wait, no.", "Hold on.", "no", "no weight", "stop doing that right now", "okay stop", "Swooplet, stop it please"] {
            let d = say(&format!("{s} ||"), true);
            assert!(d.last().is_some_and(|d| d.ends_with("STOP")) && stops(s), "{s}: {d:?}");
        }
        for s in ["Stop the timer.", "click cancel", "cancel my meeting", "press the stop button", "wait until it is there", "scroll down", "go to the bus stop", "go"] {
            let d = say(&format!("{s} ||"), true);
            assert!(!d.iter().any(|d| d.ends_with("STOP")) && !stops(s), "{s}: {d:?}");
        }
        assert_eq!(say("write a note saying don't stop believing, then save it ||", false), ["9 write a note saying don't stop believing", "10 save it"]);
        assert_eq!(say("write a note about cats, never mind ||", false), ["7 hold", "7 STOP"]);
        assert_eq!(say("cancel ||", false), ["1 ask"], "nothing is going on: it may be a button");
    }
    #[test]
    fn a_long_stop_stays_a_stop() {
        let mut t = Talk::default();
        let held = t.words((1, 0), "stop", true);
        assert!(matches!(held[..], [Do::Hold]) && t.stopping());
        t.words((1, 0), "stop stop stop", true);
        assert!(t.stopping());
        assert!(matches!(t.pause((1, 0), "stop stop stop", false, true)[..], [Do::Stop]) && !t.stopping());
    }
    #[test]
    fn something_else_instead() {
        assert_eq!(say("Open Safari, I mean notes. ||", false), ["5 hold", "5 open notes."]);
        assert_eq!(say("Open Safari actually opened the calculator. ||", false), ["4 hold", "6 open the calculator."]);
        assert_eq!(say("No weight open notes instead. ||", true), ["1 hold", "3 hold", "3 swap", "5 open notes"]);
        assert_eq!(say("press one, then press two, no wait, press three, then save it ||", false), ["4 press one", "7 hold", "8 hold", "8 swap", "11 press three", "12 save it"]);
        assert_eq!(say("make a list with rice, milk, actually add eggs ||", false), ["9 ask"], "this is one list");
    }
    #[test]
    fn while_something_else_is_done() {
        assert_eq!(say("then save it ||", true), ["3 ask"], "waits for its turn");
        assert_eq!(say("save it ||", true), ["2 ask"]);
        assert_eq!(say("open Safari ||", true), ["2 swap", "2 ask"]);
        assert_eq!(say("then open Safari, then press one ||", true), ["5 open Safari", "6 press one"]);
        assert_eq!(say("open Safari, then press one ||", true), ["4 swap", "4 open Safari", "5 press one"]);
    }
    #[test]
    fn words_that_change() {
        let (mut t, k) = (Talk::default(), (1, 0));
        let mut line = None;
        for s in ["Open the calculus", "Open the calculus, then", "Open the calculator then press", "Open the calculator, then press five", "Open the calculator then press 5 then open", "Open the calculator, then press five, then open no"] {
            for d in t.words(k, s, false) {
                if let Do::Start(l) = d {
                    line = Some(l);
                }
            }
        }
        assert_eq!(line.unwrap().all(), ["Open the calculator", "press five"], "each step only once, with the words as they ended up");
    }
}
