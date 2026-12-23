//! A controller in the player's own menu (game_menu.rs): Start opens and
//! closes it, and while it is open the pad moves in it and the game hears
//! nothing but the releases of what it already heard go down. A window in which
//! Roblox asks something takes the pad in the same way (gui_asking.rs).
use glam::Vec3;
use roblox_editor_engine::gui::{share, CoreRequest};

use crate::gamepad::Input;

/// A stick counts as pushed past this, and as let go under half of it.
const PUSH: f32 = 0.55;

/// Who has the pad instead of the game.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taker {
    Menu,
    Question,
}

#[derive(Default)]
pub(crate) struct PadMenu {
    was_taken: bool,
    /// What the game heard go down and not yet up: (slot, key).
    held: Vec<(usize, &'static str)>,
    /// Which way the left stick was pushed.
    stick: (i8, i8),
}

impl PadMenu {
    /// Takes the inputs that are not the game's out of this frame's, and gives
    /// back those that answer a question.
    pub(crate) fn route(&mut self, inputs: &mut Vec<Input>, taker: Option<Taker>) -> Vec<Input> {
        let mut answers = Vec::new();
        let mut asked = Vec::new();
        let mut heard = Vec::with_capacity(inputs.len());
        if taker.is_some() && !self.was_taken {
            heard.extend(self.held.drain(..).map(|(slot, key)| Input {
                slot,
                key,
                state: if key.starts_with("Thumbstick") { "Change" } else { "End" },
                position: Vec3::ZERO,
                delta: glam::Vec2::ZERO,
            }));
        }
        self.was_taken = taker.is_some();
        for input in inputs.drain(..) {
            if input.key == "ButtonStart" {
                if input.state == "Begin" {
                    asked.push(CoreRequest::MenuPad);
                }
                continue;
            }
            match taker {
                Some(Taker::Menu) => {
                    asked.extend(self.ask(&input));
                    continue;
                }
                Some(Taker::Question) => {
                    answers.push(input);
                    continue;
                }
                None => {}
            }
            let id = (input.slot, input.key);
            let at = self.held.iter().position(|h| *h == id);
            // (a stick has no Begin: it is held while it is off its centre)
            let down = match input.state {
                "Begin" => true,
                "End" => false,
                _ if input.key.starts_with("Thumbstick") => input.position != Vec3::ZERO,
                _ => at.is_some(),
            };
            match (at, down) {
                (None, true) => self.held.push(id),
                (Some(at), false) => {
                    self.held.swap_remove(at);
                }
                // Went down in the menu: its release is not the game's either.
                (None, false) => continue,
                (Some(_), true) => {}
            }
            heard.push(input);
        }
        *inputs = heard;
        if !asked.is_empty() {
            share().core_requests.extend(asked);
        }
        answers
    }

    fn ask(&mut self, input: &Input) -> Option<CoreRequest> {
        if input.key == "Thumbstick1" {
            let way = |v: f32, was: i8| {
                let past = if was == 0 { PUSH } else { PUSH / 2.0 };
                if v.abs() > past { v.signum() as i8 } else { 0 }
            };
            let was = self.stick;
            self.stick = (way(input.position.x, was.0), way(-input.position.y, was.1));
            let (x, y) = self.stick;
            return if y != 0 && y != was.1 {
                Some(CoreRequest::MenuMove(0, y))
            } else if x != 0 && x != was.0 {
                Some(CoreRequest::MenuMove(x, 0))
            } else {
                None
            };
        }
        if input.state != "Begin" {
            return None;
        }
        Some(match input.key {
            "DPadUp" => CoreRequest::MenuMove(0, -1),
            "DPadDown" => CoreRequest::MenuMove(0, 1),
            "DPadLeft" => CoreRequest::MenuMove(-1, 0),
            "DPadRight" => CoreRequest::MenuMove(1, 0),
            "ButtonA" => CoreRequest::MenuPress,
            "ButtonB" => CoreRequest::MenuPad,
            "ButtonL1" => CoreRequest::MenuTab(-1),
            "ButtonR1" => CoreRequest::MenuTab(1),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(key: &'static str, state: &'static str) -> Input {
        Input { slot: 0, key, state, position: Vec3::ZERO, delta: glam::Vec2::ZERO }
    }

    #[test]
    fn the_open_menu_takes_the_pad_and_the_game_gets_its_releases() {
        let mut pad = PadMenu::default();
        let mut step = |inputs: &[(&'static str, &'static str)], open: bool| {
            let mut inputs: Vec<Input> = inputs.iter().map(|(k, s)| input(k, s)).collect();
            pad.route(&mut inputs, open.then_some(Taker::Menu));
            let heard: Vec<_> = inputs.iter().map(|i| (i.key, i.state)).collect();
            (heard, std::mem::take(&mut share().core_requests))
        };
        share().core_requests.clear();
        assert_eq!(step(&[("ButtonA", "Begin")], false), (vec![("ButtonA", "Begin")], vec![]));
        assert_eq!(step(&[("ButtonStart", "Begin")], false), (vec![], vec![CoreRequest::MenuPad]));
        assert_eq!(step(&[], true), (vec![("ButtonA", "End")], vec![]));
        assert_eq!(
            step(&[("ButtonA", "End"), ("DPadDown", "Begin"), ("ButtonX", "Begin")], true),
            (vec![], vec![CoreRequest::MenuMove(0, 1)])
        );
        assert_eq!(step(&[("ButtonX", "End"), ("ButtonY", "Begin")], false), (vec![("ButtonY", "Begin")], vec![]));
    }

    #[test]
    fn a_question_takes_the_pad_and_the_game_gets_its_releases() {
        let mut pad = PadMenu::default();
        let mut step = |inputs: &[(&'static str, &'static str)], taker: Option<Taker>| {
            let mut inputs: Vec<Input> = inputs.iter().map(|(k, s)| input(k, s)).collect();
            let answers = pad.route(&mut inputs, taker);
            let keys = |all: &[Input]| all.iter().map(|i| (i.key, i.state)).collect::<Vec<_>>();
            (keys(&inputs), keys(&answers))
        };
        assert_eq!(step(&[("ButtonA", "Begin")], None), (vec![("ButtonA", "Begin")], vec![]));
        assert_eq!(step(&[], Some(Taker::Question)), (vec![("ButtonA", "End")], vec![]));
        assert_eq!(step(&[("ButtonB", "Begin")], Some(Taker::Question)), (vec![], vec![("ButtonB", "Begin")]));
        assert_eq!(step(&[("ButtonB", "End")], None), (vec![], vec![]));
    }
}
