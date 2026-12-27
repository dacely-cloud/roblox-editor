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

#[test]
fn reflection_preserves_uv_colour_and_all_detail_levels() {
    for version in 2..=5 {
        let source = mesh(version);
        let mut result = source.clone();
        assert_eq!(geometry::reflect(&mut result), Some((Vec3::new(4.0, 2.5, 3.0), 4)));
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
