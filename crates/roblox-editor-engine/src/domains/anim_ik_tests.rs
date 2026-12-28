//! IKControl's documented behaviour, on rigs built by the test place's script.

use crate::runtime::{RunMode, Runtime, World};
use rbx_dom_weak::{types::Variant, ustr, InstanceBuilder};
use roblox_editor_core::doc::Document;

#[test]
fn first_simulation_hook_can_precede_animation_initialization() {
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(Document::new_place(), RunMode::Play));
    rt.bind_globals().unwrap();
    super::step_ik(&rt.lua, 1.0 / 60.0).unwrap();
    rt.leave();
}

/// Rig builders every test script starts with.
const RIGS: &str = r#"
local RunService = game:GetService("RunService")
local IK = Enum.IKControlType
local function near(a, b, e, what)
    assert(math.abs(a - b) <= (e or 0.01), (what or "") .. ": " .. tostring(a) .. " ~= " .. tostring(b))
end
local function at(cf, parent)
    local p = Instance.new("Part"); p.Anchored = true; p.CFrame = cf; p.Parent = parent or workspace
    return p
end
local function rig(name, humanoid)
    local m = Instance.new("Model"); m.Name = name
    local h = Instance.new(humanoid and "Humanoid" or "AnimationController", m)
    Instance.new("Animator", h)
    m.Parent = workspace
    return m, h
end
-- A chain of parts hanging down from an anchored base; parts of `len`
-- studs with their joints at the ends.
local function limb(m, names, len, side)
    local base = at(CFrame.new(side or 0, 10, 0), m); base.Name = "Base"
    local parts, joints, prev = {}, {}, base
    for i, n in names do
        local last = i == #names
        local p = Instance.new("Part"); p.Name = n; p.Parent = m
        local j = Instance.new("Motor6D"); j.Name = n .. "Joint"
        j.Part0, j.Part1 = prev, p
        j.C0 = if i == 1 then CFrame.new() else CFrame.new(0, -len / 2, 0)
        j.C1 = if last then CFrame.new() else CFrame.new(0, len / 2, 0)
        p.CFrame = prev.CFrame * j.C0 * j.C1:Inverse()
        j.Parent = p
        parts[n], joints[n], prev = p, j, p
    end
    return parts, joints
end
local function control(h, root, effector, target, kind, props)
    local ik = Instance.new("IKControl")
    ik.ChainRoot, ik.EndEffector, ik.Target, ik.Type, ik.SmoothTime = root, effector, target, kind, 0
    for k, v in props or {} do ik[k] = v end
    ik.Parent = h
    return ik
end
local function frame(n) for _ = 1, n or 2 do RunService.Heartbeat:Wait() end end
-- World frame of a jointed part from its joints.
local function solved(joints, part)
    for _, j in joints do
        if j.Part1 == part then return solved(joints, j.Part0) * j.C0 * j.Transform * j.C1:Inverse() end
    end
    return part.CFrame
end
local function limit(class, j, props)
    local a0, a1 = Instance.new("Attachment"), Instance.new("Attachment")
    a0.CFrame, a1.CFrame = j.C0 * (props.Turn0 or CFrame.new()), j.C1 * (props.Turn1 or CFrame.new())
    a0.Parent, a1.Parent = j.Part0, j.Part1
    local c = Instance.new(class); c.Attachment0, c.Attachment1 = a0, a1
    for k, v in props do if k ~= "Turn0" and k ~= "Turn1" then c[k] = v end end
    c.Parent = j.Part1
    return c, a0, a1
end
"#;

fn run(source: &str, frames: usize, setup: impl FnOnce(&mut Document)) {
    run_on(crate::runtime::Side::Server, source, frames, setup);
}

fn run_on(side: crate::runtime::Side, source: &str, frames: usize, setup: impl FnOnce(&mut Document)) {
    let mut d = Document::new_place();
    setup(&mut d);
    let parent = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
    let s = d.dom.insert(
        parent,
        InstanceBuilder::new("Script").with_name("Ik").with_property("Source", format!("{RIGS}{source}\nprint('ik-pass')")),
    );
    let rt = Runtime::new().unwrap();
    let mut world = World::new(d, RunMode::Run);
    world.side = side;
    rt.enter(world);
    rt.bind_globals().unwrap();
    rt.run_script(s);
    let rs = {
        let w = rt.world_mut().unwrap();
        w.d().find_child(w.d().dom.root_ref(), "RunService").unwrap()
    };
    let dt = mlua::Value::Number(1.0 / 60.0);
    for _ in 0..frames {
        rt.fire(rs, "PreAnimation", vec![dt.clone()]);
        rt.fire(rs, "Stepped", vec![mlua::Value::Number(0.0), dt.clone()]);
        rt.fire(rs, "PreSimulation", vec![dt.clone()]);
        rt.step(1.0 / 60.0);
        rt.fire(rs, "Heartbeat", vec![dt.clone()]);
    }
    let output = rt.leave().output;
    assert!(output.iter().any(|(_, s)| s.contains("ik-pass")), "{output:?}");
}

fn play(source: &str) {
    run(source, 200, |_| {});
}

fn workspace_enum(d: &mut Document, name: &str, value: u32) {
    let ws = d.workspace().unwrap();
    d.dom.get_by_ref_mut(ws).unwrap().properties.insert(ustr(name), Variant::Enum(rbx_dom_weak::types::Enum::from_u32(value)));
}

/// Stepped's handlers still see the Animator's pose and may change it,
/// PreSimulation's see the solved one (devforum 1999010 #69 and #112,
/// 3987013), in both signal modes.
#[test]
fn solves_between_stepped_and_pre_simulation() {
    for mode in [1, 2] {
        run(
            r#"
local m, h = rig("Order")
local p, j = limb(m, {"A", "B", "C"}, 1)
local tgt = at(CFrame.new(1, 9, 0))
local ik = control(h, p.A, p.C, tgt, IK.Position)
local inStepped, inPre
RunService.Stepped:Connect(function()
    for _, x in j do x.Transform = CFrame.new() end
    inStepped = (solved(j, p.C).Position - tgt.Position).Magnitude
end)
RunService.PreSimulation:Connect(function() inPre = (solved(j, p.C).Position - tgt.Position).Magnitude end)
frame(3)
near(inStepped, math.sqrt(2), 0.01, "Stepped")
near(inPre, 0, 0.01, "PreSimulation")
"#,
            60,
            |d| workspace_enum(d, "SignalBehavior", mode),
        );
    }
}

#[test]
fn needs_an_animator_beside_it() {
    play(r#"
local m, h = rig("Placed", true)
local p, j = limb(m, {"A", "B", "C"}, 1)
local ik = control(m, p.A, p.C, at(CFrame.new(1, 9, 0)), IK.Position)
frame(3)
assert(j.A.Transform == CFrame.new(), "a control in the Model has no effect")
local animator = h.Animator
animator.Parent = nil
ik.Parent = h
frame(3)
assert(j.A.Transform == CFrame.new(), "nor one in a Humanoid without an Animator")
animator.Parent = h
frame(3)
near((solved(j, p.C).Position - ik.Target.Position).Magnitude, 0, 0.01, "with one")
"#);
}

/// A straight limb must not lock, an elbow points back and a knee forward
/// (characters face -Z), however long the control runs.
#[test]
fn elbows_and_knees_bend_their_own_way() {
    play(r#"
for _, side in {"Left", "Right"} do
    for _, limbs in {{"UpperArm", "LowerArm", "Hand", 1}, {"UpperLeg", "LowerLeg", "Foot", -1}} do
        local m, h = rig(side .. limbs[1], true)
        local up, low, tip = side .. limbs[1], side .. limbs[2], side .. limbs[3]
        local p, j = limb(m, {up, low, tip}, 1)
        local tgt = at(CFrame.new(0, 8.6, 0))
        control(h, p[up], p[tip], tgt, IK.Transform)
        for step = 1, 4 do
            frame(1)
            local mid = solved(j, p[low]) * CFrame.new(0, 0.5, 0)
            near((solved(j, p[tip]).Position - tgt.Position).Magnitude, 0, 1e-3, "reached")
            near(mid.Z, limbs[4] * math.sqrt(1 - 0.7 ^ 2), 0.01, tip .. " bend")
            near(mid.X, 0, 0.01, tip .. " sideways")
            -- the hinge turned about the limb's own left-right axis
            near(math.abs(j[low].Transform.RightVector.X), 1, 1e-3, tip .. " hinge")
        end
        -- from a pose bent the wrong way
        j[up].Transform = CFrame.Angles(-limbs[4] * 0.6, 0, 0)
        j[low].Transform = CFrame.Angles(limbs[4] * 1.2, 0, 0)
        frame(1)
        local mid = solved(j, p[low]) * CFrame.new(0, 0.5, 0)
        assert(mid.Z * limbs[4] > 0.5, tip .. " stays bent the wrong way: " .. tostring(mid.Z))
    end
end
"#);
}

#[test]
fn straight_chains_do_not_lock_and_long_ones_reach() {
    play(r#"
local m, h = rig("Straight")
local p, j = limb(m, {"A", "B", "C"}, 1)
local tgt = at(CFrame.new(0, 9, 0))
control(h, p.A, p.C, tgt, IK.Position)
local m2, h2 = rig("Long")
local names = {"A", "B", "C", "D", "E", "F"}
local q, k = limb(m2, names, 1, 20)
local tgt2 = at(CFrame.new(20, 7.5, 0))
control(h2, q.A, q.F, tgt2, IK.Position)
frame(3)
near((solved(j, p.C).Position - tgt.Position).Magnitude, 0, 0.01, "short")
near((solved(k, q.F).Position - tgt2.Position).Magnitude, 0, 0.01, "long")
tgt2.CFrame = CFrame.new(23, 11, 1)
frame(3)
near((solved(k, q.F).Position - tgt2.Position).Magnitude, 0, 0.01, "long, moved")
"#);
}

/// Target and Pole: BasePart, Attachment, Bone and Motor6D.
#[test]
fn every_documented_target_and_pole() {
    play(r#"
local host = at(CFrame.new(0.5, 9, 0.5))
local att = Instance.new("Attachment", host); att.CFrame = CFrame.new(0, 0, 0.2)
local bone = Instance.new("Bone", host); bone.CFrame = CFrame.new(0, 0.1, 0); bone.Transform = CFrame.new(0.3, 0, 0)
local other = at(CFrame.new(0.5, 9.4, 0)); 
local motor = Instance.new("Motor6D"); motor.Part0, motor.Part1 = host, other
motor.C0, motor.C1 = CFrame.new(0, 0.2, -0.5), CFrame.new(0, -0.2, 0); motor.Parent = other
local where = {[host] = host.Position, [att] = att.WorldPosition, [bone] = bone.TransformedWorldCFrame.Position, [motor] = Vector3.new(0.5, 9.2, 0)}
local m, h = rig("Targets")
local p, j = limb(m, {"A", "B", "C"}, 1)
local ik = control(h, p.A, p.C, host, IK.Position)
for t, pos in where do
    ik.Target = t
    frame(2)
    near((solved(j, p.C).Position - pos).Magnitude, 0, 0.01, t.ClassName .. " target")
end
-- Poles: the elbow turns to each.
local pole = at(CFrame.new(5, 9.5, 0))
local a = Instance.new("Attachment", pole); a.WorldPosition = Vector3.new(-5, 9.5, 0)
local b = Instance.new("Bone", pole); b.WorldPosition = Vector3.new(0, 9.5, 5)
local mo = Instance.new("Motor6D"); mo.Part0, mo.Part1 = pole, pole; mo.C1 = CFrame.new(-5, 0, -5); mo.Parent = pole
ik.Target = at(CFrame.new(0, 9, 0))
for _, c in {{pole, Vector3.xAxis}, {a, -Vector3.xAxis}, {b, Vector3.zAxis}, {mo, -Vector3.zAxis}} do
    ik.Pole = c[1]
    frame(2)
    local mid = (solved(j, p.B) * CFrame.new(0, 0.5, 0)).Position - Vector3.new(0, 10, 0)
    near(mid:Dot(c[2]), math.sqrt(0.75), 0.02, c[1].ClassName .. " pole")
    near((solved(j, p.C).Position - ik.Target.Position).Magnitude, 0, 0.01, "still reached")
end
"#);
}

/// Hinge, ball socket and universal limits; the attachments must sit at the
/// joint; Constraint.Enabled and the Model decide too.
#[test]
fn constraints_limit_the_chain() {
    play(r#"
local function arm(name)
    local m, h = rig(name)
    local p, j = limb(m, {"A", "B", "C"}, 1)
    local tgt = at(CFrame.new(0.4, 9, 0.6))
    return p, j, control(h, p.A, p.C, tgt, IK.Position), tgt, m
end
local function miss(j, p, t) return (solved(j, p.C).Position - t.Position).Magnitude end
-- A hinge elbow about X: it reaches, and turns about X only.
do
    local p, j, ik, t = arm("Hinge")
    limit("HingeConstraint", j.B, {})
    frame(3)
    near(miss(j, p, t), 0, 0.01, "hinge reach")
    near(j.B.Transform.RightVector.X, 1, 1e-3, "hinge axis")
end
-- A stiff elbow keeps the hand away, however long it tries.
do
    local p, j, ik, t = arm("Stiff")
    local c = limit("HingeConstraint", j.B, {LimitsEnabled = true, LowerAngle = -10, UpperAngle = 10})
    frame(4)
    local _, angle = j.B.Transform:ToAxisAngle()
    assert(math.deg(angle) <= 10.1, "elbow at " .. math.deg(angle))
    assert(miss(j, p, t) > 0.5, "too near")
    c.Enabled = false
    frame(3)
    near(miss(j, p, t), 0, 0.01, "without the constraint")
end
-- A cone at the shoulder: 20 degrees from straight down.
do
    local p, j, ik, t = arm("Cone")
    local down = CFrame.Angles(0, 0, math.rad(-90))
    limit("BallSocketConstraint", j.A, {LimitsEnabled = true, UpperAngle = 20, Turn0 = down, Turn1 = down})
    t.CFrame = CFrame.new(3, 10, 0)
    frame(4)
    local along = -(solved(j, p.A).UpVector)
    near(math.deg(math.acos(along:Dot(-Vector3.yAxis))), 20, 0.5, "cone")
end
-- Universal: the Y axes stay perpendicular.
do
    local p, j, ik, t = arm("Universal")
    local c, a0, a1 = limit("UniversalConstraint", j.A, {Turn1 = CFrame.Angles(math.rad(90), 0, 0)})
    frame(4)
    local w0 = solved(j, j.A.Part0) * a0.CFrame
    local w1 = solved(j, p.A) * a1.CFrame
    near(w0.UpVector:Dot(w1.UpVector), 0, 0.01, "universal")
end
-- Attachments away from C0 / C1: ignored.
do
    local p, j, ik, t = arm("Away")
    local _, a0 = limit("HingeConstraint", j.B, {LimitsEnabled = true, LowerAngle = -10, UpperAngle = 10})
    a0.Position += Vector3.new(0.4, 0, 0)
    frame(3)
    near(miss(j, p, t), 0, 0.01, "misplaced constraint")
end
-- Outside the control's Model: ignored.
do
    local p, j, ik, t = arm("Outside")
    local c = limit("HingeConstraint", j.B, {LimitsEnabled = true, LowerAngle = -10, UpperAngle = 10})
    c.Parent = workspace
    frame(3)
    near(miss(j, p, t), 0, 0.01, "constraint elsewhere")
end
-- Attachment0 on the lower part: the angle counts the other way.
do
    local p, j, ik, t = arm("Reversed")
    local a0, a1 = Instance.new("Attachment", p.B), Instance.new("Attachment", p.A)
    a0.CFrame, a1.CFrame = j.B.C1, j.B.C0
    local c = Instance.new("HingeConstraint", p.B); c.Attachment0, c.Attachment1 = a0, a1
    c.LimitsEnabled, c.LowerAngle, c.UpperAngle = true, -120, 0
    frame(4)
    local x = j.B.Transform:ToEulerAnglesXYZ()
    assert(x > -0.01 and x < math.rad(120.1), "reversed hinge at " .. math.deg(x))
    near(miss(j, p, t), 0, 0.02, "reversed reach")
end
"#);
}

#[test]
fn constraint_support_can_be_disabled() {
    run(
        r#"
local m, h = rig("Off")
local p, j = limb(m, {"A", "B", "C"}, 1)
limit("HingeConstraint", j.B, {LimitsEnabled = true, LowerAngle = -10, UpperAngle = 10})
local tgt = at(CFrame.new(0.4, 9, 0.6))
control(h, p.A, p.C, tgt, IK.Position)
frame(3)
near((solved(j, p.C).Position - tgt.Position).Magnitude, 0, 0.01, "limits ignored")
"#,
        60,
        |d| workspace_enum(d, "IKControlConstraintSupport", 1),
    );
}

#[test]
fn weight_priority_smoothing_and_offsets() {
    play(r#"
local m, h = rig("Mix")
local p, j = limb(m, {"A", "B", "C"}, 1)
local tgt, tgt2 = at(CFrame.new(1, 9, 0)), at(CFrame.new(-1, 9, 0))
local reset = RunService.Stepped:Connect(function() for _, x in j do x.Transform = CFrame.new() end end)
local ik = control(h, p.A, p.C, tgt, IK.Position)
local function hand() return solved(j, p.C).Position end
local rest = Vector3.new(0, 8, 0)
for _, w in {0, 0.25, 0.5, 1, 7, -3} do
    ik.Weight = w
    frame(2)
    near((hand() - rest:Lerp(tgt.Position, math.clamp(w, 0, 1))).Magnitude, 0, 0.03, "weight " .. w)
end
-- Weight 0 still bends toward the Pole.
ik.Weight, ik.Pole = 0, at(CFrame.new(5, 9, 0))
j.B.C0 = j.B.C0 * CFrame.Angles(1, 0, 0)
frame(2)
assert((solved(j, p.B) * CFrame.new(0, 0.5, 0)).X > 0.3, "pole at weight 0")
j.B.C0 = CFrame.new(0, -0.5, 0); ik.Pole = nil; ik.Weight = 1
-- The higher Priority is solved last and wins.
local second = control(h, p.A, p.C, tgt2, IK.Position, {Priority = 1})
frame(2)
near((hand() - tgt2.Position).Magnitude, 0, 0.01, "priority 1 over 0")
ik.Priority = 2
frame(2)
near((hand() - tgt.Position).Magnitude, 0, 0.01, "priority 2 over 1")
second:Destroy()
-- Offset is in the target's space, EndEffectorOffset in the effector's.
tgt.CFrame *= CFrame.Angles(0, math.rad(90), 0)
ik.Offset = CFrame.new(0, 0, -0.5)
frame(2)
near((hand() - (tgt.CFrame * Vector3.new(0, 0, -0.5))).Magnitude, 0, 0.01, "Offset")
ik.Offset, ik.EndEffectorOffset, ik.Type = CFrame.new(), CFrame.new(0, -0.3, 0), IK.Transform
frame(2)
near((solved(j, p.C) * Vector3.new(0, -0.3, 0) - tgt.Position).Magnitude, 0, 0.01, "EndEffectorOffset")
near(solved(j, p.C).LookVector:Dot(tgt.CFrame.LookVector), 1, 1e-3, "rotation")
-- LookAt turns -Z, or the offset's -Z, to the target.
ik.Type, ik.EndEffectorOffset = IK.LookAt, CFrame.Angles(0, math.rad(90), 0)
tgt.CFrame = CFrame.new(5, 12, 4)
frame(2)
local e = solved(j, p.C) * ik.EndEffectorOffset
near(e.LookVector:Dot((tgt.Position - e.Position).Unit), 1, 1e-3, "LookAt")
-- Smoothing: near, not there, after one frame; there in the end.
ik.EndEffectorOffset, ik.Type, ik.SmoothTime = CFrame.new(), IK.Position, 0.05
tgt.CFrame = CFrame.new(1, 9, 0)
frame(30)
tgt.CFrame = CFrame.new(-1, 9, 0)
frame(1)
local x = hand().X
assert(x < 0.99 and x > -0.9, "one smoothed frame: " .. x)
frame(20)
near((hand() - tgt.Position).Magnitude, 0, 0.02, "settled")
ik.Enabled = false
frame(2)
near((hand() - rest).Magnitude, 0, 1e-3, "disabled")
"#);
}

/// R6: one joint per limb. The limb points at the target; Transform only
/// turns.
#[test]
fn r6_single_joint_limbs() {
    play(r#"
local m, h = rig("R6", true)
local torso = at(CFrame.new(0, 3, 0), m); torso.Name = "Torso"
local arm = Instance.new("Part"); arm.Name = "Right Arm"; arm.Parent = m
local j = Instance.new("Motor6D"); j.Part0, j.Part1 = torso, arm
j.C0 = CFrame.new(1, 0.5, 0) * CFrame.Angles(0, math.rad(90), 0)
j.C1 = CFrame.new(-0.5, 0.5, 0) * CFrame.Angles(0, math.rad(90), 0)
arm.CFrame = torso.CFrame * j.C0 * j.C1:Inverse()
j.Parent = torso
local grip = Instance.new("Attachment", arm); grip.Position = Vector3.new(-0.5, -1, 0)
local tgt = at(CFrame.new(4, 5, -3))
local ik = control(h, arm, grip, tgt, IK.Position)
frame(3)
local shoulder = (torso.CFrame * j.C0).Position
local hand = solved({j}, arm) * grip.Position
near((hand - shoulder).Unit:Dot((tgt.Position - shoulder).Unit), 1, 1e-3, "points at the target")
near(ik:GetChainCount(), 0, 0, "no segment")
"#);
}

/// Workspace.ClientAnimatorThrottling Enabled on a client: rigs far from the
/// camera skip evaluations and say so, near ones and those with
/// Animator.PreferLodEnabled off don't, and a throttled rig's IK rests too.
#[test]
fn far_animators_are_throttled_on_a_client() {
    super::anim_tracks::set_camera_pos(glam::Vec3::ZERO);
    let source = r#"
local KSP = game:GetService("KeyframeSequenceProvider")
local seq = Instance.new("KeyframeSequence")
for i, t in { 0, 1 } do
    local k = Instance.new("Keyframe"); k.Time = t
    local base = Instance.new("Pose"); base.Name = "Base"; base.Weight = 0; base.Parent = k
    local up = Instance.new("Pose"); up.Name = "Upper"; up.CFrame = CFrame.Angles(i - 1, 0, 0); up.Parent = base
    k.Parent = seq
end
local clip = Instance.new("Animation"); clip.AnimationId = KSP:RegisterKeyframeSequence(seq)
local function build(name, x, lod)
    local m, h = rig(name, true)
    local parts, joints = limb(m, { "Upper", "Lower" }, 2, x)
    local root = at(CFrame.new(x, 10, 0), m); root.Name = "HumanoidRootPart"
    local a = h.Animator
    assert(a.PreferLodEnabled == true)
    a.PreferLodEnabled = lod
    local track = a:LoadAnimation(clip); track.Looped = true; track:Play(0)
    return { a = a, j = joints.Upper, changes = 0, skipped = 0 }
end
local near, far, kept = build("Near", 10, true), build("Far", 300, true), build("Kept", 300, false)
frame(6)
for _ = 1, 24 do
    for _, r in { near, far, kept } do
        local now = r.j.Transform
        if r.last and r.last ~= now then r.changes += 1 end
        r.last = now
        if r.a.EvaluationThrottled then r.skipped += 1 end
    end
    frame(1)
end
for _, r in { near, kept } do
    assert(r.skipped == 0 and r.changes >= 22, `{r.skipped} {r.changes}`)
end
if MODE == 2 then
    assert(far.skipped >= 18 and far.changes >= 2 and far.changes <= 6, `{far.skipped} {far.changes}`)
else
    assert(far.skipped == 0 and far.changes >= 22, `{far.skipped} {far.changes}`)
end
"#;
    for mode in [0, 1, 2] {
        let source = format!("local MODE = {mode}\n{source}");
        run_on(crate::runtime::Side::Client, &source, 80, |d| workspace_enum(d, "ClientAnimatorThrottling", mode));
    }
    // (a server evaluates every one)
    run(&format!("local MODE = 0\n{source}"), 80, |d| workspace_enum(d, "ClientAnimatorThrottling", 2));
}
