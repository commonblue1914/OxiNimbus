//! Stops asking something that is down, for a while.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub(super) struct Breaker {
    pause: Duration,
    /// Nothing is let through before this instant.
    until: Mutex<Option<Instant>>,
}

impl Breaker {
    pub fn new(pause: Duration) -> Self {
        Self {
            pause,
            until: Mutex::new(None),
        }
    }

    fn until(&self) -> MutexGuard<'_, Option<Instant>> {
        self.until.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn lets_through(&self) -> bool {
        let mut until = self.until();
        match *until {
            Some(t) if Instant::now() < t => false,
            _ => {
                *until = None;
                true
            }
        }
    }

    /// It did not work: pause. `true` for the first failure of a pause, so
    /// that it is logged once and not for every file.
    pub fn trip(&self) -> bool {
        let mut until = self.until();
        let first = until.is_none();
        *until = Some(Instant::now() + self.pause);
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tripped_breaker_opens_again_after_the_pause() {
        let breaker = Breaker::new(Duration::from_millis(30));
        assert!(breaker.lets_through());
        assert!(breaker.trip());
        assert!(!breaker.trip(), "logged once per pause");
        assert!(!breaker.lets_through());
        std::thread::sleep(Duration::from_millis(40));
        assert!(breaker.lets_through());
        assert!(breaker.trip());
    }
}
