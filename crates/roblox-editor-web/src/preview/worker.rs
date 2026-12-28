//! The player inside a dedicated worker. The page keeps its own thread: it
//! forwards input and plays sound, while loading, scripts and drawing run here
//! (web/preview/worker.js).
use super::{Hooks, Opening, Player, hook, screen::{Output, Screen}};
use roblox_editor_core::{mech::NEXA_PREVIEW_FPS, profiler::{self, Cat}};
use std::sync::Arc;
use wasm_bindgen::prelude::*;

/// When to draw next. The browser's animation frames ask, the game and input decide.
struct Repaint(egui::mutex::Mutex<f64>);

impl Repaint {
    fn after(&self, seconds: f64) {
        let step = 1.0 / f64::from(NEXA_PREVIEW_FPS);
        let at = ((now() + seconds) / step).ceil() * step;
        let mut next = self.0.lock();
        *next = next.min(at);
    }

    fn asap(&self) {
        *self.0.lock() = f64::NEG_INFINITY;
    }

    /// Takes the pending request if it is due.
    fn due(&self, now: f64) -> bool {
        let mut next = self.0.lock();
        let due = *next <= now;
        if due {
            *next = f64::INFINITY;
        }
        due
    }
}

/// Seconds on the worker's steady clock.
fn now() -> f64 {
    super::super::perf_now_ms() / 1000.0
}

/// The bits web/preview/input.js packs a DOM event's modifier keys into.
fn modifiers(bits: u8) -> egui::Modifiers {
    let ctrl = bits & 2 != 0;
    let meta = bits & 8 != 0;
    egui::Modifiers {
        alt: bits & 1 != 0,
        ctrl,
        shift: bits & 4 != 0,
        mac_cmd: meta,
        command: ctrl || meta,
    }
}

/// The text a key types. The browser names every other key with an ASCII word.
fn typed(key: &str) -> Option<String> {
    (key.chars().count() == 1 || !key.is_ascii()).then(|| key.to_owned())
}

#[wasm_bindgen]
pub struct WorkerPreview {
    player: Player,
    context: egui::Context,
    screen: Screen,
    /// The browser asked for another picture while this scene was still drawing.
    missed_refresh: bool,
    /// Input gathered since the last frame.
    raw: egui::RawInput,
    modifiers: egui::Modifiers,
    /// Canvas pixels per CSS pixel.
    density: f32,
    repaint: Arc<Repaint>,
    textures: egui::TexturesDelta,
    cursor: egui::CursorIcon,
    /// Where the focused TextBox is, in CSS pixels, while there is one.
    typing: Option<[f32; 2]>,
    on_cursor: js_sys::Function,
    on_copy: js_sys::Function,
    on_typing: js_sys::Function,
}

#[wasm_bindgen]
impl WorkerPreview {
    /// Apply only complete, ordered publications from our simulation worker.
    pub fn present(&mut self, bytes: &[u8], initial: bool, next_pose: bool) -> Result<bool, JsValue> {
        let playing = self.player.present(bytes, initial, next_pose)?;
        self.repaint.asap();
        Ok(playing)
    }

    /// The view's width and height, for `SimulationWorker.play`.
    pub fn view(&self) -> Vec<f32> {
        <[f32; 2]>::from(self.player.view()).to_vec()
    }

    /// The simulation bridge queries both canvas hosts at Play and on reconnect.
    pub fn surface_reflections(&self) -> bool {
        self.player.game.supports_surface_reflections()
    }

    pub fn planar_reflections(&self) -> bool {
        self.player.game.supports_planar_reflections()
    }

    /// The scripts' next frame hears everything the player did until now.
    /// Empty while the GPU is behind: that frame would only wait there.
    pub fn controls(&mut self) -> Result<Vec<u8>, JsValue> {
        self.player.interval.resume();
        if self.deferred(self.player.interval.next_pose) {
            return Ok(Vec::new());
        }
        self.read();
        self.player.controls()
    }

    /// Starts the renderer on a canvas the page transferred. `search` is the page's query string.
    pub async fn open(
        canvas: web_sys::OffscreenCanvas,
        page: js_sys::Object,
        search: String,
        touch: bool,
    ) -> Result<WorkerPreview, JsValue> {
        let hooks = Hooks::read(&page)?;
        let on_cursor = hook(&page, "cursor")?;
        let on_copy = hook(&page, "copy")?;
        let on_typing = hook(&page, "typing")?;
        let options = super::preview_options(&search);
        let screen = Screen::new(canvas, options.wgpu_options).await?;
        let context = egui::Context::default();
        context.options_mut(|options| options.zoom_with_keyboard = false);
        if let Some(agent) = web_sys::window().and_then(|scope| scope.navigator().user_agent().ok()) {
            context.set_os(egui::os::OperatingSystem::from_user_agent(&agent));
        }
        let repaint = Arc::new(Repaint(egui::mutex::Mutex::new(f64::NEG_INFINITY)));
        context.set_request_repaint_callback({
            let repaint = Arc::clone(&repaint);
            move |request| repaint.after(request.delay.as_secs_f64())
        });
        let player = Player::new(&context, screen.state(), hooks, touch)?;
        let raw = egui::RawInput {
            max_texture_side: Some(screen.max_side() as usize),
            focused: false,
            ..Default::default()
        };
        Ok(WorkerPreview {
            player,
            context,
            screen,
            missed_refresh: false,
            raw,
            modifiers: egui::Modifiers::default(),
            density: 1.0,
            repaint,
            textures: egui::TexturesDelta::default(),
            cursor: egui::CursorIcon::Default,
            typing: None,
            on_cursor,
            on_copy,
            on_typing,
        })
    }

    /// A surface being presented can block animation callbacks. The worker's
    /// existing health check can still see whether actual GPU work is pending.
    pub fn poll_graphics(&mut self) {
        if self.player.queue.is_some() && roblox_editor_render::gpu_health::lost().is_none()
            && (self.screen.drawing_scene() || self.player.unfinished.drawing())
        {
            self.missed_refresh |= self.player.report_drawing(roblox_editor_core::time::Instant::now());
        }
    }

    /// Draws a frame if one is due. The worker calls this on every animation frame.
    pub fn tick(&mut self) {
        self.player.interval.resume();
        let now = now();
        if self.deferred(false) {
            return;
        }
        if !self.repaint.due(now) {
            self.player.interval.wait("Repaint not due");
            return;
        }
        // Keep the surface free when the GPU outlasts the browser refresh.
        // Switch back to same-frame presentation as soon as it catches up.
        let separate = self.player.queue.is_some() && self.player.game.is_playing()
            && (self.missed_refresh || !matches!(self.player.opening, Opening::Done));
        self.missed_refresh = false;
        let raw = self.take_raw(now);
        let mut frame = self.context.run_ui(raw, |ui| self.player.frame(ui));
        let canvas = profiler::scope("Canvas output", Cat::Render);
        self.copied(&mut frame.platform_output);
        if self.cursor != frame.platform_output.cursor_icon {
            self.cursor = frame.platform_output.cursor_icon;
            let _ = self.on_cursor.call1(&JsValue::NULL, &css_cursor(self.cursor).into());
        }
        let zoom = self.context.zoom_factor();
        let typing = frame.platform_output.ime.map(|ime| {
            let at = ime.cursor_rect.center() * zoom;
            [at.x, at.y]
        });
        let another = frame.platform_output.ime.is_some_and(|ime| ime.should_interrupt_composition);
        if another || self.typing != typing {
            self.typing = typing;
            let place = typing.map_or(JsValue::NULL, |[x, y]| js_sys::Array::of2(&x.into(), &y.into()).into());
            let _ = self.on_typing.call2(&JsValue::NULL, &place, &another.into());
        }
        self.textures.append(frame.textures_delta);
        let shapes = {
            let _mesh = profiler::scope("Tessellate interface", Cat::Ui);
            self.context.tessellate(frame.shapes, frame.pixels_per_point)
        };
        let [r, g, b, _] = roblox_editor_engine::theme::bg().to_normalized_gamma_f32().map(f64::from);
        let background = egui_wgpu::wgpu::Color { r, g, b, a: 1.0 };
        let output = if self.player.rehearsal {
            Output::Rehearsal
        } else if separate && !frame.viewport_output.values().any(|viewport| {
            viewport.commands.iter().any(|cmd| matches!(cmd, egui::ViewportCommand::Screenshot(_)))
        }) {
            // A screenshot reads this frame synchronously below.
            Output::AfterScene
        } else {
            Output::Canvas
        };
        if self.screen.paint(output, background, shapes, frame.pixels_per_point, &mut self.textures)
            || output == Output::Rehearsal
        {
            self.repaint.asap();
        }
        // Count the actual submission before accepting another pose.
        // The next tick may be skipped, so it cannot report this one.
        if self.player.loaded.is_some() && output != Output::AfterScene {
            self.player.unfinished.submitted();
        }
        let mut shown = None;
        for command in frame.viewport_output.into_values().flat_map(|viewport| viewport.commands) {
            if let egui::ViewportCommand::Screenshot(user_data) = command {
                let image = Arc::clone(shown.get_or_insert_with(|| Arc::new(self.screen.shown().unwrap_or_default())));
                self.push(egui::Event::Screenshot { viewport_id: egui::ViewportId::ROOT, user_data, image });
            }
        }
        drop(canvas);
        self.player.interval.after_draw("Browser frame dispatch", "Pose reply pending");
    }

    /// The canvas's size in device pixels, and how many of them make a CSS pixel.
    pub fn resize(&mut self, width: u32, height: u32, density: f32) {
        // Past the device's limit, draw fewer pixels and let the page scale them.
        // The size in CSS pixels, which input and layout use, stays the same.
        let limit = self.screen.max_side() as f32;
        let fit = (limit / width.max(height).max(1) as f32).min(1.0);
        let side = |pixels: u32| (pixels as f32 * fit).round() as u32;
        self.screen.resize([side(width), side(height)]);
        self.density = if density.is_finite() && density > 0.0 { density * fit } else { fit };
        self.repaint.asap();
    }

    pub fn focus(&mut self, on: bool) {
        if self.raw.focused != on {
            self.raw.focused = on;
            // Keys released while another element has focus never report it.
            self.modifiers = egui::Modifiers::default();
            self.push(egui::Event::WindowFocused(on));
        }
    }

    pub fn pointer_moved(&mut self, x: f32, y: f32, held: u8) {
        self.hold(held);
        self.push(egui::Event::PointerMoved(self.point(x, y)));
    }

    /// `button` is the DOM's number for it.
    pub fn pointer_button(&mut self, x: f32, y: f32, button: u8, pressed: bool, held: u8) {
        self.hold(held);
        let button = match button {
            0 => egui::PointerButton::Primary,
            1 => egui::PointerButton::Middle,
            2 => egui::PointerButton::Secondary,
            3 => egui::PointerButton::Extra1,
            4 => egui::PointerButton::Extra2,
            _ => return,
        };
        self.push(egui::Event::PointerButton {
            pos: self.point(x, y),
            button,
            pressed,
            modifiers: self.modifiers,
        });
    }

    pub fn pointer_gone(&mut self) {
        self.push(egui::Event::PointerGone);
    }

    /// `unit` is the DOM's delta mode.
    pub fn wheel(&mut self, dx: f32, dy: f32, unit: u8, held: u8) {
        let unit = match unit {
            0 => egui::MouseWheelUnit::Point,
            1 => egui::MouseWheelUnit::Line,
            _ => egui::MouseWheelUnit::Page,
        };
        self.push(egui::Event::MouseWheel {
            unit,
            delta: -egui::vec2(dx, dy),
            phase: egui::TouchPhase::Move,
            modifiers: modifiers(held),
        });
    }

    pub fn zoom(&mut self, factor: f32) {
        self.push(egui::Event::Zoom(factor));
    }

    /// One finger, as `super::finger` takes it.
    pub fn touch(&mut self, id: i32, phase: u8, x: f32, y: f32, force: f32, main: bool) {
        for event in super::finger(id, phase, self.point(x, y), force, main) {
            self.push(event);
        }
    }

    /// `key` is what the key types in this layout, `code` its place on the keyboard.
    /// The press comes before its text, as from winit. `types` is false while the page's text field reports the text itself.
    pub fn key(&mut self, key: &str, code: &str, pressed: bool, types: bool, held: u8) {
        self.hold(held);
        let modifiers = self.modifiers;
        let physical_key = egui::Key::from_name(code);
        if let Some(key) = egui::Key::from_name(key).or(physical_key) {
            self.push(egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers });
        }
        if pressed && types && !modifiers.command {
            if let Some(text) = typed(key) {
                self.push(egui::Event::Text(text));
            }
        }
        // Chrome reports no release for keys let go while Control or Command is
        // down. Letting go of that modifier releases them all.
        if !pressed && matches!(key, "Meta" | "Control") {
            for key in self.context.input(|input| input.keys_down.clone()) {
                self.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers,
                });
            }
        }
    }

    /// Text from the page's text field.
    pub fn text(&mut self, text: String) {
        self.push(egui::Event::Text(text));
    }

    /// Takes back the last characters, as a keyboard's corrections do.
    pub fn erase(&mut self, characters: usize) {
        self.push(egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
            before_chars: characters,
            after_chars: 0,
        }));
    }

    /// Text an input method is still composing.
    pub fn compose(&mut self, text: String) {
        self.push(egui::Event::Ime(egui::ImeEvent::Preedit {
            text,
            active_range_chars: None,
        }));
    }

    /// The text an input method settled on.
    pub fn commit(&mut self, text: String) {
        self.push(egui::Event::Ime(egui::ImeEvent::Commit(text)));
    }

    pub fn paste(&mut self, text: String) {
        self.push(egui::Event::Paste(text));
    }

    pub fn copy(&mut self) {
        self.push(egui::Event::Copy);
    }

    pub fn cut(&mut self) {
        self.push(egui::Event::Cut);
    }

    /// Whether the place can run Actors in parallel (`preview::runs_parallel_actors`).
    pub fn load(&mut self, name: String, bytes: Vec<u8>, asset_replies: bool) -> Result<bool, JsValue> {
        self.player.load(name, bytes, asset_replies)
    }

    /// Add only the new records from an authorized snapshot, never another document.
    pub fn add_assets(&mut self, count: usize, bytes: Vec<u8>) -> Result<(), JsValue> {
        self.player.add_assets(count, &bytes)
    }

    pub fn play(&mut self, restart: bool) -> Result<(), JsValue> {
        self.player.play(restart)
    }

    /// The next `present` shows a game that another player showed until now.
    pub fn rejoin(&mut self) {
        self.player.rejoin();
    }

    pub fn stop(&mut self) {
        self.missed_refresh = false;
        self.screen.cancel_canvas();
        self.player.stop();
    }

    /// Asks the game running in this instance (play_control.rs).
    pub fn control(&mut self, call: &str, value: &str) -> Result<String, JsValue> {
        self.player.control(call, value)
    }

    /// Holds an act's keys and pointer for the next frame. False ends the act:
    /// Roblox's own interface was in the way of the last one.
    pub fn steer(&mut self, hold: &str) -> Result<bool, JsValue> {
        let taken = self.player.steer(hold)?;
        self.repaint.asap();
        Ok(taken)
    }

    /// Lets go of everything an act holds.
    pub fn release(&mut self) {
        self.player.release();
        self.repaint.asap();
    }

    /// Draw at graphics quality `level` (1..=21).
    pub fn set_quality(&mut self, level: u8) -> Result<(), JsValue> {
        self.player.set_quality(level)
    }
}

impl WorkerPreview {
    /// These intervals start at an actual deferral. Their end is the next
    /// renderer callback, so they are not GPU timestamp measurements.
    fn deferred(&mut self, queued_input: bool) -> bool {
        // The browser can suspend animation callbacks for the whole page
        // if a scene still drawing owns the canvas. Poll the actual queue
        // completion before taking the surface or starting another pose.
        if self.screen.drawing_scene() {
            self.missed_refresh = true;
            self.player.report_drawing(roblox_editor_core::time::Instant::now());
            self.player.interval.wait("Dispatch after scene submission");
            return true;
        }
        if let Some(presented) = self.screen.present_pending() {
            if !presented {
                self.repaint.asap();
            }
            self.player.unfinished.submitted();
        }
        if self.player.gpu_behind() {
            self.missed_refresh = true;
            // The bridge may try the queued input immediately before presenting
            // a reply. That presentation closes the wait on the same clock tick.
            if queued_input {
                profiler::mark("Render queue deferred next pose", Cat::Wait);
            }
            self.player.interval.wait("Dispatch after GPU deferral");
        } else {
            return false;
        }
        true
    }

    /// The input gathered since the last pass, as egui takes it.
    fn take_raw(&mut self, now: f64) -> egui::RawInput {
        let _input = profiler::scope("Browser input", Cat::Input);
        let [width, height] = self.screen.size();
        let scale = self.density * self.context.zoom_factor();
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width as f32, height as f32) / scale,
            )),
            time: Some(now),
            ..self.raw.take()
        };
        raw.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.density);
        self.player.raw_input(&self.context, &mut raw);
        raw
    }

    /// Hears the input that waits, in a pass of its own that draws nothing.
    fn read(&mut self) {
        if !self.player.reads_ahead() {
            return;
        }
        let mut raw = self.take_raw(now());
        let mut waiting = std::mem::take(&mut raw.events);
        // (a press can open what only a drawn frame hears: a TextBox, the menu)
        while !waiting.is_empty() && self.player.reads_ahead() {
            let events = roblox_editor_player::game::Game::next_press(&mut waiting);
            // (egui counts real time in a pass only when the last one asked for it)
            self.context.request_repaint();
            let mut pass = self.context.run_ui(egui::RawInput { events, ..raw.clone() }, |ui| self.player.read(ui));
            self.copied(&mut pass.platform_output);
            self.textures.append(pass.textures_delta);
        }
        waiting.append(&mut self.raw.events);
        self.raw.events = waiting;
    }

    fn copied(&self, output: &mut egui::PlatformOutput) {
        for command in output.commands.drain(..) {
            if let egui::OutputCommand::CopyText(text) = command {
                let _ = self.on_copy.call1(&JsValue::NULL, &text.into());
            }
        }
    }

    fn push(&mut self, event: egui::Event) {
        self.raw.events.push(event);
        self.repaint.asap();
    }

    /// Reports a change in the modifier keys before the event that carried it.
    fn hold(&mut self, held: u8) {
        let held = modifiers(held);
        if self.modifiers != held {
            self.modifiers = held;
            self.push(egui::Event::ModifiersChanged(held));
        }
    }

    /// A place on the canvas from its CSS pixels.
    fn point(&self, x: f32, y: f32) -> egui::Pos2 {
        egui::pos2(x, y) / self.context.zoom_factor()
    }
}

fn css_cursor(icon: egui::CursorIcon) -> &'static str {
    use egui::CursorIcon as Icon;
    match icon {
        Icon::None => "none",
        Icon::PointingHand => "pointer",
        Icon::Grab => "grab",
        Icon::Grabbing => "grabbing",
        Icon::Text => "text",
        Icon::Crosshair => "crosshair",
        Icon::NotAllowed => "not-allowed",
        Icon::ResizeHorizontal | Icon::ResizeEast | Icon::ResizeWest | Icon::ResizeColumn => "ew-resize",
        Icon::ResizeVertical | Icon::ResizeNorth | Icon::ResizeSouth | Icon::ResizeRow => "ns-resize",
        Icon::ResizeNwSe | Icon::ResizeNorthWest | Icon::ResizeSouthEast => "nwse-resize",
        Icon::ResizeNeSw | Icon::ResizeNorthEast | Icon::ResizeSouthWest => "nesw-resize",
        _ => "default",
    }
}
