//! Original outfit for Nexa's anonymous offline R15 player. The visual proportions
//! are artistic estimates in studs. Keep the normal R15 hitboxes, attachments,
//! joints, skin colours and Animator editable by game scripts.

use super::named_child;
use glam::{Mat3, Vec3};
use rbx_dom_weak::types::{Color3uint8, ContentId, Enum, Ref, Variant, Vector3};
use rbx_dom_weak::{ustr, InstanceBuilder};
use rustudio_core::doc::Document;
use rustudio_core::fbx::{mesh_v2, Geometry};
use rustudio_core::{assets, math::Xform};
use rustudio_engine::rig::BodyColors;
use std::sync::Once;

const SKIN: [u8; 3] = [226, 164, 119];
const SHIRT: [u8; 3] = [32, 136, 202];
const DENIM: [u8; 3] = [42, 55, 84];
pub(super) const COLORS: BodyColors = BodyColors {
    head: SKIN,
    torso: SHIRT,
    left_arm: SKIN,
    right_arm: SKIN,
    left_leg: DENIM,
    right_leg: DENIM,
};

const BODY: &str = "rbxtemp://rustudio/avatar/guest-body.mesh";
const HAIR: &str = "rbxtemp://rustudio/avatar/guest-hair.mesh";

/// StarterCharacter, account looks, R6 and LoadCharacterAppearance are checked
/// by the caller. Leave explicit appearance IDs and character outfits alone too.
pub(super) fn allowed(doc: &Document, player: Ref) -> bool {
    if matches!(doc.prop(player, "CharacterAppearanceId"), Some(Variant::Int64(id)) if id > 0) {
        return false;
    }
    let root = doc.dom.root_ref();
    let starter = doc.find_child(root, "StarterPlayer");
    // AvatarRules' PlayerChoice modes are zero in api-dump.json. Check only
    // the relevant direct children, leaving animation-only choices independent.
    for parent in [starter, doc.find_child(root, "AvatarSettings")]
        .into_iter()
        .flatten()
    {
        let Some(rules) = doc.find_child(parent, "AvatarRules") else {
            continue;
        };
        for (class, mode) in [
            ("AvatarBodyRules", "AppearanceMode"),
            ("AvatarClothingRules", "ClothingMode"),
            ("AvatarAccessoryRules", "AccessoryMode"),
        ] {
            let Some(rule) = doc.find_child(rules, class) else {
                continue;
            };
            if doc.explicit_enum_u32(rule, mode).is_some_and(|v| v != 0) {
                return false;
            }
            if let Some(i) = doc.dom.get_by_ref(rule) {
                if i.properties.iter().any(|(key, value)| {
                    key.as_str().ends_with("Override")
                        && matches!(value, Variant::Int64(id) if *id > 0)
                }) {
                    return false;
                }
            }
        }
    }
    let Some(starter) = starter else { return true };
    if named_child(doc, starter, "StarterHumanoid").is_some() {
        return false;
    }
    let Some(scripts) = doc.find_child(starter, "StarterCharacterScripts") else {
        return true;
    };
    !doc.dom.descendants_of(scripts).any(|i| {
        matches!(
            i.class.as_str(),
            "BodyColors"
                | "Accessory"
                | "Hat"
                | "CharacterMesh"
                | "Shirt"
                | "ShirtGraphic"
                | "Pants"
                | "HumanoidDescription"
        )
    })
}

fn rgb([r, g, b]: [u8; 3]) -> Color3uint8 {
    Color3uint8::new(r, g, b)
}

fn mesh(id: &str, [x, y, z]: [f32; 3], [dx, dy, dz]: [f32; 3]) -> InstanceBuilder {
    InstanceBuilder::new("SpecialMesh")
        .with_name("Mesh")
        .with_property("MeshType", Enum::from_u32(5))
        .with_property("MeshId", ContentId::from(id))
        .with_property("Scale", Vector3::new(x, y, z))
        .with_property("Offset", Vector3::new(dx, dy, dz))
}

pub(super) fn dress(doc: &mut Document, model: Ref) {
    let Some(head) = named_child(doc, model, "Head") else {
        return;
    };
    // Two small immutable meshes shared by all players and respawns.
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        assets::register_generated(BODY, mesh_v2(&body()));
        assets::register_generated(HAIR, mesh_v2(&hair()));
    });

    // Inset the arm visuals toward the shoulders, keeping the grip and elbow
    // pivots. Cuffed sleeves, jeans and off-white trainers move with each limb.
    for (name, size, offset, colour) in [
        ("UpperTorso", [1.93, 1.65, 1.02], [0.0; 3], SHIRT),
        ("LowerTorso", [1.82, 0.49, 0.99], [0.0; 3], [24, 105, 167]),
    ] {
        dress_part(doc, model, name, size, offset, colour);
    }
    for (side, inset) in [("Left", 0.15), ("Right", -0.15)] {
        for (limb, size, offset, colour) in [
            ("UpperArm", [0.86, 1.06, 0.90], [inset, 0.0, 0.0], SHIRT),
            ("LowerArm", [0.75, 1.01, 0.76], [inset, 0.0, 0.0], SKIN),
            ("Hand", [0.71, 0.43, 0.75], [inset, -0.02, 0.0], SKIN),
            ("UpperLeg", [0.93, 1.21, 0.95], [0.0; 3], DENIM),
            ("LowerLeg", [0.88, 1.18, 0.88], [0.0; 3], DENIM),
            (
                "Foot",
                [0.95, 0.42, 1.21],
                [0.0, 0.06, -0.125],
                [226, 233, 239],
            ),
        ] {
            dress_part(doc, model, &format!("{side}{limb}"), size, offset, colour);
        }
    }

    let handle = Ref::new();
    let mount = Xform {
        pos: Vec3::Y * 0.6,
        rot: Mat3::IDENTITY,
    }
    .to_cframe();
    let weld = InstanceBuilder::new("Weld")
        .with_name("AccessoryWeld")
        .with_property("Part0", Variant::Ref(handle))
        .with_property("Part1", Variant::Ref(head))
        .with_property("C1", mount);
    let hair = InstanceBuilder::new("Part")
        .with_name("Handle")
        .with_referent(handle)
        .with_property("Size", Vector3::new(1.38, 1.1, 1.45))
        .with_property("Color", rgb([70, 42, 35]))
        .with_property("Material", Enum::from_u32(272))
        .with_property("Massless", true)
        .with_property("CanCollide", false)
        .with_property("CanTouch", false)
        .with_property("CanQuery", false)
        .with_child(InstanceBuilder::new("Attachment").with_name("HairAttachment"))
        .with_child(mesh(HAIR, [1.0; 3], [0.0; 3]))
        .with_child(weld);
    doc.dom.insert(
        model,
        InstanceBuilder::new("Accessory")
            .with_name("Side Sweep")
            .with_property("AccessoryType", Enum::from_u32(2))
            .with_child(hair),
    );
}

fn dress_part(
    doc: &mut Document,
    model: Ref,
    name: &str,
    size: [f32; 3],
    offset: [f32; 3],
    colour: [u8; 3],
) {
    let Some(part) = named_child(doc, model, name) else {
        return;
    };
    if let Some(i) = doc.dom.get_by_ref_mut(part) {
        i.properties
            .insert(ustr("Color"), Variant::Color3uint8(rgb(colour)));
    }
    doc.dom.insert(part, mesh(BODY, size, offset));
}

/// Sample a closed cube with consistent outward winding. A map supplies the
/// rounded surface position and its smooth normal for each vertex.
fn surface(g: &mut Geometry, grid: &[f32], point: impl Fn(Vec3) -> (Vec3, Vec3)) {
    for (u, v) in [(Vec3::X, Vec3::Y), (Vec3::Y, Vec3::Z), (Vec3::Z, Vec3::X)] {
        for v in [v, -v] {
            let face = u.cross(v);
            for x in grid.windows(2) {
                for y in grid.windows(2) {
                    for (a, b) in [(0, 0), (1, 0), (1, 1), (0, 0), (1, 1), (0, 1)] {
                        let (p, n) = point(face + u * x[a] + v * y[b]);
                        g.positions.push(p);
                        g.normals.push(n);
                    }
                }
            }
        }
    }
}

fn body() -> Geometry {
    let mut g = Geometry::default();
    surface(&mut g, &[-1.0, -0.73, 0.73, 1.0], |p| {
        let inner = p.clamp(Vec3::splat(-0.73), Vec3::splat(0.73));
        let n = (p - inner).normalize();
        (inner * 0.5 + n * 0.135, n)
    });
    g
}

fn hair() -> Geometry {
    let mut g = Geometry::default();
    // Crown, back, temples and side-swept locks in HairAttachment space.
    for (center, radii, roll) in [
        ([0.0, -0.14, 0.03], [0.69, 0.44, 0.68], 0.0),
        ([0.0, -0.39, 0.31], [0.61, 0.54, 0.41], 0.0),
        ([-0.54, -0.36, 0.02], [0.14, 0.36, 0.36], 0.04),
        ([0.54, -0.36, 0.02], [0.14, 0.36, 0.36], -0.04),
        ([-0.18, -0.05, -0.43], [0.53, 0.22, 0.29], 0.34),
        ([-0.08, 0.09, -0.24], [0.54, 0.24, 0.38], 0.16),
        ([0.42, -0.16, -0.39], [0.26, 0.19, 0.26], -0.56),
    ] {
        let rotation = Mat3::from_rotation_z(roll);
        let radii = Vec3::from(radii);
        surface(&mut g, &[-1.0, -0.42, 0.0, 0.42, 1.0], |p| {
            let dir = p.normalize();
            (
                Vec3::from(center) + rotation * (dir * radii),
                rotation * (dir / radii).normalize(),
            )
        });
    }
    g
}
