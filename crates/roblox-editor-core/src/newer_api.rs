//! What Roblox added since the bundled reflection database was made: the
//! creatable classes and the saved properties that only api-dump.json knows,
//! with the published defaults (api_stubs.rs), so that instances keep them
//! like any other property: saved, loaded, cloned, replicated and drawn.

use std::collections::HashMap;

use rbx_dom_weak::types::{
    CFrame, Color3, ColorSequence, ColorSequenceKeypoint, Content, Enum, Matrix3, NumberRange, NumberSequence,
    NumberSequenceKeypoint, Ref, Variant, Vector2, Vector3,
};
use rbx_reflection::{
    ClassDescriptor, DataType, PropertyDescriptor, PropertyKind, PropertySerialization, ReflectionDatabase, Scriptability,
};

use crate::api::{self, Api, Kind};
use crate::api_stubs::STUBS;

/// Adds them to `db`, leaving what it has.
pub fn extend(db: &mut ReflectionDatabase<'static>) {
    let Some(api) = api::get() else { return };
    let defaults: HashMap<(&str, &str), &str> =
        STUBS.iter().filter(|s| s.kind == Kind::Property).map(|s| ((s.class, s.member), s.default)).collect();
    for name in &api.class_order {
        let class = &api.classes[name];
        if !db.classes.contains_key(name.as_str()) {
            if !class.creatable {
                continue;
            }
            let mut c = ClassDescriptor::new(name);
            c.superclass = class.superclass.as_deref();
            db.classes.insert(name, c);
        }
        for prop in &class.order {
            let m = &class.members[prop];
            if m.kind != Kind::Property || m.read_only || !(m.can_save && m.can_load) {
                continue;
            }
            // (Not one a superclass of it or it has already.)
            let known = {
                let c = &db.classes[name.as_str()];
                let found = db.superclasses_iter(c).any(|c| c.properties.contains_key(prop.as_str()));
                found
            };
            let Some(((cat, ty), text)) = m.value_type.as_ref().zip(defaults.get(&(name.as_str(), prop.as_str()))) else {
                continue;
            };
            let Some(default) = value(api, cat, ty, text).filter(|_| !known) else { continue };
            let data_type = if cat == "Enum" { DataType::Enum(ty) } else { DataType::Value(default.ty()) };
            let mut p = PropertyDescriptor::new(prop, data_type);
            p.scriptability = Scriptability::ReadWrite;
            let c = db.classes.get_mut(name.as_str()).expect("added above");
            c.properties.insert(prop, p);
            c.default_properties.insert(prop, default);
        }
    }
    input_sink(db);
}

/// GuiObject.InputSink: scripts read and write it like any property, but no
/// file holds it (API dump: neither loaded nor saved).
fn input_sink(db: &mut ReflectionDatabase<'static>) {
    const NAME: &str = "InputSink";
    if let Some(c) = db.classes.get_mut("GuiObject") {
        let mut p = PropertyDescriptor::new(NAME, DataType::Enum(NAME));
        p.scriptability = Scriptability::ReadWrite;
        p.kind = PropertyKind::Canonical { serialization: PropertySerialization::DoesNotSerialize };
        c.properties.insert(NAME, p);
    }
    for (class, sink) in [("GuiObject", InputSink::None), ("GuiButton", InputSink::Activate)] {
        if let Some(c) = db.classes.get_mut(class) {
            c.default_properties.insert(NAME, Variant::Enum(Enum::from_u32(sink as u32)));
        }
    }
}

/// Enum.InputSink: what a GuiObject keeps from what is beneath it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InputSink {
    None = 0,
    /// Presses and taps.
    Activate = 1,
    /// Every input, the pointer's hover too.
    All = 100,
}

impl InputSink {
    pub fn from_value(value: u32) -> Option<Self> {
        [Self::None, Self::Activate, Self::All].into_iter().find(|s| *s as u32 == value)
    }
}

/// The value of a default of api_stubs.rs (a Luau expression of the few forms
/// tools/gen_stubs.py writes). None for the types no such property has.
fn value(api: &Api, cat: &str, ty: &str, text: &str) -> Option<Variant> {
    if cat == "Class" {
        return Some(Variant::Ref(Ref::none()));
    }
    if cat == "Enum" {
        let item = text.rsplit('.').next()?;
        let (_, v) = api.enums.get(ty)?.iter().find(|(name, _)| name == item)?;
        return Some(Variant::Enum(Enum::from_u32(*v)));
    }
    let n: Vec<f64> = text
        .split(['(', ')', '{', '}', ',', ' '])
        .filter_map(|t| match t {
            "math.huge" => Some(f64::INFINITY),
            "-math.huge" => Some(f64::NEG_INFINITY),
            _ => t.parse().ok(),
        })
        .collect();
    let at = |i: usize| n.get(i).copied().unwrap_or(0.0) as f32;
    let vector = |i: usize| Vector3::new(at(i), at(i + 1), at(i + 2));
    let color = |i: usize| Color3::new(at(i), at(i + 1), at(i + 2));
    Some(match ty {
        "bool" => Variant::Bool(text == "true"),
        "int" => Variant::Int32(*n.first()? as i32),
        "int64" => Variant::Int64(*n.first()? as i64),
        "float" => Variant::Float32(*n.first()? as f32),
        "double" => Variant::Float64(*n.first()?),
        "string" => Variant::String(serde_json::from_str(text).ok()?),
        "Vector2" => Variant::Vector2(Vector2::new(at(0), at(1))),
        "Vector3" => Variant::Vector3(vector(0)),
        "Color3" => Variant::Color3(color(0)),
        "CFrame" if n.len() < 12 => Variant::CFrame(CFrame::new(vector(0), Matrix3::identity())),
        "CFrame" => Variant::CFrame(CFrame::new(vector(0), Matrix3::new(vector(3), vector(6), vector(9)))),
        "NumberRange" => Variant::NumberRange(NumberRange::new(at(0), n.get(1).map_or(at(0), |v| *v as f32))),
        "NumberSequence" if n.len() < 3 => Variant::NumberSequence(NumberSequence {
            keypoints: [0.0, 1.0].map(|t| NumberSequenceKeypoint::new(t, at(0), 0.0)).to_vec(),
        }),
        "NumberSequence" => Variant::NumberSequence(NumberSequence {
            keypoints: (0..n.len() / 3).map(|k| NumberSequenceKeypoint::new(at(3 * k), at(3 * k + 1), at(3 * k + 2))).collect(),
        }),
        "ColorSequence" if n.len() < 4 => Variant::ColorSequence(ColorSequence {
            keypoints: [0.0, 1.0].map(|t| ColorSequenceKeypoint::new(t, color(0))).to_vec(),
        }),
        "ColorSequence" => Variant::ColorSequence(ColorSequence {
            keypoints: (0..n.len() / 4).map(|k| ColorSequenceKeypoint::new(at(4 * k), color(4 * k + 1))).collect(),
        }),
        "Content" => Variant::Content(match text.split('"').nth(1) {
            Some(uri) => Content::from_uri(uri),
            None => Content::none(),
        }),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{self, Document};
    use rbx_dom_weak::InstanceBuilder;

    fn default(class: &str, prop: &str) -> Variant {
        let db = doc::db();
        db.find_default_property(&db.classes[class], prop).unwrap_or_else(|| panic!("{class}.{prop}")).clone()
    }

    #[test]
    fn newer_members_have_their_published_defaults() {
        let even = |v: f32| {
            Variant::NumberSequence(NumberSequence {
                keypoints: vec![NumberSequenceKeypoint::new(0.0, v, 0.0), NumberSequenceKeypoint::new(1.0, v, 0.0)],
            })
        };
        assert_eq!(default("ParticleEmitter", "BaseWarpStrength"), even(1.0));
        assert_eq!(default("ParticleEmitter2D", "Size"), even(32.0));
        assert_eq!(default("ParticleEmitter2D", "Lifetime"), Variant::NumberRange(NumberRange::new(5.0, 10.0)));
        assert_eq!(default("ParticleEmitter2D", "EmissionMode"), Variant::Enum(Enum::from_u32(1)));
        assert_eq!(default("AvatarCollisionRules", "HitboxSize"), Variant::Vector3(Vector3::new(2.0, 5.5, 1.0)));
        assert_eq!(default("FollowTwistBoneBehavior", "Weight"), Variant::Float32(0.5));
        assert_eq!(default("NavigationLink", "Label"), Variant::String("Jump".into()));
    }

    #[test]
    fn input_sink_has_its_defaults_and_stays_out_of_files() {
        for (class, sink) in [("Frame", 0), ("TextBox", 0), ("TextButton", 1), ("ImageButton", 1)] {
            assert_eq!(default(class, "InputSink"), Variant::Enum(Enum::from_u32(sink)), "{class}");
        }
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        d.dom.insert(ws, InstanceBuilder::new("Frame").with_property("InputSink", Variant::Enum(Enum::from_u32(100))));
        for xml in [false, true] {
            let mut out = Vec::new();
            doc::local_to_writer(&d.dom, d.dom.root().children(), xml, &mut out).unwrap();
            assert!(!out.windows(9).any(|w| w == b"InputSink"), "xml {xml}");
            let back = Document::from_place_bytes(&out, "back".into()).unwrap();
            let frame = back.dom.descendants().find(|i| i.class == "Frame").unwrap();
            assert!(!frame.properties.contains_key(&rbx_dom_weak::ustr("InputSink")), "xml {xml}");
        }
    }

    /// Both file formats keep newer properties and classes, and one that is
    /// not set stays at its default beside one that is.
    #[test]
    fn newer_members_are_saved_and_loaded() {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        let erosion = Variant::NumberSequence(NumberSequence {
            keypoints: vec![NumberSequenceKeypoint::new(0.0, 0.0, 0.0), NumberSequenceKeypoint::new(1.0, 1.0, 0.25)],
        });
        let detail = Variant::Content(Content::from_uri("rbxassetid://1"));
        let range = Variant::NumberRange(NumberRange::new(-5.0, 5.0));
        for class in ["ParticleEmitter", "ParticleEmitter2D"] {
            d.dom.insert(ws, InstanceBuilder::new(class).with_name(format!("{class}Set")).with_properties([
                ("AlphaErosion", erosion.clone()),
                ("DetailContent", detail.clone()),
                ("DetailEnabled", Variant::Bool(true)),
                ("DetailSize", erosion.clone()),
                ("WarpRotation", range.clone()),
            ]));
            d.dom.insert(ws, InstanceBuilder::new(class).with_name(format!("{class}Unset")));
        }
        for xml in [false, true] {
            let mut out = Vec::new();
            doc::local_to_writer(&d.dom, d.dom.root().children(), xml, &mut out).unwrap();
            let back = Document::from_place_bytes(&out, "back".into()).unwrap();
            let ws = back.dom.get_by_ref(back.workspace().unwrap()).unwrap();
            let named = |name: String| {
                ws.children().iter().copied().find(|c| back.dom.get_by_ref(*c).unwrap().name == name).unwrap()
            };
            for class in ["ParticleEmitter", "ParticleEmitter2D"] {
                let set = named(format!("{class}Set"));
                for (prop, v) in [("AlphaErosion", &erosion), ("DetailContent", &detail), ("DetailSize", &erosion), ("WarpRotation", &range)] {
                    assert_eq!(back.prop(set, prop).as_ref(), Some(v), "{class}.{prop} xml {xml}");
                }
                let unset = named(format!("{class}Unset"));
                for prop in ["DetailSize", "DetailContent", "WarpRotation"] {
                    let v = back.prop(unset, prop).unwrap_or_else(|| default(class, prop));
                    assert_eq!(v, default(class, prop), "{class}.{prop} xml {xml}");
                }
            }
        }
    }
}
