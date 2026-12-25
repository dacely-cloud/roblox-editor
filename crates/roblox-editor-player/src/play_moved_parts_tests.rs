//! World queries find a part where it is now and no longer where it was,
//! whatever moved it: the solver, a character's walk, joints and animation,
//! tweens, a script that moves what it is welded to.

use rbx_dom_weak::InstanceBuilder;
use roblox_editor_engine::runtime::Side;

use crate::game::Game;

/// `lost(part, at)`: the queries that do not find `part` at `at`; `ghosts(part,
/// at)`: those that do. `_G.from[key]` keeps where a part was at first, and
/// `moved(key, part)` asks that it is found at its new place only.
pub(crate) const LOOK: &str = r#"
    local function answers(part, at)
        local others = {}
        for _, x in workspace:GetDescendants() do
            if x:IsA("BasePart") and x ~= part then table.insert(others, x) end
        end
        local ray, over = RaycastParams.new(), OverlapParams.new()
        ray.FilterDescendantsInstances, over.FilterDescendantsInstances = others, others
        ray.RespectCanCollide = false
        local up, down = at + Vector3.yAxis * 6, Vector3.yAxis * -12
        local probe = Instance.new("Part")
        probe.Anchored, probe.CanCollide, probe.CanTouch, probe.CanQuery = true, false, false, false
        probe.Size, probe.Position, probe.Parent = Vector3.one, at, workspace
        local out = {
            Raycast = workspace:Raycast(up, down, ray) ~= nil,
            Blockcast = workspace:Blockcast(CFrame.new(up), Vector3.one, down, ray) ~= nil,
            Spherecast = workspace:Spherecast(up, 0.5, down, ray) ~= nil,
            GetPartBoundsInRadius = table.find(workspace:GetPartBoundsInRadius(at, 1, over), part) ~= nil,
            GetPartBoundsInBox = table.find(workspace:GetPartBoundsInBox(CFrame.new(at), Vector3.one, over), part) ~= nil,
            GetPartsInPart = table.find(workspace:GetPartsInPart(probe, over), part) ~= nil,
        }
        probe:Destroy()
        return out
    end
    local function which(part, at, want)
        local out = {}
        for name, found in answers(part, at) do
            if found == want then table.insert(out, name) end
        end
        table.sort(out)
        return table.concat(out, " ")
    end
    local function lost(part, at) return which(part, at, false) end
    local function ghosts(part, at) return which(part, at, true) end
    local function empty(name, at)
        local n, ray = #workspace:GetPartBoundsInRadius(at, 1), workspace:Raycast(at + Vector3.yAxis * 6, Vector3.yAxis * -12)
        assert(n == 0 and not ray, name .. " still found where it was")
    end
    local function here(name, x)
        assert(x, name .. " is there")
        assert(lost(x, x.Position) == "", name .. " not found by " .. lost(x, x.Position))
    end
    local function start(key, part)
        _G.from = _G.from or {}
        _G.from[key] = part.Position
        assert(lost(part, part.Position) == "", key .. " at first, not found by " .. lost(part, part.Position))
    end
    local function moved(key, part)
        local from, at = _G.from[key], part.Position
        assert((at - from).Magnitude > 12, key .. " moved only from " .. tostring(from) .. " to " .. tostring(at))
        local no, still = lost(part, at), ghosts(part, from)
        assert(no == "" and still == "", key .. " at its new place not found by [" .. no .. "], at the old one still by [" .. still .. "]")
    end
    local function part(name, size, at, anchored, parent)
        local p = Instance.new("Part")
        p.Name, p.Size, p.Position, p.Anchored = name, size, at, anchored
        p.Parent = parent or workspace
        return p
    end
"#;

fn playing() -> Game {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    game.start_play_joined();
    run(&mut game, Side::Server, r#"
        for _, x in workspace:GetDescendants() do
            if x:IsA("SpawnLocation") or x.Name == "Baseplate" then x:Destroy() end
        end
        part("Floor", Vector3.new(600, 1, 600), Vector3.new(0, -0.5, 0), true)
        local plr = game.Players:GetPlayers()[1]
        if not plr.Character then plr:LoadCharacter() end
    "#);
    tick(&mut game, 90);
    game
}

fn tick(game: &mut Game, frames: usize) {
    for _ in 0..frames {
        game.play_tick(&egui::Context::default(), 1.0 / 60.0, &mut (), true, false);
    }
}

#[track_caller]
fn run(game: &mut Game, side: Side, code: &str) {
    assert_eq!(game.run_luau(side, &format!("{LOOK} {code}")), None, "{side:?}");
}

#[track_caller]
fn both(game: &mut Game, code: &str) {
    run(game, Side::Server, code);
    run(game, Side::Client, code);
}

const BODY: &str = "for _, x in workspace[_G.who]:GetChildren() do if x:IsA('BasePart') and x.Name ~= 'HumanoidRootPart' then";

#[test]
fn a_walking_player_is_found_where_it_is() {
    let mut game = playing();
    both(&mut game, &format!("_G.who = game.Players:GetPlayers()[1].Name {BODY} start(x.Name, x) end end"));
    run(&mut game, Side::Client, "local c = game.Players.LocalPlayer.Character c.Humanoid:MoveTo(c:GetPivot().Position + Vector3.new(60, 0, 0))");
    for _ in 0..3 {
        tick(&mut game, 60);
        both(&mut game, &format!("{BODY} moved(x.Name, x) end end"));
    }
}

#[test]
fn a_walking_npc_is_found_where_it_is() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        local c = game.Players:GetPlayers()[1].Character
        c.Archivable = true
        local npc = c:Clone()
        npc.Name = "Npc"
        npc:PivotTo(c:GetPivot() + Vector3.new(0, 0, 30))
        npc.Parent = workspace
    "#);
    tick(&mut game, 60);
    both(&mut game, &format!("_G.who = 'Npc' {BODY} start(x.Name, x) end end"));
    run(&mut game, Side::Server, "local c = workspace.Npc c.Humanoid:MoveTo(c:GetPivot().Position + Vector3.new(60, 0, 0))");
    for _ in 0..3 {
        tick(&mut game, 60);
        both(&mut game, &format!("{BODY} moved(x.Name, x) end end"));
    }
}

/// Falling, at rest after the fall, anchored in the fall and destroyed in it.
#[test]
fn a_falling_part_is_found_where_it_is_and_leaves_no_ghost() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        for i, name in {"Falls", "Held", "Gone"} do part(name, Vector3.one * 3, Vector3.new(-40, 90, i * 20), false) end
    "#);
    tick(&mut game, 6);
    both(&mut game, "for _, n in {'Falls', 'Held', 'Gone'} do start(n, workspace[n]) end");
    tick(&mut game, 60);
    both(&mut game, "for _, n in {'Falls', 'Held', 'Gone'} do moved(n, workspace[n]) end");
    both(&mut game, "_G.gone, _G.last = workspace.Gone, workspace.Gone.Position");
    run(&mut game, Side::Server, "workspace.Held.Anchored = true workspace.Gone:Destroy()");
    tick(&mut game, 120);
    both(&mut game, r#"
        moved("Falls", workspace.Falls)
        moved("Held", workspace.Held)
        assert(workspace.Falls.Position.Y < 3 and workspace.Held.Position.Y > 10)
        assert(ghosts(_G.gone, _G.last) == "" and ghosts(_G.gone, _G.from.Gone) == "", "a ghost of the destroyed part")
    "#);
    // (the grid itself holds nothing where they were: nobody at all is met)
    both(&mut game, "for _, at in _G.from do assert(#workspace:GetPartBoundsInRadius(at, 2) == 0) end");
}

/// Crates pushed by a character's walk, by an impulse and by an explosion, asked for in every
/// step from each of its signals and by an explosion's own `Hit`: what a sword or a blast asks.
#[test]
fn a_pushed_crate_is_found_where_it_is_in_every_step() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        local at = game.Players:GetPlayers()[1].Character:GetPivot().Position
        local light = PhysicalProperties.new(0.1, 0.1, 0)
        for name, off in {Shoved = Vector3.new(6, 0, 0), Struck = Vector3.new(0, 0, 60), Blown = Vector3.new(0, 0, 120)} do
            part(name, Vector3.one * 4, Vector3.new(at.X, 2, at.Z) + off, false).CustomPhysicalProperties = light
        end
    "#);
    tick(&mut game, 60);
    both(&mut game, r#"
        _G.asked, _G.wrong = {}, {}
        local over = OverlapParams.new()
        local function ask(name, when)
            local x = workspace[name]
            local at, from = x.Position, _G.from[name]
            local ray = RaycastParams.new()
            ray.FilterType, ray.FilterDescendantsInstances = Enum.RaycastFilterType.Include, {x}
            local function found(at)
                return table.find(workspace:GetPartBoundsInRadius(at, 1), x) ~= nil,
                    table.find(workspace:GetPartBoundsInBox(CFrame.new(at), Vector3.one, over), x) ~= nil,
                    workspace:Raycast(at + Vector3.yAxis * 6, Vector3.yAxis * -12, ray) ~= nil
            end
            local radius, box, hit = found(at)
            if not (radius and box and hit) then table.insert(_G.wrong, `{name} {when} lost: {radius} {box} {hit}`) end
            if (at - from).Magnitude > 12 then
                radius, box, hit = found(from)
                if radius or box or hit then table.insert(_G.wrong, `{name} {when} ghost: {radius} {box} {hit}`) end
                _G.asked[name .. when] = (_G.asked[name .. when] or 0) + 1
            end
        end
        for _, name in {"Shoved", "Struck", "Blown"} do
            start(name, workspace[name])
            workspace[name].Touched:Connect(function() ask(name, "Touched") end)
            for _, when in {"Stepped", "Heartbeat"} do
                game:GetService("RunService")[when]:Connect(function() ask(name, when) end)
            end
        end
    "#);
    run(&mut game, Side::Client, "local c = game.Players.LocalPlayer.Character c.Humanoid:MoveTo(c:GetPivot().Position + Vector3.new(60, 0, 0))");
    run(&mut game, Side::Server, r#"
        workspace.Struck:ApplyImpulse(Vector3.new(90, 40, 0) * workspace.Struck.AssemblyMass)
        local blast = Instance.new("Explosion")
        blast.Position, blast.BlastRadius, blast.DestroyJointRadiusPercent = workspace.Blown.Position - Vector3.new(4, 1, 0), 12, 0
        blast.Parent = workspace
    "#);
    tick(&mut game, 180);
    both(&mut game, r#"
        for _, name in {"Shoved", "Struck", "Blown"} do
            moved(name, workspace[name])
            local asked = _G.asked[name .. "Heartbeat"]
            assert(asked and asked > 20, name .. " asked for while away " .. tostring(asked))
        end
        assert(#_G.wrong == 0, #_G.wrong .. " wrong, first " .. tostring(_G.wrong[1]))
    "#);
    run(&mut game, Side::Server, r#"
        _G.hit = {}
        for name, from in _G.from do
            for where, at in {here = workspace[name].Position, there = from} do
                local blast = Instance.new("Explosion")
                blast.Position, blast.BlastRadius, blast.BlastPressure, blast.DestroyJointRadiusPercent = at, 3, 0, 0
                blast.Hit:Connect(function(x) _G.hit[x.Name .. where .. name] = true end)
                blast.Parent = workspace
            end
        end
    "#);
    tick(&mut game, 5);
    run(&mut game, Side::Server, r#"
        for name in _G.from do
            assert(_G.hit[name .. "here" .. name], name .. " not hit where it is")
            assert(not _G.hit[name .. "there" .. name], name .. " hit where it was")
        end
    "#);
}

/// A part welded to one a script moves, one on a part that falls, and a
/// tweened model whose other parts hang on its root.
#[test]
fn parts_carried_along_are_found_where_they_are() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        local function weld(a, b)
            local w = Instance.new("WeldConstraint")
            w.Part0, w.Part1, w.Parent = a, b, a
        end
        local lift = part("Lift", Vector3.new(4, 1, 4), Vector3.new(40, 20, 0), true)
        weld(lift, part("OnLift", Vector3.one * 2, Vector3.new(40, 26, 0), false))
        local stone = part("Stone", Vector3.one * 4, Vector3.new(40, 90, 40), false)
        weld(stone, part("OnStone", Vector3.one * 2, Vector3.new(48, 90, 40), false))
        local door = Instance.new("Model")
        door.Name, door.Parent = "Door", workspace
        door.PrimaryPart = part("Root", Vector3.one * 2, Vector3.new(80, 10, 0), true, door)
        weld(door.PrimaryPart, part("Leaf", Vector3.one * 2, Vector3.new(80, 18, 0), false, door))
        for _, x in {"Slides", "Pivots"} do part(x, Vector3.one * 2, Vector3.new(80, 10, x == "Slides" and 30 or 60), true) end
    "#);
    tick(&mut game, 6);
    let all = "local ws = workspace local all = {OnLift = ws.OnLift, Lift = ws.Lift, OnStone = ws.OnStone, Root = ws.Door.Root, Leaf = ws.Door.Leaf, Slides = ws.Slides, Pivots = ws.Pivots}";
    both(&mut game, &format!("{all} for n, x in all do start(n, x) end"));
    run(&mut game, Side::Server, r#"
        local ts, info = game:GetService("TweenService"), TweenInfo.new(1, Enum.EasingStyle.Linear)
        ts:Create(workspace.Door.PrimaryPart, info, {CFrame = CFrame.new(120, 10, 0)}):Play()
        ts:Create(workspace.Slides, info, {Position = Vector3.new(120, 10, 30)}):Play()
        local n = 0
        game:GetService("RunService").Heartbeat:Connect(function()
            n = math.min(n + 1, 60)
            workspace.Lift.CFrame = CFrame.new(40 + n / 2, 20, 0)
            workspace.Pivots:PivotTo(CFrame.new(80 + n / 2, 10, 60))
        end)
    "#);
    tick(&mut game, 60);
    both(&mut game, &format!("{all} for n, x in all do moved(n, x) end"));
    tick(&mut game, 60);
    both(&mut game, &format!("{all} for n, x in all do moved(n, x) end"));
}

/// A character the engine loads after the first query, and the one it replaces.
#[test]
fn a_character_loaded_anew_is_found_and_the_old_one_is_not() {
    let mut game = playing();
    both(&mut game, &format!("_G.who = game.Players:GetPlayers()[1].Name {BODY} start(x.Name, x) end end"));
    run(&mut game, Side::Server, r#"
        local plr = game.Players:GetPlayers()[1]
        _G.old = plr.Character
        plr:LoadCharacter()
        plr.Character:PivotTo(CFrame.new(50, 20, 0))
    "#);
    tick(&mut game, 60);
    both(&mut game, &format!("{BODY} moved(x.Name, x) end end"));
    run(&mut game, Side::Server, "for _, x in _G.old:GetDescendants() do if x:IsA('BasePart') then assert(ghosts(x, x.Position) == '', x.Name) end end");
}

/// Its own respawn after a death.
#[test]
fn a_character_that_died_is_found_after_its_respawn() {
    let mut game = playing();
    both(&mut game, &format!("_G.who = game.Players:GetPlayers()[1].Name {BODY} start(x.Name, x) end end"));
    run(&mut game, Side::Server, "game.Players.RespawnTime = 1 _G.old = game.Players:GetPlayers()[1].Character _G.old.Humanoid.Health = 0");
    tick(&mut game, 240);
    run(&mut game, Side::Server, "local now = game.Players:GetPlayers()[1].Character assert(now ~= _G.old and now.Humanoid.Health > 0, 'respawned')");
    both(&mut game, &format!("{BODY} here(x.Name, x) end end"));
}

/// What comes into the world and leaves it without a script parenting the
/// part: with its model, on a character, by replication, by the fall limit,
/// by Debris, by the engine's own pick-up of a tool.
#[test]
fn parts_that_come_and_go_are_found_while_they_are_there() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        local kit = Instance.new("Model")
        kit.Name = "Kit"
        part("Inner", Vector3.one * 2, Vector3.new(40, 10, 0), true, Instance.new("Folder", kit))
        kit.Parent = game.ReplicatedStorage
        workspace.FallenPartsDestroyHeight = -60
    "#);
    both(&mut game, "empty('Kit', Vector3.new(40, 10, 0)) empty('Brief', Vector3.new(60, 10, 0))");
    run(&mut game, Side::Server, r#"
        game.ReplicatedStorage.Kit:Clone().Parent = workspace
        part("Brief", Vector3.one * 2, Vector3.new(60, 10, 0), true)
        game:GetService("Debris"):AddItem(workspace.Brief, 1)
        part("Drops", Vector3.one * 2, Vector3.new(500, 10, 0), false)
        local ch = game.Players:GetPlayers()[1].Character
        local hat = Instance.new("Accessory")
        hat.Name = "Hat"
        local handle = part("Handle", Vector3.one, Vector3.new(0, 300, 0), false, hat)
        Instance.new("Attachment", handle).Name = "HatAttachment"
        ch.Humanoid:AddAccessory(hat)
        local tool = Instance.new("Tool")
        tool.Name = "Blade"
        part("Handle", Vector3.new(1, 1, 4), ch:GetPivot().Position + Vector3.new(0, 1, 0), false, tool)
        tool.Parent = workspace
    "#);
    tick(&mut game, 20);
    both(&mut game, r#"
        local ch = game.Players:GetPlayers()[1].Character
        here("Kit", workspace.Kit.Folder.Inner)
        here("Brief", workspace.Brief)
        here("Drops", workspace.Drops)
        here("Hat", ch.Hat.Handle)
        assert(ch:FindFirstChild("Blade"), "the tool was picked up")
        here("Blade", ch.Blade.Handle)
    "#);
    tick(&mut game, 160);
    both(&mut game, r#"
        assert(not workspace:FindFirstChild("Brief") and not workspace:FindFirstChild("Drops"), "both are gone")
        empty("Brief", Vector3.new(60, 10, 0))
        empty("Drops", Vector3.new(500, 10, 0))
        here("Kit", workspace.Kit.Folder.Inner)
    "#);
}

/// A long arm turned by an Animation on an anchored rig, in Workspace and in
/// a WorldModel, which has a grid of its own.
#[test]
fn a_limb_an_animation_moves_is_found_where_it_is() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        local own = Instance.new("WorldModel")
        own.Name, own.Parent = "Own", workspace
        for i, to in {workspace, own} do
            local rig = Instance.new("Model")
            rig.Name = "Rig"
            local at = Vector3.new(-60, 40, i * 40)
            local base = part("Base", Vector3.one * 2, at, true, rig)
            local arm = part("Arm", Vector3.one * 2, at + Vector3.new(12, 0, 0), false, rig)
            local motor = Instance.new("Motor6D")
            motor.Name, motor.Part0, motor.Part1, motor.C1, motor.Parent = "Arm", base, arm, CFrame.new(-12, 0, 0), base
            Instance.new("Animator", Instance.new("AnimationController", rig))
            rig.PrimaryPart, rig.Parent = base, to
        end
    "#);
    tick(&mut game, 12);
    let own = r#"
        local own = workspace.Own
        local function owned(at) return table.find(own:GetPartBoundsInRadius(at, 1), own.Rig.Arm) ~= nil end
    "#;
    both(&mut game, &format!("{own} start('Arm', workspace.Rig.Arm) _G.own = own.Rig.Arm.Position assert(owned(_G.own), 'at first')"));
    // (A clip a side registers is that side's own.)
    both(&mut game, r#"
        local seq = Instance.new("KeyframeSequence")
        seq.Loop = false
        for _, t in {0, 0.5, 4} do
            local key = Instance.new("Keyframe", seq)
            key.Time = t
            local base = Instance.new("Pose", key)
            base.Name = "Base"
            local arm = Instance.new("Pose", base)
            arm.Name, arm.CFrame = "Arm", CFrame.Angles(0, 0, t == 0 and 0 or math.pi / 2)
        end
        local anim = Instance.new("Animation")
        anim.AnimationId = game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(seq)
        for _, at in {workspace, workspace.Own} do
            at.Rig.AnimationController.Animator:LoadAnimation(anim):Play(0)
        end
    "#);
    tick(&mut game, 60);
    both(&mut game, &format!(
        "{own} moved('Arm', workspace.Rig.Arm)
        local at = own.Rig.Arm.Position
        assert((at - _G.own).Magnitude > 12, 'the arm in the WorldModel moved')
        assert(owned(at) and not owned(_G.own), 'the WorldModel finds it at its new place only')"
    ));
}

/// An Actor's script has a VM and a grid of its own.
#[test]
fn a_parallel_phase_finds_moved_parts_where_they_are() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let sss = game.doc.find_child(game.doc.dom.root_ref(), "ServerScriptService").unwrap();
    let actor = game.doc.dom.insert(sss, InstanceBuilder::new("Actor"));
    game.doc.dom.insert(actor, InstanceBuilder::new("Script").with_property("Source", r#"
        local function found(x, at)
            local ray = workspace:Raycast(at + Vector3.yAxis * 6, Vector3.yAxis * -12)
            return table.find(workspace:GetPartBoundsInRadius(at, 1), x) ~= nil, ray ~= nil and ray.Instance == x
        end
        game:GetService("RunService").Heartbeat:ConnectParallel(function()
            local out = {}
            for _, name in {"Falls", "Slides", "OnSlides"} do
                local x = workspace:FindFirstChild(name)
                if not x then return end
                local from = x:GetAttribute("From")
                local a, b = found(x, x.Position)
                local c, d = found(x, from)
                out[x] = `{a} {b} {c} {d}`
            end
            task.synchronize()
            for x, text in out do x:SetAttribute("Found", text) end
        end)
    "#));
    game.start_play_joined();
    run(&mut game, Side::Server, r#"
        part("Falls", Vector3.one * 3, Vector3.new(-40, 120, 0), false)
        local slides = part("Slides", Vector3.one * 2, Vector3.new(-80, 60, 0), true)
        local on = part("OnSlides", Vector3.one * 2, Vector3.new(-80, 60, 20), false)
        local w = Instance.new("WeldConstraint")
        w.Part0, w.Part1, w.Parent = slides, on, slides
        for _, x in {workspace.Falls, slides, on} do x:SetAttribute("From", x.Position) end
    "#);
    tick(&mut game, 5);
    run(&mut game, Side::Server, r#"
        assert(workspace.Falls:GetAttribute("Found") == "true true true true", tostring(workspace.Falls:GetAttribute("Found")))
        game:GetService("TweenService"):Create(workspace.Slides, TweenInfo.new(1), {CFrame = CFrame.new(-120, 60, 0)}):Play()
    "#);
    tick(&mut game, 70);
    run(&mut game, Side::Server, r#"
        for _, name in {"Falls", "Slides", "OnSlides"} do
            local text = workspace[name]:GetAttribute("Found")
            assert(text == "true true false false", name .. ": " .. tostring(text))
        end
    "#);
}

/// Loose parts come before anchored ones in an overlap query, and a ray that
/// meets two faces at once hits the anchored one: also when it was not a script of
/// that side that released the part, and as it moves on. A part that joins the
/// ones without collision and touch goes behind those filed there before it. A
/// joined pair whose anchor changes over in one step is as one built that way.
#[test]
fn a_released_part_is_found_among_the_loose_ones() {
    let mut game = playing();
    run(&mut game, Side::Server, r#"
        workspace.Gravity = 0
        for i, how in {"Script", "Tween", "Engine", "Touch"} do
            for _, order in {{"Fixed", "Free"}, {"Free", "Fixed"}} do
                local pair = Instance.new("Model")
                pair.Name = how .. order[1]
                for _, name in order do
                    part(name, Vector3.one * 4, Vector3.new(i * 40, 40, order[1] == "Free" and 40 or 80), true, pair).CanCollide = false
                end
                pair.Parent = workspace
            end
        end
        local held = Instance.new("Model")
        held.Name = "Held"
        local at = Vector3.new(0, 40, -80)
        local free = part("Free", Vector3.one * 4, at, true, held)
        local fixed = part("Fixed", Vector3.one * 4, at + Vector3.xAxis * 4, true, held)
        local weld = Instance.new("WeldConstraint")
        weld.Part0, weld.Part1, weld.Parent = free, fixed, held
        part("Loose", Vector3.one * 4, at, false, held).CanCollide = false
        free.CanCollide, fixed.CanCollide = false, false
        held.Parent = workspace
        for i, name in {"Swapped", "Written", "Whole"} do
            local two = Instance.new("Model")
            two.Name = name
            local at = Vector3.new(i * 40, 40, -80)
            local a = part("A", Vector3.one * 4, at, name ~= "Whole", two)
            local b = part("B", Vector3.one * 4, at + Vector3.xAxis * 4, name == "Whole", two)
            local weld = Instance.new("WeldConstraint")
            weld.Part0, weld.Part1, weld.Parent = a, b, two
            two.Parent = workspace
        end
    "#);
    tick(&mut game, 30);
    let mut wrong = Vec::new();
    let mut see = |game: &mut Game, sides: &[Side], code: &str| {
        for &side in sides {
            wrong.extend(game.run_luau(side, code).map(|why| format!("{side:?}: {why}")));
        }
    };
    let on_both = [Side::Server, Side::Client];
    let pair = |how: &str, wanted: [&str; 3], ray: bool, when: &str| {
        format!(r#"
            local function first(pair)
                return workspace:GetPartBoundsInBox(CFrame.new(workspace[pair].Fixed.Position), Vector3.one)[1].Name
            end
            local at = workspace.{how}Free.Fixed.Position
            local hit = {ray} and workspace:Raycast(at + Vector3.yAxis * 9, Vector3.yAxis * -18).Instance.Name or "{}"
            local got = first("{how}Fixed") .. " " .. first("{how}Free") .. " " .. hit
            assert(got == "{} {} {}", "{how} {when}: " .. got)
        "#, wanted[2], wanted[0], wanted[1], wanted[2])
    };
    let two = |swapped: &str, written: &str| {
        format!(r#"
            local function found(name)
                local two = workspace[name]
                local names = {{}}
                for _, p in workspace:GetPartBoundsInBox(CFrame.new((two.A.Position + two.B.Position) / 2), Vector3.one) do
                    table.insert(names, p.Name)
                end
                return table.concat(names, " ") .. ", root " .. two.A.AssemblyRootPart.Name
            end
            local got = found("Swapped") .. "; " .. found("Written") .. "; " .. found("Whole")
            assert(got == "{swapped}; {written}; B A, root B", "the anchor of a pair: " .. got)
        "#)
    };
    see(&mut game, &on_both, &two("A B, root A", "A B, root A"));
    for how in ["Script", "Tween", "Engine", "Touch"] {
        see(&mut game, &on_both, &pair(how, ["Fixed", "Free", "Free"], true, "before"));
    }
    run(&mut game, Side::Server, r#"
        local tweens = game:GetService("TweenService")
        for _, first in {"Free", "Fixed"} do
            workspace["Script" .. first].Free.Anchored = false
            tweens:Create(workspace["Tween" .. first].Free, TweenInfo.new(0.05), {Anchored = false}):Play()
            workspace["Touch" .. first].Free.CanTouch = false
        end
        workspace.Held.Free.Anchored = false
        workspace.Swapped.A.Anchored, workspace.Swapped.B.Anchored = false, true
    "#);
    game.server_front();
    for (pair, name, anchored) in [("EngineFree", "Free", false), ("EngineFixed", "Free", false), ("Written", "A", false), ("Written", "B", true)] {
        let ws = game.doc.workspace().unwrap();
        let named = |at, name: &str| {
            let dom = &game.doc.dom;
            let inside = dom.get_by_ref(at).unwrap().children().iter();
            *inside.clone().find(|&&r| dom.get_by_ref(r).unwrap().name == name).unwrap()
        };
        let part = named(named(ws, pair), name);
        game.doc.set_prop_live(part, rbx_dom_weak::ustr("Anchored"), anchored.into());
    }
    game.shown_front();
    let held = r#"
        local near = workspace:GetPartBoundsInBox(CFrame.new(workspace.Held.Free.Position), Vector3.one)
        assert(near[1].Name == "Loose" and near[2].Name == "Free", "a released part welded to an anchored one: " .. near[1].Name)
    "#;
    tick(&mut game, 20);
    for how in ["Script", "Tween"] {
        see(&mut game, &on_both, &pair(how, ["Free", "Free", "Fixed"], true, "released"));
    }
    see(&mut game, &[Side::Server], &pair("Engine", ["Free", "Free", "Fixed"], true, "released"));
    see(&mut game, &on_both, &pair("Touch", ["Fixed", "Fixed", "Fixed"], true, "without touch"));
    see(&mut game, &on_both, held);
    see(&mut game, &[Side::Server], &two("B A, root B", "B A, root B"));
    see(&mut game, &[Side::Client], &two("B A, root B", "A B, root A"));
    run(&mut game, Side::Server, "for _, how in {'Script', 'Tween'} do for _, first in {'Free', 'Fixed'} do workspace[how .. first].Free.AssemblyLinearVelocity = Vector3.xAxis end end");
    tick(&mut game, 60);
    for how in ["Script", "Tween"] {
        both(&mut game, &format!("local m = workspace.{how}Fixed assert(m.Free.Position.X > m.Fixed.Position.X + 0.5, 'it moved')"));
        see(&mut game, &on_both, &pair(how, ["Free", "Free", ""], false, "moving"));
    }
    see(&mut game, &on_both, held);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// What the grid remembers of a jointed body is what its parts are, through every
/// change that moves them and those that do not: size, mesh, flags, parent, joints,
/// an animation, and leaving and coming back by streaming.
#[test]
fn a_bodys_remembered_boxes_follow_every_change() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let ws = game.doc.workspace().unwrap();
    let radius = |n| rbx_dom_weak::types::Variant::Int32(n);
    let settings = [("StreamingEnabled", true.into()), ("StreamingMinRadius", radius(64)), ("StreamingTargetRadius", radius(128)), ("StreamOutBehavior", rbx_dom_weak::types::Enum::from_u32(2).into())];
    for (name, value) in settings {
        game.doc.dom.get_by_ref_mut(ws).unwrap().properties.insert(rbx_dom_weak::ustr(name), value);
    }
    game.start_play_joined();
    run(&mut game, Side::Server, r#"
        part("Floor", Vector3.new(2000, 1, 2000), Vector3.new(0, -0.5, 0), true)
        local plr = game.Players:GetPlayers()[1]
        if not plr.Character then plr:LoadCharacter() end
        for i = 1, 3 do
            local rig = Instance.new("Model")
            rig.Name = "Rig" .. i
            local at = Vector3.new(i * 20 - 40, 12, 30)
            local before = part("P0", Vector3.one * 2, at, i == 1, rig)
            for n = 1, 5 do
                local p = part("P" .. n, Vector3.new(1, 3, 1), at + Vector3.yAxis * n * 3, false, rig)
                local motor = Instance.new("Motor6D")
                motor.Name, motor.Part0, motor.Part1, motor.C1, motor.Parent = "J" .. n, before, p, CFrame.new(0, -3, 0), before
                before = p
            end
            Instance.new("Animator", Instance.new("AnimationController", rig))
            rig.PrimaryPart, rig.Parent = rig.P0, workspace
        end
    "#);
    tick(&mut game, 60);
    both(&mut game, r#"
        local seq = Instance.new("KeyframeSequence")
        seq.Loop = true
        for _, t in {0, 0.5, 1} do
            local key = Instance.new("Keyframe", seq)
            key.Time = t
            local pose = Instance.new("Pose", key)
            pose.Name = "P0"
            for n = 1, 5 do
                pose = Instance.new("Pose", pose)
                pose.Name, pose.CFrame = "P" .. n, CFrame.Angles(0, 0, t == 0.5 and 0.4 or 0)
            end
        end
        local anim = Instance.new("Animation")
        anim.AnimationId = game:GetService("KeyframeSequenceProvider"):RegisterKeyframeSequence(seq)
        workspace.Rig1.AnimationController.Animator:LoadAnimation(anim):Play(0)
        workspace.Rig2.AnimationController.Animator:LoadAnimation(anim):Play(0)
    "#);
    let changes = [
        "a.P2.Size = Vector3.new(4, 3, 1)",
        "local m = Instance.new('SpecialMesh') m.Scale, m.Parent = Vector3.one * 3, a.P3",
        "game:GetService('PhysicsService'):RegisterCollisionGroup('Own') a.P1.CollisionGroup = 'Own'",
        "a.P4.CanQuery = false",
        "for _, p in b:GetChildren() do if p:IsA('BasePart') then p.CanCollide, p.CanTouch = false, false end end",
        "a.P2.J3.C0 = CFrame.new(0, 2, 0) * CFrame.Angles(0.5, 0, 0)",
        "b.P2.J3.C1 *= CFrame.new(1, 0, 0)",
        "_G.p5 = a.P5 a.P5.Parent = nil",
        "_G.p5.Parent = a.P1",
        "b.P0.Anchored = true",
        "b.P3.CanTouch = true",
        "b:PivotTo(CFrame.new(5, 30, 40))",
        "b.P0.Anchored = false",
        "a.P1.J2.Enabled = false",
        "a.P1.J2.Enabled = true",
        "a.P4.Massless = true",
        "local w = Instance.new('WeldConstraint') w.Part0, w.Part1, w.Parent = _G.p5, b.P5, a",
        "b.P5:Destroy()",
        "a.Parent = game.ReplicatedStorage",
        "a.Parent = workspace",
        "c.P3.Size *= 2",
    ];
    let (mut remembered, mut outdated) = (0, Vec::new());
    let mut look = |game: &mut Game, what: &str| {
        for side in [Side::Server, Side::Client] {
            assert_eq!(game.run_luau(side, "workspace:Raycast(Vector3.new(0, 900, 0), Vector3.zAxis * 40)"), None);
            game.server_front();
            let wrong = game.with_side(side, |rt, _, _| roblox_editor_engine::spatial_grid::misfiled(&rt.lua)).unwrap();
            game.shown_front();
            if !wrong.0.is_empty() {
                outdated.push(format!("{side:?} after {what}: {}", wrong.0.join(", ")));
            }
            remembered = remembered.max(wrong.1);
        }
    };
    let change = |game: &mut Game, side: Side, code: &str| {
        let who = "_G.a = _G.a or workspace.Rig1 _G.b = _G.b or workspace.Rig2 _G.c = _G.c or workspace.Rig3 local a, b, c = _G.a, _G.b, _G.c";
        assert_eq!(game.run_luau(side, &format!("{who} {code}")), None, "{side:?} {code}");
    };
    for code in changes {
        change(&mut game, Side::Server, code);
        look(&mut game, code);
        for _ in 0..7 {
            tick(&mut game, 1);
            look(&mut game, code);
        }
    }
    // (The third is still as it was built on both sides, but for one size.)
    for code in ["c.P2.Size = Vector3.new(6, 1, 1)", "c.P1.J2.C0 = CFrame.new(0, 4, 0)", "c.P0.CanCollide = false"] {
        change(&mut game, Side::Client, code);
        look(&mut game, code);
        tick(&mut game, 1);
        look(&mut game, code);
    }
    let mut seen = [false; 2];
    // (Its own client would walk it back.)
    run(&mut game, Side::Server, "game.Players:GetPlayers()[1].Character.HumanoidRootPart.Anchored = true");
    tick(&mut game, 5);
    for x in [900, 0] {
        run(&mut game, Side::Server, &format!("game.Players:GetPlayers()[1].Character:PivotTo(CFrame.new({x}, 6, 0))"));
        for i in 0..480 {
            tick(&mut game, 1);
            if i % 4 == 0 {
                look(&mut game, "streaming");
            }
        }
        seen[usize::from(x == 0)] = game.run_luau(Side::Client, "assert(workspace:FindFirstChild('Rig3') and workspace.Rig3:FindFirstChild('P3'))").is_none();
    }
    assert_eq!(seen, [false, true], "the body left the client and came back");
    assert!(outdated.is_empty(), "{}", outdated.join("\n"));
    assert!(remembered >= 15, "{remembered} boxes remembered");
}

/// However many queries a step asks, a moved part is filed once for them all,
/// and not at all when nobody asks.
#[test]
fn a_moved_part_is_filed_once_a_step() {
    let filed = || roblox_editor_core::bench::section_total("grid_refiled").1;
    let ask = "for i = 1, 5 do workspace:Raycast(Vector3.new(0, 900, 0), Vector3.zAxis * 40) workspace:GetPartBoundsInRadius(Vector3.new(0, 900, 0), 5) end";
    let mut game = playing();
    run(&mut game, Side::Server, "for i = 1, 40 do part('Loose' .. i, Vector3.one, Vector3.new(i * 5, 3000, 0), false) end");
    tick(&mut game, 5);
    run(&mut game, Side::Server, ask);
    let before = filed();
    run(&mut game, Side::Server, ask);
    assert_eq!(filed(), before, "nothing moved since the last query");
    tick(&mut game, 1);
    let stepped = filed();
    run(&mut game, Side::Server, ask);
    let once = filed() - stepped;
    // (the 40, and the 16 parts of the player's body)
    assert!((40..=56).contains(&once), "{once} filed for 10 queries after a step");
    run(&mut game, Side::Server, ask);
    assert_eq!(filed() - stepped, once, "and nothing again in the same step");
}

/// Eight Actors, each with a VM and a grid of its own, that each move a part
/// and look for everybody's in the same parallel phase.
#[test]
fn several_actors_find_what_each_of_them_moves() {
    let mut game = Game::new(None);
    game.fixed_dt = Some(1.0 / 60.0);
    let sss = game.doc.find_child(game.doc.dom.root_ref(), "ServerScriptService").unwrap();
    for n in 1..=8 {
        let actor = game.doc.dom.insert(sss, InstanceBuilder::new("Actor"));
        game.doc.dom.insert(actor, InstanceBuilder::new("Script").with_property("Source", format!(r#"
            local n, steps, wrong = {n}, 0, 0
            game:GetService("RunService").Heartbeat:ConnectParallel(function()
                local row = workspace:FindFirstChild("Row")
                if not row or #row:GetChildren() < 16 then return end
                for _, x in row:GetChildren() do
                    local at = x.Position
                    local ray = workspace:Raycast(at + Vector3.yAxis * 4, Vector3.yAxis * -8)
                    if not table.find(workspace:GetPartBoundsInRadius(at, 1), x) or not ray or ray.Instance ~= x then wrong += 1 end
                    local from = x:GetAttribute("From")
                    if (at - from).Magnitude > 12 and #workspace:GetPartBoundsInRadius(from, 1) > 0 then wrong += 1 end
                end
                steps += 1
                task.synchronize()
                row["Own" .. n].CFrame += Vector3.new(0.5, 0, 0)
                script:SetAttribute("Steps", steps)
                script:SetAttribute("Wrong", wrong)
            end)
        "#)));
    }
    game.start_play_joined();
    run(&mut game, Side::Server, r#"
        local row = Instance.new("Folder")
        row.Name = "Row"
        for n = 1, 8 do
            part("Own" .. n, Vector3.one * 2, Vector3.new(0, 300, n * 20), true, row)
            part("Falls" .. n, Vector3.one * 2, Vector3.new(-100, 900, n * 20), false, row)
        end
        for _, x in row:GetChildren() do x:SetAttribute("From", x.Position) end
        row.Parent = workspace
    "#);
    tick(&mut game, 90);
    run(&mut game, Side::Server, r#"
        for _, actor in game.ServerScriptService:GetChildren() do
            if actor:IsA("Actor") then
                local steps, wrong = actor.Script:GetAttribute("Steps"), actor.Script:GetAttribute("Wrong")
                assert(steps and steps > 60 and wrong == 0, `{steps} steps, {wrong} wrong`)
            end
        end
    "#);
}
