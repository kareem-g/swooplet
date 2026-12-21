//! Linux: the work is done in the crate `swooplet-linux`; this connects it to the popup.
use gtk::prelude::*;
use swooplet_brain::ears::base64;
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::words::{Platform, Screen};
use swooplet_linux::Linux;
use tauri::{AppHandle, Manager, WebviewWindow};

pub fn float(w: &WebviewWindow) {
    if let Ok(g) = w.gtk_window() {
        g.set_focus_on_map(false);
        g.set_type_hint(gtk::gdk::WindowTypeHint::Utility);
        g.stick();
    }
}
/// Shows a window. `key`: what is typed goes to it.
pub fn show(w: &WebviewWindow, key: bool) {
    let x = w.clone();
    let _ = w.run_on_main_thread(move || {
        let Ok(g) = x.gtk_window() else { return };
        g.set_focus_on_map(key);
        g.set_accept_focus(key);
        let _ = x.show();
        if key {
            // GTK forgets to tell the window manager about this while a window is hidden. Without it the popup gets the keyboard only by luck
            g.set_accept_focus(false);
            g.set_accept_focus(true);
            g.present_with_time(gtk::gdk::ffi::GDK_CURRENT_TIME as u32);
            let _ = x.set_focus();
            // the page inside has to have the keyboard too, also the very first time
            let _ = x.with_webview(|v| v.inner().grab_focus());
        } else if x.label() == "pill" {
            // it came back without taking the keyboard. From now on a click on it has to give it the keyboard again
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(250), move || g.set_accept_focus(true));
        }
    });
}
pub fn permissions() -> (bool, bool) {
    (true, true)
}
pub fn ask_permission(_: &str) {}

pub struct Native {
    app: AppHandle,
    linux: Linux,
}
impl Native {
    pub fn new(app: AppHandle) -> Self {
        let folder = app.path().app_config_dir().unwrap_or_default();
        let (a, hidden) = (app.clone(), std::cell::RefCell::new(Vec::<String>::new()));
        // Wayland gives the keyboard back to the other app only when the popup is not there
        let aside = Box::new(move |away: bool| {
            // every Swooplet window steps aside, so a picture of the screen never contains Swooplet itself
            let wins: Vec<_> = a.webview_windows().into_values().filter(|w| ["pill", "card", "settings", "draw"].contains(&w.label()) || w.label().starts_with("cursor-")).collect();
            if away {
                let shown: Vec<_> = wins.iter().filter(|w| w.is_visible().unwrap_or(false)).collect();
                if !shown.is_empty() {
                    // remember exactly which were up: restoring every
                    // window resurrects the hidden empty card (and
                    // settings/draw) as a blank glass rectangle
                    *hidden.borrow_mut() = shown.iter().map(|w| w.label().to_string()).collect();
                    shown.iter().for_each(|w| drop(w.hide()));
                    std::thread::sleep(std::time::Duration::from_millis(160));
                }
            } else {
                let back = hidden.take();
                wins.iter().filter(|w| back.iter().any(|l| l == w.label())).for_each(|w| show(w, w.label() == "settings"));
            }
        });
        Native { linux: Linux::new(folder, aside), app }
    }
    pub fn platform(&self) -> Platform {
        Platform::Linux
    }
    pub fn note(&self) {
        self.linux.note();
    }
    pub fn rect(&self, id: u64) -> Option<Rect> {
        self.linux.rect(id)
    }
    pub fn menu_rect(&self, path: &str) -> Option<Rect> {
        self.linux.menu_rect(path)
    }
    pub fn mouse(&self) -> (f64, f64) {
        self.linux.mouse()
    }
    /// Where an act lands that names no spot: not told here yet.
    pub fn place(&self, _: &Act) -> Option<Rect> {
        None
    }
    pub fn window_rect(&self) -> Option<Rect> {
        None
    }
    pub fn screen(&self) -> Option<Screen> {
        self.linux.screen()
    }
    pub fn menus(&self) -> Option<Vec<String>> {
        self.linux.menus()
    }
    /// Where Swooplet's own windows are.
    fn own(&self) -> Vec<Rect> {
        ["pill", "card", "settings"].iter().filter_map(|n| self.app.get_webview_window(n)).filter(|w| w.is_visible().unwrap_or(false)).filter_map(|w| w.outer_position().ok().zip(w.outer_size().ok())).map(|(p, s)| Rect { x: p.x as f64, y: p.y as f64, w: s.width as f64, h: s.height as f64 }).collect()
    }
    pub fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32) -> Result<String, String> {
        self.linux.shot(part, w, h, &self.own())
    }
    /// What is behind a place on the screen, for the glass. On Wayland the picture comes through
    /// the desktop's screenshot door (or the live stream, when it is running) with Swooplet stepped aside.
    pub fn behind(&self, r: Rect) -> Option<String> {
        let p = self.linux.picture(Some([r.x, r.y, r.w, r.h]), &self.own()).ok()?;
        Some(format!("data:image/jpeg;base64,{}", base64(&p.jpeg().ok()?)))
    }
    pub fn cell(&self, keys: &str, cell: &str) -> Option<Result<(), String>> {
        self.linux.cell(keys, cell)
    }
    pub fn media(&self, action: &str) -> Result<(), String> {
        self.linux.media(action)
    }
    pub fn act(&self, a: &Act) -> Result<(), String> {
        // a click on a place that the popup covers has to reach what is under it
        if let (Act::Click(_, s), false) = (a, self.linux.wayland) {
            let at = match s {
                Spot::At(x, y) => Some((*x, *y)),
                Spot::Row(r) => self.rect(r.id).map(|r| r.middle()),
            };
            if at.is_some_and(|(x, y)| self.own().iter().any(|o| o.touches(&Rect { x, y, w: 1.0, h: 1.0 }))) {
                let w = self.app.get_webview_window("pill");
                w.iter().for_each(|w| drop(w.hide()));
                std::thread::sleep(std::time::Duration::from_millis(120));
                let r = self.linux.act(a);
                w.iter().for_each(|w| show(w, false));
                return r;
            }
        }
        self.linux.act(a)
    }
    pub fn begin(&self, beside: bool, seen: Option<swooplet_linux::Seen>) {
        self.linux.begin(beside, seen);
    }
    pub fn end(&self) {
        self.linux.end();
    }
    pub fn settle(&self, go: &dyn Fn() -> bool) {
        self.linux.settle(go)
    }
    pub fn default_handler(&self, scheme: &str) -> Option<String> {
        self.linux.default_handler(scheme)
    }
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        self.linux.open_url(url)
    }
    pub fn refresh_apps(&self) {
        self.linux.refresh_apps()
    }
}
pub fn choose_display(want: &str) {
    swooplet_linux::choose_display(want);
}
/// For the phone: a live picture of the chosen display, the same JPEG the Mac sends.
pub fn glance(want: &str) -> Result<Vec<u8>, String> {
    swooplet_linux::glance(want)
}
