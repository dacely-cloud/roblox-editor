use crate::runtime::{RunMode, Runtime, Side, World};
use roblox_editor_core::doc::Document;
use rbx_dom_weak::types::{Attributes, Variant};
use rbx_dom_weak::{InstanceBuilder, WeakDom};

fn run(source: &str) {
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(Document::new_place(), RunMode::Run));
    rt.bind_globals().unwrap();
    rt.lua.load(source).exec().unwrap();
}

/// Two sides register in different order, hold children in different order
/// and write defaults out or not: one content, one ID.
#[test]
fn a_clip_has_the_id_of_what_it_holds() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local function clip(x, back, spelled)
    local seq = Instance.new("KeyframeSequence")
    seq.Name = "Step"
    for n = 0, 3 do
        local key = Instance.new("Keyframe", seq)
        key.Time = if back then 3 - n else n
        local pose = Instance.new("Pose", key)
        pose.Name = "Root"
        pose.CFrame = CFrame.new(x * key.Time, 0, 0)
        if spelled then pose.Weight = 1; key.Name = "Keyframe" end
    end
    return seq
end
local id = provider:RegisterAnimationClip(clip(1))
assert(string.match(id, "^rbxtemp://clip/%l+$"), id)
local other = provider:RegisterAnimationClip(clip(2))
assert(other ~= id)
assert(provider:RegisterAnimationClip(clip(1, true, true)) == id)
assert(provider:RegisterAnimationClip(clip(1):Clone()) == id)
local short = clip(1)
short.Loop = not short.Loop
assert(provider:RegisterAnimationClip(short) ~= id)
local told = clip(1)
told:SetAttribute("Distance", 4)
assert(provider:RegisterAnimationClip(told) ~= id)
"#);
}

/// A script stores the text of an attribute as another type than a file does.
#[test]
fn a_text_has_one_id_from_a_script_and_from_a_file() {
    let id = |text: Variant| {
        let all = Attributes::new().with("Path", text);
        let dom = WeakDom::new(InstanceBuilder::new("KeyframeSequence").with_property("Attributes", all));
        super::letters(&dom, dom.root_ref()).unwrap().0
    };
    for text in ["", "Moves.Walk"] {
        assert_eq!(id(Variant::String(text.into())), id(Variant::BinaryString(text.as_bytes().to_vec().into())));
    }
    assert_ne!(id(Variant::String("Walk".into())), id(Variant::String("Run".into())));
}

/// A graph is its wires too, which only references tell.
#[test]
fn a_graph_wired_in_another_way_has_another_id() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local function graph(to)
    local g = Instance.new("AnimationGraphDefinition")
    local nodes = {}
    for _, name in {"Walk", "Run", "Out"} do
        nodes[name] = Instance.new("AnimationNodeDefinition", g)
        nodes[name].Name = name
    end
    local wire = Instance.new("ObjectValue", nodes.Out)
    wire.Value = nodes[to]
    return g
end
local walk = provider:RegisterAnimationClip(graph("Walk"))
assert(provider:RegisterAnimationClip(graph("Run")) ~= walk)
assert(provider:RegisterAnimationClip(graph("Walk"):Clone()) == walk)
"#);
}

/// The state machine's first pin must survive clip registration, cloning
/// and release of the original graph. Changing only that pin changes playback.
#[test]
fn registration_preserves_entry_pin_and_distinguishes_start_states() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local graph = Instance.new("AnimationGraphDefinition")
local machine = Instance.new("AnimationNodeDefinition", graph)
machine.Name = "Body"
machine.NodeType = Enum.AnimationNodeType.StateMachineNode
for _, name in {"Idle", "Run"} do
    Instance.new("ObjectValue", machine).Name = name
end
machine:SetAttribute("EntryState", machine.Run)
local run = provider:RegisterAnimationClip(graph)
assert(provider:RegisterAnimationClip(graph:Clone()) == run)
machine:SetAttribute("EntryState", machine.Idle)
local idle = provider:RegisterAnimationClip(graph)
assert(idle ~= run)
graph:Destroy()
for id, name in {[run] = "Run", [idle] = "Idle"} do
    local copy = provider:GetAnimationClipAsync(id)
    assert(copy.Body:GetAttribute("EntryState"):Get() == copy.Body[name])
end
"#);
}

/// An ID keeps the clip that was registered under it, whatever a script does
/// to its own afterwards. The changed clip has an ID of its own.
#[test]
fn an_id_keeps_its_clip_when_a_script_changes_its_own() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local model = Instance.new("Model", workspace)
local animator = Instance.new("Animator", Instance.new("AnimationController", model))
local function clip()
    local seq = Instance.new("KeyframeSequence")
    for n = 0, 1 do Instance.new("Pose", (function() local key = Instance.new("Keyframe", seq) key.Time = n return key end)()).Name = "Root" end
    return seq
end
local function length(id)
    local a = Instance.new("Animation")
    a.AnimationId = id
    return animator:LoadAnimation(a).Length
end
local first = clip()
local id = provider:RegisterAnimationClip(first)
for _, key in first:GetChildren() do key.Time *= 5 end
local changed = provider:RegisterAnimationClip(first)
assert(changed ~= id)
assert(length(changed) == 5)
assert(length(id) == 1)
provider:GetAnimationClipAsync(id):ClearAllChildren()
first:Destroy()
assert(length(changed) == 5)
assert(#provider:GetAnimationClipAsync(id):GetChildren() == 2)
assert(provider:RegisterAnimationClip(clip()) == id)
"#);
}

/// The wire rounds turns. What a client got has the ID of the server's clip.
#[test]
fn turns_as_the_wire_rounds_them_keep_the_id() {
    use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
    let bytes = |c: &CFrame| {
        let mut out = Vec::new();
        super::value(&mut out, &Variant::CFrame(*c), None, &mut false);
        out
    };
    let mut changed = 0;
    for n in 0..200_000u32 {
        // Every second turn is made of steps of 15 degrees, as people type them.
        let a = |k: u32| {
            let part = (n.wrapping_mul(k) % 100_003) as f32 / 100_003.0;
            (if n % 2 == 0 { part * 360.0 } else { (part * 24.0).round() * 15.0 }).to_radians()
        };
        let m = glam::Mat3::from_euler(glam::EulerRot::XYZ, a(7919), a(104_729), a(1_299_709));
        let v = |r: glam::Vec3| Vector3::new(r.x, r.y, r.z);
        let sent = CFrame::new(Vector3::new(0.1, 2.0, -3.3), Matrix3::new(v(m.row(0)), v(m.row(1)), v(m.row(2))));
        let got = crate::replicate::replicated_cframe(&sent, false);
        changed += u32::from(got != sent);
        assert_eq!(bytes(&sent), bytes(&got), "{sent:?}");
    }
    assert!(changed > 100_000);
}

/// Two clips that differ in one thing alone have different IDs, whichever
/// thing it is.
#[test]
fn every_single_difference_gives_another_id() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local function clip()
    local seq = Instance.new("KeyframeSequence")
    for n = 0, 1 do
        local key = Instance.new("Keyframe", seq)
        key.Time = n
        local pose = Instance.new("Pose", key)
        pose.Name = "Root"
        Instance.new("KeyframeMarker", key).Name = "Step"
    end
    return seq
end
local seen, count = {}, 0
local function different(what, change)
    local seq = clip()
    local key = seq:GetChildren()[2]
    change(seq, key, key:FindFirstChildOfClass("Pose"), key:FindFirstChildOfClass("KeyframeMarker"))
    local id = provider:RegisterAnimationClip(seq)
    assert(not seen[id], what .. " is the same as " .. tostring(seen[id]))
    seen[id] = what
    count += 1
end
different("nothing", function() end)
different("loop", function(seq) seq.Loop = not seq.Loop end)
different("priority", function(seq) seq.Priority = Enum.AnimationPriority.Movement end)
different("clip name", function(seq) seq.Name = "Other" end)
different("time", function(_, key) key.Time = 1.001 end)
different("keyframe name", function(_, key) key.Name = "Hit" end)
different("joint", function(_, _, pose) pose.Name = "Head" end)
different("place", function(_, _, pose) pose.CFrame = CFrame.new(0, 0.001, 0) end)
different("turn", function(_, _, pose) pose.CFrame = CFrame.Angles(0, 0.001, 0) end)
different("weight", function(_, _, pose) pose.Weight = 0.5 end)
different("easing style", function(_, _, pose) pose.EasingStyle = Enum.PoseEasingStyle.Cubic end)
different("easing direction", function(_, _, pose) pose.EasingDirection = Enum.PoseEasingDirection.Out end)
different("marker name", function(_, _, _, marker) marker.Name = "Land" end)
different("marker value", function(_, _, _, marker) marker.Value = "left" end)
different("no marker", function(_, _, _, marker) marker:Destroy() end)
different("attribute", function(seq) seq:SetAttribute("GroundSpeed", 16) end)
assert(count == 16)
"#);
}

/// The ID of a clip is kept while nothing in it changes. After each kind of
/// change the same instance has the ID that a copy of it has which is hashed
/// anew.
#[test]
fn a_kept_id_goes_with_any_change_in_the_clip() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local function anew(clip)
    local copy = clip:Clone()
    copy.Name = "Another"
    copy.Name = clip.Name
    return provider:RegisterAnimationClip(copy)
end
local function follow(clip, changes)
    local last = provider:RegisterAnimationClip(clip)
    for n, change in changes do
        assert(provider:RegisterAnimationClip(clip) == last, "kept before " .. n)
        change()
        local now = provider:RegisterAnimationClip(clip)
        assert(now ~= last, "change " .. n .. " was not seen")
        assert(now == anew(clip), "change " .. n .. " gave another ID than a copy")
        last = now
    end
end
for _, home in {false, game:GetService("ReplicatedStorage")} do
    local seq = Instance.new("KeyframeSequence")
    if home then seq.Parent = home end
    local key = Instance.new("Keyframe", seq)
    local pose = Instance.new("Pose", key)
    local more, below, late = Instance.new("Keyframe"), Instance.new("Pose"), Instance.new("KeyframeMarker")
    follow(seq, {
        function() key.Time = 1 end,
        function() pose.CFrame = CFrame.new(1, 0, 0) end,
        function() pose.Name = "Head" end,
        function() seq.Loop = not seq.Loop end,
        function() seq:SetAttribute("Speed", 3) end,
        function() seq:SetAttribute("Speed", nil) end,
        function() more.Time = 2 seq:AddKeyframe(more) end,
        function() more.Time = 3 end,
        function() pose:AddSubPose(below) end,
        function() below.Weight = 0.5 end,
        function() pose:RemoveSubPose(below) end,
        function() late.Parent = key end,
        function() late.Value = "left" end,
        function() late:Destroy() end,
        function() seq:RemoveKeyframe(more) end,
        function() pose.Parent = nil end,
        function() key:ClearAllChildren() key.Name = "End" end,
    })
    local curve = Instance.new("CurveAnimation")
    if home then curve.Parent = home end
    local folder = Instance.new("Folder", curve)
    local float, turn, mark = Instance.new("FloatCurve", folder), Instance.new("RotationCurve", folder), Instance.new("MarkerCurve", curve)
    follow(curve, {
        function() float:SetKeys({FloatCurveKey.new(0, 1), FloatCurveKey.new(1, 2)}) end,
        function() float:InsertKey(FloatCurveKey.new(2, 5)) end,
        function() float:RemoveKeyAtIndex(1) end,
        function() turn:InsertKey(RotationCurveKey.new(0, CFrame.Angles(0, 1, 0), Enum.KeyInterpolationMode.Linear)) end,
        function() mark:InsertMarkerAtTime(1, "Foot") end,
        function() mark:RemoveMarkerAtIndex(1) end,
        function() folder.Name = "Arm" end,
    })
end
"#);
}

/// A copy has the ID of its clip without a second hash while both stay as they
/// were, and a change in one of them is not one in the other.
#[test]
fn copies_share_the_id_until_one_of_them_changes() {
    run(r#"
local provider = game:GetService("AnimationClipProvider")
local function id(clip) return provider:RegisterAnimationClip(clip) end
local function body(time)
    local body = Instance.new("Model")
    local clip = Instance.new("KeyframeSequence", Instance.new("Folder", body))
    local key = Instance.new("Keyframe", clip)
    key.Time = time
    Instance.new("Pose", key)
    return body
end
local function clip(body) return body.Folder.KeyframeSequence end
local plain, other = id(clip(body(1))), id(clip(body(2)))
assert(plain ~= other)
-- The copy first, the clip first, a copy of the copy, and a copy whose source is gone.
local a = body(1)
local b = a:Clone()
local c = b:Clone()
assert(id(clip(b)) == plain and id(clip(a)) == plain)
b:Destroy()
assert(id(clip(c)) == plain and id(clip(c:Clone())) == plain)
-- A change after the copy was made, before anybody asked for an ID and after it.
for _, asked in {false, true} do
    for _, copy in {false, true} do
        local one = body(1)
        local two = one:Clone()
        if asked then assert(id(clip(one)) == plain and id(clip(two)) == plain) end
        local changed, same = if copy then two else one, if copy then one else two
        clip(changed).Keyframe.Time = 2
        assert(id(clip(changed)) == other, "the changed one")
        assert(id(clip(same)) == plain, "the other one")
        assert(id(clip(changed:Clone())) == other)
    end
end
-- A part that is not copied.
local short = body(1)
Instance.new("Keyframe", clip(short)).Archivable = false
local whole = id(clip(short))
assert(id(clip(short:Clone())) == plain and whole ~= plain)
"#);
}

/// Once a game registered one clip, the others are hashed and copied before
/// they are registered. One that changed in between is registered as it is,
/// and copies that nobody takes do not stay in the place.
#[test]
fn clips_are_made_ready_ahead() {
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(Document::new_place(), RunMode::Run));
    rt.bind_globals().unwrap();
    rt.lua
        .load(r#"
provider = game:GetService("AnimationClipProvider")
function made(time)
    local clip = Instance.new("KeyframeSequence")
    local key = Instance.new("Keyframe", clip)
    key.Time = time
    clip.Parent = workspace
    return clip
end
clips = {made(1), made(2), made(3), made(3)}
"#)
        .exec()
        .unwrap();
    let ready = || {
        let mut w = crate::runtime::world(&rt.lua).unwrap();
        let d = w.dm();
        let clips: Vec<_> =
            d.dom.descendants().filter(|i| i.class == "KeyframeSequence").map(|i| i.referent()).collect();
        clips.iter().map(|clip| d.clip_ids.get(*clip).is_some()).collect::<Vec<_>>()
    };
    super::ahead(&rt.lua).unwrap();
    assert_eq!(ready(), [false; 4], "a game that registers nothing pays nothing");
    rt.lua.load("first = provider:RegisterAnimationClip(clips[1])").exec().unwrap();
    for _ in 0..50 {
        super::ahead(&rt.lua).unwrap();
    }
    assert_eq!(ready(), [true; 4]);
    rt.lua
        .load(r#"
clips[2].Keyframe.Time = 5
local changed = provider:RegisterAnimationClip(clips[2])
assert(changed == provider:RegisterAnimationClip(made(5)) and changed ~= first)
assert(__rs_anim_registered(changed).Keyframe.Time == 5)
local third = provider:RegisterAnimationClip(clips[3])
assert(third == provider:RegisterAnimationClip(clips[4]))
assert(__rs_anim_registered(third) ~= clips[3] and __rs_anim_registered(third).Keyframe.Time == 3)
"#)
        .exec()
        .unwrap();
    super::ahead(&rt.lua).unwrap();
    let mut w = crate::runtime::world(&rt.lua).unwrap();
    assert!(!w.dm().clip_ids.busy());
}

/// The first clip that a game registers is ready too when a script of it does so later.
#[test]
fn the_scripts_of_a_game_tell_that_it_registers_clips() {
    for (source, ready) in [("provider:RegisterAnimationClip(clip)", true), ("print('RegisterOther')", false)] {
        let rt = Runtime::new().unwrap();
        let mut place = Document::new_place();
        let root = place.dom.root_ref();
        let clip = place.dom.insert(root, InstanceBuilder::new("KeyframeSequence"));
        place.dom.insert(root, InstanceBuilder::new("ModuleScript").with_property("Source", source));
        rt.enter(World::new(place, RunMode::Run));
        rt.bind_globals().unwrap();
        for _ in 0..50 {
            super::ahead(&rt.lua).unwrap();
        }
        let mut w = crate::runtime::world(&rt.lua).unwrap();
        assert_eq!(w.dm().clip_ids.get(clip).is_some(), ready, "{source}");
    }
}

/// Other players can say any number of IDs. Only the first missing clips are
/// followed and named, one more line stands for all others, and a clip that
/// comes late starts whether it was followed or not.
#[test]
fn many_missing_clips_are_said_in_a_bounded_number_of_lines() {
    let said = missing_after(Side::Client, r#"
local tracks = {}
for n = 1, 500 do
    local letters = string.gsub(string.format("%032d", n), "%d", function(d) return string.char(97 + tonumber(d)) end)
    tracks[n] = track(id .. letters)
end
_G.last = tracks[500]
_G.come = function()
    __rs_anim_register(id .. string.gsub(string.format("%032d", 500), "%d", function(d) return string.char(97 + tonumber(d)) end), clip())
end
"#, "_G.come()", "assert(_G.last.Length == 1, _G.last.Length)");
    assert_eq!(said.len(), 21, "{said:?}");
    assert!(said[20].contains("More than 20"), "{said:?}");
}

/// A track that asks for a clip before a script of its side registered it
/// starts once one does. A clip that nobody registers is said once, by name.
#[test]
fn a_track_waits_for_its_clip_and_a_client_says_a_missing_one_once() {
    assert_eq!(missing(Side::Server).len(), 0);
    let said = missing(Side::Client);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("\"Wave\""), "{said:?}");
}

fn missing(side: Side) -> Vec<String> {
    missing_after(
        side,
        r#"
local early = track(id .. string.rep("a", 32))
local again = track(id .. string.rep("a", 32))
for _ = 1, 10 do animator:StepAnimations(1 / 60) end
assert(early.Length == 0)
__rs_anim_register(id .. string.rep("a", 32), clip())
animator:StepAnimations(1 / 60)
assert(early.Length == 1 and again.Length == 1)
track(id .. string.rep("b", 32))
track(id .. string.rep("b", 32))
"#,
        "",
        "",
    )
}

/// Runs `source`, 400 steps, `then`, 400 more and `last`; gives the warnings.
fn missing_after(side: Side, source: &str, then: &str, last: &str) -> Vec<String> {
    let rt = Runtime::new().unwrap();
    let mut world = World::new(Document::new_place(), RunMode::Run);
    world.side = side;
    rt.enter(world);
    rt.bind_globals().unwrap();
    let run = |source: &str| {
        let f = rt.lua.load(source).into_function().unwrap();
        let thread = rt.lua.create_thread(f).unwrap();
        crate::runtime::security::set(&thread, crate::runtime::security::PLUGIN_IDENT);
        thread.resume::<()>(()).unwrap();
    };
    let steps = || {
        for _ in 0..400 {
            super::super::anim_tracks::step(&rt.lua, 1.0 / 60.0).unwrap();
        }
    };
    let setup = r#"
local provider = game:GetService("AnimationClipProvider")
local model = Instance.new("Model", workspace)
local animator = Instance.new("Animator", Instance.new("AnimationController", model))
local function clip()
    local seq = Instance.new("KeyframeSequence")
    for n = 0, 1 do
        local key = Instance.new("Keyframe", seq)
        key.Time = n
        Instance.new("Pose", key).Name = "Root"
    end
    return seq
end
local function track(id)
    local a = Instance.new("Animation", model)
    a.Name, a.AnimationId = "Wave", id
    local t = animator:LoadAnimation(a)
    t:Play(0)
    return t
end
local known = Instance.new("KeyframeSequence")
local id = string.gsub(provider:RegisterAnimationClip(known), "%l+$", "")
"#;
    run(&format!("{setup}{source}"));
    steps();
    run(then);
    steps();
    run(last);
    let w = rt.world_mut().unwrap();
    w.output.iter().filter(|(_, text)| text.contains("not registered")).map(|(_, text)| text.clone()).collect()
}
