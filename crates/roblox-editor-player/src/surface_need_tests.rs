//! Verify texture detail, owner and iteration order against the original
//! per-part projection as the camera moves between shared surfaces.
use super::*;
use glam::Mat3;

impl Eye {
    fn reference(&self, shown: &Shown, at: &Xform) -> u32 {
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

/// Reference implementation kept here to time and compare the same camera path.
fn individual<'a>(
    uses: &'a FxHashMap<Ref, Vec<(String, Shown)>>, sides: &mut FxHashMap<&'a str, (u32, Ref)>,
    view: &Views, poses: &FxHashMap<Ref, Xform>,
) {
    for (&part, entries) in uses {
        let Some(at) = poses.get(&part) else { continue };
        let eye = view.eye(None);
        for (key, shown) in entries {
            let size = eye.map_or(u32::MAX, |eye| eye.reference(shown, at));
            let most = sides.entry(key).or_insert((size, part));
            if size > most.0 {
                *most = (size, part);
            }
        }
    }
}

fn at_frame(i: usize) -> Views {
    let t = i as f32 * 0.073;
    let pos = Vec3::new(t.sin() * 23.0, 5.0, t.cos() * 6.0);
    let direction = Vec3::new(t.cos() * 0.2, -0.1, -1.0).normalize();
    Views::new(Eye::perspective(pos, direction, 1.2, [1280.0, 720.0]), [])
}

fn keys(id: usize) -> String {
    format!("surface|rbxassetid://{id:016}|[Some(\"rbxassetid://{id:016}\"), Some(\"rbxassetid://{id:016}\"), Some(\"rbxassetid://{id:016}\")]")
}

#[test]
#[ignore = "measure texture detail scans"]
fn camera_scan_cost() {
    use std::hint::black_box;
    // Counts per shared map set in the 2,071-mesh opening under investigation.
    let uses = [780, 221, 154, 154, 145, 134, 119, 85, 82, 63, 38, 22, 20, 18, 11, 9, 4, 3, 3, 2, 1, 1, 1, 1];
    for unique in [false, true] {
        let mut needs = Needs::default();
        let mut individual_parts = FxHashMap::default();
        let mut poses = FxHashMap::default();
        for (group, &count) in uses.iter().enumerate() {
            for _ in 0..count {
                let i = poses.len();
                let part = Ref::new();
                let key = keys(if unique { i } else { group });
                let at = Xform {
                    pos: Vec3::new((i * 13 % 163) as f32 - 80.0, (i % 12) as f32, 12.0 - (i * 47 % 104) as f32),
                    rot: Mat3::from_rotation_y(i as f32 * 0.17),
                };
                let shown = Shown { half: Vec3::splat(1.5), offset: Vec3::X, reach: (i % 15 + 1) as f32 };
                needs.show(None, part, &at, &key, shown);
                individual_parts.insert(part, vec![(key, shown)]);
                poses.insert(part, at);
            }
        }
        let mut trials = [Vec::new(), Vec::new()];
        for trial in 0..11 {
            for which in [trial % 2, 1 - trial % 2] {
                let start = std::time::Instant::now();
                for i in 0..60 {
                    let view = at_frame(i);
                    if which == 0 {
                        let mut sides = FxHashMap::default();
                        individual(&individual_parts, &mut sides, &view, &poses);
                        black_box(sides);
                    } else {
                        let mut sides = Sides::default();
                        needs.include(&mut sides, &view, |part| poses.get(&part).map(|at| (*at, None)));
                        black_box(sides);
                    }
                }
                trials[which].push(start.elapsed() / 60);
            }
        }
        for i in 0..60 {
            let view = at_frame(i);
            let (mut expected, mut actual) = (FxHashMap::default(), Sides::default());
            individual(&individual_parts, &mut expected, &view, &poses);
            needs.include(&mut actual, &view, |part| poses.get(&part).map(|at| (*at, None)));
            assert!(actual.iter().map(|(k, v)| (k.name(), v)).eq(expected.iter().map(|(&name, v)| (name, v))));
        }
        for (label, mut times) in ["per part", "cached"].into_iter().zip(trials) {
            times.sort_unstable();
            eprintln!("unique={unique} {label} median {:?} best {:?} worst {:?}", times[5], times[0], times[10]);
        }
    }
}

/// The projection is a bound only when the previous user already
/// requested the whole level. Test just on either side of level changes.
#[test]
fn earlier_users_never_hide_a_larger_projection() {
    for size in [[1280., 720.], [128., 1024.], [4096., 256.]] {
        for fov in [0.15, 1.0, 2.5, 3.1] {
            let eye = Eye::perspective(Vec3::ZERO, -Vec3::Z, fov, size).unwrap();
            for i in 0..1200 {
                let radius = 0.05 + (i % 60) as f32 * 0.1;
                let angle = i as f32 * 0.36;
                let dist = 0.02 + (i % 97) as f32;
                let at = Xform {
                    pos: Vec3::new(angle.cos(), (angle * 0.7).cos(), angle.sin()) * dist,
                    rot: Mat3::from_rotation_z(angle) * Mat3::from_rotation_y(angle),
                };
                let reach = match i % 11 {
                    0 => f32::INFINITY,
                    1 => 0.0,
                    _ => ((i * 71) % 500) as f32 * 0.04,
                };
                let shown = Shown { half: Vec3::splat(radius), offset: Vec3::new(0.2, -0.1, 2.5), reach };
                let expected = eye.reference(&shown, &at);
                assert_eq!(eye.side(&shown, &at), expected);
                for floor in [LEAST, 512, 1024, 2048, 4096, 8192, 16384, u32::MAX] {
                    assert_eq!(eye.side_at_least(&shown, &at, floor), expected.max(floor));
                }
            }
        }
    }
    let eye = Eye::perspective(Vec3::ZERO, -Vec3::Z, 1.0, [1280., 720.]).unwrap();
    let at = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };
    for power in 8..=14 {
        let side = (1u32 << power) as f32;
        let reach = side * (roblox_editor_core::mech::NEAR * eye.corner_cos2) / eye.pixels;
        for delta in -4..=4i32 {
            let shown = Shown { reach: f32::from_bits(reach.to_bits().wrapping_add_signed(delta)), ..Shown::WHOLE };
            assert_eq!(eye.side_at_least(&shown, &at, side as u32), eye.reference(&shown, &at).max(side as u32));
        }
    }
}

#[test]
fn matching_table_hashes_still_compare_the_full_surface_name() {
    let a = SurfaceKey::new("map one");
    let b = SurfaceKey { hash: a.hash, name: "map two" };
    let mut sides = Sides::default();
    sides.insert(a, (1024, Ref::new()));
    sides.insert(b, (LEAST, Ref::new()));
    assert_eq!(sides.len(), 2);
    assert_eq!(sides[&a].0, 1024);
    assert_eq!(sides[&b].0, LEAST);
}
