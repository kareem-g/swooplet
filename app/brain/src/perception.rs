//! Generic perception reconciliation and geometry helpers.
//!
//! Everything here is structural: decoded image frames, pixel/tile changes,
//! crop geometry and accessibility-tree signatures. No language tables or
//! content classification live in this module.

use crate::ears::unbase64;
use crate::words::Screen;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub type PerceptionResult<T> = Result<T, String>;

/// A pixel-aligned rectangle in image coordinates (origin at the top left).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Bounds {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Bounds {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    pub const fn full(width: u32, height: u32) -> Self {
        Self { x: 0, y: 0, width, height }
    }

    pub const fn right(&self) -> u32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(&self) -> u32 {
        self.y.saturating_add(self.height)
    }

    pub const fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub const fn area(&self) -> u64 {
        self.width as u64 * self.height as u64
    }

    pub fn center(&self) -> (f64, f64) {
        (self.x as f64 + self.width as f64 / 2.0, self.y as f64 + self.height as f64 / 2.0)
    }

    /// The smallest rectangle containing both inputs. Empty inputs are ignored.
    pub fn union(&self, other: &Bounds) -> Bounds {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Bounds::new(x, y, right - x, bottom - y)
    }

    pub fn intersect(&self, other: &Bounds) -> Option<Bounds> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > x && bottom > y).then(|| Bounds::new(x, y, right - x, bottom - y))
    }

    pub fn expand(&self, pad_x: u32, pad_y: u32) -> Bounds {
        if self.is_empty() {
            return *self;
        }
        Bounds::new(self.x.saturating_sub(pad_x), self.y.saturating_sub(pad_y), self.width.saturating_add(pad_x.saturating_mul(2)), self.height.saturating_add(pad_y.saturating_mul(2)))
    }

    /// Clip to the rectangle `(0, 0, width, height)`.
    pub fn clamp_to(&self, width: u32, height: u32) -> Bounds {
        let x = self.x.min(width);
        let y = self.y.min(height);
        let right = self.right().min(width);
        let bottom = self.bottom().min(height);
        Bounds::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y))
    }
}

/// A decoded RGB image frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    width: u32,
    height: u32,
    rgb: Vec<u8>,
}

impl Frame {
    pub fn from_rgb(width: u32, height: u32, rgb: Vec<u8>) -> PerceptionResult<Self> {
        if width == 0 || height == 0 {
            return Err("The image has no pixels".into());
        }
        let need = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| "The image is too large".to_string())?;
        if rgb.len() != need {
            return Err(format!("The pixel buffer does not match the image size ({} instead of {need})", rgb.len()));
        }
        Ok(Self { width, height, rgb })
    }

    /// Decode base64 JPEG or PNG bytes (an optional data URL prefix is allowed).
    pub fn decode_base64(encoded: &str) -> PerceptionResult<Self> {
        let bytes = unbase64(encoded).ok_or_else(|| "The image was not valid base64".to_string())?;
        let image = image::load_from_memory(&bytes).map_err(|e| format!("The image could not be read: {e}"))?;
        let rgb = image.to_rgb8();
        let (width, height) = rgb.dimensions();
        Self::from_rgb(width, height, rgb.into_raw())
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn rgb(&self) -> &[u8] {
        &self.rgb
    }

    pub fn bounds(&self) -> Bounds {
        Bounds::full(self.width, self.height)
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 3;
        Some([self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]])
    }

    /// Stable fingerprint of the decoded frame (dimensions + RGB bytes).
    pub fn fingerprint(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"swooplet-frame-v1\0");
        hash.update(self.width.to_le_bytes());
        hash.update(self.height.to_le_bytes());
        hash.update(&self.rgb);
        hex(&hash.finalize())
    }
}

/// Decode a base64 image and return its stable fingerprint.
pub fn fingerprint_base64(encoded: &str) -> PerceptionResult<String> {
    Ok(Frame::decode_base64(encoded)?.fingerprint())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Tuning for frame comparison.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiffOptions {
    /// Sum of absolute RGB channel differences above which a pixel counts as changed (0..=765).
    pub pixel_threshold: u32,
    pub grid_cols: u32,
    pub grid_rows: u32,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self { pixel_threshold: 36, grid_cols: 4, grid_rows: 4 }
    }
}

/// Change statistics for one grid tile.
#[derive(Clone, Debug, PartialEq)]
pub struct TileChange {
    pub col: u32,
    pub row: u32,
    pub bounds: Bounds,
    pub changed_pixels: usize,
    pub total_pixels: usize,
    pub changed_fraction: f64,
}

impl TileChange {
    pub fn is_changed(&self) -> bool {
        self.changed_pixels > 0
    }
}

/// Result of comparing two decoded frames.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameDiff {
    pub dimensions_match: bool,
    /// Dimensions of the later frame (the reference when dimensions differ).
    pub width: u32,
    pub height: u32,
    pub total_pixels: usize,
    pub changed_pixels: usize,
    pub changed_fraction: f64,
    /// Tight bounding box around changed pixels, if any.
    pub changed_region: Option<Bounds>,
    pub tiles: Vec<TileChange>,
    pub changed_tile_count: usize,
    pub grid_cols: u32,
    pub grid_rows: u32,
    /// Fixed 2x2 quadrant counts in reading order: top-left, top-right, bottom-left, bottom-right.
    pub quadrants: [TileChange; 4],
}

impl FrameDiff {
    pub fn is_identical(&self) -> bool {
        self.dimensions_match && self.changed_pixels == 0
    }

    pub fn changed_at_least(&self, fraction: f64) -> bool {
        self.changed_fraction >= fraction
    }

    pub fn changed_tiles(&self) -> impl Iterator<Item = &TileChange> {
        self.tiles.iter().filter(|t| t.is_changed())
    }
}

fn full_tiles(width: u32, height: u32, cols: u32, rows: u32) -> Vec<TileChange> {
    let mut tiles = Vec::with_capacity((cols as usize).saturating_mul(rows as usize));
    for row in 0..rows {
        for col in 0..cols {
            let x0 = (col as u64 * width as u64).div_ceil(cols as u64) as u32;
            let x1 = ((col as u64 + 1) * width as u64).div_ceil(cols as u64) as u32;
            let y0 = (row as u64 * height as u64).div_ceil(rows as u64) as u32;
            let y1 = ((row as u64 + 1) * height as u64).div_ceil(rows as u64) as u32;
            let bounds = Bounds::new(x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0));
            tiles.push(TileChange { col, row, bounds, changed_pixels: 0, total_pixels: bounds.area() as usize, changed_fraction: 0.0 });
        }
    }
    tiles
}

fn full_quadrants(width: u32, height: u32) -> [TileChange; 4] {
    let mut tiles = full_tiles(width, height, 2, 2).into_iter();
    std::array::from_fn(|_| tiles.next().unwrap_or_default())
}

impl Default for TileChange {
    fn default() -> Self {
        Self { col: 0, row: 0, bounds: Bounds::default(), changed_pixels: 0, total_pixels: 0, changed_fraction: 0.0 }
    }
}

fn finish_tiles(tiles: &mut [TileChange], changed: &[usize]) {
    for (tile, &n) in tiles.iter_mut().zip(changed) {
        tile.changed_pixels = n;
        tile.changed_fraction = if tile.total_pixels == 0 { 0.0 } else { n as f64 / tile.total_pixels as f64 };
    }
}

fn union_tiles<'a>(tiles: impl Iterator<Item = &'a TileChange>) -> Option<Bounds> {
    tiles.filter(|t| t.is_changed()).fold(None, |acc, tile| Some(match acc {
        Some(bounds) => bounds.union(&tile.bounds),
        None => tile.bounds,
    }))
}

/// Compare two decoded frames. If dimensions differ, every pixel of `after` is
/// reported changed and the changed region is the full later frame.
pub fn diff_frames(before: &Frame, after: &Frame, options: DiffOptions) -> FrameDiff {
    let cols = options.grid_cols.max(1);
    let rows = options.grid_rows.max(1);
    let threshold = options.pixel_threshold.min(765);
    let (width, height) = (after.width, after.height);
    let mut tiles = full_tiles(width, height, cols, rows);
    let mut quadrants = full_quadrants(width, height);
    let total_pixels = width as usize * height as usize;

    if before.width != after.width || before.height != after.height {
        let all: Vec<usize> = tiles.iter().map(|t| t.total_pixels).collect();
        finish_tiles(&mut tiles, &all);
        for q in &mut quadrants {
            q.changed_pixels = q.total_pixels;
            q.changed_fraction = if q.total_pixels == 0 { 0.0 } else { 1.0 };
        }
        return FrameDiff {
            dimensions_match: false,
            width,
            height,
            total_pixels,
            changed_pixels: total_pixels,
            changed_fraction: if total_pixels == 0 { 0.0 } else { 1.0 },
            changed_region: (!after.bounds().is_empty()).then(|| after.bounds()),
            changed_tile_count: tiles.len(),
            tiles,
            grid_cols: cols,
            grid_rows: rows,
            quadrants,
        };
    }

    let column_tile: Vec<usize> = (0..width).map(|x| (x as u64 * cols as u64 / width as u64) as usize).collect();
    let row_tile: Vec<usize> = (0..height).map(|y| (y as u64 * rows as u64 / height as u64) as usize).collect();
    let column_quadrant: Vec<usize> = (0..width).map(|x| (x as u64 * 2 / width as u64) as usize).collect();
    let row_quadrant: Vec<usize> = (0..height).map(|y| (y as u64 * 2 / height as u64) as usize).collect();

    let mut tile_changed = vec![0usize; tiles.len()];
    let mut quadrant_changed = [0usize; 4];
    let (mut changed_pixels, mut min_x, mut min_y, mut max_x, mut max_y) = (0usize, u32::MAX, u32::MAX, 0u32, 0u32);
    let (a, b) = (&before.rgb, &after.rgb);
    for y in 0..height {
        let row = y as usize * width as usize * 3;
        let tile_row = row_tile[y as usize] * cols as usize;
        let quadrant_row = row_quadrant[y as usize] * 2;
        for x in 0..width {
            let i = row + x as usize * 3;
            let d = a[i].abs_diff(b[i]) as u32 + a[i + 1].abs_diff(b[i + 1]) as u32 + a[i + 2].abs_diff(b[i + 2]) as u32;
            if d <= threshold {
                continue;
            }
            changed_pixels += 1;
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
            tile_changed[tile_row + column_tile[x as usize]] += 1;
            quadrant_changed[quadrant_row + column_quadrant[x as usize]] += 1;
        }
    }
    finish_tiles(&mut tiles, &tile_changed);
    finish_tiles(&mut quadrants, &quadrant_changed);
    let changed_region = (changed_pixels > 0).then(|| Bounds::new(min_x, min_y, max_x - min_x + 1, max_y - min_y + 1));
    let changed_tile_count = tiles.iter().filter(|t| t.is_changed()).count();
    FrameDiff {
        dimensions_match: true,
        width,
        height,
        total_pixels,
        changed_pixels,
        changed_fraction: if total_pixels == 0 { 0.0 } else { changed_pixels as f64 / total_pixels as f64 },
        changed_region,
        tiles,
        changed_tile_count,
        grid_cols: cols,
        grid_rows: rows,
        quadrants,
    }
}

/// Decode two base64 JPEG/PNG images and compare them.
pub fn diff_base64(before: &str, after: &str, options: DiffOptions) -> PerceptionResult<FrameDiff> {
    let a = Frame::decode_base64(before)?;
    let b = Frame::decode_base64(after)?;
    Ok(diff_frames(&a, &b, options))
}

/// Options for adaptive crop/zoom suggestions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropOptions {
    /// Minimum crop side as a fraction of the source side.
    pub min_fraction: f64,
    /// Padding around the changed region as a fraction of its size.
    pub padding: f64,
    /// Side fraction used by the centered fallback crop.
    pub center_fraction: f64,
    /// Upper bound for the suggested zoom factor.
    pub max_zoom: f64,
    /// Tiles changed by at least this fraction participate in the ROI.
    pub min_tile_fraction: f64,
}

impl Default for CropOptions {
    fn default() -> Self {
        Self { min_fraction: 0.35, padding: 0.08, center_fraction: 0.5, max_zoom: 4.0, min_tile_fraction: 0.01 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CropReason {
    ChangedTiles,
    ChangedRegion,
    CenterFallback,
}

/// A suggested crop rectangle in source pixels plus its relative zoom.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CropSuggestion {
    pub region: Bounds,
    pub zoom: f64,
    pub reason: CropReason,
    pub source_width: u32,
    pub source_height: u32,
}

/// Centered crop of `fraction` (clamped to 5%..=100%) of each dimension.
pub fn center_crop(width: u32, height: u32, fraction: f64) -> Bounds {
    if width == 0 || height == 0 {
        return Bounds::default();
    }
    let fraction = fraction.clamp(0.05, 1.0);
    let w = ((width as f64 * fraction).round() as u32).clamp(1, width);
    let h = ((height as f64 * fraction).round() as u32).clamp(1, height);
    Bounds::new((width - w) / 2, (height - h) / 2, w, h)
}

/// Magnification implied by cropping `region` out of a `source_width` x `source_height` frame.
pub fn zoom_factor(source_width: u32, source_height: u32, region: Bounds, max_zoom: f64) -> f64 {
    let full = source_width as f64 * source_height as f64;
    let part = region.clamp_to(source_width, source_height).area() as f64;
    if full <= 0.0 || part <= 0.0 {
        return 1.0;
    }
    (full / part).sqrt().clamp(1.0, max_zoom.max(1.0))
}

fn fit_region(candidate: Bounds, source_width: u32, source_height: u32, min_fraction: f64, padding: f64) -> Bounds {
    if source_width == 0 || source_height == 0 {
        return Bounds::default();
    }
    let candidate = candidate.clamp_to(source_width, source_height);
    let min_w = ((source_width as f64 * min_fraction).ceil() as u32).clamp(1, source_width);
    let min_h = ((source_height as f64 * min_fraction).ceil() as u32).clamp(1, source_height);
    let pad_x = (candidate.width as f64 * padding).ceil() as u32;
    let pad_y = (candidate.height as f64 * padding).ceil() as u32;
    let w = candidate.width.saturating_add(pad_x.saturating_mul(2)).max(min_w).min(source_width);
    let h = candidate.height.saturating_add(pad_y.saturating_mul(2)).max(min_h).min(source_height);
    let (cx, cy) = candidate.center();
    let x = (cx - w as f64 / 2.0).round().clamp(0.0, (source_width - w) as f64) as u32;
    let y = (cy - h as f64 / 2.0).round().clamp(0.0, (source_height - h) as f64) as u32;
    Bounds::new(x, y, w, h)
}

/// Suggest a crop around changed tiles, or a centered fallback when there is no usable diff.
pub fn suggest_crop(width: u32, height: u32, diff: &FrameDiff) -> CropSuggestion {
    suggest_crop_with(width, height, diff, CropOptions::default())
}

pub fn suggest_crop_with(width: u32, height: u32, diff: &FrameDiff, options: CropOptions) -> CropSuggestion {
    if width == 0 || height == 0 {
        return CropSuggestion { region: Bounds::default(), zoom: 1.0, reason: CropReason::CenterFallback, source_width: width, source_height: height };
    }
    let min_fraction = options.min_fraction.clamp(0.05, 1.0);
    let padding = options.padding.clamp(0.0, 1.0);
    let center_fraction = options.center_fraction.clamp(0.05, 1.0);
    let min_tile_fraction = options.min_tile_fraction.clamp(0.0, 1.0);
    let fallback = center_crop(width, height, center_fraction);
    let candidate = if diff.dimensions_match && diff.width == width && diff.height == height {
        let active = diff.tiles.iter().filter(|t| t.changed_pixels > 0 && t.changed_fraction >= min_tile_fraction);
        if let Some(region) = union_tiles(active) {
            Some((region, CropReason::ChangedTiles))
        } else {
            diff.changed_region.filter(|r| !r.is_empty()).map(|r| (r, CropReason::ChangedRegion))
        }
    } else {
        None
    };
    let (region, reason) = match candidate {
        Some((region, reason)) => (fit_region(region, width, height, min_fraction, padding), reason),
        None => (fallback, CropReason::CenterFallback),
    };
    let zoom = zoom_factor(width, height, region, options.max_zoom.clamp(1.0, 64.0));
    CropSuggestion { region, zoom, reason, source_width: width, source_height: height }
}

/// Structural counts of an accessibility screen, independent of language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StructuralSummary {
    pub item_count: usize,
    pub menu_count: usize,
    pub app_count: usize,
    pub role_counts: BTreeMap<String, usize>,
    pub has_sheet: bool,
    pub edited: bool,
}

impl StructuralSummary {
    pub fn from_screen(screen: &Screen) -> Self {
        let mut role_counts = BTreeMap::new();
        for item in &screen.items {
            *role_counts.entry(item.role.to_string()).or_insert(0) += 1;
        }
        Self {
            item_count: screen.items.len(),
            menu_count: screen.menus.len(),
            app_count: screen.apps.len(),
            role_counts,
            has_sheet: screen.sheet.as_ref().is_some_and(|s| !s.trim().is_empty()),
            edited: screen.edited,
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "items": self.item_count,
            "menus": self.menu_count,
            "apps": self.app_count,
            "roles": self.role_counts,
            "has_sheet": self.has_sheet,
            "edited": self.edited,
        })
    }
}

pub fn structural_summary(screen: &Screen) -> StructuralSummary {
    StructuralSummary::from_screen(screen)
}

fn hash_str(hash: &mut Sha256, s: &str) {
    hash.update((s.len() as u64).to_le_bytes());
    hash.update(s.as_bytes());
}

/// Stable structural signature for an accessibility screen. Field contents are
/// hashed as data; no natural-language matching is involved.
pub fn structural_signature(screen: &Screen) -> String {
    let mut hash = Sha256::new();
    hash.update(b"swooplet-screen-v1\0");
    hash_str(&mut hash, &screen.app);
    hash_str(&mut hash, &screen.title);
    hash.update([screen.edited as u8]);
    match &screen.sheet {
        Some(sheet) => {
            hash.update([1u8]);
            hash_str(&mut hash, sheet);
        }
        None => hash.update([0u8]),
    }
    hash.update((screen.items.len() as u64).to_le_bytes());
    for item in &screen.items {
        hash.update(item.id.to_le_bytes());
        hash_str(&mut hash, item.role);
        hash_str(&mut hash, &item.name);
        hash_str(&mut hash, &item.value);
    }
    hash.update((screen.menus.len() as u64).to_le_bytes());
    for menu in &screen.menus {
        hash_str(&mut hash, menu);
    }
    hash.update((screen.apps.len() as u64).to_le_bytes());
    for app in &screen.apps {
        hash_str(&mut hash, app);
    }
    hash.update((screen.all_apps.len() as u64).to_le_bytes());
    for app in &screen.all_apps {
        hash_str(&mut hash, app);
    }
    hex(&hash.finalize())
}

/// Difference between two accessibility screens in structural terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenConsistency {
    pub unchanged: bool,
    pub before_signature: String,
    pub after_signature: String,
    pub before: StructuralSummary,
    pub after: StructuralSummary,
    pub role_delta: BTreeMap<String, i64>,
}

pub fn screen_consistency(before: &Screen, after: &Screen) -> ScreenConsistency {
    let (before_signature, after_signature) = (structural_signature(before), structural_signature(after));
    let (before_summary, after_summary) = (structural_summary(before), structural_summary(after));
    let mut role_delta = BTreeMap::new();
    let roles: std::collections::BTreeSet<&String> = before_summary.role_counts.keys().chain(after_summary.role_counts.keys()).collect();
    for role in roles {
        let b = before_summary.role_counts.get(role).copied().unwrap_or(0) as i64;
        let a = after_summary.role_counts.get(role).copied().unwrap_or(0) as i64;
        if a != b {
            role_delta.insert(role.clone(), a - b);
        }
    }
    let unchanged = before_signature == after_signature;
    ScreenConsistency { unchanged, before_signature, after_signature, before: before_summary, after: after_summary, role_delta }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ears::base64;
    use crate::words::{Item, Screen};
    use image::{DynamicImage, ImageFormat, Rgb, RgbImage};

    fn encode_png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> String {
        let mut image = RgbImage::new(width, height);
        for y in 0..height {
            for x in 0..width {
                image.put_pixel(x, y, Rgb(pixel(x, y)));
            }
        }
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(image).write_to(&mut std::io::Cursor::new(&mut out), ImageFormat::Png).unwrap();
        base64(&out)
    }

    fn encode_jpeg(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> String {
        let mut image = RgbImage::new(width, height);
        for y in 0..height {
            for x in 0..width {
                image.put_pixel(x, y, Rgb(pixel(x, y)));
            }
        }
        let mut out = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
        enc.encode(&image, width, height, image::ExtendedColorType::Rgb8).unwrap();
        base64(&out)
    }

    #[test]
    fn identical_images_have_no_changes() {
        let source = encode_png(64, 48, |x, y| [(x * 3) as u8, (y * 4) as u8, 80]);
        let diff = diff_base64(&source, &source, DiffOptions::default()).unwrap();
        assert!(diff.dimensions_match && diff.is_identical());
        assert_eq!((diff.width, diff.height, diff.changed_pixels, diff.total_pixels), (64, 48, 0, 64 * 48));
        assert_eq!(diff.changed_fraction, 0.0);
        assert_eq!(diff.changed_region, None);
        assert_eq!(diff.changed_tile_count, 0);
        assert!(diff.quadrants.iter().all(|q| q.changed_pixels == 0));
        let frame = Frame::decode_base64(&source).unwrap();
        assert_eq!(frame.fingerprint(), fingerprint_base64(&source).unwrap());
        assert_eq!(frame.pixel(0, 0), Some([0, 0, 80]));
        assert_eq!(frame.pixel(64, 0), None);

        // Same pixels with a data URL prefix decode to the same frame/fingerprint.
        let prefixed = format!("data:image/png;base64,{source}");
        assert_eq!(Frame::decode_base64(&prefixed).unwrap(), frame);
    }

    #[test]
    fn jpeg_frames_decode_and_compare() {
        let source = encode_jpeg(48, 32, |x, y| [((x * 5) % 255) as u8, ((y * 7) % 255) as u8, 120]);
        let diff = diff_base64(&source, &source, DiffOptions::default()).unwrap();
        assert!(diff.dimensions_match && diff.changed_pixels == 0);
        assert_eq!((diff.width, diff.height), (48, 32));
    }

    #[test]
    fn partial_change_crops_to_changed_tiles() {
        let base = encode_png(160, 120, |_, _| [10, 10, 10]);
        let changed = encode_png(160, 120, |x, y| {
            if (100..140).contains(&x) && (60..90).contains(&y) {
                [240, 240, 240]
            } else {
                [10, 10, 10]
            }
        });
        let diff = diff_base64(&base, &changed, DiffOptions::default()).unwrap();
        assert!(diff.dimensions_match);
        assert_eq!(diff.changed_pixels, 40 * 30);
        assert_eq!(diff.changed_region, Some(Bounds::new(100, 60, 40, 30)));
        assert!((diff.changed_fraction - 0.0625).abs() < 1e-9);
        assert_eq!(diff.changed_tile_count, 2, "{:?}", diff.tiles);
        let tiles: Vec<_> = diff.changed_tiles().map(|t| (t.row, t.col, t.changed_pixels)).collect();
        assert_eq!(tiles, vec![(2, 2, 600), (2, 3, 600)]);
        assert_eq!(diff.quadrants[3].changed_pixels, 1200);
        assert_eq!((diff.quadrants[3].row, diff.quadrants[3].col), (1, 1));
        assert_eq!(diff.quadrants[0].changed_pixels, 0);

        let crop = suggest_crop(160, 120, &diff);
        assert_eq!(crop.reason, CropReason::ChangedTiles);
        assert!(crop.zoom > 1.0 && crop.zoom <= 4.0);
        assert!(crop.region.width < 160 && crop.region.height < 120);
        assert!(crop.region.x <= 100 && crop.region.y <= 60);
        assert!(crop.region.right() >= 140 && crop.region.bottom() >= 90);
        assert!(diff.changed_region.unwrap().intersect(&crop.region).is_some());

        let frame_a = Frame::decode_base64(&base).unwrap();
        let frame_b = Frame::decode_base64(&changed).unwrap();
        let fingerprint_a = frame_a.fingerprint();
        assert_ne!(fingerprint_a, frame_b.fingerprint());
        let again = Frame::decode_base64(&base).unwrap();
        assert_eq!(fingerprint_a, again.fingerprint());
    }

    #[test]
    fn differing_dimensions_report_full_change() {
        let small = encode_png(20, 10, |_, _| [0, 0, 0]);
        let large = encode_png(30, 15, |_, _| [0, 0, 0]);
        let diff = diff_base64(&small, &large, DiffOptions::default()).unwrap();
        assert!(!diff.dimensions_match && !diff.is_identical());
        assert_eq!((diff.width, diff.height), (30, 15));
        assert_eq!(diff.changed_pixels, 30 * 15);
        assert_eq!(diff.changed_fraction, 1.0);
        assert_eq!(diff.changed_region, Some(Bounds::full(30, 15)));
        assert_eq!(diff.changed_tile_count, 16);
        assert!(diff.tiles.iter().all(|t| t.changed_fraction == 1.0));
        assert!(diff.quadrants.iter().all(|q| q.changed_fraction == 1.0));
        let crop = suggest_crop(30, 15, &diff);
        assert_eq!(crop.reason, CropReason::CenterFallback);
        assert_eq!(crop.region, center_crop(30, 15, 0.5));
        assert!(crop.zoom > 1.0);
    }

    #[test]
    fn invalid_inputs_are_rejected() {
        assert!(Frame::decode_base64("not base64 !!!").unwrap_err().contains("base64"));
        assert!(Frame::decode_base64(&base64(b"not an image")).unwrap_err().contains("could not be read"));
        assert!(diff_base64("bad!!!", "bad!!!", DiffOptions::default()).is_err());
        assert!(Frame::from_rgb(0, 10, Vec::new()).is_err());
        assert!(Frame::from_rgb(2, 2, vec![0; 3]).is_err());
    }

    #[test]
    fn geometry_helpers_are_pure_and_clipped() {
        let a = Bounds::new(10, 20, 30, 40);
        let b = Bounds::new(25, 5, 20, 25);
        assert_eq!((a.right(), a.bottom(), a.area()), (40, 60, 1200));
        assert_eq!(a.union(&b), Bounds::new(10, 5, 35, 55));
        assert_eq!(a.intersect(&b), Some(Bounds::new(25, 20, 15, 10)));
        assert_eq!(a.intersect(&Bounds::new(100, 100, 5, 5)), None);
        assert_eq!(Bounds::new(2, 2, 4, 4).expand(3, 2), Bounds::new(0, 0, 10, 8));
        assert_eq!(Bounds::new(90, 90, 30, 30).clamp_to(100, 100), Bounds::new(90, 90, 10, 10));
        assert_eq!(center_crop(100, 80, 0.5), Bounds::new(25, 20, 50, 40));
        assert_eq!(zoom_factor(100, 100, Bounds::new(25, 25, 50, 50), 10.0), 2.0);
        assert_eq!(zoom_factor(100, 100, Bounds::full(100, 100), 10.0), 1.0);
        assert_eq!(zoom_factor(100, 100, Bounds::new(0, 0, 1, 1), 4.0), 4.0);
        assert_eq!(zoom_factor(0, 0, Bounds::default(), 4.0), 1.0);
    }

    #[test]
    fn crop_suggestion_falls_back_to_center_when_unchanged() {
        let image = encode_png(80, 60, |_, _| [5, 5, 5]);
        let diff = diff_base64(&image, &image, DiffOptions::default()).unwrap();
        let crop = suggest_crop(80, 60, &diff);
        assert_eq!(crop.reason, CropReason::CenterFallback);
        assert_eq!(crop.region, Bounds::new(20, 15, 40, 30));
        assert_eq!(crop.zoom, 2.0);
        let custom = suggest_crop_with(80, 60, &diff, CropOptions { center_fraction: 0.25, ..CropOptions::default() });
        assert_eq!(custom.region, Bounds::new(30, 22, 20, 15));
        assert_eq!(suggest_crop(0, 60, &diff).region, Bounds::default());
    }

    #[test]
    fn screen_structural_summary_and_signature_need_no_word_matching() {
        let screen = Screen {
            app: "Window".into(),
            title: "Document".into(),
            edited: true,
            items: vec![
                Item { id: 1, role: "button", name: "First".into(), value: String::new() },
                Item { id: 2, role: "field", name: "Second".into(), value: "value".into() },
                Item { id: 3, role: "button", name: "Third".into(), value: String::new() },
            ],
            menus: vec!["Menu".into()],
            apps: vec!["Window".into()],
            sheet: Some("sheet data".into()),
            ..Default::default()
        };
        let summary = structural_summary(&screen);
        assert_eq!(summary.item_count, 3);
        assert_eq!(summary.menu_count, 1);
        assert_eq!(summary.app_count, 1);
        assert_eq!(summary.role_counts.get("button"), Some(&2));
        assert_eq!(summary.role_counts.get("field"), Some(&1));
        assert!(summary.has_sheet && summary.edited);
        assert!(summary.to_json()["roles"]["button"] == 2);
        let signature = structural_signature(&screen);
        assert_eq!(signature.len(), 64);
        assert_eq!(signature, structural_signature(&screen.clone()));
        assert!(screen_consistency(&screen, &screen).unchanged);

        let mut changed = screen.clone();
        changed.items[0].name = "Renamed".into();
        let consistency = screen_consistency(&screen, &changed);
        assert!(!consistency.unchanged);
        assert_ne!(consistency.before_signature, consistency.after_signature);
        assert!(consistency.role_delta.is_empty());

        let mut removed = changed;
        removed.items.pop();
        let consistency = screen_consistency(&screen, &removed);
        assert!(!consistency.unchanged);
        assert_eq!(consistency.role_delta.get("button"), Some(&-1));
        assert_eq!(consistency.after.item_count, 2);
    }
}
