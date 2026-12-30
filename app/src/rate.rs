//! Rate limits. Pure: the caller passes the time.

use std::collections::VecDeque;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct TokenBucket {
    per_second: f64,
    capacity: f64,
    tokens: f64,
    updated: Duration,
}

impl TokenBucket {
    /// Starts full.
    pub fn new(per_second: u32, burst: u32, now: Duration) -> Self {
        Self {
            per_second: per_second.into(),
            capacity: burst.into(),
            tokens: burst.into(),
            updated: now,
        }
    }

    /// Takes one token. Returns false when none is left.
    pub fn take(&mut self, now: Duration) -> bool {
        let passed = now.saturating_sub(self.updated).as_secs_f64();
        self.updated = self.updated.max(now);
        self.tokens = (self.tokens + passed * self.per_second).min(self.capacity);
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

/// At most `max` events in any window of the given length.
#[derive(Debug, Clone)]
pub struct SlidingWindow {
    max: usize,
    window: Duration,
    events: VecDeque<Duration>,
}

impl SlidingWindow {
    pub fn new(max: usize, window: Duration) -> Self {
        Self {
            max,
            window,
            events: VecDeque::with_capacity(max),
        }
    }

    /// Records an event, or returns how long to wait until the next one is allowed.
    pub fn take(&mut self, now: Duration) -> Result<(), Duration> {
        while let Some(&oldest) = self.events.front() {
            let age = now.saturating_sub(oldest);
            if age >= self.window {
                self.events.pop_front();
            } else if self.events.len() >= self.max {
                return Err(self.window - age);
            } else {
                break;
            }
        }
        self.events.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn bucket_allows_a_burst_and_then_the_steady_rate() {
        let mut bucket = TokenBucket::new(50, 100, ms(0));
        assert_eq!((0..150).filter(|_| bucket.take(ms(0))).count(), 100);
        assert!(!bucket.take(ms(10)));
        assert!(bucket.take(ms(20)));
        assert!(!bucket.take(ms(20)));
        assert_eq!((0..100).filter(|_| bucket.take(ms(1020))).count(), 50);
        // A long pause never saves up more than one burst.
        assert_eq!((0..500).filter(|_| bucket.take(ms(900_000))).count(), 100);
    }

    #[test]
    fn bucket_survives_a_clock_that_goes_back() {
        let mut bucket = TokenBucket::new(1, 1, ms(5_000));
        assert!(bucket.take(ms(5_000)));
        assert!(!bucket.take(ms(1_000)));
        assert!(!bucket.take(ms(5_500)));
        assert!(bucket.take(ms(6_000)));
    }

    #[test]
    fn window_reports_the_waiting_time() {
        let mut window = SlidingWindow::new(2, ms(10_000));
        assert_eq!(window.take(ms(0)), Ok(()));
        assert_eq!(window.take(ms(4_000)), Ok(()));
        assert_eq!(window.take(ms(6_000)), Err(ms(4_000)));
        assert_eq!(window.take(ms(10_000)), Ok(()));
        assert_eq!(window.take(ms(10_001)), Err(ms(3_999)));
    }
}
