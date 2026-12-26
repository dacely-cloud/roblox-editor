//! End-to-end tests exercise the same loader and player that the WASM host uses.
use glam::Vec3;
use rbx_dom_weak::{
    types::{CFrame, Variant, Vector3},
    InstanceBuilder,
};
use roblox_editor_core::doc::{DocKind, Document};
use roblox_editor_player::{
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
    roblox_editor_core::offline::enable();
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
    roblox_editor_core::offline::enable();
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
        assert!(!game.show_core_gui, "model stages have no avatar HUD");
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

#[test]
fn place_uses_the_client_hud_and_routes_escape_to_the_game_menu() {
    roblox_editor_core::offline::enable();
    let mut game = Game::new(None);
    game.keep_game_settings = false;
    game.allow_multi_window = false;
    game.show_core_gui = false;
    let ctx = egui::Context::default();
    let kind = PreviewDocument::decode(
        DocKind::Place,
        "HUD".into(),
        include_bytes!("../../../../../checks/nexa-preview/hud.rbxlx").to_vec(),
    )
    .unwrap()
    .install(&mut game);
    assert!(game.show_core_gui);
    preview::start(&mut game, kind);
    for _ in 0..60 {
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    }
    assert!(game.play_game_input());
    assert!(game
        .doc
        .find_named(game.doc.dom.root_ref(), "TaskUI")
        .is_some());
    // Installed CoreScripts own their own hierarchy. Check the visibility
    // applied by the real preview viewport regardless of the UI provider.
    game.gui.hide_core_gui = true;
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800., 600.),
        )),
        focused: true,
        ..Default::default()
    };
    let mut output = ctx.run_ui(raw, |ui| {
        game.preview_viewport(ui, roblox_editor_core::time::Instant::now(), kind);
    });
    output.textures_delta.clear();
    assert!(!game.gui.hide_core_gui);
    // Escape is routed by Roblox editor only when CoreScripts are absent.
    game.play.as_mut().unwrap().game.core_scripts_active = false;
    for open in [true, false] {
        let mut raw = egui::RawInput::default();
        for pressed in [true, false] {
            raw.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        ctx.run_ui(raw, |_| game.game_keys(&ctx, true)).textures_delta.clear();
        assert_eq!(game.play.as_ref().unwrap().game.menu_open, open);
    }
    // The selection belongs to this player rather than the running client.
    // L20 and L21 request the same samples but are distinct quality profiles.
    use egui::Key;
    assert_eq!(game.quality_profile().unwrap().level(), 21);
    for (key, expected) in [
        (Key::F10, 21),
        (Key::ArrowLeft, 20),
        (Key::Home, 1),
        (Key::ArrowLeft, 1),
        (Key::ArrowRight, 2),
        (Key::End, 21),
        (Key::ArrowRight, 21),
        (Key::ArrowLeft, 20),
    ] {
        assert!(game.game_menu_keys(&[key]));
        assert_eq!(game.quality_profile().unwrap().level(), expected);
    }
    game.stop_play(&mut ());
    assert!(!game.play_game_input());
    assert_eq!(game.quality_profile().unwrap().level(), 20);
    preview::start(&mut game, kind);
    assert!(game.is_playing());
    assert_eq!(game.quality_profile().unwrap().level(), 20);
    game.stop_play(&mut ());
}
