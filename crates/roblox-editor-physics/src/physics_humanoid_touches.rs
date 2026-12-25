//! Per-limb contact pairs used for Touched, TouchEnded and seat detection.
use super::*;
use roblox_editor_core::body::State;

pub(super) fn is_foot(name: &str) -> bool {
    matches!(name, "LeftFoot" | "RightFoot" | "Left Leg" | "Right Leg")
}

/// One `Hums::touch_memo` answer: both colliders' poses (bit for bit) and
/// shapes (held, so no other shape takes their address), whether the pair
/// required strict overlap, and the call that last asked.
pub(super) struct TouchMemo {
    poses: [[u32; 7]; 2],
    shapes: [rapier3d::parry::shape::SharedShape; 2],
    strict_overlap: bool,
    touching: bool,
    call: u64,
}

fn pose_bits(p: &rp::Pose) -> [u32; 7] {
    let (t, r) = (p.translation, p.rotation);
    [t.x, t.y, t.z, r.x, r.y, r.z, r.w].map(f32::to_bits)
}

/// Whether two boxes are no farther apart than `slack`: `Some(false)` when an axis keeps
/// them farther apart, `Some(true)` when they overlap along every axis. `None`, which
/// `query::distance` has to settle, when they are within rounding of either answer. `a` and
/// `b` are their half sizes, `pos12` the second one's pose seen from the first.
fn boxes_within(pos12: &rp::Pose, a: rp::Vector, b: rp::Vector, slack: f32) -> Option<bool> {
    let r = rapier3d::glamx::Mat3::from_quat(pos12.rotation);
    let t = pos12.translation;
    let rounding = 1e-4 + 4e-6 * (t.abs().max_element() + a.element_sum() + b.element_sum());
    let far = slack + rounding;
    let cols = [r.x_axis, r.y_axis, r.z_axis];
    let abs = cols.map(|c| c.abs());
    // The faces of the first box, then those of the second.
    let first = t.abs() - a - (abs[0] * b.x + abs[1] * b.y + abs[2] * b.z);
    let second = rp::Vector::new(t.dot(cols[0]), t.dot(cols[1]), t.dot(cols[2])).abs() - b - rp::Vector::new(a.dot(abs[0]), a.dot(abs[1]), a.dot(abs[2]));
    let mut widest = first.max_element().max(second.max_element());
    if widest > far {
        return Some(false);
    }
    // One edge of each: the axis square to both.
    let mut parallel = false;
    for j in 0..3 {
        for i in 0..3 {
            let (i1, i2) = ((i + 1) % 3, (i + 2) % 3);
            let (j1, j2) = ((j + 1) % 3, (j + 2) % 3);
            let length = cols[j][i1].hypot(cols[j][i2]);
            if length < 1e-3 {
                // (so nearly parallel that rounding decides where it points)
                parallel |= length > 0.0;
                continue;
            }
            let reach = a[i1] * abs[j][i2] + a[i2] * abs[j][i1] + b[j1] * abs[j2][i] + b[j2] * abs[j1][i];
            let gap = ((t[i2] * cols[j][i1] - t[i1] * cols[j][i2]).abs() - reach) / length;
            if gap > far {
                return Some(false);
            }
            widest = widest.max(gap);
        }
    }
    (!parallel && widest < -rounding).then_some(true)
}

impl Physics {
    /// The character's current part pairs (Touched, seats). The small contact
    /// margin keeps a resting collision alive when the solver separates its shapes.
    pub fn humanoid_touching(&mut self, model: Ref) -> HashSet<(Ref, Ref)> {
        let Hums {
            by_model,
            touch_memo,
            touch_call,
            ..
        } = &mut self.hums;
        let Some(h) = by_model.get(&model) else {
            return HashSet::default();
        };
        let support = h.ctl.as_ref().and_then(|ctl| {
            if h.anchored
                || h.seat.is_some()
                || !matches!(ctl.hum.state, State::Running | State::Landed)
            {
                return None;
            }
            let floor = ctl.step.floor?;
            ctl.floor_part
                .filter(|_| floor.normal.y >= ctl.step.cos_max_slope)
        });
        *touch_call += 1;
        let call = *touch_call;
        let own: HashSet<rp::ColliderHandle> = h.parts.iter().map(|p| p.collider).collect();
        let qp = self.world.query_pipeline();
        let mut out: HashSet<(Ref, Ref)> = HashSet::default();
        for p in &h.parts {
            let Some(c) = self.world.colliders.get(p.collider) else {
                continue;
            };
            let aabb =
                rapier3d::parry::bounding_volume::BoundingVolume::loosened(&c.compute_aabb(), 0.1);
            let half = (aabb.maxs - aabb.mins) * 0.5;
            let centre = rp::Pose::from_translation((aabb.maxs + aabb.mins) * 0.5);
            let probe = rp::Cuboid::new(half);
            let sensor = c.is_sensor();
            // What overlaps the part's AABB grown by 0.1 (the probe box, by
            // its own AABB as `intersect_shape` reads it)…
            for (hd, other) in qp.intersect_aabb_conservative(
                rapier3d::parry::shape::Shape::compute_aabb(&probe, &centre),
            ) {
                if own.contains(&hd) {
                    continue;
                }
                // R15 walking across level tiles left a measured 0.041-stud
                // clearance at the sole. Only that foot's own supporting floor
                // gets the same resting tolerance as a colliding body part.
                // Support can change without either shape or pose changing.
                let strict_overlap = sensor
                    && !(p.foot && support.is_some_and(|r| self.by_collider.get(&hd) == Some(&r)));
                let poses = [pose_bits(c.position()), pose_bits(other.position())];
                let memo = touch_memo.get_mut(&(p.collider, hd)).filter(|m| {
                    std::sync::Arc::ptr_eq(&m.shapes[0].0, &c.shared_shape().0)
                        && std::sync::Arc::ptr_eq(&m.shapes[1].0, &other.shared_shape().0)
                });
                let touching = match memo {
                    Some(m) if m.poses == poses && m.strict_overlap == strict_overlap => {
                        m.call = call;
                        m.touching
                    }
                    memo => {
                        // The AABB is coarse: keep what the part's own shape is
                        // within 0.1 of (a resting contact keeps a small gap). A
                        // part that doesn't collide (a limb the animation swings)
                        // touches only what it overlaps: Studio's walking character
                        // is seated by its leg entering a 2-stud seat, not by the
                        // hand that swings past 0.12 beside it two frames earlier
                        // (probe T12; the limbs' reach is the same in both, frame by
                        // frame).
                        let slack = if strict_overlap { 0.0 } else { 0.1 };
                        // (nearly every pair is of two boxes, and nearly none of those is a close call)
                        let told = c.shape().as_cuboid().zip(other.shape().as_cuboid()).and_then(|(a, b)| {
                            boxes_within(&c.position().inv_mul(other.position()), a.half_extents, b.half_extents, slack)
                        });
                        let close = told.unwrap_or_else(|| {
                            rapier3d::parry::query::distance(c.position(), c.shape(), other.position(), other.shape())
                                .map_or(true, |d| d.distance <= slack)
                        });
                        // … and whose shape the probe box meets (`intersect_shape`'s
                        // exact test, asked only of what is close: most candidates
                        // are not, and are answered by the distance alone). It holds the
                        // part, so it meets whatever box overlaps that.
                        let touching = told == Some(true)
                            || close
                                && qp
                                    .dispatcher
                                    .intersection_test(
                                        &centre.inv_mul(other.position()),
                                        &probe,
                                        other.shape(),
                                    )
                                    .is_ok_and(|hit| hit.intersecting);
                        if let Some(m) = memo {
                            (m.poses, m.strict_overlap, m.touching, m.call) = (poses, strict_overlap, touching, call);
                        } else {
                            touch_memo.insert(
                                (p.collider, hd),
                                TouchMemo {
                                    poses,
                                    shapes: [c.shared_shape().clone(), other.shared_shape().clone()],
                                    strict_overlap,
                                    touching,
                                    call,
                                },
                            );
                        }
                        touching
                    }
                };
                if touching {
                    if let Some(r) = self.by_collider.get(&hd) {
                        if *r != p.part {
                            out.insert((p.part, *r));
                        }
                    }
                }
            }
        }
        touch_memo.retain(|_, m| m.call == call);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rapier3d::parry::{query, shape::Shape};

    /// Whatever `boxes_within` tells is what `query::distance` answers: blocks
    /// turned every way or not at all, apart by nothing, by the slack, by a hair more or
    /// less, and by anything else.
    #[test]
    fn boxes_within_answers_as_the_distance_does() {
        let mut seed = 5u32;
        let mut rnd = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1u32 << 24) as f32
        };
        let (mut far, mut near, mut open) = (0, 0, 0);
        for i in 0..300_000 {
            let mut half = || {
                let long = if rnd() < 0.1 { 200.0 } else { 1.5 };
                rp::Vector::new(0.05 + rnd() * long, 0.05 + rnd() * 1.5, 0.05 + rnd() * long)
            };
            let (a, b) = (half(), half());
            let (first, second) = (rp::Cuboid::new(a), rp::Cuboid::new(b));
            let turn = |r: [f32; 3]| rapier3d::glamx::Quat::from_euler(rapier3d::glamx::EulerRot::XYZ, r[0], r[1], r[2]);
            let quarter = std::f32::consts::FRAC_PI_2;
            let mut any = || [rnd() * 6.3, rnd() * 6.3, rnd() * 6.3];
            let rotation = match i % 5 {
                0 => rapier3d::glamx::Quat::IDENTITY,
                1 => turn([quarter, 0.0, quarter]),
                2 => turn(any().map(|x| x * 1e-4)),
                _ => turn(any()),
            };
            let slack = if i % 2 == 0 { 0.0 } else { 0.1 };
            let gap = [0.0, 0.1, slack + 1e-5, slack - 1e-5, slack + 1e-3, slack - 1e-3, rnd() * 0.3 - 0.1, rnd(), -rnd(), rnd() * -0.1, rnd() * -0.02][i % 11];
            // As far along one axis of the first shape as leaves that gap between their AABBs.
            let axis = i % 3;
            let b2 = second.compute_aabb(&rp::Pose::from_parts(rp::Vector::ZERO, rotation));
            let mut at = rp::Vector::new(rnd() - 0.5, rnd() - 0.5, rnd() - 0.5) * 2.0 * (a + (b2.maxs - b2.mins) * 0.5);
            at[axis] = a[axis] - b2.mins[axis] + gap;
            let world = |v: rp::Vector| rp::Pose::from_parts(v, turn(if i % 4 == 0 { [0.0; 3] } else { [1.0, 2.0, 3.0] }));
            let pos1 = world(rp::Vector::new(rnd() * 500.0, 20.0, rnd() * 500.0));
            let pos2 = pos1 * rp::Pose::from_parts(at, rotation);
            let within = query::distance(&pos1, &first, &pos2, &second).unwrap().distance <= slack;
            match boxes_within(&pos1.inv_mul(&pos2), a, b, slack) {
                Some(told) => {
                    assert_eq!(told, within, "{i}: {a:?} {b:?} {pos1:?} {pos2:?}");
                    if told { near += 1 } else { far += 1 }
                }
                None => open += 1,
            }
        }
        assert!(far > 30_000 && near > 30_000 && open > 30_000, "{far} {near} {open}");
    }
}
