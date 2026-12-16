//! Short glassy sounds, so that the person knows what is going on without looking. They are calculated, so there are no sound files.
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cue {
    /// listening starts
    Listen,
    /// a question: yes or no?
    Ask,
    Yes,
    No,
    Done,
    /// something went wrong or is not clear
    Sorry,
}
impl Cue {
    /// tones: start in seconds, pitch in Hz, loudness
    fn tones(self) -> &'static [(f32, f32, f32)] {
        match self {
            Cue::Listen => &[(0.0, 784.0, 0.35), (0.06, 1175.0, 0.35)],
            Cue::Ask => &[(0.0, 880.0, 0.9), (0.13, 1175.0, 0.9), (0.26, 880.0, 0.7), (0.39, 1175.0, 0.9)],
            Cue::Yes => &[(0.0, 784.0, 0.7), (0.09, 1047.0, 0.7), (0.18, 1568.0, 0.6)],
            Cue::No => &[(0.0, 784.0, 0.7), (0.12, 523.0, 0.7)],
            Cue::Done => &[(0.0, 1047.0, 0.5), (0.07, 1568.0, 0.4)],
            Cue::Sorry => &[(0.0, 440.0, 0.9), (0.16, 349.0, 0.9), (0.32, 294.0, 0.8)],
        }
    }
    pub fn length(self) -> Duration {
        Duration::from_secs_f32(self.tones().last().unwrap().0 + 0.32)
    }
    /// One channel, -1 to 1.
    fn samples(self, rate: f32) -> Vec<f32> {
        let mut x = vec![0.0f32; (self.length().as_secs_f32() * rate) as usize];
        for &(start, hz, loud) in self.tones() {
            let from = (start * rate) as usize;
            for (i, v) in x[from..].iter_mut().enumerate() {
                let t = i as f32 / rate;
                let wave = |k: f32| (t * hz * k * std::f32::consts::TAU).sin();
                let bell = wave(1.0) * (-t * 13.0).exp() + 0.28 * wave(2.76) * (-t * 26.0).exp() + 0.10 * wave(5.4) * (-t * 45.0).exp();
                *v += bell * loud * 0.16 * (t * 250.0).min(1.0);
            }
        }
        let fade = (rate * 0.03) as usize;
        let n = x.len();
        for (i, v) in x[n - fade..].iter_mut().enumerate() {
            *v *= 1.0 - i as f32 / fade as f32;
        }
        x
    }
}

/// Plays in the background. No loudspeaker is fine too.
pub fn play(cue: Cue) {
    std::thread::spawn(move || {
        let Some(d) = cpal::default_host().default_output_device() else { return };
        let Ok(c) = d.default_output_config() else { return };
        let (rate, channels) = (c.sample_rate() as f32, c.channels() as usize);
        let mut x = cue.samples(rate).into_iter();
        macro_rules! out {
            ($t:ty) => {
                d.build_output_stream(
                    c.config(),
                    move |o: &mut [$t], _: &_| {
                        for frame in o.chunks_mut(channels) {
                            frame.fill(<$t as cpal::FromSample<f32>>::from_sample_(x.next().unwrap_or(0.0)));
                        }
                    },
                    |_| {},
                    None,
                )
            };
        }
        let s = match c.sample_format() {
            cpal::SampleFormat::F32 => out!(f32),
            cpal::SampleFormat::I16 => out!(i16),
            cpal::SampleFormat::I32 => out!(i32),
            _ => return,
        };
        if let Ok(s) = s {
            if s.play().is_ok() {
                std::thread::sleep(cue.length() + Duration::from_millis(150));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sounds_are_soft_and_end_quietly() {
        for c in [Cue::Listen, Cue::Ask, Cue::Yes, Cue::No, Cue::Done, Cue::Sorry] {
            let x = c.samples(48000.0);
            let top = x.iter().fold(0.0f32, |a, v| a.max(v.abs()));
            assert!(top > 0.03 && top < 0.45, "{c:?} {top}");
            assert!(x.last().unwrap().abs() < 0.001 && c.length() < Duration::from_millis(800));
        }
    }
}
