//! `rbxasset://nexa/<id>-<hash>.<ext>`: the address of a stored asset that
//! Roblox Studio can read too, as a file in its content folder.
//!
//! `<hash>` is the first [`HASH`] hex digits of the source file's sha256, so a
//! changed file gets a new name. Here an address means the entry of the opened
//! place with that id and that hash, and nothing else: it never asks Roblox.

use std::collections::HashMap;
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

/// The hashes of the entries [`super::install`] resolved, by id.
static INSTALLED: LazyLock<RwLock<HashMap<u64, String>>> = LazyLock::new(Default::default);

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

/// The id of the entry an address means in the opened place.
pub fn installed(uri: &str) -> Option<u64> {
    let address = parse(uri)?;
    let known = INSTALLED.read().ok()?;
    (known.get(&address.id)? == address.hash).then_some(address.id)
}

/// Records an entry of the opened place.
pub(super) fn register(id: u64, sha256: &str) {
    if let (Some(hash), Ok(mut known)) = (short(sha256), INSTALLED.write()) {
        known.insert(id, hash.to_string());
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
        register(8812345678901299, SHA);
        assert_eq!(installed("rbxasset://nexa/8812345678901299-0123456789abcdef.png"), Some(8812345678901299));
        assert_eq!(installed("rbxasset://nexa/8812345678901299-ffff456789abcdef.png"), None);
        assert_eq!(installed("rbxasset://nexa/8812345678901298-0123456789abcdef.png"), None);
    }
}
