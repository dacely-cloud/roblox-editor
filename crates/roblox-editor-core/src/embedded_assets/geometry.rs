//! Meshes generated in the input part's coordinate system. Packed files use
//! their own id namespace alongside Studio mirrors, previews, skies and rain
//! meshes. All the ids are exactly representable in Luau.

use rbx_dom_weak::WeakDom;
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;

pub(crate) const FIRST_ID: u64 = 8_500_000_000_000_000;
pub(crate) const ID_COUNT: u64 = super::surround::ID_COUNT;

pub(crate) fn contains(id: u64) -> bool {
    (FIRST_ID..FIRST_ID + ID_COUNT).contains(&id)
}

/// Numeric references in a packaged place always have canonical digits.
pub(crate) fn numeric_id(uri: &str) -> Option<u64> {
    let digits = uri.strip_prefix("rbxassetid://")?;
    if digits.len() != (FIRST_ID.ilog10() + 1) as usize {
        return None;
    }
    let id = digits.parse().ok()?;
    contains(id).then_some(id)
}

/// A Studio file must match the exact installed digest before its bytes
/// can be used under a numeric id.
pub(crate) fn packed_id(uri: &str) -> Option<u64> {
    if !super::address::is_ours(uri) {
        return numeric_id(uri);
    }
    let id = super::address::parse(uri)?.id;
    contains(id).then(|| super::address::installed(uri)).flatten()
}

/// A generated mesh is a FileMesh already, so the stored bytes must be
/// exactly the original bytes, including vertex colours and UVs.
pub(super) fn checked(entry: &super::Entry<'_>) -> Result<(Vec<u8>, [u8; 32]), String> {
    let bytes = super::asset_bytes(entry)?;
    let hash = Sha256::digest(&bytes);
    if super::text(entry.module, "Sha256") != Some(format!("{hash:x}").as_str()) {
        return Err(format!("Stored geometry {} differs from its original file", entry.id));
    }
    Ok((bytes, hash.into()))
}

/// An offline edit skips installation of the whole store. Retrieve the
/// one operand on demand so another cut can use the packed place directly.
pub fn load_geometry_operand(dom: &WeakDom, uri: &str) -> Result<(), String> {
    if !super::INSTALL_OFF.load(Ordering::Relaxed) {
        return Ok(());
    }
    let Some(id) = packed_id(uri) else { return Ok(()) };
    if crate::studio_vfs::cached_rbx_asset(id).is_some() {
        return Ok(());
    }
    if let Some(entry) = super::entries(dom).iter().find(|e| e.id == id && e.kind == "mesh" && e.format == "mesh") {
        let (bytes, _) = checked(entry)?;
        crate::studio_vfs::insert_rbx_asset(id, bytes.into());
    }
    Ok(())
}
