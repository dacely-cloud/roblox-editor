//! Offline Nexa viewport. Only the standalone player is linked into this build.
//! The embedding page owns controls and validates the message sender and file.
use rustudio_core::{doc::DocKind, log::Level, time::Instant};
use rustudio_engine::theme;
use rustudio_player::{
    game::Game,
    keys::PhysicalKeys,
    preview::{self, PreviewDocument},
    profiler_overlay::ProfilerOverlay,
};
use wasm_bindgen::prelude::*;

pub fn initialize() {
    rustudio_core::offline::enable();
    rustudio_engine::audio::set_muted_global(false);
    console_error_panic_hook::set_once();
}

/// Decodes one asset for the page's decode workers (web/preview/preview.js
/// `decodeWorkers`). They load this same module and never start a player.
#[wasm_bindgen]
pub fn decode_asset(kind: u32, bytes: &[u8], args: u32) -> Result<Vec<u8>, JsValue> {
    rustudio_core::offload::work(kind, bytes, args).map_err(|error| JsValue::from_str(&error))
}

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
        stopped: js_sys::Function,
        check_adapter: js_sys::Function,
        missing: js_sys::Function,
        output: js_sys::Function,
        touch: bool,
        frame_present: js_sys::Function,
    ) -> Result<(), JsValue> {
        // This entry point bypasses Studio's device detection. Set the native
        // touch flag before PlayerScripts first read UserInputService.
        rustudio_core::rustudio_settings::set_touch_device(touch);
        let (mut options, _, _) = super::web_options();
        // eframe schedules on requestAnimationFrame, keeps input live and
        // suppresses painting in hidden tabs. Limit only this preview.
        options.max_fps = Some(rustudio_core::mech::NEXA_PREVIEW_FPS);
        self.runner
            .start(
                canvas.clone(),
                options,
                Box::new(move |cc| {
                    // Inspect the actual presentation adapter before constructing a game or
                    // accepting bytes. A separate requestAdapter probe can pick a different GPU.
                    use egui_wgpu::wgpu::{Backend, DeviceType};
                    let state = cc
                        .wgpu_render_state
                        .as_ref()
                        .ok_or("Missing GPU renderer")?;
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
                    let allowed = check_adapter.call4(
                        &JsValue::NULL,
                        &backend.into(),
                        &info.name.into(),
                        &JsValue::from_bool(info.device_type == DeviceType::Cpu),
                        &lost,
                    );
                    if !matches!(allowed, Ok(value) if value.is_truthy()) {
                        return Err("GPU renderer unavailable".into());
                    }
                    rustudio_engine::ti::install(&cc.egui_ctx);
                    theme::apply(&cc.egui_ctx);
                    let mut game = Game::new(cc.wgpu_render_state.clone());
                    game.allow_multi_window = false;
                    game.keep_game_settings = false;
                    Ok(Box::new(Player {
                        game,
                        canvas,
                        render_quality: None,
                        stopped,
                        missing,
                        output,
                        frame_present,
                        last_report: Instant::now(),
                        sent: 0,
                        context: cc.egui_ctx.clone(),
                        loaded: None,
                        started: Instant::now(),
                        last_frame: Instant::now(),
                        profiler: ProfilerOverlay::default(),
                    }))
                }),
            )
            .await
    }

    pub fn load(&self, name: String, bytes: Vec<u8>, asset_replies: bool) -> Result<(), JsValue> {
        let mut app = self.player()?;
        if app.loaded.is_some() {
            return Err("Open a fresh preview for a different place or model.".into());
        }
        let document = preview::kind_from_name(&name)
            .and_then(|kind| PreviewDocument::decode(kind, name, bytes))
            .map_err(|error| JsValue::from_str(error.message()))?;
        // Resolve static dependencies in the initial viewport, including models that never enter Play.
        // The host owns network policy. The isolated game only reports bounded numeric IDs.
        rustudio_core::studio_vfs::trace_preview_misses();
        if asset_replies { rustudio_core::assets::preview_delivery::enable(); }
        app.loaded = Some(document.install(&mut app.game));
        app.context.request_repaint();
        Ok(())
    }

    /// Add only the new records from an authorized snapshot, never another document.
    pub fn add_assets(&self, count: usize, bytes: Vec<u8>) -> Result<(), JsValue> {
        let mut app = self.player()?;
        preview::add_assets(&mut app.game, count, &bytes)
            .map_err(|_| JsValue::from_str("Invalid player asset update."))?;
        app.context.request_repaint();
        Ok(())
    }

    pub fn play(&self, restart: bool) -> Result<(), JsValue> {
        let mut app = self.player()?;
        let kind = app
            .loaded
            .ok_or("Load a place or model before starting a test.")?;
        if restart {
            app.stop();
        }
        if !app.game.is_playing() {
            preview::start(&mut app.game, kind);
            if !app.game.is_playing() {
                return Err("Rustudio could not start this preview.".into());
            }
            app.started = Instant::now();
            app.last_frame = app.started;
        }
        app.context.request_repaint();
        Ok(())
    }

    pub fn stop(&self) -> Result<(), JsValue> {
        self.player()?.stop();
        Ok(())
    }

    pub fn destroy(&self) {
        if let Ok(mut app) = self.player() {
            app.stop();
        }
        self.runner.destroy();
    }
}

impl Preview {
    fn player(&self) -> Result<std::cell::RefMut<'_, Player>, JsValue> {
        self.runner
            .app_mut()
            .ok_or_else(|| "The player is unavailable. Reopen the preview.".into())
    }
}

struct Player {
    canvas: web_sys::HtmlCanvasElement,
    render_quality: Option<(u8, u32)>,
    game: Game,
    stopped: js_sys::Function,
    missing: js_sys::Function,
    /// Receives new Output lines as `[level, text]` pairs and whether the Output was cleared first.
    output: js_sys::Function,
    /// Output lines already sent, counted from the first line ever logged.
    sent: usize,
    context: egui::Context,
    loaded: Option<DocKind>,
    started: Instant,
    last_frame: Instant,
    frame_present: js_sys::Function,
    last_report: Instant,
    /// Ctrl+F6 / the Settings page's Micro Profiler: the profiler over the
    /// lower part of the frame.
    profiler: ProfilerOverlay,
}

/// Lines one frame may forward. A script printing faster than this catches up over later frames.
const OUTPUT_BATCH: usize = 200;
/// Characters kept from one Output line.
const OUTPUT_CHARS: usize = 2000;

impl Player {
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
        let _ = self.output.call2(&JsValue::NULL, &lines, &JsValue::from_bool(cleared));
    }

    fn stop(&mut self) {
        self.game.release_game_mouse(&self.context);
        if self.game.is_playing() {
            self.game.stop_play(&mut ());
        }
        self.game.phys.clear();
        self.game.reset_preview_touches();
        self.context.request_repaint();
    }
}

impl eframe::App for Player {
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The open profiler takes Esc before the game's menu sees it.
        self.profiler.raw_input(raw, &self.game);
        if self.game.play_game_input() && ctx.memory(|memory| memory.focused().is_none()) {
            PhysicalKeys::keep_tab_for_game(raw);
        }
        // Pointer Lock freezes absolute cursor positions. Match Studio's
        // raw_input_hook so the PlayerModule still sees relative movement.
        let (dx, dy) = rustudio_core::studio_vfs::take_pointer_lock_delta();
        if dx != 0.0 || dy != 0.0 {
            let zoom = ctx.zoom_factor().max(0.1);
            raw.events.push(egui::Event::MouseMoved(egui::vec2(dx, dy) / zoom));
        }
        self.game.phys.ingest(raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let Some(kind) = self.loaded else {
            return;
        };
        rustudio_core::profiler::frame(rustudio_core::profiler::FrameKind::Render);
        let _frame_scope = rustudio_core::bench::scope("frame");
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let game = &mut self.game;
        game.frame_no += 1;
        game.poll_assets();
        if game.is_playing() {
            game.play_tick(&self.context, game.play_step(dt), &mut (), true, false);
            if !game.is_playing() {
                game.reset_preview_touches();
                let _ = self.stopped.call0(&JsValue::NULL);
            }
        }
        game.game_keys(&self.context, true);
        // The HUD is drawn after the scene. Pair this frame's profile with
        // its actual render target, even when two levels use the same AA.
        let level = game.quality_profile().map(|profile| profile.level());
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::bg())).show(ui, |ui| {
            let _scope = rustudio_core::bench::scope("viewport");
            game.preview_viewport(ui, self.started, kind)
        });
        self.profiler.frame(&self.context, game, false);
        rustudio_player::profiler_counters::sample(game);
        // Diagnostics stay on this canvas. Never expose adapter identifiers to the parent.
        let samples = game.renderer.as_ref().and_then(|renderer| renderer.viewport_samples());
        let quality = level.zip(samples);
        if quality != self.render_quality {
            self.render_quality = quality;
            if let Some((level, count)) = quality {
                let aa = if count > 1 { format!("msaa-{count}") } else { "edge-filter".to_owned() };
                let _ = self.canvas.set_attribute("data-render-quality", &level.to_string());
                let _ = self.canvas.set_attribute("data-anti-aliasing", &aa);
            }
        }
        while let Some(id) = rustudio_core::studio_vfs::next_preview_miss() {
            let _ = self.missing.call1(&JsValue::NULL, &JsValue::from_str(&id.to_string()));
        }
        if game.is_playing() {
            // Report progress from the viewport loop itself. A browser timer could
            // keep running after the game stopped drawing. No per-frame JS calls.
            if now.duration_since(self.last_report).as_secs() >= 2 {
                self.last_report = now;
                let _ = self.frame_present.call0(&JsValue::NULL);
            }
            self.context.request_repaint();
        }
        self.forward_output();
    }
}
