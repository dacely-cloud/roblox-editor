//! Performance Stats: with UserGameSettings.PerformanceStatsVisible on
//! (Ctrl+Shift+F7 or the Settings page), the frame rate and frame times
//! along the top right of the screen, where Roblox draws its stats bar.
//! Roblox's own bar (CoreScripts Modules/Stats) comes with its CoreScripts;
//! this is the native HUD's readout, frame rate first, with the mean and the
//! worst time between frames so a hitch shows next to the average.

use std::collections::VecDeque;

use super::*;

/// A pill like the top bar's Unibar (players_chat_ui.luau: 44 tall, 12
/// down, fully rounded, (18, 18, 21) at 0.08 transparency) holding 64-wide
/// columns inside 10 px of padding.
const PILL_TOP: f32 = 12.0;
const PILL_H: f32 = 44.0;
const PILL_BG: Color32 = Color32::from_rgba_unmultiplied_const(18, 18, 21, 235);
const COLUMN_W: f32 = 64.0;
const PAD: f32 = 10.0;
/// Space kept at the bar's right end for the HealthBar (players_hud.luau:
/// 128 wide, 12 from the edge) and the 12 px gap before it.
const RIGHT_KEEP: f32 = 12.0 + 128.0 + 12.0;

/// What the readout shows, from the frames presented in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PerfSummary {
    /// Frames per second.
    pub(crate) fps: f64,
    /// Mean time between frames, in milliseconds.
    pub(crate) mean_ms: f64,
    /// Longest time between two frames, in milliseconds.
    pub(crate) worst_ms: f64,
}

/// Frame times while the readout is on.
#[derive(Default)]
pub(crate) struct PerfStats {
    /// egui time of the last frame drawn with the readout.
    last: Option<f64>,
    /// (egui time, seconds since the frame before) of each frame within
    /// `PERF_STATS_WINDOW_S`.
    frames: VecDeque<(f64, f64)>,
    /// The numbers on screen and the egui time they were worked out.
    shown: Option<(PerfSummary, f64)>,
}

impl PerfStats {
    fn sample(&mut self, now: f64, drawing: bool) -> Option<PerfSummary> {
        if drawing { self.frame(now) } else { self.shown.map(|(summary, _)| summary) }
    }

    /// Notes a frame drawn at egui time `now`; returns the numbers to show,
    /// worked out again every `PERF_STATS_REFRESH_S`.
    pub(crate) fn frame(&mut self, now: f64) -> Option<PerfSummary> {
        if let Some(last) = self.last.replace(now) {
            if now > last {
                self.frames.push_back((now, now - last));
            }
        }
        while self.frames.front().is_some_and(|&(t, _)| t <= now - mech::PERF_STATS_WINDOW_S) {
            self.frames.pop_front();
        }
        if self.shown.is_none_or(|(_, at)| now - at >= mech::PERF_STATS_REFRESH_S) {
            if let Some(summary) = self.summary() {
                self.shown = Some((summary, now));
            }
        }
        self.shown.map(|(summary, _)| summary)
    }

    fn summary(&self) -> Option<PerfSummary> {
        let n = self.frames.len();
        if n == 0 {
            return None;
        }
        let (total, worst) = self.frames.iter().fold((0.0, 0.0f64), |(sum, worst), &(_, dt)| (sum + dt, worst.max(dt)));
        Some(PerfSummary { fps: n as f64 / total, mean_ms: total * 1000.0 / n as f64, worst_ms: worst * 1000.0 })
    }
}

fn milliseconds(ms: f64) -> String {
    if ms < 100.0 { format!("{ms:.1} ms") } else { format!("{ms:.0} ms") }
}

impl Game {
    /// The Performance Stats readout while PerformanceStatsVisible is on:
    /// FPS, Frame (mean) and Worst in a pill in the top bar, left of the
    /// health bar, or under the bar at the left when the view is too narrow
    /// for it beside the bar's buttons. It only paints, so input reaches the
    /// game's GUI beneath.
    pub(crate) fn performance_stats(&mut self, ui: &egui::Ui, rect: Rect, drawing: bool) {
        let on = self.client_settings().is_some_and(|s| s.stats);
        let safe = if self.device.is_none() { self.native_safe_rect(rect) } else { rect };
        let ctx = ui.ctx().clone();
        let now = ctx.input(|i| i.time);
        let Some(s) = self.play.as_mut() else { return };
        if !on {
            s.game.menu.perf = PerfStats::default();
            return;
        }
        let summary = s.game.menu.perf.sample(now, drawing);
        let dash = || "–".to_owned();
        let cells = [
            ("FPS", summary.map_or_else(dash, |s| format!("{:.0}", s.fps))),
            ("Frame", summary.map_or_else(dash, |s| milliseconds(s.mean_ms))),
            ("Worst", summary.map_or_else(dash, |s| milliseconds(s.worst_ms))),
        ];
        let width = 2.0 * PAD + cells.len() as f32 * COLUMN_W;
        let beside = safe.max.x - RIGHT_KEEP - width;
        let pill = if beside >= safe.min.x + mech::gui_topbar_left(true) + PAD {
            Rect::from_min_size(Pos2::new(beside, safe.min.y + PILL_TOP), Vec2::new(width, PILL_H))
        } else {
            let top = safe.min.y + mech::GUI_TOP_INSET + PAD;
            Rect::from_min_size(Pos2::new(safe.min.x + PILL_TOP, top), Vec2::new(width, PILL_H))
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(pill, CornerRadius::same((PILL_H / 2.0) as u8), PILL_BG);
        let title_f = font(&ctx, 16.0 * NOMINAL, Weight::Medium);
        let value_f = font(&ctx, 20.0 * NOMINAL, Weight::Bold);
        for (i, (title, value)) in cells.iter().enumerate() {
            let x = pill.min.x + PAD + (i as f32 + 0.5) * COLUMN_W;
            painter.text(
                Pos2::new(x, pill.min.y + 14.0),
                egui::Align2::CENTER_CENTER,
                *title,
                title_f.clone(),
                white(SECONDARY_A),
            );
            painter.text(Pos2::new(x, pill.min.y + 30.0), egui::Align2::CENTER_CENTER, value, value_f.clone(), Color32::WHITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_ui_repaints_do_not_inflate_the_rate() {
        let mut stats = PerfStats::default();
        stats.sample(0.0, true);
        for step in 1..=60 {
            let now = f64::from(step) / 60.0;
            stats.sample(now, step % 2 == 0);
        }
        let s = stats.sample(1.01, false).unwrap();
        assert!((s.fps - 30.0).abs() < 1e-5);
    }

    #[test]
    fn frame_rate_and_frame_times_over_the_last_second() {
        let mut stats = PerfStats::default();
        assert_eq!(stats.frame(10.0), None, "one frame has no interval yet");
        let mut t = 10.0;
        for _ in 0..50 {
            t += 1.0 / 60.0;
            stats.frame(t);
        }
        t += 0.1;
        stats.frame(t);
        let s = stats.summary().expect("summary");
        assert!((s.worst_ms - 100.0).abs() < 1e-6, "{s:?}");
        assert!((s.fps - 51.0 / (50.0 / 60.0 + 0.1)).abs() < 1e-6, "{s:?}");
        assert!((s.mean_ms * s.fps - 1000.0).abs() < 1e-6, "{s:?}");
        // Steady frames for longer than the window: the hitch has left it.
        for _ in 0..90 {
            t += 1.0 / 60.0;
            stats.frame(t);
        }
        let s = stats.summary().expect("summary");
        assert!((s.fps - 60.0).abs() < 1e-3 && (s.worst_ms - 1000.0 / 60.0).abs() < 1e-3, "{s:?}");
    }

    #[test]
    fn the_numbers_on_screen_hold_until_the_refresh() {
        let mut stats = PerfStats::default();
        stats.frame(0.0);
        let first = stats.frame(0.02).expect("summary");
        assert_eq!(stats.frame(0.1), Some(first), "held until PERF_STATS_REFRESH_S");
        assert_ne!(stats.frame(0.1 + mech::PERF_STATS_REFRESH_S), Some(first));
    }
}
