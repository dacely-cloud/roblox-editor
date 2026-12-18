//! Temporary playback for a standalone avatar KeyframeSequence. The original
//! sequence stays intact, including pose weights, easing and keyframe markers.

use super::Error;
use glam::Vec3;
use rbx_dom_weak::{
    types::{Color3, Color3uint8, Enum, Ref, Variant, Vector3},
    ustr, InstanceBuilder, WeakDom,
};
use roblox_editor_core::doc::Document;
use roblox_editor_core::math::Xform;
use roblox_editor_engine::rig::{self, Rig, RigType};
use std::collections::HashSet;

/// A single sequence can borrow a standard body. Never run a script bundled
/// into a supposed animation or guess the skeleton for a custom character.
pub(super) fn rig_type(dom: &WeakDom) -> Result<RigType, Error> {
    let &[root] = dom.root().children() else {
        return Err(Error::NeedsRig);
    };
    if !dom
        .get_by_ref(root)
        .is_some_and(|i| i.class == "KeyframeSequence")
    {
        return Err(Error::NeedsRig);
    }
    let mut kind = None;
    for item in dom.descendants_of(root).skip(1) {
        let parent = dom.get_by_ref(item.parent()).ok_or(Error::Invalid)?;
        match (parent.class.as_str(), item.class.as_str()) {
            ("KeyframeSequence", "Keyframe") | ("Keyframe", "KeyframeMarker") => {}
            ("Keyframe", "Pose") if item.name == "HumanoidRootPart" => {}
            ("Pose", "Pose") => {
                if parent.name == "HumanoidRootPart" {
                    let body = match item.name.as_str() {
                        "Torso" => RigType::R6,
                        "LowerTorso" => RigType::R15,
                        _ => return Err(Error::NeedsRig),
                    };
                    if kind.replace(body).is_some_and(|previous| previous != body) {
                        return Err(Error::NeedsRig);
                    }
                }
            }
            _ => return Err(Error::NeedsRig),
        }
    }
    kind.ok_or(Error::NeedsRig)
}

/// Match every edge against the engine's actual body, including unweighted
/// carrier poses. A custom rig should never appear to play with missing limbs.
fn compatible(doc: &Document, body: &Rig) -> bool {
    let dom = &doc.dom;
    let edges: HashSet<_> = body
        .joints
        .iter()
        .filter_map(|joint| {
            let source = dom.get_by_ref(joint.part0)?;
            let target = dom.get_by_ref(joint.part1)?;
            Some((source.name.as_str(), target.name.as_str()))
        })
        .collect();
    let mut weighted = false;
    for pose in dom.descendants().filter(|i| i.class == "Pose") {
        let Some(parent) = dom.get_by_ref(pose.parent()) else {
            return false;
        };
        if parent.class == "Pose" {
            if !edges.contains(&(parent.name.as_str(), pose.name.as_str())) {
                return false;
            }
            weighted |= match doc.prop(pose.referent(), "Weight") {
                Some(Variant::Float32(w)) => w > 0.0 && w.is_finite(),
                None => true,
                _ => false,
            };
        }
    }
    weighted
}

/// Give body motion a fixed ground reference. Lighting and platform colors
/// follow the Nexa animation export stage, only in this temporary document.
fn stage(doc: &mut Document, world: Ref, model: Ref) {
    if let Some(light) = doc.find_child(doc.dom.root_ref(), "Lighting") {
        let fill = Variant::Color3(Color3::new(136. / 255., 144. / 255., 157. / 255.));
        doc.set_prop_live(light, ustr("Ambient"), fill.clone());
        doc.set_prop_live(light, ustr("OutdoorAmbient"), fill);
        doc.set_prop_live(light, ustr("ClockTime"), Variant::Float32(13.));
    }
    if let Some(head) = doc.find_named(model, "Head") {
        doc.dom.insert(
            head,
            InstanceBuilder::new("SpecialMesh")
                .with_property("MeshType", Enum::from_u32(0))
                .with_property("Scale", Vector3::new(1., 1., 1.)),
        );
    }
    let floor = -rig::root_height(doc, model);
    for (name, depth, y, diameter, color) in [
        (
            "Stage",
            0.18,
            floor - 0.09,
            4.8,
            Color3uint8::new(49, 63, 83),
        ),
        (
            "Rim",
            0.055,
            floor - 0.2075,
            4.82,
            Color3uint8::new(30, 193, 215),
        ),
    ] {
        let pose = Xform::from_rotation_deg(Vec3::Y * y, Vec3::Z * 90.);
        doc.dom.insert(
            world,
            InstanceBuilder::new("Part")
                .with_name(name)
                .with_property("Anchored", true)
                .with_property("CanCollide", false)
                .with_property("Material", Enum::from_u32(272))
                .with_property("Shape", Enum::from_u32(2))
                .with_property("Color", color)
                .with_property("CFrame", pose.to_cframe())
                .with_property("Size", Vector3::new(depth, diameter, diameter)),
        );
    }
}

pub(super) fn install(doc: &mut Document, kind: RigType) -> Result<(), Error> {
    let world = doc.workspace().ok_or(Error::Invalid)?;
    let model = doc.dom.insert(
        world,
        rig::build_default(
            "StartPose",
            kind,
            &Default::default(),
            &Default::default(),
            InstanceBuilder::new("Humanoid"),
        ),
    );
    let body = Rig::read(doc, model);
    if !compatible(doc, &body) {
        return Err(Error::NeedsRig);
    }
    stage(doc, world, model);
    let humanoid = doc.find_child(model, "Humanoid").ok_or(Error::Invalid)?;
    doc.dom.destroy(humanoid);
    doc.set_prop_live(body.root, ustr("Anchored"), Variant::Bool(true));
    doc.dom.insert(
        model,
        InstanceBuilder::new("AnimationController").with_child(InstanceBuilder::new("Animator")),
    );
    let starter = doc
        .find_child(doc.dom.root_ref(), "StarterPlayer")
        .ok_or(Error::Invalid)?;
    let scripts = doc
        .find_child(starter, "StarterPlayerScripts")
        .unwrap_or_else(|| {
            doc.dom
                .insert(starter, InstanceBuilder::new("StarterPlayerScripts"))
        });
    doc.dom.insert(
        scripts,
        InstanceBuilder::new("LocalScript")
            .with_name("PreviewMotion")
            .with_property("Source", include_str!("clip.luau").to_owned()),
    );
    Ok(())
}
