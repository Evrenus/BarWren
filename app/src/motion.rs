//! How the bars move. Pure: the window code asks where a bar is and when to look again.
//!
//! The app moves the bars itself, at 60 frames in a second. The Windows compositor could do it
//! alone, but only at the full rate of the screen. At 300 Hz that costs a quarter of a CPU core
//! for as long as a job runs. Nothing is drawn while no bar moves.

use std::f32::consts::PI;
use std::time::Duration;

pub const FRAME: Duration = Duration::from_nanos(1_000_000_000 / 60);
/// The bar of unknown progress crosses the card, then it rests.
const SWEEP: Duration = Duration::from_millis(1_400);
const REST: Duration = Duration::from_millis(1_100);
/// The length of that bar as a share of the track.
pub const RUNNER: f32 = 1.0 / 3.0;
/// A measured bar arrives when about the next value does, so it never stops in between.
const SHORTEST: Duration = Duration::from_millis(200);
const LONGEST: Duration = Duration::from_millis(1_000);

/// Where the left edge of the runner is, as a share of the track, and how long that stays true.
/// It goes from outside the left edge to outside the right edge, slowly at both ends.
///
/// `time` is the same for all cards, so their bars move together.
pub fn runner(time: Duration) -> (f32, Duration) {
    let period = SWEEP + REST;
    let nanos = time.as_nanos() % period.as_nanos();
    let time = Duration::from_nanos(nanos as u64);
    if time >= SWEEP {
        return (1.0, period - time);
    }
    let share = time.as_secs_f32() / SWEEP.as_secs_f32();
    let eased = (1.0 - (PI * share).cos()) / 2.0;
    (eased * (1.0 + RUNNER) - RUNNER, FRAME)
}

/// The filled part of a measured bar on its way to a new value.
#[derive(Debug, Clone, Copy)]
pub struct Fill {
    from: f32,
    to: f32,
    start: Duration,
    length: Duration,
}

impl Fill {
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: Duration::ZERO,
            length: Duration::ZERO,
        }
    }

    pub fn move_to(&mut self, value: f32, now: Duration) {
        if value == self.to {
            return;
        }
        let since = now.saturating_sub(self.start);
        *self = Self {
            from: self.value(now),
            to: value,
            start: now,
            length: since.clamp(SHORTEST, LONGEST),
        };
    }

    pub fn value(&self, now: Duration) -> f32 {
        let passed = now.saturating_sub(self.start);
        if passed >= self.length {
            return self.to;
        }
        let share = passed.as_secs_f32() / self.length.as_secs_f32();
        self.from + (self.to - self.from) * share
    }

    /// When the bar has moved so far that it looks different. `None`: it has arrived.
    pub fn next(&self, now: Duration, pixels: f32) -> Option<Duration> {
        if now.saturating_sub(self.start) >= self.length {
            return None;
        }
        // Pixels in a second. A slow bar needs fewer frames for the same smooth movement.
        let speed = (self.to - self.from).abs() * pixels / self.length.as_secs_f32();
        let quarter = Duration::from_secs_f32((0.25 / speed.max(0.25)).min(1.0));
        let left = self.start + self.length - now;
        Some(quarter.max(FRAME).min(left.max(FRAME)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn the_runner_crosses_the_track_and_rests_outside() {
        assert!((runner(ms(0)).0 + RUNNER).abs() < 1e-3);
        assert_eq!(runner(ms(700)).1, FRAME);
        assert_eq!(runner(ms(1_500)), (1.0, ms(1_000)));
        assert_eq!(runner(ms(2_500 + 700)), runner(ms(700)));
        let places: Vec<f32> = (0..1_400).map(|t| runner(ms(t)).0).collect();
        assert!(places.is_sorted());
    }

    #[test]
    fn a_fill_moves_evenly_and_arrives() {
        let mut fill = Fill::at(0.0);
        fill.move_to(0.5, ms(10_000));
        assert_eq!(fill.value(ms(10_000)), 0.0);
        assert!((fill.value(ms(10_500)) - 0.25).abs() < 1e-3);
        // Without a jump to the next value, in the time that has passed since the last one.
        fill.move_to(0.6, ms(10_500));
        assert!((fill.value(ms(10_500)) - 0.25).abs() < 1e-3);
        assert_eq!(fill.value(ms(11_000)), 0.6);
        assert_eq!(fill.next(ms(11_000), 400.0), None);
    }

    #[test]
    fn the_same_value_does_not_start_a_movement() {
        let mut fill = Fill::at(0.3);
        fill.move_to(0.3, ms(5_000));
        assert_eq!(fill.next(ms(5_000), 400.0), None);
    }

    #[test]
    fn a_slow_bar_needs_few_frames() {
        let mut fast = Fill::at(0.0);
        fast.move_to(1.0, ms(5_000));
        assert_eq!(fast.next(ms(5_000), 400.0), Some(FRAME));
        let mut slow = Fill::at(0.0);
        slow.move_to(0.001, ms(5_000));
        assert!(slow.next(ms(5_000), 400.0).unwrap() > ms(400));
    }

    #[test]
    fn never_asks_for_more_than_60_frames_in_a_second() {
        let mut fill = Fill::at(0.0);
        fill.move_to(1.0, ms(5_000));
        for time in 5_000..6_000 {
            assert!(fill.next(ms(time), 1e6).unwrap() >= FRAME);
        }
        for time in 0..2_500 {
            assert!(runner(ms(time)).1 >= ms(1).min(FRAME));
        }
    }
}
