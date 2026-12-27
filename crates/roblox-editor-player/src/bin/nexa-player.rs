//! Offline, single-document native player for Nexa Desktop.
//! stdin = u32 LE byte length (high bit for a model), then document bytes.
//! Optional stdin updates carry length, count and additional asset records.
//! stdout = a status line, bounded numeric asset hints and update receipts.
//! The parent supervises the process independently of stdin after loading.

#[cfg(test)]
#[path = "nexa_player/camera.rs"]
mod camera;
#[cfg(test)]
#[path = "nexa_player/clips.rs"]
mod clips;
#[cfg(test)]
#[path = "nexa_player/opening.rs"]
mod opening;
#[cfg(test)]
#[path = "nexa_player/authorized.rs"]
mod authorized;
#[path = "nexa_player/gpu.rs"]
mod gpu;
#[cfg(test)]
#[path = "nexa_player/models.rs"]
mod models;
#[path = "nexa_player/output.rs"]
mod output;
#[path = "nexa_player/pacing.rs"]
mod pacing;
#[path = "nexa_player/place.rs"]
mod place;
#[path = "nexa_player/updates.rs"]
mod updates;

use egui_wgpu::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use roblox_editor_core::{
    doc::DocKind,
    profiler::{self, Cat, FrameKind},
    time::Instant,
};
use roblox_editor_engine::theme;
use roblox_editor_player::{
    game::Game,
    keys::PhysicalKeys,
    preview::{self, PreviewDocument},
    profiler_overlay::ProfilerOverlay,
};
use std::{
    io::Write,
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

fn offline() {
    // The host may name a folder holding Roblox's fonts (Desktop downloads
    // them). It only applies when no Studio install provides the full
    // content folder, which the player keeps using as before.
    let fonts = std::env::var_os("ROBLOX_EDITOR_CONTENT_DIR").filter(|dir| {
        std::path::Path::new(dir).is_absolute()
            && roblox_editor_core::paths::installed_studio().is_none()
    });
    // No inherited script hooks, path overrides, traces, sessions, or cloud
    // settings. This runs before creating any application threads.
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("ROBLOX_EDITOR_")
        {
            std::env::remove_var(key);
        }
    }
    for key in [
        "ROBLOX_EDITOR_NEXA_OFFLINE",
        "ROBLOX_EDITOR_NO_SESSION",
        "ROBLOX_EDITOR_NO_UPDATE_CHECK",
        "ROBLOX_EDITOR_NO_PLUGINS",
        "ROBLOX_EDITOR_NO_SETTINGS_SAVE",
        "ROBLOX_EDITOR_LOCAL_DATASTORE",
        "ROBLOX_EDITOR_DATASTORE_MEMORY_ONLY",
    ] {
        std::env::set_var(key, "1");
    }
    if let Some(dir) = fonts {
        std::env::set_var("ROBLOX_EDITOR_CONTENT_DIR", dir);
    }
    roblox_editor_core::offline::enable();
    roblox_editor_core::assets::restrict_local_uris_to_bundle();
    roblox_editor_engine::audio::set_muted_global(false);
}

fn status(line: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn main() -> ExitCode {
    if std::env::args_os().len() != 1 {
        return ExitCode::FAILURE;
    }
    offline();
    // The host's graphics quality (1..=21), else the highest.
    if let Some(level) = std::env::var("NEXA_PLAYER_QUALITY").ok().and_then(|v| roblox_editor_core::graphics_quality::parse(&v)) {
        roblox_editor_core::graphics_quality::set(Some(level));
    }
    let doc = match place::read(std::io::stdin().lock()) {
        Ok(doc) => doc,
        Err(preview::Error::NeedsRig) => {
            let _ = status("NEXA_PLAYER_NEEDS_RIG");
            return ExitCode::FAILURE;
        }
        Err(preview::Error::NeedsNewer) => {
            let _ = status("NEXA_PLAYER_NEEDS_NEWER");
            return ExitCode::FAILURE;
        }
        Err(preview::Error::Invalid) => return ExitCode::FAILURE,
    };
    let failure = Arc::new(std::sync::OnceLock::new());
    let ready = Arc::new(AtomicBool::new(false));
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([960.0, 600.0])
            .with_min_inner_size([480.0, 320.0])
            .with_drag_and_drop(false),
        persist_window: false,
        wgpu_options: gpu::configuration(failure.clone()),
        ..Default::default()
    };
    let rejected = failure.clone();
    let initialized = ready.clone();
    let result = eframe::run_native(
        "Nexa Playtest",
        options,
        Box::new(move |cc| {
            let rs = cc
                .wgpu_render_state
                .as_ref()
                .ok_or("missing GPU renderer")?;
            let info = rs.adapter.get_info();
            if !gpu::hardware(&info) || !gpu::hardware(&rs.device.adapter_info()) {
                let _ = rejected.set(gpu::Unavailable::NoHardware);
                return Err("unverified graphics device".into());
            }
            Ok(Box::new(Preview::new(cc, doc, initialized)))
        }),
    );
    if !ready.load(Ordering::Acquire) {
        if let Some(reason) = failure.get() {
            let _ = status(match reason {
                gpu::Unavailable::NoHardware => "NEXA_PLAYER_NO_GPU",
                gpu::Unavailable::MemoryPressure => "NEXA_PLAYER_GPU_BUSY",
            });
        }
        return ExitCode::FAILURE;
    }
    roblox_editor_render::render_thread::wait();
    let limit = std::time::Duration::from_secs_f32(roblox_editor_core::mech::GPU_WORKER_EXIT_WAIT_S);
    if result.is_err() || !roblox_editor_render::render_thread::quiesce(limit) {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

struct Preview {
    simulation: Option<preview::NativePlayback>,
    game: Game,
    kind: DocKind,
    asset_count: usize,
    updates: std::sync::mpsc::Receiver<updates::Update>,
    context: egui::Context,
    started: Instant,
    last_frame: Instant,
    pacing: pacing::FramePacer,
    ready: Arc<AtomicBool>,
    failed: bool,
    show_controls: bool,
    output: output::Output,
    profiler: ProfilerOverlay,
    gpu_frame_pending: bool,
}

impl Preview {
    fn new(cc: &eframe::CreationContext<'_>, doc: PreviewDocument, ready: Arc<AtomicBool>) -> Self {
        let wayland = cc
            .window_handle()
            .ok()
            .map(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)));
        roblox_editor_engine::mouse_lock::note_window(wayland);
        roblox_editor_engine::ti::install(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx);
        if !cfg!(target_os = "macos") {
            cc.egui_ctx
                .options_mut(|options| options.quit_shortcuts.clear());
        }
        let mut game = Game::new(cc.wgpu_render_state.clone());
        game.allow_multi_window = false;
        game.keep_game_settings = false;
        let asset_count = doc.asset_count();
        // Resolve static dependencies in the initial viewport, including models that never enter Play.
        // The host owns network policy. The isolated game only reports bounded numeric IDs.
        roblox_editor_core::studio_vfs::trace_preview_misses();
        if std::env::var_os("NEXA_PLAYER_ASSET_REPLIES").is_some_and(|v| v == "1") {
            roblox_editor_core::assets::preview_delivery::enable();
        }
        let kind = doc.install(&mut game);
        let now = Instant::now();
        Self {
            game,
            simulation: None,
            kind,
            asset_count,
            updates: updates::listen(cc.egui_ctx.clone()),
            context: cc.egui_ctx.clone(),
            started: now,
            last_frame: now,
            pacing: pacing::FramePacer::default(),
            ready,
            failed: false,
            show_controls: false,
            output: output::Output::default(),
            profiler: ProfilerOverlay::default(),
            gpu_frame_pending: false,
        }
    }

    fn stop(&mut self) {
        self.simulation.take();
        self.profiler.session_ended();
        self.show_controls = false;
        self.game.release_game_mouse(&self.context);
        if self.game.is_playing() {
            self.game.stop_play(&mut ());
        }
        self.game.phys.clear();
        self.context.request_repaint();
    }

    fn play(&mut self) {
        self.stop();
        if self.kind == DocKind::Place {
            self.simulation = preview::NativePlayback::start(&mut self.game);
        } else {
            preview::start(&mut self.game, self.kind);
        }
        self.failed = !self.game.is_playing();
        self.started = Instant::now();
        self.last_frame = self.started;
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let playing = self.game.is_playing();
        let ready = self.ready.load(Ordering::Acquire);
        self.output.collect(&mut self.game);
        self.output.shortcut(&self.context);
        let mut start = false;
        let mut stop = false;
        if ready {
            // Shift+F5 also works while the game has locked the pointer.
            stop = playing
                && self
                    .context
                    .input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F5));
            start = self
                .context
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5));
        }
        let rect = ui.available_rect_before_wrap();
        if playing {
            self.context.input_mut(|input| {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::F10) {
                    self.show_controls = !self.show_controls;
                } else if input.pointer.delta() != egui::Vec2::ZERO || input.pointer.any_pressed() {
                    let pointer = input.pointer.interact_pos().map(|pos| pos.y - rect.top());
                    self.show_controls = reveal_controls(self.show_controls, pointer);
                }
            });
        }
        let mut buttons = |ui: &mut egui::Ui| {
            ui.horizontal_centered(|ui| {
                let compact = ui.available_width() < 600.0;
                ui.add_space(6.0);
                ui.spacing_mut().button_padding = egui::vec2(if compact { 6.0 } else { 13.0 }, 6.0);
                start |= ui
                    .add_enabled(ready && !playing, egui::Button::new("Play"))
                    .on_hover_text("F5")
                    .clicked();
                stop |= ui
                    .add_enabled(playing, egui::Button::new("Stop"))
                    .on_hover_text("Shift+F5")
                    .clicked();
                start |= ui
                    .add_enabled(playing, egui::Button::new("Restart"))
                    .on_hover_text("F5")
                    .clicked();
                let muted = roblox_editor_engine::audio::muted();
                if ui.button(if muted { "Unmute" } else { "Mute" }).clicked() {
                    roblox_editor_engine::audio::set_muted_global(!muted);
                    if let Some(session) = self.game.play.as_mut() {
                        session.set_muted(!muted);
                    }
                }
                self.output.button(ui);
                if compact && !self.failed {
                    return;
                }
                ui.separator();
                ui.weak(if self.failed {
                    "Could not start"
                } else if self.asset_count > 0 {
                    if playing { "Playing with assets" } else { "Preview with assets" }
                } else if playing {
                    "Playing"
                } else {
                    "Preview"
                });
            });
        };
        if !playing {
            egui::Panel::top("controls")
                .exact_size(CONTROL_HEIGHT)
                .show(ui, buttons);
        } else if self.show_controls {
            // Avoid changing the game's viewport and camera when the toolbar opens.
            egui::Area::new(egui::Id::new("play-controls"))
                .order(egui::Order::Foreground)
                .fixed_pos(rect.min)
                .movable(false)
                .fade_in(false)
                .show(&self.context, |ui| {
                    let frame = egui::Frame::side_top_panel(ui.style());
                    let margin = frame.total_margin().sum();
                    frame.show(ui, |ui| {
                        ui.set_width((rect.width() - margin.x).max(0.0));
                        ui.set_height(CONTROL_HEIGHT - margin.y);
                        buttons(ui);
                    });
                });
        }
        if stop {
            self.stop();
        } else if start {
            self.play();
        }
        source_bar(ui, self.game.is_playing());
        self.output.panel(ui);
    }
}

const CONTROL_HEIGHT: f32 = 46.0;

// Keep the reveal strip above the game's own menu and camera input.
fn reveal_controls(visible: bool, pointer_y: Option<f32>) -> bool {
    let height = if visible { CONTROL_HEIGHT } else { 6.0 };
    pointer_y.is_some_and(|y| (0.0..=height).contains(&y))
}

#[test]
fn entering_play_under_the_play_button_keeps_the_toolbar_hidden() {
    assert!(!reveal_controls(false, Some(22.0)));
    assert!(reveal_controls(false, Some(2.0)));
    assert!(reveal_controls(true, Some(22.0)));
    assert!(!reveal_controls(true, Some(80.0)));
    assert!(!reveal_controls(true, None));
}

fn source_bar(ui: &mut egui::Ui, playing: bool) {
    if playing {
        return;
    }
    egui::Panel::bottom("source")
        .exact_size(24.0)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add_space(6.0);
                ui.weak("Roblox editor · GPLv3 · Source   https://github.com/dacely-cloud/roblox-editor");
            });
        });
}

#[test]
fn play_reclaims_the_source_bar_until_stop() {
    let context = egui::Context::default();
    for playing in [false, true, true, false] {
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            let before = ui.available_rect_before_wrap();
            source_bar(ui, playing);
            let after = ui.available_rect_before_wrap();
            if playing {
                assert_eq!(after, before);
            } else {
                assert!(after.bottom() < before.bottom());
            }
        });
        output.textures_delta.clear();
    }
}

impl eframe::App for Preview {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // Once per redraw, even if egui needs multiple layout passes.
        // An early input-driven redraw still gets its complete input batch.
        if raw.viewport().visible() != Some(false) && !raw.viewport().close_requested() {
            let waited = self.pacing.begin();
            if let Some(time) = &mut raw.time {
                *time += waited.as_secs_f64();
            }
        }
        raw.dropped_files.clear();
        raw.hovered_files.clear();
        self.profiler.raw_input(ctx, raw, &self.game);
        if self.game.play_game_input() && ctx.memory(|m| m.focused().is_none()) {
            PhysicalKeys::keep_tab_for_game(raw);
        }
        self.game.phys.ingest(raw);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if let Some(error) = roblox_editor_render::gpu_health::lost().map(str::to_owned)
            .or_else(roblox_editor_render::gpu_health::take_uncaptured)
        {
            eprintln!("Roblox editor renderer stopped: {error}");
            std::process::exit(1);
        }
        // A redraw can take several layout passes. Record one display frame.
        let first_pass = ui.ctx().current_pass_index() == 0;
        if first_pass {
            profiler::frame(FrameKind::Render);
        }
        let _frame_scope = profiler::scope("frame", Cat::Auto);
        // Announce readiness after the initial viewport has been submitted.
        if self.game.frame_no == 1 {
            if let (Some(renderer), Some(profile)) = (&self.game.renderer, self.game.quality_profile()) {
                if let Some(samples) = renderer.viewport_samples() {
                    eprintln!("Roblox editor preview quality {} with {samples} scene samples", profile.level());
                }
            }
            self.ready.store(true, Ordering::Release);
            if status("NEXA_PLAYER_READY").is_err() {
                std::process::exit(1);
            }
        }
        if let Ok(batch) = self.updates.try_recv() {
            let receipt = if preview::add_assets(&mut self.game, batch.count, &batch.bytes).is_ok() {
                if !batch.bytes.starts_with(preview::ASSET_UNAVAILABLE) {
                    self.asset_count += batch.count;
                }
                "NEXA_ASSETS_ADDED"
            } else {
                "NEXA_ASSETS_REJECTED"
            };
            if status(receipt).is_err() {
                std::process::exit(1);
            }
        }
        self.controls(ui);
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32();
        if first_pass {
            self.last_frame = now;
        }
        let game = &mut self.game;
        game.frame_no += 1;
        game.poll_assets();
        if game.is_playing() {
            let _scope = profiler::scope("play_tick", Cat::Auto);
            if let Some(simulation) = self.simulation.as_mut() {
                if first_pass {
                    simulation.frame(game, &self.context, dt);
                }
            } else {
                game.play_tick(&self.context, game.play_step(dt), &mut (), true, false);
            }
        }
        game.game_keys(&self.context, true);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg()))
            .show(ui, |ui| {
                let _scope = profiler::scope("viewport", Cat::Auto);
                game.preview_viewport(ui, self.started, self.kind);
            });
        // Closing the overlay after drawing must still resolve this redraw's
        // timestamps. Layout retries can draw more than one viewport.
        self.gpu_frame_pending |= roblox_editor_render::gpu_timing::on();
        self.profiler.frame(&self.context, game, false);
        if !ui.ctx().will_discard() {
            let time_gpu = std::mem::take(&mut self.gpu_frame_pending);
            roblox_editor_player::player_app::finish_profile_frame(game, time_gpu);
        }
        if self.ready.load(Ordering::Acquire) {
            while let Some(id) = roblox_editor_core::studio_vfs::next_preview_miss() {
                if status(&format!("NEXA_ASSET_MISS {id}")).is_err() {
                    std::process::exit(1);
                }
            }
        }
        if game.is_playing() || !self.ready.load(Ordering::Acquire) {
            // egui subtracts predicted_dt from request_repaint_after. Ask
            // winit to wake at our deadline, allowing input while waiting.
            let predicted = self.context.input(|i| i.predicted_dt);
            let remaining = self.pacing.remaining(Instant::now());
            if remaining.is_zero() {
                self.context.request_repaint();
            } else {
                self.context.request_repaint_after(remaining + std::time::Duration::from_secs_f32(predicted));
            }
        }
    }

    fn on_exit(&mut self) {
        self.stop();
    }
}

#[test]
fn profiler_shortcut_and_menu_escape_share_the_native_input_path() {
    use eframe::App;
    use egui::{Event, Key, Modifiers, RawInput};

    roblox_editor_core::offline::enable();
    let context = egui::Context::default();
    roblox_editor_engine::ti::install(&context);
    let now = Instant::now();
    let mut app = Preview {
        game: Game::new(None),
        simulation: None,
        kind: DocKind::Place,
        asset_count: 0,
        updates: std::sync::mpsc::channel().1,
        context: context.clone(),
        started: now,
        last_frame: now,
        pacing: Default::default(),
        ready: Arc::new(AtomicBool::new(false)),
        failed: false,
        show_controls: false,
        output: Default::default(),
        profiler: Default::default(),
        gpu_frame_pending: false,
    };
    app.game.allow_multi_window = false;
    app.game.keep_game_settings = false;
    app.game.start_play_joined();
    app.game.show_core_gui = true;
    app.game.play.as_mut().unwrap().game.core_scripts_active = false;
    // Start after the launcher's readiness handshake.
    app.game.frame_no = 2;
    let mut frame = eframe::Frame::_new_kittest();
    let mut press = |app: &mut Preview, key: Key, modifiers: Modifiers| {
        let event = |pressed| Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        };
        let mut raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.))),
            events: vec![Event::ModifiersChanged(modifiers), event(true), event(false)],
            ..Default::default()
        };
        app.raw_input_hook(&context, &mut raw);
        context
            .run_ui(raw, |ui| app.ui(ui, &mut frame))
            .textures_delta
            .clear();
    };
    press(&mut app, Key::F6, Modifiers::CTRL);
    assert!(app.profiler.is_open());
    for open in [true, false] {
        press(&mut app, Key::Escape, Modifiers::NONE);
        assert_eq!(app.game.any_menu_open(), open);
        assert!(app.profiler.is_open());
    }
    press(&mut app, Key::F6, Modifiers::CTRL);
    assert!(!app.profiler.is_open());
    app.stop();
}
