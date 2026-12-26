//! A streamed edit should reproduce a fresh upload, including corners on UV seams.

use super::{build_copy, em, patch_copy, Mesh, Vec2, Vec3};
use roblox_editor_core::mesh::MeshData;

pub(super) fn folded_sheet(normal: Vec3) -> Mesh {
    Mesh::from_mesh_data(&MeshData {
        positions: vec![Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Y, Vec3::X, Vec3::ONE],
        normals: vec![normal; 6],
        uvs: vec![Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::X, Vec2::Y, Vec2::ONE],
        colors: vec![],
        colors_tint: true,
        projection_tags: vec![],
        min: Vec3::ZERO,
        max: Vec3::ONE,
        skin: None,
    })
}

#[test]
fn moving_authored_vertices_preserves_attributes_and_coalesces_shared_corners() {
    let mut mesh = folded_sheet(Vec3::Z);
    let (lo, hi) = (-Vec3::ONE, Vec3::splat(2.0));
    let mut copy = build_copy(&mesh, lo, hi);
    assert!(copy.fixed_normals);
    let ids = mesh.verts.ids();
    let edits = em::Journal { verts: vec![ids[2], ids[1], ids[2]], ..Default::default() };
    mesh.set_wrap_positions(&[Vec3::ZERO, Vec3::X * 1.5, Vec3::Y * 0.75], Vec3::ZERO);
    assert_eq!(patch_copy(&mesh, &mut copy, &edits, lo, hi), Some(vec![(1, 4)]));
    assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);
}

#[test]
fn degenerate_and_reset_normals_still_follow_the_face() {
    let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
    let mut mesh = folded_sheet(Vec3::ZERO);
    let mut copy = build_copy(&mesh, lo, hi);
    assert!(!copy.fixed_normals);
    let mut reset = build_copy(&folded_sheet(Vec3::Z), lo, hi);
    let normals = em::Journal { normals: mesh.normals.ids(), ..Default::default() };
    assert!(patch_copy(&mesh, &mut reset, &normals, lo, hi).is_some());
    assert!(!reset.fixed_normals);
    let edits = em::Journal { verts: vec![mesh.verts.ids()[0]], ..Default::default() };
    mesh.set_wrap_positions(&[Vec3::Z], Vec3::ZERO);
    for target in [&mut copy, &mut reset] {
        assert!(patch_copy(&mesh, target, &edits, lo, hi).is_some());
        assert_eq!(target.verts, build_copy(&mesh, lo, hi).verts);
    }
}
