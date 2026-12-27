//! A spatial index over the finished Studio cap. WetContact.luau reads the
//! packed buffer in place, including the sharp cut edges, without loading a
//! second copy of the FileMesh or raycasting the source's collision hull.

use super::super::base64_encode;
use super::{mesh::File, MAX_TRIANGLES};
use crate::math::Xform;
use crate::mech::{RAIN_CONTOUR, RAIN_GRID};
use glam::{Vec3, Vec3Swizzles};
use std::collections::{BTreeMap, HashMap};

// Wire format limits shared with WetContact.luau. A cap can still render if
// pathological overlap or a sparse footprint makes its contact index too big.
const MAX_TEXT: usize = 128 * 1024;
const MAX_BUFFER: usize = 1024 * 1024;
const MAX_CELLS: usize = 65536;
const MAX_WORDS: usize = 1024;
const HEADER: usize = 48;
const CELL: f32 = RAIN_GRID * 2.0; // The tessellation length in mesh::bake.

#[derive(Clone, Copy)]
struct Vertex {
    p: Vec3,
    alpha: u8,
}

#[derive(Default)]
struct Surface {
    vertices: Vec<Vertex>,
    faces: Vec<[u16; 3]>,
}

impl Surface {
    fn read(file: &File, at: Xform, scale: Vec3) -> Option<Self> {
        // The writer has already centred the subset. Use the actual prototype
        // placement, including its minimum thickness, rather than refitting it.
        let mesh = crate::mesh::parse(&file.bytes).ok()?;
        if mesh.positions.len() > MAX_TRIANGLES as usize * 3 || mesh.positions.len() != mesh.colors.len() {
            return None;
        }
        let mut out = Self::default();
        let mut indices = HashMap::new();
        for (points, colors) in mesh.positions.chunks_exact(3).zip(mesh.colors.chunks_exact(3)) {
            let points = [0, 1, 2].map(|k| at.apply(points[k] * scale));
            if points.iter().any(|p| !p.is_finite()) {
                return None;
            }
            let [a, b, c] = points;
            let n = (b - a).cross(c - a);
            // Only the top sheet is a receiver. Allow rounding at the slope
            // cutoff on tiny clipped faces, but exclude sides and undersides.
            if n.y <= n.xz().length() || colors.iter().any(|v| v.w > shore_alpha() as f32 / 255.0) {
                continue;
            }
            let face = [0, 1, 2].map(|k| {
                let p = points[k];
                let alpha = (colors[k].w * 255.0).round() as u8;
                // UVs and normals can split vertices on an interior edge.
                let key = (p.to_array().map(f32::to_bits), alpha);
                *indices.entry(key).or_insert_with(|| {
                    let id = out.vertices.len() as u16;
                    out.vertices.push(Vertex { p, alpha });
                    id
                })
            });
            out.faces.push(face);
        }
        (!out.faces.is_empty()).then_some(out)
    }

    fn shore(&self) -> impl Iterator<Item = [u16; 2]> {
        // A boundary between adjacent wet tiles is not a shoreline. Keep
        // only cuts at the water threshold, cancelling shared internal edges
        // whose two endpoints happened to round to the same alpha.
        let mut edges = BTreeMap::new();
        for &[a, b, c] in &self.faces {
            for [i, j] in [[a, b], [b, c], [c, a]] {
                if self.vertices[i as usize].alpha == shore_alpha() && self.vertices[j as usize].alpha == shore_alpha() {
                    edges.entry([i.min(j), i.max(j)]).and_modify(|v| *v = false).or_insert(true);
                }
            }
        }
        edges.into_iter().filter_map(|(edge, single)| single.then_some(edge))
    }
}

fn shore_alpha() -> u8 {
    ((1.0 - 0.5 * RAIN_CONTOUR) * 255.0).round() as u8
}

#[derive(Default)]
struct Cell {
    faces: Vec<u16>,
    edges: Vec<[u16; 2]>,
}

impl Cell {
    fn words(&self) -> usize {
        self.faces.len() + 2 * self.edges.len()
    }
}

fn pack(surface: &Surface) -> Option<Vec<u8>> {
    let mut min = Vec3::MAX;
    let mut max = Vec3::MIN;
    for vertex in &surface.vertices {
        min = min.min(vertex.p);
        max = max.max(vertex.p);
    }
    let span = max - min;
    if !span.is_finite() || span.x <= 0.0 || span.z <= 0.0 {
        return None;
    }
    let step = span / u16::MAX as f32;
    let quantize = |p: Vec3| {
        ((p - min) / step.max(Vec3::splat(f32::MIN_POSITIVE)))
            .round()
            .clamp(Vec3::ZERO, Vec3::splat(u16::MAX as f32))
    };
    // A half step on each axis must fit inside a .001 stud error sphere.
    // Keep the original floats if quantizing would erase a sliver or change
    // its orientation. Flat sheets naturally have zero step on the Y axis.
    let compact = step.length() < 0.00199
        && surface.faces.iter().all(|face| {
            let [a, b, c] = face.map(|i| quantize(surface.vertices[i as usize].p).as_dvec3());
            (b - a).cross(c - a).y > 0.0
        });
    let stride: usize = if compact { 7 } else { 13 };
    let dimensions = (span.xz().as_dvec2() / f64::from(CELL)).floor();
    if dimensions.max_element() >= u16::MAX as f64 {
        return None;
    }
    let columns = dimensions.x as usize + 1;
    let rows = dimensions.y as usize + 1;
    let count = columns * rows;
    if count > MAX_CELLS {
        return None;
    }

    // NWC1: header, xyz + coverage vertices, indexed triangles, absolute
    // byte offsets (one sentinel), then the variable-length cell records.
    let mut out = b"NWC1".to_vec();
    for n in [columns, rows, surface.vertices.len(), surface.faces.len()] {
        out.extend(u16::try_from(n).ok()?.to_le_bytes());
    }
    out.extend((stride as u32).to_le_bytes());
    for v in min.to_array().into_iter().chain(step.to_array()).chain([CELL, RAIN_GRID]) {
        out.extend(v.to_le_bytes());
    }
    debug_assert_eq!(out.len(), HEADER);
    for vertex in &surface.vertices {
        if compact {
            for n in quantize(vertex.p).to_array() {
                out.extend((n as u16).to_le_bytes());
            }
        } else {
            for n in vertex.p.to_array() {
                out.extend(n.to_le_bytes());
            }
        }
        out.push((255 - vertex.alpha).saturating_mul(2));
    }
    for index in surface.faces.iter().flatten() {
        out.extend(index.to_le_bytes());
    }
    let directory = out.len();
    let start = directory + 4 * (count + 1);
    let mut remaining = MAX_BUFFER.checked_sub(start)?;
    let mut cells: Vec<Cell> = (0..count).map(|_| Cell::default()).collect();
    let mut insert = |lo: Vec3, hi: Vec3, margin: f32, face: Option<u16>, edge: Option<[u16; 2]>| -> Option<()> {
        // Expand by the quantization error at cell boundaries as well.
        let pad = margin as f64 + if compact { 0.001 } else { 0.0 };
        let low = ((lo.xz().as_dvec2() - min.xz().as_dvec2() - pad) / CELL as f64).floor();
        let high = ((hi.xz().as_dvec2() - min.xz().as_dvec2() + pad) / CELL as f64).floor();
        for z in low.y as usize..=(high.y as usize).min(rows - 1) {
            for x in low.x as usize..=(high.x as usize).min(columns - 1) {
                let cell = &mut cells[z * columns + x];
                let before = cell.words();
                cell.faces.extend(face);
                cell.edges.extend(edge);
                if cell.words() > MAX_WORDS {
                    return None;
                }
                remaining = remaining.checked_sub(2 * (cell.words() - before + usize::from(before == 0)))?;
            }
        }
        Some(())
    };
    for (id, face) in surface.faces.iter().enumerate() {
        let [a, b, c] = face.map(|i| surface.vertices[i as usize].p);
        insert(a.min(b).min(c), a.max(b).max(c), 0.0, Some(id as u16), None)?;
    }
    for edge in surface.shore() {
        let [a, b] = edge.map(|i| surface.vertices[i as usize].p);
        insert(a.min(b), a.max(b), RAIN_GRID, None, Some(edge))?;
    }
    out.resize(start, 0);
    for (i, cell) in cells.iter().enumerate() {
        let offset = directory + 4 * i;
        let position = (out.len() as u32).to_le_bytes();
        out[offset..offset + 4].copy_from_slice(&position);
        if !cell.faces.is_empty() {
            out.extend((cell.faces.len() as u16).to_le_bytes());
            for n in cell.faces.iter().chain(cell.edges.iter().flatten()) {
                out.extend(n.to_le_bytes());
            }
        }
    }
    let end = (out.len() as u32).to_le_bytes();
    out[start - 4..start].copy_from_slice(&end);
    Some(out)
}

pub(super) fn encode(file: &File, at: Xform, scale: Vec3) -> Option<String> {
    let packed = pack(&Surface::read(file, at, scale)?)?;
    let bytes = zstd::bulk::compress(&packed, 3).ok()?;
    (bytes.len() <= MAX_TEXT / 4 * 3).then(|| base64_encode(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat3;

    fn word(bytes: &[u8], at: usize) -> usize {
        u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap()) as usize
    }

    fn offset(bytes: &[u8], at: usize) -> usize {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
    }

    fn point(bytes: &[u8], i: usize) -> Vec3 {
        let stride = offset(bytes, 12);
        let start = HEADER + stride * i;
        let float = |k| f32::from_le_bytes(bytes[k..k + 4].try_into().unwrap());
        Vec3::from_array([0, 1, 2].map(|axis| {
            if stride == 7 {
                float(16 + axis * 4) + word(bytes, start + 2 * axis) as f32 * float(28 + axis * 4)
            } else {
                float(start + axis * 4)
            }
        }))
    }

    fn square() -> Surface {
        let shore = shore_alpha();
        Surface {
            vertices: vec![
                Vertex {
                    p: Vec3::ZERO,
                    alpha: shore,
                },
                Vertex { p: Vec3::Z, alpha: shore },
                Vertex {
                    p: Vec3::Z + Vec3::X,
                    alpha: 170,
                },
                Vertex { p: Vec3::X, alpha: 170 },
            ],
            faces: vec![[0, 1, 2], [0, 2, 3]],
        }
    }

    #[test]
    fn contact_uses_placed_top_triangles_and_vertex_water() {
        let mut surface = square();
        surface.vertices.push(Vertex {
            p: -Vec3::Y,
            alpha: shore_alpha(),
        });
        surface.faces.extend([[0, 4, 1], [0, 2, 1]]); // wall and underside
        let mut bytes = b"version 2.00\n".to_vec();
        bytes.extend([12, 0, 40, 12]);
        bytes.extend((surface.vertices.len() as u32).to_le_bytes());
        bytes.extend((surface.faces.len() as u32).to_le_bytes());
        for v in &surface.vertices {
            for value in v.p.to_array() {
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend([0; 24]);
            bytes.extend([255, 255, 255, v.alpha]);
        }
        for &i in surface.faces.iter().flatten() {
            bytes.extend(u32::from(i).to_le_bytes());
        }
        let file = File {
            bytes,
            min: Vec3::ZERO,
            max: Vec3::ONE,
        };
        let at = Xform {
            pos: Vec3::new(73.0, 12.0, -305.0),
            rot: Mat3::from_rotation_y(0.73) * Mat3::from_rotation_z(0.05),
        };
        let scale = Vec3::new(1.8, 0.35, 3.75);
        let text = encode(&file, at, scale).unwrap();
        assert_eq!(encode(&file, at, scale).unwrap(), text);
        let compressed = crate::embedded_assets::base64_decode(text.as_bytes()).unwrap();
        let raw = zstd::bulk::decompress(&compressed, MAX_BUFFER).unwrap();
        assert_eq!(&raw[..4], b"NWC1");
        assert_eq!((word(&raw, 8), word(&raw, 10), offset(&raw, 12)), (4, 2, 7));
        for (i, v) in surface.vertices[..4].iter().enumerate() {
            assert!(point(&raw, i).distance(at.apply(v.p * scale)) < 0.001);
            assert_eq!(raw[HEADER + i * 7 + 6], (255 - v.alpha) * 2);
        }
        assert!(encode(&file, at, Vec3::NAN).is_none());
    }

    #[test]
    fn shore_search_crosses_cells_and_ignores_wet_seams_and_internal_edges() {
        let mut surface = square();
        assert_eq!(surface.shore().collect::<Vec<_>>(), [[0, 1]]);
        // The shore at x = 0.4 is in the first cell. The second cell must
        // also see it. A separate island pins the grid origin to zero.
        for v in &mut surface.vertices {
            v.p.x += 0.4;
        }
        surface
            .vertices
            .extend([Vec3::Z * 2.0, Vec3::Z * 3.0, Vec3::Z * 2.0 + Vec3::X].map(|p| Vertex { p, alpha: 170 }));
        surface.faces.push([4, 5, 6]);
        let raw = pack(&surface).unwrap();
        let directory = HEADER + 7 * 7 + 3 * 6;
        let start = offset(&raw, directory + 4);
        let end = offset(&raw, directory + 8);
        let edges = start + 2 + 2 * word(&raw, start);
        assert_eq!(edges + 4, end);
        assert_eq!([word(&raw, edges), word(&raw, edges + 2)], [0, 1]);
        let mut level = square();
        for v in &mut level.vertices {
            v.alpha = shore_alpha();
        }
        assert_eq!(level.shore().collect::<Vec<_>>(), [[0, 1], [0, 3], [1, 2], [2, 3]]);
    }

    #[test]
    fn contact_preserves_slivers_and_refuses_unbounded_footprints_or_overlap() {
        let mut surface = square();
        surface.vertices[3].p.x = 1e-7;
        let raw = pack(&surface).unwrap();
        assert_eq!(offset(&raw, 12), 13);
        assert_eq!(point(&raw, 3), surface.vertices[3].p);
        surface.vertices[3].p.x = 200.0;
        assert_eq!(offset(&pack(&surface).unwrap(), 12), 13);
        surface.vertices[3].p.x = 1e6;
        assert!(pack(&surface).is_none());
        let mut stacked = square();
        stacked.faces.resize(MAX_WORDS + 1, [0, 1, 2]);
        assert!(pack(&stacked).is_none());
    }
}
