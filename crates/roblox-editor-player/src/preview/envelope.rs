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

/// A file somebody opened, wherever its bytes are: a browser keeps them outside the
/// player's memory, which would stay as large as it once was.
pub trait PlaceFile: Sized {
    fn size(&self) -> usize;
    /// Copies the bytes from `at` on; they are there.
    fn copy(&self, at: usize, to: &mut [u8]);
    /// Takes the bytes from `at` to the end out of the file.
    fn split_off(&mut self, at: usize) -> Vec<u8>;
    /// Leaves out the first `count` bytes.
    fn skip(&mut self, count: usize);
}

impl PlaceFile for Vec<u8> {
    fn size(&self) -> usize {
        self.len()
    }

    fn copy(&self, at: usize, to: &mut [u8]) {
        to.copy_from_slice(&self[at..at + to.len()]);
    }

    fn split_off(&mut self, at: usize) -> Vec<u8> {
        let end = Vec::split_off(self, at);
        self.shrink_to_fit();
        end
    }

    fn skip(&mut self, count: usize) {
        self.drain(..count);
        self.shrink_to_fit();
    }
}

/// Reads a [`PlaceFile`] from its start.
pub(super) struct Reading<F>(pub F, pub usize);

impl<F: PlaceFile> std::io::Read for Reading<F> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let count = to.len().min(self.0.size() - self.1);
        self.0.copy(self.1, &mut to[..count]);
        self.1 += count;
        Ok(count)
    }
}

pub(super) struct Payload<F> {
    pub document: F,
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

/// `N` bytes of a file of `size` bytes that `copy` reads.
pub(super) fn part<const N: usize>(size: usize, copy: impl Fn(usize, &mut [u8]), at: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    (at.checked_add(N)? <= size).then(|| copy(at, &mut bytes))?;
    Some(bytes)
}

/// Takes the package apart from its end, one file at a time, so that it is never in
/// memory twice: in a browser that room would stay taken.
pub(super) fn decode<F: PlaceFile>(mut file: F) -> Result<Payload<F>, Error> {
    let size = file.size();
    if size == 0 || size > MAX_BYTES {
        return Err(Error::Invalid);
    }
    let copy = |at: usize, to: &mut [u8]| file.copy(at, to);
    if part(size, copy, 0) != Some(*PACKAGE_MAGIC) {
        return Ok(Payload {
            document: file,
            assets: Vec::new(),
        });
    }
    let word = |at| part(size, copy, at).map(|word| u32::from_le_bytes(word) as usize).ok_or(Error::Invalid);
    let (document, count) = (word(8)?, word(12)?);
    if document == 0 || count == 0 || document > size - 16 {
        return Err(Error::Invalid);
    }
    if document >= 8 && part(size, copy, 16) == Some(*PACKAGE_MAGIC) {
        return Err(Error::Invalid);
    }
    let start = 16 + document;
    let places = records(size, copy, start, count, &[], start)?;
    let mut assets = Vec::with_capacity(count);
    for (id, place) in places.into_iter().rev() {
        let mut bytes = file.split_off(place.start);
        bytes.truncate(place.len());
        assets.push((id, bytes));
    }
    assets.reverse();
    drop(file.split_off(start));
    file.skip(16);
    Ok(Payload { document: file, assets })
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
    let copy = |at: usize, to: &mut [u8]| to.copy_from_slice(&source[at..at + to.len()]);
    let places = records(source.len(), copy, 0, count, existing, used)?;
    Ok(places.into_iter().map(|(id, place)| (id, source[place].to_vec())).collect())
}

/// The ID of each entry from `at` to the end of a file of `size` bytes, and where in it.
fn records(
    size: usize,
    copy: impl Fn(usize, &mut [u8]) + Copy,
    mut at: usize,
    count: usize,
    existing: &[u64],
    used: usize,
) -> Result<Vec<(u64, Range<usize>)>, Error> {
    let left = size - at;
    if count == 0 || count > left / MIN_RECORD || left > MAX_BYTES.saturating_sub(used) {
        return Err(Error::Invalid);
    }
    let mut entries = Vec::with_capacity(count);
    let mut ids: HashSet<u64> = existing.iter().copied().collect();
    for _ in 0..count {
        let id = u64::from_le_bytes(part(size, copy, at).ok_or(Error::Invalid)?);
        let length = u32::from_le_bytes(part(size, copy, at + 8).ok_or(Error::Invalid)?) as usize;
        at += 12;
        if !(1..=i64::MAX as u64).contains(&id) || !ids.insert(id) || length == 0 || length > size - at {
            return Err(Error::Invalid);
        }
        entries.push((id, at..at + length));
        at += length;
    }
    if at != size {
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
