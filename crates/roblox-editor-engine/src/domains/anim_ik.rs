//! IKControl: inverse kinematics on Motor6D / AnimationConstraint / Bone
//! chains, run each step after RunService.Stepped's handlers and before
//! PreSimulation's (Roblox staff, devforum 1999010 #69 and #112, 3987013); under
//! fixed simulation after the BindToSimulation callbacks (Roblox's
//! procedural animation page). Measured in Studio 0.746 through
//! an offline Studio (R15 right arm, ChainRoot RightUpperArm, EndEffector RightHand):
//!
//! - The chain is the joints from the ChainRoot's joint down to the
//!   EndEffector's; its nodes are those joints' frames (Part0 · C0 ·
//!   Transform). GetChainCount = joints − 1 (2 for the arm), GetChainLength
//!   = the summed distances between the nodes (1.643), GetNodeWorldCFrame /
//!   GetNodeLocalCFrame take node indices 1 … count + 1 (anything else gives
//!   identity), the local frame of node 1 being in the chain's parent part.
//! - GetRawFinalTarget is where the last node has to go: the target
//!   position (plus Offset) with the effector's current rotation (Position)
//!   or the target's rotation (Transform / Rotation), carried back to the
//!   last joint. Identity until the first solve.
//! - GetSmoothedFinalTarget follows it with a critically damped spring of
//!   ω = 2 / SmoothTime (Unity-style SmoothDamp: 0.428 of the way after one
//!   0.0375 s frame at the default 0.05 s, as measured).
//! - An unreachable target leaves the arm 0.9913 of fully stretched (wrist
//!   1.6288 of 1.6431 from the shoulder); a reachable one puts the effector
//!   exactly on it. Position keeps the end joint's Transform; Transform and
//!   Rotation also turn it to the target's rotation; LookAt points the
//!   effector's LookVector at the target.
//! - The solve starts from the joints' current Transforms: with no track
//!   playing nothing resets them, so a disabled or zero-weight control
//!   leaves the last solved pose, as Studio does. A zero-weight control is
//!   still solved, toward the pose it finds: its SmoothTime and Pole keep
//!   acting (IKControl.Weight's documentation).
//!
//! What the documentation says and the measurements don't cover:
//!
//! - The control's parent is a Humanoid or AnimationController that has an
//!   Animator; anything else has no effect.
//! - BallSocketConstraint, HingeConstraint and UniversalConstraint limit the
//!   chain's joints when they are in the control's Model, join the same two
//!   parts (or Bones) and have their attachments at the joint's C0 and C1
//!   (devforum 2227050), unless Workspace.IKControlConstraintSupport is
//!   Disabled.
//! - Without a Pole, a hand solved from its upper arm and a foot from its
//!   upper leg (R15 names) bend as an elbow and a knee do.
//!
//! The solver itself is this engine's own: the chain is swung rigidly onto the
//! goal's line with its bend toward the pole (so a hinge keeps its axis), two
//! segments are placed exactly and longer chains by FABRIK, and a chain with
//! constraints is then corrected joint by joint inside the limits (cyclic
//! coordinate descent). Studio's iteration details are not reproduced bit for
//! bit.

use glam::{Mat3, Quat, Vec3};
use mlua::{Lua, Value};
use rbx_dom_weak::types::{CFrame, Ref, Variant};
use rbx_dom_weak::Ustr;
use rustc_hash::FxHashMap;

use roblox_editor_core::doc::{self, Document};
use roblox_editor_core::math::Xform;
use roblox_editor_core::{mech, ukey};

pub const REACH: f32 = 0.9913;

pub fn ident() -> Xform {
    Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY }
}
pub fn mul(a: &Xform, b: &Xform) -> Xform {
    Xform { pos: a.pos + a.rot * b.pos, rot: a.rot * b.rot }
}
fn cf(d: &Document, r: Ref, k: Ustr) -> Option<Xform> {
    match d.prop_key(r, k) {
        Some(Variant::CFrame(c)) => Some(Xform::from_cframe(&c)),
        _ => None,
    }
}
fn cf_or(d: &Document, r: Ref, k: Ustr) -> Xform {
    cf(d, r, k).unwrap_or_else(ident)
}
fn refp(d: &Document, r: Ref, k: Ustr) -> Option<Ref> {
    match d.prop_key(r, k) {
        Some(Variant::Ref(x)) if x.is_some() && d.exists(x) => Some(x),
        _ => None,
    }
}
fn num(d: &Document, r: Ref, k: Ustr, def: f32) -> f32 {
    roblox_editor_render::scene::f32_of(d.prop_key(r, k)).unwrap_or(def)
}
fn is_a(d: &Document, r: Ref, base: &str) -> bool {
    d.class_of(r).is_some_and(|c| doc::is_a(&c, base))
}
fn rot_lerp(a: Mat3, b: Mat3, t: f32) -> Mat3 {
    Mat3::from_quat(Quat::from_mat3(&a).normalize().slerp(Quat::from_mat3(&b).normalize(), t))
}
fn xf_lerp(a: &Xform, b: &Xform, t: f32) -> Xform {
    Xform { pos: a.pos.lerp(b.pos, t), rot: rot_lerp(a.rot, b.rot, t) }
}
fn ortho(m: Mat3) -> Mat3 {
    Mat3::from_quat(Quat::from_mat3(&m).normalize())
}

/// One joint of a chain: a Motor6D / AnimationConstraint, or a skinned Bone.
/// For a Bone: `motor == part1 == bone`, `part0` is its parent Bone or host
/// BasePart, `c0` is any intermediate Attachment CFrames composed with
/// `Bone.CFrame`, `c1` is Identity, and `t` is `Bone.Transform`.
#[derive(Clone, Copy)]
pub struct Link {
    pub motor: Ref,
    pub part0: Ref,
    pub part1: Ref,
    pub c0: Xform,
    pub c1: Xform,
    pub t: Xform,
}

/// Walks up from `node` past non-Bone Attachments/Models/Folders to the
/// nearest Bone or BasePart ancestor, composing any intermediate non-Bone
/// Attachment CFrames along the way.
fn ancestor_bone_or_part(d: &Document, start: Ref) -> Option<(Ref, Xform)> {
    let mut chain = Vec::new();
    let mut cur = start;
    while let Some(i) = d.dom.get_by_ref(cur) {
        if i.class == "Bone" {
            let mut off = ident();
            for step in chain.into_iter().rev() {
                off = mul(&off, &step);
            }
            return Some((cur, off));
        }
        if doc::is_a(&i.class, "BasePart") {
            if i.class == "Terrain" {
                return None;
            }
            let mut off = ident();
            for step in chain.into_iter().rev() {
                off = mul(&off, &step);
            }
            return Some((cur, off));
        }
        if doc::is_a(&i.class, "Attachment") {
            chain.push(cf_or(d, cur, ukey!("CFrame")));
        }
        cur = i.parent();
    }
    None
}

/// The node `ancestor_bone_or_part` finds, without its frame.
fn host_of(d: &Document, start: Ref) -> Option<Ref> {
    let mut cur = start;
    while let Some(i) = d.dom.get_by_ref(cur) {
        if i.class == "Bone" {
            return Some(cur);
        }
        if doc::is_a(&i.class, "BasePart") {
            return (i.class != "Terrain").then_some(cur);
        }
        cur = i.parent();
    }
    None
}

/// The joints and limiting constraints of one Model, found once per step and
/// shared by every control of that rig. Transforms are read when a chain is
/// built: an earlier control may have written them.
#[derive(Default)]
pub struct Rig {
    joints: Vec<Link>,
    /// Each constraint with the parts or Bones its attachments sit in: only those on
    /// a chain are read.
    limits: Vec<(Ref, Ref, Ref)>,
}

impl Rig {
    fn of(d: &Document, parts: &RigParts, limited: bool) -> Rig {
        let on = |r: Ref| !matches!(d.prop_key(r, ukey!("Enabled")), Some(Variant::Bool(false)));
        Rig {
            joints: parts
                .joints
                .iter()
                .filter(|r| on(**r))
                .filter_map(|r| {
                    let (part0, part1, c0, c1) = roblox_editor_core::body::joint_frames(d, *r)?;
                    Some(Link { motor: *r, part0, part1, c0, c1, t: ident() })
                })
                .collect(),
            limits: if limited {
                let host = |r: Ref, k: Ustr| host_of(d, refp(d, r, k)?);
                parts
                    .limits
                    .iter()
                    .filter(|r| on(**r))
                    .filter_map(|r| Some((host(*r, ukey!("Attachment0"))?, host(*r, ukey!("Attachment1"))?, *r)))
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    /// The driving link above `node`: for a `Bone`, the Bone itself relative
    /// to its parent Bone or host BasePart; for a `BasePart`, the Motor6D /
    /// AnimationConstraint whose Part1 is `node`.
    fn link_above(&self, d: &Document, node: Ref) -> Option<Link> {
        if d.class_of(node).as_deref() == Some("Bone") {
            let (part0, off) = ancestor_bone_or_part(d, d.dom.get_by_ref(node)?.parent())?;
            return Some(Link {
                motor: node,
                part0,
                part1: node,
                c0: mul(&off, &cf_or(d, node, ukey!("CFrame"))),
                c1: ident(),
                t: cf_or(d, node, ukey!("Transform")),
            });
        }
        let l = self.joints.iter().find(|l| l.part1 == node)?;
        Some(Link { t: cf_or(d, l.motor, ukey!("Transform")), ..*l })
    }

    /// World frame of a part or Bone from the Transforms above it (forward
    /// kinematics up to a part no joint holds), so a server-side rig whose
    /// parts sit in the rest pose still solves from the animated one.
    fn world_of(&self, d: &Document, node: Ref, depth: usize) -> Xform {
        if depth < 32 {
            if let Some(j) = self.link_above(d, node) {
                let p0 = self.world_of(d, j.part0, depth + 1);
                return mul(&mul(&mul(&p0, &j.c0), &j.t), &j.c1.inverse());
            }
        }
        cf_or(d, node, ukey!("CFrame"))
    }

    /// The constraint limiting a link, seen from the link's Part0.
    fn limit(&self, d: &Document, l: &Link) -> Option<JointLimit> {
        let at = |a: &Xform, c: &Xform| a.pos.distance(c.pos) <= mech::IK_CONSTRAINT_TOLERANCE;
        self.limits.iter().find_map(|&(p0, p1, r)| {
            let straight = (p0, p1) == (l.part0, l.part1);
            if !straight && (p1, p0) != (l.part0, l.part1) {
                return None;
            }
            let mut lim = JointLimit::read(d, r)?;
            if !straight {
                lim = JointLimit { a0: lim.a1, a1: lim.a0, flipped: true, ..lim };
            }
            (at(&lim.a0, &l.c0) && at(&lim.a1, &l.c1)).then_some(lim)
        })
    }
}

/// A Model's joints and constraints; a joint enters or leaves it only with a
/// change of the tree.
struct RigParts {
    joints: Vec<Ref>,
    limits: Vec<Ref>,
}

/// Each rig's instances (kept while the tree stands) and this step's values.
#[derive(Default)]
pub struct Rigs {
    tree: (u64, u64),
    limited: bool,
    parts: FxHashMap<Ref, RigParts>,
    now: FxHashMap<Ref, Rig>,
}

impl Rigs {
    /// Starts a step: values read in the last one are stale.
    pub fn begin(&mut self, d: &Document) {
        self.now.clear();
        if self.tree != (d.id, d.tree_revision) {
            self.tree = (d.id, d.tree_revision);
            self.parts.clear();
        }
        // Enum.IKControlConstraintSupport: Default 0 (enabled), Disabled 1.
        self.limited = !d
            .workspace()
            .is_some_and(|ws| matches!(d.prop_key(ws, ukey!("IKControlConstraintSupport")), Some(Variant::Enum(e)) if e.to_u32() == 1));
    }

    fn rig(&mut self, d: &Document, model: Ref) -> &Rig {
        let Rigs { limited, parts, now, .. } = self;
        now.entry(model).or_insert_with(|| {
            let parts = parts.entry(model).or_insert_with(|| {
                let mut p = RigParts { joints: Vec::new(), limits: Vec::new() };
                for i in d.dom.descendants_of(model) {
                    match i.class.as_str() {
                        c if crate::rig::is_animated_joint(c) => p.joints.push(i.referent()),
                        "BallSocketConstraint" | "HingeConstraint" | "UniversalConstraint" => p.limits.push(i.referent()),
                        _ => {}
                    }
                }
                p
            });
            Rig::of(d, parts, *limited)
        })
    }
}

/// The model a rig part or Bone belongs to (its topmost Model ancestor below
/// Workspace / the root), for finding joints.
fn rig_scope(d: &Document, node: Ref) -> Option<Ref> {
    if node.is_none() || !d.exists(node) {
        return None;
    }
    // For a Bone or Attachment, start from its host BasePart so nested Bone
    // chains resolve the owning Model scope cleanly.
    let mut part = node;
    if !is_a(d, part, "BasePart") {
        let mut cur = d.dom.get_by_ref(part).map(|i| i.parent()).unwrap_or(Ref::none());
        while let Some(i) = d.dom.get_by_ref(cur) {
            if doc::is_a(&i.class, "BasePart") {
                part = cur;
                break;
            }
            cur = i.parent();
        }
    }
    let mut best = d.dom.get_by_ref(part).map(|i| i.parent()).unwrap_or(part);
    if best.is_none() || !d.exists(best) {
        return None;
    }
    let mut cur = best;
    while let Some(i) = d.dom.get_by_ref(cur) {
        if i.class == "Model" {
            best = cur;
        }
        let p = i.parent();
        if p.is_none() || d.class_of(p).is_some_and(|c| c == "Workspace" || c == "DataModel") {
            break;
        }
        cur = p;
    }
    (best.is_some() && d.exists(best)).then_some(best)
}

/// What a constraint leaves free about its attachments' frames.
#[derive(Clone, Copy)]
enum Freedom {
    /// Swing of the X axis up to `cone`, twist about it within `twist`.
    BallSocket { cone: Option<f32>, twist: Option<(f32, f32)> },
    /// Twist about X only.
    Hinge { twist: Option<(f32, f32)> },
    /// The Y axes stay perpendicular; X swings up to `cone`.
    Universal { cone: Option<f32> },
}

#[derive(Clone, Copy)]
struct JointLimit {
    a0: Xform,
    a1: Xform,
    /// Attachment0 is on the link's Part1: angles count the other way.
    flipped: bool,
    free: Freedom,
}

/// A limit on one link, with the parts of its frames that stay as they are:
/// Attachment1 seen from Attachment0 is `a · Transform · b`.
#[derive(Clone, Copy)]
struct Held {
    a: Mat3,
    b: Mat3,
    flipped: bool,
    free: Freedom,
}

impl JointLimit {
    fn read(d: &Document, r: Ref) -> Option<JointLimit> {
        // An attachment may sit in another one (the rig attachments of the
        // IK guide): its frame is taken in its part or Bone.
        let (_, a0) = ancestor_bone_or_part(d, refp(d, r, ukey!("Attachment0"))?)?;
        let (_, a1) = ancestor_bone_or_part(d, refp(d, r, ukey!("Attachment1"))?)?;
        let on = |k: Ustr| matches!(d.prop_key(r, k), Some(Variant::Bool(true)));
        let deg = |k: Ustr, def: f32| num(d, r, k, def).to_radians();
        let range = |lo: Ustr, hi: Ustr| {
            let (lo, hi) = (deg(lo, -45.0), deg(hi, 45.0));
            (lo.min(hi), lo.max(hi))
        };
        let limits = on(ukey!("LimitsEnabled"));
        let cone = |k: Ustr| limits.then(|| deg(k, 45.0).clamp(0.0, std::f32::consts::PI));
        let free = match d.class_of(r)?.as_str() {
            "BallSocketConstraint" => Freedom::BallSocket {
                cone: cone(ukey!("UpperAngle")),
                // TwistLimitsEnabled counts only with LimitsEnabled.
                twist: (limits && on(ukey!("TwistLimitsEnabled"))).then(|| range(ukey!("TwistLowerAngle"), ukey!("TwistUpperAngle"))),
            },
            "HingeConstraint" => Freedom::Hinge { twist: limits.then(|| range(ukey!("LowerAngle"), ukey!("UpperAngle"))) },
            "UniversalConstraint" => Freedom::Universal { cone: cone(ukey!("MaxAngle")) },
            _ => return None,
        };
        if matches!(free, Freedom::BallSocket { cone: None, twist: None }) {
            return None;
        }
        Some(JointLimit { a0, a1, flipped: false, free })
    }

    /// The limit on a link: Part1 = Part0 · C0 · T · C1⁻¹.
    fn on(&self, l: &Link) -> Held {
        Held {
            a: self.a0.rot.transpose() * l.c0.rot,
            b: l.c1.rot.transpose() * self.a1.rot,
            flipped: self.flipped,
            free: self.free,
        }
    }
}

impl Held {
    /// The rotation of a Transform, turned back inside the limits.
    fn clamp(&self, t: Mat3) -> Mat3 {
        let rel = self.a * t * self.b;
        let mut q = Quat::from_mat3(&rel).normalize();
        if q.w < 0.0 {
            q = -q;
        }
        let twist = 2.0 * q.x.atan2(q.w);
        let hold = |a: f32, range: Option<(f32, f32)>| match range {
            Some((lo, hi)) if self.flipped => a.clamp(-hi, -lo),
            Some((lo, hi)) => a.clamp(lo, hi),
            None => a,
        };
        let cone = |axis: Vec3, max: Option<f32>| {
            let (ang, max) = (axis.x.clamp(-1.0, 1.0).acos(), max.unwrap_or(std::f32::consts::PI));
            if ang <= max {
                return axis;
            }
            let side = Vec3::new(0.0, axis.y, axis.z).try_normalize().unwrap_or(Vec3::Y);
            Vec3::X * max.cos() + side * max.sin()
        };
        let kept = match self.free {
            Freedom::Hinge { twist: range } => Quat::from_rotation_x(hold(twist, range)),
            Freedom::BallSocket { cone: max, twist: range } => {
                let x = cone(q * Vec3::X, max);
                Quat::from_rotation_arc(Vec3::X, x) * Quat::from_rotation_x(hold(twist, range))
            }
            Freedom::Universal { cone: max } => {
                let x = cone(q * Vec3::X, max);
                let base = Quat::from_rotation_y((-x.z).atan2(x.x)) * Quat::from_rotation_z(x.y.clamp(-1.0, 1.0).asin());
                let [a, b] = [1.0f32, -1.0].map(|s| base * Quat::from_rotation_x(s * std::f32::consts::FRAC_PI_2));
                if a.dot(q).abs() >= b.dot(q).abs() { a } else { b }
            }
        };
        self.a.transpose() * Mat3::from_quat(kept) * self.b.transpose()
    }
}

/// Resolves a `ChainRoot` instance (BasePart, Bone, Attachment, Motor6D,
/// AnimationConstraint, or Model) to its chain-stop node (BasePart or Bone).
fn resolve_root(d: &Document, r: Ref) -> Option<Ref> {
    let class = d.class_of(r)?;
    if doc::is_a(&class, "BasePart") || class == "Bone" {
        return Some(r);
    }
    if doc::is_a(&class, "Attachment") {
        let p = d.dom.get_by_ref(r)?.parent();
        return ancestor_bone_or_part(d, p).map(|(host, _)| host);
    }
    if crate::rig::is_animated_joint(&class) {
        return roblox_editor_core::body::joint_frames(d, r).map(|(_, p1, _, _)| p1);
    }
    if doc::is_a(&class, "Model") {
        return refp(d, r, ukey!("PrimaryPart"));
    }
    None
}

/// The effector: its driving node (BasePart or Bone) and the effector's frame
/// in that node's space.
fn effector(d: &Document, ik: Ref) -> Option<(Ref, Xform)> {
    let e = refp(d, ik, ukey!("EndEffector"))?;
    let extra = cf_or(d, ik, ukey!("EndEffectorOffset"));
    let class = d.class_of(e)?;
    if doc::is_a(&class, "BasePart") || class == "Bone" {
        return Some((e, extra));
    }
    if doc::is_a(&class, "Attachment") {
        let (host, at) = ancestor_bone_or_part(d, e)?;
        return Some((host, mul(&at, &extra)));
    }
    if crate::rig::is_animated_joint(&class) {
        let (_, p1, _, _) = roblox_editor_core::body::joint_frames(d, e)?;
        return Some((p1, extra));
    }
    if doc::is_a(&class, "Model") {
        return Some((refp(d, e, ukey!("PrimaryPart"))?, extra));
    }
    None
}

/// A limb the solver knows how to bend without a Pole.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Limb {
    Arm,
    Leg,
}

/// The documented condition: a hand solved from its upper arm is an arm, a
/// foot from its upper leg a leg (R15 part names, same side).
fn limb(d: &Document, root: Ref, eff: Ref) -> Option<Limb> {
    let name = |r: Ref| d.dom.get_by_ref(r).map(|i| i.name.as_str());
    match (name(root)?, name(eff)?) {
        ("LeftUpperArm", "LeftHand") | ("RightUpperArm", "RightHand") => Some(Limb::Arm),
        ("LeftUpperLeg", "LeftFoot") | ("RightUpperLeg", "RightFoot") => Some(Limb::Leg),
        _ => None,
    }
}

/// A control's chain, root first.
struct Chain {
    /// World frame of the part or Bone the first joint hangs from.
    base: Xform,
    links: Vec<Link>,
    limits: Vec<Option<Held>>,
    /// Each joint's frame without its Transform, seen from the joint above
    /// (the first one's in the world).
    offs: Vec<Xform>,
    /// World frame of each joint (Part0 · C0 · Transform), kept with the
    /// Transforms: a solve turns joints hundreds of times.
    nodes: Vec<Xform>,
    /// The effector seen from the last joint (rigid: below it).
    eff_rel: Xform,
    limb: Option<Limb>,
}

impl Chain {
    /// The joints / Bones from the ChainRoot's down to the effector's. A
    /// ChainRoot that is the effector itself has one: its own.
    fn find(d: &Document, rigs: &mut Rigs, ik: Ref) -> Option<Chain> {
        let root = resolve_root(d, refp(d, ik, ukey!("ChainRoot"))?)?;
        let (end, eff) = effector(d, ik)?;
        let own = {
            let mut cur = d.dom.get_by_ref(ik)?.parent();
            loop {
                match d.dom.get_by_ref(cur) {
                    Some(i) if i.class == "Model" => break Some(cur),
                    Some(i) => cur = i.parent(),
                    None => break None,
                }
            }
        };
        let try_in = |rigs: &mut Rigs, model: Ref| -> Option<Chain> {
            let rig = rigs.rig(d, model);
            let mut links: Vec<Link> = Vec::with_capacity(4);
            let mut node = end;
            loop {
                match rig.link_above(d, node) {
                    Some(j) => links.push(j),
                    // (a ChainRoot no joint holds: the chain starts below it)
                    None if node == root && !links.is_empty() => break,
                    None => return None,
                }
                if node == root {
                    break;
                }
                if links.len() > mech::IK_CHAIN_MAX {
                    return None;
                }
                node = links[links.len() - 1].part0;
            }
            links.reverse();
            let base = rig.world_of(d, links[0].part0, 0);
            let mut above = base;
            let mut offs = Vec::with_capacity(links.len());
            for l in &links {
                offs.push(mul(&above, &l.c0));
                above = l.c1.inverse();
            }
            let mut c = Chain {
                base,
                limits: links.iter().map(|l| Some(rig.limit(d, l)?.on(l))).collect(),
                nodes: offs.clone(),
                offs,
                links,
                eff_rel: mul(&above, &eff),
                limb: limb(d, root, end),
            };
            c.place(0);
            Some(c)
        };
        // The control's own Model, or the topmost one around the effector
        // for a rig made of nested Models.
        own.and_then(|m| try_in(rigs, m)).or_else(|| {
            let top = rig_scope(d, end)?;
            (Some(top) != own).then(|| try_in(rigs, top)).flatten()
        })
    }

    /// Works out the world frames from joint `from` down.
    fn place(&mut self, from: usize) {
        for i in from..self.links.len() {
            let rest = if i == 0 { self.offs[0] } else { mul(&self.nodes[i - 1], &self.offs[i]) };
            self.nodes[i] = mul(&rest, &self.links[i].t);
        }
    }

    /// Turns joint `i` by the world rotation `q` as far as its limits let it,
    /// and everything below with it.
    fn turn_held(&mut self, i: usize, q: Quat) {
        let (t, node) = (self.links[i].t.rot, self.nodes[i].rot);
        let turned = t * (node.transpose() * Mat3::from_quat(q) * node);
        self.links[i].t.rot = self.limits[i].map_or(turned, |lim| lim.clamp(turned));
        self.place(i);
    }

    /// Turns the last joint to the world rotation `rot`.
    fn face(&mut self, rot: Mat3) {
        let i = self.links.len() - 1;
        let now = self.nodes[i].rot;
        self.turn_held(i, Quat::from_mat3(&ortho(rot * now.transpose())));
    }

    /// Where the effector is.
    fn end(&self) -> Vec3 {
        let last = &self.nodes[self.nodes.len() - 1];
        last.pos + last.rot * self.eff_rel.pos
    }

    /// Point `i` of `points`.
    fn point(&self, i: usize, carried: bool) -> Vec3 {
        if carried && i > 0 && i + 1 >= self.nodes.len() { self.end() } else { self.nodes[i].pos }
    }

    /// The points the positional solve moves: the joints, and for Position
    /// the effector itself in place of the last joint, which keeps its
    /// Transform and so rides rigidly on the segment above it.
    fn points(&self, carried: bool) -> Vec<Vec3> {
        let mut p: Vec<Vec3> = self.nodes.iter().map(|n| n.pos).collect();
        if carried {
            let last = p.len() - 1;
            let end = self.end();
            if last == 0 {
                p.push(end);
            } else {
                p[last] = end;
            }
        }
        p
    }

    /// The way the limb bends by itself, in the world: an elbow points to
    /// the back of its upper arm, a knee to the front of its upper leg.
    fn natural(&self) -> Option<Vec3> {
        let part = self.nodes[0].rot * self.links[0].c1.rot.transpose();
        Some(match self.limb? {
            Limb::Arm => part * Vec3::Z,
            Limb::Leg => part * Vec3::NEG_Z,
        })
    }

    /// Brings the chain's end to `goal`; `carried` as in `points`.
    fn reach(&mut self, goal: Vec3, pole: Option<Vec3>, carried: bool) {
        for (l, lim) in self.links.iter_mut().zip(&self.limits) {
            if let Some(lim) = lim {
                l.t.rot = lim.clamp(l.t.rot);
            }
        }
        self.place(0);
        let mut pts = self.points(carried);
        let m = pts.len();
        if m < 2 {
            return;
        }
        let lens: Vec<f32> = pts.windows(2).map(|w| w[1].distance(w[0])).collect();
        let total: f32 = lens.iter().sum();
        if total < 1e-5 {
            return;
        }
        let base = pts[0];
        // An unreachable goal stretches the chain to REACH; a single
        // segment only points.
        let to = goal - base;
        let goal = if m > 2 && to.length() > total * REACH { base + to.normalize() * total * REACH } else { goal };
        let seg = |i: usize| (0..i + 1).fold(0.0, |s, k| s + lens[k]);
        let old_axis = (pts[m - 1] - base).try_normalize().or_else(|| (pts[1] - base).try_normalize()).unwrap_or(Vec3::NEG_Y);
        let axis = (goal - base).try_normalize().unwrap_or(old_axis);
        let mut bend = Vec3::ZERO;
        let mut swing = Quat::from_rotation_arc(old_axis, axis);
        if m > 2 {
            // Where the chain bends now: its joints' offset from the line.
            let across = |v: Vec3, axis: Vec3| v - axis * v.dot(axis);
            let mut off: Vec3 = pts[1..m - 1].iter().map(|p| across(*p - base, old_axis)).sum::<Vec3>() / (m - 2) as f32;
            match self.natural().and_then(|n| across(n, old_axis).try_normalize()) {
                // A limb never bends the wrong way, and a straight one
                // starts the right way.
                Some(n) => off += n * (total * mech::IK_BEND_START - off.dot(n).min(0.0)),
                None if off.length() < total * mech::IK_STRAIGHT => {
                    // A straight chain has to leave its line somewhere: to
                    // the back (else the right) of its first joint.
                    let f = self.nodes[0].rot;
                    let side = if (f * Vec3::Z).dot(old_axis).abs() < 0.9 { f * Vec3::Z } else { f * Vec3::X };
                    off = across(side, old_axis).normalize_or_zero();
                }
                None => {}
            }
            let old_bend = off.normalize_or_zero();
            let carried_bend = across(swing * old_bend, axis).normalize_or_zero();
            bend = pole.and_then(|p| across(p - base, axis).try_normalize()).unwrap_or(carried_bend);
            if old_bend != Vec3::ZERO && bend != Vec3::ZERO {
                // The whole chain turns, so its hinges keep their axes.
                let frame = |a: Vec3, b: Vec3| Mat3::from_cols(a, b, a.cross(b));
                swing = Quat::from_mat3(&ortho(frame(axis, bend) * frame(old_axis, old_bend).transpose()));
            }
        }
        for p in &mut pts[1..] {
            *p = base + swing * (*p - base);
        }
        self.turn_held(0, swing);
        if m == 3 {
            // Two segments: the triangle.
            let (a, b) = (lens[0], lens[1]);
            let c = goal.distance(base).clamp((a - b).abs(), a + b).max(1e-5);
            let x = ((a * a + c * c - b * b) / (2.0 * c)).clamp(-a, a);
            pts[1] = base + axis * x + bend * (a * a - x * x).max(0.0).sqrt();
            pts[2] = goal;
        } else if m > 3 {
            let straight = pts[1..m - 1].iter().all(|p| {
                let v = *p - base;
                (v - axis * v.dot(axis)).length() < total * mech::IK_BEND_START
            });
            if straight {
                for i in 1..m - 1 {
                    let along = seg(i - 1) / total;
                    pts[i] += bend * (total * 4.0 * mech::IK_BEND_START * (std::f32::consts::PI * along).sin());
                }
            }
            fabrik(&mut pts, &lens, goal);
        }
        for i in 0..m - 1 {
            let (at, next) = (self.point(i, carried), self.point(i + 1, carried));
            let (Some(a), Some(b)) = ((next - at).try_normalize(), (pts[i + 1] - at).try_normalize()) else {
                continue;
            };
            self.turn_held(i, Quat::from_rotation_arc(a, b));
        }
        if m > 2 && self.limits[..m - 1].iter().any(Option::is_some) {
            self.settle(goal, bend, carried);
        }
    }

    /// Inside its limits a joint may stop short of its place: each joint in
    /// turn brings the end nearer (cyclic coordinate descent), the first ones
    /// also keeping the bend's side. The nearest pose found is kept. A round
    /// that brings the end no nearer ends its half: a goal out of reach would
    /// otherwise cost every round.
    fn settle(&mut self, goal: Vec3, bend: Vec3, carried: bool) {
        // (`points` has one more than the joints when a single joint carries.)
        let m = self.points(carried).len();
        let miss = |c: &Chain| c.point(m - 1, carried).distance(goal);
        let turns = |c: &Chain| c.links.iter().map(|l| l.t.rot).collect::<Vec<Mat3>>();
        let mut best = (miss(self), turns(self));
        let (mut last, mut keep_side) = (best.0, true);
        for pass in 0..mech::IK_LIMIT_PASSES {
            if best.0 < 1e-3 {
                break;
            }
            keep_side &= pass < mech::IK_LIMIT_PASSES / 2;
            let base = self.point(0, carried);
            if keep_side {
                if let Some(axis) = (self.point(m - 1, carried) - base).try_normalize() {
                    let v = self.point(m / 2, carried) - base;
                    let (a, b) = (v - axis * v.dot(axis), bend - axis * bend.dot(axis));
                    if let (Some(a), Some(b)) = (a.try_normalize(), b.try_normalize()) {
                        self.turn_held(0, Quat::from_axis_angle(axis, a.cross(b).dot(axis).atan2(a.dot(b))));
                    }
                }
            }
            for i in (0..m - 1).rev() {
                let (at, end) = (self.point(i, carried), self.point(m - 1, carried));
                if let (Some(a), Some(b)) = ((end - at).try_normalize(), (goal - at).try_normalize()) {
                    self.turn_held(i, Quat::from_rotation_arc(a, b));
                }
            }
            let now = miss(self);
            if now < best.0 {
                best = (now, turns(self));
            }
            if (last - now).abs() < mech::IK_SETTLED {
                if !keep_side {
                    break;
                }
                keep_side = false;
            }
            last = now;
        }
        for (l, rot) in self.links.iter_mut().zip(best.1) {
            l.t.rot = rot;
        }
        self.place(0);
    }

    /// Points the effector's -Z axis at `at`, every joint taking an even
    /// share of what is left; joints a limit stops leave theirs to the next
    /// round.
    fn look(&mut self, at: Vec3) {
        let n = self.links.len();
        let rounds = if self.limits.iter().any(Option::is_some) { mech::IK_LIMIT_PASSES } else { 2 };
        let mut before = f32::MIN;
        for _ in 0..rounds {
            let mut left = 0.0f32;
            for i in 0..n {
                let e = mul(&self.nodes[n - 1], &self.eff_rel);
                let look = (e.rot * Vec3::NEG_Z).normalize_or_zero();
                let Some(want) = (at - e.pos).try_normalize() else { return };
                if i == 0 {
                    left = look.dot(want);
                    if left > 1.0 - 1e-7 {
                        break;
                    }
                }
                let full = Quat::from_rotation_arc(look, want);
                self.turn_held(i, Quat::IDENTITY.slerp(full, 1.0 / (n - i) as f32));
            }
            // (There, or its limits let it no nearer.)
            if left > 1.0 - 1e-7 || (left - before).abs() < 1e-7 {
                break;
            }
            before = left;
        }
    }
}

/// The world frame of a Target or Pole: anything with a place in the world
/// (documented: BasePart, Attachment, Bone, Motor6D).
fn place_of(d: &Document, r: Ref) -> Option<Xform> {
    let class = d.class_of(r)?;
    if doc::is_a(&class, "BasePart") {
        Some(cf_or(d, r, ukey!("CFrame")))
    } else if doc::is_a(&class, "Attachment") {
        roblox_editor_core::attachment::world(d, r, true)
    } else if crate::rig::is_animated_joint(&class) {
        let (_, p1, _, c1) = roblox_editor_core::body::joint_frames(d, r)?;
        Some(mul(&cf_or(d, p1, ukey!("CFrame")), &c1))
    } else if doc::is_a(&class, "Model") {
        Some(cf_or(d, refp(d, r, ukey!("PrimaryPart"))?, ukey!("CFrame")))
    } else {
        None
    }
}

/// FABRIK on joint positions: `pts[0]` stays, the last goes to `goal`.
fn fabrik(pts: &mut [Vec3], lens: &[f32], goal: Vec3) {
    let n = pts.len();
    let base = pts[0];
    for _ in 0..mech::IK_FABRIK_PASSES {
        if pts[n - 1].distance(goal) < 1e-4 {
            break;
        }
        pts[n - 1] = goal;
        for i in (0..n - 1).rev() {
            pts[i] = pts[i + 1] + (pts[i] - pts[i + 1]).normalize_or_zero() * lens[i];
        }
        pts[0] = base;
        for i in 0..n - 1 {
            pts[i + 1] = pts[i] + (pts[i + 1] - pts[i]).normalize_or_zero() * lens[i];
        }
    }
}

/// Per-control state kept between frames.
#[derive(Default, Clone, Debug)]
pub struct IkState {
    pub raw: Option<Xform>,
    pub smoothed: Option<Xform>,
    pub vel: Vec3,
}

/// The Animator whose rig the control poses: it only has an effect in a
/// Humanoid or AnimationController with one.
pub fn animator_of(d: &Document, ik: Ref) -> Option<Ref> {
    let p = d.dom.get_by_ref(d.dom.get_by_ref(ik)?.parent())?;
    if !matches!(p.class.as_str(), "Humanoid" | "AnimationController") {
        return None;
    }
    p.children().iter().copied().find(|c| d.dom.get_by_ref(*c).is_some_and(|i| i.class == "Animator"))
}

/// Solves one control; returns the joints' new Transforms.
pub fn solve(d: &Document, rigs: &mut Rigs, ik: Ref, st: &mut IkState, dt: f32) -> Option<Vec<(Ref, Xform)>> {
    if !d.exists(ik) || matches!(d.prop_key(ik, ukey!("Enabled")), Some(Variant::Bool(false))) || animator_of(d, ik).is_none() {
        return None;
    }
    let target = mul(&place_of(d, refp(d, ik, ukey!("Target"))?)?, &cf_or(d, ik, ukey!("Offset")));
    let mut chain = Chain::find(d, rigs, ik)?;
    let before: Vec<Xform> = chain.links.iter().map(|l| l.t).collect();
    let weight = num(d, ik, ukey!("Weight"), 1.0).clamp(0.0, 1.0);
    let smooth_time = num(d, ik, ukey!("SmoothTime"), 0.05).max(0.0);
    // Enum.IKControlType: Transform 0, Position 1, Rotation 2, LookAt 3.
    let kind = match d.prop_key(ik, ukey!("Type")) {
        Some(Variant::Enum(e)) => e.to_u32(),
        _ => 0,
    };
    let last = chain.nodes[chain.links.len() - 1];
    let eff_rel = chain.eff_rel;
    let eff_world = mul(&last, &eff_rel);
    // Raw final target (Studio 0.748):
    // - LookAt: world target position with identity rotation.
    // - Rotation: current effector position with target rotation, carried back to last node.
    // - Position: target position with current effector rotation, carried back to last node.
    // - Transform: target position & rotation, carried back to last node.
    // For Position/Transform/Rotation, Weight blends raw from current last-node frame to target.
    let raw = if kind == 3 {
        Xform { pos: target.pos, rot: Mat3::IDENTITY }
    } else {
        let want_pos = if kind == 2 { eff_world.pos } else { target.pos };
        let want_rot = if kind == 1 { eff_world.rot } else { target.rot };
        let full = mul(&Xform { pos: want_pos, rot: want_rot }, &eff_rel.inverse());
        if weight < 1.0 { xf_lerp(&last, &full, weight) } else { full }
    };
    st.raw = Some(raw);
    // Smoothing (SmoothDamp, ω = 2 / SmoothTime).
    let goal = match (st.smoothed, smooth_time > 1e-6 && dt > 0.0) {
        (Some(prev), true) => {
            let omega = 2.0 / smooth_time;
            let x = omega * dt;
            let e = 1.0 / (1.0 + x + 0.48 * x * x + 0.235 * x * x * x);
            let change = prev.pos - raw.pos;
            let temp = (st.vel + change * omega) * dt;
            st.vel = (st.vel - temp * omega) * e;
            let pos = raw.pos + (change + temp) * e;
            let rot = rot_lerp(prev.rot, raw.rot, 1.0 - e * (1.0 + x));
            Xform { pos, rot }
        }
        _ => {
            st.vel = Vec3::ZERO;
            raw
        }
    };
    st.smoothed = Some(goal);
    let pole = refp(d, ik, ukey!("Pole")).and_then(|p| place_of(d, p)).map(|x| x.pos);
    match kind {
        3 => chain.look(goal.pos),
        1 => chain.reach(mul(&goal, &eff_rel).pos, pole, true),
        2 => chain.face(goal.rot),
        _ => {
            chain.reach(goal.pos, pole, false);
            chain.face(goal.rot);
        }
    }
    let out: Vec<(Ref, Xform)> = chain
        .links
        .iter()
        .zip(&before)
        .map(|(l, o)| {
            let t = Xform { pos: l.t.pos, rot: ortho(l.t.rot) };
            (l.motor, if kind == 3 { xf_lerp(o, &t, weight) } else { t })
        })
        .collect();
    out.iter().all(|(_, t)| t.rot.is_finite() && t.pos.is_finite()).then_some(out)
}

/// IKControl getters (Studio's numbers in edit mode too).
pub fn getter(lua: &Lua, d: &Document, ik: Ref, st: Option<&IkState>, name: &str, index: i64) -> mlua::Result<Value> {
    let cfv = |x: Xform| -> mlua::Result<Value> {
        mlua::IntoLua::into_lua(crate::ltypes::LCFrame(x), lua)
    };
    match name {
        "GetRawFinalTarget" => return cfv(st.and_then(|s| s.raw).unwrap_or_else(ident)),
        "GetSmoothedFinalTarget" => return cfv(st.and_then(|s| s.smoothed).unwrap_or_else(ident)),
        _ => {}
    }
    let mut rigs = Rigs::default();
    rigs.begin(d);
    let Some(chain) = Chain::find(d, &mut rigs, ik) else {
        return match name {
            "GetChainCount" => Ok(Value::Integer(0)),
            "GetChainLength" => Ok(Value::Number(0.0)),
            _ => cfv(ident()),
        };
    };
    let ns = &chain.nodes;
    let count = ns.len().saturating_sub(1);
    match name {
        "GetChainCount" => Ok(crate::lua_int(count as i64)),
        "GetChainLength" => Ok(Value::Number(
            ns.windows(2).map(|w| (w[1].pos - w[0].pos).length() as f64).sum(),
        )),
        "GetNodeWorldCFrame" | "GetNodeLocalCFrame" => {
            if index < 1 || index as usize > ns.len() {
                return cfv(ident());
            }
            let i = index as usize - 1;
            if name == "GetNodeWorldCFrame" {
                cfv(ns[i])
            } else {
                let parent = if i == 0 { chain.base } else { ns[i - 1] };
                cfv(mul(&parent.inverse(), &ns[i]))
            }
        }
        _ => Ok(Value::Nil),
    }
}

/// IKControls in solving order: by Priority, ties in the given order.
pub fn by_priority(d: &Document, iks: &[Ref]) -> Vec<Ref> {
    let mut v: Vec<(i32, Ref)> = iks
        .iter()
        .map(|r| (num(d, *r, ukey!("Priority"), 0.0) as i32, *r))
        .collect();
    v.sort_by_key(|(p, _)| *p);
    v.into_iter().map(|(_, r)| r).collect()
}

pub fn to_variant(x: &Xform) -> Variant {
    Variant::CFrame(CFrame::from(x.to_cframe()))
}
