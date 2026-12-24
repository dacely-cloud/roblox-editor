//! A rigid assembly follows the limb it hangs from as a whole, wherever its
//! parts and joints lie (`Graph::outside`, `ClientJoints`, `Rig`).

use std::collections::HashMap;

use glam::{Mat3, Vec3};
use rbx_dom_weak::types::{CFrame, Ref, Variant};
use rbx_dom_weak::{ustr, InstanceBuilder};
use roblox_editor_core::doc::Document;
use roblox_editor_core::math::Xform;
use roblox_editor_physics::client_joints::ClientJoints;

use crate::runtime::domains::world::part::JointGraph;
use crate::ltypes::{cf_inv, cf_mul};
use crate::rig::Rig;

const JOINTS: [&str; 4] = ["Weld", "WeldConstraint", "RigidConstraint", "Motor6D"];

fn at(x: f32, y: f32, z: f32) -> Xform {
    Xform { pos: Vec3::new(x, y, z), rot: Mat3::IDENTITY }
}

fn cf(d: &Document, r: Ref) -> Xform {
    match d.prop(r, "CFrame") {
        Some(Variant::CFrame(c)) => Xform::from_cframe(&c),
        other => panic!("CFrame: {other:?}"),
    }
}

fn set(d: &mut Document, r: Ref, key: &str, v: impl Into<Variant>) {
    d.dom.get_by_ref_mut(r).unwrap().properties.insert(ustr(key), v.into());
    d.mark_prop(r, ustr(key));
}

fn part(d: &mut Document, parent: Ref, name: &str, x: Xform) -> Ref {
    let size = Variant::Vector3(rbx_dom_weak::types::Vector3::new(1.0, 1.0, 1.0));
    let r = d.dom.insert(parent, InstanceBuilder::new("Part").with_name(name).with_property("CFrame", x.to_cframe()).with_property("Size", size));
    d.mark_tree(r);
    r
}

/// A joint of `class` in `parent` that holds `b` at `rel` from `a`.
fn join(d: &mut Document, class: &str, parent: Ref, a: Ref, b: Ref, rel: Xform) -> Ref {
    let j = match class {
        "RigidConstraint" => {
            let a0 = d.dom.insert(a, InstanceBuilder::new("Attachment").with_property("CFrame", rel.to_cframe()));
            let a1 = d.dom.insert(b, InstanceBuilder::new("Attachment").with_property("CFrame", CFrame::identity()));
            InstanceBuilder::new(class).with_property("Attachment0", a0).with_property("Attachment1", a1)
        }
        "WeldConstraint" => InstanceBuilder::new(class)
            .with_property("Part0", a)
            .with_property("Part1", b)
            .with_property("State", 3i32)
            .with_property("CFrame0", rel.to_cframe()),
        _ => InstanceBuilder::new(class).with_property("Part0", a).with_property("Part1", b).with_property("C0", rel.to_cframe()),
    };
    let j = d.dom.insert(parent, j);
    d.mark_tree(j);
    j
}

/// A rig of a root and an arm on a Motor6D, and who drives it.
struct Body {
    model: Ref,
    root: Ref,
    arm: Ref,
    shoulder: Ref,
}

fn body(d: &mut Document, controller: &str, x: f32) -> Body {
    let ws = d.workspace().unwrap();
    let model = d.dom.insert(ws, InstanceBuilder::new("Model"));
    let root = part(d, model, "HumanoidRootPart", at(x, 10.0, 0.0));
    set(d, root, "Size", Variant::Vector3(rbx_dom_weak::types::Vector3::new(2.0, 2.0, 1.0)));
    set(d, model, "PrimaryPart", root);
    let arm = part(d, model, "Arm", at(x + 1.5, 10.0, 0.0));
    let shoulder = join(d, "Motor6D", root, root, arm, at(1.5, 0.0, 0.0));
    d.dom.insert(model, InstanceBuilder::new(controller));
    d.mark_tree(model);
    Body { model, root, arm, shoulder }
}

fn swing(d: &mut Document, b: &Body, angle: f32) {
    let turn = Xform { pos: Vec3::ZERO, rot: Mat3::from_rotation_x(angle) };
    set(d, b.shoulder, "Transform", turn.to_cframe());
}

fn everything(d: &Document) -> roblox_editor_core::RefMap {
    d.dom.descendants().map(|i| (i.referent(), i.referent())).collect()
}

#[track_caller]
fn holds(d: &Document, a: Ref, b: Ref, rel: Xform, what: &str) {
    let got = cf_mul(&cf_inv(&cf(d, a)), &cf(d, b));
    assert!(
        (got.pos - rel.pos).length() < 1e-3 && got.rot.abs_diff_eq(rel.rot, 1e-3),
        "{what}: {:?} instead of {:?}",
        got.pos,
        rel.pos
    );
}

/// Every place the two joints and the two parts of a held thing can lie,
/// with every joint class, on a Humanoid's and on an AnimationController's
/// rig: posed by a client and by the server.
#[test]
fn a_held_assembly_follows_the_limb_wherever_it_lies() {
    let (first, second) = (at(0.0, -1.0, -0.5), at(0.0, 2.0, 0.0));
    for controller in ["Humanoid", "AnimationController"] {
        for class in JOINTS {
            for case in 0..16 {
                let what = format!("{controller} {class} case {case:04b}");
                let mut d = Document::new_place();
                let b = body(&mut d, controller, 0.0);
                let ws = d.workspace().unwrap();
                // (a Motor6D in the thing turns it by its own Transform)
                let thing = d.dom.insert(if case & 1 != 0 { b.model } else { ws }, InstanceBuilder::new("Model"));
                d.mark_tree(thing);
                // Left where nothing holds them.
                let one = part(&mut d, thing, "One", at(30.0, 3.0, 0.0));
                let two = part(&mut d, thing, "Two", at(-30.0, 3.0, 0.0));
                let mut client = ClientJoints::default();
                let all = everything(&d);
                client.solve(&mut d, &all, &JointGraph);
                // Joined in Play, the near one last or first.
                let near = if case & 2 != 0 { b.arm } else { one };
                let far = if case & 4 != 0 { one } else { two };
                if case & 8 != 0 {
                    join(&mut d, class, near, b.arm, one, first);
                    client.solve(&mut d, &all, &JointGraph);
                    join(&mut d, class, far, one, two, second);
                } else {
                    join(&mut d, class, far, one, two, second);
                    client.solve(&mut d, &all, &JointGraph);
                    join(&mut d, class, near, b.arm, one, first);
                }
                for angle in [0.0, 0.7, -1.2] {
                    swing(&mut d, &b, angle);
                    client.solve(&mut d, &all, &JointGraph);
                    holds(&d, b.arm, one, first, &format!("{what}, arm to one at {angle}"));
                    holds(&d, one, two, second, &format!("{what}, one to two at {angle}"));
                }
                let turned = HashMap::from([(b.shoulder, Xform { pos: Vec3::ZERO, rot: Mat3::from_rotation_x(0.4) })]);
                let pose: HashMap<Ref, Xform> = Rig::read(&d, b.model).solve(at(5.0, 5.0, 5.0), &turned).into_iter().collect();
                let got = cf_mul(&cf_inv(&pose[&b.arm]), pose.get(&two).unwrap_or_else(|| panic!("{what}: the server's rig is without it")));
                let want = cf_mul(&first, &second);
                assert!((got.pos - want.pos).length() < 1e-3, "{what}, server: {:?} instead of {:?}", got.pos, want.pos);
                // Let go: it stays where it is while the arm swings on.
                let left = cf(&d, two);
                let held: Vec<Ref> = d.dom.descendants().filter(|i| i.class == class && i.referent() != b.shoulder).map(|i| i.referent()).collect();
                for j in held {
                    set(&mut d, j, "Enabled", false);
                }
                swing(&mut d, &b, 1.0);
                client.solve(&mut d, &all, &JointGraph);
                assert_eq!(cf(&d, two).pos, left.pos, "{what}: let go");
            }
        }
    }
}

/// A limb welded to something that holds the character up (an anchored
/// wall, a car that is its assembly's root) doesn't drag that along, while
/// what the other hand holds still follows it.
#[test]
fn what_holds_a_character_is_not_moved_by_its_limbs() {
    for anchored in [true, false] {
        let mut d = Document::new_place();
        let b = body(&mut d, "Humanoid", 0.0);
        let ws = d.workspace().unwrap();
        let car = part(&mut d, ws, "Car", at(0.0, 4.0, 0.0));
        let size = Variant::Vector3(rbx_dom_weak::types::Vector3::new(40.0, 4.0, 40.0));
        set(&mut d, car, "Size", size);
        set(&mut d, car, "Anchored", anchored);
        let handle = part(&mut d, ws, "Handle", at(1.5, 8.0, 0.0));
        let (up, reach) = (at(1.5, 4.0, 0.0), at(0.0, -2.0, 0.0));
        join(&mut d, "Weld", car, car, handle, up);
        // In the character's own model, too.
        join(&mut d, "Weld", b.root, b.root, handle, at(1.5, -2.0, 0.0));
        let sword = part(&mut d, ws, "Sword", at(9.0, 9.0, 9.0));
        join(&mut d, "Weld", sword, b.arm, sword, reach);
        let all = everything(&d);
        let mut client = ClientJoints::default();
        for angle in [0.5, 1.0] {
            swing(&mut d, &b, angle);
            client.solve(&mut d, &all, &JointGraph);
            assert_eq!(cf(&d, car).pos, Vec3::new(0.0, 4.0, 0.0));
            assert_eq!(cf(&d, handle).pos, Vec3::new(1.5, 8.0, 0.0));
            holds(&d, b.arm, sword, reach, "the sword");
        }
    }
}

/// A character on another's arm rides on it as a whole and goes on moving
/// its own arm; let go, it is posed from its own root again.
#[test]
fn a_carried_character_rides_on_the_arm_that_holds_it() {
    let mut d = Document::new_place();
    let (big, small) = (body(&mut d, "Humanoid", 0.0), body(&mut d, "Humanoid", 8.0));
    // (the carrier's root is the assembly's)
    set(&mut d, big.root, "RootPriority", Variant::Int32(5));
    let sit = at(0.0, 2.0, 0.0);
    let weld = join(&mut d, "Weld", small.root, big.arm, small.root, sit);
    let all = everything(&d);
    let mut client = ClientJoints::default();
    for angle in [0.3, 0.9] {
        swing(&mut d, &big, angle);
        swing(&mut d, &small, -angle);
        client.solve(&mut d, &all, &JointGraph);
        holds(&d, big.arm, small.root, sit, "the rider's root");
        let arm = cf_mul(&at(1.5, 0.0, 0.0), &Xform { pos: Vec3::ZERO, rot: Mat3::from_rotation_x(-angle) });
        holds(&d, small.root, small.arm, arm, "the rider's arm");
    }
    set(&mut d, weld, "Enabled", false);
    set(&mut d, small.root, "CFrame", at(20.0, 10.0, 0.0).to_cframe());
    swing(&mut d, &big, 0.0);
    swing(&mut d, &small, 0.0);
    client.solve(&mut d, &all, &JointGraph);
    assert_eq!(cf(&d, small.root).pos, Vec3::new(20.0, 10.0, 0.0));
    holds(&d, small.root, small.arm, at(1.5, 0.0, 0.0), "on its own again");
}

/// A limb whose Motor6D is off or gone is no part of the body, with what
/// hangs from it; joined again, it is.
#[test]
fn a_limb_no_joint_holds_is_loose() {
    let mut d = Document::new_place();
    let b = body(&mut d, "Humanoid", 0.0);
    let glove = part(&mut d, b.model, "Glove", at(1.5, 9.0, 0.0));
    join(&mut d, "Weld", glove, b.arm, glove, at(0.0, -1.0, 0.0));
    assert!(Rig::read(&d, b.model).loose.is_empty());
    set(&mut d, b.shoulder, "Enabled", false);
    let rig = Rig::read(&d, b.model);
    assert_eq!(rig.loose, [b.arm, glove].into_iter().collect());
    assert_eq!(rig.posed_parts().count(), 0);
    set(&mut d, b.shoulder, "Enabled", true);
    assert!(Rig::read(&d, b.model).loose.is_empty());
}
