//! Ground reflections for the place. Both Roblox and the player keep the
//! authored Sky. Only older files used the Sky itself to carry the ground.

use std::path::Path;

use rbx_dom_weak::types::{Attributes, Ref, Variant};
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use roblox_editor_core::embedded_assets::pack::{asset_id, retained_picture, Input, Source, SourceKind};
use roblox_editor_core::embedded_assets::entries;
use roblox_editor_core::embedded_assets::surround::{attach, ground, FIRST_ID, ID_COUNT, SIDES};
use sha2::{Digest, Sha256};

use super::read_file;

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
    dom.get_by_ref(parent)?.children().iter().rev().copied().find(|&r| dom.get_by_ref(r).is_some_and(|i| i.class == class))
}

fn service(dom: &mut WeakDom, class: &str) -> Ref {
    let root = dom.root_ref();
    child(dom, root, class).unwrap_or_else(|| dom.insert(root, InstanceBuilder::new(class).with_name(class)))
}

/// Retain the original loader for unmigrated older Skies only.
pub fn marked(dom: &WeakDom) -> bool {
    dom.descendants().any(|i| {
        i.class == "Sky" && matches!(i.properties.get(&"Attributes".into()), Some(Variant::Attributes(a))
            if matches!(a.get("NexaSurround"), Some(Variant::Bool(true))))
    })
}

/// The pictures of a Sky that this packer drew, taken from the place where `given` has none.
pub fn kept(dom: &WeakDom, given: &[Source]) -> Result<Vec<Source>, String> {
    let ids: std::collections::HashSet<_> = dom.descendants()
        .filter_map(ground)
        .flat_map(|ground| ground.faces)
        .filter_map(asset_id)
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in entries(dom).iter().filter(|e| ids.contains(&e.id) && !given.iter().any(|s| s.id == e.id)) {
        out.push(retained_picture(entry)?);
    }
    Ok(out)
}

/// Save the pictures next to the active Sky. A place with the default sky
/// has no Sky child. Creating one there would turn on atmospheric fog.
pub fn set(dom: &mut WeakDom, prefix: &Path, radiance: bool) -> Result<Vec<Source>, String> {
    let lighting = service(dom, "Lighting");
    let sky = child(dom, lighting, "Sky").unwrap_or(lighting);
    let mut out = Vec::new();
    let mut faces: [String; 6] = Default::default();
    for (face, (_, _, side, _)) in faces.iter_mut().zip(SIDES) {
        let mut name = prefix.as_os_str().to_owned();
        name.push(format!("-{side}.png"));
        let bytes = read_file(Path::new(&name), PICTURE_BYTES)?;
        let sha = Sha256::new().chain_update(side).chain_update(&bytes).finalize();
        let id = FIRST_ID + u64::from_be_bytes(sha[..8].try_into().map_err(|_| "a short digest")?) % ID_COUNT;
        *face = format!("rbxassetid://{id}");
        out.push(Source { id, kind: SourceKind::Texture, input: Input::Bytes(bytes), priority: 0, max_size: None });
    }
    attach(dom.get_by_ref_mut(sky).ok_or("lost the Sky")?, faces, !radiance);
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
