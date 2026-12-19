//! Save frames of the main display through the same Mutter stream the phone uses.
//! Usage: record <out-dir> [seconds] [fps]
use std::io::Write;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn hash(rgb: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in rgb.iter().step_by(17) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^ (rgb.len() as u64)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out: PathBuf = args.first().map(Into::into).unwrap_or_else(|| "/tmp/swooplet-frames".into());
    let secs: f64 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(60.0);
    let fps: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(15.0);
    std::fs::create_dir_all(&out).unwrap();
    swooplet_linux::choose_display("");
    let deadline = Instant::now() + Duration::from_secs_f64(secs);
    let step = Duration::from_secs_f64(1.0 / fps);
    let mut next = Instant::now();
    let mut n: u64 = 0;
    let mut last_hash: Option<u64> = None;
    let mut last_jpeg: Vec<u8> = Vec::new();
    let mut start = Instant::now();
    while Instant::now() < deadline {
        let Some(p) = swooplet_linux::cast::picture("") else {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        if n == 0 {
            start = Instant::now();
            println!("recording {}x{} at {fps} fps", p.w, p.h);
            std::io::stdout().flush().ok();
        }
        let h = hash(&p.rgb);
        if last_hash != Some(h) || last_jpeg.is_empty() {
            match p.jpeg_at(78) {
                Ok(j) => {
                    last_jpeg = j;
                    last_hash = Some(h);
                }
                Err(e) => eprintln!("jpeg: {e}"),
            }
        }
        let path = out.join(format!("frame_{n:06}.jpg"));
        std::fs::write(path, &last_jpeg).unwrap();
        n += 1;
        next += step;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    let dur = start.elapsed().as_secs_f64();
    println!("wrote {n} frames ({dur:.1}s, {:.1} fps)", n as f64 / dur.max(0.001));
}
