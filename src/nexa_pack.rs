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
//! `surround` supplies the ground reflection pictures without changing the visible sky.
//!
//! `kit` is the download for Roblox Studio: a ZIP with a copy of the place that
//! refers to files, those files, and an opener that puts them where Studio
//! finds them (`kit.rs`). Without `output` only the kit is written, from an
//! `input` that this packer wrote: the place can go out first and the kit can
//! follow. The files must still be the ones that the place carries.

mod kit;
mod surround;

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use roblox_editor_core::time::Instant;

use roblox_editor_core::doc::{DocKind, Document};
use roblox_editor_core::embedded_assets::pack::{self, Input, Options, Source, SourceKind, Spill};
use serde::Deserialize;
use serde_json::{json, Value};

const REQUEST_BYTES: usize = 4 * 1024 * 1024;
/// Largest input place, and largest place this writes: what our native player
/// reads. Ours; there is no file count, and the files are read one at a time.
const PLACE_BYTES: usize = roblox_editor_player::preview::MAX_BYTES;
/// Largest source file. A 4096 by 4096 picture with 16-bit RGBA channels is
/// 128 MiB before PNG compression; ours.
const ASSET_BYTES: u64 = 256 * 1024 * 1024;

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
    output: Option<PathBuf>,
    #[serde(default)]
    assets: Vec<Asset>,
    #[serde(default = "yes")]
    loader: bool,
    texture_tier: Option<u32>,
    kit: Option<PathBuf>,
    /// Bytes that the kit may have. A larger one gives up sharpness first.
    kit_maximum: Option<u64>,
    /// Optional rigid meshes from the host's existing Studio avatar cache.
    /// Consumed only for the Studio copy, never added to the document store.
    #[serde(default)]
    avatar_meshes: std::collections::BTreeMap<u64, String>,
    /// Pictures of a Sky drawn from the place (`--nexa-surround`): this path with
    /// `-Bk.png` and so on after it.
    surround: Option<PathBuf>,
    /// Packed RGBA ground radiance with coverage, or an older RGB Sky.
    #[serde(default)]
    reflections: bool,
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
                "the packed place would be {} MiB, over the {} MiB our players read; use smaller textures (maxSize) for some assets",
                written >> 20,
                limit >> 20
            ));
        }
        Ok(())
    })?;
    Ok(written)
}

/// Checks each asset and its file without reading it: the packer reads one file
/// at a time while it writes, so the files never sit in memory together.
fn sources(assets: Vec<Asset>) -> Result<Vec<Source>, String> {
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
        file_size(&asset.path, ASSET_BYTES)?;
        let input = Input::File { path: asset.path, limit: ASSET_BYTES };
        out.push(Source { id, kind, input, priority: asset.priority, max_size: asset.max_size });
    }
    Ok(out)
}

fn execute(req: Request) -> Result<Value, String> {
    let started = Instant::now();
    place_path(&req.input)?;
    let xml = req.output.as_deref().map(place_path).transpose()?;
    if req.output.is_none() && req.kit.is_none() {
        return Err("Name an output, a kit or both".into());
    }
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
    let mut sources = sources(req.assets)?;
    let title = req.input.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut doc = Document::from_place_bytes_owned(input, title)?;
    roblox_editor_physics::physics_mesh::upgrade_legacy_collisions(&mut doc.dom)?;
    let joints = doc.surface_joints_note();
    // Packing can run without installing embedded assets. Resolve the older
    // Sky representation here too, before discovering the pictures to keep.
    roblox_editor_core::embedded_assets::surround::restore(&mut doc.dom);
    if let Some(prefix) = &req.surround {
        sources.extend(surround::set(&mut doc.dom, prefix, req.reflections)?);
    }
    let kept = surround::kept(&doc.dom, &sources)?;
    let mut own: Vec<u64> = kept.iter().map(|s| s.id).collect();
    sources.extend(kept);
    own.extend(pack::prepare_geometry(&mut doc.dom, &mut sources)?);
    own.extend(pack::prepare_wet_covers(&mut doc.dom, &mut sources));
    let options = Options { loader: req.loader, texture_tier: tier };
    let mut output_bytes = None;
    let beside = req.output.as_ref().or(req.kit.as_ref()).and_then(|p| p.parent()).ok_or("the output has no folder")?;
    let spill = Spill::create(beside)?;
    let report = if let (Some(output), Some(xml)) = (&req.output, xml) {
        let report = pack::pack(&mut doc.dom, sources.clone(), &options, Some(&spill))?;
        if surround::marked(&doc.dom) {
            surround::add_loader(&mut doc.dom);
        }
        output_bytes = Some(write_out(output, &doc.encode_all(xml)?, xml, &spill, PLACE_BYTES)?);
        report
    } else {
        let carried = pack::source_hashes(&doc.dom);
        let report = pack::pack(&mut doc.dom, sources.clone(), &options, Some(&spill))?;
        if let Some((id, _)) = pack::source_hashes(&doc.dom).iter().find(|(id, sha)| !own.contains(id) && carried.get(id) != Some(sha)) {
            return Err(format!("asset {id} is not the file that the place carries"));
        }
        report
    };
    let mut kit = None;
    if let Some(path) = &req.kit {
        commit(path, |f| {
            kit = Some(kit::write(
                io::BufWriter::with_capacity(1 << 20, f),
                &req.input,
                &mut doc,
                sources,
                &req.avatar_meshes,
                &report,
                &spill,
                req.kit_maximum,
            )?);
            Ok(())
        })?;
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
        "kitBytes": kit.as_ref().map(|k| k.bytes),
        "surfaces": kit.as_ref().map(|k| sharpness(&k.pieces)),
        "loose": kit.map(|k| k.loose).unwrap_or_default(),
        "joints": joints,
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
/// The surfaces of the copy for Roblox Studio that are blurrier near the camera
/// than three quarters of what a screen of 1080 lines shows of them from 4 studs
/// (70 degrees of view, 193 pixels per stud).
fn sharpness(pieces: &pack::Pieces) -> Value {
    const NEAR: f32 = 145.0;
    let all = pieces.surfaces();
    const LISTED: usize = 24;
    let area = |rows: &mut dyn Iterator<Item = &pack::Surface>| rows.map(|s| f64::from(s.area)).sum::<f64>().round();
    let soft: Vec<&pack::Surface> = all.iter().filter(|s| s.shown < NEAR).collect();
    let rows: Vec<Value> = soft
        .iter()
        .take(LISTED)
        .map(|s| {
            json!({
                "part": s.part, "copies": s.copies, "area": s.area.round(), "picture": s.picture,
                "pixelsPerStud": s.shown.round(), "given": s.given.round(), "leftOut": s.left_out,
            })
        })
        .collect();
    json!({
        "wanted": NEAR, "area": area(&mut all.iter()), "blurryArea": area(&mut soft.iter().copied()),
        "blurry": soft.len(), "leftOut": pieces.left_out(), "rows": rows,
    })
}
