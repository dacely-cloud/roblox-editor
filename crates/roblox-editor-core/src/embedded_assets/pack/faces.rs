//! Whole rectangular faces a SurfaceGui may be attached to. Do this once on
//! export using the original triangles, before the Studio loader needs them.

use crate::mesh::MeshData;
use std::collections::HashSet;

type Point = [u32; 2];

#[derive(Default)]
struct Patch {
    present: bool,
    invalid: bool,
    edges: HashSet<(Point, Point)>,
}

impl Patch {
    // An exterior triangle is wholly inside the face rectangle. Once every
    // edge in its interior has a mate in the opposite direction, coverage
    // cannot change anywhere inside that rectangle. Any positive coverage
    // then covers it all. Merely summing areas would let duplicates fill a
    // hole. T-junctions we cannot certify keep ordinary material shading.
    fn edge(&mut self, a: Point, b: Point, low: Point, high: Point) {
        for i in 0..2 {
            if a[i] == b[i] && (a[i] == low[i] || a[i] == high[i]) {
                return;
            }
        }
        if !self.edges.remove(&(b, a)) && !self.edges.insert((a, b)) {
            self.invalid = true;
        }
    }
}

/// A bit per Enum.NormalId: Right, Top, Back, Left, Bottom, Front. Use
/// exact bounds throughout. Even a slight bevel can expose a rectangular
/// overlay beyond the model, especially on a scaled or moving accessory.
pub(super) fn planar_faces(mesh: &MeshData) -> u8 {
    let (lo, hi) = (mesh.min, mesh.max);
    if mesh.skin.is_some()
        || !mesh.positions.len().is_multiple_of(3)
        || !mesh.normals.is_empty() && mesh.normals.len() != mesh.positions.len()
        || !lo.is_finite()
        || !hi.is_finite()
        || !lo.cmple(hi).all()
        || mesh.colors_tint
            && !mesh.colors.is_empty()
            && (mesh.colors.len() != mesh.positions.len() || mesh.colors.iter().any(|c| c.w != 1.0))
    {
        return 0;
    }
    let mut faces: [Patch; 6] = Default::default();
    for (index, triangle) in mesh.positions.chunks_exact(3).enumerate() {
        let (a, b, c) = (triangle[0], triangle[1], triangle[2]);
        if !a.cmpge(lo).all()
            || !a.cmple(hi).all()
            || !b.cmpge(lo).all()
            || !b.cmple(hi).all()
            || !c.cmpge(lo).all()
            || !c.cmple(hi).all()
        {
            return 0;
        }
        for axis in 0..3 {
            if a[axis] != b[axis]
                || a[axis] != c[axis]
                || a[axis] != lo[axis] && a[axis] != hi[axis]
            {
                continue;
            }
            let u = (axis + 1) % 3;
            let v = (axis + 2) % 3;
            let x = |p: glam::Vec3| f64::from(p[u]) - f64::from(a[u]);
            let y = |p: glam::Vec3| f64::from(p[v]) - f64::from(a[v]);
            let area = x(b) * y(c) - x(c) * y(b);
            if area == 0.0 || a[axis] != (if area > 0.0 { hi[axis] } else { lo[axis] }) {
                break;
            }
            let face = &mut faces[if area > 0.0 { axis } else { axis + 3 }];
            if face.invalid {
                break;
            }
            // A smoothed bevel can share a plane geometrically while its
            // vertex normals describe a curved reflection. Keep material
            // shading unless every supplied normal agrees with this face.
            if !mesh.normals.is_empty()
                && mesh.normals[3 * index..3 * index + 3].iter().any(|n| {
                    !n.is_finite() || n[u] != 0.0 || n[v] != 0.0 || f64::from(n[axis]) * area <= 0.0
                })
            {
                face.invalid = true;
                break;
            }
            face.present = true;
            // Positions are de-indexed and may be split at UV seams.
            let bits = |n: f32| if n == 0.0 { 0 } else { n.to_bits() };
            let project = |p: glam::Vec3| [bits(p[u]), bits(p[v])];
            let (a, b, c, low, high) =
                (project(a), project(b), project(c), project(lo), project(hi));
            face.edge(a, b, low, high);
            face.edge(b, c, low, high);
            face.edge(c, a, low, high);
            break;
        }
    }
    let mut mask = 0;
    for (i, face) in faces.iter().enumerate() {
        if face.present && !face.invalid && face.edges.is_empty() {
            mask |= 1 << i;
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn mesh(positions: Vec<Vec3>) -> MeshData {
        MeshData {
            min: Vec3::ZERO,
            max: Vec3::ONE,
            positions,
            normals: vec![],
            uvs: vec![],
            colors: vec![],
            colors_tint: false,
            projection_tags: vec![],
            skin: None,
        }
    }

    #[test]
    fn matches_normal_ids_on_every_side_and_at_a_split_seam() {
        let axes = [Vec3::X, Vec3::Y, Vec3::Z];
        for axis in 0..3 {
            let (z, x, y) = (axes[axis], axes[(axis + 1) % 3], axes[(axis + 2) % 3]);
            let mut part = mesh(vec![z, z + x, Vec3::ONE, z, Vec3::ONE, z + y]);
            assert_eq!(planar_faces(&part), 1 << axis);
            let centre = (x + y) * 0.5;
            let neg_zero = Vec3::splat(-0.0);
            part.positions.extend([
                Vec3::ZERO,
                y,
                centre,
                y,
                x + y,
                centre,
                x + y,
                x,
                centre,
                x,
                neg_zero,
                centre,
            ]);
            assert_eq!(planar_faces(&part), (1 << axis) | (1 << (axis + 3)));
        }
    }

    #[test]
    fn keeps_smooth_and_skinned_faces_on_the_material_shader() {
        let mut surface = mesh(vec![
            Vec3::Z,
            Vec3::Z + Vec3::X,
            Vec3::ONE,
            Vec3::Z,
            Vec3::ONE,
            Vec3::Z + Vec3::Y,
        ]);
        surface.normals = vec![Vec3::Z; 6];
        assert_eq!(planar_faces(&surface), 4);
        surface.normals[5] = (Vec3::Z + Vec3::X).normalize();
        assert_eq!(planar_faces(&surface), 0);
        surface.normals[5] = -Vec3::Z;
        assert_eq!(planar_faces(&surface), 0);
        surface.normals.pop();
        assert_eq!(planar_faces(&surface), 0);
        surface.normals.push(Vec3::Z);
        surface.skin = Some(crate::mesh::Skin {
            bones: vec![],
            corner_bones: vec![],
            corner_weights: vec![],
            corner_vertex: vec![],
            vertex_bones: vec![],
            vertex_weights: vec![],
        });
        assert_eq!(planar_faces(&surface), 0);
    }

    #[test]
    fn rejects_partial_duplicate_bevel_transparent_and_invalid_faces() {
        let (a, b, c, d) = (Vec3::Z, Vec3::Z + Vec3::X, Vec3::ONE, Vec3::Z + Vec3::Y);
        let mut surface = mesh(vec![a, b, c]);
        assert_eq!(planar_faces(&surface), 0);
        surface.positions.extend([a, b, c]);
        assert_eq!(planar_faces(&surface), 0);
        surface.positions[4] = c;
        surface.positions[5] = d - Vec3::Z * f32::EPSILON;
        assert_eq!(planar_faces(&surface), 0);
        surface.positions[5] = d;
        assert_eq!(planar_faces(&surface), 4);
        surface.colors = vec![glam::Vec4::ZERO; 6];
        surface.colors_tint = true;
        assert_eq!(planar_faces(&surface), 0);
        surface.colors_tint = false;
        surface.positions.push(a);
        assert_eq!(planar_faces(&surface), 0);
        surface.positions.extend([Vec3::NAN, c]);
        assert_eq!(planar_faces(&surface), 0);
    }
}
