struct VIn {
    @location(0) ndc: vec2<f32>,
    @location(1) depth: f32,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) world: vec3<f32>,
    @location(5) dist: f32,
    @location(6) normal: vec3<f32>,
    @location(7) look: vec2<f32>,
};
struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) depth: f32,
    @location(3) light: vec3<f32>,
    @location(4) dist: f32,
    // 1 for particles / beams / trails (clip-space input), 0 for GUIs.
    @location(5) @interpolate(flat) fx: f32,
    @location(6) @interpolate(flat) alpha_mul: f32,
    @location(7) uv2: vec2<f32>,
    @location(8) @interpolate(flat) blend: f32,
    @location(9) @interpolate(flat) soft: vec2<f32>,
    // The clip w (view depth) at the pixel, for soft particles; also > 0
    // for SurfaceGuis (`vs_surface`), whose depth is the pixel's own.
    @location(10) vw: f32,
    @location(11) beam_sun: vec3<f32>,
    @location(12) world: vec3<f32>,
    @location(13) beam_grid: f32,
};
// Studio's soft-particle depth texture holds view depth / 500
// (ParticleCustomFS_Soft: depth × 500; ParticleCustomVS_Soft: min(w − ZOffset,
// 500 − fade)).
const SOFT_DEPTH_MAX: f32 = 500.0;
// fog: the scene's (shader.wgsl g.fog: start, end or exp2 terms, mode);
// fog_rgb: its colour, linear; e_on: tone curve e, on, the near plane.
// casc / sphere / rect: the sun's shadow cascades (shader.wgsl g.sun_*);
// sun: x Realistic, y sunDist, z hybridLerpSlope, w shadows on.
// Effects (FxFrame): vp the reverse-Z view-projection, cam the camera (w 1:
// light check), amb (w: local lights), outdoor, lamp (the sun), env:
// effects::SceneLight's terms.
// World GUIs (Studio CB0[13..17] + CB0[21].w): gui_amb (rgb AmbientColor,
// w LightConfig0.w cap), gui_sky (SkyAmbient), gui_lamp0 (Lamp0Color),
// gui_lamp1 (Lamp1Color), gui_sun_dir (-Lamp0Dir).
struct Tone { curve: vec4<f32>, e_on: vec4<f32>, fog: vec4<f32>, fog_rgb: vec4<f32>, casc: array<mat4x4<f32>, 4>, sphere: array<vec4<f32>, 4>, rect: array<vec4<f32>, 4>, grid: vec4<f32>, sun: vec4<f32>,
    vp: mat4x4<f32>, cam: vec4<f32>, amb: vec4<f32>, outdoor: vec4<f32>, lamp: vec4<f32>, env: vec4<f32>, right: vec4<f32>, cam_back: vec4<f32>,
    gui_amb: vec4<f32>, gui_sky: vec4<f32>, gui_lamp0: vec4<f32>, gui_lamp1: vec4<f32>, gui_sun_dir: vec4<f32> };
// render.rs LightRaw / shader.wgsl Light.
struct Light { pos_range: vec4<f32>, color: vec4<f32>, dir: vec4<f32>, extra: vec4<f32>, surface_u: vec4<f32>, surface_v: vec4<f32> };
@group(0) @binding(0) var scene_depth: texture_depth_multisampled_2d;
@group(0) @binding(10) var refractive_depth: texture_depth_multisampled_2d;
@group(0) @binding(1) var<uniform> tone: Tone;
@group(0) @binding(2) var sun_atlas: texture_2d<f32>;
@group(0) @binding(3) var sun_grid: texture_3d<f32>;
@group(0) @binding(4) var sun_sampler: sampler;
@group(0) @binding(5) var<storage, read> lights: array<Light>;
// effects::Glass (FxGlass) and each effect's list of the ones in front.
struct Glass { x: vec4<f32>, y: vec4<f32>, z: vec4<f32>, pos: vec4<f32> };
@group(0) @binding(6) var<storage, read> glass: array<Glass>;
@group(0) @binding(7) var<storage, read> glass_idx: array<u32>;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(2) @binding(0) var detail_tex: texture_2d<f32>;
@group(2) @binding(1) var detail_samp: sampler;
@group(3) @binding(0) var warp_tex: texture_2d<f32>;
@group(3) @binding(1) var warp_samp: sampler;
// SurfaceGuis' placements this frame (SurfacePlace), by slot.
struct Place { clip: array<vec4<f32>, 3>, rel: array<vec4<f32>, 3> };
@group(0) @binding(8) var<storage, read> places: array<Place>;
// Studio LightMapTexture (s6): 3D voxel local light radiance (rgb * a * 120).
@group(0) @binding(9) var local_grid: texture_3d<f32>;

@vertex
fn vs(v: VIn) -> VOut {
    var o: VOut;
    o.pos = vec4<f32>(v.ndc, 0.5, 1.0);
    o.fx = 0.0;
    o.alpha_mul = 1.0;
    o.uv2 = v.uv;
    o.blend = 0.0;
    o.soft = v.look;
    o.vw = 0.0;
    o.uv = v.uv;
    o.color = v.color;
    o.depth = v.depth;
    let ndotl = dot(v.normal, tone.gui_sun_dir.xyz);
    o.light = tone.gui_lamp0.rgb * clamp(ndotl, 0.0, 1.0) + tone.gui_lamp1.rgb * clamp(-ndotl, 0.0, 1.0);
    o.beam_sun = v.world + v.normal * 6.0;
    o.beam_grid = ndotl;
    o.world = v.world;
    o.dist = v.dist;
    return o;
}

// A SurfaceGui's kept canvas vertex (SurfaceVertex), projected by its
// GUI's placement: clipped at the near plane and interpolated
// perspective-correctly by the GPU (Studio UITransformedLitFogVSShadowed).
struct SurfaceIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) slot: u32,
};
@vertex
fn vs_surface(v: SurfaceIn) -> VOut {
    var o: VOut;
    let s = places[v.slot];
    o.pos = s.clip[0] * v.pos.x + s.clip[1] * v.pos.y + s.clip[2];
    o.vw = o.pos.w;
    o.fx = 0.0;
    o.alpha_mul = 1.0;
    o.uv = v.uv;
    o.uv2 = v.uv;
    o.blend = 0.0;
    o.color = v.color;
    o.depth = 0.0;
    let rel_pos = s.rel[0].xyz * v.pos.x + s.rel[1].xyz * v.pos.y + s.rel[2].xyz;
    let world = tone.cam.xyz + rel_pos;
    let u_len = length(s.rel[0].xyz);
    let v_len = length(s.rel[1].xyz);
    let u_dir = select(vec3<f32>(1.0, 0.0, 0.0), s.rel[0].xyz / u_len, u_len > 1e-8);
    let v_dir = select(vec3<f32>(0.0, -1.0, 0.0), s.rel[1].xyz / v_len, v_len > 1e-8);
    let n_raw = cross(v_dir, u_dir);
    let n_len = length(n_raw);
    let n = select(vec3<f32>(0.0, 0.0, 1.0), n_raw / n_len, n_len > 1e-8);
    let ndotl = dot(n, tone.gui_sun_dir.xyz);
    o.soft = vec2<f32>(s.rel[0].w, s.rel[1].w);
    o.light = tone.gui_lamp0.rgb * clamp(ndotl, 0.0, 1.0) + tone.gui_lamp1.rgb * clamp(-ndotl, 0.0, 1.0);
    o.beam_sun = world + n * 6.0;
    o.beam_grid = ndotl;
    o.world = world;
    o.dist = length(rel_pos);
    return o;
}

// ------------------------------------------------------------ effect light
// effects::SceneLight on the GPU (Studio lights effects on the GPU:
// ParticleLightingVS / FS into the "Emitter Lighting Atlas", TrailFSLight
// at the pixel). Same terms, same order as the CPU reference.

// The light grid at p, trilinear (SceneLight::grid): x skylight, y sun;
// 1 beyond its border or before the first grid.
fn fx_grid(p: vec3<f32>) -> vec2<f32> {
    if (tone.grid.w <= 0.0) { return vec2<f32>(1.0); }
    let q = (p / FX_VOXEL - tone.grid.xyz).xzy / vec3<f32>(textureDimensions(sun_grid));
    if (any(abs(q - vec3<f32>(0.5)) >= vec3<f32>(FX_GRID_BORDER))) { return vec2<f32>(1.0); }
    return textureSampleLevel(sun_grid, sun_sampler, q, 0.0).rg;
}

// One local light without N·L (SceneLight::local).
fn fx_local(l: Light, p: vec3<f32>) -> vec3<f32> {
    let range = l.pos_range.w;
    var source = l.pos_range.xyz;
    if (l.color.w > 1.5) {
        let rel = p - source;
        source += l.surface_u.xyz * clamp(dot(rel, l.surface_u.xyz), -l.surface_u.w, l.surface_u.w)
            + l.surface_v.xyz * clamp(dot(rel, l.surface_v.xyz), -l.surface_v.w, l.surface_v.w);
    }
    let to = source - p;
    let d = length(to);
    let reach = range + FX_LOCAL_REACH;
    if (range <= 0.0 || d >= reach) { return vec3<f32>(0.0); }
    let dir = to / max(d, 1e-4);
    var k = FX_LOCAL_SLOPE * (reach - d);
    if (l.color.w > 0.5) {
        let c = dot(-dir, l.dir.xyz);
        let cone = clamp((c - l.dir.w) / max(1.0 - l.dir.w, 1e-3), 0.0, 1.0);
        k *= select(cone, cone * cone, tone.sun.x >= 0.5);
        if (l.color.w > 1.5 && c < 0.0) { k = 0.0; }
    }
    return l.color.rgb / FX_LIGHT_INTENSITY * k;
}

// Radiance shares the sky grid's voxel coordinates. Its texture also
// holds directional tiles in the upper layers, beyond the sky volume.
fn sample_local_grid(q: vec3<f32>) -> vec4<f32> {
    let size = vec3<f32>(textureDimensions(sun_grid));
    let at = min(q * size, size - vec3<f32>(0.5));
    return textureSampleLevel(local_grid, sun_sampler, at / vec3<f32>(textureDimensions(local_grid)), 0.0);
}

// The light at p (SceneLight::at): min(ambient + sky + local, cap) per
// channel (ParticleLightingFS), then the sun × the voxel sun.
// Shadowed local lights (`extra.z > 0.5`) are occluded against opaque walls
// using the 3D voxel `local_grid` when `p` is inside its bounds.
fn fx_scene(p: vec3<f32>, g: vec2<f32>) -> vec3<f32> {
    var c = tone.amb.rgb + tone.outdoor.rgb * g.x + tone.env.rgb * g.x;
    let n = u32(tone.amb.w);
    // Soft bakes every local light into this filtered volume. Sample it at
    // the strip row or particle's lighting point, including unshadowed lights.
    // The analytic approximation below misses the voxel falloff at the edge
    // of a light and cannot distinguish two nearby samples at equal distance.
    // Realistic may have no local volume, even with a valid sun grid.
    if (n > 0u && tone.sun.x < 0.5 && tone.grid.w > 0.0) {
        let q = (p / FX_VOXEL - tone.grid.xyz).xzy / vec3<f32>(textureDimensions(sun_grid));
        if (all(abs(q - vec3<f32>(0.5)) < vec3<f32>(FX_GRID_BORDER))) {
            let lm = sample_local_grid(q);
            let local = lm.rgb * (lm.a * 120.0);
            return min(c + local, vec3<f32>(FX_LIGHT_CAP)) + tone.lamp.rgb * g.y;
        }
    }
    var unshadowed = vec3<f32>(0.0);
    var shadowed = vec3<f32>(0.0);
    for (var i = 0u; i < n; i++) {
        let l = lights[i];
        let contrib = fx_local(l, p);
        if (l.extra.z > 0.5) {
            shadowed += contrib;
        } else {
            unshadowed += contrib;
        }
    }
    if (any(shadowed > vec3<f32>(0.0)) && tone.grid.w > 0.0) {
        let q = (p * 0.25 - tone.grid.xyz).xzy / vec3<f32>(textureDimensions(sun_grid));
        if (all(abs(q - vec3<f32>(0.5)) < vec3<f32>(FX_GRID_BORDER))) {
            let lm = sample_local_grid(q);
            let grid_local = lm.rgb * (lm.a * 120.0);
            // Gate shadowed lights by voxel wall-occluded radiance so lights behind walls don't leak.
            shadowed = min(shadowed, grid_local * 1.25);
        }
    }
    c += unshadowed + shadowed;
    return min(c, vec3<f32>(FX_LIGHT_CAP)) + tone.lamp.rgb * g.y;
}

// Look::light: Brightness × (1 − w) + the scene's light × w.
fn fx_look(look: vec4<f32>, lit: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(look.x) + lit * look.y;
}

// ROBLOX_EDITOR_FX_LIGHT_CHECK: the CPU's light against the GPU's.
fn fx_checked(o: ptr<function, VOut>, gpu: vec3<f32>, cpu: vec3<f32>) {
    if (tone.cam.w > 0.5 && any(abs(gpu - cpu) > vec3<f32>(2e-3) + abs(cpu) * 2e-3)) {
        (*o).color = vec4<f32>(1.0, 0.0, 1.0, 1.0);
        (*o).light = vec3<f32>(1.0);
        (*o).beam_sun = vec3<f32>(0.0);
        (*o).uv = vec2<f32>(FX_WHITE_UV);
        (*o).uv2 = vec2<f32>(FX_WHITE_UV);
    }
}

// Whether the segment from o (length len along unit d) enters the box
// (effects::Glass::hit).
fn fx_hit(g: Glass, o: vec3<f32>, d: vec3<f32>, len: f32) -> bool {
    let rel = o - g.pos.xyz;
    let lo = vec3<f32>(dot(g.x.xyz, rel), dot(g.y.xyz, rel), dot(g.z.xyz, rel));
    let ld = vec3<f32>(dot(g.x.xyz, d), dot(g.y.xyz, d), dot(g.z.xyz, d));
    let half = vec3<f32>(g.x.w, g.y.w, g.z.w);
    var t0 = 0.0;
    var t1 = len;
    for (var i = 0; i < 3; i++) {
        if (abs(ld[i]) < 1e-6) {
            if (abs(lo[i]) > half[i]) { return false; }
        } else {
            let a = (-half[i] - lo[i]) / ld[i];
            let b = (half[i] - lo[i]) / ld[i];
            t0 = max(t0, min(a, b));
            t1 = min(t1, max(a, b));
            if (t0 > t1) { return false; }
        }
    }
    return true;
}

// How much of an effect at p shows through the glass in front of it
// (GlassSet::transmit; Studio sorts see-through parts and effects together).
fn fx_transmit(p: vec3<f32>, list: vec2<u32>) -> f32 {
    var t = 1.0;
    if (list.y == 0u) { return t; }
    let seg = p - tone.cam.xyz;
    let len = length(seg);
    let d = seg / max(len, 1e-6);
    for (var i = 0u; i < list.y; i++) {
        let g = glass[glass_idx[list.x + i]];
        if (fx_hit(g, tone.cam.xyz, d, len)) { t *= 1.0 - g.pos.w; }
    }
    return t;
}

// Studio Play hides fragments behind a refractive surface even where
// opaque geometry remains visible through it. Test after ZOffset so a
// single sloping beam can cross the waterline.
fn fx_behind_surface(pos: vec4<f32>) -> bool {
    if (tone.cam_back.w == 0.0) { return false; }
    return pos.z < textureLoad(refractive_depth, vec2<i32>(floor(pos.xy)), 0);
}

fn fx_clip(p: vec3<f32>) -> vec4<f32> {
    var c = tone.vp * vec4<f32>(p - tone.cam.xyz, 1.0);
    if (c.w == 0.0) { c.w = -1e-6; }
    return c;
}

fn toward_cam(p: vec3<f32>) -> vec3<f32> {
    let d = tone.cam.xyz - p;
    let l = length(d);
    return select(vec3<f32>(0.0), d / l, l > 0.0);
}

struct StripIn {
    @location(0) pos: vec3<f32>,
    @location(1) zoff: f32,
    @location(2) at: vec3<f32>,
    @location(3) color: vec4<f32>,
    @location(4) uv: vec2<f32>,
    @location(5) look: vec4<f32>,
    @location(6) check: vec3<f32>,
    @location(7) glass: vec2<u32>,
    @location(8) face: vec4<f32>,
    @location(9) scroll: f32,
};

// Beams, trails and constraints (TrailVSLightUnified): world position, the
// row moved ZOffset toward the camera. Beam lighting uses the original position.
@vertex
fn vs_strip(v: StripIn) -> VOut {
    var o: VOut;
    var p = v.pos;
    var at = v.at;
    if (v.face.w != 0.0) {
        // FaceCamera: across tangent × (camera − p), else the camera's right
        // (glam normalize_or).
        let c = cross(v.face.xyz, tone.cam.xyz - p);
        let rcp = 1.0 / length(c);
        let side = select(tone.right.xyz, c * rcp, rcp > 0.0 && rcp < 3.0e38);
        p += side * v.face.w;
    }
    let world = p;
    if (v.zoff != 0.0) {
        let s = toward_cam(at) * v.zoff;
        p += s;
        at += s;
    }
    let c = fx_clip(p);
    o.pos = c;
    o.depth = c.z;
    o.vw = c.w;
    o.fx = 1.0;
    o.alpha_mul = v.look.w;
    o.uv = vec2<f32>(v.uv.x, v.uv.y - v.scroll);
    o.uv2 = o.uv;
    o.blend = 0.0;
    o.soft = vec2<f32>(0.0);
    let t = fx_transmit(at, v.glass);
    // Unpremultiplied vertex colour; glass dims alpha only (TrailFSLight).
    o.color = vec4<f32>(v.color.rgb, v.color.a * t);
    o.dist = length(p - tone.cam.xyz);
    o.world = world;
    o.beam_sun = vec3<f32>(0.0);
    o.beam_grid = 0.0;
    o.light = vec3<f32>(v.look.x);
    if (v.look.z > 1.5 && tone.cam.w <= 0.5) {
        // TrailFSLightUnified reads both grids at the fragment. Avoid a
        // second lighting calculation and the per-vertex loop over lights.
        o.beam_grid = v.look.y;
    } else {
        if (v.look.y > 0.0) {
            o.light = fx_look(v.look, fx_scene(at, fx_grid(at)));
        }
        fx_checked(&o, o.light * t, v.check);
    }
    return o;
}

struct ParticleIn {
    @location(0) centre: vec3<f32>,
    @location(1) zoffset: f32,
    @location(2) e1: vec3<f32>,
    @location(3) soft: f32,
    @location(4) e2: vec3<f32>,
    @location(5) blend: f32,
    @location(6) uv0: vec2<f32>,
    @location(7) uv1: vec2<f32>,
    @location(8) cell: vec2<f32>,
    @location(9) color: vec4<f32>,
    @location(11) look: vec4<f32>,
    @location(12) check: vec3<f32>,
    @location(13) glass: vec2<u32>,
};

// Particles (ParticleCustomVS): the quad made from the particle, six
// vertices per instance; ZOffset moves the depth only; lit once, at the
// centre FX_LIGHT_TOWARD_CAMERA toward the camera (ParticleLightingVS).
@vertex
fn vs_particle(v: ParticleIn, @builtin(vertex_index) vi: u32) -> VOut {
    return particle_corner(v, vi);
}

fn particle_corner(v: ParticleIn, vi: u32) -> VOut {
    var o: VOut;
    var corners = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    let k = corners[vi];
    let cx = select(-1.0, 1.0, k == 1u || k == 2u);
    let cy = select(-1.0, 1.0, k >= 2u);
    let p = v.centre + (v.e1 * cx + v.e2 * cy);
    let c = fx_clip(p);
    var z = c.z;
    if (v.zoffset != 0.0) {
        // ParticleCustomVS: offset along CB0[10] (camera +Z = -view.forward).
        let q = (p - tone.cam.xyz) + tone.cam_back.xyz * v.zoffset;
        let cz = tone.vp * vec4<f32>(q, 1.0);
        if (abs(cz.w) > 1e-6) { z = cz.z * c.w / cz.w; }
    }
    o.pos = vec4<f32>(c.xy, z, c.w);
    o.depth = z;
    o.vw = c.w;
    o.fx = 1.0;
    o.alpha_mul = v.look.w;
    let corner = vec2<f32>((cx + 1.0) * 0.5, 1.0 - (cy + 1.0) * 0.5) * v.cell;
    o.uv = v.uv0 + corner;
    o.uv2 = v.uv1 + corner;
    o.blend = v.blend;
    o.soft = vec2<f32>(v.soft, select(0.0, v.zoffset, v.soft > 0.0));
    let t = fx_transmit(v.centre, v.glass);
    // Unpremultiplied vertex colour; glass dims alpha only (ParticleCustomFS).
    o.color = vec4<f32>(v.color.rgb, v.color.a * t);
    // Precompute fog keep factor (1 - fog) per vertex so particle fragment
    // shaders avoid running exp2() on every pixel of huge close-up quads.
    o.dist = 1.0 - fog_amount(length(p - tone.cam.xyz));
    o.world = p;
    o.beam_sun = vec3<f32>(0.0);
    o.beam_grid = 0.0;
    if (v.look.y > 0.0) {
        let at = v.centre + toward_cam(v.centre) * FX_LIGHT_TOWARD_CAMERA;
        o.light = fx_look(v.look, fx_scene(at, fx_grid(at)));
    } else {
        o.light = vec3<f32>(v.look.x);
    }
    fx_checked(&o, o.light * t, v.check);
    return o;
}

// A particle with a Detail or Warp texture or Alpha Erosion: FxParticle, its
// first fields in pairs to stay within 16 attributes, and FxLayer.
struct LayeredIn {
    @location(0) centre_zoffset: vec4<f32>,
    @location(1) e1_soft: vec4<f32>,
    @location(2) e2_blend: vec4<f32>,
    @location(3) uv01: vec4<f32>,
    @location(4) cell: vec2<f32>,
    @location(5) color: vec4<f32>,
    @location(6) look: vec4<f32>,
    @location(7) check: vec3<f32>,
    @location(8) glass: vec2<u32>,
    @location(9) detail: vec4<f32>,
    @location(10) warp: vec4<f32>,
    @location(11) offset: vec4<f32>,
    @location(12) amount: vec4<f32>,
};

struct LayeredOut {
    @builtin(position) pos: vec4<f32>,
    // The place on the quad, and there the detail's and the warp's.
    @location(0) at: vec2<f32>,
    @location(1) layers: vec4<f32>,
    @location(2) color: vec4<f32>,
    // rgb the light, w the clip w.
    @location(3) light: vec4<f32>,
    @location(4) dist: f32,
    @location(5) @interpolate(flat) uv01: vec4<f32>,
    @location(6) @interpolate(flat) cell: vec2<f32>,
    // alpha_mul, blend, soft
    @location(7) @interpolate(flat) mode: vec4<f32>,
    @location(8) @interpolate(flat) amount: vec4<f32>,
};

@vertex
fn vs_layered(v: LayeredIn, @builtin(vertex_index) vi: u32) -> LayeredOut {
    var p: ParticleIn;
    p.centre = v.centre_zoffset.xyz;
    p.zoffset = v.centre_zoffset.w;
    p.e1 = v.e1_soft.xyz;
    p.soft = v.e1_soft.w;
    p.e2 = v.e2_blend.xyz;
    p.blend = v.e2_blend.w;
    p.cell = vec2<f32>(1.0);
    p.color = v.color;
    p.look = v.look;
    p.check = v.check;
    p.glass = v.glass;
    let c = particle_corner(p, vi);
    var o: LayeredOut;
    o.pos = c.pos;
    o.at = c.uv;
    o.layers = vec4<f32>(dot(v.detail.xy, c.uv), dot(v.detail.zw, c.uv), dot(v.warp.xy, c.uv), dot(v.warp.zw, c.uv)) + v.offset;
    o.color = c.color;
    o.light = vec4<f32>(c.light, c.vw);
    o.dist = c.dist;
    o.uv01 = v.uv01;
    o.cell = v.cell;
    o.mode = vec4<f32>(c.alpha_mul, c.blend, c.soft);
    o.amount = v.amount;
    return o;
}

// Legacy Sparkles (ParticleCurveVS): unlit, color_curve(t) * SparkleColor in
// v.look.xyz and Params.y (0.6) in v.look.w; no soft-particle fade.
@vertex
fn vs_sparkles(v: ParticleIn, @builtin(vertex_index) vi: u32) -> VOut {
    var o: VOut;
    var corners = array<u32, 6>(0u, 1u, 2u, 0u, 2u, 3u);
    let k = corners[vi];
    let cx = select(-1.0, 1.0, k == 1u || k == 2u);
    let cy = select(-1.0, 1.0, k >= 2u);
    let p = v.centre + (v.e1 * cx + v.e2 * cy);
    let c = fx_clip(p);
    var z = c.z;
    if (v.zoffset != 0.0) {
        let q = (p - tone.cam.xyz) + tone.cam_back.xyz * v.zoffset;
        let cz = tone.vp * vec4<f32>(q, 1.0);
        if (abs(cz.w) > 1e-6) { z = cz.z * c.w / cz.w; }
    }
    o.pos = vec4<f32>(c.xy, z, c.w);
    o.depth = z;
    o.vw = c.w;
    o.fx = 1.0;
    o.alpha_mul = v.look.w;
    let corner = vec2<f32>((cx + 1.0) * 0.5, 1.0 - (cy + 1.0) * 0.5) * v.cell;
    o.uv = v.uv0 + corner;
    o.uv2 = o.uv;
    o.blend = 0.0;
    o.soft = vec2<f32>(v.soft, select(0.0, v.zoffset, v.soft > 0.0));
    let t = fx_transmit(v.centre, v.glass);
    o.color = vec4<f32>(v.color.rgb, v.color.a * t);
    o.dist = 1.0 - fog_amount(length(p - tone.cam.xyz));
    o.world = p;
    o.beam_sun = vec3<f32>(0.0);
    o.beam_grid = 0.0;
    o.light = v.look.xyz;
    return o;
}

// A world GUI pixel's reverse-Z depth: its vertices' (billboards: the
// anchor's), or for a SurfaceGui (`vs_surface`) the pixel's own.
fn gui_depth(in: VOut) -> f32 {
    return select(in.depth, in.pos.z, in.vw > 0.0);
}

// shader.wgsl fog_amount: Lighting's FogStart / FogEnd fog (exp2, not linear),
// under water Studio's exp2, or Atmosphere's exp2 (fog.z 3).
fn fog_amount(d: f32) -> f32 {
    if (tone.fog.z < 0.5) {
        return 0.0;
    }
    if (tone.fog.z > 2.5) {
        return 1.0 - clamp(exp2(tone.fog.x - tone.fog.y * d), 0.0, 1.0);
    }
    if (tone.fog.z > 1.5) {
        return 1.0 - clamp(exp2(tone.fog.x - tone.fog.y * d) - 1.0, 0.0, 1.0);
    }
    return 1.0 - clamp(exp2((tone.fog.y - d) / max(tone.fog.y - tone.fog.x, 1e-3)) - 1.0, 0.0, 1.0);
}

// The scene's tone curve y = x(ax+b)/(x(ax+c)+d)·e with a..e from
// mech::TONE_CURVE_DEFAULT, matching postfx.wgsl apply_tonemap (Default):
// display-referred, no sqrt after. With the curve off, sqrt(clamp(x)).
fn tonemap(x: vec3<f32>) -> vec3<f32> {
    let y = max(x, vec3<f32>(0.0));
    if (tone.e_on.y > 0.5) {
        let a = tone.curve.x; let b = tone.curve.y; let c = tone.curve.z; let d = tone.curve.w;
        return clamp(y * (a * y + b) / (y * (a * y + c) + d) * tone.e_on.x, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return sqrt(clamp(y, vec3<f32>(0.0), vec3<f32>(1.0)));
}

// EVSM shadow cascade visibility at `world`; returns < 0.0 if outside all tiles.
fn evsm_shadow(world: vec3<f32>) -> f32 {
    let d0 = world - tone.sphere[0].xyz;
    let d1 = world - tone.sphere[1].xyz;
    let d2 = world - tone.sphere[2].xyz;
    var i = 3;
    if (dot(d0, d0) < tone.sphere[0].w) {
        i = 0;
    } else if (dot(d1, d1) < tone.sphere[1].w) {
        i = 1;
    } else if (dot(d2, d2) < tone.sphere[2].w) {
        i = 2;
    }
    let p = tone.casc[i] * vec4<f32>(world - tone.sphere[i].xyz, 1.0);
    if (all(p.xy > vec2<f32>(0.0)) && all(p.xy < vec2<f32>(1.0))) {
        let r = tone.rect[i];
        let m = textureSampleLevel(sun_atlas, sun_sampler, r.xy + p.xy * r.zw, 0.0);
        let z = 2.0 * p.z - 1.0;
        let ep = exp(EVSM_POS_EXP * z);
        let en = -exp(-EVSM_NEG_EXP * z);
        let mv = vec2<f32>(EVSM_POS_EXP, EVSM_NEG_EXP) * EVSM_SHADOW_BIAS * vec2<f32>(ep, en);
        let vp = max(m.y - m.x * m.x, mv.x * mv.x);
        let dp = ep - m.x;
        let vn = max(m.w - m.z * m.z, mv.y * mv.y);
        let dn = en - m.z;
        let pp = select(clamp((vp / (vp + dp * dp) - EVSM_BLEED_CUT) / (1.0 - EVSM_BLEED_CUT), 0.0, 1.0), 1.0, ep <= m.x);
        let pn = select(clamp((vn / (vn + dn * dn) - EVSM_BLEED_CUT) / (1.0 - EVSM_BLEED_CUT), 0.0, 1.0), 1.0, en <= m.z);
        return min(pp, pn);
    }
    return -1.0;
}

// Per-fragment world GUI lighting:
// - in.soft.x    = sqrt(LightInfluence)
// - in.soft.y    = Brightness
// - in.light     = Lamp0Color * max(NdotL, 0) + Lamp1Color * max(-NdotL, 0) (VARYING2)
// - in.beam_sun  = world + Normal * 6.0 (VARYING3 source)
// - in.world     = world (VARYING4.xyz)
// - in.beam_grid = NdotL (VARYING4.w)
fn gui_lit_color(in: VOut, albedo_lin: vec3<f32>) -> vec3<f32> {
    let sqrt_li = in.soft.x;
    let unlit = albedo_lin * in.soft.y;
    if (sqrt_li <= 0.0) {
        return unlit;
    }
    var sky = vec2<f32>(1.0);
    var local_light = vec3<f32>(0.0);
    if (tone.grid.w > 0.0) {
        let q = (in.beam_sun * 0.25 - tone.grid.xyz).xzy / vec3<f32>(textureDimensions(sun_grid));
        if (all(abs(q - vec3<f32>(0.5)) < vec3<f32>(FX_GRID_BORDER))) {
            sky = textureSampleLevel(sun_grid, sun_sampler, q, 0.0).rg;
            let lm = sample_local_grid(q);
            local_light = lm.rgb * (lm.a * 120.0);
        }
    }
    var sun_vis = sky.y;
    if (in.beam_grid * tone.sun.w > 0.0) {
        let mapped = evsm_shadow(in.world);
        if (mapped >= 0.0) {
            sun_vis = mix(mapped, sky.y, clamp((in.dist - tone.sun.y) * tone.sun.z, 0.0, 1.0));
        }
    }
    let indirect = min(local_light + tone.gui_amb.rgb + tone.gui_sky.rgb * sky.x, vec3<f32>(tone.gui_amb.w));
    let lit = (indirect + in.light * sun_vis) * albedo_lin;
    return mix(unlit, lit, sqrt_li);
}

@fragment
fn fs(in: VOut) -> @location(0) vec4<f32> {
    // (sampled first: textureSample needs uniform control flow)
    // FlipbookBlendFrames: the two frames' premultiplied texels mixed
    // (ParticleCustomFS; egui's textures are premultiplied already).
    let t = mix(textureSample(tex, samp, in.uv), textureSample(tex, samp, in.uv2), in.blend);
    let g = in.color * t;
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    // Studio lights world GUIs in the scene: the colour as linear light ×
    // the GUI's light factor, through the tone curve, back to display.
    var c = g;
    if (g.a > 0.0) {
        let albedo_lin = (g.rgb / g.a) * (g.rgb / g.a);
        if (in.fx > 0.5) {
            let lin = albedo_lin * in.light;
            // Studio's ParticleCustomFS / TrailFSLight (round 25): fog fades
            // the effect out (alpha × the fog factor) instead of tinting it,
            // and LightEmission scales only the alpha.
            var a = g.a * (1.0 - fog_amount(in.dist));
            // Soft particles (ParticleCustomFS_Soft, camera-facing ones):
            // faded by how far the scene behind is, over the particle's
            // half size. Reverse-Z infinite: view depth = near / depth.
            if (in.soft.x > 0.0) {
                let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
                let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
                a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
            }
            // Studio blends before its tone curve: the curve of the
            // premultiplied colour (exact over black and when opaque;
            // effects place: red at Transparency 0.5, LightEmission 1 reads
            // 166 in Studio, 126 as tone(c) × a).
            c = vec4<f32>(tonemap(lin * a * a), a * in.alpha_mul);
        } else {
            // World GUI: lit, fogged, then exposed & tone-mapped.
            var lin = gui_lit_color(in, albedo_lin);
            lin = mix(lin, tone.fog_rgb.rgb, fog_amount(in.dist));
            c = vec4<f32>(tonemap(lin * (tone.fog_rgb.w * 4.0)) * g.a, g.a);
        }
    }
    // (effects: their own clip z / w)
    let depth = select(gui_depth(in), in.pos.z, in.fx > 0.5);
    // Reverse-Z: nearer is larger. A sliver of slack: a SurfaceGui lies on
    // its part's face.
    if (depth < s * (1.0 - 0.0015)) {
        discard;
    }
    return c;
}

// Effects into the scene's light, blended as Studio blends them (round 27):
// in a buffer holding the square root of linear light (WorldGuiPass::effects
// fills it from the scene's HDR image and squares it back), before the tone
// curve and the bloom. ParticleCustomFS: rgb = sqrt(clamp(lin)) × alpha,
// alpha × (1 − LightEmission). Overlapping additive particles add up in
// that space; tone-mapping each one first (round 25) crushed them in the
// curve's toe.
// TrailFSLightUnified.8 shares the world GUI ambient and local-light
// constants. Both volumes use the same coordinates with no normal offset.
fn strip_light(in: VOut) -> vec3<f32> {
    if (in.beam_grid <= 0.0) { return in.light; }
    var sky = vec2<f32>(1.0);
    var local = vec3<f32>(0.0);
    if (tone.grid.w > 0.0) {
        let q = (in.world / FX_VOXEL - tone.grid.xyz).xzy / vec3<f32>(textureDimensions(sun_grid));
        if (all(abs(q - vec3<f32>(0.5)) < vec3<f32>(FX_GRID_BORDER))) {
            sky = textureSampleLevel(sun_grid, sun_sampler, q, 0.0).rg;
            if (tone.amb.w > 0.0) {
                let lm = sample_local_grid(q);
                local = lm.rgb * (lm.a * 120.0);
            }
        }
    }
    var visibility = sky.y;
    if (tone.sun.w > 0.5) {
        let mapped = evsm_shadow(in.world);
        if (mapped >= 0.0) {
            visibility = select(sky.y * mapped,
                mix(mapped, sky.y, clamp((in.dist - tone.sun.y) * tone.sun.z, 0.0, 1.0)), tone.sun.x > 0.5);
        }
    }
    let indirect = min(local + tone.gui_amb.rgb + tone.gui_sky.rgb * sky.x, vec3<f32>(tone.gui_amb.w));
    return in.light + in.beam_grid * (indirect + tone.lamp.rgb * visibility);
}

// Studio's effects buffer is R10G10B10A2_UNORM holding
// e = sqrt(clamp(L * 0.25 * exposure, 0, 1)) (CB0[20].y = tone.fog_rgb.w).
// Hardware One / OneMinusSrcAlpha blending clamps e to [0, 1] after every
// particle draw, preventing unbounded additive bloom explosions.

@fragment
fn fs_fx_gui(in: VOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, in.uv);
    let g = in.color * t;
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (g.a <= 0.0 || gui_depth(in) < s * (1.0 - 0.0015)) {
        discard;
    }
    // Premultiplied egui texture -> linear albedo ->
    // LightGrid/LocalGrid/EVSM/Lamp0+Lamp1/Brightness/sqrt(LightInfluence) ->
    // fog -> R10G10B10A2 sqrt scene encoding (before Bloom & Tonemap).
    var lin = gui_lit_color(in, (g.rgb / g.a) * (g.rgb / g.a));
    lin = mix(lin, tone.fog_rgb.rgb, fog_amount(in.dist));
    let enc = sqrt(clamp(max(lin, vec3<f32>(0.0)) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(enc * g.a, g.a);
}

// Studio's TrailFSLight (Beams & Trails): straight RGBA texture, unpremultiplied
// vertex colour, texture alpha multiplied outside the scene-encoding clamp.
@fragment
fn fs_fx_strip(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    let base_a = in.color.a * f0.a;
    if (base_a <= 0.0 || in.pos.z < s * (1.0 - 0.0015) || fx_behind_surface(in.pos)) {
        discard;
    }
    let c = f0.rgb * in.color.rgb;
    let lin = c * c * strip_light(in);
    let a = base_a * (1.0 - fog_amount(in.dist));
    let enc = sqrt(clamp(max(lin, vec3<f32>(0.0)) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(enc * a, a * in.alpha_mul);
}

// Studio's ParticleCustomFS / ParticleCustomFS_Soft: straight RGBA texture,
// premultiplied after trilinear filtering and BEFORE squaring/clamping to
// R10G10B10A2 scene encoding.
@fragment
fn fs_fx_particle(in: VOut) -> @location(0) vec4<f32> {
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    let f0 = textureSampleGrad(tex, samp, in.uv, dx, dy);
    var f1 = f0;
    if (in.blend > 0.0) {
        f1 = textureSampleGrad(tex, samp, in.uv2, dx, dy);
    }
    return particle_pixel(in, mix(f0.rgb * f0.a, f1.rgb * f1.a, in.blend), mix(f0.a, f1.a, in.blend));
}

// A particle's pixel from its image: `image` premultiplied, `tex_a` its alpha.
fn particle_pixel(in: VOut, image: vec3<f32>, tex_a: f32) -> vec4<f32> {
    var v_a = in.color.a * in.dist;
    if (v_a * tex_a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015) || fx_behind_surface(in.pos)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        v_a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let c = image * in.color.rgb;
    let lin = c * c * in.light;
    let enc = sqrt(clamp(max(lin, vec3<f32>(0.0)) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(enc * v_a, v_a * tex_a * in.alpha_mul);
}

// The beta "Detail & Warp" particle (t/5016333; Roblox publishes no shader).
// The warp texture's red and green, 0.5 for none, move the places the image
// and the detail are read at. Erosion takes the image's low alpha away first
// (an estimate of its curve). The detail lies over the image by its own
// alpha (an estimate) and leaves the particle's alpha alone (documented).
@fragment
fn fs_fx_layered(in: LayeredOut) -> @location(0) vec4<f32> {
    let dx = dpdx(in.at) * in.cell;
    let dy = dpdy(in.at) * in.cell;
    let warp = (textureSample(warp_tex, warp_samp, in.layers.zw).rg * 255.0 - 128.0) / 127.0 * FX_WARP_UV;
    let detail = textureSample(detail_tex, detail_samp, in.layers.xy + warp * in.amount.y);
    // (kept to the flipbook's cell)
    let at = clamp(in.at + warp * in.amount.x, vec2<f32>(0.0), vec2<f32>(1.0)) * in.cell;
    let f0 = textureSampleGrad(tex, samp, in.uv01.xy + at, dx, dy);
    let f1 = textureSampleGrad(tex, samp, in.uv01.zw + at, dx, dy);
    let blend = in.mode.y;
    let tex_a = mix(f0.a, f1.a, blend);
    var image = mix(f0.rgb * f0.a, f1.rgb * f1.a, blend) / max(tex_a, 1e-4);
    image = mix(image, detail.rgb, detail.a * in.amount.w);
    let erosion = in.amount.z;
    let left = select(clamp((tex_a - erosion) / max(1.0 - erosion, 1e-4), 0.0, 1.0), 0.0, erosion >= 1.0);
    var p: VOut;
    p.pos = in.pos;
    p.color = in.color;
    p.light = in.light.rgb;
    p.vw = in.light.w;
    p.dist = in.dist;
    p.alpha_mul = in.mode.x;
    p.soft = in.mode.zw;
    return particle_pixel(p, image * left, left);
}

// Studio's ParticleCurveCrazySparklesFS (Sparkles): straight RGBA sparkles_main.dds
// where RGB is a soft white glow and A is a crisp 8-point star; A < 0.5 scales
// tint by 2*A (sharp coloured arms), A >= 0.5 lerps tint toward RGB (solid white
// star core); alpha scaled by Params.y = 0.6.
@fragment
fn fs_fx_sparkles(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    let f2 = f0.a;
    if (in.color.a * f2 <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015) || fx_behind_surface(in.pos)) {
        discard;
    }
    let f1 = in.light;
    let f3 = f2 * 2.0;
    let f7 = select(mix(f1, f0.rgb, vec3<f32>(f3 - 1.0)), f1 * f3, f2 < 0.5);
    let f11 = f7 * in.color.a;
    let f15 = sqrt(clamp((f11 * f11) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    let f19 = in.dist;
    return vec4<f32>(f15 * f19, (in.alpha_mul * f2) * (in.color.a * f19));
}

// Studio's ParticleCurveAddFS / ParticleCurveAddFS_Soft (Fire sparks &
// ForceField vortex/sparkles): col = (tex.rgb + colorCurve.rgb) * ModulateColor.rgb.
// `in.color.rgb` carries `colorCurve(t)`, `in.light` carries `ModulateColor.rgb`,
// and `in.alpha_mul` selects BlendMode 1 (ONE, ONE -> enc * a, Fire sparks)
// vs BlendMode 5 (SRC_ALPHA, ONE -> enc * a * a, ForceField).
@fragment
fn fs_fx_curve_add(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    var a = f0.a * in.color.a * in.dist;
    if (a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015) || fx_behind_surface(in.pos)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let col = (f0.rgb + in.color.rgb) * in.light;
    let enc = sqrt(clamp((col * col) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    let scale = select(a, a * a, in.alpha_mul > 0.5);
    return vec4<f32>(enc * scale, 0.0);
}

// Studio's ParticleCurveCrazyFS / ParticleCurveCrazyFS_Soft (Fire flames &
// ForceField glow): col = tex.rgb * ModulateColor.rgb (full f32 in `in.light`
// so Fire's 4x boost saturates hot cores without u8 clamping), squared &
// clamped to scene encoding before multiplying by alpha; output alpha scaled
// by Params.y = 1 - LightEmission (0.4 for Fire flames, 0.15 for ForceField glow).
@fragment
fn fs_fx_curve_crazy(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    var a = f0.a * in.color.a * in.dist;
    if (a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015) || fx_behind_surface(in.pos)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let col = f0.rgb * in.light;
    let enc = sqrt(clamp((col * col) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(enc * a, a * in.alpha_mul);
}

// Studio's ParticleCurveModulateFS / ParticleCurveModulateFS_Soft (Smoke):
// straight RGBA texture multiplied by colorCurve * Smoke.Color, squared and
// lit in linear space (LightInfluence = 1.0 via vs_particle), clamped to
// scene encoding BEFORE premultiplying by alpha = tex.a * fade * Opacity * fog * soft.
@fragment
fn fs_fx_curve_modulate(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    var a = f0.a * in.color.a * in.dist;
    if (a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015) || fx_behind_surface(in.pos)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let c = f0.rgb * in.color.rgb;
    let lin = c * c * in.light;
    let enc = sqrt(clamp(max(lin, vec3<f32>(0.0)) * tone.fog_rgb.w, vec3<f32>(0.0), vec3<f32>(1.0)));
    return vec4<f32>(enc * a, a * in.alpha_mul);
}

// Direct-to-HDR fallback entry points used when VRAM is too tight to allocate
// the intermediate R10G10B10A2 sqrt-blend target: keeps all particles, beams,
// trails, sparkles, and world GUIs rendering with zero extra target VRAM.
@fragment
fn fs_hdr_gui(in: VOut) -> @location(0) vec4<f32> {
    let t = textureSample(tex, samp, in.uv);
    let g = in.color * t;
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (g.a <= 0.0 || gui_depth(in) < s * (1.0 - 0.0015)) {
        discard;
    }
    var lin = gui_lit_color(in, (g.rgb / g.a) * (g.rgb / g.a));
    lin = mix(lin, tone.fog_rgb.rgb, fog_amount(in.dist));
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(lin, vec3<f32>(0.0), vec3<f32>(cap));
    return vec4<f32>(out_c * g.a, g.a);
}

@fragment
fn fs_hdr_strip(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    let base_a = in.color.a * f0.a;
    if (base_a <= 0.0 || in.pos.z < s * (1.0 - 0.0015)) {
        discard;
    }
    let c = f0.rgb * in.color.rgb;
    let lin = c * c * strip_light(in);
    let a = base_a * (1.0 - fog_amount(in.dist));
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(lin, vec3<f32>(0.0), vec3<f32>(cap));
    return vec4<f32>(out_c * a, a * in.alpha_mul);
}

@fragment
fn fs_hdr_particle(in: VOut) -> @location(0) vec4<f32> {
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    let f0 = textureSampleGrad(tex, samp, in.uv, dx, dy);
    var f1 = f0;
    if (in.blend > 0.0) {
        f1 = textureSampleGrad(tex, samp, in.uv2, dx, dy);
    }
    let tex_a = mix(f0.a, f1.a, in.blend);
    var v_a = in.color.a * in.dist;
    if (v_a * tex_a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        v_a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let c = mix(f0.rgb * f0.a, f1.rgb * f1.a, in.blend) * in.color.rgb;
    let lin = c * c * in.light;
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(lin, vec3<f32>(0.0), vec3<f32>(cap));
    return vec4<f32>(out_c * v_a, v_a * tex_a * in.alpha_mul);
}

@fragment
fn fs_hdr_sparkles(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    let f2 = f0.a;
    if (in.color.a * f2 <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015)) {
        discard;
    }
    let f1 = in.light;
    let f3 = f2 * 2.0;
    let f7 = select(mix(f1, f0.rgb, vec3<f32>(f3 - 1.0)), f1 * f3, f2 < 0.5);
    let f11 = f7 * in.color.a;
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(f11 * f11, vec3<f32>(0.0), vec3<f32>(cap));
    let f19 = in.dist;
    return vec4<f32>(out_c * f19, (in.alpha_mul * f2) * (in.color.a * f19));
}

@fragment
fn fs_hdr_curve_add(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    var a = f0.a * in.color.a * in.dist;
    if (a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let col = (f0.rgb + in.color.rgb) * in.light;
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(col * col, vec3<f32>(0.0), vec3<f32>(cap));
    let scale = select(a, a * a, in.alpha_mul > 0.5);
    return vec4<f32>(out_c * scale, 0.0);
}

@fragment
fn fs_hdr_curve_crazy(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    var a = f0.a * in.color.a * in.dist;
    if (a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let col = f0.rgb * in.light;
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(col * col, vec3<f32>(0.0), vec3<f32>(cap));
    return vec4<f32>(out_c * a, a * in.alpha_mul);
}

@fragment
fn fs_hdr_curve_modulate(in: VOut) -> @location(0) vec4<f32> {
    let f0 = textureSample(tex, samp, in.uv);
    var a = f0.a * in.color.a * in.dist;
    if (a <= 1e-4) {
        discard;
    }
    let s = textureLoad(scene_depth, vec2<i32>(floor(in.pos.xy)), 0);
    if (in.pos.z < s * (1.0 - 0.0015)) {
        discard;
    }
    if (in.soft.x > 0.0) {
        let sd = select(SOFT_DEPTH_MAX, min(tone.e_on.z / max(s, 1e-9), SOFT_DEPTH_MAX), s > 0.0);
        let pd = min(in.vw - in.soft.y, SOFT_DEPTH_MAX - 1.0 / in.soft.x);
        a *= clamp(abs(sd - pd) * in.soft.x, 0.0, 1.0);
    }
    let c = f0.rgb * in.color.rgb;
    let lin = c * c * in.light;
    let cap = 1.0 / max(tone.fog_rgb.w, 1e-6);
    let out_c = clamp(max(lin, vec3<f32>(0.0)), vec3<f32>(0.0), vec3<f32>(cap));
    return vec4<f32>(out_c * a, a * in.alpha_mul);
}
