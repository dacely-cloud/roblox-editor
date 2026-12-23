//! A large streaming place with several players at once: what each of them
//! has, and what a frame costs.

use rbx_dom_weak::types::{CFrame, Matrix3, Variant, Vector3};
use rbx_dom_weak::{ustr, InstanceBuilder};
use roblox_editor_core::doc::Document;
use roblox_editor_engine::runtime::Side;

use crate::game::Game;

const TARGET: i32 = 256;

/// `side`² anchored parts 48 studs apart around the origin; every tenth is one
/// of an atomic pair with a partner 600 studs up, and one Persistent model
/// stands in the far corner.
fn place(side: i32, mode: &str) -> Game {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let ws = game.doc.workspace().unwrap();
    let set = |game: &mut Game, name: &str, v: Variant| {
        game.doc.dom.get_by_ref_mut(ws).unwrap().properties.insert(ustr(name), v);
    };
    let e = |v| Variant::Enum(rbx_dom_weak::types::Enum::from_u32(v));
    set(&mut game, "StreamingEnabled", Variant::Bool(true));
    set(&mut game, "StreamingMinRadius", Variant::Int32(64));
    set(&mut game, "StreamingTargetRadius", Variant::Int32(TARGET));
    set(&mut game, "StreamOutBehavior", e(2));
    set(&mut game, "PredictiveStreamingMode", e(u32::from(mode == "all")));
    let part = |name: String, x: f32, y: f32, z: f32| {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("Anchored", true)
            .with_property("Size", Vector3::new(40.0, 2.0, 40.0))
            .with_property("CFrame", CFrame::new(Vector3::new(x, y, z), Matrix3::identity()))
    };
    let model = |name: String, mode: u32| {
        InstanceBuilder::new("Model").with_name(name).with_property("ModelStreamingMode", rbx_dom_weak::types::Enum::from_u32(mode))
    };
    let field = game.doc.dom.insert(ws, InstanceBuilder::new("Folder").with_name("Field"));
    for i in 0..side * side {
        let (x, z) = ((i % side - side / 2) as f32 * 48.0, (i / side - side / 2) as f32 * 48.0);
        if i % 10 == 0 {
            let pair = game.doc.dom.insert(field, model(format!("Pair{i}"), 1));
            game.doc.dom.insert(pair, part("Low".into(), x, 0.0, z));
            game.doc.dom.insert(pair, part("High".into(), x, 600.0, z));
        } else {
            game.doc.dom.insert(field, part(format!("P{i}"), x, 0.0, z));
        }
    }
    let far = side as f32 * 24.0;
    let always = game.doc.dom.insert(ws, model("Always".into(), 2));
    game.doc.dom.insert(always, part("Base".into(), far, 0.0, far));
    game
}

fn tick(game: &mut Game, n: usize) -> Vec<[f64; 2]> {
    let ran = || {
        let s = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
        s.split(' ').next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) / 1e6
    };
    let step = || roblox_editor_core::bench::section_total("rep_stream_update").0;
    let ctx = egui::Context::default();
    (0..n)
        .map(|_| {
            let from = [ran(), step()];
            game.play_tick(&ctx, 1.0 / 60.0, &mut (), true, false);
            [ran() - from[0], step() - from[1]]
        })
        .collect()
}

fn server(game: &mut Game, code: &str) {
    assert_eq!(game.run_luau(Side::Server, code), None);
}

/// Every pair whole, the persistent model there, and every part of the
/// target cube around `x`: → how many parts there are.
fn check(game: &Game, side: i32, idx: usize, x: f32) -> usize {
    let want = (0..side * side)
        .filter(|i| i % 10 != 0)
        .map(|i| (((i % side - side / 2) * 48) as f32, ((i / side - side / 2) * 48) as f32))
        .filter(|&(px, pz)| (px - x).abs() <= 192.0 && pz.abs() <= 192.0)
        .count();
    let s = game.play.as_ref().unwrap();
    let d: &Document = s.client_doc(idx, &game.doc).unwrap();
    let ws = d.workspace().unwrap();
    let field = d.find_named(ws, "Field").unwrap();
    let base = d.find_named(ws, "Always").and_then(|m| d.find_named(m, "Base"));
    assert!(base.is_some(), "client {idx}: a persistent model everywhere");
    let (mut count, mut near) = (0, 0);
    for &c in d.dom.get_by_ref(field).unwrap().children() {
        let i = d.dom.get_by_ref(c).unwrap();
        if i.class == "Model" {
            assert_eq!(i.children().len(), 2, "client {idx}: {} is whole", i.name);
            count += 2;
        } else if let Some(Variant::CFrame(cf)) = d.prop(c, "CFrame") {
            count += 1;
            near += usize::from((cf.position.x - x).abs() <= 192.0 && cf.position.z.abs() <= 192.0);
        }
    }
    assert_eq!(near, want, "client {idx}: everything near {x}");
    count
}

/// Four players: one looks through its camera, one has a second focus, one is
/// moved about, one asks for a place ahead of time.
fn scenario(side: i32, mode: &str, rounds: i32) -> (Vec<[f64; 2]>, [usize; 4]) {
    let mut game = place(side, mode);
    game.start_play_multi_joined(4);
    tick(&mut game, 90);
    server(&mut game, r#"
        local ps = game.Players:GetPlayers()
        table.sort(ps, function(a, b) return a.UserId > b.UserId end)
        _G.ps = ps
        for _, p in ps do
            p.Character.HumanoidRootPart.Anchored = true
            p.Character:PivotTo(CFrame.new(0, 5, 0))
        end
        local focus = workspace.Always.Base
        ps[2]:AddReplicationFocus(focus)
        task.spawn(function() ps[4]:RequestStreamAroundAsync(Vector3.new(-600, 0, 0)) end)
    "#);
    if mode == "all" {
        server(&mut game, "_G.ps[1].FrustumStreaming = Enum.FrustumStreamingMode.Enabled");
    }
    tick(&mut game, 240);
    let mut costs = Vec::new();
    for step in 0..rounds {
        // The third goes round; the others stand.
        let x = if step % 2 == 0 { 600 } else { -600 };
        server(&mut game, &format!("_G.ps[3].Character:PivotTo(CFrame.new({x}, 5, 0))"));
        costs.extend(tick(&mut game, 30));
    }
    server(&mut game, "_G.ps[3].Character:PivotTo(CFrame.new(600, 5, 0))");
    costs.extend(tick(&mut game, 120));
    let counts = [check(&game, side, 0, 0.0), check(&game, side, 1, 0.0), check(&game, side, 2, 600.0), check(&game, side, 3, 0.0)];
    (costs, counts)
}

#[test]
fn several_players_stream_a_large_place_each_by_their_own_view() {
    let (_, plain) = scenario(36, "none", 2);
    let (_, all) = scenario(36, "all", 2);
    assert!(all[0] > plain[0] * 3 / 2, "the camera's view on top: {all:?} over {plain:?}");
    assert_eq!(all[1], plain[1], "nobody else's");
    assert!(plain[1] > plain[3], "a second focus: {plain:?}");
}

/// CPU milliseconds of this thread for a whole frame (one server, four
/// clients) and for the streaming step in it. `ROBLOX_EDITOR_BENCH_INSTR=1 cargo
/// test ... -- --ignored streaming_costs --nocapture` counts the step in
/// millions of instructions.
#[test]
#[ignore = "a measurement"]
fn streaming_costs() {
    for mode in ["none", "all", "none", "all"] {
        let (costs, counts) = scenario(200, mode, 10);
        let line = |name: &str, mut v: Vec<f64>| {
            v.sort_by(f64::total_cmp);
            let at = |q: f64| v[((v.len() as f64 * q) as usize).min(v.len() - 1)];
            format!("{name} p50 {:.2} p99 {:.2} max {:.2}", at(0.5), at(0.99), at(1.0))
        };
        let frame = line("frame", costs.iter().map(|c| c[0]).collect());
        let step = line("streaming step", costs.iter().map(|c| c[1]).collect());
        eprintln!("costs {mode}: {} frames; {frame}; {step}; parts per client {counts:?}", costs.len());
    }
}
