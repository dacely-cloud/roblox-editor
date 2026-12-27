//! Collect passive dependencies in the VM, independently of player lookups and script output.
//! The host may subsequently authorize individual IDs. The scan never fetches content.

use rbx_dom_weak::{types::Variant, Instance};
use roblox_editor_core::studio_vfs::PREVIEW_ASSET_LIMIT;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// Every ID is listed, up to the players' own ID guard (ours, not Roblox's). Each list then takes at
// most 22 bytes per ID beside the 64 KiB rest of the reply.
const LIMIT: usize = PREVIEW_ASSET_LIMIT;

// ContentId fields and their migrated Content counterparts from api-dump.json.
// Exclude executable and document references such as LinkedSource and PackageId.
fn passive(name: &str) -> bool {
    matches!(
        name,
        "Texture"
            | "TextureID"
            | "TextureId"
            | "TextureContent"
            | "MeshId"
            | "MeshContent"
            | "CageMeshId"
            | "CageMeshContent"
            | "ReferenceMeshId"
            | "ReferenceMeshContent"
            | "ReferenceCageMeshContent"
            | "BaseTextureContent"
            | "OverlayTextureContent"
            | "AnimationId"
            | "AnimationContent"
            | "SoundId"
            | "AudioContent"
            | "Asset"
            | "ShirtTemplate"
            | "ShirtTemplateContent"
            | "PantsTemplate"
            | "PantsTemplateContent"
            | "Graphic"
            | "ColorMap"
            | "ColorMapContent"
            | "EmissiveMaskContent"
            | "OcclusionMapContent"
            | "OcclusionMap"
            | "MetalnessMap"
            | "MetalnessMapContent"
            | "NormalMap"
            | "NormalMapContent"
            | "RoughnessMap"
            | "RoughnessMapContent"
            | "DetailContent"
            | "WarpContent"
            | "Image"
            | "ImageContent"
            | "HoverImage"
            | "HoverImageContent"
            | "PressedImage"
            | "PressedImageContent"
            | "TopImage"
            | "TopImageContent"
            | "MidImage"
            | "MidImageContent"
            | "BottomImage"
            | "BottomImageContent"
            | "SkyboxBk"
            | "SkyboxBackContent"
            | "SkyboxDn"
            | "SkyboxDownContent"
            | "SkyboxFt"
            | "SkyboxFrontContent"
            | "SkyboxLf"
            | "SkyboxLeftContent"
            | "SkyboxRt"
            | "SkyboxRightContent"
            | "SkyboxUp"
            | "SkyboxUpContent"
            | "SunTextureId"
            | "SunTextureContent"
            | "MoonTextureId"
            | "MoonTextureContent"
            | "Icon"
            | "IconContent"
            | "MouseIcon"
            | "MouseIconContent"
            | "CursorIcon"
            | "CursorIconContent"
            | "ActivatedCursorIcon"
            | "ActivatedCursorIconContent"
    )
}

// Match only complete, unversioned cloud references. The preview snapshot is keyed
// by ID alone, so replacing an explicit version with the latest would be incorrect.
fn asset_id(value: &str) -> Option<u64> {
    if value.len() > 512 {
        return None;
    }
    let value = value.trim();
    if roblox_editor_core::embedded_assets::address::is_ours(value) {
        return roblox_editor_core::embedded_assets::address::parse(value).map(|address| address.id);
    }
    // Use the player's built-in table, including renamed sounds. Restrict this
    // branch to paths: asset_ref also recognizes legacy web query strings.
    if value
        .get(..11)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("rbxasset://"))
    {
        if value.contains(['?', '#', '%']) {
            return None;
        }
        return roblox_editor_core::assets::asset_ref(value).map(|asset| asset.id);
    }
    let digits = if let Some(id) = value.strip_prefix("rbxassetid://") {
        id
    } else if value.as_bytes().first()?.is_ascii_digit() {
        value
    } else {
        let (path, id) = value.split_once('?')?;
        let lower = path.to_ascii_lowercase();
        let host_path = lower
            .strip_prefix("https://")
            .or_else(|| lower.strip_prefix("http://"))?;
        if !matches!(
            host_path.strip_suffix('/').unwrap_or(host_path),
            "www.roblox.com/asset" | "roblox.com/asset" | "assetdelivery.roblox.com/v1/asset"
        ) {
            return None;
        }
        let (field, digits) = id.split_once('=')?;
        if !field.eq_ignore_ascii_case("id") {
            return None;
        }
        digits
    };
    if digits.len() > 19 || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|id| *id <= i64::MAX as u64)
}

fn passive_ids(instance: &Instance) -> impl Iterator<Item = u64> + '_ {
    instance.properties.iter().filter_map(|(name, value)| {
        let uri = match value {
            Variant::ContentId(content) => content.as_str(),
            Variant::Content(content) => content.as_uri()?,
            Variant::String(text) => text.as_str(),
            _ => return None,
        };
        if uri.is_empty() || !passive(name.as_str()) {
            return None;
        }
        asset_id(uri)
    })
}

/// Keep only supplied canonical asset keys with no remaining passive use in
/// this edit. The export selection and the preview report are both narrower
/// than the live document. Neither can prove that another object is not using
/// an asset. No new IDs, private property values or file access are returned.
pub(super) fn unused(lua: &mlua::Lua, candidates: mlua::Table) -> mlua::Result<mlua::Table> {
    let mut unused = BTreeMap::new();
    for row in candidates.pairs::<String, mlua::String>() {
        let (uri, marker) = row?;
        if uri.starts_with("rbxassetid://") && uri.trim() == uri {
            if let Some(id) = asset_id(&uri) {
                unused.insert(id, (uri, marker));
            }
        }
    }
    {
        let world = roblox_editor_engine::runtime::world(lua)?;
        for instance in world.d().dom.descendants() {
            if unused.is_empty() {
                break;
            }
            for id in passive_ids(instance) {
                unused.remove(&id);
            }
        }
    }
    let result = lua.create_table_with_capacity(0, unused.len())?;
    for (uri, marker) in unused.into_values() {
        result.raw_set(uri, marker)?;
    }
    Ok(result)
}

#[derive(Default)]
pub(super) struct References {
    ids: BTreeSet<u64>,
    truncated: bool,
}

impl References {
    pub(super) fn inspect(&mut self, instance: &Instance) {
        if self.truncated {
            return;
        }
        for id in passive_ids(instance) {
            if self.ids.len() == LIMIT && !self.ids.contains(&id) {
                self.truncated = true;
                break;
            }
            self.ids.insert(id);
        }
    }

    /// `embedded`: the ids the place carries in its own asset store
    /// (`roblox_editor_core::embedded_assets`); the host needs no file for them.
    pub(super) fn append(self, report: &mut Value, embedded: &BTreeSet<u64>) {
        let carried: Vec<String> = self.ids.intersection(embedded).map(u64::to_string).collect();
        if !carried.is_empty() {
            report["embeddedAssetIds"] = json!(carried);
        }
        if !self.ids.is_empty() {
            report["referencedAssetIds"] =
                json!(self.ids.iter().map(u64::to_string).collect::<Vec<_>>());
        }
        if self.truncated {
            report["assetReferencesTruncated"] = json!(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_paths_match_the_player_without_accepting_urls() {
        assert_eq!(asset_id("rbxasset://Textures/A_Key.png"), Some(12222308));
        assert_eq!(asset_id("RBXASSET://fonts/pawn.mesh"), Some(12221585));
        assert_eq!(asset_id(r"rbxasset://sounds\button.ogg"), Some(911771771));
        for path in [
            "textures/../textures/A_Key.png",
            "sounds/button.wav?version=1",
            "textures/unknown.png",
            "roblox.com/asset?id=99",
        ] {
            assert_eq!(asset_id(&format!("rbxasset://{path}")), None);
        }
    }

    #[test]
    fn cloud_references_must_be_exact() {
        for uri in [
            "https://www.roblox.com/asset/?ID=42",
            "http://roblox.com/asset?id=42",
            "https://assetdelivery.roblox.com/v1/asset/?id=42",
            "rbxassetid://42",
            "42",
        ] {
            assert_eq!(asset_id(uri), Some(42));
        }
        for uri in [
            "https://other.example/roblox.com/asset?id=42",
            "https://www.roblox.com/asset/?ID=42&version=2",
            "rbxasset://textures/foo.png",
            "rbxassetid://42?version=2",
            "rbxassetid://01",
            "rbxassetid://0",
            "rbxassetid://9223372036854775808",
            "rbxassetid://+42",
        ] {
            assert_eq!(asset_id(uri), None);
        }
    }

    #[test]
    fn every_reference_is_listed_up_to_the_guard() {
        use rbx_dom_weak::{types::ContentId, InstanceBuilder, WeakDom};
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        for id in 1..=LIMIT as u64 + 1 {
            dom.insert(
                root,
                InstanceBuilder::new("Decal")
                    .with_property("Texture", ContentId::from(format!("rbxassetid://{id}"))),
            );
        }
        let mut references = References::default();
        for (seen, child) in dom.root().children().iter().enumerate() {
            let instance = dom.get_by_ref(*child).unwrap();
            references.inspect(instance);
            if seen == 199 {
                let mut report = json!({});
                References { ids: references.ids.clone(), truncated: references.truncated }
                    .append(&mut report, &BTreeSet::from([7, 150]));
                assert_eq!(report["referencedAssetIds"].as_array().unwrap().len(), 200);
                assert_eq!(report["embeddedAssetIds"], json!(["7", "150"]));
                assert!(report.get("assetReferencesTruncated").is_none());
            }
        }
        let mut report = json!({});
        references.append(&mut report, &BTreeSet::new());
        let ids = report["referencedAssetIds"].as_array().unwrap();
        assert_eq!(ids.len(), LIMIT);
        assert_eq!(ids.last(), Some(&json!(LIMIT.to_string())));
        assert_eq!(report["assetReferencesTruncated"], json!(true));
    }
}
