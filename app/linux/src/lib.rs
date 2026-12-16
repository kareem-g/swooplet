//! Sees and controls a Linux desktop. X11 needs no permission; on Wayland the desktop asks the person once.
pub mod apps;
pub mod ax;
pub mod keys;
pub mod picture;
pub mod portal;
pub mod x;

use ax::{Ax, Node};
use picture::Picture;
use portal::Portal;
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use swooplet_brain::ears::base64;
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::words::{How, Item, Row, Screen, tidy};
use x::X;

/// Gets Swooplet's own popup out of the way before something is typed or clicked (true), and shows it again (false).
pub type Aside = Box<dyn Fn(bool)>;
struct Menus {
    of: Node,
    at: Instant,
    all: Vec<(String, Node)>,
}
pub struct Linux {
    pub wayland: bool,
    ax: Result<Ax, String>,
    x: Option<X>,
    portal: RefCell<Option<Portal>>,
    memory: PathBuf,
    aside: Aside,
    front: RefCell<Option<(Node, Node)>>,
    /// the window in front on X11
    window: RefCell<Option<u32>>,
    places: RefCell<Vec<(Node, Option<Rect>)>>,
    menus: RefCell<Option<Menus>>,
    all: Vec<apps::App>,
}
pub fn wayland() -> bool {
    std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") || (std::env::var("XDG_SESSION_TYPE").is_err() && std::env::var_os("WAYLAND_DISPLAY").is_some())
}

impl Linux {
    /// `folder`: where Swooplet keeps its things.
    pub fn new(folder: PathBuf, aside: Aside) -> Self {
        let wayland = wayland();
        Linux { wayland, ax: Ax::new(), x: if wayland { None } else { X::new().ok() }, portal: RefCell::default(), memory: folder.join("desktop-permission"), aside, front: RefCell::default(), window: RefCell::default(), places: RefCell::default(), menus: RefCell::default(), all: apps::installed() }
    }
    fn ahead(&self, ax: &Ax) -> Option<(Node, Node)> {
        ax.front(self.x.as_ref().and_then(|x| x.pid(x.front()?)))
    }
    /// Remembers which app is in front. Call it before Swooplet opens its popup.
    pub fn note(&self) -> Option<(Node, Node)> {
        if let Some(w) = self.x.as_ref().and_then(X::front) {
            *self.window.borrow_mut() = Some(w);
        }
        let ax = self.ax.as_ref().ok()?;
        let mut old = self.front.borrow_mut();
        match self.ahead(ax) {
            Some(f) => *old = Some(f),
            // another program is in front that does not say what is in it: then only looking helps
            None if self.x.as_ref().is_some_and(|x| x.front().is_some()) => *old = None,
            None if old.as_ref().is_some_and(|f| ax.gone(&f.1)) => *old = None,
            None => {}
        }
        old.clone()
    }
    fn corner(&self) -> (f64, f64) {
        self.x.as_ref().map(|x| x.area()).map_or((0.0, 0.0), |a| (a.x, a.y))
    }
    /// What has to be added to places that are counted from the window.
    fn start(&self, app: &Node) -> Option<(f64, f64)> {
        let w = (*self.window.borrow())?;
        let ax = self.ax.as_ref().ok()?;
        if !ax.knows_only_window(app) {
            return None;
        }
        self.x.as_ref()?.rect(w).map(|r| (r.x, r.y))
    }
    pub fn screen(&self) -> Option<Screen> {
        let ax = self.ax.as_ref().ok()?;
        let area = self.x.as_ref().map(X::area).unwrap_or(Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 });
        let mut open = vec![];
        for n in ax.open_apps() {
            if let Some(a) = self.all.iter().find(|a| a.is(&n)).filter(|a| !open.contains(&a.name)) {
                open.push(a.name.clone());
            }
        }
        for common in ["Files", "Firefox", "Google Chrome", "Firefox Web Browser", "Text Editor", "Terminal", "Settings", "Calendar", "Calculator", "Spotify"] {
            if !open.iter().any(|a| a == common) && self.all.iter().any(|a| a.name == common) {
                open.push(common.into());
            }
        }
        let mut s = Screen { apps: open, all_apps: self.all.iter().map(|a| a.name.clone()).collect(), size: (area.w, area.h), scale: 1.0, ..Default::default() };
        self.places.borrow_mut().clear();
        let Some((app, window)) = self.note() else { return Some(s) };
        let name = ax.names(&app);
        s.app = self.all.iter().find(|a| a.is(&name)).map_or(name, |a| a.name.clone());
        let (found, bars) = ax.read(&window, self.start(&app), Duration::from_millis(900));
        let mut places = self.places.borrow_mut();
        for f in found {
            places.push((f.node, f.rect.map(|r| Rect { x: r.x - area.x, y: r.y - area.y, ..r })));
            s.items.push(Item { id: places.len() as u64, role: f.role, name: f.name, value: f.value });
        }
        let mut menus = self.menus.borrow_mut();
        if menus.as_ref().is_none_or(|m| m.of != window || m.at.elapsed() > Duration::from_secs(20)) {
            *menus = Some(Menus { of: window, at: Instant::now(), all: ax.menus(&bars) });
        }
        s.menus = menus.iter().flat_map(|m| m.all.iter().map(|x| x.0.clone())).collect();
        Some(s)
    }
    fn node(&self, id: u64) -> Option<(Node, Option<Rect>)> {
        self.places.borrow().get((id as usize).checked_sub(1)?).cloned()
    }
    /// Where a thing from the list is now. Wayland does not tell where windows are, so there it is not known.
    pub fn rect(&self, id: u64) -> Option<Rect> {
        let x = self.x.as_ref()?;
        let (n, old) = self.node(id)?;
        let app = self.front.borrow().as_ref().map(|f| f.0.clone())?;
        let a = x.area();
        self.ax.as_ref().ok()?.rect(&n, self.start(&app)).map(|r| Rect { x: r.x - a.x, y: r.y - a.y, ..r }).or(old)
    }
    pub fn mouse(&self) -> (f64, f64) {
        let (x, y) = self.corner();
        self.x.as_ref().and_then(X::pointer).map_or((0.0, 0.0), |p| (p.0 - x, p.1 - y))
    }
    /// The whole screen or a part of it; `own`: where Swooplet's own windows are.
    pub fn picture(&self, part: Option<[f64; 4]>, own: &[Rect]) -> Result<Picture, String> {
        let mut p = match &self.x {
            Some(x) => x.picture(&x.area())?,
            None => {
                (self.aside)(true);
                let p = portal::picture();
                (self.aside)(false);
                p?
            }
        };
        if self.x.is_some() {
            own.iter().for_each(|o| p.cover(o.x as i64, o.y as i64, o.w as i64, o.h as i64));
        }
        Ok(match part {
            Some([x, y, w, h]) => p.cut(x.max(0.0) as usize, y.max(0.0) as usize, w as usize, h as usize),
            None => p,
        })
    }
    pub fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32, own: &[Rect]) -> Result<String, String> {
        Ok(base64(&self.picture(part, own)?.resize(w as usize, h as usize).jpeg()?))
    }

    // ---------- doing ----------

    /// Runs with the app in front again instead of Swooplet's popup.
    fn there(&self, f: impl FnOnce(Hands) -> Result<(), String>) -> Result<(), String> {
        if let Some(x) = &self.x {
            if let Some(w) = self.window.borrow().filter(|_| x.front().is_none()) {
                x.activate(w);
            }
            return f(Hands::X(x, self.corner()));
        }
        let mut p = self.portal.borrow_mut();
        if p.is_none() {
            *p = Some(Portal::new(&self.memory)?);
        }
        (self.aside)(true);
        let r = f(Hands::Portal(p.as_ref().unwrap()));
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
    pub fn act(&self, a: &Act) -> Result<(), String> {
        let ax = self.ax.as_ref().map_err(Clone::clone)?;
        match a {
            Act::Open(name) => {
                let app = self.all.iter().find(|a| a.name == *name).ok_or(format!("{name} is not installed"))?;
                if let Some((x, w)) = self.x.as_ref().and_then(|x| Some((x, x.window_of(|n| app.is(n))?))) {
                    x.activate(w);
                    return Ok(());
                }
                app.start()
            }
            Act::Menu(path) => {
                let n = self.menus.borrow().as_ref().and_then(|m| m.all.iter().find(|x| tidy(&x.0) == *path).map(|x| x.1.clone()));
                let ok = ax.press(&n.ok_or("That menu is gone")?, false);
                *self.menus.borrow_mut() = None; // its names and what is greyed out may change
                if ok { Ok(()) } else { Err("The menu did not open".into()) }
            }
            Act::Click(how, spot) => {
                if let Spot::Row(r) = spot {
                    let (n, _) = self.node(r.id).ok_or("I lost sight of that")?;
                    let quiet = match how {
                        How::Click if r.role.ends_with("field") => ax.focus(&n),
                        How::Click => ax.press(&n, false),
                        How::Right => ax.press(&n, true),
                        _ => false,
                    };
                    if quiet {
                        return Ok(());
                    }
                    if ax.gone(&n) {
                        return Err("That is gone".into()); // never click on whatever is there now
                    }
                }
                let p = self.place(spot)?;
                self.there(|h| h.click(*how, p))
            }
            Act::Drag(from, to) => {
                let (a, b) = (self.place(from)?, self.place(to)?);
                self.there(|h| h.drag(a, b))
            }
            Act::Scroll(way, 0) => self.there(|h| h.press(if way == "top" { "ctrl+home" } else { "ctrl+end" })),
            Act::Scroll(way, by) => {
                let middle = self.x.as_ref().zip(*self.window.borrow()).and_then(|(x, w)| x.rect(w)).map(|r| r.middle()).map(|(x, y)| (x - self.corner().0, y - self.corner().1));
                self.there(|h| h.scroll(way, *by, middle))
            }
            Act::Type(t, soft) => self.there(|h| h.write(t, *soft)),
            Act::Key(k, n) => self.there(|h| (0..*n).try_for_each(|_| h.press(k))),
            Act::Set(r, v) => self.set(ax, r, v),
            Act::Window(what) => match (&self.x, *self.window.borrow()) {
                _ if what == "next" => self.there(|h| h.press("alt+tab")),
                (Some(x), Some(w)) => x.arrange(w, what),
                _ => self.there(|h| h.press(match what.as_str() { "left" => "win+left", "right" => "win+right", "full" => "win+up", "minimize" => "win+h", _ => "alt+f4" })),
            },
        }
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
                if !ax.focus(&n) {
                    let p = self.place(&Spot::Row(r.clone()))?;
                    self.there(|h| h.click(How::Click, p))?;
                }
                self.there(|h| h.press("ctrl+a").and_then(|_| h.write(v, false)))
            }
        }
    }
    /// Waits until the window in front stays the same for a moment.
    pub fn settle(&self) {
        let Ok(ax) = &self.ax else { return };
        let sign = || self.ahead(ax).map(|(_, w)| (ax.sign(&w), w));
        let until = Instant::now() + Duration::from_millis(3000);
        std::thread::sleep(Duration::from_millis(180));
        let mut old = sign();
        while Instant::now() < until {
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
    Portal(&'a Portal),
}
impl Hands<'_> {
    fn go(self, (x, y): (f64, f64)) -> Result<(), String> {
        match self {
            Hands::X(h, at) => h.go(x + at.0, y + at.1),
            Hands::Portal(h) => h.go(x, y),
        }
    }
    fn button(self, right: bool, down: bool) -> Result<(), String> {
        match self {
            Hands::X(h, _) => h.button(if right { 3 } else { 1 }, down),
            Hands::Portal(h) => h.button(right, down),
        }
    }
    fn click(self, how: How, p: (f64, f64)) -> Result<(), String> {
        let back = if let Hands::X(h, _) = self { h.pointer() } else { None };
        self.go(p)?;
        for _ in 0..if how == How::Double { 2 } else { 1 } {
            self.button(how == How::Right, true)?;
            self.button(how == How::Right, false)?;
        }
        // the person's pointer goes back to where it was, unless a menu is open under it
        if let (Hands::X(h, _), Some((x, y)), false) = (self, back, how == How::Right) {
            std::thread::sleep(Duration::from_millis(40));
            h.go(x, y)?;
        }
        Ok(())
    }
    fn drag(self, a: (f64, f64), b: (f64, f64)) -> Result<(), String> {
        self.go(a)?;
        self.button(false, true)?;
        std::thread::sleep(Duration::from_millis(120));
        for i in 1..=20 {
            let k = i as f64 / 20.0;
            self.go((a.0 + (b.0 - a.0) * k, a.1 + (b.1 - a.1) * k))?;
        }
        std::thread::sleep(Duration::from_millis(150));
        self.button(false, false)
    }
    fn scroll(self, way: &str, by: u32, middle: Option<(f64, f64)>) -> Result<(), String> {
        match self {
            Hands::X(h, _) => {
                let back = h.pointer();
                if let Some(m) = middle {
                    self.go(m)?;
                }
                let b = match way { "up" => 4, "down" => 5, "left" => 6, _ => 7 };
                for _ in 0..by {
                    h.button(b, true)?;
                    h.button(b, false)?;
                }
                back.map_or(Ok(()), |(x, y)| h.go(x, y))
            }
            Hands::Portal(h) => h.wheel(matches!(way, "left" | "right"), if matches!(way, "up" | "left") { -(by as i32) } else { by as i32 }),
        }
    }
    fn press(self, k: &str) -> Result<(), String> {
        let (hold, main) = keys::combination(k).ok_or(format!("I don't know the key {k}"))?;
        match self {
            Hands::X(h, _) => h.press(&hold, main),
            Hands::Portal(h) => h.press(&hold, main),
        }
    }
    fn write(self, t: &str, soft: bool) -> Result<(), String> {
        match self {
            Hands::X(h, _) => h.write(t, soft),
            Hands::Portal(h) => t.chars().try_for_each(|c| h.press(if c == '\n' && soft { &[keys::SHIFT] } else { &[] }, keys::of_char(c))),
        }
    }
}
