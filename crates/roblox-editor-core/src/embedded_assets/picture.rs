//! Images that stay packed until a reader actually needs their pixels.
//! A browser surface request carries the format and dimensions, plus a
//! reference to the zstd frame. Only the decode worker opens that frame.
use super::{Block, Packed, Shape, MAX_PAYLOAD};
use crate::studio_vfs::{self, Shelved};

enum Source {
    Local(Vec<u8>),
    Shelved(Shelved),
}

/// A validated image in the asset store, shared by every requested mip level.
pub struct Picture {
    source: Source,
    shape: Shape,
    #[cfg(target_arch = "wasm32")]
    pub(crate) colour: std::sync::OnceLock<[u8; 4]>,
}

impl Shape {
    pub(super) fn picture(format: &[u8], w: u32, h: u32) -> Result<Self, String> {
        if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) {
            return Err(format!("bad picture size {w}x{h}"));
        }
        let block = match format {
            b"bc1" => Block::Bc1,
            b"bc3" => Block::Bc3,
            b"bc4" => Block::Bc4,
            b"bc5" => Block::Bc5,
            b"rgba8" => return Ok(Shape::Rgba(w, h)),
            _ => return Err("unknown packed picture format".into()),
        };
        Ok(Shape::Blocks(block, w, h))
    }

    pub(super) fn picture_len(self) -> Result<usize, String> {
        let len = match self {
            Shape::Blocks(block, w, h) => block.size(w, h),
            Shape::Rgba(w, h) => w as usize * h as usize * 4,
            Shape::File => return Err("expected a packed picture".into()),
        };
        if len > MAX_PAYLOAD {
            return Err(format!("picture of {len} bytes is too large"));
        }
        Ok(len)
    }

    fn open(self, frame: &[u8]) -> Result<Vec<u8>, String> {
        let len = self.picture_len()?;
        Ok(self.bytes(super::unpack(frame, len)?))
    }
}

impl Picture {
    pub(super) fn keep(packed: Packed) -> Self {
        let source = match studio_vfs::shelve(packed.frame, true) {
            Ok(bytes) => Source::Shelved(bytes),
            Err(bytes) => Source::Local(bytes),
        };
        Self {
            source, shape: packed.shape,
            #[cfg(target_arch = "wasm32")]
            colour: std::sync::OnceLock::new(),
        }
    }

    /// Only bytes in the Rust store count against its resident budget.
    pub(crate) fn held(&self) -> usize {
        match &self.source {
            Source::Local(bytes) => bytes.len(),
            Source::Shelved(_) => 0,
        }
    }

    /// An ordinary read still gets the same DDS or TGA as a saved place.
    pub(crate) fn open(&self) -> Result<Vec<u8>, String> {
        match &self.source {
            Source::Local(bytes) => self.shape.open(bytes),
            Source::Shelved(bytes) => self.shape.open(&bytes.to_vec()),
        }
    }

    /// Descriptor for the separately held frame, always small even for 4K maps.
    pub fn describe(&self, out: &mut crate::offload::Writer) {
        let (format, w, h): (&[u8], _, _) = match self.shape {
            Shape::Blocks(Block::Bc1, w, h) => (b"bc1", w, h),
            Shape::Blocks(Block::Bc3, w, h) => (b"bc3", w, h),
            Shape::Blocks(Block::Bc4, w, h) => (b"bc4", w, h),
            Shape::Blocks(Block::Bc5, w, h) => (b"bc5", w, h),
            Shape::Rgba(w, h) => (b"rgba8", w, h),
            Shape::File => unreachable!("only pictures are kept packed"),
        };
        out.bytes(format);
        out.u32(w);
        out.u32(h);
    }

    /// Single- and two-channel maps carry material data.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn has_colour(&self) -> bool {
        matches!(self.shape, Shape::Rgba(..) | Shape::Blocks(Block::Bc1 | Block::Bc3, ..))
    }

    /// Borrow the original buffer, including when no browser shelf is available.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn frame(&self) -> crate::assets::surface::Bytes<'_> {
        use crate::assets::surface::Bytes;
        match &self.source {
            Source::Local(bytes) => Bytes::Local(bytes),
            #[cfg(target_feature = "atomics")]
            Source::Shelved(bytes) => Bytes::Local(bytes),
            #[cfg(not(target_feature = "atomics"))]
            Source::Shelved(bytes) => Bytes::Page(bytes),
        }
    }
}

/// Read a worker descriptor and check the payload against the exact decoded
/// size of this format before allowing the zstd allocation.
pub fn read(from: &mut crate::offload::Reader<'_>, frame: &[u8]) -> Result<Vec<u8>, String> {
    let shape = Shape::picture(from.bytes()?, from.u32()?, from.u32()?)?;
    shape.open(frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offload::{Reader, Writer};

    #[test]
    fn worker_opens_every_picture_as_the_local_reader_does() {
        for format in ["bc1", "bc3", "bc4", "bc5", "rgba8"] {
            let shape = Shape::picture(format.as_bytes(), 37, 21).unwrap();
            let len = shape.picture_len().unwrap();
            let payload: Vec<_> = (0..len).map(|i| (i * 13 + 57) as u8).collect();
            let frame = zstd::bulk::compress(&payload, 1).unwrap();
            let packed = Packed { frame: frame.clone(), shape, len };
            let plain = packed.bytes().unwrap();
            let picture = Picture::keep(packed);
            let mut command = Writer::default();
            picture.describe(&mut command);
            let mut from = Reader::new(&command.0);
            let there = read(&mut from, &frame).unwrap();
            assert!(from.done());
            assert_eq!(there, plain);
            assert_eq!(crate::texture::decode(&there).unwrap(), crate::texture::decode(&plain).unwrap());
            assert_eq!(picture.open().unwrap(), plain);
            assert!(read(&mut Reader::new(&command.0), &frame[..frame.len() - 1]).is_err());
        }
    }

    #[test]
    fn worker_checks_sizes_before_unpacking() {
        let frame = zstd::bulk::compress(&[42; 4], 1).unwrap();
        let open = |format: &[u8], w: u32, h: u32| {
            let mut command = Writer::default();
            command.bytes(format);
            command.u32(w);
            command.u32(h);
            read(&mut Reader::new(&command.0), &frame)
        };
        assert!(open(b"rgba8", 1, 1).is_ok());
        assert!(open(b"rgba8", 2, 1).is_err());
        assert!(open(b"bc5", 0, 1).is_err());
        assert!(open(b"rgba8", 16384, 16384).is_err());
        assert!(open(b"bc1", u32::MAX, 1).is_err());
        assert!(open(b"other", 1, 1).is_err());
        assert!(read(&mut Reader::new(&[]), &frame).is_err());
    }
}
