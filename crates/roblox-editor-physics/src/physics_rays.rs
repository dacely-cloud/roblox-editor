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

/// Whether `ray` passes a convex solid by more than `MARGIN` within `reach`, told from
/// the planes of its faces. The cast itself searches the solid's support points and
/// costs many times this, and most rays that enter a turned part's box miss the part.
fn passes(co: &rp::Collider, ray: &rp::Ray, reach: f32) -> bool {
    let Some(solid) = co.shape().as_convex_polyhedron() else { return false };
    let local = ray.inverse_transform_by(co.position());
    let (points, of_face) = (solid.points(), solid.vertices_adj_to_face());
    let (mut enter, mut leave) = (0.0f32, reach);
    for face in solid.faces() {
        let on = points[of_face[face.first_vertex_or_edge as usize] as usize];
        let outside = (local.origin - on).dot(face.normal) - MARGIN;
        let along = local.dir.dot(face.normal);
        if along.abs() < 1e-6 {
            if outside > MARGIN {
                return true;
            }
        } else if along < 0.0 {
            enter = enter.max(outside / -along);
        } else {
            leave = leave.min(-outside / along);
        }
        if enter > leave {
            return true;
        }
    }
    false
}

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
            if bounds.cast_local_ray(ray, best, true).is_some() && !passes(co, ray, best) {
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
            if skip.contains(h) || bounds.cast_local_ray(ray, limit, true).is_none() || passes(co, ray, limit) {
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

    /// A ray told to pass a solid is one the solid's own cast does not hit, at any size
    /// and distance, and nearly every miss is told.
    #[test]
    fn a_ray_that_passes_a_solid_does_not_hit_it() {
        let mut n = Numbers(11);
        let (mut told, mut missed, mut hits, mut touching) = (0, 0, 0, 0);
        for i in 0..300 {
            let size = [0.3, 2.0, 12.0, 90.0][i % 4];
            let points: Vec<rp::Vector> = (0..6 + i % 20).map(|_| n.vec(size)).collect();
            let Some(shape) = rp::ColliderBuilder::convex_hull(&points) else { continue };
            let co = shape.translation(n.vec(400.0)).rotation(n.vec(6.0)).build();
            for _ in 0..200 {
                let dir = n.vec(2.0).normalize_or(rp::Vector::Y);
                let origin = co.position().translation + n.vec(size * 1.6);
                let (ray, reach) = (rp::Ray::new(origin, dir), size * (0.05 + n.next() * 2.0));
                let hit = co.shape().cast_ray_and_get_normal(co.position(), &ray, reach, true).is_some();
                let told_miss = passes(&co, &ray, reach);
                assert!(!(hit && told_miss), "solid {i}: told to pass, but hit");
                // One that touches a corner or runs along an edge, that ends or
                // starts just there, and one that starts inside.
                let solid = co.shape().as_convex_polyhedron().unwrap();
                let corner = |k: f32| co.position() * solid.points()[(k * solid.points().len() as f32) as usize % solid.points().len()];
                let (a, b) = (corner(n.next()), corner(n.next()));
                let middle = solid.points().iter().fold(rp::Vector::ZERO, |sum, p| sum + *p) / solid.points().len() as f32;
                let away = (a - b).normalize_or(dir);
                for (from, dir, reach) in [
                    (a - dir * reach, dir, reach),
                    (a - dir * reach, dir, reach * 2.0),
                    (a, dir, reach),
                    (b - away * reach, away, reach * 3.0),
                    (co.position() * middle, dir, reach),
                ] {
                    let ray = rp::Ray::new(from, dir);
                    if co.shape().cast_ray_and_get_normal(co.position(), &ray, reach, true).is_some() {
                        touching += 1;
                        assert!(!passes(&co, &ray, reach), "solid {i}: told to pass, but touched");
                    }
                }
                hits += usize::from(hit);
                missed += usize::from(!hit);
                told += usize::from(told_miss);
            }
        }
        assert!(hits > 5000 && touching > 50_000 && told * 10 > missed * 9, "{hits} hits, {touching} touching, {told} of {missed} misses told");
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
