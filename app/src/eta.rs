//! Remaining time from the recent rate of progress. Pure: the caller passes the time.

use std::collections::VecDeque;
use std::time::Duration;

const MIN_KEPT_SAMPLES: usize = 4;
const WINDOW: Duration = Duration::from_secs(120);
/// Reports that come faster than this share one sample, so the samples always cover the window
/// and there are never many of them.
const SAMPLE_SPACING: Duration = Duration::from_secs(4);
const MIN_CHANGES: u32 = 3;
const MIN_SPAN: Duration = Duration::from_secs(5);
const MAX_SECONDS: f64 = 24.0 * 60.0 * 60.0;

/// The shown value follows a new estimate only when it differs by more than both of these.
const START_RATIO: f64 = 0.15;
const START_SECONDS: f64 = 3.0;
/// A correction that has started goes on until the difference is this small.
const STOP_RATIO: f64 = 0.05;
/// Time constant of a correction.
const BLEND_SECONDS: f64 = 4.0;

#[derive(Debug, Clone, Copy)]
struct Sample {
    at: Duration,
    fraction: f64,
    /// The longest silence between two reports since the previous sample.
    silence: Duration,
}

#[derive(Debug, Clone, Copy)]
struct Shown {
    at: Duration,
    seconds: f64,
    correcting: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Eta {
    samples: VecDeque<Sample>,
    changes: u32,
    shown: Option<Shown>,
}

impl Eta {
    /// Forgets everything: a new phase of the job starts.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn record(&mut self, now: Duration, fraction: f64) {
        match self.samples.back() {
            Some(last) if fraction == last.fraction => return,
            Some(last) if fraction < last.fraction => self.reset(),
            Some(_) => self.changes = self.changes.saturating_add(1),
            None => {}
        }
        let mut sample = Sample {
            at: now,
            fraction,
            silence: self
                .samples
                .back()
                .map_or(Duration::ZERO, |last| now.saturating_sub(last.at)),
        };
        // The newest sample moves along until it is far enough from the one before it.
        if let [.., before, last] = self.samples.make_contiguous()
            && last.at.saturating_sub(before.at) < SAMPLE_SPACING
        {
            sample.silence = sample.silence.max(last.silence);
            *last = sample;
        } else {
            self.samples.push_back(sample);
        }
        while self.samples.len() > MIN_KEPT_SAMPLES
            && now.saturating_sub(self.samples[0].at) > WINDOW
        {
            self.samples.pop_front();
        }
    }

    /// Unsmoothed estimate in seconds.
    fn estimate(&self, now: Duration) -> Option<f64> {
        let (first, last) = (self.samples.front()?, self.samples.back()?);
        let done = last.fraction - first.fraction;
        if self.changes < MIN_CHANGES
            || now.saturating_sub(first.at) < MIN_SPAN
            || done <= 0.0
            || last.fraction >= 1.0
        {
            return None;
        }
        // Between two reports there is nothing new to learn. Only a silence that is longer than
        // the longest recent one counts as a stall and lowers the rate.
        let silence = now.saturating_sub(last.at).as_secs_f64();
        let usual = self
            .samples
            .iter()
            .skip(1)
            .map(|s| s.silence)
            .max()
            .unwrap_or_default()
            .as_secs_f64();
        let expected = silence.min(usual);
        let span = last.at.saturating_sub(first.at).as_secs_f64() + (silence - expected);
        let seconds = (1.0 - last.fraction) * span / done - expected;
        Some(seconds.max(0.0))
    }

    /// The value for the card: it counts down with time and never jumps, and it is rounded.
    pub fn display(&mut self, now: Duration) -> Option<u64> {
        let Some(target) = self.estimate(now) else {
            self.shown = None;
            return None;
        };
        let mut shown = match self.shown {
            None => Shown {
                at: now,
                seconds: target,
                correcting: false,
            },
            Some(old) => {
                let passed = now.saturating_sub(old.at).as_secs_f64();
                let counted = (old.seconds - passed).max(0.0);
                let gap = (target - counted).abs();
                let limit = if old.correcting {
                    STOP_RATIO
                } else {
                    START_RATIO
                };
                let correcting = gap > limit * counted && (old.correcting || gap > START_SECONDS);
                let share = if correcting {
                    1.0 - (-passed / BLEND_SECONDS).exp()
                } else {
                    0.0
                };
                Shown {
                    at: now,
                    seconds: counted + (target - counted) * share,
                    correcting,
                }
            }
        };
        if !shown.seconds.is_finite() {
            shown.seconds = target;
        }
        self.shown = Some(shown);
        (shown.seconds <= MAX_SECONDS).then(|| round(shown.seconds))
    }
}

fn round(seconds: f64) -> u64 {
    let step = if seconds < 60.0 {
        5.0
    } else if seconds < 300.0 {
        10.0
    } else {
        60.0
    };
    ((seconds / step).round() * step).max(5.0) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    /// Feeds `fraction(second)` every `every` seconds and collects the display of each second.
    fn run(
        eta: &mut Eta,
        seconds: std::ops::RangeInclusive<u64>,
        every: u64,
        fraction: impl Fn(u64) -> f64,
    ) -> Vec<Option<u64>> {
        seconds
            .map(|s| {
                if s % every == 0 {
                    eta.record(secs(s), fraction(s));
                }
                eta.display(secs(s))
            })
            .collect()
    }

    #[test]
    fn waits_for_enough_data() {
        let mut eta = Eta::default();
        let shown = run(&mut eta, 0..=10, 1, |s| s as f64 / 100.0);
        assert!(shown[..5].iter().all(Option::is_none), "{shown:?}");
        assert_eq!(shown[5], Some(100));

        // Enough time, but only two changes.
        let mut eta = Eta::default();
        for (s, f) in [(0, 0.0), (10, 0.1), (20, 0.2), (21, 0.2)] {
            eta.record(secs(s), f);
        }
        assert_eq!(eta.display(secs(30)), None);
        eta.record(secs(30), 0.3);
        assert_eq!(eta.display(secs(30)), Some(70));
    }

    #[test]
    fn steady_progress_counts_down_exactly() {
        let mut eta = Eta::default();
        let total = 1_000;
        let shown = run(&mut eta, 0..=990, 10, |s| s as f64 / total as f64);
        for (s, value) in shown.iter().enumerate().skip(30) {
            assert_eq!(*value, Some(round((total - s) as f64)), "second {s}");
        }
    }

    #[test]
    fn slow_steps_do_not_wobble_between_two_reports() {
        let mut eta = Eta::default();
        let shown = run(&mut eta, 0..=2_000, 60, |s| (s / 60) as f64 / 40.0);
        let values: Vec<u64> = shown.into_iter().skip(180).map(Option::unwrap).collect();
        assert!(values.is_sorted_by(|a, b| a >= b), "{values:?}");
    }

    #[test]
    fn a_stall_makes_it_longer() {
        let mut eta = Eta::default();
        run(&mut eta, 0..=30, 1, |s| s as f64 / 100.0);
        let before = eta.display(secs(30)).unwrap();
        let shown: Vec<u64> = (31..=120).map(|s| eta.display(secs(s)).unwrap()).collect();
        assert_eq!(before, 70);
        assert!(*shown.last().unwrap() > 200, "{shown:?}");
        // It must not first run down to nothing.
        assert!(*shown.iter().min().unwrap() >= 60, "{shown:?}");
    }

    #[test]
    fn follows_an_accelerating_job_without_a_jump() {
        let mut eta = Eta::default();
        run(&mut eta, 0..=60, 1, |s| s as f64 / 1_000.0);
        // Until the window has only the new rate.
        let shown = run(&mut eta, 61..=185, 1, |s| 0.06 + (s - 60) as f64 / 200.0);
        let values: Vec<f64> = shown.into_iter().map(|v| v.unwrap() as f64).collect();
        for pair in values.windows(2) {
            assert!((pair[0] - pair[1]).abs() <= 0.3 * pair[0], "{values:?}");
        }
        let real = (1.0 - 0.685) * 200.0;
        let last = *values.last().unwrap();
        assert!((last - real).abs() < 0.2 * real, "{last} {real}");
    }

    /// Reports `per_second` times a second for `seconds`, and gives the display after each report.
    fn run_fast(
        eta: &mut Eta,
        per_second: u32,
        seconds: u32,
        fraction: impl Fn(f64) -> f64,
    ) -> Vec<(f64, Option<u64>)> {
        (0..=seconds * per_second)
            .map(|i| {
                let at = secs(i.into()) / per_second;
                eta.record(at, fraction(at.as_secs_f64()));
                (at.as_secs_f64(), eta.display(at))
            })
            .collect()
    }

    #[test]
    fn fast_reports_get_the_first_estimate_on_time() {
        for per_second in [5, 20] {
            let mut eta = Eta::default();
            let shown = run_fast(&mut eta, per_second, 60, |s| s / 100.0);
            for (at, value) in shown {
                assert_eq!(value.is_some(), at >= 5.0, "{per_second}/s at {at}");
                if let Some(value) = value {
                    assert!((value as f64 - (100.0 - at)).abs() <= 5.5, "{at}: {value}");
                }
            }
            assert!(eta.samples.len() <= 16, "{}", eta.samples.len());
        }
    }

    #[test]
    fn fast_reports_with_a_changing_rate_stay_calm() {
        // Ten seconds fast, ten seconds at a third of that speed: 0.1 % per second on average.
        let progress = |s: f64| {
            let (rounds, rest) = ((s / 20.0).floor(), s % 20.0);
            let units = rounds * 20.0 + rest.min(10.0) * 1.5 + (rest - 10.0).max(0.0) * 0.5;
            units / 1_000.0
        };
        for per_second in [5, 20] {
            let mut eta = Eta::default();
            let shown = run_fast(&mut eta, per_second, 600, progress);
            let settled: Vec<(f64, f64)> = shown
                .into_iter()
                .filter(|(at, _)| *at >= 60.0)
                .map(|(at, value)| (at, value.unwrap() as f64))
                .collect();
            for (at, value) in &settled {
                let real = 1_000.0 - at;
                assert!((value - real).abs() <= 0.2 * real, "{at}: {value} {real}");
            }
            let rises = settled.windows(2).filter(|w| w[1].1 > w[0].1).count();
            assert!(rises <= 2, "{per_second}/s: {rises}");
        }
    }

    #[test]
    fn a_stall_after_fast_reports_does_not_count_down() {
        let mut eta = Eta::default();
        run_fast(&mut eta, 5, 40, |s| s / 100.0);
        let shown: Vec<u64> = (41..=80).map(|s| eta.display(secs(s)).unwrap()).collect();
        assert!(*shown.iter().min().unwrap() >= 55, "{shown:?}");
        assert!(*shown.last().unwrap() >= 90, "{shown:?}");
    }

    #[test]
    fn noise_does_not_reach_the_display() {
        let mut eta = Eta::default();
        let mut done = 0.0;
        let mut changes = 0;
        let mut last = None;
        for s in 0..=300u64 {
            // Steps of 0.5 to 1.5 permille with a fixed pattern.
            done += (0.5 + (s * 7 % 11) as f64 / 10.0) / 1_000.0;
            eta.record(secs(s), done);
            let shown = eta.display(secs(s));
            if s > 30 {
                let (now, before) = (shown.unwrap(), last.unwrap());
                changes += u32::from(now != before);
                assert!(now.abs_diff(before) <= 60, "{before} -> {now}");
            }
            last = shown;
        }
        // 270 seconds of a countdown in whole minutes.
        assert!(changes <= 10, "{changes}");
    }

    #[test]
    fn progress_that_goes_back_starts_again() {
        let mut eta = Eta::default();
        run(&mut eta, 0..=50, 1, |s| s as f64 / 100.0);
        eta.record(secs(51), 0.1);
        assert_eq!(eta.display(secs(51)), None);
        let shown = run(&mut eta, 52..=60, 1, |s| 0.1 + (s - 51) as f64 / 1_000.0);
        assert!(shown.last().unwrap().unwrap() > 600, "{shown:?}");
    }

    #[test]
    fn hides_useless_values() {
        let mut eta = Eta::default();
        for s in 0..10 {
            eta.record(secs(s), s as f64 * 1e-7);
        }
        assert_eq!(eta.display(secs(10)), None);

        let mut eta = Eta::default();
        for s in 0..=10 {
            eta.record(secs(s), s as f64 / 10.0);
        }
        assert_eq!(eta.display(secs(10)), None);
    }

    #[test]
    fn rounds_for_people() {
        for (seconds, shown) in [
            (0.0, 5),
            (7.6, 10),
            (58.0, 60),
            (64.0, 60),
            (66.0, 70),
            (299.0, 300),
            (329.0, 300),
            (331.0, 360),
        ] {
            assert_eq!(round(seconds), shown, "{seconds}");
        }
    }
}
