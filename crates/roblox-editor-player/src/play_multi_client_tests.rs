//! End-to-end multi-client ("Server & Clients") integration tests covering
//! both classic Play and Server Authority (`Workspace.AuthorityMode = Server`).

use rbx_dom_weak::InstanceBuilder;
use roblox_editor_engine::runtime::Side;

use crate::game::Game;

fn tick(game: &mut Game, n: usize) {
    let ctx = egui::Context::default();
    for _ in 0..n {
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    }
}

fn eval_server(game: &mut Game, expr: &str) -> String {
    let code = format!("error('RES[' .. tostring({expr}) .. ']', 0)");
    let err = game.run_luau(Side::Server, &code).unwrap_or_default();
    err.split("RES[")
        .nth(1)
        .and_then(|s| s.rsplit_once(']').map(|(inner, _)| inner.to_string()))
        .unwrap_or(err)
}

fn eval_client(game: &mut Game, idx: usize, expr: &str) -> String {
    let code = format!("error('RES[' .. tostring({expr}) .. ']', 0)");
    let err = game.run_luau_client(idx, &code).unwrap_or_default();
    err.split("RES[")
        .nth(1)
        .and_then(|s| s.rsplit_once(']').map(|(inner, _)| inner.to_string()))
        .unwrap_or(err)
}

/// 3 clients join: distinct Player1..Player3 identities (`UserId -1..-3`),
/// each client has its own `Players.LocalPlayer`, sees all 3 players, and all
/// 3 characters spawn at non-overlapping positions.
#[test]
fn multi_client_join_identities_and_characters() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(3);
    tick(&mut game, 12);

    assert_eq!(game.play.as_ref().unwrap().client_count, 3);
    assert!(game.play.as_ref().unwrap().multi_client);

    let srv_players = eval_server(
        &mut game,
        r#"(function()
            local ps = game:GetService("Players"):GetPlayers()
            table.sort(ps, function(a, b) return a.Name < b.Name end)
            local out = {}
            for _, p in ps do
                table.insert(out, p.Name .. ":" .. tostring(p.UserId) .. ":" .. tostring(p.Character ~= nil))
            end
            return table.concat(out, ",")
        end)()"#,
    );
    assert_eq!(srv_players, "Player1:-1:true,Player2:-2:true,Player3:-3:true");

    for idx in 0..3 {
        let expected_name = format!("Player{}", idx + 1);
        let expected_uid = -(idx as i64 + 1);
        let lp = eval_client(
            &mut game,
            idx,
            r#"game:GetService("Players").LocalPlayer.Name .. ":" .. tostring(game:GetService("Players").LocalPlayer.UserId) .. ":" .. tostring(#game:GetService("Players"):GetPlayers())"#,
        );
        assert_eq!(lp, format!("{expected_name}:{expected_uid}:3"));
    }

    // Characters should not spawn on top of each other.
    let xs = eval_server(
        &mut game,
        r#"(function()
            local ps = game:GetService("Players")
            local p1 = ps.Player1.Character.HumanoidRootPart.Position
            local p2 = ps.Player2.Character.HumanoidRootPart.Position
            local p3 = ps.Player3.Character.HumanoidRootPart.Position
            return tostring((p1 - p2).Magnitude > 2) .. "|" .. tostring((p2 - p3).Magnitude > 2) .. "|" .. tostring((p1 - p3).Magnitude > 2)
        end)()"#,
    );
    assert_eq!(xs, "true|true|true");
}

/// FireClient routes ONLY to the target player, FireAllClients broadcasts to
/// every client, and FireServer passes the exact sending Player to OnServerEvent.
#[test]
fn multi_client_remote_event_routing() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let root = game.doc.dom.root_ref();
    let rs = game
        .doc
        .find_child(root, "ReplicatedStorage")
        .unwrap_or_else(|| {
            game.doc
                .dom
                .insert(root, InstanceBuilder::new("ReplicatedStorage").with_name("ReplicatedStorage"))
        });
    game.doc
        .dom
        .insert(rs, InstanceBuilder::new("RemoteEvent").with_name("Bus"));

    game.start_play_multi_joined(3);
    tick(&mut game, 4);

    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            _G.srv_log = {}
            local bus = game:GetService("ReplicatedStorage").Bus
            bus.OnServerEvent:Connect(function(plr, tag)
                table.insert(_G.srv_log, plr.Name .. ":" .. tostring(tag))
            end)
            "#,
        ),
        None
    );

    for idx in 0..3 {
        assert_eq!(
            game.run_luau_client(
                idx,
                r#"
                _G.cli_log = {}
                local bus = game:GetService("ReplicatedStorage").Bus
                bus.OnClientEvent:Connect(function(msg)
                    table.insert(_G.cli_log, tostring(msg))
                end)
                "#,
            ),
            None
        );
    }

    // Server sends targeted FireClient to Player2 only, plus FireAllClients to everyone.
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local bus = game:GetService("ReplicatedStorage").Bus
            local ps = game:GetService("Players")
            bus:FireClient(ps.Player2, "only_p2")
            bus:FireAllClients("all_hi")
            "#,
        ),
        None
    );
    // Client 0 (Player1) and Client 2 (Player3) fire to Server.
    assert_eq!(
        game.run_luau_client(0, r#"game:GetService("ReplicatedStorage").Bus:FireServer("from_1")"#),
        None
    );
    assert_eq!(
        game.run_luau_client(2, r#"game:GetService("ReplicatedStorage").Bus:FireServer("from_3")"#),
        None
    );
    tick(&mut game, 3);

    assert_eq!(eval_client(&mut game, 0, r#"table.concat(_G.cli_log, ",")"#), "all_hi");
    assert_eq!(eval_client(&mut game, 1, r#"table.concat(_G.cli_log, ",")"#), "only_p2,all_hi");
    assert_eq!(eval_client(&mut game, 2, r#"table.concat(_G.cli_log, ",")"#), "all_hi");
    assert_eq!(
        eval_server(&mut game, r#"table.concat(_G.srv_log, ",")"#),
        "Player1:from_1,Player3:from_3"
    );
}

/// Concurrent InvokeServer from multiple clients returns each reply ONLY to
/// the invoking client, and InvokeClient targets ONLY the specified player.
#[test]
fn multi_client_remote_function_isolation() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let root = game.doc.dom.root_ref();
    let rs = game
        .doc
        .find_child(root, "ReplicatedStorage")
        .unwrap_or_else(|| {
            game.doc
                .dom
                .insert(root, InstanceBuilder::new("ReplicatedStorage").with_name("ReplicatedStorage"))
        });
    game.doc
        .dom
        .insert(rs, InstanceBuilder::new("RemoteFunction").with_name("Rpc"));

    game.start_play_multi_joined(2);
    tick(&mut game, 4);

    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local rpc = game:GetService("ReplicatedStorage").Rpc
            rpc.OnServerInvoke = function(plr, n)
                return plr.Name .. ":" .. tostring(n * 2)
            end
            "#,
        ),
        None
    );

    for idx in 0..2 {
        assert_eq!(
            game.run_luau_client(
                idx,
                &format!(
                    r#"
                    local rpc = game:GetService("ReplicatedStorage").Rpc
                    _G.client_invoked = 0
                    rpc.OnClientInvoke = function(msg)
                        _G.client_invoked += 1
                        return "reply_c{idx}_" .. tostring(msg)
                    end
                    task.spawn(function()
                        _G.srv_reply = rpc:InvokeServer({val})
                    end)
                    "#,
                    val = (idx + 1) * 10
                ),
            ),
            None
        );
    }
    tick(&mut game, 4);

    assert_eq!(eval_client(&mut game, 0, "_G.srv_reply"), "Player1:20");
    assert_eq!(eval_client(&mut game, 1, "_G.srv_reply"), "Player2:40");

    // Server calls InvokeClient(Player2, "ping") — only Client 1 answers.
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local rpc = game:GetService("ReplicatedStorage").Rpc
            local p2 = game:GetService("Players").Player2
            task.spawn(function()
                _G.p2_answer = rpc:InvokeClient(p2, "ping")
            end)
            "#,
        ),
        None
    );
    tick(&mut game, 4);

    assert_eq!(eval_server(&mut game, "_G.p2_answer"), "reply_c1_ping");
    assert_eq!(eval_client(&mut game, 0, "_G.client_invoked"), "0");
    assert_eq!(eval_client(&mut game, 1, "_G.client_invoked"), "1");
}

/// PlayerGui and Backpack stay private to each owning client, while
/// leaderstats and equipped Tools in Workspace replicate to all clients.
#[test]
fn multi_client_player_gui_and_backpack_isolation() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let root = game.doc.dom.root_ref();
    let sp = game
        .doc
        .find_child(root, "StarterPack")
        .unwrap_or_else(|| {
            game.doc
                .dom
                .insert(root, InstanceBuilder::new("StarterPack").with_name("StarterPack"))
        });
    game.doc.dom.insert(
        sp,
        InstanceBuilder::new("Tool")
            .with_name("Sword")
            .with_child(InstanceBuilder::new("Part").with_name("Handle")),
    );
    let sg = game
        .doc
        .find_child(root, "StarterGui")
        .unwrap_or_else(|| {
            game.doc
                .dom
                .insert(root, InstanceBuilder::new("StarterGui").with_name("StarterGui"))
        });
    game.doc
        .dom
        .insert(sg, InstanceBuilder::new("ScreenGui").with_name("Hud"));

    game.start_play_multi_joined(2);
    tick(&mut game, 12);

    // Add a public leaderstats Folder under Player1 on the server.
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local p1 = game:GetService("Players").Player1
            local ls = Instance.new("Folder")
            ls.Name = "leaderstats"
            ls.Parent = p1
            "#,
        ),
        None
    );
    tick(&mut game, 3);

    let probe = r#"(function()
        local ps = game:GetService("Players")
        local p1, p2 = ps.Player1, ps.Player2
        return table.concat({
            tostring(p1:FindFirstChild("PlayerGui") ~= nil and p1.PlayerGui:FindFirstChild("Hud") ~= nil),
            tostring(p1:FindFirstChild("Backpack") ~= nil and p1.Backpack:FindFirstChild("Sword") ~= nil),
            tostring(p1:FindFirstChild("leaderstats") ~= nil),
            tostring(p2:FindFirstChild("PlayerGui") ~= nil and p2.PlayerGui:FindFirstChild("Hud") ~= nil),
            tostring(p2:FindFirstChild("Backpack") ~= nil and p2.Backpack:FindFirstChild("Sword") ~= nil),
        }, "|")
    end)()"#;

    assert_eq!(eval_client(&mut game, 0, probe), "true|true|true|false|true");
    assert_eq!(eval_client(&mut game, 1, probe), "false|true|true|true|true");

    // Equip Player1's Sword on the server: now BOTH clients see Sword in Player1's Character!
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local p1 = game:GetService("Players").Player1
            p1.Character.Humanoid:EquipTool(p1.Backpack.Sword)
            "#,
        ),
        None
    );
    tick(&mut game, 3);

    assert_eq!(
        eval_client(&mut game, 0, r#"workspace.Player1:FindFirstChild("Sword") ~= nil"#),
        "true"
    );
    assert_eq!(
        eval_client(&mut game, 1, r#"workspace.Player1:FindFirstChild("Sword") ~= nil"#),
        "true"
    );
}

/// Two characters move independently in physics and replicate their motion to
/// both clients.
#[test]
fn multi_client_independent_character_movement() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 15);

    let p1_start: f32 = eval_server(&mut game, "game.Players.Player1.Character.HumanoidRootPart.Position.X")
        .parse()
        .unwrap();
    let p2_start: f32 = eval_server(&mut game, "game.Players.Player2.Character.HumanoidRootPart.Position.X")
        .parse()
        .unwrap();

    // Client 0 walks -X (away from Player2), Client 1 walks +X (away from Player1)
    // so they move independently in opposite directions without bumping at X=0.
    assert_eq!(
        game.run_luau_client(
            0,
            r#"
            local c = game.Players.LocalPlayer.Character
            c.Humanoid:MoveTo(c.HumanoidRootPart.Position + Vector3.new(-25, 0, 0))
            "#,
        ),
        None
    );
    assert_eq!(
        game.run_luau_client(
            1,
            r#"
            local c = game.Players.LocalPlayer.Character
            c.Humanoid:MoveTo(c.HumanoidRootPart.Position + Vector3.new(25, 0, 0))
            "#,
        ),
        None
    );
    tick(&mut game, 35);

    let p1_srv: f32 = eval_server(&mut game, "game.Players.Player1.Character.HumanoidRootPart.Position.X")
        .parse()
        .unwrap();
    let p2_srv: f32 = eval_server(&mut game, "game.Players.Player2.Character.HumanoidRootPart.Position.X")
        .parse()
        .unwrap();
    assert!(
        p1_srv < p1_start - 3.0,
        "Player1 should have walked -X (start={p1_start}, now={p1_srv})"
    );
    assert!(
        p2_srv > p2_start + 3.0,
        "Player2 should have walked +X (start={p2_start}, now={p2_srv})"
    );

    // Cross-visibility: Client 0 sees Player2 moved -X, Client 1 sees Player1 moved +X!
    let p2_on_c0: f32 = eval_client(&mut game, 0, "workspace.Player2.HumanoidRootPart.Position.X")
        .parse()
        .unwrap();
    let p1_on_c1: f32 = eval_client(&mut game, 1, "workspace.Player1.HumanoidRootPart.Position.X")
        .parse()
        .unwrap();
    assert!((p2_on_c0 - p2_srv).abs() < 0.5, "c0 saw p2 at {p2_on_c0}, server at {p2_srv}");
    assert!((p1_on_c1 - p1_srv).abs() < 0.5, "c1 saw p1 at {p1_on_c1}, server at {p1_srv}");
}

/// Server Authority multi-client:
/// - `otherPlayer:GetCameraState()` errors on a client with Studio's exact message;
/// - Each client's `ControlState` / `InputAction` streams ONLY to its own server Player;
/// - Per-client Aurora misprediction detection triggers independently without cross-talk.
#[test]
fn multi_client_server_authority_isolation_and_prediction() {
    let mut game = Game::new(None);
    roblox_editor_core::authority::set_server(&mut game.doc);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);

    // 1. GetCameraState on another Player errors with Studio's exact string.
    let cam_check = eval_client(
        &mut game,
        0,
        r#"(function()
            local ps = game:GetService("Players")
            local ok_self = pcall(function() return ps.LocalPlayer:GetCameraState() end)
            local ok_other, err_other = pcall(function() return ps.Player2:GetCameraState() end)
            return tostring(ok_self) .. "|" .. tostring(ok_other) .. "|" .. tostring(err_other)
        end)()"#,
    );
    assert!(
        cam_check.starts_with("true|false|")
            && cam_check.contains("GetCameraState can only be called on the local player from the client"),
        "unexpected cam_check: {cam_check}"
    );

    // 2. Per-client ControlState isolation: Client 0 sets Field("Dir") = (+1, 0, 0),
    //    Client 1 sets Field("Dir") = (0, 0, -1); Server reads distinct states per Player.
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local ps = game:GetService("Players")
            for _, p in ps:GetPlayers() do
                local cs = Instance.new("ControlState")
                cs.Name = "MoveCtrl"
                cs.Owner = p
                cs:AddVector3Field("Dir")
                cs.Parent = p
            end
            "#,
        ),
        None
    );
    tick(&mut game, 3);

    assert_eq!(
        game.run_luau_client(
            0,
            r#"
            local cs = game.Players.LocalPlayer:WaitForChild("MoveCtrl")
            cs:AddVector3Field("Dir")
            cs:SetField("Dir", Vector3.new(1, 0, 0))
            "#,
        ),
        None
    );
    assert_eq!(
        game.run_luau_client(
            1,
            r#"
            local cs = game.Players.LocalPlayer:WaitForChild("MoveCtrl")
            cs:AddVector3Field("Dir")
            cs:SetField("Dir", Vector3.new(0, 0, -1))
            "#,
        ),
        None
    );
    tick(&mut game, 4);

    let dirs = eval_server(
        &mut game,
        r#"(function()
            local ps = game:GetService("Players")
            local d1 = ps.Player1.MoveCtrl:GetState().Dir
            local d2 = ps.Player2.MoveCtrl:GetState().Dir
            return string.format("%.0f,%.0f,%.0f|%.0f,%.0f,%.0f", d1.X, d1.Y, d1.Z, d2.X, d2.Y, d2.Z)
        end)()"#,
    );
    assert_eq!(dirs, "1,0,0|0,0,-1");

    // 3. Independent prediction/misprediction: only Client 0 diverges on a
    //    predicted NumberValue; Client 0 gets Misprediction+Rollback, Client 1 gets 0!
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local nv = Instance.new("NumberValue")
            nv.Name = "Score"
            nv.Value = 10
            nv.Parent = workspace
            "#,
        ),
        None
    );
    tick(&mut game, 3);

    assert_eq!(
        game.run_luau_client(
            0,
            r#"
            local rs = game:GetService("RunService")
            rs:SetPredictionMode(workspace.Score, Enum.PredictionMode.On)
            _G.mis = 0
            rs.Misprediction:Connect(function() _G.mis += 1 end)
            rs:BindToSimulation(function()
                workspace.Score.Value = 999
            end, Enum.StepFrequency.Hz60)
            "#,
        ),
        None
    );
    assert_eq!(
        game.run_luau_client(
            1,
            r#"
            local rs = game:GetService("RunService")
            rs:SetPredictionMode(workspace.Score, Enum.PredictionMode.On)
            _G.mis = 0
            rs.Misprediction:Connect(function() _G.mis += 1 end)
            rs:BindToSimulation(function()
                workspace.Score.Value = 10
            end, Enum.StepFrequency.Hz60)
            "#,
        ),
        None
    );
    tick(&mut game, 4);

    let mis0: i32 = eval_client(&mut game, 0, "_G.mis").parse().unwrap_or(-1);
    let mis1: i32 = eval_client(&mut game, 1, "_G.mis").parse().unwrap_or(-1);
    assert!(mis0 >= 1, "Client 0 should have detected misprediction, got {mis0}");
    assert_eq!(mis1, 0, "Client 1 agreed with server and must not mispredict, got {mis1}");
}

#[test]
fn properties_sound_playing_controls_client_transport() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let ws = game.doc.workspace().unwrap();
    game.doc.dom.insert(ws, InstanceBuilder::new("Sound").with_name("Probe"));
    game.start_play_joined();
    tick(&mut game, 4);
    game.show_play_client(0, &mut ());
    let r = game.doc.find_child(game.doc.workspace().unwrap(), "Sound").unwrap();
    for playing in [true, false] {
        game.doc.set_props("Set Playing", vec![(r, "Playing".into(), rbx_dom_weak::types::Variant::Bool(playing))], None);
        tick(&mut game, 1);
        assert_eq!(eval_client(&mut game, 0, "workspace.Probe.IsPlaying"), playing.to_string());
    }
    game.stop_play(&mut ());
}

#[test]
fn command_bar_keeps_selected_client_after_switching_back_to_server() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 4);
    game.show_play_client(1, &mut ());
    game.show_play_side(Side::Server, &mut ());
    {
        let session = game.play.as_mut().unwrap();
        session.multi_window = true;
        session.inspected_client = Some(1);
        session.focused_client = Some(0);
    }
    let target = game.command_target().unwrap();
    {
        let session = game.play.as_mut().unwrap();
        session.inspected_client = None;
        session.focused_client = None;
        session.multi_window = false;
    }
    game.command_start(target, r#"Instance.new("Sound", workspace).Name = "ClientProbe"; task.wait(); return true"#, 700).unwrap();
    tick(&mut game, 6);
    assert_eq!(game.command_poll(target, 700).unwrap()["ok"], true);
    let exists = r#"workspace:FindFirstChild("ClientProbe") ~= nil"#;
    assert_eq!(eval_server(&mut game, exists), "false");
    assert_eq!(eval_client(&mut game, 0, exists), "false");
    assert_eq!(eval_client(&mut game, 1, exists), "true");
    game.stop_play(&mut ());
}

/// View switching (`Server | Player1 | Player2`) swaps `game.doc` cleanly,
/// Output lines carry `[Server]`, `[Player1]`, `[Player2]` tags, and `stop_play`
/// restores the edit DataModel.
#[test]
fn multi_client_view_switching_and_output_tags() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let edit_doc_id = game.doc.id;
    game.start_play_multi_joined(2);
    tick(&mut game, 4);

    assert_eq!(game.run_luau(Side::Server, r#"print("srv_hello")"#), None);
    assert_eq!(game.run_luau_client(0, r#"print("p1_hello")"#), None);
    assert_eq!(game.run_luau_client(1, r#"print("p2_hello")"#), None);

    assert!(game.log.iter().any(|l| l.text.contains("[Server] srv_hello")));
    assert!(game.log.iter().any(|l| l.text.contains("[Player1] p1_hello")));
    assert!(game.log.iter().any(|l| l.text.contains("[Player2] p2_hello")));

    let local_player_in_front_doc = |g: &Game| -> Option<String> {
        let ps = g.doc.find_child(g.doc.dom.root_ref(), "Players")?;
        let Variant::Ref(lp) = g.doc.prop(ps, "LocalPlayer")? else { return None };
        g.doc.dom.get_by_ref(lp).map(|i| i.name.clone())
    };
    use rbx_dom_weak::types::Variant;

    game.show_play_client(0, &mut ());
    assert_eq!(local_player_in_front_doc(&game).as_deref(), Some("Player1"));

    game.show_play_client(1, &mut ());
    assert_eq!(local_player_in_front_doc(&game).as_deref(), Some("Player2"));

    game.show_play_side(Side::Server, &mut ());
    assert_eq!(local_player_in_front_doc(&game), None);

    game.stop_play(&mut ());
    assert!(!game.is_playing());
    assert_eq!(game.doc.id, edit_doc_id);
}

/// Threaded PlayWorker multi-client session: starts 2 clients on the gameplay
/// worker, switches between Server / Player1 / Player2, runs Luau on each
/// client, and stops cleanly.
#[test]
fn multi_client_threaded_worker_switches_and_runs_luau() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_threaded(2, &mut (), false, None);
    assert!(game.has_play_worker());
    tick(&mut game, 35);

    let p = game.play.as_ref().unwrap();
    assert_eq!(p.client_count, 2);
    assert!(p.multi_client);

    assert_eq!(
        eval_client(&mut game, 0, "game:GetService('Players').LocalPlayer.Name"),
        "Player1"
    );
    assert_eq!(
        eval_client(&mut game, 1, "game:GetService('Players').LocalPlayer.Name"),
        "Player2"
    );

    game.show_play_client(1, &mut ());
    assert_eq!(game.play.as_ref().unwrap().viewed_client, 1);
    assert_eq!(game.play.as_ref().unwrap().showing, Side::Client);

    game.show_play_side(Side::Server, &mut ());
    assert_eq!(game.play.as_ref().unwrap().showing, Side::Server);

    game.stop_play(&mut ());
    assert!(!game.is_playing());
}

/// Classic network ownership isolation: `part:SetNetworkOwner(Player2)` gives
/// ownership to Player2; Player1's local CFrame/velocity writes to that part
/// do NOT hijack it on the Server or on Player2.
#[test]
fn multi_client_network_ownership_isolation() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);

    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local p = Instance.new("Part")
            p.Name = "OwnedBox"
            p.Size = Vector3.new(2, 2, 2)
            p.Position = Vector3.new(0, 6, -10)
            p.Anchored = false
            p.Parent = workspace
            p:SetNetworkOwner(game.Players.Player2)
            "#,
        ),
        None
    );
    tick(&mut game, 4);

    assert_eq!(
        eval_server(&mut game, "workspace.OwnedBox:GetNetworkOwner().Name"),
        "Player2"
    );

    // Client 0 (Player1, NOT the owner) tries to teleport/launch OwnedBox locally.
    assert_eq!(
        game.run_luau_client(
            0,
            r#"
            local p = workspace:WaitForChild("OwnedBox")
            p.CFrame = CFrame.new(500, 500, 500)
            p.AssemblyLinearVelocity = Vector3.new(999, 0, 0)
            "#,
        ),
        None
    );
    tick(&mut game, 6);

    // Server and Player2 must NOT be hijacked by Player1's unowned write.
    let srv_x: f32 = eval_server(&mut game, "workspace.OwnedBox.Position.X")
        .parse()
        .unwrap();
    let c1_x: f32 = eval_client(&mut game, 1, "workspace.OwnedBox.Position.X")
        .parse()
        .unwrap();
    assert!(srv_x.abs() < 10.0, "Server OwnedBox was hijacked by Player1: x={srv_x}");
    assert!(c1_x.abs() < 10.0, "Player2 OwnedBox was hijacked by Player1: x={c1_x}");
}

#[test]
fn multi_client_graph_parameters_follow_the_owning_track_without_replay() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    let register = r#"
        local provider = game:GetService("AnimationClipProvider")
        local clip = Instance.new("KeyframeSequence")
        clip.Loop = true
        for _, t in {0, 1} do
            local key = Instance.new("Keyframe", clip)
            key.Time = t
        end
        local g = Instance.new("AnimationGraphDefinition")
        g.Loop = true
        g:SetAttribute("Rate", 1)
        g:SetAttribute("Backwards", false)
        local output = Instance.new("AnimationNodeDefinition", g)
        output.NodeType = Enum.AnimationNodeType.GraphOutput
        local source = Instance.new("AnimationNodeDefinition", g)
        source.NodeType = Enum.AnimationNodeType.ClipNode
        source:SetAttribute("AnimationId", provider:RegisterAnimationClip(clip))
        source:SetAttribute("Speed", "param::Rate")
        source:SetAttribute("Reverse", "param::Backwards")
        local pin = Instance.new("ObjectValue", output)
        pin.Name = "Pose"
        pin.Value = source
        _G.id = provider:RegisterAnimationClip(g)
        _G.animator = workspace.Player2.Humanoid:FindFirstChildOfClass("Animator")
        _G.plays = 0
        _G.animator.AnimationPlayed:Connect(function(t)
            if t.Animation.AnimationId == _G.id then _G.plays += 1 end
        end)
    "#;
    assert_eq!(game.run_luau(Side::Server, register), None);
    for i in 0..2 {
        assert_eq!(game.run_luau_client(i, register), None);
    }
    assert_eq!(game.run_luau_client(1, r#"
        local a = Instance.new("Animation")
        a.AnimationId = _G.id
        _G.track = _G.animator:LoadAnimation(a)
        _G.track:SetParameter("Rate", 2)
        _G.track:Play(0)
    "#), None);
    let snapshot = r#"(function()
        local n, t = 0, nil
        for _, track in _G.animator:GetPlayingAnimationTracks() do
            if track.Animation.AnimationId == _G.id then n += 1; t = track end
        end
        if not t then return "missing" end
        return string.format("%d,%d,%s,%s", n, _G.plays, tostring(t:GetParameter("Rate")),
            tostring(t:GetParameter("Backwards")))
    end)()"#;
    for expected in ["1,1,2,false", "1,1,4,true"] {
        tick(&mut game, 12);
        assert_eq!(eval_server(&mut game, snapshot), expected);
        for i in 0..2 {
            assert_eq!(eval_client(&mut game, i, snapshot), expected);
        }
        if expected.ends_with("false") {
            assert_eq!(game.run_luau_client(1, r#"
                _G.track:SetParameter("Rate", 3)
                _G.track:SetParameter("Rate", 4)
                _G.track:SetParameter("Backwards", true)
            "#), None);
        }
    }
    // Join with no new writes from the owner. The current graph values
    // arrive with the existing slot in the initial replica.
    // Register the VM-local test assets before add_play_client delivers
    // the initial slots. A temporary ID cannot be fetched from a server.
    struct RegisterAssets(&'static str);
    impl crate::game::GameHost for RegisterAssets {
        fn load_plugins(&mut self, runtime: &roblox_editor_engine::runtime::Runtime) {
            let env = roblox_editor_engine::globals_parity::harness_env(&runtime.lua).unwrap();
            runtime.lua.load(self.0).set_environment(env).exec().unwrap();
        }
    }
    let late = game.add_play_client(&mut RegisterAssets(register)).unwrap();
    tick(&mut game, 12);
    assert_eq!(eval_client(&mut game, late, snapshot), "1,1,4,true");
    assert_eq!(game.run_luau_client(1, "_G.track:Stop(0)"), None);
    tick(&mut game, 8);
    assert_eq!(eval_server(&mut game, snapshot), "missing");
    assert_eq!(eval_client(&mut game, 0, snapshot), "missing");
    assert_eq!(eval_client(&mut game, late, snapshot), "missing");
    game.stop_play(&mut ());
}

/// A local procedural pose must not move the server's limb away from its
/// own Motor6D. Animator track replication is tested separately below.
#[test]
fn multi_client_local_motor_transform_stays_on_its_client() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 20);
    let shoulder = r#"local c = game.Players.Player1.Character
        local j = c:FindFirstChild("Right Shoulder", true) or c:FindFirstChild("RightShoulder", true)"#;
    let pose = format!(r#"{shoulder}
        game:GetService("RunService").PreSimulation:Connect(function()
            j.Transform = CFrame.new(10, 0, 0)
        end)"#);
    assert_eq!(game.run_luau_client(0, &pose), None);
    tick(&mut game, 10);
    let observe = |offset: i32| format!(r#"(function()
        {shoulder}
        local actual = j.Part0.CFrame:ToObjectSpace(j.Part1.CFrame)
        local expected = j.C0 * j.Transform * j.C1:Inverse()
        return math.abs(j.Transform.X - {offset}) < 0.01 and
            (actual.Position - expected.Position).Magnitude < 0.01
    end)()"#);
    assert_eq!(eval_client(&mut game, 0, &observe(10)), "true", "local arm");
    assert_eq!(eval_server(&mut game, &observe(0)), "true", "server arm");
    assert_eq!(eval_client(&mut game, 1, &observe(0)), "true", "remote arm");
}

#[test]
fn multi_client_animations_replicate_to_other_clients_without_echo() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);

    // Register the same KeyframeSequence clip on Client 0, Client 1, and Server
    // (each side registers its own copy, and equal clips get the same ID).
    // Include both R6 (Torso -> Right Arm) and R15 (LowerTorso -> UpperTorso -> RightUpperArm)
    // Pose chains so whichever rig type spawns gets a 60 deg Motor6D.Transform.
    let register_clip = r#"(function()
        local kfs = Instance.new("KeyframeSequence")
        kfs.Loop = true
        for _, t in ipairs({0, 1}) do
            local kf = Instance.new("Keyframe")
            kf.Time = t
            local root = Instance.new("Pose")
            root.Name = "HumanoidRootPart"
            root.Weight = 1
            local lt = Instance.new("Pose")
            lt.Name = "LowerTorso"
            lt.Weight = 1
            lt.CFrame = CFrame.Angles(0, 0, math.rad(60))
            lt.Parent = root
            local ut = Instance.new("Pose")
            ut.Name = "UpperTorso"
            ut.Weight = 1
            ut.CFrame = CFrame.Angles(0, 0, math.rad(60))
            ut.Parent = lt
            local rua = Instance.new("Pose")
            rua.Name = "RightUpperArm"
            rua.Weight = 1
            rua.CFrame = CFrame.Angles(0, 0, math.rad(60))
            rua.Parent = ut
            local torso = Instance.new("Pose")
            torso.Name = "Torso"
            torso.Weight = 1
            torso.CFrame = CFrame.Angles(0, 0, math.rad(60))
            torso.Parent = root
            local rarm = Instance.new("Pose")
            rarm.Name = "Right Arm"
            rarm.Weight = 1
            rarm.CFrame = CFrame.Angles(0, 0, math.rad(60))
            rarm.Parent = torso
            root.Parent = kf
            kf.Parent = kfs
        end
        return game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(kfs)
    end)()"#;
    let id_srv = eval_server(&mut game, register_clip);
    let id_c0 = eval_client(&mut game, 0, register_clip);
    let anim_id = eval_client(&mut game, 1, register_clip);
    assert_eq!(id_srv, anim_id);
    assert_eq!(id_c0, anim_id);
    assert!(!anim_id.is_empty(), "expected registered clip id");

    // Client 1 (Player2) plays the animation on its own character's Animator.
    assert_eq!(
        game.run_luau_client(
            1,
            &format!(
                r#"
                local lp = game.Players.LocalPlayer
                local anim = Instance.new("Animation")
                anim.AnimationId = {anim_id:?}
                local animator = lp.Character.Humanoid:FindFirstChildOfClass("Animator")
                local track = animator:LoadAnimation(anim)
                track.Priority = Enum.AnimationPriority.Action4
                track:Play(0, 1, 1)
                _G.p2Track = track
                "#
            ),
        ),
        None
    );

    // Step enough frames for Client 1 -> Server -> Client 0 replication + PreAnimation pose.
    tick(&mut game, 6);

    // 1. Client 0 (Player1) MUST see Player2's animation track playing AND rotated Motor6D.Transform.
    let c0_matches: usize = eval_client(
        &mut game,
        0,
        &format!(
            r#"(function()
                local animator = workspace.Player2.Humanoid:FindFirstChildOfClass("Animator")
                local n = 0
                for _, t in ipairs(animator:GetPlayingAnimationTracks()) do
                    if t.Animation and t.Animation.AnimationId == {anim_id:?} then
                        n += 1
                    end
                end
                return n
            end)()"#
        ),
    )
    .parse()
    .unwrap();
    assert_eq!(c0_matches, 1, "Client 0 should mirror Player2's playing track");

    let c0_max_angle: f32 = eval_client(
        &mut game,
        0,
        r#"(function()
            local best = 0
            for _, d in ipairs(workspace.Player2:GetDescendants()) do
                if d:IsA("Motor6D") or d:IsA("AnimationConstraint") then
                    local _, angle = d.Transform:ToAxisAngle()
                    if angle > best then best = angle end
                end
            end
            return best
        end)()"#,
    )
    .parse()
    .unwrap();
    let c1_max_angle: f32 = eval_client(
        &mut game,
        1,
        r#"(function()
            local best = 0
            for _, d in ipairs(workspace.Player2:GetDescendants()) do
                if d:IsA("Motor6D") or d:IsA("AnimationConstraint") then
                    local _, angle = d.Transform:ToAxisAngle()
                    if angle > best then best = angle end
                end
            end
            return best
        end)()"#,
    )
    .parse()
    .unwrap();
    assert!(
        c0_max_angle > 0.5 && c1_max_angle > 0.5,
        "Client 0 and Client 1 should pose Player2's joints from replicated track, got c0={c0_max_angle} c1={c1_max_angle}"
    );

    // 2. Client 1 (Player2, the originator) MUST NOT receive a duplicated echoed track.
    let c1_matches: usize = eval_client(
        &mut game,
        1,
        &format!(
            r#"(function()
                local animator = game.Players.LocalPlayer.Character.Humanoid:FindFirstChildOfClass("Animator")
                local n = 0
                for _, t in ipairs(animator:GetPlayingAnimationTracks()) do
                    if t.Animation and t.Animation.AnimationId == {anim_id:?} then
                        n += 1
                    end
                end
                return n
            end)()"#
        ),
    )
    .parse()
    .unwrap();
    assert_eq!(c1_matches, 1, "Originating client must not get an echoed duplicate track");

    // 3. Stopping the track on Client 1 stops it on Client 0 as well.
    assert_eq!(game.run_luau_client(1, "_G.p2Track:Stop(0)"), None);
    tick(&mut game, 6);
    let c0_after_stop: usize = eval_client(
        &mut game,
        0,
        &format!(
            r#"(function()
                local animator = workspace.Player2.Humanoid:FindFirstChildOfClass("Animator")
                local n = 0
                for _, t in ipairs(animator:GetPlayingAnimationTracks()) do
                    if t.Animation and t.Animation.AnimationId == {anim_id:?} then
                        n += 1
                    end
                end
                return n
            end)()"#
        ),
    )
    .parse()
    .unwrap();
    assert_eq!(c0_after_stop, 0, "Client 0 should stop Player2's mirrored track when Player2 stops it");

    // 4. A server-started animation on Player2 replicates to BOTH Client 0 and Client 1.
    let srv_anim_id = eval_server(
        &mut game,
        r#"(function()
            local kfs = Instance.new("KeyframeSequence")
            kfs.Loop = true
            local kf = Instance.new("Keyframe")
            kf.Time = 0
            local root = Instance.new("Pose")
            root.Name = "HumanoidRootPart"
            root.Weight = 1
            local p = Instance.new("Pose")
            p.Name = "Head"
            p.Weight = 1
            p.CFrame = CFrame.Angles(0, math.rad(45), 0)
            p.Parent = root
            root.Parent = kf
            kf.Parent = kfs
            local id = game:GetService("AnimationClipProvider"):RegisterAnimationClip(kfs)
            local anim = Instance.new("Animation")
            anim.AnimationId = id
            local animator = workspace.Player2.Humanoid:FindFirstChildOfClass("Animator")
            local track = animator:LoadAnimation(anim)
            track.Priority = Enum.AnimationPriority.Action4
            track:Play(0, 1, 1)
            return id
        end)()"#,
    );
    tick(&mut game, 6);

    for (idx, label) in [(0, "Client 0"), (1, "Client 1")] {
        let count: usize = eval_client(
            &mut game,
            idx,
            &format!(
                r#"(function()
                    local animator = workspace.Player2.Humanoid:FindFirstChildOfClass("Animator")
                    local n = 0
                    for _, t in ipairs(animator:GetPlayingAnimationTracks()) do
                        if t.Animation and t.Animation.AnimationId == {srv_anim_id:?} then
                            n += 1
                        end
                    end
                    return n
                end)()"#
            ),
        )
        .parse()
        .unwrap();
        assert_eq!(count, 1, "{label} should receive server-started animation on Player2");
    }
}

/// Only the currently viewed client's Audio outputs audible sound; background
/// clients and Server view are local-muted while still keeping playback state
/// and cleanup ticking every frame.
#[test]
fn multi_client_audio_mutes_non_viewed_clients_and_server_view() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 6);

    // Attach silent Audio instances to both clients so we can verify per-slot
    // local mute state without requiring a physical audio output device.
    {
        let s = game.play.as_mut().unwrap();
        s.game.init_silent_audio();
        if let Some(slot) = s.client_slots.get_mut(1).and_then(|o| o.as_mut()) {
            slot.game.init_silent_audio();
        }
    }
    tick(&mut game, 2);

    let muted_state = |g: &Game| -> (bool, bool) {
        let s = g.play.as_ref().unwrap();
        let active = s.active_client;
        let active_m = s.game.is_audio_local_muted().unwrap();
        let other_idx = 1 - active;
        let other_m = s.client_slots[other_idx]
            .as_ref()
            .unwrap()
            .game
            .is_audio_local_muted()
            .unwrap();
        if active == 0 {
            (active_m, other_m)
        } else {
            (other_m, active_m)
        }
    };

    // Viewing Player1: Client 0 audible, Client 1 muted.
    assert_eq!(muted_state(&game), (false, true));

    // Switch to Player2: Client 0 muted, Client 1 audible.
    game.show_play_client(1, &mut ());
    assert_eq!(muted_state(&game), (true, false));

    // Switch to Server: both clients muted.
    game.show_play_side(Side::Server, &mut ());
    assert_eq!(muted_state(&game), (true, true));

    // Switch back to Player1: Client 0 audible again, Client 1 muted.
    game.show_play_client(0, &mut ());
    assert_eq!(muted_state(&game), (false, true));
}

/// Moving the Server free camera with WASD must NOT move any player character,
/// and switching from a client to Server view while holding W must cleanly
/// release W so the character stops walking.
#[test]
fn multi_client_server_view_camera_keys_do_not_move_player() {
    if !roblox_editor_core::test_files::has_studio() {
        return;
    }
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 15);

    // Switch to Server view, then hold W as if flying the Server camera.
    game.show_play_side(Side::Server, &mut ());
    let pos_before = |g: &mut Game, name: &str| -> (f32, f32) {
        let s = eval_server(
            g,
            &format!("workspace.{name}.HumanoidRootPart.Position.X .. ',' .. workspace.{name}.HumanoidRootPart.Position.Z"),
        );
        let (x, z) = s.split_once(',').unwrap();
        (x.parse().unwrap(), z.parse().unwrap())
    };
    let p1_start = pos_before(&mut game, "Player1");
    let p2_start = pos_before(&mut game, "Player2");

    let press_w = |g: &mut Game, pressed: bool| {
        g.phys.ingest(&egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: Some(egui::Key::W),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        });
    };
    press_w(&mut game, true);
    tick(&mut game, 30);

    let p1_after = pos_before(&mut game, "Player1");
    let p2_after = pos_before(&mut game, "Player2");
    let d1 = ((p1_after.0 - p1_start.0).powi(2) + (p1_after.1 - p1_start.1).powi(2)).sqrt();
    let d2 = ((p2_after.0 - p2_start.0).powi(2) + (p2_after.1 - p2_start.1).powi(2)).sqrt();
    assert!(d1 < 0.25, "Player1 moved while holding W in Server view: d1={d1}");
    assert!(d2 < 0.25, "Player2 moved while holding W in Server view: d2={d2}");

    // Now switch to Player1 while holding W (Player1 starts walking), then switch
    // to Server view while W is still held: Player1 must release W and stop.
    game.show_play_client(0, &mut ());
    tick(&mut game, 25);
    let p1_walked = pos_before(&mut game, "Player1");
    let walked_dist = ((p1_walked.0 - p1_start.0).powi(2) + (p1_walked.1 - p1_start.1).powi(2)).sqrt();
    assert!(walked_dist > 1.0, "Player1 should walk when W is held in Client view, got {walked_dist}");

    game.show_play_side(Side::Server, &mut ());
    tick(&mut game, 10);
    let p1_after_switch = pos_before(&mut game, "Player1");
    tick(&mut game, 30);
    let p1_later = pos_before(&mut game, "Player1");
    let drift = ((p1_later.0 - p1_after_switch.0).powi(2) + (p1_later.1 - p1_after_switch.1).powi(2)).sqrt();
    assert!(drift < 0.5, "Player1 kept walking after switching to Server view: drift={drift}");
    press_w(&mut game, false);
}

/// In multi-window "Server & Clients" mode (`multi_window = true`), the Main
/// Studio window stays on `Side::Server` while OS focus (`focused_client`)
/// routes keyboard movement and audio exclusively to the focused Client window
/// (or to neither when the Main Server window is focused).
#[test]
fn multi_client_multi_window_focus_routes_input_and_audio() {
    if !roblox_editor_core::test_files::has_studio() {
        return;
    }
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 15);

    // Put the session into multi-window Server & Clients state (Main window = Server).
    game.show_play_side(Side::Server, &mut ());
    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.focused_client = Some(0);
        s.game.init_silent_audio();
        if let Some(slot) = s.client_slots.get_mut(1).and_then(|o| o.as_mut()) {
            slot.game.init_silent_audio();
        }
    }
    game.sync_audio_mutes();
    assert!(game.is_multi_window());
    assert!(!game.play_game_input(), "Main Server window must not treat itself as a Client viewport");

    let muted_state = |g: &Game| -> (bool, bool) {
        let s = g.play.as_ref().unwrap();
        let active = s.active_client;
        let active_m = s.game.is_audio_local_muted().unwrap();
        let other_idx = 1 - active;
        let other_m = s.client_slots[other_idx]
            .as_ref()
            .unwrap()
            .game
            .is_audio_local_muted()
            .unwrap();
        if active == 0 {
            (active_m, other_m)
        } else {
            (other_m, active_m)
        }
    };
    let pos_xz = |g: &mut Game, name: &str| -> (f32, f32) {
        let s = eval_server(
            g,
            &format!("workspace.{name}.HumanoidRootPart.Position.X .. ',' .. workspace.{name}.HumanoidRootPart.Position.Z"),
        );
        let (x, z) = s.split_once(',').unwrap();
        (x.parse().unwrap(), z.parse().unwrap())
    };
    let dist = |a: (f32, f32), b: (f32, f32)| -> f32 {
        ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
    };
    let press_w = |g: &mut Game, pressed: bool| {
        g.phys.ingest(&egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::W,
                physical_key: Some(egui::Key::W),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        });
    };

    // 1. Client 0 window focused: Client 0 audible, Client 1 muted; W moves only Player1.
    assert_eq!(muted_state(&game), (false, true));
    let p1_0 = pos_xz(&mut game, "Player1");
    let p2_0 = pos_xz(&mut game, "Player2");
    press_w(&mut game, true);
    tick(&mut game, 25);
    let p1_1 = pos_xz(&mut game, "Player1");
    let p2_1 = pos_xz(&mut game, "Player2");
    assert!(dist(p1_0, p1_1) > 1.0, "Player1 should walk when Client 0 window is focused");
    assert!(dist(p2_0, p2_1) < 0.25, "Player2 must not walk when Client 0 window is focused");

    // 2. Focus switches to Client 1 window: Client 0 muted & releases W; Client 1 audible & walks.
    game.set_focused_client(Some(1));
    assert_eq!(muted_state(&game), (true, false));
    tick(&mut game, 10);
    let p1_settled = pos_xz(&mut game, "Player1");
    tick(&mut game, 25);
    let p1_2 = pos_xz(&mut game, "Player1");
    let p2_2 = pos_xz(&mut game, "Player2");
    assert!(dist(p1_settled, p1_2) < 0.5, "Player1 should stop after focus left Client 0 window");
    assert!(dist(p2_1, p2_2) > 1.0, "Player2 should walk when Client 1 window is focused");

    // 3. Focus switches to Main (Server) window: BOTH clients muted & W moves neither player.
    game.set_focused_client(None);
    assert_eq!(muted_state(&game), (true, true));
    tick(&mut game, 10);
    let p1_s = pos_xz(&mut game, "Player1");
    let p2_s = pos_xz(&mut game, "Player2");
    tick(&mut game, 25);
    assert!(dist(p1_s, pos_xz(&mut game, "Player1")) < 0.5, "Player1 moved while Server window focused");
    assert!(dist(p2_s, pos_xz(&mut game, "Player2")) < 0.5, "Player2 moved while Server window focused");
    press_w(&mut game, false);
}

/// Calling `render_client_window` on a focused Client viewport must not
/// deadlock `egui::Context` and must capture physical keys & PlayKeyboard
/// cleanly into `ClientWindowState`.
#[test]
fn multi_client_render_client_window_focused_does_not_deadlock() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 4);

    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.focused_client = Some(0);
        s.client_windows = vec![
            crate::play::ClientWindowState::new(1, "Player1".into()),
            crate::play::ClientWindowState::new(2, "Player2".into()),
        ];
    }

    let ctx = egui::Context::default();
    let raw = egui::RawInput {
        focused: true,
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
        events: vec![egui::Event::Key {
            key: egui::Key::W,
            physical_key: Some(egui::Key::W),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let started = roblox_editor_core::sim_clock::now();
    let mut out = ctx.run_ui(raw, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            game.render_client_window(ui, 0, started, 1.0 / 60.0);
        });
    });
    out.textures_delta.clear();

    let win0 = &game.play.as_ref().unwrap().client_windows[0];
    assert!(win0.phys.iter().any(|k| k == egui::Key::W), "focused client window should capture W");
    assert!(win0.pending_keyboard.is_some(), "focused client window should capture PlayKeyboard");
}

/// Only the focused Client's menu handles Escape. Its processed event
/// reaches scripts, and the backpack's keys stay with the open menu.
#[test]
fn multi_window_native_menu_on_focused_client() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 4);
    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.focused_client = Some(1);
        s.client_windows = vec![
            crate::play::ClientWindowState::new(1, "Player1".into()),
            crate::play::ClientWindowState::new(2, "Player2".into()),
        ];
    }

    let ctx = egui::Context::default();
    // The menu's named font families.
    let mut fonts = egui::FontDefinitions::default();
    if let Some(prop) = fonts.families.get(&egui::FontFamily::Proportional).cloned() {
        for fam in ["medium", "bold", "tabler", "tabler-filled", "mono-bold"] {
            fonts.families.insert(egui::FontFamily::Name(fam.into()), prop.clone());
        }
    }
    ctx.set_fonts(fonts);
    let started = roblox_editor_core::sim_clock::now();
    let press = |game: &mut Game, idx: usize, key: egui::Key| {
        let raw = egui::RawInput {
            focused: true,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
            // (released in the same frame: egui marks a press of a held key a repeat)
            events: [true, false]
                .map(|pressed| egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                })
                .into(),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                game.render_client_window_opts(ui, idx, started, 1.0 / 60.0, true, true);
            });
        });
        out.textures_delta.clear();
    };
    let menu_open = |game: &Game, idx: usize| game.play.as_ref().unwrap().client_windows[idx].menu.open;
    let taps = |game: &mut Game, idx: usize| {
        let w = &mut game.play.as_mut().unwrap().client_windows[idx];
        std::mem::take(&mut w.pending_key_taps).into_iter().map(|tap| (tap.key, tap.processed)).collect::<Vec<_>>()
    };
    press(&mut game, 0, egui::Key::Escape);
    assert!(!menu_open(&game, 0), "an unfocused Client's window must not open the menu");
    assert!(taps(&mut game, 0).is_empty());
    press(&mut game, 1, egui::Key::Escape);
    assert!(menu_open(&game, 1), "Escape opens the focused Client's menu");
    assert!(!menu_open(&game, 0));
    assert_eq!(taps(&mut game, 1), [(egui::Key::Escape, true)]);
    press(&mut game, 1, egui::Key::Num1);
    assert!(taps(&mut game, 1).is_empty(), "the open menu takes the keys");
    press(&mut game, 1, egui::Key::Escape);
    assert!(!menu_open(&game, 1), "Escape closes the menu");
    assert_eq!(taps(&mut game, 1), [(egui::Key::Escape, true)]);
    press(&mut game, 1, egui::Key::Num1);
    assert_eq!(taps(&mut game, 1), [(egui::Key::Num1, false)], "Player2's backpack hears the key again");
    game.stop_play(&mut ());
}

/// Regression test for multi-window "Server & Clients" mode:
/// 1. `step_join` must NOT flip the Main Studio window (`s.showing`) to `Side::Client`,
///    so the Server window never displays a client's `PlayerGui`/`CoreGui` and
///    `sources.main` never steals `Client 0`'s `Reader::RenderSnapshot` journal.
/// 2. Both `client_windows[0].doc` (Player1) and `client_windows[1].doc` (Player2)
///    receive live incremental snapshots with their own `LocalPlayer` and `PlayerGui`.
/// 3. Switching OS focus across Player1, Player2, and Server keeps `s.showing == Side::Server`
///    and keeps `game.doc.id` stable (no `Body::Replace` / scene rebuild hitch).
#[test]
fn multi_client_multi_window_server_stays_server_and_both_windows_sync() {
    let mut game = Game::new(None);
    // Add a StarterGui ScreenGui so both players receive a real PlayerGui child.
    {
        let root = game.doc.dom.root_ref();
        let sg = game.doc.find_child(root, "StarterGui").unwrap();
        game.doc.dom.insert(
            sg,
            rbx_dom_weak::InstanceBuilder::new("ScreenGui").with_name("TestHud"),
        );
    }
    game.fixed_dt = Some(1.0 / 60.0);
    game.play_shows_client = true;
    game.start_play_multi_threaded(2, &mut (), false, None);
    let _ = game.on_play_worker(|g| {
        g.play_shows_client = false;
        g.server_front();
        if let Some(s) = g.play.as_mut() {
            s.multi_window = true;
            s.showing = Side::Server;
            s.focused_client = Some(0);
        }
        g.sync_audio_mutes();
        g.shown_front();
    });

    let ctx = egui::Context::default();
    let step = |g: &mut Game, focus: Option<usize>| {
        if let Some(s) = g.play.as_mut() {
            s.focused_client = focus;
        }
        g.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    };

    // Tick past PLAY_JOIN_DELAY_S (0.35s = 21 frames) + initial spawns.
    for _ in 0..40 {
        step(&mut game, Some(0));
    }

    // 1. Main window stayed on Server, with no LocalPlayer or Client GUI.
    let s = game.play.as_ref().expect("playing");
    assert!(s.multi_window);
    assert_eq!(s.showing, Side::Server, "step_join must not flip multi-window Server to Side::Client");
    assert_eq!(s.client_windows.len(), 2);
    let server_doc_id = game.doc.id;
    let server_players = game.doc.find_child(game.doc.dom.root_ref(), "Players").unwrap();
    assert!(
        game.doc.prop(server_players, "LocalPlayer").is_none()
            || matches!(
                game.doc.prop(server_players, "LocalPlayer"),
                Some(rbx_dom_weak::types::Variant::Ref(r)) if r.is_none()
            ),
        "Server document must not have a LocalPlayer"
    );

    // 2. Both Player1 and Player2 OS windows received their own LocalPlayer + TestHud.
    for (idx, expected_name) in [(0, "Player1"), (1, "Player2")] {
        let win = &s.client_windows[idx];
        let players = win.doc.find_child(win.doc.dom.root_ref(), "Players").expect("client Players");
        let lp = match win.doc.prop(players, "LocalPlayer") {
            Some(rbx_dom_weak::types::Variant::Ref(r)) if r.is_some() => r,
            other => panic!("{expected_name} window missing LocalPlayer: {other:?}"),
        };
        let lp_name = win.doc.dom.get_by_ref(lp).map(|i| i.name.as_str());
        assert_eq!(lp_name, Some(expected_name), "client window {idx} has wrong LocalPlayer");
        let pg = win.doc.find_child(lp, "PlayerGui").expect("client PlayerGui");
        let pg_children: Vec<_> = win.doc.dom.get_by_ref(pg).unwrap().children().iter()
            .filter_map(|r| win.doc.dom.get_by_ref(*r).map(|i| i.name.as_str()))
            .collect();
        assert!(
            pg_children.contains(&"TestHud"),
            "{expected_name} window must receive replicated TestHud in PlayerGui (pg_children={pg_children:?})"
        );
    }

    // 3. Explicit show_play_side(Side::Client) is ignored in multi-window mode,
    //    and OS focus switches never swap or replace the Main Server document.
    game.show_play_side(Side::Client, &mut ());
    assert_eq!(game.play.as_ref().unwrap().showing, Side::Server);
    for focus in [Some(1), None, Some(0), Some(1)] {
        for _ in 0..5 {
            step(&mut game, focus);
        }
        assert_eq!(game.play.as_ref().unwrap().showing, Side::Server);
        assert_eq!(
            game.doc.id, server_doc_id,
            "focus switch to {focus:?} must not trigger Body::Replace on Main Server doc"
        );
    }

    game.stop_play(&mut ());
}

/// Regression test: in multi-window mode, each Client OS window has its own
/// `Effects` state so a distant Server camera culling emitters beyond
/// `FX_MAX_DIST` never wipes or flickers particles in a Client window.
#[test]
fn multi_client_window_effects_isolated_from_server_camera_culling() {
    let mut game = Game::new(None);
    {
        let ws = game.doc.workspace().unwrap();
        let part = game.doc.dom.insert(
            ws,
            rbx_dom_weak::InstanceBuilder::new("Part")
                .with_name("EmitterHost")
                .with_property("Anchored", rbx_dom_weak::types::Variant::Bool(true))
                .with_property(
                    "CFrame",
                    rbx_dom_weak::types::Variant::CFrame(rbx_dom_weak::types::CFrame::new(
                        rbx_dom_weak::types::Vector3::new(0.0, 5.0, 0.0),
                        rbx_dom_weak::types::Matrix3::identity(),
                    )),
                ),
        );
        game.doc.dom.insert(
            part,
            rbx_dom_weak::InstanceBuilder::new("ParticleEmitter")
                .with_name("Spark")
                .with_property("Rate", rbx_dom_weak::types::Variant::Float32(60.0))
                .with_property("Enabled", rbx_dom_weak::types::Variant::Bool(true)),
        );
    }
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_threaded(2, &mut (), false, None);
    let _ = game.on_play_worker(|g| {
        g.play_shows_client = false;
        g.server_front();
        if let Some(s) = g.play.as_mut() {
            s.multi_window = true;
            s.showing = Side::Server;
            s.focused_client = Some(0);
        }
        g.sync_audio_mutes();
        g.shown_front();
    });
    let ctx = egui::Context::default();
    for _ in 0..30 {
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    }

    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let near_cam = roblox_editor_render::camera::Camera {
        pos: glam::Vec3::new(0.0, 5.0, 15.0),
        ..Default::default()
    };
    let far_cam = roblox_editor_render::camera::Camera {
        pos: glam::Vec3::new(0.0, 5.0, 50_000.0),
        ..Default::default()
    };
    let mut dummy_tex = |_id: &str| Some(egui::TextureId::Managed(0));

    // Step Client 0's per-window effects with a close camera, alternating with
    // Server's effects far beyond FX_MAX_DIST (which clears Server's emitter).
    for _ in 0..10 {
        let win0 = &mut game.play.as_mut().unwrap().client_windows[0];
        win0.effects.frame(roblox_editor_render::effects::FrameIn {
            doc: &mut win0.doc,
            cam: &near_cam,
            rect,
            dt: 1.0 / 60.0,
            quality: None,
            texture: &mut dummy_tex,
            light: &game.lighting.fx,
            glass: &[],
            server: None,
        });
        game.effects.frame(roblox_editor_render::effects::FrameIn {
            doc: &mut game.doc,
            cam: &far_cam,
            rect,
            dt: 1.0 / 60.0,
            quality: None,
            texture: &mut dummy_tex,
            light: &game.lighting.fx,
            glass: &[],
            server: None,
        });
    }
    let client_draws = game.play.as_mut().unwrap().client_windows[0]
        .effects
        .drawn()
        .map_or(0, |f| f.draws.len());
    let server_draws = game.effects.drawn().map_or(0, |f| f.draws.len());
    assert!(
        client_draws > 0,
        "Client 0 window must keep live particles even when Server camera culls emitters beyond FX_MAX_DIST"
    );
    assert_eq!(server_draws, 0, "Distant Server camera should still cull its own effects");

    game.stop_play(&mut ());
}

/// Starting Server & Clients with 0 players runs Server-only (with IsRunMode == false),
/// and live late-joining via `add_play_client` creates Player1 / Player2 with proper
/// `PlayerAdded` notifications and private container (`PlayerGui`/`Backpack`) isolation.
#[test]
fn multi_client_zero_players_and_live_late_join() {
    let mut game = Game::new(None);
    {
        let root = game.doc.dom.root_ref();
        let sss = game.doc.find_child(root, "ServerScriptService").unwrap();
        game.doc.dom.insert(
            sss,
            InstanceBuilder::new("Script")
                .with_name("ServerJoinLog")
                .with_property(
                    "Source",
                    r#"
                    local Players = game:GetService("Players")
                    local RunService = game:GetService("RunService")
                    local log = Instance.new("StringValue")
                    log.Name = "ServerJoinLog"
                    log.Value = tostring(RunService:IsServer()) .. ":" .. tostring(RunService:IsRunMode()) .. ":" .. tostring(#Players:GetPlayers())
                    log.Parent = game:GetService("ReplicatedStorage")
                    Players.PlayerAdded:Connect(function(p)
                        log.Value = log.Value .. "|+" .. p.Name .. ":" .. tostring(p.UserId)
                        local pg = p:FindFirstChild("PlayerGui")
                        if pg then
                            local secret = Instance.new("ScreenGui")
                            secret.Name = "Secret_" .. p.Name
                            secret.Parent = pg
                        end
                    end)
                    "#,
                ),
        );
        let sp = game.doc.find_child(root, "StarterPlayer").unwrap();
        let sps = game
            .doc
            .find_child(sp, "StarterPlayerScripts")
            .unwrap_or_else(|| {
                game.doc
                    .dom
                    .insert(sp, InstanceBuilder::new("StarterPlayerScripts").with_name("StarterPlayerScripts"))
            });
        game.doc.dom.insert(
            sps,
            InstanceBuilder::new("LocalScript")
                .with_name("ClientJoinLog")
                .with_property(
                    "Source",
                    r#"
                    local Players = game:GetService("Players")
                    local me = Players.LocalPlayer
                    local v = Instance.new("StringValue")
                    v.Name = "SeenJoins"
                    v.Value = me.Name
                    v.Parent = me
                    Players.PlayerAdded:Connect(function(p)
                        v.Value = v.Value .. "|+" .. p.Name
                    end)
                    "#,
                ),
        );
    }
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi(0, &mut (), false, None);
    tick(&mut game, 30);

    assert_eq!(game.play.as_ref().unwrap().client_count, 0);
    let log0 = eval_server(&mut game, "game:GetService('ReplicatedStorage').ServerJoinLog.Value");
    assert_eq!(
        log0, "true:false:0",
        "0-player Server & Clients must have IsServer=true, IsRunMode=false, 0 players"
    );

    // Late-join Player1.
    let idx1 = game.add_play_client(&mut ()).expect("add Player1");
    assert_eq!(idx1, 0);
    tick(&mut game, 12);
    let log1 = eval_server(&mut game, "game:GetService('ReplicatedStorage').ServerJoinLog.Value");
    assert!(log1.contains("|+Player1:-1"), "Server PlayerAdded must fire for late-joined Player1: {log1}");

    // Late-join Player2 after Player1 already has Secret_Player1 in PlayerGui.
    let idx2 = game.add_play_client(&mut ()).expect("add Player2");
    assert_eq!(idx2, 1);
    tick(&mut game, 12);
    let log2 = eval_server(&mut game, "game:GetService('ReplicatedStorage').ServerJoinLog.Value");
    assert!(log2.contains("|+Player2:-2"), "Server PlayerAdded must fire for late-joined Player2: {log2}");

    // Player1's LocalScript must have observed Player2's late-join via Players.PlayerAdded.
    let p1_seen = eval_client(
        &mut game,
        0,
        "game:GetService('Players').LocalPlayer.SeenJoins.Value",
    );
    assert!(
        p1_seen.contains("|+Player2"),
        "Existing Player1 client must receive Players.PlayerAdded(Player2), got: {p1_seen}"
    );

    // Privacy isolation: Player2 must see Player1, its own Secret_Player2, and NOT Player1's PlayerGui/Secret_Player1.
    let p2_check = eval_client(
        &mut game,
        1,
        r#"(function()
            local Players = game:GetService("Players")
            local p1 = Players:FindFirstChild("Player1")
            local me = Players.LocalPlayer
            local own_secret = me:FindFirstChild("PlayerGui") and me.PlayerGui:FindFirstChild("Secret_Player2") ~= nil
            local leaked_pg = p1 and p1:FindFirstChild("PlayerGui") ~= nil
            return tostring(p1 ~= nil) .. ":" .. tostring(own_secret) .. ":" .. tostring(leaked_pg)
        end)()"#,
    );
    assert_eq!(
        p2_check, "true:true:false",
        "Late-joining Player2 must see Player1 and its own PlayerGui, but NOT Player1's private PlayerGui"
    );

    game.stop_play(&mut ());
}

/// Live client disconnect (`remove_play_client`) fires `CharacterRemoving` and
/// `Players.PlayerRemoving` on Server and surviving clients, destroys the
/// departed Player & Character, releases `NetworkOwnership`, fails pending
/// `InvokeClient` calls with `"Player disconnected"`, and uses monotonic
/// naming (`Player3`) when a new client joins afterward.
#[test]
fn multi_client_live_disconnect_lifecycle() {
    let mut game = Game::new(None);
    {
        let root = game.doc.dom.root_ref();
        let rs = game.doc.find_child(root, "ReplicatedStorage").unwrap();
        game.doc.dom.insert(
            rs,
            InstanceBuilder::new("RemoteFunction").with_name("SlowPing"),
        );
        let ws = game.doc.workspace().unwrap();
        game.doc.dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("OwnedPart")
                .with_property("Anchored", rbx_dom_weak::types::Variant::Bool(false))
                .with_property(
                    "CFrame",
                    rbx_dom_weak::types::Variant::CFrame(rbx_dom_weak::types::CFrame::new(
                        rbx_dom_weak::types::Vector3::new(0.0, 20.0, 0.0),
                        rbx_dom_weak::types::Matrix3::identity(),
                    )),
                ),
        );
        let sss = game.doc.find_child(root, "ServerScriptService").unwrap();
        game.doc.dom.insert(
            sss,
            InstanceBuilder::new("Script")
                .with_name("DisconnectTestServer")
                .with_property(
                    "Source",
                    r#"
                    local Players = game:GetService("Players")
                    local RS = game:GetService("ReplicatedStorage")
                    local log = Instance.new("StringValue")
                    log.Name = "DisconnectLog"
                    log.Value = ""
                    log.Parent = RS

                    Players.PlayerAdded:Connect(function(p)
                        p.CharacterRemoving:Connect(function(c)
                            log.Value = log.Value .. "|char_rem:" .. p.Name
                        end)
                        if p.Name == "Player1" then
                            workspace:WaitForChild("OwnedPart"):SetNetworkOwner(p)
                            task.spawn(function()
                                local ok, err = pcall(function()
                                    return RS.SlowPing:InvokeClient(p, "hello")
                                end)
                                log.Value = log.Value .. "|invoke:" .. tostring(ok) .. ":" .. tostring(err)
                            end)
                        end
                    end)
                    Players.PlayerRemoving:Connect(function(p)
                        log.Value = log.Value .. "|plr_rem:" .. p.Name
                    end)
                    "#,
                ),
        );
        let sp = game.doc.find_child(root, "StarterPlayer").unwrap();
        let sps = game
            .doc
            .find_child(sp, "StarterPlayerScripts")
            .unwrap_or_else(|| {
                game.doc
                    .dom
                    .insert(sp, InstanceBuilder::new("StarterPlayerScripts").with_name("StarterPlayerScripts"))
            });
        game.doc.dom.insert(
            sps,
            InstanceBuilder::new("LocalScript")
                .with_name("DisconnectTestClient")
                .with_property(
                    "Source",
                    r#"
                    local Players = game:GetService("Players")
                    local me = Players.LocalPlayer
                    local v = Instance.new("StringValue")
                    v.Name = "RemLog"
                    v.Value = ""
                    v.Parent = me
                    Players.PlayerRemoving:Connect(function(p)
                        v.Value = v.Value .. "|rem:" .. p.Name
                    end)
                    "#,
                ),
        );
    }
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 15);

    // Disconnect Player1 (slot 0) while Player2 stays connected.
    assert!(game.remove_play_client(0, &mut ()));
    tick(&mut game, 5);

    assert_eq!(game.play.as_ref().unwrap().client_count, 1);
    assert_eq!(game.play.as_ref().unwrap().client_names, vec!["Player2".to_string()]);

    let srv_log = eval_server(&mut game, "game:GetService('ReplicatedStorage').DisconnectLog.Value");
    assert!(srv_log.contains("|char_rem:Player1"), "CharacterRemoving must fire: {srv_log}");
    assert!(srv_log.contains("|plr_rem:Player1"), "Server PlayerRemoving must fire: {srv_log}");
    assert!(
        srv_log.contains("|invoke:false:Player disconnected"),
        "Pending InvokeClient must fail on disconnect: {srv_log}"
    );

    // Player1 must be gone from Server Players and Workspace, and OwnedPart owner cleared.
    let srv_after = eval_server(
        &mut game,
        r#"(function()
            local Players = game:GetService("Players")
            local p1 = Players:FindFirstChild("Player1")
            local c1 = workspace:FindFirstChild("Player1")
            local owner = workspace.OwnedPart:GetNetworkOwner()
            return tostring(p1 == nil) .. ":" .. tostring(c1 == nil) .. ":" .. tostring(owner ~= nil and owner.Name == "Player1")
        end)()"#,
    );
    assert_eq!(srv_after, "true:true:false", "Departed Player1 & character & ownership must be cleaned up");

    // Surviving Player2 (now slot 0) must have received PlayerRemoving(Player1) and removed Player1.
    let p2_after = eval_client(
        &mut game,
        0,
        r#"(function()
            local Players = game:GetService("Players")
            local rem = Players.LocalPlayer.RemLog.Value
            local p1 = Players:FindFirstChild("Player1")
            return rem .. "|" .. tostring(p1 == nil)
        end)()"#,
    );
    assert!(p2_after.contains("|rem:Player1"), "Surviving Player2 must fire PlayerRemoving(Player1): {p2_after}");
    assert!(p2_after.ends_with("|true"), "Surviving Player2 must replicate removal of Player1: {p2_after}");

    // Adding a new client now assigns monotonic Player3 (UserId -3).
    let idx3 = game.add_play_client(&mut ()).expect("add Player3");
    assert_eq!(idx3, 1);
    assert_eq!(game.play.as_ref().unwrap().client_names, vec!["Player2".to_string(), "Player3".to_string()]);
    assert_eq!(game.play.as_ref().unwrap().client_user_ids, vec![-2, -3]);

    // Disconnect both remaining clients down to 0 — Server must keep ticking cleanly.
    assert!(game.remove_play_client(1, &mut ()));
    assert!(game.remove_play_client(0, &mut ()));
    assert_eq!(game.play.as_ref().unwrap().client_count, 0);
    tick(&mut game, 5);
    assert!(game.play.is_some(), "Server session must stay alive at 0 clients");

    game.stop_play(&mut ());
}

/// Threaded multi-window mode preserves stable `client_id` across disconnects,
/// forwards Explorer/Properties edits made to an inspected Client window's doc,
/// and supports live add/remove through the worker thread.
#[test]
fn multi_client_threaded_add_remove_and_client_window_edits() {
    let mut game = Game::new(None);
    {
        let root = game.doc.dom.root_ref();
        let sg = game.doc.find_child(root, "StarterGui").unwrap();
        game.doc.dom.insert(
            sg,
            InstanceBuilder::new("ScreenGui")
                .with_name("InspectHud")
                .with_property("Enabled", rbx_dom_weak::types::Variant::Bool(true)),
        );
    }
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_threaded(2, &mut (), false, None);
    let _ = game.on_play_worker(|g| {
        g.play_shows_client = false;
        g.server_front();
        if let Some(s) = g.play.as_mut() {
            s.multi_window = true;
            s.showing = Side::Server;
            s.focused_client = Some(0);
        }
        g.sync_audio_mutes();
        g.shown_front();
    });

    let ctx = egui::Context::default();
    for _ in 0..42 {
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    }

    {
        let s = game.play.as_ref().unwrap();
        assert_eq!(s.client_windows.len(), 2);
        assert_eq!(s.client_windows[0].client_id, 1);
        assert_eq!(s.client_windows[1].client_id, 2);
    }

    // Simulate inspecting & editing Player2's `InspectHud.Enabled = false` in Properties.
    {
        let win2 = &mut game.play.as_mut().unwrap().client_windows[1];
        let players = win2.doc.find_child(win2.doc.dom.root_ref(), "Players").unwrap();
        let lp = match win2.doc.prop(players, "LocalPlayer") {
            Some(rbx_dom_weak::types::Variant::Ref(r)) if r.is_some() => r,
            other => panic!("missing Player2 LocalPlayer: {other:?}"),
        };
        let pg = win2.doc.find_child(lp, "PlayerGui").unwrap();
        let hud = win2.doc.find_named(pg, "InspectHud").expect("InspectHud");
        win2.doc
            .dom
            .get_by_ref_mut(hud)
            .unwrap()
            .properties
            .insert(rbx_dom_weak::ustr("Enabled"), rbx_dom_weak::types::Variant::Bool(false));
        win2.doc.mark_prop(hud, rbx_dom_weak::ustr("Enabled"));
    }
    game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);

    // Player2's live worker VM saw Enabled == false; Player1 still has Enabled == true.
    let p2_enabled = eval_client(
        &mut game,
        1,
        "tostring(game:GetService('Players').LocalPlayer.PlayerGui.InspectHud.Enabled)",
    );
    let p1_enabled = eval_client(
        &mut game,
        0,
        "tostring(game:GetService('Players').LocalPlayer.PlayerGui.InspectHud.Enabled)",
    );
    assert_eq!(p2_enabled, "false", "Client window doc edit must apply live to Player2");
    assert_eq!(p1_enabled, "true", "Client window doc edit must not leak to Player1");

    // Disconnect Player1 via worker; Player2 must keep stable client_id == 2!
    assert!(game.remove_play_client(0, &mut ()));
    {
        let s = game.play.as_ref().unwrap();
        assert_eq!(s.client_count, 1);
        assert_eq!(s.client_windows.len(), 1);
        assert_eq!(s.client_windows[0].client_id, 2);
        assert_eq!(s.client_windows[0].name, "Player2");
    }

    // Add Player3 via worker; gets stable client_id == 3 and opens focused.
    let added = game.add_play_client(&mut ()).expect("add Player3 via worker");
    assert_eq!(added, 1);
    {
        let s = game.play.as_ref().unwrap();
        assert_eq!(s.client_count, 2);
        assert_eq!(s.client_windows.len(), 2);
        assert_eq!(s.client_windows[0].client_id, 2);
        assert_eq!(s.client_windows[1].client_id, 3);
        assert_eq!(s.client_windows[1].name, "Player3");
    }

    game.stop_play(&mut ());
}

/// A run that started Play just now, with these actions.
fn harness(actions: Vec<(f32, crate::run_harness::HarnessAction)>) -> crate::run_harness::RunHarness {
    use crate::run_harness::{HarnessInput, RunHarness};

    let now = roblox_editor_core::sim_clock::now();
    RunHarness {
        input: HarnessInput {
            actions,
            ..Default::default()
        },
        shot_after: None,
        log_out: None,
        started: now,
        screenshot: None,
        screenshot_requested: false,
        start_play: false,
        bench: None,
        profile: None,
        camera: None,
        shots: Vec::new(),
        shot_next: 0,
        shot_lines: Vec::new(),
        from_play: false,
        play_started: Some(now),
        playtest_only: false,
        playtest_seen: false,
        play_game_time: Some(1.0),
        frame_ms: Vec::new(),
        last_frame: None,
        no_ui: true,
        no_render: true,
        show_core_gui: false,
        show_core_gui_explicit: true,
        end_after: None,
        fail_on_error: false,
        result: None,
        end_value: None,
        run_frames: Vec::new(),
        run_last: None,
        run_playing: true,
        scripts: Default::default(),
        finished: false,
        held: 0.0,
    }
}

/// A chunk that is due before its client has joined runs in that client once it has.
#[test]
fn multi_client_harness_luau_waits_for_the_client_to_join() {
    use crate::run_harness::HarnessAction;

    // (clients have threads of their own only without a fixed step)
    let mut game = Game::new(None);
    game.allow_multi_window = false;
    game.start_play_multi_threaded(2, &mut (), false, None);
    let mut harness = harness(vec![
        (0.0, HarnessAction::LuauClient(1, "_G.tag = 'first'".into())),
        (0.0, HarnessAction::LuauClient(2, "_G.tag = 'second'".into())),
    ]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !harness.input.actions.is_empty() {
        assert!(std::time::Instant::now() < deadline, "the clients did not join");
        assert_eq!(harness.tick_before_shot(&mut game, 16.0), None);
        tick(&mut game, 1);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let refused: Vec<&str> = game.log.iter().map(|l| l.text.as_str()).filter(|l| l.starts_with("--luau:")).collect();
    assert!(refused.is_empty(), "{refused:?}");
    assert_eq!(eval_client(&mut game, 0, "_G.tag"), "first");
    assert_eq!(eval_client(&mut game, 1, "_G.tag"), "second");
    game.stop_play(&mut ());
}

/// Code for an outside caller that is given up is over, and it says where it stood.
#[test]
fn a_chunk_that_is_given_up_ends_and_says_where_it_stood() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_threaded(1, &mut (), false, None);
    tick(&mut game, 35);
    for side in [Side::Server, Side::Client] {
        let code = "_G.steps = 0\nlocal wait\nfunction wait()\n\ttask.wait()\nend\nwhile true do\n\twait()\n\t_G.steps += 1\nend";
        game.mcp_eval_start(side, code, 7, 0.0).unwrap();
        tick(&mut game, 10);
        let steps = |game: &mut Game| match side {
            Side::Server => eval_server(game, "_G.steps"),
            _ => eval_client(game, 0, "_G.steps"),
        };
        assert_ne!(steps(&mut game), "0", "{side:?}");
        assert_eq!(game.mcp_eval_poll(side, 7), None);
        let stood = game.mcp_eval_end(side, 7).expect("the chunk is running");
        assert_eq!(stood.lines().count(), 2, "{side:?}: {stood}");
        assert!(stood.contains("mcp:4") && stood.contains("mcp:7"), "{side:?}: {stood}");
        let at = steps(&mut game);
        tick(&mut game, 10);
        assert_eq!(steps(&mut game), at, "{side:?}");
    }
    game.stop_play(&mut ());
}

/// `--luau client:N` parses 1-based targets cleanly, dispatches to the right
/// client on the default threaded Play worker, and errors cleanly when N exceeds
/// active clients.
#[test]
fn multi_client_harness_luau_client_targeting() {
    use crate::run_harness::HarnessAction;

    assert!(matches!(
        HarnessAction::parse_luau("server", "return".into()),
        Ok(HarnessAction::Luau(true, _))
    ));
    assert!(matches!(
        HarnessAction::parse_luau("client", "return".into()),
        Ok(HarnessAction::Luau(false, _))
    ));
    assert!(matches!(
        HarnessAction::parse_luau("client:2", "return".into()),
        Ok(HarnessAction::LuauClient(2, _))
    ));
    assert!(HarnessAction::parse_luau("client:0", "return".into()).is_err());
    assert!(HarnessAction::parse_luau("client:abc", "return".into()).is_err());

    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.allow_multi_window = false;
    game.start_play_multi_threaded(2, &mut (), false, None);
    assert!(game.has_play_worker());
    tick(&mut game, 35);

    let mut harness = harness(vec![
        (0.0, HarnessAction::parse_luau("server", "_G.srv = 'ok'".into()).unwrap()),
        (0.0, HarnessAction::parse_luau("client:1", "_G.tag = 'p1:' .. game:GetService('Players').LocalPlayer.Name".into()).unwrap()),
        (0.0, HarnessAction::parse_luau("client:2", "_G.tag = 'p2:' .. game:GetService('Players').LocalPlayer.Name".into()).unwrap()),
    ]);

    assert_eq!(harness.tick_before_shot(&mut game, 16.0), None);
    assert!(harness.input.actions.is_empty());
    assert_eq!(eval_server(&mut game, "_G.srv"), "ok");
    assert_eq!(eval_client(&mut game, 0, "_G.tag"), "p1:Player1");
    assert_eq!(eval_client(&mut game, 1, "_G.tag"), "p2:Player2");

    // Out-of-range client index reports a clean error instead of running on another client.
    let err = game.run_luau_client(2, "return 1").expect("out-of-range client should error");
    assert!(err.contains("client:3 does not exist"), "unexpected error: {err}");

    game.stop_play(&mut ());
}

/// Regression test: in multi-window Server & Clients mode, each Client window
/// must sync its own 3D `win.scene` from `win.doc` so LocalScript changes
/// (hiding `LightingChanger`/zone boxes with `Transparency = 1`, moving local
/// parts, or spawning `ClientParts`) appear in that Client's window while the
/// Server viewport continues showing the Server DataModel's parts.
#[test]
fn multi_window_client_scene_reflects_local_script_hide_move_and_spawn() {
    let mut game = Game::new(None);
    {
        let root = game.doc.dom.root_ref();
        let ws = game.doc.find_child(root, "Workspace").expect("Workspace");
        game.doc.dom.insert(
            ws,
            rbx_dom_weak::InstanceBuilder::new("Part")
                .with_name("LightingChanger")
                .with_property("Anchored", rbx_dom_weak::types::Variant::Bool(true))
                .with_property("Transparency", rbx_dom_weak::types::Variant::Float32(0.5))
                .with_property(
                    "CFrame",
                    rbx_dom_weak::types::Variant::CFrame(rbx_dom_weak::types::CFrame::new(
                        rbx_dom_weak::types::Vector3::new(0.0, 5.0, 0.0),
                        rbx_dom_weak::types::Matrix3::identity(),
                    )),
                ),
        );
        game.doc.dom.insert(
            ws,
            rbx_dom_weak::InstanceBuilder::new("Part")
                .with_name("ClientMover")
                .with_property("Anchored", rbx_dom_weak::types::Variant::Bool(true))
                .with_property(
                    "CFrame",
                    rbx_dom_weak::types::Variant::CFrame(rbx_dom_weak::types::CFrame::new(
                        rbx_dom_weak::types::Vector3::new(2.0, 5.0, 0.0),
                        rbx_dom_weak::types::Matrix3::identity(),
                    )),
                ),
        );
        let sp = game.doc.find_child(root, "StarterPlayer").expect("StarterPlayer");
        let sps = game.doc.find_child(sp, "StarterPlayerScripts").expect("StarterPlayerScripts");
        game.doc.dom.insert(
            sps,
            rbx_dom_weak::InstanceBuilder::new("LocalScript")
                .with_name("HideAndMoveLocal")
                .with_property(
                    "Source",
                    rbx_dom_weak::types::Variant::String(
                        "local lc = workspace:WaitForChild('LightingChanger')\n\
                         lc.Transparency = 1\n\
                         local mv = workspace:WaitForChild('ClientMover')\n\
                         mv.CFrame = CFrame.new(50, 20, 0)\n\
                         local p = Instance.new('Part')\n\
                         p.Name = 'LocalOnlyBox'\n\
                         p.Anchored = true\n\
                         p.CFrame = CFrame.new(-10, 5, 0)\n\
                         p.Parent = workspace\n"
                            .into(),
                    ),
                ),
        );
    }
    game.fixed_dt = Some(1.0 / 60.0);
    game.allow_multi_window = true;
    game.start_play_multi_threaded(2, &mut (), false, None);
    let _ = game.on_play_worker(|g| {
        g.play_shows_client = false;
        g.server_front();
        if let Some(s) = g.play.as_mut() {
            s.multi_window = true;
            s.showing = Side::Server;
            s.focused_client = Some(0);
        }
        g.sync_audio_mutes();
        g.shown_front();
    });
    let ctx = egui::Context::default();
    for _ in 0..30 {
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    }

    // Sync Server scene from Server's `game.doc`: LightingChanger is still visible (alpha 0.5),
    // ClientMover is still at x=2, and LocalOnlyBox does not exist on Server.
    game.scene.sync(&mut game.doc);
    let s_ws = game.doc.find_child(game.doc.dom.root_ref(), "Workspace").expect("server ws");
    let s_lc = game.doc.find_named(s_ws, "LightingChanger").expect("server LightingChanger");
    let s_mv = game.doc.find_named(s_ws, "ClientMover").expect("server ClientMover");
    assert!(game.doc.find_named(s_ws, "LocalOnlyBox").is_none());
    let s_lc_sp = game.scene.get(s_lc).expect("server LightingChanger in server scene");
    assert!((s_lc_sp.draw.alpha - 0.5).abs() < 0.05, "server alpha={}", s_lc_sp.draw.alpha);
    let s_mv_sp = game.scene.get(s_mv).expect("server ClientMover in server scene");
    assert!((s_mv_sp.xf.pos.x - 2.0).abs() < 0.1, "server mover x={}", s_mv_sp.xf.pos.x);

    // Sync Client 0's per-window scene from `win.doc`: LightingChanger is hidden (alpha 0),
    // ClientMover moved to x=50, and LocalOnlyBox exists in Client's scene.
    let win0 = &mut game.play.as_mut().unwrap().client_windows[0];
    win0.scene.sync(&mut win0.doc);
    let c_ws = win0.doc.find_child(win0.doc.dom.root_ref(), "Workspace").expect("client ws");
    let c_lc = win0.doc.find_named(c_ws, "LightingChanger").expect("client LightingChanger");
    let c_mv = win0.doc.find_named(c_ws, "ClientMover").expect("client ClientMover");
    let c_local = win0.doc.find_named(c_ws, "LocalOnlyBox").expect("client LocalOnlyBox");
    let c_lc_hidden = win0.scene.get(c_lc).is_none_or(|sp| sp.draw.alpha <= 0.01);
    assert!(c_lc_hidden, "Client LightingChanger must be hidden in win.scene");
    let c_mv_sp = win0.scene.get(c_mv).expect("client ClientMover in win.scene");
    assert!((c_mv_sp.xf.pos.x - 50.0).abs() < 0.1, "client mover x={}", c_mv_sp.xf.pos.x);
    let c_local_sp = win0.scene.get(c_local).expect("client LocalOnlyBox in win.scene");
    assert!((c_local_sp.xf.pos.x - (-10.0)).abs() < 0.1, "client local box x={}", c_local_sp.xf.pos.x);

    game.stop_play(&mut ());
}

/// Regression test for single-threaded / WASM multi-window "Server & Clients"
/// mode: both Player1 (`idx = 0`) and Player2 (`idx = 1`) must receive right-click
/// camera grab (`mouse_behavior == 2`, `win.game_grab.is_some()`), rotate their
/// own `win.cam`, and update `viewed_client` / `last_pointer` when focus moves
/// between clients through `render_client_window_opts` + `play_tick`.
#[test]
fn multi_client_direct_both_players_orbit_camera_via_client_windows() {
    if !roblox_editor_core::test_files::has_studio() {
        return;
    }
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 20);
    game.show_play_side(Side::Server, &mut ());
    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.showing = Side::Server;
        s.focused_client = Some(0);
        s.client_windows = vec![
            crate::play::ClientWindowState::new(1, "Player1".into()),
            crate::play::ClientWindowState::new(2, "Player2".into()),
        ];
    }
    let ctx = egui::Context::default();
    let started = roblox_editor_core::sim_clock::now();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let render_and_tick = |g: &mut Game, idx: usize, events: Vec<egui::Event>| {
        let raw = egui::RawInput {
            focused: true,
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                g.render_client_window_opts(ui, idx, started, 1.0 / 60.0, true, true);
            });
        });
        out.textures_delta.clear();
        g.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    };

    // Sync initial snapshots into both ClientWindowStates.
    game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);

    for idx in [0usize, 1usize] {
        game.play.as_mut().unwrap().focused_client = Some(idx);
        let center = egui::pos2(400.0, 300.0);
        // Hover once so egui registers pointer inside viewport.
        render_and_tick(&mut game, idx, vec![egui::Event::PointerMoved(center)]);
        let fwd_before = game.play.as_ref().unwrap().client_windows[idx].cam.forward();

        // Press RMB inside client viewport.
        render_and_tick(
            &mut game,
            idx,
            vec![
                egui::Event::PointerMoved(center),
                egui::Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        // Tick a couple frames while holding RMB so Lua sets MouseBehavior = LockCurrentPosition (2).
        for _ in 0..3 {
            render_and_tick(&mut game, idx, vec![egui::Event::PointerMoved(center)]);
        }
        assert_eq!(
            game.play.as_ref().unwrap().client_windows[idx].mouse_behavior,
            2,
            "Player{} should enter MouseBehavior.LockCurrentPosition on RMB",
            idx + 1
        );
        assert_eq!(
            game.play.as_ref().unwrap().viewed_client,
            idx,
            "direct multi-window focus must advance viewed_client to Player{}",
            idx + 1
        );

        // Drag mouse with raw MouseMoved deltas (simulating HTML5 Pointer Lock / raw mouse input).
        for step in 1..=6 {
            let p = egui::pos2(center.x + (step as f32) * 15.0, center.y);
            render_and_tick(
                &mut game,
                idx,
                vec![
                    egui::Event::PointerMoved(p),
                    egui::Event::MouseMoved(egui::vec2(25.0, 0.0)),
                ],
            );
        }
        let win = &game.play.as_ref().unwrap().client_windows[idx];
        assert!(
            win.game_grab.is_some(),
            "Player{} should hold game_grab during RMB orbit",
            idx + 1
        );
        let fwd_after = win.cam.forward();
        let dot = fwd_before.dot(fwd_after).clamp(-1.0, 1.0);
        let angle_deg = dot.acos().to_degrees();
        assert!(
            angle_deg > 5.0,
            "Player{} camera should rotate on RMB drag (before={fwd_before:?}, after={fwd_after:?}, angle={angle_deg:.2} deg)",
            idx + 1
        );

        // Release RMB.
        render_and_tick(
            &mut game,
            idx,
            vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        render_and_tick(&mut game, idx, vec![egui::Event::PointerMoved(center)]);
        assert_eq!(
            game.play.as_ref().unwrap().client_windows[idx].mouse_behavior,
            0,
            "Player{} should release MouseBehavior after RMB up",
            idx + 1
        );
    }
    game.stop_play(&mut ());
}

/// Each client of a Server & Clients session sends its own character's
/// Humanoid MoveDirection and Jump to the server, and resets its own
/// PlayerGui when its own Character changes, before its CharacterAdded
/// fires; another client's PlayerGui is left alone.
#[test]
fn multi_client_owner_props_and_gui_reset_are_per_client() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 30);
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            _G.moves, _G.jumps = {}, {}
            for _, p in game:GetService("Players"):GetPlayers() do
                local hum = p.Character.Humanoid
                _G.moves[p.Name], _G.jumps[p.Name] = 0, 0
                hum:GetPropertyChangedSignal("MoveDirection"):Connect(function() _G.moves[p.Name] += 1 end)
                hum:GetPropertyChangedSignal("Jump"):Connect(function()
                    if hum.Jump then _G.jumps[p.Name] += 1 end
                end)
            end
            "#,
        ),
        None
    );
    for (idx, dir) in [(0, "Vector3.new(1, 0, 0)"), (1, "Vector3.new(0, 0, -1)")] {
        let code = format!(
            r#"
            local hum = game.Players.LocalPlayer.Character.Humanoid
            game:GetService("RunService").RenderStepped:Connect(function() hum:Move({dir}) end)
            "#
        );
        assert_eq!(game.run_luau_client(idx, &code), None);
    }
    assert_eq!(game.run_luau_client(1, "game.Players.LocalPlayer.Character.Humanoid.Jump = true"), None);
    tick(&mut game, 5);
    assert_eq!(
        game.run_luau(
            Side::Server,
            r#"
            local ps = game:GetService("Players")
            local m1 = ps.Player1.Character.Humanoid.MoveDirection
            local m2 = ps.Player2.Character.Humanoid.MoveDirection
            assert(m1.X > 0.99, "Player1 MoveDirection " .. tostring(m1))
            assert(m2.Z < -0.99, "Player2 MoveDirection " .. tostring(m2))
            assert(_G.moves.Player1 >= 1 and _G.moves.Player2 >= 1, "MoveDirection Changed on the server")
            assert(_G.jumps.Player1 == 0, "Player1 never jumped: " .. _G.jumps.Player1)
            assert(_G.jumps.Player2 >= 1, "Player2's Jump reached the server")
            "#,
        ),
        None
    );

    for idx in 0..2 {
        assert_eq!(
            game.run_luau_client(
                idx,
                r#"
                local lp = game:GetService("Players").LocalPlayer
                _G.adds = 0
                lp.CharacterAdded:Connect(function()
                    _G.adds += 1
                    local g = Instance.new("ScreenGui"); g.Name = "Hud" .. _G.adds; g.Parent = lp.PlayerGui
                end)
                local old = Instance.new("ScreenGui"); old.Name = "Old"; old.Parent = lp.PlayerGui
                "#,
            ),
            None
        );
    }
    assert_eq!(game.run_luau(Side::Server, "game:GetService('Players').Player2:LoadCharacter()"), None);
    tick(&mut game, 30);
    assert_eq!(
        game.run_luau_client(
            1,
            r#"
            local pg = game:GetService("Players").LocalPlayer.PlayerGui
            assert(_G.adds == 1, "Player2 CharacterAdded " .. _G.adds)
            assert(pg:FindFirstChild("Hud1"), "the HUD Player2's CharacterAdded made went")
            assert(pg:FindFirstChild("Old") == nil, "Player2's old GUI survived its respawn")
            "#,
        ),
        None
    );
    assert_eq!(
        game.run_luau_client(
            0,
            r#"
            local pg = game:GetService("Players").LocalPlayer.PlayerGui
            assert(_G.adds == 0, "Player1 CharacterAdded " .. _G.adds)
            assert(pg:FindFirstChild("Old"), "Player1's GUI went with Player2's respawn")
            "#,
        ),
        None
    );
}

/// An owner must be able to drive the shared body without first reading
/// GetNetworkOwner. Both clients see that motion, even when the owner is
/// the background client and writes via a welded child.
#[test]
fn automatic_network_ownership_drives_loose_assemblies() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Gravity = 0
        for i, x in {0, 12} do
            local root = game.Players["Player"..i].Character.HumanoidRootPart
            root.Anchored = true
            root.CFrame = CFrame.new(x, 20, 0)
        end
        for i, name in {"Box", "Child", "Far", "Pinned", "Driven"} do
            local part = Instance.new("Part")
            part.Name = name
            part.Size = Vector3.one
            part.CanCollide = false
            part.Position = Vector3.new(({2, 3, 100, 1, -2})[i], 20, 2)
            part.Parent = workspace
        end
        workspace.Box.RootPriority = 100
        local weld = Instance.new("WeldConstraint")
        weld.Part0, weld.Part1 = workspace.Box, workspace.Child
        weld.Parent = workspace.Box
        workspace.Pinned:SetNetworkOwner(nil)
    "#), None);
    tick(&mut game, 60);
    assert_eq!(game.run_luau_client(0, r#"
        local force = Instance.new("BodyForce")
        force.Force = Vector3.new(10 * workspace.Driven.AssemblyMass, 0, 0)
        force.Parent = workspace.Driven
        workspace.Child.AssemblyLinearVelocity = Vector3.new(6,0,0)
        workspace.Pinned.AssemblyLinearVelocity = Vector3.new(100,0,0)
        workspace.Far.AssemblyLinearVelocity = Vector3.new(100,0,0)
    "#), None);
    assert_eq!(game.run_luau_client(1, r#"
        workspace.Box.AssemblyLinearVelocity = Vector3.new(-100,0,0)
        workspace.Box.CFrame = CFrame.new(500,20,0)
        workspace.Box.AssemblyAngularVelocity = Vector3.new(0,100,0)
    "#), None);
    tick(&mut game, 5);
    let x = |game: &mut Game| eval_server(game, "workspace.Box.Position.X").parse::<f32>().unwrap();
    let moved = x(&mut game);
    assert!((2.2..3.0).contains(&moved), "owner velocity via weld, x={moved}");
    assert_eq!(eval_server(&mut game, "workspace.Child:GetNetworkOwner().Name"), "Player1");
    assert_eq!(eval_server(&mut game, "workspace.Box:GetNetworkOwnershipAuto()"), "true");
    assert_eq!(eval_server(&mut game, "workspace.Driven.AssemblyLinearVelocity.X > 0.4"), "true");
    assert_eq!(eval_server(&mut game, "workspace.Driven:FindFirstChildOfClass('BodyForce')"), "nil");
    assert_eq!(eval_server(&mut game, "workspace.Pinned.Position.X"), "1");
    assert_eq!(eval_server(&mut game, "workspace.Far.Position.X"), "100");

    // Cross the boundary. The old client must immediately lose its rights.
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Box.AssemblyLinearVelocity = Vector3.zero
        workspace.Box.CFrame = CFrame.new(10,20,2)
    "#), None);
    tick(&mut game, 4);
    assert_eq!(eval_server(&mut game, "workspace.Box:GetNetworkOwner().Name"), "Player2");
    assert_eq!(eval_server(&mut game, "workspace.Box.AssemblyAngularVelocity.Magnitude < 0.01"), "true");
    assert_eq!(game.run_luau_client(0, "workspace.Box.CFrame = CFrame.new(-400,20,0)"), None);
    assert_eq!(game.run_luau_client(1, "workspace.Box.CFrame = CFrame.new(11,20,2)"), None);
    tick(&mut game, 4);
    assert!((x(&mut game) - 11.0).abs() < 0.01);
    let other_x: f32 = eval_client(&mut game, 0, "workspace.Box.Position.X").parse().unwrap();
    assert!((other_x - 11.0).abs() < 0.01, "replicated x={other_x}");

    assert_eq!(game.run_luau(Side::Server, "workspace.Child:SetNetworkOwner(nil)"), None);
    tick(&mut game, 2);
    assert_eq!(eval_server(&mut game, "workspace.Box:GetNetworkOwner()"), "nil");
    assert_eq!(eval_server(&mut game, "workspace.Box:GetNetworkOwnershipAuto()"), "false");
    assert_eq!(game.run_luau(Side::Server, "workspace.Box:SetNetworkOwnershipAuto()"), None);
    tick(&mut game, 2);
    assert_eq!(eval_server(&mut game, "workspace.Child:GetNetworkOwner().Name"), "Player2");

    assert_eq!(game.run_luau(Side::Server, "workspace.Child.Anchored = true"), None);
    tick(&mut game, 2);
    assert_eq!(eval_server(&mut game, "(workspace.Box:CanSetNetworkOwnership())"), "false");
    assert_eq!(game.run_luau(Side::Server, "workspace.Child.Anchored = false"), None);
    tick(&mut game, 2);
    assert_eq!(eval_server(&mut game, "workspace.Box:GetNetworkOwner().Name"), "Player2");
    assert!(game.remove_play_client(1, &mut ()));
    assert_eq!(eval_server(&mut game, "workspace.Box:GetNetworkOwner()"), "nil");
}

#[test]
fn network_ownership_server_steps_during_rapid_transfer_and_disconnect() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Gravity = 0
        for i, x in {0, 15} do
            local root = game.Players["Player"..i].Character.HumanoidRootPart
            root.Anchored = true
            root.CFrame = CFrame.new(x, 20, 0)
        end
        local box = Instance.new("Part")
        box.Name = "Moving"
        box.Size = Vector3.one
        box.CanCollide = false
        box.CFrame = CFrame.new(1, 20, 0)
        box.Parent = workspace
    "#), None);
    let owner = |game: &mut Game| eval_server(game, "workspace.Moving:GetNetworkOwner()");
    let x = |game: &mut Game| eval_server(game, "workspace.Moving.Position.X").parse::<f32>().unwrap();
    tick(&mut game, 2);
    assert_eq!(owner(&mut game), "Player1");
    // Player1 immediately loses its region. Player2 is in range but
    // must wait through a new server-owned interval.
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Moving.CFrame = CFrame.new(14,20,0)
        workspace.Moving.AssemblyLinearVelocity = Vector3.new(3,0,0)
    "#), None);
    tick(&mut game, 3);
    assert_eq!(owner(&mut game), "nil");
    assert!(x(&mut game) > 14.05);
    tick(&mut game, 6);
    assert_eq!(owner(&mut game), "Player2");

    // Leave Player1 in range to take over the still-moving body.
    assert_eq!(game.run_luau(Side::Server,
        "game.Players.Player1.Character.HumanoidRootPart.CFrame = CFrame.new(16,20,0)"
    ), None);
    assert!(game.remove_play_client(1, &mut ()));
    let before = x(&mut game);
    tick(&mut game, 3);
    assert_eq!(owner(&mut game), "nil");
    assert!(x(&mut game) > before + 0.05);
    tick(&mut game, 6);
    assert_eq!(owner(&mut game), "Player1");
}

#[test]
fn network_ownership_uses_one_free_mechanism_and_stops_at_ground() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Gravity = 0
        for i,x in {0, 8} do
            local root = game.Players["Player"..i].Character.HumanoidRootPart
            root.Anchored = true
            root.CFrame = CFrame.new(x, 20, 0)
        end
        local function part(name, x)
            local p = Instance.new("Part")
            p.Size = Vector3.one
            p.CanCollide = false
            p.Position = Vector3.new(x, 20, 2)
            p.Name = name
            p.Parent = workspace
            return p
        end
        local function connect(a, b, class)
            local joint = Instance.new(class)
            joint.Attachment0 = Instance.new("Attachment", a)
            joint.Attachment1 = Instance.new("Attachment", b)
            joint.Parent = a
            return joint
        end
        local a, b = part("Cab", 1), part("Trailer", 7)
        a.RootPriority = 10
        local rope = connect(a, b, "RopeConstraint")
        rope.Length = 30
        -- This connector remains after the rope is disabled. The first
        -- player must not gain mover rights on the second player's part.
        local oneWay = connect(a, b, "LineForce")
        oneWay.Magnitude = 0
        oneWay.ReactionForceEnabled = false
        assert(a.AssemblyRootPart ~= b.AssemblyRootPart)
        b:SetNetworkOwner(game.Players.Player2)
        assert(a:GetNetworkOwner() == game.Players.Player2)
        assert(not a:GetNetworkOwnershipAuto())
        a:SetNetworkOwner(nil)
        assert(not b:GetNetworkOwnershipAuto() and b:GetNetworkOwner() == nil)
        b:SetNetworkOwnershipAuto()
        assert(a:GetNetworkOwnershipAuto())

        local support = part("Support", 4)
        support.Anchored = true
        local arm1, arm2 = part("Arm1", 1), part("Arm2", 7)
        connect(support, arm1, "HingeConstraint")
        connect(support, arm2, "HingeConstraint")
        assert(not support:CanSetNetworkOwnership())
        assert(arm1:CanSetNetworkOwnership() and arm2:CanSetNetworkOwnership())
        arm1:SetNetworkOwner(game.Players.Player2)
        assert(arm2:GetNetworkOwnershipAuto())
        local weld = Instance.new("WeldConstraint")
        weld.Part0, weld.Part1, weld.Parent = support, arm2, support
        assert(not arm2:CanSetNetworkOwnership())
    "#), None);
    tick(&mut game, 50);
    assert_eq!(eval_server(&mut game, "workspace.Trailer:GetNetworkOwner().Name"), "Player1");
    assert_eq!(eval_server(&mut game, "workspace.Cab:GetNetworkOwner().Name"), "Player1");
    assert_eq!(eval_server(&mut game, "workspace.Arm1:GetNetworkOwner().Name"), "Player2");
    assert_eq!(game.run_luau_client(1, r#"
        workspace.Trailer.AssemblyLinearVelocity = Vector3.new(-100, 0, 0)
    "#), None);
    assert_eq!(game.run_luau_client(0, r#"
        local force = Instance.new("BodyForce")
        force.Force = Vector3.new(10 * workspace.Trailer.AssemblyMass, 0, 0)
        force.Parent = workspace.Trailer
    "#), None);
    tick(&mut game, 5);
    assert_eq!(eval_server(&mut game, "workspace.Trailer.AssemblyLinearVelocity.X > 0.4"), "true");
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Cab.RopeConstraint.Enabled = false
        workspace.Trailer.AssemblyLinearVelocity = Vector3.zero
    "#), None);
    tick(&mut game, 10);
    assert_eq!(eval_server(&mut game, "workspace.Trailer:GetNetworkOwner().Name"), "Player2");
    assert_eq!(eval_server(&mut game, "workspace.Cab:GetNetworkOwner().Name"), "Player1");
    assert_eq!(eval_server(&mut game, "workspace.Trailer.AssemblyLinearVelocity.Magnitude < 0.01"), "true");
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Cab.RopeConstraint.Enabled = true
        workspace.Trailer.RootPriority = 20
    "#), None);
    tick(&mut game, 10);
    assert_eq!(eval_server(&mut game, "workspace.Cab:GetNetworkOwner().Name"), "Player2");
}

#[test]
fn multi_client_spinning_part_reports_motion_without_contact_listeners() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        workspace.Gravity = 0
        local p = Instance.new("Part")
        p.Name = "Spinner"
        p.Size = Vector3.new(4,4,4)
        p.Position = Vector3.new(0,80,20)
        p.CanCollide = false
        p.Parent = workspace
        p:SetNetworkOwner(nil)
        local motor = Instance.new("BodyAngularVelocity", p)
        motor.AngularVelocity = Vector3.new(0,2,0)
        motor.MaxTorque = Vector3.one * 1e5
        motor.P = 500
    "#), None);
    tick(&mut game, 32);
    let spinning = "workspace.Spinner.AssemblyAngularVelocity.Y";
    let at_point = "workspace.Spinner:GetVelocityAtPosition(workspace.Spinner.Position + Vector3.xAxis).Z";
    for (expr, expected) in [(spinning, 2.0), (at_point, -2.0)] {
        let host = eval_server(&mut game, expr).parse::<f32>().unwrap();
        assert!((host - expected).abs() < 0.01, "{expr} on host: {host}");
        for slot in 0..2 {
            let measured = eval_client(&mut game, slot, expr).parse::<f32>().unwrap();
            assert!((host - measured).abs() < 0.01, "{expr} on slot {slot}: {measured}");
        }
    }
    assert_eq!(game.run_luau(Side::Server, "workspace.Spinner.Anchored = true"), None);
    tick(&mut game, 4);
    for slot in 0..2 {
        assert_eq!(eval_client(&mut game, slot, spinning), "0");
    }
}

#[test]
fn multi_client_disconnect_and_stop_retire_solver_mirrors() {
    use roblox_editor_physics::physics::live;

    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 10);
    let ids = [0, 1].map(|slot| {
        game.play.as_ref().unwrap().client_doc(slot, &game.doc).unwrap().id
    });
    let published = |id| live::with_stats(id, |_| ()).is_some();
    assert!(ids.iter().all(|&id| published(id)));
    assert!(game.remove_play_client(0, &mut ()));
    assert!(!published(ids[0]));
    assert!(published(ids[1]));
    tick(&mut game, 2);
    game.stop_play_now(&mut ());
    assert!(!published(ids[1]));
}

/// SoundService.RespectFilteringEnabled: on (the default), what a client plays
/// is its own; off, the server and the other clients follow.
#[test]
fn a_clients_sound_reaches_the_others_only_without_filtering() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    eval_server(&mut game, "(function() local s = Instance.new('Sound') s.Name = 'Song' s.Looped = true s.Parent = workspace end)()");
    tick(&mut game, 6);
    let playing = |game: &mut Game| {
        let on = "workspace.Song.IsPlaying";
        [eval_server(game, on), eval_client(game, 0, on), eval_client(game, 1, on)].join(" ")
    };
    eval_client(&mut game, 0, "workspace.Song:Play()");
    tick(&mut game, 6);
    assert_eq!(playing(&mut game), "false true false");
    // The server's order goes to all, over what a client did of its own.
    eval_server(&mut game, "workspace.Song:Play()");
    tick(&mut game, 6);
    assert_eq!(playing(&mut game), "true true true");
    eval_client(&mut game, 1, "workspace.Song:Stop()");
    tick(&mut game, 6);
    assert_eq!(playing(&mut game), "true true false");
    eval_server(&mut game, "workspace.Song:Stop()");
    tick(&mut game, 6);
    assert_eq!(playing(&mut game), "false false false");
    eval_server(&mut game, "(function() game:GetService('SoundService').RespectFilteringEnabled = false end)()");
    tick(&mut game, 6);
    eval_client(&mut game, 1, "workspace.Song:Play()");
    tick(&mut game, 6);
    assert_eq!(playing(&mut game), "true true true");
    game.stop_play(&mut ());
}

/// Scripts read how a body moves, not what one of them once wrote: a body that has come to
/// rest and sleeps reads 0 on both sides. An anchored part keeps what was written (a conveyor).
#[test]
fn a_sleeping_body_reads_as_still_whatever_was_written_to_it() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        local function part(name, size, at, anchored)
            local p = Instance.new("Part")
            p.Name, p.Size, p.Position, p.Anchored, p.Parent = name, size, at, anchored, workspace
            return p
        end
        part("Ground", Vector3.new(40, 1, 40), Vector3.new(60, 0, 0), true)
        part("Belt", Vector3.new(4, 1, 4), Vector3.new(60, 0, 60), true).AssemblyLinearVelocity = Vector3.new(7, 0, 0)
        part("Rests", Vector3.new(4, 2, 4), Vector3.new(60, 1.5, 0), false)
    "#), None);
    tick(&mut game, 30);
    assert_eq!(game.run_luau(Side::Server, r#"
        local rests = workspace.Rests
        rests.AssemblyLinearVelocity = Vector3.new(0, 3, 0)
        assert(rests.AssemblyLinearVelocity.Y == 3, "written")
        rests.AssemblyAngularVelocity = Vector3.new(0, 0.5, 0)
    "#), None);
    tick(&mut game, 360);
    let read = "table.concat({tostring(workspace.Rests.AssemblyLinearVelocity), tostring(workspace.Rests.Velocity), \
        tostring(workspace.Rests.AssemblyAngularVelocity), tostring(workspace.Rests.RotVelocity), \
        tostring(workspace.Rests:GetVelocityAtPosition(workspace.Rests.Position)), tostring(workspace.Belt.AssemblyLinearVelocity.X)}, ' | ')";
    let still = "0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 0, 0, 0 | 7";
    assert_eq!(eval_server(&mut game, read), still);
    assert_eq!(eval_client(&mut game, 0, read), still);
    game.stop_play(&mut ());
}

/// Turning a falling body leaves its fall alone, also when its velocity was written long before.
#[test]
fn turning_a_falling_body_keeps_its_fall() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        local falls = Instance.new("Part")
        falls.Name, falls.Size, falls.Position, falls.Parent = "Falls", Vector3.new(4, 2, 4), Vector3.new(60, 900, 30), workspace
    "#), None);
    tick(&mut game, 6);
    assert_eq!(game.run_luau(Side::Server, "workspace.Falls.AssemblyLinearVelocity = Vector3.new(20, 0, 0)"), None);
    tick(&mut game, 60);
    assert_eq!(game.run_luau(Side::Server, r#"
        local falls = workspace.Falls
        local before = falls.AssemblyLinearVelocity
        assert(before.Y < -100, "falling at " .. before.Y)
        falls.AssemblyAngularVelocity = Vector3.new(0, 5, 0)
        assert((falls.AssemblyLinearVelocity - before).Magnitude < 0.01, "the turn changed the fall")
        assert(falls.AssemblyAngularVelocity.Y == 5, "the turn reads back")
    "#), None);
    tick(&mut game, 2);
    assert_eq!(eval_server(&mut game, "workspace.Falls.AssemblyLinearVelocity.Y < -100"), "true");
    assert_eq!(eval_server(&mut game, "workspace.Falls.AssemblyAngularVelocity.Y > 4.9"), "true");
    game.stop_play(&mut ());
}

/// A client reads how the body of another player moves and turns, in every frame and from the
/// first frame after it joined.
#[test]
fn a_client_reads_how_another_players_character_moves() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 30);
    assert_eq!(game.run_luau_client(1, r#"
        local hum = game.Players.LocalPlayer.Character.Humanoid
        local turn = 0
        game:GetService("RunService").RenderStepped:Connect(function()
            turn += 0.05
            hum:Move(Vector3.new(math.cos(turn), 0, math.sin(turn)))
        end)
    "#), None);
    tick(&mut game, 60);
    let read = "(function() local r = workspace.Player2.HumanoidRootPart return `{r.AssemblyLinearVelocity.Magnitude} {math.abs(r.AssemblyAngularVelocity.Y)}` end)()";
    let numbers = |text: String| -> (f32, f32) {
        let mut n = text.split(' ').map(|x| x.parse().unwrap_or(f32::NAN));
        (n.next().unwrap_or(f32::NAN), n.next().unwrap_or(f32::NAN))
    };
    for frame in 0..30 {
        tick(&mut game, 1);
        let server = numbers(eval_server(&mut game, read));
        let other = numbers(eval_client(&mut game, 0, read));
        assert!(server.0 > 8.0 && server.1 > 1.0, "frame {frame}: the server reads {server:?}");
        assert!((other.0 - server.0).abs() < 3.0 && (other.1 - server.1).abs() < 1.5, "frame {frame}: the other client reads {other:?}, the server {server:?}");
    }
    game.stop_play(&mut ());
}

/// What a script pays that reads many velocities in a frame.
/// Run with: cargo test --release -p roblox-editor-player --lib velocity_reads_perf -- --ignored --nocapture
#[test]
#[ignore]
fn velocity_reads_perf() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 12);
    assert_eq!(game.run_luau(Side::Server, r#"
        for i = 1, 1000 do
            local part = Instance.new("Part")
            part.Name, part.Size, part.Position = "Read" .. i, Vector3.new(2, 2, 2), Vector3.new(i % 40 * 6, 5 + i % 3 * 300, i // 40 * 6 + 100)
            part.Parent = workspace
            part.AssemblyLinearVelocity = Vector3.new(0, 1, 0)
        end
    "#), None);
    tick(&mut game, 60);
    let time = |key: &str| format!(r#"(function()
        local parts, best = {{}}, math.huge
        for i = 1, 1000 do parts[i] = workspace["Read" .. i] end
        for _ = 1, 40 do
            local t = os.clock()
            for i = 1, 1000 do local _ = parts[i].{key} end
            best = math.min(best, os.clock() - t)
        end
        return math.round(best * 1e6)
    end)()"#);
    for key in ["AssemblyLinearVelocity", "AssemblyAngularVelocity", "Velocity", "Position"] {
        println!("1,000 x {key}: server {} us, client {} us", eval_server(&mut game, &time(key)), eval_client(&mut game, 0, &time(key)));
    }
    game.stop_play(&mut ());
}

/// The next step starts from the place and the speed a script writes, whichever of the
/// frame's events it writes them in, and that step's PostSimulation reads where it brought
/// the body: the own character, an NPC, a part of the server and one of the client.
#[test]
fn the_step_starts_from_what_a_script_wrote() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 60);
    assert_eq!(game.run_luau(Side::Server, r#"
        local npc = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
        npc.Name = "Npc"
        npc:PivotTo(CFrame.new(30, 4, 0))
        npc.Parent = workspace"#), None);
    tick(&mut game, 60);
    let part = |x: i32| format!(r#"(function() local p = Instance.new("Part") p.Position = Vector3.new({x}, 300, 0) p.Parent = workspace return p end)()"#);
    let own = "game.Players.LocalPlayer.Character.HumanoidRootPart";
    let npc = "workspace.Npc.HumanoidRootPart";
    let mut wrong = Vec::new();
    for (what, client, find, before, state) in [
        ("own character", true, own.to_string(), "Running", "Running"),
        ("own character in Freefall", true, own.to_string(), "Running", "Freefall"),
        ("own character going limp", true, own.to_string(), "Running", "Physics"),
        ("limp own character", true, own.to_string(), "Physics", "Physics"),
        ("NPC", false, npc.to_string(), "Running", "Running"),
        ("NPC in Freefall", false, npc.to_string(), "Running", "Freefall"),
        ("NPC going limp", false, npc.to_string(), "Running", "Physics"),
        ("limp NPC", false, npc.to_string(), "Physics", "Physics"),
        ("server part", false, part(50), "", ""),
        ("client part", true, part(80), "", ""),
    ] {
        for event in ["PreSimulation", "Stepped", "PostSimulation", "Heartbeat", "RenderStepped"] {
            if event == "RenderStepped" && !client {
                continue;
            }
            let code = format!(r#"
                local RS, count, written, out, links = game:GetService("RunService"), 0, false, {{}}, {{}}
                local body = {find}
                local hum = body.Parent:FindFirstChildOfClass("Humanoid")
                if hum then
                    hum:ChangeState(Enum.HumanoidStateType["{before}"])
                    body.CFrame = CFrame.new(body.Position.X, 4, 0)
                    body.AssemblyLinearVelocity = Vector3.zero
                end
                local function write(event)
                    if event ~= "{event}" then return end
                    count += 1
                    if count ~= 20 then return end
                    written = true
                    if hum then hum:ChangeState(Enum.HumanoidStateType["{state}"]) end
                    body.CFrame = CFrame.new(body.Position.X, 60, body.Position.Z)
                    body.AssemblyLinearVelocity = Vector3.new(0, -60, 0)
                end
                for event, read in {{ PreSimulation = "a", PostSimulation = "b", Stepped = "", Heartbeat = "", RenderStepped = "" }} do
                    if event == "RenderStepped" and not RS:IsClient() then continue end
                    table.insert(links, RS[event]:Connect(function()
                        if read ~= "" and written and #out < 8 then
                            table.insert(out, read .. string.format("%.3f", body.Position.Y))
                            if #out == 8 then
                                local v = Instance.new("StringValue")
                                v.Name, v.Value, v.Parent = "Seen", table.concat(out, " "), workspace
                                for _, link in links do link:Disconnect() end
                            end
                        end
                        write(event)
                    end))
                end
            "#);
            assert_eq!(if client { game.run_luau_client(0, &code) } else { game.run_luau(Side::Server, &code) }, None, "{what}");
            tick(&mut game, 30);
            let read = "(function() local v = workspace.Seen local s = v.Value v:Destroy() return s end)()";
            let seen = if client { eval_client(&mut game, 0, read) } else { eval_server(&mut game, read) };
            println!("{what}, {event}: {seen}");
            // A step at 60 studs/s and gravity. The first may take up to 7 of 4 quarter steps: a
            // body solved for the whole step at once drops to single quarters after it, as
            // Studio's do (`enter_levels`).
            let (mut at, mut most, mut steps, mut good) = (60.0, 1.95, 0, true);
            for reading in seen.split(' ') {
                let y: f32 = reading[1..].parse().unwrap();
                if reading.starts_with('a') {
                    good &= (y - at).abs() < 0.01;
                } else {
                    good &= (0.9..most).contains(&(at - y));
                    (at, most, steps) = (y, 1.35, steps + 1);
                }
            }
            if !good || steps < 3 {
                wrong.push(format!("{what}, {event}: {seen}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    game.stop_play(&mut ());
}

/// Written in PreSimulation: a dash that moves the body step by step gets on by what each
/// step wrote, a speed alone moves it in that very step, and Anchored holds it where it was
/// written from that step on.
#[test]
fn a_dash_a_speed_and_an_anchor_count_in_the_step_they_are_written_before() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 60);
    assert_eq!(game.run_luau(Side::Server, r#"
        local npc = game.Players:CreateHumanoidModelFromDescription(Instance.new("HumanoidDescription"), Enum.HumanoidRigType.R15)
        npc.Name = "Npc"
        npc:PivotTo(CFrame.new(30, 4, 0))
        npc.Parent = workspace"#), None);
    tick(&mut game, 60);
    let part = |x: i32| format!(r#"(function() local p = Instance.new("Part") p.Position = Vector3.new({x}, 300, 0) p.Parent = workspace return p end)()"#);
    let mut wrong = Vec::new();
    for (what, client, find) in [
        ("own character", true, "game.Players.LocalPlayer.Character.HumanoidRootPart".to_string()),
        ("NPC", false, "workspace.Npc.HumanoidRootPart".to_string()),
        ("server part", false, part(50)),
        ("client part", true, part(80)),
    ] {
        let code = format!(r#"
            local RS, step, out, from = game:GetService("RunService"), 0, {{}}, nil
            local body = {find}
            local a, b
            a = RS.PreSimulation:Connect(function()
                step += 1
                if step > 5 and step <= 10 then
                    body.CFrame += Vector3.zAxis * 2
                elseif step == 20 then
                    body.AssemblyLinearVelocity = Vector3.yAxis * 60
                elseif step == 30 then
                    body.CFrame = CFrame.new(body.Position.X, 60, 0)
                    body.Anchored = true
                elseif step == 40 then
                    body.Anchored = false
                elseif step == 50 then
                    body.Anchored = true
                end
                from = body.Position
            end)
            b = RS.PostSimulation:Connect(function()
                if step > 5 and step <= 10 then
                    table.insert(out, body.Position.Z)
                elseif step == 20 then
                    table.insert(out, body.Position.Y - from.Y)
                elseif step == 30 or step == 39 then
                    table.insert(out, body.Position.Y)
                elseif step == 45 then
                    table.insert(out, body.Position.Y)
                elseif step == 50 then
                    table.insert(out, body.Position.Y - from.Y)
                    body.Anchored = false
                    a:Disconnect() b:Disconnect()
                    local v = Instance.new("StringValue")
                    v.Name, v.Value, v.Parent = "Seen", "", workspace
                    for _, n in out do v.Value ..= string.format("%.3f ", n) end
                end
            end)
        "#);
        assert_eq!(if client { game.run_luau_client(0, &code) } else { game.run_luau(Side::Server, &code) }, None, "{what}");
        tick(&mut game, 55);
        let read = "(function() local v = workspace.Seen local s = v.Value v:Destroy() return s end)()";
        let seen = if client { eval_client(&mut game, 0, read) } else { eval_server(&mut game, read) };
        println!("{what}, Dash: {seen}");
        let n: Vec<f32> = seen.split_whitespace().filter_map(|n| n.parse().ok()).collect();
        let dashes = (1..5).all(|i| (n[i] - n[i - 1] - 2.0).abs() < 0.1);
        let rises = (0.8..1.95).contains(&n[5]);
        let held = (n[6] - 60.0).abs() < 1e-2 && (n[7] - 60.0).abs() < 1e-2;
        // (a part goes on at the speed it had when it was anchored)
        let freed = (n[8] - 60.0).abs() > 0.05;
        if !dashes || !rises || !held || !freed || n[9].abs() > 1e-3 {
            wrong.push(format!("{what}: {seen}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    game.stop_play(&mut ());
}

/// A client's angular impulse turns its own limp character; one whose character the server
/// owns turns nothing.
#[test]
fn a_client_turns_its_own_limp_character_with_an_impulse() {
    let turn = |server_owned: bool| -> f32 {
        let mut game = Game::new(None);
        game.fixed_dt = Some(1.0 / 60.0);
        game.start_play_multi_joined(1);
        tick(&mut game, 60);
        if server_owned {
            assert_eq!(game.run_luau(Side::Server, "game.Players:GetPlayers()[1].Character.HumanoidRootPart:SetNetworkOwner(nil)"), None);
            tick(&mut game, 10);
        }
        let limp = r#"
            local character = game.Players:GetPlayers()[1].Character
            character.Humanoid:ChangeState(Enum.HumanoidStateType.Physics)
            character:PivotTo(CFrame.new(0, 100, 0))"#;
        assert_eq!(if server_owned { game.run_luau(Side::Server, limp) } else { game.run_luau_client(0, limp) }, None);
        tick(&mut game, 10);
        assert_eq!(game.run_luau_client(0, r#"
            local root = game.Players.LocalPlayer.Character.HumanoidRootPart
            root:ApplyAngularImpulse(Vector3.yAxis * root.AssemblyMass * 10)"#), None);
        tick(&mut game, 5);
        let read = "game.Players:GetPlayers()[1].Character.HumanoidRootPart.AssemblyAngularVelocity.Magnitude";
        let spin = eval_server(&mut game, &format!("string.format('%.3f', {read})")).parse().unwrap();
        game.stop_play(&mut ());
        spin
    };
    let (own, servers) = (turn(false), turn(true));
    println!("Impulse, Dash: own {own}, the server's {servers}");
    assert!(own > 1.0 && servers < 0.1, "own {own}, the server's {servers}");
}

/// What a client makes and fixes to its own walking character (by a Weld, a WeldConstraint, a
/// Motor6D) is in every event of a frame where the character's pose of that frame has it, and
/// a part that the character pushes stays ahead of it without jumps. Nothing is there twice.
#[test]
fn a_clients_own_parts_keep_up_with_its_character() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 90);
    // Give this test rig a front face inside the expected interval whether or not a
    // running clip has arrived and swung a limb forward.
    assert_eq!(game.run_luau(Side::Server, r#"
        local body = game:GetService("Players"):GetPlayers()[1].Character.UpperTorso
        body.Size = Vector3.new(body.Size.X, body.Size.Y, 1.75)
    "#), None);
    tick(&mut game, 20);
    assert_eq!(game.run_luau_client(0, r#"
        local RS = game:GetService("RunService")
        local char = game.Players.LocalPlayer.Character
        local root, hum = char.HumanoidRootPart, char.Humanoid
        root.CFrame = CFrame.lookAlong(root.Position, Vector3.xAxis)
        local function joined(class, name, to, offset)
            local p = Instance.new("Part")
            p.Name, p.Size, p.CFrame, p.CanCollide, p.Massless = name, Vector3.one, to.CFrame * offset, false, true
            local j = Instance.new(class)
            j.Part0, j.Part1 = to, p
            if class ~= "WeldConstraint" then j.C0 = offset end
            p.Parent, j.Parent = workspace, p
            return function() return (to.CFrame:ToObjectSpace(p.CFrame).Position - offset.Position).Magnitude end
        end
        local fixed = {
            joined("Weld", "Sword", char.RightHand, CFrame.new(0, -2, 0)),
            joined("WeldConstraint", "Glow", char.RightHand, CFrame.new(0, 1, 0)),
            joined("Motor6D", "Hat", char.Head, CFrame.new(0, 2, 0)),
        }
        local crate = Instance.new("Part")
        crate.Name, crate.Size, crate.CFrame = "Pushed", Vector3.new(10, 6, 4), CFrame.new(root.Position + Vector3.new(8, 0.3, 0))
        crate.CustomPhysicalProperties = PhysicalProperties.new(0.02, 0.1, 0)
        crate.Parent = workspace
        hum:MoveTo(root.Position + Vector3.new(60, 0, 0))
        local start = crate.Position.X
        _G.off, _G.near, _G.far, _G.jump, _G.frames = 0, math.huge, 0, 0, 0
        local frame, was = 0, nil
        for _, event in { "PreSimulation", "PostSimulation", "Heartbeat", "RenderStepped" } do
            RS[event]:Connect(function()
                if event == "PreSimulation" then frame += 1 end
                if frame < 5 or frame > 150 then return end
                for _, off in fixed do _G.off = math.max(_G.off, off()) end
                if event ~= "RenderStepped" or frame < 40 then return end
                local gap = crate.Position.X - 5 - root.Position.X
                _G.pushed = crate.Position.X - start
                _G.near, _G.far, _G.frames = math.min(_G.near, gap), math.max(_G.far, gap), _G.frames + 1
                if was then _G.jump = math.max(_G.jump, math.abs(gap - was)) end
                was = gap
            end)
        end"#), None);
    tick(&mut game, 170);
    let seen = eval_client(&mut game, 0, r#"(function()
        local count = 0
        for _, d in workspace:GetDescendants() do
            if table.find({ "Sword", "Glow", "Hat", "Pushed" }, d.Name) then count += 1 end
        end
        return string.format("fixed %s, pushed %s, steady %s, frames %d, parts %d", tostring(_G.off < 0.001),
            tostring(_G.near > 0.8 and _G.far < 1.6 and _G.pushed > 30), tostring(_G.jump < 0.15), _G.frames, count)
    end)()"#);
    assert_eq!(seen, "fixed true, pushed true, steady true, frames 111, parts 4");
    game.stop_play(&mut ());
}

/// Runs `client` (with `char`, `root`, `hum`, `start`, `part`, `weld`, `crate` and `ahead` at
/// hand, the character looking along +X) for `frames`, and returns what it left in `_G.seen`.
fn with_own_parts(server: &str, client: &str, frames: usize) -> (Game, String) {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 90);
    assert_eq!(game.run_luau(Side::Server, server), None);
    tick(&mut game, 20);
    let given = r#"
        local char = game.Players.LocalPlayer.Character
        local root, hum = char.HumanoidRootPart, char.Humanoid
        root.CFrame = CFrame.lookAlong(root.Position, Vector3.xAxis)
        local start = root.Position
        local function part(size, at, props)
            local p = Instance.new("Part")
            p.Size, p.CFrame = size, CFrame.lookAlong(start + at, Vector3.xAxis)
            for key, value in props or {} do p[key] = value end
            p.Parent = workspace
            return p
        end
        local function weld(class, a, b)
            local j = Instance.new(class)
            j.Part0, j.Part1 = a, b
            if class ~= "WeldConstraint" then j.C0 = a.CFrame:ToObjectSpace(b.CFrame) end
            j.Parent = b
            return j
        end
        local function crate(x, density)
            local c = part(Vector3.new(4, 6, 10), Vector3.new(x, 0.3, 0))
            c.CustomPhysicalProperties = PhysicalProperties.new(density, 0.1, 0)
            return c
        end
        local function ahead(p) return p.Position.X - start.X end
        local function walk() hum:MoveTo(start + Vector3.new(200, 0, 0)) end
    "#;
    assert_eq!(game.run_luau_client(0, &format!("{given}{client}")), None);
    tick(&mut game, frames);
    let seen = eval_client(&mut game, 0, "tostring(_G.seen)");
    (game, seen)
}

/// What the client's rigid joints join is the character's body wherever the parts lie: a ring of
/// them outside the model pushes a crate, whose weight the walk feels. Massless and CanCollide
/// keep their meaning, and a rope joins nothing.
#[test]
fn parts_that_a_client_welds_to_its_character_are_its_body() {
    let (mut game, seen) = with_own_parts("", r#"
        local light = { Massless = true }
        local a, b, c = part(Vector3.one, Vector3.new(3, 0, 0), light), part(Vector3.one, Vector3.new(4, 0, 0), light), part(Vector3.one, Vector3.new(5, 0, 0), light)
        weld("WeldConstraint", root, a) weld("Weld", a, b) weld("Motor6D", b, c) weld("WeldConstraint", c, a)
        local mass = root.AssemblyMass
        local ghost = part(Vector3.one, Vector3.new(7, 0, 0), { Massless = true, CanCollide = false })
        weld("Weld", root, ghost)
        local same = root.AssemblyMass == mass
        local heavy = part(Vector3.one, Vector3.new(0, 5, 0))
        weld("Weld", root, heavy)
        local adds = math.abs(root.AssemblyMass - mass - heavy.Mass) < 0.001
        local roped = part(Vector3.one, Vector3.new(-12, 0, 0))
        local rope = Instance.new("RopeConstraint")
        rope.Attachment0, rope.Attachment1, rope.Length = Instance.new("Attachment", heavy), Instance.new("Attachment", roped), 200
        rope.Parent = heavy
        local pushed = crate(12, 1)
        walk()
        task.delay(3, function()
            local depth = ahead(c) + 0.5 - (ahead(pushed) - 5)
            _G.seen = string.format("touching %s, slowed %s, pushed %s, massless %s, mass %s, ghost inside %s, rope apart %s",
                tostring(math.abs(depth) < 0.1), tostring(ahead(root) < 35), tostring(ahead(pushed) > 20), tostring(same), tostring(adds),
                tostring(ahead(ghost) > ahead(pushed) - 5), tostring(roped.AssemblyRootPart == roped and math.abs(ahead(roped) + 12) < 1))
        end)"#, 200);
    assert_eq!(seen, "touching true, slowed true, pushed true, massless true, mass true, ghost inside true, rope apart true");
    game.stop_play(&mut ());
}

/// A part leaves the body in the step its joint is switched off or destroyed, as fast as it moved,
/// with the walk undisturbed; a joint to something Anchored holds the character for as long as
/// it is there.
#[test]
fn a_part_welded_by_a_client_comes_and_goes_with_its_weld() {
    let (mut game, seen) = with_own_parts("", r#"
        local function carried(at) local p = part(Vector3.one, at, { Massless = true }) return p, weld("Weld", root, p) end
        local off, offWeld = carried(Vector3.new(0, 3, -4))
        local cut, cutWeld = carried(Vector3.new(0, 3, 4))
        local gone = carried(Vector3.new(0, 5, 0))
        walk()
        local frame, was, jump, step, fell = 0, nil, 0, {}, {}
        local watch = game:GetService("RunService").Heartbeat:Connect(function()
            frame += 1
            if frame > 45 and was then jump = math.max(jump, math.abs(ahead(root) - was - 16 / 60)) end
            was = ahead(root)
            for _, p in { off, cut } do
                if frame == 61 or frame == 62 then
                    if math.abs(ahead(p) - step[p] - 16 / 60) > 0.01 or math.abs(p.AssemblyLinearVelocity.X - 16) > 0.1 then fell[p] = true end
                    if p.AssemblyLinearVelocity.Y > -1 or p.AssemblyLinearVelocity.Y < -10 then fell[p] = true end
                end
                step[p] = ahead(p)
            end
            if frame == 60 then
                offWeld.Enabled = false
                cutWeld:Destroy()
                gone:Destroy()
                for _, p in { off, cut } do
                    if math.abs(p.AssemblyLinearVelocity.X - 16) > 0.1 then fell[p] = true end
                end
            end
        end)
        local ball, hold = carried(root.Position - start + Vector3.new(0, 7, 0))
        task.wait(1.5)
        hold:Destroy()
        ball:ApplyImpulse(Vector3.new(0, 30, 40) * ball.AssemblyMass)
        task.wait()
        local thrown = ball.AssemblyLinearVelocity
        if math.abs(thrown.X - 16) > 0.5 or thrown.Y < 20 then fell[ball] = true end
        task.wait(0.5)
        watch:Disconnect()
        local result = string.format("walk even %s, speed kept %s, left behind %s", tostring(jump < 0.02), tostring(next(fell) == nil),
            tostring(ahead(off) < ahead(root) - 5 and ahead(cut) < ahead(root) - 5))
        local link = part(Vector3.one, root.Position - start + Vector3.new(0, 3, 0), { Massless = true })
        weld("WeldConstraint", root, link)
        local pole = part(Vector3.one, root.Position - start + Vector3.new(0, 5, 0), { Anchored = true })
        local held = weld("WeldConstraint", link, pole)
        task.wait(0.1)
        local at = root.Position
        task.wait(0.5)
        local stood = (root.Position - at).Magnitude < 0.01
        held:Destroy()
        task.wait(0.5)
        _G.seen = string.format("%s, held %s, walks again %s", result, tostring(stood), tostring(ahead(root) - at.X + start.X > 5))"#, 260);
    assert_eq!(seen, "walk even true, speed kept true, left behind true, held true, walks again true");
    game.stop_play(&mut ());
}

/// A part that comes free moves on as the whole did, and a script reads that in the same moment,
/// before physics has stepped. A weld made and gone again in one moment changes nothing.
#[test]
fn a_freed_part_tells_its_speed_at_once() {
    let (mut game, seen) = with_own_parts("", r#"
        local a = part(Vector3.new(4, 4, 4), Vector3.new(0, 60, 40))
        local b = part(Vector3.one, Vector3.new(6, 60, 40))
        local still = part(Vector3.new(4, 1, 4), Vector3.new(0, -2, -20))
        local joint = weld("WeldConstraint", a, b)
        a.AssemblyLinearVelocity, a.AssemblyAngularVelocity = Vector3.new(30, 0, 0), Vector3.new(0, 3, 0)
        local frame = 0
        local watch
        watch = game:GetService("RunService").Heartbeat:Connect(function()
            frame += 1
            if frame ~= 30 then return end
            watch:Disconnect()
            local whole, spin = b:GetVelocityAtPosition(b.Position), b.AssemblyAngularVelocity
            joint:Destroy()
            local now, turn = b.AssemblyLinearVelocity, b.AssemblyAngularVelocity
            local brief = weld("Weld", b, still)
            local _ = still.AssemblyLinearVelocity
            brief:Destroy()
            local rest, same = still.AssemblyLinearVelocity.Magnitude, b.AssemblyLinearVelocity
            local was = a.AssemblyLinearVelocity
            a.AssemblyLinearVelocity += Vector3.new(0, 50, 0)
            local thrown = a.AssemblyLinearVelocity.Y - was.Y
            game:GetService("RunService").Heartbeat:Wait()
            local later = b.AssemblyLinearVelocity
            _G.seen = string.format("speed %s, turn %s, rest %s, unchanged %s, thrown %s, goes on %s", tostring((now - whole).Magnitude < 0.05 and whole.Magnitude > 20),
                tostring((turn - spin).Magnitude < 0.01 and spin.Y > 2), tostring(rest < 0.5), tostring((same - now).Magnitude < 0.01), tostring(math.abs(thrown - 50) < 0.01),
                tostring((later - now).Magnitude < 5 and (later - now).Magnitude > 1))
        end)"#, 60);
    assert_eq!(seen, "speed true, turn true, rest true, unchanged true, thrown true, goes on true");
    game.stop_play(&mut ());
}

/// A client's weld gives it nothing of the server's, and a car it made itself drives with the
/// character that is welded to it, by the mover that lies in the car.
#[test]
fn a_clients_weld_takes_no_part_of_the_servers_and_drives_its_own_car() {
    let (mut game, seen) = with_own_parts(r#"
        local at = game.Players:GetPlayers()[1].Character.HumanoidRootPart.Position
        for name, z in { Fixed = 8, Far = -60 } do
            local p = Instance.new("Part")
            p.Name, p.Size, p.Anchored, p.CFrame = name, Vector3.new(2, 2, 2), name == "Fixed", CFrame.new(at + Vector3.new(0, 0, z))
            p.Parent = workspace
            if name == "Far" then p:SetNetworkOwner(nil) end
        end"#, r#"
        local far = workspace:WaitForChild("Far")
        weld("WeldConstraint", root, far)
        task.wait(0.5)
        char:PivotTo(root.CFrame + Vector3.new(0, 1.2, 0))
        local car = part(Vector3.new(8, 1, 8), root.Position - start - Vector3.new(0, 3.6, 0), { CustomPhysicalProperties = PhysicalProperties.new(5, 0, 0) })
        weld("WeldConstraint", root, car)
        hum.PlatformStand = true
        local drive = Instance.new("LinearVelocity")
        drive.Attachment0, drive.MaxForce, drive.VectorVelocity = Instance.new("Attachment", car), 1e7, Vector3.new(20, 0, 0)
        drive.Parent = car
        local from = ahead(car)
        task.wait(2)
        local drove = math.abs(ahead(car) - from - 40) < 3 and math.abs(root.AssemblyLinearVelocity.X - 20) < 1
        local together = math.abs((root.Position - car.Position).Magnitude - 3.6) < 0.01
        drive.Enabled = false
        local low = car.Position.Y
        root.AssemblyLinearVelocity = Vector3.new(0, 40, 0)
        task.wait(0.15)
        _G.seen = string.format("drove %s, together %s, thrown %s", tostring(drove), tostring(together), tostring(car.Position.Y > low + 2))"#, 200);
    let kept = eval_server(&mut game, r#"(function()
        local at = game.Players:GetPlayers()[1].Character.HumanoidRootPart.Position
        return tostring(workspace.Fixed.Position.Z > 0 and workspace.Far.Position.X < at.X - 20)
    end)()"#);
    assert_eq!((seen.as_str(), kept.as_str()), ("drove true, together true, thrown true", "true"));
    game.stop_play(&mut ());
}

/// A character that a LocalScript clones (an afterimage, a select screen, a film's double) is
/// one with a Humanoid on that client: it stands at its hip height, walks, jumps, says its
/// states, is in the way of the player's own character and dies, and the server has none of it.
/// (An Anchored one reads FallingDown, as every Humanoid that is not free to move.)
#[test]
fn a_character_cloned_by_a_client_stands_walks_and_dies_there() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 90);
    assert_eq!(game.run_luau_client(0, r#"
        local char = game.Players.LocalPlayer.Character
        char.Archivable = true
        -- (the player stands on the spawn, one stud above the ground its clones stand on)
        _G.start = char.HumanoidRootPart.Position - Vector3.yAxis
        _G.states, _G.died, _G.walked = {}, 0, nil
        for index, name in { "Stands", "Walks", "Jumps", "Dies", "Still" } do
            local m = char:Clone()
            m.Name = name
            if name == "Still" then m.HumanoidRootPart.Anchored = true end
            m:PivotTo(CFrame.new(_G.start + Vector3.new(0, 0, 12 * index)))
            m.Parent = workspace
        end
        workspace.Jumps.Humanoid.StateChanged:Connect(function(_, now) table.insert(_G.states, now.Name) end)
        workspace.Dies.Humanoid.Died:Connect(function() _G.died += 1 end)
        workspace.Walks.Humanoid.MoveToFinished:Connect(function(there) _G.walked = there end)"#), None);
    tick(&mut game, 60);
    let heights = r#"(function()
        local out = {}
        for _, name in { "Stands", "Walks", "Jumps", "Dies", "Still" } do
            local m = workspace[name]
            local off = m.HumanoidRootPart.Position.Y - _G.start.Y
            table.insert(out, string.format("%s %s %s", name, math.abs(off) < 0.1 and "stands" or string.format("%.3f", off), m.Humanoid:GetState().Name))
        end
        return table.concat(out, ", ")
    end)()"#;
    assert_eq!(
        eval_client(&mut game, 0, heights),
        "Stands stands Running, Walks stands Running, Jumps stands Running, Dies stands Running, Still stands FallingDown",
    );
    assert_eq!(eval_client(&mut game, 0, "workspace.Stands.Humanoid.FloorMaterial.Name ~= 'Air'"), "true");
    assert_eq!(game.run_luau_client(0, r#"
        workspace.Walks.Humanoid:MoveTo(_G.start + Vector3.new(20, 0, 24))
        workspace.Jumps.Humanoid.Jump = true
        workspace.Dies.Humanoid.Health = 0
        _G.top = 0
        game:GetService("RunService").Heartbeat:Connect(function()
            _G.top = math.max(_G.top, workspace.Jumps.HumanoidRootPart.Position.Y - _G.start.Y)
        end)
        game.Players.LocalPlayer.Character.Humanoid:MoveTo(_G.start + Vector3.new(0, 0, 20))"#), None);
    tick(&mut game, 150);
    let after = eval_client(&mut game, 0, r#"(function()
        local walks, own, stands = workspace.Walks, game.Players.LocalPlayer.Character, workspace.Stands
        return string.format("walked %s to %.0f, jumped %s %s, died %d %s, stands %s, pushed %s",
            tostring(_G.walked), walks.HumanoidRootPart.Position.X - _G.start.X,
            tostring(_G.top > 5), table.concat(_G.states, ">"), _G.died, workspace.Dies.Humanoid:GetState().Name,
            tostring(math.abs(stands.HumanoidRootPart.Position.Y - _G.start.Y) < 0.3),
            tostring((stands.HumanoidRootPart.Position - own.HumanoidRootPart.Position).Magnitude > 1.5 and stands.HumanoidRootPart.Position.Z - _G.start.Z > 13))
    end)()"#);
    assert_eq!(after, "walked true to 19, jumped true Running>Jumping>Freefall>Landed>Running, died 1 Dead, stands true, pushed true");
    let missing = "workspace:FindFirstChild('Stands') == nil";
    assert_eq!((eval_server(&mut game, missing), eval_client(&mut game, 1, missing)), ("true".into(), "true".into()));
    game.stop_play(&mut ());
}

/// A clone whose Animator plays a clip while it walks: its leg swings as the clip says, stays
/// on its hip and the body goes on at its walk speed and height, on the client that has it.
#[test]
fn a_client_clone_walks_with_its_animation() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 90);
    assert_eq!(game.run_luau_client(0, r#"
        local char = game.Players.LocalPlayer.Character
        char.Archivable = true
        local names = char:FindFirstChild("LeftUpperLeg") and { "LowerTorso", "LeftUpperLeg" } or { "Torso", "Left Leg" }
        local clip = Instance.new("KeyframeSequence")
        clip.Loop = true
        for time, angle in { [0] = 40, [0.4] = -40, [0.8] = 40 } do
            local frame, above = Instance.new("Keyframe"), nil
            frame.Time = time
            for _, name in { "HumanoidRootPart", names[1], names[2] } do
                local pose = Instance.new("Pose")
                pose.Name, pose.Weight, pose.Parent = name, 1, above or frame
                if name == names[2] then pose.CFrame = CFrame.Angles(math.rad(angle), 0, 0) end
                above = pose
            end
            frame.Parent = clip
        end
        local anim = Instance.new("Animation")
        anim.AnimationId = game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(clip)
        local m = char:Clone()
        m.Name = "Walker"
        for _, x in m:GetChildren() do if x:IsA("LocalScript") then x:Destroy() end end
        m:PivotTo(CFrame.new(char.HumanoidRootPart.Position + Vector3.new(0, -1, 14)))
        m.Parent = workspace
        local hum, root, leg, hip = m.Humanoid, m.HumanoidRootPart, m[names[2]], m[names[1]]
        local track = hum:FindFirstChildOfClass("Animator"):LoadAnimation(anim)
        track.Priority = Enum.AnimationPriority.Action4
        track:Play(0)
        hum:MoveTo(root.Position + Vector3.new(100, 0, 0))
        task.wait(0.5)
        local from, low, high, off, up = root.Position, 0, 0, 0, 0
        for frame = 1, 120 do
            game:GetService("RunService").Heartbeat:Wait()
            local swing = math.deg((hip.CFrame:ToObjectSpace(leg.CFrame)):ToEulerAnglesXYZ())
            low, high = math.min(low, swing), math.max(high, swing)
            off = math.max(off, (leg.Position - hip.Position).Magnitude)
            up = math.max(up, math.abs(root.Position.Y - from.Y))
        end
        _G.seen = string.format("swings %s, leg on %s, went %.0f, level %s",
            tostring(low < -30 and high > 30), tostring(off < 2.5), root.Position.X - from.X, tostring(up < 0.1))"#), None);
    tick(&mut game, 170);
    assert_eq!(eval_client(&mut game, 0, "tostring(_G.seen)"), "swings true, leg on true, went 32, level true");
    game.stop_play(&mut ());
}

/// Clones that are destroyed while they fall (by a loop, by their own state's event, in the
/// void, where the Model stays without its parts) leave nothing: no event after it, no body in
/// either world, nothing in the player's way.
#[test]
fn a_client_clone_destroyed_in_its_fall_leaves_nothing() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 90);
    assert_eq!(game.run_luau_client(0, r#"
        local char = game.Players.LocalPlayer.Character
        char.Archivable = true
        local start = char.HumanoidRootPart.Position
        _G.start, _G.late, _G.fell = start, 0, 0
        for index, name in { "Loop", "Event", "Void" } do
            local m = char:Clone()
            m.Name = name
            m:PivotTo(CFrame.new(start + Vector3.new(10 * index, name == "Void" and -350 or 30, name == "Void" and 3000 or 0)))
            m.Parent = workspace
            local gone = false
            m.Humanoid.StateChanged:Connect(function(_, now)
                if gone then _G.late += 1 end
                if now == Enum.HumanoidStateType.Freefall then
                    _G.fell += 1
                    if name == "Event" then gone = true m:Destroy() end
                end
            end)
            if name == "Loop" then
                task.spawn(function()
                    repeat task.wait() until m.HumanoidRootPart.Position.Y < start.Y + 3
                    _G.low = m.HumanoidRootPart.Position.Y - start.Y
                    gone = true
                    m:Destroy()
                end)
            end
        end"#), None);
    tick(&mut game, 100);
    assert_eq!(
        eval_client(&mut game, 0, "string.format('%d fell, %d late, in the path %s, left %s %s %s', _G.fell, _G.late, tostring(_G.low > 0), tostring(workspace:FindFirstChild('Loop')), tostring(workspace:FindFirstChild('Event')), tostring(workspace.Void:FindFirstChildWhichIsA('BasePart', true)))"),
        "3 fell, 0 late, in the path true, left nil nil nil",
    );
    let s = game.play.as_ref().unwrap();
    assert_eq!((s.client_npcs.any(), s.client_sim.has_bodies()), (false, false), "none is remembered or stepped");
    assert_eq!(game.run_luau_client(0, "local h = game.Players.LocalPlayer.Character.Humanoid h:MoveTo(_G.start + Vector3.new(60, 0, 0))"), None);
    tick(&mut game, 150);
    // (at 16 studs a second: 40 at most)
    assert_eq!(eval_client(&mut game, 0, "tostring(game.Players.LocalPlayer.Character.HumanoidRootPart.Position.X - _G.start.X > 38)"), "true");
    game.stop_play(&mut ());
}

/// Clones that died and were destroyed are forgotten. The server's world has bodies that
/// stand in for them only while theirs is the one client, and none after that client's
/// clones or a second guest with clones of its own are gone.
#[test]
fn clones_of_a_client_leave_nothing_of_theirs_behind() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 90);
    let stand_ins = |game: &Game| game.play.as_ref().unwrap().physics.stand_ins();
    let clones = r#"
        local char = game.Players.LocalPlayer.Character
        char.Archivable = true
        local start = char.HumanoidRootPart.Position
        _G.clones = {}
        for index = 1, 50 do
            local m = char:Clone()
            m.Name = "Clone"
            m:PivotTo(CFrame.new(start + Vector3.new(4.5 + (index - 1) % 10 * 5, 0, (index - 1) // 10 * 5)))
            m.Parent = workspace
            table.insert(_G.clones, m)
        end"#;
    let end = "(function() local dead = 0 for _, m in _G.clones do if m.Humanoid:GetState() == Enum.HumanoidStateType.Dead then dead += 1 end m:Destroy() end return dead end)()";
    assert_eq!(stand_ins(&game), 0);
    assert_eq!(game.run_luau_client(0, clones), None);
    tick(&mut game, 30);
    assert!(stand_ins(&game) > 0, "the character meets those beside it");
    assert_eq!(game.run_luau_client(0, "for _, m in _G.clones do m.Humanoid.Health = 0 end"), None);
    tick(&mut game, 30);
    assert_eq!(eval_client(&mut game, 0, end), "50");
    tick(&mut game, 5);
    let s = game.play.as_ref().unwrap();
    assert_eq!((s.client_npcs.any(), s.client_sim.has_bodies()), (false, false), "none is remembered or stepped");
    assert_eq!(stand_ins(&game), 0);

    assert_eq!(game.run_luau_client(0, clones), None);
    tick(&mut game, 30);
    assert!(stand_ins(&game) > 0);
    let guest = game.add_play_client(&mut ()).expect("a second guest");
    tick(&mut game, 90);
    assert_eq!(stand_ins(&game), 0, "none stays where the second guest found it");
    assert_eq!(game.run_luau_client(guest, clones), None);
    tick(&mut game, 30);
    assert_eq!(eval_client(&mut game, 0, "tostring(#_G.clones)"), "50");
    assert!(game.remove_play_client(guest, &mut ()));
    assert_eq!(eval_client(&mut game, 0, end), "0", "the first guest's stand as before");
    tick(&mut game, 5);
    let s = game.play.as_ref().unwrap();
    assert!(!s.client_npcs.any() && !s.client_sim.has_bodies() && stand_ins(&game) == 0, "both guests' are gone");
    game.stop_play(&mut ());
}

/// A client's NoCollisionConstraint holds for a sword it welds to its character from outside the
/// model, against a bar of the server's and one of its own; a bar without one stops the walk.
#[test]
fn a_clients_pair_lets_its_welded_sword_through() {
    let (mut game, seen) = with_own_parts(r#"
        local at = game.Players:GetPlayers()[1].Character.HumanoidRootPart.Position
        for name, x in { Open = 10, Shut = 30 } do
            local bar = Instance.new("Part")
            bar.Name, bar.Anchored, bar.Size, bar.Position, bar.Parent = name, true, Vector3.new(1, 3, 30), at + Vector3.new(x, 5, 0), workspace
        end"#, r#"
        local sword = part(Vector3.one, Vector3.new(2, 5, 0), { Massless = true })
        weld("Weld", root, sword)
        local own = part(Vector3.new(30, 3, 1), Vector3.new(20, 5, 0), { Anchored = true })
        for _, bar in { workspace:WaitForChild("Open"), own } do
            local pair = Instance.new("NoCollisionConstraint")
            pair.Part0, pair.Part1, pair.Parent = sword, bar, sword
        end
        walk()
        task.wait(3)
        _G.seen = string.format("held at the last bar %s", tostring(ahead(sword) > 28 and ahead(sword) < 29.5))"#, 200);
    assert_eq!(seen, "held at the last bar true");
    game.stop_play(&mut ());
}

/// An Anchored part whose surface moves and turns (a conveyor, a turntable) is freed by a
/// script: it reads its speed and its turn at once and goes on with them, also when physics
/// had moved it before it was Anchored.
#[test]
fn a_freed_conveyor_reads_its_turn_before_the_next_step() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(1);
    tick(&mut game, 30);
    for side in [Side::Server, Side::Client] {
        let run = |game: &mut Game, code: &str| {
            let error = if side == Side::Client { game.run_luau_client(0, code) } else { game.run_luau(side, code) };
            assert_eq!(error, None);
        };
        run(&mut game, r#"
            for index, name in { "New", "MovedBefore" } do
                local p = Instance.new("Part")
                p.Name, p.Anchored, p.Position = name, name == "New", Vector3.new(index * 30, 300, 0)
                p.Parent = workspace
            end"#);
        tick(&mut game, 5);
        run(&mut game, r#"
            for _, name in { "New", "MovedBefore" } do
                local p = workspace[name]
                p.Anchored = true
                p.AssemblyLinearVelocity = Vector3.new(4, 0, 0)
                p.AssemblyAngularVelocity = Vector3.new(0, 3, 0)
            end"#);
        tick(&mut game, 5);
        run(&mut game, r#"
            for _, name in { "New", "MovedBefore" } do
                local p = workspace[name]
                p.Anchored = false
                p:SetAttribute("AtOnce", p.AssemblyAngularVelocity)
                p:SetAttribute("Speed", p.AssemblyLinearVelocity)
                game:GetService("RunService").Heartbeat:Once(function() p:SetAttribute("Later", p.AssemblyAngularVelocity) end)
            end"#);
        tick(&mut game, 5);
        let read = r#"(function()
            local out = {}
            for _, name in { "New", "MovedBefore" } do
                local p = workspace[name]
                for _, what in { "AtOnce", "Speed", "Later" } do
                    local v = p:GetAttribute(what)
                    table.insert(out, string.format("%s %.1f %.1f", what, v.X, v.Y))
                end
                p:Destroy()
            end
            return table.concat(out, ", ")
        end)()"#;
        let seen = if side == Side::Client { eval_client(&mut game, 0, read) } else { eval_server(&mut game, read) };
        let one = "AtOnce 0.0 3.0, Speed 4.0 0.0, Later 0.0 3.0";
        assert_eq!(seen, format!("{one}, {one}"), "{side:?}");
    }
    game.stop_play(&mut ());
}

/// What this side of Roblox tells the other one, not the game's own remotes.
fn sent_by_roblox(world: &mut roblox_editor_engine::runtime::World) -> Vec<roblox_editor_engine::runtime::RemoteMsg> {
    let (ours, rest) = std::mem::take(&mut world.outbox)
        .into_iter()
        .partition(|msg| roblox_editor_engine::runtime::domains::web_social::is_engine_msg(&msg.args));
    world.outbox = rest;
    ours
}

/// The server opens a window of Roblox for one player: the others never hear of it.
#[test]
fn a_window_of_roblox_goes_to_its_player_alone() {
    let mut game = Game::new(None);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    for (name, ask) in [
        ("Player2", r#"game:GetService("MarketplaceService"):PromptRobuxTransferAsync(game.Players.Player2, 55, 20)"#),
        ("Player1", r#"game:GetService("MarketplaceService"):PromptProductPurchase(game.Players.Player1, 7)"#),
        ("Player2", r#"game:GetService("SocialService"):PromptGameInvite(game.Players.Player2)"#),
        ("Player2", r#"game:GetService("MarketplaceService"):PromptCancelSubscription(game.Players.Player2, "EXP-7")"#),
    ] {
        sent_by_roblox(game.server_world().unwrap());
        assert_eq!(game.run_luau(Side::Server, &format!("task.spawn(function() {ask} end)")), None, "{ask}");
        let to: Vec<_> = sent_by_roblox(game.server_world().unwrap()).iter().map(|msg| msg.target).collect();
        game.server_front();
        let players = game.doc.find_child(game.doc.dom.root_ref(), "Players").unwrap();
        let player = game.doc.find_named(players, name).unwrap();
        game.shown_front();
        assert_eq!(to, [Some(player)], "{ask}");
    }
    game.stop_play(&mut ());
}

/// Two players and a server that notes in `_G.log` what comes of its purchase prompts.
fn a_shop() -> Game {
    let mut game = Game::new(None);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    let notes = r#"
        local shop, commerce = game:GetService("MarketplaceService"), game:GetService("CommerceService")
        _G.log = {}
        local function note(...)
            local words = {}
            for i, v in {...} do words[i] = type(v) == "table" and "items" or tostring(v) end
            table.insert(_G.log, table.concat(words, " "))
        end
        for _, name in {"PromptPurchaseFinished", "PromptGamePassPurchaseFinished", "PromptProductPurchaseFinished", "PromptBundlePurchaseFinished",
            "PromptSubscriptionPurchaseFinished", "PromptRobloxSubscriptionPurchaseFinished", "PromptBulkPurchaseFinished"} do
            shop[name]:Connect(function(...) note(name, ...) end)
        end
        commerce.PromptCommerceProductPurchaseFinished:Connect(function(...) note("PromptCommerceProductPurchaseFinished", ...) end)
        for _, kind in {"DeveloperProduct", "RobuxTransferSender", "RobuxTransferReceiver"} do
            shop:BindReceiptHandler(Enum.ReceiptType[kind], function(receipt)
                note("receipt", kind, receipt.PlayerId, receipt.ProductId or receipt.CurrencySpent)
                return Enum.ReceiptDecision.Processed
            end)
        end
    "#;
    assert_eq!(game.run_luau(Side::Server, notes), None);
    game
}

/// What the server noted since the last look, and forgets it.
fn noted(game: &mut Game) -> String {
    let told = game.run_luau(Side::Server, "local all = table.concat(_G.log, '; ') table.clear(_G.log) error('NOTED[' .. all .. ']', 0)").unwrap();
    let from = told.find("NOTED[").unwrap() + "NOTED[".len();
    told[from..told.rfind(']').unwrap()].to_string()
}

/// The server's question, taken off the wire on its way to a player.
fn asked(game: &mut Game, ask: &str) -> roblox_editor_engine::runtime::RemoteMsg {
    sent_by_roblox(game.server_world().unwrap());
    assert_eq!(game.run_luau(Side::Server, &format!("task.spawn(function() {ask} end)")), None, "{ask}");
    let mut sent = sent_by_roblox(game.server_world().unwrap());
    assert_eq!(sent.len(), 1, "{ask}");
    sent.remove(0)
}

/// Client `idx` answers `question`, as its window does: it buys and closes, or only closes.
fn answer(game: &mut Game, idx: usize, question: &roblox_editor_engine::runtime::RemoteMsg, buys: bool) {
    use roblox_editor_engine::runtime::Xfer;
    let word = |word: &str| Xfer::Str(word.as_bytes().into());
    game.server_front();
    game.swap_client(idx);
    let inst = game.play.as_ref().unwrap().other_doc.as_ref().unwrap().dom.root_ref();
    let world = game.client_world().unwrap();
    let token = &question.args[2];
    let said = [
        buys.then(|| vec![question.args[0].clone(), word("purchase"), token.clone(), Xfer::Num(5.0)]),
        Some(vec![question.args[0].clone(), word("complete"), token.clone(), Xfer::Bool(buys)]),
    ];
    for args in said.into_iter().flatten() {
        world.outbox.push(roblox_editor_engine::runtime::RemoteMsg { inst, target: None, args, ..question.clone() });
    }
    game.shown_front();
    tick(game, 10);
}

/// A player who knows of another one's question, and answers it, changes nothing: the
/// server hears only the player that it asked, whatever is for sale.
// Offline purchase simulation has a server receipt callback and its own
// queue. Run it with a process-local policy so other Play tests keep the
// Studio client-only event contract.
fn run_offline_shop_test() -> bool {
    if roblox_editor_core::offline::enabled() {
        return true;
    }
    let this = std::thread::current();
    let name = this.name().expect("named test thread");
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env("ROBLOX_EDITOR_NEXA_OFFLINE", "1")
        .status()
        .unwrap();
    assert!(status.success(), "{name} failed in offline mode");
    false
}

#[test]
fn another_players_answer_buys_nothing() {
    if !run_offline_shop_test() {
        return;
    }
    let mut game = a_shop();
    let id = eval_server(&mut game, "game.Players.Player2.UserId");
    for (ask, outcome) in [
        ("shop:PromptPurchase(player, 11)", "PromptPurchaseFinished Player2 11 true".to_string()),
        ("shop:PromptGamePassPurchase(player, 12)", "PromptGamePassPurchaseFinished Player2 12 true".into()),
        ("shop:PromptProductPurchase(player, 13)", format!("receipt DeveloperProduct {id} 13; PromptProductPurchaseFinished {id} 13 true")),
        ("shop:PromptBundlePurchase(player, 14)", "PromptBundlePurchaseFinished Player2 14 true".into()),
        ("shop:PromptBulkPurchase(player, {{Type = Enum.MarketplaceProductType.AvatarAsset, Id = '15'}}, {})",
            "PromptBulkPurchaseFinished Player2 Enum.MarketplaceBulkPurchasePromptStatus.Completed items".into()),
        ("shop:PromptSubscriptionPurchase(player, 'EXP-16')", "PromptSubscriptionPurchaseFinished Player2 EXP-16 true".into()),
        ("shop:PromptPremiumPurchase(player)", "PromptRobloxSubscriptionPurchaseFinished Player2 true".into()),
        ("shop:PromptRobuxTransferAsync(player, 55, 17)", format!("receipt RobuxTransferSender {id} 17")),
        ("game:GetService('CommerceService'):PromptCommerceProductPurchase(player, 'c18')", "PromptCommerceProductPurchaseFinished Player2 c18".into()),
    ] {
        let question = asked(&mut game, &format!("local shop, player = game:GetService('MarketplaceService'), game.Players.Player2 {ask}"));
        answer(&mut game, 0, &question, true);
        assert_eq!(noted(&mut game), "", "{ask}: the first player answers");
        answer(&mut game, 1, &question, true);
        assert_eq!(noted(&mut game), outcome, "{ask}: the second one, who was asked");
    }
    game.stop_play(&mut ());
}

/// Two players are asked at the same moment: each one sees their own question alone,
/// and what one answers is nothing to the other.
#[test]
fn two_players_asked_together_answer_for_themselves() {
    if !run_offline_shop_test() {
        return;
    }
    let mut game = a_shop();
    let ids = [1, 2].map(|n| eval_server(&mut game, &format!("game.Players.Player{n}.UserId")));
    let ask = |n: usize| format!("game:GetService('MarketplaceService'):PromptRobuxTransferAsync(game.Players.Player{n}, 55, 2{n})");
    let questions = [1, 2].map(|n| asked(&mut game, &ask(n)));
    game.server_world().unwrap().outbox.extend(questions.iter().cloned());
    tick(&mut game, 60);
    for idx in 0..2 {
        game.server_front();
        game.swap_client(idx);
        let words = roblox_editor_engine::gui::asking(game.play.as_ref().unwrap().other_doc.as_ref().unwrap()).unwrap_or_default();
        game.shown_front();
        assert!(words.contains(&format!("Send 2{} Robux", idx + 1)), "client {}: {words}", idx + 1);
        assert_eq!(words.matches("Robux to").count(), 1, "client {}: {words}", idx + 1);
    }
    // Each one tries the other's question first.
    answer(&mut game, 0, &questions[1], true);
    answer(&mut game, 1, &questions[0], true);
    assert_eq!(noted(&mut game), "");
    answer(&mut game, 0, &questions[0], true);
    assert_eq!(noted(&mut game), format!("receipt RobuxTransferSender {} 21", ids[0]));
    answer(&mut game, 1, &questions[1], false);
    assert_eq!(noted(&mut game), "", "the second one only closes the window");
    game.stop_play(&mut ());
}

/// Two clients that play in one program: what one's scripts and window do with
/// text fields, the mouse, menus and Roblox's own interface is not the other's.
#[test]
fn the_text_field_presses_and_menus_of_two_clients_stay_apart() {
    use roblox_editor_engine::gui::{share, CoreRequest};
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.focused_client = Some(0);
        s.client_windows = vec![
            crate::play::ClientWindowState::new(1, "Player1".into()),
            crate::play::ClientWindowState::new(2, "Player2".into()),
        ];
    }
    for idx in 0..2 {
        let made = game.run_luau_client(
            idx,
            r#"
            local screen = Instance.new("ScreenGui")
            screen.IgnoreGuiInset = true
            screen.Parent = game.Players.LocalPlayer:WaitForChild("PlayerGui")
            _G.box = Instance.new("TextBox")
            _G.box.Text, _G.box.ClearTextOnFocus = "", false
            _G.box.Position, _G.box.Size = UDim2.fromOffset(300, 200), UDim2.fromOffset(200, 40)
            _G.box.Parent = screen
            _G.button = Instance.new("TextButton")
            _G.button.Position, _G.button.Size = UDim2.fromOffset(300, 300), UDim2.fromOffset(200, 40)
            _G.button.Parent = screen
            _G.presses, _G.began = 0, 0
            _G.button.Activated:Connect(function() _G.presses += 1 end)
            game:GetService("UserInputService").InputBegan:Connect(function(input)
                if input.UserInputType == Enum.UserInputType.MouseButton1 then _G.began += 1 end
            end)
            "#,
        );
        assert_eq!(made, None);
    }
    let windows = [egui::Context::default(), egui::Context::default()];
    // A picture of both windows, the first one with the keyboard and the mouse, and a step.
    let mut frame = |game: &mut Game, events: Vec<egui::Event>| {
        let mut events = Some(events);
        for (idx, ctx) in windows.iter().enumerate() {
            let raw = egui::RawInput {
                focused: idx == 0,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events: if idx == 0 { events.take().unwrap_or_default() } else { Vec::new() },
                ..Default::default()
            };
            let started = roblox_editor_core::sim_clock::now();
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    game.render_client_window_opts(ui, idx, started, 1.0 / 60.0, idx == 0, true);
                });
            });
            out.textures_delta.clear();
        }
        tick(game, 1);
    };
    for _ in 0..4 {
        frame(&mut game, Vec::new());
    }
    let mut wrong = Vec::new();
    let mut check = |what: &str, got: String, want: &str| {
        if got != want {
            wrong.push(format!("{what}: {got}, not {want}"));
        }
    };

    // Each has its own text field, and the letters go to the window's own.
    for idx in 0..2 {
        assert_eq!(game.run_luau_client(idx, "_G.box:CaptureFocus()"), None);
    }
    for _ in 0..3 {
        frame(&mut game, Vec::new());
    }
    let focused = "game:GetService('UserInputService'):GetFocusedTextBox() == _G.box";
    for idx in 0..2 {
        check(&format!("client {idx} keeps its text field"), eval_client(&mut game, idx, focused), "true");
    }
    let letter = |key, text: &str| {
        vec![
            egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE },
            egui::Event::Text(text.into()),
        ]
    };
    frame(&mut game, letter(egui::Key::H, "h"));
    frame(&mut game, letter(egui::Key::I, "i"));
    for _ in 0..3 {
        frame(&mut game, Vec::new());
    }
    check("typed in the first window", eval_client(&mut game, 0, "_G.box.Text"), "hi");
    check("typed in the first window, at the second", eval_client(&mut game, 1, "_G.box.Text"), "");
    assert_eq!(game.run_luau_client(0, "_G.box:ReleaseFocus()"), None);
    for _ in 0..3 {
        frame(&mut game, Vec::new());
    }
    check("the second keeps its field", eval_client(&mut game, 1, focused), "true");
    assert_eq!(game.run_luau_client(1, "_G.box:ReleaseFocus()"), None);

    // A press and a held button are the first window's alone.
    let at = egui::pos2(400.0, 320.0);
    let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    frame(&mut game, vec![egui::Event::PointerMoved(at)]);
    frame(&mut game, vec![press(true)]);
    frame(&mut game, Vec::new());
    let held = "game:GetService('UserInputService'):IsMouseButtonPressed(Enum.UserInputType.MouseButton1)";
    check("the first holds the button", eval_client(&mut game, 0, held), "true");
    check("the second holds none", eval_client(&mut game, 1, held), "false");
    frame(&mut game, vec![press(false)]);
    for _ in 0..3 {
        frame(&mut game, Vec::new());
    }
    check("the first hears the press", eval_client(&mut game, 0, "_G.presses .. ' ' .. _G.began"), "1 1");
    check("the second hears nothing", eval_client(&mut game, 1, "_G.presses .. ' ' .. _G.began"), "0 0");

    // An open menu and a request to Roblox's interface.
    game.server_front();
    game.swap_client(0);
    share().core_menu_open = true;
    share().core_requests.push(CoreRequest::Report);
    game.swap_client(1);
    check("the second has no menu open", share().core_menu_open.to_string(), "false");
    check("the second asked for nothing", share().core_requests.len().to_string(), "0");
    game.swap_client(0);
    check("the first's menu is open", share().core_menu_open.to_string(), "true");
    check("the first's request waits", share().core_requests.len().to_string(), "1");
    game.shown_front();
    game.stop_play(&mut ());
    assert!(!share().core_menu_open, "nothing of a client is left after Stop");
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Roblox asks the second player whether to send Robux. The first player presses
/// the same place and the keys that confirm: that answers nothing. The second one's
/// own press does.
#[test]
fn only_the_player_who_is_asked_confirms_a_purchase() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 12);
    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.client_windows = vec![
            crate::play::ClientWindowState::new(1, "Player1".into()),
            crate::play::ClientWindowState::new(2, "Player2".into()),
        ];
    }
    let made = game.run_luau_client(
        0,
        r#"
        local screen = Instance.new("ScreenGui")
        screen.IgnoreGuiInset, screen.Parent = true, game.Players.LocalPlayer:WaitForChild("PlayerGui")
        local all = Instance.new("TextButton")
        all.Size, all.Parent, _G.presses = UDim2.fromScale(1, 1), screen, 0
        all.Activated:Connect(function() _G.presses += 1 end)
        "#,
    );
    assert_eq!(made, None);
    let windows = [egui::Context::default(), egui::Context::default()];
    windows.iter().for_each(roblox_editor_engine::ti::install);
    let mut time = 0.0;
    // A picture of both windows, `at` the one with the keyboard and the mouse, and a step.
    let mut frame = |game: &mut Game, at: usize, events: Vec<egui::Event>| {
        time += 1.0 / 60.0;
        game.play.as_mut().unwrap().focused_client = Some(at);
        for (idx, ctx) in windows.iter().enumerate() {
            let raw = egui::RawInput {
                focused: idx == at,
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                events: if idx == at { events.clone() } else { Vec::new() },
                ..Default::default()
            };
            let started = roblox_editor_core::sim_clock::now();
            let mut out = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    game.render_client_window_opts(ui, idx, started, 1.0 / 60.0, idx == at, true);
                });
            });
            out.textures_delta.clear();
        }
        tick(game, 1);
    };
    let words = |game: &Game| roblox_editor_engine::gui::asking(&game.play.as_ref().unwrap().client_windows[1].doc);
    let ask = r#"task.spawn(function()
        game:GetService("MarketplaceService"):PromptRobuxTransferAsync(game.Players.Player2, 55, 20)
    end)"#;
    assert_eq!(game.run_luau(Side::Server, ask), None);
    // (its button takes a press after three seconds)
    for _ in 0..300 {
        frame(&mut game, 0, Vec::new());
    }
    assert!(words(&game).is_some_and(|words| words.contains("Send 20 Robux")), "{:?}", words(&game));
    let buy = {
        let win = &game.play.as_ref().unwrap().client_windows[1];
        let question = roblox_editor_engine::gui::question(&win.doc).unwrap();
        let named = |r: &rbx_dom_weak::types::Ref| win.doc.dom.get_by_ref(*r).is_some_and(|i| i.name == "Buy");
        let button = win.gui.layout.keys().copied().find(|r| named(r) && win.doc.is_ancestor(question, *r)).expect("its button is drawn");
        let area = &win.gui.layout[&button];
        egui::pos2(area.pos[0] + area.size[0] / 2.0, area.pos[1] + area.size[1] / 2.0)
    };
    let mut confirm = |game: &mut Game, at: usize| {
        let press = |pressed| egui::Event::PointerButton { pos: buy, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let key = |key| egui::Event::Key { key, physical_key: Some(key), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        for events in [vec![egui::Event::PointerMoved(buy)], vec![press(true)], vec![press(false)], vec![key(egui::Key::Backslash)], vec![key(egui::Key::Enter)]] {
            frame(game, at, events);
            for _ in 0..30 {
                frame(game, at, Vec::new());
            }
        }
    };
    confirm(&mut game, 0);
    assert_eq!(eval_client(&mut game, 0, "tostring(_G.presses > 0)"), "true", "the first one's press arrived in its own game");
    assert!(words(&game).is_some_and(|words| words.contains("Send 20 Robux") && words.contains("Buy")), "still asked: {:?}", words(&game));
    confirm(&mut game, 1);
    assert!(!words(&game).is_some_and(|words| words.contains("Send 20 Robux")), "its own press answers: {:?}", words(&game));
    game.stop_play(&mut ());
}

/// The clients show our own menu, also where Studio's scripts are installed.
fn own_menus(game: &mut Game) {
    game.server_front();
    for idx in [1, 0] {
        game.swap_client(idx);
        game.play.as_mut().unwrap().game.core_scripts_active = false;
    }
    game.shown_front();
}

/// Roblox's menu belongs to the window that it was opened in: the other player
/// plays on, Respawn is that player's own, and Leave takes only that player out.
fn each_window_has_its_own_menu(mut game: Game) {
    use crate::play::game::game_menu::MenuPage;
    use roblox_editor_engine::gui::CoreRequest;
    let windows = [egui::Context::default(), egui::Context::default()];
    windows.iter().for_each(roblox_editor_engine::ti::install);
    let mut time = 0.0;
    // A picture of both windows, the second one in use, and a step.
    let mut frames = |game: &mut Game, n: usize, mut events: Vec<egui::Event>| {
        for _ in 0..n {
            time += 1.0 / 60.0;
            game.play.as_mut().unwrap().focused_client = Some(1);
            for (idx, ctx) in windows.iter().enumerate() {
                let raw = egui::RawInput {
                    focused: idx == 1,
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
                    events: if idx == 1 { std::mem::take(&mut events) } else { Vec::new() },
                    ..Default::default()
                };
                let started = roblox_editor_core::sim_clock::now();
                let mut out = ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                        game.render_client_window_opts(ui, idx, started, 1.0 / 60.0, idx == 1, true);
                    });
                });
                out.textures_delta.clear();
            }
            tick(game, 1);
        }
    };
    let key = |key| [true, false].map(|pressed| egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: egui::Modifiers::NONE }).to_vec();
    let menus = |game: &Game| {
        let s = game.play.as_ref().unwrap();
        s.client_windows.iter().map(|win| (win.menu.open, win.menu.menu.page)).collect::<Vec<_>>()
    };
    // (the menu slides in by the clock on the wall, and takes a press from half way)
    let slide = || std::thread::sleep(std::time::Duration::from_millis(600));
    let is_open = "game:GetService('GuiService').MenuIsOpen";
    let health = "game.Players.LocalPlayer.Character.Humanoid.Health";
    frames(&mut game, 10, Vec::new());

    // Escape opens it in the window in use, and only that player's scripts hear of it.
    frames(&mut game, 1, key(egui::Key::Escape));
    frames(&mut game, 5, Vec::new());
    assert_eq!(menus(&game), [(false, MenuPage::People), (true, MenuPage::People)]);
    assert_eq!(eval_client(&mut game, 0, is_open), "false");
    assert_eq!(eval_client(&mut game, 1, is_open), "true");
    frames(&mut game, 1, key(egui::Key::Escape));
    frames(&mut game, 5, Vec::new());
    assert_eq!(menus(&game)[1].0, false);
    assert_eq!(eval_client(&mut game, 1, is_open), "false");

    // Report and Respawn, asked for in the top bar of the second window.
    let ask = |game: &Game, request| {
        let own = game.play.as_ref().unwrap().client_guis[1].clone().unwrap();
        let _own = roblox_editor_engine::gui::client_share(own);
        roblox_editor_engine::gui::share().core_requests.push(request);
    };
    ask(&game, CoreRequest::Report);
    frames(&mut game, 3, Vec::new());
    assert_eq!(menus(&game), [(false, MenuPage::People), (true, MenuPage::Report)]);
    ask(&game, CoreRequest::Respawn);
    frames(&mut game, 3, Vec::new());
    assert_eq!(menus(&game), [(false, MenuPage::People), (true, MenuPage::ConfirmReset)]);
    assert_eq!(eval_client(&mut game, 1, health), "100");
    let confirm = |game: &Game| game.play.as_ref().unwrap().client_windows[1].menu.menu.rects["confirm"].center();
    let press = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    slide();
    frames(&mut game, 2, Vec::new());
    let at = confirm(&game);
    frames(&mut game, 1, vec![egui::Event::PointerMoved(at)]);
    frames(&mut game, 1, vec![press(at, true)]);
    frames(&mut game, 1, vec![press(at, false)]);
    frames(&mut game, 6, Vec::new());
    assert!(!menus(&game)[1].0, "Respawn closes the menu");
    assert_eq!(eval_client(&mut game, 1, health), "0", "the second player starts again");
    assert_eq!(eval_client(&mut game, 0, health), "100", "the first one plays on");

    // Escape, L and the button: that player leaves, the test goes on.
    let first = game.play.as_ref().unwrap().client_guis[0].clone().unwrap();
    frames(&mut game, 1, key(egui::Key::Escape));
    frames(&mut game, 1, key(egui::Key::L));
    slide();
    frames(&mut game, 2, Vec::new());
    assert_eq!(menus(&game)[1], (true, MenuPage::ConfirmLeave));
    let at = confirm(&game);
    frames(&mut game, 1, vec![egui::Event::PointerMoved(at)]);
    frames(&mut game, 1, vec![press(at, true)]);
    frames(&mut game, 1, vec![press(at, false)]);
    tick(&mut game, 6);
    let s = game.play.as_ref().expect("the others play on");
    assert_eq!(s.client_names, vec!["Player1".to_string()]);
    let [Some(left)] = &s.client_guis[..] else { panic!("one player has one text field and menu state") };
    assert!(std::sync::Arc::ptr_eq(left, &first), "the player who stays keeps the own one");
    assert_eq!(eval_client(&mut game, 0, "#game.Players:GetPlayers()"), "1");
    game.stop_play(&mut ());
}

#[test]
fn each_window_has_its_own_menu_beside_the_view() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 20);
    own_menus(&mut game);
    game.show_play_side(Side::Server, &mut ());
    let s = game.play.as_mut().unwrap();
    s.multi_window = true;
    s.client_windows = vec![
        crate::play::ClientWindowState::new(1, "Player1".into()),
        crate::play::ClientWindowState::new(2, "Player2".into()),
    ];
    each_window_has_its_own_menu(game);
}

#[test]
fn each_window_has_its_own_menu_on_the_play_worker() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_threaded(2, &mut (), false, None);
    let _ = game.on_play_worker(|g| {
        g.play_shows_client = false;
        g.server_front();
        if let Some(s) = g.play.as_mut() {
            s.multi_window = true;
            s.showing = Side::Server;
            s.focused_client = Some(0);
        }
        g.sync_audio_mutes();
        g.shown_front();
    });
    tick(&mut game, 42);
    let _ = game.on_play_worker(own_menus);
    tick(&mut game, 4);
    each_window_has_its_own_menu(game);
}

/// When OS focus leaves the active Play client window (e.g. taking an OS
/// screenshot), input & keys must still clear, while quality stays high for
/// the active client and background clients continue to use preview quality.
#[test]
fn active_client_keeps_high_quality_when_os_unfocused_but_releases_input() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(2);
    tick(&mut game, 4);

    {
        let s = game.play.as_mut().unwrap();
        s.multi_window = true;
        s.focused_client = Some(0);
        s.client_windows = vec![
            crate::play::ClientWindowState::new(1, "Player1".into()),
            crate::play::ClientWindowState::new(2, "Player2".into()),
        ];
    }

    // Active client stays high quality even when OS focus is false;
    // non-active background client stays low quality unless pinned HQ.
    assert!(game.client_window_high_quality(0, false, false));
    assert!(!game.client_window_high_quality(1, false, false));
    assert!(game.client_window_high_quality(1, false, true));

    // When focus moves to Server, neither client is active.
    game.play.as_mut().unwrap().focused_client = None;
    assert!(!game.client_window_high_quality(0, false, false));
    game.play.as_mut().unwrap().focused_client = Some(0);

    // Rendering the active client while OS-unfocused still clears held keys & pending keyboard.
    let ctx = egui::Context::default();
    let started = roblox_editor_core::sim_clock::now();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
    let win = &mut game.play.as_mut().unwrap().client_windows[0];
    win.mouse_behavior = 1;
    win.grab_use_confined = true;
    ctx.run_ui(egui::RawInput {
        screen_rect: Some(screen),
        events: vec![egui::Event::PointerMoved(screen.center())],
        ..Default::default()
    }, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            game.render_client_window_opts(ui, 0, started, 1.0 / 60.0, true, true);
        });
    }).textures_delta.clear();
    let raw_focused = egui::RawInput {
        focused: true,
        screen_rect: Some(screen),
        events: vec![egui::Event::Key {
            key: egui::Key::W,
            physical_key: Some(egui::Key::W),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw_focused, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            game.render_client_window_opts(ui, 0, started, 1.0 / 60.0, true, true);
        });
    });
    out.textures_delta.clear();
    assert!(game.play.as_ref().unwrap().client_windows[0].phys.iter().any(|k| k == egui::Key::W));
    assert!(game.play.as_ref().unwrap().client_windows[0].pending_keyboard.is_some());
    assert!(game.client_main_grab.is_some());

    let raw_unfocused = egui::RawInput {
        focused: false,
        screen_rect: Some(screen),
        events: vec![egui::Event::WindowFocused(false)],
        ..Default::default()
    };
    let mut out = ctx.run_ui(raw_unfocused, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            game.render_client_window_opts(ui, 0, started, 1.0 / 60.0, false, true);
        });
    });
    out.textures_delta.clear();
    let cmds = &out.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(cmds.iter().any(|c| matches!(c, egui::ViewportCommand::CursorGrab(egui::viewport::CursorGrab::None))));
    assert!(!cmds.iter().any(|c| matches!(c, egui::ViewportCommand::CursorPosition(_))));
    assert!(game.client_main_grab.is_none() && game.client_main_cursor_hidden.is_none());
    let win0 = &game.play.as_ref().unwrap().client_windows[0];
    assert!(win0.phys.iter().next().is_none(), "unfocused window must release physical keys");
    assert!(win0.pending_keyboard.is_none(), "unfocused window must clear pending keyboard");

    // A redraw may contain both focus edges. Keep new keys for both docked
    // (pre-captured) and popped clients, but never apply the old grab's motion.
    let press = |key| egui::Event::Key {
        key, physical_key: Some(key), pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
    };
    for pre_capture in [true, false] {
        game.frame_no += 1;
        ctx.run_ui(egui::RawInput {
            screen_rect: Some(screen),
            events: vec![egui::Event::PointerMoved(screen.center()), press(egui::Key::W)],
            ..Default::default()
        }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                game.render_client_window_opts(ui, 0, started, 1.0 / 60.0, true, false);
            });
        }).textures_delta.clear();
        let win = &mut game.play.as_mut().unwrap().client_windows[0];
        assert!(win.game_grab.is_some() && win.phys.down(egui::Key::W));
        assert!(win.world_mouse.event(2, true, true));
        game.frame_no += 1;
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            events: vec![
                press(egui::Key::A),
                egui::Event::WindowFocused(false),
                egui::Event::WindowFocused(true),
                egui::Event::PointerMoved(screen.center()),
                egui::Event::MouseMoved(egui::vec2(24.0, 8.0)),
                press(egui::Key::D),
            ],
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            if pre_capture {
                game.pre_capture_focused_client_input(&ctx);
                let win = &game.play.as_ref().unwrap().client_windows[0];
                assert!(!win.phys.down(egui::Key::W) && win.phys.down(egui::Key::D));
                assert!(!win.world_mouse.is_held(2));
            }
            egui::CentralPanel::default().show(ui, |ui| {
                game.render_client_window_opts(ui, 0, started, 1.0 / 60.0, true, true);
            });
        });
        out.textures_delta.clear();
        let win = &game.play.as_ref().unwrap().client_windows[0];
        assert!(!win.phys.down(egui::Key::W) && win.phys.down(egui::Key::D));
        assert!(matches!(win.pending_key_taps.as_slice(), [crate::play::game::KeyTap { key: egui::Key::D, processed: false, .. }]));
        assert!(!win.world_mouse.is_held(2));
        assert_eq!(win.pending_mouse_delta, glam::Vec2::ZERO);
        assert!(win.game_grab.is_none());
    }
    game.stop_play_now(&mut ());
}
