//! Presentation pacing for the standalone player. Game clocks use elapsed time.

use roblox_editor_core::mech::NEXA_PREVIEW_FPS;
use roblox_editor_core::time::{Duration, Instant};

fn period() -> Duration {
    static PERIOD: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();
    *PERIOD.get_or_init(|| {
        let fps = std::env::var("NEXA_PREVIEW_CAP").ok()
            .and_then(|s| s.parse::<u32>().ok()).unwrap_or(NEXA_PREVIEW_FPS);
        if fps == 0 { Duration::ZERO } else { Duration::from_nanos(1_000_000_000_u64.div_ceil(fps.into())) }
    })
}

#[derive(Default)]
pub(super) struct FramePacer {
    next: Option<Instant>,
}

impl FramePacer {
    pub(super) fn remaining(&self, now: Instant) -> Duration {
        self.next
            .map_or(Duration::ZERO, |due| due.saturating_duration_since(now))
    }

    fn advance(&mut self, now: Instant) {
        // Maintain phase through timer jitter. Drop missed slots after a
        // slow render, vsync wait or idle period instead of replaying them.
        let next = self.next.map(|due| due + period());
        self.next = Some(next.filter(|&due| due > now).unwrap_or(now + period()));
    }

    pub(super) fn begin(&mut self) -> Duration {
        let start = Instant::now();
        let remaining = self.remaining(start);
        if remaining.is_zero() {
            self.advance(start);
            return Duration::ZERO;
        }
        // Input, resizing and immediate repaint requests can beat the
        // scheduled wakeup. Sleep only for the remainder of this slot.
        std::thread::sleep(remaining);
        let now = Instant::now();
        self.advance(now);
        now.duration_since(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_early_redraws_without_accumulating_timer_error() {
        let mut pacer = FramePacer::default();
        let start = Instant::now();
        assert_eq!(pacer.remaining(start), Duration::ZERO);
        pacer.advance(start);
        let mut now = start;
        for i in 1..=240 {
            now += Duration::from_millis(1);
            now += pacer.remaining(now);
            assert_eq!(now, start + period() * i);
            now += Duration::from_micros(75);
            pacer.advance(now);
        }
        assert!(now.duration_since(start) >= Duration::from_secs(1));
        assert!(now.duration_since(start) < Duration::from_millis(1001));
    }

    #[test]
    fn slower_displays_and_resuming_after_idle_never_wait_for_an_extra_frame() {
        for hz in [60, 120, 144, 165] {
            let mut pacer = FramePacer::default();
            let mut now = Instant::now();
            for _ in 0..hz {
                assert!(pacer.remaining(now).is_zero());
                pacer.advance(now);
                now += Duration::from_secs(1) / hz;
            }
            now += Duration::from_secs(60);
            assert!(pacer.remaining(now).is_zero());
            pacer.advance(now);
            assert_eq!(pacer.remaining(now), period());
        }
    }
}
