//! Model-only screenshot annotation: a coordinate grid is drawn on a copy of
//! a screenshot before it is sent to the vision action model. It is never
//! displayed on the user's screen. Coordinates are thousandths of the picture
//! width/height, matching the native `click xxx yyy` action format, so the
//! model can read a grid line and return that coordinate directly.
use crate::ears::{base64, unbase64};

const BLUE: [u8; 3] = [80, 170, 255];
const RED: [u8; 3] = [255, 80, 80];

fn blend(rgb: &mut [u8], i: usize, c: [u8; 3], k: f32) {
    for ch in 0..3 {
        let old = rgb[i + ch] as f32;
        rgb[i + ch] = (old * (1.0 - k) + c[ch] as f32 * k).round().clamp(0.0, 255.0) as u8;
    }
}

const DIGITS: [[&str; 5]; 10] = [
    ["111", "101", "101", "101", "111"],
    ["010", "110", "010", "010", "111"],
    ["111", "001", "111", "100", "111"],
    ["111", "001", "111", "001", "111"],
    ["101", "101", "111", "001", "001"],
    ["111", "100", "111", "001", "111"],
    ["111", "100", "111", "101", "111"],
    ["111", "001", "010", "010", "010"],
    ["111", "101", "111", "101", "111"],
    ["111", "101", "111", "001", "111"],
];

fn draw_text(rgb: &mut [u8], w: usize, h: usize, x: usize, y: usize, text: &str, color: [u8; 3]) {
    let scale = 2usize;
    let tw = text.chars().count() * 4 * scale + 2;
    let th = 5 * scale + 2;
    let x = x.min(w.saturating_sub(tw));
    let y = y.min(h.saturating_sub(th));
    for yy in y..(y + th).min(h) {
        for xx in x..(x + tw).min(w) {
            blend(rgb, (yy * w + xx) * 3, [8, 10, 16], 0.78);
        }
    }
    for (n, ch) in text.chars().enumerate() {
        let d = ch.to_digit(10).unwrap_or(0) as usize;
        for (row, bits) in DIGITS[d].iter().enumerate() {
            for (col, bit) in bits.bytes().enumerate() {
                if bit != b'1' {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let xx = x + 2 + (n * 4 + col) * scale + sx;
                        let yy = y + 2 + row * scale + sy;
                        if xx < w && yy < h {
                            let i = (yy * w + xx) * 3;
                            rgb[i..i + 3].copy_from_slice(&color);
                        }
                    }
                }
            }
        }
    }
}

/// Draw the normalized 0..1000 grid (labels every 100) onto an RGB buffer.
pub fn draw_grid(rgb: &mut [u8], w: usize, h: usize) {
    if w < 40 || h < 40 || rgb.len() < w * h * 3 {
        return;
    }
    for n in 1..10usize {
        let x = ((n * w) / 10).min(w - 1);
        for y in 0..h {
            for dx in 0..2usize {
                if x + dx < w {
                    blend(rgb, (y * w + x + dx) * 3, BLUE, 0.62);
                }
            }
        }
        let label = (n * 100).to_string();
        let lx = (x + 2).min(w.saturating_sub(label.len() * 8 + 2));
        let ly = 2 + ((n % 3) * 15);
        draw_text(rgb, w, h, lx, ly, &label, [170, 220, 255]);
    }
    for n in 1..10usize {
        let y = ((n * h) / 10).min(h - 1);
        for x in 0..w {
            for dy in 0..2usize {
                if y + dy < h {
                    blend(rgb, (x + (y + dy) * w) * 3, RED, 0.62);
                }
            }
        }
        let label = (n * 100).to_string();
        let ly = (y + 2).min(h.saturating_sub(12));
        draw_text(rgb, w, h, 2, ly, &label, [255, 190, 190]);
    }
}

/// Decode a base64 screenshot (JPEG/PNG), draw the grid on a copy, and encode
/// it back to base64 JPEG. The original screen is never modified.
pub fn with_grid(picture: &str) -> Result<String, String> {
    let bytes = unbase64(picture).ok_or("The screenshot was not valid base64")?;
    let img = image::load_from_memory(&bytes).map_err(|e| format!("The screenshot could not be read: {e}"))?;
    let rgb_img = img.to_rgb8();
    let (w, h) = (rgb_img.width() as usize, rgb_img.height() as usize);
    let mut rgb = rgb_img.into_raw();
    draw_grid(&mut rgb, w, h);
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 86);
    enc.encode(&rgb, w as u32, h as u32, image::ExtendedColorType::Rgb8)
        .map_err(|e| format!("The annotated screenshot could not be encoded: {e}"))?;
    Ok(base64(&out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbImage;

    #[test]
    fn grid_is_drawn_only_on_the_copy() {
        let img = RgbImage::from_pixel(200, 120, image::Rgb([20, 20, 20]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let source = base64(&png);
        let gridded = with_grid(&source).unwrap();
        assert_ne!(source, gridded);
        let decoded = image::load_from_memory(&unbase64(&gridded).unwrap()).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (200, 120));
        // Raw grid drawing is visible: the vertical line at x=100 is blue-tinted.
        let mut raw = vec![20u8; 200 * 120 * 3];
        draw_grid(&mut raw, 200, 120);
        let line = raw[80 * 200 * 3 + 100 * 3 + 2];
        let away = raw[80 * 200 * 3 + 70 * 3 + 2];
        assert!(line > away + 20, "expected blue grid line: {line} vs {away}");
    }
}
