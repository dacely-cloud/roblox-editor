// What blocks local lights (round 26): a voxel grid of how much of each
// voxel the parts fill, around the part of the world in view.
//
// Studio blocks a PointLight / SpotLight / SurfaceLight with Shadows on by
// the parts between it and a surface: Future with shadow maps (hard: a
// 0.2-stud wall leaves the floor behind it at the ambient level), Soft
// through its 4-stud lighting voxels (a closed room keeps its light in,
// but an open wall doesn't: the light gets round it). Lights with Shadows
// off go through everything in both. Measured on corpus lightwall-soft /
// lightwall-real (make_lightwall_place.py); docs/MECHANICS.md "Round 26".
//
// Roblox editor fills the grid from the built-in parts' boxes (MeshParts and
// unions are left out: their box is no guide to their shape) on a worker
// thread, and the part shader marches from the surface toward each shadowed
// light through it (`light_occlusion` in shader.wgsl), one nearest sample
// per voxel: fully solid voxels let exp(-LIGHTOCC_DENSITY × studs of solid)
// of the light through.

use glam::{IVec3, Mat3, Vec3};
use rbx_dom_weak::types::Ref;
use rustc_hash::FxHashMap;

use roblox_editor_core::{asset_work::Pace, mech};
use crate::render::MeshKind;

/// The grid's size in voxels: (X, Y, Z).
pub fn dims() -> [usize; 3] {
    [mech::LIGHTOCC_CELLS_XZ, mech::LIGHTOCC_CELLS_Y, mech::LIGHTOCC_CELLS_XZ]
}

/// Studs per voxel: Soft's are Studio's 4-stud lighting voxels; Realistic's
/// finer, for its shadow-mapped lights.
pub fn voxel_size(soft: bool) -> f32 {
    if soft {
        mech::LIGHTOCC_VOXEL_SOFT
    } else {
        mech::LIGHTOCC_VOXEL_REAL
    }
}

/// Where a grid for this view starts, in voxels: centred LIGHTOCC_AHEAD
/// grid half-widths ahead of the camera (lights that reach what's in view
/// are mostly in front of it), snapped to LIGHTOCC_SNAP voxels so small
/// camera moves keep the same grid.
pub fn origin_for(cam: Vec3, forward: Vec3, voxel: f32) -> [i32; 3] {
    origin_for_with_prev(None, cam, forward, voxel)
}

/// Like [`origin_for`], keeping `prev` while the target centre remains within
/// a small hysteresis deadband around `prev`'s centre so turning left/right
/// across a snap boundary does not thrash the occupancy grid every frame.
pub fn origin_for_with_prev(prev: Option<[i32; 3]>, cam: Vec3, forward: Vec3, voxel: f32) -> [i32; 3] {
    let d = dims();
    let half = d[0] as f32 * voxel * 0.5;
    let centre = cam + forward.normalize_or_zero() * half * mech::LIGHTOCC_AHEAD;
    let s = mech::LIGHTOCC_SNAP;
    if let Some(po) = prev {
        let margin = s as f32 * 0.85;
        let mut inside = true;
        for i in 0..3 {
            let prev_mid = (po[i] + d[i] as i32 / 2) as f32 + s as f32 * 0.5;
            if (centre[i] / voxel - prev_mid).abs() > margin {
                inside = false;
                break;
            }
        }
        if inside {
            return po;
        }
    }
    let mut o = [0; 3];
    for i in 0..3 {
        let v = (centre[i] / voxel).floor() as i32;
        o[i] = v.div_euclid(s) * s - d[i] as i32 / 2;
    }
    o
}

/// One part as the grid needs it.
#[derive(Clone, Copy, PartialEq)]
pub struct Solid {
    pub pos: Vec3,
    pub rot: Mat3,
    pub half: Vec3,
    /// Share of the box the shape fills (a ball 0.52, a wedge 0.5).
    pub fill: f32,
}

/// The share of its box a built-in shape fills.
pub fn fill_of(mesh: MeshKind) -> f32 {
    match mesh {
        MeshKind::Block => 1.0,
        MeshKind::Ball => std::f32::consts::PI / 6.0,
        MeshKind::Cylinder => std::f32::consts::PI / 4.0,
        MeshKind::Wedge => 0.5,
        MeshKind::CornerWedge => 1.0 / 3.0,
    }
}

/// One mesh part's normalized triangles for surface-only voxelization
/// (hollow interiors stay open while solid walls block local lights).
#[derive(Clone)]
pub struct SolidMesh {
    pub pos: Vec3,
    pub rot: Mat3,
    pub scale: Vec3,
    pub tris: std::sync::Arc<Vec<[Vec3; 3]>>,
}

/// One shape of a part.
#[derive(Clone)]
pub enum Shape {
    Solid(Solid),
    Mesh(SolidMesh),
}

impl PartialEq for Shape {
    fn eq(&self, other: &Shape) -> bool {
        match (self, other) {
            (Shape::Solid(a), Shape::Solid(b)) => a == b,
            (Shape::Mesh(a), Shape::Mesh(b)) => {
                a.pos == b.pos && a.rot == b.rot && a.scale == b.scale && std::sync::Arc::ptr_eq(&a.tris, &b.tris)
            }
            _ => false,
        }
    }
}

/// A part, and which of its shapes (a union has several).
pub type ShapeId = (Ref, u32);

/// What stands in a grid's box.
pub struct Gathered {
    pub origin: [i32; 3],
    pub voxel: f32,
    pub shapes: Vec<(ShapeId, Shape)>,
}

/// A filled grid: occupancy 0..255 per voxel, X fastest, then Y, then Z
/// (the texture's width, height and depth).
pub struct OccGrid {
    pub origin: [i32; 3],
    pub voxel: f32,
    pub data: Vec<u8>,
}

impl Gathered {
    /// The grid's box in studs.
    pub fn bounds(origin: [i32; 3], voxel: f32) -> (Vec3, Vec3) {
        let d = dims();
        let lo = Vec3::new(origin[0] as f32, origin[1] as f32, origin[2] as f32) * voxel;
        let hi = lo + Vec3::new(d[0] as f32, d[1] as f32, d[2] as f32) * voxel;
        (lo, hi)
    }
}

/// Voxels of the world, first and last.
type Region = (IVec3, IVec3);

fn grid_region(origin: IVec3) -> Region {
    (origin, origin + IVec3::from_array(dims().map(|n| n as i32)) - 1)
}

/// The grid as it is kept: what each voxel holds, and of which shapes, so that a
/// door that opens takes its old place out and its new one in, and a grid that moves
/// on with the camera reads only the voxels that came in. Always equal to a grid
/// filled from nothing.
pub struct Kept {
    origin: IVec3,
    voxel: f32,
    /// Per voxel: the boxes' shares, summed, and how many triangles cross it.
    solid: Vec<i32>,
    surface: Vec<i32>,
    shapes: FxHashMap<ShapeId, Shape>,
}

impl Kept {
    fn empty(origin: IVec3, voxel: f32) -> Kept {
        let n = dims().iter().product();
        Kept { origin, voxel, solid: vec![0; n], surface: vec![0; n], shapes: FxHashMap::default() }
    }

    /// Brings the grid to what was gathered.
    pub async fn follow(kept: Option<Kept>, g: Gathered, pace: &Pace) -> (OccGrid, Kept) {
        let origin = IVec3::from_array(g.origin);
        let mut me = kept.filter(|kept| kept.voxel == g.voxel).unwrap_or_else(|| Kept::empty(origin, g.voxel));
        let mut gone = std::mem::take(&mut me.shapes);
        let mut stay = Vec::new();
        let mut come = Vec::new();
        for (id, shape) in g.shapes {
            if gone.get(&id) == Some(&shape) {
                gone.remove(&id);
                stay.push((id, shape));
            } else {
                come.push((id, shape));
            }
        }
        let whole = grid_region(me.origin);
        for shape in gone.values() {
            me.stamp(shape, -1, whole, pace).await;
        }
        for region in me.move_to(origin) {
            for (_, shape) in &stay {
                me.stamp(shape, 1, region, pace).await;
            }
        }
        for (_, shape) in &come {
            me.stamp(shape, 1, grid_region(origin), pace).await;
        }
        me.shapes = stay.into_iter().chain(come).collect();
        // (a surface alone blocks most of the light; the inside of a hollow mesh stays open)
        let data = me.solid.iter().zip(&me.surface);
        let data = data.map(|(solid, surface)| (*solid).max(if *surface > 0 { 224 } else { 0 }).min(255) as u8).collect();
        (OccGrid { origin: g.origin, voxel: g.voxel, data }, me)
    }

    /// Moves the grid on and returns the voxels that came in, still empty.
    fn move_to(&mut self, origin: IVec3) -> Vec<Region> {
        let by = origin - self.origin;
        if by == IVec3::ZERO {
            return Vec::new();
        }
        let size = IVec3::from_array(dims().map(|n| n as i32));
        let (lo, hi) = grid_region(origin);
        let (was_lo, was_hi) = grid_region(self.origin);
        self.origin = origin;
        let (from, to) = (lo.max(was_lo), hi.min(was_hi));
        let overlaps = from.cmple(to).all();
        for plane in [&mut self.solid, &mut self.surface] {
            let mut moved = vec![0; plane.len()];
            if overlaps {
                let at = |v: IVec3| ((v.z * size.y + v.y) * size.x + v.x) as usize;
                let row = (to.x - from.x + 1) as usize;
                for z in from.z..=to.z {
                    for y in from.y..=to.y {
                        let v = IVec3::new(from.x, y, z);
                        let (new, old) = (at(v - lo), at(v - was_lo));
                        moved[new..new + row].copy_from_slice(&plane[old..old + row]);
                    }
                }
            }
            *plane = moved;
        }
        if !overlaps {
            return vec![(lo, hi)];
        }
        // The new box less the old one: a slab per axis, each within the last's rest.
        let (mut rest_lo, mut rest_hi) = (lo, hi);
        let mut came = Vec::new();
        for k in 0..3 {
            let (mut a, mut b) = (rest_lo, rest_hi);
            if by[k] > 0 {
                a[k] = to[k] + 1;
                rest_hi[k] = to[k];
            } else if by[k] < 0 {
                b[k] = from[k] - 1;
                rest_lo[k] = from[k];
            } else {
                continue;
            }
            came.push((a, b));
        }
        came
    }

    /// Adds a shape's share to each voxel of `region`, or takes it out (`sign` -1).
    /// It reads the voxels' place in the world, not in the grid, so what was added is
    /// what is taken out after the grid moved on.
    async fn stamp(&mut self, shape: &Shape, sign: i32, region: Region, pace: &Pace) {
        match shape {
            Shape::Solid(solid) => {
                self.stamp_solid(solid, sign, region);
                pace.breathe().await;
            }
            Shape::Mesh(mesh) => {
                // (a very fine mesh by some of its triangles)
                let step = (mesh.tris.len() / 4096).max(1);
                for (i, tri) in mesh.tris.iter().step_by(step).enumerate() {
                    if i % 64 == 0 {
                        pace.breathe().await;
                    }
                    self.stamp_triangle(tri.map(|p| mesh.pos + mesh.rot * (p * mesh.scale)), sign, region);
                }
            }
        }
    }

    fn at(&self, v: IVec3) -> usize {
        let d = dims();
        let v = (v - self.origin).as_uvec3();
        (v.z as usize * d[1] + v.y as usize) * d[0] + v.x as usize
    }

    /// The voxels of `region` that the box from `lo` to `hi` (studs) meets.
    fn met(&self, lo: Vec3, hi: Vec3, region: Region) -> Option<Region> {
        let first = (lo / self.voxel).floor().as_ivec3().max(region.0);
        let last = (hi / self.voxel).floor().as_ivec3().min(region.1);
        first.cmple(last).all().then_some((first, last))
    }

    /// Each voxel gets the share of it the box covers. Per box axis the voxel's
    /// extent along it (its projection) is overlapped with the box: exact for boxes
    /// square to the world, a close estimate for turned ones, and never misses a
    /// thin turned wall.
    fn stamp_solid(&mut self, s: &Solid, sign: i32, region: Region) {
        let v = self.voxel;
        let axes = [s.rot.x_axis, s.rot.y_axis, s.rot.z_axis];
        let ext = axes[0].abs() * s.half.x + axes[1].abs() * s.half.y + axes[2].abs() * s.half.z;
        let Some((a, b)) = self.met(s.pos - ext, s.pos + ext, region) else { return };
        // Half the voxel's extent along each box axis.
        let proj = axes.map(|axis| axis.abs().element_sum() * v * 0.5);
        let h = s.half.to_array();
        let w = s.fill * 255.0;
        for z in a.z..=b.z {
            for y in a.y..=b.y {
                for x in a.x..=b.x {
                    let voxel = IVec3::new(x, y, z);
                    let rel = (voxel.as_vec3() + 0.5) * v - s.pos;
                    let mut share = 1.0;
                    for i in 0..3 {
                        let t = axes[i].dot(rel);
                        let overlap = (t + proj[i]).min(h[i]) - (t - proj[i]).max(-h[i]);
                        if overlap <= 0.0 {
                            share = 0.0;
                            break;
                        }
                        share *= (overlap / (2.0 * proj[i])).min(1.0);
                    }
                    if share > 0.0 {
                        let k = self.at(voxel);
                        self.solid[k] += sign * (share * w + 0.5) as i32;
                    }
                }
            }
        }
    }

    /// Marks only the voxels a mesh's triangle crosses, so hollow interiors (rooms,
    /// arches) stay lit while walls and ceilings block local lights.
    fn stamp_triangle(&mut self, [p0, p1, p2]: [Vec3; 3], sign: i32, region: Region) {
        let v = self.voxel;
        let Some((a, b)) = self.met(p0.min(p1).min(p2), p0.max(p1).max(p2), region) else { return };
        let (e0, e1, e2) = (p1 - p0, p2 - p1, p0 - p2);
        let nrm = e0.cross(p2 - p0);
        if nrm.length_squared() <= 1e-10 {
            return;
        }
        for z in a.z..=b.z {
            for y in a.y..=b.y {
                for x in a.x..=b.x {
                    let voxel = IVec3::new(x, y, z);
                    let c = (voxel.as_vec3() + 0.5) * v;
                    if tri_overlaps_aabb(p0 - c, p1 - c, p2 - c, e0, e1, e2, nrm, Vec3::splat(v * 0.5)) {
                        let k = self.at(voxel);
                        self.surface[k] += sign;
                    }
                }
            }
        }
    }
}

/// Fast Akenine-Möller separating-axis test between a triangle translated into
/// box-local space `(v0, v1, v2)` and an axis-aligned box `[-h, +h]`.
#[inline]
fn tri_overlaps_aabb(
    v0: Vec3,
    v1: Vec3,
    v2: Vec3,
    e0: Vec3,
    e1: Vec3,
    e2: Vec3,
    nrm: Vec3,
    h: Vec3,
) -> bool {
    // 1. Triangle plane vs box.
    let r = h.x * nrm.x.abs() + h.y * nrm.y.abs() + h.z * nrm.z.abs();
    if nrm.dot(v0).abs() > r {
        return false;
    }
    // 2. 9 edge x axis cross-product separating axes.
    for e in [e0, e1, e2] {
        // Cross with X axis: (0, -e.z, e.y)
        let p0 = -v0.y * e.z + v0.z * e.y;
        let p1 = -v1.y * e.z + v1.z * e.y;
        let p2 = -v2.y * e.z + v2.z * e.y;
        let rad = h.y * e.z.abs() + h.z * e.y.abs();
        if p0.min(p1).min(p2) > rad || p0.max(p1).max(p2) < -rad {
            return false;
        }
        // Cross with Y axis: (e.z, 0, -e.x)
        let p0 = v0.x * e.z - v0.z * e.x;
        let p1 = v1.x * e.z - v1.z * e.x;
        let p2 = v2.x * e.z - v2.z * e.x;
        let rad = h.x * e.z.abs() + h.z * e.x.abs();
        if p0.min(p1).min(p2) > rad || p0.max(p1).max(p2) < -rad {
            return false;
        }
        // Cross with Z axis: (-e.y, e.x, 0)
        let p0 = -v0.x * e.y + v0.y * e.x;
        let p1 = -v1.x * e.y + v1.y * e.x;
        let p2 = -v2.x * e.y + v2.y * e.x;
        let rad = h.x * e.y.abs() + h.y * e.x.abs();
        if p0.min(p1).min(p2) > rad || p0.max(p1).max(p2) < -rad {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn follow(kept: Option<Kept>, origin: [i32; 3], shapes: &[Shape]) -> (OccGrid, Kept) {
        let id = |at: usize| (Ref::some(at as u128 + 1), 0);
        let shapes = shapes.iter().enumerate().map(|(at, shape)| (id(at), shape.clone())).collect();
        let pace = Pace::unbroken();
        roblox_editor_core::asset_work::finish(Kept::follow(kept, Gathered { origin, voxel: 4.0, shapes }, &pace))
    }

    fn grid_with(solid: Solid) -> OccGrid {
        follow(None, [0, 0, 0], &[Shape::Solid(solid)]).0
    }

    #[test]
    fn a_followed_grid_equals_one_filled_from_nothing() {
        let turned = Mat3::from_euler(glam::EulerRot::XYZ, 0.3, 0.7, 1.1);
        let wall = |x: f32, rot| Shape::Solid(Solid { pos: Vec3::new(x, 20.3, 40.1), rot, half: Vec3::new(9.0, 14.0, 0.4), fill: 0.9 });
        let tris = std::sync::Arc::new(vec![[Vec3::ZERO, Vec3::X, Vec3::Y], [Vec3::X, Vec3::Z, Vec3::Y]]);
        let mesh = |y: f32| Shape::Mesh(SolidMesh { pos: Vec3::new(31.0, y, 77.0), rot: turned, scale: Vec3::splat(30.0), tris: tris.clone() });
        let steps = [
            ([0, 0, 0], vec![wall(30.0, turned), mesh(10.0), wall(250.0, Mat3::IDENTITY)]),
            ([0, 0, 0], vec![wall(33.7, Mat3::IDENTITY), mesh(10.0), wall(250.0, Mat3::IDENTITY)]),
            ([8, -8, 16], vec![wall(33.7, Mat3::IDENTITY), mesh(14.5), wall(250.0, Mat3::IDENTITY)]),
            ([-8, 0, 0], vec![wall(33.7, Mat3::IDENTITY), mesh(14.5)]),
            ([900, 0, 0], vec![wall(3700.0, turned)]),
        ];
        let mut kept = None;
        for (origin, shapes) in steps {
            let (grid, now) = follow(kept.take(), origin, &shapes);
            let fresh = follow(None, origin, &shapes).0;
            assert!(grid.data == fresh.data, "{origin:?}");
            assert!(fresh.data.iter().any(|v| *v > 0));
            kept = Some(now);
        }
    }

    #[test]
    fn hollow_mesh_blocks_walls_without_filling_interior() {
        // Two vertical wall quads at x = 8 and x = 24 (voxel x = 2 and x = 6, voxel size = 4),
        // leaving the interior x = 12..20 (voxel x = 3, 4, 5) completely empty!
        let tris = std::sync::Arc::new(vec![
            [Vec3::new(-0.5, -0.5, -0.5), Vec3::new(-0.5, 0.5, -0.5), Vec3::new(-0.5, 0.5, 0.5)],
            [Vec3::new(-0.5, -0.5, -0.5), Vec3::new(-0.5, 0.5, 0.5), Vec3::new(-0.5, -0.5, 0.5)],
            [Vec3::new(0.5, -0.5, -0.5), Vec3::new(0.5, 0.5, 0.5), Vec3::new(0.5, 0.5, -0.5)],
            [Vec3::new(0.5, -0.5, -0.5), Vec3::new(0.5, -0.5, 0.5), Vec3::new(0.5, 0.5, 0.5)],
        ]);
        let mesh = SolidMesh {
            pos: Vec3::new(18.0, 20.0, 20.0),
            rot: Mat3::IDENTITY,
            scale: Vec3::new(16.0, 12.0, 12.0), // walls at x = 10 (voxel 2) and x = 26 (voxel 6)
            tris,
        };
        let (g, _) = follow(None, [0, 0, 0], &[Shape::Mesh(mesh)]);
        assert!(at(&g, 2, 5, 5) > 0, "left wall voxel should occlude");
        assert!(at(&g, 6, 5, 5) > 0, "right wall voxel should occlude");
        assert_eq!(at(&g, 4, 5, 5), 0, "hollow interior voxel must stay unoccluded");
    }

    fn at(g: &OccGrid, x: usize, y: usize, z: usize) -> u8 {
        let d = dims();
        g.data[(z * d[1] + y) * d[0] + x]
    }

    #[test]
    fn square_box_fills_its_share() {
        // A 1-stud wall across voxel x 2 (studs 8..12), at studs 8.5..9.5.
        let g = grid_with(
            Solid { pos: Vec3::new(9.0, 20.0, 20.0), rot: Mat3::IDENTITY, half: Vec3::new(0.5, 8.0, 8.0), fill: 1.0 },
        );
        assert_eq!(at(&g, 2, 5, 5), 64); // a quarter of the voxel
        assert_eq!(at(&g, 1, 5, 5), 0);
        assert_eq!(at(&g, 3, 5, 5), 0);
    }

    #[test]
    fn turned_thin_wall_is_not_missed() {
        // A 0.5-stud wall turned 45° about Y through voxel centres.
        let rot = Mat3::from_rotation_y(std::f32::consts::FRAC_PI_4);
        let g = grid_with(
            Solid { pos: Vec3::new(42.0, 42.0, 42.0), rot, half: Vec3::new(10.0, 10.0, 0.25), fill: 1.0 },
        );
        let hit = (8..=12).filter(|&x| at(&g, x, 10, 20 - x) > 0).count();
        assert_eq!(hit, 5, "voxels along the wall");
    }
}
