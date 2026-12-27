//! Reflections from a place are world aligned. The active Sky still supplies the
//! background, atmospheric light and diffuse irradiance, including during edits.
use super::{address, attribute, number, text};
use rbx_dom_weak::{
    Instance, WeakDom,
    types::{Attributes, ContentId, Ref, Variant, Vector3},
};

/// The packer's original id allocation. A changed face outside it belongs to
/// the author even when a previous pack left its backup on the Sky.
pub const FIRST_ID: u64 = 8_800_000_000_000_000;
pub const ID_COUNT: u64 = 100_000_000_000_000;
/// Property, content alias, file suffix and corresponding ground address.
pub const SIDES: [(&str, &str, &str, &str); 6] = [
    ("SkyboxBk", "SkyboxBackContent", "Bk", "NexaGroundBk"),
    ("SkyboxDn", "SkyboxDownContent", "Dn", "NexaGroundDn"),
    ("SkyboxFt", "SkyboxFrontContent", "Ft", "NexaGroundFt"),
    ("SkyboxLf", "SkyboxLeftContent", "Lf", "NexaGroundLf"),
    ("SkyboxRt", "SkyboxRightContent", "Rt", "NexaGroundRt"),
    ("SkyboxUp", "SkyboxUpContent", "Up", "NexaGroundUp"),
];
const OLD: &str = "NexaSurround";
const ENABLED: &str = "NexaGround";
const LEGACY: &str = "NexaGroundLegacy";

/// The addresses stay in their original form for normal asset resolution,
/// including Studio content addresses with hashes.
pub struct Ground<'a> {
    pub faces: [&'a str; 6],
    pub legacy: bool,
    pub enabled: bool,
}

pub fn ground(sky: &Instance) -> Option<Ground<'_>> {
    if sky.class != "Sky" && sky.class != "Lighting" {
        return None;
    }
    let Variant::Bool(on) = attribute(sky, ENABLED)? else { return None };
    let mut faces = [""; 6];
    for (out, (_, _, _, name)) in faces.iter_mut().zip(SIDES) {
        *out = text(sky, name).filter(|s| !s.is_empty())?;
    }
    Some(Ground {
        faces,
        legacy: matches!(attribute(sky, LEGACY), Some(Variant::Bool(true))),
        enabled: *on && !matches!(attribute(sky, OLD), Some(Variant::Bool(false))),
    })
}

/// Save only references. Preserve an explicit opt-out, also when repacking.
pub fn attach(sky: &mut Instance, faces: [String; 6], legacy: bool) {
    let mut marks = match sky.properties.remove(&"Attributes".into()) {
        Some(Variant::Attributes(marks)) => marks,
        _ => Attributes::new(),
    };
    if marks.get(ENABLED).is_none() {
        marks.insert(ENABLED.into(), Variant::Bool(true));
    }
    marks.insert(LEGACY.into(), Variant::Bool(legacy));
    for ((_, _, _, key), face) in SIDES.into_iter().zip(faces) {
        marks.insert(key.into(), Variant::String(face));
    }
    sky.properties.insert("Attributes".into(), Variant::Attributes(marks));
}

fn generated(sky: &Instance, prop: &str, content: &str) -> Option<String> {
    let uri = [prop, content].into_iter().find_map(|name| {
        match sky.properties.get(&name.into())? {
            Variant::ContentId(v) => Some(v.as_str()),
            Variant::Content(v) => v.as_uri(),
            Variant::String(v) => Some(v.as_str()),
            _ => None,
        }
        .filter(|s| !s.is_empty())
    })?;
    let id = address::parse(uri).map(|a| a.id).or_else(|| uri.strip_prefix("rbxassetid://")?.parse().ok())?;
    (FIRST_ID..FIRST_ID + ID_COUNT).contains(&id).then(|| uri.to_owned())
}

fn child(dom: &WeakDom, parent: Ref, class: &str) -> Option<Ref> {
    dom.get_by_ref(parent)?
        .children()
        .iter()
        .rev()
        .copied()
        .find(|&r| dom.get_by_ref(r).is_some_and(|i| i.class == class))
}

/// Older files replaced the Sky itself and disabled haze. Undo that operation
/// once, before scripts run. Never reapply old values to subsequent edits.
pub fn restore(dom: &mut WeakDom) {
    let Some(light) = child(dom, dom.root_ref(), "Lighting") else { return };
    let Some(id) = child(dom, light, "Sky") else { return };
    let Some(sky) = dom.get_by_ref(id) else { return };
    if !matches!(attribute(sky, OLD), Some(Variant::Bool(true))) {
        return;
    }
    let mut before: [String; 6] = Default::default();
    for (out, (_, _, side, _)) in before.iter_mut().zip(SIDES) {
        let Some(uri) = text(sky, &format!("Before{side}")) else { return };
        *out = uri.to_owned();
    }
    let faces = SIDES.map(|(prop, content, _, _)| generated(sky, prop, content).unwrap_or_default());
    let turn = attribute(sky, "BeforeTurn").cloned();
    let haze = number(sky, "BeforeHaze").map(|v| v as f32).filter(|v| v.is_finite());
    let Some(sky) = dom.get_by_ref_mut(id) else { return };
    for (((prop, content, _, _), uri), face) in SIDES.into_iter().zip(before).zip(&faces) {
        if !face.is_empty() {
            sky.properties.remove(&content.into());
            sky.properties.insert(prop.into(), Variant::ContentId(ContentId::from(uri)));
        }
    }
    if faces.iter().all(|s| !s.is_empty()) {
        attach(sky, faces, true);
    }
    if let Some(turn @ Variant::Vector3(_)) = turn {
        if sky
            .properties
            .get(&"SkyboxOrientation".into())
            .is_none_or(|v| matches!(v, Variant::Vector3(turn) if *turn == Vector3::new(0.0, 0.0, 0.0)))
        {
            sky.properties.insert("SkyboxOrientation".into(), turn);
        }
    }
    if let Some(Variant::Attributes(attrs)) = sky.properties.get_mut(&"Attributes".into()) {
        attrs.remove(OLD);
    }
    if let (Some(haze), Some(air)) = (haze, child(dom, light, "Atmosphere").and_then(|r| dom.get_by_ref_mut(r))) {
        if matches!(air.properties.get(&"Haze".into()), Some(Variant::Float32(0.0) | Variant::Float64(0.0))) {
            air.properties.insert("Haze".into(), Variant::Float32(haze));
        }
    }
}

#[test]
fn restore_old_skies_once_and_respect_edits() {
    use rbx_dom_weak::InstanceBuilder;
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let light = dom.insert(dom.root_ref(), InstanceBuilder::new("Lighting"));
    let air = dom.insert(light, InstanceBuilder::new("Atmosphere").with_property("Haze", 0.0f32));
    let mut marks = Attributes::new();
    marks.insert(OLD.into(), Variant::Bool(true));
    marks.insert("BeforeHaze".into(), Variant::Float64(1.25));
    let turn = Vector3::new(1.0, 2.0, 3.0);
    marks.insert("BeforeTurn".into(), Variant::Vector3(turn));
    let mut sky = InstanceBuilder::new("Sky");
    for (i, (prop, _, suffix, _)) in SIDES.into_iter().enumerate() {
        marks.insert(format!("Before{suffix}"), Variant::String(format!("rbxassetid://{i}")));
        sky = sky.with_property(prop, ContentId::from(format!("rbxassetid://{}", FIRST_ID + i as u64)));
    }
    let id = dom.insert(light, sky.with_property("Attributes", marks));
    restore(&mut dom);
    let sky = dom.get_by_ref(id).unwrap();
    let old = ground(sky).unwrap();
    assert!(old.legacy && old.enabled);
    assert_eq!(old.faces[0], format!("rbxassetid://{FIRST_ID}"));
    assert_eq!(sky.properties[&"SkyboxFt".into()], Variant::ContentId(ContentId::from("rbxassetid://2")));
    assert_eq!(sky.properties[&"SkyboxOrientation".into()], Variant::Vector3(turn));
    assert_eq!(dom.get_by_ref(air).unwrap().properties[&"Haze".into()], Variant::Float32(1.25));

    let sky = dom.get_by_ref_mut(id).unwrap();
    let Variant::Attributes(attrs) = sky.properties.get_mut(&"Attributes".into()).unwrap() else { panic!() };
    attrs.insert(ENABLED.into(), Variant::Bool(false));
    sky.properties.insert("SkyboxFt".into(), Variant::String("new".into()));
    dom.get_by_ref_mut(air).unwrap().properties.insert("Haze".into(), Variant::Float32(0.0));
    restore(&mut dom);
    let sky = dom.get_by_ref(id).unwrap();
    assert!(!ground(sky).unwrap().enabled);
    assert_eq!(sky.properties[&"SkyboxFt".into()], Variant::String("new".into()));
    assert_eq!(dom.get_by_ref(air).unwrap().properties[&"Haze".into()], Variant::Float32(0.0));
}
