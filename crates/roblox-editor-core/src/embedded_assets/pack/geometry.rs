//! Preserve the local meshes produced by GeometryService through a place,
//! standalone Studio kit, and subsequent kit-only exports.
use super::{reference_uri, references, stores, Input, Source, SourceKind};
use crate::embedded_assets::{entries, geometry};
use rbx_dom_weak::{
    types::{Content, Ref, Variant},
    WeakDom,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

fn mesh(id: u64, bytes: Vec<u8>) -> Source {
    Source { id, input: Input::Bytes(bytes), kind: SourceKind::Mesh, priority: 0, max_size: None }
}

/// Use the same name for identical files. Resolve collisions against every
/// existing reference, including ids whose files are currently missing.
fn available(hash: &[u8; 32], used: &mut HashSet<u64>) -> Result<u64, String> {
    let start = u64::from_be_bytes(hash[..8].try_into().expect("SHA-256 prefix")) % geometry::ID_COUNT;
    (start..geometry::ID_COUNT)
        .chain(0..start)
        .map(|offset| geometry::FIRST_ID + offset)
        .find(|&id| used.insert(id))
        .ok_or_else(|| "No unused generated mesh id".into())
}

/// Give a local mesh a portable reference in both views of MeshContent.
/// Return only the new ids. Existing store files still have to match the
/// source hashes checked by the kit writer.
pub fn prepare_geometry(dom: &mut WeakDom, sources: &mut Vec<Source>) -> Result<Vec<u64>, String> {
    let mut local = BTreeMap::<String, Vec<(Ref, &str)>>::new();
    let mut carried = HashSet::new();
    for part in dom.descendants() {
        for key in ["MeshId", "MeshContent"] {
            let Some(value) = part.properties.get(&key.into()) else { continue };
            let Some(uri) = reference_uri(key, value) else { continue };
            if crate::asset_import::is_geometry_mesh(uri) {
                local.entry(uri.to_owned()).or_default().push((part.referent(), key));
            } else if let Some(id) = geometry::numeric_id(uri) {
                carried.insert(id);
            }
        }
    }
    if local.is_empty() && carried.is_empty() {
        return Ok(Vec::new());
    }
    let mut used: HashSet<_> = sources.iter().map(|s| s.id).collect();
    let mut known = HashMap::new();
    for entry in entries(dom) {
        let id = entry.id;
        if !used.insert(id) || !carried.contains(&id) || entry.kind != "mesh" || entry.format != "mesh" {
            continue;
        }
        let (bytes, digest) = geometry::checked(&entry)?;
        known.insert(digest, id);
        sources.push(mesh(id, bytes));
    }
    if local.is_empty() {
        return Ok(Vec::new());
    }
    used.extend(references(dom, &stores(dom).into_iter().collect()).into_keys());
    let mut added = Vec::new();
    for (uri, properties) in local {
        let bytes = crate::assets::generated(&uri).ok_or_else(|| format!("Missing local mesh {uri}"))?;
        let hash: [u8; 32] = Sha256::digest(bytes.as_slice()).into();
        let id = if let Some(&id) = known.get(&hash) {
            id
        } else {
            let id = available(&hash, &mut used)?;
            sources.push(mesh(id, bytes.as_ref().clone()));
            known.insert(hash, id);
            added.push(id);
            id
        };
        let address = format!("rbxassetid://{id}");
        for (r, key) in properties {
            let part = dom.get_by_ref_mut(r).expect("mesh user present");
            let value = match key {
                "MeshContent" => Variant::Content(Content::from_uri(address.clone())),
                _ => Variant::ContentId(address.clone().into()),
            };
            part.properties.insert(key.into(), value);
        }
    }
    Ok(added)
}
