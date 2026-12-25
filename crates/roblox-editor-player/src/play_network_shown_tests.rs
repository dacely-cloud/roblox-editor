//! What one player sees of another over a slow, uneven line: a host and two
//! guests, each with its own game, over the QUIC link.
use super::super::*;
use super::Change;
use crate::play::Side;
use rbx_dom_weak::types::{CFrame, Matrix3, UniqueId, Vector3};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// A line that holds every message back for some ticks, never the same number
/// twice in a row, and keeps their order.
struct Line {
    ends: (Link, Link),
    held: [VecDeque<(usize, Vec<u8>)>; 2],
    /// What a cheater's frames say besides (`Frame::lie`). And how many went
    /// out so.
    lies: (Vec<(Ref, Option<f32>, f32)>, usize),
}

impl Line {
    fn pump(&mut self, tick: usize) {
        let late = 3 + [0, 2, 1, 0, 1][tick % 5];
        for (from, to, held) in [(&self.ends.0, &self.ends.1, 0), (&self.ends.1, &self.ends.0, 1)] {
            while let Some(mut bytes) = from.recv().unwrap() {
                if held == 1 && !self.lies.0.is_empty() {
                    if let Ok(ToHost::Character(mut frame)) = decode(&bytes) {
                        frame.lie(&self.lies.0);
                        self.lies.1 += 1;
                        bytes = encode(&ToHost::Character(frame)).unwrap();
                    }
                }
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
    invite: String,
}

const DT: f32 = 1.0 / 60.0;

impl Three {
    /// The first guest is the one that moves, the second one looks.
    fn new() -> Self {
        Self::in_place(|_| {})
    }

    /// A game of its own that comes in over the line.
    fn join(&mut self) {
        let wire = Link::connect(self.host.addr().unwrap(), self.invite.trim()).unwrap();
        let (near, end) = Link::pair();
        let mut game = Game::new(None);
        game.fixed_dt = Some(DT);
        self.guests.push((Guest::new(end), game, Line { ends: (wire, near), held: Default::default(), lies: Default::default() }));
    }

    /// Runs until `code` passes in guest `i`'s game.
    #[track_caller]
    fn until(&mut self, i: usize, code: &str) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.guests[i].1.play.is_none() || self.guests[i].1.run_luau(Side::Client, code).is_some() {
            assert!(Instant::now() < deadline, "guest {i}: {code}");
            self.run(1);
        }
    }

    fn in_place(fill: impl FnOnce(&mut Document)) -> Self {
        let dir = std::env::temp_dir().join(format!("rustudio-shown-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("invite");
        let host = Network::host("127.0.0.1:0".parse().unwrap(), &file).unwrap();
        let invite = std::fs::read_to_string(&file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let mut server = Game::new(None);
        server.fixed_dt = Some(DT);
        fill(&mut server.doc);
        let mut three = Self { host, server, guests: Vec::new(), ctx: egui::Context::default(), tick: 0, invite };
        three.server.start_play_multi(0, &mut (), false, None);
        let scene = "for _, x in workspace:GetDescendants() do if x:IsA('SpawnLocation') or x.Name == 'Baseplate' then x:Destroy() end end
            local p = Instance.new('Part') p.Size, p.Position, p.Anchored, p.Parent = Vector3.new(800, 1, 800), Vector3.new(0, -0.5, 0), true, workspace";
        assert_eq!(three.server.run_luau(Side::Server, scene), None);
        three.join();
        three.join();
        let ready = "local all = game.Players:GetPlayers() assert(#all == 2) for _, p in all do assert(p.Character and p.Character:FindFirstChild('HumanoidRootPart') and p.Character:FindFirstChildOfClass('Humanoid')) end";
        three.until(0, ready);
        three.until(1, ready);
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

/// Where a body was made fast says nothing about it once it is let go.
#[test]
fn a_body_that_is_let_go_again_is_seen_moving_soon() {
    let mut p = sliding();
    assert_eq!(p.server.run_luau(Side::Server, "workspace.Crate.Anchored = true"), None);
    p.run(60);
    p.on(1, "_G.at = workspace.Crate.Position.X");
    let push = "workspace.Crate.Anchored = false workspace.Crate.AssemblyLinearVelocity = Vector3.new(40, 0, 0)";
    assert_eq!(p.server.run_luau(Side::Server, push), None);
    p.run(30);
    p.on(1, "local went = workspace.Crate.Position.X - _G.at assert(went > 8, 'went ' .. went)");
}

/// A part of the guest's own scripts stays where they anchored it.
#[test]
fn a_part_that_the_guest_made_and_anchored_stays() {
    let mut p = sliding();
    p.on(
        1,
        "local own = Instance.new('Part') own.Name, own.Position, own.Parent = 'Own', Vector3.new(0, 60, -60), workspace
         own.AssemblyLinearVelocity = Vector3.new(30, 0, 0)",
    );
    p.run(10);
    p.on(1, "workspace.Own.Anchored = true _G.own = workspace.Own.Position assert(_G.own.X > 1, 'flew')");
    p.run(60);
    p.on(1, "local off = (workspace.Own.Position - _G.own).Magnitude assert(off < 1e-3, 'off ' .. off)");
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

/// Of two players one hangs limp and the server pushes that one's hand, many
/// times in one step: the hand swings for both, and the other one stands still.
#[test]
fn a_limp_player_is_pushed_beside_one_who_stands() {
    let mut three = Three::new();
    let id = three.guests[0].1.run_luau(Side::Client, "error('=' .. game.Players.LocalPlayer.UserId, 0)").unwrap();
    let id = id.split_once('=').unwrap().1.trim();
    // (the server loosens the joints: to it a hand on a firm arm is one body with the rest)
    let loosen = "workspace.Gravity = 0 local n = 0 for _, p in game.Players:GetPlayers() do
            if p.UserId == ID then
                n += 1 p.Character:PivotTo(CFrame.new(0, 60, 0))
                for _, j in p.Character:GetDescendants() do
                    if j:IsA('AnimationConstraint') and j.Name ~= 'Root' and j.Name ~= 'Waist' then
                        j.IsKinematic = false j.MaxForce, j.MaxTorque = 0, 0
                    end
                end
            end
        end assert(n == 1, 'one player')".replace("ID", id);
    assert_eq!(three.server.run_luau(Side::Server, &loosen), None);
    three.run(20);
    three.on(0, "hum:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false) hum:ChangeState(Enum.HumanoidStateType.Ragdoll)");
    three.run(80);
    three.on(0, "assert(hum:GetState() == Enum.HumanoidStateType.Ragdoll, hum:GetState().Name)");
    // How fast the hand is seen to move beside the trunk, in studs a second.
    // (How far it gets is up to where the arm hangs: it soon meets the body.)
    let watch = "_G.most = 0
        local limp for _, p in game.Players:GetPlayers() do if p.UserId == ID then limp = p.Character end end
        local function hand() return limp.UpperTorso.CFrame:PointToObjectSpace(limp.RightHand.Position) end
        local last = hand()
        game:GetService('RunService').Heartbeat:Connect(function()
            local now = hand()
            _G.most, last = math.max(_G.most, (now - last).Magnitude * 60), now
        end)";
    let watch = watch.replace("ID", id);
    let swung = |three: &mut Three, i: usize| -> f32 {
        let told = three.guests[i].1.run_luau(Side::Client, "local most = _G.most _G.most = 0 error('=' .. most, 0)").unwrap();
        told.split_once('=').unwrap().1.trim().parse().unwrap()
    };
    three.on(0, &watch);
    three.on(1, &watch);
    three.on(1, "_G.stood = game.Players.LocalPlayer.Character.HumanoidRootPart.Position");
    three.run(40);
    let rest = [swung(&mut three, 0), swung(&mut three, 1)];
    let push = "for _, p in game.Players:GetPlayers() do
            if p.UserId == ID then
                -- (Away from the body, which it may lean on.)
                local away = p.Character.UpperTorso.CFrame.RightVector * 0.02
                for _ = 1, 400 do p.Character.RightHand:ApplyImpulse(away) end
            end
        end".replace("ID", id);
    assert_eq!(three.server.run_luau(Side::Server, &push), None);
    three.run(60);
    let pushed = [swung(&mut three, 0), swung(&mut three, 1)];
    println!("the hand at rest {rest:?}, pushed {pushed:?}");
    // (Seen over 25 runs: up to 6.5 at rest, from 10.4 when pushed.)
    for (rest, pushed) in rest.iter().zip(&pushed) {
        assert!(*rest < 8.0 && *pushed > 9.0, "at rest {rest}, pushed {pushed}");
    }
    three.on(1, "local me = game.Players.LocalPlayer.Character
        assert((me.HumanoidRootPart.Position - _G.stood).Magnitude < 0.1, 'moved')
        assert(me.Humanoid:GetState() == Enum.HumanoidStateType.Running, me.Humanoid:GetState().Name)");
}

/// Loosens the joints of `body` but for the trunk's.
const LOOSEN: &str = "local function loosen(body)
        for _, j in body:GetDescendants() do
            if j:IsA('AnimationConstraint') and j.Name ~= 'Root' and j.Name ~= 'Waist' then j.IsKinematic = false j.MaxForce, j.MaxTorque = 0, 0 end
        end
    end ";

/// The first guest's character lies limp.
const LIMP: &str = "local hum = game.Players.LocalPlayer.Character.Humanoid
    hum:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false) hum:ChangeState(Enum.HumanoidStateType.Ragdoll)";

/// The furthest that a hand or the head gets from the trunk of `body` in a
/// second, for the limp one, the one who looks on, and the server.
fn furthest(three: &mut Three, body: &str) -> [f32; 3] {
    let watch = "if _G.watch then _G.watch:Disconnect() end
        _G.far = 0 local c = workspace.BODY _G.watch = game:GetService('RunService').Heartbeat:Connect(function()
            for _, n in { 'RightHand', 'LeftHand', 'Head' } do _G.far = math.max(_G.far, (c.UpperTorso.Position - c[n].Position).Magnitude) end
        end)".replace("BODY", body);
    three.on(0, &watch);
    three.on(1, &watch);
    assert_eq!(three.server.run_luau(Side::Server, &watch), None);
    three.run(60);
    let tell = "error('=' .. _G.far, 0)";
    let told = [
        three.guests[0].1.run_luau(Side::Client, tell),
        three.guests[1].1.run_luau(Side::Client, tell),
        three.server.run_luau(Side::Server, tell),
    ];
    told.map(|t| t.unwrap().split_once('=').unwrap().1.trim().parse().unwrap())
}

/// A limp body falls fast in one piece for everybody: its limbs are where its
/// player has them, at the time the trunk is.
#[test]
fn a_limp_player_falls_in_one_piece() {
    let mut three = Three::new();
    let id = three.guests[0].1.run_luau(Side::Client, "error('=' .. game.Players.LocalPlayer.UserId, 0)").unwrap();
    let id = id.split_once('=').unwrap().1.trim();
    let drop = "local limp = game.Players:GetPlayerByUserId(ID).Character
        limp.Archivable = true local npc = limp:Clone() npc.Name = 'LimpNpc' limp.Name = 'LimpPlayer'
        for _, x in npc:GetDescendants() do if x:IsA('LuaSourceContainer') then x:Destroy() end end
        npc:PivotTo(CFrame.new(60, 2000, 0)) npc.Parent = workspace
        limp:PivotTo(CFrame.new(0, 2000, 0)) loosen(limp) loosen(npc)
        npc.HumanoidRootPart:SetNetworkOwner(nil)
        npc.Humanoid:SetStateEnabled(Enum.HumanoidStateType.GettingUp, false) npc.Humanoid:ChangeState(Enum.HumanoidStateType.Ragdoll)".replace("ID", id);
    assert_eq!(three.server.run_luau(Side::Server, &format!("{LOOSEN}{drop}")), None);
    three.run(20);
    three.on(0, LIMP);
    three.run(60);
    let (player, npc) = (furthest(&mut three, "LimpPlayer"), furthest(&mut three, "LimpNpc"));
    println!("limp player {player:?}, limp NPC {npc:?}");
    assert!(player.iter().chain(&npc).all(|far| *far < 3.0), "player {player:?}, NPC {npc:?}");
}

/// An arm that hangs loose on a body that is not limp goes with it.
#[test]
fn a_loose_arm_keeps_up_with_its_player() {
    let mut three = Three::new();
    let id = three.guests[0].1.run_luau(Side::Client, "error('=' .. game.Players.LocalPlayer.UserId, 0)").unwrap();
    let id = id.split_once('=').unwrap().1.trim();
    let drop = "local body = game.Players:GetPlayerByUserId(ID).Character body.Name = 'OneArm' body:PivotTo(CFrame.new(0, 2000, 0))
        for _, j in body:GetDescendants() do
            if j:IsA('AnimationConstraint') and j.Name == 'RightShoulder' then _G.let = true j.IsKinematic = false j.MaxForce, j.MaxTorque = 0, 0 end
        end assert(_G.let, 'a shoulder')".replace("ID", id);
    assert_eq!(three.server.run_luau(Side::Server, &drop), None);
    three.run(80);
    let far = furthest(&mut three, "OneArm");
    println!("one arm {far:?}");
    assert!(far.iter().all(|far| *far < 3.0), "{far:?}");
}

/// A body's part as the first guest names it on the line: in its replica,
/// where its character is, and not in the client's copy that is shown.
fn mirrored(three: &Three, body: &str, part: &str) -> Ref {
    let game = &three.guests[0].1;
    let play = game.play.as_ref().unwrap();
    let model = play.character.as_ref().unwrap().model;
    let doc = if game.doc.exists(model) { &game.doc } else { play.other_doc.as_ref().unwrap() };
    let named = |i: &&rbx_dom_weak::Instance| i.name == part && i.class == "MeshPart";
    let mut all = doc.dom.descendants().filter(named).filter(|i| doc.dom.get_by_ref(i.parent()).is_some_and(|p| p.name == body));
    let found = all.next().unwrap().referent();
    assert!(all.next().is_none(), "two of {body}.{part}");
    found
}

/// A player's word about its limbs counts where a server could have them:
/// not across the map, nor for joints that hold here, nor for another's body.
#[test]
fn a_lying_player_moves_no_limb_but_its_own_loose_ones() {
    let mut three = Three::new();
    let name = |three: &mut Three, i: usize| {
        let told = three.guests[i].1.run_luau(Side::Client, "error('=' .. game.Players.LocalPlayer.Name, 0)").unwrap();
        told.split_once('=').unwrap().1.trim().to_string()
    };
    let (liar, other) = (name(&mut three, 0), name(&mut three, 1));
    let loosen = format!("{LOOSEN} workspace.Gravity = 0 local c = workspace['{liar}'] c:PivotTo(CFrame.new(0, 60, 0))
        for _, j in c:GetDescendants() do if j:IsA('AnimationConstraint') and j.Name:find('Right') then j.IsKinematic = false j.MaxForce, j.MaxTorque = 0, 0 end end");
    assert_eq!(three.server.run_luau(Side::Server, &loosen), None);
    three.run(40);
    let lies = vec![(mirrored(&three, &liar, "RightHand"), Some(500.0), 0.0), (mirrored(&three, &liar, "LeftHand"), Some(6.0), 0.0), (mirrored(&three, &other, "RightHand"), Some(6.0), 0.0)];
    three.guests[0].2.lies.0 = lies;
    let watch = format!("_G.far = {{}} local a, b = workspace['{liar}'], workspace['{other}']
        local parts = {{ a.RightHand, a.LeftHand, b.RightHand }} local roots = {{ a.HumanoidRootPart, a.HumanoidRootPart, b.HumanoidRootPart }}
        game:GetService('RunService').Heartbeat:Connect(function()
            for i, p in parts do _G.far[i] = math.max(_G.far[i] or 0, (p.Position - roots[i].Position).Magnitude) end
        end)");
    assert_eq!(three.server.run_luau(Side::Server, &watch), None);
    three.on(0, "game.Players.LocalPlayer.Character.HumanoidRootPart:ApplyImpulse(Vector3.new(0, 5, 0))");
    three.run(40);
    assert!(three.guests[0].2.lies.1 > 10, "lies told: {}", three.guests[0].2.lies.1);
    let far = "for i, far in _G.far do assert(far < 4, i .. ': ' .. far) end assert(#_G.far == 3)";
    assert_eq!(three.server.run_luau(Side::Server, far), None);
}

/// How often the server held a limb's speed back since the last time, and how
/// many it was told.
fn slowed(three: &mut Three) -> [usize; 2] {
    let play = three.server.play.as_mut().unwrap();
    let parked = play.client_slots.iter_mut().flatten().filter_map(|slot| slot.character.as_mut());
    let all = play.character.as_mut().into_iter().chain(parked).filter_map(|c| c.remote.as_mut());
    all.map(|r| [std::mem::take(&mut r.limbs_slowed), std::mem::take(&mut r.limbs_told)]).fold([0, 0], |a, b| [a[0] + b[0], a[1] + b[1]])
}

/// A told speed is held to what the limb's places show.
#[test]
fn a_lying_player_gives_a_limb_no_endless_speed() {
    let mut three = Three::new();
    let name = three.guests[0].1.run_luau(Side::Client, "error('=' .. game.Players.LocalPlayer.Name, 0)").unwrap();
    let name = name.split_once('=').unwrap().1.trim().to_string();
    let loosen = format!("{LOOSEN} workspace.Gravity = 0 local c = workspace['{name}'] c:PivotTo(CFrame.new(0, 60, 0)) loosen(c)
        _G.fast = 0 game:GetService('RunService').Heartbeat:Connect(function()
            _G.fast = math.max(_G.fast, c.RightHand.AssemblyLinearVelocity.Magnitude)
        end)");
    assert_eq!(three.server.run_luau(Side::Server, &loosen), None);
    three.run(20);
    three.on(0, LIMP);
    three.run(40);
    let hand = mirrored(&three, &name, "RightHand");
    three.guests[0].2.lies.0 = vec![(hand, None, 1e6)];
    three.on(0, "game.Players.LocalPlayer.Character.HumanoidRootPart:ApplyImpulse(Vector3.new(0, 5, 0))");
    three.run(60);
    let [slowed, _] = slowed(&mut three);
    assert!(slowed > 10, "the lies arrive: {slowed}");
    let told = three.server.run_luau(Side::Server, "error('=' .. _G.fast, 0)").unwrap();
    println!("the liar's hand: {told}");
    assert_eq!(three.server.run_luau(Side::Server, "assert(_G.fast < 200, _G.fast)"), None);
}

/// Honest limbs keep their speed: in a long fall, in a blast, and thrown up
/// from standing still.
#[test]
fn no_honest_limb_is_held_back() {
    let mut three = Three::new();
    let id = three.guests[0].1.run_luau(Side::Client, "error('=' .. game.Players.LocalPlayer.UserId, 0)").unwrap();
    let id = id.split_once('=').unwrap().1.trim();
    let begin = "local c = game.Players:GetPlayerByUserId(ID).Character c.Name = 'Limp' loosen(c) c:PivotTo(CFrame.new(0, 3000, 0))".replace("ID", id);
    assert_eq!(three.server.run_luau(Side::Server, &format!("{LOOSEN}{begin}")), None);
    three.run(20);
    three.on(0, LIMP);
    let watch = "_G.most = 0 game:GetService('RunService').Heartbeat:Connect(function()
        _G.most = math.max(_G.most, workspace.Limp.RightHand.AssemblyLinearVelocity.Magnitude) end)";
    assert_eq!(three.server.run_luau(Side::Server, watch), None);
    let ways = [
        ("fall", "", 200),
        ("land", "local floor = Instance.new('Part') floor.Anchored = true floor.Size = Vector3.new(200, 4, 200)
            floor.Position = workspace.Limp.HumanoidRootPart.Position - Vector3.new(0, 150, 0) floor.Parent = workspace", 90),
        ("blast", "local e = Instance.new('Explosion') e.BlastRadius = 12 e.DestroyJointRadiusPercent = 0
            e.Position = workspace.Limp.HumanoidRootPart.Position - Vector3.new(0, 4, 0) e.Parent = workspace", 60),
        ("catapult", "for _, p in workspace.Limp:GetChildren() do if p:IsA('BasePart') then p:ApplyImpulse(Vector3.new(100, 400, 0) * p.Mass) end end", 60),
    ];
    let mut told = Vec::new();
    for (way, luau, ticks) in ways {
        assert_eq!(three.server.run_luau(Side::Server, &format!("_G.most = 0 {luau}")), None, "{way}");
        three.run(ticks);
        let fast = three.server.run_luau(Side::Server, "error('=' .. math.floor(_G.most), 0)").unwrap();
        told.push((way, fast.split_once('=').unwrap().1.trim().to_string(), slowed(&mut three)));
    }
    println!("honest limbs, their greatest speed and how often held back: {told:?}");
    assert!(told.iter().all(|(_, fast, [slowed, told])| *slowed == 0 && *told > 200 && fast.parse::<f32>().unwrap() > 60.0), "{told:?}");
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

/// Every player shows the same piece of a part's material: the two who were
/// there before it moved, and one who joins after. For the place's own parts,
/// one a script made and its clone, also where two of them stand in one
/// place. Each document can be rebuilt, as the web page does.
#[test]
fn a_player_who_joins_after_parts_moved_sees_the_same_ground() {
    const NAMES: [&str; 7] = ["Placed", "Made", "Cloned", "Named", "PlacedTwin", "MadeTwin", "CloneTwin"];
    let mut p = Three::in_place(|doc| {
        let ws = doc.workspace().unwrap();
        for (name, x) in [("Placed", 20.0), ("Named", 40.0), ("PlacedTwin", 20.0)] {
            let part = InstanceBuilder::new("Part").with_name(name).with_property("Anchored", true).with_property(
                "CFrame",
                Variant::CFrame(CFrame::new(Vector3::new(x, 10.0, 0.0), Matrix3::identity())),
            );
            let id = Variant::UniqueId(UniqueId::new(3, 4, 5));
            doc.dom.insert(ws, if name == "Named" { part.with_property("UniqueId", id) } else { part });
        }
    });
    let made = "local a = Instance.new('Part', workspace) a.Name, a.Anchored, a.Position = 'Made', true, Vector3.new(60, 10, 0)
        local b = workspace.Named:Clone() b.Name, b.Position, b.Parent = 'Cloned', Vector3.new(80, 10, 0), workspace
        local c = a:Clone() c.Name, c.Parent = 'CloneTwin', workspace
        local d = Instance.new('Part', workspace) d.Name, d.Anchored, d.Position = 'MadeTwin', true, Vector3.new(20, 10, 0)";
    assert_eq!(p.server.run_luau(Side::Server, made), None);
    let there = "for _, n in {'Placed', 'Made', 'Cloned', 'Named', 'PlacedTwin', 'MadeTwin', 'CloneTwin'} do assert(workspace:FindFirstChild(n)) end";
    let shown = |p: &Three, i: usize| {
        let doc = p.guests[i].1.play.as_ref().unwrap().other_doc.as_ref().unwrap();
        for doc in [doc, &p.server.doc] {
            let nodes = doc.dom.descendants().map(|i| (i.referent(), i.clone())).collect();
            let _ = rbx_dom_weak::WeakDom::from_raw(doc.dom.root_ref(), nodes);
        }
        let ws = doc.workspace().unwrap();
        NAMES.map(|name| {
            let part = doc.dom.get_by_ref(doc.find_named(ws, name).unwrap()).unwrap();
            let draw = roblox_editor_render::scene::part_draw(doc, part).unwrap().draw;
            (draw.xf.pos.z, draw.ground)
        })
    };
    p.until(0, there);
    p.until(1, there);
    let first = shown(&p, 0);
    assert_eq!(shown(&p, 1), first);
    let grounds: std::collections::BTreeSet<u64> = first.iter().map(|s| s.1).collect();
    assert_eq!(grounds.len(), 4, "each place has its own piece");

    let moved = "for _, n in {'Placed', 'Made', 'Cloned', 'Named', 'PlacedTwin', 'MadeTwin', 'CloneTwin'} do workspace[n].Position += Vector3.zAxis * 30 end";
    assert_eq!(p.server.run_luau(Side::Server, moved), None);
    p.run(60);
    p.join();
    p.until(2, there);
    let want = first.map(|(z, ground)| (z + 30.0, ground));
    for i in 0..3 {
        assert_eq!(shown(&p, i), want, "guest {i}");
    }
}
