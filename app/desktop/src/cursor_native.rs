//! Linux agent cursor: a native GTK/Cairo transparent overlay per display.
//!
//! Why not the web overlay here: WebKitGTK's transparent window does not
//! clear old pixels between its own frames, so semi-transparent rings, chips
//! and glyphs accumulated into blue blobs and ghost trails. Cairo on a GTK
//! RGBA window clears the surface with OPERATOR_SOURCE every frame and draws
//! the Swooplet logo glyph, one action chip and one subtle click ring.
use crate::cursor::CursorEvent;
use gtk::cairo::{self, Context, LineCap, LineJoin, Operator};
use gtk::gdk;
use gtk::glib;
use gtk::glib::translate::ToGlibPtr;
use gtk::pango;
use gtk::prelude::*;
use std::rc::Rc;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use swooplet_brain::run::Rect;
use tauri::AppHandle;

const ORB: f64 = 28.0;
const ACCENT: (f64, f64, f64) = (0.24, 0.62, 1.0);
const IDLE_HIDE: Duration = Duration::from_millis(2600);
const FADE: Duration = Duration::from_millis(240);
const RIPPLE: Duration = Duration::from_millis(480);
const GUIDE_HOLD: Duration = Duration::from_millis(2100);

enum Msg {
    Event(CursorEvent),
    Hide,
}

static TX: OnceLock<Mutex<Option<Sender<Msg>>>> = OnceLock::new();

/// Send one executor event to the native cursor windows (called from any thread).
pub fn send(e: CursorEvent) {
    if let Some(tx) = TX.get().and_then(|m| m.lock().ok()).and_then(|g| g.clone()) {
        let _ = tx.send(Msg::Event(e));
    }
}

/// Hide the overlay at once (setting switched off, app quitting).
pub fn hide() {
    if let Some(tx) = TX.get().and_then(|m| m.lock().ok()).and_then(|g| g.clone()) {
        let _ = tx.send(Msg::Hide);
    }
}

#[derive(Clone, Copy)]
struct Seg {
    from: (f64, f64),
    to: (f64, f64),
    start: Instant,
    dur: Duration,
}
impl Seg {
    fn at(&self, now: Instant) -> ((f64, f64), bool) {
        let t = now.saturating_duration_since(self.start).as_secs_f64() / self.dur.as_secs_f64().max(0.001);
        if t >= 1.0 {
            return (self.to, true);
        }
        let t = t.clamp(0.0, 1.0);
        let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
        ((self.from.0 + (self.to.0 - self.from.0) * e, self.from.1 + (self.to.1 - self.from.1) * e), false)
    }
}

#[derive(Clone)]
struct Guide {
    circle: bool,
    rect: Rect,
    until: Instant,
}

#[derive(Default)]
struct State {
    active: bool,
    opacity: f64,
    pos: Option<(f64, f64)>,
    seg: Option<Seg>,
    label: Option<String>,
    kind: &'static str,
    mode: &'static str,
    ghost: bool,
    last_event: Option<Instant>,
    pending_ripple: Option<((f64, f64), Instant)>,
    ripple: Option<(f64, f64, Instant)>,
    guide: Option<Guide>,
    trail: Vec<((f64, f64), Instant)>,
}

fn ease(t: f64) -> f64 {
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

fn label_for(e: &CursorEvent) -> Option<String> {
    let lang = if e.lang == "ar" || e.lang == "tr" { e.lang.as_str() } else { "en" };
    let name = e.name.trim();
    let text = match (lang, e.kind) {
        ("ar", "click") => if name.is_empty() { "بيضغط".into() } else { format!("بيضغط على {name}") },
        ("ar", "double") => if name.is_empty() { "بيضغط مرتين".into() } else { format!("بيضغط مرتين على {name}") },
        ("ar", "right") => if name.is_empty() { "بيضغط يمين".into() } else { format!("بيضغط يمين على {name}") },
        ("ar", "dragStart") | ("ar", "dragMove") | ("ar", "dragEnd") => "بيسحب".into(),
        ("ar", "type") | ("ar", "key") => "بيكتب".into(),
        ("ar", "scroll") => "بيمرّر".into(),
        ("ar", "open") => if name.is_empty() { "بيفتح".into() } else { format!("بيفتح {name}") },
        ("ar", "menu") => if name.is_empty() { "بيفتح القائمة".into() } else { format!("بيفتح {name}") },
        ("ar", "set") => if name.is_empty() { "بيغيّرها".into() } else { format!("بيغيّرها {name}") },
        ("ar", _) => return None,
        ("tr", "click") => if name.is_empty() { "Tıklanıyor".into() } else { format!("{name} tıklanıyor") },
        ("tr", "double") => if name.is_empty() { "Çift tıklanıyor".into() } else { format!("{name} çift tıklanıyor") },
        ("tr", "right") => if name.is_empty() { "Sağ tıklanıyor".into() } else { format!("{name} sağ tıklanıyor") },
        ("tr", "dragStart") | ("tr", "dragMove") | ("tr", "dragEnd") => "Sürükleniyor".into(),
        ("tr", "type") | ("tr", "key") => "Yazılıyor".into(),
        ("tr", "scroll") => "Kaydırılıyor".into(),
        ("tr", "open") => if name.is_empty() { "Açılıyor".into() } else { format!("{name} açılıyor") },
        ("tr", "menu") => if name.is_empty() { "Menü açılıyor".into() } else { format!("{name} açılıyor") },
        ("tr", _) => return None,
        (_, "click") => if name.is_empty() { "Clicking".into() } else { format!("Clicking {name}") },
        (_, "double") => if name.is_empty() { "Double-clicking".into() } else { format!("Double-clicking {name}") },
        (_, "right") => if name.is_empty() { "Right-clicking".into() } else { format!("Right-clicking {name}") },
        (_, "dragStart") | (_, "dragMove") | (_, "dragEnd") => "Dragging".into(),
        (_, "type") => "Typing".into(),
        (_, "key") => if name.is_empty() { "Pressing a key".into() } else { format!("Pressing {name}") },
        (_, "scroll") => "Scrolling".into(),
        (_, "open") => if name.is_empty() { "Opening".into() } else { format!("Opening {name}") },
        (_, "menu") => if name.is_empty() { "Opening the menu".into() } else { format!("Opening {name}") },
        (_, "set") => if name.is_empty() { "Changing it".into() } else { format!("Changing {name}") },
        (_, "window") => "Window".into(),
        (_, "guide") | (_, "highlight") | (_, "circle") => return None,
        _ => return None,
    };
    Some(text)
}

fn start_move(st: &mut State, to: (f64, f64), now: Instant) {
    match st.pos {
        Some(from) => {
            let d = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
            if d < 2.0 {
                st.pos = Some(to);
                st.seg = None;
            } else {
                let ms = (180.0 + d * 0.22).clamp(180.0, 420.0) as u64;
                st.seg = Some(Seg { from, to, start: now, dur: Duration::from_millis(ms) });
            }
        }
        None => st.pos = Some(to),
    }
}

fn clear(st: &mut State) {
    st.active = false;
    st.opacity = 0.0;
    st.seg = None;
    st.label = None;
    st.pending_ripple = None;
    st.ripple = None;
    st.guide = None;
    st.trail.clear();
}

fn apply(st: &mut State, msg: Msg, now: Instant) {
    match msg {
        Msg::Hide => clear(st),
        Msg::Event(e) => {
            if e.background && !e.ghost_enabled {
                clear(st);
                return;
            }
            if e.kind == "hide" {
                clear(st);
                return;
            }
            st.ghost = e.background;
            st.kind = e.kind;
            st.last_event = Some(now);
            let target = e.at.or_else(|| e.rect.map(|r| (r.x + r.w / 2.0, r.y + r.h / 2.0)));
            match e.kind {
                "guide" | "highlight" | "circle" => {
                    if let Some(r) = e.rect {
                        st.guide = Some(Guide { circle: e.kind == "circle", rect: r, until: now + GUIDE_HOLD });
                    }
                    if let Some(t) = target {
                        start_move(st, t, now);
                    }
                    st.mode = "guide";
                    st.label = None;
                }
                "dragStart" => {
                    if let Some(t) = target {
                        start_move(st, t, now);
                    }
                    st.mode = "dragging";
                    st.trail.clear();
                    st.label = label_for(&e);
                }
                "dragMove" => {
                    if let Some(t) = target {
                        start_move(st, t, now);
                    }
                    st.mode = "dragging";
                    st.label = label_for(&e);
                }
                "dragEnd" => {
                    if let Some(t) = target {
                        if let Some(from) = st.pos {
                            let ms = (220.0 + ((t.0 - from.0).powi(2) + (t.1 - from.1).powi(2)).sqrt() * 0.22).clamp(220.0, 420.0) as u64;
                            st.seg = Some(Seg { from, to: t, start: now, dur: Duration::from_millis(ms) });
                            st.pending_ripple = Some((t, now + Duration::from_millis(ms)));
                        } else {
                            st.pos = Some(t);
                            st.pending_ripple = Some((t, now));
                        }
                    }
                    st.mode = "acting";
                    st.label = label_for(&e);
                }
                "type" | "key" => {
                    if let Some(t) = target {
                        start_move(st, t, now);
                    }
                    st.mode = "typing";
                    st.label = label_for(&e);
                }
                "scroll" => {
                    if let Some(t) = target {
                        start_move(st, t, now);
                    }
                    st.mode = "acting";
                    st.label = label_for(&e);
                }
                _ => {
                    if let Some(t) = target {
                        let from = st.pos;
                        start_move(st, t, now);
                        if matches!(e.kind, "click" | "double" | "right") {
                            let due = match (&st.seg, from) {
                                (Some(seg), _) => now + seg.dur,
                                _ => now,
                            };
                            st.pending_ripple = Some((t, due));
                            if let Some(r) = e.rect {
                                if r.w > 0.0 || r.h > 0.0 {
                                    st.guide = Some(Guide { circle: false, rect: r, until: now + Duration::from_millis(700) });
                                }
                            }
                        }
                    }
                    st.mode = "acting";
                    st.label = label_for(&e);
                }
            }
            st.active = true;
            if st.opacity < 0.05 {
                st.opacity = 1.0;
            }
        }
    }
}

fn advance(st: &mut State, now: Instant, dt: Duration) {
    if let Some(seg) = st.seg {
        let (p, done) = seg.at(now);
        st.pos = Some(p);
        if done {
            st.seg = None;
            if st.mode == "moving" {
                st.mode = "acting";
            }
        }
    }
    if let Some((p, due)) = st.pending_ripple {
        if now >= due {
            st.ripple = Some((p.0, p.1, now));
            st.pending_ripple = None;
        }
    }
    if let Some((_, _, at)) = st.ripple {
        if now.saturating_duration_since(at) > RIPPLE {
            st.ripple = None;
        }
    }
    if st.guide.as_ref().is_some_and(|g| now > g.until) {
        st.guide = None;
    }
    if st.mode == "dragging" {
        if let Some(p) = st.pos {
            if st.trail.last().is_none_or(|(q, _)| ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt() > 6.0) {
                st.trail.push((p, now));
                if st.trail.len() > 24 {
                    let n = st.trail.len() - 24;
                    st.trail.drain(0..n);
                }
            }
        }
    }
    st.trail.retain(|(_, t)| now.saturating_duration_since(*t) < Duration::from_millis(450));
    if st.active {
        let idle = st.last_event.is_some_and(|t| now.saturating_duration_since(t) > IDLE_HIDE);
        if idle {
            let dec = (dt.as_secs_f64() / FADE.as_secs_f64()).min(1.0);
            st.opacity = (st.opacity - dec).max(0.0);
            if st.opacity <= 0.0 {
                clear(st);
            }
        }
    }
}

fn angle_round_rect(cr: &Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3.0 * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

fn tail_path(cr: &Context) {
    cr.move_to(3.5, 5.5);
    cr.curve_to(8.5, 4.6, 12.1, 7.0, 13.4, 11.6);
}
fn arrow_path(cr: &Context) {
    cr.move_to(11.4, 11.5);
    cr.line_to(20.5, 14.8);
    cr.line_to(16.5, 16.7);
    cr.line_to(14.6, 20.7);
    cr.close_path();
}

fn draw_glyph(cr: &Context, x: f64, y: f64, opacity: f64, mode: &str, ghost: bool) {
    let k = ORB / 24.0;
    let _ = cr.save();
    cr.translate(x - ORB / 2.0, y - ORB / 2.0);
    cr.scale(k, k);
    cr.set_line_cap(LineCap::Round);
    cr.set_line_join(LineJoin::Round);
    let alpha = opacity * if ghost { 0.55 } else { 1.0 };
    // soft shadow then blue ink rim, so the white glyph reads on light and dark pages
    let _ = cr.save();
    cr.translate(0.0, 1.3);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.38 * alpha);
    cr.set_line_width(4.2);
    tail_path(cr);
    let _ = cr.stroke();
    arrow_path(cr);
    cr.fill();
    let _ = cr.restore();
    cr.set_source_rgba(8.0 / 255.0, 45.0 / 255.0, 125.0 / 255.0, 0.95 * alpha);
    cr.set_line_width(if mode == "typing" { 3.8 } else { 3.6 });
    tail_path(cr);
    let _ = cr.stroke();
    arrow_path(cr);
    let _ = cr.stroke_preserve();
    cr.fill();
    // white swoosh + arrow (the Swooplet logo mark itself)
    cr.set_source_rgba(1.0, 1.0, 1.0, alpha);
    cr.set_line_width(2.35);
    if mode == "typing" {
        let off = (Instant::now().elapsed().as_secs_f64() * 20.0) % 19.0;
        cr.set_dash(&[5.0, 14.0], off);
    }
    tail_path(cr);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    arrow_path(cr);
    let _ = cr.stroke_preserve();
    cr.fill();
    let _ = cr.restore();
}

fn draw_chip(widget: &gtk::Window, cr: &Context, x: f64, y: f64, text: &str, opacity: f64, ghost: bool) {
    let pctx = widget.create_pango_context();
    let layout = pango::Layout::new(&pctx);
    let desc = pango::FontDescription::from_string("Sans Bold 12.5");
    layout.set_font_description(Some(&desc));
    layout.set_text(text);
    let (mut tw, th) = layout.pixel_size();
    let max_w = 236;
    if tw > max_w {
        layout.set_ellipsize(pango::EllipsizeMode::End);
        layout.set_width(max_w * pango::SCALE);
        let (nw, nh) = layout.pixel_size();
        tw = nw.max(1);
        let _ = nh;
    }
    let w = ((tw as f64) + 22.0).min(260.0);
    let h = 27.0;
    let _ = cr.save();
    cr.set_operator(Operator::Over);
    // soft shadow
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22 * opacity);
    angle_round_rect(cr, x, y + 3.0, w, h, 13.5);
    cr.fill();
    // chip (nearly opaque so labels underneath never garble the words)
    cr.set_source_rgba(1.0, 1.0, 1.0, 0.97 * opacity);
    angle_round_rect(cr, x, y, w, h, 13.5);
    cr.fill();
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.12 * opacity);
    cr.set_line_width(1.0);
    if ghost {
        cr.set_dash(&[4.0, 3.0], 0.0);
    }
    angle_round_rect(cr, x + 0.5, y + 0.5, w - 1.0, h - 1.0, 13.0);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    // text
    cr.set_source_rgba(13.0 / 255.0, 13.0 / 255.0, 13.0 / 255.0, opacity);
    cr.move_to(x + 11.0, y + ((h - th as f64) / 2.0).max(0.0));
    unsafe {
        pango_cairo_show_layout(cr.to_glib_none().0, layout.to_glib_none().0);
    }
    let _ = cr.restore();
}

#[link(name = "pangocairo-1.0")]
unsafe extern "C" {
    fn pango_cairo_show_layout(cr: *mut gtk::cairo::ffi::cairo_t, layout: *mut gtk::pango::ffi::PangoLayout);
}

fn draw_window(widget: &gtk::Window, cr: &Context, shared: &Arc<Mutex<State>>, disp: Rect) {
    // Fully clear the transparent surface every frame (source-copy), so no old
    // ring, glyph or wider label can ever stay behind.
    let _ = cr.set_operator(Operator::Source);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
    let _ = cr.paint();
    let _ = cr.set_operator(Operator::Over);

    let st = shared.lock().unwrap();
    if !st.active || st.opacity <= 0.003 {
        return;
    }
    let Some(pos) = st.pos else { return };
    let p = (pos.0 - disp.x, pos.1 - disp.y);
    if p.0 < -300.0 || p.0 > disp.w + 300.0 || p.1 < -300.0 || p.1 > disp.h + 300.0 {
        return;
    }
    let now = Instant::now();
    let op = st.opacity;

    // guide highlight / circle
    if let Some(g) = &st.guide {
        let r = g.rect;
        let (gx, gy) = (r.x - disp.x, r.y - disp.y);
        let pad = 8.0;
        let w2 = (r.w + pad * 2.0).max(56.0);
        let h2 = (r.h + pad * 2.0).max(56.0);
        let (cx, cy) = (gx + r.w / 2.0, gy + r.h / 2.0);
        let pulse = (now.elapsed().as_secs_f64() * 4.5).sin() * 2.0;
        let _ = cr.save();
        cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, 0.10 * op);
        if g.circle {
            cr.save();
            cr.translate(cx, cy);
            cr.scale(w2 / 2.0 + pulse, h2 / 2.0 + pulse);
            cr.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
            cr.restore();
            cr.fill_preserve();
            cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, 0.95 * op);
            cr.set_line_width(2.5);
            let _ = cr.stroke();
        } else {
            let rw = (w2 + pulse).max(8.0);
            let rh = (h2 + pulse).max(8.0);
            let rx = cx - rw / 2.0;
            let ry = cy - rh / 2.0;
            let rad = rh / 2.0_f64.min(22.0);
            angle_round_rect(cr, rx, ry, rw, rh, rad);
            cr.fill_preserve();
            cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, 0.95 * op);
            cr.set_line_width(2.5);
            let _ = cr.stroke();
        }
        let _ = cr.restore();
    }

    // drag trail beads
    for (i, (t, at)) in st.trail.iter().enumerate() {
        let k = (i + 1) as f64 / st.trail.len().max(1) as f64;
        let age = now.saturating_duration_since(*at).as_secs_f64() / 0.45;
        let a = (1.0 - age).clamp(0.0, 1.0);
        let lp = (t.0 - disp.x, t.1 - disp.y);
        cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, 0.20 * a * k);
        cr.arc(lp.0, lp.1, 3.0 + 9.0 * k, 0.0, std::f64::consts::TAU);
        cr.fill_preserve();
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.35 * a * k);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
    }

    // one clean fading click ring at the exact acting point
    if let Some((rx, ry, at)) = st.ripple {
        let t = (now.saturating_duration_since(at).as_secs_f64() / RIPPLE.as_secs_f64()).clamp(0.0, 1.0);
        let radius = 11.0 + (48.0 - 11.0) * ease(t);
        let alpha = (1.0 - t) * 0.55;
        cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, alpha);
        cr.set_line_width(2.0);
        cr.arc(rx - disp.x, ry - disp.y, radius, 0.0, std::f64::consts::TAU);
        let _ = cr.stroke();
    }

    // the cursor itself: just the Swooplet logo glyph
    draw_glyph(cr, p.0, p.1, op, st.mode, st.ghost);

    if st.mode == "typing" {
        let bx = p.0 + 7.0;
        let by = p.1 + 9.0;
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.93 * op);
        angle_round_rect(cr, bx, by, 22.0, 13.0, 6.5);
        cr.fill_preserve();
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.14 * op);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        let phase = now.elapsed().as_secs_f64() * 6.0;
        for i in 0..3 {
            let ph = (phase - i as f64 * 0.8).sin();
            cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, op * (0.55 + 0.35 * (ph * 0.5 + 0.5)));
            cr.arc(bx + 5.0 + i as f64 * 6.0, by + 6.5 - ph * 1.2, 1.5, 0.0, std::f64::consts::TAU);
            cr.fill();
        }
    }
    if st.kind == "scroll" && st.mode == "acting" {
        let y = p.1 + 17.0 + (now.elapsed().as_secs_f64() * 5.0).sin() * 1.5;
        let _ = cr.save();
        cr.translate(p.0, y);
        cr.scale(14.0 / 24.0, 14.0 / 24.0);
        cr.translate(-12.0, -12.0);
        cr.set_source_rgba(ACCENT.0, ACCENT.1, ACCENT.2, op);
        cr.set_line_width(2.7);
        cr.set_line_cap(LineCap::Round);
        cr.set_line_join(LineJoin::Round);
        cr.move_to(6.0, 9.5);
        cr.line_to(12.0, 4.0);
        cr.line_to(18.0, 9.5);
        cr.move_to(6.0, 14.5);
        cr.line_to(12.0, 20.0);
        cr.line_to(18.0, 14.5);
        let _ = cr.stroke();
        let _ = cr.restore();
    }

    if let Some(label) = &st.label {
        if !label.is_empty() {
            // measure once for placement using a temporary label geometry
            let pctx = widget.create_pango_context();
            let layout = pango::Layout::new(&pctx);
            let desc = pango::FontDescription::from_string("Sans Bold 12.5");
            layout.set_font_description(Some(&desc));
            layout.set_text(label);
            let (tw, _) = layout.pixel_size();
            let lw = ((tw as f64) + 22.0).min(260.0);
            let lh = 27.0;
            let gap = ORB / 2.0 + 14.0;
            let mut x = p.0 + gap;
            if x + lw > disp.w - 8.0 || x < 8.0 {
                x = p.0 - gap - lw;
            }
            let mut y = p.1 + gap * 0.72;
            if y + lh > disp.h - 8.0 {
                y = p.1 - gap * 0.72 - lh;
            }
            let x = x.clamp(8.0, (disp.w - lw - 8.0).max(8.0));
            let y = y.clamp(8.0, (disp.h - lh - 8.0).max(8.0));
            draw_chip(widget, cr, x, y, label, op, st.ghost);
        }
    }
}

/// Create one native transparent overlay per display. Called once on the GTK main thread.
pub fn init(app: &AppHandle) {
    let displays = crate::host::displays(app);
    let state = Arc::new(Mutex::new(State::default()));
    let (tx, rx) = channel::<Msg>();
    if let Some(m) = TX.get_or_init(|| Mutex::new(None)).lock().ok().as_mut() {
        **m = Some(tx);
    }
    let mut wins: Vec<gtk::Window> = Vec::new();
    for d in displays {
        let (x, y, w, h) = (
            d["x"].as_f64().unwrap_or(0.0),
            d["y"].as_f64().unwrap_or(0.0),
            d["w"].as_f64().unwrap_or(0.0),
            d["h"].as_f64().unwrap_or(0.0),
        );
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let win = gtk::Window::new(gtk::WindowType::Toplevel);
        win.set_title("Swooplet cursor");
        win.set_decorated(false);
        win.set_skip_taskbar_hint(true);
        win.set_skip_pager_hint(true);
        win.set_keep_above(true);
        win.set_accept_focus(false);
        win.set_focus_on_map(false);
        win.set_type_hint(gdk::WindowTypeHint::Dock);
        if let Some(scr) = gtk::prelude::GtkWindowExt::screen(&win) {
            if let Some(vis) = scr.rgba_visual() {
                win.set_visual(Some(&vis));
            }
        }
        win.set_app_paintable(true);
        win.stick();
        win.move_(x as i32, y as i32);
        win.set_default_size(w as i32, h as i32);
        win.resize(w as i32, h as i32);
        let shared = state.clone();
        let disp = Rect { x, y, w, h };
        win.connect_draw(move |wd, cr| {
            draw_window(wd, cr, &shared, disp);
            glib::Propagation::Proceed
        });
        win.realize();
        // click-through everywhere: empty input shape
        let empty = cairo::Region::create();
        win.input_shape_combine_region(Some(&empty));
        win.show_all();
        // On a multi-display desk GNOME may place a mapped utility window on
        // the active monitor first; re-apply its real display rect after it
        // has mapped so the left display overlay stays on the left display.
        win.move_(x as i32, y as i32);
        win.resize(w as i32, h as i32);
        let pos_win = win.clone();
        let (px, py, pww, phh) = (x as i32, y as i32, w as i32, h as i32);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            pos_win.move_(px, py);
            pos_win.resize(pww, phh);
        });
        let pos_win2 = win.clone();
        glib::timeout_add_local_once(Duration::from_millis(800), move || {
            pos_win2.move_(px, py);
            pos_win2.resize(pww, phh);
        });
        wins.push(win);
    }
    let shared = state.clone();
    let redraw: Rc<Vec<gtk::Window>> = Rc::new(wins);
    let mut last_tick = Instant::now();
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let now = Instant::now();
        let dt = now.saturating_duration_since(last_tick);
        last_tick = now;
        let mut dirty = false;
        let mut st = shared.lock().unwrap();
        while let Ok(msg) = rx.try_recv() {
            apply(&mut st, msg, now);
            dirty = true;
        }
        let was_active = st.active || st.seg.is_some() || st.ripple.is_some() || st.pending_ripple.is_some();
        advance(&mut st, now, dt);
        let is_active = st.active || st.seg.is_some() || st.ripple.is_some() || st.pending_ripple.is_some();
        if dirty || was_active || is_active {
            drop(st);
            for w in redraw.iter() {
                w.queue_draw();
            }
        }
        glib::ControlFlow::Continue
    });
}
