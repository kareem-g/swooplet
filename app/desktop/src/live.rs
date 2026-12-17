//! Live words while the person speaks. Earlybird runs beside the model on its own thread, so the words never wait for it.
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use swooplet_brain::bird::{Bird, Stream, Words};
use swooplet_brain::ears::{PIECE, Speech};

/// Sound of a sentence. `from`: the piece of the sentence at which the part begins that was not done yet.
pub struct Part {
    pub turn: u64,
    pub from: usize,
    /// `sound` is everything from `from` on, not only the newest piece
    pub whole: bool,
    pub sound: Vec<i16>,
}
#[derive(Default)]
struct Now {
    turn: u64,
    from: usize,
    to: usize,
    words: Words,
}
#[derive(Clone)]
pub struct Live {
    bird: Arc<Mutex<Option<Arc<Bird>>>>,
    now: Arc<Mutex<Now>>,
    parts: Sender<Part>,
}
impl Live {
    /// `folders`: where its files may be. `tell` gets the sentence, the words so far, and whether they changed, every 80 ms.
    pub fn start(folders: Vec<PathBuf>, tell: impl Fn((u64, usize), &Words, bool) + Send + 'static) -> Live {
        let (parts, rx) = channel();
        let live = Live { bird: Arc::default(), now: Arc::default(), parts };
        let (bird, now) = (live.bird.clone(), live.now.clone());
        std::thread::spawn(move || {
            let b = folders.iter().find_map(|f| Bird::load(f).ok()).map(Arc::new);
            *bird.lock().unwrap() = b.clone();
            if let Some(b) = b {
                listen(b, rx, &now, tell);
            }
        });
        live
    }
    /// After a voice update: load the new files without restarting. The live
    /// thread keeps the old bird for words already streaming; new sentences
    /// are read by `words` with the new one.
    pub fn reload(&self, folders: Vec<PathBuf>) {
        let bird = self.bird.clone();
        std::thread::spawn(move || {
            if let Some(b) = folders.iter().find_map(|f| Bird::load(f).ok()) {
                *bird.lock().unwrap() = Some(Arc::new(b));
            }
        });
    }
    pub fn feed(&self, p: Part) {
        let _ = self.parts.send(p);
    }
    /// What was said. None: the speech part is missing.
    pub fn words(&self, s: &Speech) -> Option<String> {
        let b = self.bird.lock().unwrap().clone()?;
        {
            // speech ends with at least three quiet pieces, so the last two can't change the words
            let n = self.now.lock().unwrap();
            if (n.turn, n.from) == (s.turn, s.from) && n.to + 2 >= s.to() {
                return Some(n.words.text.clone());
            }
        }
        Some(Stream::all(b, &s.sound).text)
    }
}
fn listen(b: Arc<Bird>, rx: Receiver<Part>, now: &Mutex<Now>, tell: impl Fn((u64, usize), &Words, bool)) {
    let mut s = Stream::new(b.clone());
    let mut n = Now::default();
    while let Ok(mut p) = rx.recv() {
        let mut sound = vec![];
        // on a slow computer several pieces may be waiting: then they are taken together
        loop {
            if p.whole || (p.turn, p.from) != (n.turn, n.from) {
                s = Stream::new(b.clone());
                n = Now { turn: p.turn, from: p.from, to: p.from, ..Default::default() };
                sound.clear();
            }
            n.to += p.sound.len() / PIECE;
            sound.extend(p.sound);
            match rx.try_recv() {
                Ok(next) => p = next,
                Err(_) => break,
            }
        }
        let Some(w) = s.feed(&sound) else { continue };
        let new = w != n.words;
        n.words = w.clone();
        *now.lock().unwrap() = Now { words: w.clone(), ..n };
        if !w.text.is_empty() {
            tell((n.turn, n.from), &w, new);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    /// SWOOPLET_BIRD_TEST: a file made by train/bird_check.py
    #[test]
    fn words_of_a_sentence() {
        let Ok(file) = std::env::var("SWOOPLET_BIRD_TEST") else { return };
        let all: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let sound = |i: usize| -> Vec<i16> { all[i]["sound"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i16).collect() };
        let (tx, rx) = channel();
        let live = Live::start(vec!["/nowhere".into(), concat!(env!("CARGO_MANIFEST_DIR"), "/voice").into()], move |_, w, new| if new { drop(tx.send(w.clone())) });
        for (turn, i) in [(1, 3), (2, 8)] {
            let x = sound(i);
            let x = &x[..x.len() / PIECE * PIECE];
            for (k, p) in x.chunks(PIECE).enumerate() {
                live.feed(Part { turn, from: 0, whole: k == 0, sound: p.to_vec() });
                std::thread::sleep(Duration::from_millis(if turn == 1 { 80 } else { 5 })); // the second one comes faster than it can be worked out
            }
            let want = all[i]["text"].as_str().unwrap();
            let s = Speech { sound: x.to_vec(), turn, from: 0, last: false };
            std::thread::sleep(Duration::from_millis(600));
            assert_eq!(live.words(&s).as_deref(), Some(want));
            assert_eq!(live.words(&Speech { turn: 9, ..s }).as_deref(), Some(want), "also when nothing was heard live");
            let shown: Vec<Words> = rx.try_iter().collect();
            println!("{} updates, {:?}", shown.len(), shown.iter().map(|w| format!("{} [{}]", w.text, w.guess)).collect::<Vec<_>>());
            assert!(shown.len() > 1);
        }
    }
}
