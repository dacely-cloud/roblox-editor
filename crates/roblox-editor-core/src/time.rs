//! Cross-platform monotonic and wall-clock time types.
//!
//! On native targets these re-export `std::time`. On `wasm32-unknown-unknown`,
//! `std::time::Instant::now()` panics at runtime, so this module re-exports
//! `web_time` (backed by `performance.now()` and `Date.now()`).

#[cfg(not(target_arch = "wasm32"))]
pub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_arch = "wasm32")]
pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Nanoseconds the game has stood still so far.
static STOOD: AtomicU64 = AtomicU64::new(0);
/// Since when it stands still, and when it last went on.
static PAUSE: Mutex<Pause> = Mutex::new(Pause { since: None, went_on: None });

struct Pause {
    since: Option<Instant>,
    went_on: Option<Instant>,
}

/// The game stands still from now on, or goes on. Its own steps do not count
/// that time by themselves; `stood_still` tells the clocks that would. It stood
/// still for `already` before anybody could say so. That comes from another
/// worker's clock, so it counts only as far as this one can bear it out: not
/// from before this memory lived, nor from before the game last went on.
pub fn stand_still(on: bool, already: Duration) {
    let mut pause = PAUSE.lock().unwrap_or_else(|e| e.into_inner());
    match (on, pause.since) {
        (true, None) => {
            let now = Instant::now();
            let since = now.checked_sub(already).unwrap_or(now);
            pause.since = Some(pause.went_on.map_or(since, |went_on| since.max(went_on)));
        }
        (false, Some(at)) => {
            let now = Instant::now();
            STOOD.fetch_add(now.duration_since(at).as_nanos() as u64, Ordering::Relaxed);
            *pause = Pause { since: None, went_on: Some(now) };
        }
        _ => {}
    }
}

/// How long the game has stood still before now, up to its last going on.
pub fn stood_still() -> Duration {
    Duration::from_nanos(STOOD.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_still_counts_once() {
        let before = stood_still();
        let began = Instant::now();
        std::thread::sleep(Duration::from_millis(5));
        let game = crate::sim_clock::now();
        stand_still(true, Duration::from_millis(5));
        stand_still(true, Duration::ZERO);
        std::thread::sleep(Duration::from_millis(20));
        stand_still(false, Duration::ZERO);
        stand_still(false, Duration::ZERO);
        let stood = stood_still() - before;
        assert!(stood >= Duration::from_millis(25) && stood <= began.elapsed());
        // What waits by the game's clock has not waited meanwhile.
        assert!(crate::sim_clock::since(game) + stood <= began.elapsed());
        // Another worker's clock may claim more than can be.
        for claim in [Duration::MAX, began.elapsed()] {
            let (before, on) = (stood_still(), Instant::now());
            stand_still(true, claim);
            stand_still(false, Duration::ZERO);
            assert!(stood_still() - before <= on.elapsed() + stood);
        }
        assert!(stood_still() - before <= began.elapsed());
    }

    #[test]
    fn instant_is_monotonic() {
        let a = Instant::now();
        let b = Instant::now();
        assert!(b >= a);
    }

    #[test]
    fn system_time_after_unix_epoch() {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock should be after UNIX_EPOCH");
        assert!(elapsed.as_secs() > 0);
    }
}
