//! Terrain water drawn like Studio's high-quality water shader (the
//! SmoothWater FS with GBufferColor / GBufferDepth; see
//! docs/MECHANICS.md "Round 24: water"): the scene behind the surface shows
//! through, bent by the ripples and blended toward the lit WaterColor by
//! depth; the sky reflects by the Fresnel term; the sun glints off the
//! animated normal maps (PlatformContent textures/water/normal_01..25.dds,
//! or our own frames from procedural.rs where that content is absent); two
//! crossing sine waves move the surface.
//!
//! The pass runs after the opaque scene, reading a copy of its colour and
//! its (multisampled) depth, so it tests depth itself and has no depth
//! attachment shared with that snapshot. A separate depth attachment orders
//! overlapping water surfaces. See-through parts are drawn after it.

use egui_wgpu::wgpu;

/// The pass's uniforms (`WaterParams` in shader.wgsl).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct WaterRaw {
    /// x wave number (rad / stud), y phase (rad), z amplitude (studs), w frame blend.
    pub wave: [f32; 4],
    /// x frame a, y frame b (array layers), z depth scale (/ stud), w depth offset.
    pub frames: [f32; 4],
    /// xy target size (pixels), z wave fade (/ stud), w the near plane.
    pub view: [f32; 4],
    /// rgb linear Terrain.WaterColor, w max(Terrain.WaterReflectance, 0.0).
    pub color_refl: [f32; 4],
}

/// What a frame's water needs from the place (Terrain and time).
#[derive(Clone, Copy, Debug, Default)]
pub struct WaterLook {
    /// Seconds since the view started (animation).
    pub time: f32,
    pub wave_size: f32,
    pub wave_speed: f32,
    pub transparency: f32,
}

pub const FRAMES: u32 = 25;
pub(crate) const SIZE: u32 = 256;

/// Studio advances the phase by the distance travelled since the last
/// frame, so changing WaterWaveSpeed never restarts or jumps the animation.
#[derive(Default)]
pub(crate) struct WaterClock {
    last_time: f32,
    travel: f64,
}

impl WaterClock {
    pub(crate) fn advance(&mut self, look: WaterLook) -> f64 {
        if look.time < self.last_time {
            *self = Self::default();
        }
        self.travel += f64::from((look.time - self.last_time) * look.wave_speed.max(0.0));
        self.last_time = look.time;
        self.travel
    }
}

fn wave_params(size: f32, travel: f64) -> (f32, f32, f64) {
    use roblox_editor_core::mech;
    let wavelength = (size.max(0.0).sqrt() * mech::WATER_WAVELENGTH_SCALE).max(mech::WATER_MIN_WAVELENGTH);
    let k = std::f32::consts::TAU / wavelength;
    let phase = (travel as f32 * k) % std::f32::consts::TAU;
    // normal_25 is the endpoint of the last blend. Loop back to normal_01.
    let frame = (travel / mech::WATER_NORMAL_PERIOD).fract() * f64::from(FRAMES - 1);
    (k, phase, frame)
}

/// The two normal frames that `wave_params`' frame time blends.
fn shown(t: f64) -> [u32; 2] {
    let a = t.floor() as u32 % FRAMES;
    [a, (a + 1) % FRAMES]
}

#[test]
fn wave_speed_changes_preserve_phase_and_wrap_all_normal_intervals() {
    let mut clock = WaterClock::default();
    let mut w = WaterLook { time: 1.0, wave_speed: 10.0, ..Default::default() };
    let travel = clock.advance(w);
    assert_eq!(wave_params(0.0, travel).2, 12.0);
    w.time = 3.0;
    w.wave_speed = 0.0;
    assert_eq!(clock.advance(w), travel);
    w.time = 5.0;
    w.wave_speed = 5.0;
    assert_eq!(wave_params(1.0, clock.advance(w)).2, 0.0);
    assert_eq!(wave_params(0.25, 0.0).0, 2.0 * wave_params(1.0, 0.0).0);
    w.time = 0.0;
    assert_eq!(clock.advance(w), 0.0);
}

pub struct WaterPass {
    pipeline: std::sync::OnceLock<wgpu::RenderPipeline>,
    terrain_pipeline: std::sync::OnceLock<wgpu::RenderPipeline>,
    layout: wgpu::PipelineLayout,
    hdr: wgpu::TextureFormat,
    samples: u32,
    pub bgl: wgpu::BindGroupLayout,
    pub buf: wgpu::Buffer,
    sampler: wgpu::Sampler,
    depth_sampler: Option<wgpu::Sampler>,
}

impl WaterPass {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        device: &wgpu::Device,
        globals: &wgpu::BindGroupLayout,
        textures: &wgpu::BindGroupLayout,
        probe: Option<&wgpu::BindGroupLayout>,
        hdr: wgpu::TextureFormat,
        samples: u32,
    ) -> Self {
        let frag = |binding: u32, ty: wgpu::BindingType| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::VERTEX,
            ty,
            count: None,
        };
        let gl = crate::gpu_caps::depth_loads_as_float(device);
        let mut entries = vec![
            frag(
                0,
                wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
            ),
            frag(
                1,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2Array,
                    multisampled: false,
                },
            ),
            frag(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            frag(
                3,
                wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
            ),
            frag(
                4,
                wgpu::BindingType::Texture {
                    sample_type: crate::gpu_caps::depth_sample_type(device),
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: samples > 1,
                },
            ),
        ];
        let depth_sampler = gl.then(|| {
            entries.push(crate::gpu_caps::depth_sampler_layout_entry(5));
            crate::gpu_caps::depth_nearest_sampler(device)
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("water"),
            entries: &entries,
        });
        let layout = if let Some(probe_bgl) = probe {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("water probe"),
                bind_group_layouts: &[Some(globals), Some(textures), Some(&bgl), Some(probe_bgl)],
                immediate_size: 0,
            })
        } else {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("water"),
                bind_group_layouts: &[Some(globals), Some(textures), Some(&bgl)],
                immediate_size: 0,
            })
        };
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("water"),
            size: std::mem::size_of::<WaterRaw>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("water normals"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            // Mipmapped: far ripples average out instead of shimmering.
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: roblox_editor_core::mech::TEXTURE_ANISOTROPY,
            ..Default::default()
        });
        WaterPass {
            pipeline: std::sync::OnceLock::new(),
            terrain_pipeline: std::sync::OnceLock::new(),
            layout,
            hdr,
            samples,
            bgl,
            buf,
            sampler,
            depth_sampler,
        }
    }

    fn build_pipeline(
        &self,
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        buffers: &[Option<wgpu::VertexBufferLayout>],
        label: &str,
        vs: &str,
    ) -> wgpu::RenderPipeline {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(&self.layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some(vs),
                compilation_options: Default::default(),
                buffers,
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Greater),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: self.samples,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_water"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.hdr,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        })
    }

    /// The two water layouts compile independently on a change of sample count.
    pub(crate) fn used(&self) -> bool {
        self.pipeline.get().is_some()
    }

    pub(crate) fn terrain_used(&self) -> bool {
        self.terrain_pipeline.get().is_some()
    }

    pub fn pipeline(
        &self,
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        buffers: &[Option<wgpu::VertexBufferLayout>],
    ) -> &wgpu::RenderPipeline {
        self.pipeline.get_or_init(|| self.build_pipeline(device, shader, buffers, "water", "vs_water"))
    }

    /// Compact 1-buffer pipeline for streamed terrain water chunks (`vs_terrain_water`).
    pub fn terrain_pipeline(
        &self,
        device: &wgpu::Device,
        shader: &wgpu::ShaderModule,
        buffers: &[Option<wgpu::VertexBufferLayout>],
    ) -> &wgpu::RenderPipeline {
        self.terrain_pipeline
            .get_or_init(|| self.build_pipeline(device, shader, buffers, "terrain water", "vs_terrain_water"))
    }

    /// The bind group for one render target (its scene copy and depth).
    pub fn bind(
        &self,
        device: &wgpu::Device,
        normals: &wgpu::TextureView,
        scene: &wgpu::TextureView,
        depth: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        use wgpu::BindingResource as B;
        let mut entries = vec![
            wgpu::BindGroupEntry { binding: 0, resource: self.buf.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: B::TextureView(normals) },
            wgpu::BindGroupEntry { binding: 2, resource: B::Sampler(&self.sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: B::TextureView(scene) },
            wgpu::BindGroupEntry { binding: 4, resource: B::TextureView(depth) },
        ];
        if let Some(ref depth_sampler) = self.depth_sampler {
            entries.push(wgpu::BindGroupEntry { binding: 5, resource: B::Sampler(depth_sampler) });
        }
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("water"),
            layout: &self.bgl,
            entries: &entries,
        })
    }

    /// This frame's uniforms.
    pub fn uniforms(&self, look: &WaterLook, size: [u32; 2], travel: f64, color_refl: [f32; 4]) -> WaterRaw {
        let (k, phase, t) = wave_params(look.wave_size, travel);
        let [a, b] = shown(t);
        // Depth blend toward the water colour (Studio's CB3[2], updateWater
        // Studio): cover = clamp(depth × T / (1990 T + 10) + 1 − T), T
        // the transparency: at 0.3 a 50-stud bottom shows 28 %, the sky
        // under 500 studs of water 6 %.
        let clear = look.transparency.clamp(0.0, 1.0);
        let scale = clear / (1990.0 * clear + 10.0);
        WaterRaw {
            wave: [k, phase, look.wave_size.max(0.0), t.fract() as f32],
            frames: [a as f32, b as f32, scale, 1.0 - clear],
            view: [size[0] as f32, size[1] as f32, roblox_editor_core::mech::WATER_WAVE_FADE, roblox_editor_core::mech::NEAR],
            color_refl,
        }
    }
}

/// Preserve the authored roughness and normal channels at each distance.
/// Generate only the tail when a content pack omits smaller mip levels.
fn append_normal_frame(data: &mut Vec<u8>, mut size: u32, mut levels: impl Iterator<Item = Vec<u8>>) {
    let mut level = levels.next().expect("water frame has a base level");
    loop {
        data.extend_from_slice(&level);
        if size == 1 {
            break;
        }
        level = levels.next().unwrap_or_else(|| halve(&level, size));
        size /= 2;
    }
}

#[test]
fn water_preserves_authored_roughness_and_completes_partial_mip_chains() {
    let mut data = Vec::new();
    let base = [0, 130, 0, 126].repeat(16);
    let authored = [51, 120, 0, 121].repeat(4);
    append_normal_frame(&mut data, 4, [base.clone(), authored.clone()].into_iter());
    assert_eq!(&data[..64], base);
    assert_eq!(&data[64..80], authored);
    assert_eq!(&data[80..], &authored[..4]);
}

/// The 25 normal map frames as one mipmapped array: Studio's, or ours (procedural.rs)
/// when any of them is missing. Made when water is first in a scene, and shared by the
/// passes of every sample count.
#[derive(Default)]
pub(crate) struct WaterNormals {
    array: Option<NormalArray>,
    /// Counts the arrays made, so that a target knows when its bind group is old.
    made: u32,
}

struct NormalArray {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Our own frames while some are missing. None: complete, or Studio's.
    ours: Option<OwnFrames>,
    studio: bool,
}

struct OwnFrames {
    frames: crate::procedural::WaterFrames,
    /// The layers uploaded, a bit each.
    there: u32,
    /// Layers made off this thread.
    done: Finished,
}

type Finished = std::sync::Arc<std::sync::Mutex<Vec<(u32, Vec<u8>)>>>;

impl WaterNormals {
    /// The frames and their count (`made`), with the two that a picture at `travel` blends in place. The others
    /// follow from the workers, long before the animation reaches them; one that is late
    /// is made here.
    pub(crate) fn ready(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, travel: f64) -> (&wgpu::TextureView, u32) {
        // Studio's content can arrive in the background (`studio-extra.pack.gz` on wasm32).
        if !self.array.as_ref().is_some_and(|array| array.studio) {
            if let Some(data) = studio_frames() {
                let array = NormalArray::new(device, SIZE, None, true);
                for (layer, frame) in (0..).zip(&data) {
                    array.write(queue, layer, frame);
                }
                self.array = Some(array);
                self.made += 1;
            }
        }
        let shown = shown(wave_params(0.0, travel).2);
        let array = self.array.get_or_insert_with(|| {
            // Phones and weak web GPUs get our frames at half size: a quarter
            // of the 8.7 MB (the shader samples by UV, any size tiles alike).
            let constrained = crate::gpu_caps::web_constrained_gpu() || cfg!(any(target_os = "android", target_os = "ios"));
            let size = if constrained { SIZE / 2 } else { SIZE };
            let done = Finished::default();
            make_elsewhere(size, (2..FRAMES).map(|i| (shown[0] + i) % FRAMES).collect(), done.clone());
            self.made += 1;
            NormalArray::new(device, size, Some(OwnFrames { frames: crate::procedural::WaterFrames::new(size), there: 0, done }), false)
        });
        if let Some(mut ours) = array.ours.take() {
            let mut finished = std::mem::take(&mut *ours.done.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            for layer in shown {
                if ours.there & 1 << layer == 0 && !finished.iter().any(|(made, _)| *made == layer) {
                    finished.push((layer, ours.frames.frame(layer)));
                }
            }
            for (layer, frame) in finished {
                if ours.there & 1 << layer == 0 {
                    array.write(queue, layer, &frame);
                    ours.there |= 1 << layer;
                }
            }
            array.ours = (ours.there != (1 << FRAMES) - 1).then_some(ours);
        }
        (&array.view, self.made)
    }
}

impl NormalArray {
    fn new(device: &wgpu::Device, size: u32, ours: Option<OwnFrames>, studio: bool) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("water normals"),
            size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: crate::gpu_caps::safe_d2_array_layers(device, FRAMES) },
            mip_level_count: 32 - size.leading_zeros(),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        NormalArray { texture, view, ours, studio }
    }

    /// Uploads one frame and its mips.
    fn write(&self, queue: &wgpu::Queue, layer: u32, mut frame: &[u8]) {
        for mip_level in 0..self.texture.mip_level_count() {
            let side = self.texture.width() >> mip_level;
            let (level, smaller) = frame.split_at((side * side * 4) as usize);
            frame = smaller;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: layer },
                    aspect: wgpu::TextureAspect::All,
                },
                level,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(side * 4), rows_per_image: Some(side) },
                wgpu::Extent3d { width: side, height: side, depth_or_array_layers: 1 },
            );
        }
    }
}

/// Studio's frames with their mips, if all of them are there.
fn studio_frames() -> Option<Vec<Vec<u8>>> {
    (1..=FRAMES)
        .map(|i| {
            let id = format!("rbxasset://textures/water/normal_{i:02}.dds");
            let levels = roblox_editor_core::texture::decode_dds_mips(&roblox_editor_core::assets::read_local_bytes(&id, None)?).ok()?;
            levels.first().filter(|img| img.width == SIZE && img.height == SIZE)?;
            let mut frame = Vec::new();
            append_normal_frame(&mut frame, SIZE, levels.into_iter().map(|img| img.pixels));
            Some(frame)
        })
        .collect()
}

/// Makes `layers` in this order on another thread.
#[cfg(not(target_arch = "wasm32"))]
fn make_elsewhere(size: u32, layers: Vec<u32>, done: Finished) {
    roblox_editor_core::asset_work::spawn(move || {
        let frames = crate::procedural::WaterFrames::new(size);
        for layer in layers {
            let frame = frames.frame(layer);
            done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((layer, frame));
        }
    });
}

/// Has the decode workers make `layers` in this order, one job each, so that textures
/// take their turn between them. Without workers `ready` makes each when it is shown.
#[cfg(target_arch = "wasm32")]
fn make_elsewhere(size: u32, layers: Vec<u32>, done: Finished) {
    use roblox_editor_core::offload::{available, kind, run, Outcome, Slot};
    roblox_editor_core::task::spawn_local(async move {
        for layer in layers {
            if !available() {
                return;
            }
            let _slot = Slot::acquire().await;
            let Outcome::Done(frame) = run(kind::WATER, &[], size << 8 | layer).await else { return };
            done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((layer, frame));
        }
    });
}

/// A decode worker's part of `make_elsewhere`.
pub(crate) fn offloaded(args: u32) -> Result<Vec<u8>, String> {
    thread_local! {
        static FRAMES_OF: std::cell::RefCell<Option<(u32, crate::procedural::WaterFrames)>> = const { std::cell::RefCell::new(None) };
    }
    let (size, layer) = (args >> 8, args & 0xff);
    if ![SIZE, SIZE / 2].contains(&size) || layer >= FRAMES {
        return Err("water: no such frame".into());
    }
    FRAMES_OF.with_borrow_mut(|kept| {
        let (_, frames) = kept
            .take_if(|(of, _)| *of == size)
            .unwrap_or_else(|| (size, crate::procedural::WaterFrames::new(size)));
        let frame = frames.frame(layer);
        *kept = Some((size, frames));
        Ok(frame)
    })
}

#[test]
fn a_worker_makes_the_same_water() {
    let here = crate::procedural::WaterFrames::new(SIZE / 2);
    for layer in [0, 7, FRAMES - 1] {
        assert_eq!(offloaded((SIZE / 2) << 8 | layer).unwrap(), here.frame(layer));
    }
    assert!(offloaded(SIZE << 8 | FRAMES).is_err());
    assert!(offloaded(64 << 8).is_err());
}

/// A 2× box-filtered mip of a square RGBA8 image (linear: normal data).
fn halve(src: &[u8], s: u32) -> Vec<u8> {
    let h = s / 2;
    let mut out = vec![0u8; (h * h * 4) as usize];
    for y in 0..h {
        for x in 0..h {
            for c in 0..4 {
                let at = |xx: u32, yy: u32| src[((yy * s + xx) * 4 + c) as usize] as u32;
                let v = at(2 * x, 2 * y) + at(2 * x + 1, 2 * y) + at(2 * x, 2 * y + 1) + at(2 * x + 1, 2 * y + 1);
                out[((y * h + x) * 4 + c) as usize] = ((v + 2) / 4) as u8;
            }
        }
    }
    out
}

#[test]
fn fs_water_uses_exact_reverse_z_occlusion_and_reciprocal_w_linear_depth() {
    let src = include_str!("shader.wgsl");
    let fs_start = src.find("fn fs_water(").expect("fs_water entry point");
    let fs_body = &src[fs_start..fs_start + 3500];
    // Preserve WGSL `@builtin(position)` reciprocal-W -> linear depth conversion
    // so thickness at 10.0 studs over a 10.2-stud floor is 0.2 studs (not 10.1).
    assert!(fs_body.contains("let view_d = 1.0 / in.clip.w;"));
    // Exact reverse-Z occlusion test matching `CompareFunction::Greater` with
    // zero stud bias (prevents buried water voxels bleeding through terrain).
    assert!(fs_body.contains("if (scene_z0 >= in.clip.z)"));
    assert!(!fs_body.contains("view_d - 0.05"));
    // Screen-space UV derivatives must be evaluated before the non-uniform discard.
    let dpdx_pos = fs_body.find("dpdx(uv0)").expect("dpdx(uv0)");
    let discard_pos = fs_body.find("discard;").expect("discard");
    assert!(dpdx_pos < discard_pos, "UV derivatives must precede discard");

    // Verify numeric shallow-water occlusion & linear thickness math directly.
    let near = roblox_editor_core::mech::NEAR;
    let test_fragment = |water_d: f32, opaque_d: f32| -> Option<f32> {
        let clip_z = near / water_d;
        let clip_w = 1.0 / water_d;
        let scene_z = near / opaque_d;
        if scene_z >= clip_z {
            return None;
        }
        let view_d = 1.0 / clip_w;
        let scene_d0 = near / scene_z.max(1e-7);
        Some((scene_d0.min(500.0) - view_d).max(0.0))
    };
    // Water in front of shallow 10.2-stud floor: visible with 0.2-stud thickness.
    let thick = test_fragment(10.0, 10.2).expect("water at 10.0 over 10.2 floor must draw");
    assert!((thick - 0.2).abs() < 1e-4, "expected 0.2 thickness, got {thick}");
    // Buried water 0.02 studs behind opaque sand: must be occluded (previously bled through).
    assert!(test_fragment(10.0, 9.98).is_none(), "buried water must be occluded");
    // Coplanar water and opaque surface: occluded (matches CompareFunction::Greater).
    assert!(test_fragment(10.0, 10.0).is_none(), "coplanar water must be occluded");
}
