//! The existing uniform is the first page. Every following page is one
//! RGBA32UI row containing the same records and masks. No reordering and
//! no per-pixel limit on the number of contributing pages.
use super::{LightRaw, UNIFORM_MAX_LIGHTS as PAGE};
use crate::light_cells::UniformGrid;
use egui_wgpu::wgpu;
use std::mem::size_of;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Row {
    lights: [LightRaw; PAGE],
    grid: UniformGrid,
}

const BYTES: usize = size_of::<Row>();
const TEXELS: u32 = (BYTES / size_of::<[u32; 4]>()) as u32;
const _: () = assert!(BYTES.is_multiple_of(size_of::<[u32; 4]>()));

impl Row {
    fn of(lights: &[LightRaw]) -> Self {
        let mut row = Self { lights: [LightRaw::default(); PAGE], grid: UniformGrid::new(lights) };
        row.lights[..lights.len()].copy_from_slice(lights);
        row
    }
}

/// The storage path binds both per-lamp data (1) and shadow slots (17).
/// One fragment storage binding alone cannot represent that layout.
pub(crate) fn supports_storage(limits: &wgpu::Limits) -> bool {
    limits.max_storage_buffers_per_shader_stage >= 2
}

pub(crate) fn binding() -> wgpu::BindingType {
    wgpu::BindingType::Texture {
        sample_type: wgpu::TextureSampleType::Uint,
        view_dimension: wgpu::TextureViewDimension::D2Array,
        multisampled: false,
    }
}

/// Invoke only on the uniform path. Powers of two avoid repeated allocations
/// for small count changes. The actual number of allocated rows is readable
/// from the texture, so an inactive view can be restored without growing it.
fn shape(device: &wgpu::Device, rows: usize) -> Result<wgpu::Extent3d, String> {
    let limits = device.limits();
    let side = limits.max_texture_dimension_2d as usize;
    let layers = limits.max_texture_array_layers as usize;
    if rows > side.saturating_mul(layers) || TEXELS as usize > side {
        return Err(format!("cannot allocate {rows} light rows in a {side}×{side}×{layers} texture"));
    }
    let capacity = rows.next_power_of_two().min(side.saturating_mul(layers));
    let depth = crate::gpu_caps::safe_d2_array_layers(device, capacity.div_ceil(side) as u32);
    let height = capacity.div_ceil(depth as usize) as u32;
    Ok(wgpu::Extent3d {
        width: TEXELS, height, depth_or_array_layers: depth,
    })
}

fn texture(device: &wgpu::Device, size: wgpu::Extent3d) -> wgpu::TextureView {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("lamp pages"),
        size, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba32Uint,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    }).create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default()
    })
}

pub(crate) fn empty(device: &wgpu::Device) -> wgpu::TextureView {
    texture(device, wgpu::Extent3d {
        width: 1, height: 1, depth_or_array_layers: crate::gpu_caps::safe_d2_array_layers(device, 1),
    })
}

pub(super) struct Pages {
    pub(super) view: wgpu::TextureView,
    scratch: Vec<Row>,
}

impl Pages {
    pub(super) fn new(device: &wgpu::Device) -> Self {
        Self { view: empty(device), scratch: Vec::new() }
    }

    pub(super) fn grow(&mut self, device: &wgpu::Device, count: usize) -> Result<bool, String> {
        u32::try_from(count).map_err(|_| format!("cannot address {count} lights with u32 indices"))?;
        let rows = count.div_ceil(PAGE).saturating_sub(1);
        let t = self.view.texture();
        if rows == 0 || (t.width() == TEXELS && rows <= t.height() as usize * t.depth_or_array_layers() as usize) {
            return Ok(false);
        }
        let size = shape(device, rows)?;
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let next = texture(device, size);
        let invalid = crate::gpu_caps::pop_error_scope(validation);
        let failed = crate::gpu_caps::pop_error_scope(oom);
        if let Some(error) = invalid.or(failed) {
            return Err(format!("allocating {rows} rows for {count} lights failed: {error}"));
        }
        self.view = next;
        Ok(true)
    }

    /// Combine adjacent changed pages. A removed tail is excluded by the
    /// exact count in the header. No upload is necessary for discarded rows.
    pub(super) fn upload(&mut self, queue: &wgpu::Queue, uniform: &wgpu::Buffer,
        previous: &mut Vec<LightRaw>, lights: &[LightRaw]) -> bool {
        let count_changed = lights.len() != previous.len();
        let mut dirty = 0..0;
        let moved = super::sync_lights(previous, lights, |offset, bytes| {
            let stride = size_of::<[LightRaw; PAGE]>();
            let start = offset as usize;
            if start < stride {
                queue.write_buffer(uniform, offset, &bytes[..bytes.len().min(stride - start)]);
            }
            dirty = (start / stride)..(start + bytes.len()).div_ceil(stride);
        });
        if !count_changed && dirty.is_empty() { return false; }
        if count_changed || (moved && dirty.start == 0) {
            let head = &lights[..lights.len().min(PAGE)];
            let mut grid = UniformGrid::new(head);
            grid.set_total(lights.len() as u32);
            queue.write_buffer(uniform, super::UNIFORM_GRID_OFFSET as u64, bytemuck::bytes_of(&grid));
        }
        let t = self.view.texture();
        let height = t.height() as usize;
        let mut page = dirty.start.max(1);
        while page < dirty.end {
            let y = (page - 1) % height;
            let z = (page - 1) / height;
            let n = (dirty.end - page).min(height - y);
            let end = ((page + n) * PAGE).min(lights.len());
            self.scratch.clear();
            self.scratch.extend(lights[page * PAGE..end].chunks(PAGE).map(Row::of));
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d { x: 0, y: y as u32, z: z as u32 },
                    ..t.as_image_copy()
                },
                bytemuck::cast_slice(&self.scratch),
                wgpu::TexelCopyBufferLayout {
                    offset: 0, bytes_per_row: Some(BYTES as u32), rows_per_image: None,
                },
                wgpu::Extent3d { width: TEXELS, height: n as u32, depth_or_array_layers: 1 },
            );
            page += n;
        }
        true
    }
}

/// Shader coordinates must come from the same logical extents as the
/// CPU upload, including the direction tiles absent from some builds.
pub(crate) fn source() -> String {
    let dims = crate::lightgrid::dims();
    let local = crate::lightgrid::local_dims(dims)[1];
    let [x, y, z] = dims;
    format!("const SKY_DIMS: vec3<f32> = vec3<f32>({x}.0, {z}.0, {y}.0);\n\
             const SKY_START: f32 = {local}.0;\n{}", include_str!("lamp_pages.wgsl"))
}
