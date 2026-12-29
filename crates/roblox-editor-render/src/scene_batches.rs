//! Join *visible* runs without changing the persistent cell layout. A mesh
//! spanning several cells can otherwise cost a draw for each cell and for
//! every hole left by culling. Keep source order, including coplanar ties.

use super::{ordinary_kinds, wgpu, InstanceRaw, Pass, Renderer, StaticRange};
use roblox_editor_core::mech::{STATIC_PACK_BYTES_PER_DRAW, STATIC_PACK_INSTANCES};
use std::ops::Range;

// Keep every branch of opaque_pipe the same for a joined run. Cutout uses
// one pipeline per mesh sidedness, which is already part of the draw key.
fn shader(pass: Pass, parts: &[InstanceRaw]) -> (bool, bool, bool) {
    if pass == Pass::Cutout {
        return (false, false, false);
    }
    (
        parts.iter().all(|p| p.extra[0] as u32 & 7 < 3),
        ordinary_kinds(parts),
        parts.iter().any(|p| p.extra[3] != 0.0),
    )
}

/// Append to the frame's one instance upload only if it saves enough draws.
/// The original ranges are still needed for depth history, the optional
/// depth prepass (its cost heuristic uses the original groups) and decals.
pub(super) fn pack(
    ranges: &[StaticRange],
    source: &[InstanceRaw],
    upload: &mut Vec<InstanceRaw>,
    out: &mut Vec<StaticRange>,
) -> bool {
    out.clear();
    // Cells sort by pass first. Never cross the decal boundary.
    let scene = &ranges[..ranges.partition_point(|r| r.0 != Pass::Decal)];
    if scene.len() < 2 || scene.len() > STATIC_PACK_INSTANCES {
        return false;
    }
    let mut count = 0;
    let mut last_shader = None;
    for &(pass, key, start, end, lod) in scene {
        let n = (end - start) as usize;
        if count + n > STATIC_PACK_INSTANCES {
            return false;
        }
        let next = (upload.len() + count) as u32;
        count += n;
        let kind = shader(pass, &source[start as usize..end as usize]);
        match out.last_mut() {
            Some(prev)
                if prev.0 == pass
                    && prev.1 == key
                    && prev.4 == lod
                    && last_shader == Some(kind) =>
            {
                prev.3 += n as u32;
            }
            _ => out.push((pass, key, next, next + n as u32, lod)),
        }
        last_shader = Some(kind);
    }
    let saved = scene.len() - out.len();
    if !worth_copying(saved, count) {
        return false;
    }
    upload.reserve(count);
    for &(_, _, start, end, _) in scene {
        upload.extend_from_slice(&source[start as usize..end as usize]);
    }
    true
}

/// Keep each cell's original prepass decision and visible triangle span.
/// The packed stream contains even the cells omitted from the prepass.
/// Join adjacent slots only after both the mesh and the span agree.
pub(super) fn depth(
    ranges: &[StaticRange],
    packed_at: Option<u32>,
    mut visible: impl FnMut(usize, usize, Range<u32>) -> Option<Range<u32>>,
    mut draw: impl FnMut(usize, Range<u32>, Range<u32>),
) {
    let Some(mut cursor) = packed_at else {
        // The unmodified cell buffer already combines contiguous runs.
        for &(pass, (mesh, _), lo, hi, lod) in ranges {
            if pass == Pass::Opaque {
                if let Some(corners) = visible(mesh, lod, lo..hi).filter(|span| !span.is_empty()) {
                    draw(mesh, lo..hi, corners);
                }
            }
        }
        return;
    };
    let mut pending: Option<(usize, Range<u32>, Range<u32>)> = None;
    for &(pass, (mesh, _), lo, hi, lod) in ranges {
        let start = cursor;
        if pass != Pass::Decal {
            cursor += hi - lo;
        }
        let corners = match pass {
            Pass::Opaque => visible(mesh, lod, lo..hi).filter(|span| !span.is_empty()),
            _ => None,
        };
        if let (Some((prev, run, span)), Some(next)) = (&mut pending, &corners) {
            if *prev == mesh && span == next && run.end == start {
                run.end = cursor;
                continue;
            }
        }
        if let Some((prev, run, span)) = pending.take() {
            draw(prev, run, span);
        }
        pending = corners.map(|span| (mesh, start..cursor, span));
    }
    if let Some((prev, run, span)) = pending {
        draw(prev, run, span);
    }
}

fn worth_copying(saved: usize, count: usize) -> bool {
    saved > 0 && saved * STATIC_PACK_BYTES_PER_DRAW >= count * std::mem::size_of::<InstanceRaw>()
}

type Run = ((usize, usize), u32, u32);

/// The sun sees its own set of parts, including offscreen casters. Give
/// each redrawn cascade a disjoint slice of one bounded vertex upload.
/// Cached shadow maps and their skinned casters retain static-buffer slots.
#[derive(Default)]
pub(super) struct SunBatches {
    buffer: Option<wgpu::Buffer>,
    parts: Vec<InstanceRaw>,
    solid: Vec<Run>,
    cutout: Vec<Run>,
}

impl SunBatches {
    fn group(source: &[Run], cutout: bool, start: &mut u32, out: &mut Vec<Run>) {
        out.clear();
        for &(key, lo, hi) in source {
            let end = *start + (hi - lo);
            // Only the alpha-tested shadow shader samples a texture.
            match out.last_mut() {
                Some(last) if last.0 .0 == key.0 && (!cutout || last.0 .1 == key.1) => last.2 = end,
                _ => out.push((key, *start, end)),
            }
            *start = end;
        }
    }

    fn append(&mut self, source: &[InstanceRaw], solid: &[Run], cutout: &[Run]) -> bool {
        let draws = solid.len() + cutout.len();
        if draws < 2 || draws > STATIC_PACK_INSTANCES - self.parts.len() {
            return false;
        }
        let mut end = self.parts.len() as u32;
        Self::group(solid, false, &mut end, &mut self.solid);
        Self::group(cutout, true, &mut end, &mut self.cutout);
        let count = end as usize - self.parts.len();
        let saved = draws - self.solid.len() - self.cutout.len();
        if end as usize > STATIC_PACK_INSTANCES || !worth_copying(saved, count) {
            return false;
        }
        self.parts.reserve(count);
        for &(_, start, end) in solid.iter().chain(cutout) {
            self.parts
                .extend_from_slice(&source[start as usize..end as usize]);
        }
        true
    }

    pub(super) fn cascade(
        &mut self,
        device: &wgpu::Device,
        source: &[InstanceRaw],
        solid: &[Run],
        cutout: &[Run],
    ) -> Option<(&wgpu::Buffer, &[InstanceRaw], &[Run], &[Run])> {
        if !self.append(source, solid, cutout) {
            return None;
        }
        let buffer = self.buffer.get_or_insert_with(|| {
            Renderer::make_buf(
                device,
                "sun instances",
                STATIC_PACK_INSTANCES * std::mem::size_of::<InstanceRaw>(),
            )
        });
        Some((buffer, &self.parts, &self.solid, &self.cutout))
    }

    /// Queue writes precede this encoder's submission. Retain the CPU scratch.
    pub(super) fn upload(&mut self, queue: &wgpu::Queue) {
        if let Some(buffer) = self.buffer.as_ref().filter(|_| !self.parts.is_empty()) {
            queue.write_buffer(buffer, 0, bytemuck::cast_slice(&self.parts));
        }
        self.parts.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;
    use Pass::{Cutout, Decal, Opaque};

    fn parts(n: usize) -> Vec<InstanceRaw> {
        (0..n)
            .map(|i| {
                let mut part = InstanceRaw::zeroed();
                part.r0[3] = i as f32;
                part
            })
            .collect()
    }

    #[test]
    fn packs_across_cells_and_holes_only_after_the_dynamic_instances() {
        let source = parts(22);
        let ranges = [
            (Opaque, (1, 2), 19, 21, 0),
            (Opaque, (1, 2), 2, 3, 0),
            (Opaque, (1, 2), 5, 7, 0),
            (Opaque, (1, 2), 8, 9, 1),
            (Opaque, (1, 3), 10, 11, 1),
            (Cutout, (1, 3), 14, 15, 1),
            (Cutout, (1, 3), 11, 12, 1),
            (Cutout, (2, 3), 12, 13, 1),
            (Decal, (2, 3), 13, 14, 1),
        ];
        let mut upload = parts(2);
        let mut out = Vec::new();
        assert!(pack(&ranges, &source, &mut upload, &mut out));
        assert_eq!(
            out,
            [
                (Opaque, (1, 2), 2, 7, 0),
                (Opaque, (1, 2), 7, 8, 1),
                (Opaque, (1, 3), 8, 9, 1),
                (Cutout, (1, 3), 9, 11, 1),
                (Cutout, (2, 3), 11, 12, 1),
            ]
        );
        let ids: Vec<_> = upload.iter().map(|r| r.r0[3] as usize).collect();
        assert_eq!(ids, [0, 1, 19, 20, 2, 5, 6, 8, 10, 14, 11, 12]);
    }

    #[test]
    fn shader_modes_and_low_yield_runs_leave_the_upload_untouched() {
        let mut source = parts(STATIC_PACK_INSTANCES + 1);
        let mut upload = parts(2);
        let mut out = Vec::new();
        let first = (Opaque, (0, 0), 0, 1, 0);
        let second = (Opaque, (0, 0), 2, 3, 0);
        for (kind, texture) in [(3., 0.), (4., 0.), (5., 0.), (0., 1.)] {
            source[2].extra[0] = kind;
            source[2].extra[3] = texture;
            assert!(!pack(&[first, second], &source, &mut upload, &mut out));
        }
        source[2].extra = [0.; 4];
        for n in [STATIC_PACK_INSTANCES, STATIC_PACK_INSTANCES + 1] {
            let large = (Opaque, (0, 0), 1, n as u32, 0);
            assert!(!pack(&[first, large], &source, &mut upload, &mut out));
        }
        assert_eq!(upload.len(), 2);
    }

    #[test]
    fn cascades_use_disjoint_slices_and_keep_alpha_test_textures() {
        let mut sun = SunBatches::default();
        let source = parts(9);
        let solid = [((1, 7), 7, 9), ((1, 1), 4, 5)];
        let cutout = [((1, 1), 0, 1), ((1, 2), 1, 2), ((1, 2), 5, 7)];
        assert!(sun.append(&source, &solid, &cutout));
        assert_eq!(sun.solid, [((1, 7), 0, 3)]);
        assert_eq!(sun.cutout, [((1, 1), 3, 4), ((1, 2), 4, 7)]);
        assert!(!sun.append(&source, &[], &cutout[..2]));
        assert!(sun.append(&source, &solid, &[]));
        assert_eq!(sun.solid, [((1, 7), 7, 10)]);
        assert!(sun.cutout.is_empty());
        let ids: Vec<_> = sun.parts.iter().map(|r| r.r0[3] as usize).collect();
        assert_eq!(ids, [7, 8, 4, 0, 1, 5, 6, 7, 8, 4]);
    }
}
