//! One frame per child. Closing stdin is not part of the player lifecycle.

use roblox_editor_core::doc::DocKind;
use roblox_editor_player::preview::{Error, PreviewDocument, MAX_BYTES};
use std::io::Read;

const MODEL: u32 = 1 << 31;

pub(super) fn frame(mut input: impl Read) -> Result<(DocKind, Vec<u8>), Error> {
    let mut size = [0; 4];
    input.read_exact(&mut size).map_err(|_| Error::Invalid)?;
    let header = u32::from_le_bytes(size);
    let length = (header & !MODEL) as usize;
    if !(1..=MAX_BYTES).contains(&length) {
        return Err(Error::Invalid);
    }
    let kind = if header & MODEL == 0 {
        DocKind::Place
    } else {
        DocKind::Model
    };
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes).map_err(|_| Error::Invalid)?;
    Ok((kind, bytes))
}

pub fn read(input: impl Read) -> Result<PreviewDocument, Error> {
    let (kind, bytes) = frame(input)?;
    // GPU drivers need substantially more virtual address space, so restore
    // the original soft limit before creating the wgpu instance.
    #[cfg(target_os = "linux")]
    let restore = bound_decoder(bytes.len()).map_err(|_| Error::Invalid)?;
    let result = PreviewDocument::decode(kind, "Preview".into(), bytes);
    #[cfg(target_os = "linux")]
    restore().map_err(|_| Error::Invalid)?;
    result
}

/// Decoding holds the file, its decompressed chunks and the asset copies, so
/// the bound grows with the file instead of capping it.
#[cfg(target_os = "linux")]
fn decoder_space(length: usize) -> u64 {
    let expanded = roblox_editor_player::preview::expansion_limit(length) as u64;
    (3u64 << 30) + (length as u64).saturating_mul(2) + expanded
}

#[cfg(target_os = "linux")]
fn bound_decoder(length: usize) -> Result<impl FnOnce() -> Result<(), &'static str>, &'static str> {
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
        rlim_cur: original.rlim_cur.min(decoder_space(length)),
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
    use roblox_editor_player::preview::{expansion_limit, valid_envelope};

    #[test]
    fn frame_does_not_wait_for_eof_or_consume_more_messages() {
        let xml = b"\xef\xbb\xbf  <roblox version=\"4\"></roblox>";
        let mut wire = (xml.len() as u32).to_le_bytes().to_vec();
        wire.extend(xml);
        wire.extend(b"after");
        let mut stream = wire.as_slice();
        assert_eq!(frame(&mut stream).unwrap(), (DocKind::Place, xml.to_vec()));
        assert_eq!(stream, b"after");
        wire[..4].copy_from_slice(&(MODEL | xml.len() as u32).to_le_bytes());
        assert_eq!(
            frame(wire.as_slice()).unwrap(),
            (DocKind::Model, xml.to_vec())
        );
        for size in [0, (MAX_BYTES + 1) as u32] {
            assert!(frame(&(MODEL | size).to_le_bytes()[..]).is_err());
        }
        assert!(frame(&wire[..8]).is_err());
        assert!(frame(&[0u8; 4][..]).is_err());
        assert!(frame(&((MAX_BYTES + 1) as u32).to_le_bytes()[..]).is_err());
        assert!(!valid_envelope(&b"<roblox-other>".to_vec()));
    }

    #[test]
    fn refuses_invalid_chunk_sizes_and_counts_before_decode() {
        let mut bytes = vec![0u8; 68];
        bytes[..8].copy_from_slice(b"<roblox!");
        bytes[32..36].copy_from_slice(b"INST");
        bytes[36..40].copy_from_slice(&4u32.to_le_bytes());
        let limit = expansion_limit(bytes.len());
        bytes[40..44].copy_from_slice(&(limit as u32).to_le_bytes());
        bytes[52..56].copy_from_slice(b"END\0");
        assert!(valid_envelope(&bytes));
        bytes[20..24].copy_from_slice(&((limit / 4) as u32).to_le_bytes());
        assert!(valid_envelope(&bytes));
        let instances = (limit / 4 + 1) as u32;
        for (offset, value) in [(16, 8193), (20, instances), (36, 3), (36, u32::MAX), (40, limit as u32 + 1), (60, 1)] {
            let mut invalid = bytes.clone();
            invalid[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            assert!(!valid_envelope(&invalid));
        }
        assert!(!valid_envelope(&bytes[..67].to_vec()));
        assert!(!valid_envelope(&bytes[..32].to_vec()));
    }

    #[test]
    fn isolated_player_blocks_files_at_the_shared_asset_resolver() {
        use roblox_editor_core::assets;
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
