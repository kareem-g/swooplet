// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-FileCopyrightText: 2026 kareem-g
// SPDX-License-Identifier: Apache-2.0 AND PolyForm-Noncommercial-1.0.0
//! Reads apps through AT-SPI, the accessibility service of Linux desktops. It works the same on X11 and Wayland.
//! The native capabilities, bounded traversal, protection rules and
//! one-shot/unknown-outcome handling follow NVIDIA NOCA's Linux AT-SPI
//! semantic provider (controllers/computer_controller/platforms/linux/semantic.py).
use futures_util::future::{BoxFuture, Either, join, join_all, join3, select};
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::time::{Duration, Instant};
use swooplet_brain::menus::{self, Entry};
use swooplet_brain::run::Rect;
use zbus::Connection;
use zbus::zvariant::{DynamicDeserialize, DynamicType, OwnedObjectPath, OwnedValue, Value};

/// They put frames around other apps' windows and call those active too.
const NOT_APPS: [&str; 11] = ["gnome-shell", "mutter-x11-frames", "mutter", "xfwm4", "marco", "metacity", "muffin", "cinnamon", "kwin_x11", "kwin_wayland", "openbox"];

/// One thing in an app: the app's address and the path of the thing in it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Node {
    pub bus: String,
    pub path: String,
}
pub struct Found {
    pub node: Node,
    pub rect: Option<Rect>,
    pub role: &'static str,
    pub name: String,
    pub value: String,
}
pub struct Ax {
    c: Connection,
}
// A whole AT-SPI call is bounded by the current operation's deadline; a
// hung application can make Swooplet wait at most until that deadline.
thread_local! {
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}
struct Bound(Option<Instant>);
impl Bound {
    fn until(until: Instant) -> Self {
        let old = DEADLINE.with(|d| {
            let old = d.get();
            d.set(Some(old.map_or(until, |o| o.min(until))));
            old
        });
        Bound(old)
    }
    fn for_time(time: Duration) -> Self {
        Self::until(Instant::now() + time)
    }
}
impl Drop for Bound {
    fn drop(&mut self) {
        DEADLINE.with(|d| d.set(self.0));
    }
}
fn expired() -> bool {
    DEADLINE.with(|d| d.get().is_some_and(|until| Instant::now() >= until))
}
fn time_left() -> Option<Duration> {
    DEADLINE.with(|d| d.get()).map(|until| until.saturating_duration_since(Instant::now())).filter(|left| !left.is_zero())
}
const DEFAULT_CALL: Duration = Duration::from_millis(900);

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const COMPONENT: &str = "org.a11y.atspi.Component";
const EDITABLE: &str = "org.a11y.atspi.EditableText";
const TEXT: &str = "org.a11y.atspi.Text";
const VALUE: &str = "org.a11y.atspi.Value";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

// the numbers of the accessibility standard
mod role {
    pub const CHECK_BOX: u32 = 7;
    pub const CHECK_MENU_ITEM: u32 = 8;
    pub const COMBO_BOX: u32 = 11;
    pub const DESKTOP_ICON: u32 = 13;
    pub const ICON: u32 = 26;
    pub const IMAGE: u32 = 27;
    pub const LABEL: u32 = 29;
    pub const LIST_ITEM: u32 = 32;
    pub const MENU: u32 = 33;
    pub const MENU_BAR: u32 = 34;
    pub const MENU_ITEM: u32 = 35;
    pub const PAGE_TAB: u32 = 37;
    pub const PANEL: u32 = 39;
    pub const PASSWORD: u32 = 40;
    pub const BUTTON: u32 = 43;
    pub const RADIO_BUTTON: u32 = 44;
    pub const RADIO_MENU_ITEM: u32 = 45;
    pub const SCROLL_BAR: u32 = 48;
    pub const SEPARATOR: u32 = 50;
    pub const SLIDER: u32 = 51;
    pub const SPIN_BUTTON: u32 = 52;
    pub const TABLE_CELL: u32 = 56;
    pub const TABLE: u32 = 55;
    pub const TERMINAL: u32 = 60;
    pub const TEXT: u32 = 61;
    pub const TOGGLE_BUTTON: u32 = 62;
    pub const ENTRY: u32 = 79;
    pub const HEADING: u32 = 83;
    pub const LINK: u32 = 88;
    pub const TABLE_ROW: u32 = 90;
    pub const TREE_ITEM: u32 = 91;
    pub const STATIC: u32 = 116;
    pub const VIDEO: u32 = 107;
    pub const MENU_BUTTON: u32 = 129;
    pub const SWITCH: u32 = 130;
}
mod state {
    pub const ACTIVE: u64 = 1 << 1;
    pub const CHECKED: u64 = 1 << 4;
    pub const DEFUNCT: u64 = 1 << 6;
    pub const EDITABLE: u64 = 1 << 7;
    pub const FOCUSABLE: u64 = 1 << 11;
    pub const FOCUSED: u64 = 1 << 12;
    pub const MULTI_LINE: u64 = 1 << 17;
    pub const PRESSED: u64 = 1 << 20;
    pub const SENSITIVE: u64 = 1 << 24;
    pub const SHOWING: u64 = 1 << 25;
    pub const READ_ONLY: u64 = 1 << 43;
}

/// The semantic actions an element advertises from its native interfaces and
/// machine-readable AT-SPI Action names. A role alone never advertises one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Press,
    Invoke,
    Select,
    Expand,
    Collapse,
    Increment,
    Decrement,
    ShowMenu,
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
    Focus,
    SetText,
    SetValue,
}
fn normalize_native_name(value: &str) -> String {
    let mut out = String::new();
    for c in value.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    out.trim_matches('_').to_string()
}
fn native_action(name: &str) -> Option<Action> {
    match normalize_native_name(name).as_str() {
        "click" | "press" | "toggle" | "check" => Some(Action::Press),
        "activate" | "invoke" => Some(Action::Invoke),
        "select" => Some(Action::Select),
        "expand" => Some(Action::Expand),
        "collapse" => Some(Action::Collapse),
        "increment" | "increase" => Some(Action::Increment),
        "decrement" | "decrease" => Some(Action::Decrement),
        "show_menu" | "show_context_menu" | "popup_menu" => Some(Action::ShowMenu),
        "scroll_up" => Some(Action::ScrollUp),
        "scroll_down" => Some(Action::ScrollDown),
        "scroll_left" => Some(Action::ScrollLeft),
        "scroll_right" => Some(Action::ScrollRight),
        _ => None,
    }
}
/// Interface names are compared without the AT-SPI namespace prefix.
fn normalize_interface(value: &str) -> String {
    value.trim().to_lowercase().rsplit('.').next().unwrap_or("").to_string()
}
#[derive(Clone, Debug, Default)]
pub struct Caps {
    pub role: u32,
    pub state: u64,
    pub interfaces: Vec<String>,
    /// (native action index, original action name, semantic action if advertised)
    pub actions: Vec<(i32, String, Option<Action>)>,
    pub protected: bool,
}
impl Caps {
    pub fn has_interface(&self, name: &str) -> bool {
        self.interfaces.iter().any(|i| i == name)
    }
    fn semantic(&self, action: Action) -> Option<i32> {
        self.actions.iter().find_map(|(i, _, mapped)| (*mapped == Some(action)).then_some(*i))
    }
    fn advertised(&self, action: Action) -> bool {
        self.semantic(action).is_some()
            || match action {
                Action::Focus => self.has_interface("component") && self.state & state::FOCUSABLE != 0,
                Action::SetText => self.has_interface("editabletext") && self.state & state::EDITABLE != 0 && !self.protected,
                Action::SetValue => self.has_interface("value") && self.state & state::READ_ONLY == 0 && !self.protected,
                _ => false,
            }
    }
    /// The exact native index for a left click, or for the context menu.
    pub fn click_index(&self, menu: bool) -> Option<i32> {
        if menu {
            return self.semantic(Action::ShowMenu);
        }
        self.semantic(Action::Press).or_else(|| self.semantic(Action::Invoke))
    }
}
/// Attributes can mark a field protected even when it does not use the
/// password role. A failed attribute query is treated as protected.
pub fn is_protected(kind: u32, attrs: Option<&HashMap<String, String>>) -> bool {
    if kind == role::PASSWORD {
        return true;
    }
    let Some(attrs) = attrs else { return true };
    attrs.iter().any(|(k, v)| {
        let key = k.trim().to_lowercase();
        matches!(key.as_str(), "password" | "protected" | "is-password" | "text-model")
            && matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "yes" | "password" | "protected")
    })
}
fn protected_attrs(role: u32, attrs: Option<&HashMap<String, String>>) -> bool {
    is_protected(role, attrs)
}

struct Walk {
    until: Instant,
    left: AtomicI32,
    /// 0: places on the screen, 1: places in the window, to which `at` is added
    places: u32,
    at: (f64, f64),
    bars: Mutex<Vec<Node>>,
    /// an open spreadsheet, and the box that says which cell or range is selected in it
    sheet: Mutex<Option<Node>>,
    place: Mutex<Option<(Node, String)>>,
}
/// Does this look like "B5" or "A1:C10"?
fn is_place(s: &str) -> bool {
    let one = |c: &str| {
        let n = c.trim_start_matches(|x: char| x.is_ascii_uppercase());
        (1..=3).contains(&(c.len() - n.len())) && !n.is_empty() && n.len() < 8 && n.bytes().all(|b| b.is_ascii_digit())
    };
    s.split(':').count() <= 2 && s.split(':').all(one)
}
/// 0 is A, 26 is AA
fn column(mut i: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 {
            return s;
        }
        i = i / 26 - 1;
    }
}
/// What was found in a window.
pub struct Read {
    pub found: Vec<Found>,
    pub bars: Vec<Node>,
    /// "sheet Budget | selected F2 | data A1:D12 | A Item, B Price"
    pub sheet: Option<String>,
    /// the box of a spreadsheet that says "F2" and takes the name of another cell
    pub place: Option<Node>,
}

/// A window title made comparable across X11, AT-SPI and Chromium's profile
/// suffix: no direction marks or control characters, single spaces, lowercase.
fn title_key(s: &str) -> String {
    let plain: String = s
        .chars()
        .filter_map(|c| {
            if matches!(c as u32, 0x200e | 0x200f | 0x202a..=0x202e | 0x2066..=0x2069) {
                None
            } else if c.is_control() || c.is_whitespace() {
                Some(' ')
            } else {
                Some(c)
            }
        })
        .collect();
    plain.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Does the accessibility bus answer? Asked on a throwaway thread so a desktop
/// without one cannot hold up the system check; no answer within a few seconds
/// counts as no.
pub fn ready() -> bool {
    let (s, r) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = s.send(Ax::new().is_ok());
    });
    r.recv_timeout(std::time::Duration::from_secs(3)).unwrap_or(false)
}

/// A bounded AT-SPI call outcome. Mutations are sent at most once: a timeout
/// or lost reply after sending is unknown completion, never retried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Done,
    Rejected,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    /// The operation deadline had already passed before the call was sent.
    Expired,
    /// The call was sent, but timed out before a reply arrived.
    Timeout,
    /// The service replied with a D-Bus error: the native call was refused.
    Rejected,
    /// The call was sent and the transport failed: completion is unknown.
    Unknown,
}

impl Ax {
    pub fn new() -> Result<Ax, String> {
        let _bound = Bound::for_time(Duration::from_secs(4));
        zbus::block_on(async {
            let s = Connection::session().await?;
            // apps show what is in them only when somebody asks for it
            let _ = s.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some(PROPERTIES), "Set", &("org.a11y.Status", "IsEnabled", Value::from(true))).await;
            let m = s.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).await?;
            let address: String = m.body().deserialize()?;
            let c = zbus::connection::Builder::address(address.as_str())?.build().await?;
            Ok(Ax { c })
        })
        .map_err(|e: zbus::Error| format!("The accessibility service is not running: {e}"))
    }
    async fn rpc<B>(&self, n: &Node, of: &str, what: &str, with: &B) -> Result<zbus::Message, Fault>
    where
        B: serde::Serialize + DynamicType,
    {
        let left = time_left().ok_or(Fault::Expired)?;
        let call = Box::pin(self.c.call_method(Some(n.bus.as_str()), n.path.as_str(), Some(of), what, with));
        let timer = Box::pin(async_io::Timer::after(left));
        match select(call, timer).await {
            Either::Left((Ok(m), _)) => Ok(m),
            Either::Left((Err(zbus::Error::MethodError(..)), _)) => Err(Fault::Rejected),
            Either::Left((Err(_), _)) => Err(Fault::Unknown),
            Either::Right(_) => Err(Fault::Timeout),
        }
    }
    async fn call<B, R>(&self, n: &Node, of: &str, what: &str, with: &B) -> Result<R, Fault>
    where
        B: serde::Serialize + DynamicType,
        R: for<'d> DynamicDeserialize<'d>,
    {
        let m = self.rpc(n, of, what, with).await?;
        m.body().deserialize::<R>().map_err(|_| Fault::Rejected)
    }
    async fn opt<B, R>(&self, n: &Node, of: &str, what: &str, with: &B) -> Option<R>
    where
        B: serde::Serialize + DynamicType,
        R: for<'d> DynamicDeserialize<'d>,
    {
        self.call(n, of, what, with).await.ok()
    }
    async fn get<T: TryFrom<OwnedValue>>(&self, n: &Node, of: &str, what: &str) -> Option<T> {
        let v = self.opt::<_, OwnedValue>(n, PROPERTIES, "Get", &(of, what)).await?;
        T::try_from(v).ok()
    }
    /// A boolean mutation call. Every path sends the native request once.
    async fn mutate<B>(&self, n: &Node, of: &str, what: &str, with: &B) -> Outcome
    where
        B: serde::Serialize + DynamicType,
    {
        match self.call::<_, bool>(n, of, what, with).await {
            Ok(true) => Outcome::Done,
            Ok(false) => Outcome::Rejected,
            Err(Fault::Expired | Fault::Rejected) => Outcome::Rejected,
            Err(Fault::Timeout | Fault::Unknown) => Outcome::Unknown,
        }
    }
    /// A void mutation (a Property Set, as NOCA's Value setter uses).
    async fn mutate_unit<B>(&self, n: &Node, of: &str, what: &str, with: &B) -> Outcome
    where
        B: serde::Serialize + DynamicType,
    {
        match self.rpc(n, of, what, with).await {
            Ok(_) => Outcome::Done,
            Err(Fault::Expired | Fault::Rejected) => Outcome::Rejected,
            Err(Fault::Timeout | Fault::Unknown) => Outcome::Unknown,
        }
    }
    async fn name(&self, n: &Node) -> String {
        self.get(n, ACCESSIBLE, "Name").await.unwrap_or_default()
    }
    async fn state(&self, n: &Node) -> u64 {
        let s: Vec<u32> = self.opt(n, ACCESSIBLE, "GetState", &()).await.unwrap_or_default();
        s.iter().take(2).enumerate().fold(0, |a, (i, &x)| a | (x as u64) << (32 * i))
    }
    async fn state_opt(&self, n: &Node) -> Option<u64> {
        let s: Vec<u32> = self.call(n, ACCESSIBLE, "GetState", &()).await.ok()?;
        Some(s.iter().take(2).enumerate().fold(0, |a, (i, &x)| a | (x as u64) << (32 * i)))
    }
    async fn role(&self, n: &Node) -> Option<u32> {
        self.call(n, ACCESSIBLE, "GetRole", &()).await.ok()
    }
    async fn attributes(&self, n: &Node) -> Option<HashMap<String, String>> {
        self.call(n, ACCESSIBLE, "GetAttributes", &()).await.ok()
    }
    async fn interfaces(&self, n: &Node) -> Option<Vec<String>> {
        let raw: Vec<String> = self.call(n, ACCESSIBLE, "GetInterfaces", &()).await.ok()?;
        Some(raw.into_iter().map(|i| normalize_interface(&i)).collect())
    }
    /// Reads child count first and requests only the child indices that fit
    /// the remaining node budget, checking the deadline at every call.
    async fn kids(&self, n: &Node, limit: usize) -> Vec<Node> {
        if expired() || limit == 0 {
            return vec![];
        }
        let many: i32 = self.get(n, ACCESSIBLE, "ChildCount").await.unwrap_or(0);
        let total = many.max(0) as usize;
        if total == 0 {
            return vec![];
        }
        let want = total.min(limit).min(10_000);
        let one = |(bus, path): (String, OwnedObjectPath)| Node { bus, path: path.as_str().to_string() };
        // One children call when the list is small; otherwise only the
        // indices that fit the remaining budget, never the whole huge list.
        if total <= want && want <= 400 {
            let got: Vec<(String, OwnedObjectPath)> = self.call(n, ACCESSIBLE, "GetChildren", &()).await.unwrap_or_default();
            return got.into_iter().take(want).map(one).collect();
        }
        let chunks = (0..want as i32).collect::<Vec<_>>();
        let mut out = Vec::with_capacity(want);
        for chunk in chunks.chunks(64) {
            if expired() {
                break;
            }
            let got = join_all(chunk.iter().map(|i| async move { self.opt::<_, (String, OwnedObjectPath)>(n, ACCESSIBLE, "GetChildAtIndex", &(*i,)).await })).await;
            out.extend(got.into_iter().flatten().map(one));
        }
        out
    }
    async fn pid(&self, bus: &str) -> u32 {
        let m = self
            .rpc(&Node { bus: "org.freedesktop.DBus".into(), path: "/org/freedesktop/DBus".into() }, "org.freedesktop.DBus", "GetConnectionUnixProcessID", &(bus,))
            .await;
        m.ok().and_then(|m| m.body().deserialize().ok()).unwrap_or(0)
    }
    /// Native interfaces, states, attributes and machine-readable action
    /// names. Protected fields come from the password role or protection
    /// attributes; a failed attribute query counts as protected.
    async fn caps(&self, n: &Node) -> Option<Caps> {
        if expired() {
            return None;
        }
        let ((role, state, interfaces), attrs) = join(join3(self.role(n), self.state_opt(n), self.interfaces(n)), self.attributes(n)).await;
        let role = role?;
        let state = state?;
        let interfaces = interfaces?;
        let protected = protected_attrs(role, attrs.as_ref());
        let mut actions = Vec::new();
        if !expired() && interfaces.iter().any(|i| i == "action") {
            let many: i32 = self.get(n, ACTION, "NActions").await.unwrap_or(0);
            let count = many.clamp(0, 64) as i32;
            for i in 0..count {
                if expired() {
                    break;
                }
                if let Some(name) = self.opt::<_, String>(n, ACTION, "GetName", &(i,)).await {
                    actions.push((i, name.clone(), native_action(&name)));
                }
            }
        }
        Some(Caps { role, state, interfaces, actions, protected })
    }
    /// A lighter capability read for a single advertised action.
    async fn has_action(&self, n: &Node, menu: bool) -> Option<i32> {
        let (role, state, interfaces) = join3(self.role(n), self.state_opt(n), self.interfaces(n)).await;
        let (role, state, interfaces) = (role?, state?, interfaces?);
        if state & state::DEFUNCT != 0 || !interfaces.iter().any(|i| i == "action") {
            return None;
        }
        let _ = role;
        let many: i32 = self.get(n, ACTION, "NActions").await.unwrap_or(0);
        let (mut press, mut invoke, mut show_menu) = (None, None, None);
        for i in 0..many.clamp(0, 64) {
            if expired() {
                break;
            }
            if let Some(name) = self.opt::<_, String>(n, ACTION, "GetName", &(i,)).await {
                match native_action(&name) {
                    Some(Action::Press) if press.is_none() => press = Some(i),
                    Some(Action::Invoke) if invoke.is_none() => invoke = Some(i),
                    Some(Action::ShowMenu) if show_menu.is_none() => show_menu = Some(i),
                    _ => {}
                }
            }
        }
        if menu { show_menu } else { press.or(invoke) }
    }
    /// Is the accessibility bus connection still usable?
    pub fn alive(&self) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(500));
        let n = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        zbus::block_on(async { self.call::<_, u32>(&n, ACCESSIBLE, "GetRole", &()).await.is_ok() })
    }
    /// The app in front and its window; Swooplet itself does not count.
    /// `owner`: the process of the window in front, if known.
    /// `title`: its exact window title, used to pick the right app when a
    /// sandbox wrapper or another display has a different AT-SPI process id.
    pub fn front(&self, owner: Option<u32>, title: Option<&str>) -> Option<(Node, Node)> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let me = std::process::id();
        let want = title.map(title_key).filter(|t| !t.is_empty());
        zbus::block_on(async {
            let apps = self.kids(&root, 200).await;
            let all = join_all(apps.into_iter().map(|a| {
                let want = want.clone();
                async move {
                    let (pid, name) = join(self.pid(&a.bus), self.name(&a)).await;
                    if pid == 0 || pid == me || NOT_APPS.contains(&name.as_str()) {
                        return None;
                    }
                    let windows: Vec<Node> = self.kids(&a, 100).await;
                    let names = join_all(windows.iter().map(|w| self.name(w))).await;
                    let states = join_all(windows.iter().map(|w| self.state_opt(w))).await;
                    let mut best: Option<(u8, u8, u32, Node, Node)> = None;
                    for ((w, wn), st) in windows.iter().cloned().zip(names).zip(states) {
                        let Some(st) = st else { continue };
                        if st & state::DEFUNCT != 0 {
                            continue;
                        }
                        let active = st & state::ACTIVE != 0;
                        let focused = st & state::FOCUSED != 0;
                        let wl = title_key(&wn);
                        // Exact normalized title; a different title never selects
                        // another window.
                        let title_match = want.as_deref().is_some_and(|t| !wl.is_empty() && wl == t);
                        let pid_match = owner.is_some_and(|o| o == pid);
                        if !title_match && !pid_match && !(active && owner.is_none()) {
                            continue;
                        }
                        let score = if title_match { 0 } else if pid_match && (active || focused) { 1 } else if pid_match { 2 } else { 3 };
                        let unnamed = u8::from(wl.is_empty());
                        if best.as_ref().is_none_or(|b| (score, unnamed, pid) < (b.0, b.1, b.2)) {
                            best = Some((score, unnamed, pid, a.clone(), w));
                        }
                    }
                    // A single window of the exact process counts only when no
                    // title was expected; a mismatched title never picks it.
                    if best.is_none() && owner == Some(pid) && want.is_none() && windows.len() == 1 {
                        best = Some((1, 0, pid, a.clone(), windows[0].clone()));
                    }
                    best
                }
            }))
            .await;
            let all: Vec<_> = all.into_iter().flatten().collect();
            let mut best: Option<(u8, u8, u32, Node, Node)> = None;
            for item in all {
                if best.as_ref().is_none_or(|b| (item.0, item.1, item.2) < (b.0, b.1, b.2)) {
                    best = Some(item);
                }
            }
            best.map(|f| (f.3, f.4))
        })
    }
    /// Is the accessibility bus connection still alive and usable?
    pub fn ready_to_use(&self) -> bool {
        self.alive()
    }
    /// The app of this process and its window with this exact title, also when it is not in front.
    pub fn window(&self, owner: u32, title: &str) -> Option<(Node, Node)> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let want = title_key(title);
        zbus::block_on(async {
            let apps = self.kids(&root, 200).await;
            let pids = join_all(apps.iter().map(|a| self.pid(&a.bus))).await;
            // Exact PID match must be unique (the same process-generation
            // identity NOCA uses to reject duplicates and PID reuse).
            let matches: Vec<usize> = apps.iter().enumerate().zip(&pids).filter(|(_, p)| **p == owner).map(|((i, _), _)| i).collect();
            if matches.len() != 1 {
                return None;
            }
            let i = matches[0];
            let app = apps[i].clone();
            let windows = self.kids(&app, 100).await;
            let names = join_all(windows.iter().map(|w| self.name(w))).await;
            let states = join_all(windows.iter().map(|w| self.state_opt(w))).await;
            let found = windows.iter().zip(names.iter()).zip(states.iter()).position(|((_, n), st)| st.is_some_and(|s| s & state::DEFUNCT == 0) && title_key(n) == want);
            let idx = match found {
                Some(idx) => idx,
                None if windows.len() == 1 && want.is_empty() => 0,
                None => return None,
            };
            (self.pid(&app.bus).await == owner).then(|| (app, windows[idx].clone()))
        })
    }
    /// A running program and its first window, by name. For switching to it
    /// without launching it again (a browser would open a new tab).
    pub fn app_window(&self, want: &str) -> Option<(Node, Node)> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let want = want.to_lowercase();
        zbus::block_on(async {
            let apps = self.kids(&root, 200).await;
            let names = join_all(apps.iter().map(|a| self.name(a))).await;
            let exact = names.iter().position(|n| n.to_lowercase() == want);
            let i = exact.or_else(|| names.iter().position(|n| {
                let n = n.to_lowercase();
                !n.is_empty() && (n.contains(&want) || want.contains(&n))
            }))?;
            let windows = self.kids(&apps[i], 100).await;
            let mut scored = Vec::new();
            for w in windows {
                let (st, name) = join(self.state(&w), self.name(&w)).await;
                if st & state::DEFUNCT != 0 {
                    continue;
                }
                let score = (st & state::ACTIVE != 0) as i32 * 4 - name.to_lowercase().contains("pinned") as i32 * 2;
                scored.push((score, w));
            }
            scored.sort_by_key(|(score, _)| -*score);
            scored.into_iter().next().map(|(_, w)| (apps[i].clone(), w))
        })
    }
    async fn editable_caps(&self, n: &Node) -> Option<(Caps, bool)> {
        let caps = self.caps(n).await?;
        if caps.state & state::DEFUNCT != 0 {
            return None;
        }
        let writable = caps.has_interface("editabletext") && caps.state & state::EDITABLE != 0 && !caps.protected;
        Some((caps, writable))
    }
    async fn is_protected_node(&self, n: &Node) -> bool {
        let (role, attrs) = join(self.role(n), self.attributes(n)).await;
        protected_attrs(role.unwrap_or(0), attrs.as_ref())
    }
    /// Adds text where the cursor of a field is, without the keyboard. Only
    /// advertised EditableText fields that are not protected are changed.
    pub fn insert(&self, n: &Node, t: &str) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let Some((_, writable)) = self.editable_caps(n).await else { return false };
            if !writable {
                return false;
            }
            let at: i32 = self.get(n, TEXT, "CaretOffset").await.unwrap_or(0);
            self.mutate(n, EDITABLE, "InsertText", &(at.max(0), t, t.chars().count() as i32)).await == Outcome::Done
        })
    }
    pub fn gone(&self, n: &Node) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(async {
            match self.state_opt(n).await {
                None => true,
                Some(s) => s == 0 || s & state::DEFUNCT != 0,
            }
        })
    }
    pub fn names(&self, n: &Node) -> String {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(self.name(n))
    }
    /// Names of all programs that are open.
    pub fn open_apps(&self) -> Vec<String> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        zbus::block_on(async {
            let apps = self.kids(&root, 200).await;
            join_all(apps.iter().map(|a| self.name(a))).await
        })
    }
    /// Some toolkits only know places inside their window.
    pub fn knows_only_window(&self, app: &Node) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(500));
        let of = "org.a11y.atspi.Application";
        let (kit, version): (Option<String>, Option<String>) = zbus::block_on(join(self.get(app, of, "ToolkitName"), self.get(app, of, "Version")));
        kit.is_some_and(|k| k.eq_ignore_ascii_case("gtk")) && version.is_some_and(|v| v.starts_with('4') || v.starts_with('5'))
    }
    pub fn rect(&self, n: &Node, at: Option<(f64, f64)>) -> Option<Rect> {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(self.extents(n, at.map_or(0, |_| 1), at.unwrap_or_default()))
    }
    /// The place of a menu's title, such as "File".
    pub fn title_rect(&self, bars: &[Node], title: &str, at: Option<(f64, f64)>) -> Option<Rect> {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(async {
            for b in bars {
                for top in self.kids(b, 100).await {
                    if self.name(&top).await == title {
                        return self.extents(&top, at.map_or(0, |_| 1), at.unwrap_or_default()).await;
                    }
                }
            }
            None
        })
    }
    async fn extents(&self, n: &Node, places: u32, at: (f64, f64)) -> Option<Rect> {
        let ((x, y, w, h),): ((i32, i32, i32, i32),) = self.call(n, COMPONENT, "GetExtents", &(places,)).await.ok()?;
        (w > 0 && h > 0 && x > -30000 && y > -30000).then_some(Rect { x: x as f64 + at.0, y: y as f64 + at.1, w: w as f64, h: h as f64 })
    }

    /// Everything in a window from top to bottom, in the same words as in training, its menu bars and its table.
    pub fn read(&self, window: &Node, at: Option<(f64, f64)>, time: Duration) -> Read {
        let until = Instant::now() + time;
        let _bound = Bound::until(until);
        let w = Walk { until, left: AtomicI32::new(1600), places: at.map_or(0, |_| 1), at: at.unwrap_or_default(), bars: Mutex::default(), sheet: Mutex::default(), place: Mutex::default() };
        let found = zbus::block_on(self.walk(window.clone(), &w, 0, false));
        let (place, selected) = w.place.into_inner().unwrap().unzip();
        let sheet = if Instant::now() < until { w.sheet.into_inner().unwrap().map(|t| zbus::block_on(self.sheet(&t, selected.as_deref().unwrap_or("")))) } else { None };
        Read { found, bars: w.bars.into_inner().unwrap(), place: place.filter(|_| sheet.is_some()), sheet }
    }
    async fn cell(&self, table: &Node, row: usize, column: usize) -> String {
        let of = "org.a11y.atspi.Table";
        let Some((bus, path)) = self.opt::<_, (String, OwnedObjectPath)>(table, of, "GetAccessibleAt", &(row as i32, column as i32)).await else { return String::new() };
        self.text(&Node { bus, path: path.as_str().into() }, 24).await.replace(['\n', '|', ','], " ").trim().to_string()
    }
    /// A spreadsheet in one line: its name, what is selected, how far it goes and the names of its columns.
    async fn sheet(&self, t: &Node, selected: &str) -> String {
        let name = self.name(t).await;
        let mut line = format!("sheet {}", name.strip_prefix("Sheet ").unwrap_or(&name));
        if !selected.is_empty() {
            line += &format!(" | selected {selected}");
        }
        if expired() {
            return line;
        }
        let heads: Vec<String> = join_all((0..26).map(|c| self.cell(t, 0, c))).await.into_iter().take_while(|h| !h.is_empty()).collect();
        if heads.is_empty() {
            return line;
        }
        let (mut last, mut from, mut many) = (0, 1, 24);
        while from < 1500 && !expired() {
            let full = join_all((from..from + many).map(|r| async move { join_all((0..2).map(|c| self.cell(t, r, c))).await.iter().any(|x| !x.is_empty()) })).await;
            let Some(i) = full.iter().rposition(|f| *f) else { break };
            last = from + i;
            (from, many) = (from + many, many * 2);
        }
        let names: Vec<String> = heads.iter().enumerate().map(|(i, h)| format!("{} {h}", column(i))).collect();
        line + &format!(" | data A1:{}{} | {}", column(heads.len() - 1), last + 1, names.join(", "))
    }
    fn walk<'a>(&'a self, n: Node, w: &'a Walk, deep: u32, caption_child: bool) -> BoxFuture<'a, Vec<Found>> {
        Box::pin(async move {
            if deep > 45 || expired() || Instant::now() > w.until || w.left.fetch_sub(1, Relaxed) <= 0 {
                return vec![];
            }
            let (kind, now, mut name) = join3(self.role(&n), self.state(&n), self.name(&n)).await;
            let kind = kind.unwrap_or(0);
            // defunct elements are gone: never walk or act on them
            if now & state::DEFUNCT != 0 {
                return vec![];
            }
            if kind == role::MENU_BAR {
                w.bars.lock().unwrap().push(n);
                return vec![];
            }
            let shown = now & state::SHOWING != 0;
            if kind == role::TABLE && shown && self.get::<i32>(&n, ACCESSIBLE, "ChildCount").await.unwrap_or(0) > 100_000 {
                *w.sheet.lock().unwrap() = Some(n); // its cells have their own names, such as B5
                return vec![];
            }
            // a tab holds its page, also when the row of tabs itself is hidden
            if (deep > 0 && !shown && kind != role::PAGE_TAB) || matches!(kind, role::SCROLL_BAR | role::SEPARATOR) {
                return vec![];
            }
            // Window caption buttons (Minimize / Maximize / Restore / Close)
            // belong to the desktop frame, not the app's content: listing
            // them invites accidental window closing and bloats the list.
            if caption_child && matches!(kind, role::BUTTON | role::MENU_BUTTON | role::TOGGLE_BUTTON | role::MENU) {
                return vec![];
            }
            let editable = now & state::EDITABLE != 0;
            let kind_role = match kind {
                role::BUTTON | role::MENU_BUTTON | role::TOGGLE_BUTTON | role::MENU => "button",
                role::CHECK_BOX | role::SWITCH | role::CHECK_MENU_ITEM => "checkbox",
                role::RADIO_BUTTON | role::LIST_ITEM | role::TABLE_CELL | role::TABLE_ROW | role::TREE_ITEM => "item",
                role::PAGE_TAB => "tab",
                role::LINK => "link",
                role::COMBO_BOX => "dropdown",
                role::SLIDER => "slider",
                role::MENU_ITEM | role::RADIO_MENU_ITEM => "menu item",
                role::DESKTOP_ICON | role::ICON | role::IMAGE => "icon",
                role::PASSWORD => "password field",
                role::SPIN_BUTTON | role::TERMINAL => "field",
                role::ENTRY | role::TEXT if editable => "field",
                role::LABEL | role::HEADING | role::STATIC | role::TEXT | role::ENTRY => "text",
                role::VIDEO => "video",
                _ if editable && now & state::MULTI_LINE != 0 => "field",
                _ => "",
            };
            // Protection attributes matter for roles that can expose text or
            // a value; other roles keep their old attribute-free fast path.
            let textish = editable
                || matches!(
                    kind,
                    role::PASSWORD | role::ENTRY | role::TEXT | role::STATIC | role::LABEL | role::HEADING | role::SPIN_BUTTON | role::SLIDER | role::COMBO_BOX | role::TERMINAL
                );
            let class_needed = matches!(kind_role, "button") || kind == role::PANEL;
            let mut attrs: Option<HashMap<String, String>> = None;
            if textish || class_needed {
                attrs = self.attributes(&n).await;
            }
            let protected = textish && protected_attrs(kind, attrs.as_ref());
            // Browser extension icon buttons add dozens of noisy entries
            // ("… access to this site") to the browser toolbar, and browser
            // ImageButton controls include window/dialog close buttons that
            // must not be mistaken for page content by the safety checks.
            if kind_role == "button" && attrs.as_ref().is_some_and(|a| a.get("class").is_some_and(|c| c == "ToolbarActionView" || c == "ImageButton")) {
                return vec![];
            }
            let whole = matches!(kind_role, "link" | "text" | "checkbox" | "slider" | "dropdown" | "field" | "password field" | "video") || (matches!(kind_role, "button" | "menu item" | "icon") && !name.trim().is_empty());
            let caption_panel = kind == role::PANEL && attrs.as_ref().is_some_and(|a| a.get("class").is_some_and(|c| c == "BrowserFrameViewLinuxNative"));
            let kids = if whole { vec![] } else { self.kids(&n, w.left.load(Relaxed).max(0) as usize).await };
            let mut inside: Vec<Found> = join_all(kids.into_iter().map(|k| self.walk(k, w, deep + 1, caption_panel))).await.into_iter().flatten().collect();
            if kind_role.is_empty() || now & state::SENSITIVE == 0 {
                if matches!(kind_role, "field" | "password field" | "text" | "dropdown") && !protected {
                    // right after it has started, a spreadsheet program shows its boxes in grey
                    self.keep_place(&n, w).await;
                }
                return inside;
            }
            let mut value = String::new();
            if name.trim().is_empty() {
                name = self.get(&n, ACCESSIBLE, "Description").await.unwrap_or_default();
            }
            if kind_role == "video" && name.trim().is_empty() {
                name = "video player".into();
            }
            match kind_role {
                // a row or a button without a name is called like the words in it
                "item" | "button" | "menu item" if name.trim().is_empty() => name = inside.iter().find(|f| f.role == "text").or(inside.first()).map(|f| f.name.clone()).unwrap_or_default(),
                "text" if name.trim().is_empty() => name = if protected { String::new() } else { self.text(&n, 80).await },
                "checkbox" => value = if now & (state::CHECKED | state::PRESSED) != 0 { "on" } else { "off" }.into(),
                "dropdown" => {
                    if !protected {
                        value = self.text(&n, 40).await;
                        if value.is_empty() {
                            // in some programs the words belong to a field inside
                            value = join_all(self.kids(&n, 16).await.iter().map(|k| self.text(k, 40))).await.into_iter().find(|t| !t.is_empty()).unwrap_or_default();
                        }
                    }
                    if is_place(&value) {
                        self.keep_place(&n, w).await;
                    }
                }
                "slider" => {
                    if !protected {
                        if let Some((a, b, v)) = self.range(&n).await {
                            let safe = |x: f64| x.is_finite() && x.abs() <= 9_007_199_254_740_991.0;
                            if safe(a) && safe(b) && safe(v) {
                                value = format!("{:.0}", if b > a { (v - a) / (b - a) * 100.0 } else { v });
                            }
                        }
                    }
                }
                "field" | "password field" => {
                    let secret = protected || kind == role::PASSWORD; // protected fields are never read
                    if name.trim().is_empty() {
                        name = self.label(&n).await.unwrap_or(if secret { "Password" } else if kind == role::TERMINAL { "Terminal" } else if now & state::MULTI_LINE != 0 { "Text" } else { "Field" }.into());
                    }
                    if !secret {
                        value = Some(self.text(&n, 60).await).filter(|v| !v.trim().is_empty()).unwrap_or("empty".into());
                    }
                    if name == "Field" && is_place(&value) {
                        self.keep_place(&n, w).await;
                        name = "Name Box".into();
                    }
                }
                _ => {}
            }
            if kind_role == "tab" {
                // Chrome appends hover-card memory stats to the accessible
                // name; keep the tab's actual title so it stays short and clear.
                if let Some(cut) = name.rfind(" - Memory usage - ") {
                    name.truncate(cut);
                }
                // a tab is one thing: its close button and icons are not separate entries
                inside.clear();
                if !shown {
                    return inside;
                }
            }
            if kind_role == "item" {
                // in a row, keep what can be pressed and leave out its plain words
                inside.retain(|f| !matches!(f.role, "text" | "item" | "icon"));
            } else if matches!(kind_role, "button" | "menu item") {
                inside.clear();
            }
            if !name.trim().is_empty() {
                let kind_role = if kind_role == "field" && name.to_lowercase().contains("search") { "search field" } else { kind_role };
                let rect = self.extents(&n, w.places, w.at).await;
                inside.insert(0, Found { node: n, rect, role: kind_role, name, value });
            }
            inside
        })
    }
    /// Remembers this box, or the one inside it, when it says something like "B5".
    async fn keep_place(&self, n: &Node, w: &Walk) {
        for n in std::iter::once(n.clone()).chain(self.kids(n, 5).await.into_iter()) {
            let says = self.text(&n, 40).await;
            if is_place(&says) {
                *w.place.lock().unwrap() = Some((n, says));
                return;
            }
        }
    }
    /// What a field says now, and whether it can be used.
    pub fn says(&self, n: &Node) -> (String, bool) {
        let _bound = Bound::for_time(Duration::from_millis(800));
        let (t, now) = zbus::block_on(join(self.text(n, 40), self.state(n)));
        (t, now & state::SENSITIVE != 0 && now & state::DEFUNCT == 0)
    }
    async fn text(&self, n: &Node, most: i32) -> String {
        if expired() {
            return String::new();
        }
        let t: String = self.opt(n, TEXT, "GetText", &(0i32, most)).await.unwrap_or_default();
        if !t.is_empty() {
            return t;
        }
        // LibreOffice says nothing when it is asked for more letters than there are
        let many: i32 = self.get(n, TEXT, "CharacterCount").await.unwrap_or(0);
        if many <= 0 || many >= most {
            return t;
        }
        self.opt(n, TEXT, "GetText", &(0i32, many)).await.unwrap_or_default()
    }
    async fn range(&self, n: &Node) -> Option<(f64, f64, f64)> {
        let (a, b, v) = join3(self.get(n, VALUE, "MinimumValue"), self.get(n, VALUE, "MaximumValue"), self.get(n, VALUE, "CurrentValue")).await;
        Some((a?, b?, v?))
    }
    /// What a field without a name is called: its grey hint, or the label next to it.
    async fn label(&self, n: &Node) -> Option<String> {
        let more: HashMap<String, String> = self.call(n, ACCESSIBLE, "GetAttributes", &()).await.ok()?;
        if let Some(p) = more.get("placeholder-text").filter(|p| !p.trim().is_empty()) {
            return Some(p.clone());
        }
        let all: Vec<(u32, Vec<(String, OwnedObjectPath)>)> = self.call(n, ACCESSIBLE, "GetRelationSet", &()).await.ok()?;
        let (bus, path) = all.into_iter().find(|r| r.0 == 2)?.1.into_iter().next()?;
        Some(self.name(&Node { bus, path: path.as_str().into() }).await).filter(|s| !s.trim().is_empty())
    }
    /// The titles of these menu bars, to begin a walk through the menus.
    pub fn menu_titles(&self, bars: &[Node]) -> menus::Walk<Node> {
        let _bound = Bound::for_time(Duration::from_millis(600));
        menus::Walk::new(zbus::block_on(join_all(bars.iter().map(|b| self.kids(b, 100)))).into_iter().flatten().collect())
    }
    /// Goes on with the walk through the menus, submenus as well, for as long as there is time.
    pub fn menus(&self, walk: &mut menus::Walk<Node>, until: Instant) {
        let _bound = Bound::until(until);
        while !walk.done() && Instant::now() < until {
            let asks = walk.batch(100);
            let said = zbus::block_on(join_all(asks.iter().map(|a| join3(self.name(&a.node), self.state(&a.node), self.kids(&a.node, 100)))));
            for (ask, (name, state, inside)) in asks.into_iter().zip(said) {
                walk.tell(ask, Entry { name, usable: state & state::SENSITIVE != 0 && state & state::DEFUNCT == 0, inside });
            }
        }
    }

    // ---------- doing ----------

    /// Presses something without the mouse, using exactly the native action
    /// advertised by its interface and action name. `menu`: opens its
    /// right-click menu (`show-menu`/`show-context-menu`/`popup-menu`).
    /// A single left click tries advertised `press` then `invoke`; unknown
    /// action names are never guessed. The native call is sent at most once.
    pub fn press(&self, n: &Node, menu: bool) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            if self.gone_now(n).await {
                return false;
            }
            let Some(index) = self.has_action(n, menu).await else { return false };
            self.mutate(n, ACTION, "DoAction", &(index,)).await == Outcome::Done
        })
    }
    async fn gone_now(&self, n: &Node) -> bool {
        match self.state_opt(n).await {
            None => true,
            Some(s) => s == 0 || s & state::DEFUNCT != 0,
        }
    }
    /// Focuses through Component.GrabFocus only when the element advertises
    /// the Component interface and the `focusable` state.
    pub fn focus(&self, n: &Node) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let (state, interfaces) = join(self.state_opt(n), self.interfaces(n)).await;
            let (Some(state), Some(interfaces)) = (state, interfaces) else { return false };
            if state & state::DEFUNCT != 0 || state & state::FOCUSABLE == 0 || !interfaces.iter().any(|i| i == "component") {
                return false;
            }
            self.mutate(n, COMPONENT, "GrabFocus", &()).await == Outcome::Done
        })
    }
    /// EditableText interface + editable state + not protected.
    pub fn can_write(&self, n: &Node) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(700));
        zbus::block_on(async { self.editable_caps(n).await.is_some_and(|(_, writable)| writable) })
    }
    /// Is this node, right now, a text field that really has the
    /// keyboard? Role, editable and focused must all say so. GrabFocus
    /// answering true is not proof: Chromium can accept it while the
    /// page body keeps the keyboard, and a Ctrl+A sent on that word
    /// selects the whole page blue. A terminal is left out on purpose:
    /// Ctrl+A there means "start of line", not select all.
    pub fn verified_field(&self, n: &Node) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(self.verified(n))
    }
    async fn verified(&self, n: &Node) -> bool {
        let (kind, now) = join(self.role(n), self.state_opt(n)).await;
        let field = matches!(kind, Some(role::ENTRY | role::TEXT | role::PASSWORD | role::SPIN_BUTTON | role::COMBO_BOX));
        field && now.is_some_and(|now| now & state::DEFUNCT == 0 && now & (state::EDITABLE | state::FOCUSED) == state::EDITABLE | state::FOCUSED)
    }
    /// Any of these nodes a verified focused field? The places from the
    /// last screen read include the address bar and the page's search
    /// box, however deep in the page they sit.
    pub fn focused_among(&self, nodes: &[Node]) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(800));
        zbus::block_on(async { join_all(nodes.iter().map(|n| self.verified(n))).await.into_iter().any(|v| v) })
    }
    async fn below_all(&self, root: &Node, deep: u32) -> Vec<Node> {
        let mut all = vec![root.clone()];
        let mut edge = vec![root.clone()];
        for _ in 0..deep {
            if expired() {
                break;
            }
            let budget = 2400usize.saturating_sub(all.len());
            if budget == 0 {
                break;
            }
            let kids: Vec<Node> = join_all(edge.iter().map(|k| self.kids(k, budget.min(600)))).await.into_iter().flatten().take(600).collect();
            if kids.is_empty() || all.len() > 2400 {
                break;
            }
            all.extend(kids.iter().cloned());
            edge = kids;
        }
        all
    }
    /// The field the program itself has chosen in this window, if any:
    /// focused, editable, and a text-field role. None means the keyboard
    /// is on the page body or a button, where Ctrl+A must never go.
    pub fn focused_editable(&self, window: &Node) -> Option<Node> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let all = self.below_all(window, 14).await;
            let yes = join_all(all.iter().map(|n| self.verified(n))).await;
            all.into_iter().zip(yes).find(|(_, v)| *v).map(|(n, _)| n)
        })
    }
    pub fn checked(&self, n: &Node) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(self.state(n)) & (state::CHECKED | state::PRESSED) != 0
    }
    /// Sets a slider through the Value interface when it is advertised,
    /// writable (not read-only) and not protected, with a finite numeric value.
    pub fn slide(&self, n: &Node, percent: f64) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let ((role, state, interfaces), attrs) = join(join3(self.role(n), self.state_opt(n), self.interfaces(n)), self.attributes(n)).await;
            let (Some(role), Some(state), Some(interfaces)) = (role, state, interfaces) else { return false };
            if state & state::DEFUNCT != 0 || state & state::READ_ONLY != 0 || protected_attrs(role, attrs.as_ref()) || !interfaces.iter().any(|i| i == "value") {
                return false;
            }
            let Some((a, b, _)) = self.range(n).await else { return false };
            if ![a, b, percent].iter().all(|v| v.is_finite()) {
                return false;
            }
            let v = a + (b - a) * percent.clamp(0.0, 100.0) / 100.0;
            if !v.is_finite() || v.abs() > 9_007_199_254_740_991.0 {
                return false;
            }
            self.mutate_unit(n, PROPERTIES, "Set", &(VALUE, "CurrentValue", Value::from(v))).await == Outcome::Done
        })
    }
    /// Puts a new text into a field. Only advertised EditableText fields that
    /// are editable and not protected are changed; the native call is sent once.
    pub fn fill(&self, n: &Node, t: &str) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let Some((_, writable)) = self.editable_caps(n).await else { return false };
            if !writable {
                return false;
            }
            self.mutate(n, EDITABLE, "SetTextContents", &(t,)).await == Outcome::Done
        })
    }
    /// Looks for something with this name below `n`, also in closed menus.
    pub fn below(&self, n: &Node, name: &str) -> Option<Node> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let mut next = vec![n.clone()];
            for _ in 0..6 {
                if expired() {
                    break;
                }
                let kids: Vec<Node> = join_all(next.iter().map(|k| self.kids(k, 100))).await.into_iter().flatten().take(300).collect();
                let names = join_all(kids.iter().map(|k| self.name(k))).await;
                if let Some(i) = names.iter().position(|x| x.trim().eq_ignore_ascii_case(name.trim())) {
                    return Some(kids[i].clone());
                }
                next = kids;
            }
            None
        })
    }
    // ---------- working beside the person (no mouse, no keyboard, no focus) ----------
    // Everything below talks to the app itself through AT-SPI. None of it moves
    // the person's pointer, takes their keyboard, or brings a window to the
    // front: that is what makes it usable in the background on Wayland, where
    // the portal/libei seat input and GrabFocus would steal all three.

    /// The whole text of a field (never a password or protected: those are not read).
    pub fn text_of(&self, n: &Node) -> Option<String> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(self.text_of_async(n))
    }
    async fn text_of_async(&self, n: &Node) -> Option<String> {
        let (role, attrs) = join(self.role(n), self.attributes(n)).await;
        if protected_attrs(role.unwrap_or(0), attrs.as_ref()) {
            return None;
        }
        let many: i32 = self.get(n, TEXT, "CharacterCount").await.unwrap_or(0);
        if many <= 0 {
            return Some(String::new());
        }
        self.opt(n, TEXT, "GetText", &(0i32, many.min(200_000))).await
    }
    pub fn caret(&self, n: &Node) -> i32 {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(self.get(n, TEXT, "CaretOffset")).unwrap_or(-1)
    }
    pub fn set_caret(&self, n: &Node, at: i32) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            if self.gone_now(n).await || self.is_protected_node(n).await {
                return false;
            }
            if !self.editable_caps(n).await.is_some_and(|(_, w)| w) {
                return false;
            }
            self.mutate(n, TEXT, "SetCaretOffset", &(at.max(0),)).await == Outcome::Done
        })
    }
    /// What is selected in a field, as (from, to) character places.
    pub fn selection(&self, n: &Node) -> Option<(i32, i32)> {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(async {
            if self.is_protected_node(n).await {
                return None;
            }
            let many: i32 = self.get(n, TEXT, "NSelections").await.unwrap_or(0);
            if many <= 0 {
                return None;
            }
            self.opt::<_, (i32, i32)>(n, TEXT, "GetSelection", &(0i32,)).await.filter(|(a, b)| b > a)
        })
    }
    pub fn select(&self, n: &Node, from: i32, to: i32) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            if self.is_protected_node(n).await || !self.editable_caps(n).await.is_some_and(|(_, w)| w) {
                return false;
            }
            if self.mutate(n, TEXT, "SetSelection", &(0i32, from, to)).await == Outcome::Done {
                return true;
            }
            self.mutate(n, TEXT, "AddSelection", &(from, to)).await == Outcome::Done
        })
    }
    pub fn delete_range(&self, n: &Node, from: i32, to: i32) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            if self.is_protected_node(n).await || !self.editable_caps(n).await.is_some_and(|(_, w)| w) {
                return false;
            }
            self.mutate(n, EDITABLE, "DeleteText", &(from.max(0), to.max(0))).await == Outcome::Done
        })
    }
    /// Puts text into a field at its cursor and checks that it really landed.
    /// Protected fields are refused. A timeout or lost reply after InsertText
    /// was sent is unknown completion: it is never retried through SetTextContents.
    pub fn insert_verified(&self, n: &Node, t: &str) -> bool {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let Some((_, writable)) = self.editable_caps(n).await else { return false };
            if !writable {
                return false;
            }
            let before = self.text_of_async(n).await;
            let at = match (self.get::<i32>(n, TEXT, "CaretOffset").await, &before) {
                (Some(c), _) if c >= 0 => c,
                (_, Some(s)) => s.chars().count() as i32, // no cursor known: at the end, never the start
                _ => 0,
            };
            match self.mutate(n, EDITABLE, "InsertText", &(at.max(0), t, t.chars().count() as i32)).await {
                Outcome::Done => {
                    std::thread::sleep(Duration::from_millis(60));
                    match (&before, self.text_of_async(n).await) {
                        (Some(b), Some(a)) if a.chars().count() >= b.chars().count() + t.chars().count() => return true,
                        (None, _) => return true, // a protected/unreadable field cannot be read back
                        _ => {}
                    }
                }
                Outcome::Unknown => return false, // unknown outcome: never repeated
                Outcome::Rejected => {}
            }
            // A definite refusal may still be set as a whole new text once,
            // spliced at the cursor, with readback.
            let Some(old) = before else { return false };
            let cut = old.char_indices().nth(at as usize).map_or(old.len(), |(i, _)| i);
            let new = format!("{}{t}{}", &old[..cut], &old[cut..]);
            if self.mutate(n, EDITABLE, "SetTextContents", &(&new,)).await != Outcome::Done {
                return false;
            }
            std::thread::sleep(Duration::from_millis(60));
            self.text_of_async(n).await.is_some_and(|a| a == new)
        })
    }
    /// The thing at a place on the screen, inside this window only: a click
    /// found by looking (grounding) can then never land in the person's window,
    /// even when theirs covers this one. Screen places first, then places
    /// counted from the window (GTK 4 only knows those).
    pub fn at_point(&self, window: &Node, x: f64, y: f64) -> Option<Node> {
        let _bound = Bound::for_time(Duration::from_millis(800));
        zbus::block_on(async {
            let hit = |x: i32, y: i32, kind: u32| async move {
                let (bus, path): (String, OwnedObjectPath) = self.opt(window, COMPONENT, "GetAccessibleAtPoint", &(x, y, kind)).await?;
                let n = Node { bus, path: path.as_str().to_string() };
                (n != *window && !n.path.ends_with("/accessible/root")).then_some(n)
            };
            let mut hits = vec![];
            if let Some(n) = hit(x as i32, y as i32, 0).await {
                hits.push(n);
            }
            if let Some((wx, wy, _, _)) = self.opt::<_, (i32, i32, i32, i32)>(window, COMPONENT, "GetExtents", &(0u32,)).await {
                if let Some(n) = hit(x as i32 - wx, y as i32 - wy, 1).await {
                    if !hits.contains(&n) {
                        hits.push(n);
                    }
                }
            }
            // the usable one wins: the other counting often lands on a filler
            for n in &hits {
                let (now, many) = join(self.state_opt(n), self.get::<i32>(n, ACTION, "NActions")).await;
                if now.is_some_and(|s| s & state::DEFUNCT == 0) && (now.is_some_and(|s| s & state::EDITABLE != 0) || many.unwrap_or(0) > 0) {
                    return Some(n.clone());
                }
            }
            hits.into_iter().next()
        })
    }
    pub fn parent(&self, n: &Node) -> Option<Node> {
        let _bound = Bound::for_time(Duration::from_millis(500));
        zbus::block_on(async {
            let (bus, path): (String, OwnedObjectPath) = self.get(n, ACCESSIBLE, "Parent").await?;
            let p = Node { bus, path: path.as_str().to_string() };
            (!p.path.ends_with("/accessible/root")).then_some(p)
        })
    }
    /// Can this be pressed, or written in? (What a found-by-looking click needs.)
    pub fn usable(&self, n: &Node) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(900));
        zbus::block_on(async {
            let Some(caps) = self.caps(n).await else { return false };
            if caps.state & state::DEFUNCT != 0 || caps.state & state::SENSITIVE == 0 {
                return false;
            }
            caps.advertised(Action::Press)
                || caps.advertised(Action::Invoke)
                || caps.advertised(Action::ShowMenu)
                || caps.advertised(Action::Select)
                || caps.advertised(Action::Focus)
                || caps.advertised(Action::SetText)
        })
    }
    /// A button, tab, link or menu item with one of these names in this window,
    /// so that a shortcut (save, reload, back…) can be done by pressing the
    /// thing itself instead of sending keys to the person's keyboard.
    pub fn find_named(&self, window: &Node, names: &[&str]) -> Option<Node> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let all = self.below_all(window, 8).await;
            let of = join_all(all.iter().map(|n| join3(self.role(n), self.state_opt(n), self.name(n)))).await;
            let pressable = |k: u32| matches!(k, role::BUTTON | role::MENU_BUTTON | role::TOGGLE_BUTTON | role::MENU_ITEM | role::PAGE_TAB | role::LINK | role::CHECK_BOX | role::RADIO_BUTTON | role::LIST_ITEM | role::TREE_ITEM);
            let mut found: Option<(usize, Node)> = None;
            for (n, (kind, now, name)) in all.into_iter().zip(of) {
                let (kind, name) = (kind.unwrap_or(0), name.trim().to_lowercase());
                let Some(now) = now else { continue };
                if !pressable(kind) || now & state::DEFUNCT != 0 || now & (state::SENSITIVE | state::SHOWING) != state::SENSITIVE | state::SHOWING {
                    continue;
                }
                if let Some(i) = names.iter().position(|w| name == *w || name.starts_with(&format!("{w} ")) || name.starts_with(&format!("{w}("))) {
                    if found.as_ref().is_none_or(|(j, _)| i < *j) {
                        found = Some((i, n));
                    }
                }
            }
            found.map(|(_, n)| n)
        })
    }
    /// The tabs of a window, in order.
    pub fn tabs(&self, window: &Node) -> Vec<Node> {
        let _bound = Bound::for_time(Duration::from_millis(800));
        zbus::block_on(async {
            // Chrome nests page tabs below several panels and the tab strip.
            let all = self.below_all(window, 10).await;
            let kinds = join_all(all.iter().map(|n| self.role(n))).await;
            all.into_iter().zip(kinds).filter(|(_, k)| *k == Some(role::PAGE_TAB)).map(|(n, _)| n).collect()
        })
    }
    /// Every writable field in this window, in order.
    pub fn editables(&self, window: &Node) -> Vec<Node> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let all = self.below_all(window, 8).await;
            let states = join_all(all.iter().map(|n| self.state_opt(n))).await;
            all.into_iter().zip(states).filter(|(_, s)| s.is_some_and(|s| s & state::DEFUNCT == 0 && s & state::EDITABLE != 0 && s & state::SENSITIVE != 0)).map(|(n, _)| n).collect()
        })
    }
    /// Scrolls this window by moving its scroll bar: no wheel, no pointer.
    /// `by` counts wheel clicks as elsewhere; 0 with top/bottom goes to the end.
    /// True also when it is already at that end (nothing more to scroll).
    pub fn scroll(&self, window: &Node, way: &str, by: u32) -> bool {
        let _bound = Bound::for_time(Duration::from_millis(900));
        zbus::block_on(async {
            let all = self.below_all(window, 8).await;
            let kinds = join_all(all.iter().map(|n| self.role(n))).await;
            let bars: Vec<Node> = all.into_iter().zip(kinds).filter(|(_, k)| *k == Some(role::SCROLL_BAR)).map(|(n, _)| n).collect();
            let across = matches!(way, "left" | "right");
            let mut best: Option<(f64, Node, f64, f64, f64)> = None; // span, bar, low, high, now
            for b in bars {
                let (Some((low, high, now)), Some(r)) = (self.range(&b).await, self.extents(&b, 0, (0.0, 0.0)).await.or(self.extents(&b, 1, (0.0, 0.0)).await)) else { continue };
                if high <= low || (r.w > r.h) != across {
                    continue;
                }
                if best.as_ref().is_none_or(|(span, ..)| high - low > *span) {
                    best = Some((high - low, b, low, high, now));
                }
            }
            let Some((span, bar, low, high, now)) = best else { return false };
            let step: f64 = self.get(&bar, VALUE, "MinimumIncrement").await.unwrap_or(0.0);
            let delta = match (way, by) {
                ("top" | "left", 0) => low - now,
                ("bottom" | "right", 0) => high - now,
                _ => {
                    let one = if step > 0.0 { step * 3.0 } else { span / 50.0 };
                    one * by.max(1) as f64 * if matches!(way, "up" | "left") { -1.0 } else { 1.0 }
                }
            };
            let want = (now + delta).clamp(low, high);
            if (want - now).abs() < f64::EPSILON {
                return true; // already at the end
            }
            if !want.is_finite() || want.abs() > 9_007_199_254_740_991.0 {
                return false;
            }
            if self.mutate_unit(&bar, PROPERTIES, "Set", &(VALUE, "CurrentValue", Value::from(want))).await != Outcome::Done {
                return false;
            }
            std::thread::sleep(Duration::from_millis(80));
            self.range(&bar).await.is_some_and(|(_, _, v)| (v - now).abs() > f64::EPSILON)
        })
    }
    /// Every window of every program: (program, window, title). Swooplet and
    /// the desktop's own frames do not count.
    pub fn all_windows(&self) -> Vec<(Node, Node, String)> {
        let _bound = Bound::for_time(DEFAULT_CALL);
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let me = std::process::id();
        zbus::block_on(async {
            let apps = self.kids(&root, 200).await;
            let all = join_all(apps.into_iter().map(|a| async move {
                let (pid, name) = join(self.pid(&a.bus), self.name(&a)).await;
                if pid == 0 || pid == me || NOT_APPS.contains(&name.as_str()) {
                    return vec![];
                }
                let windows = self.kids(&a, 100).await;
                let names = join_all(windows.iter().map(|w| self.name(w))).await;
                let states = join_all(windows.iter().map(|w| self.state_opt(w))).await;
                windows
                    .into_iter()
                    .zip(names)
                    .zip(states)
                    .filter(|(_, st)| st.is_some_and(|s| s & state::DEFUNCT == 0))
                    .map(|((w, t), _)| (a.clone(), w, t))
                    .collect::<Vec<_>>()
            }))
            .await;
            all.into_iter().flatten().collect()
        })
    }

    /// Changes when the window shows something else.
    pub fn sign(&self, window: &Node) -> (String, usize, usize) {
        let _bound = Bound::for_time(DEFAULT_CALL);
        zbus::block_on(async {
            let (name, kids) = join(self.name(window), self.kids(window, 100)).await;
            let more = join_all(kids.iter().map(|k| self.kids(k, 100))).await.iter().map(Vec::len).sum();
            (name, kids.len(), more)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cells() {
        assert!(["A1", "B12", "AA300", "A1:C10"].iter().all(|c| is_place(c)));
        assert!(["", "10 pt", "Sans", "A", "12", "A1:", "B2C", "H1N1"].iter().all(|c| !is_place(c)));
        assert_eq!([0, 25, 26, 27, 702].map(column), ["A", "Z", "AA", "AB", "AAA"]);
    }
    #[test]
    fn titles_match_exactly_after_direction_marks() {
        let x11 = title_key("\u{200e}\u{202b}تكاليف - YouTube - Google Chrome\u{202c}\u{200e}");
        let atspi = title_key("تكاليف - YouTube - Google Chrome - Kareem");
        assert_eq!(x11, "تكاليف - youtube - google chrome");
        assert_ne!(x11, atspi, "a different title is never treated as the same window");
        assert_eq!(title_key("  A\n\tb  "), "a b");
    }
    #[test]
    fn native_action_names_map_to_semantics_without_guessing_roles() {
        assert_eq!(native_action("click"), Some(Action::Press));
        assert_eq!(native_action("Press"), Some(Action::Press));
        assert_eq!(native_action("toggle"), Some(Action::Press));
        assert_eq!(native_action("check"), Some(Action::Press));
        assert_eq!(native_action("activate"), Some(Action::Invoke));
        assert_eq!(native_action("invoke"), Some(Action::Invoke));
        assert_eq!(native_action("show-menu"), Some(Action::ShowMenu));
        assert_eq!(native_action("show context menu"), Some(Action::ShowMenu));
        assert_eq!(native_action("popup_menu"), Some(Action::ShowMenu));
        assert_eq!(native_action("scroll-down"), Some(Action::ScrollDown));
        assert_eq!(native_action("open"), None);
        assert_eq!(native_action("dodefault"), None);

        let caps = Caps {
            role: role::BUTTON,
            state: state::SENSITIVE,
            interfaces: vec!["action".into()],
            actions: vec![(0, "open".into(), None), (1, "show-menu".into(), Some(Action::ShowMenu))],
            protected: false,
        };
        assert_eq!(caps.click_index(false), None, "unknown names stay unadvertised");
        assert_eq!(caps.click_index(true), Some(1));
        let caps = Caps {
            actions: vec![(2, "activate".into(), Some(Action::Invoke)), (5, "press".into(), Some(Action::Press))],
            ..caps
        };
        assert_eq!(caps.click_index(false), Some(5), "press before invoke");
        let invoke_only = Caps { actions: vec![(7, "activate".into(), Some(Action::Invoke))], ..caps };
        assert_eq!(invoke_only.click_index(false), Some(7));
    }
    #[test]
    fn capabilities_need_native_interfaces_and_states() {
        let base = Caps { role: role::ENTRY, state: state::EDITABLE | state::FOCUSABLE, interfaces: vec!["component".into(), "editabletext".into(), "value".into()], actions: vec![], protected: false };
        assert!(base.advertised(Action::Focus));
        assert!(base.advertised(Action::SetText));
        assert!(base.advertised(Action::SetValue));
        let no_component = Caps { interfaces: vec!["editabletext".into()], ..base.clone() };
        assert!(!no_component.advertised(Action::Focus));
        let not_focusable = Caps { state: state::EDITABLE, ..base.clone() };
        assert!(!not_focusable.advertised(Action::Focus));
        let no_value = Caps { interfaces: vec!["component".into(), "editabletext".into()], ..base.clone() };
        assert!(!no_value.advertised(Action::SetValue), "value needs the Value interface");
        let read_only = Caps { state: state::EDITABLE | state::READ_ONLY, ..base.clone() };
        assert!(!read_only.advertised(Action::SetValue));
        let not_editable = Caps { interfaces: vec!["component".into(), "editabletext".into()], state: state::FOCUSABLE, ..base.clone() };
        assert!(!not_editable.advertised(Action::SetText));
        let protected = Caps { protected: true, ..base };
        assert!(!protected.advertised(Action::SetText));
        assert!(!protected.advertised(Action::SetValue));
    }
    #[test]
    fn protected_fields_are_recognised_from_role_or_attributes() {
        let empty = HashMap::new();
        assert!(is_protected(role::PASSWORD, Some(&empty)));
        assert!(is_protected(role::TEXT, None), "unknown attributes stay protected");
        for key in ["password", "protected", "is-password", "text-model"] {
            for value in ["1", "true", "yes", "password", "protected", " YES "] {
                let attrs = HashMap::from([(key.to_string(), value.to_string())]);
                assert!(is_protected(role::ENTRY, Some(&attrs)), "{key}={value}");
            }
        }
        let normal = HashMap::from([("class".to_string(), "entry".to_string())]);
        assert!(!is_protected(role::ENTRY, Some(&normal)));
    }
    #[test]
    fn interface_and_action_names_are_normalised() {
        assert_eq!(normalize_interface("org.a11y.atspi.EditableText"), "editabletext");
        assert_eq!(normalize_interface(" Component "), "component");
        assert_eq!(normalize_native_name("Show context-menu"), "show_context_menu");
    }
}
