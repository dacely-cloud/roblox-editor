//! Offline Nexa viewport. Only the standalone player is linked into this build.
//! The embedding page owns controls and validates the message sender and file.
use roblox_editor_core::{doc::DocKind, log::Level, profiler::{self, Cat}, time::Instant};
use roblox_editor_engine::{gui::asking, theme};
use roblox_editor_render::{ahead, world_gui::Kinds};
use roblox_editor_player::{
    game::Game,
    keys::PhysicalKeys,
    play_control::{Barrier, Pilot},
    preview,
    profiler_overlay::ProfilerOverlay,
};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use wasm_bindgen::{JsCast as _, prelude::*};

mod drawing;
mod page_file;
mod screen;
mod simulation;
mod unfinished;
mod worker;

/// Page liveness reports are independent of the selected frame rate.
const REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

pub fn initialize() {
    roblox_editor_core::offline::enable();
    roblox_editor_engine::audio::set_muted_global(false);
    console_error_panic_hook::set_once();
}

/// Keep the page fallback and the offscreen worker on the same pipeline path.
/// eframe builds its own RendererOptions after it opens the canvas.
fn preview_options(search: &str) -> eframe::WebOptions {
    let graphics = super::web_graphics(search);
    let mut options = graphics.options(graphics.selected_gl);
    options.wgpu_options.configure_renderer = |renderer| {
        renderer.make_pipeline = |make| ahead::soft(make);
    };
    options
}

/// Decodes one asset for the page's decode workers (web/preview/preview.js
/// `decodeWorkers`). They load this same module and never start a player.
#[wasm_bindgen]
pub fn decode_asset(kind: u32, bytes: &[u8], args: u32, frames: Option<js_sys::Array>) -> Result<Vec<u8>, JsValue> {
    use roblox_editor_core::offload::kind::{CLIP, FONT, FX_IMAGE, GUI_IMAGE, PART_SURFACE, PREVIEW_COLOUR, SKY, SKY_TURN};
    let mut index = 0;
    let mut next = || -> Result<Vec<u8>, String> {
        let arrays = frames.as_ref().ok_or("surface: missing files")?;
        let frame = arrays.get(index).dyn_into::<js_sys::Uint8Array>().map_err(|_| "surface: missing frame")?;
        index += 1;
        Ok(frame.to_vec())
    };
    let result = match kind {
        CLIP => roblox_editor_engine::runtime::domains::anim::anim_tracks::clip_work::work(bytes),
        GUI_IMAGE | FX_IMAGE => roblox_editor_engine::gui::image_work::work(kind, bytes, args),
        SKY => roblox_editor_player::sky_work::prepared(bytes, args),
        SKY_TURN => roblox_editor_player::sky_work::turned(bytes, args),
        FONT => roblox_editor_engine::font_check::work(bytes),
        PART_SURFACE => roblox_editor_player::surface_work::made(bytes, args, &mut next),
        PREVIEW_COLOUR => next().and_then(|frame| {
            let mut from = roblox_editor_core::offload::Reader::new(bytes);
            let file = roblox_editor_core::embedded_assets::picture::read(&mut from, &frame)?;
            if !from.done() {
                return Err("surface: trailing data".into());
            }
            roblox_editor_core::texture::preview_colour(&file).map(|colour| colour.pixels).ok_or("missing colour".into())
        }),
        _ => roblox_editor_render::offloaded(kind, bytes, args),
    };
    if frames.as_ref().map_or(0, js_sys::Array::length) != index {
        return Err("surface: unexpected files".into());
    }
    result.map_err(|error| JsValue::from_str(&error))
}

/// Keep the original outside Wasm linear memory. An isolated preview can
/// lend the same read-only zstd bytes to every decode worker. The simulation
/// and non-isolated hosts keep regular arrays. Never transfer the only copy.
fn shelve(bytes: Vec<u8>, picture: bool) -> roblox_editor_core::studio_vfs::Shelved {
    if picture {
        let global = js_sys::global();
        let get = |key: &str| js_sys::Reflect::get(&global, &key.into()).ok();
        if get("crossOriginIsolated").and_then(|v| v.as_bool()) == Some(true) {
            if let Some(make) = get("SharedArrayBuffer").and_then(|v| v.dyn_into::<js_sys::Function>().ok()) {
                let args = js_sys::Array::of1(&JsValue::from(bytes.len() as u32));
                if let Ok(shared) = js_sys::Reflect::construct(&make, &args) {
                    let data = js_sys::Uint8Array::new(&shared);
                    data.copy_from(&bytes);
                    return data;
                }
            }
        }
    }
    js_sys::Uint8Array::from(&bytes[..])
}

/// What the page wants to hear from the player. Each is a function on the
/// object the page passes in.
struct Hooks {
    /// The game left Play by itself.
    stopped: js_sys::Function,
    /// Accepts or refuses the adapter: backend, name, is a CPU, device loss promise.
    check_adapter: js_sys::Function,
    /// An asset ID the place needs and the page has not delivered.
    missing: js_sys::Function,
    /// New Output lines as `[level, text]` pairs and whether the Output was cleared first.
    output: js_sys::Function,
    /// Viewport activity in Play. True denotes a deferred draw, never a picture.
    frame_present: js_sys::Function,
    /// The private bridge only times messages while the profiler is recording.
    profiling: Option<js_sys::Function>,
    /// A capture explicitly requested in the MicroProfiler, separate from game Output.
    profile_export: Option<js_sys::Function>,
    /// The render quality level and anti-aliasing in use.
    quality: js_sys::Function,
    /// The person used their own keys, mouse or touch during an act.
    takeover: js_sys::Function,
    /// The game's first complete frame is on the canvas (`Opening`).
    drawn: js_sys::Function,
    /// The GPU refuses this player's frames, with what it said.
    fault: js_sys::Function,
    /// A pose has reached its draw. The page can return a sender for an
    /// outstanding request, or take the input after the draw as usual.
    taken: Option<js_sys::Function>,
}

impl Hooks {
    fn read(page: &js_sys::Object) -> Result<Hooks, JsValue> {
        Ok(Hooks {
            stopped: hook(page, "stopped")?,
            check_adapter: hook(page, "checkAdapter")?,
            missing: hook(page, "missing")?,
            output: hook(page, "output")?,
            frame_present: hook(page, "framePresent")?,
            profiling: hook(page, "profiling").ok(),
            profile_export: hook(page, "profileExport").ok(),
            quality: hook(page, "quality")?,
            takeover: hook(page, "takeover")?,
            drawn: hook(page, "drawn")?,
            fault: hook(page, "fault")?,
            taken: hook(page, "taken").ok(),
        })
    }
}

/// One function the page must supply.
fn hook(page: &js_sys::Object, name: &str) -> Result<js_sys::Function, JsValue> {
    js_sys::Reflect::get(page, &name.into())?
        .dyn_into()
        .map_err(|_| JsValue::from_str("The page is missing a player hook."))
}

/// The player in the page itself, for browsers that cannot run it in a worker.
#[wasm_bindgen]
pub struct Preview {
    runner: eframe::WebRunner,
}

#[wasm_bindgen]
impl Preview {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Preview {
        Preview {
            runner: eframe::WebRunner::new(),
        }
    }

    pub async fn start(
        &self,
        canvas: web_sys::HtmlCanvasElement,
        page: js_sys::Object,
        touch: bool,
    ) -> Result<(), JsValue> {
        let hooks = Hooks::read(&page)?;
        let mut search = super::page_search();
        // The page starts again so after a `fault`.
        if js_sys::Reflect::get(&page, &"webgl".into())?.is_truthy() {
            search.push_str("&webgl=1");
        }
        let mut options = preview_options(&search);
        // eframe schedules on requestAnimationFrame, keeps input live and
        // suppresses painting in hidden tabs. Limit only this preview.
        options.max_fps = Some(roblox_editor_core::mech::NEXA_PREVIEW_FPS);
        self.runner
            .start(
                canvas,
                options,
                Box::new(move |cc| {
                    let state = cc.wgpu_render_state.clone().ok_or("Missing GPU renderer")?;
                    Ok(Box::new(Player::new(&cc.egui_ctx, state, hooks, touch)?))
                }),
            )
            .await
    }

    /// Whether the place can run Actors in parallel (`preview::runs_parallel_actors`).
    pub fn load(&self, name: String, file: js_sys::Uint8Array, asset_replies: bool) -> Result<bool, JsValue> {
        self.player()?.load(name, file, asset_replies)
    }

    /// Add only the new records from an authorized snapshot, never another document.
    pub fn add_assets(&self, count: usize, bytes: Vec<u8>) -> Result<(), JsValue> {
        self.player()?.add_assets(count, &bytes)
    }

    pub fn present(&self, bytes: &[u8], initial: bool, next_pose: bool) -> Result<bool, JsValue> {
        self.player()?.present(bytes, initial, next_pose)
    }

    pub fn controls(&self) -> Result<Vec<u8>, JsValue> {
        let mut player = self.player()?;
        if player.awaiting_draw {
            return Ok(Vec::new());
        }
        player.interval.resume();
        if player.gpu_behind() {
            player.interval.wait("Dispatch after GPU deferral");
            return Ok(Vec::new());
        }
        player.controls()
    }

    /// Whether the last publication is not in a drawn frame yet. `controls` waits for that.
    pub fn awaits_drawing(&self) -> bool {
        self.player().is_ok_and(|player| player.awaiting_draw)
    }

    /// The view's width and height, for `SimulationWorker.play`.
    pub fn view(&self) -> Result<Vec<f32>, JsValue> {
        Ok(<[f32; 2]>::from(self.player()?.view()).to_vec())
    }

    /// This renderer's support for the camera capability sent to LocalScripts.
    pub fn surface_reflections(&self) -> Result<bool, JsValue> {
        Ok(self.player()?.game.supports_surface_reflections())
    }

    /// Shared planar views have their own capability, independent of screen reflections.
    pub fn planar_reflections(&self) -> Result<bool, JsValue> {
        Ok(self.player()?.game.supports_planar_reflections())
    }

    pub fn play(&self, restart: bool) -> Result<(), JsValue> {
        self.player()?.play(restart)
    }

    /// The next `present` shows a game that another player showed until now.
    pub fn rejoin(&self) -> Result<(), JsValue> {
        self.player()?.rejoin();
        Ok(())
    }

    pub fn stop(&self) -> Result<(), JsValue> {
        self.player()?.stop();
        Ok(())
    }

    /// Draw at graphics quality `level` (1..=21).
    pub fn set_quality(&self, level: u8) -> Result<(), JsValue> {
        self.player()?.set_quality(level)
    }

    /// Asks the game running in this instance (play_control.rs).
    pub fn control(&self, call: &str, value: &str) -> Result<String, JsValue> {
        self.player()?.control(call, value)
    }

    /// Holds an act's keys and pointer for the next frame. False ends the act:
    /// Roblox's own interface was in the way of the last one.
    pub fn steer(&self, hold: &str) -> Result<bool, JsValue> {
        self.player()?.steer(hold)
    }

    /// Lets go of everything an act holds.
    pub fn release(&self) -> Result<(), JsValue> {
        self.player()?.release();
        Ok(())
    }

    /// One finger, as `finger` takes it. The page sends fingers itself:
    /// eframe lets a second finger's tap release what the first one holds.
    pub fn touch(&self, id: i32, phase: u8, x: f32, y: f32, force: f32, main: bool) {
        // Fingers of a player that has ended have nothing left to hold.
        let Ok(mut player) = self.player() else { return };
        let at = egui::pos2(x, y) / player.context.zoom_factor();
        player.fingers.extend(finger(id, phase, at, force, main));
        player.context.request_repaint();
    }

    pub fn destroy(&self) {
        if let Ok(mut app) = self.player() {
            app.stop();
        }
        self.runner.destroy();
    }
}

/// What one finger's news from the page is to egui. `phase` is 0 to 3 for
/// start, move, end and cancel. The `main` finger acts as the mouse as well.
fn finger(id: i32, phase: u8, pos: egui::Pos2, force: f32, main: bool) -> Vec<egui::Event> {
    use egui::{Event, TouchPhase};
    let button = |pos, pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    let (phase, mut events) = match phase {
        0 => (TouchPhase::Start, vec![button(pos, true)]),
        1 => (TouchPhase::Move, vec![Event::PointerMoved(pos)]),
        2 => (TouchPhase::End, vec![button(pos, false), Event::PointerGone]),
        _ => {
            // No click: move farther than a click may, then let go.
            let aside = pos - egui::vec2(0.0, 20.0);
            (TouchPhase::Cancel, vec![Event::PointerMoved(aside), button(aside, false), Event::PointerGone])
        }
    };
    if !main {
        events.clear();
    }
    events.push(Event::Touch {
        device_id: egui::TouchDeviceId(0),
        id: egui::TouchId::from(id),
        phase,
        pos,
        force: Some(force),
    });
    events
}

/// Whether a finger or its mouse button goes down with `event`.
fn puts_down(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Touch { phase: egui::TouchPhase::Start, .. } | egui::Event::PointerButton { pressed: true, .. }
    )
}

impl Preview {
    fn player(&self) -> Result<std::cell::RefMut<'_, Player>, JsValue> {
        self.runner
            .app_mut()
            .ok_or_else(|| "The player is unavailable. Reopen the preview.".into())
    }
}

/// The way from Play to the first complete frame. Until then the canvas shows
/// the place as it was saved: no character, no interface, the saved camera.
/// Browsers report invalid GPU work only later and draw nothing of it, so the
/// frame also has to come back from the GPU without an error.
enum Opening {
    /// Frames drawn while the character is still missing.
    Waiting(u32),
    /// A complete frame was drawn, after this many refusals.
    Drawn(usize),
    /// As `Drawn`. True once the GPU has finished it.
    Checked(usize, Arc<AtomicBool>),
    Done,
}

/// A place whose character never comes is shown after this many frames.
const OPENING_FRAMES: u32 = 120;
/// So many frames in a row with refused GPU work are a fault.
const REFUSED_FRAMES: u32 = 10;

/// The game and its viewport, whichever thread and canvas they run on.
struct Player {
    gpu_profiler: roblox_editor_render::gpu_timing::BrowserProfiler,
    opening: Opening,
    /// WebGPU uses asynchronous opening and rehearsal. WebGL can still
    /// queue frames after opening, so both backends track their completion.
    queue: Option<egui_wgpu::wgpu::Queue>,
    unfinished: unfinished::Unfinished,
    drawing: drawing::Drawing,
    /// Refusals up to the last frame, and frames in a row that added some.
    refusals: usize,
    refused_frames: u32,
    playback: Option<preview::Playback>,
    awaiting_draw: bool,
    /// Whether a world was drawn on this GPU.
    rehearsed: bool,
    /// The frame just laid out is the first with a world. The GPU draws it before the canvas
    /// gets one (`Screen::paint`), while the loading screen still covers that.
    rehearsal: bool,
    hooks: Hooks,
    render_quality: Option<(u8, u32)>,
    game: Game,
    /// An act's held input, on a touchscreen or not.
    pilot: Pilot,
    touch: bool,
    /// The next frame's touches were made on the game before this one.
    old_touches: bool,
    /// Fingers' events for the next frame (`Preview::touch`).
    fingers: Vec<egui::Event>,
    /// Output lines already sent, counted from the first line ever logged.
    sent: usize,
    context: egui::Context,
    loaded: Option<DocKind>,
    /// The world interfaces and effects of the loaded place.
    kinds: Kinds,
    /// Also the world interfaces and effects its scripts can create.
    likely: Kinds,
    /// `ahead::skipped` after the last frame.
    left_out: u32,
    /// Until the world was drawn with nothing left out: what the last try still lacked. The
    /// loading screen covers these pictures, so the next try waits for all of it.
    unseen: Option<ahead::Ticket>,
    /// Told the page that a shader did not compile (`ahead::fault`).
    faulted: bool,
    started: Instant,
    last_frame: Instant,
    last_report: Instant,
    last_queue_report: Option<Instant>,
    /// Ctrl+F6 / the Settings page's Micro Profiler: the profiler over the
    /// lower part of the frame.
    profiler: ProfilerOverlay,
    interval: FrameInterval,
}

/// An interval on the display thread between browser callbacks. Close its
/// scope before entering renderer code or gathering a display frame. A
/// callback can do work inside the interval, in which case its own scopes
/// subtract from the parent's self time.
#[derive(Default)]
struct FrameInterval {
    gap: Option<profiler::Guard>,
    /// A normal request or one sent during drawing is awaiting a reply.
    /// Repaints may interrupt that interval without consuming the reply.
    next_pose: bool,
    recording: bool,
}

impl FrameInterval {
    fn resume(&mut self) {
        self.gap = None;
    }

    fn wait(&mut self, name: &'static str) {
        self.resume();
        if profiler::active() {
            self.gap = Some(profiler::scope(name, Cat::Wait));
        }
    }

    fn after_draw(&mut self, fallback: &'static str, pending: &'static str) {
        self.wait(if self.next_pose { pending } else { fallback });
    }
}

/// Lines one frame may forward. A script printing faster than this catches up over later frames.
const OUTPUT_BATCH: usize = 200;
/// Characters kept from one Output line.
const OUTPUT_CHARS: usize = 2000;

impl Player {
    fn new(
        context: &egui::Context,
        state: egui_wgpu::RenderState,
        hooks: Hooks,
        touch: bool,
    ) -> Result<Player, &'static str> {
        // Inspect the actual presentation adapter before constructing a game or
        // accepting bytes. A separate requestAdapter probe can pick a different GPU.
        use egui_wgpu::wgpu::{Backend, DeviceType};
        let info = state.adapter.get_info();
        let backend = match info.backend {
            Backend::BrowserWebGpu => "webgpu",
            Backend::Gl => "webgl2",
            _ => "unknown",
        };
        // Watch the device actually used for presentation. Only the loss promise
        // crosses into the player script, never the device or its diagnostic text.
        let lost = state
            .device
            .as_webgpu()
            .map(|device| JsValue::from(device.lost()))
            .unwrap_or(JsValue::UNDEFINED);
        let allowed = hooks.check_adapter.call4(
            &JsValue::NULL,
            &backend.into(),
            &info.name.into(),
            &JsValue::from_bool(info.device_type == DeviceType::Cpu),
            &lost,
        );
        if !matches!(allowed, Ok(value) if value.is_truthy()) {
            return Err("GPU renderer unavailable");
        }
        if info.backend == Backend::BrowserWebGpu {
            // Generated mips persist across pictures. Never skip their draws.
            ahead::make(|| state.renderer.write().prepare_mip_pipelines(&state.device));
        }
        // These entry points bypass Studio's device detection. Set the native
        // touch flag before PlayerScripts first read UserInputService.
        roblox_editor_core::roblox_editor_settings::set_touch_device(touch);
        roblox_editor_engine::ti::install(context);
        theme::apply(context);
        let queue = (info.backend == Backend::BrowserWebGpu).then(|| state.queue.clone());
        let drawing = drawing::Drawing::new(&state, info.backend == Backend::BrowserWebGpu);
        let unfinished = unfinished::Unfinished::new(&state, info.backend == Backend::Gl);
        let mut game = Game::new(Some(state));
        game.allow_multi_window = false;
        game.keep_game_settings = false;
        game.follow_page_quality();
        Ok(Player {
            opening: Opening::Waiting(0),
            unfinished,
            queue,
            drawing,
            // (a player that follows another in this page shares its count)
            refusals: roblox_editor_render::gpu_health::refused_count(),
            refused_frames: 0,
            playback: None,
            awaiting_draw: false,
            rehearsed: false,
            rehearsal: false,
            hooks,
            render_quality: None,
            game,
            pilot: Pilot::default(),
            touch,
            old_touches: false,
            fingers: Vec::new(),
            sent: 0,
            context: context.clone(),
            loaded: None,
            kinds: Default::default(),
            likely: Default::default(),
            left_out: 0,
            unseen: Some(Default::default()),
            faulted: false,
            started: Instant::now(),
            last_frame: Instant::now(),
            last_report: Instant::now(),
            last_queue_report: None,
            profiler: ProfilerOverlay::default(),
            gpu_profiler: Default::default(),
            interval: FrameInterval::default(),
        })
    }

    fn load(&mut self, name: String, file: js_sys::Uint8Array, asset_replies: bool) -> Result<bool, JsValue> {
        if self.loaded.is_some() {
            return Err("Open a fresh preview for a different place or model.".into());
        }
        let document = preview::kind_from_name(&name)
            .and_then(|kind| page_file::open(kind, name, file))
            .map_err(|error| JsValue::from_str(error.message()))?;
        // Resolve static dependencies in the initial viewport, including models that never enter Play.
        // The host owns network policy. The isolated game only reports bounded numeric IDs.
        roblox_editor_core::studio_vfs::trace_preview_misses();
        if asset_replies {
            roblox_editor_core::assets::preview_delivery::enable();
        }
        self.loaded = Some(document.install(&mut self.game));
        roblox_editor_core::studio_vfs::prepare_picture_colours();
        self.kinds = Kinds::of(&self.game.doc);
        self.likely = self.kinds.and_named(&self.game.doc);
        self.unseen = Some(Default::default());
        self.context.request_repaint();
        Ok(preview::runs_parallel_actors(&self.game.doc.dom))
    }

    /// The host's graphics quality: the renderer draws at it and scripts
    /// read it as SavedQualityLevel (graphics_quality.rs). The in-game
    /// menu can still change it.
    fn set_quality(&mut self, level: u8) -> Result<(), JsValue> {
        if !roblox_editor_core::graphics_quality::LEVELS.contains(&level) {
            return Err("Graphics quality is a level from 1 to 21.".into());
        }
        self.game.set_preview_quality(level);
        self.context.request_repaint();
        Ok(())
    }

    fn add_assets(&mut self, count: usize, bytes: &[u8]) -> Result<(), JsValue> {
        preview::add_assets(&mut self.game, count, bytes)
            .map_err(|_| JsValue::from_str("Invalid player asset update."))?;
        self.context.request_repaint();
        Ok(())
    }

    /// Whether the GPU still has frames to draw that are late already. A step
    /// the scripts have made is drawn all the same.
    fn gpu_behind(&mut self) -> bool {
        let _poll = profiler::scope("Check render queue", Cat::Render);
        if self.awaiting_draw {
            return false;
        }
        let now = Instant::now();
        if !self.unfinished.behind(now) {
            return false;
        }
        self.game.page_gpu_behind();
        self.report_drawing(now);
        true
    }

    fn report_drawing(&mut self, now: Instant) {
        // A responsive worker may be polling a very slow queue. Keep this
        // separate from the real frame clock so a poll cannot hide a draw.
        let reported = self.last_queue_report.unwrap_or(self.last_report);
        if now.duration_since(reported) >= REPORT_INTERVAL && self.game.is_playing() {
            self.last_queue_report = Some(now);
            let _ = self.hooks.frame_present.call1(&JsValue::NULL, &JsValue::TRUE);
        }
    }

    fn controls(&mut self) -> Result<Vec<u8>, JsValue> {
        let bytes = {
            let _input = profiler::scope("Prepare pose input", Cat::Input);
            let playback = self.playback.as_mut().ok_or("The simulation is stopped.")?;
            playback.controls(&mut self.game)?
        };
        // The page may repaint for input before the next publication arrives.
        // present() replaces this state with any request queued on that reply.
        self.interval.next_pose = true;
        self.interval.wait("Pose reply pending");
        Ok(bytes)
    }

    /// The view's width and height, for scripts that read them before the
    /// first frame of a test is drawn. Zero until anything has been.
    fn view(&self) -> egui::Vec2 {
        if self.context.cumulative_pass_nr() == 0 { egui::Vec2::ZERO } else { self.context.content_rect().size() }
    }

    fn control(&mut self, call: &str, value: &str) -> Result<String, JsValue> {
        Ok(self.game.play_control(call, value)?)
    }

    fn steer(&mut self, hold: &str) -> Result<bool, JsValue> {
        let taken = self.pilot.steer(hold, self.touch)?;
        self.context.request_repaint();
        Ok(taken)
    }

    fn release(&mut self) {
        self.pilot.release(self.touch);
        self.context.request_repaint();
    }

    /// Shows a publication of the simulation. `initial` is the first of a new test.
    fn present(&mut self, bytes: &[u8], initial: bool, next_pose: bool) -> Result<bool, JsValue> {
        self.interval.resume();
        self.interval.next_pose = next_pose;
        let apply = profiler::scope("Apply pose reply", Cat::Frame);
        // (Also those that landed after the last game was stopped and before this one showed.)
        if initial {
            self.forget_touches();
        }
        if self.playback.is_none() {
            self.started = Instant::now();
            self.last_frame = self.started;
        }
        self.awaiting_draw = true;
        self.playback.get_or_insert_with(Default::default).apply(&mut self.game, bytes)?;
        self.context.request_repaint();
        drop(apply);
        self.interval.wait("Pose ready for draw");
        Ok(self.game.is_playing())
    }

    fn rejoin(&mut self) {
        self.playback = Some(preview::Playback::rejoining());
        self.started = Instant::now();
        self.last_frame = self.started;
    }

    fn play(&mut self, restart: bool) -> Result<(), JsValue> {
        let kind = self
            .loaded
            .ok_or("Load a place or model before starting a test.")?;
        if restart {
            self.stop();
        }
        if !self.game.is_playing() {
            self.game.viewport_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, self.view());
            preview::start(&mut self.game, kind);
            if !self.game.is_playing() {
                return Err("Roblox editor could not start this preview.".into());
            }
            self.started = Instant::now();
            self.last_frame = self.started;
        }
        self.context.request_repaint();
        Ok(())
    }

    /// Send the Output lines the embedding page has not received, like Studio's Output window.
    fn forward_output(&mut self) {
        let game = &mut self.game;
        let cleared = std::mem::take(&mut game.log_cleared);
        let total = game.log_drained + game.log.len();
        if cleared || total < self.sent {
            self.sent = 0;
        }
        let first = self.sent.max(game.log_drained);
        if first >= total && !cleared {
            return;
        }
        let lines = js_sys::Array::new();
        for line in game.log[first - game.log_drained..].iter().take(OUTPUT_BATCH) {
            let level = match line.level {
                Level::Info => "info",
                Level::Warn => "warn",
                Level::Error => "error",
                Level::System => "system",
            };
            let text: String = line.text.chars().take(OUTPUT_CHARS).collect();
            lines.push(&js_sys::Array::of2(&level.into(), &text.into()));
        }
        self.sent = first + lines.length() as usize;
        let _ = self.hooks.output.call2(&JsValue::NULL, &lines, &JsValue::from_bool(cleared));
    }

    /// Follows the start and the GPU after each frame of a running game.
    fn watch_frames(&mut self, incomplete: bool) {
        use roblox_editor_render::gpu_health;
        if let Some(why) = ahead::fault().filter(|_| !self.faulted) {
            self.faulted = true;
            self.game.push_log(Level::Error, format!("The graphics device refused part of the picture. {why}"));
            let _ = self.hooks.fault.call1(&JsValue::NULL, &why.into());
        }
        if incomplete && !matches!(self.opening, Opening::Done) {
            self.opening = Opening::Waiting(0);
            return;
        }
        let refusals = gpu_health::refused_count();
        if refusals != self.refusals {
            if let (0, Some(why)) = (self.refusals, gpu_health::refused()) {
                self.game.push_log(Level::Error, format!("The graphics device refused part of the picture. {why}"));
            }
            self.refusals = refusals;
            self.refused_frames += 1;
            if self.refused_frames == REFUSED_FRAMES {
                let _ = self.hooks.fault.call1(&JsValue::NULL, &gpu_health::refused().unwrap_or_default().into());
            }
        } else {
            self.refused_frames = 0;
        }
        match &mut self.opening {
            Opening::Waiting(frames) => {
                *frames += 1;
                if self.game.play_scene_is_complete() && !self.game.gui.decoding() && !self.game.sky_loading() || *frames > OPENING_FRAMES {
                    self.opening = Opening::Drawn(refusals);
                }
            }
            // (one frame later, when that frame has been submitted)
            Opening::Drawn(before) => {
                let finished = Arc::new(AtomicBool::new(self.queue.is_none()));
                if let Some(queue) = &self.queue {
                    let finished = Arc::clone(&finished);
                    queue.on_submitted_work_done(move || finished.store(true, Ordering::Relaxed));
                }
                self.opening = Opening::Checked(*before, finished);
            }
            Opening::Checked(before, _) if *before != refusals => self.opening = Opening::Drawn(refusals),
            Opening::Checked(_, finished) if finished.load(Ordering::Relaxed) => {
                self.opening = Opening::Done;
                let _ = self.hooks.drawn.call0(&JsValue::NULL);
            }
            Opening::Checked(..) | Opening::Done => {}
        }
    }

    fn stop(&mut self) {
        self.interval.resume();
        self.interval.next_pose = false;
        self.opening = Opening::Waiting(0);
        self.playback = None;
        self.pilot = Pilot::default();
        self.game.release_game_mouse(&self.context);
        if self.game.is_playing() {
            self.game.stop_play(&mut ());
        }
        self.game.phys.clear();
        self.forget_touches();
        self.context.request_repaint();
    }

    /// Fingers belong to the game they touched: a restarted one must not walk by them,
    /// also not by those the next frame would read.
    fn forget_touches(&mut self) {
        self.game.reset_preview_touches();
        self.old_touches = true;
    }
}

impl eframe::App for Player {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.interval.resume();
        let _input = profiler::scope("Page input", Cat::Input);
        // One put down on the loading screen touches nothing: the game it could
        // walk in shows itself only later. It counts once it lands again.
        if self.game.is_playing() && !matches!(self.opening, Opening::Done) {
            self.fingers.retain(|event| !puts_down(event));
        }
        raw.events.append(&mut self.fingers);
        self.raw_input(ctx, raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let picture = self.frame(ui);
        // Count the game picture now. The browser can ask for a new pose
        // before eframe submits the paint at the end of this task.
        let finish = (picture.drawn && self.hooks.taken.is_some() && self.playback.is_some())
            .then(|| self.unfinished.completion());
        self.drawing.page(picture, finish);
        // The fallback's eframe host owns painting and the next dispatch.
        self.interval.after_draw("Page paint and dispatch", "Page paint with pose pending");
    }
}

impl Player {
    /// Prepares one frame's input before egui sees it.
    fn raw_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if std::mem::take(&mut self.old_touches) {
            raw.events.retain(|event| !matches!(event, egui::Event::Touch { .. }));
        }
        let game = &self.game;
        let barrier = |press: Option<egui::Pos2>| {
            if asking(&game.doc).is_some() {
                return Some(Barrier::Question);
            }
            press.filter(|at| game.gui.core_gui_at(&game.doc, *at)).map(|_| Barrier::Cover)
        };
        if self.pilot.merge(raw, self.touch, barrier) {
            let _ = self.hooks.takeover.call0(&JsValue::NULL);
        }
        self.profiler.raw_input(ctx, raw, &self.game);
        if self.game.play_game_input() && ctx.memory(|memory| memory.focused().is_none()) {
            PhysicalKeys::keep_tab_for_game(raw);
        }
        // Pointer Lock freezes absolute cursor positions. Match Studio's
        // raw_input_hook so the PlayerModule still sees relative movement.
        let (dx, dy) = roblox_editor_core::studio_vfs::take_pointer_lock_delta();
        let motion = egui::vec2(dx, dy) / ctx.zoom_factor().max(0.1);
        roblox_editor_player::game_view::add_locked_motion(&mut raw.events, motion);
        self.game.phys.ingest(raw);
    }

    /// Whether input that waits can go with the scripts' next frame (`read`).
    fn reads_ahead(&self) -> bool {
        self.playback.is_some()
            && !self.awaiting_draw
            && matches!(self.opening, Opening::Done)
            && self.loaded == Some(DocKind::Place)
            && self.pilot.idle()
            && !self.profiler.is_open()
            && self.context.memory(|memory| memory.focused().is_none())
            && self.game.reads_ahead()
    }

    /// A pass over the input alone. The next `controls` takes what it finds.
    fn read(&mut self, ui: &mut egui::Ui) {
        let _scope = roblox_editor_core::bench::scope("read_input");
        if let Some(playback) = self.playback.as_mut() {
            playback.sample_keys(&self.game, &self.context);
        }
        self.game.game_keys(&self.context, true);
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| self.game.read_player_viewport(ui));
        self.profiler.hear(&self.context, &mut self.game);
    }

    /// Let the page start the next pose with the input for this picture.
    /// A worker controls its own dispatch and does not install this hook.
    fn take_pose(&mut self) -> Option<js_sys::Function> {
        if !self.game.is_playing() || self.playback.is_none() || !std::mem::take(&mut self.awaiting_draw) {
            return None;
        }
        let taken = self.hooks.taken.clone()?;
        let early = self.reads_ahead() && !self.gpu_behind();
        taken.call1(&JsValue::NULL, &early.into()).ok()?.dyn_into().ok()
    }

    /// Advances the game by one frame and lays out its viewport.
    fn frame(&mut self, ui: &mut egui::Ui) -> drawing::Picture {
        self.interval.resume();
        let prepare = profiler::scope("Prepare viewport", Cat::Render);
        let shown = matches!(self.opening, Opening::Done);
        // On synchronous WebGL, asking for the scripts' pipelines on the
        // first controllable frame stalled it for over 140 ms. Once a whole
        // picture exists we know whether this context can compile in parallel.
        // Do the blocking work while the loading screen still covers the view.
        let warm = matches!(self.opening, Opening::Drawn(_) | Opening::Checked(..))
            && self.game.renderer.as_ref().is_some_and(|r| r.blocking_gl());
        self.game.prepare_viewport(if shown || warm { self.likely } else { self.kinds }, shown);
        self.game.viewport_waits |= self.unseen.is_some_and(|lacked| !lacked.ready());
        let Some(kind) = self.loaded else {
            return drawing::Picture::default();
        };
        drop(prepare);
        self.gpu_profiler.collect(self.game.render_state.as_ref());
        profiler::frame(profiler::FrameKind::Render);
        let _frame_scope = roblox_editor_core::bench::scope("frame");
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        // eframe may repaint between poses for input or live effects. Test
        // before taking the pose so a fresh picture always draws, even if
        // the GPU still has work. The worker already draws once per pose.
        let reuse = self.hooks.taken.is_some() && self.unfinished.drawing()
            && self.game.is_playing() && self.reads_ahead();
        let sender = self.take_pose();
        let game = &mut self.game;
        let gpu_frame = self.gpu_profiler.begin(game.render_state.as_ref());
        game.frame_no += 1;
        game.poll_assets();
        if game.is_playing() {
            if let Some(playback) = self.playback.as_mut() {
                playback.sample_keys(game, &self.context);
                playback.draw_pose(game);
            } else {
                game.play_tick(&self.context, game.play_step(dt), &mut (), true, false);
            }
            if !game.is_playing() {
                game.reset_preview_touches();
                let _ = self.hooks.stopped.call0(&JsValue::NULL);
            }
        }
        game.game_keys(&self.context, true);
        // The HUD is drawn after the scene. Pair this frame's profile with
        // its actual render target, even when two levels use the same AA.
        let level = game.quality_profile().map(|profile| profile.level());
        // The viewport paints its own opaque image or unavailable placeholder.
        // Only a frame still waiting for its pipelines leaves the panel bare.
        let panel = egui::Frame::new();
        let panel = if game.viewport_waits { panel.fill(theme::bg()) } else { panel };
        let reused = egui::CentralPanel::default().frame(panel).show(ui, |ui| {
            let _scope = roblox_editor_core::bench::scope("viewport");
            if reuse && game.repaint_player_viewport(ui) {
                return true;
            }
            if let (Some(send), Some(playback)) = (sender, self.playback.as_mut()) {
                game.preview_with_input(ui, self.started, kind, Some(&mut |game| {
                    let _input = profiler::scope("Prepare pose input", Cat::Input);
                    let input = match playback.controls(game) {
                        Ok(bytes) => JsValue::from(js_sys::Uint8Array::from(bytes.as_slice())),
                        Err(reason) => JsValue::from(reason),
                    };
                    self.interval.next_pose = send.call1(&JsValue::NULL, &input).is_ok_and(|ok| ok.is_truthy());
                }));
            } else {
                game.preview_viewport(ui, self.started, kind);
            }
            false
        }).inner;
        drop(gpu_frame);
        // What had no pipeline yet is not in this picture.
        let left_out = ahead::skipped();
        let incomplete = game.viewport_waits || std::mem::replace(&mut self.left_out, left_out) != left_out;
        if incomplete {
            self.context.request_repaint();
        }
        let drawn = !reused && !game.viewport_waits && game.renderer.as_ref().is_some_and(|renderer| renderer.viewport_samples().is_some());
        if drawn && self.unseen.is_some() {
            self.unseen = incomplete.then(ahead::asked);
        }
        self.rehearsal = drawn && self.queue.is_some() && !std::mem::replace(&mut self.rehearsed, true);
        if let Some(playback) = self.playback.as_mut() {
            playback.show_typed(game);
        }
        let time = game.page_quality().and_then(|page| {
            // Behind the loading screen the GPU is still compiling shaders.
            if !matches!(self.opening, Opening::Done) {
                *page.drawing.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Default::default();
                return None;
            }
            drawn.then(|| Arc::clone(&page.drawing))
        });
        let picture = self.drawing.picture(drawn, time);
        {
            let _overlay = profiler::scope("MicroProfiler overlay", Cat::Ui);
            self.profiler.frame(&self.context, game, false);
        }
        if let Some(export) = &self.hooks.profile_export {
            if let Some((format, bytes)) = self.profiler.take_download() {
                let chrome = format == profiler::export::Format::ChromeTrace;
                let file = js_sys::Uint8Array::new_from_slice(&bytes);
                let _ = export.call2(&JsValue::NULL, &file, &chrome.into());
            }
        }
        let recording = profiler::active();
        if self.interval.recording != recording {
            self.interval.recording = recording;
            if let Some(hook) = &self.hooks.profiling {
                let _ = hook.call1(&JsValue::NULL, &JsValue::from_bool(recording));
            }
        }
        roblox_editor_engine::runtime::domains::assets_cloud::capture::frame_tick(&self.context, game.viewport_rect);
        roblox_editor_player::profiler_counters::sample(game);
        // Diagnostics stay on this canvas. Never expose adapter identifiers to the parent.
        let samples = game.renderer.as_ref().and_then(|renderer| renderer.viewport_samples());
        let quality = level.zip(samples);
        if quality != self.render_quality {
            drawing::mark_quality(self.render_quality.map(|q| q.0), level, game.take_quality_step());
            self.render_quality = quality;
            if let Some((level, count)) = quality {
                let aa = if count > 1 { format!("msaa-{count}") } else { "edge-filter".to_owned() };
                let _ = self.hooks.quality.call2(&JsValue::NULL, &level.to_string().into(), &aa.into());
            }
        }
        while let Some(id) = roblox_editor_core::studio_vfs::next_preview_miss() {
            let _ = self.hooks.missing.call1(&JsValue::NULL, &JsValue::from_str(&id.to_string()));
        }
        if game.is_playing() {
            // Report progress from the viewport loop itself. A browser timer could
            // keep running after the game stopped drawing. No per-frame JS calls.
            if now.duration_since(self.last_report) >= REPORT_INTERVAL {
                self.last_report = now;
                self.last_queue_report = None;
                let _ = self.hooks.frame_present.call0(&JsValue::NULL);
            }
            if self.playback.is_none() {
                self.context.request_repaint();
            }
            self.watch_frames(incomplete || self.rehearsal);
        }
        self.forward_output();
        picture
    }
}
