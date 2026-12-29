//! Which reflected views have to be drawn again. A mirror's picture also
//! depends on things its own request doesn't show: parts, shadows, lamps and
//! the light grids. Each change is kept as the space whose surfaces can look
//! different after it, and only the views that see that space are drawn
//! again. Every space holds all the points a change can reach, never fewer,
//! so a kept picture is the one a new draw would give.

use std::hash::{Hash, Hasher};

use glam::{Vec3, Vec4};
use rbx_dom_weak::types::Ref;
use rustc_hash::{FxHashMap, FxHashSet};

use super::super::super::{may_cast, raw_sphere, sphere_visible_rel, Globals, InstanceRaw, LightRaw, Mesh, StaticLayout};
use super::participates;
use crate::sun_shadow::{Cascade, TexelRect, CASCADES};

/// A static instance came, went or looks different.
pub(in crate::render) struct Edit {
    pub ball: Ball,
    /// A reflected view draws it.
    pub shows: bool,
    /// Its shadow changes with it.
    pub casts: bool,
}

/// How long the shadow of a caster is taken to be where only the map's own
/// tile ends it: beyond everything a scene holds.
const ENDLESS: f32 = 1.0e5;
/// Studs beside a changed voxel that can read it: the shaders move a point
/// out along its normal and blend with the next voxel, and a voxel of the
/// direction field is two of these.
const VOXEL: f32 = 4.0;
const VOXEL_REACH: f32 = 4.0 * VOXEL;
/// Texels a lamp's shadow is blurred over (lshadow_blur_kernel), with the
/// neighbour a bilinear read adds.
const LAMP_BLUR_TEXELS: f32 = 5.0;

pub(in crate::render) type Ball = (Vec3, f32);

/// The hull of a few points, widened by a radius.
struct Space {
    at: Vec<Vec3>,
    radius: f32,
    /// Only light and shade change there, on the surfaces it touches.
    /// Otherwise a surface itself came, went or looks different.
    shade: bool,
}

impl Space {
    fn seen(&self, planes: &[Vec4; 5], eye: Vec3) -> bool {
        planes.iter().all(|p| self.at.iter().any(|&v| p.truncate().dot(v - eye) + p.w >= -self.radius))
    }

    /// The part of the space in the view can touch one of its surfaces.
    fn touches(&self, planes: &[Vec4; 5], eye: Vec3, surfaces: &[Surface]) -> bool {
        let [a, b] = match self.at[..] {
            [a] => [a, a],
            [a, b] => {
                // Keep the stretch within reach of the view.
                let (mut from, mut to) = (0f32, 1f32);
                for p in planes {
                    let [da, db] = [a, b].map(|v| p.truncate().dot(v - eye) + p.w + self.radius);
                    if da < 0.0 && db >= 0.0 { from = from.max(da / (da - db)); }
                    if db < 0.0 && da >= 0.0 { to = to.min(da / (da - db)); }
                }
                if from > to { return false; }
                [a.lerp(b, from), a.lerp(b, to)]
            }
            _ => return surfaces.iter().any(|s| s.meets_hull(&self.at, self.radius)),
        };
        surfaces.iter().any(|s| s.meets_line(a, b, self.radius))
    }
}

/// The box of a surface that a view can show.
#[derive(Clone, Copy)]
pub(super) struct Surface {
    centre: Vec3,
    axes: [Vec3; 3],
    half: Vec3,
    round: f32,
}

impl Surface {
    /// None when nothing bounds the corners: the pose decides.
    pub(super) fn of(meshes: &[Mesh], slot: usize, raw: &InstanceRaw) -> Option<Self> {
        let (lo, hi) = meshes.get(slot)?.screen_bounds()?;
        let size = Vec3::from_slice(&raw.size);
        let (mid, half) = ((lo + hi) * 0.5 * size, ((hi - lo) * 0.5 * size).abs());
        // (r0 to r2 are the matrix's rows)
        let rows = [raw.r0, raw.r1, raw.r2];
        let axes = [0, 1, 2].map(|k| Vec3::from_array(rows.map(|r| r[k])));
        let centre = Vec3::from_array(rows.map(|r| r[3])) + axes[0] * mid.x + axes[1] * mid.y + axes[2] * mid.z;
        // Leave room for rounding, as mesh_visible.
        let half = half + 64.0 * f32::EPSILON * (centre.abs() + half).max_element().max(1.0);
        Some(Self { centre, axes, half, round: half.length() })
    }

    pub(super) fn boxed(lo: Vec3, hi: Vec3) -> Self {
        let half = (hi - lo) * 0.5;
        Self { centre: (lo + hi) * 0.5, axes: [Vec3::X, Vec3::Y, Vec3::Z], half, round: half.length() }
    }

    pub(super) fn seen(&self, planes: &[Vec4; 5], eye: Vec3) -> bool {
        sphere_visible_rel(planes, eye, self.centre, self.round)
    }

    fn meets_line(&self, a: Vec3, b: Vec3, radius: f32) -> bool {
        let (rel, along) = (a - self.centre, b - a);
        let t = (-rel.dot(along) / along.length_squared().max(1e-12)).clamp(0.0, 1.0);
        let reach = self.round + radius;
        if (rel + along * t).length_squared() > reach * reach { return false; }
        let (mut from, mut to) = (0f32, 1f32);
        for (axis, half) in self.axes.iter().zip(self.half.to_array()) {
            let (at, step, half) = (axis.dot(rel), axis.dot(along), half + radius);
            if step.abs() < 1e-9 {
                if at.abs() > half { return false; }
                continue;
            }
            let (x, y) = ((-half - at) / step, (half - at) / step);
            from = from.max(x.min(y));
            to = to.min(x.max(y));
        }
        from <= to
    }

    fn meets_hull(&self, points: &[Vec3], radius: f32) -> bool {
        self.axes.iter().zip(self.half.to_array()).all(|(axis, half)| {
            let (lo, hi) = points.iter().map(|&p| axis.dot(p - self.centre))
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
            lo <= half + radius && hi >= -half - radius
        })
    }
}

fn corners(lo: Vec3, hi: Vec3) -> impl Iterator<Item = Vec3> {
    (0..8).map(move |i| Vec3::new(
        if i & 1 == 0 { lo.x } else { hi.x },
        if i & 2 == 0 { lo.y } else { hi.y },
        if i & 4 == 0 { lo.z } else { hi.z },
    ))
}

/// What a lamp's shadow faces were last drawn for besides their casters.
#[derive(Clone, Copy, PartialEq)]
struct Lamp {
    place: crate::lshadow::Place,
    softness: u32,
}

/// One lamp of the shadow pass.
pub(in crate::render) struct LampAt {
    pub slot: usize,
    pub pos: Vec3,
    pub reach: f32,
    pub place: crate::lshadow::Place,
    pub face_px: u32,
    pub softness: u32,
}

/// A moving caster as the shadow maps see it, with its bounding sphere.
type Casters = FxHashMap<u64, Ball>;

#[derive(Default)]
pub(in crate::render) struct Damage {
    /// Whether any picture is kept that a change could make wrong.
    active: bool,
    spaces: Vec<Space>,
    /// First and last changed voxel of the light grid and of the parts'
    /// light occupancy, placed once the frame's origins are known.
    grid: Vec<([usize; 3], [usize; 3])>,
    blocked: Option<([usize; 3], [usize; 3])>,
    occupancy: Vec<u8>,
    /// Texture slots with new contents since the last picture and, of
    /// these, the ones the shadow pass has not seen yet.
    pub(super) textures: FxHashSet<usize>,
    new_textures: FxHashSet<usize>,
    lights: Vec<LightRaw>,
    casters: Casters,
    /// Changed casters each sun map and each lamp has yet to be drawn with.
    sun_waits: [Vec<Ball>; CASCADES],
    /// Whether each sun map was last drawn whole.
    sun_whole: [bool; CASCADES],
    lamp_waits: FxHashMap<usize, Vec<Ball>>,
    lamps: FxHashMap<usize, Lamp>,
    changed: Vec<Ball>,
    lamps_seen: bool,
    sun: Option<([[[f32; 4]; 4]; 4], [[f32; 4]; 4], [[f32; 4]; 4])>,
    /// Grass chunks and the size of their blades in the nearest sun maps.
    grass: (bool, u64, u32),
    /// Counts the changes that a picture without a place in the world has
    /// to follow (wet_planar.rs), and never stands still for one.
    pub(super) revision: u64,
    /// Counts every redraw a change asked for, and each view's last one.
    count: u64,
    views: FxHashMap<Ref, u64>,
}

impl Damage {
    /// Start a frame. Without a kept picture there is nothing to track.
    pub(in crate::render) fn begin(&mut self, kept: bool) {
        if !kept && self.active {
            *self = Self { count: self.count, revision: self.revision, ..Self::default() };
        }
        self.active = kept;
    }

    pub(in crate::render) fn active(&self) -> bool { self.active }

    pub(in crate::render) fn ball(&mut self, centre: Vec3, radius: f32) {
        if self.active { self.spaces.push(Space { at: vec![centre], radius, shade: false }); }
    }

    /// A lamp's light changes within a ball.
    pub(in crate::render) fn shine(&mut self, centre: Vec3, radius: f32) {
        if self.active { self.spaces.push(Space { at: vec![centre], radius, shade: true }); }
    }

    fn bounds(&mut self, lo: Vec3, hi: Vec3, radius: f32, shade: bool) {
        self.spaces.push(Space { at: corners(lo, hi).collect(), radius, shade });
    }

    pub(in crate::render) fn terrain(&mut self, lo: Vec3, hi: Vec3) {
        self.revision += 1;
        if !self.active { return; }
        self.bounds(lo, hi, 0.0, false);
        self.caster(((lo + hi) * 0.5, (hi - lo).length() * 0.5));
    }

    pub(in crate::render) fn texture(&mut self, slot: usize) {
        self.revision += 1;
        if self.active { self.new_textures.insert(slot); }
    }

    pub(in crate::render) fn grid(&mut self, copies: impl Iterator<Item = ([usize; 3], [usize; 3])>) {
        // The layers past the grid hold the lamps' directions. Their voxels
        // are always sent with the light of the same place.
        let top = crate::lightgrid::dims()[1];
        if self.active { self.grid.extend(copies.filter(|(lo, _)| lo[1] < top)); }
    }

    /// The parts' light occupancy is written whole. Only the voxels that
    /// differ can block a lamp that shone before, or the other way round.
    pub(in crate::render) fn occupancy(&mut self, data: &[u8]) {
        if !self.active {
            self.occupancy = Vec::new();
            return;
        }
        let [nx, ny, _] = crate::lightocc::dims();
        let known = self.occupancy.len() == data.len();
        let mut hit = self.blocked;
        let mut add = |i: usize| {
            let v = [i % nx, i / nx % ny, i / (nx * ny)];
            let (lo, hi) = hit.get_or_insert((v, v));
            for k in 0..3 {
                lo[k] = lo[k].min(v[k]);
                hi[k] = hi[k].max(v[k]);
            }
        };
        if known {
            for (row, (a, b)) in self.occupancy.chunks(nx).zip(data.chunks(nx)).enumerate() {
                if a == b { continue; }
                (0..a.len()).filter(|&x| a[x] != b[x]).for_each(|x| add(row * nx + x));
            }
        } else {
            add(0);
            add(data.len().max(1) - 1);
        }
        self.blocked = hit;
        self.occupancy.clear();
        self.occupancy.extend_from_slice(data);
    }

    /// The lamps a surface can be lit by, as the shaders have them now.
    pub(in crate::render) fn lights(&mut self, now: &[LightRaw], changed: bool) {
        self.revision += u64::from(changed);
        if !self.active || bytemuck::cast_slice::<_, u8>(&self.lights) == bytemuck::cast_slice::<_, u8>(now) { return; }
        let bits = |l: &LightRaw| -> [u32; 24] { bytemuck::cast(*l) };
        let mut count = FxHashMap::<[u32; 24], i32>::default();
        self.lights.iter().for_each(|l| *count.entry(bits(l)).or_default() -= 1);
        now.iter().for_each(|l| *count.entry(bits(l)).or_default() += 1);
        for (light, _) in count.into_iter().filter(|&(_, n)| n != 0) {
            let l: LightRaw = bytemuck::cast(light);
            self.shine(Vec3::from_slice(&l.pos_range), crate::light_cells::reach(&l));
        }
        self.lights.clear();
        self.lights.extend_from_slice(now);
    }

    /// A caster that stays in place changed, came or went.
    fn caster(&mut self, ball: Ball) {
        if self.active { self.changed.push(ball); }
    }

    /// Static instances that changed in place, before and after.
    pub(in crate::render) fn statics(&mut self, st: &mut StaticLayout, reposed: &FxHashSet<usize>) {
        let dirty = std::mem::take(&mut st.planar_dirty);
        if !self.active { return; }
        for Edit { ball, shows, casts } in dirty {
            if shows { self.ball(ball.0, ball.1); }
            if casts { self.caster(ball); }
        }
        let textures = std::mem::take(&mut self.new_textures);
        for b in st.batches.iter().filter(|b| reposed.contains(&b.key.0) || textures.contains(&b.key.1)) {
            for i in b.start as usize..(b.start + b.count) as usize {
                let raw = &st.raw[i];
                if raw.size[0] <= 0.0 { continue; }
                let (centre, radius) = raw_sphere(raw, st.radii[i]);
                // (as reposed_still_casters)
                let ball = (centre, radius * 1.01);
                if participates(raw) { self.ball(ball.0, ball.1); }
                if may_cast(raw) { self.caster(ball); }
            }
        }
        self.new_textures = textures;
    }

    /// The moving casters this frame's shadow maps are drawn with.
    pub(in crate::render) fn movers<'a>(
        &mut self, meshes: &[Mesh], list: impl Iterator<Item = (&'a (usize, usize), &'a InstanceRaw, f32, bool)>,
    ) {
        if !self.active { return; }
        let mut now = Casters::default();
        for (key, raw, radius, cutout) in list {
            if !may_cast(raw) { continue; }
            let ball = raw_sphere(raw, radius);
            let mut h = rustc_hash::FxHasher::default();
            key.0.hash(&mut h);
            meshes.get(key.0).map_or(0, |m| m.pose).hash(&mut h);
            if cutout {
                key.1.hash(&mut h);
                h.write(bytemuck::bytes_of(raw));
                if self.new_textures.contains(&key.1) { self.changed.push(ball); }
            } else {
                h.write(bytemuck::bytes_of(&[raw.r0, raw.r1, raw.r2, raw.size]));
            }
            // Two alike in one place change the maps like one of them.
            now.insert(h.finish(), ball);
        }
        let old = std::mem::take(&mut self.casters);
        self.changed.extend(old.iter().filter(|(k, _)| !now.contains_key(k)).map(|(_, b)| *b));
        self.changed.extend(now.iter().filter(|(k, _)| !old.contains_key(k)).map(|(_, b)| *b));
        self.casters = now;
        self.textures.extend(self.new_textures.drain());
        for wait in &mut self.sun_waits { wait.extend_from_slice(&self.changed); }
    }

    /// The sun maps drawn this frame take in the casters that waited.
    /// `sides` are the texels the maps' tiles really have, `areas` the part
    /// of each that is drawn.
    pub(in crate::render) fn sun_drawn(
        &mut self, cascades: &[Cascade; CASCADES], due: &[bool; CASCADES], sides: [u32; CASCADES],
        areas: &[Option<TexelRect>; CASCADES], grass: (bool, u64, u32),
    ) {
        if !self.active { return; }
        if std::mem::replace(&mut self.grass, grass) != grass {
            for (wait, c) in self.sun_waits.iter_mut().zip(cascades).take(2) {
                let (centre, side, _) = c.receivers(1);
                wait.push((centre, side * std::f32::consts::SQRT_2));
            }
        }
        for (i, c) in cascades.iter().enumerate().filter(|(i, _)| due[*i]) {
            let (centre, side, blur) = c.receivers(sides[i]);
            let whole = areas[i] == Some(TexelRect::all(sides[i]));
            if !(std::mem::replace(&mut self.sun_whole[i], whole) && whole) {
                // Any caster may have been left out before, or is now.
                let radius = if i + 1 == CASCADES { f32::INFINITY } else { side * 3f32.sqrt() };
                self.spaces.push(Space { at: vec![centre], radius, shade: true });
            }
            let long = if i + 1 == CASCADES { ENDLESS } else { 2.0 * side };
            let mut waits = std::mem::take(&mut self.sun_waits[i]);
            for (at, radius) in waits.drain(..) {
                let radius = radius + blur;
                // Where the caster's line along the light passes the centre.
                let off = (at - centre).reject_from_normalized(c.travel);
                if off.length() > side * std::f32::consts::SQRT_2 + radius { continue; }
                let mid = centre + off;
                self.spaces.push(Space { at: vec![mid - c.travel * long, mid + c.travel * long], radius, shade: true });
            }
            self.sun_waits[i] = waits;
        }
    }

    /// The lamps' shadow pass: which casters changed within their reach and
    /// which lamps were drawn again. `drawn` says of one whether every face had all
    /// its meshes and textures, or is drawn again later.
    pub(in crate::render) fn lamps(&mut self, lamps: &[LampAt], drawn: impl Fn(usize) -> Option<bool>) {
        if !self.active {
            return;
        }
        let present: FxHashSet<usize> = lamps.iter().map(|l| l.slot).collect();
        self.lamp_waits.retain(|slot, _| present.contains(slot));
        self.lamps.retain(|slot, _| present.contains(slot));
        for l in lamps {
            let near = self.changed.iter().filter(|(c, r)| (*c - l.pos).length() <= l.reach + r);
            let waits = self.lamp_waits.entry(l.slot).or_default();
            waits.extend(near);
            self.lamps_seen = true;
            let Some(finished) = drawn(l.slot) else { continue };
            let now = Lamp { place: l.place, softness: l.softness };
            if self.lamps.insert(l.slot, now) != Some(now) {
                self.spaces.push(Space { at: vec![l.pos], radius: l.reach, shade: true });
            } else {
                // A face spans 93 degrees, so its corners are sqrt(3) as far.
                let blur = l.reach * 2.0 * 3f32.sqrt() * LAMP_BLUR_TEXELS / l.face_px.max(1) as f32;
                for &(at, radius) in waits.iter() {
                    self.spaces.push(behind(l.pos, l.reach, at - radius, at + radius, blur));
                }
            }
            if finished { waits.clear(); }
        }
    }

    /// The shadow maps are encoded. A frame without the lamps' pass leaves
    /// its casters to the next one.
    pub(in crate::render) fn end(&mut self) {
        if !std::mem::take(&mut self.lamps_seen) {
            for wait in self.lamp_waits.values_mut() { wait.extend_from_slice(&self.changed); }
        }
        self.changed.clear();
    }

    /// Brings every view up to date with what changed since the last
    /// pictures. Whether any of them has to be drawn again.
    /// `surfaces` lists what a view can show, or None when that isn't known.
    pub(super) fn settle<'a>(
        &mut self, base: &Globals, views: impl Iterator<Item = (Ref, Vec3, &'a [Vec4; 5])>,
        mut surfaces: impl FnMut(Ref, &mut dyn FnMut(Option<[&[Surface]; 2]>)),
    ) -> bool {
        let origin = Vec3::from_slice(&base.lightgrid);
        for (lo, hi) in std::mem::take(&mut self.grid) {
            let at = |v: [usize; 3], end: f32| (origin + Vec3::from_array(v.map(|v| v as f32 + end))) * VOXEL;
            self.bounds(at(lo, 0.0), at(hi, 1.0), VOXEL_REACH, true);
        }
        let voxel = base.lightocc[3];
        if let Some((lo, hi)) = self.blocked.take().filter(|_| voxel > 0.0) {
            let origin = Vec3::from_slice(&base.lightocc);
            let [lo, hi] = [(lo, 0.0), (hi, 1.0)].map(|(v, end)| (origin + Vec3::from_array(v.map(|v| v as f32 + end))) * voxel);
            // Only the lamps without a shadow map are marched to.
            for l in self.lights.iter().filter(|l| l.extra[2] > 0.5 && l.extra[3] < 0.0) {
                let (pos, reach) = (Vec3::from_slice(&l.pos_range), crate::light_cells::reach(l));
                if (pos.clamp(lo, hi) - pos).length() > reach { continue; }
                // The march starts and ends some voxels off its two points
                // and a SurfaceLight's rays leave from all over its face.
                let wide = voxel * 3.0 + l.surface_u[3].hypot(l.surface_v[3]);
                self.spaces.push(behind(pos, reach, lo - wide, hi + wide, wide));
            }
        }
        let sun = (base.sun_casc, base.sun_sphere, base.sun_rect);
        if let Some((casc, sphere, rect)) = self.sun.replace(sun).filter(|s| *s != sun) {
            for i in 0..CASCADES {
                if casc[i] == sun.0[i] && sphere[i] == sun.1[i] && rect[i] == sun.2[i] { continue; }
                for s in [sphere[i], sun.1[i]] {
                    // (what no nearer map holds reads the last one)
                    let radius = if i + 1 == CASCADES { f32::INFINITY } else { s[3].sqrt() };
                    self.spaces.push(Space { at: vec![Vec3::from_slice(&s)], radius, shade: true });
                }
            }
        }
        self.textures.extend(self.new_textures.iter().copied());
        let mut any = false;
        let mut kept = FxHashMap::default();
        for (id, eye, planes) in views {
            let last = self.views.get(&id).copied();
            let mut hit = last.is_none();
            let mut shades = false;
            for s in &self.spaces {
                if hit { break; }
                if !s.seen(planes, eye) { continue; }
                hit = !s.shade || s.radius == f32::INFINITY;
                shades = true;
            }
            if !hit && shades {
                surfaces(id, &mut |list| hit = list.is_none_or(|list| {
                    self.spaces.iter().any(|s| s.seen(planes, eye) && list.iter().any(|list| s.touches(planes, eye, list)))
                }));
            }
            any |= hit;
            kept.insert(id, if hit { self.count += 1; self.count } else { last.unwrap_or_default() });
        }
        self.views = kept;
        self.spaces.clear();
        any
    }

    pub(super) fn view(&self, id: Ref) -> u64 {
        self.views.get(&id).copied().unwrap_or_default()
    }
}

/// Where a lamp at `pos` can be blocked by what is in a box: the box seen
/// from the lamp, out to its reach. The blur can also change the shade of
/// surfaces before the box, so it starts at the lamp.
fn behind(pos: Vec3, reach: f32, lo: Vec3, hi: Vec3, wide: f32) -> Space {
    let nearest = (pos.clamp(lo, hi) - pos).length();
    if nearest <= 1e-3 * reach { return Space { at: vec![pos], radius: reach, shade: true }; }
    let far = (reach / nearest).max(1.0);
    let mut at = vec![pos];
    at.extend(corners(lo, hi).map(|c| pos + (c - pos) * far));
    Space { at, radius: wide, shade: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A view from the origin along +X with a right angle between its sides.
    fn ahead() -> [Vec4; 5] {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        [
            Vec4::new(s, 0.0, s, 0.0), Vec4::new(s, 0.0, -s, 0.0),
            Vec4::new(s, s, 0.0, 0.0), Vec4::new(s, -s, 0.0, 0.0), Vec4::new(1.0, 0.0, 0.0, -0.1),
        ]
    }

    #[test]
    fn only_the_views_that_see_a_change_are_drawn_again() {
        let mut d = Damage::default();
        let base: Globals = bytemuck::Zeroable::zeroed();
        let planes = ahead();
        let id = Ref::new();
        let settle = |d: &mut Damage| d.settle(&base, [(id, Vec3::ZERO, &planes)].into_iter(), |_, with| with(None));
        d.begin(true);
        assert!(settle(&mut d), "a new view");
        assert!(!settle(&mut d), "nothing changed");
        d.ball(-Vec3::X * 9.0, 2.0);
        assert!(!settle(&mut d), "behind the view");
        d.ball(Vec3::X * 9.0, 2.0);
        assert!(settle(&mut d));
        // A lamp's shadow reaches past the caster, not beside it.
        d.spaces.push(behind(Vec3::new(-10.0, 0.0, 0.0), 40.0, Vec3::new(-6.0, -0.5, -0.5), Vec3::new(-5.0, 0.5, 0.5), 0.0));
        assert!(settle(&mut d), "the shadow falls into the view");
        d.spaces.push(behind(Vec3::new(-10.0, 0.0, 0.0), 40.0, Vec3::new(-16.0, -0.5, -0.5), Vec3::new(-15.0, 0.5, 0.5), 0.0));
        assert!(!settle(&mut d), "the shadow falls the other way");
        // A shadow that crosses the view in the air shades nothing.
        let floor = [Surface::boxed(Vec3::new(0.0, -3.0, -50.0), Vec3::new(50.0, -2.0, 50.0))];
        let mut lit = |d: &mut Damage, x: f32, to: f32| {
            d.spaces.push(Space { at: vec![Vec3::new(x, 90.0, 0.0), Vec3::new(x, to, 0.0)], radius: 0.5, shade: true });
            d.settle(&base, [(id, Vec3::ZERO, &planes)].into_iter(), |_, with| with(Some([&floor, &[]])))
        };
        assert!(lit(&mut d, 20.0, -90.0));
        assert!(!lit(&mut d, 20.0, 0.0), "above the floor");
        assert!(!lit(&mut d, 60.0, -90.0), "beside the floor");
    }
}
