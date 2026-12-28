//! ROBLOX_EDITOR_GPU_TIMING=1: GPU time per pass group, from timestamp queries.
//!
//! `begin(device, encoder)` writes a timestamp; each `mark(encoder, label)`
//! writes another and books the GPU time since the previous one to `label`.
//! `end_frame` resolves the frame's queries into a read-back buffer (a ring
//! of a few, so nothing waits for the GPU) and collects frames that have
//! finished. `take()` hands the bench the per-label milliseconds and each
//! finished frame's total (the union of timed intervals, including any
//! nested submits only once). Results lag the frame they measure by a
//! frame or two (OpenGL: three more, `RESOLVE_AFTER`). Needs the adapter's TIMESTAMP_QUERY and
//! TIMESTAMP_QUERY_INSIDE_ENCODERS. Automatic quality uses the scene's
//! encoder start and end timestamps in both timing modes. The browser
//! profiler instead uses WebGPU pass boundaries and the same asynchronous
//! readback. It does not feed the automatic quality controller.

mod passes;
pub(crate) use passes::pass;
#[cfg(target_arch = "wasm32")]
pub use passes::BrowserProfiler;

use crate::own_thread::OwnThread;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use egui_wgpu::wgpu;

const MAX_QUERIES: u32 = 256;
const RING: usize = 4;
const FREE: u8 = 0;
const MAPPING: u8 = 1;
const MAPPED: u8 = 2;
const MAP_FAILED: u8 = 4;
/// Recorded and submitted, its queries not resolved yet (OpenGL: see
/// `RESOLVE_AFTER`).
const RECORDED: u8 = 3;
/// OpenGL: frames a slot waits before its queries are resolved. wgpu-hal's
/// GL resolve reads each query with `glGetQueryObject(GL_QUERY_RESULT)`,
/// which blocks until the GPU has finished that frame: resolved at once it
/// held every frame's CPU until its GPU work was done (16.5 ms a frame in
/// Play on an Intel HD 4000, bench `gpu_timing_end_frame`). A driver queues
/// up to three frames, so three frames on the results are there.
const RESOLVE_AFTER: u64 = 3;

fn benchmark_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_GPU_TIMING").is_some())
}

static AUTOMATIC: AtomicBool = AtomicBool::new(false);

/// `--frame-time`: every span is timed and each finished frame's total kept
/// for `take`, as with the bench switch.
static MEASURING: AtomicBool = AtomicBool::new(false);

/// Times every frame's GPU work for `take` from now on (`--frame-time`).
pub fn set_measuring(enabled: bool) {
    MEASURING.store(enabled, Ordering::Relaxed);
}

fn measuring() -> bool {
    MEASURING.load(Ordering::Relaxed)
}

/// Whether a quality controller is measuring the viewport it draws.
pub fn set_automatic(enabled: bool) {
    AUTOMATIC.store(enabled, Ordering::Relaxed);
}

/// Whether GPU spans are timed now.
pub fn on() -> bool {
    if cfg!(target_arch = "wasm32") {
        // WebGPU cannot write standalone timestamps between passes.
        return false;
    }
    benchmark_enabled() || measuring() || AUTOMATIC.load(Ordering::Relaxed) || roblox_editor_core::profiler::gpu_wanted()
}

/// Every labelled span is timed (the bench or the profiler wants them), not
/// only the scene span automatic quality reads.
pub(crate) fn detailed() -> bool {
    benchmark_enabled() || measuring() || roblox_editor_core::profiler::gpu_wanted()
}

/// Keep timestamp queries available if Automatic is selected after startup.
pub fn features(adapter: wgpu::Features) -> wgpu::Features {
    adapter & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS)
}

pub fn last_scene_ms() -> Option<f32> {
    if !on() {
        return None;
    }
    STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.last_scene_ms.take()
}

struct Slot {
    set: wgpu::QuerySet,
    // Keep the original encoder query set. Detailed browser frames may
    // need more pages when there are many independent secondary views.
    #[cfg(target_arch = "wasm32")]
    extra: Vec<wgpu::QuerySet>,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    spans: Vec<(u32, u32, &'static str)>,
    /// Per-encoder `(start, end)` timestamp index pairs belonging to the main
    /// scene + post chain (summed so inter-encoder CPU wait gaps are excluded).
    scene_spans: Vec<(u32, u32)>,
    used: u32,
    state: Arc<AtomicU8>,
    /// The profiler's clock when the frame's work was submitted.
    cpu_ns: u64,
    /// Same monotonic CPU clock, just before recording the first query.
    recording_ns: u64,
    /// The `State::frame` it was recorded in (RECORDED).
    recorded_at: u64,
}

impl Slot {
    /// The callback owns only the state byte. Recycle the counters and
    /// labels here on the owner thread, including after failed readback.
    fn recycle(&mut self) {
        self.used = 0;
        self.spans.clear();
        self.scene_spans.clear();
        self.state.store(FREE, Ordering::Release);
    }
}

struct State {
    #[cfg(target_arch = "wasm32")]
    device: wgpu::Device,
    slots: Vec<Slot>,
    cur: Option<usize>,
    last: Option<u32>,
    encoder_start: Option<u32>,
    period_ns: f64,
    /// The GPU and profiler clocks at the last completed GPU interval.
    last_profile: Option<(u64, u64)>,
    results: Vec<(&'static str, f64)>,
    totals: Vec<f64>,
    last_scene_ms: Option<f32>,
    /// `end_frame`s so far.
    frame: u64,
    /// Resolve a slot's queries `RESOLVE_AFTER` frames late (OpenGL).
    late_resolve: bool,
}

static STATE: Mutex<OwnThread<Option<State>>> = Mutex::new(OwnThread::new(None));
static UNSUPPORTED: OnceLock<()> = OnceLock::new();

fn init(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<State> {
    let need = wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS;
    if !device.features().contains(need) {
        UNSUPPORTED.get_or_init(|| eprintln!("ROBLOX_EDITOR_GPU_TIMING: the adapter has no timestamp queries inside encoders"));
        return None;
    }
    // The bench (core) asks for the timings through this callback.
    roblox_editor_core::bench::set_gpu_timing(take);
    Some(make_state(device, queue))
}

fn query_set(device: &wgpu::Device) -> wgpu::QuerySet {
    device.create_query_set(&wgpu::QuerySetDescriptor {
        label: Some("gpu timing"),
        ty: wgpu::QueryType::Timestamp,
        count: MAX_QUERIES,
    })
}

fn buffers(device: &wgpu::Device, pages: u64) -> (wgpu::Buffer, wgpu::Buffer) {
    let size = pages * u64::from(MAX_QUERIES) * wgpu::QUERY_SIZE as u64;
    let resolve = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gpu timing resolve"),
        size,
        usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("gpu timing read"),
        size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    (resolve, read)
}

fn make_state(device: &wgpu::Device, queue: &wgpu::Queue) -> State {
    let late_resolve = device.adapter_info().backend == wgpu::Backend::Gl;
    let ring = if late_resolve { RING + RESOLVE_AFTER as usize } else { RING };
    let slots = (0..ring)
        .map(|_| {
            let (resolve, read) = buffers(device, 1);
            Slot {
                set: query_set(device),
                #[cfg(target_arch = "wasm32")]
                extra: Vec::new(),
                resolve,
                read,
                spans: Vec::new(),
                scene_spans: Vec::new(),
                used: 0,
                state: Arc::new(AtomicU8::new(FREE)),
                cpu_ns: 0,
                recording_ns: 0,
                recorded_at: 0,
            }
        })
        .collect();
    State {
        #[cfg(target_arch = "wasm32")]
        device: device.clone(),
        slots,
        cur: Some(0),
        last: None,
        encoder_start: None,
        period_ns: queue.get_timestamp_period() as f64,
        last_profile: None,
        results: Vec::new(),
        totals: Vec::new(),
        last_scene_ms: None,
        frame: 0,
        late_resolve,
    }
}


fn write(st: &mut State, encoder: &mut wgpu::CommandEncoder) -> Option<u32> {
    let slot = &mut st.slots[st.cur?];
    if slot.used >= MAX_QUERIES {
        return None;
    }
    let i = slot.used;
    if i == 0 {
        slot.recording_ns = roblox_editor_core::profiler::now_ns();
    }
    encoder.write_timestamp(&slot.set, i);
    slot.used += 1;
    Some(i)
}

/// Starts a timed run of work in `encoder` (each encoder that is timed).
pub fn begin(device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder) {
    if !on() || UNSUPPORTED.get().is_some() || crate::gpu_health::lost().is_some() {
        return;
    }
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        **g = init(device, queue);
    }
    let Some(st) = g.as_mut() else { return };
    st.last = write(st, encoder);
    st.encoder_start = st.last;
}

/// Closes the scene encoder's timing run before it is submitted ahead of the
/// post-processing encoder, recording its GPU span for `last_scene_ms()` and
/// clearing `last`/`encoder_start` so a later encoder cannot book inter-submit
/// CPU idle time onto its first GPU pass.
pub fn end_scene_encoder(encoder: &mut wgpu::CommandEncoder) {
    if !on() || UNSUPPORTED.get().is_some() || crate::gpu_health::lost().is_some() {
        return;
    }
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = g.as_mut() else { return };
    let start = st.encoder_start.take();
    let last = st.last.take();
    let Some(start) = start else { return };
    let end = match last {
        Some(prev) if prev != start => Some(prev),
        _ => write(st, encoder),
    };
    if let (Some(cur), Some(end)) = (st.cur, end) {
        st.slots[cur].scene_spans.push((start, end));
    }
}

/// Books the GPU time since the last `begin` / `mark` in this encoder to `label`.
pub fn mark(encoder: &mut wgpu::CommandEncoder, label: &'static str) {
    if !on() || (!detailed() && label != "gpu: post") || crate::gpu_health::lost().is_some() {
        return;
    }
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = g.as_mut() else { return };
    let Some(prev) = st.last else { return };
    let Some(i) = write(st, encoder) else { return };
    let cur = st.cur.unwrap_or(0);
    let slot = &mut st.slots[cur];
    slot.spans.push((prev, i, label));
    if label == "gpu: post" {
        if let Some(start) = st.encoder_start.take() {
            slot.scene_spans.push((start, i));
        }
    }
    st.last = Some(i);
}

/// Sums valid per-encoder `(start, end)` timestamp spans in milliseconds,
/// excluding any inter-encoder idle gaps and bogus/wrapped counter deltas.
fn sum_scene_spans_ms(ts: &[u64], spans: &[(u32, u32)], period_ns: f64) -> Option<f32> {
    let mut total = 0.0f64;
    let mut any = false;
    for &(a, b) in spans {
        let (Some(&ta), Some(&tb)) = (ts.get(a as usize), ts.get(b as usize)) else {
            continue;
        };
        let ms = tb.wrapping_sub(ta) as f64 * period_ns / 1e6;
        if (0.0..1000.0).contains(&ms) {
            total += ms;
            any = true;
        }
    }
    (any && total > 0.0 && total < 1000.0).then_some(total as f32)
}

/// Once per frame, after the frame's work is submitted: resolve this frame's
/// queries (OpenGL: those of the frame `RESOLVE_AFTER` back) and collect
/// earlier frames that finished.
/// The caller requests this when it timed a draw. Recording may have
/// stopped by the time the render thread reaches the submitted work.
pub fn end_frame(device: &wgpu::Device, queue: &wgpu::Queue) {
    if crate::gpu_health::lost().is_some() {
        return;
    }
    let _scope = roblox_editor_core::bench::scope("gpu_timing_end_frame");
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(st) = g.as_mut() else { return };
    let frame = st.frame;
    st.frame += 1;
    if let Some(cur) = st.cur {
        let slot = &mut st.slots[cur];
        if slot.used > 0 && (!slot.spans.is_empty() || !slot.scene_spans.is_empty()) {
            slot.cpu_ns = roblox_editor_core::profiler::now_ns();
            slot.recorded_at = frame;
            slot.state.store(RECORDED, Ordering::Release);
        } else {
            slot.recycle();
        }
    }
    let wait = if st.late_resolve { RESOLVE_AFTER } else { 0 };
    let due: Vec<usize> = (0..st.slots.len())
        .filter(|&i| st.slots[i].state.load(Ordering::Acquire) == RECORDED && frame - st.slots[i].recorded_at >= wait)
        .collect();
    if !due.is_empty() {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gpu timing") });
        for &i in &due {
            let slot = &st.slots[i];
            enc.resolve_query_set(&slot.set, 0..slot.used.min(MAX_QUERIES), &slot.resolve, 0);
            #[cfg(target_arch = "wasm32")]
            for (page, set) in slot.extra.iter().enumerate() {
                let offset = (page as u32 + 1) * MAX_QUERIES;
                if offset >= slot.used {
                    break;
                }
                let count = (slot.used - offset).min(MAX_QUERIES);
                enc.resolve_query_set(set, 0..count, &slot.resolve, u64::from(offset) * wgpu::QUERY_SIZE as u64);
            }
            enc.copy_buffer_to_buffer(&slot.resolve, 0, &slot.read, 0, slot.used as u64 * 8);
        }
        queue.submit([enc.finish()]);
        for &i in &due {
            let slot = &st.slots[i];
            slot.state.store(MAPPING, Ordering::Release);
            let state = slot.state.clone();
            slot.read.slice(..slot.used as u64 * 8).map_async(wgpu::MapMode::Read, move |r| {
                state.store(if r.is_ok() { MAPPED } else { MAP_FAILED }, Ordering::Release);
            });
        }
    }
    st.last = None;
    st.encoder_start = None;
    if crate::gpu_health::lost().is_some() {
        return;
    }
    let _ = device.poll(wgpu::PollType::Poll);
    if crate::gpu_health::lost().is_some() {
        return;
    }
    collect_mapped(st, due);
}

/// Consume completed mappings in queue order without waiting on the GPU.
/// The submit path can reuse its scratch allocation for the pending slots.
fn collect_mapped(st: &mut State, mut due: Vec<usize>) {
    let period = st.period_ns;
    // A slot is reused as soon as it is free. Neither its index nor the
    // arrival order of map callbacks tells us when that frame ran.
    due.clear();
    due.extend((0..st.slots.len()).filter(|&i| st.slots[i].state.load(Ordering::Acquire) != FREE));
    due.sort_unstable_by_key(|&i| st.slots[i].recorded_at);
    for i in due {
        let slot = &mut st.slots[i];
        match slot.state.load(Ordering::Acquire) {
            MAPPED => {}
            MAP_FAILED => {
                slot.recycle();
                continue;
            }
            // Older work has not mapped yet. Its timestamps must precede
            // later batches, so pick it up on the next nonblocking poll.
            _ => break,
        }
        if let Ok(data) = slot.read.slice(..slot.used as u64 * 8).get_mapped_range() {
            let ts: Vec<u64> = data.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap_or([0; 8]))).collect();
            // Only compare durations, never epochs. All GPU queries were
            // issued after recording began and completed before mapping.
            // A span outside that actual interval indicates a disjoint clock.
            let elapsed = roblox_editor_core::profiler::now_ns().saturating_sub(slot.recording_ns);
            slot.spans.retain(|&(a, b, _)| {
                let (Some(&start), Some(&end)) = (ts.get(a as usize), ts.get(b as usize)) else { return false };
                let Some(ticks) = end.checked_sub(start) else { return false };
                end != 0 && period.is_finite() && period > 0.0 && ticks as f64 * period <= elapsed as f64
            });
            if roblox_editor_core::profiler::active() {
                slot.spans.sort_by_key(|(_, b, _)| ts[*b as usize]);
                profile_slot(slot, &ts, period, elapsed, &mut st.last_profile);
            }
            if (benchmark_enabled() || measuring()) && !slot.spans.is_empty() {
                // A bracketed submit may be inside the next mark's interval.
                // Preserve each label's own duration, count each tick once.
                slot.spans.sort_unstable_by_key(|&(a, _, _)| ts[a as usize]);
                let (mut through, mut total) = (0u64, 0u64);
                for &(a, b, label) in &slot.spans {
                    let (start, end) = (ts[a as usize], ts[b as usize]);
                    total += end.saturating_sub(start.max(through));
                    through = through.max(end);
                    if benchmark_enabled() {
                        let ms = (end - start) as f64 * period / 1e6;
                        match st.results.iter_mut().find(|e| e.0 == label) {
                            Some(e) => e.1 += ms,
                            None => st.results.push((label, ms)),
                        }
                    }
                }
                st.totals.push(total as f64 * period / 1e6);
            }
            // Detailed profiling also times effects, UI and extra submits.
            // Feed the controller the sum of actual scene + post encoder spans
            // without any inter-encoder CPU wait gap.
            if let Some(scene) = sum_scene_spans_ms(&ts, &slot.scene_spans, period) {
                st.last_scene_ms = Some(scene);
            }
        }
        slot.read.unmap();
        slot.recycle();
    }
    // The next free slot records the next frame; none free: that frame isn't timed.
    st.cur = st.slots.iter().position(|s| s.state.load(Ordering::Acquire) == FREE && s.used == 0);
}

/// Timestamps give accurate pass durations and queue spacing, but do not
/// share an epoch with the CPU. Anchor once at submission, then carry the
/// queue's spacing forward. Constrain each estimate by the observed CPU
/// recording and readback times. A reset clock starts a new estimate.
fn profile_slot(slot: &Slot, ts: &[u64], period: f64, elapsed: u64, previous: &mut Option<(u64, u64)>) {
    let Some(base) = slot.spans.iter().map(|(a, _, _)| ts[*a as usize]).min() else { return };
    let Some(last) = slot.spans.iter().map(|(_, b, _)| ts[*b as usize]).max() else { return };
    let nanos = |ticks: u64| (ticks as f64 * period) as u64;
    let duration = nanos(last - base);
    if duration == 0 || duration > elapsed {
        return;
    }
    let latest = slot.recording_ns.saturating_add(elapsed - duration);
    let mut start = slot.cpu_ns.min(latest);
    if let Some((tick, time)) = *previous {
        if let Some(gap) = base.checked_sub(tick) {
            start = time.saturating_add(nanos(gap)).clamp(slot.recording_ns, latest);
        }
        // Adjacent frames can be closer than the CPU clock resolution.
        start = start.max(time);
    }
    let Some(end) = start.checked_add(duration) else { return };
    *previous = Some((last, end));
    let at = |idx: u32| start + nanos(ts[idx as usize] - base);
    roblox_editor_core::profiler::gpu_frame(start, end, slot.spans.iter().map(|&(a, b, name)| (name, at(a), at(b))));
}

/// The GPU milliseconds per label since the last call, and each finished
/// frame's total.
pub fn take() -> (Vec<(&'static str, f64)>, Vec<f64>) {
    if !on() {
        return (Vec::new(), Vec::new());
    }
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match g.as_mut() {
        Some(st) => (std::mem::take(&mut st.results), std::mem::take(&mut st.totals)),
        None => (Vec::new(), Vec::new()),
    }
}

/// The timestamp encoders around a submit timed as `label`: (before,
/// after), None with the switch off. Doesn't disturb a `begin`/`mark` run
/// being recorded in another encoder meanwhile.
fn bracket(device: &wgpu::Device, queue: &wgpu::Queue, label: &'static str) -> Option<(wgpu::CommandEncoder, wgpu::CommandEncoder)> {
    if cfg!(target_arch = "wasm32") || !detailed() || UNSUPPORTED.get().is_some() || crate::gpu_health::lost().is_some() {
        return None;
    }
    let saved = STATE.lock().unwrap_or_else(|e| e.into_inner())
        .as_ref().map(|s| (s.last, s.encoder_start));
    let mut a = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gpu timing") });
    begin(device, queue, &mut a);
    let mut b = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("gpu timing") });
    mark(&mut b, label);
    if let Some(st) = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        (st.last, st.encoder_start) = saved.unwrap_or_default();
    }
    Some((a, b))
}

/// `encoders` finished and submitted on the render thread (render_thread.rs),
/// timed as `label` (a timestamp before and after, in their own command
/// buffers) with the switch on.
pub fn submit(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    encoders: impl IntoIterator<Item = wgpu::CommandEncoder>,
) {
    let all = timed_encoders(device, queue, label, encoders);
    crate::render_thread::perform(queue, all, None);
}

/// Keep the same timestamp interval when appending these commands to a
/// later submit. Both timing encoders must travel with the work they time.
pub(crate) fn timed_encoders(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    encoders: impl IntoIterator<Item = wgpu::CommandEncoder>,
) -> Vec<wgpu::CommandEncoder> {
    match bracket(device, queue, label) {
        Some((a, b)) => std::iter::once(a).chain(encoders).chain(std::iter::once(b)).collect(),
        None => encoders.into_iter().collect(),
    }
}

/// `queue.submit(bufs)` here and now, timed as `label` (after
/// `render_thread::wait`: egui's paint offscreen).
pub fn submit_finished(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &'static str,
    bufs: impl IntoIterator<Item = wgpu::CommandBuffer>,
) {
    match bracket(device, queue, label) {
        Some((a, b)) => queue.submit(std::iter::once(a.finish()).chain(bufs).chain(std::iter::once(b.finish()))),
        None => queue.submit(bufs),
    };
}

#[cfg(test)]
mod tests {
    use super::sum_scene_spans_ms;

    #[test]
    fn multi_encoder_scene_spans_exclude_inter_encoder_cpu_gap() {
        // Timestamps in nanoseconds (period_ns = 1.0):
        // - scene_encoder: [1_000_000, 1_400_000] -> 0.40 ms actual GPU work
        // - CPU wait gap:  [1_400_000, 12_400_000] -> 11.0 ms GPU idle (must be excluded)
        // - post_encoder:  [12_400_000, 12_650_000] -> 0.25 ms actual GPU work
        let ts = [1_000_000u64, 1_400_000, 12_400_000, 12_650_000];
        let ms = sum_scene_spans_ms(&ts, &[(0, 1), (2, 3)], 1.0).expect("valid scene sum");
        assert!((ms - 0.65).abs() < 1e-4, "expected 0.65 ms, got {ms}");
    }

    #[test]
    fn sum_scene_spans_ignores_out_of_range_and_empty() {
        let ts = [100u64, 500_000, 2_000_000_000];
        // Span (1, 2) exceeds 1000 ms and is dropped; span (0, 1) = 0.4999 ms is kept.
        let ms = sum_scene_spans_ms(&ts, &[(0, 1), (1, 2)], 1.0).expect("valid span");
        assert!((ms - 0.4999).abs() < 1e-4, "expected ~0.5 ms, got {ms}");
        assert!(sum_scene_spans_ms(&ts, &[], 1.0).is_none());
    }
}
