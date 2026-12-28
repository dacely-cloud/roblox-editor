//! The key positions that are down, from egui's `Event::Key.physical_key`:
//! what Studio's movement keys and Roblox's KeyCodes mean, whichever layout
//! the keyboard uses (WASD moves from the keys labelled ZQSD on AZERTY).

use std::collections::BTreeSet;

/// The physical key positions held this frame.
#[derive(Clone, Default, PartialEq, Eq)]
#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub struct PhysicalKeys {
    down: BTreeSet<egui::Key>,
    /// What went down in the input read last, in its order, until the drawn frame
    /// reports it (`Game::game_keys`). A step in between hears it from here.
    unreported: Vec<egui::Key>,
    /// Counts the inputs read.
    read: u64,
}

impl PhysicalKeys {
    /// Folds this frame's raw input in (from the frame's input hook, before
    /// egui reads the events).
    pub fn ingest(&mut self, raw: &egui::RawInput) {
        self.ingest_events(&raw.events);
    }

    /// Folds raw egui events in (used by secondary OS client windows whose
    /// events arrive inside `show_viewport_immediate`).
    pub fn ingest_events(&mut self, events: &[egui::Event]) {
        self.unreported.clear();
        self.read += 1;
        for e in events {
            match e {
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    ..
                } => {
                    // No physical position (injected input): the logical key
                    // stands in, the way the self-test drives the editor.
                    let k = physical_key.unwrap_or(*key);
                    if *pressed {
                        self.down.insert(k);
                        if !repeat {
                            self.unreported.push(k);
                        }
                    } else {
                        self.down.remove(&k);
                    }
                }
                // A key released out of focus never sees its key-up.
                egui::Event::WindowFocused(false) => self.down.clear(),
                _ => {}
            }
        }
    }

    /// The presses of the input read last are in the frame's own list now.
    pub(crate) fn reported(&mut self) {
        self.unreported.clear();
    }

    pub(crate) fn unreported(&self) -> &[egui::Key] {
        &self.unreported
    }

    pub(crate) fn read(&self) -> u64 {
        self.read
    }

    /// Clears all held keys (e.g. when a secondary OS window loses focus).
    pub fn clear(&mut self) {
        self.down.clear();
        self.unreported.clear();
    }

    /// Play has the keyboard: Tab is the game's (the player list toggle),
    /// not egui's focus traversal. Unhandled, egui moves focus to the next
    /// editor widget on Tab, then wants the keyboard, and every game key
    /// (movement included) is blocked. The event keeps its physical position
    /// (Tab, what the game reads) under a logical key nothing binds.
    pub fn keep_tab_for_game(raw: &mut egui::RawInput) {
        for e in &mut raw.events {
            if let egui::Event::Key { key, physical_key, .. } = e {
                if *key == egui::Key::Tab {
                    *physical_key = Some(physical_key.unwrap_or(egui::Key::Tab));
                    *key = egui::Key::F35;
                }
            }
        }
    }

    /// Whether the key position is down.
    pub fn down(&self, k: egui::Key) -> bool {
        self.down.contains(&k)
    }

    /// Studio's local flight axes, before diagonal normalization.
    pub fn fly_direction(&self) -> glam::Vec3 {
        use egui::Key;
        let axis = |positive, negative| (self.down(positive) as i8 - self.down(negative) as i8) as f32;
        glam::Vec3::new(axis(Key::D, Key::A), axis(Key::E, Key::Q), axis(Key::W, Key::S))
    }

    pub fn iter(&self) -> impl Iterator<Item = egui::Key> + '_ {
        self.down.iter().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(k: egui::Key, physical: bool, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key: k,
            physical_key: physical.then_some(k),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn tracks_presses_and_releases() {
        let mut keys = PhysicalKeys::default();
        keys.ingest(&egui::RawInput {
            events: vec![ev(egui::Key::W, true, true), ev(egui::Key::A, true, true)],
            ..Default::default()
        });
        assert!(keys.down(egui::Key::W) && keys.down(egui::Key::A) && !keys.down(egui::Key::S));
        keys.ingest(&egui::RawInput {
            events: vec![ev(egui::Key::A, true, false)],
            ..Default::default()
        });
        assert!(keys.down(egui::Key::W) && !keys.down(egui::Key::A));
        // A repeat keeps the key down.
        keys.ingest(&egui::RawInput {
            events: vec![ev(egui::Key::W, true, true)],
            ..Default::default()
        });
        assert!(keys.down(egui::Key::W));
    }

    #[test]
    fn injected_input_falls_back_to_the_logical_key() {
        let mut keys = PhysicalKeys::default();
        keys.ingest(&egui::RawInput {
            events: vec![ev(egui::Key::E, false, true)],
            ..Default::default()
        });
        assert!(keys.down(egui::Key::E));
    }

    #[test]
    fn tab_kept_for_the_game_is_no_focus_key() {
        let mut raw = egui::RawInput {
            events: vec![ev(egui::Key::Tab, false, true)],
            ..Default::default()
        };
        PhysicalKeys::keep_tab_for_game(&mut raw);
        let mut keys = PhysicalKeys::default();
        keys.ingest(&raw);
        assert!(keys.down(egui::Key::Tab));
        assert!(matches!(raw.events[0], egui::Event::Key { key: egui::Key::F35, .. }));
    }

    #[test]
    fn losing_focus_releases_everything() {
        let mut keys = PhysicalKeys::default();
        keys.ingest(&egui::RawInput {
            events: vec![ev(egui::Key::Q, true, true)],
            ..Default::default()
        });
        keys.ingest(&egui::RawInput {
            events: vec![egui::Event::WindowFocused(false)],
            ..Default::default()
        });
        assert!(!keys.down(egui::Key::Q));
    }
}
