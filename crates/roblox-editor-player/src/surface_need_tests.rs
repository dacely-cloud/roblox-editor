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
                needs.resolve(part, &at, None, &Views::default()).show(&key, shown);
                individual_parts.insert(part, vec![(key, shown)]);
                poses.insert(part, at);
            }
        }
        let changes = roblox_editor_render::scene::SceneChanges::default();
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
                        let at = |part| poses.get(&part).map(|at| (*at, None));
                        needs.update(&view, &changes, at);
                        needs.include(&mut sides, &view, at);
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
            let at = |part| poses.get(&part).map(|at| (*at, None));
            needs.update(&view, &changes, at);
            needs.include(&mut actual, &view, at);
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

#[test]
fn grouped_surfaces_match_part_order_through_motion_and_removal() {
    use roblox_editor_render::scene::SceneChanges;
    let mut needs = Needs::default();
    let mut individual_parts = FxHashMap::default();
    let mut poses = FxHashMap::default();
    let mut parts = Vec::new();
    let shown = Shown { half: Vec3::splat(0.5), offset: Vec3::X, reach: 3.0 };
    for i in 0..96 {
        let part = Ref::new();
        parts.push(part);
        let at = Xform { pos: Vec3::new(0., 3., -80.), rot: Mat3::IDENTITY };
        let mut bindings = Vec::new();
        let mut resolving = needs.resolve(part, &at, None, &Views::default());
        for k in [i % 9, 27] {
            let key = keys(k);
            resolving.show(&key, shown);
            bindings.push((key, shown));
        }
        individual_parts.insert(part, bindings);
        poses.insert(part, at);
    }
    for frame in 0..90 {
        let view = at_frame(frame);
        let mut changes = SceneChanges::default();
        let part = parts[frame];
        poses.insert(part, Xform { pos: Vec3::new(2., 0., -3.), rot: Mat3::from_rotation_x(frame as f32) });
        match frame {
            25 => {
                poses.remove(&parts[0]);
                changes.removed.push(parts[0]);
                changes.moved.push(part);
            }
            40 => changes.full = true,
            i if i % 3 == 1 => changes.restyled.push(part),
            i if i % 3 == 2 => changes.changed.push(part),
            _ => changes.moved.push(part),
        }
        let at = |part| poses.get(&part).map(|at| (*at, None));
        assert!(needs.update(&view, &changes, at));
        if matches!(frame, 12 | 35 | 80) {
            assert!(needs.groups.is_some());
        }
        let (mut expected, mut actual) = (FxHashMap::default(), Sides::default());
        individual(&individual_parts, &mut expected, &view, &poses);
        needs.include(&mut actual, &view, at);
        assert!(actual.iter().map(|(k, v)| (k.name(), v)).eq(expected.iter().map(|(&name, v)| (name, v))));
        for r in changes.removed {
            needs.forget(r);
            individual_parts.remove(&r);
        }
    }
}

#[test]
fn reloaded_draws_project_the_surviving_part_under_its_new_id() {
    let mut needs = Needs::default();
    let (old, gone, kept) = (Ref::new(), Ref::new(), Ref::new());
    let at = |z| Xform { pos: Vec3::Z * z, rot: Mat3::IDENTITY };
    let shown = Shown { half: Vec3::ONE, offset: Vec3::ZERO, reach: 6.0 };
    needs.resolve(old, &at(-60.), None, &Views::default()).show("paint", shown);
    needs.resolve(gone, &at(-1.), None, &Views::default()).show("trim", shown);
    let view = Views::new(Eye::perspective(Vec3::ZERO, -Vec3::Z, 1., [1280., 720.]), []);
    needs.prepare(|_| Some((at(-60.), None)));
    let mut ids = FxHashMap::default();
    ids.insert(old, kept);
    needs.rekey(&ids);
    let loaded = |part| (part == kept).then(|| (at(-3.), None));
    assert!(needs.update(&view, &Default::default(), loaded));
    let mut sides = Sides::default();
    needs.include(&mut sides, &view, loaded);
    assert_eq!(sides.len(), 1);
    let (level, owner) = sides[&SurfaceKey::new("paint")];
    assert_eq!(owner, kept);
    assert_eq!(level, view.world.unwrap().reference(&shown, &at(-3.)));
    assert!(level > LEAST);
}

#[test]
fn refreshing_one_draw_preserves_unchanged_groups_and_replaces_old_bindings() {
    let mut needs = Needs::default();
    let part = Ref::new();
    let window = Ref::new();
    let at = |z| Xform { pos: Vec3::Z * z, rot: Mat3::IDENTITY };
    let small = Shown { half: Vec3::splat(0.5), offset: Vec3::ZERO, reach: 1.0 };
    let big = Shown { reach: 4.0, ..small };
    let mut views = Views::default();
    let eye = Eye::perspective(Vec3::ZERO, -Vec3::Z, 1., [1280., 720.]).unwrap();
    views.frames.insert(window, eye);
    let draw = |needs: &mut Needs, at: &Xform, layer, shown| {
        let mut resolving = needs.resolve(part, at, layer, &views);
        resolving.show("wood", shown);
        resolving.show("paint", small);
    };
    draw(&mut needs, &at(-60.), None, small);
    let distant = |_| Some((at(-60.), None));
    needs.prepare(distant);
    assert!(needs.update(&views, &Default::default(), distant));
    assert!(!needs.update(&views, &Default::default(), distant));
    draw(&mut needs, &at(-3.), Some(window), big);
    assert!(needs.groups.is_some());
    let close = |_| Some((at(-3.), Some(window)));
    assert!(needs.update(&views, &Default::default(), close));
    let mut sides = Sides::default();
    needs.include(&mut sides, &views, |_| panic!("all projections should be cached"));
    assert_eq!(sides.len(), 2);
    assert_eq!(sides[&SurfaceKey::new("wood")], (eye.reference(&big, &at(-3.)), part));
    assert_eq!(sides[&SurfaceKey::new("paint")], (eye.reference(&small, &at(-3.)), part));
    needs.resolve(part, &at(-3.), Some(window), &views).show("wood", small);
    assert!(needs.groups.is_none());
    assert_eq!(needs.parts[&part].len(), 1);
    needs.prepare(close);
    needs.resolve(part, &at(-3.), Some(window), &views).show("trim", small);
    assert!(needs.groups.is_none());
    assert_eq!(&*needs.parts[&part][0].name, "trim");
    needs.prepare(close);
    drop(needs.resolve(part, &at(-3.), Some(window), &views));
    assert!(needs.groups.is_none());
    assert!(needs.parts.is_empty());
}
