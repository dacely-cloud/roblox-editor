//! Sample the colour maps bound for the picture. An EditableImage can have
//! newer pixels waiting, and the texture view may expose only completed mips.
//! Each requested sample draws one point into a temporary readback image.

use super::{wgpu, Renderer};
use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

/// One colour-map lookup, after the draw's UV transform and before edge clamping.
#[derive(Clone, Copy, Debug)]
pub struct PartAlpha {
    /// The texture slot on the displayed PartDraw.
    pub texture: u32,
    pub uv: [f32; 2],
    /// UV changes across one picture pixel in X and Y.
    pub dx: [f32; 2],
    pub dy: [f32; 2],
    /// An untiled decal ends at the image edges. Other maps repeat.
    pub clamp: bool,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Point {
    clip: [f32; 2],
    uv: [f32; 2],
    dx: [f32; 2],
    dy: [f32; 2],
    edge: u32,
    // Only the CPU uses the last word, to group points by bind group.
    texture: u32,
}

const SHADER: &str = r#"
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var tex_sampler: sampler;

struct Lookup {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(flat) uv: vec2<f32>,
    @location(1) @interpolate(flat) dx: vec2<f32>,
    @location(2) @interpolate(flat) dy: vec2<f32>,
    @location(3) @interpolate(flat) edge: u32,
};

@vertex fn vs(@location(0) clip: vec2<f32>, @location(1) uv: vec2<f32>,
              @location(2) dx: vec2<f32>, @location(3) dy: vec2<f32>,
              @location(4) edge: u32) -> Lookup {
    return Lookup(vec4<f32>(clip, 0.0, 1.0), uv, dx, dy, edge);
}

@fragment fn fs(p: Lookup) -> @location(0) f32 {
    let pad = 0.5 / vec2<f32>(textureDimensions(tex));
    let uv = select(p.uv, clamp(p.uv, pad, vec2<f32>(1.0) - pad), p.edge != 0u);
    return textureSampleGrad(tex, tex_sampler, uv, p.dx, p.dy).a;
}
"#;

const LABEL: Option<&str> = Some("part alpha");
const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const STRIDE: u64 = std::mem::size_of::<Point>() as u64;

fn pipeline(device: &wgpu::Device, textures: &wgpu::BindGroupLayout) -> wgpu::RenderPipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: LABEL,
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: LABEL,
        bind_group_layouts: &[Some(textures)],
        ..Default::default()
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: LABEL,
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: STRIDE,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x2, 4 => Uint32],
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::PointList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(FORMAT.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn pitch(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

impl Renderer {
    /// Read the displayed colour-map alpha for every request, in order. The
    /// caller applies part and vertex opacity. Only the pipeline is retained.
    pub fn sample_part_alpha(
        &self,
        rs: &egui_wgpu::RenderState,
        samples: &[PartAlpha],
    ) -> Result<Vec<f32>, String> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        if self.pool.queue != rs.queue {
            return Err("Part alpha requested from another renderer device".into());
        }
        if let Some(missing) = samples
            .iter()
            .find(|s| s.texture as usize >= self.textures.len())
        {
            return Err(format!("Missing part texture slot {}", missing.texture));
        }
        // Bound each transfer by the device's texture, vertex buffer, copy
        // buffer and draw range. Continue until every sample has been read.
        let limits = rs.device.limits();
        let side = limits.max_texture_dimension_2d;
        let bytes = limits.max_buffer_size.min(isize::MAX as u64);
        let rows = u64::from(side).min(bytes / u64::from(pitch(side)));
        let batch = (rows * u64::from(side))
            .min(bytes / STRIDE)
            .min(u64::from(u32::MAX));
        if batch == 0 {
            return Err("Part alpha readback does not fit this device".into());
        }
        let pipeline = self
            .part_alpha
            .get_or_init(|| pipeline(&rs.device, &self.tex_layout));
        let mut out = Vec::with_capacity(samples.len());
        for group in samples.chunks(batch as usize) {
            let height = (group.len() as u32).div_ceil(side);
            let width = (group.len() as u32).div_ceil(height);
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            self.alpha_batch(rs, pipeline, size, group, &mut out)?;
        }
        Ok(out)
    }

    fn alpha_batch(
        &self,
        rs: &egui_wgpu::RenderState,
        pipeline: &wgpu::RenderPipeline,
        size: wgpu::Extent3d,
        samples: &[PartAlpha],
        out: &mut Vec<f32>,
    ) -> Result<(), String> {
        // Sorting changes only the draw order. Each point still writes to
        // the centre of the pixel numbered by its original request.
        let w = size.width;
        let mut points: Vec<_> = samples
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let x = ((i as u32 % w) as f32 + 0.5) / w as f32;
                let y = ((i as u32 / w) as f32 + 0.5) / size.height as f32;
                Point {
                    clip: [2.0 * x - 1.0, 1.0 - 2.0 * y],
                    uv: s.uv,
                    dx: s.dx,
                    dy: s.dy,
                    edge: u32::from(s.clamp),
                    texture: s.texture,
                }
            })
            .collect();
        points.sort_unstable_by_key(|p| p.texture);
        let device = &rs.device;
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: LABEL,
            contents: bytemuck::cast_slice(&points),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: LABEL,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: LABEL,
                timestamp_writes: crate::gpu_timing::pass("gpu: part alpha").render(),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_vertex_buffer(0, vertices.slice(..));
            let mut first = 0;
            for group in points.chunk_by(|a, b| a.texture == b.texture) {
                let end = first + group.len() as u32;
                pass.set_bind_group(0, &self.textures[group[0].texture as usize], &[]);
                pass.draw(first..end, 0..1);
                first = end;
            }
        }
        drop(points);
        let row = pitch(w);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: LABEL,
            size: u64::from(row) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            size,
        );
        let (tx, rx) = std::sync::mpsc::channel();
        encoder.map_buffer_on_submit(&buffer, wgpu::MapMode::Read, .., move |result| {
            let _ = tx.send(result);
        });
        // A frame can still have encoders held by the render thread.
        // Submit those first, once for the entire group of texture slots.
        crate::render_thread::wait();
        rs.queue.submit([encoder.finish()]);
        crate::gpu_health::wait(device)?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        {
            let mapped = buffer
                .slice(..)
                .get_mapped_range()
                .map_err(|e| e.to_string())?;
            let values = mapped
                .chunks_exact(row as usize)
                .flat_map(|bytes| bytes[..w as usize * 4].chunks_exact(4))
                .take(samples.len());
            out.extend(values.map(bytemuck::pod_read_unaligned::<f32>));
        }
        buffer.unmap();
        Ok(())
    }
}
