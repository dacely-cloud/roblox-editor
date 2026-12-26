//! Which moving parts the soft light follows, and how soon.
use rbx_dom_weak::types::Ref;
use roblox_editor_core::{math::Xform, mech};

/// Where each part stood when the light was last worked out from it.
#[derive(Default)]
pub struct Stood(rustc_hash::FxHashMap<Ref, Xform>);

impl Stood {
    pub fn all_of(&mut self, parts: impl Iterator<Item = (Ref, Xform)>) {
        self.0.clear();
        self.0.extend(parts);
    }

    pub fn has(&self, part: Ref) -> bool {
        self.0.contains_key(&part)
    }

    /// The part went further than voxels of `voxel` studs hide, by its farthest corner.
    /// One not among them came in from outside.
    pub fn left(&self, part: Ref, now: &Xform, size: glam::Vec3, voxel: f32) -> bool {
        let Some(then) = self.0.get(&part) else { return true };
        let turned = (now.rot.x_axis - then.rot.x_axis).length() * size.x
            + (now.rot.y_axis - then.rot.y_axis).length() * size.y
            + (now.rot.z_axis - then.rot.z_axis).length() * size.z;
        (now.pos - then.pos).length() + turned * 0.5 > voxel * mech::LIGHT_HIDES
    }
}

/// Seconds the light rests after an update before the next change is worked out: as
/// long as leaves the frames their share of the thread that draws (`here`, seconds the
/// update took on it) and of the others (`apart`).
pub fn rest(here: f32, apart: f32) -> f32 {
    (here / mech::LIGHTGRID_DUTY).max(apart / mech::LIGHT_DUTY_APART)
}

#[test]
fn a_part_is_followed_once_the_voxels_show_it() {
    let part = Ref::new();
    let at = |x: f32, turn: f32| Xform { pos: glam::Vec3::new(x, 0.0, 0.0), rot: glam::Mat3::from_rotation_y(turn) };
    let mut stood = Stood::default();
    let door = glam::Vec3::new(8.0, 10.0, 0.5);
    assert!(stood.left(part, &at(0.0, 0.0), door, 4.0));
    stood.all_of([(part, at(0.0, 0.0))].into_iter());
    assert!(!stood.left(part, &at(0.1, 0.0), door, 4.0));
    assert!(stood.left(part, &at(1.0, 0.0), door, 4.0));
    assert!(stood.left(part, &at(0.0, 0.3), door, 4.0));
}
