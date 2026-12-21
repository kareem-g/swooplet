//! The native part of each system: what is on the screen, and the mouse and keyboard. Drawing is the same everywhere.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as native;
#[cfg(all(debug_assertions, target_os = "macos"))]
pub use mac::film;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as native;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as native;
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod blank;
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
use blank as native;

pub use native::{ask_permission, choose_display, float, glance, permissions, show};
#[cfg(target_os = "linux")]
pub use swooplet_linux::{Seen, seen};
/// Where the person is when they give a command.
#[cfg(not(target_os = "linux"))]
#[derive(Clone, Debug, Default)]
pub struct Seen;
#[cfg(not(target_os = "linux"))]
pub fn seen() -> Seen {
    Seen
}
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use swooplet_brain::run::{Act, Host, Mark, Rect, Spot};
use swooplet_brain::words::{Platform, Screen};
use tauri::{AppHandle, Emitter, Manager};

/// What is on a part of the screen right now, for the glass that Swooplet draws itself.
pub fn glimpse(r: Rect) -> Option<String> {
    #[cfg(target_os = "linux")]
    return swooplet_linux::glimpse(r).map(|p| format!("data:image/jpeg;base64,{p}"));
    #[cfg(not(target_os = "linux"))]
    return Some(r).and(None);
}
/// Live glass picture with our own windows masked out (Linux).
pub fn glimpse_live(r: Rect, masks: &[Rect]) -> Option<String> {
    #[cfg(target_os = "linux")]
    return swooplet_linux::glimpse_live(r, masks).map(|p| format!("data:image/jpeg;base64,{p}"));
    #[cfg(not(target_os = "linux"))]
    return Some((r, masks)).and(None);
}
static SEQ: AtomicU64 = AtomicU64::new(0);
fn next_seq() -> u64 {
    SEQ.fetch_add(1, Ordering::SeqCst) + 1
}
pub struct Computer {
    app: AppHandle,
    native: native::Native,
    /// where the person was when they gave the command that comes next
    pub seen: std::cell::Cell<Option<Seen>>,
    /// language of the running command, so the cursor's one chip speaks it
    lang: std::cell::RefCell<String>,
    /// pointer position just after our last action: if it moves away from
    /// this without us acting, the person took over (OpenSkydive takeover).
    own_cursor: std::cell::Cell<Option<(f64, f64)>>,
    /// when the agent cursor last marked something
    marked: std::cell::Cell<Option<Instant>>,
}
impl Computer {
    pub fn new(app: AppHandle) -> Self {
        Computer { native: native::Native::new(app.clone()), app, seen: Default::default(), lang: Default::default(), own_cursor: Default::default(), marked: Default::default() }
    }
    /// Remembers the app in front, just before the popup opens.
    pub fn note(&self) {
        #[cfg(target_os = "linux")]
        self.native.note();
    }
    /// What is behind a place on the screen, for the glass that Swooplet draws itself.
    pub fn behind(&self, r: Rect) -> Option<String> {
        #[cfg(target_os = "linux")]
        return self.native.behind(r);
        #[cfg(not(target_os = "linux"))]
        return Some(r).and(None);
    }
    /// Pages count in points; X11 and Windows in dots.
    fn dots(&self) -> f64 {
        if cfg!(target_os = "macos") { 1.0 } else { self.app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor()) }
    }
    /// Shows an event of the running command.
    fn mark(&self, mut e: crate::cursor::CursorEvent) {
        let set = self.app.state::<crate::App>().set();
        let lang = self.lang.borrow().clone();
        // Language is supplied by the harness or the person's settings,
        // never guessed from the command's script/words.
        e.lang = if lang.is_empty() { set.language.clone() } else { lang };
        e.background = set.background;
        e.ghost_enabled = set.agent_cursor_ghost;
        crate::cursor_event(&self.app, &e);
        self.marked.set(Some(Instant::now()));
    }
    fn paper(&self) -> Option<tauri::WebviewWindow> {
        let w = self.app.get_webview_window("draw")?;
        let m = self.app.primary_monitor().ok()??;
        let _ = w.set_position(*m.position());
        let _ = w.set_size(*m.size());
        Some(w)
    }
}
impl Host for Computer {
    fn platform(&self) -> Platform {
        self.native.platform()
    }
    fn screen(&self) -> Option<Screen> {
        self.native.screen()
    }
    fn menus(&self) -> Option<Vec<String>> {
        self.native.menus()
    }
    fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32) -> Result<String, String> {
        self.native.shot(part, w, h)
    }
    fn act(&self, a: &Act) -> Result<(), String> {
        // the glass cursor swoops to where this will land, as it lands
        let shown = self.app.state::<crate::App>().set().agent_cursor;
        let k = if shown { self.dots() } else { 1.0 };
        let points = |r: Rect| Rect { x: r.x / k, y: r.y / k, w: r.w / k, h: r.h / k };
        if shown {
            let resolve = |spot: &Spot| -> Option<((f64, f64), Option<Rect>)> {
                let r = points(match spot {
                    Spot::At(x, y) => Rect { x: *x, y: *y, w: 0.0, h: 0.0 },
                    Spot::Row(r) if r.role == "menu" => self.native.menu_rect(&r.name)?,
                    Spot::Row(r) => self.native.rect(r.id)?,
                });
                Some((r.middle(), Some(r)))
            };
            #[allow(unused_mut)]
            if let Some(mut e) = crate::cursor::for_act(a, next_seq(), resolve, |a| self.native.place(a).map(points)) {
                #[cfg(target_os = "macos")]
                if let Some(name) = matches!(a, Act::Open(_)).then(|| self.native.app_name(&e.name)).flatten() {
                    e.name = name; // not its id
                }
                self.mark(e);
            }
        }
        let r = self.native.act(a);
        if shown && r.is_ok() {
            // and a window is marked again where it went
            if let Some(e) = crate::cursor::after_act(a, next_seq(), || self.native.window_rect().map(points)) {
                self.mark(e);
            }
        }
        self.own_cursor.set(Some(self.native.mouse()));
        r
    }
    fn frame_key(&self) -> Option<u64> {
        // Cheap fingerprint of the frame the live capture lane last produced:
        // used to verify closed-loop feedback without another screenshot.
        #[cfg(target_os = "linux")]
        if swooplet_linux::wayland() && swooplet_linux::cast::available() {
            if let Some(jpeg) = swooplet_linux::cast::glance("") {
                let mut h: u64 = 0xcbf29ce484222325;
                for b in jpeg {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                return Some(h);
            }
        }
        None
    }
    fn human_took_over(&self) -> bool {
        let Some((x, y)) = self.own_cursor.get() else { return false };
        let (mx, my) = self.native.mouse();
        (mx - x).hypot(my - y) > 12.0
    }
    fn release_held(&self) {
        #[cfg(target_os = "windows")]
        self.native.release_held();
    }
    fn media(&self, action: &str) -> Result<(), String> {
        self.native.media(action)
    }
    #[cfg(target_os = "linux")]
    fn cell(&self, keys: &str, cell: &str) -> Option<Result<(), String>> {
        self.native.cell(keys, cell)
    }
    fn begin(&self) {
        let beside = self.app.state::<crate::App>().set().background;
        #[cfg(target_os = "linux")]
        self.native.begin(beside, self.seen.take());
        #[cfg(not(target_os = "linux"))]
        self.native.begin(beside);
        // A new task starts with the pointer where the person left it.
        self.own_cursor.set(Some(self.native.mouse()));
    }
    fn end(&self) {
        // The last mark is seen before it goes. A mark that comes meanwhile stays.
        let (app, last, wait) = (self.app.clone(), SEQ.load(Ordering::SeqCst), crate::cursor::stays(self.marked.take().map(|t| t.elapsed())));
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            if SEQ.compare_exchange(last, last + 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                crate::cursor_event(&app, &crate::cursor::CursorEvent::new("hide", last + 1));
            }
        });
        self.native.end();
    }
    fn draw(&self, marks: &[Mark]) {
        // pages count in points, X11 and Windows in dots
        let k = if cfg!(target_os = "macos") { 1.0 } else { self.app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor()) };
        let list: Vec<_> = marks
            .iter()
            .filter_map(|m| {
                let r = match &m.spot {
                    Spot::At(x, y) => Rect { x: *x, y: *y, w: 0.0, h: 0.0 },
                    Spot::Row(r) if r.role == "menu" => self.native.menu_rect(&r.name)?,
                    Spot::Row(r) => self.native.rect(r.id)?,
                };
                Some(json!({"x": r.x / k, "y": r.y / k, "w": r.w / k, "h": r.h / k, "label": m.label, "shape": m.shape.name(), "color": m.color}))
            })
            .collect();
        for m in marks {
            let r = match &m.spot {
                Spot::At(x, y) => Some(Rect { x: *x, y: *y, w: 0.0, h: 0.0 }),
                Spot::Row(r) if r.role == "menu" => self.native.menu_rect(&r.name),
                Spot::Row(r) => self.native.rect(r.id),
            };
            if let Some(r) = r {
                let mut e = crate::cursor::CursorEvent::new(if m.shape.name() == "point" { "guide" } else { "highlight" }, next_seq());
                e.at = Some(((r.x + r.w / 2.0) / k, (r.y + r.h / 2.0) / k));
                e.rect = Some(Rect { x: r.x / k, y: r.y / k, w: r.w / k, h: r.h / k });
                e.name = m.label.clone();
                crate::cursor_event(&self.app, &e);
                self.marked.set(Some(Instant::now()));
            }
        }
        let Some(w) = self.paper() else { return };
        let _ = self.app.emit_to("draw", "draw", &list);
        if marks.is_empty() {
            let _ = w.hide();
        } else {
            show(&w, false);
        }
    }
    fn pen(&self) {
        if let Some(w) = self.paper() {
            let _ = w.set_ignore_cursor_events(false);
            show(&w, true);
            let _ = self.app.emit_to("draw", "pen", true);
        }
    }
    fn mouse(&self) -> (f64, f64) {
        self.native.mouse()
    }
    fn settle(&self, go: &dyn Fn() -> bool) {
        self.native.settle(go)
    }
    fn set_lang(&self, lang: &str) {
        *self.lang.borrow_mut() = lang.to_string();
    }
    fn row_point(&self, id: u64) -> Option<(f64, f64)> {
        let r = self.native.rect(id)?;
        let k = if cfg!(target_os = "macos") { 1.0 } else { self.app.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor()) };
        Some(((r.x + r.w / 2.0) / k, (r.y + r.h / 2.0) / k))
    }
    fn default_handler(&self, scheme: &str) -> Option<String> {
        self.native.default_handler(scheme)
    }
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.native.open_url(url)
    }
    fn refresh_apps(&self) {
        self.native.refresh_apps()
    }
    fn responsive_actions(&self) -> bool {
        true
    }
    #[cfg(target_os = "macos")]
    fn page(&self) -> Option<(String, bool)> {
        self.native.page()
    }
    #[cfg(target_os = "macos")]
    fn reads_pages(&self) -> bool {
        true
    }
    #[cfg(target_os = "macos")]
    fn in_a_field(&self) -> Option<bool> {
        Some(self.native.focused_field())
    }
    #[cfg(target_os = "windows")]
    fn in_a_field(&self) -> Option<bool> {
        Some(self.native.focused_field())
    }
    #[cfg(target_os = "macos")]
    fn full_screen(&self) -> Option<bool> {
        self.native.full_screen()
    }
    #[cfg(target_os = "macos")]
    fn knows_key(&self, keys: &str) -> bool {
        mac::knows_key(keys)
    }
    #[cfg(target_os = "windows")]
    fn knows_key(&self, keys: &str) -> bool {
        windows::knows_key(keys)
    }
    #[cfg(target_os = "macos")]
    fn digits(&self, words: &str) -> Option<String> {
        native::digits(words)
    }
}

/// The displays this computer has, main one first, with labels for Settings and the phone.
/// The id is opaque: a display id on the Mac, where it sits and how big it is on Linux.
pub fn displays(app: &AppHandle) -> Vec<serde_json::Value> {
    #[cfg(target_os = "macos")]
    return native::displays();
    #[cfg(target_os = "linux")]
    {
        // Mutter's primary flag is the truth on GNOME; Tauri/XWayland
        // monitor order put the second display first for this user.
        let list = swooplet_linux::displays_list();
        if !list.is_empty() {
            let main_at = list.iter().find(|d| d.6).map(|d| (d.2, d.3));
            return list.iter().enumerate().map(|(i, d)| {
                let hint = match (d.6, main_at) {
                    (true, _) => String::new(),
                    (false, Some((mx, my))) if (d.2 - mx).abs() >= (d.3 - my).abs() => if d.2 < mx { " · left".into() } else { " · right".into() },
                    (false, Some((_, my))) => if d.3 < my { " · above".into() } else { " · below".into() },
                    _ => String::new(),
                };
                let label = if d.6 { format!("Main display · {}×{}", d.4, d.5) } else { format!("Display {} · {}×{}{}", i + 1, d.4, d.5, hint) };
                serde_json::json!({"id": d.0, "label": label, "w": d.4, "h": d.5, "x": d.2, "y": d.3, "main": d.6})
            }).collect();
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let main = app.primary_monitor().ok().flatten();
        let mut list: Vec<(bool, i32, i32, u32, u32)> = app.available_monitors().unwrap_or_default().iter().map(|m| {
            let (p, z) = (m.position(), m.size());
            (main.as_ref().is_some_and(|a| a.position() == p && a.size() == z), p.x, p.y, z.width, z.height)
        }).collect();
        list.sort_by_key(|d| (!d.0, d.1, d.2));
        label(list)
    }
}
/// Labels for a sorted display list: (main, x, y, w, h) with geometry ids.
#[cfg(not(target_os = "macos"))]
fn label(list: Vec<(bool, i32, i32, u32, u32)>) -> Vec<serde_json::Value> {
    let main_at = list.iter().find(|d| d.0).map(|d| (d.1, d.2));
    list.iter().enumerate().map(|(i, d)| {
        let hint = match (d.0, main_at) {
            (true, _) => String::new(),
            (false, Some((mx, my))) if (d.1 - mx).abs() >= (d.2 - my).abs() => if d.1 < mx { " · left".into() } else { " · right".into() },
            (false, Some((_, my))) => if d.2 < my { " · above".into() } else { " · below".into() },
            _ => String::new(),
        };
        let label = if d.0 { format!("Main display · {}×{}", d.3, d.4) } else { format!("Display {} · {}×{}{}", i + 1, d.3, d.4, hint) };
        serde_json::json!({"id": format!("{},{},{},{}", d.1, d.2, d.3, d.4), "label": label, "w": d.3, "h": d.4, "x": d.1, "y": d.2, "main": d.0})
    }).collect()
}
