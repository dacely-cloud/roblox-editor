//! Map host controllers to stable Roblox gamepad slots during Play.

#[cfg(not(any(target_os = "ios", target_os = "android")))]
use gilrs::{
    ff::{BaseEffect, BaseEffectType, Effect, EffectBuilder},
    Axis, Button, Gamepad, GamepadId, Gilrs,
};
use glam::{Vec2, Vec3};
use roblox_editor_engine::runtime::{domains::gui_input::Haptics, ext::GamepadDevice};

#[cfg(not(any(target_os = "ios", target_os = "android")))]
const BUTTONS: [(Button, &str); 16] = [
    (Button::South, "ButtonA"),
    (Button::East, "ButtonB"),
    (Button::West, "ButtonX"),
    (Button::North, "ButtonY"),
    (Button::LeftTrigger, "ButtonL1"),
    (Button::LeftTrigger2, "ButtonL2"),
    (Button::RightTrigger, "ButtonR1"),
    (Button::RightTrigger2, "ButtonR2"),
    (Button::LeftThumb, "ButtonL3"),
    (Button::RightThumb, "ButtonR3"),
    (Button::Start, "ButtonStart"),
    (Button::Select, "ButtonSelect"),
    (Button::DPadUp, "DPadUp"),
    (Button::DPadDown, "DPadDown"),
    (Button::DPadLeft, "DPadLeft"),
    (Button::DPadRight, "DPadRight"),
];
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const STICKS: [(&str, Axis, Axis); 2] = [
    ("Thumbstick1", Axis::LeftStickX, Axis::LeftStickY),
    ("Thumbstick2", Axis::RightStickX, Axis::RightStickY),
];

#[cfg(not(any(target_os = "ios", target_os = "android")))]
/// Controllers with analog triggers pull these from 0 to 1.
const TRIGGERS: [(Button, &str); 2] = [(Button::LeftTrigger2, "ButtonL2"), (Button::RightTrigger2, "ButtonR2")];
/// The pull at which a trigger begins (its InputBegan), and the rest below
/// it reads 0: the browser's value (`wasm_stubs::gamepad`), an estimate.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
const TRIGGER_DEADZONE: f32 = 0.05;

#[cfg(not(any(target_os = "ios", target_os = "android")))]
struct Slot {
    id: GamepadId,
    state: State,
    keys: Vec<&'static str>,
    /// What its motors play now; dropped, they stop.
    rumble: Option<Effect>,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Default)]
pub struct Gamepads {
    host: Option<Gilrs>,
    slots: [Option<Slot>; 8],
    /// The slot a simulated device's own pad holds (Device Simulator):
    /// never handed to a host pad. Its GamepadConnected / Disconnected are
    /// fired by `fire_device_changes`, in Studio's order.
    reserved: Option<usize>,
    /// A host pad moved out of Gamepad1 for the simulated pad: (from, to),
    /// reported by the next poll as a disconnect and a connect.
    moved: Option<(usize, usize)>,
    /// Gamepad1 is connected, without a controller.
    #[cfg(test)]
    pub plugged: bool,
    #[cfg(test)]
    told: bool,
}

#[cfg(any(target_os = "ios", target_os = "android"))]
#[derive(Default)]
pub struct Gamepads {
    reserved: Option<usize>,
}

#[cfg(any(target_os = "ios", target_os = "android"))]
impl Gamepads {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reserve(&mut self, on: bool) -> Option<usize> {
        self.reserved = on.then_some(0);
        self.reserved
    }

    pub fn poll(&mut self, _active: bool) -> Frame {
        let mut frame = Frame::default();
        if let Some(slot) = self.reserved {
            frame.connected = 1 << slot;
            frame.devices[slot] = Some(GamepadDevice::standard());
        }
        frame
    }

    pub fn vibrate(&mut self, _motors: &[Haptics]) {}
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Clone, Copy, Default)]
struct State {
    buttons: u32,
    sticks: [Vec2; 2],
    triggers: [f32; 2],
}

pub struct Input {
    pub slot: usize,
    pub key: &'static str,
    pub state: &'static str,
    /// InputObject.Position: a stick's (x, y, 0); a button's Z is 1 while
    /// it is down on the virtual controller (measured), 0 from host pads; a
    /// trigger's Z is how far it is pulled.
    pub position: Vec3,
    pub delta: Vec2,
}

#[derive(Default)]
pub struct Frame {
    pub connected: u8,
    pub devices: [Option<GamepadDevice>; 8],
    pub added: u8,
    pub removed: u8,
    /// A host pad left this slot for the simulated pad: its
    /// GamepadDisconnected comes before the simulated pad's GamepadConnected.
    pub vacated: u8,
    pub inputs: Vec<Input>,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl Gamepads {
    pub fn new() -> Self {
        // (unit tests read no host pads: each Gilrs starts a hotplug thread
        // that outlives it, one per test session — 374 seen in one run)
        let host = if cfg!(test) || std::env::var_os("ROBLOX_EDITOR_NO_HOST_GAMEPADS").is_some() {
            None
        } else {
            Gilrs::new().ok()
        };
        Self {
            host,
            ..Self::default()
        }
    }

    /// Holds (or frees) Gamepad1 for a simulated pad (a device's own, or
    /// the virtual controller): Studio's emulated pad is Gamepad1, and
    /// Roblox's PlayerModule moves the character from Gamepad1 only. A host
    /// pad already there moves to the first free slot (estimate: Studio
    /// not measured with a real pad plugged in). Returns the held slot.
    pub fn reserve(&mut self, on: bool) -> Option<usize> {
        if !on {
            self.reserved = None;
        } else if self.reserved.is_none() {
            if let Some(to) = vacate_first(&mut self.slots) {
                self.moved = Some((0, to));
            }
            self.reserved = self.slots[0].is_none().then_some(0);
        }
        self.reserved
    }

    pub fn poll(&mut self, active: bool) -> Frame {
        let mut frame = Frame::default();
        if let Some((from, to)) = self.moved.take() {
            frame.vacated |= 1 << from;
            frame.added |= 1 << to;
        }
        let reserved = self.reserved;
        if let Some(host) = &mut self.host {
            // Resample after each event so a press and release in one frame both
            // reach scripts. The first sample also handles focus and startup.
            Self::sample(host, &mut self.slots, reserved, active, &mut frame);
            while host.next_event().is_some() {
                Self::sample(host, &mut self.slots, reserved, active, &mut frame);
            }
        }
        #[cfg(test)]
        if self.plugged && !self.told {
            self.told = true;
            frame.added |= 1;
        }
        frame.connected = self.connected();
        frame.devices = std::array::from_fn(|i| {
            self.slots[i]
                .as_ref()
                .map(|s| s.state.device(&s.keys))
                .or_else(|| (frame.connected & (1 << i) != 0).then(GamepadDevice::standard))
        });
        frame
    }

    /// Turns the motors to their new levels, until the next. (gilrs has no
    /// trigger motors, and a computer none of its own.)
    pub fn vibrate(&mut self, motors: &[Haptics]) {
        let Some(host) = &mut self.host else { return };
        for m in motors {
            let Some(slot) = usize::from(m.pad).checked_sub(1).and_then(|i| self.slots[i].as_mut()) else { continue };
            slot.rumble = None;
            if (m.large <= 0.0 && m.small <= 0.0) || !host.gamepad(slot.id).is_ff_supported() {
                continue;
            }
            let magnitude = |level: f32| (level * f32::from(u16::MAX)) as u16;
            let [strong, weak] = [
                BaseEffectType::Strong { magnitude: magnitude(m.large) },
                BaseEffectType::Weak { magnitude: magnitude(m.small) },
            ]
            .map(|kind| BaseEffect { kind, ..Default::default() });
            slot.rumble = EffectBuilder::new()
                .add_effect(strong)
                .add_effect(weak)
                .gamepads(&[slot.id])
                .finish(host)
                .ok()
                .filter(|effect| effect.play().is_ok());
        }
    }

    fn connected(&self) -> u8 {
        let connected = self.slots.iter().enumerate().fold(0, |mask, (slot, entry)| {
            mask | (u8::from(entry.is_some() || self.reserved == Some(slot)) << slot)
        });
        #[cfg(test)]
        let connected = connected | u8::from(self.plugged);
        connected
    }

    fn sample(
        host: &Gilrs,
        slots: &mut [Option<Slot>; 8],
        reserved: Option<usize>,
        active: bool,
        frame: &mut Frame,
    ) {
        for (slot, entry) in slots.iter_mut().enumerate() {
            if let Some(Slot { id, state, .. }) = entry {
                let pad = host.gamepad(*id);
                let next = if active && pad.is_connected() {
                    State::read(pad)
                } else {
                    State::default()
                };
                state.update(next, slot, &mut frame.inputs);
                if !pad.is_connected() {
                    *entry = None;
                    frame.removed |= 1 << slot;
                }
            }
        }
        for (id, pad) in host.gamepads() {
            if slots.iter().flatten().any(|s| s.id == id) {
                continue;
            }
            let Some(slot) = free_slot(slots, reserved) else {
                break;
            };
            let mut state = State::default();
            if active {
                state.update(State::read(pad), slot, &mut frame.inputs);
            }
            slots[slot] = Some(Slot {
                id,
                state,
                keys: supported_keys(pad),
                rumble: None,
            });
            frame.added |= 1 << slot;
        }
    }
}

/// The KeyCodes a controller has, from gilrs's mapping for it, in Studio's
/// order (`STANDARD_GAMEPAD_KEYS`): a button is there when gilrs maps some
/// element of the device to it (`button_code`), a thumbstick once for each
/// of its mapped axes (X, then Y). A d-pad reported as a hat (two axes) is
/// there too, since gilrs's default filters turn the hat into the four
/// DPad buttons.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn supported_keys(pad: Gamepad<'_>) -> Vec<&'static str> {
    let hat = |axis| pad.axis_code(axis).is_some();
    let mut stick_axes = [0usize; 2];
    roblox_editor_engine::runtime::ext::STANDARD_GAMEPAD_KEYS
        .iter()
        .copied()
        .filter(|key| {
            if let Some(i) = STICKS.iter().position(|(k, _, _)| k == key) {
                let (_, x, y) = STICKS[i];
                let axis = if stick_axes[i] == 0 { x } else { y };
                stick_axes[i] += 1;
                return pad.axis_code(axis).is_some();
            }
            BUTTONS.iter().any(|(button, k)| {
                k == key
                    && (pad.button_code(*button).is_some()
                        || match button {
                            Button::DPadUp | Button::DPadDown => hat(Axis::DPadY),
                            Button::DPadLeft | Button::DPadRight => hat(Axis::DPadX),
                            _ => false,
                        })
            })
        })
        .collect()
}

/// Moves whatever holds Gamepad1 to the first free slot; returns where it
/// went (None: Gamepad1 was free, or all eight are full).
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn vacate_first<T>(slots: &mut [Option<T>; 8]) -> Option<usize> {
    slots[0].as_ref()?;
    let to = slots.iter().skip(1).position(Option::is_none)? + 1;
    slots[to] = slots[0].take();
    Some(to)
}

/// The first slot a newly plugged-in host pad takes: never the simulated pad's.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn free_slot<T>(slots: &[Option<T>; 8], reserved: Option<usize>) -> Option<usize> {
    slots.iter().enumerate().position(|(i, s)| s.is_none() && reserved != Some(i))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl State {
    /// The engine's view of a pad with `keys` in this state.
    fn device(&self, keys: &[&'static str]) -> GamepadDevice {
        let held = BUTTONS
            .into_iter()
            .enumerate()
            .filter(|(index, _)| self.buttons & (1 << index) != 0)
            .map(|(_, (_, key))| key)
            .filter(|key| keys.contains(key))
            .collect();
        let axes = STICKS
            .into_iter()
            .zip(self.sticks)
            .filter(|((key, _, _), _)| keys.contains(key))
            .map(|((key, _, _), v)| (key, [v.x, v.y]))
            .chain(TRIGGERS.into_iter().zip(self.triggers).map(|((_, key), pull)| (key, [pull, 0.0])).filter(|(key, _)| keys.contains(key)))
            .collect();
        GamepadDevice {
            keys: keys.to_vec(),
            held,
            axes,
        }
    }

    fn read(pad: Gamepad<'_>) -> Self {
        let mut result = Self::default();
        for (index, (button, _)) in BUTTONS.into_iter().enumerate() {
            let down = match TRIGGERS.iter().position(|(b, _)| *b == button) {
                Some(i) => {
                    let value = pad.button_data(button).map_or(0.0, |d| d.value());
                    result.triggers[i] = trigger_pull(value, pad.is_pressed(button));
                    result.triggers[i] > 0.0
                }
                None => pad.is_pressed(button),
            };
            result.buttons |= u32::from(down) << index;
        }
        result.sticks = STICKS.map(|(_, x, y)| Vec2::new(pad.value(x), pad.value(y)));
        result
    }

    fn update(&mut self, next: Self, slot: usize, inputs: &mut Vec<Input>) {
        for (index, (_, key)) in BUTTONS.into_iter().enumerate() {
            let bit = 1 << index;
            let trigger = TRIGGERS.iter().position(|(_, k)| *k == key);
            let position = trigger.map_or(Vec3::ZERO, |i| Vec3::Z * next.triggers[i]);
            // (the pull before the press or release it makes, as in the browser)
            if trigger.is_some_and(|i| self.triggers[i] != next.triggers[i]) {
                inputs.push(Input { slot, key, state: "Change", position, delta: Vec2::ZERO });
            }
            if (self.buttons ^ next.buttons) & bit != 0 {
                let pressed = next.buttons & bit != 0;
                inputs.push(Input {
                    slot,
                    key,
                    state: if pressed { "Begin" } else { "End" },
                    position,
                    delta: Vec2::ZERO,
                });
            }
        }
        for (index, (key, _, _)) in STICKS.into_iter().enumerate() {
            let position = next.sticks[index];
            let delta = position - self.sticks[index];
            if delta != Vec2::ZERO {
                inputs.push(Input {
                    slot,
                    key,
                    state: "Change",
                    position: position.extend(0.0),
                    delta,
                });
            }
        }
        *self = next;
    }
}

/// A trigger's pull past the dead zone, 0..1; a digital one is all or nothing.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn trigger_pull(value: f32, pressed: bool) -> f32 {
    let value = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    if value > TRIGGER_DEADZONE {
        (value - TRIGGER_DEADZONE) / (1.0 - TRIGGER_DEADZONE)
    } else {
        f32::from(u8::from(pressed))
    }
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
    use super::*;

    #[test]
    fn the_virtual_slot_is_gamepad1_and_counts_as_connected() {
        let mut pads = Gamepads::default();
        assert_eq!(pads.reserve(true), Some(0));
        let f = pads.poll(true);
        assert_eq!((f.connected, f.added, f.removed), (0b1, 0, 0));
        assert_eq!(pads.reserve(true), Some(0)); // held, not moved
        assert_eq!(pads.reserve(false), None);
        assert_eq!(pads.poll(true).connected, 0);
    }

    #[test]
    fn a_host_pad_in_gamepad1_moves_up_for_the_virtual_pad() {
        let mut slots: [Option<u32>; 8] = [Some(7), Some(8), None, None, None, None, None, None];
        assert_eq!(vacate_first(&mut slots), Some(2));
        assert_eq!(slots[..3], [None, Some(8), Some(7)]);
        assert_eq!(vacate_first(&mut slots), None); // (already free)
    }

    #[test]
    fn gamepad_device_follows_supported_keys() {
        let state = State {
            // ButtonA (bit 0) and ButtonY (bit 3) held.
            buttons: 0b1001,
            sticks: [Vec2::new(0.5, 0.0), Vec2::new(0.25, 0.25)],
            triggers: [0.0; 2],
        };
        let device = state.device(&["ButtonA", "ButtonB", "Thumbstick1"]);
        assert_eq!(device.keys, vec!["ButtonA", "ButtonB", "Thumbstick1"]);
        assert_eq!(device.held, vec!["ButtonA"]);
        assert_eq!(device.axes, vec![("Thumbstick1", [0.5, 0.0])]);
    }

    #[test]
    fn a_host_pad_skips_the_virtual_slot() {
        let mut pads = Gamepads::default();
        pads.reserve(true);
        assert_eq!(free_slot(&pads.slots, pads.reserved), Some(1)); // Gamepad2
        pads.reserve(false);
        assert_eq!(free_slot(&pads.slots, pads.reserved), Some(0));
    }

    #[test]
    fn a_trigger_reports_its_pull_and_one_press() {
        assert_eq!((trigger_pull(0.04, false), trigger_pull(0.0, true), trigger_pull(1.0, true)), (0.0, 1.0, 1.0));
        let mut state = State::default();
        let mut step = |pull: f32| {
            let mut inputs = Vec::new();
            let next = State { buttons: u32::from(pull > 0.0) << 5, triggers: [pull, 0.0], ..State::default() };
            state.update(next, 0, &mut inputs);
            inputs.iter().map(|i| (i.key, i.state, i.position.z)).collect::<Vec<_>>()
        };
        assert_eq!(step(0.3), [("ButtonL2", "Change", 0.3), ("ButtonL2", "Begin", 0.3)]);
        assert_eq!(step(0.8), [("ButtonL2", "Change", 0.8)]);
        assert_eq!(step(0.8), []);
        assert_eq!(step(0.0), [("ButtonL2", "Change", 0.0), ("ButtonL2", "End", 0.0)]);
    }
}
