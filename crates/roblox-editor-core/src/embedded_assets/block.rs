//! Block formats of embedded textures: BC1 (opaque colour), BC3 (colour with
//! alpha), BC4 (one channel) and BC5 (two channels, normal maps). They are only
//! read, from places of before: blocks change what a picture shows.
//!
//! The layouts are the standard DXT1 / DXT5 / ATI1 / ATI2 ones, so the same
//! bytes decode in `texture.rs` (wrapped in a DDS header) and in the Luau
//! loader that Roblox Studio runs.

/// A block-compressed format of the store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Block {
    Bc1,
    Bc3,
    Bc4,
    Bc5,
}

impl Block {
    /// Bytes per 4x4 block.
    pub fn block_bytes(self) -> usize {
        match self {
            Block::Bc1 | Block::Bc4 => 8,
            Block::Bc3 | Block::Bc5 => 16,
        }
    }

    /// Payload size of a `width` x `height` image.
    pub fn size(self, width: u32, height: u32) -> usize {
        width.div_ceil(4) as usize * height.div_ceil(4) as usize * self.block_bytes()
    }
}

/// A DDS file around block data that `texture::decode` reads.
pub fn dds(format: Block, width: u32, height: u32, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128 + data.len());
    let le = |out: &mut Vec<u8>, v: u32| out.extend_from_slice(&v.to_le_bytes());
    out.extend_from_slice(b"DDS ");
    le(&mut out, 124);
    le(&mut out, 0x1 | 0x2 | 0x4 | 0x1000 | 0x80000);
    le(&mut out, height);
    le(&mut out, width);
    le(&mut out, data.len() as u32);
    le(&mut out, 0);
    le(&mut out, 1);
    out.extend_from_slice(&[0u8; 44]);
    le(&mut out, 32);
    le(&mut out, 0x4);
    out.extend_from_slice(match format {
        Block::Bc1 => b"DXT1",
        Block::Bc3 => b"DXT5",
        Block::Bc4 => b"ATI1",
        Block::Bc5 => b"ATI2",
    });
    out.extend_from_slice(&[0u8; 20]);
    le(&mut out, 0x1000);
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(data);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A place of before keeps showing its maps: BC4 as grey, BC5 as a
    /// normal's x and y.
    #[test]
    fn blocks_of_older_places_are_read() {
        let one = |value: u8| [value, 0, 0, 0, 0, 0, 0, 0];
        let grey = crate::texture::decode(&dds(Block::Bc4, 3, 4, &one(200))).unwrap();
        assert_eq!((grey.width, grey.height), (3, 4));
        assert!(grey.pixels.chunks(4).all(|p| p == [200, 200, 200, 255]));
        let normal = crate::texture::decode(&dds(Block::Bc5, 4, 4, &[one(128), one(90)].concat())).unwrap();
        assert!(normal.pixels.chunks(4).all(|p| p[..2] == [128, 90]));
        assert_eq!((Block::Bc4.size(5, 4), Block::Bc5.size(4, 4)), (16, 16));
    }
}
