const VIEWPORT_SAMPLES: i32 = 4;

//#if PIXEL_PROBE
struct PixelProbeEvent {
    info: vec4<f32>,
    albedo_rough: vec4<f32>,
    normal_f0: vec4<f32>,
    ambient_sky: vec4<f32>,
    outdoor_lgsun: vec4<f32>,
    env_diff_shadow: vec4<f32>,
    env_spec_fog: vec4<f32>,
    sun_diff_pad: vec4<f32>,
    sun_spec_pad: vec4<f32>,
    local_diff_pad: vec4<f32>,
    local_spec_pad: vec4<f32>,
    out_rgb_pad: vec4<f32>,
};
struct PixelProbeBuf {
    target_x: u32,
    target_y: u32,
    count: atomic<u32>,
    _pad: u32,
    events: array<PixelProbeEvent, 16>,
};
@group(3) @binding(0) var<storage, read_write> pixel_probe: PixelProbeBuf;

fn pixel_probe_push(
    clip_pos: vec4<f32>,
    stage: f32,
    flags: u32,
    alpha: f32,
    albedo: vec3<f32>,
    rough: f32,
    normal: vec3<f32>,
    f0: f32,
    ambient: vec3<f32>,
    sv: f32,
    outdoor: vec3<f32>,
    lgy: f32,
    env_diff: vec3<f32>,
    shadow: f32,
    env_spec: vec3<f32>,
    fog_f: f32,
    sun_diff: vec3<f32>,
    sun_spec: vec3<f32>,
    local_diff: vec3<f32>,
    local_spec: vec3<f32>,
    out_rgb: vec3<f32>,
) {
    if (u32(clip_pos.x) == pixel_probe.target_x && u32(clip_pos.y) == pixel_probe.target_y) {
        let idx = atomicAdd(&pixel_probe.count, 1u);
        if (idx < 16u) {
            pixel_probe.events[idx] = PixelProbeEvent(
                vec4<f32>(stage, f32(flags), clip_pos.z, alpha),
                vec4<f32>(albedo, rough),
                vec4<f32>(normal, f0),
                vec4<f32>(ambient, sv),
                vec4<f32>(outdoor, lgy),
                vec4<f32>(env_diff, shadow),
                vec4<f32>(env_spec, fog_f),
                vec4<f32>(sun_diff, 0.0),
                vec4<f32>(sun_spec, 0.0),
                vec4<f32>(local_diff, 0.0),
                vec4<f32>(local_spec, 0.0),
                vec4<f32>(out_rgb, 0.0),
            );
        }
    }
}
//#endif

// Roblox editor viewport shader: sky, parts, lines, shadows and the final image.
//
// Lighting follows Roblox Studio's own shaders and measurements (see
// docs/MECHANICS.md, "Lighting"): colours are linearised by squaring (gamma 2.0),
// light = Ambient + max(OutdoorAmbient - Ambient, 0) x sky visibility
// + sun x shadow + local lights, the scene is drawn into a float target,
// and the post pass applies exposure, the tone mapper (Default: Studio's
// measured curve; Retro: sqrt), colour correction and bloom.

struct Globals {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>, // camera-relative (camera at the origin): world = cam_pos + (inv * ndc).xyz / w
    cam_pos: vec4<f32>,
    sun_dir: vec4<f32>,      // xyz toward the sun, w irradiance (0.5 x Brightness)
    sun_color: vec4<f32>,    // rgb (ColorShift_Top hue, average 1), w LightingStyle (0 Realistic, 1 Soft)
    ambient: vec4<f32>,      // Ambient (squared)
    outdoor: vec4<f32>,      // max(OutdoorAmbient - Ambient, 0) (squared)
    sky_top: vec4<f32>,
    sky_horizon: vec4<f32>,
    params: vec4<f32>,       // x lights, y exposure (2^ExposureCompensation), z tonemapper (0 Default, 1 Retro), w sky (0 gradient, 1 box)
    fog: vec4<f32>,          // x FogStart, y FogEnd, z on, w sky brightness
    fog_color: vec4<f32>,    // rgb FogColor, w inverse Lighting fog range
    cc: vec4<f32>,           // ColorCorrection Brightness, Contrast, Saturation, on
    cc_tint: vec4<f32>,      // TintColor, w Bloom Intensity
    bloom: vec4<f32>,        // x Threshold, y Size (BloomEffect units, 24 = Studio's glow), z shadows on
    sun_casc: array<mat4x4<f32>, 4>, // the sun's shadow cascades: world to the tile's (u, v, depth)
    sun_sphere: array<vec4<f32>, 4>, // each cascade's sphere: centre, radius squared
    sun_rect: array<vec4<f32>, 4>,   // each tile in the atlas: corner, size (UV)
    sky_rot: vec4<f32>,      // x stars (0/1), y blur size, z debug view, w 1 = the drawn sky takes the time-of-day levels (a custom Sky)
    env: array<vec4<f32>, 6>, // skybox irradiance x EnvironmentDiffuseScale (+X, -X, +Y, -Y, +Z, -Z)
    sky_tint: vec4<f32>,     // rgb sky brightness, w signed ground reflection width
    lightgrid: vec4<f32>,    // xyz Studio's light grid's first voxel, w studs out along the normal (0 = none yet)
    atmos: vec4<f32>,        // Atmosphere: rgb haze band colour, w band strength at the horizon (0 = none)
    env_spec: vec4<f32>,     // x sky reflection fade per stud, y roughness, z sun shadow maps (0 = voxel sun), w indoor probe blend
    lightocc: vec4<f32>,     // xyz the light occupancy grid's first voxel, w studs per voxel (0 = no grid)
    atmos_cube: array<vec4<f32>, 6>, // Atmosphere haze toward +X, -X, +Y, -Y, +Z, -Z (irradiance x FogColor)
    atmos_sky: vec4<f32>,    // x fogOffset.x, y fogOffset.y, z Glare, w Offset
    atmos_glare: vec4<f32>,  // xyz glare exponents (from Decay)
    env_indoor: array<vec4<f32>, 6>, // AmbientCube[6..11]: indoor environment irradiance x EnvironmentDiffuseScale
    sky_grad: array<vec4<f32>, 2>,   // SkyGradientTop (c0^2, w EnvDiffuse), SkyGradientBottom (c1^2, w EnvSpecular)
    lamp1: vec4<f32>,        // Lamp1: the back light (faces turned away from the sun / moon), rgb
    ssao: vec4<f32>,         // half projection diagonal, near plane, SSAO on
    dof: vec4<f32>,
    perf: vec4<f32>,         // x shading detail, y 1 = flat probe (see render.rs), z/w spare
    low_ambient: vec4<f32>,
    low_outdoor: vec4<f32>, // xyz low skylight, w scene phase for rain water
    sun_disc: vec4<f32>,       // xyz true astronomical sun direction, w tan(SunAngularSize/2) (0 = hidden)
    sun_disc_color: vec4<f32>, // xyz linear HDR sun colour (pre-texture, pre-atmos), w 1 = sample bound sun tex, 0 = procedural disc
    moon_disc: vec4<f32>,      // xyz moon direction, w tan(MoonAngularSize/2) (0 = hidden)
    moon_disc_color: vec4<f32>, // xyz linear HDR moon colour (pre-texture, pre-atmos), w 1 = sample bound moon tex, 0 = procedural disc
    reflection_view: mat4x4<f32>,
    reflection: vec4<f32>, // confidence, previous inverse see_k, wetness, half focal length
    wet_view: vec4<f32>, // x distance to the shared plane (zero if absent), y seam tolerance
};

struct Light {
    pos_range: vec4<f32>,    // position, Range
    color: vec4<f32>,        // rgb colour^2 x Brightness, w kind (0 point, 1 spot, 2 surface)
    dir: vec4<f32>,          // spot / surface direction, w cos(half angle)
    extra: vec4<f32>,        // surface: half width / height of the face, z 1 = Shadows (parts block it), w unused
    surface_u: vec4<f32>,
    surface_v: vec4<f32>,
};

@group(0) @binding(0) var<uniform> g: Globals;
//#if STORAGE_LIGHTS
@group(0) @binding(1) var<storage, read> lights: array<Light>;
//#else
@group(0) @binding(1) var<uniform> uniform_lamps: UniformLights;
@group(0) @binding(11) var lamp_rows: texture_2d_array<u32>;
//#lamp_pages
//#endif

//#if LIGHT_CELLS
// The lights per world cell (light_cells.rs): 28-word header for three nested
// cascades (near, mid, and tight-AABB far), cell start tables, concatenated
// light indices, then cull records.
@group(0) @binding(23) var<storage, read> light_cells: array<u32>;
//#endif

/// The lights a surface walks: its cascade cell's listing (`listed`), empty
/// when outside every light's reach, or a linear interval when the grid
/// is unavailable or overflows. Uniform lights also use a slab mask.
struct LightSpan { start: u32, end: u32, listed: bool, cull: u32 };
fn light_span(world: vec3<f32>) -> LightSpan {
    var s: LightSpan;
    s.start = 0u;
    s.listed = false;
    s.cull = 0u;
//#if STORAGE_LIGHTS
    s.end = u32(g.params.x);
//#else
    s.end = lamp_count(g.params.x);
//#endif
//#if LIGHT_CELLS
    let size0 = bitcast<f32>(light_cells[3]);
    if (size0 > 0.0) {
        let cull_base = light_cells[7];
        let origin0 = vec3<f32>(bitcast<f32>(light_cells[0]), bitcast<f32>(light_cells[1]), bitcast<f32>(light_cells[2]));
        let dims0 = vec3<i32>(i32(light_cells[4]), i32(light_cells[5]), i32(light_cells[6]));
        let c0 = vec3<i32>(floor((world - origin0) / size0));
        if (all(c0 >= vec3<i32>(0)) && all(c0 < dims0)) {
            let at = 28u + u32(c0.x + dims0.x * (c0.y + dims0.y * c0.z));
            s.start = light_cells[at];
            s.end = light_cells[at + 1u];
            s.listed = true;
            s.cull = cull_base;
            return s;
        }
        let size1 = bitcast<f32>(light_cells[11]);
        if (size1 > 0.0) {
            let origin1 = vec3<f32>(bitcast<f32>(light_cells[8]), bitcast<f32>(light_cells[9]), bitcast<f32>(light_cells[10]));
            let dims1 = vec3<i32>(i32(light_cells[12]), i32(light_cells[13]), i32(light_cells[14]));
            let c1 = vec3<i32>(floor((world - origin1) / size1));
            if (all(c1 >= vec3<i32>(0)) && all(c1 < dims1)) {
                let at = light_cells[15] + u32(c1.x + dims1.x * (c1.y + dims1.y * c1.z));
                s.start = light_cells[at];
                s.end = light_cells[at + 1u];
                s.listed = true;
                s.cull = cull_base;
                return s;
            }
        }
        let starts2 = light_cells[19];
        if (starts2 > 0u) {
            let origin2 = vec3<f32>(bitcast<f32>(light_cells[16]), bitcast<f32>(light_cells[17]), bitcast<f32>(light_cells[18]));
            let inv2 = vec3<f32>(bitcast<f32>(light_cells[20]), bitcast<f32>(light_cells[21]), bitcast<f32>(light_cells[22]));
            let dims2 = vec3<i32>(i32(light_cells[24]), i32(light_cells[25]), i32(light_cells[26]));
            let c2 = vec3<i32>(floor((world - origin2) * inv2));
            if (all(c2 >= vec3<i32>(0)) && all(c2 < dims2)) {
                let at = starts2 + u32(c2.x + dims2.x * (c2.y + dims2.y * c2.z));
                s.start = light_cells[at];
                s.end = light_cells[at + 1u];
                s.listed = true;
                s.cull = cull_base;
                return s;
            }
        }
        // Grid is active and `world` is outside every light's reach.
        s.end = 0u;
        s.listed = true;
    }
//#endif
    return s;
}
fn light_index(s: LightSpan, j: u32) -> u32 {
//#if LIGHT_CELLS
    if (s.listed) { return light_cells[j]; }
//#endif
    return j;
}
//#if LIGHT_CELLS
fn cull_offset(s: LightSpan, j: u32) -> u32 {
    let which = select(j - light_cells[23], light_cells[j], light_cells[27] != 0u);
    return s.cull + 8u * which;
}
//#endif
/// A listed light can never contribute outside its reach. For points and spots,
/// both the substrate and film must face away or the cone must miss entirely.
/// The cull record (light_cells.rs) has margins so only exact zeros are skipped.
/// Unlisted lights still go through lamp_attenuation.
fn light_culled(s: LightSpan, j: u32, world: vec3<f32>, n: vec3<f32>, sn: vec3<f32>) -> bool {
//#if LIGHT_CELLS
    if (s.listed) {
        let o = cull_offset(s, j);
        let dv = vec3<f32>(bitcast<f32>(light_cells[o]), bitcast<f32>(light_cells[o + 1u]), bitcast<f32>(light_cells[o + 2u])) - world;
        let r = bitcast<f32>(light_cells[o + 3u]);
        let d2 = dot(dv, dv);
        if (d2 >= r * r) { return true; }
        // (a SurfaceLight, negative reach: lit from its face, wrapped N·L)
        if (r < 0.0) { return false; }
        let d = sqrt(d2);
        if (dot(n, dv) < -1e-4 * d && dot(sn, dv) < -1e-4 * d) { return true; }
        let axis = vec3<f32>(bitcast<f32>(light_cells[o + 4u]), bitcast<f32>(light_cells[o + 5u]), bitcast<f32>(light_cells[o + 6u]));
        let cosine = bitcast<f32>(light_cells[o + 7u]);
        return dot(-dv, axis) < (cosine - 1e-4) * d;
    }
//#endif
    return false;
}
/// Distance and cone cull for two-sided/translucent surfaces (grass blades)
/// that receive light from both sides of their normal.
fn light_culled_twosided(s: LightSpan, j: u32, world: vec3<f32>) -> bool {
//#if LIGHT_CELLS
    if (s.listed) {
        let o = cull_offset(s, j);
        let dv = vec3<f32>(bitcast<f32>(light_cells[o]), bitcast<f32>(light_cells[o + 1u]), bitcast<f32>(light_cells[o + 2u])) - world;
        let r = bitcast<f32>(light_cells[o + 3u]);
        let d2 = dot(dv, dv);
        if (d2 >= r * r) { return true; }
        if (r < 0.0) { return false; }
        let axis = vec3<f32>(bitcast<f32>(light_cells[o + 4u]), bitcast<f32>(light_cells[o + 5u]), bitcast<f32>(light_cells[o + 6u]));
        let cosine = bitcast<f32>(light_cells[o + 7u]);
        return dot(-dv, axis) < (cosine - 1e-4) * sqrt(d2);
    }
//#endif
    return false;
}
@group(0) @binding(2) var sky_tex: texture_cube<f32>;
@group(0) @binding(3) var sky_sampler: sampler;
// The sun's shadow cascades (sun_shadow.rs): EVSM moments, four tiles.
@group(0) @binding(4) var sun_evsm_tex: texture_2d<f32>;
//#if STORAGE_LIGHTS
@group(0) @binding(11) var lightgrid_tex: texture_3d<f32>;
fn grid_size() -> vec3<f32> { return vec3<f32>(textureDimensions(lightgrid_tex)); }
fn sky_at(t: vec3<f32>) -> vec4<f32> { return textureSampleLevel(lightgrid_tex, sky_sampler, t, 0.0); }
//#else
fn grid_size() -> vec3<f32> { return SKY_DIMS; }
fn sky_at(t: vec3<f32>) -> vec4<f32> { return packed_sky(t); }
//#endif
// Local light shadows (Studio's Future path, Studio measurements "Local light
// shadows"): EVSM moments per cube face, packed in one atlas.
struct ShadowSlot {
    pos: vec4<f32>,  // light position, w 1 / Range (negative: a SurfaceLight's one projected face)
    tile: vec4<f32>, // x fade-in, yz the light's face block in the atlas, w a face's side (texels; lshadow.rs)
    x: vec4<f32>,    // the projected face's clip x, y and w of a world position
    y: vec4<f32>,
    w: vec4<f32>,
};
// (Bindings 14, 15 and 21 are left out of the reduced binding set for
// OpenGL's 16 texture units: render.rs REDUCED_BINDINGS. The light faces
// then share the sun's atlas, as in Studio.)
//#if FULL_BINDINGS
@group(0) @binding(15) var lshadow_tex: texture_2d<f32>;
//#endif
@group(0) @binding(16) var lshadow_sampler: sampler;
//#if STORAGE_LIGHTS
@group(0) @binding(17) var<storage, read> lshadow_slots: array<ShadowSlot>;
//#else
@group(0) @binding(17) var<uniform> lshadow_slots: array<ShadowSlot, LSHADOW_MAX_LIGHTS>;
//#endif
@group(0) @binding(20) var localgrid_tex: texture_3d<f32>;
//#if STANDARD_BINDINGS
@group(0) @binding(12) var lightocc_tex: texture_3d<f32>;
// The scene environment probe (env_probe.rs): PrefilteredEnvIndoorTexture
// and PrefilteredEnvBlendTargetTexture, linear RGB, 128 px, 8 levels.
@group(0) @binding(13) var indoor_tex: texture_cube<f32>;
@group(2) @binding(5) var wet_scene: texture_2d<f32>;
//#endif
//#if FULL_BINDINGS
@group(0) @binding(21) var indoor_next: texture_cube<f32>;
@group(0) @binding(14) var brdf_lut: texture_2d<f32>;
//#endif

// Opaque draws reuse these bindings for last frame's half-size scene.
// On 13-unit GPUs we can still bind the pair without enabling refraction.
//#if HISTORY_BINDINGS
@group(2) @binding(0) var glass_scene: texture_2d<f32>;
@group(2) @binding(1) var glass_depth: texture_2d<f32>;

fn surface_light(uv: vec2<f32>) -> vec4<f32> {
    let tap = textureSampleLevel(glass_scene, sky_sampler, uv, 0.0);
    // The scene includes the sky behind silhouettes. A tap without
    // coverage must not tint a confirmed hit on a luminous edge.
    return vec4<f32>(tap.rgb * tap.rgb * tap.a, tap.a);
}
//#endif

//#if STANDARD_BINDINGS
// Filter the fraction that can refract, rather than blending foreground
// and distant view depths into a fictitious surface between them.
fn glass_transmission(uv: vec2<f32>, size: vec2<f32>, pane: f32, far_z: f32) -> f32 {
    let at = uv * size - 0.5;
    let base = vec2<i32>(floor(at));
    let blend = fract(at);
    var fraction = 0.0;
    for (var y = 0; y <= 1; y++) {
        for (var x = 0; x <= 1; x++) {
            let pixel = clamp(base + vec2<i32>(x, y), vec2<i32>(0), vec2<i32>(size) - 1);
            let z = textureLoad(glass_depth, pixel, 0).r;
            // Reversed Z is near / view Z. Uncovered sky is at the far end.
            var depth = far_z;
            if (z > 0.0) { depth = min(depth, g.ssao.z / z); }
            let weight = 1.0 - abs(blend - vec2<f32>(f32(x), f32(y)));
            fraction += weight.x * weight.y * clamp(depth - pane, 0.0, 1.0);
        }
    }
    return fraction;
}

fn glass_scene_at(rel: vec3<f32>, normal: vec3<f32>, alpha: f32, thickness: f32) -> vec4<f32> {
    let delta = -rel;
    let eta = mix(0.66, 1.0, (1.0 - alpha) * (1.0 - alpha));
    let projected = g.view_proj * vec4<f32>(rel, 1.0);
    let displaced = g.view_proj * vec4<f32>(
        -(delta * (1.0 + thickness * eta / max(dot(delta, normal), 0.01)) + normal * (thickness * (1.0 - eta))), 1.0);
    let uv = projected.xy / projected.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let refracted = displaced.xy / displaced.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let edge = refracted - vec2<f32>(0.5);
    let offset = (refracted - uv) * clamp(vec2<f32>(1.0) - 4.0 * edge * edge, vec2<f32>(0.0), vec2<f32>(1.0));
    let size = vec2<f32>(textureDimensions(glass_scene));
    // Studio 0.750 sets RefractionBias
    // to the sum of the inverse dimensions. Both taps use the same UV
    // radius, including on a non-square target.
    let radius = 1.0 / size.x + 1.0 / size.y;
    let bias = offset * (radius / max(length(offset), 1e-8));
    // Studio 0.750 GlassTransparentFS reads normalized G-buffer depth
    // scaled by 500 studs. Beyond that limit the ray stays unshifted,
    // even against the sky (zero in our reversed-Z depth texture).
    var behind = 500.0;
    // Test around the actual edge-attenuated lookup on both sides.
    let center = uv + offset;
    let fraction = min(glass_transmission(center - bias, size, projected.w, behind),
                       glass_transmission(center + bias, size, projected.w, behind));
    let s = textureSampleLevel(glass_scene, sky_sampler, uv + offset * fraction, 0.0);
    return vec4<f32>(scene_dec(s.rgb), s.a);
}
//#endif

fn sq(c: vec3<f32>) -> vec3<f32> {
    return c * c;
}

// DefaultUnifiedNeonFS.0..3: 4 * pow(1.35 * encoded Color3, 4).
// Instance colours are already squared, so square again in linear space.
const NEON_GLOW: f32 = 13.286025; // 4 * 1.35^4

// See-through Neon, as Studio draws it (Laser Tag RenderDoc captures,
// checks/laser-tag-parity/render/findings.md): DefaultUnifiedNeonFS writes
// e = sqrt(clamp(L × Exposure_DoFDistance.y)) (CB0[20].y = 0.25 × exposure)
// with alpha 1 − visibility × Transparency, and the pipeline blends
// SrcAlpha / InvSrcAlpha into the R10G10B10A2_UNORM scene, i.e. in that
// square-root encoding; ImageProcessFXCompositionLinearFS decodes 4 e².
// The scene here is linear float, so the encoded blend is done against the
// opaque snapshot (glass_scene) and returned premultiplied: exact over the
// opaque scene, see-through layers between keep their (1 − alpha) share.
fn neon_over_scene(glow: vec3<f32>, a: f32, frag: vec2<f32>) -> vec4<f32> {
//#if STANDARD_BINDINGS
    let k = 0.25 * max(g.params.y, 1e-4);
    let size = vec2<i32>(textureDimensions(glass_scene));
    let behind = max(textureLoad(glass_scene, clamp(vec2<i32>(frag), vec2<i32>(0), size - vec2<i32>(1)), 0).rgb, vec3<f32>(0.0));
    let e = a * sqrt(clamp(glow * k, vec3<f32>(0.0), vec3<f32>(1.0)))
        + (1.0 - a) * sqrt(clamp(behind * k, vec3<f32>(0.0), vec3<f32>(1.0)));
    let blended = e * e / k;
    return vec4<f32>(max(blended - (1.0 - a) * behind, vec3<f32>(0.0)), a);
//#else
    return vec4<f32>(glow * a, a);
//#endif
}
// Terrain water: the share of the sun its colour takes (all of it, shadowed,
// as Studio's LQ water: CB0[15] × skylight shadow), and
// how opaque its surface is seen from below (Studio draws it as the lit
// colour; estimated from an offline Studio's underwater shot).
const WATER_SUN: f32 = 1.0;
const WATER_BELOW_ALPHA: f32 = 0.9;
// With the camera under water, Studio draws the surface over it (terrain
// Place A) but none of the water's walls to air (Place B F4, round 25): only
// faces whose normal is at least this upright are drawn then (fog.z 2 is
// the underwater fog).
const WATER_INSIDE_MIN_UP: f32 = 0.5;
// Local lights (fitted to Studio, RMS ~3 levels): full strength out to
// LIGHT_FADE_START x Range, then x = d - 0.7 Range fades as
// 110 / (110 + x^2) times a smoothstep window to 0 at Range.
const LIGHT_FADE_START: f32 = 0.71; // Studio light record: inner = 0.71 × Range (mech::LIGHT_INNER)
const LIGHT_FALLOFF_K: f32 = 110.0;

/// ImageProcessFXCompositionLinearFS consumes linear scene values and emits
/// the rational curve directly. Its coefficients already map to display colour;
/// applying a second square root lifted highlights and flattened contrast.
fn tonemap(x: vec3<f32>) -> vec3<f32> {
    let y = max(x, vec3<f32>(0.0));
    if (g.params.z >= 0.5) { return sqrt(clamp(y,vec3<f32>(0.0),vec3<f32>(1.0))); }
    let mapped = y * (0.3 * y + vec3<f32>(0.4)) / (y * (0.3 * y + vec3<f32>(0.38)) + vec3<f32>(0.12));
    return clamp(mapped,vec3<f32>(0.0),vec3<f32>(1.0));
}

/// Split-sum environment BRDF terms (A, B) for a roughness and N·V: the
/// analytic fit to the usual lookup table (Karis 2014, mobile). Studio
/// reads PrecomputedBRDFTexture at (roughness, N·V).
fn env_brdf(rough: f32, nv: f32) -> vec2<f32> {
    let q = rough * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let a004 = min(q.x * q.x, exp2(-9.28 * nv)) * q.x + q.y;
    return vec2<f32>(-1.04, 1.04) * a004 + q.zw;
}

/// Distance falloff of a local light at distance `d` with range `r`.
fn light_falloff(d: f32, r: f32) -> f32 {
    let start = LIGHT_FADE_START * r;
    let x = clamp(d, start, r) - start;
    let t = x / max(r - start, 1e-4);
    let window = 2.0 * t * t * t - 3.0 * t * t + 1.0;
    return window * LIGHT_FALLOFF_K / (LIGHT_FALLOFF_K + x * x);
}

// Atmosphere: Studio's AdvSkyFS. The
// sky shows through the haze by t = exp2(fogOffset.x / (0.001 +
// max(dir.y, 1e-5)^fogOffset.y)); the haze is the skybox's irradiance cube
// times FogColor, plus the sun's glare; sky = mix(haze, skybox, t).

/// How much of the skybox shows through the haze in this direction (1 = no Atmosphere).
fn atmos_t(dir: vec3<f32>) -> f32 {
    if (g.atmos.w < 0.5) {
        return 1.0;
    }
    let y = max(dir.y, 1e-5);
    return clamp(exp2(g.atmos_sky.x / (ATMOS_T_EPS + pow(y, g.atmos_sky.y))), 0.0, 1.0);
}

/// The haze in this direction: the irradiance cube weighted by dir² (AdvSkyFS).
fn atmos_haze(dir: vec3<f32>) -> vec3<f32> {
    let p = clamp(dir, vec3<f32>(0.0), vec3<f32>(1.0));
    let n = clamp(-dir, vec3<f32>(0.0), vec3<f32>(1.0));
    let p2 = p * p;
    let n2 = n * n;
    return g.atmos_cube[0].rgb * p2.x + g.atmos_cube[1].rgb * n2.x
        + g.atmos_cube[2].rgb * p2.y + g.atmos_cube[3].rgb * n2.y
        + g.atmos_cube[4].rgb * p2.z + g.atmos_cube[5].rgb * n2.z;
}

fn sky_color(dir: vec3<f32>) -> vec3<f32> {
    return sky_color_lod(dir, 0.0);
}

/// The sky as a surface of this roughness reflects it: Studio reads its
/// prefiltered cube at mip roughness × ENV_SPEC_LOD_SPAN; here that span
/// ends at the skybox's coarsest mip.
fn sky_rough(dir: vec3<f32>, rough: f32) -> vec3<f32> {
    let top = f32(textureNumLevels(sky_tex)) - 1.0;
    return sky_color_lod(dir, max(top - ENV_SPEC_LOD_SPAN * (1.0 - rough), 0.0));
}

fn sky_color_lod(dir: vec3<f32>, lod: f32) -> vec3<f32> {
    return sky_color_lod_k(dir, lod, vec3<f32>(1.0));
}

/// Studio's PrefilteredEnvTexture at `lod_from_base` (0..5 from the 128px
/// base mip). When Atmosphere is baked into the prefiltered mips of `sky_tex`
/// (`g.atmos_glare.w > 0.5`), those mips already contain AdvSkyEnvFS
/// (sky + haze + sun glare) GGX-prefiltered and sqrt(lin / 4) encoded, so
/// sampling stays smooth across the horizon instead of dropping to haze at
/// dir.y <= 0.
fn env_sky_lod(dir: vec3<f32>, lod_from_base: f32) -> vec3<f32> {
    let top = f32(textureNumLevels(sky_tex)) - 1.0;
    let lod = min(max(top - (ATMOS_ENV_CUBE_LEVELS - 1.0), 0.0) + lod_from_base, top);
    if (BLEND_GRID_SKY || (g.atmos_glare.w > 0.5 && g.params.w > 0.5)) {
        let t = textureSampleLevel(sky_tex, sky_sampler, dir, lod).rgb;
        return 4.0 * sq(t);
    }
    return sky_color_lod(dir, lod);
}

/// The drawn sky's time-of-day level in this direction, squared: Studio's
/// SkyVS / AdvSkyVS multiply the skybox texel by
/// mix(c1, c0, clamp(worldY / 1700, 0, 1)) and the FS squares it (c0, c1 from
/// SkyGradientTop / Bottom, unsquared). The skybox mesh is a cube centered on
/// the camera with half-extent 1350 for AdvSky (with Atmosphere) and 2700 for
/// plain Sky (without Atmosphere).
fn sky_level(dir: vec3<f32>) -> vec3<f32> {
    if (g.sky_rot.w <= 0.0) {
        return vec3<f32>(1.0);
    }
    let m = max(max(abs(dir.x), abs(dir.y)), abs(dir.z));
    let half_extent = select(2700.0, 1350.0, g.atmos.w > 0.5);
    let cube_y = dir.y * half_extent / max(m, 1e-5);
    let q = clamp(cube_y * (1.0 / 1700.0), 0.0, 1.0);
    let l = mix(sqrt(max(g.sky_grad[1].rgb, vec3<f32>(0.0))), sqrt(max(g.sky_grad[0].rgb, vec3<f32>(0.0))), q);
    return l * l;
}

/// sky_color_lod with the skybox's texels (before any haze) times `k`.
fn sky_color_lod_k(dir: vec3<f32>, lod: f32, k: vec3<f32>) -> vec3<f32> {
    var c: vec3<f32>;
    if (g.params.w > 0.5) {
        // Skybox faces (custom or default sky512_*), dimmed by time-of-day levels.
        let t = textureSampleLevel(sky_tex, sky_sampler, dir, lod).rgb;
        c = sq(t) * k;
    } else {
        let h = clamp(dir.y, -1.0, 1.0);
        c = mix(g.sky_horizon.rgb, g.sky_top.rgb, pow(clamp(h, 0.0, 1.0), 0.55));
        if (h < 0.0) {
            c = mix(g.sky_horizon.rgb, g.sky_horizon.rgb * 0.55, clamp(-h * 3.0, 0.0, 1.0));
        }
        c = c * k;
    }
    if (g.atmos.w < 0.5) {
        return c;
    }
    let t = atmos_t(dir);
    // The sun's glare: Lamp0Color x clamp((0.5 + 0.5 dot(dir, toward sun))^exp x (1 - t)) x Glare.
    let gl = clamp(pow(vec3<f32>(0.5 + 0.5 * dot(dir, normalize(g.sun_dir.xyz))), g.atmos_glare.xyz) * (1.0 - t),
        vec3<f32>(0.0), vec3<f32>(1.0)) * g.atmos_sky.z;
    let haze = atmos_haze(dir) + g.sun_color.rgb * g.sun_dir.w * gl;
    return mix(haze, c, t);
}

// ------------------------------------------------------------------ sky

struct SkyOut {
    @invariant @builtin(position) pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
};

@vertex
fn vs_sky(@builtin(vertex_index) i: u32) -> SkyOut {
    let x = f32(i32(i & 1u) * 4 - 1);
    let y = f32(i32(i >> 1u) * 4 - 1);
    var o: SkyOut;
    o.pos = vec4<f32>(x, y, 0.0, 1.0);
    o.ndc = vec2<f32>(x, y);
    return o;
}

/// The camera is in terrain water (fog.z 2; 3 is Atmosphere).
fn under_water() -> bool {
    return g.fog.z > 1.5 && g.fog.z < 2.5;
}

/// How fogged a point `d` studs away is: Lighting's FogStart / FogEnd fog,
/// or under terrain water (fog.z 2) Studio's exp2 curve, 2^(a − k·d) − 1
/// visible. FogStart / FogEnd use the same form (Windows 0.744 Studio:
/// k = 1 / (FogEnd − FogStart), FogParams = (k·FogEnd, 0, −k, 1)), so
/// 2^((FogEnd − d) / (FogEnd − FogStart)) − 1 is visible: not linear
///.
fn fog_amount(d: f32) -> f32 {
    if (BLEND_GRID_SKY || g.fog.z > 2.5) {
        // Atmosphere: e^(−k·max(d − StartDistance, 0)), kept in exp2 form
        // (fog.x = k·StartDistance; the clamp holds it clear before that).
        return 1.0 - clamp(exp2(min(g.fog.x - g.fog.y * d, 8.0)), 0.0, 1.0);
    }
    if (g.fog.z > 1.5) {
        return 1.0 - clamp(exp2(min(g.fog.x - g.fog.y * d, 8.0)) - 1.0, 0.0, 1.0);
    }
    return 1.0 - clamp(exp2(min((g.fog.y - d) * g.fog_color.w, 8.0)) - 1.0, 0.0, 1.0);
}

/// The fog's colour; under water the WaterColor lit by ambient and sun.
fn fog_rgb() -> vec3<f32> {
    if (under_water()) {
        return g.fog_color.rgb * (g.ambient.rgb + g.outdoor.rgb + g.sun_color.rgb * g.sun_dir.w * max(g.sun_dir.y, 0.0));
    }
    return g.fog_color.rgb;
}

fn atmosphere_fog_rgb(rel: vec3<f32>, visibility: f32) -> vec3<f32> {
    return env_sky_lod(normalize(rel), max(g.atmos_sky.w, visibility) * ATMOS_FOG_MIP);
}

/// The fog's colour for a point: with an Atmosphere, the sky behind it
/// (Studio's FS samples its sky cube along the view ray when FogParams.w
/// is 0); otherwise fog_rgb.
fn fog_rgb_at(world: vec3<f32>) -> vec3<f32> {
    if (g.fog.z > 2.5) {
        // Studio's part FS: PrefilteredEnvTexture along the view ray at
        // mip max(Offset, visibility) x 5.
        let rel = world - g.cam_pos.xyz;
        let vis = 1.0 - fog_amount(length(rel));
        return atmosphere_fog_rgb(rel, vis);
    }
    return fog_rgb();
}

/// Blends `c` toward `fog_c` by fog amount `f` using `fog_c + (c - fog_c) * (1 - f)`,
/// identical to `mix(c, fog_c, f)` for standard FogColor in [0, 1] while preserving
/// float32 lerp quantization when HDR FogColor values are used for stylized lighting.
fn apply_fog(c: vec3<f32>, fog_c: vec3<f32>, f: f32) -> vec3<f32> {
    let vis = 1.0 - f;
    let diff = c - fog_c;
    return fog_c + diff * vis;
}

fn hash3(p: vec3<f32>) -> f32 {
    return fract(sin(dot(p, vec3<f32>(12.9898, 78.233, 37.719))) * 43758.5453);
}

/// Sun celestial body (Studio's AdvSunVS / AdvSunFS): tangent-plane billboard
/// at the astronomical sun direction with angular diameter Sky.SunAngularSize,
/// modulated by Sky.SunTextureId (or a matched procedural disc fallback),
/// attenuated by Atmosphere zenith transmittance exp2(fogOffset.x), and
/// additively blended in Studio's sqrt-encoded HDR scene space so the bright
/// white core clips cleanly into Bloom.
fn add_sun_disc(c: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    if (g.sun_disc.w <= 0.0) {
        return c;
    }
    let s = g.sun_disc.xyz;
    let cos_a = dot(dir, s);
    if (cos_a <= 0.0) {
        return c;
    }
    let u_raw = vec3<f32>(0.0, 1.0, 0.0) - s * s.y;
    let sun_up = select(
        normalize(vec3<f32>(0.0, 0.0, 1.0) - s * s.z),
        normalize(u_raw),
        length(u_raw) > 0.001,
    );
    let sun_right = cross(s, sun_up);
    let p = dir / cos_a - s;
    let q = vec2<f32>(dot(p, sun_right), dot(p, sun_up)) / g.sun_disc.w;
    if (abs(q.x) > 1.0 || abs(q.y) > 1.0) {
        return c;
    }

    var tex_rgb = vec3<f32>(1.0);
    var tex_a = 0.0;
    if (g.sun_disc_color.w > 0.5) {
        let uv = vec2<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
        let t = textureSampleLevel(tex, tex_sampler, uv, 0.0);
        tex_rgb = t.rgb;
        tex_a = t.a;
    } else {
        // Offline procedural fallback matching Roblox's default sun texture (6196665106).
        let r = length(q);
        tex_a = pow(max(1.0 - smoothstep(0.45, 1.0, r), 0.0), 0.95);
    }

    if (tex_a <= 0.0) {
        return c;
    }

    // AdvSunFS / SkyFS: (tex.rgb * color)^2 * exp2(fogOffset.x), then additive
    // blend in Studio's sqrt(clamp(L * 0.25 * exposure, 0, 1)) scene encoding.
    // With Atmosphere (AdvSky), Studio draws the sun quad 3 consecutive times
    // with (ONE, ONE) additive blending; legacy Sky (no Atmosphere) draws 1x.
    let atmos_on = g.atmos.w > 0.5;
    let atmos_atten = select(1.0, exp2(g.atmos_sky.x), atmos_on);
    let draws = select(1.0, 3.0, atmos_on);
    let sun_lin = (tex_rgb * tex_rgb) * g.sun_disc_color.rgb * atmos_atten;
    let k = 0.25 * max(g.params.y, 1e-4);
    let e_sky = sqrt(clamp(max(c, vec3<f32>(0.0)) * k, vec3<f32>(0.0), vec3<f32>(1.0)));
    let e_sun = sqrt(clamp(max(sun_lin, vec3<f32>(0.0)) * k, vec3<f32>(0.0), vec3<f32>(1.0))) * tex_a;
    let e_out = min(e_sky + e_sun * draws, vec3<f32>(1.0));
    return e_out * e_out / k;
}

/// Moon celestial body: tangent-plane billboard at GetMoonDirection with
/// angular diameter Sky.MoonAngularSize, modulated by Sky.MoonTextureId (bound
/// at emissive_tex) or a procedural lunar disc fallback, attenuated by
/// Atmosphere zenith transmittance exp2(fogOffset.x) and additively blended in
/// Studio's sqrt-encoded HDR scene space.
fn add_moon_disc(c: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    if (g.moon_disc.w <= 0.0) {
        return c;
    }
    let m = g.moon_disc.xyz;
    let cos_a = dot(dir, m);
    if (cos_a <= 0.0) {
        return c;
    }
    let u_raw = vec3<f32>(0.0, 1.0, 0.0) - m * m.y;
    let moon_up = select(
        normalize(vec3<f32>(0.0, 0.0, 1.0) - m * m.z),
        normalize(u_raw),
        length(u_raw) > 0.001,
    );
    let moon_right = cross(m, moon_up);
    let p = dir / cos_a - m;
    let q = vec2<f32>(dot(p, moon_right), dot(p, moon_up)) / g.moon_disc.w;
    if (abs(q.x) > 1.0 || abs(q.y) > 1.0) {
        return c;
    }

    var tex_rgb = vec3<f32>(1.0);
    var tex_a = 0.0;
    if (g.moon_disc_color.w > 0.5) {
        let uv = vec2<f32>(q.x * 0.5 + 0.5, 0.5 - q.y * 0.5);
        let t = textureSampleLevel(emissive_tex, tex_sampler, uv, 0.0);
        tex_rgb = t.rgb;
        tex_a = t.a;
    } else {
        // Offline procedural fallback matching Roblox's default moon texture.
        let r = length(q);
        let edge = 1.0 - smoothstep(0.76, 0.92, r);
        let halo = 0.14 * pow(max(1.0 - smoothstep(0.72, 1.0, r), 0.0), 1.8);
        let maria = 0.5 + 0.5 * sin(q.x * 5.2 + 0.8) * cos(q.y * 4.7 - 0.5)
            * sin((q.x - q.y) * 3.1 + 1.2);
        tex_rgb = vec3<f32>(0.93, 0.95, 1.0) * (0.84 + 0.16 * maria);
        tex_a = clamp(edge + halo, 0.0, 1.0);
    }

    if (tex_a <= 0.0) {
        return c;
    }

    let atmos_atten = select(1.0, exp2(g.atmos_sky.x), g.atmos.w > 0.5);
    let moon_lin = (tex_rgb * tex_rgb) * g.moon_disc_color.rgb * atmos_atten;
    let k = 0.25 * max(g.params.y, 1e-4);
    let e_sky = sqrt(clamp(max(c, vec3<f32>(0.0)) * k, vec3<f32>(0.0), vec3<f32>(1.0)));
    let e_moon = sqrt(clamp(max(moon_lin, vec3<f32>(0.0)) * k, vec3<f32>(0.0), vec3<f32>(1.0))) * tex_a;
    let e_out = min(e_sky + e_moon, vec3<f32>(1.0));
    return e_out * e_out / k;
}

/// Night starfield (Sky.StarCount in g.sky_rot.x): jittered cube-face grid
/// weighted by exact cube-to-sphere solid angle so density is uniform across
/// the sky, with resolution-independent ~1 px anti-aliased points and natural
/// stellar brightness/color variation, attenuated by horizon haze.
fn night_stars(dir: vec3<f32>, px_ang: f32) -> vec3<f32> {
    if (g.sky_rot.x <= 0.5 || dir.y <= 0.0 || g.fog.w >= 0.999) {
        return vec3<f32>(0.0);
    }
    let a = abs(dir);
    var face = 0.0;
    var uv = vec2<f32>(0.0);
    if (a.x >= a.y && a.x >= a.z) {
        face = select(1.0, 0.0, dir.x >= 0.0);
        uv = dir.zy / a.x;
    } else if (a.y >= a.z) {
        face = select(3.0, 2.0, dir.y >= 0.0);
        uv = dir.xz / a.y;
    } else {
        face = select(5.0, 4.0, dir.z >= 0.0);
        uv = dir.xy / a.z;
    }
    let grid_n = 48.0;
    let cell = floor((uv * 0.5 + vec2<f32>(0.5)) * grid_n);
    let cell_uv = ((cell + vec2<f32>(0.5)) / grid_n) * 2.0 - vec2<f32>(1.0);
    // Exact solid angle of this cube-face cell: (2 / N)^2 * (1 + u^2 + v^2)^(-3/2).
    let cell_sr = (4.0 / (grid_n * grid_n)) * pow(1.0 + dot(cell_uv, cell_uv), -1.5);
    let seed = vec3<f32>(cell, face * 19.37 + 1.0);
    let prob = clamp(g.sky_rot.x * cell_sr * (1.0 / 12.5663706), 0.0, 0.95);
    if (hash3(seed) >= prob) {
        return vec3<f32>(0.0);
    }
    let jitter = vec2<f32>(
        hash3(seed + vec3<f32>(11.7, 3.1, 5.9)),
        hash3(seed + vec3<f32>(2.3, 17.3, 9.7)),
    ) * 0.70 + vec2<f32>(0.15);
    let star_uv = ((cell + jitter) / grid_n) * 2.0 - vec2<f32>(1.0);
    var star_raw: vec3<f32>;
    if (face < 0.5) {
        star_raw = vec3<f32>(1.0, star_uv.y, star_uv.x);
    } else if (face < 1.5) {
        star_raw = vec3<f32>(-1.0, star_uv.y, star_uv.x);
    } else if (face < 2.5) {
        star_raw = vec3<f32>(star_uv.x, 1.0, star_uv.y);
    } else if (face < 3.5) {
        star_raw = vec3<f32>(star_uv.x, -1.0, star_uv.y);
    } else if (face < 4.5) {
        star_raw = vec3<f32>(star_uv.x, star_uv.y, 1.0);
    } else {
        star_raw = vec3<f32>(star_uv.x, star_uv.y, -1.0);
    }
    let star_dir = normalize(star_raw);
    let dist_px = length(dir - star_dir) / max(px_ang, 1e-5);
    let falloff = clamp(1.0 - dist_px / 1.05, 0.0, 1.0);
    let shape = pow(falloff, 1.6);
    if (shape <= 0.0) {
        return vec3<f32>(0.0);
    }
    let h_mag = hash3(seed + vec3<f32>(7.31, 1.7, 3.9));
    let mag = 0.015 + 0.175 * pow(h_mag, 3.4);
    let h_col = hash3(seed + vec3<f32>(23.1, 13.7, 7.1));
    var tint = vec3<f32>(1.0, 0.99, 0.97);
    if (h_col < 0.30) {
        tint = vec3<f32>(1.0, 0.78, 0.62);
    } else if (h_col > 0.65) {
        tint = vec3<f32>(0.68, 0.82, 1.0);
    }
    let horizon = smoothstep(0.0, 0.06, dir.y);
    // AdvStarsFS attenuates stars by zenith transmittance exp2(fogOffset.x).
    let star_atmos = select(1.0, exp2(g.atmos_sky.x), g.atmos.w > 0.5);
    return tint * (mag * shape * horizon * (1.0 - g.fog.w) * star_atmos);
}

@fragment
fn fs_sky(in: SkyOut) -> @location(0) vec4<f32> {
    // inv_view_proj is camera-relative, so the far point is the direction
    // (subtracting a far-out cam_pos here made the sky wobble as it moved).
    let far = g.inv_view_proj * vec4<f32>(in.ndc, 1.0, 1.0);
    let dir = normalize(far.xyz / far.w);
    let px_ang = max(length(dpdx(dir)), length(dpdy(dir)));
    var c = sky_color_lod_k(dir, 0.0, sky_level(dir));
    if (under_water()) {
        let uw = fog_rgb();
//#if PIXEL_PROBE
        pixel_probe_push(in.pos, 5.0, 128u, 1.0, uw, 0.0, dir, 0.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0), uw);
//#endif
        return vec4<f32>(scene_enc(uw), 1.0);
    }
    c += night_stars(dir, px_ang);
    c = add_sun_disc(c, dir);
    c = add_moon_disc(c, dir);
//#if PIXEL_PROBE
    pixel_probe_push(in.pos, 5.0, 0u, 1.0, c, 0.0, dir, 0.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), 0.0, vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0), c);
//#endif
    return vec4<f32>(scene_enc(c), 1.0);
}

// ---------------------------------------------------------------- parts

struct PartIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) r0: vec4<f32>,   // right axis, pos.x
    @location(3) r1: vec4<f32>,   // up axis, pos.y
    @location(4) r2: vec4<f32>,   // back axis, pos.z
    @location(5) size: vec4<f32>, // size, w depth bias
    @location(6) color: vec4<f32>,
    @location(7) extra: vec4<f32>, // x material (1 neon, 2 smooth, 3 glass, 4 metal), y placeholder, z Reflectance, w texture mode
    @location(8) uv: vec2<f32>,
    @location(12) projection: vec4<f32>,
    @location(9) uvt: vec4<f32>,   // uv scale (xy) and offset (zw)
    @location(10) emissive: vec4<f32>, // SurfaceAppearance EmissiveTint^2 x EmissiveStrength
    @location(11) vcol: vec4<f32>,     // per-vertex colour (sRGB; a 0 = the part's Color): a 1 union child colours, a in [-2, -1] mesh vertex colours (alpha -a - 1)
    @location(13) tint: vec4<f32>,     // SurfaceAppearance.Color (sRGB, 0..1), w 1 = drawn with a SurfaceAppearance
//#if FULL_BINDINGS
    @location(14) tangent: vec4<f32>,  // the mesh's tangent in its unit box (vertex.rs tangents), w handedness; 0 = none
//#endif
};

// Pack three 0..1 channels into an exact 24-bit unsigned integer stored as f32.
// Every integer in 0..=16,777,215 (2^24 - 1) is exact in IEEE-754 binary32,
// avoiding Qualcomm Adreno 6xx's 16-bit truncation of `flat uvec4` varyings in
// OpenGL ES 3.0 / WebGL2 as well as `bitcast<f32>` NaN hazards.
fn pack3u8_f(v: vec3<f32>) -> f32 {
    let c = vec3<u32>(clamp(v, vec3<f32>(0.0), vec3<f32>(1.0)) * 255.0 + 0.5);
    return f32((c.x & 255u) | ((c.y & 255u) << 8u) | ((c.z & 255u) << 16u));
}

fn unpack3u8_f(p: f32) -> vec3<f32> {
    let u = u32(round(p));
    return vec3<f32>(
        f32(u & 255u),
        f32((u >> 8u) & 255u),
        f32((u >> 16u) & 255u),
    ) * (1.0 / 255.0);
}

// A flat f32 can carry 30 bits without NaNs, infinities or subnormals.
// Shift into [0x20000000, 0x5fffffff] so even the smallest word is a
// normal float. No interpolation or arithmetic touches these varyings.
fn flat_word(bits: u32) -> f32 {
    return bitcast<f32>(bits + 0x20000000u);
}

fn read_word(value: f32) -> u32 {
    return bitcast<u32>(value) - 0x20000000u;
}

// Packed into 8 vec4<f32> inter-stage locations (0..7) with zero integer
// varyings so WebGL2 contexts with strict MAX_VARYING_VECTORS = 8 (Firefox/
// LibreWolf RFP) link cleanly, and part color/alpha plus emissive_albedo are
// passed as plain floats rather than 24-bit bit-packed `flat` varyings (which
// Qualcomm Adreno 6xx GLES drivers can truncate to 16 bits, zeroing blue).
struct PartOut {
    // (invariant: the depth prepass computes the same position from vs_part
    // in another pipeline)
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) p0: vec4<f32>, // xyz = world, w = uv.x
    @location(1) p1: vec4<f32>, // xyz = normal, w = uv.y
    @location(2) p2: vec4<f32>, // xyz = local + half, w = vcol_a
    @location(3) p3: vec4<f32>, // xyz = objn, w = vcol_r
    @location(4) p4: vec4<f32>, // xy = vcol_gb (or oblique face_studs when oblique!=0), zw = mscale.zw
    @location(5) p5: vec4<f32>, // xyz = linear part color, w = part alpha (plain floats, never bit-packed)
    @location(6) @interpolate(flat) f0: vec4<f32>, // albedo, tint + low 6 look bits, reflectance, code + clamp + finish + flags
    @location(7) @interpolate(flat) f1: vec4<f32>, // x = packed(19b)|em_exp(5b)|look_hi(2b)|water(2b)|pixelated|oblique, y = size.y, z = mscale.x, w = em_rgb(24b)
//#if FULL_BINDINGS
    @location(8) tan: vec4<f32>, // xyz = the mesh's tangent in world space (U's direction), w = handedness; 0 = none
//#endif
};

struct PartData {
    rel: vec3<f32>,
    world: vec3<f32>,
    normal: vec3<f32>,
    color: vec4<f32>,
    extra: vec4<f32>,
    corner: vec3<f32>,
    uv: vec2<f32>,
    emissive: vec3<f32>,
    emissive_albedo: f32,
    size_y: f32,
    objn: vec3<f32>,
    mscale: vec4<f32>,
    oblique: u32,
    oblique_uv: vec2<f32>,
    decal_clamp: bool,
    pixelated: bool,
    vtint: vec4<f32>,
    tint: vec4<f32>,
    /// The SurfaceAppearance look slot (surface_look.rs), 0 none.
    look: u32,
    finish: u32,
    dry: bool,
    pool: vec2<f32>, // depth and the squared screen gradient of depth
};

fn unpack_part(in: PartOut) -> PartData {
    var d: PartData;
    d.rel = in.p0.xyz;
    d.world = in.p0.xyz + g.cam_pos.xyz;
    d.normal = in.p1.xyz;
    d.uv = vec2<f32>(in.p0.w, in.p1.w);
    d.corner = in.p2.xyz;
    d.objn = in.p3.xyz;
    d.color = in.p5;
    let refl = in.f0.z;
    let f0y = read_word(in.f0.y);
    let f0w = read_word(in.f0.w);
    let f1x = read_word(in.f1.x);
    let code = f0w & 0x1FFFu;
    d.decal_clamp = ((f0w >> 13u) & 1u) != 0u;
    let flags = f0w >> 24u;
    d.pixelated = ((f1x >> 28u) & 1u) != 0u;
    let mode = flags & 0xFu;
    let has_vtint = (flags >> 4u) & 1u;
    let tint_on = (flags >> 5u) & 1u;
    d.oblique = f1x >> 29u;
    d.look = (f0y >> 24u) | (((f1x >> 24u) & 3u) << 6u);
    let vcol_rgb = vec3<f32>(in.p3.w, in.p4.x, in.p4.y);
    d.vtint = select(vec4<f32>(1.0), vec4<f32>(vcol_rgb, in.p2.w), has_vtint != 0u);
    d.tint = vec4<f32>(unpack3u8_f(f32(f0y & 0xffffffu)), f32(tint_on));
    d.oblique_uv = in.p4.xy;
    d.finish = (f0w >> 14u) & 1023u;
    d.dry = (f1x & (1u << 26u)) != 0u;
    let wet_cover = (f1x & (1u << 27u)) != 0u;
    // Studio retains the substrate by storing half the depth in inverse alpha.
    d.pool = vec2<f32>(select(0.0, 2.0 * (1.0 - d.vtint.a), wet_cover), 0.0);
    let packed = f1x & 0x7FFFFu;
    d.extra = vec4<f32>(f32(code), f32(packed), refl, f32(mode));
    d.emissive_albedo = in.f0.x;
    let em_exp = f32((f1x >> 19u) & 31u) - 15.0;
    d.emissive = unpack3u8_f(in.f1.w) * exp2(em_exp);
    d.size_y = in.f1.y;
    d.mscale = vec4<f32>(in.f1.z, in.f1.z, in.p4.zw);
    return d;
}

// Both opaque material entry points call this in uniform control flow,
// before a material, normal or shadow decision can diverge within a quad.
fn unpack_surface(in: PartOut) -> PartData {
    var d = unpack_part(in);
    let slope = vec2<f32>(dpdx(d.pool.x), dpdy(d.pool.x));
    d.pool.y = dot(slope, slope);
    return d;
}

@group(0) @binding(7) var studs_tex: texture_2d<f32>;
@group(0) @binding(8) var studs_sampler: sampler;
@group(0) @binding(22) var low_material_sampler: sampler;
// Material texture packs (matpack.rs), one layer per pack: colour + height,
// and normal X/Y + roughness + metalness.
@group(0) @binding(9) var mat_albedo: texture_2d_array<f32>;
@group(0) @binding(10) var mat_surface: texture_2d_array<f32>;
@group(0) @binding(19) var mat_emission: texture_2d_array<f32>;
// Studio's PartMaterialConsts per material layer (render.rs MaterialArrays,
// mech.rs PART_MATERIAL_FULL_*): five rows per layer; see render.rs.
// Then the 32² detiling noise and packed 128² Wang indices.
// Then the SurfaceAppearance look slots (surface_look.rs): four rows
// each from slot 1 at SA_LOOK_BASE.
//#if FULL_MAT_PARAMS
const MAT_PARAM_LAYERS: u32 = 256u;
const SA_LOOK_BASE: u32 = 2560u;
const SA_LOOK_SLOTS: u32 = 255u;
@group(0) @binding(18) var<uniform> mat_params: array<vec4<f32>, 3584>;
//#else
const MAT_PARAM_LAYERS: u32 = 128u;
const SA_LOOK_BASE: u32 = 896u;
const SA_LOOK_SLOTS: u32 = 32u;
@group(0) @binding(18) var<uniform> mat_params: array<vec4<f32>, 1024>;
//#endif

/// The detiling noise at `uv`, bilinear and wrapping like Studio's sampler.
fn detile_noise(uv: vec2<f32>) -> f32 {
    let p = uv * 32.0 - vec2<f32>(0.5);
    let f = fract(p);
    let i = vec2<i32>(floor(p));
    var v: array<f32, 4>;
    for (var k = 0; k < 4; k++) {
        let c = (i + vec2<i32>(k & 1, k >> 1)) & vec2<i32>(31);
        let n = u32(c.y * 32 + c.x);
        v[k] = mat_params[5u * MAT_PARAM_LAYERS + n / 4u][n % 4u];
    }
    return mix(mix(v[0], v[1], f.x), mix(v[2], v[3], f.x), f.y);
}

// Point/wrap Wang index, DDS channels L and A exposed as RG by Studio.
fn wang_uv(uv: vec2<f32>) -> vec2<f32> {
    let tile = uv * WANG_CELLS;
    let cell = vec2<i32>(floor(tile)) & vec2<i32>(127);
//#if FULL_MAT_PARAMS
    let n = u32(cell.y * 128 + cell.x);
    let packed = u32(mat_params[5u * MAT_PARAM_LAYERS + 256u + n / 16u][(n / 4u) % 4u]);
    let index = (packed >> ((n % 4u) * 4u)) & 15u;
//#else
    let h = u32(cell.x) * 374761393u + u32(cell.y) * 668265263u;
    let index = ((h ^ (h >> 13u)) * 1274126177u) & 15u;
//#endif
    return (vec2<f32>(f32(index & 3u), f32(index >> 2u)) + fract(tile)) / WANG_CELLS;
}

/// Snaps UVs to texel centers with a thin anti-aliased border between texels so
/// pixelated surfaces stay crisp without shimmering in motion. Uses precomputed
/// uniform-flow UV derivatives so it is uniformity-safe on every backend.
fn pixelated_uv(uv: vec2<f32>, udx: vec2<f32>, udy: vec2<f32>, dims: vec2<u32>) -> vec2<f32> {
    let sz = vec2<f32>(dims);
    let tex_uv = uv * sz;
    let fw = abs(udx * sz) + abs(udy * sz);
    let k = vec2<f32>(0.5) / max(fw * SURFACE_PIXELATED_FILTER_WIDTH, vec2<f32>(1e-5));
    let f = fract(tex_uv);
    return (floor(tex_uv) + min(k * f, vec2<f32>(0.5)) + max(k * (f - vec2<f32>(1.0)) + vec2<f32>(0.5), vec2<f32>(0.0))) / sz;
}

/// A normal map texel (Roblox maps: X right, Y up the image) as (x, y, z).
fn mat_normal(t: vec4<f32>) -> vec3<f32> {
    let xy = t.rg * 2.0 - vec2<f32>(1.0);
    return vec3<f32>(xy, sqrt(clamp(1.0 - dot(xy, xy), 0.0, 1.0)));
}

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var tex_sampler: sampler;
@group(1) @binding(2) var emissive_tex: texture_2d<f32>;
@group(1) @binding(3) var surface_tex: texture_2d<f32>;
//#if FULL_BINDINGS
@group(1) @binding(4) var roughness_tex: texture_2d<f32>;
@group(1) @binding(5) var metalness_tex: texture_2d<f32>;
//#endif

fn part_world(v: PartIn) -> vec3<f32> {
    let l = v.pos * v.size.xyz;
    let origin = vec3<f32>(v.r0.w, v.r1.w, v.r2.w);
    return v.r0.xyz * l.x + v.r1.xyz * l.y + v.r2.xyz * l.z + origin;
}

/// Vertex offset relative to `ref_pos`, subtracting instance origin before
/// adding local scaled coordinates to prevent `f32` cancellation far from origin.
fn part_rel(v: PartIn, ref_pos: vec3<f32>) -> vec3<f32> {
    let l = v.pos * v.size.xyz;
    let origin = vec3<f32>(v.r0.w, v.r1.w, v.r2.w);
    return (origin - ref_pos) + (v.r0.xyz * l.x + v.r1.xyz * l.y + v.r2.xyz * l.z);
}

fn part_out(v: PartIn) -> PartOut {
    let rel = part_rel(v, g.cam_pos.xyz);
    let s = max(v.size.xyz, vec3<f32>(1e-4));
    let n = v.r0.xyz * (v.normal.x / s.x) + v.r1.xyz * (v.normal.y / s.y) + v.r2.xyz * (v.normal.z / s.z);
    var o: PartOut;
    o.clip = g.view_proj * vec4<f32>(rel, 1.0);
    o.clip.z = o.clip.z * (1.0 + v.size.w);
    var part_color = v.color;
    var has_vtint = 0u;
    var vcol_rgb = vec3<f32>(1.0);
    var vcol_a = 1.0;
    if (v.vcol.a > 0.5) {
        part_color = vec4<f32>(sq(v.vcol.rgb), v.color.a);
    } else if (v.vcol.a < -0.5) {
        // Mesh vertex colours (mesh.rs gpu_colors): Studio's part VS takes
        // VARYING2 = COLOR0 × the instance colour, alpha included; fs_part
        // multiplies it into Color or the texture (texture × VARYING2)².
        // Squared in fs_part, after interpolation, as Studio's FS does: a
        // 0.2 → 0.8 gradient is 0.5² at its midpoint (DefaultUnified*FS).
        has_vtint = 1u;
        vcol_rgb = v.vcol.rgb;
        vcol_a = -v.vcol.a - 1.0;
    }
    let local = v.pos * v.size.xyz;
    var uv_out = v.uv * v.uvt.xy + v.uvt.zw;
    // Only untextured mesh materials use negative projection tags. A
    // Texture's negative V offset is an ordinary signed translation.
    let projected_mesh = (u32(v.extra.x + 0.5) & 8u) != 0u && v.extra.w == 0.0 && v.uvt.w < 0.0;
    if (projected_mesh && v.uvt.w > -2.5) {
        // CSGMDL plane IDs: Studio. Tag zero preserves UVs.
        // MeshParts without TextureID share the normal-selected stud projection below.
        // Loaded positions are centered and divided by decoded extent.
        // local restores studs (normalized position * current Size).
        // This branch is for resized unions and MeshParts. Unchanged
        // unions use the -3 sentinel above to preserve authored UVs.
        let p = local;
        let modern = v.projection.w >= 9.0;
        let tag = u32(v.projection.w) - select(0u, 8u, modern);
        var uv = v.uv;
        if (tag == 1u) { uv = vec2<f32>(-p.z, -p.y); }
        else if (tag == 2u) { uv = vec2<f32>(-p.x, -p.z); }
        else if (tag == 3u) { uv = vec2<f32>(p.x, -p.y); }
        else if (tag == 4u) { uv = vec2<f32>(p.z, -p.y); }
        else if (tag == 5u) { uv = vec2<f32>(p.x, -p.z); }
        else if (tag == 6u) { uv = vec2<f32>(-p.x, -p.y); }
        if (v.uvt.w < -1.5 || all(v.projection.xyz == vec3<f32>(0.0))) {
            // Uploaded mesh normals include the normalization extent.
            let source_normal = select(v.normal, v.normal / max(v.projection.xyz, vec3<f32>(1e-4)), v.uvt.w < -1.5);
            let a = abs(source_normal);
            uv = vec2<f32>(p.x, -p.y);
            if (a.x >= a.y && a.x >= a.z) {
                uv = vec2<f32>(select(p.z, -p.z, v.normal.x > 0.0), -p.y);
            } else if (a.y >= a.z) {
                uv = vec2<f32>(select(p.x, -p.x, v.normal.y > 0.0), -p.z);
            } else if (v.normal.z < 0.0) { uv = vec2<f32>(-p.x, -p.y); }
        }
        uv_out = uv * v.uvt.x + select(v.uvt.yz, vec2<f32>(0.0), v.uvt.w == -2.0);
    } else if (projected_mesh) {
        // Authored CSG coordinates use the same scale and phase as resized CSG.
        uv_out = v.uv * v.uvt.x + v.uvt.yz;
    }

    // A Decal / Texture (mode 2) has no legacy surfaces: their bits say
    // whether the image ends at its edges and how far it is turned about its
    // middle, clockwise (scene.rs DecalDesc::edge_and_turn).
    let mode = u32(v.extra.w + 0.5) & 0xFu;
    let extra_y = u32(round(v.extra.y));
    let water_flags = (extra_y >> 20u) & 3u;
    var packed = extra_y & 0x7FFFFu;
    var decal_clamp = 0u;
    var turned = false;
    if (mode == 2u) {
        decal_clamp = (packed >> 1u) & 1u;
        let turn = f32(packed >> 2u) * (6.28318530718 / 131072.0);
        packed = packed & 1u;
        if (turn != 0.0) {
            turned = true;
            let c = cos(turn);
            let s = sin(turn);
            let at = uv_out - vec2<f32>(0.5);
            uv_out = vec2<f32>(c * at.x + s * at.y, c * at.y - s * at.x) + vec2<f32>(0.5);
        }
    }

    let half = v.size.xyz * 0.5;
    let corner = local + half;
    let code = u32(v.extra.x + 0.5) & 0x1FFFu;
    let finish = u32(v.extra.x + 0.5) >> 13u;
    let pixelated = (extra_y >> 23u) & 1u;
    let oblique = select(0u, 1u, v.projection.x == -99.0);
    let tint_on = select(0u, 1u, v.tint.w > 0.5);
    // tint.w = 1 + the SurfaceAppearance look slot.
    let look = select(0u, u32(v.tint.w - 0.5) & 255u, v.tint.w > 0.5);
    let flags = mode | (has_vtint << 4u) | (tint_on << 5u);
    let em = max(v.emissive.xyz, vec3<f32>(0.0));
    let em_max = max(em.x, max(em.y, em.z));
    let em_exp_i = select(-15, clamp(i32(ceil(log2(max(em_max, 1e-10)))), -15, 16), em_max > 0.0);
    let em_exp_u = u32(em_exp_i + 15) & 31u;
    let em_inv_scale = exp2(-f32(em_exp_i));
    var p4_xy = vec2<f32>(vcol_rgb.g, vcol_rgb.b);
    if (oblique != 0u) {
        let n_ob = normalize(v.normal / max(half, vec3<f32>(0.0001)));
        let u_ob = normalize(cross(n_ob, vec3<f32>(0.0, 1.0, 0.0)));
        let v_ob = cross(u_ob, n_ob);
        p4_xy = vec2<f32>(dot(corner, u_ob), dot(corner, v_ob));
    }
    o.p0 = vec4<f32>(rel, uv_out.x);
    // Shading normalizes the interpolated normal. Glass also needs the
    // inverse-transpose scale, so carry it in the existing normal channel.
//#if STANDARD_BINDINGS
    o.p1 = vec4<f32>(select(normalize(n), n, (code & 7u) == 3u), uv_out.y);
//#else
    o.p1 = vec4<f32>(normalize(n), uv_out.y);
//#endif
    o.p2 = vec4<f32>(corner, vcol_a);
    o.p3 = vec4<f32>(v.normal, vcol_rgb.r);
    o.p4 = vec4<f32>(p4_xy, v.uvt.z, v.uvt.w);
    o.p5 = part_color;
    o.f0 = vec4<f32>(
        v.emissive.w,
        flat_word(u32(pack3u8_f(v.tint.rgb)) | ((look & 63u) << 24u)),
        v.extra.z,
        flat_word(code | (decal_clamp << 13u) | (finish << 14u) | (flags << 24u)),
    );
    o.f1 = vec4<f32>(
        flat_word(packed | (em_exp_u << 19u) | ((look >> 6u) << 24u)
            | (water_flags << 26u) | (pixelated << 28u) | (oblique << 29u)),
        v.size.y,
        v.uvt.x,
        pack3u8_f(em * em_inv_scale),
    );
//#if FULL_BINDINGS
    // The tangent turns and stretches with the part like a position does
    // (unit box × size, then the rotation); a texture tiled backwards
    // (negative uv scale) mirrors U or V. Projected meshes take their UVs
    // from the position, not the mesh: none; nor a turned decal, whose U
    // runs another way than the mesh's.
    if (v.tangent.w != 0.0 && !projected_mesh && !turned) {
        let tl = v.tangent.xyz * v.size.xyz;
        let flip = select(1.0, -1.0, v.uvt.x < 0.0);
        let hand = sign(v.tangent.w) * flip * select(1.0, -1.0, v.uvt.y < 0.0);
        o.tan = vec4<f32>((v.r0.xyz * tl.x + v.r1.xyz * tl.y + v.r2.xyz * tl.z) * flip, hand);
    }
//#endif
    return o;
}

@vertex
fn vs_part(v: PartIn) -> PartOut {
    return part_out(v);
}

/// Sun shadow: 1 lit, 0 shadowed. As Studio's part FS
/// (DefaultUnifiedFlatOpaqueFS 8): the cascades' visibility, handed to the voxel sun over
/// SUN_DIST .. SUN_DIST + 1 / HYBRID_LERP_SLOPE studs from the camera.
fn sun_shadow(world: vec3<f32>, n: vec3<f32>) -> f32 {
    return sun_visibility(world, n) * sun_cover();
}

/// Terrain.Clouds' sun cover (clouds.rs; 1 = clear), Studio's SkyAmbient.w:
/// its surface shaders scale direct sunlight by cover and SkyAmbientNoIBL
/// by skylight × (2 − cover). `sun_shadow` carries this first cover factor.
/// The Realistic part and terrain highlights apply two more factors.
fn sun_cover() -> f32 {
    return g.outdoor.w;
}

/// The outdoor ambient's gain under the clouds (2 − cover).
fn sky_gain() -> f32 {
    return 2.0 - g.outdoor.w;
}

fn sun_visibility(world: vec3<f32>, n: vec3<f32>) -> f32 {
    return sun_visibility_at(world, n, world);
}

fn sun_visibility_with_voxel(world: vec3<f32>, receiver: vec3<f32>, voxel: f32) -> f32 {
    if (g.bloom.z < 0.5) { return 1.0; }
    if (g.sun_color.w > 0.5 && g.env_spec.z <= 0.5) { return voxel; }
    let mapped = sun_shadow_map(receiver);
    if (mapped < 0.0) { return voxel; }
    // Captured Soft/ShadowMap grass FS4438 _645..740 uses the same
    // distance hand-off when the map gate is enabled (cb0[53].x > 0).
    return mix(mapped, voxel, clamp((length(world - g.cam_pos.xyz) - SUN_DIST) * HYBRID_LERP_SLOPE, 0.0, 1.0));
}

fn sun_visibility_at(world: vec3<f32>, n: vec3<f32>, receiver: vec3<f32>) -> f32 {
    if (g.bloom.z < 0.5) { return 1.0; }
    let voxel = light_grid_sun(world, n);
    return sun_visibility_with_voxel(world, receiver, voxel);
}

/// The cascades alone (sun_shadow.rs): the first whose sphere holds the
/// point, else the last; its EVSM moments at the point. −1 outside its tile.
fn sun_shadow_map(world: vec3<f32>) -> f32 {
    let d0 = world - g.sun_sphere[0].xyz;
    let d1 = world - g.sun_sphere[1].xyz;
    let d2 = world - g.sun_sphere[2].xyz;
    var i = 3;
    if (dot(d0, d0) < g.sun_sphere[0].w) {
        i = 0;
    } else if (dot(d1, d1) < g.sun_sphere[1].w) {
        i = 1;
    } else if (dot(d2, d2) < g.sun_sphere[2].w) {
        i = 2;
    }
    let p = g.sun_casc[i] * vec4<f32>(world - g.sun_sphere[i].xyz, 1.0);
    if (any(p.xy <= vec2<f32>(0.0)) || any(p.xy >= vec2<f32>(1.0))) {
        return -1.0;
    }
    let r = g.sun_rect[i];
    let half_texel = 0.5 / vec2<f32>(textureDimensions(sun_evsm_tex));
    let uv = clamp(r.xy + p.xy * r.zw, r.xy + half_texel, r.xy + r.zw - half_texel);
    let m = textureSampleLevel(sun_evsm_tex, lshadow_sampler, uv, 0.0);
    return evsm_visibility(m, 2.0 * p.z - 1.0);
}

/// Studio's EVSM test (the sun's cascades and the local lights' cube faces
/// alike): Chebyshev on the positive and the negative warp of depth `z`
/// (−1..1) with the bias as minimum variance, light-bleed cut
/// (p − 0.2) × 1.25, the lesser of the two.
fn evsm_visibility(m: vec4<f32>, z: f32) -> f32 {
    let ep = exp(EVSM_POS_EXP * z);
    let en = -exp(-EVSM_NEG_EXP * z);
    let mv = vec2<f32>(EVSM_POS_EXP, EVSM_NEG_EXP) * EVSM_SHADOW_BIAS * vec2<f32>(ep, en);
    let mv2 = mv * mv;
    let vp = max(m.y - m.x * m.x, mv2.x);
    let dp = ep - m.x;
    let vn = max(m.w - m.z * m.z, mv2.y);
    let dn = en - m.z;
    let pp = select(clamp((vp / (vp + dp * dp) - EVSM_BLEED_CUT) / (1.0 - EVSM_BLEED_CUT), 0.0, 1.0), 1.0, ep <= m.x);
    let pn = select(clamp((vn / (vn + dn * dn) - EVSM_BLEED_CUT) / (1.0 - EVSM_BLEED_CUT), 0.0, 1.0), 1.0, en <= m.z);
    return min(pp, pn);
}

/// Studio's light grid skylight (lightgrid.rs; Studio measurements "Light grid
/// (skylight)"): LightGridSkylight .x, read trilinearly at the point moved
/// LIGHTGRID_NORMAL_OFFSET studs out along `n` (DefaultUnified*VS,
/// SmoothClusterVS: pos + normal × 6). As Studio's FS, open sky (1) beyond
/// LIGHTGRID_BORDER of the grid's size from its centre on any axis (CB0
/// LightConfig2 / 3). Open air inside the grid reads 252 / 255. The texture
/// is (X, Z, Y).
fn light_grid(world: vec3<f32>, n: vec3<f32>) -> f32 {
    if (g.lightgrid.w <= 0.0) {
        return 1.0;
    }
    let p = (world + n * g.lightgrid.w) * 0.25 - g.lightgrid.xyz;
    let t = vec3<f32>(p.x, p.z, p.y) / grid_size();
    if (any(abs(t - vec3<f32>(0.5)) >= vec3<f32>(LIGHTGRID_BORDER))) {
        return 1.0;
    }
    return sky_at(t).r;
}

// Automatic's lower shading tiers read sky ambient and coarse sun
// visibility together from the voxel field.
fn light_grid_channels(world: vec3<f32>, n: vec3<f32>) -> vec2<f32> {
    if (g.lightgrid.w <= 0.0) { return vec2<f32>(1.0); }
    let p = (world + n * g.lightgrid.w) * 0.25 - g.lightgrid.xyz;
    let t = p.xzy / grid_size();
    if (any(abs(t - vec3<f32>(0.5)) >= vec3<f32>(LIGHTGRID_BORDER))) { return vec2<f32>(1.0); }
    return sky_at(t).rg;
}

/// The light grid's sun channel (.y), read as the skylight; 1 outside it.
fn light_grid_sun(world: vec3<f32>, n: vec3<f32>) -> f32 {
    if (g.lightgrid.w <= 0.0) {
        return 1.0;
    }
    let p = (world + n * g.lightgrid.w) * 0.25 - g.lightgrid.xyz;
    let t = vec3<f32>(p.x, p.z, p.y) / grid_size();
    if (any(abs(t - vec3<f32>(0.5)) >= vec3<f32>(LIGHTGRID_BORDER))) {
        return 1.0;
    }
    return sky_at(t).g;
}

/// Environment diffuse light (EnvironmentDiffuseScale): Studio's two ambient
/// cubes, AmbientCube[0..5] (the sky's irradiance x the time-of-day sky
/// level) blended with AmbientCube[6..11] (the indoor environment) by the
/// skylight, each weighted by the normal's positive / negative parts squared
/// (DefaultUnified*FS HQ, Studio measurements "Environment light and AO").
fn env_cube(n: vec3<f32>, sky: f32) -> vec3<f32> {
    let w = n * n;
    let x = select(1, 0, n.x > 0.0);
    let y = select(3, 2, n.y > 0.0);
    let z = select(5, 4, n.z > 0.0);
    let outside = g.env[x].rgb * w.x + g.env[y].rgb * w.y + g.env[z].rgb * w.z;
    let inside = g.env_indoor[x].rgb * w.x + g.env_indoor[y].rgb * w.y + g.env_indoor[z].rgb * w.z;
    return mix(inside, outside, sky);
}

/// Clip w (depth along the view axis) at camera-relative `rel`. Don't use the
/// fragment position's w for this. It is 1/w on Vulkan but w on Direct3D 12,
/// where naga 30 passes SV_Position through.
fn view_depth(rel: vec3<f32>) -> f32 {
    let m = g.view_proj;
    return dot(vec4<f32>(rel, 1.0), vec4<f32>(m[0].w, m[1].w, m[2].w, m[3].w));
}

/// Studio's PrecomputedBRDFTexture (brdfLUT.dds) at (roughness, N·V): the
/// split-sum (A, B).
fn brdf_ab(rough: f32, nv: f32) -> vec2<f32> {
//#if FULL_BINDINGS
    return textureSampleLevel(brdf_lut, sky_sampler, vec2<f32>(rough, max(nv, 1e-4)), 0.0).rg;
//#else
    // Reduced bindings: Karis's analytic fit of the same split-sum table.
    let r = rough * vec4<f32>(-1.0, -0.0275, -0.572, 0.022) + vec4<f32>(1.0, 0.0425, 1.04, -0.04);
    let a004 = min(r.x * r.x, exp2(-9.28 * max(nv, 1e-4))) * r.x + r.y;
    return vec2<f32>(-1.04, 1.04) * a004 + r.zw;
//#endif
}

// Ground radiance and coverage are independent of the sky used by fog,
// clouds and irradiance. Each mip's six faces occupy the first six tiles
// of a four-by-two rectangle, leaving its last quarter for the next mip.
fn ground_texel(face: f32, uv: vec2<f32>, side: f32, base: f32) -> vec4<f32> {
    let grid = vec3<f32>(textureDimensions(localgrid_tex));
    let pages = floor(grid.xy / base);
    let per_layer = pages.x * pages.y;
    let tiles = vec2<f32>(4.0, 2.0);
    let at = tiles * (base - side) + vec2<f32>(face % tiles.x, floor(face / tiles.x)) * side;
    let page = dot(floor(at / base), vec2<f32>(1.0, tiles.x));
    let cell = vec2<f32>(page % pages.x, floor(page / pages.x) % pages.y);
    let origin = cell * base + at % vec2<f32>(base);
    let first = grid.z - ceil(tiles.x * tiles.y / per_layer);
    let layer = first + floor(page / per_layer);
    let pos = clamp(uv * side, vec2<f32>(0.5), vec2<f32>(side - 0.5));
    return textureSampleLevel(localgrid_tex, sky_sampler, vec3<f32>(origin + pos, layer + 0.5) / grid, 0.0);
}

// Bilinear footprints cross a cube edge by at most half a texel. The
// adjacent face has the same tangential coordinate, with its normal axis
// clamped to the edge texel. The fourth tap at a corner is the mean of
// the three incident corners. For overhangs u, v the primary weight is
// (1-u)(1-v) + uv/3, and the other weights follow by symmetry.
fn ground_level(q: vec3<f32>, gap: vec3<f32>, side: f32, base: f32) -> vec4<f32> {
    // The dominant axis has span 1. The others have 2u and 2v.
    let span = max(vec3<f32>(0.0), vec3<f32>(1.0) - side * gap);
    let a = span.yzx;
    let b = span.zxy;
    let weight = span * (vec3<f32>(1.0) - 0.5 * (a + b) + (a * b) / 3.0);
    // Same face order and handedness as render.rs cube_face_st.
    var value = vec4<f32>(0.0);
    if (weight.x != 0.0) {
        let st = vec2<f32>(-sign(q.x) * q.z, -q.y);
        value += weight.x * ground_texel(select(1.0, 0.0, q.x > 0.0), st * 0.5 + vec2<f32>(0.5), side, base);
    }
    if (weight.y != 0.0) {
        let st = vec2<f32>(q.x, sign(q.y) * q.z);
        value += weight.y * ground_texel(select(3.0, 2.0, q.y > 0.0), st * 0.5 + vec2<f32>(0.5), side, base);
    }
    if (weight.z != 0.0) {
        let st = vec2<f32>(sign(q.z) * q.x, -q.y);
        value += weight.z * ground_texel(select(5.0, 4.0, q.z > 0.0), st * 0.5 + vec2<f32>(0.5), side, base);
    }
    return value;
}

// Premultiplied radiance and coverage. A fully covered footprint needs
// no lookup of the live sky behind it.
fn ground_reflection(dir: vec3<f32>, mip: f32) -> vec4<f32> {
    if (g.sky_tint.w == 0.0) { return vec4<f32>(0.0); }
    let a = abs(dir);
    let major = max(max(a.x, a.y), a.z);
    let q = dir / major;
    let gap = (vec3<f32>(major) - a) / major;
    let base = abs(g.sky_tint.w);
    let lod = clamp(mip, 0.0, ATMOS_ENV_CUBE_LEVELS - 1.0);
    let side = f32(u32(base) >> u32(floor(lod)));
    var p = ground_level(q, gap, side, base);
    if (fract(lod) != 0.0) {
        p = mix(p, ground_level(q, gap, side * 0.5, base), fract(lod));
    }
    if (p.a == 0.0) { return vec4<f32>(0.0); }
    // p.rgb = sqrt(radiance) * coverage. Only legacy captures normalized
    // the lower hemisphere by the displayed sky's time-of-day level.
    let gain = select(vec3<f32>(1.0), g.sky_grad[1].rgb, g.sky_tint.w < 0.0);
    return vec4<f32>(gain * (sq(p.rgb) / p.a), p.a);
}

fn water_environment(ray: vec3<f32>, tint: vec3<f32>) -> vec3<f32> {
    let ground = ground_reflection(ray, 0.0);
    if (ground.a == 1.0) { return ground.rgb; }
    return sky_color(ray) * tint * (1.0 - ground.a) + ground.rgb;
}

fn outdoor_reflection(r: vec3<f32>, m: f32) -> vec3<f32> {
    let ground = ground_reflection(r, m);
    if (ground.a == 1.0) { return ground.rgb; }
    // When Atmosphere is active (`atmos_glare.w > 0.5`), `render.rs` already
    // bakes `sky_grad` (`c0`/`c1`) into the prefiltered Atmosphere cubemap
    // mips, so don't multiply by `tint` a second time.
    let tint = select(
        mix(g.sky_grad[1].rgb, g.sky_grad[0].rgb, clamp(r.y * ENV_REFLECT_UP_GAIN, 0.0, 1.0)),
        vec3<f32>(1.0),
        g.atmos_glare.w > 0.5,
    );
    return env_sky_lod(r, m) * tint * (1.0 - ground.a) + ground.rgb;
}

/// The room around the camera (env_probe.rs) along `r`, at mip `m` of Studio's cube.
//#if STANDARD_BINDINGS
fn indoor_reflection(r: vec3<f32>, m: f32) -> vec3<f32> {
    let top_i = f32(textureNumLevels(indoor_tex)) - 1.0;
    let lod_i = min(max(top_i - (ATMOS_ENV_CUBE_LEVELS - 1.0), 0.0) + m, top_i);
    // Captured Future FS (Laser Tag door view, event 562): t14 at the
    // reflection's lod, mixed toward t2 by CB0[32].w when that's non-zero.
    let inside = textureSampleLevel(indoor_tex, sky_sampler, r, lod_i).rgb;
    return next_reflection(inside, r, lod_i);
}
//#endif

/// `inside`, on its way to the room captured next.
fn next_reflection(inside: vec3<f32>, r: vec3<f32>, lod: f32) -> vec3<f32> {
//#if FULL_BINDINGS
    if (g.env_spec.w != 0.0) {
        return mix(inside, textureSampleLevel(indoor_next, sky_sampler, r, lod).rgb, g.env_spec.w);
    }
//#endif
    return inside;
}

// Glass and reflective plastic use the same outdoor sample for a
// separate material term and the room/sky specular blend.
struct EnvironmentPair {
    outside: vec3<f32>,
    combined: vec3<f32>,
};

fn environment_pair(r: vec3<f32>, rough: f32, sky: f32, sharp: bool, need_outside: bool) -> EnvironmentPair {
    let m = select(rough * ENV_SPEC_MIP_PER_ROUGHNESS, 0.0, sharp);
//#if STANDARD_BINDINGS
    var outside = vec3<f32>(0.0);
    if (sky != 0.0 || need_outside) { outside = outdoor_reflection(r, m); }
    if (sky != 1.0) {
        return EnvironmentPair(outside, mix(indoor_reflection(r, m), outside, sky));
    }
//#else
    let outside = outdoor_reflection(r, m);
//#endif
    return EnvironmentPair(outside, outside);
}

/// The prefiltered environment a part reflects along `r` at roughness
/// `rough` (mip roughness x 5 of Studio's cube; Roblox editor's cubes have more
/// mips, so their top levels are skipped): indoors the indoor cube, outdoors
/// the sky tinted by SkyGradientBottom..Top by the ray's height, blended by
/// the skylight (HQ part FS).
fn env_reflect(r: vec3<f32>, rough: f32, sky: f32, sharp: bool) -> vec3<f32> {
    return environment_pair(r, rough, sky, sharp, false).combined;
}

// Studio's clustered light record (Laser Tag RenderDoc capture, door view,
// Future FS event 562 cb6): position m[0], face axes with half extents
// m[3] / m[4] (zero for point and spot lights). Surfaces are lit from the
// closest point of a SurfaceLight's rectangle, not its centre.
fn light_point(l: Light, world: vec3<f32>) -> vec3<f32> {
    var source = l.pos_range.xyz;
    if (l.color.w > 1.5) {
        let rel = world - source;
        source += l.surface_u.xyz * clamp(dot(rel, l.surface_u.xyz), -l.surface_u.w, l.surface_u.w)
            + l.surface_v.xyz * clamp(dot(rel, l.surface_v.xyz), -l.surface_v.w, l.surface_v.w);
    }
    return source;
}

// Share the cone, reach and shape. The film and substrate can face different directions.
fn lamp_attenuation(l: Light, dir: vec3<f32>, d: f32, n: vec3<f32>, sn: vec3<f32>, panels: bool) -> vec2<f32> {
    var k = light_falloff(d, l.pos_range.w);
    let kind = l.color.w;
    let incidence = vec2<f32>(dot(n, dir), dot(sn, dir));
    var ndl = max(incidence, vec2<f32>(0.0));
    if (kind > 0.5) {
        // Spot / surface: inside the cone (Angle is the full cone), fading
        // as the square of the way from its edge to its axis.
        // A SurfaceLight with Angle == 0 (cos_cut == 1) emits a collimated
        // rectangular beam straight out of its emitting face: points inside
        // the rectangle's forward projection have c == 1 and get full light.
        let c = dot(-dir, l.dir.xyz);
        var cone: f32;
        if (panels && kind > 1.5 && l.dir.w >= 0.9999) {
            cone = smoothstep(0.998, 0.9999, c);
        } else {
            cone = clamp((c - l.dir.w) / max(1.0 - l.dir.w, 1e-3), 0.0, 1.0);
        }
        k *= cone * cone;
        if (panels && kind > 1.5) {
            // Surface lights shine from the whole face: wrapped by its size.
            k *= step(0.0, c);
            let wrap = sqrt(l.extra.x * l.extra.y) / max(d, 1e-3);
            ndl = clamp(incidence + vec2<f32>(wrap), vec2<f32>(0.0), vec2<f32>(1.0));
        }
    }
    return k * ndl;
}

/// The share of light let through on the way from a to b: one sample per
/// voxel (at most LIGHTOCC_MAX_STEPS), exp(-density × studs of solid).
/// Nearest, not trilinear: a blurred wall would also block the way along it.
fn occ_transmit(a: vec3<f32>, b: vec3<f32>) -> f32 {
//#if STANDARD_BINDINGS
    let d = b - a;
    let len = length(d);
    if (len < 1e-3) {
        return 1.0;
    }
    let inv_v = 1.0 / g.lightocc.w;
    let steps = clamp(ceil(len * inv_v), 1.0, LIGHTOCC_MAX_STEPS);
    let step_scale = (len / steps) * LIGHTOCC_DENSITY;
    let max_tau = 6.9 / step_scale;
    let dims = vec3<i32>(textureDimensions(lightocc_tex));
    let step_v = (d * inv_v) / steps;
    var vp = a * inv_v - g.lightocc.xyz + step_v * 0.5;
    var tau = 0.0;
    for (var i = 0.0; i < steps; i += 1.0) {
        let v = vec3<i32>(floor(vp));
        if (all(v >= vec3<i32>(0)) && all(v < dims)) {
            tau += textureLoad(lightocc_tex, v, 0).r;
            if (tau > max_tau) {
                return 0.0;
            }
        }
        vp += step_v;
    }
    return exp(-tau * step_scale);
//#else
    return 1.0;
//#endif
}

/// A shadowed local light (Shadows on) blocked by the parts between it and
/// a surface (round 26, docs/MECHANICS.md): marched from a voxel out along the
/// normal (past the surface's own part) to half a voxel short of the light.
fn light_occlusion(world: vec3<f32>, n: vec3<f32>, lpos: vec3<f32>) -> f32 {
    let v = g.lightocc.w;
    if (v <= 0.0) {
        return 1.0;
    }
    let start = world + n * (v * LIGHTOCC_START_VOXELS);
    let to = lpos - start;
    let d = length(to);
    let skip = v * LIGHTOCC_LIGHT_SKIP_VOXELS;
    if (d <= skip) {
        return 1.0;
    }
    return occ_transmit(start, lpos - to / d * skip);
}

// Baked local lights reduce both light and shadow evaluation to one grid
// lookup, as in the Studio shader pack's non-HQ variants.
fn local_grid_light(world: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    if (g.lightgrid.w <= 0.0) { return vec3<f32>(0.0); }
    let p = (world + n * 6.0) * 0.25 - g.lightgrid.xyz;
    let bounds = grid_size();
    if (any(abs(p.xzy / bounds - vec3<f32>(0.5)) >= vec3<f32>(LIGHTGRID_BORDER))) { return vec3<f32>(0.0); }
    // The last radiance layer borders the additional direction field.
    let at = min(p.xzy, bounds - vec3<f32>(0.5));
    let v = textureSampleLevel(localgrid_tex, sky_sampler, at / vec3<f32>(textureDimensions(localgrid_tex)), 0.0);
    return v.rgb * (v.a * 120.0);
}

// The mean direction toward the local lights, weighted by their visible
// energy. Its length encodes how closely the directions agree. The layout
// matches LocalLights::directions, including the shared border at each seam.
fn grid_direction(world: vec3<f32>) -> vec3<f32> {
    let size = grid_size();
    let p = (world * 0.25 - g.lightgrid.xyz) * 0.5;
    let high = size.z * 0.125;
    let tile = clamp(floor(p.y / high), 0.0, 3.0);
    let half_size = size.xy * 0.5;
    let corner = vec2<f32>(tile % 2.0, floor(tile * 0.5)) * half_size;
    let at = vec3<f32>(corner + clamp(p.xz, vec2<f32>(0.5), half_size - vec2<f32>(0.5)),
        size.z + 1.0 + clamp(p.y - tile * high, 0.0, high));
    let v = textureSampleLevel(localgrid_tex, sky_sampler, at / vec3<f32>(textureDimensions(localgrid_tex)), 0.0);
    return (v.rgb * 255.0 - vec3<f32>(128.0 * v.a)) / 127.0;
}

// Uniformly distributed light contributes the mean of max(N·L, 0) over
// the sphere (1/4). Its directional component uses the surface normal.
fn grid_diffuse(direction: vec3<f32>, n: vec3<f32>) -> f32 {
    return (1.0 - min(length(direction), 1.0)) * 0.25 + max(dot(n, direction), 0.0);
}

fn grid_lamps(world: vec3<f32>, geo_n: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let light = local_grid_light(world, geo_n);
    if ((!BLEND_GRID_SKY && g.sun_color.w > 0.5) || !any(light > vec3<f32>(0.0))) { return light; }
    return light * grid_diffuse(grid_direction(world), n);
}

// DefaultUnifiedTiledFS.8 clustered local-light BRDF: each light has the
// same GGX and Schlick terms as Lamp0, and removes reflected diffuse energy.
struct LocalPbr { diffuse: vec3<f32>, specular: vec3<f32> };
// The low opaque pipeline can resolve both choices per frame. The
// grid must be ready without a spatial lamp list, and the dry variant
// requires the same missing focal length that disables surface_lobes.
override OPAQUE_GRID_DIRECTION: bool = false;
override OPAQUE_DRY_SURFACE: bool = false;

// Only the smooth blend pipeline enables this override, after checking
// the current frame's grid lighting, shadow source and baked sky.
override BLEND_GRID_SKY: bool = false;

// SPEC_GLOBALS: the frame-wide conditions part_shade branches on, fixed
// per pipeline (render.rs spec_mask): bit 1 perf.x < 0.5 (low tier), 2
// perf.x < 1.5, 4 perf.w > 0.5 (Automatic), 8 lamp1.w > 1.5 (flat), 16
// sun_color.w > 0.5 (Soft), 32 env_spec.z > 0.5 (sun shadow maps).
// Browser blends can also resolve bit 64 from the actual first lamp page.
// Every use rechecks the frame mask before selecting its pipeline.
const SPEC_GLOBALS: bool = false;
const SPEC_MASK: u32 = 0u;
fn spec_pred(bit: u32, dynamic: bool) -> bool {
    return select(dynamic, (SPEC_MASK & bit) != 0u, SPEC_GLOBALS);
}

// xyz is the scaled tangent for the GGX denominator, w the inverse
// stretch for its numerator. Dry surfaces and the sun stay isotropic.
const ROUND_LAMP: vec4<f32> = vec4<f32>(0.0, 0.0, 0.0, 1.0);

// RGB: Schlick Fresnel. W: GGX distribution.
fn lamp_lobe(n: vec3<f32>, v: vec3<f32>, direction: vec3<f32>, f0: vec3<f32>,
             a: f32, a_num: f32, shape: vec4<f32>) -> vec4<f32> {
    let vh = v + direction;
    let h = vh * inverseSqrt(max(dot(vh, vh), 0.0001));
    let nh = max(dot(n, h), 0.001);
    let lh = dot(direction, h);
    let e = 1.0 - lh;
    let e2 = e * e;
    let edge = e2 * e2 * e;
    let fresnel = vec3<f32>(edge) + f0 * (1.0 - edge);
    var denominator = (nh * a - nh) * nh + 1.0;
    if (shape.w < 1.0) {
        let along = dot(h, shape.xyz);
        denominator -= along * along;
    }
    let distribution = a_num / (denominator * denominator * (lh * 3.0 + 0.5) * (nh * 0.75 + 0.25));
    return vec4<f32>(fresnel, distribution);
}

// A water film levels the specular surface. Diffuse lighting and shadow
// tests still see the original material normal. Both light paths evaluate
// just one GGX distribution per lamp.
struct LampSurface {
    normal: vec3<f32>,
    rough: f32,
    wet: f32,
    shape: vec4<f32>,
};

fn film_lamp(n: vec3<f32>, v: vec3<f32>, rough: f32, wet: f32, shore: f32) -> LampSurface {
    let amount = (REFLECTION_WET_STRETCH - 1.0) * wet * (1.0 - shore);
    var shape = ROUND_LAMP;
    if (amount > 0.0) {
        // Compute once per fragment. For s = 1 + amount * |t|² the
        // squared axis length is 1 - 1/s². This widens only the tangent
        // term of GGX without normalizing a vanishing head-on tangent.
        let t = v - n * dot(n, v);
        let s = 1.0 + amount * dot(t, t);
        let inv = 1.0 / s;
        shape = vec4<f32>(t * (sqrt(amount * (s + 1.0)) * inv), inv);
    }
    return LampSurface(n, rough, wet, shape);
}

// The grid estimates visibility. Where the actual lamp list is available,
// use its incident directions for diffuse and specular on the same surface.
fn grid_pbr(world: vec3<f32>, geo_n: vec3<f32>, n: vec3<f32>, v: vec3<f32>,
            surface: LampSurface, f0: vec3<f32>, kd: f32) -> LocalPbr {
    var result: LocalPbr;
    if (g.params.x == 0.0) { return result; }
    let soft = !OPAQUE_GRID_DIRECTION && spec_pred(16u, g.sun_color.w > 0.5);
    if (!OPAQUE_GRID_DIRECTION && (g.lightgrid.w <= 0.0 || (!soft && !spec_pred(4u, g.perf.w > 0.5)))) {
        // On the first frame the grid can be unavailable. Preserve soft
        // diffuse shading and resolve the wet highlight from the actual lamps.
        if (soft && surface.wet <= 0.0) { return result; }
        let direct = direct_pbr(world, n, v, surface, f0, kd, 1.0);
        if (soft) { return LocalPbr(vec3<f32>(0.0), direct.specular * surface.wet); }
        return direct;
    }
    let around = local_grid_light(world, geo_n);
    if (!any(around > vec3<f32>(0.0))) { return result; }
    if (soft && surface.wet <= 0.0) { return LocalPbr(around, vec3<f32>(0.0)); }
    let r2 = surface.rough * surface.rough;
    let a = r2 * r2;
    let a_num = (a + a * a) * surface.shape.w;
    let span = light_span(world);
    let sn = select(n, surface.normal, surface.wet > 0.0);
    if (!OPAQUE_GRID_DIRECTION && (span.listed || soft)) {
        var reflected = vec3<f32>(0.0);
        var incoming = vec3<f32>(0.0);
        var incident_spec = vec3<f32>(0.0);
//#if STORAGE_LIGHTS
        for (var j = span.start; j < span.end; j++) {
            if (light_culled(span, j, world, n, sn)) { continue; }
            let lamp = lights[light_index(span, j)];
//#else
        var cursor = lamp_cursor(world, span.end);
        for (var j = take_lamp(&cursor, world); j < span.end; j = take_lamp(&cursor, world)) {
            let lamp = lamp_at(j);
//#endif
            let to = light_point(lamp, world) - world;
            let d = length(to);
            if (d >= lamp.pos_range.w) { continue; }
            let dir = to / max(d, 1e-4);
            let atten = lamp_attenuation(lamp, dir, d, n, sn, true);
            let radiance = lamp.color.rgb * atten.x;
            let glint = lamp.color.rgb * atten.y;
            if (!any(max(radiance, glint) > vec3<f32>(0.0))) { continue; }
            let lobe = lamp_lobe(surface.normal, v, dir, f0, a, a_num, surface.shape);
            incoming += radiance;
            incident_spec += glint;
            reflected += lobe.rgb * radiance;
            result.specular += lobe.rgb * glint * lobe.w;
        }
        let visibility = min(vec3<f32>(1.0), around / max(incoming, vec3<f32>(1e-4)));
        result.specular *= min(vec3<f32>(1.0), around / max(incident_spec, vec3<f32>(1e-4)));
        // The offset voxel can see lamps behind this face or outside their
        // cone at the fragment. Only the incident energy can reach it.
        result.diffuse = max(incoming - reflected, vec3<f32>(0.0)) * (kd * visibility);
    } else {
        // Reduced bindings have no spatial light lists. The voxel's first
        // moment represents every lamp, including those outside the view.
        let way = grid_direction(world);
        result.diffuse = around * (kd * grid_diffuse(way, n));
        let agree = length(way);
        if (agree > 0.0) {
            let lobe = lamp_lobe(surface.normal, v, way / agree, f0, a, a_num, surface.shape);
            let energy = around * (lobe.rgb * max(dot(n, way), 0.0));
            result.specular = around * (lobe.rgb * max(dot(sn, way), 0.0)) * lobe.w;
            result.diffuse = max(result.diffuse - kd * energy, vec3<f32>(0.0));
        }
    }
    if (soft) {
        result.diffuse = around;
        result.specular *= surface.wet;
    }
    return result;
}

fn local_pbr(world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, surface: LampSurface,
             f0: vec3<f32>, kd: f32, ss: f32) -> LocalPbr {
    if (spec_pred(16u, g.sun_color.w > 0.5)) {
        return grid_pbr(world, n, n, v, surface, f0, kd);
    }
    return direct_pbr(world, n, v, surface, f0, kd, ss);
}

struct PbrReceiver {
    world: vec3<f32>,
    n: vec3<f32>,
    sn: vec3<f32>,
    v: vec3<f32>,
    surface: LampSurface,
    f0: vec3<f32>,
    kd: f32,
    ss_kd: f32,
    a: f32,
    a_num: f32,
};

fn accumulate_lamp(light: Light, p: PbrReceiver, shadows: bool, result: ptr<function, LocalPbr>) {
    let range = light.pos_range.w;
    if (range <= 0.0) { return; }
//#if STORAGE_LIGHTS
    // Only the unshadowed prefix in direct_pbr passes false. It stops
    // before every panel, so those lights always shine from their centre.
    let panels = shadows;
//#else
    // The uniform page can include unshadowed panels.
    let panels = shadows || !spec_pred(64u, false);
//#endif
    let lp = select(light.pos_range.xyz, light_point(light, p.world), panels);
    let to = lp - p.world;
    let d2 = dot(to, to);
    if (d2 >= range * range) { return; }
    let d = sqrt(d2);
    let direction = to / max(d, 1e-4);
    var atten = lamp_attenuation(light, direction, d, p.n, p.sn, panels);
    if (max(atten.x, atten.y) <= 0.0) { return; }
    if (shadows && light.extra.w >= 0.0) { atten *= light_shadow(i32(light.extra.w), p.world); }
    else if (shadows && light.extra.z > 0.5) { atten *= light_occlusion(p.world, p.n, lp); }
    if (max(atten.x, atten.y) <= 0.0) { return; }
    let radiance = light.color.rgb * atten.x;
    let lobe = lamp_lobe(p.surface.normal, p.v, direction, p.f0, p.a, p.a_num, p.surface.shape);
    (*result).diffuse += (vec3<f32>(p.kd) - lobe.rgb * p.ss_kd) * radiance;
    (*result).specular += lobe.rgb * lobe.w * (light.color.rgb * atten.y);
}

// A zero-weight slot and a missing occupancy grid both pass full
// light. An assigned slot never falls through to the occupancy path.
fn active_lamp_shadow(extra: vec4<f32>) -> bool {
    if (extra.w >= 0.0) { return !(lshadow_slots[i32(extra.w)].tile.x <= 0.0); }
    return extra.z > 0.5 && !(g.lightocc.w <= 0.0);
}

//#if STORAGE_LIGHTS
//#else
// Only surface lights consult the panel axes. Keep the complete lamp
// record on a mixed page. All overflow pages still go through lamp_at.
fn page_light(j: u32) -> Light {
    if (spec_pred(64u, false)) {
        return Light(uniform_lamps.lights[j].pos_range, uniform_lamps.lights[j].color,
            uniform_lamps.lights[j].dir, uniform_lamps.lights[j].extra,
            vec4<f32>(0.0), vec4<f32>(0.0));
    }
    return uniform_lamps.lights[j];
}

fn accumulate_page(cursor: ptr<function, LampCursor>, point: PbrReceiver, shadows: bool,
                   result: ptr<function, LocalPbr>) {
    while (any((*cursor).mask != vec2<u32>(0u))) {
        let before = (*cursor).mask;
        let j = pop_lamp(cursor);
        if (j >= (*cursor).total) { break; }
        let light = page_light(j);
        if (!shadows && active_lamp_shadow(light.extra)) {
            // Replay this lamp and the untouched tail through the full
            // loop. The two calls retain the original accumulation order.
            (*cursor).mask = before;
            return;
        }
        accumulate_lamp(light, point, shadows, result);
    }
}
//#endif

fn direct_pbr(world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, surface: LampSurface,
              f0: vec3<f32>, kd: f32, ss: f32) -> LocalPbr {
    var result: LocalPbr;
    let r2 = surface.rough * surface.rough;
    let a = r2 * r2;
    let a_num = (a + a * a) * surface.shape.w;
    let ss_kd = ss * kd;
    let sn = select(n, surface.normal, surface.wet > 0.0);
    let point = PbrReceiver(world, n, sn, v, surface, f0, kd, ss_kd, a, a_num);
    let span = light_span(world);
//#if STORAGE_LIGHTS
    // Coverage maps can overlap many times at one pixel. Use the cell's
    // indices directly. Reading a second record for a conservative test
    // repeats the exact range, facing and cone checks in accumulate_lamp.
    // Stop at the first panel or active shadow and keep the original order.
    var cut = span.start;
    if (SPEC_STANDARD_BLEND && SPEC_COVERAGE_MAP) {
        while (cut < span.end) {
            let j = cut;
            cut += 1u;
            let li = light_index(span, j);
            if (lights[li].color.w > 1.5 || active_lamp_shadow(lights[li].extra)) {
                cut = j;
                break;
            }
            let lamp = Light(lights[li].pos_range, lights[li].color, lights[li].dir,
                vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
            accumulate_lamp(lamp, point, false, &result);
        }
    }
    for (var j = cut; j < span.end; j++) {
        if (!(SPEC_STANDARD_BLEND && SPEC_COVERAGE_MAP) && light_culled(span, j, world, n, sn)) { continue; }
        let li = light_index(span, j);
        let light = lights[li];
        accumulate_lamp(light, point, true, &result);
    }
//#else
    // Page zero lives in the uniform block. Keep overflow fetches and
    // rollover out of this loop while preserving upload order.
    var cursor = lamp_cursor(world, span.end);
    // Separate call sites keep atlas and voxel sampling out of the
    // loop over lamps that are known to transmit the full light.
    accumulate_page(&cursor, point, false, &result);
    if (any(cursor.mask != vec2<u32>(0u))) {
        accumulate_page(&cursor, point, true, &result);
    }
    // The final page can be partial. Its mask is conservative, so
    // always check the actual count before fetching a lamp.
    if (span.end <= UNIFORM_MAX_LIGHTS) { return result; }
    for (var page = 1u; page <= (span.end - 1u) / UNIFORM_MAX_LIGHTS; page++) {
        var batch = LampCursor(light_mask(world, page), page * UNIFORM_MAX_LIGHTS, span.end);
        while (any(batch.mask != vec2<u32>(0u))) {
            let j = pop_lamp(&batch);
            if (j >= span.end) { break; }
            let light = lamp_at(j);
            accumulate_lamp(light, point, true, &result);
        }
    }
//#endif
    return result;
}

/// The atlas holding the light faces.
fn lshadow_size() -> vec2<f32> {
//#if FULL_BINDINGS
    return vec2<f32>(textureDimensions(lshadow_tex));
//#else
    return vec2<f32>(textureDimensions(sun_evsm_tex));
//#endif
}
fn lshadow_moments(uv: vec2<f32>) -> vec4<f32> {
//#if FULL_BINDINGS
    return textureSampleLevel(lshadow_tex, lshadow_sampler, uv, 0.0);
//#else
    return textureSampleLevel(sun_evsm_tex, lshadow_sampler, uv, 0.0);
//#endif
}

/// Studio samples EVSM moments from the projected SurfaceLight shadow or
/// the cube face along the light-to-point direction's largest axis.
fn light_shadow(slot: i32, world: vec3<f32>) -> f32 {
    let pos = lshadow_slots[slot].pos;
    // (tile: x the shadow's fade-in, 0 while nothing of this light is drawn;
    // yz its block of 3 × 2 faces in the atlas, w a face's side: lshadow.rs)
    let t = lshadow_slots[slot].tile;
    if (t.x <= 0.0) {
        return 1.0;
    }
    // The face's clip x, y and w (render.rs LightShadows::faces).
    var clip: vec3<f32>;
    var cell = vec2<f32>(0.0);
    if (pos.w > 0.0) {
        let v = world - pos.xyz;
        let a = abs(v);
        if (a.x >= a.y && a.x >= a.z) {
            let back = v.x <= 0.0;
            clip = vec3<f32>(select(v.z, -v.z, back), v.y, a.x);
            cell = vec2<f32>(select(0.0, 1.0, back), 0.0);
        } else if (a.y >= a.z) {
            let back = v.y <= 0.0;
            clip = vec3<f32>(select(v.x, -v.x, back), v.z, a.y);
            cell = select(vec2<f32>(2.0, 0.0), vec2<f32>(0.0, 1.0), back);
        } else {
            let back = v.z <= 0.0;
            clip = vec3<f32>(select(-v.x, v.x, back), v.y, a.z);
            cell = vec2<f32>(select(1.0, 2.0, back), 1.0);
        }
        clip = vec3<f32>(clip.xy / LSHADOW_TAN_HALF_FOV, clip.z);
    } else {
        let p = vec4<f32>(world, 1.0);
        clip = vec3<f32>(dot(lshadow_slots[slot].x, p), dot(lshadow_slots[slot].y, p), dot(lshadow_slots[slot].w, p));
    }
    let w = max(clip.z, 1e-4);
    let ndc = clamp(clip.xy / w, vec2<f32>(-1.0), vec2<f32>(1.0));
    let face_min = t.yz + cell * t.w;
    let texel = clamp(face_min + (ndc * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5)) * t.w, face_min + vec2<f32>(0.5), face_min + vec2<f32>(t.w - 0.5));
    let m = lshadow_moments(texel / lshadow_size());
    return mix(1.0, evsm_visibility(m, 2.0 * (w * abs(pos.w)) - 1.0), t.x);
}

// The light shadow pass: one cube face at a time (render.rs), writing EVSM
// moments of the depth along the face axis ÷ Range, warped to [−1, 1].
struct LFace {
    vp: mat4x4<f32>,
    pos: vec4<f32>,  // light position, w 1 / Range
    axis: vec4<f32>, // the face's direction
};
@group(1) @binding(0) var<uniform> lface: LFace;
struct LShadowOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) lin: f32,
};

@group(2) @binding(0) var shadow_tex: texture_2d<f32>;
@group(2) @binding(1) var shadow_tex_sampler: sampler;

struct LShadowCutoutOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) lin: f32,
    @location(1) uv: vec2<f32>,
    @location(2) alpha: f32,
    @location(3) @interpolate(flat) pixelated: f32,
};

@vertex
fn vs_light_shadow(v: PartIn) -> LShadowOut {
    var o: LShadowOut;
    let world = part_world(v);
    o.clip = lface.vp * vec4<f32>(world, 1.0);
    o.lin = dot(part_rel(v, lface.pos.xyz), lface.axis.xyz) * lface.pos.w;
    if (((u32(round(v.extra.y)) >> 19u) & 1u) == 1u) {
        o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    return o;
}

@vertex
fn vs_light_shadow_cutout(v: PartIn) -> LShadowCutoutOut {
    var o: LShadowCutoutOut;
    let world = part_world(v);
    o.clip = lface.vp * vec4<f32>(world, 1.0);
    o.lin = dot(part_rel(v, lface.pos.xyz), lface.axis.xyz) * lface.pos.w;
    o.uv = v.uv * v.uvt.xy + select(v.uvt.zw, vec2<f32>(0.0), v.uvt.w < 0.0);
    o.alpha = select(1.0, -v.vcol.a - 1.0, v.vcol.a < -0.5);
    let extra_y = u32(round(v.extra.y));
    o.pixelated = f32((extra_y >> 23u) & 1u);
    if (((extra_y >> 19u) & 1u) == 1u) {
        o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    return o;
}

@fragment
fn fs_light_shadow(i: LShadowOut) -> @location(0) f32 {
    return clamp(i.lin, 0.0, 1.0);
}

@fragment
fn fs_light_shadow_cutout(i: LShadowCutoutOut) -> @location(0) f32 {
    let udx = dpdx(i.uv);
    let udy = dpdy(i.uv);
    let suv = select(i.uv, pixelated_uv(i.uv, udx, udy, textureDimensions(shadow_tex)), i.pixelated > 0.5);
    if (textureSampleGrad(shadow_tex, shadow_tex_sampler, suv, udx, udy).a * i.alpha < 0.5) {
        discard;
    }
    return clamp(i.lin, 0.0, 1.0);
}

struct SurfaceSample {
    albedo: vec3<f32>,
    legacy_albedo: vec3<f32>,
    normal_xy: vec2<f32>,
    gx: vec2<f32>,
    gy: vec2<f32>,
    has_surface: bool,
};

/// Legacy surfaces (Studs, Weld / Glue, Inlet, Universal) from the packed
/// surface atlas (four 512 px bands in a 128 px wide atlas, 2 × 8 studs each):
/// R = subtle plastic diffuse AO, G/B = bevel normal xy, A = legacy baked
/// diffuse for low-detail paths without normal mapping. Neutral grey 0.5 leaves
/// colour and normal unchanged. `packed`: 3 bits per face, Enum.NormalId order.
fn surface_sample(packed: u32, objn: vec3<f32>, c: vec3<f32>, ddx: vec3<f32>, ddy: vec3<f32>) -> SurfaceSample {
    let a = abs(objn);
    var face = 0u;
    var uv = vec2<f32>(0.0);
    var gx = vec2<f32>(0.0);
    var gy = vec2<f32>(0.0);
    if (a.x >= a.y && a.x >= a.z) {
        face = select(3u, 0u, objn.x > 0.0);
        uv = c.zy;
        gx = ddx.zy;
        gy = ddy.zy;
    } else if (a.y >= a.z) {
        face = select(4u, 1u, objn.y > 0.0);
        uv = c.xz;
        gx = ddx.xz;
        gy = ddy.xz;
    } else {
        face = select(5u, 2u, objn.z > 0.0);
        uv = c.xy;
        gx = ddx.xy;
        gy = ddy.xy;
    }
    let band = (packed >> (3u * face)) & 7u;
    if (band == 0u) {
        return SurfaceSample(
            vec3<f32>(1.0),
            vec3<f32>(1.0),
            vec2<f32>(0.0),
            vec2<f32>(0.0),
            vec2<f32>(0.0),
            false,
        );
    }
    // Continuous coordinates for the gradients, the band picked by fract.
    let k = vec2<f32>(0.5, 1.0 / 32.0);
    let at = vec2<f32>(uv.x * 0.5, (f32(band - 1u) + fract(uv.y / 8.0)) * 0.25);
    let t = textureSampleGrad(studs_tex, studs_sampler, at, gx * k, gy * k);
    let nxy = t.gb * 2.0 - vec2<f32>(1.0);
    return SurfaceSample(sq(vec3<f32>(t.r * 2.0)), sq(vec3<f32>(t.a * 2.0)), nxy, gx, gy, true);
}

/// A box face's material coordinate in studs from the face's corner
/// (Studio's TEXCOORD0 × 8; v runs down the side faces so maps stand
/// upright), the same faces as `surface_sample`.
fn face_studs(objn: vec3<f32>, c: vec3<f32>, size_y: f32, oblique: u32, oblique_uv: vec2<f32>) -> vec2<f32> {
    // Oblique primitive faces carry their pre-projected stud coordinates in oblique_uv.
    if (oblique != 0u) {
        return oblique_uv;
    }
    let a = abs(objn);
    if (a.x >= a.y && a.x >= a.z) {
        return vec2<f32>(c.z, size_y - c.y);
    } else if (a.y >= a.z) {
        return c.xz;
    }
    return vec2<f32>(c.x, size_y - c.y);
}

struct DepthOut {
    @builtin(position) @invariant clip: vec4<f32>,
}

/// mech::SCENE_PREPASS_DEPTH_SCALE.
const PREPASS_DEPTH_SCALE: f32 = 0.9990234375;

// The opaque depth prepass (render.rs): part_out's position, a constant share
// farther than the surface.
@vertex
fn vs_depth_prepass(v: PartIn) -> DepthOut {
    var o: DepthOut;
    o.clip = g.view_proj * vec4<f32>(part_rel(v, g.cam_pos.xyz), 1.0);
    o.clip.z = o.clip.z * (1.0 + v.size.w) * PREPASS_DEPTH_SCALE;
    return o;
}

// Depth only, no colour written.
@fragment
fn fs_depth_prepass() -> @location(0) vec4<f32> {
    return vec4<f32>(0.0);
}

// A part's image (mesh texture, ColorMap, clothing, Decal or Texture) at `uv`.
// An untiled Decal (`clamped`) holds the image's edge past 0..1 (Studio).
// Along an axis that is past it, the edge is read without that axis's gradient
// and half a texel in at the mip used: `tex_sampler` repeats, and would filter
// in the opposite edge.
fn part_texel(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, clamped: bool) -> vec4<f32> {
    let dims = vec2<f32>(textureDimensions(tex));
    let past = select(vec2<bool>(false), abs(uv - vec2<f32>(0.5)) > vec2<f32>(0.5), clamped);
    let gx = select(dx, vec2<f32>(0.0), past);
    let gy = select(dy, vec2<f32>(0.0), past);
    let mip_px = exp2(ceil(log2(max(max(length(gx * dims), length(gy * dims)), 1.0))));
    let edge = min(select(vec2<f32>(0.5), vec2<f32>(0.5 * mip_px), past) / dims, vec2<f32>(0.5));
    return textureSampleGrad(tex, tex_sampler, select(uv, clamp(uv, edge, vec2<f32>(1.0) - edge), clamped), gx, gy);
}

// Scene depth coverage for decals on any host (opaque texels), and for
// opaque parts with SurfaceAppearance AlphaMode=Transparency (Studio's
// DefaultSurfaceAppearanceDitheredDepthFS: writes depth for covered texels
// so coplanar cutout layers and overlapping foliage depth-sort properly while
// fractional edges blend in Studio's encoded see-through pass).
@fragment
fn fs_decal_depth(in: PartOut) -> @location(0) vec4<f32> {
    let pd = unpack_part(in);
    let in_uv = pd.uv;
    let udx = dpdx(in_uv);
    let udy = dpdy(in_uv);
    let mode = u32(pd.extra.w + 0.5);
    let base_uv = select(in_uv, pixelated_uv(in_uv, udx, udy, textureDimensions(tex)), pd.pixelated);
    let ta = part_texel(base_uv, udx, udy, pd.decal_clamp).a;
    if (mode == 2u) {
        if (ta * pd.color.a < 1.0) { discard; }
    } else if (mode == 4u && pd.color.a >= 0.999) {
        // Opaque mesh coverage follows the map, not the vertex opacity.
        if (ta < 0.5) { discard; }
    } else {
        discard;
    }
    return vec4<f32>(0.0);
}

// Studio's scene buffer holds e = sqrt(clamp(L x 0.25 x exposure)) in
// R10G10B10A2_UNORM (the composite decodes 4 e^2), so opaque draws, decals,
// and see-through parts render directly into one MSAA scene target and blend
// in Studio's square-root encoding without separate encode/decode passes.
// Linear callers (env probes, ViewportFrames) use fs_part with ENC_OUT = false.
var<private> ENC_OUT: bool = false;
var<private> DITHER_OUT: bool = false;
var<private> FRAG_XY: vec2<f32> = vec2<f32>(0.0);
// 0 = ordinary premultiplied/encoded output, 1 = alpha-to-coverage opaque cutout
// (MSAA: un-premultiplied RGB + raw alpha), 2 = hard alpha-test (1x MSAA / probe).
var<private> CUTOUT_OUT: u32 = 0u;

fn see_k() -> f32 {
    return 0.25 * max(g.params.y, 1e-4);
}

/// ±0.5 LSB interleaved gradient noise dither for 10-bit sqrt scene quantization.
fn ign_dither(xy: vec2<f32>) -> f32 {
    let n = fract(52.9829189 * fract(dot(xy, vec2<f32>(0.06711056, 0.00583715))));
    return (n - 0.5) * (1.0 / 1024.0);
}

/// Linear light -> Studio's R10G10B10A2 sqrt scene encoding.
fn scene_enc(c: vec3<f32>) -> vec3<f32> {
    let e = sqrt(clamp(max(c, vec3<f32>(0.0)) * see_k(), vec3<f32>(0.0), vec3<f32>(1.0)));
    if (DITHER_OUT) {
        return clamp(e + vec3<f32>(ign_dither(FRAG_XY)), vec3<f32>(0.0), vec3<f32>(1.0));
    }
    return e;
}

/// Studio's R10G10B10A2 sqrt scene encoding -> linear light.
fn scene_dec(e: vec3<f32>) -> vec3<f32> {
    return (e * e) / see_k();
}

/// A part fragment: colour c (linear, not premultiplied) weighted by w,
/// alpha a; premultiplied, linear or (fs_part_enc) sqrt-encoded.
fn see_out(c: vec3<f32>, w: f32, a: f32) -> vec4<f32> {
    if (CUTOUT_OUT == 1u) {
        if (a <= 0.004) {
            discard;
        }
        return vec4<f32>(c, a);
    }
    if (CUTOUT_OUT == 2u) {
        if (a < 0.5) {
            discard;
        }
        return vec4<f32>(c, 1.0);
    }
    if (ENC_OUT) {
        return vec4<f32>(scene_enc(c) * w, a);
    }
    return vec4<f32>(c * w, a);
}

// Only the opaque scene and its coverage-tested SurfaceAppearances bind
// previous-frame color and depth. All other parts, probes and ViewportFrames
// use the ordinary environment. The packed material channels here have
// already applied texture scales, coat controls, mesh tangents and tiling.
fn surface_hit(rel: vec3<f32>, ray: vec3<f32>, geo_n: vec3<f32>, rough: f32, incidence: f32, film: bool) -> vec4<f32> {
//#if HISTORY_BINDINGS
    if (g.reflection.x <= 0.0 || rough >= REFLECTION_ROUGH_LIMIT || dot(ray, geo_n) <= 0.0) {
        return vec4<f32>(0.0);
    }
    let origin = g.reflection_view * vec4<f32>(rel, 1.0);
    let origin_depth = origin.w * SSAO_DEPTH_SCALE;
    if (origin.w <= g.ssao.z || origin_depth >= SSAO_DEPTH_MAX) {
        return vec4<f32>(0.0);
    }
    let dims = vec2<f32>(textureDimensions(glass_depth));
    let to_uv = vec2<f32>(0.5, -0.5);
    let uv = origin.xy * to_uv / origin.w + vec2<f32>(0.5);
    let edge = min(uv, vec2<f32>(1.0) - uv);
    if (any(edge <= vec2<f32>(0.0))) { return vec4<f32>(0.0); }
    // Require this surface to have been visible in the old camera. This
    // rejects a newly exposed wall, a moved prop and the far side of a cut.
    let was = textureLoad(glass_depth, vec2<i32>(uv * dims), 0).x;
    // The half-depth is the nearest point of the 2x2, not the current
    // pixel. At grazing angles this offset can exceed the entire thickness
    // of the screen-space ray. Predict depth at that footprint from the
    // old camera and the receiver's tangent plane before rejecting it.
    var error = abs(was / origin_depth - 1.0);
    if (error > 0.5 * REFLECTION_THICKNESS) {
        let normal = g.reflection_view * vec4<f32>(geo_n, 0.0);
        let focal = g.reflection.w * vec2<f32>(dims.y / dims.x, 1.0);
        let duv = normal.xy * to_uv / (focal * focal);
        let facing = normal.w + dot(duv, uv - vec2<f32>(0.5));
        let delta = duv / dims;
        let center = facing + dot(delta, vec2<f32>(0.5) - fract(uv * dims));
        let extent = 0.25 * (abs(delta.x) + abs(delta.y));
        let nearest = abs(center) + extent;
        let ratio = was / origin_depth;
        // The chosen subsample can be displaced again by MSAA.
        let mismatch = abs(nearest * ratio - abs(facing));
        let uncertainty = extent * ratio;
        error = min(error, max(0.0, mismatch - uncertainty) / max(abs(facing), 1e-5));
    }
    if (error >= REFLECTION_THICKNESS || was >= SSAO_DEPTH_MAX) { return vec4<f32>(0.0); }

    // Project the ray exactly, including rays pointing towards the camera.
    // u = distance / clip.w makes screen position and reciprocal depth
    // linear. Clip the segment before marching, so no clamped edge repeats.
    let dir = g.reflection_view * vec4<f32>(ray, 0.0);
    let slope = dir.xy * to_uv - (uv - vec2<f32>(0.5)) * dir.w;
    let room = select(uv, vec2<f32>(1.0) - uv, slope > vec2<f32>(0.0)) - 0.5 / dims;
    let border = room / max(abs(slope), vec2<f32>(1e-8));
    var end = min(border.x, border.y);
    // The depth texture determines the visible interval.
    // Clip in reciprocal depth, including the final
    // step so a crossing just before the far plane is still detected.
    let denominator = 1.0 - dir.w * end;
    let clipped = clamp(denominator, origin_depth / SSAO_DEPTH_MAX, origin.w / g.ssao.z);
    if (clipped != denominator) {
        end = (1.0 - clipped) / dir.w;
    }
    if (length(slope * dims) * end < 2.0) { return vec4<f32>(0.0); }
    var front = 0.0;
    var gap = 0.0;
    var before = SSAO_DEPTH_MAX;
    for (var i = 1u; i <= REFLECTION_STEPS; i++) {
        let t = f32(i) / f32(REFLECTION_STEPS);
        // Keep the short contact steps, but also close the stride at
        // far depth, where a feature may occupy only a few pixels.
        let u = end * t * t * (2.0 - t * t);
        let inverse_depth = (1.0 - dir.w * u) / origin_depth;
        let p = uv + slope * u;
        let depth = textureLoad(glass_depth, vec2<i32>(p * dims), 0).x;
        let diff = depth * inverse_depth - 1.0;
        var at = u;
        if (diff > 0.0) {
            // A step leaving a silhouette can cross the old depth plane
            // while both samples are in front of their respective surfaces.
            // Check that plane before advancing to the farther surface.
            let passed = gap > 0.0 && dir.w > 1e-4 && before * inverse_depth <= 1.0
                && depth > before * (1.0 + REFLECTION_THICKNESS);
            if (passed) {
                at = clamp((1.0 - origin_depth / before) / dir.w, front, u);
            }
            front = u;
            gap = diff;
            before = depth;
            if (!passed) { continue; }
        } else {
            // Only a crossing from in front of the surface can be visible.
            if (gap <= 0.0) { continue; }
            at = mix(front, u, gap / (gap - diff));
            // Entering a silhouette from sky makes the secant unreliable.
            if (abs(dir.w) > 1e-4 && abs(before - depth) > 0.5 * depth) {
                at = clamp((1.0 - origin_depth / max(depth, 1e-8)) / dir.w, front, u);
            }
        }
        var hit = uv + slope * at;
        // A nearest 2x2 depth can cross the same ray more than once in
        // the source footprint. Ignore that crossing and march past it
        // so a gently sloped receiver cannot punch holes in the contact.
        if (length((hit - uv) * dims) < 2.0) {
            if (diff <= 0.0) { gap = 0.0; }
            continue;
        }
        var surface = textureLoad(glass_depth, vec2<i32>(hit * dims), 0).x;
        var miss = abs(surface * (1.0 - dir.w * at) / origin_depth - 1.0);
        // A failed silhouette check means the step cleared the edge.
        // Keep searching behind it instead of projecting the edge outward.
        if (diff > 0.0 && (surface >= SSAO_DEPTH_MAX || miss > 0.5 * REFLECTION_THICKNESS)) { continue; }
        // The first interpolation may land on a thin sign in front of
        // its wall. Intersect that depth and require a confirmed hit.
        if (miss > 0.5 * REFLECTION_THICKNESS && abs(dir.w) > 1e-4 && surface < SSAO_DEPTH_MAX) {
            let candidate = clamp((1.0 - origin_depth / max(surface, 1e-8)) / dir.w, front, u);
            let point = uv + slope * candidate;
            let sample_z = textureLoad(glass_depth, vec2<i32>(point * dims), 0).x;
            let residual = abs(sample_z * (1.0 - dir.w * candidate) / origin_depth - 1.0);
            if (residual < miss && length((point - uv) * dims) >= 2.0) {
                at = candidate;
                hit = point;
                surface = sample_z;
                miss = residual;
            }
        }
        if (surface >= SSAO_DEPTH_MAX || miss >= REFLECTION_THICKNESS) { break; }

        // The GGX cone widens with roughness squared and distance. Resolve
        // sharp details with a single tap. Wider lobes use a tent filter
        // in linear light so narrow highlights keep their energy.
        let r = max(rough - ENV_ROUGH_BASE, 0.0) / ENV_ROUGH_SCALE;
        // Keep the blur and its reach in image space. A fixed pixel
        // cutoff made the same road lose its reflection at higher DPI.
        let cone = r * r * at * g.reflection.w;
        let spread = cone * dims.y;
        let radius = min(spread, max(2.0, REFLECTION_BLUR * dims.y));
        var support = vec2<f32>(radius);
        var color = surface_light(hit);
        let coverage = color.a;
        if (spread > 0.5 && film) {
            // Filter the whole projected microfacet cone. At grazing angles
            // its cross-section narrows across the plane of incidence.
            let axis = normalize(slope * dims);
            let available = min(hit, vec2<f32>(1.0) - hit) * dims;
            let limit = min(min(available.x, available.y), length((hit - uv) * dims));
            let projected = max(0.0, min(1.5 * spread, limit) - 0.5) / dims;
            let along = axis * projected;
            let across = vec2<f32>(-axis.y, axis.x) * projected * sqrt(abs(dot(ray, geo_n)));
            let a = 0.23 * along + 0.58 * across;
            let b = 0.68 * along - 0.43 * across;
            let c = 0.94 * along + 0.19 * across;
            color = (2.0 * color + surface_light(hit + a) + surface_light(hit - a)
                + surface_light(hit + b) + surface_light(hit - b)
                + surface_light(hit + c) + surface_light(hit - c)) / 8.0;
        } else if (spread > 0.5) {
            // The center carries one third of the weight. The median of
            // the remaining GGX slope mass is sqrt(2) times roughness².
            // Rotate the four taps by pi/8 to stagger them on both axes.
            const d = 1.0 / sqrt(2.0);
            const a = sqrt(vec2<f32>(1.0 + d, 1.0 - d));
            const b = vec2<f32>(-a.y, a.x);
            // Tilting the microfacet deflects the reflection by twice
            // the tilt along the incidence plane and by its cosine
            // projection across it. Subtract the bilinear footprint.
            let transverse = normalize(vec2<f32>(-slope.y, slope.x) * dims.yx);
            let shrink = transverse * (1.0 - incidence);
            let scale = 2.0 * (spread - 0.5);
            let first = scale * (a - shrink * dot(transverse, a));
            let second = scale * (b - shrink * dot(transverse, b));
            support = max(abs(first), abs(second)) + vec2<f32>(0.5);
            let step_uv = first / dims;
            let other = second / dims;
            color = (2.0 * color + surface_light(hit + step_uv) + surface_light(hit - step_uv)
                + surface_light(hit + other) + surface_light(hit - other)) / 6.0;
        }
        let room_at_hit = min(hit, vec2<f32>(1.0) - hit) * dims - support;
        let margin = min(edge * dims - vec2<f32>(radius), room_at_hit);
        let fade = smoothstep(0.5, f32(REFLECTION_STEPS), min(margin.x, margin.y));
        let valid = 1.0 - smoothstep(0.5 * REFLECTION_THICKNESS, REFLECTION_THICKNESS, max(error, miss));
        let gloss = 1.0 - smoothstep(ENV_ROUGH_BASE, REFLECTION_ROUGH_LIMIT, rough);
        let resolved = select(gloss / max(1.0, cone / REFLECTION_BLUR), 1.0 - r, film);
        let confidence = g.reflection.x * coverage * fade * valid * resolved;
        return vec4<f32>(color.rgb * (g.reflection.y / max(color.a, 1e-4)), confidence);
    }
//#endif
    return vec4<f32>(0.0);
}

// Fallback from the builder's texture means only until the real maps
// load. Never replace authored per-texel variation with these estimates.
fn surface_fallback(pd: PartData, rough: f32, metal: f32) -> vec2<f32> {
    if (rough >= 0.0 || pd.finish < 16u || g.reflection.w <= 0.0 || !ENC_OUT) {
        return vec2<f32>(rough, metal);
    }
    let r = (pd.finish >> 4u) & 15u;
    let m = pd.finish >> 8u;
    return vec2<f32>(select(rough, (f32(r) - 1.0) / 14.0, r > 0u),
        select(metal, (f32(m) - 1.0) * 0.5, m > 0u));
}

struct SurfaceLobes {
    base: vec4<f32>,
    coat: vec4<f32>,
    film: f32,
    absorption: f32,
    lamp: LampSurface,
};

fn dry_surface(n: vec3<f32>, rough: f32) -> SurfaceLobes {
    var result: SurfaceLobes;
    result.lamp = LampSurface(n, rough, 0.0, ROUND_LAMP);
    return result;
}

// The rain layer only affects exposed, upward-facing opaque material.
// Cloth still appears in a reflection. It does not acquire a water film.
fn surface_rain(pd: PartData, geo_n: vec3<f32>) -> bool {
    return g.reflection.z > 0.0 && geo_n.y > 0.0 && !pd.dry && (pd.finish & 15u) != 1u
        && ENC_OUT && !SPEC_SEE_THROUGH && pd.extra.w != 2.0 && pd.color.a >= 0.999;
}

// Trace at most one lobe. Reflectance requests a sharp image on an
// unmapped part. A texture can still vary the gloss across the surface.
// A polished finish over a rough substrate gets its own coat normal.
fn surface_lobes(pd: PartData, n: vec3<f32>, geo_n: vec3<f32>, v: vec3<f32>,
                 rough: f32, mapped: f32, spec: f32, coat: vec4<f32>, sky: f32, metal: f32) -> SurfaceLobes {
    let gloss = pd.finish & 15u;
    if (g.reflection.w <= 0.0 || gloss == 1u || !ENC_OUT || SPEC_SEE_THROUGH || !SPEC_SURFACE_CONTROLS
        || OPAQUE_DRY_SURFACE || pd.extra.w == 2.0 || pd.color.a < 0.999) {
        return dry_surface(n, rough);
    }
    let wet = select(0.0, g.reflection.z, surface_rain(pd, geo_n));
    return surface_response(pd.rel, pd.finish, pd.extra.z > 0.0, wet, n, geo_n, v,
        rough, mapped, spec, coat, sky, metal, pd.pool);
}

// Capillary waves perturb the reflected ray before tracing it. The
// position is fixed in world space and every direction is periodic in
// the same scene clock. A grazing footprint covers many wavelengths,
// so the distant image settles without moving its shoreline.
fn shallow_water_slope(world: vec2<f32>, phase: f32) -> vec2<f32> {
    let p = vec3<f32>(dot(world, vec2<f32>(6.4, 3.2)),
                      dot(world, vec2<f32>(4.6, -9.2)),
                      dot(world, vec2<f32>(9.8, 9.8)));
    let h = sin(p + phase * vec3<f32>(-15.0, 19.0, -24.0));
    return vec2<f32>(h.x * 2.0 + h.y + h.z, h.x - h.y * 2.0 + h.z);
}

// A reflected eye sees geometry above and behind the main camera.
// Undo the X reversal used to keep winding. The projection is applied
// to the reflected ray, including the world-space water slope.
fn rain_hit(rel: vec3<f32>, ray: vec3<f32>, geo_n: vec3<f32>, rough: f32, incidence: f32, shore: f32) -> vec4<f32> {
//#if STANDARD_BINDINGS
    let distance = g.wet_view.x;
    if (distance > 0.0 && shore > 0.0 && ray.y > 0.0 && abs(rel.y + distance) <= g.wet_view.y) {
        let q = g.view_proj * vec4<f32>(ray.x, -ray.y, ray.z, 0.0);
        if (q.w > 0.0 && all(abs(q.xy) < vec2<f32>(q.w))) {
            let uv = 0.5 - (0.5 / q.w) * q.xy;
            let tap = textureSampleLevel(wet_scene, sky_sampler, uv, 0.0);
            if (tap.a > 0.001) {
                return vec4<f32>(tap.rgb / tap.a, tap.a * shore);
            }
        }
    }
//#endif
    return surface_hit(rel, ray, geo_n, rough, incidence, true);
}

fn surface_response(rel: vec3<f32>, finish: u32, reflective: bool, moisture: f32,
                    n: vec3<f32>, geo_n: vec3<f32>, v: vec3<f32>, rough: f32,
                    mapped: f32, spec: f32, coat: vec4<f32>, sky: f32, metal: f32, pool: vec2<f32>) -> SurfaceLobes {
    var result = dry_surface(n, rough);
    let gloss = finish & 15u;
    let base_rough = select(rough, ENV_ROUGH_BASE, reflective && mapped < 0.0);
    let coat_rough = ENV_ROUGH_BASE + ENV_ROUGH_SCALE * coat.y;
    let top = coat.x > 0.0 && !reflective && (coat_rough < base_rough || spec == 0.0);
    // The film follows surface drainage and the measured normal slopes.
    // Do not replace an existing polish with a second coat. On rough
    // substrates, a broader cone fades back to filtered light with distance.
    // A low roughness texel on a strongly corrugated surface is still
    // wet grain. Use the measured normal variance alongside the live map.
    let mean = max(0.0, (f32((finish >> 4u) & 15u) - 1.0) / 14.0);
    let grain = select((rough - ENV_ROUGH_BASE) / ENV_ROUGH_SCALE, mapped, mapped >= 0.0);
    // Center the shoreline at the Studio mesh cut. A smoothstep of
    // half-width h has derivative variance h²/5. The pixel footprint
    // adds |gradient|²/12 to the original one-byte transition variance.
    let quantum = 2.0 / 255.0;
    let step = sqrt(quantum * quantum + (5.0 / 12.0) * pool.y);
    let standing = pool.x > RAIN_CONTOUR - step;
    let rain = !top && !reflective && (sky > 0.0 || standing) && metal < 0.5 && moisture > 0.0 && geo_n.y > 0.0
        && (max(grain, mean) >= REFLECTION_WET_GRAIN || standing);
    if (rain) {
        let gain = select(1.0, (f32(gloss) - 1.0) / 7.0, gloss > 1u);
        // The cut defines the level reflecting surface. Depth still
        // controls its strength. Only the surrounding film uses skylight
        // to estimate shelter, already traced for the exported pools.
        let shore = smoothstep(RAIN_CONTOUR - step, RAIN_CONTOUR + step, pool.x);
        let fill = shore * min(pool.x / REFLECTION_POOL_FULL, 1.0);
        let wet = min(gain, moisture) * geo_n.y * mix(smoothstep(0.0, 1.0, sky), 1.0, shore);
        let variance = clamp(1.0 - dot(n, geo_n), 0.0, 1.0);
        let texture = clamp(grain - REFLECTION_WET_GRAIN + variance, 0.0, 1.0);
        let film = mix(REFLECTION_WET_GAIN * wet * sqrt(wet) * (1.0 - texture), wet, fill);
        // Wet grains still protrude through a thin film. Only standing
        // water completely levels the normal and returns a sharp image.
        let bump = mix((1.0 - wet) * (1.0 - wet), 1.0, variance);
        var sn = normalize(mix(mix(geo_n, n, bump), vec3<f32>(0.0, 1.0, 0.0), shore));
        if (fill > 0.0) {
            let slope = shallow_water_slope(rel.xz + g.cam_pos.xz, g.low_outdoor.w);
            let magnitude = 0.0017 * fill * wet * smoothstep(0.025, 0.22, v.y);
            sn = normalize(sn + vec3<f32>(slope.x, 0.0, slope.y) * magnitude);
        }
        let grain_rough = mix(REFLECTION_WET_GRAIN, REFLECTION_WET_LIMIT, texture);
        // Keep a finite lobe for point lights even in a smooth pool. Lamp
        // colour and absorption survive a camera cut or a missing screen ray.
        let lamp_rough = ENV_ROUGH_BASE + ENV_ROUGH_SCALE * mix(grain_rough, REFLECTION_WET_GRAIN, fill);
        result.lamp = film_lamp(normalize(mix(n, sn, wet)), v, mix(rough, lamp_rough, wet), wet, shore);
        result.absorption = REFLECTION_POOL_ABSORPTION * film;
        // Seen at a grazing angle the projected microfacet cone narrows.
        let incidence = clamp(dot(v, sn), 0.0, 1.0);
        let edge = pow(1.0 - incidence, 5.0);
        let r = (1.0 - shore) * grain_rough * mix(1.0, 0.75, edge);
        let ray = reflect(-v, sn);
        let film_rough = ENV_ROUGH_BASE + ENV_ROUGH_SCALE * r;
        let hit = rain_hit(rel, ray, geo_n, film_rough, incidence, shore);
        var image = hit.rgb;
        if (hit.a < 1.0) {
            image = mix(env_reflect(ray, film_rough, sky, shore >= 1.0), image, hit.a);
        }
        result.base = vec4<f32>(image, 0.0);
        result.film = film * mix(REFLECTION_WET_FACE, 1.0, edge);
    } else if (top || reflective || spec > 0.0) {
        var sn = n;
        if (top) { sn = normalize(mix(n, geo_n, coat.z)); }
        var hit = surface_hit(rel, reflect(-v, sn), geo_n, select(base_rough, coat_rough, top),
            abs(dot(v, sn)), false);
        if (gloss > 1u) { hit.a = min(1.0, hit.a * (f32(gloss) - 1.0) / 7.0); }
        if (top) { result.coat = hit; } else { result.base = hit; }
    }
    return result;
}

/// SurfaceAppearance coat (CoatWeight, CoatRoughness, CoatFlattenNormal,
/// CoatColor): a clear dielectric layer (F0 0.04) over the lit base `c`. Its
/// Fresnel takes energy from the base, which CoatColor tints; its own
/// lobe reflects the sky, the sun and local lights. `coat` = row 2 (weight,
/// roughness, flatten, darkening), `tint` CoatColor (linear). `through` is
/// what the coat lets through, for the light the base gives off itself.
fn coat_layer(c: vec3<f32>, coat: vec4<f32>, tint: vec3<f32>, n: vec3<f32>, geo_n: vec3<f32>,
              v: vec3<f32>, l: vec3<f32>, world: vec3<f32>, sv: f32, ss: f32, shadow: f32,
              occ_i: f32, occ_d: f32, hit: vec4<f32>, through: ptr<function, vec3<f32>>) -> vec3<f32> {
    let w = coat.x;
    // CoatFlattenNormal 1: smooth over the normal map.
    let nc = normalize(mix(n, geo_n, coat.z));
    let nv = max(dot(nc, v), 1e-4);
    let rough = ENV_ROUGH_BASE + ENV_ROUGH_SCALE * coat.y;
    let ab = brdf_ab(rough, nv);
    let fe = (0.04 * ab.x + ab.y) / max(ab.x + ab.y, 1e-4);
    let sky = env_reflect(reflect(-v, nc), rough, sv, false);
    var spec = mix(sky, hit.rgb, hit.a) * fe * ss * occ_i;
    let h = normalize(v + l);
    let nh = max(dot(nc, h), 0.001);
    let lh = dot(l, h);
    let e = pow(1.0 - lh, 5.0);
    let fs = e + 0.04 * (1.0 - e);
    let a = pow(rough, 4.0);
    let d = (nh * a - nh) * nh + 1.0;
    let dterm = (a + a * a) / (d * d * (lh * 3.0 + 0.5) * (nh * 0.75 + 0.25));
    let cover = sun_cover();
    let spec_cover = cover * select(cover, 1.0, spec_pred(16u, g.sun_color.w > 0.5));
    spec += fs * dterm * max(dot(nc, l), 0.0) * shadow * g.sun_color.rgb * g.sun_dir.w * spec_cover * occ_d;
    spec += local_pbr(world, nc, v, LampSurface(nc, rough, 0.0, ROUND_LAMP), vec3<f32>(0.04), 0.0, ss).specular * occ_d;
    *through = mix(vec3<f32>(1.0), tint, w) * (1.0 - w * fe);
    return c * *through + spec * w;
}

@fragment
fn fs_part(in: PartOut) -> @location(0) vec4<f32> {
    return part_shade(in);
}

@fragment
fn fs_part_enc(in: PartOut) -> @location(0) vec4<f32> {
    ENC_OUT = true;
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return part_shade(in);
}

// WebGL drivers can compile on first draw even after a successful link.
// Keep the general scene and linear part passes on the same program.
// The output mode is uniform across a draw (Globals::linear_parts).
@fragment
fn fs_part_target(in: PartOut) -> @location(0) vec4<f32> {
    if (g.ambient.w >= 0.0) {
        ENC_OUT = true;
        DITHER_OUT = true;
        FRAG_XY = in.clip.xy;
    }
    return part_shade(in);
}

/// fs_part_enc for a Neon part without texture, material or surfaces
/// (render.rs plain_neon): the same colour without the work whose result Neon
/// throws away.
@fragment
fn fs_part_neon(in: PartOut) -> @location(0) vec4<f32> {
    ENC_OUT = true;
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    let pd = unpack_part(in);
    let alpha = pd.color.a * select(1.0, pd.vtint.a, pd.color.a < 0.999);
    return part_shade_low(in, false, pd.color.rgb * sq(pd.vtint.rgb), alpha, 1.0, dpdx(pd.uv), dpdy(pd.uv));
}

// Undo the sRGB texture decode before applying Studio's squared-byte colour.
fn sampled_rgb(rgb: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(max(rgb, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055),
                  12.92 * rgb, rgb <= vec3<f32>(0.0031308));
}

fn blend_texel(pd: PartData, udx: vec2<f32>, udy: vec2<f32>) -> vec4<f32> {
    let dims = textureDimensions(tex);
    let snap = pd.pixelated && any(dims > vec2<u32>(1u));
    let uv = select(pd.uv, pixelated_uv(pd.uv, udx, udy, dims), snap);
    return part_texel(uv, udx, udy, pd.decal_clamp);
}

// The plain translucent subset of part_shade. Keep the light, fog, emissive
// mask and scene encoding identical. A separate entry point keeps the full
// material shader out of heavily overlapping transparent layers on WebGL.
@fragment
fn fs_part_translucent_low(in: PartOut) -> @location(0) vec4<f32> {
    return part_translucent_low(in, false);
}

// Every resident red texel is one, including authored mip levels.
@fragment
fn fs_part_full_emission_low(in: PartOut) -> @location(0) vec4<f32> {
    return part_translucent_low(in, true);
}

// The colour map uses the interpolated coordinates without snapping or
// clamping. Keep the implicit derivative in uniform control flow.
@fragment
fn fs_part_smooth_emission_low(in: PartOut) -> @location(0) vec4<f32> {
    let pd = unpack_part(in);
    let t = textureSample(tex, tex_sampler, pd.uv);
    return mapped_translucent_low(in, pd, t, true, dpdx(pd.uv), dpdy(pd.uv));
}

fn mapped_translucent_low(in: PartOut, pd: PartData, t: vec4<f32>, full_mask: bool, udx: vec2<f32>, udy: vec2<f32>) -> vec4<f32> {
    let vtint = sq(pd.vtint.rgb);
    let rgb = sampled_rgb(t.rgb);
    let tinted = rgb * pd.tint.rgb * sqrt(max(pd.emissive_albedo, 0.0));
    let base = select(rgb * rgb * pd.emissive_albedo * vtint, tinted * tinted, pd.tint.w > 0.5);
    let alpha = (pd.color.a * pd.vtint.a) * t.a;
    return blend_low(in, full_mask, base, alpha, pd.extra.x, udx, udy);
}

fn part_translucent_low(in: PartOut, full_mask: bool) -> vec4<f32> {
    let pd = unpack_part(in);
    let udx = dpdx(pd.uv);
    let udy = dpdy(pd.uv);
    if (pd.extra.w == 4.0) {
        return mapped_translucent_low(in, pd, blend_texel(pd, udx, udy), full_mask, udx, udy);
    }
    let tile = textureSampleLevel(studs_tex, studs_sampler, vec2<f32>(0.0, 0.75), 0.0);
    let base = pd.color.rgb * sq(pd.vtint.rgb) * sq(vec3<f32>(tile.a * 2.0));
    return blend_low(in, full_mask, base, pd.color.a * pd.vtint.a, pd.extra.x, udx, udy);
}

fn blend_low(in: PartOut, full_mask: bool, base: vec3<f32>, alpha: f32, code: f32, udx: vec2<f32>, udy: vec2<f32>) -> vec4<f32> {
    ENC_OUT = true;
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return part_shade_low(in, full_mask, base, alpha, f32(u32(code + 0.5) & 7u), udx, udy);
}

// Decals on a transparent host use part_shade_low, including its grid
// lighting. A fully opaque part ignores the per-vertex alpha even though
// its texture has alpha. Keep the general path's exact multiplication order.
@fragment
fn fs_part_blended_decal_low(in: PartOut) -> @location(0) vec4<f32> {
    let pd = unpack_part(in);
    let udx = dpdx(pd.uv);
    let udy = dpdy(pd.uv);
    let t = blend_texel(pd, udx, udy);
    let rgb = sampled_rgb(t.rgb);
    let base = (rgb * rgb) * (pd.color.rgb * sq(pd.vtint.rgb));
    let alpha = select(pd.color.a, pd.color.a * pd.vtint.a, pd.color.a < 0.999) * t.a;
    return blend_low(in, false, base, alpha, pd.extra.x, udx, udy);
}

@fragment
fn fs_part_cutout(in: PartOut) -> @location(0) vec4<f32> {
    CUTOUT_OUT = 1u;
    return part_shade(in);
}

@fragment
fn fs_part_cutout_test(in: PartOut) -> @location(0) vec4<f32> {
    CUTOUT_OUT = 2u;
    return part_shade(in);
}

/// Studio's 4×4-stud checkerboard placeholder for empty/unloaded MeshParts.
fn placeholder_checker(base: vec3<f32>, objn: vec3<f32>, c: vec3<f32>, size_y: f32, oblique: u32, oblique_uv: vec2<f32>) -> vec3<f32> {
    let cell = floor(face_studs(objn, c, size_y, oblique, oblique_uv) * 0.25);
    let odd = abs(fract(cell.x * 0.5) - fract(cell.y * 0.5)) > 0.25;
    return base * select(0.55, 0.95, odd);
}

/// Shading detail Low uses one sun shadow tap, ambient light and fog.
/// Automatic quality adds the grid's sky visibility and local diffuse light.
/// Called from part_shade after the box faces' surfaces.
fn part_shade_low(in: PartOut, full_mask: bool, base: vec3<f32>, alpha: f32, kind: f32, udx: vec2<f32>, udy: vec2<f32>) -> vec4<f32> {
    let pd = unpack_part(in);
    let in_world = pd.world;
    let in_normal = pd.normal;
    let mode = u32(pd.extra.w + 0.5);
    var c: vec3<f32>;
    if (kind > 0.5 && kind < 1.5) {
        // Neon: its own colour, unlit (cheap and the same as the full path).
        c = base * base * NEON_GLOW;
    } else {
        let n = normalize(in_normal);
        let l = normalize(g.sun_dir.xyz);
        let ndl = max(dot(n, l), 0.0);
        var light = g.ambient.rgb + g.outdoor.rgb * sky_gain();
        var coarse_shadow = 1.0;
        if (BLEND_GRID_SKY || g.perf.w > 0.5) {
            let grid = light_grid_channels(in_world, n);
            light = g.ambient.rgb + g.outdoor.rgb * grid.x * sky_gain() + grid_lamps(in_world, n, n);
            coarse_shadow = grid.y;
        }
        if (ndl > 0.0) {
            var shadow = coarse_shadow;
            if (!BLEND_GRID_SKY && g.bloom.z > 0.5) {
                let m = sun_shadow_map(in_world);
                if (m >= 0.0) { shadow = m; }
            }
            light += g.sun_color.rgb * g.sun_dir.w * ndl * shadow * sun_cover();
        }
        c = base * light;
    }
    if ((mode == 1u || mode >= 3u) && any(pd.emissive > vec3<f32>(0.0))) {
        var emask = 1.0;
        if (!full_mask) {
            let cdims = textureDimensions(tex);
            let edims = select(textureDimensions(emissive_tex), cdims, cdims.x > 1u || cdims.y > 1u);
            let euv = select(pd.uv, pixelated_uv(pd.uv, udx, udy, edims), pd.pixelated);
            emask = textureSampleGrad(emissive_tex, tex_sampler, euv, udx, udy).r;
        }
        c += base * emask * pd.emissive;
    }
    let see_through_neon = kind > 0.5 && kind < 1.5 && alpha < 0.999;
    var visibility = 1.0;
    if (BLEND_GRID_SKY || g.fog.z > 0.5) {
        let rel = in_world - g.cam_pos.xyz;
        let f = fog_amount(length(rel));
        visibility = 1.0 - f;
        if (BLEND_GRID_SKY) {
            c = apply_fog(c, atmosphere_fog_rgb(rel, visibility), f);
        } else {
            c = apply_fog(c, fog_rgb_at(in_world), f);
        }
    }
    if (see_through_neon) {
        // DefaultUnifiedNeonFS transparent variant (#460): _1033 = vis * alpha.
        let a = visibility * alpha;
        if (ENC_OUT) { return see_out(c, a, a); }
        return neon_over_scene(c, a, in.clip.xy);
    }
    return see_out(c, alpha, alpha);
}

// The low Studio material programs share the compact 8-varying PartOut layout.
@vertex
fn vs_part_opaque_low(v: PartIn) -> PartOut {
    return part_out(v);
}

/// The lowest solid-part pipelines' lamp cosine (x) and Blinn lobe (y).
/// Studio's low material VS puts the lobe in VARYING5.w; here both are
/// worked out per fragment (the packed PartOut has no varying to spare).
/// The flat-material gloss is computed once with the ambient constants.
fn low_lobe(world: vec3<f32>, n: vec3<f32>) -> vec2<f32> {
    let nl = dot(n, g.sun_dir.xyz);
    let gloss = g.low_ambient.w;
    let h = normalize(g.sun_dir.xyz + normalize(g.cam_pos.xyz - world));
    return vec2<f32>(nl, max(nl, 0.0) * (gloss * 0.055556) * exp2(gloss * 0.50359976 * (dot(n, h) - 1.0)));
}

/// The lowest solid-part pipelines' light on a surface: what multiplies its
/// colour, and the sun's highlight added to it. `nl` is the lamp cosine,
/// `lobe` the Blinn lobe (low_lobe).
struct LowLight {
    light: vec3<f32>,
    highlight: vec3<f32>,
}

fn low_light(world: vec3<f32>, geo_n: vec3<f32>, n: vec3<f32>, nl: f32, lobe: f32, use_shadow_map: bool) -> LowLight {
    let grid = light_grid_channels(world, geo_n);
    let ndl = max(nl, 0.0);
    let back_light = max(-nl, 0.0);
    var shadow = grid.y;
    if (use_shadow_map && (ndl > 0.0 || back_light > 0.0) && g.bloom.z > 0.5) {
        let mapped = sun_shadow_map(world);
        shadow = select(shadow, mapped, mapped >= 0.0);
    }
    let lamp = g.sun_color.rgb * g.sun_dir.w;
    let direct = lamp * ndl + select(vec3<f32>(0.0), g.lamp1.rgb * back_light, !use_shadow_map);
    var out: LowLight;
    out.light = g.low_ambient.rgb + g.low_outdoor.rgb * grid.x * sky_gain()
        + direct * shadow * sun_cover();
    if (g.params.x > 0.0) { out.light += grid_lamps(world, geo_n, n); }
    out.highlight = lamp * (0.1 * lobe * shadow * sun_cover());
    return out;
}

// SurfaceAppearance scales a channel with a map and sets it otherwise.
fn surface_properties(controls: vec4<f32>, maps: u32, rough: f32, metal: f32) -> vec2<f32> {
    return vec2<f32>(
        select(controls.x, clamp(rough * controls.y, 0.0, 1.0), (maps & 1u) != 0u && rough >= 0.0),
        select(controls.z, clamp(metal * controls.w, 0.0, 1.0), (maps & 2u) != 0u),
    );
}

// A single trilinear footprint on the low tiers. The longer screen
// derivative sets the mip so the colour and packed surface stay in step
// without anisotropic taps on either map.
fn low_texel(t: texture_2d<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(t));
    let x = dx * size;
    let y = dy * size;
    let level = 0.5 * log2(max(1.0, max(dot(x, x), dot(y, y))));
    return textureSampleLevel(t, tex_sampler, uv, level);
}

// The reduced tiers use the same indoor and sky reflections as high
// detail. A tight layout uses the room irradiance instead of a probe.
fn low_surface(pd: PartData, base: vec3<f32>, geo_n: vec3<f32>, n: vec3<f32>,
               mat_rough: f32, mat_metal: f32, weight: f32, occ: f32, depth: f32, shadows: bool,
               coat: vec4<f32>) -> LowLight {
    let grid = light_grid_channels(pd.world, geo_n);
    var shadow = grid.y;
    if (shadows && g.bloom.z > 0.5) {
        shadow = sun_visibility_with_voxel(pd.world, pd.world, grid.y);
    }
    let cover = sun_cover();
    let v = normalize(-pd.rel);
    let rough = select(g.env_spec.y, ENV_ROUGH_BASE + ENV_ROUGH_SCALE * mat_rough, mat_rough >= 0.0);
    let scale = g.sky_grad[1].w * clamp(1.0 - depth * g.env_spec.x, 0.0, 1.0);
    let refl = pd.extra.z;
    let metal = select(mat_metal * scale, 0.0, refl > 0.0);
    let kd = 1.0 - metal;
    let f0 = mix(vec3<f32>(0.04), base, metal);
    let ab = env_brdf(rough, max(dot(n, v), 1e-4));
    let fe = (f0 * ab.x + vec3<f32>(ab.y)) * (scale * weight / max(ab.x + ab.y, 1e-4));
    let lobes = surface_lobes(pd, n, geo_n, v, rough, mat_rough, scale * weight, coat, grid.x, mat_metal);
    let r2 = lobes.lamp.rough * lobes.lamp.rough;
    let a = r2 * r2;
    let sun = lamp_lobe(lobes.lamp.normal, v, g.sun_dir.xyz, f0, a, a + a * a, ROUND_LAMP);
    let nl = dot(n, g.sun_dir.xyz);
    let direct = g.sun_color.rgb * (g.sun_dir.w * max(nl, 0.0) * shadow * cover);
    let back = g.lamp1.rgb * clamp(-nl * shadow * cover, 0.0, 1.0);
    let local = grid_pbr(pd.world, geo_n, n, v, lobes.lamp, f0, kd);
    let ambient = g.ambient.rgb + g.outdoor.rgb * grid.x * sky_gain() + kd * (1.0 - fe) * env_cube(n, grid.x);
    let light = ambient * occ + local.diffuse + kd * ((1.0 - sun.rgb * scale * weight) * direct + back);
    let spec_cover = cover * select(cover, 1.0, g.sun_color.w > 0.5);
    let incidence = max(dot(lobes.lamp.normal, g.sun_dir.xyz), 0.0);
    let sunlight = g.sun_color.rgb * (g.sun_dir.w * incidence * shadow * cover);
    let highlights = (sun.rgb * sun.w * sunlight * spec_cover + local.specular) * weight;
    var spec = highlights;
    var through = 1.0;
    if (scale * weight > 0.0 || refl > 0.0) {
        let mip = select(rough * ENV_SPEC_MIP_PER_ROUGHNESS, 0.0, refl > 0.0);
        let r = reflect(-v, n);
        var sky = vec3<f32>(0.0);
        if (grid.x > 0.0 || refl > 0.0) { sky = outdoor_reflection(r, mip); }
        var environment = sky;
        if (grid.x < 1.0) {
//#if STANDARD_BINDINGS
            let room = indoor_reflection(r, mip);
//#else
            let room = g.ambient.rgb + env_cube(-r, 0.0) + grid_lamps(pd.world, geo_n, -r);
//#endif
            environment = mix(room, sky, grid.x);
        }
        // Indoor hits already include local lighting, independent of sky visibility.
        spec += mix(environment * fe * occ + sky * (light * refl),
            lobes.base.rgb * (fe * occ + light * refl), lobes.base.a);
    }
    if (lobes.film > 0.0) {
        through = (1.0 - lobes.film) * (1.0 - lobes.absorption);
        // Both direct highlights already include Fresnel. The film only replaces the environment.
        spec = mix(spec, lobes.base.rgb * occ + highlights, lobes.film);
    } else if (lobes.coat.a > 0.0) {
        let nc = normalize(mix(n, geo_n, coat.z));
        let fresnel = 0.04 + 0.96 * pow(1.0 - clamp(dot(nc, v), 0.0, 1.0), 5.0);
        let cover = coat.x * lobes.coat.a * fresnel * scale;
        through = 1.0 - cover;
        spec = spec * through + lobes.coat.rgb * cover * occ;
    }
    return LowLight(light * ((1.0 - refl) * through), spec);
}

// On a two-sided mesh the triangle facing decides which side to light.
// A smooth normal can lean away from the camera at a silhouette.
fn back_of_part(front: vec3<f32>, rel: vec3<f32>, dx: vec3<f32>, dy: vec3<f32>) -> bool {
    let face = cross(dx, dy);
    let toward = select(face, -face, dot(face, -rel) < 0.0);
    return dot(front, toward) < 0.0;
}

// The reduced layout lacks the mesh tangent varying. Recover its frame
// from screen derivatives, as for projected material maps in part_shade.
fn low_map_normal(n: vec3<f32>, normal: vec3<f32>, wdx: vec3<f32>, wdy: vec3<f32>,
                  dx: vec2<f32>, dy: vec2<f32>, distance: f32) -> vec3<f32> {
    let det = dx.x * dy.y - dx.y * dy.x;
    if (abs(det) <= 1e-20) { return n; }
    let u = (wdx * dy.y - wdy * dx.y) * sign(det);
    let v = (wdy * dx.x - wdx * dy.x) * sign(det);
    let t = u - n * dot(n, u);
    let b = v - n * dot(n, v);
    if (min(dot(t, t), dot(b, b)) <= 1e-20) { return n; }
    let tn = mix(vec3<f32>(0.0, 0.0, 1.0), normal, clamp(1.0 - distance * ENV_SPEC_FADE, 0.0, 1.0));
    return normalize(normalize(t) * tn.x - normalize(b) * tn.y + n * tn.z);
}

// The mask follows the same UVs and mip footprint as the material's diffuse map.
fn low_emission(layer: i32, kind: u32, emitted: vec3<f32>, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> vec3<f32> {
    var tint = emitted;
    if (kind == 9u) {
        let row = 5u * u32(layer);
        tint = vec3<f32>(mat_params[row + 2u].w, mat_params[row + 3u].w, mat_params[row + 4u].w);
    }
    if (!any(tint > vec3<f32>(0.0))) { return vec3<f32>(0.0); }
    return tint * textureSampleGrad(mat_emission, low_material_sampler, uv, layer, dx, dy).r;
}

// Opaque fragments keep early depth testing.
fn shade_opaque_low(in: PartOut, use_shadow_map: bool) -> vec4<f32> {
    ENC_OUT = true;
    if (g.perf.y > 0.5) { return vec4<f32>(scene_enc(vec3<f32>(0.02, 0.03, 0.02)), 1.0); }
    let pd = unpack_surface(in);
    let in_world = pd.world;
    let in_normal = pd.normal;
    let in_uv = pd.uv;
    let in_corner = pd.corner;
    let in_emissive_albedo = pd.emissive_albedo;
    let code = u32(pd.extra.x + 0.5);
    let kind = f32(code & 7u);
    let layer = i32(code >> 4u) - 1;
    let mode = u32(pd.extra.w + 0.5);
    let mapped = (code & 8u) != 0u;
    let projected = face_studs(pd.objn, in_corner, pd.size_y, pd.oblique, pd.oblique_uv) * pd.mscale.xy + pd.mscale.zw;
    let mat_uv = select(projected, in_uv, mapped);
    let uv_dx = dpdx(in_uv);
    let uv_dy = dpdy(in_uv);
    let mat_dx = dpdx(mat_uv);
    let mat_dy = dpdy(mat_uv);
    let local_dx = dpdx(in_corner);
    let local_dy = dpdy(in_corner);
    let wdx = dpdx(pd.rel);
    let wdy = dpdy(pd.rel);
    let vertex_tint = sq(pd.vtint.rgb);
    var base = pd.color.rgb * vertex_tint;
    var coat = vec4<f32>(0.0);
    var rough = -1.0;
    var metal = 0.0;
    var weight = 1.0;
    var glow = vec3<f32>(0.0);
    let front_n = normalize(in_normal);
    let from_behind = back_of_part(front_n, pd.rel, wdx, wdy);
    let geo_n = select(front_n, -front_n, from_behind);
    var n = geo_n;
    var is_plastic = mode == 0u && (kind == 2.0 || (kind == 0.0 && layer < 0));
    let cdims_low = textureDimensions(tex);
    let has_cmap_low = cdims_low.x > 1u || cdims_low.y > 1u;
    let cmap_uv_low = select(in_uv, pixelated_uv(in_uv, uv_dx, uv_dy, cdims_low), pd.pixelated && has_cmap_low);
    if (mode != 0u) {
        let sample = low_texel(tex, cmap_uv_low, uv_dx, uv_dy);
        let sdims = textureDimensions(surface_tex);
        var separate = false;
//#if FULL_BINDINGS
        let rdims = textureDimensions(roughness_tex);
        let mdims = textureDimensions(metalness_tex);
        separate = any(rdims > vec2<u32>(1u)) || any(mdims > vec2<u32>(1u));
        if (separate) {
            let ruv = select(select(in_uv, pixelated_uv(in_uv, uv_dx, uv_dy, rdims), pd.pixelated), cmap_uv_low, has_cmap_low);
            let muv = select(select(in_uv, pixelated_uv(in_uv, uv_dx, uv_dy, mdims), pd.pixelated), cmap_uv_low, has_cmap_low);
            rough = low_texel(roughness_tex, ruv, uv_dx, uv_dy).r;
            metal = low_texel(metalness_tex, muv, uv_dx, uv_dy).r;
        }
//#endif
        if (any(sdims > vec2<u32>(1u))) {
            let suv = select(select(in_uv, pixelated_uv(in_uv, uv_dx, uv_dy, sdims), pd.pixelated), cmap_uv_low, has_cmap_low);
            let sa = low_texel(surface_tex, suv, uv_dx, uv_dy);
            if (!separate) {
                rough = sa.b;
                metal = sa.a;
            }
            let mapped = select(mat_normal(sa), sa.rgb * 2.0 - vec3<f32>(1.0), separate);
            // Direct lights and sky irradiance use relief even on matte surfaces.
            var needs_frame = true;
//#if FULL_BINDINGS
            if (in.tan.w != 0.0) {
                needs_frame = false;
                let t = normalize(in.tan.xyz - geo_n * dot(in.tan.xyz, geo_n));
                let fade = clamp(1.0 - length(pd.rel) * ENV_SPEC_FADE, 0.0, 1.0);
                let tn = mix(vec3<f32>(0.0, 0.0, 1.0), mapped, fade);
                n = normalize(t * tn.x - cross(front_n, t) * sign(in.tan.w) * tn.y + geo_n * tn.z);
            }
//#endif
            if (needs_frame) {
                n = low_map_normal(geo_n, mapped, wdx, wdy, uv_dx, uv_dy, length(pd.rel));
            }
        }
        let raw = select(1.055 * pow(sample.rgb, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055),
            12.92 * sample.rgb, sample.rgb <= vec3<f32>(0.0031308));
        let squared = raw * raw;
        let sa_raw = raw * pd.tint.rgb * sqrt(max(in_emissive_albedo, 0.0));
        if (mode == 1u && pd.tint.w > 0.5) {
            let under = sqrt(max(pd.color.rgb, vec3<f32>(0.0))) * pd.vtint.rgb;
            base = sq(mix(under, sa_raw, sample.a));
        } else if (mode == 1u) {
            base = mix(base, squared * in_emissive_albedo * vertex_tint, sample.a);
        } else if (mode == 3u && pd.tint.w > 0.5) {
            base = sa_raw * sa_raw;
        } else if (mode == 5u) {
            base *= squared;
        } else if (mode == 6u) {
            base = sq(raw * mix(vec3<f32>(1.0), pd.tint.rgb, sample.a)) * max(in_emissive_albedo, 0.0);
        } else if (mode == 7u) {
            base = sq(raw * pd.tint.rgb) * max(in_emissive_albedo, 0.0);
        } else {
            base = squared * in_emissive_albedo * vertex_tint;
        }
        if (any(pd.emissive > vec3<f32>(0.0))) {
            let dims = textureDimensions(emissive_tex);
            let euv = select(select(in_uv, pixelated_uv(in_uv, uv_dx, uv_dy, dims), pd.pixelated), cmap_uv_low, has_cmap_low);
            let margin = 0.5 / vec2<f32>(dims);
            let uv = select(euv, clamp(euv, margin, vec2<f32>(1.0) - margin), pd.decal_clamp);
            glow = select(base, squared, mode == 2u) * low_texel(emissive_tex, uv, uv_dx, uv_dy).r * pd.emissive;
        }
    } else if (layer >= 0 && u32(layer) < MAT_PARAM_LAYERS) {
        let kind_params = mat_params[5u * u32(layer) + 1u];
        let shader_type = u32(kind_params.z + 0.5);
        if (shader_type == 0u) {
            is_plastic = kind == 0.0;
        }
        let tiling = mat_params[5u * u32(layer)].w;
        let a = textureSampleGrad(mat_albedo, low_material_sampler,
            mat_uv * tiling, layer, mat_dx * tiling, mat_dy * tiling);
        if (shader_type != 0u) {
            let su = textureSampleGrad(mat_surface, low_material_sampler,
                mat_uv * tiling, layer, mat_dx * tiling, mat_dy * tiling);
            rough = su.b;
            metal = su.a;
            n = low_map_normal(geo_n, mat_normal(su), wdx, wdy, mat_dx, mat_dy, length(pd.rel));
        }
        let tint = select(1.0, a.a, kind_params.w > 0.5 && shader_type != 10u && shader_type != 11u);
        base = sq(mix(vec3<f32>(1.0), sqrt(max(base, vec3<f32>(0.0))), vec3<f32>(tint)) * a.rgb);
        glow = base * low_emission(layer, shader_type, pd.emissive, mat_uv * tiling, mat_dx * tiling, mat_dy * tiling);
    }
    let packed = u32(pd.extra.y + 0.5);
    let faces = (packed >> 1u) & 0x3FFFFu;
    var surface_applied = false;
    if (faces != 0u) {
        let ss = surface_sample(faces, pd.objn, in_corner, local_dx, local_dy);
        if (ss.has_surface) {
            surface_applied = true;
            base *= ss.legacy_albedo;
        }
    }
    // Plastic/SmoothPlastic always modulate albedo by the surface diffuse atlas
    // (sampled at the smooth-face wrap coordinate (0, 0.75) when no stud band is active).
    if (is_plastic && !surface_applied) {
        let t = textureSampleLevel(studs_tex, studs_sampler, vec2<f32>(0.0, 0.75), 0.0);
        base *= sq(vec3<f32>(t.a * 2.0));
    }
    if ((packed & 1u) != 0u) {
        base = placeholder_checker(base, pd.objn, in_corner, pd.size_y, pd.oblique, pd.oblique_uv);
    }
    if (pd.tint.w > 0.5 && pd.look > 0u && pd.look <= SA_LOOK_SLOTS) {
        let row = SA_LOOK_BASE + 4u * (pd.look - 1u);
        let controls = mat_params[row];
        let flags = mat_params[row + 1u];
        let maps = u32(flags.w + 0.5);
        let props = surface_properties(controls, maps, rough, metal);
        rough = props.x;
        metal = props.y;
        weight = flags.x;
        if (g.reflection.w > 0.0) { coat = mat_params[row + 2u]; }
    }
    let fallback = surface_fallback(pd, rough, metal);
    rough = fallback.x;
    metal = fallback.y;
    var ll: LowLight;
    var lobe = vec2<f32>(0.0);
    if (rough >= 0.0 || pd.extra.z > 0.0 || surface_rain(pd, geo_n)) {
        ll = low_surface(pd, base, geo_n, n, rough, metal, weight, 1.0, 1.0 / in.clip.w, use_shadow_map, coat);
    } else {
        lobe = low_lobe(in_world, n);
        ll = low_light(in_world, geo_n, n, lobe.x, lobe.y, use_shadow_map);
    }
    var color = select(base * ll.light + ll.highlight + glow, base * base * NEON_GLOW, kind > 0.5 && kind < 1.5);
    var pp_fog = 0.0;
    if (g.fog.z > 0.5) {
        pp_fog = fog_amount(length(in_world - g.cam_pos.xyz));
        color = apply_fog(color, fog_rgb_at(in_world), pp_fog);
    }
//#if PIXEL_PROBE
    let pp_flags = 2u | select(0u, 32u, kind > 0.5 && kind < 1.5) | select(0u, 64u, mode != 0u) | select(0u, 128u, pp_fog > 0.001) | select(0u, 256u, use_shadow_map);
    pixel_probe_push(in.clip, 2.0, pp_flags, 1.0, base, max(rough, 0.0), n, 0.04, g.low_ambient.rgb, lobe.x, g.low_outdoor.rgb * lobe.x, lobe.y, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), pp_fog, ll.light, ll.highlight, vec3<f32>(0.0), vec3<f32>(0.0), color);
//#endif
    return vec4<f32>(scene_enc(color), 1.0);
}

@fragment
fn fs_part_opaque_low(in: PartOut) -> @location(0) vec4<f32> {
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return shade_opaque_low(in, false);
}

@fragment
fn fs_part_opaque_shadowed(in: PartOut) -> @location(0) vec4<f32> {
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return shade_opaque_low(in, true);
}

// A Decal / Texture on a part the lowest solid-part pipelines draw: lit by
// exactly the light of the face under it (low_light, the same lamp terms),
// so it shows the face's shadow and nothing else. Studio's decal material
// is a technique of the host's own shader group
// (MaterialGenerator::createDecalMaterial → setupTechniquesWithShaderGroup,
// with the shadow-map and SSAO stages bound).
@vertex
fn vs_decal_low(v: PartIn) -> PartOut {
    return part_out(v);
}

fn shade_decal_low(in: PartOut, use_shadow_map: bool) -> vec4<f32> {
    if (g.perf.y > 0.5) { return see_out(vec3<f32>(0.02, 0.03, 0.02), 1.0, 1.0); }
    let pd = unpack_part(in);
    // (as part_shade: an untiled Decal clamps at the image's edges)
    let t_s = part_texel(pd.uv, dpdx(pd.uv), dpdy(pd.uv), pd.decal_clamp);
    let t_raw = sampled_rgb(t_s.rgb);
    let base = t_raw * t_raw * pd.color.rgb * sq(pd.vtint.rgb);
    let alpha = pd.color.a * t_s.a;
    let n = normalize(pd.normal);
    let lobe = low_lobe(pd.world, n);
    let ll = low_light(pd.world, n, n, lobe.x, lobe.y, use_shadow_map);
    var color = base * ll.light + ll.highlight;
    var pp_fog = 0.0;
    if (g.fog.z > 0.5) {
        pp_fog = fog_amount(length(pd.world - g.cam_pos.xyz));
        color = apply_fog(color, fog_rgb_at(pd.world), pp_fog);
    }
//#if PIXEL_PROBE
    let pp_flags = 2u | 64u | select(0u, 128u, pp_fog > 0.001) | select(0u, 256u, use_shadow_map) | select(0u, 512u, alpha < 0.999);
    pixel_probe_push(in.clip, 3.0, pp_flags, alpha, base, 0.5, n, 0.04, g.low_ambient.rgb, lobe.x, g.low_outdoor.rgb * lobe.x, lobe.y, vec3<f32>(0.0), 1.0, vec3<f32>(0.0), pp_fog, ll.light, ll.highlight, vec3<f32>(0.0), vec3<f32>(0.0), color);
//#endif
    return see_out(color, alpha, alpha);
}

@fragment
fn fs_decal_low(in: PartOut) -> @location(0) vec4<f32> {
    return shade_decal_low(in, false);
}

@fragment
fn fs_decal_low_shadowed(in: PartOut) -> @location(0) vec4<f32> {
    return shade_decal_low(in, true);
}

@fragment
fn fs_decal_low_enc(in: PartOut) -> @location(0) vec4<f32> {
    ENC_OUT = true;
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return shade_decal_low(in, false);
}

@fragment
fn fs_decal_low_shadowed_enc(in: PartOut) -> @location(0) vec4<f32> {
    ENC_OUT = true;
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return shade_decal_low(in, true);
}

// Specialisations of part_shade (render.rs spec_source substitutes these
// constants in a separate module; plain consts here, not overrides: a module
// with overrides is translated again for every pipeline made from it): each
// is true by default (the paths taken at run time, as always); a pipeline that
// sets one false is only used for draws the CPU has checked never take that
// path, so the paths left compile to the same maths with fewer registers.
// SPEC_TEXTURED false: every instance has texture mode 0 (extra.w).
const SPEC_TEXTURED: bool = true;
// SPEC_SPECIAL_KINDS false: no glass (3), water (5) or ForceField (6) kind.
const SPEC_SPECIAL_KINDS: bool = true;
// A premultiplied browser blend of ordinary parts (plastic, neon or
// smooth plastic), with no depth writes or debug outputs.
const SPEC_STANDARD_BLEND: bool = false;
// Coverage map with no relief, surface controls, reflectance or studs.
// Keep the actual color and emissive texels, tint, alpha and lighting.
const SPEC_COVERAGE_MAP: bool = false;
// A continuous map derives gradients directly from the interpolated UV.
// The emissive mask can still vary independently of the color and alpha.
const SPEC_SMOOTH_UV: bool = false;
// All resident red texels are one or no instance emits light.
const SPEC_UNIT_EMISSION: bool = false;
// Every instance has gloss disabled and no authored look when false.
// Base light, environment, material maps and rain masks are unchanged.
const SPEC_SURFACE_CONTROLS: bool = true;
// SPEC_DEBUG_VIEWS false: the frame has no debug view (sky_rot.z <= 0.5).
const SPEC_DEBUG_VIEWS: bool = true;
// SPEC_SEE_THROUGH true: every draw is blended over the scene (premultiplied).
const SPEC_SEE_THROUGH: bool = false;
// SOFT_STEP: how much of a pixel shaded here one pixel of the picture is
// (soft_layers.rs: below 1 where one stands for several, whose textures stay as sharp).
const SOFT_STEP: f32 = 1.0;

// The refractive runs are already split by the low three bits of
// the packed material. Keep their texture, layer and finish independent.
override GLASS_COMPOSITE: bool = false;

fn part_shade(in: PartOut) -> vec4<f32> {
    // ROBLOX_EDITOR_PROBE_FLAT: the raster alone (overdraw, depth, MSAA), with no
    // shading: a measurement switch, not a quality level.
    if (g.perf.y > 0.5) {
        let flat_c = vec3<f32>(0.02, 0.03, 0.02);
        return vec4<f32>(select(flat_c, scene_enc(flat_c), ENC_OUT), 1.0);
    }
    let pd = unpack_surface(in);
    let in_world = pd.world;
    let in_normal = pd.normal;
    let in_uv = pd.uv;
    let in_corner = pd.corner;
    let in_oblique = pd.oblique;
    let in_emissive_albedo = pd.emissive_albedo;
    // extra.x: shading kind (0..7), + 8 mesh-UV mapping, + 16 × (layer + 1).
    let code = u32(pd.extra.x + 0.5);
    let kind = select(f32(code & 7u), 3.0, GLASS_COMPOSITE);
    let layer = i32(code >> 4u) - 1;
    let is_glass = SPEC_SPECIAL_KINDS && kind == 3.0;
    // The mesh's own tangent frame (vertex.rs tangents, as MikkTSpace
    // bakes): U's direction and, by the handedness, V's, in world space.
    // Without one (w 0, a box face, or a build without the varying) the
    // normal-map blocks below take the frame from the screen derivatives.
    var mesh_t = vec3<f32>(0.0);
    var mesh_b = vec3<f32>(0.0);
//#if FULL_BINDINGS
    if (in.tan.w != 0.0 && dot(in.tan.xyz, in.tan.xyz) > 1e-12) {
        mesh_t = normalize(in.tan.xyz);
        mesh_b = cross(normalize(in_normal), mesh_t) * sign(in.tan.w);
    }
//#endif
    let has_mesh_t = dot(mesh_t, mesh_t) > 0.0;
    // Studio only uses the LQ material variant at low quality levels. At
    // high detail it uses the HQ one in both LightingStyles, with or without
    // PrioritizeLightingQuality (measured in 0.751).
    // GlassTransparentFS keeps the normal and roughness maps in Soft lighting.
    let material_lq = layer >= 0 && !is_glass && spec_pred(2u, g.perf.x < 1.5)
        && !spec_pred(32u, g.env_spec.z > 0.5) && spec_pred(16u, g.sun_color.w > 0.5);
    // Material map coordinate and its screen gradients (taken here, in
    // uniform control flow): the mesh's UVs, or the box face in studs.
    var muv = face_studs(pd.objn, in_corner, pd.size_y, in_oblique, pd.oblique_uv) * pd.mscale.xy + pd.mscale.zw;
    if ((code & 8u) != 0u) {
        muv = in_uv;
    }
    let mdx = SOFT_STEP * dpdx(muv);
    let mdy = SOFT_STEP * dpdy(muv);
    let wdx = SOFT_STEP * dpdx(pd.rel);
    let wdy = SOFT_STEP * dpdy(pd.rel);
    let udx = SOFT_STEP * dpdx(in_uv);
    let udy = SOFT_STEP * dpdy(in_uv);
    let ddx = SOFT_STEP * dpdx(in_corner);
    let ddy = SOFT_STEP * dpdy(in_corner);
    let front_n = normalize(in_normal);
    let from_behind = back_of_part(front_n, pd.rel, wdx, wdy);
    let geo_n = select(front_n, -front_n, from_behind);
    var n = geo_n;
    let vtint = sq(pd.vtint.rgb);
    var base = pd.color.rgb * vtint;
    var alpha = pd.color.a;
    // Studio's opaque pass ignores VARYING2.w and texel alpha (MeshPart
    // TextureID, SpecialMesh TextureId: transparent texels draw their RGB);
    // once scene.rs selects the translucent pass both multiply alpha
    // (2026-11-13 Studio quads, docs/MECHANICS.md "Lighting model").
    let translucent = alpha < 0.999;
    if (translucent) {
        alpha = alpha * pd.vtint.a;
    }
    // Textures: 1 = over the part colour (mesh textures, clothing), 2 =
    // decal (its own alpha, tinted by Color3). Studio squares the raw texel
    // (× Color3) like every colour (DefaultUnifiedFlatOpaqueFS,
    // SurfaceAppearanceFS: (texture × VARYING2)²); the texture is stored
    // sRGB here (shared with GUI pipelines), so the sample is re-encoded to
    // its byte value, then squared. The part colour is squared already.
    // An untiled Decal clamps at the image's edges (a skinned mesh's
    // projection and a SpecialMesh's own UVs reach past them: skin.rs
    // decal_base, scene.rs file_mesh_child); Textures repeat.
    let mode = select(select(0u, u32(pd.extra.w + 0.5), SPEC_TEXTURED), 4u, SPEC_COVERAGE_MAP);
    let cdims = textureDimensions(tex);
    let has_cmap = cdims.x > 1u || cdims.y > 1u;
    // Pixelated surfaces snap all maps to the ColorMap texel grid when a
    // ColorMap is present; without one, each map falls back to snapping to its
    // own dimensions (estimate).
    let sa_uv = select(in_uv, pixelated_uv(in_uv, udx, udy, cdims), pd.pixelated && has_cmap);
    var t_raw = vec3<f32>(1.0);
    var t = vec4<f32>(1.0);
    var s_em = 1.0;
    var t_s: vec4<f32>;
    if (SPEC_SMOOTH_UV) {
        t_s = textureSample(tex, tex_sampler, pd.uv);
        if (!SPEC_UNIT_EMISSION) {
            s_em = textureSample(emissive_tex, tex_sampler, pd.uv).r;
        }
    } else if (mode != 0u) {
        t_s = part_texel(sa_uv, udx, udy, SPEC_TEXTURED && pd.decal_clamp);
    }
    if (mode != 0u) {
        t_raw = sampled_rgb(t_s.rgb);
        t = vec4<f32>(t_raw * t_raw, t_s.a);
    }
    if (SPEC_SPECIAL_KINDS && kind == 6.0) {
        if (alpha > 1.5) {
            discard;
        }
        // DefaultUnifiedForcefieldFS: the texture encodes pulse phase in
        // red (not albedo), with a minimum 5% rim coverage. No lighting.
        let view = normalize(g.cam_pos.xyz - in_world);
        let rim = 1.0 - clamp(2.0 * abs(dot(n, view)), 0.0, 1.0);
        let phase = abs(cos(0.3 * g.cam_pos.w) * cos(g.cam_pos.w));
        // Texture samplers decode sRGB; the pulse uses the original byte.
        let red = t_raw.r;
        let pulse = select(0.0, (1.0 - clamp(13.0 * abs(red - phase), 0.0, 1.0)) * t.a, mode != 0u && red > 0.0);
        let edge = max(rim, pulse);
        let cover = alpha * max(mix(pulse, 1.0, edge) * edge, 0.05);
        let fog = fog_amount(length(in_world - g.cam_pos.xyz));
        return see_out(apply_fog(base, fog_rgb_at(in_world), fog), cover, cover * (1.0 - fog));
    }
    // A SurfaceAppearance (Studio's SurfaceAppearanceFS): its Color
    // multiplies the raw texel (VARYING7, a per-instance constant), the
    // vertex colour only the part colour (VARYING2); every AlphaMode mixes
    // before squaring. Overlay: mix(VARYING2, texel x Color, a); Transparency:
    // texel x Color, alpha x a; TintMask: mix(texel, texel x Color, a);
    // Opaque: texel x Color, a taken as 1 (Creator docs).
    let surface = pd.tint.w > 0.5;
    let sa_raw = t_raw * pd.tint.rgb * sqrt(max(in_emissive_albedo, 0.0));
    if (mode == 1u && surface) {
        let under = sqrt(max(pd.color.rgb, vec3<f32>(0.0))) * pd.vtint.rgb;
        let raw = mix(under, sa_raw, t.a);
        base = raw * raw;
    } else if (mode == 1u) {
        base = mix(base, t.rgb * in_emissive_albedo * vtint, t.a);
    } else if (mode == 6u) {
        let raw = t_raw * mix(vec3<f32>(1.0), pd.tint.rgb, t.a) * sqrt(max(in_emissive_albedo, 0.0));
        base = raw * raw;
    } else if (mode == 7u) {
        base = sa_raw * sa_raw;
    } else if (mode == 2u) {
        base = t.rgb * base;
        alpha = alpha * t.a;
    } else if (mode == 3u && surface) {
        // SurfaceAppearance AlphaMode=Opaque: tints ColorMap by SurfaceAppearance.Color
        // and ignores texel alpha even when the part itself is translucent.
        base = sa_raw * sa_raw;
    } else if (mode == 3u) {
        base = t.rgb * in_emissive_albedo * vtint;
        if (translucent) { alpha = alpha * t.a; }
    } else if (mode == 5u) {
        base = t.rgb * pd.color.rgb * vtint;
        if (translucent) { alpha = alpha * t.a; }
    } else if (mode == 4u) {
        // Transparency maps contribute coverage even on opaque parts.
        // Only translucent parts also take vertex alpha (applied above).
        base = select(t.rgb * in_emissive_albedo * vtint, sa_raw * sa_raw, surface);
        alpha = alpha * t.a;
    }
//#if HISTORY_BINDINGS
    // This blend uses reversed Z and does not write depth. Texture gradients
    // have already been evaluated. A single-sample opaque snapshot can only
    // reject a pixel strictly behind it, even if glass later added occluders.
    if (SPEC_STANDARD_BLEND && SPEC_COVERAGE_MAP && g.bloom.w != 0.0) {
        var opaque = textureLoad(glass_depth, vec2<i32>(in.clip.xy), 0).x;
        // R16Float can round up. The preceding half is a lower bound for
        // the original depth, including at powers of two and subnormals.
        if (g.bloom.w < 0.0 && opaque > 0.0) {
            let bits = pack2x16float(vec2<f32>(opaque, 0.0));
            opaque = unpack2x16float(bits - min(bits, 1u)).x;
        }
        if (in.clip.z < opaque) { return vec4<f32>(0.0); }
    }
//#endif
    // Once color, vertex and map alpha have been combined, an ordinary
    // blend with zero coverage contributes exactly transparent black.
    if (SPEC_STANDARD_BLEND && alpha == 0.0) {
        return vec4<f32>(0.0);
    }
    // Less than half a step of the scene's ten bits: blending gives back
    // what was there, so none of the light below is worked out.
    if (SPEC_SEE_THROUGH && alpha < 0.5 / 1024.0) {
        discard;
    }
    // Low and automatic Medium skip detail layers. Glass, water and
    // ViewportFrames keep their own paths.
    // The browser already checked every kind in this blend. This lets a
    // low or medium program omit the unreachable high-detail lighting path.
    let supports_detail = SPEC_STANDARD_BLEND || kind < 2.5;
    let low_part = spec_pred(1u, g.perf.x < 0.5) && supports_detail && pd.extra.z == 0.0 && !spec_pred(8u, g.lamp1.w > 1.5);
    let cheap_material = low_part || (spec_pred(4u, g.perf.w > 0.5) && spec_pred(2u, g.perf.x < 1.5) && supports_detail && pd.extra.z == 0.0 && !spec_pred(8u, g.lamp1.w > 1.5));
    // extra.y: placeholder (bit 0) and the six surfaces above it.
    // Material maps (Studio's part shader): colour × part colour, squared;
    // the normal map (OpenGL convention, X right, Y up the image) bends the
    // normal in the face's tangent frame.
    // The material's roughness / metalness (SpecularMap .y / .x in Studio's
    // Tiled FS); -1 = the flat parts' per-material value (env_spec.y).
    var mat_rough = -1.0;
    var mat_metal = 0.0;
    // Decals can also carry a packed normal/roughness/metalness map.
    var sa_nz = 1.0;
    if (!SPEC_COVERAGE_MAP && mode != 0u) {
        let sdims = textureDimensions(surface_tex);
        var separate = false;
//#if FULL_BINDINGS
        let rdims = textureDimensions(roughness_tex);
        let mdims = textureDimensions(metalness_tex);
        separate = any(rdims > vec2<u32>(1u)) || any(mdims > vec2<u32>(1u));
        if (separate) {
            let ruv = select(select(in_uv, pixelated_uv(in_uv, udx, udy, rdims), pd.pixelated), sa_uv, has_cmap);
            let muv_pbr = select(select(in_uv, pixelated_uv(in_uv, udx, udy, mdims), pd.pixelated), sa_uv, has_cmap);
            mat_rough = textureSampleGrad(roughness_tex, tex_sampler, ruv, udx, udy).r;
            mat_metal = textureSampleGrad(metalness_tex, tex_sampler, muv_pbr, udx, udy).r;
        }
//#endif
        if (any(sdims > vec2<u32>(1u))) {
            let suv = select(select(in_uv, pixelated_uv(in_uv, udx, udy, sdims), pd.pixelated), sa_uv, has_cmap);
            let margin = 0.5 / vec2<f32>(sdims);
            let uv = select(suv, clamp(suv, margin, vec2<f32>(1.0) - margin), pd.decal_clamp);
            let sa = textureSampleGrad(surface_tex, tex_sampler, uv, udx, udy);
            if (!separate) {
                mat_rough = sa.b;
                mat_metal = sa.a;
            }
            let mapped = select(mat_normal(sa), sa.rgb * 2.0 - vec3<f32>(1.0), separate);
            sa_nz = mapped.z;
            let det = udx.x * udy.y - udx.y * udy.x;
            if (has_mesh_t || abs(det) > 1e-10) {
                let inv_det = 1.0 / select(det, 1.0, has_mesh_t);
                let tangent = select((wdx * udy.y - wdy * udx.y) * inv_det, mesh_t, has_mesh_t);
                let bitangent = select((wdy * udx.x - wdx * udy.x) * inv_det, mesh_b, has_mesh_t);
                let fade = clamp(1.0 - length(pd.rel) * ENV_SPEC_FADE, 0.0, 1.0);
                let tn = mix(vec3<f32>(0.0, 0.0, 1.0), mapped, fade);
                let tt = normalize(tangent - n * dot(n, tangent));
                let bb = normalize(bitangent - n * dot(n, bitangent));
                let nv = tt * tn.x - bb * tn.y + n * tn.z;
                let nlen = length(nv);
                if (nlen > 1e-6) {
                    n = nv / nlen;
                }
            }
        }
    }
    // SurfaceAppearance surface controls, coat and occlusion
    // (surface_look.rs; Roblox devforum 5027583): Roughness / Metalness
    // where the map is absent, the scales on the maps. Occlusion darkens
    // indirect light, micro-occlusion from the normal
    // map all light (high up); both fade out with distance like the normal
    // map. Keep the scalar controls even at the lowest tier.
    var look0 = vec4<f32>(0.0);
    var look1 = vec4<f32>(1.0, 0.0, 0.0, 0.0);
    var look2 = vec4<f32>(0.0);
    var look3 = vec4<f32>(1.0);
    var occ_i = 1.0;
    var occ_d = 1.0;
    let look_on = SPEC_SURFACE_CONTROLS && pd.tint.w > 0.5 && pd.look > 0u && pd.look <= SA_LOOK_SLOTS;
    if (look_on) {
        let row = SA_LOOK_BASE + 4u * (pd.look - 1u);
        look0 = mat_params[row];
        look1 = mat_params[row + 1u];
        look2 = mat_params[row + 2u];
        look3 = mat_params[row + 3u];
        let maps = u32(look1.w + 0.5);
        let props = surface_properties(look0, maps, mat_rough, mat_metal);
        mat_rough = props.x;
        mat_metal = props.y;
        let occ_fade = clamp(1.0 - length(g.cam_pos.xyz - in_world) * ENV_SPEC_FADE, 0.0, 1.0);
        // (the occlusion map is the mask texture's green, once the
        // composite with it is bound: the 1×1 "no emission" one means not
        // yet, read as unoccluded)
        if ((maps & 8u) != 0u && look1.y > 0.0 && mode != 0u && any(textureDimensions(emissive_tex) > vec2<u32>(1u))) {
            // When the two masks run along different axes, green may be
            // stored transposed. Blue is constant through every mip.
            let field = textureSampleGrad(emissive_tex, tex_sampler, in_uv, udx, udy).gb;
            var o = field.x;
            if (field.y != 0.0) {
                o = textureSampleGrad(emissive_tex, tex_sampler, in_uv.yx, udx.yx, udy.yx).g;
            }
            occ_i = mix(1.0, clamp(1.0 - (1.0 - o) * look1.y, 0.0, 1.0), occ_fade);
        }
        if (look1.z > 0.0 && !spec_pred(2u, g.perf.x < 1.5)) {
            let m = mix(1.0, pow(clamp(sa_nz, 0.0, 1.0), look1.z), occ_fade);
            occ_i = occ_i * m;
            occ_d = m;
        }
    }
    var material_emission = vec3<f32>(0.0);
    // What a SurfaceAppearance's coat lets through (all, without one).
    var coat_through = vec3<f32>(1.0);
    var is_plastic = mode == 0u && (kind == 2.0 || (kind == 0.0 && layer < 0));
    // Treat a pending glass map as an unmarked texel. The stock glass
    // textures carry near-zero alpha except at surface imperfections.
    var glass_alpha = clamp(2.0 * alpha - 1.0, 0.0, 1.0);
    var glass_scene_alpha = -1.0;
    if (mode == 0u && layer >= 0) {
        // Studio's part shaders (Studio measurements "Part materials").
        var mp0 = vec4<f32>(-1.0, 0.0, 0.0, 1.0);
        var mp1 = vec4<f32>(0.0);
        var mf = vec4<f32>(1.0, 1.0, 1.0, 0.0);
        var mc = vec4<f32>(0.0);
        var ms = vec4<f32>(1.0, 1.0, 1.0, 0.0);
        if (u32(layer) < MAT_PARAM_LAYERS) {
            mp0 = mat_params[5u * u32(layer)];
            mp1 = mat_params[5u * u32(layer) + 1u];
            mf = mat_params[5u * u32(layer) + 2u];
            mc = mat_params[5u * u32(layer) + 3u];
            ms = mat_params[5u * u32(layer) + 4u];
            if (kind == 0.0 && u32(mp1.z + 0.5) == 0u) {
                is_plastic = true;
            }
        }
        if (cheap_material) {
            let st = u32(mp1.z + 0.5);
            if (st != 0u) {
                // One packed surface tap alongside the colour, without the
                // detail, detiling or tangent frame of the full material.
                let a = textureSampleGrad(mat_albedo, studs_sampler, muv * mp0.w, layer, mdx, mdy);
                let su = textureSampleGrad(mat_surface, studs_sampler, muv * mp0.w, layer, mdx, mdy);
                mat_rough = su.b;
                mat_metal = su.a;
                material_emission = low_emission(layer, st, pd.emissive, muv * mp0.w, mdx * mp0.w, mdy * mp0.w);
                let tint = select(1.0, a.a, mp1.w > 0.5 && st != 10u && st != 11u);
                base = sq(mix(vec3<f32>(1.0), sqrt(max(base, vec3<f32>(0.0))), vec3<f32>(tint)) * a.rgb);
            }
        } else if (u32(mp1.z + 0.5) == 0u) {
            // Detail-only material (Plastic): keep base colour and flat plastic
            // roughness, perturbing only the surface normal by normalDetailScale.
            // Studio fades the detail normal to 0 as Transparency or Reflectance
            // reaches 0.5: clamp(alpha - 0.5, 0, 1) * clamp(1 - 2 * refl, 0, 1).
            let depth = 1.0 / in.clip.w;
            let relief_fade = clamp(1.0 - depth * ENV_SPEC_FADE, 0.0, 1.0);
            let plastic_fade = clamp(2.0 * alpha - 1.0, 0.0, 1.0) * clamp(1.0 - 2.0 * pd.extra.z, 0.0, 1.0);
            if (mp0.z != 0.0 && relief_fade > 0.0 && plastic_fade > 0.0) {
                let dk = mp0.w * mp0.y;
                let dn = textureSampleGrad(mat_surface, studs_sampler, muv * dk, layer, mdx * dk, mdy * dk);
                let xy = (dn.rg * 2.0 - vec2<f32>(1.0)) * (mp0.z * relief_fade * plastic_fade);
                let det = mdx.x * mdy.y - mdx.y * mdy.x;
                if (abs(det) > 1e-20) {
                    let t = (wdx * mdy.y - wdy * mdx.y) / det;
                    let b = (wdy * mdx.x - wdx * mdy.x) / det;
                    let tt = normalize(t - n * dot(n, t));
                    let bb = normalize(b - n * dot(n, b));
                    n = normalize(tt * xy.x - bb * xy.y + n);
                }
            }
        } else {
        let shader_type = u32(mp1.z + 0.5);
        let depth = 1.0 / in.clip.w;
        let fades = clamp(vec2<f32>(1.0) - depth * vec2<f32>(1.0 / MATERIAL_DIFFUSE_FADE_DEPTH, ENV_SPEC_FADE), vec2<f32>(0.0), vec2<f32>(1.0));
        var a: vec4<f32>;
        var su: vec4<f32>;
        var nm: vec3<f32>;
        var duv = muv;
        var dk = 1.0;
        if (mp1.y > 0.5) {
            // DefaultUnifiedDetiledFS: two copies of the maps, moved by
            // sin((3, 7) × i) for the noise level i and i + 1, mixed by its
            // fraction (the uv's own gradients for both).
            let k = detile_noise(muv * mp1.x) * DETILE_LEVELS;
            let f = fract(k);
            let i = floor(k);
            let ua = muv + sin(vec2<f32>(3.0, 7.0) * i);
            let ub = muv + sin(vec2<f32>(3.0, 7.0) * (i + 1.0));
            a = mix(textureSampleGrad(mat_albedo, studs_sampler, ua, layer, mdx, mdy),
                textureSampleGrad(mat_albedo, studs_sampler, ub, layer, mdx, mdy), f);
            let sa = textureSampleGrad(mat_surface, studs_sampler, ua, layer, mdx, mdy);
            let sb = textureSampleGrad(mat_surface, studs_sampler, ub, layer, mdx, mdy);
            su = mix(sa, sb, f);
            nm = mix(mat_normal(sa), mat_normal(sb), f);
            if (any(pd.emissive > vec3<f32>(0.0))) {
                let ea = textureSampleGrad(mat_emission, studs_sampler, ua, layer, mdx, mdy).r;
                let eb = textureSampleGrad(mat_emission, studs_sampler, ub, layer, mdx, mdy).r;
                material_emission = mix(ea, eb, f) * pd.emissive;
            }
        } else if (shader_type == 6u) {
            // DefaultUnifiedWangFS: atlas coordinates, gradients of the
            // unsplit uv. Detail normal still uses the original tiled uv.
            duv = muv * mp0.w;
            dk = mp0.w;
            let atlas = wang_uv(duv);
            a = textureSampleGrad(mat_albedo, studs_sampler, atlas, layer, mdx * dk, mdy * dk);
            su = textureSampleGrad(mat_surface, studs_sampler, atlas, layer, mdx * dk, mdy * dk);
            nm = mat_normal(su);
        } else {
            // DefaultUnifiedTiledFS: uv × textureTiling.
            duv = muv * mp0.w;
            dk = mp0.w;
            a = textureSampleGrad(mat_albedo, studs_sampler, duv, layer, mdx * dk, mdy * dk);
            su = textureSampleGrad(mat_surface, studs_sampler, duv, layer, mdx * dk, mdy * dk);
            // HideDiffuse/HideAll use the material's cutoff.
            if (shader_type == 7u || shader_type == 8u) {
                let dx = mdx * dk;
                let dy = mdy * dk;
                let far = textureSampleGrad(mat_albedo, studs_sampler, duv * mf.x, layer, dx * mf.x, dy * mf.x);
                let near = textureSampleGrad(mat_albedo, studs_sampler, duv, layer, dx, dy);
                a = mix(far, near, clamp((fades.x - mc.x) * ms.x, 0.0, 1.0));
            }
            if (shader_type == 10u || shader_type == 11u) {
                // GlassTransparentFS samples the normal at the original UV.
                // Only the specular map switches to the far repeat.
                if (mf.z != 1.0) {
                    let far = textureSampleGrad(mat_surface, studs_sampler, duv * mf.z, layer, mdx * dk * mf.z, mdy * dk * mf.z);
                    su.b = mix(far.b, su.b, clamp((fades.y - mc.z) * ms.z, 0.0, 1.0));
                }
            } else if (shader_type == 8u) {
                let sn = textureSampleGrad(mat_surface, studs_sampler, duv * mf.y, layer, mdx * dk * mf.y, mdy * dk * mf.y);
                let ss = textureSampleGrad(mat_surface, studs_sampler, duv * mf.z, layer, mdx * dk * mf.z, mdy * dk * mf.z);
                su = vec4<f32>(mix(sn.rg, su.rg, clamp((fades.y - mc.y) * ms.y, 0.0, 1.0)), mix(ss.ba, su.ba, clamp((fades.y - mc.z) * ms.z, 0.0, 1.0)));
            }
            nm = mat_normal(su);
        }
        mat_rough = su.b;
        mat_metal = su.a;
        if (shader_type == 10u || shader_type == 11u) {
            glass_alpha = clamp(2.0 * alpha - 1.0 + a.a, 0.0, 1.0);
        }
        // Built-in repetition-suppression shaders use diffuse alpha as a
        // Color3 mask, in Studio's pre-square colour space.
        // GlassFS multiplies Color3 directly; diffuse alpha only controls coverage.
        let tint = select(1.0, a.a, mp1.w > 0.5 && shader_type != 10u && shader_type != 11u);
        base = sq(mix(vec3<f32>(1.0), sqrt(max(base, vec3<f32>(0.0))), vec3<f32>(tint)) * a.rgb);
        if (shader_type == 9u) {
            let mask = textureSampleGrad(mat_emission, studs_sampler, duv, layer, mdx * dk, mdy * dk).r;
            material_emission = vec3<f32>(mf.w, mc.w, ms.w) * mask;
        } else if (mp1.y <= 0.5 && any(pd.emissive > vec3<f32>(0.0))) {
            material_emission = textureSampleGrad(mat_emission, studs_sampler, duv, layer, mdx * dk, mdy * dk).r * pd.emissive;
        }
        var xy = nm.xy;
        let z = nm.z * select(1.0, 10.0, shader_type == 10u || shader_type == 11u);
        // The detail normal (the material's second pack) at normalDetailTiling
        // × the main repeat: its xy × normalDetailScale added (z kept).
        if (mp0.x >= 0.0 && mp0.z != 0.0) {
            let t = mp0.y * dk;
            let dn = textureSampleGrad(mat_surface, studs_sampler, duv * mp0.y, i32(mp0.x), mdx * t, mdy * t);
            xy += (dn.rg * 2.0 - vec2<f32>(1.0)) * mp0.z;
        }
        // Relief fades out with distance (CB0[28].y, as the reflections).
        xy *= fades.y;
        // Invert the UV derivatives to recover the authored tangent frame.
        // The cross-product cotangent shortcut changes handedness with the
        // screen-space derivatives (WebGPU Y points down), reversing relief.
        // Studio WangVS supplies a rotated object tangent; WangFS uses
        // T * normal.x + cross(N, T) * normal.y + N * normal.z.
        let det = mdx.x * mdy.y - mdx.y * mdy.x;
        // (the mesh's frame only when the material follows its UVs)
        let mesh_uv_t = has_mesh_t && (code & 8u) != 0u;
        if (mesh_uv_t || abs(det) > 1e-20) {
            let t = select((wdx * mdy.y - wdy * mdx.y) / det, mesh_t, mesh_uv_t);
            let b = select((wdy * mdx.x - wdx * mdy.x) / det, mesh_b, mesh_uv_t);
            let tt = normalize(t - n * dot(n, t));
            let bb = normalize(b - n * dot(n, b));
            if (is_glass) {
                // Studio flips both N and T on back faces, then constructs
                // the bitangent from those axes, even for mirrored UVs.
                let tangent = select(tt, -tt, from_behind);
                n = normalize(tangent * xy.x + cross(n, tangent) * xy.y + n * z);
            } else {
                n = normalize(tt * xy.x - bb * xy.y + n * z);
            }
        }
        }
    }
    let packed = select(u32(pd.extra.y + 0.5), 0u, SPEC_COVERAGE_MAP);
    // The six faces' surfaces (18 bits; bit 19 is CastShadow, vs_shadow's).
    let faces = (packed >> 1u) & 0x3FFFFu;
    var surface_applied = false;
    if (faces != 0u) {
        let ss = surface_sample(faces, pd.objn, in_corner, ddx, ddy);
        if (ss.has_surface) {
            surface_applied = true;
            if (low_part || cheap_material) {
                base *= ss.legacy_albedo;
            } else {
                base *= ss.albedo;
                let stud_depth = 1.0 / in.clip.w;
                let stud_fade = clamp(1.0 - stud_depth * ENV_SPEC_FADE, 0.0, 1.0);
                let sdet = ss.gx.x * ss.gy.y - ss.gx.y * ss.gy.x;
                if (stud_fade > 0.0 && abs(sdet) > 1e-20) {
                    let st = (wdx * ss.gy.y - wdy * ss.gx.y) / sdet;
                    let sb = (wdy * ss.gx.x - wdx * ss.gy.x) / sdet;
                    let stt = normalize(st - n * dot(n, st));
                    let sbb = normalize(sb - n * dot(n, sb));
                    let sxy = ss.normal_xy * stud_fade;
                    let sz = sqrt(max(1.0 - dot(sxy, sxy), 0.0001));
                    n = normalize(stt * sxy.x - sbb * sxy.y + n * sz);
                }
            }
        }
    }
    // Plastic/SmoothPlastic always modulate albedo by the surface diffuse atlas
    // (sampled at the smooth-face wrap coordinate (0, 0.75) when no stud band is active).
    if (is_plastic && !surface_applied) {
        let t = textureSampleLevel(studs_tex, studs_sampler, vec2<f32>(0.0, 0.75), 0.0);
        let neutral = select(t.r, t.a, low_part || cheap_material);
        base *= sq(vec3<f32>(neutral * 2.0));
    }
    // Mesh placeholder: Studio's 4×4-stud checkerboard box.
    if ((packed & 1u) == 1u) {
        base = placeholder_checker(base, pd.objn, in_corner, pd.size_y, in_oblique, pd.oblique_uv);
    }
    // Keep the same energy split and sun highlight across the quality
    // boundary for mapped surfaces, scalar controls and Reflectance.
    let fallback = select(surface_fallback(pd, mat_rough, mat_metal), vec2<f32>(-1.0, 0.0), SPEC_COVERAGE_MAP);
    mat_rough = fallback.x;
    mat_metal = fallback.y;
    let specular_part = !SPEC_COVERAGE_MAP && (mat_rough >= 0.0 || pd.extra.z > 0.0 || surface_rain(pd, geo_n));
    if (low_part && !specular_part) {
        return part_shade_low(in, false, base, alpha, kind, udx, udy);
    }
    if (spec_pred(8u, g.lamp1.w > 1.5)) {
        // A ViewportFrame (vf_render.rs): Ambient² + LightColor² × N·L
        // toward -LightDirection (ambient, sun_color, sun_dir here, squared
        // already), clamped to 1, times the surface colour² (Studio 0.747,
        // checks/viewport-frame-render/studio); no shadows, sky, fog or
        // local lights. The blit takes the square root.
        let lit = min(g.ambient.rgb + g.sun_color.rgb * max(dot(n, normalize(g.sun_dir.xyz)), 0.0), vec3<f32>(1.0));
        var vf_em = vec3<f32>(0.0);
        if ((mode == 1u || mode >= 3u) && any(pd.emissive > vec3<f32>(0.0))) {
            let euv = select(select(in_uv, pixelated_uv(in_uv, udx, udy, textureDimensions(emissive_tex)), pd.pixelated), sa_uv, has_cmap);
            vf_em = textureSampleGrad(emissive_tex, tex_sampler, euv, udx, udy).r * pd.emissive;
        }
        return see_out((lit + vf_em) * base, alpha, alpha);
    }
    var c: vec3<f32>;
//#if PIXEL_PROBE
    var pp_flags: u32 = select(0u, 64u, mode != 0u) | select(0u, 512u, alpha < 0.999);
    var pp_albedo = base;
    var pp_rough = 0.5;
    var pp_f0 = 0.04;
    var pp_ambient = vec3<f32>(0.0);
    var pp_sv = 1.0;
    var pp_outdoor = vec3<f32>(0.0);
    var pp_lgy = 1.0;
    var pp_env_diff = vec3<f32>(0.0);
    var pp_shadow = 1.0;
    var pp_env_spec = vec3<f32>(0.0);
    var pp_sun_diff = vec3<f32>(0.0);
    var pp_sun_spec = vec3<f32>(0.0);
    var pp_local_diff = vec3<f32>(0.0);
    var pp_local_spec = vec3<f32>(0.0);
    var pp_fog = 0.0;
//#endif
    if (SPEC_SPECIAL_KINDS && kind > 4.5 && kind < 5.5) {
        // Terrain water (round 21, Studio's SmoothWater FS LQ): WaterColor
        // lit by ambient and the shadowed sun (no N·L), mixed with the sky's
        // reflection by (clamp(0.78 − 2.5|N·V|) + 0.3) × WaterReflectance;
        // WaterTransparency is how much of what's behind shows (the HQ
        // shader's depth blend). From below, the surface is the lit colour.
        // emissive.x = WaterReflectance, emissive.y = WaterTransparency.
        let up = normalize(in_normal);
        let below = dot(up, g.cam_pos.xyz - in_world) < 0.0;
        if (under_water() && (!below || up.y < WATER_INSIDE_MIN_UP)) {
            discard;
        }
        let vd = normalize(in_world - g.cam_pos.xyz);
        let shadow = sun_shadow(in_world, up);
        let lit = base * (g.ambient.rgb + g.outdoor.rgb * light_grid(in_world, up) * sky_gain()
            + g.sun_color.rgb * g.sun_dir.w * shadow * WATER_SUN);
        let fres = clamp((clamp(0.78 - 2.5 * abs(dot(n, vd)), 0.0, 1.0) + 0.3) * pd.emissive.x, 0.0, 1.0);
        if (below) {
            c = lit;
            alpha = WATER_BELOW_ALPHA;
        } else {
            c = lit;
            if (fres != 0.0) {
                c = mix(lit, water_environment(reflect(vd, n), vec3<f32>(1.0)), fres);
            }
            alpha = clamp(1.0 - pd.emissive.y * (1.0 - fres), 0.0, 1.0);
        }
        if (g.fog.z > 0.5) {
            let d = length(in_world - g.cam_pos.xyz);
            let f = fog_amount(d);
            c = apply_fog(c, fog_rgb_at(in_world), f);
        }
        return see_out(c, alpha, alpha);
    } else if (kind > 0.5 && kind < 1.5) {
        // Neon glows at its own colour, unlit (and blooms). See-through
        // Neon blends the same radiance (neon_over_scene below).
        c = base * base * NEON_GLOW;
//#if PIXEL_PROBE
        pp_flags |= 32u | 1024u;
//#endif
    } else if (spec_pred(2u, g.perf.x < 1.5) && supports_detail && specular_part) {
        let lit = low_surface(pd, base, geo_n, n, mat_rough, mat_metal, look1.x, occ_i, 1.0 / in.clip.w, true, look2);
        c = base * lit.light + lit.highlight;
//#if PIXEL_PROBE
        pp_flags |= 2u;
        pp_rough = mat_rough;
        pp_sun_diff = lit.light;
        pp_sun_spec = lit.highlight;
//#endif
    } else if (spec_pred(2u, g.perf.x < 1.5) && supports_detail) {
        // Performance > Shading detail "Medium": the same diffuse light as
        // High (sun shadow, sky light grid, ambient), without the
        // environment BRDF, sky reflections or sun highlight.
        // Glass (kind == 3) stays on the refraction/composite branch below
        // because the glass pipeline uses blend: None.
        let l = normalize(g.sun_dir.xyz);
        let ndl = max(dot(n, l), 0.0);
        let lg = light_grid_channels(in_world, geo_n);
        let sv = lg.x;
        let shadow = sun_visibility_with_voxel(in_world, in_world, lg.y) * sun_cover();
        let med_env = env_cube(n, sv);
        let med_voxel_sun = spec_pred(16u, g.sun_color.w > 0.5) && !spec_pred(32u, g.env_spec.z > 0.5);
        let med_sun = g.sun_color.rgb * g.sun_dir.w * ndl * shadow * sun_cover()
            + select(vec3<f32>(0.0), g.lamp1.rgb * clamp(-dot(n, l) * shadow, 0.0, 1.0), med_voxel_sun);
        let med_out = g.outdoor.rgb * sv * sky_gain();
        var med_loc = vec3<f32>(0.0);
        c = base * (g.ambient.rgb * occ_i + med_out * occ_i + med_env * occ_i + med_sun);
        if (spec_pred(4u, g.perf.w > 0.5)) {
            med_loc = grid_lamps(in_world, geo_n, n);
            c += base * med_loc;
        }
//#if PIXEL_PROBE
        pp_flags |= 2u | select(0u, 256u, g.bloom.z > 0.5);
        pp_ambient = g.ambient.rgb;
        pp_sv = sv;
        pp_outdoor = med_out;
        pp_lgy = lg.y;
        pp_env_diff = med_env;
        pp_shadow = shadow;
        pp_sun_diff = med_sun;
        pp_local_diff = med_loc;
//#endif
    } else {
        let l = normalize(g.sun_dir.xyz);
        let ndl = max(dot(n, l), 0.0);
        // Studio's skylight scales OutdoorAmbient and the sky's diffuse
        // light (SkyAmbient, AmbientCube[0..5] in the FS): the light grid,
        // parts and terrain alike. Fetch skylight (.x) and coarse sun (.y) once.
        let lg = light_grid_channels(in_world, geo_n);
        let sv = lg.x;
        // The sun's shadow counts on the faces it reaches. Only a film, a
        // coat or Lamp1 has light from the sun on the others.
        var shadow = 0.0;
        if (ndl > 0.0 || look_on || spec_pred(16u, g.sun_color.w > 0.5) || surface_rain(pd, geo_n)) {
            shadow = sun_visibility_with_voxel(in_world, in_world, lg.y) * sun_cover();
        }
        // Studio's HQ part FS (DefaultUnifiedFlatOpaqueFS / TiledFS /
        // PlasticReflectionFS variant 3, Studio measurements "Environment light
        // and AO"). Tiled, Plastic, FlatOpaque and Glass use clip W
        // for specular fade, including off axis (VARYING4.w or VARYING3.w).
        let v = normalize(g.cam_pos.xyz - in_world);
        let nv = max(dot(n, v), 1e-4);
        let spec_depth = view_depth(pd.rel);
        let fade = clamp(1.0 - spec_depth * select(g.env_spec.x, ENV_SPEC_FADE, is_glass), 0.0, 1.0);
        let sS = g.sky_grad[1].w * fade;
        // DefaultUnifiedFlatOpaqueVS decodes the flat material's gloss
        // byte to perceptual roughness. SmoothPlastic's highlight matches
        // byte 36 in the controlled panel captures.
        let smooth_plastic_rough = ENV_ROUGH_BASE + ENV_ROUGH_SCALE * inverseSqrt(36.0 * 0.17453);
        let flat_rough = select(g.env_spec.y, smooth_plastic_rough, kind == 2.0);
        let rough = select(flat_rough, ENV_ROUGH_BASE + ENV_ROUGH_SCALE * mat_rough, mat_rough >= 0.0);
        // Reflectance: Studio draws such parts with PlasticReflectionFS: the
        // albedo becomes the sharp sky reflection by Reflectance, no metal.
        let refl = select(pd.extra.z, 0.0, SPEC_COVERAGE_MAP);
        let reflective = refl != 0.0 && !is_glass;
        let metal = select(mat_metal * sS, 0.0, reflective || is_glass);
        // SurfaceAppearance.SpecularWeight: less reflection, the diffuse
        // keeping the energy (metals darken).
        let spec_w = look1.x;
        let sSw = sS * spec_w;
        let f0 = mix(vec3<f32>(0.04), base, metal);
        let ab = brdf_ab(rough, nv);
        let fe = (f0 * ab.x + vec3<f32>(ab.y)) / max(ab.x + ab.y, 1e-4);
        let kd = 1.0 - metal;
        var lobes = dry_surface(n, rough);
        if (!is_glass) {
            lobes = surface_lobes(pd, n, geo_n, v, rough, mat_rough, sSw, look2, sv, mat_metal);
        }
        // The sun sees the same levelled film as local lights. Its GGX lobe stays isotropic.
        var sun_spec = vec3<f32>(0.0);
        var fs = vec3<f32>(0.0);
        // Faces turned away from the sun skip it. With v = -l, h would be NaN.
        let incidence = max(dot(lobes.lamp.normal, l), 0.0);
        let vl = v + l;
        let vl2 = dot(vl, vl);
        if (incidence > 0.0 && vl2 > 1e-8) {
            let h = vl * inverseSqrt(vl2);
            let nh = max(dot(lobes.lamp.normal, h), 0.001);
            let lh = min(dot(l, h), 1.0);
            let f1 = 1.0 - lh;
            let e = f1 * f1 * f1 * f1 * f1;
            fs = vec3<f32>(e) + f0 * (1.0 - e);
            let a = pow(lobes.lamp.rough, 4.0);
            let d = (nh * a - nh) * nh + 1.0;
            let dterm = (a + a * a) / (d * d * (lh * 3.0 + 0.5) * (nh * 0.75 + 0.25));
            // The Realistic pass applies cover² to the highlight after
            // N·L has already been scaled by cover.
            let cover = sun_cover();
            let spec_cover = cover * select(cover, 1.0, spec_pred(16u, g.sun_color.w > 0.5));
            sun_spec = fs * dterm * incidence * shadow * g.sun_color.rgb * g.sun_dir.w * spec_cover;
        }
        let sun_light = g.sun_color.rgb * g.sun_dir.w * ndl * shadow;
        // CPU always writes Lamp1, but only
        // the non-EVSM Voxel part shaders (variant .3: LightingStyle = Soft,
        // PrioritizeLightingQuality = false) read Lamp1; every EVSM ShadowMap
        // and Realistic variant (.4..8) omits Lamp1 completely.
        let voxel_sun = spec_pred(16u, g.sun_color.w > 0.5) && !spec_pred(32u, g.env_spec.z > 0.5);
        let back = select(0.0, clamp(-dot(n, l) * shadow, 0.0, 1.0), voxel_sun);
        // Studio 0.750 GlassTransparentFS.8 scales diffuse irradiance
        // by coverage before adding ambient and direct lighting.
        let env_diffuse = (kd - fe * sSw * kd) * env_cube(n, sv)
            * select(1.0, glass_alpha, is_glass) * occ_i;
        var light = env_diffuse
            + g.ambient.rgb * occ_i + g.outdoor.rgb * sv * sky_gain() * occ_i
            + (kd - fs * sSw * kd) * sun_light * occ_d
            + g.lamp1.rgb * kd * back * occ_d;
        let local = local_pbr(in_world, select(n, geo_n, spec_pred(16u, g.sun_color.w > 0.5)), v, lobes.lamp, f0, kd, sSw);
        light += local.diffuse * occ_d;
        sun_spec = (sun_spec + local.specular) * (spec_w * occ_d);
        // ROBLOX_EDITOR_SHADE_DEBUG light / local / sun / ambient: that light alone, no albedo.
        if (SPEC_DEBUG_VIEWS && g.sky_rot.z > 4.5) {
            let dm = g.sky_rot.z;
            var dl = light;
            if (dm > 5.5 && dm < 6.5) { dl = local.diffuse; }
            else if (dm > 6.5 && dm < 7.5) { dl = (kd - fs * sS * kd) * sun_light; }
            else if (dm > 10.5) { dl = vec3<f32>(sv); }
            else if (dm > 9.5) { dl = vec3<f32>(light_grid_sun(in_world, n)); }
            else if (dm > 8.5) { dl = vec3<f32>(max(sun_shadow_map(in_world), 0.0)); }
            else if (dm > 7.5) { dl = light - local.diffuse - (kd - fs * sS * kd) * sun_light; }
            let dbg = dl * 0.25;
            return vec4<f32>(select(dbg, scene_enc(dbg), ENC_OUT), 1.0);
        }
        let coat_on = look_on && look2.x > 0.0 && !is_glass;
        let hit = lobes.base;
        var environment: EnvironmentPair;
        // (its only use in a plain part is scaled by sSw)
        if (hit.a != 1.0 && (sSw != 0.0 || reflective || is_glass)) {
            environment = environment_pair(reflect(-v, n), rough, sv, reflective, reflective);
        }
        var albedo = base;
        if (reflective) {
            // PlasticReflectionFS.3 _2293: outdoor cube, independent of skylight.
            albedo = mix(base, mix(environment.outside, hit.rgb, hit.a), refl);
        }
        if (coat_on) {
            // CoatDarkening: the coat's internal reflection darkens and
            // saturates the base (row 2 w = K: a(1 − K)/(1 − aK)).
            albedo = albedo * (1.0 - look2.w) / max(vec3<f32>(1.0) - albedo * look2.w, vec3<f32>(1e-4));
        }
        c = light * albedo * (1.0 - lobes.absorption);
        var env_spec_term = vec3<f32>(0.0);
        if (!is_glass) {
            let env = environment.combined;
            env_spec_term = mix(env, hit.rgb, hit.a) * fe * sSw * occ_i;
            c += env_spec_term + sun_spec;
            c = mix(c, hit.rgb * occ_i + sun_spec, lobes.film);
        }
        if (coat_on) {
            c = coat_layer(c, look2, look3.rgb, n, geo_n, v, l, in_world, sv, sS, shadow, occ_i, occ_d, lobes.coat, &coat_through);
        }
//#if PIXEL_PROBE
        pp_flags |= 1u
            | select(0u, 4u, voxel_sun)
            | select(0u, 8u, reflective)
            | select(0u, 16u, is_glass)
            | select(0u, 256u, g.bloom.z > 0.5);
        pp_albedo = albedo;
        pp_rough = rough;
        pp_f0 = (f0.r + f0.g + f0.b) / 3.0;
        pp_ambient = g.ambient.rgb;
        pp_sv = sv;
        pp_outdoor = g.outdoor.rgb * sv * sky_gain();
        pp_lgy = lg.y;
        pp_env_diff = env_diffuse;
        pp_shadow = shadow;
        pp_env_spec = env_spec_term;
        pp_sun_diff = (kd - fs * sS * kd) * sun_light + g.lamp1.rgb * kd * back;
        pp_sun_spec = sun_spec - local.specular;
        pp_local_diff = local.diffuse;
        pp_local_spec = local.specular;
//#endif
        if (is_glass) {
            // GlassTransparentFS.8 uses local diffuse and outdoor sky for
            // grazing reflection, but the indoor and outdoor cubes for
            // the additive BRDF term. Only the latter takes cover squared.
            let a = glass_alpha;
            let reflection = mix(local.diffuse, environment.outside, sv)
                * mix(vec3<f32>(1.0), base, 0.5);
            let env_glass = environment.combined * fe * sS * a * sun_cover() * sun_cover();
            let grazing = 0.8 * (1.0 - nv) * (1.0 - nv) * clamp(2.0 * alpha, 0.0, 1.0);
//#if STANDARD_BINDINGS
            var scene = vec4<f32>(0.0);
            if (alpha < 0.999) {
                // The normal scale gives the separation of parallel planes
                // one local unit apart. Exact for rectangular panes and an
                // estimate for a mesh with no known exit surface.
                let scale = length(pd.normal);
                let thickness = select(0.0, length(pd.objn) / scale, scale > 0.0);
                scene = glass_scene_at(pd.rel, n, alpha, thickness);
            }
            let tinted = scene.rgb * mix(vec3<f32>(1.0), sqrt(max(pd.color.rgb, vec3<f32>(0.0))), clamp(2.0 * alpha, 0.0, 1.0));
            // GlassTransparentFS.8 _1111 includes alpha once here and
            // once in the scene composite below (the shader's intentional a²).
            let lit = mix(light * base * a, reflection, refl);
            c = mix(mix(tinted, lit, a), reflection, grazing) + env_glass + sun_spec;
            // GlassTransparentFS.8 _1094/_1128: preserve scene alpha by
            // the ratio of tinted to untinted scene energy (linear HDR here).
            let energy = dot(tinted, vec3<f32>(1.0)) / (dot(scene.rgb, vec3<f32>(1.0)) + 0.01);
            glass_scene_alpha = mix(mix(mix(1.0, scene.a, energy), 1.0, a), 1.0, grazing);
            // Scene is already composited; replace the pixel before applying fog.
            alpha = 1.0;
//#else
            let lit = mix(light * base, reflection, refl);
            let spec = env_glass + sun_spec;
            c = mix(lit, reflection, grazing) + spec;
            alpha = clamp(a + grazing * (1.0 - a), 0.0, 1.0);
//#endif
        }
    }
    c += material_emission * base;
    // Decals clamp to their own image. A SurfaceAppearance samples its mask
    // at the colour map's pixelated coordinates. Both shine through the coat.
    if (mode != 0u && any(pd.emissive > vec3<f32>(0.0))) {
        var emask = s_em;
        if (!SPEC_SMOOTH_UV) {
            let euv = select(select(in_uv, pixelated_uv(in_uv, udx, udy, textureDimensions(emissive_tex)), pd.pixelated), sa_uv, has_cmap);
            let margin = 0.5 / vec2<f32>(textureDimensions(emissive_tex));
            let uv = select(euv, clamp(euv, margin, vec2<f32>(1.0) - margin), pd.decal_clamp);
            emask = textureSampleGrad(emissive_tex, tex_sampler, uv, udx, udy).r;
        }
        c += select(base, t.rgb, mode == 2u) * emask * pd.emissive * coat_through;
    }
    // Debug views (ROBLOX_EDITOR_SHADE_DEBUG): world normal, or surface colour.
    if (!SPEC_DEBUG_VIEWS) {
    } else if (g.sky_rot.z > 0.5 && g.sky_rot.z < 1.5) {
        c = sq(n * 0.5 + vec3<f32>(0.5));
    } else if (g.sky_rot.z > 1.5 && g.sky_rot.z < 2.5) {
        c = base;
    } else if (g.sky_rot.z > 2.5 && g.sky_rot.z < 3.5) {
        c = sq(vec3<f32>(fract(in_uv), 0.0));
    } else if (g.sky_rot.z > 3.5 && g.sky_rot.z < 4.5) {
        c = vec3<f32>(light_grid(in_world, n));
    }
    // The paint of a solid thing is asked for, not of a mist or a shine before it.
    if (SPEC_DEBUG_VIEWS && g.sky_rot.z > 1.5 && g.sky_rot.z < 2.5 && alpha < 0.9) {
        return see_out(vec3<f32>(0.0), 0.0, 0.0);
    }
    // Premultiplied (see-through parts blend One, OneMinusSrcAlpha).
    let see_through_neon = kind > 0.5 && kind < 1.5 && alpha < 0.999;
    // Fog (FogStart..FogEnd, FogColor); DefaultUnifiedNeonFS mixes Neon
    // toward the fog colour by the same visibility.
    var visibility = 1.0;
    if (g.fog.z > 0.5) {
        let d = length(in_world - g.cam_pos.xyz);
        let f = fog_amount(d);
        visibility = 1.0 - f;
        c = apply_fog(c, fog_rgb_at(in_world), f);
//#if PIXEL_PROBE
        pp_fog = f;
        if (f > 0.001) { pp_flags |= 128u; }
//#endif
    }
//#if PIXEL_PROBE
    if (any(material_emission > vec3<f32>(0.0))) { pp_flags |= 1024u; }
    pixel_probe_push(in.clip, 1.0, pp_flags, alpha, pp_albedo, pp_rough, n, pp_f0, pp_ambient, pp_sv, pp_outdoor, pp_lgy, pp_env_diff, pp_shadow, pp_env_spec, pp_fog, pp_sun_diff, pp_sun_spec, pp_local_diff, pp_local_spec, c);
//#endif
    if (see_through_neon) {
        // DefaultUnifiedNeonFS transparent variant (#460): _1033 = vis * alpha.
        let a = visibility * alpha;
        // Drawn into the encoded scene: Studio's blend itself.
        if (ENC_OUT) { return see_out(c, a, a); }
        return neon_over_scene(c, a, in.clip.xy);
    }
    if (glass_scene_alpha >= 0.0) {
        let visibility = select(1.0, 1.0 - fog_amount(length(in_world - g.cam_pos.xyz)), g.fog.z > 0.5);
        // (No blending: the composite replaces the pixel.)
        return see_out(c, 1.0, glass_scene_alpha * visibility);
    }
    return see_out(c, alpha, alpha);
}

// --------------------------------------------------------------- water
// Terrain water after Studio's SmoothWater FS / VS (the HQ variant with
// GBufferColor / GBufferDepth; water.rs): the opaque
// scene shows through, bent by the ripples and fading to the lit
// WaterColor with depth; the sky reflects by the same Fresnel term as the
// LQ shader; GGX sun glint (F0 0.02) off the animated normal maps.

struct WaterParams {
    wave: vec4<f32>,       // x wave number, y phase, z amplitude, w frame blend
    frames: vec4<f32>,     // x frame a, y frame b, z depth scale, w depth offset
    view: vec4<f32>,       // xy target size, z wave fade, w near plane
    color_refl: vec4<f32>, // rgb linear WaterColor, a max(WaterReflectance, 0.0)
};

@group(2) @binding(0) var<uniform> wp: WaterParams;
@group(2) @binding(1) var water_normals: texture_2d_array<f32>;
@group(2) @binding(2) var water_sampler: sampler;
@group(2) @binding(3) var scene_color: texture_2d<f32>;
@group(2) @binding(4) var scene_depth: texture_depth_multisampled_2d;

// SmoothWaterVSUnified uses the same projection axes as SmoothCluster.
// Apply each corner's offset before interpolation, without packing large
// integers into the interpolated barycentric coordinates.
fn water_projection(p: vec3<f32>, packed: f32) -> vec3<f32> {
    let axis = min(u32(packed) & 31u, 17u);
    let r = floor(packed / 32.0);
    let uv = vec2<f32>(dot(p, TERRAIN_U[axis]), dot(p, TERRAIN_V[axis])) * 0.05
        + vec2<f32>(r, floor(r * 2.6651442)) * 0.1;
    return vec3<f32>(uv, select(0.0, 1.0, axis >= 8u));
}

fn water_projection_u(p: vec3<f32>, axis_in: u32, rnd_in: u32) -> vec3<f32> {
    let axis = min(axis_in, 17u);
    let r = f32(rnd_in);
    let uv = vec2<f32>(dot(p, TERRAIN_U[axis]), dot(p, TERRAIN_V[axis])) * 0.05
        + vec2<f32>(r, floor(r * 2.6651442)) * 0.1;
    return vec3<f32>(uv, select(0.0, 1.0, axis >= 8u));
}

struct TerrainWaterIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>, // snorm16x4
    @location(2) axes: vec4<u32>,   // xyz corner axes, w corner index (0, 1, 2)
    @location(3) rnd: vec4<u32>,    // xyz corner random bytes
};

struct WaterOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) rel: vec3<f32>,
    @location(1) up_dist: vec4<f32>, // xyz unit normal, w > 0.5 for distant/coarse horizontal quads
    @location(2) p2: vec4<f32>,
    @location(3) p3: vec4<f32>,
    @location(4) p4: vec4<f32>,
    @location(5) @interpolate(flat) color_refl: vec4<f32>, // rgb = linear water color, a = WaterReflectance
};

@vertex
fn vs_water(v: PartIn) -> WaterOut {
    let rel = part_rel(v, g.cam_pos.xyz);
    let p = rel + g.cam_pos.xyz;
    let s = max(v.size.xyz, vec3<f32>(1e-4));
    let n = v.r0.xyz * (v.normal.x / s.x) + v.r1.xyz * (v.normal.y / s.y) + v.r2.xyz * (v.normal.z / s.z);
    let clip0_w = g.view_proj[0].w * rel.x + g.view_proj[1].w * rel.y + g.view_proj[2].w * rel.z + g.view_proj[3].w;
    // Two crossing sine waves (SmoothWater VS), fading with view depth.
    let fade = clamp(1.0 - clip0_w * wp.view.z, 0.0, 1.0);
    let k = wp.wave.x;
    let dy = (sin((p.z - p.x) * k - wp.wave.y) + sin((p.z + p.x) * k + wp.wave.y)) * wp.wave.z * fade;
    let rel_w = vec3<f32>(rel.x, rel.y + dy, rel.z);
    let axes = select(vec3<f32>(8.0), v.projection.xyz, v.projection.w > 0.0);
    let world = rel_w + g.cam_pos.xyz;
    let water_color = select(v.color.rgb, sq(v.vcol.rgb), v.vcol.a > 0.5);
    var o: WaterOut;
    o.clip = g.view_proj * vec4<f32>(rel_w, 1.0);
    o.rel = rel_w;
    o.up_dist = vec4<f32>(normalize(n), 0.0);
    o.p2 = vec4<f32>(water_projection(world, axes.x), v.uv.x);
    o.p3 = vec4<f32>(water_projection(world, axes.y), v.uv.y);
    o.p4 = vec4<f32>(water_projection(world, axes.z), 1.0 - v.uv.x - v.uv.y);
    o.color_refl = vec4<f32>(water_color, max(v.emissive.x, 0.0));
    return o;
}

@vertex
fn vs_terrain_water(v: TerrainWaterIn) -> WaterOut {
    let rel = v.pos - g.cam_pos.xyz;
    let p = rel + g.cam_pos.xyz;
    let is_distant = v.rnd.w != 0u;
    var dy = 0.0;
    if (!is_distant) {
        let clip0_w = g.view_proj[0].w * rel.x + g.view_proj[1].w * rel.y + g.view_proj[2].w * rel.z + g.view_proj[3].w;
        let fade = clamp(1.0 - clip0_w * wp.view.z, 0.0, 1.0);
        let k = wp.wave.x;
        dy = (sin((p.z - p.x) * k - wp.wave.y) + sin((p.z + p.x) * k + wp.wave.y)) * wp.wave.z * fade;
    }
    let rel_w = vec3<f32>(rel.x, rel.y + dy, rel.z);
    let world = rel_w + g.cam_pos.xyz;
    let b0 = f32(v.axes.w == 0u);
    let b1 = f32(v.axes.w == 1u);
    let b2 = 1.0 - b0 - b1;
    let is_distant_top = is_distant && v.axes.x >= 8u && v.axes.y >= 8u && v.axes.z >= 8u;
    var o: WaterOut;
    o.clip = g.view_proj * vec4<f32>(rel_w, 1.0);
    o.rel = rel_w;
    o.up_dist = vec4<f32>(normalize(v.normal.xyz), select(0.0, 1.0, is_distant_top));
    if (is_distant_top) {
        // Pass continuous world-space water UV; fs_water evaluates analytical
        // 4-stud triangular-lattice per-cell detiling + per-vertex phase offsets
        // so coarse 128-stud quads match LOD-0 seamlessly with zero 20-stud
        // periodic grid moire and zero coherent whole-ocean swaying.
        let uv_a = vec2<f32>(-world.x, -world.z) * 0.05;
        o.p2 = vec4<f32>(uv_a, 1.0, 1.0);
        o.p3 = vec4<f32>(uv_a, 1.0, 0.0);
        o.p4 = vec4<f32>(uv_a, 1.0, 0.0);
    } else {
        o.p2 = vec4<f32>(water_projection_u(world, v.axes.x, v.rnd.x), b0);
        o.p3 = vec4<f32>(water_projection_u(world, v.axes.y, v.rnd.y), b1);
        o.p4 = vec4<f32>(water_projection_u(world, v.axes.z, v.rnd.z), b2);
    }
    o.color_refl = wp.color_refl;
    return o;
}

// Every water depth test compares clip W. With infinite reverse Z this
// is NEAR / depth, including for off-axis reflection rays. Avoid two
// inverse projections and a forward projection per ray-march step.
fn water_scene_raw_depth(px: vec2<f32>, max_px: vec2<i32>) -> f32 {
    let c = clamp(vec2<i32>(px), vec2<i32>(0), max_px);
    return textureLoad(scene_depth, c, 0);
}

fn water_scene_depth(px: vec2<f32>, max_px: vec2<i32>) -> f32 {
    return wp.view.w / max(water_scene_raw_depth(px, max_px), 1e-7);
}

fn water_scene_encoded(px: vec2<f32>, max_px: vec2<i32>) -> vec3<f32> {
    let c = clamp(vec2<i32>(px), vec2<i32>(0), max_px);
    return textureLoad(scene_color, c, 0).rgb;
}

fn water_cell_hash(c: vec2<i32>) -> u32 {
    var h = u32(c.x) * 374761393u + u32(c.y) * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    return h ^ (h >> 16u);
}

fn water_sample_normal(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, fa: i32, fb: i32, frame_t: f32) -> vec4<f32> {
    let ta = textureSampleGrad(water_normals, water_sampler, uv, fa, dx, dy);
    if (frame_t <= 0.0 || fa == fb) {
        return ta;
    }
    let tb = textureSampleGrad(water_normals, water_sampler, uv, fb, dx, dy);
    return mix(ta, tb, frame_t);
}

fn water_cell_sample(
    uv_base: vec2<f32>,
    dx: vec2<f32>,
    dy: vec2<f32>,
    c: vec2<i32>,
    fa: i32,
    fb: i32,
    frame_t: f32,
    n_layers: i32,
) -> vec4<f32> {
    let h = water_cell_hash(c);
    let r = f32(h & 255u);
    let off = vec2<f32>(r, floor(r * 2.6651442)) * 0.1;
    let phase = i32((h >> 8u) % u32(n_layers));
    let fa_c = (fa + phase) % n_layers;
    let fb_c = (fb + phase) % n_layers;
    return water_sample_normal(uv_base + off, dx, dy, fa_c, fb_c, frame_t);
}

// SmoothWaterFSUnified.7: eight bounded screen-space reflection steps.
// Depth and ray travel use clip W (view depth), matching GBufferDepth.
fn water_hit(rel: vec3<f32>, ray: vec3<f32>, max_px: vec2<i32>) -> vec3<f32> {
    let origin = g.view_proj * vec4<f32>(rel, 1.0);
    let direction = g.view_proj * vec4<f32>(ray, 0.0);
    // The final blend gives these rays zero screen-space weight. Avoid
    // marching them, but preserve the projection math for all actual hits.
    if (direction.w <= 0.0 || origin.w * 0.008 >= 3.9) { return vec3<f32>(0.0); }
    let bound = origin.w * 0.2;
    let px_scale = vec2<f32>(0.5, -0.5) * wp.view.xy;
    let px_bias = vec2<f32>(0.5) * wp.view.xy;
    var travel = 1.0;
    var prev_c = vec2<i32>(-1, -1);
    var prev_depth = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let probe = origin + direction * travel;
        if (probe.w <= 1e-4) { return vec3<f32>(0.0); }
        let px_i = clamp(vec2<i32>(probe.xy * (1.0 / probe.w) * px_scale + px_bias), vec2<i32>(0), max_px);
        if (any(px_i != prev_c)) {
            prev_c = px_i;
            prev_depth = min(wp.view.w / max(textureLoad(scene_depth, px_i, 0), 1e-7), 500.0);
        }
        let step = clamp(prev_depth - probe.w, -bound, bound);
        if (step == 0.0) { break; }
        travel += step;
    }
    let probe = origin + direction * travel;
    if (probe.w <= 1e-4) { return vec3<f32>(0.0); }
    // SmoothWaterFSUnified tests the clamped G-buffer coordinate after
    // the half-texel offset. A bottom-edge ray can still reflect the last
    // row of geometry even if its unbounded UV is off screen.
    let projected = probe.xy * (1.0 / probe.w) * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let half_texel = vec2<f32>(0.5) / wp.view.xy;
    let uv = clamp(projected + half_texel, vec2<f32>(0.0), vec2<f32>(1.0)) - half_texel;
    if (!(abs(uv.x - 0.5) < 0.55 && abs(uv.y - 0.5) < 0.5)) {
        return vec3<f32>(0.0);
    }
    let weight = clamp(3.9 - max(origin.w, probe.w) * 0.008, 0.0, 1.0);
    if (weight <= 0.0) {
        return vec3<f32>(0.0);
    }
    let final_c = clamp(vec2<i32>(uv * wp.view.xy), vec2<i32>(0), max_px);
    var depth = prev_depth;
    if (any(final_c != prev_c)) {
        depth = min(wp.view.w / max(textureLoad(scene_depth, final_c, 0), 1e-7), 500.0);
    }
    if (abs(depth - probe.w) >= 10.0) {
        return vec3<f32>(0.0);
    }
    return vec3<f32>(uv, weight);
}

fn water_reflection(rel: vec3<f32>, ray: vec3<f32>, water_sky: f32, max_px: vec2<i32>) -> vec3<f32> {
    let hit = water_hit(rel, ray, max_px);
    var screen = vec3<f32>(0.0);
    if (hit.z != 0.0) { screen = scene_dec(water_scene_encoded(hit.xy * wp.view.xy, max_px)); }
    if (hit.z == 1.0) { return screen; }
    var env = vec3<f32>(0.0);
    if (water_sky != 0.0) {
        let tint = mix(g.sky_grad[1].rgb, g.sky_grad[0].rgb, clamp(ray.y * 1.5882353, 0.0, 1.0));
        env = water_environment(ray, tint) * water_sky;
    }
    return mix(env, screen, hit.z);
}

@fragment
fn fs_water(in: WaterOut) -> @location(0) vec4<f32> {
    let px = in.clip.xy;
    let max_px = vec2<i32>(wp.view.xy) - vec2<i32>(1);
    let uv0 = in.p2.xy;
    let uv1 = in.p3.xy;
    let uv2 = in.p4.xy;
    let d0x = dpdx(uv0);
    let d0y = dpdy(uv0);
    let d1x = dpdx(uv1);
    let d1y = dpdy(uv1);
    let d2x = dpdx(uv2);
    let d2y = dpdy(uv2);
    let view_d = 1.0 / in.clip.w;
    // Test the opaque scene snapshot in exact reverse-Z before writing the
    // water depth, matching `CompareFunction::Greater` without a stud bias
    // that lets buried water bleed through terrain/parts at grazing angles.
    let scene_z0 = water_scene_raw_depth(px, max_px);
    if (scene_z0 >= in.clip.z) {
        discard;
    }
    let scene_d0 = wp.view.w / max(scene_z0, 1e-7);
    let in_world = in.rel + g.cam_pos.xyz;
    let water_d = length(in.rel);
    // Native captured water uses cull-none and shades every interface.
    // Keep exit walls/bottoms; reverse-Z and scene depth resolve coverage.
    let up = in.up_dist.xyz;
    let v = -in.rel / max(water_d, 1e-6);
    let weights = vec3<f32>(in.p2.w, in.p3.w, in.p4.w);
    let s = dot(weights, vec3<f32>(in.p2.z, in.p3.z, in.p4.z));
    let fa = i32(wp.frames.x);
    let fb = i32(wp.frames.y);
    let frame_t = wp.wave.w;
    var xy: vec2<f32>;
    var rough_tex: f32;
    if (in.up_dist.w > 0.5) {
        // Analytical 4-stud triangular-lattice per-cell detiling matching
        // LOD-0's 4-stud voxel grid, with independent per-vertex animation
        // phases so normal_01..25's oscillating spatial mean cancels out
        // globally (eliminating whole-ocean swaying and 20-stud grid moire).
        let p_cell = in_world.xz * 0.25;
        let cell = floor(p_cell);
        let f = p_cell - cell;
        let upper = (f.x + f.y) >= 1.0;
        let ci = vec2<i32>(cell);
        let c0 = ci + select(vec2<i32>(0, 0), vec2<i32>(1, 1), upper);
        let c1 = ci + vec2<i32>(1, 0);
        let c2 = ci + vec2<i32>(0, 1);
        let w0 = select(1.0 - f.x - f.y, f.x + f.y - 1.0, upper);
        let w1 = select(f.x, 1.0 - f.y, upper);
        let w2 = select(f.y, 1.0 - f.x, upper);
        let n_layers = max(i32(textureNumLayers(water_normals)), 1);
        let t = water_cell_sample(uv0, d0x, d0y, c0, fa, fb, frame_t, n_layers) * w0
            + water_cell_sample(uv0, d0x, d0y, c1, fa, fb, frame_t, n_layers) * w1
            + water_cell_sample(uv0, d0x, d0y, c2, fa, fb, frame_t, n_layers) * w2;
        xy = t.wy * 2.0 - vec2<f32>(1.0);
        rough_tex = t.x;
    } else {
        let same01 = all(uv0 == uv1) && all(d0x == d1x) && all(d0y == d1y);
        let same02 = all(uv0 == uv2) && all(d0x == d2x) && all(d0y == d2y);
        var t: vec4<f32>;
        if (same01 && same02) {
            t = water_sample_normal(uv0, d0x, d0y, fa, fb, frame_t);
        } else {
            var w0 = weights.x;
            var w1 = weights.y;
            var w2 = weights.z;
            if (same01) { w0 += w1; w1 = 0.0; }
            if (same02) { w0 += w2; w2 = 0.0; }
            if (!same01 && !same02 && all(uv1 == uv2) && all(d1x == d2x) && all(d1y == d2y)) {
                w1 += w2;
                w2 = 0.0;
            }
            t = vec4<f32>(0.0);
            if (w0 != 0.0) { t += water_sample_normal(uv0, d0x, d0y, fa, fb, frame_t) * w0; }
            if (w1 != 0.0) { t += water_sample_normal(uv1, d1x, d1y, fa, fb, frame_t) * w1; }
            if (w2 != 0.0) { t += water_sample_normal(uv2, d2x, d2y, fa, fb, frame_t) * w2; }
        }
        xy = t.wy * 2.0 - vec2<f32>(1.0);
        rough_tex = t.x;
    }
    let tz = sqrt(clamp(1.0 - dot(xy, xy), 0.0, 1.0));
    let tan_ = mix(vec3<f32>(up.z, 0.0, -up.x), vec3<f32>(-up.y, up.x, 0.0), s);
    let bit = mix(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, -up.z, up.y), s);
    var nm = normalize(tan_ * xy.x + bit * xy.y + up * tz);
    if (dot(nm, nm) < 0.5) { nm = up; }
    // SmoothWaterFSUnified: the reflection blend deliberately stays unnormalized.
    let nr = mix(up, nm, 0.25);
    // The lit water colour (as the LQ shader: no N·L).
    let lg = light_grid_channels(in_world, up);
    let water_sky = lg.x;
    let sc = sun_cover();
    let shadow = sun_visibility_with_voxel(in_world, in_world, lg.y) * sc;
    let water_env_cube = env_cube(nm, water_sky);
    let lit = in.color_refl.rgb * (g.ambient.rgb + g.outdoor.rgb * water_sky * sky_gain()
        + water_env_cube
        + g.sun_color.rgb * g.sun_dir.w * shadow * WATER_SUN);
    // Refraction: the scene behind, offset by the ripples (0.05 of the
    // view), unless what's there is in front of the water.
    let size = wp.view.xy;
    let px1 = px + nm.xz * 0.05 * size;
    let scene_d1 = min(water_scene_depth(px1, max_px), 500.0);
    let k1 = clamp(scene_d1 - view_d, 0.0, 1.0);
    // Studio's GBufferDepth holds view depth to 500 studs (× 500).
    let depth = max(mix(min(scene_d0, 500.0), scene_d1, k1) - view_d, 0.0);
    // How much water colour covers it: by the depth of water looked
    // through, and all of it far away (view depth × 0.004 − 1).
    let cover = clamp(clamp(depth * wp.frames.z + wp.frames.w, 0.0, 1.0)
        + clamp(view_d * 0.004 - 1.0, 0.0, 1.0), 0.0, 1.0);
    // Captured native underwater draw459 (FS_8e27f425): the same depth
    // blend and Fresnel run on both sides. No exit-interface transmission
    // specialization was present in the executed shader.
    var c: vec3<f32>;
    {
        var under = lit;
        if (cover < 1.0) {
            // SmoothWaterFSUnified blends the encoded samples at a bank before
            // squaring the result. A linear blend makes high-contrast edges too bright.
            var refr_enc: vec3<f32>;
            if (k1 >= 1.0) {
                refr_enc = water_scene_encoded(px1, max_px);
            } else if (k1 <= 0.0) {
                refr_enc = water_scene_encoded(px, max_px);
            } else {
                refr_enc = mix(water_scene_encoded(px, max_px), water_scene_encoded(px1, max_px), k1);
            }
            under = mix(scene_dec(refr_enc), lit, cover);
        }
        let fres = clamp((clamp(0.78 - 2.5 * abs(dot(nr, v)), 0.0, 1.0) + 0.3) * in.color_refl.a, 0.0, 1.0);
        // SmoothWaterFSUnified.8 adds 10% of local diffuse radiance on
        // the reflected side and a separate GGX glint from each light.
        let r = 0.089 + 0.911 * rough_tex;
        var local: LocalPbr;
        if (g.params.x > 0.0 || g.lightgrid.w > 0.0) {
            local = local_pbr(in_world, select(nm, up, g.sun_color.w > 0.5), v, LampSurface(nm, r, 0.0, ROUND_LAMP), vec3<f32>(0.02), 1.0, 0.0);
        }
        c = under;
        if (fres != 0.0) {
            let reflected = water_reflection(in.rel, reflect(-v, nr), water_sky, max_px);
            c = mix(under, reflected + local.diffuse * 0.1, fres);
        }
        // Sun glint uses the same roughness and F0 as the local lights.
        let spec_fade = clamp(1.0 - view_d * wp.view.z, 0.0, 1.0);
        if (spec_fade > 0.0) {
            let l = normalize(g.sun_dir.xyz);
            let ndl_s = clamp(dot(nm, l) * shadow, 0.0, 1.0);
            var sun_spec = vec3<f32>(0.0);
            if (ndl_s > 0.0) {
                let hv = normalize(v + l);
                let r2 = r * r;
                let a2 = r2 * r2;
                let ndh = max(0.001, dot(nm, hv));
                let ldh = dot(l, hv);
                let f1 = 1.0 - ldh;
                let f2 = f1 * f1;
                let f5 = f2 * f2 * f1;
                let fr = f5 + 0.02 * (1.0 - f5);
                let den = (ndh * a2 - ndh) * ndh + 1.0;
                let dterm = (a2 + a2 * a2) / ((den * den) * (ldh * 3.0 + 0.5) * (ndh * 0.75 + 0.25));
                sun_spec = fr * dterm * ndl_s * g.sun_color.rgb * g.sun_dir.w * sc * sc;
            }
            c += (sun_spec + local.specular) * spec_fade;
        }
    }
    var pp_w_fog = 0.0;
    if (g.fog.z > 0.5) {
        pp_w_fog = fog_amount(water_d);
        c = apply_fog(c, fog_rgb_at(in_world), pp_w_fog);
    }
//#if PIXEL_PROBE
    let pp_w_flags = 1u | 8u | select(0u, 128u, pp_w_fog > 0.001) | select(0u, 256u, g.bloom.z > 0.5);
    pixel_probe_push(in.clip, 6.0, pp_w_flags, 1.0, in.color_refl.rgb, 0.1, nm, 0.02, g.ambient.rgb, water_sky, g.outdoor.rgb * water_sky * sky_gain(), lg.y, water_env_cube, shadow, vec3<f32>(0.0), pp_w_fog, g.sun_color.rgb * g.sun_dir.w * shadow * WATER_SUN, vec3<f32>(0.0), vec3<f32>(0.0), vec3<f32>(0.0), c);
//#endif
    return vec4<f32>(scene_enc(c), 1.0);
}

// ------------------------------------------------------------- terrain
// Studio's smooth terrain shader (SmoothCluster VS / FS HQ;
// terrain.rs TerrainVertex, terrain_mat.rs): three corner
// materials per triangle, each projected on its own axis with its own random
// turn and offset, blended by barycentric weight sharpened by the textures'
// heights, recoloured in luma / chroma, lit with GGX (F0 0.04).

struct TerrainSolidIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>,  // snorm8: xyz, w = corner / 127
    @location(2) palette: vec4<u32>, // the corners' palette entries
    @location(3) axis: vec4<u32>,    // the corners' projection axes
    @location(4) rnd: vec4<u32>,     // the corners' random bytes
};

struct GrassIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec4<f32>,     // snorm8: xyz
    @location(2) pal_flags: vec4<u32>,  // x = palette[0], y = grass flag, z = near flag
    @location(3) wind_local: vec4<f32>, // xy = local wind, z = amplitude, w = height
};

// MSAA can cover a blade sliver without covering the pixel center. Use a
// covered interpolation point so thin triangles cannot extrapolate root/tip
// lighting and world positions far outside their vertex ranges.
// Packed into 7 inter-stage f32 locations (0..6) with zero integer varyings
// and zero 24-bit bit-packing (every flat value is in 0..255, exact even in
// 16-bit precision on Adreno 6xx).
struct TerrainOut {
    // (invariant: the depth prepass computes the same position from vs_terrain_depth)
    @builtin(position) @invariant clip: vec4<f32>,
    @location(0) @interpolate(perspective, centroid) t0: vec4<f32>, // xyz = world, w = uv2.x
    @location(1) @interpolate(perspective, centroid) t1: vec4<f32>, // xyz = normal, w = uv2.y
    @location(2) @interpolate(perspective, centroid) bary: vec2<f32>, // xy = bary.xy
    @location(3) @interpolate(perspective, centroid) uv01: vec4<f32>,
    @location(4) @interpolate(flat) palette: vec3<f32>,
    @location(5) @interpolate(flat) axis: vec3<f32>,
    @location(6) @interpolate(flat) rnd: vec3<f32>,
};

struct GrassOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) @interpolate(perspective, centroid) world: vec3<f32>,
    @location(1) @interpolate(perspective, centroid) normal_ao: vec4<f32>,
    @location(2) @interpolate(flat) blade_base: vec3<f32>,
    @location(3) @interpolate(perspective, centroid) grass_direct: vec3<f32>,
    @location(4) @interpolate(perspective, centroid) grass_view: vec4<f32>,
    @location(5) @interpolate(flat) grass_ambient: vec3<f32>,
    @location(6) @interpolate(flat) grass_outdoor: vec3<f32>,
};

// Per palette entry (material × 3 + face), four vec4s:
// [tiling, detiling, rotation, layer (−1 = none)], [height remap scale,
// offset, sharpness, 0], [luma scale, chroma cos, chroma sin, 0],
// [colour (linear) when the pack isn't loaded, 0].
struct TerrainParams {
    p: array<vec4<f32>, 372>,
};
@group(1) @binding(0) var<uniform> tp: TerrainParams;

// Studio's 18 projection axes (terrain.rs AXIS_U / AXIS_V: its CB2 axisU /
// axisV, 0.7 on the diagonals): 0–7 the XZ plane, 8–12 up, 13–17 down.
const TERRAIN_U = array<vec3<f32>, 18>(
    vec3<f32>(0.0, 0.0, -1.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
    vec3<f32>(0.7, 0.0, -0.7), vec3<f32>(-0.7, 0.0, -0.7), vec3<f32>(0.7, 0.0, 0.7), vec3<f32>(-0.7, 0.0, 0.7),
    vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(-0.7, 0.7, 0.0), vec3<f32>(-0.7, -0.7, 0.0), vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
    vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(-0.7, -0.7, 0.0), vec3<f32>(-0.7, 0.7, 0.0), vec3<f32>(-1.0, 0.0, 0.0), vec3<f32>(-1.0, 0.0, 0.0),
);
const TERRAIN_V = array<vec3<f32>, 18>(
    vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0),
    vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0), vec3<f32>(0.0, -1.0, 0.0),
    vec3<f32>(0.0, 0.0, -1.0), vec3<f32>(0.0, 0.0, -1.0), vec3<f32>(0.0, 0.0, -1.0), vec3<f32>(0.0, 0.7, -0.7), vec3<f32>(0.0, -0.7, -0.7),
    vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.7, 0.7), vec3<f32>(0.0, -0.7, 0.7),
);

/// A corner's texture coordinate at `p` (SmoothCluster VS): (P·U, P·V) ×
/// tiling, turned by (r/128 − 1) × rotation and moved by
/// (r, ⌊2.6651442 r⌋) × 1/detiling, r the corner's cell byte.
fn terrain_uv(p: vec3<f32>, pal: u32, axis: u32, rnd: u32) -> vec2<f32> {
    let a = tp.p[pal * 4u];
    let i = min(axis, 17u);
    let uv = vec2<f32>(dot(p, TERRAIN_U[i]), dot(p, TERRAIN_V[i])) * a.x;
    let r = (f32(rnd) / 128.0 - 1.0) * a.z;
    let turned = uv * sqrt(max(1.0 - r * r, 0.0)) + uv.yx * vec2<f32>(r, -r);
    let k = f32(rnd);
    let offset = vec2<f32>(k, floor(k * 2.6651442)) * a.y;
    return turned + offset;
}

// Decoration grass (terrain.rs grass_blades): a blade's tip sinks into the
// ground with distance (Studio's Grass VS: smoothstep over the fade range
// times the blade's height), so far grass shrinks instead of popping.
// Grass bounds are supplied by the shared Rust configuration.
// Studio blades have an untextured olive albedo, independent of ground texels.
const GRASS_BLADE_COLOR: vec3<f32> = vec3<f32>(106.0, 127.0, 63.0) / 255.0;

// Native Grass VS value noise, validated against retained post-VS capture.
fn grass_hash(cell: vec2<f32>) -> f32 {
    // Clamp preserves the finite coordinate range and prevents multiply-add
    // contraction across the native hash rounding boundary.
    let scaled = clamp(cell * 0.3183099031448364, vec2<f32>(-1e20), vec2<f32>(1e20));
    let a = fract(scaled + vec2<f32>(0.7099999785423279, 0.11299999803304672)) * 50.0;
    return -1.0 + 2.0 * fract((a.x * a.y) * (a.x + a.y));
}
fn grass_noise(q: vec2<f32>) -> f32 {
    let cell = floor(q);
    let f = fract(q);
    let u = (f * f) * (vec2<f32>(3.0) - 2.0 * f);
    let a = grass_hash(cell) * (1.0-u.x) + grass_hash(cell+vec2<f32>(1.0,0.0)) * u.x;
    let b = grass_hash(cell+vec2<f32>(0.0,1.0)) * (1.0-u.x) + grass_hash(cell+vec2<f32>(1.0,1.0)) * u.x;
    return a * (1.0-u.y) + b * u.y;
}
fn grass_wind(local: vec2<f32>, phase: f32, direction: vec2<f32>, offset: vec2<f32>, bias: f32, amplitude: f32) -> vec2<f32> {
    return (direction * 0.4 * amplitude) * (grass_noise(local + vec2<f32>(phase) + 2.0 * offset) + bias);
}
// Sun caster pass: Studio's GrassShadowVS_ (the sun cascades' grass caster,
// VS4426 in checks/grass-full-re/sweep) has no wind term, only the distance
// sink, so blade shadows hold still while the blades sway. Drawing swaying
// blades into the 0.07-stud cascade-0 texels made every frame's shadow
// differ (checks/grass-shadow-stability).
fn grass_position(v: GrassIn, wind: bool) -> vec3<f32> {
    return grass_position_from(v, wind, g.cam_pos.xyz);
}
// `eye`: where the distance sink is measured from. The colour pass uses the
// camera; Studio's sun caster pass has its Globals CameraPosition set to the
// cascade's sphere centre, so blades far from that centre are cast sunk.
fn grass_position_from(v: GrassIn, wind: bool, eye: vec3<f32>) -> vec3<f32> {
    var p = v.pos;
    if (v.pal_flags.y > 0u) {
        // cam_pos.w is elapsed seconds. Phase is in noise-cell units;
        // one cell/second is the explicit compatibility rate (epoch is local).
        let phase = g.cam_pos.w * 1.0;
        if (wind && v.pal_flags.y == 2u) {
            let w = grass_wind(v.wind_local.xy, phase, vec2<f32>(0.5), vec2<f32>(0.0), 0.0, v.wind_local.z);
            p.x += w.x;
            p.z += w.y;
        }
        let d = length(eye - p);
        let height = v.wind_local.w;
        let fade_end = select(GRASS_RADIUS, GRASS_NEAR_RADIUS, v.pal_flags.z == 1u);
        let fade_len = select(GRASS_FADE_LEN, GRASS_NEAR_FADE_LEN, v.pal_flags.z == 1u);
        let visibility = 1.0 - smoothstep(fade_end - fade_len, fade_end, d);
        p.y -= (1.0 - visibility) * height;
    }
    return p;
}

@vertex
fn vs_terrain(v: TerrainSolidIn) -> TerrainOut {
    var o: TerrainOut;
    let p = v.pos;
    o.clip = g.view_proj * vec4<f32>(p - g.cam_pos.xyz, 1.0);
    let corner = u32(round(v.normal.w * 127.0));
    o.bary = vec2<f32>(f32(corner == 0u), f32(corner == 1u));
    o.uv01 = vec4<f32>(
        terrain_uv(v.pos, v.palette.x, v.axis.x, v.rnd.x),
        terrain_uv(v.pos, v.palette.y, v.axis.y, v.rnd.y),
    );
    let uv2 = terrain_uv(v.pos, v.palette.z, v.axis.z, v.rnd.z);
    o.t0 = vec4<f32>(p, uv2.x);
    o.t1 = vec4<f32>(v.normal.xyz, uv2.y);
    o.palette = vec3<f32>(v.palette.xyz);
    o.axis = vec3<f32>(v.axis.xyz);
    o.rnd = vec3<f32>(v.rnd.xyz);
    return o;
}

@vertex
fn vs_terrain_depth(@location(0) pos: vec3<f32>) -> @builtin(position) @invariant vec4<f32> {
    return g.view_proj * vec4<f32>(pos - g.cam_pos.xyz, 1.0);
}

@vertex
fn vs_grass(v: GrassIn) -> GrassOut {
    var o: GrassOut;
    let p = grass_position(v, true);
    o.clip = g.view_proj * vec4<f32>(p - g.cam_pos.xyz, 1.0);
    o.world = p;
    o.normal_ao = vec4<f32>(v.normal.xyz, select(1.0, 0.0, v.pal_flags.y == 2u));
    let albedo = grass_blade_albedo(v.pal_flags.x);
    o.blade_base = albedo * albedo;
    // Grass frame data.x = 2.2 + 1.7 * Lamp0Dir.y. Lamp0Dir points
    // away from the sun; our sun_dir points toward it.
    // Actual capture draw248 cb2[3]=(1.2,.6) on the tint path.
    // Legacy recolor uses (1,0); attenuation is interpolated after VS.
    let grass_tint = tp.p[v.pal_flags.x * 4u + 2u].w > 0.5;
    let grass_height = select(vec2<f32>(1.0, 0.0), vec2<f32>(1.2, 0.6), grass_tint);
    let grass_ao = exp2((-select(1.0, 0.0, v.pal_flags.y == 2u) * grass_height.x + grass_height.y) * (2.2 - 1.7 * g.sun_dir.y));
    let grass_l = normalize(g.sun_dir.xyz);
    let grass_nl = abs(dot(v.normal.xyz, grass_l));
    o.grass_direct = g.sun_color.rgb * g.sun_dir.w * clamp((grass_nl + 0.9) / 1.9, 0.0, 1.0) * grass_ao;
    if (!TERRAIN_LOW) {
        let to_cam = g.cam_pos.xyz - p;
        let cam_d = length(to_cam);
        let grass_v = to_cam / max(cam_d, 1e-6);
        let grass_h = normalize(grass_l + grass_v);
        let grass_fade = 1.0 - clamp((cam_d - (GRASS_RADIUS) + 40.0) * 0.025, 0.0, 1.0);
        let ghy = clamp(grass_h.y, 0.0, 1.0);
        let ghy2 = ghy * ghy;
        let ghy4 = ghy2 * ghy2;
        o.grass_view = vec4<f32>(grass_nl * 0.5 + 0.5, abs(dot(grass_h, v.normal.xyz)),
            dot(grass_v, -grass_l) * grass_fade * grass_ao,
            (ghy4 * ghy4) * grass_fade * grass_ao);
        let grass_indoor = (g.env_indoor[0].rgb + g.env_indoor[1].rgb + g.env_indoor[2].rgb
            + g.env_indoor[3].rgb + g.env_indoor[4].rgb + g.env_indoor[5].rgb) * (1.0 / 6.0);
        let grass_sky = (g.env[0].rgb + g.env[1].rgb + g.env[2].rgb
            + g.env[3].rgb + g.env[4].rgb + g.env[5].rgb) * (1.0 / 6.0);
        o.grass_ambient = g.ambient.rgb + grass_indoor;
        o.grass_outdoor = g.outdoor.rgb + grass_sky - grass_indoor;
    }
    return o;
}

/// Local lighting on HQ grass blades: 1-tap LightGrid lookup in Soft/ShadowMap
/// mode (GrassFSUnified LQ/SM) and clustered subsurface + blade-specular
/// evaluation in Realistic/Future mode (GrassFSUnified Future). Zero loop
/// iterations when no local light overlaps the blade's cell.
fn local_grass_lights(world: vec3<f32>, n: vec3<f32>, v: vec3<f32>, tip_ao: f32) -> LocalPbr {
    var result: LocalPbr;
    result.diffuse = vec3<f32>(0.0);
    result.specular = vec3<f32>(0.0);
    if (g.sun_color.w > 0.5) {
        result.diffuse = local_grid_light(world, vec3<f32>(0.0, 1.0, 0.0));
        return result;
    }
    if (g.params.x <= 0.0) {
        return result;
    }
    let span = light_span(world);
//#if STORAGE_LIGHTS
    for (var j = span.start; j < span.end; j++) {
        if (light_culled_twosided(span, j, world)) { continue; }
        let li = light_index(span, j);
        let light = lights[li];
//#else
    var cursor = lamp_cursor(world, span.end);
    for (var j = take_lamp(&cursor, world); j < span.end; j = take_lamp(&cursor, world)) {
        let light = lamp_at(j);
//#endif
        let lp = light_point(light, world);
        let to = lp - world;
        let range = light.pos_range.w;
        if (range <= 0.0) { continue; }
        let d2 = max(dot(to, to), 1e-6);
        if (d2 >= range * range) { continue; }
        let d = sqrt(d2);
        let dir = to / d;
        var atten = light_falloff(d, range);
        let kind = light.color.w;
        if (kind > 0.5) {
            let c = dot(-dir, light.dir.xyz);
            var cone: f32;
            if (kind > 1.5 && light.dir.w >= 0.9999) {
                cone = smoothstep(0.998, 0.9999, c);
            } else {
                cone = clamp((c - light.dir.w) / max(1.0 - light.dir.w, 1e-3), 0.0, 1.0);
            }
            atten *= cone * cone;
            if (kind > 1.5) {
                atten *= step(0.0, c);
            }
        }
        if (atten <= 0.0) { continue; }
        if (light.extra.w >= 0.0) {
            atten *= light_shadow(i32(light.extra.w), world);
        } else if (light.extra.z > 0.5) {
            atten *= light_occlusion(world, vec3<f32>(0.0, 1.0, 0.0), lp);
        }
        if (atten <= 0.0) { continue; }
        let surf_boost = select(0.0, sqrt(light.extra.x * light.extra.y) / max(d, 1e-3), kind > 1.5);
        let ndl = clamp(abs(dot(dir, n) + surf_boost), 0.0, 1.0);
        let blade_trans = exp2(-clamp(tip_ao, 0.0, 1.0) * mix(2.2, 0.5, abs(dir.y)));
        let lcol = light.color.rgb * blade_trans * atten;
        let vh = dir + v;
        let h = vh * inverseSqrt(max(dot(vh, vh), 1e-4));
        let half_ndl = ndl * 0.5 + 0.5;
        let back = clamp(dot(v, -dir) * (half_ndl * half_ndl * half_ndl), 0.0, 1.0);
        let nh2 = dot(n, h) * dot(n, h);
        let nh4 = nh2 * nh2;
        let hy = clamp(h.y, 0.0, 1.0);
        let hy2 = hy * hy;
        let hy4 = hy2 * hy2;
        let hy12 = hy4 * hy4 * hy4;
        result.diffuse += (vec3<f32>(back) + vec3<f32>((ndl + 0.9) * 0.5263158)) * lcol;
        result.specular += vec3<f32>((nh4 * nh4) * hy12) * lcol;
    }
    return result;
}

fn grass_blade_albedo(pal: u32) -> vec3<f32> {
    let rc = tp.p[pal * 4u + 2u];
    if (rc.w > 0.5) {
        let mean = tp.p[pal * 4u + 3u];
        let blade_base = select(vec3<f32>(194.0, 196.0, 188.0) / 255.0, mean.rgb, (u32(mean.w) & 1u) != 0u);
        return blade_base * rc.rgb;
    }
    let y = ycocg(GRASS_BLADE_COLOR);
    let yc = vec3<f32>(y.x * rc.x, rc.y * y.y - rc.z * y.z, rc.z * y.y + rc.y * y.z);
    return vec3<f32>(yc.x - yc.z + yc.y, yc.x + yc.z, yc.x - yc.z - yc.y);
}

@fragment
fn fs_grass(in: GrassOut) -> @location(0) vec4<f32> {
    if (TERRAIN_CAPTURE_ID) {
        return vec4<f32>(0.0, 1.0, 0.0, 1.0);
    }
    if (g.perf.z > 0.5) { return vec4<f32>(scene_enc(vec3<f32>(0.02, 0.03, 0.02)), 1.0); }
    let blade_base = in.blade_base;
    let cheap = TERRAIN_LOW || (g.perf.w > 0.5 && g.perf.x < 1.5);
    if (cheap) {
        let grid_n = vec3<f32>(0.0, 1.0, 0.0);
        let grid = light_grid_channels(in.world, grid_n);
        var shadow = grid.y;
        if (g.bloom.z > 0.5) {
            let visibility = sun_shadow_map(in.world);
            shadow = select(shadow, visibility, visibility >= 0.0);
        }
        let light = g.low_ambient.rgb + g.low_outdoor.rgb * grid.x * sky_gain()
            + grid_lamps(in.world, grid_n, grid_n) + in.grass_direct * shadow * sun_cover();
        var c = blade_base * light;
        var pp_g_fog = 0.0;
        if (g.fog.z > 0.5) {
            pp_g_fog = fog_amount(length(in.world - g.cam_pos.xyz));
            c = apply_fog(c, fog_rgb_at(in.world), pp_g_fog);
        }
//#if PIXEL_PROBE
        pixel_probe_push(in.clip, 7.0, 2u | select(0u, 128u, pp_g_fog > 0.001), 1.0, blade_base, 0.8, grid_n, 0.04, g.low_ambient.rgb, grid.x, g.low_outdoor.rgb * grid.x * sky_gain(), grid.y, vec3<f32>(0.0), shadow, vec3<f32>(0.0), pp_g_fog, in.grass_direct * shadow * sun_cover(), vec3<f32>(0.0), grid_lamps(in.world, grid_n, grid_n), vec3<f32>(0.0), c);
//#endif
        return vec4<f32>(scene_enc(c), 1.0);
    }
    // HQ grass: light_grid + sun_shadow + local lights (LightGrid in Soft/SM,
    // clustered subsurface + blade specular in Realistic/Future).
    let grid_n = vec3<f32>(0.0, 1.0, 0.0);
    let lg = light_grid_channels(in.world, grid_n);
    let sv = lg.x;
    var grass_shadow = 1.0;
    if (g.env_spec.z > 0.5) {
        grass_shadow = sun_visibility_with_voxel(in.world, in.world, lg.y) * sun_cover();
    }
    let grass_ambient = in.grass_ambient;
    let grass_outdoor = in.grass_outdoor;
    let to_cam = g.cam_pos.xyz - in.world;
    let cam_d = length(to_cam);
    let grass_v = to_cam / max(cam_d, 1e-6);
    let grass_local = local_grass_lights(in.world, in.normal_ao.xyz, grass_v, in.normal_ao.w);
    var grass_c = blade_base * (grass_ambient + grass_outdoor * sv + grass_local.diffuse + in.grass_direct * grass_shadow) + grass_local.specular;
    if (g.env_spec.z > 0.5) {
        let gvx = in.grass_view.x;
        let transmission = clamp(in.grass_view.z * (gvx * gvx * gvx), 0.0, 1.0);
        let gvy = clamp(in.grass_view.y, 0.0, 1.0);
        let gvy2 = gvy * gvy;
        let gvy4 = gvy2 * gvy2;
        let highlight = (gvy4 * gvy4 * gvy4) * in.grass_view.w;
        grass_c += (blade_base * transmission + vec3<f32>(highlight * sun_cover())) * g.sun_color.rgb * g.sun_dir.w * grass_shadow;
    }
    var pp_g_fog = 0.0;
    if (g.fog.z > 0.5) {
        pp_g_fog = fog_amount(cam_d);
        grass_c = apply_fog(grass_c, fog_rgb_at(in.world), pp_g_fog);
    }
//#if PIXEL_PROBE
    pixel_probe_push(in.clip, 7.0, 1u | select(0u, 128u, pp_g_fog > 0.001) | select(0u, 256u, g.bloom.z > 0.5), 1.0, blade_base, 0.8, in.normal_ao.xyz, 0.04, grass_ambient, sv, grass_outdoor * sv, lg.y, vec3<f32>(0.0), grass_shadow, vec3<f32>(0.0), pp_g_fog, in.grass_direct * grass_shadow, vec3<f32>(0.0), grass_local.diffuse, grass_local.specular, grass_c);
//#endif
    return vec4<f32>(scene_enc(grass_c), 1.0);
}

fn ycocg(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>((c.r + 2.0 * c.g + c.b) * 0.25, (c.r - c.b) * 0.5, (2.0 * c.g - c.r - c.b) * 0.25);
}

// Studio's terrain arrays are 512² (a 1024² pack drops its top level), which is
// level 1 of the 1024² layer: never finer than fp = max(|dx|, |dy|) * 1024 >= 2.
const TERRAIN_FP2_MAX: f32 = (2.0 / 1024.0) * (2.0 / 1024.0);
const TERRAIN_FP2_MIN: f32 = (1e-6 / 1024.0) * (1e-6 / 1024.0);

fn terrain_grad_scale(fp2: f32) -> f32 {
    if (fp2 < TERRAIN_FP2_MAX) {
        return (2.0 / 1024.0) * inverseSqrt(max(fp2, TERRAIN_FP2_MIN));
    }
    return 1.0;
}

/// Stage 1 of SmoothCluster FS HQ: sample only `mat_albedo` (and compute the
/// clamped mip gradients) so height-blend weights can gate Stage 2.
struct TerrainTap {
    t: vec4<f32>,
    gdx: vec2<f32>,
    gdy: vec2<f32>,
    layer: i32,
};

/// One corner's texels (SmoothCluster FS HQ reads three arrays at the
/// corner's coordinate): recoloured albedo as YCoCg, height, the normal
/// map's X / Y, roughness, metalness and the emissive mask.
struct TerrainSample {
    ycocg: vec3<f32>,
    height: f32,
    nxy: vec2<f32>,
    rough: f32,
    metal: f32,
    glow: f32,
};

// The low pipeline only needs the surface map when it draws reflections.
fn terrain_surface_cheap(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, fp2: f32, pal: u32) -> vec4<f32> {
    let layer = i32(tp.p[pal * 4u].w);
    if (layer < 0) { return vec4<f32>(0.5, 0.5, 1.0, 0.0); }
    let k = terrain_grad_scale(fp2);
    return textureSampleGrad(mat_surface, low_material_sampler, uv, layer, dx * k, dy * k);
}

fn terrain_sample_cheap(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, fp2: f32, pal: u32) -> vec3<f32> {
    let layer = i32(tp.p[pal * 4u].w);
    let rc = tp.p[pal * 4u + 2u];
    var rgb = tp.p[pal * 4u + 3u].rgb;
    var tint_mask = 0.0;
    if (layer >= 0) {
        let k = terrain_grad_scale(fp2);
        let gdx = dx * k;
        let gdy = dy * k;
        rgb = textureSampleGrad(mat_albedo, low_material_sampler, uv, layer, gdx, gdy).rgb;
        if (rc.w > 0.5) {
            tint_mask = textureSampleGrad(mat_emission, low_material_sampler, uv, layer, gdx, gdy).g;
        }
    }
    if (rc.w > 0.5) {
        return ycocg(rgb * mix(vec3<f32>(1.0), rc.rgb, tint_mask));
    }
    let y = ycocg(rgb);
    return vec3<f32>(y.x * rc.x, rc.y * y.y - rc.z * y.z, rc.z * y.y + rc.y * y.z);
}

fn terrain_tap_albedo(uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, fp2: f32, pal: u32) -> TerrainTap {
    var r: TerrainTap;
    let layer = i32(tp.p[pal * 4u].w);
    r.layer = layer;
    if (layer >= 0) {
        let k = terrain_grad_scale(fp2);
        r.gdx = dx * k;
        r.gdy = dy * k;
        r.t = textureSampleGrad(mat_albedo, studs_sampler, uv, layer, r.gdx, r.gdy);
    } else {
        r.gdx = dx;
        r.gdy = dy;
        r.t = vec4<f32>(tp.p[pal * 4u + 3u].rgb, 0.5);
    }
    return r;
}

fn terrain_finish_sample(tap: TerrainTap, uv: vec2<f32>, pal: u32, need_glow: bool) -> TerrainSample {
    var s: TerrainSample;
    let rc = tp.p[pal * 4u + 2u];
    var su = vec4<f32>(0.5, 0.5, 1.0, 0.0);
    var aux = vec2<f32>(0.0);
    if (tap.layer >= 0) {
        su = textureSampleGrad(mat_surface, studs_sampler, uv, tap.layer, tap.gdx, tap.gdy);
        if (rc.w > 0.5 || need_glow) {
            aux = textureSampleGrad(mat_emission, studs_sampler, uv, tap.layer, tap.gdx, tap.gdy).rg;
        }
    }
    // MaterialColors recolour (luma scale, chroma turn): Studio bakes it
    // into the array texels, so it blends as YCoCg.
    // A 2022 or MaterialService override layer takes CB4's tint form instead:
    // albedo × mix(1, MaterialColor, tint mask) (row 2 = colour, .w = 1; the
    // mask rides in the emission texture's green channel).
    if (rc.w > 0.5) {
        s.ycocg = ycocg(tap.t.rgb * mix(vec3<f32>(1.0), rc.rgb, aux.y));
    } else {
        let y = ycocg(tap.t.rgb);
        s.ycocg = vec3<f32>(y.x * rc.x, rc.y * y.y - rc.z * y.z, rc.z * y.y + rc.y * y.z);
    }
    s.height = tap.t.a;
    s.nxy = su.rg;
    s.rough = su.b;
    s.metal = su.a;
    s.glow = aux.x;
    return s;
}

/// A palette entry's emissive tint × strength (terrain_mat::set_emissive).
fn terrain_glow(pal: u32) -> vec3<f32> {
    let k = tp.p[pal * 4u + 1u].w;
    if (k <= 0.0) { return vec3<f32>(0.0); }
    let c = u32(tp.p[pal * 4u + 3u].w);
    let tint = 1.0 - vec3<f32>(vec3<u32>(c >> 15u, c >> 8u, c >> 1u) & vec3<u32>(127u)) / 127.0;
    return sq(tint) * k;
}

fn terrain_normal(n0: vec3<f32>, nxy: vec2<f32>, w: vec3<f32>, edge: f32, single_sample: bool) -> vec3<f32> {
    // Normal (FS HQ): the corners' normal texels blended, the bump
    // strengthened by 1/|w| (blending flattens it), in Studio's fixed frame:
    // tangent (N.z, 0, −N.x) and bitangent (0, 1, 0) for corners on axes
    // 0–7 (the XZ plane), (−N.y, N.x, 0) and (0, −N.z, N.y) for axes 8–17
    // (up and down), blended by the weights.
    let nt = nxy * 2.0 - vec2<f32>(1.0);
    let nz = sqrt(clamp(1.0 - dot(nt, nt), 0.0, 1.0));
    let w_gain = select(inverseSqrt(max(dot(w, w), 1e-4)), 1.0, single_sample);
    let nb = normalize((vec3<f32>(nt, nz) - vec3<f32>(0.0, 0.0, 1.0)) * w_gain + vec3<f32>(0.0, 0.0, 1.0));
    let tan = mix(vec3<f32>(n0.z, 0.0, -n0.x), vec3<f32>(-n0.y, n0.x, 0.0), edge);
    let bit = mix(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, -n0.z, n0.y), edge);
    return normalize(tan * nb.x + bit * nb.y + n0 * nb.z);
}

// One palette entry per material face. Interpolate rain coverage across
// a material boundary rather than turning a whole triangle wet or dry.
fn terrain_response(rel: vec3<f32>, n: vec3<f32>, geo_n: vec3<f32>, v: vec3<f32>,
                    palette: vec3<u32>, w: vec3<f32>, grain: f32, metal: f32,
                    sky: f32, spec: f32) -> SurfaceLobes {
    var moisture = 0.0;
    if (g.reflection.z > 0.0 && geo_n.y > 0.0) {
        let slots = palette / vec3<u32>(3u);
        let dry = (vec3<u32>(REFLECTION_TERRAIN_DRY) >> slots) & vec3<u32>(1u);
        moisture = g.reflection.z * clamp(1.0 - dot(vec3<f32>(dry), w), 0.0, 1.0);
    }
    return surface_response(rel, 0u, false, moisture, n, geo_n, v, ENV_ROUGH_BASE + ENV_ROUGH_SCALE * grain,
        grain, spec, vec4<f32>(0.0), sky, metal, vec2<f32>(0.0));
}

override TERRAIN_LOW: bool = false;

fn terrain_shade(in: TerrainOut) -> vec4<f32> {
    let in_world = in.t0.xyz;
    let in_normal = in.t1.xyz;
    let in_uv2 = vec2<f32>(in.t0.w, in.t1.w);
    let in_bary = vec3<f32>(in.bary.x, in.bary.y, max(1.0 - in.bary.x - in.bary.y, 0.0));
    let in_palette = vec3<u32>(round(in.palette));
    let in_axis = vec3<u32>(round(in.axis));
    let in_rnd = vec3<u32>(round(in.rnd));
    // Opt-in capture: same animated geometry, rasterizer and depth writes.
    // Red = exposed terrain, green = decoration blade. No lighting inference.
    if (TERRAIN_CAPTURE_ID) {
        return vec4<f32>(1.0, 0.0, 0.0, 1.0);
    }
    // ROBLOX_EDITOR_PROBE_FLAT (see part_shade).
    if (g.perf.z > 0.5) { return vec4<f32>(0.02, 0.03, 0.02, 1.0); }
    let n0 = normalize(in_normal);
    // Keep derivatives in uniform control flow before any non-uniform branch.
    let d0x = dpdx(in.uv01.xy);
    let d0y = dpdy(in.uv01.xy);
    let d1x = dpdx(in.uv01.zw);
    let d1y = dpdy(in.uv01.zw);
    let d2x = dpdx(in_uv2);
    let d2y = dpdy(in_uv2);
    let cheap = TERRAIN_LOW || (g.perf.w > 0.5 && g.perf.x < 1.5);
    let a0 = tp.p[in_palette.x * 4u];
    let same_mat = in_palette.x == in_palette.y && in_palette.y == in_palette.z
        && in_axis.x == in_axis.y && in_axis.y == in_axis.z;
    let d0_fp2 = max(dot(d0x, d0x), dot(d0y, d0y));
    var far = 1.0;
    if (d0_fp2 < (1.0 / 49.0)) {
        far = min(sqrt(d0_fp2) * 7.0, 1.0);
    }
    let single_sample = same_mat && (
        (in_rnd.x == in_rnd.y && in_rnd.y == in_rnd.z)
        || (a0.y == 0.0 && a0.z == 0.0)
        || i32(a0.w) < 0
        || far >= 1.0
    );
    // The low terrain variant blends authored albedo using the triangulated
    // weights, and lights the geometric normal with the same grids as parts.
    if (cheap) {
        var yc = vec3<f32>(0.0);
        if (single_sample) {
            yc = terrain_sample_cheap(in.uv01.xy, d0x, d0y, d0_fp2, in_palette.x);
        } else {
            if (in_bary.x > 0.0) {
                yc += terrain_sample_cheap(in.uv01.xy, d0x, d0y, d0_fp2, in_palette.x) * in_bary.x;
            }
            if (in_bary.y > 0.0) {
                let d1_fp2 = max(dot(d1x, d1x), dot(d1y, d1y));
                yc += terrain_sample_cheap(in.uv01.zw, d1x, d1y, d1_fp2, in_palette.y) * in_bary.y;
            }
            if (in_bary.z > 0.0) {
                let d2_fp2 = max(dot(d2x, d2x), dot(d2y, d2y));
                yc += terrain_sample_cheap(in_uv2, d2x, d2y, d2_fp2, in_palette.z) * in_bary.z;
            }
        }
        let albedo = vec3<f32>(yc.x - yc.z + yc.y, yc.x + yc.z, yc.x - yc.z - yc.y);
        let grid = light_grid_channels(in_world, n0);
        let direct = max(dot(n0, normalize(g.sun_dir.xyz)), 0.0);
        var shadow = grid.y;
        if (g.bloom.z > 0.5 && direct > 0.0) {
            let visibility = sun_shadow_map(in_world);
            shadow = select(shadow, visibility, visibility >= 0.0);
        }
        let sun = g.sun_color.rgb * g.sun_dir.w * direct * shadow;
        let light = g.ambient.rgb + g.outdoor.rgb * grid.x * sky_gain()
            + grid_lamps(in_world, n0, n0) + sun * sun_cover();
        var c = albedo * albedo * light;
        if (ENC_OUT && g.reflection.w > 0.0) {
            var surface = vec4<f32>(0.0);
            if (single_sample) {
                surface = terrain_surface_cheap(in.uv01.xy, d0x, d0y, d0_fp2, in_palette.x);
            } else {
                if (in_bary.x > 0.0) {
                    surface += terrain_surface_cheap(in.uv01.xy, d0x, d0y, d0_fp2, in_palette.x) * in_bary.x;
                }
                if (in_bary.y > 0.0) {
                    let fp2 = max(dot(d1x, d1x), dot(d1y, d1y));
                    surface += terrain_surface_cheap(in.uv01.zw, d1x, d1y, fp2, in_palette.y) * in_bary.y;
                }
                if (in_bary.z > 0.0) {
                    let fp2 = max(dot(d2x, d2x), dot(d2y, d2y));
                    surface += terrain_surface_cheap(in_uv2, d2x, d2y, fp2, in_palette.z) * in_bary.z;
                }
            }
            let grain = surface.b;
            let metal = surface.a;
            let nxy = surface.rg;
            let edge = dot(select(vec3<f32>(0.0), vec3<f32>(1.0), in_axis > vec3<u32>(7u)), in_bary);
            let n = terrain_normal(n0, nxy, in_bary, edge, single_sample);
            let rel = in_world - g.cam_pos.xyz;
            let v = normalize(-rel);
            let scale = g.sky_grad[1].w * clamp(1.0 - length(rel) * g.env_spec.x, 0.0, 1.0);
            let lobe = terrain_response(rel, n, n0, v, in_palette, in_bary, grain, metal, grid.x, scale);
            let f0 = mix(vec3<f32>(0.04), albedo * albedo, metal);
            var lamp_spec = vec3<f32>(0.0);
            if (lobe.lamp.wet > 0.0) {
                c *= 1.0 - lobe.absorption;
                let local = grid_pbr(in_world, n0, n, v, lobe.lamp, f0, 1.0 - metal);
                lamp_spec = local.specular * select(lobe.lamp.wet, 1.0, g.sun_color.w > 0.5);
            }
            let f = mix(f0, vec3<f32>(1.0), pow(1.0 - clamp(dot(v, n), 0.0, 1.0), 5.0));
            c = mix(c, lobe.base.rgb, clamp(f * (lobe.base.a * scale) + vec3<f32>(lobe.film), vec3<f32>(0.0), vec3<f32>(1.0))) + lamp_spec;
        }
        if (g.fog.z > 0.5) {
            c = apply_fog(c, fog_rgb_at(in_world), fog_amount(length(in_world - g.cam_pos.xyz)));
        }
        return vec4<f32>(c, 1.0);
    }
    // Stage 1 (FS HQ): tap only mat_albedo to get heights, compute height-blend
    // weights, then Stage 2 fetches mat_surface / mat_emission and runs ycocg
    // only for corners with w[k] > 0.
    let b0 = tp.p[in_palette.x * 4u + 1u];
    let tap0 = terrain_tap_albedo(in.uv01.xy, d0x, d0y, d0_fp2, in_palette.x);
    var w = in_bary;
    var yc = vec3<f32>(0.0);
    var nxy = vec2<f32>(0.0);
    var rough_tex = 0.0;
    var glow_tex = 0.0;
    var glow_k = terrain_glow(in_palette.x);
    var metal = 0.0;
    var edge = f32(in_axis.x > 7u);
    if (single_sample) {
        let s0 = terrain_finish_sample(tap0, in.uv01.xy, in_palette.x, any(glow_k > vec3<f32>(0.0)));
        yc = s0.ycocg;
        nxy = s0.nxy;
        rough_tex = s0.rough;
        glow_tex = s0.glow;
        metal = s0.metal;
    } else {
        let b1 = tp.p[in_palette.y * 4u + 1u];
        let b2 = tp.p[in_palette.z * 4u + 1u];
        let d1_fp2 = max(dot(d1x, d1x), dot(d1y, d1y));
        let d2_fp2 = max(dot(d2x, d2x), dot(d2y, d2y));
        let tap1 = terrain_tap_albedo(in.uv01.zw, d1x, d1y, d1_fp2, in_palette.y);
        let tap2 = terrain_tap_albedo(in_uv2, d2x, d2y, d2_fp2, in_palette.z);
        // Height blend (FS HQ): each corner's height remapped and weighted by its
        // barycentric; the highest wins over a softness of bary · sharpness; back
        // to plain barycentrics as the texture gets small on screen.
        let h = in_bary * vec3<f32>(
            clamp(tap0.t.a * b0.x + b0.y, 0.0, 1.0),
            clamp(tap1.t.a * b1.x + b1.y, 0.0, 1.0),
            clamp(tap2.t.a * b2.x + b2.y, 0.0, 1.0),
        );
        let soft = max(dot(in_bary, vec3<f32>(b0.z, b1.z, b2.z)), 1e-4);
        w = clamp((h - vec3<f32>(max(h.y, h.z), max(h.x, h.z), max(h.x, h.y)) + 0.5 * soft) / soft,
            vec3<f32>(0.0), vec3<f32>(1.0));
        w = w / max(w.x + w.y + w.z, 1e-4);
        w = mix(w, in_bary, far);
        glow_k = glow_k * in_bary.x + terrain_glow(in_palette.y) * in_bary.y + terrain_glow(in_palette.z) * in_bary.z;
        let need_glow = any(glow_k > vec3<f32>(0.0));
        if (w.x > 0.0) {
            let s0 = terrain_finish_sample(tap0, in.uv01.xy, in_palette.x, need_glow);
            yc += s0.ycocg * w.x;
            nxy += s0.nxy * w.x;
            rough_tex += s0.rough * w.x;
            glow_tex += s0.glow * w.x;
            metal += s0.metal * w.x;
        }
        if (w.y > 0.0) {
            let s1 = terrain_finish_sample(tap1, in.uv01.zw, in_palette.y, need_glow);
            yc += s1.ycocg * w.y;
            nxy += s1.nxy * w.y;
            rough_tex += s1.rough * w.y;
            glow_tex += s1.glow * w.y;
            metal += s1.metal * w.y;
        }
        if (w.z > 0.0) {
            let s2 = terrain_finish_sample(tap2, in_uv2, in_palette.z, need_glow);
            yc += s2.ycocg * w.z;
            nxy += s2.nxy * w.z;
            rough_tex += s2.rough * w.z;
            glow_tex += s2.glow * w.z;
            metal += s2.metal * w.z;
        }
        edge = dot(vec3<f32>(vec3<u32>(in_axis.x, in_axis.y, in_axis.z) > vec3<u32>(7u)), w);
    }
    // Albedo: the corners' YCoCg texels blended, then R = Y − Cg + Co,
    // G = Y + Cg, B = Y − Cg − Co, unclamped (squared below).
    var albedo = vec3<f32>(yc.x - yc.z + yc.y, yc.x + yc.z, yc.x - yc.z - yc.y);
    let n = terrain_normal(n0, nxy, w, edge, single_sample);
    let rough = 0.089 + 0.911 * rough_tex;
    // Emission (FS HQ: Σ bary × the material's emissive tint × strength,
    // × the blended mask).
    let glow = glow_k * glow_tex;
    let base = albedo * albedo;

    let l = normalize(g.sun_dir.xyz);
    let ndl = max(dot(n, l), 0.0);
    // The light grid's skylight (.x) and coarse sun (.y) in a single 3D lookup.
    // Bound terrain FS event271 _1136: world - Lamp0Dir * bits981668463
    // before both cascade selection and matrix lookup.
    let lg = light_grid_channels(in_world, n0);
    let sv = lg.x;
    let cover = sun_cover();
    let visible = sun_visibility_with_voxel(in_world,
        in_world + g.sun_dir.xyz * bitcast<f32>(981668463u), lg.y) * cover;
    let shadow = select(1.0, visible, ndl > 0.0);
    // FS HQ blends dielectric F0 with the squared albedo by metalness.
    // Apply the environment BRDF (PrecomputedBRDF at roughness,
    // N·V), the sun's Schlick Fresnel at L·H; both take their share from the
    // diffuse light, scaled by EnvironmentSpecularScale (fading with distance).
    let to_cam = g.cam_pos.xyz - in_world;
    let cam_d = length(to_cam);
    let v = to_cam / max(cam_d, 1e-6);
    let nv = max(dot(n, v), 1e-4);
    let fade = clamp(1.0 - cam_d * g.env_spec.x, 0.0, 1.0);
    let sS = g.sky_grad[1].w * fade;
    let f0 = mix(vec3<f32>(0.04), base, metal);
    var fe = vec3<f32>(0.0);
    if (sS > 0.0) {
        let ab = brdf_ab(rough, nv);
        fe = (f0 * ab.x + ab.y) / max(ab.x + ab.y, 1e-4);
    }
    let hv = normalize(v + l);
    let vh = dot(l, hv);
    let f1 = 1.0 - clamp(vh, 0.0, 1.0);
    let f2 = f1 * f1;
    let e5 = f2 * f2 * f1;
    let fr = e5 + f0 * (1.0 - e5);
    let sky_diffuse = (1.0 - fe * sS) * env_cube(n, sv);
    let sun_diffuse = (1.0 - fr * sS) * g.sun_color.rgb * g.sun_dir.w * ndl * shadow;
    var light = (sky_diffuse + sun_diffuse) * (1.0 - metal)
        + g.ambient.rgb + g.outdoor.rgb * sv * sky_gain() + glow;
    // The Voxel terrain path lights back faces with Lamp1; EVSM ShadowMap and
    // Realistic terrain passes only read Lamp0.
    if (g.sun_color.w > 0.5 && g.env_spec.z <= 0.5) {
        light += g.lamp1.rgb * max(-dot(n, l), 0.0);
    }
    var lobe = dry_surface(n, rough);
    if (ENC_OUT && g.reflection.w > 0.0) {
        lobe = terrain_response(in_world - g.cam_pos.xyz, n, n0, v, in_palette, w, rough_tex, metal, sv, sS);
    }
    let terrain_local = local_pbr(in_world, select(n, n0, g.sun_color.w > 0.5), v, lobe.lamp, f0, 1.0 - metal, sS);
    light += terrain_local.diffuse;
    var c = base * light * (1.0 - lobe.absorption);
    // Sun highlight: GGX (a = roughness⁴), and the prefiltered environment
    // along the reflection at mip roughness × 5.
    let gloss = lobe.lamp.rough;
    let a2 = gloss * gloss * gloss * gloss;
    let nh = max(dot(lobe.lamp.normal, hv), 0.001);
    let dd = nh * nh * (a2 - 1.0) + 1.0;
    let spec = fr * (a2 + a2 * a2) / (dd * dd * (vh * 3.0 + 0.5) * (nh * 0.75 + 0.25));
    let spec_cover = cover * select(cover, 1.0, g.sun_color.w > 0.5);
    let incidence = max(dot(lobe.lamp.normal, l), 0.0);
    let terrain_sun_spec = g.sun_color.rgb * g.sun_dir.w * spec * incidence * visible * fade * spec_cover;
    let terrain_local_spec = terrain_local.specular * fade;
    var terrain_env_spec = vec3<f32>(0.0);
    if (sS > 0.0) {
        let env = env_reflect(reflect(-v, n), rough, sv, false);
        terrain_env_spec = mix(env, lobe.base.rgb, lobe.base.a) * fe * sS;
    }
    c += terrain_sun_spec;
    c += terrain_env_spec;
    c = mix(c, lobe.base.rgb + terrain_sun_spec, lobe.film) + terrain_local_spec;
    var pp_t_fog = 0.0;
    if (g.fog.z > 0.5) {
        pp_t_fog = fog_amount(cam_d);
        c = apply_fog(c, fog_rgb_at(in_world), pp_t_fog);
    }
//#if PIXEL_PROBE
    let pp_t_flags = 1u | 64u | select(0u, 128u, pp_t_fog > 0.001) | select(0u, 256u, g.bloom.z > 0.5);
    pixel_probe_push(in.clip, 4.0, pp_t_flags, 1.0, base, rough, n, (f0.r + f0.g + f0.b) / 3.0, g.ambient.rgb, sv, g.outdoor.rgb * sv * sky_gain(), lg.y, sky_diffuse * (1.0 - metal), shadow, terrain_env_spec, pp_t_fog, sun_diffuse * (1.0 - metal), terrain_sun_spec, terrain_local.diffuse, terrain_local_spec, c);
//#endif
    if (g.sky_rot.z > 3.5) {
        // ROBLOX_EDITOR_SHADE_DEBUG=skylight: the sky a point sees.
        c = vec3<f32>(sv);
    }
    return vec4<f32>(c, 1.0);
}

@fragment
fn fs_terrain(in: TerrainOut) -> @location(0) vec4<f32> {
    return terrain_shade(in);
}

@fragment
fn fs_terrain_enc(in: TerrainOut) -> @location(0) vec4<f32> {
    if (TERRAIN_CAPTURE_ID) {
        return vec4<f32>(1.0, 0.0, 0.0, 1.0);
    }
    ENC_OUT = true;
    DITHER_OUT = true;
    FRAG_XY = in.clip.xy;
    return vec4<f32>(scene_enc(terrain_shade(in).rgb), 1.0);
}

struct SunPass {
    vp: mat4x4<f32>,
    rect: vec4<f32>,
    hw: array<vec4<f32>, 3>,
    vw: array<vec4<f32>, 2>,
    vo: vec4<f32>,
    // The cascade's sphere centre (sun_shadow.rs PassRaw.centre).
    centre: vec4<f32>,
};
@group(1) @binding(0) var<uniform> sunp: SunPass;

struct TerrainShadowOut {
    @builtin(position) clip: vec4<f32>,
};

// True when the shadow depth pipeline uses hardware per-fragment depth clamping
// (`unclipped_depth: true`). Per-vertex near clamping warps giant triangles like
// the Baseplate so their interpolated z exceeds 1.0 and gets far-clipped.
override SHADOW_DEPTH_CLAMP: bool = false;

@vertex
fn vs_terrain_shadow(@location(0) pos: vec3<f32>) -> TerrainShadowOut {
    var o: TerrainShadowOut;
    o.clip = sunp.vp * vec4<f32>(pos - sunp.centre.xyz, 1.0);
    if (!SHADOW_DEPTH_CLAMP) {
        o.clip.z = max(o.clip.z, 0.0);
    }
    return o;
}

@vertex
fn vs_grass_shadow(v: GrassIn) -> TerrainShadowOut {
    var o: TerrainShadowOut;
    o.clip = sunp.vp * vec4<f32>(grass_position_from(v, false, sunp.centre.xyz) - sunp.centre.xyz, 1.0);
    if (!SHADOW_DEPTH_CLAMP) {
        o.clip.z = max(o.clip.z, 0.0);
    }
    return o;
}

// ------------------------------------------------------------- shadows

// One cascade of the sun's shadow (sun_shadow.rs): depth along the light,
// casters nearer the sun than the cascade's box flattened onto its near
// plane (Studio's Pass_CastShadowsPancaked).

struct ShadowOut {
    @builtin(position) clip: vec4<f32>,
};

struct ShadowCutoutOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) alpha: f32,
    @location(2) @interpolate(flat) pixelated: f32,
};

// Whether an instance stays out of the sun's shadow: CastShadow false
// (render.rs NO_SHADOW_BIT), or part alpha below SHADOW_CASTER_MIN_ALPHA.
fn no_sun_cast(v: PartIn) -> bool {
    return ((u32(round(v.extra.y)) >> 19u) & 1u) == 1u || v.color.a < SHADOW_CASTER_MIN_ALPHA;
}

@vertex
fn vs_shadow(v: PartIn) -> ShadowOut {
    var o: ShadowOut;
    o.clip = sunp.vp * vec4<f32>(part_rel(v, sunp.centre.xyz), 1.0);
    if (!SHADOW_DEPTH_CLAMP) {
        o.clip.z = max(o.clip.z, 0.0);
    }
    // Not a caster: outside the clip box, so the part casts nothing.
    if (no_sun_cast(v)) {
        o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    return o;
}

@vertex
fn vs_shadow_cutout(v: PartIn) -> ShadowCutoutOut {
    var o: ShadowCutoutOut;
    o.clip = sunp.vp * vec4<f32>(part_rel(v, sunp.centre.xyz), 1.0);
    if (!SHADOW_DEPTH_CLAMP) {
        o.clip.z = max(o.clip.z, 0.0);
    }
    o.uv = v.uv * v.uvt.xy + select(v.uvt.zw, vec2<f32>(0.0), v.uvt.w < 0.0);
    o.alpha = select(1.0, -v.vcol.a - 1.0, v.vcol.a < -0.5) * v.color.a;
    let extra_y = u32(round(v.extra.y));
    o.pixelated = f32((extra_y >> 23u) & 1u);
    if (((extra_y >> 19u) & 1u) == 1u) {
        o.clip = vec4<f32>(2.0, 2.0, 2.0, 1.0);
    }
    return o;
}

@fragment
fn fs_shadow_cutout(i: ShadowCutoutOut) {
    // Discard where texture alpha * part alpha < SHADOW_CASTER_MIN_ALPHA.
    let udx = dpdx(i.uv);
    let udy = dpdy(i.uv);
    let suv = select(i.uv, pixelated_uv(i.uv, udx, udy, textureDimensions(shadow_tex)), i.pixelated > 0.5);
    if (textureSampleGrad(shadow_tex, shadow_tex_sampler, suv, udx, udy).a * i.alpha < SHADOW_CASTER_MIN_ALPHA) {
        discard;
    }
}

// ---------------------------------------------------------------- lines

struct LineIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct LineOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) world: vec3<f32>,
};

@vertex
fn vs_line(v: LineIn) -> LineOut {
    var o: LineOut;
    o.clip = g.view_proj * vec4<f32>(v.pos - g.cam_pos.xyz, 1.0);
    o.color = v.color;
    o.world = v.pos;
    return o;
}

struct LineFrag {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

// Flags in the vertex alpha (viewport.rs): a ≥ 2 = no distance fade (a
// WireframeHandleAdornment), a ≥ 4 = always on top (drawn at the nearest
// depth, reverse-Z 1.0).
@fragment
fn fs_line(in: LineOut) -> LineFrag {
    var o: LineFrag;
    var a = in.color.a;
    o.depth = in.clip.z;
    var fade = 1.0;
    if (a >= 3.5) {
        a = a - 4.0;
        o.depth = 1.0;
    } else if (a >= 1.5) {
        a = a - 2.0;
    } else {
        let d = length(in.world - g.cam_pos.xyz);
        fade = 1.0 - clamp((d - 80.0) / 260.0, 0.0, 1.0);
    }
    o.color = vec4<f32>(scene_enc(sq(in.color.rgb)), a * fade);
    return o;
}

struct WireOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_part_wireframe(v: PartIn) -> WireOut {
    var o: WireOut;
    let rel = part_rel(v, g.cam_pos.xyz);
    o.clip = g.view_proj * vec4<f32>(rel, 1.0);
    o.clip.z = o.clip.z * (1.0 + v.size.w);
    var col = v.color;
    if (v.vcol.a > 0.5) {
        col = vec4<f32>(sq(v.vcol.rgb), v.color.a);
    } else if (v.vcol.a < -0.5) {
        col = vec4<f32>(col.rgb * sq(v.vcol.rgb), v.color.a * (-v.vcol.a - 1.0));
    }
    o.color = col;
    return o;
}

@vertex
fn vs_terrain_wireframe(v: TerrainSolidIn) -> WireOut {
    var o: WireOut;
    o.clip = g.view_proj * vec4<f32>(v.pos - g.cam_pos.xyz, 1.0);
    let col = tp.p[v.palette.x * 4u + 3u].rgb;
    o.color = vec4<f32>(sq(col), 1.0);
    return o;
}

@vertex
fn vs_terrain_water_wireframe(@location(0) pos: vec3<f32>) -> WireOut {
    var o: WireOut;
    o.clip = g.view_proj * vec4<f32>(pos - g.cam_pos.xyz, 1.0);
    o.color = vec4<f32>(0.015, 0.14, 0.16, 0.99);
    return o;
}

@fragment
fn fs_wireframe(in: WireOut) -> @location(0) vec4<f32> {
    if (in.color.a <= 0.001) {
        discard;
    }
    return vec4<f32>(scene_enc(in.color.rgb), clamp(in.color.a, 0.2, 1.0));
}

// ------------------------------------------------------- final image

@group(1) @binding(0) var hdr_tex: texture_2d<f32>;
@group(1) @binding(1) var hdr_sampler: sampler;

struct PostOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_post(@builtin(vertex_index) i: u32) -> PostOut {
    let x = f32(i32(i & 1u) * 4 - 1);
    let y = f32(i32(i >> 1u) * 4 - 1);
    var o: PostOut;
    o.pos = vec4<f32>(x, y, 0.0, 1.0);
    o.uv = vec2<f32>(x * 0.5 + 0.5, 0.5 - y * 0.5);
    return o;
}

// Studio DownSampleGjoelLinearFS -> DownSampleGjoelMipFS -> UpSampleTentFS.
// CPU size/resolution level selection: Studio.
@group(1) @binding(2) var bloom_tex: texture_2d<f32>;

fn bloom_source(hdr: vec3<f32>) -> vec3<f32> {
    // Studio's encoded scene target clamps sqrt(linear * 0.25) to
    // [0, 1] (DefaultUnifiedNeonFS.1); bloom decodes it as 4 * rgb².
    // Our floating-point scene target needs the equivalent range limit.
    let c = clamp(hdr, vec3<f32>(0.0), vec3<f32>(4.0));
    let m = max(c.r, max(c.g, c.b));
    if (m <= g.bloom.x) {
        return vec3<f32>(0.0);
    }
    // DownSampleGjoelLinearFS retains the linear channel ratios when
    // extracting the amount over threshold; taking another square root
    // here washed the recovered Neon emission toward white.
    return (c / (m + 0.001)) * (m - g.bloom.x);
}

// Filter the encoded scene, then decode, as Studio's UNORM scene target does.
fn bloom_scene_sample(uv: vec2<f32>) -> vec3<f32> {
    let dim = vec2<i32>(textureDimensions(hdr_tex));
    let p = uv * vec2<f32>(dim) - vec2<f32>(0.5);
    let base = vec2<i32>(floor(p));
    let f = fract(p);
    var taps: array<vec3<f32>,4>;
    for(var i=0;i<4;i++) {
        let q = clamp(base+vec2<i32>(i&1,i>>1),vec2<i32>(0),dim-vec2<i32>(1));
        taps[i] = sqrt(clamp(textureLoad(hdr_tex,q,0).rgb*g.params.y*0.25,vec3<f32>(0.0),vec3<f32>(1.0)));
    }
    let encoded = mix(mix(taps[0],taps[1],f.x),mix(taps[2],taps[3],f.x),f.y);
    return 4.0*encoded*encoded;
}

// DownSampleGjoel8UVVS + DownSampleGjoelLinearFS: nine bilinear
// samples are decoded and averaged BEFORE thresholding. The source is the
// encoded pre-tone scene (4 * rgb²), represented here directly as linear HDR.
@fragment
fn fs_bloom_bright(in: PostOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(hdr_tex));
    let offsets = array<vec2<f32>, 9>(
        vec2<f32>(0.0), vec2<f32>(0.75, 0.0), vec2<f32>(-0.75, 0.0),
        vec2<f32>(0.0, 0.75), vec2<f32>(0.0, -0.75),
        vec2<f32>(0.70512277, 0.70512277), vec2<f32>(-0.70512277, -0.70512277),
        vec2<f32>(0.70512277, -0.70512277), vec2<f32>(-0.70512277, 0.70512277));
    var scene = vec3<f32>(0.0);
    for (var k = 0; k < 9; k++) {
        // (offsets in the half-resolution target's texels: CB1[0].zw)
        let uv = clamp(in.uv + offsets[k] * texel * 2.0, texel * 0.5, vec2<f32>(1.0) - texel * 0.5);
        scene += bloom_scene_sample(uv);
    }
    return vec4<f32>(bloom_source(scene / 9.0), 1.0);
}

// Linear pyramid levels use the same nine-tap pattern without decode or threshold.
// Every pyramid pass offsets its taps in its render TARGET's texels
// (CB1[0].zw is the target's 1/size: DownSampleGjoel8UVVS ±0.75, UpSampleTentFS
// ±2), i.e. ±1.5 source texels down and ±1 source texel up. Read as source
// texels the glow came out twice as wide per level; in the target's it matches
// Studio's capture of corpus/bloom.rbxlx (863x675) within 3 levels at every
// distance (4-stud ball +12 px: 73 vs 71, +16: 33 vs 32).

@fragment fn fs_bloom_down(in: PostOut) -> @location(0) vec4<f32> {
    let t = 1.0 / vec2<f32>(textureDimensions(hdr_tex));
    var c = textureSampleLevel(hdr_tex, hdr_sampler, in.uv, 0.0).rgb;
    if (TERRAIN_CAPTURE_ID) { return vec4<f32>(c, 1.0); }
    let offsets = array<vec2<f32>,8>(vec2<f32>(0.75,0.0),vec2<f32>(-0.75,0.0),vec2<f32>(0.0,0.75),vec2<f32>(0.0,-0.75),vec2<f32>(0.70512277),vec2<f32>(-0.70512277),vec2<f32>(0.70512277,-0.70512277),vec2<f32>(-0.70512277,0.70512277));
    for(var i=0;i<8;i++){ c += textureSampleLevel(hdr_tex,hdr_sampler,clamp(in.uv+offsets[i]*t*2.0,t*0.5,vec2<f32>(1.0)-t*0.5),0.0).rgb; }
    return vec4<f32>(c/9.0,1.0);
}
@fragment fn fs_bloom_up(in: PostOut) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(bloom_tex));
    let dim = vec2<f32>(textureDimensions(hdr_tex));
    let lod = min(5.999,3.0+max(-1.0,log2(sqrt(full.x*full.y/2073600.0))+max(0.0,log2(g.bloom.y/7.0))));
    let level = round(log2(full.x/dim.x));
    let weight = select(1.0,fract(lod),level >= floor(lod)-0.1);
    let t = 1.0 / dim;
    var c = vec3<f32>(0.0);
    for(var y=-1;y<=1;y++){for(var x=-1;x<=1;x++){
        let w = select(1.0,2.0,x==0)*select(1.0,2.0,y==0);
        let uv = clamp(in.uv+vec2<f32>(f32(x),f32(y))*t,0.5/dim,vec2<f32>(1.0)-0.5/dim);
        c += textureSampleLevel(hdr_tex,hdr_sampler,uv,0.0).rgb*w;
    }}
    return vec4<f32>(c*(weight/16.0),1.0);
}

// Studio BokehFarCoCFS: 45 taps on four rings, radius 0.014 *
// intensity * CoC squared, aspect corrected; reject foreground taps.
const DOF_DISK: array<vec2<f32>, 45> = array<vec2<f32>, 45>(
vec2<f32>(0.22490672767162322998046875, 0.16340430080890655517578125),
    vec2<f32>(-0.085906721651554107666015625, 0.2643937170505523681640625),
    vec2<f32>(-0.27799999713897705078125, 3.4044057403885696227487100973264e-17),
    vec2<f32>(-0.085906721651554107666015625, -0.2643937170505523681640625),
    vec2<f32>(0.22490672767162322998046875, -0.16340430080890655517578125),
    vec2<f32>(0.540000021457672119140625, 0.0),
    vec2<f32>(0.436869204044342041015625, 0.3174040615558624267578125),
    vec2<f32>(0.16686917841434478759765625, 0.5135705471038818359375),
    vec2<f32>(-0.16686917841434478759765625, 0.5135705471038818359375),
    vec2<f32>(-0.436869204044342041015625, 0.3174040615558624267578125),
    vec2<f32>(-0.540000021457672119140625, 6.6128748929759884316731399778178e-17),
    vec2<f32>(-0.436869204044342041015625, -0.3174040615558624267578125),
    vec2<f32>(-0.16686917841434478759765625, -0.5135705471038818359375),
    vec2<f32>(0.16686917841434478759765625, -0.5135705471038818359375),
    vec2<f32>(0.436869204044342041015625, -0.3174040615558624267578125),
    vec2<f32>(0.7651021480560302734375, 0.18858073651790618896484375),
    vec2<f32>(0.58982646465301513671875, 0.522540628910064697265625),
    vec2<f32>(0.279428660869598388671875, 0.7367928028106689453125),
    vec2<f32>(-0.094982899725437164306640625, 0.78225457668304443359375),
    vec2<f32>(-0.4476350247859954833984375, 0.64851129055023193359375),
    vec2<f32>(-0.6977393627166748046875, 0.3662018477916717529296875),
    vec2<f32>(-0.78799998760223388671875, 4.4644126152591019802973182351025e-16),
    vec2<f32>(-0.6977393627166748046875, -0.3662018477916717529296875),
    vec2<f32>(-0.4476350247859954833984375, -0.64851129055023193359375),
    vec2<f32>(-0.094982899725437164306640625, -0.78225457668304443359375),
    vec2<f32>(0.279428660869598388671875, -0.7367928028106689453125),
    vec2<f32>(0.58982646465301513671875, -0.522540628910064697265625),
    vec2<f32>(0.7651021480560302734375, -0.18858073651790618896484375),
    vec2<f32>(1.0, 0.0),
    vec2<f32>(0.93247222900390625, 0.3612416684627532958984375),
    vec2<f32>(0.73900890350341796875, 0.673695623874664306640625),
    vec2<f32>(0.4457383453845977783203125, 0.8951632976531982421875),
    vec2<f32>(0.09226836264133453369140625, 0.995734155178070068359375),
    vec2<f32>(-0.273662984371185302734375, 0.961825668811798095703125),
    vec2<f32>(-0.602634608745574951171875, 0.798017203807830810546875),
    vec2<f32>(-0.850217163562774658203125, 0.52643215656280517578125),
    vec2<f32>(-0.9829730987548828125, 0.18374951183795928955078125),
    vec2<f32>(-0.9829730987548828125, -0.18374951183795928955078125),
    vec2<f32>(-0.850217163562774658203125, -0.52643215656280517578125),
    vec2<f32>(-0.602634608745574951171875, -0.798017203807830810546875),
    vec2<f32>(-0.273662984371185302734375, -0.961825668811798095703125),
    vec2<f32>(0.09226836264133453369140625, -0.995734155178070068359375),
    vec2<f32>(0.4457383453845977783203125, -0.8951632976531982421875),
    vec2<f32>(0.73900890350341796875, -0.673695623874664306640625),
    vec2<f32>(0.93247222900390625, -0.3612416684627532958984375));
const DOF_CHEAP_DISK: array<vec2<f32>, 27> = array<vec2<f32>, 27>(
    vec2<f32>(0.5400000215, 0),
    vec2<f32>(0.436869204, 0.3174040616),
    vec2<f32>(0.1668691784, 0.5135705471),
    vec2<f32>(-0.1668691784, 0.5135705471),
    vec2<f32>(-0.436869204, 0.3174040616),
    vec2<f32>(-0.5400000215, 6.612874893e-17),
    vec2<f32>(-0.436869204, -0.3174040616),
    vec2<f32>(-0.1668691784, -0.5135705471),
    vec2<f32>(0.1668691784, -0.5135705471),
    vec2<f32>(0.436869204, -0.3174040616),
    vec2<f32>(1, 0),
    vec2<f32>(0.932472229, 0.3612416685),
    vec2<f32>(0.7390089035, 0.6736956239),
    vec2<f32>(0.4457383454, 0.8951632977),
    vec2<f32>(0.09226836264, 0.9957341552),
    vec2<f32>(-0.2736629844, 0.9618256688),
    vec2<f32>(-0.6026346087, 0.7980172038),
    vec2<f32>(-0.8502171636, 0.5264321566),
    vec2<f32>(-0.9829730988, 0.1837495118),
    vec2<f32>(-0.9829730988, -0.1837495118),
    vec2<f32>(-0.8502171636, -0.5264321566),
    vec2<f32>(-0.6026346087, -0.7980172038),
    vec2<f32>(-0.2736629844, -0.9618256688),
    vec2<f32>(0.09226836264, -0.9957341552),
    vec2<f32>(0.4457383454, -0.8951632977),
    vec2<f32>(0.7390089035, -0.6736956239),
    vec2<f32>(0.932472229, -0.3612416685)
);
fn dof_coc(uv: vec2<f32>) -> f32 {
    let d = fx_distance(uv);
    let far = clamp((d - g.dof.x - g.dof.y - 0.5) / d, 0.0, 1.0);
    let near = clamp((g.dof.x - g.dof.y + 0.5 - d) / d, 0.0, 1.0);
    // Preserve which side of focus produced the CoC through the half-size pass.
    // BokehFarCoCFS uses its far radius parameter, independently of near.
    return select(select(0.0, far, g.dof.w > 0.0), -near, near > 0.0 && g.dof.z > 0.0);
}
@fragment fn fs_dof_h(in: PostOut) -> @location(0) vec4<f32> {
    // DOFFullscreenFarFieldCoCFS decodes scene RGB squared times exposure.
    // The renderer stores that radiance directly in its floating-point target.
    let c = textureSampleLevel(hdr_tex, hdr_sampler, in.uv, 0.0).rgb;
    return vec4<f32>(c, dof_coc(in.uv));
}
// Native CPU writer Studio: reduction footprint
// is the fraction removed along each axis, normalized by full viewport width.
fn near_reduction_params() -> vec2<f32> {
    let full = vec2<f32>(textureDimensions(fx_depth_ms));
    let quarter = max(floor((full + (full % 2.0)) / 4.0), vec2<f32>(1.0));
    return vec2<f32>(2.0 * (full.x - quarter.x), full.x - quarter.y) / full.x;
}
// The shared far prepare stores squared color. Undo it at texel centers
// before linear filtering, then square the filtered color as native H4 does.
fn near_color(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(hdr_tex));
    let p = uv * vec2<f32>(size) - 0.5;
    let b = vec2<i32>(floor(p)); let f = fract(p);
    let hi = size - vec2<i32>(1);
    let a = sqrt(max(textureLoad(hdr_tex,clamp(b,vec2<i32>(0),hi),0).rgb,vec3<f32>(0)));
    let c = sqrt(max(textureLoad(hdr_tex,clamp(b+vec2<i32>(1,0),vec2<i32>(0),hi),0).rgb,vec3<f32>(0)));
    let d = sqrt(max(textureLoad(hdr_tex,clamp(b+vec2<i32>(0,1),vec2<i32>(0),hi),0).rgb,vec3<f32>(0)));
    let e = sqrt(max(textureLoad(hdr_tex,clamp(b+vec2<i32>(1,1),vec2<i32>(0),hi),0).rgb,vec3<f32>(0)));
    return mix(mix(a,c,f.x),mix(d,e,f.x),f.y);
}
@fragment fn fs_near_h(in: PostOut) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(fx_depth_ms));
    let quarter_width = max(floor((full.x + (full.x % 2.0)) / 4.0), 1.0);
    let dx = near_reduction_params().x / quarter_width;
    let uv_max = vec2<f32>(1.0) - 0.5 / vec2<f32>(quarter_width, full.y);
    var color = vec3<f32>(0.0); var coc = 0.0;
    for (var i=0; i<4; i++) {
        let uv = min(in.uv + vec2<f32>((f32(i)-1.5)*dx,0.0), uv_max);
        let c = near_color(uv);
        let d = fx_distance(uv);
        color += c*c * 0.25;
        coc = max(coc, clamp((g.dof.x-g.dof.y+0.5-d)/d,0.0,1.0));
    }
    return vec4<f32>(color,coc);
}
@fragment fn fs_near_v(in: PostOut) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(fx_depth_ms));
    let quarter = max(floor((full + (full % 2.0)) / 4.0), vec2<f32>(1.0));
    let dy = near_reduction_params().y / quarter.y;
    let uv_max = vec2<f32>(1.0) - 0.5 / vec2<f32>(quarter.x, full.y);
    let a = textureSampleLevel(hdr_tex,hdr_sampler,min(in.uv+vec2<f32>(0.0,0.5*dy),uv_max),0.0);
    let b = textureSampleLevel(hdr_tex,hdr_sampler,min(in.uv-vec2<f32>(0.0,0.5*dy),uv_max),0.0);
    return vec4<f32>((a.rgb+b.rgb)*0.5,max(a.a,b.a));
}
@fragment fn fs_near_mask0(in: PostOut) -> @location(0) vec4<f32> {
    let step = vec2<f32>(1.0,0.0) / vec2<f32>(textureDimensions(hdr_tex)) * near_reduction_params().x;
    let a = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0).a;
    let b = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0).a;
    let c = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+2.0*step,0.0).a;
    let d = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0).a;
    let e = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-2.0*step,0.0).a;
    return vec4<f32>(max(a,max(max(b,c),max(d,e))));
}
@fragment fn fs_near_mask1(in: PostOut) -> @location(0) vec4<f32> {
    let step = vec2<f32>(0.0,1.0) / vec2<f32>(textureDimensions(hdr_tex)) * near_reduction_params().y;
    let a = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0).r;
    let b = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0).r;
    let c = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+2.0*step,0.0).r;
    let d = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0).r;
    let e = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-2.0*step,0.0).r;
    return vec4<f32>(max(a,max(max(b,c),max(d,e))));
}
@fragment fn fs_near_mask2(in: PostOut) -> @location(0) vec4<f32> {
    let step = vec2<f32>(1.0,0.0) / vec2<f32>(textureDimensions(hdr_tex)) * g.dof.z;
    let a = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0).r;
    let b = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0).r;
    let c = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+2.0*step,0.0).r;
    let d = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0).r;
    let e = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-2.0*step,0.0).r;
    return vec4<f32>(max(a,max(max(b,c),max(d,e))));
}
@fragment fn fs_near_mask3(in: PostOut) -> @location(0) vec4<f32> {
    let step = vec2<f32>(0.0,1.0) / vec2<f32>(textureDimensions(hdr_tex)) * g.dof.z;
    let a = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0).r;
    let b = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0).r;
    let c = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+2.0*step,0.0).r;
    let d = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0).r;
    let e = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-2.0*step,0.0).r;
    return vec4<f32>(max(a,max(max(b,c),max(d,e))));
}
@fragment fn fs_near_mask4(in: PostOut) -> @location(0) vec4<f32> {
    let step = vec2<f32>(1.0,0.0) / vec2<f32>(textureDimensions(hdr_tex)) * g.dof.z;
    let a = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0).r;
    let b = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0).r;
    let c = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+2.0*step,0.0).r;
    let d = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0).r;
    let e = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-2.0*step,0.0).r;
    return vec4<f32>(min(a,min(max(b,c),min(d,e))));
}
@fragment fn fs_near_mask5(in: PostOut) -> @location(0) vec4<f32> {
    let step = vec2<f32>(0.0,1.0) / vec2<f32>(textureDimensions(hdr_tex)) * g.dof.z;
    let a = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0).r;
    let b = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0).r;
    let c = textureSampleLevel(hdr_tex,hdr_sampler,in.uv+2.0*step,0.0).r;
    let d = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0).r;
    let e = textureSampleLevel(hdr_tex,hdr_sampler,in.uv-2.0*step,0.0).r;
    return vec4<f32>(min(a,min(max(b,c),min(d,e))));
}
// Executed native event700 (completion-shader-700.spv). Keep the second
// predicate's color red channel: this is the actual register value flow.
@fragment fn fs_near_edge(in: PostOut) -> @location(0) vec4<f32> {
    let step = 1.0 / vec2<f32>(textureDimensions(hdr_tex));
    let center = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0);
    let threshold = textureSampleLevel(bloom_tex,hdr_sampler,in.uv,0.0).r * 1.05;
    let offsets = array<vec2<f32>,4>(vec2<f32>(-1.0,-1.0),vec2<f32>(1.0,-1.0),vec2<f32>(-1.0,1.0),vec2<f32>(1.0,1.0));
    var sum = center.rgb; var count = 1.0;
    for (var i=0;i<4;i++) {
        let uv = in.uv + offsets[i]*step;
        let color = textureSampleLevel(hdr_tex,hdr_sampler,uv,0.0).rgb;
        let mask = textureSampleLevel(bloom_tex,hdr_sampler,uv,0.0).r;
        if (threshold >= select(mask,color.r,i==1)) { sum += color; count += 1.0; }
    }
    return vec4<f32>(sum/count,center.a);
}
@fragment fn fs_near_bokeh(in: PostOut) -> @location(0) vec4<f32> {
    let center = textureSampleLevel(hdr_tex,hdr_sampler,in.uv,0.0);
    let size = vec2<f32>(textureDimensions(hdr_tex));
    let mask = textureSampleLevel(bloom_tex,hdr_sampler,in.uv,0.0).r;
    let radius = mask*mask*g.dof.z;
    let scale = vec2<f32>(size.y/size.x,1.0)*0.014;
    var sum = center; var weight = mask*mask;
    for (var i=0; i<45; i++) {
        let uv = in.uv + DOF_DISK[i]*radius*scale;
        let t = textureSampleLevel(hdr_tex,hdr_sampler,uv,0.0);
        if (all(uv>=vec2<f32>(0.0)) && all(uv<=vec2<f32>(1.0))) {sum += t*t.a; weight += t.a;}
    }
    return sum*clamp(1.0/(weight+0.001),0.0,1.0);
}
@fragment fn fs_near_tent(in: PostOut) -> @location(0) vec4<f32> {
    let step = 0.5/vec2<f32>(textureDimensions(hdr_tex));
    return (textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step,0.0)+textureSampleLevel(hdr_tex,hdr_sampler,in.uv-step,0.0)+textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step*vec2<f32>(1.0,-1.0),0.0)+textureSampleLevel(hdr_tex,hdr_sampler,in.uv+step*vec2<f32>(-1.0,1.0),0.0))*0.25;
}
// Studio picks each side's DoF path by its intensity (Windows 0.744: far
// Studio reads, near Studio reads; checks/dof-intensity):
// below 0.22 the full-resolution CheapBokehFS pass Studio,
// radius 1.4 × intensity, weight CoC²; from 0.22 the reduced
// chain, radius = intensity, resolve weight (1.5 CoC)² (DOFResolveFar/NearFS).
const DOF_CHEAP_BELOW: f32 = 0.22;
fn dof_radius(coc: f32, intensity: f32) -> f32 {
    return coc * coc * intensity * select(1.0, 1.4, intensity < DOF_CHEAP_BELOW);
}
fn dof_weight(coc: f32, intensity: f32) -> f32 {
    let a = select(min(coc * 1.5, 1.0), coc, intensity < DOF_CHEAP_BELOW);
    return select(0.0, a * a, intensity > 0.0 && coc > 0.0);
}
@fragment fn fs_dof_v(in: PostOut) -> @location(0) vec4<f32> {
    let center = textureSampleLevel(hdr_tex, hdr_sampler, in.uv, 0.0);
    // Near pixels (negative CoC) take this pass only on the cheap path; the
    // near chain (fs_near_*, fs_post) covers NearIntensity from 0.22.
    let near = center.a < 0.0 && g.dof.z > 0.0 && g.dof.z < DOF_CHEAP_BELOW;
    let side = select(1.0, -1.0, near);
    let c = max(center.a * side, 0.0);
    let coc2 = c * c;
    let size = vec2<f32>(textureDimensions(hdr_tex));
    let scale = vec2<f32>(size.y / size.x, 1.0) * 0.014;
    let intensity = select(g.dof.w, g.dof.z, near);
    let radius = dof_radius(c, intensity);
    var sum = center * coc2;
    var weight = coc2;
    for (var i = 0; i < 27; i++) {
        let offset = DOF_CHEAP_DISK[i] * radius;
        let uv = in.uv + offset * scale;
        let tap = textureSampleLevel(hdr_tex, hdr_sampler, clamp(uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);
        let coc = max(tap.a * side, 0.0);
        if (all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0))) {
            sum += tap*coc;
            weight += coc;
        }
    }
    let blurred = sum * clamp(1.0 / (weight + 0.001), 0.0, 1.0);
    // The far chain blends in its resolve (fs_post): hand it the bokeh.
    if (!near && intensity >= DOF_CHEAP_BELOW) {
        return vec4<f32>(select(center.rgb, blurred.rgb, c > 0.0), center.a);
    }
    // CheapBokehFS: mix(center*(1+a), blurred*a, a) = mix(center, blurred, a*a).
    return vec4<f32>(mix(center.rgb, blurred.rgb, dof_weight(c, intensity)), center.a);
}

// Studio's BlurEffect (Blur7FS.0.glsl,
// ImageProcessBlurFXCompositionLinearFS.0.glsl): 1/4-res downsample + separable
// 7-pair bilinear Gaussian blur with sigma = clamp(Size * 0.125, 0, 7).
@fragment
fn fs_blur_down(in: PostOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(hdr_tex));
    let cap = vec3<f32>(4.0 / max(g.params.y, 1e-4));
    let o = texel;
    let c0 = min(textureSampleLevel(hdr_tex, hdr_sampler, clamp(in.uv + vec2<f32>(-o.x, -o.y), texel * 0.5, vec2<f32>(1.0) - texel * 0.5), 0.0).rgb, cap);
    let c1 = min(textureSampleLevel(hdr_tex, hdr_sampler, clamp(in.uv + vec2<f32>( o.x, -o.y), texel * 0.5, vec2<f32>(1.0) - texel * 0.5), 0.0).rgb, cap);
    let c2 = min(textureSampleLevel(hdr_tex, hdr_sampler, clamp(in.uv + vec2<f32>(-o.x,  o.y), texel * 0.5, vec2<f32>(1.0) - texel * 0.5), 0.0).rgb, cap);
    let c3 = min(textureSampleLevel(hdr_tex, hdr_sampler, clamp(in.uv + vec2<f32>( o.x,  o.y), texel * 0.5, vec2<f32>(1.0) - texel * 0.5), 0.0).rgb, cap);
    return vec4<f32>((c0 + c1 + c2 + c3) * 0.25, 1.0);
}

fn blur_gaussian_1d(uv: vec2<f32>, axis: vec2<f32>) -> vec4<f32> {
    let dim = vec2<f32>(textureDimensions(hdr_tex));
    let texel = 1.0 / dim;
    let step = axis * texel;
    let uv_min = texel * 0.5;
    let uv_max = vec2<f32>(1.0) - uv_min;
    let sigma = max(clamp(g.sky_rot.y * 0.125, 0.0, 7.0), 0.25);
    let denom = 2.0 * sigma * sigma;
    var acc = textureSampleLevel(hdr_tex, hdr_sampler, clamp(uv, uv_min, uv_max), 0.0).rgb;
    var wsum = 1.0;
    for (var k = 0; k < 7; k++) {
        let a = f32(2 * k + 1);
        let b = a + 1.0;
        let wb = exp(-(b * b) / denom);
        let w = exp(-(a * a) / denom) + wb;
        let off = step * (a + wb / max(w, 1e-8));
        let p = textureSampleLevel(hdr_tex, hdr_sampler, clamp(uv + off, uv_min, uv_max), 0.0).rgb;
        let m = textureSampleLevel(hdr_tex, hdr_sampler, clamp(uv - off, uv_min, uv_max), 0.0).rgb;
        acc += (p + m) * w;
        wsum += 2.0 * w;
    }
    return vec4<f32>(acc / wsum, 1.0);
}

@fragment
fn fs_blur_h(in: PostOut) -> @location(0) vec4<f32> {
    return blur_gaussian_1d(in.uv, vec2<f32>(1.0, 0.0));
}

@fragment
fn fs_blur_v(in: PostOut) -> @location(0) vec4<f32> {
    return blur_gaussian_1d(in.uv, vec2<f32>(0.0, 1.0));
}

@group(2) @binding(0) var fx_depth_ms: texture_depth_multisampled_2d;
@group(2) @binding(1) var fx_unused: texture_2d<f32>;
@group(2) @binding(2) var fx_blur: texture_2d<f32>;
fn fx_depth(uv: vec2<f32>) -> f32 {
    let size = vec2<i32>(textureDimensions(fx_depth_ms));
    let p = clamp(vec2<i32>(uv * vec2<f32>(size)), vec2<i32>(0), size - vec2<i32>(1));
    return textureLoad(fx_depth_ms, p, 0);
}
fn fx_distance(uv: vec2<f32>) -> f32 {
    let z = g.ssao.z / max(fx_depth(uv), 1e-8);
    let ray = vec2<f32>((uv.x * 2.0 - 1.0) / (2.0 * g.ssao.x), (1.0 - uv.y * 2.0) / (2.0 * g.ssao.y));
    return min(z * sqrt(1.0 + dot(ray, ray)), 500.0);
}

// This slot also serves unfilterable SSAO textures; explicitly bilinear-filter near RGBA.
fn post_near(uv: vec2<f32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(fx_unused));
    let p = uv * vec2<f32>(size) - 0.5;
    let b = vec2<i32>(floor(p)); let f = fract(p);
    let hi = size - vec2<i32>(1);
    return mix(mix(textureLoad(fx_unused, clamp(b, vec2<i32>(0), hi), 0),
                   textureLoad(fx_unused, clamp(b + vec2<i32>(1,0), vec2<i32>(0), hi), 0), f.x),
               mix(textureLoad(fx_unused, clamp(b + vec2<i32>(0,1), vec2<i32>(0), hi), 0),
                   textureLoad(fx_unused, clamp(b + vec2<i32>(1,1), vec2<i32>(0), hi), 0), f.x), f.y);
}

fn post_blur(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(fx_blur));
    let p = uv * vec2<f32>(size) - 0.5;
    let b = vec2<i32>(floor(p)); let f = fract(p);
    let hi = size - vec2<i32>(1);
    return mix(mix(textureLoad(fx_blur, clamp(b, vec2<i32>(0), hi), 0).rgb,
                   textureLoad(fx_blur, clamp(b + vec2<i32>(1,0), vec2<i32>(0), hi), 0).rgb, f.x),
               mix(textureLoad(fx_blur, clamp(b + vec2<i32>(0,1), vec2<i32>(0), hi), 0).rgb,
                   textureLoad(fx_blur, clamp(b + vec2<i32>(1,1), vec2<i32>(0), hi), 0).rgb, f.x), f.y);
}

@fragment
fn fs_post(in: PostOut) -> @location(0) vec4<f32> {
    var c = textureSampleLevel(hdr_tex, hdr_sampler, in.uv, 0.0).rgb;
    if (TERRAIN_CAPTURE_ID) { return vec4<f32>(c, 1.0); }
    // Native DoF resolves linear radiance before ImageProcessFXCompositionLinearFS.
    if (g.dof.z > 0.0 || g.dof.w > 0.0) {
        let distance = fx_distance(in.uv);
        let far_coc = clamp((distance - (g.dof.x + g.dof.y + 0.5)) / distance, 0.0, 1.0);
        let near_coc = clamp(((g.dof.x - g.dof.y + 0.5) - distance) / distance, 0.0, 1.0);
        // Native stages: full-resolution far resolve (and the cheap near
        // pass, fs_dof_v), then the near chain's coverage over it.
        let scene = c;
        if (g.dof.w > 0.0 || g.dof.z < DOF_CHEAP_BELOW) {
            c = max(textureSampleLevel(surface_tex, hdr_sampler, in.uv, 0.0).rgb, vec3<f32>(0.0));
        }
        if (g.dof.w >= DOF_CHEAP_BELOW && far_coc > 0.0) {
            // DOFResolveFarFS: a 9-tap tent of the bokeh, 2 half-resolution
            // texels (4 px) apart, over the scene by (1.5 CoC)².
            let step = vec2<f32>(4.0) / vec2<f32>(textureDimensions(surface_tex));
            var tent = vec3<f32>(0.0);
            for (var y = -1; y <= 1; y++) {
                for (var x = -1; x <= 1; x++) {
                    let w = select(1.0, 2.0, x == 0) * select(1.0, 2.0, y == 0);
                    let uv = clamp(in.uv + vec2<f32>(f32(x), f32(y)) * step, vec2<f32>(0.0), vec2<f32>(1.0));
                    tent += max(textureSampleLevel(surface_tex, hdr_sampler, uv, 0.0).rgb, vec3<f32>(0.0)) * w * 0.0625;
                }
            }
            c = mix(scene, tent, dof_weight(far_coc, g.dof.w));
        }
        if (g.dof.z >= DOF_CHEAP_BELOW) {
            // Native resolve (event748): tent-filter RGBA, then max the
            // filtered coverage with current near CoC before squaring weight.
            let step = vec2<f32>(4.0) / vec2<f32>(textureDimensions(hdr_tex));
            var blurred = vec4<f32>(0.0);
            for (var y = -1; y <= 1; y++) {
                for (var x = -1; x <= 1; x++) {
                    let weight = select(1.0, 2.0, x == 0) * select(1.0, 2.0, y == 0);
                    blurred += post_near(in.uv + vec2<f32>(f32(x), f32(y)) * step) * weight * 0.0625;
                }
            }
            let amount = min(max(blurred.a, near_coc) * 1.5, 1.0);
            c = mix(c, blurred.rgb, amount * amount);
        }
    }

    // ImageProcessFXCompositionLinearFS reads the scene from Studio's
    // R10G10B10A2_UNORM target (Laser Tag capture: 6014) as 4 e², with e =
    // sqrt(L × 0.25 × exposure) stored clamped to 1: the composited scene
    // never exceeds 4 / exposure (bloom_scene_sample applies the same).
    c = min(c, vec3<f32>(4.0 / max(g.params.y, 1e-4)));
    // ImageProcessFXCompositionLinearFS / ImageProcessBlurFXCompositionLinearFS:
    // add bloom to the resolved scene, blend 1/4-res BlurEffect (
    // weight = clamp(Size / 12, 0, 1)), then apply tone curve and colour correction.
    c += textureSampleLevel(bloom_tex, hdr_sampler, in.uv, 0.0).rgb * g.cc_tint.w / max(g.params.y, 1e-3);
    if (g.sky_rot.y > 0.0) {
        let blur_weight = clamp(g.sky_rot.y * (1.0 / 12.0), 0.0, 1.0);
        c = mix(c, post_blur(in.uv), blur_weight);
    }
    c = tonemap(c * g.params.y);

    // ColorCorrectionEffect (display space; legacy fs_post fallback — Contrast -> Brightness -> Saturation -> TintColor).
    if (g.cc.w > 0.5) {
        c = (c - vec3<f32>(0.5)) * (1.0 + g.cc.y) + vec3<f32>(0.5) + vec3<f32>(g.cc.x);
        let luma = dot(c, vec3<f32>(0.34, 0.55, 0.11));
        c = mix(vec3<f32>(luma), c, 1.0 + g.cc.z);
        c = c * g.cc_tint.rgb;
    }
    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// ------------------------------------------------------------------ SSAO
// Studio's screen-space ambient occlusion (SSAODepthDownFS, SSAOFS,
// SSAOBlurX/YFS, SSAOCompositFS; Studio measurements "Environment light and
// AO"), at half resolution; the result multiplies the HDR scene
// (SSAOApply). g.ssao: x, y half the projection diagonal, z near plane,
// w on.
@group(1) @binding(0) var ssao_depth_ms: texture_depth_multisampled_2d;
@group(1) @binding(1) var ssao_in: texture_2d<f32>;
@group(1) @binding(2) var ssao_scene: texture_2d<f32>;

/// AO depth from the reverse-Z depth buffer: view depth × 0.002 (sky 1).
fn ssao_lin(d: f32) -> f32 {
    if (d <= 0.0) {
        return 1.0;
    }
    return min(g.ssao.z / d * SSAO_DEPTH_SCALE, SSAO_DEPTH_MAX);
}

fn ssao_load(uv: vec2<f32>) -> vec4<f32> {
    let dims = vec2<i32>(textureDimensions(ssao_in));
    let p = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    return textureLoad(ssao_in, p, 0);
}

struct SsaoDownOut {
    @location(0) depth: vec4<f32>,
    @location(1) scene: vec4<f32>,
};

// Full → half resolution: the nearest depth of each 2×2, plus the half-res
// encoded scene target (Studio event 358 RGBA8_UNORM, hardware linear filter).
@fragment
fn fs_ssao_down(in: PostOut) -> SsaoDownOut {
    let full = vec2<f32>(textureDimensions(ssao_depth_ms));
    let dims = vec2<i32>(full) - vec2<i32>(1);
    // Follow the bilinear scene footprint below. On odd extents the last
    // half of the image would otherwise read depth one pixel too far.
    let p = vec2<i32>(in.uv * full - vec2<f32>(0.5));
    // Reverse Z is monotone, including the zero clear value for the sky.
    // Linearize just the two endpoints of the footprint.
    var nearestRaw = 0.0;
    var farthestRaw = 1.0;
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let d = textureLoad(ssao_depth_ms, min(p + vec2<i32>(i, j), dims), 0);
            nearestRaw = max(nearestRaw, d);
            farthestRaw = min(farthestRaw, d);
        }
    }
    let m = ssao_lin(nearestRaw);
    let farthest = ssao_lin(farthestRaw);
    var out: SsaoDownOut;
    out.depth = vec4<f32>(m, 0.0, 0.0, 1.0);
    // AO consumes RGB only. Store depth continuity in alpha to prevent
    // bilinear reflection samples spreading light across a silhouette.
    let tolerance = REFLECTION_THICKNESS * max(m, 1e-6);
    let coverage = 1.0 - smoothstep(tolerance, 2.0 * tolerance, farthest - m);
    out.scene = vec4<f32>(textureSampleLevel(ssao_scene, sky_sampler, in.uv, 0.0).rgb, coverage);
    return out;
}

// The scene again over an unchanged depth: only the colours of `scene`.
@fragment
fn fs_ssao_scene(in: PostOut) -> @location(0) vec4<f32> {
    return vec4<f32>(textureSampleLevel(ssao_scene, sky_sampler, in.uv, 0.0).rgb, 1.0);
}

// Bound native draw390: view-space hemisphere visibility, four directions
// and seven radial samples, not a depth-only paired kernel.
fn ssao_point(uv: vec2<f32>) -> vec3<f32> {
    return ssao_place(uv, ssao_load(uv).x);
}
fn ssao_place(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let d = depth / SSAO_DEPTH_SCALE;
    return vec3<f32>((uv.x - 0.5) * d / g.ssao.x,
        (0.5 - uv.y) * d / g.ssao.y, -d);
}
@fragment
fn fs_ssao(in: PostOut) -> @location(0) vec4<f32> {
    let dims = vec2<f32>(textureDimensions(ssao_in));
    let texel = 1.0 / dims;
    let d = ssao_load(in.uv).x;
    if (d > 0.99 || g.ssao.w <= 0.0) { return vec4<f32>(1.0, d, 0.0, 1.0); }
    let p = ssao_place(in.uv, d);
    let right = ssao_point(in.uv + vec2<f32>(texel.x, 0.0)) - p;
    let left = p - ssao_point(in.uv - vec2<f32>(texel.x, 0.0));
    let down = ssao_point(in.uv + vec2<f32>(0.0, texel.y)) - p;
    let up = p - ssao_point(in.uv - vec2<f32>(0.0, texel.y));
    let dx = select(right, left, abs(left.z) < abs(right.z));
    let dy = select(down, up, abs(up.z) < abs(down.z));
    let normal = normalize(cross(dy, dx));
    // Studio 0.750 HbaoNormalBiasFS offsets only the hemisphere origin.
    // Two AO texels in view space at this depth (g.ssao.y = cot(fov/2)/2).
    // Keep the original depth for the bilateral blur and edge tests.
    let origin = p + normal * (2.0 * -p.z / (dims.y * g.ssao.y));
    let pixel = vec2<u32>(in.pos.xy);
    let jitter = fract(f32((pixel.y - pixel.x) & 3u) * 0.25)
        + fract(fract(dot(in.uv * 0.5, vec2<f32>(0.06711056, 0.00583715))) * 52.9829189) * 0.5;
    let radial = max(4.0 / max(dot(origin, origin), 1e-8), 21.0) * 0.125;
    var occlusion = 0.0;
    let angle = (jitter - 0.25) * 1.57079632679;
    var turn = vec2<f32>(cos(angle), sin(angle));
    for (var direction = 0u; direction < 4u; direction += 1u) {
        let axis = turn * texel;
        turn = vec2<f32>(-turn.y, turn.x);
        for (var step = 0u; step < 7u; step += 1u) {
            let radius = max((jitter - 0.25 + f32(step)) * radial, f32(min(step + 1u, 2u)));
            let uv = clamp(in.uv + axis * radius, texel * 0.5, vec2<f32>(1.0) - texel * 0.5);
            let delta = ssao_point(uv) - origin;
            let len2 = dot(delta, delta);
            let cosine = dot(normal, delta) * inverseSqrt(max(len2, 1e-8));
            occlusion += max(1.0 - len2 * 0.0625, 0.0) * select(0.0, clamp(cosine, 0.0, 1.0), cosine > 0.18);
        }
    }
    return vec4<f32>(1.0 - min(occlusion * 0.04357143119, 1.0), d, 0.0, 1.0);
}

const SSAO_BLUR_W1: f32 = exp(-SSAO_BLUR_K);
const SSAO_BLUR_W2: f32 = exp(-4.0 * SSAO_BLUR_K);
const SSAO_BLUR_W3: f32 = exp(-9.0 * SSAO_BLUR_K);

/// The two texels `off` to each side: their occlusion and count, where the depth is the centre's.
fn ssao_blur_pair(uv: vec2<f32>, off: vec2<f32>, depth: f32, th: f32) -> vec2<f32> {
    let a = ssao_load(uv - off);
    let b = ssao_load(uv + off);
    return select(vec2<f32>(0.0), vec2<f32>(a.x, 1.0), abs(a.y - depth) < th)
        + select(vec2<f32>(0.0), vec2<f32>(b.x, 1.0), abs(b.y - depth) < th);
}

fn ssao_blur(uv: vec2<f32>, dir: vec2<f32>) -> vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(ssao_in));
    let c = ssao_load(uv);
    let th = clamp(c.y * SSAO_BLUR_DEPTH, SSAO_BLUR_DEPTH_MIN, SSAO_BLUR_DEPTH_MAX);
    // Weights exp(-i² K) of seven taps, 1 for the centre's own.
    let step = dir * texel;
    let sum = vec2<f32>(c.x, 1.0)
        + SSAO_BLUR_W1 * ssao_blur_pair(uv, step, c.y, th)
        + SSAO_BLUR_W2 * ssao_blur_pair(uv, step * 2.0, c.y, th)
        + SSAO_BLUR_W3 * ssao_blur_pair(uv, step * 3.0, c.y, th);
    return vec4<f32>(sum.x / sum.y, c.y, 0.0, 1.0);
}

@fragment
fn fs_ssao_blur_x(in: PostOut) -> @location(0) vec4<f32> {
    return ssao_blur(in.uv, vec2<f32>(1.0, 0.0));
}

@fragment
fn fs_ssao_blur_y(in: PostOut) -> @location(0) vec4<f32> {
    return ssao_blur(in.uv, vec2<f32>(0.0, 1.0));
}

// The occlusion at full resolution (SSAOCompositFS): the half-resolution
// value, or where its depth isn't this pixel's, the mean of the neighbours
// 2 pixels away that match; faded out by Lighting's linear fog; multiplies
// the sqrt-encoded R10G10B10A2 scene directly (blend Zero, Src).
// Native event 498 samples the half-resolution RGBA8_UNORM encoded scene
// (written by fs_ssao_down) with a single hardware linear tap.
@fragment
fn fs_ssao_apply(in: PostOut) -> @location(0) vec4<f32> {
    if (g.ssao.w <= 0.0) { return vec4<f32>(1.0); }
    let full = vec2<f32>(textureDimensions(ssao_depth_ms));
    let dims = vec2<i32>(full) - vec2<i32>(1);
    let p = clamp(vec2<i32>(in.pos.xy), vec2<i32>(0), dims);
    let raw = textureLoad(ssao_depth_ms, p, 0);
    let d = ssao_lin(raw);
    if (raw <= 0.0 || d > 0.99) {
        return vec4<f32>(1.0);
    }
    let c = ssao_load(in.uv);
    let th = max(SSAO_UPSAMPLE_DEPTH, d * 0.02);
    var ao = c.x;
    // Only a pixel whose depth its own half-resolution texel does not have
    // looks at the neighbours.
    if (abs(c.y - d) > th) {
        let o = 2.0 / full;
        let n0 = ssao_load(in.uv + vec2<f32>(o.x, 0.0));
        let n1 = ssao_load(in.uv - vec2<f32>(o.x, 0.0));
        let n2 = ssao_load(in.uv + vec2<f32>(0.0, o.y));
        let n3 = ssao_load(in.uv - vec2<f32>(0.0, o.y));
        let k0 = select(0.0, 1.0, abs(n0.y - d) < th);
        let k1 = select(0.0, 1.0, abs(n1.y - d) < th);
        let k2 = select(0.0, 1.0, abs(n2.y - d) < th);
        let k3 = select(0.0, 1.0, abs(n3.y - d) < th);
        let m = k0 + k1 + k2 + k3;
        let s = n0.x * k0 + n1.x * k1 + n2.x * k2 + n3.x * k3;
        ao = select(1.0, s / m, m > 0.0);
    }
    // Nothing near it: the factor below is within a tenth of a step of the
    // scene's ten bits of 1, which leaves the pixel as it is.
    if (ao >= 1.0) { return vec4<f32>(1.0); }
    // LinearizeDepthFS's y: Lighting's linear fog at the pixel (Params1.zw
    // = FogEnd, 1 / (FogEnd − FogStart)), the radial distance as Studio
    // estimates it.
    var y = 0.0;
    if (g.fog.z > 0.5 && raw > 0.0) {
        let uvc = in.uv - vec2<f32>(0.5);
        let dist = sqrt(dot(uvc, uvc) * 4.0 + 1.0) * (g.ssao.z / raw);
        y = fog_amount(dist);
    }
    let ao_scaled = mix(1.0, ao, clamp(g.ssao.w, 0.0, 1.0));
    let a = (1.0 - y) * max(ao_scaled, 0.5) + y;
    // Native draw498 operates on sqrt(scene * exposure / 4) and multiplies
    // the sqrt-encoded scene buffer directly by q.
    let encoded = textureSampleLevel(ssao_scene, sky_sampler, in.uv, 0.0).rgb;
    let visibility = max(a, 0.5);
    let q = max(vec3<f32>(visibility), visibility * (
        visibility * (visibility * (encoded * 2.0404 - 0.3324)
            + (encoded * -4.7951 + 0.6417)) + (encoded * 2.7552 + 0.6903)));
    return vec4<f32>(q, 1.0);
}


// Resolve the nearest covered sample, retaining reversed-Z for reconstruction.
@fragment
fn fs_glass_depth(in: PostOut) -> @location(0) f32 {
    let pixel = vec2<i32>(in.pos.xy);
    var z = 0.0;
    for (var i = 0; i < VIEWPORT_SAMPLES; i++) { z = max(z, textureLoad(ssao_depth_ms, pixel, i)); }
    return z;
}
