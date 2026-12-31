use super::*;
use crate::physics_mesh::{encode_block, encode_hulls, FIDELITY_HULL, FIDELITY_PRECISE};
use rbx_dom_weak::{types::Vector3, InstanceBuilder};
use std::io::Write;

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(offset..)?.first_chunk().copied()?))
}

fn studio_frame(blob: &[u8]) -> Vec<u8> {
    let frame = &blob[12..];
    let size = zstd::zstd_safe::get_frame_content_size(frame)
        .unwrap()
        .expect("Studio must be able to size its decompression buffer");
    let raw = zstd::bulk::decompress(frame, size as usize).unwrap();
    assert_eq!(raw.len() as u64, size);
    raw
}

#[test]
fn matches_studio_first_edge_and_branch_order() {
    // Connectivity of a 13-corner hull from Studio's R15-plus.rbxm.
    // Use vertex labels as coordinates. Compare the actual bitstream, not
    // our point-only decoder, which also accepted the wrong starting edge.
    let verts: Vec<_> = (0..13).map(|i| Vec3::splat(i as f32)).collect();
    let faces = vec![
        [0, 1, 2],
        [2, 3, 0],
        [2, 4, 3],
        [2, 5, 4],
        [2, 1, 5],
        [1, 6, 5],
        [1, 7, 6],
        [1, 8, 7],
        [1, 9, 8],
        [1, 10, 9],
        [1, 0, 10],
        [0, 3, 10],
        [3, 11, 10],
        [3, 12, 11],
        [3, 4, 12],
        [4, 6, 12],
        [4, 5, 6],
        [6, 7, 12],
        [7, 8, 12],
        [8, 11, 12],
        [8, 9, 11],
        [9, 10, 11],
    ];
    let hull = CanonicalHull {
        verts: verts.clone(),
        faces,
    };
    let raw = studio_frame(&encode_canonical(FIDELITY_HULL, &mut [hull]).unwrap());
    // CCCRCCCCCRRCCRSERRLRE, including a split and a partial final word.
    assert_eq!(u32_at(&raw, 24).unwrap(), 43);
    assert_eq!(u32_at(&raw, 60).unwrap(), 0x1416_967b);
    assert_eq!(u32_at(&raw, 64).unwrap(), 0x3af);
    assert_eq!(read_hulls(&raw).unwrap().1, [verts]);
}

fn cube() -> Vec<Vec3> {
    (0..8)
        .map(|i| {
            let side = |bit| if i & bit == 0 { -1.0 } else { 1.0 };
            Vec3::new(side(1), side(2), side(4))
        })
        .collect()
}

#[test]
fn rebuilds_non_manifold_faces_without_losing_a_thin_bevel() {
    let mut verts = cube();
    let tip = Vec3::new(0.0, 1.0 + f32::EPSILON, 0.0);
    verts.push(tip);
    let broken = CanonicalHull {
        verts,
        faces: vec![[0, 1, 2]; 14],
    };
    let raw = studio_frame(&encode_canonical(FIDELITY_HULL, &mut [broken]).unwrap());
    assert_eq!(u32_at(&raw, 8).unwrap(), 14);
    assert_eq!(u32_at(&raw, 24).unwrap(), 27);
    assert!(read_hulls(&raw).unwrap().1[0].contains(&tip));
}

fn old_blob(blob: &[u8], missing_faces: bool) -> Vec<u8> {
    let mut raw = studio_frame(blob);
    if missing_faces {
        // The retired fallback for one cube wrote five C's and one E.
        raw[24..28].copy_from_slice(&8u32.to_le_bytes());
        raw[60..64].copy_from_slice(&7u32.to_le_bytes());
    }
    let old = blob[..12].to_vec();
    // The retired encoder streamed, so its frames do not tell their size.
    let mut frame = zstd::stream::Encoder::new(old, 3).unwrap();
    frame.write_all(&raw).unwrap();
    let old = frame.finish().unwrap();
    assert!(legacy(&old));
    old
}

#[test]
fn upgrades_shared_old_hulls_once_without_changing_part_properties() {
    let native = encode_hulls(FIDELITY_HULL, &[cube()]).unwrap();
    let broken = old_blob(&native, true);
    let offset_cube = cube().into_iter().map(|p| p + Vec3::X * 4.0).collect();
    let pair = encode_hulls(FIDELITY_PRECISE, &[cube(), offset_cube]).unwrap();
    let old_pair = old_blob(&pair, false);
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let key = ustr("PhysicalConfigData");
    let insert = |dom: &mut WeakDom, data: &[u8], solid: bool| {
        dom.insert(
            dom.root_ref(),
            InstanceBuilder::new("MeshPart")
                .with_property(key, SharedString::new(data.to_vec()))
                .with_property("InitialSize", Vector3::new(2.0, 2.0, 2.0))
                .with_property("Size", Vector3::new(8.0, 4.0, 3.0))
                .with_property("UnscaledVolume", 8.0f32)
                .with_property("CanCollide", solid)
                .with_property("CanQuery", solid)
                .with_property("CanTouch", solid),
        )
    };
    let a = insert(&mut dom, &broken, true);
    let b = insert(&mut dom, &broken, false);
    let c = insert(&mut dom, &old_pair, true);
    insert(&mut dom, &native, true);
    insert(&mut dom, &encode_block(), false);
    let before = dom.clone();
    assert_eq!(upgrade_legacy_collisions(&mut dom).unwrap(), 3);
    assert_eq!(upgrade_legacy_collisions(&mut dom).unwrap(), 0);
    for inst in before.descendants() {
        let id = inst.referent();
        let after = &dom.get_by_ref(id).unwrap().properties;
        for (k, v) in &inst.properties {
            if *k != key || ![a, b, c].contains(&id) {
                assert_eq!(after.get(k), Some(v));
            }
        }
    }
    let data = |id| match &dom.get_by_ref(id).unwrap().properties[&key] {
        Variant::SharedString(s) => s.data(),
        _ => panic!("lost PhysicalConfigData"),
    };
    assert_eq!(data(a), data(b));
    let raw = studio_frame(data(a));
    assert_eq!(u32_at(&raw, 24).unwrap(), 23);
    assert_eq!(data(c)[10], 3);
    let (_, repaired) = read_hulls(&studio_frame(data(c))).unwrap();
    let (_, original) = read_hulls(&studio_frame(&pair)).unwrap();
    assert_eq!(repaired.len(), 2);
    for (old, new) in original.iter().zip(&repaired) {
        assert_eq!(old.len(), new.len());
        assert!(old.iter().all(|v| new.contains(v)));
    }
}
