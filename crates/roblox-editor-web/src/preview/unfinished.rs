//! Frames the GPU has not finished. A browser takes new ones long before it has
//! drawn the old ones: a GPU slower than the game had some 250 of them waiting,
//! so every picture, and with it every answer to the player, came that much late.
use roblox_editor_core::time::Instant;
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{Arc, atomic::{AtomicUsize, Ordering}},
    time::Duration,
};

/// How late a picture may be for waiting on the ones before it. With a GPU that
/// finished 43 a second of a game's 60, 16 to 100 ms gave as many pictures as no
/// limit did, and 16 ms had an answer on screen after 73 ms, 100 ms after 162.
const WAIT: Duration = Duration::from_millis(roblox_editor_core::mech::PREVIEW_QUEUE_MS);

// One renderer per worker. A wgpu callback must be Send, while the JS
// function belongs to this worker. Match the counter by identity so a late
// completion from a lost canvas cannot wake its replacement.
struct Waiting {
    owner: Arc<AtomicUsize>,
    ready: js_sys::Function,
}
thread_local! {
    static WAITING: RefCell<Option<Waiting>> = const { RefCell::new(None) };
}

fn take_waiter(owner: &Arc<AtomicUsize>) -> Option<Waiting> {
    WAITING.with_borrow_mut(|slot| {
        if slot.as_ref().is_some_and(|w| Arc::ptr_eq(owner, &w.owner)) {
            slot.take()
        } else {
            None
        }
    })
}

pub struct Unfinished {
    queue: egui_wgpu::wgpu::Queue,
    /// WebGL completion callbacks require a poll or submission. Submission
    /// itself may be paused, even with automatic quality switched off.
    poll: Option<egui_wgpu::wgpu::Device>,
    frames: usize,
    /// Frames finished since `behind` last looked. They finish in order.
    finished: Arc<AtomicUsize>,
    /// When the last ones finished, for as long as `WAIT`.
    pace: VecDeque<Instant>,
}

impl Unfinished {
    pub fn new(state: &egui_wgpu::RenderState, gl: bool) -> Self {
        Self {
            queue: state.queue.clone(),
            poll: gl.then(|| state.device.clone()),
            frames: 0,
            finished: Arc::default(),
            pace: VecDeque::new(),
        }
    }

    /// Counts everything submitted since the last call as one frame.
    pub fn submitted(&mut self) {
        let done = self.completion();
        self.queue.on_submitted_work_done(done);
    }

    /// eframe paints the page after layout returns. Register its completion
    /// from the same microtask as the drawing timer, even at fixed quality.
    pub fn completion(&mut self) -> impl FnOnce() + Send + 'static + use<> {
        self.frames += 1;
        let finished = Arc::clone(&self.finished);
        move || {
            finished.fetch_add(1, Ordering::Relaxed);
            if let Some(waiting) = take_waiter(&finished) {
                let _ = waiting.ready.call0(&wasm_bindgen::JsValue::NULL);
            }
        }
    }

    /// A refresh was denied by `behind`. Notify it on the next completion
    /// already registered with the queue. The caller must recheck the limit.
    pub(super) fn wake_on_completion(&self, ready: js_sys::Function) -> bool {
        if !self.full() || !self.drawing() {
            return false;
        }
        WAITING.set(Some(Waiting { owner: Arc::clone(&self.finished), ready }));
        true
    }

    /// A second paint of the same pose would compete with the last one.
    /// Only `behind` can defer the simulation itself.
    pub fn drawing(&self) -> bool {
        self.frames > self.finished.load(Ordering::Relaxed)
    }

    /// Whether a new frame would only wait: the GPU has more than it finishes
    /// within `WAIT`. One more than that stays queued, so it never idles.
    /// A lost GPU finishes nothing any more, and nothing waits for it.
    pub fn behind(&mut self, now: Instant) -> bool {
        if roblox_editor_render::gpu_health::lost().is_some() {
            return false;
        }
        while self.pace.front().is_some_and(|&at| now.duration_since(at) > WAIT) {
            self.pace.pop_front();
        }
        // Poll only when about to skip a frame. Never wait for the GPU.
        if let Some(device) = &self.poll {
            let needed = roblox_editor_render::drawing_time::completions_needed(self.frames, self.pace.len());
            if self.finished.load(Ordering::Relaxed) < needed {
                let _ = device.poll(egui_wgpu::wgpu::PollType::Poll);
            }
        }
        let finished = self.finished.swap(0, Ordering::Relaxed).min(self.frames);
        self.frames -= finished;
        self.pace.extend(std::iter::repeat_n(now, finished));
        self.full()
    }

    fn full(&self) -> bool {
        self.frames > self.pace.len() + 1
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        take_waiter(&self.finished);
    }
}
