//! Separate process because Nexa's offline switch is irreversible.
use egui::{Context, Event, Key, RawInput};
use rbx_dom_weak::{
    types::{ContentId, Variant, Vector3},
    ustr, InstanceBuilder,
};
use roblox_editor_core::{offline, studio_vfs};
use roblox_editor_engine::{
    rig::{self, RigType},
    runtime::{domains::anim::anim_tracks, Side},
};
use roblox_editor_player::game::Game;
use std::time::{Duration, Instant};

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
fn anonymous_r15_walks_with_the_upstream_appearance_and_respects_custom_characters() {
    offline::enable();
    // With a runtime-provided snapshot, exercise both the template and appearance paths.
    // The default test run uses Roblox editor's original offline block rig.
    studio_vfs::load_cached_avatar();
    let mut game = Game::new(None);
    // Keep the whole stride on level ground. The default pad ends six studs
    // from the spawn and drops the walker a stud before we sample the pose.
    let pad = game
        .doc
        .find_child(game.doc.workspace().unwrap(), "SpawnLocation")
        .unwrap();
    game.doc.set_prop_live(
        pad,
        ustr("Size"),
        Variant::Vector3(Vector3::new(48.0, 1.0, 48.0)),
    );
    let context = Context::default();
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_joined();
    // Local appearance must not spend 128 frames waiting for the web.
    tick(&mut game, &context, 30);
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
        local ch = game.Players.LocalPlayer.Character
        assert(ch.Humanoid.RigType == Enum.HumanoidRigType.R15)
        assert(ch.Animate.walk.WalkAnim and ch.Animate.run.RunAnim)
        assert(ch.Head.Color == Color3.fromRGB(245, 205, 48))
        assert(ch.UpperTorso.Color == Color3.fromRGB(13, 105, 172))
        assert(ch.LeftFoot.Color == Color3.fromRGB(164, 189, 71))
        assert(not ch:FindFirstChild("Side Sweep"))
        assert(not ch.UpperTorso:FindFirstChild("Mesh"))
        _G.start = ch.HumanoidRootPart.Position
    "#
        ),
        None
    );
    if studio_vfs::avatar_installed() {
        assert_eq!(
            game.run_luau(
                Side::Client,
                r#"
            local ch = game.Players.LocalPlayer.Character
            assert(ch.UpperTorso:IsA("MeshPart"))
            assert(ch.Head:IsA("MeshPart") and ch.Head.Neck.Part1 == ch.Head)
            assert(ch.Head.MeshId:match("11445807850$"))
            assert(ch.Head.TextureID:match("11445807951$"))
        "#
            ),
            None
        );
    }
    game.phys.ingest_events(&[Event::Key {
        key: Key::W,
        physical_key: Some(Key::W),
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    // A stock clip is baked immediately on a cache miss. A cached clip is
    // decoded by a worker, which can still be queued after 45 fast ticks.
    // Give the worker wall time without advancing the walker any farther.
    let started = Instant::now();
    for _ in 0..45 {
        while anim_tracks::clip_decodes_pending() && started.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        tick(&mut game, &context, 1);
    }
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
        local ch = game.Players.LocalPlayer.Character
        local travel = ch.HumanoidRootPart.Position - _G.start
        assert(Vector3.new(travel.X, 0, travel.Z).Magnitude > 2, tostring(travel))
        local hum = ch.Humanoid
        assert(hum:GetState() == Enum.HumanoidStateType.Running, tostring(hum:GetState()))
        local moving, tracks = false, {}
        for _, track in hum.Animator:GetPlayingAnimationTracks() do
            if track.IsPlaying and track.Animation then
                local id = track.Animation.AnimationId
                table.insert(tracks, id .. " length " .. track.Length)
                local number = id:match("%d+$")
                if track.Length > 0 and (number == "913376220" or number == "913402848") then moving = true end
            end
        end
        assert(moving, "Expected a loaded R15 run or walk clip, playing " .. table.concat(tracks, ", "))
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
        hat.Name = "Side Sweep"
        hat.Parent = ch
        ch.Humanoid:ApplyDescription(Instance.new("HumanoidDescription"))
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

    // An authored StarterCharacter, including its face, always wins over the stock rig.
    let mut game = Game::new(None);
    let sp = game
        .doc
        .find_child(game.doc.dom.root_ref(), "StarterPlayer")
        .unwrap();
    let custom = game.doc.dom.insert(
        sp,
        rig::build_default(
            "StarterCharacter",
            RigType::R15,
            &rig::BodyColors {
                head: [92, 43, 143],
                ..Default::default()
            },
            &rig::Scales::default(),
            InstanceBuilder::new("Humanoid"),
        ),
    );
    let head = game.doc.find_named(custom, "Head").unwrap();
    game.doc.dom.insert(
        head,
        InstanceBuilder::new("Decal")
            .with_name("face")
            .with_property("Texture", ContentId::from("rbxassetid://987654")),
    );
    game.start_play_joined();
    tick(&mut game, &context, 30);
    assert_eq!(
        game.run_luau(
            Side::Client,
            r#"
        local ch = game.Players.LocalPlayer.Character
        assert(ch.Head:IsA("Part") and ch.Head.Color == Color3.fromRGB(92, 43, 143))
        assert(ch.Head.face.Texture == "rbxassetid://987654")
    "#
        ),
        None
    );
    game.stop_play(&mut ());
}

/// The host delivers a description's clothing and face after the character is made, so the character
/// must already hold them for the pictures to appear on it.
#[test]
fn characters_from_a_description_keep_the_clothing_and_face_their_host_delivers_later() {
    offline::enable();
    let mut game = Game::new(None);
    let context = Context::default();
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_joined();
    tick(&mut game, &context, 30);
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
        -- IDs that no local asset cache holds.
        local d = Instance.new("HumanoidDescription")
        d.Shirt, d.Pants, d.GraphicTShirt, d.Face = 9000000000000011, 9000000000000012, 9000000000000013, 9000000000000014
        local function worn(ch)
            assert(ch.Shirt.ShirtTemplate == "rbxassetid://9000000000000011", ch.Shirt.ShirtTemplate)
            assert(ch.Pants.PantsTemplate == "rbxassetid://9000000000000012", ch.Pants.PantsTemplate)
            assert(ch["Shirt Graphic"].Graphic == "rbxassetid://9000000000000013")
            assert(ch.Head.face.Texture == "rbxassetid://9000000000000014", ch.Head.face.Texture)
        end
        task.spawn(function()
            local ch = game.Players:CreateHumanoidModelFromDescription(d, Enum.HumanoidRigType.R6)
            ch.Parent = workspace
            worn(ch)
            -- One description: the next ApplyDescription compares with it.
            local kept = 0
            for _, x in ch.Humanoid:GetChildren() do
                kept += if x:IsA("HumanoidDescription") then 1 else 0
            end
            assert(kept == 1, kept)
            ch.Humanoid:ApplyDescriptionReset(Instance.new("HumanoidDescription"))
            assert(not ch:FindFirstChildOfClass("Shirt"))
            ch.Humanoid:ApplyDescription(d)
            worn(ch)
            workspace:SetAttribute("Worn", true)
        end)
    "#
        ),
        None
    );
    tick(&mut game, &context, 120);
    assert_eq!(
        game.run_luau(Side::Server, r#"assert(workspace:GetAttribute("Worn"))"#),
        None
    );
}
