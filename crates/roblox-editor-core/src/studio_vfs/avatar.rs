//! Isolated players accept only the stock rig files from a pinned Studio release.
//! Keep this mount independent of the full Studio bundle. In particular it must
//! never imply that PlayerScripts, CoreScripts or local filesystem paths exist.

use std::io::Read;
use std::sync::{Arc, OnceLock};

const RIG_BYTES: usize = 51_304;
const WITH_FACE: usize = 52_064;
// BLAKE3 of the concatenated raw DEFLATE members, verified before decompression.
const RIG_HASH: &str = "083225c9c6758b4f3bfbe368fd2eb10ac9341f7f1dcad7e7b7098077007a9398";
const WITH_FACE_HASH: &str = "db8efe5c2b2a180dd2c19a203e5646cbe9a5c3da1f7bb3121bf04cd740c830e6";

// setup.rbxcdn.com/version-9b2d1d8c74404035-content-avatar.zip, byte ranges
// [75,2290), [7817,14500), [16857,52405), [139773,146631), then optionally
// [84911,85671) from the same version's content-textures2.zip for R6.
const MEMBERS: &[(&str, usize, usize)] = &[
    ("content/avatar/character.rbxm", 2_215, 26_887),
    (
        "content/avatar/characterR15DynamicHeadV2.rbxm",
        6_683,
        15_452,
    ),
    ("content/avatar/defaultDynamicHead.rbxm", 35_548, 53_427),
    ("content/avatar/heads/head.mesh", 6_858, 28_789),
    ("content/textures/face.png", 760, 766),
];

// A native child or WASM instance serves one isolated game. Restart retains
// the same read-only mount. No game script can choose paths or replace bytes.
static AVATAR: OnceLock<Vec<Arc<Vec<u8>>>> = OnceLock::new();

pub fn avatar_installed() -> bool {
    AVATAR.get().is_some()
}

pub(super) fn read(path: &str) -> Option<Arc<Vec<u8>>> {
    let files = AVATAR.get()?;
    #[cfg(windows)]
    let path = path.trim_start_matches('\\').replace('\\', "/");
    let index = MEMBERS
        .iter()
        .position(|(name, _, _)| path.eq_ignore_ascii_case(name))?;
    files.get(index).cloned()
}

fn decode(mut bytes: &[u8]) -> Option<Vec<Arc<Vec<u8>>>> {
    let expected = match bytes.len() {
        RIG_BYTES => RIG_HASH,
        WITH_FACE => WITH_FACE_HASH,
        _ => return None,
    };
    if blake3::hash(bytes).to_hex().as_str() != expected {
        return None;
    }
    let mut files = Vec::with_capacity(MEMBERS.len());
    for &(_, compressed, expanded) in MEMBERS {
        if bytes.is_empty() {
            break;
        }
        let (source, rest) = bytes.split_at_checked(compressed)?;
        let mut file = Vec::with_capacity(expanded);
        flate2::read::DeflateDecoder::new(source)
            .take(expanded as u64 + 1)
            .read_to_end(&mut file)
            .ok()?;
        if file.len() != expanded {
            return None;
        }
        files.push(Arc::new(file));
        bytes = rest;
    }
    bytes.is_empty().then_some(files)
}

/// Mount the host-supplied templates atomically, once per isolated player.
pub fn install_avatar(bytes: &[u8]) -> bool {
    crate::offline::enabled()
        && !avatar_installed()
        && decode(bytes).is_some_and(|files| AVATAR.set(files).is_ok())
}

/// Only a VM host with an explicit isolated cache may supply a local snapshot.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_cached_avatar() {
    let Some(dir) = std::env::var_os("ROBLOX_EDITOR_CACHE_DIR").filter(|d| !d.is_empty()) else {
        return;
    };
    let path = std::path::PathBuf::from(dir).join("nexa-avatar.bin");
    if !crate::offline::enabled()
        || !path.symlink_metadata().is_ok_and(|m| {
            m.is_file() && (m.len() == RIG_BYTES as u64 || m.len() == WITH_FACE as u64)
        })
    {
        return;
    }
    if let Ok(file) = std::fs::File::open(path) {
        let mut bytes = Vec::with_capacity(WITH_FACE);
        if file
            .take(WITH_FACE as u64 + 1)
            .read_to_end(&mut bytes)
            .is_ok()
        {
            install_avatar(&bytes);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_pinned_members_are_accepted() {
        assert_eq!(MEMBERS[..4].iter().map(|m| m.1).sum::<usize>(), RIG_BYTES);
        assert_eq!(MEMBERS.iter().map(|m| m.1).sum::<usize>(), WITH_FACE);
        for size in [0, RIG_BYTES - 1, RIG_BYTES, WITH_FACE, WITH_FACE + 1] {
            assert!(decode(&vec![0; size]).is_none());
        }
    }
}
