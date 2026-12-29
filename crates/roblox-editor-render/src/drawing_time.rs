//! How long the GPU worked on each picture, from when the browser said that it
//! had finished one. A page has no other clock for it everywhere, and hears of
//! the end only between its own tasks: a long script makes a quick picture
//! look late. So each time is a range, and quality goes down by its short end.

use std::collections::VecDeque;

/// Each completion frees a frame and adds one to the measured pace.
/// Count how many more must be reported to admit another submission.
pub fn completions_needed(frames: usize, pace: usize) -> usize {
    frames.saturating_sub(pace + 1).div_ceil(2)
}

/// The least and the most a picture can have taken, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Span {
    pub least: f32,
    pub most: f32,
}

impl From<f32> for Span {
    /// A time that was measured, not bounded.
    fn from(ms: f32) -> Self {
        Span { least: ms, most: ms }
    }
}

/// Times are milliseconds on one steady clock.
#[derive(Default)]
pub struct DrawingTime {
    /// When each picture that is still being drawn was handed over.
    sent: VecDeque<f64>,
    /// The last moment it was certain that the oldest of them was not finished.
    open: f64,
    /// When the page's last task ended.
    idle: f64,
    /// The GPU became free for the next picture somewhere between these two.
    free: [f64; 2],
    last: Option<Span>,
    /// The pictures that the browser reported finished at once: the time from
    /// the first one's start is theirs together, not the first one's alone.
    together: Option<Together>,
}

struct Together {
    at: f64,
    count: f32,
    span: Span,
}

/// The browser answers within this time of a task's end if the answer waited for the task.
const HELD_UP_MS: f64 = 1.0;

impl DrawingTime {
    /// A task of the page begins. Until it ends, no answer can arrive.
    /// Nor between it and one that ended just now.
    pub fn task(&mut self, now: f64) {
        if now > self.idle + HELD_UP_MS {
            self.open = now;
        }
    }

    /// The task ended without a picture.
    pub fn ended(&mut self, now: f64) {
        self.idle = now;
    }

    /// The task ended and handed over a picture.
    pub fn sent(&mut self, now: f64) {
        self.sent.push_back(now);
        self.idle = now;
    }

    /// The page asked, and the oldest picture was not finished.
    pub fn unfinished(&mut self, now: f64) {
        self.open = now;
    }

    /// The oldest picture is finished. `told`: the browser said so by itself,
    /// not because the page asked.
    pub fn finished(&mut self, now: f64, told: bool) {
        let Some(sent) = self.sent.pop_front() else { return };
        let earliest = if told && now > self.idle + HELD_UP_MS { now } else { self.open.max(sent) };
        match self.together.as_mut().filter(|before| now <= before.at + HELD_UP_MS && sent <= before.at) {
            Some(before) => before.count += 1.0,
            None => {
                let span = Span {
                    least: (earliest - self.free[1].max(sent)).max(0.0) as f32,
                    most: (now - self.free[0].max(sent)).max(0.0) as f32,
                };
                self.free = [earliest, now];
                self.together = Some(Together { at: now, count: 1.0, span });
            }
        }
        self.last = self.together.as_ref().map(|all| Span { least: all.span.least / all.count, most: all.span.most / all.count });
    }

    /// Pictures handed over and not finished.
    pub fn waiting(&self) -> usize {
        self.sent.len()
    }

    /// The newest finished picture's time.
    pub fn last(&self) -> Option<Span> {
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_completions_can_still_require_a_poll() {
        for frames in 0..16 {
            for pace in 0..16 {
                for finished in 0..=frames {
                    assert_eq!(finished < completions_needed(frames, pace), frames - finished > pace + finished + 1);
                }
            }
        }
    }

    /// Some browsers draw several pictures and report them at once.
    #[test]
    fn pictures_reported_together_share_their_time() {
        for told in [false, true] {
            let mut time = DrawingTime::default();
            for turn in 0..5 {
                let start = f64::from(turn) * 810.0;
                time.task(start);
                time.sent(start + 1.0);
                time.task(start + 9.0);
                time.sent(start + 10.0);
                time.unfinished(start + 796.0);
                time.finished(start + 800.0, told);
                time.finished(start + 800.0, told);
                let Span { least, most } = time.last().unwrap();
                assert!(least > 390.0 && most < 405.0, "{least} to {most} ms");
            }
        }
    }

    /// A page whose frame task takes `task` ms and whose GPU takes `gpu` ms a
    /// picture, one picture ahead at most, as browsers hold a page back.
    /// `asks`: WebGL2, where the page asks every 5 ms. Returns the frame
    /// interval and the last picture's span.
    fn page(task: f64, gpu: f64, asks: bool) -> (f32, Span) {
        let mut time = DrawingTime::default();
        let (mut start, mut free, mut interval) = (0.0f64, 0.0f64, 0.0);
        let mut ends = VecDeque::<f64>::new();
        for _ in 0..60 {
            time.task(start);
            let sent = start + task;
            time.sent(sent);
            free = free.max(sent) + gpu;
            ends.push_back(free);
            let mut next = (sent / 16.7).ceil() * 16.7;
            if ends.len() > 1 {
                next = next.max(ends[ends.len() - 2]);
            }
            let mut asked = sent;
            while let Some(&end) = ends.front() {
                let heard = if !asks {
                    end.max(sent)
                } else {
                    while asked < end {
                        asked += 5.0;
                        if asked < end && asked < next {
                            time.unfinished(asked);
                        }
                    }
                    asked
                };
                if heard >= next {
                    break;
                }
                time.finished(heard, !asks);
                ends.pop_front();
            }
            interval = next - start;
            start = next;
        }
        (interval as f32, time.last().unwrap())
    }

    #[test]
    fn a_slow_chip_shows_as_slow_drawing() {
        for asks in [false, true] {
            let (interval, span) = page(4.0, 45.0, asks);
            assert!(span.least > interval * 0.625, "asks {asks}: {span:?} of {interval}");
            assert!(span.least <= 45.0 + 5.0 && span.most >= 44.9, "asks {asks}: {span:?}");
        }
    }

    #[test]
    fn a_slow_script_does_not() {
        for asks in [false, true] {
            for task in [40.0, 90.0, 300.0] {
                let (interval, span) = page(task, 6.0, asks);
                assert!(span.least < interval * 0.3, "asks {asks}, script {task}: {span:?} of {interval}");
            }
        }
    }
}
