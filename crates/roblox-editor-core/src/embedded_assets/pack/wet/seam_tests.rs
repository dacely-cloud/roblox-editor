use super::*;

fn wall(bottom: f32, top: [f32; 2], reverse: bool) -> [[Vec3; 3]; 4] {
    let row = |l, r| [Vec3::new(0.0, l, 0.0), Vec3::new(1.0, r, 0.0)];
    let [a, b] = row(bottom, bottom);
    let [c, d] = row(0.5, 0.5);
    let [e, f] = row(top[0], top[1]);
    let faces = [[a, b, c], [b, d, c], [c, d, e], [d, f, e]];
    if reverse {
        faces.map(|[x, y, z]| [y, x, z])
    } else {
        faces
    }
}

fn exposed(side: &[[Vec3; 3]], opposite: &[[Vec3; 3]], normal: Vec3) -> Option<MeshData> {
    let owner = Ref::new();
    let mut seams = Seams::default();
    seams.add(owner, side);
    seams.add(Ref::new(), opposite);
    let mut writer = Writer::default();
    for &triangle in side {
        let corners = triangle.map(|p| Vertex {
            p,
            n: normal,
            uv: p.truncate(),
            rgb: Vec3::new(p.x, 0.5, 1.0),
            water: 0.0,
        });
        writer.wall(corners, Vec3::X, Vec3::Y, seams.clip(owner, triangle));
    }
    Some(crate::mesh::parse(&writer.finish()?.bytes).unwrap())
}

#[test]
fn crossing_profiles_keep_only_the_two_exposed_wedges() {
    let step = 1.0 / 64.0;
    let a = wall(0.0, [1.0 - step, 1.0], false);
    let b = wall(0.0, [1.0, 1.0 - step], true);
    for (side, opposite, normal) in [(&a, &b, Vec3::Z), (&b, &a, Vec3::NEG_Z)] {
        let mesh = exposed(side, opposite, normal).unwrap();
        let mut area = 0.0;
        for t in mesh.positions.chunks_exact(3) {
            let signed = (t[1] - t[0]).cross(t[2] - t[0]).dot(normal) * 0.5;
            assert!(signed > 0.0);
            area += signed;
        }
        // Each side has a triangular lip half a stud wide and one step high.
        assert!((area - step * 0.25).abs() < 1e-6);
        for (i, &p) in mesh.positions.iter().enumerate() {
            assert!((p.x - 0.5) * normal.z >= 0.0 && p.y >= 1.0 - step);
            assert_eq!(mesh.normals[i], normal);
            assert_eq!(mesh.uvs[i], p.truncate());
            assert_eq!(mesh.colors[i].w, 1.0);
            assert!((mesh.colors[i].x - p.x).abs() <= 0.5 / 255.0 + f32::EPSILON);
        }
    }
}

#[test]
fn matching_tops_leave_only_the_exposed_lower_edge() {
    let step = 1.0 / 64.0;
    let a = wall(-step, [0.9, 1.0], false);
    let b = wall(0.0, [0.9, 1.0], true);
    let mesh = exposed(&a, &b, Vec3::Z).unwrap();
    assert_eq!(mesh.min, -Vec3::Y * step);
    assert_eq!(mesh.max, Vec3::X);
    assert!(exposed(&b, &a, Vec3::NEG_Z).is_none());
}
