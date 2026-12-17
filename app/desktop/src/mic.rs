//! The microphone: gives the brain's ears 80 ms pieces at 16,000 samples a second. It is only open while the popup listens.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use crate::live::Part;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};
use swooplet_brain::ears::{Ears, Heard, PIECE};

pub enum Order {
    On,
    /// the sound comes from a phone, 16,000 samples a second
    Away,
    Off,
    /// the talk key was let go: do what was said so far
    Finish,
    /// this sentence was understood and done up to this piece
    Used(u64, usize),
    /// what was said so far does not count any more
    Forget,
    /// the steps of this sentence are done while it is said: it may take longer
    Long,
    /// the app makes a sound itself
    Deaf(Duration),
    Sound(Vec<f32>),
    Broken(String),
}
pub enum News {
    Level(f32),
    /// sound for the live words
    Live(Part),
    Heard(Heard),
    Trouble(String),
}

/// Makes any rate 16,000 a second, with a low-pass so that high sounds do not fold back.
pub struct Slower {
    step: f64,
    at: f64,
    past: Vec<f32>,
    reach: usize,
}
impl Slower {
    pub fn new(rate: u32) -> Self {
        let step = rate as f64 / 16000.0;
        let reach = (8.0 * step.max(1.0)).ceil() as usize;
        Slower { step, at: reach as f64, past: vec![0.0; reach], reach }
    }
    pub fn feed(&mut self, x: &[f32], out: &mut Vec<i16>) {
        self.past.extend_from_slice(x);
        let wide = self.step.max(1.0);
        while self.at as usize + self.reach + 1 < self.past.len() {
            let (from, to) = ((self.at.ceil() as usize).saturating_sub(self.reach), self.at as usize + self.reach);
            let (mut sum, mut all) = (0.0f64, 0.0f64);
            for i in from..=to {
                let d = (i as f64 - self.at) / wide;
                let hann = 0.5 + 0.5 * (std::f64::consts::PI * d / (self.reach as f64 / wide + 1.0)).cos();
                let a = std::f64::consts::PI * d * 0.92;
                let w = hann * if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                sum += w * self.past[i] as f64;
                all += w;
            }
            out.push((sum / all * 32767.0).clamp(-32768.0, 32767.0) as i16);
            self.at += self.step;
        }
        let gone = (self.at as usize).saturating_sub(self.reach).min(self.past.len());
        self.past.drain(..gone);
        self.at -= gone as f64;
    }
}

fn open(orders: &Sender<Order>) -> Result<(cpal::Stream, u32), String> {
    let device = cpal::default_host().default_input_device().ok_or("I can't find a microphone. You can still type")?;
    let closed = |e: cpal::Error| {
        eprintln!("microphone: {e}");
        "The microphone does not open. You can still type".to_string()
    };
    let config = device.default_input_config().map_err(closed)?;
    let (rate, channels, format) = (config.sample_rate(), config.channels() as usize, config.sample_format());
    let (tx, broken) = (orders.clone(), orders.clone());
    let wrong = move |e: cpal::Error| {
        let _ = broken.send(Order::Broken(e.to_string()));
    };
    macro_rules! listen {
        ($t:ty) => {
            device.build_input_stream(
                config.config(),
                move |x: &[$t], _: &_| {
                    let one = x.chunks(channels).map(|c| c.iter().map(|&s| <f32 as cpal::FromSample<$t>>::from_sample_(s)).sum::<f32>() / channels as f32).collect();
                    let _ = tx.send(Order::Sound(one));
                },
                wrong,
                None,
            )
        };
    }
    let stream = match format {
        cpal::SampleFormat::F32 => listen!(f32),
        cpal::SampleFormat::I16 => listen!(i16),
        cpal::SampleFormat::I32 => listen!(i32),
        f => return Err(format!("This microphone uses a format I don't know ({f})")),
    }
    .map_err(closed)?;
    stream.play().map_err(closed)?;
    Ok((stream, rate))
}

/// For tests: with SWOOPLET_EAR set there is no microphone, and `--hear FILE` plays a sound file into the ears instead.
pub fn pretend() -> bool {
    cfg!(debug_assertions) && std::env::var_os("SWOOPLET_EAR").is_some()
}
/// Sends a file (16,000 samples a second, 16 bits, without a header) as if it came from the microphone, as fast as it was spoken.
#[cfg(debug_assertions)]
pub fn play(file: &str, to: Sender<Order>) {
    let Ok(all) = std::fs::read(file) else { return eprintln!("hear: {file} is not there") };
    std::thread::spawn(move || {
        let mut x: Vec<f32> = all.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
        x.extend(vec![0.0; 24000]);
        let t = Instant::now();
        for (i, part) in x.chunks(800).enumerate() {
            std::thread::sleep((t + Duration::from_millis(50 * (i as u64 + 1))).saturating_duration_since(Instant::now()));
            if to.send(Order::Sound(part.to_vec())).is_err() {
                return;
            }
        }
    });
}
/// Runs until the app ends. `tx` is the sending side of `orders`.
pub fn run(tx: Sender<Order>, orders: Receiver<Order>, news: impl Fn(News)) {
    let mut ears = Ears::default();
    let mut mic: Option<(Option<cpal::Stream>, Slower)> = None;
    let mut sound: Vec<i16> = vec![];
    let mut deaf = Instant::now();
    let mut sent = None; // what the live words know
    for o in orders {
        match o {
            Order::On if mic.is_none() => {
                ears.reset();
                sound.clear();
                match if pretend() { Ok((None, 16000)) } else { open(&tx).map(|(s, rate)| (Some(s), rate)) } {
                    Ok((s, rate)) => mic = Some((s, Slower::new(rate))),
                    Err(e) => news(News::Trouble(e)),
                }
            }
            Order::On => {}
            Order::Away => {
                ears.reset();
                sound.clear();
                mic = Some((None, Slower::new(16000)));
            }
            Order::Off => {
                mic = None;
                ears.reset();
            }
            Order::Finish => {
                mic = None;
                if let Some(h) = ears.finish() {
                    news(News::Heard(h));
                }
            }
            Order::Used(turn, to) => ears.used(turn, to),
            Order::Forget => ears.reset(),
            Order::Long => ears.long = true,
            Order::Deaf(t) => deaf = deaf.max(Instant::now() + t),
            Order::Broken(e) => {
                mic = None;
                news(News::Trouble(format!("The microphone stopped: {e}")));
            }
            Order::Sound(x) => {
                let Some((_, slower)) = &mut mic else { continue };
                slower.feed(&x, &mut sound);
                while sound.len() >= PIECE {
                    let mut piece: Vec<i16> = sound.drain(..PIECE).collect();
                    if Instant::now() < deaf {
                        piece.fill(0);
                    }
                    let heard = ears.feed(&piece);
                    news(News::Level(ears.level));
                    let place = ears.place();
                    if let Some((turn, from)) = place {
                        let whole = place != sent;
                        news(News::Live(Part { turn, from, whole, sound: if whole { ears.said() } else { piece } }));
                    }
                    sent = place;
                    if let Some(h) = heard {
                        news(News::Heard(h));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slower_keeps_voices_and_drops_whistles() {
        for rate in [44100u32, 48000, 16000, 96000] {
            for (hz, loud) in [(440.0, true), (3000.0, true), (11000.0, false)] {
                if hz * 2.0 > rate as f64 {
                    continue;
                }
                let x: Vec<f32> = (0..rate).map(|i| (i as f64 * hz * std::f64::consts::TAU / rate as f64).sin() as f32 * 0.5).collect();
                let (mut s, mut out) = (Slower::new(rate), vec![]);
                for part in x.chunks(512) {
                    s.feed(part, &mut out);
                }
                assert!((out.len() as i64 - 16000).abs() < 40, "{rate}: {}", out.len());
                let rms = (out[500..15000].iter().map(|&v| (v as f64 / 32767.0).powi(2)).sum::<f64>() / 14500.0).sqrt();
                assert!(if loud { (rms - 0.3535).abs() < 0.03 } else { rms < 0.05 }, "{rate} {hz}: {rms}");
            }
        }
    }
}
