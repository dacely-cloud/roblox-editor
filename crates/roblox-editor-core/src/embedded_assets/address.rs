//! `rbxasset://nexa/<id>-<hash>.<ext>`: the address of a stored asset that
//! Roblox Studio can read too, as a file in its content folder.
//!
//! `<hash>` is the first [`HASH`] hex digits of the source file's sha256, so a
//! changed file gets a new name. Here an address means an entry installed from
//! a place or model with that id and that hash; it never asks Roblox. When an
//! app replaces its open place it calls [`keep`], so the entries of the place
//! before no longer answer.

use rbx_dom_weak::WeakDom;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, RwLock};

/// Hex digits of the source's sha256 in a file name.
pub const HASH: usize = 16;
/// The folder inside Studio's content folder that is ours.
pub const FOLDER: &str = "nexa";
/// The endings a file may have.
pub const ENDINGS: [&str; 6] = ["mesh", "png", "jpg", "wav", "ogg", "mp3"];

/// A parsed address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Address<'a> {
    pub id: u64,
    pub hash: &'a str,
    pub ending: &'a str,
}

/// An entry [`super::install`] resolved.
struct Installed {
    /// The sha256 its module names.
    sha256: String,
    /// Whether the stored bytes are the source file, so that the hash is still
    /// to be compared with them.
    unchecked: bool,
}

static INSTALLED: LazyLock<RwLock<HashMap<u64, Installed>>> = LazyLock::new(Default::default);

fn short(sha256: &str) -> Option<&str> {
    sha256.get(..HASH).filter(|h| h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// Whether `uri` is under our folder, well formed or not. No such address is a
/// file of Roblox Studio or an asset on Roblox.
pub fn is_ours(uri: &str) -> bool {
    let prefix = b"rbxasset://nexa/";
    uri.trim().as_bytes().get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

/// The parts of an address, or `None` when it has any other form.
pub fn parse(uri: &str) -> Option<Address<'_>> {
    if !is_ours(uri) {
        return None;
    }
    let name = &uri.trim()["rbxasset://nexa/".len()..];
    let (stem, ending) = name.split_once('.')?;
    let (digits, hash) = stem.split_once('-')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) || digits.starts_with('0') || hash.len() != HASH {
        return None;
    }
    short(hash)?;
    ENDINGS.contains(&ending).then_some(())?;
    Some(Address { id: digits.parse().ok()?, hash, ending })
}

/// The file name of a stored asset, or `None` for a bad hash or ending.
pub fn file_name(id: u64, sha256: &str, ending: &str) -> Option<String> {
    ENDINGS.contains(&ending).then_some(())?;
    Some(format!("{id}-{}.{ending}", short(sha256)?))
}

/// The id of the installed entry an address means.
pub fn installed(uri: &str) -> Option<u64> {
    let address = parse(uri)?;
    let unchecked = {
        let known = INSTALLED.read().ok()?;
        let entry = known.get(&address.id)?;
        if short(&entry.sha256)? != address.hash {
            return None;
        }
        entry.unchecked
    };
    (!unchecked || check(address.id)).then_some(address.id)
}

/// Compares the stored bytes with the named hash, once, at the first use of the
/// address: a place that has none does not pay for it. A wrong entry is dropped.
fn check(id: u64) -> bool {
    let Some(bytes) = crate::studio_vfs::cached_rbx_asset(id) else { return false };
    let actual: String = Sha256::digest(bytes.as_slice()).iter().map(|b| format!("{b:02x}")).collect();
    let Ok(mut known) = INSTALLED.write() else { return false };
    let Some(entry) = known.get_mut(&id) else { return false };
    if entry.sha256 != actual {
        eprintln!("embedded asset {id}: its bytes do not have the sha256 it names");
        known.remove(&id);
        return false;
    }
    entry.unchecked = false;
    true
}

/// Records an entry. `verbatim` says its stored bytes are the source file.
/// Pictures, and meshes the packer had to convert, are not: their hash names
/// the source and cannot be compared here.
pub(super) fn register(id: u64, sha256: &str, verbatim: bool) {
    if short(sha256).is_none() {
        return;
    }
    if let Ok(mut known) = INSTALLED.write() {
        known.insert(id, Installed { sha256: sha256.to_string(), unchecked: verbatim });
    }
}

/// Forgets every entry that `dom`, the place an app now shows, does not store.
/// Not part of [`super::install`]: that runs for each model put into an open
/// place as well.
pub fn keep(dom: &WeakDom) {
    let ids: HashSet<u64> = super::stored_ids(dom).into_iter().collect();
    if let Ok(mut known) = INSTALLED.write() {
        known.retain(|id, _| ids.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn only_the_written_form_parses() {
        let name = file_name(8812345678901234, SHA, "mesh").unwrap();
        assert_eq!(name, "8812345678901234-0123456789abcdef.mesh");
        let uri = format!("rbxasset://nexa/{name}");
        assert_eq!(parse(&uri), Some(Address { id: 8812345678901234, hash: "0123456789abcdef", ending: "mesh" }));
        for bad in [
            "rbxasset://nexa/../sounds/8812345678901234-0123456789abcdef.mesh",
            "rbxasset://nexa/8812345678901234-0123456789abcdef.mesh/x",
            "rbxasset://nexa/8812345678901234-0123456789abcdef.exe",
            "rbxasset://nexa/8812345678901234-0123456789abcdef.mesh.png",
            "rbxasset://nexa/8812345678901234-0123456789ABCDEF.mesh",
            "rbxasset://nexa/8812345678901234-0123.mesh",
            "rbxasset://nexa/08812345678901234-0123456789abcdef.mesh",
            "rbxasset://nexa/-0123456789abcdef.mesh",
            "rbxasset://textures/8812345678901234-0123456789abcdef.png",
            "rbxassetid://8812345678901234",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(file_name(1, SHA, "exe"), None);
        assert_eq!(file_name(1, "../..", "png"), None);
    }

    #[test]
    fn an_address_means_the_entry_with_its_hash() {
        register(8812345678901299, SHA, false);
        assert_eq!(installed("rbxasset://nexa/8812345678901299-0123456789abcdef.png"), Some(8812345678901299));
        assert_eq!(installed("rbxasset://nexa/8812345678901299-ffff456789abcdef.png"), None);
        assert_eq!(installed("rbxasset://nexa/8812345678901298-0123456789abcdef.png"), None);
    }

    #[test]
    fn stored_bytes_must_have_the_named_hash() {
        const GOOD: u64 = 8812345678901297;
        const FORGED: u64 = 8812345678901296;
        let sha: String = Sha256::digest(b"sound").iter().map(|b| format!("{b:02x}")).collect();
        let uri = |id| format!("rbxasset://nexa/{}", file_name(id, &sha, "wav").unwrap());
        for (id, bytes) in [(GOOD, b"sound"), (FORGED, b"other")] {
            crate::studio_vfs::insert_rbx_asset(id, std::sync::Arc::new(bytes.to_vec()));
            register(id, &sha, true);
        }
        assert_eq!(installed(&uri(GOOD)), Some(GOOD));
        assert_eq!(installed(&uri(GOOD)), Some(GOOD));
        assert_eq!(installed(&uri(FORGED)), None);
    }
}
