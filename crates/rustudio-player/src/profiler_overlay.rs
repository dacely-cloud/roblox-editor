//! The MicroProfiler over the game in the standalone player and the browser
//! preview: Ctrl+F6 (Studio's MicroProfiler key in a game), or
//! UserGameSettings.OnScreenProfilerEnabled from the Settings page's Micro
//! Profiler row or a script, opens rustudio's profiler window over the lower
//! two thirds of the view. (Studio's editor opens its Profiler panel.)

use crate::game::Game;
use crate::play::game::game_menu::profiler_setting_lua;

/// The open profiler window, if any (recording follows it).
#[derive(Default)]
pub struct ProfilerOverlay {
    window: Option<rustudio_profiler_ui::ProfilerWindow>,
    /// A Play session was running last frame.
    was_playing: bool,
}

impl ProfilerOverlay {
    /// Takes this frame's requests and draws the window when open. `open`
    /// opens it unasked (RUSTUDIO_PROFILER_OVERLAY in the player's checks).
    /// Ctrl+F6, and a session started with the window open, set
    /// OnScreenProfilerEnabled to match, so the Settings page shows it.
    pub fn frame(&mut self, ctx: &egui::Context, game: &mut Game, open: bool) {
        let playing = game.is_playing();
        let mut sync = playing && !self.was_playing && self.window.is_some();
        self.was_playing = playing;
        if let Some(on) = rustudio_engine::gui::share().microprofiler_req.take() {
            self.set(on);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F6)) {
            self.set(self.window.is_none());
            sync = true;
        } else if open {
            self.set(true);
        }
        if sync {
            if let Some(s) = game.play.as_mut() {
                s.game.menu.lua.push(profiler_setting_lua(self.window.is_some()));
            }
        }
        let Some(p) = self.window.as_mut() else { return };
        let screen = ctx.content_rect();
        let rect = egui::Rect::from_min_max(
            egui::pos2(screen.left() + 12.0, screen.top() + screen.height() * 0.34),
            egui::pos2(screen.right() - 12.0, screen.bottom() - 12.0),
        );
        egui::Area::new(egui::Id::new("profiler-overlay"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.set_min_size(rect.size());
                ui.set_max_size(rect.size());
                let mut c = ui.new_child(egui::UiBuilder::new().max_rect(rect));
                c.set_clip_rect(rect);
                p.show(&mut c);
                ui.allocate_rect(rect, egui::Sense::click_and_drag());
            });
    }

    /// Whether the window is open.
    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    fn set(&mut self, on: bool) {
        if on != self.window.is_some() {
            self.window = on.then(rustudio_profiler_ui::ProfilerWindow::new);
        }
    }
}
