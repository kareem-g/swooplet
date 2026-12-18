// Test helper: capture the chosen display through the live stream.
use std::path::PathBuf;
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let out: PathBuf = args.first().map(Into::into).unwrap_or_else(|| "/tmp/snap.jpg".into());
    let want = args.get(1).cloned().unwrap_or_default();
    swooplet_linux::choose_display(&want);
    let t = std::time::Instant::now();
    loop {
        if let Some(p) = swooplet_linux::cast::picture("") {
            std::fs::write(&out, p.jpeg().unwrap()).unwrap();
            println!("saved {} {}x{} in {} ms", out.display(), p.w, p.h, t.elapsed().as_millis());
            return;
        }
        if t.elapsed() > std::time::Duration::from_secs(5) {
            eprintln!("no frame");
            std::process::exit(1);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
