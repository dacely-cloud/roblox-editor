//! A streamed edit should reproduce a fresh upload, including corners on UV seams.

use super::{build_copy, em, lock, patch_copy, with, DensePatch, Mesh, Vec2, Vec3};
use mlua::{Lua, MultiValue, Value};
use roblox_editor_core::mesh::MeshData;

#[test]
fn retargeting_releases_only_the_last_user_of_a_snapshot() {
    use super::{Live, LiveSet, LiveUsers, MESH_PREFIX, Ref};
    let mut registry = LiveSet::default();
    let a = Ref::new();
    let b = Ref::new();
    let id = format!("{MESH_PREFIX}mesh/1@1");
    let other = format!("{MESH_PREFIX}mesh/2@1");
    let mut users = LiveUsers::default();
    registry.by_id.insert(id.clone(), Live {
        em: Ref::new(), lo: Vec3::ZERO, hi: Vec3::ONE, moved_rebuild: false, edits_at: 0, skinned: false,
        copy: None, stream: Default::default(), users: Default::default(), skin_ids: None, bytes_stale: false,
    });
    users.assign(&mut registry, a, Some(&id));
    users.assign(&mut registry, b, Some(&id));
    users.set(b, Some(&id)); // unchanged id, no registry mutation
    users.assign(&mut registry, a, Some(&other));
    assert_eq!(registry.by_id[&id].users.len(), 1);
    assert!(registry.released.is_empty());
    let mut second = LiveUsers::default();
    second.assign(&mut registry, b, Some(&id));
    users.assign(&mut registry, b, None);
    assert!(registry.released.is_empty());
    assert_eq!(registry.by_id[&id].parts(), [b]);
    second.assign(&mut registry, b, None);
    assert_eq!(registry.released, [id.clone()]);
    assert!(users.0.is_empty());

    registry.released.clear();
    registry.by_id.get_mut(&id).unwrap().skinned = true;
    for _ in 0..32 {
        users.assign(&mut registry, a, Some(&id));
        users.assign(&mut registry, a, None);
    }
    assert!(registry.released.is_empty(), "pooled file snapshots survive visibility changes");
    registry.by_id.get_mut(&id).unwrap().skinned = false;
    users.assign(&mut registry, a, Some(&id));
    users.assign(&mut registry, b, Some(&id));
    let other_part = Ref::new();
    users.remap(&mut registry, &[(a, b), (b, other_part)].into_iter().collect());
    assert_eq!(registry.by_id[&id].users, [(b, 1), (other_part, 1)].into_iter().collect());
    let last = registry.by_id.remove(&id).unwrap();
    registry.frozen.insert(id.clone(), last.users.values().sum());
    users.remap(&mut registry, &[(b, a)].into_iter().collect());
    assert_eq!(registry.frozen[&id], 1);
    users.assign(&mut registry, b, Some(&id));
    users.assign(&mut registry, a, None);
    assert!(registry.released.is_empty());
    users.remap(&mut registry, &Default::default());
    assert_eq!(registry.released, [id]);
    assert!(registry.frozen.is_empty());
    assert!(users.0.is_empty());
}

#[test]
fn full_rebuild_drops_missing_mesh_parts_without_a_removal_event() {
    use super::{LiveUsers, Ref};
    use roblox_editor_render::scene::{Scene, SceneChanges};
    let mut doc = roblox_editor_core::doc::Document::new_place();
    let present = doc.insert(doc.default_parent(), rbx_dom_weak::InstanceBuilder::new("MeshPart"));
    let gone = Ref::new();
    let mut scene = Scene::default();
    scene.sync(&mut doc);
    let mut users = LiveUsers::default();
    let key = format!("{}/test/{gone:?}", super::MESH_PREFIX);
    users.0.insert(present, key.clone());
    users.0.insert(gone, key);
    users.sync(&scene, &SceneChanges { full: true, ..Default::default() });
    assert_eq!(users.0.keys().copied().collect::<Vec<_>>(), [present]);
    users.sync(&scene, &SceneChanges { removed: vec![present], ..Default::default() });
    assert!(users.0.is_empty());
}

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

fn folded_fan() -> (Mesh, [Vec3; 5], [u64; 5]) {
    let mut mesh = Mesh::default();
    let points = [Vec3::ZERO, Vec3::X * 0.7, Vec3::Y, Vec3::ONE, Vec3::new(-0.2, 0.3, 0.7)];
    let ids = points.map(|p| mesh.add_vertex(p));
    for triangle in [[0, 1, 2], [0, 2, 3], [0, 3, 4]] {
        mesh.add_face(&triangle.map(|i| ids[i])).unwrap();
    }
    (mesh, points, ids)
}

#[test]
fn a_dense_prefix_keeps_the_rest_of_the_mesh_and_its_normals() {
    let (mut mesh, points, ids) = folded_fan();
    let (lo, hi) = (-Vec3::ONE, Vec3::splat(2.0));
    let mut copy = build_copy(&mesh, lo, hi);
    let mut edits = em::Journal { verts: vec![ids[0]], ..Default::default() };
    assert!(!DensePatch::applies(&copy, &edits));
    edits.verts.push(ids[1]);
    assert!(DensePatch::applies(&copy, &edits));
    for offset in [Vec3::Z, Vec3::ZERO] {
        mesh.set_wrap_positions(&[points[0] + offset, points[1] + offset], Vec3::ZERO);
        DensePatch::read(&mut copy, &mesh, &edits);
        DensePatch::write(&mut copy, lo, hi);
        assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);
    }
}

#[test]
fn dense_batches_match_fresh_uploads_across_collapsed_faces_and_tint_changes() {
    let lua = Lua::new();
    let (mut mesh, points, ids) = folded_fan();
    let (lo, hi) = (-Vec3::ONE, Vec3::new(1.5, 2.0, 3.0));
    let mut copy = build_copy(&mesh, lo, hi);
    let color = mesh.colors.ids()[0];
    let edits = em::Journal { verts: ids.to_vec(), colors: vec![color, color], ..Default::default() };
    for (positions, rgb, alpha) in [
        (points, [0.15, 0.8, 0.7], 0.6),
        ([Vec3::ZERO; 5], [1.0; 3], 0.0),
        (points.map(|p| p * 1.3 + Vec3::Y), [1.0; 3], 1.0),
    ] {
        mesh.set_wrap_positions(&positions, Vec3::ZERO);
        assert!(mesh.set_color_rgb(color as f64, rgb));
        let args = MultiValue::from_iter([Value::Nil, Value::Number(color as f64), Value::Number(alpha)]);
        em::call(&lua, &mut mesh, "SetColorAlpha", &args).unwrap();
        assert!(DensePatch::applies(&copy, &edits));
        DensePatch::read(&mut copy, &mesh, &edits);
        let fresh = build_copy(&mesh, lo, hi);
        // A worker can start the next edit as soon as the snapshot is read.
        mesh.set_wrap_positions(&[Vec3::Z; 5], Vec3::ZERO);
        DensePatch::write(&mut copy, lo, hi);
        assert_eq!(copy.verts, fresh.verts);
        assert_eq!(copy.tint, fresh.tint);
    }
}

#[test]
fn sparse_edits_between_dense_batches_preserve_shared_normals_and_colors() {
    let (mut mesh, mut points, ids) = folded_fan();
    let (lo, hi) = (-Vec3::ONE, Vec3::ONE);
    let mut copy = build_copy(&mesh, lo, hi);
    let color = mesh.colors.ids()[0];
    let full = em::Journal { verts: ids.to_vec(), colors: vec![color], ..Default::default() };
    assert!(mesh.set_color_rgb(color as f64, [0.7; 3]));
    DensePatch::read(&mut copy, &mesh, &full);
    DensePatch::write(&mut copy, lo, hi);

    let paint = em::Journal { colors: vec![color, color], ..Default::default() };
    assert!(mesh.set_color_rgb(color as f64, [0.3; 3]));
    assert!(!DensePatch::applies(&copy, &paint));
    assert!(patch_copy(&mesh, &mut copy, &paint, lo, hi).is_some());
    assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);

    // Only the first triangle moves. Its shared centre normal changes
    // on all three, including the last triangle's first corner.
    points[1] += Vec3::Z;
    mesh.set_wrap_positions(&points, Vec3::ZERO);
    let bend = em::Journal { verts: vec![ids[1]], ..Default::default() };
    let runs = patch_copy(&mesh, &mut copy, &bend, lo, hi).unwrap();
    assert!(runs.iter().any(|&(a, b)| a <= 6 && 6 <= b));
    assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);

    mesh.set_wrap_positions(&points, Vec3::Y);
    DensePatch::read(&mut copy, &mesh, &full);
    DensePatch::write(&mut copy, lo, hi);
    assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);
}

#[test]
fn dense_batches_preserve_uv_seams_and_honor_normal_resets() {
    let lua = Lua::new();
    let mut mesh = folded_sheet(Vec3::Z);
    let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
    let mut copy = build_copy(&mesh, lo, hi);
    let uv = mesh.uvs.ids()[1];
    let normal = mesh.normals.ids()[0];
    let mut edits = em::Journal { verts: mesh.verts.ids(), uvs: vec![uv], ..Default::default() };
    let value = lua.create_userdata(crate::ltypes::LVector2(Vec2::splat(0.4))).unwrap();
    let args = MultiValue::from_iter([Value::Nil, Value::Number(uv as f64), Value::UserData(value)]);
    em::call(&lua, &mut mesh, "SetUV", &args).unwrap();
    mesh.set_wrap_positions(&[Vec3::Z * 0.25], Vec3::ZERO);
    for reset in [false, true] {
        if reset {
            let args = MultiValue::from_iter([Value::Nil, Value::Number(normal as f64)]);
            em::call(&lua, &mut mesh, "ResetNormal", &args).unwrap();
            edits.normals.push(normal);
            edits.uvs.clear();
        }
        assert!(DensePatch::applies(&copy, &edits));
        DensePatch::read(&mut copy, &mesh, &edits);
        DensePatch::write(&mut copy, lo, hi);
        assert_eq!(copy.verts, build_copy(&mesh, lo, hi).verts);
        assert_eq!(copy.fixed_normals, !reset);
    }
}

#[test]
fn a_failed_face_batch_shows_the_faces_it_changed_before_the_error() {
    use crate::runtime::{RunMode, Runtime, World};
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(roblox_editor_core::doc::Document::new_place(), RunMode::Run));
    rt.bind_globals().unwrap();
    let (made, write): (Value, mlua::Function) = rt
        .lua
        .load(
            r#"
            local mesh = game:GetService("AssetService"):CreateEditableMesh()
            local A = Enum.MeshAttribute
            local v = mesh:BatchAdd(A.Vertex, { Vector3.zero, Vector3.xAxis, Vector3.yAxis })
            local face = mesh:BatchAdd(A.Face, { v })[1]
            local uv = mesh:AddUV(Vector2.one)
            return mesh, function(nothing)
                if nothing then
                    assert(not pcall(function() mesh:BatchSetFaceAttributes({ 5 }, { { uv, uv, uv } }) end))
                    return
                end
                assert(not pcall(function() mesh:BatchSetFaceAttributes({ face, 5 }, { { uv, uv, uv }, { uv, uv, uv } }) end))
                assert(mesh:GetFaceUVs(face)[1] == uv)
            end
            "#,
        )
        .eval()
        .unwrap();
    let made = crate::runtime::opt_inst(&made).unwrap();
    let mesh = with(|s| s.meshes.get(&made).cloned()).unwrap();
    {
        let mut mesh = lock(&mesh);
        mesh.live = true;
        mesh.journal = Default::default();
    }
    write.call::<()>(true).unwrap();
    assert!(lock(&mesh).journal.is_empty(), "nothing changed, nothing to draw again");
    write.call::<()>(()).unwrap();
    assert!(lock(&mesh).journal.layout);
}
