//! Writes the store (see the parent module) into a place.
//!
//! A few workers read and encode one source file each at a time, and with a
//! [`Spill`] every module's text goes to a file at once, so memory stays
//! bounded whatever the game's size.

mod encoded;
mod faces;
mod finish;
mod footprint;
mod geometry;
mod occlusion;
mod spill;
mod studio;
mod wet;

use encoded::{Encoded, Part};
use finish::Summary;
pub use finish::summarize_embedded;
pub use geometry::prepare_geometry;
pub use spill::{write_place, Spill};
pub use studio::{source_hashes, studio_copy, studio_file, write_studio_files, write_studio_kit, Pieces, StudioFile, StudioKit, Surface};
pub use wet::prepare_wet_covers;
use super::{base64_encode, block, number, stores, text, Block, LOADER_ATTRIBUTE, SCHEMA, SOUND_STORE, STORE};
use rbx_dom_weak::{
    types::{Attributes, Ref, Variant},
    InstanceBuilder, WeakDom,
};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Base64 characters per string literal in a module's Source.
const PIECE: usize = 1_000_000;
/// Largest side of a stored image.
pub const MAX_TEXTURE: u32 = 4096;
/// Smallest side the halved copies go down to.
const MIN_LEVEL: u32 = 512;
/// At most this many pixels an image is kept lossless whatever its use.
const SMALL_IMAGE: u32 = 64 * 64;
/// Most triangles Roblox builds into one EditableMesh (and accepts in one
/// uploaded mesh); a heavier mesh shows here but not in Roblox.
const MAX_TRIANGLES: u32 = 20_000;
/// Ids this long or longer are local (uploaded Roblox ids are shorter).
const LOCAL_ID: u64 = 1_000_000_000_000_000;

const SERVER_LOADER: &str = include_str!("loader/Server.luau");
const CLIENT_LOADER: &str = include_str!("loader/Client.luau");
const PLUGIN: &str = include_str!("loader/Plugin.luau");

/// What a source file is, as the asset manifest names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Mesh,
    Texture,
    Sprite,
    Sound,
}

impl SourceKind {
    /// Reads a manifest kind (`mesh`, `texture`, `sprite`, `flipbook`, `sound`).
    pub fn parse(kind: &str) -> Option<Self> {
        Some(match kind {
            "mesh" => Self::Mesh,
            "texture" => Self::Texture,
            "sprite" | "flipbook" => Self::Sprite,
            "sound" => Self::Sound,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Mesh => "mesh",
            Self::Sound => "sound",
            Self::Texture | Self::Sprite => "image",
        }
    }
}

/// Where a source's bytes are. A file is read only when a worker takes it.
#[derive(Clone)]
pub enum Input {
    Bytes(Vec<u8>),
    /// A picture carried by this input place. Only the store reader can
    /// bind an asset id and source digest to the validated picture.
    Retained(std::sync::Arc<RetainedPicture>),
    /// An absolute path and the most bytes the file may have.
    File { path: PathBuf, limit: u64 },
}

/// The original source file is gone. Keep the stored representation
/// intact, including its smaller levels. Produce a portable PNG only
/// when Studio needs one or a different role requires a new encoding.
pub struct RetainedPicture {
    id: u64,
    module: Ref,
    sha256: String,
    bytes: Vec<u8>,
}

impl RetainedPicture {
    fn png(&self) -> Result<Vec<u8>, String> {
        let top = crate::texture::decode(&self.bytes)?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::write_buffer_with_format(
            &mut png, &top.pixels, top.width, top.height, image::ExtendedColorType::Rgba8, image::ImageFormat::Png,
        ).map_err(|e| e.to_string())?;
        Ok(png.into_inner())
    }
}

/// Bind a carried picture to its own store entry. Ordinary supplied files
/// always use their own bytes and are checked by the existing source path.
pub fn retained_picture(entry: &super::Entry<'_>) -> Result<Source, String> {
    let bytes = super::asset_bytes(entry)?;
    let input = if entry.format == "png" {
        Input::Bytes(bytes)
    } else {
        let picture = RetainedPicture {
            id: entry.id,
            module: entry.module.referent(),
            sha256: text(entry.module, "Sha256").unwrap_or_default().to_owned(),
            bytes,
        };
        if entry.kind == "image" && matches!(entry.format, "bc1" | "bc3" | "bc4" | "bc5" | "rgba8")
            && picture.sha256.len() == Sha256::output_size() * 2
            && picture.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            Input::Retained(std::sync::Arc::new(picture))
        } else {
            Input::Bytes(picture.png()?)
        }
    };
    Ok(Source { id: entry.id, kind: SourceKind::Texture, input, priority: 0, max_size: None })
}

impl Input {
    fn read(&self) -> Result<Cow<'_, [u8]>, String> {
        let (path, limit) = match self {
            Self::Bytes(bytes) => return Ok(Cow::Borrowed(bytes)),
            Self::Retained(picture) => return picture.png().map(Cow::Owned),
            Self::File { path, limit } => (path, *limit),
        };
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if bytes.len() as u64 > limit {
            return Err(format!("{}: larger than {} MiB", path.display(), limit >> 20));
        }
        Ok(Cow::Owned(bytes))
    }
}

/// One asset to store.
#[derive(Clone)]
pub struct Source {
    pub id: u64,
    pub kind: SourceKind,
    pub input: Input,
    /// Upgrade order on capable devices: 0 normal, 1 first.
    pub priority: u8,
    /// Largest side any device may use (and the file keeps).
    pub max_size: Option<u32>,
}

impl Source {
    fn retained(&self) -> Option<&RetainedPicture> {
        match &self.input {
            Input::Retained(p) if self.id == p.id && self.kind == SourceKind::Texture => Some(p),
            _ => None,
        }
    }
}

/// Packing settings.
pub struct Options {
    /// Insert the Luau loader scripts Roblox needs.
    pub loader: bool,
    /// The size a server builds textures at.
    pub texture_tier: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self { loader: true, texture_tier: 1024 }
    }
}

/// One stored asset in the report.
#[derive(Debug, serde::Serialize)]
pub struct Packed {
    pub id: String,
    pub kind: &'static str,
    pub format: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Triangles of a mesh's full detail level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triangles: Option<u32>,
    /// Smaller copies kept beside the full size.
    pub copies: usize,
    /// Source characters written for this asset, copies included.
    pub stored: usize,
    /// Kept from the input place unchanged.
    pub reused: bool,
}

/// What a pack did.
#[derive(Debug, serde::Serialize)]
pub struct Report {
    pub assets: Vec<Packed>,
    /// Local ids (16 digits or more) the place uses but no source has.
    pub missing: Vec<String>,
    /// Ids that were in the store and are gone now.
    pub dropped: Vec<String>,
    /// Meshes over Roblox's 20,000 triangles: they play here, but Roblox
    /// cannot build them; split or simplify them.
    pub heavy: Vec<String>,
}

/// How a place uses an image. A later variant wins when an image has several.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Role {
    Color,
    // Straight captured radiance and fractional coverage both matter.
    Ground,
    Atlas,
    Gray,
    Normal,
    Ui,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Role::Color | Role::Atlas => "color",
            Role::Ground => "ground",
            Role::Gray => "gray",
            Role::Normal => "normal",
            Role::Ui => "ui",
        }
    }
}

/// The digits of an asset reference, if `uri` is one.
pub fn asset_id(uri: &str) -> Option<u64> {
    if let Some(address) = super::address::parse(uri) {
        return Some(address.id);
    }
    let lower = uri.trim().to_ascii_lowercase();
    let digits = if let Some(rest) = lower.strip_prefix("rbxassetid://") {
        rest.to_string()
    } else if lower.contains("roblox.com/asset") {
        lower.split_once("id=")?.1.to_string()
    } else {
        return None;
    };
    let digits: String = digits.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn role_of(class: &str, property: &str) -> Option<Role> {
    if ["Mesh", "Sound", "Audio", "Animation"].iter().any(|m| property.contains(m)) {
        return None;
    }
    Some(if property.contains("NormalMap") {
        Role::Normal
    } else if ["RoughnessMap", "MetalnessMap", "EmissiveMask"].iter().any(|m| property.contains(m)) {
        Role::Gray
    } else if matches!(class, "ImageLabel" | "ImageButton") || property.starts_with("Image") {
        Role::Ui
    } else {
        Role::Color
    })
}

/// A crop of the visible graphic, in the same property order as the renderer.
/// Repeated tiles, whole images and nonfinite transforms are not crops.
fn decal_region(inst: &rbx_dom_weak::Instance) -> Option<(&'static str, [f32; 4])> {
    if !matches!(inst.class.as_str(), "Decal" | "Texture") {
        return None;
    }
    let xy = |name: &str, default: f32| match inst.properties.get(&name.into()) {
        Some(Variant::Vector2(v)) => [v.x, v.y],
        _ => [default; 2],
    };
    let [w, h] = xy("UVScale", 1.0);
    let [x, y] = xy("UVOffset", 0.0);
    let (right, bottom) = (x + w, y + h);
    if ![x, y, right, bottom].into_iter().all(|p| (0.0..=1.0).contains(&p))
        || x == right || y == bottom || (w.abs() == 1.0 && h.abs() == 1.0)
    {
        return None;
    }
    let key = ["ColorMapContent", "Texture", "TextureContent"].into_iter().find(|key| {
        inst.properties.get(&(*key).into()).and_then(|v| reference_uri(key, v)).is_some_and(|u| !u.trim().is_empty())
    })?;
    Some((key, [x.min(right), y.min(bottom), x.max(right), y.max(bottom)]))
}

fn reference_uri<'a>(key: &str, value: &'a Variant) -> Option<&'a str> {
    match value {
        Variant::Content(c) => c.as_uri(),
        Variant::ContentId(c) => Some(c.as_str()),
        Variant::String(s) if key != "Source" && s.len() < 512 => Some(s.as_str()),
        _ => None,
    }
}

#[derive(Default)]
struct Usage {
    role: Option<Role>,
    region: Option<[f32; 4]>,
}

/// Every asset id the place refers to through properties, with the image
/// roles it is used in. Script sources and the store itself are not read.
fn references(dom: &WeakDom, skip: &HashSet<Ref>) -> HashMap<u64, Usage> {
    let mut found: HashMap<u64, Usage> = HashMap::new();
    let mut stack = vec![dom.root_ref()];
    while let Some(r) = stack.pop() {
        if skip.contains(&r) {
            continue;
        }
        let Some(inst) = dom.get_by_ref(r) else { continue };
        stack.extend_from_slice(inst.children());
        if let Some(ground) = super::surround::ground(inst) {
            let role = if ground.legacy { Role::Color } else { Role::Ground };
            for id in ground.faces.into_iter().filter_map(asset_id) {
                let seen = found.entry(id).or_default();
                seen.role = seen.role.max(Some(role));
            }
        }
        let crop = decal_region(inst);
        for (key, value) in &inst.properties {
            let uri = reference_uri(key.as_str(), value);
            let Some(id) = uri.and_then(asset_id) else { continue };
            let seen = found.entry(id).or_default();
            seen.role = seen.role.max(role_of(&inst.class, key.as_str()));
            if let Some((_, region)) = crop.filter(|(k, _)| *k == key.as_str()) {
                if *seen.region.get_or_insert(region) != region {
                    seen.role = seen.role.max(Some(Role::Atlas));
                }
            }
        }
    }
    found
}

/// The top-level instance of `class`, created when the place has none.
fn service(dom: &mut WeakDom, class: &str) -> Ref {
    let root = dom.root_ref();
    let found = dom.root().children().iter().copied().find(|&r| dom.get_by_ref(r).is_some_and(|i| i.class == class));
    found.unwrap_or_else(|| dom.insert(root, InstanceBuilder::new(class).with_name(class)))
}

fn child(dom: &mut WeakDom, parent: Ref, class: &str) -> Ref {
    let found = dom
        .get_by_ref(parent)
        .and_then(|p| p.children().iter().copied().find(|&r| dom.get_by_ref(r).is_some_and(|i| i.class == class)));
    found.unwrap_or_else(|| dom.insert(parent, InstanceBuilder::new(class).with_name(class)))
}

/// The Source of a module that holds a compressed payload.
fn source_text(compressed: &[u8]) -> Result<String, String> {
    let encoded = base64_encode(compressed);
    let mut source = String::with_capacity(encoded.len() + encoded.len() / PIECE * 4 + 16);
    source.push_str("return {");
    for (i, piece) in encoded.as_bytes().chunks(PIECE).enumerate() {
        if i > 0 {
            source.push_str(",\n");
        }
        source.push('"');
        source.push_str(std::str::from_utf8(piece).map_err(|e| e.to_string())?);
        source.push('"');
    }
    source.push('}');
    Ok(source)
}

fn attributes(pairs: &[(&str, Variant)]) -> Attributes {
    let mut a = Attributes::new();
    for (k, v) in pairs {
        a.insert((*k).to_string(), v.clone());
    }
    a
}

fn module(name: &str, pairs: &[(&str, Variant)], part: &Part, spill: Option<&Spill>) -> Result<(InstanceBuilder, usize), String> {
    let source = source_text(&part.compressed)?;
    let stored = source.len();
    let source = match spill {
        Some(spill) => spill.put(&source)?,
        None => source,
    };
    let mut pairs = pairs.to_vec();
    pairs.push(("Bytes", Variant::Float64(part.bytes as f64)));
    let builder = InstanceBuilder::new("ModuleScript")
        .with_name(name)
        .with_property("Source", Variant::String(source))
        .with_property("Attributes", Variant::Attributes(attributes(&pairs)));
    Ok((builder, stored))
}

fn sound_format(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        Ok("wav")
    } else if bytes.starts_with(b"OggS") {
        Ok("ogg")
    } else if bytes.starts_with(b"ID3") || (bytes.len() > 1 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0) {
        Ok("mp3")
    } else {
        Err("not a WAV, OGG or MP3 file".into())
    }
}

/// Scales an image down until its larger side is at most `cap`.
fn fit(image: image::RgbaImage, cap: u32) -> image::RgbaImage {
    let (w, h) = image.dimensions();
    if w.max(h) <= cap {
        return image;
    }
    let scale = cap as f64 / w.max(h) as f64;
    let (nw, nh) = (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1));
    image::imageops::resize(&image, nw, nh, image::imageops::FilterType::Triangle)
}

fn image_format(role: Role, image: &image::RgbaImage) -> &'static str {
    let (w, h) = image.dimensions();
    if matches!(role, Role::Ui | Role::Ground) || w * h <= SMALL_IMAGE || w < 8 || h < 8 {
        return "rgba8";
    }
    match role {
        Role::Normal => "bc5",
        Role::Gray => "bc4",
        _ if image.pixels().any(|p| p.0[3] < 255) => if role == Role::Atlas { "rgba8" } else { "bc3" },
        _ => "bc1",
    }
}

fn encode_image(format: &str, image: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = image.dimensions();
    let block = match format {
        "bc1" => Block::Bc1,
        "bc3" => Block::Bc3,
        "bc4" => Block::Bc4,
        "bc5" => Block::Bc5,
        _ => return image.as_raw().clone(),
    };
    block::encode(block, image.as_raw(), w, h)
}

struct Built {
    module: InstanceBuilder,
    packed: Packed,
    interior: Option<occlusion::Record>,
}

/// A source's bytes once read, with their hex sha256; equal hashes let a
/// repack keep a module.
struct Loaded<'a> {
    bytes: Cow<'a, [u8]>,
    sha256: String,
}

/// The use that decides how an image is stored.
fn image_role(source: &Source, uses: Option<&Usage>) -> Role {
    uses.and_then(|usage| usage.role)
        .unwrap_or(if source.kind == SourceKind::Sprite { Role::Ui } else { Role::Color })
}

/// The largest side an image is stored at.
fn image_cap(source: &Source) -> u32 {
    source.max_size.unwrap_or(MAX_TEXTURE).clamp(1, MAX_TEXTURE)
}

fn encode_picture(source: &Source, bytes: &[u8], role: Role) -> Result<Encoded, String> {
    let decoded = image::load_from_memory(bytes).map_err(|e| format!("image {}: {e}", source.id))?.to_rgba8();
    let mut level = fit(decoded, image_cap(source));
    let format = image_format(role, &level);
    let summary = Summary::pixels(level.dimensions(), level.as_raw());
    let part = |level: &image::RgbaImage| Part::new(Some(level.dimensions()), &encode_image(format, level));
    let mut parts = vec![part(&level)?];
    while role != Role::Ui && level.width().max(level.height()) > MIN_LEVEL {
        let (lw, lh) = ((level.width() / 2).max(1), (level.height() / 2).max(1));
        level = image::imageops::resize(&level, lw, lh, image::imageops::FilterType::Triangle);
        parts.push(part(&level)?);
    }
    Ok(Encoded { format: format.into(), summary, triangles: None, parts })
}

/// Whether the Studio loader reads these mesh bytes as they are: binary
/// FileMesh 2.00 to 5.00, the versions `Server.luau` decodes.
fn loader_reads(bytes: &[u8]) -> bool {
    const VERSIONS: [&[u8]; 6] =
        [b"version 2.00", b"version 3.00", b"version 3.01", b"version 4.00", b"version 4.01", b"version 5.00"];
    VERSIONS.iter().any(|v| bytes.starts_with(v) && matches!(bytes.get(v.len()), Some(b'\n' | b'\r')))
}

/// Writes a parsed mesh as FileMesh 2.00 (vertices shared where a corner
/// repeats, 36 bytes each or 40 with a vertex colour), so OBJ, text 1.xx and
/// gzip-wrapped meshes load in Studio as they do in our players. UVs keep the
/// image's top-left origin, as 2.00 does.
fn file_mesh(mesh: &crate::mesh::MeshData) -> Vec<u8> {
    let colored = mesh.colors_tint && mesh.colors.len() == mesh.positions.len();
    let mut vertices: Vec<([f32; 8], [u8; 4])> = Vec::with_capacity(mesh.positions.len());
    let mut index: HashMap<([u32; 8], [u8; 4]), u32> = HashMap::with_capacity(mesh.positions.len());
    let mut faces: Vec<u32> = Vec::with_capacity(mesh.positions.len());
    for (i, p) in mesh.positions.iter().enumerate() {
        let n = mesh.normals.get(i).copied().unwrap_or(glam::Vec3::Y);
        let uv = mesh.uvs.get(i).copied().unwrap_or(glam::Vec2::ZERO);
        let v = [p.x, p.y, p.z, n.x, n.y, n.z, uv.x, uv.y];
        let color = if colored { mesh.colors[i].to_array().map(|c| (c * 255.0).round() as u8) } else { [255; 4] };
        let next = vertices.len() as u32;
        let at = *index.entry((v.map(f32::to_bits), color)).or_insert(next);
        if at == next {
            vertices.push((v, color));
        }
        faces.push(at);
    }
    let mut out = b"version 2.00\n".to_vec();
    out.extend_from_slice(&12u16.to_le_bytes());
    out.extend_from_slice(&[if colored { 40 } else { 36 }, 12]);
    out.extend_from_slice(&(vertices.len() as u32).to_le_bytes());
    out.extend_from_slice(&((faces.len() / 3) as u32).to_le_bytes());
    for (v, color) in &vertices {
        for f in v.iter().chain(&[0.0]) {
            out.extend_from_slice(&f.to_le_bytes());
        }
        if colored {
            out.extend_from_slice(color);
        }
    }
    for f in faces {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

fn encode(source: &Source, bytes: &[u8], role: Option<Role>) -> Result<Encoded, String> {
    if let Some(role) = role {
        return encode_picture(source, bytes, role);
    }
    let mut triangles = None;
    let mut summary = None;
    let mut converted: Option<Vec<u8>> = None;
    let format = if source.kind == SourceKind::Mesh {
        let mesh = crate::mesh::parse(bytes).map_err(|e| format!("mesh {}: {e}", source.id))?;
        triangles = Some((mesh.positions.len() / 3) as u32);
        summary = Some(Summary::geometry(&mesh));
        if !loader_reads(bytes) && mesh.skin.is_none() {
            converted = Some(file_mesh(&mesh));
        }
        "mesh"
    } else {
        sound_format(bytes).map_err(|e| format!("sound {}: {e}", source.id))?
    };
    let part = Part::new(None, converted.as_deref().unwrap_or(bytes))?;
    Ok(Encoded { format: format.into(), summary, triangles, parts: vec![part] })
}

fn build(source: &Source, data: &Loaded, role: Option<Role>, spill: Option<&Spill>, measure: bool) -> Result<Built, String> {
    let settings = role.map(|role| (if role == Role::Atlas { "atlas" } else { role.name() }, image_cap(source)));
    let encoded = encoded::kept(&data.sha256, source.kind.name(), settings, || encode(source, &data.bytes, role))?;
    let (main, copies) = encoded.parts.split_first().ok_or("an encoder wrote nothing")?;
    let kind = source.kind.name();
    let sides = |(w, h): (u32, u32)| [("Width", Variant::Float64(w as f64)), ("Height", Variant::Float64(h as f64))];
    let mut pairs = vec![
        ("Kind", Variant::String(kind.into())),
        ("Format", Variant::String(encoded.format.clone())),
        ("Sha256", Variant::String(data.sha256.clone())),
    ];
    if let Some(role) = role {
        pairs.push(("Role", Variant::String(role.name().into())));
        if role == Role::Atlas {
            pairs.push(("Atlas", Variant::Bool(true)));
        }
        pairs.push(("Priority", Variant::Float64(source.priority as f64)));
        pairs.extend(main.size.into_iter().flat_map(sides));
        if let Some(max) = source.max_size {
            pairs.push(("MaxSize", Variant::Float64(max as f64)));
        }
    }
    if let Some(t) = encoded.triangles {
        pairs.push(("Triangles", Variant::Float64(t as f64)));
    }
    if let Some(summary) = encoded.summary.or_else(|| Summary::cached(&encoded.format, main, &data.bytes)) {
        let stamp = summary.stamp(Some(&data.sha256), &encoded.format, main.size);
        summary.properties(stamp, |key, value| pairs.push((key, value)));
    }
    let (mut top, mut stored) = module(&source.id.to_string(), &pairs, main, spill)?;
    for (i, part) in copies.iter().enumerate() {
        let mut pairs = vec![("Format", Variant::String(encoded.format.clone()))];
        pairs.extend(part.size.into_iter().flat_map(sides));
        let (copy, size) = module(&(i + 1).to_string(), &pairs, part, spill)?;
        stored += size;
        top = top.with_child(copy);
    }
    Ok(Built {
        module: top,
        interior: if measure { occlusion::Record::packed(main) } else { None },
        packed: Packed {
            id: source.id.to_string(),
            kind,
            role: role.map(|role| role.name().into()),
            width: main.size.map(|s| s.0),
            height: main.size.map(|s| s.1),
            triangles: encoded.triangles,
            copies: copies.len(),
            stored,
            reused: false,
            format: encoded.format,
        },
    })
}

/// A module of the input store that a repack may keep: same file, same
/// settings, readable.
enum Prepared {
    New(Built),
    Reused(Option<Summary>, Option<occlusion::Record>),
}

fn reusable(
    dom: &WeakDom, module: Ref, source: &Source, sha256: &str, role: Option<Role>, original: Option<&[u8]>,
    measure: bool,
) -> Option<Prepared> {
    let m = dom.get_by_ref(module)?;
    if text(m, "Sha256") != Some(sha256)
        || text(m, "Kind") != Some(source.kind.name())
        || text(m, "Role") != role.map(Role::name)
        || matches!(super::attribute(m, "Atlas"), Some(Variant::Bool(true))) != (role == Some(Role::Atlas))
        || number(m, "MaxSize").map(|v| v as u32) != source.max_size
        || number(m, "Priority").unwrap_or(0.0) as u8 != source.priority
    {
        return None;
    }
    let payload = super::payload(m).ok()?;
    let interior = if measure { occlusion::Record::read(&payload) } else { None };
    Some(Prepared::Reused(Summary::module(m, original, || Some(payload)), interior))
}

/// Reads and builds one source, keeping the input module when possible.
fn work(
    dom: &WeakDom, source: &Source, old: Option<Ref>, uses: Option<&Usage>, spill: Option<&Spill>, measure: bool,
) -> Result<Prepared, String> {
    let role = matches!(source.kind, SourceKind::Texture | SourceKind::Sprite).then(|| image_role(source, uses));
    if let Some(p) = source.retained().filter(|p| old == Some(p.module)) {
        if let Some(kept) = reusable(dom, p.module, source, &p.sha256, role, None, measure) {
            return Ok(kept);
        }
    }
    let bytes = source.input.read()?;
    let sha256 = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
    if let Some(kept) = old.and_then(|m| reusable(dom, m, source, &sha256, role, Some(&bytes), measure)) {
        return Ok(kept);
    }
    build(source, &Loaded { bytes, sha256 }, role, spill, measure).map(Prepared::New)
}

/// Builds every source on a few workers, each taking the next source when it
/// is done, so only that many are in memory at once.
fn build_all(
    dom: &WeakDom,
    sources: &[Source],
    old: &HashMap<u64, Ref>,
    uses: &HashMap<u64, Usage>,
    spill: Option<&Spill>,
    interiors: bool,
) -> Vec<Result<Prepared, String>> {
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<Result<Prepared, String>>>> = Mutex::new((0..sources.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..workers.min(sources.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(source) = sources.get(i) else { break };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let measure = interiors && source.kind == SourceKind::Mesh;
                    work(dom, source, old.get(&source.id).copied(), uses.get(&source.id), spill, measure)
                }))
                .unwrap_or_else(|_| Err(format!("asset {}: the encoder failed", source.id)));
                if let Ok(mut all) = results.lock() {
                    all[i] = Some(result);
                }
            });
        }
    });
    encoded::prune();
    let all = results.into_inner().unwrap_or_default();
    all.into_iter().map(|r| r.unwrap_or_else(|| Err("an encoder stopped".into()))).collect()
}

/// Moves a kept module's text (and its copies') into the spill.
fn spill_kept(dom: &mut WeakDom, module: Ref, spill: &Spill) -> Result<(), String> {
    let mut refs = vec![module];
    refs.extend(dom.get_by_ref(module).map(|m| m.children().to_vec()).unwrap_or_default());
    for r in refs {
        let Some(inst) = dom.get_by_ref_mut(r) else { continue };
        if let Some(Variant::String(text)) = inst.properties.get_mut(&"Source".into()) {
            *text = spill.put(text)?;
        }
    }
    Ok(())
}

/// Removes instances with all they hold. A place can hold one of them inside
/// another, which is gone by then; destroying it again would panic.
fn remove(dom: &mut WeakDom, instances: Vec<Ref>) {
    for r in instances {
        if dom.get_by_ref(r).is_some() {
            dom.destroy(r);
        }
    }
}

/// Replaces the place's store with `sources` (keeping unchanged modules) and
/// installs the loader scripts. With a `spill`, modules hold markers that
/// [`write_place`] replaces with their text.
pub fn pack(dom: &mut WeakDom, mut sources: Vec<Source>, options: &Options, spill: Option<&Spill>) -> Result<Report, String> {
    let receivers = occlusion::readers(dom);
    let uploads = studio::uploads(dom);
    studio::from_studio(dom, &mut sources);
    let loaders = dom.descendants().filter(|i| super::is_loader(i)).map(|i| i.referent()).collect();
    remove(dom, loaders);
    let old_stores = stores(dom);
    let skip: HashSet<Ref> = old_stores.iter().copied().collect();
    let uses = references(dom, &skip);
    let mut old: HashMap<u64, Ref> = HashMap::new();
    for &store in &old_stores {
        let children = dom.get_by_ref(store).map(|f| f.children().to_vec()).unwrap_or_default();
        for m in children {
            if let Some(id) = dom.get_by_ref(m).and_then(|i| i.name.parse::<u64>().ok()) {
                old.insert(id, m);
            }
        }
    }
    let mut seen = HashSet::new();
    let sources: Vec<Source> = sources.into_iter().filter(|s| seen.insert(s.id)).collect();
    let built = build_all(dom, &sources, &old, &uses, spill, !receivers.is_empty());

    let folder = |name: &str, tier: Option<u32>| {
        let mut pairs = vec![("Schema", Variant::String(SCHEMA.into()))];
        if let Some(t) = tier {
            pairs.push(("TextureTier", Variant::Float64(t as f64)));
        }
        InstanceBuilder::new("Folder").with_name(name).with_property("Attributes", Variant::Attributes(attributes(&pairs)))
    };
    let mut store = None;
    let mut sound_store = None;
    if sources.iter().any(|s| s.kind != SourceKind::Sound) {
        let parent = service(dom, "ServerStorage");
        store = Some(dom.insert(parent, folder(STORE, Some(options.texture_tier))));
    }
    if sources.iter().any(|s| s.kind == SourceKind::Sound) {
        let parent = service(dom, "ReplicatedStorage");
        sound_store = Some(dom.insert(parent, folder(SOUND_STORE, None)));
    }

    let mut report = Report { assets: Vec::new(), missing: Vec::new(), dropped: Vec::new(), heavy: Vec::new() };
    for (source, built) in sources.iter().zip(built) {
        let parent = if source.kind == SourceKind::Sound { sound_store } else { store }.ok_or("no store")?;
        match built? {
            Prepared::New(b) => {
                if let Some(interior) = b.interior {
                    interior.attach(dom, &receivers, source.id);
                }
                let module = dom.insert(parent, b.module);
                let row = dom.get_by_ref_mut(module).ok_or("lost a built module")?;
                let uploaded = text(row, "Sha256").and_then(|sha| uploads.get(&(source.id, sha.to_string()))).cloned();
                if let (Some(id), Some(Variant::Attributes(a))) = (uploaded, row.properties.get_mut(&"Attributes".into())) {
                    a.insert("UploadedId".into(), Variant::String(id));
                }
                report.assets.push(b.packed);
            }
            Prepared::Reused(summary, interior) => {
                if let Some(interior) = interior {
                    interior.attach(dom, &receivers, source.id);
                }
                let m = old[&source.id];
                if let Some(summary) = summary {
                    summary.store(dom, m);
                }
                dom.transfer_within(m, parent);
                if let Some(spill) = spill {
                    spill_kept(dom, m, spill)?;
                }
                let inst = dom.get_by_ref(m).ok_or("lost a kept module")?;
                report.assets.push(Packed {
                    id: source.id.to_string(),
                    kind: source.kind.name(),
                    format: text(inst, "Format").unwrap_or_default().into(),
                    role: text(inst, "Role").map(str::to_string),
                    width: number(inst, "Width").map(|v| v as u32),
                    height: number(inst, "Height").map(|v| v as u32),
                    triangles: number(inst, "Triangles").map(|v| v as u32),
                    copies: inst.children().len(),
                    stored: 0,
                    reused: true,
                });
            }
        }
    }
    report.heavy = report
        .assets
        .iter()
        .filter(|a| a.triangles.is_some_and(|t| t > MAX_TRIANGLES))
        .map(|a| a.id.clone())
        .collect();
    report.dropped = old.keys().filter(|id| !seen.contains(id)).map(|id| id.to_string()).collect();
    report.dropped.sort();
    remove(dom, old_stores);
    finish::summarize_packed(dom, spill);
    let mut missing: Vec<u64> = uses.keys().copied().filter(|id| *id >= LOCAL_ID && !seen.contains(id)).collect();
    missing.sort_unstable();
    report.missing = missing.into_iter().map(|id| id.to_string()).collect();

    if options.loader && !sources.is_empty() {
        let marker = || Variant::Attributes(attributes(&[(LOADER_ATTRIBUTE, Variant::Bool(true))]));
        let scripts = service(dom, "ServerScriptService");
        dom.insert(
            scripts,
            InstanceBuilder::new("Script")
                .with_name("NexaAssetLoader")
                .with_property("Source", Variant::String(SERVER_LOADER.into()))
                .with_property("Attributes", marker()),
        );
        let player = service(dom, "StarterPlayer");
        let player_scripts = child(dom, player, "StarterPlayerScripts");
        dom.insert(
            player_scripts,
            InstanceBuilder::new("LocalScript")
                .with_name("NexaAssetClient")
                .with_property("Source", Variant::String(CLIENT_LOADER.into()))
                .with_property("Attributes", marker()),
        );
    }
    modules_first(dom);
    Ok(report)
}

/// Puts the modules of the client containers before their scripts.
///
/// Studio copies these children into the player one at a time, in this order,
/// and a script runs as soon as it is there. One that requires a sibling behind
/// it stops with "is not a valid member of PlayerScripts".
fn modules_first(dom: &mut WeakDom) {
    let containers: Vec<Ref> = dom
        .descendants()
        .filter(|i| matches!(i.class.as_str(), "StarterPlayerScripts" | "StarterCharacterScripts"))
        .map(|i| i.referent())
        .collect();
    let runs = |i: &rbx_dom_weak::Instance| matches!(i.class.as_str(), "LocalScript" | "Script");
    for container in containers {
        let children = dom.get_by_ref(container).map(|c| c.children().to_vec()).unwrap_or_default();
        let mut sorted = children.clone();
        sorted.sort_by_key(|&child| match dom.get_by_ref(child) {
            Some(own) if runs(own) => 2,
            Some(_) if dom.descendants_of(child).any(&runs) => 1,
            _ => 0,
        });
        if sorted != children {
            // All at once: moving one out of more than 20 puts the last in its place.
            dom.detach_children(container);
            for child in sorted {
                dom.transfer_within(child, container);
            }
        }
    }
}

/// The edit-mode Studio plugin as an `.rbxmx` model for the user's Plugins folder.
pub fn plugin_model() -> Result<Vec<u8>, String> {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let root = dom.root_ref();
    let script = dom.insert(
        root,
        InstanceBuilder::new("Script").with_name("NexaAssetPreview").with_property("Source", Variant::String(studio::plugin_source())),
    );
    let mut out = Vec::new();
    rbx_xml::to_writer_default(&mut out, &dom, &[script]).map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embedded_assets::{asset_bytes, entries};

    const MESH: u64 = 8812345678901234;
    const IMAGE: u64 = 8823456789012345;
    const SOUND: u64 = 8834567890123456;
    const ABSENT: u64 = 8845678901234567;

    /// A FileMesh 2.00 of `triangles` triangles (36-byte vertices, 12-byte faces).
    fn mesh(triangles: u32) -> Vec<u8> {
        let mut out = b"version 2.00\n".to_vec();
        out.extend_from_slice(&12u16.to_le_bytes());
        out.push(36);
        out.push(12);
        out.extend_from_slice(&(triangles * 3).to_le_bytes());
        out.extend_from_slice(&triangles.to_le_bytes());
        for t in 0..triangles {
            for (x, y) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0)] {
                for v in [x + t as f32, y, 0.0, 0.0, 0.0, 1.0, x, y, 0.0] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        for i in 0..triangles * 3 {
            out.extend_from_slice(&i.to_le_bytes());
        }
        out
    }

    fn wav() -> Vec<u8> {
        let mut out = b"RIFF\x24\0\0\0WAVEfmt ".to_vec();
        out.extend_from_slice(&[16, 0, 0, 0, 1, 0, 1, 0, 0x40, 0x1f, 0, 0, 0x80, 0x3e, 0, 0, 2, 0, 16, 0]);
        out.extend_from_slice(b"data\0\0\0\0");
        out
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba([(x * 9) as u8, (y * 5) as u8, 90, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn source(id: u64, kind: SourceKind, bytes: Vec<u8>) -> Source {
        Source { id, kind, input: Input::Bytes(bytes), priority: 0, max_size: None }
    }

    fn place() -> WeakDom {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let workspace = dom.insert(dom.root_ref(), InstanceBuilder::new("Workspace"));
        dom.insert(
            workspace,
            InstanceBuilder::new("MeshPart")
                .with_property("MeshId", Variant::ContentId(format!("rbxassetid://{MESH}").into()))
                .with_property("TextureID", Variant::ContentId(format!("rbxassetid://{IMAGE}").into())),
        );
        dom.insert(
            workspace,
            InstanceBuilder::new("Sound").with_property("SoundId", Variant::ContentId(format!("rbxassetid://{SOUND}").into())),
        );
        dom.insert(
            workspace,
            InstanceBuilder::new("Decal").with_property("Texture", Variant::ContentId(format!("rbxassetid://{ABSENT}").into())),
        );
        dom
    }

    #[test]
    fn generated_mesh_is_shared_by_twins_and_survives_kit_only_export() {
        let bytes = mesh(2);
        let uri = crate::asset_import::register_uri(crate::asset_import::GEOMETRY_SLOT, bytes.clone());
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let workspace = dom.insert(dom.root_ref(), InstanceBuilder::new("Workspace"));
        for _ in 0..2 {
            dom.insert(
                workspace,
                InstanceBuilder::new("MeshPart")
                    .with_property("MeshId", Variant::ContentId(uri.clone().into()))
                    .with_property("MeshContent", Variant::Content(rbx_dom_weak::types::Content::from_uri(uri.clone()))),
            );
        }
        let mut files = Vec::new();
        let mut collision = dom.clone();
        let ids = prepare_geometry(&mut dom, &mut files).unwrap();
        assert_eq!(ids.len(), 1);
        assert_eq!(files.len(), 1);
        assert!(crate::asset_import::local_references(&dom, &[workspace]).is_empty());
        let mut other = vec![source(ids[0], SourceKind::Mesh, mesh(1))];
        let next = prepare_geometry(&mut collision, &mut other).unwrap();
        assert_eq!(other.len(), 2);
        assert_ne!(next, ids);
        assert!(pack(&mut dom, files, &Options::default(), None).unwrap().missing.is_empty());
        let mut retained = Vec::new();
        assert!(prepare_geometry(&mut dom, &mut retained).unwrap().is_empty());
        assert_eq!(retained.len(), 1);
        let file = studio_file(&retained[0]).unwrap().unwrap();
        assert_eq!(file.id, ids[0]);
        assert_eq!(file.bytes, bytes);
    }

    #[test]
    fn carried_picture_keeps_blocks_levels_and_verified_studio_derivative() {
        let mut dom = place();
        let original = source(IMAGE, SourceKind::Texture, png(MIN_LEVEL + 4, 96));
        let options = Options::default();
        let packed = pack(&mut dom, vec![original], &options, None).unwrap();
        assert_eq!(packed.assets[0].format, "bc1");
        assert!(packed.assets[0].copies > 0);
        let saved = source_hashes(&dom);
        let blocks = |dom: &WeakDom| {
            let entries = entries(dom);
            let row = entries[0].module;
            std::iter::once(row.referent()).chain(row.children().iter().copied())
                .map(|id| super::super::payload(dom.get_by_ref(id).unwrap()).unwrap()).collect::<Vec<_>>()
        };
        let original = blocks(&dom);
        let entry = entries(&dom);
        let image = retained_picture(&entry[0]).unwrap();
        let expected = crate::texture::decode(&asset_bytes(&entry[0]).unwrap()).unwrap();
        let report = pack(&mut dom, vec![image.clone()], &options, None).unwrap();
        assert!(report.assets[0].reused);
        assert_eq!(saved, source_hashes(&dom));
        assert_eq!(original, blocks(&dom));
        let mut delivered = false;
        write_studio_files(&mut dom, vec![image], |file| {
            if file.id == IMAGE {
                assert_eq!(file.source_sha256, saved[&IMAGE]);
                assert_eq!(crate::texture::decode(&file.bytes).unwrap(), expected);
                delivered = true;
            }
            Ok(())
        }).unwrap();
        assert!(delivered);
    }

    #[test]
    fn preserve_shared_decal_region_alpha_without_changing_data_maps() {
        use rbx_dom_weak::types::Vector2;
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let folder = dom.root_ref();
        let id = || Variant::ContentId(format!("rbxassetid://{IMAGE}").into());
        let cut = |x| InstanceBuilder::new("Decal")
            .with_property("Texture", id())
            .with_property("UVOffset", Variant::Vector2(Vector2::new(x, 0.0)))
            .with_property("UVScale", Variant::Vector2(Vector2::new(0.5, 1.0)));
        let usage = |dom: &WeakDom| references(dom, &HashSet::new())[&IMAGE].role.unwrap();
        let alpha = image::RgbaImage::new(128, 128);
        dom.insert(folder, cut(0.0));
        dom.insert(folder, cut(0.0));
        assert_eq!(image_format(usage(&dom), &alpha), "bc3");
        let right = dom.insert(folder, cut(0.5));
        assert_eq!(usage(&dom), Role::Atlas);
        assert_eq!(image_format(usage(&dom), &alpha), "rgba8");
        dom.destroy(right);
        assert_eq!(usage(&dom), Role::Color);
        dom.insert(folder, cut(0.5));
        dom.insert(folder, InstanceBuilder::new("SurfaceAppearance").with_property("NormalMap", id()));
        assert_eq!(image_format(usage(&dom), &alpha), "bc5");
    }

    #[test]
    fn material_measurements_follow_tool_templates_and_survive_reuse() {
        use super::super::attribute;
        use rbx_dom_weak::types::{Content, Vector3};
        let mut dom = place();
        let storage = service(&mut dom, "ReplicatedStorage");
        let tool = dom.insert(storage, InstanceBuilder::new("Tool"));
        let id = |id| Variant::ContentId(format!("rbxassetid://{id}").into());
        let rough = Variant::Vector3(Vector3::new(0.1, 0.2, 0.3));
        let part = dom.insert(tool, InstanceBuilder::new("MeshPart")
            .with_property("MeshId", id(MESH))
            .with_property("Attributes", attributes(&[("Gloss", Variant::Float64(0.)), ("Rough", rough.clone())])));
        let skin = dom.insert(part, InstanceBuilder::new("SurfaceAppearance")
            .with_property("RoughnessMap", id(IMAGE))
            .with_property("ColorMap", id(IMAGE))
            .with_property("MetalnessMapContent", Variant::Content(Content::from_uri(format!("rbxassetid://{IMAGE}"))))
            .with_property("RoughnessScale", Variant::Float32(0.5))
            .with_property("NormalMap", id(ABSENT)));
        let sources = || vec![
            source(MESH, SourceKind::Mesh, mesh(2)),
            source(IMAGE, SourceKind::Texture, png(2, 2)),
        ];
        pack(&mut dom, sources(), &Options::default(), None).unwrap();
        let expected = Variant::Vector3(Vector3::new(2.25 / 255., -1., 4.5 / 255.));
        let check = |dom: &WeakDom| {
            let handle = dom.get_by_ref(part).unwrap();
            assert_eq!(attribute(handle, "NexaPBR"), Some(&expected));
            let color = rbx_dom_weak::types::Color3::new(4.5 / 255., 2.5 / 255., 90. / 255.);
            assert_eq!(attribute(handle, "NexaPBRColor"), Some(&Variant::Color3(color)));
            assert_eq!(attribute(handle, "NexaPBRLow"), Some(&Variant::Float64(0.)));
            assert_eq!(attribute(handle, "NexaPlanarFaces"), Some(&Variant::Float64(0.)));
            assert_eq!(attribute(handle, "Rough"), Some(&rough));
            assert_eq!(attribute(handle, "Gloss"), Some(&Variant::Float64(0.)));
            let s = dom.get_by_ref(skin).unwrap();
            assert_eq!(attribute(s, "NexaPBR"), Some(&expected));
            assert_eq!(s.properties.get(&"RoughnessMap".into()), Some(&id(IMAGE)));
        };
        check(&dom);
        // Simulate pre-measurement input. The first edit uses only stored bytes.
        for r in entries(&dom).iter().map(|e| e.module.referent()).collect::<Vec<_>>() {
            if let Some(Variant::Attributes(a)) = dom.get_by_ref_mut(r).unwrap().properties.get_mut(&"Attributes".into()) {
                a.remove("NexaMapSample");
                a.remove("NexaPlanarFaces");
            }
        }
        dom.get_by_ref_mut(skin).unwrap().properties.remove(&"Attributes".into());
        summarize_embedded(&mut dom);
        check(&dom);
        assert!(pack(&mut dom, sources(), &Options::default(), None).unwrap().assets.iter().all(|a| a.reused));
        check(&dom);
        // Detached models retain only observations of identical sources.
        let stores = stores(&dom);
        remove(&mut dom, stores);
        summarize_embedded(&mut dom);
        check(&dom);
        dom.get_by_ref_mut(part).unwrap().properties.insert("MeshId".into(), id(ABSENT));
        dom.get_by_ref_mut(skin).unwrap().properties.insert("RoughnessMap".into(), id(ABSENT));
        summarize_embedded(&mut dom);
        let handle = dom.get_by_ref(part).unwrap();
        assert!(attribute(handle, "NexaPlanarFaces").is_none() && attribute(handle, "NexaPBR").is_none());
        assert_eq!(attribute(handle, "Rough"), Some(&rough));
        assert_eq!(attribute(handle, "Gloss"), Some(&Variant::Float64(0.)));
        dom.get_by_ref_mut(part).unwrap().properties.insert("MeshId".into(), id(MESH));
        dom.get_by_ref_mut(skin).unwrap().properties.insert("RoughnessMap".into(), id(IMAGE));
        pack(&mut dom, sources(), &Options::default(), None).unwrap();
        check(&dom);
        dom.destroy(skin);
        summarize_embedded(&mut dom);
        assert!(attribute(dom.get_by_ref(part).unwrap(), "NexaPBR").is_none());
    }

    /// Mesh projection is an estimate separate from the artist's editable outline.
    #[test]
    fn replace_planar_measurement_without_overwriting_the_painted_outline() {
        let mut dom = place();
        let part = dom.descendants().find(|p| p.class == "MeshPart").unwrap().referent();
        let marks = "10".repeat(288);
        dom.get_by_ref_mut(part).unwrap().properties.insert(
            "Attributes".into(),
            Variant::Attributes(attributes(&[("Cover", Variant::String(marks.clone()))])),
        );
        let top = b"v 0 0 0\nv 2 0 0\nv 2 0 1\nv 1 0 1\nv 1 0 2\nv 0 0 2\nf 1 3 2\nf 1 4 3\nf 1 5 4\nf 1 6 5\n";
        let paint = |dom: &WeakDom| {
            let p = dom.descendants().find(|p| p.class == "MeshPart").unwrap();
            assert_eq!(text(p, "Cover"), Some(marks.as_str()));
            text(p, "NexaPlanarCover").unwrap().bytes().filter(|&b| b == b'1').count()
        };
        let options = Options::default();
        let sources = || vec![source(MESH, SourceKind::Mesh, top.to_vec())];
        pack(&mut dom, sources(), &options, None).unwrap();
        assert_eq!(paint(&dom), 432);
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let mut restored = rbx_binary::from_reader(bytes.as_slice()).unwrap();
        assert!(pack(&mut restored, sources(), &options, None).unwrap().assets[0].reused);
        assert_eq!(paint(&restored), 432);
        pack(&mut restored, vec![source(MESH, SourceKind::Mesh, mesh(2))], &options, None).unwrap();
        assert_eq!(paint(&restored), 0);
    }

    /// Interior hints must travel with the source mesh and keep no stale references.
    #[test]
    fn packed_interiors_follow_the_displayed_mesh_and_reject_old_geometry() {
        for class in ["ModuleScript", "LocalScript"] {
            verify_interior_reader(class);
        }
    }

    fn verify_interior_reader(class: &str) {
        let mut dom = place();
        let reader = dom.insert(
            dom.root_ref(),
            InstanceBuilder::new(class).with_property(
                "Attributes",
                Variant::Attributes(attributes(&[("NexaSolidReader", Variant::String("interior-v1".into()))])),
            ),
        );
        let user = dom.insert(reader, InstanceBuilder::new("StringValue").with_name("User"));
        let cube = || source(MESH, SourceKind::Mesh, b"v 0 0 0\nv 2 0 0\nv 2 2 0\nv 0 2 0\n\
            v 0 0 2\nv 2 0 2\nv 2 2 2\nv 0 2 2\n\
            f 1 4 3 2\nf 5 6 7 8\nf 1 2 6 5\nf 2 3 7 6\nf 3 4 8 7\nf 4 1 5 8\n".to_vec());
        let read = |dom: &WeakDom| {
            let rows = dom.get_by_ref(reader).unwrap().children();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0], user);
            let row = dom.get_by_ref(rows[1]).unwrap();
            let Some(Variant::String(uri)) = row.properties.get(&"Value".into()) else { panic!("missing mesh URI") };
            assert_eq!(text(row, "NexaInterior"), Some("interior-v1"));
            assert!(!text(row, "Cuboids").unwrap().is_empty());
            (uri.clone(), text(row, "Bounds").unwrap().to_owned())
        };
        let export = |dom: &mut WeakDom| pack(dom, vec![cube()], &Options::default(), None).unwrap().assets[0].reused;
        assert!(!export(&mut dom));
        let first = read(&dom);
        assert_eq!(first.0, format!("rbxassetid://{MESH}"));
        assert!(!first.1.is_empty());
        assert!(export(&mut dom));
        assert_eq!(read(&dom), first);
        let file = studio_file(&cube()).unwrap().unwrap();
        let name = file.name.clone();
        studio_copy(&mut dom, &[file]);
        let (uri, bounds) = read(&dom);
        assert!(uri.starts_with("rbxasset://") && uri.ends_with(&name));
        assert_eq!(bounds, first.1);
        pack(&mut dom, vec![source(MESH, SourceKind::Mesh, mesh(1))], &Options::default(), None).unwrap();
        assert_eq!(dom.get_by_ref(reader).unwrap().children(), &[user]);
    }

    /// Attributes come back from a binary place as BinaryString. The reader
    /// must still find every stored asset after a save and a load.
    #[test]
    fn packed_place_survives_a_binary_round_trip() {
        let mesh = mesh(2);
        let sound = wav();
        let mut dom = place();
        let sources = vec![
            source(MESH, SourceKind::Mesh, mesh.clone()),
            source(IMAGE, SourceKind::Texture, png(128, 64)),
            source(SOUND, SourceKind::Sound, sound.clone()),
        ];
        let report = pack(&mut dom, sources, &Options::default(), None).unwrap();
        assert_eq!(report.missing, vec![ABSENT.to_string()]);
        assert!(report.dropped.is_empty());
        assert!(report.heavy.is_empty());
        let packed_mesh = report.assets.iter().find(|a| a.kind == "mesh").unwrap();
        assert_eq!(packed_mesh.triangles, Some(2));

        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let loaded = crate::doc::Document::decode(&bytes).unwrap();
        let found = entries(&loaded);
        assert_eq!(found.len(), 3);
        for entry in &found {
            let data = asset_bytes(entry).unwrap();
            match entry.id {
                MESH => assert_eq!(data, mesh),
                SOUND => assert_eq!(data, sound),
                IMAGE => assert!(data.starts_with(b"DDS ")),
                other => panic!("unexpected id {other}"),
            }
        }
        let loaders = loaded.descendants().filter(|i| super::super::is_loader(i)).count();
        assert_eq!(loaders, 2);
    }

    /// A place that uses Studio addresses opens complete from its own store;
    /// an address it does not hold is missing and never becomes a Roblox id.
    #[test]
    fn studio_addresses_open_from_the_store() {
        use crate::embedded_assets::address;
        const ID: u64 = 8856789012345678;
        let stored = mesh(2);
        let sha: String = Sha256::digest(&stored).iter().map(|b| format!("{b:02x}")).collect();
        let uri = format!("rbxasset://nexa/{}", address::file_name(ID, &sha, "mesh").unwrap());
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let workspace = dom.insert(dom.root_ref(), InstanceBuilder::new("Workspace"));
        dom.insert(
            workspace,
            InstanceBuilder::new("MeshPart").with_property("MeshId", Variant::ContentId(uri.as_str().into())),
        );
        let report = pack(&mut dom, vec![source(ID, SourceKind::Mesh, stored.clone())], &Options::default(), None).unwrap();
        assert!(report.missing.is_empty());
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        crate::doc::Document::decode(&bytes).unwrap();
        assert_eq!(crate::assets::asset_ref(&uri).map(|a| a.id), Some(ID));
        assert_eq!(*crate::studio_vfs::read_uri(&uri).unwrap(), stored);
        assert_eq!(*crate::assets::content_blocking(&uri).unwrap(), stored);
        let other = uri.replace(&sha[..address::HASH], "ffffffffffffffff");
        for absent in [other.as_str(), "rbxasset://nexa/8856789012345679-0123456789abcdef.png", "rbxasset://nexa/x.png"] {
            assert_eq!(crate::assets::asset_ref(absent), None);
            assert!(crate::studio_vfs::read_uri(absent).is_none());
            assert!(crate::assets::content_blocking(absent).is_err());
        }
    }

    /// The copy for Studio refers to files, lists them once, holds no data and
    /// no loader; a repack of it gives the full place again and keeps uploads.
    #[test]
    fn studio_copy_and_back() {
        let sources = vec![
            source(MESH, SourceKind::Mesh, mesh(2)),
            source(IMAGE, SourceKind::Texture, png(64, 32)),
            source(SOUND, SourceKind::Sound, wav()),
        ];
        let mut dom = place();
        let scripts = service(&mut dom, "ServerScriptService");
        let code = format!("local a = \"rbxassetid://{IMAGE}\" local b = \"rbxassetid://\" .. {SOUND}");
        dom.insert(scripts, InstanceBuilder::new("Script").with_property("Source", Variant::String(code.clone())));
        pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
        let files: Vec<StudioFile> = sources.iter().map(|s| studio_file(s).unwrap().unwrap()).collect();
        assert_eq!(files[0].bytes, mesh(2));
        assert_eq!(files[1].bytes, png(64, 32));
        let mut other = WeakDom::new(InstanceBuilder::new("DataModel"));
        let scripts = service(&mut other, "ServerScriptService");
        other.insert(scripts, InstanceBuilder::new("Script").with_property("Source", Variant::String(format!("return {SOUND}"))));
        assert_eq!(studio_copy(&mut other, &files), vec![SOUND.to_string()]);
        assert!(studio_copy(&mut dom, &files).is_empty());
        let joiner = dom.descendants().find(|i| i.name == "NexaFiles").unwrap();
        assert!(matches!(joiner.properties.get(&"Source".into()), Some(Variant::String(s)) if s.contains(&files[2].name)));
        assert!(entries(&dom).is_empty());
        assert_eq!(dom.descendants().filter(|i| super::super::is_loader(i)).count(), 0);
        let part = dom.descendants().find(|i| i.class == "MeshPart").unwrap();
        let expected = format!("rbxasset://nexa/{}", files[0].name);
        assert!(matches!(part.properties.get(&"MeshId".into()), Some(Variant::ContentId(c)) if c.as_str() == expected));
        let script = dom.descendants().find(|i| i.class == "Script").unwrap();
        assert!(matches!(script.properties.get(&"Source".into()), Some(Variant::String(s)) if s.contains(&files[1].name)));

        let row = dom.descendants().find(|i| i.class == "Configuration" && i.name == MESH.to_string()).unwrap().referent();
        if let Some(Variant::Attributes(a)) = dom.get_by_ref_mut(row).unwrap().properties.get_mut(&"Attributes".into()) {
            a.insert("UploadedId".into(), Variant::String("123456".into()));
        }
        let report = pack(&mut dom, sources, &Options::default(), None).unwrap();
        assert_eq!(report.missing, vec![ABSENT.to_string()]);
        assert_eq!(entries(&dom).len(), 3);
        assert_eq!(dom.descendants().filter(|i| i.class == "Configuration" || i.name == "NexaFiles").count(), 0);
        let script = dom.descendants().find(|i| i.class == "Script" && i.name != "NexaAssetLoader").unwrap();
        assert!(matches!(script.properties.get(&"Source".into()), Some(Variant::String(s)) if *s == code));
        let stored = entries(&dom).into_iter().find(|e| e.id == MESH).unwrap();
        assert_eq!(text(stored.module, "UploadedId"), Some("123456"));
    }

    /// Loaders, stores and tables that a place holds inside each other come
    /// out once: destroying one a second time would end the program.
    #[test]
    fn stores_and_loaders_inside_each_other_are_removed() {
        let sources = vec![source(MESH, SourceKind::Mesh, mesh(1)), source(SOUND, SourceKind::Sound, wav())];
        let files: Vec<StudioFile> = sources.iter().map(|s| studio_file(s).unwrap().unwrap()).collect();
        let marked = |class: &str, name: &str, key: &str, value: Variant| {
            InstanceBuilder::new(class).with_name(name).with_property("Attributes", Variant::Attributes(attributes(&[(key, value)])))
        };
        let schema = |class: &str, name: &str, schema: &str| marked(class, name, "Schema", Variant::String(schema.into()));
        let loader = || marked("Script", "Loader", super::super::LOADER_ATTRIBUTE, Variant::Bool(true));
        let nest = |dom: &mut WeakDom| {
            for name in ["ServerStorage", "ReplicatedStorage"] {
                let top = service(dom, name);
                let inner = schema("Folder", STORE, SCHEMA).with_child(loader().with_child(loader()));
                dom.insert(top, schema("Folder", STORE, SCHEMA).with_child(inner).with_child(loader()));
                dom.insert(top, loader().with_child(schema("Folder", SOUND_STORE, SCHEMA)));
                let table = schema("Folder", STORE, studio::TABLE_SCHEMA);
                dom.insert(top, schema("Folder", STORE, studio::TABLE_SCHEMA).with_child(table));
            }
        };
        let mut dom = place();
        nest(&mut dom);
        pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
        assert_eq!(entries(&dom).len(), 2);
        nest(&mut dom);
        studio_copy(&mut dom, &files);
        assert!(entries(&dom).is_empty());
        assert_eq!(dom.descendants().filter(|i| super::super::is_loader(i)).count(), 0);
        nest(&mut dom);
        pack(&mut dom, sources, &Options::default(), None).unwrap();
        assert_eq!(entries(&dom).len(), 2);
    }

    /// A repack with the same sources keeps every module and drops removed ones.
    #[test]
    fn repack_reuses_unchanged_modules() {
        let mut dom = place();
        let first = vec![source(MESH, SourceKind::Mesh, mesh(1)), source(SOUND, SourceKind::Sound, wav())];
        pack(&mut dom, first, &Options::default(), None).unwrap();
        let again = vec![source(MESH, SourceKind::Mesh, mesh(1))];
        let report = pack(&mut dom, again, &Options::default(), None).unwrap();
        assert!(report.assets.iter().all(|a| a.reused));
        assert_eq!(report.assets[0].triangles, Some(1));
        assert_eq!(report.dropped, vec![SOUND.to_string()]);
        assert_eq!(entries(&dom).len(), 1);
    }

    /// Meshes over Roblox's EditableMesh limit are reported, not refused.
    #[test]
    fn heavy_meshes_are_reported() {
        let mut dom = place();
        let report = pack(&mut dom, vec![source(MESH, SourceKind::Mesh, mesh(MAX_TRIANGLES + 1))], &Options::default(), None).unwrap();
        assert_eq!(report.heavy, vec![MESH.to_string()]);
    }

    /// Many children on purpose: beyond 20, taking one away moves the last into its place.
    #[test]
    fn client_modules_come_before_the_scripts_that_require_them() {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let player = service(&mut dom, "StarterPlayer");
        let scripts = child(&mut dom, player, "StarterPlayerScripts");
        let made = |class: &str, name: &str| InstanceBuilder::new(class).with_name(name);
        for item in [
            made("LocalScript", "First"),
            made("ModuleScript", "Swim"),
            made("LocalScript", "Ocean"),
            made("ModuleScript", "Helper").with_child(made("LocalScript", "Inner")),
            made("Folder", "Parts"),
        ] {
            dom.insert(scripts, item);
        }
        for at in 0..24 {
            dom.insert(scripts, made("ModuleScript", &format!("M{at}")));
        }
        pack(&mut dom, vec![source(IMAGE, SourceKind::Texture, png(64, 64))], &Options { loader: true, texture_tier: 512 }, None).unwrap();
        let order = |dom: &WeakDom| -> Vec<String> {
            dom.get_by_ref(scripts).unwrap().children().iter().map(|&r| dom.get_by_ref(r).unwrap().name.to_string()).collect()
        };
        let modules = (0..24).map(|at| format!("M{at}"));
        let wanted: Vec<String> = ["Swim", "Parts"].map(String::from).into_iter().chain(modules).chain(["Helper", "First", "Ocean"].map(String::from)).collect();
        assert_eq!(order(&dom)[..wanted.len()], wanted);
        studio_copy(&mut dom, &[]);
        assert_eq!(order(&dom), wanted);
    }

    /// The copy for Studio has no SurfaceAppearance with a local picture: its
    /// part shows the colour picture itself and names a row, equal ones share
    /// one, and a repack of the saved copy gives every material back. A template that scripts clone keeps
    /// its place without its maps.
    #[test]
    fn studio_copy_keeps_materials_beside_the_parts() {
        use rbx_dom_weak::types::{Color3, Content, Enum as Item, Tags};
        let look = |id: u64| {
            let content = |id: u64| Variant::Content(Content::from_uri(format!("rbxassetid://{id}")));
            let mut tags = Tags::new();
            tags.push("Worn");
            InstanceBuilder::new("SurfaceAppearance")
                .with_name("Look")
                .with_property("ColorMapContent", content(id))
                .with_property("NormalMapContent", content(IMAGE))
                .with_property("OcclusionMapContent", content(IMAGE))
                .with_property("Roughness", Variant::Float32(0.2))
                .with_property("MetalnessScale", Variant::Float32(0.85))
                .with_property("SpecularWeight", Variant::Float32(0.8))
                .with_property("CoatWeight", Variant::Float32(0.6))
                .with_property("CoatColor", Variant::Color3(Color3::new(0.4, 0.5, 0.6)))
                .with_property("SurfaceSlot", Variant::Int32(1))
                .with_property("AlphaMode", Variant::Enum(Item::from_u32(1)))
                .with_property("Tags", Variant::Tags(tags))
                .with_property("Attributes", attributes(&[("Age", Variant::Float64(3.0))]))
        };
        let mut dom = place();
        let workspace = service(&mut dom, "Workspace");
        for id in [IMAGE, IMAGE, 1234] {
            let named = Variant::Attributes(attributes(&[("Mine", Variant::Bool(true))]));
            let part = InstanceBuilder::new("MeshPart").with_name("Worn").with_property("Attributes", named);
            dom.insert(workspace, part.with_child(look(id)));
        }
        // One for a script to clone.
        let storage = service(&mut dom, "ReplicatedStorage");
        dom.insert(storage, InstanceBuilder::new("Folder").with_name("Looks").with_child(look(IMAGE).with_name("Sea")));
        let sources = vec![source(IMAGE, SourceKind::Texture, png(2048, 64))];
        pack(&mut dom, sources.clone(), &Options::default(), None).unwrap();
        let looks = |dom: &WeakDom| {
            let found = dom.descendants().filter(|i| i.class == "SurfaceAppearance");
            found.map(|i| format!("{} {:?}", i.name, i.properties.iter().map(|p| format!("{p:?}")).collect::<std::collections::BTreeSet<_>>())).collect::<Vec<_>>()
        };
        let before = looks(&dom);
        let files: Vec<StudioFile> = sources.iter().map(|s| studio_file(s).unwrap().unwrap()).collect();
        studio_copy(&mut dom, &files);
        let left: Vec<_> = dom.descendants().filter(|i| i.class == "SurfaceAppearance").collect();
        assert!(left.len() == 1 && left[0].name == "Sea" && !left[0].properties.keys().any(|k| k.as_str().contains("Map")));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
        let mut dom = crate::doc::Document::decode(&bytes).unwrap();
        let address = format!("rbxasset://nexa/{}", files[0].name);
        let marks: Vec<_> = dom.descendants().filter_map(|i| Some((text(i, "NexaMaterial")?, i))).collect();
        assert_eq!(marks.iter().map(|m| m.0).collect::<Vec<_>>(), ["1", "1", "2", "3"]);
        assert!(matches!(marks[0].1.properties.get(&"TextureContent".into()), Some(Variant::Content(c)) if c.as_uri() == Some(address.as_str())));
        let folder = dom.descendants().find(|i| i.name == "NexaMaterials").unwrap();
        let row = folder.children().iter().filter_map(|&r| dom.get_by_ref(r)).find(|i| i.name == "2").unwrap();
        assert_eq!(text(row, "NormalMap"), Some(address.as_str()));
        assert_eq!(text(row, "OcclusionMap"), Some(address.as_str()));
        assert_eq!(number(row, "Roughness"), Some(f64::from(0.2f32)));
        assert_eq!(number(row, "MetalnessScale"), Some(f64::from(0.85f32)));
        assert_eq!(number(row, "SpecularWeight"), Some(f64::from(0.8f32)));
        assert_eq!(number(row, "CoatWeight"), Some(f64::from(0.6f32)));
        assert_eq!(number(row, "SurfaceSlot"), Some(1.));
        assert!(super::super::attribute(row, "Own_NexaPBR").is_some());
        assert!(super::super::attribute(marks[0].1, "NexaPBRColor").is_some());
        let image = dom.descendants().find(|i| i.class == "ModuleScript" && i.name == IMAGE.to_string()).unwrap();
        assert_eq!((number(image, "Width"), number(image, "Height")), (Some(1024.0), Some(32.0)));
        assert_eq!(crate::embedded_assets::payload(image).unwrap().len(), number(image, "Bytes").unwrap() as usize);
        let client = dom.descendants().find(|i| i.name == "NexaMaterialClient").unwrap();
        let client = text_of(client);
        assert!(client.contains("function Codec.decodeImage") && client.contains("GetInstanceAddedSignal") && !client.contains("CreateToolbar"));

        pack(&mut dom, sources, &Options::default(), None).unwrap();
        assert_eq!(looks(&dom), before);
        let worn: Vec<_> = dom.descendants().filter(|i| i.name == "Worn").collect();
        assert!(worn.iter().all(|i| super::super::attribute(i, "NexaMaterial").is_none() && super::super::attribute(i, "Mine").is_some()));
        assert_eq!(dom.descendants().filter(|i| i.name.starts_with("NexaMaterial")).count(), 0);
    }

    fn text_of(script: &rbx_dom_weak::Instance) -> &str {
        match script.properties.get(&"Source".into()) {
            Some(Variant::String(s)) => s,
            _ => "",
        }
    }

    fn written(dom: &WeakDom, xml: bool, spill: &Spill) -> Vec<u8> {
        let mut encoded = Vec::new();
        if xml {
            rbx_xml::to_writer_default(&mut encoded, dom, dom.root().children()).unwrap();
        } else {
            rbx_binary::to_writer(&mut encoded, dom, dom.root().children()).unwrap();
        }
        let mut out = Vec::new();
        let length = write_place(&encoded, xml, spill, &mut out).unwrap();
        assert_eq!(length, out.len() as u64);
        out
    }

    /// The text of the modules is base64, a quarter of which is no information.
    #[test]
    fn module_text_is_compressed_in_the_place() {
        let noise: Vec<u8> = (0u32..600_000).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8 ^ (i >> 7) as u8).collect();
        let mut sound = wav();
        sound.extend(&noise);
        let spill = Spill::create(&std::env::temp_dir()).unwrap();
        let mut dom = place();
        pack(&mut dom, vec![source(SOUND, SourceKind::Sound, sound.clone())], &Options::default(), Some(&spill)).unwrap();
        let place = written(&dom, false, &spill);
        assert!(place.len() < sound.len() * 11 / 10, "{} bytes for {}", place.len(), sound.len());
        let loaded = crate::doc::Document::decode(&place).unwrap();
        assert_eq!(asset_bytes(&entries(&loaded)[0]).unwrap(), sound);
    }

    /// A spilled pack, and a spilled repack that keeps every module, write
    /// binary and XML places holding the same files as an in-memory pack.
    #[test]
    fn spilled_pack_writes_the_same_store() {
        let sources = || {
            vec![
                source(MESH, SourceKind::Mesh, mesh(2)),
                source(IMAGE, SourceKind::Texture, png(1024, 512)),
                source(SOUND, SourceKind::Sound, wav()),
            ]
        };
        let mut plain = place();
        pack(&mut plain, sources(), &Options::default(), None).unwrap();
        let expected: Vec<(u64, Vec<u8>)> = entries(&plain).iter().map(|e| (e.id, asset_bytes(e).unwrap())).collect();
        for xml in [false, true] {
            let spill = Spill::create(&std::env::temp_dir()).unwrap();
            let mut dom = place();
            pack(&mut dom, sources(), &Options::default(), Some(&spill)).unwrap();
            let loaded = crate::doc::Document::decode(&written(&dom, xml, &spill)).unwrap();
            let found: Vec<(u64, Vec<u8>)> = entries(&loaded).iter().map(|e| (e.id, asset_bytes(e).unwrap())).collect();
            assert_eq!(found, expected);
            let copies = entries(&loaded).iter().find(|e| e.id == IMAGE).map(|e| e.module.children().len());
            assert_eq!(copies, Some(1));

            let again = Spill::create(&std::env::temp_dir()).unwrap();
            let mut repacked = loaded;
            let report = pack(&mut repacked, sources(), &Options::default(), Some(&again)).unwrap();
            assert!(report.assets.iter().all(|a| a.reused));
            let loaded = crate::doc::Document::decode(&written(&repacked, xml, &again)).unwrap();
            let found: Vec<(u64, Vec<u8>)> = entries(&loaded).iter().map(|e| (e.id, asset_bytes(e).unwrap())).collect();
            assert_eq!(found, expected);
        }
    }

    fn stored_bytes(dom: &WeakDom) -> Vec<u8> {
        let found = crate::embedded_assets::entries(dom);
        crate::embedded_assets::asset_bytes(found.iter().find(|e| e.id == MESH).unwrap()).unwrap()
    }

    /// An OBJ mesh is stored as FileMesh 2.00 with the same triangles, so the
    /// Studio loader can build it; FileMesh input is stored as it is.
    #[test]
    fn obj_meshes_are_stored_as_file_mesh() {
        let obj = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 0\nvt 0 0\nvt 1 0\nvt 0 1\nvt 1 1\nf 1/1 2/2 3/3\nf 2/2 4/4 3/3\n".to_vec();
        let mut dom = place();
        let report = pack(&mut dom, vec![source(MESH, SourceKind::Mesh, obj.clone())], &Options::default(), None).unwrap();
        assert_eq!(report.assets[0].triangles, Some(2));
        let stored = stored_bytes(&dom);
        assert!(loader_reads(&stored));
        assert_eq!(&stored[13..16], &[12, 0, 36]);
        assert_eq!(u32::from_le_bytes(stored[21..25].try_into().unwrap()), 2);
        let a = crate::mesh::parse(&obj).unwrap();
        let b = crate::mesh::parse(&stored).unwrap();
        assert_eq!(a.positions, b.positions);
        assert_eq!(a.uvs, b.uvs);
        assert_eq!(a.normals, b.normals);
        let mut dom = place();
        let v2 = mesh(3);
        pack(&mut dom, vec![source(MESH, SourceKind::Mesh, v2.clone())], &Options::default(), None).unwrap();
        assert_eq!(stored_bytes(&dom), v2);
    }
}
