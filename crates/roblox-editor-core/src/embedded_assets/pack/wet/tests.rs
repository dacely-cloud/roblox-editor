use super::*;
use crate::{doc::vec3_of, math::Xform};
use glam::Mat3;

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
fn opening_matches_resident_water_to_its_original_tile_only() {
    use crate::embedded_assets::wet::collect_preview;
    use std::sync::Arc;

    let (mut dom, mut sources) = fixture();
    let ws = find(&dom, "Workspace").unwrap();
    finish::set(&mut dom, ws, "NexaSurfaceReflections", Some(Variant::Bool(true)));
    let covers = prepare_wet_covers(&mut dom, &mut sources);
    let options = Options { loader: false, ..Options::default() };
    pack(&mut dom, sources, &options, None).unwrap();
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    let mut dom = crate::doc::Document::decode(&bytes).unwrap();
    let ws = find(&dom, "Workspace").unwrap();
    let files: HashMap<_, _> = entries(&dom).into_iter()
        .map(|entry| (entry.id, Arc::new(payload(entry.module).unwrap()))).collect();
    let resident = |id| files.get(&id).cloned();
    let read = |tree: &WeakDom| collect_preview(tree, resident).unwrap_or_default();

    let found = read(&dom);
    assert_eq!(found.len(), 2);
    assert_eq!(found.values().copied().collect::<HashSet<_>>().len(), 2);
    for (&source, &cover) in &found {
        assert_eq!(text(dom.get_by_ref(source).unwrap(), LINK), Some(dom.get_by_ref(cover).unwrap().name.as_str()));
        assert!(text(dom.get_by_ref(cover).unwrap(), "NexaWetContact").is_some());
    }
    assert_eq!(collect_preview(&dom, |id| (id != covers[0]).then(|| resident(id)).flatten()).unwrap().len(), 1);
    assert!(collect_preview(&dom, |_| None).unwrap_or_default().is_empty());
    assert!(collect_preview(&dom, |id| {
        let mut file = files.get(&id)?.as_ref().clone();
        *file.last_mut().unwrap() ^= 1;
        Some(Arc::new(file))
    }).unwrap_or_default().is_empty());

    for key in ["Mirrors", "Air", "Puddles", "NexaSurfaceReflections"] {
        finish::set(&mut dom, ws, key, Some(Variant::Bool(false)));
        assert!(read(&dom).is_empty());
        finish::set(&mut dom, ws, key, Some(Variant::Bool(true)));
    }
    // A light finished by hand leaves the rain and its water alone.
    let lighting = service(&mut dom, "Lighting");
    finish::set(&mut dom, lighting, "Finish", Some(Variant::Bool(false)));
    assert_eq!(read(&dom), found);
    let (&tile, &mask) = found.iter().next().unwrap();
    finish::set(&mut dom, tile, "NoMirror", Some(Variant::Bool(true)));
    assert_eq!(read(&dom).len(), 1);
    finish::set(&mut dom, tile, "NoMirror", None);
    finish::set(&mut dom, mask, "NexaWetWindow", Some(Variant::String("companion".into())));
    assert_eq!(read(&dom).len(), 1);
    let other = found.values().copied().find(|&r| r != mask).unwrap();
    let name = dom.get_by_ref(other).unwrap().name.clone();
    finish::set(&mut dom, mask, "NexaWetWindow", Some(Variant::String(name)));
    assert!(read(&dom).is_empty(), "neither member of a Studio split is a full preview");
    finish::set(&mut dom, mask, "NexaWetWindow", None);
    assert_eq!(read(&dom), found);
    dom.get_by_ref_mut(tile).unwrap().properties.insert("CFrame".into(),
        Variant::CFrame(Xform { pos: Vec3::Y, rot: Mat3::IDENTITY }.to_cframe()));
    assert_eq!(read(&dom).len(), 1);
    finish::set(&mut dom, ws, "Wet", Some(Variant::Float64(0.0)));
    assert!(read(&dom).is_empty());
}

#[test]
fn native_contact_matches_placed_studio_caps_across_repacks() {
    let (mut dom, mut sources) = fixture();
    let ws = find(&dom, "Workspace").unwrap();
    let tiles = dom.get_by_ref(ws).unwrap().children().to_vec();
    for &tile in &tiles {
        let source = dom.get_by_ref_mut(tile).unwrap();
        let mut at = Bounds::read(source).unwrap().at;
        at.pos.y = 12.0;
        at.rot = Mat3::from_cols(-Vec3::X, Vec3::Y, -Vec3::Z);
        source.properties.insert("CFrame".into(), Variant::CFrame(at.to_cframe()));
        source.properties.insert("Size".into(), Variant::Vector3(rv3(Vec3::new(12.0, 0.75, 8.0))));
    }
    let contacts = |dom: &WeakDom, studio: bool| {
        let mut maps = Vec::new();
        for &tile in &tiles {
            let source = dom.get_by_ref(tile).unwrap();
            let name = text(source, LINK).unwrap();
            let main = dom.descendants().find(|o| o.name == name).unwrap();
            let target = if studio {
                assert!(attribute(main, "NexaWetContact").is_none());
                let window = text(main, "NexaWetWindow").unwrap();
                dom.descendants().find(|o| o.name == window).unwrap()
            } else {
                assert!(attribute(main, "NexaWetWindow").is_none());
                main
            };
            maps.push(text(target, "NexaWetContact").unwrap().to_owned());
        }
        maps
    };
    let native = prepare_wet_covers(&mut dom, &mut sources);
    assert_eq!(native.len(), tiles.len());
    assert_eq!(sources.len(), 1 + tiles.len());
    let expected = contacts(&dom, false);
    assert!(expected[0] != expected[1]);
    for map in &expected {
        let bytes = crate::embedded_assets::base64_decode(map.as_bytes()).unwrap();
        let raw = zstd::bulk::decompress(&bytes, 1024 * 1024).unwrap();
        assert_eq!(&raw[..4], b"NWC1");
        assert_eq!(f32::from_le_bytes(raw[20..24].try_into().unwrap()), 12.375);
    }
    assert_eq!(prepare_wet_covers(&mut dom, &mut sources), native);
    assert!(contacts(&dom, false) == expected);
    prepare_studio_covers(&mut dom, &mut sources);
    assert!(contacts(&dom, true) == expected);
    assert_eq!(prepare_wet_covers(&mut dom, &mut sources), native);
    assert_eq!(sources.len(), 1 + tiles.len());
    assert!(contacts(&dom, false) == expected);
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
fn studio_shell_and_pool_partition_the_surface_without_moving_uvs_or_collision() {
    let (mut dom, mut sources) = fixture();
    let ws = find(&dom, "Workspace").unwrap();
    let original = dom.get_by_ref(ws).unwrap().children().to_vec();
    let native = prepare_wet_covers(&mut dom, &mut sources);
    assert_eq!(native.len(), 2);
    let bytes = |files: &[Source]| files.iter().map(|s| s.input.read().unwrap().into_owned()).collect::<Vec<_>>();
    let before = bytes(&sources);
    let ids = prepare_studio_covers(&mut dom, &mut sources);
    // Two tops, two caps, one shared body file with two placements.
    assert_eq!(ids.len(), 5);
    assert_eq!(sources.len(), 6);
    let mut body_ids = HashSet::new();
    for &source in &original {
        let base = dom.get_by_ref(source).unwrap();
        assert_eq!(asset_id(finish::uri(base, ["MeshContent", "MeshId"]).unwrap()), Some(sources[0].id));
        let cf = Bounds::read(base).unwrap();
        let name = text(base, LINK).unwrap();
        let dry = dom.descendants().find(|o| o.name == name).unwrap();
        let key = text(dry, "NexaWetWindow").unwrap();
        let water = dom.descendants().find(|o| o.name == key).unwrap();
        assert_eq!(attribute(dry, FILM), Some(&Variant::Bool(true)));
        let body_key = text(dry, BODY).unwrap();
        assert_eq!(body_key, format!("body-{name}"));
        let body = dom.descendants().find(|o| o.name == body_key).unwrap();
        assert!(attribute(body, FILM).is_none() && attribute(water, FILM).is_none());
        assert_eq!(attribute(body, "NexaWetPosition"), Some(&Variant::Vector3(rv3(cf.at.pos))));
        let mut total = 0.0;
        for layer in [dry, water, body] {
            let opaque = layer.referent() == body.referent();
            for flag in ["CanCollide", "CanQuery", "CanTouch"] {
                assert_eq!(layer.properties.get(&flag.into()), Some(&Variant::Bool(false)));
            }
            let file_id = asset_id(finish::uri(layer, ["MeshContent", "MeshId"]).unwrap()).unwrap();
            if opaque {
                body_ids.insert(file_id);
            }
            let file = sources.iter().find(|s| s.id == file_id).unwrap();
            let mesh = crate::mesh::parse(&file.input.read().unwrap()).unwrap();
            let bounds = Bounds::read(layer).unwrap();
            let initial = vec3_of(layer.properties.get(&"InitialSize".into()).cloned()).unwrap();
            let mut area = 0.0;
            for (index, [a, b, c]) in bounds.world(&mesh).into_iter().enumerate() {
                let signed = (b - a).cross(c - a).y * 0.5;
                assert_eq!(signed < 0.0, opaque, "only the underside belongs to this body");
                area += signed.abs();
                for (k, point) in [a, b, c].into_iter().enumerate() {
                    // Bounds::world implicitly recentres. Also apply the saved
                    // transform directly to the FileMesh coordinates. A flat
                    // pool used to get its height offset a second time here.
                    let raw = mesh.positions[index * 3 + k];
                    let placed = bounds.at.apply(raw * (bounds.size / initial));
                    assert!(placed.distance(point) < 0.00001, "raw {placed:?}, fitted {point:?}");
                    let uv = mesh.uvs[index * 3 + k];
                    let local = point - cf.at.pos;
                    assert!((local.x - uv.x).abs() < 0.00001 && (local.z - uv.y).abs() < 0.00001);
                    assert!(
                        (local.y - if opaque { -0.125 } else { 0.125 }).abs() < 0.00001,
                        "{local:?} {signed} {:?} .. {:?}",
                        mesh.min,
                        mesh.max
                    );
                    let amount = mesh.colors.get(index * 3 + k).map_or(0.0, |c| 2.0 * (1.0 - c.w));
                    if opaque {
                        assert_eq!(amount, 0.0);
                    } else if layer.referent() == water.referent() {
                        assert!(amount >= crate::mech::RAIN_CONTOUR - 0.004);
                    } else {
                        assert!(amount <= crate::mech::RAIN_CONTOUR + 0.004);
                    }
                }
            }
            if opaque {
                assert_eq!(area, 96.0);
            } else {
                assert!(area > 0.0 && area < 96.0);
                total += area;
            }
        }
        assert!((total - 96.0f32).abs() < 0.001, "no holes or overlapping faces: {total}");
    }
    assert_eq!(body_ids.len(), 1);
    let studio = bytes(&sources);
    let files: Vec<_> = sources.iter().map(|s| studio_file(s).unwrap().unwrap()).collect();
    assert!(studio_copy(&mut dom, &files).is_empty());
    assert_eq!(prepare_studio_covers(&mut dom, &mut sources), ids);
    assert_eq!(bytes(&sources), studio);
    assert_eq!(prepare_wet_covers(&mut dom, &mut sources), native);
    assert_eq!(
        bytes(&sources),
        before,
        "native assets must survive the Studio round trip byte-for-byte"
    );
    assert!(dom
        .descendants()
        .all(|p| attribute(p, FILM).is_none() && attribute(p, BODY).is_none()));
}

#[test]
fn open_planes_have_film_without_an_opaque_body() {
    let (mut dom, mut sources) = fixture();
    let mut plane = crate::mesh::parse(&sources[0].input.read().unwrap()).unwrap();
    plane.positions.truncate(6);
    sources[0].input = Input::Bytes(file_mesh(&plane));
    assert_eq!(prepare_studio_covers(&mut dom, &mut sources).len(), 4);
    let tops: Vec<_> = dom.descendants().filter(|p| text(p, "NexaWetWindow").is_some()).collect();
    assert_eq!(tops.len(), 2);
    for top in tops {
        assert_eq!(attribute(top, FILM), Some(&Variant::Bool(true)));
        assert!(attribute(top, BODY).is_none());
    }
}

#[test]
fn walls_and_sheltered_top_faces_remain_opaque() {
    let (mut dom, mut sources) = fixture();
    let ws = find(&dom, "Workspace").unwrap();
    let mut slab = crate::mesh::parse(&sources[0].input.read().unwrap()).unwrap();
    for i in [0, 1, 8] {
        slab.positions.push(slab.positions[i]);
        slab.normals.push(Vec3::NEG_X);
        slab.uvs.push(slab.uvs[i]);
    }
    sources[0].input = Input::Bytes(file_mesh(&slab));
    dom.insert(
        ws,
        InstanceBuilder::new("Part")
            .with_property("Anchored", true)
            .with_property("Size", rv3(Vec3::new(1.0, 1.0, 16.0)))
            .with_property(
                "CFrame",
                Xform {
                    pos: Vec3::new(-5.5, 8.0, 0.0),
                    rot: Mat3::IDENTITY,
                }
                .to_cframe(),
            ),
    );
    prepare_studio_covers(&mut dom, &mut sources);
    let bodies: Vec<_> = dom.descendants().filter(|p| p.name.starts_with("body-")).collect();
    assert!(!bodies.is_empty());
    for body in bodies {
        let id = asset_id(finish::uri(body, ["MeshContent", "MeshId"]).unwrap()).unwrap();
        let file = sources.iter().find(|s| s.id == id).unwrap();
        let mesh = crate::mesh::parse(&file.input.read().unwrap()).unwrap();
        assert!(mesh.normals.contains(&Vec3::NEG_X));
        assert!(mesh.normals.contains(&Vec3::NEG_Y));
        assert!(mesh.colors.iter().all(|c| c.w == 1.0));
        let mut sheltered = false;
        for [a, b, c] in Bounds::read(body).unwrap().world(&mesh) {
            if (b - a).cross(c - a).y > 0.0 {
                assert!((a.x + b.x + c.x) / 3.0 < -4.5);
                sheltered = true;
            }
        }
        assert!(sheltered);
    }
}

#[test]
fn reserved_body_id_keeps_the_complete_opaque_shell_and_original_pool() {
    let (mut dom, mut sources) = fixture();
    prepare_studio_covers(&mut dom, &mut sources);
    let body = dom.descendants().find(|p| p.name.starts_with("body-")).unwrap();
    let id = asset_id(finish::uri(body, ["MeshContent", "MeshId"]).unwrap()).unwrap();
    let pools = |dom: &WeakDom| {
        dom.descendants()
            .filter_map(|p| text(p, "NexaWetWindow").map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let expected = pools(&dom);
    let mut authored = sources[0].clone();
    authored.id = id;
    sources.push(authored);
    let ids = prepare_studio_covers(&mut dom, &mut sources);
    assert_eq!(ids.len(), 4);
    assert!(!ids.contains(&id));
    assert_eq!(sources.iter().filter(|s| s.id == id).count(), 1);
    assert_eq!(pools(&dom), expected);
    for p in dom.descendants().filter(|p| text(p, "NexaWetWindow").is_some()) {
        assert!(attribute(p, FILM).is_none() && attribute(p, BODY).is_none());
        let file = sources.iter().find(|s| s.id.to_string() == p.name).unwrap();
        let mesh = crate::mesh::parse(&file.input.read().unwrap()).unwrap();
        assert!(mesh.normals.contains(&Vec3::NEG_Y));
    }
}

#[test]
fn coincident_internal_walls_are_not_visible_below_water() {
    let (mut dom, _) = fixture();
    let ws = service(&mut dom, "Workspace");
    let parts = dom.get_by_ref(ws).unwrap().children();
    let (a, b) = (parts[0], parts[1]);
    let side = [[Vec3::ZERO, Vec3::X, Vec3::Y], [Vec3::X, Vec3::X + Vec3::Y, Vec3::Y]];
    let opposite = side.map(|[x, y, z]| [y, x, z]);
    let mut seams = seams::Seams::default();
    seams.add(a, &side);
    assert!(seams.clip(a, side[0]).is_none());
    seams.add(b, &opposite);
    for (owner, faces) in [(a, side), (b, opposite)] {
        for face in faces {
            let cuts = seams.clip(owner, face).unwrap();
            assert!(cuts.iter().flatten().all(|&d| d <= 0.0));
        }
    }
    for offset in [Vec3::Z, Vec3::Y * 0.3] {
        let mut exposed = seams::Seams::default();
        exposed.add(a, &side);
        exposed.add(b, &opposite.map(|t| t.map(|p| p + offset)));
        assert!(exposed.clip(a, side[0]).is_none());
    }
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
