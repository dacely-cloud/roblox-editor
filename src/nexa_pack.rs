//! `--nexa-pack`: writes a place's models, pictures and sounds into the
//! place itself (`roblox_editor_core::embedded_assets`), so one file opens
//! complete in Roblox Studio and in the Nexa players without uploading.
//!
//! Reads one JSON request on stdin and prints one JSON reply:
//! `{"input": "/abs/Game.rbxl", "output": "/abs/Out.rbxl",
//!   "assets": [{"id": "88...", "kind": "mesh|texture|sprite|flipbook|sound",
//!   "path": "/abs/file", "priority": 0, "maxSize": 2048}],
//!   "loader": true, "textureTier": 1024, "kit": "/abs/Game-Studio.zip"}`
//!
//! `kit` is a ZIP with the edit-mode Studio plugin and a README that says
//! what works where.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use roblox_editor_core::doc::{DocKind, Document};
use roblox_editor_core::embedded_assets::pack::{self, Input, Options, Source, SourceKind, Spill};
use serde::Deserialize;
use serde_json::{json, Value};

const REQUEST_BYTES: usize = 4 * 1024 * 1024;
/// Largest input place, and largest place this writes.
const PLACE_BYTES: usize = 128 * 1024 * 1024;
/// Largest written place; leaves room under the 128 MiB readers.
const OUTPUT_BYTES: usize = 120 * 1024 * 1024;
const ASSET_BYTES: u64 = 64 * 1024 * 1024;
const TOTAL_ASSET_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ASSETS: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Asset {
    id: String,
    kind: String,
    path: PathBuf,
    #[serde(default)]
    priority: u8,
    max_size: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Request {
    input: PathBuf,
    output: PathBuf,
    #[serde(default)]
    assets: Vec<Asset>,
    #[serde(default = "yes")]
    loader: bool,
    texture_tier: Option<u32>,
    kit: Option<PathBuf>,
}

fn yes() -> bool {
    true
}

fn place_path(path: &Path) -> Result<bool, String> {
    if !path.is_absolute() {
        return Err("Use absolute file paths".into());
    }
    match Document::kind_for(path) {
        Some((DocKind::Place, xml)) => Ok(xml),
        _ => Err(format!("{} is not a .rbxl or .rbxlx place", path.display())),
    }
}

/// The size of a regular file at an absolute path, if it is at most `limit`.
fn file_size(path: &Path, limit: u64) -> Result<u64, String> {
    if !path.is_absolute() {
        return Err(format!("{}: use absolute file paths", path.display()));
    }
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(format!("{}: expected a regular file of at most {} MiB", path.display(), limit >> 20));
    }
    Ok(metadata.len())
}

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let size = file_size(path, limit)?;
    let mut bytes = Vec::with_capacity(size as usize);
    File::open(path)
        .and_then(|f| f.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{}: larger than {} MiB", path.display(), limit >> 20));
    }
    Ok(bytes)
}

/// Writes next to `path` and renames, so a failure never leaves half a file.
fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
    commit(path, |f| f.write_all(bytes).map_err(|e| e.to_string()))
}

/// Opens a temporary file next to `path`, lets `write` fill it, syncs and
/// renames it to `path`, and removes it on any failure.
fn commit(path: &Path, write: impl FnOnce(&mut File) -> Result<(), String>) -> Result<(), String> {
    let tmp = path.with_file_name(format!(".nexa-pack-{}.tmp", std::process::id()));
    let result = File::options()
        .create_new(true)
        .write(true)
        .open(&tmp)
        .map_err(|e| e.to_string())
        .and_then(|mut f| write(&mut f).and_then(|_| f.sync_data().map_err(|e| e.to_string())))
        .and_then(|_| fs::rename(&tmp, path).map_err(|e| e.to_string()));
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

/// Streams the encoded place with its spilled scripts into `path`, refusing a
/// place over `limit` bytes.
fn write_out(path: &Path, encoded: &[u8], xml: bool, spill: &Spill, limit: usize) -> Result<u64, String> {
    let mut written = 0;
    commit(path, |f| {
        let mut out = io::BufWriter::with_capacity(1 << 20, f);
        written = pack::write_place(encoded, xml, spill, &mut out)?;
        out.flush().map_err(|e| e.to_string())?;
        if written > limit as u64 {
            return Err(format!(
                "the packed place would be {} MiB, over the {} MiB limit; use smaller textures (maxSize) for some assets",
                written >> 20,
                limit >> 20
            ));
        }
        Ok(())
    })?;
    Ok(written)
}

const PLUGIN_FILE: &str = "NexaAssetPreview.rbxmx";

/// The kit's README; `{name}`, `{meshes}`, `{images}`, `{sounds}` and
/// `{plugin}` are filled in, and lines end in CRLF for Notepad.
const README: &str = r#"{name} carries its own {meshes} models, {images} pictures and {sounds} sounds.
Nothing was uploaded to Roblox, and nothing needs to be.

OPEN IN ROBLOX STUDIO
1. Open {name} in Roblox Studio (File > Open from File).
2. Press Test (F5). Two small scripts in the file rebuild the models, pictures
   and sounds in the first seconds; the Output window shows "[NexaAssets] ready"
   when they are done.
3. To see the models while editing too, install the plugin once: copy
   {plugin} into Studio's Plugins folder (Plugins tab > Plugins Folder)
   and restart Studio. Then click "Nexa assets" on the Plugins tab to show or
   hide them. It shows copies that are never saved and changes nothing else.

WHAT WORKS WHERE
- Studio Test: models, pictures and materials (colour, normal, roughness,
  metalness and emissive maps). WAV sounds play through AudioStreamWriter,
  which Roblox documents as Studio-only and unavailable in Team Create [1].
  Our scripts decode WAV only, so other sound formats stay silent until uploaded.
- Edit mode: models show only with the plugin, because the scripts run when
  Studio simulates the game (Test or Run) [2]. Without the plugin you see the
  parts that hold them, with no shape or texture.
- Nexa Chat and Nerva Desktop open the file directly, in full.
- A published game: building models and pictures from a game's own data fails
  by default; turn on Experience Settings > Security > Allow Mesh / Image APIs [3].
  Roblox's announcement also asks the owner to be 13+ and ID-verified [4].
  A Sound plays an uploaded audio asset [5], so sounds stay silent in a
  published game until you upload them yourself and put the new IDs in.
- Textures: Roblox supports textures up to 4096 x 4096 [6], but documents
  EditableImage, which the scripts use, at 1024 x 1024 at most [7]. Our scripts
  pick a size per device (ours: 512 on phones with little memory, 1024 by
  default, 2048 or 4096 on strong computers) and step down to 1024 when Roblox
  refuses a larger one.

GOOD TO KNOW
- ServerStorage.NexaAssets and ReplicatedStorage.NexaSounds hold the data. Keep
  them, and keep ServerScriptService.NexaAssetLoader and
  StarterPlayerScripts.NexaAssetClient; deleting them removes the models.
- Animations made by Nexa are stored in the file and played by the game's own
  scripts by setting Motor6D.Transform [8], so they work without uploading.

SOURCES (Roblox)
[1] create.roblox.com/docs/reference/engine/classes/AudioStreamWriter
[2] create.roblox.com/docs/studio/testing-modes
[3] create.roblox.com/docs/reference/engine/classes/EditableMesh ("Enabling for published games")
[4] devforum.roblox.com/t/3267293 (Roblox staff: Mesh & Image APIs in published experiences)
[5] create.roblox.com/docs/reference/engine/classes/Sound (SoundId)
[6] create.roblox.com/docs/art/modeling/texture-specifications
[7] create.roblox.com/docs/reference/engine/classes/EditableImage (Size)
[8] create.roblox.com/docs/reference/engine/classes/Motor6D (Transform)
"#;

/// What the user reads before opening the place in Roblox Studio.
fn readme(place: &Path, report: &pack::Report) -> String {
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    let count = |kind: &str| report.assets.iter().filter(|a| a.kind == kind).count();
    let (meshes, images, sounds) = (count("mesh"), count("image"), count("sound"));
    let mut text = README
        .replace("{name}", &name)
        .replace("{meshes}", &meshes.to_string())
        .replace("{images}", &images.to_string())
        .replace("{sounds}", &sounds.to_string())
        .replace("{plugin}", PLUGIN_FILE)
        .replace('\n', "\r\n");
    if !report.missing.is_empty() {
        text.push_str(&format!(
            "- {} local IDs used by the place had no file and stay empty.\r\n",
            report.missing.len()
        ));
    }
    if !report.heavy.is_empty() {
        text.push_str(&format!(
            "- {} models have more than 20,000 triangles, Roblox's EditableMesh limit [9], so\r\n  they stay empty in Studio and in a published game.\r\n[9] create.roblox.com/docs/reference/engine/classes/EditableMesh (Limitations)\r\n",
            report.heavy.len()
        ));
    }
    text
}

/// CRC-32 (IEEE), as ZIP stores it.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (!(crc & 1)).wrapping_add(1));
        }
    }
    !crc
}

/// MS-DOS time and date words (UTC) for ZIP headers; 1980-01-01 for clocks before it.
fn dos_time(unix_seconds: u64) -> (u16, u16) {
    let days = (unix_seconds / 86_400) as i64;
    let secs = unix_seconds % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    if !(1980..=2107).contains(&year) {
        return (0, (1 << 5) | 1);
    }
    let time = ((secs / 3_600) << 11) | (((secs % 3_600) / 60) << 5) | ((secs % 60) / 2);
    let date = (((year - 1980) as u64) << 9) | ((month as u64) << 5) | day as u64;
    (time as u16, date as u16)
}

/// A ZIP of uncompressed files (both are small), dated now.
fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (time, date) = dos_time(now);
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let head = |sig: u32, central: bool| {
            let mut h = Vec::new();
            h.extend_from_slice(&sig.to_le_bytes());
            if central {
                h.extend_from_slice(&20u16.to_le_bytes());
            }
            h.extend_from_slice(&20u16.to_le_bytes());
            h.extend_from_slice(&0x0800u16.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            h.extend_from_slice(&time.to_le_bytes());
            h.extend_from_slice(&date.to_le_bytes());
            h.extend_from_slice(&crc.to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(data.len() as u32).to_le_bytes());
            h.extend_from_slice(&(name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes());
            if central {
                h.extend_from_slice(&[0u8; 6]);
                h.extend_from_slice(&0u32.to_le_bytes());
                h.extend_from_slice(&offset.to_le_bytes());
            }
            h.extend_from_slice(name.as_bytes());
            h
        };
        out.extend_from_slice(&head(0x0403_4b50, false));
        out.extend_from_slice(data);
        central.extend_from_slice(&head(0x0201_4b50, true));
    }
    let start = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Checks each asset and its file without reading it: the packer reads one file
/// at a time while it writes, so the files never sit in memory together.
fn sources(assets: Vec<Asset>) -> Result<Vec<Source>, String> {
    if assets.len() > MAX_ASSETS {
        return Err(format!("At most {MAX_ASSETS} assets"));
    }
    let mut total = 0u64;
    let mut out = Vec::with_capacity(assets.len());
    for asset in assets {
        let id: u64 = asset
            .id
            .parse()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| format!("Asset id {:?} is not a positive number", asset.id))?;
        let kind = SourceKind::parse(&asset.kind).ok_or_else(|| format!("Asset {id}: unknown kind {:?}", asset.kind))?;
        if asset.priority > 1 {
            return Err(format!("Asset {id}: priority is 0 or 1"));
        }
        if let Some(max) = asset.max_size {
            if ![256, 512, 1024, 2048, 4096].contains(&max) {
                return Err(format!("Asset {id}: maxSize is 256, 512, 1024, 2048 or 4096"));
            }
        }
        total += file_size(&asset.path, ASSET_BYTES)?;
        if total > TOTAL_ASSET_BYTES {
            return Err(format!("Assets exceed {} MiB together", TOTAL_ASSET_BYTES >> 20));
        }
        let input = Input::File { path: asset.path, limit: ASSET_BYTES };
        out.push(Source { id, kind, input, priority: asset.priority, max_size: asset.max_size });
    }
    Ok(out)
}

fn execute(req: Request) -> Result<Value, String> {
    let started = Instant::now();
    place_path(&req.input)?;
    let xml = place_path(&req.output)?;
    let tier = req.texture_tier.unwrap_or(1024);
    if ![512, 1024, 2048].contains(&tier) {
        return Err("textureTier is 512, 1024 or 2048".into());
    }
    if let Some(kit) = &req.kit {
        if !kit.is_absolute() || kit.extension().is_none_or(|e| e != "zip") {
            return Err("kit is an absolute .zip path".into());
        }
    }
    let input = read_file(&req.input, PLACE_BYTES as u64)?;
    let input_bytes = input.len();
    let sources = sources(req.assets)?;
    let title = req.input.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut doc = Document::from_place_bytes_owned(input, title)?;
    let folder = req.output.parent().ok_or("output has no folder")?;
    let spill = Spill::create(folder)?;
    let report = pack::pack(&mut doc.dom, sources, &Options { loader: req.loader, texture_tier: tier }, Some(&spill))?;
    let encoded = doc.encode_all(xml)?;
    drop(doc);
    let output_bytes = write_out(&req.output, &encoded, xml, &spill, OUTPUT_BYTES)?;
    if let Some(kit) = &req.kit {
        let readme = readme(&req.output, &report);
        save(kit, &stored_zip(&[(PLUGIN_FILE, &pack::plugin_model()?), ("README.txt", readme.as_bytes())]))?;
    }
    Ok(json!({
        "ok": true,
        "inputBytes": input_bytes,
        "outputBytes": output_bytes,
        "milliseconds": started.elapsed().as_millis() as u64,
        "assets": report.assets,
        "missing": report.missing,
        "dropped": report.dropped,
        "heavy": report.heavy,
        "kit": req.kit.is_some(),
    }))
}

fn transaction() -> Result<Value, String> {
    if std::env::args_os().len() != 2 {
        return Err("--nexa-pack takes no other arguments".into());
    }
    let mut bytes = Vec::new();
    io::stdin()
        .lock()
        .take(REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > REQUEST_BYTES {
        return Err("Request larger than 4 MiB".into());
    }
    let request = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid pack request: {e}"))?;
    execute(request)
}

/// Runs one pack request and returns the process status.
pub fn run() -> i32 {
    roblox_editor_core::offline::enable();
    roblox_editor_core::embedded_assets::disable_install();
    let (reply, status) = match transaction() {
        Ok(result) => (result, 0),
        Err(mut error) => {
            crate::mcp::clip_text(&mut error, 4096);
            (json!({"ok": false, "error": error}), 1)
        }
    };
    if writeln!(io::stdout().lock(), "{reply}").is_err() {
        return 1;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The README keeps its indented lines, uses CRLF, and names what is
    /// missing or too heavy for Roblox.
    #[test]
    fn readme_fills_its_template() {
        let report = pack::Report {
            assets: Vec::new(),
            missing: vec!["8800000000000001".into()],
            dropped: Vec::new(),
            heavy: vec!["8800000000000002".into(), "8800000000000003".into()],
        };
        let text = readme(Path::new("/x/City.rbxl"), &report);
        assert!(text.starts_with("City.rbxl carries its own 0 models"));
        assert!(text.contains("\r\n   and sounds in the first seconds"));
        assert!(text.contains("SOURCES (Roblox)"));
        assert!(text.contains("copy\r\n   NexaAssetPreview.rbxmx into"));
        assert!(!text.contains('{'));
        assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
        assert!(text.contains("- 1 local IDs used by the place had no file"));
        assert!(text.contains("- 2 models have more than 20,000 triangles"));
    }

    #[test]
    fn crc_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    /// Walks the central directory the way an unzip tool does: every entry
    /// must point at a local header with the same name and data.
    fn zip_dates_are_dos_words() {
        assert_eq!(dos_time(0), (0, (1 << 5) | 1));
        let (time, date) = dos_time(1_797_557_582);
        assert_eq!((date >> 9) + 1980, 2026);
        assert_eq!((date >> 5) & 15, 12);
        assert_eq!(date & 31, 18);
        assert_eq!((time >> 11, (time >> 5) & 63, (time & 31) * 2), (1, 33, 2));
    }

    #[test]
    fn zip_lists_its_files() {
        let files: [(&str, &[u8]); 2] = [("a.txt", b"hello"), ("b.txt", b"")];
        let zip = stored_zip(&files);
        let u16_at = |i: usize| u16::from_le_bytes([zip[i], zip[i + 1]]) as usize;
        let u32_at = |i: usize| u32::from_le_bytes([zip[i], zip[i + 1], zip[i + 2], zip[i + 3]]) as usize;
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
        assert_eq!(u16_at(end + 10), files.len());
        let mut entry = u32_at(end + 16);
        assert_eq!(entry + u32_at(end + 12), end);
        for (name, data) in files {
            assert_eq!(&zip[entry..entry + 4], b"PK\x01\x02");
            let name_len = u16_at(entry + 28);
            let skip = u16_at(entry + 30) + u16_at(entry + 32);
            assert_eq!(&zip[entry + 46..entry + 46 + name_len], name.as_bytes());
            let local = u32_at(entry + 42);
            assert_eq!(&zip[local..local + 4], b"PK\x03\x04");
            assert_eq!(u32_at(local + 14), crc32(data) as usize);
            assert_eq!(&zip[local + 30..local + 30 + name_len], name.as_bytes());
            let start = local + 30 + name_len + u16_at(local + 28);
            assert_eq!(&zip[start..start + data.len()], data);
            entry += 46 + name_len + skip;
        }
        assert_eq!(entry, end);
    }
}
