//! World-locked reflection coverage is independent of the displayed Sky,
//! its irradiance, and the atmosphere cube used for fog and clouds.
use super::{Renderer, cube_face_dir, mip_levels, sky_env_filter};
use egui_wgpu::wgpu;
use glam::Vec3;
use roblox_editor_core::mech::ENV_PREFILTER_SIZE as SIDE;
use std::sync::Arc;

/// Six faces occupy six pages of a four-by-two rectangle. Its bottom
/// right quarter holds the next rectangle, all the way down to 1×1.
/// Each page is a SIDE×SIDE tile in the local texture after the voxel data.
const PAGES: [u32; 2] = [4, 2];

pub(super) fn layout() -> wgpu::Extent3d {
    let [x, _, z] = crate::lightgrid::dims().map(|n| n as u32);
    let per_slice = (x / SIDE) * (z / SIDE);
    wgpu::Extent3d { width: x, height: z, depth_or_array_layers: (PAGES[0] * PAGES[1]).div_ceil(per_slice) }
}

/// Byte length of the ready-to-upload result of `ground_reflection_mips`.
pub fn ground_reflection_bytes() -> usize {
    let size = layout();
    (size.width * size.height * size.depth_or_array_layers * 4) as usize
}

/// Decode the six square RGBA faces in wgpu order at ENV_PREFILTER_SIZE,
/// filter coverage and premultiplied linear radiance with the sky's GGX
/// kernel, and lay them out once on the preparing worker. Legacy captures
/// stored the whole skydome with opaque alpha, normalized by sky level.
pub fn ground_reflection_mips(raw: &[u8], legacy: bool) -> Vec<u8> {
    let face_len = (SIDE * SIDE) as usize;
    if raw.len() != 6 * face_len * 4 {
        return Vec::new();
    }
    let mut pixels = Vec::with_capacity(face_len * 6);
    for (i, p) in raw.as_chunks::<4>().0.iter().enumerate() {
        let coverage = if legacy {
            let j = i % face_len;
            let u = ((j % SIDE as usize) as f32 + 0.5) / SIDE as f32;
            let v = ((j / SIDE as usize) as f32 + 0.5) / SIDE as f32;
            if cube_face_dir(i / face_len, u, v).y < 0.0 { 1.0 } else { 0.0 }
        } else {
            f32::from(p[3]) / 255.0
        };
        let c = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32) / 255.0;
        pixels.push((c * c * coverage).extend(coverage));
    }
    let mut out = vec![0; ground_reflection_bytes()];
    let shape = layout();
    let nx = shape.width / SIDE;
    for level in sky_env_filter::pyramid(pixels, SIDE, mip_levels(SIDE, SIDE) as usize) {
        let w = level.width as u32;
        for (face, tile) in level.pixels.chunks_exact(level.width * level.width).enumerate() {
            // Match ground_texel in shader.wgsl.
            let x = (SIDE - w) * PAGES[0] + (face as u32 % PAGES[0]) * w;
            let y = (SIDE - w) * PAGES[1] + (face as u32 / PAGES[0]) * w;
            let page = x / SIDE + PAGES[0] * (y / SIDE);
            let left = (page % nx) * SIDE + x % SIDE;
            let top = (page / nx) * SIDE + y % SIDE;
            for (dy, row) in tile.chunks_exact(level.width).enumerate() {
                let at = ((top + dy as u32) * shape.width + left) as usize * 4;
                for (pixel, p) in out[at..][..level.width * 4].as_chunks_mut::<4>().0.iter_mut().zip(row) {
                    // Store sqrt(unassociated radiance) times coverage so
                    // a hardware blend with empty texels has no dark fringe.
                    let a = p.w.clamp(0.0, 1.0);
                    let color = (p.truncate() * a).to_array().map(f32::sqrt);
                    *pixel = Vec3::from_array(color).extend(a).to_array().map(|v| (v * 255.0 + 0.5) as u8);
                }
            }
        }
    }
    out
}

#[derive(Default)]
pub(super) struct Ground {
    pub(super) pixels: Option<Arc<Vec<u8>>>,
    pub(super) pending: bool,
    legacy: bool,
}

impl Ground {
    pub(super) fn width(&self) -> f32 {
        match (&self.pixels, self.legacy) {
            (None, _) => 0.0,
            (Some(_), true) => -(SIDE as f32),
            (Some(_), false) => SIDE as f32,
        }
    }

    pub(super) fn upload(&mut self, queue: &wgpu::Queue, target: &wgpu::Texture, first: u32) {
        let Some(bytes) = self.pixels.as_ref() else {
            return;
        };
        let size = layout();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d { z: first, ..Default::default() },
                ..target.as_image_copy()
            },
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size.width * 4),
                rows_per_image: Some(size.height),
            },
            size,
        );
        self.pending = false;
    }
}

impl Renderer {
    /// Attach a prepared, world-aligned reflection layer to this document.
    /// Passing None restores the ordinary outdoor reflection immediately.
    pub fn set_ground_reflections(&mut self, faces: Option<Arc<Vec<u8>>>, legacy: bool) {
        let pixels = faces.filter(|p| p.len() == ground_reflection_bytes());
        let current = &mut self.view_light.ground;
        let changed = current.pixels != pixels;
        if !changed && (pixels.is_none() || current.legacy == legacy) {
            return;
        }
        current.pending = pixels.is_some() && (current.pending || changed);
        current.pixels = pixels;
        current.legacy = legacy;
        self.view_light.grid_gen = self.view_light.grid_gen.wrapping_add(1);
        if !self.view_light.detached {
            self.vf.planar_changed();
        }
    }
}
