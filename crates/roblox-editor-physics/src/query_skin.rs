//! Shape casts whose shape has a margin around it or changes its size on the
//! way (`RaycastParams.Margin`, `RaycastParams.SizeGradient`).
//!
//! The first contact is the first time the gap between the swept shape and
//! the target closes. From the closest points of two convex shapes the gap
//! can close no sooner than the approach along their separating direction
//! allows, so the cast steps by that bound until the gap is gone: it never
//! steps past a contact.
use crate::query_shapes::{gv, parry_pose, parry_shape, rv, BALL};
use glam::{Mat3, Vec3};
use parry::query::closest_points::closest_points_support_map_support_map;
use parry::query::ClosestPoints;
use parry::shape::SupportMap;
use rapier3d::parry;
use rapier3d::prelude as rp;
use roblox_editor_core::math::Xform;

/// The gap at which the two count as touching.
const TOUCH: f32 = 1e-4;
/// A bound on the steps of one cast (a grazing one closes in slowly).
const STEPS: usize = 96;

/// A cast's `Margin` (studs all round) and `SizeGradient` (the shape's own
/// size is `1 + gradient` times itself at the end of the cast).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Skin {
    pub margin: f32,
    pub gradient: f32,
}

impl Skin {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

/// `shape` at `k` times its size.
struct Scaled<'a> {
    shape: &'a dyn SupportMap,
    k: f32,
}

impl SupportMap for Scaled<'_> {
    fn local_support_point(&self, dir: rp::Vector) -> rp::Vector {
        self.shape.local_support_point(dir) * self.k
    }
}

/// The swept shape, made once for all the targets of a cast.
pub struct Sweep {
    shape: rp::SharedShape,
    turn: Mat3,
    start: Xform,
    dir: Vec3,
    len: f32,
    /// The core's reach from its centre (0 for a ball: a point with a skin).
    radius: f32,
    /// The skin at the start, and what it gains a stud.
    skin: f32,
    skin_slope: f32,
    /// What the core's scale gains a stud.
    slope: f32,
}

impl Sweep {
    /// A probe of `query_shapes` kind and size, turned and placed by
    /// `start`, moving `len` studs along unit `dir`. A sphere's radius and
    /// margin are one and grow together; any other shape keeps its margin.
    pub fn new(start: &Xform, size: Vec3, kind: u8, dir: Vec3, len: f32, skin: Skin) -> Self {
        let (shape, turn) = parry_shape(kind, size);
        let slope = skin.gradient / len;
        let ball = kind == BALL;
        let r = size.min_element() * 0.5 + skin.margin;
        Self {
            shape,
            turn,
            start: *start,
            dir,
            len,
            radius: if ball { 0.0 } else { (size * 0.5).length() },
            skin: if ball { r } else { skin.margin },
            skin_slope: if ball { r * slope } else { 0.0 },
            slope,
        }
    }

    /// The first contact with `target` (convex, posed by `pose`) before
    /// `within` studs: (distance, touching point on the target, normal from
    /// the target to the shape). `Err` when the shape starts touching it.
    #[allow(clippy::result_unit_err)]
    pub fn hit(&self, pose: &Xform, turn: Mat3, target: &dyn SupportMap, within: f32) -> Result<Option<(f32, Vec3, Vec3)>, ()> {
        let core = self.shape.as_support_map().ok_or(())?;
        // (about the target: single precision far from the origin)
        let at = Xform { pos: Vec3::ZERO, rot: pose.rot };
        let p1 = parry_pose(&at, turn);
        let from = self.start.pos - pose.pos;
        let within = within.min(self.len);
        let mut t = 0.0f32;
        let mut last = None;
        for step in 0..STEPS {
            let k = if self.radius == 0.0 { 0.0 } else { (1.0 + self.slope * t).max(0.0) };
            let moved = Xform { pos: from + self.dir * t, rot: self.start.rot };
            let p2 = parry_pose(&moved, self.turn);
            let near = closest_points_support_map_support_map(&p1.inv_mul(&p2), target, &Scaled { shape: core, k }, f32::MAX);
            let ClosestPoints::WithinMargin(a, b) = near.transform_by(&p1, &p2) else {
                // (No step goes past a contact: the two have just met, and
                // rounding took the last of the gap.)
                return last.map_or(Err(()), |(a, n)| Ok(Some((t, a, n))));
            };
            let (a, b) = (gv(a), gv(b));
            let apart = (b - a).length();
            let gap = apart - (self.skin + self.skin_slope * t).max(0.0);
            let n = (b - a) / apart.max(1e-12);
            let met = (pose.pos + a, crate::query_shapes::clean_zero_v3(n));
            if gap <= TOUCH {
                return if step == 0 { Err(()) } else { Ok(Some((t, met.0, met.1))) };
            }
            last = Some(met);
            // How fast the gap can close, a stud of the cast.
            let speed = -self.dir.dot(n) + self.radius * self.slope.max(0.0) + self.skin_slope;
            if speed <= 1e-7 {
                return Ok(None);
            }
            // (short of it by half the tolerance: the closest points of two
            // that overlap are not known)
            t += (gap - TOUCH * 0.5) / speed;
            if t >= within {
                return Ok(None);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query_shapes::{BOX, WEDGE};

    fn at(pos: Vec3) -> Xform {
        Xform { pos, rot: Mat3::IDENTITY }
    }

    fn floor(sweep: &Sweep) -> Option<(f32, Vec3, Vec3)> {
        let (s, turn) = parry_shape(BOX, Vec3::new(20.0, 2.0, 20.0));
        sweep.hit(&at(Vec3::ZERO), turn, s.as_support_map().unwrap(), f32::MAX).unwrap()
    }

    fn down(kind: u8, size: Vec3, margin: f32, gradient: f32) -> f32 {
        floor(&Sweep::new(&at(Vec3::Y * 11.0), size, kind, Vec3::NEG_Y, 20.0, Skin { margin, gradient })).unwrap().0
    }

    /// The floor's top is 10 studs below the start.
    #[test]
    fn a_margin_meets_the_floor_that_much_sooner() {
        assert!((down(BOX, Vec3::splat(2.0), 0.5, 0.0) - 8.5).abs() < 1e-3);
        assert!((down(BALL, Vec3::splat(2.0), 0.5, 0.0) - 8.5).abs() < 1e-3);
        assert!((down(BALL, Vec3::ZERO, 1.0, 0.0) - 9.0).abs() < 1e-3);
    }

    /// Half height h (1 + g t / 20) = 10 - t - margin; a sphere's margin
    /// grows with its radius.
    #[test]
    fn a_gradient_scales_the_shape_and_only_a_spheres_margin() {
        assert!((down(BOX, Vec3::splat(2.0), 0.0, 1.0) - 9.0 / 1.05).abs() < 1e-3);
        assert!((down(BOX, Vec3::splat(2.0), 0.5, 1.0) - 8.5 / 1.05).abs() < 1e-3);
        assert!((down(BALL, Vec3::splat(2.0), 0.5, 1.0) - 8.5 / 1.075).abs() < 1e-3);
        assert!((down(BOX, Vec3::splat(2.0), 0.0, -1.0) - 9.0 / 0.95).abs() < 1e-3);
    }

    /// A shape too wide for a gap at its start fits once it has shrunk.
    #[test]
    fn a_shrinking_box_passes_an_edge_the_full_one_meets() {
        let go = |gradient| {
            floor(&Sweep::new(&at(Vec3::new(10.9, 11.0, 0.0)), Vec3::splat(2.0), BOX, Vec3::NEG_Y, 20.0, Skin { margin: 0.0, gradient }))
        };
        assert!(go(0.0).is_some());
        assert!(go(-1.0).is_none());
    }

    #[test]
    fn a_margin_rounds_the_corners() {
        // 0.8 out from the edge both ways, margin 1: it meets the edge, at a slant.
        let (t, p, n) = floor(&Sweep::new(&at(Vec3::new(10.8, 11.0, 0.0)), Vec3::ZERO, BALL, Vec3::NEG_Y, 20.0, Skin { margin: 1.0, gradient: 0.0 })).unwrap();
        assert!((t - 9.4).abs() < 1e-3, "{t}");
        assert!((p - Vec3::new(10.0, 1.0, 0.0)).length() < 1e-2, "{p}");
        assert!((n - Vec3::new(0.8, 0.6, 0.0)).length() < 1e-2, "{n}");
    }

    #[test]
    fn a_shape_that_starts_touching_is_told_apart() {
        let (s, turn) = parry_shape(WEDGE, Vec3::splat(4.0));
        let sweep = Sweep::new(&at(Vec3::ZERO), Vec3::ONE, BOX, Vec3::NEG_Y, 20.0, Skin { margin: 0.1, gradient: 0.0 });
        assert!(sweep.hit(&at(Vec3::ZERO), turn, s.as_support_map().unwrap(), f32::MAX).is_err());
    }
}
