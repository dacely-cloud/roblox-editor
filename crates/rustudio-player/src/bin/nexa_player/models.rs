//! End-to-end tests exercise the same loader and player that the WASM host uses.
use glam::Vec3;
use rbx_dom_weak::{
    types::{CFrame, Variant, Vector3},
    InstanceBuilder,
};
use rustudio_core::doc::{DocKind, Document};
use rustudio_player::{
    game::Game,
    preview::{self, kind_from_name, Error, PreviewDocument},
};

#[test]
fn file_names_select_only_supported_place_and_model_formats() {
    for (file, kind) in [
        ("prop.rbxm", DocKind::Model),
        ("scene.RBXMX", DocKind::Model),
        ("place.rbxl", DocKind::Place),
        ("place.RBXLX", DocKind::Place),
    ] {
        assert_eq!(kind_from_name(file), Ok(kind));
    }
    assert_eq!(kind_from_name("model.rbxm.exe"), Err(Error::Invalid));
}

#[test]
fn models_must_have_insertable_content_and_clips_need_a_rig() {
    for (class, error) in [
        ("Workspace", Error::Invalid),
        ("Plugin", Error::Invalid),
        ("KeyframeSequence", Error::NeedsRig),
    ] {
        let xml = format!(
            r#"<roblox version="4"><Item class="{class}" referent="item"><Properties/></Item></roblox>"#
        );
        assert_eq!(
            PreviewDocument::decode(DocKind::Model, "test".into(), xml.into_bytes()).err(),
            Some(error),
        );
    }
}

#[test]
fn multiple_roots_keep_joints_and_standalone_effects_get_a_mount() {
    rustudio_core::offline::enable();
    let mut doc = Document::empty();
    let root = doc.dom.root_ref();
    let a = doc
        .dom
        .insert(root, InstanceBuilder::new("Part").with_name("A"));
    let b = doc
        .dom
        .insert(root, InstanceBuilder::new("Part").with_name("B"));
    doc.dom.insert(
        a,
        InstanceBuilder::new("Motor6D")
            .with_name("Joint")
            .with_property("Part0", a)
            .with_property("Part1", b),
    );
    doc.dom.insert(a, InstanceBuilder::new("KeyframeSequence"));
    let fx = doc.dom.insert(
        root,
        InstanceBuilder::new("ParticleEmitter").with_name("Smoke"),
    );
    let mut game = Game::new(None);
    for xml in [false, true] {
        let bytes = doc.encode(&[a, b, fx], xml).unwrap();
        PreviewDocument::decode(DocKind::Model, "Rig".into(), bytes)
            .unwrap()
            .install(&mut game);
        let workspace = game.doc.workspace().unwrap();
        let part = game.doc.find_named(workspace, "A").unwrap();
        let joint = game.doc.find_named(part, "Joint").unwrap();
        let other = game.doc.find_named(workspace, "B").unwrap();
        assert_eq!(game.doc.prop(joint, "Part1"), Some(Variant::Ref(other)));
        let mount = game.doc.find_named(workspace, "PreviewOrigin").unwrap();
        assert!(game.doc.find_named(mount, "Smoke").is_some());
        assert_eq!(
            game.doc.prop(mount, "Transparency"),
            Some(Variant::Float32(1.0))
        );
    }
}

#[test]
fn model_script_waits_for_play_and_stop_returns_to_the_fitted_preview() {
    rustudio_core::offline::enable();
    let mut doc = Document::empty();
    let mut cf = CFrame::identity();
    cf.position = Vector3::new(700.0, 16.0, -450.0);
    let part = doc.dom.insert(
        doc.dom.root_ref(),
        InstanceBuilder::new("Part")
            .with_name("Before")
            .with_property("CFrame", cf)
            .with_property("Size", Vector3::new(7.0, 5.0, 3.0))
            .with_property("Anchored", true)
            .with_child(
                InstanceBuilder::new("Script")
                    .with_property("Source", "script.Parent.Name = 'Running'".to_string()),
            ),
    );
    let mut game = Game::new(None);
    game.keep_game_settings = false;
    game.allow_multi_window = false;
    game.show_core_gui = false;
    let ctx = egui::Context::default();
    for xml in [false, true] {
        let model = PreviewDocument::decode(
            DocKind::Model,
            "Beacon".into(),
            doc.encode(&[part], xml).unwrap(),
        )
        .unwrap();
        let kind = model.install(&mut game);
        let focus = Vec3::new(700.0, 16.0, -450.0);
        let initial = game.cam.pos;
        assert!(game.cam.focus.distance(focus) < 0.001);
        assert!(!game.is_playing());
        let has_part =
            |g: &Game, name: &str| g.doc.find_named(g.doc.workspace().unwrap(), name).is_some();
        for _ in 0..2 {
            assert!(has_part(&game, "Before"));
            preview::start(&mut game, kind);
            for _ in 0..45 {
                game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            }
            assert!(has_part(&game, "Running"));
            assert!(!game.play_has_character());
            assert!(game.cam.pos.distance(initial) < 0.01);
            game.stop_play(&mut ());
            assert!(has_part(&game, "Before"));
            assert_eq!(game.cam.pos, initial);
        }
    }
}
