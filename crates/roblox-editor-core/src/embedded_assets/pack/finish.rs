//! Build-time material measurements. Asset ids remain local to this DOM.
//! No installation, script evaluation or fetching happens here.

mod lamps;

use super::footprint::Footprint;

use super::super::{address, attribute, base64_encode, entries, number, payload, text, MAX_PAYLOAD};
use super::{asset_id, faces, Block, Part, MAX_TEXTURE};
use crate::doc::{enum_item_name, enum_u32, is_a};
use rbx_dom_weak::{
    types::{Attributes, Color3, Ref, Variant, Vector2, Vector3},
    Instance, WeakDom,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const MAP: &str = "NexaMapSample";
const MAP_SOURCE: &str = "NexaMapSource";
const COLOR: &str = "NexaMapColor";
const PBR: &str = "NexaPBR";
const ALBEDO: &str = "NexaPBRColor";
const LOW: &str = "NexaPBRLow";
const COVER: &str = "NexaPlanarCover";
const FACES: &str = "NexaPlanarFaces";
const MATERIAL_SOURCE: &str = "NexaPBRSource";
const FACE_SOURCE: &str = "NexaPlanarSource";

/// A picture can be used in more than one slot. Keep both measurements so
/// changing its use does not need new pixels. The mask uses NormalId bits.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Summary {
    Map {
        color: [f32; 3],
        slope: f32,
        low: f32,
        /// A store without the original image can recover only the encoded block values.
        #[serde(default)]
        from_blocks: bool,
    },
    Geometry { faces: u8, top: Option<Footprint> },
}

/// One sample per interval. Compute each pair of edges once per patch axis.
const STEPS: usize = 8;
fn spans(origin: u32, extent: u32) -> [(u32, u32); STEPS] {
    let mut result = [(0, 0); STEPS];
    let count = extent.min(STEPS as u32);
    let mut start = origin;
    for i in 0..count {
        let end = origin + (i + 1) * extent / count;
        result[i as usize] = (start, end - start);
        start = end;
    }
    result
}

impl Summary {
    pub(super) fn geometry(mesh: &crate::mesh::MeshData) -> Self {
        let faces = faces::planar_faces(mesh);
        Self::Geometry { faces, top: Footprint::measure(mesh, faces) }
    }

    pub(super) fn pixels((w, h): (u32, u32), rgba: &[u8]) -> Option<Self> {
        if w == 0 || h == 0 || w.max(h) > MAX_TEXTURE || rgba.len() != (w * h * 4) as usize {
            return None;
        }
        Some(Self::measure(w, h, false, |x, y| {
            let at = ((y * w + x) * 4) as usize;
            [rgba[at], rgba[at + 1], rgba[at + 2]]
        }))
    }

    fn measure(w: u32, h: u32, from_blocks: bool, sample: impl Fn(u32, u32) -> [u8; 3]) -> Self {
        // MirrorGround measures the smooth end of a surface over 32x32
        // patches of 8x8 samples. This keeps isolated pores from counting
        // as puddles. Sample before filtering the normals into mip levels.
        let (nx, ny) = (w.min(32), h.min(32));
        let mut patches = Vec::with_capacity((nx * ny) as usize);
        let mut sum = [0u32; 3];
        let mut count = 0;
        let mut slope = 0.;
        for j in 0..ny {
            let top = j * h / ny;
            let height = (j + 1) * h / ny - top;
            let rows = spans(top, height);
            let sy = height.min(STEPS as u32);
            for i in 0..nx {
                let left = i * w / nx;
                let width = (i + 1) * w / nx - left;
                let cols = spans(left, width);
                let sx = width.min(STEPS as u32);
                let red = sum[0];
                for y in 0..sy {
                    for x in 0..sx {
                        let (x0, dx) = cols[x as usize];
                        let (y0, dy) = rows[y as usize];
                        let col = x0 + (x + y + j) % dx;
                        let row = y0 + (2 * x + y + i) % dy;
                        let rgb = sample(col, row);
                        for c in 0..3 {
                            sum[c] += u32::from(rgb[c]);
                        }
                        // Squared tangent-space slope. As in MirrorGround,
                        // clamp z² near vertical edges of normal maps.
                        let u = f64::from(rgb[0]) / 127.5 - 1.;
                        let v = f64::from(rgb[1]) / 127.5 - 1.;
                        let xy = u * u + v * v;
                        slope += xy / (1. - xy).max(0.1);
                    }
                }
                count += sx * sy;
                patches.push((sum[0] - red) as f32 / (sx * sy * 255) as f32);
            }
        }
        let rank = (patches.len() * 3).div_ceil(100) - 1;
        let low = *patches.select_nth_unstable_by(rank, f32::total_cmp).1;
        let color = sum.map(|channel| channel as f32 / (count * 255) as f32);
        Self::Map { color, slope: (slope / f64::from(count)) as f32, low, from_blocks }
    }

    /// Bind the measurements to their input and method. A repack with the
    /// original image can replace a lossy estimate even if the file id is unchanged.
    pub(super) fn stamp(self, hash: Option<&str>, format: &str, size: Option<(u32, u32)>) -> Option<String> {
        let Self::Map { color: [r, g, b], slope, low, from_blocks } = self else { return None };
        let (w, h) = size?;
        let method = if from_blocks { "blocks-v2" } else { "pixels-v1" };
        Some(fingerprint(
            &[Some(method), Some(hash.filter(|v| !v.is_empty())?), Some(format)],
            &[w as f32, h as f32, r, g, b, low, slope].map(Some),
        ))
    }

    pub(super) fn properties(self, stamp: Option<String>, mut emit: impl FnMut(&'static str, Variant)) {
        match self {
            Self::Map { color: [r, g, b], slope, low, .. } => {
                emit(COLOR, Variant::Color3(Color3::new(r, g, b)));
                emit(MAP, Variant::Vector2(Vector2::new(low, slope)));
                if let Some(stamp) = stamp {
                    emit(MAP_SOURCE, source_attribute(&stamp));
                }
            }
            Self::Geometry { faces, top } => {
                emit(FACES, Variant::Float64(f64::from(faces)));
                emit(COVER, top.map_or(Variant::Bool(false), |value| source_attribute(&value.marks())));
            }
        }
    }

    pub(super) fn store(self, dom: &mut WeakDom, module: Ref) {
        let stamp = dom.get_by_ref(module).and_then(|m| {
            self.stamp(text(m, "Sha256"), text(m, "Format")?, map_size(m))
        });
        self.properties(stamp, |key, value| set(dom, module, key, Some(value)));
    }

    /// Source measurements precede compression. Reuse the same fitted
    /// dimensions as the stored image, including for older cache entries.
    fn original(bytes: &[u8], size: (u32, u32)) -> Option<Self> {
        let decoded = image::load_from_memory(bytes).ok()?;
        let level = super::fit(decoded.to_rgba8(), size.0.max(size.1));
        if level.dimensions() != size {
            return None;
        }
        Self::pixels(size, level.as_raw())
    }

    pub(super) fn cached(format: &str, main: &Part, original: &[u8]) -> Option<Self> {
        if main.bytes > MAX_PAYLOAD || (main.size.is_none() && format != "mesh") {
            return None;
        }
        if let Some(map) = main.size.and_then(|size| Self::original(original, size)) {
            return Some(map);
        }
        let raw = zstd::bulk::decompress(&main.compressed, main.bytes).ok()?;
        Self::legacy(format, main.size, &raw)
    }

    pub(super) fn module(m: &Instance, original: Option<&[u8]>, read: impl FnOnce() -> Option<Vec<u8>>) -> Option<Self> {
        let format = text(m, "Format")?;
        let size = if format == "mesh" {
            if let Some(v) = number(m, FACES).filter(|v| (0.0..=63.).contains(v) && v.fract() == 0.) {
                let faces = v as u8;
                if let Some(top) = text(m, COVER).and_then(Footprint::read) {
                    return Some(Self::Geometry { faces, top: Some(top) });
                }
                if attribute(m, COVER) == Some(&Variant::Bool(false)) {
                    return Some(Self::Geometry { faces, top: None });
                }
            }
            None
        } else {
            let size = map_size(m)?;
            let blocks = matches!(format, "bc1" | "bc3" | "bc4" | "bc5");
            if let (Some(tag), Some(Variant::Vector2(v)), Some(Variant::Color3(c))) =
                (text(m, MAP_SOURCE), attribute(m, MAP), attribute(m, COLOR))
            {
                let color = [c.r, c.g, c.b];
                if (0.0..=1.).contains(&v.x) && (0.0..=20.).contains(&v.y) && color.iter().all(|c| (0.0..=1.).contains(c)) {
                    for from_blocks in [false, true] {
                        if from_blocks && (!blocks || original.is_some()) { break; }
                        let map = Self::Map { color, slope: v.y, low: v.x, from_blocks };
                        if map.stamp(text(m, "Sha256"), format, Some(size)).as_deref() == Some(tag) {
                            return Some(map);
                        }
                    }
                }
            }
            // Reproduce the pre-compression measurement when the supplied
            // file is available. A retained picture contains only stored blocks.
            if blocks {
                if let Some(map) = original.and_then(|bytes| Self::original(bytes, size)) {
                    return Some(map);
                }
            }
            Some(size)
        };
        Self::legacy(format, size, &read()?)
    }

    fn legacy(format: &str, size: Option<(u32, u32)>, raw: &[u8]) -> Option<Self> {
        if format == "mesh" {
            return Some(Self::geometry(&crate::mesh::parse(raw).ok()?));
        }
        let (w, h) = size?;
        if w == 0 || h == 0 || w.max(h) > MAX_TEXTURE {
            return None;
        }
        let codec = match format {
            "rgba8" => return Self::pixels((w, h), raw),
            "bc1" => Block::Bc1,
            "bc3" => Block::Bc3,
            "bc4" => Block::Bc4,
            "bc5" => Block::Bc5,
            _ => return None,
        };
        if raw.len() != codec.size(w, h) {
            return None;
        }
        // Keep the same full-resolution sample coordinates as the original.
        // A second sampling grid can select different features of the map.
        let stride = w.div_ceil(4);
        let step = codec.block_bytes();
        Some(Self::measure(w, h, true, |x, y| {
            let at = ((y / 4) * stride + x / 4) as usize * step;
            crate::texture::sample_bc(codec, &raw[at..at + step], (y % 4 * 4 + x % 4) as usize)
        }))
    }
}

fn map_size(m: &Instance) -> Option<(u32, u32)> {
    let side = |name| {
        let n = number(m, name)?;
        ((1.0..=f64::from(MAX_TEXTURE)).contains(&n) && n.fract() == 0.0).then_some(n as u32)
    };
    Some((side("Width")?, side("Height")?))
}

pub(super) fn set(dom: &mut WeakDom, r: Ref, key: &str, value: Option<Variant>) {
    let Some(inst) = dom.get_by_ref_mut(r) else { return };
    if attribute(inst, key) == value.as_ref() {
        return;
    }
    if !inst.properties.contains_key(&"Attributes".into()) {
        inst.properties.insert("Attributes".into(), Variant::Attributes(Attributes::new()));
    }
    if let Some(Variant::Attributes(a)) = inst.properties.get_mut(&"Attributes".into()) {
        if let Some(value) = value {
            a.insert(key.to_owned(), value);
        } else {
            a.remove(key);
        }
    }
}

pub(super) fn uri<'a>(inst: &'a Instance, keys: [&str; 2]) -> Option<&'a str> {
    keys.into_iter().find_map(|key| {
        match inst.properties.get(&key.into())? {
            Variant::Content(c) => c.as_uri(),
            Variant::ContentId(c) => Some(c.as_str()),
            Variant::String(s) => Some(s.as_str()),
            _ => None,
        }
        .filter(|s| !s.is_empty())
    })
}

fn scalar(inst: &Instance, key: &str) -> Option<f32> {
    let value = match inst.properties.get(&key.into())? {
        Variant::Float32(f) => *f,
        Variant::Float64(f) => *f as f32,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

#[derive(Default)]
struct Measurements<'a> {
    assets: HashMap<u64, &'a Instance>,
    sampled: HashMap<Ref, Option<Summary>>,
}

/// Negative components mark absent roughness, squared normal slope and
/// metalness. Keep albedo untinted so part and material tints stay editable.
#[derive(Default)]
struct Material {
    pbr: Option<Vector3>,
    color: Option<Color3>,
    low: Option<f32>,
    source: Option<String>,
}

impl Material {
    fn changes(&self, inst: &Instance, changes: &mut Vec<(Ref, &'static str, Option<Variant>)>) {
        let previous = text(inst, MATERIAL_SOURCE);
        if previous.is_none() && self.source.is_none() {
            return;
        }
        if previous != self.source.as_deref() {
            changes.push((inst.referent(), MATERIAL_SOURCE, self.source.as_deref().map(source_attribute)));
        }
        for (key, value) in [
            (PBR, self.pbr.map(Variant::Vector3)),
            (ALBEDO, self.color.map(Variant::Color3)),
            (LOW, self.low.map(|v| Variant::Float64(f64::from(v)))),
        ] {
            if value.as_ref() != attribute(inst, key) {
                changes.push((inst.referent(), key, value));
            }
        }
    }
}

/// Attribute strings deserialize as BinaryString. Use that representation
/// from the start so repeated packs also deduplicate identical Studio rows.
fn source_attribute(value: &str) -> Variant {
    Variant::BinaryString(value.as_bytes().to_vec().into())
}

/// Track which inputs produced the cached data without copying asset URLs
/// onto replicated parts. An absent slot must differ from a changed slot.
fn fingerprint(maps: &[Option<&str>], controls: &[Option<f32>]) -> String {
    let mut digest = Sha256::new();
    for uri in maps {
        let bytes = uri.unwrap_or_default().as_bytes();
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    }
    for value in controls {
        digest.update(value.map(f32::to_bits).unwrap_or(u32::MAX).to_le_bytes());
    }
    base64_encode(&digest.finalize())
}

impl Measurements<'_> {
    fn lookup(&mut self, uri: &str) -> Option<Summary> {
        let m = *self.assets.get(&asset_id(uri)?)?;
        if let Some(address) = address::parse(uri) {
            if !text(m, "Sha256")?.starts_with(address.hash) {
                return None;
            }
        }
        *self.sampled.entry(m.referent()).or_insert_with(|| Summary::module(m, None, || payload(m).ok()))
    }

    fn material(&mut self, inst: &Instance) -> Material {
        let rough_map = uri(inst, ["RoughnessMapContent", "RoughnessMap"]);
        let metal_map = uri(inst, ["MetalnessMapContent", "MetalnessMap"]);
        let normal_map = uri(inst, ["NormalMapContent", "NormalMap"]);
        let color_map = uri(inst, ["ColorMapContent", "ColorMap"]);
        let rough = scalar(inst, "Roughness");
        let metal = scalar(inst, "Metalness");
        let rough_scale = scalar(inst, "RoughnessScale");
        let metal_scale = scalar(inst, "MetalnessScale");
        let source = fingerprint(&[rough_map, metal_map, normal_map, color_map], &[rough, metal, rough_scale, metal_scale]);
        let mut channel = |map: Option<&str>, value: Option<f32>, scale: Option<f32>| {
            let Some(uri) = map else {
                return (value.map(|f| f.clamp(0., 1.)), None);
            };
            let Some(Summary::Map { color, low, .. }) = self.lookup(uri) else { return (None, None) };
            let multiplier = scale.unwrap_or(1.);
            let scaled = |v: f32| Some((v * multiplier).clamp(0., 1.));
            (scaled(color[0]), scaled(low))
        };
        let (mut rough, mut low) = channel(rough_map, rough, rough_scale);
        let (mut metal, _) = channel(metal_map, metal, metal_scale);
        let mut slope = match normal_map.and_then(|s| self.lookup(s)) {
            Some(Summary::Map { slope, .. }) => Some(slope),
            _ => None,
        };
        let mut color = match color_map.and_then(|s| self.lookup(s)) {
            Some(Summary::Map { color: [r, g, b], .. }) => Some(Color3::new(r, g, b)),
            _ => None,
        };
        // A standalone model may travel without its place's store. Reuse
        // measurements only for unchanged references with no module here.
        if text(inst, MATERIAL_SOURCE) == Some(source.as_str()) {
            let missing = |map: Option<&str>| map.and_then(asset_id).is_some_and(|id| !self.assets.contains_key(&id));
            let unit = |f: f32| (0.0..=1.).contains(&f).then_some(f);
            if let Some(Variant::Vector3(old)) = attribute(inst, PBR) {
                if missing(rough_map) {
                    rough = unit(old.x);
                    low = number(inst, LOW).and_then(|f| unit(f as f32));
                }
                if missing(metal_map) {
                    metal = unit(old.z);
                }
                if missing(normal_map) && (0.0..=20.).contains(&old.y) {
                    slope = Some(old.y);
                }
            }
            if let Some(Variant::Color3(old)) = attribute(inst, ALBEDO) {
                if missing(color_map) && [old.r, old.g, old.b].into_iter().all(|c| unit(c).is_some()) {
                    color = Some(*old);
                }
            }
        }
        let pbr = rough.or(slope).or(metal).map(|_| Vector3::new(rough.unwrap_or(-1.), slope.unwrap_or(-1.), metal.unwrap_or(-1.)));
        let source = (pbr.is_some() || color.is_some()).then_some(source);
        Material { pbr, color, low, source }
    }
}

fn material_enum(inst: &Instance, key: &str) -> u32 {
    enum_u32(inst.properties.get(&key.into()).cloned()).unwrap_or(256)
}

fn name<'a>(inst: &'a Instance, key: &str) -> Option<&'a str> {
    match inst.properties.get(&key.into())? {
        Variant::String(s) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

/// Expose the same material on a template, an equipped tool and a world part.
/// Copy the result to the part before Studio replaces its SurfaceAppearance.
/// Only directly referenced maps and meshes are inspected in an old store.
///
/// Reserved export attributes are `NexaPBR` (roughness, squared slope,
/// metalness), `NexaPBRColor` (untinted), `NexaPBRLow`, `NexaPBRSource`,
/// `NexaPlanarFaces`, `NexaPlanarCover`, `NexaPlanarSource` and `NexaLampSource`. Source tags identify
/// generated values. Authored Lamps, Rough, Gloss, Pane and NoMirror remain untouched.
pub fn summarize_embedded(dom: &mut WeakDom) {
    summarize_packed(dom, None);
}

pub(super) fn summarize_packed(dom: &mut WeakDom, spill: Option<&super::Spill>) {
    let mut samples = Measurements::default();
    for entry in entries(dom) {
        samples.assets.insert(entry.id, entry.module);
    }
    let mut materials = HashMap::new();
    let mut changes = Vec::new();
    for i in dom.descendants().filter(|i| matches!(i.class.as_str(), "MaterialVariant" | "SurfaceAppearance")) {
        let material = samples.material(i);
        material.changes(i, &mut changes);
        materials.insert(i.referent(), material);
    }
    let mut variants = HashMap::new();
    let mut overrides = HashMap::new();
    if let Some(service) = dom.root().children().iter().filter_map(|r| dom.get_by_ref(*r)).find(|i| i.class == "MaterialService") {
        for i in dom.descendants_of(service.referent()).filter(|i| i.class == "MaterialVariant") {
            let base = material_enum(i, "BaseMaterial");
            variants.entry((base, i.name.as_str())).or_insert(i.referent());
            overrides.entry(base).or_insert_with(|| name(service, &format!("{}Name", enum_item_name("Material", base)?)));
        }
    }
    let empty = Material::default();
    let mut lamps = lamps::Survey::new(spill);
    for part in dom.descendants().filter(|p| is_a(&p.class, "BasePart")) {
        let r = part.referent();
        let surface = part.children().iter().find(|child| dom.get_by_ref(**child).is_some_and(|i| i.class == "SurfaceAppearance"));
        let owner = surface.or_else(|| {
            let base = material_enum(part, "Material");
            let variant = name(part, "MaterialVariant").or_else(|| *overrides.get(&base)?)?;
            variants.get(&(base, variant))
        });
        if owner.is_some() || attribute(part, "NexaMaterial").is_none() {
            let material = owner.and_then(|r| materials.get(r)).unwrap_or(&empty);
            material.changes(part, &mut changes);
        }
        if part.class == "MeshPart" {
            lamps.measure(part, surface.and_then(|r| dom.get_by_ref(*r)), &samples.assets, &mut changes);
            let mesh = uri(part, ["MeshContent", "MeshId"]);
            let previous = text(part, FACE_SOURCE);
            let (mask, source, cover) = match mesh.and_then(|s| samples.lookup(s)) {
                Some(Summary::Geometry {faces, top}) => (
                    Some(Variant::Float64(f64::from(faces))),
                    Some(fingerprint(&[mesh], &[])),
                    top.filter(|outline| !outline.full()).map(|outline| source_attribute(&outline.marks())),
                ),
                _ if previous.is_none() => continue,
                _ if mesh.and_then(asset_id).is_some_and(|id| !samples.assets.contains_key(&id))
                    && previous == Some(fingerprint(&[mesh], &[]).as_str()) =>
                {
                    continue
                }
                _ => (None, None, None),
            };
            if cover.as_ref() != attribute(part, COVER) {
                changes.push((r, COVER, cover));
            }
            if previous != source.as_deref() {
                changes.push((r, FACE_SOURCE, source.as_deref().map(source_attribute)));
            }
            if mask.as_ref() != attribute(part, FACES) {
                changes.push((r, FACES, mask));
            }
        }
    }
    for (module, summary) in samples.sampled {
        if let Some(summary) = summary {
            summary.store(dom, module);
        }
    }
    for (r, key, value) in changes {
        set(dom, r, key, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::block;
    use rbx_dom_weak::{types::Enum, InstanceBuilder};

    #[test]
    fn leaves_untagged_metadata_and_author_controls_alone() {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let attrs = super::super::attributes(&[
            (PBR, Variant::Vector3(Vector3::new(0.1, 0., 0.8))),
            (FACES, Variant::Float64(4.)),
            ("NoMirror", Variant::Bool(true)),
            ("Gloss", Variant::Float64(0.)),
        ]);
        let part = dom.insert(dom.root_ref(), InstanceBuilder::new("MeshPart").with_property("Attributes", attrs.clone()));
        summarize_embedded(&mut dom);
        assert_eq!(dom.get_by_ref(part).unwrap().properties.get(&"Attributes".into()), Some(&Variant::Attributes(attrs)));
    }

    #[test]
    fn material_variants_follow_base_name_and_overrides() {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let service = dom.insert(dom.root_ref(), InstanceBuilder::new("MaterialService").with_property("PlasticName", "Polish"));
        let variant = |base, value| {
            InstanceBuilder::new("MaterialVariant")
                .with_name("Polish")
                .with_property("BaseMaterial", Enum::from_u32(base))
                .with_property("Metalness", Variant::Float32(value))
        };
        let folder = dom.insert(service, InstanceBuilder::new("Folder"));
        let steel = dom.insert(folder, variant(1088, 1.));
        dom.insert(folder, variant(256, 0.25));
        let part = dom.insert(
            dom.root_ref(),
            InstanceBuilder::new("Part").with_property("Material", Enum::from_u32(1088)).with_property("MaterialVariant", "Polish"),
        );
        let implicit = dom.insert(dom.root_ref(), InstanceBuilder::new("Part"));
        let missing = dom.insert(dom.root_ref(), InstanceBuilder::new("Part").with_property("MaterialVariant", "Other"));
        summarize_embedded(&mut dom);
        let measurement = |r| attribute(dom.get_by_ref(r).unwrap(), PBR).cloned();
        assert_eq!(measurement(steel), Some(Variant::Vector3(Vector3::new(-1., -1., 1.))));
        assert_eq!(measurement(part), measurement(steel));
        assert_eq!(measurement(implicit), Some(Variant::Vector3(Vector3::new(-1., -1., 0.25))));
        assert_eq!(measurement(missing), None);
    }

    #[test]
    fn periodic_roughness_averages_each_patch_before_finding_low_values() {
        let pixels = image::RgbaImage::from_fn(512, 512, |x, y| {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            image::Rgba([v, 0, 255, 255])
        });
        let Some(Summary::Map { color, low, .. }) = Summary::pixels(pixels.dimensions(), pixels.as_raw()) else { panic!() };
        assert_eq!(color, [0.5, 0., 1.]);
        assert_eq!(low, 0.5);
    }

    #[test]
    fn block_summaries_match_decoded_pixels() {
        for (name, codec) in [("bc1", Block::Bc1), ("bc3", Block::Bc3), ("bc4", Block::Bc4), ("bc5", Block::Bc5)] {
            for (w, h) in [(1, 1), (1, 801), (938, 5), (67, 109), (753, 641)] {
                let mut state = 0u8;
                let raw: Vec<_> = (0..codec.size(w, h)).map(|_| {
                    state = state.wrapping_mul(13).wrapping_add(17);
                    state
                }).collect();
                let image = crate::texture::decode(&block::dds(codec, w, h, &raw)).unwrap();
                let Some(Summary::Map { color, slope, low, .. }) = Summary::pixels((w, h), &image.pixels) else { panic!() };
                assert_eq!(Summary::legacy(name, Some((w, h)), &raw), Some(Summary::Map { color, slope, low, from_blocks: true }));
            }
        }
    }

    fn measured_map(format: &str, (w, h): (u32, u32)) -> (WeakDom, Ref) {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let module = dom.insert(dom.root_ref(), InstanceBuilder::new("ModuleScript"));
        for (key, value) in [
            ("Format", Variant::String(format.into())),
            ("Width", Variant::Float64(f64::from(w))),
            ("Height", Variant::Float64(f64::from(h))),
            ("Sha256", Variant::String("initial".into())),
        ] {
            set(&mut dom, module, key, Some(value));
        }
        (dom, module)
    }

    #[test]
    fn map_statistics_follow_the_input_and_measurement() {
        let size = (2, 2);
        let raw = [128, 128, 255, 255].repeat(4);
        let expected = Summary::pixels(size, &raw).unwrap();
        let (mut dom, r) = measured_map("rgba8", size);
        // A legacy writer put red-channel deviation in the slope field.
        let stale = Variant::Vector2(Vector2::new(0.5, 0.));
        set(&mut dom, r, MAP, Some(stale.clone()));
        set(&mut dom, r, COLOR, Some(Variant::Color3(Color3::new(0.5, 0.5, 1.))));
        let read = |dom: &WeakDom| Summary::module(dom.get_by_ref(r).unwrap(), None, || Some(raw.clone()));
        assert_eq!(read(&dom), Some(expected));
        expected.store(&mut dom, r);
        assert_eq!(Summary::module(dom.get_by_ref(r).unwrap(), None, || panic!("warm read")), Some(expected));
        for (key, value) in [
            (MAP, Some(stale)),
            (COLOR, None),
            ("Sha256", Some(Variant::String("revised".into()))),
            (MAP_SOURCE, Some(Variant::String("old method".into()))),
        ] {
            set(&mut dom, r, key, value);
            assert!(Summary::module(dom.get_by_ref(r).unwrap(), None, || None).is_none());
            assert_eq!(read(&dom), Some(expected));
            expected.store(&mut dom, r);
        }
    }

    #[test]
    fn original_pixels_supersede_block_estimates() {
        let size = (9, 7);
        let image = image::RgbaImage::from_fn(size.0, size.1, |x, y| image::Rgba([(x * y) as u8, 128, 230, 255]));
        let expected = Summary::pixels(size, image.as_raw()).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let (mut dom, r) = measured_map("bc5", size);
        let blocks = block::encode(Block::Bc5, image.as_raw(), size.0, size.1);
        let estimate = Summary::module(dom.get_by_ref(r).unwrap(), None, || Some(blocks)).unwrap();
        assert!(matches!(estimate, Summary::Map { from_blocks: true, .. }));
        estimate.store(&mut dom, r);
        let measured = |dom: &WeakDom, source| Summary::module(dom.get_by_ref(r).unwrap(), source, || panic!("warm read"));
        assert_eq!(measured(&dom, None), Some(estimate));
        assert_eq!(measured(&dom, Some(png.get_ref())), Some(expected));
        expected.store(&mut dom, r);
        assert_eq!(measured(&dom, None), Some(expected));
        assert_eq!(measured(&dom, Some(&[])), Some(expected));
    }

    #[test]
    fn legacy_normal_blocks_keep_variation_and_reject_bad_lengths() {
        let size = (1024, 16);
        let pixels = [204, 128, 230, 255].repeat((size.0 * size.1) as usize);
        let raw = block::encode(Block::Bc5, &pixels, size.0, size.1);
        let Some(Summary::Map { color, slope, low, .. }) = Summary::legacy("bc5", Some(size), &raw) else { panic!() };
        assert!((color[0] - 0.8).abs() < 1e-5);
        assert_eq!(color[0], low);
        assert!((slope - 0.5625).abs() < 1e-4);
        assert!(Summary::legacy("bc5", Some(size), &raw[1..]).is_none());
        assert!(Summary::legacy("rgba8", Some((u32::MAX, 1)), &[]).is_none());
    }
}
