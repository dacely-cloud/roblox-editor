use super::*;
use rbx_dom_weak::types::Vector3;

const MAP: &str = "rbxassetid://8800000000000123";
const TEXTURE_ID: &str = "rbxassetid://234";

fn cloth(dom: &mut WeakDom, name: &str, lamps: &[(Ref, f32)]) -> (Ref, Ref) {
    let parent = service(dom, "Workspace");
    let mut tags = Tags::new();
    tags.push("LampCloth");
    tags.push("OtherTag");
    let mut cloth = InstanceBuilder::new("SurfaceAppearance")
        .with_name("Lantern cloth")
        .with_property("Tags", tags)
        .with_property(
            "Attributes",
            attributes(&[("ClothGlow", Variant::Float64(2.0)), ("Glows", Variant::Bool(true))]),
        )
        .with_property("ColorMapContent", Content::from_uri(MAP));
    for &(lamp, x) in lamps {
        let was = Variant::Vector3(Vector3::new(x, 2.0, 3.0));
        cloth = cloth.with_child(
            InstanceBuilder::new("ObjectValue")
                .with_name("ClothLamp")
                .with_property("Value", Variant::Ref(lamp))
                .with_property("Attributes", attributes(&[("Was", was)])),
        );
    }
    let mesh = InstanceBuilder::new("MeshPart")
        .with_name(name)
        .with_property("TextureContent", Content::from_uri(TEXTURE_ID));
    let part = dom.insert(parent, mesh);
    (part, dom.insert(part, cloth))
}

fn named<'a>(dom: &'a WeakDom, name: &str) -> &'a Instance {
    dom.descendants().find(|i| i.name == name).unwrap()
}

#[test]
fn shared_material_keeps_each_cloths_live_links_through_studio_save() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let workspace = service(&mut dom, "Workspace");
    let fixture = dom.insert(workspace, InstanceBuilder::new("Part"));
    let a = dom.insert(fixture, InstanceBuilder::new("PointLight").with_name("A"));
    let b = dom.insert(fixture, InstanceBuilder::new("PointLight").with_name("B"));
    let (left, _) = cloth(&mut dom, "Left", &[(a, 1.0), (b, 2.0)]);
    let (right, _) = cloth(&mut dom, "Right", &[(b, 3.0)]);
    let folder = take(&mut dom, |_, _| {}).unwrap();
    put(&mut dom, folder);
    for part in [left, right] {
        assert_eq!(text(dom.get_by_ref(part).unwrap(), MARK), Some("1"));
    }
    let row = named(&dom, "1");
    assert!(row.children().is_empty());
    assert_eq!(text(row, "ColorMap"), Some(MAP));
    assert!(!dom.descendants().any(|i| i.class == "SurfaceAppearance"));

    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
    let mut dom = crate::doc::Document::decode(&bytes).unwrap();
    let a = named(&dom, "A").referent();
    let b = named(&dom, "B").referent();
    let mut original = Vec::new();
    for name in ["Left", "Right"] {
        let owner = named(&dom, name);
        let stage = dom.get_by_ref(owner.children()[0]).unwrap();
        assert_eq!(stage.name, LAMPS);
        assert_eq!(text(stage, "Schema"), Some(LAMP_SCHEMA));
        assert_eq!(text(stage, "Row"), text(owner, MARK));
        original.push(stage.children().to_vec());
    }
    give_back(&mut dom);
    assert!(!dom.descendants().any(|i| i.name == LAMPS));
    for ((name, expected), links) in [("Left", vec![(a, 1.0), (b, 2.0)]), ("Right", vec![(b, 3.0)])]
        .into_iter()
        .zip(original)
    {
        let part = named(&dom, name);
        assert_eq!(uri(&part.properties[&"TextureContent".into()]), Some(TEXTURE_ID));
        assert!(attribute(part, MARK).is_none());
        let skin = dom.get_by_ref(part.children()[0]).unwrap();
        assert_eq!(skin.name, "Lantern cloth");
        assert!(lamp_cloth(skin));
        assert!(matches!(skin.properties.get(&"Tags".into()), Some(Variant::Tags(t)) if t.iter().any(|tag| tag == "OtherTag")));
        assert_eq!(attribute(skin, "Glows"), Some(&Variant::Bool(true)));
        assert_eq!(uri(&skin.properties[&"ColorMapContent".into()]), Some(MAP));
        assert_eq!(skin.children(), links.as_slice());
        assert_eq!(links.len(), expected.len());
        for (link, (target, x)) in links.into_iter().zip(expected) {
            let link = dom.get_by_ref(link).unwrap();
            assert_eq!(link.properties[&"Value".into()], Variant::Ref(target));
            assert_eq!(attribute(link, "Was"), Some(&Variant::Vector3(Vector3::new(x, 2.0, 3.0))));
        }
    }
}

#[test]
fn unsupported_children_and_creator_folders_are_untouched() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let workspace = service(&mut dom, "Workspace");
    let light = dom.insert(workspace, InstanceBuilder::new("PointLight"));
    for reason in ["untagged", "nested", "other", "missing Was", "wrong target", "reserved name"] {
        let (part, skin) = cloth(&mut dom, reason, &[(light, 1.0)]);
        let link = dom.get_by_ref(skin).unwrap().children()[0];
        match reason {
            "untagged" => drop(dom.get_by_ref_mut(skin).unwrap().properties.remove(&"Tags".into())),
            "nested" => {
                dom.insert(link, InstanceBuilder::new("Folder"));
            }
            "other" => {
                dom.insert(skin, InstanceBuilder::new("Folder"));
            }
            "missing Was" => drop(dom.get_by_ref_mut(link).unwrap().properties.remove(&"Attributes".into())),
            "wrong target" => {
                dom.get_by_ref_mut(link)
                    .unwrap()
                    .properties
                    .insert("Value".into(), Variant::Ref(part));
            }
            _ => {
                dom.insert(part, InstanceBuilder::new("Folder").with_name(LAMPS));
            }
        }
        assert!(row(&dom, skin).is_none(), "{reason}");
    }
    assert!(take(&mut dom, |_, _| {}).is_none());
    assert_eq!(dom.descendants().filter(|i| i.class == "SurfaceAppearance").count(), 6);
    assert_eq!(dom.descendants().filter(|i| i.name == LAMPS).count(), 1);
}

#[test]
fn repack_preserves_retargeted_lamp_and_creator_additions() {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let workspace = service(&mut dom, "Workspace");
    let a = dom.insert(workspace, InstanceBuilder::new("PointLight"));
    let b = dom.insert(workspace, InstanceBuilder::new("SpotLight"));
    let (part, skin) = cloth(&mut dom, "Cloth", &[(a, 1.0)]);
    let link = dom.get_by_ref(skin).unwrap().children()[0];
    let folder = take(&mut dom, |_, _| {}).unwrap();
    put(&mut dom, folder);
    let stage = named(&dom, LAMPS).referent();
    let extra = dom.insert(stage, InstanceBuilder::new("StringValue"));
    dom.get_by_ref_mut(link).unwrap().properties.insert("Value".into(), Variant::Ref(b));
    give_back(&mut dom);
    let skin = named(&dom, "Lantern cloth");
    assert_eq!(skin.parent(), part);
    assert_eq!(skin.children(), &[link]);
    assert_eq!(dom.get_by_ref(link).unwrap().properties[&"Value".into()], Variant::Ref(b));
    assert_eq!(dom.get_by_ref(stage).unwrap().children(), &[extra]);
}
