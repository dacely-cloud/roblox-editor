//! GeometryService:FragmentAsync's cut: a solid's polygons taken apart into
//! the Voronoi cells of the given sites. Each cell is a convex body; the
//! solid's faces are clipped to it, and the cell's own walls, where they lie
//! inside the solid, close the cut. Faces are only ever clipped, so a mesh
//! that is not closed never gives a piece larger than itself.

use glam::{DMat3, DVec3};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

use super::csg::{Plane, Poly, Solid};
use roblox_editor_core::math::Xform;

/// The solid's box in its part's frame: its six planes, faces and diagonal.
struct Bounds {
    planes: Vec<Plane>,
    faces: Vec<Poly>,
    center: DVec3,
    diagonal: f64,
}

impl Bounds {
    fn of(polys: &[Poly], frame: &Xform) -> Bounds {
        let rot = frame.rot.as_dmat3();
        let inv = rot.transpose();
        let (lo, hi) = polys
            .iter()
            .flat_map(|p| p.v.iter())
            .fold((DVec3::MAX, DVec3::MIN), |(lo, hi), v| (lo.min(inv * *v), hi.max(inv * *v)));
        let (center, half) = ((lo + hi) * 0.5, (hi - lo) * 0.5);
        let diagonal = (hi - lo).length().max(1e-3);
        let planes: Vec<Plane> = (0..6)
            .map(|i| {
                let axis = DVec3::AXES[i / 2] * if i % 2 == 0 { 1.0 } else { -1.0 };
                Plane::new(rot * axis, axis.dot(center) + half[i / 2])
            })
            .collect();
        let center = rot * center;
        let faces = (0..6)
            .filter_map(|i| {
                let others = planes.iter().enumerate().filter(|(j, _)| j / 2 != i / 2).map(|(_, p)| p);
                clipped(wall(&planes[i], center, diagonal)?, others)
            })
            .collect();
        Bounds { planes, faces, center, diagonal }
    }
}

/// A square on `plane` that covers everything within `reach` of `near`.
fn wall(plane: &Plane, near: DVec3, reach: f64) -> Option<Poly> {
    let n = plane.normal();
    let at = near - n * plane.distance(near);
    let up = if n.y.abs() < 0.9 { DVec3::Y } else { DVec3::X };
    let x = up.cross(n).normalize();
    let axes = DMat3::from_cols(x, n.cross(x), n);
    let corner = |a: f64, b: f64| at + axes * DVec3::new(a * reach, b * reach, 0.0);
    Poly::new(vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)], [1.0; 3])
}

fn clipped<'a>(poly: Poly, planes: impl IntoIterator<Item = &'a Plane>) -> Option<Poly> {
    planes.into_iter().try_fold(poly, |p, plane| p.behind(plane))
}

/// A site by its distance, the nearest first out of a heap.
struct Near(f64, usize);

impl PartialEq for Near {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Near {}
impl PartialOrd for Near {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Near {
    fn cmp(&self, other: &Self) -> Ordering {
        other.0.total_cmp(&self.0).then(other.1.cmp(&self.1))
    }
}

/// One site's cell inside the box: its walls, with the site behind each.
struct Cell {
    walls: Vec<(usize, Poly)>,
    lo: DVec3,
    hi: DVec3,
}

impl Cell {
    /// Nearest sites first: once half the way to the next one is farther
    /// than the cell's farthest corner, no other site can cut it.
    fn of(site: usize, sites: &[DVec3], bounds: &Bounds) -> Option<Cell> {
        let s = sites[site];
        let farthest = |faces: &[Poly], walls: &[(usize, Poly)]| {
            faces
                .iter()
                .chain(walls.iter().map(|w| &w.1))
                .flat_map(|p| p.v.iter())
                .map(|v| v.distance(s))
                .fold(0.0, f64::max)
        };
        let mut faces = bounds.faces.clone();
        let mut walls: Vec<(usize, Poly)> = Vec::new();
        let mut reach = farthest(&faces, &walls);
        let mut near: BinaryHeap<Near> =
            sites.iter().enumerate().map(|(i, o)| Near(o.distance(s), i)).filter(|n| n.0 > 0.0).collect();
        while let Some(Near(distance, other)) = near.pop() {
            if distance * 0.5 > reach {
                break;
            }
            let n = (sites[other] - s) / distance;
            let plane = Plane::new(n, n.dot((s + sites[other]) * 0.5));
            if !faces.iter().chain(walls.iter().map(|w| &w.1)).any(|p| p.crosses(&plane)) {
                continue;
            }
            let new = wall(&plane, bounds.center, bounds.diagonal)
                .and_then(|w| clipped(w, bounds.planes.iter().chain(walls.iter().map(|w| w.1.plane()))));
            faces = faces.into_iter().filter_map(|p| p.behind(&plane)).collect();
            walls = walls.into_iter().filter_map(|(o, p)| Some((o, p.behind(&plane)?))).collect();
            walls.extend(new.map(|w| (other, w)));
            if faces.is_empty() && walls.is_empty() {
                return None;
            }
            reach = farthest(&faces, &walls);
        }
        let (lo, hi) = faces
            .iter()
            .chain(walls.iter().map(|w| &w.1))
            .flat_map(|p| p.v.iter())
            .fold((DVec3::MAX, DVec3::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
        const SLACK: DVec3 = DVec3::splat(1e-4);
        Some(Cell { walls, lo: lo - SLACK, hi: hi + SLACK })
    }

    fn part_of(&self, poly: &Poly, lo: DVec3, hi: DVec3) -> Option<Poly> {
        if lo.cmpgt(self.hi).any() || hi.cmplt(self.lo).any() {
            return None;
        }
        clipped(poly.clone(), self.walls.iter().map(|w| w.1.plane()))
    }
}

/// The solid `base` of a part at `frame`, one list of polygons for each
/// group of sites. The cut's own faces take `color`.
pub fn fragments(base: &[Poly], frame: &Xform, groups: &[Vec<DVec3>], color: [f32; 3]) -> Vec<Vec<Poly>> {
    let sites: Vec<DVec3> = groups.iter().flatten().copied().collect();
    let group_of: Vec<usize> = groups.iter().enumerate().flat_map(|(i, g)| g.iter().map(move |_| i)).collect();
    let bounds = Bounds::of(base, frame);
    let solid = Solid::new(base.to_vec());
    let boxes: Vec<(DVec3, DVec3)> = base
        .iter()
        .map(|p| p.v.iter().fold((DVec3::MAX, DVec3::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v))))
        .collect();
    let mut first = 0;
    groups
        .iter()
        .enumerate()
        .map(|(gi, group)| {
            let cells: Vec<Cell> = (first..first + group.len()).filter_map(|i| Cell::of(i, &sites, &bounds)).collect();
            first += group.len();
            let mut out = Vec::new();
            for (poly, (lo, hi)) in base.iter().zip(&boxes) {
                let parts: Vec<Poly> = cells.iter().filter_map(|c| c.part_of(poly, *lo, *hi)).collect();
                // Cells of one group meet without a seam: a face that lies in
                // them altogether stays whole.
                if parts.len() > 1 && parts.iter().map(Poly::area).sum::<f64>() > poly.area() * (1.0 - 1e-6) {
                    out.push(poly.clone());
                } else {
                    out.extend(parts);
                }
            }
            for cell in cells {
                let cut: Vec<Poly> = cell
                    .walls
                    .into_iter()
                    .filter(|(other, _)| group_of[*other] != gi)
                    .map(|(_, p)| p.with_color(color))
                    .collect();
                out.extend(solid.inside(cut));
            }
            out
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::csg::{part_polys, triangles, MeshFace, Shape};
    use super::*;
    use glam::{Mat3, Vec2, Vec3};

    fn volume(polys: &[Poly]) -> f64 {
        triangles(polys).iter().map(|(t, _)| t[0].dot(t[1].cross(t[2])) / 6.0).sum()
    }
    fn open_edges(polys: &[Poly]) -> usize {
        let k = |p: DVec3| (p * 1e4).round().as_i64vec3();
        let mut edges: std::collections::HashMap<_, i32> = std::collections::HashMap::new();
        for (t, _) in &triangles(polys) {
            for i in 0..3 {
                *edges.entry((k(t[i]), k(t[(i + 1) % 3]))).or_default() += 1;
            }
        }
        edges.iter().filter(|((a, b), n)| edges.get(&(*b, *a)).copied().unwrap_or(0) != **n).count()
    }
    fn some_sites(n: usize, spread: f64) -> Vec<DVec3> {
        let mut x = 7u64;
        let mut next = || {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((x >> 33) as f64 / (1u64 << 31) as f64 - 0.5) * spread
        };
        (0..n).map(|_| DVec3::new(next(), next(), next())).collect()
    }

    #[test]
    fn closed_pieces_fill_the_solid() {
        let frame = Xform { pos: Vec3::new(3.0, -2.0, 5.0), rot: Mat3::from_rotation_y(0.4) };
        for shape in [Shape::Block, Shape::Ball, Shape::Wedge] {
            let base = part_polys(&shape, &frame, Vec3::new(4.0, 4.0, 4.0), [0.5; 3]);
            let sites: Vec<DVec3> = some_sites(24, 4.0).into_iter().map(|s| s + frame.pos.as_dvec3()).collect();
            // Twelve sites one by one, and the others as one fragment.
            let mut groups: Vec<Vec<DVec3>> = sites[..12].iter().map(|s| vec![*s]).collect();
            groups.push(sites[12..].to_vec());
            let pieces = fragments(&base, &frame, &groups, [1.0, 0.0, 0.0]);
            let total: f64 = pieces.iter().map(|p| volume(p)).sum();
            assert!((total - volume(&base)).abs() < 1e-3, "{shape:?}: {total} of {}", volume(&base));
            for p in &pieces {
                assert_eq!(open_edges(p), 0, "{shape:?}");
            }
        }
    }

    #[test]
    fn a_face_inside_one_fragment_stays_whole() {
        let frame = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };
        let base = part_polys(&Shape::Block, &frame, Vec3::splat(4.0), [0.5; 3]);
        let pieces = fragments(&base, &frame, &[some_sites(40, 4.0)], [1.0; 3]);
        assert_eq!(pieces[0].len(), 6);
    }

    #[test]
    fn an_open_mesh_gives_no_piece_larger_than_itself() {
        // A box without its top and one side.
        let frame = Xform { pos: Vec3::new(1.0, 2.0, 3.0), rot: Mat3::from_rotation_x(0.3) };
        let mut base = part_polys(&Shape::Block, &frame, Vec3::new(3.0, 2.0, 2.5), [0.5; 3]);
        base.truncate(4);
        let sites: Vec<Vec<DVec3>> = some_sites(10, 3.0).into_iter().map(|s| vec![s + frame.pos.as_dvec3()]).collect();
        let inv = frame.rot.as_dmat3().transpose();
        for p in fragments(&base, &frame, &sites, [1.0; 3]).iter().flatten() {
            for v in &p.v {
                let local = (inv * (*v - frame.pos.as_dvec3())).abs();
                assert!(local.cmple(DVec3::new(1.5, 1.0, 1.25) + 1e-3).all(), "{local}");
            }
        }
    }

    #[test]
    fn texture_coordinates_survive_the_cut() {
        // A tetrahedron whose uv is its x and y.
        let at = [Vec3::new(-0.5, -0.5, -0.5), Vec3::new(0.5, -0.5, -0.5), Vec3::new(0.0, 0.5, 0.0), Vec3::new(0.0, -0.5, 0.5)];
        let faces: Vec<MeshFace> = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]]
            .map(|f| {
                let at = f.map(|i: usize| at[i]);
                MeshFace { at, uv: Some(at.map(|p| Vec2::new(p.x, p.y))), color: [1.0; 3] }
            })
            .to_vec();
        let frame = Xform { pos: Vec3::new(100.0, 0.0, 0.0), rot: Mat3::IDENTITY };
        let base = part_polys(&Shape::Mesh(faces, Vec3::ZERO), &frame, Vec3::splat(2.0), [1.0; 3]);
        let groups = [vec![DVec3::new(99.6, 0.0, 0.0)], vec![DVec3::new(100.4, 0.0, 0.0)]];
        let mut kept = 0;
        for (at, paint) in fragments(&base, &frame, &groups, [1.0; 3]).iter().flat_map(|p| triangles(p)) {
            let Some(uv) = paint.uv else { continue };
            for (p, uv) in at.iter().zip(uv) {
                let want = Vec2::new((p.x - 100.0) as f32, p.y as f32) * 0.5;
                assert!(uv.distance(want) < 1e-4, "{uv} at {p}");
                kept += 1;
            }
        }
        assert!(kept > 12);
    }

    #[test]
    #[ignore = "a measurement"]
    fn cut_times() {
        let frame = Xform { pos: Vec3::ZERO, rot: Mat3::IDENTITY };
        let base = part_polys(&Shape::Ball, &frame, Vec3::splat(4.0), [0.5; 3]);
        for n in [8, 64, 343] {
            let groups: Vec<Vec<DVec3>> = some_sites(n, 4.0).into_iter().map(|s| vec![s]).collect();
            let t = std::time::Instant::now();
            let pieces = fragments(&base, &frame, &groups, [1.0; 3]);
            println!("{n} sites: {:?}, {} polygons", t.elapsed(), pieces.iter().map(Vec::len).sum::<usize>());
        }
    }
}
