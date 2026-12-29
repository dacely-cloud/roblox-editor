//! Materials of the copy for Roblox Studio. Studio shows no picture of its
//! content folder through a SurfaceAppearance that is saved in a place, but it
//! does show one as a MeshPart's own texture. So the copy has the colour
//! picture there, and what the SurfaceAppearance said goes into
//! `ReplicatedStorage.NexaMaterials`: one Configuration for each different
//! material, and in `Images` its pictures at a size an EditableImage can have.
//! `loader/Materials.luau` builds the full materials from that.

use super::super::super::{attribute, number, stores, text};
use super::super::{asset_id, attributes, child, service, LOADER_ATTRIBUTE, LOCAL_ID, PLUGIN};
use super::TABLE_SCHEMA;
use rbx_dom_weak::{
    types::{Attributes, Color3, Content, Enum, Ref, Tags, Variant},
    Instance, InstanceBuilder, WeakDom,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[cfg(test)]
mod tests;

/// The folder under ReplicatedStorage.
const FOLDER: &str = "NexaMaterials";
/// Tag of each part with a material and of each template that scripts clone,
/// and the attribute that names its row.
const MARK: &str = "NexaMaterial";
/// Attribute with the texture the part had before.
const TEXTURE: &str = "NexaTexture";
/// The links belong to the individual part, even when its material row is shared.
const LAMPS: &str = "NexaClothLamps";
const LAMP_SCHEMA: &str = "nexa.cloth-lamps.v1";
/// Largest side of an EditableImage (engine API reference, EditableImage.Size).
const SIDE: f64 = 1024.0;
/// Side of the copy for Play, where all EditableImages share a small budget.
const SMALL: f64 = 512.0;
pub(super) const MAPS: [&str; 5] = ["ColorMap", "NormalMap", "RoughnessMap", "MetalnessMap", "EmissiveMask"];
/// Properties outside CreateSurfaceAppearanceAsync's map dictionary.
/// Some are available only with Studio's surface controls enabled.
const EXTRA_CONTENT: [&str; 2] = ["OcclusionMap", "TexturePack"];
const SCALARS: [&str; 12] = [
    "EmissiveStrength", "Roughness", "RoughnessScale", "Metalness", "MetalnessScale", "SpecularWeight",
    "CoatWeight", "CoatFlattenNormal", "CoatRoughness", "CoatDarkening", "OcclusionStrength", "MicroOcclusionStrength",
];
/// Attribute prefix of what the SurfaceAppearance's own attributes were.
const OWN: &str = "Own_";
const BAKER: &str = include_str!("../../loader/MaterialBaker.luau");
const CODE: &str = include_str!("../../loader/Materials.luau");
const WAVES: &str = include_str!("../../loader/PoolWaves.luau");
const WET: &str = include_str!("../../loader/WetMaterials.luau");
/// Match the marker itself. The checkout may end its lines with LF or CRLF.
const CODEC_END: &str = "-- End of Codec.";

fn materials() -> String {
    format!("\nlocal BAKE_BYTES = {}\n{BAKER}\n{CODE}", crate::mech::STUDIO_BAKE_BYTES)
}

/// The plugin for edit mode, with what builds the materials.
pub(in super::super) fn plugin_source() -> String {
    format!("{PLUGIN}{}", materials())
}

/// The LocalScript that builds the materials in Play.
fn client_source(plugin: &str, covers: bool) -> String {
    let (_, start) = plugin.split_once("-- Codec:").expect("Studio plugin must include the shared codec");
    let (codec, _) = start.split_once(CODEC_END).expect("Studio plugin must mark the end of the shared codec");
    let wet = if covers {
        use crate::mech::{REFLECTION_WET_DEFAULT, REFLECTION_WET_GRAIN, REFLECTION_WET_LIMIT};
        format!(
            "local WET_SIDE, WET_DEFAULT, WET_GRAIN, WET_LIMIT = {SMALL}, {REFLECTION_WET_DEFAULT}, {REFLECTION_WET_GRAIN}, {REFLECTION_WET_LIMIT}\n{WAVES}\n{WET}\n"
        )
    } else {
        String::new()
    };
    format!("--!native\n-- Codec:{codec}{CODEC_END}\n{wet}{}", materials())
}

#[test]
fn line_endings_do_not_change_the_material_decoder_in_play() {
    let plugin = PLUGIN.replace("\r\n", "\n");
    let source = client_source(&plugin, false);
    assert!(source.contains("function Codec.decodeImage"));
    assert!(!source.contains("CreateToolbar"));
    assert!(!source.contains("NexaWetFinish"));
    assert!(client_source(&plugin, true).contains("NexaWetFinish"));
    let windows = client_source(&plugin.replace('\n', "\r\n"), false);
    assert!(windows.contains("function Codec.decodeImage"));
    assert_eq!(windows.replace("\r\n", "\n"), source.replace("\r\n", "\n"));
}

pub(super) fn uri(value: &Variant) -> Option<&str> {
    match value {
        Variant::Content(c) => c.as_uri(),
        Variant::ContentId(c) => Some(c.as_str()),
        _ => None,
    }
}

fn lamp_cloth(inst: &Instance) -> bool {
    number(inst, "ClothGlow").is_some()
        && matches!(inst.properties.get(&"Tags".into()), Some(Variant::Tags(tags)) if tags.iter().any(|tag| tag == "LampCloth"))
}

fn lamp_link(link: &Instance) -> bool {
    link.class == "ObjectValue" && link.name == "ClothLamp" && link.children().is_empty() && matches!(attribute(link, "Was"), Some(Variant::Vector3(_)))
}

fn can_stage_lamps(dom: &WeakDom, inst: &Instance) -> bool {
    let Some(part) = dom.get_by_ref(inst.parent()) else { return false };
    lamp_cloth(inst)
        && !part.children().iter().any(|&r| dom.get_by_ref(r).is_some_and(|i| i.name == LAMPS))
        && inst.children().iter().all(|&r| {
            let Some(link) = dom.get_by_ref(r).filter(|i| lamp_link(i)) else { return false };
            let Some(Variant::Ref(target)) = link.properties.get(&"Value".into()) else { return false };
            dom.get_by_ref(*target).is_some_and(|i| matches!(i.class.as_str(), "PointLight" | "SpotLight" | "SurfaceLight"))
        })
}

/// Preserve the actual ObjectValues. A light can be shared by several pieces
/// of cloth or live outside the part's subtree.
fn stage_lamps(dom: &mut WeakDom, surface: Ref, part: Ref, row: &str) {
    let Some(inst) = dom.get_by_ref(surface).filter(|i| !i.children().is_empty()) else { return };
    let links = inst.children().to_vec();
    let settings = attributes(&[("Schema", Variant::String(LAMP_SCHEMA.into())), ("Row", Variant::String(row.into()))]);
    let folder = dom.insert(part, InstanceBuilder::new("Folder").with_name(LAMPS).with_property("Attributes", settings));
    for link in links {
        dom.transfer_within(link, folder);
    }
}

fn restore_lamps(dom: &mut WeakDom, surface: Ref, part: Ref, row: &str) {
    if !dom.get_by_ref(surface).is_some_and(lamp_cloth) {
        return;
    }
    let Some(part) = dom.get_by_ref(part) else { return };
    let Some(folder) = part.children().iter().filter_map(|&r| dom.get_by_ref(r)).find(|i| {
        i.class == "Folder" && i.name == LAMPS && text(i, "Schema") == Some(LAMP_SCHEMA) && text(i, "Row") == Some(row)
    }) else { return };
    let links = folder.children().to_vec();
    let folder = folder.referent();
    for link in links {
        // A light may have been removed or reassigned while editing this copy.
        if dom.get_by_ref(link).is_some_and(lamp_link) {
            dom.transfer_within(link, surface);
        }
    }
    if dom.get_by_ref(folder).is_some_and(|i| i.children().is_empty()) {
        dom.destroy(folder);
    }
}

/// Whether a property holds one of the pictures.
fn map(key: &str) -> bool {
    let name = key.strip_suffix("Content").unwrap_or(key);
    MAPS.contains(&name) || EXTRA_CONTENT.contains(&name)
}

/// One SurfaceAppearance as attributes, or `None` when it has no local picture
/// or holds something a row cannot.
fn row(dom: &WeakDom, surface: Ref) -> Option<Attributes> {
    let inst = dom.get_by_ref(surface).filter(|i| i.class == "SurfaceAppearance")?;
    if !inst.children().is_empty() && !can_stage_lamps(dom, inst) {
        return None;
    }
    let mut pairs = Attributes::new();
    let mut local = false;
    for (key, value) in &inst.properties {
        let name = key.as_str().strip_suffix("Content").unwrap_or(key.as_str());
        match value {
            _ if MAPS.contains(&name) || EXTRA_CONTENT.contains(&name) => {
                if let Some(uri) = uri(value).filter(|u| !u.is_empty()) {
                    local |= MAPS.contains(&name) && asset_id(uri).is_some_and(|id| id >= LOCAL_ID);
                    pairs.insert(name.into(), Variant::String(uri.into()));
                }
            }
            Variant::Enum(e) if matches!(name, "AlphaMode" | "ResampleMode") => {
                pairs.insert(name.into(), Variant::Float64(f64::from(e.to_u32())));
            }
            Variant::Color3(c) if matches!(name, "Color" | "EmissiveTint" | "CoatColor") => {
                pairs.insert(name.into(), Variant::Color3(*c));
            }
            Variant::Color3uint8(c) if matches!(name, "Color" | "EmissiveTint" | "CoatColor") => {
                pairs.insert(name.into(), Variant::Color3(Color3::from(*c)));
            }
            Variant::Float32(v) if SCALARS.contains(&name) => {
                pairs.insert(name.into(), Variant::Float32(*v));
            }
            Variant::Int32(v) if name == "SurfaceSlot" => {
                pairs.insert(name.into(), Variant::Int32(*v));
            }
            Variant::Attributes(own) => {
                for (name, value) in own.iter() {
                    pairs.insert(format!("{OWN}{name}"), value.clone());
                }
            }
            Variant::Tags(tags) if !tags.is_empty() => {
                pairs.insert("Tags".into(), Variant::String(tags.iter().collect::<Vec<_>>().join("\n")));
            }
            _ => {}
        }
    }
    pairs.insert("Title".into(), Variant::String(inst.name.clone()));
    local.then_some(pairs)
}

/// Sets the texture of a MeshPart under the name the place uses for it.
pub(super) fn set_texture(dom: &mut WeakDom, part: Ref, uri: &str) -> String {
    let Some(inst) = dom.get_by_ref_mut(part) else { return String::new() };
    let old = ["TextureContent", "TextureID"].into_iter().filter_map(|k| inst.properties.remove(&k.into()));
    let old = old.filter_map(|v| self::uri(&v).map(str::to_string)).find(|u| !u.is_empty()).unwrap_or_default();
    let new = if uri.is_empty() { Content::none() } else { Content::from_uri(uri) };
    inst.properties.insert("TextureContent".into(), Variant::Content(new));
    old
}

/// Changes a part's attributes and tags.
pub(super) fn mark(dom: &mut WeakDom, part: Ref, set: &[(&str, Option<String>)], tagged: bool) {
    let Some(inst) = dom.get_by_ref_mut(part) else { return };
    let mut own = match inst.properties.remove(&"Attributes".into()) {
        Some(Variant::Attributes(own)) => own,
        _ => Attributes::new(),
    };
    for (name, value) in set {
        match value {
            Some(value) => drop(own.insert((*name).into(), Variant::String(value.clone()))),
            None => drop(own.remove(*name)),
        }
    }
    inst.properties.insert("Attributes".into(), Variant::Attributes(own));
    let mut tags = Tags::new();
    if let Some(Variant::Tags(old)) = inst.properties.get(&"Tags".into()) {
        old.iter().filter(|t| *t != MARK).for_each(|t| tags.push(t));
    }
    if tagged {
        tags.push(MARK);
    }
    inst.properties.insert("Tags".into(), Variant::Tags(tags));
}

/// One stored level of an image as a module that holds nothing else.
fn level(inst: &Instance, name: &str) -> Option<InstanceBuilder> {
    let pairs = [
        ("Format", Variant::String(text(inst, "Format")?.into())),
        ("Width", Variant::Float64(number(inst, "Width")?)),
        ("Height", Variant::Float64(number(inst, "Height")?)),
        ("Bytes", Variant::Float64(number(inst, "Bytes")?)),
    ];
    let module = InstanceBuilder::new("ModuleScript").with_name(name);
    let module = module.with_property("Source", inst.properties.get(&"Source".into())?.clone());
    Some(module.with_property("Attributes", Variant::Attributes(attributes(&pairs))))
}

/// The store's module of an image at the largest size an EditableImage takes,
/// with the level for [`SMALL`] as its child `Small`.
fn image(dom: &WeakDom, id: u64, module: Ref) -> Option<InstanceBuilder> {
    let top = dom.get_by_ref(module)?;
    let copies = top.children().iter().filter_map(|&r| dom.get_by_ref(r));
    let side = |i: &'_ Instance| Some(number(i, "Width")?.max(number(i, "Height")?));
    let mut levels: Vec<(f64, &Instance)> = std::iter::once(top).chain(copies).filter_map(|i| Some((side(i)?, i))).collect();
    levels.sort_by(|a, b| b.0.total_cmp(&a.0));
    let fitting = |limit: f64| levels.iter().find(|l| l.0 <= limit).or(levels.last());
    let (main, small) = (fitting(SIDE)?, fitting(SMALL)?);
    let made = level(main.1, &id.to_string())?;
    Some(if small.0 < main.0 { made.with_children(level(small.1, "Small")) } else { made })
}

/// A row is a complete appearance, including tint and per-surface lighting
/// links. Only repeated *map sets* need the additional pristine prototype.
/// Keep this hint on the folder so no loader field goes back on the surface.
fn shared_map_rows(rows: &[Attributes]) -> String {
    let mut seen = HashMap::new();
    let mut repeated = vec![false; rows.len()];
    for (index, row) in rows.iter().enumerate() {
        let maps = MAPS.map(|key| match row.get(key) {
            Some(Variant::String(uri)) => Some(uri.as_str()),
            _ => None,
        });
        if let Some(previous) = seen.insert(maps, index) {
            repeated[previous] = true;
            repeated[index] = true;
        }
    }
    repeated
        .into_iter()
        .enumerate()
        .filter(|(_, shared)| *shared)
        .map(|(index, _)| (index + 1).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

#[test]
fn only_rows_with_the_same_map_slots_share_an_appearance() {
    let row = |slot: &str, value: &str, trace: &str| {
        attributes(&[
            ("ColorMap", Variant::String("albedo".to_string())),
            (slot, Variant::String(value.to_string())),
            ("Own_MetalTrace", Variant::String(trace.to_string())),
        ])
    };
    let mut rows = vec![
        row("RoughnessMap", "one", "a"),
        row("NormalMap", "one", "b"),
        row("RoughnessMap", "two", "c"),
    ];
    assert!(shared_map_rows(&rows).is_empty());
    rows.push(row("RoughnessMap", "one", "d"));
    rows.push(row("RoughnessMap", "one", "e"));
    assert_eq!(shared_map_rows(&rows), "1,4,5");
}

/// Takes the materials with local pictures off the parts of a packed place,
/// while its store is still there. Returns the folder for [`put`].
pub(super) fn take(dom: &mut WeakDom, mut preview: impl FnMut(Ref, &Attributes)) -> Option<InstanceBuilder> {
    let modules: HashMap<u64, Ref> = stores(dom)
        .into_iter()
        .filter_map(|r| dom.get_by_ref(r))
        .flat_map(|f| f.children().iter().copied())
        .filter_map(|r| Some((dom.get_by_ref(r)?.name.parse().ok()?, r)))
        .collect();
    let surfaces: Vec<(Ref, Ref)> = dom
        .descendants()
        .filter(|i| i.class == "SurfaceAppearance" && dom.get_by_ref(i.parent()).is_some_and(|p| p.class == "MeshPart"))
        .map(|i| (i.referent(), i.parent()))
        .collect();
    let mut rows: Vec<Attributes> = Vec::new();
    let mut known: HashMap<String, usize> = HashMap::new();
    let mut used = BTreeSet::new();
    let mut parts = HashSet::new();
    // The name of the row that says this, made when it is the first to say it.
    let mut place = |pairs: &Attributes, rows: &mut Vec<Attributes>, used: &mut BTreeSet<u64>| -> String {
        used.extend(MAPS.iter().filter_map(|m| match pairs.get(*m) {
            Some(Variant::String(uri)) => asset_id(uri),
            _ => None,
        }));
        let sorted: BTreeMap<&String, &Variant> = pairs.iter().collect();
        let at = *known.entry(format!("{sorted:?}")).or_insert_with(|| {
            rows.push(pairs.clone());
            rows.len()
        });
        at.to_string()
    };
    for (surface, part) in surfaces {
        let Some(pairs) = row(dom, surface) else { continue };
        // Studio shows the first one only; a second stays as it is.
        if !parts.insert(part) {
            continue;
        }
        preview(part, &pairs);
        let name = place(&pairs, &mut rows, &mut used);
        let color = match pairs.get("ColorMap") {
            Some(Variant::String(uri)) => uri.clone(),
            _ => String::new(),
        };
        stage_lamps(dom, surface, part, &name);
        dom.destroy(surface);
        let old = set_texture(dom, part, &color);
        mark(dom, part, &[(MARK, Some(name)), (TEXTURE, (!old.is_empty()).then_some(old))], true);
    }
    // Scripts clone the ones that lie elsewhere. Studio lets no script write
    // their maps, so each stays as a marked template that the loader fills.
    let templates: Vec<Ref> = dom
        .descendants()
        .filter(|i| i.class == "SurfaceAppearance" && i.children().is_empty() && dom.get_by_ref(i.parent()).is_some_and(|p| p.class != "MeshPart"))
        .map(|i| i.referent())
        .collect();
    for surface in templates {
        let Some(pairs) = row(dom, surface) else { continue };
        let name = place(&pairs, &mut rows, &mut used);
        if let Some(inst) = dom.get_by_ref_mut(surface) {
            inst.properties.retain(|key, _| !map(key.as_str()));
        }
        mark(dom, surface, &[(MARK, Some(name))], true);
    }
    if rows.is_empty() {
        return None;
    }
    let mut images = InstanceBuilder::new("Folder").with_name("Images");
    for id in used {
        images = images.with_children(modules.get(&id).and_then(|m| image(dom, id, *m)));
    }
    let mut settings = attributes(&[("Schema", Variant::String(TABLE_SCHEMA.into()))]);
    let shared = shared_map_rows(&rows);
    if !shared.is_empty() {
        settings.insert("SharedMapRows".into(), Variant::String(shared));
    }
    let mut folder = InstanceBuilder::new("Folder")
        .with_name(FOLDER)
        .with_property("Attributes", settings)
        .with_child(images);
    for (at, pairs) in rows.into_iter().enumerate() {
        let row = InstanceBuilder::new("Configuration").with_name((at + 1).to_string());
        folder = folder.with_child(row.with_property("Attributes", Variant::Attributes(pairs)));
    }
    Some(folder)
}

/// Puts the folder and the script that reads it into the copy.
pub(super) fn put(dom: &mut WeakDom, folder: InstanceBuilder) {
    let parent = service(dom, "ReplicatedStorage");
    let covers = dom
        .get_by_ref(parent)
        .into_iter()
        .flat_map(|storage| storage.children())
        .filter_map(|&r| dom.get_by_ref(r))
        .any(|item| item.class == "Folder" && item.name == "NexaWetCovers" && text(item, "Schema") == Some("wet-1"));
    dom.insert(parent, folder);
    let player = service(dom, "StarterPlayer");
    let scripts = child(dom, player, "StarterPlayerScripts");
    dom.insert(
        scripts,
        InstanceBuilder::new("LocalScript")
            .with_name("NexaMaterialClient")
            .with_property("Source", Variant::String(client_source(PLUGIN, covers)))
            .with_property("Attributes", attributes(&[(LOADER_ATTRIBUTE, Variant::Bool(true))])),
    );
}

/// Puts the materials that [`take`] took back on their parts.
pub(super) fn give_back(dom: &mut WeakDom) {
    let folder = super::tables(dom).into_iter().filter_map(|r| dom.get_by_ref(r)).find(|f| f.name == FOLDER);
    let Some(folder) = folder else { return };
    let rows: HashMap<String, Attributes> = folder
        .children()
        .iter()
        .filter_map(|&r| dom.get_by_ref(r))
        .filter_map(|row| match row.properties.get(&"Attributes".into()) {
            Some(Variant::Attributes(pairs)) if row.class == "Configuration" => Some((row.name.clone(), pairs.clone())),
            _ => None,
        })
        .collect();
    let parts: Vec<(Ref, String, String)> = dom
        .descendants()
        .filter_map(|i| Some((i.referent(), text(i, MARK)?.to_string(), text(i, TEXTURE).unwrap_or_default().to_string())))
        .collect();
    for (part, name, texture) in parts {
        let Some(pairs) = rows.get(&name) else { continue };
        if let Some(template) = dom.get_by_ref_mut(part).filter(|i| i.class == "SurfaceAppearance") {
            for (key, value) in pairs.iter().filter(|(key, _)| map(key)) {
                if let Some(uri) = string(value) {
                    template.properties.insert(format!("{key}Content").as_str().into(), Variant::Content(Content::from_uri(uri)));
                }
            }
            mark(dom, part, &[(MARK, None)], false);
            continue;
        }
        let restored = dom.insert(part, surface(pairs));
        restore_lamps(dom, restored, part, &name);
        set_texture(dom, part, &texture);
        mark(dom, part, &[(MARK, None), (TEXTURE, None), (super::pieces::PIECES, None)], false);
    }
}

/// Text of an attribute; a saved file gives it back as bytes.
fn string(value: &Variant) -> Option<String> {
    match value {
        Variant::String(s) => Some(s.clone()),
        Variant::BinaryString(b) => std::str::from_utf8(b.as_ref()).ok().map(str::to_string),
        _ => None,
    }
}

/// The SurfaceAppearance a row describes.
fn surface(pairs: &Attributes) -> InstanceBuilder {
    let mut made = InstanceBuilder::new("SurfaceAppearance");
    let mut own = Attributes::new();
    for (name, value) in pairs.iter() {
        if let Some(name) = name.strip_prefix(OWN) {
            own.insert(name.into(), value.clone());
        } else if MAPS.contains(&name.as_str()) || EXTRA_CONTENT.contains(&name.as_str()) {
            let uri = string(value).unwrap_or_default();
            made = made.with_property(format!("{name}Content").as_str(), Variant::Content(Content::from_uri(uri)));
        } else if let ("AlphaMode" | "ResampleMode", Variant::Float64(v)) = (name.as_str(), value) {
            made = made.with_property(name.as_str(), Variant::Enum(Enum::from_u32(*v as u32)));
        } else if name == "Title" {
            made = made.with_name(string(value).unwrap_or_default());
        } else if name == "Tags" {
            let mut tags = Tags::new();
            string(value).unwrap_or_default().split('\n').for_each(|t| tags.push(t));
            made = made.with_property("Tags", Variant::Tags(tags));
        } else {
            made = made.with_property(name.as_str(), value.clone());
        }
    }
    if own.iter().next().is_some() {
        made = made.with_property("Attributes", Variant::Attributes(own));
    }
    made
}
