//! Reflect the Studio file directly. Decoding and rebuilding through
//! MeshData would lose the tangent, vertex colour and lower detail levels.

use glam::{Vec2, Vec3};

fn u16_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u16::from_le_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?) as usize)
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_le_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

// Same binary layouts as mesh::parse_v2/v3/v4. Keep all original LOD
// boundaries and transform every face, including those outside LOD0.
// Return the indexed vertex count across all LODs, before any expansion
// to triangle corners. The reflected file keeps the same vertex table.
pub(super) fn prepare(bytes: &mut [u8]) -> Option<(Vec3, u32, Option<String>)> {
    let newline = bytes.iter().take(16).position(|&b| b == b'\n')?;
    let (prefix, body) = bytes.split_at_mut(newline + 1);
    let version = std::str::from_utf8(prefix).ok()?.trim_end();
    let header = u16_at(body, 0)?;
    if header > body.len() {
        return None;
    }
    let (stride, face_size, vertices, triangles, lods) = match version {
        "version 2.00" if header >= 12 => (body[2] as usize, body[3] as usize, u32_at(body, 4)?, u32_at(body, 8)?, 0),
        "version 3.00" | "version 3.01" if header >= 16 => {
            let lods = u16_at(body, 4)?.checked_mul(u16_at(body, 6)?)?;
            (body[2] as usize, body[3] as usize, u32_at(body, 8)?, u32_at(body, 12)?, lods)
        }
        "version 4.00" | "version 4.01" | "version 5.00" if header >= 24 => {
            // A bone palette or facial deformation needs its own mirrored
            // bind pose. Leave those meshes to their existing runtime.
            if u16_at(body, 14)? != 0 || (version == "version 5.00" && (header < 32 || u32_at(body, 28)? != 0)) {
                return None;
            }
            (40, 12, u32_at(body, 4)?, u32_at(body, 8)?, 4 * u16_at(body, 12)?)
        }
        _ => return None,
    };
    if stride < 24 || face_size < 12 || vertices == 0 || triangles == 0 {
        return None;
    }
    let start = header.checked_add(vertices.checked_mul(stride)?)?;
    let end = start.checked_add(triangles.checked_mul(face_size)?)?;
    if end.checked_add(lods)? > body.len() {
        return None;
    }
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for record in body[header..start].chunks_exact_mut(stride) {
        let xyz = [0, 4, 8].map(|i| f32::from_le_bytes([record[i], record[i + 1], record[i + 2], record[i + 3]]));
        let point = Vec3::from_array(xyz);
        // Reject non-finite normals and texture coordinates before creating
        // a second copy. Color and tangent channels are packed bytes.
        let mut fields = record[12..stride.min(32)].chunks_exact(4);
        if !point.is_finite() || fields.any(|b| !f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_finite()) {
            return None;
        }
        min = min.min(point);
        max = max.max(point);
        // Negate position X and normal X. Texture coordinates stay with the
        // same vertex, even on a texture atlas or an asymmetric outline.
        record[3] ^= 0x80;
        record[15] ^= 0x80;
        if stride >= 36 {
            // Signed tangent X and handedness both change under a reflection.
            for i in [32, 35] {
                record[i] = (record[i] as i8).saturating_neg() as u8;
            }
        }
    }
    // A triangle can be entirely on either side of each local axis or
    // span it. Bound all triangles in each of those combinations, including
    // the coarser LODs. No vertices or indices are added to the mesh.
    let mut regions = [(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)); 3 * 3 * 3];
    let (records, faces) = body[header..end].split_at_mut(start - header);
    for face in faces.chunks_exact_mut(face_size) {
        let mut low = Vec3::splat(f32::INFINITY);
        let mut high = Vec3::splat(f32::NEG_INFINITY);
        for offset in [0, 4, 8] {
            let index = u32_at(face, offset)?;
            if index >= vertices {
                return None;
            }
            let point = &records[index * stride..];
            let read = |at: usize| f32::from_le_bytes([point[at], point[at + 1], point[at + 2], point[at + 3]]);
            // Culling runs in the original part's local frame.
            let p = Vec3::new(-read(0), read(4), read(8));
            low = low.min(p);
            high = high.max(p);
        }
        let mut region = 0;
        for axis in 0..3 {
            region = region * 3 + usize::from(low[axis] > 0.0) + usize::from(high[axis] >= 0.0);
        }
        let (a, b) = &mut regions[region];
        *a = a.min(low);
        *b = b.max(high);
        face[4..12].rotate_left(4);
    }
    let span = max - min;
    span.is_finite().then(|| (span, vertices as u32, encode_regions(min, max, &regions)))
}

#[cfg(test)]
pub(super) fn reflect(bytes: &mut [u8]) -> Option<(Vec3, u32)> {
    prepare(bytes).map(|(span, vertices, _)| (span, vertices))
}

/// Coordinates are outward-rounded cells in a 256-unit part. Lower
/// endpoints decode to the start of the cell and upper ones to its end.
/// Hex keeps the attribute safe for both text and binary serialisation.
fn encode_regions(min: Vec3, max: Vec3, regions: &[(Vec3, Vec3)]) -> Option<String> {
    use std::fmt::Write;
    if min != -max {
        // An offset mesh needs the engine's pivot convention.
        return None;
    }
    let mut result = String::new();
    for &(low, high) in regions {
        if !low.is_finite() {
            continue;
        }
        let mut bounds = [0u8; 6];
        for axis in 0..3 {
            let extent = f64::from(max[axis]) - f64::from(min[axis]);
            if extent > 0.0 {
                let cell = |x: f32| 256.0 * (f64::from(x) - f64::from(min[axis])) / extent;
                bounds[axis] = (cell(low[axis]).ceil() - 1.0) as u8;
                bounds[axis + 3] = cell(high[axis]).floor() as u8;
            } else {
                bounds[axis + 3] = u8::MAX;
            }
        }
        if bounds == [0, 0, 0, 255, 255, 255] {
            return None;
        }
        for byte in bounds {
            write!(&mut result, "{byte:02x}").ok()?;
        }
    }
    (!result.is_empty()).then_some(result)
}

/// Recognise only the two layouts that a regular UV grid can reproduce.
/// Check the reflected file itself, before a flat mesh gets a minimum part depth.
/// The ordinary mirrored asset remains available for every other layout.
pub(super) fn panel_planes(bytes: &[u8], span: Vec3) -> Option<u8> {
    // FileMesh v2 with a 12-byte header, 40-byte vertices and 12-byte triangles.
    let body = bytes.strip_prefix(b"version 2.00\n")?;
    if body.get(..4)? != [12, 0, 40, 12] || !span.is_finite() || span.x <= 0.0 || span.y <= 0.0 {
        return None;
    }
    let vertices = u32_at(body, 4)?;
    let planes = match (vertices, u32_at(body, 8)?) {
        (4, 2) if span.z == 0.0 => 1usize,
        (8, 4) if span.z > 0.0 => 2,
        _ => return None,
    };
    let records = body.get(12..)?;
    if records.len() != vertices * 40 + planes * 24 {
        return None;
    }
    let (points, faces) = records.split_at(vertices * 40);
    let corners = [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE];
    // An exported face can have a few ulps of depth variation. Bound the
    // allowance per axis so a long, thin panel cannot hide a bent surface.
    let tolerance = span * (8.0 * f32::EPSILON);
    let mut slots = [0usize; 8];
    let mut seen = 0u8;
    for (i, point) in points.chunks_exact(40).enumerate() {
        let read = |at: usize| Some(f32::from_le_bytes(point.get(at..at + 4)?.try_into().ok()?));
        let position = Vec3::new(read(0)?, read(4)?, read(8)?);
        let nz = read(20)?;
        let side = usize::from(nz > 0.0);
        if side >= planes || nz.abs() != 1.0 || read(12)? != 0.0 || read(16)? != 0.0 {
            return None;
        }
        let uv = Vec2::new(read(24)?, read(28)?);
        let corner = corners.iter().position(|&value| value == uv)?;
        let expected = Vec3::new((0.5 - uv.x) * nz, 0.5 - uv.y, 0.5 * nz) * span;
        // Tangent follows U. Its signed handedness is -127 and the vertex is opaque white.
        let tx = if side == 0 { 127u8 } else { 129 };
        if !(position - expected).abs().cmple(tolerance).all() || point[32..] != [tx, 0, 0, 129, 255, 255, 255, 255] {
            return None;
        }
        let slot = 4 * side + corner;
        if seen & (1 << slot) != 0 {
            return None;
        }
        seen |= 1 << slot;
        slots[i] = slot;
    }
    let mut omitted = [0u8; 2];
    for face in faces.chunks_exact(12) {
        let id = |at| slots[..vertices].get(u32_at(face, at)?).copied();
        let (a, b, c) = (id(0)?, id(4)?, id(8)?);
        let side = a / 4;
        if b / 4 != side || c / 4 != side {
            return None;
        }
        let (a, b, c) = (a % 4, b % 4, c % 4);
        if (corners[b] - corners[a]).perp_dot(corners[c] - corners[a]) != 1.0 {
            return None;
        }
        omitted[side] |= 0x0fu8 ^ ((1 << a) | (1 << b) | (1 << c));
    }
    // On each plane the two triangles must omit opposite corners to share a diagonal.
    omitted[..planes].iter().all(|&mask| matches!(mask, 6 | 9)).then_some(planes as u8)
}
