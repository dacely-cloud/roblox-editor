//! Moods: the looping facial animation in `Animate.mood` of a character whose
//! head has a face (create.roblox.com/docs/avatar/dynamic-heads/moods). A
//! script inside Roblox plays it, not the Animate script, so the engine does
//! here: on the player's own client, whose tracks replicate as its others do.
//! Editing the Animation's id changes the mood, deleting `mood` ends it.
//! HumanoidDescription.StaticFacialAnimation shows it as a still pose.
//!
//! Estimates: the track's priority (Core, so any default animation with a
//! face goes over it), the 0.1 s fade, and the still pose being the first
//! frame.

use mlua::{Function, Lua};
use rbx_dom_weak::types::{Ref, Variant};

use crate::runtime::*;
use roblox_editor_core::doc::Document;

#[derive(Clone, PartialEq)]
struct Mood {
    animator: Ref,
    animation: Ref,
    id: String,
    still: bool,
}

#[derive(Default)]
struct Now(Option<Mood>);

fn child(d: &Document, r: Ref, want: impl Fn(&rbx_dom_weak::Instance) -> bool) -> Option<Ref> {
    d.dom.get_by_ref(r)?.children().iter().copied().find(|c| d.dom.get_by_ref(*c).is_some_and(&want))
}

fn wanted(d: &Document) -> Option<Mood> {
    let follow = |r: Ref, key: &str| match d.prop(r, key) {
        Some(Variant::Ref(v)) if v.is_some() => Some(v),
        _ => None,
    };
    let players = d.find_child(d.dom.root_ref(), "Players")?;
    let character = follow(follow(players, "LocalPlayer")?, "Character")?;
    let mood = child(d, child(d, character, |i| i.name == "Animate")?, |i| i.name == "mood")?;
    let animation = child(d, mood, |i| i.class == "Animation")?;
    let head = child(d, character, |i| i.name == "Head")?;
    child(d, head, |i| i.class == "FaceControls")?;
    let humanoid = child(d, character, |i| i.class == "Humanoid")?;
    let animator = child(d, humanoid, |i| i.class == "Animator")?;
    let id = match d.prop(animation, "AnimationId") {
        Some(Variant::ContentId(c)) => c.as_str().to_string(),
        Some(Variant::String(s)) => s,
        _ => String::new(),
    };
    let still = child(d, humanoid, |i| i.class == "HumanoidDescription")
        .is_some_and(|h| matches!(d.prop(h, "StaticFacialAnimation"), Some(Variant::Bool(true))));
    (!id.is_empty()).then_some(Mood { animator, animation, id, still })
}

pub fn step(lua: &Lua) -> mlua::Result<()> {
    let want = {
        let w = world(lua)?;
        if w.side != Side::Client {
            return Ok(());
        }
        wanted(w.d())
    };
    if lua.app_data_ref::<Now>().map_or(want.is_none(), |n| n.0 == want) {
        return Ok(());
    }
    lua.set_app_data(Now(want.clone()));
    const KEY: &str = "rs_mood";
    let play: Function = match lua.named_registry_value(KEY) {
        Ok(f) => f,
        Err(_) => {
            let f: Function = lua
                .load(
                    r#"
local track
return function(animator, animation, still)
    if track then
        track:Stop()
        track = nil
    end
    if not animator then return end
    track = animator:LoadAnimation(animation)
    track.Name = "mood"
    track.Priority = Enum.AnimationPriority.Core
    track.Looped = true
    track:Play(0.1, 1, if still then 0 else 1)
end
"#,
                )
                .set_name("=roblox_editor.mood")
                .eval()?;
            lua.set_named_registry_value(KEY, f.clone())?;
            f
        }
    };
    match want {
        Some(m) => play.call((inst_value(lua, m.animator)?, inst_value(lua, m.animation)?, m.still)),
        None => play.call(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;

    /// The client of a player whose character's head has FaceControls.
    #[test]
    fn the_mood_plays_changes_and_ends() {
        let mut d = Document::new_place();
        let root = d.dom.root_ref();
        let ws = d.workspace().unwrap();
        let m = d.dom.insert(ws, InstanceBuilder::new("Model").with_name("Me"));
        let head = d.dom.insert(m, InstanceBuilder::new("Part").with_name("Head"));
        let face = d.dom.insert(head, InstanceBuilder::new("FaceControls"));
        let torso = d.dom.insert(m, InstanceBuilder::new("Part").with_name("Torso"));
        d.dom.insert(
            torso,
            InstanceBuilder::new("Motor6D")
                .with_name("Neck")
                .with_property("Part0", Variant::Ref(torso))
                .with_property("Part1", Variant::Ref(head)),
        );
        let h = d.dom.insert(m, InstanceBuilder::new("Humanoid"));
        d.dom.insert(h, InstanceBuilder::new("Animator"));
        let animate = d.dom.insert(m, InstanceBuilder::new("LocalScript").with_name("Animate"));
        d.dom.insert(animate, InstanceBuilder::new("StringValue").with_name("mood").with_child(InstanceBuilder::new("Animation").with_name("Animation1")));
        let players = match d.find_child(root, "Players") {
            Some(p) => p,
            None => d.dom.insert(root, InstanceBuilder::new("Players")),
        };
        let me = d.dom.insert(players, InstanceBuilder::new("Player").with_property("Character", Variant::Ref(m)));
        d.dom.get_by_ref_mut(players).unwrap().properties.insert(rbx_dom_weak::ustr("LocalPlayer"), Variant::Ref(me));
        let rt = Runtime::new().unwrap();
        let mut w = World::new(d, RunMode::Play);
        w.side = Side::Client;
        rt.enter(w);
        rt.bind_globals().unwrap();
        rt.lua
            .load(
                r#"
local KSP = game:GetService("KeyframeSequenceProvider")
function clip(control, value)
    local seq = Instance.new("KeyframeSequence")
    for i, t in { 0, 1 } do
        local k = Instance.new("Keyframe"); k.Time = t
        local hp = Instance.new("Pose"); hp.Name = "Head"; hp.Weight = 0; hp.Parent = k
        local f = Instance.new("Folder"); f.Name = "FaceControls"; f.Parent = hp
        local n = Instance.new("NumberPose"); n.Name = control; n.Value = value * i / 2; n.Parent = f
        k.Parent = seq
    end
    return KSP:RegisterKeyframeSequence(seq)
end
me = workspace.Me
me.Animate.mood.Animation1.AnimationId = clip("JawDrop", 0.8)
"#,
            )
            .exec()
            .unwrap();
        let steps = |n: usize| {
            for _ in 0..n {
                step(&rt.lua).unwrap();
                super::super::anim_tracks::step(&rt.lua, 1.0 / 30.0).unwrap();
            }
        };
        let read = |name: &str| -> f32 {
            let w = world(&rt.lua).unwrap();
            match w.d().prop(face, name) {
                Some(Variant::Float32(v)) => v,
                _ => 0.0,
            }
        };
        steps(20);
        assert!(read("JawDrop") > 0.45, "{}", read("JawDrop"));
        let names: Vec<String> = rt
            .lua
            .load("local n = {} for _, t in me.Humanoid.Animator:GetPlayingAnimationTracks() do table.insert(n, t.Name) end return n")
            .eval()
            .unwrap();
        assert_eq!(names, ["mood"]);
        rt.lua.load("me.Animate.mood.Animation1.AnimationId = clip('LipPresser', 0.6)").exec().unwrap();
        steps(30);
        assert!(read("LipPresser") > 0.25 && read("JawDrop") < 0.05, "{} {}", read("LipPresser"), read("JawDrop"));
        // A still pose, then none.
        rt.lua.load("local h = Instance.new('HumanoidDescription') h.StaticFacialAnimation = true h.Parent = me.Humanoid").exec().unwrap();
        steps(30);
        let still = read("LipPresser");
        steps(7);
        assert!((still - 0.3).abs() < 0.01 && read("LipPresser") == still, "{still}");
        rt.lua.load("me.Animate.mood:Destroy()").exec().unwrap();
        steps(30);
        assert!(read("LipPresser") < 0.05, "{}", read("LipPresser"));
    }
}
