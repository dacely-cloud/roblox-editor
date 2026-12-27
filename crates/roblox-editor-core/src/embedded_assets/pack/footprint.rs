//! Horizontal contact mask for the Studio mirror. The existing Cover
//! protocol samples 24 by 24 cell centers in the mesh's local XZ bounds.
//! Count a cell once, even through a double-sided cap or overlapping shells.
//! An empty string of hits is distinct from an unavailable measurement.
use crate::mesh::MeshData;

const SIDE: usize = 24;
const FULL: u32 = (1 << SIDE) - 1;

/// A row of bits for each sample line. Missing means the mesh deforms or
/// its local bounds could not be recovered.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Footprint([u32; SIDE]);

impl Footprint {
    pub(super) fn measure(mesh: &MeshData, faces: u8) -> Option<Self> {
        if mesh.skin.is_some()
            || !mesh.min.is_finite()
            || !mesh.max.is_finite()
            || !mesh.positions.len().is_multiple_of(3)
        {
            return None;
        }
        if faces & (1 << 1) != 0 {
            return Some(Self([FULL; SIDE]));
        }
        let mut result = Self([0; SIDE]);
        let origin = glam::dvec2(mesh.min.x.into(), mesh.min.z.into());
        let extent = glam::dvec2(mesh.max.x.into(), mesh.max.z.into()) - origin;
        if extent.min_element() <= 0.0 {
            return Some(result);
        }
        let scale = SIDE as f64 / extent;
        let project = |p: glam::Vec3| (glam::dvec2(p.x.into(), p.z.into()) - origin) * scale;
        for triangle in mesh.positions.chunks_exact(3) {
            let (a, b, c) = (project(triangle[0]), project(triangle[1]), project(triangle[2]));
            if !a.is_finite() || !b.is_finite() || !c.is_finite() {
                return None;
            }
            result.fill(a, b, c);
        }
        Some(result)
    }
    /// The intersection of a horizontal line and one projected triangle
    /// is an interval. Add the entire span with one OR. Split vertices and
    /// shared edges cannot leave holes between adjacent sample rows.
    fn fill(&mut self, mut a: glam::DVec2, mut b: glam::DVec2, mut c: glam::DVec2) {
        if a.y > b.y {
            std::mem::swap(&mut a, &mut b);
        }
        if b.y > c.y {
            std::mem::swap(&mut b, &mut c);
        }
        if a.y > b.y {
            std::mem::swap(&mut a, &mut b);
        }
        let columns = |v: f64| (v - 0.5).ceil() as usize;
        let end = |v: f64| ((v + 0.5).floor() as usize).min(SIDE);
        let start = columns(a.y);
        let stop = end(c.y);
        if start >= stop || (b - a).perp_dot(c - a) == 0.0 {
            return;
        }
        for row in start..stop {
            if self.0[row] == FULL {
                continue;
            }
            let y = row as f64 + 0.5;
            let x = |lo: glam::DVec2, hi: glam::DVec2| lo.x + (y - lo.y) / (hi.y - lo.y) * (hi.x - lo.x);
            let left = x(a, c);
            let right = if y < b.y || b.y == c.y { x(a, b) } else { x(b, c) };
            let l = columns(left.min(right));
            let r = end(left.max(right));
            if l < r {
                self.0[row] |= (1 << r) - (1 << l);
            }
        }
    }

    pub(super) fn full(&self) -> bool {
        self.0.iter().all(|&row| row == FULL)
    }

    pub(super) fn marks(&self) -> String {
        let mut marks = String::with_capacity(SIDE * SIDE);
        for &row in &self.0 {
            for x in 0..SIDE {
                marks.push(if row & (1 << x) != 0 { '1' } else { '0' });
            }
        }
        marks
    }
    pub(super) fn read(marks: &str) -> Option<Self> {
        if marks.len() != SIDE * SIDE {
            return None;
        }
        let mut result = Self([0; SIDE]);
        for (row, bytes) in result.0.iter_mut().zip(marks.as_bytes().chunks_exact(SIDE)) {
            for (x, &byte) in bytes.iter().enumerate() {
                match byte {
                    b'1' => *row |= 1 << x,
                    b'0' => (),
                    _ => return None,
                }
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::dvec2;

    #[test]
    fn keeps_holes_and_exact_line_endpoints_on_both_windings() {
        let mut cells = Footprint([0; SIDE]);
        let [a, b, c, d] = [dvec2(0.5, 0.5), dvec2(0.5, 8.5), dvec2(6.5, 8.5), dvec2(6.5, 0.5)];
        cells.fill(a, b, c);
        cells.fill(c, d, a);
        cells.fill(a, d, c);
        cells.fill(a, d, d);
        let marks = cells.marks();
        assert_eq!(marks, ("1".repeat(7) + &"0".repeat(SIDE - 7)).repeat(9) + &"0".repeat((SIDE - 9) * SIDE));
        assert_eq!(Footprint::read(&marks), Some(cells));
        assert_eq!(Footprint::read(&marks[1..]), None);
        assert_eq!(Footprint::read(&marks.replace('0', "X")), None);
        assert!(!cells.full());
    }
}
