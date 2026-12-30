//! Monotonic time that stands still while the computer sleeps.
//!
//! `Instant` goes on during sleep and hibernation. A laptop that wakes up in the morning would
//! then drop every detached card and call every other one stale before a job could report again.

use std::time::Duration;

use windows::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTimePrecise;

/// Time since the system started, without the time it was asleep.
pub fn now() -> Duration {
    // SAFETY: the function has no preconditions.
    let ticks = unsafe { QueryUnbiasedInterruptTimePrecise() };
    // One tick is 100 ns.
    Duration::new(ticks / 10_000_000, (ticks % 10_000_000) as u32 * 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_forward_at_the_normal_speed() {
        let start = now();
        std::thread::sleep(Duration::from_millis(200));
        let passed = now() - start;
        assert!(passed >= Duration::from_millis(150), "{passed:?}");
        assert!(passed < Duration::from_secs(5), "{passed:?}");
    }
}
