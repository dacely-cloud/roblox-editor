//! Editable triangle meshes in a playtest with a separate rendering worker.
//! A complete corner list establishes the same fixed bounds as native play.
//! Each later packet replaces all positions, so several edits can arrive
//! between draws and a hidden mesh can be shown again without a resync.

use super::{build_copy, em, live, norm_box, Mesh, Vec3};
use crate::gui::link::Blob;
use roblox_editor_render::render::Vertex;
use std::sync::Arc;

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(crate) enum MeshUpdate {
    Begin([f32; 3], Blob),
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

fn surface(m: &Mesh, centre: Vec3, extent: Vec3) -> MeshUpdate {
    let corners = m.corners();
    let mut tinted = false;
    let mut bytes = Vec::with_capacity(corners.len() * size_of::<ShadedCorner>());
    for (p, n, _, rgba) in corners {
        let color = rgba.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        tinted |= color != [255; 4];
        let v = ShadedCorner {
            position: ((p - centre) / extent).to_array(),
            normal: (n.try_normalize().unwrap_or(Vec3::Y) * extent).to_array(),
            color,
        };
        bytes.extend_from_slice(bytemuck::bytes_of(&v));
    }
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
    Shading,
    Restart,
    Viewing(Vec<Vertex>, Vec3),
}

impl Stream {
    pub(super) fn bend(&mut self, m: &Mesh, edits: &em::Journal, lo: Vec3, hi: Vec3) -> Option<MeshUpdate> {
        if edits.layout || !edits.uvs.is_empty() || m.skinned() {
            *self = Self::Idle;
            return None;
        }
        let (centre, extent) = norm_box(lo, hi);
        match self {
            Self::Rebuild => None,
            Self::Shading => Some(surface(m, centre, extent)),
            Self::Sending(ids) if edits.colors.is_empty() && edits.normals.is_empty() => {
                let mut bytes = Vec::with_capacity(ids.len() * size_of::<[f32; 3]>());
                for id in ids {
                    let p = (m.pos(*id).unwrap_or(Vec3::ZERO) - centre) / extent;
                    bytes.extend_from_slice(bytemuck::bytes_of(&p.to_array()));
                }
                Some(MeshUpdate::Positions(Blob(Arc::new(bytes))))
            }
            Self::Sending(_) => {
                *self = Self::Shading;
                Some(surface(m, centre, extent))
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
                    Self::Shading
                };
                let bytes = bytemuck::cast_slice(&copy.verts).to_vec();
                Some(MeshUpdate::Begin(extent.to_array(), Blob(Arc::new(bytes))))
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
            MeshUpdate::Begin(extent, Blob(bytes)) => {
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
                for (v, p) in vertices.iter_mut().zip(bytes.chunks_exact(stride)) {
                    v.pos = bytemuck::pod_read_unaligned(p);
                }
            }
            MeshUpdate::Shaded(tinted, Blob(bytes)) => {
                let Self::Viewing(vertices, _) = self else { return false };
                let stride = size_of::<ShadedCorner>();
                if bytes.len() != vertices.len() * stride {
                    return false;
                }
                for (v, packed) in vertices.iter_mut().zip(bytes.chunks_exact(stride)) {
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
            if matches!(x.stream, Stream::Sending(_) | Stream::Shading) {
                x.stream = Stream::Restart;
                l.changed.insert(x.em);
            }
        }
    });
}

pub(crate) fn put_stream(id: &str, update: MeshUpdate) {
    live(|l| {
        let Some(x) = l.by_id.get_mut(id) else { return };
        let begin = matches!(update, MeshUpdate::Begin(..));
        if !x.stream.apply(update) {
            return;
        }
        if begin {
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
    fn changes_to_layout_or_uvs_require_a_new_base() {
        let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
        let m = folded_sheet(Vec3::Z);
        let positions = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        let mut sender = Stream::Idle;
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
            assert!(matches!(
                sender.bend(&m, &positions, lo, hi),
                Some(MeshUpdate::Begin(..))
            ));
            assert!(sender.bend(&m, &edit, lo, hi).is_none());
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
        assert!(!viewer.apply(MeshUpdate::Begin([1.0; 3], Blob(Arc::new(vec![0; 68])))));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, Vec3::ZERO, Vec3::ONE).verts);
    }
}
