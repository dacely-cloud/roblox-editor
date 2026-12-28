//! Keep local-shadow commands in face order. A change of viewport, pipeline,
//! texture or slab ends the current batch. Upload command arguments once per
//! frame, retaining the backing storage. No geometry or index copies.

use super::{try_create_buffer_with_data_sized, wgpu, Bound, Mesh};
use std::ops::Range;
use wgpu::util::{DrawIndexedIndirectArgs, DrawIndirectArgs};

#[derive(Default)]
pub(super) struct Commands {
    bytes: Vec<u8>,
    buffer: Option<wgpu::Buffer>,
}

pub(super) struct Frame<'a> {
    commands: &'a mut Commands,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    indirect: bool,
    hint: usize,
    key: Option<(u64, bool)>,
    start: usize,
    submitted: u64,
    encoded: u64,
    triangles: u64,
}

impl Commands {
    pub(super) fn begin<'a>(
        &'a mut self, device: &'a wgpu::Device, queue: &'a wgpu::Queue,
        caps: &crate::gpu_caps::GpuCaps, candidates: impl FnOnce() -> usize,
    ) -> Frame<'a> {
        self.bytes.clear();
        let indirect = caps.features.contains(wgpu::Features::INDIRECT_FIRST_INSTANCE)
            && caps.downlevel.contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION);
        let hint = if indirect { candidates().saturating_mul(size_of::<DrawIndexedIndirectArgs>()) } else { 0 };
        Frame {
            commands: self, device, queue, indirect, hint,
            key: None, start: 0, submitted: 0, encoded: 0, triangles: 0,
        }
    }

    /// Earlier passes still reference the previous allocation. Write just
    /// their prefix before replacing it, then move the pending batch to zero.
    fn reserve(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, start: &mut usize, hint: usize) -> bool {
        if self.buffer.as_ref().is_some_and(|b| b.size() >= self.bytes.len() as u64) {
            return true;
        }
        let size = (self.bytes.capacity().max(hint) as u64).min(device.limits().max_buffer_size);
        let size = size - size % wgpu::COPY_BUFFER_ALIGNMENT;
        if (self.bytes.len() - *start) as u64 > size {
            return false;
        }
        let Ok(next) = try_create_buffer_with_data_sized(
            device, queue, "local shadow commands", size, &[], wgpu::BufferUsages::INDIRECT,
        ) else { return false };
        if *start != 0 {
            self.write(queue, *start);
            self.bytes.copy_within(*start.., 0);
            self.bytes.truncate(self.bytes.len() - *start);
            *start = 0;
        }
        self.buffer = Some(next);
        true
    }

    fn write(&self, queue: &wgpu::Queue, end: usize) {
        if end != 0 {
            queue.write_buffer(self.buffer.as_ref().unwrap(), 0, &self.bytes[..end]);
        }
    }
}

impl Frame<'_> {
    pub(super) fn draw(
        &mut self, pass: &mut wgpu::RenderPass, mesh: &Mesh, bound: &Bound,
        span: Range<u32>, corners: Range<u32>,
    ) {
        if corners.is_empty() || span.is_empty() || mesh.vbuf.size() == 0 { return; }
        self.submitted += 1;
        self.triangles += (corners.len() / 3) as u64 * span.len() as u64;
        let key = (mesh.bind_key, mesh.ibuf.is_some());
        if self.key.is_some_and(|previous| previous != key) {
            self.flush(pass);
        }
        if !self.indirect {
            mesh.draw_bound_range(pass, span, corners, bound);
            self.encoded += 1;
            return;
        }
        if self.key.is_none() {
            mesh.bind_geometry(pass, bound);
            self.key = Some(key);
        }
        if key.1 {
            self.commands.bytes.extend_from_slice(DrawIndexedIndirectArgs {
                index_count: corners.len() as u32,
                instance_count: span.len() as u32,
                first_index: mesh.first_index + corners.start,
                base_vertex: mesh.index_base(),
                first_instance: span.start,
            }.as_bytes());
        } else {
            self.commands.bytes.extend_from_slice(DrawIndirectArgs {
                vertex_count: corners.len() as u32,
                instance_count: span.len() as u32,
                first_vertex: mesh.base_vertex + corners.start,
                first_instance: span.start,
            }.as_bytes());
        }
    }

    pub(super) fn flush(&mut self, pass: &mut wgpu::RenderPass) {
        let Some((_, indexed)) = self.key.take() else { return };
        let stride = if indexed { size_of::<DrawIndexedIndirectArgs>() } else { size_of::<DrawIndirectArgs>() };
        let n = (self.commands.bytes.len() - self.start) / stride;
        if n > 1 {
            if let Ok(count) = u32::try_from(n) {
                if self.commands.reserve(self.device, self.queue, &mut self.start, self.hint) {
                    let buffer = self.commands.buffer.as_ref().unwrap();
                    if indexed {
                        pass.multi_draw_indexed_indirect(buffer, self.start as u64, count);
                    } else {
                        pass.multi_draw_indirect(buffer, self.start as u64, count);
                    }
                    self.start = self.commands.bytes.len();
                    self.encoded += 1;
                    return;
                }
                self.indirect = false;
            }
        }
        // A singleton cannot batch. A failed allocation or an unrepresentable
        // command count likewise takes the original draws in order.
        for record in self.commands.bytes[self.start..].chunks_exact(stride) {
            if indexed {
                let d: DrawIndexedIndirectArgs = bytemuck::pod_read_unaligned(record);
                pass.draw_indexed(
                    d.first_index..d.first_index + d.index_count, d.base_vertex,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            } else {
                let d: DrawIndirectArgs = bytemuck::pod_read_unaligned(record);
                pass.draw(
                    d.first_vertex..d.first_vertex + d.vertex_count,
                    d.first_instance..d.first_instance + d.instance_count,
                );
            }
        }
        self.encoded += n as u64;
        self.commands.bytes.truncate(self.start);
    }

    pub(super) fn upload(self) -> (u64, u64) {
        debug_assert!(self.key.is_none());
        self.commands.write(self.queue, self.start);
        if self.encoded != 0 {
            roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, self.encoded, self.triangles);
        }
        (self.submitted, self.encoded)
    }
}
