//! Compare the temporary ID path against the existing Luau reader on
//! the same registered copy, including timing, packing and event order.
use super::*;

fn player() -> Runtime {
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(Document::new_place(), RunMode::Run));
    rt.bind_globals().unwrap();
    rt
}

/// A regular sequence, or a sparse one with non-linear keys and a
/// zero-weight parent that still names its children.
fn sequence(lua: &Lua, count: usize, joints: usize, sparse: bool) -> (String, Value) {
    lua.load(r#"
        local count, joints, sparse = ...
        local clip = Instance.new("KeyframeSequence")
        clip.Loop = true
        clip.Priority = Enum.AnimationPriority.Action2
        for i = 1, count do
            local frame = Instance.new("Keyframe", clip)
            frame.Time, frame.Name = (i - 1) / 24, "Frame" .. i
            local root = Instance.new("Pose", frame)
            root.Name = "HumanoidRootPart"
            if sparse then root.Weight = 0 end
            for j = 1, joints do
                local pose = Instance.new("Pose", root)
                pose.Name = "Joint" .. j
                pose.CFrame = CFrame.new(j,i,i*j) * CFrame.Angles(.1*i,.02*j,0)
                if sparse then
                    if j % 3 == 0 then pose.Weight = 0 end
                    if i == 1 then
                        pose.EasingStyle = Enum.PoseEasingStyle.Cubic
                        pose.EasingDirection = Enum.PoseEasingDirection.Out
                    end
                end
            end
            if i == 1 then
                for j = 1, 2 do
                    local marker = Instance.new("KeyframeMarker", frame)
                    marker.Name, marker.Value = "Step", "Foot" .. j
                end
            end
        end
        local id = game:GetService("AnimationClipProvider"):RegisterAnimationClip(clip)
        clip:Destroy()
        return id, __rs_anim_registered(id)
    "#).call((count, joints, sparse)).unwrap()
}

fn through_tables(lua: &Lua, id: &str) -> Seq {
    let reader = lua.globals().get::<Function>("__rs_anim_load").unwrap();
    let table = reader.call::<Table>(id).unwrap();
    convert(lua, &table).unwrap()
}

fn same(actual: &Seq, expected: &Seq) {
    let rig_bytes = |seq: &Seq| seq.rig.as_ref().map(|rig| {
        let mut writer = roblox_editor_core::offload::Writer(Vec::new());
        rig.write(&mut writer);
        writer.0
    });
    assert_eq!(rig_bytes(actual), rig_bytes(expected));
    assert_eq!(actual.length, expected.length);
    assert_eq!(actual.looped, expected.looped);
    assert_eq!(actual.packed, expected.packed);
    assert_eq!(actual.has_root_motion, expected.has_root_motion);
    assert_eq!(rank(&actual.priority), rank(&expected.priority));
    assert_eq!(actual.frames.len(), expected.frames.len());
    for seq in [actual, expected] {
        assert!(seq.facs.is_empty() && seq.curves.is_empty() && seq.graph.is_none() && !seq.curve);
    }
    for (a, b) in actual.frames.iter().zip(expected.frames.iter()) {
        assert_eq!((&a.name, a.t, a.fire, &a.markers), (&b.name, b.t, b.fire, &b.markers));
        assert_eq!(a.lookup_t.to_bits(), b.lookup_t.to_bits());
    }
    assert_eq!(actual.keys.len(), expected.keys.len());
    for (name, group) in expected.keys.iter() {
        let observed = &actual.keys[name];
        assert_eq!(observed.len(), group.len());
        for (a, b) in observed.iter().zip(group) {
            assert_eq!((a.t, a.style, a.dir), (b.t, b.style, b.dir));
            assert_eq!(a.cf, b.cf);
            assert_eq!(a.rotation, b.rotation);
        }
    }
}

#[test]
fn registered_poses_match_the_luau_reader_after_the_source_is_destroyed() {
    let rt = player();
    let lua = &rt.lua;
    for (count, sparse) in [(1, false), (5, false), (7, true)] {
        let (id, _) = sequence(lua, count, 7, sparse);
        let expected = through_tables(lua, &id);
        assert_eq!(expected.packed, !sparse);
        assert_eq!(expected.frames[0].markers.len(), 2);
        assert_eq!(expected.has_root_motion, !sparse);
        // An accidental fallback would otherwise pass by using that same table.
        let reader = lua.globals().get::<Function>("__rs_anim_load").unwrap();
        lua.globals().set("__rs_anim_load", Value::Nil).unwrap();
        tracks(lua).load_ms = 0.0;
        let (seq, pending) = load(lua, &id).unwrap();
        assert!(!pending);
        let seq = seq.unwrap();
        same(&seq, &expected);
        assert!(Rc::ptr_eq(&seq, &load(lua, &id).unwrap().0.unwrap()));
        lua.globals().set("__rs_anim_load", reader).unwrap();
    }
}

#[test]
fn registered_facial_channels_and_ties_keep_luau_sequence_rules() {
    let rt = player();
    let lua = &rt.lua;
    let (face, tied): (String, String) = lua.load(r#"
        local provider = game:GetService("KeyframeSequenceProvider")
        local clip = Instance.new("KeyframeSequence")
        local first = Instance.new("Keyframe", clip)
        local channel = Instance.new("NumberPose", Instance.new("Folder", first))
        channel.Name, channel.Value = "Smile", .75
        local face = provider:RegisterKeyframeSequence(clip)
        channel.Parent:Destroy()
        Instance.new("Pose", first).Name = "A"
        local other = first:Clone()
        other.Name = "Duplicate"
        other.Parent = clip
        return face, provider:RegisterKeyframeSequence(clip)
    "#).eval().unwrap();
    assert_eq!(load(lua, &face).unwrap().0.unwrap().facs[&ustr("Smile")][0].v, 0.75);
    let expected = through_tables(lua, &tied);
    tracks(lua).load_ms = 0.0;
    same(&load(lua, &tied).unwrap().0.unwrap(), &expected);
}

#[test]
fn registered_sequences_keep_table_order_for_duplicates_and_unsorted_keys() {
    let rt = player();
    let lua = &rt.lua;
    let (duplicate, unsorted): (String, String) = lua.load(r#"
        local provider = game:GetService("KeyframeSequenceProvider")
        local clip = Instance.new("KeyframeSequence")
        local first = Instance.new("Keyframe", clip)
        first.Time = 1
        local pose = Instance.new("Pose", first)
        pose.Name = "Arm"
        local extra = pose:Clone()
        extra.CFrame, extra.Parent = CFrame.new(0,1,0), first
        local duplicate = provider:RegisterKeyframeSequence(clip)
        extra:Destroy()
        local earlier = first:Clone()
        earlier.Name, earlier.Time, earlier.Parent = "Before", 0, clip
        return duplicate, provider:RegisterKeyframeSequence(clip)
    "#).eval().unwrap();
    for id in [duplicate, unsorted] {
        assert!(registered_sequence(lua, &id).unwrap().is_none());
        let expected = through_tables(lua, &id);
        tracks(lua).load_ms = 0.0;
        same(&load(lua, &id).unwrap().0.unwrap(), &expected);
    }
}

/// Compare cold reads of a 3,355-pose snapshot in alternating order.
/// Exclude construction, registration and destruction from the timings.
#[test]
#[ignore = "timing comparison"]
fn registered_clip_cost() {
    let rt = player();
    let lua = &rt.lua;
    let (id, snapshot) = sequence(lua, 61, 54, false);
    let register = lua.globals().get::<Function>("__rs_anim_register").unwrap();
    let expected = through_tables(lua, &id);
    let mut times = [Vec::new(), Vec::new()];
    for turn in 0..13 {
        for which in [turn % 2, 1 - turn % 2] {
            register.call::<()>((id.as_str(), snapshot.clone())).unwrap();
            tracks(lua).load_ms = 0.0;
            let start = std::time::Instant::now();
            let seq = if which == 0 {
                Rc::new(through_tables(lua, &id))
            } else {
                load(lua, &id).unwrap().0.unwrap()
            };
            times[which].push(start.elapsed());
            same(&seq, &expected);
        }
    }
    for (label, mut runs) in ["tables", "direct"].into_iter().zip(times) {
        runs.sort_unstable();
        eprintln!("{label} median {:?} best {:?} worst {:?}", runs[6], runs[0], runs[12]);
    }
}

/// Read a local place as data only. Never start its scripts. Replace the
/// same registry entry on each trial to exercise cache invalidation too.
#[test]
#[ignore = "supply ANIMATION_PLACE to compare a place's pose sequences"]
fn registered_place_sequences() {
    use std::io::Read;
    let path = std::env::var_os("ANIMATION_PLACE").expect("set ANIMATION_PLACE");
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).unwrap();
    file.take(320 * 1024 * 1024 + 1).read_to_end(&mut bytes).unwrap();
    assert!(bytes.len() <= 320 * 1024 * 1024);
    let doc = Document::from_place_bytes_owned(bytes, "clips.rbxl".into()).unwrap();
    let clips: Vec<_> = doc.dom.descendants()
        .filter(|c| c.class == "KeyframeSequence")
        .map(|c| c.referent())
        .collect();
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(doc, RunMode::Run));
    rt.bind_globals().unwrap();
    let lua = &rt.lua;
    let register = lua.globals().get::<Function>("__rs_anim_register").unwrap();
    let mut tables = Vec::new();
    let mut direct = Vec::new();
    let id = "rbxtemp://clip/benchmark";
    for &clip in &clips {
        register.call::<()>((id, inst_value(lua, clip).unwrap())).unwrap();
        tracks(lua).load_ms = 0.0;
        let start = std::time::Instant::now();
        let Some(parsed) = registered_sequence(lua, id).unwrap() else { continue };
        let (actual, _) = cache_sequence(lua, id, start, parsed).unwrap();
        direct.push(start.elapsed());
        let start = std::time::Instant::now();
        let expected = through_tables(lua, id);
        tables.push(start.elapsed());
        same(&actual.unwrap(), &expected);
        lua.gc_collect().unwrap();
    }
    assert!(!direct.is_empty());
    eprintln!("{} of {} sequences compared", direct.len(), clips.len());
    for (label, mut runs) in [("tables", tables), ("direct", direct)] {
        runs.sort_unstable();
        eprintln!("{label} median {:?} total {:?}", runs[runs.len() / 2], runs.iter().sum::<std::time::Duration>());
    }
}
