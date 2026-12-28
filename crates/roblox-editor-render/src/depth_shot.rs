//! How far the drawn world is from the camera, pixel by pixel: what a film
//! needs to lay something into its picture afterwards, behind and in front of
//! what stands there. Solid things only; glass, water and effects have none.
use crate::render::Renderer;
use egui_wgpu::wgpu;
use roblox_editor_core::mech;

/// The farthest distance told apart, in studs.
pub const FAR: f32 = 10_000.0;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
const SHADER: &str = "
@group(0) @binding(0) var depth: texture_depth_multisampled_2d;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}
@fragment fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(textureLoad(depth, vec2<i32>(at.xy), 0), 0.0, 0.0, 1.0);
}";

/// The distance along the camera's view as 16 bits: a logarithm from the near
/// plane to `FAR`, the same share finer everywhere (0.02 %). 0 is the sky.
/// `drawn` is the reversed depth, near / distance.
pub fn code(drawn: f32) -> u16 {
    if drawn <= 0.0 {
        return 0;
    }
    let far = (1.0 / drawn).ln() / (FAR / mech::NEAR).ln();
    1 + (far.clamp(0.0, 1.0) * 65534.0).round() as u16
}

/// The distance a code stands for. None is the sky.
pub fn studs(code: u16) -> Option<f32> {
    (code > 0).then(|| mech::NEAR * (FAR / mech::NEAR).powf(f32::from(code - 1) / 65534.0))
}

/// Reads the depth of pictures of one size.
pub struct DepthShot {
    samples: u32,
    size: [u32; 2],
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    buffer: wgpu::Buffer,
    row: u32,
}

impl DepthShot {
    fn new(device: &wgpu::Device, size: [u32; 2], samples: u32) -> Self {
        let source = if samples == 1 {
            SHADER.replace("texture_depth_multisampled_2d", "texture_depth_2d")
        } else {
            SHADER.to_owned()
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("film depth"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("film depth"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: samples > 1,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("film depth"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("film depth"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(FORMAT.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("film depth"),
            size: extent(size),
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("film depth"),
            size: u64::from(row) * u64::from(size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Self {
            samples,
            size,
            layout,
            pipeline,
            view: texture.create_view(&Default::default()),
            texture,
            buffer,
            row,
        }
    }
}

fn extent([width, height]: [u32; 2]) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

/// The depth of the picture `renderer` drew last, as `code` tells it: two
/// bytes a pixel, low byte first, rows from the top. `kept` holds what the
/// next picture of the same size needs again.
pub fn read(
    kept: &mut Option<DepthShot>,
    rs: &egui_wgpu::RenderState,
    renderer: &Renderer,
) -> Result<Vec<u8>, String> {
    let (depth, size, samples) = renderer.drawn_depth().ok_or("nothing was drawn")?;
    if kept
        .as_ref()
        .is_none_or(|k| k.size != size || k.samples != samples)
    {
        *kept = Some(DepthShot::new(&rs.device, size, samples));
    }
    let shot = kept.as_ref().ok_or("nothing was drawn")?;
    let bound = rs.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("film depth"),
        layout: &shot.layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(depth),
        }],
    });
    let mut encoder = rs.device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("film depth"),
            timestamp_writes: crate::gpu_timing::pass("gpu: film depth").render(),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &shot.view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&shot.pipeline);
        pass.set_bind_group(0, &bound, &[]);
        pass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        shot.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &shot.buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(shot.row),
                rows_per_image: Some(size[1]),
            },
        },
        extent(size),
    );
    rs.queue.submit([encoder.finish()]);
    let slice = shot.buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    crate::gpu_health::wait(&rs.device)?;
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let out = {
        let data = slice.get_mapped_range().map_err(|e| e.to_string())?;
        data.chunks_exact(shot.row as usize)
            .flat_map(|row| row[..size[0] as usize * 4].chunks_exact(4))
            .flat_map(|p| code(f32::from_le_bytes([p[0], p[1], p[2], p[3]])).to_le_bytes())
            .collect()
    };
    shot.buffer.unmap();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_distance_comes_back_from_its_code_and_the_sky_has_none() {
        assert_eq!(code(0.0), 0);
        assert_eq!(studs(0), None);
        for d in [0.1f32, 0.5, 4.0, 37.5, 900.0, 9_999.0] {
            let back = studs(code(mech::NEAR / d)).unwrap();
            assert!((back - d).abs() / d < 3e-4, "{d} came back as {back}");
        }
        assert_eq!(code(mech::NEAR / 1e6), 65535);
    }
}
