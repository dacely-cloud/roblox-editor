//! Module sources kept in a file while a place is packed, so a pack holds a
//! few assets at a time whatever the game's size. Each packed module keeps a
//! short marker as its Source; [`write_place`] puts the text back while it
//! writes the place file.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The first bytes of a zstd frame; other compressed chunks are LZ4 blocks.
const ZSTD_MAGIC: &[u8; 4] = b"\x28\xb5\x2f\xfd";
/// Name, compressed length, length and a reserved word.
const CHUNK_HEADER: usize = 16;
/// Magic, signature, version, class and instance counts, reserved bytes.
const FILE_HEADER: usize = 32;
/// The binary format's type id of a String property.
const STRING_TYPE: u8 = 0x01;
/// The scripts' text is base64: six bits in eight. Entropy coding takes that
/// quarter off, and higher levels find nothing more in it.
const LEVEL: i32 = 1;

/// Spilled module sources.
pub struct Spill {
    path: PathBuf,
    token: String,
    state: Mutex<State>,
}

struct State {
    file: File,
    /// Offset and length of each spilled source, by marker number.
    entries: Vec<(u64, u64)>,
    end: u64,
}

impl Spill {
    /// A new, empty spill file in `dir`, removed when this is dropped.
    pub fn create(dir: &Path) -> Result<Self, String> {
        let nanos = crate::time::SystemTime::now()
            .duration_since(crate::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let id = format!("{:x}{nanos:x}", std::process::id());
        let path = dir.join(format!(".nexa-pack-{id}.spill"));
        let file = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            path,
            token: format!("nexa-spill-{id}-"),
            state: Mutex::new(State { file, entries: Vec::new(), end: 0 }),
        })
    }

    /// Stores `text` and returns the marker that stands for it.
    pub(super) fn put(&self, text: &str) -> Result<String, String> {
        let mut state = self.state.lock().map_err(|_| "spill lock poisoned")?;
        let offset = state.end;
        state.file.write_all(text.as_bytes()).map_err(|e| format!("{}: {e}", self.path.display()))?;
        state.end += text.len() as u64;
        state.entries.push((offset, text.len() as u64));
        Ok(format!("{}{}", self.token, state.entries.len() - 1))
    }

    /// The marker number `text` stands for, when it is one of ours.
    fn marker(&self, text: &[u8]) -> Option<usize> {
        let digits = text.strip_prefix(self.token.as_bytes())?;
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        let n: usize = std::str::from_utf8(digits).ok()?.parse().ok()?;
        let state = self.state.lock().ok()?;
        (n < state.entries.len()).then_some(n)
    }

    fn len_of(&self, n: usize) -> Result<u64, String> {
        let state = self.state.lock().map_err(|_| "spill lock poisoned")?;
        state.entries.get(n).map(|e| e.1).ok_or_else(|| "unknown spill marker".into())
    }

    /// A single stored asset for measurements that need more than its summary.
    /// Only a marker issued by this pack can address the backing file.
    pub(super) fn source(&self, marker: &str, limit: usize) -> Option<String> {
        let n = self.marker(marker.as_bytes())?;
        let len = usize::try_from(self.len_of(n).ok()?).ok()?;
        if len > limit {
            return None;
        }
        let mut bytes = Vec::with_capacity(len);
        self.copy(n, &mut bytes).ok()?;
        String::from_utf8(bytes).ok()
    }

    fn copy(&self, n: usize, out: &mut impl Write) -> Result<(), String> {
        let mut guard = self.state.lock().map_err(|_| "spill lock poisoned")?;
        let state = &mut *guard;
        let (offset, length) = *state.entries.get(n).ok_or("unknown spill marker")?;
        state.file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let copied = std::io::copy(&mut (&mut state.file).take(length), out).map_err(|e| e.to_string())?;
        state.file.seek(SeekFrom::Start(state.end)).map_err(|e| e.to_string())?;
        if copied != length {
            return Err("the spill file is shorter than written".into());
        }
        Ok(())
    }
}

impl Drop for Spill {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A file that is gone when this is dropped.
struct Scratch {
    path: PathBuf,
    file: File,
}

impl Scratch {
    fn create(path: &Path) -> Result<Self, String> {
        let file = File::options()
            .create_new(true)
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { path: path.to_path_buf(), file })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn word(bytes: &[u8], at: usize) -> Result<usize, String> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| "truncated place".into())
}

fn chunk_data(stored: &[u8], length: usize, compressed: bool) -> Result<Vec<u8>, String> {
    if !compressed {
        return Ok(stored.to_vec());
    }
    if stored.starts_with(ZSTD_MAGIC) {
        zstd::bulk::decompress(stored, length).map_err(|e| e.to_string())
    } else {
        lz4_flex::block::decompress(stored, length).map_err(|e| e.to_string())
    }
}

/// The class id and name an INST chunk declares.
fn class_of(data: &[u8]) -> Result<(usize, Vec<u8>), String> {
    let id = word(data, 0)?;
    let length = word(data, 4)?;
    let name = data.get(8..8 + length).ok_or("truncated INST chunk")?;
    Ok((id, name.to_vec()))
}

/// Writes a ModuleScript Source PROP chunk with every marker replaced by its
/// text, as one zstd frame like the chunks of Studio's own files. The frame is
/// made in a file beside the spill, because the chunk's header needs its length.
fn splice_sources(data: &[u8], spill: &Spill, out: &mut impl Write) -> Result<u64, String> {
    let name_length = word(data, 4)?;
    let start = 8 + name_length + 1;
    let mut strings = Vec::new();
    let mut at = start;
    let mut length = start as u64;
    while at < data.len() {
        let size = word(data, at)?;
        let text = data.get(at + 4..at + 4 + size).ok_or("truncated Source chunk")?;
        let marker = spill.marker(text);
        length += 4 + marker.map_or(Ok(size as u64), |n| spill.len_of(n))?;
        strings.push((at + 4, size, marker));
        at += 4 + size;
    }
    let whole = u32::try_from(length).map_err(|_| "the scripts' Source text is over 4 GiB")?;
    let mut packed = Scratch::create(&spill.path.with_extension("chunk"))?;
    let mut frame = zstd::stream::write::Encoder::new(&mut packed.file, LEVEL).map_err(|e| e.to_string())?;
    frame.set_pledged_src_size(Some(length)).map_err(|e| e.to_string())?;
    frame.write_all(&data[..start]).map_err(|e| e.to_string())?;
    for (offset, size, marker) in strings {
        match marker {
            Some(n) => {
                let real = spill.len_of(n)? as u32;
                frame.write_all(&real.to_le_bytes()).map_err(|e| e.to_string())?;
                spill.copy(n, &mut frame)?;
            }
            None => {
                frame.write_all(&(size as u32).to_le_bytes()).map_err(|e| e.to_string())?;
                frame.write_all(&data[offset..offset + size]).map_err(|e| e.to_string())?;
            }
        }
    }
    frame.finish().map_err(|e| e.to_string())?;
    let stored = packed.file.stream_position().map_err(|e| e.to_string())?;
    let header = u32::try_from(stored).map_err(|_| "the packed Source text is over 4 GiB")?;
    out.write_all(b"PROP").map_err(|e| e.to_string())?;
    for value in [header, whole, 0] {
        out.write_all(&value.to_le_bytes()).map_err(|e| e.to_string())?;
    }
    packed.file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let copied = std::io::copy(&mut packed.file, out).map_err(|e| e.to_string())?;
    if copied != stored {
        return Err("the packed Source text is shorter than written".into());
    }
    Ok(CHUNK_HEADER as u64 + stored)
}

fn write_binary(encoded: &[u8], spill: &Spill, out: &mut impl Write) -> Result<u64, String> {
    let header = encoded.get(..FILE_HEADER).ok_or("truncated place")?;
    out.write_all(header).map_err(|e| e.to_string())?;
    let mut written = FILE_HEADER as u64;
    let mut classes: std::collections::HashMap<usize, Vec<u8>> = std::collections::HashMap::new();
    let mut at = FILE_HEADER;
    while at < encoded.len() {
        let name = encoded.get(at..at + 4).ok_or("truncated chunk")?;
        let compressed = word(encoded, at + 4)?;
        let length = word(encoded, at + 8)?;
        let stored_length = if compressed == 0 { length } else { compressed };
        let end = at + CHUNK_HEADER + stored_length;
        let stored = encoded.get(at + CHUNK_HEADER..end).ok_or("truncated chunk")?;
        let mut copied = true;
        if name == b"INST" {
            let (id, class) = class_of(&chunk_data(stored, length, compressed != 0)?)?;
            classes.insert(id, class);
        } else if name == b"PROP" {
            let data = chunk_data(stored, length, compressed != 0)?;
            let property = data.get(8..8 + word(&data, 4)?).ok_or("truncated PROP chunk")?;
            let ty = data.get(8 + property.len()).copied();
            let class = classes.get(&word(&data, 0)?).map(Vec::as_slice);
            if class == Some(b"ModuleScript".as_slice()) && property == b"Source" && ty == Some(STRING_TYPE) {
                written += splice_sources(&data, spill, out)?;
                copied = false;
            }
        }
        if copied {
            out.write_all(&encoded[at..end]).map_err(|e| e.to_string())?;
            written += (end - at) as u64;
        }
        at = end;
    }
    Ok(written)
}

fn write_xml(encoded: &[u8], spill: &Spill, out: &mut impl Write) -> Result<u64, String> {
    let token = spill.token.as_bytes();
    let mut written = 0u64;
    let mut rest = encoded;
    while let Some(found) = rest.windows(token.len()).position(|w| w == token) {
        let digits = rest[found + token.len()..].iter().take_while(|b| b.is_ascii_digit()).count();
        let end = found + token.len() + digits;
        out.write_all(&rest[..found]).map_err(|e| e.to_string())?;
        written += found as u64;
        match spill.marker(&rest[found..end]) {
            Some(n) => {
                spill.copy(n, out)?;
                written += spill.len_of(n)?;
            }
            None => {
                out.write_all(&rest[found..end]).map_err(|e| e.to_string())?;
                written += (end - found) as u64;
            }
        }
        rest = &rest[end..];
    }
    out.write_all(rest).map_err(|e| e.to_string())?;
    Ok(written + rest.len() as u64)
}

/// Writes `encoded`, a place encoded from a DOM packed with `spill`, with
/// every module's Source text put back. Returns the bytes written.
pub fn write_place(encoded: &[u8], xml: bool, spill: &Spill, out: &mut impl Write) -> Result<u64, String> {
    if xml {
        write_xml(encoded, spill, out)
    } else {
        write_binary(encoded, spill, out)
    }
}
