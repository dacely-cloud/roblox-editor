//! Openly licensed files for Roblox's font families, for players without
//! Studio's content folder (the browser preview, the offline desktop player).
//!
//! `assets/fonts/faces.tsv` names the file for each face and
//! `assets/fonts/files.tsv` each file's asset ID, checksum, licence and
//! source. The files aren't compiled in: a face that text uses is asked of
//! the host as a missing asset, once, and text is drawn in the nearest face
//! that is here until it arrives. The IDs are the player's own, not
//! Roblox's; only a host that serves `assets/fonts` answers them.

use roblox_editor_core::studio_vfs;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock, Mutex};

const FAMILIES: &str = "rbxasset://fonts/families/";
const SCHEME: &str = "openfont://";
/// The icons of the player's own interface, compiled in.
const ICONS: &str = "openfont://icons";

struct Face {
    weight: u32,
    italic: bool,
    asset: u64,
    /// Ascent and line height in ems, when the file's own differ from those
    /// of the face Roblox draws.
    metrics: Option<(f32, f32)>,
}

struct Table {
    faces: Vec<Face>,
    /// Rows of `faces` for a family name.
    families: HashMap<&'static str, Vec<usize>>,
}

fn rows(text: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
    text.lines().filter(|line| !line.is_empty() && !line.starts_with('#')).map(|line| line.split('\t').collect())
}

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let files: HashMap<&str, u64> = rows(include_str!("../../../assets/fonts/files.tsv"))
        .filter_map(|row| Some((*row.get(1)?, row.first()?.parse().ok()?)))
        .collect();
    let mut table = Table { faces: Vec::new(), families: HashMap::new() };
    for row in rows(include_str!("../../../assets/fonts/faces.tsv")) {
        let [family, weight, style, file, metrics @ ..] = row.as_slice() else { continue };
        let (Ok(weight), Some(&asset)) = (weight.parse(), files.get(file)) else { continue };
        let metrics = match metrics {
            [ascent, line] => ascent.parse().ok().zip(line.parse().ok()),
            _ => None,
        };
        table.families.entry(family).or_default().push(table.faces.len());
        table.faces.push(Face { weight, italic: *style == "italic", asset, metrics });
    }
    table
});

/// Whether text in this Roblox family file is drawn with an open font instead.
pub fn stands_in(family: &str) -> bool {
    if family == crate::ti::CORE_ICONS {
        return true;
    }
    let drawn = crate::font_enum::drawn_family(family);
    let name = drawn.strip_prefix(FAMILIES).and_then(|file| file.strip_suffix(".json"));
    name.is_some_and(|name| TABLE.families.contains_key(name))
}

/// The nearest open face that is here for a Roblox family file, as an ID for
/// [`bytes`]. The nearest of all is asked of the host when it isn't here yet.
pub(crate) fn face(family: &str, weight: u32, italic: bool) -> Option<String> {
    if family == crate::ti::CORE_ICONS {
        return Some(ICONS.to_string());
    }
    let family = family.strip_prefix(FAMILIES)?.strip_suffix(".json")?;
    let mut order = TABLE.families.get(family)?.clone();
    order.sort_by_key(|&row| {
        let face = &TABLE.faces[row];
        face.weight.abs_diff(weight) + if face.italic != italic { 1000 } else { 0 }
    });
    // Only the nearest face is requested: read_rbx_asset reports a miss.
    let nearest = *order.first()?;
    let row = if studio_vfs::read_rbx_asset(TABLE.faces[nearest].asset).is_some() {
        nearest
    } else {
        order.into_iter().find(|&row| studio_vfs::cached_rbx_asset(TABLE.faces[row].asset).is_some())?
    };
    Some(format!("{SCHEME}{row}"))
}

/// The font file of an ID [`face`] returned, with Roblox's line metrics.
pub(crate) fn bytes(id: &str) -> Option<Arc<Vec<u8>>> {
    if id == ICONS {
        return Some(crate::ti::outline_font());
    }
    let face = TABLE.faces.get(id.strip_prefix(SCHEME)?.parse::<usize>().ok()?)?;
    let bytes = studio_vfs::cached_rbx_asset(face.asset)?;
    Some(match face.metrics {
        Some((ascent, line)) => Arc::new(with_line_metrics(&bytes, ascent, line)?),
        None => bytes,
    })
}

/// Whether `id` came from [`face`].
pub(crate) fn is_face(id: &str) -> bool {
    id.starts_with(SCHEME)
}

/// Open font files that have arrived so far: a change means text drawn in a
/// stand-in may have its own face now. Asked every frame, so files are looked
/// up only after an asset was stored.
pub(crate) fn arrived() -> usize {
    static SEEN: Mutex<(u64, BTreeSet<u64>)> = Mutex::new((0, BTreeSet::new()));
    let inserts = studio_vfs::rbx_asset_inserts();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.0 != inserts {
        seen.0 = inserts;
        seen.1.extend(TABLE.faces.iter().map(|f| f.asset).filter(|&id| studio_vfs::cached_rbx_asset(id).is_some()));
    }
    seen.1.len()
}

/// A copy of an sfnt file whose hhea and OS/2 tables give `ascent` and `line`
/// (ems) as its ascent and whole line height. None for a damaged file.
fn with_line_metrics(font: &[u8], ascent: f32, line: f32) -> Option<Vec<u8>> {
    let u16_at = |at: usize| Some(u16::from_be_bytes(font.get(at..at + 2)?.try_into().ok()?));
    let table = |tag: &[u8; 4]| {
        (0..u16_at(4)? as usize).map(|i| 12 + i * 16).find_map(|at| {
            let record = font.get(at..at + 16)?;
            (record[..4] == *tag).then(|| u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as usize)
        })
    };
    let em = u16_at(table(b"head")? + 18)? as f32;
    let up = (ascent * em).round() as i16;
    let down = ((line - ascent) * em).round() as i16;
    let mut out = font.to_vec();
    let mut set = |at: usize, value: i16| {
        out.get_mut(at..at + 2).map(|slot| slot.copy_from_slice(&value.to_be_bytes()))
    };
    let hhea = table(b"hhea")?;
    let os2 = table(b"OS/2")?;
    // hhea ascender, descender, lineGap; OS/2 sTypo* and usWin*.
    for (at, value) in [
        (hhea + 4, up), (hhea + 6, -down), (hhea + 8, 0),
        (os2 + 68, up), (os2 + 70, -down), (os2 + 72, 0),
        (os2 + 74, up), (os2 + 76, down),
    ] {
        set(at, value)?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn folder() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts")
    }

    #[test]
    fn every_listed_file_is_the_one_shipped_with_its_licence() {
        let mut ids = std::collections::HashSet::new();
        for row in rows(include_str!("../../../assets/fonts/files.tsv")) {
            let [id, file, bytes, sha, licence, notice, source] = row[..] else { panic!("{row:?}") };
            let data = std::fs::read(folder().join(file)).unwrap();
            assert_eq!(data.len().to_string(), bytes, "{file}");
            assert_eq!(format!("{:x}", Sha256::digest(&data)), sha, "{file}");
            assert!(id.len() == 16 && id.starts_with("87") && ids.insert(id), "{file}");
            assert!(!licence.is_empty() && source.starts_with("http"), "{file}");
            assert!(folder().join("licenses").join(notice).metadata().unwrap().len() > 500, "{file}");
        }
    }

    #[test]
    fn every_font_enum_item_has_an_open_face() {
        for value in 0..=51 {
            let font = crate::font_enum::face_of_enum(value).unwrap();
            let family = crate::font_enum::drawn_family(&font.family);
            let name = family.strip_prefix(FAMILIES).unwrap().strip_suffix(".json").unwrap();
            assert!(TABLE.families.contains_key(name), "Enum.Font {value}: {name}");
            assert!(stands_in(&font.family), "{}", font.family);
        }
        assert!(stands_in(crate::ti::CORE_ICONS));
        assert!(!stands_in("rbxasset://fonts/families/NoSuchFont.json"));
        assert_eq!(TABLE.faces.len(), rows(include_str!("../../../assets/fonts/faces.tsv")).count());
    }

    #[test]
    fn the_nearest_face_here_stands_in_until_the_wanted_one_arrives() {
        let id = |file: &str| -> u64 {
            rows(include_str!("../../../assets/fonts/files.tsv")).find(|r| r[1] == file).unwrap()[0].parse().unwrap()
        };
        let family = "rbxasset://fonts/families/Sarpanch.json";
        assert_eq!(face(family, 700, false), None);
        let give = |file: &str| {
            studio_vfs::insert_rbx_asset(id(file), Arc::new(std::fs::read(folder().join(file)).unwrap()));
        };
        let before = arrived();
        give("Sarpanch-Regular.ttf");
        let stand_in = face(family, 700, false).unwrap();
        give("Sarpanch-Bold.ttf");
        assert_ne!(face(family, 700, false).unwrap(), stand_in);
        assert_eq!(face(family, 400, false).unwrap(), stand_in);
        assert_eq!(arrived(), before + 2);
        assert_eq!(face("rbxassetid://12187365364", 400, false), None);
    }

    #[test]
    fn line_metrics_replace_the_files_own() {
        let font = std::fs::read(folder().join("PressStart2P-Regular.ttf")).unwrap();
        let row = |data: Vec<u8>| {
            let mut fonts = egui::FontDefinitions::empty();
            fonts.font_data.insert("f".into(), Arc::new(egui::FontData::from_owned(data)));
            fonts.families.insert(egui::FontFamily::Proportional, vec!["f".into()]);
            let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), fonts);
            fonts.with_pixels_per_point(1.0).row_height(&egui::FontId::proportional(100.0))
        };
        assert!((row(font.clone()) - 100.0).abs() < 1.0);
        assert!((row(with_line_metrics(&font, 1.5, 1.8339).unwrap()) - 183.4).abs() < 1.0);
        assert_eq!(with_line_metrics(&font[..40], 1.5, 1.8), None);
    }
}
