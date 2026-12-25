//! When to restart a crashed component and when to give up.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const WINDOW: Duration = Duration::from_secs(30);
/// More crashes than this within `WINDOW` is a crash loop.
const MAX_CRASHES: usize = 5;
const FIRST_DELAY: Duration = Duration::from_millis(250);

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    RestartAfter(Duration),
    GiveUp,
}

#[derive(Default)]
pub struct RestartPolicy {
    crashes: VecDeque<Instant>,
}

impl RestartPolicy {
    pub fn on_crash(&mut self, now: Instant) -> Decision {
        self.crashes.push_back(now);
        let recent = self.recent(now);
        if recent > MAX_CRASHES {
            return Decision::GiveUp;
        }
        Decision::RestartAfter(FIRST_DELAY * (1 << (recent - 1)))
    }

    /// Crashes within the window that ends at `now`.
    pub fn recent(&mut self, now: Instant) -> usize {
        while self.crashes.front().is_some_and(|&crash| now.duration_since(crash) > WINDOW) {
            self.crashes.pop_front();
        }
        self.crashes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instant_crashes_back_off_then_give_up() {
        let mut policy = RestartPolicy::default();
        let mut now = Instant::now();
        for expected in [250, 500, 1000, 2000, 4000] {
            let delay = Duration::from_millis(expected);
            assert_eq!(policy.on_crash(now), Decision::RestartAfter(delay));
            now += delay;
        }
        assert_eq!(policy.on_crash(now), Decision::GiveUp);
    }

    #[test]
    fn rare_crashes_never_give_up() {
        let mut policy = RestartPolicy::default();
        let mut now = Instant::now();
        for _ in 0..50 {
            assert_eq!(policy.on_crash(now), Decision::RestartAfter(FIRST_DELAY));
            now += WINDOW + Duration::from_secs(1);
        }
    }
}
