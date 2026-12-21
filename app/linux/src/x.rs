// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-FileCopyrightText: 2026 kareem-g
// SPDX-License-Identifier: Apache-2.0 AND PolyForm-Noncommercial-1.0.0
//! X11: mouse, keyboard, windows and pictures of the screen. Needs no permission.
//! Desktop geometry/transforms, cursor-composited capture, topmost-window
//! checks and held-input cleanup follow NVIDIA NOCA's Linux visual adapter
//! (controllers/computer_controller/platforms/linux/{x11,visual}.py).
use crate::keys;
use crate::picture::Picture;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};
use swooplet_brain::run::Rect;
use x11rb::connection::Connection;
use x11rb::protocol::composite::ConnectionExt as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ChangeMode, ConnectionExt as _, HierarchyChange, HierarchyChangeData, HierarchyChangeDataAddMaster, HierarchyChangeDataRemoveMaster};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{self, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, EventMask, CreateWindowAux, ImageFormat, InputFocus, KeyButMask, MapState, ModMask, NotifyDetail, NotifyMode, PropMode, Window, WindowClass};
use x11rb::protocol::xfixes::ConnectionExt as _;
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW, _NET_CLIENT_LIST_STACKING, _NET_WM_PID, _NET_WM_NAME, _NET_WM_STATE, _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_STATE_MAXIMIZED_HORZ, _NET_WM_STATE_HIDDEN, _NET_CLOSE_WINDOW,
        _NET_MOVERESIZE_WINDOW, _NET_WORKAREA, _NET_FRAME_EXTENTS, _GTK_FRAME_EXTENTS, WM_CHANGE_STATE, _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_DOCK, _NET_WM_WINDOW_TYPE_DESKTOP, _NET_WM_USER_TIME, _NET_WM_USER_TIME_WINDOW, _SWOOPLET_CLOCK,
    }
}
#[derive(Default)]
struct Keys {
    /// key number and whether shift is needed
    known: HashMap<u32, (u8, bool)>,
    /// keys of the keyboard that do nothing: they can stand for any letter
    free: Vec<u8>,
    borrowed: Vec<u8>,
    per: u8,
}
/// Swooplet's own mouse pointer and keyboard, beside the person's.
struct Second {
    /// everything sent through this connection comes from the second pair
    c: RustConnection,
    keyboard: u16,
}
const SECOND: &str = "Swooplet";
/// Does an X server answer at all? On X11 that is the screen Swooplet looks at.
pub fn sees() -> bool {
    RustConnection::connect(None).is_ok()
}
/// Does the X server allow Swooplet's hands (the XTEST extension)?
pub fn hands() -> bool {
    match RustConnection::connect(None) {
        Ok((c, _)) => c.xtest_get_version(2, 2).ok().and_then(|r| r.reply().ok()).is_some(),
        Err(_) => false,
    }
}
/// Takes second pointers away that an earlier Swooplet left behind. Also call it when the app ends.
pub fn tidy_up() {
    let _: R<()> = (|| {
        let (c, _) = RustConnection::connect(None)?;
        c.xinput_xi_query_version(2, 2)?.reply()?;
        for (id, _) in seconds(&c)? {
            let data = HierarchyChangeData::RemoveMaster(HierarchyChangeDataRemoveMaster { deviceid: id, return_mode: ChangeMode::FLOAT, return_pointer: 2, return_keyboard: 3 });
            c.xinput_xi_change_hierarchy(&[HierarchyChange { len: 3, data }])?.check()?;
        }
        Ok(())
    })();
}
/// Second pointers and the keyboards that belong to them.
fn seconds(c: &RustConnection) -> R<Vec<(u16, u16)>> {
    let all = c.xinput_xi_query_device(xinput::Device::ALL_MASTER)?.reply()?.infos;
    Ok(all.into_iter().filter(|d| d.type_ == xinput::DeviceType::MASTER_POINTER && d.name.starts_with(SECOND.as_bytes())).map(|d| (d.deviceid, d.attachment)).collect())
}
/// Keeps a program that is just starting from taking the keyboard, until this is dropped.
pub struct Quiet(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
impl Drop for Quiet {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        let _ = self.1.take().map(|t| t.join());
    }
}
/// Marks the windows of the program that calls itself like this in the moment they are made, before they are shown.
/// The rules for Linux desktops say: a new window with the user time 0 does not get the keyboard.
pub fn quietly(is: impl Fn(&str) -> bool + Send + 'static) -> Option<Quiet> {
    let (c, n) = RustConnection::connect(None).ok()?;
    let (root, mask) = (c.setup().roots[n].root, c.setup().resource_id_mask);
    let a = Atoms::new(&c).ok()?.reply().ok()?;
    c.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY)).ok()?.check().ok()?;
    // Whoever has a real window already is not meant. Anything else on the screen does not count: it can belong to a program that is
    // just ending, and the next one to start gets its numbers.
    let open = c.get_property(false, root, a._NET_CLIENT_LIST_STACKING, AtomEnum::WINDOW, 0, 4096).ok()?.reply().ok()?;
    let old: Vec<u32> = open.value32().into_iter().flatten().map(|w| w & !mask).collect();
    let stop = Arc::new(AtomicBool::new(false));
    let end = stop.clone();
    let work = std::thread::spawn(move || {
        let mark = |w: Window| {
            let _ = c.change_property32(PropMode::REPLACE, w, a._NET_WM_USER_TIME, AtomEnum::CARDINAL, &[0]).map(|r| r.ignore_error());
            let _ = c.flush();
        };
        let mut fresh: Vec<(Window, Option<Window>)> = vec![]; // not shown yet, and the second window in which some programs keep their time
        while !end.load(Ordering::Relaxed) {
            loop {
                match c.poll_for_event() {
                    Ok(Some(Event::CreateNotify(e))) if e.parent == root && !e.override_redirect && !old.contains(&(e.window & !mask)) => {
                        mark(e.window);
                        crate::note!("marked {:x}", e.window);
                        fresh.push((e.window, None));
                    }
                    Ok(Some(Event::MapNotify(e))) => fresh.retain(|f| f.0 != e.window),
                    Ok(Some(Event::ReparentNotify(e))) => fresh.retain(|f| f.0 != e.window),
                    Ok(Some(Event::DestroyNotify(e))) => fresh.retain(|f| f.0 != e.window),
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => return,
                }
            }
            fresh.retain_mut(|(w, time)| {
                let read = |p: u32, kind: AtomEnum| c.get_property(false, *w, p, kind, 0, 256).ok().and_then(|r| r.reply().ok());
                let class = read(AtomEnum::WM_CLASS.into(), AtomEnum::STRING).map(|r| r.value).unwrap_or_default();
                if !class.is_empty() && !class.split(|b| *b == 0).any(|n| is(&String::from_utf8_lossy(n))) {
                    // the person started another program in the same moment: that one may have the keyboard
                    crate::note!("not marked {w:x}: {}", String::from_utf8_lossy(&class));
                    for w in [Some(*w), *time].into_iter().flatten() {
                        let _ = c.delete_property(w, a._NET_WM_USER_TIME).map(|r| r.ignore_error());
                    }
                    let _ = c.flush();
                    return false;
                }
                if time.is_none() {
                    *time = read(a._NET_WM_USER_TIME_WINDOW, AtomEnum::WINDOW).and_then(|r| r.value32().and_then(|mut v| v.next()));
                    time.iter().for_each(|t| mark(*t));
                }
                true
            });
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    Some(Quiet(stop, Some(work)))
}
/// Where the person is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seen {
    /// the window in front, unless that is Swooplet's own popup
    pub now: Option<Window>,
    /// the windows they were in, the last one first
    pub last: Vec<Window>,
}
impl Seen {
    fn add(&mut self, now: Option<Window>) {
        self.now = now;
        if let Some(w) = now {
            self.last.retain(|o| *o != w);
            self.last.insert(0, w);
            self.last.truncate(8);
        }
    }
}
static SEEN: Mutex<Seen> = Mutex::new(Seen { now: None, last: vec![] });
/// Where the person is at this moment. Ask when a command is given: a second later they may be in another window.
pub fn seen() -> Seen {
    SEEN.lock().unwrap().clone()
}
/// Follows the person from window to window.
pub fn follow() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::thread::spawn(|| {
            let _: R<()> = (|| {
                let x = X::new()?;
                x.c.change_window_attributes(x.root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))?.check()?;
                loop {
                    let now = x.front().filter(|w| !x.is_place(*w));
                    SEEN.lock().unwrap().add(now);
                    while !matches!(x.c.wait_for_event()?, Event::PropertyNotify(e) if e.atom == x.a._NET_ACTIVE_WINDOW) {}
                }
            })();
        });
    });
}
pub struct X {
    c: RustConnection,
    second: RefCell<Option<Second>>,
    /// use the second pair now
    beside: Cell<bool>,
    root: Window,
    a: Atoms,
    keys: RefCell<Keys>,
    xkb: bool,
    /// its own line, and a window that nobody sees: only for asking what time it is
    clock: Option<(RustConnection, Window)>,
    /// buttons and key codes this connection pressed and has not released yet
    held_buttons: RefCell<Vec<u8>>,
    held_keys: RefCell<Vec<u8>>,
}
type R<T> = Result<T, Box<dyn std::error::Error>>;
fn say<T>(r: R<T>) -> Result<T, String> {
    r.map_err(|e| format!("The screen does not answer: {e}"))
}
const MESSAGE: EventMask = EventMask::SUBSTRUCTURE_NOTIFY;

fn clock() -> R<(RustConnection, Window)> {
    let (c, n) = RustConnection::connect(None)?;
    let (w, root) = (c.generate_id()?, c.setup().roots[n].root);
    c.create_window(0, w, root, -9, -9, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE))?.check()?;
    Ok((c, w))
}
/// Turns RandR monitors (raw root coordinates) into primary-relative desktop
/// geometry. An output left of or above the primary gets a negative origin;
/// the primary display becomes (0, 0, w, h).
fn desktop_geometry(raw: &[(String, bool, f64, f64, f64, f64)], root_w: f64, root_h: f64) -> ScreenGeometry {
    let primary_idx = raw.iter().position(|m| m.1).unwrap_or(0);
    let (px, py) = (raw[primary_idx].2, raw[primary_idx].3);
    let displays: Vec<Display> = raw
        .iter()
        .enumerate()
        .map(|(i, (name, _, x, y, w, h))| Display {
            name: name.clone(),
            bounds: Rect { x: x - px, y: y - py, w: *w, h: *h },
            primary: i == primary_idx,
        })
        .collect();
    let left = displays.iter().map(|d| d.bounds.x).fold(f64::INFINITY, f64::min);
    let top = displays.iter().map(|d| d.bounds.y).fold(f64::INFINITY, f64::min);
    let right = displays.iter().map(|d| d.bounds.x + d.bounds.w).fold(f64::NEG_INFINITY, f64::max);
    let bottom = displays.iter().map(|d| d.bounds.y + d.bounds.h).fold(f64::NEG_INFINITY, f64::max);
    let (pw, ph) = (raw[primary_idx].4, raw[primary_idx].5);
    ScreenGeometry {
        primary: Rect { x: 0.0, y: 0.0, w: pw, h: ph },
        displays,
        virtual_bounds: Rect { x: left, y: top, w: right - left, h: bottom - top },
        root_bounds: Rect { x: -px, y: -py, w: root_w, h: root_h },
        primary_origin: (px, py),
    }
}
/// One physical display in primary-relative desktop coordinates. An output
/// left of or above the primary display has a negative origin.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub name: String,
    pub bounds: Rect,
    pub primary: bool,
}
/// RandR geometry mapped into NOCA's desktop coordinates: (0, 0) is the
/// primary display's top-left; raw root coordinates stay internal.
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenGeometry {
    /// primary display bounds in desktop coordinates: always (0, 0, w, h)
    pub primary: Rect,
    pub displays: Vec<Display>,
    pub virtual_bounds: Rect,
    /// the whole X root in desktop coordinates (may start negative)
    pub root_bounds: Rect,
    /// raw root coordinate of the primary display's top-left
    pub primary_origin: (f64, f64),
}
impl ScreenGeometry {
    pub fn root_to_desktop(&self, x: f64, y: f64) -> (f64, f64) {
        (x - self.primary_origin.0, y - self.primary_origin.1)
    }
    pub fn desktop_to_root(&self, x: f64, y: f64) -> (f64, f64) {
        (x + self.primary_origin.0, y + self.primary_origin.1)
    }
}
impl X {
    pub fn new() -> Result<X, String> {
        say((|| {
            let (c, n) = RustConnection::connect(None)?;
            let root = c.setup().roots[n].root;
            let a = Atoms::new(&c)?.reply()?;
            c.xtest_get_version(2, 2)?.reply()?;
            let xkb = c.xkb_use_extension(1, 0)?.reply().is_ok_and(|r| r.supported);
            let x = X { c, second: RefCell::default(), beside: Cell::new(false), root, a, keys: RefCell::default(), xkb, clock: clock().ok(), held_buttons: RefCell::default(), held_keys: RefCell::default() };
            x.learn_keys()?;
            Ok(x)
        })())
    }
    fn numbers(&self, w: Window, what: u32) -> Vec<u32> {
        let r = self.c.get_property(false, w, what, AtomEnum::ANY, 0, 4096).ok().and_then(|r| r.reply().ok());
        r.and_then(|r| r.value32().map(|v| v.collect())).unwrap_or_default()
    }
    fn tell(&self, w: Window, what: u32, data: [u32; 5]) -> R<()> {
        self.c.send_event(false, self.root, MESSAGE | EventMask::SUBSTRUCTURE_REDIRECT, ClientMessageEvent::new(32, w, what, data))?;
        self.c.flush()?;
        Ok(())
    }

    // ---------- windows ----------

    /// RandR monitor geometry in primary-relative desktop coordinates,
    /// including displays with a negative origin left of or above the primary.
    pub fn geometry(&self) -> ScreenGeometry {
        let root = self.c.setup().roots[0].clone();
        let (root_w, root_h) = (root.width_in_pixels as f64, root.height_in_pixels as f64);
        let fallback = || ScreenGeometry {
            primary: Rect { x: 0.0, y: 0.0, w: root_w, h: root_h },
            displays: vec![Display { name: "screen".into(), bounds: Rect { x: 0.0, y: 0.0, w: root_w, h: root_h }, primary: true }],
            virtual_bounds: Rect { x: 0.0, y: 0.0, w: root_w, h: root_h },
            root_bounds: Rect { x: 0.0, y: 0.0, w: root_w, h: root_h },
            primary_origin: (0.0, 0.0),
        };
        let Ok(cookie) = self.c.randr_get_monitors(self.root, true) else { return fallback() };
        let Ok(reply) = cookie.reply() else { return fallback() };
        let raw: Vec<(String, bool, f64, f64, f64, f64)> = reply
            .monitors
            .iter()
            .filter(|m| m.width > 0 && m.height > 0)
            .enumerate()
            .map(|(i, m)| {
                let name = self.c.get_atom_name(m.name).ok().and_then(|c| c.reply().ok()).map(|r| String::from_utf8_lossy(&r.name).into_owned()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| format!("display-{i}"));
                (name, m.primary, m.x as f64, m.y as f64, m.width as f64, m.height as f64)
            })
            .collect();
        if raw.is_empty() {
            return fallback();
        }
        desktop_geometry(&raw, root_w, root_h)
    }
    /// The primary display, in desktop coordinates.
    pub fn area(&self) -> Rect {
        self.geometry().primary
    }
    /// Every display the desktop reports, primary flag and negative origins included.
    pub fn displays(&self) -> Vec<Display> {
        self.geometry().displays
    }
    /// The window the desktop says has the keyboard, also when it is Swooplet's own.
    pub fn active(&self) -> Option<Window> {
        self.numbers(self.root, self.a._NET_ACTIVE_WINDOW).into_iter().next().filter(|w| *w != 0)
    }
    /// The client window that really owns X input focus: climb parents until
    /// reaching a window in the EWMH client list, like NOCA's focus preflight.
    pub fn focus_owner(&self) -> Option<Window> {
        let focus = self.c.get_input_focus().ok()?.reply().ok()?.focus;
        let clients = self.numbers(self.root, self.a._NET_CLIENT_LIST_STACKING);
        let mut w = focus;
        let mut seen = Vec::new();
        while w != 0 && w != self.root && !seen.contains(&w) {
            if clients.contains(&w) {
                return Some(w);
            }
            seen.push(w);
            let parent = self.c.query_tree(w).ok()?.reply().ok()?.parent;
            if parent == w {
                break;
            }
            w = parent;
        }
        None
    }
    /// The window in front, if it belongs to another program.
    pub fn front(&self) -> Option<Window> {
        let w = self.active()?;
        (self.pid(w) != Some(std::process::id())).then_some(w)
    }
    /// A window that is active, owns focus, is mapped and not minimized.
    pub fn focused_window(&self) -> Option<Window> {
        let active = self.active()?;
        if self.focus_owner() != Some(active) || self.pid(active) == Some(std::process::id()) {
            return None;
        }
        let viewable = self.c.get_window_attributes(active).ok()?.reply().ok().is_some_and(|a| a.map_state == MapState::VIEWABLE);
        (viewable && !self.is_hidden(active)).then_some(active)
    }
    /// All windows of other programs, the topmost one last. Panels and the desktop are not windows to work in.
    pub fn windows(&self) -> Vec<Window> {
        let me = Some(std::process::id());
        self.numbers(self.root, self.a._NET_CLIENT_LIST_STACKING).into_iter().filter(|&w| self.pid(w) != me && !self.is_place(w)).collect()
    }
    /// a panel or the desktop
    fn is_place(&self, w: Window) -> bool {
        let a = &self.a;
        self.numbers(w, a._NET_WM_WINDOW_TYPE).iter().any(|t| [a._NET_WM_WINDOW_TYPE_DOCK, a._NET_WM_WINDOW_TYPE_DESKTOP].contains(t))
    }
    pub fn title(&self, w: Window) -> String {
        let r = self.c.get_property(false, w, self.a._NET_WM_NAME, AtomEnum::ANY, 0, 1024).ok().and_then(|r| r.reply().ok());
        r.map(|r| String::from_utf8_lossy(&r.value).into_owned()).unwrap_or_default()
    }
    /// The frame that the window manager put around a window.
    fn frame(&self, mut w: Window) -> Option<Window> {
        for _ in 0..12 {
            let up = self.c.query_tree(w).ok()?.reply().ok()?.parent;
            if up == self.root || up == 0 {
                return Some(w);
            }
            w = up;
        }
        None
    }
    fn is_viewable(&self, w: Window) -> bool {
        self.c.get_window_attributes(w).ok().and_then(|c| c.reply().ok()).is_some_and(|a| a.map_state == MapState::VIEWABLE)
    }
    fn is_hidden(&self, w: Window) -> bool {
        self.numbers(w, self.a._NET_WM_STATE).contains(&self.a._NET_WM_STATE_HIDDEN)
    }
    /// NOCA client bounds in desktop coordinates, without shadow/decorations.
    fn client_rect(&self, w: Window) -> Option<Rect> {
        let g = self.c.get_geometry(w).ok()?.reply().ok()?;
        let at = self.c.translate_coordinates(w, self.root, 0, 0).ok()?.reply().ok()?;
        let geo = self.geometry();
        let (x, y) = geo.root_to_desktop(at.dst_x as f64, at.dst_y as f64);
        Some(Rect { x, y, w: g.width as f64, h: g.height as f64 })
    }
    /// The topmost visible, non-minimized window at a desktop point, resolved
    /// from EWMH stacking order instead of hit-testing one child window.
    pub fn top_at(&self, x: f64, y: f64) -> Option<Window> {
        for w in self.windows().into_iter().rev() {
            if !self.is_viewable(w) || self.is_hidden(w) {
                continue;
            }
            if let Some(r) = self.client_rect(w) {
                if x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h {
                    return Some(w);
                }
            }
        }
        None
    }
    /// Is another program's window really on top at this place (desktop coords)?
    pub fn covered(&self, w: Window, x: f64, y: f64) -> bool {
        self.top_at(x, y).is_some_and(|top| top != w)
    }
    /// The process that a window belongs to.
    pub fn pid(&self, w: Window) -> Option<u32> {
        self.numbers(w, self.a._NET_WM_PID).first().copied()
    }
    /// Where the visible window begins, without its shadow, in desktop coordinates.
    pub fn rect(&self, w: Window) -> Option<Rect> {
        let g = self.c.get_geometry(w).ok()?.reply().ok()?;
        let at = self.c.translate_coordinates(w, self.root, 0, 0).ok()?.reply().ok()?;
        let s = self.numbers(w, self.a._GTK_FRAME_EXTENTS);
        let s: Vec<f64> = if s.len() == 4 { s.into_iter().map(f64::from).collect() } else { vec![0.0; 4] };
        let geo = self.geometry();
        let (x, y) = geo.root_to_desktop(at.dst_x as f64 + s[0], at.dst_y as f64 + s[2]);
        Some(Rect { x, y, w: (g.width as f64 - s[0] - s[1]).max(0.0), h: (g.height as f64 - s[2] - s[3]).max(0.0) })
    }
    /// Brings a window to the front and waits until it is there. False: something else has the keyboard.
    pub fn activate(&self, w: Window) -> bool {
        for _ in 0..3 {
            if self.tell(w, self.a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]).is_err() {
                return false;
            }
            for _ in 0..30 {
                if self.numbers(self.root, self.a._NET_ACTIVE_WINDOW).first() == Some(&w) {
                    std::thread::sleep(Duration::from_millis(20));
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        false
    }
    /// The time as the screen counts it. Adding nothing to a property makes it say so.
    fn time(&self) -> Option<u32> {
        let (c, w) = self.clock.as_ref()?;
        c.change_property(PropMode::APPEND, *w, AtomEnum::WM_NAME, AtomEnum::STRING, 8, 0, &[]).ok()?;
        c.flush().ok()?;
        loop {
            if let Event::PropertyNotify(e) = c.wait_for_event().ok()? {
                return Some(e.time);
            }
        }
    }
    /// The window that gets what the person types. The window manager can be wrong about it: it takes the second keyboard for theirs.
    pub fn typing_in(&self) -> Option<Window> {
        self.keyboard_in().filter(|w| self.pid(*w) != Some(std::process::id()))
    }
    /// The client window that owns the X input focus, also when it is Swooplet's popup.
    fn keyboard_in(&self) -> Option<Window> {
        self.focus_owner()
    }
    /// The window on the desktop to which this part belongs.
    fn top(&self, mut w: Window) -> Option<Window> {
        let all = self.numbers(self.root, self.a._NET_CLIENT_LIST_STACKING);
        for _ in 0..12 {
            if all.contains(&w) {
                return Some(w);
            }
            if w <= 1 || w == self.root {
                return None;
            }
            w = self.c.query_tree(w).ok()?.reply().ok()?.parent;
        }
        None
    }
    /// The person gave a command in the popup: their keyboard goes back to their window, unless they went to another one in the same moment.
    pub fn leave_popup(&self, p: Window) {
        let t = self.time(); // before looking: whatever they do from now on is newer than this, and then the screen ignores us
        match (self.keyboard_in(), t) {
            (Some(w), _) if self.pid(w) != Some(std::process::id()) => return,
            (Some(_), Some(t)) if self.c.set_input_focus(InputFocus::POINTER_ROOT, p, t).is_ok_and(|r| r.check().is_ok()) => {
                self.wind(p);
                for _ in 0..30 {
                    if self.front().is_some() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            _ => {}
        }
        if self.front().is_none() {
            self.bring_back(p);
        }
    }
    /// Everything that lies directly on the screen, shown or not.
    pub fn children(&self) -> Vec<Window> {
        self.c.query_tree(self.root).ok().and_then(|r| r.reply().ok()).map(|r| r.children).unwrap_or_default()
    }
    /// Is there a new window that is not shown yet? Programs make it a moment before.
    pub fn about_to_open(&self, old: &[Window]) -> bool {
        self.children().into_iter().filter(|w| !old.contains(w)).any(|w| {
            let hidden = self.c.get_window_attributes(w).ok().and_then(|r| r.reply().ok()).is_some_and(|a| a.map_state == MapState::UNMAPPED && !a.override_redirect && a.class == WindowClass::INPUT_OUTPUT);
            hidden && self.c.get_geometry(w).ok().and_then(|r| r.reply().ok()).is_some_and(|g| g.width > 9 && g.height > 9)
        })
    }
    /// Says once more that the keyboard belongs where the person types. A window manager that wants to give it to a new window
    /// asks with a slightly older time and is ignored then, so that not even one letter goes there.
    pub fn hold(&self, p: Window) {
        // whatever the person does after this moment is newer and wins; a click that began before still has its button down
        let Some(t) = self.time() else { return };
        let buttons = u16::from(KeyButMask::BUTTON1) | u16::from(KeyButMask::BUTTON2) | u16::from(KeyButMask::BUTTON3);
        if self.c.query_pointer(self.root).ok().and_then(|r| r.reply().ok()).is_none_or(|r| u16::from(r.mask) & buttons != 0) {
            return;
        }
        // look only once: between two looks the new window could come, and then it would be held
        let Some(f) = self.c.get_input_focus().ok().and_then(|r| r.reply().ok()) else { return };
        if self.top(f.focus) == Some(p) {
            let _ = self.c.set_input_focus(f.revert_to, f.focus, t).map(|r| r.check());
        }
    }
    /// Some window managers (xfwm4) read the clock only when something happens on the screen. What they ask for then carries an old time,
    /// and the screen ignores it. This is such a something: a note on the window that is gone at once.
    fn wind(&self, w: Window) {
        let _ = self.c.change_property8(PropMode::REPLACE, w, self.a._SWOOPLET_CLOCK, AtomEnum::STRING, b"").map(|r| r.ignore_error());
        let _ = self.c.delete_property(w, self.a._SWOOPLET_CLOCK).map(|r| r.ignore_error());
        let _ = self.c.flush();
    }
    /// Puts this window above the others, if the person is in it.
    pub fn keep_above(&self, p: Window) {
        self.wind(p);
        if self.front() == Some(p) && self.typing_in() == Some(p) {
            let _ = self.tell(p, self.a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
        }
    }
    /// Like `activate`, but gives way as soon as the person goes to another window.
    fn bring_back(&self, p: Window) {
        let before = self.front();
        for _ in 0..3 {
            self.wind(p);
            if self.tell(p, self.a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]).is_err() {
                return;
            }
            for _ in 0..30 {
                let now = self.front();
                if now == Some(p) || (now.is_some() && now != before) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    /// Puts the person's window back in front.
    pub fn give_back_to(&self, p: Window) {
        if self.typing_in() != Some(p) {
            self.bring_back(p);
            return;
        }
        // their keyboard never left it, so asking for it again changes nothing: tell the window manager where it is
        let here = xproto::FocusInEvent { response_type: xproto::FOCUS_IN_EVENT, detail: NotifyDetail::NONLINEAR, sequence: 0, event: p, mode: NotifyMode::NORMAL };
        let _ = self.c.send_event(false, p, EventMask::FOCUS_CHANGE, here);
        let _ = self.c.flush();
        for _ in 0..15 {
            if self.front() == Some(p) {
                return;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        self.wind(p);
        let _ = self.tell(p, self.a._NET_ACTIVE_WINDOW, [2, 0, 0, 0, 0]);
    }
    /// The second keyboard lets go of the window it worked in.
    pub fn rest_beside(&self) {
        if let Some(s) = self.second.borrow().as_ref() {
            let _ = s.c.xinput_xi_set_focus(x11rb::NONE, x11rb::CURRENT_TIME, s.keyboard).map(|c| c.check());
        }
    }
    /// The topmost window whose program calls itself like this.
    pub fn window_of(&self, is: impl Fn(&str) -> bool) -> Option<Window> {
        self.numbers(self.root, self.a._NET_CLIENT_LIST_STACKING).into_iter().rev().find(|&w| self.calls_itself(w, &is))
    }
    pub fn calls_itself(&self, w: Window, is: impl Fn(&str) -> bool) -> bool {
        let class = self.c.get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256).ok().and_then(|r| r.reply().ok()).map(|r| r.value).unwrap_or_default();
        class.split(|b| *b == 0).any(|n| is(&String::from_utf8_lossy(n)))
    }
    pub fn arrange(&self, w: Window, what: &str) -> Result<(), String> {
        let a = &self.a;
        let full = |on: u32| self.tell(w, a._NET_WM_STATE, [on, a._NET_WM_STATE_MAXIMIZED_VERT, a._NET_WM_STATE_MAXIMIZED_HORZ, 2, 0]);
        say((|| match what {
            "close" => self.tell(w, a._NET_CLOSE_WINDOW, [0, 2, 0, 0, 0]),
            "minimize" => self.tell(w, a.WM_CHANGE_STATE, [3, 0, 0, 0, 0]),
            "full" if {
                full(1)?;
                (0..15).any(|_| {
                    std::thread::sleep(Duration::from_millis(20));
                    self.numbers(w, a._NET_WM_STATE).contains(&a._NET_WM_STATE_MAXIMIZED_VERT)
                })
            } => Ok(()),
            _ => {
                full(0)?;
                std::thread::sleep(Duration::from_millis(60));
                let (s, f) = (self.numbers(w, a._GTK_FRAME_EXTENTS), self.numbers(w, a._NET_FRAME_EXTENTS));
                let of = |v: &[u32], i: usize| v.get(i).copied().unwrap_or(0) as i32;
                let geo = self.geometry();
                let m = Rect { x: geo.primary_origin.0, y: geo.primary_origin.1, w: geo.primary.w, h: geo.primary.h };
                // the free part without panels, on the main screen
                let work = self.numbers(self.root, a._NET_WORKAREA);
                let free = if work.len() >= 4 { Rect { x: work[0].into(), y: work[1].into(), w: work[2].into(), h: work[3].into() } } else { m };
                let (x0, y0, x1, y1) = (free.x.max(m.x), free.y.max(m.y), (free.x + free.w).min(m.x + m.w), (free.y + free.h).min(m.y + m.h));
                // some windows can't be maximised: then they only get the size
                let half = (x1 - x0) as i32 / if what == "full" { 1 } else { 2 };
                let x = x0 as i32 + if what == "right" { half } else { 0 };
                let wide = half - of(&f, 0) - of(&f, 1) + of(&s, 0) + of(&s, 1);
                let high = (y1 - y0) as i32 - of(&f, 2) - of(&f, 3) + of(&s, 2) + of(&s, 3);
                self.tell(w, a._NET_MOVERESIZE_WINDOW, [1 | 0xf << 8 | 2 << 12, (x - of(&s, 0)) as u32, (y0 as i32 - of(&s, 2)) as u32, wide as u32, high as u32])
            }
        })())
    }

    // ---------- mouse ----------

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> R<()> {
        let s = self.second.borrow();
        let c = s.as_ref().filter(|_| self.beside.get()).map_or(&self.c, |s| &s.c);
        c.xtest_fake_input(kind, detail, 0, self.root, x, y, 0)?;
        c.flush()?;
        Ok(())
    }
    /// Releases every button and key this connection pressed and has not
    /// paired with a release yet: buttons first, then keys in reverse order.
    /// Called after any failed input step; never replays the action itself.
    pub fn release_held(&self) {
        let buttons: Vec<u8> = std::mem::take(&mut *self.held_buttons.borrow_mut());
        for b in buttons {
            if self.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0).is_err() {
                self.held_buttons.borrow_mut().push(b);
            }
        }
        let mut keys: Vec<u8> = std::mem::take(&mut *self.held_keys.borrow_mut());
        keys.reverse();
        for k in keys {
            if self.fake(xproto::KEY_RELEASE_EVENT, k, 0, 0).is_err() {
                self.held_keys.borrow_mut().insert(0, k);
            }
        }
    }
    /// From now on the second mouse pointer and keyboard are used (`Some`: the window that gets the keys) or the person's own (`None`).
    pub fn work_beside(&self, w: Option<Window>) -> Result<(), String> {
        self.beside.set(false);
        let Some(w) = w else { return Ok(()) };
        let mut s = self.second.borrow_mut();
        if s.is_none() {
            let new = self.make_second().map_err(|e| format!("This desktop has no second mouse and keyboard ({e}). Switch off \"Work in the background\""))?;
            *s = Some(new);
        }
        let k = s.as_ref().unwrap();
        let ok: R<()> = (|| Ok(k.c.xinput_xi_set_focus(w, x11rb::CURRENT_TIME, k.keyboard)?.check()?))();
        ok.map_err(|_| "The window I work in is minimised".to_string())?;
        self.beside.set(true);
        Ok(())
    }
    pub fn is_beside(&self) -> bool {
        self.beside.get()
    }
    fn make_second(&self) -> R<Second> {
        tidy_up();
        let (c, _) = RustConnection::connect(None)?;
        c.xinput_xi_query_version(2, 2)?.reply()?;
        let data = HierarchyChangeData::AddMaster(HierarchyChangeDataAddMaster { send_core: true, enable: true, name: SECOND.into() });
        c.xinput_xi_change_hierarchy(&[HierarchyChange { len: 2 + SECOND.len().div_ceil(4) as u16, data }])?.check()?;
        let (pointer, keyboard) = *seconds(&c)?.first().ok_or("it was not made")?;
        // XTEST and the keyboard calls of this connection now mean the second pair
        c.xinput_xi_set_client_pointer(x11rb::NONE, pointer)?.check()?;
        Ok(Second { c, keyboard })
    }
    /// Puts the second pointer into the corner of the primary display, out of the way.
    pub fn park(&self) -> Result<(), String> {
        let a = self.area();
        self.go(a.x + a.w - 1.0, a.y + a.h - 1.0)
    }
    /// The cursor position in primary-relative desktop coordinates (XFixes, then pointer query).
    pub fn cursor(&self) -> Option<(f64, f64)> {
        let g = self.geometry();
        if let Ok(cookie) = self.c.xfixes_get_cursor_image() {
            if let Ok(r) = cookie.reply() {
                return Some(g.root_to_desktop(r.x as f64, r.y as f64));
            }
        }
        let p = self.c.query_pointer(self.root).ok()?.reply().ok()?;
        Some(g.root_to_desktop(p.root_x as f64, p.root_y as f64))
    }
    pub fn pointer(&self) -> Option<(f64, f64)> {
        self.cursor()
    }
    fn go_root_now(&self, rx: f64, ry: f64) -> Result<(), String> {
        say(self.fake(xproto::MOTION_NOTIFY_EVENT, 0, rx.round() as i16, ry.round() as i16))
    }
    fn go_now(&self, x: f64, y: f64) -> Result<(), String> {
        let g = self.geometry();
        let (rx, ry) = g.desktop_to_root(x, y);
        self.go_root_now(rx, ry)
    }
    pub fn go(&self, x: f64, y: f64) -> Result<(), String> {
        self.go_now(x, y)?;
        std::thread::sleep(Duration::from_millis(12));
        Ok(())
    }
    /// 60-Hz timed movement from `from` to `to` while `button` is held, with
    /// paired release of the held button after any failure.
    pub fn drag(&self, from: (f64, f64), to: (f64, f64), button: u8, duration: Duration) -> Result<(), String> {
        let r = (|| -> Result<(), String> {
            let geo = self.geometry();
            let (fx, fy) = geo.desktop_to_root(from.0, from.1);
            let (tx, ty) = geo.desktop_to_root(to.0, to.1);
            self.go_root_now(fx, fy)?;
            self.button(button, true)?;
            std::thread::sleep(Duration::from_millis(30));
            let duration = duration.max(Duration::from_millis(17));
            let steps = ((duration.as_secs_f64() * 60.0).ceil() as u32).max(1);
            let start = Instant::now();
            for i in 1..=steps {
                let due = start + duration.mul_f64(i as f64 / steps as f64);
                let now = Instant::now();
                if due > now {
                    std::thread::sleep(due - now);
                }
                let t = i as f64 / steps as f64;
                self.go_root_now(fx + (tx - fx) * t, fy + (ty - fy) * t)?;
            }
            self.button(button, false)
        })();
        if r.is_err() {
            self.release_held();
        }
        r
    }
    /// 1 left, 3 right; 4 to 7 turn the wheel up, down, left, right.
    /// Records presses until paired with a release; on failure releases the button.
    pub fn button(&self, b: u8, down: bool) -> Result<(), String> {
        if down {
            if !self.held_buttons.borrow().contains(&b) {
                self.held_buttons.borrow_mut().push(b);
            }
            if let Err(e) = self.fake(xproto::BUTTON_PRESS_EVENT, b, 0, 0) {
                // the press may have reached the server before the error
                if self.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0).is_ok() {
                    self.held_buttons.borrow_mut().retain(|x| *x != b);
                }
                return Err(format!("The screen does not answer: {e}"));
            }
            std::thread::sleep(Duration::from_millis(if b > 3 { 4 } else { 12 }));
            Ok(())
        } else {
            match self.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0) {
                Ok(()) => {
                    self.held_buttons.borrow_mut().retain(|x| *x != b);
                    std::thread::sleep(Duration::from_millis(if b > 3 { 4 } else { 12 }));
                    Ok(())
                }
                Err(e) => Err(format!("The screen does not answer: {e}")),
            }
        }
    }

    // ---------- keyboard ----------

    fn learn_keys(&self) -> R<()> {
        let s = self.c.setup();
        let m = self.c.get_keyboard_mapping(s.min_keycode, s.max_keycode - s.min_keycode + 1)?.reply()?;
        let mut k = Keys { per: m.keysyms_per_keycode, ..Default::default() };
        for (i, row) in m.keysyms.chunks(m.keysyms_per_keycode as usize).enumerate() {
            let code = s.min_keycode + i as u8;
            if row.iter().all(|&y| y == 0) {
                k.free.push(code);
                continue;
            }
            for (shift, &y) in row.iter().take(2).enumerate() {
                if y != 0 {
                    k.known.entry(y).or_insert((code, shift == 1));
                }
            }
        }
        *self.keys.borrow_mut() = k;
        Ok(())
    }
    /// The key for a letter. Letters that the keyboard does not have borrow a key that does nothing.
    fn code(&self, y: u32) -> R<(u8, bool)> {
        let mut k = self.keys.borrow_mut();
        if let Some(&c) = k.known.get(&y) {
            return Ok(c);
        }
        let code = match k.free.pop() {
            Some(c) => c,
            None if !k.borrowed.is_empty() => k.borrowed.remove(0),
            None => return Err("this keyboard has no free key".into()),
        };
        k.known.retain(|_, v| v.0 != code);
        self.c.change_keyboard_mapping(1, code, k.per, &vec![y; k.per as usize])?;
        self.c.sync_now()?;
        std::thread::sleep(Duration::from_millis(25)); // programs have to learn about it first
        k.borrowed.push(code);
        k.known.insert(y, (code, false));
        Ok((code, false))
    }
    /// Gives borrowed keys back.
    fn give_back(&self) -> R<()> {
        let mut k = self.keys.borrow_mut();
        if k.borrowed.is_empty() {
            return Ok(());
        }
        if let Some(s) = self.second.borrow().as_ref() {
            s.c.sync_now()?;
        }
        std::thread::sleep(Duration::from_millis(60)); // slow programs still look the letters up
        for code in std::mem::take(&mut k.borrowed) {
            self.c.change_keyboard_mapping(1, code, k.per, &vec![0; k.per as usize])?;
            k.known.retain(|_, v| v.0 != code);
            k.free.push(code);
        }
        self.c.sync_now()?;
        Ok(())
    }
    /// A key press/release. Presses are recorded until their release succeeds;
    /// a failed press immediately gets a paired release attempt.
    fn key(&self, code: u8, down: bool) -> R<()> {
        if down {
            if !self.held_keys.borrow().contains(&code) {
                self.held_keys.borrow_mut().push(code);
            }
            let r = self.fake(xproto::KEY_PRESS_EVENT, code, 0, 0);
            if r.is_err() {
                if self.fake(xproto::KEY_RELEASE_EVENT, code, 0, 0).is_ok() {
                    self.held_keys.borrow_mut().retain(|x| *x != code);
                }
            }
            r
        } else {
            let r = self.fake(xproto::KEY_RELEASE_EVENT, code, 0, 0);
            if r.is_ok() {
                self.held_keys.borrow_mut().retain(|x| *x != code);
            }
            r
        }
    }
    fn tap(&self, hold: &[u32], y: u32) -> R<()> {
        let (code, shift) = self.code(y)?;
        let mut held = vec![];
        let r = (|| -> R<()> {
            for &h in hold.iter().chain(shift.then_some(&keys::SHIFT)) {
                let c = self.code(h)?.0;
                if !held.contains(&c) {
                    self.key(c, true)?;
                    held.push(c);
                }
            }
            self.key(code, true)?;
            std::thread::sleep(Duration::from_millis(1));
            self.key(code, false)?;
            Ok(())
        })();
        for c in held.into_iter().rev() {
            let _ = self.key(c, false);
        }
        if r.is_err() {
            self.release_held();
        }
        r
    }
    /// Runs with the first keyboard layout, because the other ones have other letters on the same keys.
    fn first_layout(&self, f: impl FnOnce() -> R<()>) -> R<()> {
        let core = u16::from(xkb::ID::USE_CORE_KBD);
        let lock = |g: u8| -> R<()> {
            self.c.xkb_latch_lock_state(core, ModMask::default(), ModMask::default(), true, g.into(), ModMask::default(), false, 0)?;
            self.c.sync_now()
        };
        if self.beside.get() {
            return f(); // the second keyboard always has the first layout
        }
        let old = if self.xkb { self.c.xkb_get_state(core)?.reply().map(|s| u8::from(s.locked_group)).unwrap_or(0) } else { 0 };
        if old != 0 {
            lock(0)?;
        }
        let r = f();
        if old != 0 {
            lock(old)?;
        }
        r
    }
    pub fn press(&self, hold: &[u32], y: u32) -> Result<(), String> {
        let r = self.first_layout(|| self.tap(hold, y));
        let back = self.give_back();
        if r.is_err() || back.is_err() {
            self.release_held();
        }
        r.map_err(|e| format!("The screen does not answer: {e}"))?;
        back.map_err(|e| format!("The screen does not answer: {e}"))
    }
    pub fn write(&self, t: &str, soft: bool) -> Result<(), String> {
        let learned = self.learn_keys(); // the person may have changed the layout
        if let Err(e) = learned {
            return Err(format!("The screen does not answer: {e}"));
        }
        let r = self.first_layout(|| {
            for c in t.chars() {
                self.tap(if c == '\n' && soft { &[keys::SHIFT] } else { &[] }, keys::of_char(c))?;
            }
            Ok(())
        });
        let back = self.give_back();
        if r.is_err() || back.is_err() {
            self.release_held();
        }
        r.map_err(|e| format!("The screen does not answer: {e}"))?;
        back.map_err(|e| format!("The screen does not answer: {e}"))
    }

    // ---------- pictures ----------

    /// Captures the full root, crops the requested desktop rectangle (which
    /// can have a negative origin on a display left of/above the primary),
    /// and composites the real XFixes cursor pixels (hotspot-correct, clipped).
    pub fn picture(&self, r: &Rect) -> Result<Picture, String> {
        let geo = self.geometry();
        let (rw, rh) = (geo.root_bounds.w.round().max(1.0) as usize, geo.root_bounds.h.round().max(1.0) as usize);
        let img = say((|| Ok(self.c.get_image(ImageFormat::Z_PIXMAP, self.root, 0, 0, rw as u16, rh as u16, !0)?.reply()?))())?;
        if img.data.len() < rw * rh * 4 {
            return Err("This screen uses colours I don't know".into());
        }
        let (rx, ry) = geo.desktop_to_root(r.x, r.y);
        let x0 = rx.round().max(0.0) as usize;
        let y0 = ry.round().max(0.0) as usize;
        let x1 = (rx.round() + r.w.round()).clamp(0.0, rw as f64) as usize;
        let y1 = (ry.round() + r.h.round()).clamp(0.0, rh as f64) as usize;
        if x1 <= x0 || y1 <= y0 {
            return Err("That part of the screen is outside every display".into());
        }
        let (w, h) = (x1 - x0, y1 - y0);
        let mut rgb = Vec::with_capacity(w * h * 3);
        for y in y0..y1 {
            for x in x0..x1 {
                let i = (y * rw + x) * 4;
                rgb.extend_from_slice(&[img.data[i + 2], img.data[i + 1], img.data[i]]);
            }
        }
        let mut p = Picture { w, h, rgb };
        let (crop_x, crop_y) = geo.root_to_desktop(x0 as f64, y0 as f64);
        if let Ok(cookie) = self.c.xfixes_get_cursor_image() {
            if let Ok(cursor) = cookie.reply() {
                let (cw, ch) = (cursor.width as i32, cursor.height as i32);
                let cx = cursor.x as i32 - cursor.xhot as i32;
                let cy = cursor.y as i32 - cursor.yhot as i32;
                if cw > 0 && ch > 0 && cursor.cursor_image.len() >= (cw * ch) as usize {
                    for row in 0..ch {
                        for col in 0..cw {
                            let (sx, sy) = (cx + col, cy + row);
                            if sx < 0 || sy < 0 || sx >= rw as i32 || sy >= rh as i32 {
                                continue;
                            }
                            let px = cursor.cursor_image[(row * cw + col) as usize];
                            let a = ((px >> 24) & 0xff) as u32;
                            if a == 0 {
                                continue;
                            }
                            let (dx, dy) = geo.root_to_desktop(sx as f64, sy as f64);
                            let px_x = dx - crop_x;
                            let px_y = dy - crop_y;
                            if px_x < 0.0 || px_y < 0.0 || px_x >= w as f64 || px_y >= h as f64 {
                                continue;
                            }
                            let at = (px_y as usize * w + px_x as usize) * 3;
                            let through = 255 - a;
                            for (k, c) in [((px >> 16) & 0xff) as u32, ((px >> 8) & 0xff) as u32, (px & 0xff) as u32].into_iter().enumerate() {
                                p.rgb[at + k] = ((c * a + p.rgb[at + k] as u32 * through) / 255).min(255) as u8;
                            }
                        }
                    }
                }
            }
        }
        Ok(p)
    }
    /// Puts a window on top in a picture of the screen, also when other windows cover it. Needs a desktop with effects (a compositor).
    pub fn on_top(&self, p: &mut Picture, w: Window) -> Option<()> {
        let f = self.frame(w)?;
        let (g, geo) = (self.c.get_geometry(f).ok()?.reply().ok()?, self.geometry());
        self.c.composite_query_version(0, 4).ok()?.reply().ok()?;
        let id = self.c.generate_id().ok()?;
        self.c.composite_name_window_pixmap(f, id).ok()?.check().ok()?;
        let (gw, gh) = (g.width + 2 * g.border_width, g.height + 2 * g.border_width);
        let i = self.c.get_image(ImageFormat::Z_PIXMAP, id, 0, 0, gw, gh, !0).ok().and_then(|r| r.reply().ok());
        let _ = self.c.free_pixmap(id);
        let i = i.filter(|i| i.data.len() >= gw as usize * gh as usize * 4)?;
        let (fx, fy) = geo.root_to_desktop(g.x as f64, g.y as f64);
        let (x0, y0) = (fx.round() as i64, fy.round() as i64);
        for (n, d) in i.data.chunks_exact(4).take(gw as usize * gh as usize).enumerate() {
            let (x, y) = (x0 + (n % gw as usize) as i64, y0 + (n / gw as usize) as i64);
            if x < 0 || y < 0 || x >= p.w as i64 || y >= p.h as i64 {
                continue;
            }
            let at = (y as usize * p.w + x as usize) * 3;
            let through = if i.depth == 32 { 255 - d[3] as u32 } else { 0 }; // shadows let some of the screen through
            for (k, c) in [d[2], d[1], d[0]].into_iter().enumerate() {
                p.rgb[at + k] = (c as u32 + p.rgb[at + k] as u32 * through / 255).min(255) as u8;
            }
        }
        Some(())
    }
}
impl Drop for X {
    fn drop(&mut self) {
        self.release_held();
    }
}
trait Sync {
    fn sync_now(&self) -> R<()>;
}
impl Sync for RustConnection {
    fn sync_now(&self) -> R<()> {
        self.get_input_focus()?.reply()?; // the answer comes after everything before it
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_keeps_negative_origins_and_round_trips() {
        // raw root 3840x1080: primary is the right-hand output at x=1920;
        // the left-hand output therefore sits at desktop x = -1920.
        let raw = vec![
            ("HDMI-1".to_string(), false, 0.0, 0.0, 1920.0, 1080.0),
            ("DP-1".to_string(), true, 1920.0, 0.0, 1920.0, 1080.0),
        ];
        let g = desktop_geometry(&raw, 3840.0, 1080.0);
        assert_eq!(g.primary, Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 });
        assert_eq!(g.displays[1].bounds, Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 });
        assert_eq!(g.displays[0].bounds, Rect { x: -1920.0, y: 0.0, w: 1920.0, h: 1080.0 });
        assert_eq!(g.virtual_bounds, Rect { x: -1920.0, y: 0.0, w: 3840.0, h: 1080.0 });
        assert_eq!(g.root_bounds, Rect { x: -1920.0, y: 0.0, w: 3840.0, h: 1080.0 });
        assert_eq!(g.root_to_desktop(0.0, 0.0), (-1920.0, 0.0));
        assert_eq!(g.desktop_to_root(-1920.0, 0.0), (0.0, 0.0));
        assert_eq!(g.root_to_desktop(1920.0, 500.0), (0.0, 500.0));
        assert_eq!(g.desktop_to_root(10.0, 20.0), (1930.0, 20.0));
    }
    #[test]
    fn geometry_without_a_primary_mark_uses_the_first_display() {
        let raw = vec![("only".to_string(), false, 100.0, 50.0, 800.0, 600.0)];
        let g = desktop_geometry(&raw, 1000.0, 700.0);
        assert_eq!(g.primary, Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 });
        assert!(g.displays[0].primary);
        assert_eq!(g.displays[0].bounds, Rect { x: 0.0, y: 0.0, w: 800.0, h: 600.0 });
        assert_eq!(g.root_bounds, Rect { x: -100.0, y: -50.0, w: 1000.0, h: 700.0 });
    }
    #[test]
    fn remembers_where_the_person_was() {
        let mut s = Seen::default();
        for w in [Some(1), Some(2), None, Some(1), None] {
            s.add(w); // None: the popup is in front
        }
        assert_eq!(s, Seen { now: None, last: vec![1, 2] });
    }
}
