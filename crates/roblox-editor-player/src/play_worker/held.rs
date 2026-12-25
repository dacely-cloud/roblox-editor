//! What the player holds down, as the inputs told the scripts. A viewport that
//! ends with its graphics device can no longer say that a finger was lifted, so
//! the scripts' side says it, or a character would walk on by itself.
use super::Input;
use crate::game::Game;
use crate::play::game::{FingerPhase, WorldFinger};
use crate::touch::{GestureState, TouchEvent};
use egui::Pos2;
use rbx_dom_weak::types::Ref;
use roblox_editor_engine::gui::{GuiArg, GuiEvent};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Held {
    fingers: BTreeMap<u32, (Pos2, bool)>,
    /// The gestures under way, each as its last event.
    gestures: Vec<(TouchEvent, bool)>,
    /// Fingers on the 3D world.
    world: BTreeMap<u32, WorldFinger>,
    /// Mouse buttons as UserInputService knows them, and as the world does.
    buttons: BTreeMap<u8, bool>,
    world_buttons: Vec<u8>,
    /// Events that end what GUI objects have begun.
    gui: Vec<(Ref, &'static str, Vec<GuiArg>)>,
    menu: bool,
}

/// The event that ends what `name` begins, with its arguments.
fn end_of(name: &str, args: &[GuiArg]) -> Option<(&'static str, Vec<GuiArg>)> {
    let end = match name {
        "InputBegan" => "InputEnded",
        "MouseButton1Down" => "MouseButton1Up",
        "MouseButton2Down" => "MouseButton2Up",
        "MouseEnter" => "MouseLeave",
        _ => return None,
    };
    let args = args.iter().map(|arg| match *arg {
        GuiArg::Input { button, x, y, .. } => GuiArg::Input { button, began: false, x, y },
        GuiArg::Touch { id, x, y, .. } => GuiArg::Touch { id, state: 2, x, y },
        ref other => other.clone(),
    });
    Some((end, args.collect()))
}

/// Whether both are of the same finger or mouse button.
fn same_input(a: &[GuiArg], b: &[GuiArg]) -> bool {
    match (a.first(), b.first()) {
        (Some(GuiArg::Input { button: a, .. }), Some(GuiArg::Input { button: b, .. })) => a == b,
        (Some(GuiArg::Touch { id: a, .. }), Some(GuiArg::Touch { id: b, .. })) => a == b,
        (Some(GuiArg::Input { .. } | GuiArg::Touch { .. }), Some(GuiArg::Input { .. } | GuiArg::Touch { .. })) => false,
        _ => true,
    }
}

/// A gesture's state, to read and to end it. None for one that has no duration.
fn state(event: &mut TouchEvent) -> Option<&mut GestureState> {
    match event {
        TouchEvent::LongPress { state, .. }
        | TouchEvent::Pan { state, .. }
        | TouchEvent::Pinch { state, .. }
        | TouchEvent::Rotate { state, .. } => Some(state),
        _ => None,
    }
}

impl Held {
    pub(super) fn note(&mut self, input: &Input) {
        for (event, processed) in &input.touch_input {
            match event {
                TouchEvent::Began { id, pos } | TouchEvent::Moved { id, pos, .. } => {
                    self.fingers.insert(*id, (*pos, *processed));
                }
                TouchEvent::Ended { id, .. } => {
                    self.fingers.remove(id);
                }
                gesture => {
                    let mut gesture = gesture.clone();
                    let Some(now) = state(&mut gesture) else { continue };
                    let ended = matches!(now, GestureState::End);
                    let kind = std::mem::discriminant(&gesture);
                    self.gestures.retain(|(known, _)| std::mem::discriminant(known) != kind);
                    if !ended {
                        self.gestures.push((gesture, *processed));
                    }
                }
            }
        }
        for finger in &input.events.fingers {
            if finger.phase == FingerPhase::Ended {
                self.world.remove(&finger.id);
            } else {
                self.world.insert(finger.id, *finger);
            }
        }
        for &(button, down, processed) in &input.mouse_buttons {
            if down {
                self.buttons.insert(button, processed);
            } else {
                self.buttons.remove(&button);
            }
        }
        for &(button, down) in &input.events.buttons {
            self.world_buttons.retain(|held| *held != button);
            if down {
                self.world_buttons.push(button);
            }
        }
        for event in &input.gui_events {
            let GuiEvent::Fire(r, name, args) = event else { continue };
            if let Some((end, args)) = end_of(name, args) {
                self.forget(*r, end, &args);
                self.gui.push((*r, end, args));
            } else {
                self.forget(*r, name, args);
            }
        }
        self.menu = input.menu.is_open();
    }

    fn forget(&mut self, r: Ref, end: &str, args: &[GuiArg]) {
        self.gui.retain(|(of, name, held)| *of != r || *name != end || !same_input(held, args));
    }

    /// Lifts it all. The scripts hear of it in their next step.
    pub(super) fn let_go(self, game: &mut Game) {
        game.phys.clear();
        let Some(session) = game.play.as_mut() else { return };
        let play = &mut session.game;
        for (mut gesture, processed) in self.gestures {
            if let Some(state) = state(&mut gesture) {
                *state = GestureState::End;
            }
            play.touch_input.push((gesture, processed));
        }
        play.touch_input.extend(self.fingers.into_iter().map(|(id, (pos, processed))| (TouchEvent::Ended { id, pos }, processed)));
        play.input.fingers.extend(self.world.into_values().map(|finger| WorldFinger { phase: FingerPhase::Ended, ..finger }));
        play.uis_mouse.extend(self.buttons.into_iter().map(|(button, processed)| (button, false, processed)));
        play.input.buttons.extend(self.world_buttons.into_iter().map(|button| (button, false)));
        play.gui_events.extend(self.gui.into_iter().map(|(r, name, args)| GuiEvent::Fire(r, name, args)));
        if self.menu {
            play.menu_open = false;
            play.menu_events.push(false);
        }
    }
}
