//! Keep a busy canvas from blocking the page. A long queue callback can be a
//! late notification rather than slow drawing. Check the page's own animation
//! clock before serializing scene, canvas and next picture.
use crate::drawing_time::DrawingTime;
use roblox_editor_core::mech::{PREVIEW_BLOCKED_REFRESHES, PREVIEW_QUEUE_MS};
use std::collections::VecDeque;

/// How many of the last pictures and refreshes count. One picture may take longer
/// where the others make up for it, and a page that was busy misses a refresh.
const KEPT: usize = 8;

/// Times are milliseconds on one steady clock, except the page's in `refreshed`.
#[derive(Default)]
pub struct KeepingUp {
    drawing: DrawingTime,
    /// The last picture was drawn apart. Only then does the page hear every
    /// refresh: one that waits for the canvas gets as few as there are pictures.
    apart: bool,
    refreshed: Option<(f64, bool)>,
    /// Consecutive missed page deadlines with direct presentation.
    blocked: usize,
    /// Pictures kept off the canvas since the last direct attempt.
    deferred: usize,
    /// The time from one refresh to the next while the page was free.
    refreshes: VecDeque<f64>,
    /// How long the GPU drew each picture.
    pictures: VecDeque<f64>,
}

fn keep(times: &mut VecDeque<f64>, time: f64) {
    if times.len() == KEPT {
        times.pop_front();
    }
    times.push_back(time);
}

impl KeepingUp {
    pub fn refreshed(&mut self, at: f64) {
        let Some((last, apart)) = self.refreshed.replace((at, self.apart)) else { return };
        if apart != self.apart || at <= last {
            return;
        }
        let gap = at - last;
        if apart {
            keep(&mut self.refreshes, gap);
        } else if let Some(refresh) = self.refresh() {
            // At high refresh rates a missed refresh alone still leaves the
            // page responsive. Only count gaps outside the queue budget too.
            if gap > PREVIEW_QUEUE_MS as f64 && (gap / refresh).round() > 1.0 {
                self.blocked = self.blocked.saturating_add(1);
            } else {
                self.blocked = 0;
            }
        }
    }

    /// A task that can take long begins. Until it ends, the GPU cannot report.
    /// `told`: it would have by now. One that has to be asked can be finished unheard.
    pub fn task(&mut self, now: f64, told: bool) {
        if told {
            self.drawing.task(now);
        }
    }

    pub fn ended(&mut self, now: f64) {
        self.drawing.ended(now);
    }

    /// A picture was handed over.
    pub fn sent(&mut self, now: f64, apart: bool) {
        self.drawing.sent(now);
        if apart {
            self.deferred = self.deferred.saturating_add(1);
        } else if self.apart {
            self.deferred = 0;
            self.blocked = 0;
        }
        self.apart = apart;
    }

    /// The GPU was asked. Whether it still has a picture to finish.
    pub fn drawing(&mut self, now: f64) -> bool {
        self.drawing.unfinished(now);
        self.drawing.waiting() > 0
    }

    /// The oldest picture is finished. `told`: the GPU said so by itself.
    pub fn finished(&mut self, now: f64, told: bool) {
        self.drawing.finished(now, told);
        if let Some(took) = self.drawing.last() {
            keep(&mut self.pictures, took.least.into());
        }
    }

    fn refresh(&self) -> Option<f64> {
        self.refreshes.iter().copied().reduce(f64::min)
    }

    /// Whether a completion takes longer than a refresh. Until both are known, yes.
    fn late(&self) -> bool {
        self.refresh().is_none_or(|refresh| {
            self.pictures.is_empty() || self.pictures.iter().sum::<f64>() > refresh * self.pictures.len() as f64
        })
    }

    /// Start with a free page to measure its refresh rate. Once playing,
    /// keep overlapping pictures unless both the page and graphics fall
    /// behind. After a window of separate scenes, try presenting directly
    /// again even if the browser still reports completions late. The frame
    /// queue remains bounded in both modes.
    pub fn defer_canvas(&self) -> bool {
        self.refreshes.is_empty()
            || (self.blocked >= PREVIEW_BLOCKED_REFRESHES && self.deferred < KEPT && self.late())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page hears a refresh every 8 ms while pictures are drawn apart. One that
    /// waits for the canvas hears one a picture, which says nothing of the display.
    #[test]
    fn a_held_page_does_not_make_slow_graphics_look_quick() {
        let mut graphics = KeepingUp::default();
        assert!(graphics.late());
        let mut now = 0.0;
        let mut picture = |graphics: &mut KeepingUp, took: f64, apart: bool, refresh: f64| {
            graphics.task(now, true);
            graphics.sent(now + 2.0, apart);
            let mut at = now;
            while at < now + 2.0 + took {
                graphics.refreshed(at);
                at += refresh;
            }
            now += 2.0 + took;
            graphics.finished(now, true);
            now += 2.0;
        };
        for _ in 0..KEPT {
            picture(&mut graphics, 30.0, true, 8.0);
            assert!(graphics.late());
        }
        for _ in 0..KEPT {
            picture(&mut graphics, 5.0, true, 8.0);
        }
        assert!(!graphics.late());
        for _ in 0..KEPT {
            picture(&mut graphics, 5.0, false, 8.0);
            assert!(!graphics.late());
        }
        for _ in 0..KEPT {
            picture(&mut graphics, 30.0, false, 32.0);
        }
        assert!(graphics.late());
    }

    /// Asked between two long tasks, the GPU can have finished at any time since.
    #[test]
    fn a_busy_worker_does_not_make_quick_graphics_look_slow() {
        for told in [false, true] {
            let mut graphics = KeepingUp::default();
            for turn in 0..KEPT + 2 {
                let now = 30.0 * turn as f64;
                graphics.task(now, told);
                graphics.sent(now + 1.0, true);
                graphics.refreshed(now);
                graphics.refreshed(now + 16.0);
                assert!(graphics.drawing(now + 2.0));
                graphics.task(now + 22.0, told);
                graphics.ended(now + 26.0);
                graphics.finished(now + 26.0, told);
            }
            // Told, it would have been heard before the second task.
            assert_eq!(graphics.late(), told);
        }
    }

    #[test]
    fn delayed_completions_do_not_serialize_a_responsive_high_refresh_page() {
        // The browser keeps calling at 175 Hz, but the notification for a
        // finished submission takes 18 ms. Waiting again after the canvas
        // pass made this a 30 Hz game.
        let mut graphics = KeepingUp::default();
        let period = 1000.0 / 175.0;
        for i in 0..KEPT {
            let start = i as f64 * period * 4.0;
            graphics.sent(start, true);
            for j in 0..4 {
                graphics.refreshed(start + j as f64 * period);
            }
            graphics.finished(start + 18.0, true);
        }
        assert!(graphics.late());
        let mut pending = VecDeque::new();
        for i in 0..100 {
            let start = (4 * KEPT + i) as f64 * period;
            while let Some(&end) = pending.front().filter(|&&end| end <= start) {
                pending.pop_front();
                graphics.finished(end, true);
            }
            graphics.refreshed(start);
            assert!(!graphics.defer_canvas(), "unexpected wait at refresh {i}");
            graphics.sent(start, false);
            pending.push_back(start + 18.0);
        }
    }

    #[test]
    fn repeated_canvas_delays_protect_the_page_and_a_new_trial_can_recover() {
        let mut graphics = KeepingUp::default();
        let mut now = 0.0;
        let mut picture = |graphics: &mut KeepingUp, apart: bool, interval: f64| {
            graphics.sent(now, apart);
            let end = now + 32.0;
            while now < end {
                graphics.refreshed(now);
                now += interval;
            }
            graphics.finished(end, true);
        };
        for _ in 0..KEPT {
            picture(&mut graphics, true, 8.0);
        }
        // One long callback must not force two waits on every later picture.
        picture(&mut graphics, false, 32.0);
        picture(&mut graphics, false, 32.0);
        assert!(!graphics.defer_canvas());
        picture(&mut graphics, false, 8.0);
        assert!(!graphics.defer_canvas());
        for _ in 0..3 {
            picture(&mut graphics, false, 32.0);
        }
        for _ in 0..KEPT {
            assert!(graphics.defer_canvas());
            picture(&mut graphics, true, 8.0);
        }
        // Late queue notifications can persist after the page recovers.
        for _ in 0..KEPT {
            assert!(!graphics.defer_canvas());
            picture(&mut graphics, false, 8.0);
        }
    }
}
