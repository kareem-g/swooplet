//! Turns what the person said into actions.
use crate::context::{Context, TaskStatus, Thumb};
use crate::dialog::{self, Action as DialogAction};
use crate::ink::{Drawing, Ink, Shape, Target, ink};
use crate::memory::{Kind as MemoryKind, Memory};
use crate::mind::{Ask, Mind};
use crate::flow::{Line, Next};
use crate::guard::{self, Action as GateAction, Context as GateContext, Intent, Risk, Source, Verdict};
use crate::net::{Hint, Stopper};
use crate::sums::{is_sum, sum, wants_result};
use crate::web::{Page, Web, about_the_world, asks_to_search, for_model};
use crate::words::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    /// The language of the current command, for the cursor's one action chip.
    fn set_lang(&self, _lang: &str) {}
    /// Where a row from the screen list is on the display, for a real mouse click.
    fn row_point(&self, _id: u64) -> Option<(f64, f64)> { None }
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
    /// The safety gate asks, with the typed verdict: risk kind, live
    /// target/recipient/amount and evidence. A UI can render this in the
    /// person's language (Options::language) instead of the plain text.
    fn confirm_risk(&self, verdict: &Verdict) -> bool {
        self.confirm(&verdict.text)
    }
    /// Asks with tappable options (pill / iOS glass) and waits; the index
    /// chosen, or None for no answer. Default: no native options UI, the
    /// runner falls back to `confirm` per option, and a typed/spoken
    /// option name afterwards resumes the same task either way.
    fn choose(&self, _what: &str, _options: &[String]) -> Option<usize> {
        None
    }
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
    /// Something was just remembered, so the person can undo it.
    fn remembered(&self, _id: u64, _text: &str) {}
    /// A blocker stopped the task and waits for the person. The panel
    /// stays up showing why, with the options as buttons; a tap/option
    /// name/"continue" resumes the exact same task from its checkpoint.
    fn blocked(&self, _why: &str, _options: &[String]) {}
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
const MOST: u32 = 48;
/// Upper bound of an explicit multi-step plan; far beyond real requests,
/// but bounded so a bad split or model loop can never run forever.
const MAX_PLAN_STEPS: usize = 64;
/// what is shown after the person said no
const LEFT: &str = "Left it alone";
/// The short site key used for remembering/verifying a site: ignores scheme,
/// www/web prefix, port and path ("http://127.0.0.1:8765/" -> "127").
fn site_root(site: &str) -> String {
    let s = site.trim().to_lowercase();
    let s = s.split("://").last().unwrap_or(&s);
    let s = s.trim_start_matches("www.").trim_start_matches("web.");
    let host = s.split('/').next().unwrap_or("");
    host.split(':').next().unwrap_or("").split('.').next().unwrap_or("").to_string()
}
/// The correction this computer taught Swooplet the hard way (2026-12-17):
/// Chrome lives on the main display and a site opens by keyboard, with no
/// picture of the screen needed. Stored in long-term memory on correction
/// and on verified success, and recalled into the instant router.
pub const SITE_RECIPE: &str = "Chrome and opening sites use the main display, not the second display. Open a site with the keyboard: focus Chrome on the main display, Ctrl+T for a new tab, Ctrl+L for the address bar, type the address, Enter. Never hunt for the address bar in a picture; if the screen cannot be seen, still do the keyboard steps and verify by the window title.";
#[derive(Clone, Debug)]
pub struct Options {
    /// ask before deleting, sending, buying or publishing
    pub careful: bool,
    /// only show what would happen
    pub practice: bool,
    /// the person's language for confirmations ("en", "ar", "tr", "es",
    /// "fr", "de", "it", …); empty means English. Detection never reads it.
    pub language: String,
    /// let the local model judge control labels the word lists call safe,
    /// and ask when it smells risk (decide::safety). Off until the live
    /// bench on the person's machine proves it; one 1-token call per click.
    pub judge: bool,
}
impl Default for Options {
    fn default() -> Self {
        Options { careful: true, practice: false, language: "en".into(), judge: false }
    }
}

pub struct Brain<H: Host, T: Tell> {
    pub host: H,
    pub tell: T,
    pub mind: Option<Mind>,
    pub options: Options,
    /// Optional open-source decision model chosen in Settings (Laya,
    /// NanoJev, or a self-hosted OpenAI-compatible model). Only ever
    /// escalates the safety gate; if unreachable, the built-in classifier
    /// and rules still apply.
    pub classifier: Option<std::sync::Arc<dyn crate::decide::Decider + Send + Sync>>,
    /// only there when the person switched web search on
    pub web: Option<Web>,
    /// long-term memory: on by default, opened at startup; shared with
    /// the settings page and the phone, so there is only ever one copy
    pub memory: Option<Arc<Mutex<Memory>>>,
    /// why the last request failed, so the failure can be learned from
    last_failure: String,
    /// rolling context window: recent screens, commands and actions,
    /// persisted beside long-term memory when there is a folder
    pub context: Context,
    context_tried: bool,
    flushed: usize,
    pub stopper: Stopper,
    screen: Screen,
    list: List,
    /// the list the model has already read
    read: String,
    did: Vec<String>,
    /// what the request before this one did, so a correction can say what was wrong
    last_did: Vec<String>,
    /// remembered during this request: one chip with Undo, shown at the end
    learned: Option<(u64, String)>,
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
    /// last memory learned automatically, for one-chip undo ("forget that")
    last_learned: Option<u64>,
    /// typed risk intent declared for the next committing action
    pending: Option<Intent>,
    /// select-all was just pressed in this request
    selected_all: bool,
    /// a task stopped by a blocker only the person can clear (captcha,
    /// credentials, a choice): "continue", an option name/number, or a
    /// tap resumes this exact task instead of starting over
    blocked: Option<Pending>,
    /// dialog labels already clicked in this task, so a dialog that
    /// survives its first answer gets the next answer, never a repeat
    tried_dialog: Vec<String>,
    /// site already opened before a blocker stopped the task: Continue
    /// verifies that same page instead of opening a duplicate tab
    resume_site: Option<String>,
    /// the last screenshot saved by the native screenshot action
    last_shot: Option<String>,
    /// an image the person pasted, as a data URL, for the next request
    pasted: Option<String>,
}
struct Pending {
    said: String,
    why: String,
    /// (label, row name to click fresh on resume)
    options: Vec<(String, Option<String>)>,
    /// site already open when this blocker fired
    opened_site: Option<String>,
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
        Brain { host, tell, mind, options: Options::default(), classifier: None, web: None, memory: None, last_failure: String::new(), context: Context::default(), context_tried: false, flushed: 0, stopper: Stopper::default(), screen: Screen::default(), list: List::default(), read: String::new(), did: vec![], last_did: vec![], learned: None, drawn: vec![], pointing: false, penned: false, missing: "The model is still starting".into(), alone: true, before: None, line: None, now: 0, last_learned: None, pending: None, selected_all: false, blocked: None, tried_dialog: vec![], resume_site: None, last_shot: None, pasted: None }
    }
    /// Attach a pasted image (data URL) to the next request.
    pub fn set_pasted(&mut self, image: Option<String>) { self.pasted = image; }
    /// Where screenshots are saved: ~/Pictures/Swooplet (or the temp folder).
    fn shot_folder() -> PathBuf {
        let home = std::env::var_os("HOME").map(PathBuf::from).or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from));
        match home {
            Some(h) if h.join("Pictures").is_dir() => h.join("Pictures").join("Swooplet"),
            Some(h) => h.join("Swooplet"),
            None => std::env::temp_dir().join("swooplet"),
        }
    }
    /// Save a screenshot of what is on the screen now. Returns its path.
    fn save_screenshot(&mut self) -> Result<String, String> {
        if let Some(s) = self.host.screen() { self.screen = s; }
        let ((sw, sh), k) = (self.screen.size, self.screen.scale.max(1.0));
        if sw < 10.0 || sh < 10.0 { return Err("I can't see the screen right now".into()); }
        let (w, h) = (((sw * k).round() as u32).clamp(1, 2560), ((sh * k).round() as u32).clamp(1, 1600));
        let b64 = self.host.shot(None, w, h)?;
        let bytes = crate::ears::unbase64(&b64).ok_or("The screenshot was not a picture")?;
        let dir = Self::shot_folder();
        std::fs::create_dir_all(&dir).map_err(|e| format!("I could not make the screenshot folder: {e}"))?;
        let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        let path = dir.join(format!("screenshot-{ms}.jpg"));
        std::fs::write(&path, bytes).map_err(|e| format!("I could not save the screenshot: {e}"))?;
        let path = path.display().to_string();
        self.last_shot = Some(path.clone());
        Ok(path)
    }
    fn home_dir() -> Option<PathBuf> {
        std::env::var_os("HOME").map(PathBuf::from).or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
    }
    /// Turn a spoken file name into a path: screenshot/photo/image uses the
    /// last screenshot (taking one if there is none); a real path is used as is.
    fn resolve_upload(&mut self, what: &str) -> Result<String, String> {
        let low = what.trim().to_lowercase();
        let refers_shot = ["screenshot", "screen shot", "photo", "image", "picture", "it", "this"].iter().any(|w| low == *w || low.contains(w));
        if refers_shot && !low.contains('/') && !low.contains('\\') {
            if let Some(p) = &self.last_shot {
                if Path::new(p).is_file() { return Ok(p.clone()); }
            }
            return self.save_screenshot();
        }
        let raw = what.trim().trim_matches(|c| c == '"' || c == '\'');
        let raw = raw.strip_prefix("~/").map(|rest| Self::home_dir().map(|h| h.join(rest))).flatten().map(|p| p.display().to_string()).unwrap_or_else(|| raw.to_string());
        let p = PathBuf::from(&raw);
        if p.is_file() { return Ok(p.display().to_string()); }
        if refers_shot {
            if let Some(last) = &self.last_shot { if Path::new(last).is_file() { return Ok(last.clone()); } }
            return self.save_screenshot();
        }
        Err(format!("I can't find the file {what}"))
    }
    fn surface_key(&self) -> String {
        let t = self.screen.title.to_lowercase();
        let t = t.trim_start_matches(|c: char| c == '(' || c.is_ascii_digit() || c == ')').trim();
        let t = t.strip_suffix(" - google chrome").or_else(|| t.strip_suffix(" - chromium")).or_else(|| t.strip_suffix(" - brave")).or_else(|| t.strip_suffix(" - mozilla firefox")).unwrap_or(t);
        format!("{}|{}", self.screen.app.to_lowercase(), t.trim())
    }
    fn learned_control(&self, what: &str) -> Option<Spot> {
        let mem = self.memory.as_ref()?;
        let m = mem.lock().unwrap();
        let key = self.surface_key();
        let want = what.to_lowercase();
        for e in m.list().iter().rev() {
            let Some(rest) = e.text.strip_prefix("control ") else { continue };
            // human text may precede " | " and the machine part
            let json = rest.rsplit(" | ").next().unwrap_or(rest).trim();
            let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { continue };
            if v["surface"].as_str() != Some(key.as_str()) { continue; }
            let w = v["what"].as_str().unwrap_or("").to_lowercase();
            if w != want && !(want.contains(&w) || w.contains(&want)) { continue; }
            let (x, y) = (v["x"].as_f64()?, v["y"].as_f64()?);
            if (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y) {
                return Some(Spot::At(x * self.screen.size.0, y * self.screen.size.1));
            }
        }
        None
    }
    fn remember_control(&mut self, what: &str, x: f64, y: f64, label: &str) {
        let (sw, sh) = (self.screen.size.0.max(1.0), self.screen.size.1.max(1.0));
        let (nx, ny) = ((x / sw).clamp(0.0, 1.0), (y / sh).clamp(0.0, 1.0));
        let surface = self.surface_key();
        let (app, title) = surface.split_once('|').unwrap_or((&surface, ""));
        let labeled = if label.trim().is_empty() { what.to_string() } else { label.trim().to_string() };
        let human = format!(
            "{} in {} ({}): {}% across and {}% down the screen",
            labeled, title, app, (nx * 100.0).round() as i32, (ny * 100.0).round() as i32
        );
        let text = format!("control {} | {}", human, serde_json::json!({
            "surface": surface, "what": what.to_lowercase(),
            "x": nx, "y": ny, "label": label
        }));
        if let Some(mem) = self.memory.clone() {
            if let Ok(id) = mem.lock().unwrap().remember(MemoryKind::App, &text, &["control", "send"]) {
                self.note_learned(id, &human);
            }
        }
    }
    /// True when the messaging file preview is open (a caption box or a Send button is showing).
    fn preview_open(&self) -> bool {
        self.list.rows.iter().any(|r| {
            let n = r.name.to_lowercase();
            (r.role.contains("field") && n.contains("caption"))
                || (r.role.contains("button") && (n == "send" || n.starts_with("send ")))
        })
    }
    /// Find a control on the current screen using the accessibility list
    /// first, then the model's decision over the list, then a visual look.
    /// Returns the spot and whether it is a confident find.
    fn locate_control(&mut self, what: &str, said: &Said, _job: u64) -> Result<(Spot, bool), Stop> {
        self.see_screen();
        self.list = make_list_for(&self.screen, what);
        if let Some(spot) = self.learned_control(what) {
            return Ok((spot, true));
        }
        if let Some(n) = named(what, &self.list.rows) {
            if let Some(row) = self.list.rows.get(n - 1).filter(|r| r.id != 0) {
                return Ok((Spot::Row(row.clone()), true));
            }
        }
        // A button whose accessible name is a longer phrase, such as "Send 1 selected".
        let wanted = what.trim().to_lowercase();
        let (stem, role) = [" button", " field", " tab", " item", " link", " menu item"].iter().find_map(|r| wanted.strip_suffix(r).map(|s| (s.trim().to_string(), r.trim().to_string()))).unwrap_or((wanted.clone(), String::new()));
        if !stem.is_empty() {
            if let Some(row) = self.list.rows.iter().find(|r| {
                let n = r.name.to_lowercase();
                (role.is_empty() || r.role.contains(&role)) && (n == stem || n.starts_with(&format!("{stem} ")))
            }).filter(|r| r.id != 0) {
                return Ok((Spot::Row(row.clone()), true));
            }
        }
        let words = format!("click the {what}");
        let ask = Ask { words: &words, sound: None };
        if self.mind.is_some() {
            let a = self.mind()?.act(&self.list.text, &ask, &self.stopper).unwrap_or_default();
            for s in parse(&a) {
                match s {
                    Step::Click(_, To::Row(n)) => {
                        if let Some(row) = self.list.rows.get(n.saturating_sub(1)).filter(|r| r.id != 0) {
                            return Ok((Spot::Row(row.clone()), true));
                        }
                    }
                    Step::Click(_, To::Point(x, y)) => {
                        return Ok((Spot::At(x * self.screen.size.0, y * self.screen.size.1), true));
                    }
                    _ => {}
                }
            }
        }
        self.read.clear();
        let (steps, sure) = self.look_for(&ask)?;
        let first = steps.iter().find_map(|s| match s {
            Step::Click(how, To::Point(x, y)) => Some((*how, *x, *y)),
            _ => None,
        });
        let Some((how, x, y)) = first else {
            let _ = said;
            return Err(Stop(format!("I can't find the {what} on the screen")));
        };
        let (sx, sy, sure) = self.closer(&ask, x * self.screen.size.0, y * self.screen.size.1, sure)?;
        if sure == Sure::No { return Err(Stop(format!("I can't find the {what} on the screen"))); }
        Ok((Spot::At(sx, sy), sure == Sure::Yes && how == How::Click))
    }
    fn click_spot(&mut self, spot: Spot) -> Result<(), String> {
        // A real mouse click at the row's place works with web UIs (AXPress on
        // Chromium/Electron menu items is often a no-op); fall back to the row.
        if let Spot::Row(r) = &spot {
            if let Some((x, y)) = self.host.row_point(r.id) {
                return self.act(Act::Click(How::Click, Spot::At(x, y)));
            }
        } else {
        }
        self.act(Act::Click(How::Click, spot))
    }
    /// Click something by asking the model to find it in a picture of the
    /// screen. When it is not sure, point at the candidate and ask first.
    fn visual_click(&mut self, goal: &str, safe_said: &Said, _deep: u32, _job: u64) -> Go {
        self.tell.status(Kind::Look, "Looking");
        self.read.clear();
        let ask = Ask { words: goal, sound: None };
        let (steps, sure) = self.look_for(&ask)?;
        let Some(Step::Click(how, To::Point(x, y))) = steps.first().cloned() else {
            return Err(Stop(format!("I can't find where to click for: {goal}")));
        };
        let (sx, sy, sure) = self.closer(&ask, x * self.screen.size.0, y * self.screen.size.1, sure)?;
        if sure == Sure::No {
            return Err(Stop(format!("I can't find where to click for: {goal}")));
        }
        if sure == Sure::Maybe && !self.options.practice {
            self.point(Spot::At(sx, sy), "");
            let yes = self.ask("Is it this?");
            self.host.draw(&self.drawn);
            self.pointing = false;
            if !yes {
                self.did.push(LEFT.into());
                return Ok(false);
            }
        } else if self.gate(GateAction::Point, safe_said).is_none() {
            return Ok(false);
        }
        self.act(Act::Click(how, Spot::At(sx, sy)))?;
        Ok(true)
    }
    fn chat_is_open(&self, person: &str) -> bool {
        let who = person.to_lowercase();
        self.list.rows.iter().any(|r| {
            let n = r.name.to_lowercase();
            n.eq_ignore_ascii_case("attach")
                || n.contains(&format!("type a message to {who}"))
                || n.contains("type a message")
                || (r.role.contains("entry") && n.contains("message"))
        })
    }
    /// Choose the chat for a person on a messaging page, by the row if it is
    /// in the accessibility list, otherwise by asking the model to find the chat.
    fn open_person_chat(&mut self, person: &str, said: &Said, deep: u32, job: u64) -> Go {
        let who = lower_tr(person);
        let hits: Vec<Row> = self.list.rows.iter().filter(|r| {
            let n = lower_tr(&r.name);
            n == who || n.starts_with(&format!("{who} "))
        }).cloned().collect();
        if hits.len() > 1 {
            return Err(Stop(format!("I found {} chats called {person}; I did not send anything", hits.len())));
        }
        if self.chat_is_open(person) {
            return Ok(true);
        }
        if hits.len() == 1 {
            self.click_spot(Spot::Row(hits[0].clone()))?;
            std::thread::sleep(Duration::from_millis(1000));
            self.see_screen();
            self.list = make_list_for(&self.screen, said.words());
        }
        if !self.chat_is_open(person) {
            let safe = Said::Text(format!("click the {person} chat"));
            let goal = format!("click the {person} chat on the left");
            if !self.visual_click(&goal, &safe, deep, job)? {
                return Err(Stop(format!("I could not find the {person} chat; I did not send anything")));
            }
            std::thread::sleep(Duration::from_millis(1200));
            self.see_screen();
            self.list = make_list_for(&self.screen, said.words());
            if !self.chat_is_open(person) {
            }
        }
        Ok(true)
    }
    /// Attach a file in the current chat by deciding where the attach and
    /// photo controls are from the screen (not by app-specific selectors),
    /// enter the path in the file chooser, then locate the Send button and
    /// ask the safety gate before clicking it. If the button was found only
    /// by a visual guess it is pointed out and remembered for next time.
    fn attach_and_send(&mut self, path: &str, person: &str, said: &Said, deep: u32, job: u64) -> Go {
        self.tell.status(Kind::Write, "Attaching the file");
        let (attach, _) = self.locate_control("attach button", said, job)?;
        self.click_spot(attach)?;
        std::thread::sleep(Duration::from_millis(800));
        let (option, _) = self.locate_control("photo and video option", said, job)
            .or_else(|_| self.locate_control("photos and videos option", said, job))
            .or_else(|_| self.locate_control("photo option", said, job))?;
        self.click_spot(option)?;
        std::thread::sleep(Duration::from_millis(2400));
        match self.host.platform() {
            Platform::Mac => {
                self.act(Act::Key("cmd+shift+g".into(), 1))?;
                std::thread::sleep(Duration::from_millis(500));
                self.act(Act::Type(path.to_string(), false))?;
                std::thread::sleep(Duration::from_millis(350));
                self.act(Act::Key("enter".into(), 1))?;
                std::thread::sleep(Duration::from_millis(600));
                let _ = self.act(Act::Key("enter".into(), 1));
            }
            Platform::Linux => {
                self.act(Act::Key("ctrl+l".into(), 1))?;
                std::thread::sleep(Duration::from_millis(450));
                self.act(Act::Type(path.to_string(), false))?;
                std::thread::sleep(Duration::from_millis(350));
                self.act(Act::Key("enter".into(), 1))?;
            }
            Platform::Windows => {
                self.act(Act::Type(path.to_string(), false))?;
                std::thread::sleep(Duration::from_millis(350));
                self.act(Act::Key("enter".into(), 1))?;
            }
        }
        // Give the picker time to close and the photo preview to open and paint.
        std::thread::sleep(Duration::from_millis(2600));
        self.see_screen();
        let mut preview = self.preview_open();
        if !preview {
            for _ in 0..10 {
                std::thread::sleep(Duration::from_millis(500));
                self.see_screen();
                if self.preview_open() { preview = true; break; }
            }
        }
        if !preview {
            return Err(Stop("The file preview did not open, so I did not send anything".into()));
        }
        std::thread::sleep(Duration::from_millis(600));
        self.see_screen();
        let (send, confident) = self.locate_control("send button", said, job)?;
        if !confident {
            self.point(send.clone(), "");
        }
        let mut intent = Intent::new(Risk::Send, Source::Router);
        if !person.is_empty() { intent.to = Some(person.to_string()); }
        self.pending = Some(intent);
        let allowed = self.gate(GateAction::Point, said).is_some();
        if !allowed { return Ok(false); }
        // Coordinates are captured before the click because seeing the screen
        // again renumbers the accessibility rows.
        let spot_xy = match &send {
            Spot::At(x, y) => Some((*x, *y)),
            Spot::Row(r) => self.host.row_point(r.id),
            _ => None,
        };
        self.click_spot(send.clone())?;
        std::thread::sleep(Duration::from_millis(1200));
        self.see_screen();
        if self.preview_open() {
            return Err(Stop("I clicked Send but the preview is still open, so I did not save that spot".into()));
        }
        // Only remember where Send was once the preview has actually closed.
        if let Some((x, y)) = spot_xy {
            if self.learned_control("send button").is_none() {
                self.remember_control("send button", x, y, "Send button");
            }
        }
        let who = if person.is_empty() { "the chat" } else { person };
        self.did.push(format!("Sent {} to {who}", Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())));
        let _ = (deep, job);
        Ok(true)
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
        self.attach_context();
        self.see_screen();
        // Idle time is the slow loop: archive the screen change, verify
        // the last task and compact old context while nothing is acting.
        // The fast executor never waits on any of this.
        self.observe_screen(None);
        if self.context.needs_slow_work().any() {
            let report = self.context.run_slow(None, None);
            self.file_episodes(report.episodes);
        }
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
        let words = said.words().to_string();
        let outcome = self.whole(true, &words, |me, job| me.one(said, 0, job));
        // The learning loop: a failure becomes a standing lesson and a
        // proven job a recipe, both recalled before the next attempt.
        // Memory is on by default; no "remember" needed.
        if let Some(mem) = self.memory.clone() {
            let mut m = mem.lock().unwrap();
            match outcome {
                Outcome::Failed => {
                    let why = std::mem::take(&mut self.last_failure);
                    let did = self.did.clone();
                    let _ = m.learn_from_failure(&words, &why, &did);
                }
                Outcome::Done if !self.did.iter().any(|d| d.starts_with("Remembered:")) => {
                    let did = self.did.clone();
                    let _ = m.learn_from_success(&words, &did);
                }
                _ => {}
            }
        }
        outcome
    }
    /// The person talked over the task. Stops what is running and keeps
    /// the goal, what was done and what they said instead, so the next
    /// request can pick it up. (While a task runs, the host stops it
    /// through the stopper; the interrupted state is kept either way.)
    pub fn barge_in(&mut self, said: &str) {
        self.attach_context();
        self.context.barge_in(said);
        let _ = self.context.save();
        self.stopper.stop();
    }
    /// A streamed frame arrived: keep its metadata as a screen
    /// observation, change-gated like the accessibility text.
    pub fn observe_frame(&mut self, thumb: Thumb) {
        self.attach_context();
        self.observe_screen(Some(thumb));
    }
    /// Persist the context beside long-term memory, once a folder exists.
    /// The host assigns `memory` after building the brain, so this is lazy;
    /// without memory the context lives for the session only.
    fn attach_context(&mut self) {
        if self.context_tried || self.context.path().is_some() {
            return;
        }
        let Some(dir) = self.memory.as_ref().and_then(|m| m.lock().unwrap().path().parent().map(|p| p.to_path_buf())) else {
            return;
        };
        self.context_tried = true;
        if let Ok(mut restored) = Context::open(&dir) {
            let recorded = std::mem::take(&mut self.context);
            restored.absorb(recorded);
            self.context = restored;
        }
    }
    fn observe_screen(&mut self, thumb: Option<Thumb>) {
        if !self.screen.app.is_empty() {
            let (app, title, text) = (self.screen.app.clone(), self.screen.title.clone(), self.list.text.clone());
            self.context.observe(&app, &title, &text, thumb);
        }
    }
    /// What was done since the last flush goes into the context window,
    /// so the next step of a long request can refer back to it.
    fn flush_did(&mut self) {
        let fresh: Vec<String> = self.did[self.flushed.min(self.did.len())..].to_vec();
        self.flushed = self.did.len();
        for done in fresh {
            self.context.record_action(&done);
        }
    }
    /// Distilled episodes also become long-term episodic memory.
    fn file_episodes(&mut self, episodes: Vec<crate::context::Episode>) {
        if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
            for episode in episodes {
                let _ = m.remember(MemoryKind::Episode, &episode.text, &["context"]);
            }
        }
    }
    /// Does the steps of a sentence that is still being said.
    pub fn follow(&mut self, line: &Line) -> Outcome {
        let o = match line.only() {
            Some(one) => self.run(&Said::Text(one)),
            None => {
                self.line = Some(line.clone());
                let goal = line.all().join(", then ");
                self.whole(false, &goal, |me, job| if me.stopper.acting(job) { me.along(line, job) } else { Ok(false) })
            }
        };
        self.line = None;
        line.leave();
        o
    }
    /// One Remembered line, however many times the same thing is said in
    /// one request, and one chip with Undo for it.
    fn note_learned(&mut self, id: u64, text: &str) {
        let line = format!("Remembered: {}", text.trim());
        if !self.did.iter().any(|d| d.eq_ignore_ascii_case(&line)) {
            self.did.push(line);
        }
        self.learned = Some((id, text.trim().to_string()));
    }
    fn tell_learned(&mut self) {
        if let Some((id, text)) = self.learned.take() {
            self.tell.remembered(id, &text);
        }
    }
    /// Learning is automatic: a correction or a plain preference is
    /// remembered as it is said, with no "remember that" needed. The
    /// request itself still runs as asked.
    fn learn_automatically(&mut self, said: &str) {
        let Some(m) = self.memory.clone() else { return };
        let before = self.last_did.join(", ");
        let learned = m.lock().unwrap().learn_from_correction(said, &before);
        if let Ok(Some(id)) = learned {
            self.note_learned(id, said);
        }
    }
    fn whole(&mut self, alone: bool, goal: &str, work: impl FnOnce(&mut Self, u64) -> Go) -> Outcome {
        self.attach_context();
        self.resume_site = None;
        // "continue"/"resume" (or tapping one of a blocker's options) picks
        // the saved task up again instead of replacing it - and losing its
        // checkpoint - with the answer word itself.
        let resume_goal;
        let resuming_blocked = self.blocked.as_ref().is_some_and(|p| blocked_answer(p, goal));
        let task_goal = if (self.context.can_resume() || self.has_remaining_plan()) && (continue_request(goal) || resuming_blocked) {
            resume_goal = self.context.task().goal.clone();
            resume_goal.as_str()
        } else {
            goal
        };
        self.host.set_lang(&command_language(task_goal, &self.options.language));
        self.context.begin_task(task_goal);
        let job = self.stopper.begin();
        let t = Instant::now();
        self.did.clear();
        self.flushed = 0;
        self.learned = None;
        self.pending = None;
        self.selected_all = false;
        (self.alone, self.now) = (alone, job);
        if std::mem::take(&mut self.pointing) {
            self.host.draw(&self.drawn);
        }
        self.host.begin();
        let r = work(self, job);
        self.host.end();
        self.stopper.end();
        if !self.did.is_empty() {
            self.last_did = self.did.clone();
        }
        self.flush_did();
        match &r {
            _ if self.stopper.job() != job => {
                self.context.barge_in("");
            }
            Ok(false) if self.did.is_empty() => self.context.finish_task(TaskStatus::Waiting, "the sentence was not finished"),
            Ok(_) => self.context.finish_task(TaskStatus::Done, ""),
            Err(Stop(why)) => self.context.finish_task(TaskStatus::Failed, why),
        };
        let _ = self.context.save();
        let episodes = self.context.take_new_episodes();
        // a correction already learned this request is one memory, not two
        if self.learned.is_none() {
            self.file_episodes(episodes);
        }
        match r {
            _ if self.stopper.job() != job => {
                self.tell_learned();
                Outcome::Stopped
            }
            Ok(false) if self.did.is_empty() => Outcome::Wait,
            Ok(_) => {
                // the same Remembered line never shows twice
                let mut seen: Vec<String> = Vec::new();
                self.did.retain(|d| {
                    let key = d.to_lowercase();
                    !key.starts_with("remembered:") || !seen.contains(&key) && { seen.push(key); true }
                });
                self.tell_learned();
                self.tell.done(&self.did, t.elapsed().as_secs_f64());
                Outcome::Done
            }
            Err(Stop(why)) => {
                self.tell_learned();
                self.last_failure = why.clone();
                // part of it was done: say where it ended
                let why = if self.did.is_empty() { why } else { format!("{why}. Done before that: {}", self.did.join(", ")) };
                self.tell.status(Kind::Sorry, &why);
                Outcome::Failed
            }
        }
    }
    /// One request. False with nothing done: the sentence is not finished yet.
    fn one(&mut self, said: &Said, deep: u32, job: u64) -> Go {
        // A blocker stopped the last task and asked, with options. A tap,
        // a typed option, or a spoken "continue" resumes that exact task.
        if deep == 0 && self.blocked.is_some() {
            if let Some(go) = self.resume(said, job)? {
                return Ok(go);
            }
            self.blocked = None; // a new task replaces the stopped one
        }
        // A saved long plan resumes at its checkpoint: steps before it are
        // never repeated, even after a failure, a stop or a restart.
        if deep == 0 && continue_request(said.words()) && self.has_remaining_plan() {
            return self.resume_plan(job);
        }
        // A pasted image goes to the model with the person's question (or on its own).
        if deep == 0 && self.pasted.is_some() && !matches!(said, Said::Sound { last: false, .. }) {
            if !self.stopper.alive(job) { return Ok(false); }
            if !self.stopper.acting(job) { return Ok(false); }
            let image = self.pasted.take().unwrap_or_default();
            return self.answer_image(image, said, job);
        }
        let mut parts = steps_in(said.words());
        // A finished correction or preference is learned on its own; a
        // sentence still being said is not learned half-way, and an
        // explicit "remember ..." is handled just below.
        let finished = matches!(said, Said::Text(_)) || matches!(said, Said::Sound { last: true, .. });
        let low = said.words().trim().to_lowercase();
        let explicit = ["remember that ", "remember ", "افتكر ان ", "افتكر "].iter().any(|pre| low.starts_with(pre));
        if deep == 0 && finished && !explicit {
            self.learn_automatically(said.words().trim());
        }
        // The same "remember ..." twice in one sentence is one step.
        let mut kept: Vec<String> = Vec::new();
        for part in parts.drain(..) {
            let key = part.trim().to_lowercase();
            let remember = ["remember that ", "remember ", "افتكر ان ", "افتكر "].iter().any(|pre| key.starts_with(pre));
            if !remember || !kept.iter().any(|k| k.trim().eq_ignore_ascii_case(&key)) {
                kept.push(part);
            }
        }
        let parts = kept;
        if parts.len() > 1 {
            if matches!(said, Said::Sound { last: false, .. }) {
                return Ok(false); // more steps may follow
            }
            self.alone = false;
            return self.each(&parts, deep, job);
        }
        // One-chip undo for automatic learning: no need to open Settings.
        {
            let low = said.words().trim().to_lowercase();
            if ["forget that", "forget what you learned", "undo that learning", "undo learning", "انس اللي اتعلمته", "انسى اللي اتعلمته"].contains(&low.as_str()) {
                if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
                    let id = self.last_learned.take().or_else(|| m.list().last().map(|e| e.id));
                    if let Some(id) = id {
                        let text = m.list().iter().find(|e| e.id == id).map(|e| e.text.clone()).unwrap_or_default();
                        if m.forget(id).unwrap_or(false) {
                            eprintln!("[memory] forgot #{id}: {text}");
                            self.did.push(format!("Forgot: {text}"));
                            return Ok(true);
                        }
                    }
                }
                self.did.push("Nothing learned to forget".into());
                return Ok(true);
            }
        }
        // "remember that ..." goes straight into long-term memory (a bonus;
        // learning below is automatic and never needs this)
        {
            let w = said.words().trim();
            let low = w.to_lowercase();
            for pre in ["remember that ", "remember ", "افتكر ان ", "افتكر "] {
                if let Some(rest) = low.strip_prefix(pre) {
                    let text = &w[w.len() - rest.len()..];
                    match self.memory.clone() {
                        Some(m) => match m.lock().unwrap().remember(MemoryKind::Preference, text.trim(), &[]) {
                            Ok(id) => {
                                self.note_learned(id, text.trim());
                                return Ok(true);
                            }
                            Err(e) => return Err(Stop(e)),
                        },
                        // Memory is on by default; if it somehow is not,
                        // say so instead of silently pretending.
                        None => return Err(Stop("Memory is not available on this computer right now, so I could not remember that".into())),
                    }
                }
            }
        }
        self.see_screen();
        if sum(said.words()).is_none() {
            self.clear_blockers(said.words(), job, false)?;
        }
        self.list = make_list_for(&self.screen, said.words());
        // Long-term memory is on by default: recall goes to the planner
        // prompt and to the instant router below; rolling context joins
        // it in one hard budget.
        let mut recalled = String::new();
        {
            recalled = match &self.memory {
                Some(m) => m.lock().unwrap().recall(said.words(), crate::memory::DEFAULT_RECALL_CHARS),
                None => String::new(),
            };
            let rows = self.list.text.clone();
            let prior = self.context.has_prior();
            let block = self.context.assemble_within(said.words(), &recalled, &self.list.text);
            if !block.is_empty() {
                if prior {
                    self.list.text.push('\n');
                    self.list.text.push_str(&block);
                } else {
                    self.list.text.push_str("\nRemembered about this person and computer:\n");
                    self.list.text.push_str(&block);
                }
            }
            // Recorded after assembling, so the block is about earlier
            // moments only. A half-heard sentence is not a command yet.
            if !matches!(said, Said::Sound { last: false, .. }) {
                self.context.record_command(said.words());
            }
            if !self.screen.app.is_empty() {
                let (app, title) = (self.screen.app.clone(), self.screen.title.clone());
                self.context.observe(&app, &title, &rows, None);
            }
        }
        // A correction about displays / seeing / the keyboard is learned
        // at once, not just obeyed once.
        {
            let low = said.words().to_lowercase();
            let about = ["main display", "second display", "other display", "can't see", "cannot see", "cant see", "keyboard", "address bar"].iter().any(|w| low.contains(w));
            let correcting = ["no", "not ", "never", "always", "must", "should", "use ", "remember", "default"].iter().any(|w| low.contains(w));
            if about && correcting && self.learned.is_none() {
                if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
                    match m.remember(MemoryKind::Correction, SITE_RECIPE, &["chrome", "display", "site"]) {
                        Ok(_) => eprintln!("[memory] learned correction: main display + keyboard site-open"),
                        Err(e) => eprintln!("[memory] could not learn correction: {e}"),
                    }
                    recalled = m.recall(said.words(), crate::memory::DEFAULT_RECALL_CHARS);
                }
                // A pure correction, with no site to open now, is done here.
                if browser_steps_named(said.words(), &self.list.rows).is_none() {
                    self.did.push("Remembered: main display, and sites open by keyboard".into());
                    return Ok(true);
                }
            }
        }
        // Native screenshot command (and remember the file for a later send).
        {
            let cmd = said.words().trim().trim_end_matches(['.', '!']).to_lowercase();
            if !matches!(said, Said::Sound { last: false, .. })
                && (cmd == "screenshot" || cmd == "take screenshot" || cmd.starts_with("take a screenshot") || cmd.starts_with("take screenshot") || cmd.starts_with("capture the screen") || cmd.starts_with("capture screen"))
            {
                if deep == 0 && !self.stopper.acting(job) {
                    return Ok(false);
                }
                let path = self.save_screenshot().map_err(Stop)?;
                self.did.push(format!("Saved screenshot to {path}"));
                return Ok(true);
            }
        }
        // Send an attached file/screenshot to a person: "send the screenshot to Mesut on WhatsApp".
        {
            let w = said.words().trim().to_string();
            if let Some((person, what)) = send_file_request(&w) {
                let title = self.screen.title.to_lowercase();
                let app = self.screen.app.to_lowercase();
                let messaging = ["whatsapp", "telegram", "messenger", "signal", "messages", "chat"].iter().any(|m| title.contains(m) || app.contains(m));
                if messaging {
                    if deep == 0 && !self.stopper.acting(job) {
                        return Ok(false);
                    }
                    self.open_person_chat(&person, said, deep, job)?;
                    let path = self.resolve_upload(&what).map_err(Stop)?;
                    return self.attach_and_send(&path, &person, said, deep, job);
                }
            }
        }
        // "send <person> ..." in a messaging page: open that chat first,
        // then write into its message box and send. Never guess the person.
        // Turkish says it the other way round: "Mesut'a ... gönder".
        {
            let w = said.words().trim().to_string();
            let low = w.to_lowercase();
            let ask = low.strip_prefix("send ").and_then(|rest| {
                let mut it = rest.splitn(2, ' ');
                match (it.next(), it.next()) {
                    (Some(person), Some(what)) => Some((person.to_string(), what.to_string())),
                    _ => None,
                }
            }).or_else(|| turkish_send(&w));
            if let Some((person, what)) = ask {
                let (person, what) = (person.as_str(), what.as_str());
                {
                    let person = person;
                    let title = self.screen.title.to_lowercase();
                    let messaging = ["whatsapp", "telegram", "messenger"].iter().any(|m| title.contains(m));
                    if messaging && !person.is_empty() {
                        if deep == 0 && !self.stopper.acting(job) {
                            return Ok(false);
                        }
                        let who = lower_tr(person);
                        let hits: Vec<Row> = self.list.rows.iter().filter(|r| {
                            let n = lower_tr(&r.name);
                            n == who || n.starts_with(&format!("{who} "))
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
                        let mut intent = Intent::new(Risk::Send, Source::Router);
                        intent.to = Some(person.to_string());
                        if !self.gate_intent(intent, said) {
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
        if let Some(target) = tab_target(said.words()) {
            if matches!(said, Said::Sound { last: false, .. }) || (deep == 0 && !self.stopper.acting(job)) {
                return Ok(false);
            }
            let fullscreen = wants_fullscreen(said.words());
            let matches = |title: &str| {
                let t = title.to_lowercase();
                // "(33) YouTube - Google Chrome" is the home page, not a video
                let bare = t.trim().trim_start_matches(|c: char| c.is_ascii_digit() || "() ".contains(c)).split(" - google chrome").next().unwrap_or("").trim();
                t.contains(&target) && (!fullscreen || bare != target)
            };
            // The remembered browser for this site gets the keyboard first:
            // tab cycling in the wrong browser never finds the tab.
            {
                let low = recalled.to_lowercase();
                let browser = if low.contains(&format!("{target}.com opens in chromium")) || low.contains("opens in chromium") {
                    Some("Chromium Web Browser")
                } else if low.contains("opens in google chrome") {
                    Some("Google Chrome")
                } else {
                    None
                };
                if let Some(browser) = browser {
                    if !self.screen.app.to_lowercase().contains(&browser.to_lowercase()[..6]) {
                        eprintln!("[tab] focusing remembered browser {browser} for {target} (front was {:?})", self.screen.app);
                        let _ = self.act(Act::Open(browser.into()));
                        std::thread::sleep(Duration::from_millis(700));
                        self.see_screen();
                    }
                }
            }
            let mut found = matches(&self.screen.title);
            // A named tab in the accessibility list is one click, no cycling.
            if !found {
                self.list = make_list_for(&self.screen, said.words());
                let tab = self.list.rows.iter().find(|r| r.role == "tab" && r.name.to_lowercase().contains(&target)).cloned();
                eprintln!("[tab] rows {} tab_row {:?}", self.list.rows.len(), tab.as_ref().map(|r| &r.name));
                if let Some(row) = tab {
                    let _ = self.act(Act::Click(How::Click, Spot::Row(row)));
                    std::thread::sleep(Duration::from_millis(700));
                    self.see_screen();
                    found = matches(&self.screen.title);
                }
            }
            let mut blind = 0;
            for cycle in 0..24 {
                if found || !self.stopper.alive(job) {
                    break;
                }
                // The tab may live in another browser window: after a
                // full round of tabs here, switch windows and look there.
                if cycle > 0 && cycle % 8 == 0 {
                    let _ = self.act(Act::Key("alt+tab".into(), 1));
                    std::thread::sleep(Duration::from_millis(600));
                    self.see_screen();
                    found = matches(&self.screen.title);
                    if found {
                        break;
                    }
                }
                self.step(&Step::Key("nexttab".into(), 1), said, deep, job)?;
                std::thread::sleep(Duration::from_millis(450));
                self.see_screen();
                found = matches(&self.screen.title);
                // Cycling blind for 40 tabs helps nobody: if the title
                // never reads, stop and say so.
                blind = if self.screen.title.trim().is_empty() { blind + 1 } else { 0 };
                if blind >= 4 {
                    break;
                }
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
        // It also must not need the screen reader: when the app in front is
        // unknown (capture/accessibility down after a restart), a browser
        // named in the words, a site named as a site, or the remembered
        // keyboard recipe is enough. Focus the browser first, then keys.
        let named = browser_steps_named(said.words(), &self.list.rows);
        let remembered_recipe = recalled.to_lowercase().contains("ctrl+t") || recalled.to_lowercase().contains("main display");
        let routed = browser_steps(said.words(), &self.screen.app, &self.list.rows)
            .map(|steps| (None, steps))
            .or_else(|| named.clone().map(|(app, steps)| (Some(app), steps)))
            .or_else(|| remembered_recipe.then(|| browser_steps(said.words(), "Google Chrome", &self.list.rows).map(|steps| (Some("Google Chrome".to_string()), steps))).flatten());
        if let Some((focus_first, mut steps)) = routed {
            if matches!(said, Said::Sound { last: false, .. }) || (deep == 0 && !self.stopper.acting(job)) {
                return Ok(false);
            }
            // Automatic memory: a site verified before in a particular
            // browser opens in that browser again, unasked.
            let focus_first = focus_first.as_ref().map(|app| {
                let low = recalled.to_lowercase();
                if low.contains("opens in chromium") {
                    "Chromium Web Browser".to_string()
                } else if low.contains("opens in google chrome") {
                    "Google Chrome".to_string()
                } else if low.contains("opens in firefox") {
                    "Firefox".to_string()
                } else {
                    app.clone()
                }
            });
            if let Some(app) = &focus_first {
                let front = self.screen.app.to_lowercase();
                if !front.contains("chrome") && !front.contains("chromium") && !front.contains("firefox") && !front.contains("brave") && !front.contains("edge") {
                    eprintln!("[route] screen app {:?} title {:?}; focusing {app} first, then keyboard (remembered recipe: {remembered_recipe})", self.screen.app, self.screen.title);
                    self.act(Act::Open(app.clone()))?;
                    std::thread::sleep(Duration::from_millis(600));
                    self.see_screen();
                }
            }
            // A site already open in a tab is switched to, not duplicated,
            // unless a new tab was asked for.
            let site = steps.iter().find_map(|s| if let Step::Type(t) = s { Some(t.clone()) } else { None });
            // An explicit new-tab request always makes a new tab. Switching
            // to an already-open site reuses its tab instead of duplicating.
            let wants_new_tab = steps.iter().any(|s| matches!(s, Step::Key(k, _) if k == "newtab"));
            if let Some(site) = site.as_ref().filter(|_| !wants_new_tab) {
                let root = site_root(&site);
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
            // A blocker stopped after this site was opened (captcha, wall):
            // Continue verifies the current page instead of reopening a tab.
            let skip_nav = site.as_ref().is_some_and(|site| {
                let root = site_root(site);
                self.resume_site.take().is_some_and(|s| s.eq_ignore_ascii_case(site))
                    && !root.is_empty()
                    && self.screen.title.to_lowercase().contains(&root)
            });
            for s in &steps {
                if skip_nav {
                    break;
                }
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
            // Verify by window title, not by picture. One keyboard retry
            // if the title is readable and wrong; honest failure after that.
            if let Some(site) = steps.iter().find_map(|s| if let Step::Type(t) = s { Some(t.clone()) } else { None }) {
                let root = site_root(&site);
                if root.len() > 2 && !steps.iter().any(|s| matches!(s, Step::Next(_))) {
                    let mut verified = false;
                    for attempt in 0..2 {
                        for _ in 0..16 {
                            std::thread::sleep(Duration::from_millis(300));
                            self.see_screen();
                            // Smart dialog handling: analyse what is on the
                            // page, act, then continue the task. Captcha is
                            // reported, never bypassed.
                            self.list = make_list_for(&self.screen, &site);
                            let hay = format!("{} {}", self.screen.title.to_lowercase(), self.list.rows.iter().map(|r| r.name.to_lowercase()).collect::<Vec<_>>().join(" | "));
                            if ["captcha", "i'm not a robot", "verify you are human", "are you a robot"].iter().any(|w| hay.contains(w)) {
                                eprintln!("[dialog] captcha on {site}: reporting, not bypassing");
                                self.resume_site = Some(site.clone());
                                let stop = dialog::stop_label(said.words()).to_string();
                                return Err(self.stop_with_options(
                                    said.words(),
                                    format!("{site} is showing a captcha, which blocks the page. I won't solve or bypass it. Solve it in the browser, then tap Continue (or say \"continue\") and I'll carry on with the same task."),
                                    vec![("Continue".into(), None), (stop, None)],
                                ));
                            }
                            let kind = if ["18 years", "over 18", "i am 18", "age verification", "adults only", "enter your age"].iter().any(|w| hay.contains(w)) {
                                Some("age")
                            } else if hay.contains("cookie") && ["accept", "agree", "got it", "allow"].iter().any(|w| hay.contains(w)) {
                                Some("cookie")
                            } else if ["notifications", "subscribe", "sign up for"].iter().any(|w| hay.contains(w)) && ["no thanks", "not now", "close", "dismiss"].iter().any(|w| hay.contains(w)) {
                                Some("popup")
                            } else {
                                None
                            };
                            if let Some(kind) = kind {
                                let labels: &[&str] = match kind {
                                    "age" => &["i am 18", "over 18", "enter", "yes", "agree", "confirm"],
                                    "cookie" => &["accept all", "accept", "agree", "got it", "allow all", "allow"],
                                    _ => &["no thanks", "not now", "dismiss", "close"],
                                };
                                // Semantic yes/no: score affirmations, never
                                // Terms/Privacy/Help/policy links (clicking
                                // Terms instead of Enter was the bug).
                                let bad = ["terms", "privacy", "help", "policy", "cookies policy", "learn more", "cancel", "no,", "decline"];
                                let row = self.list.rows.iter().filter(|r| r.role.contains("button") || r.role.contains("link")).filter_map(|r| {
                                    let n = r.name.trim().to_lowercase();
                                    if bad.iter().any(|w| n.contains(w)) {
                                        return None;
                                    }
                                    let score = labels.iter().enumerate().filter_map(|(i, l)| {
                                        if n == *l { Some(100 - i as i32) } else if n.starts_with(l) { Some(60 - i as i32) } else if n.contains(l) { Some(30 - i as i32) } else { None }
                                    }).max()?;
                                    Some((score, r.clone()))
                                }).max_by_key(|(score, _)| *score).map(|(_, r)| r);
                                eprintln!("[dialog] {kind} dialog on {site}; action row {:?}", row.as_ref().map(|r| &r.name));
                                match row {
                                    Some(row) => { let _ = self.act(Act::Click(How::Click, Spot::Row(row))); }
                                    None if kind == "age" => { let _ = self.act(Act::Key("enter".into(), 1)); }
                                    None => { let _ = self.act(Act::Key("escape".into(), 1)); }
                                }
                                if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
                                    let learned = format!("{site} shows a {kind} dialog; handle it ({}) and continue the task", labels[0]);
                                    if let Ok(id) = m.remember(MemoryKind::Site, &learned, &[&root, "dialog", kind]) {
                                        self.last_learned = Some(id);
                                        eprintln!("[memory] auto-learned #{id}: {learned}");
                                    }
                                }
                                std::thread::sleep(Duration::from_millis(900));
                                continue;
                            }
                            if self.screen.title.to_lowercase().contains(&root) {
                                verified = true;
                                break;
                            }
                        }
                        eprintln!("[verify] site {site} attempt {attempt} verified {verified} app {:?} title {:?}", self.screen.app, self.screen.title);
                        if verified || attempt == 1 {
                            break;
                        }
                        // General blocker solving: diagnose, safe recovery,
                        // continue. Wrong window in front (e.g. a pinned
                        // WhatsApp window) means keys never reached the tab:
                        // refocus the remembered browser and click its tab
                        // bar on the main display, then retry the keyboard.
                        eprintln!("[blocker] site {site} not verified; front app {:?} title {:?}; recovering by refocusing browser", self.screen.app, self.screen.title);
                        if let Some(app) = &focus_first {
                            let _ = self.act(Act::Open(app.clone()));
                            std::thread::sleep(Duration::from_millis(800));
                        }
                        std::thread::sleep(Duration::from_millis(300));
                        self.act(Act::Key(shortcut("newtab", self.host.platform()), 1))?;
                        std::thread::sleep(Duration::from_millis(500));
                        self.act(Act::Key(shortcut("address", self.host.platform()), 1))?;
                        std::thread::sleep(Duration::from_millis(350));
                        self.act(Act::Type(site.clone(), false))?;
                        self.act(Act::Key("enter".into(), 1))?;
                    }
                    if verified {
                        if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
                            let _ = m.remember(MemoryKind::Procedure, SITE_RECIPE, &["chrome", "display", "site"]);
                            // Automatic, no "remember" needed: which browser
                            // this site lives in, on the main display.
                            // Dedupe in remember() makes repeats a use count.
                            let browser = if self.screen.app.is_empty() { "Google Chrome" } else { self.screen.app.as_str() };
                            let learned = format!("{site} opens in {browser} on the main display (Ctrl+T, Ctrl+L, type the address, Enter)");
                            if let Ok(id) = m.remember(MemoryKind::Site, &learned, &[&root, "browser", "main display"]) {
                                self.last_learned = Some(id);
                                eprintln!("[memory] auto-learned #{id}: {learned}");
                                self.did.push(format!("Learned: {learned} — say 'forget that' to undo"));
                            }
                        }
                        self.did.push(format!("Opened {site} in a new tab on the main display"));
                    } else if !self.screen.title.is_empty() {
                        if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
                            let learned = format!("Blocker opening {site}: front window was {:?}; refocus the browser and click its tab bar before Ctrl+T/Ctrl+L", self.screen.title);
                            if let Ok(id) = m.remember(MemoryKind::Episode, &learned, &[&root, "blocker"]) {
                                eprintln!("[memory] blocker logged #{id}: {learned}");
                            }
                        }
                        return Err(Stop(format!("Blocked opening {site}: the front window is {:?}, so my keys did not reach the browser tab. Options: 1) click the browser window on the main display, then say 'resume'; 2) say 'open {site} in Google Chrome' to use the other browser", self.screen.title)));
                    } else {
                        eprintln!("[verify] title unreadable; keyboard steps sent for {site}");
                    }
                }
            }
            // the page that just loaded may open with an age gate / cookie
            // dialog: clear it now, immediately, no routine-consent asking.
            // If a wall stops us (password, payment, captcha), Continue resumes
            // on this same page instead of opening a duplicate tab.
            self.host.settle(&|| self.stopper.job() == job);
            if let Some(site) = steps.iter().find_map(|s| if let Step::Type(t) = s { Some(t.clone()) } else { None }) {
                self.resume_site = Some(site);
            }
            let cleared = self.clear_blockers(said.words(), job, false);
            self.resume_site = None;
            cleared?;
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
                if self.gate(GateAction::Open(&app.clone()), said).is_none() {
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
                let parsed = parse(&a);
                let unfinished = matches!(said, Said::Sound { last: false, .. });
                let no_action = parsed.is_empty() || parsed.iter().all(|s| matches!(s, Step::Wait | Step::Unknown(_)));
                if no_action {
                    // The model did not choose a computer action. At the top level,
                    // once the person has finished, let the model's tool/conversation
                    // layer answer or use web tools; if it returns control syntax or
                    // nothing, answer in its own words. While still talking or inside
                    // a plan, "wait" keeps its old meaning.
                    if unfinished || deep != 0 || !self.stopper.alive(job) {
                        return Ok(false);
                    }
                    if !self.stopper.acting(job) {
                        return Ok(false);
                    }
                    if let Some(answer) = self.tool_agent(said, job)? {
                        return self.reply_text(answer, said);
                    }
                    return self.chat(said, job);
                }
                if deep == 0 && !unfinished && self.stopper.alive(job) && parsed.len() == 1 {
                    match &parsed[0] {
                        Step::Tell | Step::Look => {
                            if !self.stopper.acting(job) { return Ok(false); }
                            if let Some(answer) = self.tool_agent(said, job)? {
                                return self.reply_text(answer, said);
                            }
                            if matches!(parsed[0], Step::Tell) { return self.step(&Step::Tell, said, deep, job); }
                            return self.see(said, deep, job);
                        }
                        _ => {}
                    }
                }
                parsed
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
        if parts.len() > MAX_PLAN_STEPS {
            return Err(Stop(format!("That has {} steps; I can do at most {MAX_PLAN_STEPS} in one plan", parts.len())));
        }
        let mut start = 0;
        if deep == 0 {
            self.tell.plan(&parts.join(", then "), parts);
            // Resume the checkpoint if this is the same plan, else save it.
            let goal = self.context.task().goal.clone();
            start = self.context.plan_task_at(crate::context::now_secs(), &goal, parts);
            let _ = self.context.save();
            if start > 0 {
                eprintln!("[resume] plan resumes at step {}/{}", start + 1, parts.len());
            }
        }
        for (i, p) in parts.iter().enumerate().skip(start) {
            if !self.part(i, p, deep == 0, deep, job)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Is there a saved plan with steps left?
    fn has_remaining_plan(&self) -> bool {
        let t = self.context.task();
        !t.steps.is_empty() && t.next < t.steps.len()
    }
    /// Run the remaining steps of the saved plan, starting at its checkpoint.
    fn resume_plan(&mut self, job: u64) -> Go {
        let goal = self.context.task().goal.clone();
        let all = self.context.task().steps.clone();
        let start = self.context.task().next.min(all.len());
        if start >= all.len() {
            return Ok(false);
        }
        self.alone = false;
        self.tell.plan(&goal, &all);
        eprintln!("[resume] continuing {}/{} from step {}: {:?}", all.len() - start, all.len(), start + 1, all.get(start));
        for (i, p) in all.iter().enumerate().skip(start) {
            if !self.stopper.alive(job) {
                return Ok(false);
            }
            if !self.part(i, p, true, 0, job)? {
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
                    // a rule knows it whole: an app or a key, or a page in the browser in front ("open youtube",
                    // "افتح يوتيوب"). Risky steps are never taken early; they wait and ask first.
                    let known = !risky(&p) && !ends(&p) && (reflex(&p, &self.list.rows, &self.screen.all_apps).is_some_and(|r| !matches!(r, Reflex::Empty | Reflex::Do(Step::Tell))) || browser_steps(&p, &self.screen.app, &self.list.rows).is_some());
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
                let goal = self.context.task().goal.clone();
                self.context.plan_task_at(crate::context::now_secs(), &goal, &all);
                let _ = self.context.save();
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
    /// A safe step that fails with a transient error (target briefly gone,
    /// screen still loading, blocked) is retried once after settling and
    /// re-reading the screen; the checkpoint advances only on success.
    fn part(&mut self, i: usize, p: &str, top: bool, deep: u32, job: u64) -> Go {
        if i > 0 {
            self.host.settle(&|| self.stopper.job() == job);
        }
        let before = self.did.len();
        self.stopper.beat();
        if top {
            self.tell.step(i, Progress::Now, "");
        }
        let mut ok = if self.stopper.alive(job) { self.one(&Said::Text(p.into()), deep + 1, job) } else { Ok(false) };
        // Transient failure with no side effect yet: recover once instead of
        // abandoning the rest of a long task.
        if top && self.did.len() == before && self.stopper.alive(job) && matches!(&ok, Err(Stop(why)) if retryable_step(p, why)) {
            let why = match &ok { Err(Stop(w)) => w.clone(), _ => String::new() };
            eprintln!("[retry] step {}/{} failed ({why}); settling, re-reading and trying once more: {p}", i + 1, i + 1);
            self.tell.status(Kind::Think, "Trying that step once more");
            self.host.settle(&|| self.stopper.job() == job);
            self.see_screen();
            let _ = self.clear_blockers(p, job, true);
            if self.stopper.alive(job) {
                ok = self.one(&Said::Text(p.into()), deep + 1, job);
            }
        }
        self.stopper.beat();
        self.flush_did();
        if top {
            match &ok {
                Err(Stop(why)) => self.tell.step(i, Progress::Wrong, why),
                Ok(_) if self.stopper.job() != job => self.tell.step(i, Progress::Wrong, "Stopped"), // perhaps half done
                Ok(_) if self.did.len() > before => {
                    let mut seen: Vec<String> = Vec::new();
                    let lines: Vec<&str> = self.did[before..]
                        .iter()
                        .filter(|d| {
                            let key = d.to_lowercase();
                            !key.starts_with("remembered:") || !seen.contains(&key) && { seen.push(key); true }
                        })
                        .map(String::as_str)
                        .collect();
                    self.tell.step(i, Progress::Done, &lines.join(", "))
                }
                Ok(_) => {}
            }
        }
        // Stop works even in the middle of a plan: the checkpoint stays on
        // this step so "continue" picks up exactly here.
        if self.stopper.job() != job {
            if top {
                let _ = self.context.checkpoint_failed_at(crate::context::now_secs(), i, "Stopped");
                let _ = self.context.save();
            }
            return Ok(false);
        }
        let now = crate::context::now_secs();
        match &ok {
            Err(Stop(why)) => {
                if top {
                    let _ = self.context.checkpoint_failed_at(now, i, why);
                    let _ = self.context.save();
                }
                return Err(Stop(why.clone()));
            }
            _ if self.did.len() == before => {
                let why = format!("I don't know how to do this step: {p}");
                if top {
                    self.tell.step(i, Progress::Wrong, &why);
                    let _ = self.context.checkpoint_failed_at(now, i, &why);
                    let _ = self.context.save();
                }
                return Err(Stop(why));
            }
            _ => {}
        }
        let ok = ok?;
        if top {
            let _ = self.context.advance_step_at(now, i);
            let _ = self.context.save(); // crash-safe checkpoint after every step
        }
        Ok(ok && self.did.last().is_none_or(|d| d != LEFT)) // the person said no, or the rest was not understood
    }

    /// Remembered region/language choices, for the region selector.
    fn preferred(&self) -> Vec<String> {
        self.memory.as_ref().map(|m| {
            m.lock().unwrap().list().iter()
                .filter_map(|e| e.text.strip_prefix("Region/language choice: ").map(str::to_string))
                .collect()
        }).unwrap_or_default()
    }
    /// Log blocker -> action -> outcome to long-term memory, per site, so
    /// the same consent is remembered and never re-asked. Best effort.
    fn log_blocker(&mut self, plan: &dialog::Plan, outcome: &str) {
        eprintln!("[dialog] {}", dialog::memory_line(plan, outcome));
        if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
            let _ = m.remember(MemoryKind::Site, &dialog::memory_line(plan, outcome),
                &[plan.site.as_str(), "dialog", plan.kind.tag()]);
        }
    }
    /// Ask with options: native pills when the host has them, else the
    /// existing ask UI (pill/iOS buttons + voice), one option at a time.
    fn choose(&self, question: &str, options: &[String]) -> Option<usize> {
        if let Some(l) = &self.line {
            l.until_over(|| self.stopper.job() == self.now);
        }
        if !self.stopper.alive(self.now) {
            return None;
        }
        if let Some(i) = self.tell.choose(question, options).filter(|i| *i < options.len()) {
            return Some(i);
        }
        options.iter().position(|o| self.tell.confirm(&format!("{question} {o}?")))
    }
    /// Stop with actionable options and a resumable pending task: a tap,
    /// a typed option/number, or a spoken "continue" resumes it.
    fn stop_with_options(&mut self, said: &str, why: String, options: Vec<(String, Option<String>)>) -> Stop {
        let labels: Vec<String> = options.iter().map(|(l, _)| l.clone()).collect();
        let listed = labels.iter().enumerate()
            .map(|(i, l)| format!("{}. {l}", i + 1)).collect::<Vec<_>>().join("  ");
        // Persist the checkpoint too, so even an app restart keeps the
        // exact task and step it was waiting on.
        let _ = self.context.save();
        self.tell.blocked(&why, &labels);
        let opened_site = self.resume_site.take();
        self.blocked = Some(Pending { said: said.to_string(), why: why.clone(), options, opened_site });
        Stop(format!("{why} Options: {listed}. Tap one, or say its name or number, or say \"continue\" and I'll carry on with the same task."))
    }
    /// Resume a blocker-stopped task. Some: it was a resume answer.
    /// None: a new task, the pending one is dropped by the caller.
    fn resume(&mut self, said: &Said, job: u64) -> Result<Option<bool>, Stop> {
        let pending = self.blocked.take().unwrap();
        if pending.opened_site.is_some() {
            self.resume_site = pending.opened_site.clone();
        }
        let words = dialog::norm(said.words());
        let cont = ["continue", "yes", "ok", "okay", "done", "go on", "كمل", "تمام", "ايوه", "devam et", "tamam", "evet"]
            .iter().any(|w| words == dialog::norm(w));
        let picked = pending.options.iter().position(|(label, _)| words == dialog::norm(label))
            .or_else(|| words.parse::<usize>().ok().and_then(|n| n.checked_sub(1)).filter(|i| *i < pending.options.len()));
        if !cont && picked.is_none() {
            self.blocked = Some(pending);
            return Ok(None);
        }
        eprintln!("[dialog] resuming after blocker ({:?}): {:?} (picked {picked:?})", pending.why, pending.said);
        if let Some((label, Some(row_name))) = picked.map(|i| pending.options[i].clone()) {
            self.see_screen();
            let row = self.list.rows.iter().find(|r| r.name == row_name).cloned()
                .or_else(|| self.screen.items.iter().find(|i| i.name == row_name)
                    .map(|i| Row { id: i.id, role: i.role, name: i.name.clone(), value: i.value.clone(), same: 0 }));
            match row {
                Some(row) => {
                    if dialog::dangerous(&label) && !self.ask(&label) {
                        self.did.push(LEFT.into());
                        return Ok(Some(false));
                    }
                    self.act(Act::Click(How::Click, Spot::Row(row)))?;
                    self.host.settle(&|| self.stopper.job() == job);
                }
                None => return Err(Stop(format!("That option (\"{label}\") is no longer on the screen. {}", dialog::diagnose(&self.screen)))),
            }
        }
        let original = pending.said.clone();
        // A multi-step task resumes at its exact checkpoint, never from
        // step one: completed steps are not repeated after a blocker.
        if self.has_remaining_plan() {
            return Ok(Some(self.resume_plan(job)?));
        }
        Ok(Some(self.one(&Said::Text(original), 1, job)?))
    }
    /// Clear whatever dialog stands in front of the task, then let the
    /// task continue. Routine consent (age/cookie/notification/sign-in
    /// dismiss/popup/region/update/error) is automatic, immediately, no
    /// asking. Captcha/credentials are reported, payment/delete/send/
    /// password always confirm, a real choice asks with options — and
    /// every stop is resumable, never a dead end.
    /// `blocked`: the target was not found, so nameless modals and page
    /// reload are allowed too. Returns how many blockers were cleared.
    fn clear_blockers(&mut self, said: &str, job: u64, blocked: bool) -> Result<usize, Stop> {
        if self.options.practice || dialog::wants_dialog(said) {
            return Ok(0);
        }
        let mut cleared = 0;
        let mut last_clicked: Option<String> = None;
        for _ in 0..4 {
            if !self.stopper.alive(job) {
                break;
            }
            self.see_screen();
            // post-click verification: we meant Enter, we landed on Terms.
            // Go back and choose the affirmative button instead.
            if let Some(clicked) = &last_clicked {
                if dialog::is_legal_page(&self.screen) {
                    eprintln!("[dialog] clicked {clicked:?} and landed on a legal page; going back");
                    self.tried_dialog.push(dialog::norm(clicked));
                    self.act(Act::Key(shortcut("back", self.host.platform()), 1))?;
                    self.host.settle(&|| self.stopper.job() == job);
                    std::thread::sleep(Duration::from_millis(400));
                    last_clicked = None;
                    continue;
                }
            }
            let preferred = self.preferred();
            let Some(plan) = dialog::detect(&self.screen, said, blocked, &self.tried_dialog, &preferred) else {
                self.tried_dialog.clear(); // gone: future dialogs start fresh
                break;
            };
            self.tell.status(Kind::Look, &plan.why);
            match &plan.action {
                DialogAction::Report(why) => {
                    self.log_blocker(&plan, "waiting for the person");
                    let stop = dialog::stop_label(said).to_string();
                    return Err(self.stop_with_options(said, why.clone(),
                        vec![("Continue".into(), None), (stop, None)]));
                }
                DialogAction::Ask { question, options } => {
                    let labels: Vec<String> = options.iter().map(|(l, _)| l.clone()).collect();
                    let pending_options: Vec<(String, Option<String>)> =
                        options.iter().map(|(l, r)| (l.clone(), r.as_ref().map(|r| r.name.clone()))).collect();
                    match self.choose(question, &labels).and_then(|i| options.get(i).cloned()) {
                        Some((label, Some(row))) => {
                            if dialog::dangerous(&label) && !self.ask(&label) {
                                self.log_blocker(&plan, "the person said no");
                                self.did.push(LEFT.into());
                                return Ok(cleared);
                            }
                            if plan.kind == dialog::Kind::Region {
                                if let Some(mem) = self.memory.clone() { let mut m = mem.lock().unwrap();
                                    let _ = m.remember(MemoryKind::Preference,
                                        &format!("Region/language choice: {label}"), &["region", "language"]);
                                }
                            }
                            self.tried_dialog.push(dialog::norm(&label));
                            last_clicked = Some(label);
                            self.act(Act::Click(How::Click, Spot::Row(row)))?;
                            self.log_blocker(&plan, "the person chose, continued the task");
                            cleared += 1;
                            self.host.settle(&|| self.stopper.job() == job);
                            std::thread::sleep(Duration::from_millis(350));
                        }
                        _ => {
                            self.log_blocker(&plan, "no answer yet, options left open");
                            return Err(self.stop_with_options(said, question.clone(), pending_options));
                        }
                    }
                }
                DialogAction::Click(row) => {
                    // universal safety: payment/delete/send/password confirm
                    // even inside a dialog we would otherwise clear silently
                    if plan.needs_confirm && !self.ask(&plan.label) {
                        self.log_blocker(&plan, "the person said no");
                        self.did.push(LEFT.into());
                        return Ok(cleared);
                    }
                    self.tried_dialog.push(dialog::norm(&plan.label));
                    last_clicked = Some(plan.label.clone());
                    self.act(Act::Click(How::Click, Spot::Row(row.clone())))?;
                    if let Some(d) = self.did.last_mut() {
                        *d = format!("Cleared {} ({})", plan.kind.name(), plan.label);
                    }
                    self.log_blocker(&plan, "cleared, continued the task");
                    cleared += 1;
                    self.host.settle(&|| self.stopper.job() == job);
                    std::thread::sleep(Duration::from_millis(350));
                }
                DialogAction::Escape => {
                    if self.tried_dialog.contains(&"escape".to_string()) {
                        let stop = dialog::stop_label(said).to_string();
                        return Err(self.stop_with_options(said,
                            format!("A {} is in the way and Escape did not close it. {}", plan.kind.name(), dialog::diagnose(&self.screen)),
                            vec![("Continue".into(), None), (stop, None)]));
                    }
                    self.tried_dialog.push("escape".into());
                    self.act(Act::Key("escape".into(), 1))?;
                    if let Some(d) = self.did.last_mut() {
                        *d = format!("Cleared {} (Escape)", plan.kind.name());
                    }
                    self.log_blocker(&plan, "escaped, continued the task");
                    cleared += 1;
                    self.host.settle(&|| self.stopper.job() == job);
                    std::thread::sleep(Duration::from_millis(300));
                }
                DialogAction::Reload => {
                    self.tried_dialog.push("reload".into());
                    self.act(Act::Key(shortcut("reload", self.host.platform()), 1))?;
                    self.log_blocker(&plan, "reloaded, continued the task");
                    cleared += 1;
                    self.host.settle(&|| self.stopper.job() == job);
                    std::thread::sleep(Duration::from_millis(800));
                }
            }
        }
        // still blocked after every safe answer: diagnose + options, never
        // a bare "can't find"
        self.see_screen();
        if dialog::detect(&self.screen, said, blocked, &self.tried_dialog, &self.preferred()).is_some() {
            let stop = dialog::stop_label(said).to_string();
            return Err(self.stop_with_options(said,
                format!("Something is still in the way: {}. I tried {} safe answer(s) already.", dialog::diagnose(&self.screen), cleared),
                vec![("Continue".into(), None), (stop, None)]));
        }
        self.list = make_list_for(&self.screen, said);
        Ok(cleared)
    }
    fn act(&mut self, a: Act) -> Result<(), String> {
        eprintln!("[act] {}", in_words(&a));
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
    fn ask_risk(&self, verdict: &Verdict) -> bool {
        if let Some(l) = &self.line {
            l.until_over(|| self.stopper.job() == self.now);
        }
        self.stopper.alive(self.now) && self.tell.confirm_risk(verdict)
    }
    fn sure(&mut self, what: &str) -> bool {
        // Two classifiers, both escalating only: our own fast multilingual
        // feature classifier runs on every safe-looking label (microseconds,
        // no model); the local open 2B logits are optional extra care when
        // Options::judge is on. Neither can talk a keyword rule down.
        let own = !risky(what) && !ends(what) && !what.contains(" > ")
            && crate::decide::safety(&crate::decide::OwnClassifier, what, &self.screen.app, &self.stopper) == crate::decide::Safety::Ask;
        // The optional open model (Laya / NanoJev / self-hosted) is an
        // extra safety voice: ask when it sees risk, fall back silently if
        // its server is down so every click does not turn into a prompt.
        let external = self.classifier.as_deref().is_some_and(|d| {
            crate::decide::judge_external_safety(d, what, &self.screen.app, &self.stopper).ok() == Some(crate::decide::Safety::Ask)
        });
        let judged = own || external || (self.options.judge && self.mind.as_ref().and_then(|m| m.decider()).is_some_and(|d| crate::decide::safety(&d, what, &self.screen.app, &self.stopper) == crate::decide::Safety::Ask));
        if !self.options.careful || self.options.practice || (!risky(what) && !judged) || self.ask(what) {
            return true;
        }
        self.did.push(LEFT.into());
        false
    }
    /// The universal gate (guard.rs): executor semantics + target element +
    /// live context first, the planner/router typed intent second, English/
    /// Arabic keywords last. Whatever language was spoken, a committing
    /// action asks with the recipient/target/amount read back from the UI.
    /// Some(risk) = asked and approved (or nothing to ask, risk None inside);
    /// None = the person said no. The outer Option is the refusal.
    fn gate(&mut self, action: GateAction, said: &Said) -> Option<Option<Risk>> {
        // Read the live UI again before a committing key/window/point click,
        // so the read-back is the recipient/amount as they are now (e.g. a
        // composer filled by the previous step). Row actions keep the list
        // their target came from: host element ids are positional, so a
        // re-read could move the target under us.
        if matches!(action, GateAction::Key(_) | GateAction::Window(_) | GateAction::Point) {
            self.see_screen();
        }
        let (app, title, rows) = (self.screen.app.clone(), self.screen.title.clone(), self.list.rows.clone());
        let locale = if self.options.language.is_empty() { "en".to_string() } else { self.options.language.clone() };
        let ctx = GateContext {
            app: &app,
            title: &title,
            edited: self.screen.edited,
            rows: &rows,
            said: said.words(),
            selected_all: self.selected_all,
            planner: self.pending.take(),
            locale: &locale,
        };
        let label = match &action {
            GateAction::Click(r) | GateAction::Set(r) => r.name.clone(),
            GateAction::Menu(n) | GateAction::Open(n) | GateAction::Key(n) | GateAction::Window(n) => n.to_string(),
            _ => String::new(),
        };
        let verdict = guard::assess(action, &ctx);
        match verdict {
            None if !label.is_empty() && !self.sure(&label) => None,
            None => Some(None),
            Some(v) if !self.options.careful || self.options.practice => Some(Some(v.intent.risk)),
            Some(v) if self.ask_risk(&v) => Some(Some(v.intent.risk)),
            Some(_) => {
                self.did.push(LEFT.into());
                None
            }
        }
    }
    /// Gate with an intent routing code already knows (source Router).
    fn gate_intent(&mut self, intent: Intent, said: &Said) -> bool {
        self.pending = Some(intent);
        self.gate(GateAction::Point, said).is_some()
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
                    if self.gate(GateAction::Open(&r.name.clone()), said).is_none() {
                        return Ok(false);
                    }
                    self.act(Act::Open(r.name))?;
                    return Ok(true);
                }
                if r.same > 0 {
                    return self.see(said, deep, job); // several things have this name: look at the picture
                }
                let last = if r.role == "menu" { r.name.rsplit(" > ").next().unwrap_or("") } else { &r.name };
                let approved = if r.role == "menu" { self.gate(GateAction::Menu(&r.name.clone()), said) } else { self.gate(GateAction::Click(&r.clone()), said) };
                let Some(approved) = approved else { return Ok(false) };
                if approved != Some(Risk::CloseUnsaved) && !self.sure_to_end(last, last, said) {
                    return Ok(false);
                }
                self.act(if r.role == "menu" { Act::Menu(r.name) } else { Act::Click(*how, Spot::Row(r)) })?;
            }
            Step::Drag(To::Row(a), To::Row(b)) => {
                let (a, b) = (self.row(*a)?, self.row(*b)?);
                if self.gate(GateAction::Drag { from: &a.clone(), to: &b.clone() }, said).is_none() {
                    return Ok(false);
                }
                self.act(Act::Drag(Spot::Row(a), Spot::Row(b)))?;
            }
            Step::Click(_, To::Point(..)) | Step::Drag(..) | Step::Look => return self.see(said, deep, job),
            Step::Scroll(way, by) => self.act(Act::Scroll(way.clone(), *by))?,
            Step::Type(t) => {
                if self.pending.is_some() && self.gate(GateAction::Type { into: None }, said).is_none() {
                    return Ok(false);
                }
                self.act(Act::Type(t.clone(), false))?;
                // "work out 12 plus 30" wants the result, not only the sum on the display
                let calculator = |s: &str| s.to_lowercase().contains("calculator");
                if is_sum(t) && wants_result(said.words()) && (calculator(&self.screen.app) || self.did.iter().any(|d| d.starts_with("Opened") && calculator(d))) {
                    self.act(Act::Key("enter".into(), 1))?;
                }
            }
            Step::Key(k, n) => {
                // No Ctrl+A unless the person asked for it or a text field
                // is on the screen: leaked, it paints the page blue.
                if k == "selectall" {
                    let said = said.words().to_lowercase();
                    let asked = said.contains("select all") || said.contains("select everything") || said.contains("حدد الكل") || said.contains("delete everything") || said.contains("clear everything") || said.contains("امسح كل");
                    let field = self.list.rows.iter().any(|r| r.role.contains("field") || r.role.contains("entry") || r.role.contains("text"));
                    if !asked && !field {
                        eprintln!("[keys] refusing select-all: no verified text focus");
                        return Ok(true);
                    }
                }
                let k = shortcut(k, self.host.platform());
                let Some(approved) = self.gate(GateAction::Key(&k.clone()), said) else { return Ok(false) };
                if approved != Some(Risk::CloseUnsaved) && !self.sure_to_end(&k, &format!("Press {k}"), said) {
                    return Ok(false);
                }
                self.act(Act::Key(k.clone(), *n))?;
                self.selected_all = k == "cmd+a" || k == "ctrl+a";
            }
            Step::Set(n, v) => {
                let r = self.row(*n)?;
                if self.gate(GateAction::Set(&r.clone()), said).is_none() {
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
                let Some(approved) = self.gate(GateAction::Window(&w.clone()), said) else { return Ok(false) };
                if approved != Some(Risk::CloseUnsaved) && !self.sure_to_end(w, "Close the window", said) {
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
            Step::Risk(intent) => {
                // the planner's self-check: it can only raise the gate, so a
                // declared intent is kept and "risk none" clears nothing
                if intent.is_some() {
                    self.pending = intent.clone();
                }
            }
            Step::Next(words) => {
                if deep > MOST {
                    return Err(Stop("That has too many steps for me".into()));
                }
                self.host.settle(&|| self.stopper.job() == job);
                if !self.stopper.alive(job) {
                    return Ok(false);
                }
                self.clear_blockers(said.words(), job, false)?;
                return self.one(&Said::Text(words.clone()), deep + 1, job);
            }
            Step::Screenshot => {
                let path = self.save_screenshot().map_err(Stop)?;
                self.did.push(format!("Saved screenshot to {path}"));
            }
            Step::Attach(path) => {
                let p = self.resolve_upload(&path).map_err(Stop)?;
                let person = self.screen.title.split(" - ").next().unwrap_or("").trim().to_string();
                let person = if person.to_lowercase().contains("whatsapp") || person.to_lowercase().contains("chromium") { String::new() } else { person };
                return self.attach_and_send(&p, &person, said, deep, job);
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
    /// Look, and if that fails, diagnose before giving up: a modal in
    /// the way is cleared and the original task retried, then the
    /// keyboard for a browser task, a second look once settled, Escape
    /// for a stray menu/popup, a close look at the top strip — and only
    /// then a stop that says what is actually on the screen, with
    /// options. Never a bare "can't find" while a blocker explains it.
    fn see(&mut self, said: &Said, deep: u32, job: u64) -> Go {
        let first = self.see_once(said, deep, job);
        // post-click verification: meant the goal, landed on Terms/Privacy
        if first.is_ok() && self.stopper.alive(job) {
            self.host.settle(&|| self.stopper.job() == job);
            self.see_screen();
            if dialog::is_legal_page(&self.screen) && !dialog::norm(said.words()).contains("terms") {
                eprintln!("[see] landed on a legal page; going back and choosing again");
                self.act(Act::Key(shortcut("back", self.host.platform()), 1))?;
                self.host.settle(&|| self.stopper.job() == job);
                std::thread::sleep(Duration::from_millis(400));
                self.clear_blockers(said.words(), job, true)?;
                return self.see_once(said, deep, job).map_err(|e| self.diagnosed(said, e));
            }
            return first;
        }
        let Err(Stop(w)) = first else { return first };
        if w != "I can't find that on the screen" || !self.stopper.alive(job) {
            return Err(Stop(w));
        }
        // 1. a blocker explains the miss: clear it, retry the same task
        if self.clear_blockers(said.words(), job, true)? > 0 {
            match self.see_once(said, deep, job) {
                Err(Stop(w)) if w == "I can't find that on the screen" => {}
                other => return other,
            }
        }
        // 2. a browser task needs no eyes (named in the words counts too)
        let named = browser_steps_named(said.words(), &self.list.rows);
        if let Some(steps) = browser_steps(said.words(), &self.screen.app, &self.list.rows).or_else(|| named.as_ref().map(|(_, s)| s.clone())).filter(|steps| steps.iter().any(|s| matches!(s, Step::Type(_)))) {
            if let Some((app, _)) = &named {
                let front = self.screen.app.to_lowercase();
                if !front.contains("chrome") && !front.contains("chromium") {
                    let _ = self.act(Act::Open(app.clone()));
                    std::thread::sleep(Duration::from_millis(600));
                    self.see_screen();
                }
            }
            eprintln!("[see] not found by looking; doing it with the keyboard");
            for s in &steps {
                if !self.step(s, said, deep, job)? {
                    break;
                }
                if matches!(s, Step::Key(k, _) if k == "newtab" || k == "address") {
                    std::thread::sleep(Duration::from_millis(350));
                }
            }
            self.host.settle(&|| self.stopper.job() == job);
            self.clear_blockers(said.words(), job, false)?;
            return Ok(true);
        }
        // 3. settled second look, 4. Escape a stray menu/popup, look
        // again — each only when the screen actually changed, so a
        // genuinely absent target costs no extra model calls
        let fingerprint = |b: &Self| format!("{}|{}", b.screen.title,
            b.screen.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join("|"));
        let before = fingerprint(self);
        self.host.settle(&|| self.stopper.job() == job);
        self.see_screen();
        if fingerprint(self) != before {
            match self.see_once(said, deep, job) {
                Err(Stop(w)) if w == "I can't find that on the screen" && self.stopper.alive(job) => {}
                other => return other,
            }
        }
        // Escape only when something modal/menu-like is plausibly open;
        // never as a blind key press on a plain page
        let modalish = self.screen.items.iter().any(|i| i.role == "text" || i.role == "menu item");
        if modalish && !self.tried_dialog.contains(&"escape".to_string()) {
            self.tried_dialog.push("escape".into());
            let before = fingerprint(self);
            if !self.options.practice {
                let _ = self.host.act(&Act::Key("escape".into(), 1));
            }
            self.host.settle(&|| self.stopper.job() == job);
            self.see_screen();
            if fingerprint(self) != before {
                match self.see_once(said, deep, job) {
                    Err(Stop(w)) if w == "I can't find that on the screen" && self.stopper.alive(job) => {}
                    other => return other,
                }
            }
        }
        // 5. tabs and address bars live at the top
        self.see_top(said, deep, job).map_err(|e| self.diagnosed(said, e))
    }
    /// Turn a bare can't-find into a diagnosis with resumable options.
    fn diagnosed(&mut self, said: &Said, e: Stop) -> Stop {
        if e.0 != "I can't find that on the screen" {
            return e;
        }
        self.see_screen();
        let stop = dialog::stop_label(said.words()).to_string();
        self.stop_with_options(said.words(),
            format!("I looked, cleared what was in the way, and still can't find it: {}.", dialog::diagnose(&self.screen)),
            vec![("Continue".into(), None), (stop, None)])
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
        } else if self.gate(GateAction::Point, said).is_none() {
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
        if sw < 10.0 || sh < 10.0 {
            // No size means the screen reader is down; a picture hunt at
            // 0x0 only invents clicks. The caller falls back to keyboard.
            eprintln!("[see] screen size {sw}x{sh} app {:?}: cannot look, keyboard fallback only", self.screen.app);
            return Err(Stop("I can't see the screen right now".into()));
        }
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
        } else if self.gate(GateAction::Point, said).is_none() {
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
        self.did.push(if shape == Shape::Text { format!("Wrote \u{201c}{text}\u{201d} on the screen") } else { format!("Drew {}", match shape { Shape::Arrow => "an arrow", Shape::Circle => "a circle", Shape::Box => "a box", Shape::Underline => "a line", Shape::Star => "a star", Shape::Check => "a check mark", Shape::Triangle => "a triangle", Shape::Diamond => "a diamond", Shape::Heart => "a heart", Shape::Smile => "a smiley face", Shape::Plus => "a plus sign", _ => "a cross" }) });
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
        if let Some(Step::Click(_, To::Row(n))) = parse(&a).iter().find(|s| !matches!(s, Step::Risk(_))) {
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
        Err(Stop(format!("I can't find the {what}: {}", dialog::diagnose(&self.screen))))
    }
    /// The answer for a picture of the whole screen.
    fn look_for(&mut self, a: &Ask) -> Result<(Vec<Step>, Option<Hint>), String> {
        let ((w, h), k) = (self.screen.size, self.screen.scale.max(1.0));
        self.ask_picture(a, None, fit(w * k, h * k, LOOK, 1.0))
    }
    /// Looks again at a close-up around a point. Gives the better point and whether the thing is really there.
    fn closer(&mut self, a: &Ask, x: f64, y: f64, first: Option<Hint>) -> Result<(f64, f64, Sure), String> {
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
    fn ask_picture(&mut self, a: &Ask, part: Option<[f64; 4]>, (w, h): (u32, u32)) -> Result<(Vec<Step>, Option<Hint>), String> {
        let (t, sure) = self.mind()?.picture(self.host.shot(part, w, h)?, a, &self.stopper)?;
        let mut steps = parse(&t);
        steps.retain(|s| match s {
            Step::Risk(intent) => {
                if intent.is_some() {
                    self.pending = intent.clone();
                }
                false
            }
            _ => true,
        });
        Ok((steps, sure))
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
    /// Show a model text answer (and speak it when speech is on).
    fn reply_text(&mut self, text: String, said: &Said) -> Go {
        let text = clean_model_text(&text);
        if text.is_empty() { return Ok(false); }
        self.tell.plan(said.words().trim(), &[]);
        self.tell.answer(&text, true);
        self.before = Some((said.words().into(), text, Instant::now()));
        self.did.push("Answered".into());
        Ok(true)
    }
    /// Answer a question about an image the person pasted.
    fn answer_image(&mut self, image: String, said: &Said, _job: u64) -> Go {
        self.tell.status(Kind::Think, said.words());
        let mind = self.mind()?.clone();
        let q = said.words().trim();
        let question = if q.is_empty() { "Describe and analyze this image." } else { q };
        let messages = vec![
            json!({"role": "system", "content": REPLIER}),
            json!({"role": "user", "content": [
                {"type": "image_url", "image_url": {"url": image}},
                {"type": "text", "text": question}
            ]}),
        ];
        let msg = match mind.chat_json(&messages, None, &self.stopper) {
            Some(Ok(m)) => m,
            Some(Err(e)) => return Err(Stop(e)),
            None => return Ok(false),
        };
        let text = clean_model_text(msg["content"].as_str().unwrap_or(""));
        if text.is_empty() { return Err(Stop("I could not analyze that image".into())); }
        self.tell.plan(if said.words().trim().is_empty() { "Image" } else { said.words().trim() }, &[]);
        if let Some((_, b64)) = image.split_once("base64,") { self.tell.seen(b64); }
        self.tell.answer(&text, true);
        self.before = Some((said.words().into(), text, Instant::now()));
        self.did.push("Answered".into());
        Ok(true)
    }
    /// Runs the model's web/computer tools when it asks for them. Returns None
    /// when the reply is actually screen-action syntax or empty, so the caller
    /// can fall back to the action/vision path.
    fn tool_agent(&mut self, said: &Said, job: u64) -> Result<Option<String>, Stop> {
        let mind = self.mind()?.clone();
        if !mind.supports_tools() { return Ok(None); }
        let tools = tool_definitions();
        let mut msgs = self.tool_messages(said);
        let mut opened: Option<String> = None;
        for _ in 0..5 {
            if !self.stopper.alive(job) { return Ok(None); }
            let msg = match mind.chat_json(&msgs, Some(&tools), &self.stopper) {
                Some(Ok(m)) => m,
                Some(Err(e)) => return Err(Stop(e)),
                None => return Ok(None),
            };
            let calls = msg["tool_calls"].as_array().cloned().unwrap_or_default();
            if calls.is_empty() {
                let content = clean_model_text(msg["content"].as_str().unwrap_or(""));
                if content.is_empty() || looks_like_action_reply(&content) { return Ok(None); }
                return Ok(Some(content));
            }
            msgs.push(json!({"role": "assistant", "content": msg["content"].clone(), "tool_calls": calls}));
            for c in &calls {
                if !self.stopper.alive(job) { return Ok(None); }
                let id = c["id"].as_str().unwrap_or("call").to_string();
                let name = c["function"]["name"].as_str().unwrap_or("");
                let args = c["function"]["arguments"].as_str().and_then(|a| serde_json::from_str::<Value>(a).ok()).unwrap_or(Value::Null);
                let result = self.run_tool(name, &args, said, job);
                if name == "open_url" && !result.starts_with("Could not") { opened = Some(result.clone()); }
                msgs.push(json!({"role": "tool", "tool_call_id": id, "content": result}));
            }
        }
        Ok(opened)
    }
    fn tool_messages(&self, said: &Said) -> Vec<Value> {
        let call = |id: &str, name: &str, args: Value| json!({"role": "assistant", "content": null, "tool_calls": [{"id": id, "type": "function", "function": {"name": name, "arguments": args.to_string()}}]});
        let mut msgs = vec![json!({"role": "system", "content": TOOL_SYSTEM})];
        // Two worked examples show the tool protocol without matching any phrase list.
        msgs.push(json!({"role": "user", "content": "open tic tac toe game"}));
        msgs.push(call("call_1", "search_web", json!({"query": "tic tac toe game online"})));
        msgs.push(json!({"role": "tool", "tool_call_id": "call_1", "content": "1. Tic Tac Toe - https://playtictactoe.org"}));
        msgs.push(call("call_2", "open_url", json!({"url": "https://playtictactoe.org"})));
        msgs.push(json!({"role": "tool", "tool_call_id": "call_2", "content": "Opened https://playtictactoe.org"}));
        msgs.push(json!({"role": "assistant", "content": "Opened Tic Tac Toe for you."}));
        msgs.push(json!({"role": "user", "content": "play chess online"}));
        msgs.push(call("call_3", "search_web", json!({"query": "play chess online"})));
        msgs.push(json!({"role": "tool", "tool_call_id": "call_3", "content": "1. Chess - https://www.chess.com/play/online"}));
        msgs.push(call("call_4", "open_url", json!({"url": "https://www.chess.com/play/online"})));
        msgs.push(json!({"role": "tool", "tool_call_id": "call_4", "content": "Opened https://www.chess.com/play/online"}));
        msgs.push(json!({"role": "assistant", "content": "Opened online chess for you."}));
        if let Some((q, a, at)) = &self.before {
            if at.elapsed() < Duration::from_secs(240) {
                msgs.push(json!({"role": "user", "content": q}));
                msgs.push(json!({"role": "assistant", "content": a}));
            }
        }
        msgs.push(json!({"role": "user", "content": said.words()}));
        msgs
    }
    fn run_tool(&mut self, name: &str, args: &Value, said: &Said, job: u64) -> String {
        match name {
            "search_web" => {
                let query = args["query"].as_str().unwrap_or("").trim().to_string();
                if query.is_empty() { return "No search words were given.".into(); }
                let Some(web) = self.web.clone() else { return "Web search is switched off in Settings.".into(); };
                self.tell.status(Kind::Look, "Searching the web");
                match web.lookup(&query, &self.stopper) {
                    Ok(text) => text,
                    Err(e) => format!("Search failed: {e}"),
                }
            }
            "open_url" => {
                let url = args["url"].as_str().unwrap_or("").trim().to_string();
                if url.is_empty() { return "No web address was given.".into(); }
                self.tell.status(Kind::Look, &format!("Opening {url}"));
                match self.open_in_browser(&url, said, job) {
                    Ok(()) => { self.did.push(format!("Opened {url}")); format!("Opened {url}") }
                    Err(e) => format!("Could not open {url}: {e}"),
                }
            }
            _ => format!("Unknown tool: {name}"),
        }
    }
    /// Opens a web address in the front browser, launching Chrome first if needed.
    fn open_in_browser(&mut self, url: &str, _said: &Said, _job: u64) -> Result<(), String> {
        let url = if url.starts_with("http://") || url.starts_with("https://") { url.trim().to_string() } else { format!("https://{}", url.trim()) };
        let browser = |app: &str, title: &str| {
            let l = format!("{app} {title}").to_lowercase();
            ["chrome", "chromium", "firefox", "brave", "edge", "safari", "opera", "vivaldi"].iter().any(|b| l.contains(b))
        };
        self.see_screen();
        if !browser(&self.screen.app, &self.screen.title) {
            let _ = self.act(Act::Open("Google Chrome".into()));
            for _ in 0..12 { std::thread::sleep(Duration::from_millis(400)); self.see_screen(); if browser(&self.screen.app, &self.screen.title) { break; } }
            if !browser(&self.screen.app, &self.screen.title) {
                let _ = self.act(Act::Open("Chromium Web Browser".into()));
                for _ in 0..12 { std::thread::sleep(Duration::from_millis(400)); self.see_screen(); if browser(&self.screen.app, &self.screen.title) { break; } }
            }
            if !browser(&self.screen.app, &self.screen.title) { return Err("I could not open the browser".into()); }
        }
        let platform = self.host.platform();
        self.act(Act::Key(shortcut("newtab", platform), 1))?;
        std::thread::sleep(Duration::from_millis(500));
        self.act(Act::Key(shortcut("address", platform), 1))?;
        std::thread::sleep(Duration::from_millis(350));
        self.act(Act::Type(url.clone(), false))?;
        std::thread::sleep(Duration::from_millis(300));
        self.act(Act::Key("enter".into(), 1))?;
        std::thread::sleep(Duration::from_millis(2600));
        self.see_screen();
        Ok(())
    }
    /// Pure conversation from the main model: no hardcoded replies, no actions.
    fn chat(&mut self, said: &Said, job: u64) -> Go {
        self.tell.plan(said.words().trim(), &[]);
        self.tell.status(Kind::Think, said.words());
        let mut all = String::new();
        self.mind()?.reply(&said.ask(), &self.stopper, |t| {
            all += t;
            self.tell.answer(all.trim(), false);
            self.stopper.alive(job)
        })?;
        if all.trim().is_empty() {
            return Ok(false);
        }
        self.tell.answer(all.trim(), true);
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

const TOOL_SYSTEM: &str = "You are Swooplet, a helpful assistant with web tools. You can hear the person and see their screen. For anything online, including websites and games, first call search_web, then call open_url. Never reply with action words like click, key, type, look, wait, tell; only answer naturally or call tools. You can always hear the person.";
fn tool_definitions() -> Vec<Value> {
    vec![
        json!({"type": "function", "function": {
            "name": "search_web",
            "description": "Search the web to find information or the official address of a website or online game. Call this first whenever the user asks to open or play a website/game or find something online.",
            "parameters": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"]}
        }}),
        json!({"type": "function", "function": {
            "name": "open_url",
            "description": "Open a web address in Chrome",
            "parameters": {"type": "object", "properties": {"url": {"type": "string"}}, "required": ["url"]}
        }}),
    ]
}
fn clean_model_text(s: &str) -> String {
    let mut t = s.trim();
    for p in ["thinking\n", "thinking\r\n"] {
        if let Some(r) = t.strip_prefix(p) { t = r.trim_start(); }
    }
    t.trim().to_string()
}
/// Did the model answer with computer-action protocol instead of natural text?
fn looks_like_action_reply(text: &str) -> bool {
    let verbs = ["click", "double", "right", "show", "look", "wait", "tell", "type", "key", "scroll", "drag", "set", "window", "next", "write", "screenshot", "attach", "cell"];
    let mut any = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        any = true;
        let first = line.split_whitespace().next().unwrap_or("").to_lowercase();
        if !verbs.contains(&first.as_str()) { return false; }
    }
    any
}

/// "send the screenshot to Mesut on WhatsApp" -> (person, file words). Keeps
/// the person's spelling from the original sentence.
fn send_file_request(w: &str) -> Option<(String, String)> {
    let low = w.to_ascii_lowercase();
    let rest = low.strip_prefix("send ")?;
    let (left, _right) = rest.split_once(" to ")?;
    let left = left.trim().trim_start_matches("the ").trim();
    let looks_file = ["screenshot", "screen shot", "photo", "image", "picture", "file", "it", "this"].iter().any(|k| left == *k || left.contains(k))
        || Path::new(left).is_file();
    if !looks_file { return None; }
    let at = low.find(" to ")? + 4;
    let after = &w[at..];
    let person = after.split_whitespace().next()?.trim_matches(|c: char| !(c.is_alphanumeric() || c == '_' || c == '-' || c == '@'));
    if person.is_empty() { return None; }
    Some((person.to_string(), left.to_string()))
}

/// Does this request ask to pick up the saved task from its checkpoint?
fn continue_request(said: &str) -> bool {
    let t = said.trim().trim_end_matches(['.', '!', '،', '؟']).to_lowercase();
    let words: Vec<&str> = t.split_whitespace().collect();
    if matches!(words.as_slice(), ["continue", "please"] | ["resume", "please"] | ["keep", "going"] | ["carry", "on"] | ["go", "on"] | ["resume", "the", "task"] | ["continue", "the", "task"]) {
        return true;
    }
    matches!(words.as_slice(), ["continue"] | ["resume"] | ["كمل"] | ["تابع"] | ["اكمل"] | ["أكمل"] | ["كمّل"] | ["devam"] | ["devam", "et"] | ["devam et"])
}

/// Is this said text an answer to the waiting blocker (continue, an option
/// name, or its number)? Used to keep the saved plan when resuming a tap or
/// typed choice after a blocker.
fn blocked_answer(pending: &Pending, said: &str) -> bool {
    let words = dialog::norm(said);
    if continue_request(said) {
        return true;
    }
    if let Ok(n) = words.parse::<usize>() {
        if n >= 1 && n <= pending.options.len() {
            return true;
        }
    }
    pending.options.iter().any(|(label, _)| dialog::norm(label) == words)
}

/// Is this failure worth one automatic retry? Never repeat a risky action
/// or an explicit "don't know" - only transient screen/focus/target misses,
/// and only when nothing was done yet.
fn retryable_step(step: &str, why: &str) -> bool {
    if risky(step) || ends(step) {
        return false;
    }
    let w = why.to_lowercase();
    if w.starts_with("i don't know how to do this step") || w.starts_with("that has too many") {
        return false;
    }
    [
        "i lost sight", "that is gone", "i can't find", "could not find", "did not open", "did not change",
        "not open", "still loading", "still opening", "not answering", "timed out", "timeout",
        "not ready", "not there", "blocked", "i can't see", "screen does not answer", "not reachable",
    ].iter().any(|p| w.contains(p))
}

/// Language of a command for the cursor's single action label: script wins,
/// then the person's setting, else English. General, no site/text hardcoding.
fn command_language(text: &str, setting: &str) -> String {
    if text.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c) || ('\u{0750}'..='\u{077f}').contains(&c) || ('\u{08a0}'..='\u{08ff}').contains(&c)) {
        return "ar".into();
    }
    if text.chars().any(|c| "ğüşıöçİĞÜŞÖÇ".contains(c)) || text.to_lowercase().split_whitespace().any(|w| ["ve", "aç", "kapat", "git", "dur", "tamam", "devam", "sekme", "uygulama"].contains(&w)) {
        return "tr".into();
    }
    if !setting.trim().is_empty() {
        return setting.trim().to_lowercase();
    }
    "en".into()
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
        /// dialog items in front of the base screen; clicking one dismisses it
        extra: RefCell<Vec<Item>>,
        /// row names whose click currently fails transiently ("That is gone")
        fail_rows: RefCell<Vec<String>>,
        /// blocker cards shown: (why, options)
        blocked: RefCell<Vec<(String, Vec<String>)>>,
    }
    impl Host for std::rc::Rc<Pretend> {
        fn platform(&self) -> Platform {
            Platform::Mac
        }
        fn screen(&self) -> Option<Screen> {
            let i = |id, role, name: &str, value: &str| Item { id, role, name: name.into(), value: value.into() };
            let mut items = vec![i(1, "button", "Save", ""), i(2, "button", "Delete", ""), i(3, "checkbox", "Dark mode", "off"), i(4, "link", "More", ""), i(5, "link", "More", "")];
            items.extend(self.extra.borrow().iter().cloned());
            Some(Screen {
                app: "Slack".into(),
                items,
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
            if let Act::Click(_, Spot::Row(r)) = a {
                if self.fail_rows.borrow().iter().any(|n| n == &r.name) {
                    return Err("That is gone".into());
                }
            }
            self.did.borrow_mut().push(a.clone());
            if let Act::Click(_, Spot::Row(r)) = a {
                if self.extra.borrow().iter().any(|i| i.name == r.name) {
                    self.extra.borrow_mut().clear(); // the dialog is dismissed
                }
            }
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
        fn remembered(&self, id: u64, text: &str) {
            self.panel.borrow_mut().push(format!("remembered {id} {text}"));
        }
        fn blocked(&self, why: &str, options: &[String]) {
            self.blocked.borrow_mut().push((why.to_string(), options.to_vec()));
        }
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
    /// The universal gate: no German/Turkish/Italian keyword table exists,
    /// yet the planner's typed intent + the target element ask first, with
    /// the recipient read back. Safe actions in those languages do not ask.
    #[test]
    fn gate_asks_in_any_language() {
        // German delete: planner intent, English-labelled target
        let (_, p, _) = go("lösch das bitte", vec!["risk delete\nclick 003"], false);
        assert_eq!((p.did.borrow().len(), p.asked.borrow().clone()), (0, vec!["Delete".to_string()]));
        let (_, p, _) = go("lösch das bitte", vec!["risk delete\nclick 003"], true);
        assert_eq!(p.did.borrow().len(), 1);
        // Turkish send: recipient read back into the confirmation
        let (_, p, _) = go("Mesut'a gönder", vec!["risk send to=Mesut\nkey enter"], false);
        assert_eq!(p.did.borrow().len(), 0);
        assert!(p.asked.borrow()[0].contains("Mesut"), "{:?}", p.asked.borrow());
        // Italian pay with amount
        let (_, p, _) = go("compralo adesso", vec!["risk pay amount=49,99€\nclick 002"], false);
        assert_eq!(p.did.borrow().len(), 0);
        assert!(p.asked.borrow()[0].contains("49,99"), "{:?}", p.asked.borrow());
        // "risk none" never lowers the gate: the Delete label still asks
        let (_, p, _) = go("mach das weg", vec!["risk none\nclick 003"], false);
        assert_eq!((p.did.borrow().len(), p.asked.borrow().len()), (0, 1));
        // safe in German/Italian: save asks nothing
        for said in ["speichere es", "salvalo", "kaydet bunu"] {
            let (_, p, _) = go(said, vec!["click 002"], false);
            assert_eq!((p.did.borrow().len(), p.asked.borrow().len()), (1, 0), "{said}");
        }
    }
    #[test]
    fn a_correction_is_learned_without_being_asked_to_remember() {
        let dir = std::env::temp_dir().join(format!("swooplet-run-memory-correction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let memory = std::sync::Arc::new(std::sync::Mutex::new(Memory::open(&dir).unwrap()));
        let (m, _) = pretend(vec!["wait", "wait"]);
        let p = std::rc::Rc::new(Pretend::default());
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        b.memory = Some(memory.clone());
        // No "remember that": the correction itself is enough, one chip.
        b.run(&Said::Text("no, always open sites on the main display".into()));
        assert_eq!(memory.lock().unwrap().len(), 1);
        assert_eq!(p.panel.borrow().iter().filter(|l| l.starts_with("remembered")).count(), 1, "{:?}", p.panel.borrow());
        // Said again: still one memory in the store, one chip this time.
        b.run(&Said::Text("no, always open sites on the main display".into()));
        assert_eq!(memory.lock().unwrap().len(), 1);
        assert_eq!(p.panel.borrow().iter().filter(|l| l.starts_with("remembered")).count(), 2, "{:?}", p.panel.borrow());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn unfinished_sentence() {
        // While the person is still speaking, the model's wait waits for the rest.
        let said = Said::Sound { wav: "UklG".into(), words: "open the".into(), last: false };
        let (m, _) = pretend(vec!["wait"]);
        let p = std::rc::Rc::new(Pretend::default());
        assert_eq!(Brain::new(p.clone(), p.clone(), Some(Mind::Local(m))).run(&said), Outcome::Wait);
        // When they have finished, "wait" (not an action) becomes a natural reply.
        let (o, p, _) = go("open the", vec!["wait", "What would you like me to open?"], false);
        assert_eq!((o, p.told.borrow().clone()), (Outcome::Done, "What would you like me to open?".to_string()));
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

    fn with_dialog(extra: Vec<Item>, yes: bool) -> (Brain<std::rc::Rc<Pretend>, std::rc::Rc<Pretend>>, std::rc::Rc<Pretend>) {
        let (m, _) = pretend(vec![]);
        let p = std::rc::Rc::new(Pretend { yes, extra: RefCell::new(extra), ..Default::default() });
        (Brain::new(p.clone(), p.clone(), Some(Mind::Local(m))), p)
    }
    fn item(id: u64, role: &'static str, name: &str) -> Item {
        Item { id, role, name: name.into(), value: String::new() }
    }
    fn clicked(p: &std::rc::Rc<Pretend>) -> Vec<String> {
        p.did.borrow().iter().map(|a| match a {
            Act::Click(_, Spot::Row(r)) => r.name.clone(),
            other => format!("{other:?}"),
        }).collect()
    }

    /// The photo state: Enter/Exit age gate with legal links. The command
    /// must click Enter immediately — no model, no asking — then do the task.
    #[test]
    fn age_gate_enter_immediately_then_the_task() {
        let (mut b, p) = with_dialog(vec![
            item(10, "text", "Adults only. Are you over 18? By entering you agree to our Terms of Service."),
            item(11, "link", "Terms of Service"),
            item(12, "button", "Enter"),
            item(13, "button", "Exit"),
        ], false);
        let dir = std::env::temp_dir().join(format!("swooplet-dialog-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        b.memory = Memory::open(&dir).ok().map(|m| std::sync::Arc::new(std::sync::Mutex::new(m)));
        let t = Instant::now();
        let o = b.run(&Said::Text("click save".into()));
        assert_eq!(o, Outcome::Done);
        assert_eq!(clicked(&p), ["Enter", "Save"], "Enter first, never Terms/Exit, then the task");
        assert!(p.asked.borrow().is_empty(), "routine consent is never asked: {:?}", p.asked.borrow());
        assert!(t.elapsed() < Duration::from_secs(2), "command->enter must be immediate: {:?}", t.elapsed());
        let mem = b.memory.as_ref().unwrap().lock().unwrap();
        assert!(mem.list().iter().any(|e| e.text.contains("age gate") && e.text.contains("Enter")),
            "consent remembered per site: {:?}", mem.list().iter().map(|e| &e.text).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cookie_cleared_without_asking() {
        let (mut b, p) = with_dialog(vec![
            item(10, "text", "We use cookies"),
            item(11, "button", "Accept all"),
            item(12, "button", "Reject all"),
        ], false);
        assert_eq!(b.run(&Said::Text("click save".into())), Outcome::Done);
        assert_eq!(clicked(&p), ["Reject all", "Save"]);
        assert!(p.asked.borrow().is_empty());
    }

    /// Captcha: reported with options, nothing clicked; the person solves
    /// it and says "continue" — the same task resumes and finishes.
    #[test]
    fn captcha_reported_then_continue_resumes() {
        let (mut b, p) = with_dialog(vec![
            item(10, "text", "Please complete the captcha"),
            item(11, "checkbox", "I'm not a robot"),
        ], false);
        assert_eq!(b.run(&Said::Text("click save".into())), Outcome::Failed);
        assert!(p.did.borrow().is_empty(), "captcha is never clicked");
        assert!(p.told.borrow().contains("captcha") && p.told.borrow().contains("Options"), "{}", p.told.borrow());
        p.extra.borrow_mut().clear(); // the person solved it
        assert_eq!(b.run(&Said::Text("continue".into())), Outcome::Done);
        assert_eq!(clicked(&p), ["Save"], "resumed the same task");
    }

    /// A real choice asks with options; answering by name (typed/voice)
    /// clicks it and resumes the multi-step task.
    #[test]
    fn region_choice_asks_then_typed_answer_resumes() {
        let (mut b, p) = with_dialog(vec![
            item(10, "text", "Choose your country"),
            item(11, "button", "Egypt"),
            item(12, "button", "Türkiye"),
        ], false);
        assert_eq!(b.run(&Said::Text("click save".into())), Outcome::Failed);
        assert!(p.did.borrow().is_empty());
        assert!(p.told.borrow().contains("Egypt") && p.told.borrow().contains("Türkiye"), "{}", p.told.borrow());
        assert_eq!(b.run(&Said::Text("Egypt".into())), Outcome::Done);
        assert_eq!(clicked(&p), ["Egypt", "Save"]);
    }

    #[test]
    fn payment_is_never_auto_clicked() {
        let (mut b, p) = with_dialog(vec![
            item(10, "text", "Checkout - payment"),
            item(11, "field", "Card number"),
            item(12, "button", "Pay now"),
            item(13, "button", "Cancel"),
        ], false);
        assert_eq!(b.run(&Said::Text("click save".into())), Outcome::Failed);
        assert!(p.did.borrow().is_empty(), "no pay, no save past a payment wall: {:?}", p.did.borrow());
        assert!(p.told.borrow().contains("Pay now"), "{}", p.told.borrow());
    }

    #[test]
    fn points_at_a_thing() {
        let (_, p, _) = go("where is save", vec![], false);
        assert_eq!(p.marks.borrow()[0].label, "Save");
    }

    #[test]
    fn memory_learns_from_failure_and_correction_by_default() {
        let dir = std::env::temp_dir().join(format!("swooplet-run-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (m, _) = pretend(vec!["wait"]);
        let p = std::rc::Rc::new(Pretend::default());
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        b.memory = Some(std::sync::Arc::new(std::sync::Mutex::new(crate::memory::Memory::open(&dir).unwrap())));
        // A failing job is learned from without being told to remember.
        let o = b.run(&Said::Text("open notes, then press the blue bird, then save this".into()));
        assert_eq!(o, Outcome::Failed);
        assert!(b.memory.as_ref().unwrap().lock().unwrap().list().iter().any(|e| e.text.contains("it failed")), "failure lesson stored");
        // A correction is learned as it is said.
        let _ = b.run(&Said::Text("no, WhatsApp is in the blue Chromium window, switch to the existing window".into()));
        let mut mem = b.memory.as_ref().unwrap().lock().unwrap();
        let block = mem.recall("open WhatsApp and message Mesut", crate::memory::DEFAULT_RECALL_CHARS);
        assert!(block.contains("blue Chromium"), "{block}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn the_next_command_remembers_the_one_before() {
        let (m, seen) = pretend(vec!["click 002", "click 002"]);
        let p = std::rc::Rc::new(Pretend::default());
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        assert_eq!(b.run(&Said::Text("press save for Mesut".into())), Outcome::Done);
        assert_eq!(b.run(&Said::Text("press it again".into())), Outcome::Done);
        let seen = seen.lock().unwrap().clone();
        let first = seen[0]["prompt"].as_str().unwrap();
        assert!(!first.contains("Context from earlier"), "first prompt unchanged:\n{first}");
        let second = seen[1]["prompt"].as_str().unwrap();
        assert!(second.contains("Context from earlier"), "{second}");
        assert!(second.contains("Mesut"), "the person from before is still known:\n{second}");
        assert!(second.contains("Clicked Save"), "what was done is still known:\n{second}");
        assert_eq!(b.context.task().status, TaskStatus::Done);
    }
    #[test]
    fn later_steps_see_earlier_steps() {
        let (m, seen) = pretend(vec!["click 002"]);
        let p = std::rc::Rc::new(Pretend::default());
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        assert_eq!(b.run(&Said::Text("open notes, then press the save thing for Mesut".into())), Outcome::Done);
        let seen = seen.lock().unwrap().clone();
        let prompt = seen[0]["prompt"].as_str().unwrap();
        assert!(prompt.contains("Opened Notes"), "step two knows step one happened:\n{prompt}");
    }
    #[test]
    fn long_plan_retries_transient_failure_then_resumes_from_checkpoint_across_restart() {
        let dir = std::env::temp_dir().join(format!("swooplet-longplan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let goal = "open notes, then click save, then press tab";
        let (m, _) = pretend(vec![]);
        let p = std::rc::Rc::new(Pretend { fail_rows: RefCell::new(vec!["Save".into()]), ..Default::default() });
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        b.memory = Some(std::sync::Arc::new(std::sync::Mutex::new(Memory::open(&dir).unwrap())));
        assert_eq!(b.run(&Said::Text(goal.into())), Outcome::Failed);
        // Step 1 succeeded once, step 2 failed transiently (retried once, kept checkpoint there).
        assert_eq!(b.context.task().steps.len(), 3);
        assert_eq!(b.context.task().next, 1, "checkpoint stays on the failed step");
        assert_eq!(p.did.borrow().clone(), vec![Act::Open("Notes".into())], "no half-done click recorded");
        assert!(p.did.borrow().iter().filter(|a| matches!(a, Act::Open(_))).count() == 1);

        // Restart: a brand new Brain loads the context from disk and "continue"
        // resumes at step 2, never repeats step 1, and finishes.
        let (m2, _) = pretend(vec![]);
        p.fail_rows.borrow_mut().clear();
        let mut b2 = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m2)));
        b2.memory = Some(std::sync::Arc::new(std::sync::Mutex::new(Memory::open(&dir).unwrap())));
        assert_eq!(b2.run(&Said::Text("continue".into())), Outcome::Done);
        assert_eq!(p.did.borrow().iter().filter(|a| matches!(a, Act::Open(_))).count(), 1, "step 1 not repeated");
        assert_eq!(p.did.borrow()[1], Act::Click(How::Click, Spot::Row(Row { id: 1, role: "button", name: "Save".into(), value: String::new(), same: 0 })));
        assert_eq!(p.did.borrow()[2], key("tab"));
        assert_eq!(b2.context.task().status, TaskStatus::Done);
        assert_eq!(b2.context.task().next, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocked_plan_explains_and_waits_then_resumes_same_task() {
        let (mut b, p) = with_dialog(vec![
            item(10, "text", "Please complete the captcha"),
            item(11, "checkbox", "I'm not a robot"),
        ], false);
        let o = b.run(&Said::Text("open notes, then click save, then press tab".into()));
        assert_eq!(o, Outcome::Failed);
        assert!(p.did.borrow().is_empty(), "captcha is never clicked");
        let shown = p.blocked.borrow().clone();
        assert_eq!(shown.len(), 1, "blocker card is shown");
        assert!(shown[0].0.to_lowercase().contains("captcha"), "{}", shown[0].0);
        assert!(shown[0].1.iter().any(|o| o == "Continue"), "options: {:?}", shown[0].1);
        assert!(p.told.borrow().contains("captcha") && p.told.borrow().contains("Options"), "{}", p.told.borrow());
        assert_eq!(b.context.task().next, 0);
        p.extra.borrow_mut().clear(); // the person solves the captcha
        assert_eq!(b.run(&Said::Text("Continue".into())), Outcome::Done, "same plan resumes");
        assert_eq!(p.did.borrow().iter().filter(|a| matches!(a, Act::Open(_))).count(), 1);
        assert!(clicked(&p).contains(&"Save".to_string()), "{:?}", clicked(&p));
        assert_eq!(b.context.task().next, 3);
    }

    #[test]
    fn talking_over_it_keeps_the_task() {
        let (m, seen) = pretend(vec!["click 002", "click 002"]);
        let p = std::rc::Rc::new(Pretend::default());
        let mut b = Brain::new(p.clone(), p.clone(), Some(Mind::Local(m)));
        assert_eq!(b.run(&Said::Text("press save for Mesut".into())), Outcome::Done);
        b.barge_in("actually tell Mesut first");
        assert_eq!(b.context.task().status, TaskStatus::Interrupted);
        assert_eq!(b.run(&Said::Text("press it again".into())), Outcome::Done);
        let seen = seen.lock().unwrap().clone();
        let prompt = seen[1]["prompt"].as_str().unwrap();
        assert!(prompt.contains("interrupted"), "{prompt}");
        assert!(prompt.contains("tell Mesut first"), "{prompt}");
    }
}
