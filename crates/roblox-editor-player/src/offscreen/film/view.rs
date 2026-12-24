//! What the camera sees of the actors, for the captions (which keep off
//! faces) and for checks: is the speaker in the picture, hidden, turned away.
use crate::game::Game;
use egui::{Pos2, Rect};
use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::body::{is_rigid_joint_inst, joint_enabled, joint_parts};
use roblox_editor_core::doc::{is_a, Document};
use roblox_editor_core::math::Xform;
use roblox_editor_core::mesh_bvh;
use roblox_editor_engine::env_probe::world_ray;
use roblox_editor_render::camera::Camera;
use roblox_editor_physics::query_shapes;
use roblox_editor_render::scene::{content_string, xform_of};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Points of the head looked at: the middle and four around it, as shares of
/// half its size to the right and up.
const POINTS: [[f32; 2]; 5] = [[0.0, 0.0], [-0.6, 0.0], [0.6, 0.0], [0.0, -0.6], [0.0, 0.6]];
/// Points of a mouth on the front of a head, as shares of its width and height.
const MOUTH: [[f32; 2]; 3] = [[-0.12, -0.28], [0.0, -0.28], [0.12, -0.28]];
/// Covered points that make a face hidden.
const HIDDEN: usize = 3;

#[derive(Clone)]
struct Part {
    xf: Xform,
    size: Vec3,
}

pub(super) fn entry(game: &Game, size: [u32; 2], watched: [&BTreeMap<String, String>; 2], t: f64) -> Value {
    let cam = &game.cam;
    let picture = Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32));
    let [actors, things] = watched.map(|names| -> serde_json::Map<String, Value> {
        names
            .iter()
            .filter_map(|(name, path)| Some((name.clone(), actor(game, picture, find(&game.doc, path)?)?)))
            .collect()
    });
    json!({
        "t": round(t, 1e4),
        "camera": camera(cam, 1e4),
        "actors": actors,
        "things": things,
    })
}

/// Where the camera stands, its axes and its field of view, to 1 in `fine`.
pub(super) fn camera(cam: &Camera, fine: f64) -> Value {
    let (right, up, back) = (cam.right(), cam.up(), -cam.forward());
    let cframe = [cam.pos.x, cam.pos.y, cam.pos.z, right.x, up.x, back.x, right.y, up.y, back.y, right.z, up.z, back.z];
    json!({ "cframe": cframe.map(|v| round(f64::from(v), fine)), "fov": round(f64::from(cam.fov_deg), 1e3) })
}

fn round(v: f64, by: f64) -> f64 {
    (v * by).round() / by
}

/// `Workspace.Cast.Mia` in the document drawn.
fn find(doc: &Document, path: &str) -> Option<Ref> {
    path.split('.').filter(|name| !name.is_empty() && *name != "game").try_fold(doc.dom.root_ref(), |at, name| {
        let children = doc.dom.get_by_ref(at)?.children();
        children.iter().copied().find(|c| doc.dom.get_by_ref(*c).is_some_and(|i| i.name == name))
    })
}

fn actor(game: &Game, picture: Rect, model: Ref) -> Option<Value> {
    let doc = &game.doc;
    let own: HashSet<Ref> = doc.dom.descendants_of(model).map(|i| i.referent()).collect();
    let is_part = |i: &rbx_dom_weak::Instance| is_a(&i.class, "BasePart");
    let parts = |drawn: bool| -> Vec<Part> {
        let of = doc.dom.descendants_of(model).filter(|i| is_part(i) && (!drawn || opaque(doc, i.referent())));
        of.filter_map(|i| part(doc, i.referent())).collect()
    };
    // What has no part that can be seen, such as the space an effect fills, is its parts.
    let seen = Some(parts(true)).filter(|seen| !seen.is_empty()).unwrap_or_else(|| parts(false));
    let head = doc.dom.descendants_of(model).find(|i| i.name == "Head" && is_part(i));
    let face_known = head.is_some();
    // Something without a head is looked at as a whole: its largest part.
    let head = match head {
        Some(head) => part(doc, head.referent())?,
        None => seen.iter().max_by(|a, b| a.size.element_product().total_cmp(&b.size.element_product()))?.clone(),
    };
    let cam = &game.cam;
    let body = bounds(cam, picture, &seen)?;
    let face = bounds(cam, picture, std::slice::from_ref(&head));
    let visible = |b: &[f32; 4]| b[0] < 1.0 && b[1] < 1.0 && b[2] > 0.0 && b[3] > 0.0;
    if !visible(&body) {
        return None;
    }
    let to_camera = (cam.pos - head.xf.pos).normalize_or_zero();
    let covered = covered(game, &head, to_camera, &own);
    let mouth_hidden = face_known.then(|| mouth(game, &head, to_camera, &own)).flatten();
    let outside = !face.as_ref().is_some_and(visible);
    let rounded = |b: [f32; 4]| b.map(|v| round(f64::from(v), 1e4));
    Some(json!({
        "head": face.map(rounded),
        "body": rounded(body),
        "parts": limbs(game, picture, model, &own),
        "hidden": outside || covered >= HIDDEN,
        "covered": round(covered as f64 / POINTS.len() as f64, 1e2),
        // Which side is the front is only known of a head.
        "facing": face_known.then(|| round(f64::from((-head.xf.rot.z_axis).dot(to_camera)), 1e3)),
        // The share of the mouth behind something, while its front looks this way.
        "mouth": mouth_hidden.map(|v| round(v, 1e2)),
        "own": face_known.then(|| own_before(game, model, &head, to_camera, &own, (covered, mouth_hidden))).flatten(),
        "at": head.xf.pos.to_array().map(|v| round(f64::from(v), 1e3)),
    }))
}

/// Which limb of a character a body part belongs to, R15 and R6 alike.
fn limb(name: &str) -> Option<&'static str> {
    Some(match name {
        "Head" => "head",
        "UpperTorso" | "LowerTorso" | "Torso" => "torso",
        "LeftUpperArm" | "LeftLowerArm" | "Left Arm" => "left arm",
        "RightUpperArm" | "RightLowerArm" | "Right Arm" => "right arm",
        "LeftHand" => "left hand",
        "RightHand" => "right hand",
        "LeftUpperLeg" | "LeftLowerLeg" | "LeftFoot" | "Left Leg" => "left leg",
        "RightUpperLeg" | "RightLowerLeg" | "RightFoot" | "Right Leg" => "right leg",
        _ => return None,
    })
}

/// Every limb with the share of it inside the picture and its box: 1 is wholly
/// inside, 0 is outside, all between is cut by an edge. A cut limb whose rest
/// stands behind something else is 0 as well, because nobody sees it.
fn limbs(game: &Game, picture: Rect, model: Ref, own: &HashSet<Ref>) -> serde_json::Map<String, Value> {
    let doc = &game.doc;
    let mut groups: BTreeMap<&str, Vec<Part>> = BTreeMap::new();
    for i in doc.dom.descendants_of(model).filter(|i| is_a(&i.class, "BasePart") && opaque(doc, i.referent())) {
        let (Some(name), Some(part)) = (limb(&i.name), part(doc, i.referent())) else { continue };
        // R6 has the hand in the arm: its lowest quarter.
        if let Some(hand) = match i.name.as_str() {
            "Left Arm" => Some("left hand"),
            "Right Arm" => Some("right hand"),
            _ => None,
        } {
            let down = part.xf.rot * Vec3::new(0.0, part.size.y * -0.375, 0.0);
            let xf = Xform { pos: part.xf.pos + down, ..part.xf };
            groups.entry(hand).or_default().push(Part { xf, size: part.size * Vec3::new(1.0, 0.25, 1.0) });
        }
        groups.entry(name).or_default().push(part);
    }
    let shown = groups.into_iter().filter_map(|(name, parts)| {
        let [x0, y0, x1, y1] = bounds(&game.cam, picture, &parts)?;
        let row = [inside(game, picture, &parts, own), x0, y0, x1, y1];
        Some((name.to_owned(), json!(row.map(|v| round(f64::from(v), 1e3)))))
    });
    shown.collect()
}

/// The share of a grid of points through the parts that is in the picture.
fn inside(game: &Game, picture: Rect, parts: &[Part], own: &HashSet<Ref>) -> f32 {
    let cam = &game.cam;
    // 27 points: three along each side.
    let step = |i: usize| (i % 3) as f32 * 0.4 - 0.4;
    let grid = (0..27).map(|i| Vec3::new(step(i), step(i / 3), step(i / 9))).collect::<Vec<_>>();
    let points: Vec<Vec3> = parts.iter().flat_map(|p| grid.iter().map(|at| p.xf.pos + p.xf.rot * (p.size * *at))).collect();
    let (within, total) = (
        points.iter().copied().filter(|at| cam.project(picture, *at).is_some_and(|p| picture.contains(p))).collect::<Vec<_>>(),
        points.len().max(1),
    );
    let seen = |at: &Vec3| {
        let way = *at - cam.pos;
        let len = way.length();
        len < 1e-3 || !drawn_before(game, cam.pos, way / len, len - 0.05, own)
    };
    if within.len() < total && !within.iter().step_by(3).any(seen) {
        return 0.0;
    }
    within.len() as f32 / total as f32
}

/// A part as it is drawn: a classic head is a wide part with a round mesh that
/// is as wide as the part's smaller side.
fn part(doc: &Document, r: Ref) -> Option<Part> {
    let size = match doc.prop(r, "Size")? {
        Variant::Vector3(v) => Vec3::new(v.x, v.y, v.z),
        _ => return None,
    };
    let size = drawn_size(doc, r, size);
    Some(Part { xf: xform_of(doc, r)?, size })
}

fn drawn_size(doc: &Document, r: Ref, size: Vec3) -> Vec3 {
    let Some(part) = doc.dom.get_by_ref(r) else { return size };
    let head = part.children().iter().copied().find(|c| {
        let special = doc.dom.get_by_ref(*c).is_some_and(|i| i.class == "SpecialMesh");
        special && matches!(doc.prop(*c, "MeshType"), Some(Variant::Enum(kind)) if kind.to_u32() == 0)
    });
    let Some(mesh) = head else { return size };
    let scale = match doc.prop(mesh, "Scale") {
        Some(Variant::Vector3(v)) => Vec3::new(v.x, v.y, v.z),
        _ => Vec3::ONE,
    };
    let across = size.x.min(size.z);
    Vec3::new(across, size.y, across) * scale
}

fn opaque(doc: &Document, r: Ref) -> bool {
    !matches!(doc.prop(r, "Transparency"), Some(Variant::Float32(t)) if t >= 0.9)
}

/// The parts' box on the picture as shares of it, from their corners in
/// front of the camera. None when all are behind it.
fn bounds(cam: &Camera, picture: Rect, parts: &[Part]) -> Option<[f32; 4]> {
    let mut out: Option<[f32; 4]> = None;
    for part in parts {
        for corner in 0..8u32 {
            let sign = |bit: u32| if corner >> bit & 1 == 0 { -0.5 } else { 0.5 };
            let at = part.xf.pos + part.xf.rot * (part.size * Vec3::new(sign(0), sign(1), sign(2)));
            let Some(p) = cam.project(picture, at) else { continue };
            let (x, y) = ((p.x / picture.width()).clamp(-2.0, 3.0), (p.y / picture.height()).clamp(-2.0, 3.0));
            let b = out.get_or_insert([x, y, x, y]);
            *b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
    }
    out
}

/// How many of the head's points something else is drawn in front of.
fn covered(game: &Game, head: &Part, to_camera: Vec3, own: &HashSet<Ref>) -> usize {
    let cam = &game.cam;
    let half = head.size.min_element() * 0.5;
    let blocked = |[x, y]: &&[f32; 2]| {
        let way = head.xf.pos + (to_camera + cam.right() * *x + cam.up() * *y) * half - cam.pos;
        let len = way.length();
        len > 1e-3 && drawn_before(game, cam.pos, way / len, len - 0.05, own)
    };
    POINTS.iter().filter(blocked).count()
}

/// The share of a mouth that something is drawn in front of. None from behind and beside.
fn mouth(game: &Game, head: &Part, to_camera: Vec3, own: &HashSet<Ref>) -> Option<f64> {
    if -head.xf.rot.z_axis.dot(to_camera) < 0.3 {
        return None;
    }
    let cam = &game.cam;
    let blocked = |[x, y]: &&[f32; 2]| {
        let way = head.xf.pos + head.xf.rot * (head.size * Vec3::new(*x, *y, -0.5)) - cam.pos;
        let len = way.length();
        len > 1e-3 && drawn_before(game, cam.pos, way / len, len - 0.05, own)
    };
    Some(MOUTH.iter().filter(blocked).count() as f64 / MOUTH.len() as f64)
}

/// The shares of a face and its mouth with the person's own arms, and what they
/// hold, counted before them as well. None while these cover neither. It stands
/// apart from `covered`, because people eat, play and hide their faces on purpose.
/// `others` is what everything outside the person covers of both.
fn own_before(
    game: &Game,
    model: Ref,
    head: &Part,
    to_camera: Vec3,
    own: &HashSet<Ref>,
    others: (usize, Option<f64>),
) -> Option<Value> {
    let held = held(&game.doc, model);
    if held.is_empty() {
        return None;
    }
    // Hair and a hat belong to a face.
    let worn: HashSet<Ref> = own.iter().copied().filter(|r| !held.contains(r)).collect();
    let (face, lips) = (covered(game, head, to_camera, &worn), mouth(game, head, to_camera, &worn));
    ((face, lips) != others).then(|| {
        json!({
            "covered": round(face as f64 / POINTS.len() as f64, 1e2),
            "mouth": lips.map(|v| round(v, 1e2)),
        })
    })
}

/// The arms of a character and all that is fixed to them: sleeves, and what a
/// hand holds, whether it was put there or built into the model.
fn held(doc: &Document, model: Ref) -> HashSet<Ref> {
    let named = |r: Ref| doc.dom.get_by_ref(r).and_then(|i| limb(&i.name));
    let mut near: HashMap<Ref, Vec<Ref>> = HashMap::new();
    let mut open: Vec<Ref> = Vec::new();
    for i in doc.dom.descendants_of(model) {
        let r = i.referent();
        if is_a(&i.class, "BasePart") {
            if limb(&i.name).is_some_and(|name| name.ends_with("arm") || name.ends_with("hand")) {
                open.push(r);
            }
        } else if is_rigid_joint_inst(doc, r) && joint_enabled(doc, r) {
            if let Some((a, b)) = joint_parts(doc, r) {
                near.entry(a).or_default().push(b);
                near.entry(b).or_default().push(a);
            }
        }
    }
    let mut found: HashSet<Ref> = open.iter().copied().collect();
    while let Some(part) = open.pop() {
        for &other in near.get(&part).into_iter().flatten() {
            // Another limb begins there, or the root that carries them all.
            let body = named(other).is_some() || doc.dom.get_by_ref(other).is_some_and(|i| i.name == "HumanoidRootPart");
            if !body && found.insert(other) {
                open.push(other);
            }
        }
    }
    found
}

/// Whether a part outside `own` is drawn nearer than `len` along a ray. It goes
/// by what is drawn and not by what collides: a file mesh shows its front
/// faces only, unless a MeshPart is DoubleSided.
fn drawn_before(game: &Game, eye: Vec3, dir: Vec3, len: f32, own: &HashSet<Ref>) -> bool {
    let doc = &game.doc;
    let mut found = false;
    game.scene.raycast_candidates(eye, dir, len, |_, part, limit| {
        if found || own.contains(&part.r) || !opaque(doc, part.r) {
            return limit;
        }
        let (Some(xf), Some(class)) = (xform_of(doc, part.r), doc.class_of(part.r)) else { return limit };
        let mesh = if class == "MeshPart" {
            content_string(doc.prop(part.r, "MeshId"))
        } else {
            None
        };
        let size = drawn_size(doc, part.r, part.size);
        let hit = if let Some(tree) = mesh.as_deref().filter(|id| !id.is_empty()).and_then(mesh_bvh::for_mesh) {
            let (inv, unit) = (xf.rot.transpose(), size.max(Vec3::splat(1e-4)));
            let (o, d) = (inv * (eye - xf.pos) / unit, inv * dir / unit);
            if matches!(doc.prop(part.r, "DoubleSided"), Some(Variant::Bool(true))) {
                tree.ray_normal(o, d).map(|hit| hit.0)
            } else {
                tree.ray_front(o, d)
            }
        } else if is_a(&class, "PartOperation") {
            world_ray(doc, &game.scene, eye, dir, len, &|other| other.r != part.r)
        } else {
            query_shapes::ray_part(&xf, size, query_shapes::kind_of(doc, part.r, &class), eye, dir).map(|hit| hit.0)
        };
        found |= hit.is_some_and(|t| t < len);
        // Nothing beyond the first hit matters.
        if found { 0.0 } else { limit }
    });
    found
}
