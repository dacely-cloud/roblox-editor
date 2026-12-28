//! The joints that touching parts got from their surfaces (studs into inlets,
//! hinges, glue) until February 2019. Since then a place or model carries its
//! joints itself: nothing is joined when a game starts, and a file saved
//! before (it lacks the `ExplicitAutoJoints` mark that Studio writes) gets
//! them once, when it is read.
//!
//! Roblox staff: "`Workspace:MakeJoints` will not run when a game is loaded.
//! What you see is what you get", "Your old places will be converted to
//! Explicit mode when you first open them in Studio or on server startup"
//! (devforum.roblox.com/t/155477), "All models that were uploaded before that
//! change will have their joints created as normal upon insertion to the
//! Workspace" (devforum.roblox.com/t/722215/16).

use glam::{Mat3, Vec3};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::WeakDom;
use rustc_hash::FxHashSet;

use crate::doc::{self, Document};
use crate::math::{obb_obb, Xform};

/// The mark's name, in a file's metadata and on a place's Workspace.
pub const EXPLICIT: &str = "ExplicitAutoJoints";

/// Gives a place read from a file without the mark its surface joints.
pub(crate) fn convert_place(d: &mut Document) {
    let Some(ws) = d.workspace() else { return };
    let key = rbx_dom_weak::ustr(EXPLICIT);
    let marked = |d: &Document| matches!(d.dom.get_by_ref(ws).and_then(|i| i.properties.get(&key)), Some(Variant::Bool(true)));
    if marked(d) {
        return;
    }
    d.surface_joints += join_all(d, ws);
    if let Some(i) = d.dom.get_by_ref_mut(ws) {
        i.properties.insert(key, Variant::Bool(true));
    }
}

/// The same for a model file, among its own parts; how many joints that made.
pub(crate) fn convert_model(dom: WeakDom) -> (WeakDom, usize) {
    let mut d = Document::from_weak_dom(dom);
    let root = d.dom.root_ref();
    let made = join_all(&mut d, root);
    (d.dom, made)
}

fn mul(a: &Xform, b: &Xform) -> Xform {
    Xform { pos: a.apply(b.pos), rot: a.rot * b.rot }
}

fn enum_u32(v: Option<Variant>) -> Option<u32> {
    match v {
        Some(Variant::Enum(e)) => Some(e.to_u32()),
        _ => None,
    }
}

fn part_obb(d: &Document, r: Ref) -> Option<(Xform, Vec3)> {
    let (Some(Variant::CFrame(at)), Some(Variant::Vector3(size))) = (d.prop(r, "CFrame"), d.prop(r, "Size")) else {
        return None;
    };
    Some((Xform::from_cframe(&at), crate::math::v3(size)))
}

/// Surfaces of `a` and `b` that touch face to face: (face of a, face of b).
pub fn touching_faces(a: &(Xform, Vec3), b: &(Xform, Vec3)) -> Option<(usize, usize)> {
    let faces = |x: &(Xform, Vec3)| {
        let h = x.1 * 0.5;
        [
            (x.0.rot.x_axis, h.x),
            (x.0.rot.y_axis, h.y),
            (x.0.rot.z_axis, h.z),
            (-x.0.rot.x_axis, h.x),
            (-x.0.rot.y_axis, h.y),
            (-x.0.rot.z_axis, h.z),
        ]
    };
    let fa = faces(a);
    let fb = faces(b);
    for (i, (na, da)) in fa.iter().enumerate() {
        for (j, (nb, db)) in fb.iter().enumerate() {
            if na.dot(*nb) > -0.999 {
                continue;
            }
            let pa = a.0.pos + *na * *da;
            let pb = b.0.pos + *nb * *db;
            if (pb - pa).dot(*na).abs() > 0.01 {
                continue;
            }
            if obb_obb(&a.0, a.1 + Vec3::splat(0.02), &b.0, b.1 + Vec3::splat(0.02)) {
                return Some((i, j));
            }
        }
    }
    None
}

/// Face index (0 +X, 1 +Y, 2 +Z, 3 −X, 4 −Y, 5 −Z) → its surface property.
pub fn surface_prop(i: usize) -> &'static str {
    ["RightSurface", "TopSurface", "BackSurface", "LeftSurface", "BottomSurface", "FrontSurface"][i]
}

/// Local `(u, v, n)` right-handed face basis for face index
/// `0=+X, 1=+Y, 2=+Z, 3=-X, 4=-Y, 5=-Z` (matches Studio Section 2 `C0`/`C1` frames).
fn face_local_basis(face: usize) -> (Vec3, Vec3, Vec3) {
    match face {
        0 => (Vec3::NEG_Z, Vec3::Y, Vec3::X),      // +X Right
        1 => (Vec3::NEG_X, Vec3::Z, Vec3::Y),      // +Y Top
        2 => (Vec3::X, Vec3::Y, Vec3::Z),          // +Z Back
        3 => (Vec3::Z, Vec3::Y, Vec3::NEG_X),      // -X Left
        4 => (Vec3::X, Vec3::Z, Vec3::NEG_Y),      // -Y Bottom
        _ => (Vec3::NEG_X, Vec3::Y, Vec3::NEG_Z),  // -Z Front
    }
}

/// Half-extents `(hu, hv, hn)` of box `size` along `(u, v, n)` of `face`.
fn face_half_extents(size: Vec3, face: usize) -> (f32, f32, f32) {
    let h = size * 0.5;
    match face {
        0 | 3 => (h.z, h.y, h.x),
        1 | 4 => (h.x, h.z, h.y),
        _ => (h.x, h.y, h.z),
    }
}

/// Computes Studio's exact contact joint `(C0, C1, half_u, half_v)` for `Part0`
/// (face `f0`) touching `Part1` (face `f1`).
pub fn contact_joint_frames(
    p0: &(Xform, Vec3),
    f0: usize,
    p1: &(Xform, Vec3),
    f1: usize,
) -> (Xform, Xform, f32, f32) {
    let (u0_l, v0_l, n0_l) = face_local_basis(f0);
    let (hu0, hv0, hn0) = face_half_extents(p0.1, f0);
    let (u1_l, v1_l, n1_l) = face_local_basis(f1);
    let (hu1, hv1, hn1) = face_half_extents(p1.1, f1);

    let rot_w = p0.0.rot * Mat3::from_cols(u0_l, v0_l, n0_l);
    let u_w = rot_w.x_axis;
    let v_w = rot_w.y_axis;
    let face0_center = p0.0.pos + (p0.0.rot * n0_l) * hn0;
    let face1_center = p1.0.pos + (p1.0.rot * n1_l) * hn1;

    let project_bounds = |center: Vec3, tu: Vec3, tv: Vec3, hu: f32, hv: f32| -> (f32, f32, f32, f32) {
        let mut u_min = f32::INFINITY;
        let mut u_max = f32::NEG_INFINITY;
        let mut v_min = f32::INFINITY;
        let mut v_max = f32::NEG_INFINITY;
        for su in [-1.0f32, 1.0] {
            for sv in [-1.0f32, 1.0] {
                let pt = center + tu * (su * hu) + tv * (sv * hv) - face0_center;
                let u = pt.dot(u_w);
                let v = pt.dot(v_w);
                u_min = u_min.min(u);
                u_max = u_max.max(u);
                v_min = v_min.min(v);
                v_max = v_max.max(v);
            }
        }
        (u_min, u_max, v_min, v_max)
    };

    let (u0_min, u0_max, v0_min, v0_max) =
        project_bounds(face0_center, p0.0.rot * u0_l, p0.0.rot * v0_l, hu0, hv0);
    let (u1_min, u1_max, v1_min, v1_max) =
        project_bounds(face1_center, p1.0.rot * u1_l, p1.0.rot * v1_l, hu1, hv1);

    let u_lo = u0_min.max(u1_min);
    let u_hi = u0_max.min(u1_max);
    let v_lo = v0_min.max(v1_min);
    let v_hi = v0_max.min(v1_max);
    let (center_u, half_u) = if u_hi >= u_lo {
        ((u_lo + u_hi) * 0.5, (u_hi - u_lo) * 0.5)
    } else {
        (0.0, 0.0)
    };
    let (center_v, half_v) = if v_hi >= v_lo {
        ((v_lo + v_hi) * 0.5, (v_hi - v_lo) * 0.5)
    } else {
        (0.0, 0.0)
    };

    let joint_w = Xform {
        pos: face0_center + u_w * center_u + v_w * center_v,
        rot: rot_w,
    };
    let c0 = mul(&p0.0.inverse(), &joint_w).orthonormalized();
    let c1 = mul(&p1.0.inverse(), &joint_w).orthonormalized();
    (c0, c1, half_u, half_v)
}

/// Studio's exact 10×10 `SurfaceType` matrix for `MakeJoints` (82 created, 18 empty).
/// Given target part `B` (`sb`) touching neighbor `A` (`sa`), returns
/// `(joint_class, p0_is_a)`.
fn surface_joint_spec(sb: u32, sa: u32) -> Option<(&'static str, bool)> {
    let rotating = |s: u32| match s {
        6 => Some("Rotate"),
        7 => Some("RotateV"),
        8 => Some("RotateP"),
        _ => None,
    };
    if let Some(cls) = rotating(sb) {
        return Some((cls, false));
    }
    if let Some(cls) = rotating(sa) {
        return Some((cls, true));
    }
    if sb == 2 || sa == 2 {
        return Some(("Weld", false));
    }
    if sb == 1 || sa == 1 {
        return Some(("Glue", false));
    }
    if matches!((sb, sa), (3, 4) | (4, 3) | (3, 5) | (5, 3) | (4, 5) | (5, 4) | (5, 5)) {
        return Some(("Snap", false));
    }
    None
}

/// Whether two culling boxes `(min, max, _)` touch, exactly as the joint scan
/// has always tested them: a comparison with NaN never rejects a pair.
fn culling_boxes_touch(a: &(Vec3, Vec3, bool), b: &(Vec3, Vec3, bool)) -> bool {
    !(b.1.x < a.0.x || a.1.x < b.0.x || b.1.y < a.0.y || a.1.y < b.0.y || b.1.z < a.0.z || a.1.z < b.0.z)
}

/// The `(i, j)` part pairs the surface joint scan considers, in the order it
/// considers them: `i` joinable and ascending, then `j` ascending, each
/// unordered pair once (from its lower joinable index), and only pairs whose
/// culling boxes `(min, max, joinable)` touch. A sort and sweep along X finds
/// the touching pairs, so a place with thousands of parts no longer compares
/// every part with every other one when Play starts. Boxes the sweep can't
/// order (a NaN or an inverted X extent) are compared with every part.
fn surface_joint_candidates(boxes: &[(Vec3, Vec3, bool)]) -> Vec<(usize, usize)> {
    // For a few old-style surfaces, walking the other boxes in order
    // costs less than sorting the whole place and testing unrelated pairs.
    let joinable = boxes.iter().filter(|b| b.2).count();
    if joinable <= boxes.len().max(1).ilog2() as usize {
        let mut pairs = Vec::new();
        for (i, a) in boxes.iter().enumerate().filter(|(_, b)| b.2) {
            for (j, b) in boxes.iter().enumerate() {
                if j != i && (j > i || !b.2) && culling_boxes_touch(a, b) {
                    pairs.push((i, j));
                }
            }
        }
        return pairs;
    }
    let sweepable = |b: &(Vec3, Vec3, bool)| b.0.x <= b.1.x;
    let mut order: Vec<usize> = (0..boxes.len()).filter(|&i| sweepable(&boxes[i])).collect();
    order.sort_by(|&a, &b| boxes[a].0.x.total_cmp(&boxes[b].0.x));
    let mut touching: Vec<(usize, usize)> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    for &k in &order {
        let min_x = boxes[k].0.x;
        active.retain(|&a| boxes[a].1.x >= min_x);
        for &a in &active {
            if culling_boxes_touch(&boxes[a], &boxes[k]) {
                touching.push((a.min(k), a.max(k)));
            }
        }
        active.push(k);
    }
    for w in (0..boxes.len()).filter(|&i| !sweepable(&boxes[i])) {
        for o in 0..boxes.len() {
            if o != w && (sweepable(&boxes[o]) || w < o) && culling_boxes_touch(&boxes[w], &boxes[o]) {
                touching.push((w.min(o), w.max(o)));
            }
        }
    }
    let mut visits: Vec<(usize, usize)> = touching
        .into_iter()
        .filter_map(|(p, q)| {
            if boxes[p].2 {
                Some((p, q))
            } else if boxes[q].2 {
                Some((q, p))
            } else {
                None
            }
        })
        .collect();
    visits.sort_unstable();
    visits
}

/// Makes the surface joints among the parts under `under`: `Rotate` for
/// `Hinge=6`, `RotateV` for `Motor=7`, `RotateP` for `SteppingMotor=8`, `Weld`
/// for `Weld=2`, `Glue` for `Glue=1`, and `Snap` for `Studs=3`/`Inlet=4`/
/// `Universal=5`, between touching parts that nothing joins yet. How many.
fn join_all(d: &mut Document, under: Ref) -> usize {
    let is_joinable = |s: u32| !matches!(s, 0 | 10);
    let surfaces: [rbx_dom_weak::Ustr; 6] = std::array::from_fn(|f| rbx_dom_weak::ustr(surface_prop(f)));
    let mut all_parts: Vec<(Ref, (Xform, Vec3), Vec3, Vec3, [u32; 6], bool)> = Vec::new();
    let mut existing: FxHashSet<(Ref, Ref)> = FxHashSet::default();
    for inst in d.dom.descendants_of(under) {
        let r = inst.referent();
        if doc::is_a(&inst.class, "BasePart") && inst.class != "Terrain" {
            let Some(obb) = part_obb(d, r) else { continue };
            let shape = if inst.class == "Part" {
                enum_u32(d.prop(r, "Shape")).unwrap_or(1)
            } else {
                1
            };
            let mut surfs = [0u32; 6];
            let mut has_joinable = false;
            for f in 0..6 {
                // Curved faces on Ball (all faces) and Cylinder (non-endcap faces:
                // Top=1, Back=2, Bottom=4, Front=5) never form legacy surface joints.
                let curved = shape == 0 || (shape == 2 && !matches!(f, 0 | 3));
                let s = if curved {
                    0
                } else {
                    enum_u32(d.prop_key(r, surfaces[f])).unwrap_or(0)
                };
                surfs[f] = s;
                if is_joinable(s) {
                    has_joinable = true;
                }
            }
            // Fast conservative world AABB for pair culling.
            let h = obb.1 * 0.5;
            let r_abs = obb.0.rot.abs();
            let ext = r_abs * h + Vec3::splat(0.1);
            all_parts.push((r, obb, obb.0.pos - ext, obb.0.pos + ext, surfs, has_joinable));
        } else if doc::is_a(&inst.class, "JointInstance") || inst.class == "WeldConstraint" {
            let p0 = match d.prop(r, "Part0") { Some(Variant::Ref(x)) if x.is_some() => Some(x), _ => None };
            let p1 = match d.prop(r, "Part1") { Some(Variant::Ref(x)) if x.is_some() => Some(x), _ => None };
            if let (Some(a), Some(b)) = (p0, p1) {
                existing.insert((a, b));
                existing.insert((b, a));
            }
        } else if doc::is_a(&inst.class, "Constraint") {
            let att_part = |name: &str| {
                let Variant::Ref(a) = d.prop(r, name)? else { return None };
                let p = d.dom.get_by_ref(a)?.parent();
                doc::is_a(&d.dom.get_by_ref(p)?.class, "BasePart").then_some(p)
            };
            if let (Some(a), Some(b)) = (att_part("Attachment0"), att_part("Attachment1")) {
                existing.insert((a, b));
                existing.insert((b, a));
            }
        }
    }
    if !all_parts.iter().any(|p| p.5) {
        return 0;
    }
    let boxes: Vec<(Vec3, Vec3, bool)> = all_parts.iter().map(|p| (p.2, p.3, p.5)).collect();
    let mut specs: Vec<(&'static str, Ref, Ref, Xform, Xform, f32, f32)> = Vec::new();
    for (i, j) in surface_joint_candidates(&boxes) {
        let (b, ob, _, _, sb_arr, _) = &all_parts[i];
        let (a, oa, _, _, sa_arr, _) = &all_parts[j];
        if existing.contains(&(*b, *a)) {
            continue;
        }
        let Some((fb, fa)) = touching_faces(ob, oa) else { continue };
        let sb = sb_arr[fb];
        let sa = sa_arr[fa];
        if !is_joinable(sb) && !is_joinable(sa) {
            continue;
        }
        let Some((cls, p0_is_a)) = surface_joint_spec(sb, sa) else { continue };
        existing.insert((*b, *a));
        existing.insert((*a, *b));
        let (p0, p1, c0, c1, hu, hv) = if p0_is_a {
            let (c0, c1, hu, hv) = contact_joint_frames(oa, fa, ob, fb);
            (*a, *b, c0, c1, hu, hv)
        } else {
            let (c0, c1, hu, hv) = contact_joint_frames(ob, fb, oa, fa);
            (*b, *a, c0, c1, hu, hv)
        };
        specs.push((cls, p0, p1, c0, c1, hu, hv));
    }
    let made = specs.len();
    for (cls, p0, p1, c0, c1, hu, hv) in specs {
        let mut ib = rbx_dom_weak::InstanceBuilder::new(cls)
            .with_name(cls)
            .with_property("Part0", Variant::Ref(p0))
            .with_property("Part1", Variant::Ref(p1))
            .with_property("C0", Variant::CFrame(c0.to_cframe()))
            .with_property("C1", Variant::CFrame(c1.to_cframe()));
        if cls == "Glue" {
            let v3 = |x: f32, y: f32| Variant::Vector3(rbx_dom_weak::types::Vector3::new(x, y, 0.0));
            ib = ib
                .with_property("F0", v3(-hu, -hv))
                .with_property("F1", v3(-hu, hv))
                .with_property("F2", v3(hu, hv))
                .with_property("F3", v3(hu, -hv));
        }
        d.dom.insert(p0, ib);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    use rbx_dom_weak::types::{CFrame, Vector3};
    use rbx_dom_weak::InstanceBuilder;

    /// A part as a script makes it: studs on top, inlets below.
    fn part(name: &str, y: f32) -> InstanceBuilder {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("Size", Vector3::new(4.0, 2.0, 4.0))
            .with_property("CFrame", CFrame::new(Vector3::new(500.0, y, 0.0), CFrame::identity().orientation))
    }

    fn joints(dom: &WeakDom) -> usize {
        dom.descendants().filter(|i| doc::is_a(&i.class, "JointInstance")).count()
    }

    /// What this editor saves is marked: parts that rest on each other in it
    /// are not joined when it is opened, in either format.
    #[test]
    fn a_saved_place_or_model_gets_no_joints_from_its_surfaces() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let floor = d.dom.insert(ws, part("Floor", 1.0));
        let crate_ = d.dom.insert(ws, part("Crate", 3.0));
        for xml in [false, true] {
            let place = d.encode_all(xml).unwrap();
            assert_eq!(joints(&Document::from_place_bytes(&place, "p".into()).unwrap().dom), 0, "place, xml {xml}");
            let model = d.encode(&[floor, crate_], xml).unwrap();
            assert_eq!(joints(&Document::decode_model(&model).unwrap()), 0, "model, xml {xml}");
        }
    }

    /// A file from before gets them when it is read, and keeps those: saved
    /// and opened again it has no more of them, whatever was put in since.
    #[test]
    fn an_older_file_gets_its_surface_joints_once() {
        let item = |name: &str, y: f32| {
            format!(
                r#"<Item class="Part"><Properties><string name="Name">{name}</string><Vector3 name="size"><X>4</X><Y>2</Y><Z>4</Z></Vector3><CoordinateFrame name="CFrame"><X>0</X><Y>{y}</Y><Z>0</Z><R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame></Properties></Item>"#
            )
        };
        let parts = item("Floor", 1.0) + &item("Crate", 3.0);
        let model = format!(r#"<roblox version="4">{parts}</roblox>"#);
        assert_eq!(joints(&Document::decode_model(model.as_bytes()).unwrap()), 1);
        let place = format!(r#"<roblox version="4"><Item class="Workspace"><Properties></Properties>{parts}</Item></roblox>"#);
        let mut d = Document::from_place_bytes(place.as_bytes(), "old".into()).unwrap();
        assert_eq!(joints(&d.dom), 1);
        assert!(d.surface_joints_note().is_some_and(|n| n.contains(": 1. The file")));
        assert!(d.dom.descendants().any(|i| i.class == "Snap"));
        let ws = d.workspace().unwrap();
        d.dom.insert(ws, part("A", 1.0));
        d.dom.insert(ws, part("B", 3.0));
        for xml in [false, true] {
            let again = Document::from_place_bytes(&d.encode_all(xml).unwrap(), "new".into()).unwrap();
            assert_eq!(joints(&again.dom), 1, "xml {xml}");
            assert_eq!(again.surface_joints, 0, "xml {xml}");
        }
    }

    #[test]
    fn surface_joints_keep_workspace_order_and_skip_existing_pairs() {
        check_surface_joints(0);
        check_surface_joints(2);
    }

    fn check_surface_joints(distant_surface: u32) {
        use rbx_dom_weak::{InstanceBuilder, types::{CFrame, Enum, Matrix3, Vector3}};
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let part = |x, y, width, top| InstanceBuilder::new("Part")
            .with_property("Size", Vector3::new(width, 2.0, 2.0))
            .with_property("CFrame", CFrame::new(Vector3::new(x, y, 0.0), Matrix3::identity()))
            .with_property("TopSurface", Enum::from_u32(top))
            .with_property("BottomSurface", Enum::from_u32(0));
        let first = d.dom.insert(ws, part(12.0, 102.0, 2.0, 0));
        let base = d.dom.insert(ws, part(0.0, 100.0, 40.0, 2));
        let linked = d.dom.insert(ws, part(0.0, 102.0, 2.0, 0));
        d.dom.insert(ws, InstanceBuilder::new("WeldConstraint")
            .with_property("Part0", linked).with_property("Part1", base));
        let last = d.dom.insert(ws, part(-12.0, 102.0, 2.0, 2));
        for i in 0..64 {
            d.dom.insert(ws, part(i as f32 * 5.0, 200.0, 2.0, distant_surface));
        }
        join_all(&mut d, ws);
        join_all(&mut d, ws);
        let welds: Vec<_> = d.dom.descendants_of(ws).filter(|i| i.class == "Weld")
            .map(|i| (i.parent(), d.prop(i.referent(), "Part1"))).collect();
        assert_eq!(welds, [(base, Some(Variant::Ref(first))), (base, Some(Variant::Ref(last)))]);
    }

    #[test]
    fn surface_joint_candidates_match_the_full_scan() {
        fn full_scan(boxes: &[(Vec3, Vec3, bool)]) -> Vec<(usize, usize)> {
            let mut out = Vec::new();
            for i in (0..boxes.len()).filter(|&i| boxes[i].2) {
                let (b_min, b_max, _) = boxes[i];
                for (j, &(a_min, a_max, a_joinable)) in boxes.iter().enumerate() {
                    if j == i || (a_joinable && j < i) {
                        continue;
                    }
                    if b_max.x < a_min.x || a_max.x < b_min.x
                        || b_max.y < a_min.y || a_max.y < b_min.y
                        || b_max.z < a_min.z || a_max.z < b_min.z
                    {
                        continue;
                    }
                    out.push((i, j));
                }
            }
            out
        }
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as u32
        };
        let mut touching = 0;
        for case in 0..400 {
            let n = (next() % 70) as usize;
            let boxes: Vec<(Vec3, Vec3, bool)> = (0..n)
                .map(|_| {
                    let pick = next() % 40;
                    let c = Vec3::new((next() % 12) as f32, (next() % 4) as f32, (next() % 12) as f32);
                    let h = Vec3::new((next() % 3) as f32 * 0.5, (next() % 3) as f32 * 0.5, (next() % 3) as f32 * 0.5);
                    let (mut min, mut max) = (c - h, c + h);
                    match pick {
                        0 => min.x = f32::NAN,
                        1 => max.y = f32::NAN,
                        2 => std::mem::swap(&mut min.x, &mut max.x),
                        3 => min.x = f32::NEG_INFINITY,
                        4 => max.x = f32::INFINITY,
                        5 => (min.x, max.x) = (-0.0, 0.0),
                        _ => {}
                    }
                    (min, max, next() % 3 != 0)
                })
                .collect();
            let expected = full_scan(&boxes);
            touching += expected.len();
            assert_eq!(surface_joint_candidates(&boxes), expected, "case {case}");
        }
        assert!(touching > 5_000, "the layouts must touch often: {touching}");
    }
}
