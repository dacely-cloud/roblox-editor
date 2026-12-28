//! wgpu viewport renderer. Draws the scene into a float (HDR, MSAA-resolved)
//! target, then a post pass tone-maps it into the texture egui shows as an
//! image, so the 3D view docks like any other panel. The sun's shadow map is
//! drawn first.

#[path = "env_probe_gpu.rs"]
pub mod env_probe_gpu;
#[path = "view_lighting.rs"]
mod view_lighting;
#[path = "sky_env_filter.rs"]
mod sky_env_filter;
#[path = "ground_reflections.rs"]
mod ground_reflections;
pub use ground_reflections::{ground_reflection_bytes, ground_reflection_mips};
#[path = "sky_env_work.rs"]
pub(crate) mod sky_env_work;
#[path = "vf_render.rs"]
pub mod vf;
#[path = "static_cells.rs"]
mod static_cells;
#[path = "live_meshes.rs"]
mod live_meshes;
#[path = "scene_batches.rs"]
mod scene_batches;
#[path = "surface_staging.rs"]
mod surface_staging;
#[path = "surface_reflection.rs"]
mod surface_reflection;
#[cfg(not(target_arch = "wasm32"))]
#[path = "part_alpha.rs"]
mod part_alpha;
#[cfg(not(target_arch = "wasm32"))]
pub use part_alpha::PartAlpha;

use std::collections::{HashMap, HashSet};
use roblox_editor_core::time::Instant;

use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use glam::{Mat4, Vec3};
use rbx_dom_weak::types::Ref;
use wgpu::util::DeviceExt;

use roblox_editor_core::math::Xform;

/// Main viewport scene buffer: Studio's R10G10B10A2_UNORM holding
/// `sqrt(clamp(L * 0.25 * exposure, 0, 1))`, cutting MSAA bandwidth in half
/// and blending opaque, decals, and see-through parts in one pass.
const SCENE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;
/// Linear HDR float format for env probes, ViewportFrames, and PostFx buffers.
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// ...and the post pass writes display values (gamma 2.0) here.
const DISPLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub(crate) const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// EVSM moments of the local light shadow maps (Studio's warps of 5.54 keep
/// e^(2·5.54) under half float's 65504).
const LSHADOW_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// Linear normalized depth (`lin ∈ [0, 1]`) for local light static caches and
/// scratch compositing: 2 bytes/px (4× smaller than `Rgba16Float` moments) while
/// supporting partial per-face copies and `Min` blending on every backend.
const LSHADOW_LIN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// One face's uniforms for the light shadow pass, at a dynamic offset.
const LSHADOW_FACE_STRIDE: u64 = 256;
/// One blur pass's uniforms for a local light shadow face, at a dynamic offset.
const LSHADOW_BLUR_STRIDE: u64 = 256;
/// Tiles across each side of the local light shadow scratch atlas (4 × 4 = 16 faces per chunk).
const LSHADOW_BLUR_GRID: u32 = 4;
/// Floats per ShadowSlot (shader.wgsl): pos, tile, and the projected face's
/// clip x, y and w rows. 128 slots fit WebGL2's 16 KB uniform block.
const LSHADOW_SLOT_FLOATS: usize = 5 * 4;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct LBlurRaw {
    /// [tile_x, tile_y, face_px, 0.0] in scratch `work_lin` / `blur` texels.
    tile_rect: [f32; 4],
    /// [atlas_x, atlas_y, 0.0, 0.0] in `moments_tex` atlas texels.
    atlas_rect: [f32; 4],
    /// H-blur integer tap weights: [center, ±1, ±2, ±3] (Studio EVSM_H_WEIGHTS).
    hw: [f32; 4],
    /// V-blur bilinear tap weights: [center, ±o1, ±o2, ±o3] (Studio EVSM_V_WEIGHTS).
    vw: [f32; 4],
    /// V-blur bilinear tap offsets: [o1, o2, o3, 0.0] (Studio EVSM_V_OFFSETS).
    vo: [f32; 4],
}

/// Studio's separable EVSM Gaussian weights & offsets (matching `sun_shadow.rs`):
/// `hw` runs across integer linear-depth taps (converting depth → EVSM moments
/// before blending, identical to `ShadowEvsmHBlurDFS`), and `vw`/`vo` runs down
/// with bilinear tap pairs (`ShadowEvsmVBlurLFS`).
fn lshadow_blur_kernel(face_px: u32) -> ([f32; 4], [f32; 4], [f32; 4]) {
    if face_px >= 256 {
        // Studio EVSM level 3 (7-tap Gaussian): H integer taps + V bilinear pairs.
        (
            [0.312_805_47, 0.234_604_1, 0.093_841_64, 0.015_151_52],
            [0.322_580_64, 0.338_709_68, 0.0, 0.0],
            [1.285_714_3, 0.0, 0.0, 0.0],
        )
    } else {
        // Studio EVSM level 2 (5-tap binomial [1,4,6,4,1]/16).
        (
            [0.375, 0.25, 0.0625, 0.0],
            [0.375, 0.3125, 0.0, 0.0],
            [1.2, 0.0, 0.0, 0.0],
        )
    }
}

const LSHADOW_BLUR_WGSL: &str = r#"
struct LBlurPass {
    tile_rect: vec4<f32>,
    atlas_rect: vec4<f32>,
    hw: vec4<f32>,
    vw: vec4<f32>,
    vo: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: LBlurPass;
@group(0) @binding(1) var lin_tex: texture_2d<f32>;
@group(1) @binding(0) var moments_tex: texture_2d<f32>;
@group(1) @binding(1) var moments_sampler: sampler;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    return vec4<f32>(f32(i32(i & 1u) * 4 - 1), f32(i32(i >> 1u) * 4 - 1), 0.0, 1.0);
}

fn lmoments(px: vec2<i32>, lo: vec2<i32>, hi: vec2<i32>) -> vec4<f32> {
    let lin = textureLoad(lin_tex, clamp(px, lo, hi), 0).r;
    let z = 2.0 * clamp(lin, 0.0, 1.0) - 1.0;
    let ep = exp(EVSM_POS_EXP * z);
    let en = -exp(-EVSM_NEG_EXP * z);
    return vec4<f32>(ep, ep * ep, en, en * en);
}

// Depth-to-EVSM horizontal blur across integer linear-depth taps (Studio ShadowEvsmHBlurDFS).
@fragment
fn fs_h(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let lo = vec2<i32>(i32(u.tile_rect.x), i32(u.tile_rect.y));
    let hi = lo + vec2<i32>(i32(u.tile_rect.z) - 1);
    let px = vec2<i32>(floor(p.xy));
    var sum = lmoments(px, lo, hi) * u.hw.x;
    if (u.hw.y > 0.0) {
        sum += (lmoments(px + vec2<i32>(1, 0), lo, hi) + lmoments(px - vec2<i32>(1, 0), lo, hi)) * u.hw.y;
    }
    if (u.hw.z > 0.0) {
        sum += (lmoments(px + vec2<i32>(2, 0), lo, hi) + lmoments(px - vec2<i32>(2, 0), lo, hi)) * u.hw.z;
    }
    if (u.hw.w > 0.0) {
        sum += (lmoments(px + vec2<i32>(3, 0), lo, hi) + lmoments(px - vec2<i32>(3, 0), lo, hi)) * u.hw.w;
    }
    return sum;
}

// Vertical EVSM blur with bilinear tap pairs into the final atlas (Studio ShadowEvsmVBlurLFS).
@fragment
fn fs_v(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let inv_size = 1.0 / vec2<f32>(textureDimensions(moments_tex));
    let local = p.xy - u.atlas_rect.xy;
    let lo = vec2<f32>(0.5);
    let hi = vec2<f32>(u.tile_rect.z - 0.5);
    var sum = textureSampleLevel(moments_tex, moments_sampler, (u.tile_rect.xy + clamp(local, lo, hi)) * inv_size, 0.0) * u.vw.x;
    if (u.vw.y > 0.0) {
        let d = vec2<f32>(0.0, u.vo.x);
        let a = (u.tile_rect.xy + clamp(local + d, lo, hi)) * inv_size;
        let b = (u.tile_rect.xy + clamp(local - d, lo, hi)) * inv_size;
        sum += (textureSampleLevel(moments_tex, moments_sampler, a, 0.0) + textureSampleLevel(moments_tex, moments_sampler, b, 0.0)) * u.vw.y;
    }
    if (u.vw.z > 0.0) {
        let d = vec2<f32>(0.0, u.vo.y);
        let a = (u.tile_rect.xy + clamp(local + d, lo, hi)) * inv_size;
        let b = (u.tile_rect.xy + clamp(local - d, lo, hi)) * inv_size;
        sum += (textureSampleLevel(moments_tex, moments_sampler, a, 0.0) + textureSampleLevel(moments_tex, moments_sampler, b, 0.0)) * u.vw.z;
    }
    if (u.vw.w > 0.0) {
        let d = vec2<f32>(0.0, u.vo.z);
        let a = (u.tile_rect.xy + clamp(local + d, lo, hi)) * inv_size;
        let b = (u.tile_rect.xy + clamp(local - d, lo, hi)) * inv_size;
        sum += (textureSampleLevel(moments_tex, moments_sampler, a, 0.0) + textureSampleLevel(moments_tex, moments_sampler, b, 0.0)) * u.vw.w;
    }
    return sum;
}
"#;

/// Compact 4×4 big-face scratch workspace (`1024²` on desktop, `512²` on weak/web)
/// shared across static-caster rasterization, mover compositing, and separable
/// EVSM warp+blur so we never allocate a full-atlas depth buffer or duplicate
/// `Rgba16Float` static atlas.
struct LShadowWork {
    lin_tex: wgpu::Texture,
    lin_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    _blur_tex: wgpu::Texture,
    blur_view: wgpu::TextureView,
    buf: wgpu::Buffer,
    h_bg: wgpu::BindGroup,
    pass_bg: wgpu::BindGroup,
    v_bg: wgpu::BindGroup,
    h_pipe: wgpu::RenderPipeline,
    v_pipe: wgpu::RenderPipeline,
}

/// Camera-local names and projections. The atlas pixels stay put.
#[derive(Default)]
struct ParkedShadows {
    owner: std::sync::Weak<()>,
    places: HashMap<usize, crate::lshadow::Place>,
    planner: crate::lshadow::Planner,
    sizes: Vec<crate::lshadow::ChartSize>,
    slot_data: Vec<f32>,
}

/// The local light shadow atlas for Realistic lighting: the faces as
/// sampled (`moments`, blurred EVSM `Rgba16Float`), and each face's static
/// casters cached as 16-bit linear depth (`statics`, `R16Float`), composited
/// with moving casters in the compact `work` scratch grid and filtered via
/// separable EVSM blur (lshadow.rs).
pub struct LightShadows {
    moments_view: wgpu::TextureView,
    statics_tex: wgpu::Texture,
    sampler: wgpu::Sampler,
    /// The faces' corner in the moments texture: below the sun's cascades when
    /// they share its atlas.
    top: u32,
    /// Small face side in texels (`LSHADOW_FACE * scale`); big faces are `unit * 2`.
    unit: u32,
    /// Compact scratch depth + linear-depth + separable EVSM blur resources (None when disabled).
    work: Option<LShadowWork>,
    /// ShadowSlot per light.
    slots_buf: wgpu::Buffer,
    /// What slots_buf holds.
    slot_data: Vec<f32>,
    /// LFace per face, read at a dynamic offset.
    face_buf: wgpu::Buffer,
    face_layout: wgpu::BindGroupLayout,
    face_bg: wgpu::BindGroup,
    /// Which faces to redraw (lshadow.rs).
    planner: crate::lshadow::Planner,
    owner: std::sync::Weak<()>,
    parked: Vec<ParkedShadows>,
    slots_dirty: bool,
    /// Where each light's faces sit, and each slot's Studio chart size.
    atlas: crate::lshadow::Atlas,
    sizes: Vec<crate::lshadow::ChartSize>,
    /// True when the atlas is a 1x1 dummy (tight bindings / mobile budget); never render into it.
    disabled: bool,
}

impl LightShadows {
    /// `shared`: the sun's atlas and its rows for the light faces, for devices
    /// without a texture unit to spare for an atlas of their own.
    fn new(device: &wgpu::Device, caps: &crate::gpu_caps::GpuCaps, disabled: bool, storage_buffers: bool, shared: Option<(wgpu::TextureView, crate::sun_shadow::LightArea)>) -> Self {
        // Mobile devices never render light shadows; avoid allocating unused
        // VRAM. On capable desktop GPUs,
        // double the atlas to 4096 (128 px small / 256 px big faces, matching
        // Studio's 128-384 px charts) while keeping the 160-block capacity and
        // storing static caches in 16-bit linear depth + a 1024² scratch grid
        // (~174 MB total vs Studio's ~220-250 MB local shadow budget).
        let scale = if !disabled
            && shared.is_none()
            && !cfg!(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))
            && !roblox_editor_core::roblox_editor_settings::weak_gpu()
            && caps.device_type != wgpu::DeviceType::Cpu
            && caps.limits.max_texture_dimension_2d >= roblox_editor_core::mech::LSHADOW_ATLAS * 2
        {
            2u32
        } else {
            1u32
        };
        let own = roblox_editor_core::mech::LSHADOW_ATLAS * scale;
        let [width, height] = if disabled { [1, 1] } else { shared.as_ref().map_or([own, own], |(_, a)| a.size) };
        let unit = roblox_editor_core::mech::LSHADOW_FACE * scale;
        let tex = |label: &str, [width, height]: [u32; 2], format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        use wgpu::TextureUsages as U;
        let (moments_view, top) = match shared {
            Some((view, area)) => (view, area.top),
            None => (tex("light shadow moments", [width, height], LSHADOW_FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING).create_view(&Default::default()), 0),
        };
        let statics_tex = tex("light shadow statics", [width, height], LSHADOW_LIN_FORMAT, U::COPY_SRC | U::COPY_DST);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("light shadow"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let n = roblox_editor_core::mech::LSHADOW_MAX_LIGHTS.max(1);
        let work = if disabled {
            None
        } else {
            let work_side = (unit * 2) * LSHADOW_BLUR_GRID;
            let lin_tex = tex(
                "light shadow work lin",
                [work_side; 2],
                LSHADOW_LIN_FORMAT,
                U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC | U::COPY_DST,
            );
            let lin_view = lin_tex.create_view(&Default::default());
            let depth_view = tex("light shadow work depth", [work_side; 2], DEPTH_FORMAT, U::RENDER_ATTACHMENT)
                .create_view(&Default::default());
            let blur_tex = tex("light shadow blur", [work_side; 2], LSHADOW_FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING);
            let blur_view = blur_tex.create_view(&Default::default());
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("light shadow blur passes"),
                size: (n as u64 * 6) * LSHADOW_BLUR_STRIDE,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let pass_entry = wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(std::mem::size_of::<LBlurRaw>() as u64),
                },
                count: None,
            };
            let pass_binding = wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(std::mem::size_of::<LBlurRaw>() as u64),
                }),
            };
            let pass_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("light shadow blur pass"),
                entries: &[pass_entry],
            });
            let h_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("light shadow blur h"),
                entries: &[
                    pass_entry,
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: false },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
            let v_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("light shadow blur v"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
            let pass_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("light shadow blur pass"),
                layout: &pass_bgl,
                entries: &[pass_binding.clone()],
            });
            let h_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("light shadow blur h"),
                layout: &h_bgl,
                entries: &[
                    pass_binding,
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&lin_view) },
                ],
            });
            let v_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("light shadow blur v"),
                layout: &v_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&blur_view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
                ],
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("light shadow blur"),
                source: wgpu::ShaderSource::Wgsl(
                    crate::gpu_caps::shader_for(
                        device,
                        &format!(
                            "const EVSM_POS_EXP: f32 = {:?};\nconst EVSM_NEG_EXP: f32 = {:?};\n{LSHADOW_BLUR_WGSL}",
                            roblox_editor_core::mech::EVSM_POS_EXP,
                            roblox_editor_core::mech::EVSM_NEG_EXP
                        ),
                    )
                    .into(),
                ),
            });
            let make_pipe = |label: &str, entry: &str, layouts: &[Option<&wgpu::BindGroupLayout>]| {
                let pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(label),
                    bind_group_layouts: layouts,
                    immediate_size: 0,
                });
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&pipe_layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs"),
                        compilation_options: Default::default(),
                        buffers: &[],
                    },
                    primitive: Default::default(),
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(entry),
                        compilation_options: Default::default(),
                        targets: &[Some(LSHADOW_FORMAT.into())],
                    }),
                    multiview_mask: None,
                    cache: crate::pipeline_cache::current(),
                })
            };
            let h_pipe = make_pipe("light shadow blur h", "fs_h", &[Some(&h_bgl)]);
            let v_pipe = make_pipe("light shadow blur v", "fs_v", &[Some(&pass_bgl), Some(&v_bgl)]);
            Some(LShadowWork { lin_tex, lin_view, depth_view, _blur_tex: blur_tex, blur_view, buf, h_bg, pass_bg, v_bg, h_pipe, v_pipe })
        };
        let slots_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light shadow slots"),
            size: (n * LSHADOW_SLOT_FLOATS * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | if storage_buffers { wgpu::BufferUsages::STORAGE } else { wgpu::BufferUsages::UNIFORM },
            mapped_at_creation: false,
        });
        let face_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light shadow faces"),
            size: n as u64 * 6 * LSHADOW_FACE_STRIDE,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let face_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("light shadow face"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(96),
                },
                count: None,
            }],
        });
        let face_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("light shadow face"),
            layout: &face_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &face_buf,
                    offset: 0,
                    size: wgpu::BufferSize::new(96),
                }),
            }],
        });
        Self {
            moments_view,
            statics_tex,
            sampler,
            top,
            unit,
            work,
            slots_buf,
            slot_data: vec![0.0; n * LSHADOW_SLOT_FLOATS],
            face_buf,
            face_layout,
            face_bg,
            planner: Default::default(), owner: Default::default(), parked: Vec::new(), slots_dirty: false,
            atlas: crate::lshadow::Atlas::new((width / (unit * 3)) as usize, (height / (unit * 2)) as usize),
            sizes: Vec::new(),
            disabled,
        }
    }

    /// Occupied rectangles survive a change of camera while there is room.
    /// Each view has its own chart sizes, projections and shadow fade ages.
    fn for_view(&mut self, owner: &std::sync::Arc<()>, preview: bool) -> bool {
        use std::mem::swap;
        let key = std::sync::Arc::as_ptr(owner);
        if self.owner.as_ptr() == key { return true; }
        let index = self.parked.iter().position(|p| p.owner.as_ptr() == key);
        if preview {
            // No mapped lights here. Retire only this camera's old maps.
            if let Some(i) = index { self.retire(i); }
            return false;
        }
        let mut other = index.map(|i| self.parked.swap_remove(i)).unwrap_or_default();
        other.slot_data.resize(self.slot_data.len(), 0.0);
        other.owner = std::mem::replace(&mut self.owner, std::sync::Arc::downgrade(owner));
        self.atlas.exchange(&mut other.places);
        swap(&mut self.planner, &mut other.planner);
        swap(&mut self.sizes, &mut other.sizes);
        swap(&mut self.slot_data, &mut other.slot_data);
        self.slots_dirty = true;
        if other.owner.strong_count() != 0 { self.parked.push(other); }
        true
    }

    fn retire(&mut self, index: usize) {
        for (_, p) in self.parked.swap_remove(index).places { self.atlas.release(p); }
    }

    fn prune(&mut self) {
        for i in (0..self.parked.len()).rev() {
            if self.parked[i].owner.strong_count() == 0 { self.retire(i); }
        }
        if self.owner.strong_count() == 0 { self.clear_current(); }
    }

    /// Offer inactive space only when needed, once for the whole pass.
    fn reserve(&mut self, slot: usize, big: bool, borrowed: &mut bool) -> Option<crate::lshadow::Place> {
        let atlas = &mut self.atlas;
        let free = atlas.reserve(slot, big);
        if free.is_some() || *borrowed || self.parked.is_empty() { return free; }
        for other in &self.parked {
            for &p in other.places.values() { atlas.release(p); }
        }
        *borrowed = true;
        atlas.reserve(slot, big)
    }

    /// Unused reservations are back now. Evict only faces an actual draw
    /// will overwrite, so waiting lights never displace a valid shadow.
    fn reclaim_parked(&mut self) {
        let atlas = &mut self.atlas;
        for ParkedShadows { places, planner, .. } in &mut self.parked {
            places.retain(|&slot, p| {
                if atlas.reclaim(slot, *p) { return true; }
                planner.evicted(slot);
                false
            });
        }
    }

    fn clear_current(&mut self) {
        for slot in self.atlas.retain(|_| false) { self.planner.forget(slot); }
    }

    /// A physical clear of the shared atlas also erased parked views.
    fn forget(&mut self) {
        self.clear_current();
        while !self.parked.is_empty() { self.retire(0); }
    }

    /// The six face view-projections of a light (shader.wgsl light_shadow
    /// projects onto the same faces): 93° frusta (Studio's
    /// 1/0.94896), near LSHADOW_NEAR, far its Range.
    fn faces(pos: Vec3, range: f32) -> [(Mat4, Vec3); 6] {
        let axes = [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z];
        let fov = 2.0 * roblox_editor_core::mech::LSHADOW_TAN_HALF_FOV.atan();
        let proj = Mat4::perspective_rh(fov, 1.0, roblox_editor_core::mech::LSHADOW_NEAR, range.max(roblox_editor_core::mech::LSHADOW_NEAR * 2.0));
        axes.map(|a| {
            let up = if a.y.abs() > 0.5 { Vec3::Z } else { Vec3::Y };
            (proj * Mat4::look_to_rh(pos, a, up), a)
        })
    }

    /// A directional SurfaceLight projects from a virtual point behind the
    /// emitting rectangle. The near plane is the rectangle itself.
    fn surface_face(light: &LightRaw, pos: Vec3, range: f32) -> Option<(Mat4, Vec3, Vec3, f32)> {
        let cos_half = light.dir[3];
        let half_extent = light.surface_u[3].max(light.surface_v[3]);
        if light.color[3] < 1.5 || !(0.0 < cos_half && cos_half < 1.0) || half_extent <= 0.0 {
            return None;
        }
        let half_angle = cos_half.acos();
        let near = (half_extent / half_angle.tan()).max(roblox_editor_core::mech::LSHADOW_NEAR);
        let far = near + range;
        if far <= near {
            return None;
        }
        let axis = Vec3::from_slice(&light.dir[..3]);
        let up = Vec3::from_slice(&light.surface_v[..3]);
        let origin = pos - axis * near;
        let vp = Mat4::perspective_rh(2.0 * half_angle, 1.0, near, far)
            * Mat4::look_to_rh(origin, axis, up);
        Some((vp, axis, origin, far.recip()))
    }
}

/// Seconds since the first light shadow was planned (lshadow.rs fades).
fn lshadow_clock() -> f64 {
    static T0: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
    T0.elapsed().as_secs_f64()
}
const SAMPLES: u32 = 4;
const SHADOW_SIZE: u32 = roblox_editor_core::mech::SHADOW_MAP_TEXELS;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub view_proj: [[f32; 4]; 4],
    pub inv_view_proj: [[f32; 4]; 4],
    pub cam_pos: [f32; 4],
    pub sun_dir: [f32; 4],
    pub sun_color: [f32; 4],
    pub ambient: [f32; 4],
    pub outdoor: [f32; 4],
    pub sky_top: [f32; 4],
    pub sky_horizon: [f32; 4],
    pub params: [f32; 4],
    pub fog: [f32; 4],
    pub fog_color: [f32; 4],
    pub cc: [f32; 4],
    pub cc_tint: [f32; 4],
    pub bloom: [f32; 4],
    /// The sun's shadow cascades (sun_shadow.rs): world to each tile's
    /// (u, v, depth), each sphere (centre, radius²), each tile in the atlas.
    pub sun_casc: [[[f32; 4]; 4]; 4],
    pub sun_sphere: [[f32; 4]; 4],
    pub sun_rect: [[f32; 4]; 4],
    pub sky_rot: [f32; 4],
    /// Skybox irradiance facing +X, −X, +Y, −Y, +Z, −Z, times EnvironmentDiffuseScale.
    pub env: [[f32; 4]; 6],
    /// RGB sky brightness by time of day. Renderer fills W with the signed
    /// ground reflection face width (negative for sky-level encoding).
    pub sky_tint: [f32; 4],
    /// Light grid (lightgrid.rs): xyz its first voxel, w studs out along the normal (0 = none yet).
    pub lightgrid: [f32; 4],
    /// Atmosphere (round 26): rgb the haze band colour (linear), w the
    /// band strength at the horizon (0 = no Atmosphere).
    pub atmos: [f32; 4],
    /// x EnvironmentSpecularScale (0 = no sky reflection), y roughness (round 26).
    pub env_spec: [f32; 4],
    /// Parts blocking local lights (round 26, lightocc.rs): xyz the grid's
    /// first voxel, w studs per voxel (0 = no grid).
    pub lightocc: [f32; 4],
    /// Atmosphere haze toward +X, −X, +Y, −Y, +Z, −Z (AdvSkyFS irradiance × FogColor).
    pub atmos_cube: [[f32; 4]; 6],
    /// x fogOffset.x, y fogOffset.y, z Glare, w Offset.
    pub atmos_sky: [f32; 4],
    /// xyz the glare's exponents per channel (from Decay).
    pub atmos_glare: [f32; 4],
    /// Studio's indoor environment light (AmbientCube[6..11]): the
    /// irradiance of textures/sky/indoor512 × EnvironmentDiffuseScale,
    /// +X, −X, +Y, −Y, +Z, −Z (Studio measurements "Environment light and AO").
    pub env_indoor: [[f32; 4]; 6],
    /// SkyGradientTop / Bottom (CB0[30] / [31]): the time-of-day sky
    /// levels c0², c1²; w EnvironmentDiffuse / SpecularScale.
    pub sky_grad: [[f32; 4]; 2],
    /// Lamp1: the back light (faces turned from Lamp0), rgb.
    pub lamp1: [f32; 4],
    /// Screen-space AO: x, y half the projection diagonal, z near plane, w
    /// Lighting.AmbientOcclusionIntensity (0 = off).
    pub ssao: [f32; 4],
    pub dof: [f32; 4],
    /// Render tuning: x shading detail (2 high, 1 medium, 0 low), y 1 =
    /// ROBLOX_EDITOR_PROBE_FLAT (a flat colour from every part, measuring the
    /// raster's cost without the shading), z the terrain probe, w Automatic.
    pub perf: [f32; 4],
    /// Studio's low-quality ambient terms with the environment cubes
    /// averaged into indoor and skylight contributions. Ambient .w is
    /// the low vertex shader's gloss byte, from our flat-material roughness.
    pub low_ambient: [f32; 4],
    /// Low skylight RGB with a main-view rain wave phase in w.
    pub low_outdoor: [f32; 4],
    /// Sun celestial body: xyz true astronomical sun direction, w tan(SunAngularSize/2) (0 = hidden).
    pub sun_disc: [f32; 4],
    /// Sun celestial body: xyz linear HDR sun colour (pre-texture, pre-atmos), w 1 = sample bound sun tex.
    pub sun_disc_color: [f32; 4],
    /// Moon celestial body: xyz moon direction, w tan(MoonAngularSize/2) (0 = hidden).
    pub moon_disc: [f32; 4],
    /// Moon celestial body: xyz linear HDR moon colour (pre-texture, pre-atmos), w 1 = sample bound moon tex.
    pub moon_disc_color: [f32; 4],
    /// Current camera-relative world to previous clip space.
    pub reflection_view: [[f32; 4]; 4],
    /// History confidence (zero disables), inverse encoding scale, exposed wetness, focal length.
    pub reflection: [f32; 4],
    /// x is the vertical distance to a valid shared reflection, zero otherwise.
    pub wet_view: [f32; 4],
}

/// One local light as the shader reads it (see `Light` in shader.wgsl).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, Default)]
pub struct LightRaw {
    pub pos_range: [f32; 4],
    pub color: [f32; 4],
    pub dir: [f32; 4],
    pub extra: [f32; 4],
    pub surface_u: [f32; 4],
    pub surface_v: [f32; 4],
}

/// Upload one contiguous span of changed words. Return whether the spatial
/// index needs a rebuild. A shorter list makes the old tail inaccessible.
fn sync_lights(previous: &mut Vec<LightRaw>, current: &[LightRaw], upload: impl FnOnce(u64, &[u8])) -> bool {
    let old = bytemuck::cast_slice::<_, u32>(previous);
    let words = bytemuck::cast_slice::<_, u32>(current);
    if old == words {
        return false;
    }
    let first = old.iter().zip(words).take_while(|(a, b)| a == b).count();
    let end = if words.len() > old.len() {
        words.len()
    } else {
        words.iter().zip(old).rposition(|(a, b)| a != b).map_or(first, |i| i + 1)
    };
    if first < end {
        let offset = std::mem::size_of_val(&words[..first]) as u64;
        upload(offset, bytemuck::cast_slice(&words[first..end]));
    }
    if previous.len() != current.len() {
        previous.clear();
        previous.extend_from_slice(current);
        return true;
    }
    let stride = std::mem::size_of::<LightRaw>() / std::mem::size_of::<u32>();
    let changed = first / stride..end.div_ceil(stride);
    let moved = changed.clone().any(|i| !crate::light_cells::same_bounds(&previous[i], &current[i]));
    previous[changed.clone()].copy_from_slice(&current[changed]);
    moved
}

/// The one pair of device buffers, including selection and cell upload
/// history. Use the same path for scene draws and deferred planar views.
#[derive(Default)]
struct DirectLights {
    uploaded: Vec<LightRaw>,
    cells: crate::light_cells::Cache,
}

impl DirectLights {
    fn upload(
        &mut self, queue: &wgpu::Queue, lamps: &wgpu::Buffer, cells: Option<&wgpu::Buffer>,
        lights: &[LightRaw], eye: [f32; 3],
    ) -> bool {
        let mut written = false;
        let moved = sync_lights(&mut self.uploaded, lights, |offset, bytes| {
            written = true;
            queue.write_buffer(lamps, offset, bytes);
        });
        if let Some(buf) = cells {
            let _scope = roblox_editor_core::bench::scope("r_light_cells");
            if let Some(words) = self.cells.update(lights, eye, moved) {
                queue.write_buffer(buf, 0, bytemuck::cast_slice(words));
            }
        }
        // Removing a tail changes the image without writing any lamp bytes.
        written || moved
    }
}

/// A browser keeps this many material layers of `side` in a third of what part
/// textures may take (colour, surface and glow: 10 bytes a texel, and their mips).
fn web_layers_fit(texture_budget: usize, layers: u32, side: u32) -> bool {
    layers.div_ceil(4) as usize * 4 * (side * side) as usize * 10 / 3 * 4 <= texture_budget / 3
}

pub use roblox_editor_core::vertex::Vertex;

/// Box-projected UVs for built-in shapes. Each face is seen from outside
/// with its image upright: the front face (−Z) has image-left at +X (the
/// part's right), matching the classic clothing-template layout.
fn box_uv(p: Vec3, n: Vec3) -> [f32; 2] {
    let a = n.abs();
    if a.x >= a.y && a.x >= a.z {
        if n.x > 0.0 {
            [0.5 - p.z, 0.5 - p.y]
        } else {
            [p.z + 0.5, 0.5 - p.y]
        }
    } else if a.y >= a.z {
        if n.y > 0.0 {
            [0.5 - p.x, 0.5 - p.z]
        } else {
            [0.5 - p.x, p.z + 0.5]
        }
    } else if n.z < 0.0 {
        [0.5 - p.x, 0.5 - p.y]
    } else {
        [p.x + 0.5, 0.5 - p.y]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LineVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InstanceRaw {
    r0: [f32; 4],
    r1: [f32; 4],
    r2: [f32; 4],
    size: [f32; 4],
    color: [f32; 4],
    extra: [f32; 4],
    uvt: [f32; 4],
    /// SurfaceAppearance emission: EmissiveTint² × EmissiveStrength.
    emissive: [f32; 4],
    /// SurfaceAppearance.Color (rgb, clamped 0..1) and w 1 + its
    /// `surface_look` slot for a part drawn with a SurfaceAppearance
    /// (Studio's per-instance constant beside the instance colour: a script
    /// tinting it only rewrites instance data).
    tint: [f32; 4],
}

/// The mesh detail policy stored on a MeshPart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MeshFidelity {
    Automatic,
    Precise,
    Performance,
}

impl MeshFidelity {
    pub fn from_enum(value: u32) -> Self {
        match value {
            1 => Self::Precise,
            2 => Self::Performance,
            _ => Self::Automatic,
        }
    }
}

/// How a texture combines with the part (shader `extra.w`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexMode {
    None,
    /// Over the part colour (clothing, SurfaceAppearance AlphaMode Overlay):
    /// transparent texels show Color.
    Over,
    /// A decal: the texture's own alpha, tinted by the colour.
    Decal,
    /// The texture alone, alpha ignored (MeshPart TextureID, SpecialMesh
    /// TextureId: Studio shows neither Color nor alpha through them).
    Opaque,
    /// SpecialMesh TextureId multiplied by its VertexColor.
    OpaqueTinted,
    /// SurfaceAppearance AlphaMode Transparency: blended by texel alpha
    /// (drawn with the see-through parts even at Transparency 0).
    Cutout,
    /// SurfaceAppearance AlphaMode TintMask: texel alpha says where Color
    /// tints the texture; the part stays opaque.
    TintMask,
    /// SurfaceAppearance AlphaMode Opaque: the texture times its Color, as if
    /// every texel's alpha were 1 (Creator docs).
    Solid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MeshKind {
    Block = 0,
    Ball = 1,
    Cylinder = 2,
    Wedge = 3,
    CornerWedge = 4,
}

/// One part as the renderer sees it.
#[derive(Debug, Clone, Copy)]
pub struct PartDraw {
    pub xf: Xform,
    pub size: Vec3,
    /// Linear RGB.
    pub color: [f32; 3],
    pub alpha: f32,
    pub mesh: MeshKind,
    /// 0 plastic, 1 neon, 2 smooth, 3 glass.
    pub material: f32,
    pub placeholder: bool,
    /// Reflectance (0..1): the sky's reflection mixed into the colour.
    pub reflectance: f32,
    /// A loaded mesh (index from [`Renderer::add_mesh`]) drawn instead of `mesh`.
    pub custom_mesh: Option<u32>,
    /// A texture from [`Renderer::add_texture`].
    pub texture: Option<u32>,
    pub tex_mode: TexMode,
    /// UV scale (x, y) and offset (z, w), e.g. Texture tiling. For a
    /// material-mapped union, set_item packs [uniform scale, du, dv, projection].
    pub uvt: [f32; 4],
    /// Emission (linear): the texture times its emissive mask times this.
    pub emissive: [f32; 3],
    /// The Material's darkening of textures (the part colour already has it).
    pub tex_albedo: f32,
    /// Legacy surfaces, 3 bits per face in Enum.NormalId order (Right, Top,
    /// Back, Left, Bottom, Front): 0 smooth, 1 studs, 2 weld / glue,
    /// 3 inlet, 4 universal (bands of Studio's studs.dds).
    pub surfaces: u32,
    /// Enum.Material value.
    pub material_id: u32,
    /// Material texture array layer (-1: none, draw flat).
    pub mat_layer: i32,
    /// Drawn with a SurfaceAppearance: its Color (sRGB, clamped 0..1), which
    /// multiplies the ColorMap texel before squaring (Studio's
    /// SurfaceAppearanceFS); None for every other part.
    pub surface_tint: Option<[f32; 3]>,
    /// The SurfaceAppearance's surface controls, coat and occlusion: its
    /// slot in `surface_look` (0 none). Only drawn with `surface_tint`.
    pub surface_look: u16,
    /// Optional local gloss and fallback material channels (scene::surface_finish).
    pub surface_finish: u16,
    /// BasePart.CastShadow: false keeps it out of the sun's shadow map.
    pub cast_shadow: bool,
    /// Which piece of its material it shows (roblox_editor_core::ground).
    pub ground: u64,
}

impl PartDraw {
    /// Whether part opacity selects the opaque branch of the part shader.
    pub fn opaque_alpha(&self) -> bool {
        self.alpha >= 0.999
    }

    /// A baked wet mesh carries puddle coverage in vertex alpha.
    pub fn use_wet_coverage(&mut self) {
        self.surface_finish |= WET_COVER;
    }

    pub const NO_UVT: [f32; 4] = [1.0, 1.0, 0.0, 0.0];
}

pub struct Frame<'a> {
    pub globals: Globals,
    /// Document and client camera requesting local reflections. No history
    /// may be reused when the view switches to another client or place.
    pub reflection_camera: Option<(u64, Ref)>,
    pub postfx: crate::postfx::PostFxParams,
    pub quality: Option<crate::quality::Profile>,
    /// Ordinary (not reverse-Z) view-projection, for culling.
    pub cull_view_proj: Mat4,
    pub fov_y: f32,
    /// Direct lights or the full voxel lighting volume.
    pub lights: &'a [LightRaw],
    /// Draw the sun's shadow cascades (`sun_cascades`).
    pub shadows: bool,
    /// Redraw touched distant sun cascades immediately whenever a dynamic
    /// caster changes (Edit mode), rather than waiting for the staggered
    /// Play-mode refresh turn.
    pub immediate_shadows: bool,
    pub sun_cascades: [crate::sun_shadow::Cascade; crate::sun_shadow::CASCADES],
    pub lines: &'a [LineVertex],
    /// Draw the sky (an orthographic game camera has none: Studio leaves
    /// black where nothing is).
    pub sky: bool,
    /// Terrain water's waves, animation and clearness (water.rs).
    pub water: crate::water::WaterLook,
    /// Terrain.Clouds (clouds.rs), drawn with the sky.
    pub clouds: Option<crate::clouds::CloudsLook>,
    /// The scene environment probe's work this frame (env_probe.rs).
    pub probe: Option<env_probe_gpu::ProbeFrame>,
    /// Studio's View > Show Wireframe Rendering: draws parts and terrain as
    /// cross-platform `LineList` wireframes over the sky.
    pub wireframe: bool,
}

/// Studs per side of the cells static parts are grouped into.
const CELL: f32 = roblox_editor_core::mech::RENDER_CELL;

/// Which pass a draw belongs to; None = blended part, sorted every frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Pass {
    Opaque,
    Cutout,
    Decal,
}

/// Tracks the pipeline a render pass has bound so far. One binder spans every
/// draw loop of a pass, so a run whose pipeline is already bound skips the
/// redundant `set_pipeline`. `'a` is the pass's own borrow of its pipelines.
struct PipelineBinder<'a, P: ?Sized> {
    bound: Option<&'a P>,
}

impl<'a, P: ?Sized> PipelineBinder<'a, P> {
    fn new() -> Self {
        Self { bound: None }
    }

    /// Calls `set` with `pipe` unless it is already the bound pipeline.
    fn bind(&mut self, pipe: &'a P, set: impl FnOnce(&'a P)) {
        if self.bound.is_some_and(|b| std::ptr::eq(b, pipe)) {
            return;
        }
        set(pipe);
        self.bound = Some(pipe);
    }
}

fn pass_of(p: &PartDraw) -> Option<Pass> {
    if p.tex_mode == TexMode::Decal && p.texture.is_some() {
        // Texture batching changes coplanar decal layer order. Keep decals
        // with the sorted translucent draws so their source order survives
        // equal distances, and translucent hosts draw behind their decals.
        None
    } else if p.tex_mode == TexMode::Cutout && p.texture.is_some() {
        // SurfaceAppearance AlphaMode Transparency: opaque parts draw in the
        // opaque pass with alpha-to-coverage (MSAA) and cast alpha-tested
        // shadows (Studio's DefaultUnifiedSurfaceAppearanceDitheredFS / DepthFS);
        // translucent parts (Transparency > 0) blend back-to-front.
        if p.opaque_alpha() && p.material_id != 1584 {
            Some(Pass::Cutout)
        } else {
            None
        }
    } else if p.opaque_alpha() && p.material_id != 1584 {
        Some(Pass::Opaque)
    } else {
        None
    }
}

// Only the cutout shadow pipelines sample the surface texture. Adjacent
// opaque instances of the same mesh can share a draw across materials.
fn same_shadow_mesh(a: (usize, usize), b: (usize, usize), cutout: bool) -> bool {
    a.0 == b.0 && (!cutout || a.1 == b.1)
}

/// Whether an instance may cast (`CastShadow`). The shadow vertex shaders drop
/// the others too, but only after reading every corner of their meshes.
fn may_cast(raw: &InstanceRaw) -> bool {
    raw.extra[1] as u32 & NO_SHADOW_BIT == 0
}

#[cfg(test)]
thread_local! {
    /// Whether tests let `plain_neon` parts have their own shader, and how many draws did.
    static SHORT_NEON: std::cell::Cell<(bool, u32)> = const { std::cell::Cell::new((true, 0)) };
}

/// Whether an instance is Neon and nothing else: no texture, no material
/// layer, no checkerboard and no surfaces (`to_raw`'s `extra`).
fn plain_neon(raw: &InstanceRaw) -> bool {
    let kind = raw.extra[0] as u32 & 0x1fff;
    kind & 7 == 1 && kind >> 4 == 0 && raw.extra[1] as u32 & 0x7_ffff == 0 && raw.extra[3] == 0.0
}

/// Whether a part's light turns quickly from pixel to pixel: it mirrors the sky, has surface
/// controls of its own (surface_look.rs) or shows a material's relief.
fn glossy(raw: &InstanceRaw) -> bool {
    raw.extra[2] > 0.0 || raw.tint[3] > 1.0 || (raw.extra[3] == 0.0 && raw.extra[0] as u32 & 0x1ff0 != 0)
}

/// Semi-transparent parts that still cast a sun shadow, as runs of the
/// instance buffer (`blended` starts at `base`): parts with alpha at least
/// `SHADOW_CASTER_MIN_ALPHA` (`Transparency <= 0.748`) cast in full. Plain
/// parts go to the depth-only caster; `SurfaceAppearance` Transparency parts
/// go to the alpha-tested caster. Decals and `ForceField` never cast.
fn blend_casters(
    blended: &[(f32, (usize, usize), InstanceRaw)],
    base: u32,
) -> (Vec<((usize, usize), u32, u32)>, Vec<((usize, usize), u32, u32)>) {
    let mut plain: Vec<((usize, usize), u32, u32)> = Vec::new();
    let mut cutout: Vec<((usize, usize), u32, u32)> = Vec::new();
    for (i, (_, key, raw)) in blended.iter().enumerate() {
        let force_field = (raw.extra[0] as u32 & 7) == 6;
        // Reject before planning cascades: a nonempty run alone forces the
        // sun atlas to refresh.
        if !may_cast(raw)
            || raw.extra[3] == DECAL_TEX_MODE
            || force_field
            || raw.color[3] < roblox_editor_core::mech::SHADOW_CASTER_MIN_ALPHA
        {
            continue;
        }
        let at = base + i as u32;
        let dst = if raw.extra[3] == CUTOUT_TEX_MODE { &mut cutout } else { &mut plain };
        match dst.last_mut() {
            Some(l) if l.0 == *key && l.2 == at => l.2 = at + 1,
            _ => dst.push((*key, at, at + 1)),
        }
    }
    (plain, cutout)
}

// The ordinary projection's Z row points forward for both perspective and
// orthographic cameras. Use the same axis as effects even on frames with no
// effects, so toggling an emitter cannot reorder two translucent parts.
fn transparent_axis(cull_view_proj: Mat4) -> Vec3 {
    cull_view_proj.row(2).truncate().normalize_or_zero()
}

fn transparent_order(a_kind: f32, a_distance: f32, b_kind: f32, b_distance: f32) -> std::cmp::Ordering {
    let a_glass = (a_kind as u32 & 7) == 3;
    let b_glass = (b_kind as u32 & 7) == 3;
    b_glass.cmp(&a_glass).then_with(|| b_distance.total_cmp(&a_distance))
}

/// Builds the renderer on an adapter and draws frames through every pass
/// (roblox-editor-render's GPU tests and tests/dx12.rs): panics with the adapter
/// and wgpu's error when something is refused.
#[doc(hidden)]
pub mod gpu_check {
    use super::*;

    /// Serialize devices using render_thread::HELD. A short test can finish
    /// before its last shader compiler. Keep the driver loaded until it exits.
    pub(crate) fn lock() -> impl Drop {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct Guard {
            _held: std::sync::MutexGuard<'static, ()>,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                let idle = crate::render_thread::drain_workers(std::time::Duration::from_secs(15));
                assert!(idle || std::thread::panicking(), "GPU test workers did not finish");
            }
        }
        Guard { _held: LOCK.lock().unwrap_or_else(|e| e.into_inner()) }
    }

    pub fn build_and_draw(instance: &wgpu::Instance, adapter: &wgpu::Adapter, limits: Option<wgpu::Limits>) {
        let _guard = lock();
        let info = adapter.get_info();
        let limits = limits.unwrap_or_else(|| crate::gpu_caps::required_limits(&adapter.limits()));
        let desc = wgpu::DeviceDescriptor {
            required_limits: limits,
            required_features: adapter.features()
                & (wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
                    | wgpu::Features::DEPTH_CLIP_CONTROL),
            ..Default::default()
        };
        let (device, queue) = crate::gpu_caps::block_on(adapter.request_device(&desc))
            .unwrap_or_else(|e| panic!("{} ({:?}) refused Roblox editor's limits: {e}", info.name, info.backend));
        let caps = crate::gpu_caps::GpuCaps::of_adapter(adapter, &device);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut r = Renderer::with_caps(&device, &queue, &caps);
        let rs = egui_wgpu::RenderState {
            adapter: adapter.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            available_adapters: vec![adapter.clone()],
            instance: instance.clone(),
            device: device.clone(),
            queue: queue.clone(),
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            renderer: std::sync::Arc::new(egui::mutex::RwLock::new(egui_wgpu::Renderer::new(
                &device,
                wgpu::TextureFormat::Rgba8Unorm,
                Default::default(),
            ))),
            surface_config: egui_wgpu::SurfaceConfig::LOW_LATENCY,
        };
        let cam = Vec3::new(0.0, 20.0, 40.0);
        let view = Mat4::look_at_rh(cam, Vec3::ZERO, Vec3::Y);
        let view_rel = Mat4::look_to_rh(Vec3::ZERO, -cam.normalize(), Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 16.0 / 9.0, 0.1, 1000.0);
        let mut globals: Globals = bytemuck::Zeroable::zeroed();
        globals.view_proj = (proj * view_rel).to_cols_array_2d();
        globals.cam_pos = [cam.x, cam.y, cam.z, 0.0];
        let sun = Vec3::new(0.3, 0.8, 0.2).normalize();
        let cascades = crate::sun_shadow::cascades(cam, -cam.normalize(), [0.5, 0.9], sun, 0.2);
        // A projected decal can have no triangles on its chosen face.
        let mut doc = roblox_editor_core::doc::Document::new_place();
        let mut scene = crate::scene::Scene::default();
        scene.sync(&mut doc);
        let empty_mesh = r.add_mesh(&device, &[], &[], &[]);
        let empty_draw = PartDraw {
            xf: Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY },
            size: Vec3::splat(4.0),
            custom_mesh: Some(empty_mesh),
            ..scene.parts[0].draw
        };
        r.set_item(Ref::new(), vec![empty_draw]);
        // A Texture over a block's top face, as game_view.rs builds it: the
        // decal depth, colour and low-profile decal pipelines.
        let up = [Vec3::Y; 6];
        let quad = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)];
        let plane = r.add_mesh(
            &device,
            &quad.map(|(x, z)| Vec3::new(x, 0.5, z)),
            &up,
            &quad.map(|(x, z)| glam::Vec2::new(x + 0.5, z + 0.5)),
        );
        let host = PartDraw {
            xf: Xform { pos: Vec3::new(0.0, 0.5, 0.0), rot: glam::Mat3::IDENTITY },
            size: Vec3::new(8.0, 1.0, 8.0),
            mesh: MeshKind::Block,
            custom_mesh: None,
            alpha: 1.0,
            ..scene.parts[0].draw
        };
        let texture = PartDraw { custom_mesh: Some(plane), texture: Some(0), tex_mode: TexMode::Decal, cast_shadow: false, ..host };
        r.set_item(Ref::new(), vec![host, texture]);
        // Exercise water and glass depth plus a transparent instance
        // run on either side of a particle, at each tested MSAA count.
        let panel = |z: f32| PartDraw {
            xf: Xform { pos: Vec3::new(0.0, 2.0, z), rot: glam::Mat3::IDENTITY },
            alpha: 0.5,
            material: 0.0,
            ..host
        };
        r.set_item(Ref::new(), vec![
            panel(-4.0), panel(4.0),
            PartDraw { material: 3.0, ..panel(6.0) },
            PartDraw { material: 5.0, custom_mesh: Some(plane), ..panel(2.0) },
        ]);
        let test_lights: Vec<LightRaw> = (0..70)
            .map(|i| LightRaw {
                pos_range: [i as f32, 4.0, 0.0, 12.0],
                color: [1.0, 0.9, 0.8, 0.0],
                dir: [0.0, -1.0, 0.0, 0.0],
                extra: [0.0, 0.0, 0.0, -1.0],
                surface_u: [0.0; 4],
                surface_v: [0.0; 4],
            })
            .collect();
        let mut test_fx = crate::world_gui::FxFrame {
            vp: (proj * view_rel).to_cols_array_2d(),
            sort_depth: cam.z,
            cam: [cam.x, cam.y, cam.z, 0.0],
            right: [1.0, 0.0, 0.0, 0.0],
            cam_back: [0.0, 0.0, 1.0, 0.0],
            light: [[0.2, 0.2, 0.2, 0.0], [0.3, 0.3, 0.3, 0.0], [1.0, 1.0, 1.0, 0.0], [0.1, 0.1, 0.1, 0.0]],
            glass: vec![crate::world_gui::FxGlass {
                x: [1.0, 0.0, 0.0, 2.0],
                y: [0.0, 1.0, 0.0, 2.0],
                z: [0.0, 0.0, 1.0, 2.0],
                pos: [0.0, 2.0, 5.0, 0.5],
            }],
            glass_idx: vec![0],
            ..Default::default()
        };
        test_fx.push_particles(
            egui::TextureId::default(),
            &[crate::world_gui::FxParticle {
                centre: [0.0, 2.0, 0.0],
                zoffset: 0.0,
                e1: [1.0, 0.0, 0.0],
                soft: 0.0,
                e2: [0.0, 1.0, 0.0],
                blend: 0.0,
                uv0: [0.0, 0.0],
                uv1: [0.0, 0.0],
                cell: [1.0, 1.0],
                color: [255, 255, 255, 255],
                look: [0.0, 1.0, 1.0, 1.0],
                check: [0.0; 3],
                glass: [0, 1],
            }],
        );
        let patch = crate::lightgrid::LocalPatch {
            lo: [0, 0, 0],
            hi: [3, 3, 3],
            data: vec![0x7Fu8; 4 * 4 * 4 * 4],
        };
        let upload = crate::lightgrid_gpu::GridUpload::of_patches(&device, &[patch]);
        assert_eq!(upload.uses_cpu_bytes(), crate::gpu_caps::single_context_backend(&device));
        r.upload_lightgrid(upload);
        globals.params[0] = test_lights.len() as f32;
        for quality in [None, Some(crate::quality::Profile::at(1)), Some(crate::quality::Profile::at(17))] {
            let frame = Frame {
                globals,
                postfx: Default::default(),
                quality,
                cull_view_proj: proj * view,
                fov_y: 1.0,
                lights: &test_lights,
                shadows: true,
                reflection_camera: None,
                immediate_shadows: true,
                sun_cascades: cascades,
                lines: &[],
                sky: true,
                water: Default::default(),
                clouds: Some(crate::clouds::CloudsLook {
                    cover: 0.5,
                    density: 0.7,
                    color: [1.0; 3],
                    wind: Vec3::X,
                    fog: [0.0; 4],
                }),
                probe: None,
                wireframe: false,
            };
            r.render_with_effects(&rs, [320, 180], &frame, Some(&test_fx));
            r.finish_frame(&rs);
        }
        // Verify cross-platform wireframe rendering pass (parts + terrain).
        {
            let frame = Frame {
                globals,
                postfx: Default::default(),
                quality: None,
                cull_view_proj: proj * view,
                fov_y: 1.0,
                lights: &test_lights,
                shadows: false,
                reflection_camera: None,
                immediate_shadows: false,
                sun_cascades: cascades,
                lines: &[],
                sky: true,
                water: Default::default(),
                clouds: None,
                probe: None,
                wireframe: true,
            };
            r.render(&rs, [320, 180], &frame);
            r.finish_frame(&rs);
        }
        // The env probe's faces and a ViewportFrame: drawn with the startup
        // pipelines into their own targets, so their sample counts must
        // agree (one sample on OpenGL).
        let mut tasks = vec![env_probe_gpu::Task::Face(0), env_probe_gpu::Task::Pyramid];
        tasks.push(env_probe_gpu::Task::Convolve { mip: 1, first: 0, count: 1 });
        let probe = env_probe_gpu::ProbeFrame { centre: Vec3::ZERO, tasks, blend: 0.5, swap: false, reach: None };
        let frame = Frame {
            globals,
            postfx: Default::default(),
            quality: None,
            cull_view_proj: proj * view,
            fov_y: 1.0,
            lights: &[],
            shadows: true,
            reflection_camera: None,
            immediate_shadows: true,
            sun_cascades: cascades,
            lines: &[],
            sky: true,
            water: Default::default(),
            clouds: None,
            probe: Some(probe),
            wireframe: false,
        };
        r.render(&rs, [320, 180], &frame);
        r.finish_frame(&rs);
        let (layer, part) = (Ref::new(), Ref::new());
        r.set_layer(part, Some(layer));
        r.set_item(part, vec![PartDraw { custom_mesh: None, ..scene.parts[0].draw }]);
        let req = vf::Request {
            planar: None,
            size: [64, 64],
            cam: Xform { pos: Vec3::new(0.0, 0.0, 10.0), rot: glam::Mat3::IDENTITY },
            fov_y: 1.0,
            ambient: [0.5; 3],
            light: [1.0; 3],
            light_dir: -Vec3::Y,
            background: [0.0, 0.0, 0.0, 1.0],
        };
        r.render_viewport_frames(&rs, &std::collections::HashMap::from([(layer, req)]));
        assert!(r.vf_texture(layer).is_some(), "the ViewportFrame was not drawn");
        #[cfg(test)]
        if !caps.storage_buffers() {
            let target = r.target.as_ref().unwrap();
            crate::world_gui::tests::draw_uniform_pages(&rs, &r, &target.display_view, &target.depth);
        }
        // The passes made on first use by a scene that has them.
        // (a device that cannot sample multisampled textures never builds 4x)
        let sample_counts: &[u32] = if caps.sampled_msaa() { &[1, SAMPLES] } else { &[1] };
        for &samples in sample_counts {
            drop(crate::world_gui::WorldGuiPass::new(&device, &queue, DISPLAY_FORMAT, samples, caps.storage_buffers()));
            drop(crate::world_gui::WorldGuiPass::new(&device, &queue, DISPLAY_FORMAT, samples, false));
            drop(crate::forcefield::ForceFieldPass::new(&device, &queue, SCENE_FORMAT, samples));
            drop(crate::highlight::HighlightPass::new(&device, DISPLAY_FORMAT, DEPTH_FORMAT, samples, std::mem::size_of::<Vertex>() as u64));
        }
        // (the render thread's commands, then the GPU; a validation error
        // there is raised again here)
        crate::render_thread::wait();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        drop(r);
        let err = crate::gpu_caps::pop_error_scope(scope);
        assert!(err.is_none(), "{} ({:?}): {err:?}", info.name, info.backend);
        eprintln!(
            "renderer built and drew on {} ({:?}), {} sampled textures per stage, reduced bindings {}",
            info.name, info.backend, device.limits().max_sampled_textures_per_shader_stage, caps.reduced_bindings()
        );
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::*;

    #[test]
    fn material_offsets_preserve_union_projection_and_scale() {
        // Synthetic eight-byte identities exercise the same FNV bits as
        // Studio 0.750, independent of ASLR.
        let size = Vec3::new(4.0, 5.0, 7.0);
        let offset = |id| crate::matpack::uv_offset(size, id, 0x123456789a0);
        assert_eq!(offset(256), [14.0, 6.0]);
        assert_eq!(offset(848), [14.0, 7.0]);
        let wood = offset(512);
        assert_eq!(wood, [-3.0535998, 4.719616]);
        let k = 0.125;
        for tag in [-1.0, -3.0] {
            let mesh = [k, k, 0.0, tag];
            assert_eq!(material_transform(mesh, true, wood), [k, wood[0], wood[1], tag]);
            assert_eq!(material_transform(mesh, true, [0.0; 2]), [k, 0.0, 0.0, tag]);
        }
        assert_eq!(material_transform([k, k, 0.0, 0.0], false, wood), [k, k, wood[0], wood[1]]);
    }

    #[test]
    fn primitive_parity_geometry() {
        let meshes = build_meshes();
        assert_eq!(meshes[MeshKind::Block as usize].len() / 3, 12);
        assert_eq!(meshes[MeshKind::Ball as usize].len() / 3, 432);
        assert_eq!(meshes[MeshKind::Cylinder as usize].len() / 3, 96);
        let points: Vec<_> = ball_outline_points().collect();
        for vertex in &meshes[MeshKind::Ball as usize] {
            assert!(points.iter().any(|p| p.distance(Vec3::from_array(vertex.pos)) < 1e-6));
        }
        for index in [MeshKind::Wedge as usize, MeshKind::CornerWedge as usize] {
            assert!(meshes[index].iter().any(|v| v.projection[0] == -99.0));
        }
        for index in [0usize, MeshKind::Ball as usize, MeshKind::Cylinder as usize] {
            assert!(meshes[index].iter().all(|v| v.projection[0] == 0.0));
        }
    }

    /// A Decal / Texture is never a shadow caster: every caster list (the
    /// sun's cascades, local lights, the static batches) takes Pass::Opaque
    /// and Pass::Cutout draws only, and its CastShadow bit is off.
    #[test]
    fn decals_are_never_shadow_casters() {
        let mut doc = roblox_editor_core::doc::Document::new_place();
        let mut scene = crate::scene::Scene::default();
        scene.sync(&mut doc);
        let host = PartDraw { alpha: 1.0, mesh: MeshKind::Block, custom_mesh: None, ..scene.parts[0].draw };
        assert_eq!(pass_of(&host), Some(Pass::Opaque));
        for alpha in [1.0, 0.5] {
            let decal = PartDraw { custom_mesh: Some(0), texture: Some(0), tex_mode: TexMode::Decal, cast_shadow: false, alpha, ..host };
            assert_eq!(pass_of(&decal), None, "a decal at alpha {alpha} in a caster pass");
            assert_ne!(to_raw(&decal, 0.0).extra[1] as u32 & NO_SHADOW_BIT, 0);
        }
    }

    #[test]
    fn texture_vram_budget_steps_down_and_falls_back_cleanly() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            return;
        };
        let info = adapter.get_info();
        let limits = crate::gpu_caps::required_limits(&adapter.limits());
        let desc = wgpu::DeviceDescriptor {
            required_limits: limits,
            required_features: adapter.features()
                & (wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
                    | wgpu::Features::DEPTH_CLIP_CONTROL),
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let caps = crate::gpu_caps::GpuCaps::of_adapter(&adapter, &device);
        if info.backend == wgpu::Backend::Vulkan {
            assert!(
                caps.vram_bytes.is_some_and(|b| b > 0),
                "expected Vulkan VRAM detection on {} ({:?})",
                info.name,
                info.backend
            );
            eprintln!("detected VRAM on {}: {} MiB", info.name, caps.vram_bytes.unwrap() >> 20);
        }
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut r = Renderer::with_caps(&device, &queue, &caps);
        // A full 512² colour chain would exceed this budget alone.
        r.texture_vram_budget = 1024 * 1024;
        let rgba = vec![180u8; 512 * 512 * 4];
        let first = r.add_texture(&device, &queue, 512, 512, &rgba);
        assert!(first > 0);
        assert!(r.screen_texture_side(Some(first)) < 512);
        r.texture_vram_budget = 256 << 20;
        assert!(r.screen_texture_side(Some(first)) >= 512, "the full level fits after reclaiming space");
        r.texture_vram_budget = 1024 * 1024;
        let next = r.add_texture(&device, &queue, 512, 512, &rgba);
        assert!(next > first);
        assert!(r.texture_vram_bytes <= r.texture_vram_budget);
        r.texture_vram_budget = r.texture_vram_bytes;
        assert_eq!(r.add_texture(&device, &queue, 512, 512, &rgba), 0);
        assert!(pollster::block_on(scope.pop()).is_none());
    }

    #[test]
    fn sun_disc_renders_crisp_white_core_with_sharp_dropoff() {
        let _guard = gpu_check::lock();
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            return;
        };
        let limits = crate::gpu_caps::required_limits(&adapter.limits());
        let desc = wgpu::DeviceDescriptor {
            required_limits: limits,
            required_features: adapter.features()
                & (wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
                    | wgpu::Features::DEPTH_CLIP_CONTROL),
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let caps = crate::gpu_caps::GpuCaps::of_adapter(&adapter, &device);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut r = Renderer::with_caps(&device, &queue, &caps);
        let rs = egui_wgpu::RenderState {
            adapter: adapter.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            available_adapters: vec![adapter.clone()],
            instance: instance.clone(),
            device: device.clone(),
            queue: queue.clone(),
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            renderer: std::sync::Arc::new(egui::mutex::RwLock::new(egui_wgpu::Renderer::new(
                &device,
                wgpu::TextureFormat::Rgba8Unorm,
                Default::default(),
            ))),
            surface_config: egui_wgpu::SurfaceConfig::LOW_LATENCY,
        };

        let size = [256u32, 256u32];
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32));
        let sky_irr = [Vec3::splat(0.2); 6];
        let indoor_irr = [Vec3::splat(0.1); 6];

        let render_looking_at = |r: &mut Renderer, doc: &roblox_editor_core::doc::Document, look_dir: Vec3| -> Vec<u8> {
            let mut cam = crate::camera::Camera::default();
            cam.fov_deg = 70.0;
            cam.pos = Vec3::new(0.0, 10.0, 0.0);
            let d = look_dir.normalize();
            cam.yaw = (-d.x).atan2(-d.z);
            cam.pitch = d.y.clamp(-0.99, 0.99).asin();
            let fl = crate::lighting::globals(doc, &cam, rect, 0, false, &sky_irr, &indoor_irr);
            let cascades = crate::sun_shadow::cascades(cam.pos, cam.forward(), [0.5, 0.9], fl.sun, 0.2);
            let frame = Frame {
                globals: fl.globals,
                postfx: fl.postfx,
                quality: None,
                cull_view_proj: cam.view_proj(rect),
                fov_y: cam.fov_deg.to_radians(),
                lights: &[],
                shadows: false,
                reflection_camera: None,
                immediate_shadows: false,
                sun_cascades: cascades,
                lines: &[],
                sky: true,
                water: Default::default(),
                clouds: None,
                probe: None,
                wireframe: false,
            };
            r.render(&rs, size, &frame);
            r.finish_frame(&rs);
            crate::render_thread::wait();
            let (w, h, px) = r.read_frame(&rs).expect("read_frame");
            assert_eq!([w, h], size);
            px
        };
        let px_at = |img: &[u8], x: u32, y: u32| -> [u8; 3] {
            let o = ((y * size[0] + x) * 4) as usize;
            [img[o], img[o + 1], img[o + 2]]
        };

        use rbx_dom_weak::{types::{ContentId, Variant}, InstanceBuilder, WeakDom};
        let make_doc = |clock: f32, angular_size: f32, celestial: bool, sun_tex: &str, with_atmos: bool| {
            let mut lighting = InstanceBuilder::new("Lighting")
                .with_name("Lighting")
                .with_property("Technology", Variant::Enum(rbx_dom_weak::types::Enum::from_u32(3)))
                .with_property("ClockTime", Variant::Float32(clock))
                .with_property("GeographicLatitude", Variant::Float32(0.0))
                .with_property("Brightness", Variant::Float32(3.0))
                .with_child(
                    InstanceBuilder::new("Sky")
                        .with_name("Sky")
                        .with_property("CelestialBodiesShown", Variant::Bool(celestial))
                        .with_property("SunAngularSize", Variant::Float32(angular_size))
                        .with_property("SunTextureId", ContentId::from(sun_tex)),
                )
                .with_child(
                    InstanceBuilder::new("SunRaysEffect")
                        .with_name("SunRays")
                        .with_property("Intensity", Variant::Float32(0.01))
                        .with_property("Spread", Variant::Float32(0.1)),
                )
                .with_child(
                    InstanceBuilder::new("BloomEffect")
                        .with_name("Bloom")
                        .with_property("Intensity", Variant::Float32(1.0))
                        .with_property("Threshold", Variant::Float32(2.0)),
                );
            if with_atmos {
                lighting = lighting.with_child(
                    InstanceBuilder::new("Atmosphere")
                        .with_name("Atmosphere")
                        .with_property("Density", Variant::Float32(0.3))
                        .with_property("Offset", Variant::Float32(0.25)),
                );
            }
            roblox_editor_core::doc::Document::from_play_dom(
                WeakDom::new(InstanceBuilder::new("DataModel").with_child(lighting)),
                "sun_test".into(),
            )
        };

        // 1. Default daytime Sky + Atmosphere (Baseplate setup, SunAngularSize = 11 deg).
        //    Looking directly at the sun must render a crisp pure-white circular core
        //    with a sharp brightness dropoff to the surrounding sky (not a faint pale blur).
        let sun_day = crate::lighting::sun_direction(14.5, 0.0);
        let doc_atmos = make_doc(14.5, 11.0, true, "rbxasset://sky/sun.jpg", true);
        let img_atmos = render_looking_at(&mut r, &doc_atmos, sun_day);
        let center = px_at(&img_atmos, 128, 128);
        let outer_sky = px_at(&img_atmos, 128 + 60, 128);
        assert!(
            center[0] >= 250 && center[1] >= 250 && center[2] >= 250,
            "sun core must be crisp pure white, got {center:?}"
        );
        assert!(
            center[0] as i32 - outer_sky[0] as i32 >= 90,
            "sun disc must have sharp contrast against surrounding sky: center={center:?}, outer={outer_sky:?}"
        );

        // 2. Without Atmosphere (legacy Sky: 1x draw at 0.8): still renders bright crisp core.
        let doc_no_atmos = make_doc(14.5, 11.0, true, "rbxasset://sky/sun.jpg", false);
        let img_no_atmos = render_looking_at(&mut r, &doc_no_atmos, sun_day);
        let center_no_atmos = px_at(&img_no_atmos, 128, 128);
        assert!(
            center_no_atmos[0] >= 245 && center_no_atmos[1] >= 245 && center_no_atmos[2] >= 245,
            "sun core without Atmosphere must be bright white, got {center_no_atmos:?}"
        );

        // 3. CelestialBodiesShown = false hides the white sun disc.
        let doc_hidden = make_doc(14.5, 11.0, false, "rbxasset://sky/sun.jpg", true);
        let img_hidden = render_looking_at(&mut r, &doc_hidden, sun_day);
        let center_hidden = px_at(&img_hidden, 128, 128);
        assert!(
            center_hidden[0] < 210,
            "CelestialBodiesShown=false must hide the sun disc, got {center_hidden:?}"
        );

        // 4. SunAngularSize scales the rendered disc diameter.
        let count_white = |img: &[u8]| -> usize {
            img.chunks_exact(4).filter(|p| p[0] >= 245 && p[1] >= 245 && p[2] >= 245).count()
        };
        let doc_small = make_doc(14.5, 6.0, true, "rbxasset://sky/sun.jpg", false);
        let doc_large = make_doc(14.5, 22.0, true, "rbxasset://sky/sun.jpg", false);
        let small_n = count_white(&render_looking_at(&mut r, &doc_small, sun_day));
        let large_n = count_white(&render_looking_at(&mut r, &doc_large, sun_day));
        assert!(
            small_n > 20 && large_n > small_n * 4,
            "SunAngularSize must scale disc area: 6deg={small_n} px, 22deg={large_n} px"
        );

        // 5. Custom SunTextureId (registered hollow-ring PNG) replaces the solid
        //    procedural disc: the ring pixels are bright white while the center
        //    hole stays darker sky.
        let mut png_bytes = Vec::new();
        {
            let img = image::RgbaImage::from_fn(64, 64, |x, y| {
                let dx = (x as f32 + 0.5) / 32.0 - 1.0;
                let dy = (y as f32 + 0.5) / 32.0 - 1.0;
                let r = (dx * dx + dy * dy).sqrt();
                let a = if (0.55..=0.92).contains(&r) { 255 } else { 0 };
                image::Rgba([255, 255, 255, a])
            });
            img.write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png).unwrap();
        }
        let custom_uri = "rbxtemp://custom_ring_sun.png";
        roblox_editor_core::assets::register_generated(custom_uri, png_bytes);
        let doc_custom = make_doc(14.5, 24.0, true, custom_uri, false);
        let img_custom = render_looking_at(&mut r, &doc_custom, sun_day);
        let center_hole = px_at(&img_custom, 128, 128);
        // At 24 deg diameter (12 deg half-angle), r=0.73 is ~8.8 deg -> ~28 px at 256px/70deg FOV.
        let ring_px = px_at(&img_custom, 128 + 28, 128);
        assert!(
            ring_px[0] >= 245 && ring_px[0] as i32 - center_hole[0] as i32 >= 25,
            "custom ring SunTextureId must render bright ring ({ring_px:?}) around darker center ({center_hole:?})"
        );
        roblox_editor_core::assets::unregister_generated(custom_uri);

        // 6. Sunset angle (18:00) with Atmosphere: dimmed achromatic sun disc
        //    (matching Studio's AdvSky k-dimmed white rather than synthetic amber)
        //    still visibly brighter than the surrounding sky.
        let sun_set = crate::lighting::sun_direction(18.0, 0.0);
        let look_sunset = Vec3::new(sun_set.x, 0.03, sun_set.z).normalize();
        let doc_sunset = make_doc(18.0, 11.0, true, "rbxasset://sky/sun.jpg", true);
        let img_sunset = render_looking_at(&mut r, &doc_sunset, look_sunset);
        let center_sunset = px_at(&img_sunset, 128, 128);
        let outer_sunset = px_at(&img_sunset, 128 + 60, 128);
        assert!(
            center_sunset[0] > outer_sunset[0].saturating_add(40),
            "sunset sun disc must stand out against sunset sky: center={center_sunset:?}, outer={outer_sunset:?}"
        );

        // 7. Midnight (2:00): Moon disc renders brightly at GetMoonDirection
        //    and hides cleanly when CelestialBodiesShown = false.
        let sun_night = crate::lighting::sun_direction(2.0, 0.0);
        let moon_dir = Vec3::new(-sun_night.x, -sun_night.y, sun_night.z).normalize();
        let doc_moon = make_doc(2.0, 11.0, true, "rbxasset://sky/sun.jpg", false);
        let img_moon = render_looking_at(&mut r, &doc_moon, moon_dir);
        let moon_center = px_at(&img_moon, 128, 128);
        let moon_outer = px_at(&img_moon, 128 + 60, 128);
        assert!(
            moon_center[0] >= 140 && moon_center[0] > moon_outer[0].saturating_add(80),
            "moon disc must render brightly at midnight: center={moon_center:?}, outer={moon_outer:?}"
        );
        let doc_moon_hidden = make_doc(2.0, 11.0, false, "rbxasset://sky/sun.jpg", false);
        let img_moon_hidden = render_looking_at(&mut r, &doc_moon_hidden, moon_dir);
        let moon_hidden_px = px_at(&img_moon_hidden, 128, 128);
        assert!(
            moon_hidden_px[0] < 80,
            "CelestialBodiesShown=false must hide the moon disc, got {moon_hidden_px:?}"
        );

        crate::render_thread::wait();
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        drop(r);
        let err = crate::gpu_caps::pop_error_scope(scope);
        assert!(err.is_none(), "GPU validation error: {err:?}");
    }

    #[test]
    fn frustum_box_inside_distinguishes_interior_straddling_and_outside() {
        let proj = Mat4::perspective_rh(70.0_f32.to_radians(), 16.0 / 9.0, 0.1, 1000.0);
        let view = Mat4::look_to_rh(Vec3::ZERO, -Vec3::Z, Vec3::Y);
        let planes = frustum(proj * view);

        // Strictly inside frustum
        assert!(box_visible(&planes, Vec3::new(-1.0, -1.0, -25.0), Vec3::new(1.0, 1.0, -20.0)));
        assert!(box_inside(&planes, Vec3::new(-1.0, -1.0, -25.0), Vec3::new(1.0, 1.0, -20.0)));

        // Straddling left frustum plane
        assert!(box_visible(&planes, Vec3::new(-100.0, -1.0, -25.0), Vec3::new(0.0, 1.0, -20.0)));
        assert!(!box_inside(&planes, Vec3::new(-100.0, -1.0, -25.0), Vec3::new(0.0, 1.0, -20.0)));

        // Completely behind camera
        assert!(!box_visible(&planes, Vec3::new(-1.0, -1.0, 10.0), Vec3::new(1.0, 1.0, 20.0)));
        assert!(!box_inside(&planes, Vec3::new(-1.0, -1.0, 10.0), Vec3::new(1.0, 1.0, 20.0)));
    }

    #[test]
    fn native_cell_distance_selection_counts() {
        // Actual quality21 native draws, camera (16,20,-20), 128 domains.
        for (lo,hi,near,allocated,expected) in [
            ([-4.,-4.,-4.],[68.,68.,68.],false,1664,1489),
            ([-4.,-68.,-4.],[68.,4.,68.],false,1664,1423),
            ([-4.,-4.,-4.],[68.,68.,68.],true,2048,1830),
            ([-4.,-68.,-4.],[68.,4.,68.],true,2048,1749),
        ] {
            let range = GrassRange {start:0,ordinals:(0..allocated).collect(),allocated,near,lo:Vec3::from_array(lo),hi:Vec3::from_array(hi)};
            assert_eq!(range.count(Vec3::new(16.,20.,-20.))/3,expected);
        }
        // Near grass batch must cull to 0 once distance >= GRASS_NEAR_RADIUS (64 studs).
        let near_far = GrassRange {
            start: 0,
            ordinals: (0..2048).collect(),
            allocated: 2048,
            near: true,
            lo: Vec3::new(-4.0, -4.0, -4.0),
            hi: Vec3::new(68.0, 68.0, 68.0),
        };
        assert_eq!(near_far.count(Vec3::new(16.0, 20.0, -68.0)), 0);
        assert_eq!(near_far.count(Vec3::new(16.0, 20.0, -150.0)), 0);
        // Regular grass batch culls at GRASS_RADIUS * radius_scale.
        let reg = GrassRange {
            start: 0,
            ordinals: (0..1664).collect(),
            allocated: 1664,
            near: false,
            lo: Vec3::new(0.0, 0.0, 0.0),
            hi: Vec3::new(64.0, 64.0, 64.0),
        };
        assert_eq!(reg.count_scaled(Vec3::new(32.0, 32.0, 64.0 + 150.0), 0.5), 0);
        assert!(reg.count_scaled(Vec3::new(32.0, 32.0, 64.0 + 150.0), 1.0) > 0);
    }

    #[test]
    fn native_sun_grass_near_mid_selection_counts() {
        // Actual sun writer + receiver GPU ranges, native frames 377 / 8833.
        // Both X regions have identical distance at camera X=2 (margin 4).
        for x in [-64.0, 0.0] {
            for (z, near, allocated, camera_z, vertices) in [
                (-64.0, true, 8192, -34.0, 24570),
                (-64.0, false, 6656, -34.0, 19968),
                (0.0, true, 8192, -34.0, 19962),
                (0.0, false, 6656, -34.0, 16224),
                (-64.0, false, 6656, -150.0, 11163),
                (0.0, false, 6656, -150.0, 6594),
            ] {
                let range = GrassRange { start: 0, ordinals: (0..allocated).collect(), allocated, near,
                    lo: Vec3::new(x-4.0, -4.0, z-4.0),
                    hi: Vec3::new(x+68.0, 68.0, z+68.0) };
                // Single 3-vertex triangle per blade, matching native Studio 1:1.
                assert_eq!(range.count(Vec3::new(2.0,28.0,camera_z)), vertices);
            }
        }
    }

    #[test]
    #[ignore = "writes integrated full-domain renderer selection evidence"]
    fn export_integrated_grass_selection() {
        let (instance, adapter) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()).unwrap();
        let limits = crate::gpu_caps::required_limits(&adapter.limits());
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() })).unwrap();
        let mut renderer = Renderer::new(&device, &queue);
        let mut vox = roblox_editor_core::terrain::Voxels::empty();
        // Same FillBlock: x,z in [0,32), y in [-16,0), full Grass voxels.
        for x in 0..8 { for y in -4..0 { for z in 0..8 { vox.set([x,y,z],2,1.0); } } }
        let mut rows = Vec::new();
        for length in [0.7,0.1] {
            renderer.clear_terrain();
            for y in -1..=0 { for x in -1..=0 { for z in -1..=0 {
                let key = [x,y,z];
                let geometry = roblox_editor_core::terrain::grass_geometry_density(&vox,key,length,1.0);
                let positions: Vec<_> = geometry.cells.iter().map(|cell| cell.batch.blades.iter().map(|&(_,first)| geometry.vertices[first..first+3].iter().map(|v|v.pos).collect::<Vec<_>>()).collect::<Vec<_>>()).collect();
                renderer.set_terrain_grass_geometry(&device,key,geometry);
                if let Some(chunk) = renderer.terrain_grass.get(&key) {
                    for (range, blades) in chunk.grass_ranges.iter().zip(positions) {
                        let count = range.count(Vec3::new(16.,20.,-20.)) as usize / 3;
                        rows.push(serde_json::json!({"length":length,"key":key,"near":range.near,"lo":range.lo.to_array(),"hi":range.hi.to_array(),"allocated":range.allocated,"ordinals":range.ordinals,"selected_ordinals":range.ordinals[..count],"selected_triangles":blades[..count],"resident_triangles":blades}));
                    }
                }
            } } }
        }
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../../checks/grass-full-re/integrated-selection/renderer-selection.json"),serde_json::to_vec(&rows).unwrap()).unwrap();
    }

    /// Every pipeline of the 3D view, built on this machine's GPU with the
    /// limits the app asks for (gpu_caps::required_limits): the WGSL through
    /// the platform's shader compiler (Metal on macOS, Vulkan/SPIR-V on
    /// Linux), with wgpu's validation errors caught, then frames drawn at
    /// full quality and at Automatic level 1 (the lazily made passes: HBAO,
    /// clouds, lower sample counts). Skipped with a note where there is no GPU.
    #[test]
    fn renderer_pipelines_build_on_this_gpu() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        build_and_draw(&instance, &adapter, None);
    }

    /// The same at 16 sampled textures per stage and downlevel limits (the
    /// most an OpenGL adapter offers, wgpu-hal gles MAX_TEXTURE_SLOTS): the
    /// reduced binding set.
    #[test]
    fn renderer_builds_with_16_sampled_textures() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let mut limits = wgpu::Limits::downlevel_defaults().or_better_values_from(&wgpu::Limits {
            max_sampled_textures_per_shader_stage: 16,
            max_samplers_per_shader_stage: 16,
            ..wgpu::Limits::downlevel_defaults()
        });
        limits.max_sampled_textures_per_shader_stage = 16;
        limits.max_samplers_per_shader_stage = 16;
        // (what an HD 4600 offers through OpenGL besides the texture units)
        limits.max_texture_dimension_2d = 8192;
        limits.max_texture_dimension_3d = 2048;
        limits.max_storage_buffers_per_shader_stage = 8;
        limits.max_storage_textures_per_shader_stage = 8;
        limits.max_storage_buffer_binding_size = 128 << 20;
        limits.max_uniform_buffer_binding_size = 64 << 10;
        build_and_draw(&instance, &adapter, Some(limits));
    }

    /// OpenGL 4.0 / Intel HD 4000 profile (GitHub #56): zero storage buffers
    /// per shader stage and a 16 KiB uniform buffer binding limit. Both the
    /// main renderer and `WorldGuiPass` must bind fixed-size uniform arrays
    /// and draw without validation errors.
    #[test]
    fn renderer_builds_without_storage_buffers() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let mut limits = wgpu::Limits::downlevel_defaults().or_better_values_from(&wgpu::Limits {
            max_sampled_textures_per_shader_stage: 16,
            max_samplers_per_shader_stage: 16,
            ..wgpu::Limits::downlevel_defaults()
        });
        limits.max_sampled_textures_per_shader_stage = 16;
        limits.max_samplers_per_shader_stage = 16;
        limits.max_texture_dimension_2d = 8192;
        limits.max_texture_dimension_3d = 2048;
        limits.max_storage_buffers_per_shader_stage = 0;
        limits.max_storage_textures_per_shader_stage = 0;
        limits.max_storage_buffer_binding_size = 0;
        limits.max_uniform_buffer_binding_size = 16 << 10;
        limits.max_compute_workgroups_per_dimension = 0;
        build_and_draw(&instance, &adapter, Some(limits));
    }

    /// A mesh over max_buffer_size uploads empty instead of panicking in
    /// wgpu (a 3.2M-triangle mesh against 256 MiB, issue #28); one whose
    /// corners are over it but whose indexed form fits is still drawn.
    #[test]
    fn oversized_mesh_uploads_empty() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            eprintln!("no GPU adapter: oversized_mesh_uploads_empty skipped");
            return;
        };
        let limits = wgpu::Limits { max_buffer_size: 1 << 16, ..wgpu::Limits::downlevel_defaults() };
        let desc = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
        let (device, _queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // All distinct, so not indexed: 2048 * 68 bytes is over twice the limit.
        let verts: Vec<Vertex> = (0..2048)
            .map(|i| Vertex { pos: [i as f32, 0.0, 0.0], normal: [0.0, 1.0, 0.0], uv: [0.0; 2], projection: [0.0; 4], color: [0.0; 4], tangent: [0; 4] })
            .collect();
        let big = Mesh::upload(&device, "loaded mesh", &verts, wgpu::BufferUsages::VERTEX, None);
        let small = Mesh::upload(&device, "loaded mesh", &verts[..96], wgpu::BufferUsages::VERTEX, None);
        // One triangle 1200 times: 76,800 bytes of corners, 3 vertices indexed.
        let repeated: Vec<Vertex> = verts[..3].iter().cycle().take(1200).copied().collect();
        let shared = Mesh::upload(&device, "loaded mesh", &repeated, wgpu::BufferUsages::VERTEX, None);
        // Less than 25% sharing, but both buffers fit if indexed.
        let lightly_shared: Vec<Vertex> = verts[..950].iter().cycle().take(1200).copied().collect();
        let lightly_shared = Mesh::upload(&device, "loaded mesh", &lightly_shared, wgpu::BufferUsages::VERTEX, None);
        // Even perfect vertex sharing cannot make this index buffer fit.
        let too_many_indices: Vec<Vertex> = verts[..3].iter().cycle().take((1 << 14) + 2).copied().collect();
        let too_many_indices = Mesh::upload(&device, "loaded mesh", &too_many_indices, wgpu::BufferUsages::VERTEX, None);
        assert!(pollster::block_on(scope.pop()).is_none());
        assert_eq!((big.count, small.count), (0, 96));
        assert_eq!(shared.count, 1200);
        assert!(shared.ibuf.is_some());
        assert_eq!(lightly_shared.count, 1200);
        assert!(lightly_shared.ibuf.is_some());
        assert_eq!(too_many_indices.count, 0);
    }

    /// A CPU-skinned mesh keeps its slot while oversized and draws again
    /// when its new pose can be indexed within the buffer limit.
    #[test]
    fn oversized_skinned_mesh_keeps_its_slot_and_recovers() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            eprintln!("no GPU adapter: oversized_skinned_mesh_keeps_its_slot_and_recovers skipped");
            return;
        };
        let max = 16u64 << 20;
        let limits = wgpu::Limits { max_buffer_size: max, ..crate::gpu_caps::required_limits(&adapter.limits()) };
        let desc = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let caps = crate::gpu_caps::GpuCaps::of_adapter(&adapter, &device);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut r = Renderer::with_caps(&device, &queue, &caps);
        // Distinct corners, so not indexed: just over the limit.
        let corners = (max as usize / std::mem::size_of::<Vertex>() / 3 + 1) * 3;
        let positions: Vec<Vec3> = (0..corners).map(|i| Vec3::new(i as f32, 0.0, 0.0)).collect();
        let normals = vec![Vec3::Y; corners];
        let first = r.set_mesh(&device, &queue, None, &positions, &normals, &[], &[]);
        let meshes = r.meshes.len();
        for _ in 0..3 {
            assert_eq!(r.set_mesh(&device, &queue, Some(first), &positions, &normals, &[], &[]), first);
        }
        assert_eq!(r.meshes.len(), meshes);
        assert_eq!(r.meshes[first as usize + BUILTIN_MESHES].count, 0);
        let shared: Vec<_> = positions[..3].iter().cycle().take(corners).copied().collect();
        assert_eq!(r.set_mesh(&device, &queue, Some(first), &shared, &normals, &[], &[]), first);
        assert_eq!(r.meshes.len(), meshes);
        let recovered = &r.meshes[first as usize + BUILTIN_MESHES];
        assert_eq!(recovered.count as usize, corners);
        assert!(recovered.ibuf.is_some());
        assert!(pollster::block_on(scope.pop()).is_none());
    }

    #[test]
    fn reset_place_gpu_resources_reclaims_textures_meshes_and_preserves_builtins() {
        let Some((instance, adapter)) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle()) else {
            eprintln!("no GPU adapter: reset_place_gpu_resources_reclaims_textures_meshes_and_preserves_builtins skipped");
            return;
        };
        let limits = crate::gpu_caps::required_limits(&adapter.limits());
        let desc = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).unwrap();
        let caps = crate::gpu_caps::GpuCaps::of_adapter(&adapter, &device);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut r = Renderer::with_caps(&device, &queue, &caps);
        let base_tex_vram = r.texture_vram_bytes;
        assert_eq!(r.textures.len(), 1);
        assert_eq!(r.meshes.len(), BUILTIN_MESHES);

        // Upload a part texture, a pooled mesh, and a skybox cubemap.
        let rgba = vec![200u8; 64 * 64 * 4];
        let tex_slot = r.add_texture(&device, &queue, 64, 64, &rgba);
        assert_eq!(tex_slot, 1);
        assert!(r.texture_vram_bytes > base_tex_vram);

        let positions = vec![Vec3::ZERO, Vec3::X, Vec3::Y];
        let normals = vec![Vec3::Z; 3];
        let mesh_slot = r.set_mesh(&device, &queue, None, &positions, &normals, &[], &[]);
        assert_eq!(mesh_slot, 0);
        assert_eq!(r.meshes.len(), BUILTIN_MESHES + 1);

        let face = vec![128u8; 4 * 4 * 4 * 6 * 2];
        let mipped_face_len: usize = (0..mip_levels(4, 4)).map(|l| ((4 >> l).max(1) as usize).pow(2) * 4).sum();
        r.set_sky(&device, &queue, 4, Some(&face[..mipped_face_len * 6]));
        assert_eq!(r.sky_size, 4);

        // Resetting for a new place drops per-place GPU state and preserves slot 0 + builtins.
        r.reset_place_gpu_resources(&device, &queue);
        assert_eq!(r.textures.len(), 1);
        assert_eq!(r.texture_slot_bytes.len(), 1);
        assert_eq!(r.texture_vram_bytes, base_tex_vram);
        assert_eq!(r.meshes.len(), BUILTIN_MESHES);
        assert!(r.pool.slabs.is_empty());
        assert_eq!(r.materials.size, 1);
        assert_eq!(r.materials.capacity, 1);
        assert!(r.materials.layers.is_empty());
        assert_eq!(r.sky_size, 0);

        // Subsequent uploads cleanly reuse fresh indices starting from slot 1 / mesh 0.
        assert_eq!(r.add_texture(&device, &queue, 16, 16, &vec![255u8; 16 * 16 * 4]), 1);
        assert_eq!(r.set_mesh(&device, &queue, None, &positions, &normals, &[], &[]), 0);
        assert!(pollster::block_on(scope.pop()).is_none());
    }

    use super::gpu_check::build_and_draw;

}


#[cfg(test)]
mod sky_env_tests {
    use super::*;

    #[test]
    fn reflection_base_matches_shader_for_any_face_size() {
        // env_sky_lod offsets the requested roughness by the number of
        // extra levels, including for sizes without an exact 128px mip.
        for (size, expected) in [
            (1, 0), (64, 0), (128, 0), (255, 0), (256, 1), (384, 1),
            (512, 2), (900, 2), (1023, 2), (1024, 3), (1536, 3), (2048, 4),
        ] {
            assert_eq!(reflection_base_mip(size), expected, "face size {size}");
        }
    }

    #[test]
    fn plain_sky_preserves_visible_mips_and_filters_linear_radiance() {
        // One bright face against black. The rough levels on adjacent
        // faces must pick up light, but the base must stay byte-exact.
        let size = 384;
        let faces = std::array::from_fn(|f| [if f == 0 { 255 } else { 0 }, 128, 0, 255]
            .repeat((size * size) as usize));
        let data = cube_mips(size, &faces);
        let stride = data.len() / 6;
        let visible = (size * size + (size / 2).pow(2)) as usize * 4;
        for (f, face) in data.chunks_exact(stride).enumerate() {
            assert_eq!(&face[..visible], &roblox_editor_core::texture::mip_chain(size, size, &faces[f])[..visible]);
            for p in face[visible..].chunks_exact(4) {
                assert!(p[1].abs_diff(128) <= 4, "constant channel changed: {p:?}");
                assert_eq!(&p[2..], &[0, 255]);
            }
        }
        let adjacent = &data[2 * stride + visible..3 * stride];
        assert!(adjacent.chunks_exact(4).any(|p| p[0] > 0));
    }

    #[test]
    fn prefilter_takes_only_six_faces_of_its_size() {
        let pre = roblox_editor_core::mech::ENV_PREFILTER_SIZE as usize;
        // A level of another size (a sky whose faces aren't 128 x 2^n) is
        // refused instead of read past its end.
        let wrong = vec![128u8; 6 * (pre + 22) * (pre + 22) * 4];
        assert!(prefilter_env_mips(&wrong, pre as u32, None).is_empty());
        let right = vec![128u8; 6 * pre * pre * 4];
        let mips = prefilter_env_mips(&right, pre as u32, None);
        assert_eq!(mips[0].1.len(), 6 * pre * pre * 4);
    }
}

#[cfg(test)]
mod cull_tests {
    use super::*;

    /// The renderer on this machine's GPU and egui's render state for it
    /// (None without an adapter), and a solid block to copy draws from.
    fn setup() -> Option<(Renderer, egui_wgpu::RenderState, PartDraw)> {
        let (instance, adapter) = crate::gpu_caps::test_adapter(wgpu::InstanceDescriptor::new_without_display_handle_from_env())?;
        let limits = crate::gpu_caps::required_limits(&adapter.limits());
        let desc = wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() };
        let (device, queue) = pollster::block_on(adapter.request_device(&desc)).ok()?;
        let caps = crate::gpu_caps::GpuCaps::of_adapter(&adapter, &device);
        let mut r = Renderer::with_caps(&device, &queue, &caps);
        let rs = egui_wgpu::RenderState {
            adapter: adapter.clone(),
            available_adapters: vec![adapter.clone()],
            instance,
            device: device.clone(),
            queue,
            target_format: wgpu::TextureFormat::Rgba8Unorm,
            renderer: std::sync::Arc::new(egui::mutex::RwLock::new(egui_wgpu::Renderer::new(
                &device,
                wgpu::TextureFormat::Rgba8Unorm,
                Default::default(),
            ))),
            surface_config: egui_wgpu::SurfaceConfig::LOW_LATENCY,
        };
        let mut doc = roblox_editor_core::doc::Document::new_place();
        let mut scene = crate::scene::Scene::default();
        scene.sync(&mut doc);
        let block = PartDraw {
            alpha: 1.0,
            cast_shadow: true,
            ground: 0,
            custom_mesh: None,
            texture: None,
            tex_mode: TexMode::None,
            mesh: MeshKind::Block,
            ..scene.parts[0].draw
        };
        // One empty frame first: the first frame builds the targets and
        // pipelines, which under a loaded test run can take longer than
        // DYNAMIC_SETTLE_S, and a part moved before it would then count as
        // settled (requeue_quiet) and be batched by the frame under test.
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        Some((r, rs, block))
    }

    #[test]
    fn live_mesh_retires_after_last_world_and_viewport_draw() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, part)) = setup() else {
            assert_ne!(std::env::var("RUSTUDIO_TEST_GPU").as_deref(), Ok("1"), "no requested hardware adapter");
            return;
        };
        let start = r.meshes.len();
        let world = Ref::new();
        let copy = Ref::new();
        let frame = Ref::new();
        let verts: [Vertex; 3] = bytemuck::Zeroable::zeroed();
        let scope = rs.device.push_error_scope(wgpu::ErrorFilter::Validation);
        for _ in 0..32 {
            let base = r.add_mesh_vertices(&rs.device, &verts);
            let front = r.mesh_cull_slot(base, true, MeshFidelity::Automatic);
            let both = r.mesh_cull_slot(base, false, MeshFidelity::Precise);
            assert_ne!(front, both);
            assert_eq!(r.mesh_cull_slot(both, true, MeshFidelity::Precise), front);
            let key = r.meshes[base as usize + BUILTIN_MESHES].bind_key;
            assert_eq!(r.meshes[both as usize + BUILTIN_MESHES].bind_key, key);
            r.set_item(world, vec![PartDraw { custom_mesh: Some(front), ..part }]);
            r.set_layer(copy, Some(frame));
            r.set_item(copy, vec![PartDraw { custom_mesh: Some(both), ..part }]);
            r.retire_live_mesh(base);
            r.retire_live_mesh(base);
            r.remove_item(world);
            r.collect_live_meshes();
            assert_eq!(r.meshes[base as usize + BUILTIN_MESHES].bind_key, key);
            assert!(r.write_mesh_vertices(&rs.queue, base, &[(0, &verts)]));
            let mut bent = verts;
            bent[0].pos = [2.0, 3.0, 4.0];
            assert!(r.write_mesh_vertices(&rs.queue, both, &[(0, &bent)]));
            for index in [front, both] {
                assert_eq!(r.meshes[index as usize + BUILTIN_MESHES].bounds.unwrap().1, Vec3::new(2.0, 3.0, 4.0));
            }
            r.remove_item(copy);
            r.collect_live_meshes();
            assert_eq!(r.meshes.len(), start + 2);
            assert!(r.live_meshes.owner.is_empty());
            assert!(!r.write_mesh_vertices(&rs.queue, base, &[(0, &verts)]));
            for i in [front, both] {
                let slot = i as usize + BUILTIN_MESHES;
                assert_ne!(r.meshes[slot].bind_key, key);
                assert!(!r.reposed.contains(&slot));
                assert!(!r.left_box.contains(&slot));
            }
            assert!(!r.cull_alias.contains_key(&(base, false, MeshFidelity::Precise)));
        }
        r.reset_for_new_place(&rs);
        let fresh = r.add_mesh_vertices(&rs.device, &verts);
        assert_eq!(fresh, 0);
        rs.queue.submit([]);
        crate::render_thread::wait();
        rs.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(pollster::block_on(scope.pop()).is_none());
    }

    fn part(block: PartDraw, mesh: MeshKind, pos: Vec3, size: Vec3) -> PartDraw {
        PartDraw { xf: Xform { pos, rot: glam::Mat3::IDENTITY }, size, mesh, ..block }
    }

    /// One frame from `cam` looking along `dir`, the sun straight overhead.
    fn draw(r: &mut Renderer, rs: &egui_wgpu::RenderState, cam: Vec3, dir: Vec3) -> RenderStats {
        draw_at(r, rs, cam, dir, None)
    }

    /// `draw` with sunlight and no fog, so that surfaces are seen.
    fn draw_lit(r: &mut Renderer, rs: &egui_wgpu::RenderState, cam: Vec3, dir: Vec3) -> RenderStats {
        draw_as(r, rs, cam, dir, None, |globals| {
            globals.sun_dir = [0.0, 0.6, 0.8, 1.5];
            globals.sun_color = [1.0, 1.0, 1.0, 0.0];
            globals.ambient = [0.2, 0.2, 0.2, 1.0];
            globals.outdoor = [0.3, 0.3, 0.3, 1.0];
            globals.params = [0.0, 1.0, 0.0, 0.0];
            globals.perf = [2.0, 0.0, 0.0, 0.0];
            globals.fog = [1e5, 2e5, 0.0, 0.0];
        })
    }

    fn draw_at(r: &mut Renderer, rs: &egui_wgpu::RenderState, cam: Vec3, dir: Vec3, quality: Option<crate::quality::Profile>) -> RenderStats {
        draw_as(r, rs, cam, dir, quality, |_| {})
    }

    fn draw_as(
        r: &mut Renderer, rs: &egui_wgpu::RenderState, cam: Vec3, dir: Vec3, quality: Option<crate::quality::Profile>, light: impl Fn(&mut Globals),
    ) -> RenderStats {
        let view = Mat4::look_to_rh(cam, dir, Vec3::Y);
        let view_rel = Mat4::look_to_rh(Vec3::ZERO, dir, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 16.0 / 9.0, 0.1, 1000.0);
        let mut globals: Globals = bytemuck::Zeroable::zeroed();
        globals.view_proj = (proj * view_rel).to_cols_array_2d();
        globals.cam_pos = [cam.x, cam.y, cam.z, 0.0];
        light(&mut globals);
        let mut cascades = crate::sun_shadow::cascades(cam, dir, [0.5 * 16.0 / 9.0, 0.5], Vec3::Y, 0.2);
        cascades[0] = r.near_shadow_map(cascades[0]);
        let frame = Frame {
            globals,
            postfx: Default::default(),
            quality,
            cull_view_proj: proj * view,
            fov_y: 1.0,
            lights: &[],
            shadows: true,
            reflection_camera: None,
            immediate_shadows: true,
            sun_cascades: cascades,
            lines: &[],
            sky: false,
            water: Default::default(),
            clouds: None,
            probe: None,
            wireframe: false,
        };
        r.render(rs, [320, 180], &frame);
        r.finish_frame(rs);
        crate::render_thread::wait();
        r.stats.clone()
    }

    #[test]
    fn clouds_depth_test_matches_studio_composite() {
        let _guard = gpu_check::lock();
        if [
            "rbxasset://sky/clouds.dds",
            "rbxasset://sky/cloudAdvection.dds",
            "rbxasset://sky/cloudDetail3D.dds",
            "rbxasset://sky/bn.dds",
        ]
        .iter()
        .any(|id| !roblox_editor_core::assets::resolve(id, None).is_some_and(|p| p.is_file()))
        {
            eprintln!("no Studio cloud textures, skipped");
            return;
        }
        let Some((mut r, rs, block)) = setup() else { return };
        // The scene uses reversed Z = near / view depth. With near 0.1,
        // Studio’s 1e-7 cloud depth falls between these two opaque targets.
        let mut cam = crate::camera::Camera::default();
        cam.pos = Vec3::Y * 6000.0;
        cam.pitch = 1.5;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(96.0, 96.0));
        let doc = roblox_editor_core::doc::Document::new_place();
        let irr = [Vec3::splat(0.5); 6];
        let fl = crate::lighting::globals(&doc, &cam, rect, 0, false, &irr, &irr);
        let ceiling = Ref::new();
        let mut red = |distance: f32, tint: f32| {
            let pos = cam.pos + cam.forward() * distance;
            r.set_item(ceiling, vec![part(block, MeshKind::Block, pos, Vec3::new(distance * 0.4, 10.0, distance * 0.4))]);
            let frame = Frame {
                globals: fl.globals,
                postfx: Default::default(),
                quality: None,
                cull_view_proj: cam.view_proj(rect),
                fov_y: cam.fov_deg.to_radians(),
                lights: &[],
                shadows: false,
                reflection_camera: None,
                immediate_shadows: true,
                sun_cascades: crate::sun_shadow::cascades(cam.pos, cam.forward(), [0.5, 0.5], fl.sun, 0.2),
                lines: &[],
                sky: true,
                water: Default::default(),
                clouds: Some(crate::clouds::CloudsLook {
                    cover: 1.0, density: 0.15, color: [tint, 0.0, 0.0], wind: Vec3::ZERO, fog: [0.0; 4],
                }),
                probe: None,
                wireframe: false,
            };
            // Keep this independent of the normal 100,000-stud visibility limit.
            let off = CullOff { distance: true, ..Default::default() };
            r.render_with_culling(&rs, [96, 96], &frame, None, off);
            r.finish_frame(&rs);
            assert_eq!(r.stats.drawn_instances, 1, "ceiling at {distance} was culled");
            let (_, _, pixels) = r.read_frame(&rs).expect("cloud scene");
            pixels[(48 * 96 + 48) * 4] as i32
        };
        // Vary just the cloud tint to isolate the cloud contribution from
        // shading and fog on the ceiling itself.
        let [near, far] = [900_000.0, 1_100_000.0].map(|d| red(d, 1.0) - red(d, 0.0));
        assert!(near.abs() <= 2 && far > 30, "{near}, {far}");
    }

    fn sun_atlas(r: &Renderer, rs: &egui_wgpu::RenderState) -> Vec<u8> {
        let texture = r.sun.atlas_view.texture();
        let row = texture.width() * 8;
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("sun atlas read"),
            size: (row * texture.height()) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = rs.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None },
            },
            texture.size(),
        );
        rs.queue.submit([enc.finish()]);
        buf.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = rs.device.poll(wgpu::PollType::wait_indefinitely());
        let data = buf.slice(..).get_mapped_range().expect("sun atlas mapped");
        data.to_vec()
    }

    /// Blurring only the texels a moving caster covers leaves the same atlas,
    /// bit for bit, as blurring every tile again: for a rigid part, for one
    /// that bones carry far out of its box, and once it has left.
    #[test]
    fn a_moving_caster_leaves_the_sun_atlas_of_a_full_blur() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let positions = vec![Vec3::new(-0.5, -0.5, 0.0), Vec3::new(0.5, -0.5, 0.0), Vec3::new(0.0, 0.5, 0.2)];
        let base = crate::skin::Base {
            normals: vec![Vec3::Z; 3],
            uvs: positions.iter().map(|p| p.truncate()).collect(),
            positions,
            colors: Vec::new(),
            extent: Vec3::ONE,
            center: Vec3::ZERO,
            skin: roblox_editor_core::mesh::Skin {
                bones: Vec::new(),
                corner_bones: vec![[0, 1, 0, 0]; 3],
                corner_weights: vec![[0.5, 0.5, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]],
                corner_vertex: vec![0, 1, 2],
                vertex_bones: Vec::new(),
                vertex_weights: Vec::new(),
            },
            firsts: vec![0, 1, 2],
            corner_unique: vec![0, 1, 2],
            facs: None,
            whole: true,
        };
        let cam = Vec3::new(0.0, 12.0, 30.0);
        let dir = (Vec3::ZERO - cam).normalize();
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0))]);
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(4.0, 6.0, -8.0), Vec3::new(10.0, 2.0, 10.0))]);
        draw(&mut r, &rs, cam, dir);
        let t0 = std::time::Instant::now();
        while !r.statics_settled() {
            assert!(t0.elapsed().as_secs() < 20, "cells never settled");
            std::thread::sleep(std::time::Duration::from_millis(5));
            draw(&mut r, &rs, cam, dir);
        }
        let (mover, rig) = (Ref::new(), Ref::new());
        let mut slot = None;
        let mut before = sun_atlas(&r, &rs);
        for step in 0..6 {
            let k = step as f32;
            let ball = part(block, MeshKind::Ball, Vec3::new(k * 2.5 - 6.0, 3.0 + k, -k * 3.0), Vec3::splat(2.0));
            r.set_item(mover, vec![ball]);
            if r.can_skin_gpu() {
                let palette = [
                    Xform { pos: Vec3::new(k * 1.5, 0.0, k), rot: glam::Mat3::from_rotation_y(k) },
                    Xform { pos: Vec3::new(0.0, 0.0, -k * 2.0), rot: glam::Mat3::IDENTITY },
                ];
                let req = crate::skin_gpu::Request { key: "blur rig", base: &base, palette: &palette, scale: Vec3::ONE, origin: Vec3::ZERO };
                slot = Some(r.skin_mesh(&rs.device, slot, &req));
                let at = Vec3::new(-8.0, 5.0 + k * 0.1, 4.0);
                r.set_item(rig, vec![PartDraw { custom_mesh: slot, ..part(block, MeshKind::Block, at, Vec3::splat(3.0)) }]);
            }
            if step == 5 {
                r.remove_item(mover);
            }
            draw(&mut r, &rs, cam, dir);
            assert!(r.sun.keeps_blur(1), "step {step}: cascade 1 was blurred whole");
            let kept = sun_atlas(&r, &rs);
            assert!(kept != before, "step {step}: no shadow moved");
            r.sun.forget();
            draw(&mut r, &rs, cam, dir);
            let whole = sun_atlas(&r, &rs);
            assert!(kept == whole, "step {step}: {} bytes differ", kept.iter().zip(&whole).filter(|(a, b)| a != b).count());
            before = whole;
        }

        // A live caster partly covers the settled one. Filtering the nearer
        // depth from each layer must equal drawing both into one attachment.
        let ball = part(block, MeshKind::Ball, Vec3::new(1.0, 10.0, -8.0), Vec3::splat(8.0));
        r.set_item(mover, vec![ball]);
        draw(&mut r, &rs, cam, dir);
        let merged = sun_atlas(&r, &rs);
        assert!(merged != before, "the overlapping caster made no shadow");
        r.sun_cache.enabled = false;
        r.sun.forget();
        draw(&mut r, &rs, cam, dir);
        assert!(merged == sun_atlas(&r, &rs), "combining depths differed from a single pass");
    }

    #[test]
    fn sun_refreshes_once_after_last_dynamic_caster_leaves() {
        let _guard = gpu_check::lock();
        let Some((mut r, _rs, _)) = setup() else { return };
        let cascades = crate::sun_shadow::cascades(Vec3::ZERO, -Vec3::Z, [0.5; 2], Vec3::Y, 0.2);
        r.sun.plan(&cascades, 5, true);
        assert!(r.sun.plan(&cascades, 5, false).into_iter().all(|due| due));
        assert!(!r.sun.plan(&cascades, 5, false).into_iter().any(|due| due));
    }

    #[test]
    fn static_depth_history_requires_the_same_camera_geometry_and_visible_ranges() {
        let mut cache = DepthHistory::default();
        let key = StaticDepthKey {
            projection: Mat4::IDENTITY.to_cols_array_2d(),
            camera: Vec3::ZERO,
            ssao: [1.0; 4],
            static_gen: 4,
            mesh_gen: 7,
        };
        let ranges = [(Pass::Opaque, (0, 0), 2, 4, 0)];
        assert!(!cache.matches(None, &[]));
        cache.record(Some(key), &ranges, true, true);
        assert!(cache.matches(Some(key), &ranges));
        assert!(!cache.matches(Some(key), &[]));
        assert!(!cache.matches(Some(StaticDepthKey { camera: Vec3::X, ..key }), &ranges));
        assert!(!cache.matches(Some(StaticDepthKey { static_gen: 5, ..key }), &ranges));
        assert!(!cache.matches(Some(StaticDepthKey { ssao: [0.0; 4], ..key }), &ranges));
        cache.record(None, &ranges, true, true);
        assert!(!cache.matches(Some(key), &ranges));
    }

    /// Two terrain triangles in the same y=-4 plane as the test road.
    fn terrain_contact(
        r: &mut Renderer,
        rs: &egui_wgpu::RenderState,
        material: &str,
    ) {
        use roblox_editor_core::terrain::{material_index, palette, TerrainVertex};
        let pal = palette(material_index(material).unwrap(), 0);
        let mut params = vec![[0.0; 4]; TERRAIN_PALETTE * 4];
        let i = 4 * pal as usize;
        params[i] = [1.0, 0.0, 0.0, -1.0]; // no downloaded pack
        params[i + 1] = [1.0, 0.0, 1.0, 0.0];
        params[i + 2] = [1.0, 1.0, 0.0, 0.0];
        params[i + 3] = [0.2, 0.2, 0.2, 0.0];
        r.set_terrain_params(&rs.queue, &params);
        let quad = [[-7.0, -1.0], [7.0, -1.0], [7.0, -19.0], [-7.0, -19.0]];
        let verts = [0, 1, 2, 0, 2, 3].into_iter().enumerate().map(|(i, at)| {
            let [x, z] = quad[at];
            TerrainVertex {
                pos: [x, -4.0, z],
                normal: [0, 127, 0, (i % 3) as i8],
                palette: [pal; 4], axis: [8; 4], rand: [0; 4], wind_local: [0.0; 4],
            }
        }).collect::<Vec<_>>();
        r.set_terrain_chunk(&rs.device, [0; 3], &verts);
    }

    fn reflection_frame<'a>(doc: &roblox_editor_core::doc::Document, lights: &'a [LightRaw]) -> Frame<'a> {
        let cam = crate::camera::Camera {
            pos: Vec3::ZERO, yaw: 0.0, pitch: 0.0, fov_deg: 90.0,
            ..Default::default()
        };
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128.0, 128.0));
        let irr = [Vec3::splat(0.5); 6];
        let fl = crate::lighting::globals(doc, &cam, rect, lights.len(), false, &irr, &irr);
        let mut frame = Frame {
            globals: fl.globals,
            postfx: Default::default(),
            quality: None,
            cull_view_proj: cam.view_proj(rect),
            fov_y: cam.fov_deg.to_radians(),
            lights,
            shadows: false,
            reflection_camera: None,
            immediate_shadows: true,
            sun_cascades: crate::sun_shadow::cascades(cam.pos, cam.forward(), [1.0, 1.0], fl.sun, 0.2),
            lines: &[],
            sky: false,
            water: Default::default(),
            clouds: None,
            probe: None,
            wireframe: false,
        };
        frame.globals.ambient = [0.05, 0.05, 0.05, 1.0];
        frame.globals.sky_grad[1][3] = 1.0;
        frame.globals.fog[2] = 0.0;
        frame.globals.params[1] = 1.0;
        frame.globals.sun_dir[3] = 0.0;
        frame
    }

    fn reflection_floor(r: &mut Renderer, rs: &egui_wgpu::RenderState, block: PartDraw) -> PartDraw {
        let pavement = r.add_texture_surface(&rs.device, &rs.queue, 2, 2, &[255; 16], None,
            Some((2, 2, &[128, 128, 170, 0].repeat(4))));
        PartDraw {
            texture: Some(pavement), tex_mode: TexMode::Solid, surface_tint: Some([0.15; 3]),
            color: [0.15; 3], material_id: 1376, material: 0.0, mat_layer: -1, surfaces: 0,
            reflectance: 0.0, placeholder: false, tex_albedo: 1.0,
            ..part(block, MeshKind::Block, Vec3::new(0.0, -4.1, -10.0), Vec3::new(14.0, 0.2, 18.0))
        }
    }

    #[test]
    fn surface_reflection_wet_grain_catches_a_colored_lamp_without_history() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        if !r.supports_surface_reflections() { return; }
        let doc = roblox_editor_core::doc::Document::new_place();
        let panel = Ref::new();
        let floor = reflection_floor(&mut r, &rs, block);
        // A red PointLight without visible geometry. Its mirror direction on
        // the y = -4 plane hits (0, -4, -10), near pixel (64, 90).
        let lights = [LightRaw {
            pos_range: [0.0, 0.0, -20.0, 24.0],
            color: [1.0, 0.0, 0.0, 0.0],
            extra: [0.0, 0.0, 0.0, -1.0],
            ..Default::default()
        }];
        // A Soft voxel scene can gather more sources than the direct shadow
        // list. Put the only nearby lamp after that many offscreen lights.
        let mut volume = vec![LightRaw {
            pos_range: [-90., 2., 0., 2.],
            ..lights[0]
        }; roblox_editor_core::mech::MAX_LIGHTS];
        volume.extend(lights);
        // Also test the normal steady-state path. Fill the local radiance
        // around the receiver, leaving the optional direction layers empty
        // as in a Soft grid. The highlight must still point at the lamp.
        use crate::lightgrid_gpu::{GridRegion, GridTexture, GridUpload};
        let mid = crate::lightgrid::dims().map(|d| d / 2);
        let local = [255, 0, 0, 1].repeat(16 * 16 * 16);
        let sky = [255, 255].repeat(16 * 16 * 16);
        let lo = mid.map(|n| n - 8);
        let hi = mid.map(|n| n + 7);
        r.upload_lightgrid(GridUpload::new_bytes(&[
            GridRegion { texture: GridTexture::Local, lo, hi, src: &local, packed: true },
            GridRegion { texture: GridTexture::Sky, lo, hi, src: &sky, packed: true },
        ]));
        for (level, soft, grid) in [
            (1, false, false), (21, false, false), (1, true, false), (21, true, false),
            (1, true, true), (21, true, true),
        ] {
            let mut frame = reflection_frame(&doc, if grid { &volume } else { &lights });
            if grid {
                let [x, y, z] = mid.map(|v| -(v as f32));
                frame.globals.lightgrid = [x, y, z, 1.0];
            }
            let quality = crate::quality::Profile::at(level);
            frame.quality = Some(quality);
            frame.globals.perf[0] = quality.detail();
            frame.globals.perf[3] = 1.0;
            frame.globals.sun_color[3] = if soft { 1.0 } else { 0.0 };
            frame.globals.sky_grad = [[0.0; 4]; 2];
            let mut sample = |wet: f32, draw: PartDraw| {
                // Force a cut each time so no screen hit can supply the red.
                frame.reflection_camera = Some((doc.id, Ref::new()));
                frame.globals.reflection[2] = wet;
                r.set_item(panel, vec![draw]);
                r.render(&rs, [128, 128], &frame);
                r.finish_frame(&rs);
                let image = r.read_frame(&rs).unwrap().2;
                let red = |x: usize, y: usize| {
                    let p = (y * 128 + x) * 4;
                    i32::from(image[p]) - i32::from(image[p + 1])
                };
                // At this perspective the last two samples put the half
                // vector about 9 degrees off normal, along and across the
                // grain highlight. The first is farther from the lamp.
                (red(64, 90), red(88, 90), red(64, 108), red(68, 90))
            };
            let (dry, ..) = sample(0.0, floor);
            let (wet, side, along, across) = sample(0.85, floor);
            let (blocked, ..) = sample(0.85, PartDraw { surface_finish: 1, ..floor });
            assert!(along > across + 2,
                "wet lamp level {level}, soft {soft}, grid {grid}: along {along}, across {across}");
            assert!(wet > dry.max(side) + 10, "level {level}, soft {soft}, grid {grid}: wet {wet}, dry {dry}, side {side}");
            assert!((blocked - dry).abs() <= 2, "level {level}, soft {soft}, grid {grid}: opted out {blocked}, dry {dry}");
        }
    }

    fn pool_mesh(r: &mut Renderer, rs: &egui_wgpu::RenderState, water: f32) -> u32 {
        let quad = [(-0.5, 0.5), (0.5, 0.5), (0.5, -0.5), (-0.5, 0.5), (0.5, -0.5), (-0.5, -0.5)];
        let alpha = ((1.0 - 0.5 * water) * 255.0).round() / 255.0;
        r.add_mesh_colored(&rs.device,
            &quad.map(|(x, z)| Vec3::new(x, 0.5, z)), &[Vec3::Y; 6], &[glam::Vec2::ZERO; 6],
            &[glam::Vec4::new(1.0, 1.0, 1.0, -1.0 - alpha); 6])
    }

    #[test]
    fn surface_reflection_offscreen_card_is_live_on_the_first_wet_frame() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        if !r.supports_surface_reflections() || r.tight { return; }
        let doc = roblox_editor_core::doc::Document::new_place();
        let mut frame = reflection_frame(&doc, &[]);
        // Look down 45 degrees. Only geometry at or below y=0 is on screen.
        // The standing water at y=-4 puts a virtual card at (+/-3,-12,-12).
        let turn = Mat4::from_rotation_x(std::f32::consts::FRAC_PI_4);
        frame.cull_view_proj *= turn;
        let g = &mut frame.globals;
        g.view_proj = (Mat4::from_cols_array_2d(&g.view_proj) * turn).to_cols_array_2d();
        g.inv_view_proj = (turn.transpose() * Mat4::from_cols_array_2d(&g.inv_view_proj)).to_cols_array_2d();
        g.reflection[2] = 1.0;
        frame.reflection_camera = Some((doc.id, Ref::new()));
        let pool = pool_mesh(&mut r, &rs, roblox_editor_core::mech::RAIN_MAX_COVERAGE);
        let floor = reflection_floor(&mut r, &rs, block);
        r.set_item(Ref::new(), vec![PartDraw { custom_mesh: Some(pool), surface_finish: WET_COVER, ..floor }]);
        let emitter = Ref::new();
        let card = |x, mask| PartDraw {
            color: [1.0, 0.0, 0.0], material: 1.0, material_id: 288, mat_layer: -1, surface_finish: mask,
            ..part(block, MeshKind::Block, Vec3::new(x, 4.0, -12.1), Vec3::new(3.0, 5.0, 0.2))
        };
        let sample = |r: &mut Renderer, frame: &Frame, size: u32| {
            r.render(&rs, [size, size], frame);
            r.finish_frame(&rs);
            let image = r.read_frame(&rs).unwrap().2;
            let red = |x: usize| {
                let at = (size as usize * (size as usize / 2) + x * size as usize / 128) * 4;
                i32::from(image[at]) - i32::from(image[at+1])
            };
            (red(53), red(75), r.stats.draw_calls)
        };
        r.set_item(emitter, vec![card(3.0, 0)]);
        let first = sample(&mut r, &frame, 128);
        // The first static cell publication can advance static_gen once.
        // Once resident, moving the ripple clock must not redraw the view.
        let resident = sample(&mut r, &frame, 128);
        frame.water.time = 0.25;
        let still = sample(&mut r, &frame, 128);
        assert!(first.1 > first.0 + 20, "first-frame card {first:?}");
        assert!((resident.1 - first.1).abs() <= 2 && (still.1 - first.1).abs() <= 2 && still.2 < first.2,
            "stationary {first:?} -> {resident:?} -> {still:?}");
        r.set_item(emitter, vec![card(-3.0, 0)]);
        let moved = sample(&mut r, &frame, 128);
        let resized = sample(&mut r, &frame, 192);
        for shot in [moved, resized] {
            assert!(shot.0 > shot.1 + 20, "moved card {shot:?}");
        }
        r.set_item(emitter, vec![card(-3.0, NO_PLANAR)]);
        let hidden = sample(&mut r, &frame, 192);
        assert!(hidden.0 < moved.0 - 18, "hidden card persisted {hidden:?}");
        frame.globals.reflection[2] = 0.0;
        r.set_item(emitter, vec![card(-3.0, 0)]);
        let dry = sample(&mut r, &frame, 192);
        assert!(dry.0 < moved.0 - 18 && r.target.as_ref().unwrap().wet.is_none(), "dry {dry:?}");
    }

    #[test]
    fn surface_reflection_on_vertical_mesh_uses_material_depth_and_camera_history() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        if !r.supports_surface_reflections() { return; }
        let doc = roblox_editor_core::doc::Document::new_place();
        let mut frame = reflection_frame(&doc, &[]);
        let block = PartDraw {
            material: 0.0, material_id: 256, mat_layer: -1, surfaces: 0, reflectance: 0.0,
            color: [1.0; 3], placeholder: false, tex_albedo: 1.0, ..block
        };
        // A bright red card at (0, 0, -14) reflected in the vertical plane
        // x = 4 has a virtual center at (8, 0, -14), or pixel (100, 64).
        let emitter = Ref::new();
        let card = PartDraw {
            color: [1.0, 0.0, 0.0], material: 1.0, material_id: 288,
            ..part(block, MeshKind::Block, Vec3::new(0.0, 0.0, -14.1), Vec3::new(5.0, 8.0, 0.2))
        };
        r.set_item(emitter, vec![card]);
        let panel = Ref::new();
        let owner = (doc.id, Ref::new());
        let map = |r: &mut Renderer, rough: u8| {
            r.add_texture_surface(&rs.device, &rs.queue, 2, 2, &[255; 16], None,
                Some((2, 2, &[128, 128, rough, 255].repeat(4))))
        };
        let smooth = map(&mut r, 0);
        let matte = map(&mut r, 255);
        let wall = |x: f32, texture| PartDraw {
            texture: Some(texture), tex_mode: TexMode::Solid, surface_tint: Some([1.0; 3]),
            ..part(block, MeshKind::Block, Vec3::new(x + 0.1, 0.0, -10.0), Vec3::new(0.2, 14.0, 18.0))
        };
        // Grain with a smooth but bumpy substrate. Tokyo's sampled street
        // has r=0.233, slope²=0.069 and metalness=0.030. A water film
        // levels the relief enough to reflect a contact even in dim light.
        let bumpy = r.add_texture_surface(&rs.device, &rs.queue, 2, 2, &[255; 16], None,
            Some((2, 2, &[160, 128, 60, 8].repeat(4))));
        let floor = reflection_floor(&mut r, &rs, block);
        // Use the exporter's byte quantization and the GPU mesh tint
        // convention. Sample two alpha steps to either side of the cut.
        use roblox_editor_core::mech::{RAIN_CONTOUR, RAIN_MAX_COVERAGE};
        let [bank, shallow, puddle] = [RAIN_CONTOUR - 4.0 / 255.0, RAIN_CONTOUR + 4.0 / 255.0, RAIN_MAX_COVERAGE]
            .map(|water| pool_mesh(&mut r, &rs, water));
        let sample = |r: &mut Renderer, frame: &Frame, x: usize, y: usize| {
            r.render(&rs, [128, 128], frame);
            r.finish_frame(&rs);
            let image = r.read_frame(&rs).unwrap().2;
            let at = (y * 128 + x) * 4;
            let red = |p| i32::from(image[p]) - i32::from(image[p + 1]);
            if x == 64 {
                // Catch even one missing row in the contact.
                (0..8).map(|i| red(at + i * 128 * 4)).min().unwrap()
            } else { red(at) }
        };
        let draw = |r: &mut Renderer, frame: &Frame| sample(r, frame, 100, 64);
        for level in [1, 21] {
            let quality = crate::quality::Profile::at(level);
            frame.quality = Some(quality);
            frame.globals.perf[0] = quality.detail();
            frame.globals.ssao[3] = if quality.ssao() { 1.0 } else { 0.0 };
            r.set_item(panel, vec![wall(4.0, smooth)]);
            frame.reflection_camera = None;
            let fallback = draw(&mut r, &frame);
            assert!(r.target.as_ref().unwrap().reflection.is_none());
            frame.reflection_camera = Some(owner);
            let first = draw(&mut r, &frame);
            assert!((first - fallback).abs() <= 2, "first frame must use the probe");
            assert_eq!(r.reflection_confidence(), Some(0.0));
            // The readback above may take longer than a frame. Keep the
            // actual previous view, as the player and still camera do.
            let reflected = draw(&mut r, &frame);
            assert_eq!(r.reflection_confidence(), Some(1.0));
            r.cut_surface_history();
            assert_eq!(r.reflection_confidence(), None);
            assert_eq!(draw(&mut r, &frame), first, "cut inherited the card");
            assert_eq!(r.reflection_confidence(), Some(0.0));
            assert!(reflected > fallback + 30, "level {level}: red {reflected}, fallback {fallback}");
            // The virtual card spans x=89..112. At the far edge a coarse
            // step can leave the card before passing through its depth.
            let edge = sample(&mut r, &frame, 108, 64);
            let beyond = sample(&mut r, &frame, 116, 64);
            assert!(edge > fallback + 30 && beyond < fallback + 10,
                "level {level}: center {reflected}, edge {edge}, beyond {beyond}, fallback {fallback}");
            frame.reflection_camera = Some((owner.0, Ref::new()));
            assert_eq!(draw(&mut r, &frame), first, "another camera inherited the card");
            frame.reflection_camera = Some(owner);
            r.set_item(panel, vec![wall(4.0, matte)]);
            let rough = draw(&mut r, &frame);
            assert!((draw(&mut r, &frame) - rough).abs() <= 2, "matte material reflected the card");
            r.set_item(panel, vec![PartDraw { surface_finish: 1, ..wall(4.0, smooth) }]);
            assert_eq!(draw(&mut r, &frame), first, "opted-out wall inherited the card");
            // The wall moves enough to disocclude pixels, without a camera cut.
            r.set_item(panel, vec![wall(5.0, smooth)]);
            let moved = draw(&mut r, &frame);
            frame.reflection_camera = None;
            assert!((draw(&mut r, &frame) - moved).abs() <= 2, "stale depth on the moved surface");

            // A dull road should return a much weaker contact colour than
            // the polished wall, and only in rain. Use the very same map
            // on absorbent fabric to exercise the material exclusion.
            frame.reflection_camera = Some(owner);
            r.set_item(panel, vec![floor]);
            let contact = |r: &mut Renderer, frame: &Frame| sample(r, frame, 64, 88);
            let dry = contact(&mut r, &frame);
            // An incomplete rain film retains the emitter on rough grain
            // without reaching the opacity of a full film or standing water.
            frame.globals.reflection[2] = 0.58;
            let damp = contact(&mut r, &frame);
            frame.globals.reflection[2] = 1.0;
            let wet = contact(&mut r, &frame);
            eprintln!("level {level}: dry {dry}, damp {damp}, wet {wet}, polished {reflected}");
            assert!(wet > dry + 2 && wet < reflected, "wet contact level {level}");
            assert!(damp > dry && damp < wet, "film at level {level}: dry {dry}, damp {damp}, wet {wet}");
            let tinted = PartDraw { custom_mesh: Some(puddle), ..floor };
            r.set_item(panel, vec![tinted]);
            let tinted_wet = contact(&mut r, &frame);
            let [outside, inside, pooled] = [bank, shallow, puddle].map(|mesh| {
                r.set_item(panel, vec![PartDraw { custom_mesh: Some(mesh), surface_finish: WET_COVER, ..floor }]);
                contact(&mut r, &frame)
            });
            assert!((outside - wet).abs() <= 3, "coverage below the shoreline changed wet grain at level {level}");
            assert!(inside > outside + 2 && pooled > inside,
                "shoreline level {level}: grain {outside}, shallow {inside}, pool {pooled}");
            eprintln!("level {level}: tinted {tinted_wet}, pool {pooled}");
            assert!((tinted_wet - wet).abs() <= 3, "unmarked vertex alpha changed the rain response");
            assert!(pooled > tinted_wet + 8, "coverage did not concentrate standing water at level {level}");
            // Hold both the camera and light still. Advancing only scenery
            // time must move the reflected card in water, while the bank
            // remains stationary. Repeated passes at one time are identical.
            let motion = |r: &mut Renderer, frame: &mut Frame, mesh| {
                r.set_item(panel, vec![PartDraw { custom_mesh: Some(mesh), surface_finish: WET_COVER, ..floor }]);
                let mut capture = |seconds| {
                    frame.water.time = seconds;
                    r.render(&rs, [512, 512], frame);
                    r.finish_frame(&rs);
                    let p = r.read_frame(&rs).unwrap().2;
                    p.chunks_exact(512 * 4).skip(296).take(124)
                        .flat_map(|row| row[150 * 4..362 * 4].iter().copied()).collect::<Vec<_>>()
                };
                drop(capture(0.0));
                let before = capture(0.0);
                let held = capture(0.0);
                let after = capture(0.31);
                let changes = |b: &[u8]| before.iter().zip(b).filter(|(a, d)| a.abs_diff(**d) > 3).count();
                assert_eq!(changes(&held), 0, "held image changed at level {level}");
                changes(&after)
            };
            assert_eq!(motion(&mut r, &mut frame, bank), 0, "wet bank moved at level {level}");
            assert!(motion(&mut r, &mut frame, puddle) > 30, "stationary pool at level {level}");
            frame.water.time = 0.0;
            frame.globals.reflection[2] = 0.0;
            assert!((contact(&mut r, &frame) - dry).abs() <= 2, "standing water after rain stopped");
            frame.globals.reflection[2] = 1.0;
            r.set_item(panel, vec![PartDraw { material_id: 1312, ..floor }]);
            assert!((contact(&mut r, &frame) - dry).abs() <= 2, "fabric took on a water film");

            r.set_item(panel, vec![PartDraw {
                texture: Some(bumpy), material_id: 272, surface_finish: (8 << 4) | (1 << 8), ..floor
            }]);
            frame.globals.reflection[2] = 0.0;
            frame.globals.sky_grad[1][3] = 0.0;
            let ground = contact(&mut r, &frame);
            frame.globals.reflection[2] = 0.85;
            let damp = contact(&mut r, &frame);
            eprintln!("level {level}: bumpy asphalt dry {ground}, wet {damp}");
            assert!(damp > ground + 6 && damp < reflected, "wet bumpy contact level {level}");
            frame.globals.sky_grad[1][3] = 1.0;

            // A voxel material uses the same response as a mesh. Changing
            // palette must leave sand dry at both terrain quality levels.
            r.remove_item(panel);
            terrain_contact(&mut r, &rs, "Asphalt");
            frame.globals.perf[3] = 1.0;
            frame.globals.reflection[2] = 0.0;
            let bare = contact(&mut r, &frame);
            frame.globals.reflection[2] = 1.0;
            let terrain_wet = contact(&mut r, &frame);
            assert!(terrain_wet > bare + 2, "terrain level {level}: wet {terrain_wet}, dry {bare}");
            terrain_contact(&mut r, &rs, "Sand");
            assert!((contact(&mut r, &frame) - bare).abs() <= 2, "wet sand level {level}");
            r.clear_terrain();
            frame.globals.perf[3] = 0.0;

            // A luminous facade by a nearly edge-on wet street. At this
            // angle, alternating rows can lose source depth or jump over
            // the facade when the ray marches across small features.
            r.set_item(emitter, vec![part(card, MeshKind::Block,
                Vec3::new(0.0, 8.0, -128.1), Vec3::new(64.0, 24.0, 0.2))]);
            let street = PartDraw { texture: Some(bumpy), material_id: 272, surface_finish: (8 << 4) | (1 << 8), ..floor };
            r.set_item(panel, vec![part(street, MeshKind::Block,
                Vec3::new(0.0, -4.1, -66.0), Vec3::new(64.0, 0.2, 132.0))]);
            frame.globals.reflection[2] = 0.85;
            for _ in 0..2 {
                r.render(&rs, [720, 720], &frame);
                r.finish_frame(&rs);
            }
            let pixels = r.read_frame(&rs).unwrap().2;
            let profile: Vec<_> = (375..406).map(|y| {
                let p = (y * 720 + 360) * 4;
                i32::from(pixels[p]) - i32::from(pixels[p + 1])
            }).collect();
            assert!(profile.iter().all(|&p| p > 10), "missing reflected facade level {level}: {profile:?}");
            assert!(profile.windows(2).all(|p| (p[0] - p[1]).abs() < 20),
                "discontinuity on wet surface level {level}: {profile:?}");
            // With the eye one stud above the surface, the reflected center
            // of a light at y = 9 is over ten receiver depths away. The
            // reflection is well inside the image despite the long ray.
            r.set_item(emitter, vec![part(card, MeshKind::Block,
                Vec3::new(0.0, 9.0, -100.1), Vec3::new(32.0, 6.0, 0.2))]);
            r.set_item(panel, vec![part(street, MeshKind::Block,
                Vec3::new(0.0, -1.1, -52.0), Vec3::new(64.0, 0.2, 104.0))]);
            for _ in 0..2 {
                r.render(&rs, [720, 720], &frame);
                r.finish_frame(&rs);
            }
            let pixels = r.read_frame(&rs).unwrap().2;
            let grazing: Vec<_> = (397..403).map(|y| {
                let p = (y * 720 + 360) * 4;
                i32::from(pixels[p]) - i32::from(pixels[p + 1])
            }).collect();
            assert!(grazing.iter().all(|&p| p > 10), "missing high lamp at level {level}: {grazing:?}");
            r.set_item(emitter, vec![card]);
            // Measure steady, submitted rendering only. Warm both paths
            // before alternating samples to limit clock and pipeline bias.
            r.set_item(panel, vec![floor, wall(4.0, smooth)]);
            let batch = |r: &mut Renderer, frame: &Frame, count: usize| {
                let start = std::time::Instant::now();
                for _ in 0..count {
                    r.render(&rs, [720, 720], frame);
                    r.finish_frame(&rs);
                }
                crate::render_thread::wait();
                rs.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                start.elapsed().as_secs_f64() * 1000.0 / count as f64
            };
            let mut times = [[0.0; 5]; 2];
            for i in 0..5 {
                for j in 0..2 {
                    let which = (i + j) % 2;
                    frame.reflection_camera = (which != 0).then_some(owner);
                    batch(&mut r, &frame, 3);
                    times[which][i] = batch(&mut r, &frame, 12);
                }
            }
            for t in &mut times { t.sort_by(f64::total_cmp); }
            eprintln!("level {level}: 720² off {:.3} ms, on {:.3} ms", times[0][2], times[1][2]);
            frame.globals.reflection[2] = 0.0;
        }
    }

    #[test]
    fn water_and_glass_hide_only_the_far_side_of_effects() {
        use crate::world_gui::{FxFrame, FxParticle, FxVertex};

        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        let cam = crate::camera::Camera {
            pos: Vec3::ZERO, yaw: 0.0, pitch: 0.0, fov_deg: 90.0,
            ..Default::default()
        };
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(96.0, 96.0));
        let doc = roblox_editor_core::doc::Document::new_place();
        let irr = [Vec3::splat(0.5); 6];
        let fl = crate::lighting::globals(&doc, &cam, rect, 0, false, &irr, &irr);
        let mut frame = Frame {
            globals: fl.globals,
            postfx: Default::default(),
            quality: None,
            cull_view_proj: cam.view_proj(rect),
            fov_y: cam.fov_deg.to_radians(),
            lights: &[],
            shadows: false,
            reflection_camera: None,
            immediate_shadows: true,
            sun_cascades: crate::sun_shadow::cascades(cam.pos, cam.forward(), [1.0, 1.0], fl.sun, 0.2),
            lines: &[],
            sky: false,
            water: Default::default(),
            clouds: None,
            probe: None,
            wireframe: false,
        };
        // Studio Play comparison: one strip spans both sides of the
        // interface at z=-10. Particles above it sit on opposite sides too.
        let mut fx = FxFrame {
            vp: cam.view_proj_reverse_z_rel(rect).to_cols_array_2d(),
            cam_back: [0.0, 0.0, 1.0, 0.0],
            ..Default::default()
        };
        let color = [255, 0, 0, 255];
        let look = [4.0, 0.0, 0.0, 1.0];
        let tex = egui::TextureId::default();
        let strip = [(-6.0, -12.0), (4.0, -8.0)].map(|(x, z)| [-1.0, 1.0].map(|y| FxVertex {
            pos: [x, y, z], at: [x, 0.0, z], color, look, ..Default::default()
        }));
        fx.push_strip(tex, true, strip.as_flattened(), &[0, 1, 3, 0, 3, 2]);
        fx.push_particles(tex, &[(-3.0, 3.0, -12.0), (2.0, 2.0, -8.0)].map(|(x, y, z)| FxParticle {
            centre: [x, y, z], e1: [1.0, 0.0, 0.0], e2: [0.0, 1.0, 0.0], color, look, ..Default::default()
        }));

        let quad = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)];
        let plane = r.add_mesh(&rs.device, &quad.map(|(x, y)| Vec3::new(x, y, 0.0)), &[Vec3::Z; 6], &[glam::Vec2::ZERO; 6]);
        let panel = Ref::new();
        let slab = |z| part(block, MeshKind::Block, Vec3::new(0.0, 0.0, z), Vec3::new(32.0, 32.0, 0.2));
        r.set_item(Ref::new(), vec![PartDraw { color: [0.1; 3], ..slab(-14.0) }]);
        for (material, mesh) in [(3.0, None), (5.0, Some(plane)), (0.0, None)] {
            r.set_item(panel, vec![PartDraw {
                material, custom_mesh: mesh, alpha: 0.4, color: [0.25, 0.1, 0.8], ..slab(-10.0)
            }]);
            for quality in [Some(crate::quality::Profile::at(1)), None] {
                frame.quality = quality;
                let [baseline, with_fx] = [None, Some(&fx)].map(|effects| {
                    r.render_with_effects(&rs, [96, 96], &frame, effects);
                    r.finish_frame(&rs);
                    r.read_frame(&rs).unwrap().2
                });
                // The same frame with cold depth products must match, including
                // the updated scene colours under the glass and the active effects.
                r.target.as_mut().unwrap().depth_history = DepthHistory::default();
                r.render_with_effects(&rs, [96, 96], &frame, Some(&fx));
                r.finish_frame(&rs);
                let cold = r.read_frame(&rs).unwrap().2;
                assert!(cold == with_fx, "depth reuse changed the image for material {material}");
                if material == 0.0 { continue; }
                for y in [48, 36] {
                    let red = |x: usize| (y * 96 + x) * 4;
                    let delta = |x| with_fx[red(x)] as i32 - baseline[red(x)] as i32;
                    assert!(delta(36).abs() <= 2, "material {material}, y={y}: far-side red changed by {}", delta(36));
                    assert!(delta(60) > 50, "material {material}, y={y}: near-side red changed by {}", delta(60));
                }
            }
        }
    }

    #[test]
    fn pixel_probe_captures_passes_and_shader_fragments() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            return;
        };
        let r_opaque = Ref::new();
        let r_trans = Ref::new();
        let opaque = PartDraw {
            color: [0.8, 0.1, 0.1],
            alpha: 1.0,
            ..part(block, MeshKind::Block, Vec3::new(0.0, 0.0, -10.0), Vec3::new(8.0, 8.0, 2.0))
        };
        let trans = PartDraw {
            color: [0.1, 0.2, 0.9],
            alpha: 0.5,
            ..part(block, MeshKind::Block, Vec3::new(0.0, 0.0, -6.0), Vec3::new(8.0, 8.0, 1.0))
        };
        r.set_item(r_opaque, vec![opaque]);
        r.set_item(r_trans, vec![trans]);

        let (backend, tier, samples) = r.pixel_inspect_env_info();
        let armed = r.begin_pixel_capture(
            &rs,
            crate::pixel_probe::CaptureMeta {
                seq: 1,
                viewport_pos: [160.0, 90.0],
                viewport_rect: [0.0, 0.0, 320.0, 180.0],
                uv: [0.5, 0.5],
                texel: [160, 90],
                display_size: [320, 180],
                include_shader_probe: true,
                backend,
                binding_tier: tier,
                msaa_samples: samples,
                lighting_style: "Realistic".into(),
                tonemap: "Default".into(),
                exposure: 1.0,
                world_hits: Vec::new(),
                lighting: None,
                gui_layers: Vec::new(),
            },
        );
        assert!(armed);

        let mut cam = crate::camera::Camera::default();
        cam.pos = Vec3::ZERO;
        cam.yaw = 0.0;
        cam.pitch = 0.0;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 180.0));
        let vp_cull = cam.view_proj(rect);
        let vp_gpu = cam.view_proj_reverse_z_rel(rect);
        let dir = cam.forward();
        let mut globals: Globals = bytemuck::Zeroable::zeroed();
        globals.view_proj = vp_gpu.to_cols_array_2d();
        globals.inv_view_proj = cam.inv_view_proj_rel(rect).to_cols_array_2d();
        globals.cam_pos = [cam.pos.x, cam.pos.y, cam.pos.z, 0.0];
        globals.sun_dir = [0.0, 1.0, 0.0, 1.5];
        globals.sun_color = [1.0, 1.0, 1.0, 0.0];
        globals.ambient = [0.2, 0.2, 0.2, 1.0];
        globals.outdoor = [0.3, 0.3, 0.3, 1.0];
        globals.params = [0.0, 1.0, 0.0, 0.0];
        globals.perf = [2.0, 0.0, 0.0, 0.0];
        let cascades = crate::sun_shadow::cascades(cam.pos, dir, [0.5 * 16.0 / 9.0, 0.5], Vec3::Y, 0.2);
        let frame = Frame {
            globals,
            postfx: Default::default(),
            quality: None,
            cull_view_proj: vp_cull,
            fov_y: cam.fov_deg.to_radians(),
            lights: &[],
            shadows: false,
            reflection_camera: None,
            immediate_shadows: true,
            sun_cascades: cascades,
            lines: &[],
            sky: true,
            water: Default::default(),
            clouds: None,
            probe: None,
            wireframe: false,
        };
        r.render(&rs, [320, 180], &frame);
        r.finish_frame(&rs);
        r.finish_pixel_capture(&rs);
        crate::render_thread::wait();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let res = loop {
            if let Some(got) = r.poll_pixel_capture(&rs) {
                break got;
            }
            assert!(std::time::Instant::now() < deadline, "GPU timed out capturing the pixel inspector frame");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(res.loupe_size, crate::pixel_probe::LOUPE_SIZE);
        assert_eq!(res.loupe_rgba.len(), (9 * 9 * 4) as usize);

        let scene_tap = res.passes.iter().find(|p| p.id == "scene").expect("scene tap");
        assert!(scene_tap.ran, "scene pass should run");
        let post_tap = res.passes.iter().find(|p| p.id == "postfx_image").expect("post tap");
        assert!(post_tap.ran && post_tap.changed, "postfx_image should run and write display");

        // Verify final_srgb matches actual display buffer pixel at (160, 90)
        if let Some((w, _h, px)) = r.read_frame(&rs) {
            let i = (90 * w as usize + 160) * 4;
            assert_eq!(res.final_srgb, [px[i], px[i + 1], px[i + 2], px[i + 3]]);
        }

        if r.pixel_probe.shader_probe_supported() {
            let probe = res.shader_probe.as_ref().expect("shader probe should be present");
            assert!(
                probe.overdraw_count >= 2,
                "expected >= 2 fragments (opaque + transparent), got {}",
                probe.overdraw_count
            );
            let part_frags: Vec<_> = probe.fragments.iter().filter(|f| f.stage == "part").collect();
            assert!(part_frags.len() >= 2, "expected opaque + transparent part fragments, got {part_frags:?}");
            let red = part_frags
                .iter()
                .find(|f| (f.albedo[0] - 0.8).abs() < 0.02 && f.alpha > 0.99)
                .expect("opaque red part fragment");
            assert!((red.output_linear[0] - 0.4).abs() < 0.02, "expected 0.8*(0.2+0.3)=0.4, got {:?}", red.output_linear);
            let blue = part_frags
                .iter()
                .find(|f| (f.albedo[2] - 0.9).abs() < 0.02 && (f.alpha - 0.5).abs() < 0.02)
                .expect("transparent blue part fragment");
            assert!(blue.flags.iter().any(|fl| fl == "Transparent"));
        }
    }

    /// A moving part above the view (the camera looks down at the floor
    /// under it) is not drawn, but its shadow falls in view: it is drawn
    /// into the sun's cascades all the same.
    #[test]
    fn moving_caster_outside_the_view_still_casts_into_it() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let cam = Vec3::new(0.0, 5.0, 30.0);
        let dir = (Vec3::ZERO - cam).normalize();
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0))]);
        let roof = part(block, MeshKind::Block, Vec3::new(0.0, 80.0, 0.0), Vec3::new(10.0, 2.0, 10.0));
        let caster = Ref::new();
        r.set_item(caster, vec![roof]);
        // (moved: drawn per frame, not batched)
        let moved = Xform { pos: roof.xf.pos + Vec3::X * 0.5, rot: roof.xf.rot };
        assert!(r.move_item(caster, roof.xf, moved));
        let stats = draw(&mut r, &rs, cam, dir);
        assert!(!sphere_visible(&frustum(Mat4::perspective_rh(1.0, 16.0 / 9.0, 0.1, 1000.0) * Mat4::look_to_rh(cam, dir, Vec3::Y)), moved.pos, radius_of(&roof)));
        assert_eq!(stats.shadow_only, 1, "{stats:?}");
        assert!(stats.shadow_casters >= 1, "{stats:?}");
    }

    /// GPU skinning turns each corner's tangent with its bones (and keeps
    /// the handedness) as it does the normal, writing whole 68-byte
    /// vertices: a quarter turn about Y takes U's +X to -Z.
    #[test]
    fn gpu_skinning_turns_the_tangent_with_the_normal() {
        let _guard = gpu_check::lock();
        let Some((_r, rs, _block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let (device, queue) = (&rs.device, &rs.queue);
        let positions = vec![Vec3::ZERO, Vec3::new(0.5, 0.0, 0.0), Vec3::new(0.0, 0.5, 0.0)];
        let normals = vec![Vec3::Z; 3];
        let uvs: Vec<glam::Vec2> = positions.iter().map(|p| p.truncate()).collect();
        let base = crate::skin::Base {
            positions: positions.clone(),
            normals: normals.clone(),
            uvs: uvs.clone(),
            colors: Vec::new(),
            extent: Vec3::ONE,
            center: Vec3::ZERO,
            skin: roblox_editor_core::mesh::Skin {
                bones: Vec::new(),
                corner_bones: vec![[0; 4]; 3],
                corner_weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
                corner_vertex: vec![0, 1, 2],
                vertex_bones: Vec::new(),
                vertex_weights: Vec::new(),
            },
            firsts: vec![0, 1, 2],
            corner_unique: vec![0, 1, 2],
            facs: None,
            whole: true,
        };
        let verts = roblox_editor_core::vertex::corners(&positions, &normals, &uvs, &[], &[]);
        assert_eq!(verts[1].tangent, [127, 0, 0, 127]);
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("skin test"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        });
        let mut skin = crate::skin_gpu::SkinGpu::new(device, true);
        let turn = [Xform { pos: Vec3::ZERO, rot: glam::Mat3::from_rotation_y(std::f32::consts::FRAC_PI_2) }];
        let req = crate::skin_gpu::Request { key: "skin test", base: &base, palette: &turn, scale: Vec3::ONE, origin: Vec3::ZERO };
        let src = skin.source(device, req.key, req.base);
        skin.queue(0, &vbuf, src, &req);
        let size = (verts.len() * std::mem::size_of::<Vertex>()) as u64;
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("skin test read"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        skin.encode(device, queue, &mut encoder);
        encoder.copy_buffer_to_buffer(&vbuf, 0, &read, 0, size);
        queue.submit([encoder.finish()]);
        read.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        let _ = device.poll(wgpu::PollType::wait_indefinitely());
        let mapped = read.slice(..).get_mapped_range().expect("skin test buffer mapped");
        let out: Vec<Vertex> = bytemuck::pod_collect_to_vec(&mapped);
        let close = |a: [f32; 3], b: Vec3| (Vec3::from(a) - b).length() < 1e-3;
        assert!(close(out[1].pos, Vec3::new(0.0, 0.0, -0.5)), "{:?}", out[1]);
        assert!(close(out[1].normal, Vec3::X), "{:?}", out[1]);
        assert_eq!(out[1].tangent, [0, 0, -127, 127], "{:?}", out[1]);
        assert_eq!((out[1].uv, out[2].uv), (verts[1].uv, verts[2].uv));
    }

    /// A creature that stands still while its bones move casts its new shape:
    /// its part is a static instance, so the pose alone must reach the shadow
    /// maps.
    #[test]
    fn bones_moving_under_a_still_part_repose_its_shadow() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        if !r.can_skin_gpu() {
            eprintln!("no compute skinning here: skipped");
            return;
        }
        let positions = vec![Vec3::ZERO, Vec3::new(0.5, 0.0, 0.0), Vec3::new(0.0, 0.5, 0.0)];
        let base = crate::skin::Base {
            normals: vec![Vec3::Z; 3],
            uvs: positions.iter().map(|p| p.truncate()).collect(),
            positions,
            colors: Vec::new(),
            extent: Vec3::ONE,
            center: Vec3::ZERO,
            skin: roblox_editor_core::mesh::Skin {
                bones: Vec::new(),
                corner_bones: vec![[0; 4]; 3],
                corner_weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
                corner_vertex: vec![0, 1, 2],
                vertex_bones: Vec::new(),
                vertex_weights: Vec::new(),
            },
            firsts: vec![0, 1, 2],
            corner_unique: vec![0, 1, 2],
            facs: None,
            whole: true,
        };
        let pose = |r: &mut Renderer, slot: Option<u32>, y: f32| {
            let palette = [Xform { pos: Vec3::new(0.0, y, 0.0), rot: glam::Mat3::IDENTITY }];
            let req = crate::skin_gpu::Request { key: "still part", base: &base, palette: &palette, scale: Vec3::ONE, origin: Vec3::ZERO };
            r.skin_mesh(&rs.device, slot, &req)
        };
        let slot = pose(&mut r, None, 0.0);
        let at = Vec3::new(0.0, 0.0, -20.0);
        r.set_item(Ref::new(), vec![PartDraw { custom_mesh: Some(slot), ..part(block, MeshKind::Block, at, Vec3::splat(4.0)) }]);
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        let t0 = std::time::Instant::now();
        while !r.statics_settled() {
            assert!(t0.elapsed().as_secs() < 20, "cells never settled");
            std::thread::sleep(std::time::Duration::from_millis(5));
            draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        }
        assert!(r.reposed_still_casters().is_empty(), "nothing moved");
        assert_eq!(pose(&mut r, Some(slot), 1.0), slot);
        let moved = r.reposed_still_casters();
        assert_eq!(moved.len(), 1);
        assert!((moved[0].0 - at).length() < 1.0, "{moved:?}");
        pose(&mut r, Some(slot), 0.5);
        assert_eq!(r.reposed.len(), 1, "posed twice between two frames");
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        assert!(r.reposed_still_casters().is_empty(), "drawn");
    }

    /// A body on bones: a trunk, a two-boned arm to each side, the right one
    /// holding a sword, and a three-boned tail. Its rest box is `extent`.
    fn boned_body(extent: Vec3) -> (crate::skin::Base, [(usize, Vec3); 9]) {
        // Each bone's parent and joint; the trunk is its own parent.
        let bones = [
            (0, Vec3::ZERO),
            (0, Vec3::new(-0.6, 1.4, 0.0)),
            (1, Vec3::new(-1.5, 1.4, 0.0)),
            (0, Vec3::new(0.6, 1.4, 0.0)),
            (3, Vec3::new(1.5, 1.4, 0.0)),
            (4, Vec3::new(2.4, 1.4, 0.0)),
            (0, Vec3::new(0.0, -0.8, 0.4)),
            (6, Vec3::new(0.0, -0.8, 1.6)),
            (7, Vec3::new(0.0, -0.8, 2.8)),
        ];
        // From, to, half thickness, and the bones along it.
        let limbs: [(Vec3, Vec3, f32, &[usize]); 5] = [
            (Vec3::new(0.0, -2.8, 0.0), Vec3::new(0.0, 2.8, 0.0), 0.55, &[0]),
            (Vec3::new(-0.6, 1.4, 0.0), Vec3::new(-2.4, 1.4, 0.0), 0.2, &[1, 2]),
            (Vec3::new(0.6, 1.4, 0.0), Vec3::new(2.4, 1.4, 0.0), 0.2, &[3, 4]),
            (Vec3::new(2.4, 0.2, 0.0), Vec3::new(2.4, 2.9, 0.0), 0.07, &[5]),
            (Vec3::new(0.0, -0.8, 0.4), Vec3::new(0.0, -0.8, 3.9), 0.12, &[6, 7, 8]),
        ];
        const STEPS: usize = 12;
        let (mut positions, mut corner_bones, mut corner_weights) = (Vec::new(), Vec::new(), Vec::new());
        for (from, to, thick, along) in limbs {
            let axis = (to - from).normalize();
            let (u, v) = axis.any_orthonormal_pair();
            let mut corner = |step: usize, side: usize| {
                let t = step as f32 / STEPS as f32;
                let (a, b) = [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)][side % 4];
                positions.push((from.lerp(to, t) + (u * a + v * b) * thick) / extent);
                let at = (t * along.len() as f32 - 0.5).clamp(0.0, along.len() as f32 - 1.0);
                let (low, part) = (at as usize, at.fract());
                corner_bones.push([along[low] as u16, along[(low + 1).min(along.len() - 1)] as u16, 0, 0]);
                corner_weights.push([1.0 - part, part, 0.0, 0.0]);
            };
            for step in 0..STEPS {
                for side in 0..4 {
                    for (up, round) in [(0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)] {
                        corner(step + up, side + round);
                    }
                }
            }
            for step in [0, STEPS] {
                for side in [0, 1, 2, 0, 2, 3] {
                    corner(step, side);
                }
            }
        }
        let corners = positions.len() as u32;
        let base = crate::skin::Base {
            normals: vec![Vec3::Y; positions.len()],
            uvs: positions.iter().map(|p| p.truncate()).collect(),
            colors: Vec::new(),
            extent,
            center: Vec3::ZERO,
            skin: roblox_editor_core::mesh::Skin {
                bones: Vec::new(),
                corner_bones,
                corner_weights,
                corner_vertex: (0..corners).collect(),
                vertex_bones: Vec::new(),
                vertex_weights: Vec::new(),
            },
            firsts: (0..corners).collect(),
            corner_unique: (0..corners).collect(),
            facs: None,
            whole: true,
            positions,
        };
        (base, bones)
    }

    /// `boned_body` whose corners say which of them are one vertex of the mesh.
    fn joined_body(extent: Vec3) -> crate::skin::Base {
        let mut base = boned_body(extent).0;
        let mut seen = HashMap::new();
        base.firsts.clear();
        base.corner_unique = (0..base.positions.len())
            .map(|i| {
                let what = (base.positions[i].to_array().map(f32::to_bits), base.skin.corner_bones[i], base.skin.corner_weights[i].map(f32::to_bits));
                *seen.entry(what).or_insert_with(|| {
                    base.firsts.push(i as u32);
                    base.firsts.len() as u32 - 1
                })
            })
            .collect();
        base
    }

    /// A script that paints another corner of a posed body every frame has
    /// its buffer laid out anew once, not every frame, and the paint is kept.
    #[test]
    fn a_painted_body_is_laid_out_anew_once() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, _)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        if !r.can_skin_gpu() {
            eprintln!("no compute skinning here: skipped");
            return;
        }
        let mut base = joined_body(Vec3::new(6.0, 6.0, 8.0));
        let palette = [Xform { pos: Vec3::X, rot: glam::Mat3::IDENTITY }; 9];
        let pose = |r: &mut Renderer, slot: Option<u32>, base: &crate::skin::Base| {
            let slot = r.skin_mesh(&rs.device, slot, &crate::skin_gpu::Request { key: "painted", base, palette: &palette, scale: Vec3::ONE, origin: Vec3::ZERO });
            (slot, r.meshes[slot as usize + BUILTIN_MESHES].bind_key)
        };
        let (mut slot, mut layout) = pose(&mut r, None, &base);
        let mut anew = 0;
        for frame in 0..60 {
            base.uvs[frame * 7].x += 0.25;
            let written = r.rewrite_mesh(&rs.queue, slot, &base.positions, &base.normals, &base.uvs, &base.colors, [0.0; 4]);
            assert_eq!(written, frame > 0, "frame {frame}");
            let now = pose(&mut r, Some(slot), &base);
            anew += usize::from(now.1 != layout);
            (slot, layout) = now;
        }
        assert_eq!(anew, 1);
    }

    /// Corners of a skinned mesh that are alike are posed and held once, and
    /// no pixel of any pose shows it. A corner that differs only in its UV
    /// stays a vertex of its own.
    #[test]
    fn shared_corners_of_a_skinned_mesh_change_no_pixel() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        if !r.can_skin_gpu() {
            eprintln!("no compute skinning here: skipped");
            return;
        }
        let extent = Vec3::new(6.0, 6.0, 8.0);
        let (apart, bones) = boned_body(extent);
        let mut joined = joined_body(extent);
        joined.uvs[7].x += 0.25;
        let uvs = joined.uvs.clone();
        let apart = crate::skin::Base { uvs, ..apart };
        let body = Ref::new();
        let mut slot = None;
        let mut moved = 0;
        let mut last = Vec::new();
        for step in 0..12 {
            let palette: Vec<Xform> = (0..bones.len())
                .map(|b| {
                    let turn = glam::Mat3::from_rotation_z((step * (b + 1)) as f32 * 0.07) * glam::Mat3::from_rotation_y(step as f32 * 0.4);
                    Xform { pos: bones[b].1 - turn * bones[b].1, rot: turn }
                })
                .collect();
            let mut picture = |r: &mut Renderer, key: &str, base: &crate::skin::Base| {
                let at = r.skin_mesh(&rs.device, slot, &crate::skin_gpu::Request { key, base, palette: &palette, scale: Vec3::ONE, origin: Vec3::ZERO });
                slot = Some(at);
                r.set_item(body, vec![PartDraw { custom_mesh: Some(at), ..part(block, MeshKind::Block, Vec3::new(0.0, 12.0, -12.0), extent) }]);
                draw_lit(r, &rs, Vec3::Y * 12.0, -Vec3::Z);
                let m = &r.meshes[at as usize + BUILTIN_MESHES];
                (r.read_frame(&rs).expect("read_frame").2, m.vbuf.size() as usize / std::mem::size_of::<Vertex>(), m.corners())
            };
            let (whole, all, corners) = picture(&mut r, "apart", &apart);
            let (shared, few, same) = picture(&mut r, "joined", &joined);
            assert_eq!((all, corners), (apart.positions.len(), same));
            assert!(few * 4 <= all * 3 && few > joined.firsts.len(), "{few} of {all} vertices");
            assert_eq!(whole.chunks_exact(4).zip(shared.chunks_exact(4)).filter(|(a, b)| a != b).count(), 0, "step {step}");
            moved += usize::from(whole != last);
            last = whole;
        }
        assert_eq!(moved, 12, "the poses are seen");
    }

    /// A Highlight's outline around a body on bones is never cut off by the
    /// box it is drawn in: in wide moves, half outside the picture, behind a
    /// wall and at low and high quality the picture is byte for byte the one
    /// with every body given the whole picture.
    #[test]
    fn a_boned_bodys_outline_is_never_cut_off() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        if !r.can_skin_gpu() {
            eprintln!("no compute skinning here: skipped");
            return;
        }
        let extent = Vec3::new(6.0, 6.0, 8.0);
        let (base, bones) = boned_body(extent);
        let mut seed = 7u32;
        let mut random = move |reach: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0) * reach
        };
        let bodies = [Vec3::new(-2.5, 3.0, 0.0), Vec3::new(2.5, 3.0, -3.0), Vec3::new(0.0, 3.0, 4.0)];
        let refs = [Ref::new(), Ref::new(), Ref::new()];
        let mut slots = [None; 3];
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(2.0, 2.0, 1.0), Vec3::new(2.0, 4.0, 0.5))]);
        let (mut outlined, mut cut_seen) = (0, 0);
        for shot in 0..48 {
            for (k, at) in bodies.iter().enumerate() {
                let mut palette: Vec<Xform> = Vec::new();
                for (b, (parent, joint)) in bones.iter().enumerate() {
                    let turn = glam::Mat3::from_euler(glam::EulerRot::XYZ, random(1.6), random(1.6), random(1.6));
                    // (a jump lifts the trunk well out of the rest box)
                    let own = Xform { pos: *joint - turn * *joint, rot: turn };
                    palette.push(if b == 0 {
                        Xform { pos: Vec3::new(random(2.0), 3.0 + random(3.0), random(2.0)), rot: turn }
                    } else {
                        let p = palette[*parent];
                        Xform { pos: p.pos + p.rot * own.pos, rot: p.rot * own.rot }
                    });
                }
                let req = crate::skin_gpu::Request { key: "boned body", base: &base, palette: &palette, scale: Vec3::ONE, origin: Vec3::ZERO };
                let slot = r.skin_mesh(&rs.device, slots[k], &req);
                slots[k] = Some(slot);
                let turned = Xform { pos: *at, rot: glam::Mat3::from_rotation_y(random(3.0)) };
                r.set_item(refs[k], vec![PartDraw { custom_mesh: Some(slot), xf: turned, ..part(block, MeshKind::Block, *at, extent) }]);
            }
            let cam = Vec3::new(random(12.0), 5.0 + random(4.0), 9.0 + random(7.0));
            let aim = Vec3::new(random(9.0), 5.0 + random(6.0), 0.0);
            let dir = (aim - cam).normalize();
            let list: Vec<crate::highlight::HighlightDraw> = (0..3)
                .map(|k| crate::highlight::HighlightDraw {
                    items: vec![refs[k]],
                    fill: [1.0, 0.2 * k as f32, 0.0, 0.5],
                    outline: [1.0; 4],
                    on_top: (k + shot) % 2 == 0,
                    outline_px: 0.0,
                    include_invisible: false,
                })
                .collect();
            let level = if shot % 4 < 2 { 3 } else { 21 };
            let mut picture = |r: &mut Renderer, list: &[crate::highlight::HighlightDraw]| {
                draw_at(r, &rs, cam, dir, Some(crate::quality::Profile::at(level)));
                r.draw_highlights(&rs, list);
                r.read_frame(&rs).expect("read_frame").2
            };
            let differ = |a: &[u8], b: &[u8]| a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(a, b)| a != b).count();
            let plain = picture(&mut r, &[]);
            assert_eq!(differ(&plain, &picture(&mut r, &[])), 0, "shot {shot}: two pictures of one moment differ");
            let tight = picture(&mut r, &list);
            r.skin.resize_boxes(Some(50.0));
            let whole = picture(&mut r, &list);
            assert_eq!(differ(&tight, &whole), 0, "shot {shot} at level {level}: the box cuts the outline");
            outlined += usize::from(differ(&plain, &whole) > 500);
        }
        // (the comparison does see a cut: boxes far too small)
        for shot in 0..4 {
            let list = [crate::highlight::HighlightDraw { items: refs.to_vec(), fill: [1.0; 4], outline: [1.0; 4], on_top: true, outline_px: 0.0, include_invisible: false }];
            let cam = Vec3::new(shot as f32 * 4.0 - 6.0, 6.0, 22.0);
            let mut picture = |r: &mut Renderer| {
                draw_at(r, &rs, cam, (Vec3::Y * 5.0 - cam).normalize(), None);
                r.draw_highlights(&rs, &list);
                r.read_frame(&rs).expect("read_frame").2
            };
            r.skin.resize_boxes(Some(50.0));
            let whole = picture(&mut r);
            r.skin.resize_boxes(Some(0.1));
            cut_seen += usize::from(picture(&mut r) != whole);
        }
        assert!(outlined >= 24, "only {outlined} shots show a highlighted body");
        assert_eq!(cut_seen, 4);
    }

    /// A leap that carries a body three of its sizes away from its part: the
    /// body, its Highlight and its shadow stay, while the part stands still
    /// and while it moves, posed on the GPU and on the CPU (the website).
    #[test]
    fn a_body_far_from_its_part_stays_visible() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let extent = Vec3::new(6.0, 6.0, 8.0);
        let (base, bones) = boned_body(extent);
        let base = std::sync::Arc::new(base);
        let leap = Vec3::new(extent.length() * 3.0, 0.0, 0.0);
        let palette = |by: Vec3| vec![Xform { pos: by, rot: glam::Mat3::IDENTITY }; bones.len()];
        let (part_at, cam) = (Vec3::new(0.0, 12.0, 0.0), Vec3::new(leap.x, 12.0, 18.0));
        // (past the body, to the ground where only its shadow falls)
        let down = Vec3::new(0.0, -1.0, -1.0).normalize();
        for on_gpu in [true, false] {
            if on_gpu && !r.can_skin_gpu() {
                continue;
            }
            for moves in [false, true] {
                let what = format!("on the GPU: {on_gpu}, its part moves: {moves}");
                let mut slot = None;
                let mut pose = |r: &mut Renderer, by: Vec3| {
                    let at = if on_gpu {
                        r.skin_mesh(&rs.device, slot, &crate::skin_gpu::Request { key: "leaping body", base: &base, palette: &palette(by), scale: Vec3::ONE, origin: Vec3::ZERO })
                    } else {
                        r.pose_mesh(&rs.device, &rs.queue, slot, &base, &palette(by), Vec3::ONE, Vec3::ZERO, true)
                    };
                    slot = Some(at);
                    at
                };
                let body = Ref::new();
                let put = |r: &mut Renderer, mesh: u32, at: Vec3| r.set_item(body, vec![PartDraw { custom_mesh: Some(mesh), ..part(block, MeshKind::Block, at, extent) }]);
                let list = [crate::highlight::HighlightDraw { items: vec![body], fill: [1.0, 0.0, 0.0, 0.5], outline: [1.0; 4], on_top: true, outline_px: 0.0, include_invisible: false }];
                let picture = |r: &mut Renderer, dir: Vec3, list: &[crate::highlight::HighlightDraw]| {
                    draw(r, &rs, cam, dir);
                    r.draw_highlights(&rs, list);
                    r.read_frame(&rs).expect("read_frame").2
                };
                let mesh = pose(&mut r, Vec3::ZERO);
                put(&mut r, mesh, part_at);
                draw(&mut r, &rs, cam, -Vec3::Z);
                let t0 = std::time::Instant::now();
                while !moves && !r.statics_settled() {
                    assert!(t0.elapsed().as_secs() < 20, "cells never settled");
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    draw(&mut r, &rs, cam, -Vec3::Z);
                }
                assert_eq!(matches!(r.items[&body].state, ItemState::Static(_)), !moves, "{what}");
                let (away, away_down) = (r.stats.draw_calls, draw(&mut r, &rs, cam, down).shadow_casters);
                let empty = picture(&mut r, -Vec3::Z, &list);
                assert_eq!(pose(&mut r, leap), mesh);
                if moves {
                    put(&mut r, mesh, part_at + Vec3::Y * 0.5);
                }
                let there = draw(&mut r, &rs, cam, -Vec3::Z);
                assert!(there.draw_calls > away, "{what}: the body is gone ({} draws, {away} without it)", there.draw_calls);
                let outlined = picture(&mut r, -Vec3::Z, &list);
                let changed = outlined.chunks_exact(4).zip(empty.chunks_exact(4)).filter(|(a, b)| a != b).count();
                assert!(changed > 500, "{what}: its Highlight is gone ({changed} pixels)");
                let casters = draw(&mut r, &rs, cam, down).shadow_casters;
                assert!(casters > away_down, "{what}: its shadow is gone ({casters} casters, {away_down} without it)");
                r.remove_item(body);
                draw(&mut r, &rs, cam, -Vec3::Z);
            }
        }
    }

    /// A still body leaps in the very frame in which another that had left
    /// its part goes away: it leaves the still batches all the same.
    #[test]
    fn a_leap_is_seen_while_another_body_goes_away() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let extent = Vec3::new(6.0, 6.0, 8.0);
        let (base, bones) = boned_body(extent);
        let base = std::sync::Arc::new(base);
        let pose = |r: &mut Renderer, slot: Option<u32>, by: f32| {
            let palette = vec![Xform { pos: Vec3::X * by, rot: glam::Mat3::IDENTITY }; bones.len()];
            r.pose_mesh(&rs.device, &rs.queue, slot, &base, &palette, Vec3::ONE, Vec3::ZERO, true)
        };
        let bodies = [Ref::new(), Ref::new()];
        let slots = [0, 1].map(|k| {
            let slot = pose(&mut r, None, 0.0);
            r.set_item(bodies[k], vec![PartDraw { custom_mesh: Some(slot), ..part(block, MeshKind::Block, Vec3::new(0.0, 0.0, -20.0 - 20.0 * k as f32), extent) }]);
            slot
        });
        let settle = |r: &mut Renderer| {
            draw(r, &rs, Vec3::ZERO, -Vec3::Z);
            let t0 = std::time::Instant::now();
            while !r.statics_settled() {
                assert!(t0.elapsed().as_secs() < 20, "cells never settled");
                std::thread::sleep(std::time::Duration::from_millis(5));
                draw(r, &rs, Vec3::ZERO, -Vec3::Z);
            }
        };
        settle(&mut r);
        let still = |r: &Renderer, k: usize| matches!(r.items[&bodies[k]].state, ItemState::Static(_));
        assert!(still(&r, 0) && still(&r, 1));
        pose(&mut r, Some(slots[0]), 30.0);
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        assert!(!still(&r, 0) && still(&r, 1));
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        r.remove_item(bodies[0]);
        r.free_skin_slot(slots[0]);
        pose(&mut r, Some(slots[1]), 30.0);
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        assert!(!still(&r, 1), "the leaping body is still culled by its part");
    }

    #[test]
    fn planar_interleaved_views_match_the_original_ranges_pixel_for_pixel() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            assert_ne!(std::env::var("RUSTUDIO_TEST_GPU").as_deref(), Ok("1"), "no requested hardware adapter");
            return;
        };
        let eye = Vec3::Z * 4.0;
        let camera = |l| vf::Request {
            size: [64, 64],
            cam: Xform { pos: eye, rot: glam::Mat3::IDENTITY },
            fov_y: 1.0,
            planar: Some(vf::PlanarView { distance: 4.0, slopes: [l, l + 0.5, -0.25, 0.25] }),
            ambient: [0.0; 3], light: [0.0; 3], light_dir: -Vec3::Y, background: [0.0; 4],
        };
        let (a, b, item) = (Ref::new(), Ref::new(), Ref::new());
        let views = std::collections::HashMap::from([(a, camera(-0.5)), (b, camera(0.0))]);
        let cube = |i: usize| {
            let right = i % 2 == 0;
            let p = Vec3::new(if right { 3.0 } else { -3.0 }, (i / 2) as f32 * 1.6 - 1.6, 8.0);
            PartDraw {
                color: if right { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] },
                cast_shadow: false, mat_layer: -1, surface_finish: 0,
                ..part(block, MeshKind::Block, p, Vec3::ONE)
            }
        };
        // All six cubes are behind the main eye. Interleaving their records
        // forces each aperture to join three ranges in the same submission.
        let render = |r: &mut Renderer, order: [usize; 6]| {
            r.set_item(item, order.into_iter().map(cube).collect());
            draw_lit(r, &rs, eye, -Vec3::Z);
            r.render_viewport_frames(&rs, &views);
            assert_eq!(r.vf.drawn, 2);
            let images = [a, b].map(|id| {
                let png = r.readback_vf_png(&rs, id).unwrap();
                let image = image::load_from_memory(&png).unwrap().to_rgba8();
                for y in [15, 32, 49] { assert!(image.get_pixel(32, y)[3] > 0); }
                image
            });
            assert_ne!(images[0], images[1]);
            let bytes = r.vf.target_memory().1;
            r.render_viewport_frames(&rs, &Default::default());
            (images, bytes)
        };
        let (reference, direct) = render(&mut r, [0, 2, 4, 1, 3, 5]);
        let (packed, batched) = render(&mut r, [0, 1, 2, 3, 4, 5]);
        assert!(batched > direct, "fragmented instances did not exercise the shared stream");
        assert_eq!(packed, reference);
    }

    #[test]
    fn planar_views_share_the_world_and_clip_each_aperture_on_the_first_frame() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            assert_ne!(std::env::var("RUSTUDIO_TEST_GPU").as_deref(), Ok("1"), "no requested hardware adapter");
            return;
        };
        let eye = Vec3::Z * 4.0;
        let camera = |l, r| vf::Request {
            size: [64, 64],
            cam: Xform { pos: eye, rot: glam::Mat3::IDENTITY },
            fov_y: 1.0,
            planar: Some(vf::PlanarView { distance: 4.0, slopes: [l, r, -0.25, 0.25] }),
            ambient: [0.0; 3], light: [0.0; 3], light_dir: -Vec3::Y, background: [0.0; 4],
        };
        let (a, b, actor) = (Ref::new(), Ref::new(), Ref::new());
        let views = std::collections::HashMap::from([(a, camera(-0.5, 0.0)), (b, camera(0.0, 0.5))]);
        let solid = PartDraw { cast_shadow: false, mat_layer: -1, surface_finish: 0, ..block };
        let cube = |pos| part(solid, MeshKind::Block, pos, Vec3::splat(2.0));
        // The main view looks toward -Z, away from both subjects. A wall
        // between the reflected eye and the face must be hardware-clipped.
        r.set_item(Ref::new(), vec![part(solid, MeshKind::Block, -Vec3::Z * 2.0, Vec3::new(40.0, 40.0, 1.0))]);
        r.set_item(Ref::new(), vec![PartDraw { surface_finish: NO_PLANAR,
            ..part(solid, MeshKind::Block, Vec3::Z * 2.0, Vec3::new(40.0, 40.0, 1.0)) }]);
        let copy = Ref::new();
        r.set_layer(copy, Some(Ref::new()));
        r.set_item(copy, vec![part(solid, MeshKind::Block, Vec3::Z * 3.0, Vec3::splat(3.0))]);
        r.set_item(actor, vec![cube(Vec3::new(3.0, 0.0, 8.0))]);
        draw_lit(&mut r, &rs, eye, -Vec3::Z);
        let read = |r: &Renderer, id| {
            let png = r.readback_vf_png(&rs, id).expect("first-frame texture");
            image::load_from_memory(&png).unwrap().to_rgba8()
        };
        let visible = |r: &Renderer, id| {
            let image = read(r, id);
            assert_eq!(image.dimensions(), (64, 64));
            assert_eq!(image.get_pixel(4, 4)[3], 0, "background, GUI copy or excluded wall leaked");
            image.get_pixel(32, 32)[3] != 0
        };
        r.render_viewport_frames(&rs, &views);
        assert_eq!(r.vf.drawn, 2);
        assert!(visible(&r, a) && !visible(&r, b), "off-camera subject in the wrong aperture");
        assert!(!r.vf.layer_of.contains_key(&actor));
        r.render_viewport_frames(&rs, &views);
        assert_eq!(r.vf.drawn, 0, "unchanged views must stay cached");

        let full_image = read(&r, a);
        let full_id = r.vf_texture(a).unwrap();
        // Shrink one aperture in both axes, then retire its companion.
        // A larger shared depth/colour target must yield the same pixels
        // as a fresh exact-size allocation, including the clipped edges.
        let small = vf::Request { size: [32, 16], ..views[&a] };
        let pair = std::collections::HashMap::from([(a, small), (b, views[&b])]);
        r.render_viewport_frames(&rs, &pair);
        let shared = read(&r, a);
        assert_eq!(shared.dimensions(), (32, 16));
        assert_ne!(shared.get_pixel(16, 8)[3], 0);
        assert!(!visible(&r, b));
        // Walk back and forth through the same resolution threshold.
        // Reassign the small image to the other eye between steps. Sharing
        // its allocation must never expose the old owner's pixels.
        let small_id = r.vf_texture(a).unwrap();
        let replacement = Ref::new();
        let opposite = std::collections::HashMap::from([
            (replacement, vf::Request { size: small.size, ..views[&b] }),
            (b, views[&b]),
        ]);
        for _ in 0..4 {
            r.render_viewport_frames(&rs, &views);
            if !crate::gpu_health::oom_seen() {
                assert_eq!(r.vf_texture(a).unwrap(), full_id);
            }
            assert_eq!(read(&r, a), full_image);
            r.render_viewport_frames(&rs, &opposite);
            assert!(r.vf_texture(a).is_none());
            if !crate::gpu_health::oom_seen() {
                assert_eq!(r.vf_texture(replacement).unwrap(), small_id);
            }
            assert_ne!(read(&r, replacement), shared);
            r.render_viewport_frames(&rs, &pair);
            assert!(r.vf_texture(replacement).is_none());
            assert_eq!(read(&r, a), shared);
        }
        let single = std::collections::HashMap::from([(a, small)]);
        r.render_viewport_frames(&rs, &single);
        assert_eq!(r.vf.drawn, 0);
        let retained = r.vf.target_memory().1;
        r.render_viewport_frames(&rs, &Default::default());
        assert!(r.vf_texture(a).is_none() && r.vf_texture(b).is_none());
        let (targets, waiting) = r.vf.target_memory();
        assert_eq!(targets, 0);
        assert!(waiting < retained, "a retired view kept more than the workspace");
        if cfg!(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))) && !crate::gpu_health::oom_seen() {
            assert!(waiting > 0, "the depth and colour workspace should survive a camera gap");
        }
        r.render_viewport_frames(&rs, &single);
        assert_eq!(read(&r, a), shared, "the returning view must be drawn without a stale image");
        r.render_viewport_frames(&rs, &Default::default());
        let expiry = roblox_editor_core::time::Instant::now()
            + std::time::Duration::from_millis(roblox_editor_core::mech::PLANAR_IDLE_MS);
        r.vf.expire_idle(expiry);
        assert_eq!(r.vf.target_memory(), (0, 0));
        r.render_viewport_frames(&rs, &single);
        assert!(r.vf.target_memory().1 < retained, "expired scratch was retained");
        assert_eq!(read(&r, a), shared, "shared viewport changed the image");

        // Exercise the coalesced submit order on the test adapter, including
        // a second request that replaces a still-pending target.
        let doc = roblox_editor_core::doc::Document::new_place();
        let frame = reflection_frame(&doc, &[]);
        r.render(&rs, [320, 180], &frame);
        r.render_viewport_frames(&rs, &views);
        assert!(r.vf.pending_post);
        r.render_viewport_frames(&rs, &single);
        assert!(r.vf.pending_post);
        r.finish_frame(&rs);
        assert!(!r.vf.pending_post);
        let batched = read(&r, a);
        assert_ne!(batched.get_pixel(16, 8)[3], 0);
        r.render_viewport_frames(&rs, &views);
        assert!(!r.vf.pending_post, "standalone views must submit immediately");
        r.render_viewport_frames(&rs, &single);
        assert_eq!(read(&r, a), batched, "coalescing changed the reflected image");

        let old = cube(Vec3::new(3.0, 0.0, 8.0)).xf;
        assert!(r.move_item(actor, old, Xform { pos: Vec3::new(-3.0, 0.0, 8.0), ..old }));
        draw_lit(&mut r, &rs, eye, -Vec3::Z);
        r.render_viewport_frames(&rs, &views);
        assert!(!visible(&r, a) && visible(&r, b), "moving subject left a stale frame");
        let retired = r.vf_texture(a).unwrap();
        let side = Ref::new();
        let mut sideways = camera(-0.25, 0.25);
        sideways.cam = Xform { pos: Vec3::X * 4.0, rot: glam::Mat3::from_rotation_y(std::f32::consts::FRAC_PI_2) };
        r.set_item(Ref::new(), vec![cube(Vec3::X * 8.0)]);
        draw_lit(&mut r, &rs, eye, -Vec3::Z);
        r.render_viewport_frames(&rs, &std::collections::HashMap::from([(side, sideways), (b, views[&b])]));
        assert_eq!(r.vf_texture(side), Some(retired), "replacement should reuse the retired allocation");
        assert_ne!(read(&r, side).get_pixel(32, 32)[3], 0, "perpendicular view retained the old image");
        // Many simultaneous views retain every camera, sharing scratch
        // attachments and reducing the total pixel count to fit the view.
        let many: std::collections::HashMap<_, _> = (0..64).map(|i| {
            let offset = i as f32 / 512.0;
            (Ref::new(), camera(offset, offset + 0.5))
        }).collect();
        r.render_viewport_frames(&rs, &many);
        assert_eq!(r.vf.drawn as usize, many.len());
        let pixels: u64 = many.keys().map(|&id| {
            let [w, h] = r.vf_texture(id).unwrap().1;
            u64::from(w) * u64::from(h)
        }).sum();
        assert!(pixels <= 320 * 180);
        assert!(r.vf_texture(a).is_none() && r.vf_texture(b).is_none());
        r.render_viewport_frames(&rs, &Default::default());
        assert_eq!(r.vf.target_memory().0, 0);
        r.vf.clear_all(&rs);
        assert_eq!(r.vf.target_memory(), (0, 0));
    }

    /// Replacing the glass while walking must not allocate a view per pane.
    /// Keep both a live companion and a hidden view with its own scene.
    #[test]
    fn replacing_a_pane_reuses_only_an_empty_retired_view_of_the_same_size() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        let request = vf::Request {
            planar: None,
            size: [64, 64],
            cam: Xform { pos: Vec3::new(0.0, 0.0, 10.0), rot: glam::Mat3::IDENTITY },
            fov_y: 1.0,
            ambient: [0.5; 3],
            light: [1.0; 3],
            light_dir: -Vec3::Y,
            background: [1.0, 0.0, 0.0, 1.0],
        };
        let (mut pane, other, hidden, small) = (Ref::new(), Ref::new(), Ref::new(), Ref::new());
        let attach = |r: &mut Renderer, view, pos| {
            let id = Ref::new();
            r.set_layer(id, Some(view));
            r.set_item(id, vec![part(block, MeshKind::Block, pos, Vec3::splat(4.0))]);
            id
        };
        attach(&mut r, hidden, Vec3::ZERO);
        let mut owner = attach(&mut r, pane, Vec3::ZERO);
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        let views = std::collections::HashMap::from([
            (pane, request), (other, request), (hidden, request),
            (small, vf::Request { size: [32, 32], ..request }),
        ]);
        r.render_viewport_frames(&rs, &views);
        let reserved = [other, hidden, small].map(|view| r.vf_texture(view).unwrap());
        let target = r.vf_texture(pane).unwrap();
        for _ in 0..16 {
            r.remove_layered_item(owner);
            let previous = pane;
            pane = Ref::new();
            owner = attach(&mut r, pane, Vec3::X * 100.0);
            let pair = std::collections::HashMap::from([(other, request), (pane, request)]);
            r.render_viewport_frames(&rs, &pair);
            assert_eq!(r.vf_texture(pane), Some(target), "allocated a new pane");
            assert_eq!(r.vf_texture(previous), None);
            assert_eq!(r.vf.drawn, 1, "equal generations across owners must still redraw");
            assert_eq!(r.vf.target_memory().0, 4);
            assert_eq!([other, hidden, small].map(|view| r.vf_texture(view).unwrap()), reserved);
        }
        let png = r.readback_vf_png(&rs, pane).unwrap();
        let snapshot = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(snapshot.get_pixel(32, 32).0, [255, 0, 0, 255], "previous owner's geometry leaked into this view");
    }

    /// A world-only mesh edit must not redraw a reflection. An asset shared
    /// between two views must refresh both, including the one off screen.
    #[test]
    fn live_patches_refresh_only_views_using_the_asset() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        let edit = |r: &mut Renderer, slot, y| {
            let corners = [
                Vec3::new(-0.4, -0.4, 0.0),
                Vec3::new(0.4, -0.4, 0.0),
                Vec3::new(0.0, y, 0.1),
            ];
            r.set_mesh(&rs.device, &rs.queue, slot, &corners, &[Vec3::Z; 3], &[], &[])
        };
        let shared = edit(&mut r, None, 0.4);
        let street = edit(&mut r, None, 0.4);
        let picture = r.add_texture(&rs.device, &rs.queue, 1, 1, &[255; 4]);
        let frames = [Ref::new(), Ref::new(), Ref::new()];
        let request = vf::Request {
            planar: None,
            size: [64, 64],
            cam: Xform { pos: Vec3::new(0.0, 0.0, 10.0), rot: glam::Mat3::IDENTITY },
            fov_y: 1.0,
            ambient: [0.5; 3],
            light: [1.0; 3],
            light_dir: -Vec3::Y,
            background: [0.0, 0.0, 0.0, 1.0],
        };
        let all = std::collections::HashMap::from(frames.map(|layer| (layer, request)));
        for (layer, custom_mesh) in frames.into_iter().zip([Some(shared), Some(shared), None]) {
            let part_id = Ref::new();
            r.set_layer(part_id, Some(layer));
            r.set_item(part_id, vec![PartDraw {
                custom_mesh,
                texture: Some(picture),
                tex_mode: if custom_mesh.is_some() { TexMode::None } else { TexMode::Opaque },
                ..part(block, MeshKind::Block, Vec3::ZERO, Vec3::splat(4.0))
            }]);
        }
        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 3);
        assert_eq!(edit(&mut r, Some(street), -0.2), street);
        r.touch_patched_layers(&Default::default());
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 0, "a street mesh redrew unrelated pictures");
        assert_eq!(edit(&mut r, Some(shared), -0.2), shared);
        r.touch_patched_layers(&Default::default());
        r.render_viewport_frames(&rs, &std::collections::HashMap::from([(frames[0], request)]));
        assert_eq!(r.vf.drawn, 1);
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 1, "the other user retained a stale frame");
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 0);

        draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        r.touch_patched_layers(&[picture as usize + 1].into_iter().collect());
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 0, "an unused texture invalidated the views");
        r.touch_patched_layers(&[picture as usize].into_iter().collect());
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 1, "only one view samples the edited picture");

        // A whole level fits next frame. Avoid the implicit WebGL clear of
        // a partial write, and refresh the same view when it becomes sharp.
        let mut image = roblox_editor_core::assets::Composite::new(roblox_editor_core::texture::Rgba {
            width: 4,
            height: 4,
            pixels: vec![192; 4 * 4 * 4],
        });
        image.image.pixels = image.mips.take().unwrap();
        let (slot, written, done) = r.add_screen_surface(&rs.device, &rs.queue, &image, Some(picture), 40);
        assert_eq!((slot, written, done), (picture, 24, false));
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 1, "replacing the coarse image left an old view");
        image.transferred += written;
        let (_, written, done) = r.add_screen_surface(&rs.device, &rs.queue, &image, Some(picture), 1);
        assert_eq!((written, done), (16, false), "resumed upload must advance by a scanline");
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 0, "an unfinished level is still hidden");
        image.transferred += written;
        let (_, written, done) = r.add_screen_surface(&rs.device, &rs.queue, &image, Some(picture), 64);
        assert_eq!((written, done), (48, true));
        r.render_viewport_frames(&rs, &all);
        assert_eq!(r.vf.drawn, 1, "a sharper shared picture left a stale view");
    }

    fn settle_shadow_scene(r: &mut Renderer, rs: &egui_wgpu::RenderState, cam: Vec3, dir: Vec3) {
        draw(r, rs, cam, dir);
        let start = std::time::Instant::now();
        while !r.statics_settled() {
            assert!(start.elapsed().as_secs() < 20, "cells never settled");
            std::thread::sleep(std::time::Duration::from_millis(5));
            draw(r, rs, cam, dir);
        }
        // Visit every cascade after the final cell upload.
        r.sun.forget();
        draw(r, rs, cam, dir);
    }

    /// Uploads to a non-caster can be frequent (a live reflection mesh).
    /// A real edit to an anchored caster must still move the shadow.
    #[test]
    fn only_edits_to_shadow_casters_change_cached_sun_depth() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        if !r.sun_cache.enabled {
            return;
        }
        let cam = Vec3::new(0.0, 12.0, 30.0);
        let dir = (-cam).normalize();
        let upload = |r: &mut Renderer, slot, x: f32| {
            let corners = [
                Vec3::new(x - 0.2, 0.0, -0.4),
                Vec3::new(x, 0.0, 0.4),
                Vec3::new(x + 0.2, 0.0, -0.4),
            ];
            r.set_mesh(&rs.device, &rs.queue, slot, &corners, &[Vec3::Y; 3], &[], &[])
        };
        let caster = upload(&mut r, None, -0.2);
        let mirror = upload(&mut r, None, -0.2);
        let reflected = Ref::new();
        for (id, slot, cast_shadow, x) in [(Ref::new(), caster, true, 0.0), (reflected, mirror, false, 12.0)] {
            let shape = part(block, MeshKind::Block, Vec3::new(x, 4.0, 0.0), Vec3::splat(10.0));
            r.set_item(id, vec![PartDraw { custom_mesh: Some(slot), cast_shadow, ..shape }]);
        }
        settle_shadow_scene(&mut r, &rs, cam, dir);
        let before = sun_atlas(&r, &rs);
        let drawings = r.sun_cache.drawings;
        assert!(drawings > 0);
        assert_eq!(upload(&mut r, Some(mirror), 0.2), mirror);
        r.sun.forget();
        draw(&mut r, &rs, cam, dir);
        assert_eq!(r.sun_cache.drawings, drawings, "non-caster evicted a static depth map");
        assert!(sun_atlas(&r, &rs) == before, "non-caster changed shadows");
        r.remove_item(reflected);
        r.sun.forget();
        draw(&mut r, &rs, cam, dir);
        assert_eq!(r.sun_cache.drawings, drawings, "retiring a reflection evicted static shadows");
        assert!(sun_atlas(&r, &rs) == before, "retiring a reflection changed shadows");

        // Stream in a new reflection next to a caster that has settled.
        // Rebuilding its cell must leave the caster and its shadow untouched.
        let copy = part(block, MeshKind::Block, Vec3::new(1.0, 4.0, 0.0), Vec3::splat(5.0));
        r.set_item(reflected, vec![PartDraw { custom_mesh: Some(mirror), cast_shadow: false, ..copy }]);
        settle_shadow_scene(&mut r, &rs, cam, dir);
        assert_eq!(r.sun_cache.drawings, drawings, "new reflection evicted its neighbour's shadows");
        assert!(sun_atlas(&r, &rs) == before, "new reflection changed shadows");
        assert_eq!(upload(&mut r, Some(caster), 0.2), caster);
        draw(&mut r, &rs, cam, dir);
        let moved = sun_atlas(&r, &rs);
        assert!(moved != before, "edited caster left stale depth");
        r.sun_cache.clear();
        r.sun.forget();
        draw(&mut r, &rs, cam, dir);
        assert!(sun_atlas(&r, &rs) == moved, "cached and fresh atlas differ");
    }

    /// Walking a fraction of a stud leaves static shadow texels untouched.
    /// Editing an object at the far edge of the original tile must refresh them.
    #[test]
    fn small_camera_steps_reuse_near_depth_until_a_caster_moves() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        if !r.sun_cache.enabled_for(0) {
            return;
        }
        let view = |r: &mut Renderer, x: f32| {
            draw(r, &rs, Vec3::X * x, -Vec3::Z);
        };
        let edge = Ref::new();
        let box_at = |x: f32| part(block, MeshKind::Block, Vec3::new(x, 4.0, -20.0), Vec3::splat(2.0));
        r.set_item(edge, vec![box_at(20.0)]);
        settle_shadow_scene(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        view(&mut r, 0.1);
        view(&mut r, 0.2);
        let stamp = |r: &Renderer| {
            let entry = &r.sun_cache.slots[0].as_ref().expect("near map").entries[0];
            (entry.drawing, entry.last_used)
        };
        let before = sun_atlas(&r, &rs);
        let (drawn, used) = stamp(&r);
        view(&mut r, 0.4);
        let (same, touched) = stamp(&r);
        assert!(touched > used, "near map not checked");
        assert_eq!(drawn, same, "a short camera move redrew the near map");
        assert!(before == sun_atlas(&r, &rs), "a stationary shadow slid across the street");
        r.set_item(edge, vec![box_at(16.0)]);
        view(&mut r, 0.5);
        assert!(before != sun_atlas(&r, &rs), "the old shadow remained after the caster moved");

        let (previous, _) = stamp(&r);
        view(&mut r, 12.0);
        let (arrived, _) = stamp(&r);
        assert!(arrived > previous, "the first frame beyond the margin didn't cache its new tile");
        view(&mut r, 12.05);
        assert_eq!(stamp(&r).0, arrived, "the second frame rebuilt the same static tile");
    }

    /// Sub-pixel movement of a hanging lamp must reach the scene without
    /// rebuilding the entire street's depth map on each frame.
    #[test]
    fn small_caster_movements_leave_neighbouring_depth_cached() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else { return };
        if !r.sun_cache.enabled {
            return;
        }
        let (lamp, sign, copy) = (Ref::new(), Ref::new(), Ref::new());
        let cam = Vec3::new(0.0, 5.0, 30.0);
        let at = |x: f32| part(block, MeshKind::Block, Vec3::new(x, 4.0, 0.0), Vec3::splat(2.0));
        r.set_item(Ref::new(), vec![at(8.0)]);
        r.set_item(lamp, vec![at(2.0)]);
        r.set_item(sign, vec![at(4.0)]);
        r.set_item(copy, vec![PartDraw { cast_shadow: false, ..at(6.0) }]);
        settle_shadow_scene(&mut r, &rs, cam, -Vec3::Z);

        let step = 0.00004;
        assert!(r.move_item(lamp, at(2.0).xf, at(2.0 + step).xf));
        r.set_item(sign, vec![at(4.0 + step)]);
        r.set_item(copy, vec![PartDraw { cast_shadow: false, ..at(6.0 + step) }]);
        draw(&mut r, &rs, cam, -Vec3::Z);
        for id in [lamp, sign] {
            assert_eq!(r.items[&id].state, ItemState::Dynamic);
        }
        assert!(matches!(r.items[&copy].state, ItemState::Static(_)));
        let drawings = r.sun_cache.drawings;
        assert!(r.move_item(lamp, at(2.0 + step).xf, at(2.0 + 2.0 * step).xf));
        r.set_item(sign, vec![at(4.0 + 2.0 * step)]);
        draw(&mut r, &rs, cam, -Vec3::Z);
        assert_eq!(r.sun_cache.drawings, drawings);
        assert_eq!(r.items[&sign].draws[0].xf, at(4.0 + 2.0 * step).xf);
        let cached = sun_atlas(&r, &rs);
        r.sun_cache.clear();
        r.sun.forget();
        draw(&mut r, &rs, cam, -Vec3::Z);
        assert!(cached == sun_atlas(&r, &rs), "moving caster differed from a full redraw");
    }

    /// A shot's statistics count the still parts drawn into the sun's
    /// cascades as shadow casters, on the frame that redraws the cascades
    /// and on the next, which reuses them.
    #[test]
    fn shot_stats_count_still_shadow_casters() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let cam = Vec3::new(0.0, 5.0, 30.0);
        let dir = (Vec3::ZERO - cam).normalize();
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(0.0, -0.5, 0.0), Vec3::new(200.0, 1.0, 200.0))]);
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(0.0, 6.0, 0.0), Vec3::new(10.0, 2.0, 10.0))]);
        for frame in 0..2 {
            draw(&mut r, &rs, cam, dir);
            let shot = r.shot_stats(Some(21));
            assert!(shot.shadow_casters >= 1, "frame {frame}: {shot:?} {:?}", r.stats);
            assert!(shot.draw_calls >= 1 && shot.triangles >= 12, "frame {frame}: {shot:?}");
        }

        // A frame with shadows off forgets the displayed cascades but keeps
        // the static depth cache. Restoring the view must restore its count.
        settle_shadow_scene(&mut r, &rs, cam, dir);
        let before = r.shot_stats(None).shadow_casters;
        assert!(before > 0);
        let doc = roblox_editor_core::doc::Document::new_place();
        let unshadowed = reflection_frame(&doc, &[]);
        r.render(&rs, [320, 180], &unshadowed);
        r.finish_frame(&rs);
        crate::render_thread::wait();
        assert_eq!(r.shot_stats(None).shadow_casters, 0);
        draw(&mut r, &rs, cam, dir);
        assert_eq!(r.shot_stats(None).shadow_casters, before);
    }

    /// A part shows the piece of its material that its identity names, and
    /// keeps it when it moves.
    #[test]
    fn a_part_keeps_its_ground_when_it_moves() {
        let _guard = gpu_check::lock();
        let Some((mut r, _, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let mut shown = |id: Ref, x: f32, ground: u64| {
            let at = part(block, MeshKind::Block, Vec3::new(x, 0.0, 0.0), Vec3::new(4.0, 5.0, 7.0));
            r.set_item(id, vec![PartDraw { mat_layer: 0, material_id: 512, ground, ..at }]);
            r.items[&id].draws[0].uvt
        };
        let first = Ref::new();
        let ground = shown(first, 10.0, 7);
        assert_eq!(shown(Ref::new(), 40.0, 7), ground);
        assert_ne!(shown(Ref::new(), 10.0, 8 << 3), ground, "every part shows the same piece");
        assert_eq!(shown(first, 40.0, 8 << 3), ground, "the ground slides over a part that moves");
    }

    /// Layers of see-through Neon look exactly as the general shader draws
    /// them, at every level and in fog.
    #[test]
    fn see_through_neon_has_the_general_shaders_picture() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let (cam, dir) = (Vec3::new(0.0, 0.0, 20.0), -Vec3::Z);
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(0.0, -6.0, -10.0), Vec3::new(30.0, 8.0, 4.0))]);
        let sheets: Vec<Ref> = (0..4).map(|_| Ref::new()).collect();
        let mut picture = |short: bool, detail: f32, fog: f32| {
            for (i, &id) in sheets.iter().enumerate() {
                let at = i as f32;
                let mesh = [MeshKind::Block, MeshKind::Ball][i % 2];
                let draw = PartDraw {
                    material: 1.0, alpha: 0.2 + 0.2 * at, color: [0.1 + 0.25 * at, 0.8 - 0.2 * at, 0.4],
                    ..part(block, mesh, Vec3::new(3.0 * at - 4.0, at - 1.0, 2.0 * at - 6.0), Vec3::splat(9.0))
                };
                r.set_item(id, vec![draw]);
            }
            SHORT_NEON.with(|s| s.set((short, 0)));
            draw_as(&mut r, &rs, cam, dir, None, |globals| {
                globals.sun_dir = [0.0, 0.6, 0.8, 1.5];
                globals.ambient = [0.2, 0.2, 0.2, 1.0];
                globals.params = [0.0, 1.0, 0.0, 0.0];
                globals.perf = [detail, 0.0, 0.0, 0.0];
                globals.fog = [5.0, 60.0, fog, 0.0];
            });
            assert_eq!(SHORT_NEON.get().1 > 0, short, "drawn by the short shader");
            r.read_frame(&rs).expect("picture").2
        };
        for detail in [0.0, 1.0, 2.0] {
            for fog in [0.0, 1.0] {
                let short = picture(true, detail, fog);
                assert!(short.iter().any(|v| *v != short[0]), "empty picture");
                assert!(short == picture(false, detail, fog), "detail {detail}, fog {fog}");
            }
        }
    }

    /// Parts with CastShadow off are not sent to the sun's shadow maps, neither
    /// new nor once they are in the still batches.
    #[test]
    fn parts_that_cast_nothing_are_not_drawn_into_shadow_maps() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        let cam = Vec3::new(0.0, 5.0, 30.0);
        let dir = (Vec3::ZERO - cam).normalize();
        let at = |x: f32, cast_shadow: bool| vec![PartDraw { cast_shadow, ..part(block, MeshKind::Block, Vec3::new(x, 2.0, 0.0), Vec3::splat(4.0)) }];
        let mut casters = |r: &mut Renderer| {
            let new = draw(r, &rs, cam, dir).shadow_casters;
            let t0 = std::time::Instant::now();
            while !r.statics_settled() {
                assert!(t0.elapsed().as_secs() < 20, "cells never settled");
                std::thread::sleep(std::time::Duration::from_millis(5));
                draw(r, &rs, cam, dir);
            }
            draw(r, &rs, cam, dir);
            (new > 0, r.shot_stats(Some(21)).shadow_casters > 0)
        };
        r.set_item(Ref::new(), at(0.0, false));
        assert_eq!(casters(&mut r), (false, false));
        r.set_item(Ref::new(), at(8.0, true));
        assert_eq!(casters(&mut r), (true, true));
    }

    /// Culling is decided on the frame's own camera: a part behind a wall,
    /// or out of view, is drawn in the very frame the camera moves to see it.
    #[test]
    fn part_revealed_by_camera_motion_is_drawn_that_frame() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            eprintln!("no GPU adapter here: skipped");
            return;
        };
        r.set_item(Ref::new(), vec![part(block, MeshKind::Block, Vec3::new(0.0, 0.0, -25.0), Vec3::new(100.0, 100.0, 4.0))]);
        r.set_item(Ref::new(), vec![part(block, MeshKind::Ball, Vec3::new(40.0, 0.0, -50.0), Vec3::splat(4.0))]);
        // Behind the wall: the ball's batch is occluded (once both parts are
        // in their cells' batches; the worker sorts them a frame or two on).
        let mut hidden = draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        let t0 = std::time::Instant::now();
        while !r.statics_settled() {
            assert!(t0.elapsed().as_secs() < 20, "cells never settled");
            std::thread::sleep(std::time::Duration::from_millis(5));
            hidden = draw(&mut r, &rs, Vec3::ZERO, -Vec3::Z);
        }
        assert_eq!(hidden.drawn_instances, 1, "{hidden:?}");
        assert!(hidden.culled_batches >= 1, "{hidden:?}");
        // Stepped past the wall's edge: wall and ball, this frame.
        let seen = draw(&mut r, &rs, Vec3::new(70.0, 0.0, 0.0), -Vec3::Z);
        assert_eq!(seen.drawn_instances, 2, "{seen:?}");
        // Turned away, then back: out of view, then drawn again at once.
        let away = draw(&mut r, &rs, Vec3::new(70.0, 0.0, 0.0), Vec3::Z);
        assert_eq!(away.drawn_instances, 0, "{away:?}");
        let back = draw(&mut r, &rs, Vec3::new(70.0, 0.0, 0.0), -Vec3::Z);
        assert_eq!(back.drawn_instances, 2, "{back:?}");
    }

    #[test]
    fn local_light_shadow_blur_renders_cleanly_on_gpu() {
        let _guard = gpu_check::lock();
        let Some((mut r, rs, block)) = setup() else {
            return;
        };
        if r.lshadow.disabled {
            return;
        }
        // Floor + diagonal caster bar + shadowed PointLight above.
        r.set_item(Ref::new(), vec![part(block.clone(), MeshKind::Block, Vec3::new(0.0, 0.0, 0.0), Vec3::new(30.0, 1.0, 30.0))]);
        let mut bar = part(block.clone(), MeshKind::Block, Vec3::new(0.0, 4.0, 0.0), Vec3::new(0.4, 0.4, 12.0));
        bar.xf.rot = glam::Mat3::from_rotation_y(0.6);
        r.set_item(Ref::new(), vec![bar]);

        let cam = Vec3::new(0.0, 12.0, 14.0);
        let dir = (Vec3::new(0.0, 0.5, 0.0) - cam).normalize();
        let view = Mat4::look_to_rh(cam, dir, Vec3::Y);
        let view_rel = Mat4::look_to_rh(Vec3::ZERO, dir, Vec3::Y);
        let proj = Mat4::perspective_rh(1.0, 16.0 / 9.0, 0.1, 1000.0);
        let mut globals: Globals = bytemuck::Zeroable::zeroed();
        globals.view_proj = (proj * view_rel).to_cols_array_2d();
        globals.cam_pos = [cam.x, cam.y, cam.z, 0.0];
        globals.bloom[2] = 1.0; // GlobalShadows on
        // Keep the point light as the only source. A zero FogEnd covers the
        // whole floor in black, and the shader normalizes the sun direction.
        globals.fog = [1e5, 2e5, 0.0, 0.0];
        globals.sun_dir = [0.0, 1.0, 0.0, 0.0];
        globals.params = [1.0, 1.0, 0.0, 0.0];
        globals.perf = [2.0, 0.0, 0.0, 0.0];
        let light = LightRaw {
            pos_range: [2.0, 8.0, 2.0, 24.0],
            color: [4.0, 4.0, 4.0, 0.0], // PointLight
            dir: [0.0, -1.0, 0.0, 0.0],
            surface_u: [1.0, 0.0, 0.0, 0.0],
            surface_v: [0.0, 0.0, 1.0, 0.0],
            extra: [0.0, 0.0, 1.0, 0.0], // shadows=true, slot=0
        };
        let cascades = crate::sun_shadow::cascades(cam, dir, [0.5 * 16.0 / 9.0, 0.5], Vec3::Y, 0.2);
        let frame = Frame {
            globals,
            postfx: Default::default(),
            quality: None,
            cull_view_proj: proj * view,
            fov_y: 1.0,
            lights: &[light],
            shadows: true,
            reflection_camera: None,
            immediate_shadows: true,
            sun_cascades: cascades,
            lines: &[],
            sky: false,
            water: Default::default(),
            clouds: None,
            probe: None,
            wireframe: false,
        };
        let scope = rs.device.push_error_scope(wgpu::ErrorFilter::Validation);
        r.render(&rs, [320, 180], &frame);
        r.finish_frame(&rs);
        crate::render_thread::wait();
        let err = pollster::block_on(scope.pop());
        assert!(err.is_none(), "wgpu validation error in local light shadow blur pass: {err:?}");
        assert!(r.lshadow.planner.is_drawn(0), "slot 0 should be drawn");
        assert!(r.lshadow.work.is_some(), "compact local shadow work resources should be active");
        // Verify the rendered frame actually casts a dark shadow on the lit floor
        // (checks end-to-end R16Float linear depth -> EVSM H+V blur -> sampling).
        let (_, _, px) = r.read_frame(&rs).expect("read_frame");
        let mut min_luma = 255u8;
        let mut max_luma = 0u8;
        for c in px.chunks_exact(4) {
            let l = ((c[0] as u16 + c[1] as u16 + c[2] as u16) / 3) as u8;
            min_luma = min_luma.min(l);
            max_luma = max_luma.max(l);
        }
        assert!(max_luma > min_luma.saturating_add(20), "expected lit & shadowed floor contrast, got min={min_luma} max={max_luma}");
    }
}

#[cfg(test)]
mod caster_tests {
    use super::*;

    #[test]
    fn light_edits_update_only_changed_words_and_rebuild_cells_for_motion() {
        let mut previous = vec![LightRaw::default(); 2];
        let mut lamps = previous.clone();
        let mut writes = Vec::new();
        let mut apply = |lights: &[LightRaw]| {
            let mut bytes = bytemuck::cast_slice::<_, u8>(&previous).to_vec();
            bytes.resize(std::mem::size_of_val(lights), 0);
            let moved = sync_lights(&mut previous, lights, |offset, changed| {
                let start = offset as usize;
                bytes[start..start + changed.len()].copy_from_slice(changed);
                writes.push(changed.len());
            });
            assert_eq!(bytes, bytemuck::cast_slice::<_, u8>(lights));
            moved
        };
        lamps[1].color[0] = 0.5;
        assert!(!apply(&lamps));
        assert!(!apply(&lamps));
        lamps[0].pos_range[0] = 1.0;
        assert!(apply(&lamps));
        assert!(apply(&lamps[..1]));
        assert!(apply(&lamps));
        assert_eq!(writes, [size_of::<f32>(), size_of::<f32>(), size_of::<LightRaw>()]);
    }

    #[test]
    fn recolouring_keeps_the_casters_and_moving_or_hiding_does_not() {
        assert!(!may_cast(&HIDDEN));
        let mut a = HIDDEN;
        a.extra[1] = 0.0;
        a.r0 = [1.0, 0.0, 0.0, 5.0];
        a.r1 = [0.0, 1.0, 0.0, 2.0];
        a.r2 = [0.0, 0.0, 1.0, -3.0];
        a.size = [4.0, 1.0, 2.0, 0.001];
        let mut b = a;
        b.color = [1.0, 0.2, 0.1, 1.0];
        b.emissive = [3.0; 4];
        b.tint = [0.5; 4];
        b.uvt = [0.25; 4];
        b.size[3] = 0.002;
        b.extra = [0.0, 16.0, 0.0, 2.0];
        assert!(casts_same(&a, &b));
        let mut moved = a;
        moved.r0[3] = 5.5;
        assert!(!casts_same(&a, &moved));
        let mut grown = a;
        grown.size[1] = 1.5;
        assert!(!casts_same(&a, &grown));
        let mut off = a;
        off.extra[1] = NO_SHADOW_BIT as f32;
        assert!(!casts_same(&a, &off));
        let mut reflected = off;
        reflected.r0[3] += 10.0;
        assert!(casts_same(&off, &reflected));
        assert!(!casts_same(&a, &HIDDEN));
    }

    #[test]
    fn disabled_transparent_casters_do_not_schedule_sun_work_or_bridge_runs() {
        let part = |shadow: bool, mode: f32| {
            let mut raw = HIDDEN;
            raw.color[3] = 0.75;
            raw.extra = [3.0, if shadow { 0.0 } else { NO_SHADOW_BIT as f32 }, 0.0, mode];
            (10.0, (0, 0), raw)
        };
        for mode in [0.0, CUTOUT_TEX_MODE] {
            let off = part(false, mode);
            let on = part(true, mode);
            assert_eq!(blend_casters(&[off], 1), (vec![], vec![]));
            let (plain, cutout) = blend_casters(&[on, off, on], 8);
            let runs = if mode == CUTOUT_TEX_MODE { cutout } else { plain };
            assert_eq!(runs, [((0, 0), 8, 9), ((0, 0), 10, 11)]);
        }
    }

    #[test]
    fn semi_transparent_parts_cast_down_to_studios_cutoff() {
        assert_eq!(roblox_editor_core::mech::SHADOW_CASTER_MIN_ALPHA, 0.252);
        let part = |alpha: f32, tex_mode: f32, kind: f32| {
            let mut r = HIDDEN;
            r.color[3] = alpha;
            r.extra = [kind, 0.0, 0.0, tex_mode];
            (10.0, (0, 0), r)
        };
        let blended = [
            part(0.252, 0.0, 0.0),           // Transparency 0.748: casts
            part(0.5, 0.0, 0.0),             // casts
            part(0.25, 0.0, 0.0),            // Transparency 0.75: doesn't
            part(0.9, CUTOUT_TEX_MODE, 0.0), // SurfaceAppearance Transparency: cutout caster
            part(0.9, DECAL_TEX_MODE, 0.0),  // Decal: never casts
            part(0.9, 0.0, 6.0),             // ForceField: never casts
        ];
        let (plain, cutout) = blend_casters(&blended, 100);
        assert_eq!(plain, vec![((0, 0), 100, 102)]);
        assert_eq!(cutout, vec![((0, 0), 103, 104)]);
        let src = shader_source_all();
        assert!(src.contains("const SHADOW_CASTER_MIN_ALPHA: f32 = 0.252;"));
        assert!(src.contains("v.color.a < SHADOW_CASTER_MIN_ALPHA"));
        assert!(src.contains("* i.alpha < SHADOW_CASTER_MIN_ALPHA"));
    }

    #[test]
    fn lshadow_blur_kernels_sum_to_one() {
        for face_px in [32u32, 64, 128, 256, 384] {
            let (hw, vw, vo) = lshadow_blur_kernel(face_px);
            let h_sum = hw[0] + 2.0 * (hw[1] + hw[2] + hw[3]);
            let v_sum = vw[0] + 2.0 * (vw[1] + vw[2] + vw[3]);
            assert!((h_sum - 1.0).abs() < 1e-5, "face_px={face_px}: h_sum={h_sum}");
            assert!((v_sum - 1.0).abs() < 1e-5, "face_px={face_px}: v_sum={v_sum}");
            assert!(hw[0] > 0.0 && hw[1] > 0.0 && vw[0] > 0.0 && vw[1] > 0.0);
            assert!(vo[0] > 0.0 && vo[0].is_finite(), "face_px={face_px}: invalid offset {vo:?}");
        }
    }
}

#[cfg(test)]
mod transparent_order_tests {
    use super::{transparent_axis, transparent_order};
    use glam::{Mat4, Vec3};
    use std::cmp::Ordering;

    #[test]
    fn transparent_depth_matches_effects_off_axis_in_both_projections() {
        let forward = Vec3::new(1.0, 0.0, -1.0).normalize();
        let view = Mat4::look_to_rh(Vec3::splat(1e5), forward, Vec3::Y);
        for proj in [
            Mat4::perspective_rh(1.2, 1.5, 0.1, 10000.0),
            Mat4::orthographic_rh(-20.0, 20.0, -20.0, 20.0, 0.0, 10000.0),
        ] {
            let axis = transparent_axis(proj * view);
            let offset = forward * 10.0 + forward.cross(Vec3::Y) * 8.0;
            assert!((axis.dot(offset) - 10.0).abs() < 1e-5);
        }
    }

    #[test]
    fn glass_precedes_other_transparents_regardless_of_distance() {
        assert_eq!(transparent_order(3.0, 1.0, 0.0, 100.0), Ordering::Less);
        assert_eq!(transparent_order(6.0, 100.0, 3.0, 1.0), Ordering::Greater);
    }

    #[test]
    fn each_group_remains_back_to_front() {
        for kind in [0.0, 3.0, 6.0] {
            assert_eq!(transparent_order(kind, 100.0, kind, 1.0), Ordering::Less);
            assert_eq!(transparent_order(kind, 1.0, kind, 1.0), Ordering::Equal);
        }
    }
}

/// Whether this draw participates in the part passes at its current opacity.
pub fn shows(p: &PartDraw) -> bool {
    p.alpha > 0.001
}

fn radius_of(p: &PartDraw) -> f32 {
    p.size.length() * 0.5
}

/// Where the corners of a skinned mesh may be while its pose has no box (one
/// that is not finite): anywhere, so the body is drawn and casts its shadow.
const ANYWHERE: (Vec3, Vec3) = (Vec3::splat(-1e5), Vec3::splat(1e5));

/// The box (unit box) that holds the corners a mesh slot is drawn with, in
/// its pose if it has one. None: not known.
fn corners_box(meshes: &[Mesh], skin: &crate::skin_gpu::SkinGpu, slot: usize) -> Option<(Vec3, Vec3)> {
    let m = meshes.get(slot)?;
    if m.storage {
        return Some(skin.posed_box(slot.checked_sub(BUILTIN_MESHES)? as u32).unwrap_or(ANYWHERE));
    }
    m.screen_bounds()
}

/// The world sphere that a part is seen and casts its shadow within: its
/// box's, or its pose's where bones or a script moved corners out of that.
fn seen_sphere(meshes: &[Mesh], skin: &crate::skin_gpu::SkinGpu, d: &PartDraw) -> (Vec3, f32) {
    let rest = (d.xf.pos, radius_of(d));
    if d.custom_mesh.is_none() {
        return rest;
    }
    match corners_box(meshes, skin, mesh_slot(d)) {
        Some(posed) if leaves_box(posed) => {
            let (lo, hi) = (posed.0 * d.size, posed.1 * d.size);
            (d.xf.pos + d.xf.rot * ((lo + hi) * 0.5), (hi - lo).length() * 0.5)
        }
        _ => rest,
    }
}

/// The sphere that everything an item shows is seen within; its radius is
/// below 0 when it shows nothing.
fn item_sphere(meshes: &[Mesh], skin: &crate::skin_gpu::SkinGpu, draws: &[PartDraw]) -> (Vec3, f32) {
    let (mut centre, mut radius) = (Vec3::ZERO, -1.0f32);
    for d in draws.iter().filter(|d| shows(d)) {
        let (c, r) = seen_sphere(meshes, skin, d);
        if radius < 0.0 {
            (centre, radius) = (c, r);
        } else {
            radius = radius.max((c - centre).length() + r);
        }
    }
    (centre, radius)
}

/// Whether corners within `lo` to `hi` are outside the box a part's size says.
fn leaves_box((lo, hi): (Vec3, Vec3)) -> bool {
    lo.min_element() < -0.505 || hi.max_element() > 0.505
}

/// The radius around `d`'s own place that holds `sphere`.
fn radius_about(d: &PartDraw, sphere: (Vec3, f32)) -> f32 {
    radius_of(d).max((sphere.0 - d.xf.pos).length() + sphere.1)
}

/// The camera is inside the part's box.
fn camera_inside(p: &PartDraw, cam: Vec3) -> bool {
    let local = p.xf.rot.transpose() * (cam - p.xf.pos);
    local.abs().cmple(p.size * 0.5).all()
}

#[derive(Debug, Clone, PartialEq)]
enum ItemState {
    /// New: drawn per frame until its cell's static batches are rebuilt.
    Pending,
    /// In the static buffer: slot per draw (u32::MAX = not drawn).
    Static(Vec<u32>),
    /// Moves (or is see-through): drawn per frame.
    Dynamic,
}

/// One part's draws (the part itself plus its decals).
struct Item {
    draws: Vec<PartDraw>,
    bias: f32,
    state: ItemState,
    /// Last time the part changed place or look (Dynamic parts quiet for
    /// DYNAMIC_SETTLE_S go back to the static batches).
    moved: Instant,
    /// The static cell (`StaticLayout::cells`) a Pending or Static item
    /// belongs to; `NO_CELL` otherwise.
    cell: u32,
    /// Which piece of its material it shows (`PartDraw::ground`): the first
    /// it was drawn with, which it keeps when it moves.
    ground: Option<u64>,
}

/// `Item::cell` of an item in no static cell.
const NO_CELL: u32 = u32::MAX;

/// Even a tiny change to a caster's transform invalidates static depth.
/// Let it cast from the moving pass until it settles, keeping neighbouring
/// geometry cached. Other parts still tolerate roundoff in CFrame writes.
fn keeps_static_pose(draw: &PartDraw, next: &Xform) -> bool {
    if draw.cast_shadow && pass_of(draw).is_some() {
        return draw.xf == *next;
    }
    draw.xf.pos.abs_diff_eq(next.pos, 1e-4) && draw.xf.rot.abs_diff_eq(next.rot, 1e-5)
}

struct Batch {
    pass: Pass,
    key: (usize, usize),
    lo: Vec3,
    hi: Vec3,
    start: u32,
    count: u32,
    /// The cell (`StaticLayout::cells`) whose region holds it.
    cell: u32,
}

/// Anchored, opaque parts: uploaded once and kept per RENDER_CELL cell
/// (static_cells.rs). Each cell owns a region of the static buffer sorted
/// by (pass, mesh/texture, size), so each (pass, mesh/texture) of a cell is
/// one instanced draw that can be culled and trimmed of its smallest parts
/// with distance; the batches are drawn in (pass, mesh/texture, cell) order.
/// New and removed parts rebuild only their cell.
#[derive(Default)]
struct StaticLayout {
    raw: Vec<InstanceRaw>,
    /// Bounding radius per instance (descending within a batch).
    radii: Vec<f32>,
    /// Every cell's batches, in (pass, mesh/texture, cell) order.
    batches: Vec<Batch>,
    /// Conservative solid occluder boxes extracted from opaque static parts,
    /// grouped by cell, each cell's sorted by surface area descending.
    occluders: Vec<crate::occlusion::OccluderBox>,
    occluder_cells: Vec<crate::occlusion::OccluderCell>,
    /// Slots in batches whose part left (drawn as nothing until its cell
    /// is rebuilt).
    hidden: usize,
    /// Slots in batches.
    used: usize,
    /// Slots changed in place, uploaded next frame.
    writes: Vec<u32>,
    /// One of `writes` changed what the depth-only shadow passes read
    /// (`casts_same`), not just how the part looks.
    caster_writes: bool,
    /// Bounding spheres (before and after) of in-place caster changes since
    /// the last frame: SunCache drops only the cascades they reach.
    caster_dirty: Vec<(Vec3, f32)>,
    /// The cells, their regions and builds (static_cells.rs).
    cells: static_cells::Cells,
}

/// Whether the shadow passes (vs_shadow: depth only) draw two instances
/// the same: their transform, size and CastShadow bit. A script recolouring
/// a static part every frame (a game's lamps) leaves its shadow alone.
fn casts_same(a: &InstanceRaw, b: &InstanceRaw) -> bool {
    match (may_cast(a), may_cast(b)) {
        (false, false) => true,
        (true, true) => a.r0 == b.r0 && a.r1 == b.r1 && a.r2 == b.r2 && a.size[..3] == b.size[..3],
        _ => false,
    }
}

/// A stable sort of `v` by `cmp` that moves only indices while comparing,
/// then gathers once: the order `v.sort_by(cmp)` gives.
fn sort_stable_by<T: Copy>(v: &mut Vec<T>, cmp: impl Fn(&T, &T) -> std::cmp::Ordering) {
    if v.len() < 2 {
        return;
    }
    let mut order: Vec<u32> = (0..v.len() as u32).collect();
    order.sort_by(|a, b| cmp(&v[*a as usize], &v[*b as usize]));
    if order.iter().enumerate().all(|(i, o)| *o as usize == i) {
        return;
    }
    *v = order.iter().map(|i| v[*i as usize]).collect();
}

/// An instance's bounding sphere (centre from its transform).
fn raw_sphere(raw: &InstanceRaw, radius: f32) -> (Vec3, f32) {
    (Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]), radius.max(Vec3::from_slice(&raw.size[..3]).length() * 0.5))
}

/// The world sphere that holds an instance's corners, which stay within
/// `lo` to `hi` in the unit box.
fn corner_sphere(raw: &InstanceRaw, (lo, hi): (Vec3, Vec3)) -> (Vec3, f32) {
    let size = Vec3::from_slice(&raw.size[..3]);
    let (mid, half) = ((lo + hi) * 0.5 * size, (hi - lo) * 0.5 * size);
    // (r0 to r2 hold the axes, each with one coordinate of the place)
    let axis = |row: [f32; 4]| Vec3::from_slice(&row[..3]);
    let place = Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]);
    (place + axis(raw.r0) * mid.x + axis(raw.r1) * mid.y + axis(raw.r2) * mid.z, half.length())
}

/// A sphere around a long wall can intersect the camera and all six
/// shadow faces. Reject it only if a plane excludes its entire transformed
/// mesh. Keep the sphere result for unknown and GPU-posed bounds.
fn mesh_visible(planes: &[glam::Vec4], origin: Vec3, meshes: &[Mesh], slot: usize, raw: &InstanceRaw) -> bool {
    let Some((lo, hi)) = meshes.get(slot).and_then(Mesh::screen_bounds) else { return true };
    let size = Vec3::from_slice(&raw.size);
    let mid = (lo + hi) * 0.5 * size;
    let half = (hi - lo) * 0.5 * size;
    let [x, y, z] = [raw.r0, raw.r1, raw.r2].map(|a| Vec3::from_slice(&a));
    let pos = Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]);
    let centre = (pos - origin) + x * mid.x + y * mid.y + z * mid.z;
    // Leave room for rounding in the shader's transform and the plane dots.
    let pad = 32.0 * f32::EPSILON * (pos.abs() + origin.abs() + mid.abs() + half.abs()).max_element().max(1.0);
    planes.iter().all(|p| {
        let n = p.truncate();
        let extent = (n.dot(x) * half.x).abs() + (n.dot(y) * half.y).abs() + (n.dot(z) * half.z).abs();
        n.dot(centre) + p.w >= -extent - pad
    })
}

/// A hasher for Refs (random 128-bit ids, so a multiply-xor mix spreads
/// them): the renderer looks parts up by Ref every frame, and SipHash was
/// a measurable share of that.
#[derive(Default, Clone, Copy)]
pub struct RefHasher(u64);

impl std::hash::Hasher for RefHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for c in bytes.chunks(8) {
            let mut b = [0u8; 8];
            b[..c.len()].copy_from_slice(c);
            self.write_u64(u64::from_le_bytes(b));
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(26) ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    fn write_u128(&mut self, v: u128) {
        self.write_u64(v as u64);
        self.write_u64((v >> 64) as u64);
    }
    fn write_isize(&mut self, v: isize) {
        self.write_u64(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

pub type RefMap<V> = HashMap<Ref, V, std::hash::BuildHasherDefault<RefHasher>>;
pub type RefSet = HashSet<Ref, std::hash::BuildHasherDefault<RefHasher>>;

/// `f32::total_cmp`'s order as unsigned integers.
fn total_order_bits(r: f32) -> u32 {
    let b = r.to_bits() as i32;
    (b ^ ((((b >> 31) as u32) >> 1) as i32)) as u32 ^ 0x8000_0000
}

#[test]
fn total_order_bits_sort_as_total_cmp() {
    let v = [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -0.0, 1.5, -1.5, 1e-40, -1e-40, 3.0e38, 0.25, 7.0];
    for a in v {
        for b in v {
            assert_eq!(a.total_cmp(&b), total_order_bits(a).cmp(&total_order_bits(b)), "{a} {b}");
        }
    }
}

/// Counters for the last frame (shown in the bench report).
#[derive(Default, Debug, Clone, Copy)]
pub struct RenderStats {
    pub items: usize,
    pub static_instances: usize,
    pub batches: usize,
    pub per_frame_items: usize,
    pub drawn_instances: usize,
    pub draw_calls: usize,
    pub culled_batches: usize,
    pub lod_skipped: usize,
    /// Moving shadow casters the view didn't draw (out of view, too far or
    /// too small on screen) kept for the shadow maps.
    pub shadow_only: usize,
    /// Moving instances drawn into the sun cascades redrawn this frame.
    pub shadow_casters: usize,
    pub rebuilds: u64,
    /// Triangles the main view drew (Stats.SceneTriangleCount).
    pub triangles: u64,
}

/// What one picture cost to draw, for `--nexa-shot` / `--nexa-views`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShotStats {
    pub quality: Option<u8>,
    pub draw_calls: usize,
    pub drawn_instances: usize,
    pub triangles: u64,
    /// Instances in the sun's shadow maps the picture is shadowed by,
    /// moving and still, summed over the cascades (one in two cascades
    /// counts twice), whichever frame drew them.
    pub shadow_casters: usize,
    /// Part textures, MiB.
    pub texture_mib: f64,
    /// Material arrays, MiB.
    pub material_mib: f64,
}

/// A small, stable depth nudge per part so exactly coplanar faces of two
/// parts always resolve the same way instead of flickering. From the part's
/// own size and placement, not its Ref (Refs are random per run: which of
/// two coplanar floors showed changed from run to run).
fn bias_of(draws: &[PartDraw]) -> f32 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    if let Some(d) = draws.first() {
        for v in d.size.to_array().into_iter().chain(d.xf.pos.to_array()) {
            v.to_bits().hash(&mut h);
        }
    }
    (h.finish() % 16) as f32 * roblox_editor_core::mech::DEPTH_BIAS_STEP
}

fn spread(v: u64) -> u64 {
    let mut x = v & 0x1f_ffff;
    x = (x | x << 32) & 0x1f_0000_0000_ffff;
    x = (x | x << 16) & 0x1f_0000_ff00_00ff;
    x = (x | x << 8) & 0x100f_00f0_0f00_f00f;
    x = (x | x << 4) & 0x10c3_0c30_c30c_30c3;
    (x | x << 2) & 0x1249_2492_4924_9249
}

/// Z-order of a cell, so neighbouring cells sit next to each other.
fn morton(c: [i32; 3]) -> u64 {
    let o = |v: i32| (v + (1 << 20)) as u64;
    spread(o(c[0])) | spread(o(c[1])) << 1 | spread(o(c[2])) << 2
}

/// Culling stages switched off, for diagnosis: ROBLOX_EDITOR_CULL_OFF=LIST, and
/// ROBLOX_EDITOR_CULL_OFF_FILE=PATH, the same list read from PATH each frame
/// while it exists (one view compared with and without a stage in one
/// run). LIST: occlusion, frustum, lod, distance, or all.
/// ROBLOX_EDITOR_NO_OCCLUSION=1 is `occlusion`.
#[derive(Clone, Copy, Default)]
struct CullOff {
    occlusion: bool,
    frustum: bool,
    lod: bool,
    distance: bool,
}

impl CullOff {
    fn now() -> Self {
        static ENV: std::sync::LazyLock<(String, Option<std::path::PathBuf>)> = std::sync::LazyLock::new(|| {
            let mut list = std::env::var("ROBLOX_EDITOR_CULL_OFF").unwrap_or_default();
            if std::env::var_os("ROBLOX_EDITOR_NO_OCCLUSION").is_some() {
                list.push_str(",occlusion");
            }
            (list, std::env::var_os("ROBLOX_EDITOR_CULL_OFF_FILE").map(Into::into))
        });
        let (list, file) = &*ENV;
        let mut off = Self::default();
        let mut take = |s: &str| {
            for w in s.split([',', ' ', '\n']) {
                let all = w == "all";
                off.occlusion |= all || w == "occlusion";
                off.frustum |= all || w == "frustum";
                off.lod |= all || w == "lod";
                off.distance |= all || w == "distance";
            }
        };
        take(list);
        if let Some(text) = file.as_ref().and_then(|p| std::fs::read_to_string(p).ok()) {
            take(&text);
        }
        off
    }
}

/// Frustum planes (normal, d) from a view-projection matrix (depth 0..1).
pub fn frustum(m: Mat4) -> [glam::Vec4; 5] {
    let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
    let n = |p: glam::Vec4| p / p.truncate().length().max(1e-6);
    [n(r3 + r0), n(r3 - r0), n(r3 + r1), n(r3 - r1), n(r2)]
}

/// The world directions right and up on the screen of a view projection.
fn screen_axes(view_proj: Mat4) -> [Vec3; 2] {
    // (an off-centre view mixes some of the direction it looks in into both)
    let ahead = view_proj.row(3).truncate().normalize_or_zero();
    [view_proj.row(0), view_proj.row(1)].map(|row| {
        let axis = row.truncate();
        (axis - ahead * axis.dot(ahead)).normalize_or_zero()
    })
}

/// Frustum planes from a camera-relative view-projection matrix (supports both
/// reverse-Z infinite/ortho where `r2.w > 0` and standard 0..1 projection).
pub fn frustum_rel(m: Mat4) -> [glam::Vec4; 5] {
    let (r0, r1, r2, r3) = (m.row(0), m.row(1), m.row(2), m.row(3));
    let n = |p: glam::Vec4| p / p.truncate().length().max(1e-6);
    let near = if r2.w > 0.0 { r3 - r2 } else { r2 };
    [n(r3 + r0), n(r3 - r0), n(r3 + r1), n(r3 - r1), n(near)]
}

fn box_visible(planes: &[glam::Vec4; 5], lo: Vec3, hi: Vec3) -> bool {
    planes.iter().all(|p| {
        let v = Vec3::new(
            if p.x > 0.0 { hi.x } else { lo.x },
            if p.y > 0.0 { hi.y } else { lo.y },
            if p.z > 0.0 { hi.z } else { lo.z },
        );
        p.truncate().dot(v) + p.w >= 0.0
    })
}

#[inline]
fn box_visible_rel(planes: &[glam::Vec4; 5], origin: Vec3, lo: Vec3, hi: Vec3) -> bool {
    box_visible(planes, lo - origin, hi - origin)
}

/// True when the entire box `[lo, hi]` lies strictly inside all five frustum planes.
fn box_inside(planes: &[glam::Vec4; 5], lo: Vec3, hi: Vec3) -> bool {
    planes.iter().all(|p| {
        let v = Vec3::new(
            if p.x > 0.0 { lo.x } else { hi.x },
            if p.y > 0.0 { lo.y } else { hi.y },
            if p.z > 0.0 { lo.z } else { hi.z },
        );
        p.truncate().dot(v) + p.w >= 0.0
    })
}

#[inline]
fn box_inside_rel(planes: &[glam::Vec4; 5], origin: Vec3, lo: Vec3, hi: Vec3) -> bool {
    box_inside(planes, lo - origin, hi - origin)
}

/// World-space AABB of an uploaded `InstanceRaw`.
fn raw_aabb(raw: &InstanceRaw) -> (Vec3, Vec3) {
    let h = Vec3::new(raw.size[0], raw.size[1], raw.size[2]) * 0.5;
    let ext = Vec3::new(raw.r0[0], raw.r0[1], raw.r0[2]).abs() * h.x
        + Vec3::new(raw.r1[0], raw.r1[1], raw.r1[2]).abs() * h.y
        + Vec3::new(raw.r2[0], raw.r2[1], raw.r2[2]).abs() * h.z;
    let pos = Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]);
    (pos - ext, pos + ext)
}

/// True when an `InstanceRaw` is strictly opaque solid geometry eligible to act
/// as a software occlusion culler occluder (excludes hidden, transparent, Glass,
/// Water, ForceField, Decal, and Cutout draws).
fn raw_is_solid_occluder(raw: &InstanceRaw) -> bool {
    let kind = raw.extra[0] as u32 & 7;
    let tm = raw.extra[3];
    raw.color[3] >= 0.999
        && raw.size[0] > 0.0
        && raw.size[1] > 0.0
        && raw.size[2] > 0.0
        && kind != 3
        && kind != 5
        && kind != 6
        && tm != 2.0
        && tm != 5.0
}

pub fn sphere_visible(planes: &[glam::Vec4; 5], c: Vec3, r: f32) -> bool {
    planes.iter().all(|p| p.truncate().dot(c) + p.w >= -r)
}

#[inline]
pub fn sphere_visible_rel(planes: &[glam::Vec4; 5], origin: Vec3, c: Vec3, r: f32) -> bool {
    sphere_visible(planes, c - origin, r)
}


fn box_distance(p: Vec3, lo: Vec3, hi: Vec3) -> f32 {
    (p.clamp(lo, hi) - p).length()
}

const HIDDEN: InstanceRaw = InstanceRaw {
    r0: [0.0; 4],
    r1: [0.0; 4],
    r2: [0.0; 4],
    size: [0.0; 4],
    color: [0.0; 4],
    extra: [0.0, NO_SHADOW_BIT as f32, 0.0, 0.0],
    uvt: [0.0; 4],
    emissive: [0.0; 4],
    tint: [0.0; 4],
};

/// Terrain palette entries: 31 SmoothGrid materials (`terrain::MATERIAL_SLOTS`)
/// × top / side / bottom. shader.wgsl's `TerrainParams` holds 4 vec4s each.
pub const TERRAIN_PALETTE: usize = 93;

/// One terrain chunk's triangles (round 21) and their bounds.
struct GrassRange {
    start: u32,
    ordinals: Vec<usize>,
    allocated: usize,
    near: bool,
    lo: Vec3,
    hi: Vec3,
}
impl GrassRange {
    #[cfg(test)]
    fn count(&self, camera: Vec3) -> u32 {
        self.count_scaled(camera, 1.0)
    }

    fn count_scaled(&self, camera: Vec3, radius_scale: f32) -> u32 {
        let distance = camera.distance(camera.clamp(self.lo, self.hi));
        let cull = if self.near {
            roblox_editor_core::mech::GRASS_NEAR_RADIUS
        } else {
            roblox_editor_core::mech::GRASS_RADIUS * radius_scale
        };
        if distance >= cull {
            return 0;
        }
        let cap = roblox_editor_core::mech::GRASS_RADIUS;
        let factor = (2.0 / (1.0 + distance.min(cap) / cap) - 1.0).clamp(0.0, 1.0);
        let group = if self.near { 3 } else { 1 };
        let limit = ((self.allocated / group) as f32 * factor).trunc() as usize * group;
        (self.ordinals.partition_point(|&o| o < limit) * 3) as u32
    }
}
struct TerrainChunk {
    grass_ranges: Vec<GrassRange>,
    diagnostic_positions: Vec<[f32; 3]>,
    vbuf: wgpu::Buffer,
    count: u32,
    lo: Vec3,
    hi: Vec3,
}

#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
impl Drop for TerrainChunk {
    fn drop(&mut self) {
        self.vbuf.destroy();
    }
}

/// One solid terrain chunk's GPU buffer and bounds (None: out of memory).
fn terrain_chunk_buffer(device: &wgpu::Device, verts: &[roblox_editor_core::terrain::TerrainVertex]) -> Option<TerrainChunk> {
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for v in verts {
        lo = lo.min(Vec3::from(v.pos));
        hi = hi.max(Vec3::from(v.pos));
    }
    let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("terrain chunk"),
        contents: bytemuck::cast_slice(verts),
        usage: wgpu::BufferUsages::VERTEX,
    });
    if let Some(err) = crate::gpu_caps::pop_error_scope(oom_scope) {
        crate::gpu_health::mark_oom("terrain chunk", &err.to_string());
        return None;
    }
    Some(TerrainChunk {
        grass_ranges: Vec::new(),
        diagnostic_positions: if std::env::var_os("ROBLOX_EDITOR_CULL_EXPORT").is_some() { verts.iter().map(|v| v.pos).collect() } else { Vec::new() },
        vbuf,
        count: verts.len() as u32,
        lo,
        hi,
    })
}

/// One streamed 32^3 terrain water chunk, drawn directly in world space with
/// `terrain_water_instance_buf` and dropped cleanly on eviction (no leak in `meshes`).
struct WaterChunk {
    vbuf: wgpu::Buffer,
    count: u32,
    lo: Vec3,
    hi: Vec3,
    bytes: usize,
}

#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
impl Drop for WaterChunk {
    fn drop(&mut self) {
        self.vbuf.destroy();
    }
}

/// Smooth water like solid terrain, using area-weighted face normals.
/// At an open fan (a streamed chunk seam or bank), keep the field normal
/// shared with the adjacent chunk instead of using a one-sided average.
fn water_surface_normals(m: &roblox_editor_core::terrain::MaterialMesh) -> Vec<Vec3> {
    let mut normals = vec![Vec3::ZERO; m.positions.len()];
    let mut balance = vec![0i64; m.positions.len()];
    for t in m.indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| Vec3::from(m.positions[i as usize]));
        let n = (b - a).cross(c - a);
        for k in 0..3 {
            let i = t[k] as usize;
            normals[i] += n;
            // Every neighbour appears once on each side of a closed fan.
            // An open fan leaves the difference between its two end IDs.
            balance[i] += i64::from(t[(k + 1) % 3]) - i64::from(t[(k + 2) % 3]);
        }
    }
    for (i, n) in normals.iter_mut().enumerate() {
        *n = if balance[i] != 0 || n.length_squared() <= 1e-12 { Vec3::from(m.normals[i]) } else { n.normalize() };
    }
    normals
}

#[test]
fn water_normals_smooth_complete_fans_and_preserve_seam_gradients() {
    use roblox_editor_core::terrain::{MaterialMesh, WATER};
    let mut mesh = MaterialMesh {
        material: WATER,
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 0., -1.], [-2., 0., 0.], [0., 0., 1.]],
        normals: vec![Vec3::X.to_array(); 5],
        rand: vec![0; 5],
        indices: vec![0, 1, 2, 0, 2, 3, 0, 3, 4, 0, 4, 1],
    };
    assert_eq!(water_surface_normals(&mesh), [Vec3::Y, Vec3::X, Vec3::X, Vec3::X, Vec3::X]);
    mesh.indices.truncate(9);
    assert_eq!(water_surface_normals(&mesh), [Vec3::X; 5]);
}

/// One terrain water chunk's GPU buffer and bounds (None: no triangles, or
/// out of memory).
///
/// Expects `m.positions` to already have `WATER_RAY_DROP` applied (as
/// `terrain::chunk_water_mesh` produces) and writes them in world space
/// without an extra drop or whole-map normalization.
fn water_chunk_buffer(device: &wgpu::Device, m: &roblox_editor_core::terrain::MaterialMesh) -> Option<WaterChunk> {
    let normals = water_surface_normals(m);
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    let mut verts = Vec::with_capacity(m.indices.len());
    // Studio projects three independent ripples per triangle. Each
    // corner packs the projection axis and its cell's detiling byte.
    for t in m.indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| {
            let axis = roblox_editor_core::terrain::studio_axis(normals[i as usize].to_array(), false);
            let random = m.rand.get(i as usize).copied().unwrap_or(0);
            f32::from(axis) + 32.0 * f32::from(random)
        });
        let tri_uvs = [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]];
        for k in 0..3 {
            let idx = t[k] as usize;
            let p = m.positions[idx];
            let n = normals[idx].to_array();
            lo = lo.min(Vec3::from(p));
            hi = hi.max(Vec3::from(p));
            verts.push(Vertex {
                pos: p,
                normal: n,
                projection: [a, b, c, 1.0],
                uv: tri_uvs[k],
                color: [0.0; 4],
                tangent: [0; 4],
            });
        }
    }
    if verts.is_empty() {
        return None;
    }
    let bytes = std::mem::size_of_val(verts.as_slice());
    let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("terrain water chunk"),
        contents: bytemuck::cast_slice(&verts),
        usage: wgpu::BufferUsages::VERTEX,
    });
    if let Some(err) = crate::gpu_caps::pop_error_scope(oom_scope) {
        crate::gpu_health::mark_oom("terrain water chunk", &err.to_string());
        return None;
    }
    Some(WaterChunk { vbuf, count: verts.len() as u32, lo, hi, bytes })
}

/// Layers with their own Studio material constants in `MaterialArrays::params`.
const MAT_PARAM_LAYERS: usize = 256;
/// Compact material parameter capacity for GPUs with a 16 KiB uniform binding
/// limit (`128 * 5 + 256 = 896` vec4 + 32 surface looks × 4 = 1024 vec4 =
/// 16 KiB, omitting the 16 KiB Wang table in favor of a deterministic hash).
const MAT_PARAM_LAYERS_COMPACT: usize = 128;
/// SurfaceAppearance look rows after the constants (`surface_look`): 255
/// slots (1..255) in full, 32 in compact (shader SA_LOOK_SLOTS).
const SA_LOOK_ROWS: usize = 1024;
const SA_LOOK_ROWS_COMPACT: usize = 128;
const FULL_MAT_PARAMS_BYTES: u64 = ((MAT_PARAM_LAYERS * 5 + 256 + 1024 + SA_LOOK_ROWS) * 16) as u64;

fn full_mat_params(caps: &crate::gpu_caps::GpuCaps) -> bool {
    caps.limits.max_uniform_buffer_binding_size >= FULL_MAT_PARAMS_BYTES
}

/// Two RGBA8 texture arrays of material maps (layer = pack), mipmapped, and
/// the part shader's per-layer material constants (shader `mat_params`):
/// 5 vec4 per layer: detail/tiling, noise/type, far tiling/emissive R,
/// cutoffs/emissive G, cutoff scales/emissive B; then Studio's 32²
/// noise and (when uniform budget >= 56 KiB) 128² Wang index, packed as
/// exact integers in f32 lanes; then the SurfaceAppearance look slots
/// (`surface_look`, 4 rows each from slot 1).
struct MaterialArrays {
    albedo: wgpu::Texture,
    surface: wgpu::Texture,
    emission: wgpu::Texture,
    albedo_view: wgpu::TextureView,
    surface_view: wgpu::TextureView,
    emission_view: wgpu::TextureView,
    size: u32,
    capacity: u32,
    layers: std::collections::HashMap<u64, u32>,
    cpu: Vec<std::sync::Arc<crate::matpack::Maps>>,
    param_layers: usize,
    params: Vec<[f32; 4]>,
    params_buf: wgpu::Buffer,
    /// The `surface_look` generation the look rows hold.
    looks_generation: u64,
}

impl MaterialArrays {
    /// The default constants: no detail map, textureTiling 1, tiled; noise.
    fn default_params(full: bool) -> (usize, Vec<[f32; 4]>) {
        let param_layers = if full { MAT_PARAM_LAYERS } else { MAT_PARAM_LAYERS_COMPACT };
        let wang = if full { 1024 } else { 0 };
        let looks = if full { SA_LOOK_ROWS } else { SA_LOOK_ROWS_COMPACT };
        let mut p = Vec::with_capacity(param_layers * 5 + 256 + wang + looks);
        for _ in 0..param_layers {
            p.push([-1.0, 0.0, 0.0, 1.0]);
            p.push([0.0, 0.0, 4.0, 1.0]);
            p.push([1.0, 1.0, 1.0, 0.0]);
            p.push([0.0; 4]);
            p.push([1.0, 1.0, 1.0, 0.0]);
        }
        p.extend(crate::matpack::detile_noise().chunks(4).map(|c| [c[0], c[1], c[2], c[3]]));
        if full {
            p.extend(crate::matpack::wang_index());
        }
        p.resize(p.len() + looks, [0.0; 4]);
        (param_layers, p)
    }

    fn new(device: &wgpu::Device, size: u32, capacity: u32, full: bool) -> Self {
        let (param_layers, params) = Self::default_params(full);
        Self::with_params(device, size, capacity, param_layers, params)
    }

    fn with_params(device: &wgpu::Device, size: u32, capacity: u32, param_layers: usize, params: Vec<[f32; 4]>) -> Self {
        // (OpenGL: a one-layer array would be made a plain 2D texture)
        let layers = if crate::gpu_caps::single_layer_arrays_break(device) { capacity.max(2) } else { capacity };
        let make = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: layers,
                },
                mip_level_count: mip_levels(size, size),
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                // (COPY_SRC: growing the arrays copies the layers across)
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            })
        };
        let view = |t: &wgpu::Texture| {
            t.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(wgpu::TextureViewDimension::D2Array),
                ..Default::default()
            })
        };
        let albedo = make("material albedo", wgpu::TextureFormat::Rgba8Unorm);
        let surface = make("material surface", wgpu::TextureFormat::Rgba8Unorm);
        let emission = make("material emission and tint", wgpu::TextureFormat::Rg8Unorm);
        let params_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("material params"),
            contents: bytemuck::cast_slice(&params),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        MaterialArrays {
            albedo_view: view(&albedo),
            surface_view: view(&surface),
            emission_view: view(&emission),
            albedo,
            surface,
            emission,
            size,
            capacity,
            layers: Default::default(),
            cpu: Vec::new(),
            param_layers,
            params,
            params_buf,
            looks_generation: 0,
        }
    }

    /// Writes the SurfaceAppearance look slots (`surface_look`) when they
    /// changed since the last write.
    fn sync_looks(&mut self, queue: &wgpu::Queue) {
        let Some((generation, rows)) = crate::surface_look::changed_since(self.looks_generation) else {
            return;
        };
        let room = if self.param_layers == MAT_PARAM_LAYERS { SA_LOOK_ROWS } else { SA_LOOK_ROWS_COMPACT };
        let base = self.params.len() - room;
        let n = rows.len().min(room);
        self.params[base..base + n].copy_from_slice(&rows[..n]);
        queue.write_buffer(&self.params_buf, (base * 16) as u64, bytemuck::cast_slice(&rows[..n]));
        self.looks_generation = generation;
    }

    /// Copies `from`'s first `layers` layers (every mip) into these arrays.
    fn copy_layers(&self, device: &wgpu::Device, queue: &wgpu::Queue, from: &MaterialArrays, layers: u32) {
        // (arrays of a lower size take the levels from their own size down)
        if layers == 0 || from.size < self.size {
            return;
        }
        let finer = (from.size / self.size).ilog2();
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("material arrays grow") });
        for (src, dst) in [(&from.albedo, &self.albedo), (&from.surface, &self.surface), (&from.emission, &self.emission)] {
            for mip in 0..mip_levels(self.size, self.size) {
                let side = (self.size >> mip).max(1);
                let at = |texture, mip_level| wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                };
                enc.copy_texture_to_texture(at(src, mip + finer), at(dst, mip), wgpu::Extent3d { width: side, height: side, depth_or_array_layers: layers });
            }
        }
        queue.submit(Some(enc.finish()));
    }

    fn upload(&self, queue: &wgpu::Queue, layer: u32, maps: &crate::matpack::Pixels) {
        for (tex, data, channels) in [(&self.albedo, &maps.albedo, 4), (&self.surface, &maps.surface, 4), (&self.emission, &maps.emission_tint, 2)] {
            for (mip, (at, size)) in crate::matpack::mip_levels_for(maps.size)
                .into_iter()
                .filter(|&(_, s)| s <= self.size)
                .enumerate()
            {
                let at = at / (4 / channels) as usize;
                let bytes = (size * size * channels) as usize;
                let Some(level) = data.get(at..at + bytes) else {
                    break;
                };
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: tex,
                        mip_level: mip as u32,
                        origin: wgpu::Origin3d {
                            x: 0,
                            y: 0,
                            z: layer,
                        },
                        aspect: wgpu::TextureAspect::All,
                    },
                    level,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size * channels),
                        rows_per_image: Some(size),
                    },
                    wgpu::Extent3d {
                        width: size,
                        height: size,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }
}

/// Big shared vertex and index buffers that loaded meshes are placed in
/// (`MeshPool`): one buffer pair for thousands of meshes, so draws of
/// different meshes keep the same bindings and the GPU tracks a few
/// buffers instead of one or two per mesh. Same vertices and indices: a
/// mesh draws with its first index and base vertex.
pub(crate) struct Slab {
    vbuf: wgpu::Buffer,
    ibuf: wgpu::Buffer,
    id: u64,
    /// Free byte ranges (start, length) of the vertex and index buffers.
    free: std::sync::Mutex<[Vec<(u64, u64)>; 2]>,
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const SLAB_VERTEX_BYTES: u64 = 32 << 20;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const SLAB_INDEX_BYTES: u64 = 16 << 20;
#[cfg(any(target_os = "ios", target_os = "android"))]
const SLAB_VERTEX_BYTES: u64 = 8 << 20;
#[cfg(any(target_os = "ios", target_os = "android"))]
const SLAB_INDEX_BYTES: u64 = 4 << 20;
#[cfg(target_arch = "wasm32")]
const SLAB_VERTEX_BYTES: u64 = 4 << 20;
#[cfg(target_arch = "wasm32")]
const SLAB_INDEX_BYTES: u64 = 2 << 20;

impl Slab {
    fn take(&self, which: usize, len: u64) -> Option<u64> {
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        let list = &mut free[which];
        let i = list.iter().position(|r| r.1 >= len)?;
        let (start, have) = list[i];
        if have == len {
            list.remove(i);
        } else {
            list[i] = (start + len, have - len);
        }
        Some(start)
    }
    fn give(&self, which: usize, start: u64, len: u64) {
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        let list = &mut free[which];
        let at = list.partition_point(|r| r.0 < start);
        list.insert(at, (start, len));
        // (join neighbours)
        if at + 1 < list.len() && list[at].0 + list[at].1 == list[at + 1].0 {
            list[at].1 += list[at + 1].1;
            list.remove(at + 1);
        }
        if at > 0 && list[at - 1].0 + list[at - 1].1 == list[at].0 {
            list[at - 1].1 += list[at].1;
            list.remove(at);
        }
    }
}

/// A mesh's place in a slab, given back when the last copy of the mesh
/// (a culling alias shares it) goes.
pub(crate) struct SlabRange {
    slab: std::sync::Arc<Slab>,
    v: (u64, u64),
    i: Option<(u64, u64)>,
}

impl Drop for SlabRange {
    fn drop(&mut self) {
        self.slab.give(0, self.v.0, self.v.1);
        if let Some((s, l)) = self.i {
            self.slab.give(1, s, l);
        }
    }
}

pub(crate) struct MeshPool {
    queue: wgpu::Queue,
    slabs: Vec<std::sync::Arc<Slab>>,
    /// Uploads not yet written: (slab, 0 vertices / 1 indices, offset,
    /// bytes). Each queue write takes its own staging buffer (one buffer
    /// object each on ANV: thousands of meshes took seconds on the first
    /// frame), so `flush` writes adjacent ones as one.
    pending: Vec<(std::sync::Arc<Slab>, u8, u64, Vec<u8>)>,
}

impl MeshPool {
    fn new(queue: &wgpu::Queue) -> Self {
        MeshPool { queue: queue.clone(), slabs: Vec::new(), pending: Vec::new() }
    }

    /// Writes the pending uploads, adjacent ones merged into one write.
    /// Before anything draws or writes pooled meshes.
    pub(crate) fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let mut pending = std::mem::take(&mut self.pending);
        pending.sort_by_key(|p| (p.0.id, p.1, p.2));
        let mut i = 0;
        while i < pending.len() {
            let (slab, which, start) = (pending[i].0.clone(), pending[i].1, pending[i].2);
            let mut bytes = std::mem::take(&mut pending[i].3);
            let mut end = start + bytes.len() as u64;
            i += 1;
            while i < pending.len() && pending[i].0.id == slab.id && pending[i].1 == which && pending[i].2 == end {
                end += pending[i].3.len() as u64;
                bytes.extend_from_slice(&pending[i].3);
                i += 1;
            }
            let buf = if which == 0 { &slab.vbuf } else { &slab.ibuf };
            self.queue.write_buffer(buf, start, &bytes);
        }
    }

    /// Room for `vlen` vertex bytes and `ilen` index bytes in one slab (a
    /// new slab when none has it); None when they exceed a slab.
    fn place(&mut self, device: &wgpu::Device, vlen: u64, ilen: u64) -> Option<SlabRange> {
        if vlen == 0 || vlen > SLAB_VERTEX_BYTES || ilen > SLAB_INDEX_BYTES {
            return None;
        }
        for slab in &self.slabs {
            if let Some(v) = slab.take(0, vlen) {
                if ilen == 0 {
                    return Some(SlabRange { slab: slab.clone(), v: (v, vlen), i: None });
                }
                if let Some(i) = slab.take(1, ilen) {
                    return Some(SlabRange { slab: slab.clone(), v: (v, vlen), i: Some((i, ilen)) });
                }
                slab.give(0, v, vlen);
            }
        }
        let id = self.slabs.len() as u64 + 1;
        // (mapped at creation: wgpu then counts the whole buffer as zeroed,
        // instead of tracking which ranges were written and clearing the
        // rest when a draw first reads the slab)
        let buf = |label: &str, size: u64, usage: wgpu::BufferUsages| {
            let b = device.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: true });
            b.unmap();
            b
        };
        let slab = std::sync::Arc::new(Slab {
            vbuf: buf("mesh slab vertices", SLAB_VERTEX_BYTES, wgpu::BufferUsages::VERTEX),
            ibuf: buf("mesh slab indices", SLAB_INDEX_BYTES, wgpu::BufferUsages::INDEX),
            id,
            free: std::sync::Mutex::new([vec![(0, SLAB_VERTEX_BYTES)], vec![(0, SLAB_INDEX_BYTES)]]),
        });
        self.slabs.push(slab.clone());
        let v = slab.take(0, vlen)?;
        let i = if ilen > 0 { Some((slab.take(1, ilen)?, ilen)) } else { None };
        Some(SlabRange { slab, v: (v, vlen), i })
    }
}

/// A binding key for a mesh with its own buffers (pooled meshes use their
/// slab's id): what `draw_bound` compares to skip re-binding.
fn fresh_bind_key() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 40);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What a pass has bound in vertex slot 0 and the index buffer
/// (`Mesh::draw_bound`); `UNBOUND` after anything else binds them.
pub(crate) type Bound = std::cell::Cell<[u64; 2]>;
pub(crate) const UNBOUND: [u64; 2] = [u64::MAX; 2];

#[derive(Clone)]
pub(crate) struct Mesh {
    vbuf: wgpu::Buffer,
    /// The first vertex (pooled: its place in the slab) and first index.
    base_vertex: u32,
    first_index: u32,
    /// Binding identity of (vbuf, ibuf): the slab's id when pooled.
    bind_key: u64,
    /// The slab range, kept while any copy of the mesh lives.
    _pool_range: Option<std::sync::Arc<SlabRange>>,
    /// Corners drawn: the index count when indexed, else the vertex count.
    count: u32,
    /// Relative corner offsets for the asset's resident LOD ranges.
    lod_offsets: Option<std::sync::Arc<[u32]>>,
    /// The resident prefix available to Automatic, from the mesh header.
    high_quality_lods: u8,
    fidelity: MeshFidelity,
    /// Indexed meshes (`indexed`): identical corners share one vertex, so
    /// the vertex shader runs once per distinct corner instead of three
    /// times a triangle. Same triangles, same vertex values.
    ibuf: Option<wgpu::Buffer>,
    /// Corner -> vertex, for in-place rewrites of an indexed mesh.
    remap: Option<std::sync::Arc<[u32]>>,
    /// How poses go into this mesh where the GPU can't skin (skin_cpu.rs).
    pose_plan: Option<std::sync::Arc<std::sync::Mutex<crate::skin_cpu::PosePlan>>>,
    /// The number of the pose its corners are in (`Renderer::note_pose`).
    pose: u64,
    /// The vertices' box in the unit box (loaded meshes): terrain water is
    /// split into pieces sharing one box, each culled by its own.
    bounds: Option<(Vec3, Vec3)>,
    /// Back faces culled (Some(true)), as Studio draws a MeshPart with
    /// DoubleSided off (an inverted-hull outline shell then shows only as its
    /// rim); Some(false) two-sided by choice (DoubleSided); None two-sided
    /// because the winding isn't known (CSG).
    cull: Option<bool>,
    /// Made for the skinning pass (STORAGE usage).
    storage: bool,
    /// Conservative local-space inscribed solid box for software occlusion culling.
    occluder: Option<(Vec3, Vec3)>,
}

// Studio 0.748 loads this distance table from the served
// settings and compares it with the squared distance to the box.
// The versioned render pipeline has a separate rollout gate.
const MESH_LOD_DISTANCES: [f32; 4] = [250.0, 500.0, 2000.0, 3000.0];

#[derive(Clone, Copy)]
struct MeshLodView {
    camera: Vec3,
    thresholds: [f32; 4],
}

impl MeshLodView {
    fn new(camera: Vec3, tan_half_fov: f32) -> Self {
        let scale = 35.0_f32.to_radians().tan() / tan_half_fov;
        Self {
            camera,
            thresholds: MESH_LOD_DISTANCES.map(|distance| (distance * scale).powi(2)),
        }
    }

    fn distance_squared(self, raw: &InstanceRaw) -> f32 {
        let centre = Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]);
        let half = Vec3::from_slice(&raw.size) * 0.5;
        let extent = Vec3::from_slice(&raw.r0).abs() * half.x
            + Vec3::from_slice(&raw.r1).abs() * half.y
            + Vec3::from_slice(&raw.r2).abs() * half.z;
        ((self.camera - centre).abs() - extent).max(Vec3::ZERO).length_squared()
    }

    fn level(self, distance_squared: f32, coarsest: usize) -> usize {
        self.thresholds[..coarsest].partition_point(|&threshold| threshold <= distance_squared)
    }
}

#[cfg(test)]
mod mesh_lod_tests {
    use super::*;

    #[test]
    fn studio_legacy_boundaries() {
        let view = MeshLodView::new(Vec3::ZERO, 35.0_f32.to_radians().tan());
        for (level, threshold) in MESH_LOD_DISTANCES.into_iter().enumerate() {
            assert_eq!(view.level((threshold - 0.01).powi(2), 4), level);
            assert_eq!(view.level(threshold.powi(2), 4), level + 1);
        }
        assert_eq!(view.level(750.0_f32.powi(2), 1), 1);
        let narrow = MeshLodView::new(Vec3::ZERO, 17.5_f32.to_radians().tan());
        assert_eq!(narrow.level(500.0_f32.powi(2), 4), 0);
        assert_eq!(narrow.level(560.0_f32.powi(2), 4), 1);
    }

    #[test]
    fn distance_uses_world_aabb_of_rotated_part() {
        let view = MeshLodView::new(Vec3::new(11.0, 7.0, 0.0), 35.0_f32.to_radians().tan());
        let raw = InstanceRaw {
            size: [2.0, 8.0, 4.0, 0.0],
            r0: [0.0, 1.0, 0.0, 2.0],
            r1: [-1.0, 0.0, 0.0, 3.0],
            r2: [0.0, 0.0, 1.0, 0.0],
            ..HIDDEN
        };
        // Half extents in world space: (4, 1, 2).
        assert_eq!(view.distance_squared(&raw), 34.0);
    }
}

impl Mesh {
    fn scene_lod(&self, view: MeshLodView, instances: &[InstanceRaw]) -> usize {
        let Some(offsets) = &self.lod_offsets else { return 0 };
        let limit = match self.fidelity {
            MeshFidelity::Precise => return 0,
            MeshFidelity::Automatic => usize::from(self.high_quality_lods),
            MeshFidelity::Performance => offsets.len() - 1,
        };
        let mut coarsest = (limit - 1).min(offsets.len() - 2).min(MESH_LOD_DISTANCES.len());
        for instance in instances {
            if coarsest == 0 {
                break;
            }
            if instance.color[3] > 0.0 {
                coarsest = view.level(view.distance_squared(instance), coarsest);
            }
        }
        coarsest
    }

    /// O(1) fast path for `scene_lod` when the enclosing batch AABB `[lo, hi]`
    /// lies completely within a single LOD distance band; falls back to the
    /// exact per-instance scan only when the batch straddles an LOD threshold.
    fn scene_lod_box(&self, view: MeshLodView, lo: Vec3, hi: Vec3, instances: &[InstanceRaw]) -> usize {
        let Some(offsets) = &self.lod_offsets else { return 0 };
        let limit = match self.fidelity {
            MeshFidelity::Precise => return 0,
            MeshFidelity::Automatic => usize::from(self.high_quality_lods),
            MeshFidelity::Performance => offsets.len() - 1,
        };
        let max_level = (limit - 1).min(offsets.len() - 2).min(MESH_LOD_DISTANCES.len());
        if max_level == 0 {
            return 0;
        }
        let near_sq = (view.camera.clamp(lo, hi) - view.camera).length_squared();
        let near_lod = view.level(near_sq, max_level);
        let far = (view.camera - lo).abs().max((view.camera - hi).abs());
        let far_lod = view.level(far.length_squared(), max_level);
        if near_lod == far_lod {
            return near_lod;
        }
        let mut coarsest = max_level;
        for instance in instances {
            if coarsest == 0 {
                break;
            }
            if instance.color[3] > 0.0 {
                coarsest = view.level(view.distance_squared(instance), coarsest);
            }
        }
        coarsest
    }

    fn lod_corners(&self, lod: usize) -> std::ops::Range<u32> {
        if lod == 0 {
            return 0..self.count;
        }
        let offsets = self.lod_offsets.as_ref().expect("selected LOD has offsets");
        offsets[lod]..offsets[lod + 1]
    }

    /// Binds the mesh (slot 0, and its indices) and draws `instances`.
    pub(crate) fn draw(&self, pass: &mut wgpu::RenderPass, instances: std::ops::Range<u32>) {
        // (an empty mesh draws nothing; wgpu refuses a slice of its empty
        // buffer)
        if self.count == 0 || self.vbuf.size() == 0 {
            return;
        }
        pass.set_vertex_buffer(0, self.vbuf.slice(..));
        match &self.ibuf {
            Some(ib) => {
                pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                // WebGL2 lacks glDrawElementsInstancedBaseVertex; on wasm32 pooled
                // index buffers have `base_vertex` pre-added to each u32 index.
                let base_vertex = if cfg!(target_arch = "wasm32") { 0 } else { self.base_vertex as i32 };
                pass.draw_indexed(self.first_index..self.first_index + self.count, base_vertex, instances);
            }
            None => pass.draw(self.base_vertex..self.base_vertex + self.count, instances),
        }
    }

    /// [`Mesh::draw`], skipping the vertex and index buffer binds when the
    /// pass already has this mesh (`slot`) bound: `bound` holds the slot last
    /// bound in the pass (usize::MAX = unknown; reset it after binding any
    /// other vertex buffer 0 or index buffer). The draws are the same.
    pub(crate) fn draw_bound(&self, pass: &mut wgpu::RenderPass, instances: std::ops::Range<u32>, bound: &Bound) {
        self.draw_bound_range(pass, instances, 0..self.count, bound);
    }

    fn draw_bound_range(
        &self,
        pass: &mut wgpu::RenderPass,
        instances: std::ops::Range<u32>,
        corners: std::ops::Range<u32>,
        bound: &Bound,
    ) {
        if corners.is_empty() || self.vbuf.size() == 0 {
            return;
        }
        let mut b = bound.get();
        if b[0] != self.bind_key {
            pass.set_vertex_buffer(0, self.vbuf.slice(..));
            b[0] = self.bind_key;
        }
        match &self.ibuf {
            Some(ib) => {
                if b[1] != self.bind_key {
                    pass.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint32);
                    b[1] = self.bind_key;
                }
                bound.set(b);
                let base_vertex = if cfg!(target_arch = "wasm32") { 0 } else { self.base_vertex as i32 };
                pass.draw_indexed(self.first_index + corners.start..self.first_index + corners.end, base_vertex, instances);
            }
            None => {
                bound.set(b);
                pass.draw(self.base_vertex + corners.start..self.base_vertex + corners.end, instances);
            }
        }
    }

    /// The box (unit space) its vertices stay inside, for screen bounds:
    /// None when it isn't known to hold them (skinned meshes move theirs).
    pub(crate) fn screen_bounds(&self) -> Option<(Vec3, Vec3)> {
        if self.storage {
            return None;
        }
        self.bounds
    }

    /// Uploads a triangle list, using indices when they save work or make
    /// the mesh fit. A mesh that exceeds the device limit draws nothing.
    fn upload(device: &wgpu::Device, label: &str, verts: &[Vertex], usage: wgpu::BufferUsages, cull: Option<bool>) -> Mesh {
        Self::try_upload(device, label, verts, usage, cull).unwrap_or_else(|| {
            let max = device.limits().max_buffer_size;
            log::warn!(target: "roblox_editor::gpu", "{label}: {} corners cannot fit in the GPU's {max}-byte buffer limit; not drawn", verts.len());
            Self::upload(device, label, &[], usage, cull)
        })
    }

    fn try_upload(device: &wgpu::Device, label: &str, verts: &[Vertex], usage: wgpu::BufferUsages, cull: Option<bool>) -> Option<Mesh> {
        Self::try_upload_in(None, device, label, verts, usage, cull)
    }

    /// `upload` into the pool's slabs (own buffers when it doesn't fit one).
    fn upload_pooled(pool: &mut MeshPool, device: &wgpu::Device, label: &str, verts: &[Vertex], usage: wgpu::BufferUsages, cull: Option<bool>) -> Mesh {
        Self::try_upload_in(Some(pool), device, label, verts, usage, cull).unwrap_or_else(|| Self::upload(device, label, verts, usage, cull))
    }

    fn try_upload_in(pool: Option<&mut MeshPool>, device: &wgpu::Device, label: &str, verts: &[Vertex], usage: wgpu::BufferUsages, cull: Option<bool>) -> Option<Mesh> {
        use roblox_editor_core::vertex::indexed;
        let max = device.limits().max_buffer_size;
        let shared = if std::mem::size_of_val(verts) as u64 > max {
            let index_bytes = verts.len() as u64 * std::mem::size_of::<u32>() as u64;
            if index_bytes > max {
                return None;
            }
            Some(indexed(verts, (max / std::mem::size_of::<Vertex>() as u64) as usize)?)
        } else if verts.len() >= 48 {
            // Use indices for a mesh that already fits when they save at least 25% of its vertices.
            indexed(verts, verts.len() - verts.len().div_ceil(4))
        } else {
            None
        };
        let bounds = roblox_editor_core::vertex::bounds_of(verts.iter().map(|v| v.pos));
        Some(match shared {
            Some((unique, index)) => Self::place(pool, device, label, &unique, Some(index), bounds, usage, cull),
            None => Self::place(pool, device, label, verts, None, bounds, usage, cull),
        })
    }

    /// A mesh laid out on the asset workers (`vertex::Prepared`) into the
    /// pool: only copies here. None when it doesn't fit a buffer as laid out.
    fn upload_prepared(pool: &mut MeshPool, device: &wgpu::Device, label: &str, p: &roblox_editor_core::vertex::Prepared, usage: wgpu::BufferUsages) -> Option<Mesh> {
        let max = device.limits().max_buffer_size;
        match &p.indexed {
            Some((unique, index)) => {
                if std::mem::size_of_val(unique.as_slice()) as u64 > max || index.len() as u64 * 4 > max {
                    return None;
                }
                Some(Self::place(Some(pool), device, label, unique, Some(index.clone()), p.bounds, usage, None))
            }
            None if std::mem::size_of_val(p.corners.as_slice()) as u64 > max => None,
            None => Some(Self::place(Some(pool), device, label, &p.corners, None, p.bounds, usage, None)),
        }
    }

    /// Puts vertices (shared through `index`, or a corner list) into the
    /// pool's slabs, or buffers of their own when they don't fit one.
    #[allow(clippy::too_many_arguments)]
    fn place(pool: Option<&mut MeshPool>, device: &wgpu::Device, label: &str, vdata: &[Vertex], index: Option<Vec<u32>>, bounds: Option<(Vec3, Vec3)>, usage: wgpu::BufferUsages, cull: Option<bool>) -> Mesh {
        let vsize = std::mem::size_of::<Vertex>() as u64;
        // (into a slab: storage meshes, the skinning pass's, keep their own)
        if let Some(pool) = pool.filter(|_| !usage.contains(wgpu::BufferUsages::STORAGE)) {
            let vlen = vdata.len() as u64 * vsize;
            let ilen = index.as_ref().map_or(0, |i| i.len() as u64 * 4);
            if let Some(range) = pool.place(device, vlen, ilen) {
                let slab = range.slab.clone();
                let base_vertex = (range.v.0 / vsize) as u32;
                pool.pending.push((slab.clone(), 0, range.v.0, bytemuck::cast_slice(vdata).to_vec()));
                if let (Some(i), Some((at, _))) = (&index, range.i) {
                    if cfg!(target_arch = "wasm32") && base_vertex != 0 {
                        let shifted: Vec<u32> = i.iter().map(|&idx| idx + base_vertex).collect();
                        pool.pending.push((slab.clone(), 1, at, bytemuck::cast_slice(&shifted).to_vec()));
                    } else {
                        pool.pending.push((slab.clone(), 1, at, bytemuck::cast_slice(i).to_vec()));
                    }
                }
                let count = index.as_ref().map_or(vdata.len(), |i| i.len()) as u32;
                return Mesh {
                    vbuf: slab.vbuf.clone(),
                    base_vertex,
                    first_index: range.i.map_or(0, |i| (i.0 / 4) as u32),
                    bind_key: slab.id,
                    count,
                    lod_offsets: None,
                    high_quality_lods: 1,
                    fidelity: MeshFidelity::Precise,
                    ibuf: index.as_ref().map(|_| slab.ibuf.clone()),
                    remap: index.map(std::sync::Arc::from), pose_plan: None, pose: 0,
                    bounds,
                    cull,
                    storage: false,
                    occluder: None,
                    _pool_range: Some(std::sync::Arc::new(range)),
                };
            }
        }
        let (ibuf, remap, count) = match index {
            Some(index) => {
                let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytemuck::cast_slice(&index),
                    usage: wgpu::BufferUsages::INDEX,
                });
                let count = index.len() as u32;
                (Some(ibuf), Some(std::sync::Arc::from(index)), count)
            }
            None => (None, None, vdata.len() as u32),
        };
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::cast_slice(vdata),
            usage,
        });
        Mesh { vbuf, base_vertex: 0, first_index: 0, bind_key: fresh_bind_key(), _pool_range: None, count, lod_offsets: None, high_quality_lods: 1, fidelity: MeshFidelity::Precise, ibuf, remap, pose_plan: None, pose: 0, bounds, cull, storage: false, occluder: None }
    }

    /// `corners` (one vertex per corner, as uploaded) as this mesh's
    /// vertex buffer contents: as is for a list, through the corner map
    /// when indexed. None when corners that share a vertex now differ.
    fn contents<'a>(&self, corners: &'a [Vertex]) -> Option<std::borrow::Cow<'a, [Vertex]>> {
        let Some(remap) = &self.remap else {
            return Some(std::borrow::Cow::Borrowed(corners));
        };
        if remap.len() != corners.len() {
            return None;
        }
        let n = remap.iter().copied().max().map_or(0, |m| m as usize + 1);
        let mut out: Vec<Option<Vertex>> = vec![None; n];
        for (c, &at) in corners.iter().zip(remap.iter()) {
            match &out[at as usize] {
                Some(v) if bytemuck::bytes_of(v) != bytemuck::bytes_of(c) => return None,
                Some(_) => {}
                None => out[at as usize] = Some(*c),
            }
        }
        Some(std::borrow::Cow::Owned(out.into_iter().map(|v| v.unwrap_or_else(|| corners[0])).collect()))
    }

    /// Corners the mesh was built from (its triangle list length).
    fn corners(&self) -> u32 {
        self.remap.as_ref().map_or(self.count, |r| r.len() as u32)
    }
}

/// Builds a deduplicated `LineList` index buffer from a `TriangleList` index
/// slice for cross-platform wireframe rendering (WebGL2, WebGPU, and native).
fn build_wire_indices(tri_indices: &[u32], base_shift: u32) -> Vec<u32> {
    let tri_count = tri_indices.len() / 3;
    let mut seen: std::collections::HashSet<(u32, u32)> = std::collections::HashSet::with_capacity(tri_count * 2);
    let mut out = Vec::with_capacity(tri_count * 4);
    for tri in tri_indices.chunks_exact(3) {
        let a = tri[0].wrapping_add(base_shift);
        let b = tri[1].wrapping_add(base_shift);
        let c = tri[2].wrapping_add(base_shift);
        for (u, v) in [(a, b), (b, c), (c, a)] {
            if u == v {
                continue;
            }
            let key = if u < v { (u, v) } else { (v, u) };
            if seen.insert(key) {
                out.push(u);
                out.push(v);
            }
        }
    }
    out
}

/// Builds a sequential `LineList` index buffer (`0,1, 1,2, 2,0, ...`) for
/// non-indexed `TriangleList` vertex buffers (unindexed meshes and terrain).
fn build_seq_wire_indices(corners: u32, base_shift: u32) -> Vec<u32> {
    let tri_count = (corners / 3) as usize;
    let mut out = Vec::with_capacity(tri_count * 6);
    for t in 0..tri_count {
        let i = base_shift.wrapping_add((t as u32) * 3);
        out.extend_from_slice(&[i, i + 1, i + 1, i + 2, i + 2, i]);
    }
    out
}

#[cfg(test)]
mod wireframe_index_tests {
    use super::*;

    #[test]
    fn wire_indices_deduplicate_shared_edges_and_apply_base_shift() {
        // Two triangles forming a quad sharing diagonal (0, 2).
        let quad = [0u32, 1, 2, 2, 3, 0];
        let edges = build_wire_indices(&quad, 10);
        // 5 unique edges = 10 indices, all shifted by +10.
        assert_eq!(edges.len(), 10);
        assert!(edges.iter().all(|&i| (10..=13).contains(&i)));
        let seq = build_seq_wire_indices(6, 4);
        assert_eq!(seq, vec![4, 5, 5, 6, 6, 4, 7, 8, 8, 9, 9, 7]);
    }
}

type StaticRange = (Pass, (usize, usize), u32, u32, usize);

/// Only products of opaque depth can survive a colour change. Keep the
/// key with its target so resizing, switching MSAA, and detached cameras
/// never borrow another view's textures.
#[derive(Clone, Copy, PartialEq)]
struct StaticDepthKey {
    projection: [[f32; 4]; 4],
    camera: Vec3,
    ssao: [f32; 4],
    static_gen: u64,
    mesh_gen: u64,
}

#[derive(Default)]
struct DepthHistory {
    key: Option<StaticDepthKey>,
    ranges: Vec<StaticRange>,
    glass: bool,
    ao: bool,
}

impl DepthHistory {
    fn matches(&self, key: Option<StaticDepthKey>, ranges: &[StaticRange]) -> bool {
        key.is_some() && self.key == key && self.ranges == ranges
    }

    fn record(&mut self, key: Option<StaticDepthKey>, ranges: &[StaticRange], glass: bool, ao: bool) {
        self.key = key;
        self.glass = glass;
        self.ao = ao;
        self.ranges.clear();
        if key.is_some() {
            self.ranges.extend_from_slice(ranges);
        }
    }
}

struct Target {
    depth_history: DepthHistory,
    /// View stored with this target's colour and depth, and the history
    /// confidence actually used to draw it. A first draw seeds the next.
    reflection: Option<(surface_reflection::View, f32)>,
    reflection_bg: std::sync::OnceLock<wgpu::BindGroup>,
    wet: Option<Box<vf::planar::wet::Wet>>,
    samples: u32,
    size: [u32; 2],
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    /// The resolved scene in Studio's R10G10B10A2_UNORM sqrt encoding.
    hdr: wgpu::Texture,
    hdr_view: wgpu::TextureView,
    /// The opaque scene's colour, copied for the water / glass split pass.
    scene_copy: wgpu::Texture,
    /// With the count of the normals it holds (`WaterNormals::made`); from the first
    /// frame with water.
    water_bg: Option<(u32, wgpu::BindGroup)>,
    water_depth: wgpu::TextureView,
    // OpenGL cannot sample a depth texture attached to the current pass.
    gl_layer_depth: std::sync::OnceLock<wgpu::TextureView>,
    glass_bg: wgpu::BindGroup,
    glass_depth: wgpu::TextureView,
    /// SSAO at half resolution: the AO depth, the half-res RGBA8_UNORM encoded
    /// scene (Studio event 358), then (occlusion, depth) ping-ponged through
    /// the blurs; a bind group per pass (down, main, blur_x, blur_y, apply).
    ssao_depth_view: wgpu::TextureView,
    ssao_scene_half_view: wgpu::TextureView,
    ssao_views: [wgpu::TextureView; 2],
    ssao_bgs: [wgpu::BindGroup; 5],
    /// The tone-mapped image egui shows.
    display: wgpu::Texture,
    display_view: wgpu::TextureView,
    /// Auxiliary target textures (`msaa` if separate, `depth`, `water_depth`,
    /// `glass_depth`, `ssao_*`) kept so `BrowserWebGpu` can explicitly
    /// `.destroy()` them on resize instead of waiting on JS GC.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    owned_textures: Vec<wgpu::Texture>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for Target {
    fn drop(&mut self) {
        self.hdr.destroy();
        self.scene_copy.destroy();
        self.display.destroy();
        for t in &self.owned_textures {
            t.destroy();
        }
    }
}

struct ViewportPipelines {
    shader: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    part_layout: wgpu::PipelineLayout,
    terrain_layout: wgpu::PipelineLayout,
    ssao_pl: wgpu::PipelineLayout,
    samples: u32,
    bias_clamp: bool,
    depth_format: wgpu::TextureFormat,
    ao_format: wgpu::TextureFormat,
    water: crate::water::WaterPass,
    glass_resolve: std::sync::OnceLock<wgpu::RenderPipeline>,
    sky: wgpu::RenderPipeline,
    opaque: std::sync::OnceLock<wgpu::RenderPipeline>,
    opaque_two_sided: std::sync::OnceLock<wgpu::RenderPipeline>,
    opaque_low: Option<[[std::sync::OnceLock<wgpu::RenderPipeline>; 2]; 2]>,
    /// fs_part_enc specialised (shader.wgsl SPEC_*) for runs of untextured,
    /// non-glass/water/ForceField parts in a frame without a debug view:
    /// [cull back, two-sided]. Built eagerly when ROBLOX_EDITOR_SPEC_PIPELINE is set.
    opaque_plain: Option<[wgpu::RenderPipeline; 2]>,
    /// Whether plain opaque runs may use background-compiled `plain_spec`
    /// pipelines specialised to the frame's globals.
    plain_spec_enabled: bool,
    /// Depth-only opaque parts (fs_depth_prepass), [cull back, two-sided].
    depth_prepass: [std::sync::OnceLock<wgpu::RenderPipeline>; 2],
    glass_surface: [std::sync::OnceLock<wgpu::RenderPipeline>; 2],
    /// opaque_plain further specialised to a frame's globals (shader.wgsl
    /// SPEC_GLOBALS, render.rs spec_mask), made on a worker the first time a
    /// mask is seen (None while it compiles: opaque_plain draws meanwhile).
    #[cfg(not(target_arch = "wasm32"))]
    plain_spec: std::sync::Arc<std::sync::Mutex<HashMap<(u32, SpecPart), Option<[wgpu::RenderPipeline; 2]>>>>,
    /// The same in a browser (`browser_spec`), by mask, textured and two-sided.
    #[cfg(target_arch = "wasm32")]
    plain_spec: std::cell::RefCell<HashMap<(u32, bool, bool), (wgpu::RenderPipeline, crate::ahead::Ticket)>>,
    plain_src: (std::sync::Arc<String>, wgpu::PipelineLayout, wgpu::MultisampleState),
    /// Where a processor draws: the layouts of a layer with tiles (soft_layers.rs).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    soft: Option<(wgpu::BindGroupLayout, wgpu::PipelineLayout)>,
    transparent_culled: std::sync::OnceLock<wgpu::RenderPipeline>,
    /// See-through Neon (`plain_neon`), two-sided and culled.
    neon: [std::sync::OnceLock<(wgpu::RenderPipeline, crate::ahead::Ticket)>; 2],
    glass: std::sync::OnceLock<wgpu::RenderPipeline>,
    glass_culled: std::sync::OnceLock<wgpu::RenderPipeline>,
    layered_glass: [std::sync::OnceLock<wgpu::RenderPipeline>; 2],
    transparent: std::sync::OnceLock<wgpu::RenderPipeline>,
    decal_depth: std::sync::OnceLock<wgpu::RenderPipeline>,
    decal_depth_culled: std::sync::OnceLock<wgpu::RenderPipeline>,
    /// Decals and Textures (Studio's decal technique: on the face's own
    /// plane, winning its depth test by a depth bias): their opaque-texel
    /// depth [two-sided, cull back], and their colour [two-sided, cull back].
    decal_depth_biased: [std::sync::OnceLock<wgpu::RenderPipeline>; 2],
    decal_color: [std::sync::OnceLock<wgpu::RenderPipeline>; 2],
    /// Decals on parts opaque_low draws, lit as that face (shader.wgsl
    /// shade_decal_low): [no shadow map, shadow map].
    decal_low: Option<[std::sync::OnceLock<wgpu::RenderPipeline>; 2]>,
    lines: wgpu::RenderPipeline,
    ssao_layout: wgpu::BindGroupLayout,
    ssao_down: std::sync::OnceLock<wgpu::RenderPipeline>,
    ssao_main: std::sync::OnceLock<wgpu::RenderPipeline>,
    ssao_blur_x: std::sync::OnceLock<wgpu::RenderPipeline>,
    ssao_blur_y: std::sync::OnceLock<wgpu::RenderPipeline>,
    ssao_apply: std::sync::OnceLock<wgpu::RenderPipeline>,
    terrain: std::sync::OnceLock<wgpu::RenderPipeline>,
    terrain_low: Option<std::sync::OnceLock<wgpu::RenderPipeline>>,
    grass: std::sync::OnceLock<wgpu::RenderPipeline>,
    grass_low: Option<std::sync::OnceLock<wgpu::RenderPipeline>>,
    /// Linear HDR_FORMAT (Rgba16Float) pipelines for env probe capture and
    /// ViewportFrames (which need full alpha / linear radiance).
    linear_opaque: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_opaque_two_sided: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_cutout: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_cutout_two_sided: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_terrain: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_transparent: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_transparent_culled: std::sync::OnceLock<wgpu::RenderPipeline>,
    linear_decal_color: [std::sync::OnceLock<wgpu::RenderPipeline>; 2],
    part_wireframe: std::sync::OnceLock<wgpu::RenderPipeline>,
    terrain_wireframe: std::sync::OnceLock<wgpu::RenderPipeline>,
}

// Some OpenGL drivers lack the color-buffer-float extension that wgpu
// requires for 32-bit float render targets. These passes only read the
// channels they write, so the half-float equivalents need no shader changes.
fn post_float_formats(device: &wgpu::Device) -> (wgpu::TextureFormat, wgpu::TextureFormat) {
    use wgpu::TextureFormat::*;
    if cfg!(any(target_os = "android", target_os = "ios"))
        || device.adapter_info().backend == wgpu::Backend::Gl
    {
        (R16Float, Rg16Float)
    } else {
        (R32Float, Rg32Float)
    }
}

const PART_VERTEX_ATTRS: &[wgpu::VertexAttribute] =
    &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 8 => Float32x2, 12 => Float32x4, 11 => Float32x4, 14 => Snorm8x4];
const PART_INSTANCE_ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
    2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4,
    7 => Float32x4, 9 => Float32x4, 10 => Float32x4, 13 => Float32x4
];
const LINE_VERTEX_ATTRS: &[wgpu::VertexAttribute] =
    &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4];
const TERRAIN_VERTEX_ATTRS: &[wgpu::VertexAttribute] = &wgpu::vertex_attr_array![
    0 => Float32x3, 1 => Snorm8x4, 2 => Uint8x4, 3 => Uint8x4, 4 => Uint8x4, 5 => Float32x4
];

fn part_vertex_buffers() -> [Option<wgpu::VertexBufferLayout<'static>>; 2] {
    [
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: PART_VERTEX_ATTRS,
        }),
        Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<InstanceRaw>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: PART_INSTANCE_ATTRS,
        }),
    ]
}

fn terrain_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<roblox_editor_core::terrain::TerrainVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: TERRAIN_VERTEX_ATTRS,
    }
}

impl ViewportPipelines {
    #[allow(clippy::too_many_arguments)]
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bgl: &wgpu::BindGroupLayout,
        tex_layout: &wgpu::BindGroupLayout,
        glass_layout: &wgpu::BindGroupLayout,
        terrain_bgl: &wgpu::BindGroupLayout,
        samples: u32,
        reduced: bool,
        tight: bool,
        bias_clamp: bool,
        storage_lights: bool,
        full_mat: bool,
        probe_bgl: Option<&wgpu::BindGroupLayout>,
    ) -> Self {
        crate::with_shader_stack(|| crate::ahead::make(|| {
            Self::new_inner(
                device,
                queue,
                bgl,
                tex_layout,
                glass_layout,
                terrain_bgl,
                samples,
                reduced,
                tight,
                bias_clamp,
                storage_lights,
                full_mat,
                probe_bgl,
            )
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn new_inner(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bgl: &wgpu::BindGroupLayout,
        tex_layout: &wgpu::BindGroupLayout,
        glass_layout: &wgpu::BindGroupLayout,
        terrain_bgl: &wgpu::BindGroupLayout,
        samples: u32,
        reduced: bool,
        tight: bool,
        bias_clamp: bool,
        storage_lights: bool,
        full_mat: bool,
        probe_bgl: Option<&wgpu::BindGroupLayout>,
    ) -> Self {
        let source = shader_source_opt(reduced, tight, storage_lights, full_mat, probe_bgl.is_some(),
            surface_reflection::supported(&device.limits()))
            .replace("const VIEWPORT_SAMPLES: i32 = 4;", &format!("const VIEWPORT_SAMPLES: i32 = {samples};"));
        let spec_base = std::sync::Arc::new(crate::gpu_caps::shader_for(device, &if samples == 1 { single_sample_shader(source) } else { source }));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(if probe_bgl.is_some() { "viewport pixel probe" } else { "viewport color and depth" }),
            source: wgpu::ShaderSource::Wgsl(spec_base.as_str().into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("viewport"),
            bind_group_layouts: &[Some(bgl), Some(tex_layout)],
            immediate_size: 0,
        });
        let part_layout = if let Some(pb) = probe_bgl {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("parts with glass scene probe"),
                bind_group_layouts: &[Some(bgl), Some(tex_layout), Some(glass_layout), Some(pb)],
                immediate_size: 0,
            })
        } else {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("parts with glass scene"),
                bind_group_layouts: &[Some(bgl), Some(tex_layout), Some(glass_layout)],
                immediate_size: 0,
            })
        };
        let terrain_layout = if let Some(pb) = probe_bgl {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("terrain probe"),
                bind_group_layouts: &[Some(bgl), Some(terrain_bgl), Some(glass_layout), Some(pb)],
                immediate_size: 0,
            })
        } else {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("terrain"),
                bind_group_layouts: &[Some(bgl), Some(terrain_bgl), Some(glass_layout)],
                immediate_size: 0,
            })
        };
        let ssao_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("ssao"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: crate::gpu_caps::depth_sample_type(device),
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: samples > 1,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let ssao_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ssao"),
            bind_group_layouts: &[Some(&bgl), Some(&ssao_layout)],
            immediate_size: 0,
        });
        let ms = wgpu::MultisampleState {
            count: samples,
            mask: !0,
            alpha_to_coverage_enabled: false,
        };
        let (depth_format, ao_format) = post_float_formats(device);

        // The debug views stay compiled in: without them ANV fuses some of
        // the lighting's shared products differently (one test-place pixel's
        // green rounded a step lower, deterministically); with them every
        // pixel is the generic program's. (ROBLOX_EDITOR_SPEC_KEEP=t,k keeps
        // those paths too: a diagnostic.)
        let keep = std::env::var("ROBLOX_EDITOR_SPEC_KEEP").unwrap_or_default();
        let flag = |c: char| if keep.contains(c) { 1.0 } else { 0.0 };
        let plain = [("SPEC_TEXTURED", flag('t')), ("SPEC_SPECIAL_KINDS", flag('k')), ("SPEC_DEBUG_VIEWS", 1.0)];
        // Eager opaque_plain when ROBLOX_EDITOR_SPEC_PIPELINE is explicitly set;
        // otherwise desktop non-ANV/non-GL viewports compile `plain_spec`
        // lazily on a worker thread via `spec_for` (zero startup stall).
        let plain_spec_enabled = probe_bgl.is_none() && spec_pipelines_for(device);
        let opaque_plain = (probe_bgl.is_none() && spec_pipelines_forced()).then(|| {
            let src = (std::sync::Arc::new(spec_source(&spec_base, plain[0].1 > 0.5, plain[1].1 > 0.5, false, None)), part_layout.clone(), ms);
            [Some(wgpu::Face::Back), None].map(|cull| spec_part_pipeline(device, &src, cull, SpecPart::Plain))
        });

        let soft = (plain_spec_enabled && device.adapter_info().device_type == wgpu::DeviceType::Cpu).then(|| {
            let tiles = crate::soft_layers::layout(device);
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("parts with soft layers"),
                bind_group_layouts: &[Some(bgl), Some(tex_layout), Some(glass_layout), Some(&tiles)],
                immediate_size: 0,
            });
            (tiles, layout)
        });

        let water = crate::water::WaterPass::new(
            device,
            bgl,
            tex_layout,
            probe_bgl,
            SCENE_FORMAT,
            samples,
        );

        let line_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<LineVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: LINE_VERTEX_ATTRS,
        };
        use wgpu::CompareFunction as C;
        use wgpu::PrimitiveTopology as T;
        // The sky also writes to probe group 3. Vulkan can reuse that binding
        // across part and sky draws only if groups 0 through 2 match as well.
        let sky = Self::build_fmt(
            device,
            &shader,
            if probe_bgl.is_some() { &part_layout } else { &layout },
            &part_layout,
            ms,
            "sky",
            "vs_sky",
            "fs_sky",
            &[],
            T::TriangleList,
            None,
            false,
            C::Equal,
            None,
            &[],
            Default::default(),
            SCENE_FORMAT,
        );
        let lines = Self::build_fmt(
            device,
            &shader,
            &layout,
            &part_layout,
            ms,
            "lines",
            "vs_line",
            "fs_line",
            &[Some(line_layout)],
            T::LineList,
            None,
            false,
            C::GreaterEqual,
            Some(wgpu::BlendState::ALPHA_BLENDING),
            &[],
            Default::default(),
            SCENE_FORMAT,
        );

        Self {
            shader,
            layout,
            part_layout: part_layout.clone(),
            terrain_layout,
            ssao_pl,
            samples,
            bias_clamp,
            depth_format,
            ao_format,
            water,
            glass_resolve: std::sync::OnceLock::new(),
            sky,
            opaque: std::sync::OnceLock::new(),
            opaque_two_sided: std::sync::OnceLock::new(),
            opaque_low: (samples == 1).then(|| std::array::from_fn(|_| std::array::from_fn(|_| std::sync::OnceLock::new()))),
            opaque_plain,
            plain_spec_enabled,
            depth_prepass: std::array::from_fn(|_| std::sync::OnceLock::new()),
            glass_surface: std::array::from_fn(|_| std::sync::OnceLock::new()),
            plain_spec: Default::default(),
            plain_src: (spec_base, part_layout, ms),
            soft,
            transparent_culled: std::sync::OnceLock::new(),
            neon: Default::default(),
            glass: std::sync::OnceLock::new(),
            glass_culled: std::sync::OnceLock::new(),
            layered_glass: Default::default(),
            transparent: std::sync::OnceLock::new(),
            decal_depth: std::sync::OnceLock::new(),
            decal_depth_culled: std::sync::OnceLock::new(),
            decal_depth_biased: std::array::from_fn(|_| std::sync::OnceLock::new()),
            decal_color: std::array::from_fn(|_| std::sync::OnceLock::new()),
            decal_low: (samples == 1).then(|| std::array::from_fn(|_| std::sync::OnceLock::new())),
            lines,
            ssao_layout,
            ssao_down: std::sync::OnceLock::new(),
            ssao_main: std::sync::OnceLock::new(),
            ssao_blur_x: std::sync::OnceLock::new(),
            ssao_blur_y: std::sync::OnceLock::new(),
            ssao_apply: std::sync::OnceLock::new(),
            terrain: std::sync::OnceLock::new(),
            terrain_low: (samples == 1).then(std::sync::OnceLock::new),
            grass: std::sync::OnceLock::new(),
            grass_low: (samples == 1).then(std::sync::OnceLock::new),
            linear_opaque: std::sync::OnceLock::new(),
            linear_opaque_two_sided: std::sync::OnceLock::new(),
            linear_cutout: std::sync::OnceLock::new(),
            linear_cutout_two_sided: std::sync::OnceLock::new(),
            linear_terrain: std::sync::OnceLock::new(),
            linear_transparent: std::sync::OnceLock::new(),
            linear_transparent_culled: std::sync::OnceLock::new(),
            linear_decal_color: std::array::from_fn(|_| std::sync::OnceLock::new()),
            part_wireframe: std::sync::OnceLock::new(),
            terrain_wireframe: std::sync::OnceLock::new(),
        }
    }

    fn ms(&self) -> wgpu::MultisampleState {
        wgpu::MultisampleState {
            count: self.samples,
            mask: !0,
            alpha_to_coverage_enabled: false,
        }
    }

    // Decals and Textures lie on their face's own plane and win its
    // depth test by Studio's decal depth bias: its decal technique's
    // RasterizerState carries depthBias 16 (MaterialGenerator::
    // createDecalMaterial), which its Metal device sets as
    // setDepthBias:16 slopeScale:16/32 clamp:16·2^-19 and its GL device
    // as glPolygonOffset(16/32, 16); with reversed Z that is toward the
    // camera. Being relative to the depth's own precision, it holds at any
    // distance and grazing angle, where a fixed lift off the face did not.
    fn decal_bias(&self) -> wgpu::DepthBiasState {
        let units = roblox_editor_core::mech::DECAL_DEPTH_BIAS;
        wgpu::DepthBiasState {
            constant: units,
            slope_scale: units as f32 * roblox_editor_core::mech::DEPTH_BIAS_SLOPE_PER_UNIT,
            clamp: if self.bias_clamp { units as f32 * roblox_editor_core::mech::DEPTH_BIAS_CLAMP_PER_UNIT } else { 0.0 },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_fmt(
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        layout: &wgpu::PipelineLayout,
        part_layout: &wgpu::PipelineLayout,
        ms: wgpu::MultisampleState,
        label: &str,
        vs: &str,
        fs: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_compare: wgpu::CompareFunction,
        blend: Option<wgpu::BlendState>,
        constants: &[(&str, f64)],
        bias: wgpu::DepthBiasState,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        crate::with_shader_stack(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(if fs.starts_with("fs_part") || fs.starts_with("fs_decal") { part_layout } else { layout }),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(vs),
                compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
                buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology,
                cull_mode: cull,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(depth_write),
                depth_compare: Some(depth_compare),
                stencil: Default::default(),
                bias,
            }),
            multisample: ms,
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(fs),
                compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend,
                    write_mask: if fs == "fs_decal_depth" || fs == "fs_depth_prepass" { wgpu::ColorWrites::empty() } else { wgpu::ColorWrites::ALL },
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn make_c(
        &self,
        device: &wgpu::Device,
        label: &str,
        vs: &str,
        fs: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_compare: wgpu::CompareFunction,
        blend: Option<wgpu::BlendState>,
        constants: &[(&str, f64)],
        bias: wgpu::DepthBiasState,
    ) -> wgpu::RenderPipeline {
        Self::build_fmt(
            device, &self.shader, &self.layout, &self.part_layout, self.ms(),
            label, vs, fs, buffers, topology, cull, depth_write, depth_compare,
            blend, constants, bias, SCENE_FORMAT,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn make(
        &self,
        device: &wgpu::Device,
        label: &str,
        vs: &str,
        fs: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_compare: wgpu::CompareFunction,
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        self.make_c(device, label, vs, fs, buffers, topology, cull, depth_write, depth_compare, blend, &[], Default::default())
    }

    #[allow(clippy::too_many_arguments)]
    fn make_linear(
        &self,
        device: &wgpu::Device,
        label: &str,
        vs: &str,
        fs: &str,
        buffers: &[Option<wgpu::VertexBufferLayout>],
        topology: wgpu::PrimitiveTopology,
        cull: Option<wgpu::Face>,
        depth_write: bool,
        depth_compare: wgpu::CompareFunction,
        blend: Option<wgpu::BlendState>,
        bias: wgpu::DepthBiasState,
    ) -> wgpu::RenderPipeline {
        Self::build_fmt(
            device, &self.shader, &self.layout, &self.part_layout, self.ms(),
            label, vs, fs, buffers, topology, cull, depth_write, depth_compare,
            blend, &[], bias, HDR_FORMAT,
        )
    }

    fn make_cutout(&self, device: &wgpu::Device, label: &str, cull: Option<wgpu::Face>) -> wgpu::RenderPipeline {
        let fs = if self.samples > 1 { "fs_part_cutout" } else { "fs_part_cutout_test" };
        let buffers = part_vertex_buffers();
        crate::with_shader_stack(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&self.part_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_part"),
                compilation_options: Default::default(),
                buffers: &buffers,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: cull,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: self.samples,
                mask: !0,
                alpha_to_coverage_enabled: self.samples > 1,
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        }))
    }

    fn build_terrain_pipeline(
        &self,
        device: &wgpu::Device,
        label: &str,
        fs: &str,
        format: wgpu::TextureFormat,
        constants: &[(&str, f64)],
    ) -> wgpu::RenderPipeline {
        crate::with_shader_stack(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&self.terrain_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_terrain"),
                // vs_terrain does not reference override TERRAIN_LOW; passing
                // an unreferenced override constant to a vertex stage fails
                // strict WebGPU pipeline validation (WebKit / iOS Safari).
                compilation_options: Default::default(),
                buffers: &[Some(terrain_vertex_layout())],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: self.ms(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(fs),
                compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        }))
    }

    fn build_grass_pipeline(&self, device: &wgpu::Device, constants: &[(&str, f64)]) -> wgpu::RenderPipeline {
        crate::with_shader_stack(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(if constants.is_empty() { "grass" } else { "grass-low" }),
            layout: Some(&self.terrain_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_grass"),
                compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
                buffers: &[Some(terrain_vertex_layout())],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: self.ms(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_grass"),
                compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
                targets: &[Some(wgpu::ColorTargetState {
                    format: SCENE_FORMAT,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        }))
    }

    fn build_ssao_pipe_targets(
        &self,
        device: &wgpu::Device,
        label: &str,
        fs: &str,
        targets: &[Option<wgpu::ColorTargetState>],
    ) -> wgpu::RenderPipeline {
        crate::with_shader_stack(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&self.ssao_pl),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_post"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets,
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        }))
    }

    fn build_ssao_pipe(
        &self,
        device: &wgpu::Device,
        label: &str,
        fs: &str,
        format: wgpu::TextureFormat,
        blend: Option<wgpu::BlendState>,
    ) -> wgpu::RenderPipeline {
        self.build_ssao_pipe_targets(device, label, fs, &[Some(wgpu::ColorTargetState {
            format,
            blend,
            write_mask: wgpu::ColorWrites::ALL,
        })])
    }

    fn uses_terrain(&self) -> bool {
        self.terrain.get().or(self.terrain_low.as_ref().and_then(|low| low.get())).is_some()
    }

    fn uses_grass(&self) -> bool {
        self.grass.get().or(self.grass_low.as_ref().and_then(|low| low.get())).is_some()
    }

    fn has_opaque_low(&self) -> bool {
        self.opaque_low.is_some()
    }

    fn opaque(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.opaque.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "parts", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, Some(wgpu::Face::Back), true, wgpu::CompareFunction::Greater, None)
        }))
    }

    fn opaque_two_sided(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.opaque_two_sided.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "parts-two-sided", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, None, true, wgpu::CompareFunction::Greater, None)
        }))
    }

    fn opaque_low(&self, device: &wgpu::Device, shadowed: usize, two_sided: usize) -> Option<&wgpu::RenderPipeline> {
        let slots = self.opaque_low.as_ref()?;
        Some(slots[shadowed][two_sided].get_or_init(|| crate::ahead::soft(|| {
            let entry = if shadowed == 0 { "fs_part_opaque_low" } else { "fs_part_opaque_shadowed" };
            let cull = if two_sided == 0 { Some(wgpu::Face::Back) } else { None };
            let buffers = part_vertex_buffers();
            self.make(device, entry, "vs_part_opaque_low", entry, &buffers, wgpu::PrimitiveTopology::TriangleList, cull, true, wgpu::CompareFunction::Greater, None)
        })))
    }

    // Depth prepass: a small share farther than the surface (reversed Z), so
    // the opaque draws' own Greater test still passes for the nearest surface
    // and picks it exactly as without the prepass. The vertex shader moves it:
    // what a pipeline's constant bias does to a large triangle differs between
    // GPUs, and some left black bands on the ground.
    fn depth_prepass(&self, device: &wgpu::Device, two_sided: usize) -> &wgpu::RenderPipeline {
        self.depth_prepass[two_sided].get_or_init(|| crate::ahead::soft(|| {
            let cull = if two_sided == 0 { Some(wgpu::Face::Back) } else { None };
            let buffers = part_vertex_buffers();
            self.make_c(
                device, "depth prepass", "vs_depth_prepass", "fs_depth_prepass", &buffers,
                wgpu::PrimitiveTopology::TriangleList, cull, true, wgpu::CompareFunction::Greater, None, &[],
                Default::default(),
            )
        }))
    }

    /// The glass parts' own depth, for the passes that read it.
    fn glass_surface(&self, device: &wgpu::Device, two_sided: usize) -> &wgpu::RenderPipeline {
        self.glass_surface[two_sided].get_or_init(|| crate::ahead::soft(|| {
            let cull = if two_sided == 0 { Some(wgpu::Face::Back) } else { None };
            self.make(device, "glass surface depth", "vs_part", "fs_depth_prepass", &part_vertex_buffers(),
                wgpu::PrimitiveTopology::TriangleList, cull, true, wgpu::CompareFunction::Greater, None)
        }))
    }

    fn transparent(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.transparent.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "parts-transparent", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, None, false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING))
        }))
    }

    // See-through built-in shapes show their front faces only, as in
    // Studio (round 19: from inside a translucent part it draws nothing).
    fn transparent_culled(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.transparent_culled.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "parts-transparent-culled", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, Some(wgpu::Face::Back), false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING))
        }))
    }

    /// The see-through pipeline of `plain_neon` parts; the general one until it is compiled.
    fn neon(&self, device: &wgpu::Device, culled: bool) -> &wgpu::RenderPipeline {
        let (pipeline, asked) = self.neon[usize::from(culled)].get_or_init(|| {
            let cull = culled.then_some(wgpu::Face::Back);
            let pipeline = crate::ahead::make(|| {
                self.make(device, "parts-neon", "vs_part", "fs_part_neon", &part_vertex_buffers(), wgpu::PrimitiveTopology::TriangleList, cull, false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING))
            });
            (pipeline, crate::ahead::asked())
        });
        match (asked.ready(), culled) {
            (true, _) => pipeline,
            (false, true) => self.transparent_culled(device),
            (false, false) => self.transparent(device),
        }
    }

    // GlassTransparentFS already composites the opaque scene. Replace RGB
    // and preserve its energy-derived alpha; ordinary transparents remain
    // premultiplied One / OneMinusSrcAlpha.
    fn glass(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.glass.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "glass-composite", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, None, false, wgpu::CompareFunction::Greater, None)
        }))
    }

    fn glass_culled(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.glass_culled.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "glass-composite-culled", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, Some(wgpu::Face::Back), false, wgpu::CompareFunction::Greater, None)
        }))
    }

    // All refractors sample the opaque scene. Their colour replacements
    // compete per sample rather than by the distance to each object's centre.
    fn layered_glass(&self, device: &wgpu::Device, cull: bool) -> &wgpu::RenderPipeline {
        self.layered_glass[usize::from(cull)].get_or_init(|| crate::ahead::soft(|| {
            self.make(device, "layered glass", "vs_part", "fs_part_enc", &part_vertex_buffers(),
                wgpu::PrimitiveTopology::TriangleList, cull.then_some(wgpu::Face::Back), true,
                wgpu::CompareFunction::Greater, None)
        }))
    }

    fn glass_resolve(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.glass_resolve.get_or_init(|| crate::ahead::soft(|| self.build_ssao_pipe(device, "glass depth", "fs_glass_depth", self.depth_format, None)))
    }

    fn decal_depth(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.decal_depth.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "decal opaque texel depth", "vs_part", "fs_decal_depth", &buffers, wgpu::PrimitiveTopology::TriangleList, None, true, wgpu::CompareFunction::Greater, None)
        }))
    }

    fn decal_depth_culled(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.decal_depth_culled.get_or_init(|| crate::ahead::soft(|| {
            let buffers = part_vertex_buffers();
            self.make(device, "decal opaque texel depth culled", "vs_part", "fs_decal_depth", &buffers, wgpu::PrimitiveTopology::TriangleList, Some(wgpu::Face::Back), true, wgpu::CompareFunction::Greater, None)
        }))
    }

    fn decal_depth_biased(&self, device: &wgpu::Device, cull_back: usize) -> &wgpu::RenderPipeline {
        self.decal_depth_biased[cull_back].get_or_init(|| crate::ahead::soft(|| {
            let cull = if cull_back == 0 { None } else { Some(wgpu::Face::Back) };
            let buffers = part_vertex_buffers();
            self.make_c(device, "decal opaque texel depth (biased)", "vs_part", "fs_decal_depth", &buffers, wgpu::PrimitiveTopology::TriangleList, cull, true, wgpu::CompareFunction::Greater, None, &[], self.decal_bias())
        }))
    }

    fn decal_color(&self, device: &wgpu::Device, cull_back: usize) -> &wgpu::RenderPipeline {
        self.decal_color[cull_back].get_or_init(|| crate::ahead::soft(|| {
            let cull = if cull_back == 0 { None } else { Some(wgpu::Face::Back) };
            let buffers = part_vertex_buffers();
            self.make_c(device, "decal colour", "vs_part", "fs_part_enc", &buffers, wgpu::PrimitiveTopology::TriangleList, cull, false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), &[], self.decal_bias())
        }))
    }

    fn decal_low(&self, device: &wgpu::Device, shadowed: usize) -> Option<&wgpu::RenderPipeline> {
        let slots = self.decal_low.as_ref()?;
        Some(slots[shadowed].get_or_init(|| crate::ahead::soft(|| {
            let fs = if shadowed == 0 { "fs_decal_low_enc" } else { "fs_decal_low_shadowed_enc" };
            let buffers = part_vertex_buffers();
            self.make_c(device, fs, "vs_decal_low", fs, &buffers, wgpu::PrimitiveTopology::TriangleList, None, false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), &[], self.decal_bias())
        })))
    }

    fn water_pipeline(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        let buffers = part_vertex_buffers();
        crate::with_shader_stack(|| crate::ahead::soft(|| self.water.pipeline(device, &self.shader, &buffers)))
    }

    fn terrain(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.terrain.get_or_init(|| crate::ahead::soft(|| self.build_terrain_pipeline(device, "terrain", "fs_terrain_enc", SCENE_FORMAT, &[])))
    }

    fn terrain_low(&self, device: &wgpu::Device) -> Option<&wgpu::RenderPipeline> {
        self.terrain_low.as_ref().map(|slot| slot.get_or_init(|| crate::ahead::soft(|| self.build_terrain_pipeline(device, "terrain-low", "fs_terrain_enc", SCENE_FORMAT, &[("TERRAIN_LOW", 1.0)]))))
    }

    fn grass(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.grass.get_or_init(|| crate::ahead::soft(|| self.build_grass_pipeline(device, &[])))
    }

    fn grass_low(&self, device: &wgpu::Device) -> Option<&wgpu::RenderPipeline> {
        self.grass_low.as_ref().map(|slot| slot.get_or_init(|| crate::ahead::soft(|| self.build_grass_pipeline(device, &[("TERRAIN_LOW", 1.0)]))))
    }

    fn part_wireframe(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.part_wireframe.get_or_init(|| {
            let buffers = part_vertex_buffers();
            self.make(
                device,
                "parts-wireframe",
                "vs_part_wireframe",
                "fs_wireframe",
                &buffers,
                wgpu::PrimitiveTopology::LineList,
                None,
                true,
                wgpu::CompareFunction::GreaterEqual,
                Some(wgpu::BlendState::ALPHA_BLENDING),
            )
        })
    }

    fn terrain_wireframe(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.terrain_wireframe.get_or_init(|| {
            crate::with_shader_stack(|| {
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("terrain-wireframe"),
                    layout: Some(&self.terrain_layout),
                    vertex: wgpu::VertexState {
                        module: &self.shader,
                        entry_point: Some("vs_terrain_wireframe"),
                        compilation_options: Default::default(),
                        buffers: &[Some(terrain_vertex_layout())],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::LineList,
                        cull_mode: None,
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: DEPTH_FORMAT,
                        depth_write_enabled: Some(true),
                        depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: self.ms(),
                    fragment: Some(wgpu::FragmentState {
                        module: &self.shader,
                        entry_point: Some("fs_wireframe"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: SCENE_FORMAT,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: crate::pipeline_cache::current(),
                })
            })
        })
    }

    fn prepare_ao(&self, device: &wgpu::Device) {
        self.ssao_down(device);
        self.ssao_main(device);
        self.ssao_blur_x(device);
        self.ssao_blur_y(device);
        self.ssao_apply(device);
    }

    fn ssao_down(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.ssao_down.get_or_init(|| crate::ahead::soft(|| self.build_ssao_pipe_targets(device, "ssao depth", "fs_ssao_down", &[
            Some(wgpu::ColorTargetState { format: self.depth_format, blend: None, write_mask: wgpu::ColorWrites::ALL }),
            Some(wgpu::ColorTargetState { format: wgpu::TextureFormat::Rgba8Unorm, blend: None, write_mask: wgpu::ColorWrites::ALL }),
        ])))
    }

    fn ssao_main(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.ssao_main.get_or_init(|| crate::ahead::soft(|| self.build_ssao_pipe(device, "ssao", "fs_ssao", self.ao_format, None)))
    }

    fn ssao_blur_x(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.ssao_blur_x.get_or_init(|| crate::ahead::soft(|| self.build_ssao_pipe(device, "ssao blur across", "fs_ssao_blur_x", self.ao_format, None)))
    }

    fn ssao_blur_y(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.ssao_blur_y.get_or_init(|| crate::ahead::soft(|| self.build_ssao_pipe(device, "ssao blur down", "fs_ssao_blur_y", self.ao_format, None)))
    }

    // SSAOApply: the sqrt-encoded scene × the occlusion.
    fn ssao_apply(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.ssao_apply.get_or_init(|| crate::ahead::soft(|| self.build_ssao_pipe(
            device,
            "ssao apply",
            "fs_ssao_apply",
            SCENE_FORMAT,
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::Src,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            }),
        )))
    }

    pub(crate) fn linear_opaque(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_opaque.get_or_init(|| crate::ahead::make(|| {
            let buffers = part_vertex_buffers();
            self.make_linear(device, "parts-linear", "vs_part", "fs_part", &buffers, wgpu::PrimitiveTopology::TriangleList, Some(wgpu::Face::Back), true, wgpu::CompareFunction::Greater, None, Default::default())
        }))
    }

    pub(crate) fn linear_opaque_two_sided(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_opaque_two_sided.get_or_init(|| crate::ahead::make(|| {
            let buffers = part_vertex_buffers();
            self.make_linear(device, "parts-linear-two-sided", "vs_part", "fs_part", &buffers, wgpu::PrimitiveTopology::TriangleList, None, true, wgpu::CompareFunction::Greater, None, Default::default())
        }))
    }

    pub(crate) fn linear_cutout(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_cutout.get_or_init(|| self.make_cutout(device, "parts-cutout", Some(wgpu::Face::Back)))
    }

    pub(crate) fn linear_cutout_two_sided(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_cutout_two_sided.get_or_init(|| self.make_cutout(device, "parts-cutout-two-sided", None))
    }

    pub(crate) fn linear_terrain(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_terrain.get_or_init(|| self.build_terrain_pipeline(device, "terrain-linear", "fs_terrain", HDR_FORMAT, &[]))
    }

    pub(crate) fn linear_transparent(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_transparent.get_or_init(|| crate::ahead::make(|| {
            let buffers = part_vertex_buffers();
            self.make_linear(device, "parts-transparent-linear", "vs_part", "fs_part", &buffers, wgpu::PrimitiveTopology::TriangleList, None, false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), Default::default())
        }))
    }

    pub(crate) fn linear_transparent_culled(&self, device: &wgpu::Device) -> &wgpu::RenderPipeline {
        self.linear_transparent_culled.get_or_init(|| crate::ahead::make(|| {
            let buffers = part_vertex_buffers();
            self.make_linear(device, "parts-transparent-culled-linear", "vs_part", "fs_part", &buffers, wgpu::PrimitiveTopology::TriangleList, Some(wgpu::Face::Back), false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), Default::default())
        }))
    }

    pub(crate) fn linear_decal_color(&self, device: &wgpu::Device, cull_back: usize) -> &wgpu::RenderPipeline {
        self.linear_decal_color[cull_back].get_or_init(|| crate::ahead::make(|| {
            let cull = if cull_back == 0 { None } else { Some(wgpu::Face::Back) };
            let buffers = part_vertex_buffers();
            self.make_linear(device, "decal colour linear", "vs_part", "fs_part", &buffers, wgpu::PrimitiveTopology::TriangleList, cull, false, wgpu::CompareFunction::GreaterEqual, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING), self.decal_bias())
        }))
    }

    /// Eagerly compiles all optional pipelines. Called on the desktop
    /// background prebuild thread (`roblox-editor-pipelines`) so multi-threaded
    /// native backends pay zero mid-session shader compilation hitches while
    /// WebGL2 / single-context / wasm32 backends compile only pipelines that
    /// are actually drawn.
    fn warm_all(&self, device: &wgpu::Device) {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return;
        }
        let _ = self.opaque(device);
        let _ = self.opaque_two_sided(device);
        for s in 0..2 {
            for t in 0..2 {
                let _ = self.opaque_low(device, s, t);
            }
        }
        for t in 0..2 {
            let _ = self.depth_prepass(device, t);
        }
        let _ = self.transparent(device);
        let _ = self.transparent_culled(device);
        for culled in [false, true] {
            let _ = self.neon(device, culled);
        }
        let _ = self.glass(device);
        let _ = self.glass_culled(device);
        let _ = self.glass_resolve(device);
        let _ = self.decal_depth(device);
        let _ = self.decal_depth_culled(device);
        for c in 0..2 {
            let _ = self.decal_depth_biased(device, c);
            let _ = self.decal_color(device, c);
            let _ = self.decal_low(device, c);
            let _ = self.linear_decal_color(device, c);
        }
        let _ = self.water_pipeline(device);
        let _ = self.terrain(device);
        let _ = self.terrain_low(device);
        let _ = self.grass(device);
        let _ = self.grass_low(device);
        let _ = self.ssao_down(device);
        let _ = self.ssao_main(device);
        let _ = self.ssao_blur_x(device);
        let _ = self.ssao_blur_y(device);
        let _ = self.ssao_apply(device);
        let _ = self.linear_opaque(device);
        let _ = self.linear_opaque_two_sided(device);
        let _ = self.linear_cutout(device);
        let _ = self.linear_cutout_two_sided(device);
        let _ = self.linear_terrain(device);
        let _ = self.linear_transparent(device);
        let _ = self.linear_transparent_culled(device);
    }
}

/// ROBLOX_EDITOR_SPEC_PIPELINE: force eager specialised fs_part pipelines even on
/// adapters where they are skipped by default.
fn spec_pipelines_forced() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_SPEC_PIPELINE").is_some())
}

/// Whether plain opaque runs should use specialised fs_part pipelines
/// (shader.wgsl SPEC_*). On by default on desktop non-GL backends except
/// Intel Mesa ANV (where FMA fusion rounds one test-place pixel by 1/255),
/// and in browsers except on phones.
/// ROBLOX_EDITOR_NO_SPEC_PIPELINE disables; ROBLOX_EDITOR_SPEC_PIPELINE forces on.
fn spec_pipelines_for(device: &wgpu::Device) -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *OFF.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NO_SPEC_PIPELINE").is_some()) {
        return false;
    }
    if spec_pipelines_forced() {
        return true;
    }
    let info = device.adapter_info();
    // (a browser compiles beside the picture, on OpenGL too: ahead.rs)
    if cfg!(target_arch = "wasm32") {
        return !crate::gpu_caps::is_mobile_gpu_renderer(&info.name, "") && !crate::gpu_caps::is_low_vram_global();
    }
    if cfg!(any(target_os = "ios", target_os = "android")) || crate::gpu_caps::single_context_backend(device) {
        return false;
    }
    let is_intel_anv = info.backend == wgpu::Backend::Vulkan
        && (info.vendor == 0x8086 || info.driver.contains("Intel"));
    // Compiling extra SPEC_MASK variants can exhaust the remaining GPU
    // budget on a busy Vulkan device. The general shader draws these parts.
    !is_intel_anv && !(info.backend == wgpu::Backend::Vulkan && crate::gpu_caps::is_low_vram_global())
}

fn highlight_pass(device: &wgpu::Device, samples: u32) -> crate::highlight::HighlightPass {
    crate::with_shader_stack(|| {
        crate::ahead::soft(|| crate::highlight::HighlightPass::new(device, DISPLAY_FORMAT, DEPTH_FORMAT, samples, std::mem::size_of::<Vertex>() as u64))
    })
}

fn forcefield_pass(rs: &egui_wgpu::RenderState, samples: u32) -> crate::forcefield::ForceFieldPass {
    crate::with_shader_stack(|| crate::ahead::soft(|| crate::forcefield::ForceFieldPass::new(&rs.device, &rs.queue, SCENE_FORMAT, samples)))
}

/// The frame-wide conditions fs_part branches on (shader.wgsl SPEC_MASK).
fn spec_mask(g: &Globals) -> u32 {
    spec_mask_at_detail(g, g.perf[0])
}

fn spec_mask_at_detail(g: &Globals, detail: f32) -> u32 {
    u32::from(detail < 0.5)
        | u32::from(detail < 1.5) << 1
        | u32::from(g.perf[3] > 0.5) << 2
        | u32::from(g.lamp1[3] > 1.5) << 3
        | u32::from(g.sun_color[3] > 0.5) << 4
}

/// An opaque part pipeline over fs_part with `constants` (the opaque
/// pipelines' state: depth write, Greater, no blend).
/// The viewport shader with part_shade's specialisation constants set
/// (shader.wgsl SPEC_*; the debug views always kept, see ViewportPipelines).
fn spec_source(base: &str, textured: bool, special_kinds: bool, see_through: bool, mask: Option<u32>) -> String {
    let mut s = base
        .replace("const SPEC_TEXTURED: bool = true;", &format!("const SPEC_TEXTURED: bool = {textured};"))
        .replace("const SPEC_SPECIAL_KINDS: bool = true;", &format!("const SPEC_SPECIAL_KINDS: bool = {special_kinds};"))
        .replace("const SPEC_SEE_THROUGH: bool = false;", &format!("const SPEC_SEE_THROUGH: bool = {see_through};"));
    if let Some(m) = mask {
        s = s
            .replace("const SPEC_GLOBALS: bool = false;", "const SPEC_GLOBALS: bool = true;")
            .replace("const SPEC_MASK: u32 = 0u;", &format!("const SPEC_MASK: u32 = {m}u;"));
    }
    s
}

/// The runs of parts (no glass, water or ForceField among them) that have a specialised pipeline.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SpecPart {
    /// Opaque, texture mode 0.
    Plain,
    /// Opaque, with a texture or a SurfaceAppearance.
    Textured,
    /// Blended over the scene, textured or not.
    SeeThrough,
    /// As `SeeThrough`, for a layer that has tiles (soft_layers.rs).
    SoftLayer,
    /// Into those tiles.
    SoftTile,
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
impl SpecPart {
    /// The faces its two pipelines leave out: back faces and none, for the tiles back and front.
    fn culls(self) -> [Option<wgpu::Face>; 2] {
        [Some(wgpu::Face::Back), (self == Self::SoftTile).then_some(wgpu::Face::Front)]
    }

    fn source(self, base: &str, mask: Option<u32>) -> String {
        let mut source = spec_source(base, self != Self::Plain, false, matches!(self, Self::SeeThrough | Self::SoftLayer), mask);
        match self {
            Self::SoftLayer => source.push_str(&crate::soft_layers::layer_shader()),
            Self::SoftTile => {
                source = source.replace("const SOFT_STEP: f32 = 1.0;", &format!("const SOFT_STEP: f32 = 1.0 / {:?};", crate::soft_layers::STEP as f32));
                source.push_str(crate::soft_layers::TILE_SHADER);
            }
            Self::Plain | Self::Textured | Self::SeeThrough => {}
        }
        source
    }
}

/// Whether no part of a run takes a path that every [`SpecPart`] leaves out.
fn ordinary_kinds(instances: &[InstanceRaw]) -> bool {
    instances.iter().all(|part| !matches!(part.extra[0] as u32 & 7, 3 | 5 | 6))
}

/// A part pipeline (vs_part / fs_part) over a module made from `source`, with the opaque
/// pipelines' state (depth write, Greater, no blend) or, blended, the transparent ones'.
fn spec_part_pipeline(
    device: &wgpu::Device,
    spec: &(std::sync::Arc<String>, wgpu::PipelineLayout, wgpu::MultisampleState),
    cull: Option<wgpu::Face>,
    part: SpecPart,
) -> wgpu::RenderPipeline {
    crate::with_shader_stack(|| spec_part_pipeline_inner(device, spec, cull, part))
}

fn spec_part_pipeline_inner(
    device: &wgpu::Device,
    (source, layout, ms): &(std::sync::Arc<String>, wgpu::PipelineLayout, wgpu::MultisampleState),
    cull: Option<wgpu::Face>,
    part: SpecPart,
) -> wgpu::RenderPipeline {
    let constants: &[(&str, f64)] = &[];
    let see_through = matches!(part, SpecPart::SeeThrough | SpecPart::SoftLayer);
    let target = |format, blend| Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL });
    let (entry, targets, multisample) = match part {
        SpecPart::SoftTile => ("fs_soft_tile", vec![target(crate::soft_layers::TILE, None)], wgpu::MultisampleState::default()),
        SpecPart::SoftLayer | SpecPart::SeeThrough => (
            if part == SpecPart::SoftLayer { "fs_soft_layer" } else { "fs_part_enc" },
            vec![target(SCENE_FORMAT, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING))],
            *ms,
        ),
        SpecPart::Plain | SpecPart::Textured => ("fs_part_enc", vec![target(SCENE_FORMAT, None)], *ms),
    };
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("parts specialised"),
        source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
    });
    let shader = &module;
    let vertex_layout = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 8 => Float32x2, 12 => Float32x4, 11 => Float32x4, 14 => Snorm8x4],
    };
    let instance_layout = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<InstanceRaw>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 9 => Float32x4, 10 => Float32x4, 13 => Float32x4],
    };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(if see_through { "parts-transparent-spec" } else { "parts-plain-spec" }),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_part"),
            compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
            buffers: &[Some(vertex_layout), Some(instance_layout)],
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleList, cull_mode: cull, ..Default::default() },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(!see_through),
            depth_compare: Some(if see_through { wgpu::CompareFunction::GreaterEqual } else { wgpu::CompareFunction::Greater }),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample,
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(entry),
            compilation_options: wgpu::PipelineCompilationOptions { constants, ..Default::default() },
            targets: &targets,
        }),
        multiview_mask: None,
        cache: crate::pipeline_cache::current(),
    })
}

impl ViewportPipelines {
    /// The pipeline of an opaque run without special kinds, specialised to `mask`. None while
    /// it compiles beside the pictures, which the general one draws until then.
    #[cfg(target_arch = "wasm32")]
    fn browser_spec(&self, device: &wgpu::Device, mask: u32, textured: bool, two_sided: bool, can_compile: bool) -> Option<wgpu::RenderPipeline> {
        let mut made = self.plain_spec.borrow_mut();
        let key = (mask, textured, two_sided);
        if !can_compile && !made.contains_key(&key) {
            // Optional specialisation. The general shader already draws the
            // same material, even when the scene changes lighting mid-play.
            return None;
        }
        let (pipeline, ticket) = made.entry(key).or_insert_with(|| {
            let (base, layout, ms) = &self.plain_src;
            let src = (std::sync::Arc::new(spec_source(base, textured, false, false, Some(mask))), layout.clone(), *ms);
            let pipeline = crate::ahead::make(|| spec_part_pipeline(device, &src, (!two_sided).then_some(wgpu::Face::Back), if textured { SpecPart::Textured } else { SpecPart::Plain }));
            (pipeline, crate::ahead::asked())
        });
        ticket.ready().then(|| pipeline.clone())
    }

    /// The pipelines of `part` runs specialised to `mask`, once made; asks a worker
    /// to make them the first time (the general ones draw until then).
    #[cfg(not(target_arch = "wasm32"))]
    fn spec_for(&self, device: &wgpu::Device, mask: u32, part: SpecPart) -> Option<[wgpu::RenderPipeline; 2]> {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            let _ = (device, mask, part);
            return None;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            // Compiling GLSL pipelines on a worker holds the shared GL context
            // lock, which times out and panics after 1 s on Windows WGL.
            if crate::gpu_caps::single_context_backend(device) {
                return None;
            }
            static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *OFF.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NO_SPEC_PIPELINE").is_some()) {
                return None;
            }
            let mut map = self.plain_spec.lock().unwrap_or_else(|e| e.into_inner());
            match map.get(&(mask, part)) {
                Some(p) => p.clone(),
                None => {
                    map.insert((mask, part), None);
                    let layout = match &self.soft {
                        Some((_, layout)) if part == SpecPart::SoftLayer => layout.clone(),
                        _ => self.plain_src.1.clone(),
                    };
                    let (device, src, cache) = (device.clone(), self.plain_src.clone(), self.plain_spec.clone());
                    // Count the queued job before spawning. Shutdown can start
                    // before the worker gets its first time slice.
                    let gpu = crate::render_thread::gpu_work()?;
                    std::thread::Builder::new()
                        .name("roblox-editor-pipeline".into())
                        .stack_size(crate::SHADER_STACK_SIZE)
                        .spawn(move || {
                            // (GPU objects drop before the hold: render_thread::quiesce)
                            let _gpu = gpu;
                            let (device, src, layout, cache) = (device, src, layout, cache);
                            let src = (std::sync::Arc::new(part.source(&src.0, Some(mask))), layout, src.2);
                            let pipes = part.culls().map(|cull| spec_part_pipeline(&device, &src, cull, part));
                            cache.lock().unwrap_or_else(|e| e.into_inner()).insert((mask, part), Some(pipes));
                        })
                        .ok();
                    None
                }
            }
        }
    }
}

/// The sample count the startup viewport pipelines (and the env probe and
/// ViewportFrame targets drawn with them) are built for. The 4x shader
/// variant reads the MSAA scene with textureSamples (GL 4.5, or
/// ARB_shader_texture_image_samples, which pre-Skylake Intel drivers lack),
/// and an OpenGL device draws one sample anyway (gpu_caps::sampled_msaa).
fn startup_samples(caps: &crate::gpu_caps::GpuCaps) -> u32 {
    if cfg!(any(target_os = "android", target_os = "ios")) || !caps.sampled_msaa() {
        1
    } else {
        SAMPLES
    }
}

fn sample_slot(samples: u32) -> usize {
    if samples == SAMPLES { 2 } else { samples as usize - 1 }
}

fn supports_two_samples(rs: &egui_wgpu::RenderState) -> bool {
    use wgpu::TextureFormatFeatureFlags as Flags;
    if !rs.device.features().contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES) {
        return false;
    }
    [SCENE_FORMAT, DEPTH_FORMAT, crate::highlight::MASK_FORMAT].into_iter().all(|format| {
        let flags = rs.adapter.get_texture_format_features(format).flags;
        flags.sample_count_supported(2)
            && (format == DEPTH_FORMAT || flags.contains(Flags::MULTISAMPLE_RESOLVE))
    })
}

/// Single-sample textures take a mip level in place of the sample index.
/// Depth readers that already use index zero need only the type change.
pub(crate) fn single_sample_shader(source: String) -> String {
    source
        .replace("texture_depth_multisampled_2d", "texture_depth_2d")
        .replace("texture_multisampled_2d<f32>", "texture_2d<f32>")
        .replace(", @builtin(sample_index) s: u32", "")
        .replace("vec2<i32>(p.xy), i32(s)", "vec2<i32>(p.xy), 0")
        .replace("textureLoad(ssao_depth_ms, pixel, i)", "textureLoad(ssao_depth_ms, pixel, 0)")
        .replace("textureLoad(ssao_depth_ms, p, sample)", "textureLoad(ssao_depth_ms, p, 0)")
}

pub struct Renderer {
    water_clock: crate::water::WaterClock,
    water_normals: crate::water::WaterNormals,
    /// The viewport's passes per sample count (`sample_slot`), each built
    /// on first use (`ensure_pipelines`): a frame needs the set for its
    /// quality level's samples (quality.rs `samples`: one a pixel up to
    /// level 16, as a weak GPU's levels are) and the probe/ViewportFrame
    /// passes use `probe_samples` (4x when sampled MSAA is supported, 1x on
    /// OpenGL); a set is some thirty pipelines through the driver's compiler.
    pipelines: [Option<ViewportPipelines>; 3],
    /// Lazily-built `@group(3)` pixel-probe variant of `pipelines` (zero cost when unused).
    probe_pipelines: [Option<ViewportPipelines>; 3],
    /// Pixel Path Inspector capture/readback state (`pixel_probe.rs`).
    pixel_probe: crate::pixel_probe::PixelProbe,
    /// Sample count used by the env probe faces and ViewportFrame targets
    /// (`startup_samples(&caps)`: 4 with sampled MSAA, 1 on OpenGL).
    probe_samples: u32,
    /// Pipeline sets being made on a worker since startup, by sample slot
    /// (the startup count's, and the one-sample set for a session that will
    /// draw with it: Automatic on a weak GPU, Low): the frame that first
    /// needs one takes it instead of compiling it itself (seconds on Mesa
    /// ANV the first time a build's shaders are seen).
    pipelines_pending: [Option<std::sync::mpsc::Receiver<ViewportPipelines>>; 3],
    terrain_layout: wgpu::BindGroupLayout,
    /// Skinned parts deformed on the GPU (skin_gpu.rs).
    skin: crate::skin_gpu::SkinGpu,
    /// Mesh slots whose corners a pose has moved out of their part's box.
    /// Their parts are drawn per frame: a still part's cell, batch and
    /// shadows go by its box.
    left_box: rustc_hash::FxHashSet<usize>,
    /// How many slots have ever come into `left_box`.
    left_count: u64,
    /// `static_gen` and `left_count` when `free_posed_stills` last looked.
    freed_at: (u64, u64),
    /// How many poses all meshes have been given.
    pose_count: u64,
    /// The mesh slots given one since the last frame, each once: bodies are
    /// also posed while nothing is drawn.
    reposed: rustc_hash::FxHashSet<usize>,
    /// Highlight instances over the finished image (highlight.rs).
    highlight: [Option<crate::highlight::HighlightPass>; 3],
    /// ForceField instances rendered into HDR before post-processing (forcefield.rs).
    forcefield: [Option<crate::forcefield::ForceFieldPass>; 3],
    /// 3D viewport adornments (collaborator camera gizmos, adorn.rs).
    adorn: [Option<crate::adorn::AdornPass>; 3],
    /// The last frame's camera-relative view-projection (Highlights & Adorn draw with it).
    last_view_proj: Mat4,
    /// The last frame's world camera position matching `last_view_proj`.
    last_cam_pos: Vec3,
    /// The last frame's ordinary view-projection.
    last_cull_vp: Mat4,
    /// SurfaceGuis / BillboardGuis tested against the scene's depth (round 23).
    world_gui: [Option<crate::world_gui::WorldGuiPass>; 3],
    /// The tiles of large see-through layers (soft_layers.rs).
    #[cfg(not(target_arch = "wasm32"))]
    soft_tiles: Option<crate::soft_layers::Tiles>,
    /// Terrain water (round 24, water.rs).
    glass_layout: wgpu::BindGroupLayout,
    /// Copies depth by drawing where the library's copy fails (OpenGL).
    depth_copy: std::sync::OnceLock<crate::depth_copy::DepthCopy>,
    /// A worker can retry with WebGL after a failed WebGPU open. The
    /// ticket numbers are shared, the ability to compile in parallel isn't.
    before_open: crate::ahead::Ticket,
    /// What `prepare` asked for first, and for which samples a pixel and quality level.
    prepared: Option<(crate::ahead::Ticket, (u32, Option<u8>))>,
    /// Whether the player has left the loading screen.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    shown: bool,
    /// A low-detail scene should only prepare high-detail variants in advance
    /// if a quality climb can happen without the user opening the menu.
    #[cfg(target_arch = "wasm32")]
    warm_climb: bool,
    /// World interfaces and effects the place has.
    kinds: crate::world_gui::Kinds,
    /// Samples a pixel and quality level of the last picture.
    tier: Option<(u32, Option<u8>)>,
    /// `ahead::skipped` before the last picture.
    skipped: u32,
    /// The clouds' pipelines.
    clouds_asked: crate::ahead::Ticket,
    material_epoch: Instant,
    /// Fog for the world GUI pass (gui_fog).
    gui_fog: ([f32; 4], [f32; 3]),
    /// Scene exposure (2^ExposureCompensation) for the world GUI / effects buffer.
    gui_exposure: f32,
    /// The cascades as the beams read them (matrices, spheres, tiles).
    gui_sun: crate::world_gui::SunCascades,
    gui_lightgrid: [f32; 4],
    gui_sun_params: [f32; 4],
    /// Studio CB0[13..17] world-GUI lighting terms snapshotted from `Globals`.
    gui_lighting: crate::world_gui::GuiLighting,
    /// Local lights in lights_buf this frame (the effects read them).
    gui_n_lights: u32,
    postfx: crate::postfx::PostFx,
    last_postfx: crate::postfx::PostFxParams,
    /// `render` recorded a frame whose post chain `finish_frame` hasn't yet,
    /// and the encoder the world GUIs and effects recorded into for it.
    post_due: bool,
    post_encoder: Option<wgpu::CommandEncoder>,
    shadow: wgpu::RenderPipeline,
    shadow_cutout: wgpu::RenderPipeline,
    /// Each sun cascade's static casters, kept between redraws (SunCache).
    sun_cache: SunCache,
    /// Local light shadow maps (Studio's Future path) and their pass.
    lshadow: LightShadows,
    lshadow_pipe: wgpu::RenderPipeline,
    lshadow_cutout_pipe: wgpu::RenderPipeline,
    /// The reduced binding set (gpu_caps::GpuCaps::reduced_bindings).
    reduced: bool,
    /// Ultra-tight binding set (gpu_caps::GpuCaps::tight_bindings, <= 13 fragment texture units).
    tight: bool,
    /// What the GPU can do (gpu_caps.rs).
    caps: crate::gpu_caps::GpuCaps,
    /// Sticky latch set when a multisampled (>1×) viewport target fails to
    /// allocate so subsequent frames stay at 1× instead of retrying MSAA.
    msaa_unavailable: bool,
    /// Bumped whenever the static instances change.
    static_gen: u64,
    /// Bumped when the static scene changes in a way the shadow casters
    /// can see (`casts_same`): the sun cascades' and light shadow maps'
    /// cache key.
    caster_gen: u64,
    /// Mesh edits invalidate per-frame bounds, occlusion and depth history.
    mesh_gen: u64,
    /// caster_gen bumps that came from in-place static writes (their
    /// spheres are in StaticLayout::caster_dirty).
    caster_flushes: u64,
    /// Bounding spheres of dynamic/pending shadow casters that changed since
    /// the last frame so touched distant cascades redraw immediately without
    /// waiting for the staggered moving-caster turn.
    dynamic_caster_dirty: Vec<(Vec3, f32)>,
    /// Smooth terrain (round 21): per-chunk triangle buffers, drawn with
    /// Studio's terrain shading, and their per-palette parameters.
    terrain_shadow: wgpu::RenderPipeline,
    terrain_shadow_back: wgpu::RenderPipeline,
    terrain_params_buf: wgpu::Buffer,
    terrain_bg: wgpu::BindGroup,
    terrain_chunks: HashMap<[i32; 3], TerrainChunk>,
    /// Coarse terrain levels' chunks by (level, chunk of cells): distant
    /// terrain, drawn with `terrain_chunks`.
    terrain_lod_chunks: HashMap<(u8, [i32; 3]), TerrainChunk>,
    /// Decoration grass blades by chunk (color and sun shadow passes).
    terrain_grass: HashMap<[i32; 3], TerrainChunk>,
    /// Streamed terrain water chunks (world-space `Vertex` buffers, dropped on eviction).
    terrain_water_chunks: HashMap<[i32; 3], WaterChunk>,
    /// Coarse terrain levels' water by (level, chunk of cells), drawn with
    /// `terrain_water_chunks`.
    terrain_lod_water: HashMap<(u8, [i32; 3]), WaterChunk>,
    /// Single identity `InstanceRaw` carrying Terrain's WaterColor/Transparency/Reflectance.
    terrain_water_instance_buf: wgpu::Buffer,
    /// Camera-nearest streaming & memory budget state for solid terrain and water.
    pub terrain_stream: crate::terrain_stream::TerrainStreamState,
    /// Bumped when decoration grass chunks stream in/out (without invalidating
    /// static_gen / caster_gen / SunCache / lshadow / EnvProbe).
    grass_shadow_gen: u64,
    last_grass_shadow_gen: u64,
    globals_buf: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    /// The globals alone, for the shadow pass (its map can't be bound there).
    shadow_globals_bg: wgpu::BindGroup,
    globals_layout: wgpu::BindGroupLayout,
    /// Persistent jobs, images and uploads of the current view.
    view_light: view_lighting::Images,
    lights_buf: wgpu::Buffer,
    /// The local lights listed per world cell (light_cells.rs), and this
    /// frame's listing (written only when it changes).
    light_cells_buf: wgpu::Buffer,
    light_selection: crate::light_cells::Selection,
    direct: DirectLights,
    /// Only one main selection is needed, regardless of client count.
    main_lights: Vec<LightRaw>,
    lights_displaced: bool,
    /// When the per-frame list contains only translucent geometry, its
    /// bytes and caster runs identify the plain built-in shadow casters.
    blend_bytes: Vec<u8>,
    sun_blends: Vec<((usize, usize), u32, u32)>,
    /// The depth map the sun's cascades are drawn into, one at a time.
    shadow_tex: wgpu::Texture,
    shadow_view: wgpu::TextureView,
    /// The sun's shadow cascades: the atlas the shaders read (sun_shadow.rs).
    sun: crate::sun_shadow::SunShadows,
    /// Terrain.Clouds' passes (clouds.rs), made on first use.
    clouds: [Option<crate::clouds::CloudsGpu>; 3],
    /// Generated maps and blocking shaders awaiting the first cloudy frame.
    page_clouds: Option<Box<crate::clouds::PageClouds>>,
    /// Shared assets sampled by every room, independent of its light grid.
    probe_gen: u64,
    /// Studio's indoor environment (textures/sky/indoor512); white 1×1 until
    /// loaded. The scene probe's slots start as it (env_probe_gpu).
    indoor_view: wgpu::TextureView,
    /// Studio's scene environment probe (env_probe.rs) and the globals its
    /// faces are drawn with.
    probe: env_probe_gpu::ProbeGpu,
    probe_globals_bg: wgpu::BindGroup,
    /// Studio's split-sum BRDF table (brdfLUT.dds, RG16F).
    brdf_view: wgpu::TextureView,
    sky_sampler: wgpu::Sampler,
    /// Colour lookup texture for post-processing.
    lut_token: u32,
    lut_view: Option<wgpu::TextureView>,
    lut_pending: bool,
    /// Studio's legacy surface atlas (studs.dds); grey (no change) until loaded.
    studs_view: wgpu::TextureView,
    studs_sampler: wgpu::Sampler,
    low_material_sampler: wgpu::Sampler,
    /// Material texture packs (matpack.rs): one array layer per pack,
    /// colour + height and normal + roughness + metalness.
    materials: MaterialArrays,
    /// Material layers uploaded since this frame began (`MATERIAL_LAYERS_PER_FRAME`).
    material_uploads: usize,
    /// A layer was put off by that budget: the parts waiting on it are
    /// resolved again next frame (`take_material_deferred`).
    material_deferred: bool,
    /// Size of the loaded skybox faces (0 = none, draw the gradient).
    pub sky_size: u32,
    /// 1×1 black: the emissive mask of textures without one.
    black_view: wgpu::TextureView,
    meshes: Vec<Mesh>,
    /// Recycled `meshes` indices (without `BUILTIN_MESHES`) freed when skinned
    /// parts are destroyed, so spawning/despawning skinned rigs in Play never
    /// grows `meshes` or leaks `STORAGE` vertex buffers unboundedly.
    free_skin_slots: Vec<u32>,
    live_meshes: live_meshes::LiveMeshes,
    /// The slabs loaded meshes are placed in.
    pool: MeshPool,
    /// (mesh, cull back) -> the second slot drawing it the other way.
    cull_alias: HashMap<(u32, bool, MeshFidelity), u32>,
    /// Lazily built `LineList` triangle-edge index buffers for View > Show
    /// Wireframe Rendering, keyed by `(bind_key, first_index, base_vertex,
    /// corners_start, corners_end)`. Cleared when wireframe mode is off.
    wire_indices: HashMap<(u64, u32, u32, u32, u32), (wgpu::Buffer, u32)>,
    /// Shared sequential `LineList` index buffer (`0,1,1,2,2,0,...`) for
    /// non-indexed meshes and terrain chunks in wireframe mode.
    wire_seq: Option<(wgpu::Buffer, u32)>,
    tex_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// Texture bind groups; index 0 is plain white.
    textures: Vec<wgpu::BindGroup>,
    #[cfg(not(target_arch = "wasm32"))]
    part_alpha: std::sync::OnceLock<wgpu::RenderPipeline>,
    /// Estimated GPU bytes held by each slot in `textures`.
    texture_slot_bytes: Vec<usize>,
    /// The textures of each slot (colour, packed maps, emissive mask), for maps
    /// that are written in place (`write_texture_map`).
    slot_textures: Vec<Option<SlotTextures>>,
    /// The texture slots with a normal, roughness or metalness map.
    relief_textures: HashSet<usize>,
    /// Total estimated GPU bytes across `textures`.
    texture_vram_bytes: usize,
    /// Soft VRAM budget for part textures (from `GpuCaps::texture_vram_budget`).
    texture_vram_budget: usize,
    /// Logged once when `texture_vram_budget` is reached.
    texture_budget_warned: bool,
    texture_lowered: Option<(u32, u32)>,
    /// Unsubmitted texture upload bytes since the last staging flush.
    pending_upload_bytes: usize,
    surface_staging: surface_staging::Pool,
    /// See-through draws in Studio's encoded blend (SeeThrough).
    /// Per-frame instances: moving and see-through parts, overlay.
    instance_buf: wgpu::Buffer,
    instance_cap: usize,
    static_buf: wgpu::Buffer,
    static_cap: usize,
    items: RefMap<Item>,
    /// Bumped by every change to `items` (set / move / remove / clear):
    /// whether any part's draws may differ from when it was last read.
    items_generation: u64,
    /// Items drawn from the per-frame list (pending and dynamic).
    per_frame: RefSet,
    /// Subset of `per_frame` items containing an opaque solid occluder candidate.
    dyn_occluders: RefSet,
    /// ViewportFrames' parts (vf_render.rs): never in the world's lists;
    /// each frame's items, and a generation bumped whenever one changes.
    vf: vf::Layers,
    st: StaticLayout,
    occlusion: crate::occlusion::OcclusionBuffer,
    /// Last quiet-part scan (rate-limited).
    last_quiet_scan: Instant,
    /// When the items of this frame moved: read once, not for every one (in a
    /// browser the clock is a call out of the player).
    moved_at: Option<Instant>,
    pub stats: RenderStats,
    line_buf: wgpu::Buffer,
    line_cap: usize,
    target: Option<Target>,
    pub texture_id: Option<egui::TextureId>,
    /// Persistent per-window render targets (`Target`, `TextureId`, and
    /// `PostFxTargets`) for detached Client OS windows in multi-window
    /// Server & Clients mode. Each window keeps its own target at its own size
    /// with zero per-frame reallocations or texture copies.
    extra_viewports: HashMap<u64, ExtraViewportTarget>,
    /// When set before `render()` with `shadows == false`, skip sun shadow
    /// passes without invalidating the cached shadow cascades of the focused
    /// window.
    preserve_shadow_cache: bool,
    /// Per sun cascade, the instances drawn into the shadow map it holds,
    /// still and moving: a frame that redraws no cascade is shadowed by
    /// them all the same (ShotStats::shadow_casters). Restoring a static
    /// depth tile also restores the number of instances it represents.
    sun_casters: [[usize; 2]; crate::sun_shadow::CASCADES],
    /// Whether the last frame drew sun shadows.
    sun_shadowed: bool,
    cull_scratch: CullScratch,
}

#[derive(Default)]
struct ExtraViewportTarget {
    water_clock: crate::water::WaterClock,
    target: Option<Target>,
    texture_id: Option<egui::TextureId>,
    postfx_targets: Option<crate::postfx::PostFxTargets>,
    scene: Option<ExtraViewportScene>,
}

/// Per-window 3D scene draw state for detached Client windows in multi-window
/// Server & Clients mode. Each Client window keeps its own `items` and baked
/// `StaticLayout` / `static_buf` synced from its own Client `Document` (so
/// client-only parts, `LocalScript` visibility/movement, `LocalTransparencyModifier`,
/// and per-client `Highlight`s render accurately) while sharing all GPU meshes,
/// textures, pipelines, and terrain chunks with the main `Renderer`.
struct ExtraViewportScene {
    room: Option<env_probe_gpu::RoomImages>,
    lighting: view_lighting::Window,
    static_buf: wgpu::Buffer,
    static_cap: usize,
    items: RefMap<Item>,
    items_generation: u64,
    per_frame: RefSet,
    dyn_occluders: RefSet,
    st: StaticLayout,
    last_quiet_scan: Instant,
}

impl ExtraViewportScene {
    fn new(device: &wgpu::Device, current: &view_lighting::Images) -> Self {
        let cap = 1024;
        Self {
            room: None,
            lighting: view_lighting::Window::new(current),
            static_buf: Renderer::make_static_buf(device, cap * std::mem::size_of::<InstanceRaw>()),
            static_cap: cap,
            items: RefMap::default(),
            items_generation: 0,
            per_frame: RefSet::default(),
            dyn_occluders: RefSet::default(),
            st: StaticLayout::default(),
            last_quiet_scan: Instant::now(),
        }
    }
}

/// Per-frame items one worker culls at least: fewer take less time than waking it.
const PER_FRAME_SHARE: usize = 512;

/// What one share of the per-frame items draws, in the items' order.
#[derive(Default)]
struct PerFrameLists {
    dyn_opaque: Vec<((usize, usize), InstanceRaw, f32)>,
    dyn_cutout: Vec<((usize, usize), InstanceRaw, f32)>,
    dyn_decal: Vec<((usize, usize), InstanceRaw)>,
    blended: Vec<(f32, (usize, usize), InstanceRaw)>,
    surface_decals: Vec<(f32, (usize, usize), InstanceRaw)>,
    water: Vec<((usize, usize), InstanceRaw)>,
    shadow_opaque: Vec<((usize, usize), InstanceRaw, f32)>,
    shadow_cutout: Vec<((usize, usize), InstanceRaw, f32)>,
    /// Items in view, but too far away or too small to draw.
    lod_skipped: usize,
    /// Terrain water's whole box is in view (its pieces may all be culled): the frame
    /// still takes the water path, as with the water drawn whole.
    water_seen: bool,
}

impl PerFrameLists {
    fn clear(&mut self) {
        self.dyn_opaque.clear();
        self.dyn_cutout.clear();
        self.dyn_decal.clear();
        self.blended.clear();
        self.surface_decals.clear();
        self.water.clear();
        self.shadow_opaque.clear();
        self.shadow_cutout.clear();
        self.lod_skipped = 0;
        self.water_seen = false;
    }

    /// Adds the next share's lists after these; `next` keeps its buffers.
    fn append(&mut self, next: &mut Self) {
        self.dyn_opaque.append(&mut next.dyn_opaque);
        self.dyn_cutout.append(&mut next.dyn_cutout);
        self.dyn_decal.append(&mut next.dyn_decal);
        self.blended.append(&mut next.blended);
        self.surface_decals.append(&mut next.surface_decals);
        self.water.append(&mut next.water);
        self.shadow_opaque.append(&mut next.shadow_opaque);
        self.shadow_cutout.append(&mut next.shadow_cutout);
        self.lod_skipped += next.lod_skipped;
        self.water_seen |= next.water_seen;
    }
}

/// Reusable per-frame scratch buffers for `Renderer::render` so culling and
/// sorting don't reallocate 8 Vecs every frame.
#[derive(Default)]
struct CullScratch {
    /// Each worker's share of the per-frame lists; joined into the first.
    per_frame_lists: Vec<PerFrameLists>,
    raw: Vec<InstanceRaw>,
    /// Generation key `(items_generation, static_gen, mesh_gen, per_frame.len())`
    /// for `per_frame_bounds`.
    per_frame_key: (u64, u64, u64, usize),
    /// Flat bounding-sphere cache of `per_frame` items:
    /// `(ref, center, radius, flags)` where `flags`: bit 0 = shadow caster, bit 1 = skinned mesh.
    per_frame_bounds: Vec<(Ref, Vec3, f32, u8)>,
    /// Generation key `(items_generation, static_gen, mesh_gen, dyn_occluders.len())`
    /// for `dyn_occ_boxes`.
    dyn_occ_key: (u64, u64, u64, usize),
    dyn_occ_boxes: Vec<crate::occlusion::OccluderBox>,
    /// Per-cell visibility state for `r_static_cull`: 0 = culled, 1 = fully inside+visible, 2 = partial.
    cell_cull: Vec<u8>,
    /// Per-cell frustum visibility cache for `r_sun_encode` cascades.
    sun_cell_vis: Vec<bool>,
    sun_batches: scene_batches::SunBatches,
    /// Reused visible static batch ranges for the current frame.
    static_ranges: Vec<StaticRange>,
    /// Ranges joined across visible cells, into the tail of `raw`.
    packed_ranges: Vec<StaticRange>,
    /// Cache key for skipping redundant `OcclusionBuffer::build` when camera and occluders are unchanged.
    occ_build_key: Option<([u32; 16], [u32; 3], u32, bool, (u64, u64, u64, usize))>,
}

impl Renderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        Self::with_caps(device, queue, &crate::gpu_caps::GpuCaps::of_device(device))
    }

    /// The renderer for a device whose adapter is `caps`: under 24 sampled
    /// textures per stage (OpenGL) it builds the reduced binding set
    /// (REDUCED_BINDINGS) and skips the passes that only fed those bindings.
    pub fn with_caps(device: &wgpu::Device, queue: &wgpu::Queue, caps: &crate::gpu_caps::GpuCaps) -> Self {
        *Self::with_caps_boxed(device, queue, caps)
    }

    /// Heap-allocated variant of [`Self::with_caps`] so returning `Renderer`
    /// across `with_shader_stack` never puts two copies of `Renderer` (~60 KiB)
    /// onto iOS's 1 MiB main-thread stack.
    pub fn with_caps_boxed(device: &wgpu::Device, queue: &wgpu::Queue, caps: &crate::gpu_caps::GpuCaps) -> Box<Self> {
        crate::with_shader_stack(|| crate::ahead::make(|| Box::new(Self::with_caps_inner(device, queue, caps))))
    }

    fn with_caps_inner(device: &wgpu::Device, queue: &wgpu::Queue, caps: &crate::gpu_caps::GpuCaps) -> Self {
        let before_open = crate::ahead::asked();
        if crate::gpu_caps::single_context_backend(device) {
            crate::render_thread::set_inline(true);
            egui_wgpu::prewarm::set_single_thread_gpu(true);
        }
        let reduced = caps.reduced_bindings() || caps.tight_bindings();
        let tight = caps.tight_bindings();
        let storage_lights = caps.storage_buffers();
        let full_mat = full_mat_params(caps);
        let texture_vram_budget = caps.texture_vram_budget();
        let surface_staging = surface_staging::Pool::new(caps);
        #[cfg(target_arch = "wasm32")]
        crate::gpu_caps::measure_web_room(texture_vram_budget);
        let caps = caps.clone();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Roblox editor viewport"),
            source: wgpu::ShaderSource::Wgsl(
                crate::gpu_caps::shader_for(device, &shader_source(reduced, tight, storage_lights, full_mat)).into(),
            ),
        });
        let uniform_entry = wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let frag = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let storage_lights = caps.limits.max_storage_buffers_per_shader_stage >= 1;
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &reduce_bindings(reduced, tight, vec![
                uniform_entry,
                frag(
                    1,
                    wgpu::BindingType::Buffer {
                        ty: if storage_lights {
                            wgpu::BufferBindingType::Storage { read_only: true }
                        } else {
                            wgpu::BufferBindingType::Uniform
                        },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                frag(
                    2,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                ),
                frag(
                    3,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                // The sun's shadow cascades: EVSM moments (sun_shadow.rs).
                frag(
                    4,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                frag(
                    7,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                frag(
                    8,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                frag(22, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                frag(
                    9,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
                frag(
                    10,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
                frag(
                    11,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                ),
                frag(
                    12,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                ),
                // Studio's indoor environment cube (PrefilteredEnvIndoorTexture).
                frag(
                    13,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                ),
                // PrefilteredEnvBlendTargetTexture: the scene probe's next
                // slot (env_probe.rs), blended in by CB0[32].w (env_spec.w).
                frag(
                    21,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                ),
                // PrecomputedBRDFTexture (PlatformContent textures/brdfLUT.dds).
                frag(
                    14,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                // Local light shadows: EVSM moment atlas, its sampler, the slots.
                frag(
                    15,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                frag(
                    16,
                    wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                ),
                frag(
                    17,
                    wgpu::BindingType::Buffer {
                        ty: if storage_lights {
                            wgpu::BufferBindingType::Storage { read_only: true }
                        } else {
                            wgpu::BufferBindingType::Uniform
                        },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                frag(
                    19,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                ),
                frag(20, wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D3, multisampled: false,
                }),
                // Studio's per-material constants and detiling noise (MaterialArrays).
                frag(
                    18,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                // The lights per world cell (light_cells.rs).
                frag(
                    23,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ], |e| e.binding),
        });
        let shadow_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow globals"),
            entries: &[uniform_entry],
        });
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lights_max = if storage_lights {
            roblox_editor_core::mech::MAX_LIGHTS.max(1)
        } else {
            UNIFORM_MAX_LIGHTS
        };
        let lights_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("lights"),
            size: (lights_max * std::mem::size_of::<LightRaw>()) as u64,
            usage: if storage_lights {
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST
            } else {
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST
            },
            mapped_at_creation: false,
        });
        // (zeroed: a header with no grid, every light walked; bound only
        // with the full bindings, which have storage buffers)
        let light_cells_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("light cells"),
            size: (crate::light_cells::capacity_words() * 4) as u64,
            usage: if reduced {
                wgpu::BufferUsages::COPY_DST
            } else {
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST
            },
            mapped_at_creation: false,
        });
        let mut shadow_side = SHADOW_SIZE.min(caps.limits.max_texture_dimension_2d.max(1));
        #[cfg(target_arch = "wasm32")]
        {
            shadow_side = shadow_side.min(if roblox_editor_core::roblox_editor_settings::mobile_ui() { 512 } else { 1024 });
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            shadow_side = shadow_side.min(1024);
        }
        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sun shadow map"),
            size: wgpu::Extent3d {
                width: shadow_side,
                height: shadow_side,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&Default::default());
        let [lg_x, lg_y, lg_z] = crate::lightgrid::dims().map(|n| n as u32);
        let lightgrid_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("light grid"),
            size: wgpu::Extent3d {
                width: lg_x,
                height: lg_z,
                depth_or_array_layers: lg_y,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rg8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let lightgrid_view = lightgrid_tex.create_view(&Default::default());
        let localgrid_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("voxel local lights"),
            size: wgpu::Extent3d { width: lg_x, height: lg_z, depth_or_array_layers: crate::lightgrid::local_dims(crate::lightgrid::dims())[1] as u32 },
            mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let localgrid_view = localgrid_tex.create_view(&Default::default());
        let [lo_x, lo_y, lo_z] = crate::lightocc::dims().map(|n| n as u32);
        let lightocc_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("light occupancy"),
            size: wgpu::Extent3d {
                width: lo_x,
                height: lo_y,
                depth_or_array_layers: lo_z,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let lightocc_view = lightocc_tex.create_view(&Default::default());
        let (_, sky_view) = Self::cube_view(
            device,
            queue,
            1,
            &[
                [255u8; 4].to_vec(),
                vec![255; 4],
                vec![255; 4],
                vec![255; 4],
                vec![255; 4],
                vec![255; 4],
            ],
        );
        let (_, indoor_view) = Self::cube_view(
            device,
            queue,
            1,
            &[vec![0u8, 0, 0, 255], vec![0, 0, 0, 255], vec![0, 0, 0, 255], vec![0, 0, 0, 255], vec![0, 0, 0, 255], vec![0, 0, 0, 255]],
        );
        let brdf_view = Self::brdf_lut_view(device, queue);
        let sky_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("sky"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let studs_view = Self::studs_texture(device, queue, 1, 1, &[128, 128, 128, 128]);
        let materials = MaterialArrays::new(device, 1, 1, full_mat);
        let allow_aniso = !cfg!(any(target_os = "android", target_os = "ios"))
            && caps.downlevel.contains(wgpu::DownlevelFlags::ANISOTROPIC_FILTERING);
        let tex_aniso = if allow_aniso { roblox_editor_core::mech::TEXTURE_ANISOTROPY } else { 1 };
        let low_aniso = if allow_aniso { 2 } else { 1 };
        let studs_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("studs"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            // Also the material maps' sampler: Studio's anisotropic filter
            // at the device default (mech::TEXTURE_ANISOTROPY).
            anisotropy_clamp: tex_aniso,
            ..Default::default()
        });
        let low_material_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("low-quality materials"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: low_aniso,
            ..Default::default()
        });
        let no_lshadow = tight
                || cfg!(any(target_os = "ios", target_os = "android"))
                || (cfg!(target_arch = "wasm32") && roblox_editor_core::roblox_editor_settings::mobile_ui());
        let sun = crate::sun_shadow::SunShadows::new(device, &shadow_view, reduced && !no_lshadow);
        let lshadow = LightShadows::new(device, &caps, no_lshadow, storage_lights, sun.light_area.map(|a| (sun.atlas_view.clone(), a)));
        // Studio's scene environment probe (env_probe.rs): binding 13 is its
        // current slot, 21 the slot it blends to.
        let probe = env_probe_gpu::ProbeGpu::new(device, queue, startup_samples(&caps), DEPTH_FORMAT, std::mem::size_of::<Globals>() as u64);
        let probe_globals_bg = Self::globals_group(
            device,
            &bgl,
            &probe.globals_buf,
            &lights_buf,
            &light_cells_buf,
            &sky_view,
            &sky_sampler,
            &sun.atlas_view,
            &lightgrid_view,
            &lightocc_view,
            &localgrid_view,
            &studs_view,
            &studs_sampler,
            &low_material_sampler,
            &materials,
            &probe.slot_views[0],
            &probe.slot_views[1],
            &brdf_view,
            &lshadow,
            reduced,
            tight,
        );
        let globals_bg = Self::globals_group(
            device,
            &bgl,
            &globals_buf,
            &lights_buf,
            &light_cells_buf,
            &sky_view,
            &sky_sampler,
            &sun.atlas_view,
            &lightgrid_view,
            &lightocc_view,
            &localgrid_view,
            &studs_view,
            &studs_sampler,
            &low_material_sampler,
            &materials,
            &probe.slot_views[0],
            &probe.slot_views[1],
            &brdf_view,
            &lshadow,
            reduced,
            tight,
        );
        let shadow_globals_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow globals"),
            layout: &shadow_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: globals_buf.as_entire_binding(),
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                // SurfaceAppearance emissive mask (black = none).
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3, visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2, multisampled: false,
                    }, count: None,
                },
            ],
        });
        let black_view = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("no emission"),
                    size: wgpu::Extent3d {
                        width: 1,
                        height: 1,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[0, 0, 0, 255],
            )
            .create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("texture"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // Mipmapped and anisotropic, like Studio: finely tiled textures
            // average out at a distance instead of sparkling.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: tex_aniso,
            ..Default::default()
        });
        let mut glass_entries: Vec<_> = if !surface_reflection::supported(&caps.limits) {
            Vec::new()
        } else {
            vec![
                frag(0, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
                frag(1, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: false }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }),
            ]
        };
        if !tight {
            glass_entries.push(frag(5, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }));
        }
        let glass_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glass scene"),
            entries: &glass_entries,
        });
        let vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Vertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 8 => Float32x2, 12 => Float32x4, 11 => Float32x4, 14 => Snorm8x4],
        };
        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<InstanceRaw>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![2 => Float32x4, 3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 9 => Float32x4, 10 => Float32x4, 13 => Float32x4],
        };
        use wgpu::CompareFunction as C;
        use wgpu::PrimitiveTopology as T;
        // Local light shadow faces: 16-bit linear depth (`lin ∈ [0, 1]`) +
        // scratch depth, blended by minimum so moving casters draw cleanly over
        // copied static linear depth with no full-atlas depth buffer (lshadow.rs).
        let lshadow_blend = Some(wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Min },
            alpha: wgpu::BlendComponent::REPLACE,
        });
        let lshadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("light shadow"),
            bind_group_layouts: &[Some(&shadow_bgl), Some(&lshadow.face_layout)],
            immediate_size: 0,
        });
        let lshadow_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("light shadow"),
            layout: Some(&lshadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_light_shadow"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone()), Some(instance_layout.clone())],
            },
            primitive: wgpu::PrimitiveState {
                topology: T::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(C::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_light_shadow"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: LSHADOW_LIN_FORMAT,
                    blend: lshadow_blend,
                    write_mask: wgpu::ColorWrites::RED,
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        let lshadow_cutout_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("light shadow cutout"),
            bind_group_layouts: &[Some(&shadow_bgl), Some(&lshadow.face_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let lshadow_cutout_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("light shadow cutout"),
            layout: Some(&lshadow_cutout_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_light_shadow_cutout"),
                compilation_options: Default::default(),
                buffers: &[Some(vertex_layout.clone()), Some(instance_layout.clone())],
            },
            primitive: wgpu::PrimitiveState {
                topology: T::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(C::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_light_shadow_cutout"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: LSHADOW_LIN_FORMAT,
                    blend: lshadow_blend,
                    write_mask: wgpu::ColorWrites::RED,
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        // A cascade of the sun's shadow: depth only, both sides (thin
        // parts). No depth bias: the EVSM test's minimum variance is the bias.
        // Use hardware per-fragment depth clamping when available so giant
        // triangles spanning the cascade (e.g. Baseplate) aren't warped by
        // per-vertex near clamping and far-clipped out of the depth map.
        let shadow_depth_clamp = device.features().contains(wgpu::Features::DEPTH_CLIP_CONTROL);
        let shadow_vs_constants: &[(&str, f64)] = if shadow_depth_clamp {
            &[("SHADOW_DEPTH_CLAMP", 1.0)]
        } else {
            &[]
        };
        let shadow_vs_opts = wgpu::PipelineCompilationOptions {
            constants: shadow_vs_constants,
            ..Default::default()
        };
        let shadow_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow"),
            bind_group_layouts: &[Some(&shadow_bgl), Some(&sun.pass_layout)],
            immediate_size: 0,
        });
        let shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow"),
                compilation_options: shadow_vs_opts.clone(),
                buffers: &[Some(vertex_layout.clone()), Some(instance_layout.clone())],
            },
            primitive: wgpu::PrimitiveState {
                topology: T::TriangleList,
                cull_mode: None,
                unclipped_depth: shadow_depth_clamp,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(C::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        let shadow_cutout_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow cutout"),
            bind_group_layouts: &[Some(&shadow_bgl), Some(&sun.pass_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let shadow_cutout = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow cutout"),
            layout: Some(&shadow_cutout_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_shadow_cutout"),
                compilation_options: shadow_vs_opts.clone(),
                buffers: &[Some(vertex_layout), Some(instance_layout)],
            },
            primitive: wgpu::PrimitiveState {
                topology: T::TriangleList,
                cull_mode: None,
                unclipped_depth: shadow_depth_clamp,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(C::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_shadow_cutout"),
                compilation_options: Default::default(),
                targets: &[],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        let sun_cache = SunCache::new(device, tight);
        // Smooth terrain (round 21): its own vertices (terrain.rs
        // TerrainVertex) and per-palette parameters in group 1.
        let terrain_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("terrain params"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let terrain_params_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terrain params"),
            size: (TERRAIN_PALETTE * 4 * 16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let terrain_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terrain params"),
            layout: &terrain_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: terrain_params_buf.as_entire_binding(),
            }],
        });
        let terrain_vertex_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<roblox_editor_core::terrain::TerrainVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Uint8x4, 3 => Uint8x4, 4 => Uint8x4, 5 => Float32x4],
        };
        let terrain_shadow = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("terrain shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain_shadow"),
                compilation_options: shadow_vs_opts.clone(),
                buffers: &[Some(terrain_vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState {
                topology: T::TriangleList,
                cull_mode: None,
                unclipped_depth: shadow_depth_clamp,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(C::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        let terrain_shadow_back = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("terrain shadow"),
            layout: Some(&shadow_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_terrain_shadow"),
                compilation_options: shadow_vs_opts,
                buffers: &[Some(terrain_vertex_layout.clone())],
            },
            primitive: wgpu::PrimitiveState {
                topology: T::TriangleList,
                cull_mode: Some(wgpu::Face::Back),
                unclipped_depth: shadow_depth_clamp,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(C::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        });
        let sky_globals = reduced.then(|| {
            let layout = Self::sky_globals_layout(device);
            let bg = Self::sky_globals_group(device, &layout, &globals_buf, &sky_view, &sky_sampler);
            (layout, bg)
        });
        let probe_samples = startup_samples(&caps);

        let mut meshes: Vec<Mesh> = build_meshes()
            .into_iter()
            .map(|verts| Mesh::upload(device, "mesh", &verts, wgpu::BufferUsages::VERTEX, Some(true)))
            .collect();
        // Built-in conservative inscribed solid boxes for software occlusion culling.
        meshes[MeshKind::Block as usize].occluder = Some((Vec3::splat(-0.5), Vec3::splat(0.5)));
        meshes[MeshKind::Ball as usize].occluder = Some((Vec3::splat(-0.265), Vec3::splat(0.265)));
        meshes[MeshKind::Cylinder as usize].occluder =
            Some((Vec3::new(-0.5, -0.34, -0.34), Vec3::new(0.5, 0.34, 0.34)));

        let instance_cap = 1024;
        let line_cap = 4096;
        let pixel_probe = crate::pixel_probe::PixelProbe::new(&caps);
        let mut r = Renderer {
            pipelines: [None, None, None],
            probe_pipelines: [None, None, None],
            pixel_probe,
            probe_samples,
            pipelines_pending: [None, None, None],
            terrain_layout: terrain_bgl,
            skin: crate::skin_gpu::SkinGpu::new(device, caps.compute()),
            left_box: Default::default(),
            left_count: 0,
            pose_count: 0,
            reposed: Default::default(),
            freed_at: Default::default(),
            gui_fog: ([0.0, 1e9, 0.0, 0.0], [0.0; 3]),
            gui_exposure: 1.0,
            gui_sun: Default::default(),
            gui_lightgrid: [0.0; 4],
            gui_sun_params: [0.0, 580.0, 0.05, 0.0],
            gui_lighting: Default::default(),
            gui_n_lights: 0,
            postfx: crate::postfx::PostFx::new(device, queue, HDR_FORMAT, DISPLAY_FORMAT),
            last_postfx: crate::postfx::PostFxParams::default(),
            world_gui: [None, None, None],
            highlight: [None, None, None],
            forcefield: [None, None, None],
            adorn: [None, None, None],
            last_view_proj: Mat4::IDENTITY,
            last_cam_pos: Vec3::ZERO,
            last_cull_vp: Mat4::IDENTITY,
            #[cfg(not(target_arch = "wasm32"))]
            soft_tiles: None,
            glass_layout,
            depth_copy: std::sync::OnceLock::new(),
            before_open,
            prepared: None,
            shown: false,
            #[cfg(target_arch = "wasm32")]
            warm_climb: false,
            kinds: Default::default(),
            tier: None,
            skipped: 0,
            clouds_asked: Default::default(),
            material_epoch: Instant::now(),
            post_due: false,
            post_encoder: None,
            shadow,
            shadow_cutout,
            sun_cache,
            terrain_shadow,
            terrain_shadow_back,
            terrain_params_buf,
            terrain_bg,
            terrain_chunks: HashMap::new(),
            terrain_lod_chunks: HashMap::new(),
            terrain_grass: HashMap::new(),
            terrain_water_chunks: HashMap::new(),
            terrain_lod_water: HashMap::new(),
            terrain_water_instance_buf: {
                let raw = terrain_water_instance_raw(
                    roblox_editor_core::mech::WATER_COLOR_DEFAULT,
                    roblox_editor_core::mech::WATER_TRANSPARENCY_DEFAULT,
                    roblox_editor_core::mech::WATER_REFLECTANCE_DEFAULT,
                );
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("terrain water instance"),
                    contents: bytemuck::bytes_of(&raw),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                })
            },
            terrain_stream: Default::default(),
            grass_shadow_gen: 0,
            last_grass_shadow_gen: 0,
            globals_buf,
            globals_bg,
            shadow_globals_bg,
            lshadow,
            lshadow_pipe,
            lshadow_cutout_pipe,
            reduced,
            tight,
            caps,
            msaa_unavailable: false,
            static_gen: 0,
            caster_gen: 0,
            mesh_gen: 0,
            caster_flushes: 0,
            dynamic_caster_dirty: Vec::new(),
            view_light: view_lighting::Images {
                owner: Default::default(), discs: Default::default(),
                sky_globals, sky_view, sky_base_raw: None, sky_gen: 0,
                sky_env_key: None, sky_env_job: None,
                lightgrid_view, localgrid_view, lightocc_view, grid_uploads: Vec::new(),
                grid_gen: 0, local_gen: 0, content: Default::default(), detached: false,
                ground: Default::default(),
            },
            globals_layout: bgl,
            lights_buf,
            light_cells_buf,
            light_selection: crate::light_cells::Selection::default(),
            direct: DirectLights::default(),
            main_lights: Vec::new(),
            lights_displaced: false,
            blend_bytes: Vec::new(),
            sun_blends: Vec::new(),
            shadow_tex,
            shadow_view,
            sun,
            clouds: [None, None, None],
            page_clouds: None,
            probe_gen: 0,
            indoor_view,
            probe,
            probe_globals_bg,
            brdf_view,
            sky_sampler,
            lut_token: 0,
            lut_view: None,
            lut_pending: false,
            studs_view,
            studs_sampler,
            low_material_sampler,
            materials,
            material_uploads: 0,
            material_deferred: false,
            sky_size: 0,
            meshes,
            free_skin_slots: Vec::new(),
            live_meshes: Default::default(),
            pool: MeshPool::new(queue),
            cull_alias: HashMap::new(),
            wire_indices: HashMap::new(),
            wire_seq: None,
            tex_layout,
            sampler,
            textures: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            part_alpha: std::sync::OnceLock::new(),
            texture_slot_bytes: Vec::new(),
            slot_textures: Vec::new(),
            relief_textures: HashSet::new(),
            texture_vram_bytes: 0,
            texture_vram_budget,
            texture_budget_warned: false,
            texture_lowered: None,
            pending_upload_bytes: 0,
            surface_staging,
            black_view,
            instance_buf: Self::make_buf(
                device,
                "instances",
                instance_cap * std::mem::size_of::<InstanceRaw>(),
            ),
            instance_cap,
            static_buf: Self::make_static_buf(device, instance_cap * std::mem::size_of::<InstanceRaw>()),
            static_cap: instance_cap,
            items: RefMap::default(),
            items_generation: 0,
            per_frame: RefSet::default(),
            dyn_occluders: RefSet::default(),
            vf: Default::default(),
            st: StaticLayout::default(),
            occlusion: crate::occlusion::OcclusionBuffer::new(),
            last_quiet_scan: Instant::now(),
            moved_at: None,
            stats: RenderStats::default(),
            water_clock: Default::default(),
            water_normals: Default::default(),
            line_buf: Self::make_buf(
                device,
                "lines",
                line_cap * std::mem::size_of::<LineVertex>(),
            ),
            line_cap,
            target: None,
            texture_id: None,
            extra_viewports: HashMap::new(),
            preserve_shadow_cache: false,
            sun_casters: [[0; 2]; crate::sun_shadow::CASCADES],
            sun_shadowed: false,
            cull_scratch: CullScratch::default(),
        };
        r.add_texture(device, queue, 1, 1, &[255, 255, 255, 255]);
        let one_sample_likely = roblox_editor_core::roblox_editor_settings::weak_gpu()
            || roblox_editor_core::roblox_editor_settings::performance_value("quality") == "automatic"
            || roblox_editor_core::roblox_editor_settings::performance_value("detail") == "low";
        // On a backend that already starts at one sample (OpenGL) the prebuilt
        // set is the viewport's own: compiling it on a second thread holds the
        // shared GL context, and wgpu-hal's context lock gives up after 1 s
        // ("Could not lock adapter context").
        let start = startup_samples(&r.caps);
        if !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))
            && !crate::gpu_caps::single_context_backend(device)
            && start != 1
            && std::env::var_os("ROBLOX_EDITOR_NO_PIPELINE_PREBUILD").is_none()
        {
            // The set the first frame draws with, made while the window,
            // the place and the first frame's draw lists are (0.7 s with
            // a primed pipeline cache, seconds without, that frame waited
            // for: measured); and the one-sample set for a session that
            // will draw with it (Automatic on a weak GPU, Low).
            let sets: &[u32] = if one_sample_likely { &[start, 1] } else { &[start] };
            for &samples in sets {
                let (device, queue) = (device.clone(), queue.clone());
                let (g, t, gl, tr, reduced, tight, clamp, storage_lights, full_mat) = (
                    r.globals_layout.clone(),
                    r.tex_layout.clone(),
                    r.glass_layout.clone(),
                    r.terrain_layout.clone(),
                    r.reduced,
                    r.tight,
                    r.caps.depth_bias_clamp(),
                    r.caps.storage_buffers(),
                    full_mat_params(&r.caps),
                );
                let (tx, rx) = std::sync::mpsc::channel();
                let Some(gpu) = crate::render_thread::gpu_work() else { break };
                let spawned = crate::own_thread::spawn("roblox-editor-pipelines", Some(crate::SHADER_STACK_SIZE), move || {
                    let _gpu = gpu;
                    let (device, queue, g, t, gl, tr, tx) = (device, queue, g, t, gl, tr, tx);
                    let made = ViewportPipelines::new(&device, &queue, &g, &t, &gl, &tr, samples, reduced, tight, clamp, storage_lights, full_mat, None);
                    made.warm_all(&device);
                    let _ = tx.send(made);
                });
                if spawned {
                    r.pipelines_pending[sample_slot(samples)] = Some(rx);
                }
            }
        }
        r
    }

    /// The last frame as shown (RGBA8, top row first): width, height,
    /// pixels. Waits for the GPU; for tests.
    pub fn read_frame(&self, rs: &egui_wgpu::RenderState) -> Option<(u32, u32, Vec<u8>)> {
        // (the frame's commands are submitted before the copy)
        crate::render_thread::wait();
        let target = self.target.as_ref()?;
        let [w, h] = target.size;
        let row = (w * 4).div_ceil(256) * 256;
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read frame"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = rs
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("read frame"),
            });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.display,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        rs.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        crate::gpu_health::wait(&rs.device).ok()?;
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let o = (y * row) as usize;
            out.extend_from_slice(&data[o..o + (w * 4) as usize]);
        }
        drop(data);
        buf.unmap();
        Some((w, h, out))
    }

    /// Non-blocking GPU readback of the last rendered frame (RGBA8, top row first).
    /// Works on `wasm32` WebGPU/WebGL2 where synchronous `device.poll(Wait)` cannot block.
    pub fn read_frame_async(
        &self,
        rs: &egui_wgpu::RenderState,
    ) -> Option<std::sync::mpsc::Receiver<Result<(u32, u32, Vec<u8>), String>>> {
        let target = self.target.as_ref()?;
        let [w, h] = target.size;
        if w == 0 || h == 0 {
            return None;
        }
        let row = (w * 4).div_ceil(256) * 256;
        let buf = std::sync::Arc::new(rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read frame async"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        }));
        let mut enc = rs
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("read frame async"),
            });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target.display,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        rs.queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        let buf_cb = buf.clone();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |res| {
            let outcome = res
                .map_err(|e| format!("GPU readback map failed: {e:?}"))
                .and_then(|()| {
                    let slice = buf_cb.slice(..);
                    let data = slice
                        .get_mapped_range()
                        .map_err(|e| format!("GPU readback range failed: {e:?}"))?;
                    let mut out = Vec::with_capacity((w * h * 4) as usize);
                    for y in 0..h {
                        let o = (y * row) as usize;
                        out.extend_from_slice(&data[o..o + (w * 4) as usize]);
                    }
                    drop(data);
                    buf_cb.unmap();
                    Ok((w, h, out))
                });
            let _ = tx.send(outcome);
        });
        let _ = rs.device.poll(wgpu::PollType::Poll);
        Some(rx)
    }

    /// Bumps whenever the static scene is rebuilt: the scene environment
    /// probe's world revision (env_probe.rs).
    pub fn static_gen(&self) -> u64 {
        self.static_gen
    }

    /// The environment sampled when drawing a room face. Camera and shadow
    /// slot selection, visible light count, post effects and the probe's own
    /// blend are deliberately absent. Changes to those can be caused by drawing
    /// the probe itself. The face pass replaces the camera and clears the blend.
    pub fn probe_lighting(&self, g: &Globals, assets: u64, voxel_lights: bool) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        (assets, self.material_layers(), self.probe_gen, self.view_light.grid_gen, self.view_light.sky_gen,
            self.view_light.sky_env_key.map(|key| key.1)).hash(&mut h);
        if voxel_lights || g.sun_color[3] != 0.0 {
            self.view_light.local_gen.hash(&mut h);
        }
        let rows = [
            g.sun_dir, g.sun_color, g.lamp1, g.ambient, g.outdoor, g.low_ambient,
            g.low_outdoor, g.sky_top, g.sky_horizon, g.atmos, g.atmos_sky,
            g.atmos_glare, g.fog, g.fog_color, g.lightgrid, g.perf,
        ];
        for row in rows.iter().chain(&g.env).chain(&g.env_indoor).chain(&g.sky_grad).chain(&g.atmos_cube) {
            row.map(f32::to_bits).hash(&mut h);
        }
        [g.env_spec[0], g.env_spec[1], g.env_spec[2], g.bloom[2], g.params[3]]
            .map(f32::to_bits).hash(&mut h);
        h.finish()
    }

    /// Raw RGBA16Float scene before bloom/tone, for render diagnostics.
    pub fn read_hdr(&self, rs: &egui_wgpu::RenderState) -> Option<(u32, u32, Vec<u8>)> {
        let target = self.target.as_ref()?;
        {
            if let Ok(path) = std::env::var("ROBLOX_EDITOR_DUMP_HDR") {
                if let Some((bloom_tex, bright_cap, half)) = self.postfx.bloom_dump_textures() {
                    if let Some(texture) = bright_cap {
                        if let Some((w, h, data)) = self.read_hdr_texture(rs, texture, half) {
                            let _ = std::fs::write(format!("{path}.extract-{w}x{h}"), data);
                        }
                    }
                    if let Some((w, h, data)) = self.read_hdr_texture(rs, bloom_tex, half) {
                        let _ = std::fs::write(format!("{path}.bloom-{w}x{h}"), data);
                    }
                }
                // The scene environment probe's current slot, level 0 (env_probe.rs).
                for f in 0..6 {
                    let size = [env_probe_gpu::SIZE; 2];
                    if let Some((w,h,data)) = self.read_hdr_layer(rs, &self.probe.slots[self.probe.cur], size, f) {
                        let _ = std::fs::write(format!("{path}.probe{f}-{w}x{h}"), data);
                    }
                }
            }
        }
        self.read_hdr_texture(rs, &target.hdr, target.size)
    }

    fn read_hdr_texture(&self, rs: &egui_wgpu::RenderState, texture: &wgpu::Texture, size: [u32; 2]) -> Option<(u32,u32,Vec<u8>)> {
        self.read_hdr_layer(rs, texture, size, 0)
    }

    fn read_hdr_layer(&self, rs: &egui_wgpu::RenderState, texture: &wgpu::Texture, size: [u32; 2], layer: u32) -> Option<(u32,u32,Vec<u8>)> {
        crate::render_thread::wait();
        let [w, h] = size;
        let encoded_10a2 = texture.format() == SCENE_FORMAT;
        let bpp = if encoded_10a2 { 4 } else { 8 };
        let row = (w * bpp).div_ceil(256) * 256;
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read HDR"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = rs
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("read HDR"),
            });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        rs.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        crate::gpu_health::wait(&rs.device).ok()?;
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 8) as usize);
        if encoded_10a2 {
            let inv_k = 4.0 / self.gui_exposure.max(1e-4);
            let f32_to_f16 = |v: f32| -> u16 {
                let bits = v.to_bits();
                let sign = ((bits >> 16) & 0x8000) as u16;
                let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
                let mant = bits & 0x007f_ffff;
                if exp <= 0 {
                    sign
                } else if exp >= 31 {
                    sign | 0x7c00
                } else {
                    sign | ((exp as u16) << 10) | ((mant >> 13) as u16)
                }
            };
            for y in 0..h {
                let o = (y * row) as usize;
                for px in data[o..o + (w * 4) as usize].chunks_exact(4) {
                    let word = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
                    let r = (word & 0x3ff) as f32 / 1023.0;
                    let g = ((word >> 10) & 0x3ff) as f32 / 1023.0;
                    let b = ((word >> 20) & 0x3ff) as f32 / 1023.0;
                    let a = ((word >> 30) & 0x3) as f32 / 3.0;
                    for c in [r * r * inv_k, g * g * inv_k, b * b * inv_k, a] {
                        out.extend_from_slice(&f32_to_f16(c).to_le_bytes());
                    }
                }
            }
        } else {
            for y in 0..h {
                let o = (y * row) as usize;
                out.extend_from_slice(&data[o..o + (w * 8) as usize]);
            }
        }
        drop(data);
        buf.unmap();
        Some((w, h, out))
    }

    /// Uploads an RGBA8 (sRGB) image; returns its index for [`PartDraw::texture`].
    pub fn add_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> u32 {
        self.add_texture_emissive(device, queue, width, height, rgba, None)
    }

    /// A texture with a SurfaceAppearance emissive mask (RGBA8, its own size;
    /// read as data, not sRGB).
    pub fn add_texture_emissive(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        rgba: &[u8],
        mask: Option<(u32, u32, &[u8])>,
    ) -> u32 {
        self.add_texture_surface(device, queue, width, height, rgba, mask, None)
    }

    /// The largest side a part texture is uploaded at now: lower on
    /// low-VRAM GPUs, after an out-of-memory event, and as part textures
    /// fill their VRAM budget. Larger pictures drop their top mip levels.
    pub fn texture_max_dim(&self) -> u32 {
        let mut max_dim = self.caps.initial_texture_max_dim();
        if crate::gpu_health::oom_seen() {
            max_dim = max_dim.min(128);
        }
        // (a capture has made each surface for no more than it shows, and says which
        // the rest of the budget does not hold: `add_texture_surface`)
        let shared = !roblox_editor_core::assets::sync_decode();
        if shared && !self.textures.is_empty() && self.texture_vram_budget < usize::MAX {
            let used = self.texture_vram_bytes;
            let budget = self.texture_vram_budget.max(1);
            if used.saturating_mul(2) >= budget {
                max_dim = max_dim.min(shared_upload_side(budget - used.min(budget)));
            }
        }
        max_dim
    }

    /// A preview or unfinished colour map cannot describe a cached cutout.
    pub fn pending_cutout(&self, slot: u32) -> bool {
        matches!(self.slot_textures.get(slot as usize), Some(Some(t)) if t.base[0] != 0 || (t.color.width() == 1 && t.color.height() == 1))
    }

    /// A file surface with a known screen footprint can use the room its old
    /// slot gives back. The generic streaming limit reserves room for many
    /// unknown images and would prevent a close-up even after moving away
    /// from the first large texture.
    pub fn screen_texture_side(&self, slot: Option<u32>) -> u32 {
        if crate::gpu_health::oom_seen() {
            return self.texture_max_dim();
        }
        let cap = self.caps.limits.max_texture_dimension_2d;
        let Some(i) = slot.map(|i| i as usize) else { return cap };
        let Some(Some(held)) = self.slot_textures.get(i) else { return cap };
        let Some((color, packed, mask, _)) = held.limited else { return cap };
        let available = self.texture_vram_budget.saturating_sub(self.texture_vram_bytes.saturating_sub(self.texture_slot_bytes[i]));
        surface_upload_limit(cap, available, color, packed, mask)
    }

    /// Bytes to reclaim from surfaces now outside the view or farther away.
    pub fn texture_trim_bytes(&self, limited: bool) -> Option<usize> {
        surface_trim_bytes(self.texture_vram_bytes, self.texture_vram_budget, limited || crate::gpu_health::oom_seen())
    }

    /// The sides that the last surface was given and got, when the budget did not
    /// hold it whole (`add_texture_surface`).
    pub fn take_lowered(&mut self) -> Option<(u32, u32)> {
        self.texture_lowered.take()
    }

    /// Writes new pixels of a map (with its mip levels) into the texture that
    /// slot `index` is drawn from; false when that has another shape.
    pub fn write_texture_map(&self, queue: &wgpu::Queue, index: u32, map: &roblox_editor_core::assets::LiveMap) -> bool {
        use roblox_editor_core::assets::LiveMap;
        let Some(held) = self.slot_textures.get(index as usize).and_then(Option::as_ref) else { return false };
        let (texture, w, h, chain) = match map {
            LiveMap::Color(w, h, chain) => (Some(&held.color), *w, *h, chain),
            LiveMap::Packed(w, h, chain) => (Some(&held.packed), *w, *h, chain),
            LiveMap::Mask(w, h, chain) => (held.mask.as_ref(), *w, *h, chain),
        };
        let Some(texture) = texture else { return false };
        // (a slot made smaller than its picture has fewer levels of it)
        let (w, h, levels, chain) = downscale_mip_chain(w, h, mip_levels(w, h), chain, texture.width().max(texture.height()));
        if (w, h, levels) != (texture.width(), texture.height(), texture.mip_level_count()) {
            return false;
        }
        let mut at = 0;
        for level in 0..levels {
            let (lw, lh) = ((w >> level).max(1), (h >> level).max(1));
            let bytes = (lw * lh * 4) as usize;
            let Some(pixels) = chain.get(at..at + bytes) else { return false };
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture, mip_level: level, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                pixels,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(lw * 4), rows_per_image: Some(lh) },
                wgpu::Extent3d { width: lw, height: lh, depth_or_array_layers: 1 },
            );
            at += bytes;
        }
        true
    }

    pub fn add_texture_surface(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue,
        width: u32, height: u32, rgba: &[u8],
        mask: Option<(u32, u32, &[u8])>, surface: Option<(u32, u32, &[u8])>,
    ) -> u32 {
        let reuse = REUSE_TEXTURE_SLOT.with(|c| c.take());
        self.upload_surface(device, queue, width, height, rgba, mask, surface, self.texture_max_dim(), reuse, usize::MAX).0
    }

    /// The camera chose these chains. Reserve their actual resident size
    /// once and keep writing to that allocation as the frame budget allows.
    pub fn add_screen_surface(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue,
        c: &roblox_editor_core::assets::Composite, slot: Option<u32>, room: usize,
    ) -> (u32, usize, bool) {
        let mask = c.mask.as_ref().map(|m| (m.width, m.height, m.pixels.as_slice()));
        let surface = c.packed.as_ref().map(|(w, h, p)| (*w, *h, p.as_slice()));
        if c.transferred > 0 {
            let i = slot.expect("a partial texture has a slot");
            let held = self.slot_textures[i as usize].as_ref().expect("a partial texture is resident");
            let maps = [c.image.pixels.as_slice(), surface.map_or(&[128, 128, 255, 0], |s| s.2), mask.map_or(&[], |m| m.2)];
            let (written, base) = held.write_levels(self.surface_staging.batch(device, queue), maps, c.transferred, room);
            self.texture_lowered = held.limited.map(|(_, _, _, sides)| sides);
            if held.base != base {
                self.textures[i as usize] = self.bind_surface(device, held, base);
                self.slot_textures[i as usize].as_mut().unwrap().base = base;
                self.vf.touch_users(|(_, texture)| texture == i as usize);
            }
            return (i, written, base == [0; 3]);
        }
        self.upload_surface(device, queue, c.image.width, c.image.height, &c.image.pixels, mask, surface,
            self.screen_texture_side(None), slot, room)
    }

    #[allow(clippy::too_many_arguments)]
    fn upload_surface(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue,
        width: u32, height: u32, rgba: &[u8],
        mask: Option<(u32, u32, &[u8])>, surface: Option<(u32, u32, &[u8])>,
        cap: u32, reuse: Option<u32>, room: usize,
    ) -> (u32, usize, bool) {
        let has_relief = surface.is_some();
        let fallback_slot = reuse.filter(|&i| (i as usize) < self.textures.len()).unwrap_or(0);
        // A replacement releases its previous resident bytes. Charge the new
        // set as a whole before allocating any of its three textures.
        let old = reuse.and_then(|i| self.texture_slot_bytes.get(i as usize)).copied().unwrap_or(0);
        let available = self.texture_vram_budget.saturating_sub(self.texture_vram_bytes.saturating_sub(old));
        let surface_size = surface.map_or((1, 1), |(w, h, _)| (w, h));
        let mask_size = mask.map(|(w, h, _)| (w, h));
        let max_dim = surface_upload_limit(
            cap.min(device.limits().max_texture_dimension_2d),
            available, (width, height), surface_size, mask_size,
        );
        let whole = width.max(height).max(surface_size.0).max(surface_size.1);
        let whole = whole.max(mask_size.map_or(0, |(w, h)| w.max(h)));
        self.texture_lowered = (max_dim < whole).then_some((whole, max_dim));
        let limited = self.texture_lowered.map(|sides| ((width, height), surface_size, mask_size, sides));
        if !self.textures.is_empty() && available < (if mask.is_some() { 12 } else { 8 }) {
            if !self.texture_budget_warned {
                self.texture_budget_warned = true;
                log::warn!(
                    target: "roblox_editor::gpu",
                    "part texture VRAM budget reached ({} / {} MiB); falling back to solid colours for additional textures",
                    self.texture_vram_bytes >> 20,
                    self.texture_vram_budget >> 20,
                );
            }
            self.texture_lowered = Some((whole, 0));
            return (fallback_slot, 0, true);
        }
        let (sw0, sh0, sp) = surface.unwrap_or((1, 1, &[128, 128, 255, 0]));
        let (sw0, sh0) = (sw0.max(1), sh0.max(1));
        let s_full_levels = mip_levels(sw0, sh0);
        let (surface_mips, s_levels) = if sp.len() == (sw0 * sh0 * 4) as usize {
            (std::borrow::Cow::Owned(roblox_editor_core::texture::data_mip_chain(sw0, sh0, sp)), s_full_levels)
        } else {
            let full_size: usize = (0..s_full_levels)
                .map(|l| ((sw0 >> l).max(1) * (sh0 >> l).max(1) * 4) as usize)
                .sum();
            let levels = if sp.len() == full_size { s_full_levels } else { 1 };
            (std::borrow::Cow::Borrowed(sp), levels)
        };
        let (sw, sh, s_levels, surface_slice) =
            downscale_mip_chain(sw0, sh0, s_levels, &surface_mips, max_dim);

        // (with its mips, or fine lines of light flicker far away)
        let mask_chain = mask.map(|(mw, mh, px)| {
            let (mw, mh) = (mw.max(1), mh.max(1));
            let chain = if px.len() == (mw * mh * 4) as usize {
                std::borrow::Cow::Owned(roblox_editor_core::texture::data_mip_chain(mw, mh, px))
            } else {
                std::borrow::Cow::Borrowed(px)
            };
            (mw, mh, chain)
        });
        let mask_down = mask_chain.as_ref().map(|(mw, mh, chain)| downscale_mip_chain(*mw, *mh, mip_levels(*mw, *mh), chain, max_dim));

        let (w0, h0) = (width.max(1), height.max(1));
        let full_levels = mip_levels(w0, h0);
        let (mips, levels) = if rgba.len() == (w0 * h0 * 4) as usize {
            let ready = roblox_editor_core::texture::ready_mips(rgba);
            let mips = ready.unwrap_or_else(|| roblox_editor_core::texture::mip_chain(w0, h0, rgba));
            (std::borrow::Cow::Owned(mips), full_levels)
        } else {
            let full_size: usize = (0..full_levels).map(|level| {
                ((w0 >> level).max(1) * (h0 >> level).max(1) * 4) as usize
            }).sum();
            let levels = if rgba.len() == full_size { full_levels } else { 1 };
            (std::borrow::Cow::Borrowed(rgba), levels)
        };
        let (w, h, levels, mips_slice) = downscale_mip_chain(w0, h0, levels, &mips, max_dim);

        // Guard texture + bind group creation so an OutOfMemory failure never
        // pushes an invalid BindGroup into `self.textures` (which would
        // invalidate the entire main 3D CommandEncoder and freeze the world).
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);

        let make = |label, width, height, mip_level_count, format| device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count, sample_count: 1, dimension: wgpu::TextureDimension::D2, format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let linear = wgpu::TextureFormat::Rgba8Unorm;
        let mut held = SlotTextures {
            color: make("part texture", w, h, levels, wgpu::TextureFormat::Rgba8UnormSrgb),
            packed: make("SurfaceAppearance normal roughness metalness", sw, sh, s_levels, linear),
            mask: mask_down.map(|(w, h, levels, _)| make("emissive mask", w, h, levels, linear)),
            limited,
            base: [0; 3],
        };
        let maps = [mips_slice, surface_slice, mask_down.map_or(&[], |m| m.3)];
        let uploaded = maps.iter().map(|p| p.len()).sum::<usize>();
        let (written, base) = held.write_levels(self.surface_staging.batch(device, queue), maps, 0, room);
        held.base = base;
        let done = base == [0; 3];
        let bg = self.bind_surface(device, &held, base);

        let val_err = crate::gpu_caps::pop_error_scope(val_scope);
        let oom_err = crate::gpu_caps::pop_error_scope(oom_scope);
        if let Some(err) = oom_err {
            crate::gpu_health::mark_oom("part texture", &err.to_string());
            return (fallback_slot, 0, true);
        }
        if let Some(err) = val_err {
            log::warn!(target: "roblox_editor::gpu", "part texture upload failed: {err}");
            return (fallback_slot, 0, true);
        }

        self.pending_upload_bytes += written;
        let upload_flush_limit = if cfg!(any(target_os = "ios", target_os = "android")) {
            8 * 1024 * 1024
        } else {
            32 * 1024 * 1024
        };
        if self.pending_upload_bytes >= upload_flush_limit {
            // The staging copies go to the GPU now; they are freed once it
            // has run them. Only a GPU short of memory (low VRAM, iOS Jetsam
            // limits, or after an OOM) also waits for that here: the wait held
            // the frame for as long as the GPU's queued frames took, 8-50 ms
            // on a lobby whose textures stream in (measured at 2560x1440).
            queue.submit(std::iter::empty());
            if cfg!(any(target_os = "ios", target_os = "android")) || self.caps.is_low_vram() || crate::gpu_health::oom_seen() {
                let _ = crate::gpu_health::wait(device);
            }
            self.pending_upload_bytes = 0;
        }
        // An EditableImage texture re-uploaded: into its old slot (the old
        // bind group and its textures are freed), not a new one.
        if let Some(i) = reuse {
            if let Some(slot) = self.textures.get_mut(i as usize) {
                *slot = bg;
                if let Some(target) = self.slot_textures.get_mut(i as usize) {
                    *target = Some(held);
                }
                if let Some(old_bytes) = self.texture_slot_bytes.get_mut(i as usize) {
                    self.texture_vram_bytes = self.texture_vram_bytes.saturating_sub(*old_bytes) + uploaded;
                    *old_bytes = uploaded;
                }
                if has_relief {
                    self.relief_textures.insert(i as usize);
                } else {
                    self.relief_textures.remove(&(i as usize));
                }
                self.vf.touch_users(|(_, texture)| texture == i as usize);
                return (i, written, done);
            }
        }
        if has_relief {
            self.relief_textures.insert(self.textures.len());
        }
        self.textures.push(bg);
        self.slot_textures.resize_with(self.textures.len() - 1, || None);
        self.slot_textures.push(Some(held));
        self.texture_slot_bytes.push(uploaded);
        self.texture_vram_bytes += uploaded;
        ((self.textures.len() - 1) as u32, written, done)
    }

    fn bind_surface(&self, device: &wgpu::Device, held: &SlotTextures, base: [u32; 3]) -> wgpu::BindGroup {
        let from = |base_mip_level| wgpu::TextureViewDescriptor { base_mip_level, ..Default::default() };
        let view = held.color.create_view(&from(base[0]));
        let surface_view = held.packed.create_view(&from(base[1]));
        let mask_view = held.mask.as_ref().map(|t| t.create_view(&from(base[2])));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("part texture"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(
                        mask_view.as_ref().unwrap_or(&self.black_view),
                    ),
                },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&surface_view) },
            ],
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn globals_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        lights: &wgpu::Buffer,
        light_cells: &wgpu::Buffer,
        sky: &wgpu::TextureView,
        sky_sampler: &wgpu::Sampler,
        shadow: &wgpu::TextureView,
        lightgrid: &wgpu::TextureView,
        lightocc: &wgpu::TextureView,
        localgrid: &wgpu::TextureView,
        studs: &wgpu::TextureView,
        studs_sampler: &wgpu::Sampler,
        low_material_sampler: &wgpu::Sampler,
        materials: &MaterialArrays,
        indoor: &wgpu::TextureView,
        indoor_next: &wgpu::TextureView,
        brdf: &wgpu::TextureView,
        lshadow: &LightShadows,
        reduced: bool,
        tight: bool,
    ) -> wgpu::BindGroup {
        use wgpu::BindingResource as B;
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout,
            entries: &reduce_bindings(reduced, tight, vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 23,
                    resource: light_cells.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: B::TextureView(sky),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: B::Sampler(sky_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: B::TextureView(shadow),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: B::TextureView(studs),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: B::Sampler(studs_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 22,
                    resource: B::Sampler(low_material_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: B::TextureView(&materials.albedo_view),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: B::TextureView(&materials.surface_view),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: B::TextureView(lightgrid),
                },
                wgpu::BindGroupEntry {
                    binding: 12,
                    resource: B::TextureView(lightocc),
                },
                wgpu::BindGroupEntry {
                    binding: 13,
                    resource: B::TextureView(indoor),
                },
                wgpu::BindGroupEntry {
                    binding: 21,
                    resource: B::TextureView(indoor_next),
                },
                wgpu::BindGroupEntry {
                    binding: 14,
                    resource: B::TextureView(brdf),
                },
                wgpu::BindGroupEntry {
                    binding: 15,
                    resource: B::TextureView(&lshadow.moments_view),
                },
                wgpu::BindGroupEntry {
                    binding: 16,
                    resource: B::Sampler(&lshadow.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 17,
                    resource: lshadow.slots_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 18,
                    resource: materials.params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry { binding: 20, resource: B::TextureView(localgrid) },
                wgpu::BindGroupEntry {
                    binding: 19,
                    resource: B::TextureView(&materials.emission_view),
                },
            ], |e| e.binding),
        })
    }

    /// Studio's split-sum environment BRDF table: PlatformContent
    /// textures/brdfLUT.dds, 256 × 256 R16G16_FLOAT (DX10 header), read by the
    /// part shaders at (roughness, N·V) as PrecomputedBRDFTexture. Without the
    /// file a 1×1 (1, 0): Fresnel F0 alone.
    fn brdf_lut_view(device: &wgpu::Device, queue: &wgpu::Queue) -> wgpu::TextureView {
        let file = roblox_editor_core::assets::read_local_bytes("rbxasset://textures/brdfLUT.dds", None);
        let parsed = file.and_then(|b| {
            if b.len() < 148 || &b[0..4] != b"DDS " || &b[84..88] != b"DX10" {
                return None;
            }
            let h = u32::from_le_bytes(b[12..16].try_into().ok()?);
            let w = u32::from_le_bytes(b[16..20].try_into().ok()?);
            let fmt = u32::from_le_bytes(b[128..132].try_into().ok()?);
            let n = (w * h * 4) as usize;
            // DXGI_FORMAT_R16G16_FLOAT = 34.
            (fmt == 34 && b.len() >= 148 + n).then(|| (w, h, b[148..148 + n].to_vec()))
        });
        // (f16 1.0 = 0x3C00)
        let (w, h, data) = parsed.unwrap_or((1, 1, vec![0x00, 0x3C, 0, 0]));
        device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("brdf lut"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rg16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &data,
            )
            .create_view(&Default::default())
    }

    /// Sets Studio's indoor environment cube (textures/sky/indoor512, faces
    /// in wgpu's cube order like `set_sky`).
    pub fn set_indoor(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: u32, faces: &[Vec<u8>; 6]) {
        let (_, view) = Self::cube_view(device, queue, size, faces);
        self.indoor_view = view;
        // Both probe slots start as this cube (env_probe_gpu fill_default).
        self.probe.fill_default(device, queue, &self.indoor_view, size);
        self.probe_gen = self.probe_gen.wrapping_add(1);
        self.rebind_globals(device);
    }

    /// A cube texture from six square RGBA8 faces in wgpu's order
    /// (+X, −X, +Y, −Y, +Z, −Z). Texels stay gamma-encoded; the shader
    /// squares them as Studio does.
    fn cube_view(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: u32,
        faces: &[Vec<u8>; 6],
    ) -> (wgpu::Texture, wgpu::TextureView) {
        // Each face with its mip chain (layer-major): the sky's reflection
        // on rough parts reads a blurred level (shader.wgsl sky_rough).
        let data = cube_mips(size, faces);
        Self::cube_view_mipped(device, queue, size, &data)
    }

    /// A cube texture from faces already with their mip chains (cube_mips).
    fn cube_view_mipped(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: u32,
        data: &[u8],
    ) -> (wgpu::Texture, wgpu::TextureView) {
        let tex = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("sky"),
                size: wgpu::Extent3d {
                    width: size,
                    height: size,
                    depth_or_array_layers: 6,
                },
                mip_level_count: mip_levels(size, size),
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            data,
        );
        let view = tex.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::Cube),
            ..Default::default()
        });
        (tex, view)
    }

    fn sky_globals_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        let frag = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky globals"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                frag(2, wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::Cube,
                    multisampled: false,
                }),
                frag(3, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        })
    }

    fn sky_globals_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        globals: &wgpu::Buffer,
        sky: &wgpu::TextureView,
        sky_sampler: &wgpu::Sampler,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sky globals"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(sky) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sky_sampler) },
            ],
        })
    }

    fn rebind_globals(&mut self, device: &wgpu::Device) {
        self.vf.globals_gen = self.vf.globals_gen.wrapping_add(1);
        self.rebind_view_images(device);
    }

    fn rebind_view(&mut self, device: &wgpu::Device) {
        // Only a replacement of the main images invalidates ViewportFrames.
        if self.view_light.detached {
            self.rebind_view_images(device);
        } else {
            self.rebind_globals(device);
        }
    }

    fn rebind_view_images(&mut self, device: &wgpu::Device) {
        if let Some((layout, bg)) = &mut self.view_light.sky_globals {
            *bg = Self::sky_globals_group(device, layout, &self.globals_buf, &self.view_light.sky_view, &self.sky_sampler);
        }
        self.rebind_room_groups(device);
    }

    fn rebind_room_groups(&mut self, device: &wgpu::Device) {
        self.globals_bg = self.view_group(device, &self.globals_buf);
        self.probe_globals_bg = self.view_group(device, &self.probe.globals_buf);
    }

    fn view_group(&self, device: &wgpu::Device, buffer: &wgpu::Buffer) -> wgpu::BindGroup {
        Self::globals_group(
            device,
            &self.globals_layout,
            buffer,
            &self.lights_buf,
            &self.light_cells_buf,
            &self.view_light.sky_view,
            &self.sky_sampler,
            &self.sun.atlas_view,
            &self.view_light.lightgrid_view,
            &self.view_light.lightocc_view,
            &self.view_light.localgrid_view,
            &self.studs_view,
            &self.studs_sampler,
            &self.low_material_sampler,
            &self.materials,
            &self.probe.slot_views[self.probe.cur],
            &self.probe.slot_views[self.probe.next()],
            &self.brdf_view,
            &self.lshadow,
            self.reduced,
            self.tight,
        )
    }

    fn reflected_scene(
        &self, device: &wgpu::Device, target: &Target, wet: Option<&wgpu::TextureView>,
    ) -> wgpu::BindGroup {
        let history = &target.ssao_scene_half_view;
        let entries = [
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(history) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&target.ssao_depth_view) },
            wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(wet.unwrap_or(history)) },
        ];
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("surface lighting"), layout: &self.glass_layout,
            entries: if self.tight { &entries[..2] } else { &entries },
        })
    }

    /// The legacy surface atlas (RGBA8 data: R = diffuse AO, G/B = normal xy,
    /// A = legacy baked-albedo diffuse; neutral `[128, 128, 128, 128]`), using
    /// pre-authored DDS mip levels when provided so far-distance mips fade to
    /// flat neutral without cross-band bleeding.
    fn studs_texture_mips(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mips: &[roblox_editor_core::texture::Rgba],
    ) -> wgpu::TextureView {
        let top = &mips[0];
        let (w, h) = (top.width, top.height);
        let levels = mip_levels(w, h) as usize;
        let mut data = Vec::new();
        let (mut ew, mut eh) = (w, h);
        let mut used = 0usize;
        for mip in mips.iter().take(levels) {
            if mip.width != ew || mip.height != eh || mip.pixels.len() != (ew * eh * 4) as usize {
                break;
            }
            data.extend_from_slice(&mip.pixels);
            used += 1;
            ew = (ew / 2).max(1);
            eh = (eh / 2).max(1);
        }
        if used < levels {
            let last = &mips[used.saturating_sub(1)];
            let tail = roblox_editor_core::texture::data_mip_chain(last.width, last.height, &last.pixels);
            // Skip `last` itself since it was already appended above.
            data.extend_from_slice(&tail[last.pixels.len()..]);
        }
        device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("studs"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: levels as u32,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &data,
            )
            .create_view(&Default::default())
    }

    fn studs_texture(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) -> wgpu::TextureView {
        let top = roblox_editor_core::texture::Rgba {
            width: w,
            height: h,
            pixels: rgba.to_vec(),
        };
        Self::studs_texture_mips(device, queue, &[top])
    }

    /// Legacy surface atlas (128 px wide, four 512 px bands: studs, weld,
    /// inlet, universal; 2 × 8 studs each), with pre-authored mip levels.
    pub fn set_studs_mips(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mips: &[roblox_editor_core::texture::Rgba],
    ) {
        if mips.is_empty() {
            return;
        }
        self.studs_view = Self::studs_texture_mips(device, queue, mips);
        self.rebind_globals(device);
    }

    /// Uploads a single top-level legacy surface atlas (generates mip tail).
    pub fn set_studs(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        w: u32,
        h: u32,
        rgba: &[u8],
    ) {
        self.studs_view = Self::studs_texture(device, queue, w, h, rgba);
        self.rebind_globals(device);
    }

    /// Replaces one terrain chunk's triangles (none = the chunk goes).
    pub fn set_terrain_chunk(
        &mut self,
        device: &wgpu::Device,
        key: [i32; 3],
        verts: &[roblox_editor_core::terrain::TerrainVertex],
    ) {
        let _ = self.set_terrain_chunk_counted(device, key, verts);
    }

    /// Replaces one terrain chunk's triangles and returns the uploaded GPU
    /// buffer byte size (0 when cleared, empty, or OOM-skipped).
    pub fn set_terrain_chunk_counted(
        &mut self,
        device: &wgpu::Device,
        key: [i32; 3],
        verts: &[roblox_editor_core::terrain::TerrainVertex],
    ) -> usize {
        if verts.is_empty() {
            if self.terrain_chunks.remove(&key).is_some() {
                self.static_gen += 1;
                self.caster_gen += 1;
            }
            return 0;
        }
        // (the sun's cascades and the lights' shadow maps hold the terrain)
        self.static_gen += 1;
        self.caster_gen += 1;
        match terrain_chunk_buffer(device, verts) {
            Some(chunk) => {
                self.terrain_chunks.insert(key, chunk);
                std::mem::size_of_val(verts)
            }
            None => {
                self.terrain_chunks.remove(&key);
                0
            }
        }
    }

    /// Replaces one chunk of a coarse terrain level's triangles (none = the
    /// chunk goes): distant terrain, drawn and shadowed with the solid
    /// terrain (`roblox_editor_core::terrain::LodTerrain`).
    pub fn set_terrain_lod_chunk(
        &mut self,
        device: &wgpu::Device,
        level: u8,
        key: [i32; 3],
        verts: &[roblox_editor_core::terrain::TerrainVertex],
    ) {
        let chunk = if verts.is_empty() { None } else { terrain_chunk_buffer(device, verts) };
        let changed = match chunk {
            Some(chunk) => {
                self.terrain_lod_chunks.insert((level, key), chunk);
                true
            }
            None => self.terrain_lod_chunks.remove(&(level, key)).is_some(),
        };
        if changed {
            self.static_gen += 1;
            self.caster_gen += 1;
        }
    }

    /// Updates the uniform instance parameters (color, transparency, reflectance)
    /// shared by all streamed terrain water chunks without remeshing them.
    pub fn set_terrain_water_look(
        &self,
        queue: &wgpu::Queue,
        rgb: [u8; 3],
        transparency: f32,
        reflectance: f32,
    ) {
        let raw = terrain_water_instance_raw(rgb, transparency, reflectance);
        queue.write_buffer(&self.terrain_water_instance_buf, 0, bytemuck::bytes_of(&raw));
    }

    /// Replaces one streamed terrain water chunk's triangles (none = drop and
    /// free its GPU buffer immediately). Returns uploaded GPU buffer bytes.
    ///
    /// Expects `mesh.positions` to already have `WATER_RAY_DROP` applied (as
    /// `terrain::chunk_water_mesh` produces) and writes them in world space
    /// without an extra drop or whole-map normalization.
    pub fn set_terrain_water_chunk(
        &mut self,
        device: &wgpu::Device,
        key: [i32; 3],
        mesh: Option<&roblox_editor_core::terrain::MaterialMesh>,
    ) -> usize {
        match mesh.and_then(|m| water_chunk_buffer(device, m)) {
            Some(chunk) => {
                let bytes = chunk.bytes;
                self.terrain_water_chunks.insert(key, chunk);
                bytes
            }
            None => {
                self.terrain_water_chunks.remove(&key);
                0
            }
        }
    }

    /// Replaces one chunk of a coarse terrain level's water (none = it
    /// goes), drawn with the streamed water (`set_terrain_lod_chunk`).
    pub fn set_terrain_lod_water_chunk(
        &mut self,
        device: &wgpu::Device,
        level: u8,
        key: [i32; 3],
        mesh: Option<&roblox_editor_core::terrain::MaterialMesh>,
    ) {
        match mesh.and_then(|m| water_chunk_buffer(device, m)) {
            Some(chunk) => {
                self.terrain_lod_water.insert((level, key), chunk);
            }
            None => {
                self.terrain_lod_water.remove(&(level, key));
            }
        }
    }

    /// Number of currently resident solid terrain chunks on the GPU.
    pub fn terrain_chunk_count(&self) -> usize {
        self.terrain_chunks.len()
    }

    /// Number of currently resident terrain water chunks on the GPU.
    pub fn terrain_water_chunk_count(&self) -> usize {
        self.terrain_water_chunks.len()
    }

    /// Triangles in the currently resident streamed terrain water chunks.
    pub fn terrain_water_triangles(&self) -> usize {
        self.terrain_water_chunks.values().map(|c| c.count as usize / 3).sum()
    }

    /// Total GPU vertex bytes held by resident streamed terrain water chunks.
    pub fn terrain_water_bytes(&self) -> usize {
        self.terrain_water_chunks.values().map(|c| c.bytes).sum()
    }

    /// GPU bytes of the material arrays: albedo (RGBA8) + surface (RGBA8) +
    /// emission (RG8) = 10 B a texel, × 4/3 for the mips.
    fn material_bytes(&self) -> usize {
        let (size, capacity) = (self.materials.size as usize, self.materials.capacity as usize);
        size * size * 10 * 4 / 3 * capacity
    }

    /// The last frame's cost, for a shot's report.
    pub fn shot_stats(&self, quality: Option<u8>) -> ShotStats {
        const MIB: f64 = 1024.0 * 1024.0;
        ShotStats {
            quality,
            draw_calls: self.stats.draw_calls,
            drawn_instances: self.stats.drawn_instances,
            triangles: self.stats.triangles,
            shadow_casters: if self.sun_shadowed { self.sun_casters.iter().flatten().sum() } else { 0 },
            texture_mib: self.texture_vram_bytes as f64 / MIB,
            material_mib: self.material_bytes() as f64 / MIB,
        }
    }

    /// Compact one-line breakdown of GPU & CPU render buffers (in MiB) for
    /// mobile/iOS Jetsam memory diagnostics.
    pub fn memory_summary(&self) -> String {
        let part_tex_mib = self.texture_vram_bytes >> 20;
        let part_tex_cnt = self.textures.len();
        let mat_size = self.materials.size as u64;
        let mat_cap = self.materials.capacity as u64;
        let mat_mib = self.material_bytes() >> 20;
        let mat_layers = self.materials.layers.len();
        let mat_held = crate::matpack::held_count();

        let slab_bytes: u64 = self
            .pool
            .slabs
            .iter()
            .map(|s| s.vbuf.size() + s.ibuf.size())
            .sum();
        let mut standalone_bytes: u64 = 0;
        let mut remap_bytes: usize = 0;
        // (skinned parts of one mesh share its index)
        let mut shared = std::collections::HashSet::new();
        for m in &self.meshes {
            let first = m.remap.as_ref().is_none_or(|r| shared.insert(r.as_ptr()));
            if m._pool_range.is_none() {
                standalone_bytes += m.vbuf.size();
                if let Some(ib) = m.ibuf.as_ref().filter(|_| first) {
                    standalone_bytes += ib.size();
                }
            }
            if let Some(r) = m.remap.as_ref().filter(|_| first) {
                remap_bytes += r.len() * std::mem::size_of::<u32>();
            }
        }
        let terrain_solid_bytes: u64 = self.terrain_chunks.values().map(|c| c.vbuf.size()).sum();
        let terrain_water_bytes = self.terrain_water_bytes();
        let terrain_grass_bytes: u64 = self.terrain_grass.values().map(|c| c.vbuf.size()).sum();
        let inst_bytes = self.instance_buf.size() + self.static_buf.size();
        let (vf_cnt, vf_bytes) = self.vf.target_memory();
        let res = self.target.as_ref().map_or([0, 0], |t| t.size);
        let st = &self.stats;
        format!(
            "res={}x{} drawn={}/{} calls={} batches={} pf={} | part_tex={}MiB({}) mat={}MiB({}/{},{}px,held={}) mesh_slabs={}MiB({}) mesh_solo={}MiB mesh_remap={}MiB(cnt={}) ter_solid={}MiB({}) ter_water={}MiB({}) ter_grass={}MiB({}) vf={}MiB({}) inst={}MiB items={}",
            res[0],
            res[1],
            st.drawn_instances,
            st.static_instances,
            st.draw_calls,
            st.batches,
            st.per_frame_items,
            part_tex_mib,
            part_tex_cnt,
            mat_mib,
            mat_layers,
            mat_cap,
            mat_size,
            mat_held,
            slab_bytes >> 20,
            self.pool.slabs.len(),
            standalone_bytes >> 20,
            remap_bytes >> 20,
            self.meshes.len(),
            terrain_solid_bytes >> 20,
            self.terrain_chunks.len(),
            terrain_water_bytes >> 20,
            self.terrain_water_chunks.len(),
            terrain_grass_bytes >> 20,
            self.terrain_grass.len(),
            vf_bytes >> 20,
            vf_cnt,
            inst_bytes >> 20,
            self.items.len(),
        )
    }

    /// World-space bounding box of all currently resident streamed water chunks.
    pub fn terrain_water_bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut iter = self.terrain_water_chunks.values();
        let first = iter.next()?;
        let (mut lo, mut hi) = (first.lo, first.hi);
        for c in iter {
            lo = lo.min(c.lo);
            hi = hi.max(c.hi);
        }
        Some((lo, hi))
    }

    /// Drops every terrain chunk (another place, or no terrain).
    pub fn clear_terrain(&mut self) {
        self.terrain_chunks.clear();
        self.terrain_lod_chunks.clear();
        self.terrain_grass.clear();
        self.terrain_water_chunks.clear();
        self.terrain_lod_water.clear();
        self.terrain_stream.clear();
        self.static_gen += 1;
        self.caster_gen += 1;
    }

    /// Replaces one chunk's decoration grass (none = drop it).
    /// Does not bump `static_gen` or `caster_gen`, so streaming grass chunks
    /// during camera zoom/pan never invalidates SunCache, local-light shadow
    /// atlases, or EnvProbe.
    pub fn set_terrain_grass(
        &mut self,
        device: &wgpu::Device,
        key: [i32; 3],
        verts: &[roblox_editor_core::terrain::TerrainVertex],
    ) {
        self.grass_shadow_gen = self.grass_shadow_gen.wrapping_add(1);
        if verts.is_empty() {
            self.terrain_grass.remove(&key);
            return;
        }
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let mut wind = 0.0_f32;
        for v in verts {
            let p = Vec3::from(v.pos);
            lo = lo.min(p);
            hi = hi.max(p);
            wind = wind.max(0.2 * v.wind_local[2]);
        }
        // |noise| <= 1; native default direction=.5, amplitude=1.0275.
        let pad = Vec3::new(wind, 0.0, wind);
        lo -= pad;
        hi += pad;
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("terrain grass"),
            contents: bytemuck::cast_slice(verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        self.terrain_grass.insert(
            key,
            TerrainChunk {
                grass_ranges: Vec::new(),
                diagnostic_positions: if std::env::var_os("ROBLOX_EDITOR_CULL_EXPORT").is_some() {
                    verts.iter().map(|v| v.pos).collect()
                } else {
                    Vec::new()
                },
                vbuf,
                count: verts.len() as u32,
                lo,
                hi,
            },
        );
    }

    pub fn set_terrain_grass_geometry(&mut self, device: &wgpu::Device, key: [i32; 3], geometry: roblox_editor_core::terrain::GrassGeometry) {
        let mut vertices = Vec::new();
        let mut ranges = Vec::new();
        for cell in geometry.cells {
            let start = vertices.len() as u32;
            let mut ordinals = Vec::new();
            for (ordinal, first) in cell.batch.blades {
                ordinals.push(ordinal);
                vertices.extend_from_slice(&geometry.vertices[first..first + 3]);
            }
            ranges.push(GrassRange { start, ordinals, allocated: cell.batch.allocated, near: cell.near, lo: cell.lo, hi: cell.hi });
        }
        if ranges.is_empty() {
            vertices = geometry.vertices;
        }
        self.set_terrain_grass(device, key, &vertices);
        if let Some(chunk) = self.terrain_grass.get_mut(&key) {
            chunk.grass_ranges = ranges;
        }
    }

    /// Triangles in the drawn terrain chunks.
    pub fn terrain_triangles(&self) -> usize {
        self.terrain_chunks.values().map(|c| c.count as usize / 3).sum()
    }

    /// The terrain shader's per-palette parameters (4 vec4s per entry, see
    /// shader.wgsl TerrainParams).
    pub fn set_terrain_params(&self, queue: &wgpu::Queue, params: &[[f32; 4]]) {
        let n = params.len().min(TERRAIN_PALETTE * 4);
        queue.write_buffer(&self.terrain_params_buf, 0, bytemuck::cast_slice(&params[..n]));
    }

    /// The texture array layer of a material pack, uploading it (and
    /// growing the arrays) the first time. -1 while its maps are not in
    /// memory (released after another renderer's upload): they are asked
    /// for, and `matpack::generation` changes when they are back.
    pub fn material_layer(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        maps: &std::sync::Arc<crate::matpack::Maps>,
    ) -> i32 {
        let previous = self.materials.layers.get(&maps.pack).copied();
        if let Some(layer) = previous {
            if std::sync::Arc::ptr_eq(&self.materials.cpu[layer as usize], maps) {
                return layer as i32;
            }
        }
        let Some(pixels) = maps.pixels() else {
            crate::matpack::request_pixels(maps);
            return -1;
        };
        // One pack's 14 MB of maps (and any growth of the arrays) a frame:
        // a streamed area's new materials arrive together, and one frame on
        // a busy laptop spent 13 s growing the arrays and 4.6 s uploading.
        if self.material_uploads >= roblox_editor_core::mech::MATERIAL_LAYERS_PER_FRAME {
            self.material_deferred = true;
            return -1;
        }
        self.material_uploads += 1;
        // A just-arrived built-in map replaces its temporary pixels even if
        // the draw list and the GPU layer number are unchanged.
        if let Some(layer) = previous {
            self.materials.cpu[layer as usize] = maps.clone();
            self.materials.upload(queue, layer, &pixels);
            maps.release_pixels();
            return layer as i32;
        }
        let layer = self.materials.cpu.len() as u32;
        self.materials.cpu.push(maps.clone());
        self.materials.layers.insert(maps.pack, layer);
        let low_vram = crate::gpu_caps::is_low_vram_global();
        let full = crate::matpack::layer_size();
        let target_size = if cfg!(target_arch = "wasm32") {
            // (once a place's many materials took half they keep it)
            let halved = self.materials.size > 1 && self.materials.size < full;
            if halved || !web_layers_fit(self.texture_vram_budget, layer + 1, full) { 512 } else { full }
        } else if low_vram && !cfg!(any(target_os = "ios", target_os = "android")) {
            full / 2
        } else {
            full
        };
        if layer >= self.materials.capacity || self.materials.size != target_size {
            let _grow = roblox_editor_core::bench::scope("mat_layer_grow");
            let need = layer + 1;
            let cap = if (low_vram || cfg!(any(target_os = "ios", target_os = "android"))) && need > 16 {
                need.div_ceil(8) * 8
            } else if cfg!(target_arch = "wasm32") && target_size > 512 {
                need.div_ceil(4) * 4
            } else {
                need.next_power_of_two().max(4)
            };
            let param_layers = self.materials.param_layers;
            let params = std::mem::take(&mut self.materials.params);
            let mut grown = MaterialArrays::with_params(device, target_size, cap, param_layers, params);
            grown.layers = std::mem::take(&mut self.materials.layers);
            grown.cpu = std::mem::take(&mut self.materials.cpu);
            // The layers already there are copied on the GPU (their maps
            // are no longer in memory).
            grown.copy_layers(device, queue, &self.materials, layer);
            let old = std::mem::replace(&mut self.materials, grown);
            #[cfg(any(target_os = "ios", target_os = "android"))]
            {
                // Wait for copy_layers to finish and release the old array textures immediately.
                let _ = crate::gpu_health::wait(device);
                old.albedo.destroy();
                old.surface.destroy();
                old.emission.destroy();
                old.params_buf.destroy();
            }
            drop(old);
            self.rebind_globals(device);
        }
        let _upload = roblox_editor_core::bench::scope("mat_layer_upload");
        self.materials.upload(queue, layer, &pixels);
        // On the GPU now: the 14 MB of maps go (see matpack::Maps).
        maps.release_pixels();
        layer as i32
    }

    /// A frame that draws no picture passed: the next one's share of material
    /// uploads (MATERIAL_LAYERS_PER_FRAME) begins, as it does with a drawn one.
    pub fn pass_frame(&mut self) {
        self.material_uploads = 0;
    }

    /// Preview paint scheduling must observe, never consume, an upload retry.
    pub fn material_deferred(&self) -> bool {
        self.material_deferred
    }

    /// Material layers uploaded so far.
    pub fn material_layers(&self) -> usize {
        self.materials.cpu.len()
    }

    /// Whether `material_layer` put a layer off since the last call: the
    /// parts that asked for it wait for a later frame and are resolved again.
    pub fn take_material_deferred(&mut self) -> bool {
        std::mem::take(&mut self.material_deferred)
    }

    /// Studio's material constants for the parts drawn with material layer
    /// `layer` (see `MaterialArrays`): written when they change.
    pub fn set_material_params(&mut self, queue: &wgpu::Queue, layer: i32, p: [[f32; 4]; 2]) {
        let Ok(l) = usize::try_from(layer) else {
            return;
        };
        if l >= self.materials.param_layers { return; }
        let mut full = [p[0], p[1], [1.0, 1.0, 1.0, 0.0], [0.0; 4], [1.0, 1.0, 1.0, 0.0]];
        full[1][2] = 4.0;
        full[1][3] = 1.0;
        if let Some(c) = self.materials.cpu.get(l).and_then(|m| crate::matpack::full_consts(m.pack)) {
            full[1][2] = c[0];
            full[1][3] = c[16];
            full[2] = [c[6], c[7], c[8], c[17]];
            full[3] = [c[9], c[10], c[11], c[18]];
            full[4] = [c[13], c[14], c[15], c[19]];
        }
        if self.materials.params[l * 5..l * 5 + 5] == full { return; }
        self.vf.planar_changed();
        self.materials.params[l * 5..l * 5 + 5].copy_from_slice(&full);
        self.probe_gen = self.probe_gen.wrapping_add(1);
        queue.write_buffer(&self.materials.params_buf, (l * 5 * 16) as u64, bytemuck::cast_slice(&full));
    }

    /// Sets the skybox: six square RGBA8 faces of `size` in wgpu's cube
    /// order (+X, −X, +Y, −Y, +Z, −Z). `size` 0 = no skybox.
    /// `mipped`: the six faces with their mip chains, layer-major (cube_mips).
    pub fn set_sky(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        size: u32,
        mipped: Option<&[u8]>,
    ) {
        self.view_light.content.forget_sky();
        self.view_light.sky_gen = self.view_light.sky_gen.wrapping_add(1);
        self.view_light.sky_env_key = None;
        self.view_light.sky_env_job = None;
        self.view_light.sky_base_raw = None;
        match mipped {
            Some(f) if size > 0 => {
                let (_, view) = Self::cube_view_mipped(device, queue, size, f);
                self.view_light.sky_view = view;
                self.sky_size = size;
                let pre = roblox_editor_core::mech::ENV_PREFILTER_SIZE;
                if size >= pre * 2 {
                    let levels = mip_levels(size, size) as usize;
                    let base = reflection_base_mip(size) as usize;
                    let w = (size >> base) as usize;
                    let face_len: usize = (0..levels).map(|l| ((size >> l).max(1) as usize).pow(2) * 4).sum();
                    let base_off: usize = (0..base).map(|l| ((size >> l).max(1) as usize).pow(2) * 4).sum();
                    let bytes = w * w * 4;
                    // (a face size that isn't 128 x a power of two has no
                    // 128px level: no prefiltered environment for it)
                    if w == pre as usize && f.len() >= 6 * face_len {
                        let mut raw = Vec::with_capacity(6 * bytes);
                        for face in 0..6 {
                            let o = face * face_len + base_off;
                            raw.extend_from_slice(&f[o..o + bytes]);
                        }
                        self.view_light.sky_base_raw = Some(std::sync::Arc::new(raw));
                    }
                }
            }
            _ => self.sky_size = 0,
        }
        self.rebind_view(device);
    }

    /// Keeps mips `base..levels` of `sky_tex` matching Studio's
    /// `PrefilteredEnvTexture` when an Atmosphere is active: evaluates
    /// `AdvSkyLinearEnvFS` (sky + haze + sun glare) at 128px, then builds
    /// the filtered mip levels.
    fn upload_sky_env_mips(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, base: u32, mips: Vec<(u32, Vec<u8>)>) {
        self.separate_sky(device, queue, base);
        for (i, (w, bytes)) in mips.into_iter().enumerate() {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: self.view_light.sky_view.texture(),
                    mip_level: base + i as u32,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * 4),
                    rows_per_image: Some(w),
                },
                wgpu::Extent3d {
                    width: w,
                    height: w,
                    depth_or_array_layers: 6,
                },
            );
        }
    }

    /// How many times fewer texels across the sun's shadow atlas has than Studio's.
    pub fn sun_shadow_scale(&self) -> u32 {
        self.sun.scale()
    }

    /// Keep a guard band around the near shadow map where static depth
    /// can be cached. Only the map stays put. Its receiver sphere follows the camera.
    pub fn near_shadow_map(&self, cascade: crate::sun_shadow::Cascade) -> crate::sun_shadow::Cascade {
        // A full redraw must use the same projection as the cached path.
        if self.sun_cache.tight { cascade } else { self.sun.near_map(cascade) }
    }

    /// The first reflections of a sky under an Atmosphere are still being made: until
    /// then rough parts reflect the sky without its haze.
    pub fn sky_reflections_pending(&self) -> bool {
        self.view_light.sky_env_key.is_none() && self.view_light.sky_env_job.as_ref().is_some_and(|job| job.key.is_some())
    }

    fn update_sky_env(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, globals: &mut Globals) {
        self.resolve_view_sky(device, queue, globals);
        // Collect any finished background prefilter first.
        if let Some(job) = self.view_light.sky_env_job.take() {
            let result = job.rx.lock().unwrap_or_else(|e| e.into_inner()).try_recv();
            if job.generation == self.view_light.sky_gen {
                match result {
                    Ok(mips) => {
                        let base = reflection_base_mip(self.sky_size);
                        self.upload_sky_env_mips(device, queue, base, mips);
                        self.view_light.sky_env_key = job.key;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => self.recover_sky_bake(device, job.key),
                    Err(std::sync::mpsc::TryRecvError::Empty) => self.view_light.sky_env_job = Some(job),
                }
            }
        }
        let pre = roblox_editor_core::mech::ENV_PREFILTER_SIZE;
        let active = globals.atmos[3] > 0.5 && globals.params[3] > 0.5 && self.sky_size >= pre * 2;
        let desired_key = if active {
            if self.view_light.sky_base_raw.is_none() {
                globals.atmos_glare[3] = 0.0;
                return;
            }
            Some(SkyEnvKey::from_globals(self.view_light.sky_gen, globals))
        } else {
            None
        };
        if self.view_light.sky_env_key != desired_key {
            if let Some(base_raw) = self.view_light.sky_base_raw.clone() {
                let base = reflection_base_mip(self.sky_size);
                #[cfg(target_arch = "wasm32")]
                let elsewhere = roblox_editor_core::offload::available();
                #[cfg(not(target_arch = "wasm32"))]
                let elsewhere = !roblox_editor_core::assets::sync_decode() && !rbx_dom_weak::deterministic();
                let atmos = active.then_some(*globals);
                if !elsewhere {
                    let mips = prefilter_env_mips(&base_raw, pre, atmos.as_ref());
                    self.upload_sky_env_mips(device, queue, base, mips);
                    self.view_light.sky_env_key = desired_key;
                } else if self.view_light.sky_env_job.is_none() {
                    // One job at a time, so continuous clock changes coalesce cleanly.
                    let sky_gen = self.view_light.sky_gen;
                    let (tx, rx) = std::sync::mpsc::channel();
                    let started = sky_env_work::start(base_raw.clone(), pre, atmos, move |mips| {
                        let _ = tx.send(mips);
                    });
                    if started {
                        self.view_light.sky_env_job = Some(view_lighting::SkyJob {
                            generation: sky_gen, key: desired_key, rx: std::sync::Arc::new(std::sync::Mutex::new(rx)),
                        });
                    } else {
                        let mips = prefilter_env_mips(&base_raw, pre, atmos.as_ref());
                        self.upload_sky_env_mips(device, queue, base, mips);
                        self.view_light.sky_env_key = desired_key;
                    }
                }
            }
        }
        globals.atmos_glare[3] = if active && self.view_light.sky_env_key.is_some() { 1.0 } else { 0.0 };
    }

    /// Loads or caches a single celestial texture (`Sky.SunTextureId` or `Sky.MoonTextureId`).
    /// Returns `true` if the cached view changed.
    fn load_celestial_view(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &str,
        token: u32,
        uri_of: fn(u32) -> Option<String>,
        exact: Option<[u32; 2]>,
        cached_token: &mut u32,
        cached_view: &mut Option<wgpu::TextureView>,
        pending: &mut bool,
    ) -> bool {
        if token == 0 {
            let changed = cached_view.is_some();
            *cached_token = 0;
            *cached_view = None;
            *pending = false;
            return changed;
        }
        if token == *cached_token && !*pending {
            return false;
        }
        let Some(uri) = uri_of(token) else {
            let changed = cached_view.is_some();
            *cached_token = token;
            *cached_view = None;
            *pending = false;
            return changed;
        };
        let made = roblox_editor_core::editable_source::image_pixels(&uri).map(|(_, img)| img);
        let bytes = if made.is_some() {
            None
        } else if let Some(b) = roblox_editor_core::assets::read_local_bytes(&uri, None) {
            Some(b)
        } else if let Some(a) = roblox_editor_core::assets::asset_ref(&uri) {
            match roblox_editor_core::assets::public_prefetch(a.id) {
                roblox_editor_core::assets::Fetch::Ready(b) => Some(b),
                roblox_editor_core::assets::Fetch::Pending => {
                    let changed = cached_view.is_some();
                    *cached_token = token;
                    *cached_view = None;
                    *pending = true;
                    return changed;
                }
                roblox_editor_core::assets::Fetch::Unavailable(_) => None,
            }
        } else {
            None
        };
        *cached_token = token;
        *pending = false;
        let pixels = made.or_else(|| roblox_editor_core::texture::decode(&bytes?).ok());
        let Some(img) = pixels else {
            let changed = cached_view.is_some();
            *cached_view = None;
            return changed;
        };
        let max_dim = device.limits().max_texture_dimension_2d;
        if exact.is_some_and(|size| size != [img.width, img.height]) || img.width == 0 || img.height == 0 || img.width > max_dim || img.height > max_dim
            || img.pixels.len() != (img.width as usize) * (img.height as usize) * 4
        {
            let changed = cached_view.is_some();
            *cached_view = None;
            return changed;
        }
        let view = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: img.width,
                        height: img.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &img.pixels,
            )
            .create_view(&Default::default());
        *cached_view = Some(view);
        true
    }

    /// Takes up `ColorCorrectionEffect.ColorLutContent`; another size than
    /// 1024×32 has no effect.
    fn sync_lut(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, token: u32) {
        let changed = Self::load_celestial_view(
            device, queue, "color lut", token, crate::lighting::lut_uri, Some([1024, 32]),
            &mut self.lut_token, &mut self.lut_view, &mut self.lut_pending,
        );
        if changed {
            self.postfx.set_lut(device, self.lut_view.clone());
        }
    }

    /// Loads or caches the GPU textures for `Sky.SunTextureId` (`@binding(0)`)
    /// and `Sky.MoonTextureId` (`@binding(2)`) into a single `@group(1)` bind
    /// group for `fs_sky`. Falls back cleanly to procedural discs when absent.
    fn sync_celestial_textures(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, sun_token: u32, moon_token: u32) {
        let sun = self.shared_disc(&self.view_light.discs.sun, sun_token);
        let sun_changed = self.view_light.discs.sun.update(device, queue, "sun texture", sun_token, sun);
        let moon = self.shared_disc(&self.view_light.discs.moon, moon_token);
        let discs = &mut self.view_light.discs;
        let moon_changed = discs.moon.update(device, queue, "moon texture", moon_token, moon);
        if !sun_changed && !moon_changed {
            return;
        }
        if discs.sun.view.is_none() && discs.moon.view.is_none() {
            discs.group = None;
            return;
        }
        discs.group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("celestial textures"),
            layout: &self.tex_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(discs.sun.view.as_ref().unwrap_or(&self.black_view)),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sky_sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(discs.moon.view.as_ref().unwrap_or(&self.black_view)),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(&self.black_view),
                },
            ],
        }));
    }

    /// Takes a light grid upload (lightgrid_gpu.rs): its copies are recorded
    /// first thing in the next frame's encoder.
    pub fn upload_lightgrid(&mut self, up: crate::lightgrid_gpu::GridUpload) {
        if !up.is_empty() {
            self.view_light.content.patched(&up);
            if !self.view_light.detached { self.vf.planar_changed(); }
            let generation = if up.writes_sky() { &mut self.view_light.grid_gen } else { &mut self.view_light.local_gen };
            *generation = generation.wrapping_add(1);
            self.view_light.grid_uploads.push(up);
        }
    }

    /// Uploads the parts' light occupancy (lightocc.rs: X, then Y, then Z).
    pub fn set_lightocc(&mut self, queue: &wgpu::Queue, data: &[u8]) {
        let [nx, ny, nz] = crate::lightocc::dims().map(|n| n as u32);
        if data.len() != (nx * ny * nz) as usize {
            return;
        }
        if !self.view_light.detached { self.vf.planar_changed(); }
        self.view_light.grid_gen = self.view_light.grid_gen.wrapping_add(1);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: self.view_light.lightocc_view.texture(),
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(nx),
                rows_per_image: Some(ny),
            },
            wgpu::Extent3d {
                width: nx,
                height: ny,
                depth_or_array_layers: nz,
            },
        );
    }

    fn make_buf(device: &wgpu::Device, label: &str, size: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: size.max(64) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// The static instance buffer (COPY_SRC: growing it copies it across).
    fn make_static_buf(device: &wgpu::Device, size: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("static instances"),
            size: size.max(64) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    fn pipelines(&self, samples: u32) -> &ViewportPipelines {
        self.pipelines[sample_slot(samples)].as_ref().expect("viewport pipelines made by ensure_pipelines")
    }

    /// The viewport's passes for `samples` a pixel, built on first use.
    fn ensure_pipelines(&mut self, rs: &egui_wgpu::RenderState, samples: u32) -> &ViewportPipelines {
        let slot = sample_slot(samples);
        if self.pipelines[slot].is_none() {
            // (the worker's, when it was started: the same pipelines)
            if let Some(rx) = self.pipelines_pending[slot].take() {
                let _p = roblox_editor_core::bench::scope("r_pipelines_wait");
                if let Ok(p) = rx.recv() {
                    self.pipelines[slot] = Some(p);
                }
            }
            if self.pipelines[slot].is_none() {
                let t0 = Instant::now();
                #[cfg(target_arch = "wasm32")]
                log::info!(target: "roblox_editor::gpu", "viewport_init: building base pipelines samples={samples} reduced={}", self.reduced);
                let made = ViewportPipelines::new(
                    &rs.device, &rs.queue, &self.globals_layout, &self.tex_layout, &self.glass_layout,
                    &self.terrain_layout, samples, self.reduced, self.tight, self.caps.depth_bias_clamp(),
                    self.caps.storage_buffers(), full_mat_params(&self.caps), None,
                );
                #[cfg(target_arch = "wasm32")]
                log::info!(target: "roblox_editor::gpu", "viewport_init: base pipelines ready samples={samples} ms={}", t0.elapsed().as_millis());
                if roblox_editor_core::load_trace::startup_trace() {
                    eprintln!("[startup] viewport pipelines for {samples} sample(s) a pixel built in {} ms", t0.elapsed().as_millis());
                }
                self.pipelines[slot] = Some(made);
            }
        }
        self.pipelines[slot].as_ref().expect("just made")
    }

    /// Lazily builds the `@group(3)` pixel-probe variant of `ViewportPipelines`
    /// on first inspect capture (zero startup or steady-state overhead).
    fn ensure_probe_pipelines(&mut self, rs: &egui_wgpu::RenderState, samples: u32) {
        let slot = sample_slot(samples);
        if self.probe_pipelines[slot].is_some() {
            return;
        }
        let probe_bgl = self.pixel_probe.bind_group_layout(&rs.device).clone();
        let made = ViewportPipelines::new(
            &rs.device,
            &rs.queue,
            &self.globals_layout,
            &self.tex_layout,
            &self.glass_layout,
            &self.terrain_layout,
            samples,
            self.reduced,
            self.tight,
            self.caps.depth_bias_clamp(),
            self.caps.storage_buffers(),
            full_mat_params(&self.caps),
            Some(&probe_bgl),
        );
        self.probe_pipelines[slot] = Some(made);
    }

    /// Arms a one-shot Pixel Path Inspector capture for the upcoming frame.
    pub fn begin_pixel_capture(
        &mut self,
        rs: &egui_wgpu::RenderState,
        meta: crate::pixel_probe::CaptureMeta,
    ) -> bool {
        self.pixel_probe.begin_capture(&rs.device, &rs.queue, meta)
    }

    pub fn pixel_probe_busy(&self) -> bool {
        self.pixel_probe.busy()
    }

    pub fn pixel_probe_recording(&self) -> bool {
        self.pixel_probe.is_recording()
    }

    pub fn release_pixel_probe(&mut self) {
        self.pixel_probe.release();
        for p in &mut self.probe_pipelines {
            *p = None;
        }
    }

    /// Finalizes a recording pixel capture after all post-display passes
    /// (`draw_adorn`, `draw_highlights`) have run: copies the `9×9` loupe patch
    /// from `target.display` and schedules the non-blocking `map_async`.
    pub fn finish_pixel_capture(&mut self, rs: &egui_wgpu::RenderState) {
        if !self.pixel_probe.is_recording() {
            return;
        }
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pixel probe finish"),
        });
        if let Some(t) = self.target.as_ref() {
            self.pixel_probe.copy_loupe(&mut enc, &t.display, t.size);
        }
        let after = self.pixel_probe.finish_recording();
        crate::render_thread::perform(&rs.queue, vec![enc], after);
    }

    /// Non-blocking poll for a completed Pixel Path Inspector capture.
    pub fn poll_pixel_capture(
        &mut self,
        rs: &egui_wgpu::RenderState,
    ) -> Option<roblox_editor_core::profiler::pixel_inspect::PixelInspectResult> {
        self.pixel_probe.poll(&rs.device)
    }

    /// Actual scene samples after device limits and allocation recovery.
    pub fn viewport_samples(&self) -> Option<u32> {
        self.target.as_ref().map(|t| t.samples)
    }

    /// Returns `(backend_name, binding_tier, current_msaa_samples)` for metadata.
    pub fn pixel_inspect_env_info(&self) -> (String, String, u32) {
        let backend = format!("{:?}", self.caps.backend);
        let tier = if self.tight {
            "Tight (<=13 tex)"
        } else if self.reduced {
            "Reduced (<=16 tex)"
        } else {
            "Full"
        }
        .to_string();
        let samples = self.viewport_samples().unwrap_or(1);
        (backend, tier, samples)
    }

    /// CPU-side lighting, shadow cascade, lightgrid, local light cluster, and
    /// active PostFX attribution at `world_pos`.
    pub fn attribute_lighting(
        &self,
        doc: &roblox_editor_core::doc::Document,
        world_pos: Vec3,
        lights: &[LightRaw],
        light_refs: &[Ref],
        lightgrid: Option<&crate::lightgrid::LightGrid>,
    ) -> roblox_editor_core::profiler::pixel_inspect::LightingAttribution {
        use roblox_editor_core::profiler::pixel_inspect::{LightingAttribution, LocalLightHit};

        let g: Globals = self.vf.base.unwrap_or_else(bytemuck::Zeroable::zeroed);
        let pf = &self.last_postfx;

        // Which sun shadow cascade sphere contains world_pos (innermost first)?
        let mut sun_cascade = None;
        for ci in 0..4 {
            let s = g.sun_sphere[ci];
            let r2 = s[3];
            if r2 > 0.0 {
                let dx = world_pos.x - s[0];
                let dy = world_pos.y - s[1];
                let dz = world_pos.z - s[2];
                if dx * dx + dy * dy + dz * dz <= r2 {
                    sun_cascade = Some(ci as u8);
                    break;
                }
            }
        }

        // LightGrid trilinear sample at world_pos (reusing effects::SceneLight math).
        let (lightgrid_skylight, lightgrid_sun) = if let Some(grid) = lightgrid {
            let origin = Vec3::new(
                grid.origin[0] as f32,
                grid.origin[1] as f32,
                grid.origin[2] as f32,
            );
            let dims = crate::lightgrid::dims();
            let p = (world_pos - origin) / 4.0 - Vec3::splat(0.5);
            let ix = p.x.floor() as i32;
            let iy = p.y.floor() as i32;
            let iz = p.z.floor() as i32;
            if ix >= 0
                && iy >= 0
                && iz >= 0
                && (ix as usize) < dims[0]
                && (iy as usize) < dims[1]
                && (iz as usize) < dims[2]
            {
                let idx = ((iy as usize * dims[2] + iz as usize) * dims[0] + ix as usize) * 2;
                if idx + 1 < grid.data.len() {
                    (
                        Some(grid.data[idx] as f32 / 255.0),
                        Some(grid.data[idx + 1] as f32 / 255.0),
                    )
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        // Local lights whose reach covers world_pos.
        let mut local_lights = Vec::new();
        for (i, l) in lights.iter().enumerate() {
            let pos = Vec3::new(l.pos_range[0], l.pos_range[1], l.pos_range[2]);
            let range = l.pos_range[3];
            let mut reach = range;
            if l.color[3] > 1.5 {
                reach += (l.surface_u[3] * l.surface_u[3] + l.surface_v[3] * l.surface_v[3]).sqrt();
            }
            let dist = (world_pos - pos).length();
            if dist > reach {
                continue;
            }
            let r = light_refs.get(i).copied();
            let path = r.map_or_else(
                || format!("Light #{i}"),
                |rf| roblox_editor_core::profiler::pixel_inspect::instance_path(doc, rf),
            );
            let kind = if l.color[3] < 0.5 {
                "PointLight"
            } else if l.color[3] < 1.5 {
                "SpotLight"
            } else {
                "SurfaceLight"
            }
            .to_string();
            let shadow_mode = if l.extra[2] <= 0.5 {
                "Unshadowed".to_string()
            } else if l.extra[3] >= 0.0 {
                format!("ShadowMap (slot {})", l.extra[3].round() as i32)
            } else {
                "VoxelOcc raymarch".to_string()
            };
            let rgb = [l.color[0], l.color[1], l.color[2]];
            let brightness = rgb[0].max(rgb[1]).max(rgb[2]);
            local_lights.push(LocalLightHit {
                instance_ref: r,
                path,
                kind,
                distance: dist,
                range,
                brightness,
                color: rgb,
                shadow_mode,
            });
        }
        local_lights.sort_by(|a, b| a.distance.total_cmp(&b.distance));

        let mut active_postfx = Vec::new();
        if pf.dof[3] > 0.0 || pf.dof[2] > 0.0 {
            active_postfx.push(format!("DepthOfField (far={:.2}, near={:.2})", pf.dof[3], pf.dof[2]));
        }
        if pf.bloom_allowed && pf.bloom_intensity > 0.0001 {
            active_postfx.push(format!(
                "Bloom (int={:.2}, thresh={:.2}, size={:.0})",
                pf.bloom_intensity, pf.bloom_threshold, pf.bloom_size
            ));
        }
        if pf.sun_rays_enabled && pf.sun_rays_intensity > 0.0 {
            active_postfx.push(format!("SunRays (int={:.2})", pf.sun_rays_intensity));
        }
        if pf.blur_size > 0.0 {
            active_postfx.push(format!("Blur (size={:.1})", pf.blur_size));
        }
        if pf.cc_enabled {
            active_postfx.push(format!(
                "ColorCorrection (br={:.2}, ct={:.2}, sat={:.2})",
                pf.cc_brightness, pf.cc_contrast, pf.cc_saturation
            ));
        }

        LightingAttribution {
            world_pos: world_pos.to_array(),
            sun_cascade,
            sun_irradiance: g.sun_dir[3],
            sun_shadows_enabled: g.bloom[2] > 0.5,
            lightgrid_skylight,
            lightgrid_sun,
            env_diffuse_scale: g.sky_grad[0][3],
            env_specular_scale: g.env_spec[0],
            env_probe_blend: g.env_spec[3],
            fog_enabled: g.fog[2] > 0.5,
            atmosphere_density: g.atmos[3],
            local_lights,
            active_postfx,
        }
    }

    fn ensure_target(&mut self, rs: &egui_wgpu::RenderState, size: [u32; 2], samples: u32) {
        if self.target.as_ref().is_some_and(|t| t.size == size && t.samples == samples) {
            return;
        }
        self.vf.discard_idle();
        if self.try_make_target(rs, size, samples) {
            return;
        }
        if samples > 1 {
            self.msaa_unavailable = true;
        }
        // Reclaim optional mip caches, inactive sample-count passes, and old
        // full-res targets so the 1× fallback allocation actually has room.
        for pass in self.world_gui.iter_mut().flatten() {
            pass.purge_mips();
        }
        self.postfx.drop_targets();
        if samples > 1 {
            // Free old 4× targets before trying 1× so we don't require both in VRAM at once.
            self.target = None;
            if self.try_make_target(rs, size, 1) {
                return;
            }
        } else if self.try_make_target(rs, size, 1) {
            return;
        }
        // Keep any existing valid target instead of overwriting it with invalid
        // textures (which would turn the viewport permanently black), and
        // restore its postfx targets/fallback bind group after `drop_targets()`.
        if let Some(t) = self.target.as_ref() {
            self.postfx.rebuild_targets(&rs.device, t.size, t.samples, &t.hdr_view, &t.depth);
        }
    }

    fn try_make_target(&mut self, rs: &egui_wgpu::RenderState, size: [u32; 2], samples: u32) -> bool {
        self.ensure_pipelines(rs, samples);
        #[cfg(target_arch = "wasm32")]
        let log_init = self.target.is_none();
        #[cfg(target_arch = "wasm32")]
        if log_init {
            log::info!(target: "roblox_editor::gpu", "viewport_init: allocating target {}x{} samples={samples}", size[0], size[1]);
        }
        let device = &rs.device;
        let viewport = self.pipelines(samples);
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let tex =
            |label: &str, format: wgpu::TextureFormat, samples: u32, usage: wgpu::TextureUsages| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d {
                        width: size[0],
                        height: size[1],
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage,
                    view_formats: &[],
                })
            };
        let mut owned_textures: Vec<wgpu::Texture> = Vec::with_capacity(8);
        let hdr = tex(
            "viewport-hdr",
            SCENE_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let hdr_view = hdr.create_view(&Default::default());
        let msaa_view = if samples == 1 {
            hdr_view.clone()
        } else {
            let t = tex("viewport-msaa", SCENE_FORMAT, samples,
                wgpu::TextureUsages::RENDER_ATTACHMENT);
            let v = t.create_view(&Default::default());
            owned_textures.push(t);
            v
        };
        let depth = tex(
            "viewport-depth",
            DEPTH_FORMAT,
            samples,
            // Read by the world GUI and copied for overlapping refractors.
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        );
        let scene_copy = tex(
            "viewport-scene-copy",
            SCENE_FORMAT,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let depth_view = depth.create_view(&Default::default());
        owned_textures.push(depth);
        let water_depth_tex = tex("water surface depth", DEPTH_FORMAT, samples,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC);
        let water_depth = water_depth_tex.create_view(&Default::default());
        owned_textures.push(water_depth_tex);
        let (depth_format, ao_format) = post_float_formats(device);
        let glass_depth_tex = tex("glass depth snapshot", depth_format, 1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING);
        let glass_depth = glass_depth_tex.create_view(&Default::default());
        owned_textures.push(glass_depth_tex);
        let scene_copy_view = scene_copy.create_view(&Default::default());
        let mut glass_entries: Vec<_> = if !self.supports_surface_reflections() {
            Vec::new()
        } else {
            vec![
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&scene_copy_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&glass_depth) },
            ]
        };
        if !self.tight {
            glass_entries.push(wgpu::BindGroupEntry { binding: 5, resource: wgpu::BindingResource::TextureView(&scene_copy_view) });
        }
        let glass_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass scene snapshot"), layout: &self.glass_layout,
            entries: &glass_entries,
        });
        // SSAO half-resolution target dimensions.
        let half = [size[0].div_ceil(2).max(1), size[1].div_ceil(2).max(1)];
        let mut half_float = |label: &str, format: wgpu::TextureFormat| {
            let t = device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: half[0], height: half[1], depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
            let v = t.create_view(&Default::default());
            owned_textures.push(t);
            v
        };
        let ssao_depth_view = half_float("ssao depth", depth_format);
        let ssao_scene_half_view = half_float("ssao scene half", wgpu::TextureFormat::Rgba8Unorm);
        let ssao_views = [
            half_float("ssao a", ao_format),
            half_float("ssao b", ao_format),
        ];
        let ssao_bg = |label: &str, input: &wgpu::TextureView, scene: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(label),
                layout: &viewport.ssao_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&depth_view) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(input) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(scene) },
                ],
            })
        };
        // down reads hdr_view (writes depth + half-res RGBA8_UNORM scene);
        // main/blur read half-res AO; apply reads half-res scene (1 linear tap).
        let ssao_bgs = [
            ssao_bg("ssao down", &ssao_views[1], &hdr_view),
            ssao_bg("ssao", &ssao_depth_view, &ssao_scene_half_view),
            ssao_bg("ssao blur across", &ssao_views[0], &ssao_scene_half_view),
            ssao_bg("ssao blur down", &ssao_views[1], &ssao_scene_half_view),
            ssao_bg("ssao apply", &ssao_views[0], &ssao_scene_half_view),
        ];
        let display = tex(
            "viewport",
            DISPLAY_FORMAT,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
        );
        let display_view = display.create_view(&Default::default());
        let val_err = crate::gpu_caps::pop_error_scope(val_scope);
        let oom_err = crate::gpu_caps::pop_error_scope(oom_scope);
        if let Some(err) = oom_err {
            crate::gpu_health::mark_oom("viewport target", &err.to_string());
            return false;
        }
        if let Some(err) = val_err {
            log::warn!(target: "roblox_editor::gpu", "viewport target creation failed ({samples}x {}x{}): {err}", size[0], size[1]);
            return false;
        }
        #[cfg(target_arch = "wasm32")]
        if log_init {
            log::info!(target: "roblox_editor::gpu", "viewport_init: target textures ok {}x{} samples={samples}", size[0], size[1]);
        }
        self.postfx.rebuild_targets(device, size, samples, &hdr_view, &depth_view);
        let mut egui_renderer = rs.renderer.write();
        match self.texture_id {
            Some(id) => egui_renderer.update_egui_texture_from_wgpu_texture(
                device,
                &display_view,
                wgpu::FilterMode::Linear,
                id,
            ),
            None => {
                self.texture_id = Some(egui_renderer.register_native_texture(
                    device,
                    &display_view,
                    wgpu::FilterMode::Linear,
                ))
            }
        }
        self.target = Some(Target {
            depth_history: DepthHistory::default(),
            reflection: None,
            reflection_bg: std::sync::OnceLock::new(),
            wet: None,
            samples,
            size,
            msaa: msaa_view,
            depth: depth_view,
            hdr,
            hdr_view,
            scene_copy,
            water_bg: None,
            water_depth,
            gl_layer_depth: std::sync::OnceLock::new(),
            glass_bg,
            glass_depth,
            ssao_depth_view,
            ssao_scene_half_view,
            ssao_views,
            ssao_bgs,
            display,
            display_view,
            owned_textures,
        });
        true
    }

    fn configure_world_gui(&mut self, rs: &egui_wgpu::RenderState, samples: u32) {
        // WorldGuiPass supports both storage-buffer and uniform-buffer paths
        // (for WebGL2 / GLES3 without VERTEX_STORAGE), so ropes, beams, trails,
        // particles, and world GUIs render everywhere.
        let use_storage = rs
            .adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::VERTEX_STORAGE)
            && rs.device.limits().max_storage_buffers_per_shader_stage >= 4
            && self.caps.storage_buffers();
        let slot = sample_slot(samples);
        if self.extra_viewports.is_empty() {
            for (i, other) in self.world_gui.iter_mut().enumerate() {
                if i != slot {
                    *other = None;
                }
            }
        }
        let pass = self.world_gui[slot].get_or_insert_with(|| {
            crate::with_shader_stack(|| {
                crate::world_gui::WorldGuiPass::new(&rs.device, &rs.queue, DISPLAY_FORMAT, samples, use_storage)
            })
        });
        pass.request(self.kinds);
        pass.sun_atlas = self.sun.atlas_view.clone();
        pass.sun_grid = self.view_light.lightgrid_view.clone();
        pass.local_grid = self.view_light.localgrid_view.clone();
        pass.lightgrid = self.gui_lightgrid;
        pass.sun_params = self.gui_sun_params;
        pass.sun_cascades = self.gui_sun;
        pass.gui_lighting = self.gui_lighting;
        // (effects light themselves from the frame's local lights when the
        // lights buffer binding kind matches WorldGuiPass's storage/uniform mode)
        if use_storage == self.caps.storage_buffers() {
            pass.lights = self.lights_buf.clone();
            pass.n_lights = self.gui_n_lights;
        } else {
            pass.n_lights = 0;
        }
    }

    /// Add world GUIs after the scene transparency pass, before `finish_frame`
    /// applies bloom, DoF and colour correction to the combined scene.
    /// AlwaysOnTop and screen GUIs are composed separately by egui.
    pub fn draw_world_gui(
        &mut self,
        rs: &egui_wgpu::RenderState,
        font_texture_update: (u64, Option<[u32; 4]>),
        batches: &[crate::world_gui::GuiBatch],
        tone_curve: Option<[f32; 5]>,
    ) {
        let Some(samples) = self.target.as_ref().filter(|_| self.post_due).map(|t| t.samples) else { return };
        if batches.is_empty() { return; }
        self.configure_world_gui(rs, samples);
        let t = self.target.as_ref().unwrap();
        let pass = self.world_gui[sample_slot(samples)].as_mut().unwrap();
        pass.font_texture_update = Some(font_texture_update);
        let encoder = self
            .post_encoder
            .get_or_insert_with(|| rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viewport post") }));
        pass.effects(rs, encoder, &t.hdr_view, t.size, &t.depth, batches, tone_curve, self.gui_fog.0, self.gui_fog.1, self.gui_exposure);
        if self.pixel_probe.is_recording() {
            self.pixel_probe.tap_tex(
                encoder,
                crate::pixel_probe::TAP_WORLD_GUI,
                &t.hdr,
                t.size,
                crate::pixel_probe::TapFormat::SceneRgb10a2,
                format!("{} world gui batch(es)", batches.len()),
            );
        }
    }

    /// Draws visible `ForceField` instances into the scene HDR target before
    /// `finish_frame` runs bloom and tone mapping (forcefield.rs), from the
    /// camera the frame was rendered with: a picture's or a film's own
    /// camera is put back before this is called.
    pub fn draw_forcefields(
        &mut self,
        rs: &egui_wgpu::RenderState,
        list: &[crate::forcefield::ForceFieldDraw],
        near: f32,
        time: f32,
    ) {
        if list.is_empty() || !self.post_due {
            return;
        }
        let Some(t) = self.target.as_ref() else { return };
        let slot = sample_slot(t.samples);
        if self.extra_viewports.is_empty() {
            for (i, other) in self.forcefield.iter_mut().enumerate() {
                if i != slot {
                    *other = None;
                }
            }
        }
        let pass = self.forcefield[slot].get_or_insert_with(|| forcefield_pass(rs, t.samples));
        let encoder = self
            .post_encoder
            .get_or_insert_with(|| rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viewport post") }));
        let [right, up] = screen_axes(self.last_view_proj);
        pass.draw(
            &rs.device,
            &rs.queue,
            encoder,
            &t.depth,
            &t.hdr_view,
            self.last_view_proj,
            self.last_cam_pos,
            right,
            up,
            near,
            time,
            self.gui_exposure,
            list,
        );
        if self.pixel_probe.is_recording() {
            self.pixel_probe.tap_tex(
                encoder,
                crate::pixel_probe::TAP_FORCEFIELD,
                &t.hdr,
                t.size,
                crate::pixel_probe::TapFormat::SceneRgb10a2,
                format!("{} forcefield(s)", list.len()),
            );
        }
    }

    /// Records the post chain of the frame `render` recorded (PostFx:
    /// bloom, blur, sun rays, DoF, the display image), over the HDR image
    /// as the world GUIs and effects left it, and hands it to the render
    /// thread. Every `render` is followed by one, before anything draws on
    /// the display image (highlights, adornments).
    pub fn finish_frame(&mut self, rs: &egui_wgpu::RenderState) {
        if !std::mem::take(&mut self.post_due) {
            return;
        }
        self.vf.pending_post = false;
        let mut encoder = self
            .post_encoder
            .take()
            .unwrap_or_else(|| rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viewport post") }));
        if let Some(target) = self.target.as_ref() {
            // (its uniforms are written to the queue here, and land before
            // the submit that carries these commands)
            let probe = self.pixel_probe.is_recording().then_some(&self.pixel_probe);
            self.postfx.encode(
                &rs.device,
                &rs.queue,
                &mut encoder,
                &target.display,
                &target.display_view,
                &self.last_postfx,
                true,
                probe,
            );
        }
        crate::render_thread::perform(&rs.queue, vec![encoder], None);
    }

    /// The pixel dimensions of the current viewport display target, if rendered.
    pub fn display_size(&self) -> Option<[u32; 2]> {
        self.target.as_ref().map(|t| t.size)
    }

    /// Render a second camera into an independent target, sharing the main scene.
    /// Keep both the pending post pass and its queue submission inside the swap.
    pub fn render_monitor(&mut self, rs: &egui_wgpu::RenderState, slot: u64,
        size: [u32; 2], frame: &Frame<'_>) -> Option<egui::TextureId> {
        self.finish_frame(rs);
        crate::render_thread::wait();
        self.swap_monitor_target(slot);
        self.set_preserve_shadow_cache(true);
        let id = self.render(rs, size, frame);
        self.finish_frame(rs);
        crate::render_thread::wait();
        self.set_preserve_shadow_cache(false);
        self.swap_monitor_target(slot);
        id
    }

    fn swap_monitor_target(&mut self, slot: u64) {
        let entry = self.extra_viewports.entry(slot).or_default();
        std::mem::swap(&mut self.water_clock, &mut entry.water_clock);
        std::mem::swap(&mut self.target, &mut entry.target);
        std::mem::swap(&mut self.texture_id, &mut entry.texture_id);
        self.postfx.swap_targets(&mut entry.postfx_targets);
    }

    /// Activates a persistent per-window render target and 3D scene slot
    /// (`Target`, `egui::TextureId`, `PostFxTargets`, and per-Client
    /// `items`/`StaticLayout`) for a detached Client window.
    /// Pair with `end_extra_viewport(device, slot)` after `finish_frame` / `draw_highlights`.
    pub fn begin_extra_viewport(&mut self, rs: &egui_wgpu::RenderState, slot: u64) {
        let device = &rs.device;
        let rooms = self.shows_rooms();
        if !self.lights_displaced && self.vf.base.is_some() {
            self.main_lights.clone_from(&self.direct.uploaded);
            self.lights_displaced = true;
        }
        let entry = self.extra_viewports.entry(slot).or_default();
        let scene = entry.scene.get_or_insert_with(|| ExtraViewportScene::new(device, &self.view_light));
        std::mem::swap(&mut self.water_clock, &mut entry.water_clock);
        std::mem::swap(&mut self.target, &mut entry.target);
        std::mem::swap(&mut self.texture_id, &mut entry.texture_id);
        self.postfx.swap_targets(&mut entry.postfx_targets);
        std::mem::swap(&mut self.static_buf, &mut scene.static_buf);
        std::mem::swap(&mut self.static_cap, &mut scene.static_cap);
        std::mem::swap(&mut self.items, &mut scene.items);
        std::mem::swap(&mut self.items_generation, &mut scene.items_generation);
        std::mem::swap(&mut self.per_frame, &mut scene.per_frame);
        std::mem::swap(&mut self.dyn_occluders, &mut scene.dyn_occluders);
        std::mem::swap(&mut self.st, &mut scene.st);
        std::mem::swap(&mut self.last_quiet_scan, &mut scene.last_quiet_scan);
        self.cull_scratch.per_frame_key = (u64::MAX, u64::MAX, u64::MAX, usize::MAX);
        self.cull_scratch.dyn_occ_key = (u64::MAX, u64::MAX, u64::MAX, usize::MAX);
        self.cull_scratch.occ_build_key = None;
        let stale = scene.lighting.exchange(
            &mut self.view_light, &mut self.sky_size, &mut self.vf.base,
            self.vf.globals_gen, &mut self.globals_bg, &mut self.probe_globals_bg,
        );
        if rooms {
            let first = scene.room.is_none();
            scene.room.get_or_insert_with(|| env_probe_gpu::RoomImages::new(device)).exchange(&mut self.probe);
            if first {
                self.probe.fill_default(device, &rs.queue, &self.indoor_view, self.indoor_view.texture().size().width);
            }
        }
        if stale { self.rebind_room_groups(device); }
    }

    /// Restores the Main window's render target and 3D scene after rendering `slot`.
    pub fn end_extra_viewport(&mut self, device: &wgpu::Device, slot: u64) {
        if let Some(entry) = self.extra_viewports.get_mut(&slot) {
            std::mem::swap(&mut self.water_clock, &mut entry.water_clock);
            std::mem::swap(&mut self.target, &mut entry.target);
            std::mem::swap(&mut self.texture_id, &mut entry.texture_id);
            self.postfx.swap_targets(&mut entry.postfx_targets);
            if let Some(scene) = entry.scene.as_mut() {
                std::mem::swap(&mut self.static_buf, &mut scene.static_buf);
                std::mem::swap(&mut self.static_cap, &mut scene.static_cap);
                std::mem::swap(&mut self.items, &mut scene.items);
                std::mem::swap(&mut self.items_generation, &mut scene.items_generation);
                std::mem::swap(&mut self.per_frame, &mut scene.per_frame);
                std::mem::swap(&mut self.dyn_occluders, &mut scene.dyn_occluders);
                std::mem::swap(&mut self.st, &mut scene.st);
                std::mem::swap(&mut self.last_quiet_scan, &mut scene.last_quiet_scan);
                self.cull_scratch.per_frame_key = (u64::MAX, u64::MAX, u64::MAX, usize::MAX);
                self.cull_scratch.dyn_occ_key = (u64::MAX, u64::MAX, u64::MAX, usize::MAX);
                self.cull_scratch.occ_build_key = None;
                if let Some(room) = &mut scene.room { room.exchange(&mut self.probe); }
                if scene.lighting.exchange(
                    &mut self.view_light, &mut self.sky_size, &mut self.vf.base,
                    self.vf.globals_gen, &mut self.globals_bg, &mut self.probe_globals_bg,
                ) {
                    self.rebind_room_groups(device);
                }
            }
        }
    }

    /// A focused client's maps can no longer be sampled as the main view's
    /// maps. Refresh the previous shadow-backed image on the focus handoff.
    pub fn main_needs_shadow_refresh(&self) -> bool {
        self.lights_displaced && self.vf.base.is_some_and(|g| {
            g.bloom[2] != 0.0 || self.main_lights.iter().any(|l| l.extra[3] >= 0.0)
        })
    }

    /// Cached main frames may still need to draw a changed planar view.
    /// Only then put the selected lamps and the main camera's cells back.
    fn restore_planar_lights(&mut self, queue: &wgpu::Queue) {
        if !self.lights_displaced || self.view_light.detached { return; }
        let Some(base) = self.vf.base else { return };
        crate::render_thread::wait();
        let [x, y, z, _] = base.cam_pos;
        self.direct.upload(queue, &self.lights_buf, (!self.reduced).then_some(&self.light_cells_buf),
            &self.main_lights, [x, y, z]);
        self.lights_displaced = false;
    }

    /// Returns the cached `egui::TextureId` for detached viewport `slot`, if
    /// rendered at least once (used to reuse last frame's 3D pixels on
    /// unfocused background windows without re-running GPU passes).
    pub fn extra_viewport_texture(&self, slot: u64) -> Option<egui::TextureId> {
        self.extra_viewports.get(&slot).and_then(|e| e.texture_id)
    }

    /// True if `render()` queued an HDR scene whose `finish_frame()` has not
    /// been run yet.
    pub fn has_pending_frame(&self) -> bool {
        self.post_due
    }

    /// Keeps the focused window's sun shadow cascade cache warm when an
    /// unfocused window renders with `shadows == false`.
    pub fn set_preserve_shadow_cache(&mut self, on: bool) {
        self.preserve_shadow_cache = on;
    }

    /// Frees all per-window Client render targets and egui textures (called
    /// when multi-client Play stops).
    pub fn clear_extra_displays(&mut self, rs: &egui_wgpu::RenderState) {
        if self.extra_viewports.is_empty() {
            return;
        }
        let mut egui_renderer = rs.renderer.write();
        for (_, d) in self.extra_viewports.drain() {
            if let Some(id) = d.texture_id {
                egui_renderer.free_texture(&id);
            }
        }
        self.lshadow.prune();
    }

    /// Frees one disconnected Client window's render target and egui texture.
    pub fn drop_extra_viewport(&mut self, rs: &egui_wgpu::RenderState, slot: u64) {
        if let Some(d) = self.extra_viewports.remove(&slot) {
            if let Some(id) = d.texture_id {
                rs.renderer.write().free_texture(&id);
            }
        }
        self.lshadow.prune();
    }

    /// Highlights over the finished image (highlight.rs): each one's parts
    /// as drawn this frame (their deformed / clothed meshes included).
    pub fn draw_highlights(&mut self, rs: &egui_wgpu::RenderState, list: &[crate::highlight::HighlightDraw]) {
        if list.is_empty() {
            return;
        }
        let borrowed: Vec<crate::highlight::HighlightDrawRef<'_>> = list.iter().take(crate::highlight::MAX).map(|h| h.as_ref()).collect();
        self.draw_highlights_borrowed(rs, &borrowed);
    }

    /// Borrowed variant of [`draw_highlights`] that avoids cloning large
    /// selection/hover `Vec<Ref>` slices every frame.
    pub fn draw_highlights_borrowed(&mut self, rs: &egui_wgpu::RenderState, list: &[crate::highlight::HighlightDrawRef<'_>]) {
        if list.is_empty() {
            return;
        }
        self.pool.flush();
        let Some(t) = self.target.as_ref() else { return };
        let slot = sample_slot(t.samples);
        if self.extra_viewports.is_empty() {
            for (i, other) in self.highlight.iter_mut().enumerate() {
                if i != slot {
                    *other = None;
                }
            }
        }
        let pass = self.highlight[slot].get_or_insert_with(|| highlight_pass(&rs.device, t.samples));
        let planes = frustum_rel(self.last_view_proj);
        pass.scratch_insts.clear();
        pass.scratch_runs.clear();
        let mut work: Vec<crate::highlight::PreparedHighlight<'_>> = Vec::with_capacity(list.len().min(crate::highlight::MAX));
        for &h in list.iter().take(crate::highlight::MAX) {
            pass.scratch_entries.clear();
            pass.scratch_entries.reserve(h.items.len());
            let mut single_slot = true;
            let mut first_slot = usize::MAX;
            let mut all_have_bounds = true;
            let (mut wlo, mut whi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
            for r in h.items {
                let Some(item) = self.items.get(r) else { continue };
                for d in &item.draws {
                    // (decals are skipped: the part's own shape is enough;
                    // invisible parts are skipped for Roblox Highlight instances
                    // but included for editor selection/hover outlines)
                    if (!h.include_invisible && d.alpha <= 0.0) || d.tex_mode == TexMode::Decal {
                        continue;
                    }
                    let ms = mesh_slot(d);
                    if self.meshes.get(ms).is_none() {
                        continue;
                    }
                    // Frustum-cull parts so off-screen geometry of large
                    // models isn't uploaded or rasterized into the silhouette mask.
                    let (centre, radius) = seen_sphere(&self.meshes, &self.skin, d);
                    if !sphere_visible_rel(&planes, self.last_cam_pos, centre, radius) {
                        continue;
                    }
                    if all_have_bounds {
                        // (a skinned mesh by the pose it is drawn in)
                        if let Some((blo, bhi)) = corners_box(&self.meshes, &self.skin, ms) {
                            let mid = (blo + bhi) * 0.5 * d.size;
                            let half = ((bhi - blo) * 0.5 * d.size).abs();
                            let rot = d.xf.rot;
                            let center = d.xf.pos + rot.x_axis * mid.x + rot.y_axis * mid.y + rot.z_axis * mid.z;
                            let ext = rot.x_axis.abs() * half.x + rot.y_axis.abs() * half.y + rot.z_axis.abs() * half.z;
                            wlo = wlo.min(center - ext);
                            whi = whi.max(center + ext);
                        } else {
                            all_have_bounds = false;
                        }
                    }
                    if first_slot == usize::MAX {
                        first_slot = ms;
                    } else if ms != first_slot {
                        single_slot = false;
                    }
                    let rot = d.xf.rot;
                    let pos = d.xf.pos;
                    pass.scratch_entries.push((
                        ms,
                        crate::highlight::Inst {
                            r0: [rot.x_axis.x, rot.x_axis.y, rot.x_axis.z, pos.x],
                            r1: [rot.y_axis.x, rot.y_axis.y, rot.y_axis.z, pos.y],
                            r2: [rot.z_axis.x, rot.z_axis.y, rot.z_axis.z, pos.z],
                            size: [d.size.x, d.size.y, d.size.z, item.bias],
                        },
                    ));
                }
            }
            if pass.scratch_entries.is_empty() {
                continue;
            }
            let run_start_idx = pass.scratch_runs.len();
            let inst_base = pass.scratch_insts.len() as u32;
            pass.scratch_insts.reserve(pass.scratch_entries.len());
            if single_slot {
                // Fast path: all selected parts share one mesh (e.g. plain Blocks) — skip sorting.
                for &(_, inst) in &pass.scratch_entries {
                    pass.scratch_insts.push(inst);
                }
                let inst_end = pass.scratch_insts.len() as u32;
                pass.scratch_runs.push((first_slot, inst_base..inst_end));
            } else {
                // Group equal meshes into contiguous instanced draws so big Models
                // render in a handful of GPU draw calls instead of one per part.
                pass.scratch_entries.sort_unstable_by_key(|e| e.0);
                let mut cur_slot = usize::MAX;
                let mut cur_start = inst_base;
                for &(ms, inst) in &pass.scratch_entries {
                    let i = pass.scratch_insts.len() as u32;
                    if ms != cur_slot {
                        if cur_slot != usize::MAX {
                            pass.scratch_runs.push((cur_slot, cur_start..i));
                        }
                        cur_slot = ms;
                        cur_start = i;
                    }
                    pass.scratch_insts.push(inst);
                }
                if cur_slot != usize::MAX {
                    let inst_end = pass.scratch_insts.len() as u32;
                    pass.scratch_runs.push((cur_slot, cur_start..inst_end));
                }
            }
            let run_end_idx = pass.scratch_runs.len();
            work.push(crate::highlight::PreparedHighlight {
                draw: h,
                runs: run_start_idx..run_end_idx,
                world_bounds: all_have_bounds.then_some((wlo, whi)),
            });
        }
        pass.draw(
            &rs.device,
            &rs.queue,
            t.size,
            t.samples,
            &t.depth,
            &t.display_view,
            self.last_view_proj,
            self.last_cam_pos,
            &self.meshes,
            &work,
        );
        if self.pixel_probe.is_recording() && !work.is_empty() {
            let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pixel probe tap highlights"),
            });
            self.pixel_probe.tap_tex(
                &mut enc,
                crate::pixel_probe::TAP_HIGHLIGHTS,
                &t.display,
                t.size,
                crate::pixel_probe::TapFormat::DisplayRgba8,
                format!("{} highlight group(s)", work.len()),
            );
            crate::render_thread::perform(&rs.queue, vec![enc], None);
        }
    }

    /// The depth buffer of the picture drawn last, its size and samples.
    pub fn drawn_depth(&self) -> Option<(&wgpu::TextureView, [u32; 2], u32)> {
        self.target.as_ref().map(|t| (&t.depth, t.size, t.samples))
    }

    /// 3D viewport adornments (collaborator camera gizmos, adorn.rs) drawn
    /// onto the finished image, depth-tested against the scene's depth buffer.
    pub fn draw_adorn(&mut self, rs: &egui_wgpu::RenderState, list: &[crate::adorn::AdornDraw]) {
        if list.is_empty() {
            return;
        }
        let Some(t) = self.target.as_ref() else { return };
        let pass = self.adorn[sample_slot(t.samples)].get_or_insert_with(|| {
            crate::with_shader_stack(|| crate::ahead::soft(|| crate::adorn::AdornPass::new(&rs.device, &rs.queue, DISPLAY_FORMAT, t.samples)))
        });
        pass.draw(&rs.device, &rs.queue, &t.depth, &t.display_view, self.last_view_proj, self.last_cam_pos, list);
        if self.pixel_probe.is_recording() {
            let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("pixel probe tap adorn"),
            });
            self.pixel_probe.tap_tex(
                &mut enc,
                crate::pixel_probe::TAP_ADORN,
                &t.display,
                t.size,
                crate::pixel_probe::TapFormat::DisplayRgba8,
                format!("{} adornment(s)", list.len()),
            );
            crate::render_thread::perform(&rs.queue, vec![enc], None);
        }
    }

    /// The last frame's fog (`Globals::fog`) and its linear colour, as
    /// shader.wgsl fog_rgb works it out (world GUIs are fogged the same).
    fn gui_fog(g: &Globals) -> ([f32; 4], [f32; 3]) {
        let c = [g.fog_color[0], g.fog_color[1], g.fog_color[2]];
        if g.fog[2] > 1.5 && g.fog[2] < 2.5 {
            let k = |i: usize| g.ambient[i] + g.outdoor[i] + g.sun_color[i] * g.sun_dir[3] * g.sun_dir[1].max(0.0);
            return (g.fog, [c[0] * k(0), c[1] * k(1), c[2] * k(2)]);
        }
        if g.fog[2] > 2.5 {
            // Atmosphere: the haze band at the horizon (the sky behind a
            // world GUI is close to it at the distances fog shows).
            return (g.fog, [g.atmos[0], g.atmos[1], g.atmos[2]]);
        }
        (g.fog, c)
    }

    /// Voxel lighting gathers the full volume. Its clustered shader can
    /// address every light through the storage array, even beyond the
    /// direct shadow path's fixed-size list.
    fn light_upload_count(&mut self, device: &wgpu::Device, count: usize) -> usize {
        if !self.caps.storage_buffers() {
            return count.min(UNIFORM_MAX_LIGHTS);
        }
        if self.caps.reduced_bindings() {
            return count.min(roblox_editor_core::mech::MAX_LIGHTS);
        }
        let stride = std::mem::size_of::<LightRaw>() as u64;
        let max = self.caps.limits.max_buffer_size.min(u64::from(self.caps.limits.max_storage_buffer_binding_size));
        let n = count.min((max / stride) as usize);
        let bytes = n as u64 * stride;
        if bytes > self.lights_buf.size() {
            let capacity = (n as u64).next_power_of_two().min(max / stride);
            self.lights_buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("clustered lights"),
                size: capacity * stride,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.rebind_globals(device);
            self.direct.uploaded.clear();
        }
        n
    }

    /// Renders a frame at `size` physical pixels; returns the texture to show.
    pub fn render(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size: [u32; 2],
        frame: &Frame,
    ) -> Option<egui::TextureId> {
        self.render_with_effects(rs, size, frame, None)
    }

    /// Samples a pixel for `quality` on this device.
    fn samples(&self, rs: &egui_wgpu::RenderState, quality: Option<crate::quality::Profile>) -> u32 {
        // Shading detail Low draws one sample a pixel, as Studio does at
        // every quality level up to 16 (quality.rs samples(); a weak GPU's
        // levels): 4x MSAA multiplied the raster, the see-through encode
        // and decode (both per sample) and the resolve.
        let low_detail = roblox_editor_core::roblox_editor_settings::performance_value("detail") == "low";
        let manual = if low_detail { 1 } else { SAMPLES };
        let samples = quality.map_or(manual, |profile| profile.samples());
        // (no multisampled textures to sample on OpenGL/mobile: gpu_caps.rs; also
        // stay at 1× once VRAM has hit OOM or an MSAA target allocation failed so
        // Automatic/manual quality never retries a failing MSAA reallocation)
        let single = cfg!(any(target_os = "ios", target_os = "android"))
            || !self.caps.sampled_msaa()
            || self.msaa_unavailable
            || crate::gpu_health::oom_seen()
            || (samples == 2 && !supports_two_samples(rs));
        if single { 1 } else { samples }
    }

    /// The samples the environment probe's faces have. A browser takes the
    /// picture's own, which are at hand: another set would hold the page.
    fn face_samples(&self, picture: u32) -> u32 {
        if cfg!(target_arch = "wasm32") { picture } else { self.probe_samples }
    }

    /// Native phone players use the default indoor lighting. The tightest
    /// binding set has no sampler for the dynamic indoor cube.
    pub fn shows_rooms(&self) -> bool {
        !self.tight && !cfg!(any(target_os = "ios", target_os = "android"))
    }

    /// The 13-unit profile can still afford two history samplers without
    /// changing its glass, environment or ambient-occlusion policy.
    pub fn supports_surface_reflections(&self) -> bool {
        surface_reflection::supported(&self.caps.limits)
    }

    /// Break continuity when replacing the scene or seeking to another
    /// view. Normal video subsampling retains the last completed picture.
    pub fn cut_surface_history(&mut self) {
        if let Some(target) = self.target.as_mut() {
            target.reflection = None;
        }
    }

    /// The most recent draw's reprojection confidence, before per-pixel
    /// visibility and material tests. None when the draw used no history pass.
    pub fn reflection_confidence(&self) -> Option<f32> {
        self.target.as_ref()?.reflection.map(|(_, confidence)| confidence)
    }

    /// Whether a browser can draw the environment probe's faces without
    /// waiting for a shader. Asks for one missing pipeline at a time.
    pub fn faces_ready(&self, rs: &egui_wgpu::RenderState, quality: Option<crate::quality::Profile>) -> bool {
        let Some(viewport) = self.pipelines[sample_slot(self.samples(rs, quality))].as_ref() else { return false };
        let device = &rs.device;
        let terrain = !self.terrain_chunks.is_empty() || !self.terrain_lod_chunks.is_empty();
        if viewport.linear_opaque.get().is_none() {
            viewport.linear_opaque(device);
        } else if viewport.linear_opaque_two_sided.get().is_none() {
            viewport.linear_opaque_two_sided(device);
        } else if viewport.linear_cutout.get().is_none() {
            viewport.linear_cutout(device);
        } else if viewport.linear_cutout_two_sided.get().is_none() {
            viewport.linear_cutout_two_sided(device);
        } else if viewport.linear_terrain.get().is_none() && terrain {
            viewport.linear_terrain(device);
        } else {
            return crate::ahead::asked().ready();
        }
        false
    }

    /// The browser can spend an entire frame (over 150 ms on a measured
    /// WebGL switch) asking for a shader's compile status. Without parallel
    /// compilation, prepare the alternate shaders for the geometry the
    /// opening frames actually use. This creates no render targets.
    pub fn prepare_page_switches(&mut self, device: &wgpu::Device, playing: bool, grass: bool, clouds: bool) {
        let blocking = self.blocking_gl();
        if clouds && self.page_clouds.is_none() && self.clouds.iter().all(Option::is_none) {
            let mut page = Box::new(crate::clouds::PageClouds::prepare());
            if blocking {
                let layout = self.view_light.sky_globals.as_ref().map_or(&self.globals_layout, |(layout, _)| layout);
                let src = shader_source(self.reduced, self.tight, self.caps.storage_buffers(), full_mat_params(&self.caps));
                page.single_sample = Some(crate::clouds::CloudPipelines::new(device, layout, &src, SCENE_FORMAT, 1));
            }
            self.page_clouds = Some(page);
        }
        if !blocking {
            return;
        }
        #[cfg(target_arch = "wasm32")]
        { self.warm_climb = true; }
        let Some(v) = self.pipelines[sample_slot(1)].as_ref() else { return };
        let Some(low) = &v.opaque_low else { return };
        v.prepare_ao(device);
        for (side, full) in [&v.opaque, &v.opaque_two_sided].into_iter().enumerate() {
            if full.get().is_none() && low.iter().all(|row| row[side].get().is_none()) {
                continue;
            }
            for shadowed in 0..low.len() {
                v.opaque_low(device, shadowed, side);
            }
            if side == 0 { v.opaque(device) } else { v.opaque_two_sided(device) };
        }
        if v.uses_terrain() {
            v.terrain_low(device);
            v.terrain(device);
        }
        if grass || v.uses_grass() {
            v.grass_low(device);
            v.grass(device);
        }
        if let Some(low) = &v.decal_low {
            // The player's face can arrive after the first visible frame.
            if playing || v.decal_color[0].get().is_some() || low.iter().any(|p| p.get().is_some()) {
                for shadowed in 0..low.len() {
                    v.decal_low(device, shadowed);
                }
                v.decal_color(device, 0);
            }
        }
    }

    fn blocking_gl(&self) -> bool {
        self.caps.backend == wgpu::Backend::Gl && crate::ahead::asked() == self.before_open
    }

    /// Asks for what every picture at `quality` is drawn with, and for the world interfaces
    /// and effects in `kinds` (`world_gui::Kinds::of`), before the first picture needs them.
    /// Only the browser compiles them meanwhile. False until the first group is ready.
    ///
    /// `shown` says that the game shows. What is only likely to be needed belongs into `kinds`
    /// from then on: it compiles beside the pictures, and the start does not wait for it.
    pub fn prepare(&mut self, rs: &egui_wgpu::RenderState, quality: Option<crate::quality::Profile>, kinds: crate::world_gui::Kinds, shown: bool) -> bool {
        self.shown |= shown;
        #[cfg(target_arch = "wasm32")]
        { self.warm_climb = false; }
        let device = &rs.device;
        let samples = self.samples(rs, quality);
        let tier = (samples, quality.map(|profile| profile.level()));
        let kept = self.prepared.filter(|(_, before)| *before == tier);
        if kept.is_none() {
            self.ensure_pipelines(rs, samples);
            crate::ahead::make(|| self.postfx.ensure_depth_pipes(device, samples));
            let viewport = self.pipelines(samples);
            if quality.is_none_or(|profile| profile.ssao()) {
                viewport.prepare_ao(device);
            }
        }
        let viewport = self.pipelines(samples);
        let low = quality.filter(|profile| profile.detail() < 2.0);
        let parts = |two_sided: usize| {
            if low.and_then(|profile| viewport.opaque_low(device, usize::from(profile.shadow_tile_divisor() != 0), two_sided)).is_none() {
                if two_sided == 0 { viewport.opaque(device) } else { viewport.opaque_two_sided(device) };
                if self.caps.use_depth_prepass() {
                    viewport.depth_prepass(device, two_sided);
                }
            }
        };
        let ticket = kept.map_or_else(|| {
            parts(0);
            // (at another quality, that of all the pictures so far were drawn with)
            let used = |of: fn(&ViewportPipelines) -> bool| self.pipelines.iter().flatten().any(of);
            if used(|made| made.opaque_two_sided.get().is_some() || made.opaque_low.iter().flatten().any(|low| low[1].get().is_some())) {
                parts(1);
            }
            if used(ViewportPipelines::uses_terrain)
                && low.and_then(|_| viewport.terrain_low(device)).is_none()
            {
                viewport.terrain(device);
            }
            if used(ViewportPipelines::uses_grass)
                && low.and_then(|_| viewport.grass_low(device)).is_none()
            {
                viewport.grass(device);
            }
            if used(|made| made.decal_color[0].get().is_some() || made.decal_low.iter().flatten().any(|low| low.get().is_some()))
                && low.and_then(|profile| viewport.decal_low(device, usize::from(profile.shadow_tile_divisor() != 0))).is_none()
            {
                viewport.decal_color(device, 0);
            }
            crate::ahead::asked()
        }, |(ticket, _)| ticket);
        // (what the first picture turns out to lack, it waits for anyway)
        if kinds.two_sided {
            parts(1);
        }
        self.prepared = Some((ticket, tier));
        let new = kept.is_none() || self.kinds != kinds;
        self.kinds = kinds;
        // (passes for other samples belong to the pictures that go on meanwhile)
        if new && self.target.as_ref().is_none_or(|target| target.samples == samples) {
            self.configure_world_gui(rs, samples);
            if kinds.highlight {
                self.highlight[sample_slot(samples)].get_or_insert_with(|| highlight_pass(device, samples));
            }
            if kinds.forcefield {
                self.forcefield[sample_slot(samples)].get_or_insert_with(|| forcefield_pass(rs, samples));
            }
        }
        let ready = ticket.ready();
        if ready {
            self.prepared = Some((Default::default(), tier));
        }
        ready
    }

    pub fn render_with_effects(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size: [u32; 2],
        frame: &Frame,
        fx: Option<&crate::world_gui::FxFrame>,
    ) -> Option<egui::TextureId> {
        self.render_with_culling(rs, size, frame, fx, CullOff::now())
    }

    fn render_with_culling(
        &mut self,
        rs: &egui_wgpu::RenderState,
        size: [u32; 2],
        frame: &Frame,
        fx: Option<&crate::world_gui::FxFrame>,
        off: CullOff,
    ) -> Option<egui::TextureId> {
        let water_travel = self.water_clock.advance(frame.water);
        // (sparks and beams have no part in a picture of the paint of things)
        let fx = fx.filter(|f| !f.draws.is_empty() && !crate::lighting::paint_only());
        let svc_t0 = Instant::now();
        // (the last frame's post chain, had nobody recorded it)
        self.finish_frame(rs);
        self.pool.flush();
        let n_lights = self.light_upload_count(&rs.device, frame.lights.len());
        self.material_uploads = 0;
        let max_dim = self.caps.limits.max_texture_dimension_2d.clamp(1, 8192);
        let size = [size[0].clamp(1, max_dim), size[1].clamp(1, max_dim)];
        // (bench: the Automatic level averaged over the run, and the share of
        // frames per shading tier, as "ms per frame")
        if let Some(q) = frame.quality {
            roblox_editor_core::bench::add("count: quality level", f64::from(q.level()), 1);
            roblox_editor_core::bench::add(match q.detail() as u32 { 0 => "count: tier low", 1 => "count: tier medium", _ => "count: tier high" }, 1.0, 1);
        }
        if roblox_editor_core::profiler::active() {
            roblox_editor_core::profiler::counter("lights", roblox_editor_core::profiler::Cat::Render, frame.lights.len() as f64);
        }
        let mut samples = self.samples(rs, frame.quality);
        // Another sample count or shading tier draws everything at once, as asked for.
        let tier = (samples, frame.quality.map(|profile| profile.level()));
        crate::ahead::wait(self.tier.replace(tier).is_some_and(|before| before != tier));
        let skipped = crate::ahead::skipped();
        if std::mem::replace(&mut self.skipped, skipped) != skipped {
            if let Some(target) = self.target.as_mut() {
                target.depth_history = DepthHistory::default();
                target.reflection = None;
            }
        }
        self.ensure_target(rs, size, samples);
        for p in self.highlight.iter_mut().flatten() {
            p.begin_frame();
        }
        let Some(t) = self.target.as_ref() else {
            return self.texture_id;
        };
        samples = t.samples;
        if self.pixel_probe.shader_probe_active() {
            self.ensure_probe_pipelines(rs, samples);
        }
        if frame.probe.as_ref().is_some_and(|pf| pf.tasks.iter().any(|t| matches!(t, env_probe_gpu::Task::Face(_)))) {
            self.probe.match_samples(&rs.device, self.face_samples(samples), DEPTH_FORMAT);
            self.ensure_pipelines(rs, self.face_samples(samples));
        }
        let device = &rs.device;
        let queue = &rs.queue;
        // cam_pos.w is unused by the camera math. Keep material animation
        // continuous across scene rebuilds, independently of lighting time.
        #[cfg(target_arch = "wasm32")]
        let blocking = self.blocking_gl();
        let mut globals = frame.globals;
        // Publish history only after the new colour and depth are recorded.
        let previous = self.target.as_mut()?.reflection.take();
        let reflection_view = frame.reflection_camera
            .filter(|_| self.supports_surface_reflections() && !frame.wireframe
                && globals.perf[1] == 0.0 && globals.sky_rot[2] == 0.0)
            .and_then(|camera| surface_reflection::View::new(camera, &globals));
        globals.reflection = [0.0; 4];
        globals.wet_view = [0.0; 4];
        if let Some(current) = reflection_view {
            if !self.tight && frame.globals.reflection[2] > 0.0 {
                self.ensure_pipelines(rs, self.face_samples(samples));
            }
            // Keep mapped normals and fallback material controls stable on
            // the first frame and on camera cuts, before a hit is available.
            globals.reflection[2] = frame.globals.reflection[2].clamp(0.0, 1.0);
            globals.reflection[3] = globals.ssao[1];
            if let Some((previous, _)) = previous {
                current.reproject(previous, &mut globals);
            }
        }
        globals.sun_rect = globals.sun_rect.map(|r| self.sun.atlas_rect(r));
        self.last_view_proj = Mat4::from_cols_array_2d(&frame.globals.view_proj);
        self.last_cam_pos = Vec3::new(frame.globals.cam_pos[0], frame.globals.cam_pos[1], frame.globals.cam_pos[2]);
        self.last_cull_vp = frame.cull_view_proj;
        if std::env::var_os("ROBLOX_EDITOR_RENDER_DIAGNOSTICS").is_some() {
            static SEEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let state = if reflection_view.is_none() { 1 } else if globals.reflection[0] == 0.0 { 2 }
                else if globals.reflection[2] <= 0.0 { 4 } else { 8 };
            if SEEN.fetch_or(state, std::sync::atomic::Ordering::Relaxed) & state == 0 {
                eprintln!("SURFACE requested={} active={} confidence={:.2} wet={:.2} env={:.2} samples={samples}",
                    frame.reflection_camera.is_some(), reflection_view.is_some(), globals.reflection[0],
                    globals.reflection[2], globals.sky_grad[1][3]);
            }
            static LAST: std::sync::Mutex<Option<[f32; 4]>> = std::sync::Mutex::new(None);
            let state = [globals.cc_tint[3], globals.bloom[1], globals.bloom[0], globals.params[1]];
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if *last != Some(state) {
                eprintln!("BLOOM intensity={} size={} threshold={} exposure={} dof={:?} pipeline=bright/down/up/composite-before-tone", state[0],state[1],state[2],state[3],globals.dof);
                *last = Some(state);
            }
        }
        // Scene environment probe (env_probe.rs): swap the slots when the
        // blend completed; CB0[32].w is the blend toward the next slot.
        globals.env_spec[3] = 0.0;
        if let Some(pf) = frame.probe.as_ref() {
            if pf.swap {
                self.probe.cur = self.probe.next();
                // This room changed slots. Shared textures and the other
                // cameras' bind groups still point at the same resources.
                self.rebind_room_groups(device);
            }
            globals.env_spec[3] = pf.blend;
        }
        self.last_postfx = frame.postfx;
        self.last_postfx.terrain_capture_id = std::env::var_os("ROBLOX_EDITOR_TERRAIN_CAPTURE_ID").is_some();
        globals.cam_pos[3] = self.material_epoch.elapsed().as_secs_f32();
        // Deterministic isolated render probes (no effect in ordinary runs).
        if let Ok(t) = std::env::var("ROBLOX_EDITOR_MATERIAL_TIME") {
            if let Ok(t) = t.parse::<f32>() { globals.cam_pos[3] = t; }
        }
        if let Some(n) = crate::grass_temporal::index() {
            globals.cam_pos[3] = crate::grass_temporal::time(n);
            use std::io::Write;
            let dir=std::env::var("ROBLOX_EDITOR_GRASS_TEMPORAL").unwrap();
            let mut f=std::fs::OpenOptions::new().create(true).append(true).open(format!("{dir}/frames.jsonl")).unwrap();
            writeln!(f,"{}",serde_json::json!({"frame":n,"shader_time":globals.cam_pos[3],"camera":globals.cam_pos,"spheres":globals.sun_sphere,"matrices":globals.sun_casc,"rects":globals.sun_rect,"viewport":size,"wall":self.material_epoch.elapsed().as_secs_f64()})).unwrap();
        }
        self.update_sky_env(device, queue, &mut globals);
        self.separate_grid(device, queue);
        globals.sky_tint[3] = self.view_light.ground.width();
        self.sync_lut(device, queue, frame.postfx.lut_token);
        self.sync_celestial_textures(device, queue, frame.postfx.sun_texture_token, frame.postfx.moon_texture_token);
        globals.sun_disc_color[3] = if self.view_light.discs.sun.view.is_some() && globals.sun_disc[3] > 0.0 {
            1.0
        } else {
            0.0
        };
        globals.moon_disc_color[3] = if self.view_light.discs.moon.view.is_some() && globals.moon_disc[3] > 0.0 {
            1.0
        } else {
            0.0
        };
        globals.params[0] = globals.params[0].min(n_lights as f32);
        // Only the main view traces water. Keep the scene clock out of
        // the light hash used by stationary panes and environment probes.
        self.vf.base = Some(globals);
        globals.low_outdoor[3] = (frame.water.time / 16.0).fract() * std::f32::consts::TAU;
        self.materials.sync_looks(queue);
        self.gui_fog = Self::gui_fog(&globals);
        self.gui_exposure = globals.params[1];
        self.gui_lightgrid = globals.lightgrid;
        self.gui_sun_params = [if globals.sun_color[3] < 0.5 { 1.0 } else { 0.0 }, roblox_editor_core::mech::SUN_DIST, roblox_editor_core::mech::HYBRID_LERP_SLOPE, if frame.shadows { 1.0 } else { 0.0 }];
        self.gui_sun = crate::world_gui::SunCascades { local: globals.sun_casc, sphere: globals.sun_sphere, rect: globals.sun_rect };
        self.gui_lighting = crate::world_gui::GuiLighting {
            cam_pos: [globals.cam_pos[0], globals.cam_pos[1], globals.cam_pos[2]],
            ambient: [globals.low_ambient[0], globals.low_ambient[1], globals.low_ambient[2]],
            sky_ambient: [globals.low_outdoor[0], globals.low_outdoor[1], globals.low_outdoor[2]],
            lamp0: [
                globals.sun_color[0] * globals.sun_dir[3],
                globals.sun_color[1] * globals.sun_dir[3],
                globals.sun_color[2] * globals.sun_dir[3],
            ],
            lamp1: [globals.lamp1[0], globals.lamp1[1], globals.lamp1[2]],
            sun_dir: [globals.sun_dir[0], globals.sun_dir[1], globals.sun_dir[2]],
        };
        let mut stats = RenderStats {
            rebuilds: self.stats.rebuilds,
            ..Default::default()
        };

        self.requeue_quiet();
        let cam = Vec3::new(
            frame.globals.cam_pos[0],
            frame.globals.cam_pos[1],
            frame.globals.cam_pos[2],
        );
        // New parts join their cells' static batches once they've settled.
        {
            let _p = roblox_editor_core::bench::scope("render_static_rebuild");
            stats.rebuilds += self.update_static(device, queue, cam);
        }
        self.free_posed_stills();
        self.flush_static_writes(queue);
        let mut dirty = std::mem::take(&mut self.st.caster_dirty);
        self.sun_cache.invalidate(&dirty);
        let reposed = self.reposed_still_casters();
        if !self.reposed.is_empty() && self.vf.has_planar_targets()
            && self.st.batches.iter().any(|b| self.reposed.contains(&b.key.0)) {
            // A stationary skinned mesh can change vertices without a
            // static-buffer write, even when it casts no shadow.
            self.vf.planar_changed();
        }
        // Only edits to stationary casters can change the cached depth. The
        // sun draws GPU-skinned meshes separately over that depth every frame.
        if !reposed.is_empty() && self.reposed.iter().any(|&slot| self.meshes.get(slot).is_some_and(|m| !m.storage)) {
            self.sun_cache.invalidate(&reposed);
        }
        self.reposed.clear();
        dirty.extend_from_slice(&reposed);

        let blend_axis = transparent_axis(frame.cull_view_proj);
        let vp_rel = self.last_view_proj;
        let planes = if off.frustum { [glam::Vec4::W; 5] } else { frustum_rel(vp_rel) };
        let tan_half_fov = (frame.fov_y * 0.5).tan();
        let mesh_lod_view = MeshLodView::new(cam, tan_half_fov);
        // A part whose bounding radius covers less than LOD_MIN_PX pixels is skipped.
        let focal = size[1] as f32 * 0.5 / tan_half_fov.max(1e-3);
        let lod_px = frame.quality.map_or(roblox_editor_core::mech::LOD_MIN_PX, |p| p.lod_radius_pixels(size[1]));
        let lod_k = if off.lod { 0.0 } else { lod_px / focal };
        // Manual detail still has the highest Studio quality level's draw limit.
        // The diagnostic override bypasses it for the cloud depth probe.
        let draw_distance = if off.distance {
            f32::INFINITY
        } else {
            frame.quality.unwrap_or_else(|| crate::quality::Profile::at(21)).distance()
        };

        if !off.occlusion && !frame.wireframe {
            let _occ_scope = roblox_editor_core::bench::scope("r_occlusion");
            let dyn_key = (self.items_generation, self.static_gen, self.mesh_gen, self.dyn_occluders.len());
            let occ_key = (
                vp_rel.to_cols_array().map(f32::to_bits),
                [cam.x.to_bits(), cam.y.to_bits(), cam.z.to_bits()],
                draw_distance.to_bits(),
                off.frustum,
                dyn_key,
            );
            if self.cull_scratch.occ_build_key != Some(occ_key) {
                self.cull_scratch.occ_build_key = Some(occ_key);
                if self.cull_scratch.dyn_occ_key != dyn_key {
                    self.cull_scratch.dyn_occ_key = dyn_key;
                    self.cull_scratch.dyn_occ_boxes.clear();
                    for r in &self.dyn_occluders {
                        let Some(item) = self.items.get(r) else { continue };
                        for d in &item.draws {
                            if !shows(d) || pass_of(d) != Some(Pass::Opaque) || d.alpha < 0.999 {
                                continue;
                            }
                            let mslot = mesh_slot(d);
                            let Some(m) = self.meshes.get(mslot) else { continue };
                            if m.storage || m.cull == Some(false) {
                                continue;
                            }
                            let Some((olo, ohi)) = m.occluder else { continue };
                            let raw = to_raw(d, item.bias);
                            if !raw_is_solid_occluder(&raw) {
                                continue;
                            }
                            if let Some(ob) = crate::occlusion::OccluderBox::from_part(
                                u32::MAX,
                                raw.r0,
                                raw.r1,
                                raw.r2,
                                [raw.size[0], raw.size[1], raw.size[2]],
                                olo,
                                ohi,
                            ) {
                                self.cull_scratch.dyn_occ_boxes.push(ob);
                            }
                        }
                    }
                }
                let st_raw = &self.st.raw;
                self.occlusion.build(
                    vp_rel,
                    cam,
                    &planes,
                    draw_distance,
                    &self.st.occluders,
                    &self.st.occluder_cells,
                    |slot| st_raw.get(slot as usize).is_some_and(raw_is_solid_occluder),
                    &self.cull_scratch.dyn_occ_boxes,
                );
            }
        } else {
            self.cull_scratch.occ_build_key = None;
            self.occlusion.build(vp_rel, cam, &planes, draw_distance, &[], &[], |_| false, &[]);
        }

        let r_scope = roblox_editor_core::bench::scope("r_static_cull");
        // Static batches: frustum + occlusion test per cell, then trim the smallest parts.
        // Pre-classify each spatial cell once so occluded or out-of-frustum
        // cells skip all their batches in O(1), and fully-visible cells skip
        // per-batch frustum/occlusion tests.
        let mut cell_cull = std::mem::take(&mut self.cull_scratch.cell_cull);
        cell_cull.clear();
        cell_cull.reserve(self.st.cells.list.len());
        let draw_dist_sq = draw_distance * draw_distance;
        for cell in &self.st.cells.list {
            let state = match cell.bounds {
                None => 0u8,
                Some((clo, chi)) => {
                    if !box_visible_rel(&planes, cam, clo, chi) || box_distance(cam, clo, chi) > draw_distance {
                        0u8
                    } else {
                        let occ = self.occlusion.test_aabb(clo, chi);
                        if occ == crate::occlusion::Visibility::Occluded {
                            0u8
                        } else if occ == crate::occlusion::Visibility::Visible
                            && box_inside_rel(&planes, cam, clo, chi)
                            && (!draw_distance.is_finite() || {
                                let far = (cam - clo).abs().max((cam - chi).abs());
                                far.length_squared() <= draw_dist_sq
                            })
                        {
                            1u8
                        } else {
                            2u8
                        }
                    }
                }
            };
            cell_cull.push(state);
        }
        let mut static_ranges = std::mem::take(&mut self.cull_scratch.static_ranges);
        static_ranges.clear();
        let mut push_range = |pass, key: (usize, usize), start, end, lo: Vec3, hi: Vec3| {
            let lod = self
                .meshes
                .get(key.0)
                .map_or(0, |mesh| mesh.scene_lod_box(mesh_lod_view, lo, hi, &self.st.raw[start as usize..end as usize]));
            match static_ranges.last_mut() {
                Some(last) if last.0 == pass && last.1 == key && last.3 == start && last.4 == lod => last.3 = end,
                _ => static_ranges.push((pass, key, start, end, lod)),
            }
        };
        for b in &self.st.batches {
            let cstate = cell_cull.get(b.cell as usize).copied().unwrap_or(2);
            if cstate == 0 {
                stats.culled_batches += 1;
                continue;
            }
            let (distance, occ_vis, straddles_frustum, straddles_dist) = if cstate == 1 {
                (box_distance(cam, b.lo, b.hi), crate::occlusion::Visibility::Visible, false, false)
            } else {
                if !box_visible_rel(&planes, cam, b.lo, b.hi) {
                    stats.culled_batches += 1;
                    continue;
                }
                let distance = box_distance(cam, b.lo, b.hi);
                if distance > draw_distance {
                    stats.culled_batches += 1;
                    continue;
                }
                let occ_vis = self.occlusion.test_aabb(b.lo, b.hi);
                if occ_vis == crate::occlusion::Visibility::Occluded {
                    stats.culled_batches += 1;
                    continue;
                }
                let straddles_frustum = !box_inside_rel(&planes, cam, b.lo, b.hi);
                let straddles_dist = draw_distance.is_finite() && {
                    let far = (cam - b.lo).abs().max((cam - b.hi).abs());
                    far.length_squared() > draw_dist_sq
                };
                (distance, occ_vis, straddles_frustum, straddles_dist)
            };
            let r_min = lod_k * distance;
            let radii = &self.st.radii[b.start as usize..(b.start + b.count) as usize];
            let n = radii.partition_point(|r| *r >= r_min) as u32;
            stats.lod_skipped += (b.count - n) as usize;
            if n == 0 {
                continue;
            }
            let tris_per_inst = self.meshes.get(b.key.0).map_or(0, |m| m.count / 3);
            let per_inst_occ = occ_vis == crate::occlusion::Visibility::Partial
                && (tris_per_inst >= 200 || n.saturating_mul(tris_per_inst) >= 600);
            let has_hidden = self.st.cells.list[b.cell as usize].hidden > 0;
            if straddles_frustum || straddles_dist || per_inst_occ || has_hidden {
                let mut run_start = u32::MAX;
                for slot in b.start..b.start + n {
                    let raw = &self.st.raw[slot as usize];
                    let mut keep = raw.size[0] > 0.0;
                    if keep && (straddles_frustum || straddles_dist) {
                        let centre = Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]);
                        let rad = self.st.radii[slot as usize];
                        if straddles_frustum && (!sphere_visible_rel(&planes, cam, centre, rad)
                            || !mesh_visible(&planes, cam, &self.meshes, b.key.0, raw)) {
                            keep = false;
                        } else if straddles_dist && mesh_lod_view.distance_squared(raw) > draw_dist_sq {
                            keep = false;
                            stats.lod_skipped += 1;
                        }
                    }
                    if keep && per_inst_occ {
                        let (ilo, ihi) = raw_aabb(raw);
                        if self.occlusion.is_occluded(ilo, ihi) {
                            keep = false;
                        }
                    }
                    if keep {
                        if run_start == u32::MAX {
                            run_start = slot;
                        }
                    } else if run_start != u32::MAX {
                        push_range(b.pass, b.key, run_start, slot, b.lo, b.hi);
                        run_start = u32::MAX;
                    }
                }
                if run_start != u32::MAX {
                    push_range(b.pass, b.key, run_start, b.start + n, b.lo, b.hi);
                }
                continue;
            }
            push_range(b.pass, b.key, b.start, b.start + n, b.lo, b.hi);
        }
        self.cull_scratch.cell_cull = cell_cull;

        drop(r_scope);
        let r_scope = roblox_editor_core::bench::scope("r_per_frame_cull");
        // Per-frame items: moving, new and see-through parts. Reuse persistent
        // scratch buffers to avoid per-frame WASM heap allocations.
        let mut scratch = std::mem::take(&mut self.cull_scratch);
        scratch.raw.clear();
        // Moving casters the view leaves out (out of view, past the draw
        // distance or too small on screen) that can still cast into a sun
        // cascade or a shadowed light's range: drawn into those shadow maps
        // only. Studio culls casters by each shadow view's own volume, never
        // by the camera's [verified: Studio 0.748
        // ShadowCascadeDispatchView::cullJob queries the octree with the
        // cascade's light frustum (Frustum::expandCameraWithBorderAndExtendDepth),
        // ShadowFrustumDispatchView::cullJob a light's].
        let shadow_cull = frame.quality.unwrap_or(crate::quality::Profile::at(21)).shadow_cull_texels();
        // Each cascade's caster box (cascade-relative) and its smallest caster radius (studs).
        let cascade_reach: Vec<([glam::Vec4; 5], Vec3, f32)> = if frame.shadows {
            let smallest = crate::sun_shadow::smallest_casters(&frame.sun_cascades, shadow_cull);
            frame
                .sun_cascades
                .iter()
                .zip(smallest)
                .map(|(c, radius)| (frustum(c.caster_view_proj_rel()), c.centre, radius))
                .collect()
        } else {
            Vec::new()
        };
        // Each shadowed light's position and reach (its range around the
        // whole emitting rectangle, as its shadow pass below).
        let lit_reach: Vec<(Vec3, f32)> = if self.lshadow.disabled {
            Vec::new()
        } else {
            frame.lights[..n_lights]
                .iter()
                .filter(|l| l.extra[3] >= 0.0 && (l.extra[3] as usize) < roblox_editor_core::mech::LSHADOW_MAX_LIGHTS)
                .map(|l| (Vec3::from_slice(&l.pos_range[..3]), l.pos_range[3] + l.extra[0].hypot(l.extra[1])))
                .collect()
        };
        let any_shadow = !cascade_reach.is_empty() || !lit_reach.is_empty();
        // A caster out of view casts into it only if its shadow, the
        // sphere swept SUN_SHADOW_SWEEP studs the way the light travels,
        // reaches the view [verified: Studio 0.748
        // ShadowCascadeDispatchView::shouldVisitNode tests the node swept
        // 2000 studs along the light against the camera's planes].
        let sweep = frame.sun_cascades[0].travel * roblox_editor_core::mech::SUN_SHADOW_SWEEP;
        let shadow_in_view = |c: Vec3, r: f32| {
            let rel = c - cam;
            planes.iter().all(|p| {
                let n = p.truncate();
                n.dot(rel).max(n.dot(rel + sweep)) + p.w >= -r
            })
        };
        let casts_into = |c: Vec3, r: f32| {
            (shadow_in_view(c, r)
                && cascade_reach
                    .iter()
                    .any(|(p, centre, r_min)| r >= *r_min && sphere_visible_rel(p, *centre, c, r)))
                || lit_reach.iter().any(|(p, reach)| (c - *p).length() <= reach + r)
        };
        let pf_key = (self.items_generation, self.static_gen, self.mesh_gen, self.per_frame.len());
        if scratch.per_frame_key != pf_key {
            scratch.per_frame_key = pf_key;
            scratch.per_frame_bounds.clear();
            scratch.per_frame_bounds.reserve(self.per_frame.len());
            for &r in &self.per_frame {
                let Some(item) = self.items.get(&r) else { continue };
                let (center, radius) = item_sphere(&self.meshes, &self.skin, &item.draws);
                let mut flags = 0u8;
                for d in &item.draws {
                    if !shows(d) {
                        continue;
                    }
                    if d.cast_shadow && matches!(pass_of(d), Some(Pass::Opaque | Pass::Cutout)) {
                        flags |= 1;
                    }
                    if self.meshes.get(mesh_slot(d)).is_some_and(|m| m.storage) {
                        flags |= 2;
                    }
                }
                if radius >= 0.0 {
                    scratch.per_frame_bounds.push((r, center, radius, flags));
                }
            }
        }
        // In shares over the worker threads; joined in order, the lists are one pass's.
        let (items, meshes, skin, occlusion) = (&self.items, &self.meshes, &self.skin, &self.occlusion);
        let occ_active = occlusion.is_active();
        let cull_share = |share: &[(Ref, Vec3, f32, u8)], out: &mut PerFrameLists| {
            for &(r, b_center, b_rad, b_flags) in share {
                // (bones move without a change of the item)
                let posed = (b_flags & 2 != 0).then(|| items.get(&r)).flatten();
                let (b_center, b_rad) = posed.map_or((b_center, b_rad), |item| item_sphere(meshes, skin, &item.draws));
                let in_view = sphere_visible_rel(&planes, cam, b_center, b_rad);
                let dist = (b_center - cam).length();
                let occluded_whole = in_view
                    && occ_active
                    && occlusion.is_occluded(b_center - Vec3::splat(b_rad), b_center + Vec3::splat(b_rad));
                if !in_view || occluded_whole || dist - b_rad > draw_distance || b_rad < lod_k * (dist - b_rad).max(0.0) {
                    if !(any_shadow && (b_flags & 1) != 0 && casts_into(b_center, b_rad)) {
                        out.lod_skipped += usize::from(in_view && !occluded_whole);
                        continue;
                    }
                }
                let Some(item) = items.get(&r) else {
                    continue;
                };
                let solid_host = item.draws.first().is_none_or(|h| {
                    h.tex_mode != TexMode::Decal
                        && (!shows(h) || (h.alpha >= 0.999 && h.material_id != 1584))
                });
                for d in &item.draws {
                    let rad = radius_of(d);
                    if !shows(d) {
                        continue;
                    }
                    let seen = seen_sphere(meshes, skin, d);
                    let in_view = !occluded_whole && sphere_visible_rel(&planes, cam, seen.0, seen.1)
                        // Keep blended casters in the blend list, including
                        // those outside the view that still shadow the scene.
                        && (!matches!(pass_of(d), Some(Pass::Opaque | Pass::Cutout))
                            || mesh_visible(&planes, cam, meshes, mesh_slot(d), &to_raw(d, item.bias)));
                    let dist = (d.xf.pos - cam).length();
                    let occluded_draw = in_view
                        && occ_active
                        && d.material != 5.0
                        && occlusion.is_occluded(seen.0 - Vec3::splat(seen.1), seen.0 + Vec3::splat(seen.1));
                    // Match the static batch's nearest box distance at the draw
                    // boundary, including broad, thin Parts that face the camera.
                    let beyond_limit = dist > draw_distance && (dist - rad > draw_distance
                        || mesh_lod_view.distance_squared(&to_raw(d, item.bias)) > draw_dist_sq);
                    if !in_view || occluded_draw || beyond_limit || rad < lod_k * (dist - rad).max(0.0) {
                        out.lod_skipped += usize::from(in_view && !occluded_draw);
                        let pass = pass_of(d);
                        if any_shadow && d.cast_shadow && matches!(pass, Some(Pass::Opaque | Pass::Cutout)) {
                            if casts_into(seen.0, seen.1) {
                                let list = if pass == Some(Pass::Opaque) { &mut out.shadow_opaque } else { &mut out.shadow_cutout };
                                list.push((draw_key(d), to_raw(d, item.bias), radius_about(d, seen)));
                            }
                        }
                        continue;
                    }
                    // A piece of terrain water: frustum-culled and occlusion-culled by its own box
                    // (every piece has the whole water's box; game_view.rs).
                    let piece_hidden = d.material == 5.0
                        && d.custom_mesh.is_some()
                        && meshes.get(mesh_slot(d)).and_then(|m| m.bounds).is_some_and(|(lo, hi)| {
                            let c = d.xf.pos + d.xf.rot * ((lo + hi) * 0.5 * d.size);
                            let half = (hi - lo) * 0.5 * d.size;
                            let rad_p = half.length();
                            if !sphere_visible_rel(&planes, cam, c, rad_p) {
                                return true;
                            }
                            if occlusion.is_active() {
                                let r = d.xf.rot;
                                let ext = r.x_axis.abs() * half.x + r.y_axis.abs() * half.y + r.z_axis.abs() * half.z;
                                return occlusion.is_occluded(c - ext, c + ext);
                            }
                            false
                        });
                    let raw = to_raw(d, item.bias);
                    match pass_of(d) {
                        Some(Pass::Opaque) => out.dyn_opaque.push((draw_key(d), raw, radius_about(d, seen))),
                        Some(Pass::Cutout) => out.dyn_cutout.push((draw_key(d), raw, radius_about(d, seen))),
                        Some(Pass::Decal) => out.dyn_decal.push((draw_key(d), raw)),
                        // A see-through union is drawn two-sided (its winding
                        // isn't trusted): from inside its box every face Studio
                        // would draw faces away, so nothing shows (Place B's
                        // camera inside a Neon union). File meshes have known
                        // sides: Studio draws a translucent sheet's front from
                        // inside its box and culls its back (both sides when
                        // DoubleSided; checks/translucent-inside), as the GPU
                        // does here. (Not terrain water, material 5, nor
                        // decals: their boxes span the map / the host.)
                        None if d.custom_mesh.is_some() && !culling_known(meshes, mesh_slot(d)) && d.material != 5.0 && d.tex_mode != TexMode::Decal && camera_inside(d, cam) => {}
                        // Terrain water: its own pass (water.rs).
                        None if d.custom_mesh.is_some() && d.material == 5.0 => {
                            out.water_seen = true;
                            if !piece_hidden {
                                out.water.push((draw_key(d), raw));
                            }
                        }
                        None if solid_host && d.tex_mode == TexMode::Decal && d.texture.is_some() => {
                            out.surface_decals.push((dist, draw_key(d), raw))
                        }
                        None => {
                            let depth = (d.xf.pos - cam).dot(blend_axis);
                            out.blended.push((depth, draw_key(d), raw));
                        }
                    }
                }
            }
        };
        let shares = roblox_editor_core::pool::shares(&scratch.per_frame_bounds, PER_FRAME_SHARE, &mut scratch.per_frame_lists, |share, out| {
            out.clear();
            cull_share(share, out);
        });
        let (first, others) = shares.split_at_mut(1);
        for share in others {
            first[0].append(share);
        }
        let PerFrameLists { dyn_opaque, dyn_cutout, dyn_decal, blended, surface_decals, water: _, shadow_opaque, shadow_cutout, lod_skipped, water_seen } = &mut first[0];
        let water_seen = *water_seen;
        stats.lod_skipped += *lod_skipped;
        drop(r_scope);
        let r_scope = roblox_editor_core::bench::scope("r_sort_upload");
        // (stable sorts of indices: the same order as sorting the 144-byte
        // instances in place, without moving them around)
        sort_stable_by(dyn_opaque, |a, b| a.0.cmp(&b.0));
        sort_stable_by(dyn_cutout, |a, b| a.0.cmp(&b.0));
        sort_stable_by(dyn_decal, |a, b| a.0.cmp(&b.0));
        sort_stable_by(shadow_opaque, |a, b| a.0.cmp(&b.0));
        sort_stable_by(shadow_cutout, |a, b| a.0.cmp(&b.0));
        // Refractive glass replaces the pixel from a snapshot. On devices
        // without that binding, glass uses ordinary alpha blending and must
        // share the depth order of other translucent parts and effects.
        let glass_count = if self.tight {
            sort_stable_by(blended, |a, b| b.0.total_cmp(&a.0));
            0
        } else {
            sort_stable_by(blended, |a, b| transparent_order(a.2.extra[0], a.0, b.2.extra[0], b.0));
            blended.partition_point(|e| (e.2.extra[0] as u32 & 7) == 3)
        };
        // Back to front; equal distances keep source order (stable sort).
        sort_stable_by(surface_decals, |a, b| b.0.total_cmp(&a.0));
        let list = &first[0];
        let PerFrameLists { dyn_opaque, dyn_cutout, dyn_decal, blended, surface_decals, water, shadow_opaque, shadow_cutout, .. } = list;
        let raw = &mut scratch.raw;
        raw.reserve(
            dyn_opaque.len()
                + dyn_cutout.len()
                + dyn_decal.len()
                + surface_decals.len()
                + blended.len()
                + water.len()
                + shadow_opaque.len()
                + shadow_cutout.len(),
        );
        raw.extend(dyn_opaque.iter().map(|e| e.1));
        raw.extend(dyn_cutout.iter().map(|e| e.1));
        raw.extend(dyn_decal.iter().map(|e| e.1));
        raw.extend(surface_decals.iter().map(|e| e.2));
        raw.extend(blended.iter().map(|e| e.2));
        raw.extend(water.iter().map(|e| e.1));
        raw.extend(shadow_opaque.iter().map(|e| e.1));
        raw.extend(shadow_cutout.iter().map(|e| e.1));
        let raw_len = raw.len();
        let packed = scene_batches::pack(&static_ranges, &self.st.raw, raw, &mut scratch.packed_ranges);
        if raw.len() > self.instance_cap {
            self.instance_cap = raw.len().next_power_of_two();
            let old = std::mem::replace(
                &mut self.instance_buf,
                Self::make_buf(
                    device,
                    "instances",
                    self.instance_cap * std::mem::size_of::<InstanceRaw>(),
                ),
            );
            #[cfg(target_arch = "wasm32")]
            old.destroy();
            #[cfg(not(target_arch = "wasm32"))]
            drop(old);
        }
        let instances = bytemuck::cast_slice::<_, u8>(raw);
        let same_blends = !instances.is_empty() && self.blend_bytes == instances;
        if !same_blends {
            self.blend_bytes.clear();
            if !instances.is_empty() {
                queue.write_buffer(&self.instance_buf, 0, instances);
                if raw_len == blended.len() {
                    self.blend_bytes.extend_from_slice(instances);
                }
            }
        }
        // Runs of equal keys in a per-frame list → (key, start, end) in `raw`.
        let runs = |keys: &mut dyn Iterator<Item = (usize, usize)>,
                    base: u32|
         -> Vec<((usize, usize), u32, u32)> {
            let mut out: Vec<((usize, usize), u32, u32)> = Vec::new();
            for (i, k) in keys.enumerate() {
                let at = base + i as u32;
                match out.last_mut() {
                    Some(l) if l.0 == k && l.2 == at => l.2 = at + 1,
                    _ => out.push((k, at, at + 1)),
                }
            }
            out
        };
        let mut base = 0u32;
        let opaque_runs = runs(&mut dyn_opaque.iter().map(|e| e.0), base);
        base += dyn_opaque.len() as u32;
        let cutout_runs = runs(&mut dyn_cutout.iter().map(|e| e.0), base);
        base += dyn_cutout.len() as u32;
        let decal_runs = runs(&mut dyn_decal.iter().map(|e| e.0), base);
        base += dyn_decal.len() as u32;
        let surface_decal_runs = runs(&mut surface_decals.iter().map(|e| e.1), base);
        base += surface_decals.len() as u32;
        let (blend_cast_runs, blend_cast_cutout_runs) = blend_casters(&blended, base);
        let glass_end = base + glass_count as u32;
        let mut blend_runs = runs(&mut blended[..glass_count].iter().map(|e| e.1), base);
        blend_runs.extend(runs(&mut blended[glass_count..].iter().map(|e| e.1), glass_end));
        base += blended.len() as u32;
        let water_runs = runs(&mut water.iter().map(|e| e.0), base);
        // (the shadow-only casters follow the water)
        let shadow_only_base = base + water.len() as u32;
        stats.shadow_only = shadow_opaque.len() + shadow_cutout.len();
        let has_glass = glass_count > 0;
        // See-through Neon blends against the opaque snapshot too
        // (shader.wgsl neon_over_scene).
        let has_neon = blended[glass_count..].iter().any(|e| (e.2.extra[0] as u32 & 7) == 1);
        stats.items = self.items.len();
        stats.static_instances = self.st.used - self.st.hidden;
        stats.batches = self.st.batches.len();
        stats.per_frame_items = self.per_frame.len();
        stats.drawn_instances = static_ranges
            .iter()
            .map(|r| (r.3 - r.2) as usize)
            .sum::<usize>()
            + raw_len
            - shadow_opaque.len()
            - shadow_cutout.len();
        if frame.lines.len() > self.line_cap {
            self.line_cap = frame.lines.len().next_power_of_two();
            let old = std::mem::replace(
                &mut self.line_buf,
                Self::make_buf(
                    device,
                    "lines",
                    self.line_cap * std::mem::size_of::<LineVertex>(),
                ),
            );
            #[cfg(target_arch = "wasm32")]
            old.destroy();
            #[cfg(not(target_arch = "wasm32"))]
            drop(old);
        }
        if !frame.lines.is_empty() {
            queue.write_buffer(&self.line_buf, 0, bytemuck::cast_slice(frame.lines));
        }

        drop(r_scope);
        self.gui_n_lights = n_lights as u32;
        roblox_editor_core::bench::add("count: lights", n_lights as f64, 1);
        let [x, y, z, _] = frame.globals.cam_pos;
        let eye = [x, y, z];
        let lights = self.light_selection.select(frame.lights, eye, n_lights);
        let changed = self.direct.upload(queue, &self.lights_buf, (!self.reduced).then_some(&self.light_cells_buf), lights, eye);
        if !self.view_light.detached {
            // A different client may have used the buffers in between.
            // Compare against the last main selection in that case.
            let changed = if std::mem::take(&mut self.lights_displaced) {
                bytemuck::cast_slice::<_, u8>(&self.main_lights) != bytemuck::cast_slice::<_, u8>(lights)
            } else { changed };
            if changed { self.vf.planar_changed(); }
        }

        // The sun's shadow cascades (sun_shadow.rs): which to redraw.
        let diagnostic_back = std::env::var_os("ROBLOX_EDITOR_CULL_BACK").is_some() || std::env::var_os("ROBLOX_EDITOR_CULL_SWITCH").is_some_and(|p| std::path::Path::new(&p).exists());
        let mut scene_gen = self.caster_gen.wrapping_add(if diagnostic_back { 1u64 << 63 } else { 0 });
        if frame.shadows && self.view_light.detached {
            // Both the active cascade and its saved static depth belong to
            // the client whose static stream supplied the casters.
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            self.static_buf.hash(&mut h);
            scene_gen = scene_gen.wrapping_add(h.finish());
        }
        static GRASS_SHADOWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let grass_shadows = *GRASS_SHADOWS.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NO_GRASS_SHADOW").is_none());
        let grass_radius_scale = if frame.quality.is_some_and(|p| p.grass() == 1) { 0.5 } else { 1.0 };
        let preserve_shadow_cache = std::mem::take(&mut self.preserve_shadow_cache);
        let mut sun_due = if frame.shadows {
            // Grass shadow casters pass wind=false (static), so grass chunks
            // do not force continuous shadow redraws while idle.
            // Sorting puts even stationary panes in the per-frame list.
            // Only depth-only built-ins have no mutable mesh or alpha map.
            let other_movers = !opaque_runs.is_empty()
                || !cutout_runs.is_empty()
                || !shadow_opaque.is_empty()
                || !shadow_cutout.is_empty()
                || !blend_cast_cutout_runs.is_empty()
                || !reposed.is_empty();
            let plain = !other_movers && !blend_cast_runs.is_empty()
                && blend_cast_runs.iter().all(|r| r.0 .0 < BUILTIN_MESHES);
            let unchanged = plain && same_blends && self.sun_blends == blend_cast_runs;
            if !unchanged {
                self.sun_blends.clear();
                if plain {
                    self.sun_blends.extend_from_slice(&blend_cast_runs);
                }
            }
            self.sun.plan_casters(&frame.sun_cascades, scene_gen, other_movers || !blend_cast_runs.is_empty(), unchanged)
        } else {
            self.sun_blends.clear();
            if !preserve_shadow_cache {
                self.sun.forget();
                self.sun_casters = [[0; 2]; crate::sun_shadow::CASCADES];
            }
            [false; crate::sun_shadow::CASCADES]
        };
        if frame.shadows && grass_shadows && self.grass_shadow_gen != self.last_grass_shadow_gen {
            self.last_grass_shadow_gen = self.grass_shadow_gen;
            sun_due[0] = true;
            if sun_due.len() > 1 {
                sun_due[1] = true;
            }
        }
        let dyn_dirty = std::mem::take(&mut self.dynamic_caster_dirty);
        if frame.shadows && !dyn_dirty.is_empty() && (frame.immediate_shadows || dyn_dirty.len() <= 32) {
            for ci in 1..crate::sun_shadow::CASCADES {
                if sun_due[ci] {
                    continue;
                }
                if let Some((c_planes, centre, r_min)) = cascade_reach.get(ci) {
                    if dyn_dirty.iter().any(|&(c, r)| r >= *r_min && sphere_visible_rel(c_planes, *centre, c, r)) {
                        sun_due[ci] = true;
                        self.sun.mark_drawn(ci, &frame.sun_cascades[ci], scene_gen);
                    }
                }
            }
        }

        if frame.shadows && frame.immediate_shadows && !reposed.is_empty() {
            for ci in 1..crate::sun_shadow::CASCADES {
                if !sun_due[ci] {
                    sun_due[ci] = true;
                    self.sun.mark_drawn(ci, &frame.sun_cascades[ci], scene_gen);
                }
            }
        }

        if sun_due.iter().any(|&due| due) {
            self.sun.upload(queue, &frame.sun_cascades);
        }

        let water_near = water_seen
            || !water_runs.is_empty()
            || !self.terrain_water_chunks.is_empty()
            || !self.terrain_lod_water.is_empty();
        if water_near && !frame.wireframe {
            if let (Some(vp), Some(tgt)) = (self.pipelines[sample_slot(samples)].as_ref(), self.target.as_mut()) {
                let (normals, made) = self.water_normals.ready(device, queue, water_travel);
                if tgt.water_bg.as_ref().is_none_or(|(of, _)| *of != made) {
                    let scene = tgt.scene_copy.create_view(&Default::default());
                    tgt.water_bg = Some((made, vp.water.bind(device, normals, &scene, &tgt.depth)));
                }
            }
        }

        if self.pixel_probe.is_recording() {
            let (backend, binding_tier, _) = self.pixel_inspect_env_info();
            let lighting_style = if globals.sun_color[3] < 0.5 {
                "Realistic".to_string()
            } else {
                "Soft".to_string()
            };
            let tonemap = if globals.params[2] > 0.5 {
                "Retro".to_string()
            } else {
                "Default (Filmic/ACES)".to_string()
            };
            let disp_size = self.target.as_ref().map_or(size, |t| t.size);
            self.pixel_probe.update_frame_meta(
                backend,
                binding_tier,
                samples,
                lighting_style,
                tonemap,
                self.gui_exposure,
                disp_size,
            );
        }
        let probe_active = self.pixel_probe.shader_probe_active();
        if fx.is_some() {
            self.configure_world_gui(rs, samples);
        }
        let scene_lod = |key: (usize, usize), instances: &[InstanceRaw]| {
            self.meshes.get(key.0).map_or(0, |mesh| mesh.scene_lod(mesh_lod_view, instances))
        };
        let probe_bg = if probe_active {
            self.pixel_probe.probe_bind_group().cloned()
        } else {
            None
        };

        if frame.wireframe {
            let mut max_seq_corners = 0u32;
            let mut ensure_mesh_wire = |mesh_idx: usize, lod: usize| {
                let Some(mesh) = self.meshes.get(mesh_idx) else {
                    return;
                };
                let corners = mesh.lod_corners(lod);
                if corners.is_empty() || mesh.vbuf.size() == 0 {
                    return;
                }
                let base_shift = if cfg!(target_arch = "wasm32") { mesh.base_vertex } else { 0 };
                if let Some(remap) = &mesh.remap {
                    let key = (mesh.bind_key, mesh.first_index, mesh.base_vertex, corners.start, corners.end);
                    self.wire_indices.entry(key).or_insert_with(|| {
                        let start = (corners.start as usize).min(remap.len());
                        let end = (corners.end as usize).min(remap.len());
                        let idx = build_wire_indices(&remap[start..end], base_shift);
                        let count = idx.len() as u32;
                        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("wireframe mesh indices"),
                            contents: bytemuck::cast_slice(&idx),
                            usage: wgpu::BufferUsages::INDEX,
                        });
                        (buf, count)
                    });
                } else if cfg!(target_arch = "wasm32") && (mesh.base_vertex != 0 || corners.start != 0) {
                    let key = (mesh.bind_key, mesh.first_index, mesh.base_vertex, corners.start, corners.end);
                    self.wire_indices.entry(key).or_insert_with(|| {
                        let idx = build_seq_wire_indices(corners.end - corners.start, mesh.base_vertex + corners.start);
                        let count = idx.len() as u32;
                        let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                            label: Some("wireframe mesh seq indices"),
                            contents: bytemuck::cast_slice(&idx),
                            usage: wgpu::BufferUsages::INDEX,
                        });
                        (buf, count)
                    });
                } else {
                    max_seq_corners = max_seq_corners.max(corners.end - corners.start);
                }
            };
            for r in static_ranges.iter().filter(|r| matches!(r.0, Pass::Opaque | Pass::Cutout)) {
                ensure_mesh_wire(r.1 .0, r.4);
            }
            for r in opaque_runs.iter().chain(cutout_runs.iter()).chain(water_runs.iter()) {
                let lod = scene_lod(r.0, &raw[r.1 as usize..r.2 as usize]);
                ensure_mesh_wire(r.0 .0, lod);
            }
            for r in &blend_runs {
                if raw[r.1 as usize].extra[3] == DECAL_TEX_MODE {
                    continue;
                }
                let lod = scene_lod(r.0, &raw[r.1 as usize..r.2 as usize]);
                ensure_mesh_wire(r.0 .0, lod);
            }
            for c in self.terrain_chunks.values().chain(self.terrain_lod_chunks.values()) {
                max_seq_corners = max_seq_corners.max(c.count);
            }
            for c in self.terrain_water_chunks.values().chain(self.terrain_lod_water.values()) {
                max_seq_corners = max_seq_corners.max(c.count);
            }
            let max_tris_bytes = device.limits().max_buffer_size / (6 * 4);
            let clamped_corners = max_seq_corners.min((max_tris_bytes.min(u32::MAX as u64 / 6) as u32) * 3);
            let need_grow = self.wire_seq.as_ref().is_none_or(|(_, cap)| *cap < clamped_corners);
            if clamped_corners >= 3 && need_grow {
                let idx = build_seq_wire_indices(clamped_corners, 0);
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("wireframe seq indices"),
                    contents: bytemuck::cast_slice(&idx),
                    usage: wgpu::BufferUsages::INDEX,
                });
                self.wire_seq = Some((buf, clamped_corners));
            }
        } else if !self.wire_indices.is_empty() || self.wire_seq.is_some() {
            self.wire_indices.clear();
            self.wire_seq = None;
        }

        // The largest see-through layers, by instance.
        #[cfg(not(target_arch = "wasm32"))]
        let mut soft_layers: Vec<u32> = Vec::new();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((layout, _)) = self.pipelines[sample_slot(samples)].as_ref().and_then(|p| p.soft.as_ref()).filter(|_| !probe_active && !frame.wireframe) {
            let view_proj = Mat4::from_cols_array_2d(&globals.view_proj);
            let eye = Vec3::from_slice(&globals.cam_pos[..3]);
            let mut large: Vec<(f32, u32)> = blend_runs
                .iter()
                .filter(|r| r.1 >= glass_end && !self.relief_textures.contains(&r.0 .1))
                .flat_map(|r| r.1..r.2)
                .filter_map(|i| {
                    let part = &raw[i as usize];
                    if part.extra[3] == DECAL_TEX_MODE || plain_neon(part) || glossy(part) || !ordinary_kinds(std::slice::from_ref(part)) {
                        return None;
                    }
                    let rows = [part.r0, part.r1, part.r2];
                    let axis = |k: usize| Vec3::from_array(rows.map(|row| row[k])) * (part.size[k] * 0.5);
                    let at = Vec3::from_array(rows.map(|row| row[3])) - eye;
                    let share = crate::soft_layers::reach(view_proj, at, [axis(0), axis(1), axis(2)]);
                    (share >= crate::soft_layers::LARGE).then_some((share, i))
                })
                .collect();
            large.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            large.truncate(crate::soft_layers::MOST);
            soft_layers = large.into_iter().map(|(_, i)| i).collect();
            soft_layers.sort_unstable();
            let picture = self.target.as_ref()?.size;
            if !soft_layers.is_empty() && !self.soft_tiles.as_ref().is_some_and(|tiles| tiles.fits(picture, soft_layers.len())) {
                self.soft_tiles = Some(crate::soft_layers::Tiles::new(device, queue, layout, picture, soft_layers.len().next_multiple_of(4)));
            }
        }
        let mut wet = self.target.as_mut()?.wet.take();
        let mut wet_ready = false;
        if let Some(owner) = frame.reflection_camera.filter(|_| globals.reflection[2] > 0.0 && !self.tight) {
            if let Some(d) = vf::planar::wet::plane(self.last_cam_pos, &static_ranges, &self.st.raw, list) {
                let view = wet.get_or_insert_with(Default::default);
                wet_ready = view.prepare(self, rs, raw, list, owner, globals, d);
                if wet_ready { globals.wet_view = [d, roblox_editor_core::mech::RAIN_SEAM, 0.0, 0.0]; }
            }
        } else {
            wet = None;
        }
        self.target.as_mut()?.wet = wet;
        queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));
        let target = self.target.as_ref()?;
        let normal_viewport = self.pipelines[sample_slot(samples)].as_ref()?;
        let viewport = if probe_active {
            self.probe_pipelines[sample_slot(samples)]
                .as_ref()
                .unwrap_or(normal_viewport)
        } else {
            normal_viewport
        };
        // (the probe's faces draw with the probe_samples set: below)
        let probe_viewport = self.pipelines[sample_slot(self.face_samples(samples))].as_ref();
        let cloud_slot = sample_slot(samples);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("viewport"),
        });
        crate::gpu_timing::begin(device, queue, &mut encoder);
        // The light grid's new voxels (written off this thread), before
        // anything samples the grid.
        for up in self.view_light.grid_uploads.drain(..) {
            up.encode(queue, &mut encoder, self.view_light.lightgrid_view.texture(), self.view_light.localgrid_view.texture());
        }
        // Skinned parts' vertices for this frame, before anything draws them.
        self.skin.encode(device, queue, &mut encoder);
        crate::gpu_timing::mark(&mut encoder, "gpu: skinning");
        match frame.clouds.as_ref().filter(|_| frame.sky) {
            Some(look) => {
                let (globals_layout, globals_bg) = match &self.view_light.sky_globals {
                    Some((layout, bg)) => (layout, bg),
                    None => (&self.globals_layout, &self.globals_bg),
                };
                let asked = &mut self.clouds_asked;
                let clouds = self.clouds[cloud_slot].get_or_insert_with(|| {
                    let mut page = self.page_clouds.take().map(|p| *p).unwrap_or_default();
                    if samples == 1 {
                        if let Some(pipes) = page.single_sample.take() {
                            return crate::clouds::CloudsGpu::from_pipelines(device, queue, pipes, page);
                        }
                    }
                    let src = shader_source(self.reduced, self.tight, self.caps.storage_buffers(), full_mat_params(&self.caps));
                    let made = crate::with_shader_stack(|| crate::ahead::make(|| {
                        let pipes = crate::clouds::CloudPipelines::new(device, globals_layout, &src, SCENE_FORMAT, samples);
                        crate::clouds::CloudsGpu::from_pipelines(device, queue, pipes, page)
                    }));
                    *asked = crate::ahead::asked();
                    made
                });
                // (they keep their picture for later ones: not before all of it can be drawn)
                if asked.ready() {
                    *asked = Default::default();
                    clouds.encode(device, queue, &mut encoder, globals_bg, look, -frame.globals.sun_dir[1], target.size);
                } else {
                    crate::ahead::leave_out();
                    clouds.idle();
                }
            }
            None => {
                if let Some(c) = self.clouds[cloud_slot].as_mut() {
                    c.idle();
                }
            }
        }
        crate::gpu_timing::mark(&mut encoder, "gpu: clouds");
        if frame.shadows && self.sun.clear_atlas_if_needed(&mut encoder) && self.reduced {
            // (the light faces share that atlas)
            self.lshadow.forget();
        }
        let r_scope = roblox_editor_core::bench::scope("r_sun_encode");
        let mut sun_casters = self.sun_casters;
        for (ci, cascade) in frame.sun_cascades.iter().enumerate() {
            if !sun_due[ci] {
                continue;
            }
            // Casters: static opaque cells that can reach the cascade's box
            // (trimmed like the view), plus this frame's moving opaque parts.
            let sp = frustum(cascade.caster_view_proj_rel());
            let c_origin = cascade.centre;
            // This frame's moving casters that can reach the cascade's box
            // and cover enough of its texels, whether the view drew them or not. Each
            // box holds only part of the view, cascade 0 the nearest studs
            // (in a crowded scene twice as many shadow draws as view draws).
            // Cutout instances follow the opaque ones in instance_buf, the
            // shadow-only ones the water.
            let r_min = cascade_reach.get(ci).map_or(0.0, |c| c.2);
            let moving = |list: &[((usize, usize), InstanceRaw, f32)], base: u32, cutout: bool| {
                let mut ranges: Vec<((usize, usize), u32, u32)> = Vec::new();
                for (i, (key, raw, rad)) in list.iter().enumerate().filter(|(_, e)| may_cast(&e.1)) {
                    let (centre, rad) = raw_sphere(raw, *rad);
                    if rad < r_min || !sphere_visible_rel(&sp, c_origin, centre, rad)
                        || !mesh_visible(&sp, c_origin, &self.meshes, key.0, raw) {
                        continue;
                    }
                    let at = base + i as u32;
                    match ranges.last_mut() {
                        Some(l) if same_shadow_mesh(l.0, *key, cutout) && l.2 == at => l.2 = at + 1,
                        _ => ranges.push((*key, at, at + 1)),
                    }
                }
                ranges
            };
            let mut moving_ranges = moving(&dyn_opaque, 0, false);
            moving_ranges.extend(moving(&shadow_opaque, shadow_only_base, false));
            let mut moving_cutout_ranges = moving(&dyn_cutout, dyn_opaque.len() as u32, true);
            moving_cutout_ranges.extend(moving(&shadow_cutout, shadow_only_base + shadow_opaque.len() as u32, true));
            let moving_casters = moving_ranges
                .iter()
                .chain(&moving_cutout_ranges)
                .chain(&blend_cast_runs)
                .chain(&blend_cast_cutout_runs)
                .map(|r| (r.2 - r.1) as usize)
                .sum::<usize>();
            stats.shadow_casters += moving_casters;
            let max_shadow = self.shadow_tex.width().min(self.caps.limits.max_texture_dimension_2d.max(1));
            let side = self.sun.tile_side(cascade.tile).min(max_shadow);
            // Small casters are trimmed by their distance from the camera. For
            // reusable maps, snap the trim origin to the cascade's own snap
            // step with a conservative cell-diagonal bias so small camera
            // orbits (like third-person yaw) keep the static caster list
            // invariant and hit `SunCache` without dropping any caster that
            // unsnapped `cam` would have drawn.
            let (trim_from, trim_bias) = if ci > 0 || cascade.has_margin() {
                if ci > 0 && roblox_editor_core::roblox_editor_settings::performance_value("detail") == "low" {
                    (cascade.centre, 0.0f32)
                } else {
                    let step = (2.0 / roblox_editor_core::mech::SUN_CASCADE_SNAP * cascade.radius).max(1.0);
                    let snapped = (cam / step).round() * step;
                    (snapped, step * 0.866_025_4)
                }
            } else {
                (cam, 0.0f32)
            };
            let cache_key = if self.sun_cache.enabled_for(ci) {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                // Instance and mesh edits invalidate the cascades that their
                // caster spheres reach. An unrelated vertex upload is free.
                let global = scene_gen.wrapping_sub(self.caster_flushes);
                (global, side, lod_k.to_bits(), trim_bias.to_bits()).hash(&mut h);
                trim_from.to_array().map(f32::to_bits).hash(&mut h);
                cascade.view_proj().to_cols_array().map(f32::to_bits).hash(&mut h);
                cascade.caster_view_proj().to_cols_array().map(f32::to_bits).hash(&mut h);
                cascade.centre.to_array().map(f32::to_bits).hash(&mut h);
                Some(h.finish())
            } else {
                None
            };
            // A guarded projection survives a camera step. Save the new tile
            // right away so the next step doesn't draw its statics a second time.
            let cache_key = cache_key.filter(|&key| ci > 0 || cascade.has_margin() || self.sun_cache.near_rests(key));
            let cached_entry = cache_key.and_then(|k| self.sun_cache.lookup(ci, side, k));
            let mut shadow_ranges: Vec<((usize, usize), u32, u32)> = Vec::new();
            let mut shadow_cutout_ranges: Vec<((usize, usize), u32, u32)> = Vec::new();
            if cached_entry.is_none() {
                scratch.sun_cell_vis.clear();
                scratch.sun_cell_vis.reserve(self.st.cells.list.len());
                for cell in &self.st.cells.list {
                    scratch.sun_cell_vis.push(
                        cell.bounds.is_some_and(|(lo, hi)| box_visible_rel(&sp, c_origin, lo, hi)),
                    );
                }
                for b in self.st.batches.iter().filter(|b| b.pass == Pass::Opaque || b.pass == Pass::Cutout) {
                    if !scratch.sun_cell_vis.get(b.cell as usize).copied().unwrap_or(true)
                        || !box_visible_rel(&sp, c_origin, b.lo, b.hi)
                    {
                        continue;
                    }
                    let dist = (box_distance(trim_from, b.lo, b.hi) - trim_bias).max(0.0);
                    let r_min = lod_k * dist * roblox_editor_core::mech::SHADOW_LOD_SCALE;
                    let radii = &self.st.radii[b.start as usize..(b.start + b.count) as usize];
                    let n = radii.partition_point(|r| *r >= r_min) as u32;
                    let mut slots = b.start..b.start + n;
                    // Sun depth is clamped. Only the four sides can
                    // exclude an entire mesh from this tile.
                    let casts = |&i: &u32| {
                        let raw = &self.st.raw[i as usize];
                        may_cast(raw) && mesh_visible(&sp[..4], c_origin, &self.meshes, b.key.0, raw)
                    };
                    let Some(first) = slots.find(casts) else { continue };
                    let end = slots.rfind(casts).unwrap_or(first) + 1;
                    let cutout = b.pass == Pass::Cutout;
                    let dst = if cutout { &mut shadow_cutout_ranges } else { &mut shadow_ranges };
                    match dst.last_mut() {
                        Some(last) if last.2 == first && same_shadow_mesh(last.0, b.key, cutout) => last.2 = end,
                        _ => dst.push((b.key, first, end)),
                    }
                }
                let still = shadow_ranges.iter().chain(&shadow_cutout_ranges).map(|r| (r.2 - r.1) as usize).sum::<usize>();
                sun_casters[ci][0] = still;
            }
            sun_casters[ci][1] = moving_casters;
            let depth_pass = |encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, label: &str, clear: bool| {
                let mut pass = encoder
                    .begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some(label),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view,
                            depth_ops: Some(wgpu::Operations {
                                load: if clear { wgpu::LoadOp::Clear(1.0) } else { wgpu::LoadOp::Load },
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    })
                    .forget_lifetime();
                pass.set_viewport(0.0, 0.0, side as f32, side as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, side, side);
                pass
            };
            // (the mesh bound in the current pass: `cast_bound.set(MAX)` at
            // each pass and after the terrain binds its own vertices)
            let cast_bound: Bound = std::cell::Cell::new(UNBOUND);
            let cast = |pass: &mut wgpu::RenderPass, key: (usize, usize), range: std::ops::Range<u32>| {
                if let Some(mesh) = self.meshes.get(key.0) {
                    roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, 1, (mesh.count / 3) as u64 * (range.end - range.start) as u64);
                    draw_top::add(1 + ci as u8, key.0, (mesh.count / 3) as u64, (range.end - range.start) as u64);
                    mesh.draw_bound(pass, range, &cast_bound);
                }
            };
            let terrain = |pass: &mut wgpu::RenderPass, solid: bool| {
                // Grass blades are sub-texel noise in far cascades 2 & 3.
                if !solid && (!grass_shadows || ci > 1 || self.terrain_grass.is_empty()) {
                    return;
                }
                if solid && self.terrain_chunks.is_empty() && self.terrain_lod_chunks.is_empty() {
                    return;
                }
                pass.set_pipeline(if solid && diagnostic_back { &self.terrain_shadow_back } else { &self.terrain_shadow });
                let chunks: Box<dyn Iterator<Item = &TerrainChunk>> = if solid {
                    Box::new(self.terrain_chunks.values().chain(self.terrain_lod_chunks.values()))
                } else {
                    Box::new(self.terrain_grass.values())
                };
                for c in chunks {
                    if !box_visible_rel(&sp, c_origin, c.lo, c.hi) {
                        continue;
                    }
                    if c.grass_ranges.is_empty() {
                        roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, 1, (c.count / 3) as u64);
                        draw_top::add(1 + ci as u8, usize::MAX, (c.count / 3) as u64, 1);
                        pass.set_vertex_buffer(0, c.vbuf.slice(..));
                        pass.draw(0..c.count, 0..1);
                    } else {
                        let mut bound = false;
                        for range in &c.grass_ranges {
                            if !box_visible_rel(&sp, c_origin, range.lo, range.hi) {
                                continue;
                            }
                            let count = range.count_scaled(cascade.centre, grass_radius_scale);
                            if count == 0 {
                                continue;
                            }
                            if !bound {
                                pass.set_vertex_buffer(0, c.vbuf.slice(..));
                                bound = true;
                            }
                            roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, 1, (count / 3) as u64);
                            draw_top::add(1 + ci as u8, usize::MAX, (count / 3) as u64, 1);
                            pass.draw(range.start..range.start + count, 0..1);
                        }
                    }
                }
            };
            if let Some(dir) = std::env::var_os("ROBLOX_EDITOR_CULL_EXPORT") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                let vp = cascade.view_proj();
                let mut clip = Vec::<[f32;4]>::new();
                let mut chunks = Vec::new();
                for (key,c) in &self.terrain_chunks {
                    if box_visible_rel(&sp, c_origin, c.lo, c.hi) {
                        chunks.push((*key,c.count));
                        clip.extend(c.diagnostic_positions.iter().map(|p| (vp * Vec3::from(*p).extend(1.0)).to_array()));
                    }
                }
                std::fs::write(dir.join(format!("cascade{ci}-clip.bin")),bytemuck::cast_slice(&clip)).unwrap();
                std::fs::write(dir.join(format!("cascade{ci}.json")),serde_json::to_vec_pretty(&serde_json::json!({"vp":vp.to_cols_array(),"tile":cascade.tile,"chunks":chunks,"vertices":clip.len()})).unwrap()).unwrap();
            }
            // The static casters: cells and solid terrain.
            // (skinned meshes are rewritten by the compute pass in place:
            // they cast with the moving parts)
            let skinned = |key: (usize, usize)| self.meshes.get(key.0).is_some_and(|m| m.storage);
            let cast_cutout_list = |pass: &mut wgpu::RenderPass, ranges: &[((usize, usize), u32, u32)], want_skinned: Option<bool>| {
                let mut bound_t = usize::MAX;
                let mut started = false;
                for r in ranges {
                    if let Some(w) = want_skinned {
                        if skinned(r.0) != w {
                            continue;
                        }
                    }
                    if !started {
                        cast_bound.set(UNBOUND);
                        pass.set_pipeline(&self.shadow_cutout);
                        pass.set_bind_group(0, &self.shadow_globals_bg, &[]);
                        self.sun.bind(pass, ci);
                        started = true;
                    }
                    if bound_t != r.0.1 {
                        if let Some(bg) = self.textures.get(r.0.1) {
                            pass.set_bind_group(2, bg, &[]);
                            bound_t = r.0.1;
                        } else {
                            continue;
                        }
                    }
                    cast(pass, r.0, r.1..r.2);
                }
            };
            let (sun_buffer, sun_solid, sun_cutout) = scratch.sun_batches
                .cascade(device, &self.st.raw, &shadow_ranges, &shadow_cutout_ranges)
                .unwrap_or((&self.static_buf, &shadow_ranges, &shadow_cutout_ranges));
            let draw_static = |pass: &mut wgpu::RenderPass, all: bool| {
                cast_bound.set(UNBOUND);
                pass.set_pipeline(&self.shadow);
                pass.set_bind_group(0, &self.shadow_globals_bg, &[]);
                self.sun.bind(pass, ci);
                pass.set_vertex_buffer(1, sun_buffer.slice(..));
                for r in sun_solid.iter().filter(|r| all || !skinned(r.0)) {
                    cast(pass, r.0, r.1..r.2);
                }
                if !sun_cutout.is_empty() {
                    cast_cutout_list(pass, sun_cutout, if all { None } else { Some(false) });
                }
                terrain(pass, true);
            };
            // This frame's moving parts and the grass (its blades depend on
            // the camera's distance).
            let draw_moving = |pass: &mut wgpu::RenderPass, skinned_static: Option<(&[((usize, usize), u32, u32)], &[((usize, usize), u32, u32)])>| {
                cast_bound.set(UNBOUND);
                pass.set_pipeline(&self.shadow);
                pass.set_bind_group(0, &self.shadow_globals_bg, &[]);
                self.sun.bind(pass, ci);
                if let Some((sk_opaque, _)) = skinned_static {
                    if !sk_opaque.is_empty() {
                        pass.set_vertex_buffer(1, self.static_buf.slice(..));
                        for r in sk_opaque {
                            cast(pass, r.0, r.1..r.2);
                        }
                    }
                }
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                for r in moving_ranges.iter().chain(&blend_cast_runs) {
                    cast(pass, r.0, r.1..r.2);
                }
                if let Some((_, sk_cutout)) = skinned_static {
                    if !sk_cutout.is_empty() {
                        pass.set_vertex_buffer(1, self.static_buf.slice(..));
                        cast_cutout_list(pass, sk_cutout, Some(true));
                    }
                }
                if !moving_cutout_ranges.is_empty() || !blend_cast_cutout_runs.is_empty() {
                    pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                    cast_cutout_list(pass, &moving_cutout_ranges, None);
                    cast_cutout_list(pass, &blend_cast_cutout_runs, None);
                }
                terrain(pass, false);
            };
            // The near projection stays fixed within its margin. Cascades
            // 1..3 snap to a grid, and an LRU ring can reuse an earlier view.
            let mut used_cache_entry: Option<usize> = None;
            let mut combine_moving = false;
            if let Some(key) = cache_key {
                let entry_idx = match cached_entry {
                    Some(idx) => Some(idx),
                    None => {
                        if let Some(idx) = self.sun_cache.acquire(device, &self.sun, ci, side) {
                            self.sun_cache.drawings += 1;
                            let drawing = self.sun_cache.drawings;
                            let sk_opaque: Vec<_> = shadow_ranges.iter().copied().filter(|r| skinned(r.0)).collect();
                            let sk_cutout: Vec<_> = shadow_cutout_ranges.iter().copied().filter(|r| skinned(r.0)).collect();
                            if let Some(entry) = self.sun_cache.entry_mut(ci, idx) {
                                entry.key = Some(key);
                                entry.drawing = drawing;
                                entry.still_casters = sun_casters[ci][0];
                                entry.centre = c_origin;
                                entry.planes = [sp[0], sp[1], sp[2], sp[3]];
                                entry.skinned_ranges = sk_opaque;
                                entry.skinned_cutout_ranges = sk_cutout;
                                roblox_editor_core::bench::add("sun_cache_redraw", 0.0, 1);
                                let mut pass = depth_pass(&mut encoder, &entry.view, "sun cascade static casters", true);
                                draw_static(&mut pass, false);
                                drop(pass);
                                crate::gpu_timing::mark(&mut encoder, "gpu: sun cache redraw");
                            }
                            Some(idx)
                        } else {
                            None
                        }
                    }
                };
                if let (Some(idx), Some(slot)) = (entry_idx, self.sun_cache.slots[ci].as_ref()) {
                    let entry = &slot.entries[idx];
                    sun_casters[ci][0] = entry.still_casters;
                    let has_moving_work = !moving_ranges.is_empty()
                        || !moving_cutout_ranges.is_empty()
                        || !entry.skinned_ranges.is_empty()
                        || !entry.skinned_cutout_ranges.is_empty()
                        || !blend_cast_runs.is_empty()
                        || !blend_cast_cutout_runs.is_empty()
                        || (grass_shadows && ci <= 1 && !self.terrain_grass.is_empty());
                    if has_moving_work {
                        // The shared map is reused across cascades. Combine it
                        // with the cached map while reading depths for the blur.
                        let mut pass = depth_pass(&mut encoder, &self.shadow_view, "sun moving casters", true);
                        draw_moving(&mut pass, Some((&entry.skinned_ranges, &entry.skinned_cutout_ranges)));
                        combine_moving = true;
                    }
                    used_cache_entry = Some(idx);
                }
            }
            if used_cache_entry.is_none() {
                let mut pass = depth_pass(&mut encoder, &self.shadow_view, "sun shadow cascade", true);
                draw_static(&mut pass, true);
                draw_moving(&mut pass, None);
            }
            crate::gpu_timing::mark(&mut encoder, if ci == 0 { "gpu: sun cascade 0 draw" } else { "gpu: sun cascade 1-3 draw" });
            // What the blur can keep of this cascade's last one: the texels
            // that no moving caster covers, over the same still casters.
            let still = used_cache_entry.and_then(|idx| {
                let entry = &self.sun_cache.slots[ci].as_ref()?.entries[idx];
                if grass_shadows && ci <= 1 && !self.terrain_grass.is_empty() {
                    return None;
                }
                let dynamic = moving_ranges
                    .iter()
                    .chain(&moving_cutout_ranges)
                    .chain(&blend_cast_runs)
                    .chain(&blend_cast_cutout_runs)
                    .map(|r| (raw.as_slice(), r));
                let skinned = entry
                    .skinned_ranges
                    .iter()
                    .chain(&entry.skinned_cutout_ranges)
                    .map(|r| (self.st.raw.as_slice(), r));
                let mut spheres = Vec::new();
                for (instances, (key, from, to)) in dynamic.chain(skinned) {
                    let corners = corners_box(&self.meshes, &self.skin, key.0)?;
                    for i in instances.get(*from as usize..*to as usize)? {
                        spheres.push(corner_sphere(i, corners));
                    }
                }
                Some((entry.drawing, crate::sun_shadow::covered(cascade, side, spheres.into_iter())))
            });
            use crate::sun_shadow::SunDepth;
            let depth = match used_cache_entry.and_then(|idx| self.sun_cache.slots[ci].as_ref()?.entries.get(idx)) {
                Some(entry) if combine_moving => SunDepth::Combined(&entry.static_h_bg),
                Some(entry) => SunDepth::Cached(&entry.static_h_bg),
                None => SunDepth::Shared,
            };
            self.sun.blur_from(&mut encoder, cascade, ci, depth, still);
            crate::gpu_timing::mark(&mut encoder, "gpu: sun blur");
        }
        scratch.sun_batches.upload(queue);
        self.sun_casters = sun_casters;
        self.sun_shadowed = frame.shadows;
        crate::gpu_timing::mark(&mut encoder, "gpu: sun shadows");
        drop(r_scope);
        let r_scope = roblox_editor_core::bench::scope("r_scene_encode");
        // Local light shadow maps (Studio's Future path): the lights the
        // light list gave a slot (LightRaw.extra.w), each face storing EVSM
        // moments. lshadow.rs picks the faces to bring up to date this
        // frame: a face's static casters live in `statics`, redrawn when the
        // light or the static scene it sees changes; its moving casters are
        // drawn over a copy of that when they change; at most a budget of
        // lights a frame, the nearest and longest waiting first.
        // (tight bindings and the mobile memory budget have no light shadow atlas)
        if !frame.wireframe && !self.lshadow.disabled
            && self.lshadow.for_view(&self.view_light.owner, preserve_shadow_cache && lit_reach.is_empty())
        {
            let _ls = roblox_editor_core::bench::scope("r_lshadow");
            let unit = self.lshadow.unit;
            struct Lit<'a> {
                slot: usize,
                light: &'a LightRaw,
                faces: [(Mat4, Vec3); 6],
                planes: [[glam::Vec4; 5]; 6],
                origin: Vec3,
                inv: f32,
                count: usize,
                pos: Vec3,
                /// Its range around the whole emitting rectangle.
                reach: f32,
            }
            let lits: Vec<Lit> = frame.lights[..n_lights]
                .iter()
                .filter(|l| l.extra[3] >= 0.0 && (l.extra[3] as usize) < roblox_editor_core::mech::LSHADOW_MAX_LIGHTS)
                .map(|light| {
                    let pos = Vec3::from_slice(&light.pos_range[..3]);
                    let range = light.pos_range[3];
                    let (faces, origin, inv, count) = match LightShadows::surface_face(light, pos, range) {
                        Some((vp, axis, origin, inv)) => ([(vp, axis); 6], origin, inv, 1),
                        None => (LightShadows::faces(pos, range), pos, range.max(1e-3).recip(), 6),
                    };
                    let reach = range + light.extra[0].hypot(light.extra[1]);
                    Lit { slot: light.extra[3] as usize, light, planes: faces.map(|f| frustum(f.0)), faces, origin, inv, count, pos, reach }
                })
                .collect();
            // Each light's face size (Studio's chart for its size on screen,
            // halved; big faces while the atlas has room) and its place in
            // the atlas: a new place is reserved now and taken when the
            // light is redrawn there.
            if self.lshadow.sizes.len() < roblox_editor_core::mech::LSHADOW_MAX_LIGHTS {
                self.lshadow.sizes.resize(roblox_editor_core::mech::LSHADOW_MAX_LIGHTS, Default::default());
            }
            let wants: Vec<(f32, f32)> = lits
                .iter()
                .map(|l| {
                    let depth = (vp_rel * (l.pos - cam).extend(1.0)).w;
                    let proj = if depth > 0.0 { l.reach / (depth * tan_half_fov.max(1e-3)) } else { 1.0 };
                    (self.lshadow.sizes[l.slot].update(proj), (l.pos - cam).length())
                })
                .collect();
            let big = crate::lshadow::big_faces(&wants, self.lshadow.atlas.blocks());
            let present: std::collections::HashSet<usize> = lits.iter().map(|l| l.slot).collect();
            for slot in self.lshadow.atlas.retain(|s| present.contains(&s)) {
                self.lshadow.planner.forget(slot);
            }
            let mut borrowed = false;
            let places: Vec<Option<crate::lshadow::Place>> = lits
                .iter()
                .zip(&big)
                .map(|(l, &big)| {
                    let shadows = &mut self.lshadow;
                    let now = shadows.atlas.place(l.slot);
                    if now.is_some_and(|p| p.big == big) {
                        return now;
                    }
                    let place = shadows.reserve(l.slot, big, &mut borrowed).or(now);
                    if place.is_none() && big { shadows.reserve(l.slot, false, &mut borrowed) } else { place }
                })
                .collect();
            // This frame's moving casters (drawn or shadow-only) a shadowed
            // light reaches: (instance, key, cutout, sphere centre, radius,
            // poses held). Studio culls a light's casters by the light's own
            // frustums [verified: ShadowFrustumDispatchView::cullJob].
            let lists: [(&[((usize, usize), InstanceRaw, f32)], u32, bool); 4] = [
                (&dyn_opaque, 0, false),
                (&dyn_cutout, dyn_opaque.len() as u32, true),
                (&shadow_opaque, shadow_only_base, false),
                (&shadow_cutout, shadow_only_base + shadow_opaque.len() as u32, true),
            ];
            let mut movers: Vec<(u32, (usize, usize), bool, Vec3, f32, u64)> = Vec::new();
            if !lits.is_empty() {
                for (list, base, cutout) in lists {
                    for (i, (key, raw, rad)) in list.iter().enumerate() {
                        let (c, r) = raw_sphere(raw, *rad);
                        if may_cast(raw) && lits.iter().any(|l| (c - l.pos).length() <= l.reach + r) {
                            let pose = self.meshes.get(key.0).map_or(0, |m| m.pose);
                            movers.push((base + i as u32, *key, cutout, c, r, pose));
                        }
                    }
                }
            }
            // Per light and face: the movers drawn into it (not those
            // covering under the pixel cut in that face) and their hash.
            // A mesh's pose isn't in its transform: the number of the pose
            // stands for it.
            let mut face_movers: Vec<[Vec<u32>; 6]> = Vec::with_capacity(lits.len());
            let mut inputs: Vec<crate::lshadow::LightIn> = Vec::with_capacity(lits.len());
            for (i, l) in lits.iter().enumerate() {
                use std::hash::{Hash, Hasher};
                let mut fm: [Vec<u32>; 6] = Default::default();
                // (the atlas is full: no shadow for it)
                let Some(place) = places[i] else {
                    face_movers.push(fm);
                    continue;
                };
                let face_px = place.face_px(unit) as f32;
                for (mi, m) in movers.iter().enumerate() {
                    let d = (m.3 - l.pos).length();
                    if d > l.reach + m.4 || crate::lshadow::too_small(m.4, d, face_px, shadow_cull) {
                        continue;
                    }
                    for (f, list) in fm.iter_mut().enumerate().take(l.count) {
                        if sphere_visible(&l.planes[f], m.3, m.4)
                            && mesh_visible(&l.planes[f], Vec3::ZERO, &self.meshes, m.1 .0, &raw[m.0 as usize]) {
                            list.push(mi as u32);
                        }
                    }
                }
                let mut hashes = [0u64; 6];
                for (f, list) in fm.iter().enumerate() {
                    if list.is_empty() {
                        continue;
                    }
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    for &mi in list {
                        let m = &movers[mi as usize];
                        let r = &raw[m.0 as usize];
                        m.1.hash(&mut h);
                        [r.r0, r.r1, r.r2, r.size].map(|a| a.map(f32::to_bits)).hash(&mut h);
                        m.5.hash(&mut h);
                    }
                    hashes[f] = h.finish() | 1;
                }
                let mut h = std::collections::hash_map::DefaultHasher::new();
                let lr = l.light;
                // A spot turning in place samples different parts of the
                // same world-aligned cube. Only projected faces turn with it.
                lr.pos_range.map(f32::to_bits).hash(&mut h);
                l.count.hash(&mut h);
                if l.count == 1 {
                    l.faces[0].0.to_cols_array().map(f32::to_bits).hash(&mut h);
                    l.origin.to_array().map(f32::to_bits).hash(&mut h);
                    l.inv.to_bits().hash(&mut h);
                }
                inputs.push(crate::lshadow::LightIn {
                    slot: l.slot,
                    params: h.finish(),
                    pos: l.pos,
                    range: lr.pos_range[3],
                    kind: lr.color[3],
                    dist: (l.pos - cam).length(),
                    faces: l.count,
                    movers: hashes,
                    place,
                });
                face_movers.push(fm);
                // Static casters written in place in a face (their old and
                // new spheres) redraw that face's static cache.
                let mut mask = 0u8;
                for f in 0..l.count {
                    if dirty.iter().any(|&(c, r)| (c - l.pos).length() <= l.reach + r && sphere_visible(&l.planes[f], c, r)) {
                        mask |= 1 << f;
                    }
                }
                if mask != 0 {
                    self.lshadow.planner.mark_static_dirty(l.slot, mask);
                }
            }
            let statics_gen = self.caster_gen.wrapping_sub(self.caster_flushes);
            let budget = if frame.immediate_shadows {
                inputs.len() * crate::lshadow::FACES
            } else {
                crate::lshadow::updates_per_frame(frame.quality.map_or(21, |p| p.level()))
            };
            let now = lshadow_clock();
            let updates = self.lshadow.planner.plan(&inputs, statics_gen, budget, now);
            // The lights redrawn in a new place take it; the others give
            // back the place reserved for them.
            for (l, place) in lits.iter().zip(&places) {
                let Some(place) = *place else { continue };
                if self.lshadow.atlas.place(l.slot) == Some(place) {
                    continue;
                }
                if updates.iter().any(|u| u.slot == l.slot) {
                    self.lshadow.atlas.commit(l.slot, place);
                } else {
                    self.lshadow.atlas.release(place);
                }
            }
            if borrowed { self.lshadow.reclaim_parked(); }
            let place_of: HashMap<usize, crate::lshadow::Place> =
                updates.iter().filter_map(|u| self.lshadow.atlas.place(u.slot).map(|p| (u.slot, p))).collect();
            roblox_editor_core::bench::add("count: lshadow lights", lits.len() as f64, 1);
            roblox_editor_core::bench::add("count: lshadow lit movers", movers.len() as f64, 1);
            roblox_editor_core::bench::add("count: lshadow lights updated", updates.len() as f64, 1);
            roblox_editor_core::bench::add("count: lshadow lights waiting", self.lshadow.planner.waiting as f64, 1);
            roblox_editor_core::bench::add("count: lshadow static faces", updates.iter().map(|u| u.statics.count_ones()).sum::<u32>() as f64, 1);
            roblox_editor_core::bench::add("count: lshadow live faces", updates.iter().map(|u| u.live.count_ones()).sum::<u32>() as f64, 1);
            let by_slot: HashMap<usize, usize> = lits.iter().enumerate().map(|(i, l)| (l.slot, i)).collect();
            // The updated lights' face projections, then every light's fade.
            let mut slots_changed = std::mem::take(&mut self.lshadow.slots_dirty);
            for u in &updates {
                let l = &lits[by_slot[&u.slot]];
                let o = l.slot * LSHADOW_SLOT_FLOATS;
                let mut face_data = vec![0u8; 6 * LSHADOW_FACE_STRIDE as usize];
                for (f, (vp, axis)) in l.faces[..l.count].iter().enumerate() {
                    let mut uf = [0f32; 24];
                    uf[..16].copy_from_slice(&vp.to_cols_array());
                    uf[16..20].copy_from_slice(&[l.origin.x, l.origin.y, l.origin.z, l.inv]);
                    uf[20..24].copy_from_slice(&[axis.x, axis.y, axis.z, 0.0]);
                    let fo = f * LSHADOW_FACE_STRIDE as usize;
                    face_data[fo..fo + 96].copy_from_slice(bytemuck::cast_slice(&uf));
                }
                let signed_inv = if l.count == 1 { -l.inv } else { l.inv };
                let projected = l.faces[0].0;
                for (at, row) in [(8, 0), (12, 1), (16, 3)] {
                    self.lshadow.slot_data[o + at..o + at + 4].copy_from_slice(&projected.row(row).to_array());
                }
                self.lshadow.slot_data[o..o + 4].copy_from_slice(&[l.origin.x, l.origin.y, l.origin.z, signed_inv]);
                // (fade, then the block's corner and a face's side in the atlas)
                let p = place_of[&l.slot];
                let (x0, y0) = p.face_origin(0, unit);
                self.lshadow.slot_data[o + 5..o + 8].copy_from_slice(&[x0 as f32, (self.lshadow.top + y0) as f32, p.face_px(unit) as f32]);
                queue.write_buffer(&self.lshadow.face_buf, l.slot as u64 * 6 * LSHADOW_FACE_STRIDE, &face_data);
                slots_changed = true;
            }
            for (l, place) in lits.iter().zip(&places) {
                let fade = if place.is_some() {
                    if frame.immediate_shadows {
                        if self.lshadow.planner.is_drawn(l.slot) { 1.0 } else { 0.0 }
                    } else {
                        self.lshadow.planner.fade(l.slot, now)
                    }
                } else {
                    0.0
                };
                let at = l.slot * LSHADOW_SLOT_FLOATS + 4;
                if self.lshadow.slot_data[at] != fade {
                    self.lshadow.slot_data[at] = fade;
                    slots_changed = true;
                }
            }
            if slots_changed {
                queue.write_buffer(&self.lshadow.slots_buf, 0, bytemuck::cast_slice(&self.lshadow.slot_data));
            }
            let face_rect = |slot: usize, f: usize| {
                let p = place_of[&slot];
                let (x, y) = p.face_origin(f, unit);
                (wgpu::Origin3d { x, y, z: 0 }, p.face_px(unit))
            };
            let copy = |encoder: &mut wgpu::CommandEncoder, src: &wgpu::Texture, from: wgpu::Origin3d, dst: &wgpu::Texture, to: wgpu::Origin3d, side: u32| {
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { texture: src, mip_level: 0, origin: from, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyTextureInfo { texture: dst, mip_level: 0, origin: to, aspect: wgpu::TextureAspect::All },
                    wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
                );
            };
            let shadow_globals_bg = &self.shadow_globals_bg;
            fn face_pass<'e>(
                encoder: &'e mut wgpu::CommandEncoder,
                view: &wgpu::TextureView,
                depth: &wgpu::TextureView,
                globals: &wgpu::BindGroup,
                clear_lin: bool,
                label: &str,
            ) -> wgpu::RenderPass<'e> {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if clear_lin { wgpu::LoadOp::Clear(wgpu::Color::WHITE) } else { wgpu::LoadOp::Load },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: depth,
                        depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, globals, &[]);
                pass
            }
            let max_face = unit * 2;
            let chunk_cap = (LSHADOW_BLUR_GRID * LSHADOW_BLUR_GRID) as usize;
            let mut incomplete: Vec<(usize, u8)> = Vec::new();
            if let Some(work) = self.lshadow.work.as_ref() {
                // 1. Static caster cache (`R16Float` linear depth): rasterize dirty
                // static faces into the compact 4×4 scratch grid, then copy into
                // `statics_tex` so no full-atlas depth buffer or Rgba16F copy is needed.
                let mut static_batches: Vec<(usize, Vec<&Batch>, Vec<&Batch>)> = Vec::new();
                let mut static_faces: Vec<(usize, usize, usize, wgpu::Origin3d, u32)> = Vec::new();
                for u in updates.iter().filter(|u| u.statics != 0) {
                    let li = by_slot[&u.slot];
                    let l = &lits[li];
                    let (pos, reach) = (l.pos, l.reach);
                    let face_px = place_of[&u.slot].face_px(unit);
                    let near = |pass_kind: Pass| -> Vec<&Batch> {
                        self.st
                            .batches
                            .iter()
                            .filter(|b| b.pass == pass_kind)
                            .filter(|b| (pos.clamp(b.lo, b.hi) - pos).length_squared() <= reach * reach)
                            .filter(|b| {
                                let c = (b.lo + b.hi) * 0.5;
                                !crate::lshadow::too_small((b.hi - b.lo).length() * 0.5, (c - pos).length(), face_px as f32, shadow_cull)
                            })
                            .filter(|b| self.st.raw[b.start as usize..(b.start + b.count) as usize].iter().any(may_cast))
                            .collect()
                    };
                    let bi = static_batches.len();
                    static_batches.push((li, near(Pass::Opaque), near(Pass::Cutout)));
                    for f in 0..l.count {
                        if u.statics & (1 << f) != 0 {
                            let (o, side) = face_rect(u.slot, f);
                            static_faces.push((bi, li, f, o, side));
                        }
                    }
                }
                let mut missing_by_bi = vec![0u8; static_batches.len()];
                for chunk in static_faces.chunks(chunk_cap) {
                    {
                        let mut pass = face_pass(&mut encoder, &work.lin_view, &work.depth_view, shadow_globals_bg, true, "light shadow statics");
                        let lbound: Bound = std::cell::Cell::new(UNBOUND);
                        pass.set_vertex_buffer(1, self.static_buf.slice(..));
                        for (j, &(bi, li, f, _, face_px)) in chunk.iter().enumerate() {
                            let l = &lits[li];
                            let (_, ref near_opaque, ref near_cutout) = static_batches[bi];
                            let face_planes = &l.planes[f];
                            let k = l.slot as u32 * 6 + f as u32;
                            let tx = (j as u32 % LSHADOW_BLUR_GRID) * max_face;
                            let ty = (j as u32 / LSHADOW_BLUR_GRID) * max_face;
                            pass.set_viewport(tx as f32, ty as f32, face_px as f32, face_px as f32, 0.0, 1.0);
                            pass.set_scissor_rect(tx, ty, face_px, face_px);
                            pass.set_pipeline(&self.lshadow_pipe);
                            pass.set_bind_group(1, &self.lshadow.face_bg, &[k * LSHADOW_FACE_STRIDE as u32]);
                            // Trim both ends without splitting an instanced draw.
                            let visible_range = |b: &Batch| {
                                if !box_visible(face_planes, b.lo, b.hi) {
                                    return None;
                                }
                                let mut slots = b.start..b.start + b.count;
                                let needed = |&i: &u32| {
                                    let raw = &self.st.raw[i as usize];
                                    may_cast(raw) && mesh_visible(face_planes, Vec3::ZERO, &self.meshes, b.key.0, raw)
                                };
                                let first = slots.find(needed)?;
                                let last = slots.rfind(needed).unwrap_or(first);
                                Some(first..last + 1)
                            };
                            let mut ranges = near_opaque.iter().filter_map(|b| {
                                visible_range(b).map(|range| (b.key.0, range))
                            }).peekable();
                            while let Some((slot, mut range)) = ranges.next() {
                                while let Some((_, next)) = ranges.next_if(|(mesh, next)| *mesh == slot && next.start == range.end) {
                                    range.end = next.end;
                                }
                                match self.meshes.get(slot) {
                                    Some(mesh) => {
                                        roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, 1, (mesh.count / 3) as u64 * range.len() as u64);
                                        mesh.draw_bound(&mut pass, range, &lbound);
                                    }
                                    None => missing_by_bi[bi] |= 1 << f,
                                }
                            }
                            if near_cutout.is_empty() {
                                continue;
                            }
                            pass.set_pipeline(&self.lshadow_cutout_pipe);
                            pass.set_bind_group(1, &self.lshadow.face_bg, &[k * LSHADOW_FACE_STRIDE as u32]);
                            let mut bound_t = usize::MAX;
                            for b in near_cutout {
                                let Some(range) = visible_range(b) else { continue };
                                if bound_t != b.key.1 {
                                    let Some(bg) = self.textures.get(b.key.1) else {
                                        missing_by_bi[bi] |= 1 << f;
                                        continue;
                                    };
                                    pass.set_bind_group(2, bg, &[]);
                                    bound_t = b.key.1;
                                }
                                match self.meshes.get(b.key.0) {
                                    Some(mesh) => {
                                        roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, 1, (mesh.count / 3) as u64 * range.len() as u64);
                                        mesh.draw_bound(&mut pass, range, &lbound);
                                    }
                                    None => missing_by_bi[bi] |= 1 << f,
                                }
                            }
                        }
                    }
                    for (j, &(_, _, _, to, side)) in chunk.iter().enumerate() {
                        let tx = (j as u32 % LSHADOW_BLUR_GRID) * max_face;
                        let ty = (j as u32 / LSHADOW_BLUR_GRID) * max_face;
                        copy(&mut encoder, &work.lin_tex, wgpu::Origin3d { x: tx, y: ty, z: 0 }, &self.lshadow.statics_tex, to, side);
                    }
                }
                for (bi, &missing) in missing_by_bi.iter().enumerate() {
                    if missing != 0 {
                        incomplete.push((lits[static_batches[bi].0].slot, missing));
                    }
                }

                // 2. Updated live faces: copy cached static linear depth into the
                // scratch grid, composite moving casters on top with `Min` blend,
                // then convert linear depth → blurred EVSM moments (H + V passes)
                // directly into `moments_tex` (matching Studio's ShadowEvsmHBlurD + VBlurL).
                let mut live_faces: Vec<(usize, usize, wgpu::Origin3d, u32)> = Vec::new();
                for u in &updates {
                    let li = by_slot[&u.slot];
                    let count = lits[li].count;
                    for f in 0..count {
                        if u.live & (1 << f) != 0 {
                            let (o, side) = face_rect(u.slot, f);
                            live_faces.push((li, f, o, side));
                        }
                    }
                }
                let max_faces = roblox_editor_core::mech::LSHADOW_MAX_LIGHTS.max(1) * 6;
                live_faces.truncate(max_faces);
                if !live_faces.is_empty() {
                    let stride = LSHADOW_BLUR_STRIDE as usize;
                    let mut blur_data = vec![0u8; live_faces.len() * stride];
                    for (idx, &(_, _, o, side)) in live_faces.iter().enumerate() {
                        let slot_in_chunk = (idx % chunk_cap) as u32;
                        let tx = (slot_in_chunk % LSHADOW_BLUR_GRID) * max_face;
                        let ty = (slot_in_chunk / LSHADOW_BLUR_GRID) * max_face;
                        let (hw, vw, vo) = lshadow_blur_kernel(side);
                        let raw_u = LBlurRaw {
                            tile_rect: [tx as f32, ty as f32, side as f32, 0.0],
                            atlas_rect: [o.x as f32, (self.lshadow.top + o.y) as f32, 0.0, 0.0],
                            hw,
                            vw,
                            vo,
                        };
                        let off = idx * stride;
                        blur_data[off..off + std::mem::size_of::<LBlurRaw>()].copy_from_slice(bytemuck::bytes_of(&raw_u));
                    }
                    queue.write_buffer(&work.buf, 0, &blur_data);
                    for (chunk_idx, chunk) in live_faces.chunks(chunk_cap).enumerate() {
                        let base = chunk_idx * chunk_cap;
                        for (j, &(_, _, from, side)) in chunk.iter().enumerate() {
                            let tx = (j as u32 % LSHADOW_BLUR_GRID) * max_face;
                            let ty = (j as u32 / LSHADOW_BLUR_GRID) * max_face;
                            copy(&mut encoder, &self.lshadow.statics_tex, from, &work.lin_tex, wgpu::Origin3d { x: tx, y: ty, z: 0 }, side);
                        }
                        if chunk.iter().any(|&(li, f, _, _)| !face_movers[li][f].is_empty()) {
                            let mut pass = face_pass(&mut encoder, &work.lin_view, &work.depth_view, shadow_globals_bg, false, "light shadow movers");
                            let lbound: Bound = std::cell::Cell::new(UNBOUND);
                            pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                            for (j, &(li, f, _, face_px)) in chunk.iter().enumerate() {
                                let list = &face_movers[li][f];
                                if list.is_empty() {
                                    continue;
                                }
                                let k = lits[li].slot as u32 * 6 + f as u32;
                                let tx = (j as u32 % LSHADOW_BLUR_GRID) * max_face;
                                let ty = (j as u32 / LSHADOW_BLUR_GRID) * max_face;
                                pass.set_viewport(tx as f32, ty as f32, face_px as f32, face_px as f32, 0.0, 1.0);
                                pass.set_scissor_rect(tx, ty, face_px, face_px);
                                for cutout in [false, true] {
                                    let mut started = false;
                                    let mut bound_t = usize::MAX;
                                    for run in list.chunk_by(|&a, &b| {
                                        let (i, left, cut, ..) = movers[a as usize];
                                        let (j, right, other, ..) = movers[b as usize];
                                        i + 1 == j && cut == other && same_shadow_mesh(left, right, cut)
                                    }) {
                                        let (at, key, cut, ..) = movers[run[0] as usize];
                                        if cut != cutout {
                                            continue;
                                        }
                                        if !started {
                                            pass.set_pipeline(if cutout { &self.lshadow_cutout_pipe } else { &self.lshadow_pipe });
                                            pass.set_bind_group(1, &self.lshadow.face_bg, &[k * LSHADOW_FACE_STRIDE as u32]);
                                            started = true;
                                        }
                                        if cutout && bound_t != key.1 {
                                            let Some(bg) = self.textures.get(key.1) else { continue };
                                            pass.set_bind_group(2, bg, &[]);
                                            bound_t = key.1;
                                        }
                                        if let Some(mesh) = self.meshes.get(key.0) {
                                            roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SHADOW, 1, (mesh.count / 3) as u64 * run.len() as u64);
                                            mesh.draw_bound(&mut pass, at..at + run.len() as u32, &lbound);
                                        }
                                    }
                                }
                            }
                        }
                        {
                            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("light shadow blur h"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &work.blur_view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            pass.set_pipeline(&work.h_pipe);
                            for (j, &(_, _, _, side)) in chunk.iter().enumerate() {
                                let tx = (j as u32 % LSHADOW_BLUR_GRID) * max_face;
                                let ty = (j as u32 / LSHADOW_BLUR_GRID) * max_face;
                                pass.set_viewport(tx as f32, ty as f32, side as f32, side as f32, 0.0, 1.0);
                                pass.set_scissor_rect(tx, ty, side, side);
                                pass.set_bind_group(0, &work.h_bg, &[((base + j) as u64 * LSHADOW_BLUR_STRIDE) as u32]);
                                pass.draw(0..3, 0..1);
                            }
                        }
                        {
                            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("light shadow blur v"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &self.lshadow.moments_view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                                })],
                                depth_stencil_attachment: None,
                                timestamp_writes: None,
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });
                            pass.set_pipeline(&work.v_pipe);
                            pass.set_bind_group(1, &work.v_bg, &[]);
                            for (j, &(_, _, o, side)) in chunk.iter().enumerate() {
                                let y = self.lshadow.top + o.y;
                                pass.set_viewport(o.x as f32, y as f32, side as f32, side as f32, 0.0, 1.0);
                                pass.set_scissor_rect(o.x, y, side, side);
                                pass.set_bind_group(0, &work.pass_bg, &[((base + j) as u64 * LSHADOW_BLUR_STRIDE) as u32]);
                                pass.draw(0..3, 0..1);
                            }
                        }
                    }
                }
            }
            // (a face drawn before all its meshes or textures arrived is drawn again)
            for (slot, faces) in incomplete {
                self.lshadow.planner.mark_static_dirty(slot, faces);
            }
        }
        crate::gpu_timing::mark(&mut encoder, "gpu: light shadows");
        // Collect visible streamed terrain water chunks (frustum + draw distance + occlusion).
        let wave_pad = Vec3::new(
            0.0,
            2.0 * frame.water.wave_size.max(0.0),
            0.0,
        );
        let mut visible_water_chunks: Vec<(f32, &WaterChunk)> = self
            .terrain_water_chunks
            .values()
            .chain(self.terrain_lod_water.values())
            .filter_map(|c| {
                let lo = c.lo - wave_pad;
                let hi = c.hi + wave_pad;
                if !box_visible_rel(&planes, cam, lo, hi) {
                    return None;
                }
                let dist = box_distance(cam, lo, hi);
                if dist > draw_distance
                    || self.occlusion.is_occluded(lo, hi)
                {
                    return None;
                }
                Some((dist, c))
            })
            .collect();
        visible_water_chunks.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let has_chunk_water = !visible_water_chunks.is_empty();
        let has_water = !frame.wireframe && (water_seen || !water_runs.is_empty() || has_chunk_water);
        let refract_glass = !frame.wireframe && has_glass;
        let snapshot = has_water || (!frame.wireframe && (has_glass || has_neon));
        // GLES cannot sample a read-only depth attachment. Its existing
        // single-sample glass snapshot holds the same reversed Z as a float.
        let fx_depth_copy = fx.is_some() && crate::gpu_caps::depth_loads_as_float(device);
        // Only seed the secondary depth buffer when another translucent
        // surface can overlap a refractor. The single surface + FX fast path
        // needs only the surface depth.
        let layered = (has_water && !blended.is_empty()) || (refract_glass && blended.len() > 1);
        let prepared = fx.and_then(|f| {
            let depths: Vec<_> = blended[glass_count..].iter().map(|d| d.0).collect();
            let effects = self.world_gui[sample_slot(samples)].as_mut()?;
            effects.prepare_scene(
                rs, &mut encoder,
                if fx_depth_copy { &target.glass_depth } else { &target.depth },
                (has_water || refract_glass).then_some(&target.water_depth),
                f, if frame.wireframe { &[] } else { &depths }, glass_end,
                self.gui_fog.0, self.gui_fog.1, self.gui_exposure,
            )
        });
        let copy_depth = |encoder: &mut wgpu::CommandEncoder, from: &wgpu::TextureView, to: &wgpu::TextureView| {
            if crate::gpu_caps::depth_loads_as_float(device) {
                self.depth_copy
                    .get_or_init(|| crate::depth_copy::DepthCopy::new(device, DEPTH_FORMAT))
                    .record(device, encoder, from, to);
            } else {
                encoder.copy_texture_to_texture(from.texture().as_image_copy(), to.texture().as_image_copy(), to.texture().size());
            }
        };
        let effects = prepared.as_ref().map(|up| (self.world_gui[sample_slot(samples)].as_ref().unwrap(), up));
        // Only GL with both overlapping layers and active effects needs a
        // second copy. Keep the sampled surface separate from the framebuffer.
        let gl_layer_depth = (layered && fx_depth_copy && effects.is_some()).then(|| {
            target.gl_layer_depth.get_or_init(|| device.create_texture(&wgpu::TextureDescriptor {
                label: Some("GL layered depth attachment"),
                size: target.water_depth.texture().size(),
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            }).create_view(&Default::default()))
        });
        let mut calls = 0usize;
        // The mesh (slot 0 vertices and indices) and texture (group 1) the
        // current pass has bound, so runs of one mesh across cells bind it
        // once. `unbind` whenever a pass begins or anything else binds those.
        let bound_mesh: Bound = std::cell::Cell::new(UNBOUND);
        let bound_tex = std::cell::Cell::new(usize::MAX);
        let unbind = || {
            bound_mesh.set(UNBOUND);
            bound_tex.set(usize::MAX);
        };
        // One instanced draw per run of (mesh, texture).
        let draw = |pass: &mut wgpu::RenderPass,
                    key: (usize, usize),
                    range: std::ops::Range<u32>,
                    lod: usize,
                    calls: &mut usize| {
            let Some(mesh) = self.meshes.get(key.0) else {
                return;
            };
            let tex = if key.1 < self.textures.len() { key.1 } else { 0 };
            if bound_tex.get() != tex {
                pass.set_bind_group(1, &self.textures[tex], &[]);
                bound_tex.set(tex);
            }
            let corners = mesh.lod_corners(lod);
            let triangles = u64::from((corners.end - corners.start) / 3);
            let instances = u64::from(range.end - range.start);
            roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SCENE, 1, triangles * instances);
            draw_top::add(0, key.0, triangles, instances);
            mesh.draw_bound_range(pass, range, corners, &bound_mesh);
            *calls += 1;
        };
        // Uncounted draw helper for auxiliary passes (env probe cube faces and
        // decal depth prepass) that do not contribute to Studio's main-view
        // SceneTriangleCount / SceneDrawcallCount.
        let draw_uncounted = |pass: &mut wgpu::RenderPass,
                              key: (usize, usize),
                              range: std::ops::Range<u32>,
                              lod: usize| {
            let Some(mesh) = self.meshes.get(key.0) else {
                return;
            };
            let tex = if key.1 < self.textures.len() { key.1 } else { 0 };
            if bound_tex.get() != tex {
                pass.set_bind_group(1, &self.textures[tex], &[]);
                bound_tex.set(tex);
            }
            let corners = mesh.lod_corners(lod);
            mesh.draw_bound_range(pass, range, corners, &bound_mesh);
        };
        let draw_scene_dynamic = |pass: &mut wgpu::RenderPass, key, range: std::ops::Range<u32>, calls: &mut usize| {
            let lod = scene_lod(key, &raw[range.start as usize..range.end as usize]);
            draw(pass, key, range, lod, calls);
        };
        let draw_dynamic_uncounted = |pass: &mut wgpu::RenderPass, key, range: std::ops::Range<u32>| {
            let lod = scene_lod(key, &raw[range.start as usize..range.end as usize]);
            draw_uncounted(pass, key, range, lod);
        };
        // Scene environment probe work (env_probe.rs): Studio draws one cube
        // face a frame at the probe box's centre (Studio; 90 degrees,
        // far 3000), the opaque scene without the sky, then builds the
        // pyramid and convolves mips 1 and 2.
        if let Some(pf) = frame.probe.as_ref() {
            let batched = pf.tasks.iter().filter(|t| matches!(t, env_probe_gpu::Task::Face(_))).count() > 1;
            for task in &pf.tasks {
                if let env_probe_gpu::Task::Face(f) = *task {
                    // (a face draws with the probe_samples set, made above for this frame)
                    let Some(pv) = probe_viewport else {
                        self.probe.store_face(device, &mut encoder, f);
                        continue;
                    };
                    let (fwd, up) = env_probe_gpu::face_basis(f);
                    let centre = pf.centre;
                    let fov = std::f32::consts::FRAC_PI_2;
                    let reverse = Mat4::perspective_rh(fov, 1.0, env_probe_gpu::FAR, roblox_editor_core::mech::NEAR);
                    let ordinary = Mat4::perspective_rh(fov, 1.0, roblox_editor_core::mech::NEAR, env_probe_gpu::FAR);
                    let view_rel = Mat4::look_to_rh(Vec3::ZERO, fwd, up);
                    let mut pg = globals;
                    pg.view_proj = (reverse.as_dmat4() * view_rel.as_dmat4()).as_mat4().to_cols_array_2d();
                    pg.inv_view_proj = (ordinary.as_dmat4() * view_rel.as_dmat4()).inverse().as_mat4().to_cols_array_2d();
                    pg.cam_pos = [centre.x, centre.y, centre.z, globals.cam_pos[3]];
                    pg.env_spec[3] = 0.0;
                    if batched {
                        self.probe.stage_face(device, queue, &mut encoder, f, bytemuck::bytes_of(&pg));
                    } else {
                        queue.write_buffer(&self.probe.globals_buf, 0, bytemuck::bytes_of(&pg));
                    }
                    let face_planes = frustum((ordinary.as_dmat4() * view_rel.as_dmat4()).as_mat4());
                    let reach = pf.reach.unwrap_or(env_probe_gpu::FAR);
                    // (what a face shows of the box: a browser leaves out less than a pixel)
                    let shown = |lo: Vec3, hi: Vec3| {
                        let away = box_distance(centre, lo, hi);
                        box_visible_rel(&face_planes, centre, lo, hi)
                            && away <= reach
                            && (pf.reach.is_none() || (hi - lo).length() * env_probe_gpu::SIZE as f32 >= 2.0 * away)
                    };
                    let face_lod_view = MeshLodView::new(centre, 1.0);
                    let face_lod = |key: (usize, usize), instances: &[InstanceRaw]| {
                        self.meshes.get(key.0).filter(|_| pf.reach.is_some()).map_or(0, |mesh| mesh.scene_lod(face_lod_view, instances))
                    };
                    {
                        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("env probe face"),
                            color_attachments: &[Some(self.probe.face_color())],
                            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                                view: &self.probe.face_depth,
                                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                                stencil_ops: None,
                            }),
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_bind_group(0, &self.probe_globals_bg, &[]);
                        pass.set_bind_group(2, &target.glass_bg, &[]);
                        unbind();
                        pass.set_vertex_buffer(1, self.static_buf.slice(..));
                        for b in self.st.batches.iter().filter(|b| b.pass == Pass::Opaque) {
                            if !shown(b.lo, b.hi) {
                                continue;
                            }
                            pass.set_pipeline(if self.culls_back(b.key.0) { pv.linear_opaque(device) } else { pv.linear_opaque_two_sided(device) });
                            let range = b.start..b.start + b.count;
                            draw_uncounted(&mut pass, b.key, range.clone(), face_lod(b.key, &self.st.raw[range.start as usize..range.end as usize]));
                        }
                        for b in self.st.batches.iter().filter(|b| b.pass == Pass::Cutout) {
                            if !shown(b.lo, b.hi) {
                                continue;
                            }
                            pass.set_pipeline(if self.culls_back(b.key.0) { pv.linear_cutout(device) } else { pv.linear_cutout_two_sided(device) });
                            let range = b.start..b.start + b.count;
                            draw_uncounted(&mut pass, b.key, range.clone(), face_lod(b.key, &self.st.raw[range.start as usize..range.end as usize]));
                        }
                        pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                        for r in &opaque_runs {
                            pass.set_pipeline(if self.culls_back(r.0.0) { pv.linear_opaque(device) } else { pv.linear_opaque_two_sided(device) });
                            draw_uncounted(&mut pass, r.0, r.1..r.2, face_lod(r.0, &raw[r.1 as usize..r.2 as usize]));
                        }
                        for r in &cutout_runs {
                            pass.set_pipeline(if self.culls_back(r.0.0) { pv.linear_cutout(device) } else { pv.linear_cutout_two_sided(device) });
                            draw_uncounted(&mut pass, r.0, r.1..r.2, face_lod(r.0, &raw[r.1 as usize..r.2 as usize]));
                        }
                        if !self.terrain_chunks.is_empty() || !self.terrain_lod_chunks.is_empty() {
                            pass.set_pipeline(pv.linear_terrain(device));
                            pass.set_bind_group(1, &self.terrain_bg, &[]);
                            for c in self.terrain_chunks.values().chain(self.terrain_lod_chunks.values()) {
                                if shown(c.lo, c.hi) {
                                    pass.set_vertex_buffer(0, c.vbuf.slice(..));
                                    pass.draw(0..c.count, 0..1);
                                }
                            }
                        }
                    }
                    self.probe.store_face(device, &mut encoder, f);
                } else {
                    self.probe.encode(device, &mut encoder, *task);
                }
            }
        }
        crate::gpu_timing::mark(&mut encoder, "gpu: env probe");
        if let Some(wet) = target.wet.as_ref().filter(|_| wet_ready) {
            unbind();
            calls += wet.encode(self, device, &mut encoder, &target.glass_bg);
            unbind();
        }
        // The main scene target is Studio's sqrt-encoded R10G10B10A2_UNORM, so
        // opaque draws, decals, cutouts, and see-through parts render directly
        // into one MSAA target and blend in Studio's sqrt encoding with no
        // separate encode/decode passes.
        static NO_PLAIN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let no_debug_view = (viewport.plain_spec_enabled || viewport.opaque_plain.is_some()) && frame.globals.sky_rot[2] <= 0.5 && !*NO_PLAIN.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NO_PLAIN_PIPELINE").is_some());
        #[cfg(not(target_arch = "wasm32"))]
        let soft_spec = std::cell::OnceCell::new();
        // The pipeline a run blended over the scene is drawn with.
        let soft_pipe = |instances: &[InstanceRaw], culls_back: bool| {
            #[cfg(not(target_arch = "wasm32"))]
            if no_debug_view && ordinary_kinds(instances) {
                if let Some(p) = soft_spec.get_or_init(|| viewport.spec_for(device, spec_mask(&globals), SpecPart::SeeThrough)) {
                    return &p[usize::from(!culls_back)];
                }
            }
            #[cfg(target_arch = "wasm32")]
            let _ = instances;
            if culls_back { viewport.transparent_culled(device) } else { viewport.transparent(device) }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let soft_pipes = (no_debug_view && !soft_layers.is_empty())
            .then(|| [SpecPart::SoftTile, SpecPart::SoftLayer].map(|part| viewport.spec_for(device, spec_mask(&globals), part)))
            .and_then(|[tile, layer]| tile.zip(layer))
            .zip(self.soft_tiles.as_ref());
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(((tile, _), tiles)) = &soft_pipes {
            let mut pass = tiles.pass(&mut encoder);
            unbind();
            pass.set_bind_group(0, &self.globals_bg, &[]);
            pass.set_bind_group(2, &target.glass_bg, &[]);
            pass.set_vertex_buffer(1, self.instance_buf.slice(..));
            for r in &blend_runs {
                for (layer, &i) in soft_layers.iter().enumerate().filter(|(_, i)| (r.1..r.2).contains(i)) {
                    // (a mesh drawn from one side has no back faces to shade)
                    for (back, pipe) in tile.iter().enumerate().take(if self.culls_back(r.0 .0) { 1 } else { 2 }) {
                        tiles.aim(&mut pass, layer, back);
                        pass.set_pipeline(pipe);
                        draw_dynamic_uncounted(&mut pass, r.0, i..i + 1);
                    }
                }
            }
            drop(pass);
            unbind();
            crate::gpu_timing::mark(&mut encoder, "gpu: soft layers");
        }
        // (its depth pass came from the general module, whose depths it must meet exactly)
        let cutout_pipe = |culls_back: bool| if culls_back { viewport.transparent_culled(device) } else { viewport.transparent(device) };
        // Reuse the opaque history bindings for every wet receiver. The
        // reflected view and transparent draws see only the glass snapshot.
        let wet_scene = target.wet.as_ref().filter(|_| wet_ready).and_then(|w| w.bindings());
        let opaque_scene = if let Some(scene) = wet_scene {
            scene
        } else if globals.reflection[0] > 0.0 {
            target.reflection_bg.get_or_init(|| self.reflected_scene(device, target, None))
        } else {
            &target.glass_bg
        };
        let (scene_buffer, scene_parts, scene_ranges) = if packed {
            (&self.instance_buf, &*raw, &scratch.packed_ranges)
        } else {
            (&self.static_buf, &self.st.raw, &static_ranges)
        };
        let has_cutout = !cutout_runs.is_empty()
            || static_ranges.iter().any(|r| r.0 == Pass::Cutout);
        let surface_decals = |pass: &mut wgpu::RenderPass, calls: &mut usize| {
            if !surface_decal_runs.is_empty() {
                // A Decal / Texture on a solid host is lit as the face under it is
                // drawn (opaque_pipe): with opaque_low's light at a low profile,
                // else with fs_part_enc's.
                let surface_decal_pipe = frame
                    .quality
                    .filter(|profile| profile.detail() < 2.0)
                    .and_then(|profile| viewport.decal_low(device, usize::from(profile.shadow_tile_divisor() != 0)))
                    .unwrap_or_else(|| viewport.decal_color(device, 0));
                unbind();
                pass.set_pipeline(surface_decal_pipe);
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                for r in &surface_decal_runs {
                    draw_scene_dynamic(pass, r.0, r.1..r.2, calls);
                }
                pass.set_bind_group(1, &self.textures[0], &[]);
                unbind();
            }
            if has_cutout {
                // Opaque SurfaceAppearance AlphaMode=Transparency (Cutout) parts:
                // opaque texels (>= 0.5) wrote scene depth in decal_depth; color
                // blends in Studio's sqrt-encoded scene (before split water/glass
                // copy so foliage shows through glass and water).
                unbind();
                pass.set_bind_group(2, opaque_scene, &[]);
                pass.set_vertex_buffer(1, scene_buffer.slice(..));
                for r in scene_ranges.iter().filter(|r| r.0 == Pass::Cutout) {
                    pass.set_pipeline(cutout_pipe(self.culls_back(r.1 .0)));
                    draw(pass, r.1, r.2..r.3, r.4, calls);
                }
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                for r in &cutout_runs {
                    pass.set_pipeline(cutout_pipe(self.culls_back(r.0 .0)));
                    draw_scene_dynamic(pass, r.0, r.1..r.2, calls);
                }
                pass.set_bind_group(1, &self.textures[0], &[]);
                unbind();
            }
        };
        let has_static_decals = static_ranges.iter().any(|r| r.0 == Pass::Decal);
        // (the flat measurement view and the debug views are the general shader's)
        let short_neon = probe_bg.is_none() && globals.perf[1] <= 0.5 && globals.sky_rot[2] <= 0.5;
        #[cfg(test)]
        let short_neon = short_neon && SHORT_NEON.get().0;
        let see_through = |pass: &mut wgpu::RenderPass, calls: &mut usize| {
            if !has_static_decals && decal_runs.is_empty() && blend_runs.is_empty() && effects.is_none() {
                return;
            }
            unbind();
            pass.set_bind_group(2, &target.glass_bg, &[]);
            if has_static_decals || !decal_runs.is_empty() {
                if has_static_decals {
                    pass.set_vertex_buffer(1, self.static_buf.slice(..));
                    for r in static_ranges.iter().filter(|r| r.0 == Pass::Decal) {
                        pass.set_pipeline(soft_pipe(&self.st.raw[r.2 as usize..r.3 as usize], false));
                        draw(pass, r.1, r.2..r.3, r.4, calls);
                    }
                }
                if !decal_runs.is_empty() {
                    pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                    for r in &decal_runs {
                        pass.set_pipeline(soft_pipe(&raw[r.1 as usize..r.2 as usize], false));
                        draw_scene_dynamic(pass, r.0, r.1..r.2, calls);
                    }
                }
            }
            let mut slots = effects.into_iter().flat_map(|(fx, _)| fx.scene_slots()).peekable();
            let mut first = 0;
            let mut draw_fx = |pass: &mut wgpu::RenderPass, at: u32| {
                let mut end = first;
                while slots.next_if(|&slot| slot <= at).is_some() {
                    end += 1;
                }
                if end != first {
                    let (fx, up) = effects.unwrap();
                    fx.record_scene(pass, up, first..end);
                    first = end;
                    unbind();
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_bind_group(2, &target.glass_bg, &[]);
                    if let Some(bg) = probe_bg.as_ref() {
                        pass.set_bind_group(3, bg, &[]);
                    }
                }
                slots.peek().copied().unwrap_or(u32::MAX)
            };
            if !blend_runs.is_empty() {
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
            }
            for r in &blend_runs {
                if layered && r.1 < glass_end {
                    continue; // Already composited with depth writes in the refractor pass.
                }
                // A same-mesh instanced run may straddle one or more effects.
                let mut start = r.1;
                while start < r.2 {
                    let end = draw_fx(pass, start).min(r.2);
                    #[cfg(not(target_arch = "wasm32"))]
                    let end = if let Some(((_, soft), tiles)) = &soft_pipes {
                        let layer = soft_layers.partition_point(|&i| i < start);
                        if soft_layers.get(layer) == Some(&start) {
                            tiles.bind(pass, layer);
                            pass.set_pipeline(&soft[usize::from(!self.culls_back(r.0 .0))]);
                            draw_scene_dynamic(pass, r.0, start..start + 1, calls);
                            start += 1;
                            continue;
                        }
                        soft_layers.get(layer).map_or(end, |&i| end.min(i))
                    } else {
                        end
                    };
                    pass.set_pipeline(if r.1 < glass_end {
                        if self.culls_back(r.0 .0) { viewport.glass_culled(device) } else { viewport.glass(device) }
                    } else if raw[start as usize].extra[3] == DECAL_TEX_MODE {
                        viewport.decal_color(device, usize::from(self.culls_back(r.0 .0)))
                    } else if short_neon && raw[start as usize..end as usize].iter().all(plain_neon) {
                        #[cfg(test)]
                        SHORT_NEON.with(|s| s.set((true, s.get().1 + 1)));
                        viewport.neon(device, self.culls_back(r.0 .0))
                    } else {
                        soft_pipe(&raw[start as usize..end as usize], self.culls_back(r.0 .0))
                    });
                    draw_scene_dynamic(pass, r.0, start..end, calls);
                    start = end;
                }
            }
            draw_fx(pass, u32::MAX);
        };
        let inspect_scene = self.pixel_probe.is_recording();
        // Transparent draws test depth without updating it. Water and the
        // glass prepass write a separate attachment. Exclude any other
        // depth writer that can vary without a static geometry change.
        let resolve_glass = refract_glass || ((snapshot || effects.is_some()) && fx_depth_copy);
        // Lighting.AmbientOcclusionIntensity 0 (ssao.w) turns the AO off.
        let run_ao = !frame.wireframe
            && globals.ssao[3] > 0.0
            && frame.quality.map_or_else(
                || roblox_editor_core::roblox_editor_settings::performance_value("ssao") != "off",
                |profile| profile.ssao(),
            );
        let depth_key = ((run_ao || resolve_glass || effects.is_some())
            && !frame.wireframe && !probe_active && !diagnostic_back
            && opaque_runs.is_empty() && !has_cutout
            && surface_decal_runs.is_empty() && decal_runs.is_empty()
            && !has_static_decals && frame.lines.is_empty()
            && self.terrain_chunks.is_empty() && self.terrain_lod_chunks.is_empty()
            && self.terrain_grass.is_empty()
            && !blended.iter().any(|b| b.2.extra[3] == DECAL_TEX_MODE)
            // Mesh edits advance mesh_gen. GPU skinning and pose slots can
            // change positions independently, so never reuse their depth.
            && static_ranges.iter().all(|(_, (mesh, _), ..)| {
                *mesh < BUILTIN_MESHES || self.meshes.get(*mesh).is_some_and(|m| m.cull.is_some() && !m.storage && m.pose == 0)
            }))
            .then_some(StaticDepthKey {
                projection: globals.view_proj,
                camera: cam,
                ssao: globals.ssao,
                static_gen: self.static_gen,
                mesh_gen: self.mesh_gen,
            });
        let same_depth = target.depth_history.matches(depth_key, &static_ranges);
        let reuse_ao = same_depth && target.depth_history.ao;
        // A stable opaque depth buffer can supply the effects' exact MSAA
        // samples while the scene renders into the unused water depth buffer.
        // This keeps effects in draw order without storing and reloading MSAA
        // colour. Refraction, capture and changed depth still split the pass.
        let inline_fx = same_depth && effects.is_some() && !snapshot && !fx_depth_copy && !inspect_scene;
        let split = snapshot || (effects.is_some() && !inline_fx);
        let scene_pass = |encoder: &mut wgpu::CommandEncoder, label: &str, first: bool, last: bool| {
            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some(label),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.msaa,
                    depth_slice: None,
                    // Effects alone read depth, not the intermediate colour.
                    // Keep the MSAA samples live and resolve only the final pass.
                    resolve_target: (samples > 1 && (last || snapshot || inspect_scene))
                        .then_some(&target.hdr_view),
                    ops: wgpu::Operations {
                        load: if first { wgpu::LoadOp::Clear(wgpu::Color::BLACK) } else { wgpu::LoadOp::Load },
                        store: if last && samples > 1 { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: if layered && !first {
                        gl_layer_depth.unwrap_or(&target.water_depth)
                    } else if inline_fx {
                        &target.water_depth
                    } else {
                        &target.depth
                    },
                    depth_ops: (first || fx_depth_copy || effects.is_none()).then_some(wgpu::Operations {
                        load: if first { wgpu::LoadOp::Clear(0.0) } else { wgpu::LoadOp::Load },
                        // The world GUI always tests against target.depth.
                        store: if inline_fx { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            })
            .forget_lifetime()
        };
        let lines = |pass: &mut wgpu::RenderPass| {
            if !frame.lines.is_empty() {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, &self.textures[0], &[]);
                pass.set_pipeline(&viewport.lines);
                pass.set_vertex_buffer(0, self.line_buf.slice(..));
                pass.draw(0..frame.lines.len() as u32, 0..1);
                unbind();
            }
        };
        {
            let draw_sky = |pass: &mut wgpu::RenderPass| {
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, self.view_light.discs.group.as_ref().unwrap_or(&self.textures[0]), &[]);
                pass.set_bind_group(2, opaque_scene, &[]);
                pass.set_pipeline(&viewport.sky);
                pass.draw(0..3, 0..1);
                if let Some(c) = self.clouds[cloud_slot].as_ref().filter(|_| frame.clouds.is_some()) {
                    let globals_bg = self.view_light.sky_globals.as_ref().map_or(&self.globals_bg, |(_, bg)| bg);
                    c.draw_over_sky(device, pass, globals_bg);
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_bind_group(2, opaque_scene, &[]);
                    if let Some(bg) = probe_bg.as_ref() {
                        pass.set_bind_group(3, bg, &[]);
                    }
                }
                pass.set_bind_group(1, &self.textures[0], &[]);
            };
            let mut pass = scene_pass(&mut encoder, "viewport", true, !split);
            pass.set_bind_group(2, opaque_scene, &[]);
            pass.set_bind_group(0, &self.globals_bg, &[]);
            pass.set_bind_group(1, &self.textures[0], &[]);
            if let Some(bg) = probe_bg.as_ref() {
                pass.set_bind_group(3, bg, &[]);
            }

            if frame.wireframe {
                if frame.sky {
                    draw_sky(&mut pass);
                }
                let last_wire_vbuf = std::cell::Cell::new(u64::MAX);
                let last_wire_ibuf: std::cell::Cell<Option<(u64, u32, u32, u32, u32)>> = std::cell::Cell::new(None);
                const SEQ_IBUF_KEY: (u64, u32, u32, u32, u32) = (u64::MAX, 0, 0, 0, 0);
                let draw_wire = |pass: &mut wgpu::RenderPass,
                                 mesh_idx: usize,
                                 instances: std::ops::Range<u32>,
                                 lod: usize,
                                 calls: &mut usize| {
                    let Some(mesh) = self.meshes.get(mesh_idx) else {
                        return;
                    };
                    let corners = mesh.lod_corners(lod);
                    if corners.is_empty() || mesh.vbuf.size() == 0 {
                        return;
                    }
                    let key = (mesh.bind_key, mesh.first_index, mesh.base_vertex, corners.start, corners.end);
                    if let Some((ibuf, count)) = self.wire_indices.get(&key) {
                        if *count == 0 {
                            return;
                        }
                        if last_wire_vbuf.get() != mesh.bind_key {
                            pass.set_vertex_buffer(0, mesh.vbuf.slice(..));
                            last_wire_vbuf.set(mesh.bind_key);
                        }
                        if last_wire_ibuf.get() != Some(key) {
                            pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                            last_wire_ibuf.set(Some(key));
                        }
                        let base_vertex = if cfg!(target_arch = "wasm32") { 0 } else { mesh.base_vertex as i32 };
                        pass.draw_indexed(0..*count, base_vertex, instances);
                        *calls += 1;
                    } else if let Some((seq_buf, seq_cap)) = self.wire_seq.as_ref() {
                        let tris = (corners.end - corners.start).min(*seq_cap) / 3;
                        if tris == 0 {
                            return;
                        }
                        if last_wire_vbuf.get() != mesh.bind_key {
                            pass.set_vertex_buffer(0, mesh.vbuf.slice(..));
                            last_wire_vbuf.set(mesh.bind_key);
                        }
                        if last_wire_ibuf.get() != Some(SEQ_IBUF_KEY) {
                            pass.set_index_buffer(seq_buf.slice(..), wgpu::IndexFormat::Uint32);
                            last_wire_ibuf.set(Some(SEQ_IBUF_KEY));
                        }
                        let base_vertex = if cfg!(target_arch = "wasm32") {
                            0
                        } else {
                            (mesh.base_vertex + corners.start) as i32
                        };
                        pass.draw_indexed(0..tris * 6, base_vertex, instances);
                        *calls += 1;
                    }
                };
                pass.set_pipeline(viewport.part_wireframe(device));
                pass.set_vertex_buffer(1, self.static_buf.slice(..));
                for r in static_ranges.iter().filter(|r| matches!(r.0, Pass::Opaque | Pass::Cutout)) {
                    draw_wire(&mut pass, r.1 .0, r.2..r.3, r.4, &mut calls);
                }
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                for r in opaque_runs.iter().chain(cutout_runs.iter()).chain(water_runs.iter()) {
                    let lod = scene_lod(r.0, &raw[r.1 as usize..r.2 as usize]);
                    draw_wire(&mut pass, r.0 .0, r.1..r.2, lod, &mut calls);
                }
                for r in &blend_runs {
                    if raw[r.1 as usize].extra[3] == DECAL_TEX_MODE {
                        continue;
                    }
                    let lod = scene_lod(r.0, &raw[r.1 as usize..r.2 as usize]);
                    draw_wire(&mut pass, r.0 .0, r.1..r.2, lod, &mut calls);
                }
                if !visible_water_chunks.is_empty() {
                    if let Some((seq_buf, seq_cap)) = self.wire_seq.as_ref() {
                        pass.set_vertex_buffer(1, self.terrain_water_instance_buf.slice(..));
                        pass.set_index_buffer(seq_buf.slice(..), wgpu::IndexFormat::Uint32);
                        for (_, c) in &visible_water_chunks {
                            let tris = c.count.min(*seq_cap) / 3;
                            if tris > 0 {
                                pass.set_vertex_buffer(0, c.vbuf.slice(..));
                                pass.draw_indexed(0..tris * 6, 0, 0..1);
                                calls += 1;
                            }
                        }
                    }
                }
                if !self.terrain_chunks.is_empty() || !self.terrain_lod_chunks.is_empty() {
                    if let Some((seq_buf, seq_cap)) = self.wire_seq.as_ref() {
                        pass.set_bind_group(1, &self.terrain_bg, &[]);
                        pass.set_pipeline(viewport.terrain_wireframe(device));
                        pass.set_index_buffer(seq_buf.slice(..), wgpu::IndexFormat::Uint32);
                        for c in self.terrain_chunks.values().chain(self.terrain_lod_chunks.values()) {
                            if !box_visible_rel(&planes, cam, c.lo, c.hi) {
                                continue;
                            }
                            if box_distance(cam, c.lo, c.hi) > draw_distance {
                                continue;
                            }
                            let tris = c.count.min(*seq_cap) / 3;
                            if tris > 0 {
                                pass.set_vertex_buffer(0, c.vbuf.slice(..));
                                pass.draw_indexed(0..tris * 6, 0, 0..1);
                                calls += 1;
                            }
                        }
                        pass.set_bind_group(1, &self.textures[0], &[]);
                    }
                }
                unbind();
                lines(&mut pass);
            } else {
            // Loaded meshes are two-sided unless mesh_cull_slot culls them
            // (file meshes, unless a MeshPart is DoubleSided: as Studio).
            let low_opaque = frame.quality.filter(|profile| profile.detail() < 2.0 && viewport.has_opaque_low());
            // By textured and two-sided, asked for with the first run that can use them.
            #[cfg(target_arch = "wasm32")]
            let plain_spec: [[std::cell::OnceCell<Option<wgpu::RenderPipeline>>; 2]; 2] = Default::default();
            #[cfg(not(target_arch = "wasm32"))]
            let plain_spec = if no_debug_view { viewport.spec_for(device, spec_mask(&globals), SpecPart::Plain) } else { None };
            #[cfg(not(target_arch = "wasm32"))]
            let textured_spec = std::cell::OnceCell::new();
            // Without parallel compilation, specialise only the runs we can
            // see during loading. Lower levels draw them with a different
            // shader, but will need the full detail version on a climb.
            #[cfg(target_arch = "wasm32")]
            let warm = !self.shown && blocking && no_debug_view;
            #[cfg(target_arch = "wasm32")]
            let warmed: [[std::cell::OnceCell<()>; 2]; 2] = Default::default();
            let opaque_pipe = |key: (usize, usize), instances: &[InstanceRaw]| {
                let culls_back = self.culls_back(key.0);
                if let Some(profile) = low_opaque.filter(|_| {
                    instances.iter().all(|part| (part.extra[0] as u32 & 7) < 3)
                }) {
                    let shadowed = usize::from(profile.shadow_tile_divisor() != 0);
                    if let Some(p) = viewport.opaque_low(device, shadowed, usize::from(!culls_back)) {
                        #[cfg(target_arch = "wasm32")]
                        if warm && self.warm_climb {
                            let full = crate::quality::Profile::highest().detail();
                            let textured = instances.iter().any(|part| part.extra[3] != 0.0);
                            warmed[usize::from(textured)][usize::from(!culls_back)].get_or_init(|| {
                                viewport.browser_spec(device, spec_mask_at_detail(&globals, full), textured, !culls_back, true);
                            });
                        }
                        return p;
                    }
                }
                // (no glass, water or ForceField kind: a path every specialised one leaves out)
                #[cfg(target_arch = "wasm32")]
                if (self.shown || warm) && no_debug_view && ordinary_kinds(instances) {
                    let textured = instances.iter().any(|part| part.extra[3] != 0.0);
                    if let Some(p) = plain_spec[usize::from(textured)][usize::from(!culls_back)]
                        .get_or_init(|| viewport.browser_spec(device, spec_mask(&globals), textured, !culls_back, !blocking || warm))
                    {
                        return p;
                    }
                }
                #[cfg(not(target_arch = "wasm32"))]
                if no_debug_view && ordinary_kinds(instances) {
                    let made = if instances.iter().all(|part| part.extra[3] == 0.0) {
                        plain_spec.as_ref().or(viewport.opaque_plain.as_ref())
                    } else {
                        textured_spec.get_or_init(|| viewport.spec_for(device, spec_mask(&globals), SpecPart::Textured)).as_ref()
                    };
                    if let Some(p) = made {
                        return &p[usize::from(!culls_back)];
                    }
                }
                if culls_back {
                    viewport.opaque(device)
                } else {
                    viewport.opaque_two_sided(device)
                }
            };

            // Depth prepass (Studio's DepthPrePass scope and DefaultDepthFS
            // shader): write opaque depth first (see
            // ViewportPipelines::depth_prepass), so the shading below runs
            // about once per covered sample instead of once per layer drawn.
            // (Low profiles' parts use vs_part_opaque_low; water may discard;
            // skipped on mobile TBDR GPUs and GL/GLES via caps.use_depth_prepass.)
            static NO_DEPTH_PREPASS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let mut bound = PipelineBinder::new();
            if low_opaque.is_none()
                && self.caps.use_depth_prepass()
                && !*NO_DEPTH_PREPASS.get_or_init(|| std::env::var_os("ROBLOX_EDITOR_NO_DEPTH_PREPASS").is_some())
            {
                // A second pass over subpixel triangles costs more vertex
                // work than it saves in shading. Estimate projected samples
                // from the part diagonal. Keep the whole colour draw in
                // its original order, including coplanar ties.
                let prepass = |mesh: usize, lod: usize, inst: &[InstanceRaw]| {
                    if inst.iter().any(|p| (p.extra[0] as u32 & 7) == 5) {
                        return false;
                    }
                    if mesh < BUILTIN_MESHES {
                        return true;
                    }
                    let Some(mesh) = self.meshes.get(mesh) else { return false };
                    let tris = (mesh.lod_corners(lod).len() / 3) as f32;
                    inst.iter().any(|p| {
                        let (centre, radius) = raw_sphere(p, 0.0);
                        let diameter = 2.0 * focal * radius;
                        diameter * diameter * samples as f32 >= tris * centre.distance_squared(cam)
                    })
                };
                unbind();
                pass.set_vertex_buffer(1, self.static_buf.slice(..));
                for r in static_ranges.iter().filter(|r| r.0 == Pass::Opaque) {
                    if prepass(r.1 .0, r.4, &self.st.raw[r.2 as usize..r.3 as usize]) {
                        bound.bind(viewport.depth_prepass(device, usize::from(!self.culls_back(r.1 .0))), |p| pass.set_pipeline(p));
                        draw_uncounted(&mut pass, r.1, r.2..r.3, r.4);
                    }
                }
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                for r in &opaque_runs {
                    let instances = &raw[r.1 as usize..r.2 as usize];
                    let lod = scene_lod(r.0, instances);
                    if prepass(r.0 .0, lod, instances) {
                        bound.bind(viewport.depth_prepass(device, usize::from(!self.culls_back(r.0 .0))), |p| pass.set_pipeline(p));
                        draw_uncounted(&mut pass, r.0, r.1..r.2, lod);
                    }
                }
            }
            unbind();
            pass.set_vertex_buffer(1, scene_buffer.slice(..));
            for r in scene_ranges.iter().filter(|r| r.0 == Pass::Opaque) {
                bound.bind(opaque_pipe(r.1, &scene_parts[r.2 as usize..r.3 as usize]), |p| pass.set_pipeline(p));
                draw(&mut pass, r.1, r.2..r.3, r.4, &mut calls);
            }
            pass.set_vertex_buffer(1, self.instance_buf.slice(..));
            for r in &opaque_runs {
                bound.bind(opaque_pipe(r.0, &raw[r.1 as usize..r.2 as usize]), |p| pass.set_pipeline(p));
                draw_scene_dynamic(&mut pass, r.0, r.1..r.2, &mut calls);
            }
            // Terrain chunks (front-to-back for early-Z) and decoration grass in view.
            if !self.terrain_chunks.is_empty() || !self.terrain_lod_chunks.is_empty() || !self.terrain_grass.is_empty() {
                let use_low = globals.perf[3] > 0.5 && globals.perf[0] < 1.5;
                pass.set_bind_group(1, &self.terrain_bg, &[]);
                pass.set_bind_group(2, opaque_scene, &[]);
                if !self.terrain_chunks.is_empty() || !self.terrain_lod_chunks.is_empty() {
                    let terrain = if use_low {
                        viewport.terrain_low(device).unwrap_or_else(|| viewport.terrain(device))
                    } else {
                        viewport.terrain(device)
                    };
                    pass.set_pipeline(terrain);
                    let mut terrain_order: Vec<(f32, &TerrainChunk)> = self
                        .terrain_chunks
                        .values()
                        .chain(self.terrain_lod_chunks.values())
                        .filter_map(|c| {
                            if !box_visible_rel(&planes, cam, c.lo, c.hi) {
                                return None;
                            }
                            let dist = box_distance(cam, c.lo, c.hi);
                            if dist > draw_distance
                                || self.occlusion.is_occluded(c.lo, c.hi)
                            {
                                return None;
                            }
                            Some((dist, c))
                        })
                        .collect();
                    terrain_order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                    for (_, c) in terrain_order {
                        roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SCENE, 1, (c.count / 3) as u64);
                        draw_top::add(0, usize::MAX, (c.count / 3) as u64, 1);
                        pass.set_vertex_buffer(0, c.vbuf.slice(..));
                        pass.draw(0..c.count, 0..1);
                    }
                }
                if !self.terrain_grass.is_empty() {
                    let grass_pipe = if use_low {
                        viewport.grass_low(device).unwrap_or_else(|| viewport.grass(device))
                    } else {
                        viewport.grass(device)
                    };
                    pass.set_pipeline(grass_pipe);
                    let camera = Vec3::new(frame.globals.cam_pos[0], frame.globals.cam_pos[1], frame.globals.cam_pos[2]);
                    let mut grass_order: Vec<(f32, &TerrainChunk)> = self
                        .terrain_grass
                        .values()
                        .filter_map(|c| {
                            if !box_visible_rel(&planes, cam, c.lo, c.hi) {
                                return None;
                            }
                            let dist = box_distance(cam, c.lo, c.hi);
                            if dist > draw_distance
                                || dist >= roblox_editor_core::mech::GRASS_RADIUS * grass_radius_scale
                                || self.occlusion.is_occluded(c.lo, c.hi)
                            {
                                return None;
                            }
                            Some((dist, c))
                        })
                        .collect();
                    grass_order.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                    for (_, c) in grass_order {
                        if c.grass_ranges.is_empty() {
                            roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SCENE, 1, (c.count / 3) as u64);
                            draw_top::add(0, usize::MAX, (c.count / 3) as u64, 1);
                            pass.set_vertex_buffer(0, c.vbuf.slice(..));
                            pass.draw(0..c.count, 0..1);
                        } else {
                            let mut bound = false;
                            for range in &c.grass_ranges {
                                if !box_visible_rel(&planes, cam, range.lo, range.hi) {
                                    continue;
                                }
                                let count = range.count_scaled(camera, grass_radius_scale);
                                if count == 0 {
                                    continue;
                                }
                                if !bound {
                                    pass.set_vertex_buffer(0, c.vbuf.slice(..));
                                    bound = true;
                                }
                                roblox_editor_core::bench::perf::draw(roblox_editor_core::bench::perf::SCENE, 1, (count / 3) as u64);
                                draw_top::add(0, usize::MAX, (count / 3) as u64, 1);
                                pass.draw(range.start..range.start + count, 0..1);
                            }
                        }
                    }
                }
                pass.set_bind_group(1, &self.textures[0], &[]);
                unbind();
            }
            if frame.sky {
                draw_sky(&mut pass);
                unbind();
            }
            // Opaque authored decal texels and opaque cutout SurfaceAppearance
            // texels (>= 0.5) contribute scene depth while blending fractional
            // edges directly in Studio's sqrt-encoded scene target.
            if has_cutout {
                pass.set_vertex_buffer(1, scene_buffer.slice(..));
                for r in scene_ranges.iter().filter(|r| r.0 == Pass::Cutout) {
                    pass.set_pipeline(if self.culls_back(r.1 .0) {
                        viewport.decal_depth_culled(device)
                    } else {
                        viewport.decal_depth(device)
                    });
                    draw_uncounted(&mut pass, r.1, r.2..r.3, r.4);
                }
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                for r in &cutout_runs {
                    pass.set_pipeline(if self.culls_back(r.0 .0) {
                        viewport.decal_depth_culled(device)
                    } else {
                        viewport.decal_depth(device)
                    });
                    draw_dynamic_uncounted(&mut pass, r.0, r.1..r.2);
                }
            }
            if !surface_decal_runs.is_empty() || !blend_runs.is_empty() {
                pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                if !surface_decal_runs.is_empty() {
                    pass.set_pipeline(viewport.decal_depth_biased(device, 0));
                    for r in &surface_decal_runs {
                        draw_dynamic_uncounted(&mut pass, r.0, r.1..r.2);
                    }
                }
                for r in &blend_runs {
                    if raw[r.1 as usize..r.2 as usize].iter().any(|part| part.extra[3] == DECAL_TEX_MODE) {
                        pass.set_pipeline(viewport.decal_depth_biased(device, usize::from(self.culls_back(r.0.0))));
                        draw_dynamic_uncounted(&mut pass, r.0, r.1..r.2);
                    }
                }
            }
            surface_decals(&mut pass, &mut calls);
            if !split {
                see_through(&mut pass, &mut calls);
                lines(&mut pass);
            }
            }
        }
        crate::gpu_timing::mark(&mut encoder, "gpu: scene (opaque, terrain, blends)");
        if self.pixel_probe.is_recording() {
            self.pixel_probe.tap_tex(
                &mut encoder,
                crate::pixel_probe::TAP_SCENE,
                &target.hdr,
                target.size,
                crate::pixel_probe::TapFormat::SceneRgb10a2,
                format!("{} draw call(s){}", calls, if split { "" } else { " (incl. transparents)" }),
            );
            if !split {
                self.pixel_probe.copy_shader_probe(&mut encoder);
            }
        }
        drop(r_scope);
        if split {
            // A separate immutable snapshot prevents sampling an active depth attachment.
            if resolve_glass && !(same_depth && target.depth_history.glass) {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("glass depth snapshot"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &target.glass_depth,
                        depth_slice: None, resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } })],
                    depth_stencil_attachment: None, timestamp_writes: None, occlusion_query_set: None, multiview_mask: None,
                });
                pass.set_pipeline(normal_viewport.glass_resolve(device));
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, &target.ssao_bgs[0], &[]);
                pass.draw(0..3, 0..1);
            }
            if snapshot {
                encoder.copy_texture_to_texture(
                    target.hdr.as_image_copy(),
                    target.scene_copy.as_image_copy(),
                    wgpu::Extent3d {
                        width: target.size[0],
                        height: target.size[1],
                        depth_or_array_layers: 1,
                    },
                );
                crate::gpu_timing::mark(&mut encoder, "gpu: split scene copy");
            }
            // The closest water or glass surface clips both later layers
            // and effects. A single pane needs no depth prepass without FX.
            if layered {
                // Opaque depth stays immutable for reflection rays, SSAO,
                // world GUI, and the next frame's static-depth reuse.
                copy_depth(&mut encoder, &target.depth, &target.water_depth);
            }
            let glass_depth = (layered || effects.is_some()) && refract_glass;
            if has_water || glass_depth {
                if has_water {
                    let u = normal_viewport.water.uniforms(&frame.water, target.size, water_travel);
                    queue.write_buffer(&normal_viewport.water.buf, 0, bytemuck::bytes_of(&u));
                }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("water and glass depth"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target.msaa,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &target.water_depth,
                        depth_ops: Some(wgpu::Operations {
                            load: if layered { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(0.0) },
                            store: wgpu::StoreOp::Store,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_bind_group(0, &self.globals_bg, &[]);
                if has_water {
                    pass.set_pipeline(viewport.water_pipeline(device));
                    pass.set_bind_group(2, target.water_bg.as_ref().map(|(_, group)| group), &[]);
                }
                if let Some(bg) = probe_bg.as_ref() {
                    pass.set_bind_group(3, bg, &[]);
                }
                unbind();
                if !water_runs.is_empty() {
                    pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                    for r in &water_runs {
                        draw_scene_dynamic(&mut pass, r.0, r.1..r.2, &mut calls);
                    }
                }
                if has_chunk_water {
                    pass.set_bind_group(1, &self.textures[0], &[]);
                    pass.set_vertex_buffer(1, self.terrain_water_instance_buf.slice(..));
                    for &(_, c) in &visible_water_chunks {
                        roblox_editor_core::bench::perf::draw(
                            roblox_editor_core::bench::perf::SCENE,
                            1,
                            (c.count / 3) as u64,
                        );
                        draw_top::add(0, usize::MAX, (c.count / 3) as u64, 1);
                        pass.set_vertex_buffer(0, c.vbuf.slice(..));
                        pass.draw(0..c.count, 0..1);
                        calls += 1;
                    }
                }
                if glass_depth {
                    unbind();
                    pass.set_bind_group(2, &target.glass_bg, &[]);
                    pass.set_vertex_buffer(1, self.instance_buf.slice(..));
                    for r in blend_runs.iter().take_while(|r| r.1 < glass_end) {
                        let cull = self.culls_back(r.0 .0);
                        pass.set_pipeline(if layered {
                            viewport.layered_glass(device, cull)
                        } else {
                            viewport.glass_surface(device, usize::from(!cull))
                        });
                        draw_scene_dynamic(&mut pass, r.0, r.1..r.2, &mut calls);
                    }
                }
            }
            if has_water {
                crate::gpu_timing::mark(&mut encoder, "gpu: terrain water");
            }
            if let Some(attachment) = gl_layer_depth {
                copy_depth(&mut encoder, &target.water_depth, attachment);
            }
            {
                let mut pass = scene_pass(&mut encoder, "see-through", false, true);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                if let Some(bg) = probe_bg.as_ref() {
                    pass.set_bind_group(3, bg, &[]);
                }
                if frame.wireframe {
                    if let Some((fx, up)) = effects {
                        fx.record_scene(&mut pass, up, 0..fx.scene_slots().count());
                    }
                } else {
                    see_through(&mut pass, &mut calls);
                    lines(&mut pass);
                }
            }
            crate::gpu_timing::mark(&mut encoder, "gpu: water, glass, split see-through");
            if self.pixel_probe.is_recording() {
                self.pixel_probe.tap_tex(
                    &mut encoder,
                    crate::pixel_probe::TAP_SPLIT,
                    &target.hdr,
                    target.size,
                    crate::pixel_probe::TapFormat::SceneRgb10a2,
                    format!(
                        "water={}, glass={}",
                        water_seen || !water_runs.is_empty() || has_chunk_water,
                        has_glass
                    ),
                );
                self.pixel_probe.copy_shader_probe(&mut encoder);
            }
        }
        stats.draw_calls = calls;
        // AO and reflections share this downsample. With AO off, a place
        // requesting reflections still skips all AO and composition passes.
        if run_ao || reflection_view.is_some() {
            // The blur result depends only on depth. The downsample and
            // composition still need this frame's colour, including effects.
            // Downsample depth + encoded scene to half-res RGBA8_UNORM in one MRT pass
            // (matching Studio event 358 without copying the full-res scene buffer).
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ssao depth"),
                    color_attachments: &[
                        Some(wgpu::RenderPassColorAttachment {
                            view: &target.ssao_depth_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::WHITE), store: wgpu::StoreOp::Store },
                        }),
                        Some(wgpu::RenderPassColorAttachment {
                            view: &target.ssao_scene_half_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                        }),
                    ],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(normal_viewport.ssao_down(device));
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, &target.ssao_bgs[0], &[]);
                pass.draw(0..3, 0..1);
            }
        }
        if run_ao {
            let steps: [(&str, &wgpu::RenderPipeline, usize, &wgpu::TextureView, bool); 4] = [
                ("ssao", normal_viewport.ssao_main(device), 1, &target.ssao_views[0], true),
                ("ssao blur across", normal_viewport.ssao_blur_x(device), 2, &target.ssao_views[1], true),
                ("ssao blur down", normal_viewport.ssao_blur_y(device), 3, &target.ssao_views[0], true),
                ("ssao apply", normal_viewport.ssao_apply(device), 4, &target.hdr_view, false),
            ];
            for (label, pipeline, bg, view, clear) in steps.into_iter().skip(if reuse_ao { 3 } else { 0 }) {
                if label == "ssao apply" && (std::env::var_os("ROBLOX_EDITOR_TERRAIN_CAPTURE_NO_AO").is_some() || std::env::var_os("ROBLOX_EDITOR_TERRAIN_CAPTURE_ID").is_some()) { continue; }
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if clear { wgpu::LoadOp::Clear(wgpu::Color::WHITE) } else { wgpu::LoadOp::Load },
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &self.globals_bg, &[]);
                pass.set_bind_group(1, &target.ssao_bgs[bg], &[]);
                pass.draw(0..3, 0..1);
            }
            if self.pixel_probe.is_recording() {
                self.pixel_probe.tap_tex(
                    &mut encoder,
                    crate::pixel_probe::TAP_SSAO,
                    &target.hdr,
                    target.size,
                    crate::pixel_probe::TapFormat::SceneRgb10a2,
                    String::new(),
                );
            }
        }
        let target = self.target.as_mut()?;
        target.reflection = reflection_view.map(|view| (view, globals.reflection[0]));
        let history = &mut target.depth_history;
        if same_depth {
            history.glass |= resolve_glass;
            history.ao |= run_ao;
        } else {
            history.record(depth_key, &static_ranges, resolve_glass, run_ao);
        }
        crate::gpu_timing::mark(&mut encoder, "gpu: ssao");
        // The post chain (PostFx) waits for the world GUIs and effects
        // (`draw_world_gui`): `finish_frame` records it once, after them.
        self.post_due = true;
        self.probe.flush(queue);
        scratch.static_ranges = static_ranges;
        self.cull_scratch = scratch;
        // Prepare ends here: on desktop modern backends with the background
        // render thread active, submit the completed scene immediately so the
        // GPU starts drawing sun shadows, opaque geometry, and SSAO in parallel
        // with the main thread's GUI/FX/post preparation (~1.0–1.5 ms earlier
        // GPU finish at 144 Hz). Mobile/GL/inline keep coalesced `finish`.
        let after = self.clouds[cloud_slot].as_mut().and_then(|c| c.after_submit());
        static HOLD_SUBMIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let hold = *HOLD_SUBMIT.get_or_init(|| std::env::var("ROBLOX_EDITOR_HOLD_SCENE_SUBMIT").ok().as_deref() == Some("1"));
        if !hold && !self.tight && !crate::render_thread::is_inline() && self.caps.backend != wgpu::Backend::Gl {
            crate::render_thread::perform(queue, vec![encoder], after);
        } else {
            crate::render_thread::finish(queue, vec![encoder], after);
        }
        roblox_editor_core::bench::perf::end_frame(svc_t0.elapsed().as_secs_f64(), 0.0);
        stats.triangles = roblox_editor_core::bench::perf::frame().n[roblox_editor_core::bench::perf::SCENE + 1];
        self.stats = stats;
        roblox_editor_core::bench::perf::set_texture_bytes((self.texture_vram_bytes + self.material_bytes()) as u64);
        draw_top::end_frame();
        self.texture_id
    }
}

const BUILTIN_MESHES: usize = 5;

impl Renderer {
    /// Get a mesh slot for this combination of culling and fidelity.
    /// Aliases share the original GPU allocation. Skinned slots belong to
    /// one part and can change culling in place.
    pub fn mesh_cull_slot(&mut self, index: u32, cull_back: bool, fidelity: MeshFidelity) -> u32 {
        let live = self.live_meshes.owner.get(&index).copied();
        let index = live.unwrap_or(index);
        let Some(m) = self.meshes.get_mut(index as usize + BUILTIN_MESHES) else { return index };
        let fidelity = if m.lod_offsets.is_none()
            || (fidelity == MeshFidelity::Automatic && m.high_quality_lods <= 1)
        {
            MeshFidelity::Precise
        } else {
            fidelity
        };
        if m.storage || (fidelity == m.fidelity && m.cull.is_none_or(|c| c == cull_back)) {
            m.cull = Some(cull_back);
            return index;
        }
        let key = (index, cull_back, fidelity);
        if let Some(&a) = self.cull_alias.get(&key) {
            return a;
        }
        let alias = Mesh { cull: Some(cull_back), fidelity, ..m.clone() };
        let a = if live.is_some() {
            self.insert_live_mesh(alias, live)
        } else {
            self.meshes.push(alias);
            (self.meshes.len() - 1 - BUILTIN_MESHES) as u32
        };
        self.cull_alias.insert(key, a);
        a
    }

    /// Whether the mesh at this slot is drawn with back faces culled:
    /// built-in shapes always, loaded meshes when mesh_cull_slot says so.
    fn culls_back(&self, slot: usize) -> bool {
        slot < BUILTIN_MESHES || self.meshes.get(slot).is_some_and(|m| m.cull == Some(true))
    }

    /// Whether the slot's sides are known (built-in shapes, file meshes)
    /// rather than drawn two-sided for an unknown winding (CSG).
    fn culling_known(&self, slot: usize) -> bool {
        culling_known(&self.meshes, slot)
    }
}

/// Whether the mesh in `slot` has known sides (drawn one-sided when see-through).
fn culling_known(meshes: &[Mesh], slot: usize) -> bool {
    slot < BUILTIN_MESHES || meshes.get(slot).is_some_and(|m| m.cull.is_some())
}

/// The depth of each sun cascade's static casters (static cells and solid
/// terrain), kept while they and the cascade stay the same. Each update
/// draws the moving parts and grass separately. The blur reads the nearest
/// depth per texel, so the result is the full redraw's. Studio
/// keeps its cascades too (tiled depth cache); on a low-end laptop
/// Place B redrew 1.3M static caster triangles a frame, Studio's Play drew
/// 60-68k (stats().ShadowsTriangleCount). ROBLOX_EDITOR_SHADOW_CACHE=0: off.
struct SunCache {
    enabled: bool,
    /// Little graphics memory (phones).
    tight: bool,
    max_entries: usize,
    tick: u64,
    drawings: u64,
    /// Cascade 0's key in the last frame it was drawn.
    near_key: Option<u64>,
    slots: [Option<SunCacheSlot>; crate::sun_shadow::CASCADES],
}

struct SunCacheEntry {
    /// Cascade centre the relative `planes` were built around.
    centre: Vec3,
    /// The side planes of the caster box the cached depth was drawn for.
    planes: [glam::Vec4; 4],
    view: wgpu::TextureView,
    static_h_bg: wgpu::BindGroup,
    key: Option<u64>,
    /// Still instances in this tile's caster ranges, including skinned ranges.
    still_casters: usize,
    /// Counts the drawings of all entries: the same number, the same depth.
    drawing: u64,
    last_used: u64,
    skinned_ranges: Vec<((usize, usize), u32, u32)>,
    skinned_cutout_ranges: Vec<((usize, usize), u32, u32)>,
}

struct SunCacheSlot {
    side: u32,
    entries: Vec<SunCacheEntry>,
}

#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
impl Drop for SunCacheEntry {
    fn drop(&mut self) {
        self.view.texture().destroy();
    }
}

impl SunCache {
    fn on() -> bool {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var("ROBLOX_EDITOR_SHADOW_CACHE").ok().as_deref() != Some("0"))
    }

    /// Skip the extra depth texture for the near map on low-memory devices.
    fn enabled_for(&self, ci: usize) -> bool {
        self.enabled && (ci > 0 || !self.tight)
    }

    /// Wait until two draws agree on a projection and static caster list.
    fn near_rests(&mut self, key: u64) -> bool {
        self.near_key.replace(key) == Some(key)
    }

    fn clear(&mut self) {
        for slot in &mut self.slots {
            *slot = None;
        }
    }

    fn new(device: &wgpu::Device, tight: bool) -> Self {
        let info = device.adapter_info();
        // Depth maps are only rendered and sampled. WebGL needs no depth
        // copies, and each cached cascade costs one texture per entry.
        let enabled = Self::on() && !crate::gpu_caps::is_powervr_rogue_gpu(&info.name);
        let max_entries = if cfg!(any(target_arch = "wasm32", target_os = "ios", target_os = "android")) || tight {
            1
        } else {
            4
        };
        SunCache {
            enabled,
            tight: tight || cfg!(any(target_os = "ios", target_os = "android")),
            max_entries,
            tick: 0,
            drawings: 0,
            near_key: None,
            slots: std::array::from_fn(|_| None),
        }
    }

    /// Drops the cached cascades that one of these changed casters reaches.
    fn invalidate(&mut self, spheres: &[(Vec3, f32)]) {
        if spheres.is_empty() {
            return;
        }
        for slot in self.slots.iter_mut().flatten() {
            for entry in &mut slot.entries {
                if entry.key.is_some()
                    && spheres.iter().any(|(c, r)| {
                        let rel = *c - entry.centre;
                        entry.planes.iter().all(|p| p.truncate().dot(rel) + p.w >= -r)
                    })
                {
                    entry.key = None;
                }
            }
        }
    }

    /// Returns the matching cached entry index for `(ci, side, key)` if present,
    /// updating its LRU timestamp.
    fn lookup(&mut self, ci: usize, side: u32, key: u64) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let slot = self.slots[ci].as_mut().filter(|s| s.side == side)?;
        let idx = slot.entries.iter().position(|e| e.key == Some(key))?;
        self.tick = self.tick.wrapping_add(1);
        slot.entries[idx].last_used = self.tick;
        Some(idx)
    }

    fn entry_mut(&mut self, ci: usize, idx: usize) -> Option<&mut SunCacheEntry> {
        self.slots[ci].as_mut()?.entries.get_mut(idx)
    }

    fn alloc_entry(
        device: &wgpu::Device,
        sun: &crate::sun_shadow::SunShadows,
        side: u32,
        tick: u64,
    ) -> Option<SunCacheEntry> {
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let val_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sun cascade cache"),
            size: wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let static_h_bg = sun.bind_depth(device, &view);
        let val_err = crate::gpu_caps::pop_error_scope(val_scope);
        let oom_err = crate::gpu_caps::pop_error_scope(oom_scope);
        if let Some(err) = oom_err {
            crate::gpu_health::mark_oom("sun cascade cache", &err.to_string());
            return None;
        }
        if let Some(err) = val_err {
            log::warn!(target: "roblox_editor::gpu", "sun cascade cache allocation failed ({side}x{side}): {err}");
            return None;
        }
        Some(SunCacheEntry {
            centre: Vec3::ZERO,
            planes: [glam::Vec4::ZERO; 4],
            view,
            static_h_bg,
            key: None,
            drawing: 0,
            still_casters: 0,
            last_used: tick,
            skinned_ranges: Vec::new(),
            skinned_cutout_ranges: Vec::new(),
        })
    }

    /// Acquires a free or LRU-evicted entry sized for the current cascade.
    fn acquire(
        &mut self,
        device: &wgpu::Device,
        sun: &crate::sun_shadow::SunShadows,
        ci: usize,
        side: u32,
    ) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        if self.slots[ci].as_ref().is_none_or(|s| s.side != side) {
            self.slots[ci] = Some(SunCacheSlot {
                side,
                entries: Vec::with_capacity(self.max_entries),
            });
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let max_entries = if ci == 0 || crate::gpu_health::oom_seen() { 1 } else { self.max_entries };
        let slot = self.slots[ci].as_mut()?;
        // Prefer an already-invalidated entry first.
        if let Some(idx) = slot.entries.iter().position(|e| e.key.is_none()) {
            slot.entries[idx].last_used = tick;
            return Some(idx);
        }
        // Grow up to `max_entries` before evicting live entries.
        if slot.entries.len() < max_entries {
            if let Some(entry) = Self::alloc_entry(device, sun, side, tick) {
                let idx = slot.entries.len();
                slot.entries.push(entry);
                return Some(idx);
            }
        }
        // Evict the least-recently-used entry.
        let lru = slot
            .entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.last_used)
            .map(|(i, _)| i)?;
        slot.entries[lru].last_used = tick;
        Some(lru)
    }
}

/// ROBLOX_EDITOR_DRAW_TOP=N: every N frames, print the meshes with the most
/// triangles drawn per frame, per pass (a measurement switch).
mod draw_top {
    use std::cell::RefCell;
    use std::collections::HashMap;
    thread_local! {
        static ACC: RefCell<(u32, HashMap<(u8, usize), (u64, u64, u64)>)> = RefCell::new((0, HashMap::new()));
    }
    pub fn every() -> Option<u32> {
        static N: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
        *N.get_or_init(|| std::env::var("ROBLOX_EDITOR_DRAW_TOP").ok().and_then(|v| v.parse().ok()))
    }
    /// pass 0 scene, 1 + i sun cascade i; `tris` per instance.
    pub fn add(pass: u8, slot: usize, tris: u64, instances: u64) {
        if every().is_none() {
            return;
        }
        ACC.with(|a| {
            let mut a = a.borrow_mut();
            let e = a.1.entry((pass, slot)).or_default();
            e.0 += tris * instances;
            e.1 += instances;
            e.2 = tris;
        });
    }
    pub fn end_frame() {
        let Some(n) = every() else { return };
        ACC.with(|a| {
            let mut a = a.borrow_mut();
            a.0 += 1;
            if a.0 < n {
                return;
            }
            let frames = a.0 as f64;
            for pass in [0u8, 1, 2, 3, 4] {
                let mut v: Vec<_> = a.1.iter().filter(|e| e.0 .0 == pass).map(|(k, e)| (k.1, *e)).collect();
                let total: u64 = v.iter().map(|e| e.1 .0).sum();
                v.sort_by_key(|e| std::cmp::Reverse(e.1 .0));
                eprintln!("DRAWTOP pass={} ktris/frame={:.0} meshes={}", ["scene", "cascade0", "cascade1", "cascade2", "cascade3"][pass as usize], total as f64 / frames / 1e3, v.len());
                for (slot, (t, i, per)) in v.iter().take(15) {
                    eprintln!("DRAWTOP   slot {slot:6} tris/inst {per:7} inst/frame {:8.1} ktris/frame {:8.1}", *i as f64 / frames, *t as f64 / frames / 1e3);
                }
            }
            a.0 = 0;
            a.1.clear();
        });
    }
}

fn mesh_slot(p: &PartDraw) -> usize {
    match p.custom_mesh {
        Some(i) => BUILTIN_MESHES + i as usize,
        None => p.mesh as usize,
    }
}

impl Renderer {
    /// Uploads a triangle list (positions in the unit box, normals scaled to
    /// match) and returns its index for [`PartDraw::custom_mesh`].
    pub fn add_mesh(
        &mut self,
        device: &wgpu::Device,
        positions: &[Vec3],
        normals: &[Vec3],
        uvs: &[glam::Vec2],
    ) -> u32 {
        self.add_mesh_colored(device, positions, normals, uvs, &[])
    }

    /// `add_mesh` with per-vertex colours (sRGB 0..1, alpha 1), or none.
    pub fn add_mesh_colored(
        &mut self,
        device: &wgpu::Device,
        positions: &[Vec3],
        normals: &[Vec3],
        uvs: &[glam::Vec2],
        colors: &[glam::Vec4],
    ) -> u32 {
        self.add_mesh_projected(device, positions, normals, uvs, colors, &[])
    }

    pub fn add_mesh_projected(
        &mut self, device: &wgpu::Device, positions: &[Vec3], normals: &[Vec3],
        uvs: &[glam::Vec2], colors: &[glam::Vec4], planes: &[glam::Vec4],
    ) -> u32 {
        let verts = roblox_editor_core::vertex::corners(positions, normals, uvs, colors, planes);
        self.add_corners_pooled(device, &verts)
    }

    /// Uploads a mesh laid out on the asset workers (`vertex::Prepared`),
    /// all its levels together: the ordinary draw and collision-independent
    /// tools use the first range; scene batches may choose another range.
    pub fn add_mesh_prepared(&mut self, device: &wgpu::Device, p: &roblox_editor_core::vertex::Prepared) -> u32 {
        let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let mesh = Mesh::upload_prepared(&mut self.pool, device, "loaded mesh", p, usage)
            .unwrap_or_else(|| Mesh::upload_pooled(&mut self.pool, device, "loaded mesh", &p.corner_list(), usage, None));
        let mesh = if let Some(err) = crate::gpu_caps::pop_error_scope(oom_scope) {
            crate::gpu_health::mark_oom("loaded mesh", &err.to_string());
            self.meshes[0].clone()
        } else {
            mesh
        };
        self.meshes.push(mesh);
        let index = (self.meshes.len() - 1 - BUILTIN_MESHES) as u32;
        if let [0, first_end, _, ..] = p.lods.face_offsets.as_slice() {
            let mesh = &mut self.meshes[index as usize + BUILTIN_MESHES];
            if mesh.count as usize == p.count {
                mesh.count = first_end * 3;
                mesh.high_quality_lods = p.lods.high_quality_count.max(1);
                mesh.lod_offsets = Some(p.lods.face_offsets.iter().map(|offset| offset * 3).collect());
                mesh.bounds = p.lod0_bounds;
            } else {
                // The combined geometry may exceed the device buffer limit
                // even when LOD0 fits. Keep the full-detail draw available.
                let end = (*first_end as usize * 3).min(p.count);
                let retry = self.add_corners_pooled(device, &p.corner_list()[..end]);
                let full = self.meshes.pop().expect("LOD0 upload creates a mesh slot");
                debug_assert_eq!(retry, index + 1);
                self.meshes[index as usize + BUILTIN_MESHES] = full;
            }
        }
        index
    }

    /// A corner list into the pool, as a new loaded mesh.
    fn add_corners_pooled(&mut self, device: &wgpu::Device, verts: &[Vertex]) -> u32 {
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let mesh = Mesh::upload_pooled(&mut self.pool, device, "loaded mesh", verts, wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST, None);
        let mesh = if let Some(err) = crate::gpu_caps::pop_error_scope(oom_scope) {
            crate::gpu_health::mark_oom("loaded mesh", &err.to_string());
            self.meshes[0].clone()
        } else {
            mesh
        };
        self.meshes.push(mesh);
        (self.meshes.len() - 1 - BUILTIN_MESHES) as u32
    }

    /// A slot for the skinning pass to write: the mesh at rest, laid out as `src`.
    fn add_skin_slot(&mut self, device: &wgpu::Device, base: &crate::skin::Base, src: &crate::skin_gpu::Source) -> u32 {
        let corners = roblox_editor_core::vertex::corners(&base.positions, &base.normals, &base.uvs, &base.colors, &[]);
        let count = corners.len() as u32;
        let verts = src.vertices_of(corners);
        let bytes = std::mem::size_of_val(verts.as_slice()) as u64;
        self.skin.bytes += bytes;
        roblox_editor_core::bench::add("skin_upload_bytes", 0.0, bytes);
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("loaded mesh"),
            contents: bytemuck::cast_slice(&verts),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::STORAGE,
        });
        let (ibuf, remap) = src.share.as_ref().map(|s| (s.ibuf.clone(), s.index.clone())).unzip();
        let mesh = Mesh { vbuf, base_vertex: 0, first_index: 0, bind_key: fresh_bind_key(), _pool_range: None, count, lod_offsets: None, high_quality_lods: 1, fidelity: MeshFidelity::Precise, ibuf, remap, pose_plan: None, pose: 0, bounds: None, cull: None, storage: true, occluder: None };
        let mesh = if let Some(err) = crate::gpu_caps::pop_error_scope(oom_scope) {
            crate::gpu_health::mark_oom("loaded mesh", &err.to_string());
            self.meshes[0].clone()
        } else {
            mesh
        };
        if let Some(reused) = self.free_skin_slots.pop() {
            let slot = reused as usize + BUILTIN_MESHES;
            if slot < self.meshes.len() {
                self.meshes[slot] = mesh;
                return reused;
            }
        }
        self.meshes.push(mesh);
        (self.meshes.len() - 1 - BUILTIN_MESHES) as u32
    }

    /// Uploads ready-made vertices (an EditableMesh's live copy,
    /// runtime/editable.rs) and returns the index for `custom_mesh`.
    pub fn add_mesh_vertices(&mut self, device: &wgpu::Device, verts: &[Vertex]) -> u32 {
        let oom_scope = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("live mesh"),
            contents: bytemuck::cast_slice(verts),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let mesh = if let Some(err) = crate::gpu_caps::pop_error_scope(oom_scope) {
            crate::gpu_health::mark_oom("live mesh", &err.to_string());
            self.meshes[0].clone()
        } else {
            Mesh { vbuf, base_vertex: 0, first_index: 0, bind_key: fresh_bind_key(), _pool_range: None, count: verts.len() as u32, lod_offsets: None, high_quality_lods: 1, fidelity: MeshFidelity::Precise, ibuf: None, remap: None, pose_plan: None, pose: 0, bounds: roblox_editor_core::vertex::bounds_of(verts.iter().map(|v| v.pos)), cull: None, storage: false, occluder: None }
        };
        self.insert_live_mesh(mesh, None)
    }

    /// Patch all changed ranges of a live triangle list. Validate before
    /// writing so a stale layout can be reloaded without a partial update.
    pub fn write_mesh_vertices(
        &mut self,
        queue: &wgpu::Queue,
        index: u32,
        runs: &[(u32, impl AsRef<[Vertex]>)],
    ) -> bool {
        // Write through the original even for a culling alias. A recycled
        // slot or failed allocation must never overwrite the built-in block.
        let Some(&index) = self.live_meshes.owner.get(&index) else { return false };
        let Some(slot) = (index as usize).checked_add(BUILTIN_MESHES) else { return false };
        let block = self.meshes[0].bind_key;
        let Some(m) = self.meshes.get_mut(slot) else { return false };
        if m.bind_key == block {
            return false;
        }
        let runs = runs.iter().map(|(first, verts)| (*first, verts.as_ref()));
        if m.storage || m.ibuf.is_some()
            || runs.clone().any(|(first, v)| first > m.count || v.len() > (m.count - first) as usize)
        {
            return false;
        }
        let mut runs = runs.filter(|(_, v)| !v.is_empty()).peekable();
        if runs.peek().is_none() {
            return true;
        }
        self.pool.flush();
        self.mesh_gen = self.mesh_gen.wrapping_add(1);
        for (first, verts) in runs {
            let offset = (m.base_vertex as u64 + first as u64) * std::mem::size_of::<Vertex>() as u64;
            queue.write_buffer(&m.vbuf, offset, bytemuck::cast_slice(verts));
            roblox_editor_core::bench::add("live_mesh_bytes", 0.0, std::mem::size_of_val(verts) as u64);
            m.bounds = verts.iter().fold(m.bounds, |b, v| {
                let p = Vec3::from(v.pos);
                Some(b.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))))
            });
        }
        // Live lists have no LODs. The opposite culling mode can have
        // its own slot sharing this buffer, bounds and shadow pose.
        let bounds = m.bounds;
        let alias = m.cull.and_then(|back| self.cull_alias.get(&(index, !back, MeshFidelity::Precise)).copied());
        self.note_pose(index);
        if let Some(alias) = alias {
            self.meshes[alias as usize + BUILTIN_MESHES].bounds = bounds;
            self.note_pose(alias);
        }
        true
    }

    /// Rewrites loaded mesh `index` whole from these arrays (the same
    /// layout `add_mesh_projected` builds), in place. A skinning slot gets
    /// its rest pose here and is queued for the compute pass again with the
    /// palette it already holds. False when the sizes differ.
    #[allow(clippy::too_many_arguments)]
    pub fn rewrite_mesh(
        &mut self, queue: &wgpu::Queue, index: u32, positions: &[Vec3], normals: &[Vec3],
        uvs: &[glam::Vec2], colors: &[glam::Vec4], projection: [f32; 4],
    ) -> bool {
        self.pool.flush();
        self.mesh_gen += 1;
        let Some(m) = self.meshes.get(index as usize + BUILTIN_MESHES) else { return false };
        if m.corners() as usize != positions.len() || normals.len() != positions.len() {
            return false;
        }
        let projection = if m.storage { [0.0; 4] } else { projection };
        let tangents = roblox_editor_core::vertex::tangents(positions, normals, uvs);
        let verts: Vec<Vertex> = positions
            .iter()
            .zip(normals)
            .enumerate()
            .map(|(i, (p, n))| Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                projection,
                uv: uvs.get(i).map(|u| u.to_array()).unwrap_or([0.0, 0.0]),
                color: colors.get(i).map(|c| c.to_array()).unwrap_or([0.0; 4]),
                tangent: tangents.get(i).copied().unwrap_or([0; 4]),
            })
            .collect();
        let Some(verts) = m.contents(&verts) else {
            // (the next pose lays the slot out anew)
            self.skin.part_corners_of(index);
            return false;
        };
        queue.write_buffer(&m.vbuf, m.base_vertex as u64 * std::mem::size_of::<Vertex>() as u64, bytemuck::cast_slice(&verts));
        roblox_editor_core::bench::add("live_mesh_bytes", 0.0, (verts.len() * std::mem::size_of::<Vertex>()) as u64);
        let storage = m.storage;
        // (every vertex is new: the box is theirs)
        let bounds = verts.iter().fold(None, |b: Option<(Vec3, Vec3)>, v| {
            let p = Vec3::from(v.pos);
            Some(b.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))))
        });
        if let Some(m) = self.meshes.get_mut(index as usize + BUILTIN_MESHES) {
            m.bounds = bounds;
        }
        if storage {
            self.skin.again(index);
        }
        self.note_pose(index);
        true
    }

    /// The shadow casters that Bones or scripts reposed this frame while their part
    /// stood still, as spheres. The part is a static instance, so nothing
    /// else tells the shadow maps that its vertices moved.
    fn reposed_still_casters(&self) -> Vec<(Vec3, f32)> {
        if self.reposed.is_empty() {
            return Vec::new();
        }
        self.st
            .batches
            .iter()
            .filter(|b| matches!(b.pass, Pass::Opaque | Pass::Cutout) && self.reposed.contains(&b.key.0))
            .flat_map(|b| b.start as usize..(b.start + b.count) as usize)
            .filter(|&i| self.st.raw[i].size[0] > 0.0 && may_cast(&self.st.raw[i]))
            .map(|i| {
                let (centre, radius) = raw_sphere(&self.st.raw[i], self.st.radii[i]);
                (centre, radius * 1.01)
            })
            .collect()
    }

    /// Loaded mesh `index` has new corners: its shadows are due again, and a
    /// pose that left its part's box is remembered.
    fn note_pose(&mut self, index: u32) {
        let slot = index as usize + BUILTIN_MESHES;
        let Some(m) = self.meshes.get_mut(slot) else { return };
        self.pose_count += 1;
        m.pose = self.pose_count;
        self.reposed.insert(slot);
        if corners_box(&self.meshes, &self.skin, slot).is_some_and(leaves_box) && self.left_box.insert(slot) {
            self.left_count += 1;
        }
    }

    /// Takes the parts whose pose left their box out of the still batches.
    fn free_posed_stills(&mut self) {
        let now = (self.static_gen, self.left_count);
        if self.freed_at == now {
            return;
        }
        self.freed_at = now;
        if self.left_box.is_empty() {
            return;
        }
        let posed = |b: &&Batch| self.left_box.contains(&b.key.0);
        let cells: std::collections::BTreeSet<u32> = self.st.batches.iter().filter(posed).map(|b| b.cell).collect();
        let still: Vec<Ref> = cells.iter().flat_map(|cell| self.st.members(*cell)).collect();
        for r in still {
            let Some(item) = self.items.get_mut(&r) else { continue };
            if !matches!(item.state, ItemState::Static(_)) || !item.draws.iter().any(|d| self.left_box.contains(&mesh_slot(d))) {
                continue;
            }
            self.st.hide(item);
            self.st.leave(r, item);
            item.state = ItemState::Dynamic;
            item.moved = roblox_editor_core::sim_clock::scenery_now();
            self.per_frame.insert(r);
            self.items_generation = self.items_generation.wrapping_add(1);
        }
    }

    /// Whether GPU compute skinning is supported on this device.
    pub fn can_skin_gpu(&self) -> bool {
        self.skin.is_available()
    }

    /// A skinned part's mesh slot deformed on the GPU (skin_gpu.rs): the
    /// slot `index` when it is one laid out for this mesh, else a new one
    /// holding the mesh at rest (uvs, colours); then this frame's palette is
    /// queued for the compute pass. Returns the index to draw with.
    pub fn skin_mesh(
        &mut self, device: &wgpu::Device, index: Option<u32>,
        req: &crate::skin_gpu::Request,
    ) -> u32 {
        let src = self.skin.source(device, req.key, req.base);
        let idx = match index {
            Some(i) if self.skin.holds(i, &src) => i,
            _ => {
                if let Some(i) = index {
                    self.free_skin_slot(i);
                }
                self.add_skin_slot(device, req.base, &src)
            }
        };
        let m = &self.meshes[idx as usize + BUILTIN_MESHES];
        // (else it didn't fit the GPU's memory)
        if m.storage {
            self.skin.queue(idx, &m.vbuf, src, req);
        }
        self.note_pose(idx);
        idx
    }

    /// Releases a per-part skinned mesh slot when its part is destroyed or
    /// cleared: drops its `SkinGpu` compute job, explicitly destroys its
    /// unpooled WebGPU vertex buffer on `wasm32`, and returns the slot index
    /// to `free_skin_slots` for reuse.
    pub fn free_skin_slot(&mut self, slot: u32) {
        self.skin.drop_slot(slot);
        self.left_box.remove(&(slot as usize + BUILTIN_MESHES));
        let idx = slot as usize + BUILTIN_MESHES;
        if idx >= self.meshes.len() {
            return;
        }
        let fallback = self.meshes[0].clone();
        let old = std::mem::replace(&mut self.meshes[idx], fallback);
        if old._pool_range.is_none() && old.bind_key != self.meshes[0].bind_key {
            #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
            {
                old.vbuf.destroy();
                // (a skinning slot's index belongs to its mesh)
                if let Some(ib) = old.ibuf.as_ref().filter(|_| !old.storage) {
                    ib.destroy();
                }
            }
        }
        if !self.free_skin_slots.contains(&slot) {
            self.free_skin_slots.push(slot);
        }
    }

    /// GPU bytes written for skinning since the last call (bench).
    pub fn take_skin_bytes(&mut self) -> u64 {
        self.skin.take_bytes()
    }

    /// Writes a skinned mesh's pose where the GPU can't skin: `set_mesh` of
    /// `skin::deform`, without comparing all corners again for every pose.
    pub fn pose_mesh(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue, index: Option<u32>,
        base: &std::sync::Arc<crate::skin::Base>, palette: &[Xform], scale: Vec3, origin: Vec3, colors: bool,
    ) -> u32 {
        if let Some(i) = index {
            if let Some(m) = self.meshes.get_mut(i as usize + BUILTIN_MESHES).filter(|m| m.count > 0 && m.corners() as usize == base.positions.len()) {
                let current = |plan: &std::sync::Arc<std::sync::Mutex<crate::skin_cpu::PosePlan>>| plan.lock().unwrap_or_else(|e| e.into_inner()).is_for(base, colors);
                if !m.pose_plan.as_ref().is_some_and(current) {
                    m.pose_plan = crate::skin_cpu::PosePlan::new(base, colors, m.remap.as_deref()).map(|p| std::sync::Arc::new(p.into()));
                }
                if let Some(plan) = &m.pose_plan {
                    let mut plan = plan.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((verts, bounds)) = plan.posed(palette, scale, origin) {
                        self.mesh_gen += 1;
                        m.bounds = bounds;
                        self.pool.flush();
                        queue.write_buffer(&m.vbuf, m.base_vertex as u64 * std::mem::size_of::<Vertex>() as u64, bytemuck::cast_slice(verts));
                        drop(plan);
                        self.note_pose(i);
                        return i;
                    }
                }
            }
        }
        let (positions, normals) = crate::skin::deform(base, palette, scale, origin);
        let colors: &[glam::Vec4] = if colors { &base.colors } else { &[] };
        self.set_mesh(device, queue, index, &positions, &normals, &base.uvs, colors)
    }

    /// Rewrites a loaded mesh's vertices in place (skinned parts re-upload
    /// their deformed copy, skin.rs), or adds a new mesh when `index` is
    /// None or its size differs. Returns the index to draw with.
    pub fn set_mesh(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue, index: Option<u32>,
        positions: &[Vec3], normals: &[Vec3], uvs: &[glam::Vec2], colors: &[glam::Vec4],
    ) -> u32 {
        self.pool.flush();
        self.mesh_gen += 1;
        let slot = index.map(|i| i as usize + BUILTIN_MESHES);
        match (index, slot.and_then(|s| self.meshes.get_mut(s))) {
            (Some(i), Some(m)) if m.count == 0 || m.corners() as usize == positions.len() => {
                let verts: Vec<Vertex> = positions
                    .iter()
                    .zip(normals)
                    .enumerate()
                    .map(|(i, (p, n))| Vertex {
                        pos: p.to_array(),
                        normal: n.to_array(),
                        projection: [0.0; 4],
                        uv: uvs.get(i).map(|u| u.to_array()).unwrap_or([0.0, 0.0]),
                        color: colors.get(i).map(|c| c.to_array()).unwrap_or([0.0; 4]),
                        // (a pose deformed on the CPU, written every frame:
                        // no tangents, the shader derives the frame)
                        tangent: [0; 4],
                    })
                    .collect();
                if m.count == 0 {
                    // A new pose can share enough corners to fit. Keep the
                    // same slot even when the upload still exceeds the limit.
                    if !verts.is_empty() {
                        let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
                        if let Some(mesh) = Mesh::try_upload(device, "loaded mesh", &verts, usage, m.cull) {
                            *m = mesh;
                            self.note_pose(i);
                        }
                    }
                    return i;
                }
                let bounds = roblox_editor_core::vertex::bounds_of(verts.iter().map(|v| v.pos));
                match m.contents(&verts) {
                    Some(verts) => {
                        m.bounds = bounds;
                        queue.write_buffer(&m.vbuf, m.base_vertex as u64 * std::mem::size_of::<Vertex>() as u64, bytemuck::cast_slice(&verts));
                        self.note_pose(i);
                        i
                    }
                    None => self.add_posed(device, positions, normals, uvs, colors),
                }
            }
            _ => self.add_posed(device, positions, normals, uvs, colors),
        }
    }

    /// `add_mesh_colored` for corners that already are in a pose.
    fn add_posed(
        &mut self, device: &wgpu::Device, positions: &[Vec3], normals: &[Vec3], uvs: &[glam::Vec2], colors: &[glam::Vec4],
    ) -> u32 {
        let index = self.add_mesh_colored(device, positions, normals, uvs, colors);
        self.note_pose(index);
        index
    }
}

/// Sort / batch key: mesh slot, then texture.
fn draw_key(p: &PartDraw) -> (usize, usize) {
    (
        mesh_slot(p),
        if p.tex_mode == TexMode::None {
            0
        } else {
            p.texture.unwrap_or(0) as usize
        },
    )
}

const DECAL_TEX_MODE: f32 = 2.0;
const CUTOUT_TEX_MODE: f32 = 4.0;

fn tex_mode(p: &PartDraw) -> f32 {
    match (p.tex_mode, p.texture) {
        (_, None) | (TexMode::None, _) => 0.0,
        (TexMode::Over, Some(_)) => 1.0,
        (TexMode::Decal, Some(_)) => DECAL_TEX_MODE,
        (TexMode::Opaque, Some(_)) => 3.0,
        (TexMode::Cutout, Some(_)) => CUTOUT_TEX_MODE,
        (TexMode::OpaqueTinted, Some(_)) => 5.0,
        (TexMode::TintMask, Some(_)) => 6.0,
        (TexMode::Solid, Some(_)) => 7.0,
    }
}

// Studio 0.750: apply phase after scaling the union UV.
// Reuse the duplicate scale slot to retain the projection tag.
fn material_transform(uvt: [f32; 4], union: bool, [du, dv]: [f32; 2]) -> [f32; 4] {
    if union {
        [uvt[0], du, dv, uvt[3]]
    } else {
        [uvt[0], uvt[1], du, dv]
    }
}

impl Renderer {
    /// Adds or updates one part's draws. Parts that keep changing place move
    /// to the per-frame list; colour-only changes update the static slot.
    pub fn set_item(&mut self, r: Ref, mut draws: Vec<PartDraw>) {
        self.items_generation = self.items_generation.wrapping_add(1);
        // (kept while the item lives: a part that moves takes its ground along)
        let mut ground = self.items.get(&r).and_then(|item| item.ground);
        for d in &mut draws {
            // Union UVs are either regenerated in studs (-1) or authored (-3).
            // MeshPart projection (-2) and explicit textures have separate UVs.
            let union = d.custom_mesh.is_some() && matches!(d.uvt[3], -1.0 | -3.0);
            if d.mat_layer >= 0 && (d.custom_mesh.is_none() || union) && d.tex_mode == TexMode::None {
                // Studio returns no offset for a MaterialVariant.
                let variant = self.materials.cpu.get(d.mat_layer as usize)
                    .is_some_and(|m| roblox_editor_core::texture_pack::is_variant_pack(m.pack));
                let off = if variant {
                    [0.0; 2]
                } else {
                    let id = *ground.get_or_insert(d.ground);
                    crate::matpack::uv_offset(d.size, d.material_id, id)
                };
                d.uvt = material_transform(d.uvt, union, off);
            }
        }
        if let Some(layer) = self.vf.layer_of.get(&r).copied() {
            // A ViewportFrame's part: drawn by its frame's pass only.
            let bias = bias_of(&draws);
            self.vf.touch(layer);
            self.vf.prepare(layer, r, &draws, bias);
            self.items.insert(r, Item { draws, bias, state: ItemState::Dynamic, moved: roblox_editor_core::sim_clock::scenery_now(), cell: NO_CELL, ground });
            return;
        }
        let Renderer {
            items,
            st,
            per_frame,
            dyn_occluders,
            dynamic_caster_dirty,
            moved_at,
            ..
        } = self;
        let now = *moved_at.get_or_insert_with(roblox_editor_core::sim_clock::scenery_now);
        let push_caster_spheres = |dst: &mut Vec<(Vec3, f32)>, list: &[PartDraw]| {
            for d in list {
                if d.cast_shadow && shows(d) && pass_of(d).is_some() {
                    dst.push((d.xf.pos, radius_of(d)));
                }
            }
        };
        let has_dyn_occ = draws.iter().any(|d| {
            shows(d)
                && pass_of(d) == Some(Pass::Opaque)
                && d.alpha >= 0.999
                && d.size.max_element() >= 5.0
                && d.size.min_element() >= 0.4
        });
        let static_ok = draws.iter().all(|d| !shows(d) || pass_of(d).is_some());
        let Some(item) = items.get_mut(&r) else {
            push_caster_spheres(dynamic_caster_dirty, &draws);
            let bias = bias_of(&draws);
            let item = items.entry(r).or_insert(Item {
                draws,
                bias,
                state: ItemState::Pending,
                moved: now,
                cell: NO_CELL,
                ground,
            });
            // (its cell settles from its first waiting part: a game that
            // spawns something every few frames would otherwise never settle)
            st.join(r, item);
            per_frame.insert(r);
            if has_dyn_occ {
                dyn_occluders.insert(r);
            }
            return;
        };
        let same_bounds = item.draws.len() == draws.len()
            && item.draws.iter().zip(&draws).all(|(a, b)| keeps_static_pose(a, &b.xf) && a.size == b.size);
        let same_place = same_bounds
            && item.draws.iter().zip(&draws).all(|(a, b)| {
                pass_of(a) == pass_of(b) && draw_key(a) == draw_key(b) && shows(a) == shows(b)
            });
        if !same_place {
            push_caster_spheres(dynamic_caster_dirty, &item.draws);
            push_caster_spheres(dynamic_caster_dirty, &draws);
        }
        item.draws = draws;
        item.ground = ground;
        update_item_slots(r, item, st, per_frame, same_place, same_bounds, static_ok, now);
        if matches!(item.state, ItemState::Static(_)) || !has_dyn_occ {
            dyn_occluders.remove(&r);
        } else {
            dyn_occluders.insert(r);
        }
    }

    /// Apply the host transform to draws whose geometry and materials are
    /// already resolved.
    pub fn move_item(&mut self, r: Ref, old: Xform, new: Xform) -> bool {
        self.items_generation = self.items_generation.wrapping_add(1);
        let inv = old.rot.transpose();
        let transform = |xf: Xform| Xform {
            pos: new.pos + new.rot * (inv * (xf.pos - old.pos)),
            rot: new.rot * (inv * xf.rot),
        };
        if self.vf.layer_of.contains_key(&r) {
            let Some(draws) = self.item_draws(r) else {
                return false;
            };
            let draws = draws
                .iter()
                .map(|d| PartDraw { xf: transform(d.xf), ..*d })
                .collect();
            self.set_item(r, draws);
            return true;
        }

        let Some(item) = self.items.get_mut(&r) else {
            return false;
        };
        let mut same_place = true;
        for draw in &mut item.draws {
            let xf = transform(draw.xf);
            let moved_draw = !keeps_static_pose(draw, &xf);
            if moved_draw && draw.cast_shadow && shows(draw) && pass_of(draw).is_some() {
                let rad = radius_of(draw);
                self.dynamic_caster_dirty.push((draw.xf.pos, rad));
                self.dynamic_caster_dirty.push((xf.pos, rad));
            }
            same_place &= !moved_draw;
            draw.xf = xf;
        }
        let now = *self.moved_at.get_or_insert_with(roblox_editor_core::sim_clock::scenery_now);
        update_item_slots(r, item, &mut self.st, &mut self.per_frame, same_place, same_place, true, now);
        if !matches!(item.state, ItemState::Static(_))
            && item.draws.iter().any(|d| {
                shows(d)
                    && pass_of(d) == Some(Pass::Opaque)
                    && d.alpha >= 0.999
                    && d.size.max_element() >= 5.0
                    && d.size.min_element() >= 0.4
            })
        {
            self.dyn_occluders.insert(r);
        }
        true
    }

    /// Dynamic parts that stopped changing go back to Pending, so their
    /// cell's next build batches them again (a part moved once by a script,
    /// or whose mesh finished loading, is not per-frame for the session).
    fn requeue_quiet(&mut self) {
        self.moved_at = None;
        if self.last_quiet_scan.elapsed().as_secs_f32() < 1.0 {
            return;
        }
        self.last_quiet_scan = Instant::now();
        if std::env::var_os("ROBLOX_EDITOR_ITEMS_DIAG").is_some() {
            let (mut dynamic, mut pending, mut recent, mut blend) = (0, 0, 0, 0);
            for r in &self.per_frame {
                let Some(item) = self.items.get(r) else { continue };
                match item.state {
                    ItemState::Dynamic => dynamic += 1,
                    ItemState::Pending => pending += 1,
                    _ => {}
                }
                if roblox_editor_core::sim_clock::scenery_since(item.moved).as_secs_f32() < roblox_editor_core::mech::DYNAMIC_SETTLE_S {
                    recent += 1;
                }
                if !item.draws.iter().all(|d| !shows(d) || pass_of(d).is_some()) {
                    blend += 1;
                }
            }
            eprintln!("ITEMS per_frame={} dynamic={dynamic} pending={pending} moved_recently={recent} not_static_ok={blend} draws={}", self.per_frame.len(),
                self.per_frame.iter().filter_map(|r| self.items.get(r)).map(|i| i.draws.len()).sum::<usize>());
        }
        for r in &self.per_frame {
            let Some(item) = self.items.get_mut(r) else { continue };
            if item.state == ItemState::Dynamic
                && roblox_editor_core::sim_clock::scenery_since(item.moved).as_secs_f32() >= roblox_editor_core::mech::DYNAMIC_SETTLE_S
                && item.draws.iter().all(|d| !shows(d) || (pass_of(d).is_some() && !self.left_box.contains(&mesh_slot(d))))
            {
                item.state = ItemState::Pending;
                self.st.join(*r, item);
            }
        }
    }

    pub fn remove_item(&mut self, r: Ref) {
        self.items_generation = self.items_generation.wrapping_add(1);
        if self.vf.layer_of.contains_key(&r) {
            self.set_layer(r, None);
            return;
        }
        let Some(mut item) = self.items.remove(&r) else {
            return;
        };
        self.st.hide(&item);
        self.st.leave(r, &mut item);
        match item.state {
            ItemState::Static(_) => {}
            ItemState::Pending => {
                for d in &item.draws {
                    if d.cast_shadow && shows(d) && pass_of(d).is_some() {
                        self.dynamic_caster_dirty.push((d.xf.pos, radius_of(d)));
                    }
                }
            }
            ItemState::Dynamic => {
                for d in &item.draws {
                    if d.cast_shadow && shows(d) && pass_of(d).is_some() {
                        self.dynamic_caster_dirty.push((d.xf.pos, radius_of(d)));
                    }
                }
            }
        }
        self.per_frame.remove(&r);
        self.dyn_occluders.remove(&r);
    }

    /// Moves an existing world draw item (e.g. Terrain water) from `old` to `new`
    /// without rebuilding its GPU meshes.
    pub fn rekey_item(&mut self, old: Ref, new: Ref) -> bool {
        if old == new {
            return self.items.contains_key(&old);
        }
        let Some(item) = self.items.remove(&old) else {
            return false;
        };
        if self.items.contains_key(&new) {
            self.remove_item(new);
        }
        self.st.rename(old, new, &item);
        self.items.insert(new, item);
        if self.per_frame.remove(&old) {
            self.per_frame.insert(new);
        }
        if self.dyn_occluders.remove(&old) {
            self.dyn_occluders.insert(new);
        }
        self.items_generation = self.items_generation.wrapping_add(1);
        true
    }

    /// Bulk-remaps surviving world items from old document `Ref`s to new
    /// document `Ref`s (`surviving: old_ref -> new_ref`) in place, preserving
    /// all GPU static spatial cells, instance buffers, occluders, and shadow
    /// caches. World items not present in `surviving` are cleanly removed.
    pub fn rekey_items(&mut self, surviving: &rustc_hash::FxHashMap<Ref, Ref>) {
        // The edit document can return before Play ever draws a frame.
        self.cut_surface_history();
        self.items_generation = self.items_generation.wrapping_add(1);
        let layered = &self.vf.layer_of;
        let to_remove: Vec<Ref> = self
            .items
            .keys()
            .copied()
            .filter(|r| !layered.contains_key(r) && !surviving.contains_key(r))
            .collect();
        for r in to_remove {
            self.remove_item(r);
            for slot in crate::skin::forget_part(r) {
                self.free_skin_slot(slot);
            }
        }
        // Check if identity mapping (no keys need renaming).
        let any_renamed = surviving.iter().any(|(o, n)| o != n);
        if !any_renamed {
            return;
        }
        let old_items = std::mem::take(&mut self.items);
        self.items.reserve(old_items.len());
        for (r, item) in old_items {
            if self.vf.layer_of.contains_key(&r) {
                self.items.insert(r, item);
            } else if let Some(&nr) = surviving.get(&r) {
                self.items.insert(nr, item);
            }
        }
        let old_pf = std::mem::take(&mut self.per_frame);
        self.per_frame.reserve(old_pf.len());
        for r in old_pf {
            if let Some(&nr) = surviving.get(&r) {
                self.per_frame.insert(nr);
            }
        }
        let old_occ = std::mem::take(&mut self.dyn_occluders);
        self.dyn_occluders.reserve(old_occ.len());
        for r in old_occ {
            if let Some(&nr) = surviving.get(&r) {
                self.dyn_occluders.insert(nr);
            }
        }
        self.st.rekey_members(surviving);
    }

    pub fn clear_items(&mut self) {
        self.cut_surface_history();
        self.items_generation = self.items_generation.wrapping_add(1);
        let layered = &self.vf.layer_of;
        let mut removed = Vec::new();
        self.items.retain(|r, _| {
            let keep = layered.contains_key(r);
            if !keep {
                removed.push(*r);
            }
            keep
        });
        for r in removed {
            for slot in crate::skin::forget_part(r) {
                self.free_skin_slot(slot);
            }
        }
        self.per_frame.clear();
        self.dyn_occluders.clear();
        self.st = StaticLayout::default();
        self.static_gen += 1;
        self.caster_gen += 1;
    }

    /// Releases all per-place GPU resources (part textures, material texture
    /// arrays, loaded mesh pool slabs, terrain chunks, ViewportFrame targets,
    /// skybox cubemap, skinning buffers, world GUI mip copies, and oversized
    /// instance buffers) while preserving pipelines and built-in slots.
    ///
    /// Callers must also clear their matching CPU index tables (`MeshCache`,
    /// `TextureCache`, `DrawCache`, `clothing_meshes`, `wrap_meshes`) so no
    /// stale mesh/texture indices are reused.
    pub fn reset_for_new_place(&mut self, rs: &egui_wgpu::RenderState) {
        crate::render_thread::wait();
        self.clear_layered_items();
        self.vf.clear_all(rs);
        self.reset_place_gpu_resources(&rs.device, &rs.queue);
    }

    fn reset_place_gpu_resources(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        let _ = device.poll(wgpu::PollType::wait_indefinitely());

        self.clear_items();
        self.clear_terrain();
        self.main_lights = Vec::new();
        self.lights_displaced = false;
        self.lshadow.forget();
        for ev in self.extra_viewports.values_mut() {
            ev.scene = None;
            if let Some(target) = ev.target.as_mut() {
                target.reflection = None;
            }
        }
        crate::skin::clear_slots();
        crate::wrap::release();
        crate::hsr::release();
        self.skin.clear();
        self.left_box.clear();
        self.reposed.clear();

        // Drop all loaded meshes and release their MeshPool slabs while
        // keeping built-in primitives (0..BUILTIN_MESHES).
        self.meshes.truncate(BUILTIN_MESHES);
        self.free_skin_slots.clear();
        self.live_meshes = Default::default();
        self.cull_alias.clear();
        let old_pool = std::mem::replace(&mut self.pool, MeshPool::new(queue));
        #[cfg(any(target_os = "ios", target_os = "android"))]
        for slab in &old_pool.slabs {
            slab.vbuf.destroy();
            slab.ibuf.destroy();
        }
        drop(old_pool);
        self.mesh_gen = self.mesh_gen.wrapping_add(1);

        // Drop all uploaded part textures while preserving slot 0 (1x1 white).
        if self.textures.len() > 1 {
            self.textures.truncate(1);
            self.slot_textures.truncate(1);
            self.relief_textures.retain(|&slot| slot == 0);
        }
        if self.texture_slot_bytes.len() > 1 {
            self.texture_slot_bytes.truncate(1);
        }
        self.texture_vram_bytes = self.texture_slot_bytes.first().copied().unwrap_or(0);
        self.texture_budget_warned = false;
        self.pending_upload_bytes = 0;
        self.surface_staging = surface_staging::Pool::new(&self.caps);

        // Shrink MaterialArrays back to the initial 1x1x1 placeholder so a
        // previous place's 100+ MiB PBR material array does not stay pinned.
        let mut need_rebind = false;
        if self.materials.size > 1 || self.materials.capacity > 1 || !self.materials.layers.is_empty() {
            let full_mat = self.materials.param_layers == MAT_PARAM_LAYERS;
            let fresh = MaterialArrays::new(device, 1, 1, full_mat);
            let old = std::mem::replace(&mut self.materials, fresh);
            #[cfg(any(target_os = "ios", target_os = "android"))]
            {
                old.albedo.destroy();
                old.surface.destroy();
                old.emission.destroy();
                old.params_buf.destroy();
            }
            drop(old);
            need_rebind = true;
        }
        self.material_uploads = 0;
        self.material_deferred = false;

        // Release a loaded skybox cubemap (up to ~32 MiB) back to a 1x1 stub.
        if self.sky_size > 0 || self.view_light.sky_base_raw.is_some() {
            let (_, sky_view) = Self::cube_view(
                device,
                queue,
                1,
                &[
                    vec![255u8; 4],
                    vec![255; 4],
                    vec![255; 4],
                    vec![255; 4],
                    vec![255; 4],
                    vec![255; 4],
                ],
            );
            #[cfg(any(target_os = "ios", target_os = "android"))]
            self.view_light.sky_view.texture().destroy();
            self.view_light.sky_view = sky_view;
            self.sky_size = 0;
            self.view_light.sky_base_raw = None;
            self.view_light.sky_env_key = None;
            self.view_light.sky_env_job = None;
            self.view_light.sky_gen = self.view_light.sky_gen.wrapping_add(1);
            need_rebind = true;
        }
        self.view_light.discs = Default::default();
        self.view_light.ground = Default::default();

        if need_rebind {
            self.rebind_globals(device);
        }

        // Release oversized static/dynamic instance buffers left by huge places.
        const BASE_INSTANCE_CAP: usize = 1024;
        if self.static_cap > 4096 {
            let old = std::mem::replace(
                &mut self.static_buf,
                Self::make_static_buf(device, BASE_INSTANCE_CAP * std::mem::size_of::<InstanceRaw>()),
            );
            #[cfg(any(target_os = "ios", target_os = "android"))]
            old.destroy();
            drop(old);
            self.static_cap = BASE_INSTANCE_CAP;
        }
        if self.instance_cap > 4096 {
            let old = std::mem::replace(
                &mut self.instance_buf,
                Self::make_buf(device, "instances", BASE_INSTANCE_CAP * std::mem::size_of::<InstanceRaw>()),
            );
            #[cfg(any(target_os = "ios", target_os = "android"))]
            old.destroy();
            drop(old);
            self.instance_cap = BASE_INSTANCE_CAP;
        }

        self.view_light.grid_uploads.clear();
        self.view_light.content = Default::default();
        self.dynamic_caster_dirty.clear();
        self.sun_cache.clear();
        self.vf.discard_idle();
        for wg in self.world_gui.iter_mut().flatten() {
            wg.purge_mips();
        }
        if self.cull_scratch.raw.capacity() > 4096 {
            self.cull_scratch = CullScratch::default();
        }
        let _ = device.poll(wgpu::PollType::Poll);
    }

    /// See `items_generation`.
    pub fn items_generation(&self) -> u64 {
        self.items_generation
    }

    pub fn item_draws(&self, r: Ref) -> Option<&[PartDraw]> {
        self.items.get(&r).map(|i| i.draws.as_slice())
    }

    /// Uploads static slots changed in place (merged into contiguous runs).
    fn flush_static_writes(&mut self, queue: &wgpu::Queue) {
        if self.st.writes.is_empty() {
            return;
        }
        self.static_gen += 1;
        if std::mem::take(&mut self.st.caster_writes) {
            self.caster_gen += 1;
            self.caster_flushes += 1;
        }
        let mut w = std::mem::take(&mut self.st.writes);
        w.sort_unstable();
        w.dedup();
        let size = std::mem::size_of::<InstanceRaw>() as u64;
        let mut i = 0;
        while i < w.len() {
            let start = w[i];
            let mut end = start + 1;
            i += 1;
            while i < w.len() && w[i] == end {
                end += 1;
                i += 1;
            }
            if (end as usize) <= self.st.raw.len() {
                queue.write_buffer(
                    &self.static_buf,
                    start as u64 * size,
                    bytemuck::cast_slice(&self.st.raw[start as usize..end as usize]),
                );
            }
        }
    }
}

/// Keep the static slots and the moving list in step with an item's draws.
fn update_item_slots(
    r: Ref,
    item: &mut Item,
    st: &mut StaticLayout,
    per_frame: &mut RefSet,
    same_place: bool,
    same_bounds: bool,
    static_ok: bool,
    now: Instant,
) {
    match &item.state {
        ItemState::Static(slots) if same_place && static_ok => {
            for (d, &s) in item.draws.iter().zip(slots) {
                if s != u32::MAX {
                    let raw = to_raw(d, item.bias);
                    if !casts_same(&st.raw[s as usize], &raw) {
                        st.caster_writes = true;
                        st.caster_dirty.push(raw_sphere(&st.raw[s as usize], st.radii[s as usize]));
                        st.caster_dirty.push(raw_sphere(&raw, radius_of(d)));
                    }
                    st.raw[s as usize] = raw;
                    st.writes.push(s);
                }
            }
        }
        // Mesh/texture/material finished loading on a stationary part: re-join
        // its static cell as Pending rather than demoting to Dynamic for DYNAMIC_SETTLE_S.
        ItemState::Static(_) if same_bounds && static_ok => {
            st.hide(item);
            st.leave(r, item);
            item.state = ItemState::Pending;
            st.join(r, item);
            per_frame.insert(r);
        }
        ItemState::Static(_) => {
            st.hide(item);
            st.leave(r, item);
            item.state = ItemState::Dynamic;
            per_frame.insert(r);
        }
        ItemState::Pending if !same_bounds || !static_ok => {
            st.leave(r, item);
            item.state = ItemState::Dynamic;
        }
        ItemState::Pending if !same_place => st.invalidate_pending_draws(item),
        _ => {}
    }
    if !same_bounds {
        item.moved = now;
    }
}

/// InstanceRaw.extra.y bit for CastShadow false (vs_shadow drops the part).
const NO_SHADOW_BIT: u32 = 1 << 19;

// Additional PartDraw.surface_finish flags carried in extra.y. Keeping
// them out of extra.x preserves the exact integer packing on WebGL.
pub(crate) const WET_COVER: u16 = 1 << 11;
pub(crate) const NO_PLANAR: u16 = 1 << 12;

// selects PlasticReflection only for 256/272; tiled
// materials (including Metal) keep their texture-driven metalness/roughness.
pub fn material_reflectance(material: u32, reflectance: f32) -> f32 {
    match material {
        256 | 272 | 1568 => reflectance.clamp(0.0, 1.0),
        _ => 0.0,
    }
}

fn terrain_water_instance_raw(rgb: [u8; 3], transparency: f32, reflectance: f32) -> InstanceRaw {
    let draw = PartDraw {
        xf: Xform {
            pos: Vec3::ZERO,
            rot: glam::Mat3::IDENTITY,
        },
        size: Vec3::ONE,
        color: [
            crate::scene::srgb_to_linear(rgb[0]),
            crate::scene::srgb_to_linear(rgb[1]),
            crate::scene::srgb_to_linear(rgb[2]),
        ],
        alpha: 0.99,
        mesh: MeshKind::Block,
        material: 5.0,
        placeholder: false,
        reflectance: 0.0,
        custom_mesh: Some(0),
        texture: None,
        tex_mode: TexMode::None,
        uvt: PartDraw::NO_UVT,
        emissive: [reflectance, transparency, 0.0],
        tex_albedo: 1.0,
        surfaces: 0,
        material_id: 256,
        mat_layer: -1,
        surface_tint: None,
        surface_look: 0,
        surface_finish: 0,
        cast_shadow: false,
        ground: 0,
    };
    to_raw(&draw, 0.0)
}

fn to_raw(p: &PartDraw, bias: f32) -> InstanceRaw {
    let r = p.xf.rot;
    let pos = p.xf.pos;
    // Body/clothing, grass, sand, fabric, snow, ground, cardboard and
    // carpet stay dry. Any authored polish or metalness remains intact.
    let dry = p.surface_finish & 1024 != 0
        || matches!(p.material_id, 288 | 1280 | 1284 | 1296 | 1312 | 1328 | 1360 | 2304 | 2305);
    InstanceRaw {
        r0: [r.x_axis.x, r.x_axis.y, r.x_axis.z, pos.x],
        r1: [r.y_axis.x, r.y_axis.y, r.y_axis.z, pos.y],
        r2: [r.z_axis.x, r.z_axis.y, r.z_axis.z, pos.z],
        size: [p.size.x, p.size.y, p.size.z, bias],
        color: [
            p.color[0], p.color[1], p.color[2],
            // scene::part_draw currently halves ForceField opacity.
            if p.material_id == 1584 { (p.alpha * 2.0).min(1.0) } else { p.alpha },
        ],
        // y: placeholder (bit 0), the six surfaces (3 bits each above it)
        // NO_SHADOW_BIT, dry material, pooled water and exclusion from
        // planar cameras (bits 19 through 22).
        // x: the shading kind (0..7), 8 = map materials by the mesh UVs,
        // 16 × (material layer + 1). Bits 13..22 carry reflection
        // controls. The 23-bit integer still rounds exactly with +0.5.
        extra: [
            (if p.material_id == 1584 { 6.0 } else { p.material })
                + if p.custom_mesh.is_some() { 8.0 } else { 0.0 }
                + 16.0 * (p.mat_layer + 1) as f32
                + 8192.0 * f32::from(p.surface_finish & 1023),
            (p.placeholder as u32 | p.surfaces << 1 | ((dry as u32) << 20)
                | (u32::from(p.surface_finish & (WET_COVER | NO_PLANAR)) << 10)
                | if p.cast_shadow { 0 } else { NO_SHADOW_BIT })
                as f32,
            // z: Reflectance.
            material_reflectance(p.material_id, p.reflectance),
            tex_mode(p),
        ],
        uvt: p.uvt,
        emissive: [p.emissive[0], p.emissive[1], p.emissive[2], p.tex_albedo],
        tint: match p.surface_tint {
            Some(c) => [c[0], c[1], c[2], 1.0 + f32::from(p.surface_look)],
            None => [1.0, 1.0, 1.0, 0.0],
        },
    }
}

/// Maximum local lights when the adapter has no storage buffers (OpenGL 4.0 /
/// Intel HD 4000): `lights` is bound as a fixed-size uniform array (`64 * 96 =
/// 6144` bytes < 16 KiB).
pub const UNIFORM_MAX_LIGHTS: usize = 64;

/// shader.wgsl with the measured constants from mech.rs put in front.
/// Globals bindings the reduced set leaves out: the local light shadow
/// atlas (15; the faces share the sun's), the BRDF table (14), the scene
/// probe's blend target (21) and the lights per cell (23; every
/// light is walked there). With them the part pass binds 10 + 3 + 3
/// textures, post 10 + 3 + 3: OpenGL's 16 texture units per pipeline, and
/// zero storage buffers on OpenGL 4.0 / WebGL2.
pub const REDUCED_BINDINGS: [u32; 4] = [14, 15, 21, 23];

/// Additional globals bindings dropped in ultra-tight mode (PowerVR Rogue GLES,
/// MAX_TEXTURE_IMAGE_UNITS = 13): voxel occupancy (12) and indoor probe (13).
/// The main part layout then uses 11 sampled textures plus, where available,
/// two for opaque history. Refraction remains off on these devices.
pub const TIGHT_BINDINGS: [u32; 2] = [12, 13];

fn reduce_bindings<T>(reduced: bool, tight: bool, mut entries: Vec<T>, binding: impl Fn(&T) -> u32) -> Vec<T> {
    if reduced {
        entries.retain(|e| !REDUCED_BINDINGS.contains(&binding(e)));
    }
    if tight {
        entries.retain(|e| !TIGHT_BINDINGS.contains(&binding(e)));
    }
    entries
}

/// shader.wgsl's `//#if FULL_BINDINGS` / `//#if STANDARD_BINDINGS` /
/// `//#if STORAGE_LIGHTS` / `//#if FULL_MAT_PARAMS` / `//#else` / `//#endif`
/// blocks: the first branch when the flag is on, the second when off.
/// The full source is shader.wgsl's code unchanged.
fn select_bindings(
    src: &str,
    reduced: bool,
    tight: bool,
    storage_lights: bool,
    full_mat: bool,
    pixel_probe: bool,
    history: bool,
) -> String {
    let mut out = String::with_capacity(src.len());
    // Active block: Some((flag_enabled, in_then_branch)).
    let mut branch: Option<(bool, bool)> = None;
    for line in src.split_inclusive('\n') {
        match line.trim() {
            "//#if FULL_BINDINGS" => {
                assert!(branch.is_none(), "nested //#if");
                branch = Some((!reduced && !tight, true));
                continue;
            }
            "//#if STANDARD_BINDINGS" => {
                assert!(branch.is_none(), "nested //#if");
                branch = Some((!tight, true));
                continue;
            }
            "//#if HISTORY_BINDINGS" => {
                assert!(branch.is_none(), "nested //#if");
                branch = Some((!tight || history, true));
                continue;
            }
            "//#if STORAGE_LIGHTS" => {
                assert!(branch.is_none(), "nested //#if");
                branch = Some((storage_lights, true));
                continue;
            }
            "//#if FULL_MAT_PARAMS" => {
                assert!(branch.is_none(), "nested //#if");
                branch = Some((full_mat, true));
                continue;
            }
            "//#if PIXEL_PROBE" => {
                assert!(branch.is_none(), "nested //#if");
                branch = Some((pixel_probe, true));
                continue;
            }
            "//#else" => {
                let (flag, in_then) = branch.expect("//#else without //#if");
                assert!(in_then, "duplicate //#else");
                branch = Some((flag, false));
                continue;
            }
            "//#endif" => {
                assert!(branch.is_some(), "//#endif without //#if");
                branch = None;
                continue;
            }
            _ => {}
        }
        if branch.is_none_or(|(flag, in_then)| flag == in_then) {
            out.push_str(line);
        }
    }
    assert!(branch.is_none(), "unterminated //#if");
    out
}

fn shader_source(reduced: bool, tight: bool, storage_lights: bool, full_mat: bool) -> String {
    shader_source_opt(reduced, tight, storage_lights, full_mat, false, true)
}

fn shader_source_opt(
    reduced: bool,
    tight: bool,
    storage_lights: bool,
    full_mat: bool,
    pixel_probe: bool,
    history: bool,
) -> String {
    select_bindings(&shader_source_all(), reduced, tight, storage_lights, full_mat, pixel_probe, history)
}

fn shader_source_all() -> String {
    let grass = format!("const GRASS_RADIUS: f32 = {:?};\nconst GRASS_FADE_LEN: f32 = {:?};\nconst GRASS_NEAR_RADIUS: f32 = {:?};\nconst GRASS_NEAR_FADE_LEN: f32 = {:?};\n", roblox_editor_core::mech::GRASS_RADIUS, roblox_editor_core::mech::GRASS_FADE_LEN, roblox_editor_core::mech::GRASS_NEAR_RADIUS, roblox_editor_core::mech::GRASS_NEAR_FADE_LEN);
    use roblox_editor_core::mech as m;
    let [a, b, c, d, e] = m::TONE_CURVE;
    format!(
        "const SUN_DIST: f32 = {:?};\nconst HYBRID_LERP_SLOPE: f32 = {:?};\nconst TONE_A: f32 = {a:?};\nconst TONE_B: f32 = {b:?};\nconst TONE_C: f32 = {c:?};\nconst TONE_D: f32 = {d:?};\nconst TONE_E: f32 = {e:?};\nconst BLOOM_SIGMA_NARROW: f32 = {:?};\nconst BLOOM_SIGMA_WIDE: f32 = {:?};\nconst BLOOM_WIDE_SHARE: f32 = {:?};\nconst BLOOM_GAIN: f32 = {:?};\nconst BLOOM_MAX_RADIUS: i32 = {};\nconst ATMOS_BAND_DEG: f32 = {:?};\nconst ATMOS_BAND_POW: f32 = {:?};\nconst ATMOS_BAND_FLOOR: f32 = {:?};\nconst ENV_SPEC_LOD_SPAN: f32 = {:?};\nconst LIGHTGRID_BORDER: f32 = {:?};\nconst LIGHTOCC_DENSITY: f32 = {:?};\nconst LIGHTOCC_START_VOXELS: f32 = {:?};\nconst LIGHTOCC_LIGHT_SKIP_VOXELS: f32 = {:?};\nconst LIGHTOCC_MAX_STEPS: f32 = {:?};\nconst ATMOS_T_EPS: f32 = {:?};\nconst ATMOS_FOG_MIP: f32 = {:?};\nconst ATMOS_ENV_CUBE_LEVELS: f32 = {:?};\nconst ENV_SPEC_FADE: f32 = {:?};\nconst ENV_ROUGH_BASE: f32 = {:?};\nconst ENV_ROUGH_SCALE: f32 = {:?};\nconst ENV_SPEC_MIP_PER_ROUGHNESS: f32 = {:?};\nconst ENV_REFLECT_UP_GAIN: f32 = {:?};\nconst SSAO_DEPTH_SCALE: f32 = {:?};\nconst SSAO_DEPTH_MAX: f32 = {:?};\nconst SSAO_RADIUS_K: f32 = {:?};\nconst SSAO_RADIUS_MIN_TEXELS: f32 = {:?};\nconst SSAO_RADIUS_MAX_TEXELS: f32 = {:?};\nconst SSAO_SAMPLES: u32 = {}u;\nconst SSAO_DEPTH_GAIN: f32 = {:?};\nconst SSAO_BLUR_K: f32 = {:?};\nconst SSAO_BLUR_DEPTH: f32 = {:?};\nconst SSAO_BLUR_DEPTH_MIN: f32 = {:?};\nconst SSAO_BLUR_DEPTH_MAX: f32 = {:?};\nconst SSAO_UPSAMPLE_DEPTH: f32 = {:?};\nconst EVSM_POS_EXP: f32 = {:?};\nconst EVSM_NEG_EXP: f32 = {:?};\nconst EVSM_SHADOW_BIAS: f32 = {:?};\nconst EVSM_BLEED_CUT: f32 = {:?};\n{}",
        m::SUN_DIST,
        m::HYBRID_LERP_SLOPE,
        m::BLOOM_SIGMAS_PX[0],
        m::BLOOM_SIGMAS_PX[1],
        m::BLOOM_WIDE_SHARE,
        m::BLOOM_GAIN,
        m::BLOOM_MAX_RADIUS,
        m::ATMOS_BAND_DEG,
        m::ATMOS_BAND_POW,
        m::ATMOS_BAND_FLOOR,
        m::ENV_SPEC_LOD_SPAN,
        m::LIGHTGRID_BORDER,
        m::LIGHTOCC_DENSITY,
        m::LIGHTOCC_START_VOXELS,
        m::LIGHTOCC_LIGHT_SKIP_VOXELS,
        m::LIGHTOCC_MAX_STEPS,
        m::ATMOS_T_EPS,
        m::ATMOS_FOG_MIP,
        m::ATMOS_ENV_CUBE_LEVELS,
        m::ENV_SPEC_FADE,
        m::ENV_ROUGH_BASE,
        m::ENV_ROUGH_SCALE,
        m::ENV_SPEC_MIP_PER_ROUGHNESS,
        m::ENV_REFLECT_UP_GAIN,
        m::SSAO_DEPTH_SCALE,
        m::SSAO_DEPTH_MAX,
        m::SSAO_RADIUS_K,
        m::SSAO_RADIUS_MIN_TEXELS,
        m::SSAO_RADIUS_MAX_TEXELS,
        m::SSAO_SAMPLES,
        m::SSAO_DEPTH_GAIN,
        m::SSAO_BLUR_K,
        m::SSAO_BLUR_DEPTH,
        m::SSAO_BLUR_DEPTH_MIN,
        m::SSAO_BLUR_DEPTH_MAX,
        m::SSAO_UPSAMPLE_DEPTH,
        m::EVSM_POS_EXP,
        m::EVSM_NEG_EXP,
        m::EVSM_SHADOW_BIAS,
        m::EVSM_BLEED_CUT,
        format!("const TERRAIN_CAPTURE_ID: bool = {};\nconst TERRAIN_CAPTURE_NO_AO: bool = {};\nconst DETILE_LEVELS: f32 = {:?};\nconst WANG_CELLS: f32 = {:?};\nconst MATERIAL_DIFFUSE_FADE_DEPTH: f32 = {:?};\n{}{}", std::env::var_os("ROBLOX_EDITOR_TERRAIN_CAPTURE_ID").is_some(), std::env::var_os("ROBLOX_EDITOR_TERRAIN_CAPTURE_NO_AO").is_some(), m::DETILE_LEVELS, m::WANG_CELLS, m::MATERIAL_DIFFUSE_FADE_DEPTH, shadow_consts(), format!("{grass}{}{}", surface_reflection::constants(), include_str!("shader.wgsl")))
    )
}

/// Shadow constants injected into `shader.wgsl`.
fn shadow_consts() -> String {
    use roblox_editor_core::mech as m;
    format!(
        "const SHADOW_CASTER_MIN_ALPHA: f32 = {:?};\nconst LSHADOW_TAN_HALF_FOV: f32 = {:?};\nconst LSHADOW_MAX_LIGHTS: u32 = {}u;\n",
        m::SHADOW_CASTER_MIN_ALPHA,
        m::LSHADOW_TAN_HALF_FOV,
        m::LSHADOW_MAX_LIGHTS
    )
}

fn mip_levels(w: u32, h: u32) -> u32 {
    32 - w.max(h).leading_zeros()
}

/// PBR maps hold linear data: their mips average the stored values (a
/// gamma-correct colour mip would distort normals and roughness).
#[test]
fn pbr_mips_preserve_linear_channels() {
    let px = [0,0,0,0, 255,255,255,255, 0,0,0,0, 255,255,255,255];
    assert_eq!(&roblox_editor_core::texture::data_mip_chain(2,2,&px)[16..], &[128;4]);
}

/// Cache key for the Atmosphere-baked `PrefilteredEnvTexture` mips of `sky_tex`.
#[derive(Clone, Copy, PartialEq, Eq)]
struct SkyEnvKey(u64, u64);

impl SkyEnvKey {
    fn from_globals(sky_gen: u64, g: &Globals) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for c in &g.atmos_cube {
            for ch in 0..3 {
                c[ch].to_bits().hash(&mut h);
            }
        }
        for ch in 0..3 {
            g.atmos_sky[ch].to_bits().hash(&mut h);
        }
        for ch in 0..3 {
            g.atmos_glare[ch].to_bits().hash(&mut h);
        }
        for ch in 0..4 {
            g.sun_dir[ch].to_bits().hash(&mut h);
        }
        for ch in 0..3 {
            g.sun_color[ch].to_bits().hash(&mut h);
        }
        for ch in 0..3 {
            g.sky_grad[0][ch].to_bits().hash(&mut h);
            g.sky_grad[1][ch].to_bits().hash(&mut h);
        }
        Self(sky_gen, h.finish())
    }
}

/// Evaluates Studio's `AdvSkyLinearEnvFS` (when `atmos` is `Some`) at `base_size`
/// or SkyLinearFS for a plain sky, filters its environment mips, and
/// encodes each mip level as 6 contiguous RGBA8 cube faces.
fn prefilter_env_mips(base_raw: &[u8], base_size: u32, atmos: Option<&Globals>) -> Vec<(u32, Vec<u8>)> {
    use roblox_editor_core::mech as m;
    let bw = base_size as usize;
    // Six faces of exactly base_size; anything else would read or write past
    // a level (nothing is uploaded, the sky keeps its plain mips).
    if base_raw.len() != 6 * bw * bw * 4 {
        return Vec::new();
    }
    let levels = mip_levels(base_size, base_size) as usize;
    let mut mip0 = Vec::with_capacity(6 * bw * bw);
    if let Some(g) = atmos {
        let c0 = [
            g.sky_grad[0][0].max(0.0).sqrt(),
            g.sky_grad[0][1].max(0.0).sqrt(),
            g.sky_grad[0][2].max(0.0).sqrt(),
        ];
        let c1 = [
            g.sky_grad[1][0].max(0.0).sqrt(),
            g.sky_grad[1][1].max(0.0).sqrt(),
            g.sky_grad[1][2].max(0.0).sqrt(),
        ];
        let sun_dir = Vec3::new(g.sun_dir[0], g.sun_dir[1], g.sun_dir[2]).normalize_or_zero();
        let sun_col = [
            g.sun_color[0] * g.sun_dir[3],
            g.sun_color[1] * g.sun_dir[3],
            g.sun_color[2] * g.sun_dir[3],
        ];
        let fog_off_x = g.atmos_sky[0];
        let fog_off_y = g.atmos_sky[1];
        let glare_k = g.atmos_sky[2];
        let glare_exp = [g.atmos_glare[0], g.atmos_glare[1], g.atmos_glare[2]];
        let cube = g.atmos_cube;
        for f in 0..6 {
            for ty in 0..bw {
                for tx in 0..bw {
                    let dir = cube_face_dir(f, (tx as f32 + 0.5) / bw as f32, (ty as f32 + 0.5) / bw as f32);
                    let p = &base_raw[(f * bw * bw + ty * bw + tx) * 4..];
                    let max_c = dir.x.abs().max(dir.y.abs()).max(dir.z.abs()).max(1e-5);
                    let q = ((dir.y * 1350.0 / max_c) / 1700.0).clamp(0.0, 1.0);
                    let c = [
                        ((p[0] as f32 / 255.0) * (c1[0] + (c0[0] - c1[0]) * q)).powi(2),
                        ((p[1] as f32 / 255.0) * (c1[1] + (c0[1] - c1[1]) * q)).powi(2),
                        ((p[2] as f32 / 255.0) * (c1[2] + (c0[2] - c1[2]) * q)).powi(2),
                    ];
                    let y = dir.y.max(1e-5);
                    let t = (fog_off_x / (m::ATMOS_T_EPS + y.powf(fog_off_y))).exp2().clamp(0.0, 1.0);
                    let px = dir.x.max(0.0);
                    let nx = (-dir.x).max(0.0);
                    let py = dir.y.max(0.0);
                    let ny = (-dir.y).max(0.0);
                    let pz = dir.z.max(0.0);
                    let nz = (-dir.z).max(0.0);
                    let (px2, nx2, py2, ny2, pz2, nz2) = (px * px, nx * nx, py * py, ny * ny, pz * pz, nz * nz);
                    let sun_u = (0.5 + 0.5 * dir.dot(sun_dir)).max(0.0);
                    let mut lin = [0.0f32; 3];
                    for ch in 0..3 {
                        let haze = cube[0][ch] * px2 + cube[1][ch] * nx2
                            + cube[2][ch] * py2 + cube[3][ch] * ny2
                            + cube[4][ch] * pz2 + cube[5][ch] * nz2;
                        let gl = (sun_u.powf(glare_exp[ch]) * (1.0 - t)).clamp(0.0, 1.0) * glare_k;
                        let h = haze + sun_col[ch] * gl;
                        lin[ch] = (h + (c[ch] - h) * t) * (p[3] as f32 / 255.0);
                    }
                    mip0.push(lin);
                }
            }
        }
    } else {
        // SkyLinearFS: square the sky texel before filtering. The visible
        // sky shares this texture and still needs the exact original base.
        for p in base_raw.chunks_exact(4) {
            let rgb = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) / 255.0;
            mip0.push((rgb * rgb * (p[3] as f32 / 255.0)).to_array());
        }
    }
    sky_env_filter::filter(mip0, base_size, levels, atmos.is_none().then_some(base_raw))
}

/// Six square faces, each with its mip chain, layer-major (a cube upload).
pub fn cube_mips(size: u32, faces: &[Vec<u8>; 6]) -> Vec<u8> {
    if size <= 1 {
        return faces.concat();
    }
    let mut data = Vec::new();
    let base = reflection_base_mip(size);
    let width = size >> base;
    let offset = (0..base).map(|l| ((size >> l) as usize).pow(2) * 4).sum::<usize>();
    let stride = (width as usize).pow(2) * 4;
    let mut raw = Vec::with_capacity(6 * stride);
    for face in faces {
        let chain = roblox_editor_core::texture::mip_chain(size, size, face);
        if data.is_empty() {
            data.reserve_exact(6 * chain.len());
        }
        raw.extend_from_slice(&chain[offset..offset + stride]);
        data.extend_from_slice(&chain);
    }
    // Keep the visible levels intact. Only the rough reflection levels
    // below the base use Studio's linear convolution pyramid.
    let face_len = data.len() / 6;
    let mut dst = offset + stride;
    for (w, pixels) in prefilter_env_mips(&raw, width, None).into_iter().skip(1) {
        let bytes = (w as usize).pow(2) * 4;
        for (face, src) in pixels.chunks_exact(bytes).enumerate() {
            let start = face * face_len + dst;
            data[start..start + bytes].copy_from_slice(src);
        }
        dst += bytes;
    }
    debug_assert_eq!(dst, face_len);
    data
}

/// Match env_sky_lod in shader.wgsl. A 900px sky has ten levels, so the
/// shader starts at level two (225px), even though no level is exactly 128px.
fn reflection_base_mip(size: u32) -> u32 {
    mip_levels(size, size).saturating_sub(roblox_editor_core::mech::ATMOS_ENV_CUBE_LEVELS as u32)
}

/// A unit direction's cube face (wgpu order +X, −X, +Y, −Y, +Z, −Z) and its
/// texture coordinates (s, t) in 0..1 (the Vulkan cube map selection).
fn cube_face_st(d: Vec3) -> (usize, f32, f32) {
    let a = d.abs();
    let (f, sc, tc, ma) = if a.x >= a.y && a.x >= a.z {
        if d.x > 0.0 { (0, -d.z, -d.y, a.x) } else { (1, d.z, -d.y, a.x) }
    } else if a.y >= a.z {
        if d.y > 0.0 { (2, d.x, d.z, a.y) } else { (3, d.x, -d.z, a.y) }
    } else if d.z > 0.0 {
        (4, d.x, -d.y, a.z)
    } else {
        (5, -d.x, -d.y, a.z)
    };
    (f, (sc / ma + 1.0) * 0.5, (tc / ma + 1.0) * 0.5)
}

/// The direction through (s, t) of cube face `f` (inverse of cube_face_st).
fn cube_face_dir(f: usize, s: f32, t: f32) -> Vec3 {
    let (a, b) = (2.0 * s - 1.0, 2.0 * t - 1.0);
    match f {
        0 => Vec3::new(1.0, -b, -a),
        1 => Vec3::new(-1.0, -b, a),
        2 => Vec3::new(a, 1.0, b),
        3 => Vec3::new(a, -1.0, -b),
        4 => Vec3::new(a, -b, 1.0),
        _ => Vec3::new(-a, -b, -1.0),
    }
    .normalize()
}

#[test]
fn cube_face_mapping_round_trips() {
    for f in 0..6 {
        for (s, t) in [(0.2, 0.7), (0.5, 0.5), (0.9, 0.1)] {
            let (g, s2, t2) = cube_face_st(cube_face_dir(f, s, t));
            assert_eq!(g, f);
            assert!((s - s2).abs() < 1e-5 && (t - t2).abs() < 1e-5);
        }
    }
}

pub fn mat_cols(m: Mat4) -> [[f32; 4]; 4] {
    m.to_cols_array_2d()
}

// ----------------------------------------------------------------- meshes

/// Collects triangles for a convex shape centred on the origin, flipping any
/// triangle whose winding faces inward so back-face culling is correct.
#[derive(Default)]
struct MeshBuilder {
    verts: Vec<Vertex>,
    /// A point strictly inside the shape.
    center: Vec3,
}

impl MeshBuilder {
    fn tri(&mut self, a: (Vec3, Vec3), b: (Vec3, Vec3), c: (Vec3, Vec3)) {
        let face_n = (b.0 - a.0).cross(c.0 - a.0);
        let centroid = (a.0 + b.0 + c.0) / 3.0;
        let (b, c) = if face_n.dot(centroid - self.center) < 0.0 {
            (c, b)
        } else {
            (b, c)
        };
        let fnorm = face_n.normalize_or(Vec3::Y)
            * if face_n.dot(centroid - self.center) < 0.0 {
                -1.0
            } else {
                1.0
            };
        for (p, n) in [a, b, c] {
            self.verts.push(Vertex {
                pos: p.to_array(),
                normal: n.to_array(),
                uv: box_uv(p, fnorm),
                projection: [0.0; 4],
                color: [0.0; 4],
                tangent: [0; 4],
            });
        }
    }

    /// A flat polygon (convex, given in order).
    fn flat(&mut self, pts: &[Vec3]) {
        let n = (pts[1] - pts[0]).cross(pts[2] - pts[0]).normalize();
        let centroid = pts.iter().copied().sum::<Vec3>() / pts.len() as f32;
        let n = if n.dot(centroid - self.center) < 0.0 {
            -n
        } else {
            n
        };
        for i in 1..pts.len() - 1 {
            self.tri((pts[0], n), (pts[i], n), (pts[i + 1], n));
        }
    }
}

/// Selection uses the same tessellation and size transform as the visible ball.
pub(crate) fn ball_outline_points() -> impl Iterator<Item = Vec3> {
    (0..=10).flat_map(|i| (0..24).map(move |j| {
        let th = std::f32::consts::PI * i as f32 / 10.0;
        let ph = std::f32::consts::TAU * j as f32 / 24.0;
        Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin()) * 0.5
    }))
}

pub fn outline_triangles(kind: MeshKind) -> &'static [[Vec3; 3]] {
    static TRIANGLES: std::sync::OnceLock<Vec<Vec<[Vec3; 3]>>> = std::sync::OnceLock::new();
    &TRIANGLES.get_or_init(|| build_meshes().iter().map(|vertices|
        vertices.chunks_exact(3).map(|t| [Vec3::from(t[0].pos), Vec3::from(t[1].pos), Vec3::from(t[2].pos)]).collect()
    ).collect())[kind as usize]
}

fn build_meshes() -> Vec<Vec<Vertex>> {
    let h = 0.5;
    let v = |x: f32, y: f32, z: f32| Vec3::new(x, y, z);

    // Block
    let mut block = MeshBuilder::default();
    for axis in 0..3 {
        for s in [-h, h] {
            let corner = |a: f32, b: f32| {
                let mut p = Vec3::ZERO;
                p[axis] = s;
                p[(axis + 1) % 3] = a;
                p[(axis + 2) % 3] = b;
                p
            };
            block.flat(&[corner(-h, -h), corner(h, -h), corner(h, h), corner(-h, h)]);
        }
    }

    // Ball: Studio's built-in sphere primitive has 432 triangles (10 rings x 24 segs).
    let mut ball = MeshBuilder::default();
    let (rings, segs) = (10, 24);
    let sp = |i: usize, j: usize| {
        let th = std::f32::consts::PI * i as f32 / rings as f32;
        let ph = std::f32::consts::TAU * j as f32 / segs as f32;
        let n = Vec3::new(th.sin() * ph.cos(), th.cos(), th.sin() * ph.sin());
        (n * h, n)
    };
    for i in 0..rings {
        for j in 0..segs {
            let (a, b, c, d) = (sp(i, j), sp(i + 1, j), sp(i + 1, j + 1), sp(i, j + 1));
            if i != 0 {
                ball.tri(a, b, d);
            }
            if i != rings - 1 {
                ball.tri(b, c, d);
            }
        }
    }

    // Cylinder (axis along X, like Roblox cylinders): Studio's built-in cylinder has 96 triangles (24 segs).
    let mut cyl = MeshBuilder::default();
    let segs = 24;
    let ring = |j: usize| {
        let a = std::f32::consts::TAU * j as f32 / segs as f32;
        Vec3::new(0.0, a.cos(), a.sin())
    };
    for j in 0..segs {
        let (n0, n1) = (ring(j), ring(j + 1));
        let (p0, p1) = (n0 * h, n1 * h);
        cyl.tri(
            (p0 + v(-h, 0.0, 0.0), n0),
            (p0 + v(h, 0.0, 0.0), n0),
            (p1 + v(h, 0.0, 0.0), n1),
        );
        cyl.tri(
            (p0 + v(-h, 0.0, 0.0), n0),
            (p1 + v(h, 0.0, 0.0), n1),
            (p1 + v(-h, 0.0, 0.0), n1),
        );
        for s in [-h, h] {
            let n = v(s.signum(), 0.0, 0.0);
            cyl.tri(
                (v(s, 0.0, 0.0), n),
                (p0 + v(s, 0.0, 0.0), n),
                (p1 + v(s, 0.0, 0.0), n),
            );
        }
    }

    // Wedge: full height at the back (+Z), sloping down to the front (-Z).
    let mut wedge = MeshBuilder {
        center: v(0.0, -0.2, 0.2),
        ..Default::default()
    };
    wedge.flat(&[v(-h, -h, -h), v(h, -h, -h), v(h, -h, h), v(-h, -h, h)]); // bottom
    wedge.flat(&[v(-h, -h, h), v(h, -h, h), v(h, h, h), v(-h, h, h)]); // back
    wedge.flat(&[v(-h, -h, -h), v(h, -h, -h), v(h, h, h), v(-h, h, h)]); // slope
    wedge.flat(&[v(-h, -h, -h), v(-h, -h, h), v(-h, h, h)]); // left
    wedge.flat(&[v(h, -h, -h), v(h, -h, h), v(h, h, h)]); // right

    // Corner wedge: apex above the right-front corner.
    let mut corner = MeshBuilder {
        center: v(0.25, -0.3, -0.25),
        ..Default::default()
    };
    let apex = v(h, h, -h);
    let (b0, b1, b2, b3) = (v(-h, -h, -h), v(h, -h, -h), v(h, -h, h), v(-h, -h, h));
    corner.flat(&[b0, b1, b2, b3]);
    corner.flat(&[apex, b1, b2]);
    corner.flat(&[apex, b0, b1]);
    corner.flat(&[apex, b2, b3]);
    corner.flat(&[apex, b3, b0]);

    // Explicitly mark only flat oblique primitive faces. Curved normals and
    // authored union projection tags retain their existing material mapping.
    for mesh in [&mut wedge, &mut corner] {
        for vertex in &mut mesh.verts {
            let n = Vec3::from_array(vertex.normal).abs();
            if n.y > 0.0001 && (n.x > 0.0001 || n.z > 0.0001) {
                vertex.projection[0] = -99.0;
            }
        }
    }
    vec![
        block.verts,
        ball.verts,
        cyl.verts,
        wedge.verts,
        corner.verts,
    ]
}

/// The triangles of a built-in Wedge / CornerWedge in unit-part space (the
/// same shapes the meshes above draw); None for other kinds. Decals and
/// Textures are projected onto them (viewport.rs), as Studio clips a
/// Texture on a wedge's Front or Top to its slope.
pub fn shape_triangles(kind: MeshKind) -> Option<Vec<[Vec3; 3]>> {
    let h = 0.5;
    let v = Vec3::new;
    let quad = |q: [Vec3; 4]| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]];
    let mut out = Vec::new();
    match kind {
        MeshKind::Wedge => {
            out.extend(quad([v(-h, -h, -h), v(h, -h, -h), v(h, -h, h), v(-h, -h, h)]));
            out.extend(quad([v(-h, -h, h), v(h, -h, h), v(h, h, h), v(-h, h, h)]));
            out.extend(quad([v(-h, -h, -h), v(h, -h, -h), v(h, h, h), v(-h, h, h)]));
            out.push([v(-h, -h, -h), v(-h, -h, h), v(-h, h, h)]);
            out.push([v(h, -h, -h), v(h, -h, h), v(h, h, h)]);
        }
        MeshKind::CornerWedge => {
            let apex = v(h, h, -h);
            let (b0, b1, b2, b3) = (v(-h, -h, -h), v(h, -h, -h), v(h, -h, h), v(-h, -h, h));
            out.extend(quad([b0, b1, b2, b3]));
            out.push([apex, b1, b2]);
            out.push([apex, b0, b1]);
            out.push([apex, b2, b3]);
            out.push([apex, b3, b0]);
        }
        MeshKind::Ball | MeshKind::Cylinder => {
            static BUILT_IN_TRIS: std::sync::OnceLock<(Vec<[Vec3; 3]>, Vec<[Vec3; 3]>)> =
                std::sync::OnceLock::new();
            let (ball, cyl) = BUILT_IN_TRIS.get_or_init(|| {
                let meshes = build_meshes();
                let to_tris = |verts: &[Vertex]| -> Vec<[Vec3; 3]> {
                    verts
                        .chunks_exact(3)
                        .map(|t| [Vec3::from(t[0].pos), Vec3::from(t[1].pos), Vec3::from(t[2].pos)])
                        .collect()
                };
                (to_tris(&meshes[MeshKind::Ball as usize]), to_tris(&meshes[MeshKind::Cylinder as usize]))
            });
            return Some(if kind == MeshKind::Ball { ball.clone() } else { cyl.clone() });
        }
        _ => return None,
    }
    // Winding doesn't matter here: the projection keeps triangles by the
    // normal's side, so orient each one away from the shape's centre.
    let centre = if kind == MeshKind::Wedge { v(0.0, -0.2, 0.2) } else { v(0.25, -0.3, -0.25) };
    for tri in &mut out {
        let n = (tri[1] - tri[0]).cross(tri[2] - tri[0]);
        if n.dot((tri[0] + tri[1] + tri[2]) / 3.0 - centre) < 0.0 {
            tri.swap(1, 2);
        }
    }
    Some(out)
}

thread_local! {
    static REUSE_TEXTURE_SLOT: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// If all requested detail fits, keep it across turns until the next
/// frame's upload allowance would no longer fit. A surface still limited
/// by the budget needs space now, including when a window is its only user.
fn surface_trim_bytes(used: usize, budget: usize, limited: bool) -> Option<usize> {
    use roblox_editor_core::mech::{SURFACE_REUSE_BYTES, SURFACE_WORKING_SET_BYTES, TEXTURE_UPLOAD_BUDGET_BYTES};
    if budget == usize::MAX {
        return None;
    }
    let half = budget / 2;
    let extra = half.saturating_sub(SURFACE_REUSE_BYTES).min(SURFACE_REUSE_BYTES);
    let high = half + extra;
    let warm = SURFACE_WORKING_SET_BYTES - TEXTURE_UPLOAD_BUDGET_BYTES;
    if !limited && budget >= SURFACE_WORKING_SET_BYTES && high < warm {
        return (used >= warm).then(|| used - (warm - TEXTURE_UPLOAD_BUDGET_BYTES));
    }
    (used >= high).then(|| used - (high - half / 5))
}

/// The largest side of a colour texture that, with its mips, takes no more
/// than a sixteenth of what's left of the budget. Later pictures lose detail
/// gradually and the budget never runs out at once.
fn shared_upload_side(left: usize) -> u32 {
    let texels = left / 16 / 4 * 3 / 4;
    1 << (texels.max(1).ilog2() / 2)
}

/// Choose a common mip ceiling for colour, packed PBR and emission. In
/// particular, a single 4096² colour + surface pair consumes 170.7 MiB
/// with mips, exceeding the 96 MiB WebGL budget before the next material.
/// Keep a fifth of the remaining space for subsequent uploads when possible.
fn surface_upload_limit(
    cap: u32,
    available: usize,
    color: (u32, u32),
    surface: (u32, u32),
    mask: Option<(u32, u32)>,
) -> u32 {
    fn bytes((w, h): (u32, u32), limit: u32, mips: bool) -> u64 {
        let (mut w, mut h) = (w.max(1), h.max(1));
        let mut total = 0u64;
        loop {
            if w.max(h) <= limit {
                total = total.saturating_add((w as u64 * h as u64).saturating_mul(4));
                if !mips || w.max(h) == 1 {
                    return total;
                }
            }
            w = (w / 2).max(1);
            h = (h / 2).max(1);
        }
    }
    let mut limit = cap.max(1);
    let target = (available - available / 5) as u64;
    while limit > 1 {
        let required = bytes(color, limit, true)
            .saturating_add(bytes(surface, limit, true))
            .saturating_add(mask.map_or(0, |size| bytes(size, limit, true)));
        if required <= target {
            break;
        }
        limit /= 2;
    }
    limit
}

/// Drop top mip levels from a packed RGBA8 mip chain until both dimensions fit
/// within `max_dim` (zero extra filtering work: the chain is already filtered).
fn downscale_mip_chain(
    w: u32,
    h: u32,
    levels: u32,
    mips: &[u8],
    max_dim: u32,
) -> (u32, u32, u32, &[u8]) {
    if levels <= 1 || (w <= max_dim && h <= max_dim) {
        return (w, h, levels, mips);
    }
    let (mut cw, mut ch, mut rem) = (w, h, levels);
    let mut offset = 0usize;
    while (cw > max_dim || ch > max_dim) && rem > 1 {
        let level_bytes = (cw as usize).saturating_mul(ch as usize).saturating_mul(4);
        if offset.saturating_add(level_bytes) >= mips.len() {
            break;
        }
        offset += level_bytes;
        cw = (cw / 2).max(1);
        ch = (ch / 2).max(1);
        rem -= 1;
    }
    (cw, ch, rem, &mips[offset..])
}

/// Box-filter downscale a single-mip RGBA8 image by powers of two until it
/// fits within `max_dim`.
fn downscale_rgba_once<'a>(
    w: u32,
    h: u32,
    rgba: &'a [u8],
    max_dim: u32,
) -> (u32, u32, std::borrow::Cow<'a, [u8]>) {
    if (w <= max_dim && h <= max_dim) || rgba.len() != (w as usize) * (h as usize) * 4 {
        return (w, h, std::borrow::Cow::Borrowed(rgba));
    }
    let (mut cw, mut ch) = (w, h);
    let mut cur = rgba.to_vec();
    while (cw > max_dim || ch > max_dim) && (cw > 1 || ch > 1) {
        let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
        let mut next = vec![0u8; (nw * nh * 4) as usize];
        for y in 0..nh {
            for x in 0..nw {
                let mut acc = [0u32; 4];
                for dy in 0..2 {
                    let sy = (y * 2 + dy).min(ch - 1);
                    for dx in 0..2 {
                        let sx = (x * 2 + dx).min(cw - 1);
                        let o = ((sy * cw + sx) * 4) as usize;
                        for c in 0..4 {
                            acc[c] += cur[o + c] as u32;
                        }
                    }
                }
                let o = ((y * nw + x) * 4) as usize;
                for c in 0..4 {
                    next[o + c] = ((acc[c] + 2) / 4) as u8;
                }
            }
        }
        (cw, ch, cur) = (nw, nh, next);
    }
    (cw, ch, std::borrow::Cow::Owned(cur))
}

#[cfg(test)]
mod texture_budget_tests {
    use super::*;

    /// A ForceField's quads face the camera the frame was rendered with.
    #[test]
    fn a_frames_view_projection_gives_its_cameras_right_and_up() {
        let mut cam = crate::camera::Camera::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        for (offset, ortho) in [(glam::Vec2::ZERO, false), (glam::Vec2::new(0.3, -0.2), false), (glam::Vec2::ZERO, true)] {
            cam.set_rotation(glam::Mat3::from_euler(glam::EulerRot::YXZ, 0.7, -0.4, 0.2));
            cam.ndc_offset = offset;
            if ortho {
                cam.ortho = Some((40.0, Default::default()));
            }
            let [right, up] = screen_axes(cam.view_proj_reverse_z_rel(rect));
            assert!(right.distance(cam.right()) < 1e-4 && up.distance(cam.up()) < 1e-4, "{right} {up}");
        }
    }

    #[test]
    fn surface_reuse_preserves_upload_headroom_and_small_device_limits() {
        let mib = 1 << 20;
        let limit = 256 * mib;
        assert_eq!(surface_trim_bytes(192 * mib - 1, limit, true), None);
        assert_eq!(surface_trim_bytes(192 * mib, limit, true), Some(limit / 10));
        assert_eq!(surface_trim_bytes(205 * mib, limit, true), Some(13 * mib + limit / 10));
        for limited in [false, true] {
            for budget in [32 * mib, 96 * mib, 128 * mib] {
                assert_eq!(surface_trim_bytes(budget / 2 - 1, budget, limited), None);
                assert_eq!(surface_trim_bytes(budget / 2, budget, limited), Some(budget / 10));
            }
            assert_eq!(surface_trim_bytes(320 * mib, 512 * mib, limited), Some(512 * mib / 10));
            assert_eq!(surface_trim_bytes(usize::MAX, usize::MAX, limited), None);
        }
    }

    #[test]
    fn a_returning_view_can_keep_its_detail_until_a_close_up_needs_space() {
        let mib = 1 << 20;
        let limit = 256 * mib;
        let used = 224 * mib;
        assert_eq!(surface_trim_bytes(used, limit, false), None);
        let reclaim = surface_trim_bytes(used, limit, true).unwrap();
        assert!(limit - (used - reclaim) >= roblox_editor_core::mech::SURFACE_REUSE_BYTES);
        assert_eq!(surface_trim_bytes(240 * mib - 1, limit, false), None);
        assert_eq!(surface_trim_bytes(240 * mib, limit, false), Some(16 * mib));
        assert_eq!(surface_trim_bytes(246 * mib, limit, false), Some(22 * mib));
        assert_eq!(surface_trim_bytes(used, 224 * mib, false), Some(64 * mib + 224 * mib / 10));
    }

    #[test]
    fn webgl_keeps_room_for_walls_after_a_large_surface() {
        let hero = (4096, 4096);
        let wall = (1024, 1024);
        assert_eq!(surface_upload_limit(8192, 96 << 20, hero, hero, None), 2048);
        assert_eq!(surface_upload_limit(8192, 53 << 20, wall, wall, None), 8192);
        assert_eq!(surface_upload_limit(4096, 512 << 20, hero, hero, Some(hero)), 4096);
        assert_eq!(surface_upload_limit(4096, 240 << 20, hero, hero, Some(hero)), 2048);
        assert_eq!(surface_upload_limit(4096, 12, hero, hero, Some(hero)), 1);
    }

    #[test]
    fn a_filling_budget_lowers_later_textures_gradually() {
        let budget = 256 << 20;
        let (mut used, mut sides) = (0usize, Vec::new());
        for _ in 0..200 {
            let side = if used * 2 >= budget { shared_upload_side(budget - used).min(1024) } else { 1024 };
            used += (side as usize).pow(2) * 4 * 4 / 3;
            sides.push(side);
        }
        assert!(used < budget && sides.is_sorted_by(|a, b| a >= b), "{sides:?}");
        assert!(sides.iter().filter(|s| **s == 1024).count() >= 28, "{sides:?}");
        assert!(sides[90] >= 256 && sides[199] >= 64, "{sides:?}");
    }

    #[test]
    fn downscale_mip_chain_skips_top_levels() {
        let base = vec![200u8; 64 * 64 * 4];
        let mips = roblox_editor_core::texture::mip_chain(64, 64, &base);
        let levels = mip_levels(64, 64);
        assert_eq!(levels, 7);
        let (w, h, l, slice) = downscale_mip_chain(64, 64, levels, &mips, 16);
        assert_eq!((w, h, l), (16, 16, 5));
        let expected: usize = (0..5).map(|i| ((16usize >> i).max(1)).pow(2) * 4).sum();
        assert_eq!(slice.len(), expected);
        // No-op when already within max_dim.
        let (w2, h2, l2, slice2) = downscale_mip_chain(64, 64, levels, &mips, 64);
        assert_eq!((w2, h2, l2, slice2.len()), (64, 64, 7, mips.len()));
    }

    #[test]
    fn downscale_rgba_once_averages_to_max_dim() {
        let base = vec![100u8; 32 * 16 * 4];
        let (w, h, out) = downscale_rgba_once(32, 16, &base, 8);
        assert_eq!((w, h), (8, 4));
        assert_eq!(out.len(), 8 * 4 * 4);
        assert!(out.iter().all(|&b| b == 100));
    }
}

/// What one part texture slot is drawn from.
struct SlotTextures {
    /// Requested dimensions if the combined allocation had to drop mips.
    limited: Option<((u32, u32), (u32, u32), Option<(u32, u32)>, (u32, u32))>,
    color: wgpu::Texture,
    packed: wgpu::Texture,
    mask: Option<wgpu::Texture>,
    /// Finest fully written mip of the colour, packed and mask textures.
    base: [u32; 3],
}

impl SlotTextures {
    /// Each chain ends with its smallest level, even after a VRAM downgrade.
    /// Visit all maps at the same scale before moving on to finer levels.
    /// A large level can span frames. Only complete levels enter the view.
    fn write_levels(&self, mut batch: surface_staging::Batch<'_>, maps: [&[u8]; 3], sent: usize, room: usize) -> (usize, [u32; 3]) {
        let textures = [Some(&self.color), Some(&self.packed), self.mask.as_ref()];
        let mut ends = maps.map(<[u8]>::len);
        let mut base = textures.map(|t| t.map_or(0, wgpu::Texture::mip_level_count));
        let mut at = 0;
        'levels: for step in 0..*base.iter().max().unwrap() {
            for (i, texture) in textures.iter().enumerate() {
                let Some(t) = texture else { continue };
                let Some(level) = t.mip_level_count().checked_sub(step + 1) else { continue };
                let (w, h) = ((t.width() >> level).max(1), (t.height() >> level).max(1));
                let pitch = w as usize * 4;
                let bytes = pitch * h as usize;
                ends[i] -= bytes;
                if at + bytes > sent {
                    let skip = sent.saturating_sub(at);
                    let left = room.saturating_sub(at.saturating_sub(sent));
                    // A first partial write makes WebGL initialize the entire
                    // level with zeroes. Wait for a fresh budget when it could
                    // hold this level in one upload. Always make progress on
                    // the first level of a resumed job, even with a tiny budget.
                    if step > 0 && at > sent && left < bytes && bytes <= roblox_editor_core::mech::TEXTURE_UPLOAD_BUDGET_BYTES {
                        break 'levels;
                    }
                    // The smallest texel of each map must be defined, and
                    // even a budget below one scanline must make progress.
                    let rows = (left / pitch).max(usize::from(step == 0 || at <= sent)).min((bytes - skip) / pitch);
                    if rows > 0 {
                        let start = ends[i] + skip;
                        batch.write(
                            wgpu::TexelCopyTextureInfo {
                                texture: t, mip_level: level, aspect: wgpu::TextureAspect::All,
                                origin: wgpu::Origin3d { x: 0, y: (skip / pitch) as u32, z: 0 },
                            },
                            &maps[i][start..start + rows * pitch],
                            wgpu::Extent3d { width: w, height: rows as u32, depth_or_array_layers: 1 },
                        );
                    }
                    if skip + rows * pitch < bytes {
                        at += skip + rows * pitch;
                        break 'levels;
                    }
                }
                at += bytes;
                base[i] = level;
            }
        }
        batch.finish();
        (at - sent, base)
    }
}

/// The next part texture upload on this thread replaces slot `index`
/// instead of taking a new one (assets.rs, for EditableImage updates; `None`
/// when the image has none to replace).
pub fn reuse_texture_slot(index: Option<u32>) {
    REUSE_TEXTURE_SLOT.with(|c| c.set(index));
}

#[cfg(test)]
mod sort_tests {
    use super::sort_stable_by;

    #[test]
    fn index_sort_matches_a_stable_in_place_sort() {
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 24
        };
        for n in [0usize, 1, 2, 7, 64, 1000] {
            let v: Vec<(f32, u32)> = (0..n).map(|i| ((next() % 9) as f32, i as u32)).collect();
            let mut a = v.clone();
            a.sort_by(|x, y| y.0.total_cmp(&x.0));
            let mut b = v.clone();
            sort_stable_by(&mut b, |x, y| y.0.total_cmp(&x.0));
            assert_eq!(a, b);
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "windows")))]
mod gles_shader_tests {
    use super::*;
    use wgpu::naga;

    fn compile_gles(wgsl: &str, stage: naga::ShaderStage, entry: &str, version: u16) -> String {
        let module = naga::front::wgsl::parse_str(wgsl)
            .unwrap_or_else(|e| panic!("WGSL parse failed for {entry}: {}", e.emit_to_string(wgsl)));
        let info = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap_or_else(|e| panic!("WGSL validate failed for {entry}: {e:?}"));
        let (module, info) = naga::back::pipeline_constants::process_overrides(
            &module,
            &info,
            Some((stage, entry)),
            &Default::default(),
        )
        .unwrap_or_else(|e| panic!("override resolution failed for {entry}: {e:?}"));
        let mut glsl = String::new();
        let opts = naga::back::glsl::Options {
            version: naga::back::glsl::Version::new_gles(version),
            ..Default::default()
        };
        let pipe = naga::back::glsl::PipelineOptions {
            shader_stage: stage,
            entry_point: entry.to_string(),
            multiview: None,
        };
        let mut writer = naga::back::glsl::Writer::new(
            &mut glsl,
            &module,
            &info,
            &opts,
            &pipe,
            naga::proc::BoundsCheckPolicies::default(),
        )
        .unwrap_or_else(|e| panic!("GLSL ES {version} writer init failed for {entry}: {e:?}"));
        writer
            .write()
            .unwrap_or_else(|e| panic!("GLSL ES {version} write failed for {entry}: {e:?}"));
        glsl
    }

    fn count_samplers(glsl: &str) -> usize {
        glsl.lines()
            .filter(|l| {
                let t = l.trim_start();
                t.starts_with("uniform ") && t.contains("sampler")
            })
            .count()
    }

    #[test]
    fn surface_reflection_both_mobile_profiles_fit_their_sampler_budgets() {
        for (tight, budget) in [(true, 11), (true, 13), (false, 16)] {
            let limits = wgpu::Limits {
                max_sampled_textures_per_shader_stage: budget,
                ..wgpu::Limits::downlevel_defaults()
            };
            let history = surface_reflection::supported(&limits);
            assert_eq!(history, budget >= 13);
            for (storage, version) in [(false, 300), (true, 320)] {
                let src = shader_source_opt(true, tight, storage, false, false, history)
                    .replace("const VIEWPORT_SAMPLES: i32 = 4;", "const VIEWPORT_SAMPLES: i32 = 1;");
                assert_eq!(src.contains("var glass_scene:"), history);
                assert_eq!(src.contains("fn glass_scene_at("), !tight);
                let gl = crate::gpu_caps::gl_shader(&single_sample_shader(src));
                // Include the shared-scene camera's linear passes.
                for entry in ["fs_part", "fs_part_cutout_test", "fs_terrain", "fs_part_enc",
                    "fs_part_opaque_low", "fs_part_opaque_shadowed", "fs_terrain_enc", "fs_ssao_down"] {
                    let glsl = compile_gles(&gl, naga::ShaderStage::Fragment, entry, version);
                    let count = count_samplers(&glsl);
                    assert!(count <= budget as usize, "GLES {version} {entry} needs {count}/{budget} units");
                }
            }
        }
    }

    #[test]
    fn tight_bindings_fragment_shaders_fit_powervr_13_units() {
        // Test both GLES 3.00 (no SSBOs) and GLES 3.20 (SSBOs enabled, e.g.
        // PowerVR Rogue GE8320 OpenGL ES 3.2) using `gl_shader` directly so
        // any missing GLES rewrite (such as `textureNumLevels`) fails here.
        for (storage_lights, gles_ver) in [(false, 300u16), (true, 320u16)] {
            let src = shader_source(true, true, storage_lights, false)
                .replace("const VIEWPORT_SAMPLES: i32 = 4;", "const VIEWPORT_SAMPLES: i32 = 1;");
            let gl_src = crate::gpu_caps::gl_shader(&single_sample_shader(src));
            for entry in [
                "fs_part",
                "fs_part_enc",
                "fs_part_cutout_test",
                "fs_part_opaque_low",
                "fs_part_opaque_shadowed",
                "fs_decal_low_enc",
                "fs_decal_low_shadowed_enc",
                "fs_terrain",
                "fs_terrain_enc",
                "fs_grass",
                "fs_water",
                "fs_sky",
                "fs_post",
                "fs_ssao_down",
                "fs_ssao",
                "fs_ssao_blur_x",
                "fs_ssao_blur_y",
                "fs_ssao_apply",
            ] {
                let glsl = compile_gles(&gl_src, naga::ShaderStage::Fragment, entry, gles_ver);
                let n = count_samplers(&glsl);
                assert!(
                    n <= 13,
                    "tight GLES {gles_ver} fragment shader `{entry}` (storage={storage_lights}) uses {n} texture image units (> 13 PowerVR limit)"
                );
                // Guard against ARM Mali GLSL ES 3.00 `S0032: no default precision defined for variable 'vec4[4]'`
                // on non-const local vector arrays (top-level `const` tables compile cleanly on Mali).
                for line in glsl.lines() {
                    let t = line.trim();
                    if t.starts_with("const ") {
                        continue;
                    }
                    assert!(
                        !t.contains("vec4[") && !t.contains("vec3[") && !t.contains("vec2["),
                        "fragment shader `{entry}` emitted non-const GLES vec array that triggers Mali S0032: {t}"
                    );
                    assert!(
                        !t.starts_with("invariant "),
                        "fragment shader `{entry}` emitted illegal GLES `invariant` input qualifier: {t}"
                    );
                }
            }
            for entry in [
                "vs_part",
                "vs_terrain",
                "vs_grass",
                "vs_water",
                "vs_sky",
                "vs_post",
                "vs_line",
            ] {
                let glsl = compile_gles(&gl_src, naga::ShaderStage::Vertex, entry, gles_ver);
                assert!(!glsl.is_empty());
            }
        }
    }

    #[test]
    fn gles320_shaders_pass_glslang_validator() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        if Command::new("glslangValidator").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_err() {
            return;
        }
        let check = |label: &str, stage: naga::ShaderStage, glsl: &str| {
            let ext = match stage {
                naga::ShaderStage::Vertex => "vert",
                naga::ShaderStage::Fragment => "frag",
                naga::ShaderStage::Compute => "comp",
                _ => unreachable!(),
            };
            let mut child = Command::new("glslangValidator")
                .args(["--stdin", "-S", ext])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("spawn glslangValidator");
            child.stdin.as_mut().unwrap().write_all(glsl.as_bytes()).unwrap();
            let out = child.wait_with_output().unwrap();
            if !out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                panic!("glslangValidator failed for {label} ({ext}):\n{stdout}\n{stderr}\n--- GLSL ---\n{glsl}");
            }
        };
        for (storage_lights, gles_ver) in [(false, 300u16), (true, 320u16)] {
            let src = shader_source(true, true, storage_lights, false)
                .replace("const VIEWPORT_SAMPLES: i32 = 4;", "const VIEWPORT_SAMPLES: i32 = 1;");
            let gl_src = crate::gpu_caps::gl_shader(&single_sample_shader(src));
            for entry in ["vs_part", "vs_terrain", "vs_grass", "vs_water", "vs_sky", "vs_post", "vs_line"] {
                let glsl = compile_gles(&gl_src, naga::ShaderStage::Vertex, entry, gles_ver);
                check(&format!("shader.wgsl:{entry} (ES {gles_ver}, ssbo={storage_lights})"), naga::ShaderStage::Vertex, &glsl);
            }
            for entry in [
                "fs_part",
                "fs_part_enc",
                "fs_part_cutout_test",
                "fs_part_opaque_low",
                "fs_part_opaque_shadowed",
                "fs_decal_low_enc",
                "fs_decal_low_shadowed_enc",
                "fs_terrain",
                "fs_terrain_enc",
                "fs_grass",
                "fs_water",
                "fs_sky",
                "fs_post",
                "fs_line",
                "fs_ssao_down",
                "fs_ssao",
                "fs_ssao_blur_x",
                "fs_ssao_blur_y",
                "fs_ssao_apply",
            ] {
                let glsl = compile_gles(&gl_src, naga::ShaderStage::Fragment, entry, gles_ver);
                check(&format!("shader.wgsl:{entry} (ES {gles_ver}, ssbo={storage_lights})"), naga::ShaderStage::Fragment, &glsl);
            }
        }
        let postfx_src = crate::gpu_caps::gl_shader(include_str!("postfx.wgsl"));
        for gles_ver in [300u16, 320u16] {
            check(&format!("postfx:vs_post (ES {gles_ver})"), naga::ShaderStage::Vertex, &compile_gles(&postfx_src, naga::ShaderStage::Vertex, "vs_post", gles_ver));
            for entry in ["fs_bloom_extract", "fs_bloom_down", "fs_bloom_up", "fs_sunrays_march", "fs_sunrays_radial", "fs_blur_down", "fs_fx_composite", "fs_blur_1d", "fs_dof_cheap", "fs_dof_down_v", "fs_dof_coc_filter", "fs_dof_edge_fatten", "fs_dof_fixup_coc", "fs_dof_bokeh_far", "fs_dof_bokeh_near", "fs_dof_tent", "fs_image_process"] {
                check(&format!("postfx:{entry} (ES {gles_ver})"), naga::ShaderStage::Fragment, &compile_gles(&postfx_src, naga::ShaderStage::Fragment, entry, gles_ver));
            }
            let combined = format!("{}\n{}", include_str!("postfx.wgsl"), include_str!("postfx_depth.wgsl"))
                .replace("texture_depth_multisampled_2d", "texture_depth_2d");
            let depth_src = crate::gpu_caps::gl_shader(&combined);
            for entry in ["fs_sunrays_depth", "fs_dof_cheap_prep", "fs_dof_far_down_h", "fs_dof_near_down_h", "fs_dof_resolve_far", "fs_dof_resolve_near"] {
                check(&format!("postfx_depth:{entry} (ES {gles_ver})"), naga::ShaderStage::Fragment, &compile_gles(&depth_src, naga::ShaderStage::Fragment, entry, gles_ver));
            }
            let base = single_sample_shader(
                shader_source(true, true, gles_ver >= 320, false)
                    .replace("const VIEWPORT_SAMPLES: i32 = 4;", "const VIEWPORT_SAMPLES: i32 = 1;"),
            );
            let clouds_src = crate::gpu_caps::gl_shader(&single_sample_shader(crate::clouds::shader(&base)));
            for (stage, entry) in [
                (naga::ShaderStage::Vertex, "vs_clouds"),
                (naga::ShaderStage::Fragment, "fs_clouds_bsm"),
                (naga::ShaderStage::Fragment, "fs_clouds_cover"),
                (naga::ShaderStage::Fragment, "fs_clouds_wind"),
                (naga::ShaderStage::Fragment, "fs_clouds_up"),
                (naga::ShaderStage::Fragment, "fs_clouds_sky"),
            ] {
                check(&format!("clouds:{entry} (ES {gles_ver})"), stage, &compile_gles(&clouds_src, stage, entry, gles_ver));
            }
            let ff_src = crate::gpu_caps::gl_shader(&crate::forcefield::shader_source(1));
            for (stage, entry) in [
                (naga::ShaderStage::Vertex, "vs_shell"),
                (naga::ShaderStage::Fragment, "fs_shell"),
                (naga::ShaderStage::Vertex, "vs_vortex"),
                (naga::ShaderStage::Fragment, "fs_vortex"),
                (naga::ShaderStage::Vertex, "vs_sparkle"),
                (naga::ShaderStage::Fragment, "fs_sparkle"),
            ] {
                check(&format!("forcefield:{entry} (ES {gles_ver})"), stage, &compile_gles(&ff_src, stage, entry, gles_ver));
            }
        }
    }

    #[test]
    fn postfx_gles300_no_mali_s0032_vec_arrays() {
        let src = crate::gpu_caps::gl_shader(include_str!("postfx.wgsl"));
        for gles_ver in [300u16, 320u16] {
            let vs = compile_gles(&src, naga::ShaderStage::Vertex, "vs_post", gles_ver);
            for line in vs.lines() {
                let t = line.trim();
                if t.starts_with("const ") {
                    continue;
                }
                assert!(
                    !t.contains("vec2["),
                    "vs_post emitted non-const vec2 array on GLES {gles_ver}: {t}"
                );
            }
            for entry in [
                "fs_bloom_extract",
                "fs_bloom_down",
                "fs_bloom_up",
                "fs_sunrays_march",
                "fs_sunrays_radial",
                "fs_blur_down",
                "fs_fx_composite",
                "fs_blur_1d",
                "fs_dof_cheap",
                "fs_dof_down_v",
                "fs_dof_coc_filter",
                "fs_dof_edge_fatten",
                "fs_dof_fixup_coc",
                "fs_dof_bokeh_far",
                "fs_dof_bokeh_near",
                "fs_dof_tent",
                "fs_image_process",
            ] {
                let glsl = compile_gles(&src, naga::ShaderStage::Fragment, entry, gles_ver);
                assert!(!glsl.is_empty());
                if entry == "fs_dof_fixup_coc" {
                    for line in glsl.lines() {
                        assert!(
                            !line.contains("vec2[4]"),
                            "fs_dof_fixup_coc still emitted vec2[4]: {line}"
                        );
                    }
                }
            }
            let combined = format!(
                "{}\n{}",
                include_str!("postfx.wgsl"),
                include_str!("postfx_depth.wgsl")
            )
            .replace("texture_depth_multisampled_2d", "texture_depth_2d");
            let depth_src = crate::gpu_caps::gl_shader(&combined);
            for entry in [
                "fs_sunrays_depth",
                "fs_dof_cheap_prep",
                "fs_dof_far_down_h",
                "fs_dof_near_down_h",
                "fs_dof_resolve_far",
                "fs_dof_resolve_near",
            ] {
                let glsl = compile_gles(&depth_src, naga::ShaderStage::Fragment, entry, gles_ver);
                assert!(!glsl.is_empty());
            }
        }
    }
}

#[cfg(test)]
mod pipeline_binder_tests {
    use super::PipelineBinder;

    #[test]
    fn binder_sets_pipeline_only_on_transitions() {
        // Dummy pipeline tokens. The binder compares by address, so draws reference the same slot.
        let pipes = [[1u8, 0, 0, 0], [2, 0, 0, 0]];
        // (slot, setter count after the draw): first draw, alternation, then repeats of the
        // bound pipeline (rows 3-4). A static/dynamic buffer switch reuses the pipeline, so it
        // is a repeat here: the binder never re-sets for a same-slot draw.
        let table = [(0, 1), (0, 1), (1, 2), (0, 3), (0, 3), (1, 4)];
        let mut binder = PipelineBinder::new();
        let mut bound = Vec::new();
        for (step, &(slot, sets)) in table.iter().enumerate() {
            binder.bind(&pipes[slot], |p| bound.push(*p));
            assert_eq!(bound.len(), sets, "setter count after draw {step}");
        }
        assert_eq!(bound, [pipes[0], pipes[1], pipes[0], pipes[1]]);

        let mut fresh = PipelineBinder::new();
        let mut fresh_sets = 0;
        fresh.bind(&pipes[0], |_| fresh_sets += 1);
        assert_eq!(fresh_sets, 1);
    }
}
