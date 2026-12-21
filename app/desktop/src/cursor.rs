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
use std::time::Duration;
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
    /// Optional explicit label supplied by the harness (already in the person's words).
    pub label: String,
    /// Opaque language tag of the running command, when the harness provides one.
    pub lang: String,
    pub background: bool, // working beside the person: ghost styling
    pub ghost_enabled: bool,
    pub seq: u64,
}

impl CursorEvent {
    pub fn new(kind: &'static str, seq: u64) -> Self {
        CursorEvent { kind, at: None, rect: None, name: String::new(), label: String::new(), lang: String::new(), background: false, ghost_enabled: true, seq }
    }

    /// On this frame: the pointer in its middle, and its edges lit when it has a size.
    fn put(&mut self, r: Rect) {
        self.at = Some(r.middle());
        self.rect = (r.w > 0.0 && r.h > 0.0).then_some(r);
    }

    /// Wire shape for the overlay windows. The renderer shows `label` when the
    /// harness supplied one, else the dynamic target name; no built-in word table.
    pub fn json(&self) -> Value {
        let mut v = json!({
            "kind": self.kind,
            "name": self.name,
            "lang": self.lang,
            "background": self.background,
            "ghostEnabled": self.ghost_enabled,
            "seq": self.seq,
        });
        if !self.label.is_empty() {
            v["label"] = json!(self.label);
        }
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

/// What an action looks like as a cursor event, before coordinates are known.
/// `resolve` turns a Spot into a point (and rect when the host knows it):
/// the desktop host resolves Row spots through its native rect/menu_rect,
/// exactly as `Computer::draw` already does for marks. Typing and keys get
/// no name — the label must never carry typed text (it may be a password).
/// `place` answers for the acts that name no spot (keys, menus, windows...):
/// the frame of what they land on, as far as the host can tell.
pub fn for_act(a: &Act, seq: u64, resolve: impl Fn(&Spot) -> Option<((f64, f64), Option<Rect>)>, place: impl Fn(&Act) -> Option<Rect>) -> Option<CursorEvent> {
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
    if e.at.is_none() && e.kind != "dragStart" {
        if let Some(r) = place(a) {
            e.put(r);
        }
    }
    e.seq = seq;
    Some(e)
}

/// After an act that moves, resizes or opens a window: the window where it is
/// now. None for the acts that leave no window of their own to show.
pub fn after_act(a: &Act, seq: u64, window: impl Fn() -> Option<Rect>) -> Option<CursorEvent> {
    match a {
        Act::Open(_) => {}
        // the window is gone; the one behind it did nothing
        Act::Window(w) if matches!(w.as_str(), "close" | "minimize") => return None,
        Act::Window(_) => {}
        _ => return None,
    }
    let mut e = CursorEvent::new("window", seq);
    e.put(window()?);
    Some(e)
}

/// The part of `r` that lies in `window`. A web page says it is as high as all
/// that can be scrolled, so its own middle is often far off the screen.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn part_in(r: Rect, window: Rect) -> Option<Rect> {
    let (x, y) = (r.x.max(window.x), r.y.max(window.y));
    let (w, h) = ((r.x + r.w).min(window.x + window.w) - x, (r.y + r.h).min(window.y + window.h) - y);
    (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h })
}

/// Long enough to glide there and to be seen.
const SEEN: Duration = Duration::from_millis(1500);
/// How much longer the last mark stays when the task is over. A task of one
/// key press ends within milliseconds: hidden at once, its mark was never seen.
pub fn stays(since_last_mark: Option<Duration>) -> Duration {
    since_last_mark.map_or(Duration::ZERO, |t| SEEN.saturating_sub(t))
}

/// The end of the drag that `start` began, once the button is up again: the
/// marker shows the drop when and where it really happened.
pub fn dragged(start: &CursorEvent, seq: u64) -> Option<CursorEvent> {
    let end = start.rect.filter(|_| start.kind == "dragStart")?;
    let mut e = CursorEvent { kind: "dragEnd", at: Some((end.x, end.y)), rect: None, seq, ..start.clone() };
    e.label.clear();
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

    fn nowhere(_: &Act) -> Option<Rect> {
        None
    }
    fn lost(_: &Spot) -> Option<((f64, f64), Option<Rect>)> {
        None
    }
    const FRAME: Rect = Rect { x: 100.0, y: 50.0, w: 800.0, h: 600.0 };

    #[test]
    fn acts_without_a_spot_show_where_they_land() {
        let acts = [
            (Act::Key("space".into(), 1), "key", "Space"),
            (Act::Type("hunter2".into(), false), "type", ""),
            (Act::Menu("View > Zoom In".into()), "menu", "Zoom In"),
            (Act::Window("left".into()), "window", ""),
            (Act::Window("screen".into()), "window", ""),
            (Act::Window("unscreen".into()), "window", ""),
            (Act::Scroll("down".into(), 2), "scroll", ""),
            (Act::Open("Notes".into()), "open", "Notes"),
        ];
        for (a, kind, name) in acts {
            let e = for_act(&a, 4, lost, |asked| {
                assert_eq!(*asked, a);
                Some(FRAME)
            }).unwrap();
            assert_eq!((e.kind, e.name.as_str(), e.seq), (kind, name, 4));
            assert_eq!(e.at, Some((500.0, 350.0)), "{kind}");
            assert_eq!(e.json()["rect"]["w"], 800.0, "{kind}");
        }
    }

    #[test]
    fn a_pressed_control_is_marked_at_its_own_frame() {
        // "Skip this ad" is pressed through accessibility; the mouse never goes there
        let row = Row { id: 1, role: "button", name: "Skip".into(), value: String::new(), same: 0 };
        let own = Rect { x: 700.0, y: 500.0, w: 80.0, h: 30.0 };
        let e = for_act(&Act::Click(How::Click, Spot::Row(row)), 1, |_| Some((own.middle(), Some(own))), |_| Some(FRAME)).unwrap();
        assert_eq!(e.at, Some((740.0, 515.0)));
        assert_eq!(e.json()["rect"]["x"], 700.0);
    }

    #[test]
    fn a_place_without_a_size_has_no_frame() {
        let e = for_act(&Act::Open("Notes".into()), 1, lost, |_| Some(Rect { x: 9.0, y: 8.0, w: 0.0, h: 0.0 })).unwrap();
        assert_eq!(e.at, Some((9.0, 8.0)));
        assert!(e.json().get("rect").is_none());
        // and nowhere at all is still an event: its key is shown where the pointer was
        let e = for_act(&Act::Key("space".into(), 1), 1, lost, nowhere).unwrap();
        assert!(e.at.is_none() && e.rect.is_none());
    }

    #[test]
    fn a_moved_window_is_marked_where_it_went() {
        for w in ["left", "right", "full", "screen", "unscreen", "next"] {
            let e = after_act(&Act::Window(w.into()), 5, || Some(FRAME)).unwrap();
            assert_eq!((e.kind, e.at, e.seq), ("window", Some((500.0, 350.0)), 5));
        }
        assert!(after_act(&Act::Open("Notes".into()), 5, || Some(FRAME)).is_some());
        assert!(after_act(&Act::Open("Notes".into()), 5, || None).is_none());
        for a in [Act::Window("close".into()), Act::Window("minimize".into()), Act::Key("space".into(), 1)] {
            assert!(after_act(&a, 5, || panic!("not asked")).is_none());
        }
    }

    #[test]
    fn a_long_page_is_marked_in_its_window() {
        let page = Rect { x: 100.0, y: -2000.0, w: 800.0, h: 9000.0 };
        let r = part_in(page, FRAME).unwrap();
        assert_eq!((r.x, r.y, r.w, r.h), (100.0, 50.0, 800.0, 600.0));
        assert!(part_in(Rect { x: 0.0, y: 900.0, w: 10.0, h: 10.0 }, FRAME).is_none());
    }

    #[test]
    fn the_last_mark_stays_long_enough_to_be_seen() {
        assert_eq!(stays(Some(Duration::from_millis(5))), Duration::from_millis(1495));
        assert_eq!(stays(Some(Duration::from_secs(4))), Duration::ZERO);
        assert_eq!(stays(None), Duration::ZERO);
    }

    #[test]
    fn click_on_main_display_keeps_global_coords() {
        // main at 1920,0: the event must carry 2720, not 800
        let e = for_act(&Act::Click(How::Click, Spot::At(2720.0, 400.0)), 7, at(2720.0, 400.0), nowhere).unwrap();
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
        let e = for_act(&Act::Type("hunter2".into(), false), 1, at(0.0, 0.0), nowhere).unwrap();
        assert_eq!(e.kind, "type");
        assert!(e.name.is_empty());
        assert!(!e.json().to_string().contains("hunter2"));
    }

    #[test]
    fn row_name_and_explicit_label() {
        let row = Row { id: 3, role: "button", name: "حفظ".into(), value: String::new(), same: 0 };
        let e = for_act(&Act::Click(How::Click, Spot::Row(row)), 1, at(10.0, 10.0), nowhere).unwrap();
        assert_eq!(e.name, "حفظ");
        let mut e = CursorEvent::new("click", 2);
        e.label = "dynamic label".into();
        e.lang = "xx".into();
        let v = e.json();
        assert_eq!(v["label"], "dynamic label");
        assert_eq!(v["lang"], "xx");
        assert_eq!(CursorEvent::new("click", 3).label, "");
    }

    #[test]
    fn a_drag_ends_where_and_when_it_was_let_go() {
        let to = |s: &Spot| match s { Spot::At(x, y) => Some(((*x, *y), None)), _ => None };
        let start = for_act(&Act::Drag(Spot::At(10.0, 20.0), Spot::At(300.0, 40.0)), 4, to, |_| None).unwrap();
        assert_eq!((start.kind, start.at), ("dragStart", Some((10.0, 20.0))));
        let end = dragged(&start, 5).unwrap();
        assert_eq!((end.kind, end.at, end.rect, end.seq), ("dragEnd", Some((300.0, 40.0)), None, 5));
        let click = for_act(&Act::Click(How::Click, Spot::At(1.0, 2.0)), 6, to, |_| None).unwrap();
        assert!(dragged(&click, 7).is_none());
    }

    #[test]
    fn window_labels_are_safe() {
        assert_eq!(window_label("1920,0,2560,1440"), "cursor-1920-0-2560-1440");
        assert_eq!(window_label("69733376"), "cursor-69733376");
    }
}
