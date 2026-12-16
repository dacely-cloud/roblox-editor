//! Separate process because Nexa's offline switch is irreversible.
use egui::{Context, Event, Key, RawInput};
use rbx_dom_weak::{types::Variant, ustr};
use rustudio_core::{assets, mesh, offline};
use rustudio_engine::{rig::RigType, runtime::Side};
use rustudio_player::game::Game;

fn tick(game: &mut Game, context: &Context, count: usize) {
    for _ in 0..count {
        context.begin_pass(RawInput {
            focused: true,
            ..Default::default()
        });
        game.play_tick(context, 1.0 / 60.0, &mut (), true, false);
        context.end_pass().textures_delta.clear();
    }
}

#[test]
fn anonymous_r15_walks_with_an_animator_and_removable_appearance() {
    offline::enable();
    let mut game = Game::new(None);
    let context = Context::default();
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_joined();
    // Local guest appearance must not spend 128 frames waiting for the web.
    tick(&mut game, &context, 30);
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
        local ch = game.Players.LocalPlayer.Character
        assert(ch.Humanoid.RigType == Enum.HumanoidRigType.R15)
        assert(ch.Animate.walk.WalkAnim and ch.Animate.run.RunAnim)
        assert(ch.UpperTorso.Mesh and ch.LeftFoot.Mesh and ch.RightHand.Mesh)
        assert(ch.Head.Color ~= Color3.fromRGB(245, 205, 48))
        local hair = ch["Side Sweep"].Handle
        assert(hair.AccessoryWeld.Part1 == ch.Head and not hair.CanCollide and not hair.CanTouch)
        assert((hair.Position - ch.Head.Position).Magnitude < 1)
        _G.start = ch.HumanoidRootPart.Position
    "#
        ),
        None
    );
    for name in ["body", "hair"] {
        let id = format!("rbxtemp://rustudio/avatar/guest-{name}.mesh");
        let bytes = assets::generated(&id).unwrap();
        let geometry = mesh::parse(&bytes).unwrap();
        assert!(!geometry.positions.is_empty());
        for (triangle, normals) in geometry
            .positions
            .chunks_exact(3)
            .zip(geometry.normals.chunks_exact(3))
        {
            let normal = (triangle[1] - triangle[0]).cross(triangle[2] - triangle[0]);
            assert!(normals.iter().all(|n| n.dot(normal) > 0.0));
        }
    }
    game.phys.ingest_events(&[Event::Key {
        key: Key::W,
        physical_key: Some(Key::W),
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    tick(&mut game, &context, 45);
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
        local ch = game.Players.LocalPlayer.Character
        assert((ch.HumanoidRootPart.Position - _G.start).Magnitude > 2)
        local moving = false
        for _, track in ch.Humanoid.Animator:GetPlayingAnimationTracks() do
            if track.IsPlaying and track.Length > 0 and track.Animation then
                local id = track.Animation.AnimationId:match("%d+$")
                if id == "913376220" or id == "913402848" then moving = true end
            end
        end
        assert(moving, "Expected a loaded R15 run or walk clip")
        _G.knee = ch:FindFirstChild("LeftKnee", true).Transform
    "#
        ),
        None
    );
    tick(&mut game, &context, 9);
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
        local ch = game.Players.LocalPlayer.Character
        assert(ch:FindFirstChild("LeftKnee", true).Transform ~= _G.knee, "Frozen knee")
    "#
        ),
        None
    );
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
        local ch = game.Players:GetPlayers()[1].Character
        local hat = Instance.new("Accessory")
        hat.Name = "Custom"
        hat.Parent = ch
        ch.Humanoid:ApplyDescription(Instance.new("HumanoidDescription"))
        assert(not ch:FindFirstChild("Side Sweep") and not ch.UpperTorso:FindFirstChild("Mesh"))
        assert(hat.Parent == ch, "A game accessory must survive ApplyDescription")
    "#
        ),
        None
    );
    game.stop_play(&mut ());

    // Explicit opt-outs and R6 keep their own body and animation slots.
    for rig in [RigType::R6, RigType::R15] {
        let mut game = Game::new(None);
        game.play_rig = Some(rig);
        let sp = game
            .doc
            .find_child(game.doc.dom.root_ref(), "StarterPlayer")
            .unwrap();
        game.doc.dom.get_by_ref_mut(sp).unwrap().properties.insert(
            ustr("LoadCharacterAppearance"),
            Variant::Bool(rig == RigType::R6),
        );
        game.start_play_joined();
        tick(&mut game, &context, 60);
        assert_eq!(
            game.run_luau(
                Side::Client,
                r#"
            local ch = game.Players.LocalPlayer.Character
            assert(not ch:FindFirstChild("Side Sweep"))
            if ch.Humanoid.RigType == Enum.HumanoidRigType.R6 then
                assert(ch.Torso and ch.Animate.walk.WalkAnim.AnimationId:match("180426354$"))
            else
                assert(not ch.UpperTorso:FindFirstChild("Mesh"))
            end
        "#
            ),
            None
        );
        game.stop_play(&mut ());
    }
}
