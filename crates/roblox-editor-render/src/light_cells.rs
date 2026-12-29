//! Local lights listed per world cell, so a surface walks only the lights
//! that can reach it instead of every light in the frame (shader.wgsl
//! `light_span`). Studio's Future lighting clusters its lights in a froxel
//! grid; Roblox editor uses three nested cascades:
//! - Cascade 0 (near): up to 24 studs per cell, finer for compact groups.
//! - Cascade 1 (mid): the original near edge on smaller refined pages,
//!   twice the near edge on dense pages, otherwise 160 studs. Lists
//!   only lights whose reach extends past Cascade 0.
//! - Cascade 2 (far): a coarse grid fitted to the tight world AABB of any
//!   remaining light whose reach extends past Cascade 1.
//!
//! Any surface outside all three cascades is guaranteed out of every light's
//! reach and returns an empty span (0 lights walked). Only if total listings
//! exceed `LIGHT_CELL_MAX_ENTRIES` does the buffer write a disabled header
//! and fall back to walking every light.
//!
//! The buffer (`light_cells` in shader.wgsl, u32 words):
//! - Header (`HEADER = 28` words):
//!   - 0..3: Cascade 0 origin (f32 bits), 3: Cascade 0 cell size (f32 bits;
//!     0 = grid disabled, walk every light), 4..7: Cascade 0 dims, 7: `cull_base`.
//!   - 8..11: Cascade 1 origin (f32 bits), 11: Cascade 1 cell size (f32 bits;
//!     0 = no lights past Cascade 0), 12..15: Cascade 1 dims, 15: `starts1`.
//!   - 16..19: Cascade 2 origin (f32 bits), 19: `starts2` (0 = no lights past
//!     Cascade 1), 20..23: Cascade 2 inverse cell size per axis (f32 bits),
//!     23: `indices_start`, 24..27: Cascade 2 dims, 27: cull rows addressed by light.
//! - Cascade 0 start table (`n0 + 1` words at offset `HEADER`), followed by
//!   Cascade 1 start table (`n1 + 1` words at `starts1`, when active) and
//!   Cascade 2 start table (`n2 + 1` words at `starts2`, when active).
//! - Concatenated light indices starting at `indices_start`.
//! - Concatenated cull records starting at `cull_base` (`CULL_WORDS` f32s per
//!   light or listing, indexed using word 27: centre, reach, cone axis and
//!   cosine; shader.wgsl `light_culled`).

use crate::render::{LightRaw, UNIFORM_MAX_LIGHTS};
use roblox_editor_core::mech::{
    LIGHT_CELL_DIMS, LIGHT_CELL_FAR_DIMS, LIGHT_CELL_MAX_ENTRIES, LIGHT_CELL_MID_DIMS, LIGHT_CELL_MID_STUDS,
    LIGHT_CELL_MOTION_STUDS, LIGHT_CELL_STUDS,
};

pub const HEADER: usize = 28;
/// Words per cull record.
pub const CULL_WORDS: usize = 8;

fn cell_count(dims: [usize; 3]) -> usize {
    dims[0] * dims[1] * dims[2]
}

/// The buffer's maximum size in words: header, all three cascades' start
/// tables, indices and their cull records.
pub fn capacity_words() -> usize {
    HEADER
        + (cell_count(LIGHT_CELL_DIMS) + 1)
        + (cell_count(LIGHT_CELL_MID_DIMS) + 1)
        + (cell_count(LIGHT_CELL_FAR_DIMS) + 1)
        + (1 + CULL_WORDS) * LIGHT_CELL_MAX_ENTRIES
}

/// A header that turns the grid off (every surface walks every light).
pub fn disabled() -> [u32; HEADER] {
    [0; HEADER]
}

/// Inputs to cell membership and the packed per-light culling records.
/// Radiance and the shadow slot only affect shading.
pub(crate) fn same_bounds(a: &LightRaw, b: &LightRaw) -> bool {
    a.pos_range.map(f32::to_bits) == b.pos_range.map(f32::to_bits)
        && a.dir.map(f32::to_bits) == b.dir.map(f32::to_bits)
        && a.color[3] == b.color[3]
        && a.surface_u[3] == b.surface_u[3]
        && a.surface_v[3] == b.surface_v[3]
}

/// How far a light reaches from its position: its Range, and a
/// SurfaceLight lights from anywhere on its face (shader.wgsl light_point).
pub(crate) fn reach(l: &LightRaw) -> f32 {
    let mut r = l.pos_range[3];
    if l.color[3] > 1.5 {
        r += (l.surface_u[3] * l.surface_u[3] + l.surface_v[3] * l.surface_v[3]).sqrt();
    }
    r
}

/// The first two modes can reject a lamp behind the surface. Sphere
/// records defer facing and cone tests to the shader's live LightRaw.
#[derive(Clone, Copy, PartialEq)]
enum Cull {
    Facing,
    Spot([f32; 4]),
    Panel([f32; 4]),
    Sphere,
}

#[derive(Clone, Copy, PartialEq)]
struct Bound {
    pos: [f32; 3],
    radius: f32,
    cull: Cull,
}

impl Bound {
    fn exact(light: &LightRaw) -> Self {
        let [x, y, z, _] = light.pos_range;
        let cull = if light.color[3] > 1.5 {
            let [dx, dy, dz, _] = light.dir;
            Cull::Panel([dx, dy, dz, light.pos_range[3]])
        } else if light.color[3] > 0.5 {
            Cull::Spot(light.dir)
        } else {
            Cull::Facing
        };
        Self { pos: [x, y, z], radius: reach(light), cull }
    }

    /// A hit keeps the original centre and radius, so successive small
    /// movements cannot drift out of the sphere used to build the lists.
    fn update(&mut self, mut live: Self) -> bool {
        if *self == live {
            return false;
        }
        if self.radius > 0.0 && live.radius > 0.0 {
            let room = f64::from(self.radius) - f64::from(live.radius);
            let delta = glam::DVec3::from_array(self.pos.map(f64::from)) - glam::DVec3::from_array(live.pos.map(f64::from));
            let d2 = delta.length_squared();
            if self.cull == Cull::Sphere && room >= 0.0 && d2 <= room * room {
                return false;
            }
            if self.pos == live.pos && self.radius == live.radius {
                // A turning spot can still use the exact facing test.
                if matches!(live.cull, Cull::Spot(_)) {
                    if self.cull == Cull::Facing {
                        return false;
                    }
                    live.cull = Cull::Facing;
                } else if matches!(live.cull, Cull::Panel(_)) && matches!(self.cull, Cull::Panel(_)) {
                    // A turning panel retains its unrestricted sphere until another rebuild.
                    live.cull = Cull::Sphere;
                }
            } else {
                // Allow overlapping movement margins. A teleport or a
                // large reorder gets tight bounds at the new position.
                let span = 2.0 * f64::from(LIGHT_CELL_MOTION_STUDS);
                if room.abs() <= span && d2 <= span * span {
                    live.radius += LIGHT_CELL_MOTION_STUDS;
                    live.cull = Cull::Sphere;
                }
            }
        }
        *self = live;
        true
    }

    /// All shader paths reject SurfaceLight samples behind the emitting face.
    /// On the rear side of axis i the largest component of a forward unit
    /// vector is the length of that axis projected into the emitter's plane.
    /// Leave the whole half diagonal of the face, the existing sphere padding,
    /// and rounding space for the source offset in world coordinates.
    fn extents(self, padded: f32) -> ([f32; 3], [f32; 3]) {
        let mut lower = [padded; 3];
        let mut upper = lower;
        if let Cull::Panel([x, y, z, range]) = self.cull {
            let axis = [x, y, z];
            let norm = x * x + y * y + z * z;
            if norm.is_normal() {
                for i in 0..3 {
                    let a = axis[(i + 1) % 3];
                    let b = axis[(i + 2) % 3];
                    let scale = ((a * a + b * b) / norm).sqrt();
                    let margin = self.pos[i].abs() * f32::EPSILON;
                    let rear = (padded - range * (1.0 - scale) + margin).min(padded);
                    if axis[i] > 0.0 {
                        lower[i] = rear;
                    } else {
                        upper[i] = rear;
                    }
                }
            }
        }
        (lower, upper)
    }

    /// A uniform page is rebuilt when a light changes direction, so it
    /// can bound even a turning spot by its current spherical sector.
    fn uniform_extents(self) -> ([f32; 3], [f32; 3]) {
        let padded = self.radius.abs() + REACH_PAD;
        let Cull::Spot([x, y, z, cutoff]) = self.cull else {
            return self.extents(padded);
        };
        let axis = glam::DVec3::new(x.into(), y.into(), z.into());
        let length = axis.length();
        if !length.is_normal() || !cutoff.is_finite() || self.radius <= 0.0 {
            return ([padded; 3], [padded; 3]);
        }
        // Match light_culled's angular margin. Keep the projection in f64
        // so a nearly axial spot retains its narrow transverse extent.
        let cosine = ((f64::from(cutoff) - 1e-4) / length).clamp(-1.0, 1.0);
        let sine = (1.0 - cosine * cosine).sqrt();
        let mut lower = [padded; 3];
        let mut upper = lower;
        for i in 0..3 {
            let u = axis[i] / length;
            let rim = (1.0 - u * u).max(0.0).sqrt() * sine;
            // Along each signed coordinate the farthest point is on the
            // sphere pole, the cone rim, or the apex at the lamp itself.
            let extent = |v: f64| {
                if v >= cosine {
                    return padded;
                }
                let scale = (v * cosine + rim).max(0.0);
                let extra = self.pos[i].abs() * f32::EPSILON;
                let radius = (f64::from(self.radius) * scale) as f32;
                (radius + REACH_PAD + extra).next_up().min(padded)
            };
            lower[i] = extent(-u);
            upper[i] = extent(u);
        }
        (lower, upper)
    }

    fn record(self) -> [u32; CULL_WORDS] {
        let [x, y, z] = self.pos;
        let r = self.radius * 1.0001 + 1e-3;
        let [dx, dy, dz, cosine] = match self.cull {
            Cull::Spot(dir) => dir,
            _ => [0.0, 0.0, 0.0, -2.0],
        };
        // light_culled uses a negative radius for a sphere-only test.
        let signed = if matches!(self.cull, Cull::Sphere | Cull::Panel(_)) { -r } else { r };
        [x, y, z, signed, dx, dy, dz, cosine].map(f32::to_bits)
    }
}

/// The indices always address live lights in their original order. Only
/// conservative membership and early rejection are cached here.
#[derive(Default)]
pub(crate) struct Cache {
    key: Option<([i32; 3], [i32; 3])>,
    bounds: Vec<Bound>,
    words: Vec<u32>,
    previous: Vec<u32>,
}

impl Cache {
    fn reset(&mut self, lights: &[LightRaw]) {
        self.bounds.clear();
        self.bounds.extend(lights.iter().map(Bound::exact));
    }

    /// Return words to upload only when the packed grid changed.
    pub(crate) fn update(&mut self, lights: &[LightRaw], camera: [f32; 3], changed: bool) -> Option<&[u32]> {
        let cell = |size: f32| camera.map(|v| (v / size).floor() as i32);
        let key = (cell(LIGHT_CELL_STUDS), cell(LIGHT_CELL_MID_STUDS));
        let same_grid = self.key == Some(key) && self.bounds.len() == lights.len();
        if same_grid && !changed {
            return None;
        }
        let reuse = same_grid && self.words.len() > HEADER;
        if reuse {
            let mut dirty = false;
            for (bound, light) in self.bounds.iter_mut().zip(lights) {
                dirty |= bound.update(Bound::exact(light));
            }
            if !dirty {
                return None;
            }
        } else {
            self.reset(lights);
        }
        self.key = Some(key);
        std::mem::swap(&mut self.words, &mut self.previous);
        build_bounds(&self.bounds, camera, &mut self.words);
        if reuse && self.words.len() == HEADER {
            // Motion padding alone must never disable the clustered path.
            self.reset(lights);
            build_bounds(&self.bounds, camera, &mut self.words);
        }
        (self.words != self.previous).then_some(self.words.as_slice())
    }
}

/// Safety margin added to reach when assigning lights to cells against float
/// rounding (listing slightly more is only conservative, never drops a light).
const REACH_PAD: f32 = 1.0;

/// WebGL2 has no storage buffers. Append one mask per axial slab to
/// the light uniform. Intersecting three masks lists every lamp whose
/// conservative influence box touches the receiver's cell. Each bit is
/// the lamp's existing slot, so neither counts nor summation order change.
/// shader.wgsl packs pairs of adjacent masks into each std140 vec4.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct UniformGrid {
    origin: [f32; 3],
    total: u32,
    scale: [f32; 4],
    slabs: [[[u32; 2]; UNIFORM_MAX_LIGHTS]; 3],
}

impl UniformGrid {
    /// The fourth origin lane shares a std140 vec4 with the raw xyz bits.
    pub(crate) fn set_total(&mut self, total: u32) {
        self.total = total;
    }

    pub(crate) fn new(lights: &[LightRaw]) -> Self {
        use glam::Vec3;
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        let unpartitioned = || Self {
            origin: [0.; 3],
            total: 0,
            scale: [0.; 4],
            slabs: [[[u32::MAX; 2]; UNIFORM_MAX_LIGHTS]; 3],
        };
        // Keep the page coordinates independent of lamp orientation.
        for lamp in lights {
            let p = Vec3::from_slice(&lamp.pos_range);
            let r = Vec3::splat(reach(lamp).abs() + REACH_PAD);
            let (a, b) = (p - r, p + r);
            if !a.is_finite() || !b.is_finite() {
                return unpartitioned();
            }
            lo = lo.min(a);
            hi = hi.max(b);
        }
        let scale = Vec3::splat(UNIFORM_MAX_LIGHTS as f32) / (hi - lo);
        if !scale.is_finite() || scale.min_element() <= 0.0 {
            return unpartitioned();
        }
        let mut grid = Self {
            origin: lo.to_array(),
            total: 0,
            scale: scale.extend(0.).to_array(),
            slabs: [[[0; 2]; UNIFORM_MAX_LIGHTS]; 3],
        };
        for (index, lamp) in lights.iter().enumerate() {
            let word = index / u32::BITS as usize;
            let bit = 1u32 << (index % u32::BITS as usize);
            let light = Bound::exact(lamp);
            let p = Vec3::from_array(light.pos);
            let (lower, upper) = light.uniform_extents();
            let a = p - Vec3::from_array(lower);
            let b = p + Vec3::from_array(upper);
            // Round the projected interval outwards. In the shader, values
            // outside the domain select an edge slab (extra candidates only).
            for (axis, rows) in grid.slabs.iter_mut().enumerate() {
                let first = ((a[axis] - lo[axis]).next_down() * scale[axis]).next_down();
                let last = ((b[axis] - lo[axis]).next_up() * scale[axis]).next_up();
                rows[(first as usize).min(UNIFORM_MAX_LIGHTS - 1)][word] |= bit;
                if let Some(after) = rows.get_mut((last as usize).saturating_add(1)) {
                    after[word] |= bit;
                }
            }
        }
        // Toggle at interval endpoints instead of visiting every covered slab.
        for rows in &mut grid.slabs {
            let mut mask = [0; 2];
            for row in rows {
                mask[0] ^= row[0];
                mask[1] ^= row[1];
                *row = mask;
            }
        }
        grid
    }
}

fn cell_axis_distance2(p: f32, edge: f32, cell: i64) -> f32 {
    let lo = cell as f32 * edge;
    let d = (lo - p).max(p - (lo + edge)).max(0.);
    d * d
}

#[cfg(test)]
fn sphere_meets_cell(p_rel: [f32; 3], r_pad: f32, cell_size: [f32; 3], c: [i64; 3]) -> bool {
    let d2: f32 = (0..3).map(|a| cell_axis_distance2(p_rel[a], cell_size[a], c[a])).sum();
    d2 <= r_pad * r_pad
}

/// Entirely covered cells are still read through the finer cascade.
/// Compute axis membership once per grid, with the same rounded extents
/// used for all rows in the enclosing cascade.
fn inner_cells(
    origin: [f32; 3],
    size: [f32; 3],
    dims: [usize; 3],
    inner_min: [f32; 3],
    inner_max: [f32; 3],
) -> [std::ops::Range<usize>; 3] {
    std::array::from_fn(|a| {
        // The same receiver can round outside the finer grid but
        // into an outer cell touching its boundary. Keep the overlap
        // covered by the light's existing assignment padding.
        let inside = |i: usize| {
            let lo = origin[a] + i as f32 * size[a];
            lo > inner_min[a] + REACH_PAD && lo + size[a] < inner_max[a] - REACH_PAD
        };
        let mut covered = (0..dims[a]).filter(|&i| inside(i));
        let Some(start) = covered.next() else { return 0..0 };
        start..covered.next_back().unwrap_or(start) + 1
    })
}

fn extends_outside(pos: [f32; 3], r_pad: f32, box_min: [f32; 3], box_max: [f32; 3]) -> bool {
    (0..3).any(|a| pos[a] - r_pad < box_min[a] || pos[a] + r_pad > box_max[a])
}

struct CascadeSpan {
    light: u32,
    lo: [i64; 3],
    hi: [i64; 3],
    p_rel: [f32; 3],
    r_pad: f32,
}

impl CascadeSpan {
    /// A ball meets a contiguous run of cells on each row. Test the end
    /// cells with the same f32 expression as sphere_meets_cell and skip
    /// testing the cells in between. Reuse x distances across y and z.
    fn rows<const WIDTH: usize>(
        &self,
        size: [f32; 3],
        height: usize,
        inner: Option<&[std::ops::Range<usize>; 3]>,
        mut visit: impl FnMut(std::ops::Range<usize>),
    ) {
        let d2 = |axis: usize, cell: i64| cell_axis_distance2(self.p_rel[axis], size[axis], cell);
        let mut x2 = [0.; WIDTH];
        for x in self.lo[0]..=self.hi[0] {
            x2[x as usize] = d2(0, x);
        }
        let r2 = self.r_pad * self.r_pad;
        for z in self.lo[2]..=self.hi[2] {
            let z2 = d2(2, z);
            for y in self.lo[1]..=self.hi[1] {
                let y2 = d2(1, y);
                if y2 + z2 > r2 {
                    continue;
                }
                let outside = |i: usize| x2[i] + y2 + z2 > r2;
                let mut lo = self.lo[0] as usize;
                let mut end = self.hi[0] as usize + 1;
                while lo < end && outside(lo) {
                    lo += 1;
                }
                if lo == end {
                    continue;
                }
                while outside(end - 1) {
                    end -= 1;
                }
                let base = WIDTH * (y as usize + height * z as usize);
                if let Some([xs, ys, zs]) = inner {
                    if !xs.is_empty() && ys.contains(&(y as usize)) && zs.contains(&(z as usize)) {
                        if lo < xs.start {
                            visit(base + lo..base + end.min(xs.start));
                        }
                        if end > xs.end {
                            visit(base + lo.max(xs.end)..base + end);
                        }
                        continue;
                    }
                }
                visit(base + lo..base + end);
            }
        }
    }
}

/// Preserve light order while sharing the sphere intersection pass
/// between counting and emitting each cascade.
struct LightRow {
    light: u32,
    first: u32,
    end: u32,
}

struct CellRows {
    deltas: Vec<i32>,
    runs: Vec<LightRow>,
    total: usize,
}

impl CellRows {
    fn new(n: usize) -> Self {
        let deltas = if n == 0 { Vec::new() } else { vec![0; n + 1] };
        Self { deltas, runs: Vec::new(), total: 0 }
    }

    fn add(&mut self, light: u32, cells: std::ops::Range<usize>) {
        self.total += cells.len();
        self.deltas[cells.start] += 1;
        self.deltas[cells.end] -= 1;
        self.runs.push(LightRow { light, first: cells.start as u32, end: cells.end as u32 });
    }

    fn starts(&self, out: &mut Vec<u32>, at: &mut u32) {
        let mut active = 0;
        out.push(*at);
        for &delta in &self.deltas[..self.deltas.len() - 1] {
            active += delta;
            // The next offset is also the write cursor. It becomes this
            // cell's exclusive end as the original light order is emitted.
            out.push(*at);
            *at += active as u32;
        }
    }

    fn fill(self, table: &mut [u32], indices: &mut [u32], first_index: u32) {
        for run in self.runs {
            for offset in &mut table[run.first as usize + 1..run.end as usize + 1] {
                indices[(*offset - first_index) as usize] = run.light;
                *offset += 1;
            }
        }
    }
}

/// Choose a candidate edge cheaply from enclosing boxes. A sphere fills
/// pi/6 of its cube. That ratio only estimates the work worth trying:
/// the exact count of all three cascades still decides whether it fits.
fn dense_cell_size(lights: &[Bound], centre: [f32; 3], refine: bool) -> f32 {
    let listings = |step: f32, available: usize| {
        let half = LIGHT_CELL_DIMS.map(|n| n as f32 * 0.5 * step);
        let mut entries = 0;
        for light in lights {
            let r = light.radius.max(0.) + REACH_PAD;
            let mut cells = 1;
            for i in 0..3 {
                let p = light.pos[i] - centre[i] + half[i];
                let lo = ((p - r) / step).floor().max(0.);
                let hi = ((p + r) / step).floor().min(LIGHT_CELL_DIMS[i] as f32 - 1.);
                cells *= (hi - lo + 1.).max(0.) as usize;
            }
            entries += cells;
            if entries > available {
                break;
            }
        }
        entries
    };
    let compact = lights.len() <= roblox_editor_core::mech::MAX_LIGHTS;
    let mut occupancy = 0;
    let limit = if compact {
        // Allow the smaller pages to use the space freed by sharing bounds.
        // Reserve the cascade tables and leave room for the old coarse region
        // in the outer grids. This only selects cell spacing, never lights.
        let tables = cell_count(LIGHT_CELL_DIMS) + cell_count(LIGHT_CELL_MID_DIMS)
            + cell_count(LIGHT_CELL_FAR_DIMS) + 3;
        occupancy = listings(LIGHT_CELL_STUDS, usize::MAX);
        let saved = occupancy.saturating_sub(lights.len()) * CULL_WORDS;
        if saved <= tables {
            return LIGHT_CELL_STUDS;
        }
        (saved - tables).min(LIGHT_CELL_MAX_ENTRIES)
    } else if refine {
        (LIGHT_CELL_MAX_ENTRIES as f64 * 6.0 / std::f64::consts::PI) as usize
    } else {
        LIGHT_CELL_MAX_ENTRIES / 2
    };
    let mut edge = LIGHT_CELL_STUDS;
    for subdivisions in [2, 3, 4, 6, 8] {
        let step = LIGHT_CELL_STUDS / subdivisions as f32;
        let half = LIGHT_CELL_DIMS.map(|n| n as f32 * 0.5 * step);
        // Keep a full camera cell in the fine region in every direction.
        if half.iter().any(|&r| r < LIGHT_CELL_STUDS) {
            break;
        }
        // When the lights are mostly outside the finer grid, keep the
        // spacing that puts more of their bounds in the near cascade.
        let entries = listings(step, limit);
        if entries > limit || compact && entries <= occupancy {
            break;
        }
        occupancy = entries;
        edge = step;
    }
    edge
}

/// The fixed-size uniform path has no spatial grid. Prioritize the lights
/// whose influence reaches the eye first, with distance and input order
/// breaking ties. Return them in stable scene order for incremental uploads.
/// Shadow slots and the backing voxel volume always retain their own order.
#[derive(Default)]
pub(crate) struct Selection {
    ranked: Vec<(f32, f32, usize)>,
    lights: Vec<LightRaw>,
}

impl Selection {
    pub(crate) fn select<'a>(&'a mut self, all: &'a [LightRaw], eye: [f32; 3], count: usize) -> &'a [LightRaw] {
        if all.len() <= count || count == 0 || all.iter().any(|l| l.extra[3] >= 0.) {
            return &all[..all.len().min(count)];
        }
        self.ranked.clear();
        self.ranked.extend(all.iter().enumerate().map(|(index, l)| {
            let d = (glam::Vec3::from_slice(&l.pos_range[..3]) - glam::Vec3::from_array(eye)).length();
            ((d - reach(l)).max(0.), d, index)
        }));
        self.ranked.select_nth_unstable_by(count, |a, b| {
            a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)).then_with(|| a.2.cmp(&b.2))
        });
        let selected = &mut self.ranked[..count];
        selected.sort_unstable_by_key(|v| v.2);
        self.lights.clear();
        self.lights.extend(selected.iter().map(|v| all[v.2]));
        &self.lights
    }
}

/// For lights confined to a small area, halve the cell edge while the
/// entire padded group fits. Keep boundaries nested so subdivision can
/// only shorten a pixel's list. Bound the extra listings by the size of
/// the near offset table, using each sphere's enclosing cube.
fn near_grid(lights: &[Bound], camera: [f32; 3], refine: bool) -> ([f32; 3], f32) {
    let mut edge = LIGHT_CELL_STUDS;
    let centre = camera.map(|v| (v / edge).floor() * edge);
    let origin = |size: f32| std::array::from_fn(|a| centre[a] - (LIGHT_CELL_DIMS[a] / 2) as f32 * size);
    if refine || lights.len() > roblox_editor_core::mech::MAX_LIGHTS {
        edge = dense_cell_size(lights, centre, refine);
    } else if lights.len() > 1 {
        loop {
            let half = edge * 0.5;
            let min = origin(half);
            let max = std::array::from_fn(|a| min[a] + LIGHT_CELL_DIMS[a] as f32 * half);
            let mut entries = 0.0;
            let fits = lights.iter().all(|light| {
                let r = light.radius.max(0.0) + REACH_PAD;
                let width = (2.0 * r / half).ceil() + 1.0;
                entries += width * width * width;
                entries <= cell_count(LIGHT_CELL_DIMS) as f32
                    && !extends_outside(light.pos, r, min, max)
            });
            if !fits {
                break;
            }
            edge = half;
        }
    }
    (origin(edge), edge)
}

/// Lists `lights` into up to three nested cascades around `camera` (and a
/// tight world AABB for lights reaching past the mid cascade) into `out`
/// (cleared first). With more listings than the buffer holds, writes only a
/// disabled header.
pub fn build(lights: &[LightRaw], camera: [f32; 3], out: &mut Vec<u32>) {
    let bounds: Vec<_> = lights.iter().map(Bound::exact).collect();
    build_bounds(&bounds, camera, out);
}

fn build_bounds(lights: &[Bound], camera: [f32; 3], out: &mut Vec<u32>) {
    out.clear();
    // Try the denser layout before falling back to the original conservative
    // grid. No header, indices or records are emitted until all counts fit.
    if !try_grid(lights, camera, out, true) && !try_grid(lights, camera, out, false) {
        out.extend_from_slice(&disabled());
    }
}

fn try_grid(lights: &[Bound], camera: [f32; 3], out: &mut Vec<u32>, refine: bool) -> bool {
    // ---- Cascade 0 (near, camera-centered)
    let (origin0, size0) = near_grid(lights, camera, refine);
    if refine && size0 == LIGHT_CELL_STUDS {
        return false;
    }
    let dims0 = LIGHT_CELL_DIMS.map(|d| d as i64);
    let n0 = cell_count(LIGHT_CELL_DIMS);
    let max0: [f32; 3] = std::array::from_fn(|a| origin0[a] + dims0[a] as f32 * size0);

    let mut near = CellRows::new(n0);
    let mut beyond0: Vec<(u32, [f32; 3], f32)> = Vec::new();
    for (i, l) in lights.iter().enumerate() {
        let r = l.radius;
        if !(r > 0.0) {
            continue;
        }
        let pos = l.pos;
        let r_pad = r + REACH_PAD;
        if extends_outside(pos, r_pad, origin0, max0) {
            beyond0.push((i as u32, pos, r_pad));
        }
        let p_rel: [f32; 3] = std::array::from_fn(|a| pos[a] - origin0[a]);
        let mut lo = [0i64; 3];
        let mut hi = [0i64; 3];
        let mut overlaps = true;
        let (lower, upper) = l.extents(r_pad);
        for a in 0..3 {
            lo[a] = (((p_rel[a] - lower[a]) / size0).floor() as i64).max(0);
            hi[a] = (((p_rel[a] + upper[a]) / size0).floor() as i64).min(dims0[a] - 1);
            if lo[a] > hi[a] {
                overlaps = false;
                break;
            }
        }
        if overlaps {
            let span = CascadeSpan { light: i as u32, lo, hi, p_rel, r_pad };
            span.rows::<{ LIGHT_CELL_DIMS[0] }>([size0; 3], LIGHT_CELL_DIMS[1], None, |cells| near.add(span.light, cells));
            if near.total > LIGHT_CELL_MAX_ENTRIES {
                return false;
            }
        }
    }

    // ---- Cascade 1 (mid, camera-centered, active whenever any light reaches past Cascade 0)
    let has_c1 = !beyond0.is_empty();
    // Shrinking the near box alone would push adjacent pixels into a
    // 160-stud bucket. Nest the next grid on the same snapped centre.
    // On smaller pages the middle cells retain the full original near
    // volume. Only points in the finer grid walk a shorter sublist.
    let size1 = if !has_c1 {
        0.0
    } else if !refine {
        LIGHT_CELL_MID_STUDS
    } else if lights.len() <= roblox_editor_core::mech::MAX_LIGHTS {
        LIGHT_CELL_STUDS
    } else {
        2.0 * size0
    };
    let dims1 = LIGHT_CELL_MID_DIMS.map(|d| d as i64);
    let n1 = if has_c1 { cell_count(LIGHT_CELL_MID_DIMS) } else { 0 };
    let origin1: [f32; 3] = if !has_c1 {
        [0.0; 3]
    } else if refine {
        std::array::from_fn(|a| {
            let centre = (camera[a] / LIGHT_CELL_STUDS).floor() * LIGHT_CELL_STUDS;
            centre - (dims1[a] / 2) as f32 * size1
        })
    } else {
        std::array::from_fn(|a| ((camera[a] / size1).floor() - (dims1[a] / 2) as f32) * size1)
    };
    let max1: [f32; 3] = std::array::from_fn(|a| origin1[a] + dims1[a] as f32 * size1);

    let mut mid = CellRows::new(n1);
    let mut beyond1: Vec<(u32, [f32; 3], f32)> = Vec::new();
    if has_c1 {
        let inner = inner_cells(origin1, [size1; 3], LIGHT_CELL_MID_DIMS, origin0, max0);
        for &(light, pos, r_pad) in &beyond0 {
            if extends_outside(pos, r_pad, origin1, max1) {
                beyond1.push((light, pos, r_pad));
            }
            let p_rel: [f32; 3] = std::array::from_fn(|a| pos[a] - origin1[a]);
            let mut lo = [0i64; 3];
            let mut hi = [0i64; 3];
            let mut overlaps = true;
            let (lower, upper) = lights[light as usize].extents(r_pad);
            for a in 0..3 {
                lo[a] = (((p_rel[a] - lower[a]) / size1).floor() as i64).max(0);
                hi[a] = (((p_rel[a] + upper[a]) / size1).floor() as i64).min(dims1[a] - 1);
                if lo[a] > hi[a] {
                    overlaps = false;
                    break;
                }
            }
            if overlaps {
                let span = CascadeSpan { light, lo, hi, p_rel, r_pad };
                span.rows::<{ LIGHT_CELL_MID_DIMS[0] }>([size1; 3], LIGHT_CELL_MID_DIMS[1], Some(&inner), |cells| {
                    mid.add(light, cells)
                });
                if near.total + mid.total > LIGHT_CELL_MAX_ENTRIES {
                    return false;
                }
            }
        }
    }

    // ---- Cascade 2 (far, fitted to tight world AABB of lights extending past Cascade 1)
    let has_c2 = !beyond1.is_empty();
    let dims2 = LIGHT_CELL_FAR_DIMS.map(|d| d as i64);
    let n2 = if has_c2 { cell_count(LIGHT_CELL_FAR_DIMS) } else { 0 };
    let mut origin2 = [0.0f32; 3];
    let mut csize2 = [1.0f32; 3];
    let mut inv_size2 = [0.0f32; 3];
    let mut far = CellRows::new(n2);
    if has_c2 {
        let mut min2 = [f32::INFINITY; 3];
        let mut max2 = [f32::NEG_INFINITY; 3];
        for &(_, pos, r_pad) in &beyond1 {
            for a in 0..3 {
                min2[a] = min2[a].min(pos[a] - r_pad);
                max2[a] = max2[a].max(pos[a] + r_pad);
            }
        }
        origin2 = min2;
        for a in 0..3 {
            // Extra +1.0 keeps max2 strictly inside [0, dims2[a]) after float division.
            let extent = (max2[a] - min2[a]).max(1.0) + 1.0;
            csize2[a] = extent / dims2[a] as f32;
            inv_size2[a] = 1.0 / csize2[a];
        }
        let inner = inner_cells(origin2, csize2, LIGHT_CELL_FAR_DIMS, origin1, max1);
        for &(light, pos, r_pad) in &beyond1 {
            let p_rel: [f32; 3] = std::array::from_fn(|a| pos[a] - origin2[a]);
            let mut lo = [0i64; 3];
            let mut hi = [0i64; 3];
            let (lower, upper) = lights[light as usize].extents(r_pad);
            for a in 0..3 {
                lo[a] = (((p_rel[a] - lower[a]) * inv_size2[a]).floor() as i64).clamp(0, dims2[a] - 1);
                hi[a] = (((p_rel[a] + upper[a]) * inv_size2[a]).floor() as i64).clamp(0, dims2[a] - 1);
            }
            let span = CascadeSpan { light, lo, hi, p_rel, r_pad };
            span.rows::<{ LIGHT_CELL_FAR_DIMS[0] }>(csize2, LIGHT_CELL_FAR_DIMS[1], Some(&inner), |cells| {
                far.add(light, cells)
            });
            if near.total + mid.total + far.total > LIGHT_CELL_MAX_ENTRIES {
                return false;
            }
        }
    }

    let total = near.total + mid.total + far.total;
    debug_assert!(total <= LIGHT_CELL_MAX_ENTRIES);

    let starts1 = if has_c1 { (HEADER + n0 + 1) as u32 } else { 0 };
    let starts2 = if has_c2 { starts1 + (n1 + 1) as u32 } else { 0 };
    let tables_len = (n0 + 1) + if has_c1 { n1 + 1 } else { 0 } + if has_c2 { n2 + 1 } else { 0 };
    let indices_start = (HEADER + tables_len) as u32;
    let cull_base = indices_start + total as u32;

    out.reserve(HEADER + tables_len + total + lights.len().min(total) * CULL_WORDS);

    // ---- Header (28 words)
    out.extend(origin0.iter().map(|v| v.to_bits())); // 0..3
    out.push(size0.to_bits()); // 3
    out.extend(dims0.iter().map(|&d| d as u32)); // 4..7
    out.push(cull_base); // 7
    out.extend(origin1.iter().map(|v| v.to_bits())); // 8..11
    out.push(size1.to_bits()); // 11
    out.extend(dims1.iter().map(|&d| d as u32)); // 12..15
    out.push(starts1); // 15
    out.extend(origin2.iter().map(|v| v.to_bits())); // 16..19
    out.push(starts2); // 19
    out.extend(inv_size2.iter().map(|v| v.to_bits())); // 20..23
    out.push(indices_start); // 23
    out.extend(dims2.iter().map(|&d| d as u32)); // 24..27
    // Spatially repeated listings share one conservative bound. A sparse input
    // can have more source lights than listings, in which case the original
    // listing order is smaller and avoids an allocation for empty slots.
    let shared = lights.len() <= total;
    out.push(u32::from(shared)); // 27
    debug_assert_eq!(out.len(), HEADER);

    // ---- Cell start tables
    let mut at = indices_start;
    near.starts(out, &mut at);
    if has_c1 {
        debug_assert_eq!(out.len(), starts1 as usize);
        mid.starts(out, &mut at);
    }
    if has_c2 {
        debug_assert_eq!(out.len(), starts2 as usize);
        far.starts(out, &mut at);
    }
    debug_assert_eq!(out.len(), indices_start as usize);
    debug_assert_eq!(at, cull_base);

    out.resize(cull_base as usize, 0);
    let (tables, indices) = out.split_at_mut(indices_start as usize);
    near.fill(&mut tables[HEADER..], indices, indices_start);
    if has_c1 {
        mid.fill(&mut tables[starts1 as usize..], indices, indices_start);
    }
    if has_c2 {
        far.fill(&mut tables[starts2 as usize..], indices, indices_start);
    }

    debug_assert_eq!(out.len(), cull_base as usize);
    if shared {
        for light in lights {
            out.extend_from_slice(&light.record());
        }
    } else {
        for i in indices_start as usize..cull_base as usize {
            let record = lights[out[i] as usize].record();
            out.extend_from_slice(&record);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(pos: [f32; 3], range: f32) -> LightRaw {
        LightRaw { pos_range: [pos[0], pos[1], pos[2], range], color: [1.0, 1.0, 1.0, 0.0], ..Default::default() }
    }

    /// The lights a point's cell lists across all cascades, as `light_span`
    /// in shader.wgsl reads them. `None` means the grid is disabled.
    fn listed(buf: &[u32], p: [f32; 3]) -> Option<Vec<u32>> {
        let size0 = f32::from_bits(buf[3]);
        if size0 <= 0.0 {
            return None;
        }
        // Cascade 0
        let o0 = [f32::from_bits(buf[0]), f32::from_bits(buf[1]), f32::from_bits(buf[2])];
        let d0 = [buf[4] as i64, buf[5] as i64, buf[6] as i64];
        let c0: [i64; 3] = std::array::from_fn(|a| ((p[a] - o0[a]) / size0).floor() as i64);
        if (0..3).all(|a| c0[a] >= 0 && c0[a] < d0[a]) {
            let i = HEADER + (c0[0] + d0[0] * (c0[1] + d0[1] * c0[2])) as usize;
            return Some(buf[buf[i] as usize..buf[i + 1] as usize].to_vec());
        }
        // Cascade 1
        let size1 = f32::from_bits(buf[11]);
        if size1 > 0.0 {
            let o1 = [f32::from_bits(buf[8]), f32::from_bits(buf[9]), f32::from_bits(buf[10])];
            let d1 = [buf[12] as i64, buf[13] as i64, buf[14] as i64];
            let c1: [i64; 3] = std::array::from_fn(|a| ((p[a] - o1[a]) / size1).floor() as i64);
            if (0..3).all(|a| c1[a] >= 0 && c1[a] < d1[a]) {
                let i = buf[15] as usize + (c1[0] + d1[0] * (c1[1] + d1[1] * c1[2])) as usize;
                return Some(buf[buf[i] as usize..buf[i + 1] as usize].to_vec());
            }
        }
        // Cascade 2
        let starts2 = buf[19] as usize;
        if starts2 > 0 {
            let o2 = [f32::from_bits(buf[16]), f32::from_bits(buf[17]), f32::from_bits(buf[18])];
            let inv2 = [f32::from_bits(buf[20]), f32::from_bits(buf[21]), f32::from_bits(buf[22])];
            let d2 = [buf[24] as i64, buf[25] as i64, buf[26] as i64];
            let c2: [i64; 3] = std::array::from_fn(|a| ((p[a] - o2[a]) * inv2[a]).floor() as i64);
            if (0..3).all(|a| c2[a] >= 0 && c2[a] < d2[a]) {
                let i = starts2 + (c2[0] + d2[0] * (c2[1] + d2[1] * c2[2])) as usize;
                return Some(buf[buf[i] as usize..buf[i + 1] as usize].to_vec());
            }
        }
        Some(Vec::new())
    }

    fn record(buf: &[u32], index: u32) -> [f32; CULL_WORDS] {
        let base = buf[7] as usize;
        let k = if buf[27] != 0 {
            index as usize
        } else {
            buf[buf[23] as usize..base].iter().position(|&i| i == index).unwrap()
        };
        std::array::from_fn(|i| f32::from_bits(buf[base + k * CULL_WORDS + i]))
    }

    /// Filtering by the live sphere must give exactly the brute-force
    /// sequence, including on both sides of a cascade boundary.
    fn check_coverage(cache: &Cache, lights: &[LightRaw]) {
        let mut tight = Vec::new();
        build(lights, [0.; 3], &mut tight);
        for (i, l) in lights.iter().enumerate() {
            if reach(l) <= 0.0 {
                continue;
            }
            let [x, y, z, _] = l.pos_range;
            let [cx, cy, cz, signed, ..] = record(&cache.words, i as u32);
            let offset = glam::Vec3::new(x - cx, y - cy, z - cz).length();
            assert!(offset + reach(l) <= signed.abs());
            for side in [-1., 0., 1.] {
                let p = [x + side * (reach(l) - 0.001), y, z];
                let reaches = |&j: &u32| {
                    let other = &lights[j as usize];
                    let centre = glam::Vec3::from_slice(&other.pos_range[..3]);
                    centre.distance(glam::Vec3::from_array(p)) < reach(other)
                };
                let brute: Vec<_> = (0..lights.len() as u32).filter(reaches).collect();
                for buf in [&cache.words, &tight] {
                    let mut hits = listed(buf, p).unwrap();
                    hits.retain(reaches);
                    assert_eq!(hits, brute);
                }
            }
        }
    }

    #[test]
    fn small_steps_reuse_all_three_cascades_until_the_original_bound_is_exceeded() {
        let mut lamps = [288., 1920., 12_000., 288.].map(|x| light([x, 0., 0.], 8.));
        let mut cache = Cache::default();
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        let step = LIGHT_CELL_MOTION_STUDS * 0.5;
        for i in 1..=4 {
            for l in &mut lamps[..3] {
                l.pos_range[0] += step;
            }
            let uploaded = cache.update(&lamps, [0.; 3], true).is_some();
            assert_eq!(uploaded, i == 1 || i == 4);
            assert!(record(&cache.words, 0)[3] < 0.0);
            assert!(record(&cache.words, 3)[3] > 0.0);
            check_coverage(&cache, &lamps);
        }
        assert!(cache.update(&lamps, [1., 0., 0.], false).is_none());
        assert!(cache.update(&lamps, [LIGHT_CELL_STUDS, 0., 0.], false).is_some());
    }

    #[test]
    fn rotating_spots_and_resizing_faces_defer_to_live_lights_in_slot_order() {
        let mut lamps = [light([0.; 3], 8.), light([40., 0., 0.], 6.)];
        lamps[0].color[3] = 1.;
        lamps[0].dir = [0., -1., 0., 0.5];
        lamps[1].color[3] = 2.;
        lamps[1].surface_u = [1., 0., 0., 3.];
        let mut cache = Cache::default();
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        lamps[0].dir = [1., 0., 0., 0.5];
        lamps[1].surface_u[3] += LIGHT_CELL_MOTION_STUDS * 0.5;
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        let spot = record(&cache.words, 0);
        assert!(spot[3] > 0.0 && spot[7] == -2.0);
        assert!(record(&cache.words, 1)[3] < 0.0);
        lamps[0].dir = [-1., 0., 0., 0.8];
        lamps[1].surface_u[3] += LIGHT_CELL_MOTION_STUDS;
        assert!(cache.update(&lamps, [0.; 3], true).is_none());
        check_coverage(&cache, &lamps);
        lamps.swap(0, 1);
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        assert!(record(&cache.words, 0)[3] < 0.0);
        assert_eq!(record(&cache.words, 1)[7], 0.8);
        check_coverage(&cache, &lamps);
        lamps[1].pos_range[3] = 0.;
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        assert!(!listed(&cache.words, [0.; 3]).unwrap().contains(&1));
        lamps[1].pos_range[3] = 8.;
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        check_coverage(&cache, &lamps);
        assert!(cache.update(&lamps[..1], [0.; 3], true).is_some());
        check_coverage(&cache, &lamps[..1]);
    }

    #[test]
    fn extra_motion_coverage_cannot_force_the_grid_off() {
        // At a cell centre a sphere just inside the second axial
        // neighbours hits 27 cells. Motion padding alone reaches 33.
        let edge = LIGHT_CELL_STUDS;
        let limit = 1.5 * edge - REACH_PAD;
        let mut lamps = vec![light([edge * 0.5; 3], limit - LIGHT_CELL_MOTION_STUDS * 0.5); LIGHT_CELL_MAX_ENTRIES / 27];
        let mut cache = Cache::default();
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        for l in &mut lamps {
            l.pos_range[3] += LIGHT_CELL_MOTION_STUDS * 0.25;
        }
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        assert!(cache.words.len() > HEADER);
        assert!(record(&cache.words, 0)[3] > 0.);
        for l in &mut lamps {
            l.pos_range[3] = limit + LIGHT_CELL_MOTION_STUDS;
        }
        assert_eq!(cache.update(&lamps, [0.; 3], true).unwrap(), disabled());
        lamps.truncate(1);
        assert!(cache.update(&lamps, [0.; 3], true).is_some());
        check_coverage(&cache, &lamps);
    }

    #[test]
    fn dense_grid_uses_actual_coverage_and_nests_the_middle_cells() {
        // Each enclosing box hits 343 cells at edge 4, but its sphere
        // hits only 179. The real lists fit even with distant lights.
        let mut lamps = vec![light([2.; 3], 10.); 300];
        for x in [-96., -48., 48., 96., 12_000.] {
            lamps.push(light([x, 0., 0.], 5.));
        }
        let mut buf = Vec::new();
        build(&lamps, [0.; 3], &mut buf);
        assert_eq!(f32::from_bits(buf[3]), 4.);
        assert_eq!(f32::from_bits(buf[11]), 8.);
        assert_ne!(buf[19], 0);
        assert!(buf.len() <= capacity_words());
        assert!(listed(&buf, [-13., 2., 2.]).unwrap().is_empty());
        assert_eq!(listed(&buf, [2.; 3]).unwrap(), (0..300).collect::<Vec<u32>>());
        for (index, lamp) in lamps.iter().enumerate().skip(300) {
            for dx in [-4.99, 0., 4.99] {
                let p = [lamp.pos_range[0] + dx, 0., 0.];
                assert!(listed(&buf, p).unwrap().contains(&(index as u32)));
            }
        }
    }

    #[test]
    fn dense_overflow_retries_the_original_layout_without_partial_lists() {
        // The first case exceeds capacity in the near cascade. The
        // second fits there, but its distant cluster overflows the far one.
        for (radius, distant) in [(11., false), (10., true)] {
            let mut lamps = vec![light([2.; 3], radius); 300];
            if distant {
                lamps.extend([light([120., 0., 0.], 8.); 32]);
            }
            let bounds: Vec<_> = lamps.iter().map(Bound::exact).collect();
            let mut buf = Vec::new();
            assert!(!try_grid(&bounds, [0.; 3], &mut buf, true));
            assert!(buf.is_empty());
            assert!(try_grid(&bounds, [0.; 3], &mut buf, false));
            let mut actual = Vec::new();
            build(&lamps, [0.; 3], &mut actual);
            assert_eq!(actual, buf);
            assert_ne!(actual[3], 0);
            if distant {
                assert_eq!(listed(&actual, [120., 0., 0.]).unwrap(), (300..332).collect::<Vec<u32>>());
            }
        }
    }

    #[test]
    fn dense_volume_preserves_near_and_distant_lights_without_listing_every_sibling() {
        let count = roblox_editor_core::mech::MAX_LIGHTS * 3;
        let mut lights: Vec<_> = (0..count)
            .map(|i| light([(i % 32) as f32 * 3. - 50., 2., (i / 32) as f32 * 5. - 60.], 4.))
            .collect();
        lights.push(light([12_000., 3., 0.], 24.));
        let mut buf = Vec::new();
        for x in [-12., 5., 32., 220.] {
            build(&lights, [x, 3., 0.], &mut buf);
            assert!(buf.len() <= capacity_words());
            assert!((0.0..LIGHT_CELL_STUDS).contains(&f32::from_bits(buf[3])));
            for (i, l) in lights.iter().enumerate() {
                for sign in [-1., 1.] {
                    let [x, y, z, r] = l.pos_range;
                    let list = listed(&buf, [x + sign * (r - 0.001), y, z]).unwrap();
                    assert!(list.contains(&(i as u32)), "index {i} near {x}, {y}, {z}");
                }
            }
        }
        build(&lights, [0.; 3], &mut buf);
        assert!(listed(&buf, [0.; 3]).unwrap().len() < 24);
    }

    #[test]
    fn fixed_binding_prioritizes_reach_without_reordering_shadow_slots_or_input() {
        let mut lights = [
            light([100., 2., 0.], 8.),
            light([10., 0., 0.], 11.),
            light([3., 0., 0.], 0.5),
            light([1., 0., 0.], 2.),
        ];
        for l in &mut lights { l.extra[3] = -1.; }
        let mut scratch = Selection::default();
        let picks = |lights: &[LightRaw]| lights.iter().map(|l| l.pos_range[0]).collect::<Vec<_>>();
        assert_eq!(picks(scratch.select(&lights, [0.; 3], 2)), [10., 1.]);
        assert_eq!(picks(scratch.select(&lights, [100., 0., 0.], 1)), [100.]);
        assert_eq!(picks(scratch.select(&lights, [0.; 3], 4)), [100., 10., 3., 1.]);
        lights[0].extra[3] = 0.;
        assert_eq!(picks(scratch.select(&lights, [0.; 3], 2)), [100., 10.]);
    }

    #[test]
    fn a_cell_lists_only_the_lights_that_reach_it() {
        let lights = [light([0.0, 5.0, 0.0], 20.0), light([100.0, 5.0, 0.0], 10.0)];
        let mut buf = Vec::new();
        build(&lights, [0.0, 5.0, 0.0], &mut buf);
        assert!(buf.len() <= capacity_words());
        assert_eq!(listed(&buf, [1.0, 5.0, 1.0]), Some(vec![0]));
        assert_eq!(listed(&buf, [100.0, 5.0, 1.0]), Some(vec![1]));
        assert_eq!(listed(&buf, [50.0, 5.0, 1.0]), Some(vec![]));
        // Every point a light reaches is in a cell that lists it.
        for p in [[19.0, 5.0, 0.0], [0.0, -14.0, 0.0], [-13.0, 13.0, 13.0]] {
            assert!(listed(&buf, p).unwrap().contains(&0), "{p:?}");
        }
    }

    #[test]
    fn a_surface_light_reaches_past_its_range_by_its_face() {
        let mut l = light([0.0, 0.0, 0.0], 4.0);
        l.color[3] = 2.0;
        l.surface_u = [1.0, 0.0, 0.0, 30.0];
        let mut buf = Vec::new();
        build(&[l], [0.0, 0.0, 0.0], &mut buf);
        assert_eq!(listed(&buf, [33.0, 0.0, 0.0]), Some(vec![0]));
    }

    #[test]
    fn distant_empty_space_returns_empty_not_fallback() {
        let mut buf = Vec::new();
        build(&[light([0.0, 0.0, 0.0], 10.0)], [0.0, 0.0, 0.0], &mut buf);
        // No light extends past Cascade 0, so Cascade 1 and 2 are skipped and
        // distant geometry walks zero lights.
        assert_eq!(f32::from_bits(buf[11]), 0.0);
        assert_eq!(buf[19], 0);
        assert_eq!(listed(&buf, [10_000.0, 0.0, 0.0]), Some(vec![]));
    }

    #[test]
    fn mid_and_far_cascades_cover_distant_lights_without_polluting_empty_mountains() {
        // One near light, one mid-range light (~900 studs), one very distant light (~11,500 studs).
        let lights = [
            light([10.0, 0.0, 0.0], 20.0),
            light([900.0, 50.0, 0.0], 40.0),
            light([11_500.0, 100.0, -500.0], 60.0),
        ];
        let mut buf = Vec::new();
        build(&lights, [0.0, 0.0, 0.0], &mut buf);
        assert!(buf.len() <= capacity_words());
        // Near light in Cascade 0
        assert_eq!(listed(&buf, [12.0, 0.0, 0.0]), Some(vec![0]));
        // Mid light in Cascade 1
        assert!(listed(&buf, [935.0, 50.0, 0.0]).unwrap().contains(&1));
        // Far light in Cascade 2
        assert!(listed(&buf, [11_550.0, 100.0, -500.0]).unwrap().contains(&2));
        // Distant mountain at (-1500, 350, -300) is far from all lights: empty list!
        assert_eq!(listed(&buf, [-1500.0, 350.0, -300.0]), Some(vec![]));
        // Empty space beyond everything: empty list!
        assert_eq!(listed(&buf, [-50_000.0, 0.0, 0.0]), Some(vec![]));
    }

    #[test]
    fn boundary_straddling_lights_appear_on_both_sides() {
        // Cascade 0 half-extent is 12 * 24 = 288 studs; Cascade 1 half-extent is 12 * 160 = 1920 studs.
        let lights = [
            light([288.0, 0.0, 0.0], 30.0),  // straddles Cascade 0 / Cascade 1
            light([1920.0, 0.0, 0.0], 50.0), // straddles Cascade 1 / Cascade 2
        ];
        let mut buf = Vec::new();
        build(&lights, [0.0, 0.0, 0.0], &mut buf);
        // Both sides of Cascade 0 boundary see light 0
        assert!(listed(&buf, [270.0, 0.0, 0.0]).unwrap().contains(&0));
        assert!(listed(&buf, [305.0, 0.0, 0.0]).unwrap().contains(&0));
        // Both sides of Cascade 1 boundary see light 1
        assert!(listed(&buf, [1890.0, 0.0, 0.0]).unwrap().contains(&1));
        assert!(listed(&buf, [1955.0, 0.0, 0.0]).unwrap().contains(&1));

        // The near box passes the receiver. Its negative X puts it just
        // outside the near grid but rounds to the shared face in the mid grid.
        let lamps = [light([1., 24., 1.], 14.)];
        let receiver = [-0.00001, 24., 1.];
        for x in [287.99, 288., 311., 312.] {
            build(&lamps, [x, 24., 0.], &mut buf);
            assert_eq!(listed(&buf, receiver), Some(vec![0]));
        }
    }

    #[test]
    fn a_light_skips_the_cells_its_sphere_misses() {
        // A Range-40 light at a cell's centre: its bounding box spans two
        // cells each way; its sphere misses the cell two out on every axis
        // (62 studs off) and reaches the one two out along x (36 studs).
        let c = LIGHT_CELL_STUDS * 0.5;
        let two = LIGHT_CELL_STUDS * 2.0 + 1.0;
        let mut buf = Vec::new();
        build(&[light([c, c, c], 40.0)], [c, c, c], &mut buf);
        assert_eq!(listed(&buf, [c + two, c + two, c + two]), Some(vec![]));
        assert_eq!(listed(&buf, [c + two, c, c]), Some(vec![0]));
    }

    #[test]
    fn each_listing_has_its_lights_cull_record() {
        let mut spot = light([5.0, 10.0, 5.0], 30.0);
        spot.color[3] = 1.0;
        spot.dir = [0.0, -1.0, 0.0, 0.5];
        let mut surface = light([-5.0, 10.0, 5.0], 8.0);
        surface.color[3] = 2.0;
        surface.surface_u = [1.0, 0.0, 0.0, 3.0];
        surface.surface_v = [0.0, 0.0, 1.0, 4.0];
        let far = light([900.0, 50.0, 0.0], 25.0);
        let mut buf = Vec::new();
        build(&[light([0.0, 5.0, 0.0], 20.0), spot, surface, far], [0.0, 5.0, 0.0], &mut buf);
        assert!(buf.len() <= capacity_words());
        let first = buf[23] as usize;
        let base = buf[7] as usize;
        let total = base - first;
        assert_eq!(buf[27], 1);
        assert_eq!(buf.len(), base + 4 * CULL_WORDS);
        for k in 0..total {
            let rec = record(&buf, buf[first + k]);
            match buf[first + k] {
                0 => assert_eq!((rec[0], rec[1], rec[3] >= 20.0, rec[7]), (0.0, 5.0, true, -2.0)),
                1 => assert_eq!((rec[1], rec[3] >= 30.0, rec[5], rec[7]), (10.0, true, -1.0, 0.5)),
                // (a SurfaceLight's reach is its range and its face's half diagonal, negated)
                2 => assert!(rec[3] <= -13.0 && rec[7] == -2.0, "{rec:?}"),
                3 => assert_eq!((rec[0], rec[1], rec[3] >= 25.0, rec[7]), (900.0, 50.0, true, -2.0)),
                other => panic!("unexpected light index {other}"),
            }
        }

        // A lone positive range in a page of inactive slots is more
        // compact in listing order. Retain its original live light index.
        let mut sparse = [light([0.; 3], 0.); 16];
        sparse[11] = light([11.; 3], 1.);
        build(&sparse, [0.; 3], &mut buf);
        assert_eq!(buf[27], 0);
        assert_eq!(listed(&buf, [11.; 3]), Some(vec![11]));
        assert_eq!(record(&buf, 11)[..3], [11.; 3]);
    }

    #[test]
    fn panel_reach_tracks_the_live_emitting_hemisphere() {
        let mut panel = light([0.; 3], 64.);
        panel.color[3] = 2.;
        panel.dir = [1., 0., 0., 0.];
        panel.surface_u = [0., 1., 0., 4.];
        panel.surface_v = [0., 0., 1., 3.];
        let mut cache = Cache::default();
        cache.update(&[panel], [0.; 3], true);
        assert!(listed(&cache.words, [-48., 0., 0.]).unwrap().is_empty());
        assert_eq!(listed(&cache.words, [63.99, 4., 3.]).unwrap(), [0]);
        assert_eq!(listed(&cache.words, [0.01, 67.99, 3.]).unwrap(), [0]);
        panel.dir[0] = -1.;
        cache.update(&[panel], [0.; 3], true);
        assert_eq!(listed(&cache.words, [-63.99, 4., 3.]).unwrap(), [0]);
        panel.dir[0] = 1.;
        assert!(cache.update(&[panel], [0.; 3], true).is_none());
        assert_eq!(listed(&cache.words, [63.99, 4., 3.]).unwrap(), [0]);
        let mut spot = light([0.; 3], 69.);
        spot.color[3] = 1.;
        spot.dir = [-1., 0., 0., 0.5];
        cache.update(&[panel, spot], [0.; 3], true);
        assert_eq!(listed(&cache.words, [-48., 0., 0.]).unwrap(), [1]);
        cache.update(&[spot, panel], [0.; 3], true);
        assert!(listed(&cache.words, [-48., 0., 0.]).unwrap().contains(&0));
        assert!(listed(&cache.words, [63.99, 4., 3.]).unwrap().contains(&1));
    }

    #[test]
    fn rows_keep_the_exact_sphere_boundary() {
        let dims = LIGHT_CELL_DIMS;
        let edge = LIGHT_CELL_STUDS;
        for p_rel in [[0.; 3], [edge; 3], [0.5 * edge, 1.5 * edge, -edge]] {
            for r_pad in [0., edge, 1.5 * edge, 3.0 * edge, edge * 3f32.sqrt()] {
                let span = CascadeSpan {
                    light: 0, p_rel, r_pad, lo: [0; 3], hi: dims.map(|n| n as i64 - 1),
                };
                let mut rows = Vec::new();
                span.rows::<{ LIGHT_CELL_DIMS[0] }>([edge; 3], dims[1], None, |cells| rows.extend(cells));
                let expected: Vec<_> = (0..cell_count(dims)).filter(|&i| {
                    let cell = [i % dims[0], i / dims[0] % dims[1], i / (dims[0] * dims[1])];
                    sphere_meets_cell(p_rel, r_pad, [edge; 3], cell.map(|n| n as i64))
                }).collect();
                assert_eq!(rows, expected);
            }
        }
    }
}
