//! One offline edit transaction per process. No editor, plugins, play scripts,
//! GPU, account or startup diagnostics. See docs/NEXA-EDIT.md.

mod materials;
mod preparation;
mod references;
mod scenery;
mod settings;
mod terrain;

pub(crate) use preparation::prepare_play;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

use rbx_dom_weak::types::Ref;
use roblox_editor_core::doc::{
    is_model_deserializable, is_service, prune_model_dom, DocKind, Document,
};
use roblox_editor_core::embedded_assets::stored_ids;
use roblox_editor_core::log::Level;
use roblox_editor_engine::runtime::{describe_error, security, RunMode, Runtime, World};
use roblox_editor_player::{luau_eval, preview::packed_place};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::Digest;

use crate::mcp::{clip_text, tree};

/// Set protected Studio properties through the document API only for a new
/// place. Opening a place must also preserve omitted legacy settings.
fn new_place() -> Result<Document, String> {
    use rbx_dom_weak::{
        types::{Enum, Variant},
        ustr, Instance,
    };

    fn service<'a>(doc: &'a mut Document, name: &str) -> Result<&'a mut Instance, String> {
        doc.find_child(doc.dom.root_ref(), name)
            .and_then(|r| doc.dom.get_by_ref_mut(r))
            .ok_or_else(|| format!("Missing {name}"))
    }

    const VOXEL: u32 = 1;
    const SOFT: u32 = 1;
    const R15: u32 = 1; // Enum.GameAvatarType.R15 in api-dump.json.
    let mut doc = Document::empty();
    doc.ensure_services();

    // Studio's Baseplate (start_page/builtin.rs) saves the XML twin. The
    // protected Use2022Materials property itself cannot be serialized. Leave
    // Terrain.MaterialColors unset so the active pack supplies its palette
    // until the author overrides a tint.
    service(&mut doc, "MaterialService")?
        .properties
        .insert(ustr("Use2022MaterialsXml"), Variant::Bool(true));

    let starter = &mut service(&mut doc, "StarterPlayer")?.properties;
    starter.insert(
        ustr("GameSettingsAvatar"),
        Variant::Enum(Enum::from_u32(R15)),
    );
    starter.insert(ustr("LoadCharacterAppearance"), Variant::Bool(true));

    // Current Studio also reads the Unified Lighting pair for Voxel.
    let props = &mut service(&mut doc, "Lighting")?.properties;
    for (key, value) in [
        ("Technology", Variant::Enum(Enum::from_u32(VOXEL))),
        ("LightingStyle", Variant::Enum(Enum::from_u32(SOFT))),
        ("PrioritizeLightingQuality", Variant::Bool(false)),
        ("GlobalShadows", Variant::Bool(true)),
        ("Brightness", Variant::Float32(2.0)),
        ("ShadowSoftness", Variant::Float32(0.25)),
        ("EnvironmentDiffuseScale", Variant::Float32(1.0)),
        ("EnvironmentSpecularScale", Variant::Float32(1.0)),
    ] {
        props.insert(ustr(key), value);
    }
    Ok(doc)
}

const REQUEST_BYTES: usize = 1024 * 1024;
/// Largest place, with its imports, the worker reads or saves: what our native
/// player reads, so a packed game stays editable. Ours.
const FILE_BYTES: usize = roblox_editor_player::preview::MAX_BYTES;
const MAX_EDIT_FRAMES: usize = 600;

// Luau's allocator cannot see the decoded DOM, terrain, or serialized
// content. Bound the dedicated Linux worker before reading untrusted files.
// Reading a place holds the file, its largest expanded property block and the
// values made from it at once, so the bound follows the largest file. Ours.
// Preserve tighter limits inherited from the host and never write core dumps.
#[cfg(target_os = "linux")]
fn bound_process() -> Result<(), String> {
    for (resource, cap) in [
        (libc::RLIMIT_CORE, 0),
        (libc::RLIMIT_AS, 4 * FILE_BYTES as libc::rlim_t),
    ] {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: Both calls use a valid, initialized rlimit for this process.
        if unsafe { libc::getrlimit(resource, &mut limit) } != 0 {
            return Err(format!(
                "Read worker limits: {}",
                io::Error::last_os_error()
            ));
        }
        limit.rlim_cur = limit.rlim_cur.min(cap);
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(format!("Set worker limits: {}", io::Error::last_os_error()));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    path: PathBuf,
    parent: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    input: Option<PathBuf>,
    output: Option<PathBuf>,
    selection: Option<String>,
    script: Option<String>,
    settings: Option<serde_json::Map<String, Value>>,
    #[serde(default)]
    imports: Vec<Import>,
    depth: Option<usize>,
    /// Report the digest of the opened place without these instances: what
    /// tells whether anything but them changed since an earlier call.
    without: Option<Vec<String>>,
}

/// SHA-256 of a place as it would be saved without the instances at `paths`
/// (one that is not there changes nothing).
fn digest_without(bytes: &[u8], paths: &[String]) -> Result<String, String> {
    let mut doc = Document::from_place_bytes_owned(bytes.to_vec(), "place.rbxl".into())?;
    for path in paths {
        if let Ok(root) = unique_path(&doc, path) {
            if root == doc.dom.root_ref() || doc.class_of(root).is_some_and(|c| is_service(c.as_str())) {
                return Err("Leave out an instance below a service".into());
            }
            doc.dom.destroy(root);
        }
    }
    Ok(roblox_editor_core::lower_hex(sha2::Sha256::digest(doc.encode_all(false)?)))
}

/// `size` is what the file said it has, so that a large one is never copied to grow.
fn bounded_read(reader: impl Read, size: usize, remaining: &mut usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(size.min(*remaining) + 1);
    reader
        .take(*remaining as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    *remaining = remaining
        .checked_sub(bytes.len())
        .ok_or("byte limit exceeded")?;
    Ok(bytes)
}

fn check_path(path: &Path, kind: DocKind) -> Result<bool, String> {
    if !path.is_absolute() {
        return Err("Use absolute file paths".into());
    }
    match Document::kind_for(path) {
        Some((found, xml)) if found == kind => Ok(xml),
        _ if kind == DocKind::Place => Err("Expected a .rbxl or .rbxlx place".into()),
        _ => Err("Expected a .rbxm or .rbxmx model".into()),
    }
}

fn read(path: &Path, kind: DocKind, remaining: &mut usize) -> Result<Vec<u8>, String> {
    check_path(path, kind)?;
    let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() || metadata.len() > *remaining as u64 {
        return Err(format!("Expected regular files totaling at most {} MiB", FILE_BYTES >> 20));
    }
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    bounded_read(file, metadata.len() as usize, remaining)
}

/// Never truncate an input in place, including when the write fails.
fn save(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > FILE_BYTES {
        return Err(format!("Saved place would exceed {} MiB", FILE_BYTES >> 20));
    }
    let tmp = path.with_file_name(format!(".nexa-edit-{}.tmp", std::process::id()));
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .map_err(|e| format!("Stage output: {e}"))?;
    let result = file.write_all(bytes).and_then(|_| file.sync_data());
    drop(file);
    result.and_then(|_| fs::rename(&tmp, path)).map_err(|e| {
        let _ = fs::remove_file(tmp);
        format!("Save place: {e}")
    })
}

struct Finished {
    doc: Document,
    lines: Vec<(Level, String)>,
    configured: usize,
    missing: settings::Missing,
}

/// Both the delivery transaction and a private Play document must observe
/// the same material metadata, settings and managed script replacements.
fn finish(
    mut doc: Document,
    script: Option<&str>,
    settings: Option<serde_json::Map<String, Value>>,
    saving: bool,
) -> Result<Finished, String> {
    let old = settings::technology(&doc);
    if saving && script.is_some() {
        // Supply older places' embedded material and face data to builder
        // scripts without installing the assets or enabling network access.
        roblox_editor_core::embedded_assets::pack::summarize_embedded(&mut doc.dom);
    }
    let (mut doc, mut lines) = match script {
        Some(script) => edit(doc, script)?,
        None => (doc, Vec::new()),
    };
    if let Some(note) = doc.surface_joints_note() {
        lines.insert(0, (Level::Warn, note));
    }
    let (configured, missing) = settings::apply(&mut doc, settings, old)?;
    if saving {
        // The edit can replace a map or move a variant. Rebind from the
        // per-module measurements so the saved copy sees the edited values.
        roblox_editor_core::embedded_assets::pack::summarize_embedded(&mut doc.dom);
    }
    Ok(Finished { doc, lines, configured, missing })
}

fn edit(doc: Document, script: &str) -> Result<(Document, Vec<(Level, String)>), String> {
    let rt = Runtime::new()?;
    rt.lua
        .set_memory_limit(128 * 1024 * 1024)
        .map_err(|e| describe_error(&e))?;
    rt.lua.set_app_data(security::EditorLighting);
    rt.install_side().map_err(|e| describe_error(&e))?;
    let mut world = World::new(doc, RunMode::Edit);
    world.script_timeout = Some(10.0);
    rt.enter(world);
    rt.bind_globals().map_err(|e| describe_error(&e))?;
    let waiting = roblox_editor_engine::runtime::domains::assets_cloud::observe_mesh_waits(&rt.lua)
        .map_err(|e| describe_error(&e))?;
    let command = luau_eval::start_thread_with_env(&rt.lua, script, 1, security::COMMAND, "=nexa", |env| {
        env.set("nexaReuseMeshPhysics", rt.lua.create_function(scenery::reuse_physics)?)?;
        env.set("nexaSceneryMesh", rt.lua.create_function(scenery::prepare)?)?;
        env.set("nexaSurfaceRay", rt.lua.create_function(roblox_editor_engine::runtime::ext::editor_surface_ray)?)?;
        env.set("nexaUnusedAssets", rt.lua.create_function(references::unused)?)?;
        env.set("nexaTerrainChunks", rt.lua.create_function(terrain::snapshot)?)
    })?;
    rt.dispatch();
    let mut frames = 0;
    loop {
        if let Some(done) = luau_eval::poll_status(&rt.lua, 1) {
            done?;
            let mut world = rt.leave();
            if let Some((_, message)) = world
                .output
                .iter()
                .find(|(level, _)| *level == Level::Error)
            {
                return Err(message.clone());
            }
            let mut doc = world.doc.take().ok_or("Edit runtime lost its document")?;
            doc.commit_pending_script_changes("Nexa edit");
            return Ok((doc, world.output));
        }
        // Only the command's own pending mesh work uses the geometry worker's
        // real-time pacing. Ordinary waits and detached mesh jobs still cost frames.
        let mesh_wait = waiting.raw_get::<bool>(&command).map_err(|e| describe_error(&e))?;
        if rt.geometry_working() || mesh_wait {
            std::thread::sleep(std::time::Duration::from_millis(1));
        } else if frames == MAX_EDIT_FRAMES {
            return Err("Script did not finish within 600 edit frames".into());
        } else {
            frames += 1;
        }
        rt.edit_frame(1.0 / 60.0, false);
    }
}

// Keep the complete envelope under 64 KiB, counting JSON escaping.
fn append(items: &mut Vec<Value>, remaining: &mut usize, item: Value) -> bool {
    let cost = item.to_string().len() + 1;
    if cost > *remaining {
        return false;
    }
    *remaining -= cost;
    items.push(item);
    true
}

/// True if all requested rows fit. Depth is bounded before descending.
fn list(
    doc: &Document,
    root: Ref,
    depth: usize,
    items: &mut Vec<Value>,
    remaining: &mut usize,
) -> bool {
    if depth == 0 {
        return true;
    }
    let Some(parent) = doc.dom.get_by_ref(root) else {
        return false;
    };
    for &r in parent.children() {
        let Some(i) = doc.dom.get_by_ref(r) else {
            return false;
        };
        if items.len() == 256 || i.name.len() > 4096 || i.class.as_str().len() > 256 {
            return false;
        }
        let item = json!({"path": tree::path(doc, r), "class": i.class.as_str(), "children": i.children().len()});
        if !append(items, remaining, item) || !list(doc, r, depth - 1, items, remaining) {
            return false;
        }
    }
    true
}

/// Resolve by name after the command finishes. Unlike an interactive Explorer
/// lookup, exporting the first of multiple siblings could silently lose work.
fn unique_path(doc: &Document, path: &str) -> Result<Ref, String> {
    let mut parts = tree::split(path)?.into_iter().peekable();
    if parts.peek().is_some_and(|name| name == "game") {
        parts.next();
    }
    let mut root = doc.dom.root_ref();
    for name in parts {
        let parent = doc.dom.get_by_ref(root).ok_or("Missing selection parent")?;
        let mut matches = parent
            .children()
            .iter()
            .copied()
            .filter(|r| doc.dom.get_by_ref(*r).is_some_and(|i| i.name == name));
        root = matches
            .next()
            .ok_or_else(|| format!("Missing selection component {name:?}"))?;
        if matches.next().is_some() {
            return Err(format!("Ambiguous selection component {name:?}"));
        }
    }
    Ok(root)
}

fn export_root(doc: &Document, path: &str) -> Result<Ref, String> {
    let root = unique_path(doc, path)?;
    let selected = doc.dom.get_by_ref(root).ok_or("Missing selection")?;
    if is_service(selected.class.as_str()) || !is_model_deserializable(selected.class.as_str()) {
        return Err("Select a model, animation or other exportable instance, not a service".into());
    }
    Ok(root)
}

/// Inspect the exported bytes through the Workspace import path without running
/// their scripts. Only stores in this model travel with the selected tree.
/// A save is still a save if it cannot supply inspection evidence.
fn inspected_selection(bytes: &[u8], embedded: &mut BTreeSet<u64>) -> Option<String> {
    let mut model = Document::decode_model(bytes).ok()?;
    if prune_model_dom(&mut model, false).is_empty() {
        return None;
    }
    embedded.extend(stored_ids(&model));
    Some(roblox_editor_core::lower_hex(sha2::Sha256::digest(bytes)))
}

fn execute(mut req: Request) -> Result<Value, String> {
    let depth = req.depth.unwrap_or(3);
    if depth > 16 {
        return Err("Use depth 0–16".into());
    }
    let kind = match &req.selection {
        Some(path) => {
            if req.output.is_none() || path.trim().is_empty() || path.len() > 4096 {
                return Err(
                    "A model selection needs a path of 1–4096 bytes and a model output".into(),
                );
            }
            DocKind::Model
        }
        None => DocKind::Place,
    };
    let xml = req
        .output
        .as_deref()
        .map(|path| check_path(path, kind))
        .transpose()?;
    // Model editing uses the same Workspace insertion as an explicit import.
    // Leave preview mounts and camera changes out of the authored document.
    if let Some(path) = req
        .input
        .take_if(|path| matches!(Document::kind_for(path), Some((DocKind::Model, _))))
    {
        req.imports.insert(0, Import { path, parent: None });
    }
    let mut remaining = FILE_BYTES;
    let collect_materials = req.input.is_some() && req.output.is_none();
    let mut digest = None;
    let mut doc = if let Some(path) = req.input {
        let mut bytes = read(&path, DocKind::Place, &mut remaining)?;
        if let Some(paths) = req.without.as_deref() {
            // A prepared place carries copies of its assets behind it. Which of them
            // could be fetched differs between two preparations of the same place.
            let place = packed_place(&bytes).unwrap_or(&bytes);
            digest = Some(digest_without(place, paths)?);
            bytes = place.to_vec();
        }
        Document::from_place_bytes_owned(
            bytes,
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        )?
    } else {
        new_place()?
    };
    doc.ensure_current_camera();
    for import in req.imports {
        let parent = match import.parent {
            None => doc.workspace().ok_or("Missing Workspace")?,
            Some(path) if path.trim().is_empty() || path.len() > 4096 => {
                return Err("Invalid parent path".into())
            }
            Some(path) => tree::resolve(&doc, &path)?,
        };
        let bytes = read(&import.path, DocKind::Model, &mut remaining)?;
        if doc.try_paste(&bytes, parent, "Nexa import")?.is_empty() {
            return Err(format!(
                "{} contains no insertable objects",
                import.path.display()
            ));
        }
    }
    let Finished { mut doc, lines, configured, missing } =
        finish(doc, req.script.as_deref(), req.settings, req.output.is_some())?;
    let selection = req
        .selection
        .as_deref()
        .map(|path| export_root(&doc, path))
        .transpose()?;
    let mut references = references::References::default();
    let mut materials = collect_materials.then(|| materials::Materials::new(&doc));
    let mut inspect = |instance: &rbx_dom_weak::Instance| {
        references.inspect(instance);
        if let Some(packs) = &mut materials {
            packs.inspect(instance);
        }
    };
    let instances = if let Some(root) = selection {
        for instance in doc.dom.descendants_of(root) {
            inspect(instance);
        }
        doc.dom.descendants().skip(1).count()
    } else {
        doc.dom
            .descendants()
            .skip(1)
            .inspect(|i| inspect(i))
            .count()
    };
    let mut tree = Vec::new();
    // Reserve space for diagnostics before the optional tree, within the same wire budget.
    let mut warnings = Vec::new();
    let mut remaining = 12 * 1024;
    for (path, property) in &missing {
        if !append(
            &mut warnings,
            &mut remaining,
            json!({"path":path.as_ref(), "property":property}),
        ) {
            break;
        }
    }
    let mut tree_bytes = 28 * 1024 + remaining;
    let mut truncated = !list(&doc, doc.dom.root_ref(), depth, &mut tree, &mut tree_bytes)
        || warnings.len() != missing.len();
    let mut output = Vec::new();
    let mut output_bytes = 20 * 1024;
    for (level, mut text) in lines {
        truncated |= text.len() > 4096 || text == "Offline console output truncated";
        clip_text(&mut text, 4096);
        if !append(
            &mut output,
            &mut output_bytes,
            json!(format!("{level:?}: {text}")),
        ) {
            truncated = true;
            break;
        }
    }
    let mut report = json!({"ok": true, "instances": instances, "tree": tree,
        "output": output, "truncated": truncated, "saved": req.output.is_some()});
    if let Some(digest) = digest {
        report["digest"] = json!(digest);
    }
    if configured > 0 {
        report["configured"] = json!(configured);
        if !missing.is_empty() {
            report["skippedUnknownProperties"] = Value::Array(warnings);
            report["skippedUnknownPropertyCount"] = json!(missing.len());
        }
    }
    let mut embedded = if selection.is_none() {
        stored_ids(&doc.dom).into_iter().collect()
    } else {
        BTreeSet::new()
    };
    if let Some(packs) = materials {
        report["materialPacks"] = json!(packs.ranked());
    }
    if let (Some(path), Some(xml)) = (&req.output, xml) {
        let bytes = match selection {
            Some(root) => doc.encode_local(&[root], xml)?,
            None => {
                roblox_editor_player::preview::frame_unposed_place(&mut doc);
                doc.encode_all(xml)?
            }
        };
        drop(doc);
        save(path, &bytes)?;
        if selection.is_some() {
            if let Some(hash) = inspected_selection(&bytes, &mut embedded) {
                report["inspectedSha256"] = json!(hash);
            }
        }
    }
    references.append(&mut report, &embedded);
    Ok(report)
}

/// Record separator cannot begin a legacy JSON request. The controller passes
/// a bounded header followed by the complete, unescaped source on the same fd.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EditFrame {
    request: Request,
    source_bytes: usize,
    source_sha256: String,
}

fn read_request(mut reader: impl BufRead) -> Result<Request, String> {
    let first = reader
        .fill_buf()
        .map_err(|e| e.to_string())?
        .first()
        .copied();
    if first != Some(0x1e) {
        let mut remaining = REQUEST_BYTES;
        let bytes = bounded_read(reader, 0, &mut remaining)?;
        return serde_json::from_slice(&bytes).map_err(|e| format!("Invalid edit request: {e}"));
    }
    let mut header = Vec::new();
    reader
        .by_ref()
        .take(REQUEST_BYTES as u64)
        .read_until(b'\n', &mut header)
        .map_err(|e| e.to_string())?;
    if header.last() != Some(&b'\n') {
        return Err("Invalid or oversized edit header".into());
    }
    let EditFrame {
        mut request,
        source_bytes,
        source_sha256,
    } = serde_json::from_slice(&header[1..]).map_err(|e| format!("Invalid edit frame: {e}"))?;
    if request.script.is_some() {
        return Err("Conflicting edit sources".into());
    }
    // The declared length is untrusted. Allocate only for bytes actually read,
    // under the existing process budget, and validate the stream before editing.
    let mut bytes = Vec::new();
    let mut hash = sha2::Sha256::new();
    loop {
        let chunk = reader.fill_buf().map_err(|e| e.to_string())?;
        if chunk.is_empty() {
            break;
        }
        let count = chunk.len();
        if count > source_bytes - bytes.len() {
            return Err("Unexpected data after edit source".into());
        }
        bytes
            .try_reserve(count)
            .map_err(|_| "Cannot allocate edit source")?;
        hash.update(chunk);
        bytes.extend_from_slice(chunk);
        reader.consume(count);
    }
    if bytes.len() != source_bytes || roblox_editor_core::lower_hex(hash.finalize()) != source_sha256 {
        return Err("Incomplete or changed edit source".into());
    }
    request.script = Some(String::from_utf8(bytes).map_err(|_| "Invalid UTF-8 edit source")?);
    Ok(request)
}

fn transaction() -> Result<Value, String> {
    #[cfg(target_os = "linux")]
    bound_process()?;
    if std::env::args_os().len() != 2 {
        return Err("--nexa-edit takes no other arguments".into());
    }
    execute(read_request(io::stdin().lock())?)
}

pub fn run() -> i32 {
    roblox_editor_core::offline::enable();
    roblox_editor_core::embedded_assets::disable_install();
    let (reply, status) = match transaction() {
        Ok(result) => (result, 0),
        Err(mut error) => {
            clip_text(&mut error, 4096);
            (json!({"ok": false, "error": error}), 1)
        }
    };
    if writeln!(io::stdout().lock(), "{reply}").is_err() {
        return 1;
    }
    status
}
