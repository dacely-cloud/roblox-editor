//! Contact summaries (`BasePart:BindToCollisionSummaries`): what the world
//! tick's contacts of the subscribed parts look like as the solver takes
//! them, one a patch. Read after collision detection and before the solve,
//! so the velocities are those the parts met with.
use super::body::BodySet;
use super::contact::ContactStore;
use glam::Vec3;
use rapier3d::prelude as rp;
use rbx_dom_weak::types::Ref;
use rustc_hash::{FxHashMap, FxHashSet};

/// Contact normals this close are one patch of terrain (its triangles').
const TERRAIN_PATCH_DOT: f32 = 0.999;

/// One contact patch, seen from the subscribed part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContactSummary {
    /// Simulation time in seconds at the end of its world tick.
    pub time: f64,
    pub part: Ref,
    pub other: Ref,
    /// The mean of the patch's points.
    pub point: Vec3,
    /// Unit, out of `part` into `other`.
    pub normal: Vec3,
    /// Of `other` relative to `part`, at `point`.
    pub velocity: Vec3,
    /// Square studs; 0 for fewer than three points.
    pub area: f32,
}

/// The subscribed parts, and which part each collider is.
pub struct Watch<'a> {
    pub parts: &'a FxHashSet<Ref>,
    pub by_collider: &'a FxHashMap<rp::ColliderHandle, Ref>,
    pub terrain: Option<Ref>,
}

/// A pair's points about one normal (out of the pair's collider 1).
struct Patch {
    pair: (Ref, Ref),
    sides: [Side; 2],
    normal: Vec3,
    points: Vec<Vec3>,
}

type Side = (u32, Option<rp::ColliderHandle>);

pub fn read(
    watch: &Watch,
    time: f64,
    contacts: &ContactStore,
    colliders: &rp::ColliderSet,
    bodies: &BodySet,
    anchored: &FxHashMap<rp::ColliderHandle, (Vec3, Vec3, Vec3)>,
    out: &mut Vec<ContactSummary>,
) {
    let list = &contacts.list;
    let part = |c: u32| colliders.get_unknown_gen(c).and_then(|(_, h)| watch.by_collider.get(&h)).copied();
    let mut patches: Vec<Patch> = Vec::new();
    for m in 0..list.manifold_count() {
        let key = contacts.slots[list.slot[m] as usize].key;
        let (Some(a), Some(b)) = (part(key.c1), part(key.c2)) else { continue };
        if a == b || !(watch.parts.contains(&a) || watch.parts.contains(&b)) {
            continue;
        }
        let first = list.first[m] as usize;
        let own = patches.len();
        let sides = [(list.a[m], list.fixed_a[m]), (list.b[m], list.fixed_b[m])];
        for j in first..first + list.count[m] as usize {
            // (p is on the connector's A, n from its A into its B)
            let n = if list.swap[j] { -list.n[j] } else { list.n[j] };
            let terrain = watch.terrain.is_some_and(|t| a == t || b == t);
            let at = if terrain {
                patches.iter().position(|p| p.pair == (a, b) && p.normal.dot(n) > TERRAIN_PATCH_DOT)
            } else {
                (patches.len() > own).then_some(own)
            };
            match at {
                Some(i) => patches[i].points.push(list.p[j]),
                None => patches.push(Patch { pair: (a, b), sides, normal: n, points: vec![list.p[j]] }),
            }
        }
    }
    for p in &patches {
        let point = p.points.iter().sum::<Vec3>() / p.points.len() as f32;
        let speed = |(slot, fixed): Side| {
            if let Some(v) = bodies.linvel.get(slot as usize) {
                let s = slot as usize;
                return *v + bodies.angvel[s].cross(point - bodies.com[s]);
            }
            fixed.and_then(|c| anchored.get(&c)).map_or(Vec3::ZERO, |(lin, ang, centre)| *lin + ang.cross(point - *centre))
        };
        let velocity = speed(p.sides[1]) - speed(p.sides[0]);
        let area = area(&p.points, point, p.normal);
        let normal = p.normal.normalize_or_zero();
        let one = ContactSummary { time, part: p.pair.0, other: p.pair.1, point, normal, velocity, area };
        if watch.parts.contains(&one.part) {
            out.push(one);
        }
        if watch.parts.contains(&one.other) {
            out.push(ContactSummary { part: one.other, other: one.part, normal: -normal, velocity: -velocity, ..one });
        }
    }
}

/// The area the points span about their mean, seen along the normal.
fn area(points: &[Vec3], mean: Vec3, normal: Vec3) -> f32 {
    if points.len() < 3 {
        return 0.0;
    }
    let x = normal.normalize_or_zero().any_orthonormal_vector();
    let y = normal.cross(x);
    let mut flat: Vec<(f32, f32)> = points.iter().map(|p| ((*p - mean).dot(x), (*p - mean).dot(y))).collect();
    flat.sort_by(|a, b| a.1.atan2(a.0).total_cmp(&b.1.atan2(b.0)));
    let twice: f32 = (0..flat.len()).map(|i| (flat[i], flat[(i + 1) % flat.len()])).map(|(a, b)| a.0 * b.1 - a.1 * b.0).sum();
    twice.abs() * 0.5
}
