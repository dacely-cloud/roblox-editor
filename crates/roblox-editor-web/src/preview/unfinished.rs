//! Frames the GPU has not finished. A browser takes new ones long before it has
//! drawn the old ones: a GPU slower than the game had some 250 of them waiting,
//! so every picture, and with it every answer to the player, came that much late.
use roblox_editor_core::time::Instant;
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};

/// How late a picture may be for waiting on the ones before it. With a GPU that
/// finished 43 a second of a game's 60, 16 to 100 ms gave as many pictures as no
/// limit did, and 16 ms had an answer on screen after 73 ms, 100 ms after 162.
const WAIT: Duration = Duration::from_millis(16);

pub struct Unfinished {
    queue: egui_wgpu::wgpu::Queue,
    /// When each frame was handed over, oldest first.
    frames: VecDeque<Instant>,
    /// Frames finished since `behind` last looked. They finish in order.
    finished: Arc<AtomicUsize>,
    /// When the last ones finished, for as long as `WAIT`.
    pace: VecDeque<Instant>,
}

impl Unfinished {
    pub fn new(queue: egui_wgpu::wgpu::Queue) -> Self {
        Unfinished { queue, frames: VecDeque::new(), finished: Arc::default(), pace: VecDeque::new() }
    }

    /// Counts everything submitted since the last call as one frame.
    pub fn submitted(&mut self) {
        self.frames.push_back(Instant::now());
        let finished = Arc::clone(&self.finished);
        self.queue.on_submitted_work_done(move || {
            finished.fetch_add(1, Ordering::Relaxed);
        });
    }

    /// Whether a new frame would only wait: the GPU has more than it finishes
    /// within `WAIT`. One more than that stays queued, so it never idles.
    /// A lost GPU finishes nothing any more, and nothing waits for it.
    pub fn behind(&mut self) -> bool {
        if roblox_editor_render::gpu_health::lost().is_some() {
            return false;
        }
        let finished = self.finished.swap(0, Ordering::Relaxed).min(self.frames.len());
        self.frames.drain(..finished);
        let now = Instant::now();
        self.pace.extend(std::iter::repeat_n(now, finished));
        while self.pace.front().is_some_and(|&at| now.duration_since(at) > WAIT) {
            self.pace.pop_front();
        }
        self.frames.len() > self.pace.len() + 1
    }
}
