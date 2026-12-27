//! Reflect the Studio file directly. Decoding and rebuilding through
//! MeshData would lose the tangent, vertex colour and lower detail levels.

use glam::Vec3;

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
pub(super) fn reflect(bytes: &mut [u8]) -> Option<(Vec3, u32)> {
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
        if !point.is_finite() {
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
    for face in body[start..end].chunks_exact_mut(face_size) {
        if u32_at(face, 0)? >= vertices || u32_at(face, 4)? >= vertices || u32_at(face, 8)? >= vertices {
            return None;
        }
        face[4..12].rotate_left(4);
    }
    let span = max - min;
    span.is_finite().then_some((span, u32::try_from(vertices).ok()?))
}
