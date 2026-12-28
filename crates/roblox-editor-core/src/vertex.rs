//! The part-mesh vertex: what the mesh loader, the asset cache and the
//! EditableMesh store hand to the renderer, so it lives below all of them.

use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, PartialEq)]
pub struct Vertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub projection: [f32; 4],
    /// Per-vertex colour (sRGB 0..1); alpha 0 = use the part's Color.
    pub color: [f32; 4],
    /// The mesh's tangent (`tangents`), snorm: xyz the direction U grows
    /// along in the mesh's unit space, w the handedness (the direction V
    /// grows along is w × normal × tangent). All 0 = none: the part shader
    /// then takes the frame from the screen-space derivatives.
    pub tangent: [i8; 4],
}

/// Corners in the renderer's layout from a mesh's arrays: positions and
/// normals per corner, the rest optional (zero when absent).
pub fn corners(
    positions: &[glam::Vec3],
    normals: &[glam::Vec3],
    uvs: &[glam::Vec2],
    colors: &[glam::Vec4],
    planes: &[glam::Vec4],
) -> Vec<Vertex> {
    let tangent = tangents(positions, normals, uvs);
    positions
        .iter()
        .zip(normals)
        .enumerate()
        .map(|(i, (p, n))| Vertex {
            pos: p.to_array(),
            normal: n.to_array(),
            projection: planes.get(i).map(|p| p.to_array()).unwrap_or([0.0; 4]),
            uv: uvs.get(i).map(|u| u.to_array()).unwrap_or([0.0, 0.0]),
            color: colors.get(i).map(|c| c.to_array()).unwrap_or([0.0; 4]),
            tangent: tangent.get(i).copied().unwrap_or([0; 4]),
        })
        .collect()
}

/// The tangent of every corner of a triangle list, the way MikkTSpace (the
/// tangent space Roblox and the usual bakers use for normal maps) makes
/// them: each triangle's direction of growing U, projected on the corner's
/// normal plane and weighted by the corner's angle, summed over the corners
/// that share a position, normal, UV and handedness; the handedness is +1
/// when V grows along normal × U on the triangle, else -1. A corner of a
/// triangle whose UVs are degenerate gets none (all 0), and so does every
/// corner of a mesh without UVs.
pub fn tangents(positions: &[glam::Vec3], normals: &[glam::Vec3], uvs: &[glam::Vec2]) -> Vec<[i8; 4]> {
    use glam::Vec3;
    let n = positions.len();
    if n % 3 != 0 || normals.len() < n || uvs.len() < n || uvs[..n].iter().all(|u| *u == glam::Vec2::ZERO) {
        return Vec::new();
    }
    let key = |i: usize, orient: bool| -> [u32; 9] {
        let (p, q, u) = (positions[i], normals[i], uvs[i]);
        let b = [p.x, p.y, p.z, q.x, q.y, q.z, u.x, u.y].map(f32::to_bits);
        [b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], u32::from(orient)]
    };
    let mut groups: rustc_hash::FxHashMap<[u32; 9], usize> = rustc_hash::FxHashMap::with_capacity_and_hasher(n, Default::default());
    let mut sums: Vec<Vec3> = Vec::new();
    let mut corner_group = vec![usize::MAX; n];
    let mut corner_sign = vec![0i8; n];
    for tri in 0..n / 3 {
        let at = [tri * 3, tri * 3 + 1, tri * 3 + 2];
        let (e1, e2) = (positions[at[1]] - positions[at[0]], positions[at[2]] - positions[at[0]]);
        let (d1, d2) = (uvs[at[1]] - uvs[at[0]], uvs[at[2]] - uvs[at[0]]);
        let area = d1.x * d2.y - d1.y * d2.x;
        if area.abs() < 1e-12 || !area.is_finite() {
            continue;
        }
        let along_u = (e1 * d2.y - e2 * d1.y) * area.signum();
        let along_v = (e2 * d1.x - e1 * d2.x) * area.signum();
        for (k, &i) in at.iter().enumerate() {
            let normal = normals[i].normalize_or_zero();
            // (right-handed when V grows along normal × U, whichever way
            // the triangle is wound)
            let orient = along_u.cross(along_v).dot(normal) >= 0.0;
            let t = (along_u - normal * normal.dot(along_u)).normalize_or_zero();
            let (a, b) = (positions[at[(k + 1) % 3]] - positions[i], positions[at[(k + 2) % 3]] - positions[i]);
            let angle = a.normalize_or_zero().dot(b.normalize_or_zero()).clamp(-1.0, 1.0).acos();
            let g = *groups.entry(key(i, orient)).or_insert_with(|| {
                sums.push(Vec3::ZERO);
                sums.len() - 1
            });
            sums[g] += t * angle;
            corner_group[i] = g;
            corner_sign[i] = if orient { 127 } else { -127 };
        }
    }
    let snorm = |v: f32| (v * 127.0).round().clamp(-127.0, 127.0) as i8;
    (0..n)
        .map(|i| match sums.get(corner_group[i]).map(|t| t.normalize_or_zero()) {
            Some(t) if t != Vec3::ZERO => [snorm(t.x), snorm(t.y), snorm(t.z), corner_sign[i]],
            _ => [0; 4],
        })
        .collect()
}

/// Shares identical corners: the unique vertices and an index per corner,
/// None as soon as more than `max_unique` are needed.
pub fn indexed(verts: &[Vertex], max_unique: usize) -> Option<(Vec<Vertex>, Vec<u32>)> {
    use std::collections::hash_map::Entry;

    let mut seen = rustc_hash::FxHashMap::<&[u8], u32>::with_capacity_and_hasher(verts.len().min(max_unique), Default::default());
    let mut unique: Vec<Vertex> = Vec::new();
    let mut index = Vec::with_capacity(verts.len());
    for v in verts {
        let at = match seen.entry(bytemuck::bytes_of(v)) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                if unique.len() == max_unique {
                    return None;
                }
                let at = unique.len() as u32;
                entry.insert(at);
                unique.push(*v);
                at
            }
        };
        index.push(at);
    }
    Some((unique, index))
}

/// The unit-space box `points` lie in (None when there are none).
pub fn bounds_of(points: impl Iterator<Item = [f32; 3]>) -> Option<(glam::Vec3, glam::Vec3)> {
    points.fold(None, |b: Option<(glam::Vec3, glam::Vec3)>, p| {
        let p = glam::Vec3::from(p);
        Some(b.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))))
    })
}

/// Local-space box of consecutive whole faces in the primary level. The
/// asset worker sees the original corners before indexing. These boxes
/// travel with the mesh so an upload need not read the geometry again.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug, PartialEq)]
pub struct FaceBlock {
    pub mid: glam::Vec3,
    pub half: glam::Vec3,
}

impl FaceBlock {
    /// Balance the number of boxes against the faces in each edge block.
    pub fn stride(count: usize) -> usize {
        (count / 3).isqrt() * 3
    }

    fn partition(corners: &[Vertex]) -> std::sync::Arc<[Self]> {
        if corners.len() <= 3 || !corners.len().is_multiple_of(3) {
            return Default::default();
        }
        let chunks = corners.chunks(Self::stride(corners.len()));
        let mut boxes = Vec::with_capacity(chunks.len());
        for chunk in chunks {
            let mut lo = glam::Vec3::splat(f32::INFINITY);
            let mut hi = glam::Vec3::splat(f32::NEG_INFINITY);
            for v in chunk {
                let p = glam::Vec3::from(v.pos);
                if !p.is_finite() {
                    return Default::default();
                }
                lo = lo.min(p);
                hi = hi.max(p);
            }
            boxes.push(Self { mid: lo * 0.5 + hi * 0.5, half: hi * 0.5 - lo * 0.5 });
        }
        boxes.into()
    }
}

/// A triangle list made ready for its GPU upload where it was parsed (the
/// asset workers), so the render thread only copies it: the corners in the
/// renderer's layout, shared through an index when that saves at least a
/// quarter of them (the renderer's own rule for a mesh that fits a buffer),
/// their box, and the mesh's levels of detail with LOD0's own box.
#[derive(Debug, Clone, Default)]
pub struct Prepared {
    /// Every corner, in order; empty when `indexed` holds them.
    pub corners: Vec<Vertex>,
    /// (unique vertices, index per corner)
    pub indexed: Option<(Vec<Vertex>, Vec<u32>)>,
    /// The number of corners.
    pub count: usize,
    pub bounds: Option<(glam::Vec3, glam::Vec3)>,
    pub lods: crate::mesh::MeshLods,
    /// The box of LOD0's corners when `lods` has levels.
    pub lod0_bounds: Option<(glam::Vec3, glam::Vec3)>,
    pub face_blocks: std::sync::Arc<[FaceBlock]>,
}

impl Prepared {
    /// Corners that fit in fewer than 48 stay a list; otherwise shared when
    /// sharing drops at least a quarter of them.
    pub fn new(corners: Vec<Vertex>, lods: crate::mesh::MeshLods) -> Self {
        let count = corners.len();
        let bounds = bounds_of(corners.iter().map(|v| v.pos));
        let primary = match lods.face_offsets.as_slice() {
            [0, first_end, _, ..] => Some((*first_end as usize).saturating_mul(3).min(count)),
            _ => None,
        };
        let lod0_bounds = primary.and_then(|end| bounds_of(corners[..end].iter().map(|v| v.pos)));
        let face_blocks = FaceBlock::partition(&corners[..primary.unwrap_or(count)]);
        let indexed = (count >= 48).then(|| indexed(&corners, count - count.div_ceil(4))).flatten();
        let corners = if indexed.is_some() { Vec::new() } else { corners };
        Prepared { corners, indexed, count, bounds, lods, lod0_bounds, face_blocks }
    }

    /// The corners in order (rebuilt from the index when shared).
    pub fn corner_list(&self) -> std::borrow::Cow<'_, [Vertex]> {
        match &self.indexed {
            Some((unique, index)) => std::borrow::Cow::Owned(index.iter().map(|i| unique[*i as usize]).collect()),
            None => std::borrow::Cow::Borrowed(&self.corners),
        }
    }

    /// Bytes the upload copies.
    pub fn bytes(&self) -> usize {
        let v = std::mem::size_of::<Vertex>();
        match &self.indexed {
            Some((unique, index)) => unique.len() * v + index.len() * 4,
            None => self.corners.len() * v,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad_strip(n: usize) -> Vec<Vertex> {
        // n quads side by side, two triangles each: 6 corners, 4 unique.
        let mut v = Vec::new();
        for q in 0..n {
            let x = q as f32;
            let c = |dx: f32, y: f32| Vertex { pos: [x + dx, y, 0.0], normal: [0.0, 0.0, 1.0], uv: [0.0; 2], projection: [0.0; 4], color: [0.0; 4], tangent: [0; 4] };
            v.extend([c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0), c(1.0, 1.0), c(0.0, 1.0)]);
        }
        v
    }

    #[test]
    fn prepared_shares_corners_and_gives_them_back_in_order() {
        let corners = quad_strip(10);
        let p = Prepared::new(corners.clone(), Default::default());
        assert_eq!(p.count, 60);
        let (unique, index) = p.indexed.as_ref().expect("shared: 22 of 60 corners are unique");
        assert_eq!(unique.len(), 22);
        assert_eq!(index.len(), 60);
        assert!(p.corners.is_empty());
        assert_eq!(p.corner_list().as_ref(), corners.as_slice());
        assert_eq!(p.bounds, Some((glam::Vec3::ZERO, glam::Vec3::new(10.0, 1.0, 0.0))));
    }

    /// A quad whose U runs along +X and V along +Y gets tangent +X with
    /// handedness +1 on both triangles; mirroring V flips the handedness,
    /// not the tangent; a cylinder's shared corners average their faces.
    #[test]
    fn tangents_follow_u_and_record_the_handedness() {
        use glam::{Vec2, Vec3};
        let quad = [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::ZERO, Vec3::new(1.0, 1.0, 0.0), Vec3::Y];
        let normals = [Vec3::Z; 6];
        let uv: Vec<Vec2> = quad.iter().map(|p| p.truncate()).collect();
        assert!(tangents(&quad, &normals, &uv).iter().all(|t| *t == [127, 0, 0, 127]));
        let mirrored: Vec<Vec2> = uv.iter().map(|u| Vec2::new(u.x, 1.0 - u.y)).collect();
        assert!(tangents(&quad, &normals, &mirrored).iter().all(|t| *t == [127, 0, 0, -127]));
        let turned: Vec<Vec2> = uv.iter().map(|u| Vec2::new(u.y, u.x)).collect();
        assert!(tangents(&quad, &normals, &turned).iter().all(|t| *t == [0, 127, 0, -127]));
        assert!(tangents(&quad, &normals, &[Vec2::ZERO; 6]).is_empty());
        // Wound the other way round, the frame is the same.
        let order = [0, 2, 1, 3, 5, 4];
        let (cw, cw_uv): (Vec<Vec3>, Vec<Vec2>) = order.iter().map(|&i| (quad[i], uv[i])).unzip();
        assert!(tangents(&cw, &normals, &cw_uv).iter().all(|t| *t == [127, 0, 0, 127]));
        // Two faces of a bent strip meet at x = 1 with a shared normal
        // halfway between theirs: that corner's tangent is their average.
        let shared = Vec3::new(1.0, 0.0, 1.0).normalize();
        let strip = [Vec3::ZERO, Vec3::X, Vec3::new(1.0, 1.0, 0.0), Vec3::X, Vec3::new(1.0, 0.0, -1.0), Vec3::new(1.0, 1.0, -1.0)];
        let n = [Vec3::Z, shared, shared, shared, Vec3::X, Vec3::X];
        let u = [Vec2::new(0.0, 0.0), Vec2::new(1.0, 0.0), Vec2::new(1.0, 1.0), Vec2::new(1.0, 0.0), Vec2::new(2.0, 0.0), Vec2::new(2.0, 1.0)];
        let t = tangents(&strip, &n, &u);
        assert_eq!(t[1], t[3]);
        let mid = Vec3::new(f32::from(t[1][0]), f32::from(t[1][1]), f32::from(t[1][2])) / 127.0;
        assert!((mid - Vec3::new(1.0, 0.0, -1.0).normalize()).length() < 0.02, "{mid}");
        assert!(mid.dot(shared).abs() < 0.02);
    }

    #[test]
    fn prepared_keeps_small_meshes_and_measures_lod0() {
        let corners = quad_strip(2);
        let lods = crate::mesh::MeshLods { face_offsets: vec![0, 2, 4], ..Default::default() };
        let p = Prepared::new(corners.clone(), lods);
        assert!(p.indexed.is_none());
        assert_eq!(p.corners, corners);
        assert_eq!(p.lod0_bounds, Some((glam::Vec3::ZERO, glam::Vec3::new(1.0, 1.0, 0.0))));
    }
}
