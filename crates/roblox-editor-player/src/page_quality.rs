//! Automatic graphics quality on the website: the page's level follows how long
//! the GPU draws, never how long scripts or physics take. Pictures, films and
//! checks do not use it and keep the highest level.

use crate::game::Game;
use std::sync::{Arc, Mutex, PoisonError};
use roblox_editor_render::{
    drawing_time::DrawingTime,
    quality::{Automatic, Profile, Step},
};

pub struct PageQuality {
    automatic: Automatic,
    /// The page says when its GPU finished a picture.
    pub drawing: Arc<Mutex<DrawingTime>>,
    cutscene: Cutscene,
}

/// A script that takes the camera from the player shows a scene, and the look
/// does not change in the middle of it. A game whose camera is always a
/// script's is no scene, nor is one that keeps it for long.
#[derive(Default)]
struct Cutscene {
    /// The player's own camera was seen since the last scene.
    own: bool,
    left_ms: f32,
}

/// The longest a scene holds the level (an estimate).
const CUTSCENE_MS: f32 = 60_000.0;

impl Cutscene {
    /// Whether the frame `ms` after the last one belongs to a scene.
    fn runs(&mut self, scripted: bool, ms: f32) -> bool {
        if !scripted {
            *self = Self { own: true, left_ms: 0.0 };
        } else if std::mem::take(&mut self.own) {
            self.left_ms = CUTSCENE_MS;
        } else {
            self.left_ms = (self.left_ms - ms).max(0.0);
        }
        self.left_ms > 0.0
    }
}

impl Game {
    /// Lets the page's quality follow its device, unless a level was chosen.
    pub fn follow_page_quality(&mut self) {
        self.page_picture = true;
        if roblox_editor_core::graphics_quality::get().is_some() {
            return;
        }
        let automatic = Automatic::for_page(roblox_editor_core::roblox_editor_settings::touch_device());
        self.preview_quality = Some(automatic.profile());
        self.page_quality = Some(PageQuality { automatic, drawing: Default::default(), cutscene: Default::default() });
    }

    /// The player picked a level in the menu, even the one that is shown: it
    /// stays, whatever the device does.
    pub(crate) fn choose_quality(&mut self, level: u8) {
        let next = Profile::at(level);
        if self.page_picture {
            self.request_page_quality(next);
        } else {
            self.preview_quality = Some(next);
        }
        self.page_quality = None;
    }

    /// Side of the 3D picture as a share of the screen's, with `ratio` pixels
    /// to a point. Films, pictures of a fixed size and recordings stay whole;
    /// the interface over the picture always is.
    pub(crate) fn picture_share(&mut self, ratio: f32, quality: Option<Profile>) -> f32 {
        if let Some(page) = &mut self.page_quality {
            page.automatic.set_page_ratio(ratio);
        }
        if !self.page_picture || self.film.is_some() || self.view_render_size.is_some() || self.fixed_dt.is_some() {
            return 1.0;
        }
        quality.map_or(1.0, |profile| profile.page_picture(ratio))
    }

    /// The page's quality while it follows the device.
    pub fn page_quality(&mut self) -> Option<&mut PageQuality> {
        self.page_quality.as_mut()
    }

    /// The last change it made, once.
    pub fn take_quality_step(&mut self) -> Option<Step> {
        self.page_quality.as_mut()?.automatic.take_step()
    }

    /// The last drawing estimate may predate a submission skipped by the browser.
    pub fn page_gpu_behind(&mut self) {
        if let Some(page) = &mut self.page_quality {
            page.automatic.page_gpu_behind();
        }
    }

    /// One frame came `ms` after the one before it.
    pub(crate) fn observe_page(&mut self, ms: f32) {
        let recorded = self.quality_cpu_ms;
        // A held level is not the one these times would judge.
        let held = self.held_quality.is_some();
        let scripted = self.play.as_ref().is_some_and(|play| play.camera_scriptable);
        let Some(page) = self.page_quality.as_mut() else { return };
        let held = page.cutscene.runs(scripted, ms) || held;
        // (`observe` takes longer ones for a pause; here they are a very slow device)
        let ms = ms.min(500.0);
        let Some(mut drawing) = page.drawing.lock().unwrap_or_else(PoisonError::into_inner).last().filter(|_| !held) else { return };
        // Recording the picture is drawing too: WebGL2 does it on this thread.
        // One picture can wait behind others or for a shader, but not take longer than its frame time after time.
        drawing.least = drawing.least.max(recorded).min(ms);
        drawing.most = drawing.most.max(recorded).min(ms.max(drawing.least));
        page.automatic.observe(ms, Some(drawing));
        let next = page.automatic.profile();
        self.request_page_quality(next);
    }

    /// The browser already prepared this picture. Decisions made by either
    /// the controller or the menu go through the next prepare_viewport.
    fn request_page_quality(&mut self, next: Profile) {
        self.held_quality = self.drawn_quality.filter(|drawn| drawn.level() != next.level());
        self.preview_quality = Some(next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(game: &mut Game, frames: usize, interval: f64, drawn: f64) {
        for frame in 0..frames {
            let page = game.page_quality().unwrap();
            let now = frame as f64 * interval;
            let mut time = page.drawing.lock().unwrap();
            time.task(now);
            time.sent(now + 1.0);
            time.finished(now + 1.0 + drawn, true);
            drop(time);
            game.observe_page(interval as f32);
        }
    }

    /// A hidden tab or a machine that slept: the picture that was under way is
    /// reported minutes later, and that says nothing about the device.
    #[test]
    fn a_hidden_tab_lowers_nothing() {
        let mut game = Game::new(None);
        game.follow_page_quality();
        play(&mut game, 1000, 16.7, 6.0);
        for away in [700.0, 5_000.0, 600_000.0].repeat(20) {
            play(&mut game, 1, away, away - 1.0);
            game.page_quality().unwrap().drawing = Default::default();
            play(&mut game, 120, 16.7, 6.0);
            assert_eq!(game.preview_quality.unwrap().level(), 21);
        }
    }

    /// Chosen or automatic, the level alone decides the size, and only for a
    /// game that is played.
    #[test]
    fn only_a_played_game_is_drawn_smaller() {
        let mut game = Game::new(None);
        assert_eq!(game.picture_share(3.0, Some(Profile::at(1))), 1.0);
        game.follow_page_quality();
        assert_eq!(game.picture_share(3.0, game.preview_quality), 1.0);
        game.choose_quality(2);
        assert_eq!(game.picture_share(3.0, game.preview_quality), 0.5);
        game.choose_quality(21);
        assert_eq!(game.picture_share(3.0, game.preview_quality), 1.0);
        game.choose_quality(1);
        game.view_render_size = Some([640, 360]);
        assert_eq!(game.picture_share(3.0, game.preview_quality), 1.0);
        game.view_render_size = None;
        game.fixed_dt = Some(1.0 / 60.0);
        assert_eq!(game.picture_share(3.0, game.preview_quality), 1.0);
    }

    /// One picture that waited seconds for a shader costs no level.
    #[test]
    fn a_single_late_picture_lowers_nothing() {
        let mut game = Game::new(None);
        game.follow_page_quality();
        play(&mut game, 1, 500.0, 6700.0);
        game.page_quality().unwrap().drawing = Default::default();
        play(&mut game, 200, 16.7, 6.0);
        assert_eq!(game.preview_quality.unwrap().level(), 21);
    }

    /// Pictures that take seconds each are a slow device, not pauses.
    #[test]
    fn a_very_slow_device_goes_down() {
        let mut game = Game::new(None);
        game.follow_page_quality();
        play(&mut game, 40, 3000.0, 2900.0);
        assert!(game.preview_quality.unwrap().level() < 21);
    }

    #[test]
    fn a_menu_change_keeps_the_prepared_picture_this_frame() {
        let mut game = Game::new(None);
        game.follow_page_quality();
        game.drawn_quality = game.preview_quality;
        game.choose_quality(3);
        assert!(game.page_quality.is_none());
        assert_eq!(game.preview_quality.unwrap().level(), 3);
        assert_eq!(game.quality_profile().unwrap().level(), 21);
        game.choose_quality(21);
        assert!(game.held_quality.is_none());
    }

    #[test]
    fn an_automatic_change_keeps_the_prepared_picture_this_frame() {
        let mut game = Game::new(None);
        game.follow_page_quality();
        game.drawn_quality = game.preview_quality;
        play(&mut game, 40, 3000.0, 2900.0);
        let next = game.preview_quality.unwrap().level();
        assert!(next < 21);
        assert_eq!(game.quality_profile().unwrap().level(), 21);
        assert_eq!(game.held_quality.take().unwrap().level(), 21);
        assert_eq!(game.preview_quality.unwrap().level(), next);
    }

    /// A scene holds the level for its length; a game that always moves its
    /// own camera, or never gives it back, does not.
    #[test]
    fn a_scene_holds_the_look() {
        let mut scene = Cutscene::default();
        assert!(!scene.runs(true, 16.0), "a scripted camera from the start");
        assert!(!scene.runs(false, 16.0) && scene.runs(true, 16.0));
        assert!((0..1000).all(|_| scene.runs(true, 16.0)));
        assert!(!scene.runs(false, 16.0), "the player has the camera back");
        assert!(scene.runs(true, 16.0) && !scene.runs(true, CUTSCENE_MS) && !scene.runs(true, 16.0));
    }

    /// Neither slow nor quick drawing touches a level that the player picked,
    /// and what they picked is what the picture is drawn at.
    #[test]
    fn a_level_picked_in_the_menu_stays() {
        for level in [4, 21] {
            let mut game = Game::new(None);
            game.follow_page_quality();
            game.choose_quality(level);
            for _ in 0..400 {
                game.quality_cpu_ms = 300.0;
                game.observe_page(300.0);
            }
            assert_eq!(game.preview_quality.unwrap().level(), level);
            assert!(game.page_quality().is_none() && game.take_quality_step().is_none());
        }
    }

    #[test]
    fn only_slow_drawing_lowers_a_page_and_a_choice_ends_it() {
        let mut game = Game::new(None);
        game.follow_page_quality();
        play(&mut game, 400, 90.0, 6.0);
        assert_eq!(game.preview_quality.unwrap().level(), 21);
        game.page_quality().unwrap().drawing = Default::default();
        play(&mut game, 100, 90.0, 80.0);
        assert!(game.preview_quality.unwrap().level() < 21);
        game.set_preview_quality(18);
        assert!(game.page_quality().is_none());
        assert_eq!(game.preview_quality.unwrap().level(), 18);
        roblox_editor_core::graphics_quality::set(None);
    }
}
