//! Whether the GPU draws a picture within one refresh of the display. If so, the
//! next may be sent while it draws, straight to the canvas. If not, the browser
//! would hold the whole page for it, and each scene is drawn apart from the canvas.
use crate::drawing_time::DrawingTime;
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
    refreshed: Option<f64>,
    /// The time from one refresh to the next.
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
        let last = std::mem::replace(&mut self.refreshed, self.apart.then_some(at));
        if let Some(last) = last.filter(|&last| self.apart && at > last) {
            keep(&mut self.refreshes, at - last);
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

    /// Whether a picture takes longer than a refresh. Until both are known, yes.
    pub fn late(&self) -> bool {
        let refresh = self.refreshes.iter().copied().reduce(f64::min);
        refresh.is_none_or(|refresh| {
            self.pictures.is_empty() || self.pictures.iter().sum::<f64>() > refresh * self.pictures.len() as f64
        })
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
}
