//! roblox-editor: what the queue has already set in the GL context.
//!
//! The command encoder writes out all vertex attributes for every draw whose
//! first instance differs, and all bindings for every pass. In a browser each
//! of these calls is checked and queued again; thousands a picture say what
//! already holds. The queue leaves those out.

use super::VertexAttribKind;

const ATTRIBUTES: usize = 32;
const UNITS: usize = 32;
/// Textures whose levels are remembered; more start the list again.
const TEXTURES: usize = 1024;

/// A vertex attribute's array, as `vertexAttribPointer` was given it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pointer {
    pub buffer: glow::Buffer,
    pub kind: VertexAttribKind,
    pub count: i32,
    pub format: u32,
    pub stride: i32,
    pub offset: i32,
}

#[derive(Clone, Copy, Debug, Default)]
struct Attribute {
    enabled: Option<bool>,
    pointer: Option<Pointer>,
    divisor: Option<u32>,
}

/// Every field is None, or absent, where the context's value isn't known.
#[derive(Debug, Default)]
pub(super) struct SetState {
    attributes: [Attribute; ATTRIBUTES],
    array_buffer: Option<glow::Buffer>,
    capabilities: arrayvec::ArrayVec<(u32, bool), 16>,
    samplers: [Option<Option<glow::Sampler>>; UNITS],
    active_unit: Option<u32>,
    units: [Option<(u32, glow::Texture)>; UNITS],
    levels: hashbrown::HashMap<glow::Texture, (u32, u32)>,
}

/// Puts `value` into `slot`; whether it was another, or unknown.
fn replace<T: PartialEq>(slot: Option<&mut Option<T>>, value: T) -> bool {
    match slot {
        Some(slot) if slot.as_ref() == Some(&value) => false,
        Some(slot) => {
            *slot = Some(value);
            true
        }
        None => true,
    }
}

impl SetState {
    /// The context may have been used by others.
    pub fn forget(&mut self) {
        self.levels.clear();
        *self = Self {
            levels: core::mem::take(&mut self.levels),
            ..Self::default()
        };
    }

    /// A command bound buffers or textures for itself.
    pub fn forget_bindings(&mut self) {
        self.array_buffer = None;
        self.active_unit = None;
        self.units = Default::default();
    }

    /// Whether attribute `location` has to be switched.
    pub fn attribute_enabled(&mut self, location: u32, on: bool) -> bool {
        replace(self.attributes.get_mut(location as usize).map(|a| &mut a.enabled), on)
    }

    /// Whether attribute `location` needs this array.
    pub fn attribute_pointer(&mut self, location: u32, pointer: Pointer) -> bool {
        replace(self.attributes.get_mut(location as usize).map(|a| &mut a.pointer), pointer)
    }

    pub fn attribute_divisor(&mut self, location: u32, divisor: u32) -> bool {
        replace(self.attributes.get_mut(location as usize).map(|a| &mut a.divisor), divisor)
    }

    /// Whether `buffer` has to be bound as the array buffer.
    pub fn array_buffer(&mut self, buffer: glow::Buffer) -> bool {
        replace(Some(&mut self.array_buffer), buffer)
    }

    pub fn capability(&mut self, capability: u32, on: bool) -> bool {
        if let Some(known) = self.capabilities.iter_mut().find(|c| c.0 == capability) {
            return core::mem::replace(&mut known.1, on) != on;
        }
        // (one that finds no room is set every time)
        let _ = self.capabilities.try_push((capability, on));
        true
    }

    /// `capability` was switched for one draw buffer only.
    pub fn forget_capability(&mut self, capability: u32) {
        self.capabilities.retain(|c| c.0 != capability);
    }

    pub fn sampler(&mut self, unit: u32, sampler: Option<glow::Sampler>) -> bool {
        replace(self.samplers.get_mut(unit as usize), sampler)
    }

    /// Whether `unit` has to be made the active one.
    pub fn active_unit(&mut self, unit: u32) -> bool {
        replace(Some(&mut self.active_unit), unit)
    }

    /// Whether `unit` already holds `texture`.
    pub fn holds(&self, unit: u32, target: u32, texture: glow::Texture) -> bool {
        self.units.get(unit as usize).copied().flatten() == Some((target, texture))
    }

    /// `texture` was bound to `unit`.
    pub fn bound(&mut self, unit: u32, target: u32, texture: glow::Texture) {
        if let Some(slot) = self.units.get_mut(unit as usize) {
            *slot = Some((target, texture));
        }
    }

    /// Whether `texture` needs these first and last levels, for each.
    pub fn levels(&mut self, texture: glow::Texture, first: u32, last: u32) -> (bool, bool) {
        if self.levels.len() >= TEXTURES {
            self.levels.clear();
        }
        match self.levels.insert(texture, (first, last)) {
            Some(was) => (was.0 != first, was.1 != last),
            None => (true, true),
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn name(n: u32) -> core::num::NonZeroU32 {
        core::num::NonZeroU32::new(n).unwrap()
    }

    fn pointer(buffer: u32) -> Pointer {
        Pointer {
            buffer: glow::NativeBuffer(name(buffer)),
            kind: VertexAttribKind::Float,
            count: 3,
            format: glow::FLOAT,
            stride: 12,
            offset: 0,
        }
    }

    /// Sets one of everything, and says for each whether the context needs it.
    fn needs(set: &mut SetState) -> [bool; 9] {
        let texture = glow::NativeTexture(name(7));
        let holds = set.holds(3, glow::TEXTURE_2D, texture);
        set.bound(3, glow::TEXTURE_2D, texture);
        let (first, last) = set.levels(texture, 0, 4);
        [
            set.attribute_enabled(1, true),
            set.attribute_pointer(1, pointer(5)),
            set.attribute_divisor(1, 1),
            set.array_buffer(glow::NativeBuffer(name(5))),
            set.capability(glow::BLEND, true),
            set.sampler(3, Some(glow::NativeSampler(name(9)))),
            set.active_unit(3),
            !holds,
            first && last,
        ]
    }

    #[test]
    fn a_new_or_forgotten_record_knows_nothing() {
        let mut set = SetState::default();
        assert_eq!(needs(&mut set), [true; 9]);
        assert_eq!(needs(&mut set), [false; 9]);
        // Each submit starts so: objects deleted since, names used again and
        // whatever others did with the context are set anew.
        set.forget();
        assert_eq!(needs(&mut set), [true; 9]);
    }

    #[test]
    fn a_command_that_binds_for_itself_costs_the_bindings_only() {
        let mut set = SetState::default();
        needs(&mut set);
        set.forget_bindings();
        // (array buffer, active unit and the unit's texture)
        assert_eq!(needs(&mut set), [false, false, false, true, false, false, true, true, false]);
    }

    #[test]
    fn each_value_is_compared_whole() {
        let mut set = SetState::default();
        needs(&mut set);
        assert!(set.attribute_pointer(1, pointer(6)));
        assert!(set.attribute_pointer(1, Pointer { offset: 4, ..pointer(6) }));
        assert!(set.attribute_pointer(1, Pointer { kind: VertexAttribKind::Integer, ..pointer(6) }));
        assert!(set.attribute_pointer(2, pointer(5)));
        assert!(set.sampler(3, None) && !set.sampler(3, None));
        let texture = glow::NativeTexture(name(7));
        assert!(!set.holds(3, glow::TEXTURE_CUBE_MAP, texture) && !set.holds(4, glow::TEXTURE_2D, texture));
        assert_eq!(set.levels(texture, 0, 2), (false, true));
        set.forget_capability(glow::BLEND);
        assert!(set.capability(glow::BLEND, true));
    }

    #[test]
    fn what_has_no_room_is_set_every_time() {
        let mut set = SetState::default();
        for _ in 0..2 {
            assert!(set.attribute_enabled(ATTRIBUTES as u32, true));
            assert!(set.sampler(UNITS as u32, None));
        }
        for capability in 0..16 {
            set.capability(capability, true);
        }
        assert!(set.capability(99, true) && set.capability(99, true));
    }
}
