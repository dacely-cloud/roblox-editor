//! WebGPU exposes timestamps at the beginning and end of a pass. Use the
//! native profiler's asynchronous readback ring and its disjoint checks.
//! A pass is recorded only inside a frame owned by the active player.

use egui_wgpu::wgpu;

#[cfg(target_arch = "wasm32")]
use super::{buffers, end_frame, make_state, query_set, State, MAX_QUERIES, STATE};

/// Reusable query resources belong to the preview that created them.
/// A context replacement or a closed profiler releases the old resources.
#[cfg(target_arch = "wasm32")]
#[derive(Default)]
pub struct BrowserProfiler {
    cached: Option<State>,
}

#[cfg(target_arch = "wasm32")]
pub struct Frame<'a> {
    owner: &'a mut BrowserProfiler,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

#[cfg(target_arch = "wasm32")]
impl BrowserProfiler {
    /// WebGPU runs the map callbacks between animation frames. Publish those
    /// results before the CPU boundary gathers this frame's profiler data.
    /// Waiting until the next submit makes the samples a whole frame late.
    pub fn collect(&mut self, render: Option<&egui_wgpu::RenderState>) {
        let Some(state) = &mut self.cached else { return };
        if !roblox_editor_core::profiler::gpu_wanted() || crate::gpu_health::lost().is_some()
            || !render.is_some_and(|r| r.device == state.device)
        {
            return;
        }
        super::collect_mapped(state, Vec::new());
    }

    /// Borrow the calling thread's timestamp recorder until the viewport
    /// has submitted its commands. No readback or allocation in normal Play.
    pub fn begin(&mut self, render: Option<&egui_wgpu::RenderState>) -> Option<Frame<'_>> {
        if !roblox_editor_core::profiler::gpu_wanted() || crate::gpu_health::lost().is_some() {
            self.cached = None;
            return None;
        }
        let render = render?;
        let device = &render.device;
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let mut active = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if active.is_some() {
            return None;
        }
        let saved = self.cached.take().filter(|s| s.device == *device);
        **active = Some(saved.unwrap_or_else(|| make_state(device, &render.queue)));
        Some(Frame { owner: self, device: device.clone(), queue: render.queue.clone() })
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Frame<'_> {
    fn drop(&mut self) {
        end_frame(&self.device, &self.queue);
        self.owner.cached = STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
}

/// Keep each timestamp pair on the same query set. Additional views grow
/// the slot by whole pages without dropping the last passes of the frame.
/// Only the current writable slot can grow, never a pending readback.
#[cfg(target_arch = "wasm32")]
fn reserve(label: &'static str) -> Option<(wgpu::QuerySet, u32)> {
    const _: () = assert!(MAX_QUERIES.is_multiple_of(2));
    const _: () = assert!((MAX_QUERIES * wgpu::QUERY_SIZE).is_multiple_of(wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT as u32));
    if !roblox_editor_core::profiler::gpu_wanted() {
        return None;
    }
    let mut active = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = active.as_mut()?;
    let slot = &mut state.slots[state.cur?];
    let start = slot.used;
    let next = start.checked_add(2)?;
    let page = (start / MAX_QUERIES) as usize;
    let set = if page == 0 {
        &slot.set
    } else {
        if page > slot.extra.len() {
            slot.extra.push(query_set(&state.device));
            (slot.resolve, slot.read) = buffers(&state.device, page as u64 + 1);
        }
        &slot.extra[page - 1]
    };
    if start == 0 {
        slot.recording_ns = roblox_editor_core::profiler::now_ns();
    }
    slot.spans.push((start, start + 1, label));
    slot.used = next;
    Some((set.clone(), start % MAX_QUERIES))
}

/// Own a reference only until the pass descriptor has been consumed.
pub(crate) struct Pass(Option<(wgpu::QuerySet, u32)>);

#[inline]
pub(crate) fn pass(label: &'static str) -> Pass {
    #[cfg(target_arch = "wasm32")]
    let pair = reserve(label);
    #[cfg(not(target_arch = "wasm32"))]
    let pair = {
        let _ = label;
        None
    };
    Pass(pair)
}

impl Pass {
    #[inline]
    pub(crate) fn render(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let (set, index) = self.0.as_ref()?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: set,
            beginning_of_pass_write_index: Some(*index),
            end_of_pass_write_index: Some(*index + 1),
        })
    }

    #[inline]
    pub(crate) fn compute(&self) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let (set, index) = self.0.as_ref()?;
        Some(wgpu::ComputePassTimestampWrites {
            query_set: set,
            beginning_of_pass_write_index: Some(*index),
            end_of_pass_write_index: Some(*index + 1),
        })
    }
}
