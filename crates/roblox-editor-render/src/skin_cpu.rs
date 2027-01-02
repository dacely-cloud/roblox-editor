//! The plan by which a skinned mesh's poses go into its vertex buffer where
//! the GPU can't skin (WebGL2 has no compute shaders). The first pose says
//! which corners share a vertex. Uvs and colours stay as they are, and corners
//! of one mesh vertex move together, so a later pose only has to be compared
//! where a vertex joins several mesh vertices.
use std::sync::Arc;

use glam::{Vec3, Vec3A};
use roblox_editor_core::math::Xform;
use roblox_editor_core::vertex::Vertex;

use crate::skin::{Base, Bone, Posing, RestCorner};

pub(crate) struct PosePlan {
    base: Arc<Base>,
    colors: bool,
    /// Every vertex of the buffer as it stays between poses, and its mesh vertex.
    /// Posing writes the place and normal into them.
    vertices: Vec<Vertex>,
    from: Vec<u32>,
    /// Mesh vertices that share a vertex of the buffer while they agree.
    joined: Vec<(u32, u32)>,
    /// Every joined corner agrees in every pose. Write one result per
    /// buffer vertex directly, with no second table of deformed vertices.
    direct: bool,
    /// Inputs in buffer order for direct writes, otherwise in mesh vertex order.
    rest: Vec<RestCorner>,
    scale: Option<Vec3>,
    /// The bones and mesh vertices of the pose being written.
    bones: Vec<Bone>,
    pose: Vec<(Vec3A, Vec3A)>,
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
        let (vertices, from): (Vec<_>, Vec<_>) =
            vertices.into_iter().collect::<Option<Vec<_>>>()?.into_iter().unzip();
        // A seam can split two mesh vertices that always move together.
        // Use the first corner just as deform() does. Equal at rest isn't
        // enough: a change of weights can separate them on a later pose.
        let inputs = |vertex: u32| {
            let i = base.firsts[vertex as usize] as usize;
            (
                base.positions[i].to_array().map(f32::to_bits),
                base.normals[i].to_array().map(f32::to_bits),
                base.skin.corner_bones[i],
                base.skin.corner_weights[i].map(f32::to_bits),
            )
        };
        // Keep reusing the mesh pose if UV splits would make more work.
        let direct = from.len() <= base.firsts.len()
            && joined.iter().all(|&(a, b)| inputs(a) == inputs(b));
        if direct {
            joined = Vec::new();
        } else {
            joined.sort_unstable();
            joined.dedup();
        }
        Some(Self {
            base: base.clone(), colors, vertices, from, joined, direct,
            rest: Vec::new(), scale: None, bones: Vec::new(), pose: Vec::new(),
        })
    }

    pub fn is_for(&self, base: &Arc<Base>, colors: bool) -> bool {
        self.colors == colors && Arc::ptr_eq(&self.base, base)
    }

    /// The buffer's vertices for the pose `skin::deform` gives, and their
    /// box. None when corners that share a vertex now differ.
    pub fn posed(&mut self, mats: &[Xform], scale: Vec3, origin: Vec3) -> Option<(&[Vertex], Option<(Vec3, Vec3)>)> {
        let posing = Posing::new(&self.base, scale, origin);
        if self.scale != Some(scale) {
            self.rest.clear();
            if self.direct {
                self.rest.extend(self.from.iter().map(|&u| {
                    posing.rest(&self.base, self.base.firsts[u as usize] as usize)
                }));
            } else {
                self.rest.extend(self.base.firsts.iter().map(|&c| posing.rest(&self.base, c as usize)));
            }
            self.scale = Some(scale);
        }
        self.bones.clear();
        self.bones.extend(crate::skin::palette_bones(mats));
        if self.direct {
            let posed = self.rest.iter().map(|rest| posing.direct_corner(rest, &self.bones));
            let bounds = Self::write(&mut self.vertices, posed);
            return Some((&self.vertices, bounds));
        }
        self.pose.clear();
        self.pose.extend(self.rest.iter().map(|rest| posing.corner(rest, &self.bones)));
        let bits = |at: u32| {
            let (p, n) = self.pose[at as usize];
            (p.to_array().map(f32::to_bits), n.to_array().map(f32::to_bits))
        };
        if self.joined.iter().any(|&(a, b)| bits(a) != bits(b)) {
            return None;
        }
        let bounds = Self::write(&mut self.vertices, self.from.iter().map(|&u| self.pose[u as usize]));
        Some((&self.vertices, bounds))
    }

    fn write(
        vertices: &mut [Vertex],
        posed: impl Iterator<Item = (Vec3A, Vec3A)>,
    ) -> Option<(Vec3, Vec3)> {
        let mut bounds: Option<(Vec3A, Vec3A)> = None;
        for (vertex, (p, n)) in vertices.iter_mut().zip(posed) {
            vertex.pos = p.to_array();
            vertex.normal = n.to_array();
            bounds = Some(bounds.map_or((p, p), |(lo, hi)| (lo.min(p), hi.max(p))));
        }
        bounds.map(|(lo, hi)| (lo.into(), hi.into()))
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
    fn identical_skin_inputs_can_be_posed_in_buffer_order() {
        let mut b = Arc::try_unwrap(base()).ok().unwrap();
        b.uvs.fill(Vec2::ZERO);
        for (c, &u) in b.corner_unique.iter().enumerate() {
            b.skin.corner_bones[c][0] = 1;
            if u % 2 == 0 {
                b.skin.corner_weights[c] = [1.0, 0.0, 0.0, 0.0];
            }
        }
        let base = Arc::new(b);
        let remap = shared(&corners(&base, &bones(0.5, 0.0)));
        let mut plan = PosePlan::new(&base, true, Some(&remap)).unwrap();
        assert!(plan.direct);
        assert_eq!(plan.vertices.len(), 10);
        for (mats, scale) in [
            (bones(-0.0, 0.0), Vec3::ONE),
            (bones(0.7, -0.8), Vec3::new(2.0, 0.75, 1.5)),
            (Vec::new(), Vec3::ONE), // a missing bone pulls the vertex to the origin
            (bones(1.1, 0.6), Vec3::ONE),
        ] {
            let origin = Vec3::new(18.2, -3.4, 0.0);
            let (p, n) = crate::skin::deform(&base, &mats, scale, origin);
            let (verts, bounds) = plan.posed(&mats, scale, origin).unwrap();
            for (c, &at) in remap.iter().enumerate() {
                let expected = Vertex {
                    pos: p[c].to_array(), normal: n[c].to_array(), projection: [0.0; 4],
                    uv: base.uvs[c].to_array(), color: base.colors[c].to_array(), tangent: [0; 4],
                };
                assert_eq!(bytemuck::bytes_of(&verts[at as usize]), bytemuck::bytes_of(&expected), "corner {c}");
            }
            assert_eq!(bounds, roblox_editor_core::vertex::bounds_of(p.iter().map(|v| v.to_array())));
            assert_eq!(plan.rest.len(), 10);
            assert!(plan.pose.is_empty());
        }
    }

    #[test]
    fn a_planned_pose_gives_every_corner_the_same_bytes() {
        let base = base();
        for (first, later, fits) in [(0.0, 0.0, true), (0.0, 0.7, false), (0.7, 0.3, true)] {
            let remap = shared(&corners(&base, &bones(0.2, first)));
            for remap in [Some(remap.as_slice()), None] {
                let mut plan = PosePlan::new(&base, true, remap).unwrap();
                let mats = bones(1.1, later);
                // (a pose at another scale before leaves nothing behind)
                plan.posed(&bones(0.4, first), Vec3::new(1.0, 2.0, 0.5), Vec3::Y);
                let Some((verts, bounds)) = plan.posed(&mats, Vec3::splat(1.5), Vec3::X) else {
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

    /// The formula written out for one corner, a number at a time.
    fn plain(base: &Base, mats: &[Xform], scale: Vec3, origin: Vec3, i: usize) -> [Vec3; 2] {
        let to_part = base.extent * scale;
        let from_part = Vec3::ONE / to_part.max(Vec3::splat(1e-6));
        let at = base.positions[i] * to_part;
        let normal = (base.normals[i] * from_part).normalize_or_zero();
        let (mut q, mut m, mut total) = (Vec3::ZERO, Vec3::ZERO, 0.0);
        for (&b, &w) in base.skin.corner_bones[i].iter().zip(&base.skin.corner_weights[i]) {
            let Some(x) = mats.get(b as usize).filter(|_| w > 0.0) else { continue };
            q += (x.pos + x.rot * at) * w;
            m += (x.rot * normal) * w;
            total += w;
        }
        if (1.0f32 - total).abs() > 1e-4 {
            q += origin * (1.0 - total);
        }
        [q * from_part, m.normalize_or_zero() * to_part]
    }

    #[test]
    fn a_pose_is_the_plain_formula_to_the_last_bit() {
        let mut base = Arc::try_unwrap(base()).ok().unwrap();
        base.skin.corner_weights[7] = [0.4, 0.3, 0.0, 0.0];
        base.skin.corner_bones[9] = [1, 40, 0, 2];
        base.skin.corner_weights[9] = [0.2, 0.5, 0.1, 0.2];
        for step in 0..200 {
            let mats = bones(step as f32 * 0.37, step as f32 * 0.11 - 3.0);
            let scale = Vec3::new(1.5, 0.3 + step as f32 * 0.01, 2.7);
            let origin = Vec3::new(130.7, -4.2, 0.33);
            let (p, n) = crate::skin::deform(&base, &mats, scale, origin);
            for c in 0..base.firsts.len() {
                let bits = |v: Vec3| v.to_array().map(f32::to_bits);
                assert_eq!([p[c], n[c]].map(bits), plain(&base, &mats, scale, origin, c).map(bits), "corner {c}");
            }
        }
    }

    #[test]
    fn a_plan_is_refused_where_uvs_differ_on_one_vertex() {
        let base = base();
        assert!(PosePlan::new(&base, true, Some(&base.corner_unique)).is_none());
    }
}
