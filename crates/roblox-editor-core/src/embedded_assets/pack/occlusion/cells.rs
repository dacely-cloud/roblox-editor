//! Interior regions of an undeformed, opaque visual mesh. Use these only with
//! the same immutable URI, topology, size transform and opaque material. The
//! client must also exclude clipping, local fading and a camera inside the part.

use std::collections::HashMap;

type Point = [f64; 3];
type Triangle = [u32; 3];
type Cell = [u16; 6];

pub(super) struct Interior {
    /// Six little-endian u16 values per box, lower XYZ followed by upper XYZ.
    /// An endpoint t is at (t / 65535 - 0.5) times the drawn extent.
    pub(super) bounds: Vec<u8>,
    /// Exact rendered extents of complete box components. Six little-endian
    /// f32s (low XYZ, high XYZ) in the normalized local space of the mesh.
    pub(super) cuboids: Vec<u8>,
    /// Source extent used by assets::normalize_mesh, before instance scaling.
    pub(super) extent: [f32; 3],
}

const UNIT: f64 = u16::MAX as f64;
const PAD: f64 = f32::EPSILON as f64;

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn include(lo: &mut Point, hi: &mut Point, point: Point) {
    for i in 0..3 {
        lo[i] = lo[i].min(point[i]);
        hi[i] = hi[i].max(point[i]);
    }
}

/// Only FileMesh 2.00 has the single static level and vertex layout proved
/// here. Validate both complete spans before using either count to allocate.
pub(super) fn boxes(bytes: &[u8]) -> Option<Interior> {
    let body = bytes
        .strip_prefix(b"version 2.00\n")
        .or_else(|| bytes.strip_prefix(b"version 2.00\r\n"))?;
    let header = body.get(..12)?;
    let stride = header[2] as usize;
    if header[..2] != [12, 0] || !matches!(stride, 36 | 40) || header[3] != 12 {
        return None;
    }
    let nv = word(&header[4..]) as usize;
    let nf = word(&header[8..]) as usize;
    let split = nv.checked_mul(stride)?.checked_add(12)?;
    if split.checked_add(nf.checked_mul(12)?)? != body.len() || nf == 0 {
        return None;
    }

    let mut lookup = HashMap::with_capacity(nv);
    let mut remap = Vec::with_capacity(nv);
    let mut points = Vec::new();
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for v in body[12..split].chunks_exact(stride) {
        if stride == 40 && v[39] != 255 || !v[..32].chunks_exact(4).all(|b| f32::from_bits(word(b)).is_finite()) {
            return None;
        }
        let p = [0, 4, 8].map(|offset| f32::from_bits(word(&v[offset..])));
        // Exact position identity across UV / normal seams, including signed zero.
        let key = p.map(|x| if x == 0.0 { 0 } else { x.to_bits() });
        remap.push(*lookup.entry(key).or_insert_with(|| {
            let index = points.len() as u32;
            let p = p.map(f64::from);
            include(&mut lo, &mut hi, p);
            points.push(p);
            index
        }));
    }
    drop(lookup);
    let mut faces = Vec::with_capacity(nf);
    let (mut used_lo, mut used_hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for record in body[split..].chunks_exact(12) {
        let corner = |i| remap.get(word(&record[i..]) as usize).copied();
        let f = [corner(0)?, corner(4)?, corner(8)?];
        for v in f {
            include(&mut used_lo, &mut used_hi, points[v as usize]);
        }
        if f[0] != f[1] && f[1] != f[2] && f[2] != f[0] {
            faces.push(f);
        }
    }
    drop(remap);
    // A loader using all vertices and one using only referenced corners
    // must agree on the placement. Reject an ambiguous or collapsed fit.
    if used_lo != lo || used_hi != hi || (0..3).any(|i| lo[i] >= hi[i]) {
        return None;
    }
    // Reproduce the actual upload's f32 math, including its extent floor.
    let extent = [0, 1, 2].map(|i| (hi[i] as f32 - lo[i] as f32).max(1e-4));
    let center = [0, 1, 2].map(|i| (hi[i] as f32 + lo[i] as f32) * 0.5);
    if !extent.into_iter().chain(center).all(f32::is_finite) {
        return None;
    }
    let uploaded: Vec<Point> = points
        .iter()
        .map(|p| [0, 1, 2].map(|i| f64::from((p[i] as f32 - center[i]) / extent[i])))
        .collect();

    let neighbors = adjacency(&faces);
    let mut seen = vec![false; faces.len()];
    let mut queue = Vec::new();
    let mut cells = Vec::new();
    let mut cuboids = Vec::new();
    for first in 0..faces.len() {
        if seen[first] {
            continue;
        }
        queue.clear();
        queue.push(first);
        seen[first] = true;
        let mut cursor = 0;
        let mut closed = true;
        while cursor < queue.len() {
            for next in neighbors[queue[cursor]] {
                if next == usize::MAX {
                    closed = false;
                } else if !seen[next] {
                    seen[next] = true;
                    queue.push(next);
                }
            }
            cursor += 1;
        }
        if !closed {
            continue;
        }
        let triangles = |vertices: &[Point], face: usize| faces[face].map(|v| vertices[v as usize]);
        let raw = || queue.iter().map(|&face| triangles(&points, face));
        let Some(cell) = fit(raw(), lo, hi) else {
            continue;
        };
        // Recheck the quantized cell on both the source and the uploaded mesh.
        if raw().all(|f| inside(f, cell, lo, hi))
            && queue
                .iter()
                .all(|&f| inside(triangles(&uploaded, f), cell, [-0.5; 3], [0.5; 3]))
        {
            cells.push(cell);
            // Only certify a surface if the source and upload agree on the
            // interior. A rounded center can shift the whole displayed mesh.
            let display = || queue.iter().map(|&face| triangles(&uploaded, face));
            if let Some(sides) = box_surface(raw()).and_then(|_| box_surface(display())) {
                cuboids.extend(sides.into_iter().flat_map(f32::to_le_bytes));
            }
        }
    }
    if cells.is_empty() {
        return None;
    }
    cells.sort_unstable();
    cells.dedup();
    let bounds = cells.into_iter().flatten().flat_map(u16::to_le_bytes).collect();
    Some(Interior {
        bounds,
        cuboids,
        extent,
    })
}

/// Only called on a component with paired, oppositely directed edges.
/// If every nondegenerate triangle lies on an outward face of the box,
/// coverage cannot end within a face. An interior is not a camera surface:
/// sloped and recessed faces must not become rectangular obstacles.
fn box_surface(faces: impl Iterator<Item = [Point; 3]> + Clone) -> Option<[f32; 6]> {
    let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for point in faces.clone().flatten() {
        include(&mut lo, &mut hi, point);
    }
    if (0..3).any(|i| lo[i] >= hi[i]) {
        return None;
    }
    for face in faces {
        let outside = (0..3).any(|i| {
            let coordinate = face[0][i];
            if face[1][i] != coordinate || face[2][i] != coordinate {
                return false;
            }
            let (p, q) = cross_terms(face, i);
            (coordinate == lo[i] && p < q) || (coordinate == hi[i] && p > q)
        });
        if !outside {
            return None;
        }
    }
    Some(std::array::from_fn(
        |i| {
            if i < 3 { lo[i] as f32 } else { hi[i - 3] as f32 }
        },
    ))
}

/// An edge must have exactly one opposite mate. A missing, duplicated or
/// misoriented edge leaves every incident component uncertified.
fn adjacency(faces: &[Triangle]) -> Vec<[usize; 3]> {
    let mut edges = HashMap::with_capacity(faces.len() * 3 / 2);
    let mut neighbors = vec![[usize::MAX; 3]; faces.len()];
    for (face, t) in faces.iter().enumerate() {
        for i in 0..3 {
            let (a, b) = (t[i], t[(i + 1) % 3]);
            let key = (u64::from(a.min(b)) << 32) | u64::from(a.max(b));
            let index = face * 3 + i;
            let first = edges.entry(key).or_insert(index);
            if *first == index || *first == usize::MAX {
                continue;
            }
            let (f, k) = (*first / 3, *first % 3);
            let previous = neighbors[f][k];
            if previous != usize::MAX {
                // A third incident face also invalidates the first pair.
                neighbors[f][k] = usize::MAX;
                neighbors[previous / 3][previous % 3] = usize::MAX;
                *first = usize::MAX;
            } else if faces[f][k] == b {
                neighbors[f][k] = index;
                neighbors[face][i] = *first;
            } else {
                *first = usize::MAX;
            }
        }
    }
    for edge in neighbors.iter_mut().flatten() {
        if *edge != usize::MAX {
            *edge /= 3;
        }
    }
    neighbors
}

fn cross_terms([a, b, c]: [Point; 3], i: usize) -> (f64, f64) {
    let (j, k) = ((i + 1) % 3, (i + 2) % 3);
    ((b[j] - a[j]) * (c[k] - a[k]), (b[k] - a[k]) * (c[j] - a[j]))
}

/// Find a uniform inset satisfying every outward-facing half-space.
/// Fit is only a proposal. Never infer occupancy from an AABB alone.
fn fit(faces: impl Iterator<Item = [Point; 3]> + Clone, lo: Point, hi: Point) -> Option<Cell> {
    let (mut low, mut high) = (hi, lo);
    for p in faces.clone().flatten() {
        include(&mut low, &mut high, p);
    }
    let mut inset = 0.0f64;
    for face in faces {
        let (mut depth, mut load, mut norm) = (0., 0., 0.);
        for i in 0..3 {
            let (p, q) = cross_terms(face, i);
            let n = p - q;
            depth += n * (face[0][i] - (low[i] + high[i]) * 0.5);
            load += n.abs() * ((high[i] - low[i]) * 0.5);
            norm += n.abs();
        }
        if depth <= 0. {
            return None;
        }
        inset = inset.max((load - depth) / norm);
    }
    let mut cell = [0; 6];
    for i in 0..3 {
        let span = hi[i] - lo[i];
        let a = (((low[i] - lo[i] + inset) / span + PAD) * UNIT).ceil();
        let b = (((high[i] - lo[i] - inset) / span - PAD) * UNIT).floor();
        if !(0. <= a && a < b && b <= UNIT) {
            return None;
        }
        cell[i] = a as u16;
        cell[i + 3] = b as u16;
    }
    Some(cell)
}

/// For any point inside all these oriented planes, all faces project with
/// positive winding on its surrounding sphere. Paired opposite edges cancel,
/// so coverage is constant and positive. Convexity of the mesh is unnecessary.
///
/// Bound the maximum signed distance over the entire box expanded one f32
/// epsilon in normalized mesh space. Clear the positive denominator UNIT.
/// Each determinant term has at most 10 rounded f64 operations along a path
/// (4 cross, 3 interpolation, 1 product, 2 sums). Ten machine epsilons cover
/// that error and calculation of the absolute-product bound itself. Inputs
/// are binary32, so even triple products fit the normal range of binary64.
fn inside(face: [Point; 3], cell: Cell, lo: Point, hi: Point) -> bool {
    let (mut support, mut magnitude) = (0., 0.);
    for i in 0..3 {
        let (p, q) = cross_terms(face, i);
        let side = |t: f64| (p - q) * ((lo[i] - face[0][i]) * (UNIT - t) + (hi[i] - face[0][i]) * t);
        let left = f64::from(cell[i]) - PAD * UNIT;
        let right = f64::from(cell[i + 3]) + PAD * UNIT;
        support += side(left).max(side(right));
        let scale = (hi[i] - face[0][i]).abs().max((lo[i] - face[0][i]).abs());
        magnitude += (p.abs() + q.abs()) * scale;
    }
    support < -(10. * f64::EPSILON * UNIT) * magnitude
}

#[cfg(test)]
mod tests {
    use super::*;

    type Face = [[f32; 3]; 3];

    fn cube() -> [Face; 12] {
        let p = [
            [0., 0., 0.],
            [1., 0., 0.],
            [1., 1., 0.],
            [0., 1., 0.],
            [0., 0., 1.],
            [1., 0., 1.],
            [1., 1., 1.],
            [0., 1., 1.],
        ];
        [
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 4, 7],
            [0, 7, 3],
            [1, 2, 6],
            [1, 6, 5],
            [0, 1, 5],
            [0, 5, 4],
            [3, 7, 6],
            [3, 6, 2],
        ]
        .map(|f| f.map(|i| p[i]))
    }

    /// Give every face its own vertex records, as at UV and normal seams.
    fn file(faces: &[Face], alpha: Option<u8>) -> Vec<u8> {
        let mut bytes = b"version 2.00\n".to_vec();
        let stride = if alpha.is_some() { 40 } else { 36 };
        let n = faces.len() as u32;
        bytes.extend([12, 0, stride, 12]);
        bytes.extend((n * 3).to_le_bytes());
        bytes.extend(n.to_le_bytes());
        for (index, p) in faces.iter().flatten().enumerate() {
            for &coordinate in p {
                let x = if coordinate == 0. && index % 2 != 0 {
                    -0.
                } else {
                    coordinate
                };
                bytes.extend(x.to_le_bytes());
            }
            bytes.extend([0; 24]);
            if let Some(a) = alpha {
                bytes.extend([57, 149, 12, a]);
            }
        }
        for index in 0..n * 3 {
            bytes.extend(index.to_le_bytes());
        }
        bytes
    }

    fn read(data: &[u8]) -> Vec<Cell> {
        data.chunks_exact(12)
            .map(|b| std::array::from_fn(|i| u16::from_le_bytes([b[2 * i], b[2 * i + 1]])))
            .collect()
    }

    #[test]
    fn accepts_split_seams_and_shrinks_boundary_contacts() {
        for alpha in [None, Some(255)] {
            let result = boxes(&file(&cube(), alpha)).unwrap();
            assert_eq!(result.extent, [1.; 3]);
            let expected = [-0.5f32, -0.5, -0.5, 0.5, 0.5, 0.5];
            assert_eq!(
                result.cuboids,
                expected.into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>()
            );
            assert_eq!(result.bounds.len(), 12);
            assert_eq!(read(&result.bounds), [[1, 1, 1, 65534, 65534, 65534]]);
        }
        let mut tinted = file(&cube(), Some(255));
        tinted[25 + 39] = 254;
        assert!(boxes(&tinted).is_none());
    }

    #[test]
    fn camera_uses_closed_box_faces_not_component_bounds() {
        let mut tilted = cube();
        for p in tilted.iter_mut().flatten() {
            p[0] += p[1] * 0.25;
        }
        let slab = boxes(&file(&tilted, None)).unwrap();
        assert!(!slab.bounds.is_empty());
        assert!(slab.cuboids.is_empty());
        // An extra vertex on a planar face must not change its extent.
        let mut split = cube().to_vec();
        let [a, b, c] = split.pop().unwrap();
        let middle = std::array::from_fn(|i| (a[i] + b[i] + c[i]) / 3.0);
        split.extend([[a, b, middle], [b, c, middle], [c, a, middle]]);
        let original = boxes(&file(&cube(), None)).unwrap();
        assert_eq!(boxes(&file(&split, None)).unwrap().cuboids, original.cuboids);
    }

    #[test]
    fn leaves_open_reversed_cracked_and_nonmanifold_geometry_unmarked() {
        let cube = cube();
        assert!(boxes(&file(&cube[1..], None)).is_none());
        let reversed = cube.map(|[a, b, c]| [a, c, b]);
        assert!(boxes(&file(&reversed, None)).is_none());
        let mut flipped = cube;
        flipped[0].swap(0, 1);
        assert!(boxes(&file(&flipped, None)).is_none());
        let mut cracked = cube;
        cracked[1][0][0] = f32::EPSILON;
        assert!(boxes(&file(&cracked, None)).is_none());
        let mut extra = cube.to_vec();
        extra.push(cube[0]);
        assert!(boxes(&file(&extra, None)).is_none());
    }

    #[test]
    fn certifies_components_separately_in_the_same_mesh_coordinate_frame() {
        let first = cube();
        let second = first.map(|f| f.map(|[x, y, z]| [x + 2., y, z]));
        let mut faces = first.to_vec();
        faces.extend(second);
        let both = boxes(&file(&faces, None)).unwrap();
        assert_eq!(both.extent, [3., 1., 1.]);
        let cells = read(&both.bounds);
        assert_eq!(cells.len(), 2);
        assert!(cells[0][3] < u16::MAX / 3 && cells[1][0] > 2 * (u16::MAX / 3));
        faces.pop();
        let one = boxes(&file(&faces, None)).unwrap();
        assert_eq!(read(&one.bounds), cells[..1]);
    }

    #[test]
    fn verifies_the_whole_quantized_box_against_oblique_planes() {
        let prism = cube().map(|f| f.map(|[x, y, z]| [x - y, x + y - 1., 2. * z - 1.]));
        let interior = boxes(&file(&prism, None)).unwrap();
        assert!(interior.cuboids.is_empty());
        let cells = read(&interior.bounds);
        assert_eq!(cells, [[16384, 16384, 16384, 49151, 49151, 49151]]);
        // Exact integer check for the prism |x|+|y| <= 1 after clearing the denominator.
        let q = cells[0].map(|x| i32::from(x) * 2 - i32::from(u16::MAX));
        for x in [q[0], q[3]] {
            for y in [q[1], q[4]] {
                assert!(x.abs() + y.abs() < i32::from(u16::MAX));
            }
        }
        let plane = [[1., 0., 0.], [0., 1., 0.], [0., 1., 1.]];
        let mut too_wide = cells[0];
        too_wide[3] += 1;
        assert!(!inside(plane, too_wide, [-1.; 3], [1.; 3]));
    }

    #[test]
    fn refuses_mismatched_upload_bounds_or_invalid_file_layout() {
        // A unit-cell proof from raw coordinates alone would be wrong here.
        // The true x midpoint 2^24+1 rounds to 2^24 in the renderer.
        let shifted = cube().map(|f| f.map(|[x, y, z]| [16_777_216. + 2. * x, y, z]));
        assert!(boxes(&file(&shifted, None)).is_none());
        let raw = file(&cube(), None);
        assert!(boxes(&raw[..raw.len() - 1]).is_none());
        for (i, byte) in [
            (8, b'3'),
            (8, b'4'),
            (13, 11),
            (15, 0),
            (16, 16),
            (20, 255),
            (24, 255),
            (raw.len() - 1, 255),
        ] {
            let mut changed = raw.clone();
            changed[i] = byte;
            assert!(boxes(&changed).is_none());
        }
        let mut nonfinite = raw;
        nonfinite[25..29].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(boxes(&nonfinite).is_none());
    }
}
