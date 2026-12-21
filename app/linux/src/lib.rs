//! Sees and controls a Linux desktop. X11 needs no permission; on Wayland the desktop asks the person once.
pub mod apps;
pub mod cast;
pub mod ax;
pub mod keys;
pub mod media;
pub mod picture;
pub mod portal;
pub mod x;
/// Tells the tests what happens with the keyboard (SWOOPLET_NOTES=1). Never what is typed.
#[macro_export]
macro_rules! note {
    ($($a:tt)*) => { if $crate::notes() { eprintln!("keyboard {}: {}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_millis() % 1_000_000), format!($($a)*)); } };
}
pub fn notes() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("SWOOPLET_NOTES").is_some())
}

use ax::{Ax, Node};
use picture::Picture;
use portal::Portal;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};
use swooplet_brain::apps::AppEntry;
use swooplet_brain::ears::base64;
use swooplet_brain::menus::Walk;
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::words::{How, Item, Row, Screen, menu_name};
use x::X;
pub use x::{Seen, seen};

/// The select-all chord, however it was spelled on its way here. This
/// is the one chord that must never reach a page body.
fn is_select_all(k: &str) -> bool {
    matches!(k.trim().to_lowercase().replace(' ', "").as_str(), "ctrl+a" | "cmd+a" | "control+a" | "command+a" | "selectall")
}

/// A picture (JPEG in base64) of a part of the screen, for the glass behind a window.
/// X11 reads it straight; on Wayland the glass stays plain until support ships.
pub fn glimpse(r: Rect) -> Option<String> {
    if wayland() {
        // parked with Wayland capture (WAYLAND_SOON): plain glass until then
        return None;
    }
    let x = X::new().ok()?;
    let a = x.area();
    let (top, left) = (r.y.max(a.y), r.x.max(a.x));
    let part = Rect { x: left, y: top, w: (r.x + r.w).min(a.x + a.w) - left, h: (r.y + r.h).min(a.y + a.h) - top };
    Some(base64(&x.picture(&part).ok()?.jpeg().ok()?))
}
/// Fill one masked rectangle with a smooth, horizontally-blurred blend of
/// the rows just above and below it. A single smeared row made vertical
/// streaks (real "lines" through the glass); blending top and bottom after
/// a wide horizontal box blur gives a soft, continuous field that reads as
/// the blurred content behind the glass without ever feeding Swooplet's own
/// window back into itself.
fn smooth_cover(rgb: &mut [u8], w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize, original: &[u8]) {
    if w == 0 || h == 0 || x0 >= x1 || y0 >= y1 || x1 > w || y1 > h {
        return;
    }
    let blur_row = |row_y: usize| -> Vec<u8> {
        let span = x1 - x0;
        // Three horizontal box passes with a wide radius: kills 1-2px
        // stripes/seams while keeping the broad colour of what is behind.
        let radius = (span / 4).clamp(8, 64);
        let mut out = vec![0u8; span * 3];
        for c in 0..3 {
            let mut vals: Vec<f64> = (0..span)
                .map(|i| original[(row_y * w + x0 + i.min(w - 1)) * 3 + c] as f64)
                .collect();
            for _ in 0..3 {
                let next: Vec<f64> = (0..span)
                    .map(|i| {
                        let (mut sum, mut n) = (0.0, 0.0);
                        let a = i as i64 - radius as i64;
                        let b = i as i64 + radius as i64;
                        for k in a..=b {
                            let x = k.clamp(0, span as i64 - 1) as usize;
                            sum += vals[x];
                            n += 1.0;
                        }
                        sum / n
                    })
                    .collect();
                vals = next;
            }
            for (i, v) in vals.into_iter().enumerate() {
                out[i * 3 + c] = v.round().clamp(0.0, 255.0) as u8;
            }
        }
        out
    };
    let top_y = if y0 > 0 { y0 - 1 } else { y1.min(h - 1) };
    let bot_y = if y1 < h { y1 } else { y1.saturating_sub(1).min(h - 1) };
    let top = blur_row(top_y);
    let bottom = blur_row(bot_y);
    let span = x1 - x0;
    let rows = (y1 - y0) as f32 + 1.0;
    for y in y0..y1 {
        let t = (y - y0 + 1) as f32 / rows;
        let dst = y * w * 3 + x0 * 3;
        for i in 0..span {
            for c in 0..3 {
                let a = top[i * 3 + c] as f32;
                let b = bottom[i * 3 + c] as f32;
                rgb[dst + i * 3 + c] = (a + (b - a) * t).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Live glass picture: the newest streamed frame, with our own windows
/// masked out smoothly so the glass never feeds back into itself and never
/// shows hard seams/lines. Rects are global screen coordinates.
pub fn glimpse_live(r: Rect, masks: &[Rect]) -> Option<String> {
    // parked with Wayland capture (WAYLAND_SOON): the stream waits, the glass stays plain
    if WAYLAND_PARKED && wayland() {
        return None;
    }
    if !wayland() || !cast::available() {
        return None;
    }
    let mut p = cast::picture("")?;
    let (vx, vy, vw, vh) = cast::view()?;
    if p.w == 0 || p.h == 0 || vw <= 0 || vh <= 0 {
        return None;
    }
    // The streamed frame may be scaled differently from logical coordinates.
    let fx = p.w as f64 / vw as f64;
    let fy = p.h as f64 / vh as f64;
    let original = p.rgb.clone();
    for m in masks {
        let x0 = (((m.x - vx as f64) * fx).floor().max(0.0) as usize).min(p.w);
        let y0 = (((m.y - vy as f64) * fy).floor().max(0.0) as usize).min(p.h);
        let x1 = ((((m.x + m.w) - vx as f64) * fx).ceil().max(0.0) as usize).min(p.w);
        let y1 = ((((m.y + m.h) - vy as f64) * fy).ceil().max(0.0) as usize).min(p.h);
        smooth_cover(&mut p.rgb, p.w, p.h, x0, y0, x1, y1, &original);
    }
    let cx = (((r.x - vx as f64) * fx).floor().max(0.0) as usize).min(p.w.saturating_sub(1));
    let cy = (((r.y - vy as f64) * fy).floor().max(0.0) as usize).min(p.h.saturating_sub(1));
    let cw = ((r.w * fx).round().max(1.0) as usize).min(p.w.saturating_sub(cx));
    let ch = ((r.h * fy).round().max(1.0) as usize).min(p.h.saturating_sub(cy));
    let part = p.cut(cx, cy, cw, ch);
    Some(base64(&part.jpeg().ok()?))
}
/// A live picture of the whole screen for the phone (JPEG), the same as the Mac sends: at most 1920 wide.
/// X11 reads it straight; on Wayland this waits for support and says so plainly.
pub fn glance(want: &str) -> Result<Vec<u8>, String> {
    if WAYLAND_PARKED && wayland() {
        return Err(WAYLAND_SOON.into());
    }
    // Empty want = main display, always.
    let want_owned;
    let want = if want.is_empty() { want_owned = cast::main_display().unwrap_or_default(); &want_owned } else { want };
    // On some Wayland desktops the live PipeWire stream answers; a screenshot is only the fallback.
    if wayland() && cast::available() {
        if let Some(jpeg) = cast::glance(want) {
            return Ok(jpeg);
        }
    }
    // No choice made means the main display, never every display at once.
    let want = if want.is_empty() { cast::main_display().unwrap_or_default() } else { want.to_string() };
    let (p, already_cut) = if wayland() {
        (portal::picture()?, false)
    } else {
        let x = X::new()?;
        match parse_display(&want) {
            // Request that display directly: its desktop origin can be negative.
            Some([dx, dy, dw, dh]) => (x.picture(&Rect { x: dx as f64, y: dy as f64, w: dw as f64, h: dh as f64 })?, true),
            None => (x.picture(&x.area())?, false),
        }
    };
    let p = if already_cut {
        p
    } else {
        match parse_display(&want) {
            Some([x, y, w, h]) => p.cut(x.max(0) as usize, y.max(0) as usize, w as usize, h as usize),
            None => p,
        }
    };
    let w = p.w.min(1920);
    let h = (p.h * w / p.w.max(1)).max(1);
    p.resize(w, h).jpeg_at(74)
}
/// A display id is where it sits and how big it is: "1920,0,2560,1440".
pub fn parse_display(id: &str) -> Option<[i64; 4]> {
    let v: Vec<i64> = id.split(',').filter_map(|n| n.trim().parse().ok()).collect();
    (v.len() == 4 && v[2] > 0 && v[3] > 0).then(|| [v[0], v[1], v[2], v[3]])
}
pub fn choose_display(want: &str) {
    cast::choose(want);
}
/// Displays from the compositor (Wayland) or RandR (X11), main first, with
/// primary-relative positions that can be negative.
pub fn displays_list() -> Vec<(String, String, i64, i64, i64, i64, bool)> {
    if wayland() {
        return if cast::available() { cast::displays_list() } else { vec![] };
    }
    let Ok(x) = X::new() else { return vec![] };
    let mut list = x.displays();
    list.sort_by_key(|d| (!d.primary, d.bounds.x as i64, d.bounds.y as i64));
    list.iter()
        .map(|d| {
            let (dx, dy, dw, dh) = (d.bounds.x as i64, d.bounds.y as i64, d.bounds.w as i64, d.bounds.h as i64);
            (format!("{dx},{dy},{dw},{dh}"), d.name.clone(), dx, dy, dw, dh, d.primary)
        })
        .collect()
}
pub fn main_display() -> Option<String> {
    cast::main_display()
}
/// Gets Swooplet's own popup out of the way before something is typed or clicked (true), and shows it again (false).
pub type Aside = Box<dyn Fn(bool)>;
struct Menus {
    of: Node,
    bars: Vec<Node>,
    at: Instant,
    walk: Walk<Node>,
}
/// Working beside the person, who goes on using the computer.
#[derive(Default)]
struct Beside {
    on: bool,
    /// a task is running
    busy: bool,
    /// the window that Swooplet works in is the last one; the ones before it opened it
    chain: Vec<u32>,
    pid: Option<u32>,
    /// windows that were there before; a new one of the same program is a dialog
    known: Vec<u32>,
    /// what the person works in
    person: Option<u32>,
    /// the window of the program that was opened for this task
    opened: Option<u32>,
    /// the windows that were there when a program was started, until its window has come
    waiting: Option<Vec<u32>>,
    /// new windows that were put behind the person's window, and when that happened first
    put_back: Vec<(u32, Instant)>,
    /// the window in front when the last task ended: until that changes, the next task goes on in the same place
    rest: Option<u32>,
}
impl Beside {
    /// What it means that this window is in front, while the person types in `typing`. Gives the window that has to get the front back.
    fn front_is(&mut self, now: u32, typing: Option<u32>, ours: bool) -> Option<u32> {
        if !self.busy {
            return None;
        }
        // the window of the program that is just opening took the front by itself: nobody went there
        let came = self.waiting.as_ref().is_some_and(|w| !w.contains(&now));
        if let Some(p) = typing.filter(|p| *p != now && (came || self.chain.contains(&now)) && !self.chain.contains(p)) {
            self.person = Some(p); // they never left it: only the window manager believes so
            return Some(p);
        }
        if self.person == Some(now) {
            return None;
        }
        if came {
            return self.person;
        }
        // a new window takes the front by itself, on a busy computer quite late and more than once. After that it was the person
        let first = self.put_back.iter().find(|p| p.0 == now).map(|p| p.1);
        let new = (self.opened == Some(now) || !self.known.contains(&now)) && first.is_none_or(|t| t.elapsed() < Duration::from_millis(1500));
        if !self.chain.contains(&now) || !(ours || new) {
            self.person = Some(now); // the person went there
            return None;
        }
        if new && first.is_none() {
            self.put_back.push((now, Instant::now()));
        }
        self.person
    }
}
/// A program was started, but its window is not there yet.
struct Opening {
    at: Instant,
    windows: Vec<u32>,
    front: Option<u32>,
    ahead: Option<Node>,
}
pub struct Linux {
    pub wayland: bool,
    beside: RefCell<Beside>,
    /// the field that was chosen last
    field: RefCell<Option<Node>>,
    /// "select all" was done in the background: the next typing replaces
    sel_all: Cell<bool>,
    /// the popup gave the keyboard back
    given: Cell<bool>,
    /// Accessibility, retried when it was down at startup: a bus that
    /// was not ready at autostart must not blind the app forever.
    ax: RefCell<Result<Ax, String>>,
    ax_tried: Cell<Option<Instant>>,
    ax_checked: Cell<Option<Instant>>,
    x: Option<X>,
    /// XWayland connection for X11 window titles/classes, even on Wayland:
    /// XWayland windows name themselves there when accessibility cannot.
    xtitle: Option<X>,
    portal: RefCell<Option<Portal>>,
    memory: PathBuf,
    /// Directories belonging to Swooplet's own isolated profile.
    own_dirs: Vec<PathBuf>,
    aside: Aside,
    front: RefCell<Option<(Node, Node)>>,
    /// the window in front on X11
    window: RefCell<Option<u32>>,
    places: RefCell<Vec<(Node, Option<Rect>)>>,
    menus: RefCell<Option<Menus>>,
    /// a program that was just started, and what was there before
    opening: RefCell<Option<Opening>>,
    /// the box of the open spreadsheet that says which cell is selected
    place: RefCell<Option<Node>>,
    apps: RefCell<apps::Registry>,
    apps_stamp: Cell<u64>,
}
pub fn wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") || (std::env::var("XDG_SESSION_TYPE").is_err() && std::env::var_os("WAYLAND_DISPLAY").is_some())
}
/// Wayland capture and injected input are parked until support ships. Every
/// door to them (portal screenshots, the screen stream, the portal's hands)
/// answers `WAYLAND_SOON` instead of opening a picker or repeating a portal
/// error the person cannot read. The port flips this one line, not the doors.
pub const WAYLAND_PARKED: bool = true;
/// What Swooplet says on Wayland where the screen or the hands are asked for.
pub const WAYLAND_SOON: &str = "Wayland support is coming soon. For full control today, please log in with an X11 session.";

/// How many app names the model list carries; every installed app still lives in
/// `Screen.app_entries` and `Screen.all_apps` for routing/ranking elsewhere.
const APP_CHOICES_BUDGET: usize = 48;

fn primary_app_name(entry: &AppEntry) -> String {
    entry.names.iter().find(|n| !n.trim().is_empty()).cloned().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| entry.id.clone())
}

fn app_name_lists(entries: &[AppEntry], front: &str) -> (Vec<String>, Vec<String>) {
    let all_apps: Vec<String> = entries.iter().map(primary_app_name).collect();
    let mut apps: Vec<String> = Vec::new();
    let mut add = |name: String| {
        if !name.trim().is_empty() && !apps.iter().any(|n| n == &name) && apps.len() < APP_CHOICES_BUDGET {
            apps.push(name);
        }
    };
    if !front.trim().is_empty() && all_apps.iter().any(|n| n == front) {
        add(front.to_string());
    }
    for entry in entries.iter().filter(|e| e.running) {
        add(primary_app_name(entry));
    }
    for entry in entries {
        add(primary_app_name(entry));
    }
    (apps, all_apps)
}

impl Linux {
    /// `folder`: where Swooplet keeps its things.
    pub fn new(folder: PathBuf, aside: Aside) -> Self {
        let wayland = wayland();
        if !wayland {
            x::tidy_up();
            x::follow();
        }
        let mut own_dirs = vec![folder.clone()];
        if let Some(parent) = folder.parent().filter(|p| !p.as_os_str().is_empty()) {
            own_dirs.push(parent.to_path_buf());
        }
        Linux { wayland, beside: RefCell::default(), field: RefCell::default(), sel_all: Cell::default(), given: Cell::new(false), ax: RefCell::new(Ax::new()), ax_tried: Cell::new(Some(Instant::now())), ax_checked: Cell::new(None), x: if wayland { None } else { X::new().ok() }, xtitle: X::new().ok(), portal: RefCell::default(), memory: folder.join("desktop-permission"), own_dirs, aside, front: RefCell::default(), window: RefCell::default(), places: RefCell::default(), menus: RefCell::default(), opening: RefCell::default(), place: RefCell::default(), apps: RefCell::new(apps::Registry::scan()), apps_stamp: Cell::new(apps::discovery_stamp()) }
    }
    /// Resolve an app by stable id, display/localized name, alias, class or exec basename.
    /// A miss rescans the installed desktop files once, never staying on a stale list.
    fn resolve_app(&self, query: &str) -> Option<apps::App> {
        self.maybe_refresh_apps();
        self.apps.borrow_mut().resolve(query, apps::installed)
    }
    /// Rebuild the installed-app registry now; lookups also refresh on a miss.
    pub fn refresh_apps(&self) {
        let fresh = apps::installed();
        let stamp = apps::discovery_stamp();
        *self.apps.borrow_mut() = apps::Registry::new(fresh);
        self.apps_stamp.set(stamp);
    }
    fn maybe_refresh_apps(&self) {
        let stamp = apps::discovery_stamp();
        if stamp != self.apps_stamp.get() {
            self.refresh_apps();
        }
    }
    fn ax_app_window(&self, ax: &Ax, app: &apps::App) -> Option<(Node, Node)> {
        for key in app.identity_keys() {
            if key.trim().is_empty() {
                continue;
            }
            if let Some(found) = ax.app_window(&key) {
                return Some(found);
            }
        }
        None
    }
    fn app_for_x_window(&self, x: &X, w: u32) -> Option<String> {
        let registry = self.apps.borrow();
        let found = RefCell::new(None);
        x.calls_itself(w, |name| {
            let mut slot = found.borrow_mut();
            if slot.is_none() {
                *slot = registry.find(name).map(|a| a.name.clone());
            }
            slot.is_some()
        });
        found.into_inner()
    }
    fn app_entries(&self, ax: Option<&Ax>) -> Vec<AppEntry> {
        let registry = self.apps.borrow();
        let apps = registry.apps();
        if apps.is_empty() {
            return Vec::new();
        }
        let mut counts = vec![0usize; apps.len()];
        let mut running_flags = vec![false; apps.len()];
        if let Some(x) = self.x.as_ref().or(self.xtitle.as_ref()) {
            for w in x.windows() {
                let hit = RefCell::new(None);
                x.calls_itself(w, |name| {
                    let mut slot = hit.borrow_mut();
                    if slot.is_none() {
                        *slot = apps.iter().position(|a| a.is(name));
                    }
                    slot.is_some()
                });
                if let Some(i) = hit.into_inner() {
                    counts[i] += 1;
                }
            }
        }
        if let Some(ax) = ax {
            for name in ax.open_apps() {
                if let Some(i) = apps.iter().position(|a| a.is(&name)) {
                    running_flags[i] = true;
                }
            }
            let mut ax_counts = vec![0usize; apps.len()];
            for (app, _window, _title) in ax.all_windows() {
                let name = ax.names(&app);
                if let Some(i) = apps.iter().position(|a| a.is(&name)) {
                    ax_counts[i] += 1;
                    running_flags[i] = true;
                }
            }
            for i in 0..apps.len() {
                counts[i] = counts[i].max(ax_counts[i]);
            }
        }
        apps.iter()
            .enumerate()
            .map(|(i, app)| {
                let mut entry = app.entry();
                entry.running = running_flags[i] || counts[i] > 0;
                entry.windows = counts[i];
                entry
            })
            .collect()
    }
    /// Look up the system default handler for a URL scheme and resolve it to a
    /// stable app registry id, or None when the handler is not an installed app.
    pub fn default_handler(&self, scheme: &str) -> Option<String> {
        self.maybe_refresh_apps();
        let raw = apps::default_desktop_id(scheme, &self.own_dirs)?;
        let want = raw.trim().trim_matches(['"', '\'']);
        let want = want.strip_suffix(".desktop").unwrap_or(want).trim().to_string();
        if want.is_empty() {
            return None;
        }
        if let Some(app) = self.apps.borrow().find_desktop_id(&want) {
            return Some(app.id.clone());
        }
        // A handler may have just been installed: rescan once before giving up.
        self.refresh_apps();
        self.apps.borrow().find_desktop_id(&want).map(|a| a.id.clone())
    }
    /// Open a URL through the system opener/default handler, with Swooplet's
    /// isolating environment removed so the person's real profile is reused.
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        self.maybe_refresh_apps();
        let url = url.trim();
        if url.is_empty() {
            return Err("The link is empty".into());
        }
        let scheme = apps::url_scheme(url).ok_or_else(|| "That is not an address".to_string())?;
        // Keep the registry fresh on a default-handler miss.
        let _ = self.default_handler(&scheme);
        let mut errors = Vec::new();
        for (program, args) in [("xdg-open", vec![url]), ("gio", vec!["open", url])] {
            let mut command = apps::sanitized_command(program, &self.own_dirs);
            command.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            match command.status() {
                Ok(status) if status.success() => return Ok(()),
                Ok(status) => errors.push(format!("{program} failed ({status})")),
                Err(e) => errors.push(format!("{program}: {e}")),
            }
        }
        Err(format!("The link did not open: {}", errors.join("; ")))
    }
    /// Retry the accessibility connection if it was down or the accessibility
    /// bus restarted (the socket path stays the same, the connection does not).
    fn heal_ax(&self) {
        if self.ax_checked.get().is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            self.ax_checked.set(Some(Instant::now()));
            let alive = self.ax.try_borrow().ok().and_then(|a| a.as_ref().ok().map(|ax| ax.alive())).unwrap_or(false);
            if !alive && self.ax.try_borrow().is_ok_and(|a| a.is_ok()) {
                if let Ok(mut slot) = self.ax.try_borrow_mut() {
                    *slot = Err("the accessibility bus restarted".into());
                }
            }
        }
        let dead = self.ax.try_borrow().is_ok_and(|a| a.is_err());
        if dead && self.ax_tried.get().is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.ax_tried.set(Some(Instant::now()));
            match Ax::new() {
                Ok(ax) => {
                    eprintln!("[ax] accessibility recovered");
                    if let Ok(mut slot) = self.ax.try_borrow_mut() {
                        *slot = Ok(ax);
                    }
                }
                Err(e) => eprintln!("[ax] still down: {e}"),
            }
        }
    }
    fn ahead(&self, ax: &Ax) -> Option<(Node, Node)> {
        // On Wayland `x` is absent, but the XWayland connection `xtitle`
        // still names the focused X11/XWayland window.
        let x = self.x.as_ref().or(self.xtitle.as_ref());
        if let Some(x) = x {
            if let Some(front) = x.front() {
                let pid = x.pid(front);
                let title = x.title(front);
                return ax.front(pid, (!title.trim().is_empty()).then_some(title.as_str()));
            }
            // Swooplet's own popup has the focus: keep the app that was in
            // front before it opened instead of guessing another one.
            if x.active().is_some_and(|w| x.pid(w) == Some(std::process::id())) {
                return None;
            }
        }
        // On X11 we know whether another window is in front; never guess
        // a different app when the front one does not speak accessibility.
        if self.x.is_some() {
            return None;
        }
        // Native Wayland window in front: let accessibility report its active window.
        ax.front(None, None)
    }
    /// Waits for the window of a program that was just started, so that the next step does not land in the old one.
    fn wait_for_opened(&self, go: &dyn Fn() -> bool) -> Option<u32> {
        let o = self.opening.take()?;
        while o.at.elapsed() < Duration::from_secs(7) && go() {
            let late = o.at.elapsed() > Duration::from_millis(1200);
            let Some(x) = &self.x else {
                // Wayland does not tell which windows there are
                if self.ax.borrow().as_ref().ok().and_then(|ax| self.ahead(ax)).is_some_and(|f| Some(f.0) != o.ahead) {
                    std::thread::sleep(Duration::from_millis(250));
                    return None;
                }
                std::thread::sleep(Duration::from_millis(60));
                continue;
            };
            let new = x.windows().into_iter().rev().find(|w| !o.windows.contains(w));
            // some programs only bring their old window to the front
            if let Some(w) = new.or_else(|| x.front().filter(|f| late && Some(*f) != o.front)) {
                let t = Instant::now();
                while x.front() != Some(w) && t.elapsed() < Duration::from_millis(400) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                if x.front() != Some(w) {
                    x.activate(w);
                }
                std::thread::sleep(Duration::from_millis(200)); // it listens a moment after it can be seen
                *self.window.borrow_mut() = Some(w);
                return Some(w);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        None
    }
    /// Finds the window that was meant: the one the person was in when they gave the command.
    fn aim(&self, seen: Option<&Seen>) {
        // "open a program" and at once "press 7": the window comes only after that was said
        let came_before = self.opening.borrow().as_ref().zip(seen).is_some_and(|(o, s)| s.last.iter().any(|w| !o.windows.contains(w)));
        if came_before {
            self.opening.take();
        } else if self.wait_for_opened(&|| true).is_some() {
            self.note();
            return;
        }
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let (Some(x), Some(s), Ok(ax)) = (&self.x, seen, ax_ref.as_ref()) else {
            self.note();
            return;
        };
        let goes_on = {
            let b = self.beside.borrow();
            b.on && b.rest.is_some() && !b.chain.is_empty() && s.now.is_none_or(|f| Some(f) == b.rest)
        };
        if goes_on {
            self.same();
            if self.window.borrow().is_some() {
                return;
            }
        }
        let open = x.windows();
        let Some(w) = s.now.iter().chain(&s.last).copied().find(|w| open.contains(w)) else {
            self.note();
            return;
        };
        if !self.beside.borrow().on && x.front().is_some_and(|f| f != w) {
            x.activate(w); // they went on to another window in the meantime
        }
        let f = x.pid(w).and_then(|p| ax.window(p, &x.title(w)));
        if f.is_some() {
            *self.front.borrow_mut() = f;
        } else {
            self.note();
        }
        *self.window.borrow_mut() = Some(w);
    }
    /// A task begins. `beside`: stay in this window and leave the person's mouse and keyboard alone.
    /// `seen`: where the person was when they gave the command.
    pub fn begin(&self, beside: bool, seen: Option<Seen>) {
        self.beside.borrow_mut().on = beside;
        self.aim(seen.as_ref());
        let (w, x) = (*self.window.borrow(), self.x.as_ref());
        let mut b = self.beside.borrow_mut();
        if !beside {
            *b = Beside::default();
            return;
        }
        b.busy = true;
        if b.chain.last().copied() != w {
            b.chain = w.into_iter().collect();
        }
        b.pid = w.and_then(|w| x?.pid(w));
        b.known = x.map(X::windows).unwrap_or_default();
        // the window from the last task may be closed by now
        let still = b.person.filter(|p| b.known.contains(p));
        let last = seen.iter().flat_map(|s| &s.last).copied().find(|p| b.known.contains(p));
        b.person = x.and_then(X::front).or(last).or(still).or(w);
        b.put_back.clear();
        b.opened = None;
        b.waiting = None;
        note!("begin: person {:x} front {:x} chain {:x?} windows {:x?}", b.person.unwrap_or(0), x.and_then(X::front).unwrap_or(0), b.chain, b.known);
        self.given.set(false);
        self.sel_all.set(false);
        *self.field.borrow_mut() = None;
    }
    pub fn end(&self) {
        if let Some(x) = self.x.as_ref().filter(|_| self.is_beside()) {
            // the window manager may notice the last keys a little later
            for _ in 0..3 {
                std::thread::sleep(Duration::from_millis(20));
                self.give_front_back(true);
            }
            x.rest_beside();
        }
        let mut b = self.beside.borrow_mut();
        if std::mem::take(&mut b.busy) {
            b.rest = self.x.as_ref().and_then(X::front).or(b.person);
        }
    }
    fn is_beside(&self) -> bool {
        let b = self.beside.borrow();
        b.on && b.busy
    }
    /// Does the task stay where it was, whatever is in front now?
    fn stays(&self) -> bool {
        let b = self.beside.borrow();
        b.on && (b.busy || (b.rest.is_some() && !b.chain.is_empty() && self.x.as_ref().is_none_or(|x| x.front().is_none_or(|f| Some(f) == b.rest))))
    }
    /// Finds the window of the running task again, or the dialog that it opened.
    fn same(&self) -> Option<(Node, Node)> {
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let ax = ax_ref.as_ref().ok()?;
        let Some(x) = &self.x else { return self.front.borrow().clone().filter(|f| !ax.gone(&f.1)) };
        let w = {
            let (open, mut b) = (x.windows(), self.beside.borrow_mut());
            b.chain.retain(|w| open.contains(w));
            let new: Vec<u32> = open.into_iter().filter(|w| b.busy && b.pid.is_some() && !b.known.contains(w) && !b.chain.contains(w) && x.pid(*w) == b.pid).collect();
            b.chain.extend(new);
            b.chain.last().copied()
        };
        self.give_front_back(false);
        *self.window.borrow_mut() = w;
        let f = w.and_then(|w| ax.window(x.pid(w)?, &x.title(w)));
        *self.front.borrow_mut() = f.clone();
        f
    }
    /// The person keeps the window they work in. `ours`: what just came to the front did so because of Swooplet.
    fn give_front_back(&self, ours: bool) {
        let Some((x, now)) = self.x.as_ref().and_then(|x| Some((x, x.front()?))) else { return };
        let typing = x.typing_in();
        let was = self.beside.borrow().person;
        let back = self.beside.borrow_mut().front_is(now, typing, ours);
        let person = self.beside.borrow().person;
        if back.is_some() || was != person {
            note!("front {now:x} typing {:x} person {:x} -> {:x} ours {ours} back {:x}", typing.unwrap_or(0), was.unwrap_or(0), person.unwrap_or(0), back.unwrap_or(0));
        }
        if let Some(p) = back {
            x.give_back_to(p);
            note!("given back: front {:x} typing {:x}", x.front().unwrap_or(0), x.typing_in().unwrap_or(0));
        }
    }
    /// Remembers which app is in front. Call it before Swooplet opens its popup.
    pub fn note(&self) -> Option<(Node, Node)> {
        if self.stays() {
            return self.same();
        }
        if let Some(w) = self.x.as_ref().and_then(X::front) {
            *self.window.borrow_mut() = Some(w);
        }
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let ax = ax_ref.as_ref().ok()?;
        let mut old = self.front.borrow_mut();
        match self.ahead(ax) {
            Some(f) => *old = Some(f),
            // another program is in front that does not say what is in it: then only looking helps
            None if self.x.as_ref().or(self.xtitle.as_ref()).is_some_and(|x| x.front().is_some()) => *old = None,
            None => {
                if old.as_ref().is_some_and(|f| ax.gone(&f.1)) {
                    *old = None;
                }
                // Swooplet's own popup (or no active X window) is in front:
                // keep/find the topmost other program window by the X stacking
                // order so perception still reads the person's app while the
                // pill has focus. Never guess if accessibility cannot name it.
                if old.is_none() {
                    if let Some(x) = self.x.as_ref().or(self.xtitle.as_ref()) {
                        let ws = x.windows();
                        if std::env::var_os("SWOOPLET_TRACE").is_some() {
                            eprintln!("[note] own/none active; other windows {:?}", ws.iter().map(|w| (*w, x.pid(*w), x.title(*w))).collect::<Vec<_>>());
                        }
                        for w in ws.into_iter().rev() {
                            let Some(pid) = x.pid(w) else { continue };
                            let title = x.title(w);
                            if let Some(f) = ax.window(pid, &title).or_else(|| ax.front(Some(pid), (!title.is_empty()).then_some(title.as_str()))) {
                                if std::env::var_os("SWOOPLET_TRACE").is_some() { eprintln!("[note] picked pid {pid} {title:?} -> app {}", ax.names(&f.0)); }
                                *old = Some(f);
                                break;
                            }
                        }
                    }
                }
            }
        }
        old.clone()
    }
    fn corner(&self) -> (f64, f64) {
        self.x.as_ref().map(|x| x.area()).map_or((0.0, 0.0), |a| (a.x, a.y))
    }
    /// The one display the agent looks at and clicks on: the primary on X11,
    /// the chosen (or main) one on Wayland. Never every display at
    /// once: squeezed into one small picture, nothing can be found in it.
    fn view_area(&self) -> Rect {
        if let Some(x) = &self.x {
            return x.area();
        }
        if cast::available() {
            if let Some((x, y, w, h)) = cast::view() {
                return Rect { x: x as f64, y: y as f64, w: w as f64, h: h as f64 };
            }
        }
        Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 }
    }
    /// What has to be added to places that are counted from the window.
    fn start(&self, app: &Node) -> Option<(f64, f64)> {
        let w = (*self.window.borrow())?;
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let ax = ax_ref.as_ref().ok()?;
        if !ax.knows_only_window(app) {
            return None;
        }
        self.x.as_ref()?.rect(w).map(|r| (r.x, r.y))
    }
    pub fn screen(&self) -> Option<Screen> {
        self.maybe_refresh_apps();
        self.heal_ax();
        let area = self.view_area();
        let ax_ref = self.ax.borrow();
        let ax = match ax_ref.as_ref() {
            Ok(ax) => ax,
            Err(e) => {
                // Can't read the screen right now: still report the main
                // display's size and the apps, so the planner/router work
                // (keyboard site-open needs no eyes) instead of 0x0.
                eprintln!("[screen] accessibility down ({e}); reporting main display {}x{} with no front app", area.w, area.h);
                let entries = self.app_entries(None);
                let (apps, all_apps) = app_name_lists(&entries, "");
                return Some(Screen { apps, all_apps, app_entries: entries, size: (area.w, area.h), scale: 1.0, ..Default::default() });
            }
        };
        let entries = self.app_entries(Some(ax));
        let mut s = Screen { app_entries: entries, size: (area.w, area.h), scale: 1.0, ..Default::default() };
        self.places.borrow_mut().clear();
        let Some((app, window)) = self.note() else {
            // Accessibility may not name the front window; the X window title
            // and class still give us what can be known generically.
            if let Some(x) = self.x.as_ref().or(self.xtitle.as_ref()) {
                if let Some(w) = x.front() {
                    s.title = x.title(w);
                    if let Some(name) = self.app_for_x_window(x, w) {
                        s.app = name;
                    }
                }
            }
            let (apps, all_apps) = app_name_lists(&s.app_entries, &s.app);
            s.apps = apps;
            s.all_apps = all_apps;
            return Some(s);
        };
        let name = ax.names(&app);
        s.title = ax.names(&window);
        if s.title.trim().is_empty() {
            if let Some(x) = self.x.as_ref().or(self.xtitle.as_ref()) {
                if let Some(w) = x.front() {
                    s.title = x.title(w);
                }
            }
        }
        s.app = self.apps.borrow().find(&name).map_or(name, |a| a.name.clone());
        let (apps, all_apps) = app_name_lists(&s.app_entries, &s.app);
        s.apps = apps;
        s.all_apps = all_apps;
        let ax::Read { mut found, bars, sheet, place } = ax.read(&window, self.start(&app), Duration::from_millis(900));
        // Keep the window's tabs at the top of the list, then its address bar
        // and the rest in tree order: browser tab strips otherwise come after
        // helper buttons of the tab strip.
        found.sort_by_key(|f| u8::from(f.role != "tab"));
        s.sheet = sheet;
        *self.place.borrow_mut() = place;
        let mut places = self.places.borrow_mut();
        for f in found {
            places.push((f.node, f.rect.map(|r| Rect { x: r.x - area.x, y: r.y - area.y, ..r })));
            s.items.push(Item { id: places.len() as u64, role: f.role, name: f.name, value: f.value });
        }
        let mut menus = self.menus.borrow_mut();
        if menus.as_ref().is_none_or(|m| m.of != window || m.at.elapsed() > Duration::from_secs(20)) {
            *menus = Some(Menus { of: window, at: Instant::now(), walk: ax.menu_titles(&bars), bars });
        }
        if let Some(m) = menus.as_mut() {
            ax.menus(&mut m.walk, Instant::now() + Duration::from_millis(400));
            s.menus = m.walk.found.iter().map(|x| x.0.clone()).collect();
        }
        Some(s)
    }
    /// All menu items of the window in front: what `screen` had no time for is read now.
    pub fn menus(&self) -> Option<Vec<String>> {
        let ax = self.ax.borrow();
        let mut menus = self.menus.borrow_mut();
        let m = menus.as_mut()?;
        ax.as_ref().ok()?.menus(&mut m.walk, Instant::now() + Duration::from_millis(1500));
        Some(m.walk.found.iter().map(|x| x.0.clone()).collect())
    }
    fn node(&self, id: u64) -> Option<(Node, Option<Rect>)> {
        self.places.borrow().get((id as usize).checked_sub(1)?).cloned()
    }
    /// Where a thing from the list is now. Wayland does not tell where windows are, so there it is not known.
    pub fn rect(&self, id: u64) -> Option<Rect> {
        let (n, old) = self.node(id)?;
        let Some(x) = &self.x else { return old };
        let app = self.front.borrow().as_ref().map(|f| f.0.clone())?;
        let a = x.area();
        self.ax.borrow().as_ref().ok()?.rect(&n, self.start(&app)).map(|r| Rect { x: r.x - a.x, y: r.y - a.y, ..r }).or(old)
    }
    /// Where a menu opens: the place of "File" for "File > New".
    pub fn menu_rect(&self, path: &str) -> Option<Rect> {
        let a = self.x.as_ref()?.area();
        let app = self.front.borrow().as_ref().map(|f| f.0.clone())?;
        let menus = self.menus.borrow();
        let r = self.ax.borrow().as_ref().ok()?.title_rect(&menus.as_ref()?.bars, path.split(" > ").next()?, self.start(&app))?;
        Some(Rect { x: r.x - a.x, y: r.y - a.y, ..r })
    }
    pub fn mouse(&self) -> (f64, f64) {
        let (x, y) = self.corner();
        self.x.as_ref().and_then(X::pointer).map_or((0.0, 0.0), |p| (p.0 - x, p.1 - y))
    }
    /// The whole screen or a part of it; `own`: where Swooplet's own windows are.
    /// `part` counts from the top left of every display together.
    pub fn picture(&self, part: Option<[f64; 4]>, own: &[Rect]) -> Result<Picture, String> {
        self.picture_of(part, own, false)
    }
    fn picture_of(&self, part: Option<[f64; 4]>, own: &[Rect], view: bool) -> Result<Picture, String> {
        if WAYLAND_PARKED && self.wayland {
            // parked Wayland capture (WAYLAND_SOON): no screenshot door, no picker
            return Err(WAYLAND_SOON.into());
        }
        let mut p = match &self.x {
            Some(x) => x.picture(&x.area())?,
            None => {
                (self.aside)(true);
                let p = portal::picture();
                (self.aside)(false);
                p?
            }
        };
        if let Some(x) = &self.x {
            own.iter().for_each(|o| p.cover(o.x as i64, o.y as i64, o.w as i64, o.h as i64));
            if let Some(w) = self.window.borrow().filter(|_| self.is_beside()) {
                x.on_top(&mut p, w);
            }
        } else if view {
            // one display only, the chosen one; `part` counts from its corner
            let a = self.view_area();
            p = p.cut(a.x.max(0.0) as usize, a.y.max(0.0) as usize, a.w as usize, a.h as usize);
        }
        Ok(match part {
            Some([x, y, w, h]) => p.cut(x.max(0.0) as usize, y.max(0.0) as usize, w as usize, h as usize),
            None => p,
        })
    }
    /// A picture for the model: the one chosen (default main) display, or
    /// a part of it. The live cast frame answers first; a portal
    /// screenshot is the fallback, retried once for a fresh frame.
    pub fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32, own: &[Rect]) -> Result<String, String> {
        if WAYLAND_PARKED && self.wayland {
            // parked Wayland capture (WAYLAND_SOON): no picture, but said plainly
            return Err(WAYLAND_SOON.into());
        }
        // Prefer a fresh screenshot with Swooplet's own windows stepped aside.
        // The pill/card can overlap page controls (a cookie banner at the
        // bottom, for example); masking over them with older pixels would
        // garble the page for the vision model. The live cast frame is only
        // the fallback when no fresh screenshot can be taken.
        let mut last = String::new();
        for attempt in 0..2 {
            match self.picture_of(part, own, true) {
                Ok(pic) if !pic.looks_black() => {
                    return Ok(base64(&pic.resize(w.max(1) as usize, h.max(1) as usize).jpeg()?));
                }
                Ok(_) => last = "the picture of the screen came back black".into(),
                Err(e) => last = e,
            }
            eprintln!("[shot] attempt {attempt} failed: {last}");
            std::thread::sleep(Duration::from_millis(250));
        }
        if self.x.is_none() && cast::available() {
            let area = self.view_area();
            if let Some(pic) = cast::picture("") {
                if !pic.looks_black() {
                    let mut pic = pic;
                    // The cast frame shows the whole composited display, so
                    // mask Swooplet's own windows out of it just like the
                    // screenshot path does. Without this the model reads its
                    // own blocker card/pill as a popup on the page.
                    let kx = pic.w as f64 / area.w.max(1.0);
                    let ky = pic.h as f64 / area.h.max(1.0);
                    for o in own {
                        let x = ((o.x - area.x) * kx).round() as i64;
                        let y = ((o.y - area.y) * ky).round() as i64;
                        let ow = (o.w * kx).round().max(1.0) as i64;
                        let oh = (o.h * ky).round().max(1.0) as i64;
                        if x < pic.w as i64 && y < pic.h as i64 && x + ow > 0 && y + oh > 0 {
                            pic.cover(x, y, ow, oh);
                        }
                    }
                    let pic = match part {
                        Some([x, y, pw, ph]) => {
                            pic.cut((x * kx).max(0.0) as usize, (y * ky).max(0.0) as usize, (pw * kx).max(1.0) as usize, (ph * ky).max(1.0) as usize)
                        }
                        None => pic,
                    };
                    return Ok(base64(&pic.resize(w.max(1) as usize, h.max(1) as usize).jpeg()?));
                }
                eprintln!("[shot] cast frame black; falling back to screenshot");
            } else {
                eprintln!("[shot] no cast frame; falling back to screenshot");
            }
        }
        Err(format!("I can't see the screen right now ({last})"))
    }

    // ---------- doing ----------

    /// Runs with the app in front again instead of Swooplet's popup.
    fn there(&self, f: impl FnOnce(Hands) -> Result<(), String>) -> Result<(), String> {
        if self.is_beside() {
            let x = self.x.as_ref().ok_or_else(|| Self::bg_err("That step"))?;
            let w = self.window.borrow().ok_or("The window I worked in is closed")?;
            self.give_front_back(false); // notices where the person is before the desktop gets confused
            x.work_beside(Some(w))?;
            let r = f(Hands::X(x, self.corner()));
            let _ = x.work_beside(None);
            std::thread::sleep(Duration::from_millis(15));
            self.give_front_back(true);
            return r;
        }
        if let Some(x) = &self.x {
            // what is typed must never land in Swooplet's own popup
            if x.front().is_none() {
                let w = self.window.borrow().filter(|w| x.windows().contains(w)).or(x.windows().last().copied()).ok_or("There is no window to work in")?;
                if !x.activate(w) && x.front().is_none() {
                    return Err("The window did not come to the front. Click on it once and try again".into());
                }
            }
            return f(Hands::X(x, self.corner()));
        }
        if WAYLAND_PARKED {
            // the portal's hands wait with the rest of Wayland support (WAYLAND_SOON):
            // no permission picker, no portal errors passed through
            return Err(WAYLAND_SOON.into());
        }
        let mut p = self.portal.borrow_mut();
        let a = self.view_area();
        if p.is_none() {
            *p = Some(Portal::new(&self.memory, (a.x, a.y, a.w, a.h))?);
        }
        (self.aside)(true);
        let at = p.as_ref().unwrap().at();
        let r = f(Hands::Portal(p.as_ref().unwrap(), (a.x - at.0, a.y - at.1)));
        (self.aside)(false);
        if r.is_err() {
            *p = None; // the desktop may have ended it: ask again next time
        }
        r
    }
    fn place(&self, s: &Spot) -> Result<(f64, f64), String> {
        match s {
            Spot::At(x, y) => Ok((*x, *y)),
            Spot::Row(r) => self.rect(r.id).map(|r| r.middle()).ok_or("I can't tell where that is".into()),
        }
    }
    /// Nothing in front of the window at this place? Beside the person, a click must never land in their window.
    fn free(&self, (x, y): (f64, f64)) -> Result<(), String> {
        let (at, w) = (self.corner(), *self.window.borrow());
        match (&self.x, w) {
            (Some(s), Some(w)) if self.is_beside() && s.covered(w, x + at.0, y + at.1) => Err("Your window is in front of that place. Move it aside, or switch off \"Work in the background\"".into()),
            _ => Ok(()),
        }
    }
    /// Opens a program behind the person's window and goes on in it.
    fn open_beside(&self, x: &X, app: &apps::App) -> Result<(), String> {
        let here = |w: u32| {
            let mut b = self.beside.borrow_mut();
            (b.chain, b.pid) = (vec![w], x.pid(w));
            b.known = x.windows();
            b.opened = None;
            b.waiting = None;
        };
        if let Some(w) = x.window_of(|n| app.is(n)) {
            note!("it is open already: {w:x}");
            here(w);
            return Ok(());
        }
        let (before, old) = (x.windows(), x.children());
        let mut soon: Option<Instant> = None; // since when its window is there, but not shown
        let started = Instant::now();
        let name = app.clone();
        let _quiet = x::quietly(move |n| name.is(n));
        self.beside.borrow_mut().waiting = Some(before.clone());
        app.start_behind_in(&self.own_dirs).inspect_err(|_| self.beside.borrow_mut().waiting = None)?;
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            // every moment counts here: the person may be typing
            std::thread::sleep(Duration::from_millis(if soon.is_some() { 2 } else { 8 }));
            let person = self.beside.borrow().person.and_then(|p| x.pid(p));
            let (theirs, come): (Vec<u32>, Vec<u32>) = x.windows().into_iter().rev().filter(|w| !before.contains(w)).partition(|w| person.is_some() && x.pid(*w) == person && !x.calls_itself(*w, |n| app.is(n)));
            if let Some(w) = self.beside.borrow_mut().waiting.as_mut() {
                // a dialog that the person opened in their own program
                theirs.into_iter().for_each(|t| if !w.contains(&t) { w.push(t) });
            }
            // Prefer a new window whose class/name belongs to this app; if the
            // desktop metadata has no matching class, accept any new window after
            // giving the matching one a short head start.
            let matching = come.iter().copied().find(|w| x.calls_itself(*w, |n| app.is(n)));
            let chosen = matching.or_else(|| come.first().copied().filter(|_| started.elapsed() > Duration::from_millis(800)));
            let Some(w) = chosen else {
                self.give_front_back(false); // notices where the person goes in the meantime
                let person = self.beside.borrow().person;
                if let Some(p) = person.filter(|_| x.about_to_open(&old) && soon.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(2)) {
                    x.hold(p);
                }
                continue;
            };
            here(w);
            note!("window {w:x} came: front {:x} typing {:x} person {:x}", x.front().unwrap_or(0), x.typing_in().unwrap_or(0), self.beside.borrow().person.unwrap_or(0));
            if let Some(p) = self.beside.borrow().person {
                x.keep_above(p);
            }
            self.beside.borrow_mut().opened = Some(w);
            let calm = Instant::now() + Duration::from_millis(700);
            while Instant::now() < calm {
                self.give_front_back(true); // most desktops put new windows in front
                std::thread::sleep(Duration::from_millis(8));
            }
            return Ok(());
        }
        self.beside.borrow_mut().waiting = None;
        Err(format!("{} does not open", app.name))
    }
    /// Goes to a cell of a spreadsheet and looks whether it got there, so that nothing is ever written into the wrong one.
    /// None: the program has no box that can be read for this. Then its keys have to do.
    /// Play, pause or stop the video or music on the desktop through MPRIS.
    pub fn media(&self, action: &str) -> Result<(), String> {
        let (name, status) = media::control(action)?;
        eprintln!("[media] {action} -> {name} ({status})");
        Ok(())
    }
    pub fn cell(&self, keys: &str, cell: &str) -> Option<Result<(), String>> {
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let ax = ax_ref.as_ref().ok()?;
        if self.bg() {
            // the name box itself: fill it and activate it, no keys at all
            let place = self.place.borrow().clone()?;
            let go = || -> Result<(), String> {
                *self.field.borrow_mut() = Some(place.clone());
                if !(ax.fill(&place, cell) && ax.text_of(&place).is_some_and(|t| t.eq_ignore_ascii_case(cell))) {
                    self.sel_all.set(true);
                    self.type_beside(ax, cell, true)?;
                }
                self.key_beside(ax, "enter")?;
                std::thread::sleep(Duration::from_millis(200));
                if ax.says(&place).0.eq_ignore_ascii_case(cell) {
                    Ok(())
                } else {
                    Err(format!("I could not get to {cell}, so I wrote nothing"))
                }
            };
            return Some(go());
        }
        let place = self.place.borrow().clone()?;
        let there = || ax.says(&place).0.eq_ignore_ascii_case(cell);
        let within = |ms: u64, is: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !is() {
                if t.elapsed() > Duration::from_millis(ms) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            true
        };
        // right after it has started, the program does not listen yet
        let ready = || ax.says(&place).1;
        if !within(1200, &ready) {
            if let Some((x, w)) = self.x.as_ref().zip(*self.window.borrow()).filter(|_| !self.is_beside()) {
                x.activate(w);
            }
            if !within(5000, &ready) {
                return Some(Err("The spreadsheet does not listen yet. Try again in a moment".into()));
            }
        }
        if there() {
            return Some(Ok(()));
        }
        let key = |k: &str| self.act(&Act::Key(k.into(), 1));
        let go = || -> Result<bool, String> {
            for wait in [120, 300, 600] {
                key(keys)?;
                std::thread::sleep(Duration::from_millis(wait));
                self.act(&Act::Type(cell.into(), false))?;
                if within(500, &there) {
                    key("enter")?;
                    std::thread::sleep(Duration::from_millis(120));
                    return Ok(true);
                }
                // the letters went into a cell: take them back before they count
                key("escape")?;
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(false)
        };
        Some(go().and_then(|ok| if ok { Ok(()) } else { Err(format!("I could not get to {cell}, so I wrote nothing")) }))
    }
    pub fn act(&self, a: &Act) -> Result<(), String> {
        if !self.is_beside() {
            return self.do_it(a);
        }
        // the person typed into the popup: they get the keyboard back before anything is done
        if let Some((x, p)) = self.x.as_ref().zip(self.beside.borrow().person).filter(|(x, _)| !self.given.replace(true) && x.front().is_none()) {
            x.leave_popup(p);
            note!("left the popup for {p:x}: front {:x} typing {:x}", x.front().unwrap_or(0), x.typing_in().unwrap_or(0));
        }
        let r = self.do_it(a);
        self.give_front_back(true);
        r
    }
    fn do_it(&self, a: &Act) -> Result<(), String> {
        // Accessibility down must not block the keyboard: Key/Type/Open
        // go through the portal and work blind. Only row/menu/set acts
        // truly need the accessibility tree.
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let ax_opt = ax_ref.as_ref().ok();
        let ax = ax_opt;
        self.wait_for_opened(&|| true);
        if self.bg() {
            return self.do_beside(a);
        }
        match a {
            Act::Open(name) => {
                let app = self.resolve_app(name).ok_or_else(|| format!("{name} is not installed"))?;
                if let Some(x) = self.x.as_ref().filter(|_| self.is_beside()) {
                    return self.open_beside(x, &app);
                }
                // Reuse an existing window before launching anything; never
                // ask the desktop for a second instance/profile.
                if let Some(x) = &self.x {
                    if let Some(w) = x.window_of(|n| app.is(n)) {
                        if x.activate(w) {
                            return Ok(());
                        }
                        return Err(format!("{} is open, but its window did not come to the front", app.name));
                    }
                } else {
                    if let Some(x) = self.xtitle.as_ref() {
                        if let Some(w) = x.window_of(|n| app.is(n)) {
                            eprintln!("[open] {} already running; focusing existing window", app.name);
                            if x.activate(w) {
                                std::thread::sleep(Duration::from_millis(300));
                                return Ok(());
                            }
                            return Err(format!("{} is open, but its window did not come to the front", app.name));
                        }
                    }
                    if let Some(ax) = ax {
                        if let Some((anchor, w)) = self.ax_app_window(ax, &app) {
                            eprintln!("[open] {} already running; focusing its window", app.name);
                            let focused = ax.focus(&w);
                            *self.front.borrow_mut() = Some((anchor, w));
                            if focused {
                                std::thread::sleep(Duration::from_millis(400));
                                return Ok(());
                            }
                            return Err(format!("{} is open, but its window did not take focus", app.name));
                        }
                    }
                }
                let x = self.x.as_ref();
                let before_windows: Vec<u32> = x.map(X::windows).unwrap_or_default();
                let before = Opening { at: Instant::now(), windows: before_windows.clone(), front: x.and_then(X::front), ahead: ax.and_then(|ax| self.ahead(ax)).map(|f| f.0) };
                app.start_in(&self.own_dirs)?;
                *self.opening.borrow_mut() = Some(before);
                if let Some(x) = x {
                    let Some(w) = self.wait_for_opened(&|| true) else {
                        *self.opening.borrow_mut() = None;
                        return Err(format!("{} did not open a window", app.name));
                    };
                    let now_windows = x.windows();
                    if !now_windows.contains(&w) {
                        return Err(format!("{} did not open a window", app.name));
                    }
                    note!("opened {}: window {w:x} (windows before {}, after {})", app.name, before_windows.len(), now_windows.len());
                    if x.front() == Some(w) || x.activate(w) {
                        Ok(())
                    } else {
                        Err(format!("{} opened, but its window did not take focus", app.name))
                    }
                } else {
                    *self.opening.borrow_mut() = None;
                    let mut found_ax = None;
                    let mut found_x = None;
                    let until = Instant::now() + Duration::from_secs(if ax.is_some() { 8 } else { 2 });
                    while Instant::now() < until && found_ax.is_none() && found_x.is_none() {
                        if let Some(ax) = ax {
                            if let Some((anchor, w)) = self.ax_app_window(ax, &app) {
                                found_ax = Some((anchor, w));
                                break;
                            }
                        }
                        if let Some(x) = self.xtitle.as_ref() {
                            if let Some(w) = x.window_of(|n| app.is(n)) {
                                if !before_windows.contains(&w) {
                                    found_x = Some(w);
                                    break;
                                }
                            }
                        }
                        std::thread::sleep(Duration::from_millis(150));
                    }
                    if let Some(ax) = ax {
                        if let Some((anchor, w)) = found_ax {
                            let focused = ax.focus(&w);
                            *self.front.borrow_mut() = Some((anchor, w));
                            if focused {
                                std::thread::sleep(Duration::from_millis(300));
                                return Ok(());
                            }
                            return Err(format!("{} opened, but its window did not take focus", app.name));
                        }
                    }
                    if let (Some(x), Some(w)) = (self.xtitle.as_ref(), found_x) {
                        if x.activate(w) {
                            std::thread::sleep(Duration::from_millis(300));
                            return Ok(());
                        }
                        return Err(format!("{} opened, but its window did not come to the front", app.name));
                    }
                    if ax.is_some() {
                        return Err(format!("{} did not open a window", app.name));
                    }
                    // Without accessibility on Wayland a native window cannot
                    // be observed; the successful launch is all that can be verified.
                    Ok(())
                }
            }
            Act::Menu(path) => {
                let ax = ax.ok_or("I can't read the menus right now")?;
                let n = self.menus.borrow().as_ref().and_then(|m| m.walk.found.iter().find(|x| menu_name(&x.0) == *path).map(|x| x.1.clone()));
                let ok = ax.press(&n.ok_or("That menu is gone")?, false);
                *self.menus.borrow_mut() = None; // its names and what is greyed out may change
                if ok { Ok(()) } else { Err("The menu did not open".into()) }
            }
            Act::Click(how, spot) => {
                // On a Wayland session with an XWayland window, XTest drives
                // the real active X11 window directly and avoids the portal
                // permission prompt; keep portal for native Wayland.
                if self.x.is_none() && std::env::var_os("SWOOPLET_XTEST").is_some() {
                    if let (Some(x), Spot::At(px, py)) = (self.xtitle.as_ref(), spot) {
                        let a = self.view_area();
                        x.go(a.x + *px, a.y + *py)?;
                        let b = match how { How::Right => 3, _ => 1 };
                        x.button(b, true)?;
                        x.button(b, false)?;
                        return Ok(());
                    }
                }
                if let Spot::Row(r) = spot {
                    let ax = ax.ok_or("I can't see that right now")?;
                    let (n, _) = self.node(r.id).ok_or("I lost sight of that")?;
                    let quiet = match how {
                        How::Click if r.role.ends_with("field") => ax.focus(&n),
                        How::Click => ax.press(&n, false),
                        How::Right => ax.press(&n, true),
                        _ => false,
                    };
                    if quiet {
                        *self.field.borrow_mut() = Some(n).filter(|_| r.role.ends_with("field"));
                        return Ok(());
                    }
                    if ax.gone(&n) {
                        return Err("That is gone".into()); // never click on whatever is there now
                    }
                }
                let p = self.place(spot)?;
                self.free(p)?;
                self.there(|h| h.click(*how, p))
            }
            Act::Move(spot) => {
                let p = self.place(spot)?;
                self.there(|h| h.go(p))
            }
            Act::Drag(from, to) => {
                let (a, b) = (self.place(from)?, self.place(to)?);
                self.free(a).and_then(|_| self.free(b))?;
                self.there(|h| h.drag(a, b))
            }
            Act::Scroll(way, by) if self.x.is_none() && std::env::var_os("SWOOPLET_XTEST").is_some() => {
                // XTest wheel over the existing window: works even when the
                // browser address bar still has keyboard focus and avoids a
                // portal remote-desktop prompt during scripted/XWayland runs.
                let x = self.xtitle.as_ref().ok_or("There is no window to scroll")?;
                let a = self.view_area();
                x.go(a.x + a.w * 0.5, a.y + a.h * 0.5)?;
                let (b, count) = if *by == 0 {
                    (if way == "top" { 4u8 } else { 5u8 }, 120u32)
                } else {
                    (match way.as_str() { "up" => 4u8, "down" => 5u8, "left" => 6u8, _ => 7u8 }, *by)
                };
                for _ in 0..count {
                    x.button(b, true)?;
                    x.button(b, false)?;
                }
                Ok(())
            }
            Act::Scroll(way, 0) => self.there(|h| h.press(if way == "top" { "ctrl+home" } else { "ctrl+end" })),
            Act::Scroll(way, by) => {
                let middle = self.x.as_ref().zip(*self.window.borrow()).and_then(|(x, w)| x.rect(w)).map(|r| r.middle()).map(|(x, y)| (x - self.corner().0, y - self.corner().1));
                if middle.is_some_and(|m| self.free(m).is_err()) {
                    // the person's window is in front: the keyboard scrolls too
                    let k = match way.as_str() { "up" => "pageup", "down" => "pagedown", "left" => "left", _ => "right" };
                    return self.there(|h| (0..by.div_ceil(5)).try_for_each(|_| h.press(k)));
                }
                self.there(|h| h.scroll(way, *by, middle))
            }
            Act::Type(t, _) if self.x.is_none() && self.is_beside() => {
                let ax = ax.ok_or("I can't write in the background right now")?;
                let only = || self.places.borrow().iter().map(|p| p.0.clone()).find(|n| ax.can_write(n));
                let n = self.field.borrow().clone().or_else(only).ok_or("Which field? Say \"click\" and its name first")?;
                if ax.insert(&n, t) { Ok(()) } else { Err("This field can't be filled in the background on Wayland".into()) }
            }
            Act::Type(t, soft) if self.x.is_none() && std::env::var_os("SWOOPLET_XTEST").is_some() => {
                if let Some(x) = self.xtitle.as_ref() {
                    x.write(t, *soft)?;
                    return Ok(());
                }
                self.there(|h| h.write(t, *soft))
            }
            Act::Type(t, soft) => self.there(|h| h.write(t, *soft)),
            Act::Key(k, n) if is_select_all(k) && ax.is_none_or(|a| !self.select_all_verified(a)) => {
                // The keyboard is not verified to be in a text field, so
                // this chord would select the whole page blue. Never send
                // it; collapse any selection an earlier step left behind
                // and say why nothing was selected.
                self.clear_page_selection();
                Err("I did not select all: no text field has the keyboard, so that would have selected the whole page. Click the field first".into())
            }
            Act::Key(k, n) if self.x.is_none() && std::env::var_os("SWOOPLET_XTEST").is_some() => {
                if let Some(x) = self.xtitle.as_ref() {
                    let (hold, main) = keys::combination(k).ok_or(format!("I don't know the key {k}"))?;
                    for _ in 0..*n { x.press(&hold, main)?; }
                    return Ok(());
                }
                self.there(|h| (0..*n).try_for_each(|_| h.press(k)))
            }
            Act::Key(k, n) => self.there(|h| (0..*n).try_for_each(|_| h.press(k))),
            Act::Set(r, v) => self.set(ax.ok_or("I can't see that right now")?, r, v),
            Act::Window(what) => match (&self.x, self.window.borrow().or_else(|| self.x.as_ref()?.windows().last().copied())) {
                (Some(x), Some(w)) if what == "next" && self.is_beside() => {
                    let other = x.windows().into_iter().rev().find(|o| *o != w).ok_or("There is no other window")?;
                    let mut b = self.beside.borrow_mut();
                    (b.chain, b.pid) = (vec![other], x.pid(other));
                    Ok(())
                }
                _ if what == "next" => self.there(|h| h.press("alt+tab")),
                (Some(x), Some(w)) => x.arrange(w, what),
                _ => self.there(|h| h.press(match what.as_str() { "left" => "win+left", "right" => "win+right", "full" => "win+up", "minimize" => "win+h", _ => "alt+f4" })),
            },
        }
    }
    // ---------- working beside the person on Wayland ----------
    // Wayland has one mouse and one keyboard and they are the person's. The
    // portal (libei) seat, GrabFocus and bringing a window to the front all
    // steal them, so in the background none of those is ever used here: every
    // step is done by talking to the program itself through AT-SPI (press,
    // insert, set value, move its scroll bar, hit-test inside its window), or
    // it is refused with the way out named, never silently done in front.
    fn bg(&self) -> bool {
        self.x.is_none() && self.is_beside()
    }
    fn bg_err(what: &str) -> String {
        format!("{what} can't be done in the background on Wayland: it needs your mouse or keyboard. Switch off \"Work in the background\" and ask again, and I will do it in front")
    }
    fn target_window(&self) -> Option<Node> {
        self.front.borrow().as_ref().map(|f| f.1.clone())
    }
    /// The field typing goes into: the one chosen last, else the one the
    /// program has chosen, else the only writable one, else its search field.
    /// Never just the first of many: that is how text landed in the wrong box.
    fn field_node(&self, ax: &Ax) -> Result<Node, String> {
        if let Some(n) = self.field.borrow().clone().filter(|n| !ax.gone(n) && ax.can_write(n)) {
            return Ok(n);
        }
        if let Some(w) = self.target_window() {
            if let Some(n) = ax.focused_editable(&w) {
                return Ok(n);
            }
        }
        let places = self.places.borrow();
        let writable: Vec<&(Node, Option<Rect>)> = places.iter().filter(|(n, _)| ax.can_write(n)).collect();
        match writable.len() {
            1 => Ok(writable[0].0.clone()),
            0 => Err("Which field? Say \"click\" and its name first".into()),
            _ => {
                let search = writable.iter().find(|(n, _)| ax.names(n).to_lowercase().contains("search"));
                match search {
                    Some((n, _)) => Ok((*n).clone()),
                    None => Err("There is more than one field here. Say \"click\" and the name of the one you mean first".into()),
                }
            }
        }
    }
    fn do_beside(&self, a: &Act) -> Result<(), String> {
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let ax = ax_ref.as_ref().map_err(Clone::clone)?;
        match a {
            Act::Open(name) => self.open_beside_wayland(ax, name),
            Act::Menu(path) => {
                let n = self.menus.borrow().as_ref().and_then(|m| m.walk.found.iter().find(|x| menu_name(&x.0) == *path).map(|x| x.1.clone()));
                let ok = ax.press(&n.ok_or("That menu is gone")?, false);
                *self.menus.borrow_mut() = None;
                if ok { Ok(()) } else { Err("The menu did not open".into()) }
            }
            Act::Click(how, spot) => self.click_beside(ax, *how, spot),
            Act::Move(_) => Err(Self::bg_err("Moving your pointer")),
            Act::Drag(..) => Err(Self::bg_err("Dragging")),
            Act::Scroll(way, by) => {
                let w = self.target_window().ok_or("I lost sight of that window")?;
                if ax.scroll(&w, way, *by) { Ok(()) } else { Err(Self::bg_err("Scrolling here")) }
            }
            Act::Type(t, soft) => self.type_beside(ax, t, *soft),
            Act::Key(k, n) => (0..*n).try_for_each(|_| self.key_beside(ax, k)),
            Act::Set(r, v) => self.set_beside(ax, r, v),
            Act::Window(what) => self.window_beside(ax, what),
        }
    }
    /// Opens a program without taking the front: one that is already open is
    /// simply worked in where it is; a new one is started behind (an old
    /// startup time, so the desktop keeps the person's window in front) and
    /// adopted through AT-SPI when its window appears.
    fn open_beside_wayland(&self, ax: &Ax, name: &str) -> Result<(), String> {
        let app = self.resolve_app(name).ok_or_else(|| format!("{name} is not installed"))?;
        if let Some((a, w)) = self.ax_app_window(ax, &app) {
            note!("beside: {} already open, working in it where it is", app.name);
            *self.front.borrow_mut() = Some((a, w));
            *self.field.borrow_mut() = None;
            return Ok(());
        }
        app.start_behind_in(&self.own_dirs)?;
        let until = Instant::now() + Duration::from_secs(12);
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(150));
            if let Some((a, w)) = self.ax_app_window(ax, &app) {
                note!("beside: {} opened behind", app.name);
                *self.front.borrow_mut() = Some((a, w));
                *self.field.borrow_mut() = None;
                std::thread::sleep(Duration::from_millis(300)); // it listens a moment after it can be seen
                return Ok(());
            }
        }
        Err(format!("{} does not open", app.name))
    }
    fn click_beside(&self, ax: &Ax, how: How, spot: &Spot) -> Result<(), String> {
        match spot {
            Spot::Row(r) => {
                let (n, _) = self.node(r.id).ok_or("I lost sight of that")?;
                if ax.gone(&n) {
                    return Err("That is gone".into());
                }
                if how == How::Click && r.role.ends_with("field") {
                    // chosen, not focused: GrabFocus would bring its window to
                    // the front and take the person's keyboard with it
                    *self.field.borrow_mut() = Some(n.clone());
                    if let Some(t) = ax.text_of(&n) {
                        ax.set_caret(&n, t.chars().count() as i32);
                    }
                    return Ok(());
                }
                if how == How::Show {
                    return Err(Self::bg_err("Hovering over it"));
                }
                let ok = match how {
                    How::Right => ax.press(&n, true),
                    How::Double => ax.press(&n, false) && (ax.gone(&n) || ax.press(&n, false)),
                    How::Click => ax.press(&n, false),
                    How::Show => false, // refused above
                };
                if ok {
                    if r.role.ends_with("field") {
                        *self.field.borrow_mut() = Some(n);
                    }
                    Ok(())
                } else {
                    Err(Self::bg_err(&format!("Pressing {}", r.name)))
                }
            }
            Spot::At(x, y) => {
                if how == How::Show {
                    return Err(Self::bg_err("Hovering over it"));
                }
                // found by looking: first the known things whose place holds
                // the point (smallest first), then a hit-test inside the
                // target window only, so the press can never land in the
                // person's covering window
                let known = self
                    .places
                    .borrow()
                    .iter()
                    .filter_map(|(n, r)| r.filter(|r| *x >= r.x && *x <= r.x + r.w && *y >= r.y && *y <= r.y + r.h).map(|r| (r.w * r.h, n.clone())))
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, n)| n)
                    .filter(|n| !ax.gone(n));
                if let Some(n) = known {
                    if ax.can_write(&n) && how == How::Click {
                        *self.field.borrow_mut() = Some(n);
                        return Ok(());
                    }
                    if ax.press(&n, how == How::Right) {
                        return Ok(());
                    }
                }
                let w = self.target_window().ok_or("I lost sight of that window")?;
                let mut n = ax.at_point(&w, *x, *y).ok_or_else(|| Self::bg_err("Pressing that place"))?;
                for _ in 0..5 {
                    if ax.usable(&n) {
                        break;
                    }
                    match ax.parent(&n) {
                        Some(p) if p != w => n = p,
                        _ => break,
                    }
                }
                if ax.can_write(&n) && how == How::Click {
                    *self.field.borrow_mut() = Some(n);
                    return Ok(());
                }
                if ax.press(&n, how == How::Right) {
                    Ok(())
                } else {
                    Err(Self::bg_err("Pressing that place"))
                }
            }
        }
    }
    fn type_beside(&self, ax: &Ax, t: &str, soft: bool) -> Result<(), String> {
        let n = self.field_node(ax)?;
        *self.field.borrow_mut() = Some(n.clone());
        if self.sel_all.replace(false) {
            // "select all" then typing replaces, as it would with a keyboard
            let first = t.split('\n').next().unwrap_or(t);
            if !ax.fill(&n, first) || !ax.text_of(&n).is_some_and(|a| a == first) {
                return Err(Self::bg_err("Filling this field"));
            }
            if t.contains('\n') && !soft {
                return self.key_beside(ax, "enter");
            }
            return Ok(());
        }
        if let Some((from, to)) = ax.selection(&n) {
            ax.delete_range(&n, from, to);
        }
        let lines: Vec<&str> = t.split('\n').collect();
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                if soft {
                    if !ax.insert_verified(&n, "\n") {
                        return Err(Self::bg_err("Filling this field"));
                    }
                } else {
                    self.key_beside(ax, "enter")?;
                }
            }
            if !line.is_empty() && !ax.insert_verified(&n, line) {
                return Err(Self::bg_err("Filling this field"));
            }
        }
        Ok(())
    }
    /// A key, done by its meaning instead of on the person's keyboard:
    /// enter activates the field, backspace deletes, arrows move the cursor,
    /// shortcuts press the button or menu item that does the same thing.
    fn key_beside(&self, ax: &Ax, k: &str) -> Result<(), String> {
        let window = self.target_window();
        let press_named = |names: &[&str]| window.as_ref().and_then(|w| ax.find_named(w, names)).is_some_and(|n| ax.press(&n, false));
        let menu = |path: &str| {
            let n = self.menus.borrow().as_ref().and_then(|m| m.walk.found.iter().find(|x| menu_name(&x.0) == path).map(|x| x.1.clone()));
            n.is_some_and(|n| ax.press(&n, false))
        };
        match k {
            "enter" => {
                if let Ok(n) = self.field_node(ax) {
                    if ax.press(&n, false) {
                        return Ok(());
                    }
                    // a writing field with no activate takes the new line itself
                    if ax.insert_verified(&n, "\n") {
                        return Ok(());
                    }
                }
                if press_named(&["ok", "search", "go", "send", "submit", "apply"]) {
                    return Ok(());
                }
                Err(Self::bg_err("Pressing Enter here"))
            }
            "shift+enter" => {
                let n = self.field_node(ax)?;
                if ax.insert_verified(&n, "\n") { Ok(()) } else { Err(Self::bg_err("A new line here")) }
            }
            "escape" => {
                if press_named(&["cancel", "close"]) {
                    Ok(())
                } else {
                    Err(Self::bg_err("Pressing Escape here"))
                }
            }
            "tab" | "shift+tab" => {
                // the next field becomes the one typing goes into; no focus moves
                let fields: Vec<Node> = self.places.borrow().iter().map(|(n, _)| n.clone()).filter(|n| ax.can_write(n)).collect();
                if fields.is_empty() {
                    return Err(Self::bg_err("Tabbing here"));
                }
                let now = self.field.borrow().clone().and_then(|f| fields.iter().position(|n| *n == f)).unwrap_or(0);
                let next = if k == "tab" { (now + 1) % fields.len() } else { (now + fields.len() - 1) % fields.len() };
                *self.field.borrow_mut() = Some(fields[next].clone());
                Ok(())
            }
            "backspace" | "delete" | "del" => {
                let n = self.field_node(ax)?;
                if let Some((from, to)) = ax.selection(&n) {
                    return if ax.delete_range(&n, from, to) { Ok(()) } else { Err(Self::bg_err("Deleting here")) };
                }
                let caret = ax.caret(&n);
                let (from, to) = if k == "backspace" { (caret - 1, caret) } else { (caret, caret + 1) };
                if caret < 0 || from < 0 || !ax.delete_range(&n, from, to) {
                    return Err(Self::bg_err("Deleting here"));
                }
                ax.set_caret(&n, from);
                Ok(())
            }
            "left" | "right" | "home" | "end" | "ctrl+left" | "ctrl+right" | "up" | "down" => {
                let n = self.field_node(ax)?;
                let text = ax.text_of(&n).unwrap_or_default();
                let len = text.chars().count() as i32;
                let caret = ax.caret(&n).clamp(0, len);
                let chars: Vec<char> = text.chars().collect();
                let at = match k {
                    "left" => caret - 1,
                    "right" => caret + 1,
                    "home" => chars[..caret as usize].iter().rposition(|c| *c == '\n').map_or(0, |i| i as i32 + 1),
                    "end" => chars[caret as usize..].iter().position(|c| *c == '\n').map_or(len, |i| caret + i as i32),
                    "ctrl+left" => chars[..caret as usize].iter().rposition(|c| c.is_whitespace()).map_or(0, |i| i as i32),
                    "ctrl+right" => chars[caret as usize..].iter().position(|c| c.is_whitespace()).map_or(len, |i| caret + i as i32 + 1),
                    _ => {
                        // up/down: the same place in the line above/below
                        let start = chars[..caret as usize].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
                        let column = caret as usize - start;
                        if k == "up" {
                            if start == 0 { caret } else {
                                let prev = chars[..start - 1].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
                                (prev + column.min(start - 1 - prev)) as i32
                            }
                        } else {
                            match chars[caret as usize..].iter().position(|c| *c == '\n') {
                                Some(i) => {
                                    let next = caret as usize + i + 1;
                                    let line = chars[next..].iter().position(|c| *c == '\n').map_or(len as usize, |j| next + j);
                                    (next + column).min(line) as i32
                                }
                                None => len,
                            }
                        }
                    }
                };
                if ax.set_caret(&n, at.clamp(0, len)) { Ok(()) } else { Err(Self::bg_err("Moving the cursor here")) }
            }
            "ctrl+a" => {
                let n = self.field_node(ax)?;
                let len = ax.text_of(&n).map_or(0, |t| t.chars().count() as i32);
                ax.select(&n, 0, len); // some programs refuse; typing still replaces
                self.sel_all.set(true);
                Ok(())
            }
            "ctrl+c" | "ctrl+x" => {
                let n = self.field_node(ax)?;
                let text = ax.text_of(&n).unwrap_or_default();
                let (from, to) = if self.sel_all.get() { (0, text.chars().count() as i32) } else { ax.selection(&n).ok_or("Nothing is selected to copy")? };
                let picked: String = text.chars().skip(from as usize).take((to - from) as usize).collect();
                clipboard_put(&picked)?;
                if k == "ctrl+x" {
                    ax.delete_range(&n, from, to);
                    self.sel_all.set(false);
                }
                Ok(())
            }
            "ctrl+v" => {
                let text = clipboard_get()?;
                self.type_beside(ax, &text, true)
            }
            "ctrl+s" if menu("file > save") || press_named(&["save"]) => Ok(()),
            "ctrl+f" | "ctrl+l" => {
                // the search/address field becomes the typing field
                let places = self.places.borrow();
                let found = places.iter().find(|(n, _)| {
                    let name = ax.names(n).to_lowercase();
                    ax.can_write(n) && (name.contains("search") || name.contains("address") || name.contains("url") || name.contains("find"))
                });
                match found {
                    Some((n, _)) => {
                        *self.field.borrow_mut() = Some(n.clone());
                        Ok(())
                    }
                    None => Err(Self::bg_err("Finding here")),
                }
            }
            "ctrl+t" if press_named(&["new tab"]) => Ok(()),
            "ctrl+r" | "f5" if press_named(&["reload", "refresh"]) => Ok(()),
            "alt+left" if press_named(&["back"]) => Ok(()),
            "alt+right" if press_named(&["forward"]) => Ok(()),
            "ctrl+b" if press_named(&["bold"]) => Ok(()),
            "ctrl+i" if press_named(&["italic"]) => Ok(()),
            "ctrl+tab" | "ctrl+shift+tab" => {
                let tabs = window.as_ref().map(|w| ax.tabs(w)).unwrap_or_default();
                if tabs.len() < 2 {
                    return Err(Self::bg_err("Switching tabs here"));
                }
                // the chosen tab is the one whose name the window carries
                let title = window.as_ref().map(|w| ax.names(w)).unwrap_or_default();
                let now = tabs.iter().position(|t| title.contains(&ax.names(t))).unwrap_or(0);
                let next = if k == "ctrl+tab" { (now + 1) % tabs.len() } else { (now + tabs.len() - 1) % tabs.len() };
                if ax.press(&tabs[next], false) { Ok(()) } else { Err(Self::bg_err("Switching tabs here")) }
            }
            _ if k.strip_prefix("ctrl+").is_some_and(|d| d.len() == 1 && d.as_bytes()[0].is_ascii_digit()) => {
                let want = k[5..].parse::<usize>().unwrap_or(0);
                let tabs = window.as_ref().map(|w| ax.tabs(w)).unwrap_or_default();
                let tab = tabs.get(want.saturating_sub(1)).or(tabs.last());
                match tab {
                    Some(t) if ax.press(t, false) => Ok(()),
                    _ => Err(Self::bg_err("Switching tabs here")),
                }
            }
            _ if k.chars().count() == 1 => self.type_beside(ax, k, true),
            "space" => self.type_beside(ax, " ", true),
            _ => Err(Self::bg_err(&format!("Pressing {k} here"))),
        }
    }
    fn set_beside(&self, ax: &Ax, r: &Row, v: &str) -> Result<(), String> {
        let (n, _) = self.node(r.id).ok_or("I lost sight of that")?;
        match r.role {
            "checkbox" => {
                if ax.checked(&n) == (v == "on") || ax.press(&n, false) {
                    Ok(())
                } else {
                    Err(Self::bg_err(&format!("Setting {}", r.name)))
                }
            }
            "slider" => {
                let to: f64 = v.trim_end_matches('%').trim().parse().map_err(|_| format!("{v} is not a number"))?;
                if ax.slide(&n, to) { Ok(()) } else { Err(Self::bg_err(&format!("Setting {}", r.name))) }
            }
            "dropdown" => {
                if let Some(c) = ax.below(&n, v) {
                    if ax.press(&c, false) {
                        return Ok(());
                    }
                }
                ax.press(&n, false);
                let until = Instant::now() + Duration::from_millis(1200);
                let window = self.target_window();
                while Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(60));
                    if let Some(c) = ax.below(&n, v).or_else(|| ax.below(window.as_ref()?, v)) {
                        return if ax.press(&c, false) { Ok(()) } else { Err(format!("{v} could not be chosen")) };
                    }
                }
                Err(format!("{} has no {v}", r.name))
            }
            _ => {
                *self.field.borrow_mut() = Some(n.clone());
                if ax.fill(&n, v) && ax.text_of(&n).is_some_and(|a| a == v) {
                    return Ok(());
                }
                self.sel_all.set(true);
                self.type_beside(ax, v, true)
            }
        }
    }
    fn window_beside(&self, ax: &Ax, what: &str) -> Result<(), String> {
        match what {
            "next" => {
                // work in the next window where it is; nothing comes to the front
                let all = ax.all_windows();
                if all.len() < 2 {
                    return Err("There is no other window".into());
                }
                let now = self.target_window();
                let i = all.iter().position(|(_, w, _)| Some(w) == now.as_ref()).unwrap_or(0);
                let (a, w, _) = &all[(i + 1) % all.len()];
                *self.front.borrow_mut() = Some((a.clone(), w.clone()));
                *self.field.borrow_mut() = None;
                Ok(())
            }
            "minimize" | "close" => {
                let w = self.target_window().ok_or("I lost sight of that window")?;
                let name = if what == "minimize" { "minimize" } else { "close" };
                match ax.find_named(&w, &[name]) {
                    Some(n) if ax.press(&n, false) => Ok(()),
                    _ => Err(Self::bg_err(&format!("{} this window", if what == "minimize" { "Minimizing" } else { "Closing" }))),
                }
            }
            _ => Err(Self::bg_err("Arranging this window")),
        }
    }

    /// Is a text field verified to hold the keyboard right now? The
    /// remembered field first, then every place from the last screen
    /// read (address bar, search box), then a search of the front
    /// window. Only then may a select-all chord be sent.
    fn select_all_verified(&self, ax: &Ax) -> bool {
        if self.field.borrow().as_ref().is_some_and(|n| ax.verified_field(n)) {
            return true;
        }
        let places: Vec<Node> = self.places.borrow().iter().map(|p| p.0.clone()).collect();
        if ax.focused_among(&places) {
            return true;
        }
        self.front.borrow().as_ref().is_some_and(|f| ax.focused_editable(&f.1).is_some())
    }
    /// Collapses a page selection an earlier step may have left blue:
    /// Escape, then an arrow pair that cancels out. Only called when no
    /// text field has the keyboard, so no caret is moved.
    fn clear_page_selection(&self) {
        let _ = self.there(|h| h.press("escape").and_then(|_| h.press("right")).and_then(|_| h.press("left")));
    }
    fn set(&self, ax: &Ax, r: &Row, v: &str) -> Result<(), String> {
        let (n, _) = self.node(r.id).ok_or("I lost sight of that")?;
        match r.role {
            "checkbox" => {
                if ax.checked(&n) == (v == "on") || ax.press(&n, false) {
                    return Ok(());
                }
                let p = self.place(&Spot::Row(r.clone()))?;
                self.there(|h| h.click(How::Click, p))
            }
            "slider" => {
                let to: f64 = v.trim_end_matches('%').trim().parse().map_err(|_| format!("{v} is not a number"))?;
                if ax.slide(&n, to) {
                    return Ok(());
                }
                let a = self.rect(r.id).ok_or("I can't tell where that is")?;
                self.there(|h| h.click(How::Click, (a.x + a.w * to.clamp(1.0, 99.0) / 100.0, a.middle().1)))
            }
            "dropdown" => {
                if let Some(c) = ax.below(&n, v) {
                    if ax.press(&c, false) {
                        return Ok(());
                    }
                }
                ax.press(&n, false);
                let until = Instant::now() + Duration::from_millis(1200);
                let window = self.front.borrow().as_ref().map(|f| f.1.clone());
                while Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(60));
                    if let Some(c) = ax.below(&n, v).or_else(|| ax.below(window.as_ref()?, v)) {
                        return if ax.press(&c, false) { Ok(()) } else { Err(format!("{v} could not be chosen")) };
                    }
                }
                let _ = self.there(|h| h.press("escape"));
                Err(format!("{} has no {v}", r.name))
            }
            _ => {
                if ax.fill(&n, v) {
                    return Ok(());
                }
                // Ctrl+A only once this very field is verified focused
                // (role + editable + focused). GrabFocus saying true, or
                // a click that landed on the page, used to be enough —
                // and the chord then selected the whole page blue while
                // the typed text went nowhere. Focus, verify; click,
                // verify again; if neither verifies, select nothing.
                let verified = |ax: &Ax| {
                    let until = Instant::now() + Duration::from_millis(400);
                    loop {
                        if ax.verified_field(&n) {
                            return true;
                        }
                        if Instant::now() >= until {
                            return false;
                        }
                        std::thread::sleep(Duration::from_millis(40));
                    }
                };
                ax.focus(&n);
                if !verified(ax) {
                    let p = self.place(&Spot::Row(r.clone()))?;
                    self.there(|h| h.click(How::Click, p))?;
                    ax.focus(&n);
                    if !verified(ax) {
                        self.clear_page_selection();
                        return Err(format!("I could not focus {}, so I selected nothing", r.name));
                    }
                }
                *self.field.borrow_mut() = Some(n.clone());
                self.there(|h| {
                    h.press("ctrl+a")?;
                    if v.is_empty() {
                        h.press("delete")
                    } else {
                        h.write(v, false)
                    }
                })
            }
        }
    }
    /// Waits until the window in front stays the same for a moment.
    /// `go`: false as soon as the person stopped everything.
    pub fn settle(&self, go: &dyn Fn() -> bool) {
        self.heal_ax();
        let ax_ref = self.ax.borrow();
        let Ok(ax) = ax_ref.as_ref() else { return };
        self.wait_for_opened(go);
        let sign = || if self.is_beside() { self.same() } else { self.ahead(ax) }.map(|(_, w)| (ax.sign(&w), w));
        let until = Instant::now() + Duration::from_millis(3000);
        std::thread::sleep(Duration::from_millis(180));
        let mut old = sign();
        while Instant::now() < until && go() {
            std::thread::sleep(Duration::from_millis(120));
            let new = sign();
            if new.is_some() && new == old {
                break;
            }
            old = new;
        }
        self.note();
    }
}

/// Mouse and keyboard.
#[derive(Clone, Copy)]
enum Hands<'a> {
    X(&'a X, (f64, f64)),
    Portal(&'a Portal, (f64, f64)),
}
impl Hands<'_> {
    fn go(self, (x, y): (f64, f64)) -> Result<(), String> {
        match self {
            Hands::X(h, at) => h.go(x + at.0, y + at.1),
            Hands::Portal(h, at) => h.go(x + at.0, y + at.1),
        }
    }
    fn button(self, right: bool, down: bool) -> Result<(), String> {
        match self {
            Hands::X(h, _) => h.button(if right { 3 } else { 1 }, down),
            Hands::Portal(h, _) => h.button(right, down),
        }
    }
    fn click(self, how: How, p: (f64, f64)) -> Result<(), String> {
        let back = if let Hands::X(h, _) = self { h.pointer() } else { None };
        let beside = matches!(self, Hands::X(h, _) if h.is_beside());
        let r = (|| -> Result<(), String> {
            self.go(p)?;
            for _ in 0..if how == How::Double { 2 } else { 1 } {
                self.button(how == How::Right, true)?;
                self.button(how == How::Right, false)?;
            }
            // the person's pointer goes back to where it was, unless a menu is open under it
            if let (Hands::X(h, _), Some((x, y)), false) = (self, back, how == How::Right) {
                std::thread::sleep(Duration::from_millis(40));
                if beside { h.park()? } else { h.go(x, y)? }
            }
            Ok(())
        })();
        if r.is_err() {
            if let Hands::X(h, _) = self {
                h.release_held();
            }
        }
        r
    }
    fn drag(self, a: (f64, f64), b: (f64, f64)) -> Result<(), String> {
        if let Hands::X(h, (ax, ay)) = self {
            return h.drag((a.0 + ax, a.1 + ay), (b.0 + ax, b.1 + ay), 1, Duration::from_millis(320));
        }
        let r = (|| -> Result<(), String> {
            self.go(a)?;
            self.button(false, true)?;
            std::thread::sleep(Duration::from_millis(120));
            let steps = 20;
            let start = std::time::Instant::now();
            let span = Duration::from_millis(320);
            for i in 1..=steps {
                let due = start + span.mul_f64(i as f64 / steps as f64);
                let now = std::time::Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                }
                let k = i as f64 / steps as f64;
                self.go((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k))?;
            }
            std::thread::sleep(Duration::from_millis(150));
            self.button(false, false)
        })();
        r
    }
    fn scroll(self, way: &str, by: u32, middle: Option<(f64, f64)>) -> Result<(), String> {
        match self {
            Hands::X(h, _) => {
                let back = h.pointer();
                let r = (|| -> Result<(), String> {
                    if let Some(m) = middle {
                        self.go(m)?;
                    }
                    let b = match way { "up" => 4, "down" => 5, "left" => 6, _ => 7 };
                    for _ in 0..by {
                        h.button(b, true)?;
                        h.button(b, false)?;
                    }
                    if h.is_beside() {
                        return h.park();
                    }
                    back.map_or(Ok(()), |(x, y)| h.go(x, y))
                })();
                if r.is_err() {
                    h.release_held();
                }
                r
            }
            Hands::Portal(h, _) => h.wheel(matches!(way, "left" | "right"), if matches!(way, "up" | "left") { -(by as i32) } else { by as i32 }),
        }
    }
    fn press(self, k: &str) -> Result<(), String> {
        let (hold, main) = keys::combination(k).ok_or(format!("I don't know the key {k}"))?;
        match self {
            Hands::X(h, _) => h.press(&hold, main),
            Hands::Portal(h, _) => h.press(&hold, main),
        }
    }
    fn write(self, t: &str, soft: bool) -> Result<(), String> {
        match self {
            Hands::X(h, _) => h.write(t, soft),
            Hands::Portal(h, _) => t.chars().try_for_each(|c| h.press(if c == '\n' && soft { &[keys::SHIFT] } else { &[] }, keys::of_char(c))),
        }
    }
}


/// The clipboard, through the X11 side of the desktop (Mutter keeps it in
/// step with Wayland's). It needs no focus and moves no pointer, which is
/// what copy/paste in the background can honestly use; wl-copy would need
/// the keyboard focus that background work must not take.
fn clipboard_put(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut child = std::process::Command::new("xclip")
        .args(["-selection", "clipboard", "-i"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|_| Linux::bg_err("Copying here"))?;
    child.stdin.take().ok_or("Copying did not work")?.write_all(text.as_bytes()).map_err(|_| "Copying did not work".to_string())?;
    std::thread::sleep(Duration::from_millis(80)); // xclip forks and holds the selection
    Ok(())
}
fn clipboard_get() -> Result<String, String> {
    let out = std::process::Command::new("xclip")
        .args(["-selection", "clipboard", "-o"])
        .output()
        .map_err(|_| Linux::bg_err("Pasting here"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err("There is nothing to paste".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_glass_mask_is_smooth_without_vertical_lines() {
        // A noisy, striped row above the window must not become vertical
        // streaks through the glass: smooth_cover blends and blurs it.
        let (w, h) = (80, 40);
        let mut rgb = vec![0u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let v = if y == 9 { ((x % 2) * 255) as u8 } else { 120 };
                let i = (y * w + x) * 3;
                rgb[i] = v; rgb[i + 1] = v; rgb[i + 2] = v;
            }
        }
        let original = rgb.clone();
        smooth_cover(&mut rgb, w, h, 10, 10, 70, 30, &original);
        // Filled rows are horizontally smooth (no 0/255 alternation/seam).
        for y in 10..30 {
            let max_step = (10..69).map(|x| {
                let a = rgb[(y * w + x) * 3] as i32;
                let b = rgb[(y * w + x + 1) * 3] as i32;
                (a - b).abs()
            }).max().unwrap_or(0);
            assert!(max_step <= 3, "row {y} still has a seam/line jump {max_step}");
        }
        // And vertical blending is gradual, not one smeared row copied down.
        let top = rgb[(10 * w + 40) * 3] as i32;
        let bottom = rgb[(29 * w + 40) * 3] as i32;
        let mid = rgb[(20 * w + 40) * 3] as i32;
        assert!((mid - (top + bottom) / 2).abs() <= 4, "{top} {mid} {bottom}");
    }

    #[test]
    fn select_all_chord_is_recognised() {
        assert!(["ctrl+a", "cmd+a", "Ctrl+A", "control + a", "selectall"].iter().all(|k| is_select_all(k)));
        assert!(["ctrl+l", "ctrl+t", "ctrl+shift+a", "a", "alt+a"].iter().all(|k| !is_select_all(k)));
    }
    #[test]
    fn app_choices_come_only_from_entries_and_keep_entries_complete() {
        let entry = |id: &str, name: &str, running: bool, windows: usize| AppEntry {
            id: id.into(),
            names: vec![name.into()],
            launch: format!("/tmp/{id}.desktop"),
            source: "local".into(),
            running,
            windows,
            ..Default::default()
        };
        let entries = vec![
            entry("org.invented.alpha", "Invented Alpha", true, 2),
            entry("org.invented.beta", "Invented Beta", false, 0),
            entry("org.invented.gamma", "Invented Gamma", false, 0),
        ];
        let (apps, all) = app_name_lists(&entries, "Invented Beta");
        assert_eq!(apps[0], "Invented Beta");
        assert!(apps.contains(&"Invented Alpha".to_string()));
        assert!(apps.contains(&"Invented Gamma".to_string()));
        assert_eq!(apps.len(), 3);
        assert_eq!(all.len(), entries.len());
        assert!(apps.iter().all(|name| entries.iter().any(|e| e.names.iter().any(|n| n == name))));
        // No fabricated common list, and the model list stays bounded while
        // all_apps keeps every installed entry discoverable.
        let many: Vec<AppEntry> = (0..APP_CHOICES_BUDGET + 10)
            .map(|i| entry(&format!("org.invented.item{i}"), &format!("Invented Item {i}"), i == APP_CHOICES_BUDGET + 5, 1))
            .collect();
        let (apps, all) = app_name_lists(&many, "");
        assert_eq!(apps.len(), APP_CHOICES_BUDGET);
        assert_eq!(all.len(), many.len());
        assert!(apps[0].contains(&format!("Invented Item {}", APP_CHOICES_BUDGET + 5)));
    }
    #[test]
    fn the_person_keeps_their_window() {
        // 1: the person's, 2: where Swooplet works, 3: another one of theirs, 9: the program that opens
        let mut b = Beside { on: true, busy: true, chain: vec![2], known: vec![1, 2, 3], person: Some(1), ..Default::default() };
        assert_eq!(b.front_is(1, Some(1), false), None);
        assert_eq!(b.front_is(2, Some(1), true), Some(1), "only the window manager believes that they went there");
        assert_eq!((b.front_is(3, Some(3), false), b.person), (None, Some(3)), "they went to another window");
        assert_eq!((b.front_is(2, Some(2), false), b.person), (None, Some(2)), "they came to where Swooplet works");
        // a program opens and takes the front before Swooplet knows its window
        (b.person, b.waiting) = (Some(1), Some(vec![1, 2, 3]));
        for typing in [Some(9), Some(1), None] {
            assert_eq!((b.front_is(9, typing, false), b.person), (Some(1), Some(1)), "nobody went there: {typing:?}");
        }
        assert_eq!((b.front_is(3, Some(3), false), b.person), (None, Some(3)), "they may go elsewhere in the meantime");
        // then Swooplet works in it; it may come to the front once more
        (b.chain, b.known, b.waiting, b.opened) = (vec![9], vec![1, 2, 3, 9], None, Some(9));
        assert_eq!(b.front_is(9, Some(9), false), Some(3));
        b.put_back = vec![(9, Instant::now() - Duration::from_secs(3))];
        assert_eq!((b.front_is(9, Some(9), false), b.person), (None, Some(9)), "much later it was the person");
    }
}
