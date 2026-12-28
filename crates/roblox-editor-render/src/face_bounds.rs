//! Keep the mesh's original face order. Scene and sun trim the ends of
//! a single draw. Local light projections can also omit interior runs
//! whose blocks miss the face, reusing the same bound mesh.

use super::InstanceRaw;
use glam::{Mat4, Vec3, Vec4};
use roblox_editor_core::vertex::{FaceBlock, Prepared};
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const CLIP_ROUNDING: f32 = 32.0 * f32::EPSILON;

/// Both local shadow pipelines use hardware depth clipping. Keep the
/// homogeneous inequalities z >= 0 and w-z >= 0 from the actual face.
/// Bound the footprint as well. A wide block can pass the side planes
/// beyond the far plane, yet miss the entire finite projection.
struct LocalDepth {
    x: Vec4,
    y: Vec4,
    z: Vec4,
    shift: Vec4,
    depth_pad: Vec4,
    width: Vec4,
}

impl LocalDepth {
    fn new(vp: &Mat4, raw: &InstanceRaw, position: Vec3) -> Self {
        let (x, y, z, w) = (vp.row(0), vp.row(1), vp.row(2), vp.row(3));
        let far = w - z;
        // In clip space |x|,|y| <= w <= w + k*(w-z) for any k >= 0.
        // Choose k to cancel the varying component in the last bound,
        // using the actual matrix even when the depth terms nearly cancel.
        let d = far.truncate();
        let k = (-w.truncate().dot(d) / d.length_squared()).max(0.0);
        let depth_pad = (w.abs() + z.abs()) * CLIP_ROUNDING;
        let width = (w + far * k).abs() + depth_pad * k
            + (w.abs() + x.abs().max(y.abs())) * CLIP_ROUNDING;

        let axes = Mat4::from_cols(
            (Vec3::from_slice(&raw.r0) * raw.size[0]).extend(0.0),
            (Vec3::from_slice(&raw.r1) * raw.size[1]).extend(0.0),
            (Vec3::from_slice(&raw.r2) * raw.size[2]).extend(0.0),
            position.extend(1.0),
        );
        let clip = |v: Vec4| Vec4::new(z.dot(v), far.dot(v), x.dot(v), y.dot(v));
        let support = |p: Vec4| Vec4::new(
            p.dot(axes.x_axis.abs()), p.dot(axes.y_axis.abs()),
            p.dot(axes.z_axis.abs()), p.dot(axes.w_axis.abs()),
        );
        Self {
            x: clip(axes.x_axis),
            y: clip(axes.y_axis),
            z: clip(axes.z_axis),
            shift: clip(axes.w_axis),
            depth_pad: support(depth_pad),
            width: support(width),
        }
    }

    fn outside(&self, b: &FaceBlock) -> bool {
        let mid = self.shift + self.x * b.mid.x + self.y * b.mid.y + self.z * b.mid.z;
        let half = self.x.abs() * b.half.x + self.y.abs() * b.half.y + self.z.abs() * b.half.z;
        let reach = (b.mid.abs() + b.half).extend(1.0);
        let pad = self.depth_pad.dot(reach);
        let width = self.width.dot(reach);
        mid.x + half.x < -pad || mid.y + half.y < -pad
            || mid.z.abs() - half.z > width || mid.w.abs() - half.w > width
    }
}

/// Shared by the sidedness and fidelity aliases of a loaded mesh.
pub(super) struct FaceBounds {
    original: AtomicBool,
    corners: u32,
    stride: u32,
    blocks: Arc<[FaceBlock]>,
}

impl FaceBounds {
    pub(super) fn build(prepared: &Prepared) -> Option<Arc<Self>> {
        let count = match prepared.lods.face_offsets.as_slice() {
            [0, end, _, ..] => (*end as usize).checked_mul(3)?,
            _ => prepared.count,
        };
        let stride = FaceBlock::stride(count);
        if stride == 0
            || count > prepared.count
            || !count.is_multiple_of(3)
            || prepared.face_blocks.len() != count.div_ceil(stride)
        {
            return None;
        }
        Some(Arc::new(Self {
            original: AtomicBool::new(true),
            stride: stride as u32,
            corners: count.try_into().ok()?,
            blocks: prepared.face_blocks.clone(),
        }))
    }

    /// A pose or partial vertex upload through any alias invalidates the
    /// original spans, even if the mesh's overall bounding box is unchanged.
    pub(super) fn invalidate(&self) {
        self.original.store(false, Ordering::Relaxed);
    }

    fn current(&self, corners: &Range<u32>) -> bool {
        corners.start == 0 && corners.end == self.corners && self.original.load(Ordering::Relaxed)
    }

    fn sides(planes: &[Vec4; 5]) -> Mat4 {
        Mat4::from_cols(planes[0], planes[1], planes[2], planes[3]).transpose()
    }

    fn outside(p: Mat4, raw: &InstanceRaw, origin: Vec3, clip: Option<&Mat4>) -> impl Fn(&FaceBlock) -> bool {
        let project = |v: Vec3| p.x_axis * v.x + p.y_axis * v.y + p.z_axis * v.z;
        let position = Vec3::new(raw.r0[3], raw.r1[3], raw.r2[3]);
        let x = project(Vec3::from_slice(&raw.r0)) * raw.size[0];
        let y = project(Vec3::from_slice(&raw.r1)) * raw.size[1];
        let z = project(Vec3::from_slice(&raw.r2)) * raw.size[2];
        let shift = project(position - origin) + p.w_axis;
        let reach = position.abs() + origin.abs() + Vec3::from_slice(&raw.size).abs();
        // Leave the last few ulps to hardware clipping. Normalized
        // planes, scaled axes and origin subtraction round independently.
        let pad = CLIP_ROUNDING * reach.max_element().max(1.0);
        let depth = clip.map(|vp| LocalDepth::new(vp, raw, position));
        move |b: &FaceBlock| {
            let mid = shift + x * b.mid.x + y * b.mid.y + z * b.mid.z;
            let half = x.abs() * b.half.x + y.abs() * b.half.y + z.abs() * b.half.z;
            (mid + half).cmplt(Vec4::splat(-pad)).any()
                || depth.as_ref().is_some_and(|clip| clip.outside(b))
        }
    }

    /// Local shadow maps draw all intersecting runs in the original order.
    /// Joining identical consecutive ranges preserves instancing without
    /// changing the order of any submitted primitive or copying its indices.
    pub(super) fn shadow_runs(
        &self, corners: Range<u32>, instances: Range<u32>, parts: &[InstanceRaw],
        planes: &[Vec4; 5], clip: &Mat4, mut emit: impl FnMut(Range<u32>, Range<u32>),
    ) {
        if !self.current(&corners) {
            emit(instances, corners);
            return;
        }
        let p = Self::sides(planes);
        let mut pending: Option<(Range<u32>, Range<u32>)> = None;
        for (i, raw) in instances.zip(parts) {
            let outside = Self::outside(p, raw, Vec3::ZERO, Some(clip));
            let mut push = |first: usize, end: usize| {
                let run = first as u32 * self.stride..(end as u32).saturating_mul(self.stride).min(self.corners);
                if let Some((span, last)) = &mut pending {
                    if span.end == i && *last == run {
                        span.end += 1;
                        return;
                    }
                }
                if let Some((span, last)) = pending.replace((i..i + 1, run)) {
                    emit(span, last);
                }
            };
            let mut start = None;
            for (j, block) in self.blocks.iter().enumerate() {
                if outside(block) {
                    if let Some(first) = start.take() { push(first, j); }
                } else {
                    start.get_or_insert(j);
                }
            }
            if let Some(first) = start { push(first, self.blocks.len()); }
        }
        if let Some((span, last)) = pending { emit(span, last); }
    }

    /// A single instanced draw must retain the union of all its instances'
    /// visible blocks, in the original triangle order. Camera-relative side
    /// planes leave hardware depth clipping and the per-instance bias alone.
    pub(super) fn planar_runs(
        &self, corners: Range<u32>, instances: &[InstanceRaw], planes: &[Vec4; 5],
        eye: Vec3, visible: &mut Vec<u8>, spans: &mut Vec<Range<u32>>,
    ) {
        spans.clear();
        if !self.current(&corners) {
            spans.push(corners);
            return;
        }
        visible.clear();
        visible.resize(self.blocks.len(), 0);
        let p = Self::sides(planes);
        for raw in instances {
            let outside = Self::outside(p, raw, eye, None);
            let mut full = true;
            for (live, block) in visible.iter_mut().zip(self.blocks.iter()) {
                *live |= u8::from(!outside(block));
                full &= *live != 0;
            }
            if full {
                spans.push(corners);
                return;
            }
        }
        let mut start = None;
        for (i, &draw) in visible.iter().enumerate() {
            if draw != 0 {
                start.get_or_insert(i as u32 * self.stride);
            } else if let Some(first) = start.take() {
                spans.push(first..i as u32 * self.stride);
            }
        }
        if let Some(first) = start { spans.push(first..self.corners); }
    }

    pub(super) fn visible(
        &self,
        corners: Range<u32>,
        parts: &[InstanceRaw],
        planes: &[Vec4; 5],
        origin: Vec3,
        local_clip: Option<(&Mat4, &mut Range<u32>)>,
    ) -> Range<u32> {
        if !self.current(&corners) {
            return corners;
        }
        // Every pass can use the four sides. The sun shader clamps depth
        // and a decal can change it, so only local shadow maps supply depth.
        let p = Self::sides(planes);
        let clip = local_clip.as_ref().map(|(vp, _)| *vp);
        let include = |raw: &InstanceRaw, span: &mut Range<usize>, edge: bool| {
            let outside = Self::outside(p, raw, origin, clip);
            let mut left = 0;
            // For an interior instance we only need to extend the union.
            // At either end we need to prove that the whole instance misses.
            let limit = if edge { self.blocks.len() } else { span.start };
            while left < limit && outside(&self.blocks[left]) {
                left += 1;
            }
            if left == self.blocks.len() {
                return false;
            }
            span.start = span.start.min(left);
            let mut right = self.blocks.len();
            while right > span.end && right > left && outside(&self.blocks[right - 1]) {
                right -= 1;
            }
            span.end = span.end.max(right);
            true
        };
        let mut span = self.blocks.len()..0;
        let mut remaining = parts.iter();
        // The submitted rectangle is corners × instances. Keep it one
        // ordered draw, trimming both axes for local shadow maps.
        if let Some((_, range)) = local_clip {
            for raw in remaining.by_ref() {
                if include(raw, &mut span, true) { break; }
                range.start += 1;
            }
            for raw in remaining.by_ref().rev() {
                if include(raw, &mut span, true) { break; }
                range.end -= 1;
            }
        }
        for raw in remaining {
            if span.start == 0 && span.end == self.blocks.len() {
                return corners;
            }
            include(raw, &mut span, false);
        }
        let Range { start, end } = span;
        if end <= start {
            return 0..0;
        }
        start as u32 * self.stride..(end as u32).saturating_mul(self.stride).min(self.corners)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;
    use glam::Mat3;
    use roblox_editor_core::{mesh::MeshLods, vertex::Vertex};

    fn row(count: u32) -> Vec<Vertex> {
        (0..count)
            .flat_map(|i| {
                let x = i as f32 + 0.5 - count as f32 / 2.0;
                [[x - 0.25, -0.5, 0.0], [x, 0.5, 0.0], [x + 0.25, -0.5, 0.0]].map(|pos| Vertex {
                    pos,
                    ..Vertex::zeroed()
                })
            })
            .collect()
    }

    fn part(at: Vec3, axes: Mat3, size: Vec3) -> InstanceRaw {
        InstanceRaw {
            r0: axes.x_axis.extend(at.x).to_array(),
            r1: axes.y_axis.extend(at.y).to_array(),
            r2: axes.z_axis.extend(at.z).to_array(),
            size: size.extend(0.0).to_array(),
            ..InstanceRaw::zeroed()
        }
    }

    #[test]
    fn preserves_every_instance_and_ignores_depth_for_a_shadow_tile() {
        let p = Prepared::new(row(9), MeshLods::default());
        let bounds = FaceBounds::build(&p).unwrap();
        let sides = super::super::frustum(Mat4::IDENTITY);
        let show = |x| part(Vec3::new(x, 0.0, -100.0), Mat3::IDENTITY, Vec3::ONE);
        let span = |parts: &[InstanceRaw]| bounds.visible(0..27, parts, &sides, Vec3::ZERO, None);
        assert_eq!(span(&[show(0.0)]), 9..18);
        assert_eq!(span(&[show(100.0)]), 0..0);
        assert_eq!(span(&[show(4.0), show(0.0)]), 0..18);
        assert_eq!(span(&[show(-4.0), show(4.0)]), 0..27);
        assert_eq!(span(&[show(100.0), show(0.0), show(100.0)]), 9..18);
    }

    #[test]
    fn local_shadow_clips_only_outside_the_tile_and_keeps_boundary_instances() {
        let mesh = Prepared::new(row(9), MeshLods::default());
        let bounds = FaceBounds::build(&mesh).unwrap();
        let vp = Mat4::perspective_rh(std::f32::consts::FRAC_PI_2, 1.0, 0.25, 4.0);
        let sides = super::super::frustum(vp);
        let instance = |x, z| part(Vec3::new(x, 0.0, z), Mat3::IDENTITY, Vec3::ONE);
        let parts = [
            instance(0.0, -5.0),
            instance(0.0, -0.25),
            instance(1e4, -1.0),
            instance(0.0, -4.0),
            instance(0.0, -0.1),
        ];
        let mut range = 9..14;
        let span = bounds.visible(0..27, &parts, &sides, Vec3::ZERO, Some((&vp, &mut range)));
        assert_eq!(range, 10..13);
        assert_eq!(span, 0..27);
        let mut range = 9..10;
        let span = bounds.visible(0..27, &parts[..1], &sides, Vec3::ZERO, Some((&vp, &mut range)));
        assert!(span.is_empty() && range.is_empty());
        assert_eq!(bounds.visible(0..27, &parts[..1], &sides, Vec3::ZERO, None), 0..27);
    }

    #[test]
    fn indexed_corners_respect_level_boundaries_and_pose_changes_on_aliases() {
        let corners: Vec<Vertex> = row(9)
            .chunks_exact(3)
            .flat_map(|face| face.repeat(9))
            .collect();
        let lods = MeshLods {
            face_offsets: vec![0, 81, 82],
            ..Default::default()
        };
        let p = Prepared::new([corners, row(1)].concat(), lods);
        assert!(p.indexed.is_some());
        let bounds = FaceBounds::build(&p).unwrap();
        let parts = [part(Vec3::ZERO, Mat3::IDENTITY, Vec3::ONE)];
        let sides = super::super::frustum(Mat4::IDENTITY);
        let span = |range| bounds.visible(range, &parts, &sides, Vec3::ZERO, None);
        assert_eq!(span(0..243), 81..162);
        assert_eq!(span(243..246), 243..246);
        let alias = bounds.clone();
        alias.invalidate();
        assert_eq!(span(0..243), 0..243);
    }

    #[test]
    fn every_trimmed_triangle_is_separated_from_every_view_by_a_side_plane() {
        let mut list = row(101);
        // A triangle straddles the view, though all its vertices lie outside it.
        list[0].pos = [-100.0, -3.0, 1.0];
        list[1].pos = [0.0, 100.0, -1.0];
        list[2].pos = [100.0, -3.0, 2.0];
        let source = Prepared::new(list, MeshLods::default());
        let bounds = FaceBounds::build(&source).unwrap();
        let corners = source.corner_list();
        let mut skipped = 0;
        for step in 0..97 {
            let t = step as f32 * 0.13;
            let rot = Mat3::from_rotation_y(t) * Mat3::from_rotation_z(t * 0.7);
            let size = Vec3::new(0.4, 7.0, 2.5);
            let projection =
                Mat4::perspective_rh(1.15, 1.8, 1000.0, 0.1) * Mat4::from_rotation_y(t * 0.2);
            let planes = super::super::frustum_rel(projection);
            let eye = Vec3::new(1.0e5, -2.0e4, 9.0e4);
            let parts = [Vec3::new(t - 10.0, 1.0, -4.0), Vec3::new(t, -2.0, -8.0)]
                .map(|offset| part(eye + offset, rot, size));
            let range = bounds.visible(0..corners.len() as u32, &parts, &planes, eye, None);
            assert_eq!((range.start % 3, range.end % 3), (0, 0));
            for (i, triangle) in corners.chunks_exact(3).enumerate() {
                if range.contains(&(i as u32 * 3)) {
                    continue;
                }
                skipped += 1;
                for item in &parts {
                    let delta = Vec3::new(item.r0[3], item.r1[3], item.r2[3]) - eye;
                    let outside = planes[..4].iter().any(|plane| {
                        triangle.iter().all(|v| {
                            let pos = delta + rot * (Vec3::from(v.pos) * size);
                            plane.dot(pos.extend(1.0)) < 0.0
                        })
                    });
                    assert!(outside, "visible triangle {i} at step {step}");
                }
            }
        }
        assert!(skipped > 0);
    }
}
