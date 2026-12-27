//! Emissive surfaces are measured before Studio moves their materials into
//! a separate table. The offline builder intentionally has no installed assets.

mod faces;
#[cfg(test)]
mod tests;

use super::{address, asset_id, attribute, fingerprint, number, scalar, source_attribute, text, uri, MAX_TEXTURE};
use crate::embedded_assets::{asset_bytes, entry, pack::Spill};
use crate::texture::Rgba;
use glam::Vec3;
use rbx_dom_weak::{
    types::{Color3, Ref, Variant},
    Instance,
};
use std::{collections::HashMap, rc::Rc};

const LAMPS: &str = "Lamps";
const SOURCE: &str = "NexaLampSource";

// Match the installer checksum to distinguish a hand-edited list from the
// one we wrote. Asset identities and material inputs use the finish fingerprint.
fn checksum(value: &str) -> u32 {
    value
        .bytes()
        .fold(5381u32, |sum, b| sum.wrapping_mul(33).wrapping_add(u32::from(b)))
}

fn valid(value: &str) -> bool {
    !value.is_empty()
        && value.split(';').all(|row| {
            let mut fields = row.split_ascii_whitespace();
            (0..15).all(|i| {
                fields
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .is_some_and(|v| v.is_finite() && (i < 3 || v >= 0.))
            }) && fields.next().is_none()
        })
}

fn tint(surface: &Instance, key: &str) -> Option<Vec3> {
    let c = match surface.properties.get(&key.into()) {
        Some(Variant::Color3(c)) => *c,
        Some(Variant::Color3uint8(c)) => Color3::from(*c),
        None => return Some(Vec3::ONE),
        _ => return None,
    };
    let rgb = Vec3::new(c.r, c.g, c.b);
    (rgb.is_finite() && rgb.min_element() >= 0. && rgb.max_element() <= 1.).then_some(rgb)
}

struct Surface<'a> {
    maps: [&'a str; 3],
    size: Vec3,
    tint: Vec3,
    strength: f32,
}

impl<'a> Surface<'a> {
    fn read(part: &'a Instance, skin: &'a Instance) -> Option<Self> {
        let maps = [
            uri(part, ["MeshContent", "MeshId"])?,
            uri(skin, ["ColorMapContent", "ColorMap"])?,
            uri(skin, ["EmissiveMaskContent", "EmissiveMask"])?,
        ];
        let size = crate::doc::vec3_of(
            part.properties
                .get(&"Size".into())
                .or_else(|| part.properties.get(&"size".into()))
                .cloned(),
        )?;
        let strength = if skin.properties.contains_key(&"EmissiveStrength".into()) {
            scalar(skin, "EmissiveStrength")?
        } else {
            1.
        };
        let tint = tint(skin, "Color")? * tint(skin, "EmissiveTint")?;
        (size.is_finite() && size.min_element() > 0. && size.max_element() < crate::mech::STREAM_FOCUS_LIMIT && strength > 0.).then_some(
            Self {
                maps,
                size,
                tint,
                strength,
            },
        )
    }

    fn key(&self) -> String {
        let [x, y, z] = self.size.to_array();
        let [r, g, b] = self.tint.to_array();
        fingerprint(
            &self.maps.map(Some),
            &[Some(x), Some(y), Some(z), Some(r), Some(g), Some(b), Some(self.strength)],
        )
    }
}

/// Cache 256-square maps and repeated parts within this one save. The byte
/// and sample budgets bound total decode work even for unrelated materials.
pub(super) struct Survey<'a> {
    spill: Option<&'a Spill>,
    images: HashMap<Ref, Option<Rc<Rgba>>>,
    lists: HashMap<String, Option<String>>,
    bytes: usize,
    samples: usize,
}

impl<'a> Survey<'a> {
    pub(super) fn new(spill: Option<&'a Spill>) -> Self {
        Self {
            spill,
            images: HashMap::new(),
            lists: HashMap::new(),
            bytes: 512 << 20,
            samples: 32 << 20,
        }
    }

    fn read(&mut self, module: &Instance) -> Option<Vec<u8>> {
        const LIMIT: usize = MAX_TEXTURE as usize * MAX_TEXTURE as usize * 4;
        let bytes = number(module, "Bytes")?;
        if !(1.0..=LIMIT as f64).contains(&bytes) || bytes.fract() != 0. {
            return None;
        }
        self.bytes = self.bytes.checked_sub(bytes as usize)?;
        let Variant::String(source) = module.properties.get(&"Source".into())? else {
            return None;
        };
        if source.len() > 2 * LIMIT {
            return None;
        }
        let mut full;
        let module = if let Some(spill) = self.spill {
            let body = spill.source(source, 2 * LIMIT)?;
            full = module.clone();
            full.properties.insert("Source".into(), Variant::String(body));
            &full
        } else {
            module
        };
        asset_bytes(&entry(module)?).ok()
    }

    fn picture(&mut self, module: &Instance) -> Option<Rc<Rgba>> {
        let key = module.referent();
        if let Some(picture) = self.images.get(&key) {
            return picture.clone();
        }
        if self.images.len() >= 128 {
            self.images.clear();
        }
        self.images.insert(key, None);
        let file = self.read(module)?;
        let (w, h) = crate::texture::size(&file)?;
        if w.min(h) == 0 || w.max(h) > MAX_TEXTURE {
            return None;
        }
        self.bytes = self.bytes.checked_sub((w * h * 4) as usize)?;
        let image = crate::texture::decode(&file).ok()?;
        let (width, height) = (image.width.min(256), image.height.min(256));
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                let offset = ((y * image.height / height * image.width + x * image.width / width) * 4) as usize;
                pixels.extend_from_slice(&image.pixels[offset..offset + 4]);
            }
        }
        let picture = Rc::new(Rgba { width, height, pixels });
        self.images.insert(key, Some(picture.clone()));
        Some(picture)
    }

    fn list(&mut self, surface: &Surface, [shape, color, mask]: [&Instance; 3]) -> Option<String> {
        let color = self.picture(color)?;
        let mask = self.picture(mask)?;
        let mesh = crate::mesh::parse(&self.read(shape)?).ok()?;
        faces::measure(surface, &mesh, &color, &mask, &mut self.samples)
    }

    pub(super) fn measure(
        &mut self,
        part: &Instance,
        skin: Option<&Instance>,
        modules: &HashMap<u64, &Instance>,
        changes: &mut Vec<(Ref, &'static str, Option<Variant>)>,
    ) {
        let old = text(part, LAMPS);
        let mark = text(part, SOURCE);
        let owned = mark
            .and_then(|mark| mark.rsplit_once(' '))
            .and_then(|(key, sum)| (sum.parse::<u32>().ok()? == checksum(old?)).then_some(key));
        let id = part.referent();
        if old.is_some_and(valid) && owned.is_none() {
            // Authored initially, or edited by hand after our last save.
            if mark.is_some() {
                changes.push((id, SOURCE, None));
            }
            return;
        }
        if skin.is_none() && attribute(part, "NexaMaterial").is_some() {
            return;
        }
        let result = (|| {
            let surface = Surface::read(part, skin?)?;
            let input = surface.key();
            // Standalone models may be travelling without their store. Keep
            // measurements only while the original references and controls match.
            let detached = modules.is_empty() && owned.is_some_and(|tag| tag.starts_with(&format!("v1 {input} ")));
            let editor = owned.is_some_and(|tag| tag.starts_with("editor "));
            let asset = |uri: &str, kind: &str| {
                let m = *modules.get(&asset_id(uri)?)?;
                if text(m, "Kind")? != kind
                    || address::parse(uri).is_some_and(|a| !text(m, "Sha256").is_some_and(|h| h.starts_with(a.hash)))
                {
                    return None;
                }
                Some(m)
            };
            let [mesh, color, mask] = surface.maps;
            let (Some(mesh), Some(color), Some(mask)) = (asset(mesh, "mesh"), asset(color, "image"), asset(mask, "image")) else {
                return (detached || editor).then_some(());
            };
            let identity = [mesh, color, mask].map(|m| text(m, "Sha256"));
            let format = [mesh, color, mask].map(|m| text(m, "Format"));
            let dims = [color, mask].map(|m| ["Width", "Height"].map(|key| number(m, key).map(|v| v as f32)));
            let revision = fingerprint(&[identity, format].concat(), &dims.concat());
            let key = format!("v1 {input} {revision}");
            if owned == Some(&key) && identity.iter().all(Option::is_some) && old.is_some_and(|s| s.is_empty() || valid(s)) {
                return Some(());
            }
            if !self.lists.contains_key(&key) {
                let list = self.list(&surface, [mesh, color, mask]);
                self.lists.insert(key.clone(), list);
            }
            let list = self.lists.get(&key)?.as_deref()?;
            let tag = format!("{key} {}", checksum(list));
            if old != Some(list) {
                changes.push((id, LAMPS, Some(source_attribute(list))));
            }
            if mark != Some(&tag) {
                changes.push((id, SOURCE, Some(source_attribute(&tag))));
            }
            Some(())
        })();
        if result.is_none() && mark.is_some() {
            changes.push((id, SOURCE, None));
            changes.push((id, LAMPS, None));
        }
    }
}
