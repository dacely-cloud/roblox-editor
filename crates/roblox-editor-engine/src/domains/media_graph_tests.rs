use super::*;
use crate::runtime::{RunMode, Runtime, Side, World};

/// The wire map `render` keeps (`Media::inputs`) is, after every frame,
/// the one made fresh from the wires, while wires connect, change pins
/// and ends, leave, and their ends leave and come back.
#[test]
fn kept_wire_map_is_the_one_made_fresh() {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), RunMode::Run);
    w.side = Side::Client;
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.lua
        .load(
            r#"
        local f = Instance.new("Folder", workspace)
        out = Instance.new("AudioDeviceOutput", f)
        fader = Instance.new("AudioFader", f)
        eq = Instance.new("AudioEqualizer", f)
        p1 = Instance.new("AudioPlayer", f)
        p2 = Instance.new("AudioPlayer", f)
        function wire(a, b)
            local w = Instance.new("Wire")
            w.SourceInstance = a
            w.TargetInstance = b
            w.Parent = f
            return w
        end
        w1 = wire(p1, fader); w2 = wire(fader, out); w3 = wire(p2, eq); w4 = wire(eq, out)
    "#,
        )
        .exec()
        .unwrap();
    let fresh = |lua: &Lua| -> Inputs {
        let m = media(lua).unwrap();
        let w = world(lua).unwrap();
        let mut inputs: Inputs = HashMap::new();
        for wr in &m.wire_order {
            if !m.wires.get(wr).is_some_and(|w| w.connected) {
                continue;
            }
            if let (Some(s), sn, Some(t), tn) = wire_ends(w.d(), *wr) {
                inputs.entry((t, tn)).or_default().push((s, sn));
            }
        }
        inputs
    };
    let mut most = 0;
    for (i, change) in [
        "",
        "w3.TargetInstance = fader",
        "w4:Destroy()",
        "eq.Parent = nil",
        "w5 = wire(p2, out)",
        "fader.Parent = nil",
        "fader.Parent = workspace",
        "w1.SourceName = 'Nope'",
        "w1.SourceName = 'Output'",
        "w2.Parent = nil",
        "",
    ]
    .into_iter()
    .enumerate()
    {
        rt.lua.load(change).exec().unwrap();
        rt.step(1.0 / 60.0);
        let want = fresh(&rt.lua);
        let m = media(&rt.lua).unwrap();
        let (rev, kept) = m.inputs.as_ref().expect("rendered");
        assert_eq!(*rev, m.graph_rev, "frame {i} ({change}): kept map out of date");
        assert_eq!(**kept, want, "frame {i} ({change})");
        most = most.max(want.values().map(Vec::len).sum::<usize>());
    }
    assert!(most >= 3, "wires connected: {most}");
}

#[test]
fn pcm_cache_lru_evicts_unused_oldest_before_active_and_recent() {
    let make = |samples: usize| {
        Arc::new(Pcm {
            rate: 8000,
            chans: vec![vec![0.0; samples]],
        })
    };
    let mut cache = PcmCache::new();
    // Each entry is 1000 samples * 4 bytes = 4000 bytes; budget = 10000 bytes (fits 2).
    let a = make(1000);
    let b = make(1000);
    let c = make(1000);
    let d = make(1000);
    // Keep an external Arc to `a` (simulating an actively playing cutscene sound).
    let _active_a = a.clone();
    cache.insert_bounded("a", a, 8000, 10000);
    cache.insert_bounded("b", b, 8000, 10000);
    assert_eq!(cache.len(), 2);

    // Inserting `c` must evict unused `b` rather than active `a`, without wiping the cache!
    cache.insert_bounded("c", c, 8000, 10000);
    assert!(cache.get("a").is_some(), "active sound should stay cached");
    assert!(cache.get("c").is_some(), "newly inserted sound should stay cached");
    assert!(cache.get("b").is_none(), "unused sound should be evicted first");

    // Drop active ref on `a`, touch `a` so `c` is now older, then insert `d`:
    // `c` (least recently used) should be evicted while `a` stays intact.
    drop(_active_a);
    assert!(cache.get("a").is_some());
    cache.insert_bounded("d", d, 8000, 10000);
    assert!(cache.get("a").is_some(), "recently used sound should stay cached");
    assert!(cache.get("d").is_some(), "newly inserted sound should stay cached");
    assert!(cache.get("c").is_none(), "least recently used sound should be evicted");
    assert!(cache.total_bytes() <= 10000);
}

fn play(source: &str) -> (Runtime, Vec<String>) {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), RunMode::Run);
    w.side = Side::Client;
    rt.enter(w);
    rt.bind_globals().unwrap();
    let said: Vec<String> = rt.lua.load(source).eval().unwrap();
    (rt, said)
}

/// AudioEmitter / AudioListener:GetWorldCFrame(): the part's, Attachment's,
/// Camera's or Model's frame, PositionInstance's when asked for, nil without
/// a place.
#[test]
fn get_world_cframe_follows_what_it_is_on() {
    let (_rt, said) = play(
        r#"
        local out = {}
        local function say(e) local c = e:GetWorldCFrame(); table.insert(out, c and `{c.X} {c.Y} {c.Z}` or "nil") end
        local p = Instance.new("Part"); p.Anchored = true; p.CFrame = CFrame.new(1, 2, 3) * CFrame.Angles(0, math.pi / 2, 0); p.Parent = workspace
        local a = Instance.new("Attachment", p); a.Position = Vector3.new(0, 5, 0)
        local e = Instance.new("AudioEmitter")
        say(e); e.Parent = p; say(e); e.Parent = a; say(e)
        p.CFrame += Vector3.new(10, 0, 0); say(e)
        local l = Instance.new("AudioListener", workspace.CurrentCamera)
        workspace.CurrentCamera.CFrame = CFrame.new(7, 8, 9); say(l)
        l.Parent = game:GetService("SoundService"); say(l)
        return out
        "#,
    );
    assert_eq!(said, ["nil", "1 2 3", "1 7 3", "11 7 3", "7 8 9", "nil"]);
}

/// The defaults of the acoustic simulation, and SetListener's properties.
#[test]
fn acoustic_defaults_and_listener_properties() {
    let (_rt, said) = play(
        r#"
        local s = game:GetService("SoundService")
        local out = {}
        local function say(...) local t = {...}; for i, v in t do t[i] = tostring(v) end; table.insert(out, table.concat(t, " ")) end
        say(s.AcousticSimulationEnabled, s.OcclusionEnabled, s.DiffractionEnabled, s.ReverbEnabled)
        for _, c in {"AudioEmitter", "AudioListener"} do
            local e = Instance.new(c)
            say(e.AcousticSimulationEnabled, e.OcclusionEnabled.Name, e.DiffractionEnabled.Name, e.ReverbEnabled.Name)
        end
        say(Instance.new("Part").AudioCanCollide, s.ListenerType.Name)
        local p = Instance.new("Part", workspace)
        s:SetListener(Enum.ListenerType.ObjectCFrame, p)
        say(s.ListenerType.Name, s.ListenerObject == p)
        s.ListenerType = Enum.ListenerType.CFrame
        s.ListenerCFrame = CFrame.new(1, 2, 3)
        local t, c = s:GetListener()
        say(t.Name, c)
        return out
        "#,
    );
    assert_eq!(
        said,
        [
            "false true true true",
            "true Default Default Default",
            "true Default Default Default",
            "true Camera",
            "ObjectCFrame true",
            "CFrame 1, 2, 3, 1, 0, 0, 0, 1, 0, 0, 0, 1",
        ]
    );
}

/// SoundService.DefaultListenerLocation makes the documented instances once
/// and moves them with its value.
#[test]
fn the_default_listener_is_made_where_the_place_asks() {
    let (rt, _) = play("return {}");
    // (a place's setting: scripts may not write it)
    let place = |rt: &Runtime, location: u32| {
        let mut w = world(&rt.lua).unwrap();
        let s = w.d().find_child(w.d().dom.root_ref(), "SoundService").unwrap();
        w.dm().set_prop_live(s, rbx_dom_weak::ustr("DefaultListenerLocation"), Variant::Enum(rbx_dom_weak::types::Enum::from_u32(location)));
    };
    place(&rt, 3);
    let count = |rt: &Runtime| -> Vec<usize> {
        rt.lua
            .load(
                r#"
                local n = {0, 0, 0}
                local at = workspace.CurrentCamera:FindFirstChildOfClass("AudioListener")
                for _, d in game:GetDescendants() do
                    if d:IsA("AudioListener") then n[1] += 1 end
                    if d:IsA("AudioDeviceOutput") and d.Parent == game:GetService("SoundService") then n[2] += 1 end
                    if d:IsA("Wire") and d.Connected and d.SourceInstance == at and d.Parent == at then n[3] += 1 end
                end
                return n
                "#,
            )
            .eval()
            .unwrap()
    };
    for _ in 0..40 {
        rt.step(1.0 / 60.0);
    }
    assert_eq!(count(&rt), [1, 1, 1]);
    place(&rt, 1);
    for _ in 0..3 {
        rt.step(1.0 / 60.0);
    }
    assert_eq!(count(&rt), [0, 0, 0]);
}

/// The properties of the acoustic simulation come through both place formats.
#[test]
fn acoustic_properties_survive_saving() {
    let (rt, _) = play(
        r#"
        local s = game:GetService("SoundService")
        s.AcousticSimulationEnabled = true
        s.DiffractionEnabled = false
        s.ListenerType = Enum.ListenerType.CFrame
        local p = Instance.new("Part", workspace)
        p.Name, p.AudioCanCollide = "P", false
        local e = Instance.new("AudioEmitter", p)
        e.OcclusionEnabled, e.ReverbEnabled = Enum.SimulationMode.Disabled, Enum.SimulationMode.Enabled
        local sound = Instance.new("Sound", p)
        sound.AcousticSimulationEnabled = false
        return {}
        "#,
    );
    let dir = std::env::temp_dir();
    for ending in ["rbxl", "rbxlx"] {
        let path = dir.join(format!("acoustic-{}.{ending}", std::process::id()));
        world(&rt.lua).unwrap().dm().save_to(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let d = Document::from_place_bytes(&bytes, "again".into()).unwrap();
        let s = d.find_child(d.dom.root_ref(), "SoundService").unwrap();
        let p = d.find_named(d.workspace().unwrap(), "P").unwrap();
        let (e, sound) = (d.find_child(p, "AudioEmitter").unwrap(), d.find_child(p, "Sound").unwrap());
        assert!(pb(&d, s, "AcousticSimulationEnabled", false), "{ending}");
        assert!(!pb(&d, s, "DiffractionEnabled", true), "{ending}");
        assert_eq!(pe(&d, s, "ListenerType", 0), 1, "{ending}");
        assert!(!pb(&d, p, "AudioCanCollide", true), "{ending}");
        assert_eq!((pe(&d, e, "OcclusionEnabled", 0), pe(&d, e, "ReverbEnabled", 0)), (2, 1), "{ending}");
        assert!(!pb(&d, sound, "AcousticSimulationEnabled", true), "{ending}");
    }
}

#[test]
fn audio_reverb_drains_tail_and_playback_region_min_starts_cleanly() {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), RunMode::Play);
    w.side = Side::Client;
    rt.enter(w);
    rt.bind_globals().unwrap();
    // 0.3 s tone cached under a synthetic asset id: first 0.15 s silent, last 0.15 s loud.
    let rate = 48000u32;
    let half = (rate as usize) * 15 / 100;
    let mut ch = vec![0.0f32; half * 2];
    for i in half..ch.len() {
        ch[i] = 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / rate as f32).sin();
    }
    let id = "rbxassetid://9998887771";
    pcm_store(id, Arc::new(Pcm { rate, chans: vec![ch] }));

    rt.lua
        .load(format!(
            r#"
            local f = Instance.new("Folder", workspace)
            p = Instance.new("AudioPlayer", f)
            p.Asset = "{id}"
            p.PlaybackRegion = NumberRange.new(0.15, 0.25)
            rev = Instance.new("AudioReverb", f)
            rev.DecayTime = 1.5
            rev.WetLevel = 0
            rev.DryLevel = 0
            an = Instance.new("AudioAnalyzer", f)
            local w1 = Instance.new("Wire", f)
            w1.SourceInstance, w1.TargetInstance = p, rev
            local w2 = Instance.new("Wire", f)
            w2.SourceInstance, w2.TargetInstance = rev, an
            p:Play()
            "#
        ))
        .exec()
        .unwrap();

    // First block must immediately start at PlaybackRegion.Min (0.15 s, loud) instead of 0.0 s (silent).
    rt.step(1.0 / 30.0);
    let first_peak: f64 = rt.lua.load("return an.PeakLevel").eval().unwrap();
    assert!(
        first_peak > 0.1,
        "first block should start at PlaybackRegion.Min (loud), got peak={first_peak}"
    );

    // Advance past the 0.10 s clip so p ends; AudioReverb must continue draining its tail.
    for _ in 0..5 {
        rt.step(1.0 / 30.0);
    }
    let playing: bool = rt.lua.load("return p.IsPlaying").eval().unwrap();
    assert!(!playing, "player should have ended");
    let tail_peak: f64 = rt.lua.load("return an.PeakLevel").eval().unwrap();
    assert!(
        tail_peak > 1e-4,
        "AudioReverb tail should keep ringing after AudioPlayer ends: peak={tail_peak}"
    );
}

#[test]
fn incremental_media_scan_detects_direct_dom_sound_id_and_audio_content_changes() {
    use rbx_dom_weak::InstanceBuilder;
    let rt = Runtime::new().unwrap();
    let mut doc = Document::new_place();
    let ws = doc.workspace().unwrap();
    let snd = doc.dom.insert(
        ws,
        InstanceBuilder::new("Sound")
            .with_name("BgMusic")
            .with_property("SoundId", Variant::String("rbxassetid://1001".into())),
    );
    rt.enter(World::new(doc, RunMode::Play));
    rt.bind_globals().unwrap();

    // Prime initial full scan.
    refresh(&rt.lua, true).unwrap();
    assert_eq!(
        media(&rt.lua).unwrap().sound_assets.get(&snd).map(String::as_str),
        Some("rbxassetid://1001")
    );

    // Simulate replication / Properties edit / Undo-Redo writing SoundId directly on Document.
    {
        let mut w = world(&rt.lua).unwrap();
        let d = w.dm();
        d.dom
            .get_by_ref_mut(snd)
            .unwrap()
            .properties
            .insert(ustr("SoundId"), Variant::String("rbxassetid://2002".into()));
        d.mark_prop(snd, ustr("SoundId"));
    }
    refresh(&rt.lua, true).unwrap();
    assert_eq!(
        media(&rt.lua).unwrap().sound_assets.get(&snd).map(String::as_str),
        Some("rbxassetid://2002"),
        "incremental scan must pick up replicated/edited SoundId"
    );

    // Clearing SoundId and setting AudioContent directly on Document must also be picked up.
    {
        let mut w = world(&rt.lua).unwrap();
        let d = w.dm();
        let props = &mut d.dom.get_by_ref_mut(snd).unwrap().properties;
        props.insert(ustr("SoundId"), Variant::String(String::new()));
        props.insert(
            ustr("AudioContent"),
            Variant::Content(rbx_dom_weak::types::Content::from_uri("rbxassetid://3003")),
        );
        d.mark_prop(snd, ustr("AudioContent"));
    }
    refresh(&rt.lua, true).unwrap();
    assert_eq!(
        media(&rt.lua).unwrap().sound_assets.get(&snd).map(String::as_str),
        Some("rbxassetid://3003"),
        "incremental scan must pick up replicated/edited AudioContent"
    );
}
