//! Joint constraints between assemblies: HingeConstraint, BallSocketConstraint,
//! PrismaticConstraint, CylindricalConstraint, UniversalConstraint,
//! PlaneConstraint and NoCollisionConstraint become rapier generic impulse
//! joints between the two attachments' assembly bodies (an anchored end hangs
//! on one fixed `ground` body, its frame in world space). SpringConstraint and
//! TorsionSpringConstraint push with impulses every substep (`apply_springs`);
//! RodConstraint is the rope solver run two-sided (physics_rope.rs).
//!
//! The joint frame is each attachment's frame in its body: Roblox's axes
//! are the attachments' (X primary: the hinge / slide axis; Y secondary:
//! the angle's zero), which is also rapier's generic-joint X axis. A
//! constraint doesn't merge assemblies. As in Roblox, `NoCollisionConstraint`,
//! `BallSocketConstraint`, `HingeConstraint`, `UniversalConstraint`, and legacy
//! `Rotate*` joints disable collisions between their two connected parts while
//! enabled; the other constraints keep colliding.
//!
//! Before this, only ropes and rigid joints existed: a Hinge / BallSocket
//! bob fell freely (a pendulum fixture).
use super::*;
use rp::{GenericJointBuilder, JointAxesMask as Mask, JointAxis as Axis, MotorModel};

const JOINT_CLASSES: [&str; 15] = [
    "HingeConstraint",
    "BallSocketConstraint",
    "PrismaticConstraint",
    "CylindricalConstraint",
    "UniversalConstraint",
    "PlaneConstraint",
    "Plane",
    "NoCollisionConstraint",
    "SpringConstraint",
    "TorsionSpringConstraint",
    // (no rapier joint; tracked for the Studio solver's force items, JOINT I.14)
    "LineForce",
    // Non-kinematic AnimationConstraint & legacy 5-DOF hinges (Studio solver)
    "AnimationConstraint",
    "Rotate",
    "RotateV",
    "RotateP",
];

pub(super) fn is_joint_constraint(class: &str) -> bool {
    JOINT_CLASSES.contains(&class)
}

/// A joint made for a constraint: the bodies it joins and what it was built
/// from (rebuilt when either changes).
pub(super) struct LiveJoint {
    handle: rp::ImpulseJointHandle,
    bodies: (rp::RigidBodyHandle, rp::RigidBodyHandle),
    sig: Vec<f32>,
}

impl LiveJoint {
    pub(super) fn handle(&self) -> rp::ImpulseJointHandle {
        self.handle
    }
}

/// What the per-frame constraint scans read of each constraint's own properties,
/// kept between frames. A networked client lists every character's constraints
/// (about 50 each) and read their properties again every frame for
/// `acts_on_simulated` and `apply_joints`' NoCollisionConstraint pairs: 0.9 ms a
/// frame in a 12-player lobby. An entry goes when a journal mark names its
/// constraint (`forget`); what it read of other instances (an attachment's part,
/// a legacy mover's part) is checked against the document on each use.
#[derive(Default)]
pub(super) struct JointReads {
    named: rustc_hash::FxHashMap<Ref, Named>,
    // The explicit contact filters before adding seat and mechanical pairs.
    masks: Option<((u64, u64, usize, usize), HashSet<(u32, u32)>)>,
    /// A NoCollisionConstraint's Enabled, Part0 and Part1 (not yet checked to exist).
    no_collide: rustc_hash::FxHashMap<Ref, (bool, Option<Ref>, Option<Ref>)>,
    /// Parts of NoCollisionConstraints that came, changed or went since the last masks:
    /// a body asleep on the other part has to notice.
    changed: Vec<Ref>,
}

impl JointReads {
    /// Drops what the joint journal's marks may have changed.
    pub(super) fn forget(&mut self, marks: &doc::Marks) {
        match marks {
            doc::Marks::All => {
                self.named.clear();
                self.no_collide.clear();
                self.masks = None;
            }
            doc::Marks::Some(ms) => {
                if self.named.is_empty() && self.no_collide.is_empty() && self.masks.is_none() {
                    return;
                }
                for m in ms {
                    let (doc::Mark::Prop(r, _) | doc::Mark::Tree(r)) = m;
                    self.named.remove(r);
                    let old = self.no_collide.remove(r);
                    if old.is_some() || matches!(m, doc::Mark::Tree(_)) {
                        self.masks = None;
                    }
                    if let Some((true, a, b)) = old {
                        self.changed.extend(a.into_iter().chain(b));
                    }
                }
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.named.clear();
        self.no_collide.clear();
        self.masks = None;
    }
}

/// The parts a constraint names (`acts_on_simulated`), read when each attachment
/// sits directly in its part.
struct Named {
    parts: [Option<Ref>; 5],
    /// Instances and the parent each had when read: still so, or the entry is stale.
    held: [Option<(Ref, Ref)>; 3],
}

impl Named {
    /// None when an attachment isn't directly in a part (or is gone): read in full.
    fn read(doc: &Document, r: Ref, inst: &rbx_dom_weak::Instance) -> Option<Named> {
        let mut n = Named { parts: [None; 5], held: [None; 3] };
        let (mut np, mut nh) = (0, 0);
        for a in [ref_prop(doc, r, "Attachment0"), ref_prop(doc, r, "Attachment1")].into_iter().flatten() {
            let parent = doc.dom.get_by_ref(a)?.parent();
            if !doc::is_a(&doc.dom.get_by_ref(parent)?.class, "BasePart") {
                return None;
            }
            n.held[nh] = Some((a, parent));
            nh += 1;
            n.parts[np] = Some(parent);
            np += 1;
        }
        for p in [ref_prop(doc, r, "Part0"), ref_prop(doc, r, "Part1")].into_iter().flatten() {
            n.parts[np] = Some(p);
            np += 1;
        }
        if inst.class.starts_with("Body") || inst.class == "RocketPropulsion" {
            n.held[nh] = Some((r, inst.parent()));
            n.parts[np] = Some(inst.parent());
        }
        Some(n)
    }

    fn holds(&self, doc: &Document) -> bool {
        self.held.iter().flatten().all(|&(x, parent)| doc.dom.get_by_ref(x).is_some_and(|i| i.parent() == parent))
    }
}

/// One end of a constraint: its body (None = fixed: the ground body) and
/// the attachment's frame in that body (world frame for a fixed end).
struct End {
    body: Option<rp::RigidBodyHandle>,
    frame: rp::Pose,
    world: rp::Pose,
}

fn deg(v: f32) -> f32 {
    v.to_radians()
}

/// Roblox's math.huge limits; rapier wants finite numbers.
fn fin(v: f32) -> f32 {
    if v.is_finite() { v.abs() } else { f32::MAX }
}

fn pose_sig(p: &rp::Pose, out: &mut Vec<f32>) {
    let t = p.translation;
    let r = p.rotation;
    out.extend([t.x, t.y, t.z, r.x, r.y, r.z, r.w]);
}

impl Physics {
    fn ground(&mut self) -> rp::RigidBodyHandle {
        if let Some(g) = self.ground.filter(|g| self.world.bodies.get(*g).is_some()) {
            return g;
        }
        let g = self.world.insert_body(rp::RigidBodyBuilder::fixed().build());
        self.ground = Some(g);
        g
    }

    /// An attachment's end: its part's body and its frame there.
    fn joint_end(&self, doc: &Document, att: Ref) -> Option<End> {
        let part_d = attachment_part(doc, att)?;
        let att_world = roblox_editor_core::attachment::world(doc, att, false)?;
        let part_doc = xform_of(doc, part_d)?;
        // (a client-owned mover read from the client document: its part's server copy)
        let part = self.hums.desc_remap.get(&part_d).copied().unwrap_or(part_d);
        // The attachment in its part's space, from the document (both there).
        let local = pose(&part_doc).inverse() * pose(&att_world);
        let world = pose(&self.part_xform(doc, part).unwrap_or(part_doc)) * local;
        match self.parts.get(&part) {
            Some(pb) if pb.asm.is_some() => Some(End {
                body: self.body_of(part),
                frame: pb.local * local,
                world,
            }),
            // A Humanoid's part (its own body, physics_humanoid.rs): the attachment in
            // that body's frame. (Studio: the character is one assembly like any other;
            // a mover on it acts on that assembly's body, JOINT I.13 / I.14.)
            _ if self.studio.is_some() && self.humanoid_body_of(part).is_some() => {
                let hb = self.humanoid_body_of(part)?;
                let bp = *self.world.bodies.get(hb)?.position();
                Some(End { body: Some(hb), frame: bp.inverse() * world, world })
            }
            // Anchored / not simulated: the ground body, in world space.
            _ => Some(End { body: None, frame: world, world }),
        }
    }

    /// A part's collider: its own, or its collider on a Humanoid's body.
    pub(super) fn collider_of_part(&self, r: Ref) -> Option<rp::ColliderHandle> {
        if let Some(pb) = self.parts.get(&r) {
            return Some(pb.collider);
        }
        let m = self.hums.of_part.get(&r)?;
        self.hums.by_model.get(m)?.parts.iter().find(|p| p.part == r).map(|p| p.collider)
    }

    /// Creates, updates or drops the joints for the joint constraints.
    pub(super) fn apply_joints(&mut self, doc: &Document) {
        let has_no_collide = self.studio.as_ref().is_some_and(|sv| !sv.contacts.no_collide.is_empty());
        if self.joint_cons.is_empty() && self.live_joints.is_empty() && !has_no_collide && self.link.apart.is_empty() {
            return;
        }
        let Some(ws) = self.root_of(doc) else { return };
        // Pose-only marks cannot change Part0/Part1 or collider identities.
        // Body rebuilds bump dyn_version, a fixed part's rebuild fixed_version. Tree and constraint edits invalidate
        // the cached mask in JointReads::forget. Seats are always read live.
        let stamp = (self.dyn_version, self.fixed_version, self.world.colliders.len(), self.joint_cons.len());
        let cacheable = self.studio.is_some();
        let masks = self.joint_reads.masks.as_ref().filter(|(sig, _)| cacheable && *sig == stamp);
        let reuse = masks.is_some();
        let mut no_collide = masks.map(|(_, pairs)| pairs.clone()).unwrap_or_default();
        let cons: Vec<Ref> = if reuse { Vec::new() } else { self.joint_cons.iter().copied().collect() };
        let mut keep: HashSet<Ref> = HashSet::default();
        for r in cons {
            let Some(class) = doc.class_of(r) else {
                self.joint_cons.remove(&r);
                continue;
            };
            // ROBLOX_EDITOR_SOLVER=studio: only NoCollisionConstraints are read here; the other
            // classes are the solver's connectors (studio_constraints, which checks them
            // itself), so they skip the ancestor walk every frame (CHAR-3, ph_joints).
            if self.studio.is_some() && class != "NoCollisionConstraint" && is_joint_constraint(&class) {
                continue;
            }
            if !is_joint_constraint(&class) || !doc.is_ancestor(ws, r) {
                self.joint_cons.remove(&r);
                continue;
            }
            if matches!(class.as_str(), "SpringConstraint" | "TorsionSpringConstraint" | "LineForce") {
                continue; // apply_springs
            }
            // ROBLOX_EDITOR_SOLVER=studio: the constraints are the solver's connectors
            // (studio_constraints); rapier keeps only NoCollisionConstraint's joint, as
            // the narrow phase's contact filter.
            if self.studio.is_some() && class != "NoCollisionConstraint" {
                continue;
            }
            // Studio path: a NoCollisionConstraint removes the contact of its two parts
            // (ContactStore::no_collide); it is no rapier joint (the collision pipeline
            // ignores joints).
            if self.studio.is_some() {
                // (Enabled, Part0, Part1 kept: `JointReads`; joint_parts' parts must exist.)
                let (enabled, p0, p1) = *self.joint_reads.no_collide.entry(r).or_insert_with(|| {
                    let raw = |name: &str| ref_prop(doc, r, name);
                    let read = (bool_prop(doc, r, "Enabled", true), raw("Part0"), raw("Part1"));
                    if read.0 {
                        self.joint_reads.changed.extend(read.1.into_iter().chain(read.2));
                    }
                    read
                });
                if enabled {
                    let exists = |p: Option<Ref>| p.filter(|p| doc.dom.get_by_ref(*p).is_some());
                    if let (Some(p0), Some(p1)) = (exists(p0), exists(p1)) {
                        if let (Some(c0), Some(c1)) = (self.collider_of_part(p0), self.collider_of_part(p1)) {
                            let (a, b) = (c0.into_raw_parts().0, c1.into_raw_parts().0);
                            no_collide.insert((a.min(b), a.max(b)));
                        }
                    }
                }
                continue;
            }
            if !bool_prop(doc, r, "Enabled", true) {
                continue;
            }
            let Some((data, b0, b1, sig)) = self.joint_data(doc, r, &class) else { continue };
            keep.insert(r);
            let live = self.live_joints.get(&r).filter(|l| {
                self.world.impulse_joints.get(l.handle).is_some()
            });
            match live {
                Some(l) if l.bodies == (b0, b1) => {
                    if l.sig.len() != sig.len()
                        || l.sig.iter().zip(&sig).any(|(a, b)| (a - b).abs() > 1e-4)
                    {
                        let h = l.handle;
                        if let Some(j) = self.world.impulse_joints.get_mut(h, true) {
                            j.data = data;
                        }
                        if let Some(l) = self.live_joints.get_mut(&r) {
                            l.sig = sig;
                        }
                    }
                }
                _ => {
                    if let Some(old) = self.live_joints.remove(&r) {
                        self.world.impulse_joints.remove(old.handle, true);
                    }
                    let handle = self.world.impulse_joints.insert(b0, b1, data, true);
                    self.live_joints.insert(r, LiveJoint { handle, bodies: (b0, b1), sig });
                }
            }
        }
        if cacheable && !reuse {
            self.joint_reads.masks = Some((stamp, no_collide.clone()));
        }
        if self.studio.is_some() {
            // A seated character and its vehicle form a single assembly in Studio
            // and never collide with each other.
            for hb in self.hums.by_model.values() {
                if let Some((seat_part, Some(_))) = hb.seat {
                    if let Some(body) = self.body_of(seat_part).and_then(|sb| self.world.bodies.get(sb)) {
                        for hp in &hb.parts {
                            let a = hp.collider.into_raw_parts().0;
                            for &sc in body.colliders() {
                                let b = sc.into_raw_parts().0;
                                no_collide.insert((a.min(b), a.max(b)));
                            }
                        }
                    }
                }
            }
        }
        no_collide.extend(self.link_pairs());
        if let Some(sv) = self.studio.as_mut() {
            sv.contacts.no_collide = no_collide;
            for r in std::mem::take(&mut self.joint_reads.changed) {
                self.wake_part(r);
            }
        }
        let gone: Vec<Ref> = self.live_joints.keys().filter(|r| !keep.contains(r)).copied().collect();
        for r in gone {
            if let Some(old) = self.live_joints.remove(&r) {
                self.world.impulse_joints.remove(old.handle, true);
            }
        }
    }

    /// The rapier joint for a constraint, its bodies and its signature.
    fn joint_data(
        &mut self,
        doc: &Document,
        r: Ref,
        class: &str,
    ) -> Option<(rp::GenericJoint, rp::RigidBodyHandle, rp::RigidBodyHandle, Vec<f32>)> {
        let (e0, e1) = if class == "NoCollisionConstraint" {
            // Part0 / Part1: two bodies that don't touch each other.
            let p0 = joint_parts(doc, r).map(|p| p.0)?;
            let p1 = joint_parts(doc, r).map(|p| p.1)?;
            let b0 = self.body_of(p0);
            let b1 = self.body_of(p1);
            (
                End { body: b0, frame: rp::Pose::IDENTITY, world: rp::Pose::IDENTITY },
                End { body: b1, frame: rp::Pose::IDENTITY, world: rp::Pose::IDENTITY },
            )
        } else {
            let a0 = ref_prop(doc, r, "Attachment0")?;
            let a1 = ref_prop(doc, r, "Attachment1")?;
            (self.joint_end(doc, a0)?, self.joint_end(doc, a1)?)
        };
        // Nothing to hold: both fixed, or one assembly.
        if e0.body.is_none() && e1.body.is_none() || e0.body == e1.body {
            return None;
        }
        let e = |name: &str| enum_u32(doc.prop(r, name));
        let n = |name: &str, d: f32| num(doc, r, name, d);
        let on = |name: &str| bool_prop(doc, r, name, false);
        let mut sig = Vec::new();
        pose_sig(&e0.frame, &mut sig);
        pose_sig(&e1.frame, &mut sig);
        let mut j = match class {
            "HingeConstraint" => GenericJointBuilder::new(Mask::LOCKED_REVOLUTE_AXES).contacts_enabled(false),
            "BallSocketConstraint" => GenericJointBuilder::new(Mask::LOCKED_SPHERICAL_AXES).contacts_enabled(false),
            "PrismaticConstraint" => GenericJointBuilder::new(Mask::LOCKED_PRISMATIC_AXES),
            "CylindricalConstraint" => GenericJointBuilder::new(
                Mask::LIN_Y | Mask::LIN_Z | Mask::ANG_Y | Mask::ANG_Z,
            ),
            "UniversalConstraint" => GenericJointBuilder::new(Mask::LIN_AXES | Mask::ANG_X).contacts_enabled(false),
            "PlaneConstraint" | "Plane" => GenericJointBuilder::new(Mask::LIN_X),
            "NoCollisionConstraint" => GenericJointBuilder::new(Mask::empty()).contacts_enabled(false),
            _ => return None,
        }
        .local_frame1(e0.frame)
        .local_frame2(e1.frame);
        // ActuatorType: None 0, Motor 1, Servo 2.
        let actuate = |j: GenericJointBuilder,
                           axis: Axis,
                           kind: Option<u32>,
                           vel: f32,
                           motor_max: f32,
                           target: f32,
                           resp: f32,
                           servo_max: f32,
                           sig: &mut Vec<f32>| {
            sig.extend([kind.unwrap_or(0) as f32, vel, motor_max, target, resp, servo_max]);
            match kind {
                Some(1) => j
                    .motor_model(axis, MotorModel::ForceBased)
                    .motor_velocity(axis, vel, 1e5)
                    .motor_max_force(axis, fin(motor_max)),
                Some(2) => j
                    .motor_model(axis, MotorModel::AccelerationBased)
                    // Critically damped at the responsiveness.
                    .motor_position(axis, target, resp * resp * 0.25, resp)
                    .motor_max_force(axis, fin(servo_max)),
                _ => j,
            }
        };
        match class {
            "HingeConstraint" => {
                if on("LimitsEnabled") {
                    let (lo, hi) = (deg(n("LowerAngle", -45.0)), deg(n("UpperAngle", 45.0)));
                    sig.extend([lo, hi]);
                    j = j.limits(Axis::AngX, [lo.min(hi), hi.max(lo)]);
                }
                j = actuate(
                    j,
                    Axis::AngX,
                    e("ActuatorType"),
                    n("AngularVelocity", 0.0),
                    n("MotorMaxTorque", 0.0),
                    deg(n("TargetAngle", 0.0)),
                    n("AngularResponsiveness", 45.0),
                    n("ServoMaxTorque", 0.0),
                    &mut sig,
                );
            }
            "BallSocketConstraint" => {
                if on("LimitsEnabled") {
                    let a = deg(n("UpperAngle", 45.0)).abs();
                    sig.push(a);
                    j = j.limits(Axis::AngY, [-a, a]).limits(Axis::AngZ, [-a, a]);
                }
                if on("TwistLimitsEnabled") {
                    let (lo, hi) = (deg(n("TwistLowerAngle", -45.0)), deg(n("TwistUpperAngle", 45.0)));
                    sig.extend([lo, hi]);
                    j = j.limits(Axis::AngX, [lo.min(hi), hi.max(lo)]);
                }
                let friction = n("MaxFrictionTorque", 0.0);
                if friction > 0.0 {
                    sig.push(friction);
                    for axis in [Axis::AngX, Axis::AngY, Axis::AngZ] {
                        j = j
                            .motor_model(axis, MotorModel::ForceBased)
                            .motor_velocity(axis, 0.0, 1e5)
                            .motor_max_force(axis, fin(friction));
                    }
                }
            }
            "PrismaticConstraint" | "CylindricalConstraint" => {
                if on("LimitsEnabled") {
                    let (lo, hi) = (n("LowerLimit", 0.0), n("UpperLimit", 5.0));
                    sig.extend([lo, hi]);
                    j = j.limits(Axis::LinX, [lo.min(hi), hi.max(lo)]);
                }
                j = actuate(
                    j,
                    Axis::LinX,
                    e("ActuatorType"),
                    n("Velocity", 0.0),
                    n("MotorMaxForce", 0.0),
                    n("TargetPosition", 0.0),
                    n("LinearResponsiveness", 45.0),
                    n("ServoMaxForce", 0.0),
                    &mut sig,
                );
                if class == "CylindricalConstraint" {
                    if on("AngularLimitsEnabled") {
                        let (lo, hi) = (deg(n("LowerAngle", -45.0)), deg(n("UpperAngle", 45.0)));
                        sig.extend([lo, hi]);
                        j = j.limits(Axis::AngX, [lo.min(hi), hi.max(lo)]);
                    }
                    j = actuate(
                        j,
                        Axis::AngX,
                        e("AngularActuatorType"),
                        n("AngularVelocity", 0.0),
                        n("MotorMaxTorque", 0.0),
                        deg(n("TargetAngle", 0.0)),
                        n("AngularResponsiveness", 45.0),
                        n("ServoMaxTorque", 0.0),
                        &mut sig,
                    );
                }
            }
            "UniversalConstraint" => {
                if on("LimitsEnabled") {
                    let a = deg(n("MaxAngle", 45.0)).abs();
                    sig.push(a);
                    j = j.limits(Axis::AngY, [-a, a]).limits(Axis::AngZ, [-a, a]);
                }
            }
            _ => {}
        }
        let g = if e0.body.is_none() || e1.body.is_none() { Some(self.ground()) } else { None };
        let b0 = e0.body.or(g)?;
        let b1 = e1.body.or(g)?;
        Some((j.build(), b0, b1, sig))
    }

    /// SpringConstraint and TorsionSpringConstraint: forces for one substep.
    pub(super) fn apply_springs(&mut self, doc: &Document, _h: f32) {
        if self.joint_cons.is_empty() || self.studio.is_some() {
            return;
        }
        let springs: Vec<Ref> = self
            .joint_cons
            .iter()
            .copied()
            .filter(|r| {
                doc.class_of(*r)
                    .is_some_and(|c| c == "SpringConstraint" || c == "TorsionSpringConstraint")
            })
            .collect();
        for r in springs {
            if !bool_prop(doc, r, "Enabled", true) {
                continue;
            }
            let (Some(a0), Some(a1)) = (ref_prop(doc, r, "Attachment0"), ref_prop(doc, r, "Attachment1")) else {
                continue;
            };
            let (Some(e0), Some(e1)) = (self.joint_end(doc, a0), self.joint_end(doc, a1)) else {
                continue;
            };
            if e0.body == e1.body {
                continue;
            }
            let p0 = e0.world.translation;
            let p1 = e1.world.translation;
            let class = doc.class_of(r).unwrap_or_default();
            let n = |name: &str, d: f32| num(doc, r, name, d);
            let vel = |b: Option<rp::RigidBodyHandle>, p: rp::Vector| {
                b.and_then(|b| self.world.bodies.get(b))
                    .map(|b| b.velocity_at_point(p))
                    .unwrap_or(rp::Vector::ZERO)
            };
            let angvel = |b: Option<rp::RigidBodyHandle>| {
                b.and_then(|b| self.world.bodies.get(b))
                    .map(|b| b.angvel())
                    .unwrap_or(rp::Vector::ZERO)
            };
            if class == "SpringConstraint" {
                let d = p1 - p0;
                let len = d.length();
                if len < 1e-6 {
                    continue;
                }
                let dir = d / len;
                // Stretch pulls the ends together; damping opposes separation.
                let sep = (vel(e1.body, p1) - vel(e0.body, p0)).dot(dir);
                let mut f = n("Stiffness", 0.0) * (len - n("FreeLength", 1.0)) + n("Damping", 0.0) * sep;
                let max = fin(n("MaxForce", f32::INFINITY));
                f = f.clamp(-max, max);
                // A force over the step (cleared by the next apply_movers), so
                // gravity and the spring integrate together.
                let force = dir * f;
                if std::env::var_os("ROBLOX_EDITOR_SPRING_DEBUG").is_some() {
                    eprintln!("SPRING step={} len={len:.4} sep={sep:.4} f={f:.1} bodies {:?} {:?} m1={:?} v1={:?}", self.steps, e0.body.is_some(), e1.body.is_some(),
                        e1.body.and_then(|b| self.world.bodies.get(b)).map(|b| b.mass()), e1.body.and_then(|b| self.world.bodies.get(b)).map(|b| b.linvel().y));
                }
                for (b, p, s) in [(e0.body, p0, 1.0), (e1.body, p1, -1.0)] {
                    if let Some(bh) = b {
                        if let Some(b) = self.world.bodies.get_mut(bh) {
                            b.add_force_at_point(force * s, p, true);
                            self.pushed.insert(bh);
                        }
                    }
                }
            } else {
                // TorsionSpring: turns Attachment1's Y back to Attachment0's
                // about their X axes.
                let x0 = e0.world.rotation * rp::Vector::X;
                let y0 = e0.world.rotation * rp::Vector::Y;
                let y1 = e1.world.rotation * rp::Vector::Y;
                let y1p = (y1 - x0 * y1.dot(x0)).normalize_or_zero();
                if y1p == rp::Vector::ZERO {
                    continue;
                }
                let angle = y0.cross(y1p).dot(x0).atan2(y0.dot(y1p));
                let w = (angvel(e1.body) - angvel(e0.body)).dot(x0);
                let mut t = -n("Stiffness", 0.0) * angle - n("Damping", 0.0) * w;
                let max = fin(n("MaxTorque", f32::INFINITY));
                t = t.clamp(-max, max);
                let torque = x0 * t;
                for (b, s) in [(e0.body, -1.0), (e1.body, 1.0)] {
                    if let Some(bh) = b {
                        if let Some(b) = self.world.bodies.get_mut(bh) {
                            b.add_torque(torque * s, true);
                            self.pushed.insert(bh);
                        }
                    }
                }
            }
        }
    }
}

/// Studio solver path (ROBLOX_EDITOR_SOLVER=studio): the constraint Instances as
/// Studio's connectors (crates/roblox-editor-physics/src/solver/joints, JOINT I). Every frame each tracked
/// constraint's properties and attachments are read into a `Desc`; the solver keeps
/// one connector set per Instance (kept impulses survive property changes).
fn studio_end(e: &End) -> solver_joints::End {
    let t = e.frame.translation;
    let r = e.frame.rotation;
    solver_joints::End {
        body: e.body,
        pos: Vec3::new(t.x, t.y, t.z),
        rot: Mat3::from_quat(Quat::from_xyzw(r.x, r.y, r.z, r.w)),
        mass: 0.0,
    }
}

use crate::solver::joints as solver_joints;
use solver_joints::instance::Class as SClass;

/// The last frame's connector descriptions (`studio_constraints`' change tracking).
pub(super) struct SjCache {
    sig: (u64, usize, usize),
    refs: Vec<Ref>,
    known: HashSet<Ref>,
    /// The listed constraints that act here, in the order their sets gave them, when `refs`
    /// holds every one of them: the same list again has the same `refs`.
    listed: Option<Vec<Ref>>,
    descs: Vec<Option<solver_joints::Desc>>,
    /// Per-constraint collider pair (lower index first) whose collisions are disabled
    /// while enabled (`BallSocketConstraint`, `HingeConstraint`, `UniversalConstraint`, `Rotate*`).
    no_collide_pairs: Vec<Option<(u32, u32)>>,
    /// Indices read every frame (ends on a Humanoid's body, client-owned movers).
    volatile: Vec<usize>,
    /// Both attachments belong to the same rigid Humanoid body. These
    /// connectors have no solver row. Their masks survive pose changes.
    rigid: Vec<bool>,
    /// Constraint / attachment / part → the indices whose description reads it.
    deps: Deps,
    /// Each constraint's own properties as last read (`studio_desc_kept`), dropped
    /// with a mark naming it. Kept when all descriptions are read again.
    kept: Vec<Option<Kept>>,
    /// What each constraint names, dropped and kept as `kept`.
    ends: Vec<Option<Ends>>,
    /// The parts of each constraint's ends, and the one it sits in (a mover's end),
    /// that belong to a loose assembly (`Held`).
    held: Vec<[Option<Held>; 3]>,
}

impl SjCache {
    /// Drops what was read of a constraint's own properties. Its pose (an animation
    /// writes that every step) is in the class's properties alone.
    fn forget_at(&mut self, i: usize, pose_only: bool) {
        if !pose_only {
            self.kept[i] = None;
            self.ends[i] = None;
        } else if let Some(k) = &mut self.kept[i] {
            k.class = None;
        }
    }

    /// Takes over what a script wrote into constraint `r`'s motor or servo, which says
    /// nothing about its ends: driving scripts write these every step. The constraint's
    /// index, and whether the value is another one; None when it has to be read in full.
    fn take_driven(&mut self, doc: &Document, r: Ref, key: &str) -> Option<(usize, bool)> {
        if !matches!(key, "AngularVelocity" | "TargetAngle" | "Velocity" | "TargetPosition") {
            return None;
        }
        let i = self.index_of(r)?;
        let kept = driven(&mut self.kept[i].as_mut()?.class.as_mut()?.0, key)?;
        let read = driven(&mut self.descs[i].as_mut()?.class, key)?;
        let now = num(doc, r, key, 0.0);
        let changed = kept.to_bits() != now.to_bits();
        (*kept, *read) = (now, now);
        Some((i, changed))
    }

    fn index_of(&self, r: Ref) -> Option<usize> {
        self.deps.of(r).map(|i| i as usize).find(|&i| self.refs[i] == r)
    }
}

/// A mark that says an instance was posed, and nothing else about it.
fn pose_mark(m: &doc::Mark) -> bool {
    matches!(m, doc::Mark::Prop(_, key) if matches!(key.as_str(), "CFrame" | "Transform"))
}

/// The number a motor or servo is driven by, as `studio_class` reads it.
fn driven<'a>(class: &'a mut SClass, key: &str) -> Option<&'a mut f32> {
    match (class, key) {
        (SClass::Hinge { ang_vel, .. }, "AngularVelocity") => Some(ang_vel),
        (SClass::Hinge { target, .. }, "TargetAngle") | (SClass::Sliding { target, .. }, "TargetPosition") => Some(target),
        (SClass::Sliding { velocity, .. }, "Velocity") => Some(velocity),
        _ => None,
    }
}

/// Whether this property names an end of a constraint.
fn ties_end(key: &str) -> bool {
    matches!(key, "Attachment0" | "Attachment1" | "Part0" | "Part1")
}

/// Which descriptions read an instance: one chain through `links` for each,
/// so that a thousand constraints need no list of their own for every end.
#[derive(Default)]
struct Deps {
    last: HashMap<Ref, u32>,
    /// (constraint index, the chain's link before this one)
    links: Vec<(u32, u32)>,
}

impl Deps {
    fn with_capacity(constraints: usize) -> Self {
        Self {
            last: HashMap::with_capacity_and_hasher(constraints * 4, Default::default()),
            links: Vec::with_capacity(constraints * 6),
        }
    }

    fn add(&mut self, r: Ref, constraint: usize) {
        let link = self.links.len() as u32;
        let before = self.last.insert(r, link).unwrap_or(u32::MAX);
        self.links.push((constraint as u32, before));
    }

    fn has(&self, r: Ref) -> bool {
        self.last.contains_key(&r)
    }

    /// The constraints that read `r`, one that names it twice given twice.
    fn of(&self, r: Ref) -> impl Iterator<Item = u32> + '_ {
        let mut at = self.last.get(&r).copied().unwrap_or(u32::MAX);
        std::iter::from_fn(move || {
            let &(constraint, before) = self.links.get(at as usize)?;
            at = before;
            Some(constraint)
        })
    }
}

/// The instances a constraint's own properties name.
struct Ends {
    attachments: [Option<Ref>; 2],
    parts: [Option<Ref>; 3],
    /// Its class reads live state: read every frame.
    live: bool,
}

impl Ends {
    fn read(doc: &Document, r: Ref) -> Self {
        let live = |class: rbx_dom_weak::Ustr| matches!(class.as_str(), "RocketPropulsion" | "Rotate" | "RotateV" | "RotateP");
        Self {
            attachments: ["Attachment0", "Attachment1"].map(|name| ref_prop(doc, r, name)),
            parts: ["Part0", "Part1", "Target"].map(|name| ref_prop(doc, r, name)),
            live: doc.class_of(r).is_some_and(live),
        }
    }
}

/// All that a description takes of the part when an end's attachment sits in a
/// loose assembly: its frame is in that body, so the body moving does not change it.
/// A networked guest is told a new CFrame for every part its host moves, and read
/// all their constraints again for it: 8 million instructions a step in a place
/// with 40 driving cars.
#[derive(Clone, Copy, PartialEq)]
struct Held {
    part: Ref,
    body: rp::RigidBodyHandle,
    collider: rp::ColliderHandle,
    local: rp::Pose,
    mass: f32,
}

/// What `studio_desc` read of a constraint's own properties.
#[derive(Clone)]
pub(super) struct Kept {
    enabled: bool,
    a0: Option<Ref>,
    a1: Option<Ref>,
    one: bool,
    /// The class's properties and their `off` (`studio_class`); None for the
    /// classes that read live state too.
    class: Option<(SClass, bool)>,
}

impl Kept {
    /// Whether every part its description reads is held by a loose assembly
    /// (`ends`, from `held_ends`), so that they say all it takes of them.
    fn held_by(&self, ends: &[Option<Held>; 3]) -> bool {
        match (self.a0, self.a1) {
            (None, None) => ends[2].is_some(),
            (a0, a1) => (a0.is_none() || ends[0].is_some()) && (a1.is_none() || ends[1].is_some()),
        }
    }
}

/// Compares two descendants of `ws` in `WeakDom::descendants_of(ws)` pre-order
/// DFS order without walking `ws` (O(depth) ancestor-chain LCA comparison).
fn doc_order_cmp(dom: &rbx_dom_weak::WeakDom, ws: Ref, a: Ref, b: Ref) -> std::cmp::Ordering {
    if a == b {
        return std::cmp::Ordering::Equal;
    }
    let chain = |mut r: Ref| -> Vec<Ref> {
        let mut out = Vec::with_capacity(8);
        while r != ws && r.is_some() {
            out.push(r);
            let Some(i) = dom.get_by_ref(r) else { break };
            r = i.parent();
        }
        out.reverse();
        out
    };
    let ca = chain(a);
    let cb = chain(b);
    let mut parent = ws;
    for (xa, xb) in ca.iter().zip(&cb) {
        if xa != xb {
            let children = dom.get_by_ref(parent).map(|i| i.children()).unwrap_or(&[]);
            let pa = children.iter().position(|c| c == xa).unwrap_or(usize::MAX);
            let pb = children.iter().position(|c| c == xb).unwrap_or(usize::MAX);
            return pa.cmp(&pb);
        }
        parent = *xa;
    }
    ca.len().cmp(&cb.len())
}

impl Physics {
    pub(super) fn studio_constraints(&mut self, doc: &Document, marks: doc::Marks) {
        if self.studio.is_none() {
            self.sj_cache = None;
            return;
        }
        let Some(ws) = self.root_of(doc) else {
            // (what is kept would not know of these marks)
            self.sj_cache = None;
            return;
        };
        let mut raw: Vec<Ref> = self
            .joint_cons
            .iter()
            .chain(self.ropes.iter())
            .chain(self.movers.keys())
            .copied()
            // apply_joints has already installed these collision masks.
            // A NoCollisionConstraint never supplies a solver connector.
            .filter(|r| !self.joint_reads.no_collide.contains_key(r))
            .collect();
        // Membership in Workspace cannot change on pose-only frames.
        let stable_tree = matches!(&marks, doc::Marks::Some(ms)
            if !ms.iter().any(|m| matches!(m, doc::Mark::Tree(_))));
        let sig = (self.dyn_version, self.world.bodies.len(), self.world.colliders.len());
        // Nothing decides anew which connectors this world may leave out: no body came or
        // went, and no constraint was moved or tied to another end.
        let settled = self.sj_cache.as_ref().is_some_and(|c| c.sig == sig)
            && matches!(&marks, doc::Marks::Some(ms) if stable_tree && !ms.iter().any(|m| matches!(m, doc::Mark::Prop(_, key) if ties_end(key))));
        self.leave_out_connectors(doc, &mut raw, settled);
        let same = stable_tree && self.sj_cache.as_ref().is_some_and(|c| c.listed.as_ref() == Some(&raw));
        let (refs, listed, new) = if same {
            let refs = self.sj_cache.as_ref().map(|c| c.refs.clone()).unwrap_or_default();
            let listed = refs.len();
            (refs, listed, false)
        } else {
            self.order_connectors(doc, ws, &raw, stable_tree)
        };
        let whole = refs.len() == listed;
        // Change tracking: a description is read again only when a journal mark touches
        // the constraint, one of its attachments or their parts; all of them when the set
        // of constraints, the bodies (dyn_version) or the collider / body counts change,
        // or the journal was lost. Ends on a Humanoid's body and client-owned movers read
        // live state: read every frame.
        let mut wake_joints = HashSet::default();
        self.compute_vehicle_drives(doc, ws, &refs, &mut wake_joints);
        let full = match (&self.sj_cache, &marks) {
            (Some(c), doc::Marks::Some(ms)) => {
                let mut rebound = false;
                for mark in ms {
                    let doc::Mark::Prop(r, key) = mark else {
                        if let doc::Mark::Tree(r) = mark {
                            // (a skipped pair's ends may be on two bodies now)
                            rebound |= c.deps.has(*r);
                        }
                        continue;
                    };
                    if ties_end(key) && c.known.contains(r) {
                        // Rebinding changes reverse dependencies as well as the frame.
                        rebound = true;
                        wake_joints.insert(*r);
                    }
                    if *key != "CFrame" {
                        continue;
                    }
                    if !c.deps.has(*r) {
                        continue;
                    }
                    // Moving bodies also publish CFrame marks. Their local attachment
                    // frames can pick up rounding noise when rebuilt from world poses.
                    // Only an attachment edit or a fixed support's move wakes the joint.
                    if self.body_of(*r).is_none()
                        && doc.class_of(*r).is_some_and(|class| doc::is_a(&class, "Attachment") || doc::is_a(&class, "BasePart"))
                    {
                        wake_joints.extend(c.deps.of(*r).map(|i| c.refs[i as usize]));
                    }
                }
                c.sig != sig || new || c.refs != refs || rebound
            }
            _ => true,
        };
        roblox_editor_core::bench::add("count: sj_refs", refs.len() as f64, 1);
        roblox_editor_core::bench::add("count: sj_listed", listed as f64, 1);
        if full {
            roblox_editor_core::bench::add("count: sj_full", 1.0, 1);
        }
        let _descs = roblox_editor_core::bench::scope("sj_descs");
        let mut cache = self.sj_cache.take().filter(|_| matches!(marks, doc::Marks::Some(_)));
        // Only a motor's or servo's value changed: nothing to read again.
        let mut driven = Vec::new();
        let mut dirty: Vec<usize> = match (&mut cache, &marks) {
            (Some(c), doc::Marks::Some(ms)) => {
                let mut d: Vec<usize> = c.volatile.clone();
                for m in ms {
                    let r = match m {
                        doc::Mark::Prop(r, _) | doc::Mark::Tree(r) => *r,
                    };
                    if let doc::Mark::Prop(_, key) = m {
                        if let Some((i, changed)) = c.take_driven(doc, r, key) {
                            driven.extend(changed.then_some(i));
                            continue;
                        }
                    }
                    let pose_only = pose_mark(m);
                    // (whichever property was written: a new reading only adds the
                    // rounding of the world poses it goes through)
                    let held = if matches!(m, doc::Mark::Prop(..)) { self.held(r) } else { None };
                    let mut itself = None;
                    for i in c.deps.of(r) {
                        let i = i as usize;
                        if pose_only && c.rigid[i] || held.is_some() && c.held[i].contains(&held) {
                            continue;
                        }
                        if c.refs[i] == r {
                            itself = Some(i);
                        }
                        d.push(i);
                    }
                    if let Some(i) = itself {
                        c.forget_at(i, pose_only);
                    }
                }
                d.sort_unstable();
                d.dedup();
                d
            }
            _ => Vec::new(),
        };
        roblox_editor_core::bench::add("count: sj_dirty", dirty.len() as f64, 1);
        // When all are looked at again, one that is not in `dirty` is as it was read
        // while its ends are held as they were (`held`): a car that comes or goes
        // changes the bodies of its own constraints only.
        let mut old = if full { cache.take() } else { None };
        let mut stale = vec![false; old.as_ref().map_or(0, |c| c.refs.len())];
        if full {
            dirty.iter().for_each(|&i| stale[i] = true);
        }
        let mut c = match cache.take() {
            Some(mut c) => {
                for &i in &dirty {
                    let r = c.refs[i];
                    c.descs[i] = self.studio_desc_of(doc, ws, r, &mut c.kept[i]);
                    c.held[i] = self.held_ends(doc, r, c.kept[i].as_ref());
                    c.no_collide_pairs[i] = self.studio_no_collide_pair(doc, ws, r, c.kept[i].as_ref());
                }
                c
            }
            None => {
                let mut c = SjCache {
                    sig,
                    known: refs.iter().copied().collect(),
                    listed: None,
                    refs: refs.clone(),
                    descs: Vec::with_capacity(refs.len()),
                    no_collide_pairs: Vec::with_capacity(refs.len()),
                    volatile: Vec::new(),
                    rigid: Vec::with_capacity(refs.len()),
                    deps: Deps::with_capacity(refs.len()),
                    kept: Vec::with_capacity(refs.len()),
                    ends: Vec::with_capacity(refs.len()),
                    held: Vec::with_capacity(refs.len()),
                };
                // (both lists are in the Workspace's order, nearly always)
                let mut next = 0;
                for (i, &r) in refs.iter().enumerate() {
                    let was = old.as_mut().and_then(|o| {
                        let was = if o.refs.get(next) == Some(&r) { Some(next) } else { o.index_of(r) };
                        next = was.map_or(next, |w| w + 1);
                        Some((o, was?))
                    });
                    let (mut kept, ends, read) = match was {
                        Some((o, w)) => {
                            let read = o.descs[w].take().filter(|_| !stale[w]);
                            (o.kept[w].take(), o.ends[w].take(), read.map(|d| (d, o.held[w], o.no_collide_pairs[w])))
                        }
                        None => (None, None, None),
                    };
                    let ends = ends.unwrap_or_else(|| Ends::read(doc, r));
                    c.deps.add(r, i);
                    let on_humanoid = |p: Ref| self.hums.desc_remap.contains_key(&p) || self.humanoid_body_of(p).is_some();
                    let mut live = ends.live || self.hums.owned_movers.contains(&r);
                    for a in ends.attachments.into_iter().flatten() {
                        c.deps.add(a, i);
                        if let Some(p) = attachment_part(doc, a) {
                            // (what an attachment hangs below, up to the part, turns it too)
                            let above = |r: &Ref| doc.dom.get_by_ref(*r).map(|i| i.parent()).filter(|&x| x != p);
                            std::iter::successors(above(&a), above).for_each(|x| c.deps.add(x, i));
                            c.deps.add(p, i);
                            live |= on_humanoid(p);
                        }
                    }
                    let parent = doc.dom.get_by_ref(r).map(|x| x.parent());
                    for p in ends.parts.into_iter().chain([parent]).flatten() {
                        c.deps.add(p, i);
                        live |= on_humanoid(p);
                    }
                    c.ends.push(Some(ends));
                    let mut held = self.held_ends(doc, r, kept.as_ref());
                    let read = read.filter(|(_, was, _)| {
                        let k = kept.as_ref().filter(|k| !live && k.class.is_some());
                        *was == held && k.is_some_and(|k| k.held_by(&held)) && doc.is_ancestor(ws, r)
                    });
                    let (desc, pair) = match read {
                        Some((desc, _, pair)) => (Some(desc), Some(pair).filter(|_| held[0].is_some() && held[1].is_some())),
                        None => {
                            let desc = self.studio_desc_of(doc, ws, r, &mut kept);
                            held = self.held_ends(doc, r, kept.as_ref());
                            (desc, None)
                        }
                    };
                    c.descs.push(desc);
                    c.held.push(held);
                    c.no_collide_pairs.push(pair.unwrap_or_else(|| self.studio_no_collide_pair(doc, ws, r, kept.as_ref())));
                    let rigid = kept.as_ref().and_then(|k| {
                        if c.descs[i].is_some()
                            || !doc.class_of(r).is_some_and(|cl| matches!(cl.as_str(), "AnimationConstraint" | "BallSocketConstraint"))
                        {
                            return None;
                        }
                        let a = attachment_part(doc, k.a0?)?;
                        let b = attachment_part(doc, k.a1?)?;
                        self.same_rig_body(a, b).then_some([a, b])
                    });
                    // (its pose is written every step and passed over while it is rigid)
                    if let Some(k) = kept.as_mut().filter(|_| rigid.is_some()) {
                        k.class = None;
                    }
                    c.rigid.push(rigid.is_some());
                    c.kept.push(kept);
                    // dyn_version changes whenever a Humanoid joins or leaves
                    // the solver. Attachment rebinds and tree changes rebuild
                    // reverse dependencies, even on a shared body.
                    if live && rigid.is_none() {
                        c.volatile.push(i);
                    }
                }
                c
            }
        };
        // Seated characters on dynamic seats: a rigid 6-DOF weld between the seat
        // assembly and the character body (matching Studio's merged assembly).
        let seat_welds: Vec<(Ref, solver_joints::Desc)> = self
            .hums
            .by_model
            .iter()
            .filter_map(|(&model, hb)| {
                let Some((seat_part, Some(_))) = hb.seat else { return None };
                let sb = self.body_of(seat_part)?;
                if !self.world.bodies.get(sb).is_some_and(|b| b.is_dynamic()) {
                    return None;
                }
                let t = hb.seat_local.translation;
                let q = hb.seat_local.rotation;
                let a = solver_joints::End {
                    body: Some(sb),
                    pos: Vec3::new(t.x, t.y, t.z),
                    rot: Mat3::from_quat(Quat::from_xyzw(q.x, q.y, q.z, q.w)),
                    mass: 0.0,
                };
                let b = solver_joints::End {
                    body: Some(hb.body),
                    pos: Vec3::ZERO,
                    rot: Mat3::IDENTITY,
                    mass: 0.0,
                };
                Some((model, solver_joints::Desc { class: SClass::Fixed, a, b, in_world: true }))
            })
            .collect();
        drop(_descs);
        let Some(sv) = self.studio.as_mut() else { return };
        sv.joints.begin_sync();
        dirty.extend(driven);
        dirty.sort_unstable();
        // (in order now, one named twice looked at once)
        dirty.dedup();
        let mut dirty = dirty.into_iter().peekable();
        for (i, (r, d)) in c.refs.iter().zip(&c.descs).enumerate() {
            let changed = full || dirty.next_if_eq(&i).is_some();
            let Some(d) = d else { continue };
            if changed {
                for body in sv.joints.upsert(*r, d, wake_joints.contains(r)).into_iter().flatten() {
                    sv.property_wake(body);
                }
            } else {
                sv.joints.keep(*r);
            }
        }
        for (r, d) in &self.hums.foreign_descs {
            for body in sv.joints.upsert(*r, d, true).into_iter().flatten() {
                sv.property_wake(body);
            }
        }
        for art in self.hums.articulated.values() {
            for (r, d) in &art.synth_studio_descs {
                for body in sv.joints.upsert(*r, d, true).into_iter().flatten() {
                    sv.property_wake(body);
                }
            }
        }
        for (r, d) in &seat_welds {
            for body in sv.joints.upsert(*r, d, true).into_iter().flatten() {
                sv.property_wake(body);
            }
        }
        for body in sv.joints.end_sync() {
            sv.property_wake(body);
        }
        sv.contacts.no_collide.extend(c.no_collide_pairs.iter().flatten().copied());
        for art in self.hums.articulated.values() {
            sv.contacts.no_collide.extend(art.synth_no_collide.iter().copied());
        }
        c.sig = sig;
        if !same {
            c.listed = whole.then_some(raw);
        }
        self.sj_cache = Some(c);
    }

    /// Takes the constraints out of `raw` that act on nothing this world simulates.
    /// They stay in their sets, and their ends are looked at again on every pass: a
    /// part can turn simulated (ownership) with no edit to the constraint.
    fn leave_out_connectors(&mut self, doc: &Document, raw: &mut Vec<Ref>, settled: bool) {
        if self.all_external {
            // A networked client simulates only its character and what its server gave
            // it; every other part is a fixed collider here. A constraint or mover on
            // fixed parts alone makes no connector, and thousands of them coming and
            // going (a map falling apart: ~11 ms a step, 40 ms at worst) re-read every
            // description and walked the Workspace each step.
            let mut reads = std::mem::take(&mut self.joint_reads);
            raw.retain(|r| self.acts_on_simulated(doc, *r, &mut reads));
            self.joint_reads = reads;
        } else if self.fresh.is_some() && !self.skip.is_empty() {
            // ClientSim keeps only nearby replicated parts in its world.
            // A replicated rig still writes Transform and limb CFrames every
            // frame. With neither end simulated, those marks only rebuild
            // disabled connectors.
            // (To ask for each of them at every step took longer than the rest of it. One
            // kept too long costs time only; those left out are asked for every step.)
            let kept = self.sj_cache.as_ref().filter(|_| settled).map(|c| &c.known);
            raw.retain(|r| kept.is_some_and(|k| k.contains(r)) || !self.client_omits_connector(doc, *r));
        }
    }

    /// The listed constraints in the order their connectors are
    /// made, how many were listed, and whether one of them is new.
    fn order_connectors(&mut self, doc: &Document, ws: Ref, raw: &[Ref], stable_tree: bool) -> (Vec<Ref>, usize, bool) {
        let mut seen: HashSet<Ref> = HashSet::default();
        let mut refs: Vec<Ref> = raw.iter().copied().filter(|r| seen.insert(*r)).collect();
        let listed = seen.len();
        // Drop constraints/movers outside Workspace up front (O(depth * |seen|))
        // so off-Workspace items never trigger a Workspace walk or order rebuild.
        let before = refs.len();
        if !stable_tree || !self.sj_cache.as_ref().is_some_and(|c| c.known == seen) {
            refs.retain(|&r| doc.is_ancestor(ws, r));
        }
        if refs.len() < before {
            let inside: HashSet<Ref> = refs.iter().copied().collect();
            let outside = |r: &Ref| seen.contains(r) && !inside.contains(r);
            self.joint_cons.retain(|r| !outside(r));
            self.ropes.retain(|r| !outside(r));
            self.movers.retain(|r, _| !outside(r));
            seen = inside;
        }
        // Connectors are allocated (and keyed: the batch's sort key, DUAL §1 step 5) in
        // document order, standing in for Studio's creation order: new Instances are
        // upserted in the order the Workspace lists them.
        let new_refs: Vec<Ref> = match &self.sj_cache {
            Some(c) => refs.iter().copied().filter(|r| !c.known.contains(r)).collect(),
            None => refs.clone(),
        };
        let new = self.sj_cache.is_none() || !new_refs.is_empty();
        if new {
            let _w = roblox_editor_core::bench::scope("sj_walk");
            if let Some(c) = &self.sj_cache {
                if new_refs.len() <= 64 {
                    // Incremental exact document-order insertion: O(k * log n * depth)
                    // instead of walking all 100k+ Workspace descendants.
                    let mut ordered: Vec<Ref> = c.refs.iter().copied().filter(|r| seen.contains(r)).collect();
                    for r in new_refs {
                        let idx = ordered
                            .binary_search_by(|&other| doc_order_cmp(&doc.dom, ws, other, r))
                            .unwrap_or_else(|i| i);
                        ordered.insert(idx, r);
                    }
                    refs = ordered;
                } else {
                    refs = doc.dom.descendants_of(ws).map(|i| i.referent()).filter(|r| seen.contains(r)).collect();
                }
            } else if refs.len() <= 256 {
                refs.sort_by(|&a, &b| doc_order_cmp(&doc.dom, ws, a, b));
            } else {
                refs = doc.dom.descendants_of(ws).map(|i| i.referent()).filter(|r| seen.contains(r)).collect();
            }
        } else if let Some(c) = &self.sj_cache {
            refs = c.refs.iter().copied().filter(|r| seen.contains(r)).collect();
        }
        (refs, listed, new)
    }

    fn held_ends(&self, doc: &Document, r: Ref, kept: Option<&Kept>) -> [Option<Held>; 3] {
        let end = |a: Option<Ref>| self.held(attachment_part(doc, a?)?);
        let parent = doc.dom.get_by_ref(r).and_then(|i| self.held(i.parent()));
        [kept.and_then(|k| end(k.a0)), kept.and_then(|k| end(k.a1)), parent]
    }

    fn held(&self, part: Ref) -> Option<Held> {
        let pb = self.parts.get(&part).filter(|pb| pb.asm.is_some())?;
        let body = self.body_of(part)?;
        Some(Held { part, body, collider: pb.collider, local: pb.local, mass: self.world.bodies.get(body)?.mass() })
    }

    fn same_rig_body(&self, a: Ref, b: Ref) -> bool {
        let model = |part| {
            if self.parts.contains_key(&part) || self.hums.desc_remap.contains_key(&part) {
                return None;
            }
            self.hums.of_part.get(&part)
        };
        model(a).is_some_and(|m| Some(m) == model(b) && self.hums.by_model.contains_key(m))
    }

    /// Collider pair (lower index first) whose collisions are disabled by an enabled
    /// mechanical joint constraint (`BallSocketConstraint`, `HingeConstraint`,
    /// `UniversalConstraint`, and legacy `Rotate*` joints).
    fn studio_no_collide_pair(&self, doc: &Document, ws: Ref, r: Ref, kept: Option<&Kept>) -> Option<(u32, u32)> {
        let class = doc.class_of(r)?;
        // (nearly every constraint of a rig is of another class: ask that first)
        let known = matches!(
            class.as_str(),
            "BallSocketConstraint" | "HingeConstraint" | "UniversalConstraint" | "Rotate" | "RotateV" | "RotateP"
        );
        let enabled = || kept.map_or_else(|| bool_prop(doc, r, "Enabled", true), |k| k.enabled);
        if !known || !enabled() || !doc.is_ancestor(ws, r) {
            return None;
        }
        let (p0, p1) = match class.as_str() {
            "BallSocketConstraint" | "HingeConstraint" | "UniversalConstraint" => {
                let end = |known: fn(&Kept) -> Option<Ref>, name| kept.map_or_else(|| ref_prop(doc, r, name), known);
                let a0 = end(|k| k.a0, "Attachment0")?;
                let a1 = end(|k| k.a1, "Attachment1")?;
                (attachment_part(doc, a0)?, attachment_part(doc, a1)?)
            }
            "Rotate" | "RotateV" | "RotateP" => joint_parts(doc, r)?,
            _ => return None,
        };
        let p0 = self.hums.desc_remap.get(&p0).copied().unwrap_or(p0);
        let p1 = self.hums.desc_remap.get(&p1).copied().unwrap_or(p1);
        if p0 == p1 {
            return None;
        }
        let c0 = self.collider_of_part(p0)?.into_raw_parts().0;
        let c1 = self.collider_of_part(p1)?.into_raw_parts().0;
        if c0 == c1 {
            return None;
        }
        Some((c0.min(c1), c0.max(c1)))
    }

    fn client_omits_connector(&self, doc: &Document, r: Ref) -> bool {
        let Some(inst) = doc.dom.get_by_ref(r) else { return false };
        // apply_joints already registered these pairs for contact filtering.
        // They never produce a solver connector (studio_desc_kept).
        if inst.class == "NoCollisionConstraint" {
            return true;
        }
        if !matches!(inst.class.as_str(), "AnimationConstraint" | "BallSocketConstraint") {
            return false;
        }
        if self.hums.owned_movers.contains(&r) {
            return false;
        }
        let mut both_colliders = true;
        for key in [roblox_editor_core::ukey!("Attachment0"), roblox_editor_core::ukey!("Attachment1")] {
            let Some(Variant::Ref(a)) = inst.properties.get(&key) else { return false };
            let Some(p) = attachment_part(doc, *a) else { return false };
            if self.hums.desc_remap.contains_key(&p) || self.body_of(p).is_some() || self.humanoid_body_of(p).is_some() {
                return false;
            }
            both_colliders &= self.parts.contains_key(&p);
        }
        // Two fixed neighbours still need the ball socket's contact mask.
        !both_colliders || inst.class == "AnimationConstraint"
    }

    /// Whether a constraint or mover can act on something this world simulates:
    /// a part it names (its attachments' parts, a legacy mover's parent part) has
    /// a body here, is a character's, or is one this function cannot place (kept,
    /// to be safe). False only when every part it names is a known fixed collider.
    fn acts_on_simulated(&self, doc: &Document, r: Ref, reads: &mut JointReads) -> bool {
        if self.hums.owned_movers.contains(&r) {
            return true;
        }
        let Some(inst) = doc.dom.get_by_ref(r) else { return true };
        let simulated = |p: Ref| {
            !self.parts.contains_key(&p)
                || self.body_of(p).is_some()
                || self.hums.desc_remap.contains_key(&p)
                || self.humanoid_body_of(p).is_some()
        };
        // The kept read: the same parts, so the same answer.
        if reads.named.get(&r).is_some_and(|n| !n.holds(doc)) {
            reads.named.remove(&r);
        }
        if !reads.named.contains_key(&r) {
            if let Some(n) = Named::read(doc, r, inst) {
                reads.named.insert(r, n);
            }
        }
        if let Some(n) = reads.named.get(&r) {
            let mut named = n.parts.iter().flatten().peekable();
            return named.peek().is_none() || named.any(|&p| simulated(p));
        }
        let mut named = 0;
        for a in [ref_prop(doc, r, "Attachment0"), ref_prop(doc, r, "Attachment1")].into_iter().flatten() {
            let Some(p) = attachment_part(doc, a) else { return true };
            if simulated(p) {
                return true;
            }
            named += 1;
        }
        for p in [ref_prop(doc, r, "Part0"), ref_prop(doc, r, "Part1")].into_iter().flatten() {
            if simulated(p) {
                return true;
            }
            named += 1;
        }
        if inst.class.starts_with("Body") || inst.class == "RocketPropulsion" {
            if simulated(inst.parent()) {
                return true;
            }
            named += 1;
        }
        named == 0
    }

    /// One constraint's description (a client-owned mover: as the client's DataModel has
    /// it, physics_humanoid.rs `set_owned_movers`, `owned_descs`).
    fn studio_desc_of(&mut self, doc: &Document, ws: Ref, r: Ref, kept: &mut Option<Kept>) -> Option<solver_joints::Desc> {
        if self.hums.owned_movers.contains(&r) {
            return self.hums.owned_descs.get(&r).cloned();
        }
        self.studio_desc_kept(doc, ws, r, kept)
    }

    /// The part's assembly mass (Studio, the spring arbiter's; JOINT §5):
    /// the body's for a simulated part, the collider's own for an anchored one.
    fn studio_mass(&self, doc: &Document, att: Ref) -> f32 {
        let Some(part) = attachment_part(doc, att) else { return 0.0 };
        let part = self.hums.desc_remap.get(&part).copied().unwrap_or(part);
        if let Some(b) = self.body_of(part).and_then(|b| self.world.bodies.get(b)) {
            return b.mass();
        }
        self.parts.get(&part).and_then(|pb| self.world.colliders.get(pb.collider)).map_or(0.0, |c| c.mass())
    }

    pub(super) fn studio_desc(&mut self, doc: &Document, ws: Ref, r: Ref) -> Option<solver_joints::Desc> {
        self.studio_desc_kept(doc, ws, r, &mut None)
    }

    /// `studio_desc` reusing `kept`, what an earlier read of the constraint's own
    /// properties found (filled when empty): a constraint whose ends are on a
    /// Humanoid's body is read again every frame for its ends (`SjCache::volatile`),
    /// about 50 a character, and reading every property again was most of that.
    fn studio_desc_kept(&mut self, doc: &Document, ws: Ref, r: Ref, kept: &mut Option<Kept>) -> Option<solver_joints::Desc> {
        let class = doc.class_of(r)?;
        if !doc.is_ancestor(ws, r) || class == "NoCollisionConstraint" {
            return None;
        }
        let legacy = class.starts_with("Body") || class == "RocketPropulsion";
        let legacy_joint = matches!(class.as_str(), "Rotate" | "RotateV" | "RotateP");
        let k = kept.get_or_insert_with(|| {
            let a1 = ref_prop(doc, r, "Attachment1");
            Kept {
                enabled: legacy || bool_prop(doc, r, "Enabled", true),
                a0: ref_prop(doc, r, "Attachment0"),
                a1,
                // One-attachment classes / modes: B = the world (I.10, I.11, I.12, I.14)
                one: match class.as_str() {
                    "AlignPosition" | "AlignOrientation" => enum_u32(doc.prop(r, "Mode")).unwrap_or(1) == 0,
                    "VectorForce" | "Torque" | "LinearVelocity" => true,
                    "AngularVelocity" => a1.is_none(),
                    _ => false,
                },
                class: None,
            }
        });
        let (mut enabled, a0, a1, one) = (k.enabled, k.a0, k.a1, k.one);
        // A Humanoid's rigid limbs share one solver body. These
        // two-ended rig constraints would always be disabled by the body
        // equality check below. Keep their dependencies and collision masks,
        // but skip reconstructing two world frames on every simulation step.
        // Recheck membership even if neither attachment itself was edited.
        if matches!(class.as_str(), "AnimationConstraint" | "BallSocketConstraint") {
            let rig_body = |att| {
                let part = attachment_part(doc, att)?;
                if self.parts.contains_key(&part) || self.hums.desc_remap.contains_key(&part) {
                    return None;
                }
                self.humanoid_body_of(part)
            };
            if let Some(body) = a0.and_then(rig_body) {
                if a1.and_then(rig_body) == Some(body) {
                    return None;
                }
            }
        }
        let end = |me: &Self, a: Option<Ref>| a.and_then(|a| me.joint_end(doc, a)).map(|x| {
            let mut s = studio_end(&x);
            s.mass = a.map_or(0.0, |a| me.studio_mass(doc, a));
            // [J3] the attachment writers copy the Attachment's own f32 CFrame:
            // when the attachment sits directly in a part that is its body's frame, take
            // that matrix as is rather than through the quaternion of `joint_end`
            if let Some(a) = a {
                if let Some(f) = me.attachment_frame_f32(doc, a) {
                    if s.body.is_some() {
                        s.rot = f.0;
                        s.pos = f.1;
                    } else if let Some((pr, pp)) = me.part_frame_f32(doc, a) {
                        // An anchored part's end is in world space: its f32 CFrame times the
                        // attachment's (lane STACK: through the quaternion, a −90° attachment's
                        // cos(π/2) = 6.1e-17 became −1.19e-7 and hinge_limits' Align2Axes row
                        // got a 2⁻²³ position target at rest; Studio's stays at 1e-17).
                        s.rot = pr * f.0;
                        s.pos = pr * f.1 + pp;
                    }
                }
            }
            s
        });
        // A legacy mover acts on its parent part's body (I.15: Inst = the part)
        let mover_end = || -> Option<solver_joints::End> {
            let part = doc.dom.get_by_ref(r)?.parent();
            let part = self.hums.desc_remap.get(&part).copied().unwrap_or(part);
            let body = self.body_of(part)?;
            // [J3] the part's frame in its body (slot 78 reads the part's pose, Studio)
            let (pos, rot) = match self.parts.get(&part) {
                Some(pb) => {
                    let t = pb.local.translation;
                    let q = pb.local.rotation;
                    (Vec3::new(t.x, t.y, t.z), Mat3::from_quat(Quat::from_xyzw(q.x, q.y, q.z, q.w)))
                }
                None => (Vec3::ZERO, Mat3::IDENTITY),
            };
            Some(solver_joints::End { body: Some(body), pos, rot, mass: 0.0 })
        };
        let (ea, eb) = if legacy_joint {
            let p0 = ref_prop(doc, r, "Part0");
            let p1 = ref_prop(doc, r, "Part1");
            let cf_or_id = |name: &str| match doc.prop(r, name) {
                Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf),
                _ => Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY },
            };
            (
                p0.and_then(|p| self.part_frame_end(doc, p, cf_or_id("C0"))),
                p1.and_then(|p| self.part_frame_end(doc, p, cf_or_id("C1"))),
            )
        } else if legacy {
            let b_end = if class == "RocketPropulsion" {
                ref_prop(doc, r, "Target")
                    .and_then(|t| self.part_frame_end(doc, t, Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY }))
                    .unwrap_or(solver_joints::End::WORLD)
            } else {
                solver_joints::End::WORLD
            };
            (Some(mover_end().unwrap_or(solver_joints::End::WORLD)), Some(b_end))
        } else {
            (end(self, a0), if one { Some(solver_joints::End::WORLD) } else { end(self, a1) })
        };
        if ea.is_none() || eb.is_none() {
            enabled = false;
        }
        let (a, b) = (ea.unwrap_or(solver_joints::End::WORLD), eb.unwrap_or(solver_joints::End::WORLD));
        // both fixed, or one assembly: not in the world (I.16)
        if !legacy && (a.body.is_none() && b.body.is_none() || a.body.is_some() && a.body == b.body) {
            enabled = false;
        }
        // The constraint's own properties: kept while it has no mark (`Kept`), except
        // for the classes that also read live state.
        let (class, off) = match kept.as_mut().and_then(|k| k.class.clone()) {
            Some(c) => c,
            None => {
                let c = self.studio_class(doc, r, class, one)?;
                if let Some(k) = kept.as_mut().filter(|_| !matches!(class.as_str(), "Rotate" | "RotateV" | "RotateP" | "RocketPropulsion")) {
                    k.class = Some(c.clone());
                }
                c
            }
        };
        if off {
            enabled = false;
        }
        // VectorForce / Torque with RelativeTo Attachment1 read B's frame
        let b = match &class {
            SClass::VectorForce { relative_to: 1, .. } | SClass::Torque { relative_to: 1, .. } => end(self, a1).unwrap_or(b),
            SClass::LineForce { .. } => end(self, a1).unwrap_or(b),
            SClass::LinearVelocity { relative_to: 1, .. } => end(self, a1).unwrap_or(b),
            _ => b,
        };
        Some(solver_joints::Desc { class, a, b, in_world: enabled })
    }

    /// A constraint's class and its properties for `studio_desc`, and whether they
    /// leave it out of the world (a kinematic AnimationConstraint).
    fn studio_class(&self, doc: &Document, r: Ref, class: rbx_dom_weak::Ustr, one: bool) -> Option<(SClass, bool)> {
        let n = |name: &str, d: f32| num(doc, r, name, d);
        let on = |name: &str| bool_prop(doc, r, name, false);
        let e = |name: &str, d: u32| enum_u32(doc.prop(r, name)).unwrap_or(d);
        let v = |name: &str| vec3_of(doc.prop(r, name)).filter(|v| !v.is_nan()).unwrap_or(Vec3::ZERO);
        let inf = f32::INFINITY;
        let mut off = false;
        let class = match class.as_str() {
            "HingeConstraint" => SClass::Hinge {
                actuator: e("ActuatorType", 0),
                ang_resp: n("AngularResponsiveness", 45.0),
                ang_speed: n("AngularSpeed", 0.0),
                ang_vel: n("AngularVelocity", 0.0),
                lower: n("LowerAngle", -45.0),
                upper: n("UpperAngle", 45.0),
                motor_max_acc: n("MotorMaxAcceleration", inf),
                motor_max_torque: n("MotorMaxTorque", 0.0),
                restitution: n("Restitution", 0.0),
                servo_max_torque: n("ServoMaxTorque", 0.0),
                target: n("TargetAngle", 0.0),
                limits: on("LimitsEnabled"),
            },
            "BallSocketConstraint" => SClass::BallSocket {
                max_friction: n("MaxFrictionTorque", 0.0),
                restitution: n("Restitution", 0.0),
                twist_lower: n("TwistLowerAngle", -45.0),
                twist_upper: n("TwistUpperAngle", 45.0),
                upper: n("UpperAngle", 45.0),
                limits: on("LimitsEnabled"),
                twist_limits: on("TwistLimitsEnabled"),
            },
            "PrismaticConstraint" | "CylindricalConstraint" | "SlidingBallConstraint" => SClass::Sliding {
                variant: match class.as_str() {
                    "PrismaticConstraint" => 0,
                    "CylindricalConstraint" => 1,
                    _ => 2,
                },
                actuator: e("ActuatorType", 0),
                lin_resp: n("LinearResponsiveness", 45.0),
                lower: n("LowerLimit", 0.0),
                upper: n("UpperLimit", 5.0),
                motor_max_acc: n("MotorMaxAcceleration", inf),
                motor_max_force: n("MotorMaxForce", 0.0),
                restitution: n("Restitution", 0.0),
                servo_max_force: n("ServoMaxForce", 0.0),
                speed: n("Speed", 0.0),
                target: n("TargetPosition", 0.0),
                velocity: n("Velocity", 0.0),
                limits: on("LimitsEnabled"),
                ang: (class == "CylindricalConstraint").then(|| solver_joints::instance::CylAngular {
                    actuator: e("AngularActuatorType", 0),
                    resp: n("AngularResponsiveness", 45.0),
                    restitution: n("AngularRestitution", 0.0),
                    speed: n("AngularSpeed", 0.0),
                    velocity: n("AngularVelocity", 0.0),
                    lower: n("LowerAngle", -45.0),
                    upper: n("UpperAngle", 45.0),
                    motor_max_acc: n("MotorMaxAngularAcceleration", inf),
                    motor_max_torque: n("MotorMaxTorque", 0.0),
                    servo_max_torque: n("ServoMaxTorque", 0.0),
                    target: n("TargetAngle", 0.0),
                    inclination: n("InclinationAngle", 0.0),
                    limits: on("AngularLimitsEnabled"),
                }),
            },
            "UniversalConstraint" => SClass::Universal { max_angle: n("MaxAngle", 45.0), restitution: n("Restitution", 0.0), limits: on("LimitsEnabled") },
            "PlaneConstraint" | "Plane" => SClass::Plane,
            "RodConstraint" => SClass::Rod { length: n("Length", 5.0), limit0: n("LimitAngle0", 90.0), limit1: n("LimitAngle1", 90.0), limits: on("LimitsEnabled") },
            "RopeConstraint" => SClass::Rope {
                length: n("Length", 5.0),
                restitution: n("Restitution", 0.0),
                winch: on("WinchEnabled"),
                winch_force: n("WinchForce", 1000.0),
                winch_resp: n("WinchResponsiveness", 45.0),
                winch_speed: n("WinchSpeed", 2.0),
                winch_target: n("WinchTarget", 5.0),
            },
            "SpringConstraint" => SClass::Spring {
                damping: n("Damping", 0.0),
                free_length: n("FreeLength", 1.0),
                max_force: n("MaxForce", inf),
                max_length: n("MaxLength", 5.0),
                min_length: n("MinLength", 0.0),
                stiffness: n("Stiffness", 0.0),
                limits: on("LimitsEnabled"),
            },
            "TorsionSpringConstraint" => SClass::Torsion {
                damping: n("Damping", 0.01),
                max_angle: n("MaxAngle", 45.0),
                max_torque: n("MaxTorque", inf),
                restitution: n("Restitution", 0.0),
                stiffness: n("Stiffness", 100.0),
                limits: on("LimitsEnabled"),
            },
            "AlignPosition" => SClass::AlignPosition {
                one_attachment: one,
                position: v("Position"),
                magnitude_mode: e("ForceLimitMode", 0) == 0,
                relative_to: e("ForceRelativeTo", 2) as u8,
                max_force: n("MaxForce", 10000.0),
                max_axes_force: v("MaxAxesForce"),
                max_velocity: n("MaxVelocity", inf),
                responsiveness: n("Responsiveness", 10.0),
                at_com: on("ApplyAtCenterOfMass"),
                reaction: on("ReactionForceEnabled"),
                rigid: on("RigidityEnabled"),
            },
            "AlignOrientation" => {
                // OneAttachment's goal frame: PrimaryAxis / SecondaryAxis when set, else CFrame
                let target = match (vec3_of(doc.prop(r, "PrimaryAxis")), vec3_of(doc.prop(r, "SecondaryAxis"))) {
                    (Some(x), Some(y)) if x.length_squared() > 0.0 && y.length_squared() > 0.0 => {
                        let x = x.normalize();
                        let z = x.cross(y).normalize_or_zero();
                        Mat3::from_cols(x, z.cross(x), z)
                    }
                    _ => Mat3::from_quat(rot_prop(doc, r, "CFrame")),
                };
                let look_at = vec3_of(doc.prop(r, "LookAtPosition"))
                    .filter(|v| !v.is_nan())
                    .or_else(|| match doc.prop(r, "CFrame") {
                        Some(Variant::CFrame(cf)) => Some(Xform::from_cframe(&cf).pos).filter(|v| !v.is_nan()),
                        _ => None,
                    })
                    .unwrap_or(Vec3::ZERO);
                SClass::AlignOrientation {
                    one_attachment: one,
                    target,
                    look_at,
                    align_type: e("AlignType", 5),
                    primary_only: on("PrimaryAxisOnly"),
                    max_ang_vel: n("MaxAngularVelocity", inf),
                    max_torque: n("MaxTorque", 10000.0),
                    responsiveness: n("Responsiveness", 10.0),
                    reaction: on("ReactionTorqueEnabled"),
                    rigid: on("RigidityEnabled"),
                }
            }
            "AngularVelocity" => SClass::AngularVelocity { ang_vel: v("AngularVelocity"), max_torque: n("MaxTorque", 0.0), relative_to: e("RelativeTo", 2) as u8, reaction: on("ReactionTorqueEnabled") },
            "LinearVelocity" => SClass::LinearVelocity {
                mode: e("VelocityConstraintMode", 2),
                relative_to: e("RelativeTo", 2),
                force_limit_mode: e("ForceLimitMode", 0),
                limits: bool_prop(doc, r, "ForceLimitsEnabled", true),
                max_force: n("MaxForce", 1000.0),
                max_axes_force: vec3_of(doc.prop(r, "MaxAxesForce")).unwrap_or(Vec3::splat(1000.0)),
                vector_velocity: v("VectorVelocity"),
                line_direction: vec3_of(doc.prop(r, "LineDirection")).unwrap_or(Vec3::X),
                line_velocity: n("LineVelocity", 0.0),
                reaction: on("ReactionForceEnabled"),
                // [J3] Plane mode (wrapper): PlaneVelocity, MaxPlanarAxesForce (Vector2),
                // Primary / SecondaryTangentAxis
                plane_velocity: vec2_prop(doc, r, "PlaneVelocity").unwrap_or([0.0, 0.0]),
                max_planar_axes_force: vec2_prop(doc, r, "MaxPlanarAxesForce").unwrap_or([1000.0, 1000.0]),
                primary_tangent: vec3_of(doc.prop(r, "PrimaryTangentAxis")).unwrap_or(Vec3::X),
                secondary_tangent: vec3_of(doc.prop(r, "SecondaryTangentAxis")).unwrap_or(Vec3::Y),
            },
            "VectorForce" => SClass::VectorForce { force: v("Force"), relative_to: e("RelativeTo", 0) as u8, at_com: on("ApplyAtCenterOfMass") },
            "Torque" => SClass::Torque { torque: v("Torque"), relative_to: e("RelativeTo", 0) as u8 },
            "LineForce" => SClass::LineForce {
                magnitude: n("Magnitude", 0.0),
                max_force: n("MaxForce", 0.0),
                inverse_square: on("InverseSquareLaw"),
                at_com: on("ApplyAtCenterOfMass"),
                reaction: on("ReactionForceEnabled"),
            },
            // I.15 [J2]: the per-step update (vt slot 78) — BodyVelocity Studio (connector =
            // Velocity, = clampF(MaxForce)), BodyForce Studio (F = Force, world)
            "BodyVelocity" => SClass::BodyVelocity {
                velocity: vec3_of(doc.prop(r, "Velocity").or_else(|| doc.prop(r, "velocity"))).unwrap_or(Vec3::ZERO),
                max_force: vec3_of(doc.prop(r, "MaxForce").or_else(|| doc.prop(r, "maxForce"))).unwrap_or(Vec3::splat(4000.0)),
                p: n("P", 1250.0),
            },
            "BodyForce" => SClass::BodyForce {
                force: vec3_of(doc.prop(r, "Force").or_else(|| doc.prop(r, "force"))).unwrap_or(Vec3::ZERO),
            },
            // [J3] slot 78: BodyThrust Studio, BodyAngularVelocity Studio, BodyPosition Studio
            "BodyGyro" => SClass::BodyGyro {
                cframe: Mat3::from_quat(rot_prop_alias(doc, r, "CFrame", "cframe")),
                max_torque: vec3_of(doc.prop(r, "MaxTorque").or_else(|| doc.prop(r, "maxTorque"))).unwrap_or(Vec3::new(400000.0, 400000.0, 400000.0)),
                p: n("P", 3000.0),
                d: n("D", 500.0),
            },
            "BodyThrust" => SClass::BodyThrust {
                force: vec3_of(doc.prop(r, "Force").or_else(|| doc.prop(r, "force"))).unwrap_or(Vec3::ZERO),
                location: vec3_of(doc.prop(r, "Location").or_else(|| doc.prop(r, "location"))).unwrap_or(Vec3::ZERO),
            },
            "BodyAngularVelocity" => SClass::BodyAngularVelocity {
                ang_vel: vec3_of(doc.prop(r, "AngularVelocity").or_else(|| doc.prop(r, "angularvelocity"))).unwrap_or(Vec3::new(0.0, 2.0, 0.0)),
                max_torque: vec3_of(doc.prop(r, "MaxTorque").or_else(|| doc.prop(r, "maxTorque"))).unwrap_or(Vec3::new(4000.0, 4000.0, 4000.0)),
                p: n("P", 1250.0),
            },
            "BodyPosition" => SClass::BodyPosition {
                position: vec3_of(doc.prop(r, "Position").or_else(|| doc.prop(r, "position"))).unwrap_or(Vec3::new(0.0, 50.0, 0.0)),
                max_force: vec3_of(doc.prop(r, "MaxForce").or_else(|| doc.prop(r, "maxForce"))).unwrap_or(Vec3::new(4000.0, 4000.0, 4000.0)),
                p: n("P", 10000.0),
                d: n("D", 1250.0),
            },
            "RocketPropulsion" => SClass::RocketPropulsion {
                target_offset: v("TargetOffset"),
                target_radius: n("TargetRadius", 4.0).max(0.0),
                cartoon_factor: n("CartoonFactor", 0.7),
                max_speed: n("MaxSpeed", 30.0),
                max_thrust: n("MaxThrust", 4000.0).abs(),
                max_torque: vec3_of(doc.prop(r, "MaxTorque"))
                    .filter(|v| !v.is_nan())
                    .unwrap_or(Vec3::new(400000.0, 400000.0, 0.0))
                    .abs(),
                turn_p: n("TurnP", 3000.0),
                turn_d: n("TurnD", 500.0),
                firing: matches!(live::rocket(r), Some(None)),
            },
            "AnimationConstraint" => {
                if on("IsKinematic") {
                    off = true;
                }
                let tf = match doc.prop(r, "Transform") {
                    Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf),
                    _ => Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY },
                };
                SClass::AnimationConstraint {
                    transform_pos: tf.pos,
                    transform_rot: tf.rot,
                    linear_strength: n("LinearStrength", 1.0).max(0.0),
                    linear_damping: n("LinearDamping", 1.0).max(0.0),
                    max_force: n("MaxForce", 10000.0).abs(),
                    angular_strength: n("AngularStrength", 1.0).max(0.0),
                    angular_damping: n("AngularDamping", 1.0).max(0.0),
                    max_torque: n("MaxTorque", 10000.0).abs(),
                }
            }
            "Rotate" => match self.vehicle_drives.get(&r).copied() {
                Some((target_ang_vel, max_torque)) => SClass::Rotate { driven: true, target_ang_vel, max_torque },
                None => SClass::Rotate { driven: false, target_ang_vel: 0.0, max_torque: 0.0 },
            },
            "RotateV" => {
                let p0 = ref_prop(doc, r, "Part0");
                let p1 = ref_prop(doc, r, "Part1");
                let c0_rot = match doc.prop(r, "C0") {
                    Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf).rot,
                    _ => Mat3::IDENTITY,
                };
                let c1_rot = match doc.prop(r, "C1") {
                    Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf).rot,
                    _ => Mat3::IDENTITY,
                };
                let t = self.steps as f32 / step_rate().0;
                let input = p0.map_or(0.0, |p| surface_input(doc, p, c0_rot.z_axis, t));
                let mass_of = |p: Ref| {
                    self.body_of(p)
                        .and_then(|b| self.world.bodies.get(b))
                        .map(|b| b.mass())
                        .unwrap_or_else(|| part_mass(doc, p).mass)
                };
                let (m0, m1) = (p0.map_or(0.0, mass_of), p1.map_or(0.0, mass_of));
                let (r0, r1) = (
                    p0.map_or(1.0, |p| face_perp_radius(doc, p, c0_rot.z_axis)),
                    p1.map_or(1.0, |p| face_perp_radius(doc, p, c1_rot.z_axis)),
                );
                // RotateV::step (Studio): targetAngVel = input * (-31.0),
                // maxTorque = (|input| * 10 + 1) * min(m0, m1) * (min(r0, r1) / 0.1)^2
                // (verified against P5 oracle: 5b_RotateV_Manual holds 2197 N·m, 5b_RotateV_Surface hits 54.46 rad/s tick 1).
                let min_r = r0.min(r1);
                let scaled_r = min_r / 0.1;
                let max_torque = (input.abs() * 10.0 + 1.0) * m0.min(m1) * (scaled_r * scaled_r);
                SClass::RotateV {
                    target_ang_vel: input * (-31.0),
                    max_torque,
                }
            }
            "RotateP" => {
                let p0 = ref_prop(doc, r, "Part0");
                let c0_rot = match doc.prop(r, "C0") {
                    Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf).rot,
                    _ => Mat3::IDENTITY,
                };
                let t = self.steps as f32 / step_rate().0;
                let input = p0.map_or(0.0, |p| surface_input(doc, p, c0_rot.z_axis, t));
                let base_angle = n("BaseAngle", 0.0);
                SClass::RotateP {
                    target_angle: base_angle + input,
                }
            }
            _ => return None,
        };
        Some((class, off))
    }

    /// Computes `VehicleSeat` wheel motor targets `(target_ang_vel, max_torque)` for
    /// legacy `Rotate` hinges connecting a `VehicleSeat`'s chassis assembly to dynamic
    /// wheels. Marks joints that changed or are actively driven in `wake_joints`.
    fn compute_vehicle_drives(
        &mut self,
        doc: &Document,
        ws: Ref,
        refs: &[Ref],
        wake_joints: &mut HashSet<Ref>,
    ) {
        let prev = std::mem::take(&mut self.vehicle_drives);
        self.vehicle_yaw.clear();
        if self.vehicle_seats.is_empty() {
            return;
        }
        // Prune removed / out-of-workspace seats and collect active seat parameters by chassis body.
        struct SeatDrive {
            pos: Vec3,
            right: Vec3,
            up: Vec3,
            throttle: f32,
            steer: f32,
            max_speed: f32,
            torque: f32,
            turn_speed: f32,
            chassis_mass: f32,
        }
        let mut seats_by_body: HashMap<rp::RigidBodyHandle, SeatDrive> = HashMap::default();
        self.vehicle_seats.retain(|&s| {
            doc.class_of(s).is_some_and(|c| c == "VehicleSeat") && doc.is_ancestor(ws, s)
        });
        for &seat in &self.vehicle_seats {
            if bool_prop(doc, seat, "Disabled", false) {
                continue;
            }
            let Some(seat_body) = self.body_of(seat) else { continue };
            let Some(rb) = self.world.bodies.get(seat_body) else { continue };
            if !rb.is_dynamic() {
                continue;
            }
            let Some(seat_xf) = self.part_xform(doc, seat) else { continue };
            let f_or_i = |f_name: &str, i_name: &str| -> f32 {
                let fv = num(doc, seat, f_name, f32::NAN);
                if fv.is_finite() {
                    fv.clamp(-1.0, 1.0)
                } else {
                    num(doc, seat, i_name, 0.0).clamp(-1.0, 1.0)
                }
            };
            let throttle = f_or_i("ThrottleFloat", "Throttle");
            let steer = f_or_i("SteerFloat", "Steer");
            let max_speed = num(doc, seat, "MaxSpeed", 25.0).max(0.0);
            let torque = num(doc, seat, "Torque", 10.0).max(0.0);
            let turn_speed = num(doc, seat, "TurnSpeed", 1.0).max(0.0);
            seats_by_body.insert(
                seat_body,
                SeatDrive {
                    pos: seat_xf.pos,
                    right: seat_xf.rot.x_axis,
                    up: seat_xf.rot.y_axis,
                    throttle,
                    steer,
                    max_speed,
                    torque,
                    turn_speed,
                    chassis_mass: rb.mass(),
                },
            );
        }
        if seats_by_body.is_empty() {
            return;
        }
        let mut driven_chassis: HashMap<rp::RigidBodyHandle, Vec<rp::RigidBodyHandle>> = HashMap::default();
        for &r in refs {
            if doc.class_of(r).as_deref() != Some("Rotate") {
                continue;
            }
            let (Some(p0), Some(p1)) = (ref_prop(doc, r, "Part0"), ref_prop(doc, r, "Part1")) else {
                continue;
            };
            let c0_rot = match doc.prop(r, "C0") {
                Some(Variant::CFrame(cf)) => Xform::from_cframe(&cf).rot,
                _ => Mat3::IDENTITY,
            };
            let axis_local_on_p0 = -c0_rot.z_axis;
            let p0 = self.hums.desc_remap.get(&p0).copied().unwrap_or(p0);
            let p1 = self.hums.desc_remap.get(&p1).copied().unwrap_or(p1);
            let (b0, b1) = (self.body_of(p0), self.body_of(p1));
            let (Some(b0), Some(b1)) = (b0, b1) else { continue };
            if b0 == b1 {
                continue;
            }
            // Identify which side is the VehicleSeat chassis and which side is the wheel.
            let (seat_body, seat_drive, wheel_part, wheel_body, chassis_is_a) = if let Some(sd) = seats_by_body.get(&b0) {
                (b0, sd, p1, b1, true)
            } else if let Some(sd) = seats_by_body.get(&b1) {
                (b1, sd, p0, b0, false)
            } else {
                continue;
            };
            let Some(wheel_rb) = self.world.bodies.get(wheel_body) else { continue };
            if !wheel_rb.is_dynamic() {
                continue;
            }
            let Some(p0_xf) = self.part_xform(doc, p0) else { continue };
            let Some(wheel_xf) = self.part_xform(doc, wheel_part) else { continue };
            let axis_w = (p0_xf.rot * axis_local_on_p0).normalize_or_zero();
            if axis_w == Vec3::ZERO {
                continue;
            }
            // Only drive wheels whose hinge axis is roughly lateral (aligned with seat right/left).
            let lat_align = (-seat_drive.right).dot(axis_w);
            if lat_align.abs() < 0.35 {
                continue;
            }
            driven_chassis.entry(seat_body).or_default().push(wheel_body);
            let wheel_axis_local = wheel_xf.rot.transpose() * axis_w;
            let wheel_radius = (face_perp_radius(doc, wheel_part, wheel_axis_local) * 0.5).max(0.25);
            let lateral = (wheel_xf.pos - seat_drive.pos).dot(seat_drive.right);
            let side_sign = if lateral >= 0.0 { 1.0 } else { -1.0 };
            let turn_lin = seat_drive.steer
                * seat_drive.turn_speed
                * seat_drive.max_speed.max(12.0)
                * 0.45
                * side_sign;
            let v_forward = seat_drive.throttle * seat_drive.max_speed - turn_lin;
            let active_input = seat_drive.throttle.abs() > 1e-3 || seat_drive.steer.abs() > 1e-3;
            let omega_mag = v_forward / wheel_radius;
            let dir_sign = if lat_align >= 0.0 { 1.0 } else { -1.0 };
            let target_ang_vel = if chassis_is_a {
                omega_mag * dir_sign
            } else {
                -omega_mag * dir_sign
            };
            let base_torque = seat_drive.torque
                * (seat_drive.chassis_mass + wheel_rb.mass()).max(1.0)
                * wheel_radius.max(1.0)
                * 1.5;
            let max_torque = if active_input {
                base_torque
            } else {
                // Gentle braking when neutral; target == 0 lets parked vehicles sleep.
                base_torque * 0.2
            };
            self.vehicle_drives.insert(r, (target_ang_vel, max_torque));
            let changed = prev
                .get(&r)
                .is_none_or(|&(pt, pq)| (pt - target_ang_vel).abs() > 1e-3 || (pq - max_torque).abs() > 1e-2);
            if active_input || changed {
                wake_joints.insert(r);
            }
        }
        for (seat_body, wheels) in driven_chassis {
            let Some(sd) = seats_by_body.get(&seat_body) else { continue };
            if sd.steer.abs() > 1e-3 && sd.turn_speed > 1e-3 && sd.torque > 1e-3 {
                // Roblox VehicleSeat Steer: A = -1 (turn left = +up), D = +1 (turn right = -up).
                let target_yaw = -sd.steer * sd.turn_speed * 1.4;
                let max_accel = (sd.torque * 1.5).clamp(8.0, 30.0);
                self.vehicle_yaw.push((seat_body, sd.up.normalize_or(Vec3::Y), target_yaw, max_accel, wheels));
            }
        }
    }

    /// Applies coherent rigid-assembly yaw steering to a `VehicleSeat` chassis and
    /// its driven `Rotate` wheels so 4-wheel parallel-axle hinge cars steer crisply
    /// on A/D without fighting their own wheel hinge constraints.
    pub(super) fn apply_vehicle_steering(&mut self, dt: f32) {
        if self.vehicle_yaw.is_empty() || dt <= 0.0 {
            return;
        }
        for i in 0..self.vehicle_yaw.len() {
            let (handle, up, target_yaw, max_accel) = {
                let e = &self.vehicle_yaw[i];
                (e.0, e.1, e.2, e.3)
            };
            let (chassis_pos, step) = {
                let Some(rb) = self.world.bodies.get_mut(handle) else { continue };
                if !rb.is_dynamic() {
                    continue;
                }
                let w = rb.angvel();
                let cur_yaw = w.x * up.x + w.y * up.y + w.z * up.z;
                let step = (target_yaw - cur_yaw).clamp(-max_accel * dt, max_accel * dt);
                let next = rp::Vec3::new(w.x + up.x * step, w.y + up.y * step, w.z + up.z * step);
                rb.set_angvel(next, true);
                let p = rb.translation();
                (Vec3::new(p.x, p.y, p.z), step)
            };
            if step.abs() < 1e-6 {
                continue;
            }
            let d_omega = up * step;
            let wheels_len = self.vehicle_yaw[i].4.len();
            for j in 0..wheels_len {
                let wh = self.vehicle_yaw[i].4[j];
                let Some(wrb) = self.world.bodies.get_mut(wh) else { continue };
                if !wrb.is_dynamic() {
                    continue;
                }
                let wp = wrb.translation();
                let rel = Vec3::new(wp.x, wp.y, wp.z) - chassis_pos;
                let dv = d_omega.cross(rel);
                let lv = wrb.linvel();
                wrb.set_linvel(rp::Vec3::new(lv.x + dv.x, lv.y + dv.y, lv.z + dv.z), true);
                let av = wrb.angvel();
                wrb.set_angvel(rp::Vec3::new(av.x + d_omega.x, av.y + d_omega.y, av.z + d_omega.z), true);
            }
        }
    }

    /// A part + local CFrame end (for Part0/Part1 legacy joints and RocketPropulsion Target).
    fn part_frame_end(&self, doc: &Document, part_d: Ref, local_cf: Xform) -> Option<solver_joints::End> {
        let part_doc = xform_of(doc, part_d)?;
        let part = self.hums.desc_remap.get(&part_d).copied().unwrap_or(part_d);
        let local = pose(&local_cf);
        let world = pose(&self.part_xform(doc, part).unwrap_or(part_doc)) * local;
        let e = match self.parts.get(&part) {
            Some(pb) if pb.asm.is_some() => End {
                body: self.body_of(part),
                frame: pb.local * local,
                world,
            },
            _ if self.studio.is_some() && self.humanoid_body_of(part).is_some() => {
                let hb = self.humanoid_body_of(part)?;
                let bp = *self.world.bodies.get(hb)?.position();
                End { body: Some(hb), frame: bp.inverse() * world, world }
            }
            _ => End { body: None, frame: world, world },
        };
        let mut s = studio_end(&e);
        s.mass = self
            .body_of(part)
            .and_then(|b| self.world.bodies.get(b))
            .map(|b| b.mass())
            .unwrap_or_else(|| part_mass(doc, part).mass);
        Some(s)
    }
}

/// Face of a part aligned with `dir` in part space -> (SurfaceInput, ParamA, ParamB, axis index).
fn closest_face(dir: Vec3) -> (&'static str, &'static str, &'static str, usize) {
    let (ax, ay, az) = (dir.x.abs(), dir.y.abs(), dir.z.abs());
    if ax >= ay && ax >= az {
        if dir.x >= 0.0 {
            ("RightSurfaceInput", "RightParamA", "RightParamB", 0)
        } else {
            ("LeftSurfaceInput", "LeftParamA", "LeftParamB", 0)
        }
    } else if ay >= az {
        if dir.y >= 0.0 {
            ("TopSurfaceInput", "TopParamA", "TopParamB", 1)
        } else {
            ("BottomSurfaceInput", "BottomParamA", "BottomParamB", 1)
        }
    } else if dir.z >= 0.0 {
        ("BackSurfaceInput", "BackParamA", "BackParamB", 2)
    } else {
        ("FrontSurfaceInput", "FrontParamA", "FrontParamB", 2)
    }
}

/// Surface input read from `part0`'s face aligned with `c0_z` (`Constant`=12 -> paramB, `Sin`=13 -> sin(paramB * t) * paramA).
fn surface_input(doc: &Document, part0: Ref, c0_z: Vec3, time: f32) -> f32 {
    let (inp_k, a_k, b_k, _) = closest_face(c0_z);
    let input_type = enum_u32(doc.prop(part0, inp_k)).unwrap_or(0);
    let param_a = num(doc, part0, a_k, -0.5);
    let param_b = num(doc, part0, b_k, 0.5);
    match input_type {
        12 => param_b,
        13 => (param_b * time).sin() * param_a,
        _ => 0.0,
    }
}

/// Max of the two face-perpendicular dimensions of `part` (min 1.0) for `RotateV::step`.
fn face_perp_radius(doc: &Document, part: Ref, dir: Vec3) -> f32 {
    let (_, _, _, axis) = closest_face(dir);
    let s = part_size(doc, part).unwrap_or(Vec3::ONE);
    let r = match axis {
        0 => s.y.max(s.z),
        1 => s.x.max(s.z),
        _ => s.x.max(s.y),
    };
    r.max(1.0)
}

impl Physics {
    /// The Attachment's CFrame (part space, f32 rows) when its parent is a part whose
    /// pose in its body is the identity; `None` otherwise.
    /// The f32 CFrame of an attachment's part, from the document (row-major orientation).
    fn part_frame_f32(&self, doc: &Document, att: Ref) -> Option<(Mat3, Vec3)> {
        let part = doc.dom.get_by_ref(att)?.parent();
        let Variant::CFrame(cf) = doc.prop(part, "CFrame")? else { return None };
        let m = cf.orientation;
        let rot = Mat3::from_cols(Vec3::new(m.x.x, m.y.x, m.z.x), Vec3::new(m.x.y, m.y.y, m.z.y), Vec3::new(m.x.z, m.y.z, m.z.z));
        Some((rot, Vec3::new(cf.position.x, cf.position.y, cf.position.z)))
    }

    fn attachment_frame_f32(&self, doc: &Document, att: Ref) -> Option<(Mat3, Vec3)> {
        let part = doc.dom.get_by_ref(att)?.parent();
        if !doc::is_a(&doc.dom.get_by_ref(part)?.class, "BasePart") {
            return None;
        }
        let pb = self.parts.get(&part)?;
        if pb.local.translation != rp::Pose::IDENTITY.translation || pb.local.rotation != rp::Pose::IDENTITY.rotation {
            return None;
        }
        let Variant::CFrame(cf) = doc.prop(att, "CFrame")? else { return None };
        let m = cf.orientation;
        let rot = Mat3::from_cols(Vec3::new(m.x.x, m.y.x, m.z.x), Vec3::new(m.x.y, m.y.y, m.z.y), Vec3::new(m.x.z, m.y.z, m.z.z));
        Some((rot, Vec3::new(cf.position.x, cf.position.y, cf.position.z)))
    }
}

fn vec2_prop(doc: &Document, r: Ref, name: &str) -> Option<[f32; 2]> {
    match doc.prop(r, name)? {
        Variant::Vector2(v) => Some([v.x, v.y]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::types::{CFrame, Vector3};
    use rbx_dom_weak::InstanceBuilder;

    fn part(name: &str, pos: Vec3, anchored: bool) -> InstanceBuilder {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("Anchored", anchored)
            .with_property("Size", Vector3::new(1.0, 1.0, 1.0))
            .with_property("CFrame", CFrame::new(Vector3::new(pos.x, pos.y, pos.z), CFrame::identity().orientation))
    }

    /// The pendulum fixture: an anchored pivot at (0,300,0), a
    /// 1-stud bob at (0,300,5) whose attachment sits on the pivot.
    fn pendulum(class: &str, props: &[(&str, Variant)]) -> (Document, Ref) {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let top = doc.dom.insert(ws, part("Top", Vec3::new(0.0, 300.0, 0.0), true));
        let bob = doc.dom.insert(ws, part("Bob", Vec3::new(0.0, 300.0, 5.0), false));
        let a0 = doc.dom.insert(top, InstanceBuilder::new("Attachment"));
        let a1 = doc.dom.insert(bob, InstanceBuilder::new("Attachment").with_property(
            "CFrame",
            CFrame::new(Vector3::new(0.0, 0.0, -5.0), CFrame::identity().orientation),
        ));
        let mut b = InstanceBuilder::new(class)
            .with_property("Attachment0", a0)
            .with_property("Attachment1", a1);
        for (k, v) in props {
            b = b.with_property(*k, v.clone());
        }
        doc.dom.insert(top, b);
        (doc, bob)
    }

    fn run(doc: &mut Document, steps: usize) -> Vec<Vec3> {
        let mut p = Physics::new(doc);
        let mut out = Vec::new();
        for _ in 0..steps {
            p.sync(doc);
            p.step(doc, 1.0 / 60.0);
            out.push(Vec3::ZERO);
        }
        out
    }

    fn pos(doc: &Document, r: Ref) -> Vec3 {
        xform_of(doc, r).unwrap().pos
    }

    /// Studio (an offline Studio's client, 2026-11-09): the hinge bob swings in the YZ
    /// plane about the pivot and never falls away (y ≥ 295, |z| ≤ 5).
    #[test]
    fn hinge_and_ball_socket_pendulums_swing_about_the_pivot() {
        for class in ["HingeConstraint", "BallSocketConstraint"] {
            let (mut doc, bob) = pendulum(class, &[]);
            let mut p = Physics::new(&mut doc);
            let mut low: f32 = 300.0;
            let mut bottom_at = None;
            for i in 0..120 {
                p.sync(&mut doc);
                p.step(&mut doc, 1.0 / 60.0);
                let b = pos(&doc, bob);
                if bottom_at.is_none() && b.z <= 0.0 {
                    bottom_at = Some((i + 1) as f32 / 60.0);
                }
                low = low.min(b.y);
                let r = (b - Vec3::new(0.0, 300.0, 0.0)).length();
                assert!((r - 5.0).abs() < 0.3, "{class}: bob left the pivot: {b:?}");
                if class == "HingeConstraint" {
                    assert!(b.x.abs() < 0.05, "hinge swings in its plane: {b:?}");
                }
            }
            assert!(low < 295.5, "{class} swung down: {low}");
            // A quarter of a 90° swing: T/4 = 1.18·2π√(L/g)/4 ≈ 0.30 s.
            let t = bottom_at.expect("reached the bottom");
            assert!((0.25..=0.36).contains(&t), "{class}: bottom at {t} s");
        }
    }

    #[test]
    fn prismatic_slides_only_along_its_axis_within_limits() {
        // Axis X along world Y (attachments turned): the bob drops to the limit.
        let rot = CFrame::new(Vector3::new(0.0, 0.0, 0.0), rbx_dom_weak::types::Matrix3::new(
            Vector3::new(0.0, 1.0, 0.0), Vector3::new(-1.0, 0.0, 0.0), Vector3::new(0.0, 0.0, 1.0)));
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let top = doc.dom.insert(ws, part("Top", Vec3::new(0.0, 300.0, 0.0), true));
        let bob = doc.dom.insert(ws, part("Bob", Vec3::new(0.0, 300.0, 0.0), false).with_property("CanCollide", false));
        let a0 = doc.dom.insert(top, InstanceBuilder::new("Attachment").with_property("CFrame", rot));
        let a1 = doc.dom.insert(bob, InstanceBuilder::new("Attachment").with_property("CFrame", rot));
        doc.dom.insert(top, InstanceBuilder::new("PrismaticConstraint")
            .with_property("Attachment0", a0).with_property("Attachment1", a1)
            .with_property("LimitsEnabled", true)
            .with_property("LowerLimit", 0.0f32).with_property("UpperLimit", 4.0f32));
        let _ = run(&mut doc, 120);
        let b = pos(&doc, bob);
        assert!(b.x.abs() < 0.05 && b.z.abs() < 0.05, "stays on the axis: {b:?}");
        assert!((b.y - 296.0).abs() < 0.2, "rests on the 4-stud limit: {b:?}");
    }

    #[test]
    fn keeps_contact_masks_and_reactivates_rebound_rig_joints() {
        check_rig_joints(false);
        check_rig_joints(true);
    }

    fn check_rig_joints(prediction: bool) {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let model = doc.dom.insert(ws, InstanceBuilder::new("Model"));
        doc.dom.insert(model, InstanceBuilder::new("Humanoid"));
        let root = doc.dom.insert(model, part("HumanoidRootPart", Vec3::Y * 20.0, false));
        let head = doc.dom.insert(model, part("Head", Vec3::Y * 22.0, false));
        let other = doc.dom.insert(ws, part("Other", Vec3::Y * 25.0, true));
        let a = doc.dom.insert(root, InstanceBuilder::new("Attachment"));
        let b = doc.dom.insert(head, InstanceBuilder::new("Attachment"));
        let ext = doc.dom.insert(other, InstanceBuilder::new("Attachment"));
        let joints = ["BallSocketConstraint", "AnimationConstraint"].map(|class| {
            doc.dom.insert(root, InstanceBuilder::new(class).with_property("Attachment0", a)
                .with_property("Attachment1", b).with_property("IsKinematic", false))
        });
        let groups = roblox_editor_core::collision_groups::shared_from_place(&doc);
        let mut p = if prediction {
            Physics::new_prediction(&mut doc, ws, groups, HashSet::default())
        } else {
            Physics::new(&mut doc)
        };
        if !prediction {
            p.preview_partition(false, None, |_| false);
        }
        p.skip.extend([root, head]);
        p.refresh(vec![root, head]);
        p.sync(&mut doc);
        let parts = [root, head].map(|r| (r, xform_of(&doc, r).unwrap()));
        p.add_humanoid(&doc, model, root, &parts);
        let mut check = |doc: &mut Document, active: bool| {
            let marks = p.journal.take_joints(doc);
            p.joint_reads.forget(&marks);
            p.apply_joints(doc);
            p.studio_constraints(doc, marks);
            let cache = p.sj_cache.as_ref().unwrap();
            for r in joints {
                let i = cache.refs.iter().position(|&v| v == r).unwrap();
                assert_eq!(cache.descs[i].as_ref().is_some_and(|d| d.in_world), active);
                if !active {
                    assert!(cache.descs[i].is_none());
                }
                if r == joints[0] {
                    assert!(cache.no_collide_pairs[i].is_some());
                }
            }
        };
        check(&mut doc, false);
        doc.set_prop_live(head, "CFrame".into(), CFrame::new(Vector3::new(0.0, 22.1, 0.0), CFrame::identity().orientation).into());
        check(&mut doc, false);
        for endpoint in [ext, b] {
            for joint in joints {
                doc.set_prop_live(joint, "Attachment1".into(), Variant::Ref(endpoint));
            }
            check(&mut doc, endpoint == ext);
        }
    }

    /// What is kept of the constraints while bodies come and go is what reading
    /// them all from nothing gives, after each of many edits.
    #[test]
    fn constraints_kept_over_bodies_that_come_and_go_equal_a_fresh_reading() {
        const CLASSES: [&str; 9] = [
            "HingeConstraint", "BallSocketConstraint", "AnimationConstraint", "SpringConstraint", "AlignPosition",
            "RopeConstraint", "LinearVelocity", "Rotate", "UniversalConstraint",
        ];
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let away = doc.find_child(doc.dom.root_ref(), "ReplicatedStorage").unwrap();
        let mut seed = 11u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize % n
        };
        let cf = |x: f32| CFrame::new(Vector3::new(x, 0.5 * x, 0.0), CFrame::identity().orientation);
        // A character whose limbs share a body, and loose parts.
        let model = doc.dom.insert(ws, InstanceBuilder::new("Model"));
        doc.dom.insert(model, InstanceBuilder::new("Humanoid"));
        let limbs = [("HumanoidRootPart", 20.0), ("Head", 22.0)].map(|(n, y)| doc.dom.insert(model, part(n, Vec3::Y * y, false)));
        let mut parts = limbs.to_vec();
        parts.extend((0..14).map(|i| doc.dom.insert(ws, part("P", Vec3::X * (10 * i) as f32, i % 5 == 0))));
        let mut ends: Vec<Ref> = parts.iter().map(|&p| doc.dom.insert(p, InstanceBuilder::new("Attachment"))).collect();
        let mut p = Physics::new(&mut doc);
        p.preview_partition(false, None, |_| false);
        p.skip.extend(limbs);
        p.refresh(limbs.to_vec());
        p.sync(&mut doc);
        let posed = limbs.map(|r| (r, xform_of(&doc, r).unwrap()));
        p.add_humanoid(&doc, model, limbs[0], &posed);
        let add = |doc: &mut Document, class: &str, (part0, end0): (Ref, Ref), (part1, end1): (Ref, Ref)| {
            let j = InstanceBuilder::new(class)
                .with_property("Attachment0", end0)
                .with_property("Attachment1", end1)
                .with_property("Part0", part0)
                .with_property("Part1", part1);
            let j = doc.dom.insert(part0, j);
            doc.mark_tree(j);
            j
        };
        let shift = |doc: &mut Document, r: Ref, to: Ref| {
            doc.dom.transfer_within(r, to);
            doc.mark_tree(r);
        };
        let mut joints: Vec<Ref> = ["AnimationConstraint", "BallSocketConstraint"]
            .map(|c| add(&mut doc, c, (parts[0], ends[0]), (parts[1], ends[1])))
            .to_vec();
        let state = |p: &Physics| {
            let c = p.sj_cache.as_ref().unwrap();
            // (their order stays while no constraint comes or goes)
            let mut all: Vec<String> = (0..c.refs.len())
                .map(|i| {
                    let (live, rigid) = (c.volatile.contains(&i), c.rigid[i]);
                    format!("{:?} {live} {rigid} {:?} {:?}", c.refs[i], c.no_collide_pairs[i], c.descs[i])
                })
                .collect();
            all.sort();
            all
        };
        let (mut carried, mut bodies) = (0, 0);
        for step in 0..700 {
            for _ in 0..1 + next(2) {
                let (a, b) = (next(parts.len()), next(parts.len()));
                match next(17) {
                    0 | 1 => joints.push(add(&mut doc, CLASSES[next(CLASSES.len())], (parts[a], ends[a]), (parts[b], ends[b]))),
                    2 if joints.len() > 12 => {
                        let j = joints.swap_remove(next(joints.len()));
                        doc.mark_tree(j);
                        doc.dom.destroy(j);
                    }
                    3 => {
                        let on = next(3) != 0;
                        doc.set_prop_live(joints[next(joints.len())], "Enabled".into(), on.into());
                    }
                    4 => doc.set_prop_live(joints[next(joints.len())], "Attachment1".into(), Variant::Ref(ends[b])),
                    5 => doc.set_prop_live(joints[next(joints.len())], "Part0".into(), Variant::Ref(parts[a])),
                    6 => doc.set_prop_live(joints[next(joints.len())], "Transform".into(), cf(next(9) as f32).into()),
                    7 => doc.set_prop_live(ends[a], "CFrame".into(), cf(next(5) as f32).into()),
                    // Bodies made and dropped: every description is read again.
                    8 | 9 if a > 1 => {
                        let to = if doc.is_ancestor(ws, parts[a]) && next(2) == 0 { away } else { ws };
                        shift(&mut doc, parts[a], to);
                    }
                    10 if a > 1 => {
                        let on = next(2) == 0;
                        doc.set_prop_live(parts[a], "Anchored".into(), on.into());
                    }
                    // An end moves to another part.
                    11 if a > 1 => shift(&mut doc, ends[a], parts[b]),
                    // A body goes for good, and what is in it and names it.
                    12 if a > 1 => {
                        let named = joints.iter().copied().find(|&j| ref_prop(&doc, j, "Part1") == Some(parts[a]));
                        for r in named.into_iter().chain([parts[a]]) {
                            doc.mark_tree(r);
                            doc.dom.destroy(r);
                        }
                        parts[a] = doc.dom.insert(ws, part("P", Vec3::X * (10 * a) as f32, false));
                        ends[a] = doc.dom.insert(parts[a], InstanceBuilder::new("Attachment"));
                        doc.mark_tree(parts[a]);
                        for e in 0..ends.len() {
                            if !doc.exists(ends[e]) {
                                ends[e] = doc.dom.insert(parts[e], InstanceBuilder::new("Attachment"));
                                doc.mark_tree(ends[e]);
                            }
                        }
                        joints.retain(|&j| doc.exists(j));
                    }
                    // A body, or a constraint, leaves and is back in the same step.
                    13 if a > 1 && doc.is_ancestor(ws, parts[a]) => {
                        shift(&mut doc, parts[a], away);
                        shift(&mut doc, parts[a], ws);
                    }
                    14 => {
                        let j = joints[next(joints.len())];
                        let home = doc.dom.get_by_ref(j).unwrap().parent();
                        shift(&mut doc, j, away);
                        doc.set_prop_live(j, "Attachment0".into(), Variant::Ref(ends[b]));
                        shift(&mut doc, j, home);
                    }
                    // A constraint's own property, together with a body's coming or going.
                    15 | 16 if a > 1 => {
                        let j = joints[next(joints.len())];
                        doc.set_prop_live(j, "LimitsEnabled".into(), (next(2) == 0).into());
                        doc.set_prop_live(j, "Restitution".into(), Variant::Float32(next(4) as f32 * 0.25));
                        let to = if doc.is_ancestor(ws, parts[a]) { away } else { ws };
                        shift(&mut doc, parts[a], to);
                    }
                    _ => {}
                }
            }
            p.sync(&mut doc);
            let marks = p.journal.take_joints(&mut doc);
            p.joint_reads.forget(&marks);
            p.apply_joints(&mut doc);
            let before = p.dyn_version;
            p.studio_constraints(&doc, marks);
            let found = state(&p);
            let kept = p.sj_cache.take();
            assert!(kept.iter().flat_map(|c| &c.refs).all(|&r| doc.exists(r)), "step {step}: kept of one that is gone");
            assert!(kept.iter().all(|c| c.kept.len() == c.refs.len() && c.ends.len() == c.refs.len()), "step {step}");
            carried += kept.iter().flat_map(|c| &c.kept).flatten().count();
            bodies = bodies.max(before);
            p.studio_constraints(&doc, doc::Marks::All);
            assert_eq!(found, state(&p), "step {step}");
            p.sj_cache = kept;
        }
        assert!(carried > 5000 && bodies > 50, "{carried} kept, {bodies} changes of bodies");
    }

    /// A body's place in the set is given again in the step that frees it: the
    /// constraint of the one that left is read with the new body, not the old handle.
    #[test]
    fn a_body_in_the_place_of_one_that_left_makes_a_new_description() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let put = |doc: &mut Document, x: f32| {
            let p = doc.dom.insert(ws, part("P", Vec3::X * x, false));
            doc.mark_tree(p);
            p
        };
        let [a, mut b, c] = [0.0, 5.0, 10.0].map(|x| put(&mut doc, x));
        let [on_a, on_b, on_c] = [a, b, c].map(|p| doc.dom.insert(p, InstanceBuilder::new("Attachment")));
        for (a0, a1) in [(on_a, on_b), (on_a, on_c)] {
            let ball = InstanceBuilder::new("BallSocketConstraint").with_property("Attachment0", a0).with_property("Attachment1", a1);
            doc.dom.insert(ws, ball);
        }
        let mut p = Physics::new(&mut doc);
        let look = |p: &mut Physics, doc: &mut Document| -> Vec<[Option<rp::RigidBodyHandle>; 2]> {
            p.sync(doc);
            let marks = p.journal.take_joints(doc);
            p.apply_joints(doc);
            p.studio_constraints(doc, marks);
            let c = p.sj_cache.as_ref().unwrap();
            let bodies = c.descs.iter().map(|d| d.as_ref().map_or([None; 2], |d| [d.a.body, d.b.body])).collect();
            let found = format!("{:?} {:?}", c.descs, c.no_collide_pairs);
            p.studio_constraints(doc, doc::Marks::All);
            let c = p.sj_cache.as_ref().unwrap();
            assert_eq!(found, format!("{:?} {:?}", c.descs, c.no_collide_pairs));
            bodies
        };
        let mut before = look(&mut p, &mut doc);
        assert_eq!(before, [[p.body_of(a), p.body_of(b)], [p.body_of(a), p.body_of(c)]]);
        let mut again = 0;
        for x in 3..9 {
            let old = p.body_of(b).unwrap();
            // (the attachment goes over to the part that takes the place)
            let new = put(&mut doc, 5.0 * x as f32);
            doc.dom.transfer_within(on_b, new);
            doc.mark_tree(on_b);
            doc.mark_tree(b);
            doc.dom.destroy(b);
            b = new;
            let now = look(&mut p, &mut doc);
            let body = p.body_of(b).unwrap();
            assert_ne!(body, old);
            again += usize::from(body.into_raw_parts().0 == old.into_raw_parts().0);
            assert_eq!(now, [[p.body_of(a), Some(body)], before[1]]);
            before = now;
        }
        assert!(again > 0, "no place was given again");
    }

    /// A weld's C0 moves its part within the body without a mark on the part: the
    /// constraint on that part is read again at the next look at all of them.
    #[test]
    fn a_constraint_on_a_part_moved_within_its_body_is_read_again() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let [root, limb, other] = [0.0, 2.0, 6.0].map(|x| doc.dom.insert(ws, part("P", Vec3::X * x, false)));
        doc.set_prop_live(root, "Size".into(), Vector3::new(4.0, 2.0, 4.0).into());
        let [a, b] = [limb, other].map(|p| doc.dom.insert(p, InstanceBuilder::new("Attachment")));
        let at = |x: f32| Variant::CFrame(CFrame::new(Vector3::new(x, 0.0, 0.0), CFrame::identity().orientation));
        let weld = InstanceBuilder::new("Weld").with_property("Part0", root).with_property("Part1", limb).with_property("C0", at(2.0));
        let weld = doc.dom.insert(root, weld);
        let ball = InstanceBuilder::new("BallSocketConstraint").with_property("Attachment0", a).with_property("Attachment1", b);
        doc.dom.insert(ws, ball);
        let mut p = Physics::new(&mut doc);
        let look = |p: &mut Physics, doc: &mut Document| {
            p.sync(doc);
            let marks = p.journal.take_joints(doc);
            p.apply_joints(doc);
            p.studio_constraints(doc, marks);
            format!("{:?}", p.sj_cache.as_ref().unwrap().descs)
        };
        let before = look(&mut p, &mut doc);
        for x in [3.0, 4.0] {
            doc.set_prop_live(weld, "C0".into(), at(x));
            // (one look at the marked alone, then one body more)
            if x == 4.0 {
                look(&mut p, &mut doc);
            }
            let more = doc.dom.insert(ws, part("P", Vec3::X * 10.0 * x, false));
            doc.mark_tree(more);
            let found = look(&mut p, &mut doc);
            assert!(p.parts[&limb].asm == p.parts[&root].asm);
            p.studio_constraints(&doc, doc::Marks::All);
            assert_eq!(found, format!("{:?}", p.sj_cache.as_ref().unwrap().descs), "C0 {x}");
            assert_ne!(found, before);
        }
    }

    /// Moving the parts a constraint joins (what a networked guest is told every
    /// step) leaves its description; what does change an end is read at once.
    #[test]
    fn a_constraint_is_read_again_only_when_an_end_changes_in_its_body() {
        let at = |x: f32, y: f32| CFrame::new(Vector3::new(x, y, 0.0), CFrame::identity().orientation);
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let body = doc.dom.insert(ws, part("Body", Vec3::ZERO, false).with_property("Size", Vector3::new(8.0, 2.0, 8.0)));
        let arm = doc.dom.insert(ws, part("Arm", Vec3::X * 6.0, false));
        let weld = doc.dom.insert(body, InstanceBuilder::new("Weld")
            .with_property("Part0", body).with_property("Part1", arm).with_property("C0", at(6.0, 0.0)));
        let wheel = doc.dom.insert(ws, part("Wheel", Vec3::X * 9.0, false));
        let above = doc.dom.insert(arm, InstanceBuilder::new("Attachment").with_property("CFrame", at(1.0, 0.0)));
        let a = doc.dom.insert(above, InstanceBuilder::new("Attachment").with_property("CFrame", at(1.0, 0.0)));
        let b = doc.dom.insert(wheel, InstanceBuilder::new("Attachment").with_property("CFrame", at(-1.0, 0.0)));
        let hinge = doc.dom.insert(body, InstanceBuilder::new("HingeConstraint").with_property("Attachment0", a).with_property("Attachment1", b));
        let mut p = Physics::new(&mut doc);
        // The descriptions read, and the hinge's as it is now.
        let mut frame = |p: &mut Physics, doc: &mut Document| {
            p.sync(doc);
            let marks = p.journal.take_joints(doc);
            p.joint_reads.forget(&marks);
            p.apply_joints(doc);
            roblox_editor_core::bench::take_sections();
            p.studio_constraints(doc, marks);
            let read = roblox_editor_core::bench::section_total("count: sj_dirty").0;
            let cache = p.sj_cache.as_ref().unwrap();
            let kept = cache.descs[cache.refs.iter().position(|&r| r == hinge).unwrap()].clone().unwrap();
            let now = p.studio_desc(doc, ws, hinge).unwrap();
            for (x, y) in [(kept.a, now.a), (kept.b, now.b)] {
                assert!(x.body == y.body && x.mass == y.mass && x.pos.abs_diff_eq(y.pos, 1e-4) && x.rot.abs_diff_eq(y.rot, 1e-4));
            }
            (read, kept.a.pos)
        };
        frame(&mut p, &mut doc);
        let turn = Mat3::from_rotation_y(0.3);
        for x in [20.0, 40.0] {
            for (r, off) in [(body, 0.0), (arm, 6.0), (wheel, 9.0)] {
                doc.set_prop_live(r, "CFrame".into(), Xform { pos: Vec3::X * x + turn * Vec3::X * off, rot: turn }.to_cframe().into());
            }
            assert_eq!(frame(&mut p, &mut doc).0, 0.0);
        }
        let before = frame(&mut p, &mut doc).1;
        doc.set_prop_live(above, "CFrame".into(), at(1.0, 2.0).into());
        let (read, moved) = frame(&mut p, &mut doc);
        assert!(read > 0.0 && (moved - before).abs_diff_eq(Vec3::Y * 2.0, 1e-3), "{before:?} {moved:?}");
        doc.set_prop_live(weld, "C0".into(), at(7.0, 0.0).into());
        // (read once the arm's new place is published, a step later)
        for _ in 0..2 {
            p.sync(&mut doc);
            p.step(&mut doc, 1.0 / 60.0);
        }
        let (_, moved) = frame(&mut p, &mut doc);
        assert!((moved - before).abs_diff_eq(Vec3::new(1.0, 2.0, 0.0), 1e-3), "{before:?} {moved:?}");
    }

    /// A driving script writes a motor's speed and a servo's angle every step: the
    /// solver has the new value, and nothing of the constraint is read again for it.
    #[test]
    fn a_motors_value_is_taken_over_without_reading_the_constraint() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let body = doc.dom.insert(ws, part("Body", Vec3::ZERO, false));
        let wheel = doc.dom.insert(ws, part("Wheel", Vec3::X * 9.0, false));
        let [a, b] = [body, wheel].map(|p| doc.dom.insert(p, InstanceBuilder::new("Attachment")));
        let mut joint = |class| doc.dom.insert(body, InstanceBuilder::new(class).with_property("Attachment0", a).with_property("Attachment1", b));
        let (hinge, slide) = (joint("HingeConstraint"), joint("PrismaticConstraint"));
        let mut p = Physics::new(&mut doc);
        let mut frame = |doc: &mut Document, r: Ref, key: &str, value: f32| {
            doc.set_prop_live(r, key.into(), Variant::Float32(value));
            p.sync(doc);
            let marks = p.journal.take_joints(doc);
            p.joint_reads.forget(&marks);
            p.apply_joints(doc);
            roblox_editor_core::bench::take_sections();
            p.studio_constraints(doc, marks);
            let read = roblox_editor_core::bench::section_total("count: sj_dirty").0;
            for r in [hinge, slide] {
                let c = p.sj_cache.as_ref().unwrap();
                let kept = format!("{:?}", c.descs[c.refs.iter().position(|&x| x == r).unwrap()].as_ref().unwrap().class);
                assert_eq!(kept, format!("{:?}", p.studio_desc(doc, ws, r).unwrap().class), "{key} {value}");
            }
            read
        };
        frame(&mut doc, hinge, "MotorMaxTorque", 100.0);
        for value in [2.0, 3.0, 3.0, f32::NAN, -1.0] {
            for (r, key) in [(hinge, "AngularVelocity"), (hinge, "TargetAngle"), (slide, "Velocity"), (slide, "TargetPosition")] {
                assert_eq!(frame(&mut doc, r, key, value), 0.0, "{key} {value}");
            }
        }
        assert!(frame(&mut doc, hinge, "MotorMaxTorque", 200.0) > 0.0);
    }

    #[test]
    fn client_rig_constraints_follow_membership_and_live_edits() {
        fn refresh(p: &mut Physics, doc: &mut Document) {
            p.sync(doc);
            let marks = p.journal.take_joints(doc);
            p.joint_reads.forget(&marks);
            p.apply_joints(doc);
            p.studio_constraints(doc, marks);
        }
        fn desc(p: &Physics, r: Ref) -> &solver_joints::Desc {
            let cache = p.sj_cache.as_ref().unwrap();
            let index = cache.refs.iter().position(|&x| x == r).unwrap();
            cache.descs[index].as_ref().unwrap()
        }
        let cf = |x| CFrame::new(Vector3::new(x, 0.0, 0.0), CFrame::identity().orientation);
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let top = doc.dom.insert(ws, part("Top", Vec3::ZERO, true));
        let bob = doc.dom.insert(ws, part("Bob", Vec3::ZERO, false));
        let a = doc.dom.insert(top, InstanceBuilder::new("Attachment"));
        let b = doc.dom.insert(bob, InstanceBuilder::new("Attachment"));
        let joint = |class| InstanceBuilder::new(class)
            .with_property("Attachment0", a)
            .with_property("Attachment1", b);
        let ac = doc.dom.insert(top, joint("AnimationConstraint").with_property("IsKinematic", false));
        let ball = doc.dom.insert(top, joint("BallSocketConstraint"));
        let filter = doc.dom.insert(top, InstanceBuilder::new("NoCollisionConstraint")
            .with_property("Part0", top)
            .with_property("Part1", bob));
        let far = doc.dom.insert(ws, part("Far", Vec3::X * 1000.0, true));
        let mut p = Physics::new_skipping(&mut doc, [top, bob, far].into_iter().collect());
        p.fresh = Some(Vec::new()); // ClientSim's neighbourhood world.
        refresh(&mut p, &mut doc);
        assert!(p.joint_cons.contains(&ac) && p.joint_cons.contains(&ball));
        assert!(p.sj_cache.as_ref().unwrap().refs.is_empty());
        doc.set_prop_live(ac, "Transform".into(), cf(1.0).into());
        doc.set_prop_live(top, "CFrame".into(), cf(2.0).into());
        refresh(&mut p, &mut doc);
        assert!(p.sj_cache.as_ref().unwrap().refs.is_empty());

        // Nearby replicas enter as fixed colliders before any grant.
        p.skip.remove(&bob);
        p.external.insert(bob);
        p.queued.insert(bob);
        refresh(&mut p, &mut doc);
        assert!(p.sj_cache.as_ref().unwrap().refs.is_empty());
        p.skip.remove(&top);
        p.queued.insert(top);
        refresh(&mut p, &mut doc);
        assert_eq!(p.sj_cache.as_ref().unwrap().refs, vec![ball]);
        assert!(p.sj_cache.as_ref().unwrap().no_collide_pairs[0].is_some());

        // A grant brings in just one end. The other, now outside the
        // neighbourhood, is still a live world-space support.
        p.skip.insert(top);
        p.queued.insert(top);
        p.external.remove(&bob);
        p.queued.insert(bob);
        refresh(&mut p, &mut doc);
        assert!(desc(&p, ball).in_world && desc(&p, ac).in_world);
        assert_eq!(desc(&p, ball).a.pos.x, 2.0);
        let offset = |p: &Physics| match &desc(p, ac).class {
            SClass::AnimationConstraint { transform_pos, .. } => transform_pos.x,
            _ => unreachable!(),
        };
        assert_eq!(offset(&p), 1.0);
        doc.set_prop_live(ac, "Transform".into(), cf(3.0).into());
        doc.set_prop_live(a, "CFrame".into(), cf(4.0).into());
        refresh(&mut p, &mut doc);
        assert_eq!(offset(&p), 3.0);
        assert_eq!(desc(&p, ball).a.pos.x, 6.0);
        doc.set_prop_live(top, "CFrame".into(), cf(5.0).into());
        refresh(&mut p, &mut doc);
        assert_eq!(desc(&p, ball).a.pos.x, 9.0);
        // Poses alone leave the order of the connectors as it was found.
        assert_eq!(p.sj_cache.as_ref().unwrap().listed.as_ref().map(Vec::len), Some(2));
        doc.set_prop_live(ball, "Attachment1".into(), a.into());
        refresh(&mut p, &mut doc);
        assert_eq!(p.sj_cache.as_ref().unwrap().refs, vec![ac]);
        doc.set_prop_live(ball, "Attachment1".into(), b.into());
        refresh(&mut p, &mut doc);
        assert!(desc(&p, ball).in_world);

        // NoCollisionConstraint bypasses connector descriptions but still
        // controls contact filtering when both colliders are present.
        doc.set_prop_live(ball, "Enabled".into(), false.into());
        p.skip.remove(&top);
        p.queued.insert(top);
        refresh(&mut p, &mut doc);
        assert_eq!(p.studio.as_ref().unwrap().contacts.no_collide.len(), 1);
        doc.set_prop_live(filter, "Enabled".into(), false.into());
        refresh(&mut p, &mut doc);
        assert!(p.studio.as_ref().unwrap().contacts.no_collide.is_empty());
    }

    #[test]
    fn preview_contact_masks_follow_edits_between_clocks() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let a = doc.dom.insert(ws, part("A", Vec3::Y * 10.0, false));
        let b = doc.dom.insert(ws, part("B", Vec3::Y * 20.0, false));
        let filter = doc.dom.insert(ws, InstanceBuilder::new("NoCollisionConstraint")
            .with_property("Part0", a)
            .with_property("Part1", b));
        let mut physics = Physics::new(&mut doc);
        for enabled in [true, false, true] {
            doc.set_prop_live(filter, "Enabled".into(), enabled.into());
            for client in [false, true] {
                physics.preview_partition(client, None, |part| part == a);
                physics.step(&mut doc, 1.0 / 60.0);
                assert_eq!(physics.studio.as_ref().unwrap().contacts.no_collide.len(), usize::from(enabled));
            }
        }
    }

    #[test]
    fn moving_replacement_attachment_updates_the_hinge_frame() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let start = Vec3::new(0.0, 300.0, 0.0);
        let top = doc.dom.insert(ws, part("Top", start, true));
        let bob = doc.dom.insert(ws, part("Bob", start, false).with_property("CanCollide", false));
        let initial = doc.dom.insert(top, InstanceBuilder::new("Attachment"));
        let replacement = doc.dom.insert(top, InstanceBuilder::new("Attachment"));
        let driven = doc.dom.insert(bob, InstanceBuilder::new("Attachment"));
        let hinge = doc.dom.insert(top, InstanceBuilder::new("HingeConstraint")
            .with_property("Attachment0", initial)
            .with_property("Attachment1", driven));
        let mut physics = Physics::new(&mut doc);
        let mut step = |doc: &mut Document| {
            physics.sync(doc);
            physics.step(doc, 1.0 / 60.0);
        };
        for _ in 0..30 {
            step(&mut doc);
        }
        doc.set_prop_live(hinge, "Attachment0".into(), replacement.into());
        for _ in 0..30 {
            step(&mut doc);
        }
        let moved = CFrame::new(Vector3::new(2.0, 0.0, 0.0), CFrame::identity().orientation);
        doc.set_prop_live(replacement, "CFrame".into(), moved.into());
        for _ in 0..60 {
            step(&mut doc);
        }
        let actual = pos(&doc, bob).x;
        assert!((actual - 2.0).abs() < 0.05, "replacement hinge endpoint moved to x=2, bob x={actual}");
    }

    #[test]
    fn rod_holds_its_length_and_spring_settles_at_its_load() {
        // A rod from the pivot to the bob's centre swings at its length.
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let top = doc.dom.insert(ws, part("Top", Vec3::new(0.0, 300.0, 0.0), true));
        let bob = doc.dom.insert(ws, part("Bob", Vec3::new(0.0, 300.0, 5.0), false));
        let a0 = doc.dom.insert(top, InstanceBuilder::new("Attachment"));
        let a1 = doc.dom.insert(bob, InstanceBuilder::new("Attachment"));
        doc.dom.insert(top, InstanceBuilder::new("RodConstraint")
            .with_property("Attachment0", a0).with_property("Attachment1", a1)
            .with_property("Length", 5.0f32));
        let mut p = Physics::new(&mut doc);
        for i in 0..90 {
            p.sync(&mut doc);
            p.step(&mut doc, 1.0 / 60.0);
            let b = pos(&doc, bob);
            assert!(((b - Vec3::new(0.0, 300.0, 0.0)).length() - 5.0).abs() < 0.25, "rod at {i}: {b:?}");
        }
        // A spring straight down: stiffness k, free length L → rests at L + m g / k.
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let top = doc.dom.insert(ws, part("Top", Vec3::new(0.0, 300.0, 0.0), true));
        let bob = doc.dom.insert(ws, part("Bob", Vec3::new(0.0, 296.0, 0.0), false));
        let a0 = doc.dom.insert(top, InstanceBuilder::new("Attachment"));
        let a1 = doc.dom.insert(bob, InstanceBuilder::new("Attachment"));
        doc.dom.insert(top, InstanceBuilder::new("SpringConstraint")
            .with_property("Attachment0", a0).with_property("Attachment1", a1)
            .with_property("Stiffness", 200.0f32).with_property("Damping", 20.0f32)
            .with_property("FreeLength", 4.0f32));
        let mut p = Physics::new(&mut doc);
        for _ in 0..600 {
            p.sync(&mut doc);
            p.step(&mut doc, 1.0 / 60.0);
        }
        let mass = p.parts.get(&bob).and_then(|pb| pb.asm).and_then(|id| p.asms.get(&id))
            .and_then(|a| p.world.bodies.get(a.body)).map(|b| b.mass()).unwrap();
        let want = 300.0 - 4.0 - mass * p.gravity / 200.0;
        let b = pos(&doc, bob);
        assert!((b.y - want).abs() < 0.05, "spring rests at {want}: {b:?}");
    }

    /// Enabled `BallSocketConstraint`, `HingeConstraint`, and `UniversalConstraint`
    /// disable collisions between their two connected parts, so overlapping
    /// endpoints (such as ropes embedded inside a windlass drum) stay calm instead
    /// of fighting contacts. Disabling the constraint restores collisions.
    #[test]
    fn mechanical_joints_disable_self_collision_when_enabled() {
        for class in ["BallSocketConstraint", "HingeConstraint", "UniversalConstraint"] {
            let mut doc = Document::new_place();
            let ws = doc.workspace().unwrap();
            let top = doc.dom.insert(
                ws,
                part("Top", Vec3::new(0.0, 300.0, 0.0), true)
                    .with_property("Size", Vector3::new(2.0, 2.0, 2.0)),
            );
            // Overlaps Top by 0.5 studs along Z while pinned at (0, 300, 0.5).
            let bob = doc.dom.insert(ws, part("Bob", Vec3::new(0.0, 300.0, 0.5), false));
            let a0 = doc.dom.insert(
                top,
                InstanceBuilder::new("Attachment").with_property(
                    "CFrame",
                    CFrame::new(Vector3::new(0.0, 0.0, 0.5), CFrame::identity().orientation),
                ),
            );
            let a1 = doc.dom.insert(bob, InstanceBuilder::new("Attachment"));
            let con = doc.dom.insert(
                top,
                InstanceBuilder::new(class)
                    .with_property("Attachment0", a0)
                    .with_property("Attachment1", a1),
            );
            let mut p = Physics::new(&mut doc);
            for _ in 0..60 {
                p.sync(&mut doc);
                p.step(&mut doc, 1.0 / 60.0);
            }
            let b = pos(&doc, bob);
            assert!(
                (b - Vec3::new(0.0, 300.0, 0.5)).length() < 0.05,
                "{class}: overlapping connected part should stay calm at pivot, got {b:?}"
            );
            let vel = p.parts.get(&bob).and_then(|pb| pb.asm)
                .and_then(|id| p.asms.get(&id))
                .and_then(|a| p.world.bodies.get(a.body))
                .map(|body| body.linvel().length())
                .unwrap();
            assert!(vel < 0.2, "{class}: overlapping connected part jittered: v={vel}");
            if let Some(sv) = &p.studio {
                assert!(!sv.contacts.no_collide.is_empty(), "{class}: expected no_collide pair while enabled");
            }

            // Disabling the constraint must remove the pair from no_collide and restore contacts.
            doc.set_prop_live(con, "Enabled".into(), false.into());
            for _ in 0..15 {
                p.sync(&mut doc);
                p.step(&mut doc, 1.0 / 60.0);
            }
            if let Some(sv) = &p.studio {
                assert!(sv.contacts.no_collide.is_empty(), "{class}: disabled constraint kept no_collide pair");
            }
            let after = pos(&doc, bob);
            assert!(
                after.z > 0.7 || after.y < 299.5,
                "{class}: disabled constraint should allow separation/fall, got {after:?}"
            );
        }
    }

    /// Non-mechanical constraints (`PrismaticConstraint` and `RopeConstraint`)
    /// keep collisions enabled between their connected parts.
    #[test]
    fn non_mechanical_constraints_keep_collisions_enabled() {
        for class in ["PrismaticConstraint", "RopeConstraint"] {
            let mut doc = Document::new_place();
            let ws = doc.workspace().unwrap();
            let top = doc.dom.insert(
                ws,
                part("Top", Vec3::new(0.0, 300.0, 0.0), true)
                    .with_property("Size", Vector3::new(2.0, 2.0, 2.0)),
            );
            let bob = doc.dom.insert(ws, part("Bob", Vec3::new(0.5, 300.0, 0.0), false));
            let a0 = doc.dom.insert(
                top,
                InstanceBuilder::new("Attachment").with_property(
                    "CFrame",
                    CFrame::new(Vector3::new(0.5, 0.0, 0.0), CFrame::identity().orientation),
                ),
            );
            let a1 = doc.dom.insert(bob, InstanceBuilder::new("Attachment"));
            let mut b = InstanceBuilder::new(class)
                .with_property("Attachment0", a0)
                .with_property("Attachment1", a1);
            if class == "RopeConstraint" {
                b = b.with_property("Length", 5.0f32);
            }
            doc.dom.insert(top, b);
            let mut p = Physics::new(&mut doc);
            for _ in 0..10 {
                p.sync(&mut doc);
                p.step(&mut doc, 1.0 / 60.0);
            }
            if let Some(sv) = &p.studio {
                assert!(sv.contacts.no_collide.is_empty(), "{class} must not disable collisions");
            }
            // Contact separation pushes Bob out along +X past the overlap.
            let after = pos(&doc, bob);
            assert!(
                after.x > 1.0,
                "{class}: expected contact separation along +X, got {after:?}"
            );
        }
    }

    #[test]
    fn vehicle_seat_drives_legacy_rotate_wheel_hinges() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        // Flat road
        doc.dom.insert(
            ws,
            part("Road", Vec3::new(0.0, 0.0, 0.0), true)
                .with_property("Size", Vector3::new(200.0, 2.0, 200.0)),
        );
        // Dynamic VehicleSeat chassis (faces -Z) with ThrottleFloat = 1.0
        let seat = doc.dom.insert(
            ws,
            InstanceBuilder::new("VehicleSeat")
                .with_name("VehicleSeat")
                .with_property("Anchored", false)
                .with_property("Size", Vector3::new(4.0, 1.0, 6.0))
                .with_property("CFrame", CFrame::new(Vector3::new(0.0, 2.5, 0.0), CFrame::identity().orientation))
                .with_property("MaxSpeed", 25.0f32)
                .with_property("Torque", 10.0f32)
                .with_property("TurnSpeed", 1.0f32)
                .with_property("ThrottleFloat", 1.0f32)
                .with_property("Throttle", 1i32),
        );
        // Four ball wheels on left/right axles attached via legacy Rotate joints
        // Rotate hinge axis is -C0.z, so setting C0 orientation z = +X (right) gives axis -X (left).
        let right_face_rot = rbx_dom_weak::types::Matrix3::new(
            Vector3::new(0.0, 0.0, 1.0),  // X -> +Z
            Vector3::new(0.0, 1.0, 0.0),  // Y -> +Y
            Vector3::new(-1.0, 0.0, 0.0), // Z -> -X (Wait: columns in Matrix3 are rows in rbx_dom_weak!)
        );
        // rbx_dom_weak::Matrix3 stores rows (x, y, z) -> Mat3::from_cols(row0.x..). Let's use Xform::to_cframe!
        let _ = right_face_rot;
        let rot_z_plus_x = Xform {
            pos: Vec3::ZERO,
            rot: Mat3::from_cols(Vec3::NEG_Z, Vec3::Y, Vec3::X),
        };
        for (name, lx, lz) in [
            ("WL1", -2.6f32, -2.0f32),
            ("WR1", 2.6, -2.0),
            ("WL2", -2.6, 2.0),
            ("WR2", 2.6, 2.0),
        ] {
            let wpos = Vec3::new(lx, 2.5, lz);
            let wheel = doc.dom.insert(
                ws,
                part(name, wpos, false)
                    .with_property("Shape", rbx_dom_weak::types::Enum::from_u32(0)) // Ball
                    .with_property("Size", Vector3::new(2.4, 2.4, 2.4)),
            );
            let c0 = Xform { pos: Vec3::new(lx, 0.0, lz), rot: rot_z_plus_x.rot };
            let c1 = Xform { pos: Vec3::ZERO, rot: rot_z_plus_x.rot };
            doc.dom.insert(
                seat,
                InstanceBuilder::new("Rotate")
                    .with_property("Part0", seat)
                    .with_property("Part1", wheel)
                    .with_property("C0", c0.to_cframe())
                    .with_property("C1", c1.to_cframe()),
            );
        }
        let mut p = Physics::new(&mut doc);
        let start_z = pos(&doc, seat).z;
        for _ in 0..120 {
            p.sync(&mut doc);
            p.step(&mut doc, 1.0 / 60.0);
        }
        let end = pos(&doc, seat);
        assert!(
            end.z < start_z - 5.0,
            "VehicleSeat with Rotate wheels should drive forward (-Z), start_z={start_z} end={end:?}"
        );
        // Now steer right (D -> SteerFloat = +1.0) with ThrottleFloat = 0.0 and verify the chassis yaws right (+X).
        doc.dom.get_by_ref_mut(seat).unwrap().properties.insert(ustr("ThrottleFloat"), Variant::Float32(0.0));
        doc.dom.get_by_ref_mut(seat).unwrap().properties.insert(ustr("Throttle"), Variant::Int32(0));
        doc.dom.get_by_ref_mut(seat).unwrap().properties.insert(ustr("SteerFloat"), Variant::Float32(1.0));
        doc.dom.get_by_ref_mut(seat).unwrap().properties.insert(ustr("Steer"), Variant::Int32(1));
        doc.mark_prop(seat, ustr("SteerFloat"));
        for _ in 0..60 {
            p.sync(&mut doc);
            p.step(&mut doc, 1.0 / 60.0);
        }
        let fwd = -xform_of(&doc, seat).unwrap().rot.z_axis;
        assert!(
            fwd.x > 0.3,
            "VehicleSeat SteerFloat=+1.0 (D) should yaw right (+X), forward={fwd:?}"
        );
    }

    #[test]
    fn unscaled_mesh_mass_scales_with_size_and_rejects_degenerate() {
        let mut doc = Document::new_place();
        let ws = doc.workspace().unwrap();
        let apple = doc.dom.insert(
            ws,
            InstanceBuilder::new("MeshPart")
                .with_name("Apple")
                .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
                .with_property("InitialSize", Vector3::new(1.0, 1.0, 1.0))
                .with_property("UnscaledVolume", 0.5235988f32) // diameter-1 sphere
                .with_property("UnscaledCofm", Vector3::new(0.0, 0.05, 0.0))
                .with_property("UnscaledVolInertiaDiags", Vector3::new(0.05235988, 0.05235988, 0.05235988))
                .with_property("UnscaledVolInertiaOffDiags", Vector3::new(0.0, 0.0, 0.0)),
        );
        let pm = studio_part_mass(&doc, apple).expect("valid MeshPart mass");
        // 2x uniform scale -> 8x volume (0.5235988 * 8 * 0.7 plastic density = 2.932153)
        assert!((pm.mass - 0.5235988 * 8.0 * 0.7).abs() < 1e-3, "scaled mass={}", pm.mass);
        assert!((pm.com.y - 0.1).abs() < 1e-4, "scaled com={:?}", pm.com);

        // Degenerate zero inertia falls back cleanly to box mass
        let bad = doc.dom.insert(
            ws,
            InstanceBuilder::new("UnionOperation")
                .with_name("BadUnion")
                .with_property("Size", Vector3::new(2.0, 2.0, 2.0))
                .with_property("UnscaledVolume", 1.0f32)
                .with_property("UnscaledVolInertiaDiags", Vector3::new(0.0, 0.0, 0.0)),
        );
        let fallback = studio_part_mass(&doc, bad).expect("box fallback");
        assert!((fallback.mass - 8.0 * 0.7).abs() < 1e-3, "box fallback mass={}", fallback.mass);
    }
}
