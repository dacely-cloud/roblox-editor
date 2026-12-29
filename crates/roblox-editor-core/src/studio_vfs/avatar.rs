//! Isolated players accept pinned Studio player and character scripts alongside
//! the rig. The host downloads the files. A rig alone never implies scripts exist.

use std::io::Read;
use std::sync::{Arc, OnceLock};

/// Rigid limbs and torso of Studio's default R15 rig. The dynamic head has a separate bind pose.
pub fn standard_body_mesh(id: u64) -> bool {
    matches!(id, 7430070991 | 7430070997 | 7430071005 | 7430071013 | 7430071044 | 7430071041
        | 7430071039 | 7430071049 | 7430071038 | 7430071065 | 7430071082 | 7430071105
        | 7430071109 | 7430071119)
}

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

// The classic (R6) body's meshes: bytes [217895,220704) of the same
// content-avatar.zip, the local headers between them included, as (path, offset, compressed,
// expanded). A host that has them appends them to either pack above; without
// them these limbs are plain boxes.
const LIMBS_BYTES: usize = 2_809;
const RIG_AND_LIMBS: usize = RIG_BYTES + LIMBS_BYTES;
const FACE_AND_LIMBS: usize = WITH_FACE + LIMBS_BYTES;
const LIMBS_HASH: &str = "edd1746bc8c59bf0723e2a83c51891fe1989c7ecaf5fbb601cdfe015d7bec0ad";
const LIMBS: &[(&str, usize, usize, usize)] = &[
    ("content/avatar/meshes/leftarm.mesh", 0, 534, 2_065),
    ("content/avatar/meshes/leftleg.mesh", 583, 518, 2_065),
    ("content/avatar/meshes/rightarm.mesh", 1_151, 521, 2_065),
    ("content/avatar/meshes/rightleg.mesh", 1_722, 513, 2_065),
    ("content/avatar/meshes/torso.mesh", 2_282, 527, 2_065),
];

type Mounted = Vec<(&'static str, Arc<Vec<u8>>)>;

// A native child or WASM instance serves one isolated game. Restart retains
// the same read-only mount. No game script can choose paths or replace bytes.
static AVATAR: OnceLock<Mounted> = OnceLock::new();

pub fn avatar_installed() -> bool {
    AVATAR.get().is_some()
}

pub(super) fn read(path: &str) -> Option<Arc<Vec<u8>>> {
    let files = AVATAR.get()?;
    #[cfg(windows)]
    let path = path.trim_start_matches('\\').replace('\\', "/");
    files.iter().find(|(name, _)| path.eq_ignore_ascii_case(name)).map(|(_, file)| file.clone())
}

fn inflate(source: &[u8], expanded: usize) -> Option<Arc<Vec<u8>>> {
    let mut file = Vec::with_capacity(expanded);
    flate2::read::DeflateDecoder::new(source)
        .take(expanded as u64 + 1)
        .read_to_end(&mut file)
        .ok()?;
    (file.len() == expanded).then(|| Arc::new(file))
}

fn matches_hash(bytes: &[u8], hash: &str) -> bool {
    blake3::hash(bytes).to_hex().as_str() == hash
}

fn decode(bytes: &[u8]) -> Option<Mounted> {
    let (hash, size) = match bytes.len() {
        RIG_BYTES | RIG_AND_LIMBS => (RIG_HASH, RIG_BYTES),
        WITH_FACE | FACE_AND_LIMBS => (WITH_FACE_HASH, WITH_FACE),
        _ => return None,
    };
    let (mut rig, limbs) = bytes.split_at(size);
    if !matches_hash(rig, hash) || !(limbs.is_empty() || matches_hash(limbs, LIMBS_HASH)) {
        return None;
    }
    let mut files = Vec::with_capacity(MEMBERS.len() + LIMBS.len());
    for &(name, compressed, expanded) in MEMBERS {
        if rig.is_empty() {
            break;
        }
        let (source, rest) = rig.split_at_checked(compressed)?;
        files.push((name, inflate(source, expanded)?));
        rig = rest;
    }
    if !limbs.is_empty() {
        for &(name, offset, compressed, expanded) in LIMBS {
            files.push((name, inflate(limbs.get(offset..offset + compressed)?, expanded)?));
        }
    }
    rig.is_empty().then_some(files)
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
    if bytes.len() != SCRIPT_BYTES || crate::lower_hex(Sha256::digest(bytes)) != SCRIPT_HASH {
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

/// Only a VM host with an explicit isolated cache may supply local snapshots:
/// the rig, and the scripts a website visitor's player gets. The scripts stay
/// out where a Studio folder has its own.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_cached_avatar() {
    let Some(dir) = std::env::var_os("ROBLOX_EDITOR_CACHE_DIR").filter(|d| !d.is_empty()) else {
        return;
    };
    if !crate::offline::enabled() {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    let snapshot = |name: &str, sizes: &[usize]| {
        let path = dir.join(name);
        let size = path.symlink_metadata().ok().filter(|m| m.is_file())?.len() as usize;
        if !sizes.contains(&size) {
            return None;
        }
        let mut bytes = Vec::with_capacity(size);
        let file = std::fs::File::open(path).ok()?;
        file.take(size as u64 + 1).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    };
    if crate::default_scripts::studio_dir().is_none() {
        if let Some(scripts) = snapshot("nexa-scripts.bin", &[SCRIPT_BYTES]) {
            mount_scripts(&scripts);
        }
    }
    if let Some(rig) = snapshot("nexa-avatar.bin", &[RIG_BYTES, WITH_FACE, RIG_AND_LIMBS, FACE_AND_LIMBS]) {
        install_avatar(&rig);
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
        // The limbs lie where the archive's local headers put them, to the last byte.
        for w in LIMBS.windows(2) {
            assert_eq!(w[1].1, w[0].1 + w[0].2 + 30 + w[1].0["content/avatar/".len()..].len());
        }
        let last = LIMBS[LIMBS.len() - 1];
        assert_eq!(last.1 + last.2, LIMBS_BYTES);
        for size in [0, RIG_BYTES - 1, RIG_BYTES, WITH_FACE, WITH_FACE + 1, RIG_AND_LIMBS, FACE_AND_LIMBS] {
            assert!(decode(&vec![0; size]).is_none());
        }
    }

    /// The pack a host assembles from the public archives (Roblox content,
    /// so kept outside the repository).
    #[test]
    #[ignore = "set STUDIO_AVATAR_PACK to a host's pack with face and limbs"]
    fn a_real_pack_mounts_the_classic_limbs() {
        let bytes = std::fs::read(std::env::var_os("STUDIO_AVATAR_PACK").unwrap()).unwrap();
        assert_eq!(bytes.len(), FACE_AND_LIMBS);
        let names = |b: &[u8]| decode(b).map(|f| f.iter().map(|(n, _)| *n).collect::<Vec<_>>());
        let all = names(&bytes).unwrap();
        assert_eq!(all.len(), MEMBERS.len() + LIMBS.len());
        // As hosts sent it before, and without the optional face.
        assert_eq!(names(&bytes[..WITH_FACE]).unwrap().len(), MEMBERS.len());
        let plain = [&bytes[..RIG_BYTES], &bytes[WITH_FACE..]].concat();
        assert_eq!(names(&plain).unwrap().len(), MEMBERS.len() - 1 + LIMBS.len());
        for at in [0, WITH_FACE, FACE_AND_LIMBS - 1] {
            let mut changed = bytes.clone();
            changed[at] ^= 1;
            assert!(names(&changed).is_none(), "byte {at}");
        }
        for (_, mesh) in &decode(&bytes).unwrap()[MEMBERS.len()..] {
            assert!(crate::assets::mesh_for_upload(mesh).is_some_and(|(p, _, _)| p.len() >= 36));
        }
    }
}
