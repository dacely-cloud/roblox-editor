//! Shared water table. Rasterize actual upward triangles in world coordinates,
//! then fill from open boundaries inward. A missing cell drains water, so holes,
//! curbs, shelter and the edges of separate islands stay dry.

use crate::mech::{RAIN_DEPTH, RAIN_GRID, RAIN_MAX_COVERAGE, RAIN_RELIEF, RAIN_SCALE, RAIN_SLOPE};
use glam::{IVec2, Vec2, Vec3, Vec3Swizzles};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

const ADJACENT: [IVec2; 4] = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y];
// A hard cap on samples and triangle/obstruction scans for an entire export.
// If it is exceeded, do not publish a partially filled or unsheltered grid.
const MAX_CELLS: usize = 256 * 1024;
const MAX_VISITS: u64 = 16 * 1024 * 1024;

#[derive(Default)]
struct Cell {
    y: f32,
    floor: f32,
    level: Option<f32>,
    water: f32,
}

fn hash(p: IVec2) -> f32 {
    let mut a = (p.x as u32).wrapping_mul(0x9E37_79B1) ^ (p.y as u32).wrapping_mul(0x85EB_CA77);
    a ^= a >> 16;
    a = a.wrapping_mul(0x7FEB_352D);
    a ^= a >> 15;
    a = a.wrapping_mul(0x846C_A68B);
    (a ^ (a >> 16)) as f32 / u32::MAX as f32 * 2.0 - 1.0
}

fn smooth(v: f32) -> f32 {
    v * v * (3.0 - 2.0 * v)
}

// An unresolved shallow depression can hold water even on a two-triangle
// slab. Model such relief in *studs*, independently of either UVs or tile id.
fn relief(p: Vec2) -> f32 {
    let k = p.floor().as_ivec2();
    let t = p - p.floor();
    let row = |k| hash(k) + (hash(k + IVec2::X) - hash(k)) * smooth(t.x);
    let a = row(k);
    a + (row(k + IVec2::Y) - a) * smooth(t.y)
}

fn world(p: IVec2) -> Vec2 {
    (p.as_vec2() + 0.5) * RAIN_GRID
}

fn key(p: Vec2) -> Vec2 {
    p / RAIN_GRID - 0.5
}

pub(super) fn gentle([a, b, c]: [Vec3; 3]) -> bool {
    let n = (b - a).cross(c - a);
    n.y > 0.0 && n.xz().length_squared() <= (RAIN_SLOPE * n.y).powi(2)
}

#[derive(Default)]
pub(super) struct Grid {
    cells: HashMap<IVec2, Cell>,
    visits: u64,
}

impl Grid {
    fn visit(&mut self, min: Vec2, max: Vec2, mut apply: impl FnMut(&mut HashMap<IVec2, Cell>, IVec2, Vec2)) -> Option<()> {
        let lo = key(min).ceil().as_ivec2();
        let hi = key(max).floor().as_ivec2();
        if hi.x < lo.x || hi.y < lo.y {
            return Some(());
        }
        let span = (hi - lo + IVec2::ONE).as_uvec2();
        self.visits += u64::from(span.x) * u64::from(span.y);
        if self.visits > MAX_VISITS {
            return None;
        }
        for z in lo.y..=hi.y {
            for x in lo.x..=hi.x {
                let k = IVec2::new(x, z);
                apply(&mut self.cells, k, world(k));
            }
        }
        (self.cells.len() <= MAX_CELLS).then_some(())
    }

    pub(super) fn add(&mut self, t: [Vec3; 3]) -> Option<()> {
        if !gentle(t) {
            return Some(());
        }
        let [a, b, c] = t;
        let (u, v) = (b.xz() - a.xz(), c.xz() - a.xz());
        let det = u.perp_dot(v);
        self.visit(a.min(b).min(c).xz(), a.max(b).max(c).xz(), |cells, k, p| {
            let d = p - a.xz();
            let (i, j) = (d.perp_dot(v) / det, u.perp_dot(d) / det);
            if i >= -1e-5 && j >= -1e-5 && i + j <= 1.00001 {
                let y = a.y + (b.y - a.y) * i + (c.y - a.y) * j;
                cells
                    .entry(k)
                    .and_modify(|c| c.y = c.y.max(y))
                    .or_insert_with(|| Cell { y, ..Cell::default() });
            }
        })
    }

    // Test the vertical rain ray against a part's oriented bounds. Clip the
    // work to the support footprint, even for enormous baseplates.
    pub(super) fn shade(&mut self, blockers: &[super::Bounds]) -> Option<()> {
        if self.cells.is_empty() {
            return Some(());
        }
        let mut low = Vec2::splat(f32::MAX);
        let mut high = Vec2::splat(f32::MIN);
        let mut bottom = f32::MAX;
        for (&k, cell) in &self.cells {
            low = low.min(world(k));
            high = high.max(world(k));
            bottom = bottom.min(cell.y);
        }
        for blocker in blockers {
            let cf = blocker.at;
            let half = blocker.size * 0.5;
            let e = cf.rot.abs() * half;
            if cf.pos.y + e.y <= bottom {
                continue;
            }
            let lo = low.max((cf.pos - e).xz());
            let hi = high.min((cf.pos + e).xz());
            let axis = cf.rot.transpose() * Vec3::Y;
            self.visit(lo, hi, |cells, k, p| {
                let Some(c) = cells.get(&k) else { return };
                let from = cf.rot.transpose() * (Vec3::new(p.x, c.y, p.y) - cf.pos);
                let mut enter = 0.0f32;
                let mut leave = f32::INFINITY;
                for i in 0..3 {
                    if axis[i].abs() < 1e-6 {
                        if from[i].abs() > half[i] {
                            return;
                        }
                    } else {
                        let a = (-half[i] - from[i]) / axis[i];
                        let b = (half[i] - from[i]) / axis[i];
                        enter = enter.max(a.min(b));
                        leave = leave.min(a.max(b));
                    }
                }
                if leave > enter {
                    cells.remove(&k);
                }
            })?;
        }
        Some(())
    }

    pub(super) fn fill(&mut self, wet: f32) {
        // Min-heap with a total, monotonic float key and deterministic ties.
        let mut edge = BinaryHeap::new();
        let item = |p: IVec2, h: f32| {
            let b = h.to_bits();
            Reverse((if h.is_sign_negative() { !b } else { b ^ (1 << 31) }, p.x, p.y))
        };
        for (&k, c) in &mut self.cells {
            let p = world(k) / RAIN_SCALE;
            c.floor = c.y + RAIN_RELIEF * (relief(p) + relief(p * 2.0) * 0.5 + relief(p * 4.0) * 0.25) / 1.75;
        }
        // A step down lets water run off. A step up is a wall, not a drain.
        for (&p, c) in &self.cells {
            if ADJACENT
                .iter()
                .any(|d| self.cells.get(&(p + *d)).is_none_or(|n| c.y - n.y > RAIN_GRID * RAIN_SLOPE))
            {
                edge.push(item(p, c.floor));
            }
        }
        // Mark the outlets before processing the first (lowest) one.
        for &Reverse((_, x, z)) in &edge {
            if let Some(c) = self.cells.get_mut(&IVec2::new(x, z)) {
                c.level = Some(c.floor);
            }
        }
        while let Some(Reverse((_, x, z))) = edge.pop() {
            let p = IVec2::new(x, z);
            let level = self.cells[&p].level.unwrap_or_default();
            for adjacent in ADJACENT {
                let next = p + adjacent;
                let Some(cell) = self.cells.get_mut(&next) else { continue };
                if cell.level.is_some() {
                    continue;
                }
                let surface = level.max(cell.floor);
                cell.level = Some(surface);
                cell.water = RAIN_MAX_COVERAGE * smooth(((surface - cell.floor) * wet / RAIN_DEPTH).clamp(0.0, 1.0));
                edge.push(item(next, surface));
            }
        }
    }

    fn receiver(&self, q: IVec2, y: f32) -> Option<&Cell> {
        self.cells
            .get(&q)
            .filter(|c| (c.y - y).abs() <= RAIN_GRID * RAIN_SLOPE * std::f32::consts::SQRT_2)
    }

    // Shade removed sheltered cells, while an exposed but drained cell is
    // still present. Only the top receiver at this height can carry a film.
    pub(super) fn exposed(&self, at: Vec3) -> bool {
        self.receiver((at.xz() / RAIN_GRID).floor().as_ivec2(), at.y).is_some()
    }

    pub(super) fn sample(&self, at: Vec3) -> f32 {
        let p = key(at.xz());
        let k = p.floor().as_ivec2();
        let weight = p - p.floor();
        let depth = |q: IVec2| self.receiver(q, at.y).map_or(0.0, |c| c.water);
        let row = |q| depth(q) * (1.0 - weight.x) + depth(q + IVec2::X) * weight.x;
        row(k) * (1.0 - weight.y) + row(k + IVec2::Y) * weight.y
    }
}
