use egui_wgpu::wgpu;

/// OpenGL (`wgpu::Backend::Gl`) serializes every call behind a single
/// `AdapterContext` lock (`wglMakeCurrent` / `eglMakeCurrent`) that panics
/// after 1 s of contention on Windows WGL ("Could not lock adapter context").
/// Off-thread `wgpu` work adds context-switch overhead with no parallelism
/// and risks deadlocking/panicking against slow shader compiles or draws, so
/// callers keep all `wgpu` calls on the main thread when this is true.
pub fn single_context_backend(device: &wgpu::Device) -> bool {
    device.adapter_info().backend == wgpu::Backend::Gl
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
    let mut out = src;
    for map in ["tex, tex_sampler", "surface_tex, tex_sampler", "emissive_tex, tex_sampler"] {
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
    rewrite_texture_num_levels(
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
    )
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
