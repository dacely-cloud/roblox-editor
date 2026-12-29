use std::{
    fmt,
    io::{self, Read, Write},
    str,
};

use crate::{
    core::{RbxReadExt, RbxWriteExt},
    serializer::CompressionType,
};

const ZSTD_MAGIC_NUMBER: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd];

/// Represents one chunk from a binary model file.
#[derive(Debug)]
pub struct Chunk {
    pub name: [u8; 4],
    pub data: Vec<u8>,
}

impl Chunk {
    /// Reads and decodes a `Chunk` from the given reader.
    #[cfg(any(test, feature = "unstable_text_format"))]
    pub fn decode<R: Read>(mut reader: R) -> io::Result<Chunk> {
        ChunkHeader::decode(&mut reader)?.read(&mut reader)
    }
}

/// From this length on a chunk can be read while it decompresses (Roblox editor).
const LARGE: u32 = 1 << 20;

impl ChunkHeader {
    pub fn is_large(&self) -> bool {
        self.len >= LARGE
    }

    /// The bytes of the chunk's data in the file.
    fn stored(&self) -> u32 {
        if self.compressed_len == 0 { self.len } else { self.compressed_len }
    }

    /// Reads and decodes the chunk of this header.
    pub fn read(self, reader: &mut impl Read) -> io::Result<Chunk> {
        let stored = reader.read_bytes(self.stored() as usize)?;

        let data = if self.compressed_len == 0 {
            log::trace!("No compression");
            stored
        } else if stored.starts_with(ZSTD_MAGIC_NUMBER) {
            log::trace!("ZSTD compression");
            let mut decoder = zstd::stream::read::Decoder::new(&stored[..])?;
            let data = decoder.read_bytes(self.len as usize)?;
            let mut extra = [0u8; 1];
            if decoder.read(&mut extra)? != 0 {
                return Err(malformed("a chunk's length is wrong"));
            }
            data
        } else {
            log::trace!("LZ4 compression");
            self.lz4(&stored)?
        };

        if data.len() != self.len as usize {
            return Err(malformed("a chunk's length is wrong"));
        }

        Ok(Chunk {
            name: self.name,
            data,
        })
    }

    fn lz4(&self, stored: &[u8]) -> io::Result<Vec<u8>> {
        // (LZ4 makes at most 255 bytes from one. A damaged length
        // beyond that would be gigabytes, made before decompressing.)
        if self.len as usize / 255 > stored.len() {
            return Err(malformed("a chunk's length is not possible"));
        }
        lz4_flex::block::decompress(stored, self.len as usize).map_err(io::Error::other)
    }

    /// Goes past the chunk of this header.
    pub fn skip(&self, reader: &mut impl Read) -> io::Result<()> {
        past(&mut reader.take(self.stored() as u64))
    }

    /// Lets `decode` read the chunk of this header out of the file. LZ4 blocks
    /// refer to all that came before, so those are decompressed first.
    pub fn stream<E: From<io::Error>>(
        &self,
        reader: &mut impl Read,
        decode: impl FnOnce(&mut dyn Read) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut stored = reader.take(self.stored() as u64);
        if self.compressed_len == 0 {
            decode(&mut stored)?;
            return Ok(past(&mut stored)?);
        }
        let magic = stored.by_ref().take(4).read_bytes(4.min(self.compressed_len as usize))?;
        if magic != ZSTD_MAGIC_NUMBER {
            let mut whole = magic;
            stored.read_to_end(&mut whole)?;
            if whole.len() != self.compressed_len as usize {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            let data = self.lz4(&whole)?;
            drop(whole);
            if data.len() != self.len as usize {
                return Err(malformed("a chunk's length is wrong").into());
            }
            return decode(&mut &data[..]);
        }
        let decoder = zstd::stream::read::Decoder::new((&magic[..]).chain(&mut stored))?;
        // (one byte more than there may be, to see that there is none)
        let mut data = io::BufReader::with_capacity(1 << 16, decoder.take(self.len as u64 + 1));
        decode(&mut data)?;
        io::copy(&mut data, &mut io::sink())?;
        if data.get_ref().limit() != 1 {
            return Err(malformed("a chunk's length is wrong").into());
        }
        drop(data);
        Ok(past(&mut stored)?)
    }
}

/// Reads the rest of a part of the file, which must be there.
fn past(rest: &mut io::Take<impl Read>) -> io::Result<()> {
    io::copy(rest, &mut io::sink())?;
    if rest.limit() != 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Holds a chunk that is currently being written.
///
/// This type intended to be written into via io::Write and then dumped into the
/// output stream all at once. It handles compression and chunk header output
/// automatically.
#[must_use]
pub struct ChunkBuilder {
    chunk_name: &'static [u8],
    compression: CompressionType,
    buffer: Vec<u8>,
}

impl ChunkBuilder {
    /// Creates a new `ChunkBuilder` with the given name and compression
    /// setting.
    pub fn new(chunk_name: &'static [u8], compression: CompressionType) -> Self {
        ChunkBuilder {
            chunk_name,
            compression,
            buffer: Vec::new(),
        }
    }

    /// Reserve bytes and use a closure to initialize them.
    pub fn initialize_bytes_with(&mut self, len: usize, initialize_bytes: impl FnOnce(&mut [u8])) {
        let current_len = self.buffer.len();
        self.buffer.extend(core::iter::repeat_n(0, len));
        initialize_bytes(&mut self.buffer[current_len..]);
    }

    /// Consume the chunk and write it to the given writer.
    pub fn dump<W: Write>(self, mut writer: W) -> io::Result<()> {
        writer.write_all(self.chunk_name)?;

        match self.compression {
            CompressionType::Lz4 => {
                let compressed = lz4_flex::block::compress(&self.buffer);

                writer.write_le_u32(compressed.len() as u32)?;
                writer.write_le_u32(self.buffer.len() as u32)?;
                writer.write_le_u32(0)?;

                writer.write_all(&compressed)?;
            }
            CompressionType::None => {
                writer.write_le_u32(0)?;
                writer.write_le_u32(self.buffer.len() as u32)?;
                writer.write_le_u32(0)?;

                writer.write_all(&self.buffer)?;
            }
            CompressionType::Zstd => {
                let compressed = zstd::bulk::compress(&self.buffer, 0)?;

                writer.write_le_u32(compressed.len() as u32)?;
                writer.write_le_u32(self.buffer.len() as u32)?;
                writer.write_le_u32(0)?;

                // ZSTD includes the magic number when compressing so we don't
                // have to write it manually
                writer.write_all(&compressed)?;
            }
        }

        Ok(())
    }
}

impl Write for ChunkBuilder {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct ChunkHeader {
    /// 4-byte short name for the chunk, like "INST" or "PRNT"
    pub name: [u8; 4],

    /// The length of the chunk's compressed data. For uncompressed chunks, this
    /// is always zero.
    compressed_len: u32,

    /// The length that the chunk's data will have when decompressed. For
    /// uncompressed chunks, this is their length as-is.
    len: u32,

    /// Always zero.
    reserved: u32,
}

impl fmt::Display for ChunkHeader {
    fn fmt(&self, output: &mut fmt::Formatter) -> fmt::Result {
        let name = if let Ok(name) = str::from_utf8(&self.name) {
            name.to_owned()
        } else {
            format!("{:?}", self.name)
        };

        write!(
            output,
            "Chunk \"{}\" (compressed: {}, len: {}, reserved: {})",
            name, self.compressed_len, self.len, self.reserved
        )
    }
}

fn malformed(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("Malformed file: {why}"))
}

impl ChunkHeader {
    pub fn decode(source: &mut impl Read) -> io::Result<ChunkHeader> {
        let mut name = [0; 4];
        source.read_exact(&mut name)?;

        let compressed_len = source.read_le_u32()?;
        let len = source.read_le_u32()?;
        let reserved = source.read_le_u32()?;

        if reserved != 0 {
            return Err(malformed("a chunk's reserved space is not zero"));
        }

        let header = ChunkHeader {
            name,
            compressed_len,
            len,
            reserved,
        };
        log::trace!("{header}");
        Ok(header)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk read while it decompresses is the chunk read whole, the next one
    /// follows it, and a damaged one is an error.
    #[test]
    fn a_large_chunk_is_read_as_it_decompresses() {
        let data: Vec<u8> = (0..3_000_000u32).flat_map(|i| (i.wrapping_mul(2_654_435_761) >> 20).to_le_bytes()).collect();
        for compression in [CompressionType::None, CompressionType::Lz4, CompressionType::Zstd] {
            let mut file = Vec::new();
            for data in [&data[..], b"next"] {
                let mut chunk = ChunkBuilder::new(b"PROP", compression);
                chunk.write_all(data).unwrap();
                chunk.dump(&mut file).unwrap();
            }
            let read = |mut file: &[u8], count: usize| -> io::Result<(Vec<u8>, Vec<u8>)> {
                let mut seen = vec![0; count];
                let header = ChunkHeader::decode(&mut file)?;
                assert!(header.is_large());
                header.stream(&mut file, |chunk| chunk.read_exact(&mut seen))?;
                Ok((seen, Chunk::decode(&mut file)?.data))
            };
            // (what is left of a chunk is passed over)
            for count in [data.len(), 5] {
                assert!(read(&file, count).unwrap() == (data[..count].to_vec(), b"next".to_vec()));
            }
            assert!(read(&file, data.len() + 1).is_err());
            assert!(read(&file[..file.len() / 2], data.len()).is_err());
            for length in [-1i32, 1] {
                let mut wrong = file.clone();
                wrong[8..12].copy_from_slice(&(data.len() as i32 + length).to_le_bytes());
                assert!(read(&wrong, 5).is_err());
            }
        }
    }
}
