//! Indoor scene environment probe: captures and filters the indoor reflection
//! cube and blends between probe slots as the camera moves.
//!
//! * Region: 32 rays on a Fibonacci sphere from the camera, one a frame,
//!  256 studs; at least 85 % must hit; hits further than 1.5 x IQR outside
//!  the 25th..75th distance percentiles are dropped; the box of the rest and
//!  the seed is merged with the current box when smaller.
//! * Capture: captures one 90-degree face a frame from the box centre, then
//!  convolves mips 1 and 2 (one face a frame for mip 1, two for mip 2).
//!  Mips 3+ keep the default indoor cube both slots start with.
//! * Blend: blend weight climbs by min(0.05 x turn + 0.05 x move, 0.2) +
//!  0.05 x dt a frame; at 1 the slots swap.

use glam::Vec3;

// The probe frame's types and sizes are render's (`env_probe_gpu`): the
// renderer consumes them, so they cannot point up at this module.
use roblox_editor_render::render::env_probe_gpu::{capture_tasks, ProbeFrame, Task};

/// FInt Studio: rays per region pass.
pub const RAYS: usize = 32;
/// FInt Studio: ray length, studs.
pub const RAY_LENGTH: f32 = 256.0;
/// FInt Studio: percent of the rays that must hit (Studio = 100).
pub const MIN_HIT_PERCENT: f32 = 85.0;
/// Studio: distance quantiles; Studio: fence.
pub const Q_LO: f64 = 0.25;
pub const Q_HI: f64 = 0.75;
pub const FENCE: f32 = 1.5;
/// Studio: the golden angle stepping the ray directions.
pub const GOLDEN: f32 = 2.39996;
/// FInt Studio: studs the camera moves before a new region pass.
pub const MOVE_STUDS: f32 = 8.0;
/// FInt Studio: seconds between passes while the camera is outside the box.
pub const RETRY_SECONDS: f64 = 5.0;
/// Blend rates (Studio x FInt Studio).
pub const BLEND_MOTION: f32 = 0.05;
pub const BLEND_MOTION_MAX: f32 = 0.2;
pub const BLEND_PER_SECOND: f32 = 0.01 * 5.0;
/// Studio: the world-revision check runs every 15th frame.
pub const REVISION_FRAMES: u64 = 15;
/// How much of a finished capture a browser blends in each second.
/// Use the same rate for changing light within an existing room.
const PAGE_BLEND_PER_SECOND: f32 = 2.0;

/// The ray directions: y from 1 to -1, sin / cos (Studio
/// = sinf, Studio = cosf) of i x the golden angle around it.
pub fn directions() -> [Vec3; RAYS] {
    let mut out = [Vec3::ZERO; RAYS];
    for (i, d) in out.iter_mut().enumerate() {
        let y = 1.0 - 2.0 * (i as f32 / (RAYS - 1) as f32);
        let r = (1.0 - y * y).max(0.0).sqrt();
        let a = i as f32 * GOLDEN;
        *d = Vec3::new(a.sin() * r, y, a.cos() * r);
    }
    out
}

#[derive(Default)]
struct Region {
    /// Rays cast so far this pass (tracker +4).
    count: usize,
    /// Where the rays start (tracker): the camera when the pass began.
    seed: Vec3,
    /// The seed of the last finished pass (tracker).
    last_seed: Option<Vec3>,
    /// When the last pass finished (tracker +8).
    last_time: f64,
    hits: Vec<Vec3>,
    /// 2 in the tracker: a new box waits for the probe (tracker..0x84).
    ready: Option<(Vec3, Vec3)>,
}

pub struct EnvProbe {
    dirs: [Vec3; RAYS],
    region: Region,
    /// The probe's box (probe min, max); inverted until the first pass.
    min: Vec3,
    max: Vec3,
    tasks: std::collections::VecDeque<Task>,
    /// A capture finished: CB0[32].w climbs (probe,).
    blending: Option<f32>,
    last_cam: Option<(Vec3, Vec3)>,
    frame: u64,
    revision: Option<u64>,
    /// Scene light as observed for this box, independent of what is on screen.
    lighting: Option<[u64; 2]>,
    /// Changes during a capture or its blend need one more pass, never a restart.
    refresh: bool,
    /// A light change is pending or being blended into the same room.
    relighting: bool,
    /// Only a capture of a new region can release that region on swap.
    capturing_region: bool,
    /// Pictures are taken: the room is captured in as few frames as the
    /// renderer allows and shown at once, instead of over seconds of play.
    pub hurried: bool,
    /// The website player's rules.
    page: Option<Page>,
}

/// Browser-specific capture pacing and room visibility.
#[derive(Default)]
pub struct Page {
    /// Frames for each step of a capture: more on phones.
    pub pace: u64,
    /// What a face shows beyond the room's box, in studs.
    pub beyond: f32,
    /// The geometry changed since the room was last looked for.
    changed: bool,
}

impl Default for EnvProbe {
    fn default() -> Self {
        EnvProbe {
            dirs: directions(),
            region: Region::default(),
            min: Vec3::splat(f32::MAX),
            max: Vec3::splat(-f32::MAX),
            tasks: Default::default(),
            blending: None,
            last_cam: None,
            frame: 0,
            revision: None,
            lighting: None,
            refresh: false,
            relighting: false,
            capturing_region: false,
            hurried: false,
            page: None,
        }
    }
}

/// Studio: drop hits whose distance from the seed falls outside the
/// quartile fences.
pub fn filter(hits: &[Vec3], seed: Vec3) -> Vec<Vec3> {
    let mut d: Vec<f32> = hits.iter().map(|h| h.distance(seed)).collect();
    d.sort_by(|a, b| a.total_cmp(b));
    let n = d.len();
    if n == 0 {
        return Vec::new();
    }
    let lo = d[((n as f64 * Q_LO) as usize).min(n - 1)];
    let hi = d[((n as f64 * Q_HI) as usize).min(n - 1)];
    let fence = (hi - lo) * FENCE;
    hits.iter().copied().filter(|h| {
        let x = h.distance(seed);
        lo - fence <= x && x <= fence + hi
    }).collect()
}

fn volume(min: Vec3, max: Vec3) -> f32 {
    let e = max - min;
    e.x * e.y * e.z
}

impl EnvProbe {
    pub fn centre(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn has_box(&self) -> bool {
        self.min.x <= self.max.x
    }

    /// Whether the set around the camera is captured and shown.
    pub fn settled(&self) -> bool {
        self.has_box() && self.tasks.is_empty() && self.blending.is_none() && self.region.ready.is_none()
    }

    /// Whether a hurried capture still needs frames.
    pub fn busy(&self) -> bool {
        self.hurried && !(self.tasks.is_empty() && self.blending.is_none() && self.region.ready.is_none())
    }

    /// The website player's rules, taken up with the first call.
    pub fn page(&mut self) -> &mut Page {
        self.page.get_or_insert_default()
    }

    /// Whether light within `radius` of `at` reaches the box that a capture shows.
    pub fn lit_from(&self, at: Vec3, radius: f32) -> bool {
        // A newly discovered box can wait while the current room is redrawn.
        let (min, max) = (self.min, self.max);
        min.x <= max.x && at.distance_squared(at.clamp(min, max)) <= radius * radius
    }

    /// Work is queued before its first face so light gathering and browser
    /// pipeline preparation see the same room that will actually be drawn.
    pub fn draws(&self) -> bool {
        !self.tasks.is_empty()
    }

    fn observes(&self) -> bool {
        self.hurried || self.revision.is_none() || (self.frame + 1) % REVISION_FRAMES == 0
            || matches!(self.tasks.front(), Some(Task::Face(_)))
    }

    /// Sample at the usual revision cadence and for every face. A light can
    /// change and change back within a pass, leaving just one face outdated.
    pub fn observe_lighting(&mut self, sample: impl FnOnce(&Self) -> [u64; 2]) {
        if self.has_box() && self.observes() {
            let lighting = sample(self);
            if self.lighting.replace(lighting).is_some_and(|last| last != lighting) {
                self.refresh = true;
                self.relighting = true;
            }
        }
    }

    /// Shows a finished capture at once instead of blending over to it.
    pub fn cut(&mut self) {
        if self.blending.is_some() {
            self.blending = Some(1.0);
        }
    }

    /// The probe as it is, for another picture of the same moment.
    pub fn hold(&self) -> ProbeFrame {
        ProbeFrame { centre: self.centre(), blend: self.blending.unwrap_or(0.0), ..Default::default() }
    }

    /// One frame. `ray(origin, dir, len)` is the world ray (Studio's raycast
    /// at Studio): the distance to the first part hit. `revision` is
    /// the scene's content generation (Studio's world revision).
    pub fn update(
        &mut self,
        cam: Vec3,
        cam_dir: Vec3,
        dt: f32,
        now: f64,
        revision: u64,
        gpu: bool,
        ray: &dyn Fn(Vec3, Vec3, f32) -> Option<f32>,
    ) -> ProbeFrame {
        let observe = self.observes();
        self.frame += 1;
        if observe && self.revision.replace(revision).is_some_and(|last| last != revision) {
            self.refresh |= self.has_box();
            if let Some(page) = &mut self.page {
                page.changed = true;
            } else if !self.has_box() {
                // Geometry can arrive after a failed search at a stationary
                // camera. Its old seed cannot justify waiting on a held clock.
                self.region.last_seed = None;
            }
        }
        let mut out = ProbeFrame { centre: self.centre(), ..Default::default() };
        // (a picture's room is looked at once all of it can be drawn)
        if self.hurried && !gpu {
            out.blend = self.blending.unwrap_or(0.0);
            return out;
        }

        // Studio: start (or continue) a region pass.
        if self.region.ready.is_none() && !self.dirs.is_empty() {
            let start = if self.region.count == 0 && self.region.hits.is_empty() {
                let moved = self.region.last_seed.map_or(f32::MAX, |s| s.distance(cam));
                let inside = cam.cmpge(self.min).all() && cam.cmple(self.max).all();
                match &mut self.page {
                    Some(page) => moved >= MOVE_STUDS || std::mem::take(&mut page.changed),
                    None => !(moved < MOVE_STUDS && (now - self.region.last_time < RETRY_SECONDS || inside)),
                }
            } else {
                true
            };
            if start {
                self.region_step(cam, now, ray);
                while self.hurried && self.region.count > 0 && self.region.ready.is_none() {
                    self.region_step(cam, now, ray);
                }
            }
        }
        // (nothing is drawn: a capture started now would lose its faces)
        if !gpu {
            out.blend = self.blending.unwrap_or(0.0);
            return out;
        }
        // A still may take over a blend that began during live playback.
        if self.hurried {
            self.cut();
        }
        let frozen = self.hurried && roblox_editor_core::sim_clock::held();
        // Preserve live capture pacing. A held picture shares one simulation
        // state, so the remaining cube faces can use the same scene submission.
        let waits = !self.tasks.is_empty() && self.page.as_ref().is_some_and(|page| self.frame % page.pace.max(1) != 0);
        if waits {
        } else if let Some(t) = self.tasks.pop_front() {
            // The first face already uses all changes seen while waiting.
            // Later changes must survive until the next complete capture.
            if matches!(t, Task::Face(0)) {
                self.refresh = false;
            }
            out.tasks.push(t);
            if frozen {
                out.tasks.extend(self.tasks.drain(..));
            } else if self.hurried {
                while self.tasks.front().is_some_and(|t| !matches!(t, Task::Face(_))) {
                    out.tasks.extend(self.tasks.pop_front());
                }
            }
            if self.tasks.is_empty() {
                self.blending = Some(if self.hurried { 1.0 } else { 0.0 });
            }
        } else if let Some(t) = self.blending {
            // Studio: turn (acos of the view directions' dot) and move
            // speed the blend up, at most 0.2 a frame, plus 0.05 a second.
            let (pp, pd) = self.last_cam.unwrap_or((cam, cam_dir));
            let turn = cam_dir.dot(pd).min(1.0).acos();
            let motion = (turn * BLEND_MOTION + cam.distance(pp) * BLEND_MOTION).min(BLEND_MOTION_MAX);
            // Avoid a stationary camera waiting for a full room transition
            // when the light has already changed under this capture.
            let rate = if self.page.is_some() || self.relighting { PAGE_BLEND_PER_SECOND } else { BLEND_PER_SECOND };
            let t = (t + motion + dt * rate).min(1.0);
            if t < 1.0 {
                self.blending = Some(t);
                out.blend = t;
            } else {
                self.blending = None;
                out.swap = true;
                // The tracker is released once the blend completes.
                if !self.refresh {
                    self.relighting = false;
                }
                if self.capturing_region && self.region.ready.take().is_some() {
                    self.region.count = 0;
                    self.region.hits.clear();
                }
            }
        }
        // A pending region can become active on the same frame that the old
        // one finishes. Its new centre and reach belong to the next faces.
        if let Some(page) = &self.page {
            out.reach = Some((self.max - self.min).length() * 0.5 + page.beyond);
        }
        // A frozen shot can receive a late grid or asset upload halfway
        // through its faces. Finish that work before handing back the shot.
        // A running clock must always expose a completed swap to the caller,
        // even when animated lights already want another pass.
        if (!out.swap || frozen) && self.tasks.is_empty() && self.blending.is_none() {
            self.capturing_region = self.region.ready.is_some();
            if let Some((min, max)) = self.region.ready {
                self.min = min;
                self.max = max;
                self.lighting = None;
                self.relighting = false;
            }
            if self.capturing_region || self.refresh && self.has_box() {
                self.tasks.extend(capture_tasks());
            }
        }
        self.last_cam = Some((cam, cam_dir));
        out
    }

    /// Studio: one ray a call; the call after the last finishes the pass.
    fn region_step(&mut self, cam: Vec3, now: f64, ray: &dyn Fn(Vec3, Vec3, f32) -> Option<f32>) {
        let r = &mut self.region;
        if r.count < RAYS {
            if r.hits.is_empty() {
                r.seed = cam;
            }
            // Studio: the direction (normalised) times the ray length.
            let d = self.dirs[r.count].normalize_or_zero();
            if let Some(t) = ray(r.seed, d, RAY_LENGTH) {
                r.hits.push(r.seed + d * t);
            }
            r.count += 1;
            return;
        }
        r.last_time = now;
        let seed = r.seed;
        let mut committed = None;
        if (MIN_HIT_PERCENT * RAYS as f32) / 100.0 <= r.hits.len() as f32 {
            let kept = filter(&r.hits, seed);
            if !kept.is_empty() {
                let (mut lo, mut hi) = (kept[0], kept[0]);
                for p in &kept[1..] {
                    lo = lo.min(*p);
                    hi = hi.max(*p);
                }
                lo = lo.min(seed);
                hi = hi.max(seed);
                committed = commit((self.min, self.max), (lo, hi), seed, ray);
            }
        }
        r.last_seed = Some(seed);
        match committed {
            Some(b) => r.ready = Some(b),
            None => {
                r.count = 0;
                r.hits.clear();
            }
        }
    }
}

/// Studio: the box centre must be in sight of the seed.
fn in_sight(seed: Vec3, at: Vec3, ray: &dyn Fn(Vec3, Vec3, f32) -> Option<f32>) -> bool {
    let d = at - seed;
    let len = d.length();
    len < 1e-6 || ray(seed, d / len, len).is_none()
}

/// Studio: nothing new inside the current box; else the union when
/// it's smaller than both boxes together, else the new box.
fn commit(
    cur: (Vec3, Vec3),
    new: (Vec3, Vec3),
    seed: Vec3,
    ray: &dyn Fn(Vec3, Vec3, f32) -> Option<f32>,
) -> Option<(Vec3, Vec3)> {
    if cur.0.cmple(new.0).all() && new.1.cmple(cur.1).all() {
        return None;
    }
    if !in_sight(seed, (new.0 + new.1) * 0.5, ray) {
        return None;
    }
    let u = (cur.0.min(new.0), cur.1.max(new.1));
    if volume(u.0, u.1) < volume(cur.0, cur.1) + volume(new.0, new.1) && in_sight(seed, (u.0 + u.1) * 0.5, ray) {
        return Some(u);
    }
    Some(new)
}

/// Studio's world ray for the probe (Studio, the region's 0x700
/// filter) over the editor scene, with the runtime's ray rules
/// (runtime_ext.rs cast_swept, plain rays): CanQuery only counts once
/// CanCollide is off; stored collision pieces, then the mesh, then the box
/// for MeshParts and unions; exact balls, cylinders and wedges. `skip`
/// names the parts the ray passes through, asked once their box is hit.
pub fn world_ray(
    d: &roblox_editor_core::doc::Document,
    scene: &roblox_editor_render::scene::Scene,
    o: Vec3,
    dir: Vec3,
    len: f32,
    skip: &dyn Fn(&roblox_editor_render::scene::ScenePart) -> bool,
) -> Option<f32> {
    let cast = WorldCast { doc: d, scene, origin: o, dir, len };
    let mut best: Option<f32> = None;
    scene.raycast_candidates(o, dir, len, |idx, sp, cur_max_t| {
        let Some(t) = cast.distance(idx, sp, cur_max_t, skip) else { return cur_max_t };
        if best.is_none_or(|b| t < b) {
            best = Some(t);
        }
        t
    });
    best
}

/// Test a candidate already visited by the scene tree, with the same query
/// flags, bounds and collision fidelity as a world ray. The index comes
/// from the current raycast visitor and the distance is in studs.
pub fn candidate_ray(
    doc: &roblox_editor_core::doc::Document,
    scene: &roblox_editor_render::scene::Scene,
    index: usize,
    origin: Vec3,
    dir: Vec3,
    len: f32,
) -> Option<f32> {
    let sp = scene.parts.get(index)?;
    WorldCast { doc, scene, origin, dir, len }.distance(index, sp, len, &|_| false)
}

struct WorldCast<'a> {
    doc: &'a roblox_editor_core::doc::Document,
    scene: &'a roblox_editor_render::scene::Scene,
    origin: Vec3,
    dir: Vec3,
    len: f32,
}

impl WorldCast<'_> {
    fn distance(
        &self,
        idx: usize,
        sp: &roblox_editor_render::scene::ScenePart,
        cur_max_t: f32,
        skip: &dyn Fn(&roblox_editor_render::scene::ScenePart) -> bool,
    ) -> Option<f32> {
        use rbx_dom_weak::types::Variant;
        let (d, scene, o, dir, len) = (self.doc, self.scene, self.origin, self.dir, self.len);
        let ray = roblox_editor_core::math::Ray { origin: o, dir };
        if let Some(b) = scene.bounds.get(idx) {
            let oc = b.truncate() - o;
            let along = oc.dot(dir);
            if oc.length_squared() - along * along > b.w * b.w || along < -b.w || along - b.w > cur_max_t {
                return None;
            }
        }
        let collide = !matches!(d.prop(sp.r, "CanCollide"), Some(Variant::Bool(false)));
        let query = !matches!(d.prop(sp.r, "CanQuery"), Some(Variant::Bool(false)));
        if (!query && !collide) || skip(sp) {
            return None;
        }
        let class = d.class_of(sp.r)?;
        let xf = roblox_editor_render::scene::xform_of(d, sp.r)?;
        let size = sp.size;
        let mesh_class = class == "MeshPart" || roblox_editor_core::doc::is_a(&class, "PartOperation");
        let t = if mesh_class {
            let fidelity = roblox_editor_physics::physics_mesh::fidelity(d, sp.r);
            let pieces = match roblox_editor_physics::physics_mesh::of_part(d, sp.r) {
                Some(roblox_editor_physics::physics_mesh::Geometry::Pieces(p)) if fidelity != Some(roblox_editor_physics::physics_mesh::FIDELITY_BOX) => Some(p),
                _ => None,
            };
            if let Some(p) = pieces {
                let initial = roblox_editor_render::scene::vec3_of(d.prop(sp.r, "InitialSize"))
                    .or_else(|| roblox_editor_render::scene::vec3_of(d.prop(sp.r, "MeshSize")))
                    .filter(|v| v.max_element() > 0.0)
                    .unwrap_or(size);
                let scale = roblox_editor_physics::physics_mesh::scale(initial, size);
                if ray.hit_obb(&xf, size).is_none() {
                    return None;
                }
                roblox_editor_physics::physics_mesh::ray(&p, &xf, scale, o, dir, len).map(|h| h.0)
            } else {
                let id = if class == "MeshPart" {
                    roblox_editor_render::scene::content_string(d.prop(sp.r, "MeshId"))
                } else {
                    roblox_editor_core::mesh::union_mesh(d, sp.r).map(|m| m.id)
                };
                let gxf = match &id {
                    Some(id) => roblox_editor_core::math::Xform { pos: xf.pos + xf.rot * (roblox_editor_core::mesh_bvh::union_offset(id) * size), rot: xf.rot },
                    None => xf,
                };
                if fidelity == Some(roblox_editor_physics::physics_mesh::FIDELITY_BOX) {
                    ray.enter_obb(&gxf, size)
                } else {
                    if ray.hit_obb(&gxf, size).is_none() {
                        return None;
                    }
                    match id.as_deref().filter(|i| !i.is_empty()).and_then(roblox_editor_core::mesh_bvh::for_mesh) {
                        Some(bvh) => {
                            let inv = gxf.rot.transpose();
                            let s = size.max(Vec3::splat(1e-4));
                            bvh.ray_normal((inv * (o - gxf.pos)) / s, (inv * dir) / s).map(|h| h.0)
                        }
                        None => ray.enter_obb(&gxf, size),
                    }
                }
            }
        } else {
            let kind = roblox_editor_physics::query_shapes::kind_of(d, sp.r, &class);
            if kind == roblox_editor_physics::query_shapes::BOX {
                ray.enter_obb(&xf, size)
            } else {
                roblox_editor_physics::query_shapes::ray_part(&xf, size, kind, o, dir).map(|h| h.0)
            }
        };
        t.filter(|t| *t >= 0.0 && *t <= cur_max_t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fibonacci_directions_are_unit_and_span_the_sphere() {
        let d = directions();
        assert!((d[0] - Vec3::Y).length() < 1e-6);
        assert!((d[RAYS - 1] + Vec3::Y).length() < 1e-5);
        assert!(d.iter().all(|v| (v.length() - 1.0).abs() < 1e-5));
        // i = 1: y = 1 - 2/31, angle 2.39996.
        let y = 1.0 - 2.0 / 31.0;
        let r = (1.0f32 - y * y).sqrt();
        assert!((d[1] - Vec3::new(2.39996f32.sin() * r, y, 2.39996f32.cos() * r)).length() < 1e-6);
    }

    #[test]
    fn quartile_fences_drop_far_hits() {
        let mut hits: Vec<Vec3> = (0..30).map(|i| Vec3::new(10.0 + i as f32 * 0.1, 0.0, 0.0)).collect();
        hits.push(Vec3::new(250.0, 0.0, 0.0));
        let kept = filter(&hits, Vec3::ZERO);
        assert_eq!(kept.len(), 30);
    }

    #[test]
    fn room_detection_boxes_a_closed_room() {
        // A 40 x 20 x 30 room around the origin: every ray hits a wall.
        let ray = |o: Vec3, d: Vec3, len: f32| -> Option<f32> {
            let half = Vec3::new(20.0, 10.0, 15.0);
            let mut best = f32::MAX;
            for k in 0..3 {
                if d[k].abs() > 1e-6 {
                    let t = ((half[k] * d[k].signum()) - o[k]) / d[k];
                    if t > 0.0 { best = best.min(t); }
                }
            }
            (best <= len).then_some(best)
        };
        let mut p = EnvProbe::default();
        let mut frame = ProbeFrame::default();
        for i in 0..40 {
            frame = p.update(Vec3::new(1.0, 2.0, 3.0), Vec3::NEG_Z, 1.0 / 60.0, i as f64 / 60.0, 0, true, &ray);
            if !frame.tasks.is_empty() { break; }
        }
        assert_eq!(frame.tasks, vec![Task::Face(0)]);
        assert!(p.has_box());
        assert!(p.min.cmple(Vec3::new(-15.0, -9.0, -12.0)).all() && p.max.cmpge(Vec3::new(15.0, 9.0, 12.0)).all(), "{:?} {:?}", p.min, p.max);
    }

    #[test]
    fn capture_then_blend_then_swap() {
        let ray = |_: Vec3, _: Vec3, len: f32| -> Option<f32> { (5.0 <= len).then_some(5.0) };
        let mut p = EnvProbe::default();
        let mut tasks = Vec::new();
        let mut swapped = false;
        for i in 0..2000 {
            let f = p.update(Vec3::ZERO, Vec3::NEG_Z, 1.0 / 60.0, i as f64 / 60.0, 0, true, &ray);
            tasks.extend(f.tasks);
            if f.swap { swapped = true; break; }
        }
        assert_eq!(tasks, capture_tasks());
        assert!(swapped);
    }
}
