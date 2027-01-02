//! Asks the browser when the GPU finished each picture (`DrawingTime`) and
//! marks every change of quality for a Performance recording.
use egui_wgpu::wgpu;
use roblox_editor_render::{drawing_time::DrawingTime, quality::Step};
use std::sync::{Arc, Mutex, PoisonError, atomic::{AtomicBool, Ordering}};
use wasm_bindgen::{JsCast as _, JsValue};

/// WebGL2 has no event for finished work: `asked` asks this often while some is open.
const ASK_MS: u32 = 4;
/// With this many pictures open, the next ones say nothing new.
const OPEN_MAX: usize = 4;

/// A measurement begins during layout and follows the actual submission.
/// A fixed quality level needs no automatic timing.
#[derive(Default)]
pub(super) struct Picture {
    time: Option<Arc<Mutex<DrawingTime>>>,
    pub drawn: bool,
}

#[derive(Clone)]
pub struct Drawing {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// WebGPU reports the end by itself (onSubmittedWorkDone).
    told: bool,
    asking: Arc<AtomicBool>,
}

fn now() -> f64 {
    super::super::perf_now_ms()
}

fn with<T>(time: &Mutex<DrawingTime>, f: impl FnOnce(&mut DrawingTime) -> T) -> T {
    f(&mut time.lock().unwrap_or_else(PoisonError::into_inner))
}

impl Drawing {
    pub fn new(state: &egui_wgpu::RenderState, told: bool) -> Self {
        Self { device: state.device.clone(), queue: state.queue.clone(), told, asking: Default::default() }
    }

    pub fn picture(&self, drawn: bool, time: Option<Arc<Mutex<DrawingTime>>>) -> Picture {
        if let (true, Some(t)) = (self.told, &time) {
            with(t, |time| time.task(now()));
        }
        Picture { time, drawn }
    }

    /// eframe still has to paint after the layout callback returns.
    pub fn page(&self, picture: Picture, finish: Option<impl FnOnce() + Send + 'static>) {
        if picture.time.is_none() && finish.is_none() {
            return;
        }
        let drawing = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            drawing.submitted(picture, finish);
        });
    }

    /// The worker already has the complete submission. Observe it once
    /// for frame pacing, queue depth and automatic graphics quality.
    pub fn submitted(&self, picture: Picture, finish: Option<impl FnOnce() + Send + 'static>) {
        let time = picture.time;
        let done = time.as_ref().filter(|t| with(t, |time| time.waiting()) < OPEN_MAX).cloned();
        if let Some(t) = &done {
            with(t, |time| time.sent(now()));
        }
        let told = self.told;
        if finish.is_some() || done.is_some() {
            self.queue.on_submitted_work_done(move || {
                if let Some(finish) = finish {
                    finish();
                }
                if let Some(t) = done {
                    with(&t, |time| time.finished(now(), told));
                }
            });
        }
        if let (false, Some(time)) = (told, time) {
            wasm_bindgen_futures::spawn_local(asked(self.device.clone(), Arc::clone(&self.asking), move || {
                with(&time, |time| {
                    time.unfinished(now());
                    time.waiting() > 0
                })
            }));
        }
    }
}

/// Has WebGL2 report finished work for as long as some is `open`. One loop at a
/// time, which `asking` tells. A lost GPU finishes nothing any more.
pub(super) async fn asked(device: wgpu::Device, asking: Arc<AtomicBool>, open: impl Fn() -> bool) {
    if asking.swap(true, Ordering::Relaxed) {
        return;
    }
    while roblox_editor_render::gpu_health::lost().is_none() && open() && sleep(ASK_MS).await {
        let _ = device.poll(wgpu::PollType::Poll);
    }
    asking.store(false, Ordering::Relaxed);
}

/// Waits with the timer of the page or its worker; false without one.
async fn sleep(ms: u32) -> bool {
    let timer = js_sys::Reflect::get(&js_sys::global(), &"__rswSleep".into())
        .ok()
        .and_then(|sleep| sleep.dyn_into::<js_sys::Function>().ok())
        .and_then(|sleep| sleep.call1(&JsValue::NULL, &ms.into()).ok())
        .and_then(|wait| wait.dyn_into::<js_sys::Promise>().ok());
    match timer {
        Some(wait) => wasm_bindgen_futures::JsFuture::from(wait).await.is_ok(),
        None => false,
    }
}

/// One mark per change of level, with its reason.
pub fn mark_quality(from: Option<u8>, to: Option<u8>, step: Option<Step>) {
    let (Some(from), Some(to)) = (from, to) else { return };
    if from == to {
        return;
    }
    let why = match step {
        Some(step) if step.to < step.from => format!("drawing takes {:.0} of {:.0} ms", step.drawing_ms, step.frame_ms),
        Some(step) => format!("drawing takes only {:.0} ms", step.drawing_ms),
        None => "chosen".to_owned(),
    };
    // (the worker's own timeline where the player runs in one)
    if let Ok(performance) = js_sys::Reflect::get(&js_sys::global(), &"performance".into()).map(JsValue::unchecked_into::<web_sys::Performance>) {
        let _ = performance.mark(&format!("quality {from} to {to}: {why}"));
    }
}
