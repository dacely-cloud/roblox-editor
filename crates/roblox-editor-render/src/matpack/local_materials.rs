//! Original tileable fallback maps for missing standard material packs in the
//! isolated player. Geometry, UV projection, tint, lighting, mip filtering and
//! map uploads still use Roblox editor's material renderer. Patterns and relief are
//! visual estimates, not replicas of Studio's texture assets.

use super::{layer_size, mip_chain_from, rgb, Entry, Held, Maps, Pixels, TERRAIN_BIT};

/// Only a standard material pack can receive an approximation. Author textures,
/// MeshPart/SurfaceAppearance packs and registered variants retain their errors.
pub(super) fn recover(pack: u64, color: u32, failure: String) -> Result<Maps, String> {
    if !roblox_editor_core::offline::enabled() {
        return Err(failure);
    }
    let entry = standard(pack).ok_or(failure)?;
    Ok(generate(pack, color, entry))
}

/// [`recover`] has a map for this pack.
#[cfg(target_arch = "wasm32")]
pub(super) fn stands_in(pack: u64) -> bool {
    roblox_editor_core::offline::enabled() && standard(pack).is_some()
}

/// The layers alone, without asking whether the pack is there.
#[cfg(target_arch = "wasm32")]
pub(super) fn drawn(pack: u64, color: u32) -> Result<([bool; 5], Pixels), String> {
    Ok(([true; 5], layers(pack, color, standard(pack).ok_or("no such material")?)))
}

fn standard(pack: u64) -> Option<&'static Entry> {
    let id = pack & !(TERRAIN_BIT | roblox_editor_core::texture_pack::ACR_BIT);
    if id == 0 {
        return None;
    }
    super::PRE_2022
        .iter()
        .chain(&super::Y2022)
        .chain(&super::Y2022_4K)
        .find(|e| e.pack == id && !matches!(e.material, 1536 | 1552 | 1568))
}

fn generate(pack: u64, color: u32, entry: &Entry) -> Maps {
    Maps::new(pack, [true; 5], color, layers(pack, color, entry))
}

fn layers(pack: u64, color: u32, entry: &Entry) -> Pixels {
    let terrain = pack & TERRAIN_BIT != 0;
    let size = layer_size();
    let side = size as usize;
    let count = side * side;
    let mut albedo = Vec::with_capacity(4 * count);
    let mut relief = Vec::with_capacity(4 * count);
    let tint = rgb(color);
    let material = entry.material;
    for y in 0..side {
        for x in 0..side {
            let u = (x as f32 + 0.5) / size as f32;
            let v = (y as f32 + 0.5) / size as f32;
            let (intensity, elevation) = pattern(material, u, v);
            let height = (128.0 + 115.0 * elevation).round() as u8;
            albedo.extend_from_slice(&tint.map(|c| (c as f32 * intensity).round() as u8));
            albedo.push(if terrain { height } else { 255 });
            relief.extend_from_slice(&[height; 4]);
        }
    }
    let mut surface = Vec::with_capacity(count * 4);
    let (roughness, metal) = match material {
        1056 | 1072 | 1088 => (70, 230),
        1040 => (174, 89),
        784 | 2306 => (65, 0),
        512 | 528 => (154, 0),
        _ => (212, 0),
    };
    for y in 0..side {
        for x in 0..side {
            let height = |i: usize, j: usize| relief[4 * ((j % side) * side + (i % side))] as f32;
            let dx = height(x + side - 1, y) - height(x + 1, y);
            let dy = height(x, y + 1) - height(x, y + side - 1);
            let k = 127.0 / (dx * dx + dy * dy + 10000.0).sqrt();
            surface.extend_from_slice(&[
                (128.0 + k * dx) as u8,
                (128.0 + k * dy) as u8,
                roughness,
                metal,
            ]);
        }
    }
    let height: Vec<u8> = mip_chain_from(&relief, size, false)
        .into_iter()
        .step_by(4)
        .collect();
    let mut emission_tint = vec![0; height.len() * 2];
    if terrain {
        for texel in emission_tint.chunks_exact_mut(2) {
            texel[1] = 255;
        }
    }
    Pixels {
        size,
        size_y: size,
        source_maps: None,
        albedo: mip_chain_from(&albedo, size, true),
        surface: mip_chain_from(&surface, size, false),
        height,
        emission_tint,
        emissive: None,
        _held: Held::new(),
    }
}

/// A repeatable lattice hash in -1..1. All periods divide the tile exactly.
fn noise(x: u32, y: u32) -> f32 {
    let mut a = x.wrapping_mul(0x1f123bb5) ^ y.wrapping_mul(0x05491333);
    a = (a ^ (a >> 16)).wrapping_mul(0x7feb352d);
    a = (a ^ (a >> 15)).wrapping_mul(0x846ca68b);
    ((a ^ (a >> 16)) & 0xffff) as f32 / 32768.0 - 1.0
}

fn grain(u: f32, v: f32, cols: u32, rows: u32) -> f32 {
    noise(
        (u * cols as f32) as u32 % cols,
        (v * rows as f32) as u32 % rows,
    )
}

fn border(x: f32) -> f32 {
    (x.fract() - 0.5).abs()
}

/// Material IDs match the two Studio part tables in matpack.rs. Values are
/// intensity relative to table albedo, and signed displacement for the normal.
fn pattern(material: u32, u: f32, v: f32) -> (f32, f32) {
    let fine = grain(u, v, layer_size(), layer_size());
    let medium = grain(u, v, 64, 64);
    match material {
        512 | 528 => {
            let wave = (u * std::f32::consts::TAU).sin();
            let t = (v * 29.0 + wave * (0.35 + (v * std::f32::consts::TAU).cos() * 0.18))
                * std::f32::consts::TAU;
            let grain = t.sin() * 0.45 + grain(u, v, 8, 128) * 0.40 + fine * 0.15;
            let seam = material == 528
                && (border(v * 8.0) > 0.46 || border(u * 2.0 + (v * 8.0).floor() * 0.5) > 0.49);
            if seam {
                (0.58, -0.68)
            } else {
                (1.0 + grain * 0.22, grain * 0.08)
            }
        }
        848 | 836 | 880 | 2306..=2308 => {
            let cols = if material == 2306 { 8 } else { 4 };
            let row = v * 8.0;
            let col = u * cols as f32
                + if material == 2306 {
                    0.0
                } else {
                    row.floor() * 0.5
                };
            let joint = (border(col) - 0.5) * (8 / cols) as f32;
            let inset = (joint.max(border(row) - 0.5) * 13.0 + 1.0).max(0.0);
            let stone = noise(col as u32 % cols, row as u32) * 0.11 + fine * 0.06;
            (1.025 + stone - inset * 0.40, stone * 0.3 - inset * 0.85)
        }
        1056 => {
            let (a, b) = (u * 8.0, v * 8.0);
            let sign = if ((a as u32 + b as u32) & 1) == 0 {
                1.0
            } else {
                -1.0
            };
            let (x, y) = (a.fract() - 0.5, (b.fract() - 0.5) * sign);
            let ridge = (1.0 - (x - y).abs() * 5.0 - (x + y).abs() * 1.4).max(0.0);
            (0.97 + 0.26 * ridge + fine * 0.025, ridge * 0.98)
        }
        1040 | 1072 | 1088 => {
            let brush = grain(u, v, 8, 128);
            let patina = if material == 1040 { medium * 0.19 } else { 0.0 };
            let level = brush * 0.048 + fine * 0.04 + patina;
            (1.0 + level, level * 0.36)
        }
        1280 | 1284 | 2305 => {
            let blades = grain(u, v, 128, 32);
            let level = blades * 0.14 + medium * 0.11 + fine * 0.10;
            (1.0 + level, level * 0.74)
        }
        1312 => {
            let warp = (border(u * 32.0) - 0.25) * (border(v * 32.0) - 0.25);
            (1.0 + warp * 3.8 + fine * 0.05, warp * 3.0)
        }
        784 | 800 | 912 => {
            let phase = (u + 2.0 * v) * std::f32::consts::TAU;
            let line = (phase * 3.0 + (u * std::f32::consts::TAU).cos() * 1.5).sin();
            let vein = (1.0 - (line + medium * 0.12).abs() * 5.0).max(0.0);
            (1.025 + fine * 0.04 - vein * 0.3, line * 0.02 - vein * 0.07)
        }
        _ => {
            let coarse = match material {
                864 | 896 | 804 | 788 | 832 => grain(u, v, 24, 24) * 0.13,
                _ => 0.0,
            };
            let level = coarse + medium * 0.055 + fine * 0.095;
            (1.0 + level, level * 0.50)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_ids_and_surface_appearances_cannot_receive_generated_maps() {
        let brick = super::super::entry(848, true).unwrap().pack;
        assert_eq!(standard(brick).unwrap().material, 848);
        for id in [
            0,
            42,
            brick | super::super::SURFACE_APPEARANCE_BIT,
            brick | (1 << 62),
        ] {
            assert!(standard(id).is_none());
        }
    }

    #[test]
    fn offline_map_uses_the_renderer_mip_layout_and_tint() {
        let entry = super::super::entry(848, true).unwrap();
        let maps = generate(entry.pack, entry.color, entry);
        let pixels = maps.pixels().unwrap();
        let count: usize = super::super::mip_levels_for(layer_size())
            .iter()
            .map(|(_, size)| (size * size) as usize)
            .sum();
        assert_eq!(pixels.albedo.len(), count * 4);
        assert_eq!(pixels.surface.len(), count * 4);
        assert_eq!(pixels.height.len(), count);
        assert_eq!(pixels.emission_tint.len(), count * 2);
        let preview: usize = super::super::preview_levels().iter().map(|(_, s)| (s*s) as usize).sum();
        assert_eq!(maps.preview.len(), preview * 4);
        assert!(pixels.albedo.chunks_exact(4).all(|p| p[3] == 255));
        assert!(pixels.surface.chunks_exact(4).any(|p| p[0] < 110));
        assert!(pixels.surface.chunks_exact(4).any(|p| p[0] > 142));
    }
}
