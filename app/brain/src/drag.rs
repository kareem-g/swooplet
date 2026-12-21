//! How a hand drags something: press and hold a moment, start slowly, move in
//! small steps that are spread over time, rest on the target, and let go.
//! Apps need all of it. A file is only picked up once the pointer has moved a
//! little, a slider follows the steps it sees, and a folder takes a drop only
//! when the pointer has come to rest on it. No platform code: the host gives a
//! `Hand` that posts the events.
use crate::run::Rect;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    /// to a place, with no button held
    Move,
    Press,
    /// to a place, with the button held
    Drag,
    Release,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beat {
    /// since the beginning of the drag
    pub at: Duration,
    pub what: What,
    pub x: f64,
    pub y: f64,
}
/// The mouse of a computer.
pub trait Hand {
    /// Waits until so much time has passed since the drag began, and says how
    /// much later than that it is now.
    fn until(&mut self, at: Duration) -> Duration;
    fn put(&mut self, what: What, x: f64, y: f64) -> Result<(), String>;
}

/// Between two steps: 125 in a second, like a real mouse.
pub const STEP: Duration = Duration::from_millis(8);
/// From arriving at the thing to pressing it, and from there to moving it.
const AIM: Duration = Duration::from_millis(30);
const HOLD: Duration = Duration::from_millis(90);
/// On the target before letting go. Shorter than folders take to spring open.
const REST: Duration = Duration::from_millis(140);
const MOVE_MIN: f64 = 240.0;
const MOVE_MAX: f64 = 800.0;

/// How long the way itself takes.
fn travel(from: (f64, f64), to: (f64, f64)) -> Duration {
    let far = (to.0 - from.0).hypot(to.1 - from.1);
    Duration::from_millis((200.0 + far * 0.5).clamp(MOVE_MIN, MOVE_MAX) as u64)
}
/// Slow, fast, slow: how much of the way is done at `t` from 0 to 1.
fn ease(t: f64) -> f64 {
    t * t * t * (10.0 + t * (6.0 * t - 15.0))
}
/// The whole drag, step by step. It is always over within about a second.
pub fn beats(from: (f64, f64), to: (f64, f64)) -> Vec<Beat> {
    let beat = |at, what, (x, y): (f64, f64)| Beat { at, what, x, y };
    let way = travel(from, to);
    let begin = AIM + HOLD;
    let steps = (way.as_millis() / STEP.as_millis()).max(1) as u32;
    let mut all = vec![beat(Duration::ZERO, What::Move, from), beat(AIM, What::Press, from)];
    for i in 1..=steps {
        let k = ease(i as f64 / steps as f64);
        let p = if i == steps { to } else { (from.0 + (to.0 - from.0) * k, from.1 + (to.1 - from.1) * k) };
        all.push(beat(begin + STEP * i, What::Drag, p));
    }
    // it stays there, and says so: some apps only look at the target when an event comes
    let there = begin + STEP * steps;
    all.push(beat(there + REST / 2, What::Drag, to));
    all.push(beat(there + REST, What::Release, to));
    all
}
/// Drags. The button never stays down: when something goes wrong on the way,
/// the thing is taken back to where it was and let go there.
pub fn perform(from: (f64, f64), to: (f64, f64), hand: &mut dyn Hand) -> Result<(), String> {
    let all = beats(from, to);
    let mut held = false;
    for (i, b) in all.iter().enumerate() {
        let late = hand.until(b.at);
        // When the computer was busy, go on from where the hand should be now
        // instead of rushing through the steps that were missed.
        if b.what == What::Drag && late > STEP * 2 && all.get(i + 1).is_some_and(|n| n.what == What::Drag) {
            continue;
        }
        // also when pressing says that it failed: it may be down all the same
        held |= b.what == What::Press;
        if let Err(e) = hand.put(b.what, b.x, b.y) {
            if held {
                let _ = hand.put(What::Drag, from.0, from.1);
                if hand.put(What::Release, from.0, from.1).is_err() {
                    let _ = hand.put(What::Release, from.0, from.1);
                }
            }
            return Err(e);
        }
    }
    Ok(())
}
/// Where to take hold of something: its middle, but for a wide row the picture
/// or name in it. Beside those a row is empty, and dragging there selects rows
/// instead of moving one. `inner`: what is in the row, in order.
pub fn hold_of(row: Rect, inner: &[Rect]) -> (f64, f64) {
    let wide = row.w > row.h * 4.0;
    let inside = |r: &&Rect| {
        let (x, y) = r.middle();
        r.w >= 4.0 && r.h >= 4.0 && r.w < row.w * 0.9 && x >= row.x && x <= row.x + row.w && y >= row.y && y <= row.y + row.h
    };
    inner.iter().find(inside).filter(|_| wide).unwrap_or(&row).middle()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        now: Duration,
        did: Vec<(What, f64, f64, Duration)>,
        /// this one fails
        breaks: Option<usize>,
        /// the computer is busy for so long, once, at that event
        busy: Option<(usize, Duration)>,
    }
    impl Hand for Fake {
        fn until(&mut self, at: Duration) -> Duration {
            self.now = self.now.max(at);
            self.now - at
        }
        fn put(&mut self, what: What, x: f64, y: f64) -> Result<(), String> {
            let n = self.did.len();
            self.did.push((what, x, y, self.now));
            if let Some((_, d)) = self.busy.filter(|b| b.0 == n) {
                self.now += d;
            }
            if self.breaks == Some(n) { Err("no mouse".into()) } else { Ok(()) }
        }
    }
    fn held_at_the_end(f: &Fake) -> bool {
        f.did.iter().fold(false, |held, d| match d.0 { What::Press => true, What::Release => false, _ => held })
    }

    #[test]
    fn it_presses_moves_in_small_timed_steps_and_lets_go_on_the_target() {
        for (from, to) in [((100.0, 100.0), (700.0, 420.0)), ((50.0, 50.0), (58.0, 50.0)), ((1900.0, 900.0), (-300.0, 20.0))] {
            let mut f = Fake::default();
            perform(from, to, &mut f).unwrap();
            assert_eq!((f.did[0].0, f.did[1].0), (What::Move, What::Press));
            assert_eq!(f.did.iter().filter(|d| d.0 == What::Press).count(), 1);
            let last = f.did.last().unwrap();
            assert_eq!((last.0, last.1, last.2), (What::Release, to.0, to.1));
            let far = (to.0 - from.0).hypot(to.1 - from.1);
            let steps: Vec<_> = f.did.iter().filter(|d| d.0 == What::Drag).collect();
            assert!(steps.len() >= 30, "{}", steps.len());
            for w in steps.windows(2) {
                assert!((w[1].1 - w[0].1).hypot(w[1].2 - w[0].2) <= (far * 0.07).max(4.0), "no jumps");
                assert!(w[1].3 > w[0].3, "time passes between two steps");
            }
            // it begins slowly, waits after pressing and rests before letting go
            assert!((steps[0].1 - from.0).hypot(steps[0].2 - from.1) < 3.0);
            assert!(steps[0].3 - f.did[1].3 >= HOLD);
            let there = steps.iter().find(|d| (d.1, d.2) == to).unwrap().3;
            assert!(last.3 - there >= REST);
            assert!(last.3 <= Duration::from_millis(1100), "{:?}", last.3);
        }
    }

    #[test]
    fn the_button_never_stays_down() {
        let whole = beats((10.0, 10.0), (400.0, 10.0)).len();
        for n in 0..whole {
            let mut f = Fake { breaks: Some(n), ..Default::default() };
            assert!(perform((10.0, 10.0), (400.0, 10.0), &mut f).is_err());
            assert!(!held_at_the_end(&f), "event {n}");
            if (2..whole).contains(&n) {
                let last = f.did.last().unwrap();
                assert_eq!((last.1, last.2), (10.0, 10.0), "dropped where it was, not half way");
            }
        }
    }

    #[test]
    fn a_busy_computer_does_not_make_it_rush() {
        let mut f = Fake { busy: Some((20, Duration::from_millis(200))), ..Default::default() };
        perform((0.0, 0.0), (900.0, 0.0), &mut f).unwrap();
        let at_once = f.did.windows(2).filter(|w| w[0].3 == w[1].3).count();
        assert!(at_once <= 3, "{at_once} events at the same moment");
        assert_eq!(f.did.last().map(|d| (d.0, d.1)), Some((What::Release, 900.0)));
        // even when it stands still for longer than the whole drag
        let mut f = Fake { busy: Some((3, Duration::from_secs(5))), ..Default::default() };
        perform((0.0, 0.0), (900.0, 0.0), &mut f).unwrap();
        let end: Vec<_> = f.did.iter().rev().take(2).map(|d| (d.0, d.1)).collect();
        assert_eq!(end, [(What::Release, 900.0), (What::Drag, 900.0)]);
    }

    #[test]
    fn a_wide_row_is_held_by_what_is_in_it() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        let row = r(0.0, 100.0, 600.0, 20.0);
        assert_eq!(hold_of(row, &[r(0.0, 100.0, 600.0, 20.0), r(20.0, 102.0, 16.0, 16.0), r(40.0, 102.0, 90.0, 16.0)]), (28.0, 110.0));
        assert_eq!(hold_of(row, &[]), (300.0, 110.0));
        assert_eq!(hold_of(row, &[r(20.0, 300.0, 16.0, 16.0)]), (300.0, 110.0), "that is somewhere else");
        let icon = r(0.0, 0.0, 80.0, 90.0);
        assert_eq!(hold_of(icon, &[r(0.0, 0.0, 20.0, 20.0)]), (40.0, 45.0));
    }
}
