//! Several short rays from one place, as a Humanoid sends them each step for
//! its floor and its ladder. The parts near them are looked up once, and every ray
//! is cast against those alone instead of through the tree of the whole world.
//!
//! The answer is the one `QueryPipeline::cast_ray_and_get_normal` gives: the
//! nearest hit, cast with the same shapes and poses. Where two parts are hit at
//! exactly the same distance that search keeps the one its tree visits first, so
//! a tie is left to it.

use super::rp;
use rapier3d::parry::bounding_volume::BoundingVolume as _;
use rapier3d::parry::query::RayCast as _;

/// Added on every side of the lookup, so that rounding cannot lose a part a ray grazes.
const MARGIN: f32 = 0.01;

/// The colliders a group of rays can meet.
pub(super) struct Near<'a> {
    pipeline: &'a rp::QueryPipeline<'a>,
    /// Each with its box in the world's tree: a ray that misses the box is not cast.
    list: Vec<(rp::ColliderHandle, &'a rp::Collider, rp::Aabb)>,
}

impl<'a> Near<'a> {
    /// What `pipeline` finds in `region`, which holds every ray that will be cast.
    pub fn in_region(pipeline: &'a rp::QueryPipeline<'a>, region: rp::Aabb) -> Self {
        Self::of(pipeline, pipeline.intersect_aabb_conservative(region.loosened(MARGIN)))
    }

    /// Only the given colliders, which `pipeline` has let through its filter.
    pub fn of(pipeline: &'a rp::QueryPipeline<'a>, found: impl Iterator<Item = (rp::ColliderHandle, &'a rp::Collider)>) -> Self {
        let boxed = |(h, co): (rp::ColliderHandle, &'a rp::Collider)| Some((h, co, pipeline.bvh.leaf_node(h.into_raw_parts().0)?.aabb()));
        Near { pipeline, list: found.filter_map(boxed).collect() }
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The distance to the first hit, before `reach`.
    pub fn distance(&self, ray: &rp::Ray, reach: f32) -> Option<f32> {
        let mut best = reach;
        for (_, co, bounds) in &self.list {
            if bounds.cast_local_ray(ray, best, true).is_some() {
                if let Some(toi) = co.shape().cast_ray(co.position(), ray, best, true) {
                    best = best.min(toi);
                }
            }
        }
        (best < reach).then_some(best)
    }

    /// The first hit before `reach` on a collider not in `skip`.
    pub fn cast(&self, ray: &rp::Ray, reach: f32, skip: &[rp::ColliderHandle]) -> Option<(rp::ColliderHandle, rp::RayIntersection)> {
        let mut best: Option<(rp::ColliderHandle, rp::RayIntersection)> = None;
        let mut tie = false;
        for (h, co, bounds) in &self.list {
            let limit = best.as_ref().map_or(reach, |(_, hit)| hit.time_of_impact);
            if skip.contains(h) || bounds.cast_local_ray(ray, limit, true).is_none() {
                continue;
            }
            let Some(hit) = co.shape().cast_ray_and_get_normal(co.position(), ray, limit, true) else { continue };
            if hit.time_of_impact < limit {
                best = Some((*h, hit));
                tie = false;
            } else if best.is_some() && hit.time_of_impact == limit {
                tie = true;
            }
        }
        if tie {
            let listed = |h: rp::ColliderHandle, _: &rp::Collider| !skip.contains(&h) && self.list.iter().any(|(l, _, _)| *l == h);
            let filter = rp::QueryFilter::default().predicate(&listed);
            return rp::QueryPipeline { filter, ..*self.pipeline }.cast_ray_and_get_normal(ray, reach, true);
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small fixed sequence of numbers in 0..1.
    struct Numbers(u32);

    impl Numbers {
        fn next(&mut self) -> f32 {
            self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (self.0 >> 8) as f32 / (1u32 << 24) as f32
        }

        fn vec(&mut self, spread: f32) -> rp::Vector {
            let mut n = || (self.next() - 0.5) * spread;
            rp::Vector::new(n(), n(), n())
        }
    }

    /// Boxes (some side by side, so that a ray meets two at once), balls, cylinders and wedges.
    fn scene(n: &mut Numbers) -> rp::PhysicsWorld {
        let mut world = rp::PhysicsWorld::new();
        for i in 0..120 {
            let half = n.vec(4.0).abs() + rp::Vector::splat(0.1);
            let shape = match i % 5 {
                0 | 1 => rp::ColliderBuilder::cuboid(half.x, half.y, half.z),
                2 => rp::ColliderBuilder::ball(half.x),
                3 => rp::ColliderBuilder::cylinder(half.y, half.x),
                _ => rp::ColliderBuilder::convex_hull(&[
                    rp::Vector::new(-half.x, -half.y, -half.z), rp::Vector::new(half.x, -half.y, -half.z),
                    rp::Vector::new(-half.x, -half.y, half.z), rp::Vector::new(half.x, -half.y, half.z),
                    rp::Vector::new(-half.x, half.y, half.z), rp::Vector::new(half.x, half.y, half.z),
                ]).unwrap(),
            };
            let turned = if i % 5 == 0 { rp::Vector::ZERO } else { n.vec(6.0) };
            world.insert_collider(shape.translation(n.vec(16.0)).rotation(turned), None);
        }
        for x in -4..4 {
            for z in -4..4 {
                world.insert_collider(rp::ColliderBuilder::cuboid(1.0, 0.5, 1.0).translation(rp::Vector::new(x as f32 * 2.0, -8.0, z as f32 * 2.0)), None);
            }
        }
        world.detect_collisions(&(), &());
        world
    }

    #[test]
    fn rays_among_the_near_parts_hit_what_the_whole_world_gives() {
        let mut n = Numbers(7);
        let (mut hits, mut skipped) = (0, 0);
        for _ in 0..12 {
            let world = scene(&mut n);
            let all = world.query_pipeline();
            for _ in 0..400 {
                // Half of them start on the grid the floor's seams lie on.
                let mut origin = n.vec(16.0);
                if n.next() < 0.5 {
                    origin = origin.round();
                }
                let dir = if n.next() < 0.5 { -rp::Vector::Y } else { rp::Vector::X };
                let ray = rp::Ray::new(origin, dir);
                let reach = 1.0 + n.next() * 12.0;
                let end = origin + dir * reach;
                let near = Near::in_region(&all, rp::Aabb::new(origin.min(end), origin.max(end)));
                let key = |hit: Option<(rp::ColliderHandle, rp::RayIntersection)>| hit.map(|(h, i)| (h, i.time_of_impact.to_bits(), i.normal.to_array().map(f32::to_bits)));
                let first = all.cast_ray_and_get_normal(&ray, reach, true);
                assert_eq!(key(near.cast(&ray, reach, &[])), key(first));
                assert_eq!(near.distance(&ray, reach).map(f32::to_bits), all.cast_ray(&ray, reach, true).map(|(_, toi)| toi.to_bits()));
                let Some((h, _)) = first else { continue };
                hits += 1;
                let without = |c: rp::ColliderHandle, _: &rp::Collider| c != h;
                let rest = world.query_pipeline_with_filter(rp::QueryFilter::default().predicate(&without));
                let second = rest.cast_ray_and_get_normal(&ray, reach, true);
                skipped += usize::from(second.is_some());
                assert_eq!(key(near.cast(&ray, reach, &[h])), key(second));
            }
        }
        assert!(hits > 1000 && skipped > 300, "{hits} hits, {skipped} behind them");
    }
}
