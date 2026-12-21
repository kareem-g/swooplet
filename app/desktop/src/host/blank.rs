//! Systems whose native part is not written yet: the popup works, but it cannot see or control anything.
use swooplet_brain::run::{Act, Rect};
use swooplet_brain::words::{Platform, Screen};
use tauri::{AppHandle, WebviewWindow};

pub fn float(_: &WebviewWindow) {}
pub fn show(w: &WebviewWindow, key: bool) {
    let _ = w.show();
    if key {
        let _ = w.set_focus();
    }
}
pub fn permissions() -> (bool, bool) {
    (false, false)
}
pub fn ask_permission(_: &str) {}

pub struct Native;
impl Native {
    pub fn new(_: AppHandle) -> Self {
        Native
    }
    pub fn platform(&self) -> Platform {
        if cfg!(windows) { Platform::Windows } else { Platform::Linux }
    }
    pub fn rect(&self, _: u64) -> Option<Rect> {
        None
    }
    pub fn menu_rect(&self, _: &str) -> Option<Rect> {
        None
    }
    pub fn mouse(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
    /// Where an act lands that names no spot: not told here yet.
    pub fn place(&self, _: &Act) -> Option<Rect> {
        None
    }
    pub fn window_rect(&self) -> Option<Rect> {
        None
    }
    pub fn screen(&self) -> Option<Screen> {
        None
    }
    pub fn menus(&self) -> Option<Vec<String>> {
        None
    }
    pub fn shot(&self, _: Option<[f64; 4]>, _: u32, _: u32) -> Result<String, String> {
        Err("Swooplet cannot see the screen on this system yet".into())
    }
    pub fn act(&self, _: &Act) -> Result<(), String> {
        Err("Swooplet cannot control this system yet".into())
    }
    pub fn media(&self, _: &str) -> Result<(), String> {
        Err("Swooplet cannot control media on this system yet".into())
    }
    pub fn begin(&self, _: bool) {}
    pub fn end(&self) {}
    pub fn settle(&self, _go: &dyn Fn() -> bool) {}
    pub fn default_handler(&self, _scheme: &str) -> Option<String> { None }
    pub fn open_url(&self, _url: &str) -> Result<(), String> {
        Err("Opening links is not available on this system yet".into())
    }
    pub fn refresh_apps(&self) {}
}
pub fn choose_display(_: &str) {}
/// For the phone.
pub fn glance(_: &str) -> Result<Vec<u8>, String> {
    Err("The live picture only works with a Mac for now".into())
}
