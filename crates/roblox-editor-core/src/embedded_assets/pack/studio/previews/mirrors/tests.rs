use super::*;
use crate::embedded_assets::pack::{pack, write_studio_files, Input, Options};
use std::collections::BTreeMap;

const FIRST: u64 = 8_800_000_000_000_021;
const SECOND: u64 = FIRST + 1;

fn mesh(version: u8) -> Vec<u8> {
    let mut file = format!("version {version}.00\n").into_bytes();
    match version {
        2 => file.extend([12, 0, 40, 12]),
        3 => file.extend([16, 0, 40, 12, 4, 0, 3, 0]),
        4 => file.extend([24, 0, 0, 0]),
        5 => file.extend([32, 0, 0, 0]),
        _ => unreachable!(),
    }
    file.extend(4u32.to_le_bytes());
    file.extend(2u32.to_le_bytes());
    if version >= 4 {
        file.extend(3u16.to_le_bytes());
        file.extend([0; 10]);
        if version == 5 {
            file.extend([0; 8]);
        }
    }
    for (i, p) in [[-2.0f32, 0.0, 0.0], [2.0, 0.0, 3.0], [0.0, 2.5, 1.5], [-2.0, 1.0, 0.0]]
        .into_iter()
        .enumerate()
    {
        for f in p.into_iter().chain([-0.6, 0.0, 0.8, i as f32 * 0.2, 0.75]) {
            file.extend(f.to_le_bytes());
        }
        file.extend([102, 0, 76, 127, 17, 133, 211, 250]);
    }
    for i in [0u32, 1, 2, 0, 2, 3] {
        file.extend(i.to_le_bytes());
    }
    if version >= 3 {
        for i in [0u32, 1, 2] {
            file.extend(i.to_le_bytes());
        }
    }
    file
}

// Source FileMesh layouts from the exported flat and opposed print panels.
// The opposed faces have interleaved indices and slightly rounded back depths.
fn panel(paired: bool) -> Vec<u8> {
    let mut file = b"version 2.00\n".to_vec();
    file.extend([12, 0, 40, 12]);
    let count = if paired { 8u32 } else { 4 };
    file.extend(count.to_le_bytes());
    file.extend((count / 2).to_le_bytes());
    let mut vertex = |position: [f32; 3], nz: f32, uv: [f32; 2]| {
        for value in position.into_iter().chain([0.0, 0.0, nz]).chain(uv) {
            file.extend(value.to_le_bytes());
        }
        let tangent = if nz < 0.0 { 129 } else { 127 };
        file.extend([tangent, 0, 0, 127, 255, 255, 255, 255]);
    };
    let (x, y, z) = if paired { (1.24, 3.405, 0.321_000_1) } else { (6.175, 1.18, 0.0) };
    vertex([-x, -y, -z], -1.0, [1.0, 1.0]);
    vertex([x, y, -z], -1.0, [0.0, 0.0]);
    vertex([x, -y, -z], -1.0, [0.0, 1.0]);
    if paired {
        vertex([x, -y, 0.320_999_74], 1.0, [1.0, 1.0]);
        vertex([-x, y, z], 1.0, [0.0, 0.0]);
        vertex([-x, -y, z], 1.0, [0.0, 1.0]);
    }
    vertex([-x, y, -z], -1.0, [1.0, 0.0]);
    let indices: &[u32] = if paired {
        vertex([x, y, 0.320_999_74], 1.0, [1.0, 0.0]);
        &[0, 1, 2, 3, 4, 5, 0, 6, 1, 3, 7, 4]
    } else {
        &[0, 1, 2, 0, 3, 1]
    };
    for index in indices {
        file.extend(index.to_le_bytes());
    }
    file
}

#[test]
fn panels_require_the_reflected_positions_and_complete_uv_rectangles() {
    for (paired, planes) in [(false, 1), (true, 2)] {
        let source = panel(paired);
        let mut bytes = source.clone();
        let (span, _) = geometry::reflect(&mut bytes).unwrap();
        assert_eq!(geometry::panel_planes(&bytes, span), Some(planes));
        assert_eq!(geometry::panel_planes(&source, span), None);
        for length in 0..bytes.len() {
            assert_eq!(geometry::panel_planes(&bytes[..length], span), None);
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(geometry::panel_planes(&trailing, span), None);
        for offset in [8, 13, 15, 16, 17, 21] {
            let mut bad = bytes.clone();
            bad[offset] ^= 1;
            assert_eq!(geometry::panel_planes(&bad, span), None, "header byte {offset}");
        }
        for wrong in [Vec3::ZERO, Vec3::NAN, Vec3::new(span.x, span.y, if paired { 0.0 } else { 0.001 })] {
            assert_eq!(geometry::panel_planes(&bytes, wrong), None);
        }
        // Preserve unusual or malformed vertex attributes on the ordinary mirror.
        let last = 25 + if paired { 7 * 40 } else { 3 * 40 };
        for (offset, value) in [
            (0, 0.5f32),
            (4, 0.5),
            (8, 0.320_99),
            (12, 0.1),
            (16, 0.1),
            (20, -0.9),
            (20, if paired { -1.0 } else { 1.0 }),
            (24, 0.0),
            (24, 0.25),
            (28, f32::NAN),
        ] {
            let mut bad = bytes.clone();
            bad[last + offset..last + offset + 4].copy_from_slice(&value.to_le_bytes());
            assert_eq!(geometry::panel_planes(&bad, span), None, "vertex offset {offset}");
        }
        for offset in 32..40 {
            let mut bad = bytes.clone();
            bad[last + offset] ^= 1;
            assert_eq!(geometry::panel_planes(&bad, span), None, "tangent/colour offset {offset}");
        }
        let mut duplicate = bytes.clone();
        duplicate.copy_within(25..65, last);
        assert_eq!(geometry::panel_planes(&duplicate, span), None);
    }
}

#[test]
fn panel_faces_must_share_a_diagonal_and_point_outward() {
    let mut bytes = panel(false);
    let (span, _) = geometry::reflect(&mut bytes).unwrap();
    let faces = 25 + 4 * 40;
    for (indices, expected) in [
        ([3u32, 2, 1, 0, 2, 3], Some(1)), // Other diagonal.
        ([0, 2, 1, 0, 2, 3], None),       // Partial overlap, all corners used.
        ([0, 2, 1, 0, 2, 1], None),       // Repeated face.
        ([0, 1, 2, 0, 1, 3], None),       // Reversed winding.
        ([0, 2, 2, 0, 1, 3], None),       // Degenerate face.
        ([0, 2, 4, 0, 1, 3], None),       // Out of bounds.
    ] {
        for (dst, index) in bytes[faces..].chunks_exact_mut(4).zip(indices) {
            dst.copy_from_slice(&index.to_le_bytes());
        }
        assert_eq!(geometry::panel_planes(&bytes, span), expected, "{indices:?}");
    }
    let mut pair = panel(true);
    let (span, _) = geometry::reflect(&mut pair).unwrap();
    // Same UV corner on the opposite plane.
    pair[25 + 8 * 40] = 3;
    assert_eq!(geometry::panel_planes(&pair, span), None);
}

#[test]
fn reflected_regions_enclose_every_source_triangle_across_lods() {
    let points = [
        [-1.0_f32, 0.0, 0.25],
        [2.0, 1.0, 3.0],
        [-1.5, -0.5, 1.75],
        [-2.0, -1.0, -3.0],
    ];
    for version in 2..=5 {
        let mut data = mesh(version);
        let at = 13 + usize::from(data[13]);
        for (record, point) in data[at..].chunks_exact_mut(40).zip(points) {
            for (dst, value) in record.chunks_exact_mut(4).zip(point) {
                dst.copy_from_slice(&value.to_le_bytes());
            }
        }
        let (span, _, encoded) = geometry::prepare(&mut data).unwrap();
        let bounds = encoded.unwrap();
        assert_eq!(bounds.len(), 2 * 12);
        for face in [[0, 1, 2], [0, 2, 3]] {
            assert!(bounds.as_bytes().chunks_exact(12).any(|row| {
                let coordinate = |i: usize| {
                    let hex = std::str::from_utf8(&row[2 * i..2 * i + 2]).unwrap();
                    f64::from(u8::from_str_radix(hex, 16).unwrap())
                };
                face.iter().all(|&index| (0..3).all(|axis| {
                    let x = (f64::from(points[index][axis]) / f64::from(span[axis]) + 0.5) * 256.0;
                    coordinate(axis) <= x && x <= coordinate(axis + 3) + 1.0
                }))
            }));
        }
        // No local-center assumption for an offset mesh.
        assert!(geometry::prepare(&mut mesh(version)).unwrap().2.is_none());
    }
}

#[test]
fn reflection_preserves_uv_colour_and_all_detail_levels() {
    for version in 2..=5 {
        let source = mesh(version);
        let mut result = source.clone();
        assert_eq!(geometry::reflect(&mut result), Some((Vec3::new(4.0, 2.5, 3.0), 4)));
        assert_eq!(geometry::panel_planes(&result, Vec3::new(4.0, 2.5, 3.0)), None);
        let at = 13 + usize::from(source[13]);
        assert_eq!(source[..at], result[..at]);
        for i in 0..4 {
            let start = at + 40 * i;
            let a = &source[start..start + 40];
            let b = &result[start..start + 40];
            for k in [0, 12] {
                let read = |v: &[u8]| f32::from_le_bytes(v[k..k + 4].try_into().unwrap());
                assert_eq!(read(b), -read(a));
            }
            assert_eq!(b[4..12], a[4..12]);
            assert_eq!(b[16..32], a[16..32]);
            assert_eq!(b[32..36], [154, 0, 76, 129]);
            assert_eq!(b[36..40], a[36..40]);
        }
        let faces = at + 160;
        let indices: Vec<_> = result[faces..faces + 24]
            .chunks_exact(4)
            .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
            .collect();
        assert_eq!(indices, [0, 2, 1, 0, 3, 2]);
        assert_eq!(result[faces + 24..], source[faces + 24..]);
        geometry::reflect(&mut result).unwrap();
        assert_eq!(source, result);
    }
}

#[test]
fn unsupported_or_incomplete_geometry_has_no_variant() {
    for version in 2..=5 {
        let at = 13 + if version == 3 { 8 } else { 4 };
        for count in [0, u32::MAX] {
            let mut broken = mesh(version);
            broken[at..at + 4].copy_from_slice(&count.to_le_bytes());
            assert!(geometry::reflect(&mut broken).is_none());
        }
    }
    let mut rig = mesh(4);
    rig[13 + 14] = 1;
    assert!(geometry::reflect(&mut rig).is_none());
    let mut face = mesh(5);
    face[13 + 28] = 1;
    assert!(geometry::reflect(&mut face).is_none());
    let file = mesh(2);
    for n in 0..file.len() {
        assert!(geometry::reflect(&mut file[..n].to_vec()).is_none());
    }
}

fn source(id: u64, bytes: Vec<u8>) -> Source {
    Source {
        id,
        kind: SourceKind::Mesh,
        input: Input::Bytes(bytes),
        priority: 0,
        max_size: None,
    }
}

fn part(id: u64) -> InstanceBuilder {
    InstanceBuilder::new("MeshPart")
        .with_property("MeshContent", Content::from_uri(format!("rbxassetid://{id}")))
        .with_property("Anchored", true)
        .with_property("CanCollide", true)
        .with_property("InitialSize", rv3(Vec3::new(4.0, 2.5, 3.0)))
        .with_property("Size", rv3(Vec3::new(7.0, 3.0, 2.0)))
}

fn script(managed: bool, body: &str) -> InstanceBuilder {
    InstanceBuilder::new("LocalScript")
        .with_name("RenamedMirror")
        .with_property("Attributes", attributes(&[("FromNexa", Variant::Bool(managed))]))
        .with_property("Source", Variant::String(body.into()))
}

fn export(dom: &mut WeakDom, files: &[Source]) -> BTreeMap<u64, Vec<u8>> {
    let mut output = BTreeMap::new();
    let loose = write_studio_files(dom, files.to_vec(), |file| {
        assert_eq!(file.sha256(), file.source_sha256);
        assert!(output.insert(file.id, file.bytes.clone()).is_none());
        Ok(())
    })
    .unwrap();
    assert!(loose.is_empty());
    output
}

#[test]
fn only_eligible_prototypes_carry_the_plane_count_after_studio_export() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let ws = service(&mut dom, "Workspace");
    dom.insert(ws, script(true, MARKER));
    // One prototype covers either value of the part's DoubleSided flag.
    dom.insert(ws, part(FIRST));
    dom.insert(ws, part(FIRST).with_property("DoubleSided", true));
    dom.insert(ws, part(SECOND));
    dom.insert(ws, part(SECOND + 1));
    let mut atlas = panel(false);
    atlas[25 + 24..25 + 28].copy_from_slice(&0.75f32.to_le_bytes());
    let files = [source(FIRST, panel(false)), source(SECOND, panel(true)), source(SECOND + 1, atlas)];
    let options = Options {
        loader: false,
        ..Options::default()
    };
    pack(&mut dom, files.to_vec(), &options, None).unwrap();
    let exported = export(&mut dom, &files);
    assert_eq!(exported.len(), 6);
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    let dom = crate::doc::Document::decode(&bytes).unwrap();
    let variants = folder(&dom).unwrap().children();
    assert_eq!(variants.len(), 3);
    for item in dom.descendants() {
        if !variants.contains(&item.referent()) {
            assert!(attribute(item, "NexaMirrorPlanes").is_none());
            continue;
        }
        let original = item.name.parse::<u64>().unwrap();
        let expected = match original {
            FIRST => Some(Variant::Float64(1.0)),
            SECOND => Some(Variant::Float64(2.0)),
            _ => None,
        };
        assert_eq!(attribute(item, "NexaMirrorPlanes"), expected.as_ref());
        let mut reflected = exported[&original].clone();
        let (_, vertices) = geometry::reflect(&mut reflected).unwrap();
        assert_eq!(attribute(item, "NexaMirrorVertices"), Some(&Variant::Float64(f64::from(vertices))));
        assert_eq!(exported[&owned_file(item).unwrap().0], reflected);
    }
}

#[test]
fn shared_variant_survives_studio_roundtrip_and_stays_out_of_the_native_store() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let ws = service(&mut dom, "Workspace");
    let scripts = service(&mut dom, "StarterPlayer");
    dom.insert(scripts, script(true, MARKER));
    let original = dom.insert(ws, part(FIRST));
    dom.insert(ws, part(FIRST));
    dom.insert(ws, part(SECOND));
    let files = [source(FIRST, mesh(2)), source(SECOND, mesh(2))];
    let options = Options {
        loader: false,
        ..Options::default()
    };
    pack(&mut dom, files.to_vec(), &options, None).unwrap();
    assert!(folder(&dom).is_none());
    let first = export(&mut dom, &files);
    assert_eq!(first.len(), 3);
    assert_eq!(first[&FIRST], mesh(2));
    let source_part = dom.get_by_ref(original).unwrap();
    assert_eq!(source_part.properties[&"CanCollide".into()], Variant::Bool(true));
    assert_eq!(mesh_id(source_part), Some(FIRST));
    let directory = folder(&dom).unwrap();
    let variants = directory.children();
    assert_eq!(variants.len(), 2);
    let mut expected = mesh(2);
    geometry::reflect(&mut expected).unwrap();
    let id = variant_id(&hex(&expected)).unwrap();
    assert_eq!(first[&id], expected);
    for &r in variants {
        let copy = dom.get_by_ref(r).unwrap();
        assert_eq!(owned_file(copy).unwrap().0, id);
        assert_eq!(
            vec3_of(copy.properties.get(&"InitialSize".into()).cloned()),
            Some(Vec3::new(4.0, 2.5, 3.0))
        );
        for flag in ["CanCollide", "CanQuery", "CanTouch", "CastShadow"] {
            assert_eq!(copy.properties[&flag.into()], Variant::Bool(false));
        }
    }
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    let mut dom = crate::doc::Document::decode(&bytes).unwrap();
    // Two source IDs share one reflected file with four vertices and six
    // indices. Only their generated lookup prototypes carry the budget.
    let variants = folder(&dom).unwrap().children();
    assert_eq!(variants.len(), 2);
    for item in dom.descendants() {
        let expected = variants.contains(&item.referent()).then_some(Variant::Float64(4.0));
        assert_eq!(attribute(item, "NexaMirrorVertices"), expected.as_ref());
    }
    let previous: Vec<_> = first.iter().map(|(&id, bytes)| source(id, bytes.clone())).collect();
    let report = pack(&mut dom, previous.clone(), &options, None).unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(report.assets.len(), 2);
    assert!(folder(&dom).is_none());
    assert_eq!(export(&mut dom, &previous), first);

    // A Studio re-import may supply just the originals. A creator can also
    // remove the managed script, in which case no variants should return.
    let script = dom.descendants().find(|o| uses_variants(o)).unwrap().referent();
    dom.destroy(script);
    let report = pack(&mut dom, files.to_vec(), &options, None).unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(export(&mut dom, &files).len(), 2);
    assert!(folder(&dom).is_none());
}

#[test]
fn studio_kit_mirrors_late_rigid_limbs_and_never_installs_the_originals() {
    use crate::embedded_assets::{base64_encode, pack::write_studio_kit};
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let starter = service(&mut dom, "StarterPlayer");
    service(&mut dom, "Workspace");
    let left = 7430071044;
    let right = 7430071041;
    let encoded = base64_encode(&mesh(2));
    let mut invalid = mesh(2);
    invalid[25 + 24..25 + 28].copy_from_slice(&f32::NAN.to_le_bytes());
    let inputs = BTreeMap::from([
        (left, encoded.clone()),
        (right, encoded.clone()),
        (11445807850, encoded.clone()), // facial rig
        (FIRST, encoded),                // authored IDs require a regular packed file
        (7430070991, base64_encode(&mesh(4))),
        (7430070997, base64_encode(&invalid)),
        (7430071005, "invalid source".to_string()),
    ]);
    write_studio_kit(&mut dom, vec![], &inputs, None, |_| panic!("no mirror requested")).unwrap();
    assert!(folder(&dom).is_none());
    dom.insert(starter, script(true, MARKER));
    let mut files = Vec::new();
    write_studio_kit(&mut dom, vec![], &inputs, None, |file| {
        files.push(source(file.id, file.bytes.clone()));
        Ok(())
    })
    .unwrap();
    let mut expected = mesh(2);
    geometry::reflect(&mut expected).unwrap();
    assert_eq!(files.len(), 1);
    let reflected = variant_id(&hex(&expected)).unwrap();
    assert_eq!(files[0].id, reflected);
    assert_eq!(files[0].input.read().unwrap().as_ref(), expected.as_slice());
    let mut sources = Vec::new();
    for &key in folder(&dom).unwrap().children() {
        let item = dom.get_by_ref(key).unwrap();
        assert_eq!(owned_file(item).unwrap().0, reflected);
        sources.push(item.name.parse::<u64>().unwrap());
    }
    assert_eq!(sources, vec![right, left]);
    remove_mirrors(&mut dom, &mut files);
    assert!(folder(&dom).is_none() && files.is_empty());
}

#[test]
fn mirrored_sources_include_spawnable_rigs_and_equipment() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let storage = service(&mut dom, "ReplicatedStorage");
    let starter = service(&mut dom, "StarterPlayer");
    dom.insert(starter, script(true, MARKER));
    let rig = dom.insert(storage, InstanceBuilder::new("Model"));
    dom.insert(rig, part(FIRST));
    dom.insert(rig, InstanceBuilder::new("Humanoid"));
    let tool = dom.insert(storage, InstanceBuilder::new("Tool"));
    dom.insert(tool, part(SECOND));
    let character = dom.insert(starter, InstanceBuilder::new("Model").with_name("StarterCharacter"));
    dom.insert(character, part(SECOND + 1));
    dom.insert(character, part(SECOND + 2).with_property("HasSkinnedMesh", true));
    dom.insert(storage, part(SECOND + 3));
    let catalog = Catalog::new(&dom);
    assert_eq!(catalog.wanted.len(), 3);
    for id in [FIRST, SECOND, SECOND + 1] {
        assert!(catalog.wanted.contains_key(&id));
    }
}

#[test]
fn active_distance_template_has_a_reversed_variant_without_extra_workspace_geometry() {
    for spawnable in [false, true] {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let ws = service(&mut dom, "Workspace");
        let storage = service(&mut dom, "ReplicatedStorage");
        dom.insert(storage, script(true, MARKER));
        let owner = part(FIRST).with_property(
            "Attributes",
            attributes(&[
                ("DistanceMesh", Variant::String(SECOND.to_string())),
                ("DistanceError", Variant::Float64(0.01)),
            ]),
        );
        let parent = if spawnable {
            dom.insert(storage, InstanceBuilder::new("Tool"))
        } else {
            ws
        };
        let target = dom.insert(parent, owner);
        let template = |id: u64, name: u64, managed: bool| {
            part(id)
                .with_name(format!("Distance_{name}"))
                .with_property("Attributes", attributes(&[("FromNexa", Variant::Bool(managed))]))
        };
        let unowned = dom.insert(storage, template(SECOND, SECOND, false));
        assert!(!Catalog::new(&dom).wanted.contains_key(&SECOND));
        dom.destroy(unowned);
        let stale = dom.insert(storage, template(SECOND + 1, SECOND, true));
        assert_eq!(Catalog::new(&dom).wanted.len(), 1);
        dom.destroy(stale);
        dom.insert(storage, template(SECOND + 1, SECOND + 1, true));
        dom.insert(storage, template(SECOND, SECOND, true));
        assert_eq!(Catalog::new(&dom).wanted.len(), 2);
        let files = [source(FIRST, mesh(2)), source(SECOND, mesh(3)), source(SECOND + 1, mesh(2))];
        pack(&mut dom, files.to_vec(), &Options::default(), None).unwrap();
        let exported = export(&mut dom, &files);
        let variants = folder(&dom).unwrap().children();
        assert_eq!(variants.len(), 2);
        let far = variants
            .iter()
            .filter_map(|&r| dom.get_by_ref(r))
            .find(|part| part.name == SECOND.to_string())
            .unwrap();
        let mut expected = mesh(3);
        geometry::reflect(&mut expected).unwrap();
        assert_eq!(exported[&owned_file(far).unwrap().0], expected);
        assert_eq!(dom.get_by_ref(parent).unwrap().children(), &[target]);
        assert_eq!(mesh_id(dom.get_by_ref(target).unwrap()), Some(FIRST));
    }
}

#[test]
fn only_visible_workspace_sources_and_managed_scripts_opt_in() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let ws = service(&mut dom, "Workspace");
    let storage = service(&mut dom, "ReplicatedStorage");
    dom.insert(ws, part(FIRST));
    dom.insert(storage, part(SECOND));
    dom.insert(ws, part(SECOND + 1).with_property("Transparency", 1.0f32));
    dom.insert(
        ws,
        part(SECOND + 2).with_property("Attributes", attributes(&[("NexaWetCoverage", Variant::Bool(true))])),
    );
    let blocked = dom.insert(
        ws,
        InstanceBuilder::new("Folder").with_property("Attributes", attributes(&[("NoMirror", Variant::Bool(true))])),
    );
    dom.insert(blocked, part(SECOND + 3));
    dom.insert(storage, script(false, MARKER));
    dom.insert(storage, script(true, "-- NexaMirrorMeshes"));
    assert!(Catalog::new(&dom).wanted.is_empty());
    dom.insert(storage, script(true, MARKER));
    let catalog = Catalog::new(&dom);
    assert_eq!(catalog.wanted.len(), 1);
    assert!(catalog.wanted.contains_key(&FIRST));
    let custom = dom.insert(storage, InstanceBuilder::new("Folder").with_name(FOLDER));
    remove_mirrors(&mut dom, &mut Vec::new());
    assert!(dom.get_by_ref(custom).is_some());
    assert!(Catalog::new(&dom).wanted.is_empty());
}

#[test]
fn generated_name_cannot_override_an_authored_or_missing_asset() {
    let mut reflected = mesh(2);
    geometry::reflect(&mut reflected).unwrap();
    let candidate = variant_id(&hex(&reflected)).unwrap();
    for supplied in [false, true] {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let ws = service(&mut dom, "Workspace");
        dom.insert(ws, part(FIRST));
        dom.insert(ws, script(true, MARKER));
        let mut files = vec![source(FIRST, mesh(2))];
        if supplied {
            files.push(source(candidate, mesh(3)));
        } else {
            let storage = service(&mut dom, "ReplicatedStorage");
            dom.insert(storage, part(candidate));
        }
        pack(&mut dom, files.clone(), &Options::default(), None).unwrap();
        let result = export(&mut dom, &files);
        assert!(folder(&dom).is_none());
        assert_eq!(result.len(), files.len());
        if supplied {
            assert_eq!(result[&candidate], mesh(3));
        }
    }
}

#[test]
fn reimport_protects_creator_children_and_adopted_assets() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let ws = service(&mut dom, "Workspace");
    dom.insert(ws, part(FIRST));
    dom.insert(ws, script(true, MARKER));
    let files = [source(FIRST, mesh(2))];
    pack(&mut dom, files.to_vec(), &Options::default(), None).unwrap();
    let exported = export(&mut dom, &files);
    let mut supplied: Vec<_> = exported.iter().map(|(&id, bytes)| source(id, bytes.clone())).collect();
    let id = *exported.keys().find(|&&id| id != FIRST).unwrap();
    let parent = folder(&dom).unwrap().referent();
    let extra = dom.insert(parent, InstanceBuilder::new("Folder").with_name("My notes"));
    remove_mirrors(&mut dom, &mut supplied);
    assert!(dom.get_by_ref(extra).is_some());
    assert_eq!(supplied.len(), 2);
    dom.destroy(extra);

    let adopted = dom.insert(ws, part(id));
    let report = pack(&mut dom, supplied.clone(), &Options::default(), None).unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(report.assets.len(), 2);
    assert_eq!(mesh_id(dom.get_by_ref(adopted).unwrap()), Some(id));
    assert!(folder(&dom).is_none());
    assert_eq!(export(&mut dom, &supplied), exported);
    assert!(folder(&dom).is_none());
}
