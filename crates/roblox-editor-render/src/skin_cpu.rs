//! The plan by which a skinned mesh's poses go into its vertex buffer where
//! the GPU can't skin (WebGL2 has no compute shaders). The first pose says
//! which corners share a vertex. Uvs and colours stay as they are, and corners
//! of one mesh vertex move together, so a later pose only has to be compared
//! where a vertex joins several mesh vertices.
use std::sync::Arc;

use glam::Vec3;
use roblox_editor_core::vertex::Vertex;

use crate::skin::Base;

pub(crate) struct PosePlan {
    base: Arc<Base>,
    colors: bool,
    /// Every vertex of the buffer as it stays between poses, and its mesh vertex.
    vertices: Vec<(Vertex, u32)>,
    /// Mesh vertices that share a vertex of the buffer while they agree.
    joined: Vec<(u32, u32)>,
}

impl PosePlan {
    /// The plan for `base` in a buffer whose vertices `remap` gives by corner
    /// (None: one a corner). None when its uvs or colours don't fit those.
    pub fn new(base: &Arc<Base>, colors: bool, remap: Option<&[u32]>) -> Option<Self> {
        let corners = base.positions.len();
        if base.corner_unique.len() != corners || remap.is_some_and(|m| m.len() != corners) {
            return None;
        }
        let mut vertices: Vec<Option<(Vertex, u32)>> = Vec::new();
        let mut joined = Vec::new();
        for (corner, &from) in base.corner_unique.iter().enumerate() {
            if from as usize >= base.firsts.len() {
                return None;
            }
            let vertex = Vertex {
                pos: [0.0; 3],
                normal: [0.0; 3],
                projection: [0.0; 4],
                uv: base.uvs.get(corner).map_or([0.0; 2], |u| u.to_array()),
                color: base.colors.get(corner).filter(|_| colors).map_or([0.0; 4], |c| c.to_array()),
                tangent: [0; 4],
            };
            let at = remap.map_or(corner, |m| m[corner] as usize);
            if at >= vertices.len() {
                vertices.resize(at + 1, None);
            }
            match &vertices[at] {
                None => vertices[at] = Some((vertex, from)),
                Some((v, _)) if bytemuck::bytes_of(v) != bytemuck::bytes_of(&vertex) => return None,
                Some((_, first)) if *first != from => joined.push((*first, from)),
                Some(_) => {}
            }
        }
        joined.sort_unstable();
        joined.dedup();
        let vertices = vertices.into_iter().collect::<Option<_>>()?;
        Some(Self { base: base.clone(), colors, vertices, joined })
    }

    pub fn is_for(&self, base: &Arc<Base>, colors: bool) -> bool {
        self.colors == colors && Arc::ptr_eq(&self.base, base)
    }

    /// The buffer's vertices for a pose (`skin::deform_vertices`), and their
    /// box. None when corners that share a vertex now differ.
    pub fn posed(&self, pose: &[(Vec3, Vec3)]) -> Option<(Vec<Vertex>, Option<(Vec3, Vec3)>)> {
        let bits = |at: u32| {
            let (p, n) = pose[at as usize];
            (p.to_array().map(f32::to_bits), n.to_array().map(f32::to_bits))
        };
        if self.joined.iter().any(|&(a, b)| bits(a) != bits(b)) {
            return None;
        }
        let out: Vec<Vertex> = self.vertices.iter().map(|&(vertex, from)| {
            let (p, n) = pose[from as usize];
            Vertex { pos: p.to_array(), normal: n.to_array(), ..vertex }
        }).collect();
        let bounds = roblox_editor_core::vertex::bounds_of(out.iter().map(|v| v.pos));
        Some((out, bounds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat3, Vec2, Vec4};
    use roblox_editor_core::math::Xform;
    use roblox_editor_core::mesh::Skin;

    /// 60 corners on 20 mesh vertices. Vertices 0 and 10 lie at one place, but
    /// different bones move them.
    fn base() -> Arc<Base> {
        let firsts: Vec<u32> = (0..20).collect();
        let corner_unique: Vec<u32> = (0..60).map(|c| c % 20).collect();
        let of = |f: &dyn Fn(u32) -> Vec3| corner_unique.iter().map(|&u| f(u % 10)).collect::<Vec<_>>();
        Arc::new(Base {
            positions: of(&|u| Vec3::new(u as f32 * 0.05, 0.1, -0.02 * u as f32)),
            normals: of(&|u| Vec3::new(1.0, u as f32, 0.5).normalize()),
            uvs: (0..60).map(|c| Vec2::splat((c / 40) as f32)).collect(),
            colors: vec![Vec4::splat(0.5); 60],
            extent: Vec3::new(2.0, 3.0, 4.0),
            center: Vec3::ZERO,
            skin: Skin {
                corner_bones: corner_unique.iter().map(|&u| [(u / 10) as u16, 2, 0, 0]).collect(),
                corner_weights: vec![[0.75, 0.25, 0.0, 0.0]; 60],
                bones: Vec::new(),
                corner_vertex: corner_unique.clone(),
                vertex_bones: Vec::new(),
                vertex_weights: Vec::new(),
            },
            firsts,
            corner_unique,
            facs: None,
            whole: true,
        })
    }

    fn bones(turn: f32, apart: f32) -> Vec<Xform> {
        [0.0, apart, -1.0].map(|x| Xform { pos: Vec3::new(x, turn, 0.0), rot: Mat3::from_rotation_y(turn + x) }).to_vec()
    }

    /// All corners of a pose as `set_mesh` lays them out.
    fn corners(base: &Base, mats: &[Xform]) -> Vec<Vertex> {
        let (p, n) = crate::skin::deform(base, mats, Vec3::splat(1.5), Vec3::X);
        p.iter().zip(&n).enumerate().map(|(i, (p, n))| Vertex {
            pos: p.to_array(), normal: n.to_array(), projection: [0.0; 4],
            uv: base.uvs[i].to_array(), color: base.colors[i].to_array(), tangent: [0; 4],
        }).collect()
    }

    fn shared(corners: &[Vertex]) -> Vec<u32> {
        let mut seen: Vec<&[u8]> = Vec::new();
        corners.iter().map(|v| {
            let bytes = bytemuck::bytes_of(v);
            seen.iter().position(|s| *s == bytes).unwrap_or_else(|| { seen.push(bytes); seen.len() - 1 }) as u32
        }).collect()
    }

    #[test]
    fn a_planned_pose_gives_every_corner_the_same_bytes() {
        let base = base();
        for (first, later, fits) in [(0.0, 0.0, true), (0.0, 0.7, false), (0.7, 0.3, true)] {
            let remap = shared(&corners(&base, &bones(0.2, first)));
            for remap in [Some(remap.as_slice()), None] {
                let plan = PosePlan::new(&base, true, remap).unwrap();
                let mats = bones(1.1, later);
                let pose = crate::skin::deform_vertices(&base, &mats, Vec3::splat(1.5), Vec3::X);
                let Some((verts, bounds)) = plan.posed(&pose) else {
                    assert!(!fits && remap.is_some());
                    continue;
                };
                assert!(fits || remap.is_none());
                let want = corners(&base, &mats);
                for (c, v) in want.iter().enumerate() {
                    let at = remap.map_or(c, |m| m[c] as usize);
                    assert_eq!(bytemuck::bytes_of(&verts[at]), bytemuck::bytes_of(v), "corner {c}");
                }
                assert_eq!(bounds, roblox_editor_core::vertex::bounds_of(want.iter().map(|v| v.pos)));
            }
        }
    }

    #[test]
    fn a_plan_is_refused_where_uvs_differ_on_one_vertex() {
        let base = base();
        assert!(PosePlan::new(&base, true, Some(&base.corner_unique)).is_none());
    }
}
