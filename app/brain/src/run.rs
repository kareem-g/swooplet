//! Turns what the person said into actions.
use crate::ink::{Drawing, Ink, Shape, Target, ink};
use crate::memory::{Kind as MemoryKind, Memory};
use crate::mind::{Ask, Mind};
use crate::flow::{Line, Next};
use crate::net::{Hint, Stopper};
use crate::sums::{is_sum, sum, wants_result};
use crate::web::{Page, Web, about_the_world, asks_to_search, for_model};
use crate::words::*;
use std::time::{Duration, Instant};

/// A place on the screen in points from the top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    pub fn touches(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    pub fn middle(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum Spot {
    Row(Row),
    /// a place on the screen, in points from the top left
    At(f64, f64),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Open(String),
    Menu(String),
    Click(How, Spot),
    /// move the pointer there, without pressing
    Move(Spot),
    Drag(Spot, Spot),
    Scroll(String, u32),
    /// the text; true when a new line must not send the message (shift+enter)
    Type(String, bool),
    Key(String, u32),
    Set(Row, String),
    Window(String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub spot: Spot,
    pub label: String,
    pub shape: Shape,
    pub color: &'static str,
}
/// The native part: sees and controls the computer.
pub trait Host {
    fn platform(&self) -> Platform;
    fn screen(&self) -> Option<Screen>;
    /// A picture (JPEG or PNG in base64) of the whole screen or of a part (x, y, width, height), made `w` x `h`.
    fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32) -> Result<String, String>;
    fn act(&self, a: &Act) -> Result<(), String>;
    /// Goes to a cell of a spreadsheet and makes sure that it got there. None: press `keys`, write its name and press enter.
    fn cell(&self, _keys: &str, _cell: &str) -> Option<Result<(), String>> {
        None
    }
    /// A task begins and ends. In between, a host that works beside the person stays in the same window.
    fn begin(&self) {}
    fn end(&self) {}
    /// Draws on top of the screen; an empty list clears it.
    fn draw(&self, marks: &[Mark]);
    /// Lets the person draw with the mouse.
    fn pen(&self);
    fn mouse(&self) -> (f64, f64);
    /// Waits until the screen stops changing, for a moment at most.
    /// `go`: false as soon as the person stopped everything.
    fn settle(&self, go: &dyn Fn() -> bool);
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Think,
    Look,
    Write,
    Sorry,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Progress {
    Now,
    Done,
    Wrong,
}
/// The popup: shows what is going on.
pub trait Tell {
    fn status(&self, kind: Kind, text: &str);
    /// Asks "really?" and waits for the answer.
    fn confirm(&self, what: &str) -> bool;
    fn answer(&self, text: &str, finished: bool);
    /// A question or a long task begins: what was asked and what will be done, for the panel.
    fn plan(&self, _ask: &str, _steps: &[String]) {}
    /// The person is still talking: these are all steps so far.
    fn more(&self, _steps: &[String]) {}
    /// How a step of the plan is going. `text`: what was done, or why not.
    fn step(&self, _at: usize, _how: Progress, _text: &str) {}
    /// The picture of the screen (JPEG in base64) that the answer is about.
    fn seen(&self, _picture: &str) {}
    /// The pages that the answer comes from.
    fn sources(&self, _: &[Page]) {}
    fn done(&self, did: &[String], seconds: f64);
}
#[derive(Clone, Debug)]
pub enum Said {
    Text(String),
    /// the sound (WAV in base64), the words as far as they are known, and whether the person has finished
    Sound { wav: String, words: String, last: bool },
}
impl Said {
    fn words(&self) -> &str {
        self.ask().words
    }
    pub fn ask(&self) -> Ask<'_> {
        match self {
            Said::Text(t) => Ask { words: t, sound: None },
            Said::Sound { wav, words, .. } => Ask { words, sound: Some(wav) },
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    Done,
    /// the sentence is not finished yet
    Wait,
    Stopped,
    Failed,
}
/// How often the model may pass on the rest of a request.
const MOST: u32 = 24;
/// what is shown after the person said no
const LEFT: &str = "Left it alone";
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// ask before deleting, sending, buying or publishing
    pub careful: bool,
    /// only show what would happen
    pub practice: bool,
}
impl Default for Options {
    fn default() -> Self {
        Options { careful: true, practice: false }
    }
}

pub struct Brain<H: Host, T: Tell> {
    pub host: H,
    pub tell: T,
    pub mind: Option<Mind>,
    pub options: Options,
    /// only there when the person switched web search on
    pub web: Option<Web>,
    /// long-term memory, when the app gave it a folder
    pub memory: Option<Memory>,
    pub stopper: Stopper,
    screen: Screen,
    list: List,
    /// the list the model has already read
    read: String,
    did: Vec<String>,
    /// what is drawn on the screen; it stays until the person says to clear it
    drawn: Vec<Mark>,
    /// a ring points at something until the next request
    pointing: bool,
    /// the person drew with the pen
    penned: bool,
    /// why there is no model yet
    pub missing: String,
    /// the request is one thing, not a list of steps
    alone: bool,
    /// the last question, its answer and when that was
    before: Option<(String, String, Instant)>,
    /// the steps that are still being said
    line: Option<Line>,
    /// what is being done now
    now: u64,
}
struct Stop(String);
impl From<String> for Stop {
    fn from(s: String) -> Self {
        Stop(s)
    }
}
type Go = Result<bool, Stop>;

impl<H: Host, T: Tell> Brain<H, T> {
    pub fn new(host: H, tell: T, mind: Option<Mind>) -> Self {
        Brain { host, tell, mind, options: Options::default(), web: None, memory: None, stopper: Stopper::default(), screen: Screen::default(), list: List::default(), read: String::new(), did: vec![], drawn: vec![], pointing: false, penned: false, missing: "The model is still starting".into(), alone: true, before: None, line: None, now: 0 }
    }
    fn see_screen(&mut self) {
        if let Some(s) = self.host.screen() {
            self.list = make_list(&s);
            self.screen = s;
        }
    }
    /// Looks at the screen and lets the model read it, so that the next answer comes quickly. Call it whenever nothing else is going on.
    pub fn look(&mut self) {
        let job = self.stopper.job();
        self.see_screen();
        if let Some(m) = self.mind.as_ref().filter(|_| self.stopper.alive(job)) {
            if !self.list.text.is_empty() && self.list.text != self.read && m.read(&self.list.text, &self.stopper).is_ok() {
                self.read = self.list.text.clone();
            }
        }
    }
    pub fn list(&self) -> &List {
        &self.list
    }
    fn mind(&self) -> Result<&Mind, String> {
        self.mind.as_ref().ok_or_else(|| self.missing.clone())
    }
    pub fn run(&mut self, said: &Said) -> Outcome {
        self.whole(true, |me, job| me.one(said, 0, job))
    }
    /// Does the steps of a sentence that is still being said.
    pub fn follow(&mut self, line: &Line) -> Outcome {
        let o = match line.only() {
            Some(one) => self.run(&Said::Text(one)),
            None => {
                self.line = Some(line.clone());
                self.whole(false, |me, job| if me.stopper.acting(job) { me.along(line, job) } else { Ok(false) })
            }
        };
        self.line = None;
        line.leave();
        o
    }
    fn whole(&mut self, alone: bool, work: impl FnOnce(&mut Self, u64) -> Go) -> Outcome {
        let job = self.stopper.begin();
        let t = Instant::now();
        self.did.clear();
        (self.alone, self.now) = (alone, job);
        if std::mem::take(&mut self.pointing) {
            self.host.draw(&self.drawn);
        }
        self.host.begin();
        let r = work(self, job);
        self.host.end();
        self.stopper.end();
        match r {
            _ if self.stopper.job() != job => Outcome::Stopped,
            Ok(false) if self.did.is_empty() => Outcome::Wait,
            Ok(_) => {
                self.tell.done(&self.did, t.elapsed().as_secs_f64());
                Outcome::Done
            }
            Err(Stop(why)) => {
                // part of it was done: say where it ended
                let why = if self.did.is_empty() { why } else { format!("{why}. Done before that: {}", self.did.join(", ")) };
                self.tell.status(Kind::Sorry, &why);
                Outcome::Failed
            }
        }
    }
    /// One request. False with nothing done: the sentence is not finished yet.
    fn one(&mut self, said: &Said, deep: u32, job: u64) -> Go {
        let parts = steps_in(said.words());
        if parts.len() > 1 {
            if matches!(said, Said::Sound { last: false, .. }) {
                return Ok(false); // more steps may follow
            }
            self.alone = false;
            return self.each(&parts, deep, job);
        }
        // "remember that ..." goes straight into long-term memory
        {
            let w = said.words().trim();
            let low = w.to_lowercase();
            for pre in ["remember that ", "remember ", "افتكر ان ", "افتكر "] {
                if let Some(rest) = low.strip_prefix(pre) {
                    let text = &w[w.len() - rest.len()..];
                    if let Some(m) = &mut self.memory {
                        match m.remember(MemoryKind::Preference, text.trim(), &[]) {
                            Ok(_) => {
                                self.did.push(format!("Remembered: {}", text.trim()));
                                return Ok(true);
                            }
                            Err(e) => return Err(Stop(e)),
                        }
                    }
                }
            }
        }
        self.see_screen();
        self.list = make_list_for(&self.screen, said.words());
        if let Some(m) = &mut self.memory {
            let recalled = m.recall(said.words(), crate::memory::DEFAULT_RECALL_CHARS);
            if !recalled.is_empty() {
                self.list.text.push_str("\nRemembered about this person and computer:\n");
                self.list.text.push_str(&recalled);
            }
        }
        // "send <person> ..." in a messaging page: open that chat first,
        // then write into its message box and send. Never guess the person.
        {
            let w = said.words().trim().to_string();
            let low = w.to_lowercase();
            if let Some(rest) = low.strip_prefix("send ") {
                let mut it = rest.splitn(2, ' ');
                if let (Some(person), Some(what)) = (it.next(), it.next()) {
                    let title = self.screen.title.to_lowercase();
                    let messaging = ["whatsapp", "telegram", "messenger"].iter().any(|m| title.contains(m));
                    if messaging && !person.is_empty() {
                        let hits: Vec<Row> = self.list.rows.iter().filter(|r| {
                            let n = r.name.to_lowercase();
                            n == person || n.starts_with(&format!("{person} "))
                        }).cloned().collect();
                        if hits.len() > 1 {
                            return Err(Stop(format!("I found {} chats called {person}; I did not send anything", hits.len())));
                        }
                        if hits.len() == 1 {
                            self.act(Act::Click(How::Click, Spot::Row(hits[0].clone())))?;
                        } else {
                            // chat list names are not always in the accessibility
                            // tree (WhatsApp Web): find the name by looking
                            let look = Said::Text(format!("click the {person} chat"));
                            if !self.see(&look, deep, job)? {
                                return Err(Stop(format!("I could not find the {person} chat; I did not send anything")));
                            }
                        }
                        std::thread::sleep(Duration::from_millis(900));
                        self.see_screen();
                        self.list = make_list_for(&self.screen, said.words());
                        if let Some(boxrow) = self.list.rows.iter().find(|r| {
                            let n = r.name.to_lowercase();
                            (r.role.contains("text") || r.role.contains("entry")) && (n.contains("message") || n.contains("type"))
                        }).cloned() {
                            self.act(Act::Click(How::Click, Spot::Row(boxrow)))?;
                            std::thread::sleep(Duration::from_millis(300));
                        }
                        let write = Said::Text(format!("write {what}"));
                        if !self.compose(&write, job)? {
                            return Ok(false);
                        }
                        if !self.sure(&format!("send this to {person}")) {
                            return Ok(false);
                        }
                        self.act(Act::Key("enter".into(), 1))?;
                        self.did.push(format!("Sent to {person}"));
                        return Ok(true);
                    }
                }
            }
        }
        match ink(said.words()) {
            Some(i) if i != Ink::Clear || !self.drawn.is_empty() || self.penned => return self.ink(i, deep, job),
            _ => {}
        }
        if let Some((what, result)) = sum(said.words()) {
            // "509 times 1" may still become "509 times 100"
            if matches!(said, Said::Sound { last: false, .. }) || (deep == 0 && !self.stopper.acting(job)) {
                return Ok(false);
            }
            let text = format!("{what} {} {result}", if result.starts_with("about") { "is" } else { "=" });
            if !self.alone && self.screen.app.to_lowercase().contains("calculator") {
                // "open the calculator, then work out 12 times 15": on the calculator, where it can be seen
                let typed = what.replace('\u{d7}', "*").replace('\u{f7}', "/").replace(['\u{2212}', '\u{2013}'], "-").replace(' ', "");
                if !self.options.practice && typed.chars().all(|c| c.is_ascii_digit() || "+-*/.".contains(c)) {
                    for a in [Act::Key("escape".into(), 1), Act::Type(typed, false), Act::Key("enter".into(), 1)] {
                        self.host.act(&a)?;
                    }
                }
            }
            if self.alone {
                self.tell.plan(said.words(), &[]);
                self.tell.answer(&format!("# {result}\n{text}"), true);
            }
            self.before = Some((said.words().into(), text.clone(), Instant::now()));
            self.did.push(text);
            return Ok(true);
        }
        // An already-open tab by name, when the list does not name the tabs:
        // walk the tabs with the keyboard until the window title matches.
        if let Some(target) = tab_target(said.words()).filter(|_| browser_steps("switch tabs", &self.screen.app, &[]).is_some()) {
            if matches!(said, Said::Sound { last: false, .. }) || (deep == 0 && !self.stopper.acting(job)) {
                return Ok(false);
            }
            let fullscreen = said.words().to_lowercase().contains("fullscreen") || said.words().to_lowercase().contains("full screen");
            let matches = |title: &str| {
                let t = title.to_lowercase();
                // "(33) YouTube - Google Chrome" is the home page, not a video
                let bare = t.trim().trim_start_matches(|c: char| c.is_ascii_digit() || "() ".contains(c)).split(" - google chrome").next().unwrap_or("").trim();
                t.contains(&target) && (!fullscreen || bare != target)
            };
            let mut found = matches(&self.screen.title);
            for _ in 0..16 {
                if found || !self.stopper.alive(job) {
                    break;
                }
                self.step(&Step::Key("nexttab".into(), 1), said, deep, job)?;
                std::thread::sleep(Duration::from_millis(450));
                self.see_screen();
                found = matches(&self.screen.title);
            }
            eprintln!("[tab] target {target:?} found {found} title {:?}", self.screen.title);
            if !found {
                return Err(Stop(format!("I could not find the {target} tab")));
            }
            if fullscreen {
                std::thread::sleep(Duration::from_millis(400));
                self.step(&Step::Key("f".into(), 1), said, deep, job)?;
            }
            return Ok(true);
        }
        // A browser task needs no eyes: new tab, address bar, words, enter.
        // Looking for the search box in a picture is how this used to fail.
        if let Some(mut steps) = browser_steps(said.words(), &self.screen.app, &self.list.rows) {
            if matches!(said, Said::Sound { last: false, .. }) || (deep == 0 && !self.stopper.acting(job)) {
                return Ok(false);
            }
            // A site already open in a tab is switched to, not duplicated,
            // unless a new tab was asked for.
            let site = steps.iter().find_map(|s| if let Step::Type(t) = s { Some(t.clone()) } else { None });
            if let Some(site) = site.filter(|_| !steps.iter().any(|s| matches!(s, Step::Key(k, _) if k == "newtab"))) {
                let root = site.trim_start_matches("www.").trim_start_matches("web.").split('.').next().unwrap_or("").to_lowercase();
                if root.len() > 2 {
                    let mut found = self.screen.title.to_lowercase().contains(&root);
                    for _ in 0..16 {
                        if found || !self.stopper.alive(job) {
                            break;
                        }
                        self.step(&Step::Key("nexttab".into(), 1), said, deep, job)?;
                        std::thread::sleep(Duration::from_millis(400));
                        self.see_screen();
                        found = self.screen.title.to_lowercase().contains(&root);
                    }
                    eprintln!("[tab] site {root:?} already open: {found}");
                    if found {
                        steps.retain(|s| matches!(s, Step::Next(_)));
                    }
                }
            }
            for s in &steps {
                if !self.stopper.alive(job) {
                    break;
                }
                // Keys and typing here are navigation, not the risky part of
                // the sentence ("...and send ..."): no confirmation for Enter
                // in the address bar. The send itself still asks later.
                let done = match s {
                    Step::Key(k, n) => {
                        self.act(Act::Key(shortcut(k, self.host.platform()), *n))?;
                        true
                    }
                    Step::Type(t) => {
                        self.act(Act::Type(t.clone(), false))?;
                        true
                    }
                    other => self.step(other, said, deep, job)?,
                };
                if !done {
                    break;
                }
                if matches!(s, Step::Key(k, _) if k == "newtab" || k == "address") || matches!(s, Step::Click(..)) {
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
            return Ok(true);
        }
        if let Some(what) = self.web.as_ref().and_then(|_| asks_to_search(said.words())) {
            // "look up the Eiffel" may still become "look up the Eiffel Tower"
            if matches!(said, Said::Sound { last: false, .. }) || (deep == 0 && !self.stopper.acting(job)) {
                return Ok(false);
            }
            return match self.search(said, &what, job)? {
                true => Ok(true),
                false => Err(Stop(format!("I found nothing about \u{201c}{what}\u{201d}"))),
            };
        }
        let steps = match reflex(said.words(), &self.list.rows, &self.screen.all_apps) {
            Some(Reflex::Open(app)) => {
                if deep == 0 && !self.stopper.acting(job) {
                    return Ok(false);
                }
                self.act(Act::Open(app))?;
                return Ok(true);
            }
            Some(Reflex::Do(s)) => vec![s],
            Some(Reflex::Empty) => vec![Step::Key("selectall".into(), 1), Step::Key("delete".into(), 1)],
            None => {
                self.tell.status(Kind::Think, said.words());
                let a = self.mind()?.act(&self.list.text, &said.ask(), &self.stopper)?;
                self.read = self.list.text.clone();
                parse(&a)
            }
        };
        if !self.stopper.alive(job) || steps.is_empty() || steps[0] == Step::Wait || (deep == 0 && !self.stopper.acting(job)) {
            return Ok(false);
        }
        for s in &steps {
            if !self.stopper.alive(job) || !self.step(s, said, deep, job)? {
                break;
            }
        }
        Ok(true)
    }
    /// A long request, step by step. The screen is read again before each step.
    fn each(&mut self, parts: &[String], deep: u32, job: u64) -> Go {
        if deep == 0 && !self.stopper.acting(job) {
            return Ok(false);
        }
        if deep == 0 {
            self.tell.plan(&parts.join(", then "), parts);
        }
        for (i, p) in parts.iter().enumerate() {
            if !self.part(i, p, deep == 0, deep, job)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Steps that arrive while the person is still talking.
    fn along(&mut self, line: &Line, job: u64) -> Go {
        let mut shown = false;
        let stopper = self.stopper.clone();
        while let Some(n) = line.next(|| stopper.job() == job) {
            let (i, p) = match n {
                Next::Step(i, p) => (i, p),
                Next::Maybe(p) => {
                    // after a short pause, only what a rule knows is surely a whole step
                    self.see_screen();
                    let known = !risky(&p) && !ends(&p) && reflex(&p, &self.list.rows, &self.screen.all_apps).is_some_and(|r| !matches!(r, Reflex::Empty | Reflex::Do(Step::Tell)));
                    match known.then(|| line.take(&p)) {
                        Some(Some(i)) => (i, p),
                        Some(None) => continue, // the person went on talking
                        None => {
                            line.not_yet(&p);
                            continue;
                        }
                    }
                }
            };
            if !std::mem::replace(&mut shown, true) {
                let all = line.all();
                self.tell.plan(&all.join(", then "), &all);
                line.show();
            }
            self.tell.more(&line.all());
            if !self.part(i, &p, true, 0, job)? {
                return Ok(false);
            }
        }
        Ok(shown)
    }
    /// One step of a long request. False: the rest is left alone.
    fn part(&mut self, i: usize, p: &str, top: bool, deep: u32, job: u64) -> Go {
        if i > 0 {
            self.host.settle(&|| self.stopper.job() == job);
        }
        let before = self.did.len();
        if top {
            self.tell.step(i, Progress::Now, "");
        }
        let ok = if self.stopper.alive(job) { self.one(&Said::Text(p.into()), deep + 1, job) } else { Ok(false) };
        if top {
            match &ok {
                Err(Stop(why)) => self.tell.step(i, Progress::Wrong, why),
                Ok(_) if self.stopper.job() != job => self.tell.step(i, Progress::Wrong, "Stopped"), // perhaps half done
                Ok(_) if self.did.len() > before => self.tell.step(i, Progress::Done, &self.did[before..].join(", ")),
                Ok(_) => {}
            }
        }
        let ok = ok?;
        if self.stopper.job() != job {
            return Ok(false);
        }
        if self.did.len() == before {
            let why = format!("I don't know how to do this step: {p}");
            if top {
                self.tell.step(i, Progress::Wrong, &why);
            }
            return Err(Stop(why));
        }
        Ok(ok && self.did.last().is_none_or(|d| d != LEFT)) // the person said no, or the rest was not understood
    }
    fn act(&mut self, a: Act) -> Result<(), String> {
        self.did.push(in_words(&a));
        if !self.options.practice {
            return self.host.act(&a).inspect_err(|_| {
                self.did.pop(); // it was not done after all
            });
        }
        if let Act::Click(_, spot) | Act::Drag(spot, _) = &a {
            self.point(spot.clone(), "practice");
        }
        Ok(())
    }
    /// Asks the person. While they are still talking, the question waits: the rest of the sentence would be taken for the answer.
    fn ask(&self, what: &str) -> bool {
        if let Some(l) = &self.line {
            l.until_over(|| self.stopper.job() == self.now);
        }
        self.stopper.alive(self.now) && self.tell.confirm(what)
    }
    fn sure(&mut self, what: &str) -> bool {
        if !self.options.careful || self.options.practice || !risky(what) || self.ask(what) {
            return true;
        }
        self.did.push(LEFT.into());
        false
    }
    /// The model may close something only when the person spoke about it. Otherwise Swooplet asks.
    fn sure_to_end(&mut self, what: &str, name: &str, said: &Said) -> bool {
        if self.options.practice || !ends(what) || wants_to_end(said.words()) || self.ask(name) {
            return true;
        }
        self.did.push(LEFT.into());
        false
    }
    fn row(&self, n: usize) -> Result<Row, Stop> {
        n.checked_sub(1).and_then(|i| self.list.rows.get(i)).cloned().ok_or_else(|| Stop("I lost sight of that. Say it again?".into()))
    }
    /// One line of the answer. False: stop here.
    fn step(&mut self, s: &Step, said: &Said, deep: u32, job: u64) -> Go {
        match s {
            Step::Click(how, To::Row(n)) => {
                let r = self.row(*n)?;
                if *how == How::Show {
                    if r.role == "app" {
                        return self.see(said, deep, job); // a program has no place in the window: look at the picture
                    }
                    // "where is the file menu" is about the title, "where is select all" about what is inside
                    let name = match r.name.split_once(" > ").filter(|_| r.role == "menu") {
                        Some((top, _)) if said.words().to_lowercase().contains(&format!("{} menu", top.to_lowercase())) => format!("{top} menu"),
                        Some((top, item)) => format!("{item}, in the menu {top}"),
                        None => r.name.clone(),
                    };
                    self.did.push(format!("Here is {name}"));
                    self.point(Spot::Row(r), &name);
                    return Ok(true);
                }
                if r.role == "app" {
                    self.act(Act::Open(r.name))?;
                    return Ok(true);
                }
                if r.same > 0 {
                    return self.see(said, deep, job); // several things have this name: look at the picture
                }
                let last = if r.role == "menu" { r.name.rsplit(" > ").next().unwrap_or("") } else { &r.name };
                if !self.sure(last) || !self.sure_to_end(last, last, said) {
                    return Ok(false);
                }
                self.act(if r.role == "menu" { Act::Menu(r.name) } else { Act::Click(*how, Spot::Row(r)) })?;
            }
            Step::Drag(To::Row(a), To::Row(b)) => {
                let (a, b) = (self.row(*a)?, self.row(*b)?);
                self.act(Act::Drag(Spot::Row(a), Spot::Row(b)))?;
            }
            Step::Click(_, To::Point(..)) | Step::Drag(..) | Step::Look => return self.see(said, deep, job),
            Step::Scroll(way, by) => self.act(Act::Scroll(way.clone(), *by))?,
            Step::Type(t) => {
                self.act(Act::Type(t.clone(), false))?;
                // "work out 12 plus 30" wants the result, not only the sum on the display
                let calculator = |s: &str| s.to_lowercase().contains("calculator");
                if is_sum(t) && wants_result(said.words()) && (calculator(&self.screen.app) || self.did.iter().any(|d| d.starts_with("Opened") && calculator(d))) {
                    self.act(Act::Key("enter".into(), 1))?;
                }
            }
            Step::Key(k, n) => {
                let k = shortcut(k, self.host.platform());
                if (k.ends_with("enter") || k.ends_with("delete") || k.ends_with("backspace")) && !self.sure(said.words()) {
                    return Ok(false);
                }
                if !self.sure_to_end(&k, &format!("Press {k}"), said) {
                    return Ok(false);
                }
                self.act(Act::Key(k, *n))?;
            }
            Step::Set(n, v) => {
                let r = self.row(*n)?;
                if !self.sure(&r.name) {
                    return Ok(false);
                }
                let last = v.to_lowercase();
                let v = match (r.role, last.rsplit(' ').next().unwrap_or("")) {
                    ("checkbox", "on" | "yes" | "true") => "on".to_string(),
                    ("checkbox", "off" | "no" | "false") => "off".to_string(),
                    _ => v.clone(),
                };
                self.act(Act::Set(r, v))?;
            }
            Step::Window(w) => {
                if !self.sure_to_end(w, "Close the window", said) {
                    return Ok(false);
                }
                self.act(Act::Window(w.clone()))?;
            }
            Step::Cell(c) => {
                let keys = cell_keys(&self.screen.app, self.host.platform());
                if !self.options.practice {
                    match self.host.cell(keys, c) {
                        Some(there) => there?,
                        None => {
                            for a in [Act::Key(keys.into(), 1), Act::Type(c.clone(), false), Act::Key("enter".into(), 1)] {
                                self.host.act(&a)?;
                                if matches!(a, Act::Key(..)) {
                                    std::thread::sleep(Duration::from_millis(cell_wait(&self.screen.app)));
                                }
                            }
                        }
                    }
                }
                self.did.push(format!("Went to {c}"));
            }
            Step::Next(words) => {
                if deep > MOST {
                    return Err(Stop("That has too many steps for me".into()));
                }
                self.host.settle(&|| self.stopper.job() == job);
                if !self.stopper.alive(job) {
                    return Ok(false);
                }
                return self.one(&Said::Text(words.clone()), deep + 1, job);
            }
            Step::Write => return self.compose(said, job),
            Step::Tell => {
                // without internet, the model answers as well as it can by itself
                let world = self.web.is_some() && about_the_world(said.words());
                let found = world && matches!(self.search(said, said.words().trim(), job), Ok(true));
                return if found || !self.stopper.alive(job) { Ok(true) } else { self.explain(said, job) };
            }
            Step::Wait => return Ok(false),
            Step::Unknown(_) => {
                self.did.push("I didn't get all of that".into());
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Look, and if that fails, try another way before giving up: the
    /// keyboard for a browser task, a second look once the screen has
    /// settled, then a close look at the top of the screen, where tabs and
    /// address bars live.
    fn see(&mut self, said: &Said, deep: u32, job: u64) -> Go {
        match self.see_once(said, deep, job) {
            Err(Stop(w)) if w == "I can't find that on the screen" && self.stopper.alive(job) => {
                if let Some(steps) = browser_steps(said.words(), &self.screen.app, &self.list.rows) {
                    eprintln!("[see] not found by looking; doing it with the keyboard");
                    for s in &steps {
                        if !self.step(s, said, deep, job)? {
                            break;
                        }
                        if matches!(s, Step::Key(k, _) if k == "newtab" || k == "address") {
                            std::thread::sleep(Duration::from_millis(350));
                        }
                    }
                    return Ok(true);
                }
                self.host.settle(&|| self.stopper.job() == job);
                self.see_screen();
                match self.see_once(said, deep, job) {
                    Err(Stop(w)) if w == "I can't find that on the screen" && self.stopper.alive(job) => self.see_top(said, deep, job),
                    other => other,
                }
            }
            other => other,
        }
    }
    /// A close look at the top strip of the screen only.
    fn see_top(&mut self, said: &Said, deep: u32, job: u64) -> Go {
        let ((sw, sh), k) = (self.screen.size, self.screen.scale.max(1.0));
        let (cw, ch) = (sw, sh * 0.3);
        let (steps, sure) = self.ask_picture(&said.ask(), Some([0.0, 0.0, cw, ch]), fit(cw * k, ch * k, LOOK, 1.0))?;
        eprintln!("[see] top strip {:.0}x{:.0}: {:?}", cw, ch, steps.first());
        let Some(Step::Click(how, To::Point(a, b))) = steps.first().cloned() else {
            return Err(Stop("I can't find that on the screen".into()));
        };
        let (x, y, sure) = self.closer(&said.ask(), a * cw, b * ch, sure)?;
        if sure == Sure::No || !self.stopper.alive(job) {
            return Err(Stop("I can't find that on the screen".into()));
        }
        if how == How::Show {
            self.did.push("Here".into());
            self.point(Spot::At(x, y), "");
            return Ok(true);
        }
        if sure == Sure::Maybe && !self.options.practice {
            self.point(Spot::At(x, y), "");
            let yes = self.ask("Is it this?");
            self.host.draw(&self.drawn);
            self.pointing = false;
            if !yes {
                self.did.push(LEFT.into());
                return Ok(false);
            }
        } else if !self.sure(said.words()) {
            return Ok(false);
        }
        self.act(Act::Click(how, Spot::At(x, y)))?;
        for s in &steps[1..] {
            if matches!(s, Step::Type(_) | Step::Key(..) | Step::Scroll(..)) && self.stopper.alive(job) {
                self.step(s, said, deep, job)?;
            }
        }
        Ok(true)
    }
    /// It is not on the list: look at a picture of the screen, then at a close-up around the first answer.
    fn see_once(&mut self, said: &Said, deep: u32, job: u64) -> Go {
        self.tell.status(Kind::Look, "Looking");
        self.read.clear();
        let (sw, sh) = self.screen.size;
        let (steps, sure) = self.look_for(&said.ask())?;
        eprintln!("[see] app {:?} screen {:.0}x{:.0}: {:?} hint {:?}", self.screen.app, sw, sh, steps.first(), sure.map(|h| (h.other, h.numbers)));
        let Some(first) = steps.first().cloned() else { return Err(Stop("I can't find that on the screen".into())) };
        let (how, x, y) = match first {
            Step::Click(how, To::Point(x, y)) => (how, x * sw, y * sh),
            Step::Drag(To::Point(a, b), To::Point(c, d)) => {
                self.act(Act::Drag(Spot::At(a * sw, b * sh), Spot::At(c * sw, d * sh)))?;
                return Ok(true);
            }
            Step::Look | Step::Wait | Step::Click(..) | Step::Drag(..) | Step::Set(..) | Step::Next(_) | Step::Unknown(_) => return Err(Stop("I can't find that on the screen".into())),
            other => return self.step(&other, said, deep, job),
        };
        if !self.stopper.alive(job) {
            return Ok(false);
        }
        let (x, y, sure) = self.closer(&said.ask(), x, y, sure)?;
        if !self.stopper.alive(job) {
            return Ok(false);
        }
        if sure == Sure::No {
            return Err(Stop("I can't find that on the screen".into()));
        }
        if how == How::Show {
            self.did.push("Here".into());
            self.point(Spot::At(x, y), "");
            return Ok(true);
        }
        // an app that is on this computer is already in the list, so what is opened by looking may be something else
        let t = said.words().trim().to_lowercase();
        let opens = ["open ", "launch ", "start "].iter().any(|v| t.starts_with(v));
        if (sure == Sure::Maybe || opens) && !self.options.practice {
            // better to show the place and ask than to click on something else
            self.point(Spot::At(x, y), "");
            let yes = self.ask("Is it this?");
            self.host.draw(&self.drawn);
            self.pointing = false;
            if !yes {
                self.did.push(LEFT.into());
                return Ok(false);
            }
        } else if !self.sure(said.words()) {
            return Ok(false);
        }
        self.act(Act::Click(how, Spot::At(x, y)))?;
        for s in &steps[1..] {
            if matches!(s, Step::Type(_) | Step::Key(..) | Step::Scroll(..)) && self.stopper.alive(job) {
                self.step(s, said, deep, job)?;
            }
        }
        Ok(true)
    }
    /// A ring and an arrow that go away with the next request; drawings stay.
    fn point(&mut self, spot: Spot, label: &str) {
        let mut all = self.drawn.clone();
        all.push(Mark { spot, label: label.into(), shape: Shape::Point, color: "blue" });
        self.host.draw(&all);
        self.pointing = true;
    }
    /// Takes all drawings off the screen.
    pub fn clear(&mut self) {
        self.drawn.clear();
        (self.pointing, self.penned) = (false, false);
        self.host.draw(&[]);
    }
    /// Draws what the person asked for.
    fn ink(&mut self, i: Ink, deep: u32, job: u64) -> Go {
        if matches!(i, Ink::Clear | Ink::Pen) && deep == 0 && !self.stopper.acting(job) {
            return Ok(false);
        }
        let d = match i {
            Ink::Clear => {
                self.clear();
                self.did.push("Cleared the drawings".into());
                return Ok(true);
            }
            Ink::Pen => {
                self.host.pen();
                self.penned = true;
                self.did.push("Draw with the mouse. Escape ends it".into());
                return Ok(true);
            }
            Ink::Draw(d) => d,
        };
        let spot = match &d.target {
            Target::Place(x, y) => Spot::At(x * self.screen.size.0, y * self.screen.size.1),
            Target::Mouse => {
                let (x, y) = self.host.mouse();
                Spot::At(x, y)
            }
            Target::Thing(t) => self.find(t)?,
        };
        if !self.stopper.alive(job) || (deep == 0 && !self.stopper.acting(job)) {
            return Ok(false);
        }
        let Drawing { shape, text, color, .. } = d;
        self.did.push(if shape == Shape::Text { format!("Wrote \u{201c}{text}\u{201d} on the screen") } else { format!("Drew {}", match shape { Shape::Arrow => "an arrow", Shape::Circle => "a circle", Shape::Box => "a box", Shape::Underline => "a line", Shape::Star => "a star", Shape::Check => "a check mark", _ => "a cross" }) });
        self.drawn.push(Mark { spot, label: text, shape, color });
        self.host.draw(&self.drawn);
        Ok(true)
    }
    /// Where something is: by its name, then by asking the model, then by looking at the picture.
    fn find(&mut self, what: &str) -> Result<Spot, Stop> {
        if let Some(n) = named(what, &self.list.rows).filter(|n| self.list.rows[n - 1].id != 0) {
            return Ok(Spot::Row(self.row(n)?));
        }
        let words = format!("show me the {what}");
        let ask = Ask { words: &words, sound: None };
        self.tell.status(Kind::Look, "Looking");
        let a = self.mind()?.act(&self.list.text, &ask, &self.stopper)?;
        if let Some(Step::Click(_, To::Row(n))) = parse(&a).first() {
            let r = self.row(*n)?;
            if r.id != 0 && r.same == 0 {
                return Ok(Spot::Row(r));
            }
        }
        self.read.clear();
        let (steps, sure) = self.look_for(&ask)?;
        if let Some(Step::Click(_, To::Point(x, y))) = steps.first() {
            let (x, y, sure) = self.closer(&ask, x * self.screen.size.0, y * self.screen.size.1, sure)?;
            if sure != Sure::No {
                return Ok(Spot::At(x, y));
            }
        }
        Err(Stop(format!("I can't find the {what}")))
    }
    /// The answer for a picture of the whole screen.
    fn look_for(&self, a: &Ask) -> Result<(Vec<Step>, Option<Hint>), String> {
        let ((w, h), k) = (self.screen.size, self.screen.scale.max(1.0));
        self.ask_picture(a, None, fit(w * k, h * k, LOOK, 1.0))
    }
    /// Looks again at a close-up around a point. Gives the better point and whether the thing is really there.
    fn closer(&self, a: &Ask, x: f64, y: f64, first: Option<Hint>) -> Result<(f64, f64, Sure), String> {
        let ((sw, sh), k) = (self.screen.size, self.screen.scale.max(1.0));
        let (cw, ch) = (sw * CLOSE_PART, sh * CLOSE_PART);
        let (left, top) = ((x - cw / 2.0).clamp(0.0, sw - cw), (y - ch / 2.0).clamp(0.0, sh - ch));
        let (a, close) = self.ask_picture(a, Some([left, top, cw, ch]), fit(cw * k, ch * k, CLOSE, CLOSE_GROW))?;
        Ok(match a.first() {
            Some(Step::Click(_, To::Point(a, b))) => {
                let (nx, ny) = (left + a * cw, top + b * ch);
                (nx, ny, sure_of(first, close, ((nx - x) / sw).hypot((ny - y) / sh)))
            }
            _ => (x, y, if first.is_some() { Sure::Maybe } else { Sure::Yes }),
        })
    }
    fn ask_picture(&self, a: &Ask, part: Option<[f64; 4]>, (w, h): (u32, u32)) -> Result<(Vec<Step>, Option<Hint>), String> {
        let (t, sure) = self.mind()?.picture(self.host.shot(part, w, h)?, a, &self.stopper)?;
        Ok((parse(&t), sure))
    }
    /// Writes a list or an email straight into the open app, as the words come.
    fn compose(&mut self, said: &Said, job: u64) -> Go {
        self.tell.status(Kind::Write, "");
        self.read.clear();
        let (soft, practice) = (enter_sends(&self.screen.app), self.options.practice);
        let (mut blanks, mut all, mut wrong) = (Blanks::default(), String::new(), None);
        let (host, tell, stopper) = (&self.host, &self.tell, &self.stopper);
        let mut put = |t: String| -> bool {
            if t.is_empty() {
                return true;
            }
            if !stopper.alive(job) {
                return false;
            }
            all += &t;
            tell.status(Kind::Write, &all);
            if !practice {
                wrong = host.act(&Act::Type(t, soft)).err();
            }
            wrong.is_none()
        };
        self.mind()?.write(&said.ask(), stopper, |t| put(blanks.piece(t)))?;
        put(blanks.rest());
        if let Some(w) = wrong {
            return Err(Stop(w));
        }
        self.did.push("Written".into());
        Ok(true)
    }
    /// Answers a question about what is on the screen.
    /// Answers from the web. False: nothing was found.
    fn search(&mut self, said: &Said, what: &str, job: u64) -> Go {
        let Some(web) = self.web.clone() else { return Ok(false) };
        self.tell.status(Kind::Look, &format!("Searching {}", web.name()));
        if self.alone {
            self.tell.plan(said.words(), &[format!("Search {} for \u{201c}{what}\u{201d}", web.name())]);
            self.tell.step(0, Progress::Now, "");
        }
        let pages = web.search(what, &self.stopper).inspect_err(|e| if self.alone { self.tell.step(0, Progress::Wrong, e) })?;
        if self.alone {
            let n = pages.len();
            let how = if n == 0 { Progress::Wrong } else { Progress::Done };
            self.tell.step(0, how, &format!("Searched {} for \u{201c}{what}\u{201d}: {}", web.name(), match n { 0 => "nothing found".into(), 1 => "1 page".into(), n => format!("{n} pages") }));
        }
        if pages.is_empty() {
            return Ok(false);
        }
        self.tell.status(Kind::Think, "Reading what I found");
        // the model on this computer has to read its list again after this
        self.read.clear();
        let mut all = String::new();
        self.mind()?.from_web(&for_model(&pages), what, &self.stopper, |t| {
            all += t;
            self.tell.answer(all.trim(), false);
            self.stopper.alive(job)
        })?;
        self.tell.answer(all.trim(), true);
        self.tell.sources(&pages);
        self.before = Some((said.words().into(), all.trim().into(), Instant::now()));
        self.did.push("Answered".into());
        Ok(true)
    }
    fn explain(&mut self, said: &Said, job: u64) -> Go {
        self.tell.status(Kind::Look, "Reading the screen");
        self.read.clear();
        let ((sw, sh), k) = (self.screen.size, self.screen.scale.max(1.0));
        let (w, h) = fit(sw * k, sh * k, LOOK, 1.0);
        if self.alone {
            self.tell.plan(said.words(), &["Look at the screen".into()]);
            self.tell.step(0, Progress::Now, "");
        }
        let picture = self.host.shot(None, w, h)?;
        if self.alone {
            self.tell.seen(&picture);
            self.tell.step(0, Progress::Done, "Looked at the screen");
        }
        let mut all = String::new();
        // a follow-up is about the answer before it
        let before = self.before.take().filter(|b| b.2.elapsed() < Duration::from_secs(240));
        self.mind()?.tell(picture, &said.ask(), before.as_ref().map(|b| (b.0.as_str(), b.1.as_str())), &self.stopper, |t| {
            all += t;
            self.tell.answer(all.trim(), false);
            self.stopper.alive(job)
        })?;
        self.tell.answer(all.trim(), true);
        if !said.words().is_empty() {
            self.before = Some((said.words().into(), all.trim().into(), Instant::now()));
        }
        self.did.push("Answered".into());
        Ok(true)
    }
}

/// What was done, in a few words.
pub fn in_words(a: &Act) -> String {
    let of = |s: &Spot| if let Spot::Row(r) = s { format!(" {}", r.name) } else { String::new() };
    match a {
        Act::Open(app) => format!("Opened {app}"),
        Act::Menu(m) => m.rsplit(" > ").next().unwrap_or(m).trim_end_matches('.').to_string(),
        Act::Click(How::Double, s) => format!("Double-clicked{}", of(s)),
        Act::Click(How::Right, s) => format!("Right-clicked{}", of(s)),
        Act::Click(_, s) => format!("Clicked{}", of(s)),
        Act::Move(_) => "Moved the pointer".into(),
        Act::Drag(a, b) => match (a, b) {
            (Spot::Row(a), Spot::Row(b)) => format!("Moved {} to {}", a.name, b.name),
            _ => "Moved it".into(),
        },
        Act::Scroll(w, 0) => format!("Scrolled to the {w}"),
        Act::Scroll(w, _) => format!("Scrolled {w}"),
        Act::Type(t, _) if t.chars().count() > 28 => format!("Typed \u{201c}{}\u{2026}\u{201d}", t.chars().take(27).collect::<String>()),
        Act::Type(t, _) => format!("Typed \u{201c}{t}\u{201d}"),
        Act::Key(k, 1) => match k.as_str() {
            "cmd+s" | "ctrl+s" => "Saved".into(),
            "cmd+a" | "ctrl+a" => "Selected everything".into(),
            "cmd+c" | "ctrl+c" => "Copied".into(),
            "cmd+v" | "ctrl+v" => "Pasted".into(),
            "cmd+z" | "ctrl+z" => "Undone".into(),
            "delete" | "backspace" => "Deleted".into(),
            _ => format!("Pressed {k}"),
        },
        Act::Key(k, n) => format!("Pressed {k} \u{d7} {n}"),
        Act::Set(r, v) => format!("{}: {v}", r.name),
        Act::Window(w) => match w.as_str() {
            "left" => "Window on the left",
            "right" => "Window on the right",
            "full" => "Window made full size",
            "minimize" => "Window hidden",
            "close" => "Window closed",
            _ => "Switched window",
        }
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::tests::pretend;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Pretend {
        /// programs that are open besides Notes
        more: Vec<String>,
        panel: RefCell<Vec<String>>,
        did: RefCell<Vec<Act>>,
        marks: RefCell<Vec<Mark>>,
        shots: RefCell<Vec<Option<[f64; 4]>>>,
        yes: bool,
        asked: RefCell<Vec<String>>,
        told: RefCell<String>,
    }
    impl Host for std::rc::Rc<Pretend> {
        fn platform(&self) -> Platform {
            Platform::Mac
        }
        fn screen(&self) -> Option<Screen> {
            let i = |id, role, name: &str, value: &str| Item { id, role, name: name.into(), value: value.into() };
            Some(Screen {
                app: "Slack".into(),
                items: vec![i(1, "button", "Save", ""), i(2, "button", "Delete", ""), i(3, "checkbox", "Dark mode", "off"), i(4, "link", "More", ""), i(5, "link", "More", "")],
                menus: vec!["Format > Bold".into()],
                all_apps: vec!["Notes".into()],
                apps: [vec!["Notes".into()], self.more.clone()].concat(),
                size: (1000.0, 800.0),
                scale: 2.0,
                ..Default::default()
            })
        }
        fn shot(&self, part: Option<[f64; 4]>, _: u32, _: u32) -> Result<String, String> {
            self.shots.borrow_mut().push(part);
            Ok("cGlj".into())
        }
        fn act(&self, a: &Act) -> Result<(), String> {
            self.did.borrow_mut().push(a.clone());
            Ok(())
        }
        fn draw(&self, m: &[Mark]) {
            *self.marks.borrow_mut() = m.to_vec();
        }
        fn settle(&self, _: &dyn Fn() -> bool) {}
        fn pen(&self) {}
        fn mouse(&self) -> (f64, f64) {
            (5.0, 6.0)
        }
    }
    impl Tell for std::rc::Rc<Pretend> {
        fn status(&self, _: Kind, t: &str) {
            *self.told.borrow_mut() = t.into();
        }
        fn confirm(&self, what: &str) -> bool {
            self.asked.borrow_mut().push(what.into());
            self.yes
        }
        fn answer(&self, t: &str, _: bool) {
            *self.told.borrow_mut() = t.into();
        }
        fn done(&self, _: &[String], _: f64) {}
        fn plan(&self, ask: &str, steps: &[String]) {
            self.panel.borrow_mut().push(format!("{ask} = {}", steps.len()));
        }
        fn step(&self, at: usize, how: Progress, text: &str) {
            if how != Progress::Now {
                self.panel.borrow_mut().push(format!("{at} {how:?} {text}"));
            }
        }
    }
    fn go(said: &str, answers: Vec<&'static str>, yes: bool) -> (Outcome, std::rc::Rc<Pretend>, Vec<serde_json::Value>) {
        let (m, seen) = pretend(answers);
        let p = std::rc::Rc::new(Pretend { yes, ..Default::default() });
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        let o = b.run(&Said::Text(said.into()));
        let s = seen.lock().unwrap().clone();
        (o, p, s)
    }
    fn key(k: &str) -> Act {
        Act::Key(k.into(), 1)
    }

    #[test]
    fn without_the_model() {
        let (o, p, seen) = go("open notes", vec![], false);
        assert_eq!((o, p.did.borrow()[0].clone(), seen.len()), (Outcome::Done, Act::Open("Notes".into()), 0));
    }
    /// "take me to the end" once made the trial model choose File > Quit
    #[test]
    fn closes_nothing_by_surprise() {
        for (said, line, yes, done) in [("finish the page for me", "window close", false, false), ("finish the page for me", "window close", true, true), ("finish the page for me", "key ctrl+q", false, false), ("close this window now", "window close", false, true)] {
            let (_, p, _) = go(said, vec![line], yes);
            assert_eq!(!p.did.borrow().is_empty(), done, "{said}: {line}");
        }
    }
    #[test]
    fn deletes_everything_only_after_a_yes() {
        let (_, p, seen) = go("delete everything", vec![], false);
        assert_eq!((p.did.borrow().clone(), seen.len()), (vec![key("cmd+a")], 0));
        let (_, p, _) = go("delete everything", vec![], true);
        assert_eq!(*p.did.borrow(), [key("cmd+a"), key("delete")]);
    }
    #[test]
    fn a_command_does_not_wait_for_reading_ahead() {
        let s = Stopper::default();
        let reading = s.job();
        s.make_way();
        assert!(!s.alive(reading));
        let task = s.begin();
        s.make_way();
        assert!(s.alive(task), "what runs goes on");
    }
    #[test]
    fn works_a_sum_out_in_the_calculator() {
        let typed = |s: &str| Act::Type(s.into(), false);
        let go = |said: &str| {
            let (m, _) = pretend(vec!["click 007\ntype 12+30"]);
            let p = std::rc::Rc::new(Pretend { more: vec!["Calculator".into()], ..Default::default() });
            Brain::new(p.clone(), p.clone(), Some(Mind::Local(m))).run(&Said::Text(said.into()));
            p.did.borrow().clone()
        };
        assert_eq!(go("open the calculator and work out 12 plus 30"), [Act::Open("Calculator".into()), typed("12+30"), key("enter")]);
        assert_eq!(go("open the calculator and type 12+30").last(), Some(&typed("12+30")), "only what was asked for");
    }
    #[test]
    fn sums_need_no_model() {
        let (o, p, seen) = go("what is 509 times 100?", vec![], false);
        assert_eq!((o, p.did.borrow().len(), seen.len()), (Outcome::Done, 0, 0));
        assert_eq!(*p.told.borrow(), "# 50,900\n509 \u{d7} 100 = 50,900");
    }
    #[test]
    fn the_panel_shows_each_step() {
        let (o, p, _) = go("open notes, then scroll down, then press the purple button", vec!["look", "wait"], false);
        let seen = p.panel.borrow().clone();
        assert_eq!((o, seen[0].as_str(), seen[1].as_str()), (Outcome::Failed, "open notes, then scroll down, then press the purple button = 3", "0 Done Opened Notes"));
        assert!(seen[2].starts_with("1 Done") && seen.last().unwrap().starts_with("2 Wrong"), "{seen:?}");
        let (_, p, _) = go("open notes", vec![], false);
        assert!(p.panel.borrow().is_empty(), "quick things need no panel");
    }
    #[test]
    fn several_actions() {
        let (o, p, seen) = go("make it dark, save and copy", vec!["set 004 turn on\nclick 002\nkey copy\nclick 001"], false);
        assert_eq!(o, Outcome::Done);
        let d = p.did.borrow();
        assert!(matches!(&d[0], Act::Set(r, v) if r.id == 3 && v == "on"));
        assert!(matches!(&d[1], Act::Click(How::Click, Spot::Row(r)) if r.id == 1));
        assert_eq!(d[2..], [key("cmd+c"), Act::Menu("Format > Bold".into())]);
        let prompt = seen[0]["prompt"].as_str().unwrap();
        assert!(prompt.ends_with("004 checkbox Dark mode off\n005 link More\n006 app Notes\n\nThe person said: make it dark, save and copy<|im_end|>\n<|im_start|>assistant\n<think></think>"), "{prompt}");
    }
    #[test]
    fn asks_before_deleting() {
        let (_, p, _) = go("get rid of it", vec!["click 003"], false);
        assert_eq!((p.did.borrow().len(), p.asked.borrow().clone()), (0, vec!["Delete".to_string()]));
        let (_, p, _) = go("get rid of it", vec!["click 003"], true);
        assert_eq!(p.did.borrow().len(), 1);
        let (_, p, _) = go("send it", vec!["key enter"], false);
        assert_eq!((p.did.borrow().len(), p.asked.borrow().len()), (0, 1));
    }
    #[test]
    fn unfinished_sentence() {
        assert_eq!(go("open the", vec!["wait"], false).0, Outcome::Wait);
    }
    #[test]
    fn looks_twice() {
        let (o, p, _) = go("click the blue bird", vec!["look", "click 899 899", "click 499 499"], false);
        assert_eq!((o, p.shots.borrow().len()), (Outcome::Done, 2));
        assert_eq!(p.shots.borrow()[1].unwrap().map(f64::round), [700.0, 560.0, 300.0, 240.0]);
        assert!(matches!(p.did.borrow()[0], Act::Click(How::Click, Spot::At(x, y)) if (x - 849.85).abs() < 0.01 && (y - 679.88).abs() < 0.01), "{:?}", p.did.borrow());
        let (_, p, _) = go("click on more at the bottom", vec!["click 005", "click 100 900", "click 500 500"], false);
        assert_eq!(p.shots.borrow().len(), 2, "two links are called More");
    }
    #[test]
    fn spoken_steps() {
        let said = |last| Said::Sound { wav: "UklG".into(), words: "Open notes, then select everything, then save it.".into(), last };
        for last in [true, false] {
            let (m, seen) = pretend(vec![]);
            let p = std::rc::Rc::new(Pretend::default());
            let o = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m))).run(&said(last));
            assert_eq!((o, p.did.borrow().len(), seen.lock().unwrap().len()), if last { (Outcome::Done, 3, 0) } else { (Outcome::Wait, 0, 0) });
        }
    }
    /// Does steps that arrive one by one, 60 ms apart. `!` stops everything, `~` holds it for 120 ms.
    fn talk(steps: &[&'static str], yes: bool) -> (Outcome, std::rc::Rc<Pretend>) {
        let (m, _) = pretend(vec![]);
        let p = std::rc::Rc::new(Pretend { yes, ..Default::default() });
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        let (line, stopper, steps) = (Line::default(), b.stopper.clone(), steps.to_vec());
        let l = line.clone();
        std::thread::spawn(move || {
            for s in steps {
                std::thread::sleep(Duration::from_millis(60));
                match s {
                    "!" => stopper.stop(),
                    "~" => {
                        stopper.hold();
                        l.push("save it".into());
                        std::thread::sleep(Duration::from_millis(120));
                        stopper.go_on();
                    }
                    s => l.push(s.into()),
                }
            }
            std::thread::sleep(Duration::from_millis(60));
            l.end();
        });
        (b.follow(&line), p)
    }
    #[test]
    fn steps_while_the_person_still_talks() {
        let (o, p) = talk(&["open notes", "scroll down", "save it"], false);
        assert_eq!((o, p.did.borrow().len()), (Outcome::Done, 3));
        assert_eq!(p.panel.borrow().iter().filter(|l| l.contains("Done")).count(), 3, "{:?}", p.panel.borrow());
        let (o, p) = talk(&["open notes", "!", "save it"], false);
        assert_eq!((o, p.did.borrow().len()), (Outcome::Stopped, 1));
        let t = Instant::now();
        let (o, p) = talk(&["open notes", "~"], false);
        assert_eq!((o, p.did.borrow().len(), t.elapsed() >= Duration::from_millis(240)), (Outcome::Done, 2, true));
    }
    #[test]
    fn asks_only_when_the_sentence_is_over() {
        let (o, p) = talk(&["open notes", "click delete", "save it"], true);
        assert_eq!((o, p.did.borrow().len(), p.asked.borrow().clone()), (Outcome::Done, 3, vec!["Delete".to_string()]));
        let (o, p) = talk(&["open notes", "click delete", "save it"], false);
        assert_eq!((o, p.did.borrow().len()), (Outcome::Done, 1), "after a no, the rest is left alone");
        let (o, p) = talk(&["click delete", "!"], true);
        assert_eq!((o, p.did.borrow().len(), p.asked.borrow().len()), (Outcome::Stopped, 0, 0));
    }
    #[test]
    fn asks_before_opening_something_it_only_sees() {
        let (o, p, _) = go("open Photoshop", vec!["look", "click 500 500 ~ 0.0001", "click 500 500 ~ 0.0001"], false);
        assert_eq!((o, p.did.borrow().len(), p.asked.borrow().clone()), (Outcome::Done, 0, vec!["Is it this?".to_string()]));
    }
    #[test]
    fn says_when_it_is_not_there() {
        let (o, p, _) = go("click the purple elephant", vec!["look", "click 899 899 ~ 0.4", "click 100 100 ~ 0.3"], true);
        assert_eq!((o, p.did.borrow().len(), p.asked.borrow().len()), (Outcome::Failed, 0, 0), "{}", p.told.borrow());
        for yes in [true, false] {
            let (o, p, _) = go("click the blue bird", vec!["look", "click 500 500 ~ 0.006", "click 520 520 ~ 0.006"], yes);
            assert_eq!((o, p.did.borrow().len(), p.asked.borrow().clone(), p.marks.borrow().len()), (Outcome::Done, yes as usize, vec!["Is it this?".to_string()], 0), "{yes}");
        }
        let (o, p, _) = go("click the blue bird", vec!["look", "click 500 500 ~ 0.0001", "click 500 500 ~ 0.0002"], false);
        assert_eq!((o, p.did.borrow().len(), p.asked.borrow().len()), (Outcome::Done, 1, 0));
    }
    #[test]
    fn draws() {
        let (o, p, seen) = go("make an arrow at the save button", vec![], false);
        assert_eq!((o, seen.len(), p.marks.borrow().len()), (Outcome::Done, 0, 1), "a known name needs no model");
        assert!(matches!(&p.marks.borrow()[0], Mark { shape: Shape::Arrow, spot: Spot::Row(r), .. } if r.id == 1));
        let (_, p, seen) = go("draw a red circle around the blue bird", vec!["look", "show 500 500", "show 500 500"], false);
        assert!(seen[0]["prompt"].as_str().unwrap().contains("The person said: show me the blue bird<"));
        assert!(matches!(p.marks.borrow()[0], Mark { shape: Shape::Circle, color: "red", spot: Spot::At(x, y), .. } if (x - 500.5).abs() < 1.0 && (y - 400.4).abs() < 1.0), "{:?}", p.marks.borrow());
        let (_, p, _) = go("write Hi there on the screen", vec![], false);
        assert_eq!((p.marks.borrow()[0].label.as_str(), p.did.borrow().len()), ("Hi there", 0));
        let (_, p, _) = go("remove the arrow", vec!["click 003"], true);
        assert_eq!(p.did.borrow().len(), 1, "nothing is drawn, so it is about the app");
    }
    #[test]
    fn then_the_next_thing() {
        let (o, p, seen) = go("open notes and write hi", vec!["click 006\nnext write hi", "type hi"], false);
        assert_eq!((o, p.did.borrow().clone()), (Outcome::Done, vec![Act::Open("Notes".into()), Act::Type("hi".into(), false)]));
        assert!(seen[1]["prompt"].as_str().unwrap().contains("The person said: write hi<"));
    }
    #[test]
    fn long_tasks() {
        // twelve steps, of which the model answers only those that no rule knows
        let (o, p, seen) = go("open notes, then scroll down, then make it bold, then press enter, then copy that, then paste it, then undo that, then scroll up, then go to the top, then save this, then turn on the dark mode, then select all", vec!["click 001", "set 004 on"], false);
        assert_eq!((o, p.did.borrow().len(), seen.len()), (Outcome::Done, 12, 2));
        // the model may also pass on the rest itself, more often than five times
        let (o, p, _) = go("do the thing", vec!["key tab\nnext again"; 8].into_iter().chain(["key tab"]).collect(), false);
        assert_eq!((o, p.did.borrow().len()), (Outcome::Done, 9));
        let (o, p, _) = go("open notes, then press the blue bird, then save this", vec!["wait"], false);
        assert_eq!((o, p.did.borrow().len()), (Outcome::Failed, 1));
        assert_eq!(*p.told.borrow(), "I don't know how to do this step: press the blue bird. Done before that: Opened Notes");
        let (o, p, _) = go("open notes, then delete it, then save this", vec!["click 003"], false);
        assert_eq!((o, p.did.borrow().len(), p.asked.borrow().len()), (Outcome::Done, 1, 1), "after a no, the rest is left alone too");
    }
    #[test]
    fn writes_and_answers() {
        let (_, p, _) = go("grocery list with milk and eggs", vec!["write", "milk\neggs [Your Name]"], false);
        let t: String = p.did.borrow().iter().map(|a| if let Act::Type(t, true) = a { t.clone() } else { panic!("{a:?}") }).collect();
        assert_eq!(t, "milk\neggs ");
        let (_, p, _) = go("what is this", vec!["tell", "A chat app."], false);
        assert_eq!(*p.told.borrow(), "A chat app.");
    }
    #[test]
    fn searches_the_web_only_when_allowed() {
        use crate::web::tests::{ANSWER, pretend as web};
        let ask = |said: &str, answers: Vec<&'static str>, w: Option<Web>| {
            let (m, seen) = pretend(answers);
            let p = std::rc::Rc::new(Pretend::default());
            let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
            b.web = w;
            let o = b.run(&Said::Text(said.into()));
            (o, p, seen.lock().unwrap().clone())
        };
        let (w, asked) = web("200 OK", ANSWER, "");
        let (o, p, seen) = ask("look up the Eiffel Tower", vec!["It is 330 metres tall."], Some(w));
        assert_eq!((o, p.told.borrow().as_str(), p.shots.borrow().len(), seen.len()), (Outcome::Done, "It is 330 metres tall.", 0, 1));
        assert!(seen[0]["prompt"].as_str().unwrap().contains("330 metres"));
        let a = asked.recv().unwrap();
        assert!(a.contains("Eiffel") && !a.contains("Slack") && !a.contains("Dark"), "nothing of the screen leaves: {a}");
        // a question about the world is searched, one about the screen is not
        let (w, asked) = web("200 OK", ANSWER, "");
        let (_, p, _) = ask("how tall is the Eiffel Tower?", vec!["tell", "330 metres."], Some(w));
        assert!(asked.recv().is_ok() && p.shots.borrow().is_empty());
        let (w, asked) = web("200 OK", ANSWER, "");
        let (_, p, _) = ask("what is this", vec!["tell", "A chat app."], Some(w));
        assert!(asked.try_recv().is_err() && p.shots.borrow().len() == 1);
        // without internet it answers by itself, unless a search was asked for
        let (_, p, _) = ask("how tall is the Eiffel Tower?", vec!["tell", "About 330 metres."], Some(web("500 No", "", "").0));
        assert_eq!((p.told.borrow().as_str(), p.shots.borrow().len()), ("About 330 metres.", 1));
        let (o, p, _) = ask("look up the Eiffel Tower", vec![], Some(web("429 No", "", "").0));
        assert_eq!(o, Outcome::Failed);
        assert!(p.told.borrow().contains("Try again in a minute"));
        let (o, p, _) = ask("look up xyzzy", vec![], Some(web("200 OK", "{}", "").0));
        assert_eq!((o, p.told.borrow().as_str()), (Outcome::Failed, "I found nothing about \u{201c}xyzzy\u{201d}"));
        // switched off: everything stays as it was
        let (_, p, _) = ask("how tall is the Eiffel Tower?", vec!["tell", "330 metres."], None);
        assert_eq!(p.shots.borrow().len(), 1);
    }
    #[test]
    fn points_at_a_thing() {
        let (_, p, _) = go("where is save", vec![], false);
        assert_eq!(p.marks.borrow()[0].label, "Save");
    }
}
