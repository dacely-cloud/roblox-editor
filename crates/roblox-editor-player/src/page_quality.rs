//! Automatic graphics quality on the website: the page's level follows how long
//! the GPU draws, never how long scripts or physics take. Pictures, films and
//! checks do not use it and keep the highest level.

use crate::game::Game;
use std::sync::{Arc, Mutex, PoisonError};
use roblox_editor_render::{
    drawing_time::DrawingTime,
    quality::{Automatic, Step},
};

pub struct PageQuality {
    automatic: Automatic,
    /// The page says when its GPU finished a picture.
    pub drawing: Arc<Mutex<DrawingTime>>,
}

impl Game {
    /// Lets the page's quality follow its device, unless a level was chosen.
    pub fn follow_page_quality(&mut self, phone: bool) {
        if roblox_editor_core::graphics_quality::get().is_some() {
            return;
        }
        let automatic = Automatic::for_page(phone);
        self.preview_quality = Some(automatic.profile());
        self.page_quality = Some(PageQuality { automatic, drawing: Default::default() });
    }

    /// The page's quality while it follows the device.
    pub fn page_quality(&mut self) -> Option<&mut PageQuality> {
        self.page_quality.as_mut()
    }

    /// The last change it made, once.
    pub fn take_quality_step(&mut self) -> Option<Step> {
        self.page_quality.as_mut()?.automatic.take_step()
    }

    /// One frame came `ms` after the one before it.
    pub(crate) fn observe_page(&mut self, ms: f32) {
        let recorded = self.quality_cpu_ms;
        // A held level is not the one these times would judge.
        let held = self.held_quality.is_some();
        let Some(page) = self.page_quality.as_mut() else { return };
        let Some(mut drawing) = page.drawing.lock().unwrap_or_else(PoisonError::into_inner).last().filter(|_| !held) else { return };
        // Recording the picture is drawing too: WebGL2 does it on this thread.
        // One picture can wait behind others or for a shader, but not take longer than its frame time after time.
        drawing.least = drawing.least.max(recorded).min(ms);
        drawing.most = drawing.most.max(recorded).min(ms.max(drawing.least));
        page.automatic.observe(ms, Some(drawing));
        self.preview_quality = Some(page.automatic.profile());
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

    /// One picture that waited seconds for a shader costs no level.
    #[test]
    fn a_single_late_picture_lowers_nothing() {
        let mut game = Game::new(None);
        game.follow_page_quality(false);
        play(&mut game, 1, 500.0, 6700.0);
        game.page_quality().unwrap().drawing = Default::default();
        play(&mut game, 200, 16.7, 6.0);
        assert_eq!(game.preview_quality.unwrap().level(), 21);
    }

    #[test]
    fn only_slow_drawing_lowers_a_page_and_a_choice_ends_it() {
        let mut game = Game::new(None);
        game.follow_page_quality(false);
        play(&mut game, 400, 90.0, 6.0);
        assert_eq!(game.preview_quality.unwrap().level(), 21);
        game.page_quality().unwrap().drawing = Default::default();
        play(&mut game, 40, 90.0, 80.0);
        assert!(game.preview_quality.unwrap().level() < 21);
        game.set_preview_quality(18);
        assert!(game.page_quality().is_none());
        assert_eq!(game.preview_quality.unwrap().level(), 18);
        roblox_editor_core::graphics_quality::set(None);
    }
}
