//! Play-testing teleports, end to end, in a process of their own: the
//! pending request, the arrival's join data and the in-flight flag are
//! process-wide (one Play session in the editor), and the crate's other tests
//! start and stop Play sessions in parallel, which clear them. In the unit
//! test binary that made this test wait out its whole timeout now and then
//! (macOS and Windows CI).

use std::time::{Duration, Instant};

use roblox_editor_engine::runtime::Side;
use roblox_editor_player::game::Game;
use roblox_editor_player::preview::NativePlayback;

/// Both tests use the process-wide request, arrival and in-flight flag.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

roblox_editor_core::isolate_tests!();

fn origin(place_id: u64, universe_id: u64) -> roblox_editor_account::CloudOrigin {
    roblox_editor_account::CloudOrigin { place_id, universe_id, ..Default::default() }
}

/// A server TeleportAsync to the open place ends the session and starts
/// another on the edit document (unsaved edits included), whose player
/// arrives with the data; Stop then brings the edit document back.
#[test]
fn teleport_to_the_open_place_restarts_play_with_join_data() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut game = Game::new(None);
    game.doc.cloud = Some(origin(5, 9));
    let edit_id = game.doc.id;
    game.start_play_joined();
    assert!(game.is_playing());
    assert_eq!(game.run_luau(Side::Server, r#"
        assert(game.PlaceId==5 and game.GameId==9)
        local p=game:GetService('Players'):GetPlayers()[1]
        assert(next(p:GetJoinData())==nil)
        workspace:SetAttribute('session',1)
        local o=Instance.new('TeleportOptions');o:SetTeleportData({coins=3})
        assert(game:GetService('TeleportService'):TeleportAsync(5,{p},o)==nil)
    "#), None);
    let ctx = egui::Context::default();
    let t = Instant::now();
    let mut ready = false;
    // (generous: a cold CI runner without Studio content is slow to build
    // the destination session)
    while !ready && t.elapsed() < Duration::from_secs(60) {
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        ready = game.poll_teleport();
    }
    assert!(ready, "the destination never got ready");
    game.stop_play(&mut ());
    assert_eq!(game.doc.id, edit_id, "Stop of the old session brings the edit document back");
    game.start_play_joined();
    assert_eq!(game.run_luau(Side::Server, r#"
        assert(game.PlaceId==5 and game.GameId==9)
        assert(workspace:GetAttribute('session')==nil,'a fresh server from the edit document')
        local j=game:GetService('Players'):GetPlayers()[1]:GetJoinData()
        assert(j.SourcePlaceId==5 and j.SourceGameId==9 and j.TeleportData.coins==3 and j.Members==nil)
    "#), None);
    assert_eq!(game.run_luau(Side::Client, r#"
        local d=game:GetService('TeleportService'):GetLocalPlayerTeleportData()
        assert(d and d.coins==3)
    "#), None);
    game.stop_play(&mut ());
    assert_eq!(game.doc.id, edit_id);
    // A plain Play afterwards is no teleport's arrival.
    game.start_play_joined();
    assert_eq!(game.run_luau(Side::Server, r#"
        assert(next(game:GetService('Players'):GetPlayers()[1]:GetJoinData())==nil)
    "#), None);
    game.stop_play(&mut ());
}

/// The same in the preview player, whose session runs on a thread of its own:
/// before, the request was never taken there and the game just went on. The
/// Output keeps the first session's lines, and Stop brings the place back.
#[test]
fn the_preview_player_teleports_to_the_open_place() {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut game = Game::new(None);
    game.doc = roblox_editor_core::doc::Document::new_place();
    game.doc.cloud = Some(origin(5, 9));
    let edit_id = game.doc.id;
    let root = game.doc.dom.root_ref();
    let scripts = game.doc.find_child(root, "ServerScriptService").unwrap();
    game.doc.dom.insert(scripts, rbx_dom_weak::InstanceBuilder::new("Script").with_property("Source", r#"
        local p = game.Players:GetPlayers()[1] or game.Players.PlayerAdded:Wait()
        local data = p:GetJoinData().TeleportData
        if data then print("ARRIVED", game.PlaceId, game.GameId, data.coins, workspace:GetAttribute("session")) return end
        print("LEAVING")
        workspace:SetAttribute("session", 1)
        local o = Instance.new("TeleportOptions") o:SetTeleportData({coins = 3})
        game:GetService("TeleportService"):TeleportAsync(5, {p}, o)
    "#));
    let mut player = NativePlayback::start(&mut game).unwrap();
    let ctx = egui::Context::default();
    let has = |game: &Game, text: &str| game.log.iter().any(|l| l.text.contains(text));
    let t = Instant::now();
    while !has(&game, "ARRIVED") {
        assert!(game.is_playing() && t.elapsed() < Duration::from_secs(60), "{:?}", game.log.iter().map(|l| &l.text).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(5));
        player.frame(&mut game, &ctx, 1.0 / 60.0);
    }
    assert!(has(&game, "ARRIVED 5 9 3 nil"), "a fresh server from the edit document");
    assert!(has(&game, "LEAVING"));
    drop(player);
    game.stop_play(&mut ());
    assert_eq!(game.doc.id, edit_id);
}

/// Two places in one session, there and back: each plays its own DataModel
/// with its own ids, and the player brings the data of the place they left.
/// (The other place's file comes from Roblox; here it is given as loaded.)
#[test]
fn a_teleport_goes_to_another_place_and_back() {
    use roblox_editor_engine::play_teleport::{self, Arrival, Request};
    use roblox_editor_player::play_teleport::Teleport;
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let place = |id: u64, name: &str| {
        let mut doc = roblox_editor_core::doc::Document::new_place();
        doc.cloud = Some(origin(id, 9));
        let ws = doc.workspace().unwrap();
        doc.dom.insert(ws, rbx_dom_weak::InstanceBuilder::new("Part").with_name(name).with_property("Anchored", true));
        let root = doc.dom.root_ref();
        let first = doc.find_child(root, "ReplicatedFirst").unwrap();
        doc.dom.insert(first, rbx_dom_weak::InstanceBuilder::new("LocalScript").with_property("Source", r#"
            _G.arrivals = {}
            game:GetService("TeleportService").LocalPlayerArrivedFromTeleport:Connect(function(gui, data)
                table.insert(_G.arrivals, data)
            end)
        "#));
        doc
    };
    let mut game = Game::new(None);
    game.doc = place(5, "Hub");
    let edit_id = game.doc.id;
    game.start_play_joined();
    let ctx = egui::Context::default();
    let there = Request {
        place_id: 6,
        universe_id: 9,
        source_place_id: 5,
        source_universe_id: 9,
        data_json: Some(r#"{"coins":3}"#.into()),
        reserved: true,
        user_ids: vec![1],
    };
    game.teleport_to = Some(Teleport { doc: place(6, "Arena"), place_id: 6, universe_id: 9, arrival: Arrival::of(&there) });
    game.stop_play(&mut ());
    game.start_play_joined();
    let frames = |game: &mut Game| {
        for _ in 0..30 {
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
        }
    };
    frames(&mut game);
    assert_eq!(game.run_luau(Side::Server, r#"
        assert(game.PlaceId == 6 and game.GameId == 9 and workspace:FindFirstChild("Arena") and not workspace:FindFirstChild("Hub"))
        local j = game.Players:GetPlayers()[1]:GetJoinData()
        assert(j.SourcePlaceId == 5 and j.TeleportData.coins == 3 and #j.Members == 1)
    "#), None);
    assert_eq!(game.run_luau(Side::Client, r#"
        assert(game.PlaceId == 6 and workspace:FindFirstChild("Arena"))
        assert(#_G.arrivals == 1 and _G.arrivals[1].coins == 3, #_G.arrivals)
    "#), None);
    // Back to the open place, as TeleportAsync asks for it there.
    assert!(play_teleport::request(Request {
        place_id: 5,
        source_place_id: 6,
        data_json: Some(r#"{"coins":8}"#.into()),
        reserved: false,
        ..there
    }));
    let t = Instant::now();
    while !game.poll_teleport() {
        assert!(t.elapsed() < Duration::from_secs(60), "{:?}", game.log.iter().map(|l| &l.text).collect::<Vec<_>>());
        game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
    }
    game.stop_play(&mut ());
    game.start_play_joined();
    frames(&mut game);
    assert_eq!(game.run_luau(Side::Server, r#"
        assert(game.PlaceId == 5 and workspace:FindFirstChild("Hub") and not workspace:FindFirstChild("Arena"))
        local j = game.Players:GetPlayers()[1]:GetJoinData()
        assert(j.SourcePlaceId == 6 and j.TeleportData.coins == 8 and j.Members == nil)
    "#), None);
    assert_eq!(game.run_luau(Side::Client, "assert(#_G.arrivals == 1 and _G.arrivals[1].coins == 8)"), None);
    game.stop_play(&mut ());
    assert_eq!(game.doc.id, edit_id);
}
