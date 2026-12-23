//! Separate process because Nexa's offline switch is irreversible.
use egui::{Context, RawInput};
use roblox_editor_core::{assets, default_scripts, offline, studio_vfs};
use roblox_editor_engine::runtime::Side;
use roblox_editor_player::game::Game;

/// A player without a Studio folder walks and jumps to the same sounds as on
/// the website: the host's script snapshot starts them, the bundled recordings
/// are played.
#[test]
#[ignore = "set ROBLOX_EDITOR_CACHE_DIR to a folder with the host's nexa-scripts.bin, and HOME and XDG_DATA_HOME to an empty one"]
fn a_walk_with_a_jump_is_heard_without_studio() {
    offline::enable();
    assert!(default_scripts::studio_dir().is_none(), "Studio's own files hide the gap");
    studio_vfs::load_cached_avatar();
    let step = assets::resolve("rbxasset://sounds/action_footsteps_plastic.mp3", None);
    assert!(!step.is_some_and(|p| p.is_file()), "Studio's own sounds hide the recordings");

    let mut game = Game::new(None);
    let context = Context::default();
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_joined();
    let mut tick = |game: &mut Game, count: usize| {
        for _ in 0..count {
            context.begin_pass(RawInput { focused: true, ..Default::default() });
            game.play_tick(&context, 1.0 / 60.0, &mut (), true, false);
            context.end_pass().textures_delta.clear();
        }
    };
    tick(&mut game, 60);
    let run = |game: &mut Game, source: &str| assert_eq!(game.run_luau(Side::Client, source), None);
    run(
        &mut game,
        r#"
        local player = game.Players.LocalPlayer
        assert(player.PlayerScripts:FindFirstChild("RbxCharacterSounds"), "no sound script")
        local root = player.Character.HumanoidRootPart
        _G.heard = {}
        for _, name in {"Running", "Jumping"} do
            root:WaitForChild(name, 1):GetPropertyChangedSignal("Playing"):Connect(function()
                if root[name].Playing then _G.heard[name] = true end
            end)
        end
        game:GetService("RunService"):BindToRenderStep("walk", Enum.RenderPriority.Character.Value - 1, function()
            player.Character.Humanoid:Move(Vector3.xAxis)
        end)
    "#,
    );
    tick(&mut game, 60);
    run(&mut game, "assert(_G.heard.Running, 'no steps') _G.heard = {} game.Players.LocalPlayer.Character.Humanoid.Jump = true");
    tick(&mut game, 120);
    // Roblox's script plays the landing sound only after a long fall.
    run(&mut game, "assert(_G.heard.Jumping, 'no jump') assert(_G.heard.Running, 'no steps after the jump')");
}
