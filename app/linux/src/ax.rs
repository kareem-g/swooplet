//! Reads apps through AT-SPI, the accessibility service of Linux desktops. It works the same on X11 and Wayland.
use futures_util::future::{BoxFuture, join, join_all, join3};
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

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ACTION: &str = "org.a11y.atspi.Action";
const COMPONENT: &str = "org.a11y.atspi.Component";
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
    pub const FOCUSED: u64 = 1 << 12;
    pub const MULTI_LINE: u64 = 1 << 17;
    pub const PRESSED: u64 = 1 << 20;
    pub const SENSITIVE: u64 = 1 << 24;
    pub const SHOWING: u64 = 1 << 25;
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

impl Ax {
    pub fn new() -> Result<Ax, String> {
        zbus::block_on(async {
            let s = Connection::session().await?;
            // apps show what is in them only when somebody asks for it
            let _ = s.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some(PROPERTIES), "Set", &("org.a11y.Status", "IsEnabled", Value::from(true))).await;
            let m = s.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &()).await?;
            let address: String = m.body().deserialize()?;
            let c = zbus::connection::Builder::address(address.as_str())?.method_timeout(Duration::from_millis(500)).build().await?;
            Ok(Ax { c })
        })
        .map_err(|e: zbus::Error| format!("The accessibility service is not running: {e}"))
    }
    async fn call<B, R>(&self, n: &Node, of: &str, what: &str, with: &B) -> Option<R>
    where
        B: serde::Serialize + DynamicType,
        R: for<'d> DynamicDeserialize<'d>,
    {
        let m = self.c.call_method(Some(n.bus.as_str()), n.path.as_str(), Some(of), what, with).await.ok()?;
        m.body().deserialize::<R>().ok()
    }
    async fn get<T: TryFrom<OwnedValue>>(&self, n: &Node, of: &str, what: &str) -> Option<T> {
        self.call::<_, OwnedValue>(n, PROPERTIES, "Get", &(of, what)).await.and_then(|v| T::try_from(v).ok())
    }
    async fn name(&self, n: &Node) -> String {
        self.get(n, ACCESSIBLE, "Name").await.unwrap_or_default()
    }
    async fn state(&self, n: &Node) -> u64 {
        let s: Vec<u32> = self.call(n, ACCESSIBLE, "GetState", &()).await.unwrap_or_default();
        s.iter().take(2).enumerate().fold(0, |a, (i, &x)| a | (x as u64) << (32 * i))
    }
    async fn kids(&self, n: &Node) -> Vec<Node> {
        let one = |(bus, path): (String, OwnedObjectPath)| Node { bus, path: path.as_str().to_string() };
        // a spreadsheet says that it has a billion children
        let many: i32 = self.get(n, ACCESSIBLE, "ChildCount").await.unwrap_or(0);
        if many > 300 {
            return join_all((0..80i32).map(|i| async move { self.call::<_, (String, OwnedObjectPath)>(n, ACCESSIBLE, "GetChildAtIndex", &(i,)).await })).await.into_iter().flatten().map(one).collect();
        }
        if many == 0 {
            return vec![];
        }
        self.call::<_, Vec<(String, OwnedObjectPath)>>(n, ACCESSIBLE, "GetChildren", &()).await.unwrap_or_default().into_iter().map(one).collect()
    }
    async fn pid(&self, bus: &str) -> u32 {
        let m = self.c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "GetConnectionUnixProcessID", &(bus,)).await;
        m.ok().and_then(|m| m.body().deserialize().ok()).unwrap_or(0)
    }
    /// The app in front and its window; Swooplet itself does not count.
    /// `owner`: the process of the window in front, if known.
    /// `title`: its window title, used to pick the right app when a sandbox
    /// wrapper or another display has a different AT-SPI process id.
    pub fn front(&self, owner: Option<u32>, title: Option<&str>) -> Option<(Node, Node)> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let me = std::process::id();
        let want = title.map(title_key).filter(|t| !t.is_empty());
        zbus::block_on(async {
            let apps = self.kids(&root).await;
            let all = join_all(apps.into_iter().map(|a| {
                let want = want.clone();
                async move {
                    let (pid, name) = join(self.pid(&a.bus), self.name(&a)).await;
                    if pid == me || NOT_APPS.contains(&name.as_str()) {
                        return None;
                    }
                    let windows = self.kids(&a).await;
                    let states = join_all(windows.iter().map(|w| self.state(w))).await;
                    let names = join_all(windows.iter().map(|w| self.name(w))).await;
                    let mut best: Option<(u8, u8, u32, Node, Node)> = None;
                    for ((w, st), wn) in windows.into_iter().zip(states).zip(names) {
                        let active = st & state::ACTIVE != 0;
                        let wl = title_key(&wn);
                        let title_match = want.as_deref().is_some_and(|t| {
                            !wl.is_empty() && (wl == t || (t.chars().count() >= 8 && wl.chars().count() >= 8 && (wl.contains(t) || t.contains(&wl))))
                        });
                        let pid_match = owner.is_some_and(|o| o == pid);
                        if !active && !title_match && !pid_match {
                            continue;
                        }
                        // title match beats process match, so a snap wrapper's
                        // different pid cannot send actions to the wrong window
                        let score = if title_match { 0 } else if active && pid_match { 1 } else if active { 2 } else { 3 };
                        // a browser has tiny unnamed helper frames beside its
                        // main window; the named one is the window to read
                        let unnamed = u8::from(wl.is_empty());
                        if best.as_ref().is_none_or(|b| (score, unnamed, pid) < (b.0, b.1, b.2)) {
                            best = Some((score, unnamed, pid, a.clone(), w));
                        }
                    }
                    best
                }
            }))
            .await;
            let mut all: Vec<_> = all.into_iter().flatten().collect();
            all.sort_by_key(|f| (f.0, f.1, f.2));
            all.into_iter().next().map(|f| (f.3, f.4))
        })
    }
    /// Is the accessibility bus connection still usable?
    pub fn alive(&self) -> bool {
        zbus::block_on(async {
            self.c.call_method(Some("org.a11y.atspi.Registry"), "/org/a11y/atspi/accessible/root", Some(ACCESSIBLE), "GetRole", &()).await.is_ok()
        })
    }
    /// The app of this process and its window with this title, also when it is not in front.
    pub fn window(&self, owner: u32, title: &str) -> Option<(Node, Node)> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        zbus::block_on(async {
            let apps = self.kids(&root).await;
            let pids = join_all(apps.iter().map(|a| self.pid(&a.bus))).await;
            let app = apps.into_iter().zip(pids).find(|(_, p)| *p == owner)?.0;
            let windows = self.kids(&app).await;
            let names = join_all(windows.iter().map(|w| self.name(w))).await;
            let i = names.iter().position(|n| n == title).or_else(|| (windows.len() == 1).then_some(0))?;
            Some((app, windows[i].clone()))
        })
    }
    /// A running program and its first window, by name. For switching to it
    /// without launching it again (a browser would open a new tab).
    pub fn app_window(&self, want: &str) -> Option<(Node, Node)> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let want = want.to_lowercase();
        zbus::block_on(async {
            let apps = self.kids(&root).await;
            let names = join_all(apps.iter().map(|a| self.name(a))).await;
            let i = names.iter().position(|n| {
                let n = n.to_lowercase();
                !n.is_empty() && (n.contains(&want) || want.contains(&n))
            })?;
            let windows = self.kids(&apps[i]).await;
            // The first window is often a pinned WhatsApp window; keys
            // sent there never reach the browser tab the person meant.
            let mut scored = Vec::new();
            for w in windows {
                let (st, name) = join(self.state(&w), self.name(&w)).await;
                let score = (st & state::ACTIVE != 0) as i32 * 4 - name.to_lowercase().contains("pinned") as i32 * 2;
                scored.push((score, w));
            }
            scored.sort_by_key(|(score, _)| -*score);
            scored.into_iter().next().map(|(_, w)| (apps[i].clone(), w))
        })
    }
    /// Adds text where the cursor of a field is, without the keyboard.
    pub fn insert(&self, n: &Node, t: &str) -> bool {
        zbus::block_on(async {
            let at: i32 = self.get(n, "org.a11y.atspi.Text", "CaretOffset").await.unwrap_or(0);
            let of = "org.a11y.atspi.EditableText";
            self.call::<_, bool>(n, of, "InsertText", &(at.max(0), t, t.chars().count() as i32)).await.unwrap_or(false)
        })
    }
    pub fn gone(&self, n: &Node) -> bool {
        zbus::block_on(async {
            let s = self.state(n).await;
            s == 0 || s & state::DEFUNCT != 0
        })
    }
    pub fn names(&self, n: &Node) -> String {
        zbus::block_on(self.name(n))
    }
    /// Names of all programs that are open.
    pub fn open_apps(&self) -> Vec<String> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        zbus::block_on(async {
            let apps = self.kids(&root).await;
            join_all(apps.iter().map(|a| self.name(a))).await
        })
    }
    /// Some toolkits only know places inside their window.
    pub fn knows_only_window(&self, app: &Node) -> bool {
        let of = "org.a11y.atspi.Application";
        let (kit, version): (Option<String>, Option<String>) = zbus::block_on(join(self.get(app, of, "ToolkitName"), self.get(app, of, "Version")));
        kit.is_some_and(|k| k.eq_ignore_ascii_case("gtk")) && version.is_some_and(|v| v.starts_with('4') || v.starts_with('5'))
    }
    pub fn rect(&self, n: &Node, at: Option<(f64, f64)>) -> Option<Rect> {
        zbus::block_on(self.extents(n, at.map_or(0, |_| 1), at.unwrap_or_default()))
    }
    /// The place of a menu's title, such as "File".
    pub fn title_rect(&self, bars: &[Node], title: &str, at: Option<(f64, f64)>) -> Option<Rect> {
        zbus::block_on(async {
            for b in bars {
                for top in self.kids(b).await {
                    if self.name(&top).await == title {
                        return self.extents(&top, at.map_or(0, |_| 1), at.unwrap_or_default()).await;
                    }
                }
            }
            None
        })
    }
    async fn extents(&self, n: &Node, places: u32, at: (f64, f64)) -> Option<Rect> {
        let ((x, y, w, h),): ((i32, i32, i32, i32),) = self.call(n, COMPONENT, "GetExtents", &(places,)).await?;
        (w > 0 && h > 0 && x > -30000 && y > -30000).then_some(Rect { x: x as f64 + at.0, y: y as f64 + at.1, w: w as f64, h: h as f64 })
    }

    /// Everything in a window from top to bottom, in the same words as in training, its menu bars and its table.
    pub fn read(&self, window: &Node, at: Option<(f64, f64)>, time: Duration) -> Read {
        let w = Walk { until: Instant::now() + time, left: AtomicI32::new(1600), places: at.map_or(0, |_| 1), at: at.unwrap_or_default(), bars: Mutex::default(), sheet: Mutex::default(), place: Mutex::default() };
        let found = zbus::block_on(self.walk(window.clone(), &w, 0, false));
        let (place, selected) = w.place.into_inner().unwrap().unzip();
        let sheet = w.sheet.into_inner().unwrap().map(|t| zbus::block_on(self.sheet(&t, selected.as_deref().unwrap_or(""))));
        Read { found, bars: w.bars.into_inner().unwrap(), place: place.filter(|_| sheet.is_some()), sheet }
    }
    async fn cell(&self, table: &Node, row: usize, column: usize) -> String {
        let of = "org.a11y.atspi.Table";
        let Some((bus, path)) = self.call::<_, (String, OwnedObjectPath)>(table, of, "GetAccessibleAt", &(row as i32, column as i32)).await else { return String::new() };
        self.text(&Node { bus, path: path.as_str().into() }, 24).await.replace(['\n', '|', ','], " ").trim().to_string()
    }
    /// A spreadsheet in one line: its name, what is selected, how far it goes and the names of its columns.
    async fn sheet(&self, t: &Node, selected: &str) -> String {
        let name = self.name(t).await;
        let mut line = format!("sheet {}", name.strip_prefix("Sheet ").unwrap_or(&name));
        if !selected.is_empty() {
            line += &format!(" | selected {selected}");
        }
        let heads: Vec<String> = join_all((0..26).map(|c| self.cell(t, 0, c))).await.into_iter().take_while(|h| !h.is_empty()).collect();
        if heads.is_empty() {
            return line;
        }
        let (mut last, mut from, mut many) = (0, 1, 24);
        while from < 1500 {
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
            if deep > 45 || w.left.fetch_sub(1, Relaxed) <= 0 || Instant::now() > w.until {
                return vec![];
            }
            let (kind, now, mut name) = join3(self.call::<_, u32>(&n, ACCESSIBLE, "GetRole", &()), self.state(&n), self.name(&n)).await;
            let kind = kind.unwrap_or(0);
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
            let role = match kind {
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
            // Browser extension icon buttons add dozens of noisy entries
            // ("… access to this site") to the browser toolbar, and browser
            // ImageButton controls include window/dialog close buttons that
            // must not be mistaken for page content by the safety checks.
            if role == "button" {
                let attrs: std::collections::HashMap<String, String> = self.call(&n, ACCESSIBLE, "GetAttributes", &()).await.unwrap_or_default();
                if attrs.get("class").is_some_and(|c| c == "ToolbarActionView" || c == "ImageButton") {
                    return vec![];
                }
            }
            let whole = matches!(role, "link" | "text" | "checkbox" | "slider" | "dropdown" | "field" | "password field" | "video") || (matches!(role, "button" | "menu item" | "icon") && !name.trim().is_empty());
            let caption_panel = kind == role::PANEL && {
                let attrs: std::collections::HashMap<String, String> = self.call(&n, ACCESSIBLE, "GetAttributes", &()).await.unwrap_or_default();
                attrs.get("class").is_some_and(|c| c == "BrowserFrameViewLinuxNative")
            };
            let kids = if whole { vec![] } else { self.kids(&n).await };
            let mut inside: Vec<Found> = join_all(kids.into_iter().map(|k| self.walk(k, w, deep + 1, caption_panel))).await.into_iter().flatten().collect();
            if role.is_empty() || now & state::SENSITIVE == 0 {
                if matches!(role, "field" | "password field" | "text" | "dropdown") {
                    // right after it has started, a spreadsheet program shows its boxes in grey
                    self.keep_place(&n, w).await;
                }
                return inside;
            }
            let mut value = String::new();
            if name.trim().is_empty() {
                name = self.get(&n, ACCESSIBLE, "Description").await.unwrap_or_default();
            }
            if role == "video" && name.trim().is_empty() {
                name = "video player".into();
            }
            match role {
                // a row or a button without a name is called like the words in it
                "item" | "button" | "menu item" if name.trim().is_empty() => name = inside.iter().find(|f| f.role == "text").or(inside.first()).map(|f| f.name.clone()).unwrap_or_default(),
                "text" if name.trim().is_empty() => name = self.text(&n, 80).await,
                "checkbox" => value = if now & (state::CHECKED | state::PRESSED) != 0 { "on" } else { "off" }.into(),
                "dropdown" => {
                    value = self.text(&n, 40).await;
                    if value.is_empty() {
                        // in some programs the words belong to a field inside
                        value = join_all(self.kids(&n).await.iter().map(|k| self.text(k, 40))).await.into_iter().find(|t| !t.is_empty()).unwrap_or_default();
                    }
                    if is_place(&value) {
                        self.keep_place(&n, w).await;
                    }
                }
                "slider" => {
                    if let Some((a, b, v)) = self.range(&n).await {
                        value = format!("{:.0}", if b > a { (v - a) / (b - a) * 100.0 } else { v });
                    }
                }
                "field" | "password field" => {
                    let secret = kind == role::PASSWORD; // passwords are never read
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
            if role == "tab" {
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
            if role == "item" {
                // in a row, keep what can be pressed and leave out its plain words
                inside.retain(|f| !matches!(f.role, "text" | "item" | "icon"));
            } else if matches!(role, "button" | "menu item") {
                inside.clear();
            }
            if !name.trim().is_empty() {
                let role = if role == "field" && name.to_lowercase().contains("search") { "search field" } else { role };
                let rect = self.extents(&n, w.places, w.at).await;
                inside.insert(0, Found { node: n, rect, role, name, value });
            }
            inside
        })
    }
    /// Remembers this box, or the one inside it, when it says something like "B5".
    async fn keep_place(&self, n: &Node, w: &Walk) {
        for n in std::iter::once(n.clone()).chain(self.kids(n).await.into_iter().take(4)) {
            let says = self.text(&n, 40).await;
            if is_place(&says) {
                *w.place.lock().unwrap() = Some((n, says));
                return;
            }
        }
    }
    /// What a field says now, and whether it can be used.
    pub fn says(&self, n: &Node) -> (String, bool) {
        let (t, now) = zbus::block_on(join(self.text(n, 40), self.state(n)));
        (t, now & state::SENSITIVE != 0)
    }
    async fn text(&self, n: &Node, most: i32) -> String {
        let t: String = self.call(n, TEXT, "GetText", &(0i32, most)).await.unwrap_or_default();
        if !t.is_empty() {
            return t;
        }
        // LibreOffice says nothing when it is asked for more letters than there are
        let many: i32 = self.get(n, TEXT, "CharacterCount").await.unwrap_or(0);
        if many <= 0 || many >= most {
            return t;
        }
        self.call(n, TEXT, "GetText", &(0i32, many)).await.unwrap_or_default()
    }
    async fn range(&self, n: &Node) -> Option<(f64, f64, f64)> {
        let (a, b, v) = join3(self.get(n, VALUE, "MinimumValue"), self.get(n, VALUE, "MaximumValue"), self.get(n, VALUE, "CurrentValue")).await;
        Some((a?, b?, v?))
    }
    /// What a field without a name is called: its grey hint, or the label next to it.
    async fn label(&self, n: &Node) -> Option<String> {
        let more: std::collections::HashMap<String, String> = self.call(n, ACCESSIBLE, "GetAttributes", &()).await.unwrap_or_default();
        if let Some(p) = more.get("placeholder-text").filter(|p| !p.trim().is_empty()) {
            return Some(p.clone());
        }
        let all: Vec<(u32, Vec<(String, OwnedObjectPath)>)> = self.call(n, ACCESSIBLE, "GetRelationSet", &()).await?;
        let (bus, path) = all.into_iter().find(|r| r.0 == 2)?.1.into_iter().next()?;
        Some(self.name(&Node { bus, path: path.as_str().into() }).await).filter(|s| !s.trim().is_empty())
    }
    /// The titles of these menu bars, to begin a walk through the menus.
    pub fn menu_titles(&self, bars: &[Node]) -> menus::Walk<Node> {
        menus::Walk::new(zbus::block_on(join_all(bars.iter().map(|b| self.kids(b)))).into_iter().flatten().collect())
    }
    /// Goes on with the walk through the menus, submenus as well, for as long as there is time.
    pub fn menus(&self, walk: &mut menus::Walk<Node>, until: Instant) {
        while !walk.done() && Instant::now() < until {
            let asks = walk.batch(100);
            let said = zbus::block_on(join_all(asks.iter().map(|a| join3(self.name(&a.node), self.state(&a.node), self.kids(&a.node)))));
            for (ask, (name, state, inside)) in asks.into_iter().zip(said) {
                walk.tell(ask, Entry { name, usable: state & state::SENSITIVE != 0, inside });
            }
        }
    }

    // ---------- doing ----------

    /// Presses something without the mouse. `menu`: opens its right-click menu instead.
    pub fn press(&self, n: &Node, menu: bool) -> bool {
        zbus::block_on(async {
            // one by one: asking for all of them at once ("GetActions") ends some GTK programs on Ubuntu 22.04
            let many: i32 = self.get(n, ACTION, "NActions").await.unwrap_or(0);
            let all = join_all((0..many.clamp(0, 12)).map(|i| async move { self.call::<_, String>(n, ACTION, "GetName", &(i,)).await.unwrap_or_default() })).await;
            let names: Vec<String> = all.iter().map(|a| a.to_lowercase().replace([' ', '-', '_'], "")).collect();
            let is_menu = |s: &String| s.contains("menu");
            let i = if menu { names.iter().position(is_menu) } else { ["click", "press", "activate", "jump", "dodefault", "toggle", "open", "select", "check", "uncheck"].iter().find_map(|w| names.iter().position(|n| n == w)).or_else(|| names.iter().position(|n| !is_menu(n))) };
            match i {
                Some(i) => self.call::<_, bool>(n, ACTION, "DoAction", &(i as i32,)).await.unwrap_or(false),
                None => false,
            }
        })
    }
    pub fn focus(&self, n: &Node) -> bool {
        zbus::block_on(self.call(n, COMPONENT, "GrabFocus", &())).unwrap_or(false)
    }
    pub fn can_write(&self, n: &Node) -> bool {
        zbus::block_on(self.state(n)) & state::EDITABLE != 0
    }
    /// Is this node, right now, a text field that really has the
    /// keyboard? Role, editable and focused must all say so. GrabFocus
    /// answering true is not proof: Chromium can accept it while the
    /// page body keeps the keyboard, and a Ctrl+A sent on that word
    /// selects the whole page blue. A terminal is left out on purpose:
    /// Ctrl+A there means "start of line", not select all.
    pub fn verified_field(&self, n: &Node) -> bool {
        zbus::block_on(self.verified(n))
    }
    async fn verified(&self, n: &Node) -> bool {
        let (kind, now) = join(self.call::<_, u32>(n, ACCESSIBLE, "GetRole", &()), self.state(n)).await;
        let field = matches!(kind, Some(role::ENTRY | role::TEXT | role::PASSWORD | role::SPIN_BUTTON | role::COMBO_BOX));
        field && now & (state::EDITABLE | state::FOCUSED) == state::EDITABLE | state::FOCUSED
    }
    /// Any of these nodes a verified focused field? The places from the
    /// last screen read include the address bar and the page's search
    /// box, however deep in the page they sit.
    pub fn focused_among(&self, nodes: &[Node]) -> bool {
        zbus::block_on(async { join_all(nodes.iter().map(|n| self.verified(n))).await.into_iter().any(|v| v) })
    }
    async fn below_all(&self, root: &Node, deep: u32) -> Vec<Node> {
        let mut all = vec![root.clone()];
        let mut edge = vec![root.clone()];
        for _ in 0..deep {
            let kids: Vec<Node> = join_all(edge.iter().map(|k| self.kids(k))).await.into_iter().flatten().take(600).collect();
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
        zbus::block_on(async {
            let all = self.below_all(window, 14).await;
            let yes = join_all(all.iter().map(|n| self.verified(n))).await;
            all.into_iter().zip(yes).find(|(_, v)| *v).map(|(n, _)| n)
        })
    }
    pub fn checked(&self, n: &Node) -> bool {
        zbus::block_on(self.state(n)) & (state::CHECKED | state::PRESSED) != 0
    }
    pub fn slide(&self, n: &Node, percent: f64) -> bool {
        zbus::block_on(async {
            let Some((a, b, _)) = self.range(n).await else { return false };
            let v = a + (b - a) * percent.clamp(0.0, 100.0) / 100.0;
            self.call::<_, ()>(n, PROPERTIES, "Set", &(VALUE, "CurrentValue", Value::from(v))).await.is_some()
        })
    }
    /// Puts a new text into a field.
    pub fn fill(&self, n: &Node, t: &str) -> bool {
        zbus::block_on(self.call(n, "org.a11y.atspi.EditableText", "SetTextContents", &(t,))).unwrap_or(false)
    }
    /// Looks for something with this name below `n`, also in closed menus.
    pub fn below(&self, n: &Node, name: &str) -> Option<Node> {
        zbus::block_on(async {
            let mut next = vec![n.clone()];
            for _ in 0..6 {
                let kids: Vec<Node> = join_all(next.iter().map(|k| self.kids(k))).await.into_iter().flatten().take(300).collect();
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

    /// The whole text of a field (never a password: those are not read).
    pub fn text_of(&self, n: &Node) -> Option<String> {
        zbus::block_on(async {
            if self.call::<_, u32>(n, ACCESSIBLE, "GetRole", &()).await == Some(role::PASSWORD) {
                return None;
            }
            let many: i32 = self.get(n, TEXT, "CharacterCount").await.unwrap_or(0);
            if many <= 0 {
                return Some(String::new());
            }
            self.call(n, TEXT, "GetText", &(0i32, many.min(200_000))).await
        })
    }
    pub fn caret(&self, n: &Node) -> i32 {
        zbus::block_on(self.get(n, TEXT, "CaretOffset")).unwrap_or(-1)
    }
    pub fn set_caret(&self, n: &Node, at: i32) -> bool {
        zbus::block_on(self.call(n, TEXT, "SetCaretOffset", &(at.max(0),))).unwrap_or(false)
    }
    /// What is selected in a field, as (from, to) character places.
    pub fn selection(&self, n: &Node) -> Option<(i32, i32)> {
        zbus::block_on(async {
            let many: i32 = self.get(n, TEXT, "NSelections").await.unwrap_or(0);
            if many <= 0 {
                return None;
            }
            self.call::<_, (i32, i32)>(n, TEXT, "GetSelection", &(0i32,)).await.filter(|(a, b)| b > a)
        })
    }
    pub fn select(&self, n: &Node, from: i32, to: i32) -> bool {
        zbus::block_on(async {
            self.call::<_, bool>(n, TEXT, "SetSelection", &(0i32, from, to)).await.unwrap_or(false)
                || self.call::<_, bool>(n, TEXT, "AddSelection", &(from, to)).await.unwrap_or(false)
        })
    }
    pub fn delete_range(&self, n: &Node, from: i32, to: i32) -> bool {
        zbus::block_on(self.call(n, "org.a11y.atspi.EditableText", "DeleteText", &(from.max(0), to.max(0)))).unwrap_or(false)
    }
    /// Puts text into a field at its cursor and checks that it really landed.
    /// Some programs (web fields above all) answer InsertText with true and do
    /// nothing, or refuse it while their window is not in front; then the whole
    /// text is set instead, spliced at the cursor. False only when neither worked.
    pub fn insert_verified(&self, n: &Node, t: &str) -> bool {
        let before = self.text_of(n);
        let at = match (self.caret(n), &before) {
            (c, _) if c >= 0 => c,
            (_, Some(s)) => s.chars().count() as i32, // no cursor known: at the end, never the start
            _ => 0,
        };
        if self.insert_at(n, t, at) {
            std::thread::sleep(Duration::from_millis(60));
            match (&before, self.text_of(n)) {
                (Some(b), Some(a)) if a.chars().count() >= b.chars().count() + t.chars().count() => return true,
                (None, _) => return true, // a password: it said yes, and it is not read back
                _ => {}
            }
        }
        let Some(old) = before else { return false };
        let cut = old.char_indices().nth(at as usize).map_or(old.len(), |(i, _)| i);
        let new = format!("{}{t}{}", &old[..cut], &old[cut..]);
        if self.fill(n, &new) {
            std::thread::sleep(Duration::from_millis(60));
            return self.text_of(n).is_some_and(|a| a == new);
        }
        false
    }
    fn insert_at(&self, n: &Node, t: &str, at: i32) -> bool {
        zbus::block_on(self.call(n, "org.a11y.atspi.EditableText", "InsertText", &(at.max(0), t, t.chars().count() as i32))).unwrap_or(false)
    }
    /// The thing at a place on the screen, inside this window only: a click
    /// found by looking (grounding) can then never land in the person's window,
    /// even when theirs covers this one. Screen places first, then places
    /// counted from the window (GTK 4 only knows those).
    pub fn at_point(&self, window: &Node, x: f64, y: f64) -> Option<Node> {
        zbus::block_on(async {
            let hit = |x: i32, y: i32, kind: u32| async move {
                let (bus, path): (String, OwnedObjectPath) = self.call(window, COMPONENT, "GetAccessibleAtPoint", &(x, y, kind)).await?;
                let n = Node { bus, path: path.as_str().to_string() };
                (n != *window && !n.path.ends_with("/accessible/root")).then_some(n)
            };
            let mut hits = vec![];
            if let Some(n) = hit(x as i32, y as i32, 0).await {
                hits.push(n);
            }
            if let Some((wx, wy, _, _)) = self.call::<_, (i32, i32, i32, i32)>(window, COMPONENT, "GetExtents", &(0u32,)).await {
                if let Some(n) = hit(x as i32 - wx, y as i32 - wy, 1).await {
                    if !hits.contains(&n) {
                        hits.push(n);
                    }
                }
            }
            // the usable one wins: the other counting often lands on a filler
            for n in &hits {
                let (now, many) = join(self.state(n), self.get::<i32>(n, ACTION, "NActions")).await;
                if now & state::EDITABLE != 0 || many.unwrap_or(0) > 0 {
                    return Some(n.clone());
                }
            }
            hits.into_iter().next()
        })
    }
    pub fn parent(&self, n: &Node) -> Option<Node> {
        zbus::block_on(async {
            let (bus, path): (String, OwnedObjectPath) = self.get(n, ACCESSIBLE, "Parent").await?;
            let p = Node { bus, path: path.as_str().to_string() };
            (!p.path.ends_with("/accessible/root")).then_some(p)
        })
    }
    /// Can this be pressed, or written in? (What a found-by-looking click needs.)
    pub fn usable(&self, n: &Node) -> bool {
        zbus::block_on(async {
            let (now, many) = join(self.state(n), self.get::<i32>(n, ACTION, "NActions")).await;
            now & state::SENSITIVE != 0 && (now & state::EDITABLE != 0 || many.unwrap_or(0) > 0)
        })
    }
    /// A button, tab, link or menu item with one of these names in this window,
    /// so that a shortcut (save, reload, back…) can be done by pressing the
    /// thing itself instead of sending keys to the person's keyboard.
    pub fn find_named(&self, window: &Node, names: &[&str]) -> Option<Node> {
        zbus::block_on(async {
            let all = self.below_all(window, 8).await;
            let of = join_all(all.iter().map(|n| join3(self.call::<_, u32>(n, ACCESSIBLE, "GetRole", &()), self.state(n), self.name(n)))).await;
            let pressable = |k: u32| matches!(k, role::BUTTON | role::MENU_BUTTON | role::TOGGLE_BUTTON | role::MENU_ITEM | role::PAGE_TAB | role::LINK | role::CHECK_BOX | role::RADIO_BUTTON | role::LIST_ITEM | role::TREE_ITEM);
            let mut found: Option<(usize, Node)> = None;
            for (n, (kind, now, name)) in all.into_iter().zip(of) {
                let (kind, name) = (kind.unwrap_or(0), name.trim().to_lowercase());
                if !pressable(kind) || now & (state::SENSITIVE | state::SHOWING) != state::SENSITIVE | state::SHOWING {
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
        zbus::block_on(async {
            // Chrome nests page tabs below several panels and the tab strip.
            let all = self.below_all(window, 10).await;
            let kinds = join_all(all.iter().map(|n| self.call::<_, u32>(n, ACCESSIBLE, "GetRole", &()))).await;
            all.into_iter().zip(kinds).filter(|(_, k)| *k == Some(role::PAGE_TAB)).map(|(n, _)| n).collect()
        })
    }
    /// Every writable field in this window, in order.
    pub fn editables(&self, window: &Node) -> Vec<Node> {
        zbus::block_on(async {
            let all = self.below_all(window, 8).await;
            let states = join_all(all.iter().map(|n| self.state(n))).await;
            all.into_iter().zip(states).filter(|(_, s)| s & state::EDITABLE != 0 && s & state::SENSITIVE != 0).map(|(n, _)| n).collect()
        })
    }
    /// Scrolls this window by moving its scroll bar: no wheel, no pointer.
    /// `by` counts wheel clicks as elsewhere; 0 with top/bottom goes to the end.
    /// True also when it is already at that end (nothing more to scroll).
    pub fn scroll(&self, window: &Node, way: &str, by: u32) -> bool {
        zbus::block_on(async {
            let all = self.below_all(window, 8).await;
            let kinds = join_all(all.iter().map(|n| self.call::<_, u32>(n, ACCESSIBLE, "GetRole", &()))).await;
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
            if self.call::<_, ()>(&bar, PROPERTIES, "Set", &(VALUE, "CurrentValue", Value::from(want))).await.is_none() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(80));
            self.range(&bar).await.is_some_and(|(_, _, v)| (v - now).abs() > f64::EPSILON)
        })
    }
    /// Every window of every program: (program, window, title). Swooplet and
    /// the desktop's own frames do not count.
    pub fn all_windows(&self) -> Vec<(Node, Node, String)> {
        let root = Node { bus: "org.a11y.atspi.Registry".into(), path: "/org/a11y/atspi/accessible/root".into() };
        let me = std::process::id();
        zbus::block_on(async {
            let apps = self.kids(&root).await;
            let all = join_all(apps.into_iter().map(|a| async move {
                let (pid, name) = join(self.pid(&a.bus), self.name(&a)).await;
                if pid == me || NOT_APPS.contains(&name.as_str()) {
                    return vec![];
                }
                let windows = self.kids(&a).await;
                let names = join_all(windows.iter().map(|w| self.name(w))).await;
                windows.into_iter().zip(names).map(|(w, t)| (a.clone(), w, t)).collect::<Vec<_>>()
            }))
            .await;
            all.into_iter().flatten().collect()
        })
    }

    /// Changes when the window shows something else.
    pub fn sign(&self, window: &Node) -> (String, usize, usize) {
        zbus::block_on(async {
            let (name, kids) = join(self.name(window), self.kids(window)).await;
            let more = join_all(kids.iter().map(|k| self.kids(k))).await.iter().map(Vec::len).sum();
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
    fn titles_match_across_direction_marks_and_profile_suffix() {
        let x11 = title_key("\u{200e}\u{202b}تكاليف - YouTube - Google Chrome\u{202c}\u{200e}");
        let atspi = title_key("تكاليف - YouTube - Google Chrome - Kareem");
        assert_eq!(x11, "تكاليف - youtube - google chrome");
        assert!(atspi.contains(&x11));
        assert_eq!(title_key("  A\n\tb  "), "a b");
    }
}
