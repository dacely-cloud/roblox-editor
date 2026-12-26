//! How many texels of a surface's pictures (`surface_work`) the picture being drawn can
//! show. The player requests detail according to the view that needs it,
//! so what fills the memory is what is seen: a place whose hundred pictures of 4096x4096
//! take 8 GB unpacked shows a few hundred MB of them at once. A surface that a near view
//! shows at 4096 is made at 4096.
use roblox_editor_core::math::Xform;
use rbx_dom_weak::types::Ref;
use glam::Vec3;
use rustc_hash::FxHashMap;

/// No surface is made smaller: shadows cut by its alpha, reflections and the light
/// probes look at it from elsewhere, and none of them shows more of it (an estimate).
const LEAST: u32 = 256;
/// More than any picture has.
const ALL: f32 = 16384.0;

/// The camera of the picture being drawn.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Eye {
    pos: Vec3,
    forward: Vec3,
    /// Pixels across what is one stud wide one stud ahead.
    pixels: f32,
    /// The angle from the middle of the picture to its corners.
    corner: f32,
}

impl Eye {
    /// The camera of a picture of `size` pixels; None for one without perspective.
    pub(crate) fn new(cam: &roblox_editor_render::camera::Camera, size: [f32; 2]) -> Option<Self> {
        let up = (cam.fov_deg.to_radians() * 0.5).tan();
        if cam.ortho.is_some() || !(up > 0.0 && size[0] >= 1.0 && size[1] >= 1.0) {
            return None;
        }
        let corner = up.hypot(up * size[0] / size[1]).atan();
        Some(Self { pos: cam.pos, forward: cam.forward(), pixels: size[1] * 0.5 / up, corner })
    }

    /// The side that a picture on `shown` needs for every pixel to have a texel of its own.
    fn side(&self, shown: &Shown, at: &Xform) -> u32 {
        let to = at.pos + at.rot * shown.offset - self.pos;
        let nearest = (at.rot.transpose() * to).abs() - shown.half;
        let nearest = nearest.max(Vec3::ZERO).length().max(roblox_editor_core::mech::NEAR);
        let (away, radius) = (to.length(), shown.half.length());
        // (the angles from the middle of the picture to the nearest and the farthest of it)
        let farthest = if away <= radius {
            self.corner
        } else {
            let (middle, around) = (to.angle_between(self.forward), (radius / away).asin());
            if middle - around > self.corner {
                return LEAST;
            }
            (middle + around).min(self.corner)
        };
        // Off the middle a picture stretches what it shows, radially by 1 / cos².
        let texels = self.pixels / (nearest * farthest.cos().powi(2)) * shown.reach;
        if texels.is_finite() && texels < ALL { (texels.ceil() as u32).next_power_of_two().max(LEAST) } else { u32::MAX }
    }
}

/// A surface on a part, as far as it matters how large it looks.
#[derive(Clone, Copy)]
pub(crate) struct Shown {
    /// Half the size of what is drawn, and its middle from the part's.
    pub half: Vec3,
    pub offset: Vec3,
    /// The studs that the whole width of the picture covers where it is stretched most.
    pub reach: f32,
}

impl Shown {
    /// Something of which no more is known: its pictures are kept whole.
    pub(crate) const WHOLE: Self = Self { half: Vec3::ZERO, offset: Vec3::ZERO, reach: f32::INFINITY };
}

/// The surfaces that parts are drawn with (`DrawCache`).
#[derive(Default)]
pub(crate) struct Needs {
    parts: FxHashMap<Ref, Vec<(String, Shown)>>,
    checked: Option<Eye>,
}

impl Needs {
    /// `part` is resolved again, or gone.
    pub(crate) fn forget(&mut self, part: Ref) {
        if self.parts.remove(&part).is_some() {
            self.checked = None;
        }
    }

    /// `part`, at `at`, is drawn with the surface `key`: the side that takes.
    pub(crate) fn show(&mut self, eye: Option<&Eye>, part: Ref, at: &Xform, key: &str, shown: Shown) -> u32 {
        self.checked = None;
        self.parts.entry(part).or_default().push((key.to_string(), shown));
        eye.map_or(u32::MAX, |eye| eye.side(&shown, at))
    }

    /// A stationary camera with unchanged parts and uploads needs no new scan.
    pub(crate) fn changed(&mut self, eye: Option<Eye>, moved: bool) -> bool {
        let changed = moved || eye.is_none() || self.checked != eye;
        self.checked = eye;
        changed && !self.parts.is_empty()
    }

    /// For each surface the side it needs now, and a part that shows it.
    pub(crate) fn sides(&self, eye: Option<&Eye>, at: impl Fn(Ref) -> Option<Xform>) -> FxHashMap<&str, (u32, Ref)> {
        let mut sides: FxHashMap<&str, (u32, Ref)> = FxHashMap::default();
        for (&part, surfaces) in &self.parts {
            let Some(at) = at(part) else { continue };
            for (key, shown) in surfaces {
                let side = eye.map_or(u32::MAX, |eye| eye.side(shown, &at));
                let most = sides.entry(key).or_insert((side, part));
                if side > most.0 {
                    *most = (side, part);
                }
            }
        }
        sides
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat3;

    fn eye() -> Eye {
        let cam = roblox_editor_render::camera::Camera { pos: Vec3::ZERO, yaw: 0.0, pitch: 0.0, fov_deg: 70.0, ..Default::default() };
        Eye::new(&cam, [1920.0, 1080.0]).unwrap()
    }

    #[test]
    fn a_surface_needs_what_the_picture_shows_of_it() {
        let eye = eye();
        let plate = Shown { half: (Vec3::ONE - eye.forward.abs()) * 2.0, offset: Vec3::ZERO, reach: 4.0 };
        let ahead = |studs: f32| Xform { pos: eye.forward * studs, rot: Mat3::IDENTITY };
        // 771 pixels to a stud one stud ahead: a plate of 4 studs is 77 pixels wide at 40.
        assert_eq!(eye.side(&plate, &ahead(40.0)), LEAST);
        let near = eye.side(&plate, &ahead(4.0));
        assert!((1024..=2048).contains(&near), "{near}");
        assert!(eye.side(&plate, &ahead(1.0)) >= 4096);
        assert_eq!(eye.side(&plate, &ahead(-40.0)), LEAST, "behind the camera");
        assert_eq!(eye.side(&Shown::WHOLE, &ahead(40.0)), u32::MAX);
        // One that the camera stands in is as near as can be, wherever its middle is.
        let hall = Shown { half: Vec3::splat(50.0), offset: Vec3::ZERO, reach: 100.0 };
        assert_eq!(eye.side(&hall, &ahead(-20.0)), u32::MAX);
        // Never less than a pixel of its own, wherever in the picture it is.
        for x in [-6.0f32, -3.0, 0.0, 3.0, 6.0] {
            let right = eye.forward.cross(Vec3::Y);
            let at = Xform { pos: eye.forward * 6.0 + right * x, rot: Mat3::IDENTITY };
            let small = Shown { half: Vec3::splat(0.05), offset: Vec3::ZERO, reach: 10.0 };
            let distance = at.pos.length();
            let across = eye.pixels / distance * (distance / 6.0).powi(2);
            assert!(eye.side(&small, &at) as f32 >= across * small.reach * 0.999, "{x}");
        }
    }

    #[test]
    fn the_nearest_part_decides() {
        let (mut needs, eye) = (Needs::default(), eye());
        let (near, far) = (Ref::new(), Ref::new());
        let shown = Shown { half: Vec3::ONE, offset: Vec3::ZERO, reach: 2.0 };
        let at = |part| Some(Xform { pos: eye.forward * if part == near { 3.0 } else { 300.0 }, rot: Mat3::IDENTITY });
        let alone = needs.show(Some(&eye), far, &at(far).unwrap(), "wood", shown);
        let close = needs.show(Some(&eye), near, &at(near).unwrap(), "wood", shown);
        assert!(close > alone);
        assert_eq!(needs.sides(Some(&eye), at)["wood"], (close, near));
        needs.forget(near);
        assert_eq!(needs.sides(Some(&eye), at)["wood"], (alone, far));
    }
}
