//! Build-time material measurements. Asset ids remain local to this DOM.
//! No installation, script evaluation or fetching happens here.

mod lamps;

use super::super::{address, attribute, base64_encode, entries, number, payload, text, MAX_PAYLOAD};
use super::{asset_id, block, faces, Block, Part, MAX_TEXTURE, MIN_LEVEL};
use crate::doc::{enum_item_name, enum_u32, is_a};
use rbx_dom_weak::{
    types::{Attributes, Color3, Ref, Variant, Vector2, Vector3},
    Instance, WeakDom,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const MAP: &str = "NexaMapSample";
const COLOR: &str = "NexaMapColor";
const PBR: &str = "NexaPBR";
const ALBEDO: &str = "NexaPBRColor";
const LOW: &str = "NexaPBRLow";
const FACES: &str = "NexaPlanarFaces";
const MATERIAL_SOURCE: &str = "NexaPBRSource";
const FACE_SOURCE: &str = "NexaPlanarSource";

/// A picture can be used in more than one slot. Keep both measurements so
/// changing its use does not need new pixels. The mask uses NormalId bits.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) enum Summary {
    Map { color: [f32; 3], slope: f32, low: f32 },
    Faces(u8),
}

/// One sample per interval. Vary the offset on both axes so repeated grout,
/// weave or checker patterns do not always land on the same texel or block.
fn pick(index: u32, count: u32, extent: u32, phase: u32) -> u32 {
    let first = index * extent / count;
    let end = (index + 1) * extent / count;
    first + phase % (end - first)
}

impl Summary {
    pub(super) fn pixels((w, h): (u32, u32), rgba: &[u8]) -> Option<Self> {
        if w == 0 || h == 0 || w.max(h) > MAX_TEXTURE || rgba.len() != (w * h * 4) as usize {
            return None;
        }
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
            let sy = height.min(8);
            for i in 0..nx {
                let left = i * w / nx;
                let width = (i + 1) * w / nx - left;
                let sx = width.min(8);
                let red = sum[0];
                for y in 0..sy {
                    for x in 0..sx {
                        let col = left + pick(x, sx, width, x + y + j);
                        let row = top + pick(y, sy, height, 2 * x + y + i);
                        let at = ((row * w + col) * 4) as usize;
                        for c in 0..3 {
                            sum[c] += u32::from(rgba[at + c]);
                        }
                        // Squared tangent-space slope. As in MirrorGround,
                        // clamp z² near vertical edges of normal maps.
                        let u = f64::from(rgba[at]) / 127.5 - 1.;
                        let v = f64::from(rgba[at + 1]) / 127.5 - 1.;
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
        Some(Self::Map { color, slope: (slope / f64::from(count)) as f32, low })
    }

    pub(super) fn properties(self, mut emit: impl FnMut(&'static str, Variant)) {
        match self {
            Self::Map { color: [r, g, b], slope, low } => {
                emit(COLOR, Variant::Color3(Color3::new(r, g, b)));
                emit(MAP, Variant::Vector2(Vector2::new(low, slope)));
            }
            Self::Faces(bits) => emit(FACES, Variant::Float64(f64::from(bits))),
        }
    }

    pub(super) fn store(self, dom: &mut WeakDom, module: Ref) {
        self.properties(|key, value| set(dom, module, key, Some(value)));
    }

    pub(super) fn cached(format: &str, main: &Part) -> Option<Self> {
        if main.bytes > MAX_PAYLOAD || (main.size.is_none() && format != "mesh") {
            return None;
        }
        let raw = zstd::bulk::decompress(&main.compressed, main.bytes).ok()?;
        Self::legacy(format, main.size, &raw)
    }

    pub(super) fn module(m: &Instance, read: impl FnOnce() -> Option<Vec<u8>>) -> Option<Self> {
        let format = text(m, "Format")?;
        let size = if format == "mesh" {
            if let Some(v) = number(m, FACES).filter(|v| (0.0..=63.).contains(v) && v.fract() == 0.) {
                return Some(Self::Faces(v as u8));
            }
            None
        } else {
            if let (Some(Variant::Vector2(v)), Some(Variant::Color3(c))) = (attribute(m, MAP), attribute(m, COLOR)) {
                let color = [c.r, c.g, c.b];
                if (0.0..=1.).contains(&v.x) && (0.0..=20.).contains(&v.y) && color.iter().all(|c| (0.0..=1.).contains(c)) {
                    return Some(Self::Map { color, slope: v.y, low: v.x });
                }
            }
            Some((number(m, "Width")? as u32, number(m, "Height")? as u32))
        };
        Self::legacy(format, size, &read()?)
    }

    fn legacy(format: &str, size: Option<(u32, u32)>, raw: &[u8]) -> Option<Self> {
        if format == "mesh" {
            return Some(Self::Faces(faces::planar_faces(&crate::mesh::parse(raw).ok()?)));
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
        // An older store has no measurements. Read full-detail 4x4 blocks
        // evenly across the image, bounding the decoded scratch size to a mip.
        let (sw, sh) = (w.min(MIN_LEVEL), h.min(MIN_LEVEL));
        let mut sampled = Vec::new();
        let data = if (sw, sh) == (w, h) {
            raw
        } else {
            sampled.reserve(codec.size(sw, sh));
            let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
            let (nx, ny) = (sw.div_ceil(4), sh.div_ceil(4));
            let step = codec.block_bytes();
            for y in 0..ny {
                for x in 0..nx {
                    let col = pick(x, nx, bw, x + y);
                    let row = pick(y, ny, bh, 2 * x + y);
                    let offset = (row * bw + col) as usize * step;
                    sampled.extend_from_slice(&raw[offset..offset + step]);
                }
            }
            &sampled
        };
        let image = crate::texture::decode(&block::dds(codec, sw, sh, data)).ok()?;
        Self::pixels((sw, sh), &image.pixels)
    }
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
        *self.sampled.entry(m.referent()).or_insert_with(|| Summary::module(m, || payload(m).ok()))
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
/// `NexaPlanarFaces`, `NexaPlanarSource` and `NexaLampSource`. Source tags identify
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
            let (mask, source) = match mesh.and_then(|s| samples.lookup(s)) {
                Some(Summary::Faces(bits)) => (Some(Variant::Float64(f64::from(bits))), Some(fingerprint(&[mesh], &[]))),
                _ if previous.is_none() => continue,
                _ if mesh.and_then(asset_id).is_some_and(|id| !samples.assets.contains_key(&id))
                    && previous == Some(fingerprint(&[mesh], &[]).as_str()) =>
                {
                    continue
                }
                _ => (None, None),
            };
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
    fn legacy_normal_blocks_keep_variation_and_reject_bad_lengths() {
        let size = (1024, 16);
        let pixels = [204, 128, 230, 255].repeat((size.0 * size.1) as usize);
        let raw = block::encode(Block::Bc5, &pixels, size.0, size.1);
        let Some(Summary::Map { color, slope, low }) = Summary::legacy("bc5", Some(size), &raw) else { panic!() };
        assert!((color[0] - 0.8).abs() < 1e-5);
        assert_eq!(color[0], low);
        assert!((slope - 0.5625).abs() < 1e-4);
        assert!(Summary::legacy("bc5", Some(size), &raw[1..]).is_none());
        assert!(Summary::legacy("rgba8", Some((u32::MAX, 1)), &[]).is_none());
    }
}
