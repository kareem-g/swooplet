//! The agent cursor: what Swooplet is about to do, shown where it will do it.
//!
//! The executor emits one event per action (see `Computer::act` / `draw` in
//! host/mod.rs). The same JSON goes to every desktop overlay window (one per
//! display, click-through) and to paired phones, which draw the marker over
//! the streamed picture themselves — the frames exclude Swooplet's own
//! windows and the real pointer, so the marker must be client-side there.
//!
//! Coordinates are global logical points. Nothing here assumes a primary
//! display or an origin at 0,0: on a desk where the main display sits at
//! 1920,0 and the second at 0,0, each overlay window localises for itself.
//!
//! This module is platform-free on purpose: Linux, macOS and Windows all
//! compile it unchanged (the Windows host is still `blank`, so there the
//! overlay simply never receives act events yet — guide/phone events work).

use serde_json::{json, Value};
use swooplet_brain::run::{Act, Rect, Spot};
use swooplet_brain::words::How;

/// One thing the agent cursor should show. Mirrors shared/cursor-core.js.
#[derive(Clone, Debug)]
pub struct CursorEvent {
    pub kind: &'static str, // move|click|double|right|dragStart|dragMove|dragEnd|type|key|scroll|open|menu|set|window|guide|circle|highlight|hide
    pub at: Option<(f64, f64)>,
    pub rect: Option<Rect>,
    /// The target's own name, verbatim ("Save", "حفظ"). Never typed text.
    pub name: String,
    pub lang: String, // "en" | "ar" — the language of the person's command
    pub background: bool, // working beside the person: ghost styling
    pub ghost_enabled: bool,
    pub seq: u64,
}

impl CursorEvent {
    pub fn new(kind: &'static str, seq: u64) -> Self {
        CursorEvent { kind, at: None, rect: None, name: String::new(), lang: "en".into(), background: false, ghost_enabled: true, seq }
    }

    /// Wire shape for the overlay windows. `label` is left to the renderer,
    /// which owns the words (cursor-core.js WORDS) — one place to localise.
    pub fn json(&self) -> Value {
        let mut v = json!({
            "kind": self.kind,
            "name": self.name,
            "lang": self.lang,
            "background": self.background,
            "ghostEnabled": self.ghost_enabled,
            "seq": self.seq,
        });
        if let Some((x, y)) = self.at {
            v["x"] = json!(x);
            v["y"] = json!(y);
        }
        if let Some(r) = self.rect {
            v["rect"] = json!({ "x": r.x, "y": r.y, "w": r.w, "h": r.h });
        }
        v
    }

    /// Wire shape for phones: the same event, plus where it lands inside the
    /// chosen display's frame (u/v in 0..1). `inside: false` means the agent
    /// is acting on another display — the phone shows an edge hint instead of
    /// a marker in the wrong place.
    pub fn phone_json(&self, chosen: Option<Rect>) -> Value {
        let mut v = self.json();
        if let (Some((x, y)), Some(d)) = (self.at.or_else(|| self.rect.map(|r| r.middle())), chosen) {
            if d.w > 0.0 && d.h > 0.0 {
                let (u, w) = ((x - d.x) / d.w, (y - d.y) / d.h);
                v["u"] = json!(u.clamp(0.0, 1.0));
                v["v"] = json!(w.clamp(0.0, 1.0));
                v["inside"] = json!((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&w));
            }
        }
        if let (Some(r), Some(d)) = (self.rect, chosen) {
            if d.w > 0.0 && d.h > 0.0 {
                v["rectU"] = json!({
                    "x": (r.x - d.x) / d.w, "y": (r.y - d.y) / d.h,
                    "w": r.w / d.w, "h": r.h / d.h,
                });
            }
        }
        v
    }
}

/// The language of a command, for the label chip: Arabic script wins,
/// else the settings language, else English. Mirrors cursor-core.js langOf.
pub fn lang_of(text: &str, settings_lang: &str) -> String {
    if text.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c) || ('\u{0750}'..='\u{077f}').contains(&c) || ('\u{08a0}'..='\u{08ff}').contains(&c)) {
        return "ar".into();
    }
    if settings_lang == "ar" || settings_lang == "en" {
        return settings_lang.into();
    }
    "en".into()
}

/// What an action looks like as a cursor event, before coordinates are known.
/// `resolve` turns a Spot into a point (and rect when the host knows it):
/// the desktop host resolves Row spots through its native rect/menu_rect,
/// exactly as `Computer::draw` already does for marks. Typing and keys get
/// no name — the label must never carry typed text (it may be a password).
pub fn for_act(a: &Act, seq: u64, resolve: impl Fn(&Spot) -> Option<((f64, f64), Option<Rect>)>) -> Option<CursorEvent> {
    let mut e = match a {
        Act::Click(How::Double, s) => spot_event("double", s, &resolve),
        Act::Click(How::Right, s) => spot_event("right", s, &resolve),
        Act::Click(_, s) => spot_event("click", s, &resolve),
        Act::Drag(from, to) => {
            // One event per drag in the executor; the renderer swoops to the
            // start, then trails to the end. dragMove events only exist if a
            // host streams intermediate points (remote control does).
            let mut e = spot_event("dragStart", from, &resolve)?;
            if let Some(((x, y), _)) = resolve(to) {
                e.rect = Some(Rect { x, y, w: 0.0, h: 0.0 }); // drag end rides in rect
            }
            Some(e)
        }
        Act::Type(_, _) => Some(CursorEvent::new("type", seq)),
        Act::Key(k, _) => {
            let mut e = CursorEvent::new("key", seq);
            // Never typed text; a readable key name for the one action chip
            // ("ctrl+t" -> "Ctrl+T", "space" -> "Space").
            e.name = key_label(k);
            Some(e)
        }
        Act::Scroll(_, _) => Some(CursorEvent::new("scroll", seq)),
        Act::Open(name) => named("open", name, seq),
        Act::Menu(path) => named("menu", path.rsplit(" > ").next().unwrap_or(path), seq),
        Act::Set(row, _) => {
            let mut e = spot_event("set", &Spot::Row(row.clone()), &resolve)?;
            e.name = row.name.clone();
            Some(e)
        }
        Act::Window(_) => Some(CursorEvent::new("window", seq)),
        Act::Move(s) => spot_event("move", s, &resolve),
    }?;
    e.seq = seq;
    Some(e)
}

/// Human-readable key/shortcut label for the cursor chip. Keeps the
/// structure of the shortcut but never carries typed text.
pub fn key_label(k: &str) -> String {
    let one = |part: &str| match part.to_lowercase().as_str() {
        "ctrl" | "control" => "Ctrl".to_string(),
        "cmd" | "command" => "Cmd".to_string(),
        "alt" | "option" => "Alt".to_string(),
        "shift" => "Shift".to_string(),
        "win" | "super" => "Win".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "space" => "Space".to_string(),
        "escape" | "esc" => "Esc".to_string(),
        "tab" => "Tab".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" | "del" => "Delete".to_string(),
        "up" | "down" | "left" | "right" => {
            let mut c = part.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
        p if p.chars().count() == 1 => p.to_uppercase(),
        _ => part.to_string(),
    };
    k.split('+').map(one).collect::<Vec<_>>().join("+")
}

fn named(kind: &'static str, name: &str, seq: u64) -> Option<CursorEvent> {
    let mut e = CursorEvent::new(kind, seq);
    e.name = name.into();
    Some(e)
}

fn spot_event(kind: &'static str, s: &Spot, resolve: &impl Fn(&Spot) -> Option<((f64, f64), Option<Rect>)>) -> Option<CursorEvent> {
    let mut e = CursorEvent::new(kind, 0);
    if let Spot::Row(r) = s {
        e.name = r.name.clone();
    }
    if let Some((at, rect)) = resolve(s) {
        e.at = Some(at);
        e.rect = rect;
    }
    Some(e)
}

/// Tauri window label for one display's overlay. Display ids are opaque
/// ("1920,0,2560,1440" on Linux, a CGDisplay id on the Mac) and may contain
/// characters labels dislike, so keep only [a-zA-Z0-9-_].
pub fn window_label(display_id: &str) -> String {
    let clean: String = display_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    format!("cursor-{clean}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use swooplet_brain::words::Row;

    fn at(x: f64, y: f64) -> impl Fn(&Spot) -> Option<((f64, f64), Option<Rect>)> {
        move |_| Some(((x, y), None))
    }

    #[test]
    fn click_on_main_display_keeps_global_coords() {
        // main at 1920,0: the event must carry 2720, not 800
        let e = for_act(&Act::Click(How::Click, Spot::At(2720.0, 400.0)), 7, at(2720.0, 400.0)).unwrap();
        let v = e.json();
        assert_eq!(v["kind"], "click");
        assert_eq!(v["x"], 2720.0);
        assert_eq!(v["seq"], 7);
    }

    #[test]
    fn phone_normalises_against_chosen_display() {
        let main = Rect { x: 1920.0, y: 0.0, w: 2560.0, h: 1440.0 };
        let mut e = CursorEvent::new("click", 1);
        e.at = Some((1920.0 + 1280.0, 720.0));
        let v = e.phone_json(Some(main));
        assert_eq!(v["u"], 0.5);
        assert_eq!(v["v"], 0.5);
        assert_eq!(v["inside"], true);
        e.at = Some((300.0, 200.0)); // second display while main is chosen
        let v = e.phone_json(Some(main));
        assert_eq!(v["inside"], false);
        assert_eq!(v["u"], 0.0);
    }

    #[test]
    fn key_names_are_readable_not_garbled() {
        assert_eq!(key_label("ctrl+t"), "Ctrl+T");
        assert_eq!(key_label("space"), "Space");
        assert_eq!(key_label("shift+tab"), "Shift+Tab");
    }

    #[test]
    fn typing_never_carries_the_text() {
        let e = for_act(&Act::Type("hunter2".into(), false), 1, at(0.0, 0.0)).unwrap();
        assert_eq!(e.kind, "type");
        assert!(e.name.is_empty());
        assert!(!e.json().to_string().contains("hunter2"));
    }

    #[test]
    fn row_name_and_language() {
        let row = Row { id: 3, role: "button", name: "حفظ".into(), value: String::new(), same: 0 };
        let e = for_act(&Act::Click(How::Click, Spot::Row(row)), 1, at(10.0, 10.0)).unwrap();
        assert_eq!(e.name, "حفظ");
        assert_eq!(lang_of("افتح الكروم", "en"), "ar");
        assert_eq!(lang_of("open chrome", "ar"), "ar");
        assert_eq!(lang_of("open chrome", ""), "en");
    }

    #[test]
    fn window_labels_are_safe() {
        assert_eq!(window_label("1920,0,2560,1440"), "cursor-1920-0-2560-1440");
        assert_eq!(window_label("69733376"), "cursor-69733376");
    }
}
