//! Studio draws a MeshPart's TextureContent directly until its SurfaceAppearance
//! arrives, ignoring the part color. Give that texture the same tint on opaque
//! pictures. The material's original map and Color stay editable.

mod mirrors;
#[cfg(test)]
mod tests;

pub(super) use mirrors::remove_mirrors;
use super::super::{asset_id, occlusion, references, MIN_LEVEL};
use super::super::Spill;
use super::pieces::Pieces;
use super::{address, complete, fit, hex, materials, pieces, source_hashes, stores, studio_file_from, Source, StudioFile, LOCAL_ID};
use image::{DynamicImage, ImageFormat, RgbImage};
use rbx_dom_weak::{
    types::{Attributes, Ref, Variant},
    WeakDom,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Cursor;

// Separate from generated skies (8.8) and wet covers (8.9), in the range of
// exact Luau integers. Each distinct PNG has a stable name across exports.
fn preview_id(hash: &str) -> Option<u64> {
    let prefix = u64::from_str_radix(hash.get(..16)?, 16).ok()?;
    Some(8_700_000_000_000_000 + prefix % 100_000_000_000_000)
}

// All four AlphaModes tint the raw RGB equally when the map is fully opaque.
// Keep the exact tint as the grouping key, including non-byte authored values.
fn tint(row: &Attributes) -> Option<(u64, [u32; 3])> {
    let Variant::String(uri) = row.get("ColorMap")? else { return None };
    let id = asset_id(uri).filter(|&id| id >= LOCAL_ID)?;
    let Variant::Color3(c) = row.get("Color")? else { return None };
    let rgb = [c.r, c.g, c.b];
    (rgb != [1.0; 3] && rgb.iter().all(|v| (0.0..=1.0).contains(v))).then(|| (id, rgb.map(f32::to_bits)))
}

fn opaque_source(bytes: &[u8]) -> Option<DynamicImage> {
    let image = image::load_from_memory(bytes).ok()?;
    match &image {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageRgb8(_) => {}
        DynamicImage::ImageLumaA8(rgba) if rgba.pixels().all(|px| px[1] == 255) => {}
        DynamicImage::ImageRgba8(rgba) if rgba.pixels().all(|px| px[3] == 255) => {}
        _ => return None,
    }
    Some(image)
}

fn preview_image(image: DynamicImage) -> RgbImage {
    // Match the small image level already made for Play. Check opacity before
    // resizing so even a single masked texel rules out a flat preview.
    DynamicImage::ImageRgba8(fit(image.into_rgba8(), MIN_LEVEL)).into_rgb8()
}

/// Studio substitutes a raw texture while it creates each appearance.
/// Inspect just the images in those slots, before writing any tint variant.
fn texture_ids(dom: &WeakDom) -> HashSet<u64> {
    dom.descendants()
        .filter(|part| part.class == "MeshPart")
        .flat_map(|part| {
            ["TextureContent", "TextureID"].into_iter().filter_map(move |key| {
                materials::uri(part.properties.get(&key.into())?).and_then(asset_id)
            })
        })
        .collect()
}

fn tinted(image: &RgbImage, tint: [u32; 3]) -> Result<StudioFile, String> {
    let rgb = tint.map(f32::from_bits);
    let mut picture = image.clone();
    for px in picture.pixels_mut() {
        for (v, factor) in px.0.iter_mut().zip(rgb) {
            *v = (f32::from(*v) * factor).round() as u8;
        }
    }
    let mut out = Cursor::new(Vec::new());
    picture
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|e| format!("material preview: {e}"))?;
    let bytes = out.into_inner();
    let source_sha256 = hex(&bytes);
    let id = preview_id(&source_sha256).expect("SHA-256 prefix");
    let name = address::file_name(id, &source_sha256, "png").expect("PNG with a SHA-256 digest");
    Ok(StudioFile {
        id,
        kind: "image",
        name,
        bytes,
        source_sha256,
    })
}

/// Writes one file at a time for the Studio ZIP and converts the packed place
/// to use those files. Returns the same loose references as `studio_copy`.
pub fn write_studio_files(
    dom: &mut WeakDom,
    sources: Vec<Source>,
    write: impl FnMut(&StudioFile) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    Ok(write_studio_kit(dom, sources, &BTreeMap::new(), None, write)?.loose)
}

/// What the copy for Studio turned out to be.
pub struct StudioKit {
    /// References that no script can be followed to, as `studio_copy` returns.
    pub loose: Vec<String>,
    /// What it shows in pieces, and how sharp its materials are there.
    pub pieces: Pieces,
}

/// Also mirror the host's optional rigid R15 meshes. The player instantiates
/// them after the document loads. Only reflected variants enter the ZIP.
pub fn write_studio_kit(
    dom: &mut WeakDom,
    mut sources: Vec<Source>,
    avatar_meshes: &BTreeMap<u64, String>,
    spill: Option<&Spill>,
    mut write: impl FnMut(&StudioFile) -> Result<(), String>,
) -> Result<StudioKit, String> {
    let mut stored = source_hashes(dom);
    // The player samples a single opaque mesh. Make the complementary
    // shell and water shapes only here, after the packed place is written.
    // Register only new in-memory bytes produced in this pass. Each
    // authored source is still checked against the original packed hash.
    let water: HashSet<_> = super::super::wet::prepare_studio_covers(dom, &mut sources).into_iter().collect();
    for source in sources.iter().filter(|s| water.contains(&s.id)) {
        if let super::super::Input::Bytes(data) = &source.input {
            stored.insert(source.id, hex(data));
        }
    }
    // A repack may supply the previous ZIP's files. After give_back removed
    // the preview textures, keep any that an authored object still uses.
    let used = references(dom, &stores(dom).into_iter().collect());
    let mut mirrors = mirrors::Catalog::new(dom);
    let previous: HashSet<_> = sources
        .iter()
        .filter_map(|s| {
            let hash = stored.get(&s.id)?;
            (s.kind.name() == "image" && !used.contains_key(&s.id) && preview_id(hash) == Some(s.id)).then_some(s.id)
        })
        .collect();
    let mut wanted = HashMap::<u64, BTreeMap<[u32; 3], Vec<Ref>>>::new();
    let mut pieces = pieces::Catalog::new(dom);
    let mut rows = Vec::new();
    let materials = materials::take(dom, |part, row| {
        rows.push((part, row.clone()));
        if let Some((id, color)) = tint(row) {
            wanted.entry(id).or_default().entry(color).or_default().push(part);
        }
    });
    for (part, row) in rows {
        pieces.add(dom, part, &row);
    }
    let readers = occlusion::targets(dom);
    let textures = if readers.is_empty() { HashSet::new() } else { texture_ids(dom) };
    let mut files = Vec::new();
    let mut emit = |mut file: StudioFile| -> Result<(), String> {
        write(&file)?;
        file.bytes = Vec::new();
        files.push(file);
        Ok(())
    };
    let mut generated = HashMap::new();
    let mut seen = HashSet::new();
    for source in sources.iter().filter(|s| seen.insert(s.id)) {
        let Some(file) = studio_file_from(source, Some(dom))? else { continue };
        // pack() removed these Studio-only files from its own copy of the
        // inputs. The kit writer receives the full original list again.
        if !stored.contains_key(&file.id) && !used.contains_key(&file.id) && (mirrors::is_variant(&file) || pieces::is_piece(&file)) {
            continue;
        }
        if stored.get(&file.id) != Some(&file.source_sha256) {
            return Err(format!("asset {} changed while the place was packed", file.id));
        }
        if previous.contains(&file.id) {
            continue;
        }
        if let Some(variant) = mirrors.add(dom, &file, |id| used.contains_key(&id) || stored.contains_key(&id)) {
            emit(variant)?;
        }
        for piece in pieces.mesh(dom, &file, |id| used.contains_key(&id) || stored.contains_key(&id))? {
            emit(piece)?;
        }
        let colors = wanted.remove(&file.id);
        let mapped = textures.contains(&file.id);
        let picture = if file.kind == "image" && (mapped || colors.is_some()) {
            opaque_source(&file.bytes)
        } else {
            None
        };
        if mapped && picture.is_some() {
            occlusion::add_texture(dom, &readers, file.id);
        }
        emit(file)?;
        let Some((colors, picture)) = colors.zip(picture) else { continue };
        let image = preview_image(picture);
        for (color, parts) in colors {
            let preview = tinted(&image, color)?;
            let id = preview.id;
            // Never replace an authored asset or resolve a missing reference
            // with an unrelated preview in the event of an ID collision.
            if used.contains_key(&id) || (stored.contains_key(&id) && !previous.contains(&id)) {
                continue;
            }
            if let Some(hash) = generated.get(&id) {
                if hash != &preview.source_sha256 {
                    continue;
                }
            } else {
                generated.insert(id, preview.source_sha256.clone());
                emit(preview)?;
                // The generated texture is written as RGB, without an alpha plane.
                if !readers.is_empty() {
                    occlusion::add_texture(dom, &readers, id);
                }
            }
            let uri = format!("rbxassetid://{id}");
            for part in parts {
                materials::set_texture(dom, part, &uri);
            }
        }
    }
    for (&id, encoded) in avatar_meshes {
        if stored.contains_key(&id) {
            continue;
        }
        if let Some(variant) = mirrors.add_body(dom, id, encoded, |id| used.contains_key(&id) || stored.contains_key(&id)) {
            emit(variant)?;
        }
    }
    let (folders, pieces) = pieces.finish(&sources, spill)?;
    let materials = materials.map(|folder| folder.with_children(folders));
    Ok(StudioKit { loose: complete(dom, &files, materials), pieces })
}
