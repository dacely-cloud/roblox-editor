//! Original relief patterns for offline previews missing Studio's legacy DDS.
//! The four bands and their 2×8 stud periods are the contract of surface_sample
//! in shader.wgsl. The bevel profiles and baked light are visual estimates.

use roblox_editor_core::texture::Rgba;
use std::sync::OnceLock;

const STEP: usize = 32;
const WIDTH: usize = 2 * STEP;
const HEIGHT: usize = 8 * STEP;

/// Keep just one atlas per process, shared across place changes and restarts.
pub(crate) fn atlas() -> &'static Rgba {
    static ATLAS: OnceLock<Rgba> = OnceLock::new();
    ATLAS.get_or_init(|| {
        let mut pixels = Vec::with_capacity(WIDTH * HEIGHT * 4 * 4);
        for band in 0..4 {
            for y in 0..HEIGHT {
                for x in 0..WIDTH {
                    let u = ((x % STEP) as f32 + 0.5) / STEP as f32 - 0.5;
                    let v = ((y % STEP) as f32 + 0.5) / STEP as f32 - 0.5;
                    let kind = if band == 3 {
                        if (x / STEP + y / STEP) % 2 == 0 {
                            0
                        } else {
                            2
                        }
                    } else {
                        band
                    };
                    pixels.extend_from_slice(&sample(kind, u, v));
                }
            }
        }
        Rgba {
            width: WIDTH as u32,
            height: (4 * HEIGHT) as u32,
            pixels,
        }
    })
}

/// Signed distance to the raised cap, diagonal joint or recessed socket.
fn edge(kind: usize, u: f32, v: f32) -> f32 {
    match kind {
        0 => u.abs().max(v.abs()) - 0.30,
        1 => ((u.abs() - v.abs()).abs() - 0.10).max(u.abs().max(v.abs()) - 0.34),
        _ => (u * u + v * v).sqrt() - 0.32,
    }
}

fn sample(kind: usize, u: f32, v: f32) -> [u8; 4] {
    let e = edge(kind, u, v);
    let h = |u, v| (0.5 - edge(kind, u, v) * 14.0).clamp(0.0, 1.0);
    let step = 0.5 / STEP as f32;
    let sign = if kind == 2 { -1.0 } else { 1.0 };
    let dx = (h(u - step, v) - h(u + step, v)) * sign * 1.45;
    let dy = (h(u, v + step) - h(u, v - step)) * sign * 1.45;
    let rim = (1.0 - ((e - sign * 0.046) / 0.058).abs()).max(0.0);
    let ao = 128.0 - rim * 29.0 + h(u, v) * if kind == 2 { -15.0 } else { 3.0 };
    [
        ao as u8,
        (128.0 + dx * 127.0) as u8,
        (128.0 + dy * 127.0) as u8,
        (ao + (dy - dx) * 47.0) as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_wrap_in_studs_and_store_distinct_bevels() {
        let a = atlas();
        let at = |band: usize, x: usize, y: usize| {
            let i = ((band * HEIGHT + y) * WIDTH + x) * 4;
            &a.pixels[i..i + 4]
        };
        assert_eq!(a.pixels.len(), WIDTH * HEIGHT * 16);
        let c = STEP / 2;
        assert_eq!(at(0, c, c), at(0, c + STEP, c + STEP));
        assert_eq!(at(0, c, c), at(3, c, c));
        assert_eq!(at(2, c, c), at(3, c + STEP, c));
        assert_ne!(at(1, c, 10), at(0, c, 10));
        for band in 0..4 {
            let edge = (0..STEP).map(|x| at(band, x, c));
            assert!(edge.clone().any(|p| p[1] > 160));
            assert!(edge.clone().any(|p| p[1] < 96));
            assert!(edge.clone().any(|p| p[3] < 110));
            assert_eq!(at(band, 0, c), &[128; 4]);
        }
    }
}
