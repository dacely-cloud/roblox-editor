//! Lets the page that embeds the player read the running game and ask for one
//! act at a time, such as walking to a named thing. The script beside this file
//! runs as an ordinary client script and answers with the keys and clicks a
//! person would use; [`Pilot`] feeds those through the player's own input, so
//! the game's movement, camera and interface code stay in charge.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, TouchPhase};
use mlua::{Function, Lua};
use roblox_editor_engine::gui::asking;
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
            // Game scripts cannot see Roblox's own windows, so the script is told.
            let window = rt.world_mut().map_or_else(|| Some(String::new()), |world| world.doc.as_ref().map_or_else(|| Some(String::new()), asking));
            let answer = security::with_main_identity(&rt.lua, security::GAME, || {
                let control = script(&rt.lua)?;
                create_thread(&rt.lua, control)?.resume::<String>((call, value, window, GUARDED))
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

/// Told with every observation: [`Pilot::merge`] asks for a [`Barrier`] at each
/// input. Whoever embeds a player that does not say so must not send it acts.
const GUARDED: bool = true;

/// What stands in the way of an act's input in this frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Barrier {
    /// Roblox asks the person something: neither keys nor clicks go in.
    Question,
    /// The place lies under something of Roblox's: no press begins there.
    Cover,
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
    /// What the game has been given so far, without what is still queued.
    given_keys: BTreeSet<Key>,
    given_press: Option<Pos2>,
    refused: bool,
    seen: Option<Pos2>,
    drift: f32,
}

/// Outside of every window, where a held button is let go without pressing.
const AWAY: Pos2 = Pos2::new(-50.0, -50.0);

impl Pilot {
    /// Nothing is held, and nothing waits to be let go.
    pub fn idle(&self) -> bool {
        !self.active && self.queued.is_empty() && self.given_keys.is_empty() && self.given_press.is_none()
    }

    /// Holds what `json` names for the next frame and releases everything else.
    /// Returns false when the last one was refused, which ends the act.
    pub fn steer(&mut self, json: &str, touch: bool) -> Result<bool, String> {
        if std::mem::take(&mut self.refused) {
            return Ok(false);
        }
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
        Ok(true)
    }

    /// Lets go of everything. Safe to call at any time.
    pub fn release(&mut self, touch: bool) {
        for key in std::mem::take(&mut self.keys) {
            self.key(key, false);
        }
        self.lift(touch);
        self.active = false;
        self.refused = false;
    }

    /// Adds the held input to a frame. `barrier` tells what is in the way of a
    /// press at a point, or of anything without one, on the screen that the
    /// frame is drawn from. Returns true when the person took over in it.
    pub fn merge(&mut self, raw: &mut egui::RawInput, touch: bool, barrier: impl Fn(Option<Pos2>) -> Option<Barrier>) -> bool {
        let taken = self.active && raw.events.iter().any(|event| self.personal(event));
        let gives = self.queued.iter().any(|event| matches!(event, Event::Key { pressed: true, .. } | Event::Text(_) | Event::MouseWheel { .. }));
        let press = self.queued.iter().find_map(|event| match event {
            Event::PointerButton { pos, pressed: true, .. } => Some(*pos),
            _ => None,
        });
        let holds = gives || press.is_some() || self.given_press.is_some() || !self.given_keys.is_empty();
        if holds && barrier(press).is_some_and(|barrier| barrier == Barrier::Question || press.is_some()) {
            self.withdraw(touch);
            self.refused = self.active;
            self.active = false;
        } else if taken {
            if press.is_some() {
                self.withdraw(touch);
            }
            self.release(touch);
        }
        if self.active {
            // The game only listens with the focus, which stays with the page's controls.
            raw.focused = true;
            raw.events.retain(|event| !matches!(event, Event::WindowFocused(_) | Event::PointerMoved(_) | Event::PointerGone));
        }
        // A press and its release never share a frame, in which a window could open between them.
        let mut down = false;
        let release = self.queued.iter().position(|event| match event {
            Event::PointerButton { pressed: true, .. } => {
                down = true;
                false
            }
            Event::PointerButton { .. } => down,
            _ => false,
        });
        let now = release.unwrap_or(self.queued.len());
        let events: Vec<Event> = self.queued.drain(..now).collect();
        for event in &events {
            match event {
                Event::Key { key, pressed: true, .. } => {
                    self.given_keys.insert(*key);
                }
                Event::Key { key, .. } => {
                    self.given_keys.remove(key);
                }
                Event::PointerButton { pos, pressed, .. } => self.given_press = pressed.then_some(*pos),
                _ => {}
            }
        }
        // Releases come before what the person just pressed.
        raw.events.splice(0..0, events);
        taken
    }

    /// Takes back what the game has not seen yet and lets go of what it has,
    /// the button away from everything that it could press.
    fn withdraw(&mut self, touch: bool) {
        self.queued.clear();
        self.keys.clear();
        for key in self.given_keys.clone() {
            self.key(key, false);
        }
        self.button = false;
        if self.point.take().is_some() {
            if self.given_press.is_some() {
                self.queued.push(Event::PointerMoved(AWAY));
                if touch {
                    self.touch(AWAY, TouchPhase::Move);
                }
                self.press(AWAY, false, touch);
            }
            self.queued.push(Event::PointerGone);
        }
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

    fn free(_: Option<Pos2>) -> Option<Barrier> {
        None
    }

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
        assert!(!pilot.merge(&mut raw, false, free));
        assert!(raw.focused);
        assert_eq!(keys(&raw), [(Key::Space, true), (Key::W, true)]);
        let mut raw = egui::RawInput::default();
        pilot.steer(r#"{"keys":["W"]}"#, false).unwrap();
        pilot.merge(&mut raw, false, free);
        assert_eq!(keys(&raw), [(Key::Space, false)]);
        let mut raw = egui::RawInput::default();
        pilot.release(false);
        pilot.release(false);
        pilot.merge(&mut raw, false, free);
        assert_eq!(keys(&raw), [(Key::W, false)]);
    }

    #[test]
    fn the_persons_own_key_takes_over_in_the_same_frame() {
        let mut pilot = Pilot::default();
        pilot.steer(r#"{"keys":["W"]}"#, false).unwrap();
        pilot.merge(&mut egui::RawInput::default(), false, free);
        let mut raw = egui::RawInput { events: vec![pressed(Key::W)], ..Default::default() };
        assert!(pilot.merge(&mut raw, false, free));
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
                let mut frame = egui::RawInput::default();
                pilot.merge(&mut frame, touch, free);
                raw.events.extend(frame.events);
            }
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
        assert!(!pilot.merge(&mut moved(100.0), true, free));
        assert!(!pilot.merge(&mut moved(110.0), true, free));
        assert!(pilot.merge(&mut moved(200.0), true, free));
    }

    /// The presses and releases of a frame, with where they are.
    fn clicks(raw: &egui::RawInput) -> Vec<(bool, Pos2)> {
        raw.events
            .iter()
            .filter_map(|event| match event {
                Event::PointerButton { pressed, pos, .. } => Some((*pressed, *pos)),
                _ => None,
            })
            .collect()
    }

    const CLICK: &str = r#"{"point":[5,5],"button":true}"#;

    #[test]
    fn a_question_that_opens_before_the_click_arrives_stops_it() {
        for touch in [false, true] {
            let mut pilot = Pilot::default();
            let mut raw = egui::RawInput::default();
            pilot.steer(CLICK, touch).unwrap();
            pilot.merge(&mut raw, touch, |_| Some(Barrier::Question));
            assert!(clicks(&raw).is_empty());
            assert!(!raw.events.iter().any(|event| matches!(event, Event::Touch { .. })));
            assert!(!pilot.steer(CLICK, touch).unwrap(), "the act ends");
            let mut raw = egui::RawInput::default();
            assert!(pilot.steer(CLICK, touch).unwrap());
            pilot.merge(&mut raw, touch, free);
            assert_eq!(clicks(&raw), [(true, Pos2::new(5.0, 5.0))], "and the next one works again");
        }
    }

    #[test]
    fn a_question_lets_go_of_what_is_held_away_from_it() {
        let mut pilot = Pilot::default();
        pilot.steer(r#"{"keys":["W"],"point":[5,5],"button":true}"#, true).unwrap();
        pilot.merge(&mut egui::RawInput::default(), true, free);
        let mut raw = egui::RawInput::default();
        pilot.steer(r#"{"keys":["W"],"point":[5,5]}"#, true).unwrap();
        pilot.merge(&mut raw, true, |_| Some(Barrier::Question));
        assert_eq!(keys(&raw), [(Key::W, false)]);
        assert_eq!(clicks(&raw), [(false, AWAY)]);
        assert!(!raw.events.iter().any(|event| matches!(event, Event::Touch { phase: TouchPhase::Start, .. })));
        assert!(!raw.events.iter().any(|event| matches!(event, Event::Touch { pos, .. } if *pos != AWAY)));
    }

    #[test]
    fn the_person_can_press_while_a_question_holds_the_act_back() {
        let own = Event::PointerButton { pos: Pos2::new(9.0, 9.0), button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE };
        let mut pilot = Pilot::default();
        pilot.steer(CLICK, false).unwrap();
        let mut raw = egui::RawInput { events: vec![own], ..Default::default() };
        pilot.merge(&mut raw, false, |_| Some(Barrier::Question));
        assert_eq!(clicks(&raw), [(true, Pos2::new(9.0, 9.0))]);
    }

    #[test]
    fn a_cover_stops_a_press_but_not_a_walk() {
        let cover = |at: Option<Pos2>| at.map(|_| Barrier::Cover);
        let mut pilot = Pilot::default();
        let mut raw = egui::RawInput::default();
        pilot.steer(r#"{"keys":["W"]}"#, false).unwrap();
        pilot.merge(&mut raw, false, cover);
        assert_eq!(keys(&raw), [(Key::W, true)]);
        let mut raw = egui::RawInput::default();
        pilot.steer(CLICK, false).unwrap();
        pilot.merge(&mut raw, false, cover);
        assert!(clicks(&raw).is_empty());
    }

    #[test]
    fn a_press_and_its_release_take_two_frames() {
        let mut pilot = Pilot::default();
        pilot.steer(CLICK, false).unwrap();
        pilot.steer(r#"{"point":[5,5]}"#, false).unwrap();
        let (mut first, mut second) = (egui::RawInput::default(), egui::RawInput::default());
        pilot.merge(&mut first, false, free);
        pilot.merge(&mut second, false, |_| Some(Barrier::Question));
        assert_eq!(clicks(&first), [(true, Pos2::new(5.0, 5.0))]);
        assert_eq!(clicks(&second), [(false, AWAY)]);
    }
}
