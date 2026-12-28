use egui_wgpu::wgpu;
use super::is_powervr_legacy_vulkan_gpu;
#[cfg(not(target_arch = "wasm32"))]
use super::GpuCaps;

/// Backends/drivers where all `wgpu` calls should stay serialized on the main
/// thread (`render_thread::set_inline(true)`, no background `lightgrid-build`
/// `mapped_at_creation` staging buffers, no background mip/pipeline threads):
/// - OpenGL (`wgpu::Backend::Gl`): `wgpu-hal` guards the single GL context
///   behind an `AdapterContext` lock (`wglMakeCurrent` / `eglMakeCurrent`)
///   that panics after 1 s of cross-thread contention on Windows WGL.
/// - PowerVR Rogue and A/B-Series Vulkan drivers (e.g. `PowerVR B-Series
///   BXM-8-256` driver `25.1@6715691`): concurrent `render_thread` submits +
///   main-thread/worker buffer allocations can trip `DeviceError::Unexpected`
///   (`GPU device lost: Unexpected error variant`).
pub fn single_context_backend_for(backend: wgpu::Backend, name: &str) -> bool {
    backend == wgpu::Backend::Gl
        || (backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(name))
}

pub fn single_context_backend(device: &wgpu::Device) -> bool {
    let info = device.adapter_info();
    single_context_backend_for(info.backend, &info.name)
}

/// OpenGL: GLSL has no `textureLoad` from depth textures (naga's GLSL
/// writer refuses it), so there depth textures are bound as unfilterable
/// float textures (WebGPU allows both for a depth format) and the shaders
/// read `.x` (see [`depth_as_float`]).
pub fn depth_loads_as_float(device: &wgpu::Device) -> bool {
    device.adapter_info().backend == wgpu::Backend::Gl
}

/// OpenGL: wgpu-hal picks a texture's GL target from its layer count, so a
/// one-layer texture meant to be viewed as `texture_2d_array` becomes a
/// GL_TEXTURE_2D and the array view of it reads nothing. Such textures get
/// a second (unused) layer there.
pub fn single_layer_arrays_break(device: &wgpu::Device) -> bool {
    device.adapter_info().backend == wgpu::Backend::Gl
}

/// OpenGL/GLES: `wgpu-hal` chooses a `D2` texture's GL target from its
/// dimensions and layer count:
/// - `layers == 1` -> `GL_TEXTURE_2D`
/// - square texture with `layers % 6 == 0` -> `GL_TEXTURE_CUBE_MAP` (6) or
///   `GL_TEXTURE_CUBE_MAP_ARRAY` (12, 18, 24, 48, ...).
/// Neither can be bound as `TextureViewDimension::D2Array` (`GL_TEXTURE_2D_ARRAY`),
/// so on `Backend::Gl` bump `1 -> 2` and multiples of 6 (`n -> n + 1`, within
/// `max_texture_array_layers`).
pub fn safe_d2_array_layers(device: &wgpu::Device, layers: u32) -> u32 {
    safe_d2_array_layers_for(
        device.adapter_info().backend,
        layers,
        device.limits().max_texture_array_layers,
    )
}

pub fn safe_d2_array_layers_for(backend: wgpu::Backend, layers: u32, max_layers: u32) -> u32 {
    if backend != wgpu::Backend::Gl {
        return layers;
    }
    let layers = layers.max(2);
    if layers.is_multiple_of(6) && layers < max_layers {
        layers + 1
    } else {
        layers
    }
}

/// Nearest-neighbor, non-filtering sampler for reading depth textures on
/// OpenGL / GLES. GLES 3.2 §8.17 requires explicit nearest filtering on
/// depth textures without comparison; a samplerless `texelFetch` leaves GL's
/// default linear/mipmap filters in effect (since `wgpu-hal`'s GLES backend
/// omits `TextureSampleType::Depth` from its default-filter reset), making
/// the texture incomplete and returning `0.0` on strict drivers (Adreno,
/// ANGLE, WebGL2).
pub fn depth_nearest_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("gles depth nearest"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    })
}

/// Bind group layout entry for a GLES nearest-neighbor depth sampler.
pub fn depth_sampler_layout_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::NonFiltering),
        count: None,
    }
}

/// The sample type for a depth texture binding read with `textureLoad`.
pub fn depth_sample_type(device: &wgpu::Device) -> wgpu::TextureSampleType {
    if depth_loads_as_float(device) {
        wgpu::TextureSampleType::Float { filterable: false }
    } else {
        wgpu::TextureSampleType::Depth
    }
}

/// Devices whose uniform buffer binding limit is under 40 KiB (e.g. WebGL2 on
/// iOS Safari / Apple GPU where `GL_MAX_UNIFORM_BLOCK_SIZE = 16384`) pack
/// `mat_params` into 960 vec4s (15,360 B): 128 material layers + 32² detile
/// noise + 32² Wang tile, instead of 2560 vec4s (40,960 B).
pub fn compact_mat_params(device: &wgpu::Device) -> bool {
    device.limits().max_uniform_buffer_binding_size < 2560 * 16
}

/// `src` for this device: unchanged except on OpenGL, where its depth
/// textures become float ones ([`depth_as_float`]) and each texture keeps
/// one sampler (GLSL combines them; naga refuses a texture sampled with two
/// in one entry point): the materials' low-quality sampler (anisotropy 2)
/// becomes the studs sampler.
pub fn shader_for(device: &wgpu::Device, src: &str) -> String {
    let mut out = if depth_loads_as_float(device) { gl_shader(src) } else { src.to_owned() };
    if device.limits().max_storage_buffers_per_shader_stage == 0 {
        out = rewrite_texture_num_levels(out);
    }
    if isotropic(&device.adapter_info()) {
        out = slanted(out);
    }
    out
}

/// Mesa's software renderer samples with given gradients as if every sampler had no
/// anisotropy: a floor or a rug seen at a slant is one blur a few studs away, in every
/// picture made on a server without a graphics card.
fn isotropic(info: &wgpu::AdapterInfo) -> bool {
    info.name.to_ascii_lowercase().contains("llvmpipe")
}

/// `src` with the surfaces' maps filtered along the slant by the shader itself, with as
/// many samples as the samplers' own anisotropy may take. The low-quality materials
/// keep their plain samples.
fn slanted(src: String) -> String {
    // Use the same software anisotropy for direct and adjusted surface UVs.
    let mut out = src;
    for map in ["tex, tex_sampler", "surface_tex, tex_sampler", "emissive_tex, tex_sampler"] {
        out = out.replace(
            &format!("textureSample({map}, pd.uv)"),
            &format!("slanted_map({map}, pd.uv, dpdx(pd.uv), dpdy(pd.uv))"),
        );
        out = out.replace(&format!("textureSampleGrad({map},"), &format!("slanted_map({map},"));
    }
    for map in ["mat_albedo", "mat_surface", "mat_emission"] {
        out = out.replace(&format!("textureSampleGrad({map}, studs_sampler,"), &format!("slanted_layer({map}, studs_sampler,"));
    }
    for (name, kind, at, layer) in [("slanted_map", "texture_2d", "", ""), ("slanted_layer", "texture_2d_array", " layer: i32,", " layer,")] {
        if out.contains(&format!("{name}(")) {
            out.push_str(&format!(
                "
fn {name}(map: {kind}<f32>, filtering: sampler, uv: vec2<f32>,{at} dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {{
    let size = vec2<f32>(textureDimensions(map));
    let x = length(dx * size);
    let y = length(dy * size);
    let taps = clamp(ceil(max(x, y) / max(min(x, y), 1.0) - 0.05), 1.0, {most:?});
    if (taps < 2.0) {{
        return textureSampleGrad(map, filtering, uv,{layer} dx, dy);
    }}
    let along = select(dy, dx, x > y);
    let gx = select(dx, dx / taps, x > y);
    let gy = select(dy / taps, dy, x > y);
    var sum = vec4<f32>(0.0);
    for (var tap = 0.5; tap < taps; tap += 1.0) {{
        sum += textureSampleGrad(map, filtering, uv + along * (tap / taps - 0.5),{layer} gx, gy);
    }}
    return sum / taps;
}}
",
                most = f32::from(roblox_editor_core::mech::TEXTURE_ANISOTROPY),
            ));
        }
    }
    out
}

fn rewrite_texture_num_levels(src: String) -> String {
    src.replace(
        "f32(textureNumLevels(sky_tex))",
        "(floor(log2(max(f32(textureDimensions(sky_tex).x), 1.0))) + 1.0)",
    )
    .replace(
        "f32(textureNumLevels(indoor_tex))",
        "(floor(log2(max(f32(textureDimensions(indoor_tex).x), 1.0))) + 1.0)",
    )
}

/// [`shader_for`]'s OpenGL rewrite: depth textures become float textures,
/// low-quality material sampling reuses `studs_sampler`, `textureNumLevels`
/// is lowered to `floor(log2(textureDimensions(...).x)) + 1` (naga rejects
/// `Features::TEXTURE_LEVELS` on all OpenGL ES versions including ES 3.2,
/// even when SSBOs are supported), `@invariant` is stripped (OpenGL/GLES
/// never uses a depth prepass, and naga emits illegal `invariant gl_FragCoord;`
/// in fragment shaders sharing a vertex output struct, which PowerVR GLES 3.2
/// rejects), and multisampled textures / `@builtin(sample_index)` are lowered
/// to single-sample because OpenGL / WebGL2 devices never use sampled MSAA
/// (`sampled_msaa() == false`) and WebGL2 contexts often lack
/// `MULTISAMPLED_SHADING`.
pub fn gl_shader(src: &str) -> String {
    let mut out = rewrite_texture_num_levels(
        depth_as_float(src)
            .replace("@invariant ", "")
            .replace(" @invariant", "")
            .replace("@invariant", "")
            .replace(", low_material_sampler,", ", studs_sampler,")
            .replace("texture_multisampled_2d<f32>", "texture_2d<f32>")
            .replace(", @builtin(sample_index) s: u32", "")
            .replace("vec2<i32>(p.xy), i32(s)", "vec2<i32>(p.xy), 0")
            .replace("textureLoad(ssao_depth_ms, pixel, i)", "textureLoad(ssao_depth_ms, pixel, 0)")
            .replace("textureLoad(ssao_depth_ms, p, sample)", "textureLoad(ssao_depth_ms, p, 0)"),
    );
    // GLES 3.2 §8.17: sample every Depth32Float texture through an explicit
    // Nearest/NonFiltering sampler instead of samplerless `texelFetch`.
    out = gl_sample_depth_with_sampler(
        out,
        "@group(2) @binding(4) var scene_depth: texture_2d<f32>;",
        "@group(2) @binding(5) var water_depth_sampler: sampler;",
        &["scene_depth"],
        "water_depth_sampler",
    );
    out = gl_sample_depth_with_sampler(
        out,
        "@group(1) @binding(0) var ssao_depth_ms: texture_2d<f32>;",
        "@group(1) @binding(3) var ssao_depth_sampler: sampler;",
        &["ssao_depth_ms"],
        "ssao_depth_sampler",
    );
    if !out.contains("@group(2) @binding(1) var fx_unused:") {
        out = gl_sample_depth_with_sampler(
            out,
            "@group(2) @binding(0) var fx_depth_ms: texture_2d<f32>;",
            "@group(2) @binding(1) var fx_depth_sampler: sampler;",
            &["fx_depth_ms"],
            "fx_depth_sampler",
        );
    }
    out = gl_sample_depth_with_sampler(
        out,
        "@group(0) @binding(10) var refractive_depth: texture_2d<f32>;",
        "@group(0) @binding(11) var wg_depth_sampler: sampler;",
        &["scene_depth", "refractive_depth"],
        "wg_depth_sampler",
    );
    if !out.contains("var depth_sampler:") {
        out = gl_sample_depth_with_sampler(
            out,
            "@group(0) @binding(1) var depth_tex: texture_2d<f32>;",
            "@group(0) @binding(2) var depth_sampler: sampler;",
            &["depth_tex"],
            "depth_sampler",
        );
    }
    out
}

fn gl_sample_depth_with_sampler(
    mut src: String,
    decl_anchor: &str,
    sampler_decl: &str,
    tex_names: &[&str],
    sampler_name: &str,
) -> String {
    let Some(decl_pos) = src.find(decl_anchor) else {
        return src;
    };
    let insert_at = decl_pos + decl_anchor.len();
    src.insert_str(insert_at, &format!("\n{sampler_decl}"));
    for &name in tex_names {
        let mut at = 0;
        while let Some(rel) = src[at..].find("textureLoad(") {
            let start = at + rel;
            let open = start + "textureLoad(".len();
            let mut depth = 1usize;
            let mut close = None;
            let mut commas = Vec::new();
            for (j, c) in src[open..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = Some(open + j);
                            break;
                        }
                    }
                    ',' if depth == 1 => commas.push(open + j),
                    _ => {}
                }
            }
            let Some(close) = close else { break };
            if commas.len() < 2 {
                at = open;
                continue;
            }
            let arg0 = src[open..commas[0]].trim();
            if arg0 != name {
                at = open;
                continue;
            }
            let coord = src[commas[0] + 1..commas[1]].trim().to_owned();
            let mut end = close + 1;
            if src[end..].starts_with(".x") {
                end += 2;
            }
            let replacement = format!(
                "textureSampleLevel({name}, {sampler_name}, (vec2<f32>({coord}) + 0.5) / vec2<f32>(textureDimensions({name})), 0.0).x"
            );
            src.replace_range(start..end, &replacement);
            at = start + replacement.len();
        }
    }
    src
}

/// Rewrite WGSL's depth textures as float textures: `texture_depth_2d` ->
/// `texture_2d<f32>`, `texture_depth_multisampled_2d` ->
/// `texture_multisampled_2d<f32>`, and each `textureLoad(name, ..)` of one
/// gets `.x` (the depth). Only loads are rewritten: these shaders never
/// sample or compare their depth textures.
pub fn depth_as_float(src: &str) -> String {
    let mut names: Vec<String> = Vec::new();
    for line in src.lines() {
        let line = line.trim_start();
        if !(line.contains(": texture_depth_2d") || line.contains(": texture_depth_multisampled_2d")) {
            continue;
        }
        let Some(var) = line.find("var") else { continue };
        let rest = &line[var + 3..];
        let rest = match rest.strip_prefix('<') {
            Some(r) => &r[r.find('>').map_or(0, |i| i + 1)..],
            None => rest,
        };
        let name = rest.trim_start().split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("");
        if !name.is_empty() {
            names.push(name.to_owned());
        }
    }
    let mut out = src
        .replace("texture_depth_multisampled_2d", "texture_multisampled_2d<f32>")
        .replace("texture_depth_2d", "texture_2d<f32>");
    for name in &names {
        let mut at = 0;
        while let Some(i) = out[at..].find("textureLoad(") {
            let open = at + i + "textureLoad(".len();
            let arg = out[open..].trim_start();
            let ident_end = arg.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(arg.len());
            if &arg[..ident_end] != name.as_str() {
                at = open;
                continue;
            }
            let mut depth = 1;
            let mut close = open;
            for (j, c) in out[open..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            close = open + j;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            out.insert_str(close + 1, ".x");
            at = close + 1;
        }
    }
    out
}

/// Poll a wgpu future to completion: on native backends adapter, device
/// and error-scope futures are ready when first polled.
pub fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

/// Fast 16x16 offscreen 3D Reverse-Z render self-test for OpenGL / GLES drivers.
///
/// Some mobile GLES drivers (e.g. PowerVR B-Series BXM-8-256 on OpenGL ES 3.2)
/// initialize without errors and render 2D UI + the skybox at 60 FPS while
/// silently dropping all 3D geometry draws. This probe mirrors Roblox editor's exact
/// scene pass — instanced `draw_indexed` with non-zero `first_instance`,
/// `Depth32Float` Reverse-Z (`Clear(0.0)` + `GreaterEqual`), an empty `@group(2)`
/// bind group in `tight_bindings` mode, and a `CompareFunction::Equal` sky pass
/// — then reads back the 16x16 color buffer to confirm the centered 3D quad
/// occluded the sky.
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_gles_3d_render(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
) -> Result<(), String> {
    use wgpu::util::DeviceExt as _;

    const WGSL: &str = r#"
struct ProbeGlobals {
    vp: mat4x4<f32>,
};
@group(0) @binding(0) var<uniform> g: ProbeGlobals;

struct PartOut {
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_part(@location(0) pos: vec3<f32>, @location(1) inst_color: vec4<f32>, @location(2) inst_offset: vec4<f32>) -> PartOut {
    var o: PartOut;
    o.clip = g.vp * vec4<f32>(pos + inst_offset.xyz, 1.0);
    o.color = inst_color;
    return o;
}

@fragment
fn fs_part(in: PartOut) -> @location(0) vec4<f32> {
    return in.color;
}

struct SkyOut {
    @builtin(position) @invariant pos: vec4<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    let x = f32(i32(i & 1u) * 4 - 1);
    let y = f32(i32(i >> 1u) * 4 - 1);
    var o: SkyOut;
    o.pos = vec4<f32>(x, y, 0.0, 1.0);
    return o;
}

@fragment
fn fs_sky(_in: SkyOut) -> @location(0) vec4<f32> {
    return vec4<f32>(0.05, 0.5, 1.0, 1.0);
}
"#;

    let size = 16u32;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let caps = GpuCaps::of_adapter(adapter, device);
    let src = shader_for(device, WGSL);
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("roblox-editor 3d render probe"),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });

    let view = glam::Mat4::look_at_rh(glam::Vec3::new(0.0, 0.0, 4.0), glam::Vec3::ZERO, glam::Vec3::Y);
    let proj = glam::Mat4::perspective_infinite_reverse_rh(1.0, 1.0, 0.1);
    let vp: [[f32; 4]; 4] = (proj * view).to_cols_array_2d();
    let ubuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("probe globals"),
        contents: bytemuck::bytes_of(&vp),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    let bgl0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("probe bgl0"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        }],
    });
    let bg0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("probe bg0"),
        layout: &bgl0,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: ubuf.as_entire_binding(),
        }],
    });
    let empty_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("probe empty bgl"),
        entries: &[],
    });
    let empty_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("probe empty bg"),
        layout: &empty_bgl,
        entries: &[],
    });
    let layout = if caps.tight_bindings() {
        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("probe layout tight"),
            bind_group_layouts: &[Some(&bgl0), Some(&empty_bgl), Some(&empty_bgl)],
            immediate_size: 0,
        })
    } else {
        device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("probe layout"),
            bind_group_layouts: &[Some(&bgl0)],
            immediate_size: 0,
        })
    };

    let verts: [[f32; 3]; 4] = [
        [-1.0, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ];
    let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
    // Instance 0 is off-screen/black; instance 1 is centered bright red.
    // Drawing `1..2` verifies non-zero `first_instance` handling on GLES.
    let instances: [[f32; 8]; 2] = [
        [0.0, 0.0, 0.0, 1.0, 100.0, 100.0, 0.0, 0.0],
        [1.0, 0.05, 0.05, 1.0, 0.0, 0.0, 0.0, 0.0],
    ];
    let vbuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("probe verts"),
        contents: bytemuck::cast_slice(&verts),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let ibuf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("probe indices"),
        contents: bytemuck::cast_slice(&indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    let inst_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("probe instances"),
        contents: bytemuck::cast_slice(&instances),
        usage: wgpu::BufferUsages::VERTEX,
    });

    let part_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("probe part"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_part"),
            compilation_options: Default::default(),
            buffers: &[
                Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                }),
                Some(wgpu::VertexBufferLayout {
                    array_stride: 32,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![1 => Float32x4, 2 => Float32x4],
                }),
            ],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_part"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let sky_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("probe sky"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_sky"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Equal),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_sky"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });

    let color_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe color"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("probe depth"),
        size: wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let color_view = color_tex.create_view(&Default::default());
    let depth_view = depth_tex.create_view(&Default::default());
    let row = 256u32;
    let read_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("probe readback"),
        size: u64::from(row * size),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("probe encoder"),
    });
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("probe pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &bg0, &[]);
        if caps.tight_bindings() {
            pass.set_bind_group(1, &empty_bg, &[]);
            pass.set_bind_group(2, &empty_bg, &[]);
        }
        pass.set_pipeline(&part_pipe);
        pass.set_vertex_buffer(0, vbuf.slice(..));
        pass.set_vertex_buffer(1, inst_buf.slice(..));
        pass.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint16);
        pass.draw_indexed(0..6, 0, 1..2);

        pass.set_pipeline(&sky_pipe);
        pass.draw(0..3, 0..1);
    }
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &color_tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &read_buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size),
            },
        },
        wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);

    let slice = read_buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("3D render probe poll failed: {e}"))?;
    rx.recv()
        .map_err(|_| "3D render probe readback channel closed".to_owned())?
        .map_err(|e| format!("3D render probe map_async failed: {e}"))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("3D render probe get_mapped_range failed: {e}"))?;
    let px = |x: u32, y: u32| -> [u8; 4] {
        let o = (y * row + x * 4) as usize;
        [mapped[o], mapped[o + 1], mapped[o + 2], mapped[o + 3]]
    };
    let center = px(size / 2, size / 2);
    let corner = px(1, 1);
    drop(mapped);
    read_buf.unmap();
    color_tex.destroy();
    depth_tex.destroy();
    read_buf.destroy();
    vbuf.destroy();
    ibuf.destroy();
    inst_buf.destroy();
    ubuf.destroy();

    if let Some(err) = pop_error_scope(scope) {
        return Err(format!("3D render probe validation error: {err}"));
    }
    let part_ok = center[0] >= 180 && center[2] <= 80;
    let sky_ok = corner[2] >= 180 && corner[0] <= 80;
    if !part_ok || !sky_ok {
        return Err(format!(
            "3D Reverse-Z render probe failed on {} ({:?}): center={center:?} (expected red part), corner={corner:?} (expected blue sky)",
            caps.name, caps.backend
        ));
    }
    Ok(())
}

/// Pop a wgpu error scope without deadlocking `BrowserWebGpu`.
///
/// On native backends and WebGL2 (`wgpu-core`), `scope.pop()` resolves on the
/// first poll. On `BrowserWebGpu`, `GPUDevice.popErrorScope()` returns a JS
/// Promise that cannot resolve while the main thread blocks, so we hand pending
/// scopes to `spawn_local` and log any error asynchronously.
pub fn pop_error_scope(scope: wgpu::ErrorScopeGuard) -> Option<wgpu::Error> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        block_on(scope.pop())
    }
    #[cfg(target_arch = "wasm32")]
    {
        use std::future::Future as _;
        let mut fut = Box::pin(scope.pop());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(err) => err,
            std::task::Poll::Pending => {
                roblox_editor_core::task::spawn_local(async move {
                    if let Some(err) = fut.await {
                        log::error!("wgpu async error scope: {err}");
                    }
                });
                None
            }
        }
    }
}
