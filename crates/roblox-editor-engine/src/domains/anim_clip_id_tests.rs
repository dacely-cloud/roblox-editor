use crate::runtime::{RunMode, Runtime, World};
use roblox_editor_core::doc::Document;
use rbx_dom_weak::types::Variant;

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

/// The clip that was registered last under an ID plays, not what an earlier
/// one with the same content became since.
#[test]
fn a_changed_clip_does_not_answer_for_an_equal_new_one() {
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
assert(length(id) == 5)
assert(provider:RegisterAnimationClip(clip()) == id)
assert(length(id) == 1)
"#);
}

/// The wire rounds turns. What a client got has the ID of the server's clip.
#[test]
fn turns_as_the_wire_rounds_them_keep_the_id() {
    use rbx_dom_weak::types::{CFrame, Matrix3, Vector3};
    let bytes = |c: &CFrame| {
        let mut h = blake3::Hasher::new();
        super::value(&mut h, &Variant::CFrame(*c));
        h.finalize()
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
