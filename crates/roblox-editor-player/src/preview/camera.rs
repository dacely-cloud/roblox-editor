//! The editor normally supplies camera controls outside Play. The standalone
//! preview has no editor and an isolated model has no avatar or PlayerModule.
use crate::game::Game;
use egui::{PointerButton, Response, Vec2};
use glam::{Mat3, Vec3};
use rbx_dom_weak::{types::Variant, ustr};
use roblox_editor_core::{
    doc::DocKind,
    math::{v3, Xform},
    mech,
    time::Instant,
};
use roblox_editor_engine::runtime::Side;
use roblox_editor_render::camera::{CameraMode, CameraPrefs};

impl Game {
    /// Has the browser compile what the place is drawn with, beside everything else. Until the
    /// first of it is ready, frames leave the world out, or stay at the quality they had.
    /// `shown` and `kinds` as for `Renderer::prepare`.
    pub fn prepare_viewport(&mut self, kinds: roblox_editor_render::world_gui::Kinds, shown: bool) {
        let playing = self.is_playing();
        let held = self.held_quality.take();
        let quality = self.quality_profile();
        let (Some(renderer), Some(state)) = (self.renderer.as_mut(), self.render_state.as_ref()) else { return };
        let ready = renderer.prepare(state, quality, kinds, shown);
        if !shown && self.page_quality.is_some() {
            // The initial touch level draws no blades, even when the
            // terrain has decorated grass ready for the next level.
            let grass = !self.terrain_grass_chunks.is_empty() && self.terrain_drawn.as_ref()
                .is_some_and(|(_, terrain, _)| matches!(self.doc.prop(*terrain, "Decoration"), Some(Variant::Bool(true))));
            let clouds = roblox_editor_render::clouds::look(&self.doc, None).is_some();
            renderer.prepare_page_switches(&state.device, playing, grass, clouds);
        }
        // (the interface that every game has draws some)
        roblox_editor_engine::gui::prepare_canvases(state);
        let drawn = renderer.viewport_samples().is_some();
        self.viewport_waits = !ready && !drawn;
        if ready {
            self.drawn_quality = quality;
        } else if drawn {
            self.held_quality = held.or(self.drawn_quality);
        }
    }

    /// A live place keeps its own PlayerModule and input handling. Model
    /// authors can take over the view by selecting a Scriptable camera.
    pub fn preview_viewport(&mut self, ui: &mut egui::Ui, started: Instant, kind: DocKind) {
        self.preview_with_input(ui, started, kind, None);
    }

    /// During split Play the page may hand the current input to the scripts
    /// as soon as it is known. Drawing this pose can then run alongside them.
    pub fn preview_with_input(
        &mut self, ui: &mut egui::Ui, started: Instant, kind: DocKind,
        on_input: Option<&mut dyn FnMut(&mut Self)>,
    ) {
        let navigate = !self.is_playing()
            || (kind == DocKind::Model
                && self.play_game_input()
                && self.play.as_ref().is_some_and(|s| !s.camera_scriptable));
        self.draw_player_viewport(ui, started, navigate, on_input);
        self.request_preview_assets(ui.ctx());
    }
}

/// The web host forwards DOM wheel units directly. Preserve fractional
/// trackpad input and leave the game's wheel conversion alone.
fn wheel_notches(input: &egui::InputState) -> (f32, f32) {
    use egui::{Event, MouseWheelUnit};
    let (mut zoom, mut speed) = (0.0, 0.0);
    // The worker may receive press, scroll and release in a single frame.
    // Walk backwards from the final button state to classify each scroll.
    let mut right = input.pointer.secondary_down();
    for event in input.raw.events.iter().rev() {
        match event {
            Event::PointerButton {
                button: PointerButton::Secondary,
                pressed,
                ..
            } => right = !pressed,
            Event::MouseWheel { unit, delta, .. } if delta.y.is_finite() && delta.y != 0.0 => {
                let steps = match unit {
                    MouseWheelUnit::Point => delta.y / mech::PREVIEW_WHEEL_POINTS,
                    MouseWheelUnit::Line if cfg!(target_arch = "wasm32") => {
                        delta.y / mech::PREVIEW_WHEEL_LINES
                    }
                    MouseWheelUnit::Line => delta.y,
                    MouseWheelUnit::Page => delta.y.signum(),
                };
                if right {
                    speed += steps;
                } else {
                    zoom += steps;
                }
            }
            _ => {}
        }
    }
    (zoom, speed)
}

pub(crate) fn update(game: &mut Game, response: &Response) {
    let ctx = &response.ctx;
    let (focused, modifiers, dt) = ctx.input(|i| (i.focused, i.modifiers, i.stable_dt.min(0.1)));
    if !focused || game.any_menu_open() || (game.is_playing() && game.gui.pointer_over_sink()) {
        return;
    }

    let direction = if modifiers.ctrl
        || modifiers.command
        || ctx.egui_wants_keyboard_input()
        || game.gui.focus.is_some()
    {
        Vec3::ZERO
    } else {
        game.phys.fly_direction()
    };
    let dt = game.fixed_dt.unwrap_or(dt);
    let prefs = CameraPrefs {
        fly_speed: mech::PREVIEW_FLY_SPEED,
        look_sensitivity: mech::PREVIEW_LOOK_DEG_PER_PX / mech::LOOK_DEG_PER_PX,
        ..CameraPrefs::default()
    };
    let touch = ctx.input(|i| i.multi_touch());
    let gesture = touch.filter(|g| response.rect.contains(g.start_pos));
    let mut pan = Vec2::ZERO;
    let mut drag = Vec2::ZERO;
    let mut zoom = 1.0;
    let mut wheel = 0.0;
    if let Some(gesture) = gesture {
        pan = gesture.translation_delta;
        zoom = gesture.zoom_delta;
    } else if touch.is_none() {
        if response.dragged_by(PointerButton::Middle) {
            pan = response.drag_delta();
        } else if response.dragged_by(PointerButton::Secondary)
            || response.dragged_by(PointerButton::Primary)
        {
            drag = response.drag_delta();
        }
        if response.hovered() {
            let (notches, speed) = ctx.input(wheel_notches);
            wheel = notches;
            if speed != 0.0 {
                let limit = mech::PREVIEW_SPEED_LIMIT;
                game.preview_fly_scale = (game.preview_fly_scale
                    * mech::PREVIEW_SPEED_STEP.powf(speed))
                .clamp(limit.recip(), limit);
            }
        }
    }
    if direction == Vec3::ZERO
        && drag == Vec2::ZERO
        && pan == Vec2::ZERO
        && wheel == 0.0
        && zoom == 1.0
    {
        return;
    }

    // Play reconstructs the render camera each tick with a nominal focus
    // distance. Recover the model's actual pivot before applying navigation.
    if game.is_playing() {
        if let Some(focus) = game.play_side_doc_mut(Side::Client).and_then(|doc| {
            let camera = doc.ensure_current_camera()?;
            match doc.prop(camera, "Focus") {
                Some(Variant::CFrame(cf)) => Some(v3(cf.position)).filter(|pos| pos.is_finite()),
                _ => None,
            }
        }) {
            game.cam.focus = focus;
        }
    }
    let camera = &mut game.cam;
    if drag != Vec2::ZERO {
        if response.dragged_by(PointerButton::Secondary) {
            camera.mode = CameraMode::Fly;
            camera.rotate(drag.x, drag.y, &prefs);
        } else {
            camera.orbit(drag.x, drag.y, &prefs);
        }
    }
    if pan != Vec2::ZERO {
        camera.pan(pan.x, pan.y, &prefs);
    }
    if zoom != 1.0 {
        camera.preview_pinch(zoom);
    }
    if wheel != 0.0 {
        let steps = if modifiers.shift {
            wheel * prefs.shift_speed
        } else {
            wheel
        };
        camera.preview_wheel(steps);
    }
    camera.fly(
        direction,
        dt,
        modifiers.shift,
        game.preview_fly_scale,
        &prefs,
    );
    let position = Xform {
        pos: camera.pos,
        rot: Mat3::from_cols(camera.right(), camera.up(), -camera.forward()),
    };
    let focus = camera.focus;
    // Update only an isolated model's running client camera. A preview drag
    // must never change an authored camera or a place's Play start position.
    if let Some(doc) = game.play_side_doc_mut(Side::Client) {
        if let Some(camera) = doc.ensure_current_camera() {
            doc.set_prop_live(
                camera,
                ustr("CFrame"),
                Variant::CFrame(position.to_cframe()),
            );
            if let Some(instance) = doc.dom.get_by_ref_mut(camera) {
                crate::game::set_camera_focus_position(instance, focus);
            }
        }
    }
    ctx.request_repaint();
}
