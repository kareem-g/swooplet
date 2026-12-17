//! What Earlybird hears in a recording (16,000 samples a second, 16 bits, no header) and when it knows each word.
//! cargo run --release -p swooplet-brain --example hear -- desktop/voice FILE...
use std::sync::Arc;
use swooplet_brain::bird::{Bird, Stream};
use swooplet_brain::ears::PIECE;
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let b = Arc::new(Bird::load(std::path::Path::new(&a[0])).expect("the voice folder"));
    for f in &a[1..] {
        let x: Vec<i16> = std::fs::read(f).unwrap().chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let (mut s, mut had) = (Stream::new(b.clone()), String::new());
        println!("{f}");
        for (i, p) in x.chunks(PIECE).enumerate() {
            if let Some(w) = s.feed(p).filter(|w| w.text != had) {
                println!("  {:5.2} s  {} [{}] {:.2}", (i + 1) as f32 * 0.08, w.text.strip_prefix(&had).unwrap_or(&format!("CHANGED {}", w.text)), w.guess, w.sure);
                had = w.text;
            }
        }
        println!("  = {had}");
    }
}
