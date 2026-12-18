//! Finds where the person speaks and where they pause. Sound comes in pieces of 80 ms at 16,000 samples a second.
pub const PIECE: usize = 1280;

#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    /// speech begins, or goes on after a short pause. The number is that of the sentence
    Start(u64),
    /// a pause: everything said so far. Commands start here, before the sentence is over.
    /// Afterwards call `used` if it was done, or nothing if the model wants to hear more.
    Pause(Speech),
}
/// Something the person said.
#[derive(Clone, Debug, PartialEq)]
pub struct Speech {
    pub sound: Vec<i16>,
    /// which sentence it belongs to, and from which piece of it on
    pub turn: u64,
    pub from: usize,
    /// the sentence is over
    pub last: bool,
}
impl Speech {
    pub fn to(&self) -> usize {
        self.from + self.sound.len() / PIECE
    }
    /// Takes away what was already done. None when nothing new is left.
    pub fn after(mut self, turn: u64, to: usize) -> Option<Speech> {
        if turn == self.turn && to > self.from {
            self.sound.drain(..((to - self.from) * PIECE).min(self.sound.len()));
            self.from = to;
            if self.sound.chunks(PIECE).filter(|p| loudness(p) > 0.006).count() < 2 {
                return None;
            }
        }
        Some(self)
    }
}
fn loudness(piece: &[i16]) -> f32 {
    let sum: f64 = piece.iter().map(|&x| (x as f64).powi(2)).sum();
    ((sum / piece.len().max(1) as f64).sqrt() / 32768.0) as f32
}

pub struct Ears {
    floor: f32,
    before: Vec<Vec<i16>>,
    said: Vec<Vec<i16>>,
    quiet: usize,
    loud: usize,
    on: bool,
    told: bool,
    turn: u64,
    /// pieces of this sentence that are already done
    gone: usize,
    /// its steps are done while it is said, so it may take longer
    pub long: bool,
    pub level: f32,
}
impl Default for Ears {
    fn default() -> Self {
        Ears { floor: 0.004, before: vec![], said: vec![], quiet: 0, loud: 0, on: false, told: false, turn: 0, gone: 0, long: false, level: 0.0 }
    }
}
impl Ears {
    pub fn reset(&mut self) {
        *self = Ears { floor: self.floor, turn: self.turn + 1, ..Default::default() };
    }
    /// The sentence that is being said and how much of it is done. None while it is quiet.
    pub fn place(&self) -> Option<(u64, usize)> {
        self.on.then_some((self.turn, self.gone))
    }
    /// Everything that was said and is not done yet.
    pub fn said(&self) -> Vec<i16> {
        self.said.concat()
    }
    fn pause(&self, last: bool) -> Option<Heard> {
        Some(Heard::Pause(Speech { sound: self.said.concat(), turn: self.turn, from: self.gone, last }))
    }
    /// `piece`: 80 ms of sound.
    pub fn feed(&mut self, piece: &[i16]) -> Option<Heard> {
        let loud = loudness(piece);
        let speech = loud > (self.floor * 3.0).max(0.006);
        if !speech {
            self.floor = (self.floor * 0.95 + loud * 0.05).min(0.05);
        }
        self.level = (loud * 9.0).min(1.0);
        if !self.on {
            self.before.push(piece.to_vec());
            if self.before.len() > 5 {
                self.before.remove(0);
            }
            self.loud = if speech { self.loud + 1 } else { 0 };
            if self.loud < 2 {
                return None;
            }
            self.said = std::mem::take(&mut self.before);
            (self.on, self.quiet, self.told) = (true, 0, false);
            return Some(Heard::Start(self.turn));
        }
        self.said.push(piece.to_vec());
        if speech {
            self.quiet = 0;
            return std::mem::take(&mut self.told).then_some(Heard::Start(self.turn));
        }
        self.quiet += 1;
        if self.quiet == 3 {
            self.told = true;
            return self.pause(false);
        }
        if self.quiet >= 13 || self.said.len() > if self.long { 1000 } else { 250 } {
            return self.finish();
        }
        None
    }
    /// The talk key was let go, or the sentence is clearly over.
    pub fn finish(&mut self) -> Option<Heard> {
        let h = if self.on { self.pause(true) } else { None };
        self.reset();
        h
    }
    /// This sentence was understood and done up to the piece `to`: keep only what was said after it.
    pub fn used(&mut self, turn: u64, to: usize) {
        if !self.on || turn != self.turn || to <= self.gone {
            return;
        }
        self.said.drain(..(to - self.gone).min(self.said.len()));
        self.gone = to;
        if self.said.len() <= self.quiet || self.said.is_empty() {
            self.reset();
        }
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
/// Decode standard base64 (ignores whitespace and optional data URL prefix).
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    let s = s.split_once("base64,").map_or(s, |(_, r)| r);
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut buf, mut bits) = (0u32, 0u32);
    for b in s.bytes() {
        if b.is_ascii_whitespace() || b == b'=' { continue; }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Some(out)
}
pub fn base64(b: &[u8]) -> String {
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { B64[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}
/// A WAV file (16,000 samples a second, one channel).
pub fn wav(sound: &[i16]) -> Vec<u8> {
    let n = (sound.len() * 2) as u32;
    let mut o = Vec::with_capacity(44 + n as usize);
    o.extend(b"RIFF");
    o.extend((36 + n).to_le_bytes());
    o.extend(b"WAVEfmt ");
    o.extend(16u32.to_le_bytes());
    for x in [1u16, 1] {
        o.extend(x.to_le_bytes());
    }
    o.extend(16000u32.to_le_bytes());
    o.extend(32000u32.to_le_bytes());
    for x in [2u16, 16] {
        o.extend(x.to_le_bytes());
    }
    o.extend(b"data");
    o.extend(n.to_le_bytes());
    for s in sound {
        o.extend(s.to_le_bytes());
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    fn piece(loud: i16) -> Vec<i16> {
        (0..PIECE).map(|i| if i % 2 == 0 { loud } else { -loud }).collect()
    }
    #[test]
    fn pauses() {
        let mut e = Ears::default();
        for _ in 0..20 {
            assert_eq!(e.feed(&piece(20)), None);
        }
        assert_eq!(e.feed(&piece(3000)), None);
        assert_eq!(e.feed(&piece(3000)), Some(Heard::Start(0)));
        for _ in 0..10 {
            assert_eq!(e.feed(&piece(3000)), None);
        }
        assert_eq!((e.feed(&piece(20)), e.feed(&piece(20))), (None, None));
        let Some(Heard::Pause(first)) = e.feed(&piece(20)) else { panic!() };
        assert_eq!((first.to(), first.sound.len(), first.last), (18, 18 * PIECE, false));
        assert_eq!(e.feed(&piece(3000)), Some(Heard::Start(0)), "the person goes on");
        e.used(first.turn + 1, 18);
        assert_eq!(e.said.len(), 19, "that was another sentence");
        e.used(first.turn, 18);
        assert_eq!(e.said.len(), 1, "words after the first command are kept");
        let end: Vec<_> = (0..13).filter_map(|_| e.feed(&piece(20))).collect();
        assert!(matches!(end[..], [Heard::Pause(Speech { last: false, .. }), Heard::Pause(Speech { last: true, from: 18, .. })]));
        assert_eq!(e.feed(&piece(20)), None);
    }
    #[test]
    fn nothing_is_done_twice() {
        let say = |loud: &[i16]| loud.iter().flat_map(|&l| piece(l)).collect::<Vec<_>>();
        let s = Speech { sound: say(&[3000, 3000, 20, 2000, 2000, 2000]), turn: 4, from: 10, last: false };
        assert_eq!(s.clone().after(3, 99), Some(s.clone()), "another sentence");
        let left = s.clone().after(4, 13).unwrap();
        assert_eq!((left.from, left.to(), left.sound.len(), left.sound[0]), (13, 16, 3 * PIECE, 2000));
        assert_eq!(s.after(4, 16), None);
    }
    #[test]
    fn files() {
        assert_eq!((base64(b"Man"), base64(b"Ma"), base64(b"M")), ("TWFu".into(), "TWE=".into(), "TQ==".into()));
        for x in [b"Man".as_slice(), b"Ma", b"M", b"hello world", &[0, 255, 10, 20]] {
            assert_eq!(unbase64(&base64(x)).as_deref(), Some(x));
        }
        let w = wav(&[1, -1]);
        assert_eq!((w.len(), &w[0..4], &w[44..]), (48, &b"RIFF"[..], &[1, 0, 255, 255][..]));
    }
}
