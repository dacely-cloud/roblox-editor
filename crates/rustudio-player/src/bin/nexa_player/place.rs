//! One frame per child. Closing stdin is not part of the player lifecycle.

use rustudio_core::doc::Document;
use std::{collections::HashSet, io::Read};

const MAX_PLACE: usize = 32 * 1024 * 1024;
const MAX_EXPANDED: usize = 128 * 1024 * 1024;
const MAX_CLASSES: usize = 8192;
const MAX_INSTANCES: usize = 200_000;

fn word(bytes: &[u8], offset: usize) -> usize {
    // Only called after the fixed-size file or chunk header was checked.
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize
}

/// Mirror the envelope checks in web/preview/preview.js before rbx_binary
/// allocates its instance tables or decompresses any chunks.
fn valid_envelope(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"<roblox!") {
        let prefix = &bytes[..bytes.len().min(1024)];
        let prefix = prefix
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(prefix)
            .trim_ascii_start();
        return prefix
            .strip_prefix(b"<roblox")
            .and_then(|rest| rest.first())
            .is_some_and(|c| c.is_ascii_whitespace() || *c == b'>')
            || prefix
                .strip_prefix(b"<?xml")
                .and_then(|rest| rest.first())
                .is_some_and(u8::is_ascii_whitespace);
    }
    if bytes.len() < 32 || word(bytes, 16) > MAX_CLASSES || word(bytes, 20) > MAX_INSTANCES {
        return false;
    }
    let mut remaining = MAX_EXPANDED;
    let mut chunks = &bytes[32..];
    while chunks.len() >= 16 {
        let compressed = word(chunks, 4);
        let length = word(chunks, 8);
        if (1..4).contains(&compressed) || length > remaining {
            return false;
        }
        let stored = if compressed == 0 { length } else { compressed };
        if stored > chunks.len() - 16 {
            return false;
        }
        remaining -= length;
        if chunks.starts_with(b"END\0") {
            return true;
        }
        chunks = &chunks[16 + stored..];
    }
    false
}

fn frame(mut input: impl Read) -> Result<Vec<u8>, &'static str> {
    let mut size = [0; 4];
    input.read_exact(&mut size).map_err(|_| "missing size")?;
    let length = u32::from_le_bytes(size) as usize;
    if !(1..=MAX_PLACE).contains(&length) {
        return Err("invalid size");
    }
    let mut bytes = vec![0; length];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "incomplete place")?;
    if !valid_envelope(&bytes) {
        return Err("invalid place envelope");
    }
    Ok(bytes)
}

pub fn read(input: impl Read) -> Result<Document, &'static str> {
    let bytes = frame(input)?;
    // Keep the parser's own allocations bounded independently of the header.
    // GPU drivers need substantially more virtual address space, so restore
    // the original soft limit before creating the wgpu instance.
    #[cfg(target_os = "linux")]
    let restore = bound_decoder()?;
    let result = Document::from_place_bytes_owned(bytes, "Preview".into());
    #[cfg(target_os = "linux")]
    restore()?;
    let doc = result.map_err(|_| "place decode failed")?;
    let mut classes = HashSet::new();
    for (index, item) in doc.dom.descendants().skip(1).enumerate() {
        classes.insert(item.class);
        if index >= MAX_INSTANCES || classes.len() > MAX_CLASSES {
            return Err("decoded place exceeds object limits");
        }
    }
    Ok(doc)
}

#[cfg(target_os = "linux")]
fn bound_decoder() -> Result<impl FnOnce() -> Result<(), &'static str>, &'static str> {
    let mut original = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: The OS reads or writes an initialized rlimit for this child
    // only. No other threads or graphics devices exist at this point.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut original) } != 0 {
        return Err("cannot inspect decoder limit");
    }
    let restricted = libc::rlimit {
        rlim_cur: original.rlim_cur.min(3 * 1024 * 1024 * 1024),
        ..original
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &restricted) } != 0 {
        return Err("cannot bound decoder");
    }
    Ok(move || {
        if unsafe { libc::setrlimit(libc::RLIMIT_AS, &original) } != 0 {
            return Err("cannot restore address space");
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_does_not_wait_for_eof_or_consume_more_messages() {
        let xml = b"\xef\xbb\xbf  <roblox version=\"4\"></roblox>";
        let mut wire = (xml.len() as u32).to_le_bytes().to_vec();
        wire.extend(xml);
        wire.extend(b"after");
        let mut stream = wire.as_slice();
        assert_eq!(frame(&mut stream).unwrap(), xml);
        assert_eq!(stream, b"after");
        assert!(frame(&wire[..8]).is_err());
        assert!(frame(&[0u8; 4][..]).is_err());
        assert!(frame(&((MAX_PLACE + 1) as u32).to_le_bytes()[..]).is_err());
        assert!(!valid_envelope(b"<roblox-other>"));
    }

    #[test]
    fn refuses_invalid_chunk_sizes_and_counts_before_decode() {
        let mut bytes = [0u8; 68];
        bytes[..8].copy_from_slice(b"<roblox!");
        bytes[32..36].copy_from_slice(b"INST");
        bytes[36..40].copy_from_slice(&4u32.to_le_bytes());
        bytes[40..44].copy_from_slice(&(MAX_EXPANDED as u32).to_le_bytes());
        bytes[52..56].copy_from_slice(b"END\0");
        assert!(valid_envelope(&bytes));
        for (offset, value) in [(16, 8193), (20, 200001), (36, 3), (36, u32::MAX), (60, 1)] {
            let mut invalid = bytes;
            invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(!valid_envelope(&invalid));
        }
        assert!(!valid_envelope(&bytes[..67]));
        assert!(!valid_envelope(&bytes[..32]));
    }

    #[test]
    fn isolated_player_blocks_files_at_the_shared_asset_resolver() {
        use rustudio_core::assets;
        assets::restrict_local_uris_to_bundle();
        let file = std::env::current_exe().unwrap();
        let uri = format!("file://{}", file.display());
        assert!(assets::resolve(&uri, None).is_none());
        assert!(assets::resolve(&file.to_string_lossy(), None).is_none());
        assert!(assets::resolve("relative", file.parent()).is_none());
        assert!(assets::resolve("rbxasset://../relative", None).is_none());
        assert!(assets::resolve("rbxasset://textures/placeholder.png", None).is_some());
    }
}
