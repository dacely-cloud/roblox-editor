//! State and input shared by Studio and the standalone player.

use std::collections::HashMap;
use egui::Key;
use glam::Vec3;
use rbx_dom_weak::{InstanceBuilder, types::{Ref, Variant}};
use roblox_editor_core::{doc::{self, Document}, log::{Level, LogLine, tee_log}, mech};
use roblox_editor_render::{camera::Camera, render::Renderer, scene::Scene};

/// A device without a keyboard or mouse that was given one (Device Simulator).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub enum InputFlip {
    #[default]
    None,
    /// A console's mouse was clicked: keyboard and mouse on, Gamepad still preferred.
    Mouse,
    /// A key was pressed: keyboard and mouse on, KeyboardAndMouse preferred.
    Key,
}

/// What a picture still waits for (`Game::loading_left`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Loading {
    /// Parts not drawn yet, mostly for want of something below.
    pub parts: usize,
    /// What may have to come over the network, by kind.
    pub coming: [usize; 3],
    /// What is here and only waits for its turn, by kind: this ends.
    pub here: [usize; 7],
    /// How many different things came so far, by kind. A request raises none of
    /// them, nor does a thing that was dropped and came again.
    pub arrived: [usize; 5],
}

/// One pass of a film: the same moment may be drawn several times, and Play
/// goes on only when its picture is complete.
#[derive(Clone, Copy, Debug, Default)]
pub struct FilmPass {
    /// Play takes its next step.
    pub play: bool,
    /// Simulated time goes on (light, water, effects).
    pub clock: bool,
    /// The world is drawn. Otherwise it is only brought up to date.
    pub draw: bool,
    /// The environment probe goes on, drawing what it needs.
    pub probe: bool,
    /// Where in the pixel the camera looks, in pixels from its middle.
    pub jitter: [f32; 2],
    /// Another size of the picture, while only the probe is made.
    pub size: Option<[u32; 2]>,
}

/// State shared by Studio and the player.
pub struct Game {
    pub phys: crate::keys::PhysicalKeys,
    pub fullscreen: bool,
    /// Whether Play reads and saves the settings the player chose in the in-game menu.
    /// Off until a program that a person plays in turns it on: a test, a tool or a
    /// measurement must neither depend on them nor change them.
    pub keep_game_settings: bool,
    /// Whether Play puts Roblox's default player scripts (PlayerModule,
    /// PlayerScriptsLoader, RbxCharacterSounds) in StarterPlayerScripts, as
    /// Studio does. The REE parity harness runs without them, as REE's
    /// captures do (loopback/clients_private "PlayerScripts={}").
    pub default_player_scripts: bool,
    /// Which player and character scripts Play added this session, and which
    /// the place brought (None: no Play yet, or one that adds none). The
    /// Play worker's game shares it.
    pub script_origin: std::sync::Arc<std::sync::Mutex<Option<roblox_editor_core::default_scripts::ScriptOrigin>>>,
    pub log_cleared: bool,
    pub log_drained: usize,
    /// The last frame something was loading (`loading`), as far as a headless
    /// screenshot run looked (run_harness.rs).
    pub loading_at: u64,
    /// The edit view left parts or terrain for later frames.
    pub(crate) scene_more: bool,
    pub viewport_drawn: bool,
    /// The renderer's pipelines are still being made: frames do everything but draw the world.
    pub viewport_waits: bool,
    /// The quality that `prepare_viewport` has ready, and what frames keep until a newly chosen one is.
    pub(crate) drawn_quality: Option<roblox_editor_render::quality::Profile>,
    pub(crate) held_quality: Option<roblox_editor_render::quality::Profile>,
    pub doc: Document,
    pub cam: Camera,
    /// Where the last picture was drawn from. A view or a fixed shot has a
    /// camera of its own, and `cam` is the player's again afterwards.
    pub(crate) drawn_from: Camera,
    pub scene: Scene,
    /// Cloud asset downloads + disk cache.
    pub assets: roblox_editor_core::assets::AssetStore,
    pub log: Vec<LogLine>,
    pub account: crate::account::Account,
    /// The running Play / Run session, if any.
    pub play: Option<crate::play::PlaySession>,
    /// Edit-mode on-demand Sound loading and preview playback.
    pub edit_audio: crate::edit_audio::EditAudio,
    /// The user's ReShade effects over the 3D views.
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    pub reshade: crate::reshade::Effects,
    pub(crate) play_thread: Option<crate::play_worker::ThreadedPlay>,
    /// Play lost its server or a client to a crash: what happened, until the
    /// editor's message about it is closed or Play starts again.
    pub play_failure: Option<String>,
    /// Non-blocking Play bootstrap in progress on a background worker thread.
    pub(crate) play_starting: Option<crate::play_worker::PendingPlayStart>,
    /// True on the worker-owned `Game` inside `PlayWorker` (so `start_play`
    /// skips spilling its unused `saved_doc` copy to disk).
    pub(crate) is_play_worker_game: bool,
    /// The presenting renderer's capability when this instance only simulates.
    pub worker_surface_reflections: bool,
    pub(crate) worker_planar_reflections: bool,
    /// The session such a `Game` ended, freed with it: whoever stopped Play
    /// has gone on by then.
    pub(crate) ended_play: Option<Box<crate::play::PlaySession>>,
    /// A play-testing teleport's destination, loading (play_teleport.rs).
    pub(crate) teleport_job: Option<crate::play_teleport::TeleportJob>,
    /// The place the next `start_play` plays instead of the edit document,
    /// and how its player arrives (a teleport).
    pub teleport_to: Option<crate::play_teleport::Teleport>,
    /// The live Team Create (universe, place) the Play session began on.
    pub(crate) play_origin: Option<(u64, u64)>,
    /// Stop without the "■ Stopped" line (a teleport's session change).
    pub(crate) quiet_stop: bool,
    pub(crate) play_input_pose_due: bool,
    /// Fixed frame time for deterministic self-tests.
    pub fixed_dt: Option<f32>,
    /// Every drawn frame may be a picture: it redraws all shadows its lights
    /// need instead of a few lights per frame.
    pub still: bool,
    /// This frame only waits for the rest of the scene to load (src/nexa_views.rs):
    /// it updates everything, but draws the world only when a later frame
    /// needs what that leaves behind (a face of the environment probe).
    pub only_waits: bool,
    /// Pictures are taken of the world (src/nexa_views.rs): what metal and
    /// gloss mirror of a room is ready for each of them.
    pub pictures: bool,
    /// A video between two of its frames: this tick updates everything but
    /// draws no picture of the world.
    pub(crate) between_frames: bool,
    /// A film (offscreen/film.rs): what this pass may move and draw.
    pub film: Option<FilmPass>,
    /// Where a held pass of a recording looks from, instead of the game's camera.
    pub(crate) film_view: Option<Camera>,
    /// Whether this pass drew the world, and whether the set has a
    /// reflection probe to wait for.
    pub(crate) film_drawn: bool,
    pub(crate) film_probe: bool,
    /// The rig picker: Some(R15 / R6) is an explicit choice that wins over
    /// the place's setting and the avatar; None (Auto) lets them decide.
    pub play_rig: Option<roblox_editor_engine::rig::RigType>,
    /// Play opens on the client's view, as Studio does (the self-test's
    /// older steps turn this off to watch the server).
    pub play_shows_client: bool,
    /// Allows multi-client Play (`Server & Clients`) to open separate per-client
    /// tabs/OS windows while keeping the main viewport on Server. Disabled in
    /// single-viewport hosts (`roblox-editor-player` and `--no-ui`).
    pub allow_multi_window: bool,
    /// The editor has a tool selected (Select, Move, …): the left button over
    /// a client's view is the tool's and never reaches the game. Set each
    /// frame before input is captured.
    pub studio_tool: bool,
    pub game_cursor_hidden: bool,
    /// Client ID that hid the main OS window cursor from an in-app `Tab::PlayClient`.
    pub client_main_cursor_hidden: Option<u64>,
    /// Cursor grab held on the main OS window by an in-app `Tab::PlayClient`.
    pub client_main_grab: Option<(u64, crate::game_view::LookGrab)>,
    /// Cursor commands sent, newest last (the self-test checks them).
    pub cursor_log: Vec<String>,
    /// Test Here: the character's first spawn point (the camera's position).
    pub play_here: Option<Vec3>,
    /// Where the 3D image is: the whole panel, or a simulated device's screen.
    pub viewport_rect: egui::Rect,
    /// The pixels of the picture drawn in it.
    pub(crate) view_pixels: [f32; 2],
    /// Full OS window / screen size in logical points (`ctx.content_rect().size()`),
    /// used to determine device orientation when the 3D viewport is a docked
    /// panel narrower than the full screen (e.g. iPad landscape Desktop UI).
    pub window_screen_size: Option<[f32; 2]>,
    /// Real device safe-area insets `[left, top, right, bottom]` in logical
    /// points (e.g. iOS Dynamic Island / notch & home bar on mobile web/Android).
    /// Used when `device` (the desktop Device Simulator) is `None`.
    pub native_safe_insets: [f32; 4],
    /// The simulated device (Device Simulator) and its place in the panel.
    pub device: Option<crate::device_view::DeviceView>,
    /// The 3D panel, around the device.
    pub view_panel: egui::Rect,
    /// Mouse-as-touch on a simulated phone or tablet, and whether each
    /// finger began over a GUI that took it (gameProcessedEvent).
    pub touch: crate::touch::TouchEmu,
    pub(crate) touch_gpe: HashMap<u32, bool>,
    /// The finger that rests on the 3D world and holds the mouse button there.
    pub(crate) touch_hold: Option<u32>,
    /// The fingers that began on the 3D world, and where they are.
    pub(crate) world_fingers: HashMap<u32, egui::Pos2>,
    /// Native multi-touch tracker for real touchscreens (mobile web / Android).
    pub multi_touch: crate::touch::MultiTouchTracker,
    /// Which multi-window client (`ClientWindowState::client_id`) currently
    /// owns active touches in `multi_touch` / `touch`, so switching focus
    /// cancels held fingers on that client before clearing shared state.
    pub(crate) touch_window_owner: Option<u64>,
    pub(crate) multi_touch_active_frame: bool,
    pub(crate) multi_touch_frame_events: Vec<(crate::touch::TouchEvent, bool)>,
    /// A key (or a console's mouse) was used on a device without them.
    pub input_flip: InputFlip,
    /// The modifier keys last frame (LeftAlt, Shift and Ctrl count as keys
    /// for the flip above).
    pub(crate) mods_prev: egui::Modifiers,
    /// The Device Simulator's virtual controller is on (its Controller
    /// Emulator panel is open): keys drive a gamepad.
    pub controller_on: bool,
    pub frame_no: u64,
    /// Last `frame_no` on which `sync_view_draws` uploaded scene draws to the GPU.
    pub(crate) last_view_draws_frame: u64,
    pub snap_move: bool,
    pub move_inc: f32,
    pub snap_rotate: bool,
    pub rotate_inc: f32,
    pub local_space: bool,
    /// ScreenGuis / SurfaceGuis / BillboardGuis: textures, fonts, hover, focus.
    pub gui: roblox_editor_engine::gui::Gui,
    /// The game holds the cursor (UserInputService.MouseBehavior while playing).
    pub game_grab: Option<crate::game_view::LookGrab>,
    /// Active right-drag camera look with the cursor grabbed.
    pub look_grab: Option<crate::game_view::LookGrab>,
    /// True on the frame a right-drag `look_grab` ended (suppresses context menu on release).
    pub look_grab_ended: bool,
    /// Locked grab failed once (e.g. X11): use Confined from then on.
    pub grab_use_confined: bool,
    /// The engine's right-mouse pan is on: a right press the GUI didn't
    /// take holds the mouse until the button comes up (game_view
    /// `update_game_mouse`).
    pub right_pan: bool,
    /// Where the pointer was last over the running game (`update_game_mouse`).
    pub(crate) mouse_at: Option<egui::Pos2>,
    /// The right button began the camera's lock of the mouse (`look_held_by_button`).
    pub(crate) look_button: Option<crate::game_view::LookButton>,
    /// Where the scripts run beside the view: the last input sent to them, and
    /// the last one they had run with when they answered.
    pub(crate) inputs: Option<(u64, u64)>,
    /// `frame_no` on which `pre_capture_focused_client_input` already
    /// accumulated locked mouse deltas in single-window mode before `play_tick`.
    pub pre_captured_mouse_frame: u64,
    pub render_state: Option<egui_wgpu::RenderState>,
    pub renderer: Option<Box<Renderer>>,
    pub(crate) automatic_quality: roblox_editor_render::quality::Automatic,
    /// Manual graphics selection belongs to the preview window, across Play/Stop.
    pub(crate) preview_quality: Option<roblox_editor_render::quality::Profile>,
    /// The website player's automatic quality, until the page or the player chooses a level.
    pub(crate) page_quality: Option<crate::page_quality::PageQuality>,
    /// This is the website's player, whose 3D picture is smaller on the lowest levels.
    pub(crate) page_picture: bool,
    pub(crate) quality_frame_at: Option<(roblox_editor_core::time::Instant, bool)>,
    pub(crate) quality_cpu_ms: f32,
    pub quality_frame_cpu_ms: Option<f32>,
    /// The document's Highlights, kept from its change journal (viewport.rs).
    pub highlight_index: Option<roblox_editor_core::doc::ClassIndex>,
    /// The document's ForceFields, kept from its change journal (game_view.rs).
    pub forcefield_index: Option<roblox_editor_core::doc::ClassIndex>,
    /// Accumulated animation clock (seconds) for ForceField visuals in Edit and Play.
    pub forcefield_clock: f32,
    /// ParticleEmitters, Beams and Trails (round 25).
    pub effects: roblox_editor_render::effects::Effects,
    /// Flight speed multiplier selected with right button + wheel in this preview.
    pub(crate) preview_fly_scale: f32,
    pub(crate) preview_assets: crate::preview::PreviewAssets,
    pub(crate) preview_sprites: Option<Box<crate::preview::Sprites>>,
    /// Accumulated dt for `effects` across skipped background-Server render frames.
    pub(crate) effects_accum_dt: f32,
    /// Loaded MeshPart / SpecialMesh geometry.
    pub meshes: roblox_editor_core::assets::MeshCache,
    pub textures: roblox_editor_core::assets::TextureCache,
    /// Clothing-template box meshes by body part name.
    pub clothing_meshes: std::collections::HashMap<String, u32>,
    /// The parts inside drawn ViewportFrames (vf_render.rs), drawn by the
    /// same `sync_draws` as the world's, with their own draw cache.
    pub vf_scene: Scene,
    pub vf_draw_cache: crate::game_view::DrawCache,
    pub vf_draws_asset_gen: u64,
    /// Last frame: (loaded meshes drawn, textured parts, decals, clothed body parts).
    pub draw_stats: [usize; 4],
    /// What the renderer holds per part.
    pub draw_cache: crate::game_view::DrawCache,
    /// Bumped whenever a downloaded asset arrives (parts waiting on one are redone).
    pub asset_gen: u64,
    pub draws_asset_gen: u64,
    /// matpack::generation(), wrap::generation(), skin::base_generation(),
    /// and studio_vfs::generation() last seen.
    pub material_gen: u64,
    pub wrap_gen: u64,
    pub skin_gen: u64,
    pub vfs_gen: u64,
    pub device_content_gen: u64,
    /// Uploaded layered-clothing pieces: (fitting, piece) → (mesh, centre, extent).
    pub wrap_meshes: HashMap<(usize, usize), (u32, glam::Vec3, glam::Vec3)>,
    /// Fitting failures already reported.
    pub wrap_warned: std::collections::HashSet<String>,
    /// Triangles in the drawn voxel terrain.
    pub terrain_tris: usize,
    /// The terrain as last drawn (document id, Terrain, voxels), so an edit
    /// re-meshes only the chunks it changed (round 21).
    pub terrain_drawn: Option<(u64, rbx_dom_weak::types::Ref, roblox_editor_core::terrain::Voxels)>,
    /// Monotonic revision bumped whenever `terrain_drawn` changes content or clears.
    pub terrain_rev: u64,
    /// Length + FNV-1a hash of the last decoded `Terrain.SmoothGrid` bytes so
    /// Edit ↔ Play switches with identical terrain skip re-decoding `Voxels`.
    pub terrain_grid_sig: Option<(usize, u64)>,
    /// The shared grid the drawn voxels copy (`roblox_editor_core::terrain_store`)
    /// and the revision they are at, when the SmoothGrid stands for one.
    pub terrain_shared: Option<(std::sync::Arc<roblox_editor_core::terrain_store::Shared>, u64)>,
    /// Terrain shader parameters to rebuild (colours, packs arriving), and
    /// the material-pack generation they were built at.
    pub terrain_params_dirty: bool,
    pub terrain_params_gen: u64,
    /// The palette's generation, with the document, its materials and the packs it was read from.
    pub terrain_palette: Option<((u64, u64, u64), u64)>,
    pub terrain_present: [bool; roblox_editor_core::terrain::MATERIAL_SLOTS],
    /// Chunks with Grass tops (decoration candidates) and those whose blades
    /// are built.
    pub terrain_grass_chunks: std::collections::HashSet<[i32; 3]>,
    pub terrain_grass_built: std::collections::HashSet<[i32; 3]>,
    pub terrain_grass_density: f32,
    pub terrain_grass_length: f32,
    /// The water look last drawn (WaterColor, WaterTransparency, WaterReflectance).
    pub terrain_water_look: Option<([u8; 3], f32, f32)>,
    /// Terrain water's waves and clearness for the water pass (round 24).
    pub water_waves: roblox_editor_render::water::WaterLook,
    /// Studio's scene environment probe (env_probe.rs).
    pub env_probe: roblox_editor_engine::env_probe::EnvProbe,
    /// A brush stroke's voxels, the chunks it touched and whether water may
    /// have changed: drawn next frame without decoding the grid.
    pub terrain_brushed: Option<(roblox_editor_core::terrain::Voxels, Vec<[i32; 3]>, bool)>,
    /// Coarse terrain levels (a streaming game's distant terrain), drawn
    /// beyond the voxels and never collided with; their changed chunks are
    /// meshed each frame.
    pub terrain_lod: roblox_editor_core::terrain::LodTerrain,
    /// Coarse terrain chunks meshed elsewhere (the gameplay worker's Game),
    /// to hand to the renderer.
    pub terrain_lod_meshes: Vec<roblox_editor_core::terrain::LodMesh>,
    /// Local lights, sky faces and the sky-visibility map.
    pub lighting: crate::game_view::LightingState,
    /// The 3D view rendered at this many pixels instead of its panel's
    /// (camera aspect from it; drawn scaled into the panel): self-test
    /// steps that compare with a Studio capture at Studio's view size.
    pub view_render_size: Option<[u32; 2]>,
    /// Debounce state for live viewport resizing `(desired_size, changed_at)` so
    /// dragging a window border or dock splitter does not reallocate all 3D
    /// render targets on every single pixel step.
    pub(crate) viewport_resize_pending: Option<([u32; 2], roblox_editor_core::time::Instant)>,
    /// Extra 3D adornments for this frame (Team Create collaborator camera gizmos).
    pub extra_adorn: Vec<roblox_editor_render::adorn::AdornDraw>,
    /// Collected 3D adornments for the active frame (`extra_adorn` + depth-tested
    /// Workspace/CoreGui/PlayerGui adornments), reused across frames.
    pub(crate) frame_adorn: Vec<roblox_editor_render::adorn::AdornDraw>,
    /// Extra Highlight draws for this frame (Team Create collaborator selections).
    pub extra_highlights: Vec<roblox_editor_render::highlight::HighlightDraw>,
    /// Whether Play Core UI (`CoreGui`: topbar, leaderboard, chat, backpack, …)
    /// is shown (View > Show Core UI; off by default in `--headless` runs).
    pub show_core_gui: bool,
    pub show_wireframe: bool,
    #[cfg(test)]
    pub(crate) force_native_touch: bool,
    #[cfg(test)]
    pub(crate) force_hardware_keyboard: bool,
}

#[cfg(not(test))]
static LAST_WINDOW_SCREEN_SIZE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(not(test))]
fn store_window_screen_size(size: [f32; 2]) {
    if size[0].is_finite() && size[1].is_finite() && size[0] > 0.0 && size[1] > 0.0 {
        let packed = ((size[0].to_bits() as u64) << 32) | (size[1].to_bits() as u64);
        LAST_WINDOW_SCREEN_SIZE.store(packed, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(not(test))]
fn load_window_screen_size() -> Option<[f32; 2]> {
    let packed = LAST_WINDOW_SCREEN_SIZE.load(std::sync::atomic::Ordering::Relaxed);
    if packed == 0 {
        return None;
    }
    let w = f32::from_bits((packed >> 32) as u32);
    let h = f32::from_bits(packed as u32);
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some([w, h])
}

#[cfg(test)]
pub(crate) static TOUCH_VM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Game {
    /// Active native safe-area insets `[left, top, right, bottom]` clamped so
    /// the safe rect stays valid inside `rect`, or `[0.0; 4]` when none are
    /// active (desktop, or when the Device Simulator overrides them).
    pub fn active_native_safe_insets(&self, rect: egui::Rect) -> [f32; 4] {
        if self.device.is_some() || !self.native_touch_mode() || !rect.is_positive() {
            return [0.0; 4];
        }
        let [mut l, mut t, mut r, mut b] = self.native_safe_insets;
        l = if l.is_finite() { l.max(0.0) } else { 0.0 };
        t = if t.is_finite() { t.max(0.0) } else { 0.0 };
        r = if r.is_finite() { r.max(0.0) } else { 0.0 };
        b = if b.is_finite() { b.max(0.0) } else { 0.0 };
        let max_h = (rect.width() - 64.0).max(0.0);
        if l + r > max_h && (l + r) > 0.0 {
            let s = max_h / (l + r);
            l *= s;
            r *= s;
        }
        let max_v = (rect.height() - 64.0).max(0.0);
        if t + b > max_v && (t + b) > 0.0 {
            let s = max_v / (t + b);
            t *= s;
            b *= s;
        }
        [l, t, r, b]
    }

    /// Safe-area rectangle inside `rect` in window/egui points when running on
    /// a real touch device with hardware cutouts (`native_safe_insets`).
    pub fn native_safe_rect(&self, rect: egui::Rect) -> egui::Rect {
        if !rect.is_positive() {
            return rect;
        }
        let [l, t, r, b] = self.active_native_safe_insets(rect);
        egui::Rect::from_min_max(
            egui::pos2(rect.min.x + l, rect.min.y + t),
            egui::pos2(
                (rect.max.x - r).max(rect.min.x + l + 1.0),
                (rect.max.y - b).max(rect.min.y + t + 1.0),
            ),
        )
    }

    /// Camera.ViewportSize: a simulated device's safe area in its points,
    /// else a real touch device's safe area, else the view in window points.
    pub fn script_view_size(&self) -> [f32; 2] {
        match &self.device {
            Some(v) => v.safe_size(),
            None => {
                let r = self.native_safe_rect(self.viewport_rect);
                [r.width(), r.height()]
            }
        }
    }

    /// Records the full OS window / screen size in logical points so
    /// `device_input()` can determine screen orientation even when the 3D
    /// viewport is narrowed by docked Desktop UI panels (or stepped on a
    /// background Play worker thread).
    pub fn note_window_screen_size(&mut self, size: egui::Vec2) {
        if size.x.is_finite() && size.y.is_finite() && size.x > 0.0 && size.y > 0.0 {
            let s = [size.x, size.y];
            self.window_screen_size = Some(s);
            #[cfg(not(test))]
            store_window_screen_size(s);
        }
    }

    /// True when running on a real touch device (mobile web / Android / iOS)
    /// without the desktop Device Simulator active.
    pub fn native_touch_mode(&self) -> bool {
        #[cfg(test)]
        if self.device.is_none() && self.force_native_touch {
            return true;
        }
        #[cfg(target_os = "android")]
        if (roblox_editor_core::android_ffi::is_chromeos()
            && !roblox_editor_core::roblox_editor_settings::mobile_ui())
            || roblox_editor_core::android_ffi::has_hardware_keyboard()
        {
            return false;
        }
        // Keep touch mode active on iOS/iPadOS even when a Smart Keyboard /
        // Magic Keyboard is attached so real finger touches (camera drag,
        // thumbstick, jump) continue working alongside hardware WASD.
        self.device.is_none()
            && (cfg!(any(target_os = "android", target_os = "ios"))
                || (cfg!(target_arch = "wasm32")
                    && (roblox_editor_core::roblox_editor_settings::mobile_ui()
                        || roblox_editor_core::roblox_editor_settings::touch_device())))
    }

    /// What the client is told about its device: the simulated device's own
    /// input, else real mobile touch when running on a touch screen, else
    /// Studio's desktop; a key on a phone, or a mouse or key on a console,
    /// turns its keyboard and mouse on until the next touch.
    pub fn device_input(&self) -> roblox_editor_engine::runtime::ext::DeviceInput {
        use roblox_editor_core::devices::{DisplaySize, InputFlags, Preferred};
        let mut d = match &self.device {
            Some(v) => v.input(),
            None if self.native_touch_mode() => {
                let w = self.viewport_rect.width().max(1.0);
                let h = self.viewport_rect.height().max(1.0);
                let safe = self.active_native_safe_insets(self.viewport_rect);
                #[cfg(not(test))]
                let win_size = self.window_screen_size.or_else(load_window_screen_size);
                #[cfg(test)]
                let win_size = self.window_screen_size;
                // On a tablet in landscape Desktop UI, docked sidebars
                // (Explorer + Properties) can make the center 3D panel taller
                // than wide (`h > w`). Check the actual window/screen
                // orientation so `PlayerGui.CurrentScreenOrientation` does not
                // flip to Portrait and expand Roblox's DynamicThumbstick to
                // 100% width across the right-side camera drag zone.
                let portrait = match win_size {
                    Some([sw, sh]) if !roblox_editor_core::roblox_editor_settings::mobile_ui() => {
                        sh > sw && h > w
                    }
                    Some([sw, sh]) => sh > sw,
                    None => h > w,
                };
                #[cfg(test)]
                let hw_keyboard = self.force_hardware_keyboard;
                #[cfg(all(not(test), target_os = "ios"))]
                let hw_keyboard = roblox_editor_core::ios_ffi::has_hardware_keyboard();
                #[cfg(all(not(test), not(target_os = "ios")))]
                let hw_keyboard = false;
                let [disp_w, disp_h] = win_size.unwrap_or([w, h]);
                roblox_editor_engine::runtime::ext::DeviceInput {
                    flags: InputFlags {
                        touch: true,
                        keyboard: hw_keyboard,
                        mouse: false,
                        gamepad: false,
                        ten_foot: false,
                        preferred: Preferred::Touch,
                    },
                    portrait,
                    screen: [w, h],
                    safe,
                    display_size: if disp_w.min(disp_h) < 600.0 {
                        DisplaySize::Small
                    } else {
                        DisplaySize::Medium
                    },
                    simulated: false,
                    flip: false,
                    id: 0,
                    own_pad: false,
                }
            }
            None => Default::default(),
        };
        if (d.simulated || self.native_touch_mode()) && !(d.flags.keyboard && d.flags.mouse) && self.input_flip != InputFlip::None {
            d.flip = true;
            d.flags.keyboard = true;
            d.flags.mouse = true;
            if self.input_flip == InputFlip::Key || d.flags.preferred == Preferred::Touch {
                d.flags.preferred = Preferred::KeyboardAndMouse;
            }
        }
        if roblox_editor_engine::mouse_lock::virtual_mouse_active() {
            d.flags.mouse = true;
        }
        // The player's own controller: PreferredInput is Gamepad while it was
        // used last, and from the start where there is only touch beside it
        // (creator docs, UserInputService.PreferredInput).
        let input = self.play.as_ref().and_then(|s| s.client.as_ref()?.world.as_ref()).map(|w| &w.input);
        if let Some(input) = input.filter(|i| self.device.is_none() && !self.controller_on && i.gamepad_mask() != 0) {
            d.flags.gamepad = true;
            if input.centre_dot || !(d.flags.keyboard || d.flags.mouse) {
                d.flags.preferred = Preferred::Gamepad;
            }
        }
        // The virtual controller connects a gamepad at once; PreferredInput
        // turns Gamepad with its first key, or at once on a device that
        // already has one (the TV) (measured).
        if self.controller_on {
            let used = self.play.as_ref().is_some_and(|s| s.virtual_pad.used);
            if used || d.flags.gamepad {
                d.flags.preferred = Preferred::Gamepad;
            }
            d.flags.gamepad = true;
        }
        // (a client with no screen at all, a headless one, is Small: REE
        // readonly_properties "service GuiService.ViewportDisplaySize
        // EnumItem(Enum.DisplaySize.Small)", style_queries "device ...
        // Enum.DisplaySize.Small" on a headless playing client)
        if self.device.is_none() && !self.viewport_rect.is_positive() {
            d.display_size = DisplaySize::Small;
        }
        d
    }

    /// Touch mode for a Client viewport (including multi-window `ClientWindowState`
    /// viewports where `s.showing == Side::Server`).
    pub fn client_touch_mode(&self) -> bool {
        let sim_touch = self
            .device
            .as_ref()
            .map(|v| v.device.flags())
            .is_some_and(|f| f.touch && !f.mouse);
        (sim_touch || self.native_touch_mode())
            && self
                .play
                .as_ref()
                .is_some_and(|s| s.mode == roblox_editor_engine::runtime::RunMode::Play)
    }

    /// Touch mode: Play on a simulated touch device without a mouse (phones,
    /// tablets, the TV), or natively on a real mobile touchscreen.
    pub fn touch_mode(&self) -> bool {
        self.client_touch_mode()
            && self
                .play
                .as_ref()
                .is_some_and(|s| s.showing == roblox_editor_engine::runtime::Side::Client)
    }

    /// The device screen's centre and extent in GUI coordinates (the
    /// second finger mirrors about the whole screen's centre, measured).
    pub fn touch_frame(&self) -> Option<(egui::Pos2, egui::Rect)> {
        if let Some(v) = self.device.as_ref() {
            let o = egui::vec2(-v.safe.left, -v.safe.top - mech::GUI_TOP_INSET);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO + o, egui::vec2(v.logical[0], v.logical[1]));
            Some((screen.center(), screen))
        } else if self.native_touch_mode() {
            let [l, t, _, _] = self.active_native_safe_insets(self.viewport_rect);
            let screen = egui::Rect::from_min_size(
                egui::pos2(-l, -t - mech::GUI_TOP_INSET),
                self.viewport_rect.size(),
            );
            Some((screen.center(), screen))
        } else {
            None
        }
    }

    /// A window point in the view as GUI-space coordinates (InputObject /
    /// Mouse positions are below the top bar, from the safe area's corner on
    /// a device): x, y from the view's (or safe area's) top-left.
    pub fn view_xy(&self, p: egui::Pos2) -> [f32; 2] {
        match &self.device {
            Some(v) => {
                let q = v.to_device(p);
                [q.x - v.safe.left, q.y - v.safe.top]
            }
            None => {
                let [l, t, _, _] = self.active_native_safe_insets(self.viewport_rect);
                [p.x - self.viewport_rect.min.x - l, p.y - self.viewport_rect.min.y - t]
            }
        }
    }

    /// The user's effects follow their settings; before the frame's views.
    pub fn tick_effects(&mut self, ctx: &egui::Context) {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
        self.reshade.tick(ctx, self.renderer.as_deref_mut(), self.render_state.as_ref());
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        let _ = ctx;
    }

    /// Before the process ends without dropping the game: what the effects
    /// have to save is written, and the note that they were starting goes.
    pub fn close_effects(&mut self) {
        #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
        drop(std::mem::take(&mut self.reshade));
    }

    pub fn new(render_state: Option<egui_wgpu::RenderState>) -> Self {
        let mut gpu_name: Option<String> = None;
        let renderer = render_state.as_ref().map(|rs| {
            roblox_editor_render::gpu_health::watch(&rs.adapter, &rs.device);
            // Weak-GPU mode and the renderer's binding set (gpu_caps.rs),
            // before automatic_quality below takes its first level.
            let caps = roblox_editor_render::gpu_caps::GpuCaps::of_adapter(&rs.adapter, &rs.device);
            gpu_name = Some(caps.name.clone());
            roblox_editor_core::roblox_editor_settings::set_weak_gpu(roblox_editor_render::gpu_caps::decide_lowend(&caps));
            // The driver's pipeline cache from the last run, before the
            // first pipelines are made (pipeline_cache.rs).
            roblox_editor_render::pipeline_cache::init(&rs.device, &rs.adapter.get_info(), roblox_editor_core::assets::cache_dir());
            let mut renderer = Renderer::with_caps_boxed(&rs.device, &rs.queue, &caps);
            // (a test compiles only what it draws)
            if !cfg!(test) {
                renderer.prebuild_pipelines(&rs.device, &rs.queue);
            }
            renderer
        });
        let automatic_quality = match gpu_name.as_deref() {
            Some(name) => roblox_editor_render::quality::Automatic::for_gpu(name),
            None => Default::default(),
        };
        Self {
            phys: Default::default(),
            fullscreen: false,
            keep_game_settings: false,
            default_player_scripts: true,
            script_origin: Default::default(),
            log_cleared: false,
            log_drained: 0,
            loading_at: 0,
            scene_more: false,
            viewport_drawn: false,
            viewport_waits: false,
            drawn_quality: None,
            held_quality: None,
            doc: Document::new_place(),
            cam: Camera::default(),
            drawn_from: Camera::default(),
            scene: Scene::default(),
            assets: Default::default(),
            log: Vec::new(),
            account: crate::account::Account::new(),
            play: None,
            edit_audio: Default::default(),
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            reshade: Default::default(),
            play_thread: None,
            play_failure: None,
            play_starting: None,
            ended_play: None,
            is_play_worker_game: false,
            worker_surface_reflections: false,
            worker_planar_reflections: false,
            teleport_job: None,
            teleport_to: None,
            quiet_stop: false,
            play_origin: None,
            play_input_pose_due: false,
            fixed_dt: None,
            still: false,
            only_waits: false,
            pictures: false,
            between_frames: false,
            film: None,
            film_view: None,
            film_drawn: false,
            film_probe: false,
            play_rig: None,
            play_shows_client: true,
            allow_multi_window: true,
            studio_tool: false,
            game_cursor_hidden: false,
            client_main_cursor_hidden: None,
            client_main_grab: None,
            cursor_log: Vec::new(),
            play_here: None,
            viewport_rect: egui::Rect::NOTHING,
            view_pixels: [0.0; 2],
            window_screen_size: None,
            native_safe_insets: [0.0; 4],
            device: None,
            view_panel: egui::Rect::NOTHING,
            touch: Default::default(),
            touch_gpe: HashMap::new(),
            touch_hold: None,
            world_fingers: HashMap::new(),
            multi_touch: Default::default(),
            touch_window_owner: None,
            multi_touch_active_frame: false,
            multi_touch_frame_events: Vec::new(),
            input_flip: InputFlip::None,
            mods_prev: egui::Modifiers::NONE,
            controller_on: false,
            frame_no: 0,
            last_view_draws_frame: u64::MAX,
            snap_move: mech::SNAP_ON_BY_DEFAULT,
            move_inc: mech::MOVE_SNAP,
            snap_rotate: mech::SNAP_ON_BY_DEFAULT,
            rotate_inc: mech::ROTATE_SNAP_DEG,
            local_space: false,
            gui: Default::default(),
            game_grab: None,
            look_grab: None,
            look_grab_ended: false,
            grab_use_confined: !roblox_editor_engine::mouse_lock::platform_locks(),
            right_pan: false,
            mouse_at: None,
            look_button: None,
            inputs: None,
            pre_captured_mouse_frame: u64::MAX,
            render_state,
            renderer,
            automatic_quality,
            preview_quality: None,
            page_quality: None,
            page_picture: false,
            quality_frame_at: None,
            quality_cpu_ms: 0.0,
            quality_frame_cpu_ms: None,
            highlight_index: None,
            forcefield_index: None,
            forcefield_clock: 0.0,
            effects: Default::default(),
            preview_fly_scale: 1.0,
            preview_assets: Default::default(),
            preview_sprites: None,
            effects_accum_dt: 0.0,
            meshes: Default::default(),
            textures: Default::default(),
            clothing_meshes: Default::default(),
            vf_scene: Scene::viewport_frames(),
            vf_draw_cache: Default::default(),
            vf_draws_asset_gen: 0,
            draw_stats: [0; 4],
            draw_cache: Default::default(),
            asset_gen: 0,
            draws_asset_gen: 0,
            material_gen: 0,
            wrap_gen: 0,
            skin_gen: 0,
            vfs_gen: 0,
            device_content_gen: 0,
            wrap_meshes: HashMap::new(),
            wrap_warned: Default::default(),
            terrain_tris: 0,
            terrain_drawn: None,
            terrain_rev: 0,
            terrain_grid_sig: None,
            terrain_shared: None,
            terrain_params_dirty: true,
            terrain_params_gen: u64::MAX,
            terrain_palette: None,
            terrain_present: [false; roblox_editor_core::terrain::MATERIAL_SLOTS],
            terrain_grass_chunks: Default::default(),
            terrain_grass_built: Default::default(),
            terrain_grass_density: -1.0,
            terrain_grass_length: -1.0,
            terrain_water_look: None,
            water_waves: Default::default(),
            env_probe: Default::default(),
            terrain_brushed: None,
            terrain_lod: Default::default(),
            terrain_lod_meshes: Vec::new(),
            lighting: Default::default(),
            view_render_size: None,
            viewport_resize_pending: None,
            extra_adorn: Vec::new(),
            frame_adorn: Vec::new(),
            extra_highlights: Vec::new(),
            show_core_gui: true,
            show_wireframe: false,
            #[cfg(test)]
            force_native_touch: false,
            #[cfg(test)]
            force_hardware_keyboard: false,
        }
    }
}

fn timestamp() -> String {
    // Studio's Output timestamp: HH:MM:SS.mmm in local time.
    let ms = roblox_editor_core::time::SystemTime::now()
        .duration_since(roblox_editor_core::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let secs = (ms / 1000) as i64;
    let offset = chrono::DateTime::from_timestamp(secs, 0)
        .map(|t| t.with_timezone(&chrono::Local).offset().local_minus_utc())
        .unwrap_or(0);
    let s = ((ms / 1000) as i64 + offset as i64).rem_euclid(86_400) as u64;
    format!("{:02}:{:02}:{:02}.{:03}", s / 3600, (s / 60) % 60, s % 60, ms % 1000)
}

impl Game {
    pub fn push_log(&mut self, level: Level, text: impl Into<String>) {
        let text = text.into();
        if matches!(level, Level::Warn | Level::Error) {
            eprintln!("[{level:?}] {text}");
            roblox_editor_core::log::mirror_play_log(level, &text);
        }
        tee_log(&text);
        self.log.push(LogLine {
            at: timestamp(),
            level,
            text,
        });
        self.trim_output();
    }

    pub(crate) fn append_play_output(&mut self, lines: Vec<LogLine>) {
        if !lines.is_empty() {
            self.log.extend(lines);
            self.trim_output();
        }
    }

    fn trim_output(&mut self) {
        // Studio Settings > Output > Maximum Output Lines (5000: past it the
        // oldest fifth goes).
        let max = max_output_lines().clamp(10.0, 1e7) as usize;
        if self.log.len() > max {
            let n = self.log.len() - max - 1 + max / 5;
            self.log.drain(0..n);
            self.log_drained += n;
        }
    }
    pub fn info(&mut self, t: impl Into<String>) {
        self.push_log(Level::Info, t)
    }
    /// A simulated device without a keyboard, or a native touch device,
    /// gains a keyboard and mouse until the next touch. The virtual
    /// controller takes every key while it's on.
    pub(crate) fn prefer_keyboard_for_press(&mut self) {
        let text_focused = self.gui.focus.is_some()
            || self
                .play
                .as_ref()
                .is_some_and(|s| s.client_windows.iter().any(|w| w.gui.focus.is_some()));
        let can_flip = self.device.as_ref().is_some_and(|v| !v.device.flags().keyboard)
            || (self.native_touch_mode() && !text_focused);
        if !self.controller_on && can_flip {
            self.input_flip = InputFlip::Key;
        }
    }

    /// While the client of a Play session is shown: this frame's key presses
    /// go to the game (UserInputService, the hotbar, the in-game menu) and
    /// are taken out of the input so no editor shortcut sees them. Shared by
    /// the editor and the no-UI mode (`--no-ui`), where Escape also reaches
    /// the game's scripts (gameProcessedEvent true) as well as opening the
    /// menu, and no editor shortcut (F5, Shift+F5, F8) comes first.
    pub fn game_keys(&mut self, ctx: &egui::Context, no_ui: bool) {
        self.phys.reported();
        if self.play_game_input() {
            let core_scripts = self.play.as_ref().is_some_and(|s| s.game.core_scripts_active);
            let esc = ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key { key: Key::Escape, pressed: true, repeat: false, .. }
                    )
                })
            });
            // When a TextBox is focused, Escape blurs the TextBox instead of
            // toggling the Roblox in-game menu.
            let textbox_focused = self.gui.focus.is_some();
            if esc && !core_scripts && !textbox_focused && self.show_core_gui {
                self.menu_escape();
            }
            // Presses this frame: a tap pressed and released within one frame
            // never shows in keys_down, yet scripts must see it. The key
            // positions are physical, like Roblox's KeyCodes (src/keys.rs).
            // (When CoreScripts run and no TextBox is focused, Escape goes to
            // the client runtime so SettingsHub's ContextActionService handles it.
            // Not while Core UI is hidden: SettingsHub would open unseen and its
            // RbxSettingsHubStopCharacter binding would hold the character.)
            let pass = ctx.cumulative_pass_nr();
            let taps: Vec<Key> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key {
                            key,
                            physical_key,
                            pressed: true,
                            repeat: false,
                            ..
                        } if (core_scripts && !textbox_focused && self.show_core_gui) || physical_key.unwrap_or(*key) != Key::Escape => {
                            Some(physical_key.unwrap_or(*key))
                        }
                        _ => None,
                    })
                    .collect()
            });
            // LeftAlt too: pressing it for a pinch flips the phone to keyboard
            // and mouse until the fingers come down (measured in Studio).
            let mods = ctx.input(|i| i.modifiers);
            let pressed = |on: bool, was: bool| on && !was;
            let mod_down = pressed(mods.alt, self.mods_prev.alt) || pressed(mods.shift, self.mods_prev.shift) || pressed(mods.ctrl, self.mods_prev.ctrl);
            self.mods_prev = mods;
            if !taps.is_empty() || mod_down {
                self.prefer_keyboard_for_press();
            }
            // The open menu takes the keys (R, L); the game hears none.
            if core_scripts || !self.game_menu_keys(&taps) {
                // (A focused TextBox has them: game-processed, Enter included.)
                let processed = self.gui.focus.is_some();
                // (The open emote wheel has the digits.)
                let wheel = !core_scripts && self.emotes_open();
                if let Some(s) = self.play.as_mut() {
                    if !processed && !core_scripts && !self.controller_on {
                        s.game.view_taps.extend(taps.iter().copied());
                    }
                    s.game.key_taps.extend(taps.into_iter().map(|key| crate::play::game::KeyTap { key, processed: processed || wheel && digit(key), pass }));
                }
            }
            // No UI: the menu has Escape first, and UserInputService hears it
            // too, as processed (play_tick lets it past the open menu).
            if esc && no_ui && !core_scripts {
                if let Some(s) = self.play.as_mut() {
                    s.game.key_taps.push(crate::play::game::KeyTap { key: Key::Escape, processed: true, pass });
                }
            }
            ctx.input_mut(|i| {
                i.events.retain(
                    |e| !matches!(e, egui::Event::Key { modifiers, .. } if modifiers.is_none()),
                );
            });
        }
    }
    pub fn warn(&mut self, text: impl Into<String>) {
        self.push_log(Level::Warn, text);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push_log(Level::Error, text);
    }
}

impl Game {
    /// Puts the avatar's clothing, face and accessories on a new character
    /// (server DataModel; they replicate like any other instances). The look
    /// is the person's session avatar; the placement is avatar's
    /// (crates/roblox-editor-engine/src/avatar.rs, engine code, which cannot hold an `impl Game`).
    pub fn dress_character(&mut self, model: Ref) {
        let Some(look) = self.account.avatar().cloned() else {
            return;
        };
        roblox_editor_engine::avatar::dress(&mut self.doc, model, &look);
    }
}

type OutputLimit = fn() -> f64;
static OUTPUT_LIMIT: std::sync::OnceLock<OutputLimit> = std::sync::OnceLock::new();

pub fn install_output_limit(limit: OutputLimit) {
    let _ = OUTPUT_LIMIT.set(limit);
}

fn max_output_lines() -> f64 {
    OUTPUT_LIMIT.get().map_or(5000.0, |limit| limit())
}

/// The Studio services a play session can call. A standalone session uses
/// the defaults, with no plug-ins or editor chrome.
pub trait GameHost {
    /// Session services that can run on a gameplay worker. The editor
    /// supplies detached plugin load specifications and a UI publication sink.
    fn play_worker_host(&self) -> Box<dyn GameHost + Send> {
        Box::new(())
    }
    fn capture_play_ui(&mut self, _game: &mut Game) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }
    fn document_changed(&mut self, _doc: &Document) {}
    fn load_plugins(&mut self, _runtime: &roblox_editor_engine::runtime::Runtime) {}
    fn unload_plugins(&mut self, _runtime: &roblox_editor_engine::runtime::Runtime) {}
    fn plugin_pins(&self, _lua: &mlua::Lua) -> std::collections::HashSet<Ref> {
        Default::default()
    }
    fn keep_play_layout(
        &self,
        _old: &roblox_editor_engine::gui::GuiLayoutMap,
        _new: &mut roblox_editor_engine::gui::GuiLayoutMap,
    ) {}
    fn end_test(&mut self, value: String, log: &[LogLine]) {
        roblox_editor_engine::runtime::domains::testing::report_test_run(&value, log);
    }
}

impl GameHost for () {}

/// Whether the player draws something of its own for this file of Studio's: a
/// particle picture, an open font or the gradient sky.
fn has_stand_in(path: &str) -> bool {
    crate::preview::sprites::drawn(path)
        || roblox_editor_engine::open_fonts::stands_in(path)
        || path.starts_with(roblox_editor_render::lighting::DEFAULT_SKY)
}

impl Game {
    pub fn poll_assets(&mut self) {
        for id in roblox_editor_core::assets::preview_delivery::expired() { self.preview_asset_unavailable(id); }
        while let Some(path) = roblox_editor_core::studio_vfs::next_missing_studio_file() {
            if has_stand_in(&path) { continue; }
            if roblox_editor_core::embedded_assets::address::is_ours(&path) {
                self.warn(format!("{path} is not stored in this place; it is left out"));
                continue;
            }
            self.warn(format!("{path} is a file of Roblox Studio that this player does not have; it is left out"));
        }
        for (err, m) in roblox_editor_core::studio_content::take_messages() {
            if err { self.error(m) } else { self.info(m) }
        }
        self.assets.set_client(self.account.shared_client());
        // --fixed-dt: last frame's downloads land now, not whenever (crates/roblox-editor-core/src/sim_clock.rs).
        if roblox_editor_core::sim_clock::on() {
            self.assets.wait_pending(std::time::Duration::from_secs(60));
        }
        let done = self.assets.poll();
        // (finished decodes, composites and mesh parses from the workers:
        // the parts waiting on them are redone)
        self.textures.turns_waited(self.draw_cache.waits_since().into_iter().chain(self.vf_draw_cache.waits_since()).min());
        if self.textures.poll_decoded() | self.meshes.poll() {
            self.asset_gen += 1;
        }
        if roblox_editor_core::load_trace::on() {
            let (pending, loaded) = self.textures.counts();
            roblox_editor_core::load_trace::assets(self.meshes.count(), pending, loaded);
        }
        // (the memory a load's decodes and downloads freed goes back to the
        // system once it settles: crates/roblox-editor-core/src/heap.rs)
        roblox_editor_core::heap::settle(self.textures.counts().0 > 0 || !done.is_empty());
        if !done.is_empty() {
            self.meshes.retry(&done);
            self.textures.retry(&done);
            self.asset_gen += 1;
        }
        // Material texture packs load on their own threads.
        let mat_gen = roblox_editor_render::matpack::generation();
        if mat_gen != self.material_gen {
            self.material_gen = mat_gen;
            self.asset_gen += 1;
        }
        let wrap_gen = roblox_editor_render::wrap::generation();
        if wrap_gen != self.wrap_gen {
            self.wrap_gen = wrap_gen;
            self.asset_gen += 1;
        }
        // Skinned bases parsed on the asset workers: a part drawn at rest
        // until its base is in is posed then, even when no other asset
        // arrives after it (a head whose FaceControls were set before).
        let skin_gen = roblox_editor_render::skin::base_generation();
        if skin_gen != self.skin_gen {
            self.skin_gen = skin_gen;
            self.asset_gen += 1;
        }
        // Web Studio background packs (`studio-extra`, `studio-coreui`, CDN zips)
        // stream files into the in-memory VFS after frame 1.
        let vfs_gen = roblox_editor_core::studio_vfs::generation();
        if vfs_gen != self.vfs_gen {
            self.vfs_gen = vfs_gen;
            self.meshes.retry_local();
            self.textures.retry_local();
            self.asset_gen += 1;
        }
        // Device Play streamed local assets arrive on demand over the LAN link.
        let dev_gen = roblox_editor_core::assets::device_content_generation();
        if dev_gen != self.device_content_gen {
            self.device_content_gen = dev_gen;
            self.meshes.retry_local();
            self.textures.retry_local();
            self.asset_gen += 1;
        }
        for msg in std::mem::take(&mut self.assets.messages) {
            self.info(msg);
        }
        for (level, text) in self.account.poll() {
            self.push_log(level, text);
        }
    }

    /// Whether Play stands still in this pass (a film waiting for its picture).
    pub fn film_holds(&self) -> bool {
        self.film.is_some_and(|pass| !pass.play)
    }

    /// True while material packs are still queued/decoding on background
    /// workers or a newly finished pack generation has not been polled yet.
    pub fn materials_busy(&self) -> bool {
        roblox_editor_render::matpack::busy()
            || roblox_editor_render::matpack::generation() != self.material_gen
    }

    /// Whether the edit view may still change because something it shows is
    /// loading: a file, an image, a mesh, a material, a font, the sky, the
    /// light grid, or parts and terrain left for a later frame.
    pub fn loading(&self) -> bool {
        roblox_editor_core::loading::busy()
            || roblox_editor_core::studio_content::is_installing()
            || self.assets.busy()
            || self.account.busy()
            || self.textures.counts().0 > 0
            || self.meshes.counts().0 > 0
            || self.materials_busy()
            || self.asset_gen != self.draws_asset_gen
            || self.scene_more
            || !self.draw_cache.waiting.is_empty()
            || self.lighting.lightgrid_pending()
    }

    pub fn play_step(&self, dt: f32) -> f32 {
        #[allow(unused_mut)]
        let mut step = self.fixed_dt.unwrap_or_else(|| crate::run_harness::frame_grid(dt));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(fixed) = self.fixed_dt.filter(|_| std::env::var_os("ROBLOX_EDITOR_GAME_CLOCK").is_some()) {
            step += roblox_editor_engine::runtime::take_game_clock_spent(1.0 / fixed);
        }
        step
    }
}

/// Navigation only changes the focus point. Keep the orientation entered in
/// Properties or set by a plugin when mirroring the viewport to the document.
pub fn set_camera_focus_position(camera: &mut rbx_dom_weak::Instance, position: Vec3) {
    let key = rbx_dom_weak::ustr("Focus");
    let mut focus = match camera.properties.get(&key) {
        Some(Variant::CFrame(cf)) => *cf,
        _ => rbx_dom_weak::types::CFrame::identity(),
    };
    focus.position = roblox_editor_core::math::rv3(position);
    camera.properties.insert(key, Variant::CFrame(focus));
}

impl Game {
    pub fn use_saved_camera(&mut self) -> bool {
        let Some(ws) = self.doc.workspace() else {
            return false;
        };
        let cam = match self.doc.prop(ws, "CurrentCamera") {
            Some(Variant::Ref(r)) if self.doc.exists(r) => Some(r),
            _ => self.doc.find_child(ws, "Camera"),
        };
        let Some(xf) = cam.and_then(|c| roblox_editor_render::scene::xform_of(&self.doc, c)) else {
            return false;
        };
        // The origin is a valid position entered in Camera properties.
        if !xf.pos.is_finite() || !xf.rot.is_finite() {
            return false;
        }
        let look = -xf.rot.z_axis;
        let focus = cam.and_then(|c| match self.doc.prop(c, "Focus") {
            Some(Variant::CFrame(f)) => Some(roblox_editor_core::math::v3(f.position)),
            _ => None,
        });
        self.cam = Camera {
            mode: self.cam.mode,
            ..Camera::default()
        };
        self.cam.pos = xf.pos;
        self.cam.set_rotation(xf.rot);
        self.cam.focus = focus
            .filter(|f| f.is_finite())
            .unwrap_or(xf.pos + look * 20.0);
        if let Some(fov) = cam.and_then(|c| roblox_editor_core::doc::f32_of(self.doc.prop(c, "FieldOfView"))) {
            if fov.is_finite() && (1.0..=120.0).contains(&fov) {
                self.cam.fov_deg = fov;
            }
        }
        self.apply_camera_projection_from_doc();
        true
    }

    /// Reads `ProjectionType`, `OrthographicMode`, `OrthographicSize`, `ViewStretch`,
    /// and `FieldOfViewMode` from `Workspace.CurrentCamera` into `self.cam`.
    pub fn apply_camera_projection_from_doc(&mut self) {
        let Some(ws) = self.doc.workspace() else {
            self.cam.ortho = None;
            self.cam.stretch = 1.0;
            self.cam.fov_mode = 0;
            return;
        };
        let cam = match self.doc.prop(ws, "CurrentCamera") {
            Some(Variant::Ref(r)) if self.doc.exists(r) => Some(r),
            _ => self.doc.find_child(ws, "Camera"),
        };
        let Some(cam) = cam else {
            self.cam.ortho = None;
            self.cam.stretch = 1.0;
            self.cam.fov_mode = 0;
            return;
        };
        self.cam.ortho = (roblox_editor_render::scene::enum_u32(self.doc.prop(cam, "ProjectionType")) == Some(1)).then(|| {
            (
                roblox_editor_core::doc::f32_of(self.doc.prop(cam, "OrthographicSize"))
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .unwrap_or(35.0)
                    .clamp(0.001, 100_000.0),
                roblox_editor_render::scene::enum_u32(self.doc.prop(cam, "OrthographicMode")).unwrap_or(0),
            )
        });
        self.cam.stretch = roblox_editor_core::doc::f32_of(self.doc.prop(cam, "ViewStretch"))
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        self.cam.fov_mode = roblox_editor_render::scene::enum_u32(self.doc.prop(cam, "FieldOfViewMode")).unwrap_or(0);
    }

    /// Applies a persisted camera pose (e.g. from local per-place camera state)
    /// and mirrors it onto `Workspace.CurrentCamera` without marking the
    /// document dirty.
    pub fn apply_saved_camera_pose(
        &mut self,
        pos: Vec3,
        yaw: f32,
        pitch: f32,
        focus: Vec3,
        fov_deg: f32,
    ) -> bool {
        if !pos.is_finite() || !yaw.is_finite() || !pitch.is_finite() || !focus.is_finite() {
            return false;
        }
        let max_pitch = 89.5_f32.to_radians();
        self.cam = Camera {
            mode: self.cam.mode,
            ..Camera::default()
        };
        self.cam.pos = pos;
        self.cam.yaw = yaw;
        self.cam.pitch = pitch.clamp(-max_pitch, max_pitch);
        self.cam.focus = focus;
        if fov_deg.is_finite() && (1.0..=120.0).contains(&fov_deg) {
            self.cam.fov_deg = fov_deg;
        }
        self.apply_camera_projection_from_doc();
        self.sync_camera_to_doc();
        true
    }

    /// Writes the current editor viewport camera into `Workspace.CurrentCamera`
    /// (`CFrame`, `Focus`, `FieldOfView`) without bumping `doc.revision` or
    /// recording undo/Team Create edits.
    pub fn sync_camera_to_doc(&mut self) {
        if self.play.is_some() || self.doc.kind != doc::DocKind::Place {
            return;
        }
        let Some(cam_ref) = self.doc.ensure_current_camera() else {
            return;
        };
        let c = &self.cam;
        if !c.pos.is_finite() || !c.focus.is_finite() {
            return;
        }
        let rot = glam::Mat3::from_cols(c.right(), c.up(), -c.forward());
        let cf = roblox_editor_core::math::Xform { pos: c.pos, rot }.to_cframe();
        if let Some(inst) = self.doc.dom.get_by_ref_mut(cam_ref) {
            inst.properties
                .insert(rbx_dom_weak::ustr("CFrame"), Variant::CFrame(cf));
            set_camera_focus_position(inst, c.focus);
            if c.fov_deg.is_finite() && (1.0..=120.0).contains(&c.fov_deg) {
                inst.properties
                    .insert(rbx_dom_weak::ustr("FieldOfView"), Variant::Float32(c.fov_deg));
            }
            if let Some((size, _)) = c.ortho {
                if size.is_finite() && size > 0.0 {
                    inst.properties
                        .insert(rbx_dom_weak::ustr("OrthographicSize"), Variant::Float32(size.clamp(0.001, 100_000.0)));
                }
            }
        }
    }
}

impl Game {
    pub fn frame_all(&mut self) {
        self.scene.sync(&mut self.doc);
        let centers: Vec<Vec3> = self
            .scene
            .parts
            .iter()
            .filter(|p| p.size.max_element() <= 200.0 && p.xf.pos.is_finite())
            .map(|p| p.xf.pos)
            .collect();
        self.cam = Camera {
            mode: self.cam.mode,
            ..Camera::default()
        };
        if centers.is_empty() {
            return;
        }
        let quantile = |axis: usize, q: f32| {
            let mut v: Vec<f32> = centers.iter().map(|c| c[axis]).collect();
            v.sort_by(f32::total_cmp);
            v[((v.len() - 1) as f32 * q).round() as usize]
        };
        let lo = Vec3::new(quantile(0, 0.1), quantile(1, 0.1), quantile(2, 0.1));
        let hi = Vec3::new(quantile(0, 0.9), quantile(1, 0.9), quantile(2, 0.9));
        self.cam.frame(
            (lo + hi) * 0.5,
            ((hi - lo).length() * 0.5).clamp(8.0, 2000.0),
        );
    }

    /// Drops per-place GPU and CPU caches (part textures, material texture
    /// arrays, mesh pool slabs, terrain chunks/voxels, lighting/skybox state,
    /// skinning slots, and geometry/collision/audio caches) when switching to
    /// another place, then returns freed heap pages to the OS.
    pub fn reset_place_caches(&mut self) {
        roblox_editor_render::render_thread::wait();
        if self.play.is_none() {
            if let (Some(renderer), Some(rs)) = (self.renderer.as_mut(), self.render_state.as_ref()) {
                renderer.reset_for_new_place(rs);
            }
        }
        self.scene = Scene::default();
        self.draw_cache = Default::default();
        self.vf_scene = Scene::viewport_frames();
        self.vf_draw_cache = Default::default();
        self.vf_draws_asset_gen = 0;
        self.draws_asset_gen = 0;
        self.draw_stats = [0; 4];
        self.clothing_meshes.clear();
        self.wrap_meshes.clear();
        self.wrap_warned.clear();
        self.meshes = Default::default();
        self.textures = Default::default();
        self.highlight_index = None;
        self.forcefield_index = None;
        self.effects = Default::default();
        self.terrain_tris = 0;
        self.terrain_drawn = None;
        self.terrain_rev = self.terrain_rev.wrapping_add(1);
        self.terrain_grid_sig = None;
        self.terrain_shared = None;
        self.terrain_params_dirty = true;
        self.terrain_params_gen = u64::MAX;
        self.terrain_present = [false; roblox_editor_core::terrain::MATERIAL_SLOTS];
        self.terrain_grass_chunks.clear();
        self.terrain_grass_built.clear();
        self.terrain_grass_density = -1.0;
        self.terrain_grass_length = -1.0;
        self.terrain_water_look = None;
        self.terrain_brushed = None;
        self.terrain_lod = Default::default();
        self.terrain_lod_meshes.clear();
        self.env_probe = Default::default();
        self.lighting.reset_for_new_place();

        roblox_editor_core::assets::clear_mesh_triangles_cache();
        roblox_editor_core::mesh_bvh::clear_cache();
        roblox_editor_physics::physics::clear_all_caches();
        roblox_editor_engine::gui::clear_measured_cache();
        roblox_editor_engine::runtime::domains::media::clear_pcm_cache();

        // Compact optional GUI/WorldGui/PostFx caches for the previous place
        // and clear any transient OS memory-pressure step-down latch.
        roblox_editor_render::gpu_health::clear_memory_pressure();
        roblox_editor_render::gpu_health::bump_pressure_epoch();

        // Reload on demand from disk or studio_vfs, not the previous place's working set.
        self.assets.trim_memory();

        roblox_editor_core::heap::trim();
    }

    /// Compact one-line subsystem memory breakdown for iOS Jetsam diagnostics.
    pub fn memory_detail(&self) -> String {
        let render = self
            .renderer
            .as_ref()
            .map(|r| r.memory_summary())
            .unwrap_or_else(|| "no_renderer".to_string());
        let (tex_q, tex_total) = self.textures.counts();
        let (mesh_q, mesh_total) = self.meshes.counts();
        let voxels_chunks = self
            .terrain_drawn
            .as_ref()
            .map_or(0, |(_, _, v)| v.chunk_count());
        // Each 32^3 voxel chunk holds 32 KiB mat + 32 KiB occ (+ optional water).
        let voxels_mib = (voxels_chunks * 64) >> 10;
        let tris_mib = roblox_editor_core::assets::mesh_triangles_bytes() >> 20;
        let (col_q, col_n) = roblox_editor_physics::collision::stats();
        let (pcm_bytes, pcm_n) = roblox_editor_engine::runtime::domains::media::pcm_cache_stats();
        let q_desc = self.quality_summary();
        let cpu_ms = self.quality_cpu_ms;
        let lights_n = self.lighting.drawn_lights;
        let fx_n = self.effects.drawn_count();
        let clouds_on = u8::from(roblox_editor_render::clouds::look(&self.doc, None).is_some());
        let (lua_s, lua_c) = self
            .play
            .as_ref()
            .map_or((0usize, 0usize), |s| s.lua_memory_bytes());
        let (c_orph, c_dest, c_slots, c_phys) = self
            .play
            .as_ref()
            .map_or((0, 0, 0, 0), |s| s.play_diag_counts());
        format!(
            "q={q_desc} cpu={:.1}ms lights={lights_n} fx={fx_n} cl={clouds_on} {render} | assets={}MiB tex_px={}MiB(q={}/{}) mesh(q={}/{}) tris={}MiB col=({}/{}) pcm={}MiB({}) lua=({}+{}MiB) cli=(orph={},dest={},slots={},phys={}) voxels={}MiB({}) scene_parts={}",
            cpu_ms,
            self.assets.memory_bytes() >> 20,
            self.textures.pixels_bytes() >> 20,
            tex_q,
            tex_total,
            mesh_q,
            mesh_total,
            tris_mib,
            col_q,
            col_n,
            pcm_bytes >> 20,
            pcm_n,
            lua_s >> 20,
            lua_c >> 20,
            c_orph,
            c_dest,
            c_slots,
            c_phys,
            voxels_mib,
            voxels_chunks,
            self.scene.parts.len(),
        )
    }

    fn quality_summary(&self) -> String {
        format_quality_summary(
            self.quality_profile(),
            self.is_playing(),
            roblox_editor_engine::gui::published().saved_quality,
            roblox_editor_core::roblox_editor_settings::performance_value("detail"),
            roblox_editor_core::roblox_editor_settings::performance_value("shadows"),
            roblox_editor_core::roblox_editor_settings::performance_value("ssao"),
        )
    }
}

fn format_quality_summary(
    profile: Option<roblox_editor_render::quality::Profile>,
    playing: bool,
    saved_play_quality: Option<u8>,
    detail: &str,
    shadows: &str,
    ssao: &str,
) -> String {
    if let Some(p) = profile {
        let slider = playing && saved_play_quality.is_some_and(|lvl| lvl > 0);
        if slider {
            format!("slider(L{})", p.level())
        } else {
            format!("auto(L{})", p.level())
        }
    } else {
        let d = match detail {
            "low" => "low",
            "medium" => "med",
            _ => "high",
        };
        let sh = match shadows {
            "off" => "off",
            "reduced" => "red",
            _ => "full",
        };
        let ao = if ssao == "off" { "off" } else { "on" };
        format!("manual({d}/{sh}/{ao})")
    }
}

pub fn build_demo_parts(doc: &mut Document) -> Ref {
        let ws = doc.default_parent();
        let parts: [(&str, u32, [f32; 3], [f32; 3], [u8; 3]); 6] = [
            (
                "Tower",
                1,
                [-14.0, 6.0, -10.0],
                [6.0, 12.0, 6.0],
                [196, 112, 70],
            ),
            (
                "Ball",
                0,
                [-4.0, 2.0, -4.0],
                [4.0, 4.0, 4.0],
                [80, 160, 220],
            ),
            (
                "Pipe",
                2,
                [8.0, 1.5, -8.0],
                [10.0, 3.0, 3.0],
                [110, 190, 120],
            ),
            ("Step", 1, [10.0, 0.5, 4.0], [8.0, 1.0, 8.0], [230, 200, 90]),
            (
                "Bridge",
                1,
                [-2.0, 8.0, -18.0],
                [24.0, 1.0, 4.0],
                [150, 150, 165],
            ),
            ("Lamp", 1, [3.0, 3.0, 6.0], [1.0, 6.0, 1.0], [250, 240, 220]),
        ];
        let mut last = Ref::none();
        for (name, shape, p, s, c) in parts {
            let r = doc.insert(
                ws,
                doc::new_part(name, shape, Vec3::from(p), Vec3::from(s), c),
            );
            last = if name == "Ball" { r } else { last };
        }
        let ramp = doc::new_part(
            "Ramp",
            1,
            Vec3::new(-14.0, 2.0, 0.0),
            Vec3::new(6.0, 4.0, 8.0),
            [196, 112, 70],
        )
        .with_class("WedgePart");
        doc.insert(ws, ramp);
        let model = doc
            .insert(ws, InstanceBuilder::new("Model").with_name("Statue"));
        doc.insert(
            model,
            InstanceBuilder::new("MeshPart")
                .with_name("StatueMesh")
                .with_property("Anchored", true)
                .with_property("Size", rbx_dom_weak::types::Vector3::new(4.0, 7.0, 4.0))
                .with_property(
                    "CFrame",
                    rbx_dom_weak::types::CFrame::new(
                        rbx_dom_weak::types::Vector3::new(18.0, 4.5, -14.0),
                        rbx_dom_weak::types::Matrix3::identity(),
                    ),
                )
                .with_property(
                    "Color",
                    rbx_dom_weak::types::Color3uint8::new(170, 140, 210),
                ),
        );
        doc.insert(
            model,
            doc::new_part(
                "Plinth",
                1,
                Vec3::new(18.0, 0.5, -14.0),
                Vec3::new(6.0, 1.0, 6.0),
                [90, 90, 100],
            ),
        );
        let glass = doc::new_part(
            "Glass",
            1,
            Vec3::new(2.0, 3.0, -12.0),
            Vec3::new(8.0, 6.0, 0.5),
            [180, 220, 255],
        )
        .with_property("Transparency", 0.5f32);
        doc.insert(ws, glass);
        let neon = doc::new_part(
            "NeonStrip",
            1,
            Vec3::new(3.0, 6.25, 6.0),
            Vec3::new(2.0, 0.5, 2.0),
            [255, 120, 60],
        )
        .with_property("Material", rbx_dom_weak::types::Enum::from_u32(288));
        doc.insert(ws, neon);
        let sp = doc.find_child(ws, "Script");
        if sp.is_none() {
            let sss = doc
                .find_child(doc.dom.root_ref(), "ServerScriptService")
                .unwrap_or(ws);
            doc.insert(
                sss,
                InstanceBuilder::new("Script")
                    .with_name("Main")
                    .with_property("Source", "print(\"Hello from Roblox editor\")\n".to_string()),
            );
        }
        last
}

/// A digit key, which the open emote wheel takes.
pub(crate) fn digit(key: Key) -> bool {
    use Key::*;
    matches!(key, Num0 | Num1 | Num2 | Num3 | Num4 | Num5 | Num6 | Num7 | Num8 | Num9)
}

#[cfg(test)]
mod stand_in_tests {
    #[test]
    fn output_names_only_studio_files_nothing_is_drawn_for() {
        let place = roblox_editor_core::doc::Document::empty();
        for face in roblox_editor_render::lighting::sky_faces(&place) {
            assert!(super::has_stand_in(&face), "{face}");
        }
        assert!(super::has_stand_in("rbxasset://fonts/families/LuckiestGuy.json"));
        assert!(!super::has_stand_in("rbxasset://textures/no_such_picture.png"));
    }
}

#[cfg(test)]
mod native_safe_inset_tests {
    use super::*;

    #[test]
    fn switching_places_releases_cached_bytes_and_can_reload_them() {
        use roblox_editor_core::{assets::{AssetRef, Fetch}, studio_vfs};
        let mut game = Game::new(None);
        let asset = AssetRef { id: 987654321012345, version: None };
        studio_vfs::insert_rbx_asset(asset.id, std::sync::Arc::new(vec![1, 2, 3]));
        let Fetch::Ready(bytes) = game.assets.fetch(asset) else { panic!("missing asset") };
        let old = std::sync::Arc::downgrade(&bytes);
        drop(bytes);
        studio_vfs::remove_rbx_asset(asset.id);
        assert!(old.upgrade().is_some());
        game.reset_place_caches();
        assert!(old.upgrade().is_none());
        studio_vfs::insert_rbx_asset(asset.id, std::sync::Arc::new(vec![4, 5]));
        let reloaded = game.assets.fetch(asset);
        studio_vfs::remove_rbx_asset(asset.id);
        assert!(matches!(reloaded, Fetch::Ready(b) if *b == [4, 5]));
    }

    #[test]
    fn native_touch_safe_insets_adjust_viewport_device_and_roundtrip_coords() {
        let mut g = Game::new(None);
        g.force_native_touch = true;
        g.viewport_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(393.0, 852.0));
        g.native_safe_insets = [0.0, 59.0, 0.0, 34.0];

        assert_eq!(g.script_view_size(), [393.0, 759.0]);
        let dev = g.device_input();
        assert_eq!(dev.screen, [393.0, 852.0]);
        assert_eq!(dev.safe, [0.0, 59.0, 0.0, 34.0]);

        let safe = g.native_safe_rect(g.viewport_rect);
        assert_eq!(safe.min, egui::pos2(0.0, 59.0));
        assert_eq!(safe.max, egui::pos2(393.0, 818.0));

        // Window point inside the safe area round-trips through GUI coordinates
        // (below the 58 px Roblox topbar) back to the exact same window point.
        let win = egui::pos2(120.0, 150.0);
        let xy = g.view_xy(win);
        assert_eq!(xy, [120.0, 91.0]);
        let gpos = egui::pos2(xy[0], xy[1] - mech::GUI_TOP_INSET);
        assert_eq!(g.gui_pos_to_window(gpos), win);

        // Touch frame spans the whole screen offset by (-left, -top - GUI_TOP_INSET).
        let (_, tscreen) = g.touch_frame().expect("native touch frame");
        assert_eq!(tscreen.min, egui::pos2(0.0, -59.0 - mech::GUI_TOP_INSET));
        assert_eq!(tscreen.size(), egui::vec2(393.0, 852.0));

        // Desktop (non-native touch) ignores native_safe_insets.
        g.force_native_touch = false;
        assert_eq!(g.active_native_safe_insets(g.viewport_rect), [0.0; 4]);
        assert_eq!(g.script_view_size(), [393.0, 852.0]);
    }

    #[test]
    fn saved_camera_keeps_origin_roll_and_nearby_focus() {
        let mut game = Game::new(None);
        game.doc = doc::Document::new_place();
        let camera = game.doc.ensure_current_camera().unwrap();
        let default = roblox_editor_render::scene::xform_of(&game.doc, camera).unwrap();
        assert!(game.use_saved_camera());
        assert_eq!(game.cam.pos, default.pos);
        game.cam.pos = Vec3::ZERO;
        game.cam.focus = Vec3::X * 0.1;
        let rotation = glam::Mat3::from_rotation_z(0.6);
        game.cam.set_rotation(rotation);
        game.sync_camera_to_doc();
        let bytes = game.doc.encode_all(false).unwrap();
        game.doc = doc::Document::from_place_bytes(&bytes, "camera.rbxl".into()).unwrap();
        game.cam = Camera::default();
        assert!(game.use_saved_camera());
        assert_eq!(game.cam.pos, Vec3::ZERO);
        assert_eq!(game.cam.focus, Vec3::X * 0.1);
        assert!(game.cam.right().abs_diff_eq(rotation.x_axis, 1e-5));
    }

    #[test]
    fn sync_camera_to_doc_roundtrips_binary_and_xml_without_dirtying_doc() {
        for xml in [false, true] {
            let mut g = Game::new(None);
            g.doc = doc::Document::new_place();
            let rev_before = g.doc.revision;
            assert!(!g.doc.dirty());

            g.cam.pos = Vec3::new(42.5, 18.25, -91.0);
            g.cam.yaw = 0.75;
            g.cam.pitch = -0.35;
            g.cam.focus = Vec3::new(10.0, 2.0, -40.0);
            g.cam.fov_deg = 62.5;
            let expected_forward = g.cam.forward();

            g.sync_camera_to_doc();
            assert_eq!(g.doc.revision, rev_before);
            assert!(!g.doc.dirty());

            let bytes = g.doc.encode_all(xml).expect("encode place");
            let loaded = doc::Document::from_place_bytes(
                &bytes,
                if xml { "cam.rbxlx" } else { "cam.rbxl" }.into(),
            )
            .expect("decode place");

            let mut g2 = Game::new(None);
            g2.doc = loaded;
            assert!(g2.use_saved_camera(), "xml={xml}: expected saved camera");
            assert!((g2.cam.pos - Vec3::new(42.5, 18.25, -91.0)).length() < 1e-3);
            assert!((g2.cam.forward() - expected_forward).length() < 1e-3);
            assert!((g2.cam.focus - Vec3::new(10.0, 2.0, -40.0)).length() < 1e-3);
            assert!((g2.cam.fov_deg - 62.5).abs() < 1e-3);
        }
    }

    #[test]
    fn apply_saved_camera_pose_rejects_non_finite_and_updates_current_camera() {
        let mut g = Game::new(None);
        g.doc = doc::Document::new_place();
        assert!(!g.apply_saved_camera_pose(
            Vec3::new(f32::NAN, 0.0, 0.0),
            0.0,
            0.0,
            Vec3::ZERO,
            70.0
        ));

        assert!(g.apply_saved_camera_pose(
            Vec3::new(-12.0, 34.0, 56.0),
            -1.1,
            0.25,
            Vec3::new(0.0, 10.0, 0.0),
            55.0
        ));
        assert!((g.cam.pos - Vec3::new(-12.0, 34.0, 56.0)).length() < 1e-4);
        assert!((g.cam.fov_deg - 55.0).abs() < 1e-4);
        assert!(!g.doc.dirty());

        let ws = g.doc.workspace().unwrap();
        let cam_ref = match g.doc.prop(ws, "CurrentCamera") {
            Some(Variant::Ref(r)) => r,
            other => panic!("expected CurrentCamera ref, got {other:?}"),
        };
        let xf = roblox_editor_render::scene::xform_of(&g.doc, cam_ref).expect("Camera CFrame");
        assert!((xf.pos - Vec3::new(-12.0, 34.0, 56.0)).length() < 1e-3);
    }

    #[test]
    fn native_touch_mode_allows_keyboard_input_flip() {
        let _touch_guard = TOUCH_VM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = Game::new(None);
        g.force_native_touch = true;
        g.viewport_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        assert!(g.native_touch_mode());
        let d0 = g.device_input();
        assert!(d0.flags.touch && !d0.flags.keyboard);

        g.input_flip = InputFlip::Key;
        let d1 = g.device_input();
        assert!(d1.flip);
        assert!(d1.flags.keyboard && d1.flags.mouse);
        assert_eq!(d1.flags.preferred, roblox_editor_core::devices::Preferred::KeyboardAndMouse);
    }

    #[test]
    fn ipad_landscape_desktop_ui_docked_panel_stays_landscape_in_device_input() {
        let _touch_guard = TOUCH_VM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ui_guard = roblox_editor_core::roblox_editor_settings::override_ui_mode_for_thread(
            Some(false),
            Some(true),
        );
        let mut g = Game::new(None);
        g.force_native_touch = true;
        // Landscape iPad screen with docked Explorer + Properties sidebars
        // leaving a narrow tall center 3D viewport (h > w).
        g.note_window_screen_size(egui::vec2(1180.0, 820.0));
        g.viewport_rect = egui::Rect::from_min_size(egui::pos2(320.0, 80.0), egui::vec2(540.0, 620.0));

        let dev = g.device_input();
        assert!(
            !dev.portrait,
            "landscape iPad in Desktop UI must not flip to portrait when docked sidebars narrow the 3D panel"
        );
        assert_eq!(dev.display_size, roblox_editor_core::devices::DisplaySize::Medium);
        assert_eq!(dev.screen, [540.0, 620.0]);

        // Rotating the iPad itself to portrait with a tall 3D panel reports portrait.
        g.note_window_screen_size(egui::vec2(820.0, 1180.0));
        g.viewport_rect = egui::Rect::from_min_size(egui::pos2(160.0, 80.0), egui::vec2(500.0, 700.0));
        assert!(g.device_input().portrait);

        // Portrait iPad in Mobile UI reports portrait from the screen orientation.
        let _mobile_guard = roblox_editor_core::roblox_editor_settings::override_ui_mode_for_thread(
            Some(true),
            Some(true),
        );
        assert!(g.device_input().portrait);
    }

    #[test]
    fn hardware_keyboard_coexists_with_native_touch_mode() {
        let _touch_guard = TOUCH_VM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut g = Game::new(None);
        g.force_native_touch = true;
        g.force_hardware_keyboard = true;
        g.note_window_screen_size(egui::vec2(1180.0, 820.0));
        g.viewport_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1180.0, 820.0));

        assert!(g.native_touch_mode());
        let d0 = g.device_input();
        assert!(d0.flags.touch, "touch must stay enabled when a hardware keyboard is attached");
        assert!(d0.flags.keyboard, "hardware keyboard must be reported alongside touch");
        assert!(!d0.flags.mouse);
        assert_eq!(d0.flags.preferred, roblox_editor_core::devices::Preferred::Touch);

        g.input_flip = InputFlip::Key;
        let d1 = g.device_input();
        assert!(d1.flags.touch && d1.flags.keyboard && d1.flags.mouse);
        assert_eq!(d1.flags.preferred, roblox_editor_core::devices::Preferred::KeyboardAndMouse);
    }

    #[test]
    fn quality_summary_distinguishes_auto_slider_and_manual() {
        use roblox_editor_render::quality::Profile;
        assert_eq!(
            format_quality_summary(Some(Profile::at(10)), false, None, "high", "full", "on"),
            "auto(L10)"
        );
        assert_eq!(
            format_quality_summary(Some(Profile::at(8)), true, Some(0), "high", "full", "on"),
            "auto(L8)"
        );
        assert_eq!(
            format_quality_summary(Some(Profile::at(12)), true, Some(6), "high", "full", "on"),
            "slider(L12)"
        );
        assert_eq!(
            format_quality_summary(None, false, None, "high", "full", "on"),
            "manual(high/full/on)"
        );
        assert_eq!(
            format_quality_summary(None, false, None, "medium", "reduced", "off"),
            "manual(med/red/off)"
        );
        assert_eq!(
            format_quality_summary(None, false, None, "low", "off", "off"),
            "manual(low/off/off)"
        );
    }
}
