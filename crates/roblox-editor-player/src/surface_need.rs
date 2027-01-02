//! How many texels of a surface's pictures (`surface_work`) the picture being drawn can
//! show. The player requests detail according to the view that needs it,
//! so what fills the memory is what is seen: a place whose hundred pictures of 4096x4096
//! take 8 GB unpacked shows a few hundred MB of them at once. A surface that a near view
//! shows at 4096 is made at 4096.
use roblox_editor_core::math::Xform;
use rbx_dom_weak::types::Ref;
use glam::Vec3;
use rustc_hash::FxHashMap;
use std::hash::{BuildHasher, Hash, Hasher};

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
    /// Inverse of the largest radial stretch in the picture.
    corner_cos2: f32,
}

impl Eye {
    /// The camera of a picture of `size` pixels; None for one without perspective.
    pub(crate) fn new(cam: &roblox_editor_render::camera::Camera, size: [f32; 2]) -> Option<Self> {
        if cam.ortho.is_some() {
            return None;
        }
        Self::perspective(cam.pos, cam.forward(), cam.fov_deg.to_radians(), size)
    }

    fn perspective(pos: Vec3, forward: Vec3, fov: f32, size: [f32; 2]) -> Option<Self> {
        let up = (fov * 0.5).tan();
        if !(up > 0.0 && size[0] >= 1.0 && size[1] >= 1.0) {
            return None;
        }
        let corner = up.hypot(up * size[0] / size[1]).atan();
        Some(Self { pos, forward, pixels: size[1] * 0.5 / up, corner, corner_cos2: corner.cos().powi(2) })
    }

    /// The side that a picture on `shown` needs for every pixel to have a texel of its own.
    fn side(&self, shown: &Shown, at: &Xform) -> u32 {
        self.side_at_least(shown, at, LEAST)
    }

    /// The largest requested side, including a previous user of the same maps.
    /// The floor is LEAST, a larger power of two or full resolution.
    fn side_at_least(&self, shown: &Shown, at: &Xform, floor: u32) -> u32 {
        let to = at.pos + at.rot * shown.offset - self.pos;
        let nearest = (at.rot.transpose() * to).abs() - shown.half;
        let nearest = nearest.max(Vec3::ZERO).length().max(roblox_editor_core::mech::NEAR);
        // Radial stretch peaks at a corner. If even that fits the
        // selected level, the precise angles cannot change this choice.
        // At ALL a request switches to the full-resolution sentinel.
        let upper = self.pixels / (nearest * self.corner_cos2) * shown.reach;
        if upper < ALL && upper <= floor as f32 && upper >= 0.0 {
            return floor;
        }
        let (away, radius) = (to.length(), shown.half.length());
        // (the angles from the middle of the picture to the nearest and the farthest of it)
        let cos2 = if away <= radius {
            self.corner_cos2
        } else {
            let (middle, around) = (to.angle_between(self.forward), (radius / away).asin());
            if middle - around > self.corner {
                return floor;
            }
            let farthest = middle + around;
            if farthest < self.corner { farthest.cos().powi(2) } else { self.corner_cos2 }
        };
        // Off the middle a picture stretches what it shows, radially by 1 / cos².
        let texels = self.pixels / (nearest * cos2) * shown.reach;
        if texels.is_finite() && texels < ALL { (texels.ceil() as u32).next_power_of_two().max(floor) } else { u32::MAX }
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

/// A ViewportFrame has a different camera from the world, but both use
/// the same texture slots. An unknown view conservatively asks for all levels.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Views {
    world: Option<Eye>,
    frames: FxHashMap<Ref, Eye>,
}

impl Views {
    pub(crate) fn new(world: Option<Eye>, requests: impl IntoIterator<Item = (Ref, roblox_editor_render::render::vf::Request)>) -> Self {
        let frames = requests.into_iter().filter_map(|(id, request)| {
            // Shared-scene views have no separate layer or cloned material users.
            if request.planar.is_some() { return None; }
            let eye = Eye::perspective(
                request.cam.pos, -request.cam.rot.z_axis, request.fov_y.clamp(1e-3, 3.1),
                request.size.map(|n| n.clamp(1, 4096) as f32),
            )?;
            Some((id, eye))
        }).collect();
        Self { world, frames }
    }

    pub(crate) fn eye(&self, layer: Option<Ref>) -> Option<Eye> {
        match layer {
            Some(id) => self.frames.get(&id).copied(),
            None => self.world,
        }
    }
}

/// Reuse the original Fx table hash, including its iteration order when
/// equally urgent uploads compete for the same frame. Only SurfaceKey
/// uses this table and always writes one precomputed u64.
#[derive(Default)]
pub(crate) struct StoredHash(u64);

impl Hasher for StoredHash {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0 = rustc_hash::FxBuildHasher.hash_one((self.0, bytes));
    }

    fn write_u64(&mut self, value: u64) {
        self.0 = value;
    }
}

pub(crate) type Sides<'a> = std::collections::HashMap<
    SurfaceKey<'a>, (u32, Ref), std::hash::BuildHasherDefault<StoredHash>,
>;

/// A five-map composite name can span hundreds of bytes. Cache its
/// table hash with the draw. Equality still checks the complete name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct SurfaceKey<'a> {
    hash: u64,
    name: &'a str,
}

impl Hash for SurfaceKey<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl<'a> SurfaceKey<'a> {
    pub(crate) fn new(name: &'a str) -> Self {
        Self { hash: rustc_hash::FxBuildHasher.hash_one(name), name }
    }

    pub(crate) fn name(self) -> &'a str {
        self.name
    }
}

struct Binding {
    name: Box<str>,
    hash: u64,
    shown: Shown,
}

/// The surfaces that parts are drawn with (`DrawCache`).
#[derive(Default)]
pub(crate) struct Needs {
    parts: FxHashMap<Ref, Vec<Binding>>,
    checked: Option<Views>,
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
        self.parts.entry(part).or_default().push(Binding {
            name: key.into(), hash: SurfaceKey::new(key).hash, shown,
        });
        eye.map_or(u32::MAX, |eye| eye.side(&shown, at))
    }

    /// A stationary camera with unchanged parts and uploads needs no new scan.
    pub(crate) fn changed(&mut self, views: &Views, moved: bool) -> bool {
        if self.parts.is_empty() {
            return false;
        }
        if self.checked.as_ref() == Some(views) {
            return moved;
        }
        self.checked = Some(views.clone());
        true
    }

    /// Extend the shared table with this scene. Keep the largest footprint
    /// and the part that must request it, whichever camera owns that part.
    pub(crate) fn include<'a>(
        &'a self, sides: &mut Sides<'a>, views: &Views,
        at: impl Fn(Ref) -> Option<(Xform, Option<Ref>)>,
    ) {
        for (&part, surfaces) in &self.parts {
            let Some((at, layer)) = at(part) else { continue };
            let eye = views.eye(layer);
            for Binding { name, hash, shown } in surfaces {
                let key = SurfaceKey { name, hash: *hash };
                let most = sides.entry(key).or_insert((LEAST, part));
                if most.0 == u32::MAX {
                    continue;
                }
                let side = eye.map_or(u32::MAX, |eye| eye.side_at_least(shown, &at, most.0));
                if side > most.0 {
                    *most = (side, part);
                }
            }
        }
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
    fn a_window_and_the_world_request_one_shared_surface() {
        use roblox_editor_render::render::vf::Request;
        let (window, city, copy) = (Ref::new(), Ref::new(), Ref::new());
        let (mut world, mut frames) = (Needs::default(), Needs::default());
        let request = |z: f32| Request {
            planar: None,
            size: [300, 300],
            cam: Xform { pos: Vec3::Z * z, rot: Mat3::IDENTITY },
            fov_y: 90.0_f32.to_radians(),
            ambient: [1.0; 3],
            light: [0.0; 3],
            light_dir: -Vec3::Y,
            background: [0.0; 4],
        };
        let world_eye = Eye::perspective(Vec3::Z * 8.0, -Vec3::Z, 70.0_f32.to_radians(), [1280.0, 800.0]);
        let views = |z| Views::new(world_eye, [(window, request(z))]);
        let far = views(40.0);
        let at = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };
        let sign = Shown { half: Vec3::splat(0.5), offset: Vec3::ZERO, reach: 4.0 };
        let street = world.show(far.eye(None).as_ref(), city, &at, "sign", sign);
        let glass = frames.show(far.eye(Some(window)).as_ref(), copy, &at, "sign", sign);
        assert_eq!(glass, LEAST);
        assert!(street > glass && street < u32::MAX);
        let wanted = |views: &Views, frames: &Needs| {
            let mut sides = Sides::default();
            world.include(&mut sides, views, |_| Some((at, None)));
            frames.include(&mut sides, views, |_| Some((at, Some(window))));
            sides[&SurfaceKey::new("sign")]
        };
        assert!(frames.changed(&far, false));
        assert!(!frames.changed(&far, false));
        assert_eq!(wanted(&far, &frames), (street, city));
        let zoom = views(1.0);
        assert!(frames.changed(&zoom, false));
        assert!(wanted(&zoom, &frames).0 > street);
        assert_eq!(wanted(&zoom, &frames).1, copy);
        let unknown = Views::new(world_eye, []);
        assert_eq!(wanted(&unknown, &frames), (u32::MAX, copy));
        frames.forget(copy);
        assert_eq!(wanted(&zoom, &frames), (street, city));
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
        let views = Views::new(Some(eye), []);
        let largest = |needs: &Needs| {
            let mut sides = Sides::default();
            needs.include(&mut sides, &views, |part| at(part).map(|xf| (xf, None)));
            sides[&SurfaceKey::new("wood")]
        };
        assert_eq!(largest(&needs), (close, near));
        needs.forget(near);
        assert_eq!(largest(&needs), (alone, far));
    }
}

#[cfg(test)]
#[path = "surface_need_tests.rs"]
mod comparison;
