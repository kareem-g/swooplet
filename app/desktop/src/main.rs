//! Swooplet: a small glass popup that does what you type or say.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod engine;
mod host;
mod live;
mod mic;
mod phone;
mod settings;
mod sound;

use serde_json::{Value, json};
use settings::Settings;
use sound::Cue;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use swooplet_brain::ears::{Heard, Speech, base64, wav};
use swooplet_brain::flow::{self, Do, Line, Talk};
use swooplet_brain::mind::{Ask, Mind, VENDORS};
use swooplet_brain::net::Stopper;
use swooplet_brain::web::{Page, Web};
use swooplet_brain::run::{Act, Brain, Host, Kind, Options, Outcome, Progress, Rect, Said, Spot, Tell};
use swooplet_brain::words::How;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, RunEvent, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const PILL: (f64, f64) = (480.0, 52.0);
/// the panel above it: its width and the most it can grow
const CARD: (f64, f64) = (560.0, 400.0);
/// Windows and Linux: room around the glass for its shadow, which is drawn by the page.
const EDGE: f64 = if cfg!(target_os = "macos") { 0.0 } else { 18.0 };

enum Job {
    /// what was typed or said, and where the person was at that moment
    Type(String, host::Seen, u64),
    Hear(Speech, host::Seen, u64),
    /// steps of a sentence that is still being said
    Follow(Line, host::Seen, u64),
    /// the model, or the reason why there is none
    Mind(Result<Mind, String>),
    Clear,
    /// the phone is driving directly: a tap, typing, a key, a scroll
    Control(Act),
    /// the popup is about to open: remember the app in front and what is behind the glass, then open
    Open(bool),
    /// for tests: print what Swooplet reads from the app in front
    #[cfg(debug_assertions)]
    See,
    /// for the demo video: film the screen into this file; None ends it
    #[cfg(all(debug_assertions, target_os = "macos"))]
    Film(Option<String>),
}
/// What the part that follows a sentence needs to know.
enum Talking {
    /// speech begins or goes on in this sentence
    Start(u64),
    Words((u64, usize), String),
    Pause(Speech, host::Seen),
    /// the model did not do this yet
    NotDone((u64, usize)),
    /// the microphone was closed
    Off,
}
struct App {
    jobs: Sender<Job>,
    talk: Sender<Talking>,
    /// goes up whenever everything is stopped: jobs from before do not count any more
    round: AtomicU64,
    /// when the person stopped everything
    halted: Mutex<Option<Instant>>,
    /// when the person last made a pause, and how many sounds were asked for
    still: Mutex<Option<Instant>>,
    chimes: AtomicU64,
    mic: Sender<mic::Order>,
    engine: Sender<()>,
    stopper: Stopper,
    /// waits for a yes or no
    asked: Mutex<Option<Sender<bool>>>,
    talking: AtomicBool,
    /// somebody is in the middle of a sentence
    speaking: AtomicBool,
    /// when the talk key went down, and whether the popup was already open
    pressed: Mutex<Option<(Instant, bool)>>,
    settings: Mutex<Settings>,
    file: PathBuf,
    mind: Mutex<Result<Mind, String>>,
    live: live::Live,
    /// the running request has its own panel
    panel: AtomicBool,
    /// web search, when it is switched on
    web: Mutex<Option<Web>>,
    /// where the last answer comes from; only these pages can be opened
    sources: Mutex<Vec<String>>,
    /// what was wrong with the microphone
    trouble: Mutex<String>,
    phones: Arc<phone::Phones>,
}
impl App {
    fn set(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }
    fn answer(&self, yes: bool) -> bool {
        self.asked.lock().unwrap().take().is_some_and(|a| a.send(yes).is_ok())
    }
    /// Stops what is being done and what is waiting.
    fn stop_all(&self) {
        self.round.fetch_add(1, SeqCst);
        self.stopper.stop();
        self.answer(false);
    }
    fn round(&self) -> u64 {
        self.round.load(SeqCst)
    }
    /// Plays a sound that the microphone does not listen to.
    fn cue(&self, c: Cue) {
        // never over the person's own words
        // and not here when the person is somewhere else with their phone
        if self.set().sounds && !self.phones.far.load(SeqCst) && !(self.speaking.load(SeqCst) && matches!(c, Cue::Done | Cue::Listen)) {
            let _ = self.mic.send(mic::Order::Deaf(if c == Cue::Listen { Duration::from_millis(200) } else { c.length() }));
            sound::play(c);
        }
    }
}

/// Plays a sound once the person has really stopped talking. The microphone does not listen to Swooplet's own sounds, so one in a
/// short pause, as in "press enter, then write ...", would cost the next words.
fn chime(app: &AppHandle, c: Cue) {
    let s = app.state::<App>();
    let mine = s.chimes.fetch_add(1, SeqCst) + 1;
    let left = s.still.lock().unwrap().map_or(Duration::ZERO, |t| Duration::from_millis(550).saturating_sub(t.elapsed()));
    if left.is_zero() {
        return s.cue(c);
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(left);
        let s = app.state::<App>();
        // a newer sound takes its place, and when the person went on talking there is one at the end
        if s.chimes.load(SeqCst) == mine && !s.speaking.load(SeqCst) && !s.stopper.busy() {
            s.cue(c);
        }
    });
}
/// For tests: with SWOOPLET_LOG set, everything the popup shows is also printed.
fn log(what: std::fmt::Arguments) {
    if cfg!(debug_assertions) || std::env::var_os("SWOOPLET_LOG").is_some() {
        eprintln!("{}", what.to_string().replace('\n', " / "));
    }
}
fn say(app: &AppHandle, state: &str, text: &str) {
    log(format_args!("{state}: {text}"));
    show_all(app, "pill", "pill", json!({"state": state, "text": text}));
}
/// For the popup here and for the phones.
fn show_all(app: &AppHandle, window: &str, what: &str, p: Value) {
    app.state::<App>().phones.tell(what, &p);
    let _ = app.emit_to(window, what, p);
}
fn window(app: &AppHandle, name: &str) -> Option<WebviewWindow> {
    app.get_webview_window(name)
}
fn is_open(app: &AppHandle) -> bool {
    window(app, "pill").is_some_and(|w| w.is_visible().unwrap_or(false))
}

// ---------- opening and closing ----------

/// The free part of the screen that has the mouse: x, y, width, height in points.
fn room(app: &AppHandle) -> Option<(f64, f64, f64, f64)> {
    let m = app.cursor_position().ok().and_then(|p| app.monitor_from_point(p.x, p.y).ok().flatten()).or_else(|| app.primary_monitor().ok().flatten())?;
    let (k, a) = (m.scale_factor(), m.work_area());
    Some((a.position.x as f64 / k, a.position.y as f64 / k, a.size.width as f64 / k, a.size.height as f64 / k))
}
fn talk_now(app: &AppHandle, on: bool) {
    let s = app.state::<App>();
    let was = s.talking.swap(on, SeqCst);
    if on {
        // the person is here now
        s.phones.far.store(false, SeqCst);
        if s.phones.talking.swap(0, SeqCst) != 0 {
            let _ = s.mic.send(mic::Order::Off);
            s.phones.tell("hush", ());
        }
    }
    if on && !was {
        s.cue(Cue::Listen);
    }
    s.speaking.store(false, SeqCst);
    let _ = s.mic.send(if on { mic::Order::On } else { mic::Order::Off });
    if !on {
        let _ = s.talk.send(Talking::Off);
    }
    say(app, if on { "listen" } else { "idle" }, "");
}
fn open(app: &AppHandle, talk: bool) {
    let Some(w) = window(app, "pill") else { return };
    let s = app.state::<App>();
    if let Some((x, y, wide, high)) = room(app) {
        let _ = w.set_position(LogicalPosition::new(x + (wide - PILL.0) / 2.0 - EDGE, y + high - PILL.1 - 24.0 - EDGE));
    }
    if cfg!(target_os = "linux") && !is_open(app) {
        // the app in front has to be known before the popup takes its place
        let _ = s.jobs.send(Job::Open(talk));
        return;
    }
    show(app, &w, talk);
}
fn show(app: &AppHandle, w: &WebviewWindow, talk: bool) {
    let s = app.state::<App>();
    host::show(w, true);
    if s.mind.lock().unwrap().is_err() {
        let _ = s.engine.send(()); // try again: the person may have changed something
    }
    talk_now(app, talk);
}
fn close(app: &AppHandle) {
    let s = app.state::<App>();
    s.stop_all();
    talk_now(app, false);
    for name in ["pill", "card"] {
        if let Some(w) = window(app, name) {
            let _ = w.hide();
        }
    }
    let _ = app.emit_to("pill", "panel", false);
}
/// Tap the key: open or close. Hold it: talk, and let go when done.
fn key(app: &AppHandle, down: bool) {
    let s = app.state::<App>();
    if down {
        let was_open = is_open(app);
        let mut p = s.pressed.lock().unwrap();
        if p.is_some() {
            return; // the key repeats while it is held
        }
        *p = Some((Instant::now(), was_open));
        drop(p);
        // a tap with "listen when it opens" off still has to record from the start, in case it becomes a hold
        if was_open { talk_now(app, true) } else { open(app, true) }
    } else {
        let Some((t, was_open)) = s.pressed.lock().unwrap().take() else { return };
        if t.elapsed() > Duration::from_millis(400) {
            let _ = s.mic.send(mic::Order::Finish);
            s.talking.store(false, SeqCst);
        } else if was_open {
            close(app);
        } else if !s.set().listen {
            talk_now(app, false);
        }
    }
}
fn displays(app: &AppHandle) -> Vec<Value> {
    host::displays(app)
}
/// The display that is really shown: the chosen one if it is still here, else the main one.
fn chosen_display(app: &AppHandle, want: &str) -> String {
    let list = displays(app);
    if list.iter().any(|d| d["id"] == want) { return want.into(); }
    list.iter().find(|d| d["main"] == true).or_else(|| list.first()).and_then(|d| d["id"].as_str()).unwrap_or_default().into()
}
fn displays_payload(app: &AppHandle) -> Value {
    json!({"list": displays(app), "chosen": chosen_display(app, &app.state::<App>().set().display)})
}
/// The person chose a display (in Settings or on the phone): remember it, stream only it, tell everyone.
fn choose_display(app: &AppHandle, id: &str) {
    let s = app.state::<App>();
    if !id.is_empty() && !displays(app).iter().any(|d| d["id"] == id) {
        return;
    }
    let mut set = s.set();
    if set.display != id {
        set.display = id.into();
        let _ = set.save(&s.file);
        *s.settings.lock().unwrap() = set;
    }
    host::choose_display(id);
    s.phones.tell("displays", displays_payload(app));
    let _ = app.emit_to("settings", "changed", ());
}
fn open_settings(app: &AppHandle) {
    if let Some(w) = window(app, "settings") {
        if w.is_visible().unwrap_or(false) {
            let _ = w.set_focus();
            return;
        }
        // capture what is behind it before it shows, so the glass blurs the real desktop
        glass_behind(app, &w, true);
        return;
    }
    let mut b = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into())).title("Swooplet settings").inner_size(600.0, 700.0).min_inner_size(520.0, 420.0).visible(false);
    #[cfg(target_os = "macos")]
    {
        use tauri::window::{Effect, EffectsBuilder};
        b = b.transparent(true).title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true).effects(EffectsBuilder::new().effect(Effect::UnderWindowBackground).build());
    }
    #[cfg(not(target_os = "macos"))]
    {
        // the page draws its own blurred glass (glass.js), like the pill
        b = b.transparent(true).decorations(false).shadow(false);
    }
    b = b.center();
    if let Ok(w) = b.build() {
        glass_behind(app, &w, true);
    }
}
/// Sends the settings page a picture of what is behind it, then shows it. On the Mac the window
/// material does the blur itself, so it just shows.
fn glass_behind(app: &AppHandle, w: &WebviewWindow, show: bool) {
    if cfg!(target_os = "macos") {
        if show {
            let _ = w.show();
            let _ = w.set_focus();
        }
        return;
    }
    let (app, w) = (app.clone(), w.clone());
    std::thread::spawn(move || {
        if let (Ok(p), Ok(z)) = (w.outer_position(), w.outer_size()) {
            if let Some(b) = host::glimpse(Rect { x: p.x as f64, y: p.y as f64, w: z.width as f64, h: z.height as f64 }) {
                let _ = app.emit_to("settings", "behind", format!("data:image/jpeg;base64,{b}"));
            }
        }
        if show {
            let _ = w.show();
            let _ = w.set_focus();
        }
    });
}
#[tauri::command]
fn settings_hide(app: AppHandle) {
    if let Some(w) = window(&app, "settings") {
        let _ = w.hide();
    }
}

// ---------- what the popup can ask for ----------

/// Tells the page whether it has to draw its own glass.
#[tauri::command]
fn ready() -> bool {
    !cfg!(target_os = "macos")
}
#[tauri::command]
fn submit(app: AppHandle, s: State<App>, text: String) {
    if s.stopper.busy() && flow::stops(&text) {
        return halt(&app);
    }
    let seen = host::seen();
    s.phones.far.store(false, SeqCst);
    talk_now(&app, false);
    say(&app, "think", &text);
    s.stopper.make_way();
    let _ = s.jobs.send(Job::Type(text, seen, s.round()));
}
#[tauri::command]
fn talk(app: AppHandle, on: bool) {
    app.state::<App>().trouble.lock().unwrap().clear();
    talk_now(&app, on);
}
#[tauri::command]
fn stop(app: AppHandle, s: State<App>) {
    s.stop_all();
    rest(app);
}
/// The person said "stop", "never mind", "no wait" or something like it.
fn halt(app: &AppHandle) {
    let s = app.state::<App>();
    *s.halted.lock().unwrap() = Some(Instant::now());
    s.speaking.store(false, SeqCst);
    s.stop_all();
    say(app, "done", "Stopped");
    chime(app, Cue::No);
}
#[tauri::command]
fn reply(s: State<App>, yes: bool) {
    s.answer(yes);
}
#[tauri::command]
fn hide(app: AppHandle) {
    close(&app);
}
/// A result was shown long enough.
#[tauri::command]
fn rest(app: AppHandle) {
    let s = app.state::<App>();
    let on = s.talking.load(SeqCst) || s.phones.talking.load(SeqCst) != 0;
    say(&app, if on { "listen" } else { "idle" }, "");
}
#[tauri::command]
fn card_size(app: AppHandle, height: f64) {
    let (Some(c), Some(p)) = (window(&app, "card"), window(&app, "pill")) else { return };
    let k = p.scale_factor().unwrap_or(1.0);
    let Ok(at) = p.outer_position().map(|p| p.to_logical::<f64>(k)) else { return };
    let height = height.clamp(40.0, CARD.1);
    let x = at.x - (CARD.0 - PILL.0) / 2.0;
    if !c.is_visible().unwrap_or(false) {
        // the glass needs to know what is behind the biggest place it can take
        let r = Rect { x: x * k, y: (at.y - CARD.1 - 10.0) * k, w: (CARD.0 + 2.0 * EDGE) * k, h: (CARD.1 + 2.0 * EDGE) * k };
        if let Some(b) = host::glimpse(r) {
            let _ = app.emit_to("card", "behind", b);
        }
    }
    let _ = c.set_size(LogicalSize::new(CARD.0 + 2.0 * EDGE, height + 2.0 * EDGE));
    let _ = c.set_position(LogicalPosition::new(x, at.y - height - 10.0));
    if !c.is_visible().unwrap_or(false) && is_open(&app) {
        host::show(&c, false);
    }
}
/// The drawing page really painted this many things.
#[tauri::command]
fn drawn(count: usize) {
    log(format_args!("drawn: {count}"));
}
/// The person put the pen away.
#[tauri::command]
fn pen_done(app: AppHandle, drawn: bool) {
    if let Some(w) = window(&app, "draw") {
        let _ = w.set_ignore_cursor_events(true);
        if !drawn {
            let _ = w.hide();
        }
    }
}

// ---------- settings ----------

#[tauri::command]
fn settings_window(app: AppHandle) {
    open_settings(&app);
}
fn folders(app: &AppHandle) -> (PathBuf, PathBuf) {
    (app.path().app_data_dir().unwrap_or_default().join("models"), app.path().resource_dir().unwrap_or_default())
}
#[tauri::command(async)]
fn settings(app: AppHandle, s: State<App>) -> Value {
    let set = s.set();
    let (folder, beside) = folders(&app);
    let (sees, shoots) = host::permissions();
    let names: Vec<String> = engine::look(&folder, &beside, &set).into_iter().map(|p| p.map(|p| p.display().to_string()).unwrap_or_else(|e| e)).collect();
    let status = match &*s.mind.lock().unwrap() {
        Ok(Mind::Local(_)) => "Ready. Runs on this computer".to_string(),
        Ok(Mind::Provider(_)) => format!("Ready. Uses {}", VENDORS.iter().find(|v| v.id == set.vendor).map_or("", |v| v.name)),
        Err(e) => e.clone(),
    };
    json!({
        "vendors": VENDORS.iter().map(|v| json!({"id": v.id, "name": v.name, "url": v.url, "model": v.model, "needs_key": v.needs_key})).collect::<Vec<_>>(),
        "files": {"engine": names[0], "model": names[1], "senses": names[2]},
        "web_key": set.web && !settings::load_key(settings::SEARCH).is_empty(),
        "has_key": set.provider && !settings::load_key(&set.vendor).is_empty(),
        "accessibility": sees, "screen": shoots, "mac": cfg!(target_os = "macos"), "status": status, "settings": set,
        "displays": displays(&app), "chosen": chosen_display(&app, &set.display),
    })
}
#[tauri::command(async)]
fn set_settings(app: AppHandle, s: State<App>, settings: Settings) -> Result<(), String> {
    let old = s.set();
    if settings == old {
        return Ok(());
    }
    if settings.key != old.key {
        let keys = app.global_shortcut();
        keys.register(settings.key.as_str()).map_err(|_| "Another program uses this shortcut, or it is not possible".to_string())?;
        let _ = keys.unregister(old.key.as_str());
    }
    settings.save(&s.file)?;
    let mind = |s: &Settings| (s.provider, s.model.clone(), s.senses.clone(), s.engine.clone(), s.vendor.clone(), s.vendor_model.clone(), s.url.clone());
    let (other, web, phone, display) = (mind(&settings) != mind(&old), settings.web != old.web, settings.phone != old.phone, settings.display.clone());
    *s.settings.lock().unwrap() = settings;
    if web {
        web_search(&s);
    }
    if phone {
        phone_door(&s);
    }
    if display != old.display {
        host::choose_display(&display);
        s.phones.tell("displays", displays_payload(&app));
    }
    if other {
        *s.mind.lock().unwrap() = Err("The model is starting".into());
        let _ = s.engine.send(());
    }
    Ok(())
}
#[tauri::command(async)]
fn save_key(s: State<App>, vendor: String, key: String) -> Result<(), String> {
    settings::save_key(&vendor, &key)?;
    if vendor == settings::SEARCH {
        web_search(&s);
    } else {
        let _ = s.engine.send(());
    }
    Ok(())
}
#[tauri::command(async)]
fn pick(app: AppHandle, what: String) -> Option<String> {
    let mut d = app.dialog().file().set_title(match what.as_str() { "model" => "Choose the model", "senses" => "Choose the file for eyes and ears (mmproj)", _ => "Choose llama-server" });
    if what != "engine" {
        d = d.add_filter("Model", &["gguf"]);
    }
    if let Some(w) = window(&app, "settings") {
        d = d.set_parent(&w);
    }
    d.blocking_pick_file().and_then(|f| f.into_path().ok()).map(|p| p.display().to_string())
}
#[tauri::command(async)]
fn permission(which: String) {
    host::ask_permission(&which);
}
/// Opens a page that the last answer comes from.
#[tauri::command(async)]
fn open_page(s: State<App>, url: String) {
    if url.starts_with("https://") && s.sources.lock().unwrap().contains(&url) {
        #[cfg(target_os = "macos")]
        let mut c = std::process::Command::new("/usr/bin/open");
        #[cfg(target_os = "linux")]
        let mut c = std::process::Command::new("xdg-open");
        #[cfg(target_os = "windows")]
        let mut c = { let mut c = std::process::Command::new("rundll32"); c.arg("url.dll,FileProtocolHandler"); c };
        if let Ok(mut c) = c.arg(url).spawn() {
            let _ = c.wait();
        }
    }
}
/// The key is read from the keychain only here, because that can take a moment.
fn web_search(s: &App) {
    let web = s.set().web.then(|| Web::new(&settings::load_key(settings::SEARCH)));
    *s.web.lock().unwrap() = web;
}
/// Asks the model one easy question. Gives the seconds it took.
#[tauri::command(async)]
fn test(s: State<App>) -> Result<f64, String> {
    let m = s.mind.lock().unwrap().clone();
    m?.test()
}

// ---------- what the brain tells ----------

struct Popup(AppHandle);
impl Popup {
    /// The panel stays for questions and long tasks; after anything else the old one goes away.
    fn panel_ends(&self) {
        if self.0.state::<App>().panel.swap(false, SeqCst) {
            show_all(&self.0, "card", "end", json!(null));
        } else if let Some(c) = window(&self.0, "card") {
            let _ = c.hide();
            let _ = self.0.emit_to("pill", "panel", false);
        }
    }
}
impl Tell for Popup {
    fn status(&self, kind: Kind, text: &str) {
        let speaking = &self.0.state::<App>().speaking;
        if kind == Kind::Sorry {
            speaking.store(false, SeqCst);
        } else if speaking.load(SeqCst) {
            return; // the person is still talking: their words stay on show, the panel shows what is being done
        }
        let text = if text.is_empty() { match kind { Kind::Write => "Writing", _ => "One moment" } } else { text };
        say(&self.0, match kind { Kind::Think => "think", Kind::Look => "look", Kind::Write => "write", Kind::Sorry => "sorry" }, text);
        if kind == Kind::Sorry {
            self.panel_ends();
            chime(&self.0, Cue::Sorry);
        }
    }
    /// The answer comes from the buttons, the keyboard or the voice. No answer means no.
    fn confirm(&self, what: &str) -> bool {
        let s = self.0.state::<App>();
        let (tx, rx) = channel();
        *s.asked.lock().unwrap() = Some(tx);
        // someone with a phone answers there: nothing opens here, and the microphone stays off
        if !s.phones.far.load(SeqCst) {
            if !is_open(&self.0) {
                let app = self.0.clone();
                let _ = self.0.run_on_main_thread(move || open(&app, false));
            }
            let _ = s.mic.send(mic::Order::On);
        }
        let _ = s.mic.send(mic::Order::Forget);
        s.cue(Cue::Ask);
        say(&self.0, "ask", what);
        let yes = rx.recv_timeout(Duration::from_secs(30)).unwrap_or(false);
        s.asked.lock().unwrap().take();
        let _ = s.mic.send(if s.talking.load(SeqCst) || s.phones.talking.load(SeqCst) != 0 { mic::Order::Forget } else { mic::Order::Off });
        s.cue(if yes { Cue::Yes } else { Cue::No });
        yes
    }
    fn answer(&self, text: &str, finished: bool) {
        if finished {
            log(format_args!("answer: {text}"));
        }
        show_all(&self.0, "card", "answer", json!({"text": text, "finished": finished}));
    }
    fn plan(&self, ask: &str, steps: &[String]) {
        self.0.state::<App>().panel.store(true, SeqCst);
        let _ = self.0.emit_to("pill", "panel", true);
        show_all(&self.0, "card", "card", json!({"ask": ask, "steps": steps}));
    }
    fn more(&self, steps: &[String]) {
        show_all(&self.0, "card", "more", json!({"ask": steps.join(", then "), "steps": steps}));
    }
    fn step(&self, at: usize, how: Progress, text: &str) {
        let how = match how { Progress::Now => "now", Progress::Done => "done", Progress::Wrong => "wrong" };
        log(format_args!("step {} {how}: {text}", at + 1));
        show_all(&self.0, "card", "step", json!({"at": at, "state": how, "text": text}));
    }
    fn seen(&self, picture: &str) {
        let _ = self.0.emit_to("card", "seen", format!("data:image/jpeg;base64,{picture}"));
    }
    fn sources(&self, pages: &[Page]) {
        *self.0.state::<App>().sources.lock().unwrap() = pages.iter().map(|p| p.url.clone()).collect();
        show_all(&self.0, "card", "sources", pages.iter().map(|p| json!({"title": p.title, "url": p.url})).collect());
    }
    fn done(&self, did: &[String], seconds: f64) {
        self.panel_ends();
        log(format_args!("done: {} ({seconds:.3} s)", did.join(", ")));
        show_all(&self.0, "pill", "pill", json!({"state": "done", "text": did.join(", "), "seconds": seconds}));
        chime(&self.0, Cue::Done);
    }
}

// ---------- the threads ----------

/// Does one thing at a time. In between, it reads new screens ahead while the popup is open.
fn work(app: AppHandle, jobs: Receiver<Job>) {
    let s = app.state::<App>();
    let mut brain = Brain::new(host::Computer::new(app.clone()), Popup(app.clone()), None);
    brain.stopper = s.stopper.clone();
    if let Ok(dir) = app.path().app_config_dir() {
        let _ = std::fs::create_dir_all(&dir);
        brain.memory = swooplet_brain::memory::Memory::open(&dir).ok();
    }
    web_search(&s);
    let mut done = (0, 0); // the sentence and how much of it was done
    loop {
        let job = jobs.recv_timeout(Duration::from_millis(600));
        let set = s.set();
        brain.options = Options { careful: set.careful, practice: set.practice };
        brain.web = s.web.lock().unwrap().clone();
        match job {
            Ok(Job::Type(_, _, round) | Job::Hear(_, _, round) | Job::Follow(_, _, round)) if round != s.round() => {} // stopped before it began
            Ok(Job::Type(t, seen, _)) => {
                brain.host.seen.set(Some(seen));
                match brain.run(&Said::Text(t)) {
                    Outcome::Wait => Popup(app.clone()).status(Kind::Sorry, "I don't know what to do with that"),
                    Outcome::Stopped => stopped(&app),
                    Outcome::Done | Outcome::Failed => {}
                }
            }
            Ok(Job::Follow(line, seen, _)) => {
                brain.host.seen.set(Some(seen));
                match brain.follow(&line) {
                    Outcome::Stopped => stopped(&app),
                    Outcome::Wait => rest(app.clone()),
                    Outcome::Done | Outcome::Failed => {}
                }
            }
            Ok(Job::Hear(h, seen, _)) => {
                let key = (h.turn, h.from);
                let Some(h) = h.after(done.0, done.1) else { continue };
                let words = s.live.words(&h);
                let said = match &brain.mind {
                    // the sound stays here: a provider only gets the words, and only once the sentence is over
                    Some(Mind::Provider(_)) => match words {
                        Some(w) if h.last && !w.is_empty() => Said::Text(w),
                        None if h.last => {
                            Popup(app.clone()).status(Kind::Sorry, "The part that hears words is missing. Please type it");
                            continue;
                        }
                        _ => {
                            let _ = s.talk.send(Talking::NotDone(key));
                            continue;
                        }
                    },
                    _ => Said::Sound { wav: base64(&wav(&h.sound)), words: words.unwrap_or_default(), last: h.last },
                };
                brain.host.seen.set(Some(seen));
                let o = brain.run(&said);
                if matches!(o, Outcome::Done | Outcome::Failed) {
                    done = (h.turn, h.to());
                    let _ = s.mic.send(mic::Order::Used(done.0, done.1));
                } else {
                    let _ = s.talk.send(Talking::NotDone(key));
                    if o == Outcome::Stopped { stopped(&app) } else { rest(app.clone()) }
                }
            }
            Ok(Job::Mind(m)) => {
                brain.missing = m.as_ref().err().cloned().unwrap_or_default();
                brain.mind = m.ok();
            }
            Ok(Job::Clear) => brain.clear(),
            Ok(Job::Control(a)) => {
                // the person on the phone did this themselves; no model, no asking.
                // begin/end so the popup steps aside and the keys land in the app in front
                brain.host.begin();
                let r = brain.host.act(&a);
                brain.host.end();
                match r {
                    Ok(()) => eprintln!("[phone] control {}", match &a { Act::Click(..) => "tap", Act::Move(_) => "move", Act::Type(..) => "type", Act::Key(..) => "key", Act::Scroll(..) => "scroll", _ => "other" }),
                    Err(e) => eprintln!("[phone] control failed: {e}"),
                }
            }
            #[cfg(all(debug_assertions, target_os = "macos"))]
            Ok(Job::Film(Some(file))) => log(format_args!("film: {}", host::film::start(&file).map_or_else(|e| e, |_| "on".into()))),
            #[cfg(all(debug_assertions, target_os = "macos"))]
            Ok(Job::Film(None)) => {
                host::film::stop();
                log(format_args!("film: off"));
            }
            #[cfg(debug_assertions)]
            Ok(Job::See) => {
                use swooplet_brain::run::Host;
                let Some(s) = brain.host.screen() else { continue };
                let rows: Vec<String> = s.items.iter().map(|i| format!("{} [{}] {}", i.role, i.name, i.value)).collect();
                log(format_args!("see: {} | permissions {:?} | {} things, {} menus | {}", s.app, host::permissions(), rows.len(), s.menus.len(), rows.join(" ; ")));
            }
            Ok(Job::Open(talk)) => {
                let Some(w) = window(&app, "pill") else { continue };
                brain.host.note();
                let behind = room(&app).and_then(|(x, y, wide, high)| {
                    let k = w.scale_factor().unwrap_or(1.0);
                    brain.host.behind(Rect { x: (x + (wide - PILL.0) / 2.0 - EDGE) * k, y: (y + high - PILL.1 - 24.0 - EDGE) * k, w: (PILL.0 + 2.0 * EDGE) * k, h: (PILL.1 + 2.0 * EDGE) * k })
                });
                if let Some(b) = behind {
                    let _ = app.emit_to("pill", "behind", b);
                }
                show(&app, &w, talk);
            }
            Err(RecvTimeoutError::Timeout) => {
                // only the own model reads ahead: a provider would cost money for nothing
                if (is_open(&app) || s.phones.any()) && matches!(brain.mind, Some(Mind::Local(_))) {
                    brain.look();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
/// A task ended early. What the person sees next depends on why.
fn stopped(app: &AppHandle) {
    let s = app.state::<App>();
    Popup(app.clone()).panel_ends();
    let told = s.halted.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(2500));
    if !told && !s.speaking.load(SeqCst) {
        rest(app.clone());
    }
}
/// Follows what is being said, word by word: begins with the first step before the sentence is over, and stops or changes
/// course as soon as the person does.
fn follow(app: AppHandle, news: Receiver<Talking>) {
    let s = app.state::<App>();
    let mut t = Talk::default();
    for n in news {
        let other = |t: &Talk, turn| s.stopper.busy() && !t.own(turn);
        let (what, speech) = match n {
            Talking::Start(turn) => {
                if other(&t, turn) {
                    s.stopper.hold(); // the person talks over what is being done: wait for what they say
                }
                continue;
            }
            Talking::Off => {
                t.finish();
                s.stopper.go_on();
                continue;
            }
            Talking::NotDone(key) => {
                t.not_done(key);
                continue;
            }
            Talking::Words(key, words) => {
                let o = other(&t, key.0);
                let what = t.words(key, &words, o);
                if t.stopping() {
                    s.stopper.hold(); // for as long as they talk
                }
                (what, None)
            }
            Talking::Pause(h, seen) => {
                let (key, o) = ((h.turn, h.from), other(&t, h.turn));
                let what = match s.live.words(&h) {
                    Some(w) => t.pause(key, &w, h.last, o),
                    None => vec![Do::Go, Do::Ask], // the part that hears words is missing
                };
                (what, Some((h, seen)))
            }
        };
        let mut speech = speech;
        for d in what {
            match d {
                Do::Hold => s.stopper.hold(),
                Do::Go => s.stopper.go_on(),
                Do::Stop => {
                    halt(&app);
                    if let Some((h, _)) = &speech {
                        // what comes after "no wait" may have begun already
                        let _ = s.mic.send(mic::Order::Used(h.turn, h.to()));
                    }
                }
                Do::Swap => {
                    log(format_args!("swap"));
                    s.stop_all();
                }
                Do::Start(line) => {
                    log(format_args!("begin: {}", line.all().join(" | ")));
                    s.stopper.make_way();
                    let _ = s.mic.send(mic::Order::Long);
                    let seen = speech.take().map_or_else(host::seen, |x| x.1);
                    let _ = s.jobs.send(Job::Follow(line, seen, s.round()));
                }
                Do::More(steps) => Popup(app.clone()).more(&steps),
                Do::Ask => {
                    let Some((h, seen)) = speech.take() else { continue };
                    s.stopper.make_way();
                    let _ = s.jobs.send(Job::Hear(h, seen, s.round()));
                }
            }
        }
    }
}
fn hear(app: &AppHandle, news: mic::News) {
    let s = app.state::<App>();
    match news {
        mic::News::Level(v) => {
            let _ = app.emit_to("pill", "level", v);
        }
        mic::News::Live(p) => s.live.feed(p),
        mic::News::Trouble(e) => {
            s.talking.store(false, SeqCst);
            // a computer without a microphone says so once, and again only when the person wants to talk
            if std::mem::replace(&mut *s.trouble.lock().unwrap(), e.clone()) == e {
                return say(app, "idle", "");
            }
            say(app, "sorry", &e);
            s.cue(Cue::Sorry);
        }
        mic::News::Heard(Heard::Start(turn)) => {
            s.speaking.store(true, SeqCst);
            s.stopper.more_is_coming();
            if s.asked.lock().unwrap().is_none() {
                let _ = s.talk.send(Talking::Start(turn));
            }
        }
        mic::News::Heard(Heard::Pause(h)) => {
            s.speaking.store(false, SeqCst);
            *s.still.lock().unwrap() = Some(Instant::now());
            if s.asked.lock().unwrap().is_none() {
                let _ = s.talk.send(Talking::Pause(h, host::seen()));
                return;
            }
            // a question is open, so this is a yes or a no
            let (app, mind, live) = (app.clone(), s.mind.lock().unwrap().clone(), s.live.clone());
            std::thread::spawn(move || {
                let (sound, words) = (base64(&wav(&h.sound)), live.words(&h).unwrap_or_default());
                if flow::stops(&words) {
                    app.state::<App>().answer(false);
                } else if let Some(yes) = mind.ok().and_then(|m| m.yes_or_no(&Ask { words: &words, sound: Some(&sound) }, &Stopper::default())) {
                    app.state::<App>().answer(yes);
                }
            });
        }
    }
}
/// Starts the model, keeps an eye on it, and starts it again when the settings change.
fn keep_engine(app: AppHandle, engine: engine::Engine, change: Receiver<()>) {
    let s = app.state::<App>();
    let tell = |m: Result<Mind, String>| {
        log(format_args!("model: {}", m.as_ref().err().map_or("ready", String::as_str)));
        *s.mind.lock().unwrap() = m.clone();
        let _ = s.jobs.send(Job::Mind(m));
        let _ = app.emit_to("settings", "changed", ());
        s.phones.tell("model", about(&s));
    };
    loop {
        while change.try_recv().is_ok() {}
        let set = s.set();
        tell(Err("The model is starting".into()));
        let m = if set.provider {
            engine.stop();
            set.mind()
        } else {
            let (folder, beside) = folders(&app);
            engine::find(&folder, &beside, &set).and_then(|f| engine.start(&f)).map(Mind::Local)
        };
        let mut own = matches!(m, Ok(Mind::Local(_)));
        tell(m);
        loop {
            match change.recv_timeout(Duration::from_secs(3)) {
                Ok(()) => break,
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) if own => {
                    let why = match engine.healthy() {
                        Ok(true) => continue,
                        Ok(false) => "The model stopped. Open Swooplet again to start it".to_string(),
                        Err(e) => e,
                    };
                    own = false;
                    tell(Err(why));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

// ---------- the phone ----------

fn computer_name() -> String {
    let c = if cfg!(target_os = "macos") { std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output() } else { std::process::Command::new("hostname").output() };
    c.ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|n| !n.is_empty()).unwrap_or("Computer".into())
}
/// What a phone has to know about this computer.
fn about(s: &App) -> Value {
    let m = s.mind.lock().unwrap();
    json!({"ready": m.is_ok(), "status": m.as_ref().err().cloned().unwrap_or_default()})
}
/// The secret of the code. `fresh`: a new one, so that every phone has to scan again.
fn secret(fresh: bool) -> Result<phone::Key, String> {
    // for tests, so that they leave the keychain alone
    #[cfg(debug_assertions)]
    if let Some(k) = std::env::var("SWOOPLET_PHONE").ok().and_then(|k| phone::read_key(&k)) {
        return Ok(k);
    }
    if let Some(k) = phone::read_key(&settings::load_key(settings::PHONE)).filter(|_| !fresh) {
        return Ok(k);
    }
    let k = phone::random();
    settings::save_key(settings::PHONE, &phone::write_key(&k)).map(|_| k)
}
/// The code for the phone, as a picture.
#[tauri::command(async)]
fn phone_code(s: State<App>, fresh: bool) -> Result<String, String> {
    if !s.set().phone {
        return Err("Switch it on first".into());
    }
    let k = secret(fresh)?;
    s.phones.door(Some(k));
    let code = qrcode::QrCode::new(phone::link(&k, &computer_name())).map_err(|e| e.to_string())?;
    Ok(code.render::<qrcode::render::svg::Color>().min_dimensions(220, 220).build())
}
fn phone_door(s: &App) {
    let on = s.set().phone;
    s.phones.door(if on { secret(false).map_err(|e| eprintln!("phone: {e}")).ok() } else { None });
    phone::advertise(&computer_name(), on);
}
/// Where a tap on the phone picture lands on this computer. The picture is
/// the chosen display; fractions count from its top left. On Linux clicks
/// count from that display's corner, on the Mac from the main display's.
fn tap_point(app: &AppHandle, x: f64, y: f64) -> (f64, f64) {
    let want = chosen_display(app, &app.state::<App>().set().display);
    let list = displays(app);
    let d = list.iter().find(|d| d["id"] == want).or_else(|| list.first());
    let (dx, dy, w, h) = d.map_or((0.0, 0.0, 1920.0, 1080.0), |d| {
        (d["x"].as_f64().unwrap_or(0.0), d["y"].as_f64().unwrap_or(0.0), d["w"].as_f64().unwrap_or(1920.0), d["h"].as_f64().unwrap_or(1080.0))
    });
    if cfg!(target_os = "linux") {
        (x * w, y * h)
    } else {
        (dx + x * w, dy + y * h)
    }
}
/// A phone wants something.
fn from_phone(app: &AppHandle, id: u64, g: phone::Got) {
    use phone::Got;
    let s = app.state::<App>();
    match g {
        Got::Here => {
            let mut a = about(&s);
            a["name"] = computer_name().into();
            s.phones.tell("hello", a);
            s.phones.tell("displays", displays_payload(app));
        }
        Got::Display(id) => choose_display(app, &id),
        Got::Displays => s.phones.tell("displays", displays_payload(app)),
        Got::Text(t) => {
            log(format_args!("phone: {t}"));
            if s.stopper.busy() && flow::stops(&t) {
                return halt(app);
            }
            s.phones.far.store(true, SeqCst);
            s.speaking.store(false, SeqCst);
            say(app, "think", &t);
            s.stopper.make_way();
            let _ = s.jobs.send(Job::Type(t, host::seen(), s.round()));
        }
        Got::Talk(true, _) => {
            s.phones.far.store(true, SeqCst);
            s.talking.store(false, SeqCst);
            s.speaking.store(false, SeqCst);
            s.phones.talking.store(id, SeqCst);
            let _ = s.mic.send(mic::Order::Away);
            if s.asked.lock().unwrap().is_none() {
                say(app, "listen", "");
            }
        }
        Got::Talk(false, finish) => {
            if s.phones.talking.compare_exchange(id, 0, SeqCst, SeqCst).is_ok() {
                s.speaking.store(false, SeqCst);
                let _ = s.mic.send(if finish { mic::Order::Finish } else { mic::Order::Off });
                if !finish {
                    let _ = s.talk.send(Talking::Off);
                }
            }
        }
        Got::Sound(x) => {
            if s.phones.talking.load(SeqCst) == id {
                let _ = s.mic.send(mic::Order::Sound(x));
            }
        }
        Got::Tap(x, y) => {
            let (px, py) = tap_point(app, x, y);
            let _ = s.jobs.send(Job::Control(Act::Click(How::Click, Spot::At(px, py))));
        }
        Got::Type(t) => {
            let _ = s.jobs.send(Job::Control(Act::Type(t, false)));
        }
        Got::Key(k) => {
            let k = swooplet_brain::words::shortcut(&k.to_lowercase(), if cfg!(target_os = "macos") { swooplet_brain::words::Platform::Mac } else { swooplet_brain::words::Platform::Linux });
            let _ = s.jobs.send(Job::Control(Act::Key(k, 1)));
        }
        Got::Scroll(x, y, lines) => {
            // move to the place first, then scroll there
            let (px, py) = tap_point(app, x, y);
            let _ = s.jobs.send(Job::Control(Act::Move(Spot::At(px, py))));
            let (way, by) = if lines > 0 { ("down", lines as u32) } else { ("up", (-lines) as u32) };
            let _ = s.jobs.send(Job::Control(Act::Scroll(way.into(), by)));
        }
        Got::Stop => {
            s.stop_all();
            rest(app.clone());
        }
        Got::Reply(yes) => drop(s.answer(yes)),
        Got::Gone => from_phone(app, id, Got::Talk(false, false)),
    }
}

fn build(app: &AppHandle) -> tauri::Result<()> {
    for (name, title, page, size) in [("pill", "Swooplet", "pill.html", PILL), ("card", "Swooplet answer", "card.html", (CARD.0, 120.0))] {
        let mut b = WebviewWindowBuilder::new(app, name, WebviewUrl::App(page.into())).title(title).inner_size(size.0 + 2.0 * EDGE, size.1 + 2.0 * EDGE);
        b = b.decorations(false).transparent(true).always_on_top(true).skip_taskbar(true).visible_on_all_workspaces(true).resizable(false).visible(false).focused(false).accept_first_mouse(true).shadow(cfg!(target_os = "macos"));
        #[cfg(target_os = "macos")]
        {
            use tauri::window::{Effect, EffectState, EffectsBuilder};
            // Apple's own Liquid Glass; older systems get the blurred glass of their time
            b = b.effects(EffectsBuilder::new().effects([Effect::LiquidGlassRegular, Effect::HudWindow]).state(EffectState::Active).radius(26.0).build());
        }
        host::float(&b.build()?);
    }
    let d = WebviewWindowBuilder::new(app, "draw", WebviewUrl::App("draw.html".into())).title("Swooplet drawing").decorations(false).transparent(true).always_on_top(true).skip_taskbar(true).visible_on_all_workspaces(true).visible(false).focused(false).shadow(false).build()?;
    #[cfg(target_os = "linux")]
    gtk::prelude::WidgetExt::realize(&d.gtk_window()?); // a window that was never shown can't let clicks through yet
    d.set_ignore_cursor_events(true)?;
    host::float(&d);
    Ok(())
}

fn main() {
    #[cfg(target_os = "linux")]
    unsafe {
        // only X11 windows can choose their place at the bottom of the screen; Wayland desktops run them too
        if std::env::var_os("DISPLAY").is_some() && std::env::var_os("GDK_BACKEND").is_none() {
            std::env::set_var("GDK_BACKEND", "x11");
        }
        // windows stay empty with NVIDIA's own driver otherwise
        if std::path::Path::new("/proc/driver/nvidia").exists() && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }
    let (jobs, jobs_rx) = channel();
    let (mic, mic_rx) = channel();
    let (change, change_rx) = channel();
    let engine = engine::Engine::default();
    let last = engine.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _| {
            // only for tests: `swooplet --do "open notes"`. Never in the finished app, because any program could use it
            #[cfg(debug_assertions)]
            if let Some(t) = _args.iter().position(|a| a == "--do").and_then(|i| _args.get(i + 1)) {
                let s = app.state::<App>();
                let _ = s.jobs.send(Job::Type(t.clone(), host::seen(), s.round()));
                return;
            }
            #[cfg(debug_assertions)]
            if let Some(f) = _args.iter().position(|a| a == "--hear").and_then(|i| _args.get(i + 1)) {
                return mic::play(f, app.state::<App>().mic.clone());
            }
            #[cfg(all(debug_assertions, target_os = "macos"))]
            if let Some(f) = _args.iter().position(|a| a == "--film").and_then(|i| _args.get(i + 1)) {
                return drop(app.state::<App>().jobs.send(Job::Film(Some(f.clone()))));
            }
            #[cfg(debug_assertions)]
            for a in &_args {
                let s = app.state::<App>();
                match a.as_str() {
                    "--see" => return drop(s.jobs.send(Job::See)),
                    "--yes" | "--no" => {
                        s.answer(a == "--yes");
                        return;
                    }
                    "--clear" => return drop(s.jobs.send(Job::Clear)),
                    #[cfg(target_os = "macos")]
                    "--film-end" => return drop(s.jobs.send(Job::Film(None))),
                    "--show" => return if is_open(app) {} else { open(app, false) },
                    "--talk" => return if is_open(app) { talk_now(app, true) } else { open(app, true) },
                    "--quit" => return app.exit(0),
                    _ => {}
                }
            }
            // opened again, for example by a shortcut of the desktop: works like a tap on the key
            if is_open(app) { close(app) } else { open(app, app.state::<App>().set().listen) }
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().with_handler(|app, _, e| key(app, e.state == ShortcutState::Pressed)).build())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![ready, submit, talk, stop, reply, hide, rest, card_size, pen_done, drawn, settings_window, settings_hide, settings, set_settings, save_key, pick, permission, test, open_page, phone_code])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let file = app.path().app_config_dir()?.join("settings.json");
            let set = Settings::load(&file);
            let (folder, beside) = folders(app.handle());
            let pill = app.handle().clone();
            let (talk, talk_rx) = channel();
            let live = live::Live::start(vec![beside.join("voice"), folder.join("voice")], move |key, w, new| {
                let s = pill.state::<App>();
                if s.asked.lock().unwrap().is_some() {
                    return;
                }
                let _ = s.talk.send(Talking::Words(key, w.text.clone()));
                // only while the person is in the middle of it: afterwards the popup shows what is being done
                if new && s.speaking.load(SeqCst) {
                    show_all(&pill, "pill", "pill", json!({"state": "hear", "text": w.text, "guess": w.guess}));
                }
            });
            app.manage(App { live, talk, round: AtomicU64::new(0), halted: Mutex::default(), still: Mutex::default(), chimes: AtomicU64::new(0), web: Mutex::default(), sources: Mutex::default(), trouble: Mutex::default(), phones: Arc::default(), panel: AtomicBool::new(false), jobs, mic: mic.clone(), engine: change, stopper: Stopper::default(), asked: Mutex::default(), talking: AtomicBool::new(false), speaking: AtomicBool::new(false), pressed: Mutex::default(), settings: Mutex::new(set.clone()), file, mind: Mutex::new(Err("The model is starting".into())) });
            let h = app.handle().clone();
            build(&h)?;
            let item = |id: &str, name: &str, keys: Option<&str>| MenuItem::with_id(app, id, name, true, keys);
            let line = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(app, &[&item("open", "Open Swooplet", None)?, &item("clear", "Clear drawings", None)?, &line, &item("settings", "Settings\u{2026}", Some("CmdOrCtrl+,"))?, &line, &item("quit", "Quit", None)?])?;
            let mut tray = tauri::tray::TrayIconBuilder::new().menu(&menu).tooltip("Swooplet").on_menu_event(|app, e| match e.id.as_ref() {
                "open" => open(app, app.state::<App>().set().listen),
                "clear" => drop(app.state::<App>().jobs.send(Job::Clear)),
                "settings" => open_settings(app),
                "quit" => app.exit(0),
                _ => {}
            });
            if let Some(i) = app.default_window_icon() {
                tray = tray.icon(i.clone());
            }
            tray.build(app)?;
            let taken = app.global_shortcut().register(set.key.as_str()).is_err();
            let (a, b, c, d) = (h.clone(), h.clone(), h.clone(), h.clone());
            std::thread::spawn(move || work(a, jobs_rx));
            let p = h.clone();
            std::thread::spawn(move || {
                let s = p.state::<App>();
                phone_door(&s);
                let to = p.clone();
                let look = to.clone();
                phone::serve(s.phones.clone(), phone::PORT, move |id, g| from_phone(&to, id, g), move || host::glance(&look.state::<App>().set().display), |_| log(format_args!("phone: waiting")));
            });
            std::thread::spawn(move || follow(d, talk_rx));
            std::thread::spawn(move || mic::run(mic, mic_rx, |n| hear(&b, n)));
            std::thread::spawn(move || keep_engine(c, engine, change_rx));
            #[cfg(target_os = "linux")]
            if swooplet_linux::wayland() {
                // on Wayland only the desktop itself may listen for keys
                let (d, keys) = (h.clone(), set.key.clone());
                std::thread::spawn(move || swooplet_linux::portal::shortcut(&keys, |down| key(&d, down)).map_err(|e| eprintln!("shortcut: {e}")));
            }
            if host::permissions() != (true, true) {
                open_settings(&h); // the first start: show what Swooplet needs
            }
            if taken || cfg!(debug_assertions) && std::env::var_os("SWOOPLET_OPEN").is_some() {
                open(&h, false); // another program uses the key: show that Swooplet is here
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Swooplet could not start")
        .run(move |_, e| {
            if let RunEvent::Exit = e {
                last.stop();
                #[cfg(target_os = "linux")]
                swooplet_linux::x::tidy_up(); // Swooplet's own mouse pointer goes too
            }
        });
}
