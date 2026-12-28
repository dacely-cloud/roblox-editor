// Page zero is the existing std140 uniform. Its unused origin.w lane
// stores the exact total as u32, even above f32's exact integer range.
struct UniformLights {
    lights: array<Light, UNIFORM_MAX_LIGHTS>,
    origin_count: vec4<u32>,
    scale: vec4<f32>,
    slabs: array<vec4<u32>, 3u * UNIFORM_MAX_LIGHTS / 2u>,
};

fn lamp_count(nonempty: f32) -> u32 {
    let total = uniform_lamps.origin_count.w;
    if (nonempty < f32(total)) { return u32(nonempty); }
    return total;
}

// At most one filtered lookup. Preserve the normalized sky grid's visible
// volume, including clamp-to-edge along the stacked axis.
fn packed_sky(q: vec3<f32>) -> vec4<f32> {
    let z = clamp(q.z * SKY_DIMS.z, 0.5, SKY_DIMS.z - 0.5);
    let uv = vec3<f32>(q.xy, (SKY_START + z) / f32(textureDimensions(localgrid_tex).z));
    return textureSampleLevel(localgrid_tex, sky_sampler, uv, 0.0);
}

const LAMP_TEXELS: u32 = 6u;
const MASK_START: u32 = UNIFORM_MAX_LIGHTS * LAMP_TEXELS;

fn page_word(row: u32, x: u32) -> vec4<u32> {
    let height = textureDimensions(lamp_rows).y;
    return textureLoad(lamp_rows, vec2<i32>(i32(x), i32(row % height)), i32(row / height), 0);
}

fn lamp_at(index: u32) -> Light {
    if (index < UNIFORM_MAX_LIGHTS) { return uniform_lamps.lights[index]; }
    let row = index / UNIFORM_MAX_LIGHTS - 1u;
    let x = (index % UNIFORM_MAX_LIGHTS) * LAMP_TEXELS;
    return Light(bitcast<vec4<f32>>(page_word(row, x)),
        bitcast<vec4<f32>>(page_word(row, x + 1u)),
        bitcast<vec4<f32>>(page_word(row, x + 2u)),
        bitcast<vec4<f32>>(page_word(row, x + 3u)),
        bitcast<vec4<f32>>(page_word(row, x + 4u)),
        bitcast<vec4<f32>>(page_word(row, x + 5u)));
}

fn light_slab(page: u32, i: u32) -> vec2<u32> {
    var pair: vec4<u32>;
    if (page == 0u) {
        pair = uniform_lamps.slabs[i >> 1u];
    } else {
        pair = page_word(page - 1u, MASK_START + 2u + (i >> 1u));
    }
    return select(pair.xy, pair.zw, (i & 1u) != 0u);
}

fn light_mask(world: vec3<f32>, page: u32) -> vec2<u32> {
    var origin = bitcast<vec3<f32>>(uniform_lamps.origin_count.xyz);
    var scale = uniform_lamps.scale.xyz;
    if (page > 0u) {
        origin = bitcast<vec3<f32>>(page_word(page - 1u, MASK_START).xyz);
        scale = bitcast<vec3<f32>>(page_word(page - 1u, MASK_START + 1u).xyz);
    }
    let at = (world - origin) * scale;
    let cell = vec3<u32>(clamp(at, vec3<f32>(0.0), vec3<f32>(f32(UNIFORM_MAX_LIGHTS - 1u))));
    return light_slab(page, cell.x) & light_slab(page, cell.y + UNIFORM_MAX_LIGHTS)
        & light_slab(page, cell.z + 2u * UNIFORM_MAX_LIGHTS);
}

struct LampCursor { mask: vec2<u32>, base: u32, total: u32 };
fn lamp_cursor(world: vec3<f32>, count: u32) -> LampCursor {
    if (count == 0u) { return LampCursor(vec2<u32>(0u), 0u, 0u); }
    return LampCursor(light_mask(world, 0u), 0u, count);
}

// Pop every candidate in upload order. A single set bit is an exact f32
// power of two, so its exponent gives the bit index even on GLSL ES 3.00.
fn take_lamp(it: ptr<function, LampCursor>, world: vec3<f32>) -> u32 {
    while (all((*it).mask == vec2<u32>(0u))) {
        if ((*it).total - (*it).base <= UNIFORM_MAX_LIGHTS) { return (*it).total; }
        (*it).base += UNIFORM_MAX_LIGHTS;
        (*it).mask = light_mask(world, (*it).base / UNIFORM_MAX_LIGHTS);
    }
    return pop_lamp(it);
}

// Pop one bit from a nonempty page already selected by the caller.
fn pop_lamp(it: ptr<function, LampCursor>) -> u32 {
    let mask = (*it).mask;
    let upper = mask.x == 0u;
    let word = select(mask.x, mask.y, upper);
    let rest = word & (word - 1u);
    // FXC cannot write a dynamically indexed component of an inout vector.
    (*it).mask = select(vec2<u32>(rest, mask.y), vec2<u32>(0u, rest), upper);
    let power = bitcast<u32>(f32(word ^ rest));
    return (*it).base + select(0u, 32u, upper) + ((power - bitcast<u32>(1.0)) >> 23u);
}
