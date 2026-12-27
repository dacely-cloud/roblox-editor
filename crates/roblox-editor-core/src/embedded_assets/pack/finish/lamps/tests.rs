use super::*;
use crate::embedded_assets::{
    pack::{pack, studio_copy, studio_file, summarize_embedded, Input, Options, Source, SourceKind},
    stores,
};
use rbx_dom_weak::{
    types::{Content, Vector3},
    InstanceBuilder, WeakDom,
};

const MESH: u64 = 8_800_123_456_789_001;
const COLOR: u64 = MESH + 1;
const MASK: u64 = MESH + 2;

fn fixture() -> (WeakDom, Ref, Ref, Vec<Source>) {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let world = dom.insert(dom.root_ref(), InstanceBuilder::new("Workspace"));
    let local = |id| Content::from_uri(format!("rbxassetid://{id}"));
    let part = dom.insert(
        world,
        InstanceBuilder::new("MeshPart")
            .with_property("MeshContent", local(MESH))
            .with_property("Size", Vector3::new(16., 4., 0.1)),
    );
    let skin = dom.insert(
        part,
        InstanceBuilder::new("SurfaceAppearance")
            .with_property("ColorMapContent", local(COLOR))
            .with_property("EmissiveMaskContent", local(MASK))
            .with_property("Color", Color3::new(0.8, 1., 1.))
            .with_property("EmissiveTint", Color3::new(1., 0.5, 1.))
            .with_property("EmissiveStrength", Variant::Float32(2.)),
    );
    // Offset mesh in file space. Two separated lit regions in the mask.
    let geometry = b"v 3 9 0\nv 11 9 0\nv 11 11 0\nv 3 11 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n";
    let picture = |mask| {
        let image = image::RgbaImage::from_fn(8, 1, |x, _| {
            image::Rgba(if mask {
                if (2..6).contains(&x) {
                    [0, 0, 0, 255]
                } else {
                    [255; 4]
                }
            } else if x < 4 {
                [255, 0, 0, 255]
            } else {
                [0, 255, 0, 255]
            })
        });
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    };
    let source = |id, kind, bytes| Source {
        id,
        kind,
        input: Input::Bytes(bytes),
        priority: 0,
        max_size: None,
    };
    let assets = vec![
        source(MESH, SourceKind::Mesh, geometry.to_vec()),
        source(COLOR, SourceKind::Texture, picture(false)),
        source(MASK, SourceKind::Texture, picture(true)),
    ];
    (dom, part, skin, assets)
}

fn lamps(dom: &WeakDom, part: Ref) -> Option<&str> {
    text(dom.get_by_ref(part).unwrap(), LAMPS)
}

#[test]
fn spill_measures_scaled_lit_faces_and_studio_keeps_them() {
    let (mut dom, part, _, sources) = fixture();
    let files = sources.iter().map(|s| studio_file(s).unwrap().unwrap()).collect::<Vec<_>>();
    let spill = Spill::create(&std::env::temp_dir()).unwrap();
    pack(&mut dom, sources.clone(), &Options::default(), Some(&spill)).unwrap();
    let measured = lamps(&dom, part).unwrap().to_owned();
    assert!(valid(&measured));
    let rows: Vec<Vec<f32>> = measured
        .split(';')
        .map(|s| s.split_whitespace().map(|v| v.parse().unwrap()).collect())
        .collect();
    assert_eq!(rows.len(), 2);
    for (i, lamp) in rows.iter().enumerate() {
        assert!((lamp[0] - [-6., 6.][i]).abs() < 0.25);
        assert!(lamp[1].abs() < 0.1 && lamp[2] == 0.);
        assert!((lamp[3] - 4.).abs() < 0.5 && (lamp[4] - 4.).abs() < 0.1);
        assert_eq!(lamp[5], 0.);
        assert_eq!(lamp[6..9], [[1.28, 0., 0.], [0., 0.5, 0.]][i]);
        assert!((lamp[11] - 16.).abs() < 1.);
        assert_eq!(lamp[12..], [0.; 3]);
    }
    assert!(studio_copy(&mut dom, &files).is_empty());
    assert!(attribute(dom.get_by_ref(part).unwrap(), "NexaMaterial").is_some());
    summarize_embedded(&mut dom);
    assert_eq!(lamps(&dom, part), Some(measured.as_str()));
    pack(&mut dom, sources, &Options::default(), None).unwrap();
    assert_eq!(lamps(&dom, part), Some(measured.as_str()));
}

#[test]
fn refreshes_old_places_and_invalidates_generated_records() {
    let (mut dom, part, skin, sources) = fixture();
    pack(&mut dom, sources, &Options::default(), None).unwrap();
    dom.get_by_ref_mut(part).unwrap().properties.remove(&"Attributes".into());
    summarize_embedded(&mut dom);
    let before = lamps(&dom, part).unwrap().to_owned();
    summarize_embedded(&mut dom);
    assert_eq!(lamps(&dom, part), Some(before.as_str()));
    dom.get_by_ref_mut(skin)
        .unwrap()
        .properties
        .insert("EmissiveStrength".into(), Variant::Float32(0.1));
    summarize_embedded(&mut dom);
    assert_eq!(lamps(&dom, part), Some(""));
    dom.get_by_ref_mut(skin)
        .unwrap()
        .properties
        .insert("EmissiveStrength".into(), Variant::Float32(2.));
    summarize_embedded(&mut dom);
    assert_eq!(lamps(&dom, part), Some(before.as_str()));
    for store in stores(&dom) {
        dom.destroy(store);
    }
    summarize_embedded(&mut dom);
    assert_eq!(lamps(&dom, part), Some(before.as_str()));
    dom.get_by_ref_mut(part)
        .unwrap()
        .properties
        .insert("Size".into(), Variant::Vector3(Vector3::new(8., 4., 0.1)));
    summarize_embedded(&mut dom);
    assert_eq!(lamps(&dom, part), None);
    assert!(attribute(dom.get_by_ref(part).unwrap(), SOURCE).is_none());
}

#[test]
fn removes_stale_measurements_but_preserves_authored_lamps() {
    let authored = "0 0 0 3 3 0.5 10 10 10 5 5 5 5 5 5";
    assert!(!valid("0 0 0 3 3 0.5 10 NaN 10 5 5 5 5 5 5"));
    assert!(!valid("0 0 0 3 3 0.5 10 10 10 5 5 5 5 5"));
    for edit in [false, true] {
        let (mut dom, part, skin, sources) = fixture();
        pack(&mut dom, sources, &Options::default(), None).unwrap();
        assert!(lamps(&dom, part).is_some_and(valid));
        if edit {
            super::super::set(&mut dom, part, LAMPS, Some(source_attribute(authored)));
        }
        dom.destroy(skin);
        summarize_embedded(&mut dom);
        assert_eq!(lamps(&dom, part), edit.then_some(authored));
        assert!(attribute(dom.get_by_ref(part).unwrap(), SOURCE).is_none());
    }
}
