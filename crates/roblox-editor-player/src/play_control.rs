//! Lets the page that embeds the player read the running game and ask for one
//! act at a time, such as walking to a named thing. The script beside this file
//! runs as an ordinary client script and answers with the keys and clicks a
//! person would use; [`Pilot`] feeds those through the player's own input, so
//! the game's movement, camera and interface code stay in charge.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, TouchPhase};
use mlua::{Function, Lua};
use roblox_editor_engine::runtime::{describe_error, domains::assets_cloud::scene::create_thread, security, Side};
use serde::Deserialize;

use crate::game::Game;

const SCRIPT: &str = include_str!("play_control.luau");
const REGISTRY: &str = "roblox_editor_play_control";
/// How far the person's own pointer may drift, in points, before it takes over.
const DRIFT: f32 = 40.0;
/// The finger the pilot touches with. Browsers count theirs up from zero.
const FINGER: u64 = u64::MAX - 7;

/// Numbers each client, so a name given out in one playtest never means
/// something else in the next.
static CLIENTS: AtomicU32 = AtomicU32::new(1);


fn script(lua: &Lua) -> mlua::Result<Function> {
    if let Ok(known) = lua.named_registry_value::<Function>(REGISTRY) {
        return Ok(known);
    }
    let env = roblox_editor_engine::globals_parity::new_env(lua, None)?;
    let chunk = lua.load(SCRIPT).set_name("=control").set_environment(env).into_function()?;
    let prefix = format!("r{}", CLIENTS.fetch_add(1, Ordering::Relaxed));
    let control = create_thread(lua, chunk)?.resume::<Function>(prefix)?;
    lua.set_named_registry_value(REGISTRY, control.clone())?;
    Ok(control)
}

impl Game {
    /// Calls `observe`, `begin`, `step` or `cancel` on the client with JSON and
    /// returns the JSON it answers.
    pub fn play_control(&mut self, call: &str, value: &str) -> Result<String, String> {
        if !self.is_playing() {
            return Err("The game is not running.".into());
        }
        self.with_play_side(Side::Client, |rt, _, _| {
            let answer = security::with_main_identity(&rt.lua, security::GAME, || {
                let control = script(&rt.lua)?;
                create_thread(&rt.lua, control)?.resume::<String>((call, value))
            });
            rt.dispatch();
            answer.map_err(|error| describe_error(&error))
        })
        .unwrap_or_else(|| Err("This playtest has no player.".into()))
    }
}

/// The input to hold for one frame.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Hold {
    keys: Vec<String>,
    /// Where the pointer is, in points of the player's window.
    point: Option<[f32; 2]>,
    button: bool,
    wheel: f32,
    text: String,
}

/// Holds keys and the pointer for an act, and lets go the moment the person
/// uses their own.
#[derive(Default)]
pub struct Pilot {
    active: bool,
    keys: BTreeSet<Key>,
    point: Option<Pos2>,
    button: bool,
    queued: Vec<Event>,
    seen: Option<Pos2>,
    drift: f32,
}

impl Pilot {
    /// Holds what `json` names for the next frame and releases everything else.
    pub fn steer(&mut self, json: &str, touch: bool) -> Result<(), String> {
        let hold: Hold = serde_json::from_str(json).map_err(|error| error.to_string())?;
        if !self.active {
            self.active = true;
            self.seen = None;
            self.drift = 0.0;
        }
        let keys: BTreeSet<Key> = hold.keys.iter().filter_map(|name| Key::from_name(name)).collect();
        let released: Vec<Key> = self.keys.difference(&keys).copied().collect();
        let pressed: Vec<Key> = keys.difference(&self.keys).copied().collect();
        for key in released {
            self.key(key, false);
        }
        for key in pressed {
            self.key(key, true);
        }
        self.keys = keys;
        match hold.point.map(|[x, y]| Pos2::new(x, y)) {
            Some(at) => {
                // A finger reports itself and stands in for the mouse, as in the page's own input.
                if self.point != Some(at) {
                    self.queued.push(Event::PointerMoved(at));
                    if touch && self.button && hold.button {
                        self.touch(at, TouchPhase::Move);
                    }
                }
                if self.button != hold.button {
                    self.press(at, hold.button, touch);
                }
                self.point = Some(at);
            }
            None => self.lift(touch),
        }
        if hold.wheel != 0.0 {
            self.queued.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, hold.wheel),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            });
        }
        if !hold.text.is_empty() {
            self.queued.push(Event::Text(hold.text));
        }
        Ok(())
    }

    /// Lets go of everything. Safe to call at any time.
    pub fn release(&mut self, touch: bool) {
        for key in std::mem::take(&mut self.keys) {
            self.key(key, false);
        }
        self.lift(touch);
        self.active = false;
    }

    /// Adds the held input to a frame. Returns true when the person took over in it.
    pub fn merge(&mut self, raw: &mut egui::RawInput, touch: bool) -> bool {
        let taken = self.active && raw.events.iter().any(|event| self.personal(event));
        if taken {
            self.release(touch);
        }
        if self.active {
            // The game only listens with the focus, which stays with the page's controls.
            raw.focused = true;
            raw.events.retain(|event| !matches!(event, Event::WindowFocused(_) | Event::PointerMoved(_) | Event::PointerGone));
        }
        // Releases come before what the person just pressed.
        raw.events.splice(0..0, self.queued.drain(..));
        taken
    }

    pub fn active(&self) -> bool {
        self.active
    }

    fn personal(&mut self, event: &Event) -> bool {
        match event {
            Event::Key { pressed, repeat, .. } => *pressed && !repeat,
            Event::PointerButton { pressed, .. } => *pressed,
            Event::Touch { phase, .. } => *phase == TouchPhase::Start,
            Event::MouseWheel { .. } | Event::Zoom(_) | Event::Text(_) | Event::Paste(_) => true,
            Event::MouseMoved(by) => {
                self.drift += by.length();
                self.drift > DRIFT
            }
            Event::PointerMoved(at) => {
                self.drift += self.seen.map_or(0.0, |seen| seen.distance(*at));
                self.seen = Some(*at);
                self.drift > DRIFT
            }
            _ => false,
        }
    }

    fn key(&mut self, key: Key, pressed: bool) {
        self.queued.push(Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
    }

    fn press(&mut self, at: Pos2, pressed: bool, touch: bool) {
        self.button = pressed;
        self.queued.push(Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        if touch {
            self.touch(at, if pressed { TouchPhase::Start } else { TouchPhase::End });
        }
    }

    fn touch(&mut self, pos: Pos2, phase: TouchPhase) {
        self.queued.push(Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(FINGER),
            phase,
            pos,
            force: None,
        });
    }

    fn lift(&mut self, touch: bool) {
        if let Some(at) = self.point.take() {
            if self.button {
                self.press(at, false, touch);
            }
            self.queued.push(Event::PointerGone);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(key: Key) -> Event {
        Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: Modifiers::NONE }
    }

    fn keys(raw: &egui::RawInput) -> Vec<(Key, bool)> {
        raw.events
            .iter()
            .filter_map(|event| match event {
                Event::Key { key, pressed, .. } => Some((*key, *pressed)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn holds_keys_until_the_act_changes_them() {
        let mut pilot = Pilot::default();
        let mut raw = egui::RawInput { focused: false, ..Default::default() };
        pilot.steer(r#"{"keys":["W","Space"]}"#, false).unwrap();
        assert!(!pilot.merge(&mut raw, false));
        assert!(raw.focused);
        assert_eq!(keys(&raw), [(Key::Space, true), (Key::W, true)]);
        let mut raw = egui::RawInput::default();
        pilot.steer(r#"{"keys":["W"]}"#, false).unwrap();
        pilot.merge(&mut raw, false);
        assert_eq!(keys(&raw), [(Key::Space, false)]);
        let mut raw = egui::RawInput::default();
        pilot.release(false);
        pilot.release(false);
        pilot.merge(&mut raw, false);
        assert_eq!(keys(&raw), [(Key::W, false)]);
    }

    #[test]
    fn the_persons_own_key_takes_over_in_the_same_frame() {
        let mut pilot = Pilot::default();
        pilot.steer(r#"{"keys":["W"]}"#, false).unwrap();
        pilot.merge(&mut egui::RawInput::default(), false);
        let mut raw = egui::RawInput { events: vec![pressed(Key::W)], ..Default::default() };
        assert!(pilot.merge(&mut raw, false));
        assert!(!pilot.active());
        assert_eq!(keys(&raw), [(Key::W, false), (Key::W, true)]);
    }

    #[test]
    fn a_held_finger_drags() {
        let phases = |touch: bool| {
            let mut pilot = Pilot::default();
            let mut raw = egui::RawInput::default();
            for hold in [r#"{"point":[5,50],"button":true}"#, r#"{"point":[5,20],"button":true}"#, r#"{"point":[5,20]}"#] {
                pilot.steer(hold, touch).unwrap();
            }
            pilot.merge(&mut raw, touch);
            raw.events
                .iter()
                .filter_map(|event| match event {
                    Event::Touch { phase, pos, .. } => Some((*phase, pos.y)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(phases(true), [(TouchPhase::Start, 50.0), (TouchPhase::Move, 20.0), (TouchPhase::End, 20.0)]);
        assert!(phases(false).is_empty());
    }

    #[test]
    fn a_resting_mouse_does_not_take_over_but_a_moving_one_does() {
        let mut pilot = Pilot::default();
        pilot.steer(r#"{"point":[5,5],"button":true}"#, true).unwrap();
        let moved = |x| egui::RawInput { events: vec![Event::PointerMoved(Pos2::new(x, 0.0))], ..Default::default() };
        assert!(!pilot.merge(&mut moved(100.0), true));
        assert!(!pilot.merge(&mut moved(110.0), true));
        assert!(pilot.merge(&mut moved(200.0), true));
    }
}
