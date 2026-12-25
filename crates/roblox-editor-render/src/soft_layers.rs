//! Large see-through layers (mist, smoke, light shafts) at a quarter of the picture's width and
//! height, where a processor draws the picture.
//!
//! Every layer costs its whole surface shading at every pixel it covers, however little changes
//! from one pixel to the next. So each large one is shaded into tiles of its own first, one for
//! its front and one for its back faces, and in the picture a pixel takes the value between the
//! four tile texels round it. A pixel does so only where all four lie on the same surface and
//! hardly differ ([`SAME`]); at an edge, a fold, a shadow's border or a fine pattern it is shaded
//! as ever. The layers keep their order and their depth test. Glass, water, and surfaces with
//! relief or gloss have no tiles.

use egui_wgpu::wgpu;
use glam::{Mat4, Vec3, Vec4};

use crate::render::DEPTH_FORMAT;

/// Pixels per tile texel, each way.
pub const STEP: u32 = 4;
/// Layers with tiles in one picture, the largest first.
pub const MOST: usize = 32;
/// The part of the picture a layer must reach over to have tiles.
pub const LARGE: f32 = 0.04;
/// How far the four texels may lie apart, in steps of the scene's ten bits.
const SAME: f32 = 12.0;
pub const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const DISTANCE: wgpu::TextureFormat = wgpu::TextureFormat::R32Float;
/// A uniform buffer's dynamic offsets are multiples of this everywhere.
const SLOT: u64 = 256;
const SLOT_BYTES: usize = 32;
/// Tiles beside each other in the one texture that holds them all, so that one pass draws them.
const ACROSS: u32 = 8;

/// Appended to the see-through parts' shader for `fs_soft_tile`.
pub const TILE_SHADER: &str = r"
struct SoftTile { @location(0) color: vec4<f32>, @location(1) distance: f32 };
@fragment
fn fs_soft_tile(in: PartOut) -> SoftTile {
    ENC_OUT = true;
    return SoftTile(part_shade(in), in.clip.w);
}
";

/// Appended to the see-through parts' shader for `fs_soft_layer`.
pub fn layer_shader() -> String {
    format!("const SOFT_SAME: f32 = {SAME:?} / 1023.0;\n{LAYER_SHADER}")
}

const LAYER_SHADER: &str = r"
struct SoftSlot { step: vec2<f32>, size: vec2<i32>, front: vec2<i32>, back: vec2<i32> };
@group(3) @binding(0) var<uniform> soft: SoftSlot;
@group(3) @binding(1) var soft_color: texture_2d<f32>;
@group(3) @binding(2) var soft_distance: texture_2d<f32>;
@fragment
fn fs_soft_layer(in: PartOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    ENC_OUT = true;
    let at = in.clip.xy * soft.step - vec2<f32>(0.5);
    let i = clamp(vec2<i32>(floor(at)), vec2<i32>(0), soft.size - vec2<i32>(2));
    let f = at - vec2<f32>(i);
    let o = i + select(soft.back, soft.front, front);
    // The distance's reciprocal is linear over a flat face: off the line is off the surface.
    let da = textureLoad(soft_distance, o, 0).r;
    let db = textureLoad(soft_distance, o + vec2<i32>(1, 0), 0).r;
    let dc = textureLoad(soft_distance, o + vec2<i32>(0, 1), 0).r;
    let dd = textureLoad(soft_distance, o + vec2<i32>(1, 1), 0).r;
    let d = mix(mix(da, db, f.x), mix(dc, dd, f.x), f.y);
    let a = textureLoad(soft_color, o, 0);
    let b = textureLoad(soft_color, o + vec2<i32>(1, 0), 0);
    let c = textureLoad(soft_color, o + vec2<i32>(0, 1), 0);
    let e = textureLoad(soft_color, o + vec2<i32>(1, 1), 0);
    let apart = max(max(a, b), max(c, e)) - min(min(a, b), min(c, e));
    if (min(min(da, db), min(dc, dd)) > 0.0
        && abs(d - in.clip.w) <= 0.004 * in.clip.w
        && all(apart <= vec4<f32>(SOFT_SAME))) {
        let soft_value = mix(mix(a, b, f.x), mix(c, e, f.x), f.y);
        if (soft_value.a < 0.5 / 1024.0) {
            discard;
        }
        return soft_value;
    }
    return part_shade(in);
}
";

/// The bind group layout of `fs_soft_layer`'s group 3.
pub fn layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
    let texture = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("soft layers"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: std::num::NonZeroU64::new(SLOT_BYTES as u64),
                },
                count: None,
            },
            texture(1),
            texture(2),
        ],
    })
}

/// The tiles of one picture size.
pub struct Tiles {
    picture: [u32; 2],
    layers: usize,
    size: [u32; 2],
    color: wgpu::TextureView,
    distance: wgpu::TextureView,
    depth: wgpu::TextureView,
    group: wgpu::BindGroup,
}

/// Where a layer's front (0) or back (1) tile begins.
fn place(size: [u32; 2], layer: usize, back: u32) -> [u32; 2] {
    let tile = layer as u32 * 2 + back;
    [tile % ACROSS * size[0], tile / ACROSS * size[1]]
}

impl Tiles {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout, picture: [u32; 2], layers: usize) -> Self {
        let size = picture.map(|side| side.div_ceil(STEP).max(2));
        let view = |label, format, more| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0] * ACROSS,
                        height: size[1] * (layers as u32 * 2).div_ceil(ACROSS),
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | more,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let color = view("soft layer colours", COLOR, wgpu::TextureUsages::TEXTURE_BINDING);
        let distance = view("soft layer distances", DISTANCE, wgpu::TextureUsages::TEXTURE_BINDING);
        let slots = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("soft layer slots"),
            size: SLOT * layers as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        for layer in 0..layers {
            let [front, back] = [0, 1].map(|back| place(size, layer, back));
            let steps = [0, 1].map(|axis| (size[axis] as f32 / picture[axis] as f32).to_bits());
            let mut slot = [0u8; SLOT_BYTES];
            for (to, value) in slot.chunks_exact_mut(4).zip(steps.into_iter().chain(size).chain(front).chain(back)) {
                to.copy_from_slice(&value.to_le_bytes());
            }
            queue.write_buffer(&slots, SLOT * layer as u64, &slot);
        }
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("soft layers"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &slots, offset: 0, size: std::num::NonZeroU64::new(SLOT_BYTES as u64) }),
                },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&color) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&distance) },
            ],
        });
        let depth = view("soft layer depth", DEPTH_FORMAT, wgpu::TextureUsages::empty());
        Self { picture, layers, size, color, distance, depth, group }
    }

    pub fn fits(&self, picture: [u32; 2], layers: usize) -> bool {
        self.picture == picture && self.layers >= layers
    }

    /// The pass that shades the layers into their tiles.
    pub fn pass(&self, encoder: &mut wgpu::CommandEncoder) -> wgpu::RenderPass<'static> {
        let attachment = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
            })
        };
        encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("soft layers"),
                color_attachments: &[attachment(&self.color), attachment(&self.distance)],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime()
    }

    /// What is drawn next is a layer's front (0) or back (1) faces.
    pub fn aim(&self, pass: &mut wgpu::RenderPass, layer: usize, back: usize) {
        let ([x, y], [w, h]) = (place(self.size, layer, back as u32), self.size);
        pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
        pass.set_scissor_rect(x, y, w, h);
    }

    pub fn bind(&self, pass: &mut wgpu::RenderPass, layer: usize) {
        pass.set_bind_group(3, &self.group, &[(SLOT * layer as u64) as u32]);
    }
}

/// The share of the picture that the box of a part (its axes times half its size, its place from
/// the camera) reaches over, all of it when the box comes up to the camera.
pub fn reach(view_proj: Mat4, at: Vec3, half: [Vec3; 3]) -> f32 {
    let (mut low, mut high) = (Vec4::splat(f32::INFINITY), Vec4::splat(f32::NEG_INFINITY));
    for corner in 0..8 {
        let side = |axis: usize| if corner >> axis & 1 == 0 { half[axis] } else { -half[axis] };
        let clip = view_proj * (at + side(0) + side(1) + side(2)).extend(1.0);
        if clip.w <= 1e-3 {
            return 1.0;
        }
        low = low.min(clip / clip.w);
        high = high.max(clip / clip.w);
    }
    let span = (high.min(Vec4::ONE) - low.max(Vec4::NEG_ONE)).max(Vec4::ZERO);
    span.x * span.y * 0.25
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layer_reaches_over_what_its_box_covers() {
        let view_proj = Mat4::perspective_infinite_reverse_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.1);
        let half = |x: f32, y: f32| [Vec3::X * x, Vec3::Y * y, Vec3::Z * 0.01];
        let ahead = |x: f32| Vec3::new(x, 0.0, -10.0);
        assert!((reach(view_proj, ahead(0.0), half(5.0, 5.0)) - 0.25).abs() < 0.01);
        assert!((reach(view_proj, ahead(0.0), half(500.0, 5.0)) - 0.5).abs() < 0.01, "what lies beside the picture does not count");
        assert_eq!(reach(view_proj, ahead(90.0), half(5.0, 5.0)), 0.0);
        assert_eq!(reach(view_proj, Vec3::ZERO, half(5.0, 5.0)), 1.0, "the camera is inside");
    }
}
