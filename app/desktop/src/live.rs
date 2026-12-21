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
    /// sum of how sure the words were each time they changed, and how often
    sure: f32,
    changes: u32,
}
/// Earlybird only knows English, so how sure it is of its words tells whether
/// it is that. The least sure word alone does not: an English sentence went
/// down to 0.08 on the way, so it is the average over the sentence that counts.
/// From here on it is more sure than not, and is believed at once.
const CLEAR: f32 = 0.5;
/// Below this it was no English sentence that was measured (they had 0.38 or
/// more). In between, a language that sounds close to English can be as sure
/// as an English sentence that is not clear: there the model has to listen.
const LOST: f32 = 0.33;
/// Louder than this is no silence (of 32768).
const QUIET: u16 = 600;
/// How many times the words must have changed before their average counts.
const SURE_AFTER: u32 = 3;
/// What Earlybird's words of a sentence are worth.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Zone {
    /// English
    Clear,
    /// only the model can tell
    Unsure,
    /// not English
    Lost,
}
/// By the average sureness of the words, each time that they changed.
fn zone(sure: f32, changes: u32) -> Zone {
    match sure / changes.max(1) as f32 {
        _ if changes == 0 => Zone::Clear, // no words at all, so nothing to get wrong
        x if x >= CLEAR => Zone::Clear,
        x if x >= LOST => Zone::Unsure,
        // a word or two are too few to be sure that it is not
        _ if changes < SURE_AFTER => Zone::Unsure,
        _ => Zone::Lost,
    }
}
/// A sentence that was written down from its sound.
#[derive(Clone, Debug, PartialEq)]
pub struct Written {
    /// the person's own words, in their language and script: only to show them
    pub said: String,
    /// the same in English: only for the job
    pub text: String,
    /// it was said in English
    pub english: bool,
}
/// Writes down a sentence in any language, from its sound.
pub type Writer = Arc<dyn Fn(&[i16]) -> Option<Written> + Send + Sync>;
#[derive(Clone)]
pub struct Live {
    bird: Arc<Mutex<Option<Arc<Bird>>>>,
    now: Arc<Mutex<Now>>,
    parts: Sender<Part>,
    writer: Arc<Mutex<Option<Writer>>>,
    /// The sentence that was written down last, by its turn, first piece and
    /// length. None: it was English after all, so Earlybird's words count.
    written: Arc<Mutex<Option<((u64, usize, usize), Option<Written>)>>>,
}
impl Live {
    /// `folders`: where its files may be. `tell` gets the sentence, the words so far, whether they changed, and whether they can not be believed (another language, maybe), every 80 ms.
    pub fn start(folders: Vec<PathBuf>, tell: impl Fn((u64, usize), &Words, bool, Option<bool>) + Send + 'static) -> Live {
        let (parts, rx) = channel();
        let live = Live { bird: Arc::default(), now: Arc::default(), parts, writer: Arc::default(), written: Arc::default() };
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
    /// What is used when Earlybird may not know the language.
    pub fn set_writer(&self, w: impl Fn(&[i16]) -> Option<Written> + Send + Sync + 'static) {
        *self.writer.lock().unwrap() = Some(Arc::new(w));
    }
    /// The sentence in another language, when its words were written down from its sound.
    pub fn written(&self, s: &Speech) -> Option<Written> {
        self.written.lock().unwrap().as_ref().filter(|((turn, from, _), _)| (*turn, *from) == (s.turn, s.from)).and_then(|(_, w)| w.clone())
    }
    /// What was said, for the job: in English when it was in another language. None: the speech part is missing.
    pub fn words(&self, s: &Speech) -> Option<String> {
        let b = self.bird.lock().unwrap().clone()?;
        let (words, sure, changes) = {
            let n = self.now.lock().unwrap();
            let same = (n.turn, n.from) == (s.turn, s.from);
            // speech ends with at least three quiet pieces, so the last two can't change the words
            let words = (same && n.to + 2 >= s.to()).then(|| n.words.clone());
            // On a busy computer the live words lag behind: how sure they were
            // so far still tells the language, without reading it all again.
            (words, same.then_some(n.sure), n.changes)
        };
        let (heard, sure, changes) = match (words, sure) {
            (Some(w), Some(sure)) => (w, sure, changes),
            (None, Some(sure)) if changes >= SURE_AFTER => match zone(sure, changes) {
                Zone::Lost => (Words::default(), sure, changes),
                _ => (Stream::all(b, &s.sound), sure, changes),
            },
            _ => piece_by_piece(b, &s.sound),
        };
        let zone = zone(sure, changes);
        if zone == Zone::Clear {
            return Some(heard.text);
        }
        // Part of a sentence, maybe in another language: nothing is done on a part,
        // and the whole of it is written down when it is over.
        if !s.last {
            return Some(heard.text);
        }
        Some(self.write(s, zone).map_or(heard.text, |w| w.text))
    }
    /// Writes a whole sentence down, once. None: Earlybird's words count.
    fn write(&self, s: &Speech, zone: Zone) -> Option<Written> {
        // Held while writing: another call for the same sentence waits for it.
        let mut written = self.written.lock().unwrap();
        if let Some(((turn, from, len), w)) = &*written {
            // the same sentence, with at most some silence after it
            if (*turn, *from) == (s.turn, s.from) && s.sound.len() >= *len && s.sound[*len..].iter().all(|x| x.unsigned_abs() < QUIET) {
                return w.clone();
            }
        }
        let writer = self.writer.lock().unwrap().clone();
        let w = writer.and_then(|w| w(&s.sound))?;
        // English that was only not clear goes on as English always does
        let w = Some(w).filter(|w| !w.english || zone == Zone::Lost);
        *written = Some(((s.turn, s.from, s.sound.len()), w.clone()));
        w
    }
}
/// The words of a whole sentence as they come live, with how sure they were each time they changed.
fn piece_by_piece(b: Arc<Bird>, sound: &[i16]) -> (Words, f32, u32) {
    let (mut s, mut last, mut sure, mut changes) = (Stream::new(b), Words::default(), 0f32, 0u32);
    for p in sound.chunks(PIECE) {
        if let Some(w) = s.feed(p) {
            if w.text != last.text {
                sure += w.sure;
                changes += 1;
            }
            last = w;
        }
    }
    (s.words(), sure, changes)
}
fn listen(b: Arc<Bird>, rx: Receiver<Part>, now: &Mutex<Now>, tell: impl Fn((u64, usize), &Words, bool, Option<bool>)) {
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
        if w.text != n.words.text {
            n.sure += w.sure;
            n.changes += 1;
        }
        n.words = w.clone();
        *now.lock().unwrap() = Now { words: w.clone(), ..n };
        if !w.text.is_empty() {
            // can they be believed: None while it is too early to tell
            tell((n.turn, n.from), &w, new, (n.changes >= SURE_AFTER).then(|| zone(n.sure, n.changes) != Zone::Clear));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn another_language_by_the_average() {
        // measured on whole sentences: English averaged 0.38 or more, another language 0.28 or less
        assert_eq!(zone(0.6 * 10.0, 10), Zone::Clear);
        assert_eq!(zone(0.38 * 10.0, 10), Zone::Unsure);
        assert_eq!(zone(0.28 * 10.0, 10), Zone::Lost);
        // one word that is not sure is no other language
        assert_eq!(zone(0.08 + 0.6 * 9.0, 10), Zone::Clear);
        // a word or two: believed when they are clear, and never given up on
        assert_eq!((zone(0.9, 1), zone(0.1, 1), zone(0.0, 0)), (Zone::Clear, Zone::Unsure, Zone::Clear));
    }
    #[test]
    fn another_language_keeps_the_own_words_beside_the_english() {
        let live = Live::start(vec!["/nowhere".into()], |_, _, _, _| {});
        let calls = Arc::new(Mutex::new(0));
        let n = calls.clone();
        live.set_writer(move |_| {
            *n.lock().unwrap() += 1;
            Some(Written { said: "打开YouTube".into(), text: "Open YouTube".into(), english: false })
        });
        let s = Speech { sound: vec![1000; PIECE], turn: 4, from: 0, last: true };
        assert_eq!(live.written(&s), None);
        assert_eq!(live.write(&s, Zone::Lost).unwrap().text, "Open YouTube", "the job gets the English");
        assert_eq!(live.written(&s).unwrap().said, "打开YouTube", "the box gets the person's words");
        // with some silence after it, it is still the same sentence
        let longer = Speech { sound: [vec![1000; PIECE], vec![0; PIECE]].concat(), turn: 4, from: 0, last: true };
        assert_eq!(live.write(&longer, Zone::Lost).unwrap().said, "打开YouTube");
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(live.written(&Speech { turn: 5, ..s }), None);
    }
    #[test]
    fn a_sentence_that_was_not_clear_but_english_stays_as_it_was_heard() {
        let live = Live::start(vec!["/nowhere".into()], |_, _, _, _| {});
        let calls = Arc::new(Mutex::new(0));
        let n = calls.clone();
        live.set_writer(move |_| {
            *n.lock().unwrap() += 1;
            Some(Written { said: "open notes".into(), text: "open notes".into(), english: true })
        });
        let s = Speech { sound: vec![1000; PIECE], turn: 1, from: 0, last: true };
        assert_eq!((live.write(&s, Zone::Unsure), live.written(&s)), (None, None));
        assert_eq!(live.write(&s, Zone::Unsure), None);
        assert_eq!(*calls.lock().unwrap(), 1, "the model listens once");
        // where Earlybird was lost, what the model wrote is better
        assert_eq!(live.write(&Speech { turn: 2, ..s }, Zone::Lost).unwrap().text, "open notes");
    }
    /// SWOOPLET_BIRD_TEST: a file made by train/bird_check.py
    #[test]
    fn words_of_a_sentence() {
        let Ok(file) = std::env::var("SWOOPLET_BIRD_TEST") else { return };
        let all: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let sound = |i: usize| -> Vec<i16> { all[i]["sound"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i16).collect() };
        let (tx, rx) = channel();
        let live = Live::start(vec!["/nowhere".into(), concat!(env!("CARGO_MANIFEST_DIR"), "/voice").into()], move |_, w, new, _| if new { drop(tx.send(w.clone())) });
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
