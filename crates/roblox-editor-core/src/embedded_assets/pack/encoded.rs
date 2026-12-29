//! A source file in the form the store holds it, before its id and settings are
//! put on it. Compressing takes nearly all of a pack's time and a game is sent
//! many times with mostly the same files, so with `ROBLOX_EDITOR_PACK_CACHE`
//! naming a folder each result stays there for later packs.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Bump when the same source file is stored differently (scaling, block
/// encoding, compression level); older files are then no longer read.
#[cfg(target_os = "linux")]
const VERSION: &str = "pack-v1";
/// Above this many bytes the files unused for longest go, down to 3/4 of it.
/// The largest place, 1 GiB with its files as Base64 text, holds 768 MiB of them.
/// Twice that keeps all of it beside what earlier versions and other places used.
#[cfg(target_os = "linux")]
const LIMIT: u64 = 1536 << 20;
/// Nothing more is kept once the disk has less room than this.
#[cfg(target_os = "linux")]
const ROOM: u64 = 2 << 30;

/// One stored payload: the source itself or a smaller copy of an image.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Part {
    /// An image's width and height.
    pub size: Option<(u32, u32)>,
    /// Length before compression.
    pub bytes: usize,
    length: usize,
    #[serde(skip)]
    pub compressed: Vec<u8>,
}

impl Part {
    pub fn new(size: Option<(u32, u32)>, payload: &[u8]) -> Result<Self, String> {
        let level = if payload.len() > 16 * 1024 * 1024 { 15 } else { 19 };
        let compressed = zstd::bulk::compress(payload, level).map_err(|e| e.to_string())?;
        Ok(Self { size, bytes: payload.len(), length: compressed.len(), compressed })
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Encoded {
    pub format: String,
    /// Older cache files omit the material or mesh measurements.
    #[serde(default)]
    pub summary: Option<super::finish::Summary>,
    /// Triangles of a mesh's full detail level.
    pub triangles: Option<u32>,
    /// The full size first, then each smaller copy.
    pub parts: Vec<Part>,
}

/// The kept form of a source with this hash and these settings (an image's role
/// and largest side), or what `encode` makes, which is then kept.
pub fn kept(
    sha256: &str,
    kind: &str,
    settings: Option<(&str, u32)>,
    encode: impl FnOnce() -> Result<Encoded, String>,
) -> Result<Encoded, String> {
    #[cfg(target_os = "linux")]
    if let Some(dir) = crate::kept::folder("ROBLOX_EDITOR_PACK_CACHE") {
        return kept_in(&dir, sha256, kind, settings, encode);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (sha256, kind, settings);
    encode()
}

#[cfg(target_os = "linux")]
fn kept_in(
    dir: &std::path::Path,
    sha256: &str,
    kind: &str,
    settings: Option<(&str, u32)>,
    encode: impl FnOnce() -> Result<Encoded, String>,
) -> Result<Encoded, String> {
    let key = format!("{VERSION} zstd {} {sha256} {kind} {settings:?}", zstd::zstd_safe::version_number());
    let path = dir.join(format!("{}.bin", crate::lower_hex(Sha256::digest(key))));
    if let Some(found) = crate::kept::load(&path, |bytes| read(&bytes)) {
        return Ok(found);
    }
    let made = encode()?;
    if crate::kept::room(dir, ROOM) {
        if let Some(bytes) = write(&made) {
            crate::kept::save(&path, &bytes);
        }
    }
    Ok(made)
}

/// Run after each pack.
pub fn prune() {
    #[cfg(target_os = "linux")]
    if let Some(dir) = crate::kept::folder("ROBLOX_EDITOR_PACK_CACHE") {
        crate::kept::prune(&dir, LIMIT);
    }
}

/// A file's bytes: the SHA-256 of the rest, the description's length, the
/// description as JSON, then every compressed payload.
#[cfg(target_os = "linux")]
fn write(encoded: &Encoded) -> Option<Vec<u8>> {
    let about = serde_json::to_vec(encoded).ok()?;
    let mut out = vec![0; 32];
    out.extend_from_slice(&u32::try_from(about.len()).ok()?.to_le_bytes());
    out.extend_from_slice(&about);
    for part in &encoded.parts {
        out.extend_from_slice(&part.compressed);
    }
    let hash = Sha256::digest(&out[32..]);
    out[..32].copy_from_slice(&hash);
    Some(out)
}

#[cfg(target_os = "linux")]
fn read(bytes: &[u8]) -> Option<Encoded> {
    let (hash, rest) = bytes.split_at_checked(32)?;
    if Sha256::digest(rest)[..] != *hash {
        return None;
    }
    let (length, rest) = rest.split_at_checked(4)?;
    let (about, mut rest) = rest.split_at_checked(u32::from_le_bytes(length.try_into().ok()?) as usize)?;
    let mut encoded: Encoded = serde_json::from_slice(about).ok()?;
    for part in &mut encoded.parts {
        let (compressed, after) = rest.split_at_checked(part.length)?;
        part.compressed = compressed.to_vec();
        rest = after;
    }
    (rest.is_empty() && !encoded.parts.is_empty()).then_some(encoded)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn sample() -> Encoded {
        let parts = vec![Part::new(Some((4, 2)), &[7; 32]).unwrap(), Part::new(Some((2, 1)), &[9; 8]).unwrap()];
        Encoded { format: "rgba8".into(), summary: None, triangles: None, parts }
    }

    /// The second pack reads what the first one made, another setting does not,
    /// a changed byte is noticed, and a source that fails keeps nothing.
    #[test]
    fn kept_sources_come_back_only_for_the_same_file_and_settings() {
        let dir = std::env::temp_dir().join(format!("roblox-editor-pack-kept-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ask = |sha: &str, cap: u32, made: Result<Encoded, String>| {
            let mut ran = false;
            let got = kept_in(&dir, sha, "image", Some(("color", cap)), || {
                ran = true;
                made
            });
            (got, ran)
        };
        assert_eq!(ask("aa", 1024, Err("broken".into())), (Err("broken".into()), true));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        assert_eq!(ask("aa", 1024, Ok(sample())), (Ok(sample()), true));
        assert_eq!(ask("aa", 1024, Err("not asked".into())), (Ok(sample()), false));
        assert!(ask("aa", 512, Ok(sample())).1);
        assert!(ask("bb", 1024, Ok(sample())).1);
        for file in std::fs::read_dir(&dir).unwrap().flatten() {
            let mut bytes = std::fs::read(file.path()).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            std::fs::write(file.path(), bytes).unwrap();
        }
        assert_eq!(ask("aa", 1024, Ok(sample())), (Ok(sample()), true));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cut_or_longer_files_are_refused() {
        let bytes = write(&sample()).unwrap();
        assert_eq!(read(&bytes), Some(sample()));
        for wrong in [&bytes[..bytes.len() - 1], &bytes[..40], &bytes[..10], &[&bytes[..], &[0]].concat()] {
            assert_eq!(read(wrong), None);
        }
    }
}
