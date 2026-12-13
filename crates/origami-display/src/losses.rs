//! How often a view's GPU may be rebuilt before it is given up on.

use std::time::{Duration, Instant};

/// Device losses in the last minute: past the limit a failing GPU is not
/// rebuilt again, since each rebuild would only lose it once more.
#[derive(Default)]
pub struct Losses(Vec<Instant>);

impl Losses {
    const LIMIT: usize = 3;
    const WINDOW: Duration = Duration::from_secs(60);

    /// Note a loss at `now`; false when it is the one that reaches the limit.
    pub fn note(&mut self, now: Instant) -> bool {
        self.0.retain(|t| now.duration_since(*t) < Self::WINDOW);
        self.0.push(now);
        self.0.len() < Self::LIMIT
    }
}

#[cfg(test)]
mod tests {
    use super::Losses;
    use std::time::{Duration, Instant};

    #[test]
    fn the_third_loss_within_a_minute_is_the_one_that_stops_the_rebuilding() {
        let (mut l, t0) = (Losses::default(), Instant::now());
        assert!(l.note(t0));
        assert!(l.note(t0 + Duration::from_secs(20)));
        assert!(!l.note(t0 + Duration::from_secs(40)));
    }

    #[test]
    fn losses_a_minute_apart_never_reach_the_limit() {
        let (mut l, t0) = (Losses::default(), Instant::now());
        for i in 0..10 {
            assert!(l.note(t0 + Duration::from_secs(61 * i)), "{i}");
        }
    }
}
