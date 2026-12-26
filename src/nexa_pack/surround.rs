//! A Sky whose pictures were drawn from the place itself (`--nexa-surround`).
//!
//! The Sky keeps what it showed before in its attributes. Roblox shows no picture that a
//! place carries on a Sky, so there a small loader script gives it back what it had.

use std::path::Path;

use rbx_dom_weak::types::{Attributes, ContentId, Ref, Variant, Vector3};
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use roblox_editor_core::embedded_assets::pack::{asset_id, Input, Source, SourceKind};
use roblox_editor_core::embedded_assets::{asset_bytes, entries};
use sha2::{Digest, Sha256};

use super::read_file;

/// Each side with the two names a file may hold it under.
const SIDES: [(&str, &str, &str); 6] = [
    ("SkyboxBk", "SkyboxBackContent", "Bk"),
    ("SkyboxDn", "SkyboxDownContent", "Dn"),
    ("SkyboxFt", "SkyboxFrontContent", "Ft"),
    ("SkyboxLf", "SkyboxLeftContent", "Lf"),
    ("SkyboxRt", "SkyboxRightContent", "Rt"),
    ("SkyboxUp", "SkyboxUpContent", "Up"),
];
/// Marks a Sky drawn from its place. Scripts that set haze read it (Haze hides the ground).
const MARK: &str = "NexaSurround";
/// Largest picture of a side; ours.
const PICTURE_BYTES: u64 = 32 * 1024 * 1024;

/// Runs where nothing resolved the place's own pictures, and removes itself.
const GIVE_BACK: &str = r#"-- Gives the Sky the pictures it had before this place drew its own: Roblox shows none that a place carries.
local Lighting = game:GetService("Lighting")
local sky = Lighting:FindFirstChildOfClass("Sky")
if sky and sky:GetAttribute("NexaSurround") then
	for _, side in { "Bk", "Dn", "Ft", "Lf", "Rt", "Up" } do
		(sky :: any)["Skybox" .. side] = sky:GetAttribute("Before" .. side) or ""
	end
	sky.SkyboxOrientation = sky:GetAttribute("BeforeTurn") or Vector3.zero
	local haze = sky:GetAttribute("BeforeHaze")
	local air = Lighting:FindFirstChildOfClass("Atmosphere")
	if air and haze and air.Haze == 0 then
		air.Haze = haze
	end
	sky:SetAttribute("NexaSurround", nil)
end
"#;

fn child(dom: &WeakDom, parent: Ref, class: &str) -> Option<Ref> {
    dom.get_by_ref(parent)?.children().iter().copied().find(|&r| dom.get_by_ref(r).is_some_and(|i| i.class == class))
}

fn service(dom: &mut WeakDom, class: &str) -> Ref {
    let root = dom.root_ref();
    child(dom, root, class).unwrap_or_else(|| dom.insert(root, InstanceBuilder::new(class).with_name(class)))
}

/// What a side of the Sky shows.
fn shown(sky: &rbx_dom_weak::Instance, prop: &str, content: &str) -> String {
    let own = address(sky.properties.get(&prop.into()));
    if own.is_empty() { address(sky.properties.get(&content.into())) } else { own }
}

fn address(value: Option<&Variant>) -> String {
    match value {
        Some(Variant::ContentId(v)) => v.as_str().to_string(),
        Some(Variant::Content(v)) => v.as_uri().unwrap_or_default().to_string(),
        Some(Variant::String(v)) => v.clone(),
        _ => String::new(),
    }
}

fn drawn(dom: &WeakDom) -> Option<&rbx_dom_weak::Instance> {
    dom.descendants().find(|i| {
        i.class == "Sky" && matches!(i.properties.get(&"Attributes".into()), Some(Variant::Attributes(a)) if a.get(MARK).is_some())
    })
}

/// Whether the place's Sky was drawn from the place.
pub fn marked(dom: &WeakDom) -> bool {
    drawn(dom).is_some()
}

/// The pictures of a Sky that this packer drew, taken from the place where `given` has none.
pub fn kept(dom: &WeakDom, given: &[Source]) -> Result<Vec<Source>, String> {
    let Some(sky) = drawn(dom) else { return Ok(Vec::new()) };
    let ids: Vec<u64> = SIDES.iter().filter_map(|(prop, content, _)| asset_id(&shown(sky, prop, content))).collect();
    let mut out = Vec::new();
    for entry in entries(dom).iter().filter(|e| ids.contains(&e.id) && !given.iter().any(|s| s.id == e.id)) {
        let bytes = asset_bytes(entry)?;
        let png = if bytes.starts_with(b"DDS ") {
            let levels = roblox_editor_core::texture::decode_dds_mips(&bytes)?;
            let top = levels.first().ok_or("an empty picture")?;
            let mut png = std::io::Cursor::new(Vec::new());
            image::write_buffer_with_format(&mut png, &top.pixels, top.width, top.height, image::ExtendedColorType::Rgba8, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            png.into_inner()
        } else {
            bytes
        };
        out.push(Source { id: entry.id, kind: SourceKind::Texture, input: Input::Bytes(png), priority: 0, max_size: None });
    }
    Ok(out)
}

/// Gives the Sky in Lighting the pictures at `prefix` and takes the haze off that they hold.
pub fn set(dom: &mut WeakDom, prefix: &Path) -> Result<Vec<Source>, String> {
    let lighting = service(dom, "Lighting");
    let sky = child(dom, lighting, "Sky").unwrap_or_else(|| dom.insert(lighting, InstanceBuilder::new("Sky").with_name("Sky")));
    let mut out = Vec::new();
    let mut found = Vec::new();
    for (prop, content, side) in SIDES {
        let mut name = prefix.as_os_str().to_owned();
        name.push(format!("-{side}.png"));
        let bytes = read_file(Path::new(&name), PICTURE_BYTES)?;
        let sha = Sha256::new().chain_update(side).chain_update(&bytes).finalize();
        let id = 8_800_000_000_000_000 + u64::from_be_bytes(sha[..8].try_into().map_err(|_| "a short digest")?) % 100_000_000_000_000;
        found.push((prop, content, side, id));
        out.push(Source { id, kind: SourceKind::Texture, input: Input::Bytes(bytes), priority: 0, max_size: None });
    }
    let air = child(dom, lighting, "Atmosphere");
    let haze = match air.and_then(|r| dom.get_by_ref(r)).and_then(|i| i.properties.get(&"Haze".into())) {
        Some(Variant::Float32(v)) => Some(*v),
        _ => None,
    };
    let row = dom.get_by_ref_mut(sky).ok_or("lost the Sky")?;
    let mut marks = match row.properties.remove(&"Attributes".into()) {
        Some(Variant::Attributes(a)) => a,
        _ => Attributes::new(),
    };
    for (prop, content, side, id) in found {
        marks.insert(format!("Before{side}"), Variant::String(shown(row, prop, content)));
        row.properties.remove(&content.into());
        row.properties.insert(prop.into(), Variant::ContentId(ContentId::from(format!("rbxassetid://{id}"))));
    }
    if let Some(turn @ Variant::Vector3(_)) = row.properties.insert("SkyboxOrientation".into(), Variant::Vector3(Vector3::new(0.0, 0.0, 0.0))) {
        marks.insert("BeforeTurn".into(), turn);
    }
    if let Some(haze) = haze {
        marks.insert("BeforeHaze".into(), Variant::Float32(haze));
    }
    marks.insert(MARK.into(), Variant::Bool(true));
    row.properties.insert("Attributes".into(), Variant::Attributes(marks));
    if let Some(row) = air.and_then(|r| dom.get_by_ref_mut(r)) {
        row.properties.insert("Haze".into(), Variant::Float32(0.0));
    }
    Ok(out)
}

/// Adds the script that gives the Sky back its earlier pictures in Roblox. The packer takes
/// out older loader scripts, so this comes after it.
pub fn add_loader(dom: &mut WeakDom) {
    let mut loader = Attributes::new();
    loader.insert(roblox_editor_core::embedded_assets::LOADER_ATTRIBUTE.into(), Variant::Bool(true));
    let scripts = service(dom, "ServerScriptService");
    let script = InstanceBuilder::new("Script")
        .with_name("NexaSkyLoader")
        .with_property("Source", Variant::String(GIVE_BACK.into()))
        .with_property("Attributes", Variant::Attributes(loader));
    dom.insert(scripts, script);
}
