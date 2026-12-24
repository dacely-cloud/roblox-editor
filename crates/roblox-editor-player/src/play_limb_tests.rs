//! Which limbs and held parts are a character's in every frame of Play, on
//! the server and on each client.

use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::Document;
use roblox_editor_core::math::Xform;
use roblox_editor_engine::rig::Rig;
use roblox_editor_engine::runtime::Side;

use crate::game::Game;

fn play(clients: usize) -> Game {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_multi_joined(clients);
    game
}

fn tick(game: &mut Game) {
    game.play_tick(&egui::Context::default(), 1.0 / 60.0, &mut (), true, false);
}

#[track_caller]
fn on_server(game: &mut Game, code: &str) {
    assert_eq!(game.run_luau(Side::Server, code), None);
}

/// Runs `look` on the server's DataModel and on every client's.
fn everywhere(game: &Game, mut look: impl FnMut(&str, &Document)) {
    let s = game.play.as_ref().unwrap();
    look("server", if s.showing == Side::Server { &game.doc } else { s.other_doc.as_ref().unwrap() });
    for i in 0..s.client_count {
        if let Some(d) = s.client_doc(i, &game.doc) {
            look(&format!("client {}", i + 1), d);
        }
    }
}

fn child(d: &Document, of: Ref, name: &str) -> Option<Ref> {
    d.find_named(of, name)
}

/// The names of what hangs loose in the living characters named `Player…`,
/// and how many whole ones (15 parts and a root) there are.
fn loose(d: &Document) -> (Vec<String>, usize) {
    let ws = d.workspace().unwrap();
    let (mut out, mut whole) = (Vec::new(), 0);
    for model in d.dom.get_by_ref(ws).unwrap().children().iter().copied() {
        let name = &d.dom.get_by_ref(model).unwrap().name;
        let Some(humanoid) = child(d, model, "Humanoid").filter(|_| name.starts_with("Player")) else { continue };
        if matches!(d.prop(humanoid, "Health"), Some(Variant::Float32(h)) if h <= 0.0) {
            continue;
        }
        let rig = Rig::read(d, model);
        whole += usize::from(rig.joints.len() >= 15);
        out.extend(rig.loose.iter().map(|&p| format!("{name}.{}", d.dom.get_by_ref(p).unwrap().name)));
    }
    (out, whole)
}

/// A character comes with its joints: whoever joins, and however often it
/// spawns, none of its limbs is loose in any frame, on any side.
#[test]
fn a_character_that_arrives_or_respawns_has_no_loose_limb() {
    let mut game = play(1);
    let mut check = |game: &mut Game, frames: usize, characters: usize, when: &str| {
        for frame in 0..frames {
            tick(game);
            everywhere(game, |side, d| {
                let (loose, whole) = loose(d);
                assert!(loose.is_empty(), "{when}, frame {frame}, {side}: {loose:?}");
                if frame + 1 == frames {
                    assert_eq!(whole, characters, "{when}, {side}");
                }
            });
        }
    };
    check(&mut game, 30, 1, "one player");
    game.add_play_client(&mut ()).expect("a second player");
    check(&mut game, 60, 2, "a second player joins");
    on_server(&mut game, "game.Players.Player1:LoadCharacter()");
    check(&mut game, 40, 2, "loaded again");
    on_server(&mut game, "game.Players.RespawnTime = 0.5 game.Players.Player2.Character.Humanoid.Health = 0");
    check(&mut game, 90, 2, "respawned");
    game.stop_play(&mut ());
}

/// A Tool's second part, welded to its Handle, goes with the hand of a
/// character that walks, on the server and on both clients.
#[test]
fn an_equipped_tool_keeps_its_second_part() {
    let mut game = play(2);
    for _ in 0..12 {
        tick(&mut game);
    }
    on_server(
        &mut game,
        r#"
        local player = game.Players.Player1
        local tool = Instance.new("Tool") tool.Name = "Sword"
        local handle = Instance.new("Part") handle.Name = "Handle" handle.Size = Vector3.new(.4, .4, 1) handle.Parent = tool
        local blade = Instance.new("Part") blade.Name = "Blade" blade.Size = Vector3.new(.3, .3, 3) blade.CanCollide = false blade.Parent = tool
        local weld = Instance.new("Weld") weld.Part0 = handle weld.Part1 = blade weld.C0 = CFrame.new(0, 0, -2) weld.Parent = blade
        tool.Parent = player.Backpack
        player.Character.Humanoid:EquipTool(tool)
        player.Character.Humanoid:MoveTo(player.Character:GetPivot() * Vector3.new(0, 0, -30))
        "#,
    );
    for _ in 0..5 {
        tick(&mut game);
    }
    let at = |d: &Document, r: Ref| match d.prop(r, "CFrame") {
        Some(Variant::CFrame(c)) => Xform::from_cframe(&c),
        other => panic!("CFrame: {other:?}"),
    };
    let mut from: Vec<glam::Vec3> = Vec::new();
    let mut to: Vec<glam::Vec3> = Vec::new();
    for frame in 0..60 {
        tick(&mut game);
        to.clear();
        everywhere(&game, |side, d| {
            let model = child(d, d.workspace().unwrap(), "Player1").unwrap_or_else(|| panic!("frame {frame}, {side}: no Player1"));
            let tool = child(d, model, "Sword").unwrap_or_else(|| panic!("{side} has no Sword"));
            let [handle, blade] = ["Handle", "Blade"].map(|n| at(d, child(d, tool, n).unwrap()));
            let hand = at(d, child(d, model, "RightHand").unwrap());
            let off = (blade.pos - handle.apply(glam::Vec3::new(0.0, 0.0, -2.0))).length();
            assert!(off < 1e-2, "frame {frame}, {side}: the blade is {off} from its place");
            let away = (handle.pos - hand.pos).length();
            assert!(away < 1.0, "frame {frame}, {side}: the handle is {away} from the hand");
            to.push(hand.pos);
        });
        if from.is_empty() {
            from.clone_from(&to);
        }
    }
    for (a, b) in from.iter().zip(&to) {
        assert!((*a - *b).length() > 5.0, "it did not walk: {a} to {b}");
    }
    game.stop_play(&mut ());
}
