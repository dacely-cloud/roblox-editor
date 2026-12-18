//! Local developer Output for the native Nexa player. Script text stays in the
//! window, separate from the desktop pipe for asset requests and receipts.
use egui::{Color32, RichText, Ui};
use roblox_editor_core::log::Level;
use roblox_editor_engine::theme;
use roblox_editor_player::game::Game;
use std::collections::VecDeque;
use std::fmt::Write;

// Match Chat's retained Output history and the web player's per-message cap.
const ROWS: usize = 1000;
const CHARS: usize = 2000;

struct Row {
    level: Level,
    text: String,
}

#[derive(Default)]
pub(super) struct Output {
    open: bool,
    rows: VecDeque<Row>,
    warnings: usize,
    errors: usize,
    dropped: usize,
    generation: u64,
}

impl Output {
    fn clear(&mut self) {
        self.rows.clear();
        self.warnings = 0;
        self.errors = 0;
        self.dropped = 0;
        self.generation = self.generation.wrapping_add(1);
    }

    // Native Preview is the only consumer of this Game's log. Move new records
    // once, including when the panel is closed, and reuse the producer's buffer.
    pub(super) fn collect(&mut self, game: &mut Game) {
        if std::mem::take(&mut game.log_cleared) {
            self.clear();
        }
        self.dropped = self
            .dropped
            .saturating_add(std::mem::take(&mut game.log_drained));
        if game.log.is_empty() {
            return;
        }
        // Consume the newest records first so a burst of multiline prints only
        // formats rows that will survive this frame.
        let mut batch = VecDeque::new();
        for line in game.log.drain(..).rev() {
            let level = match line.level {
                Level::Error => {
                    self.errors = self.errors.saturating_add(1);
                    "Error"
                }
                Level::Warn => {
                    self.warnings = self.warnings.saturating_add(1);
                    "Warning"
                }
                Level::Info => "Info",
                Level::System => "System",
            };
            let end = line.text.char_indices().nth(CHARS).map(|(i, _)| i);
            let text = &line.text[..end.unwrap_or(line.text.len())];
            let mut parts = text.rsplit('\n').peekable();
            let mut last = true;
            while let Some(part) = parts.next() {
                if batch.len() == ROWS {
                    self.dropped = self.dropped.saturating_add(1 + parts.count());
                    break;
                }
                let part = part.trim_end_matches('\r');
                let mut text = if parts.peek().is_none() {
                    format!("{}  {level}  {part}", line.at)
                } else {
                    part.to_owned()
                };
                if last && end.is_some() {
                    text.push('…');
                }
                last = false;
                batch.push_front(Row {
                    level: line.level,
                    text,
                });
            }
        }
        let discard = (self.rows.len() + batch.len()).saturating_sub(ROWS);
        self.rows.drain(..discard);
        self.dropped = self.dropped.saturating_add(discard);
        self.rows.append(&mut batch);
    }

    fn copy(&self) -> String {
        let mut text = String::new();
        for row in &self.rows {
            let _ = writeln!(text, "{}", row.text);
        }
        text
    }

    pub(super) fn shortcut(&mut self, ctx: &egui::Context) {
        let pressed = ctx.input_mut(|input| {
            let pressed = input.events.iter().any(|event| matches!(
                event, egui::Event::Key { key: egui::Key::F9, pressed: true, repeat: false, modifiers, .. }
                    if modifiers.is_none()
            ));
            if pressed {
                input.consume_key(egui::Modifiers::NONE, egui::Key::F9);
            }
            pressed
        });
        if pressed {
            self.open = !self.open;
        }
    }

    pub(super) fn button(&mut self, ui: &mut Ui) {
        let text = if self.errors > 0 {
            RichText::new(format!("Output ({})", self.errors)).color(theme::error())
        } else if self.warnings > 0 {
            RichText::new(format!("Output ({})", self.warnings)).color(theme::warn())
        } else {
            RichText::new("Output")
        };
        if ui
            .add(egui::Button::new(text).selected(self.open))
            .on_hover_text("Show or hide Output (F9)")
            .clicked()
        {
            self.open = !self.open;
        }
    }

    pub(super) fn panel(&mut self, ui: &mut Ui) {
        if !self.open {
            return;
        }
        let height = ui.available_height();
        egui::Panel::bottom("nexa-output")
            .resizable(true)
            .size_range(80.0..=(height * 0.6).max(80.0))
            .default_size(height / 3.0)
            .show(ui, |ui| {
                // Preserve the user-selected height when Clear removes the scroll area.
                ui.set_min_height(ui.available_height());
                ui.horizontal(|ui| {
                    ui.strong("Output");
                    if self.errors > 0 {
                        ui.colored_label(theme::error(), format!("Errors {}", self.errors));
                    }
                    if self.warnings > 0 {
                        ui.colored_label(theme::warn(), format!("Warnings {}", self.warnings));
                    }
                    if self.dropped > 0 {
                        ui.weak(format!("{} earlier", self.dropped));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            self.open = false;
                        }
                        let has_rows = !self.rows.is_empty();
                        if ui
                            .add_enabled(has_rows, egui::Button::new("Clear"))
                            .clicked()
                        {
                            self.clear();
                        }
                        if ui
                            .add_enabled(has_rows, egui::Button::new("Copy"))
                            .clicked()
                        {
                            ui.ctx().copy_text(self.copy());
                        }
                    });
                });
                ui.separator();
                if self.rows.is_empty() {
                    ui.weak("Prints, warnings and script errors appear here during Play.");
                    return;
                }
                let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
                egui::ScrollArea::vertical()
                    .id_salt(("nexa-output-lines", self.generation))
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_height, self.rows.len(), |ui, range| {
                        for row in self.rows.range(range) {
                            let color: Color32 = match row.level {
                                Level::Error => theme::error(),
                                Level::Warn => theme::warn(),
                                Level::System => theme::text_dim(),
                                Level::Info => theme::text(),
                            };
                            let text = RichText::new(&row.text).monospace().color(color);
                            ui.add(egui::Label::new(text).truncate().selectable(true));
                        }
                    });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roblox_editor_core::log::LogLine;

    fn record(level: Level, text: &str) -> LogLine {
        LogLine {
            at: "12:00".into(),
            level,
            text: text.into(),
        }
    }

    #[test]
    fn collect_once_preserves_multiline_stacks_and_resets_on_restart() {
        let mut game = Game::new(None);
        game.log = vec![
            record(Level::Warn, "round"),
            record(Level::Error, "bad gate\r\nStack Begin\nRound:5"),
        ];
        let mut output = Output::default();
        output.collect(&mut game);
        output.collect(&mut game);
        assert_eq!((output.errors, output.warnings), (1, 1));
        assert_eq!(
            output.copy(),
            "12:00  Warning  round\n12:00  Error  bad gate\nStack Begin\nRound:5\n"
        );
        game.log_cleared = true;
        game.log.push(record(Level::Info, "new game"));
        output.collect(&mut game);
        assert_eq!(output.copy(), "12:00  Info  new game\n");
        assert_eq!((output.errors, output.warnings), (0, 0));
        assert!(!game.log_cleared && game.log.is_empty());
    }

    #[test]
    fn retain_newest_rows_even_during_bursts_and_limit_by_unicode_character() {
        let mut game = Game::new(None);
        game.log = vec![record(Level::Warn, "before")];
        let mut output = Output::default();
        output.collect(&mut game);
        game.log_drained = 3;
        game.log.push(record(Level::Error, &"x\n".repeat(ROWS)));
        game.log.push(record(Level::Info, &"🪐".repeat(CHARS + 2)));
        output.collect(&mut game);
        assert_eq!(output.rows.len(), ROWS);
        assert_eq!(output.dropped, 6);
        assert_eq!(output.errors, 1);
        assert_eq!(
            output.rows.back().unwrap().text,
            format!("12:00  Info  {}…", "🪐".repeat(CHARS))
        );
        output.clear();
        assert_eq!(output.copy(), "");
        assert_eq!((output.dropped, output.errors, output.warnings), (0, 0, 0));
    }
}
