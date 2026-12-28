//! Editable triangle meshes in a playtest with a separate rendering worker.
//! A complete corner list establishes the normalization box used by native play.
//! Each later packet replaces all positions, so several edits can arrive
//! between draws and a hidden mesh can be shown again without a resync.

use super::{build_copy, em, live, norm_box, DensePatch, Mesh, Vec3};
use crate::gui::link::Blob;
use roblox_editor_render::render::Vertex;
use std::sync::Arc;

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(crate) enum MeshUpdate {
    Begin([f32; 3], [f32; 3], Blob),
    Positions(Blob),
    Shaded(bool, Blob),
}

/// The UVs, projection, tangent and ordering of these corners have not
/// changed. Colours have exactly the byte precision of the live mesh.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ShadedCorner {
    position: [f32; 3],
    normal: [f32; 3],
    color: [u8; 4],
}

type ShadeCache = DensePatch<[u8; 4]>;

/// The base packet fixed the corner order. Read each unique value once
/// and write directly into the packet, without rebuilding faces or UVs.
fn surface(cache: &mut ShadeCache, m: &Mesh, centre: Vec3, extent: Vec3) -> MeshUpdate {
    let mut tinted = false;
    let fixed = cache.read_values(m, |rgba| {
        let color = rgba.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        tinted |= color != [255; 4];
        color
    });
    cache.prepare_normals(fixed);
    let mut bytes = Vec::with_capacity(cache.slots.len() * size_of::<ShadedCorner>());
    cache.corners(centre, extent, |position, normal, color| {
        bytes.extend_from_slice(bytemuck::bytes_of(&ShadedCorner { position, normal, color }));
    });
    MeshUpdate::Shaded(tinted, Blob(Arc::new(bytes)))
}

#[derive(Default)]
pub(super) enum Stream {
    #[default]
    Idle,
    /// Faces whose tessellation can change as their vertices move.
    Rebuild,
    /// One vertex id per corner, including repeated vertices on UV seams.
    Sending(Vec<u64>),
    /// Generated normals or changing colours need fresh values on every bend.
    Shading(Box<ShadeCache>),
    Restart,
    Viewing(Arc<[Vertex]>, Vec3),
}

impl Stream {
    /// Send a new box only when the previous one no longer fits. Small
    /// subsequent bends then keep the compact positions-only packet.
    pub(super) fn update(&mut self, m: &Mesh, edits: &em::Journal, lo: &mut Vec3, hi: &mut Vec3) -> Option<MeshUpdate> {
        if !m.skinned() && (edits.layout || edits.verts.iter().any(|&v| {
            m.pos(v).is_some_and(|p| super::outside(p, *lo, *hi))
        })) {
            let (a, b) = super::draw_bounds(m, *lo, *hi, !edits.layout);
            if (a, b) != (*lo, *hi) {
                *lo = a;
                *hi = b;
                *self = Self::Restart;
            }
        }
        self.bend(m, edits, *lo, *hi)
    }

    fn bend(&mut self, m: &Mesh, edits: &em::Journal, lo: Vec3, hi: Vec3) -> Option<MeshUpdate> {
        if m.skinned() {
            *self = Self::Idle;
            return None;
        }
        // A new complete triangle packet replaces the previous live upload.
        // Routing these edits through the static file pool would append a
        // fresh allocation for every change to a UV or triangle.
        if edits.layout || !edits.uvs.is_empty() {
            *self = Self::Restart;
        }
        let (centre, extent) = norm_box(lo, hi);
        match self {
            Self::Rebuild => None,
            Self::Shading(cache) => Some(surface(cache, m, centre, extent)),
            Self::Sending(ids) if edits.colors.is_empty() && edits.normals.is_empty() => {
                let mut bytes = Vec::with_capacity(ids.len() * size_of::<[f32; 3]>());
                for id in ids {
                    let p = (m.pos(*id).unwrap_or(Vec3::ZERO) - centre) / extent;
                    bytes.extend_from_slice(bytemuck::bytes_of(&p.to_array()));
                }
                Some(MeshUpdate::Positions(Blob(Arc::new(bytes))))
            }
            Self::Sending(_) => {
                // A fixed-normal stream only retained the position IDs.
                // Rebuild its attribute lookup once on the first shading edit.
                let mut cache = Box::new(ShadeCache::new(&build_copy(m, lo, hi)));
                let packet = surface(&mut cache, m, centre, extent);
                *self = Self::Shading(cache);
                Some(packet)
            }
            _ => {
                let copy = build_copy(m, lo, hi);
                if copy.polys || copy.verts.is_empty() {
                    *self = Self::Rebuild;
                    return None;
                }
                *self = if copy.fixed_normals {
                    Self::Sending(copy.ids.iter().map(|ids| ids[0]).collect())
                } else {
                    Self::Shading(Box::new(ShadeCache::new(&copy)))
                };
                let bytes = bytemuck::cast_slice(&copy.verts).to_vec();
                Some(MeshUpdate::Begin(centre.to_array(), extent.to_array(), Blob(Arc::new(bytes))))
            }
        }
    }

    pub(super) fn restarting(&self) -> bool {
        matches!(self, Self::Restart)
    }

    pub(super) fn view(&self) -> Option<(&[Vertex], Vec3)> {
        match self {
            Self::Viewing(verts, extent) => Some((verts, *extent)),
            _ => None,
        }
    }

    /// Both workers run the same WASM binary. Accept unaligned blobs from
    /// MessagePack, and check the whole length before touching a single vertex.
    fn apply(&mut self, update: MeshUpdate) -> bool {
        match update {
            MeshUpdate::Begin(centre, extent, Blob(bytes)) => {
                if !Vec3::from(centre).is_finite() || !extent.iter().all(|v| v.is_finite() && *v > 0.) {
                    return false;
                }
                if bytes.is_empty() || bytes.len() % size_of::<[Vertex; 3]>() != 0 {
                    return false;
                }
                let vertices = bytes
                    .chunks_exact(size_of::<Vertex>())
                    .map(bytemuck::pod_read_unaligned)
                    .collect();
                *self = Self::Viewing(vertices, Vec3::from_array(extent));
            }
            MeshUpdate::Positions(Blob(bytes)) => {
                let Self::Viewing(vertices, _) = self else { return false };
                let stride = size_of::<[f32; 3]>();
                if bytes.len() != vertices.len() * stride {
                    return false;
                }
                for (v, p) in Arc::make_mut(vertices).iter_mut().zip(bytes.chunks_exact(stride)) {
                    v.pos = bytemuck::pod_read_unaligned(p);
                }
            }
            MeshUpdate::Shaded(tinted, Blob(bytes)) => {
                let Self::Viewing(vertices, _) = self else { return false };
                let stride = size_of::<ShadedCorner>();
                if bytes.len() != vertices.len() * stride {
                    return false;
                }
                for (v, packed) in Arc::make_mut(vertices).iter_mut().zip(bytes.chunks_exact(stride)) {
                    let p: ShadedCorner = bytemuck::pod_read_unaligned(packed);
                    v.pos = p.position;
                    v.normal = p.normal;
                    v.color = if tinted {
                        let [r, g, b, a] = p.color.map(|x| f32::from(x) / 255.0);
                        [r, g, b, -1.0 - a]
                    } else {
                        [0.0; 4]
                    };
                }
            }
        }
        true
    }
}

/// The new viewer has no previous positions, even for a mesh now at rest.
pub(crate) fn reset_streams() {
    live(|l| {
        for x in l.by_id.values_mut() {
            if matches!(x.stream, Stream::Sending(_) | Stream::Shading(_)) {
                x.stream = Stream::Restart;
                l.changed.insert(x.em);
            }
        }
    });
}

pub(crate) fn put_stream(id: &str, update: MeshUpdate) {
    live(|l| {
        let Some(x) = l.by_id.get_mut(id) else { return };
        let bounds = match &update {
            MeshUpdate::Begin(centre, extent, _) => Some((Vec3::from(*centre), Vec3::from(*extent))),
            _ => None,
        };
        if !x.stream.apply(update) {
            return;
        }
        if let Some((centre, extent)) = bounds {
            x.lo = centre - extent * 0.5;
            x.hi = centre + extent * 0.5;
            x.skinned = false;
            l.replaced.push(id.to_owned());
        } else {
            l.moved.insert(id.to_owned());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::live_tests::folded_sheet;
    use super::*;

    fn fans(count: usize) -> Mesh {
        let mut m = Mesh::default();
        for i in 0..count {
            let at = Vec3::X * i as f32;
            let center = m.add_vertex(at);
            let rim = [Vec3::Y, Vec3::X, -Vec3::Y, -Vec3::X].map(|p| m.add_vertex(at + p));
            for j in 0..4 {
                m.add_face(&[center, rim[j], rim[(j + 1) % 4]]).unwrap();
            }
        }
        m
    }

    #[test]
    fn shaded_updates_preserve_shared_corners_and_collapsed_faces_across_restarts() {
        let mut m = fans(3);
        let (lo, hi) = (-Vec3::ONE, Vec3::new(3.0, 2.0, 0.25));
        let color = m.colors.ids()[0];
        let edits = em::Journal {
            verts: m.verts.ids(),
            colors: vec![color, color],
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        let points = [Vec3::Z, Vec3::Y, Vec3::X, -Vec3::Y, -Vec3::X];
        for (positions, rgb) in [
            (points, [1.0; 3]),
            ([Vec3::ZERO; 5], [0.5, 1.0, 0.3]),
            (points, [1.0; 3]),
            ([Vec3::Z, Vec3::Y, Vec3::Y, Vec3::ZERO, -Vec3::X], [0.2; 3]),
        ] {
            m.set_wrap_positions(&positions, Vec3::ZERO);
            assert!(m.set_color_rgb(color as f64, rgb));
            let packet = sender.bend(&m, &edits, lo, hi).unwrap();
            if let MeshUpdate::Shaded(tint, Blob(ref bytes)) = packet {
                assert_eq!(tint, rgb != [1.0; 3]);
                assert_eq!(bytes.len(), 36 * size_of::<ShadedCorner>());
            } else {
                assert!(viewer.view().is_none());
            }
            assert!(viewer.apply(packet));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        }
        sender = Stream::Restart;
        let mut rejoined = Stream::Idle;
        assert!(rejoined.apply(sender.bend(&m, &em::Journal::default(), lo, hi).unwrap()));
        assert_eq!(rejoined.view(), viewer.view());
    }

    #[test]
    #[ignore = "release timing for repeated shaded packets of 888 triangles"]
    fn measure_shaded_packets() {
        let mut m = fans(222);
        let (lo, hi) = m.bounds().unwrap();
        let edits = em::Journal {
            verts: m.verts.ids(),
            colors: m.colors.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        assert!(viewer.apply(sender.bend(&m, &edits, lo, hi).unwrap()));
        let start = std::time::Instant::now();
        for i in 0..1000 {
            m.set_wrap_positions(&[Vec3::Z * (i % 5) as f32], Vec3::ZERO);
            assert!(m.set_color_rgb(edits.colors[0] as f64, [0.5, (i % 2) as f32, 0.2]));
            let packet = sender.bend(std::hint::black_box(&m), &edits, lo, hi).unwrap();
            assert!(viewer.apply(packet));
            std::hint::black_box(&viewer);
        }
        eprintln!("1000 shaded round trips took {:?}", start.elapsed());
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
    }

    #[test]
    fn moving_past_original_bounds_and_rejoining_keep_the_native_corners() {
        let mut m = folded_sheet(Vec3::Z);
        let (lo, hi) = (-Vec3::Y, Vec3::ONE * 2.0);
        let edits = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        for n in 0..3 {
            m.set_wrap_positions(&[Vec3::X * (n * 3) as f32, Vec3::X, Vec3::Y * 1.5], Vec3::ZERO);
            let update = sender.bend(&m, &edits, lo, hi).unwrap();
            if n == 0 {
                assert!(matches!(update, MeshUpdate::Begin(..)));
            } else {
                let MeshUpdate::Positions(Blob(bytes)) = &update else {
                    panic!("expected only positions")
                };
                assert_eq!(bytes.len(), 6 * size_of::<[f32; 3]>());
            }
            assert!(viewer.apply(update));
            assert_eq!(
                viewer.view().unwrap(),
                (build_copy(&m, lo, hi).verts.as_slice(), hi - lo)
            );
        }
        sender = Stream::Restart;
        let mut rejoined = Stream::Idle;
        assert!(rejoined.apply(sender.bend(&m, &em::Journal::default(), lo, hi).unwrap()));
        assert_eq!(rejoined.view(), viewer.view());
    }

    #[test]
    fn new_bounds_preserve_the_mesh_origin_and_small_bends_keep_the_stream() {
        let mut m = folded_sheet(Vec3::Z);
        let (mut lo, mut hi) = (-Vec3::Y, Vec3::ONE * 2.0);
        let edits = em::Journal { verts: m.verts.ids(), ..Default::default() };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        assert!(viewer.apply(sender.update(&m, &edits, &mut lo, &mut hi).unwrap()));
        m.set_wrap_positions(&[Vec3::X * 10., Vec3::X, Vec3::Y * 1.5], Vec3::ZERO);
        let update = sender.update(&m, &edits, &mut lo, &mut hi).unwrap();
        let MeshUpdate::Begin(centre, extent, _) = &update else { panic!("expected new bounds") };
        let (centre, extent) = (Vec3::from(*centre), Vec3::from(*extent));
        assert_eq!((centre, extent), norm_box(lo, hi));
        assert!(viewer.apply(update));
        let (verts, _) = viewer.view().unwrap();
        assert!(verts.iter().any(|v| (Vec3::from(v.pos) * extent + centre).abs_diff_eq(Vec3::X * 10., 1e-5)));
        assert!(verts.iter().all(|v| Vec3::from(v.pos).abs().max_element() <= 0.50001));
        m.set_wrap_positions(&[Vec3::X * 10.05, Vec3::X, Vec3::Y * 1.5], Vec3::ZERO);
        let small = sender.update(&m, &edits, &mut lo, &mut hi).unwrap();
        assert!(matches!(small, MeshUpdate::Positions(_)));
        assert!(viewer.apply(small));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
    }

    #[test]
    fn changes_to_layout_or_uvs_require_a_new_base() {
        let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
        let m = folded_sheet(Vec3::Z);
        let positions = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        let mut sender = Stream::Idle;
        let mut viewer = Stream::Idle;
        assert!(viewer.apply(sender.bend(&m, &positions, lo, hi).unwrap()));
        for edit in [
            em::Journal {
                layout: true,
                ..Default::default()
            },
            em::Journal {
                uvs: vec![1],
                ..Default::default()
            },
        ] {
            let replacement = sender.bend(&m, &edit, lo, hi).unwrap();
            assert!(matches!(replacement, MeshUpdate::Begin(..)));
            assert!(viewer.apply(replacement));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
            assert!(viewer.apply(sender.bend(&m, &positions, lo, hi).unwrap()));
        }
    }

    #[test]
    fn automatic_normals_and_colors_follow_a_bending_sheet() {
        let mut m = Mesh::default();
        let ids = [Vec3::ZERO, Vec3::X, Vec3::Y].map(|p| m.add_vertex(p));
        m.add_face(&ids).unwrap();
        let (lo, hi) = (-Vec3::ONE, Vec3::new(4.0, 2.0, 0.25));
        let edits = em::Journal {
            verts: ids.to_vec(),
            colors: m.colors.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        assert!(viewer.apply(sender.bend(&m, &edits, lo, hi).unwrap()));
        for (height, rgb) in [(0.25, [0.1, 0.5, 0.8]), (0.0, [1.0; 3]), (1.5, [0.5; 3])] {
            m.set_wrap_positions(&[Vec3::Z * height, Vec3::X, Vec3::Y], Vec3::ZERO);
            assert!(m.set_color_rgb(edits.colors[0] as f64, rgb));
            let update = sender.bend(&m, &edits, lo, hi).unwrap();
            assert!(matches!(update, MeshUpdate::Shaded(..)));
            assert!(viewer.apply(update));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        }
    }

    #[test]
    fn a_normal_edit_switches_a_position_stream_to_shading() {
        let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
        let m = folded_sheet(Vec3::Z);
        let changed = folded_sheet(Vec3::X);
        let mut sender = Stream::Idle;
        let mut viewer = Stream::Idle;
        let edits = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        assert!(viewer.apply(sender.bend(&m, &edits, lo, hi).unwrap()));
        let edits = em::Journal {
            normals: m.normals.ids(),
            ..Default::default()
        };
        assert!(viewer.apply(sender.bend(&changed, &edits, lo, hi).unwrap()));
        assert_eq!(viewer.view().unwrap().0, build_copy(&changed, lo, hi).verts);
    }

    #[test]
    fn pending_upload_sees_its_own_snapshot_and_later_updates_reuse_storage() {
        for mut mesh in [folded_sheet(Vec3::Y), fans(2)] {
            let (lo, hi) = mesh.bounds().unwrap();
            let edits = em::Journal { verts: mesh.verts.ids(), ..Default::default() };
            let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            let Stream::Viewing(verts, _) = &viewer else { unreachable!() };
            let pending = Arc::clone(verts);
            assert!(!viewer.apply(MeshUpdate::Shaded(false, Blob(Arc::new(vec![0; 8])))));
            assert_eq!(viewer.view().unwrap().0.as_ptr(), pending.as_ptr());
            let original = pending[0];
            mesh.set_wrap_positions(&[Vec3::Z], Vec3::ZERO);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            let updated = viewer.view().unwrap().0;
            assert_ne!(original.pos, updated[0].pos);
            assert_eq!(original, pending[0]);
            let storage = updated.as_ptr();
            assert_ne!(storage, pending.as_ptr());
            drop(pending);
            mesh.set_wrap_positions(&[Vec3::Z * 2.0], Vec3::ZERO);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            assert_eq!(viewer.view().unwrap().0.as_ptr(), storage);
            assert_eq!(viewer.view().unwrap().0, build_copy(&mesh, lo, hi).verts);
        }
    }

    #[test]
    fn invalid_positions_leave_the_last_complete_mesh_intact() {
        let mut viewer = Stream::Idle;
        let truncated = || MeshUpdate::Positions(Blob(Arc::new(vec![0; 12])));
        assert!(!viewer.apply(truncated()));
        let m = folded_sheet(Vec3::Y);
        let edits = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        assert!(viewer.apply(Stream::Idle.bend(&m, &edits, Vec3::ZERO, Vec3::ONE).unwrap()));
        assert!(!viewer.apply(truncated()));
        assert!(!viewer.apply(MeshUpdate::Begin([0.; 3], [1.0; 3], Blob(Arc::new(vec![0; 68])))));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, Vec3::ZERO, Vec3::ONE).verts);
    }
}
