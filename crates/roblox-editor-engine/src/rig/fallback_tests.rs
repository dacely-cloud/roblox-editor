use super::*;
use crate::avatar::{dress, AvatarLook};
use rbx_dom_weak::{types::ContentId, WeakDom};
use roblox_editor_render::scene::part_draw;

fn spawn(rig: RigType) -> (Document, Ref, Ref) {
    let mut doc = Document::new_place();
    let character = doc.dom.insert(
        doc.workspace().unwrap(),
        build_default(
            "Test",
            rig,
            &BodyColors::default(),
            &Scales::default(),
            InstanceBuilder::new("Humanoid"),
        ),
    );
    let head = doc.find_named(character, "Head").unwrap();
    (doc, character, head)
}

#[test]
fn upstream_block_rig_accepts_a_replaceable_supplied_face() {
    for rig in [RigType::R6, RigType::R15] {
        let (mut doc, character, head) = spawn(rig);
        let render = |doc: &Document| part_draw(doc, doc.dom.get_by_ref(head).unwrap()).unwrap();
        let part = render(&doc);
        assert_eq!(doc.prop(head, "Shape"), Some(Variant::Enum(Enum::from_u32(0))));
        assert!(doc.find_child(head, "SpecialMesh").is_none());
        assert!(part.decals.is_empty());

        let initial = AvatarLook {
            face: Some("rbxassetid://9011".into()),
            ..Default::default()
        };
        dress(&mut doc, character, &initial);
        let supplied = render(&doc);
        assert_eq!(supplied.decals.len(), 1);
        assert_eq!(supplied.decals[0].face, 5);
        assert_eq!(supplied.decals[0].id, "rbxassetid://9011");
        let original = doc.find_named(head, "face").unwrap();
        doc.dom.get_by_ref_mut(original).unwrap().properties.insert(
            rbx_dom_weak::ustr("TextureContent"),
            Variant::Content(rbx_dom_weak::types::Content::from("rbxassetid://9011".to_string())),
        );
        let look = AvatarLook {
            face: Some("rbxassetid://9012".into()),
            ..Default::default()
        };
        dress(&mut doc, character, &look);
        let edited = render(&doc);
        assert_eq!(edited.decals.len(), 1);
        assert_eq!(edited.decals[0].id, "rbxassetid://9012");
        let face = doc.find_named(head, "face").unwrap();
        assert_eq!(face, original);
        doc.dom.destroy(face);
        assert!(render(&doc).decals.is_empty());
    }
}

#[test]
fn a_packaged_dynamic_head_replaces_the_fallback_on_the_same_neck() {
    let (mut doc, character, head) = spawn(RigType::R15);
    let mesh_id = "rbxassetid://9034";
    let package = WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(
            InstanceBuilder::new("MeshPart")
                .with_name("Head")
                .with_property("MeshId", ContentId::from(mesh_id))
                .with_child(InstanceBuilder::new("FaceControls")),
        ),
    );
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &package, package.root().children()).unwrap();
    let look = AvatarLook {
        r15: true,
        head: vec![bytes],
        ..Default::default()
    };
    dress(&mut doc, character, &look);
    let instance = doc.dom.get_by_ref(head).unwrap();
    assert_eq!(instance.class, "MeshPart");
    assert!(doc.find_named(head, "Mesh").is_none());
    assert!(doc.find_named(head, "FaceFrontAttachment").is_some());
    let part = part_draw(&doc, instance).unwrap();
    assert_eq!(part.mesh_asset.unwrap().id, mesh_id);
    assert!(part.decals.is_empty());
}

#[test]
fn a_bundled_dynamic_head_keeps_its_own_decal_across_face_updates() {
    let (mut doc, character, head) = spawn(RigType::R15);
    let source = "rbxassetid://9050";
    let package = WeakDom::new(
        InstanceBuilder::new("DataModel").with_child(
            InstanceBuilder::new("Folder").with_name("R15ArtistIntent").with_child(
                InstanceBuilder::new("MeshPart")
                    .with_name("Head")
                    .with_property("MeshId", ContentId::from("rbxassetid://9049"))
                    .with_child(InstanceBuilder::new("FaceControls"))
                    .with_child(
                        InstanceBuilder::new("Decal")
                            .with_name("face")
                            .with_property("Texture", ContentId::from(source)),
                    ),
            ),
        ),
    );
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &package, package.root().children()).unwrap();
    let mut look = AvatarLook {
        r15: true,
        body_parts: vec![bytes],
        face: Some("rbxassetid://9051".into()),
        ..Default::default()
    };
    dress(&mut doc, character, &look);
    assert!(!crate::avatar::allows_classic_face(&doc, character));
    look.body_parts.clear();
    dress(&mut doc, character, &look);
    let instance = doc.dom.get_by_ref(head).unwrap();
    assert_eq!(instance.class, "MeshPart");
    assert!(doc.find_child(head, "FaceControls").is_some());
    let part = part_draw(&doc, instance).unwrap();
    assert_eq!(part.decals.len(), 1);
    assert_eq!(part.decals[0].id, source);
}
