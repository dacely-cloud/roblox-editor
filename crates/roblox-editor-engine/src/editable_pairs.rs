//! Independent triangle pairs can finish their automatic normal sums in
//! face order with four local accumulators. Their file still contains
//! all six corners. The shared layout owns no mesh, pose or file.
use super::{corner_weight, vertex_bytes, Face, Mesh, Publication, Vec2, Vec3, FACE, HEADER, VERSION, VERTEX};

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    // Indices 0..3 refer to the first triangle. Index 3 introduces the
    // fourth corner, at position 'last' in the second triangle.
    second: [usize; 3],
    last: usize,
    uv: [Vec2; 4],
}

impl Publication {
    pub(super) fn same_layout(&self, mesh: &Mesh) -> bool {
        std::ptr::eq(self.faces.as_ptr(), &*mesh.faces)
            && std::ptr::eq(self.normals.as_ptr(), &*mesh.normals)
            && std::ptr::eq(self.uvs.as_ptr(), &*mesh.uvs)
    }
}

impl Mesh {
    fn pair_faces(&self, ids: [u32; 2]) -> Option<(&Face, &Face)> {
        Some((self.faces.items[ids[0] as usize].as_ref()?, self.faces.items[ids[1] as usize].as_ref()?))
    }

    // A normal belongs to exactly one of the four corners, and to no
    // other pair. Shared corners must agree on all four bindings. The
    // UV pattern is reusable only when all its bits repeat, signed zeros
    // included. No positions or color values enter this proof.
    fn repeated_layout(&self) -> Option<Layout> {
        let (pairs, tail) = self.faces.order.as_chunks::<2>();
        if !tail.is_empty() || pairs.is_empty() {
            return None;
        }
        let mut seen = vec![false; self.normals.items.len()];
        let mut layout: Option<Layout> = None;
        for &pair in pairs {
            let (a, b) = self.pair_faces(pair)?;
            for f in [a, b] {
                if [f.v.len(), f.n.len(), f.c.len(), f.uv.len()] != [3; 4] {
                    return None;
                }
            }
            let mut second = [3; 3];
            let mut last = None;
            for (i, corner) in second.iter_mut().enumerate() {
                if let Some(j) = a.n.iter().position(|id| *id == b.n[i]) {
                    if a.v[j] != b.v[i] || a.uv[j] != b.uv[i] || a.c[j] != b.c[i] {
                        return None;
                    }
                    *corner = j;
                } else if last.replace(i).is_some() {
                    return None;
                }
            }
            let last = last?;
            let [i, j, k] = second;
            if i == j || i == k || j == k {
                return None;
            }
            let mut uv = [Vec2::ZERO; 4];
            for (value, (face, i)) in uv.iter_mut().zip([(a, 0), (a, 1), (a, 2), (b, last)]) {
                let index = self.normals.slot(face.n[i])?;
                if seen[index] || !self.normals.items[index]?.auto {
                    return None;
                }
                seen[index] = true;
                *value = self.uvs.get(face.uv[i]).copied().unwrap_or(Vec2::ZERO);
            }
            if let Some(first) = layout {
                let bits = |u: Vec2| u.to_array().map(f32::to_bits);
                if first.second != second || first.uv.map(bits) != uv.map(bits) {
                    return None;
                }
            } else {
                layout = Some(Layout { second, last, uv });
            }
        }
        layout
    }

    fn verified_layout(&self) -> Option<Layout> {
        let copies = super::super::lock(self.copies.get()?);
        let base = copies.as_ref()?;
        if !base.same_layout(self) || self.skinned() {
            return None;
        }
        *base.layout.get_or_init(|| self.repeated_layout())
    }

    // Only final snapshots use this writer. Their caller needs no bounds.
    pub(super) fn paired_snapshot<const COMPACT: bool>(&self) -> Option<Vec<u8>> {
        let layout = self.verified_layout()?;
        let pairs = self.faces.order.as_chunks::<2>().0;
        let count = u32::try_from(pairs.len().checked_mul(6)?).ok()?;
        let mut out = if COMPACT {
            use roblox_editor_core::assets::paired::{HEAD, ROW};
            let mut bytes = Vec::with_capacity(HEAD.checked_add(pairs.len().checked_mul(ROW)?)?);
            let [i, j, k] = layout.second;
            bytes.push((i | j << 2 | k << 4) as u8);
            for uv in layout.uv {
                bytes.extend_from_slice(uv.to_array().map(f32::to_le_bytes).as_flattened());
            }
            bytes
        } else {
            let body = (count as usize).checked_mul(VERTEX as usize + size_of::<u32>())?;
            let mut bytes = Vec::with_capacity((VERSION.len() + HEADER as usize).checked_add(body)?);
            bytes.extend_from_slice(VERSION);
            bytes.extend_from_slice(&HEADER.to_le_bytes());
            bytes.extend_from_slice(&[VERTEX, FACE]);
            bytes.extend_from_slice(&count.to_le_bytes());
            bytes.extend_from_slice(&(count / 3).to_le_bytes());
            bytes
        };
        for &pair in pairs {
            let (a, b) = self.pair_faces(pair)?;
            let last = layout.last;
            let p = [self.pos(a.v[0])?, self.pos(a.v[1])?, self.pos(a.v[2])?, self.pos(b.v[last])?];
            let normals = layout.normals(p)?;
            let colors = [a.c[0], a.c[1], a.c[2], b.c[last]];
            let mut corners = [[0; VERTEX as usize]; 4];
            let mut row = [[[0; 4]; 7]; 4];
            for q in 0..4 {
                let (rgb, alpha) = self.colors.get(colors[q]).copied().unwrap_or(([1.; 3], 1.));
                let rgba = [rgb[0], rgb[1], rgb[2], alpha];
                let v = vertex_bytes(p[q], normals[q], layout.uv[q], rgba);
                if COMPACT {
                    // Position, normal and the exact packed color. UVs
                    // repeat and tangent padding is always +0.
                    row[q] = [v[0], v[1], v[2], v[3], v[4], v[5], v[9]];
                } else {
                    corners[q].copy_from_slice(v.as_flattened());
                }
            }
            if COMPACT {
                out.extend_from_slice(row.as_flattened().as_flattened());
            } else {
                out.extend_from_slice(corners[..3].as_flattened());
                for index in layout.second {
                    out.extend_from_slice(&corners[index]);
                }
            }
        }
        if !COMPACT {
            for v in 0..count {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        Some(out)
    }
}

impl Layout {
    #[inline]
    fn normals(&self, p: [Vec3; 4]) -> Option<[Vec3; 4]> {
        let mut sums = [Vec3::ZERO; 4];
        let mut flats = [Vec3::ZERO; 2];
        for (t, [x, y, z]) in [[0, 1, 2], self.second].into_iter().enumerate() {
            let (a, b, c) = (p[x], p[y], p[z]);
            if a == b && b == c && a.is_finite() {
                continue;
            }
            let cross = (b - a).cross(c - a);
            // Match the initial +0 in face_normal, but not in the
            // per-triangle flat fallback used by visit_corners.
            flats[t] = cross.normalize_or_zero();
            let n = (Vec3::ZERO + cross).normalize_or_zero();
            sums[x] += n * corner_weight(a, b, c);
            sums[y] += n * corner_weight(b, c, a);
            sums[z] += n * corner_weight(c, a, b);
        }
        for (q, sum) in sums.iter_mut().enumerate() {
            let n = sum.normalize_or_zero();
            *sum = if n.length_squared() > 1e-12 {
                n
            } else {
                // A collapsed or cancelling sum may need a different
                // flat normal on each face. Keep both on the regular path.
                if q != 3
                    && self.second.contains(&q)
                    && flats[0].to_array().map(f32::to_bits) != flats[1].to_array().map(f32::to_bits)
                {
                    return None;
                }
                flats[usize::from(q == 3)]
            };
        }
        Some(sums)
    }
}
