//! Every node kind of an Animation Graph, by the behaviour that the page of
//! Enum.AnimationNodeType documents. Clips move the shared joint by 4 studs
//! per second from their offset.

use super::{marker_probe, probe};

const SETUP: &str = r#"
local function clip(offset, side)
    return node(kind.ClipNode, sequence(offset, side, 0, nil))
end
local function once(offset)
    local n = clip(offset)
    n:SetAttribute("PlayMode", Enum.AnimationNodePlayMode.OnceAndHold)
    return n
end
local function pin(dst, name, src, attributes)
    local v = wire(dst, name, src)
    for key, value in attributes or {} do v:SetAttribute(key, value) end
    return v
end
local function set(n, attributes)
    for key, value in attributes do n:SetAttribute(key, value) end
    top.Value = n
    return n
end
"#;

fn nodes(code: &str) {
    probe(&format!("{SETUP}\n{code}"));
}

#[test]
fn select_follows_a_text_parameter_and_blends() {
    nodes(
        r#"
graph:SetAttribute("Mode", "Idle")
local n = set(node(kind.SelectNode), {Selection = "param::Mode", DefaultTransitionDuration = 0.5})
pin(n, "Aim", clip(8))
pin(n, "Idle", base)
pin(n, "Sit", clip(20), {TransitionOverrideDuration = 0})
local t = load()
t:Play(0)
step(0.25, 1)
t:SetParameter("Mode", "Aim")
step(0.25, 5.5) -- half of 2, half of 9
step(0.25, 10)
t:SetParameter("Mode", "Nobody") -- an unknown name changes nothing
step(0.125, 10.5)
t:SetParameter("Mode", "Sit")
step(0.25, 21)
"#,
    );
}

#[test]
fn an_interrupted_blend_goes_on_from_the_visible_pose() {
    nodes(
        r#"
graph:SetAttribute("Mode", "A")
graph:SetAttribute("Rate", 0)
local n = set(node(kind.SelectNode), {Selection = "param::Mode", DefaultTransitionDuration = 1})
for name, offset in {A = 0, B = 8, C = 16} do
    local c = clip(offset)
    c:SetAttribute("Speed", 0)
    pin(n, name, c)
end
local t = load()
t:Play(0)
step(0.1, 0)
t:SetParameter("Mode", "B")
step(0.5, 4)
t:SetParameter("Mode", "C")
step(0.001, 4.02) -- no jump
step(0.249, 8.5) -- A to B stands at 6, a quarter of the way to 16
t:SetParameter("Mode", "B") -- turns back without a jump
step(0, 8.5)
"#,
    );
}

#[test]
fn priority_select_takes_the_first_true_trigger_and_respects_the_rules() {
    nodes(
        r#"
for name, value in {Hit = false, Jump = false, Yield = false} do graph:SetAttribute(name, value) end
local n = set(node(kind.PrioritySelectNode), {DefaultTransitionDuration = 0})
pin(n, "1Hit", clip(20), {Trigger = "param::Hit"})
local jump = pin(n, "2Jump", once(8), {Trigger = "param::Jump",
    TransitionOverrideInterruptible = Enum.AnimationNodeInterruptible.Finished})
pin(n, "3Idle", base, {Trigger = true})
local t = load()
t:Play(0)
step(0.25, 1)
t:SetParameter("Jump", true)
step(0.25, 9)
t:SetParameter("Hit", true)
step(0.25, 10) -- the jump has to finish first
step(0.5, 12)
step(0.01, 12) -- a clip finishes when it passes its end
step(0.25, 21)
t:SetParameter("Hit", false)
t:SetParameter("Jump", false)
step(0.25, 1)
t:Stop(0)
jump:SetAttribute("TransitionOverrideInterruptible", Enum.AnimationNodeInterruptible.Trigger)
jump:SetAttribute("InterruptibleTrigger", "param::Yield")
local u = load()
u:SetParameter("Jump", true)
u:Play(0)
step(0.25, 9)
u:SetParameter("Hit", true)
step(0.25, 10)
u:SetParameter("Yield", true)
step(0.25, 21)
"#,
    );
}

#[test]
fn sequence_plays_in_pin_order_and_stops_after_its_loops() {
    nodes(
        r#"
local n = set(node(kind.SequenceNode), {LoopCount = 2, DefaultTransitionDuration = 0})
pin(n, "First", clip(0)) -- loops by itself, so one loop counts
pin(n, "Last", once(8))
n:SetOrderedInputPinNames({"First", "Last"})
local t = load()
t:Play(0)
step(0.75, 3)
step(0.25, 8)
step(0.5, 10)
step(0.5, 12)
step(0.01, 0) -- the second round
step(0.5, 2)
step(0.5, 8)
step(1, 12)
step(5, 12) -- holds the end of its last input
"#,
    );
}

#[test]
fn sequence_waits_for_a_trigger_or_starts_early() {
    nodes(
        r#"
graph:SetAttribute("Go", false)
local n = set(node(kind.SequenceNode), {DefaultTransitionDuration = 0.5,
    DefaultTransitionWhen = Enum.AnimationNodeTransitionWhen.BeforeFinished})
pin(n, "A", clip(0), {TransitionOverrideWaitFor = Enum.AnimationNodeWaitFor.Trigger, WaitForTrigger = "param::Go"})
pin(n, "B", clip(8))
local t = load()
t:Play(0)
step(1.25, 1)
t:SetParameter("Go", true)
step(0.25, 5.5) -- half of A at 2, half of B at 9
t:SetParameter("Go", false)
step(0.25, 10) -- half a second of B is left: the blend to A begins
step(0.25, 6) -- half of 11, half of 1
step(0.25, 2)
"#,
    );
}

#[test]
fn random_sequence_is_stable_for_a_seed_and_uses_the_weights() {
    nodes(
        r#"
local n = set(node(kind.RandomSequenceNode), {Seed = 7, DefaultTransitionDuration = 0})
for i = 0, 3 do pin(n, "Clip" .. i, clip(100*i), {Weight = if i == 3 then 0 else 1}) end
local function order(track)
    local list = {}
    track:Play(0)
    animator:StepAnimations(0.5)
    for i = 1, 40 do
        table.insert(list, math.round(shared.Transform.X/100))
        animator:StepAnimations(1)
    end
    track:Stop(0)
    animator:StepAnimations(0)
    return list
end
local first, second = order(load()), order(load())
local seen = {}
for i, value in first do
    assert(value == second[i], "a seed gives one order")
    assert(value ~= first[i - 1], "another input each time")
    seen[value] = true
end
assert(seen[0] and seen[1] and seen[2] and not seen[3], "weight 0 never plays")
n:SetAttribute("PlayCount", 1)
local t = load()
t:Play(0)
animator:StepAnimations(0.5)
local held = shared.Transform.X
animator:StepAnimations(3)
near(shared.Transform.X, held) -- the last input keeps looping
"#,
    );
}

#[test]
fn blend_1d_interpolates_extrapolates_and_keeps_one_phase() {
    nodes(
        r#"
graph:SetAttribute("Speed", 0)
local walk, run = clip(0), clip(8)
run:SetAttribute("Speed", 2) -- half as long
local n = set(node(kind.Blend1DNode), {Position = "param::Speed"})
pin(n, "Run", run, {Position = 20})
pin(n, "Walk", walk, {Position = 10})
local t = load()
t:SetParameter("Speed", 10)
t:Play(0)
step(0.25, 1)
t:SetParameter("Speed", 15)
-- One virtual cycle is 0.75 s: both go on from phase 0.25 by a third.
step(0.25, 4 + 4*(0.25 + 1/3))
t:SetParameter("Speed", 20)
step(0, 8 + 4*(0.25 + 1/3))
t:Stop(0)
n:SetAttribute("PhaseSync", Enum.AnimationNodePhaseSync.Unsynced)
local u = load()
u:SetParameter("Speed", 15)
u:Play(0)
step(0.25, 5.5) -- 1 and 10
u:SetParameter("Speed", 5) -- half a span below the first input
step(0, 1 - 4.5)
"#,
    );
}

#[test]
fn blend_2d_gives_each_point_its_own_clip() {
    nodes(
        r#"
graph:SetAttribute("X", 0)
graph:SetAttribute("Y", 0)
local n = set(node(kind.Blend2DNode), {X = "param::X", Y = "param::Y"})
local points = {{0, 0, 0}, {1, 0, 1}, {-1, 0, 2}, {0, 1, 4}, {0, -1, 8}}
for i, p in points do
    local c = clip(p[3])
    c:SetAttribute("Speed", 0)
    pin(n, "P" .. i, c, {X = p[1], Y = p[2]})
end
local function at(track, x, y)
    track:SetParameter("X", x)
    track:SetParameter("Y", y)
    animator:StepAnimations(0.01)
    return shared.Transform.X
end
local t = load()
t:Play(0)
for _, p in points do near(at(t, p[1], p[2]), p[3]) end
near(at(t, 0.5, 0), 0.5)
near(at(t, 5, 0), 1) -- does not run away outside
local last = at(t, 1, 0)
for i = 1, 640 do -- once around without a jump
    local a = i*math.pi/320
    local now = at(t, math.cos(a), math.sin(a))
    assert(math.abs(now - last) < 0.08, ("jump of %g at %d"):format(now - last, i))
    last = now
end
t:Stop(0)
n:SetAttribute("InputMode", Enum.AnimationNodeBlend2DInputMode.Polar)
for i, p in points do
    local v = n["P" .. i]
    v:SetAttribute("X", math.atan2(p[1], p[2]))
    v:SetAttribute("Y", math.sqrt(p[1]^2 + p[2]^2))
end
local u = load()
u:Play(0)
for _, p in points do near(at(u, math.atan2(p[1], p[2]), math.sqrt(p[1]^2 + p[2]^2)), p[3]) end
near(at(u, 0, 0.5), 2)
near(at(u, math.pi/2 + 2*math.pi, 1), 1)
"#,
    );
}

#[test]
fn a_mask_reveals_the_base_and_can_be_inverted_shared_and_faded() {
    nodes(
        r#"
graph:SetAttribute("Much", 1)
local mask = node(kind.MaskNode)
wire(mask, "Pose", clip(8, "Right"))
local weights = wire(mask, "Mask", nil)
weights:SetAttribute("Shared", 0.5)
mask:SetAttribute("Weight", "param::Much")
ow.Value = mask
base:SetAttribute("AnimationId", sequence(0, "Right", 0, nil))
local t = load()
t:Play(0)
step(0.25, 5) -- half of 1, half of 9
near(right.Transform.X, 3) -- not named: only the base
t:SetParameter("Much", 0.5)
step(0, 3)
t:Stop(0)
mask:SetAttribute("Invert", true)
local other = Instance.new("Configuration")
other:SetAttribute("Shared", 1)
weights.Value = other
local u = load()
u:Play(0)
step(0.25, 1)
near(right.Transform.X, 11)
u:Stop(0)
-- What a mask leaves out shows the track below it.
mask:SetAttribute("Invert", false)
other:SetAttribute("Shared", 0.25)
top.Value = mask
local below = animator:LoadAnimation((function()
    local a = Instance.new("Animation")
    a.AnimationId = sequence(20, nil, 0, nil)
    return a
end)())
below:Play(0)
local v = load()
v:Play(0)
step(0.25, 0.25*9 + 0.75*21)
"#,
    );
}

#[test]
fn one_shot_blends_in_holds_blends_out_and_answers_its_switches() {
    nodes(
        r#"
for name, value in {Fire = false, Stop = false} do graph:SetAttribute(name, value) end
local n = set(node(kind.OneShotNode), {Trigger = "param::Fire", Cancel = "param::Stop",
    TransitionInDuration = 0.25, TransitionOutDuration = 0.25})
base:SetAttribute("Speed", 0)
local shot = clip(8)
shot:SetAttribute("PlayMode", Enum.AnimationNodePlayMode.OnceAndHold)
pin(n, "Base", base)
pin(n, "OneShot", shot)
local t = load()
t:Play(0)
step(0.5, 0)
t:SetParameter("Fire", true)
step(0.125, 4.25)
step(0.375, 10)
t:SetParameter("Fire", false)
step(0.5, 12)
step(0.01, 12)
step(0.125, 6)
step(0.125, 0)
t:SetParameter("Fire", true) -- a new edge
step(0.5, 10)
t:SetParameter("Fire", false)
step(0, 10)
t:SetParameter("Fire", true) -- restarts at the top
step(0.25, 9)
t:SetParameter("Stop", true)
step(0.125, 9.5/2)
step(0.125, 0)
t:Stop(0)
n:SetAttribute("Interruptible", false)
n:SetAttribute("BlendMode", Enum.AnimationNodeBlendMode.Subtract)
n:SetAttribute("TransitionOutWhen", Enum.AnimationNodeTransitionWhen.BeforeFinished)
local u = load()
u:SetParameter("Fire", true)
u:Play(0)
step(0.5, -10)
u:SetParameter("Fire", false)
step(0, -10)
u:SetParameter("Fire", true) -- ignored while it plays
step(0.25, -11)
step(0.125, -11.5/2)
step(0.125, 0)
"#,
    );
}

#[test]
fn composite_folds_its_layers_in_pin_order() {
    nodes(
        r#"
local n = set(node(kind.CompositeNode), {})
pin(n, "Base", base)
pin(n, "L1", clip(8), {Weight = 0.5})
pin(n, "L2", clip(20), {Weight = 1.5, BlendMode = Enum.AnimationNodeBlendMode.Add})
n:SetOrderedInputPinNames({"Base", "L1", "L2"})
local t = load()
t:Play(0)
step(0.25, 5 + 21) -- the weight stops at one
t:Stop(0)
n.L2:SetAttribute("Extrapolate", true)
local u = load()
u:Play(0)
step(0.25, 5 + 31.5)
u:Stop(0)
n.Base:Destroy()
n.L2:Destroy()
local v = load()
v:Play(0)
step(0.25, 4.5) -- over the rest pose
"#,
    );
}

#[test]
fn only_the_heaviest_input_of_a_blend_and_an_active_shot_are_heard() {
    marker_probe(&format!(
        "{SETUP}\n{}",
        r#"
graph:SetAttribute("Speed", 0.4)
local n = set(node(kind.Blend1DNode), {Position = "param::Speed"})
pin(n, "A", base, {Position = 0})
pin(n, "B", overlay, {Position = 1})
local t = load()
local advance = watch(t)
t:Play(0)
advance(0.25, "a1")
t:SetParameter("Speed", 0.6)
advance(0.375, "b2")
t:Stop(0)
advance(0, "stopped")
graph:SetAttribute("Fire", false)
local shot = set(node(kind.OneShotNode), {Trigger = "param::Fire"})
pin(shot, "Base", base)
pin(shot, "OneShot", overlay)
local u = load()
advance = watch(u)
u:Play(0)
advance(0.25, "a1")
u:SetParameter("Fire", true)
advance(0.125, "b1")
"#
    ));
}

#[test]
fn a_graph_beyond_a_hard_limit_does_not_load() {
    nodes(
        r#"
local n = set(node(kind.Blend2DNode), {})
for i = 1, 32 do pin(n, "P" .. i, if i == 1 then base else nil) end
local function plays(expected)
    local t = load()
    shared.Transform = CFrame.new(27, 0, 0)
    t:Play(0)
    step(0.25, expected)
    t:Stop(0)
end
plays(1)
pin(n, "One too many", nil)
plays(27)
local sm = set(node(kind.StateMachineNode), {})
pin(sm, "S1", base)
for i = 1, 9 do
    if i == 9 then plays(1) end
    local tr = Instance.new("StateMachineTransitionDefinition", sm)
    tr.From, tr.To = base, base
end
plays(27)
"#,
    );
}

#[test]
fn expressions_know_the_documented_language() {
    nodes(
        r#"
graph:SetAttribute("V", Vector3.new(3, 4, 0))
graph:SetAttribute("Name", "Run")
graph:SetAttribute("Frame", CFrame.new(1, 2, 3))
graph:SetAttribute("On", true)
top.Value = base
local source = Instance.new("AnimationValueNodeDefinition", graph)
source.NodeType = Enum.AnimationValueNodeType.Expression
wire(base, "Speed", Instance.new("AnimationValueOutputDefinition", source))
for text, expected in {
    ["V.Magnitude"] = 5,
    ["Vector2.new(6, 8).Magnitude / 2"] = 5,
    ["(V + Vector3.new(0, 0, 12)).Magnitude"] = 13,
    ["(Frame * Vector3.new(1, 0, 0)).X"] = 2,
    ["if Name == 'Run' then 3 elseif On then 2 else 1"] = 3,
    ["if Name .. 'ning' == \"Running\" then 1.5 else 0"] = 1.5,
    ["On and 2 or 1"] = 2,
    ["7 // 2 + 7 % 4 - 2 ^ 2"] = 2,
    ["-2 ^ 2 + 6"] = 2,
    ["math.sqrt(16) + math.sign(-3) + math.max(1, 2, 0)"] = 5,
    ["math.map(5, 0, 10, 0, 4)"] = 2,
    ["math.modf(2.75)"] = 2,
    ["local a = V.X\nlocal b = V.Y\nreturn a + b"] = 7,
    ["local a = 1\nif On then\n  return a + 1\nelse\n  return 9\nend"] = 2,
    ["return 1"] = 1,
    ["0x2"] = 2,
    ["2e0 -- twice"] = 2,
} do
    source:SetAttribute("Expression", text)
    local t = load()
    t:Play(0)
    animator:StepAnimations(0.0625)
    local got = shared.Transform.X / 0.25
    assert(math.abs(got - expected) < 0.01, ("%s: %g, not %g"):format(text, got, expected))
    t:Stop(0)
    animator:StepAnimations(0)
end
"#,
    );
}

#[test]
fn an_observer_takes_the_servers_state_but_not_its_jitter() {
    nodes(
        r#"
graph:SetAttribute("Go", false)
local sm = set(node(kind.StateMachineNode), {})
local other = clip(8)
wire(sm, "Idle", base)
wire(sm, "Run", other)
wire(sm, "EntryState", base)
local tr = Instance.new("StateMachineTransitionDefinition", sm)
tr.From, tr.To = base, other
tr:SetAttribute("WaitFor", Enum.AnimationNodeWaitFor.Trigger)
tr:SetAttribute("Expression", "Go")
tr:SetAttribute("Duration", 0.5)
local server = load()
server:SetParameter("Go", true)
server:Play(0)
step(0.25, 5) -- halfway: 1 and 9
server:Stop(0)
local observer = load()
observer:Play(0)
step(0.25, 1)
assert(sync(server, observer, 1) > 0)
step(0, 1) -- a state that is cut short changes nothing
local bytes = sync(server, observer)
assert(bytes <= 64, "a small graph has a small state, not " .. bytes)
step(0, 5)
step(0.25, 10) -- the blend goes on here
observer:Stop(0)
-- A clock that is a little ahead stays where it is.
local a, b = load(), load()
a:Play(0)
step(0.25, 1)
a:Stop(0)
b:Play(0)
step(0.35, 1.4)
sync(a, b)
step(0, 1.4)
step(0.2, 2.2)
sync(a, b)
step(0, 1)
"#,
    );
}

#[test]
fn a_graph_moves_the_bones_of_a_skinned_rig() {
    nodes(
        r#"
shared.Parent:Destroy()
left.Parent:Destroy()
right.Parent:Destroy()
local rig = Instance.new("MeshPart", model)
rig.Name = "Root" -- a pose finds a bone by the names of the bone and its parent
root:Destroy()
local first = Instance.new("Bone", rig)
first.Name = "Shared"
local second = Instance.new("Bone", rig)
second.Name = "Left"
local n = set(node(kind.Blend1DNode), {Position = 0.5})
pin(n, "Near", base, {Position = 0})
pin(n, "Far", clip(8), {Position = 1})
local t = load()
t:Play(0)
animator:StepAnimations(0.25)
near(first.Transform.X, 5)
near(second.Transform.X, 1.5) -- the near clip alone moves it, at half weight
"#,
    );
}

#[test]
fn a_vector_parameter_drives_an_expression() {
    nodes(
        r#"
graph:SetAttribute("Velocity", Vector3.zero)
local function value(code)
    local n = Instance.new("AnimationValueNodeDefinition", graph)
    n.NodeType = Enum.AnimationValueNodeType.Expression
    n:SetAttribute("Expression", code)
    return n
end
local n = set(node(kind.Blend1DNode), {})
pin(n, "Near", base, {Position = 0})
pin(n, "Far", clip(8), {Position = 1})
local speed = value("math.clamp(Velocity.Magnitude / 10, 0, 1)")
wire(n, "Position", Instance.new("AnimationValueOutputDefinition", speed))
local t = load()
t:Play(0)
step(0.25, 1)
t:SetParameter("Velocity", Vector3.new(3, 0, 4))
step(0, 5)
assert(t:GetParameter("Velocity") == Vector3.new(3, 0, 4))
"#,
    );
}

#[test]
fn scripts_name_nodes_and_transitions() {
    nodes(
        r#"
for class, key in {
    AnimationNodeDefinition = "NodeId",
    AnimationValueNodeDefinition = "NodeId",
    StateMachineTransitionDefinition = "TransitionId",
} do
    local n = Instance.new(class)
    assert(n[key] == "")
    n[key] = "{0C7F6A3E-0000-4000-8000-000000000001}"
    assert(n:Clone()[key] == "{0C7F6A3E-0000-4000-8000-000000000001}")
end
"#,
    );
}

/// A clip that carries its root `studs` to the front in one cycle.
const TRAVEL: &str = r#"
local function travel(studs, seconds)
    local seq = Instance.new("KeyframeSequence")
    seq.Loop = true
    for i = 0, 1 do
        local k = Instance.new("Keyframe", seq)
        k.Time = i * (seconds or 1)
        local p = Instance.new("Pose", k)
        p.Name, p.CFrame = "HumanoidRootPart", CFrame.new(0, 0, -studs * i)
    end
    return provider:RegisterAnimationClip(seq)
end
local function moves(dt, z, weight)
    animator:StepAnimations(dt)
    near(-animator.RootMotion.Position.Z, z)
    near(animator.RootMotionWeight, weight or 1)
end
"#;

#[test]
fn a_blend_moves_the_root_by_its_weights_and_across_the_loop() {
    nodes(&format!(
        "{TRAVEL}{}",
        r#"
graph:SetAttribute("Speed", 0.25)
local n = set(node(kind.Blend1DNode), {Position = "param::Speed"})
pin(n, "Walk", node(kind.ClipNode, travel(4)), {Position = 0})
pin(n, "Run", node(kind.ClipNode, travel(12)), {Position = 1})
local t = load()
t:Play(0)
for _ = 1, 9 do moves(0.125, 0.125 * 6) end -- also in the update that starts anew
t:SetParameter("Speed", 1)
moves(0.125, 0.125 * 12)
t:AdjustSpeed(0)
moves(0.125, 0)
t:AdjustSpeed(-1)
moves(0.125, -0.125 * 12)
"#
    ));
}

#[test]
fn catching_up_with_a_blend_does_not_move_the_root() {
    nodes(&format!(
        "{TRAVEL}{}",
        r#"
graph:SetAttribute("Speed", 0)
local n = set(node(kind.Blend1DNode), {Position = "param::Speed"})
pin(n, "Walk", node(kind.ClipNode, travel(4)), {Position = 0})
pin(n, "Run", node(kind.ClipNode, travel(12)), {Position = 1})
local t = load()
t:Play(0)
for _ = 1, 4 do moves(0.125, 0.5) end
-- The run was silent for half a cycle and joins in the middle of its own.
t:SetParameter("Speed", 0.5)
moves(0.125, 1)
"#
    ));
}

#[test]
fn trims_layers_and_masks_shape_the_way_of_the_root() {
    nodes(&format!(
        "{TRAVEL}{}",
        r#"
local walk = node(kind.ClipNode, travel(8))
set(walk, {Trim = true, TrimStart = 0.25, TrimEnd = 0.75})
local wave = clip(8) -- has no root of its own
local n = set(node(kind.OverNode), {})
pin(n, "Base", walk)
pin(n, "Over", wave)
local t = load()
t:Play(0)
for _ = 1, 9 do moves(0.125, 1) end
"#
    ));
}
