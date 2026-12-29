mod error;
mod header;
mod state;

use std::{io::Read, str};

use ahash::HashMap;

use rbx_dom_weak::{types::Ref, WeakDom};
use rbx_reflection::ReflectionDatabase;

use self::state::DeserializerState;
use crate::chunk::ChunkHeader;

#[cfg(any(test, feature = "unstable_text_format"))]
pub(crate) use self::header::FileHeader;

pub use self::error::Error;
pub(crate) use self::error::InnerError;

/// A configurable deserializer for Roblox binary models and places.
///
/// ## Example
/// ```no_run
/// use std::fs::File;
/// use std::io::BufReader;
///
/// use rbx_binary::Deserializer;
///
/// let input = BufReader::new(File::open("File.rbxm")?);
///
/// let deserializer = Deserializer::new();
/// let dom = deserializer.deserialize(input)?;
///
/// // rbx_binary always returns a DOM with a DataModel at the top level.
/// // To get to the instances from our file, we need to go one level deeper.
///
/// println!("Root instances in file:");
/// for &referent in dom.root().children() {
///     let instance = dom.get_by_ref(referent).unwrap();
///     println!("- {}", instance.name);
/// }
///
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// ## Configuration
///
/// A custom [`ReflectionDatabase`][ReflectionDatabase] can be specified via
/// [`reflection_database`][reflection_database].
///
/// [ReflectionDatabase]: rbx_reflection::ReflectionDatabase
/// [reflection_database]: Deserializer#method.reflection_database
pub struct Deserializer<'db> {
    database: &'db ReflectionDatabase<'db>,
}

impl<'db> Deserializer<'db> {
    /// Create a new `Deserializer` with the default settings.
    pub fn new() -> Self {
        Self {
            database: rbx_reflection_database::get().unwrap(),
        }
    }

    /// Sets what reflection database for the deserializer to use.
    #[inline]
    pub fn reflection_database(self, database: &'db ReflectionDatabase<'db>) -> Self {
        Self { database }
    }

    /// Deserialize a Roblox binary model or place from the given stream using
    /// this deserializer.
    pub fn deserialize<R: Read>(&self, reader: R) -> Result<WeakDom, Error> {
        Ok(self.deserialize_with_metadata(reader)?.0)
    }

    /// `deserialize`, with the file's `META` entries.
    pub fn deserialize_with_metadata<R: Read>(
        &self,
        reader: R,
    ) -> Result<(WeakDom, HashMap<String, String>), Error> {
        self.deserialize_through(reader, &mut |_, _, text| text)
    }

    /// `deserialize_with_metadata` where every string property goes through `text`
    /// as it is read, with its instance and its name in the file, so that large ones
    /// need not all be in memory at once.
    pub fn deserialize_through<R: Read>(
        &self,
        mut reader: R,
        text: &mut dyn FnMut(Ref, &str, String) -> String,
    ) -> Result<(WeakDom, HashMap<String, String>), Error> {
        profiling::scope!("rbx_binary::deserialize");

        let mut deserializer = DeserializerState::new(self, &mut reader)?;

        loop {
            let header = ChunkHeader::decode(&mut reader).map_err(InnerError::from)?;
            // (Roblox editor: a property's values are read out of a large chunk
            // while it decompresses. All of a place's scripts are one chunk, and
            // it would be in memory packed, whole and as their values at once.)
            if &header.name == b"PROP" && header.is_large() {
                header.stream(&mut reader, |chunk| deserializer.decode_prop_chunk(chunk, text))?;
                continue;
            }
            // (Roblox's signature of a published file: nothing to read, and as
            // large as it says.)
            if matches!(&header.name, b"HASH" | b"SIGN") {
                header.skip(&mut reader).map_err(InnerError::from)?;
                continue;
            }
            let chunk = header.read(&mut reader).map_err(InnerError::from)?;

            match &chunk.name {
                b"META" => deserializer.decode_meta_chunk(&chunk.data)?,
                b"SSTR" => deserializer.decode_sstr_chunk(&chunk.data)?,
                b"INST" => deserializer.decode_inst_chunk(&chunk.data)?,
                b"PROP" => deserializer.decode_prop_chunk(&chunk.data[..], text)?,
                b"PRNT" => deserializer.decode_prnt_chunk(&chunk.data)?,
                b"END\0" => {
                    deserializer.decode_end_chunk(&chunk.data)?;
                    break;
                }
                _ => match str::from_utf8(&chunk.name) {
                    Ok(name) => log::info!("Unknown binary chunk name {name}"),
                    Err(_) => log::info!("Unknown binary chunk name {:?}", chunk.name),
                },
            }
        }

        let metadata = std::mem::take(&mut deserializer.metadata);
        Ok((deserializer.finish(), metadata))
    }
}

impl Default for Deserializer<'_> {
    fn default() -> Self {
        Self::new()
    }
}
