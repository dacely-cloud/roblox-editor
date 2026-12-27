use super::*;

#[test]
fn rain_requires_active_weather() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let ws = service(&mut dom, "Workspace");
    assert_eq!(weather(&dom, ws), None);
    finish::set(&mut dom, ws, "Rain", Some(Variant::Float64(1.0)));
    assert!(weather(&dom, ws).is_some());
    finish::set(&mut dom, ws, "Wet", Some(Variant::Float64(0.0)));
    assert_eq!(weather(&dom, ws), None);
}

use crate::embedded_assets::pack::{file_mesh, pack, studio_copy, studio_file, Options};

fn fixture() -> (WeakDom, Vec<Source>) {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let ws = service(&mut dom, "Workspace");
    finish::set(&mut dom, ws, "Rain", Some(Variant::Float64(1.0)));
    finish::set(&mut dom, ws, "Wet", Some(Variant::Float64(0.85)));
    let id = 8_800_123_456_789_012;
    for z in [-4.0, 4.0] {
        dom.insert(
            ws,
            InstanceBuilder::new("MeshPart")
                .with_property("MeshContent", Content::from_uri(format!("rbxassetid://{id}")))
                .with_property("Anchored", true)
                .with_property("Size", rv3(Vec3::new(12.0, 0.25, 8.0)))
                .with_property(
                    "CFrame",
                    Xform {
                        pos: Vec3::Z * z,
                        rot: Mat3::IDENTITY,
                    }
                    .to_cframe(),
                ),
        );
    }
    let points = [
        Vec3::new(-6.0, 0.125, -4.0),
        Vec3::new(-6.0, 0.125, 4.0),
        Vec3::new(6.0, 0.125, 4.0),
        Vec3::new(6.0, 0.125, -4.0),
    ];
    let mut positions: Vec<_> = [0, 1, 2, 0, 2, 3].map(|i| points[i]).into();
    positions.extend([0, 2, 1, 0, 3, 2].map(|i| points[i] - Vec3::Y * 0.25));
    let mesh = MeshData {
        uvs: positions.iter().map(|p| glam::Vec2::new(p.x, p.z)).collect(),
        normals: positions.iter().map(|p| Vec3::Y * p.y.signum()).collect(),
        positions,
        min: Vec3::new(-6.0, -0.125, -4.0),
        max: Vec3::new(6.0, 0.125, 4.0),
        colors: Vec::new(),
        colors_tint: false,
        skin: None,
        projection_tags: Vec::new(),
    };
    let sources = vec![Source {
        id,
        kind: SourceKind::Mesh,
        input: Input::Bytes(file_mesh(&mesh)),
        priority: 0,
        max_size: None,
    }];
    (dom, sources)
}

#[test]
fn wet_files_survive_both_exports_and_are_replaced_on_save() {
    let (mut dom, mut sources) = fixture();
    let ids = prepare_wet_covers(&mut dom, &mut sources);
    assert_eq!(ids.len(), 2, "same source on adjacent tiles must have two distinct masks");
    assert_eq!(sources.len(), 3);
    let files: Vec<_> = sources.iter().map(|s| studio_file(s).unwrap().unwrap()).collect();
    for file in &files[1..] {
        let mesh = crate::mesh::parse(&file.bytes).unwrap();
        assert!(mesh.colors_tint);
        assert!(mesh.colors.iter().any(|c| c.w < 0.8));
        assert!(mesh.colors.iter().any(|c| c.w == 1.0));
        assert!(mesh.colors.iter().all(|c| c.truncate() == Vec3::ONE));
        for (point, uv) in mesh.positions.iter().zip(mesh.uvs) {
            assert_eq!(point.x, uv.x);
            assert_eq!(point.z, uv.y);
        }
    }
    let options = Options {
        loader: false,
        ..Options::default()
    };
    let report = pack(&mut dom, sources.clone(), &options, None).unwrap();
    assert!(report.missing.is_empty() && report.heavy.is_empty());
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    dom = crate::doc::Document::decode(&bytes).unwrap();
    for entry in entries(&dom) {
        let file = files.iter().find(|file| file.id == entry.id).unwrap();
        assert_eq!(payload(entry.module).unwrap().as_slice(), file.bytes.as_slice());
    }
    assert_eq!(prepare_wet_covers(&mut dom, &mut sources), ids);
    assert_eq!(sources.len(), 3);
    assert!(studio_copy(&mut dom, &files).is_empty());
    let count = dom
        .descendants()
        .filter(|p| {
            attribute(p, MARK) == Some(&Variant::Bool(true))
                && finish::uri(p, ["MeshContent", "MeshId"]).is_some_and(|s| s.starts_with("rbxasset://nexa/"))
        })
        .count();
    assert_eq!(count, 2);
    assert_eq!(prepare_wet_covers(&mut dom, &mut sources), ids);
    assert_eq!(sources.len(), 3);
    let ws = find(&dom, "Workspace").unwrap();
    finish::set(&mut dom, ws, "Wet", Some(Variant::Float64(0.0)));
    assert!(prepare_wet_covers(&mut dom, &mut sources).is_empty());
    assert_eq!(sources.len(), 1);
    assert!(!dom.descendants().any(|o| o.name == FOLDER || attribute(o, LINK).is_some()));
}

#[test]
fn author_settings_shelter_and_steep_ground_suppress_pooling() {
    for (key, value) in [
        ("Puddle", Variant::Bool(false)),
        ("Puddle", Variant::Bool(true)),
        ("NoMirror", Variant::Bool(true)),
        ("Gloss", Variant::Float64(0.0)),
        ("Puddles", Variant::Bool(false)),
        ("Waves", Variant::Bool(true)),
    ] {
        let (mut dom, mut sources) = fixture();
        let ws = find(&dom, "Workspace").unwrap();
        for part in dom.get_by_ref(ws).unwrap().children().to_vec() {
            finish::set(&mut dom, part, key, Some(value.clone()));
        }
        assert!(prepare_wet_covers(&mut dom, &mut sources).is_empty(), "{key}");
        assert!(dom
            .descendants()
            .filter(|o| o.class == "MeshPart")
            .all(|p| attribute(p, key) == Some(&value)));
    }
    let (mut dom, mut sources) = fixture();
    let ws = find(&dom, "Workspace").unwrap();
    let roof = dom.insert(
        ws,
        InstanceBuilder::new("Part")
            .with_property("Anchored", true)
            .with_property("Size", rv3(Vec3::new(30.0, 1.0, 30.0)))
            .with_property(
                "CFrame",
                Xform {
                    pos: Vec3::Y * 8.0,
                    rot: Mat3::IDENTITY,
                }
                .to_cframe(),
            ),
    );
    assert!(prepare_wet_covers(&mut dom, &mut sources).is_empty());
    dom.destroy(roof);
    assert_eq!(prepare_wet_covers(&mut dom, &mut sources).len(), 2);
    let rotated = Xform {
        pos: Vec3::ZERO,
        rot: Mat3::from_rotation_z(0.3),
    };
    for part in dom.get_by_ref(ws).unwrap().children().to_vec() {
        dom.get_by_ref_mut(part)
            .unwrap()
            .properties
            .insert("CFrame".into(), Variant::CFrame(rotated.to_cframe()));
    }
    assert!(prepare_wet_covers(&mut dom, &mut sources).is_empty());
    assert_eq!(sources.len(), 1);
}

#[test]
fn shared_grid_flows_across_tile_boundaries_and_drains_at_a_hole() {
    let build = |hole| {
        let mut grid = grid::Grid::default();
        for x in -8..8 {
            for z in -8..8 {
                if hole && x == 0 && z == 0 {
                    continue;
                }
                let p = |x: i32, z: i32| Vec3::new(x as f32, (x.abs() + z.abs()) as f32 * 0.05, z as f32);
                let [a, b, c, d] = [p(x, z), p(x, z + 1), p(x + 1, z + 1), p(x + 1, z)];
                grid.add([a, b, c]).unwrap();
                grid.add([a, c, d]).unwrap();
            }
        }
        grid.fill(1.0);
        grid
    };
    let connected = build(false);
    let hole = build(true);
    let edge = Vec3::new(0.0, 0.025, 0.5);
    assert!(connected.sample(edge) > 0.8);
    assert_eq!(hole.sample(edge), 0.0);
}
