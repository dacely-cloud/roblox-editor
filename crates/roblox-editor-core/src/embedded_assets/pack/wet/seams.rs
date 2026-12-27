//! Internal walls stop rays just below a pool that crosses two tiles.
//! Match opposing vertical faces in world space. A perimeter, exposed
//! riser, bridge or hole has no matching side and keeps its geometry.

use crate::mech::RAIN_SEAM;
use glam::{I64Vec2, Vec3, Vec3Swizzles};
use rbx_dom_weak::types::Ref;
use std::collections::HashMap;

type Edge = [I64Vec2; 2];

#[derive(Clone, Copy)]
struct Side {
    owner: Ref,
    low: f32,
    high: f32,
}

#[derive(Default)]
pub(super) struct Seams(HashMap<Edge, [Option<Side>; 2]>);

fn wall([a, b, c]: [Vec3; 3]) -> Option<(Edge, usize, f32, f32)> {
    let n = (b - a).cross(c - a);
    if n.y.abs() > 1e-5 * n.length() {
        return None;
    }
    let mut edge = [a, b, c].map(|v| (v.xz().as_dvec2() * 1024.0).round().as_i64vec2());
    edge.sort_unstable_by_key(|p| (p.x, p.y));
    let [l, m, r] = edge;
    if l == r || (m != l && m != r) {
        return None;
    }
    let forward = n.xz().perp_dot((r - l).as_vec2());
    if forward == 0.0 {
        return None;
    }
    Some(([l, r], usize::from(forward > 0.0), a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y)))
}

impl Seams {
    pub(super) fn add(&mut self, owner: Ref, triangles: &[[Vec3; 3]]) {
        for &t in triangles {
            let Some((edge, index, low, high)) = wall(t) else { continue };
            let entry = &mut self.0.entry(edge).or_default()[index];
            if let Some(s) = entry {
                if s.owner == owner {
                    s.low = s.low.min(low);
                    s.high = s.high.max(high);
                } else {
                    // Ambiguous overlapping geometry cannot establish a join.
                    s.owner = Ref::none();
                }
            } else {
                *entry = Some(Side { owner, low, high });
            }
        }
    }

    pub(super) fn inside(&self, owner: Ref, triangle: [Vec3; 3]) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let Some((edge, i, _, _)) = wall(triangle) else { return false };
        let Some(pair) = self.0.get(&edge) else { return false };
        let (Some(a), Some(b)) = (pair[i], pair[1 - i]) else { return false };
        a.owner == owner
            && b.owner.is_some()
            && b.owner != owner
            && (a.low - b.low).abs() <= RAIN_SEAM
            && (a.high - b.high).abs() <= RAIN_SEAM
    }
}
