//! DragDetector drags (the server's half; the editor routes Play's mouse
//! here through play_drag.rs). Measured in Studio 0.705 (offline Studio, Play,
//! mouse drags on the 3D view; checks/parity/world.md "DragDetector"):
//!
//! - DragStart(player, cursorRay, viewFrame, hitFrame, clickedPart, nil,
//!   isModeSwitchKeyDown), DragContinue(player, cursorRay, viewFrame, nil,
//!   isModeSwitchKeyDown) once per cursor move, DragEnd(player). The client
//!   fires them first, the server with the same arguments. The cursor ray
//!   starts 0.1 stud in front of the camera and is 2048 long; hitFrame sits
//!   on the hit with its Y axis along the surface normal.
//! - On the server DragFrame is reset at DragStart and updated before each
//!   DragContinue fires (the client sees it a step later). Without a
//!   ReferenceInstance the reference frame is the world; Axis comes from
//!   Orientation (YXZ degrees, default (0, 180, 90) → +Y).
//! - TranslatePlane: the cursor ray against the plane through the hit,
//!   normal Axis; TranslateLine: the closest point on the Axis line through
//!   the hit; TranslateViewPlane: the plane through the hit facing the
//!   camera; Plane/Line OrLine/OrPlane switch while KeyboardModeSwitchKeyCode
//!   (LeftControl) or a controller's GamepadModeSwitchKeyCode (ButtonR1) is
//!   held; BestForDevice is TranslatePlaneOrLine for a mouse or a controller
//!   and TranslatePlane for a finger. RotateAxis: the signed angle about the Axis line through the
//!   pivot from the hit to the ray's point on the plane through the hit;
//!   RotateTrackball: the shortest arc on the sphere about the pivot
//!   through the hit. Where the ray misses the sphere, the arc to its rim
//!   goes on by TrackballRadialPullFactor of the way the cursor went out past
//!   it and TrackballRollFactor of the turn about the view: the parts are the
//!   reference page's, their amounts estimates.
//!   Scriptable: SetDragStyleFunction's function (cursor ray → world pivot
//!   or nil); without one Studio's server fires no DragContinue.
//! - Constraint functions (AddConstraintFunction) see the proposed
//!   DragFrame in priority order (higher last, so it wins).
//!   Min/MaxDragTranslation and Min/MaxDragAngle clamp where the maximum is
//!   the greater.
//! - ResponseStyle Geometric moves the pivot (PivotTo); an unanchored part
//!   is anchored for the drag (before DragStart) and restored (before
//!   DragEnd). Physical pulls an unanchored part's grab point toward its
//!   goal (physics::live drag goal: Responsiveness, MaxForce, at the centre
//!   of mass with ApplyAtCenterOfMass; rotation styles also turn it,
//!   MaxTorque); anchored ones move geometrically. Custom moves nothing.
//! - PermissionPolicy Nobody refuses, Scriptable asks the function
//!   (player, part). MaxActivationDistance (32) from the character, as a
//!   ClickDetector.
//! - RunLocally: all of it runs on the client instead, for that player alone,
//!   and nothing goes to the server (ui/3D-drag-detectors "Replication").
//! - Every finger, and the cursor, of every player has a drag of its own; a
//!   detector somebody drags takes no second one (an estimate).
//! - A drag ends (DragEnd) when its detector is disabled or its part leaves
//!   the world, and when its player leaves (estimates).

use std::cell::RefCell;
use std::collections::HashMap;

use glam::{Mat3, Quat, Vec3};
use mlua::{Lua, Value};
use rbx_dom_weak::types::{Ref, Variant};

use super::util::*;
use roblox_editor_core::doc;
use crate::ltypes::*;
use roblox_editor_core::math::Xform;
use crate::runtime::*;

/// What drags: a player's cursor, or one of the player's fingers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Hand {
    pub player: Ref,
    pub finger: Option<u32>,
}

/// A drag in progress.
#[derive(Clone)]
struct Drag {
    det: Ref,
    part: Ref,
    pivot_inst: Ref,
    start_pivot: Xform,
    /// The clicked part's CFrame at the start.
    part_start: Xform,
    hit: Vec3,
    reference: Xform,
    /// Anchored before a Geometric drag of an unanchored part.
    restore_anchor: Option<bool>,
    physical: bool,
    touch: bool,
    frame: Xform,
    /// RotateTrackball: where the last ray met the ball, and the turn so far.
    ball: Vec3,
    past: f32,
    turn: Quat,
    /// It has been off the ball: it goes on from how that left it.
    rolled: bool,
}

/// The cursor of a drag: its ray, the camera, and the device's part in it.
pub struct Pointing<'a> {
    pub ray: &'a LRay,
    pub view: Xform,
    /// The detector's mode switch key is held.
    pub mode: bool,
    pub touch: bool,
}

thread_local! {
    /// By document and hand.
    static DRAGS: RefCell<HashMap<(u64, Hand), Drag>> = RefCell::new(HashMap::new());
}

const IDENT: Xform = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };

/// The DragDetector a press on `part` reaches: a child of the part or of a
/// Model / folder above it (below Workspace), enabled.
pub fn detector_for(d: &doc::Document, part: Ref) -> Option<Ref> {
    let ws = d.workspace()?;
    let mut cur = part;
    while cur.is_some() && cur != ws {
        let inst = d.dom.get_by_ref(cur)?;
        if let Some(c) = inst.children().iter().copied().find(|c| d.class_of(*c).is_some_and(|k| k == "DragDetector")) {
            return boolp(d, c, "Enabled", true).then_some(c);
        }
        cur = inst.parent();
    }
    None
}

/// Whether `player` is still in the game (a destroyed one lingers, unparented).
fn present(d: &doc::Document, player: Ref) -> bool {
    d.dom.get_by_ref(player).is_some_and(|p| p.parent().is_some())
}

/// Whether a drag of `part` by `det` can go on: the part is in the world, and
/// the detector above it and enabled.
pub fn holds(d: &doc::Document, det: Ref, part: Ref) -> bool {
    let owner = d.dom.get_by_ref(det).map(|i| i.parent());
    owner.is_some_and(|o| o == part || d.is_ancestor(o, part)) && in_workspace(d, part) && boolp(d, det, "Enabled", true)
}

/// The hit frame Studio passes: the hit point, Y along the surface normal.
pub fn hit_frame(hit: Vec3, normal: Vec3) -> Xform {
    let n = normal.normalize_or(Vec3::Y);
    let q = if n.dot(Vec3::Y) < -0.9999 { Quat::from_rotation_x(std::f32::consts::PI) } else { Quat::from_rotation_arc(Vec3::Y, n) };
    Xform { pos: hit, rot: Mat3::from_quat(q) }
}

/// Studio's cursor ray: from 0.1 stud in front of the eye, 2048 long.
pub fn cursor_ray(origin: Vec3, dir: Vec3) -> LRay {
    let d = dir.normalize_or(Vec3::NEG_Z);
    LRay { origin: origin + d * 0.1, direction: d * 2048.0 }
}

fn ray_value(lua: &Lua, r: &LRay) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(r.clone())?))
}

/// The arguments of one event, as Studio passes them.
pub fn event_args(
    lua: &Lua,
    ev: &str,
    player: Ref,
    ray: &LRay,
    view: Xform,
    hit: Option<(Xform, Ref)>,
    mode: bool,
) -> mlua::Result<Vec<Value>> {
    let p = inst_value(lua, player)?;
    Ok(match ev {
        "DragStart" => {
            let (hf, part) = hit.unwrap_or((IDENT, Ref::none()));
            vec![p, ray_value(lua, ray)?, cframe(lua, view)?, cframe(lua, hf)?, inst_value(lua, part)?, Value::Nil, Value::Boolean(mode)]
        }
        "DragContinue" => vec![p, ray_value(lua, ray)?, cframe(lua, view)?, Value::Nil, Value::Boolean(mode)],
        _ => vec![p],
    })
}

fn enum_or(d: &doc::Document, r: Ref, k: &str, def: u32) -> u32 {
    roblox_editor_render::scene::enum_u32(d.prop(r, k)).unwrap_or(def)
}

/// The reference frame now (GetReferenceFrame's rule).
pub fn reference_frame(w: &World, det: Ref) -> Xform {
    let d = w.d();
    match refp(d, det, "ReferenceInstance") {
        Some(r) if d.class_of(r).is_some_and(|c| c == "Attachment" || c == "Bone") => attachment_world(d, r).unwrap_or(IDENT),
        Some(r) if is_part(d, r) => xf(d, r, "CFrame").unwrap_or(IDENT),
        Some(r) if d.class_of(r).is_some_and(|c| doc::is_a(&c, "PVInstance")) => model_pivot(w, r),
        _ => IDENT,
    }
}

/// Axis and SecondaryAxis in the reference frame, from Orientation (YXZ).
fn axes(d: &doc::Document, det: Ref) -> (Vec3, Vec3) {
    let o = v3p(d, det, "Orientation").unwrap_or(Vec3::new(0.0, 180.0, 90.0)) * (std::f32::consts::PI / 180.0);
    let r = Mat3::from_rotation_y(o.y) * Mat3::from_rotation_x(o.x) * Mat3::from_rotation_z(o.z);
    (r * Vec3::X, r * Vec3::Y)
}

/// The keys that switch `det`'s mode of motion: a keyboard's and a controller's.
pub fn mode_keys(d: &doc::Document, det: Ref) -> [String; 2] {
    let name = |k: &str, default: &str| {
        roblox_editor_render::scene::enum_u32(d.prop(det, k))
            .and_then(|v| doc::enum_item_name("KeyCode", v))
            .unwrap_or_else(|| default.to_string())
    };
    [name("KeyboardModeSwitchKeyCode", "LeftControl"), name("GamepadModeSwitchKeyCode", "ButtonR1")]
}

/// A press on `part` (hit at `hit`, surface `normal`) starts a drag
/// if a DragDetector takes it. Returns the detector.
pub fn start(lua: &Lua, part: Ref, hand: Hand, at: &Pointing, hit: Vec3, normal: Vec3) -> mlua::Result<Option<Ref>> {
    end(lua, hand)?;
    let player = hand.player;
    let (det, policy) = {
        let w = world(lua)?;
        let d = w.d();
        let Some(det) = detector_for(d, part) else { return Ok(None) };
        let taken = DRAGS.with(|m| m.borrow().iter().any(|((id, by), drag)| *id == d.id && drag.det == det && present(d, by.player)));
        if taken {
            return Ok(None);
        }
        (det, enum_or(d, det, "PermissionPolicy", 1))
    };
    match policy {
        0 => return Ok(None),
        2 => {
            let id = world(lua)?.d().id;
            let f = super::misc::drag_fn(id, det, "SetPermissionPolicyFunction");
            let ok = match f {
                Some(f) => f.call::<Value>((inst_value(lua, player)?, inst_value(lua, part)?)).map(|v| v.as_boolean() == Some(true)).unwrap_or(false),
                None => false,
            };
            if !ok {
                return Ok(None);
            }
        }
        _ => {}
    }
    let (drag, unanchored_geo) = {
        let w = world(lua)?;
        let d = w.d();
        let parent = d.dom.get_by_ref(det).map(|i| i.parent()).unwrap_or_else(Ref::none);
        let pivot_inst = if d.class_of(parent).is_some_and(|c| doc::is_a(&c, "PVInstance")) { parent } else { part };
        let start_pivot = if is_part(d, pivot_inst) { part_pivot(d, pivot_inst).unwrap_or(IDENT) } else { model_pivot(&w, pivot_inst) };
        let response = enum_or(d, det, "ResponseStyle", 1);
        let anchored = boolp(d, part, "Anchored", false);
        let physical = response == 1 && !anchored;
        let unanchored_geo = response == 0 && !anchored;
        (
            Drag {
                det,
                part,
                pivot_inst,
                start_pivot,
                part_start: xf(d, part, "CFrame").unwrap_or(IDENT),
                hit,
                reference: reference_frame(&w, det),
                restore_anchor: unanchored_geo.then_some(false),
                physical,
                touch: at.touch,
                frame: IDENT,
                ball: hit - start_pivot.pos,
                past: 0.0,
                turn: Quat::IDENTITY,
                rolled: false,
            },
            unanchored_geo,
        )
    };
    if unanchored_geo {
        store_prop(lua, part, "Anchored", Variant::Bool(true))?;
    }
    store_prop(lua, det, "DragFrame", Variant::CFrame(IDENT.to_cframe()))?;
    let id = world(lua)?.d().id;
    DRAGS.with(|m| m.borrow_mut().insert((id, hand), drag));
    // Studio runs the motion (style function, constraint functions) for the
    // press itself: DragFrame is set when DragStart fires.
    apply_motion(lua, hand, at)?;
    let args = event_args(lua, "DragStart", player, at.ray, at.view, Some((hit_frame(hit, normal), part)), at.mode)?;
    world(lua)?.fire(det, "DragStart", args);
    Ok(Some(det))
}

fn plane_hit(o: Vec3, d: Vec3, p: Vec3, n: Vec3) -> Option<Vec3> {
    let den = n.dot(d);
    if den.abs() < 1e-6 {
        return None;
    }
    let t = n.dot(p - o) / den;
    (t > 0.0).then(|| o + d * t)
}

/// The closest point on the line (p, a) to the ray.
fn line_point(o: Vec3, d: Vec3, p: Vec3, a: Vec3) -> f32 {
    let w0 = p - o;
    let b = a.dot(d);
    let (dd, e) = (a.dot(w0), d.dot(w0));
    let den = 1.0 - b * b;
    if den.abs() < 1e-6 {
        return 0.0;
    }
    (b * e - dd) / den
}

/// Where a ray meets the ball of radius `r` about `c`, from `c`; past its
/// rim, the rim's point towards the cursor and how far past it is in radii.
fn trackball(o: Vec3, d: Vec3, c: Vec3, r: f32) -> (Vec3, f32) {
    let oc = o - c;
    let b = oc.dot(d);
    let disc = b * b - (oc.dot(oc) - r * r);
    if disc >= 0.0 {
        return (o + d * (-b - disc.sqrt()) - c, 0.0);
    }
    let out = oc - d * b;
    (out.normalize_or(Vec3::Y) * r, out.length() / r - 1.0)
}

/// The turn of a ball whose grabbed point goes from `from` to `to`, `past` its
/// rim (0 on the ball) as the cursor leaves it: on the ball the shortest arc;
/// past it `roll` of the turn about the line of sight, and `pull` of rolling
/// out after the cursor.
fn ball_turn(from: (Vec3, f32), to: (Vec3, f32), sight: Vec3, pull: f32, roll: f32) -> Quat {
    let arc = |a: Vec3, b: Vec3| Quat::from_rotation_arc(a.normalize_or(Vec3::Y), b.normalize_or(Vec3::Y));
    let off = from.1 > 0.0 && to.1 > 0.0;
    let about = if off { Quat::IDENTITY.slerp(arc(from.0, to.0), roll.clamp(0.0, 1.0)) } else { arc(from.0, to.0) };
    // (rolling out as it leaves the ball, and back as it returns)
    let out = (-sight).cross(if to.1 > 0.0 { to.0 } else { from.0 }).normalize_or_zero();
    if out == Vec3::ZERO {
        return about;
    }
    Quat::from_axis_angle(out, (to.1 - from.1) * pull.clamp(0.0, 1.0)) * about
}

/// The cursor moved. Computes the new DragFrame, moves, fires.
pub fn motion(lua: &Lua, hand: Hand, at: &Pointing) -> mlua::Result<()> {
    let id = world(lua)?.d().id;
    let Some(dr) = DRAGS.with(|m| m.borrow().get(&(id, hand)).cloned()) else { return Ok(()) };
    if !apply_motion(lua, hand, at)? {
        return Ok(());
    }
    let args = event_args(lua, "DragContinue", hand.player, at.ray, at.view, None, at.mode)?;
    world(lua)?.fire(dr.det, "DragContinue", args);
    Ok(())
}

/// The new DragFrame for a cursor ray, applied (moves / goals). False when
/// a Scriptable detector has no style function (no motion, no event).
fn apply_motion(lua: &Lua, hand: Hand, at: &Pointing) -> mlua::Result<bool> {
    let &Pointing { ray, view, mode, .. } = at;
    let id = world(lua)?.d().id;
    let Some(dr) = DRAGS.with(|m| m.borrow().get(&(id, hand)).cloned()) else { return Ok(false) };
    let o = ray.origin;
    let dir = ray.direction.normalize_or(Vec3::NEG_Z);
    let (style, s) = {
        let w = world(lua)?;
        let d = w.d();
        if !holds(d, dr.det, dr.part) {
            drop(w);
            end(lua, hand)?;
            return Ok(false);
        }
        let (a, _) = axes(d, dr.det);
        let axis = (dr.reference.rot * a).normalize_or(Vec3::Y);
        let mut style = enum_or(d, dr.det, "DragStyle", 1);
        if style == 8 {
            style = if dr.touch { 1 } else { 2 };
        }
        let style = match (style, mode) {
            (2, false) | (3, true) => 1,
            (2, true) | (3, false) => 0,
            (s, _) => s,
        };
        let s = (axis, enum_or(d, dr.det, "ResponseStyle", 1), xf(d, dr.det, "DragFrame").unwrap_or(IDENT));
        (style, s)
    };
    let (axis, response, _) = s;
    // Proposed DragFrame (in world terms: translation, or rotation about the pivot).
    let proposed: Option<Xform> = match style {
        0 => Some(Xform { pos: axis * line_point(o, dir, dr.hit, axis), rot: Mat3::IDENTITY }),
        1 => plane_hit(o, dir, dr.hit, axis).map(|p| Xform { pos: p - dr.hit, rot: Mat3::IDENTITY }),
        4 => {
            let n = -view.rot.z_axis;
            plane_hit(o, dir, dr.hit, n).map(|p| Xform { pos: p - dr.hit, rot: Mat3::IDENTITY })
        }
        5 => plane_hit(o, dir, dr.hit, axis).map(|p| {
            let c = dr.start_pivot.pos;
            let flat = |v: Vec3| v - axis * axis.dot(v);
            let (r0, r1) = (flat(dr.hit - c), flat(p - c));
            let ang = r0.cross(r1).dot(axis).atan2(r0.dot(r1));
            Xform { pos: Vec3::ZERO, rot: Mat3::from_axis_angle(axis, ang) }
        }),
        6 => {
            let c = dr.start_pivot.pos;
            let r = (dr.hit - c).length().max(1e-3);
            let to = trackball(o, dir, c, r);
            let turn = if to.1 <= 0.0 && !dr.rolled {
                // (on the ball the grabbed point stays under the cursor)
                Quat::from_rotation_arc((dr.hit - c).normalize_or(Vec3::Y), to.0.normalize_or(Vec3::Y))
            } else {
                let (pull, roll) = {
                    let w = world(lua)?;
                    let d = w.d();
                    (f32p(d, dr.det, "TrackballRadialPullFactor", 1.0), f32p(d, dr.det, "TrackballRollFactor", 1.0))
                };
                let from = (dr.ball, dr.past);
                (ball_turn(from, to, dir, pull, roll) * dr.turn).normalize()
            };
            DRAGS.with(|m| {
                if let Some(e) = m.borrow_mut().get_mut(&(id, hand)) {
                    (e.ball, e.past, e.turn) = (to.0, to.1, turn);
                    e.rolled |= to.1 > 0.0;
                }
            });
            Some(Xform { pos: Vec3::ZERO, rot: Mat3::from_quat(turn) })
        }
        7 => {
            let f = super::misc::drag_fn(id, dr.det, "SetDragStyleFunction");
            let Some(f) = f else {
                // Studio's server sends no DragContinue without a function.
                return Ok(false);
            };
            let v: Value = f.call(ray_value(lua, ray)?)?;
            ud::<LCFrame>(&v).map(|c| {
                let goal = c.0;
                Xform { pos: goal.pos - dr.start_pivot.pos, rot: goal.rot * dr.start_pivot.rot.transpose() }
            })
        }
        _ => None,
    };
    let mut frame = proposed.unwrap_or(dr.frame);
    // Limits (only where Max is the greater), then the constraint functions.
    {
        let w = world(lua)?;
        let d = w.d();
        let lo = v3p(d, dr.det, "MinDragTranslation").unwrap_or(Vec3::ZERO);
        let hi = v3p(d, dr.det, "MaxDragTranslation").unwrap_or(Vec3::ZERO);
        let local = dr.reference.rot.transpose() * frame.pos;
        let mut c = local;
        for i in 0..3 {
            if lo[i] < hi[i] {
                c[i] = c[i].clamp(lo[i], hi[i]);
            }
        }
        frame.pos = dr.reference.rot * c;
        let (amin, amax) = (f32p(d, dr.det, "MinDragAngle", 0.0), f32p(d, dr.det, "MaxDragAngle", 0.0));
        if style == 5 && amin < amax {
            let (ax, ang) = Quat::from_mat3(&frame.rot).to_axis_angle();
            let sign = if ax.dot(axis) < 0.0 { -1.0 } else { 1.0 };
            let deg = (ang.to_degrees() * sign).clamp(amin, amax);
            frame.rot = Mat3::from_axis_angle(axis, deg.to_radians());
        }
    }
    for f in super::misc::drag_constraints(id, dr.det) {
        if let Ok(v) = f.call::<Value>(cframe(lua, frame)?) {
            if let Some(c) = ud::<LCFrame>(&v) {
                frame = c.0;
            }
        }
    }
    DRAGS.with(|m| {
        if let Some(e) = m.borrow_mut().get_mut(&(id, hand)) {
            e.frame = frame;
        }
    });
    store_prop(lua, dr.det, "DragFrame", Variant::CFrame(frame.to_cframe()))?;
    let goal = Xform { pos: dr.start_pivot.pos + frame.pos, rot: frame.rot * dr.start_pivot.rot };
    match response {
        2 => {}
        1 if dr.physical => {
            let (at_com, mf, mt, resp) = {
                let w = world(lua)?;
                let d = w.d();
                (
                    boolp(d, dr.det, "ApplyAtCenterOfMass", false),
                    f32p(d, dr.det, "MaxForce", 1e7),
                    f32p(d, dr.det, "MaxTorque", 1e4),
                    f32p(d, dr.det, "Responsiveness", 10.0),
                )
            };
            // Where the grab point (fixed in the part) should be, and the
            // part's goal orientation for rotation styles.
            let delta = mul(&goal, &dr.start_pivot.inverse());
            let rotate = matches!(style, 5 | 6 | 7);
            roblox_editor_physics::physics::live::set_drag(
                id,
                dr.det,
                Some(roblox_editor_physics::physics::live::DragGoal {
                    part: dr.part,
                    grab_local: dr.part_start.inverse().apply(dr.hit),
                    goal: delta.apply(dr.hit),
                    goal_rot: rotate.then(|| Quat::from_mat3(&(delta.rot * dr.part_start.rot)).normalize()),
                    max_force: mf,
                    max_torque: mt,
                    responsiveness: resp,
                    at_com,
                }),
            );
        }
        _ => pivot_to(lua, dr.pivot_inst, goal)?,
    }
    Ok(true)
}

/// `hand` let go (or the detector went away).
pub fn end(lua: &Lua, hand: Hand) -> mlua::Result<()> {
    let id = world(lua)?.d().id;
    let Some(dr) = DRAGS.with(|m| m.borrow_mut().remove(&(id, hand))) else { return Ok(()) };
    roblox_editor_physics::physics::live::set_drag(id, dr.det, None);
    let exists = world(lua)?.d().exists(dr.part);
    if let (Some(was), true) = (dr.restore_anchor, exists) {
        store_prop(lua, dr.part, "Anchored", Variant::Bool(was))?;
    }
    if world(lua)?.d().exists(dr.det) {
        let args = vec![inst_value(lua, hand.player)?];
        world(lua)?.fire(dr.det, "DragEnd", args);
    }
    Ok(())
}

/// Ends the drags of this document that cannot go on, also of a hand that
/// rests, and those of players who left.
pub fn end_lost(lua: &Lua) -> mlua::Result<()> {
    if DRAGS.with(|m| m.borrow().is_empty()) {
        return Ok(());
    }
    let lost: Vec<Hand> = {
        let w = world(lua)?;
        let d = w.d();
        DRAGS.with(|m| {
            let m = m.borrow();
            m.iter().filter(|((id, hand), dr)| *id == d.id && !(present(d, hand.player) && holds(d, dr.det, dr.part))).map(|((_, hand), _)| *hand).collect()
        })
    };
    lost.into_iter().try_for_each(|hand| end(lua, hand))
}

/// A Play world has stopped: its drags go with it.
pub fn forget(doc: u64) {
    DRAGS.with(|m| m.borrow_mut().retain(|(id, _), _| *id != doc));
}

/// Script: DragDetector:RestartDrag() — the drag starts again from where
/// the pivot is now (new start pivot and reference, DragFrame identity).
pub fn restart(lua: &Lua, det: Ref) -> mlua::Result<()> {
    let id = world(lua)?.d().id;
    let running = DRAGS.with(|m| m.borrow().iter().find(|((doc, _), dr)| *doc == id && dr.det == det).map(|((_, hand), dr)| (*hand, dr.clone())));
    let Some((hand, mut dr)) = running else { return Ok(()) };
    {
        let w = world(lua)?;
        let d = w.d();
        let now = if is_part(d, dr.pivot_inst) { part_pivot(d, dr.pivot_inst).unwrap_or(IDENT) } else { model_pivot(&w, dr.pivot_inst) };
        dr.hit = now.apply(dr.start_pivot.inverse().apply(dr.hit));
        dr.start_pivot = now;
        dr.reference = reference_frame(&w, det);
        dr.frame = IDENT;
        (dr.ball, dr.past, dr.turn) = (dr.hit - now.pos, 0.0, Quat::IDENTITY);
        dr.rolled = false;
    }
    store_prop(lua, det, "DragFrame", Variant::CFrame(IDENT.to_cframe()))?;
    DRAGS.with(|m| m.borrow_mut().insert((id, hand), dr));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{RunMode, Runtime, World};
    use rbx_dom_weak::InstanceBuilder;

    fn cursor(player: Ref) -> Hand {
        Hand { player, finger: None }
    }

    /// A script connects DragStart / DragContinue / DragEnd (twice each), the
    /// server state machine is driven through a press, two cursor moves and
    /// a release; each handler runs once per transition with the expected
    /// arguments, and nothing fires without a drag.
    #[test]
    fn drag_events_fire_once_per_transition_with_the_dump_arguments() {
        let mut d = doc::Document::new_place();
        let root = d.dom.root_ref();
        let ws = d.workspace().unwrap();
        let players = d.find_child(root, "Players").unwrap();
        let player = d.dom.insert(players, InstanceBuilder::new("Player").with_name("P1"));
        let part = d.dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("Box")
                .with_property("Anchored", true)
                .with_property(
                    "CFrame",
                    Xform { pos: Vec3::new(0.0, 5.0, 0.0), rot: Mat3::IDENTITY }.to_cframe(),
                ),
        );
        let det = d.dom.insert(part, InstanceBuilder::new("DragDetector").with_name("DragDetector"));
        let other = d.dom.insert(ws, InstanceBuilder::new("Part").with_name("Plain"));
        let sss = d.find_child(root, "ServerScriptService").unwrap();
        let s = d.dom.insert(
            sss,
            InstanceBuilder::new("Script").with_name("T").with_property(
                "Source",
                r#"
local det = workspace.Box.DragDetector
local p1 = game.Players.P1
det.DragStart:Connect(function(player, ray, view, hit, clicked, vr, mode, extra)
    print("start", player == p1, typeof(ray), typeof(view), typeof(hit), clicked == workspace.Box, vr == nil, typeof(mode), extra == nil)
end)
det.DragStart:Connect(function() print("start2") end)
det.DragContinue:Connect(function(player, ray, view, vr, mode, extra)
    print("continue", player == p1, typeof(ray), typeof(view), vr == nil, typeof(mode), extra == nil)
end)
det.DragContinue:Connect(function() print("continue2") end)
det.DragEnd:Connect(function(player, extra) print("end", player == p1, extra == nil) end)
det.DragEnd:Connect(function() print("end2") end)
"#
                .to_string(),
            ),
        );
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(s);
        rt.step(1.0 / 60.0);
        let lua = &rt.lua;
        let eye = Vec3::new(0.0, 10.0, 10.0);
        let ray = |to: Vec3| cursor_ray(eye, to - eye);
        let view = crate::ltypes::look_at(eye, Vec3::new(0.0, 5.0, 0.0), Vec3::Y);
        let hit = Vec3::new(0.0, 5.6, 0.0);
        motion(lua, cursor(player), &Pointing { ray: &ray(hit), view, mode: false, touch: false }).unwrap();
        end(lua, cursor(player)).unwrap();
        assert_eq!(start(lua, other, cursor(player), &Pointing { ray: &ray(hit), view, mode: false, touch: false }, hit, Vec3::Y).unwrap(), None);
        rt.step(1.0 / 60.0);
        assert_eq!(start(lua, part, cursor(player), &Pointing { ray: &ray(hit), view, mode: false, touch: false }, hit, Vec3::Y).unwrap(), Some(det));
        rt.step(1.0 / 60.0);
        motion(lua, cursor(player), &Pointing { ray: &ray(hit + Vec3::X), view, mode: false, touch: false }).unwrap();
        rt.step(1.0 / 60.0);
        // A frame with no cursor move: no DragContinue.
        rt.step(1.0 / 60.0);
        motion(lua, cursor(player), &Pointing { ray: &ray(hit + Vec3::X * 2.0), view, mode: false, touch: false }).unwrap();
        rt.step(1.0 / 60.0);
        end(lua, cursor(player)).unwrap();
        rt.step(1.0 / 60.0);
        // After the release nothing is being dragged.
        motion(lua, cursor(player), &Pointing { ray: &ray(hit), view, mode: false, touch: false }).unwrap();
        end(lua, cursor(player)).unwrap();
        rt.step(1.0 / 60.0);
        let out: Vec<String> = rt
            .leave()
            .output
            .into_iter()
            .map(|(_, t)| t.split("  —  ").next().unwrap_or_default().to_string())
            .collect();
        let count = |line: &str| out.iter().filter(|o| o.as_str() == line).count();
        assert_eq!(count("start true Ray CFrame CFrame true true boolean true"), 1, "{out:?}");
        assert_eq!(count("start2"), 1, "{out:?}");
        assert_eq!(count("continue true Ray CFrame true boolean true"), 2, "{out:?}");
        assert_eq!(count("continue2"), 2, "{out:?}");
        assert_eq!(count("end true true"), 1, "{out:?}");
        assert_eq!(count("end2"), 1, "{out:?}");
        assert_eq!(
            out.iter().filter(|o| o.starts_with("start") || o.starts_with("continue") || o.starts_with("end")).count(),
            8,
            "{out:?}"
        );
    }

    /// Two players drag two parts at once; a part somebody drags takes no
    /// second player; BestForDevice, the limits and the trackball's factors.
    #[test]
    fn players_drag_side_by_side() {
        let mut d = doc::Document::new_place();
        let root = d.dom.root_ref();
        let ws = d.workspace().unwrap();
        let players = d.find_child(root, "Players").unwrap();
        let [p1, p2] = ["P1", "P2"].map(|n| d.dom.insert(players, InstanceBuilder::new("Player").with_name(n)));
        let mut part = |x: f32, style: u32| {
            let at = Xform { pos: Vec3::new(x, 0.0, 0.0), rot: Mat3::IDENTITY };
            let part = d.dom.insert(ws, InstanceBuilder::new("Part").with_property("Anchored", true).with_property("CFrame", at.to_cframe()));
            let style = Variant::Enum(rbx_dom_weak::types::Enum::from_u32(style));
            (part, d.dom.insert(part, InstanceBuilder::new("DragDetector").with_property("DragStyle", style)))
        };
        let (a, best) = part(0.0, 8);
        let (b, ball) = part(10.0, 6);
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        let lua = &rt.lua;
        let view = crate::ltypes::look_at(Vec3::Y * 20.0, Vec3::ZERO, Vec3::Z);
        // Straight down on (x, z), so that a level plane moves by as much.
        let down = |x: f32, z: f32| cursor_ray(Vec3::new(x, 20.0, z), Vec3::NEG_Y);
        let step = |who: Ref, x: f32, z: f32, mode: bool| {
            motion(lua, cursor(who), &Pointing { ray: &down(x, z), view, mode, touch: true }).unwrap();
        };
        let begin = |part: Ref, who: Ref, at: Vec3| {
            start(lua, part, cursor(who), &Pointing { ray: &down(at.x, at.z), view, mode: false, touch: true }, at, Vec3::Y).unwrap()
        };
        let frame = |r: Ref| xf(world(lua).unwrap().d(), r, "CFrame").unwrap();
        assert_eq!(begin(a, p1, Vec3::Y), Some(best));
        assert_eq!(begin(a, p2, Vec3::Y), None, "somebody has it");
        assert_eq!(begin(b, p2, Vec3::new(10.0, 1.0, 0.0)), Some(ball));
        // (a finger has no second mode)
        step(p1, 3.0, 2.0, true);
        assert!((frame(a).pos - Vec3::new(3.0, 0.0, 2.0)).length() < 1e-3, "{:?}", frame(a).pos);
        step(p2, 11.0, 0.0, false);
        let rim = frame(b).rot;
        assert!((rim * Vec3::Y - Vec3::X).length() < 0.05, "{:?}", rim * Vec3::Y);
        store_prop(lua, ball, "TrackballRollFactor", Variant::Float32(1.0)).unwrap();
        // Half a radius out and back round a quarter: rolled out, and turned.
        step(p2, 11.5, 0.0, false);
        let out = frame(b).rot * rim.transpose();
        assert!((Quat::from_mat3(&out).to_axis_angle().1 - 0.5).abs() < 0.05, "{out:?}");
        let before = frame(b).rot;
        step(p2, 10.0, 1.5, false);
        let turned = frame(b).rot * before.transpose();
        assert!((turned * Vec3::X - Vec3::Z).length() < 0.05 && (turned * Vec3::Y - Vec3::Y).length() < 0.05, "{turned:?}");
        for (name, v) in [("MinDragTranslation", Vec3::splat(1.0)), ("MaxDragTranslation", Vec3::new(2.0, 0.0, 0.0))] {
            let v = rbx_dom_weak::types::Vector3::new(v.x, v.y, v.z);
            store_prop(lua, best, name, Variant::Vector3(v)).unwrap();
        }
        step(p1, 9.0, 0.5, false);
        assert!((frame(a).pos - Vec3::new(2.0, 0.0, 0.5)).length() < 1e-3, "only where Max > Min: {:?}", frame(a).pos);
        end(lua, cursor(p1)).unwrap();
        assert_eq!(begin(a, p2, Vec3::Y), Some(best), "free again");
        rt.leave();
    }

    /// Two fingers of one player and a finger of another each drag their own
    /// detector, two of them on one welded pair; the events name the right
    /// player; a drag whose detector, part or player goes ends by itself.
    #[test]
    fn fingers_drag_side_by_side_and_lose_what_goes() {
        let mut d = doc::Document::new_place();
        let root = d.dom.root_ref();
        let ws = d.workspace().unwrap();
        let players = d.find_child(root, "Players").unwrap();
        let [p1, p2] = ["P1", "P2"].map(|n| d.dom.insert(players, InstanceBuilder::new("Player").with_name(n)));
        let parts = [("A", 0.0), ("B", 10.0), ("C", 20.0)].map(|(name, x)| {
            let at = Xform { pos: Vec3::new(x, 0.0, 0.0), rot: Mat3::IDENTITY };
            let part = d.dom.insert(ws, InstanceBuilder::new("Part").with_name(name).with_property("CFrame", at.to_cframe()));
            let style = Variant::Enum(rbx_dom_weak::types::Enum::from_u32(0));
            (part, d.dom.insert(part, InstanceBuilder::new("DragDetector").with_name("D").with_property("ResponseStyle", style)))
        });
        let [(a, da), (b, db), (c, dc)] = parts;
        let scripts = d.find_child(root, "ServerScriptService").unwrap();
        let script = d.dom.insert(scripts, InstanceBuilder::new("Script").with_property("Source", r#"
local w = Instance.new("WeldConstraint") w.Part0, w.Part1, w.Parent = workspace.A, workspace.B, workspace.A
for _, p in {workspace.A, workspace.B, workspace.C} do
    for _, e in {"DragStart", "DragEnd"} do
        p.D[e]:Connect(function(who) print(p.Name, e, who.Name, p.Anchored) end)
    end
end
"#.to_string()));
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(d, RunMode::Run));
        rt.bind_globals().unwrap();
        rt.run_script(script);
        rt.step(1.0 / 60.0);
        let lua = &rt.lua;
        let view = crate::ltypes::look_at(Vec3::Y * 20.0, Vec3::ZERO, Vec3::Z);
        let on = |x: f32, f: &mut dyn FnMut(&Pointing)| {
            f(&Pointing { ray: &cursor_ray(Vec3::new(x, 20.0, 0.0), Vec3::NEG_Y), view, mode: false, touch: true });
        };
        let begin = |part: Ref, hand: Hand, x: f32| {
            let mut det = None;
            on(x, &mut |at| det = start(lua, part, hand, at, Vec3::new(x, 1.0, 0.0), Vec3::Y).unwrap());
            det
        };
        let x_of = |r: Ref| xf(world(lua).unwrap().d(), r, "CFrame").unwrap().pos.x;
        let free = |r: Ref| !boolp(world(lua).unwrap().d(), r, "Anchored", false);
        let [one, two] = [7, 9].map(|finger| Hand { player: p1, finger: Some(finger) });
        let other = Hand { player: p2, finger: Some(7) };
        assert_eq!(begin(a, one, 0.0), Some(da));
        assert_eq!(begin(a, two, 0.0), None, "one finger has it");
        assert_eq!(begin(c, two, 20.0), Some(dc));
        assert_eq!(begin(b, other, 10.0), Some(db), "the other half of the pair");
        on(22.0, &mut |at| motion(lua, two, at).unwrap());
        assert!((x_of(c) - 22.0).abs() < 1e-3 && x_of(a).abs() < 1e-3 && (x_of(b) - 10.0).abs() < 1e-3);
        end(lua, one).unwrap();
        assert!(free(a) && !free(b) && !free(c), "only its own part is let go");
        on(13.0, &mut |at| motion(lua, other, at).unwrap());
        assert!((x_of(b) - 13.0).abs() < 1e-3, "{}", x_of(b));

        store_prop(lua, dc, "Enabled", Variant::Bool(false)).unwrap();
        rt.step(1.0 / 60.0);
        assert!(free(c) && !free(b), "a disabled detector lets go under a resting finger");
        rt.apply_destroy(p2);
        rt.step(1.0 / 60.0);
        assert!(free(b), "so does a player who leaves");
        assert_eq!(begin(a, one, 0.0), Some(da));
        rt.apply_destroy(a);
        rt.step(1.0 / 60.0);
        assert!(DRAGS.with(|m| m.borrow().is_empty()));
        assert_eq!(begin(b, one, 13.0), Some(db), "the finger is free for another");
        end(lua, one).unwrap();
        rt.step(1.0 / 60.0);
        let out: Vec<String> = rt.leave().output.into_iter().map(|(_, t)| t.split("  —  ").next().unwrap_or_default().to_string()).collect();
        let expected = [
            "A DragStart P1 true", "C DragStart P1 true", "B DragStart P2 true", "A DragEnd P1 false", "C DragEnd P1 false",
            "B DragEnd P2 false", "A DragStart P1 true", "B DragStart P1 true", "B DragEnd P1 false",
        ];
        // (deferred: read once the step has run)
        let names = |l: &str| l.rsplit_once(' ').unwrap().0.to_string();
        assert_eq!(out.iter().map(|l| names(l)).collect::<Vec<_>>(), expected.map(names), "{out:?}");
    }
}
