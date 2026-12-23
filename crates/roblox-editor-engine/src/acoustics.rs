//! Acoustic simulation (SoundService.AcousticSimulationEnabled): what the
//! world between a listener and an emitter does to a sound.
//!
//! Documented by Roblox (creator docs of AudioEmitter / SoundService /
//! PhysicalProperties / BasePart.AudioCanCollide, DevForum 4307121 and
//! 5003368): sounds are muffled through walls, more by thicker and denser
//! parts; they bend around corners, found on boxes whose size grows with the
//! distance; and they echo off the surroundings, sampled by scattered rays,
//! less with a higher AcousticAbsorption. Parts without AudioCanCollide are
//! passed. Roblox publishes no numbers: the losses, box sizes and ray counts
//! (`mech::ACOUSTIC_*`) are estimates.
//!
//! Work is bounded by rays per step, not by time, so a run repeats exactly.
//! What does not fit is carried to the next step, and what is heard glides.

use std::collections::BinaryHeap;

use glam::{IVec3, Vec3};
use roblox_editor_core::mech;
use rustc_hash::FxHashMap;

/// Gains of the low, middle and high band (split at 400 Hz and 4 kHz).
pub type Bands = [f32; 3];

/// A solid's face met by a ray.
#[derive(Clone, Copy, Debug)]
pub struct Wall {
    /// Distance along the ray.
    pub at: f32,
    pub normal: Vec3,
    /// Length of the ray inside the solid; 0 when the ray ends inside it (a
    /// Sound in a part does not muffle itself, nor does a camera in a wall).
    pub thickness: f32,
    pub density: f32,
    pub absorption: f32,
}

/// The parts and terrain sound collides with.
pub trait Space {
    /// The first solid entered from outside along `dir` (unit) within `len`.
    /// `through`: also measure `thickness`.
    fn wall(&mut self, from: Vec3, dir: Vec3, len: f32, through: bool) -> Option<Wall>;
}

/// Which parts of the simulation apply to a pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Features {
    pub occlusion: bool,
    pub diffraction: bool,
    pub reverb: bool,
}

impl Features {
    pub fn any(self) -> bool {
        self.occlusion || self.diffraction || self.reverb
    }
}

/// How a listener hears an emitter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Heard {
    /// Loss on top of the distance curves.
    pub bands: Bands,
    /// Unit direction the sound arrives from.
    pub toward: Vec3,
    /// What the emitter adds to the listener's room.
    pub send: f32,
}

/// The reverberation around a listener.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Room {
    /// Seconds to fall by 60 dB.
    pub decay: f32,
    /// Level of the reverberation, 0 in the open.
    pub level: f32,
    /// Seconds until the first echoes.
    pub delay: f32,
}

/// Loss of a wall, in dB per band.
fn wall_db(mass: f32) -> Bands {
    let d = (1.0 + mech::ACOUSTIC_WALL_MASS * mass.max(0.0)).log10();
    mech::ACOUSTIC_WALL_DB.map(|k| k * d)
}

fn amp(db: f32) -> f32 {
    10f32.powf(-db / 20.0)
}

/// What scattered rays found around a point.
#[derive(Clone, Copy, Default)]
struct Echo {
    /// Lengths and energy loss of the ray's legs.
    legs: f32,
    length: f32,
    loss: f32,
    escaped: f32,
}

#[derive(Default)]
struct Probe {
    echoes: Vec<Echo>,
    next: usize,
}

impl Probe {
    /// One ray and its reflections (the casts it took).
    fn scatter(&mut self, space: &mut dyn Space, from: Vec3) -> usize {
        const N: usize = mech::ACOUSTIC_ROOM_RAYS;
        // Fibonacci sphere, visited in strides so any few in a row spread.
        let i = (self.next * 29) % N;
        self.next = (self.next + 1) % N;
        let y = 1.0 - (2.0 * i as f32 + 1.0) / N as f32;
        let a = i as f32 * 2.399_963_2;
        let r = (1.0 - y * y).max(0.0).sqrt();
        let mut dir = Vec3::new(r * a.cos(), y, r * a.sin());
        let mut at = from;
        let mut echo = Echo::default();
        let mut casts = 0;
        for _ in 0..mech::ACOUSTIC_BOUNCES {
            casts += 1;
            echo.legs += 1.0;
            let Some(w) = space.wall(at, dir, mech::ACOUSTIC_ROOM_REACH, false) else {
                echo.escaped = 1.0;
                echo.loss += 1.0;
                echo.length += mech::ACOUSTIC_ROOM_REACH;
                break;
            };
            echo.length += w.at;
            echo.loss += w.absorption.clamp(0.0, 1.0);
            at += dir * w.at + w.normal * 0.02;
            dir = (dir - w.normal * (2.0 * dir.dot(w.normal))).normalize_or_zero();
            if dir == Vec3::ZERO {
                break;
            }
        }
        if self.echoes.len() < N {
            self.echoes.push(echo);
        } else {
            self.echoes[i] = echo;
        }
        casts
    }

    /// (mean free path in studs, mean absorption, share of rays that escape)
    fn mean(&self) -> Option<(f32, f32, f32)> {
        if self.echoes.is_empty() {
            return None;
        }
        let (mut legs, mut length, mut loss, mut escaped) = (0.0, 0.0, 0.0, 0.0);
        for e in &self.echoes {
            legs += e.legs;
            length += e.length;
            loss += e.loss;
            escaped += e.escaped;
        }
        Some((length / legs, loss / legs, escaped / self.echoes.len() as f32))
    }
}

/// Eyring's formula from the mean free path 4V/S, and the diffuse field's
/// level against the direct sound at one metre, for a sphere of that path.
fn room_of((path, absorption, escaped): (f32, f32, f32)) -> Room {
    let path = (path * mech::ACOUSTIC_METRES).max(0.1);
    let a = absorption.clamp(0.01, 0.99);
    let decay = (13.8 * path / (mech::ACOUSTIC_SOUND_SPEED * -(1.0 - a).ln())).clamp(0.1, 12.0);
    let level = (7.1 * (1.0 - a) / a).sqrt() / path;
    let closed = (1.0 - escaped).powi(2);
    Room {
        decay,
        level: (level * closed * mech::ACOUSTIC_ROOM_GAIN).min(1.0),
        delay: (path / mech::ACOUSTIC_SOUND_SPEED).min(0.1),
    }
}

/// Edges between neighbouring boxes: whether sound passes, and when asked.
#[derive(Default)]
struct Boxes {
    open: FxHashMap<(u8, IVec3, u8), (bool, u32)>,
}

const SIDES: [IVec3; 6] = [
    IVec3::new(1, 0, 0),
    IVec3::new(0, 1, 0),
    IVec3::new(0, 0, 1),
    IVec3::new(-1, 0, 0),
    IVec3::new(0, -1, 0),
    IVec3::new(0, 0, -1),
];

struct Search {
    size: u8,
    from: Vec3,
    to: Vec3,
    limit: f32,
    heap: BinaryHeap<(std::cmp::Reverse<u32>, [i32; 3])>,
    best: FxHashMap<IVec3, (f32, IVec3)>,
    expanded: usize,
}

fn box_edge(size: u8) -> f32 {
    mech::ACOUSTIC_BOX * (1u32 << size) as f32
}

fn centre(size: u8, c: IVec3) -> Vec3 {
    (c.as_vec3() + 0.5) * box_edge(size)
}

fn clear(space: &mut dyn Space, a: Vec3, b: Vec3, casts: &mut usize) -> bool {
    let d = b - a;
    let len = d.length();
    if len < 1e-3 {
        return true;
    }
    *casts += 1;
    space.wall(a, d / len, len, false).is_none()
}

enum Found {
    Path(Vec<Vec3>),
    Nothing,
    Working,
}

impl Search {
    /// `from` is the listener. The boxes grow with the distance (staff,
    /// DevForum 4307121 post 53).
    fn new(space: &mut dyn Space, from: Vec3, to: Vec3, reach: f32, casts: &mut usize) -> Search {
        let far = from.distance(to);
        let size = (0..mech::ACOUSTIC_BOX_SIZES)
            .find(|s| far <= mech::ACOUSTIC_BOX * mech::ACOUSTIC_BOXES_ACROSS * (1u32 << s) as f32)
            .unwrap_or(mech::ACOUSTIC_BOX_SIZES - 1);
        let mut s = Search {
            size,
            from,
            to,
            limit: reach.min(far * mech::ACOUSTIC_DETOUR + 4.0 * box_edge(size)),
            heap: BinaryHeap::new(),
            best: FxHashMap::default(),
            expanded: 0,
        };
        let low = (from / box_edge(size) - 0.5).floor().as_ivec3();
        for k in 0..8 {
            let c = low + IVec3::new(k & 1, (k >> 1) & 1, (k >> 2) & 1);
            let p = centre(size, c);
            if clear(space, from, p, casts) {
                s.offer(c, from.distance(p), c);
            }
        }
        s
    }

    fn offer(&mut self, c: IVec3, g: f32, parent: IVec3) {
        if self.best.get(&c).is_some_and(|b| b.0 <= g + 1e-4) {
            return;
        }
        let f = g + centre(self.size, c).distance(self.to);
        if f > self.limit {
            return;
        }
        self.best.insert(c, (g, parent));
        self.heap.push((std::cmp::Reverse((f * 64.0) as u32), c.to_array()));
    }

    fn run(&mut self, space: &mut dyn Space, boxes: &mut Boxes, now: u32, budget: usize, casts: &mut usize) -> Found {
        let near = box_edge(self.size) * 1.8;
        while let Some((_, c)) = self.heap.pop() {
            let c = IVec3::from_array(c);
            let Some(&(g, _)) = self.best.get(&c) else { continue };
            let p = centre(self.size, c);
            if p.distance(self.to) <= near && clear(space, self.to, p, casts) {
                let mut path = vec![self.to, p];
                let mut at = c;
                while let Some(&(_, parent)) = self.best.get(&at) {
                    if parent == at {
                        break;
                    }
                    at = parent;
                    path.push(centre(self.size, at));
                }
                path.push(self.from);
                path.reverse();
                return Found::Path(path);
            }
            self.expanded += 1;
            if self.expanded > mech::ACOUSTIC_BOXES_MAX {
                return Found::Nothing;
            }
            for (k, side) in SIDES.iter().enumerate() {
                let n = c + *side;
                let key = if k < 3 { (self.size, c, k as u8) } else { (self.size, n, k as u8 - 3) };
                let open = match boxes.open.get(&key) {
                    Some(&(open, asked)) if now.wrapping_sub(asked) < mech::ACOUSTIC_BOX_STEPS => open,
                    _ => {
                        let open = clear(space, p, centre(self.size, n), casts);
                        boxes.open.insert(key, (open, now));
                        open
                    }
                };
                if open {
                    self.offer(n, g + box_edge(self.size), c);
                }
            }
            if *casts >= budget {
                return if self.heap.is_empty() { Found::Nothing } else { Found::Working };
            }
        }
        Found::Nothing
    }
}

/// Whether nothing is between points `i` and `j` of a path. Asked from the
/// emitter's end, so the part it is in does not count.
fn open(space: &mut dyn Space, path: &[Vec3], i: usize, j: usize, casts: &mut usize) -> bool {
    if j + 1 == path.len() {
        clear(space, path[j], path[i], casts)
    } else {
        clear(space, path[i], path[j], casts)
    }
}

/// Drops corners the sound does not need and pulls the rest tight.
fn tighten(space: &mut dyn Space, path: Vec<Vec3>, casts: &mut usize) -> Vec<Vec3> {
    let mut out = vec![path[0]];
    let mut i = 0;
    while i + 1 < path.len() {
        let mut j = i + 1;
        while j + 1 < path.len() && open(space, &path, i, j + 1, casts) {
            j += 1;
        }
        out.push(path[j]);
        i = j;
    }
    for _ in 0..2 {
        for i in 1..out.len().saturating_sub(1) {
            let (a, b) = (out[i - 1], out[i + 1]);
            let line = (b - a).normalize_or_zero();
            let foot = a + line * (out[i] - a).dot(line).clamp(0.0, a.distance(b));
            for k in [0.75, 0.5, 0.25] {
                let p = out[i].lerp(foot, k);
                if clear(space, a, p, casts) && clear(space, b, p, casts) {
                    out[i] = p;
                    break;
                }
            }
        }
    }
    out
}

struct Pair {
    target: Heard,
    now: Option<Heard>,
    seen: u32,
    /// Corners between the listener and the emitter (without both).
    corners: Option<Vec<Vec3>>,
    search: Option<Search>,
    searched: u32,
    blocked: bool,
}

/// A pair to work out this step.
#[derive(Clone, Copy)]
pub struct Ask<K> {
    pub key: K,
    pub ear: Vec3,
    pub emitter: Vec3,
    /// The gain of the distance curves at the emitter's distance.
    pub gain: f32,
    /// The whole gain, with direction: what the room is fed with.
    pub level: f32,
    pub on: Features,
}

/// Everything a side keeps between steps. `K` names a pair, `L` a listener.
pub struct Field<K, L> {
    pairs: FxHashMap<K, Pair>,
    ears: FxHashMap<L, (Probe, Room, u32)>,
    sources: FxHashMap<K, (Probe, u32)>,
    boxes: Boxes,
    step: u32,
    turn: usize,
    /// Rays cast in the last step.
    pub casts: usize,
}

impl<K, L> Default for Field<K, L> {
    fn default() -> Self {
        Field {
            pairs: FxHashMap::default(),
            ears: FxHashMap::default(),
            sources: FxHashMap::default(),
            boxes: Boxes::default(),
            step: 0,
            turn: 0,
            casts: 0,
        }
    }
}

impl<K: Copy + Eq + std::hash::Hash, L: Copy + Eq + std::hash::Hash> Field<K, L> {
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty() && self.ears.is_empty()
    }

    /// One step of `dt` seconds for every audible pair of listener `ear`.
    /// `curve(key, distance)` is the pair's gain at another distance.
    pub fn step(&mut self, space: &mut dyn Space, dt: f32, listener: L, asks: &[Ask<K>], curve: &dyn Fn(K, f32) -> f32) {
        self.step = self.step.wrapping_add(1);
        let now = self.step;
        let mut casts = 0usize;
        let budget = mech::ACOUSTIC_RAYS;
        // Direct lines first, starting where the last step stopped.
        let n = asks.len();
        self.turn = if n == 0 { 0 } else { self.turn % n };
        let mut done = 0;
        for k in 0..n {
            let a = &asks[(self.turn + k) % n];
            let p = self.pairs.entry(a.key).or_insert_with(|| Pair {
                target: Heard { bands: [1.0; 3], toward: (a.emitter - a.ear).normalize_or_zero(), send: 0.0 },
                now: None,
                seen: now,
                corners: None,
                search: None,
                searched: 0,
                blocked: false,
            });
            p.seen = now;
            let fresh = p.now.is_none();
            // A sound that starts is always worked out: it must not start wrong.
            if casts >= budget / 2 && !fresh {
                continue;
            }
            done = k + 1;
            solve(p, a, space, curve, &mut casts);
        }
        if n > 0 {
            self.turn = (self.turn + done) % n;
        }
        // Ways around: one search at a time, the others keep their turn.
        for a in asks {
            if casts >= budget * 3 / 4 {
                break;
            }
            let Some(p) = self.pairs.get_mut(&a.key) else { continue };
            if !p.blocked || !a.on.diffraction {
                p.search = None;
                continue;
            }
            let due = p.search.is_some()
                || p.searched == 0
                || now.wrapping_sub(p.searched) >= if p.corners.is_some() { mech::ACOUSTIC_BOX_STEPS } else { mech::ACOUSTIC_BOX_STEPS / 4 };
            if !due {
                continue;
            }
            let moved = p.search.as_ref().is_some_and(|s| s.from.distance(a.ear) > 2.0 * box_edge(s.size) || s.to.distance(a.emitter) > 2.0 * box_edge(s.size));
            if p.search.is_none() || moved {
                p.search = Some(Search::new(space, a.ear, a.emitter, mech::ACOUSTIC_REACH, &mut casts));
            }
            let found = p.search.as_mut().unwrap().run(space, &mut self.boxes, now, budget * 3 / 4, &mut casts);
            match found {
                Found::Working => {}
                Found::Nothing => {
                    p.search = None;
                    p.searched = now;
                    p.corners = None;
                }
                Found::Path(path) => {
                    let path = tighten(space, path, &mut casts);
                    p.corners = Some(path[1..path.len() - 1].to_vec());
                    p.search = None;
                    p.searched = now;
                    solve(p, a, space, curve, &mut casts);
                }
            }
        }
        // The room, seen from the listener and from the emitters it hears.
        let reverb = asks.iter().any(|a| a.on.reverb);
        let ear = self.ears.entry(listener).or_default();
        ear.2 = now;
        if reverb {
            // (the first step samples the whole sphere: a room must not fade in)
            let rays = if ear.0.echoes.is_empty() { mech::ACOUSTIC_ROOM_RAYS } else { mech::ACOUSTIC_ROOM_RAYS / 8 };
            for _ in 0..rays {
                casts += ear.0.scatter(space, asks[0].ear);
            }
            let (mut sum, mut weight) = ((0.0, 0.0, 0.0), 0.0f32);
            let turn = now as usize;
            for (k, a) in asks.iter().enumerate().filter(|(_, a)| a.on.reverb && a.gain > 0.0) {
                let s = self.sources.entry(a.key).or_default();
                s.1 = now;
                let first = s.0.echoes.is_empty();
                if casts < budget && (first || (turn + k) % 4 == 0) {
                    for _ in 0..if first { mech::ACOUSTIC_ROOM_RAYS / 4 } else { 2 } {
                        casts += s.0.scatter(space, a.emitter);
                    }
                }
                let send = self.pairs.get(&a.key).map_or(0.0, |p| p.target.send);
                if let Some((l, m, e)) = s.0.mean() {
                    sum = (sum.0 + l * send, sum.1 + m * send, sum.2 + e * send);
                    weight += send;
                }
            }
            if let Some(mut here) = ear.0.mean() {
                if weight > 1e-6 {
                    here = (
                        (here.0 + sum.0 / weight) * 0.5,
                        (here.1 + sum.1 / weight) * 0.5,
                        (here.2 + sum.2 / weight) * 0.5,
                    );
                }
                let to = room_of(here);
                let k = if ear.1 == Room::default() { 1.0 } else { glide(dt, mech::ACOUSTIC_ROOM_GLIDE) };
                ear.1.decay += (to.decay - ear.1.decay) * k;
                ear.1.level += (to.level - ear.1.level) * k;
                ear.1.delay += (to.delay - ear.1.delay) * k;
            }
        }
        // What is heard glides to what was found.
        let k = glide(dt, mech::ACOUSTIC_GLIDE);
        for a in asks {
            let Some(p) = self.pairs.get_mut(&a.key) else { continue };
            match &mut p.now {
                None => p.now = Some(p.target),
                Some(h) => {
                    for (h, t) in h.bands.iter_mut().zip(p.target.bands) {
                        *h += (t - *h) * k;
                    }
                    h.send += (p.target.send - h.send) * k;
                    let d = h.toward.lerp(p.target.toward, k).normalize_or_zero();
                    h.toward = if d == Vec3::ZERO { p.target.toward } else { d };
                }
            }
        }
        self.pairs.retain(|_, p| now.wrapping_sub(p.seen) < 60);
        self.sources.retain(|_, s| now.wrapping_sub(s.1) < 60);
        self.ears.retain(|_, e| now.wrapping_sub(e.2) < 60);
        if self.boxes.open.len() > mech::ACOUSTIC_BOXES_MAX * 8 {
            self.boxes.open.retain(|_, e| now.wrapping_sub(e.1) < mech::ACOUSTIC_BOX_STEPS);
        }
        self.casts = casts;
    }

    pub fn heard(&self, key: K) -> Option<Heard> {
        self.pairs.get(&key)?.now
    }

    pub fn room(&self, listener: L) -> Room {
        self.ears.get(&listener).map(|e| e.1).unwrap_or_default()
    }
}

fn glide(dt: f32, seconds: f32) -> f32 {
    1.0 - (-dt.max(0.0) / seconds).exp()
}

/// The direct line through walls and, when it is blocked, the known way
/// around, as one loss and one direction.
fn solve<K: Copy>(p: &mut Pair, a: &Ask<K>, space: &mut dyn Space, curve: &dyn Fn(K, f32) -> f32, casts: &mut usize) {
    let line = a.emitter - a.ear;
    let len = line.length();
    let straight = line.normalize_or_zero();
    let mut db = [0.0f32; 3];
    p.blocked = false;
    if a.on.occlusion && len > 1e-3 {
        let mut at = 0.0;
        let mut mass = 0.0;
        for _ in 0..mech::ACOUSTIC_WALLS {
            *casts += 1;
            let Some(w) = space.wall(a.ear + straight * at, straight, len - at, true) else { break };
            *casts += 1;
            p.blocked |= w.thickness > 0.0;
            mass += w.thickness * w.density;
            at += w.at + 0.01;
            if at >= len {
                break;
            }
        }
        db = wall_db(mass);
    }
    let through = db.map(amp);
    let mut around = [0.0f32; 3];
    let mut toward = straight;
    if p.blocked && a.on.diffraction {
        if let Some(corners) = &p.corners {
            let mut points = vec![a.ear];
            points.extend(corners);
            points.push(a.emitter);
            if (1..points.len()).all(|j| open(space, &points, j - 1, j, casts)) {
                let length: f32 = points.windows(2).map(|s| s[0].distance(s[1])).sum();
                let turn: f32 = points.windows(3).map(|s| (s[1] - s[0]).angle_between(s[2] - s[1])).filter(|t| t.is_finite()).sum();
                let far = if a.gain > 1e-6 { (curve(a.key, length) / a.gain).clamp(0.0, 1.0) } else { 0.0 };
                around = mech::ACOUSTIC_BEND_DB.map(|k| far * amp(k * turn / std::f32::consts::FRAC_PI_2));
                let first = (points[1] - a.ear).normalize_or_zero();
                let d = (straight * through[1] + first * around[1]).normalize_or_zero();
                if d != Vec3::ZERO {
                    toward = d;
                }
            } else {
                // The way closed (a door): look again now.
                p.corners = None;
                p.searched = 0;
            }
        }
    }
    let mut bands = [0.0f32; 3];
    for k in 0..3 {
        bands[k] = (through[k] * through[k] + around[k] * around[k]).sqrt().min(1.0);
    }
    let send = if a.on.reverb { (a.level.max(0.0) * bands[1]).sqrt() } else { 0.0 };
    p.target = Heard { bands, toward, send };
}

#[cfg(test)]
#[path = "acoustics_tests.rs"]
mod tests;
