//! Exact replacements of generated files retired in this same publication.
//! A fresh viewer receives ordinary files. Only immutable publications can be
//! bases. Live vertex updates never change these stored bytes.

use super::Blob;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

pub(super) enum File<B> {
    Full(Blob),
    // Index of a retirement in this same packet, publication serial, changes.
    Delta(usize, u64, B),
}

#[cfg(target_arch = "wasm32")]
impl File<Blob> {
    pub(super) fn body(&self) -> &Blob {
        match self {
            Self::Full(b) => b,
            Self::Delta(_, _, b) => b,
        }
    }
}

// Keep the ordinary raw binary representation, including the initial frame.
impl<B: Serialize> Serialize for File<B> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Full(b) => b.serialize(s),
            Self::Delta(slot, serial, b) => (slot, serial, b).serialize(s),
        }
    }
}

impl<'de, B: Deserialize<'de>> Deserialize<'de> for File<B> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::{Error, SeqAccess, Visitor};
        struct Read<B>(std::marker::PhantomData<B>);
        impl<'de, B: Deserialize<'de>> Visitor<'de> for Read<B> {
            type Value = File<B>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a binary file or its replacement")
            }
            fn visit_bytes<E: Error>(self, b: &[u8]) -> Result<File<B>, E> {
                Ok(File::Full(Blob(Arc::new(b.to_vec()))))
            }
            fn visit_byte_buf<E: Error>(self, b: Vec<u8>) -> Result<File<B>, E> {
                Ok(File::Full(Blob(Arc::new(b))))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<File<B>, A::Error> {
                let slot = seq.next_element()?.ok_or_else(|| Error::invalid_length(0, &self))?;
                let serial = seq.next_element()?.ok_or_else(|| Error::invalid_length(1, &self))?;
                let body = seq.next_element()?.ok_or_else(|| Error::invalid_length(2, &self))?;
                if seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(Error::invalid_length(4, &self));
                }
                Ok(File::Delta(slot, serial, body))
            }
        }
        d.deserialize_any(Read(std::marker::PhantomData))
    }
}

pub(super) type Files<B> = Vec<(String, Option<File<B>>)>;

#[derive(Default)]
pub(super) struct Sent {
    // Shares the registry allocation until its next update, retirement or rejoin.
    live: HashMap<String, (u64, Blob)>,
    serial: u64,
}

impl Sent {
    // Absolute serials are implicit in the ordered full publications. Both
    // ends restart their counters together when a new viewer joins.
    pub(super) fn publish(&mut self, files: Vec<(String, Option<Arc<Vec<u8>>>)>, prefix: &str) -> Files<Blob> {
        let mut old = Vec::new();
        let mut notes = Vec::with_capacity(files.len());
        // take_published provides a single final entry per id in wire order.
        for (id, body) in files {
            if let Some(bytes) = body {
                if id.starts_with(prefix) {
                    self.serial = self.serial.wrapping_add(1);
                    self.live.insert(id.clone(), (self.serial, Blob(bytes.clone())));
                }
                notes.push((id, Some(File::Full(Blob(bytes)))));
            } else if let Some((serial, bytes)) = self.live.remove(&id) {
                old.push((notes.len(), serial, bytes));
                notes.push((id, None));
            }
            // A file retired before it was first published needs no delivery.
        }

        // Match the two ordered lists once. A retirement can follow its
        // replacement and may serve exactly one new file in this packet.
        let candidates =
            notes.iter_mut().filter_map(|(id, body)| if id.starts_with(prefix) { body.as_mut() } else { None });
        for ((slot, serial, prior), body) in old.into_iter().zip(candidates) {
            let File::Full(b) = body else { continue };
            if let Some(bytes) = pack(&b.0, &prior.0) {
                *body = File::Delta(slot, serial, Blob(Arc::new(bytes)));
            }
        }
        notes
    }
}

#[derive(Default)]
pub(super) struct Received {
    // A weak identity check never prolongs the lifetime of the viewer's file.
    pub(super) live: HashMap<String, (u64, Weak<Vec<u8>>)>,
    serial: u64,
}

impl Received {
    pub(super) fn install(&mut self, id: String, bytes: &Arc<Vec<u8>>) {
        self.serial = self.serial.wrapping_add(1);
        self.live.insert(id, (self.serial, Arc::downgrade(bytes)));
    }

    // Resolve all references before applying any retirements or world edits.
    pub(super) fn resolve<B: AsRef<[u8]>>(
        &self,
        files: &mut Files<B>,
        prefix: &str,
        lookup: impl Fn(&str) -> Option<Arc<Vec<u8>>>,
    ) -> Result<(), &'static str> {
        let mut consumed = HashSet::new();
        for i in 0..files.len() {
            let Some(File::Delta(slot, expected, delta)) = &files[i].1 else {
                continue;
            };
            if !files[i].0.starts_with(prefix) {
                return Err("Unexpected generated mesh type");
            }
            let (id, None) = files.get(*slot).ok_or("Invalid retirement")? else {
                return Err("Expected retirement");
            };
            let (serial, base) = self.live.get(id).ok_or("Missing generated mesh")?;
            if serial != expected {
                return Err("Stale generated mesh");
            }
            if !consumed.insert(*serial) {
                return Err("Duplicate mesh retirement");
            }
            let active = lookup(id).ok_or("Missing generated mesh")?;
            if !std::ptr::eq(base.as_ptr(), Arc::as_ptr(&active)) {
                return Err("Replaced generated mesh");
            }
            let bytes = unpack(delta.as_ref(), &active).ok_or("Invalid mesh replacement")?;
            files[i].1 = Some(File::Full(Blob(Arc::new(bytes))));
        }
        Ok(())
    }
}

// An anchor is an unchanged first block at the same file size. A bitmap
// selects any following blocks to replace. The partial tail travels verbatim.
// A block is eight 128-bit words, independent of host word size and endianness.
const BITS: usize = u8::BITS as usize;
const BLOCK: usize = BITS * size_of::<u128>();

#[inline]
fn changed(a: &[u8; BLOCK], b: &[u8; BLOCK]) -> bool {
    let mut diff = 0u128;
    let words = a.as_chunks::<{ size_of::<u128>() }>().0;
    let other = b.as_chunks::<{ size_of::<u128>() }>().0;
    for (a, b) in words.iter().zip(other) {
        diff |= u128::from_ne_bytes(*a) ^ u128::from_ne_bytes(*b);
    }
    diff != 0
}

fn pack(bytes: &[u8], prior: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() != prior.len() || changed(bytes.first_chunk()?, prior.first_chunk()?) {
        return None;
    }
    let (a, tail) = bytes[BLOCK..].as_chunks::<BLOCK>();
    let (b, _) = prior[BLOCK..].as_chunks::<BLOCK>();
    let tags = a.len().div_ceil(BITS);
    let mut data = vec![0u8; tags];
    let mut length = tags + tail.len();
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if changed(x, y) {
            data[i / BITS] |= 1 << (i % BITS);
            length = length.checked_add(BLOCK)?;
        }
    }

    // One MessagePack fixarray and two unsigned integers. The binary
    // length prefix is at most the original one's size.
    const OVERHEAD: usize = 1 + 2 * (1 + size_of::<u64>());
    if length.checked_add(OVERHEAD)? >= bytes.len() {
        return None;
    }
    data.reserve_exact(length - tags);
    for group in 0..tags {
        let mut mask = data[group];
        while mask != 0 {
            let at = group * BITS + mask.trailing_zeros() as usize;
            data.extend_from_slice(&a[at]);
            mask &= mask - 1;
        }
    }
    data.extend_from_slice(tail);
    Some(data)
}

fn unpack(data: &[u8], prior: &[u8]) -> Option<Vec<u8>> {
    let remaining = prior.len().checked_sub(BLOCK)?;
    let count = remaining / BLOCK;
    let (bits, mut values) = data.split_at_checked(count.div_ceil(BITS))?;
    if count % BITS != 0 && bits.last()? >> (count % BITS) != 0 {
        return None;
    }
    let mut out = prior.to_vec();
    let (blocks, tail) = out[BLOCK..].as_chunks_mut::<BLOCK>();
    for (group, &mask) in bits.iter().enumerate() {
        let mut rest = mask;
        while rest != 0 {
            let at = group * BITS + rest.trailing_zeros() as usize;
            blocks.get_mut(at)?.copy_from_slice(values.split_off(..BLOCK)?);
            rest &= rest - 1;
        }
    }
    if tail.len() != values.len() {
        return None;
    }
    tail.copy_from_slice(values);
    Some(out)
}
