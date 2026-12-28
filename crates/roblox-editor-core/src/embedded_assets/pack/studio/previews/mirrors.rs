//! Studio's reflected CFrame must remain a rotation. The scripts reverse its
//! right axis, so reverse the same local axis once in a shared static asset.
//! Keep the original MeshPart, materials and collision geometry untouched.

mod geometry;
#[cfg(test)]
mod tests;

use super::{address, asset_id, hex, references, stores, Source, StudioFile, LOCAL_ID};
use crate::doc::{f32_of, vec3_of};
use crate::embedded_assets::{
    attribute,
    pack::{attributes, finish, service, SourceKind},
    text,
};
use crate::math::rv3;
use crate::studio_vfs::standard_body_mesh;
use glam::Vec3;
use rbx_dom_weak::{
    types::{Content, ContentId, Enum, Ref, SharedString, Variant},
    Instance, InstanceBuilder, WeakDom,
};
use std::collections::{HashMap, HashSet};

const FOLDER: &str = "NexaMirrorMeshes";
const SCHEMA: &str = "mirror-x-1";
const SOURCE: &str = "NexaMirrorSource";
const MARKER: &str = r#"local mirrorFolderName = "NexaMirrorMeshes""#;

fn variant_id(hash: &str) -> Option<u64> {
    let prefix = u64::from_str_radix(hash.get(..16)?, 16).ok()?;
    Some(8_600_000_000_000_000 + prefix % 100_000_000_000_000)
}

pub(super) fn is_variant(file: &StudioFile) -> bool {
    file.kind == "mesh" && variant_id(&file.source_sha256) == Some(file.id)
}

fn marked(item: &Instance, key: &str) -> bool {
    attribute(item, key) == Some(&Variant::Bool(true))
}

fn folder(dom: &WeakDom) -> Option<&Instance> {
    let storage = dom
        .root()
        .children()
        .iter()
        .filter_map(|&r| dom.get_by_ref(r))
        .find(|o| o.class == "ReplicatedStorage")?;
    storage
        .children()
        .iter()
        .filter_map(|&r| dom.get_by_ref(r))
        .find(|o| o.name == FOLDER)
}

fn mesh_id(part: &Instance) -> Option<u64> {
    asset_id(finish::uri(part, ["MeshContent", "MeshId"])?).filter(|&id| id >= LOCAL_ID)
}

fn owned_file(part: &Instance) -> Option<(u64, String)> {
    if part.class != "MeshPart"
        || !part.children().is_empty()
        || !marked(part, "FromNexa")
        || text(part, SOURCE)? != part.name.as_str()
        || !part.name.parse::<u64>().is_ok_and(|id| id >= LOCAL_ID || standard_body_mesh(id))
    {
        return None;
    }
    let hash = text(part, "NexaMirrorHash")?;
    let id = mesh_id(part)?;
    (hash.len() == 64 && variant_id(hash)? == id).then(|| (id, hash.to_string()))
}

// Run before reference collection on a Studio import. A creator's folder
// with the same name or one with extra children is left entirely alone.
pub(in crate::embedded_assets::pack::studio) fn remove_mirrors(dom: &mut WeakDom, sources: &mut Vec<Source>) {
    let Some(folder) = folder(dom) else { return };
    if folder.class != "Folder" || !marked(folder, "FromNexa") || text(folder, "Schema") != Some(SCHEMA) {
        return;
    }
    let Some(files) = folder
        .children()
        .iter()
        .map(|&r| owned_file(dom.get_by_ref(r)?))
        .collect::<Option<HashMap<_, _>>>()
    else {
        return;
    };
    let root = folder.referent();
    dom.destroy(root);
    let used = references(dom, &stores(dom).into_iter().collect());
    sources.retain(|source| {
        let Some(hash) = files.get(&source.id) else { return true };
        source.kind != SourceKind::Mesh || used.contains_key(&source.id) || !source.input.read().is_ok_and(|data| hex(&data) == *hash)
    });
}

fn uses_variants(script: &Instance) -> bool {
    matches!(script.class.as_str(), "LocalScript" | "ModuleScript")
        && marked(script, "FromNexa")
        && matches!(script.properties.get(&"Source".into()), Some(Variant::String(body)) if body.lines().any(|line| line.trim() == MARKER))
}

#[derive(Default)]
pub(super) struct Catalog {
    enabled: bool,
    wanted: HashMap<u64, Option<Vec3>>,
    generated: HashMap<u64, String>,
    root: Option<Ref>,
}

impl Catalog {
    pub(super) fn new(dom: &WeakDom) -> Self {
        let mut catalog = Self::default();
        if folder(dom).is_some() || !dom.descendants().any(uses_variants) {
            return catalog;
        }
        catalog.enabled = true;
        // Rigs, tools and accessories frequently enter Workspace only on
        // spawn. Ignore unrelated library meshes and opted-out subtrees.
        let mut distances = HashSet::new();
        let mut stack = Vec::new();
        for service in dom.root().children().iter().filter_map(|&r| dom.get_by_ref(r)) {
            match service.class.as_str() {
                "Workspace" => stack.push((service, true)),
                "StarterPlayer" | "StarterPack" | "ReplicatedStorage" | "ServerStorage" => stack.push((service, false)),
                _ => {}
            }
        }
        while let Some((part, active)) = stack.pop() {
            if marked(part, "Mirrored") || marked(part, "NoMirror") {
                continue;
            }
            let children = part.children().iter().filter_map(|&r| dom.get_by_ref(r));
            let active = active || matches!(part.class.as_str(), "Tool" | "Accessory")
                || (part.class == "Model" && (part.name == "StarterCharacter" || children.clone().any(|c| c.class == "Humanoid")));
            stack.extend(children.map(|child| (child, active)));
            if !active {
                continue;
            }
            if part.class != "MeshPart"
                || marked(part, "NexaWetCoverage")
                || attribute(part, SOURCE).is_some()
                || part.properties.get(&"HasSkinnedMesh".into()) == Some(&Variant::Bool(true))
                || f32_of(part.properties.get(&"Transparency".into()).cloned()).unwrap_or(0.0) >= 1.0
            {
                continue;
            }
            let Some(id) = mesh_id(part) else { continue };
            catalog.request(part, id);
            // A reflected MeshPart can switch to its lighter geometry at a
            // different camera depth. Its template is outside Workspace.
            if let Some(distance) = text(part, "DistanceMesh").and_then(|value| value.parse::<u64>().ok()) {
                if part.properties.get(&"Anchored".into()) == Some(&Variant::Bool(true))
                    && f32_of(part.properties.get(&"Transparency".into()).cloned()).unwrap_or(0.0) == 0.0
                    && f32_of(attribute(part, "DistanceError").cloned()).is_some_and(|error| error.is_finite() && error >= 0.0)
                {
                    distances.insert(distance);
                }
            }
        }
        if !distances.is_empty() {
            catalog.request_distances(dom, &distances);
        }
        catalog
    }

    fn request(&mut self, part: &Instance, id: u64) {
        let size = self.wanted.entry(id).or_default();
        if size.is_none() {
            *size = ["InitialSize", "MeshSize"]
                .into_iter()
                .filter_map(|key| vec3_of(part.properties.get(&key.into()).cloned()))
                .find(|v| v.is_finite() && v.min_element() > 0.0);
        }
    }

    fn request_distances(&mut self, dom: &WeakDom, ids: &HashSet<u64>) {
        let Some(storage) = dom
            .root()
            .children()
            .iter()
            .filter_map(|&r| dom.get_by_ref(r))
            .find(|o| o.class == "ReplicatedStorage")
        else {
            return;
        };
        // Only the matching managed template can replace the surveyed
        // source. Leave unused templates and a creator's namesakes alone.
        for part in storage.children().iter().filter_map(|&r| dom.get_by_ref(r)) {
            if part.class != "MeshPart" || !marked(part, "FromNexa") {
                continue;
            }
            let Some(source) = part.name.strip_prefix("Distance_") else {
                continue;
            };
            let Some(id) = mesh_id(part) else { continue };
            if ids.contains(&id) && source == id.to_string() {
                self.request(part, id);
            }
        }
    }

    /// Produce one file per distinct reflected mesh and a lookup prototype
    /// per source ID. Streaming here keeps only one extra mesh in memory.
    pub(super) fn add(&mut self, dom: &mut WeakDom, file: &StudioFile, reserved: impl FnOnce(u64) -> bool) -> Option<StudioFile> {
        let initial = self.wanted.remove(&file.id)?;
        if file.kind != "mesh" || is_variant(file) {
            return None;
        }
        self.reflect(dom, file.id, initial, file.bytes.clone(), reserved)
    }

    /// The host supplies the same passive v2 files the rig already uses.
    /// Ignore other IDs and formats, including skinned heads. A missing or
    /// older cache must never prevent opening the authored place.
    pub(super) fn add_body(
        &mut self,
        dom: &mut WeakDom,
        source: u64,
        encoded: &str,
        reserved: impl FnOnce(u64) -> bool,
    ) -> Option<StudioFile> {
        if !self.enabled || !standard_body_mesh(source) || encoded.len() > 128 * 1024 {
            return None;
        }
        let bytes = crate::embedded_assets::base64_decode(encoded.as_bytes()).ok()?;
        if !bytes.starts_with(b"version 2.00\n\x0c\x00\x28\x0c") {
            return None;
        }
        self.reflect(dom, source, None, bytes, reserved)
    }

    fn reflect(
        &mut self,
        dom: &mut WeakDom,
        source: u64,
        initial: Option<Vec3>,
        mut bytes: Vec<u8>,
        reserved: impl FnOnce(u64) -> bool,
    ) -> Option<StudioFile> {
        let (span, vertices, regions) = geometry::prepare(&mut bytes)?;
        let hash = hex(&bytes);
        let id = variant_id(&hash)?;
        if reserved(id) || self.generated.get(&id).is_some_and(|prior| prior != &hash) {
            return None;
        }
        let name = address::file_name(id, &hash, "mesh")?;
        let root = *self.root.get_or_insert_with(|| {
            let storage = service(dom, "ReplicatedStorage");
            let flags = attributes(&[("FromNexa", Variant::Bool(true)), ("Schema", Variant::String(SCHEMA.into()))]);
            dom.insert(
                storage,
                InstanceBuilder::new("Folder").with_name(FOLDER).with_property("Attributes", flags),
            )
        });
        let size = initial.unwrap_or_else(|| span.max(Vec3::splat(0.001)));
        let planes = geometry::panel_planes(&bytes, span);
        dom.insert(root, prototype(source, id, &hash, size, vertices, planes, regions));
        if self.generated.insert(id, hash.clone()).is_some() {
            return None;
        }
        Some(StudioFile {
            id,
            kind: "mesh",
            name,
            bytes,
            source_sha256: hash,
        })
    }
}

fn prototype(source: u64, id: u64, hash: &str, size: Vec3, vertices: u32, planes: Option<u8>, regions: Option<String>) -> InstanceBuilder {
    let uri = format!("rbxassetid://{id}");
    let mut flags = attributes(&[
        ("FromNexa", Variant::Bool(true)),
        (SOURCE, Variant::String(source.to_string())),
        ("NexaMirrorHash", Variant::String(hash.into())),
        ("NexaMirrorVertices", Variant::Float64(f64::from(vertices))),
    ]);
    if let Some(count) = planes {
        flags.insert("NexaMirrorPlanes".to_string(), Variant::Float64(f64::from(count)));
    }
    if let Some(regions) = regions {
        flags.insert("NexaMirrorRegions".to_string(), Variant::String(format!("{id}/{regions}")));
    }
    let mut part = InstanceBuilder::new("MeshPart")
        .with_name(source.to_string())
        .with_property("MeshContent", Content::from_uri(uri.as_str()))
        .with_property("MeshId", ContentId::from(uri.as_str()))
        .with_property("Attributes", flags)
        .with_property("Anchored", true)
        .with_property("CollisionFidelity", Enum::from_u32(1))
        .with_property("PhysicalConfigData", SharedString::new(b"CSGPHS\0\0\0\0BLOCK".to_vec()));
    for key in ["Size", "InitialSize", "MeshSize"] {
        part = part.with_property(key, rv3(size));
    }
    for key in ["CanCollide", "CanTouch", "CanQuery", "CastShadow"] {
        part = part.with_property(key, false);
    }
    part
}
