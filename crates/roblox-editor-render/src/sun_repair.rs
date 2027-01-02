//! Patch an unchanged orthographic depth map after edits to the still
//! casters. All depth writes, including the clear, use the same scissor.
//! The ordinary moving and blur passes still see the entire depth map.

use super::{DEPTH_FORMAT, InstanceRaw, Mesh, mesh_visible, wgpu};
use crate::sun_shadow::{Cascade, TexelRect, covered};
use glam::{Vec3, Vec4};

type Run = ((usize, usize), u32, u32);

/// A box in the part's coordinate system may be larger than its nominal
/// unit box. Enlarge the edit spheres by the largest such factor. A cell's
/// sphere encloses its oriented part boxes, so this covers cell edits too.
pub(super) fn scale(mesh: &Mesh) -> f32 {
    if mesh.storage || mesh.count == 0 {
        return 1.0;
    }
    let Some((lo, hi)) = mesh.screen_bounds() else {
        return f32::INFINITY;
    };
    (lo.abs().max(hi.abs()).max_element() * 2.0).max(1.0)
}

#[derive(Clone, Copy)]
pub(super) struct Change {
    area: TexelRect,
    scale: f32,
}

impl Change {
    /// A new mesh may extend farther from its centre than the old geometry.
    /// Never reuse a region when the old bound no longer encloses the edit.
    pub(super) fn patch(self, scale: f32) -> Option<TexelRect> {
        (scale <= self.scale).then_some(self.area)
    }
}

pub(super) struct Depth {
    pub(super) key: u64,
    pub(super) map: Cascade,
    pub(super) planes: [Vec4; 4],
    scale: f32,
    area: Option<TexelRect>,
}

impl Depth {
    pub(super) fn new(key: u64, map: Cascade, planes: [Vec4; 4], scale: f32) -> Self {
        Self {
            key,
            map,
            planes,
            scale,
            area: None,
        }
    }

    pub(super) fn changes(&self) -> Option<Change> {
        self.area.map(|area| Change {
            area,
            scale: self.scale,
        })
    }

    /// Include both the old and the new footprints, even across frames in
    /// which another map occupied the cascade. Return false for a full redraw.
    pub(super) fn record(&mut self, spheres: &[(Vec3, f32)], side: u32) -> bool {
        let visible = spheres.iter().filter_map(|&(centre, radius)| {
            let rel = centre - self.map.centre;
            let reach = radius * self.scale;
            (!reach.is_finite()
                || !rel.is_finite()
                || self
                    .planes
                    .iter()
                    .all(|p| p.truncate().dot(rel) + p.w >= -reach))
            .then_some((centre, reach))
        });
        if let Some(rect) = covered(&self.map, side, visible) {
            let union = self.area.map_or(rect, |previous| previous.union(rect));
            if union == TexelRect::all(side) {
                return false;
            }
            self.area = Some(union);
        }
        true
    }
}

/// Keep skinned ranges whole. Their independent pass draws over the full
/// tile. Trim only the still depth work and retain instance order.
pub(super) fn trim(
    ranges: &mut Vec<Run>,
    meshes: &[Mesh],
    parts: &[InstanceRaw],
    sides: &[Vec4],
    centre: Vec3,
) {
    ranges.retain_mut(|(key, lo, hi)| {
        if meshes.get(key.0).is_some_and(|mesh| mesh.storage) {
            return true;
        }
        let overlaps = |&i: &u32| {
            let raw = &parts[i as usize];
            super::may_cast(raw) && mesh_visible(sides, centre, meshes, key.0, raw)
        };
        let mut slots = *lo..*hi;
        let Some(first) = slots.find(overlaps) else {
            return false;
        };
        *lo = first;
        *hi = slots.rfind(overlaps).unwrap_or(first) + 1;
        true
    });
}

/// LoadOp::Clear ignores the scissor. Write far depth with a rectangle
/// that ends at the viewport edges, then restore the casters' projection.
#[derive(Default)]
pub(super) struct Clear {
    pipeline: std::sync::OnceLock<(wgpu::RenderPipeline, crate::ahead::Ticket)>,
    #[cfg(test)]
    used: std::sync::atomic::AtomicBool,
}

impl Clear {
    /// Its pipeline, once that has compiled beside the picture. Until then the
    /// whole map is drawn again: what this clears is kept for later pictures.
    pub(super) fn ready(&self, device: &wgpu::Device) -> Option<&wgpu::RenderPipeline> {
        let (pipeline, asked) = self.pipeline.get_or_init(|| {
            let pipeline = crate::ahead::make(|| Self::pipeline(device));
            (pipeline, crate::ahead::asked())
        });
        asked.ready().then_some(pipeline)
    }

    pub(super) fn rect(&self, pipeline: &wgpu::RenderPipeline, pass: &mut wgpu::RenderPass, rect: TexelRect, side: u32) {
        pass.set_pipeline(pipeline);
        rect.draw_quad(pass, [0, 0]);
        // Keep the scissor, but project the casters over the original tile.
        pass.set_viewport(0.0, 0.0, side as f32, side as f32, 0.0, 1.0);
        #[cfg(test)]
        self.used.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
        let label = Some("sun depth rectangle clear");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label,
            source: wgpu::ShaderSource::Wgsl(
                r#"
@vertex
fn clear(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let xy = vec2<f32>(f32(i & 1u), f32(i >> 1u));
    return vec4<f32>(2.0 * xy - vec2<f32>(1.0), 1.0, 1.0);
}
"#
                .into(),
            ),
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label,
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("clear"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: TexelRect::primitive(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: Default::default(),
            fragment: None,
            multiview_mask: None,
            cache: crate::pipeline_cache::current(),
        })
    }
}

#[cfg(test)]
impl Clear {
    pub(super) fn used(&self) -> bool {
        self.used.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sun_shadow::cascades;

    #[test]
    fn successive_edits_union_and_a_larger_mesh_cannot_reuse_a_short_bound() {
        let map = cascades(Vec3::ZERO, -Vec3::Z, [1.0, 0.6], Vec3::Y, 0.4)[1];
        let planes = [Vec4::W; 4];
        let side = map.tile;
        let mut depth = Depth::new(0, map, planes, 1.0);
        let a = (map.centre - map.right * map.radius * 0.5, 0.25);
        let b = (map.centre + map.up * map.radius * 0.25, 1.0);
        assert!(depth.record(&[a], side));
        assert!(depth.record(&[b], side));
        let change = depth.changes().expect("two edits");
        let area = change.patch(1.0).expect("same mesh extent");
        assert_eq!(Some(area), covered(&map, side, [a, b].into_iter()));
        assert!(change.patch(2.0).is_none());
        assert!(!depth.record(&[(map.centre, f32::INFINITY)], side));
    }
}
