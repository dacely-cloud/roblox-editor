//! Shared offline input path for the native and WebAssembly previews.
//! The original file stays in memory only. No scripts run while loading.

pub(crate) mod camera;
mod clip;
mod envelope;
mod opening;
mod reflections;
pub use crate::play_worker::preview::*;
pub use opening::frame_unposed_place;
pub use envelope::{packed_place, PlaceFile, PACKAGE_MAGIC};
pub(crate) mod sprites;
pub(crate) mod surfaces;
pub(crate) use sprites::Sprites;

use crate::game::Game;
use glam::Vec3;
use rbx_dom_weak::{types::{Variant, Vector3}, ustr, InstanceBuilder, WeakDom};
use roblox_editor_core::doc::{self, DocKind, Document};
use roblox_editor_engine::rig::RigType;
use roblox_editor_engine::runtime::{RunMode, Side};
use std::collections::HashSet;

/// Largest document or package one player accepts. Ours, and set by the
/// transport, not by a file count: the native frame is a u32 whose top bit
/// marks a model. Memory is checked separately, against what the device has.
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_BYTES: usize = (1 << 31) - 1;
/// The browser copies a package into wasm32 linear memory, which may grow to
/// the 4 GiB a 32-bit address reaches (`--max-memory` in
/// scripts/build-nexa-preview.sh). Ours, from a measurement: the native
/// player's peak resident memory grew 1.4 times a 196 MB package's size, so a
/// 1 GiB package leaves the game more than half of that space.
/// web/preview/preview.js mirrors this as PACKAGE_BYTES.
#[cfg(target_arch = "wasm32")]
pub const MAX_BYTES: usize = 1 << 30;
/// Every file may expand this much while its chunks decompress, which stops a
/// decompression bomb without capping large games. Measured places expand
/// about 1.1 to 3 times; ours.
const EXPANSION: usize = 16;
/// Small files keep the headroom they always had.
pub const MIN_EXPANDED: usize = 512 * 1024 * 1024;
/// Distinct class names in one file. Roblox has about a thousand classes, so
/// this only stops a forged header; ours.
const MAX_CLASSES: usize = 8192;
/// An INST chunk stores at least a 4-byte referent per instance.
const REFERENT_BYTES: usize = 4;

/// The decompressed bytes a file of `length` bytes may declare.
pub fn expansion_limit(length: usize) -> usize {
    length.saturating_mul(EXPANSION).max(MIN_EXPANDED)
}
/// Only the stock Studio rig can substitute its block geometry during a host miss.
/// Preserve the original humanoid, poses, sizes, colours and game transparency.
pub(crate) fn pending_avatar_mesh(content: &str) -> Option<roblox_editor_render::render::MeshKind> {
    use roblox_editor_render::render::MeshKind;
    if !roblox_editor_core::studio_vfs::avatar_installed() {
        return None;
    }
    let asset = roblox_editor_core::assets::asset_ref(content)?;
    if asset.version.is_some() {
        return None;
    }
    match asset.id {
        11445807850 => Some(MeshKind::Ball),
        id if roblox_editor_core::studio_vfs::standard_body_mesh(id) => Some(MeshKind::Block),
        _ => None,
    }
}

const AVATAR_RECORD: &[u8; 8] = b"NEXAAVT1";

/// Single terminal miss from Chat, carrying a previously requested numeric ID.
pub const ASSET_UNAVAILABLE: &[u8; 8] = b"NEXAFAL1";

/// A little-endian number.
fn word(bytes: &[u8]) -> usize {
    bytes.iter().rev().fold(0, |word, &byte| word << 8 | byte as usize)
}

/// Mirror the envelope checks in web/preview/preview.js before rbx_binary
/// allocates its instance tables or decompresses any chunks.
pub fn valid_envelope(file: &impl PlaceFile) -> bool {
    let size = file.size();
    let copy = |at: usize, to: &mut [u8]| file.copy(at, to);
    if envelope::part(size, copy, 0) != Some(*b"<roblox!") {
        let mut prefix = vec![0; size.min(1024)];
        file.copy(0, &mut prefix);
        let prefix = prefix
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&prefix)
            .trim_ascii_start();
        return prefix
            .strip_prefix(b"<roblox")
            .and_then(|rest| rest.first())
            .is_some_and(|c| c.is_ascii_whitespace() || *c == b'>')
            || prefix
                .strip_prefix(b"<?xml")
                .and_then(|rest| rest.first())
                .is_some_and(u8::is_ascii_whitespace);
    }
    let limit = expansion_limit(size);
    let Some(header) = envelope::part::<32>(size, copy, 0) else { return false };
    if word(&header[16..20]) > MAX_CLASSES || word(&header[20..24]) > limit / REFERENT_BYTES {
        return false;
    }
    let mut remaining = limit;
    let mut at = 32;
    while let Some(chunk) = envelope::part::<16>(size, copy, at) {
        let compressed = word(&chunk[4..8]);
        let length = word(&chunk[8..12]);
        at += 16;
        if (1..4).contains(&compressed) || length > remaining {
            return false;
        }
        let stored = if compressed == 0 { length } else { compressed };
        if stored > size - at {
            return false;
        }
        remaining -= length;
        if chunk.starts_with(b"END\0") {
            return true;
        }
        at += stored;
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    NeedsRig,
    /// The place holds files in a form of a later release.
    NeedsNewer,
}

impl Error {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Invalid => "Roblox editor could not decode this place or model.",
            Self::NeedsNewer => "This game needs a newer player. Reload the page, or update Nerva Desktop.",
            Self::NeedsRig => "Open this animation with a compatible rig to preview it.",
        }
    }
}

pub fn kind_from_name(name: &str) -> Result<DocKind, Error> {
    let (_, extension) = name.rsplit_once('.').ok_or(Error::Invalid)?;
    match extension.to_ascii_lowercase().as_str() {
        "rbxl" | "rbxlx" => Ok(DocKind::Place),
        "rbxm" | "rbxmx" => Ok(DocKind::Model),
        _ => Err(Error::Invalid),
    }
}

/// The native child and browser instance each host exactly one game. Its
/// snapshots stay available through Stop/Restart, then leave the in-memory VFS.
#[derive(Default)]
pub(crate) struct PreviewAssets {
    pub(crate) opening: reflections::OpeningSurfaces,
    ids: Vec<u64>,
    materials: Vec<u64>,
    material_bytes: usize,
    used: usize,
    /// Every number in the opened file that can be a cloud asset ID ([`named_ids`]).
    named: HashSet<u64>,
}

impl PreviewAssets {
    fn append(&mut self, entries: Vec<(u64, Vec<u8>)>) {
        for (id, data) in entries {
            roblox_editor_core::studio_vfs::insert_rbx_asset(id, std::sync::Arc::new(data));
            self.ids.push(id);
        }
    }

    fn clear(&mut self) {
        self.opening = Default::default();
        self.material_bytes = 0;
        for id in self.materials.drain(..) {
            roblox_editor_render::matpack::preview::remove(id);
        }
        for id in self.ids.drain(..) {
            roblox_editor_core::studio_vfs::remove_rbx_asset(id);
        }
    }
}

impl Drop for PreviewAssets {
    fn drop(&mut self) {
        self.clear();
    }
}

pub struct PreviewDocument {
    doc: Document,
    standalone_clip: bool,
    kind: DocKind,
    assets: Vec<(u64, Vec<u8>)>,
    used: usize,
}

impl PreviewDocument {
    pub fn decode(kind: DocKind, title: String, file: impl PlaceFile) -> Result<Self, Error> {
        let size = file.size();
        let envelope::Payload { document: file, assets } = envelope::decode(file)?;
        if !valid_envelope(&file) || (!assets.is_empty() && !roblox_editor_core::offline::enabled()) {
            return Err(Error::Invalid);
        }
        let mut standalone_clip = false;
        let mut file = envelope::Reading(file, 0);
        let doc = match kind {
            DocKind::Place => {
                // (many small reads, and in a browser each one leaves the player's memory)
                let file = std::io::BufReader::with_capacity(1 << 16, file);
                let doc = Document::from_place_reader(file, title).map_err(|_| Error::Invalid)?;
                validate(&doc.dom, kind)?;
                doc
            }
            DocKind::Model => {
                let mut bytes = Vec::with_capacity(size);
                std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|_| Error::Invalid)?;
                drop(file);
                let dom = Document::decode_model(&bytes).map_err(|_| Error::Invalid)?;
                drop(bytes);
                let mannequin = validate(&dom, kind)?;
                let mut doc = stage(dom, title)?;
                if let Some(rig) = mannequin {
                    clip::install(&mut doc, rig)?;
                    standalone_clip = true;
                }
                doc
            }
        };
        if roblox_editor_core::embedded_assets::needs_newer(&doc.dom) {
            return Err(Error::NeedsNewer);
        }
        // Reserve the header even when the game started as a plain document.
        let used = if assets.is_empty() { size + 16 } else { size };
        Ok(Self { doc, standalone_clip, kind, assets, used })
    }

    /// Only validated, script-free sequences receive the built-in playback rig.
    pub fn is_standalone_clip(&self) -> bool {
        self.standalone_clip
    }

    pub fn asset_count(&self) -> usize {
        self.assets.len()
    }

    /// Apply the offline controller's place edit before computing the asset
    /// references. Keep the original mounts, and leave model rigs untouched.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_prepare_place(
        mut self,
        prepare: impl FnOnce(Document) -> Result<Document, String>,
    ) -> Result<Self, String> {
        if self.kind == DocKind::Place {
            self.doc = prepare(self.doc)?;
            validate(&self.doc.dom, self.kind).map_err(|e| e.message().to_owned())?;
            if roblox_editor_core::embedded_assets::needs_newer(&self.doc.dom) {
                return Err(Error::NeedsNewer.message().to_owned());
            }
        }
        Ok(self)
    }

    pub fn install(self, game: &mut Game) -> DocKind {
        if !game.preview_assets.ids.is_empty() {
            game.assets = Default::default();
        }
        game.preview_assets.clear();
        game.preview_assets.used = self.used;
        game.preview_assets.named = named_ids(&self.doc.dom);
        // Desktop can attach the pinned record at open, before the Play button
        // appears. An ordinary asset ID with unrelated bytes stays an asset.
        let mut assets = self.assets;
        assets.retain(|(id, data)| {
            *id != u64::from_le_bytes(*AVATAR_RECORD) || !roblox_editor_core::studio_vfs::install_avatar(data)
        });
        game.preview_assets.append(assets);
        roblox_editor_core::embedded_assets::address::keep(&self.doc.dom);
        game.doc = self.doc;
        game.preview_fly_scale = 1.0;
        // Both hosts play a place with Roblox editor's in-game menu, topbar and
        // backpack. A staged model has no avatar and keeps its clean viewport.
        game.show_core_gui = self.kind == DocKind::Place;
        install_sprites(game);
        // The host's level (graphics_quality.rs) if it chose one, else the highest.
        // The website's player follows its device already (page_quality.rs).
        if game.page_quality.is_none() {
            game.preview_quality = roblox_editor_core::offline::enabled().then(|| {
                roblox_editor_core::graphics_quality::get()
                    .map_or_else(roblox_editor_render::quality::Profile::highest, roblox_editor_render::quality::Profile::at)
            });
        }
        match self.kind {
            DocKind::Place => {
                opening::open(game);
                game.preview_assets.opening = reflections::OpeningSurfaces::place(&game.doc, game.renderer.is_some());
            }
            DocKind::Model => {
                game.default_player_scripts = false;
                frame_model(game);
            }
        }
        self.kind
    }
}

/// Plain offline places and mounted previews share the same built-in sprites.
/// The normal asset store always has first choice.
pub fn install_sprites(game: &mut Game) {
    game.preview_sprites = roblox_editor_core::offline::enabled().then(Box::default);
    game.assets.texture_fallback = game.preview_sprites.is_some().then_some(sprites::texture);
}

/// The asset of a host's answer that it has no such file.
pub fn unavailable_asset(bytes: &[u8]) -> Option<u64> {
    let id = bytes.strip_prefix(ASSET_UNAVAILABLE)?.strip_prefix(&8u32.to_le_bytes())?;
    Some(u64::from_le_bytes(id.try_into().ok()?))
}

/// Extend one host-authorized snapshot without replacing the DataModel, scripts
/// or camera. Existing downloads remain immutable until this document closes.
pub fn add_assets(game: &mut Game, count: usize, bytes: &[u8]) -> Result<(), Error> {
    if !roblox_editor_core::offline::enabled() || game.preview_assets.used == 0 {
        return Err(Error::Invalid);
    }
    // A terminal host miss carries only one previously requested ID. It never
    // installs bytes or consumes a snapshot slot.
    if count == 1 && bytes.starts_with(ASSET_UNAVAILABLE) {
        let id = unavailable_asset(bytes).ok_or(Error::Invalid)?;
        if roblox_editor_core::studio_vfs::preview_wait(id).is_none() {
            return Err(Error::Invalid);
        }
        game.preview_asset_unavailable(id);
        roblox_editor_core::assets::preview_delivery::refuse(id);
        return Ok(());
    }
    // The host supplies a pinned Studio rig before Play. Validate the entire
    // record independently of ordinary asset IDs before mounting stock scripts.
    if count == 1 && bytes.starts_with(AVATAR_RECORD) {
        if bytes.len() < 12 || word(&bytes[8..12]) != bytes.len() - 12
            || !roblox_editor_core::studio_vfs::install_avatar(&bytes[12..])
        {
            return Err(Error::Invalid);
        }
        return Ok(());
    }
    let cached = &mut game.preview_assets;
    if count == 1 && bytes.get(12..20) == Some(b"NEXAMAT1") {
        let mut entries = envelope::additions(bytes, count, &cached.materials, cached.material_bytes)?;
        let (id, data) = entries.pop().ok_or(Error::Invalid)?;
        if cached.ids.contains(&id) || !roblox_editor_render::matpack::preview::install(id, data) {
            return Err(Error::Invalid);
        }
        cached.materials.push(id);
        cached.material_bytes += bytes.len();
        // A completed procedural fallback is no longer on the mesh/texture wait
        // list. Requeue only parts using this layer, including viewport frames.
        let modern = doc::use_2022_materials(&game.doc);
        for (scene, cache) in [
            (&game.scene, &mut game.draw_cache),
            (&game.vf_scene, &mut game.vf_draw_cache),
        ] {
            for part in &scene.parts {
                if roblox_editor_render::matpack::entry(part.draw.material_id, modern)
                    .is_some_and(|row| row.pack == id || row.detail == id)
                {
                    cache.refresh_material(part.r);
                }
            }
        }
        game.asset_gen += 1;
        return Ok(());
    }
    let entries = envelope::additions(bytes, count, &cached.ids, cached.used)?;
    if entries.iter().any(|(id, _)| cached.materials.contains(id)) {
        return Err(Error::Invalid);
    }
    let previous = cached.ids.len();
    cached.append(entries);
    cached.used += bytes.len();
    let ids = &cached.ids[previous..].to_vec();
    for &id in ids { roblox_editor_core::assets::preview_delivery::finish(id, true); }
    // (a shirt's or a decal's picture comes after the file that names it)
    let pictures = [ids.as_slice(), &game.assets.wrappers_of(ids)].concat();
    game.assets.retry_ids(ids);
    game.textures.retry_ids(&pictures);
    let meshes: Vec<_> = ids
        .iter()
        .map(|&id| roblox_editor_core::assets::AssetRef { id, version: None })
        .collect();
    game.meshes.retry(&meshes);
    if game.renderer.is_some() {
        for &id in ids {
            if let Some(bytes) = roblox_editor_core::studio_vfs::cached_rbx_asset(id) {
                game.meshes.expect(id, bytes);
            }
        }
    }
    game.retry_sky(ids);
    // A SurfaceAppearance pack that failed before its bytes or maps came is
    // built again, and the parts showing it (hair, layered clothing, dynamic
    // heads) are drawn again.
    let packs = roblox_editor_render::matpack::retry_surface_appearance_packs(ids);
    if !packs.is_empty() {
        for (scene, cache) in [
            (&game.scene, &mut game.draw_cache),
            (&game.vf_scene, &mut game.vf_draw_cache),
        ] {
            for part in &scene.parts {
                if roblox_editor_render::scene::surface_appearance_pack(&game.doc, part.r)
                    .is_some_and(|pack| packs.contains(&pack))
                {
                    cache.refresh_material(part.r);
                }
            }
        }
    }
    game.draw_cache.refresh_preview_assets();
    game.vf_draw_cache.refresh_preview_assets();
    game.asset_gen += 1;
    Ok(())
}

impl Game {
    /// A preview host's graphics quality (1..=21, graphics_quality.rs):
    /// the preview draws at it until the in-game menu changes it, and
    /// scripts read it as SavedQualityLevel.
    pub fn set_preview_quality(&mut self, level: u8) {
        roblox_editor_core::graphics_quality::set(Some(level));
        self.page_quality = None;
        if self.preview_quality.is_some() {
            self.preview_quality = roblox_editor_core::graphics_quality::get().map(roblox_editor_render::quality::Profile::at);
        }
    }
}

impl Game {
    /// Warns about a texture the host cannot deliver, except one that only the
    /// player's own default character shows: that is no fault of the game.
    pub(crate) fn preview_asset_unavailable(&mut self, id: u64) {
        let picture = roblox_editor_core::assets::preview_delivery::finish(id, false);
        self.draw_cache.refresh_held_parts();
        self.vf_draw_cache.refresh_held_parts();
        self.asset_gen += 1;
        if picture
            && (self.preview_assets.named.contains(&id) || !roblox_editor_engine::rig::stock_character_asset(id))
        {
            self.warn(format!("Texture rbxassetid://{id} unavailable in this preview"));
        }
    }
}

/// The cloud assets a file names: in its content, and as any number written in
/// a script or another text, which is how scripts give their asset IDs.
fn named_ids(dom: &WeakDom) -> HashSet<u64> {
    let mut ids = HashSet::new();
    // (a number of six digits or more has one at every sixth byte)
    let mut text = |s: &str| {
        let s = s.as_bytes();
        let mut at = 5;
        while at < s.len() {
            if s[at].is_ascii_digit() {
                let from = s[..at].iter().rposition(|c| !c.is_ascii_digit()).map_or(0, |i| i + 1);
                at += s[at..].iter().position(|c| !c.is_ascii_digit()).unwrap_or(s.len() - at);
                if (6..=19).contains(&(at - from)) {
                    ids.insert(s[from..at].iter().fold(0, |n, c| n * 10 + u64::from(c - b'0')));
                }
            }
            at += 6;
        }
    };
    for inst in dom.descendants() {
        if let Some(ground) = roblox_editor_core::embedded_assets::surround::ground(inst) {
            for face in ground.faces {
                text(face);
            }
        }
        for value in inst.properties.values() {
            match value {
                Variant::String(s) => text(s),
                Variant::ContentId(c) => text(c.as_str()),
                Variant::Content(c) => text(c.as_uri().unwrap_or_default()),
                Variant::Int64(n) if n.unsigned_abs() >= 100_000 => text(&n.to_string()),
                _ => {}
            }
        }
    }
    ids
}

/// Whether the browser should ask for the simulation with shared memory.
/// Its extra workers start only when the engine schedules parallel work.
pub fn runs_parallel_actors(dom: &WeakDom) -> bool {
    roblox_editor_engine::runtime::may_run_actors(dom)
}

/// Bound decoded XML and binary data before adding any synthetic model services.
fn validate(dom: &WeakDom, kind: DocKind) -> Result<Option<RigType>, Error> {
    let mut classes = HashSet::new();
    for item in dom.descendants().skip(1) {
        classes.insert(item.class);
        if classes.len() > MAX_CLASSES {
            return Err(Error::Invalid);
        }
    }
    if kind == DocKind::Model {
        if classes.is_empty()
            || classes
                .iter()
                .any(|c| !doc::is_model_deserializable(c) || doc::is_service(c))
        {
            return Err(Error::Invalid);
        }
        if classes.contains(&ustr("KeyframeSequence"))
            && !(classes.iter().any(|c| doc::is_a(c, "BasePart"))
                && classes
                    .iter()
                    .any(|c| matches!(c.as_str(), "Motor6D" | "Bone" | "AnimationConstraint")))
        {
            return clip::rig_type(dom).map(Some);
        }
    }
    Ok(None)
}

/// Reparent in one DOM to retain joint, attachment and PrimaryPart refs, even
/// across sibling roots. Detach in bulk to avoid quadratic sibling removals.
fn stage(mut dom: WeakDom, title: String) -> Result<Document, Error> {
    let root = dom.root_ref();
    let roots = dom.detach_children(root);
    let workspace = dom.insert(
        root,
        InstanceBuilder::new("Workspace")
            .with_name("Workspace")
            .with_property("Gravity", 0.0f32),
    );
    dom.insert(
        root,
        InstanceBuilder::new("Players")
            .with_name("Players")
            .with_property("CharacterAutoLoads", false),
    );
    let mut mount = None;
    for child in roots {
        let class = dom.get_by_ref(child).ok_or(Error::Invalid)?.class;
        let parent = match class.as_str() {
            "Attachment" | "ParticleEmitter" | "Fire" | "Smoke" | "Sparkles" | "PointLight"
            | "SpotLight" | "SurfaceLight" => *mount.get_or_insert_with(|| {
                dom.insert(
                    workspace,
                    InstanceBuilder::new("Part")
                        .with_name("PreviewOrigin")
                        .with_property("Size", Vector3::new(1., 1., 1.))
                        .with_property("Anchored", true)
                        .with_property("CanCollide", false)
                        .with_property("Transparency", 1.0f32),
                )
            }),
            _ => workspace,
        };
        dom.transfer_within(child, parent);
    }
    let mut doc = Document::from_template_dom(dom, title);
    doc.ensure_current_camera().ok_or(Error::Invalid)?;
    Ok(doc)
}

fn frame_model(game: &mut Game) {
    game.scene.sync(&mut game.doc);
    let mut low = Vec3::splat(f32::INFINITY);
    let mut high = Vec3::splat(f32::NEG_INFINITY);
    let mut visible_part = false;
    for part in &game.scene.parts {
        visible_part |= part.draw.alpha > 0.0;
        let half = part.xf.rot.abs() * (part.size.abs() * 0.5);
        let pos = part.xf.pos;
        if half.is_finite() && pos.is_finite() {
            low = low.min(pos - half);
            high = high.max(pos + half);
        }
    }
    let center = (low + high) * 0.5;
    let half = (high - low) * 0.5;
    // Roblox characters typically face -Z. Show the front and one side.
    game.cam.yaw = 150f32.to_radians();
    game.cam.pitch = -18f32.to_radians();
    if !center.is_finite() || !half.is_finite() {
        game.cam.frame(Vec3::ZERO, 5.0);
    } else if visible_part {
        game.cam.frame_preview(center, half);
    } else {
        // An invisible mount alone fits the emitter, but clips its plume.
        game.cam.frame(center, half.length().max(6.0));
    }
    game.sync_camera_to_doc();
}

impl Game {
    /// A restart can replace the play session before the next touchend.
    /// Never carry gesture ownership into it.
    pub fn reset_preview_touches(&mut self) {
        self.multi_touch.clear();
        self.multi_touch_frame_events.clear();
        self.multi_touch_active_frame = false;
        self.touch_gpe.clear();
        if let Some(session) = &mut self.play {
            session.game.touch_input.clear();
        }
        self.touch_hold = None;
        self.world_fingers.clear();
    }
}

/// The game client creates its own non-replicated camera. Seed its initial
/// pose once so model scripts may still control it for the rest of Play.
pub fn start(game: &mut Game, kind: DocKind) {
    roblox_editor_render::matpack::preview::request_missing();
    if kind == DocKind::Place {
        game.start_play(RunMode::Play, &mut (), true, None);
        return;
    }
    // Continue from the user's orbit in the synthetic model workspace.
    game.sync_camera_to_doc();
    let camera = game.doc.ensure_current_camera().and_then(|r| {
        game.doc
            .dom
            .get_by_ref(r)
            .map(|item| item.properties.clone())
    });
    game.start_play(RunMode::Play, &mut (), true, None);
    if let (Some(camera), Some(client)) = (camera, game.play_side_doc_mut(Side::Client)) {
        if let Some(r) = client.ensure_current_camera() {
            for key in ["CFrame", "Focus", "FieldOfView"] {
                if let Some(value) = camera.get(&ustr(key)) {
                    client.set_prop_live(r, ustr(key), value.clone());
                }
            }
        }
    }
}

#[test]
fn an_opened_file_names_every_number_that_can_be_an_asset() {
    // Runs of digits of every length, apart by every gap, among letters of several bytes.
    let mut text = String::new();
    for gap in ["x", "é/", "id=\"", "://", " \n\t--", "日本語"] {
        for long in (1..=21).chain((1..=8).rev()) {
            let from = text.len() % 9 + long;
            text.extend((0..long).map(|i| char::from(b'0' + ((i * 7 + from) % 10) as u8)));
            text.push_str(gap);
        }
    }
    for cut in (0..20).filter(|&n| text.is_char_boundary(n)) {
        let part = &text[cut..];
        let mut dom = WeakDom::new(InstanceBuilder::new("Folder").with_property("Source", part));
        let root = dom.root_ref();
        dom.insert(root, InstanceBuilder::new("Folder").with_property("Number", -123_456_i64).with_property("Small", 99_999_i64));
        let mut wanted: HashSet<u64> = part
            .split(|c: char| !c.is_ascii_digit())
            .filter(|n| (6..=19).contains(&n.len()))
            .map(|n| n.parse().unwrap())
            .collect();
        assert!(wanted.len() > 60);
        wanted.insert(123_456);
        assert_eq!(named_ids(&dom), wanted);
    }
}
