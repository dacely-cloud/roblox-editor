//! Bodies that fall land on their legs, from any height and at any frame rate.

use roblox_editor_engine::runtime::Side;

use crate::game::Game;

/// Frame lengths in turn: 60, 30, 15 and 144 frames a second, and a computer that stutters.
const FRAMES: [&[f32]; 5] = [&[1.0 / 60.0], &[1.0 / 30.0], &[1.0 / 15.0], &[1.0 / 144.0], &[1.0 / 60.0, 1.0 / 25.0, 1.0 / 144.0, 1.0 / 50.0, 1.0 / 20.0]];

fn play(frames: &[f32]) -> Game {
    let mut game = Game::new(None);
    game.fixed_dt = Some(frames[0]);
    game.start_play_multi_joined(1);
    run(&mut game, frames, 0.5);
    game
}

fn run(game: &mut Game, frames: &[f32], seconds: f32) {
    let (mut time, mut dts) = (0.0, frames.iter().cycle());
    while time < seconds {
        let dt = *dts.next().unwrap();
        game.fixed_dt = Some(dt);
        game.play_tick(&egui::Context::default(), dt, &mut (), true, false);
        time += dt;
    }
}

/// NPCs of both rigs fall from 10 to 500 studs on a flat floor, on a slope, on the edge of a
/// part and one after the other on the same spot. None is thrown up or far aside. (From about
/// 300 studs on the legs are too short for the speed: the body strikes the floor, and may hop.
/// Two that strike there one on the other are left to their bounce. At 15 frames a second a body
/// may slide up to 2.5 studs along the slope, and stand up to half a stud higher.)
#[test]
fn npcs_land_on_their_legs_from_any_height() {
    let mut bad = Vec::new();
    for frames in FRAMES {
        let mut game = play(frames);
        assert_eq!(
            game.run_luau(
                Side::Server,
                r#"
                local function slab(at, size)
                    local part = Instance.new("Part")
                    part.Anchored, part.Size, part.CFrame, part.Parent = true, size, at, workspace
                    return part
                end
                local own, far = {}, 2000
                for _, rig in { Enum.HumanoidRigType.R6, Enum.HumanoidRigType.R15 } do
                    own[rig] = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), rig)
                end
                _G.falls = {}
                local row = 0
                for rig, body in own do
                    for _, where in { "flat", "slope", "edge", "second" } do
                        row += 1
                        for i = 0, 15 do
                            local height = 10 * 50 ^ (i / 15)
                            local at = Vector3.new(far + i * 14, 0, row * 14)
                            local turn = if where == "slope" then CFrame.Angles(0, 0, math.rad(20)) else CFrame.identity
                            slab(CFrame.new(at) * turn * CFrame.new(if where == "edge" then 4.5 else 0, -1, 0), Vector3.new(10, 2, 10))
                            for n = 1, if where == "second" then 2 else 1 do
                                local npc = body:Clone()
                                npc:PivotTo(CFrame.new(at + Vector3.new(0, 3 + height + (n - 1) * 12, 0)))
                                npc.Parent = workspace
                                table.insert(_G.falls, { root = npc.HumanoidRootPart, at = at, side = 0, up = 0, low = 99, height = height + (n - 1) * 12, name = `{rig.Name} {where} {n}` })
                            end
                        end
                    end
                end
                game:GetService("RunService").Heartbeat:Connect(function()
                    for _, f in _G.falls do
                        local p, down = f.root.Position - f.at, f.root.AssemblyLinearVelocity.Y
                        f.landed = f.landed or down > -1 and p.Y < f.height
                        f.side = math.max(f.side, Vector3.new(p.X, 0, p.Z).Magnitude)
                        if f.landed then f.up = math.max(f.up, p.Y) end
                        f.low = math.min(f.low, p.Y)
                    end
                end)
                "#
            ),
            None
        );
        run(&mut game, frames, 4.0);
        let slow = frames[0] > 0.05;
        assert_eq!(game.run_luau(Side::Server, &format!("_G.slow = {slow}")), None);
        let told = game.run_luau(
            Side::Server,
            r#"
            local bad = {}
            for _, f in _G.falls do
                local second = f.name:find("second") ~= nil
                local great = f.height > 250
                local up = (if second then (if great then math.huge else 11) elseif great then 6 else 4) + (if _G.slow then 0.5 else 0)
                local side = if second then 5 elseif (great or _G.slow) and f.name:find("slope") then 2.5 elseif great then 1 else 0.5
                if not f.landed or f.up > up or f.side > side then
                    table.insert(bad, string.format("%s, %.1f studs: up to %.1f, %.2f aside, down to %.2f, landed %s", f.name, f.height, f.up, f.side, f.low, tostring(f.landed)))
                end
            end
            assert(#bad == 0, table.concat(bad, "\n"))
            "#,
        );
        bad.extend(told.map(|t| format!("frames of {frames:?}: {t}")));
        game.stop_play(&mut ());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The same for a player's own character, which its own computer moves.
#[test]
fn a_player_lands_on_its_legs_from_any_height() {
    let mut bad = Vec::new();
    for frames in FRAMES {
        let mut game = play(frames);
        for (i, slope) in (0..24).flat_map(|i| [(i, 0), (i, 20)]) {
            let height = 10.0 * 50f32.powf(i as f32 / 23.0);
            let told = game.run_luau(
                Side::Client,
                &format!(
                    r#"
                    local root = game.Players.LocalPlayer.Character.HumanoidRootPart
                    if not _G.fall then
                        _G.floor = Instance.new("Part")
                        _G.floor.Anchored, _G.floor.Size, _G.floor.Parent = true, Vector3.new(60, 2, 60), workspace
                        game:GetService("RunService").Heartbeat:Connect(function()
                            local f, p = _G.fall, root.Position - Vector3.new(3000, 0, 0)
                            f.landed = f.landed or p.Y < 6 and root.AssemblyLinearVelocity.Y > -1
                            f.side = math.max(f.side, Vector3.new(p.X, 0, p.Z).Magnitude)
                            if f.landed then f.up = math.max(f.up, p.Y) end
                            f.low = math.min(f.low, p.Y)
                        end)
                    end
                    _G.floor.CFrame = CFrame.new(3000, 0, 0) * CFrame.Angles(0, 0, math.rad({slope})) * CFrame.new(0, -1, 0)
                    _G.fall = {{ side = 0, up = 0, low = 99 }}
                    root.CFrame, root.AssemblyLinearVelocity, root.AssemblyAngularVelocity = CFrame.new(3000, 3 + {height}, 0), Vector3.zero, Vector3.zero
                    "#
                ),
            );
            assert_eq!(told, None);
            // (At 15 frames a second only 12 of a frame's 16 world steps run: a third more time.)
            run(&mut game, frames, ((2.0 * height / 196.2).sqrt() + 0.6) * 4.0 / 3.0);
            let (up, side) = match (height > 250.0, slope) {
                (true, 0) => (6, 1.0),
                (true, _) => (6, 2.5),
                (false, _) => (4, 0.5),
            };
            let told = game.run_luau(
                Side::Client,
                &format!("local f = _G.fall assert(f.landed and f.up < {up} and f.side < {side}, string.format('up to %.1f, %.2f aside, down to %.2f, landed %s', f.up, f.side, f.low, tostring(f.landed)))"),
            );
            bad.extend(told.map(|t| format!("{height:.1} studs on a slope of {slope}, frames of {frames:?}: {t}")));
        }
        game.stop_play(&mut ());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A player and NPCs that come down at 100 to 450 studs a second stay above a floor 0.2 studs thick.
#[test]
fn a_fast_fall_does_not_go_through_a_thin_floor() {
    let mut bad = Vec::new();
    for frames in FRAMES {
        let mut game = play(frames);
        for (side, z, body) in [
            (Side::Server, 0, "game.Players:CreateHumanoidModelFromDescription(Instance.new('HumanoidDescription'), Enum.HumanoidRigType.R15)"),
            (Side::Client, 200, "game.Players.LocalPlayer.Character"),
        ] {
            for speed in [100, 200, 300, 450] {
                let told = game.run_luau(
                    side,
                    &format!(
                        r#"
                        if not _G.thin then
                            _G.thin = Instance.new("Part")
                            _G.thin.Anchored, _G.thin.Size, _G.thin.Position, _G.thin.Parent = true, Vector3.new(60, 0.2, 60), Vector3.new(5000, 50, {z}), workspace
                            _G.body = {body}
                            _G.body.Parent = workspace
                            game:GetService("RunService").Heartbeat:Connect(function() _G.low = math.min(_G.low, _G.body.HumanoidRootPart.Position.Y - 50) end)
                        end
                        local root = _G.body.HumanoidRootPart
                        _G.low = 99
                        root.CFrame = CFrame.new(5000, 50 + 3 + {speed} * 0.21, {z})
                        root.AssemblyLinearVelocity, root.AssemblyAngularVelocity = Vector3.new(0, -{speed}, 0), Vector3.zero
                        "#
                    ),
                );
                assert_eq!(told, None);
                run(&mut game, frames, 1.0);
                let told = game.run_luau(side, "assert(_G.low > 0 and _G.low < 6, 'down to ' .. _G.low)");
                bad.extend(told.map(|t| format!("{side:?} at {speed} studs/s, frames of {frames:?}: {t}")));
            }
        }
        game.stop_play(&mut ());
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
