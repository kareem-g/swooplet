//! X11: mouse, keyboard, windows and pictures of the screen. Needs no permission.
use crate::keys;
use crate::picture::Picture;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::Duration;
use swooplet_brain::run::Rect;
use x11rb::connection::Connection;
use x11rb::protocol::composite::ConnectionExt as _;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ChangeMode, ConnectionExt as _, HierarchyChange, HierarchyChangeData, HierarchyChangeDataAddMaster, HierarchyChangeDataRemoveMaster};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{self, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, EventMask, CreateWindowAux, ImageFormat, InputFocus, KeyButMask, MapState, ModMask, NotifyDetail, NotifyMode, PropMode, Window, WindowClass};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_ACTIVE_WINDOW, _NET_CLIENT_LIST_STACKING, _NET_WM_PID, _NET_WM_NAME, _NET_WM_STATE, _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_STATE_MAXIMIZED_HORZ, _NET_CLOSE_WINDOW,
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
impl X {
    pub fn new() -> Result<X, String> {
        say((|| {
            let (c, n) = RustConnection::connect(None)?;
            let root = c.setup().roots[n].root;
            let a = Atoms::new(&c)?.reply()?;
            c.xtest_get_version(2, 2)?.reply()?;
            let xkb = c.xkb_use_extension(1, 0)?.reply().is_ok_and(|r| r.supported);
            let x = X { c, second: RefCell::default(), beside: Cell::new(false), root, a, keys: RefCell::default(), xkb, clock: clock().ok() };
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

    /// The main screen.
    pub fn area(&self) -> Rect {
        let r: R<Rect> = (|| {
            let m = self.c.randr_get_monitors(self.root, true)?.reply()?.monitors;
            let m = m.iter().find(|m| m.primary).or(m.first()).ok_or("no screen")?;
            Ok(Rect { x: m.x.into(), y: m.y.into(), w: m.width.into(), h: m.height.into() })
        })();
        r.unwrap_or_else(|_| {
            let s = &self.c.setup().roots[0];
            Rect { x: 0.0, y: 0.0, w: s.width_in_pixels.into(), h: s.height_in_pixels.into() }
        })
    }
    /// The window the desktop says has the keyboard, also when it is Swooplet's own.
    pub fn active(&self) -> Option<Window> {
        self.numbers(self.root, self.a._NET_ACTIVE_WINDOW).into_iter().next().filter(|w| *w != 0)
    }
    /// The window in front, if it belongs to another program.
    pub fn front(&self) -> Option<Window> {
        let w = self.active()?;
        (self.pid(w) != Some(std::process::id())).then_some(w)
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
    /// Is another program's window in the way at this place?
    pub fn covered(&self, w: Window, x: f64, y: f64) -> bool {
        let Some(top) = self.c.translate_coordinates(self.root, self.root, x as i16, y as i16).ok().and_then(|r| r.reply().ok()).map(|r| r.child) else { return true };
        if self.frame(w) == Some(top) {
            return false;
        }
        // menus and other small things have no frame: they belong to the window that opened them
        top == 0 || self.windows().into_iter().any(|o| o != w && self.frame(o) == Some(top) && self.pid(o) != self.pid(w))
    }
    /// The process that a window belongs to.
    pub fn pid(&self, w: Window) -> Option<u32> {
        self.numbers(w, self.a._NET_WM_PID).first().copied()
    }
    /// Where the visible window begins, without its shadow.
    pub fn rect(&self, w: Window) -> Option<Rect> {
        let g = self.c.get_geometry(w).ok()?.reply().ok()?;
        let at = self.c.translate_coordinates(w, self.root, 0, 0).ok()?.reply().ok()?;
        let s = self.numbers(w, self.a._GTK_FRAME_EXTENTS);
        let s: Vec<f64> = if s.len() == 4 { s.into_iter().map(f64::from).collect() } else { vec![0.0; 4] };
        Some(Rect { x: at.dst_x as f64 + s[0], y: at.dst_y as f64 + s[2], w: g.width as f64 - s[0] - s[1], h: g.height as f64 - s[2] - s[3] })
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
    /// The same, also when it is Swooplet's popup.
    fn keyboard_in(&self) -> Option<Window> {
        self.top(self.c.get_input_focus().ok()?.reply().ok()?.focus)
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
                let m = self.area();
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
    /// Puts the second pointer into the corner, out of the way.
    pub fn park(&self) -> Result<(), String> {
        let s = &self.c.setup().roots[0];
        self.go(s.width_in_pixels as f64 - 1.0, s.height_in_pixels as f64 - 1.0)
    }
    pub fn pointer(&self) -> Option<(f64, f64)> {
        let p = self.c.query_pointer(self.root).ok()?.reply().ok()?;
        Some((p.root_x.into(), p.root_y.into()))
    }
    pub fn go(&self, x: f64, y: f64) -> Result<(), String> {
        say(self.fake(xproto::MOTION_NOTIFY_EVENT, 0, x.round() as i16, y.round() as i16))?;
        std::thread::sleep(Duration::from_millis(12));
        Ok(())
    }
    /// 1 left, 3 right; 4 to 7 turn the wheel up, down, left, right
    pub fn button(&self, b: u8, down: bool) -> Result<(), String> {
        say(self.fake(if down { xproto::BUTTON_PRESS_EVENT } else { xproto::BUTTON_RELEASE_EVENT }, b, 0, 0))?;
        std::thread::sleep(Duration::from_millis(if b > 3 { 4 } else { 12 }));
        Ok(())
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
    fn key(&self, code: u8, down: bool) -> R<()> {
        self.fake(if down { xproto::KEY_PRESS_EVENT } else { xproto::KEY_RELEASE_EVENT }, code, 0, 0)
    }
    fn tap(&self, hold: &[u32], y: u32) -> R<()> {
        let (code, shift) = self.code(y)?;
        let mut held = vec![];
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
        for c in held.into_iter().rev() {
            self.key(c, false)?;
        }
        std::thread::sleep(Duration::from_millis(1));
        Ok(())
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
        say(self.first_layout(|| self.tap(hold, y)).and_then(|_| self.give_back()))
    }
    pub fn write(&self, t: &str, soft: bool) -> Result<(), String> {
        let _ = self.learn_keys(); // the person may have changed the layout
        say(self
            .first_layout(|| {
                for c in t.chars() {
                    self.tap(if c == '\n' && soft { &[keys::SHIFT] } else { &[] }, keys::of_char(c))?;
                }
                Ok(())
            })
            .and_then(|_| self.give_back()))
    }

    // ---------- pictures ----------

    pub fn picture(&self, r: &Rect) -> Result<Picture, String> {
        let (w, h) = (r.w as usize, r.h as usize);
        let i = say((|| Ok(self.c.get_image(ImageFormat::Z_PIXMAP, self.root, r.x as i16, r.y as i16, w as u16, h as u16, !0)?.reply()?))())?;
        if i.data.len() < w * h * 4 {
            return Err("This screen uses colours I don't know".into());
        }
        Ok(Picture { w, h, rgb: i.data[..w * h * 4].chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect() })
    }
    /// Puts a window on top in a picture of the screen, also when other windows cover it. Needs a desktop with effects (a compositor).
    pub fn on_top(&self, p: &mut Picture, w: Window) -> Option<()> {
        let f = self.frame(w)?;
        let (g, m) = (self.c.get_geometry(f).ok()?.reply().ok()?, self.area());
        self.c.composite_query_version(0, 4).ok()?.reply().ok()?;
        let id = self.c.generate_id().ok()?;
        self.c.composite_name_window_pixmap(f, id).ok()?.check().ok()?;
        let (gw, gh) = (g.width + 2 * g.border_width, g.height + 2 * g.border_width);
        let i = self.c.get_image(ImageFormat::Z_PIXMAP, id, 0, 0, gw, gh, !0).ok().and_then(|r| r.reply().ok());
        let _ = self.c.free_pixmap(id);
        let i = i.filter(|i| i.data.len() >= gw as usize * gh as usize * 4)?;
        let (x0, y0) = (g.x as i64 - m.x as i64, g.y as i64 - m.y as i64);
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
    fn remembers_where_the_person_was() {
        let mut s = Seen::default();
        for w in [Some(1), Some(2), None, Some(1), None] {
            s.add(w); // None: the popup is in front
        }
        assert_eq!(s, Seen { now: None, last: vec![1, 2] });
    }
}
