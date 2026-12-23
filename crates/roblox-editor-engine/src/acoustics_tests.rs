use super::*;

/// Boxes with exact answers.
#[derive(Clone)]
struct Solid {
    lo: Vec3,
    hi: Vec3,
    density: f32,
    absorption: f32,
}

#[derive(Default)]
struct World(Vec<Solid>);

impl World {
    fn add(&mut self, lo: [f32; 3], hi: [f32; 3], density: f32, absorption: f32) {
        self.0.push(Solid { lo: lo.into(), hi: hi.into(), density, absorption });
    }
    /// A hollow box: inner half extents `h`, walls 1 thick.
    fn room(&mut self, h: Vec3, absorption: f32) {
        for k in 0..3 {
            for side in [-1.0, 1.0] {
                let mut lo = -h - 1.0;
                let mut hi = h + 1.0;
                if side < 0.0 { hi[k] = -h[k] } else { lo[k] = h[k] }
                self.0.push(Solid { lo, hi, density: 2.4, absorption });
            }
        }
    }
}

impl Space for World {
    fn wall(&mut self, from: Vec3, dir: Vec3, len: f32, _through: bool) -> Option<Wall> {
        let mut best: Option<Wall> = None;
        for s in &self.0 {
            let inv = dir.recip();
            let (a, b) = ((s.lo - from) * inv, (s.hi - from) * inv);
            let (near, far) = (a.min(b), a.max(b));
            let (t0, t1) = (near.max_element(), far.min_element());
            if t0 < 0.0 || t0 > t1 || t0 >= len || best.is_some_and(|w| w.at <= t0) {
                continue;
            }
            let k = if near.x == t0 { 0 } else if near.y == t0 { 1 } else { 2 };
            let mut normal = Vec3::ZERO;
            normal[k] = -dir[k].signum();
            best = Some(Wall { at: t0, normal, thickness: if t1 > len { 0.0 } else { t1 - t0 }, density: s.density, absorption: s.absorption });
        }
        best
    }
}

const ALL: Features = Features { occlusion: true, diffraction: true, reverb: true };
const THROUGH: Features = Features { occlusion: true, diffraction: false, reverb: false };

fn inverse(_: u32, d: f32) -> f32 {
    (10.0 / d.max(10.0)).min(1.0)
}

fn settle(w: &mut World, ear: Vec3, emitter: Vec3, on: Features) -> (Heard, Room) {
    let mut f = Field::<u32, u8>::default();
    for _ in 0..240 {
        let ask = Ask { key: 1, ear, emitter, gain: inverse(1, ear.distance(emitter)), level: inverse(1, ear.distance(emitter)), on };
        f.step(w, 1.0 / 60.0, 0, &[ask], &inverse);
    }
    (f.heard(1).unwrap(), f.room(0))
}

const HERE: Vec3 = Vec3::new(0.3, 5.2, 0.1);
const THERE: Vec3 = Vec3::new(30.3, 5.2, 0.1);

#[test]
fn open_air_changes_nothing() {
    let (h, room) = settle(&mut World::default(), HERE, THERE, ALL);
    assert_eq!(h.bands, [1.0; 3]);
    assert!((h.toward - Vec3::X).length() < 1e-5);
    assert_eq!(room.level, 0.0);
}

/// "Parts which are thicker and/or have higher density will result in more
/// sound muffling"; muffled: high tones lose most.
#[test]
fn thicker_and_denser_walls_muffle_more() {
    let wall = |thick: f32, density: f32| {
        let mut w = World::default();
        w.add([15.0, -500.0, -500.0], [15.0 + thick, 500.0, 500.0], density, 0.2);
        settle(&mut w, HERE, THERE, THROUGH).0.bands
    };
    let thin = wall(1.0, 0.7);
    let thick = wall(4.0, 0.7);
    let dense = wall(1.0, 7.85);
    assert!(thin[0] > thin[1] && thin[1] > thin[2], "{thin:?}");
    for k in 0..3 {
        assert!(thick[k] < thin[k] && dense[k] < thin[k] && thin[k] < 0.5, "{thin:?} {thick:?} {dense:?}");
    }
}

#[test]
fn two_walls_add_up_and_a_wall_beside_does_not_count() {
    let mut w = World::default();
    w.add([10.0, -500.0, -500.0], [11.0, 500.0, 500.0], 1.0, 0.2);
    let one = settle(&mut w, HERE, THERE, THROUGH).0.bands[1];
    w.add([20.0, -500.0, -500.0], [21.0, 500.0, 500.0], 1.0, 0.2);
    let two = settle(&mut w, HERE, THERE, THROUGH).0.bands[1];
    assert!(two < one);
    w.add([10.0, -500.0, 5.0], [40.0, 500.0, 9.0], 9.0, 0.2);
    assert_eq!(settle(&mut w, HERE, THERE, THROUGH).0.bands[1], two);
}

/// A doorway 15 studs to the side: louder and brighter than the closed wall,
/// and heard from the doorway, not through the wall.
#[test]
fn sound_bends_around_a_corner_and_comes_from_it() {
    let mut w = World::default();
    w.add([15.0, -40.0, -60.0], [16.0, 40.0, 12.0], 2.4, 0.2);
    w.add([15.0, -40.0, 17.0], [16.0, 40.0, 60.0], 2.4, 0.2);
    let (with, _) = settle(&mut w, HERE, THERE, ALL);
    let (without, _) = settle(&mut w, HERE, THERE, Features { diffraction: false, ..ALL });
    assert!(with.bands[1] > 2.0 * without.bands[1], "{with:?} {without:?}");
    assert!(with.bands[2] > 4.0 * without.bands[2]);
    // The door is at 45 degrees to +Z.
    let turned = with.toward.z.atan2(with.toward.x).to_degrees();
    assert!((25.0..60.0).contains(&turned), "from {turned}°");
    // Closed, it is the wall again.
    w.add([15.0, -40.0, 12.0], [16.0, 40.0, 17.0], 2.4, 0.2);
    let (closed, _) = settle(&mut w, HERE, THERE, ALL);
    assert!(closed.bands[1] < 0.6 * with.bands[1], "{closed:?}");
}

#[test]
fn closing_a_door_is_heard_within_a_tenth_of_a_second() {
    let mut w = World::default();
    w.add([15.0, -500.0, -500.0], [16.0, 500.0, -3.0], 2.4, 0.2);
    w.add([15.0, -500.0, 3.0], [16.0, 500.0, 500.0], 2.4, 0.2);
    let mut f = Field::<u32, u8>::default();
    let ask = Ask { key: 1, ear: HERE, emitter: THERE, gain: 0.33, level: 0.33, on: ALL };
    for _ in 0..30 {
        f.step(&mut w, 1.0 / 60.0, 0, &[ask], &inverse);
    }
    assert_eq!(f.heard(1).unwrap().bands, [1.0; 3]);
    w.add([15.0, -500.0, -3.0], [16.0, 500.0, 3.0], 2.4, 0.2);
    let mut last = 1.0f32;
    for _ in 0..12 {
        f.step(&mut w, 1.0 / 60.0, 0, &[ask], &inverse);
        let b = f.heard(1).unwrap().bands[1];
        // (glides: no step a listener could hear as a click)
        assert!(b <= last && last - b < 0.3, "{last} -> {b}");
        last = b;
    }
    assert!(last < 0.12, "{last}");
}

/// "surfaces with higher absorption will result in less reverb", larger
/// rooms ring longer, and Eyring's formula gives the time within a third.
#[test]
fn rooms_ring_by_size_and_absorption() {
    let ring = |h: f32, a: f32| {
        let mut w = World::default();
        w.room(Vec3::splat(h), a);
        settle(&mut w, Vec3::new(1.3, 0.7, -2.1), Vec3::new(5.0, 1.0, 3.0), ALL).1
    };
    let stone = ring(20.0, 0.05);
    let carpet = ring(20.0, 0.65);
    let hall = ring(60.0, 0.05);
    assert!(carpet.level < 0.4 * stone.level && carpet.decay < 0.2 * stone.decay, "{stone:?} {carpet:?}");
    assert!(hall.decay > 2.0 * stone.decay, "{hall:?}");
    let side = 40.0 * mech::ACOUSTIC_METRES;
    let eyring = 0.161 * side.powi(3) / (6.0 * side * side * -(0.95f32).ln());
    assert!((stone.decay / eyring - 1.0).abs() < 0.34, "{} against {eyring}", stone.decay);
}

#[test]
fn a_floor_under_the_sky_does_not_echo() {
    let mut w = World::default();
    w.add([-500.0, -1.0, -500.0], [500.0, 0.0, 500.0], 2.4, 0.05);
    let room = settle(&mut w, HERE, THERE, ALL).1;
    assert!(room.level < 0.02, "{room:?}");
}

/// The rays of a step stay near the budget with a hundred blocked sounds.
#[test]
fn many_sounds_stay_in_the_budget() {
    let mut w = World::default();
    w.add([15.0, -40.0, -60.0], [16.0, 40.0, 60.0], 2.4, 0.2);
    let mut f = Field::<u32, u8>::default();
    let asks: Vec<Ask<u32>> = (0..100)
        .map(|i| Ask { key: i, ear: HERE, emitter: Vec3::new(30.0, 5.0, i as f32 * 0.5), gain: 0.3, level: 0.3, on: ALL })
        .collect();
    let mut worst = 0;
    for i in 0..300 {
        f.step(&mut w, 1.0 / 60.0, 0, &asks, &inverse);
        if i > 0 {
            worst = worst.max(f.casts);
        }
    }
    assert!(worst < mech::ACOUSTIC_RAYS + 200, "{worst} rays");
    for i in 0..100 {
        assert!(f.heard(i).unwrap().bands[1] < 0.8);
    }
}

/// A Sound in a part is not muffled by that part, and still finds its way
/// around a wall.
#[test]
fn the_part_a_sound_is_in_does_not_muffle_it() {
    let mut w = World::default();
    w.add([28.0, 3.0, -2.0], [32.0, 7.0, 2.0], 7.85, 0.1);
    assert_eq!(settle(&mut w, HERE, THERE, ALL).0.bands, [1.0; 3]);
    w.add([15.0, -40.0, -60.0], [16.0, 40.0, 12.0], 2.4, 0.2);
    let around = settle(&mut w, HERE, THERE, ALL).0.bands[1];
    let through = settle(&mut w, HERE, THERE, THROUGH).0.bands[1];
    assert!(around > 1.5 * through, "{around} {through}");
}
