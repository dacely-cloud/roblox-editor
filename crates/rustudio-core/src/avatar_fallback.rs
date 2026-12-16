//! Original artwork for players without an installed character library.
//! The silhouette and expression are estimates, independent of avatar physics.

use crate::fbx::{mesh_v2, Geometry};
use glam::{Vec2, Vec3};
use image::ImageEncoder;
use std::sync::{Arc, LazyLock};

pub const FACE: &str = "rbxasset://textures/face.png";

/// A unit cylinder with rounded shoulders. Use the regular mesh loader so authored
/// Decals can project onto the front triangles and follow the neck as it moves.
pub fn head_mesh() -> Vec<u8> {
    const SIDES: usize = 32;
    // Bottom to top. Each ring gives radius, height and outward normal elevation.
    let rings: [(f32, f32, f32); 10] = [
        (0.32, -0.5, -90.0),
        (0.39, -0.486, -66.0),
        (0.45, -0.446, -43.0),
        (0.488, -0.388, -22.0),
        (0.5, -0.32, 0.0),
        (0.5, 0.32, 0.0),
        (0.488, 0.388, 22.0),
        (0.45, 0.446, 43.0),
        (0.39, 0.486, 66.0),
        (0.32, 0.5, 90.0),
    ];
    let mut geometry = Geometry {
        positions: Vec::with_capacity(SIDES * rings.len() * 6),
        normals: Vec::with_capacity(SIDES * rings.len() * 6),
        uvs: Vec::new(),
    };
    let mut corner = |(radius, height, elevation): (f32, f32, f32), side: usize| {
        let angle = std::f32::consts::TAU * (side % SIDES) as f32 / SIDES as f32;
        let radial = Vec3::new(angle.cos(), 0.0, angle.sin());
        let (vertical, horizontal) = elevation.to_radians().sin_cos();
        let p = radial * radius + Vec3::Y * height;
        geometry.positions.push(p);
        geometry
            .normals
            .push(radial * horizontal + Vec3::Y * vertical);
        geometry.uvs.push(Vec2::new(0.5 - p.x, 0.5 - p.y));
    };
    for i in 0..SIDES {
        let next = i + 1;
        corner((0.0, -0.5, -90.0), i);
        corner(rings[0], i);
        corner(rings[0], next);
        for pair in rings.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            for (ring, side) in [(a, i), (b, i), (b, next), (a, i), (b, next), (a, next)] {
                corner(ring, side);
            }
        }
        let top = rings[rings.len() - 1];
        corner((0.0, 0.5, 90.0), i);
        corner(top, next);
        corner(top, i);
    }
    mesh_v2(&geometry)
}

/// Original matte oval eyes and a circular smile on a transparent decal.
/// Store only the encoded PNG between plays. A user's own decal replaces it.
pub(crate) fn face_png() -> Option<Arc<Vec<u8>>> {
    static PNG: LazyLock<Option<Arc<Vec<u8>>>> = LazyLock::new(|| {
        const SIDE: u32 = 128;
        let face = image::RgbaImage::from_fn(SIDE, SIDE, |x, y| {
            let x = (x as f32 + 0.5 - 64.0).abs();
            let y = y as f32 + 0.5;
            // Keep the ink within the rounded mesh's front-facing sector.
            // Distances in artwork pixels, including a one-pixel coverage edge.
            let eye = Vec2::new(x - 18.0, (y - 51.0) * 0.52).length() - 5.0;
            let mouth = Vec2::new(x, y - 54.0);
            // Closest point on a radius-34 arc with round ends at (±30, 16).
            let arc = if mouth.y * 30.0 >= x * 16.0 {
                (mouth.length() - 34.0).abs()
            } else {
                (mouth - Vec2::new(30.0, 16.0)).length()
            };
            let coverage = (0.5 - eye.min(arc - 3.0)).clamp(0.0, 1.0);
            image::Rgba([12, 12, 14, (255.0 * coverage).round() as u8])
        });
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(face.as_raw(), SIDE, SIDE, image::ExtendedColorType::Rgba8)
            .ok()?;
        Some(Arc::new(bytes))
    });
    PNG.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_head_has_outward_winding_and_unit_bounds() {
        let mesh = crate::mesh::parse(&head_mesh()).unwrap();
        assert_eq!(mesh.min, Vec3::splat(-0.5));
        assert_eq!(mesh.max, Vec3::splat(0.5));
        for (tri, normals) in mesh
            .positions
            .chunks_exact(3)
            .zip(mesh.normals.chunks_exact(3))
        {
            let normal = (tri[1] - tri[0]).cross(tri[2] - tri[0]);
            assert!(normal.dot(tri[0]) > 0.0);
            assert!(normals.iter().all(|n| n.dot(normal) > 0.0));
        }
    }

    #[test]
    fn expression_has_transparent_background_and_reuses_the_same_bytes() {
        let bytes = face_png().unwrap();
        assert!(Arc::ptr_eq(&bytes, &face_png().unwrap()));
        let face = image::load_from_memory(&bytes).unwrap().into_rgba8();
        for (x, y) in [(46, 51), (82, 51), (64, 88), (34, 70), (94, 70)] {
            assert_eq!(face[(x, y)][3], 255);
        }
        for (x, y, pixel) in face.enumerate_pixels() {
            assert_eq!(*pixel, face[(127 - x, y)]);
            if pixel[3] != 0 {
                assert!(pixel[0] < 32 && (30..98).contains(&x));
            }
        }
        for (x, y) in [(0, 0), (64, 53), (64, 113)] {
            assert_eq!(face[(x, y)][3], 0);
        }
    }
}
