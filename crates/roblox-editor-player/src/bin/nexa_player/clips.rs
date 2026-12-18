//! Staged avatar motion uses the same document, joints and Animator as Play.
use rbx_dom_weak::{
    types::{CFrame, Variant},
    InstanceBuilder,
};
use roblox_editor_core::doc::{DocKind, Document};
use roblox_editor_engine::runtime::Side;
use roblox_editor_player::{
    game::Game,
    preview::{self, Error, PreviewDocument},
};

fn clip(parts: &[&str], xml: bool, script: bool) -> Vec<u8> {
    let mut doc = Document::empty();
    let sequence = doc.dom.insert(
        doc.dom.root_ref(),
        InstanceBuilder::new("KeyframeSequence")
            .with_name("Lift")
            .with_property("Loop", true),
    );
    for (time, y) in [(0.0_f32, 0.), (0.5, 1.), (1., 0.)] {
        let mut parent = doc.dom.insert(
            sequence,
            InstanceBuilder::new("Keyframe").with_property("Time", time),
        );
        for (index, name) in parts.iter().enumerate() {
            let driven = index == parts.len() - 1;
            let mut cf = CFrame::identity();
            if driven {
                cf.position.y = y;
            }
            parent = doc.dom.insert(
                parent,
                InstanceBuilder::new("Pose")
                    .with_name(*name)
                    .with_property("Weight", if driven { 1.0_f32 } else { 0.0 })
                    .with_property("CFrame", cf),
            );
        }
    }
    if script {
        doc.dom.insert(sequence, InstanceBuilder::new("Script"));
    }
    doc.encode(&[sequence], xml).unwrap()
}

fn decode(bytes: Vec<u8>) -> Result<PreviewDocument, Error> {
    PreviewDocument::decode(DocKind::Model, "Lift".into(), bytes)
}

#[test]
fn custom_hierarchies_and_embedded_code_do_not_get_an_automatic_rig() {
    for parts in [
        ["Root", "Torso", "Right Arm"],
        ["HumanoidRootPart", "LowerTorso", "Right Arm"],
        ["HumanoidRootPart", "Torso", "Hat"],
    ] {
        assert_eq!(
            decode(clip(&parts, false, false)).err(),
            Some(Error::NeedsRig)
        );
    }
    let parts = ["HumanoidRootPart", "Torso", "Right Arm"];
    assert_eq!(
        decode(clip(&parts, true, true)).err(),
        Some(Error::NeedsRig)
    );
}

#[test]
fn standalone_clips_move_a_real_limb_and_restore_the_rest_pose_on_stop() {
    roblox_editor_core::offline::enable();
    let mut game = Game::new(None);
    game.keep_game_settings = false;
    game.allow_multi_window = false;
    let ctx = egui::Context::default();
    let r6 = ["HumanoidRootPart", "Torso", "Right Arm"];
    let r15 = [
        "HumanoidRootPart",
        "LowerTorso",
        "UpperTorso",
        "RightUpperArm",
    ];
    for parts in [&r6[..], &r15[..]] {
        for xml in [false, true] {
            let kind = decode(clip(parts, xml, false)).unwrap().install(&mut game);
            let world = game.doc.workspace().unwrap();
            let template = game.doc.find_named(world, "StartPose").unwrap();
            let limb = parts.last().unwrap();
            let rest = game.doc.find_named(template, limb).unwrap();
            let initial = game.doc.prop(rest, "CFrame");
            assert!(!game.show_core_gui);
            for _ in 0..2 {
                preview::start(&mut game, kind);
                let mut samples = Vec::new();
                for _ in 0..85 {
                    game.play_tick(&ctx, 1. / 60., &mut (), true, false);
                    let Some(doc) = game.play_side_doc_mut(Side::Client) else {
                        continue;
                    };
                    let Some(rig) = doc.find_named(doc.workspace().unwrap(), "PreviewRig") else {
                        continue;
                    };
                    let part = doc.find_named(rig, limb).unwrap();
                    if let Some(Variant::CFrame(cf)) = doc.prop(part, "CFrame") {
                        samples.push(cf.position.y);
                    }
                }
                let min = samples.iter().copied().fold(f32::INFINITY, f32::min);
                let max = samples.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                assert!(
                    max - min > 0.8,
                    "{limb}: {min}..{max} ({} samples)",
                    samples.len()
                );
                assert!(!game.play_has_character());
                game.stop_play(&mut ());
                assert_eq!(game.doc.prop(rest, "CFrame"), initial);
                assert!(game.doc.find_named(world, "PreviewRig").is_none());
            }
        }
    }
}
