//! Models, pictures and sounds carried inside a place file, so one `.rbxl`
//! opens complete without uploading anything (schema `nexa.roblox.embedded.v1`).
//!
//! The store is ordinary Roblox instances that Studio loads and saves as is:
//! - `ServerStorage.NexaAssets` (Folder) holds meshes and images,
//!   `ReplicatedStorage.NexaSounds` (Folder) holds sounds. Both carry the
//!   attribute `Schema = "nexa.roblox.embedded.v1"`; `NexaAssets` also
//!   `TextureTier`, the size a server builds textures at (default 1024).
//! - One ModuleScript per asset, named by its decimal id: the place keeps
//!   referring to `rbxassetid://<id>`, or to [`address`], which Studio can
//!   read from its content folder as well. Its Source is
//!   `return {"<base64>","<base64>",...}`; the pieces (at most 1,000,000
//!   characters each) form one base64 string of a zstd frame holding the
//!   payload. Attributes: `Kind` (mesh, image, sound), `Format`, `Bytes`
//!   (payload length), `Sha256` (of the source file), and for images
//!   `Width`, `Height`, `Role` (color, ground, normal, gray, ui), `Priority`,
//!   `MaxSize`.
//! - Formats: `mesh` (FileMesh bytes as uploaded), `rgba8` (row-major,
//!   top-left origin, straight alpha), `bc1`, `bc3`, `bc4`, `bc5` (see
//!   `block`), `png`, `jpeg`, `wav`, `ogg`, `mp3` (the file as is).
//! - Images also keep smaller copies as child ModuleScripts named `1`, `2`,
//!   ... (same layout), so a phone in Roblox never reads 4K data. Beside a
//!   `png` or `jpeg`, which Roblox's scripts cannot decode, the copies are in
//!   the other formats and the first may have the image's own size.
//!
//! Roblox cannot read the store by itself: `ServerScriptService.NexaAssetLoader`
//! and `StarterPlayerScripts.NexaAssetClient` (attribute
//! `NexaEmbeddedLoader = true`) rebuild the assets at Play with EditableMesh,
//! EditableImage and `AssetService:CreateDataModelContentAsync`. This engine
//! resolves the store natively when a place loads ([`install`]) and then
//! never runs those two scripts.

pub mod address;
pub mod block;
pub(crate) mod geometry;
pub use geometry::load_geometry_operand;
pub mod surround;
mod wet;
pub use wet::preview_wet_covers;
#[cfg(not(target_arch = "wasm32"))]
pub mod pack;

use block::Block;

use rbx_dom_weak::{
    types::{Ref, Variant},
    Instance, WeakDom,
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// Value of the stores' `Schema` attribute.
pub const SCHEMA: &str = "nexa.roblox.embedded.v1";
/// The meshes and images folder, under ServerStorage.
pub const STORE: &str = "NexaAssets";
/// The sounds folder, under ReplicatedStorage.
pub const SOUND_STORE: &str = "NexaSounds";
/// Attribute marking the loader scripts this engine skips.
pub const LOADER_ATTRIBUTE: &str = "NexaEmbeddedLoader";
/// Largest payload one asset may expand to: the packer's largest source file,
/// so it only stops a forged Bytes attribute. Ours.
const MAX_PAYLOAD: usize = 256 * 1024 * 1024;

static RESOLVED: AtomicBool = AtomicBool::new(false);
static INSTALL_OFF: AtomicBool = AtomicBool::new(false);
static NEVER_SAVED: AtomicBool = AtomicBool::new(false);

/// Stops [`install`] for this process (a packer reads the store, it does
/// not play it).
pub fn disable_install() {
    INSTALL_OFF.store(true, Ordering::Relaxed);
}

/// This process only plays places and saves none ([`install`]).
pub fn never_saved() {
    NEVER_SAVED.store(true, Ordering::Relaxed);
}

/// Whether a loaded place's store was resolved natively, so its loader
/// scripts must not run here.
pub fn resolved() -> bool {
    RESOLVED.load(Ordering::Relaxed)
}

/// Whether `inst` is one of the store's loader scripts.
pub fn is_loader(inst: &Instance) -> bool {
    matches!(attribute(inst, LOADER_ATTRIBUTE), Some(Variant::Bool(true)))
}

fn attribute<'a>(inst: &'a Instance, name: &str) -> Option<&'a Variant> {
    match inst.properties.get(&"Attributes".into())? {
        Variant::Attributes(a) => a.get(name),
        _ => None,
    }
}

fn number(inst: &Instance, name: &str) -> Option<f64> {
    match attribute(inst, name)? {
        Variant::Float64(v) => Some(*v),
        Variant::Float32(v) => Some(*v as f64),
        Variant::Int32(v) => Some(*v as f64),
        Variant::Int64(v) => Some(*v as f64),
        _ => None,
    }
}

/// A string attribute. Attribute strings come back from a binary file as
/// BinaryString, and as String when the instance was built in memory.
fn text<'a>(inst: &'a Instance, name: &str) -> Option<&'a str> {
    match attribute(inst, name)? {
        Variant::String(s) => Some(s.as_str()),
        Variant::BinaryString(b) => std::str::from_utf8(b.as_ref()).ok(),
        _ => None,
    }
}

fn store_folder(folder: &Instance) -> bool {
    folder.class == "Folder" && text(folder, "Schema") == Some(SCHEMA)
}

/// The store folders of a place or model: Folders with the schema attribute
/// directly under a top-level instance (a service in a place).
pub fn stores(dom: &WeakDom) -> Vec<Ref> {
    let mut found = Vec::new();
    for &top in dom.root().children() {
        let Some(top) = dom.get_by_ref(top) else { continue };
        for &child in top.children() {
            if let Some(folder) = dom.get_by_ref(child) {
                if store_folder(folder) {
                    found.push(child);
                }
            }
        }
    }
    found
}

/// One stored asset as written in the place.
pub struct Entry<'a> {
    /// The asset id the place refers to.
    pub id: u64,
    /// `mesh`, `image` or `sound`.
    pub kind: &'a str,
    /// The payload format.
    pub format: &'a str,
    /// The module holding it.
    pub module: &'a Instance,
}

/// Every asset in the place's stores.
pub fn entries(dom: &WeakDom) -> Vec<Entry<'_>> {
    let mut out = Vec::new();
    for store in stores(dom) {
        let Some(store) = dom.get_by_ref(store) else { continue };
        for &child in store.children() {
            out.extend(dom.get_by_ref(child).and_then(entry));
        }
    }
    out
}

fn entry(module: &Instance) -> Option<Entry<'_>> {
    let id = module.name.parse().ok().filter(|_| module.class == "ModuleScript")?;
    Some(Entry { id, kind: text(module, "Kind")?, format: text(module, "Format")?, module })
}

/// A stored asset or one of its encoded lower-resolution copies. These
/// ModuleScripts carry data for Studio's loader, not gameplay bytecode.
pub fn is_asset_module(dom: &WeakDom, module: &Instance) -> bool {
    if module.class != "ModuleScript" {
        return false;
    }
    let Some(parent) = dom.get_by_ref(module.parent()) else { return false };
    let asset = if parent.class == "ModuleScript" && text(module, "Format").is_some() { parent } else { module };
    let Some(folder) = dom.get_by_ref(asset.parent()) else { return false };
    store_folder(folder)
        && dom.get_by_ref(folder.parent()).is_some_and(|top| top.parent() == dom.root_ref())
        && entry(asset).is_some()
}

/// A lower-resolution copy, by what it says itself.
fn is_copy(dom: &WeakDom, module: Ref) -> bool {
    dom.get_by_ref(module).is_some_and(|copy| copy.class == "ModuleScript" && text(copy, "Format").is_some())
}

/// The ids the place carries itself.
pub fn stored_ids(dom: &WeakDom) -> Vec<u64> {
    entries(dom).into_iter().map(|e| e.id).collect()
}

/// Whether the place holds an asset in a form that only a later player reads.
pub fn needs_newer(dom: &WeakDom) -> bool {
    const READ: [&str; 12] = ["mesh", "rgba8", "bc1", "bc3", "bc4", "bc5", "png", "jpeg", "webp", "wav", "ogg", "mp3"];
    entries(dom).iter().any(|entry| !READ.contains(&entry.format))
}

/// Resolves every stored asset into the asset store, as if it had been
/// downloaded, and marks the loader scripts as unnecessary. Returns how
/// many assets were installed. `NEXA_EMBEDDED_ASSETS=loader` leaves the
/// store to the Luau loader, to test it in this engine.
///
/// The website's player and a film never save their place, so there the text of an
/// asset goes as soon as its bytes are out: the text of all of them is a third larger
/// than the packed bytes, Play holds it once more for each side, and a page's memory
/// never shrinks again. Whatever saves or packs a place keeps the text. Pictures stay
/// packed there and are unpacked for whoever decodes them: a 4096 material is 43 MB of
/// block data, nobody reads it again once it is on the GPU, and the memory that runs
/// the scripts hardly reads any.
pub fn install(dom: &mut WeakDom) -> usize {
    install_and(dom, played(), &mut Aside::default())
}

/// [`install`] in a place whose largest texts were put `aside` while it was read.
pub fn install_from(dom: &mut WeakDom, mut aside: Aside) -> Result<(), String> {
    install_and(dom, played(), &mut aside);
    let left: Vec<Ref> = aside.0.keys().copied().collect();
    left.into_iter().try_for_each(|script| aside.put_back(dom, script))
}

/// The texts of a place's largest scripts, kept outside this memory from when they
/// are read until they are needed. Nearly all of them are stored assets, whose text
/// goes in [`install`]: together they made the memory as large as the whole place.
#[derive(Default)]
pub struct Aside(HashMap<Ref, crate::studio_vfs::Shelved>);

impl Aside {
    /// Takes the text a script was just read with, if it is worth it and there is a
    /// place for it (`studio_vfs::keep_packed_on`); gives back what the script keeps.
    pub fn keep(&mut self, script: Ref, property: &str, text: String) -> String {
        if property != "Source" || text.len() < WORTH_PACKING {
            return text;
        }
        match crate::studio_vfs::shelve(text.into_bytes()) {
            Ok(shelved) => {
                self.0.insert(script, shelved);
                String::new()
            }
            // (they are the bytes of a String)
            Err(bytes) => String::from_utf8(bytes).unwrap_or_default(),
        }
    }

    fn put_back(&mut self, dom: &mut WeakDom, script: Ref) -> Result<(), String> {
        let Some(shelved) = self.0.remove(&script) else { return Ok(()) };
        let text = String::from_utf8(shelved()?).map_err(|e| e.to_string())?;
        if let Some(script) = dom.get_by_ref_mut(script) {
            script.properties.insert("Source".into(), Variant::String(text));
        }
        Ok(())
    }
}

fn played() -> bool {
    let played = cfg!(target_arch = "wasm32") && crate::offline::enabled();
    played || NEVER_SAVED.load(Ordering::Relaxed)
}

fn install_and(dom: &mut WeakDom, drop_text: bool, aside: &mut Aside) -> usize {
    if INSTALL_OFF.load(Ordering::Relaxed) || std::env::var("NEXA_EMBEDDED_ASSETS").is_ok_and(|v| v == "loader") {
        return 0;
    }
    surround::restore(dom);
    let modules: Vec<Ref> = entries(dom).iter().map(|entry| entry.module.referent()).collect();
    let mut count = 0;
    for module in modules {
        let here = aside.put_back(dom, module);
        let Some(entry) = dom.get_by_ref(module).and_then(entry) else { continue };
        let stored = here.and_then(|()| Packed::of(&entry)).and_then(|packed| {
            if drop_text && !matches!(packed.shape, Shape::File) && packed.len >= WORTH_PACKING {
                let Packed { frame, len, shape } = packed;
                let mut head = shape.bytes(Vec::new());
                // (without its pixels a TGA is known by its signature at the end)
                head.extend_from_slice(b"TRUEVISION-XFILE.\0");
                crate::studio_vfs::insert_packed_rbx_asset(entry.id, frame, head, move |frame| Ok(shape.bytes(unpack(frame, len)?)));
            } else {
                crate::studio_vfs::insert_rbx_asset(entry.id, Arc::new(packed.bytes()?));
            }
            Ok(())
        });
        let installed = stored.is_ok();
        match stored {
            Ok(()) => {
                if let Some(sha256) = text(entry.module, "Sha256") {
                    address::register(entry.id, sha256, entry.kind == "sound");
                }
                count += 1;
            }
            Err(e) => eprintln!("embedded asset {}: {e}", entry.id),
        }
        if installed && drop_text {
            // (its lower-resolution copies are for Studio's loader)
            let mut texts = dom.get_by_ref(module).map(|module| module.children().to_vec()).unwrap_or_default();
            texts.retain(|&copy| is_copy(dom, copy));
            texts.push(module);
            for text in texts {
                aside.0.remove(&text);
                if let Some(text) = dom.get_by_ref_mut(text) {
                    text.properties.insert("Source".into(), Variant::String(String::new()));
                }
            }
        }
    }
    if count > 0 {
        RESOLVED.store(true, Ordering::Relaxed);
    }
    count
}

/// The bytes this engine's asset store expects for an entry: meshes, sounds and
/// picture files as is, block formats inside a DDS header, RGBA as a TGA.
pub fn asset_bytes(entry: &Entry) -> Result<Vec<u8>, String> {
    Packed::of(entry)?.bytes()
}

/// What a payload is made into once it is unpacked.
enum Shape {
    File,
    Blocks(Block, u32, u32),
    Rgba(u32, u32),
}

/// An entry's bytes as the place stores them.
struct Packed {
    frame: Vec<u8>,
    /// The length of the payload in `frame`.
    len: usize,
    shape: Shape,
}

/// Smaller ones, such as icons, stay as they are: many are read again and again.
const WORTH_PACKING: usize = 256 << 10;

impl Packed {
    /// Checks everything that does not need the payload itself.
    fn of(entry: &Entry) -> Result<Self, String> {
        let (frame, len) = frame(entry.module)?;
        let size = || -> Result<(u32, u32), String> {
            let w = number(entry.module, "Width").ok_or("missing Width")?;
            let h = number(entry.module, "Height").ok_or("missing Height")?;
            if !(1.0..=16384.0).contains(&w) || !(1.0..=16384.0).contains(&h) {
                return Err(format!("bad size {w}x{h}"));
            }
            Ok((w as u32, h as u32))
        };
        let block = |format: Block| -> Result<Shape, String> {
            let (w, h) = size()?;
            if len != format.size(w, h) {
                return Err(format!("{len} bytes for a {w}x{h} {format:?} image"));
            }
            Ok(Shape::Blocks(format, w, h))
        };
        let shape = match entry.format {
            "mesh" | "wav" | "ogg" | "mp3" | "png" | "jpeg" | "webp" => Shape::File,
            "bc1" => block(Block::Bc1)?,
            "bc3" => block(Block::Bc3)?,
            "bc4" => block(Block::Bc4)?,
            "bc5" => block(Block::Bc5)?,
            "rgba8" => {
                let (w, h) = size()?;
                if len != w as usize * h as usize * 4 {
                    return Err(format!("{len} bytes for a {w}x{h} RGBA image"));
                }
                Shape::Rgba(w, h)
            }
            other => return Err(format!("unknown format {other}")),
        };
        Ok(Packed { frame, len, shape })
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        Ok(self.shape.bytes(unpack(&self.frame, self.len)?))
    }
}

impl Shape {
    fn bytes(&self, payload: Vec<u8>) -> Vec<u8> {
        match *self {
            Shape::File => payload,
            Shape::Blocks(format, w, h) => block::dds(format, w, h, &payload),
            Shape::Rgba(w, h) => tga(w, h, &payload),
        }
    }
}

/// Decodes a module's payload.
pub fn payload(module: &Instance) -> Result<Vec<u8>, String> {
    let (frame, len) = frame(module)?;
    unpack(&frame, len)
}

fn unpack(frame: &[u8], len: usize) -> Result<Vec<u8>, String> {
    let bytes = zstd::bulk::decompress(frame, len).map_err(|e| e.to_string())?;
    if bytes.len() != len {
        return Err(format!("{} bytes, expected {len}", bytes.len()));
    }
    Ok(bytes)
}

/// A module's payload as it is packed, and the length it unpacks to.
fn frame(module: &Instance) -> Result<(Vec<u8>, usize), String> {
    let Some(Variant::String(source)) = module.properties.get(&"Source".into()) else {
        return Err("no Source".into());
    };
    let expected = number(module, "Bytes").ok_or("missing Bytes")?;
    if !(0.0..=MAX_PAYLOAD as f64).contains(&expected) {
        return Err(format!("payload of {expected} bytes is too large"));
    }
    let mut pieces = Vec::new();
    let body = source.trim();
    let body = body
        .strip_prefix("return")
        .map(str::trim_start)
        .and_then(|s| s.strip_prefix('{'))
        .and_then(|s| s.trim_end().strip_suffix('}'))
        .ok_or("Source is not a list of strings")?;
    for piece in body.split(',') {
        let piece = piece.trim();
        if piece.is_empty() {
            continue;
        }
        let inner = piece
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or("Source is not a list of strings")?;
        pieces.push(inner);
    }
    let frame = match pieces[..] {
        [one] => base64_decode(one.as_bytes())?,
        _ => base64_decode(pieces.concat().as_bytes())?,
    };
    Ok((frame, expected as usize))
}

/// An uncompressed 32-bit TGA with a top-left origin.
fn tga(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(18 + rgba.len());
    out.extend_from_slice(&[0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    out.extend_from_slice(&(width as u16).to_le_bytes());
    out.extend_from_slice(&(height as u16).to_le_bytes());
    out.extend_from_slice(&[32, 0x28]);
    for px in rgba.chunks_exact(4) {
        out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    out
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard padded base64.
pub fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(text: &[u8]) -> Result<Vec<u8>, String> {
    let mut table = [255u8; 256];
    for (i, &c) in ALPHABET.iter().enumerate() {
        table[c as usize] = i as u8;
    }
    if text.len() % 4 != 0 {
        return Err("base64 length is not a multiple of 4".into());
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    for (i, quad) in text.chunks_exact(4).enumerate() {
        let last = i == text.len() / 4 - 1;
        let pad = quad.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return Err("misplaced base64 padding".into());
        }
        let mut n = 0u32;
        for &c in &quad[..4 - pad] {
            let v = table[c as usize];
            if v == 255 {
                return Err("invalid base64 character".into());
            }
            n = n << 6 | v as u32;
        }
        n <<= 6 * pad as u32;
        out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 37 + 11) as u8).collect();
            let text = base64_encode(&bytes);
            assert_eq!(base64_decode(text.as_bytes()).unwrap(), bytes);
        }
        assert_eq!(base64_encode(b"Man"), "TWFu");
        assert_eq!(base64_encode(b"Ma"), "TWE=");
        assert!(base64_decode(b"TW=u").is_err());
        assert!(base64_decode(b"TWE").is_err());
    }

    /// A store as Studio saves it: binary attributes come back as
    /// BinaryString, and the reader must still find and expand every asset.
    #[test]
    fn store_survives_a_binary_round_trip() {
        use rbx_dom_weak::{types::Attributes, InstanceBuilder};
        let mesh = b"version 2.00\nstored as it is".to_vec();
        let frame = zstd::bulk::compress(&mesh, 3).unwrap();
        let encoded = base64_encode(&frame);
        let (left, right) = encoded.split_at(8);
        let mut attrs = Attributes::new();
        attrs.insert("Kind".into(), Variant::String("mesh".into()));
        attrs.insert("Format".into(), Variant::String("mesh".into()));
        attrs.insert("Bytes".into(), Variant::Float64(mesh.len() as f64));
        let mut schema = Attributes::new();
        schema.insert("Schema".into(), Variant::String(SCHEMA.into()));

        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let storage = dom.insert(dom.root_ref(), InstanceBuilder::new("ServerStorage"));
        let store = dom.insert(
            storage,
            InstanceBuilder::new("Folder").with_name(STORE).with_property("Attributes", schema),
        );
        dom.insert(
            store,
            InstanceBuilder::new("ModuleScript")
                .with_name("8812345678901234")
                .with_property("Source", Variant::String(format!("return {{\"{left}\",\"{right}\"}}")))
                .with_property("Attributes", attrs),
        );
        let mut marker = Attributes::new();
        marker.insert(LOADER_ATTRIBUTE.into(), Variant::Bool(true));
        dom.insert(
            storage,
            InstanceBuilder::new("Script").with_name("NexaAssetLoader").with_property("Attributes", marker),
        );

        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let loaded = crate::doc::Document::decode(&bytes).unwrap();
        let found = entries(&loaded);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, 8812345678901234);
        assert!(!needs_newer(&loaded));
        let mut later = loaded.clone();
        let module = found[0].module.referent();
        assert!(is_asset_module(&loaded, found[0].module));
        let mut lower = Attributes::new();
        lower.insert("Format".into(), Variant::String("bc1".into()));
        let mut copies = loaded.clone();
        let child = copies.insert(module, InstanceBuilder::new("ModuleScript").with_property("Attributes", lower));
        let code = copies.insert(module, InstanceBuilder::new("ModuleScript"));
        assert!(is_asset_module(&copies, copies.get_by_ref(child).unwrap()));
        assert!(!is_asset_module(&copies, copies.get_by_ref(code).unwrap()));
        if let Some(Variant::Attributes(a)) = later.get_by_ref_mut(module).unwrap().properties.get_mut(&"Attributes".into()) {
            a.insert("Format".into(), Variant::String("webp".into()));
        }
        assert!(!needs_newer(&later));
        assert_eq!(asset_bytes(&entries(&later)[0]).unwrap(), mesh);
        if let Some(Variant::Attributes(a)) = later.get_by_ref_mut(module).unwrap().properties.get_mut(&"Attributes".into()) {
            a.insert("Format".into(), Variant::String("later".into()));
        }
        assert!(needs_newer(&later));
        assert_eq!(asset_bytes(&found[0]).unwrap(), mesh);
        assert_eq!(stored_ids(&loaded).len(), 1);
        assert_eq!(loaded.descendants().filter(|i| is_loader(i)).count(), 1);

        // What a player without a Save keeps: the asset and what describes it, not
        // its text. One that can't be read keeps its text.
        let mut played = loaded;
        let damaged = InstanceBuilder::new("ModuleScript")
            .with_name("8812345678901235")
            .with_property("Source", Variant::String("return {\"####\"}".into()))
            .with_property("Attributes", entries(&played)[0].module.properties[&"Attributes".into()].clone());
        let store = stores(&played)[0];
        played.insert(store, damaged);
        let text = |dom: &WeakDom| -> Vec<bool> {
            entries(dom).iter().map(|e| matches!(e.module.properties.get(&"Source".into()), Some(Variant::String(s)) if !s.is_empty())).collect()
        };
        assert_eq!(install_and(&mut played, false, &mut Aside::default()), 1);
        assert_eq!(text(&played), [true, true]);
        assert_eq!(install_and(&mut played, true, &mut Aside::default()), 1);
        assert_eq!(text(&played), [false, true]);
        assert_eq!(stored_ids(&played), [8812345678901234, 8812345678901235]);
        assert_eq!(*crate::studio_vfs::cached_rbx_asset(8812345678901234).unwrap(), mesh);

        // A picture stays packed there, and what was put aside while the place was read
        // is found: a stored asset's text by its asset, any other by its script.
        let picture: Vec<u8> = (0..WORTH_PACKING).map(|i| i as u8).collect();
        let mut attrs = Attributes::new();
        attrs.insert("Kind".into(), Variant::String("image".into()));
        attrs.insert("Format".into(), Variant::String("rgba8".into()));
        attrs.insert("Width".into(), Variant::Float64(256.0));
        attrs.insert("Height".into(), Variant::Float64(256.0));
        attrs.insert("Bytes".into(), Variant::Float64(picture.len() as f64));
        let module = InstanceBuilder::new("ModuleScript").with_name("8812345678901236").with_property("Attributes", attrs);
        let module = played.insert(store, module);
        let code = played.insert(store, InstanceBuilder::new("ModuleScript").with_name("Code"));
        let packed = base64_encode(&zstd::bulk::compress(&picture, 3).unwrap());
        let source = format!("return {{\"{packed}\"}}").into_bytes();
        let mut aside = Aside::default();
        aside.0.insert(module, Box::new(move || Ok(source.clone())));
        aside.0.insert(code, Box::new(|| Ok(b"return 1".to_vec())));
        NEVER_SAVED.store(true, Ordering::Relaxed);
        install_from(&mut played, aside).unwrap();
        NEVER_SAVED.store(false, Ordering::Relaxed);
        let head = crate::studio_vfs::rbx_asset_head(8812345678901236).unwrap();
        assert_eq!(crate::texture::size(&head), Some((256, 256)));
        assert_eq!(*crate::studio_vfs::cached_rbx_asset(8812345678901236).unwrap(), tga(256, 256, &picture));
        let code = &played.get_by_ref(code).unwrap().properties[&"Source".into()];
        assert!(matches!(code, Variant::String(text) if text == "return 1"));
    }

    #[test]
    fn tga_decodes_with_top_left_origin() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 255, 10, 20, 30, 40];
        let img = crate::texture::decode(&tga(2, 2, &rgba)).unwrap();
        assert_eq!(img.pixels, rgba);
    }
}
