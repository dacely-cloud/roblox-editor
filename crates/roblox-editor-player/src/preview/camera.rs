//! The editor normally supplies orbit controls outside Play. The standalone
//! preview has no editor and an isolated model has no avatar or PlayerModule.
use crate::{game::Game, game_view::wheel_notches};
use egui::{PointerButton, Response, Vec2};
use glam::Mat3;
use rbx_dom_weak::{types::Variant, ustr};
use roblox_editor_core::{
    doc::DocKind,
    math::{v3, Xform},
    time::Instant,
};
use roblox_editor_engine::runtime::Side;
use roblox_editor_render::camera::CameraPrefs;

impl Game {
    /// A live place keeps its own PlayerModule and input handling. Model
    /// authors can take over the view by selecting a Scriptable camera.
    pub fn preview_viewport(&mut self, ui: &mut egui::Ui, started: Instant, kind: DocKind) {
        let orbit = !self.is_playing()
            || (kind == DocKind::Model
                && self.play_game_input()
                && self.play.as_ref().is_some_and(|s| !s.camera_scriptable));
        self.draw_player_viewport(ui, started, orbit);
        self.request_preview_assets(ui.ctx());
    }
}

pub(crate) fn update(game: &mut Game, response: &Response) {
    let ctx = &response.ctx;
    if !ctx.input(|i| i.focused) || game.any_menu_open() {
        return;
    }
    if game.is_playing() && game.gui.pointer_over_sink() {
        return;
    }

    let prefs = CameraPrefs::default();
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
            wheel = wheel_notches(ctx);
        }
    }
    if drag == Vec2::ZERO && pan == Vec2::ZERO && wheel == 0.0 && zoom == 1.0 {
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
        camera.orbit(drag.x, drag.y, &prefs);
    }
    if pan != Vec2::ZERO {
        camera.pan(pan.x, pan.y, &prefs);
    }
    if zoom != 1.0 {
        camera.orbit_zoom(zoom);
    }
    camera.orbit_wheel(wheel, ctx.input(|i| i.modifiers.shift), &prefs);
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
