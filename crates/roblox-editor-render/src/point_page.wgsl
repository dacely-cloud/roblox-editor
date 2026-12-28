    // The two shadow words are in the same order as the lamp cursor.
    // For a nonzero word, (word - 1) & ~word gives the bits below its
    // first set bit. A zero word selects the whole word.
    let shadow = g.shadow_page & cursor.mask;
    let low = (shadow - vec2<u32>(1u)) & ~shadow;
    let prefix = vec2<u32>(low.x, select(0u, low.y, shadow.x == 0u));
    var clear = LampCursor(cursor.mask & prefix, cursor.base, cursor.total);
    cursor.mask &= ~prefix;
    while (any(clear.mask != vec2<u32>(0u))) {
        let j = pop_lamp(&clear);
        if (j >= clear.total) { break; }
        // This prefix contains only unshadowed point and spot sources.
        let light = Light(uniform_lamps.lights[j].pos_range, uniform_lamps.lights[j].color,
            uniform_lamps.lights[j].dir, vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0));
        accumulate_lamp(light, point, false, &result);
    }
