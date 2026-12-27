//! Bake dry opacity into an ordinary FileMesh. Keep original UVs, colors,
//! normals, bounds and all non-receiving faces. No EditableMesh allocation.

use super::super::MAX_TRIANGLES;
use super::grid::{gentle, Grid};
use crate::mech::RAIN_GRID;
use crate::mesh::MeshData;
use glam::{Vec2, Vec3};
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
        let tint = [r, g, b, 1.0 - self.water].map(|v| (v * 255.0).round() as u8);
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
    area: f32,
}

impl Writer {
    fn emit(&mut self, vertices: [Vertex; 3], tangent: Vec3, bitangent: Vec3) {
        for v in vertices {
            let record = v.record(tangent, bitangent);
            let next = self.records.len() as u32;
            let index = *self.records.entry(record).or_insert(next);
            if index == next {
                for word in record {
                    self.vertices.extend(word.to_le_bytes());
                }
            }
            self.faces.push(index);
        }
    }

    fn finish(self) -> Option<Vec<u8>> {
        if self.area < RAIN_GRID * RAIN_GRID || self.faces.len() > 3 * MAX_TRIANGLES as usize {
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
        Some(out)
    }
}

pub(super) fn bake(source: &MeshData, support: &[[Vec3; 3]], grid: &Grid) -> Option<Vec<u8>> {
    let mut out = Writer::default();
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
            out.emit(corners, tangent, bitangent);
            continue;
        }
        let [x, y, z] = triangle;
        let length = x.distance(y).max(y.distance(z)).max(z.distance(x));
        // Adding vertices to a dry triangle serves no purpose. Stage one
        // face at a time, reusing the buffer and retaining only wet patches.
        let n = ((length / (2.0 * RAIN_GRID)).ceil() as usize).clamp(1, 128);
        budget = budget.checked_sub(n * n)?;
        let point = |i: usize, j: usize| {
            let [l, m, r] = [n - i - j, i, j].map(|k| k as f32 / n as f32);
            Vertex {
                p: a.p * l + b.p * m + c.p * r,
                n: (a.n * l + b.n * m + c.n * r).normalize_or_zero(),
                uv: a.uv * l + b.uv * m + c.uv * r,
                rgb: a.rgb * l + b.rgb * m + c.rgb * r,
                water: grid.sample(x * l + y * m + z * r),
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
            out.area += (y - x).cross(z - x).y * 0.5 * (water / (3 * patch.len()) as f32);
            for &face in &patch {
                out.emit(face, tangent, bitangent);
            }
        }
    }
    out.finish()
}
