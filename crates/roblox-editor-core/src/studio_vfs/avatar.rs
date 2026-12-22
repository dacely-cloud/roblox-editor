//! Isolated players accept pinned Studio player and character scripts alongside
//! the rig. The host downloads the files. A rig alone never implies scripts exist.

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

// Tails of the two Studio ZIPs in version-9b2d1d8c74404035 starting at
// scripts/humanoidAnimatePlayEmote.rbxm and PlayerScripts/CameraScript.rbxp.
// Include their original central directories. Blank padding restores ZIP
// offsets without transporting unrelated Studio files into the sandbox.
const CHARACTER_BYTES: usize = 256_279;
const SCRIPT_BYTES: usize = CHARACTER_BYTES + 690_022;
const SCRIPT_HASH: &str = "269e67d513dcf0e3bdd43d633bfdd33aff45acdf2fa00df6e5e6d2649d9ed2df";

fn mount_scripts(bytes: &[u8]) -> bool {
    use sha2::{Digest, Sha256};
    if bytes.len() != SCRIPT_BYTES || format!("{:x}", Sha256::digest(bytes)) != SCRIPT_HASH {
        return false;
    }
    let (character, player) = bytes.split_at(CHARACTER_BYTES);
    let mut archive = vec![0; 2_976_055];
    archive.extend_from_slice(player);
    if !matches!(
        super::install_zip_entries(&archive, "ExtraContent/scripts", |name| {
            name.starts_with("PlayerScripts/")
                && !name.starts_with("PlayerScripts/StarterPlayerScripts_old/")
        }),
        Ok(1..)
    ) {
        return false;
    }
    archive.truncate(220_743);
    archive.extend_from_slice(character);
    matches!(
        super::install_zip_entries(&archive, "content/avatar", |name| {
            name.starts_with("scripts/")
        }),
        Ok(1..)
    )
}

/// Accept only verified host snapshots. No file names or IDs come from the game.
pub fn install_avatar(bytes: &[u8]) -> bool {
    if !crate::offline::enabled() || avatar_installed() {
        return false;
    }
    let (rig, scripts) = bytes.split_at(if bytes.len() >= SCRIPT_BYTES {
        bytes.len() - SCRIPT_BYTES
    } else {
        bytes.len()
    });
    if rig.is_empty() {
        return mount_scripts(scripts);
    }
    let Some(files) = decode(rig) else {
        return false;
    };
    let installed = (scripts.is_empty() || mount_scripts(scripts)) && AVATAR.set(files).is_ok();
    if installed {
        // The place is on screen by now: what it looked for in vain is asked again.
        super::GENERATION.fetch_add(1, std::sync::atomic::Ordering::Release);
    }
    installed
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
        assert!(!mount_scripts(&vec![0; SCRIPT_BYTES]));
        assert!(!mount_scripts(&[]));
        assert_eq!(MEMBERS[..4].iter().map(|m| m.1).sum::<usize>(), RIG_BYTES);
        assert_eq!(MEMBERS.iter().map(|m| m.1).sum::<usize>(), WITH_FACE);
        for size in [0, RIG_BYTES - 1, RIG_BYTES, WITH_FACE, WITH_FACE + 1] {
            assert!(decode(&vec![0; size]).is_none());
        }
    }
}
