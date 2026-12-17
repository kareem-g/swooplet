//! Makes a picture of the screen smaller and turns it into a JPEG.
#[derive(Clone)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    /// red, green, blue for each point
    pub rgb: Vec<u8>,
}
impl Picture {
    pub fn cut(&self, x: usize, y: usize, w: usize, h: usize) -> Picture {
        let (x, y) = (x.min(self.w - 1), y.min(self.h - 1));
        let (w, h) = (w.clamp(1, self.w - x), h.clamp(1, self.h - y));
        Picture { w, h, rgb: (y..y + h).flat_map(|r| self.rgb[(r * self.w + x) * 3..(r * self.w + x + w) * 3].iter().copied()).collect() }
    }
    /// Covers a part with the colours just above it, so that Swooplet does not see itself.
    pub fn cover(&mut self, x: i64, y: i64, w: i64, h: i64) {
        let (x0, x1) = (x.clamp(0, self.w as i64) as usize, (x + w).clamp(0, self.w as i64) as usize);
        let (y0, y1) = (y.clamp(0, self.h as i64) as usize, (y + h).clamp(0, self.h as i64) as usize);
        for r in y0.max(1)..y1 {
            let above = (r - 1) * self.w * 3;
            self.rgb.copy_within(above + x0 * 3..above + x1 * 3, r * self.w * 3 + x0 * 3);
        }
    }
    /// Each new point is the average of the points it stands for; when it grows, the colours flow into each other.
    pub fn resize(&self, w: usize, h: usize) -> Picture {
        let side = |from: usize, to: usize| -> Vec<Vec<(usize, f32)>> {
            let k = from as f32 / to as f32;
            (0..to)
                .map(|i| {
                    let (mid, reach) = ((i as f32 + 0.5) * k - 0.5, k.max(1.0));
                    let part: Vec<(usize, f32)> = ((mid - reach).ceil() as i64..=(mid + reach).floor() as i64).map(|j| (j.clamp(0, from as i64 - 1) as usize, (1.0 - (j as f32 - mid).abs() / reach).max(0.0))).collect();
                    let sum: f32 = part.iter().map(|p| p.1).sum::<f32>().max(1e-6);
                    part.into_iter().map(|(j, v)| (j, v / sum)).collect()
                })
                .collect()
        };
        let (across, down) = (side(self.w, w), side(self.h, h));
        let mut half = vec![0f32; w * self.h * 3];
        for y in 0..self.h {
            let row = &self.rgb[y * self.w * 3..(y + 1) * self.w * 3];
            for (x, part) in across.iter().enumerate() {
                for c in 0..3 {
                    half[(y * w + x) * 3 + c] = part.iter().map(|&(j, v)| row[j * 3 + c] as f32 * v).sum();
                }
            }
        }
        let mut rgb = vec![0u8; w * h * 3];
        for (y, part) in down.iter().enumerate() {
            for i in 0..w * 3 {
                rgb[y * w * 3 + i] = part.iter().map(|&(j, v)| half[j * w * 3 + i] * v).sum::<f32>().round().clamp(0.0, 255.0) as u8;
            }
        }
        Picture { w, h, rgb }
    }
    /// A capture that came back all black is a failed capture, not a screen.
    pub fn looks_black(&self) -> bool {
        if self.rgb.is_empty() {
            return true;
        }
        let mut sum = 0u64;
        let mut n = 0u64;
        for b in self.rgb.iter().step_by(997) {
            sum += *b as u64;
            n += 1;
        }
        n > 0 && sum / n < 3
    }
    pub fn jpeg(&self) -> Result<Vec<u8>, String> {
        self.jpeg_at(90)
    }
    pub fn jpeg_at(&self, quality: u8) -> Result<Vec<u8>, String> {
        let mut o = vec![];
        jpeg_encoder::Encoder::new(&mut o, quality).encode(&self.rgb, self.w as u16, self.h as u16, jpeg_encoder::ColorType::Rgb).map_err(|e| e.to_string())?;
        Ok(o)
    }
    pub fn from_png(file: &[u8]) -> Result<Picture, String> {
        let mut d = png::Decoder::new(std::io::Cursor::new(file));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().map_err(|e| e.to_string())?;
        let mut b = vec![0; r.output_buffer_size().ok_or("The picture is too big")?];
        let i = r.next_frame(&mut b).map_err(|e| e.to_string())?;
        let n = i.color_type.samples();
        let rgb = b[..i.buffer_size()].chunks_exact(n).flat_map(|p| if n < 3 { [p[0]; 3] } else { [p[0], p[1], p[2]] }).collect();
        Ok(Picture { w: i.width as usize, h: i.height as usize, rgb })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        let p = Picture { w: 40, h: 20, rgb: (0..20).flat_map(|_| (0..40).flat_map(|x| if x < 20 { [200, 0, 0] } else { [0, 100, 0] })).collect() };
        let s = p.resize(10, 5);
        assert_eq!((s.rgb.len(), &s.rgb[..3], &s.rgb[27..30]), (150, &[200, 0, 0][..], &[0, 100, 0][..]));
        let b = p.cut(10, 0, 20, 20).resize(60, 60);
        assert_eq!((&b.rgb[..3], &b.rgb[177..180]), (&[200, 0, 0][..], &[0, 100, 0][..]));
        assert_eq!(&p.jpeg().unwrap()[..2], &[0xff, 0xd8]);
        assert_eq!(p.cut(35, 18, 99, 99).rgb.len(), 5 * 2 * 3);
    }
    #[test]
    fn covers_itself() {
        let mut p = Picture { w: 3, h: 4, rgb: (0..4).flat_map(|y| [y * 10; 9]).collect() };
        p.cover(1, 2, 9, 9);
        assert_eq!((p.rgb[2 * 9], p.rgb[2 * 9 + 3], p.rgb[3 * 9 + 8]), (20, 10, 10));
    }
}
