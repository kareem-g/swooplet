// SPDX-FileCopyrightText: Copyright (c) 2026 NVIDIA CORPORATION & AFFILIATES. All rights reserved.
// SPDX-License-Identifier: Apache-2.0
// Adapted ideas from NVIDIA NOCA (https://github.com/NVIDIA/NOCA) for Swooplet.
//! State-bound screen viewing, cheap click preflight, zoom mapping and active
//! change watching.
//!
//! The visual-state, preflight and zoom ideas are adapted from NVIDIA NOCA
//! (Apache-2.0, https://github.com/NVIDIA/NOCA), especially its macOS visual
//! adapter, visual preflight, coordinate transforms and zoom tool. This is an
//! original Rust implementation for Swooplet's small local model; see
//! docs/NOTICES.md. No NOCA code is included.

use crate::ears::base64;
use crate::perception::{diff_frames, Bounds, DiffOptions, Frame};
use crate::words::Screen;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

/// A comparison difference smaller than this is noise from encoding/timing,
/// not a relevant screen change.
pub const RELEVANT_CHANGE_FRACTION: f64 = 0.002;
/// At least this many changed pixels (below the fraction) are needed too.
pub const RELEVANT_CHANGE_PIXELS: usize = 32;
/// Poll interval while actively waiting for a screen change. Keeps captures
/// to a few small pictures per second and stops as soon as something changes.
pub const WATCH_EVERY: Duration = Duration::from_millis(120);
/// Largest side of the cheap picture used for watching.
pub const WATCH_SHOT_MAX: u32 = 320;
/// Square probe picture size used before a visual click.
pub const PROBE_PIXELS: u32 = 48;
/// Half-side in logical points of the probed target area around a click.
pub const PROBE_RADIUS: f64 = 12.0;
/// Maximum allowed square side for a zoom output (same limit as NOCA).
pub const ZOOM_MAX_SIDE: u32 = 2048;

/// The front window identity and geometry at the moment of a look, in logical
/// desktop points (top-left origin), matching the coordinates used for input.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowFrame {
    pub app: String,
    pub title: String,
    /// `[x, y, width, height]` in logical points.
    pub bounds: [f64; 4],
    /// Backing pixels per logical point for the display.
    pub scale: f64,
}

impl WindowFrame {
    pub fn from_screen(screen: &Screen) -> Self {
        WindowFrame {
            app: screen.app.clone(),
            title: screen.title.clone(),
            bounds: [0.0, 0.0, screen.size.0, screen.size.1],
            scale: screen.scale,
        }
    }

    /// Same front window (app and title), even when it moved.
    pub fn same_window(&self, other: &WindowFrame) -> bool {
        self.app == other.app && self.title == other.title
    }

    /// Same window, same geometry within a point of tolerance, same scale.
    pub fn same_geometry(&self, other: &WindowFrame) -> bool {
        if !self.same_window(other) {
            return false;
        }
        let close = |a: f64, b: f64| a.is_finite() && b.is_finite() && (a - b).abs() <= 1.0;
        (0..4).all(|i| close(self.bounds[i], other.bounds[i]))
            && (self.scale - other.scale).abs() <= 0.01
    }
}

/// One look at the screen: window state, geometry, content fingerprint and
/// the ungridded original picture. A click chosen from this look carries it.
#[derive(Clone, Debug)]
pub struct LookState {
    pub window: WindowFrame,
    /// Logical display points shown by the original picture.
    pub region: [f64; 4],
    pub image_width: u32,
    pub image_height: u32,
    pub fingerprint: String,
    /// Decoded original pixels when available (needed for zoom/probe).
    pub frame: Option<Frame>,
}

impl LookState {
    pub fn from_picture(window: WindowFrame, region: [f64; 4], picture: &str) -> Self {
        match Frame::decode_base64(picture) {
            Ok(frame) => Self {
                window,
                region,
                image_width: frame.width(),
                image_height: frame.height(),
                fingerprint: frame.fingerprint(),
                frame: Some(frame),
            },
            Err(_) => Self {
                window,
                region,
                image_width: 0,
                image_height: 0,
                fingerprint: raw_fingerprint(picture),
                frame: None,
            },
        }
    }

    pub fn from_frame(window: WindowFrame, region: [f64; 4], frame: Frame) -> Self {
        Self {
            window,
            region,
            image_width: frame.width(),
            image_height: frame.height(),
            fingerprint: frame.fingerprint(),
            frame: Some(frame),
        }
    }

    /// Map a normalized (0..=1) point of the looked-at picture to display
    /// logical points. Exact for any display scale because both sides are
    /// expressed in the region's logical points and picture pixels.
    pub fn point_to_display(&self, u: f64, v: f64) -> (f64, f64) {
        let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.5 };
        let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 };
        (self.region[0] + u * self.region[2], self.region[1] + v * self.region[3])
    }

    /// Zoom into the ORIGINAL looked-at picture. Coordinates are original
    /// picture pixels; the returned mapping converts crop pixels back to
    /// original pixels and exact display logical points (also on scaled
    /// displays). No fresh capture and no desktop change is made.
    pub fn zoom(&self, bounds: Bounds, output_width: u32) -> Result<Zoom, String> {
        let frame = self.frame.as_ref().ok_or_else(|| "The original picture is not available for a closer look".to_string())?;
        if bounds.is_empty() || bounds.width == 0 || bounds.height == 0 {
            return Err("The closer look has no size".into());
        }
        if bounds.x.saturating_add(bounds.width) > frame.width() || bounds.y.saturating_add(bounds.height) > frame.height() {
            return Err(format!(
                "The closer look is outside the original {}x{} picture",
                frame.width(), frame.height()
            ));
        }
        let out_w = output_width.clamp(1, ZOOM_MAX_SIDE);
        let out_h = ((bounds.height as u64 * out_w as u64 + bounds.width as u64 / 2) / bounds.width as u64).max(1);
        if out_h > ZOOM_MAX_SIDE as u64 {
            return Err(format!("The closer look would be taller than {ZOOM_MAX_SIDE} pixels; ask for a smaller part"));
        }
        let out_h = out_h as u32;
        let crop = crop_frame(frame, bounds)?;
        let resized = image::imageops::resize(&crop, out_w, out_h, image::imageops::FilterType::Triangle);
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 88);
        encoder
            .encode(resized.as_raw(), out_w, out_h, image::ExtendedColorType::Rgb8)
            .map_err(|e| format!("The closer look could not be encoded: {e}"))?;
        Ok(Zoom {
            source_fingerprint: self.fingerprint.clone(),
            origin: (bounds.x, bounds.y),
            source: (bounds.width, bounds.height),
            output: (out_w, out_h),
            picture: base64(&jpeg),
            region: self.region,
            image: (frame.width(), frame.height()),
        })
    }
}

fn raw_fingerprint(picture: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"swooplet-raw-picture-v1\0");
    hash.update(picture.as_bytes());
    let digest = hash.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn crop_frame(frame: &Frame, bounds: Bounds) -> Result<image::RgbImage, String> {
    let (w, h) = (frame.width(), frame.height());
    if w == 0 || h == 0 || bounds.x.saturating_add(bounds.width) > w || bounds.y.saturating_add(bounds.height) > h {
        return Err("The closer look is outside the picture".into());
    }
    let mut rgb = Vec::with_capacity((bounds.width as usize) * (bounds.height as usize) * 3);
    for y in bounds.y..bounds.y + bounds.height {
        for x in bounds.x..bounds.x + bounds.width {
            let px = frame.pixel(x, y).ok_or_else(|| "The closer look is outside the picture".to_string())?;
            rgb.extend_from_slice(&px);
        }
    }
    image::RgbImage::from_raw(bounds.width, bounds.height, rgb).ok_or_else(|| "The closer look could not be cut out".to_string())
}

/// A zoomed view of the original picture with exact mappings back.
#[derive(Clone, Debug)]
pub struct Zoom {
    pub source_fingerprint: String,
    /// Top-left pixel in the original picture.
    pub origin: (u32, u32),
    /// Width/height taken from the original picture, in original pixels.
    pub source: (u32, u32),
    /// Width/height of the zoomed picture the model sees.
    pub output: (u32, u32),
    /// Base64 JPEG of the zoomed crop (ungridded original detail).
    pub picture: String,
    /// Logical display region shown by the original picture.
    pub region: [f64; 4],
    /// Original picture dimensions.
    pub image: (u32, u32),
}

impl Zoom {
    /// Crop pixel (in the zoomed output) -> original picture pixel.
    pub fn original_from_crop(&self, cx: f64, cy: f64) -> (f64, f64) {
        let sx = self.source.0 as f64 / self.output.0 as f64;
        let sy = self.source.1 as f64 / self.output.1 as f64;
        (self.origin.0 as f64 + cx * sx, self.origin.1 as f64 + cy * sy)
    }

    /// Original picture pixel -> display logical points (exact for scaled displays).
    pub fn display_from_original(&self, ox: f64, oy: f64) -> (f64, f64) {
        let bx = self.region[2] / self.image.0 as f64;
        let by = self.region[3] / self.image.1 as f64;
        (self.region[0] + ox * bx, self.region[1] + oy * by)
    }

    pub fn display_from_crop(&self, cx: f64, cy: f64) -> (f64, f64) {
        let (ox, oy) = self.original_from_crop(cx, cy);
        self.display_from_original(ox, oy)
    }

    /// Normalized (0..=1) point in the zoomed picture -> display logical points.
    pub fn display_from_normalized(&self, u: f64, v: f64) -> (f64, f64) {
        let u = if u.is_finite() { u.clamp(0.0, 1.0) } else { 0.5 };
        let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.5 };
        let (x, y) = self.display_from_crop(u * self.output.0 as f64, v * self.output.1 as f64);
        let (x0, y0, x1, y1) = (self.region[0], self.region[1], self.region[0] + self.region[2], self.region[1] + self.region[3]);
        (x.clamp(x0, x1), y.clamp(y0, y1))
    }
}

/// Why a looked-at click is no longer safe to make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleReason {
    Window,
    Geometry,
    Covered,
    AreaChanged,
}

impl StaleReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StaleReason::Window => "window_changed",
            StaleReason::Geometry => "geometry_changed",
            StaleReason::Covered => "target_covered",
            StaleReason::AreaChanged => "target_area_changed",
        }
    }
}

/// The cheap preflight check before a visual click. Anything that differs
/// from the look state refuses the click so the caller can look and choose
/// again instead of clicking in the wrong place.
pub fn preflight(
    looked: &LookState,
    now_window: Option<&WindowFrame>,
    covered: bool,
    area_unchanged: Option<bool>,
) -> Result<(), StaleReason> {
    let Some(now) = now_window else {
        return Err(StaleReason::Window);
    };
    if !looked.window.same_window(now) {
        return Err(StaleReason::Window);
    }
    if !looked.window.same_geometry(now) {
        return Err(StaleReason::Geometry);
    }
    if covered {
        return Err(StaleReason::Covered);
    }
    if area_unchanged == Some(false) {
        return Err(StaleReason::AreaChanged);
    }
    Ok(())
}

/// Square display-point rectangle around a click target used for the probe.
pub fn target_probe_rect(x: f64, y: f64) -> [f64; 4] {
    [x - PROBE_RADIUS, y - PROBE_RADIUS, PROBE_RADIUS * 2.0, PROBE_RADIUS * 2.0]
}

/// Compare a small fresh probe picture of `target` (display logical points)
/// against the same area of the looked-at original picture. Returns
/// `Some(true)` when the target area changed, `Some(false)` when it still
/// matches, and `None` when the original/decode is unavailable.
pub fn target_area_changed(looked: &LookState, target: [f64; 4], probe_picture: &str) -> Option<bool> {
    let frame = looked.frame.as_ref()?;
    if looked.image_width == 0 || looked.image_height == 0 || looked.region[2] <= 0.0 || looked.region[3] <= 0.0 {
        return None;
    }
    let probe = Frame::decode_base64(probe_picture).ok()?;
    let (rx, ry, rw, rh) = (looked.region[0], looked.region[1], looked.region[2], looked.region[3]);
    let ix0 = target[0].max(rx);
    let iy0 = target[1].max(ry);
    let ix1 = (target[0] + target[2]).min(rx + rw);
    let iy1 = (target[1] + target[3]).min(ry + rh);
    if ix1 <= ix0 || iy1 <= iy0 {
        return Some(true);
    }
    let bx = |x: f64| ((x - rx) / rw * looked.image_width as f64).clamp(0.0, looked.image_width as f64);
    let by = |y: f64| ((y - ry) / rh * looked.image_height as f64).clamp(0.0, looked.image_height as f64);
    let x0 = bx(ix0).floor() as u32;
    let y0 = by(iy0).floor() as u32;
    let x1 = (bx(ix1).ceil() as u32).min(looked.image_width);
    let y1 = (by(iy1).ceil() as u32).min(looked.image_height);
    if x1 <= x0 || y1 <= y0 {
        return Some(true);
    }
    let before = patch_averages(frame, Bounds::new(x0, y0, x1 - x0, y1 - y0), 8);
    let after = patch_averages(&probe, probe.bounds(), 8);
    let mean = before
        .iter()
        .zip(after.iter())
        .map(|(a, b)| ((a[0] - b[0]).abs() + (a[1] - b[1]).abs() + (a[2] - b[2]).abs()) / 3.0)
        .sum::<f32>()
        / before.len().max(1) as f32;
    Some(mean > 18.0)
}

fn patch_averages(frame: &Frame, bounds: Bounds, cells: u32) -> Vec<[f32; 3]> {
    let cells = cells.max(1);
    let mut out = Vec::with_capacity((cells * cells) as usize);
    for gy in 0..cells {
        for gx in 0..cells {
            let x0 = bounds.x + bounds.width * gx / cells;
            let x1 = bounds.x + bounds.width * (gx + 1) / cells;
            let y0 = bounds.y + bounds.height * gy / cells;
            let y1 = bounds.y + bounds.height * (gy + 1) / cells;
            let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
            for y in y0..y1.max(y0 + 1) {
                for x in x0..x1.max(x0 + 1) {
                    if let Some(px) = frame.pixel(x.min(frame.width().saturating_sub(1)), y.min(frame.height().saturating_sub(1))) {
                        r += px[0] as u64;
                        g += px[1] as u64;
                        b += px[2] as u64;
                        n += 1;
                    }
                }
            }
            let n = n.max(1) as f32;
            out.push([r as f32 / n, g as f32 / n, b as f32 / n]);
        }
    }
    out
}

/// One change-detection result from a cheap small picture.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangeTick {
    pub changed: bool,
    pub fraction: f64,
    pub region: Option<Bounds>,
    pub fingerprint: String,
}

/// Small-picture change detector built on the harness's existing perception
/// tiles/diff. It never calls the model and only holds one small frame.
#[derive(Clone, Debug, Default)]
pub struct ChangeWatch {
    last: Option<Frame>,
}

impl ChangeWatch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.last = None;
    }

    pub fn has_baseline(&self) -> bool {
        self.last.is_some()
    }

    /// Feed one small picture. The first feed establishes the baseline and
    /// reports `changed = false`; later feeds report a relevant change when
    /// enough pixels (fraction and count) changed.
    pub fn feed(&mut self, picture: &str, options: DiffOptions) -> Result<ChangeTick, String> {
        let frame = Frame::decode_base64(picture)?;
        let fingerprint = frame.fingerprint();
        let tick = if let Some(previous) = self.last.as_ref() {
            let diff = diff_frames(previous, &frame, options);
            let changed = if !diff.dimensions_match {
                true
            } else {
                diff.changed_pixels >= RELEVANT_CHANGE_PIXELS && diff.changed_fraction >= RELEVANT_CHANGE_FRACTION
            };
            ChangeTick {
                changed,
                fraction: diff.changed_fraction,
                region: changed.then_some(diff.changed_region).flatten(),
                fingerprint,
            }
        } else {
            ChangeTick { changed: false, fraction: 0.0, region: None, fingerprint }
        };
        self.last = Some(frame);
        Ok(tick)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WaitOutcome {
    pub changed: bool,
    pub polls: u32,
    pub last: Option<ChangeTick>,
}

/// Wait with cheap small pictures until a relevant change is seen or `limit`
/// passes. `sample` returns one small picture; `alive` is checked before
/// sleeping and before sampling; `sleep` waits one interval (tests inject a
/// fast one). No model call is ever made here.
pub fn wait_for_change<S, A, P>(
    watch: &mut ChangeWatch,
    options: DiffOptions,
    limit: Duration,
    every: Duration,
    mut sample: S,
    mut alive: A,
    mut sleep: P,
) -> Result<WaitOutcome, String>
where
    S: FnMut() -> Result<String, String>,
    A: FnMut() -> bool,
    P: FnMut(Duration),
{
    let started = Instant::now();
    let baseline = sample()?;
    let first = watch.feed(&baseline, options)?;
    let mut outcome = WaitOutcome { changed: false, polls: 1, last: Some(first) };
    while started.elapsed() < limit {
        if !alive() {
            break;
        }
        sleep(every);
        if !alive() || started.elapsed() >= limit {
            break;
        }
        let picture = sample()?;
        outcome.polls = outcome.polls.saturating_add(1);
        let tick = watch.feed(&picture, options)?;
        let changed = tick.changed;
        outcome.last = Some(tick);
        if changed {
            outcome.changed = true;
            return Ok(outcome);
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32, height: u32, color: [u8; 3]) -> Frame {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..width * height {
            rgb.extend_from_slice(&color);
        }
        Frame::from_rgb(width, height, rgb).unwrap()
    }

    fn frame_with_rect(width: u32, height: u32, base: [u8; 3], rect: (u32, u32, u32, u32), color: [u8; 3]) -> Frame {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let c = if (rect.0..rect.2).contains(&x) && (rect.1..rect.3).contains(&y) { color } else { base };
                rgb.extend_from_slice(&c);
            }
        }
        Frame::from_rgb(width, height, rgb).unwrap()
    }

    fn png(frame: &Frame) -> String {
        let img = image::RgbImage::from_raw(frame.width(), frame.height(), frame.rgb().to_vec()).unwrap();
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
        base64(&out)
    }

    fn screen() -> Screen {
        Screen {
            app: "Notes".into(),
            title: "Draft".into(),
            size: (1000.0, 800.0),
            scale: 2.0,
            ..Default::default()
        }
    }

    fn window() -> WindowFrame {
        WindowFrame { app: "Notes".into(), title: "Draft".into(), bounds: [100.0, 80.0, 800.0, 600.0], scale: 2.0 }
    }

    #[test]
    fn moved_window_changed_window_and_covered_target_are_refused() {
        let state = LookState::from_frame(window(), [0.0, 0.0, 1000.0, 800.0], frame(200, 160, [20, 20, 20]));
        assert_eq!(preflight(&state, Some(&window()), false, Some(true)), Ok(()));
        // moved: same window app/title, different bounds
        let moved = WindowFrame { bounds: [140.0, 80.0, 800.0, 600.0], ..window() };
        assert_eq!(preflight(&state, Some(&moved), false, Some(true)), Err(StaleReason::Geometry));
        // resized
        let resized = WindowFrame { bounds: [100.0, 80.0, 900.0, 600.0], ..window() };
        assert_eq!(preflight(&state, Some(&resized), false, Some(true)), Err(StaleReason::Geometry));
        // another window in front
        let other = WindowFrame { app: "Mail".into(), title: "Inbox".into(), ..window() };
        assert_eq!(preflight(&state, Some(&other), false, Some(true)), Err(StaleReason::Window));
        // missing window state
        assert_eq!(preflight(&state, None, false, Some(true)), Err(StaleReason::Window));
        // a target covered by something is refused
        assert_eq!(preflight(&state, Some(&window()), true, Some(true)), Err(StaleReason::Covered));
        // the target area changed since the look
        assert_eq!(preflight(&state, Some(&window()), false, Some(false)), Err(StaleReason::AreaChanged));
        // unknown target probe does not block when the rest is fresh
        assert_eq!(preflight(&state, Some(&window()), false, None), Ok(()));
        // tolerance of one point absorbs rounding jitter
        let jitter = WindowFrame { bounds: [100.5, 79.5, 800.0, 600.0], ..window() };
        assert_eq!(preflight(&state, Some(&jitter), false, Some(true)), Ok(()));
        assert_eq!(WindowFrame::from_screen(&screen()), WindowFrame { app: "Notes".into(), title: "Draft".into(), bounds: [0.0, 0.0, 1000.0, 800.0], scale: 2.0 });
    }

    #[test]
    fn zoom_maps_crop_pixels_back_exactly_on_a_scaled_display() {
        // 1000x800 logical points captured at scale 2 => 2000x1600 original pixels.
        let original = frame_with_rect(2000, 1600, [20, 20, 20], (800, 600, 1000, 700), [220, 220, 220]);
        let state = LookState::from_frame(window(), [0.0, 0.0, 1000.0, 800.0], original);
        let crop = Bounds::new(800, 600, 200, 100);
        let zoom = state.zoom(crop, 400).expect("zoom original picture");
        assert_eq!(zoom.output, (400, 200));
        assert_eq!(zoom.origin, (800, 600));
        assert_eq!(zoom.source, (200, 100));
        // Corners and center of the zoomed picture map to exact logical points.
        assert_eq!(zoom.display_from_crop(0.0, 0.0), (400.0, 300.0));
        assert_eq!(zoom.display_from_crop(400.0, 200.0), (500.0, 350.0));
        let (cx, cy) = zoom.display_from_normalized(0.5, 0.5);
        assert!((cx - 450.0).abs() < 1e-9 && (cy - 325.0).abs() < 1e-9, "{cx},{cy}");
        // A fractional scale (1.5) still maps through logical points exactly.
        let frac = LookState::from_frame(window(), [100.0, 50.0, 900.0, 720.0], frame(1350, 1080, [10, 10, 10]));
        let z2 = frac.zoom(Bounds::new(600, 480, 150, 90), 300).expect("fractional scale zoom");
        // original pixel (675, 525) -> region x = 100 + 675 * 900/1350 = 550, y = 50 + 525*720/1080 = 400
        let (x, y) = z2.display_from_normalized(0.5, 0.5);
        assert!((x - 550.0).abs() < 1e-9 && (y - 400.0).abs() < 1e-9, "{x},{y}");
        // Returned picture decodes at the output size.
        assert_eq!(Frame::decode_base64(&zoom.picture).unwrap().width(), 400);
        assert_eq!(Frame::decode_base64(&zoom.picture).unwrap().height(), 200);
        // Out-of-bounds or empty crops fail cleanly.
        assert!(state.zoom(Bounds::new(1900, 1500, 200, 100), 300).is_err());
        assert!(state.zoom(Bounds::new(0, 0, 0, 10), 300).is_err());
    }

    #[test]
    fn a_changed_target_area_is_detected_by_the_cheap_probe() {
        let baseline = frame_with_rect(200, 160, [30, 30, 30], (80, 60, 100, 80), [90, 90, 90]);
        let state = LookState::from_frame(window(), [0.0, 0.0, 1000.0, 800.0], baseline);
        let target = target_probe_rect(450.0, 350.0);
        // same pixels: unchanged
        let same = frame(48, 48, [90, 90, 90]);
        assert_eq!(target_area_changed(&state, target, &png(&same)), Some(false));
        // a window pops over the target: changed
        let changed = frame(48, 48, [240, 240, 240]);
        assert_eq!(target_area_changed(&state, target, &png(&changed)), Some(true));
        // an invalid probe picture is unknown, not a false change
        assert_eq!(target_area_changed(&state, target, "not a picture"), None);
        // a look without decoded pixels has no probe baseline
        let no_frame = LookState::from_picture(window(), [0.0, 0.0, 1000.0, 800.0], "cGlj");
        assert_eq!(target_area_changed(&no_frame, target, &png(&same)), None);
    }

    #[test]
    fn waiting_for_change_ends_when_the_screen_changes_or_time_runs_out() {
        let base = frame(160, 120, [10, 10, 10]);
        let changed = frame_with_rect(160, 120, [10, 10, 10], (40, 30, 120, 90), [240, 240, 240]);
        let base_pic = png(&base);
        let changed_pic = png(&changed);

        let mut watch = ChangeWatch::new();
        let mut polls = 0;
        let mut sample = || {
            polls += 1;
            Ok(if polls < 3 { base_pic.clone() } else { changed_pic.clone() })
        };
        let outcome = wait_for_change(
            &mut watch,
            DiffOptions::default(),
            Duration::from_millis(500),
            Duration::from_millis(5),
            &mut sample,
            || true,
            |d| std::thread::sleep(d),
        )
        .unwrap();
        assert!(outcome.changed, "a relevant change ends the wait");
        assert_eq!(outcome.polls, 3, "it ends as soon as the change is seen, without extra polls");
        assert!(outcome.last.unwrap().fraction > RELEVANT_CHANGE_FRACTION);

        // A screen that never changes ends when the bounded time is over.
        let mut watch = ChangeWatch::new();
        let started = Instant::now();
        let outcome = wait_for_change(
            &mut watch,
            DiffOptions::default(),
            Duration::from_millis(35),
            Duration::from_millis(5),
            || Ok(base_pic.clone()),
            || true,
            |d| std::thread::sleep(d),
        )
        .unwrap();
        assert!(!outcome.changed);
        assert!(outcome.polls >= 2 && outcome.polls <= 12, "bounded polls: {}", outcome.polls);
        assert!(started.elapsed() < Duration::from_millis(400));

        // Stops promptly when the person stops the task.
        let mut watch = ChangeWatch::new();
        let outcome = wait_for_change(
            &mut watch,
            DiffOptions::default(),
            Duration::from_secs(5),
            Duration::from_millis(5),
            || Ok(base_pic.clone()),
            || false,
            |d| std::thread::sleep(d),
        )
        .unwrap();
        assert!(!outcome.changed);
        assert_eq!(outcome.polls, 1, "stopped before polling again");

        // Single-pixel noise is not a relevant change.
        let mut watch = ChangeWatch::new();
        watch.feed(&base_pic, DiffOptions::default()).unwrap();
        let noisy = frame_with_rect(160, 120, [10, 10, 10], (0, 0, 1, 1), [255, 255, 255]);
        let tick = watch.feed(&png(&noisy), DiffOptions::default()).unwrap();
        assert!(!tick.changed, "one pixel is not relevant");
        let tick = watch.feed(&changed_pic, DiffOptions::default()).unwrap();
        assert!(tick.changed && tick.region.is_some());
    }
}
