//! Bounded reuse of host-visible memory for large streamed texture levels.
//! Queue::write_texture allocates a staging buffer per call. On Vulkan a
//! single allocation while walking into a sharper mip took tens of ms.

use super::wgpu;
use roblox_editor_core::mech::{SURFACE_STAGING_MIN_BYTES, SURFACE_STAGING_SLOTS, TEXTURE_UPLOAD_BUDGET_BYTES};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};

struct Slot {
    buffer: wgpu::Buffer,
    mapped: Arc<AtomicBool>,
}

pub(super) struct Pool {
    enabled: bool,
    slots: Vec<Slot>,
}

impl Pool {
    pub(super) fn new(caps: &crate::gpu_caps::GpuCaps) -> Self {
        let enabled = cfg!(any(target_os = "linux", target_os = "windows"))
            && caps.backend == wgpu::Backend::Vulkan
            && !caps.is_low_vram()
            && caps.limits.max_buffer_size >= TEXTURE_UPLOAD_BUDGET_BYTES as u64;
        Self { enabled, slots: Vec::new() }
    }

    fn acquire(&mut self, device: &wgpu::Device) -> Option<usize> {
        if !self.enabled || crate::gpu_health::oom_seen() {
            return None;
        }
        if let Some(i) = self.slots.iter().position(|slot| slot.mapped.load(Ordering::Acquire)) {
            return Some(i);
        }
        if self.slots.len() == SURFACE_STAGING_SLOTS {
            return None;
        }
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("surface mip upload"),
            size: TEXTURE_UPLOAD_BUDGET_BYTES as u64,
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        self.slots.push(Slot { buffer, mapped: Arc::new(AtomicBool::new(true)) });
        Some(self.slots.len() - 1)
    }

    pub(super) fn batch<'a>(&'a mut self, device: &'a wgpu::Device, queue: &'a wgpu::Queue) -> Batch<'a> {
        Batch { pool: self, device, queue, encoder: None, used: 0 }
    }
}

pub(super) struct Batch<'a> {
    pool: &'a mut Pool,
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    encoder: Option<(usize, wgpu::CommandEncoder)>,
    used: usize,
}

fn fits(used: usize, bytes: usize, pitch: u32) -> bool {
    bytes >= SURFACE_STAGING_MIN_BYTES && bytes <= TEXTURE_UPLOAD_BUDGET_BYTES - used
        && pitch.is_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

impl Batch<'_> {
    pub(super) fn write(&mut self, dest: wgpu::TexelCopyTextureInfo<'_>, data: &[u8], size: wgpu::Extent3d) {
        let pitch = size.width * 4;
        let mut layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pitch), rows_per_image: None };
        if fits(self.used, data.len(), pitch) {
            if self.encoder.is_none() {
                if let Some(i) = self.pool.acquire(self.device) {
                    let enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("surface mip copies") });
                    self.encoder = Some((i, enc));
                }
            }
            if let Some((i, enc)) = &mut self.encoder {
                let buffer = &self.pool.slots[*i].buffer;
                let end = self.used + data.len();
                // Every staged row is aligned. The next copy therefore starts
                // on both a map and a texel boundary, even across maps.
                layout.offset = self.used as u64;
                if let Ok(mut view) = buffer.get_mapped_range_mut(layout.offset..end as u64) {
                    view.copy_from_slice(data);
                    drop(view);
                    enc.copy_buffer_to_texture(wgpu::TexelCopyBufferInfo { buffer, layout }, dest, size);
                    self.used = end;
                    return;
                }
                layout.offset = 0;
            }
        }
        // Never block for an in-flight slot. Tiny, unaligned or over-budget
        // writes and other backends use the queue directly.
        self.queue.write_texture(dest, data, layout, size);
    }

    pub(super) fn finish(self) {
        if let Some((i, enc)) = self.encoder {
            let slot = &self.pool.slots[i];
            let ready = Arc::clone(&slot.mapped);
            ready.store(false, Ordering::Release);
            slot.buffer.unmap();
            enc.map_buffer_on_submit(&slot.buffer, wgpu::MapMode::Write, .., move |result| {
                ready.store(result.is_ok(), Ordering::Release);
            });
            self.queue.submit([enc.finish()]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_materials_resume_without_overwriting_previous_rows() {
        use super::super::{gpu_check, SlotTextures};
        let _guard = gpu_check::LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let mut pool = Pool { enabled: true, slots: Vec::new() };
        let size = wgpu::Extent3d { width: 512, height: 1024, depth_or_array_layers: 1 };
        let bytes = (size.width * size.height * 4) as usize;
        let texture = || device.create_texture(&wgpu::TextureDescriptor {
            label: None, size, mip_level_count: 1, sample_count: 1,
            dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
        });
        let set = SlotTextures { color: texture(), packed: texture(), mask: Some(texture()), limited: None, base: [0; 3] };
        let pixels: Vec<u8> = (0..bytes * 3).map(|i| ((i >> 14) ^ i) as u8).collect();
        let maps = [0, 1, 2].map(|i| &pixels[bytes * i..bytes * (i + 1)]);
        let room = bytes + bytes / 2;
        let (sent, base) = set.write_levels(pool.batch(&device, &queue), maps, 0, room);
        assert_eq!((sent, base), (room, [0, 1, 1]));
        crate::gpu_health::wait(&device).unwrap();
        assert_eq!(set.write_levels(pool.batch(&device, &queue), maps, sent, room), (room, [0; 3]));
        assert_eq!(pool.slots.len(), 1, "the second transfer must reuse the first buffer");

        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: pixels.len() as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        for (i, t) in [&set.color, &set.packed, set.mask.as_ref().unwrap()].iter().enumerate() {
            let layout = wgpu::TexelCopyBufferLayout {
                offset: (i * bytes) as u64, bytes_per_row: Some(size.width * 4), rows_per_image: None,
            };
            enc.copy_texture_to_buffer(t.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &readback, layout }, size);
        }
        queue.submit([enc.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        crate::gpu_health::wait(&device).unwrap();
        let result = readback.slice(..).get_mapped_range().unwrap();
        assert!(result[..] == pixels, "texture transfer changed a channel or row");
        drop(result);
        readback.unmap();
    }

    #[test]
    fn map_rows_must_fit_whole_and_aligned() {
        let last = TEXTURE_UPLOAD_BUDGET_BYTES - SURFACE_STAGING_MIN_BYTES;
        assert!(fits(last, SURFACE_STAGING_MIN_BYTES, 4096));
        assert!(!fits(last, SURFACE_STAGING_MIN_BYTES + 4096, 4096));
        assert!(!fits(0, SURFACE_STAGING_MIN_BYTES, 4092));
        assert!(!fits(0, 4, 4));
    }
}
