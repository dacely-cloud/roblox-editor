//! Internal walls stop rays just below a pool that crosses two tiles.
//! Match opposing vertical faces in world space and clip only their
//! overlap. Moulded edges can cross partway along a shared wall.

use crate::mech::RAIN_SEAM;
use glam::{I64Vec2, Vec2, Vec3, Vec3Swizzles};
use rbx_dom_weak::types::Ref;
use std::collections::HashMap;

type Edge = [I64Vec2; 2];

struct Wall {
    edge: Edge,
    side: usize,
    // Each corner lies on one of the two vertical lines through the endpoints.
    column: [usize; 3],
}

#[derive(Clone, Copy)]
struct Side {
    owner: Ref,
    low: Vec2,
    high: Vec2,
}

#[derive(Default)]
pub(super) struct Seams(HashMap<Edge, [Option<Side>; 2]>);

fn wall([a, b, c]: [Vec3; 3]) -> Option<Wall> {
    let n = (b - a).cross(c - a);
    if n.y.abs() > 1e-5 * n.length() {
        return None;
    }
    let points = [a, b, c].map(|v| (v.xz().as_dvec2() * 1024.0).round().as_i64vec2());
    let mut edge = points;
    edge.sort_unstable_by_key(|p| (p.x, p.y));
    let [l, m, r] = edge;
    if l == r || (m != l && m != r) {
        return None;
    }
    let forward = n.xz().perp_dot((r - l).as_vec2());
    if forward == 0.0 {
        return None;
    }
    Some(Wall {
        edge: [l, r],
        side: usize::from(forward > 0.0),
        column: points.map(|p| usize::from(p == r)),
    })
}

impl Seams {
    pub(super) fn add(&mut self, owner: Ref, triangles: &[[Vec3; 3]]) {
        for &t in triangles {
            let Some(w) = wall(t) else { continue };
            let s = self.0.entry(w.edge).or_default()[w.side].get_or_insert(Side {
                owner,
                low: Vec2::MAX,
                high: Vec2::MIN,
            });
            if s.owner != owner {
                // Ambiguous overlapping geometry cannot establish a join.
                s.owner = Ref::none();
                continue;
            }
            for (p, k) in t.into_iter().zip(w.column) {
                s.low[k] = s.low[k].min(p.y);
                s.high[k] = s.high[k].max(p.y);
            }
        }
    }

    // Positive values are exposed above or below the neighbour. Interpolating
    // these signed heights along each triangle edge finds the exact crossings.
    pub(super) fn clip(&self, owner: Ref, triangle: [Vec3; 3]) -> Option<[[f32; 3]; 2]> {
        if self.0.is_empty() {
            return None;
        }
        let w = wall(triangle)?;
        let pair = self.0.get(&w.edge)?;
        let (a, b) = (pair[w.side]?, pair[1 - w.side]?);
        if a.owner != owner
            || b.owner.is_none()
            || b.owner == owner
            || (a.low - b.low).abs().max_element() > RAIN_SEAM
            || (a.high - b.high).abs().max_element() > RAIN_SEAM
        {
            return None;
        }
        Some([
            [0, 1, 2].map(|i| triangle[i].y - b.high[w.column[i]]),
            [0, 1, 2].map(|i| b.low[w.column[i]] - triangle[i].y),
        ])
    }
}
