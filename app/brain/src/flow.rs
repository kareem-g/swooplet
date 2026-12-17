//! Follows a sentence while it is still being said. Steps that are complete are done at once, and an interruption counts at once:
//! "open the calculator, then press five, no wait, open notes instead".
//! The live words still change for a moment ("calculus" becomes "calculator"), so something only counts when it was heard twice.
use crate::words::{ends, risky, steps_at, verb, writes};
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
    /// true: unmistakable ("stop", "وقف", "never mind") — halt at once, mid-sentence, without waiting for a pause.
    /// false: it may still turn into a command ("cancel my meeting") — hold, and decide at the pause.
    Stop(bool),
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
const PHRASES: &[(&[&str], Kind)] = &[
    (&["forget", "about", "it"], Kind::Halt), (&["dont", "do", "that"], Kind::Halt), (&["dont", "do", "it"], Kind::Halt), (&["never", "mind"], Kind::Halt), (&["forget", "it"], Kind::Halt), (&["forget", "that"], Kind::Halt), (&["scratch", "that"], Kind::Halt), (&["hold", "on"], Kind::Halt),
    (&["hang", "on"], Kind::Halt), (&["no", "no"], Kind::Halt), (&["thats", "enough"], Kind::Halt), (&["quit", "it"], Kind::Halt), (&["i", "mean"], Kind::Mean), (&["i", "meant"], Kind::Mean), (&["not", "that"], Kind::Weak), (&["thats", "wrong"], Kind::Weak),
    (&["stop"], Kind::Halt), (&["cancel"], Kind::Halt), (&["abort"], Kind::Halt), (&["nevermind"], Kind::Halt), (&["wait"], Kind::Weak), (&["enough"], Kind::Weak), (&["no"], Kind::No), (&["nope"], Kind::No), (&["actually"], Kind::Swap), (&["instead"], Kind::Swap), (&["rather"], Kind::Swap), (&["sorry"], Kind::Swap),
    // Arabic, as norm() writes it (ة as ه, ى as ي, إ as ا): وقف، خلاص، بس، بلاش، سيبه، متعملش، لا لا، إلغاء، استنى، كفاية، لحظة، لا، قصدي
    (&["ما", "تعملش"], Kind::Halt), (&["لا", "لا"], Kind::Halt), (&["وقف"], Kind::Halt), (&["وقفي"], Kind::Halt), (&["وقفوا"], Kind::Halt), (&["خلاص"], Kind::Halt), (&["بس"], Kind::Halt),
    (&["بلاش"], Kind::Halt), (&["سيبه"], Kind::Halt), (&["سيبها"], Kind::Halt), (&["متعملش"], Kind::Halt), (&["الغي"], Kind::Halt), (&["الغاء"], Kind::Halt),
    (&["استني"], Kind::Weak), (&["كفايه"], Kind::Weak), (&["لحظه"], Kind::Weak), (&["ثانيه"], Kind::Weak), (&["لا"], Kind::No), (&["قصدي"], Kind::Mean), (&["اقصد"], Kind::Mean),
];
/// Halt phrases that cannot be the start of an ordinary command, so they stop everything the moment they are
/// heard twice. "cancel"/"الغي" are not here: "cancel my meeting" is a command. "stop the timer" said over a
/// running task does halt it — that is the price of stopping at once, and the person can say it again.
const AT_ONCE: &[&[&str]] = &[
    &["forget", "about", "it"], &["dont", "do", "that"], &["dont", "do", "it"], &["never", "mind"], &["forget", "it"], &["forget", "that"], &["scratch", "that"], &["hold", "on"],
    &["hang", "on"], &["no", "no"], &["thats", "enough"], &["quit", "it"], &["stop"], &["nevermind"],
    &["ما", "تعملش"], &["لا", "لا"], &["وقف"], &["وقفي"], &["وقفوا"], &["خلاص"], &["بس"], &["بلاش"], &["سيبه"], &["سيبها"], &["متعملش"],
];
/// Words that may stand in front of an interruption
const LEAD: &[&str] = &["hey", "swooplet", "ok", "okay", "oh", "um", "uh", "please", "so", "well", "just", "and", "but", "hmm", "yeah", "يا", "طيب", "طب", "ماشي", "يعني"];
/// Words that may follow it without a meaning of their own
const FILL: &[&str] = &[
    "it", "that", "this", "now", "please", "there", "right", "everything", "all", "what", "youre", "you", "are", "doing", "just", "ok", "okay", "oh", "um", "uh", "swooplet", "typing", "writing", "clicking", "scrolling", "working", "searching", "reading", "looking", "drawing", "thanks", "and", "then", "lets", "can", "could", "already",
    "immediately", "here", "i", "said", "so", "but", "well", "sorry", "go", "problem", "worries", "way",
    "كده", "ده", "دي", "دلوقتي", "حالا", "لو", "سمحت", "اللي", "بتعمله", "بتعمل", "تعمل", "هتعمل", "خلاص",
];
/// After these words, "stop" or "cancel" is a thing or a part of the text: "click cancel", "the bus stop", "don't stop"
const BEFORE: &[&str] = &[
    "click", "press", "hit", "tap", "select", "choose", "find", "the", "a", "an", "on", "to", "dont", "not", "never", "cant", "cannot", "wont", "will", "would", "can", "could", "should", "must", "i", "we", "you", "he", "she", "they", "it", "say", "says", "said", "saying", "word", "words", "called", "named", "type", "write",
    "for", "and", "or", "then", "bus", "full", "non", "with", "my", "your", "his", "her", "their", "of", "at", "in", "is", "big", "red", "button", "didnt",
    "اضغط", "دوس", "انقر", "علي", "زرار", "زر", "اكتب", "قول", "متوقفش",
];
/// "then save it" adds to what is being done; everything else is a new request
const ADDS: &[&str] = &["then", "and", "also", "next", "finally", "plus", "afterwards", "وبعدين", "بعدين", "وكمان", "كمان", "ثم"];
/// Requests that take over from what is being done. Others, such as "save it", wait for it
const TAKES_OVER: &[&str] = &["open", "launch", "start", "switch", "write", "make", "draft", "search", "find", "look", "play", "draw", "tell"];
/// "Open Safari, I mean Notes": only these mean the same with another word behind them
const PLAIN: &[&str] = &["open", "launch", "start", "click", "press", "tap", "hit", "select", "close", "show", "play", "find"];

/// A word as it counts: small letters, no signs, numbers as digits.
fn norm(w: &str) -> String {
    const NUMBERS: [&str; 13] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    // Arabic as it is said: no diacritics or tatweel, إ/أ/آ as ا, ة as ه, ى as ي, Arabic-Indic digits as ASCII
    let s: String = w.to_lowercase().chars().filter_map(|c| match c {
        '\u{640}' | '\u{64b}'..='\u{65f}' | '\u{670}' => None,
        '\u{660}'..='\u{669}' => char::from_digit(c as u32 - 0x660, 10),
        'إ' | 'أ' | 'آ' | 'ٱ' => Some('ا'),
        'ة' => Some('ه'),
        'ى' | 'ئ' => Some('ي'),
        'ؤ' => Some('و'),
        c if c.is_alphanumeric() => Some(c),
        _ => None,
    }).collect();
    NUMBERS.iter().position(|n| *n == s).map_or(s, |n| n.to_string())
}
/// The action a word stands for, in English or Arabic: "open" for "opened" and for "افتح". The step itself
/// keeps the person's own words; this is only for telling that an action begins here.
fn any_verb(word: &str) -> Option<&'static str> {
    verb(word).or_else(|| match word {
        "افتح" | "فتح" | "شغل" => Some("open"),
        "اضغط" | "دوس" | "انقر" => Some("press"),
        "اكتب" => Some("write"),
        "ابحث" | "دور" | "فتش" => Some("search"),
        "اقفل" | "اغلق" => Some("close"),
        "احفظ" => Some("save"),
        "امسح" | "احذف" => Some("delete"),
        "روح" | "اذهب" | "ادخل" => Some("go"),
        "اعمل" => Some("make"),
        "شوف" | "وريني" => Some("show"),
        "قول" => Some("tell"),
        "اقرا" => Some("read"),
        "انزل" | "اطلع" => Some("scroll"),
        "اختار" => Some("choose"),
        "انسخ" => Some("copy"),
        "الصق" => Some("paste"),
        "حدد" => Some("select"),
        "حرك" => Some("move"),
        "اسحب" => Some("drag"),
        "حط" => Some("put"),
        "بدل" | "غير" => Some("switch"),
        "العب" => Some("play"),
        "send" | "ابعت" | "ارسل" => Some("send"),
        "pay" | "ادفع" => Some("pay"),
        "buy" | "اشتري" => Some("buy"),
        _ => None,
    })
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
        let mut at_once = AT_ONCE.iter().any(|p| p.iter().enumerate().all(|(k, w)| n.get(i + k).is_some_and(|x| x == w)));
        while j < n.len() {
            match phrase(n, j) {
                Some((l, k)) => {
                    halt |= matches!(k, Kind::Halt | Kind::Weak);
                    at_once |= AT_ONCE.iter().any(|p| p.iter().enumerate().all(|(k, w)| n.get(j + k).is_some_and(|x| x == w)));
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
            let button = start && !going && long == 1 && matches!(n[i].as_str(), "stop" | "cancel" | "abort" | "وقف" | "الغي");
            return if (halt && !button) || (kind == Kind::No && start && going) { Cut::Stop(at_once) } else { Cut::No };
        }
        // "go" was counted as a filler, but here it is the action
        if n[j - 1] == "go" && j > i + long {
            j -= 1;
        }
        match any_verb(&n[j]) {
            Some(v) if !(text && writes(v)) && !(text && v == "add") => return Cut::Instead(j, String::new()),
            // "open youtube — no wikipedia", "افتح يوتيوب لا ويكيبيديا": the plain action with a new thing behind it.
            // What was already done stays done; only what is still waiting is replaced.
            None if !before.is_empty() && !text && ((i..j).any(|k| matches!(phrase(n, k), Some((_, Kind::Mean)))) || (kind == Kind::No && n.len() - j <= 3)) => return Cut::Instead(j, before.into()),
            _ => {}
        }
    }
    Cut::No
}
/// Does this only mean "stop what you are doing"?
pub fn stops(said: &str) -> bool {
    let w: Vec<&str> = said.split_whitespace().collect();
    matches!(cut(&w, &w.iter().map(|w| norm(w)).collect::<Vec<_>>(), true, ""), Cut::Stop(_))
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
    /// how many partial transcripts in a row sounded like an unmistakable stop: two and it halts at once
    stopping_seen: u8,
    /// the last clear single step, as its words joined: the live words flicker ("YouTube" / "you tube"),
    /// so the same step heard twice counts even when the spacing changes between partials
    early: String,
    early_seen: u8,
    early_best: usize,
    /// this sentence already took over from what was being done
    swapped: bool,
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
                    self.stopping_seen = 0;
                    if std::mem::take(&mut self.stopping) {
                        out.push(Do::Go); // "stop" became "stop the music"
                    }
                    break;
                }
                Cut::Stop(at_once) => {
                    // Barge-in: an unmistakable stop over something that is going halts it as soon as it is
                    // heard twice (~80 ms apart), without waiting for the person to pause or finish.
                    if at_once && (other || self.line.is_some() || self.asked) {
                        self.stopping_seen += 1;
                        if self.stopping_seen >= 2 {
                            (self.line, self.spent, self.stopping, self.stopping_seen) = (None, true, false, 0);
                            out.push(Do::Stop);
                            return out;
                        }
                    }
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
                        self.swapped = true;
                    }
                    self.line = None;
                    (self.gone, self.lead) = (n[..at + i].to_vec(), lead);
                    self.heard.clear();
                    self.offered.clear();
                    self.early.clear();
                    self.early_seen = 0;
                    (self.stopping, self.stopping_seen, self.asked, other) = (false, 0, false, false);
                }
            }
        }
        let at = self.place(&n);
        let (rest, skip) = self.rest(&w, &n, at);
        if let Some(f) = rest.split(' ').next() {
            if let Some(v) = any_verb(&norm(f)) {
                self.before = if PLAIN.contains(&v) { f.trim_end_matches([',', ';']).into() } else { String::new() };
            }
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
                if self.offered.is_empty() {
                    self.early_offer(&rest, &n, other, skip == 0, &mut out);
                }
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
        if !matches!(open.split(' ').next().and_then(|f| any_verb(&norm(f))), Some("open" | "launch" | "start")) || words > 5 || any_verb(&norm(first)).is_none() || next.split_whitespace().count() < 2 {
            return;
        }
        let words = words - self.lead.split_whitespace().count();
        let l = self.line.clone().unwrap_or_else(|| {
            if other && !self.swapped {
                out.push(Do::Swap);
                self.swapped = true;
            }
            let l = Line::default();
            out.push(Do::Start(l.clone()));
            l
        });
        self.line = Some(l.clone());
        (self.offered, self.firm) = (n[..from + words].to_vec(), true);
        l.maybe(clean(&rest[..open.len()]));
    }
    /// One clear step with nothing after it yet: "open youtube", "افتح يوتيوب", "press five", heard unchanged
    /// in two partial transcripts in a row. It is offered firm, like "open safari and ...": the brain only takes
    /// it when a rule knows it and it is not risky, and words that come after it are the next step. Writing,
    /// searching and telling are not offered: their words are still growing. Risky steps (send, delete, ابعت،
    /// احذف) are never offered early; they wait for the end of the sentence and the confirmation.
    fn early_offer(&mut self, rest: &str, n: &[String], other: bool, head: bool, out: &mut Vec<Do>) {
        const EARLY: &[&str] = &["open", "launch", "start", "press", "click", "tap", "hit", "scroll", "switch", "show", "save", "copy", "paste", "undo", "redo", "select", "choose"];
        const DANGLE: &[&str] = &["the", "a", "an", "and", "then", "to", "for", "of", "in", "on", "at", "with", "or", "but", "في", "علي", "عن", "الي", "من", "و", "ثم", "بعدين", "وبعدين"];
        let words: Vec<&str> = rest.split_whitespace().collect();
        let first = words.first().and_then(|f| any_verb(&norm(f)));
        let clear = (2..=6).contains(&words.len())
            && first.is_some_and(|v| EARLY.contains(&v))
            && words.last().is_some_and(|w| !DANGLE.contains(&norm(w).as_str()) && (norm(w).chars().count() >= 2 || norm(w).chars().all(|c| c.is_ascii_digit())))
            && !risky(rest) && !ends(rest)
            && (!other || takes_over(rest));
        if !clear {
            self.early.clear();
            self.early_seen = 0;
            return;
        }
        let key = n.concat();
        if self.early != key {
            (self.early, self.early_seen, self.early_best) = (key, 1, words.len());
            return; // heard once: the live words may still change
        }
        self.early_seen += 1;
        self.early_best = self.early_best.min(words.len());
        if words.len() > self.early_best {
            return; // the flickered spelling ("open you tube"): wait for the clean one
        }
        let l = self.line.clone().unwrap_or_else(|| {
            if other && head && !self.swapped {
                out.push(Do::Swap); // a new instruction takes over; "then ..." waits its turn instead
                self.swapped = true;
            }
            let l = Line::default();
            out.push(Do::Start(l.clone()));
            l
        });
        self.line = Some(l.clone());
        (self.offered, self.firm) = (n.to_vec(), true);
        l.maybe(clean(rest));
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
        let mut step = clean(&rest);
        if !self.gone.is_empty() && matches!(any_verb(&norm(&self.before)), Some("press" | "click" | "tap" | "hit")) && norm(&step).chars().all(|c| c.is_ascii_digit()) && !step.is_empty() {
            step = format!("{} {step}", self.before);
        }
        // words left over after a step that already began mid-sentence, with no action of their own
        // ("open youtube music" once YouTube is open): they are not a step
        let leftover = !self.gone.is_empty() && !risky(&step) && step.split_whitespace().count() <= 3 && step.split(' ').next().and_then(|f| any_verb(&norm(f))).is_none();
        if last {
            if !step.is_empty() && !leftover {
                l.push(step);
            }
            l.end();
            self.spent = true;
        } else if !step.is_empty() && !leftover && n != self.offered {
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
    rest.split(' ').next().and_then(|f| any_verb(&norm(f))).is_some_and(|v| TAKES_OVER.contains(&v))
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
                    Next::Maybe(s) if ["open safari", "open the calculator", "save it", "open youtube", "open wikipedia", "open notes", "scroll down", "press one", "press two", "press three", "press five", "افتح يوتيوب", "افتح ويكيبيديا"].contains(&s.to_lowercase().trim_end_matches('.')) => {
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
        assert_eq!(say("Open the calculator, then press seven, then press times, and then press 8. ||", false), ["3 Open the calculator", "8 press seven", "12 press times", "13 press 8."]);
        assert_eq!(say("make a list with milk, then eggs, then save it ||", false), ["9 make a list with milk, then eggs", "10 save it"], "eggs are not an action");
        assert_eq!(say("open Safari and look for cats ||", false), ["2 open Safari", "6 look for cats"]);
        assert_eq!(say("open blue and look for cats, then save it ||", false), ["8 open blue and look for cats", "9 save it"], "no program has this name");
        assert_eq!(say("open Safari and look for cats, then save it ||", false), ["2 open Safari", "8 look for cats", "9 save it"]);
    }
    #[test]
    fn pauses_in_the_sentence() {
        assert_eq!(say("scroll down | ||", false), ["2 scroll down"], "one clear step begins while it is said");
        assert_eq!(say("press one, then save it | then press two | and three ||", false), ["2 press one", "5 save it", "8 press two", "10 press three"]);
        assert_eq!(say("press one, then save it | ||", false), ["2 press one", "5 save it"], "only once");
        assert_eq!(say("press one, I mean save it. | ||", false), ["2 press one", "5 hold", "5 swap", "6 save it."]);
        assert_eq!(say("open blue, I mean Safari | ||", false), ["5 hold", "5 swap", "5 open Safari"]);
        assert_eq!(say("open the | calculator, then press one ||", false), ["2 ask", "3 open the calculator", "6 press one"]);
    }
    #[test]
    fn stops_at_once() {
        assert_eq!(say("open the calculator, then press five, then open notes no stop ||", false), ["3 open the calculator", "6 press five", "9 open notes", "10 hold", "11 STOP"], "done steps stay done; stop halts what is left");
        for s in ["stop", "Cancel that.", "Never mind.", "Wait, no.", "Hold on.", "no", "no weight", "stop doing that right now", "okay stop", "Swooplet, stop it please"] {
            let d = say(&format!("{s} ||"), true);
            assert!(d.last().is_some_and(|d| d.ends_with("STOP")) && stops(s), "{s}: {d:?}");
        }
        for s in ["click cancel", "cancel my meeting", "press the stop button", "wait until it is there", "scroll down", "go to the bus stop", "go"] {
            let d = say(&format!("{s} ||"), true);
            assert!(!d.iter().any(|d| d.ends_with("STOP")) && !stops(s), "{s}: {d:?}");
        }
        // typed whole, this is a command; said over a running task, "stop" halts it at once (see AT_ONCE)
        assert!(!stops("Stop the timer."));
        assert_eq!(say("write a note saying don't stop believing, then save it ||", false), ["9 write a note saying don't stop believing", "10 save it"]);
        assert_eq!(say("write a note about cats, never mind ||", false), ["7 hold", "7 STOP"]);
        assert_eq!(say("cancel ||", false), ["1 ask"], "nothing is going on: it may be a button");
    }
    #[test]
    fn a_long_stop_stays_a_stop() {
        let mut t = Talk::default();
        let held = t.words((1, 0), "stop", true);
        assert!(matches!(held[..], [Do::Hold]) && t.stopping());
        // heard again in the next partial: it halts now, without waiting for a pause
        assert!(matches!(t.words((1, 0), "stop stop stop", true)[..], [Do::Stop]) && !t.stopping());
    }
    #[test]
    fn something_else_instead() {
        assert_eq!(say("Open Safari, I mean notes. ||", false), ["2 Open Safari", "5 hold", "5 swap", "5 Open notes."]);
        assert_eq!(say("Open Safari actually opened the calculator. ||", false), ["2 Open Safari", "4 hold", "4 swap", "6 open the calculator."]);
        assert_eq!(say("No weight open notes instead. ||", true), ["1 hold", "3 hold", "3 swap", "4 open notes"]);
        assert_eq!(say("press one, then press two, no wait, press three, then save it ||", false), ["2 press one", "5 press two", "6 hold", "8 hold", "8 swap", "9 press three", "12 save it"]);
        assert_eq!(say("make a list with rice, milk, actually add eggs ||", false), ["9 ask"], "this is one list");
    }
    #[test]
    fn while_something_else_is_done() {
        assert_eq!(say("then save it ||", true), ["3 ask"], "waits for its turn");
        assert_eq!(say("save it ||", true), ["2 ask"]);
        assert_eq!(say("open Safari ||", true), ["2 swap", "2 open Safari"]);
        assert_eq!(say("then open Safari, then press one ||", true), ["3 open Safari", "6 press one"]);
        assert_eq!(say("open Safari, then press one ||", true), ["2 swap", "2 open Safari", "5 press one"]);
    }

    #[test]
    fn mid_sentence_and_barge_in() {
        // one clear step begins while the person is still talking; a correction replaces what is waiting,
        // and what was already done stays done
        assert_eq!(say("open youtube no wikipedia ||", false), ["2 open youtube", "3 hold", "4 hold", "4 swap", "4 open wikipedia"]);
        assert_eq!(say("افتح يوتيوب لا ويكيبيديا ||", false), ["2 افتح يوتيوب", "3 hold", "4 hold", "4 swap", "4 افتح ويكيبيديا"]);
        assert_eq!(say("افتح يوتيوب وبعدين اضغط خمسة ||", false), ["2 افتح يوتيوب", "5 اضغط خمسة"]);
        // Arabic barge-in over something that is going: وقف / خلاص / بس كده halt at once, استنى holds then stops
        for s in ["وقف", "وقفي", "خلاص", "بس كده", "بلاش", "سيبه", "لا لا", "متعملش كده"] {
            let d = say(&format!("{s} ||"), true);
            assert!(d.last().is_some_and(|d| d.ends_with("STOP")) && stops(s), "{s}: {d:?}");
        }
        assert_eq!(say("وقف ||", true), ["1 hold", "1 STOP"], "no pause is waited for");
        assert!(say("استنى ||", true).last().is_some_and(|d| d.ends_with("STOP")));
        // but these are commands, not interruptions
        for s in ["الغي الاجتماع", "اضغط وقف", "اكتب وقف"] {
            let d = say(&format!("{s} ||"), true);
            assert!(!d.iter().any(|d| d.ends_with("STOP")) && !stops(s), "{s}: {d:?}");
        }
        // risky steps never begin mid-sentence: they wait for the end, and then ask
        assert_eq!(say("send it ||", false), ["2 ask"]);
        assert_eq!(say("delete it ||", false), ["2 ask"]);
        assert_eq!(say("ابعت الرسالة ||", false), ["2 ask"]);
        assert_eq!(say("open youtube, then send it ||", false), ["2 open youtube", "5 send it"]);
    }
    #[test]
    fn simulated_partial_latency() {
        // partial transcripts every 80 ms, as Earlybird sends them: count them to the first dispatch and to the halt
        let mut t = Talk::default();
        let mut line = None;
        let mut first_action = None;
        for (i, text) in ["open", "open you", "open youtube", "open youtube", "open youtube and", "open youtube and search"].iter().enumerate() {
            for d in t.words((1, 0), text, false) {
                if let Do::Start(l) = d {
                    line = Some(l);
                }
            }
            if let Some(l) = &line {
                if let Some(Next::Maybe(step)) = l.next(|| false) {
                    if l.take(&step).is_some() && first_action.is_none() {
                        first_action = Some((i, step));
                    }
                }
            }
        }
        // "open youtube" heard unchanged twice: dispatched on the 4th partial, ~240 ms after the first partial,
        // while the person is still talking
        assert_eq!(first_action, Some((3, "open youtube".into())));
        let mut t = Talk::default();
        let mut halt = None;
        for (i, text) in ["وقف", "وقف"].iter().enumerate() {
            if t.words((1, 0), text, true).iter().any(|d| matches!(d, Do::Stop)) {
                halt = Some(i);
            }
        }
        assert_eq!(halt, Some(1), "stop halts on the second partial, ~80 ms after the first");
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
