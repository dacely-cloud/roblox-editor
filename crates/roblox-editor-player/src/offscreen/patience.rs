//! How long a picture waits for what is still loading: as long as something
//! arrives, and `QUIET` after the last arrival.
use std::time::{Duration, Instant};

/// Our choice: the longest single decode of a busy virtual machine, with room.
const QUIET: Duration = Duration::from_secs(30);

/// The wait for `Game::loading_left`.
#[derive(Default)]
pub struct Patience {
    /// What was left when something last arrived, and when that was.
    last: Option<([usize; 9], Instant)>,
    over: bool,
}

impl Patience {
    /// Whether the picture still waits for what is `left`.
    pub fn waits(&mut self, left: Option<[usize; 9]>) -> bool {
        let Some(left) = left else {
            *self = Self::default();
            return false;
        };
        match self.last {
            Some((seen, since)) if seen == left => self.over |= since.elapsed() > QUIET,
            // (what was given up stays given up until something moves)
            _ => *self = Self { last: Some((left, Instant::now())), over: false },
        }
        !self.over
    }

    /// Nothing arrived for too long: the picture is taken without the rest.
    pub fn gave_up(&self) -> bool {
        self.over
    }

    /// Lets the quiet time pass (tests).
    pub fn expire(&mut self) {
        if let Some((_, since)) = &mut self.last {
            *since = Instant::now().checked_sub(QUIET * 2).expect("a clock older than a minute");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Patience;

    #[test]
    fn waits_while_something_arrives_and_not_after() {
        let mut patience = Patience::default();
        assert!(!patience.waits(None));
        for left in (1..5).rev() {
            assert!(patience.waits(Some([left; 9])));
            // (long ago, but something else is left now)
            patience.expire();
        }
        assert!(!patience.waits(Some([1; 9])) && patience.gave_up());
        assert!(!patience.waits(Some([1; 9])), "it stays given up");
        assert!(patience.waits(Some([0; 9])), "something arrived after all");
        assert!(!patience.waits(None) && !patience.gave_up());
    }
}
