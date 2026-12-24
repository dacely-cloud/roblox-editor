//! What one player sees of another over a slow, uneven line: a host and two
//! guests, each with its own game, over the QUIC link.
use super::super::*;
use super::Change;
use crate::play::Side;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// A line that holds every message back for some ticks, never the same number
/// twice in a row, and keeps their order.
struct Line {
    ends: (Link, Link),
    held: [VecDeque<(usize, Vec<u8>)>; 2],
}

impl Line {
    fn pump(&mut self, tick: usize) {
        let late = 3 + [0, 2, 1, 0, 1][tick % 5];
        for (from, to, held) in [(&self.ends.0, &self.ends.1, 0), (&self.ends.1, &self.ends.0, 1)] {
            while let Some(bytes) = from.recv().unwrap() {
                self.held[held].push_back((tick + late, bytes));
            }
            while self.held[held].front().is_some_and(|(at, _)| *at <= tick) {
                to.send(self.held[held].pop_front().unwrap().1, false).unwrap();
            }
        }
    }
}

struct Three {
    host: Network,
    server: Game,
    guests: Vec<(Guest, Game, Line)>,
    ctx: egui::Context,
    tick: usize,
}

const DT: f32 = 1.0 / 60.0;

impl Three {
    /// The first guest is the one that moves, the second one looks.
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("rustudio-shown-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("invite");
        let host = Network::host("127.0.0.1:0".parse().unwrap(), &file).unwrap();
        let invite = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let addr = host.addr().unwrap();
        let game = || {
            let mut game = Game::new(None);
            game.fixed_dt = Some(DT);
            game
        };
        let mut three = Self { host, server: game(), guests: Vec::new(), ctx: egui::Context::default(), tick: 0 };
        three.server.start_play_multi(0, &mut (), false, None);
        let scene = "for _, x in workspace:GetDescendants() do if x:IsA('SpawnLocation') or x.Name == 'Baseplate' then x:Destroy() end end
            local p = Instance.new('Part') p.Size, p.Position, p.Anchored, p.Parent = Vector3.new(800, 1, 800), Vector3.new(0, -0.5, 0), true, workspace";
        assert_eq!(three.server.run_luau(Side::Server, scene), None);
        for _ in 0..2 {
            let wire = Link::connect(addr, invite.trim()).unwrap();
            let (near, end) = Link::pair();
            three.guests.push((Guest::new(end), game(), Line { ends: (wire, near), held: Default::default() }));
        }
        let ready = "local all = game.Players:GetPlayers() assert(#all == 2) for _, p in all do assert(p.Character and p.Character:FindFirstChild('HumanoidRootPart') and p.Character:FindFirstChildOfClass('Humanoid')) end";
        let deadline = Instant::now() + Duration::from_secs(60);
        while (0..2).any(|i| three.guests[i].1.play.is_none() || three.guests[i].1.run_luau(Side::Client, ready).is_some()) {
            assert!(Instant::now() < deadline, "both players in both games");
            three.run(1);
        }
        three.run(60);
        three.on(
            1,
            "_G.rows = {} local me = game.Players.LocalPlayer
             game:GetService('RunService').PreRender:Connect(function()
                 for _, p in game.Players:GetPlayers() do if p ~= me then table.insert(_G.rows, p.Character.HumanoidRootPart.Position) end end
             end)",
        );
        three
    }

    fn run(&mut self, ticks: usize) {
        for _ in 0..ticks {
            self.tick += 1;
            self.host.tick(&mut self.server, &mut (), &self.ctx, DT, false).unwrap();
            for (guest, game, line) in &mut self.guests {
                line.pump(self.tick);
                guest.tick(game, &mut (), &PlayKeyboard::unfocused(), DT).unwrap();
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[track_caller]
    fn on(&mut self, guest: usize, code: &str) {
        let code = format!("local ch = game.Players.LocalPlayer.Character local root, hum = ch.HumanoidRootPart, ch:FindFirstChildOfClass('Humanoid') {code}");
        assert_eq!(self.guests[guest].1.run_luau(Side::Client, &code), None);
    }
}

#[test]
fn another_player_walks_evenly_over_an_uneven_line() {
    let mut p = Three::new();
    p.on(0, "root.CFrame = CFrame.new(0, 3.2, 100)");
    p.run(60);
    p.on(1, "table.clear(_G.rows)");
    p.on(0, "hum:MoveTo(root.Position + Vector3.new(0, 0, -60))");
    p.run(150);
    p.on(
        1,
        "local rows, most, still, first = _G.rows, 0, 0, nil
         for i = 2, #rows do
             local d = (rows[i] - rows[i - 1]).Magnitude
             most = math.max(most, d)
             if rows[i].Z < 98 then first = first or i if d < 0.05 then still += 1 end end
         end
         assert(first and rows[#rows].Z < 80, 'walked to ' .. rows[#rows].Z)
         assert(most < 16 / 60 + 0.08, 'the largest step is ' .. most)
         assert(still == 0, 'stood still in ' .. still .. ' pictures')",
    );
}

#[test]
fn another_player_moved_elsewhere_is_there_at_once() {
    let mut p = Three::new();
    // (They come in from 100 studs up.)
    p.run(120);
    for (who, code) in [
        (0, "root.CFrame = CFrame.new(200, 3.2, 0)"),
        (2, "for i, pl in game.Players:GetPlayers() do pl.Character:PivotTo(CFrame.new(-200, 3.2, 20 * i)) end"),
    ] {
        p.on(1, "table.clear(_G.rows)");
        if who == 0 {
            p.on(0, code);
        } else {
            assert_eq!(p.server.run_luau(Side::Server, code), None);
        }
        p.run(60);
        p.on(
            1,
            "local rows, jumps = _G.rows, 0
             for i = 2, #rows do if (rows[i] - rows[i - 1]).Magnitude > 1 then jumps += 1 end end
             assert(math.abs(rows[#rows].X) > 190, 'is at ' .. tostring(rows[#rows]))
             local said = {}
             for i = 2, #rows do local d = (rows[i] - rows[i - 1]).Magnitude if d > 1 then table.insert(said, i .. ': ' .. d) end end
             assert(jumps == 1, 'got there in ' .. jumps .. ' steps ' .. table.concat(said, ', '))",
        );
    }
}

/// A crate with a lid slides on the host, and the looking guest shows it on
/// its way.
fn sliding() -> Three {
    let mut p = Three::new();
    let make = "local function part(name, x) local b = Instance.new('Part') b.Name, b.Size, b.Position = name, Vector3.new(4, 4, 4), Vector3.new(x, 2, 60)
             b.CustomPhysicalProperties = PhysicalProperties.new(1, 0, 0) b.Parent = workspace return b end
         local crate, lid, post = part('Crate', 0), part('Lid', 4), part('Post', 60) post.Anchored = true
         crate:SetNetworkOwner(nil)
         local w = Instance.new('WeldConstraint') w.Name, w.Part0, w.Part1, w.Parent = 'Hinge', crate, lid, crate
         crate:SetNetworkOwner(nil)
         crate.AssemblyLinearVelocity = Vector3.new(40, 0, 0)";
    assert_eq!(p.server.run_luau(Side::Server, make), None);
    p.run(30);
    p
}

/// Runs `code` on the host while the crate slides there, and compares a second
/// later where the host and the looking guest have its parts.
#[track_caller]
fn left_behind(code: &str) {
    let mut p = sliding();
    let code = format!("local crate, lid, post = workspace.Crate, workspace.Lid, workspace.Post assert(crate.Position.X > 8, 'slides') {code}");
    assert_eq!(p.server.run_luau(Side::Server, &code), None);
    p.run(60);
    for name in ["Crate", "Lid"] {
        let place = |game: &Game| {
            let doc = &game.doc;
            let id = doc.dom.descendants().find(|i| i.name == name).unwrap().referent();
            roblox_editor_render::scene::xform_of(doc, id).unwrap().pos
        };
        let (host, seen) = (place(&p.server), place(&p.guests[1].1));
        assert!((host - seen).length() < 0.01, "{name} is at {host} and seen at {seen}");
    }
}

/// What is shown on the way to its newest place gets there also when its
/// assembly ends on the way: the host tells a body at rest nothing more.
#[test]
fn a_sliding_body_that_is_made_fast_is_seen_where_it_stopped() {
    left_behind("local w = Instance.new('WeldConstraint') w.Part0, w.Part1, w.Parent = post, crate, post");
}

#[test]
fn a_part_that_comes_off_and_stops_is_seen_where_it_stopped() {
    left_behind("crate.Hinge:Destroy() lid.Anchored = true crate.Anchored = true");
}

#[test]
fn a_sliding_body_that_is_anchored_is_seen_where_it_stopped() {
    left_behind("crate.Anchored = true");
}

/// What the guest shows of the crate after `change`, which gets the guest's
/// receiver, the crate and the newest place that the guest knows.
#[track_caller]
fn shown_after(change: impl FnOnce(&mut super::Shown, &PlaySession, &Document, Ref, Xform) -> Xform) {
    let mut p = sliding();
    let (guest, game, _) = &mut p.guests[1];
    let s = game.play.as_ref().unwrap();
    // (Between two pictures the game holds the player's own document.)
    let mirror = s.other_doc.as_ref().unwrap();
    let id = mirror.dom.descendants().find(|i| i.name == "Crate").unwrap().referent();
    let crate_ = &guest.shown.assemblies[&super::assembly_root(mirror, id)];
    assert!((crate_.newest.pos - crate_.at.pos).length() > 0.5, "is on its way");
    let (root, newest) = (crate_.root, crate_.newest);
    let wanted = change(&mut guest.shown, s, mirror, root, newest);
    let moves = guest.shown.show(s, mirror);
    let at = moves.iter().find_map(|c| match c {
        Change::Moved(r, cf) if *r == root => Some(Xform::from_cframe(cf).pos),
        _ => None,
    });
    assert!(at.is_some_and(|at| (at - wanted.pos).length() < 1e-3), "{at:?}, not {}", wanted.pos);
}

/// A grant has no place in it: the guest starts from where its copy is.
#[test]
fn a_body_that_the_guest_gets_starts_at_its_newest_place() {
    shown_after(|shown, _, mirror, root, newest| {
        shown.hand_over(mirror, std::iter::once(root));
        newest
    });
}

/// After a resync no older place is written over the one it brought.
#[test]
fn a_refreshed_body_is_where_the_refresh_has_it() {
    shown_after(|shown, s, mirror, root, newest| {
        let place = Xform { pos: newest.pos + Vec3::Z * 9.0, ..newest };
        let props = vec![("CFrame".to_string(), Variant::CFrame(place.to_cframe()))];
        let mut update = super::super::wire::bare_update(vec![Change::Refresh(root, "Crate".into(), props)], None);
        shown.arrived(s, mirror, &mut update, &Default::default());
        assert_eq!(update.changes.len(), 1);
        place
    });
}

fn body() -> super::Assembly {
    let at = Xform { pos: Vec3::ZERO, rot: glam::Mat3::IDENTITY };
    super::Assembly { root: Ref::none(), repl: Default::default(), newest: at, parts: Default::default(), at, owned: true, posed: false }
}

/// A player's clock is what that player says it is: whatever it says, its
/// picture finds back within a second of honest samples, and nothing piles up.
#[test]
fn a_wrong_clock_spoils_only_a_moment_of_its_own_picture() {
    let dt = f64::from(DT);
    for wrong in [0.0, -5.0, 0.9, -0.9, 1e12, -1e300, f64::MAX] {
        let mut a = body();
        let mut x = 0.0;
        for i in 0..240 {
            let now = 100.0 + f64::from(i) * dt;
            x += 16.0 * DT;
            let t = if (60..90).contains(&i) { now + wrong } else { now };
            let place = Xform { pos: Vec3::X * x, rot: glam::Mat3::IDENTITY };
            a.sample(now, Some([t - dt, t]), [0.0; 2], place, Vec3::X * 16.0, Vec3::ZERO);
            let shown = a.repl.shown(now).unwrap();
            assert!(shown.pos.is_finite() && shown.pos.x > -1.0 && shown.pos.x < x + 1.0, "clock {wrong}: {} of {x}", shown.pos.x);
            a.at = shown;
            if i > 150 {
                assert!(x - shown.pos.x < 2.0, "clock {wrong}, tick {i}: {} behind", x - shown.pos.x);
            }
        }
        assert!(a.repl.held() <= 10);
    }
}

/// `cargo test … -- --ignored --nocapture`: what a picture costs with 20 others
/// of 16 parts, walking and at rest.
#[test]
#[ignore = "a measurement"]
fn cost_of_twenty_players() {
    let dt = f64::from(DT);
    let mut all: Vec<_> = (0..20).map(|_| body()).collect();
    let parts: Vec<(Ref, Xform)> = (0..15).map(|_| (Ref::new(), body().at)).collect();
    for a in &mut all {
        a.parts.extend(parts.iter().copied());
    }
    let mut spent = Vec::new();
    for i in 0..2000 {
        let now = 100.0 + f64::from(i) * dt;
        let place = Xform { pos: Vec3::X * i as f32 * 16.0 * DT, rot: glam::Mat3::IDENTITY };
        let from = Instant::now();
        let mut out = Vec::new();
        for a in &mut all {
            a.sample(now, Some([now - dt, now]), [0.0; 2], place, Vec3::X * 16.0, Vec3::ZERO);
            a.at = a.repl.shown(now).unwrap();
            a.write(&mut out);
        }
        spent.push(from.elapsed().as_secs_f64() * 1e6);
        assert_eq!(std::hint::black_box(out).len(), 20 * 16);
    }
    spent.sort_by(f64::total_cmp);
    println!("20 players: {:.1} us a picture at the median, {:.1} at the 99th percentile", spent[1000], spent[1980]);
}
