//! The MicroProfiler over the game in the standalone player and the browser
//! preview: Ctrl+F6 (Studio's MicroProfiler key in a game), or
//! UserGameSettings.OnScreenProfilerEnabled from the Settings page's Micro
//! Profiler row or a script, opens Roblox editor's profiler window over the lower
//! two thirds of the view. (Studio's editor opens its Profiler panel.)
//!
//! The window floats: its title bar moves it, its bottom-right corner sizes
//! it. Its × and Ctrl+F6 close it. Escape belongs to the game menu
//! unless it dismisses a transient control inside the profiler.

use egui::{Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use roblox_editor_profiler_ui::theme::{self, TITLEBAR_H};
use roblox_editor_profiler_ui::ProfilerWindow;

use crate::game::Game;
use crate::play::game::game_menu::profiler_setting_lua;

/// The smallest size the corner can drag the window to.
const MIN_SIZE: Vec2 = Vec2::new(360.0, 200.0);
/// The default placement's gap from the view's edges.
const MARGIN: f32 = 12.0;
/// How much of the title bar stays on screen when the window is moved aside.
const KEEP_VISIBLE: f32 = 120.0;
/// The bottom-right corner that sizes the window.
const GRIP: f32 = 14.0;

/// The open profiler window, if any (recording follows it).
#[derive(Default)]
pub struct ProfilerOverlay {
    window: Option<ProfilerWindow>,
    /// A Play session was running last frame.
    was_playing: bool,
    /// Where the user moved or sized the window; None keeps the default
    /// place over the lower part of the view. Kept when the window closes.
    placement: Option<Rect>,
}

impl ProfilerOverlay {
    /// Only consume Escape when a transient profiler control actually used
    /// it. An open game menu or game text editor always owns its Escape.
    pub fn raw_input(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, game: &Game) {
        if self.window.is_none() || game.gui.focus.is_some() {
            return;
        }
        let Some(index) = raw.events.iter().position(|e| matches!(e,
            egui::Event::Key { key: egui::Key::Escape, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none()
        )) else { return };
        if game.any_menu_open() {
            return;
        }
        if let Some(id) = ctx.memory(|m| m.focused()) {
            ctx.memory_mut(|m| m.surrender_focus(id));
        } else if !self.window.as_mut().is_some_and(|window| window.dismiss(ctx)) {
            return;
        }
        raw.events.remove(index);
    }

    /// Hears Ctrl+F6, in every pass over the player's input: one that draws
    /// nothing (the web player's `Player::read`) is the only one its keys reach.
    pub fn hear(&mut self, ctx: &egui::Context, game: &mut Game) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F6)) {
            self.set(self.window.is_none());
            self.keep_setting(game);
        }
    }

    /// OnScreenProfilerEnabled as the window is, so the Settings page shows it.
    fn keep_setting(&self, game: &mut Game) {
        if let Some(s) = game.play.as_mut() {
            s.game.menu.lua.push(profiler_setting_lua(self.window.is_some()));
        }
    }

    /// Takes this frame's requests and draws the window when open. `open`
    /// opens it unasked (ROBLOX_EDITOR_PROFILER_OVERLAY in the player's checks).
    /// Ctrl+F6, its ×, and a session started with the window open, set
    /// OnScreenProfilerEnabled to match.
    pub fn frame(&mut self, ctx: &egui::Context, game: &mut Game, open: bool) {
        let playing = game.is_playing();
        let mut sync = playing && !self.was_playing && self.window.is_some();
        self.was_playing = playing;
        if let Some(on) = roblox_editor_engine::gui::published().microprofiler_req.take() {
            self.set(on);
        }
        self.hear(ctx, game);
        if open {
            self.set(true);
        }
        let shown = self.window.is_some();
        self.show(ctx);
        sync |= shown && self.window.is_none();
        if sync {
            self.keep_setting(game);
        }
    }

    /// A restart can replace the running client between draws. Keep recording
    /// and send the open state to the next client on its first frame.
    pub fn session_ended(&mut self) {
        self.was_playing = false;
    }

    /// Whether the window is open.
    pub fn is_open(&self) -> bool {
        self.window.is_some()
    }

    /// A local capture requested on the profiler toolbar, if it is open.
    #[cfg(target_arch = "wasm32")]
    pub fn take_download(&mut self) -> Option<(roblox_editor_core::profiler::export::Format, Vec<u8>)> {
        self.window.as_mut()?.take_download()
    }

    fn set(&mut self, on: bool) {
        if on != self.window.is_some() {
            self.window = on.then(|| {
                let mut window = ProfilerWindow::new();
                window.close_button = true;
                window
            });
        }
    }

    /// Draw the window where it was left and handle dragging, resizing and closing.
    fn show(&mut self, ctx: &egui::Context) {
        let Some(window) = self.window.as_mut() else { return };
        let screen = ctx.content_rect();
        let rect = clamp(self.placement.unwrap_or_else(|| default_rect(screen)), screen);
        let (moved, sized) = draw(ctx, window, rect);
        let close = window.take_close_request();
        if moved != Vec2::ZERO || sized != Vec2::ZERO {
            self.placement = Some(clamp(Rect::from_min_size(rect.min + moved, rect.size() + sized), screen));
            ctx.request_repaint();
        }
        if close {
            self.set(false);
        }
    }
}

/// The window's place until the user moves it: the lower two thirds.
fn default_rect(screen: Rect) -> Rect {
    Rect::from_min_max(
        Pos2::new(screen.left() + MARGIN, screen.top() + screen.height() * 0.34),
        Pos2::new(screen.right() - MARGIN, screen.bottom() - MARGIN),
    )
}

/// `r` kept usable on `screen`: no larger than the view, no smaller than
/// MIN_SIZE, and its title bar where the pointer can reach it again.
fn clamp(r: Rect, screen: Rect) -> Rect {
    let size = r.size().max(MIN_SIZE).min(screen.size());
    let keep = KEEP_VISIBLE.min(size.x);
    let x = r.left().clamp(screen.left() - size.x + keep, screen.right() - keep);
    let y = r.top().clamp(screen.top(), (screen.bottom() - TITLEBAR_H).max(screen.top()));
    Rect::from_min_size(Pos2::new(x, y), size)
}

/// Draws `window` in `rect` over the game. Returns this frame's drag of the
/// title bar (moves it) and of the bottom-right corner (sizes it).
///
/// The solid base is registered before the window draws, so every tab,
/// button and menu is on top of it and takes its own clicks and drags; the
/// base only keeps the rest of the window's presses from the game. Dragging
/// the title bar anywhere a control doesn't drag moves the window. The
/// window sits in the Middle order so its own menus (Foreground) and
/// tooltips stay above it. (No `id.with("move")` here: that is the Area's
/// own response, and a second widget under it never gets the drag.)
fn draw(ctx: &egui::Context, window: &mut ProfilerWindow, rect: Rect) -> (Vec2, Vec2) {
    let id = egui::Id::new("profiler-overlay");
    egui::Area::new(id)
        .order(egui::Order::Middle)
        .fixed_pos(rect.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_min_size(rect.size());
            ui.set_max_size(rect.size());
            let shadow = egui::Shadow { offset: [0, 6], blur: 24, spread: 0, color: egui::Color32::from_black_alpha(110) };
            ui.painter().add(shadow.as_shape(rect, 0));
            ui.interact(rect, id.with("base"), Sense::CLICK | Sense::DRAG);
            let title = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TITLEBAR_H));
            let mover = ui.interact(title, id.with("title-drag"), Sense::DRAG);
            let mut content = ui.new_child(egui::UiBuilder::new().max_rect(rect));
            content.set_clip_rect(rect);
            window.show(&mut content);
            let corner = Rect::from_min_max(rect.max - Vec2::splat(GRIP), rect.max);
            let sizer = ui.interact(corner, id.with("corner-drag"), Sense::DRAG);
            let grip = if sizer.hovered() || sizer.dragged() { theme::text() } else { theme::muted() };
            for step in [4.0, 8.0, 12.0] {
                ui.painter().line_segment(
                    [Pos2::new(rect.right() - step, rect.bottom() - 2.0), Pos2::new(rect.right() - 2.0, rect.bottom() - step)],
                    Stroke::new(1.0, grip),
                );
            }
            ui.painter().rect_stroke(rect, 0.0, Stroke::new(1.0, theme::line()), StrokeKind::Inside);
            if mover.dragged() {
                ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            if sizer.hovered() || sizer.dragged() {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeNwSe);
            }
            (mover.drag_delta(), sizer.drag_delta())
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use roblox_editor_profiler_ui::prefs::TabId;

    /// The overlay alone over an empty view, driven by synthetic input.
    struct Harness {
        ctx: egui::Context,
        overlay: ProfilerOverlay,
        game: Game,
        screen: Rect,
        shapes: Vec<egui::epaint::ClippedShape>,
    }

    impl Harness {
        fn new() -> Self {
            let ctx = egui::Context::default();
            roblox_editor_engine::ti::install(&ctx);
            let mut h = Harness {
                ctx,
                overlay: ProfilerOverlay::default(),
                game: Game::new(None),
                screen: Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0)),
                shapes: Vec::new(),
            };
            h.overlay.set(true);
            h.idle();
            h.idle();
            h
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            let mut raw = egui::RawInput { screen_rect: Some(self.screen), events, ..Default::default() };
            self.overlay.raw_input(&self.ctx, &mut raw, &self.game);
            let overlay = &mut self.overlay;
            let mut out = self.ctx.run_ui(raw, |ui| {
                let ctx = ui.ctx().clone();
                overlay.show(&ctx);
            });
            self.shapes = std::mem::take(&mut out.shapes);
            // (Nothing draws here: the font atlas goes nowhere.)
            out.textures_delta.clear();
        }

        fn idle(&mut self) {
            self.frame(Vec::new());
        }

        fn button(&mut self, at: Pos2, pressed: bool) {
            let ev = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            self.frame(vec![egui::Event::PointerMoved(at), ev]);
        }

        fn click(&mut self, at: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(at)]);
            self.button(at, true);
            self.button(at, false);
            self.idle();
        }

        fn drag(&mut self, from: Pos2, by: Vec2) {
            self.frame(vec![egui::Event::PointerMoved(from)]);
            self.button(from, true);
            for i in 1..=4 {
                self.frame(vec![egui::Event::PointerMoved(from + by * i as f32 / 4.0)]);
            }
            self.button(from + by, false);
            self.idle();
        }

        fn escape(&mut self) {
            let key = egui::Event::Key { key: egui::Key::Escape, physical_key: Some(egui::Key::Escape), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
            self.frame(vec![key]);
            self.idle();
        }

        fn rect(&self) -> Rect {
            clamp(self.overlay.placement.unwrap_or_else(|| default_rect(self.screen)), self.screen)
        }

        fn window(&self) -> &ProfilerWindow {
            self.overlay.window.as_ref().expect("the profiler is open")
        }

        /// Where the last frame painted `text`, if it did.
        fn text(&self, text: &str) -> Option<Rect> {
            fn find(shape: &egui::Shape, text: &str) -> Option<Rect> {
                match shape {
                    egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2())),
                    egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                    _ => None,
                }
            }
            self.shapes.iter().find_map(|c| find(&c.shape, text))
        }
    }

    #[test]
    fn floating_profiler_takes_clicks_drags_and_closes() {
        let mut h = Harness::new();
        assert_eq!(h.window().prefs.tab, TabId::Timeline);

        // The tabs switch the view (the base under them used to take every click).
        let counters = h.text("Counters").expect("the Counters tab is drawn");
        h.click(counters.center());
        assert_eq!(h.window().prefs.tab, TabId::Counters, "a click on a tab selects it");
        let table = h.text("Table").expect("the Table tab is drawn");
        h.click(table.center());
        assert_eq!(h.window().prefs.tab, TabId::Table);

        // A dropdown opens above the window, and Esc dismisses it without toggling the game menu.
        let export = h.text("Export ▾").expect("the Export button is drawn");
        h.click(export.center());
        assert!(h.text("Chrome trace (.json)").is_some(), "the Export menu opens");
        h.escape();
        assert!(h.text("Chrome trace (.json)").is_none(), "Esc closes the menu first");
        assert!(h.overlay.is_open(), "and leaves the window open");

        // Its title bar moves it: by the title, between the controls, and from a tab.
        let start = h.rect();
        let title = h.text("Profiler").expect("the title is drawn");
        h.drag(title.center(), Vec2::new(-30.0, -120.0));
        let moved = h.rect();
        assert!((moved.min - (start.min + Vec2::new(-30.0, -120.0))).length() < 1.5, "moved by the title from {start:?} to {moved:?}");
        assert_eq!(moved.size(), start.size(), "moving keeps the size");
        let scripts = h.text("Scripts").expect("the Scripts tab is drawn");
        h.drag(Pos2::new(scripts.right() + 40.0, scripts.center().y), Vec2::new(20.0, 50.0));
        h.drag(h.text("Counters").expect("the Counters tab is drawn").center(), Vec2::new(10.0, 70.0));
        let back = h.rect();
        assert!((back.min - (moved.min + Vec2::new(30.0, 120.0))).length() < 1.5, "moved by the title bar from {moved:?} to {back:?}");
        assert_eq!(h.window().prefs.tab, TabId::Table, "a drag is not a click");
        h.drag(h.text("Profiler").expect("the title is drawn").center(), Vec2::new(-30.0, -120.0));
        let moved = h.rect();

        // Its corner sizes it.
        h.drag(moved.max - Vec2::splat(5.0), Vec2::new(-400.0, -60.0));
        let sized = h.rect();
        assert_eq!(sized.min, moved.min, "sizing keeps the corner it hangs from");
        assert!((sized.size() - (moved.size() + Vec2::new(-400.0, -60.0))).length() < 1.5, "sized from {moved:?} to {sized:?}");

        // Its × closes it.
        let close = Pos2::new(sized.right() - 10.0 - theme::CLOSE_W / 2.0, sized.top() + TITLEBAR_H / 2.0);
        h.click(close);
        assert!(!h.overlay.is_open(), "the × closes the window");

        // A bare Escape leaves the recording open.
        h.overlay.set(true);
        h.idle();
        h.idle();
        assert_eq!(h.rect(), sized, "the window reopens where it was left");
        h.escape();
        assert!(h.overlay.is_open(), "Esc stays available to the game");
    }

    /// A player profiling gameplay must be able to leave Settings and keep
    /// recording. Exercise the player and browser's shared raw-input order.
    #[test]
    fn escape_returns_to_play_with_the_profiler_still_open() {
        use egui::{Event, Key, Modifiers, RawInput};
        let ctx = egui::Context::default();
        roblox_editor_engine::ti::install(&ctx);
        let mut game = Game::new(None);
        game.start_play_joined();
        assert!(game.play_game_input());
        game.play.as_mut().unwrap().game.core_scripts_active = false;
        game.show_core_gui = true;
        game.toggle_game_menu();
        assert!(game.any_menu_open());
        let mut overlay = ProfilerOverlay::default();
        roblox_editor_engine::gui::published().microprofiler_req = Some(true);
        let key = |key, pressed| Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE };
        let frame = |game: &mut Game, overlay: &mut ProfilerOverlay, events| {
            let mut raw = RawInput { events, screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))), ..Default::default() };
            overlay.raw_input(&ctx, &mut raw, game);
            game.phys.ingest(&raw);
            ctx.run_ui(raw, |ui| {
                game.game_keys(ui.ctx(), true);
                overlay.frame(ui.ctx(), game, false);
            }).textures_delta.clear();
        };
        frame(&mut game, &mut overlay, vec![]);
        assert!(overlay.is_open());
        for open in [false, true, false] {
            frame(&mut game, &mut overlay, vec![key(Key::Escape, true), key(Key::Escape, false)]);
            assert_eq!(game.any_menu_open(), open, "Escape must toggle the game menu");
            assert!(overlay.is_open(), "recording must survive each menu change");
        }
        frame(&mut game, &mut overlay, vec![key(Key::W, true)]);
        assert!(game.play.as_ref().unwrap().game.view_taps.contains(&Key::W));

        // With CoreScripts the client handles Escape through ContextActionService.
        game.play.as_mut().unwrap().game.core_scripts_active = true;
        frame(&mut game, &mut overlay, vec![key(Key::Escape, true), key(Key::Escape, false)]);
        let tap = game.play.as_ref().unwrap().game.key_taps.last().unwrap();
        assert_eq!(tap.key, Key::Escape);
        assert!(!tap.processed);
        assert!(overlay.is_open());
    }

    /// The web player reads what waits in passes that draw nothing. The key
    /// pressed there opens and closes the window as in a drawn frame.
    #[test]
    fn ctrl_f6_is_heard_in_a_pass_that_draws_nothing() {
        let ctx = egui::Context::default();
        roblox_editor_engine::ti::install(&ctx);
        let mut game = Game::new(None);
        let mut overlay = ProfilerOverlay::default();
        for open in [true, false] {
            let modifiers = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
            let key = |pressed| egui::Event::Key { key: egui::Key::F6, physical_key: Some(egui::Key::F6), pressed, repeat: false, modifiers };
            let raw = |events| egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))), events, ..Default::default() };
            ctx.run_ui(raw(vec![egui::Event::ModifiersChanged(modifiers), key(true), key(false)]), |ui| overlay.hear(&ui.ctx().clone(), &mut game)).textures_delta.clear();
            ctx.run_ui(raw(Vec::new()), |ui| overlay.frame(&ui.ctx().clone(), &mut game, false)).textures_delta.clear();
            assert_eq!(overlay.is_open(), open);
        }
    }

    #[test]
    fn placement_keeps_the_title_bar_reachable() {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
        let far = clamp(Rect::from_min_size(Pos2::new(5000.0, 5000.0), Vec2::new(500.0, 300.0)), screen);
        assert_eq!(far.min, Pos2::new(1000.0 - KEEP_VISIBLE, 600.0 - TITLEBAR_H));
        let above = clamp(Rect::from_min_size(Pos2::new(-5000.0, -50.0), Vec2::new(500.0, 300.0)), screen);
        assert_eq!(above.min, Pos2::new(KEEP_VISIBLE - 500.0, 0.0));
        let tiny = clamp(Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(10.0, 10.0)), screen);
        assert_eq!(tiny.size(), MIN_SIZE);
        let huge = clamp(Rect::from_min_size(Pos2::ZERO, Vec2::new(5000.0, 5000.0)), screen);
        assert_eq!(huge.size(), screen.size());
        let phone = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 180.0));
        assert_eq!(clamp(default_rect(phone), phone).size(), phone.size());
    }
}
