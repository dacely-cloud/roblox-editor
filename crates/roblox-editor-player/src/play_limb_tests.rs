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

/// A script throws a whole body and takes it apart before the next step: each piece goes on
/// with the speed its place had in the whole, whatever joined them, on both sides. In the other
/// order the throw is the one piece's.
#[test]
fn what_a_script_throws_and_takes_apart_flies_as_one() {
    let mut game = play(1);
    for _ in 0..20 {
        tick(&mut game);
    }
    for side in [Side::Server, Side::Client] {
        let run = |game: &mut Game, code: &str| assert_eq!(game.run_luau(side, code), None, "{side:?}");
        run(
            &mut game,
            r#"
            workspace.Gravity = 0
            local thrown, row = {}, 0
            _G.thrown = thrown
            local client = game:GetService("RunService"):IsClient()
            local function join(kind)
                row += 1
                local a, b = Instance.new("Part"), Instance.new("Part")
                a.Size, b.Size = Vector3.new(2, 2, 2), Vector3.new(2, 2, 2)
                a.CFrame = CFrame.new(row * 12, client and 400 or 200, 0)
                b.CFrame = a.CFrame * CFrame.new(0, 2.2, 0)
                a.CanCollide, b.CanCollide = false, false
                local j = Instance.new(kind)
                if kind == "AnimationConstraint" then
                    local p, q = Instance.new("Attachment", a), Instance.new("Attachment", b)
                    p.Position, q.Position = Vector3.new(0, 1.1, 0), Vector3.new(0, -1.1, 0)
                    j.Attachment0, j.Attachment1, j.IsKinematic = p, q, true
                else
                    j.Part0, j.Part1 = a, b
                    if kind == "Motor6D" then j.C0 = CFrame.new(0, 2.2, 0) end
                end
                a.Parent, b.Parent, j.Parent = workspace, workspace, a
                return a, b, j
            end
            function _G.free(j)
                if j:IsA("AnimationConstraint") then j.IsKinematic, j.MaxTorque = false, 0
                elseif j:IsA("Motor6D") then j.Enabled = false
                else j:Destroy() end
            end
            for _, kind in { "WeldConstraint", "Motor6D", "AnimationConstraint" } do
                for _, how in { "write", "turn", "push", "push twice", "push off the centre", "push and force", "unanchor", "unanchor and free", "unanchor, turn and free", "free first" } do
                    if kind ~= "AnimationConstraint" or how == "write" or how == "push" then
                        local a, b, j = join(kind)
                        local p = { a = a, b = b, j = j, how = how, name = kind .. ", " .. how }
                        -- (the same body, pushed alike and left whole)
                        if how == "push off the centre" then p.wholeA, p.wholeB = join(kind) end
                        a.Anchored = how:find("unanchor") ~= nil
                        -- (it stays the root when it is let go: in Studio a new root moves as its
                        -- own body did, not at all, "reroot anchor none")
                        if a.Anchored then a.RootPriority = 1 end
                        table.insert(thrown, p)
                    end
                end
            end
            "#,
        );
        for _ in 0..10 {
            tick(&mut game);
        }
        run(
            &mut game,
            r#"
            local up, thrown, free = Vector3.new(0, 80, 0), _G.thrown, _G.free
            for _, p in thrown do
                local a, b = p.a, p.b
                p.wantA, p.wantB = up, up
                if p.how == "write" then
                    a.AssemblyLinearVelocity = up
                    free(p.j)
                elseif p.how == "turn" then
                    local spin = Vector3.new(0, 0, 6)
                    local mid = a.AssemblyCenterOfMass
                    b.AssemblyLinearVelocity = up
                    b.AssemblyAngularVelocity = spin
                    p.wantA, p.wantB = up + spin:Cross(a.Position - mid), up + spin:Cross(b.Position - mid)
                    free(p.j)
                elseif p.how == "push" then
                    a:ApplyImpulse(up * a.AssemblyMass)
                    free(p.j)
                elseif p.how == "push twice" then
                    a:ApplyImpulse(up * a.AssemblyMass)
                    free(p.j)
                    b:ApplyImpulse(Vector3.new(20, 0, 0) * b.AssemblyMass)
                    p.wantB = up + Vector3.new(20, 0, 0)
                    p.added = Vector3.new(20, 0, 0) * b.AssemblyMass
                elseif p.how == "push off the centre" then
                    -- (seen from the whole's middle, before the step turns it)
                    p.offA, p.offB = a.Position - a.AssemblyCenterOfMass, b.Position - a.AssemblyCenterOfMass
                    for _, part in { b, p.wholeB } do
                        part:ApplyImpulseAtPosition(Vector3.new(15, 60, 0) * part.AssemblyMass, part.Position + Vector3.new(1, 0.5, 0))
                    end
                    free(p.j)
                elseif p.how:find("unanchor") then
                    a.AssemblyLinearVelocity = up
                    a.Anchored = false
                    if p.how:find("turn") then
                        local spin, mid = Vector3.new(0, 0, 6), (a.Position + b.Position) / 2
                        a.AssemblyAngularVelocity = spin
                        p.wantA, p.wantB = up + spin:Cross(a.Position - mid), up + spin:Cross(b.Position - mid)
                    end
                    if p.how:find("free") then free(p.j) end
                elseif p.how == "push and force" then
                    a:ApplyImpulse(up * a.AssemblyMass)
                    local force = Instance.new("VectorForce")
                    force.Attachment0 = Instance.new("Attachment", a)
                    force.RelativeTo, force.Force = Enum.ActuatorRelativeTo.World, Vector3.new(600, 0, 0) * a.Mass
                    force.Parent = a
                    free(p.j)
                    p.wantA, p.added = up + Vector3.new(10, 0, 0), Vector3.new(10, 0, 0) * a.Mass
                else
                    free(p.j)
                    a.AssemblyLinearVelocity = up
                    p.wantB = Vector3.zero
                end
            end
            "#,
        );
        tick(&mut game);
        run(
            &mut game,
            r#"
            local bad, up = {}, Vector3.new(0, 80, 0)
            for _, p in _G.thrown do
                local a, b = p.a.AssemblyLinearVelocity, p.b.AssemblyLinearVelocity
                local mass = p.a.Mass + p.b.Mass
                local momentum, whole = a * p.a.Mass + b * p.b.Mass, up * mass
                if p.wholeA then
                    local middle, spin = p.wholeA.AssemblyLinearVelocity, p.wholeA.AssemblyAngularVelocity
                    p.wantA, p.wantB = middle + spin:Cross(p.offA), middle + spin:Cross(p.offB)
                    whole = middle * mass
                    if spin.Magnitude < 1 or (p.a.AssemblyAngularVelocity - spin).Magnitude > 0.1 or (p.b.AssemblyAngularVelocity - spin).Magnitude > 0.1 then
                        table.insert(bad, `{p.name}: spins {p.a.AssemblyAngularVelocity} and {p.b.AssemblyAngularVelocity}, not {spin}`)
                    end
                end
                if p.how ~= "free first" and (momentum - whole - (p.added or Vector3.zero)).Magnitude > 0.005 * whole.Magnitude then
                    table.insert(bad, `{p.name}: momentum {momentum}, not {whole} and {p.added}`)
                end
                if (a - p.wantA).Magnitude > 1 or (b - p.wantB).Magnitude > 1 then
                    table.insert(bad, `{p.name}: {a} and {b}, not {p.wantA} and {p.wantB}`)
                end
            end
            assert(#bad == 0, table.concat(bad, "\n"))
            "#,
        );
    }
    game.stop_play(&mut ());
}

/// A hit throws a character and takes its arm off in the same moment: the arm flies with it.
#[test]
fn an_arm_knocked_off_by_a_throw_flies_with_the_character() {
    let mut game = play(1);
    for _ in 0..20 {
        tick(&mut game);
    }
    on_server(
        &mut game,
        r#"
        local own = game.Players.Player1.Character
        own.Archivable = true
        local npc = own:Clone()
        npc.Name = "Hit"
        npc:PivotTo(CFrame.new(60, 60, 0))
        npc.Parent = workspace
        "#,
    );
    for _ in 0..20 {
        tick(&mut game);
    }
    on_server(
        &mut game,
        r#"
        local npc = workspace.Hit
        npc.HumanoidRootPart.AssemblyLinearVelocity = Vector3.new(0, 80, 0)
        local arm = npc.LeftUpperArm
        for _, j in arm:GetChildren() do
            if j:IsA("Motor6D") or j:IsA("AnimationConstraint") or j:IsA("BallSocketConstraint") then j:Destroy() end
        end
        "#,
    );
    tick(&mut game);
    on_server(
        &mut game,
        r#"
        local npc = workspace.Hit
        local body, arm = npc.HumanoidRootPart.AssemblyLinearVelocity.Y, npc.LeftUpperArm.AssemblyLinearVelocity.Y
        assert(npc.LeftUpperArm.AssemblyRootPart ~= npc.HumanoidRootPart, "the arm is still on")
        assert(math.abs(body - 77) < 4 and math.abs(arm - 77) < 4, `body {body}, arm {arm}`)
        "#,
    );
    game.stop_play(&mut ());
}

/// A push is the same whichever part of a body it goes through and whatever is joined to the
/// body or let go of it before the step: nothing of it is lost, and nothing is added.
#[test]
fn a_push_keeps_its_momentum_whatever_is_joined_or_let_go_before_the_step() {
    let mut game = play(1);
    for _ in 0..20 {
        tick(&mut game);
    }
    for side in [Side::Server, Side::Client] {
        let run = |game: &mut Game, code: &str| assert_eq!(game.run_luau(side, code), None, "{side:?}");
        run(
            &mut game,
            r#"
            workspace.Gravity = 0
            local high = game:GetService("RunService"):IsClient() and 400 or 200
            local row = 0
            local function part(up, size)
                local p = Instance.new("Part")
                p.Size, p.CFrame, p.CanCollide = Vector3.one * size, CFrame.new(row * 25, high + up, 0), false
                p.Parent = workspace
                return p
            end
            function _G.weld(a, b)
                local w = Instance.new("WeldConstraint")
                w.Part0, w.Part1, w.Parent = a, b, a
                return w
            end
            _G.rows = {}
            for _, how in { "two parts", "two parts, freed", "joined after", "joined after, off the centre", "joined after, turned", "joined and freed", "joined to a moving one", "broken up", "pushed part gone", "every part of a wreck" } do
                row += 1
                local r = { how = how, a = part(0, 2), b = part(3.2, 4) }
                if not how:find("joined") then r.w = _G.weld(r.a, r.b) end
                -- (the same two, joined long before they are pushed)
                if how:find("joined after") then
                    row += 1
                    r.wholeA, r.wholeB = part(0, 2), part(3.2, 4)
                    _G.weld(r.wholeA, r.wholeB)
                end
                table.insert(_G.rows, r)
            end
            "#,
        );
        for _ in 0..10 {
            tick(&mut game);
        }
        run(&mut game, r#"for _, r in _G.rows do if r.how == "joined to a moving one" then r.b.AssemblyLinearVelocity = Vector3.new(0, 0, 12) end end"#);
        for _ in 0..5 {
            tick(&mut game);
        }
        run(
            &mut game,
            r#"
            local up, side = Vector3.new(0, 900, 0), Vector3.new(700, 0, 0)
            for _, r in _G.rows do
                local a, b, how = r.a, r.b, r.how
                r.momentum, r.massA, r.massB = up, a.Mass, b.Mass
                if how:find("two parts") then
                    a:ApplyImpulse(up)
                    b:ApplyImpulse(side)
                    r.momentum = up + side
                    if how:find("freed") then r.w:Destroy() end
                elseif how == "joined after" then
                    a:ApplyImpulse(up) r.wholeA:ApplyImpulse(up)
                    _G.weld(a, b)
                elseif how == "joined after, off the centre" then
                    -- (through the middle of the part, which is not the middle of the two)
                    a:ApplyImpulseAtPosition(side, a.Position) r.wholeA:ApplyImpulseAtPosition(side, r.wholeA.Position)
                    r.momentum = side
                    _G.weld(a, b)
                elseif how == "joined after, turned" then
                    a:ApplyAngularImpulse(side) r.wholeA:ApplyAngularImpulse(side)
                    r.momentum = Vector3.zero
                    _G.weld(a, b)
                elseif how == "joined and freed" then
                    local w = _G.weld(a, b)
                    a:ApplyImpulse(up)
                    w:Destroy()
                elseif how == "joined to a moving one" then
                    a:ApplyImpulse(up)
                    _G.weld(a, b)
                    r.momentum = up + Vector3.new(0, 0, 12) * (r.massA + r.massB)
                elseif how == "broken up" then
                    a:ApplyImpulse(up)
                    a:BreakJoints()
                elseif how == "pushed part gone" then
                    a:ApplyImpulse(up)
                    a:Destroy()
                    r.a, r.momentum = nil, up * r.massB / (r.massA + r.massB)
                else
                    r.w:Destroy()
                    a:ApplyImpulse(up)
                    b:ApplyImpulse(side)
                    r.momentum = up + side
                end
            end
            "#,
        );
        tick(&mut game);
        run(
            &mut game,
            r#"
            local bad = {}
            for _, r in _G.rows do
                local has = r.b.AssemblyLinearVelocity * r.massB + (if r.a then r.a.AssemblyLinearVelocity * r.massA else Vector3.zero)
                if (has - r.momentum).Magnitude > 5 then
                    table.insert(bad, `{r.how}: momentum {has}, not {r.momentum}`)
                end
                if r.wholeA then
                    local v, w = r.wholeA.AssemblyLinearVelocity, r.wholeA.AssemblyAngularVelocity
                    for _, p in { r.a, r.b } do
                        if (p.AssemblyLinearVelocity - v).Magnitude > 0.1 or (p.AssemblyAngularVelocity - w).Magnitude > 0.02 then
                            table.insert(bad, `{r.how}: {p.AssemblyLinearVelocity}, turning {p.AssemblyAngularVelocity}, not {v}, {w}`)
                        end
                    end
                end
            end
            assert(#bad == 0, table.concat(bad, "\n"))
            "#,
        );
    }
    game.stop_play(&mut ());
}
