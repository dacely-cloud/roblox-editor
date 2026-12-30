//! Bounded reuse of host-visible memory for large streamed texture levels.
//! Queue::write_texture allocates a staging buffer per call. On Vulkan a
//! single allocation while walking into a sharper mip took tens of ms.

use super::wgpu;
use roblox_editor_core::mech::{
    SURFACE_STAGING_MIN_BYTES, SURFACE_STAGING_SLOTS, TEXTURE_UPLOAD_BUDGET_BYTES,
    WEBGL_TEXTURE_FRAME_BYTES, WEBGL_TEXTURE_SINGLE_BYTES, WEBGL_TEXTURE_STRIP_BYTES,
};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc};

struct Slot {
    buffer: wgpu::Buffer,
    mapped: Arc<AtomicBool>,
}

pub(super) struct Pool {
    enabled: bool,
    webgl: bool,
    slots: Vec<Slot>,
}

impl Pool {
    pub(super) fn new(caps: &crate::gpu_caps::GpuCaps) -> Self {
        let enabled = cfg!(any(target_os = "linux", target_os = "windows"))
            && caps.backend == wgpu::Backend::Vulkan
            && !caps.is_low_vram()
            && caps.limits.max_buffer_size >= TEXTURE_UPLOAD_BUDGET_BYTES as u64;
        let webgl = cfg!(target_arch = "wasm32") && caps.backend == wgpu::Backend::Gl;
        Self { enabled, webgl, slots: Vec::new() }
    }

    /// On the first partial write, wgpu must initialize the whole mip.
    /// A renderable RGBA8 surface lets it clear on the GPU instead of
    /// sending a second copy of the entire level filled with zeroes.
    pub(super) fn usage(&self, stream: bool, width: u32, height: u32) -> wgpu::TextureUsages {
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        if self.webgl && stream && u64::from(width) * u64::from(height) > (WEBGL_TEXTURE_SINGLE_BYTES / 4) as u64 {
            usage |= wgpu::TextureUsages::RENDER_ATTACHMENT;
        }
        usage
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
    /// Synchronous loads have no subsequent frame to resume on.
    pub(super) fn room(&self, frame: usize, level: usize) -> usize {
        if self.pool.webgl && frame != usize::MAX && level > WEBGL_TEXTURE_SINGLE_BYTES {
            frame.min(WEBGL_TEXTURE_FRAME_BYTES)
        } else {
            frame
        }
    }

    pub(super) fn write(&mut self, mut dest: wgpu::TexelCopyTextureInfo<'_>, data: &[u8], mut size: wgpu::Extent3d) {
        let blocks = dest.texture.format().is_compressed();
        let down = dest.texture.format().block_dimensions().1;
        let pitch = data.len() as u32 / size.height.div_ceil(down);
        let mut layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pitch), rows_per_image: None };
        if self.pool.webgl && !blocks && data.len() > WEBGL_TEXTURE_SINGLE_BYTES {
            let row = pitch as usize;
            let rows = (WEBGL_TEXTURE_STRIP_BYTES / row).max(1);
            for strip in data.chunks(rows * row) {
                size.height = (strip.len() / row) as u32;
                self.queue.write_texture(dest, strip, layout, size);
                dest.origin.y += size.height;
            }
            return;
        }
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
        let _guard = gpu_check::lock();
        let Some((_instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let mut pool = Pool { enabled: true, webgl: false, slots: Vec::new() };
        let size = wgpu::Extent3d { width: 512, height: 1024, depth_or_array_layers: 1 };
        let bytes = (size.width * size.height * 4) as usize;
        let texture = || device.create_texture(&wgpu::TextureDescriptor {
            label: None, size, mip_level_count: 1, sample_count: 1,
            dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
        });
        let set = SlotTextures { color: texture(), packed: texture(), mask: Some(texture()), full_emission: true, limited: None, base: [0; 3] };
        let pixels: Vec<u8> = (0..bytes * 3).map(|i| ((i >> 14) ^ i) as u8).collect();
        let maps = [0, 1, 2].map(|i| &pixels[bytes * i..bytes * (i + 1)]);
        let room = bytes + bytes / 2;
        let (sent, base, _) = set.write_levels(pool.batch(&device, &queue), maps, 0, room);
        assert_eq!((sent, base), (room, [0, 1, 1]));
        crate::gpu_health::wait(&device).unwrap();
        assert_eq!(set.write_levels(pool.batch(&device, &queue), maps, sent, room), (room, [0; 3], false));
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
    fn webgl_finishes_a_large_level_before_showing_it() {
        use super::super::{gpu_check, SlotTextures};
        let _guard = gpu_check::lock();
        let Some((_instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let mut pool = Pool { enabled: false, webgl: true, slots: Vec::new() };
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT;
        assert!(!pool.usage(true, 1024, 1024).contains(attachment));
        assert!(!pool.usage(false, 2048, 2048).contains(attachment));
        assert!(pool.usage(true, 2048, 2048).contains(attachment));
        // Both chunks exceed a single transfer. The second ends in a
        // short strip and starts at a nonzero destination Y.
        let size = wgpu::Extent3d { width: 2048, height: 1793, depth_or_array_layers: 1 };
        let texture = |size: wgpu::Extent3d, mip_level_count| device.create_texture(&wgpu::TextureDescriptor {
            label: None, size, mip_level_count, sample_count: 1, dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: pool.usage(true, size.width, size.height) | wgpu::TextureUsages::COPY_SRC, view_formats: &[],
        });
        let set = SlotTextures {
            color: texture(size, 2), packed: texture(wgpu::Extent3d::default(), 1),
            mask: Some(texture(wgpu::Extent3d { width: 2, height: 2, depth_or_array_layers: 1 }, 2)),
            full_emission: true, limited: None, base: [0; 3],
        };
        let full = (size.width * size.height * 4) as usize;
        let small = (size.width / 2 * (size.height / 2) * 4) as usize;
        let data: Vec<u8> = (0..full + small).map(|i| ((i >> 13) ^ (i >> 21) ^ i) as u8).collect();
        // The coarse mask is full despite its zero alpha. One red value
        // in the finer level invalidates that proof when it is uploaded.
        let mut mask = [0; 20];
        for texel in mask.chunks_exact_mut(4) { texel[0] = u8::MAX; }
        mask[12] -= 1;
        let maps = [data.as_slice(), &[0; 4], &mask];
        let frame = TEXTURE_UPLOAD_BUDGET_BYTES;
        let batch = pool.batch(&device, &queue);
        assert_eq!(batch.room(usize::MAX, full), usize::MAX);
        assert_eq!(batch.room(frame, small), frame);
        let (first, base, full_emission) = set.write_levels(batch, maps, 0, frame);
        assert_eq!((first, base, full_emission), (small + 4 + 4, [1, 0, 1], true));
        let (second, base, full_emission) = set.write_levels(pool.batch(&device, &queue), maps, first, frame);
        assert_eq!((second, base, full_emission), (WEBGL_TEXTURE_FRAME_BYTES, [1, 0, 1], true));
        queue.submit([]);
        let (last, base, full_emission) = set.write_levels(pool.batch(&device, &queue), maps, first + second, frame);
        assert_eq!((second + last, base, full_emission), (full + 16, [0; 3], false));
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: full as u64, mapped_at_creation: false,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { bytes_per_row: Some(size.width * 4), ..Default::default() };
        enc.copy_texture_to_buffer(set.color.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &readback, layout }, size);
        queue.submit([enc.finish()]);
        readback.map_async(wgpu::MapMode::Read, .., |result| result.unwrap());
        crate::gpu_health::wait(&device).unwrap();
        let result = readback.slice(..).get_mapped_range().unwrap();
        assert!(result[..] == data[..full], "WebGL transfer shifted or replaced texels");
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
