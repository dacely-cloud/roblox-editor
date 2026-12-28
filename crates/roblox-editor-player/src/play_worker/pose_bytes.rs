use roblox_editor_engine::gui::link::Blob;
use std::io::{self, Write};

/// The regular MessagePack reply. Immutable bodies which would grow the
/// serializer's buffer can go from their owners straight to the caller.
pub struct PoseBytes {
    metadata: Vec<u8>,
    // Each offset is in metadata, before inserting any of the bodies.
    parts: Vec<(usize, Blob)>,
    body_len: usize,
}

impl PoseBytes {
    pub(crate) fn encode<'a>(
        answer: &impl serde::Serialize,
        blobs: impl Iterator<Item = &'a Blob>,
    ) -> Result<Self, String> {
        let mut packet = Self {
            metadata: Vec::new(),
            parts: blobs
                .filter(|b| !b.0.is_empty())
                .cloned()
                .map(|b| (0, b))
                .collect(),
            body_len: 0,
        };
        if packet.parts.is_empty() {
            packet.metadata = rmp_serde::to_vec(answer).map_err(|e| e.to_string())?;
            return Ok(packet);
        }
        let mut writer = Writer {
            packet,
            split: 0,
            cursor: 0,
        };
        rmp_serde::encode::write(&mut writer, answer).map_err(|e| e.to_string())?;
        let mut packet = writer.packet;
        packet.parts.truncate(writer.split);
        if packet.metadata.len().checked_add(packet.body_len).is_none() {
            return Err("MessagePack reply size overflow".into());
        }
        Ok(packet)
    }

    pub fn size(&self) -> usize {
        self.metadata.len() + self.body_len
    }

    /// Complete contiguous packet when no body needed separating.
    pub fn single(&self) -> Option<&[u8]> {
        self.parts.is_empty().then_some(&self.metadata)
    }

    /// Emit each contiguous run in order, with its final byte offset.
    pub fn copy(&self, mut write: impl FnMut(&[u8], usize)) {
        let (mut start, mut offset) = (0, 0);
        for (at, blob) in &self.parts {
            if start != *at {
                write(&self.metadata[start..*at], offset);
                offset += *at - start;
                start = *at;
            }
            write(&blob.0, offset);
            offset += blob.0.len();
        }
        if start != self.metadata.len() {
            write(&self.metadata[start..], offset);
        }
    }
}

struct Writer {
    packet: PoseBytes,
    // The first split parts are emitted runs. Candidates start at cursor.
    split: usize,
    cursor: usize,
}

impl Writer {
    #[inline(never)]
    fn grow(&mut self, bytes: &[u8]) -> io::Result<()> {
        let packet = &mut self.packet;
        // Only the very same live slice (address and length) can replace a
        // write. A reordered, partial or unrecognized write copies normally.
        if let Some(index) = packet.parts[self.cursor..]
            .iter()
            .position(|(_, b)| std::ptr::eq(b.0.as_slice(), bytes))
        {
            packet.parts.swap(self.split, self.cursor + index);
            self.cursor += index + 1;
            packet.parts[self.split].0 = packet.metadata.len();
            packet.body_len = packet
                .body_len
                .checked_add(bytes.len())
                .ok_or(io::ErrorKind::OutOfMemory)?;
            self.split += 1;
        } else {
            packet
                .metadata
                .try_reserve(bytes.len())
                .map_err(|_| io::ErrorKind::OutOfMemory)?;
            packet.metadata.extend_from_slice(bytes);
        }
        Ok(())
    }
}

impl Write for Writer {
    #[inline]
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }
    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let metadata = &mut self.packet.metadata;
        if bytes.len() > metadata.capacity() - metadata.len() {
            return self.grow(bytes);
        }
        metadata.extend_from_slice(bytes);
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn assert_copy(packet: &PoseBytes, expected: &[u8]) {
        let mut bytes = Vec::new();
        packet.copy(|run, at| {
            assert_eq!(bytes.len(), at);
            bytes.extend_from_slice(run);
        });
        assert_eq!(bytes.len(), packet.size());
        assert_eq!(bytes, expected);
    }

    #[test]
    fn owned_bodies_survive_changes_and_keep_exact_wire_order() {
        let mut a = Blob(Arc::new(vec![51; 2048]));
        let b = Blob(Arc::new(vec![17; 769]));
        let empty = Blob(Arc::new(Vec::new()));
        let body = [&empty, &a, &a, &b, &empty];
        let answer = ("mesh", body, true);
        let expected = rmp_serde::to_vec(&answer).unwrap();
        let first = PoseBytes::encode(&answer, body.into_iter()).unwrap();
        assert_eq!(first.body_len, 2 * a.0.len() + b.0.len());
        let reversed = PoseBytes::encode(&answer, body.into_iter().rev()).unwrap();
        let partial = PoseBytes::encode(&answer, std::iter::once(&b)).unwrap();
        let inline = PoseBytes::encode(&answer, std::iter::empty()).unwrap();
        assert!(first.single().is_none());
        assert_eq!(inline.single(), Some(expected.as_slice()));
        Arc::make_mut(&mut a.0).clear();
        for packet in [first, reversed, partial, inline] {
            assert_copy(&packet, &expected);
        }
    }
}
