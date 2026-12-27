//! Bake dry opacity into an ordinary FileMesh. Keep original UVs, colors,
//! normals, bounds and all non-receiving faces. No EditableMesh allocation.

use super::super::MAX_TRIANGLES;
use super::grid::{gentle, Grid};
use super::seams::Seams;
use crate::mech::{RAIN_CONTOUR, RAIN_GRID};
use crate::mesh::MeshData;
use glam::{Vec2, Vec3};
use rbx_dom_weak::types::Ref;
use std::collections::HashMap;

#[derive(Clone, Copy)]
struct Vertex {
    p: Vec3,
    n: Vec3,
    uv: Vec2,
    rgb: Vec3,
    water: f32,
}

impl Vertex {
    fn read(mesh: &MeshData, i: usize) -> Self {
        Self {
            p: mesh.positions[i],
            n: mesh.normals.get(i).copied().unwrap_or(Vec3::Y),
            uv: mesh.uvs.get(i).copied().unwrap_or(Vec2::ZERO),
            rgb: mesh.colors.get(i).map_or(Vec3::ONE, |c| c.truncate()),
            water: 0.0,
        }
    }

    fn record(&self, tangent: Vec3, bitangent: Vec3) -> [u32; 10] {
        let n = self.n;
        let t = (tangent - n * n.dot(tangent)).normalize_or_zero();
        let sign = if t.cross(n).dot(bitangent) < 0.0 { -127 } else { 127 };
        let [r, g, b] = self.rgb.to_array();
        // The remaining opacity keeps the substrate visible in Studio even
        // at the deepest point. The native shader decodes the full depth.
        let tint = [r, g, b, 1.0 - self.water * 0.5].map(|v| (v * 255.0).round() as u8);
        let vector = ((t * 127.0).round().as_ivec3()).to_array().map(|v| v as i8 as u8);
        let [x, y, z] = self.p.to_array().map(f32::to_bits);
        let [nx, ny, nz] = self.n.to_array().map(f32::to_bits);
        [
            x,
            y,
            z,
            nx,
            ny,
            nz,
            self.uv.x.to_bits(),
            self.uv.y.to_bits(),
            u32::from_le_bytes([vector[0], vector[1], vector[2], sign as i8 as u8]),
            u32::from_le_bytes(tint),
        ]
    }
}

#[derive(Default)]
struct Writer {
    records: HashMap<[u32; 10], u32>,
    vertices: Vec<u8>,
    faces: Vec<u32>,
    bounds: Option<(Vec3, Vec3)>,
}

impl Writer {
    fn emit(&mut self, vertices: [Vertex; 3], tangent: Vec3, bitangent: Vec3) {
        let [a, b, c] = vertices;
        if (b.p - a.p).cross(c.p - a.p).length_squared() == 0.0 {
            return;
        }
        for v in vertices {
            let record = v.record(tangent, bitangent);
            let next = self.records.len() as u32;
            let index = *self.records.entry(record).or_insert(next);
            if index == next {
                let (lo, hi) = self.bounds.get_or_insert((v.p, v.p));
                *lo = lo.min(v.p);
                *hi = hi.max(v.p);
                for word in record {
                    self.vertices.extend(word.to_le_bytes());
                }
            }
            self.faces.push(index);
        }
    }

    fn finish(self) -> Option<File> {
        let (min, max) = self.bounds?;
        if self.faces.len() > 3 * MAX_TRIANGLES as usize {
            return None;
        }
        let mut out = b"version 2.00\n".to_vec();
        out.extend_from_slice(&12u16.to_le_bytes());
        out.extend_from_slice(&[40, 12]);
        out.extend((self.records.len() as u32).to_le_bytes());
        out.extend(((self.faces.len() / 3) as u32).to_le_bytes());
        out.extend_from_slice(&self.vertices);
        for index in self.faces {
            out.extend(index.to_le_bytes());
        }
        Some(File { bytes: out, min, max })
    }
}

// Split exactly once. The cut intersects the same two edges from either
// winding, so both sides reuse bit-identical boundary vertices and UVs.
fn shoreline(mut a: Vertex, mut b: Vertex) -> Vertex {
    if a.water > b.water {
        std::mem::swap(&mut a, &mut b);
    }
    let t = (RAIN_CONTOUR - a.water) / (b.water - a.water);
    Vertex {
        p: a.p + (b.p - a.p) * t,
        n: a.n.lerp(b.n, t).normalize_or_zero(),
        uv: a.uv + (b.uv - a.uv) * t,
        rgb: a.rgb.lerp(b.rgb, t),
        water: RAIN_CONTOUR,
    }
}

fn split(dry: &mut Writer, wet: &mut Writer, face: [Vertex; 3], tangent: Vec3, bitangent: Vec3) {
    let inside = face.map(|v| v.water >= RAIN_CONTOUR);
    let count = inside.into_iter().filter(|&v| v).count();
    if count == 0 {
        dry.emit(face, tangent, bitangent);
    } else if count == 3 {
        wet.emit(face, tangent, bitangent);
    } else {
        let isolated = count == 1;
        let (one, pair) = if isolated { (wet, dry) } else { (dry, wet) };
        let i = if inside[0] == isolated {
            0
        } else if inside[1] == isolated {
            1
        } else {
            2
        };
        let [a, b, c] = [face[i], face[(i + 1) % 3], face[(i + 2) % 3]];
        let (d, e) = (shoreline(a, b), shoreline(a, c));
        one.emit([a, d, e], tangent, bitangent);
        pair.emit([d, b, c], tangent, bitangent);
        pair.emit([d, c, e], tangent, bitangent);
    }
}

pub(super) struct File {
    pub bytes: Vec<u8>,
    pub min: Vec3,
    pub max: Vec3,
}

pub(super) struct Surface {
    pub main: File,
    pub pool: Option<File>,
}

pub(super) fn bake(source: &MeshData, support: &[[Vec3; 3]], grid: &Grid, owner: Ref, seams: Option<&Seams>) -> Option<Surface> {
    let mut out = Writer::default();
    let mut pool = Writer::default();
    let mut area = 0.0;
    let mut patch = Vec::new();
    let mut budget = MAX_TRIANGLES as usize * 4;
    for (i, &triangle) in support.iter().enumerate() {
        let corners = [0, 1, 2].map(|k| Vertex::read(source, i * 3 + k));
        let [a, b, c] = corners;
        let (s, t) = (b.uv - a.uv, c.uv - a.uv);
        let (u, v) = (b.p - a.p, c.p - a.p);
        let sign = s.perp_dot(t).signum();
        let tangent = (u * t.y - v * s.y).normalize_or_zero() * sign;
        let bitangent = (v * s.x - u * t.x).normalize_or_zero() * sign;
        if !gentle(triangle) {
            if !seams.is_some_and(|s| s.inside(owner, triangle)) {
                out.emit(corners, tangent, bitangent);
            }
            continue;
        }
        let [x, y, z] = triangle;
        let length = x.distance(y).max(y.distance(z)).max(z.distance(x));
        // Adding vertices to a dry triangle serves no purpose. Stage one
        // face at a time, reusing the buffer and retaining only wet patches.
        let n = ((length / (2.0 * RAIN_GRID)).ceil() as usize).clamp(1, 128);
        budget = budget.checked_sub(n * n)?;
        let point = |i: usize, j: usize| {
            // Relative coordinates keep an exactly flat face flat even
            // after the cap is normalized around its own smaller bounds.
            let [m, r] = [i, j].map(|k| k as f32 / n as f32);
            let l = 1.0 - m - r;
            Vertex {
                p: a.p + u * m + v * r,
                n: (a.n * l + b.n * m + c.n * r).normalize_or_zero(),
                uv: a.uv + s * m + t * r,
                rgb: a.rgb * l + b.rgb * m + c.rgb * r,
                water: grid.sample(x + (y - x) * m + (z - x) * r),
            }
        };
        patch.clear();
        let mut water = 0.0;
        for i in 0..n {
            for j in 0..n - i {
                let [a, b, c] = [point(i, j), point(i + 1, j), point(i, j + 1)];
                water += a.water + b.water + c.water;
                patch.push([a, b, c]);
                if i + j + 1 < n {
                    let d = point(i + 1, j + 1);
                    water += b.water + d.water + c.water;
                    patch.push([b, d, c]);
                }
            }
        }
        if water < 0.5 / 255.0 {
            out.emit(corners, tangent, bitangent);
        } else {
            if out.faces.len() / 3 + patch.len() > MAX_TRIANGLES as usize {
                return None;
            }
            area += (y - x).cross(z - x).y * 0.5 * (water / (3 * patch.len()) as f32);
            for &face in &patch {
                if seams.is_some() {
                    split(&mut out, &mut pool, face, tangent, bitangent);
                } else {
                    out.emit(face, tangent, bitangent);
                }
            }
        }
    }
    if area < RAIN_GRID * RAIN_GRID {
        return None;
    }
    let pool = if seams.is_some() { Some(pool.finish()?) } else { None };
    Some(Surface { main: out.finish()?, pool })
}
