//! A host-authorized asset snapshot, never a request to access a URL or account.
//! There is no file count and no per-file size: a package holds any number of
//! files of any size its u32 lengths can express, within [`MAX_BYTES`] in all.
//! Memory is the real limit: natively the decoder runs under an address-space
//! bound that grows with the file, and in a browser the package must fit
//! wasm32 memory.

use super::{Error, MAX_BYTES};
use std::{collections::HashSet, ops::Range};

pub const PACKAGE_MAGIC: &[u8; 8] = b"NEXAPAK1";
/// An entry record is an 8-byte ID, a 4-byte length and at least one byte.
const MIN_RECORD: usize = 13;

pub(super) struct Payload {
    pub document: Vec<u8>,
    pub assets: Vec<(u64, Vec<u8>)>,
}

fn take<'a>(source: &mut &'a [u8], length: usize) -> Result<&'a [u8], Error> {
    let (part, rest) = source.split_at_checked(length).ok_or(Error::Invalid)?;
    *source = rest;
    Ok(part)
}

fn length(source: &mut &[u8]) -> Result<usize, Error> {
    let bytes = take(source, 4)?.try_into().map_err(|_| Error::Invalid)?;
    Ok(u32::from_le_bytes(bytes) as usize)
}

/// Takes the package apart from its end, one file at a time, so that it is never in
/// memory twice: in a browser that room would stay taken.
pub(super) fn decode(mut bytes: Vec<u8>) -> Result<Payload, Error> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return Err(Error::Invalid);
    }
    let Some(mut source) = bytes.strip_prefix(PACKAGE_MAGIC) else {
        return Ok(Payload {
            document: bytes,
            assets: Vec::new(),
        });
    };
    let size = length(&mut source)?;
    let count = length(&mut source)?;
    if size == 0 || count == 0 {
        return Err(Error::Invalid);
    }
    let document = take(&mut source, size)?;
    if document.starts_with(PACKAGE_MAGIC) {
        return Err(Error::Invalid);
    }
    let start = 16 + size;
    let places = records(source, count, &[], start)?;
    let mut assets = Vec::with_capacity(count);
    for (id, place) in places.into_iter().rev() {
        bytes.truncate(start + place.end);
        assets.push((id, bytes.split_off(start + place.start)));
        bytes.shrink_to_fit();
    }
    assets.reverse();
    bytes.truncate(start);
    bytes.drain(..16);
    bytes.shrink_to_fit();
    Ok(Payload { document: bytes, assets })
}

/// The place of a package. `None` when `bytes` is no package.
pub fn packed_place(bytes: &[u8]) -> Option<&[u8]> {
    let mut source = bytes.strip_prefix(PACKAGE_MAGIC)?;
    let size = length(&mut source).ok()?;
    length(&mut source).ok()?;
    source.get(..size)
}

/// An update consists solely of new entry records. Validate the whole batch
/// against the original snapshot before changing the player's asset store.
pub(super) fn additions(
    source: &[u8],
    count: usize,
    existing: &[u64],
    used: usize,
) -> Result<Vec<(u64, Vec<u8>)>, Error> {
    let places = records(source, count, existing, used)?;
    Ok(places.into_iter().map(|(id, place)| (id, source[place].to_vec())).collect())
}

/// The ID of each entry and where its file lies in `whole`.
fn records(whole: &[u8], count: usize, existing: &[u64], used: usize) -> Result<Vec<(u64, Range<usize>)>, Error> {
    let mut source = whole;
    if count == 0 || count > source.len() / MIN_RECORD || source.len() > MAX_BYTES.saturating_sub(used) {
        return Err(Error::Invalid);
    }
    let mut entries = Vec::with_capacity(count);
    let mut ids: HashSet<u64> = existing.iter().copied().collect();
    for _ in 0..count {
        let id = u64::from_le_bytes(
            take(&mut source, 8)?
                .try_into()
                .map_err(|_| Error::Invalid)?,
        );
        let size = length(&mut source)?;
        if !(1..=i64::MAX as u64).contains(&id)
            || !ids.insert(id)
            || size == 0
        {
            return Err(Error::Invalid);
        }
        let start = whole.len() - source.len();
        take(&mut source, size)?;
        entries.push((id, start..start + size));
    }
    if !source.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(doc: &[u8], ids: &[u64]) -> Vec<u8> {
        let mut bytes = PACKAGE_MAGIC.to_vec();
        bytes.extend((doc.len() as u32).to_le_bytes());
        bytes.extend((ids.len() as u32).to_le_bytes());
        bytes.extend(doc);
        for &id in ids {
            bytes.extend(id.to_le_bytes());
            bytes.extend(2u32.to_le_bytes());
            bytes.extend([3, 4]);
        }
        bytes
    }

    #[test]
    fn a_package_comes_apart_into_its_own_files() {
        let mut bytes = PACKAGE_MAGIC.to_vec();
        let files: [(u64, &[u8]); 3] = [(7, b"first"), (2, b"x"), (9, b"the last one")];
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(b"doc");
        for (id, file) in files {
            bytes.extend(id.to_le_bytes());
            bytes.extend((file.len() as u32).to_le_bytes());
            bytes.extend(file);
        }
        let payload = decode(bytes.clone()).unwrap();
        assert_eq!(payload.document, b"doc");
        assert_eq!(payload.assets, files.map(|(id, file)| (id, file.to_vec())));
        bytes.pop();
        assert!(decode(bytes).is_err());
    }

    #[test]
    fn updates_cannot_replace_bytes_or_bypass_shared_limits() {
        let payload = frame(b"doc", &[4, 5]);
        let batch = &payload[19..];
        let available = MAX_BYTES - batch.len();
        assert_eq!(additions(batch, 2, &[3], available).unwrap().len(), 2);
        assert!(additions(batch, 2, &[5], available).is_err());
        assert!(additions(batch, 2, &[3], available + 1).is_err());
        assert!(additions(batch, 2, &[1; 4096], 0).is_ok());
        assert!(additions(batch, 3, &[], 0).is_err());
        assert!(additions(batch, 1, &[], 0).is_err());
        assert!(additions(&batch[..batch.len() - 1], 2, &[], 0).is_err());
        assert!(additions(&[], 0, &[], 0).is_err());
    }

    #[test]
    fn ordinary_document_retains_its_original_allocation() {
        let bytes = b"<roblox/>".to_vec();
        let addr = bytes.as_ptr();
        let result = decode(bytes).unwrap();
        assert_eq!(result.document.as_ptr(), addr);
        assert!(result.assets.is_empty());
    }

    #[test]
    fn full_width_ids_survive_and_no_unchecked_data_is_accepted() {
        let doc = b"<roblox version=\"4\"></roblox>";
        let bytes = frame(doc, &[1, i64::MAX as u64]);
        let result = decode(bytes.clone()).unwrap();
        assert_eq!(result.document, doc);
        assert_eq!(
            result.assets,
            vec![(1, vec![3, 4]), (i64::MAX as u64, vec![3, 4])]
        );
        for cut in PACKAGE_MAGIC.len()..bytes.len() {
            assert!(decode(bytes[..cut].to_vec()).is_err());
        }
        let mut extra = bytes.clone();
        extra.push(1);
        assert!(decode(extra).is_err());
        assert!(decode(frame(&bytes, &[1])).is_err());
        assert!(decode(frame(&[], &[1])).is_err());
        for ids in [
            vec![],
            vec![0],
            vec![42, 42],
            vec![1 << 63],
        ] {
            assert!(decode(frame(doc, &ids)).is_err());
        }
        assert!(decode(frame(doc, &(1..=20_000).collect::<Vec<_>>())).is_ok());
        for offset in [8, 12, 16 + doc.len() + 8] {
            for value in [0, u32::MAX] {
                let mut bad = bytes.clone();
                bad[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
                assert!(decode(bad).is_err());
            }
        }
    }

    #[test]
    fn one_file_may_use_the_whole_frame() {
        let mut bytes = frame(b"doc", &[42]);
        let offset = bytes.len() - 6;
        let size = 64 * 1024 * 1024;
        bytes[offset..offset + 4].copy_from_slice(&(size as u32).to_le_bytes());
        bytes.resize(offset + 4 + size, 0);
        assert!(decode(bytes.clone()).is_ok());
        bytes[offset..offset + 4].copy_from_slice(&(size as u32 + 1).to_le_bytes());
        assert!(decode(bytes.clone()).is_err());
        bytes.push(0);
        assert!(decode(bytes).is_ok());
        assert!(additions(&[0; 13], 1, &[], MAX_BYTES - 12).is_err());
    }
}
