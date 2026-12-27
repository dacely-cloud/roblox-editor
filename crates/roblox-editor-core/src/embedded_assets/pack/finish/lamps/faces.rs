//! MirrorGround's lamp record is a local bounding box, mean linear light
//! and the projected emitting area on each of the six signed axes.

use super::{Rgba, Surface};
use crate::embedded_assets::pack::MAX_TRIANGLES;
use crate::mesh::MeshData;
use glam::{IVec3, Vec2, Vec3};
use std::{collections::HashMap, fmt::Write};

#[derive(Clone, Copy)]
struct Patch {
    low: Vec3,
    high: Vec3,
    light: Vec3,
    area: f32,
    more: Vec3,
    less: Vec3,
}

impl Patch {
    fn join(&mut self, other: Self) {
        self.low = self.low.min(other.low);
        self.high = self.high.max(other.high);
        self.light += other.light;
        self.area += other.area;
        self.more += other.more;
        self.less += other.less;
    }

    fn write(self, list: &mut String) -> Option<()> {
        if !list.is_empty() {
            list.push(';');
        }
        let mid = (self.low + self.high) * 0.5;
        for field in [mid, self.high - self.low, self.light / self.area, self.more, self.less] {
            if !field.is_finite() {
                return None;
            }
            write!(list, "{:.4} {:.4} {:.4} ", field.x, field.y, field.z).ok()?;
        }
        Some(())
    }
}

fn pixel(map: &Rgba, uv: Vec2) -> &[u8] {
    let x = ((uv.x.rem_euclid(1.) * map.width as f32) as u32).min(map.width - 1);
    let y = ((uv.y.rem_euclid(1.) * map.height as f32) as u32).min(map.height - 1);
    &map.pixels[((y * map.width + x) * 4) as usize..]
}

// Flood-fill each connected region once, in a stable order so equal lights
// produce identical records when a place is packed again.
fn collect(mut cells: HashMap<IVec3, Patch>) -> Option<String> {
    let mut seeds: Vec<_> = cells.keys().copied().collect();
    seeds.sort_unstable_by_key(|v| v.to_array());
    let mut found = Vec::new();
    let mut open = Vec::new();
    for key in seeds {
        let Some(mut lamp) = cells.remove(&key) else { continue };
        open.push(key);
        while let Some(from) = open.pop() {
            for i in 0..27 {
                let next = from + IVec3::new(i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1);
                if let Some(other) = cells.remove(&next) {
                    lamp.join(other);
                    open.push(next);
                }
            }
        }
        if lamp.light.length() > 0.05 {
            found.push(lamp);
        }
    }
    found.sort_by(|a, b| b.light.length_squared().total_cmp(&a.light.length_squared()));
    let mut list = String::new();
    for lamp in found.into_iter().take(16) {
        lamp.write(&mut list)?;
    }
    // Empty is a successful survey of a dark mask. It prevents the client
    // from inventing a square for an imported point light on the same part.
    Some(list)
}

pub(super) fn measure(surface: &Surface, mesh: &MeshData, color: &Rgba, mask: &Rgba, remaining: &mut usize) -> Option<String> {
    let span = mesh.max - mesh.min;
    if mesh.positions.is_empty()
        || mesh.positions.len() > MAX_TRIANGLES as usize * 3
        || mesh.uvs.len() != mesh.positions.len()
        || !span.is_finite()
        || span.min_element() < 0.
        || mesh.uvs.iter().any(|uv| !uv.is_finite())
        || mesh.positions.iter().any(|p| !p.is_finite())
    {
        return None;
    }
    let center = mesh.min + span * 0.5;
    let scale = surface.size / span.max(Vec3::splat(f32::EPSILON));
    let cell = 0.8f32.max(surface.size.max_element() / 40.);
    let mut cells: HashMap<IVec3, Patch> = HashMap::new();
    let mut budget = 1usize << 20;
    for (v, t) in mesh.positions.chunks_exact(3).zip(mesh.uvs.chunks_exact(3)) {
        let [a, b, c] = [0, 1, 2].map(|i| (v[i] - center) * scale);
        let cross = (b - a).cross(c - a);
        let area = cross.length() * 0.5;
        if !area.is_finite() {
            return None;
        }
        if area < 1e-6 {
            continue;
        }
        let normal = cross.normalize();
        let axis = normal.abs();
        let side = if surface.size.x.max(surface.size.z) < 12. {
            0
        } else if axis.x > axis.y && axis.x > axis.z {
            1000
        } else if axis.z > axis.y {
            2000
        } else {
            3000
        };
        // Equal-area subtriangles sample both halves of a sign without
        // counting the diagonal twice. Their corners bound the actual lit
        // footprint, including thin, offset and non-uniformly scaled faces.
        let longest = (b - a).length().max((c - a).length()).max((c - b).length());
        let n = (2. * longest / cell).ceil().clamp(1., 50.) as usize;
        budget = budget.checked_sub(n * n)?;
        *remaining = remaining.checked_sub(n * n)?;
        let space = 1. / n as f32;
        let area = area * space * space;
        let du = (b - a) * space;
        let dv = (c - a) * space;
        let more = normal.max(Vec3::ZERO) * area;
        let less = (-normal).max(Vec3::ZERO) * area;
        let tint = surface.tint / 255.;
        for i in 0..n {
            for j in 0..n - i {
                let origin = a + du * i as f32 + dv * j as f32;
                for half in 0..if i + j + 1 < n { 2 } else { 1 } {
                    let offset = (1 + half) as f32 / 3.;
                    let uv = t[0] + (t[1] - t[0]) * ((i as f32 + offset) * space) + (t[2] - t[0]) * ((j as f32 + offset) * space);
                    let strength = pixel(mask, uv)[0] as f32 / 255. * surface.strength;
                    if strength < 0.1 {
                        continue;
                    }
                    let rgb = pixel(color, uv);
                    let light = Vec3::new(rgb[0] as f32, rgb[1] as f32, rgb[2] as f32) * tint;
                    let light = light * light * strength;
                    if light.max_element() < 0.35 {
                        continue;
                    }
                    let low = du.min(dv);
                    let high = du.max(dv);
                    let third = if half == 0 { Vec3::ZERO } else { du + dv };
                    let patch = Patch {
                        low: origin + low.min(third),
                        high: origin + high.max(third),
                        light: light * area,
                        area,
                        more,
                        less,
                    };
                    let at = origin + (du + dv) * offset;
                    let key = (at / cell).floor().as_ivec3() + IVec3::X * side;
                    cells.entry(key).and_modify(|p| p.join(patch)).or_insert(patch);
                }
            }
        }
    }
    collect(cells)
}
