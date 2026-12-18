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
                    m.poses == poses
                        && m.strict_overlap == strict_overlap
                        && std::sync::Arc::ptr_eq(&m.shapes[0].0, &c.shared_shape().0)
                        && std::sync::Arc::ptr_eq(&m.shapes[1].0, &other.shared_shape().0)
                });
                let touching = match memo {
                    Some(m) => {
                        m.call = call;
                        m.touching
                    }
                    None => {
                        // The AABB is coarse: keep what the part's own shape is
                        // within 0.1 of (a resting contact keeps a small gap). A
                        // part that doesn't collide (a limb the animation swings)
                        // touches only what it overlaps: Studio's walking character
                        // is seated by its leg entering a 2-stud seat, not by the
                        // hand that swings past 0.12 beside it two frames earlier
                        // (probe T12; the limbs' reach is the same in both, frame by
                        // frame).
                        let slack = if strict_overlap { 0.0 } else { 0.1 };
                        let close = rapier3d::parry::query::distance(
                            c.position(),
                            c.shape(),
                            other.position(),
                            other.shape(),
                        )
                        .map(|d| d.distance <= slack)
                        .unwrap_or(true);
                        // … and whose shape the probe box meets (`intersect_shape`'s
                        // exact test, asked only of what is close: most candidates
                        // are not, and are answered by the distance alone).
                        let touching = close
                            && qp
                                .dispatcher
                                .intersection_test(
                                    &centre.inv_mul(other.position()),
                                    &probe,
                                    other.shape(),
                                )
                                .is_ok_and(|hit| hit.intersecting);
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
