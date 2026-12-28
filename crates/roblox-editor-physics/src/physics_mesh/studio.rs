//! Compatibility with places written before the Studio CSGPHS v8 encoder fix.

use super::{canonicalize_hull, encode_canonical, CanonicalHull};
use crate::csgphs::{fidelity_of, read_hulls};
use glam::{DVec3, Vec3};
use rbx_dom_weak::types::{SharedString, Variant};
use rbx_dom_weak::{ustr, WeakDom};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;

// The error in a scalar triple product scales with the three vectors,
// not the full hull. A tiny triangular bevel can sit on a very long wall.
fn roundoff(u: DVec3, v: DVec3, w: DVec3) -> f64 {
    32.0 * f64::EPSILON * u.abs().max_element() * v.abs().max_element() * w.abs().max_element()
}

/// Rebuild a closed triangulation from existing hull corners. A second f32
/// hull calculation can round away a corner on a thin bevel. Use f64 for
/// visibility, while keeping the original f32 values for every vertex.
/// This incremental algorithm is quadratic. Leave unusually large point
/// sets to the normal QuickHull implementation.
pub(super) fn triangulate(points: &[Vec3]) -> Option<CanonicalHull> {
    if !(4..=1024).contains(&points.len()) || points.iter().any(|p| !p.is_finite()) {
        return None;
    }
    let p: Vec<DVec3> = points.iter().map(|v| v.as_dvec3()).collect();
    let farthest =
        |distance: &dyn Fn(DVec3) -> f64| (0..p.len()).max_by(|&i, &j| distance(p[i]).total_cmp(&distance(p[j])));
    // Start with a tetrahedron spanning the length, width and depth.
    let mut a = 0;
    let mut b = farthest(&|q| (q - p[a]).length_squared())?;
    let c = farthest(&|q| (p[b] - p[a]).cross(q - p[a]).length_squared())?;
    let normal = (p[b] - p[a]).cross(p[c] - p[a]);
    let d = farthest(&|q| normal.dot(q - p[a]).abs())?;
    let depth = normal.dot(p[d] - p[a]);
    if depth.abs() <= roundoff(p[b] - p[a], p[c] - p[a], p[d] - p[a]) {
        return None;
    }
    if depth > 0.0 {
        std::mem::swap(&mut a, &mut b);
    }
    let mut faces = vec![[a, b, c], [a, c, d], [c, b, d], [b, a, d]];
    let mut horizon = BTreeSet::new();
    for (i, &q) in p.iter().enumerate() {
        if [a, b, c, d].contains(&i) {
            continue;
        }
        // Each internal edge of the visible patch occurs in both
        // directions. The remaining boundary connects to the new corner.
        horizon.clear();
        faces.retain(|&[x, y, z]| {
            let (u, v, w) = (p[y] - p[x], p[z] - p[x], q - p[x]);
            if u.cross(v).dot(w) <= roundoff(u, v, w) {
                return true;
            }
            for (u, v) in [(x, y), (y, z), (z, x)] {
                if !horizon.remove(&(v, u)) {
                    horizon.insert((u, v));
                }
            }
            false
        });
        faces.extend(horizon.iter().map(|&(u, v)| [u, v, i]));
    }
    (faces.len() == 2 * p.len() - 4).then(|| CanonicalHull {
        verts: points.to_vec(),
        faces,
    })
}

/// The old writer used a streaming level-3 Zstd frame without a pledged
/// length. Native Studio records have the size in the frame descriptor.
/// Limit repairs to that exact writer signature, never a BOX or an unknown
/// version of Studio's data.
fn legacy(blob: &[u8]) -> bool {
    blob.starts_with(b"CSGPHS\x08\0\0\0")
        && matches!(blob.get(10), Some(1..=3))
        && blob.get(11..18) == Some(b"\0\x28\xb5\x2f\xfd\x00\x58")
}

fn upgrade(blob: &[u8]) -> Result<SharedString, String> {
    // Bound inflation before trusting the hull counts from an imported place.
    const LIMIT: u64 = 16 << 20;
    let mut raw = Vec::new();
    let mut decoder = zstd::stream::Decoder::new(&blob[12..]).map_err(|e| e.to_string())?;
    decoder.window_log_max(24).map_err(|e| e.to_string())?;
    decoder
        .take(LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > LIMIT {
        return Err("legacy CSGPHS exceeds 16 MiB".into());
    }
    let (extra, points) = read_hulls(&raw)?;
    if !extra.is_empty() {
        return Err("unexpected extra meshes in legacy CSGPHS".into());
    }
    // Reuse the original piece boundaries and InitialSize-space vertices.
    // Recompressing the old CLERS alone would leave the wrong first edge
    // and, in the old non-manifold fallback, entire triangles missing.
    let mut hulls = points
        .iter()
        .map(|pts| {
            triangulate(pts)
                .or_else(|| canonicalize_hull(pts))
                .ok_or("invalid legacy hull")
        })
        .collect::<Result<Vec<_>, _>>()?;
    encode_canonical(fidelity_of(blob[10])?, &mut hulls).map(SharedString::new)
}

/// Upgrade old generated collision data before packing either the standalone
/// place or the Studio kit. Only touch the shared string, once per distinct
/// blob. Keep transforms, flags, mass properties and authored Studio data.
pub fn upgrade_legacy_collisions(dom: &mut WeakDom) -> Result<usize, String> {
    let key = ustr("PhysicalConfigData");
    let mut cache = HashMap::new();
    let mut edits = Vec::new();
    for inst in dom.descendants() {
        let Some(Variant::SharedString(data)) = inst.properties.get(&key) else {
            continue;
        };
        if !legacy(data.data()) || !roblox_editor_core::doc::is_a(&inst.class, "TriangleMeshPart") {
            continue;
        }
        let fixed = match cache.entry(data.hash()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let value = upgrade(data.data()).map_err(|e| format!("Mesh collision data for {}: {e}", inst.name))?;
                e.insert(value)
            }
        };
        edits.push((inst.referent(), fixed.clone()));
    }
    let count = edits.len();
    for (id, fixed) in edits {
        if let Some(inst) = dom.get_by_ref_mut(id) {
            inst.properties.insert(key, Variant::SharedString(fixed));
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests;
