//! The native part of each system: what is on the screen, and the mouse and keyboard. Drawing is the same everywhere.
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as native;
#[cfg(not(target_os = "macos"))]
mod blank;
#[cfg(not(target_os = "macos"))]
use blank as native;

pub use native::{ask_permission, float, permissions, show};
use serde_json::json;
use swooplet_brain::run::{Act, Host, Mark, Spot};
use swooplet_brain::words::{Platform, Screen};
use tauri::{AppHandle, Emitter, Manager};

/// A place on the screen in points from the top left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    pub fn touches(&self, o: &Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
    pub fn middle(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

pub struct Computer {
    app: AppHandle,
    native: native::Native,
}
impl Computer {
    pub fn new(app: AppHandle) -> Self {
        Computer { native: native::Native::new(app.clone()), app }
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
    fn shot(&self, part: Option<[f64; 4]>, w: u32, h: u32) -> Result<String, String> {
        self.native.shot(part, w, h)
    }
    fn act(&self, a: &Act) -> Result<(), String> {
        self.native.act(a)
    }
    fn draw(&self, marks: &[Mark]) {
        let list: Vec<_> = marks
            .iter()
            .filter_map(|m| {
                let r = match &m.spot {
                    Spot::At(x, y) => Rect { x: *x, y: *y, w: 0.0, h: 0.0 },
                    Spot::Row(r) => self.native.rect(r.id)?,
                };
                Some(json!({"x": r.x, "y": r.y, "w": r.w, "h": r.h, "label": m.label, "shape": m.shape.name(), "color": m.color}))
            })
            .collect();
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
    fn settle(&self) {
        self.native.settle()
    }
}
