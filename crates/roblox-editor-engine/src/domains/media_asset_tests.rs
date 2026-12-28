use roblox_editor_core::doc::Document;
use crate::runtime::{RunMode, Runtime, Side, World};

fn run(code: &str) -> Vec<String> {
    run_for(code, 1)
}

pub(super) fn run_for(code: &str, frames: usize) -> Vec<String> {
    let rt = Runtime::new().unwrap();
    let mut w = World::new(Document::new_place(), RunMode::Run);
    w.side = Side::Client;
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.lua.load(code).set_name("=t").exec().unwrap();
    for _ in 0..frames {
        rt.step(1.0 / 60.0);
    }
    rt.leave().output.iter().map(|(_, t)| t.split("  —").next().unwrap_or("").to_string()).collect()
}

/// AudioStreamWriter -> Wire -> AudioStreamReader: pins, GetConnectedWires
/// (empty without a wire and containing the wire from both ends with one),
/// and WiringChanged(connected, pin, wire, other) on connect and destroy.
#[test]
fn stream_reader_writer_pins_wires_and_wiring_changed() {
    let out = run_for(
        r#"
        local wr = Instance.new("AudioStreamWriter")
        wr.Name = "W"
        wr.Parent = workspace
        local rd = Instance.new("AudioStreamReader")
        rd.Name = "R"
        rd.Parent = workspace
        print("pins", #wr:GetInputPins(), wr:GetOutputPins()[1], #wr:GetOutputPins(),
            rd:GetInputPins()[1], #rd:GetInputPins(), #rd:GetOutputPins())
        print("unwired", #wr:GetConnectedWires("Output"), #rd:GetConnectedWires("Input"))
        local function log(who)
            return function(connected, pin, wire, other)
                print("wiring", who, connected, pin, wire.Name, other.Name)
            end
        end
        wr.WiringChanged:Connect(log("W"))
        rd.WiringChanged:Connect(log("R"))
        local w = Instance.new("Wire")
        w.Name = "Link"
        w.SourceInstance, w.TargetInstance = wr, rd
        w.Parent = workspace
        task.defer(function()
            print("connected", w.Connected, w.SourceName, w.TargetName)
            local a, b = wr:GetConnectedWires("Output"), rd:GetConnectedWires("Input")
            print("wired", #a, a[1] == w, #b, b[1] == w)
            print("wrong pin", #wr:GetConnectedWires("Input"), #rd:GetConnectedWires("Output"))
            -- A reader has no output pin, so it cannot be a source.
            local back = Instance.new("Wire")
            back.Parent = workspace
            back.SourceInstance, back.TargetInstance = rd, wr
            print("reversed", back.Connected)
            w:Destroy()
        end)
    "#,
        6,
    );
    for want in [
        "pins 0 Output 1 Input 1 0",
        "unwired 0 0",
        "wiring W true Output Link R",
        "wiring R true Input Link W",
        "connected true Output Input",
        "wired 1 true 1 true",
        "wrong pin 0 0",
        "reversed false",
        "wiring W false Output Link R",
        "wiring R false Input Link W",
    ] {
        assert!(out.iter().any(|l| l == want), "{want:?} not in {out:?}");
    }
    let at = |s: &str| out.iter().position(|l| l == s).unwrap();
    assert!(at("wiring W true Output Link R") < at("wiring R true Input Link W"), "{out:?}");
    assert!(at("wired 1 true 1 true") < at("wiring W false Output Link R"), "{out:?}");
    assert!(out.iter().any(|l| l.contains("has no \"Output\" output pin")), "{out:?}");
}

/// A writer wired into a rendered graph carries what was written: an
/// AudioAnalyzer fed by it measures the samples (a constant 0.5 -> RMS
/// and peak 0.5), and a reader on the same writer receives them.
#[test]
fn stream_writer_wired_into_a_rendered_graph_carries_its_samples() {
    let out = run_for(
        r#"
        local wr = Instance.new("AudioStreamWriter")
        wr.Parent = workspace
        local an = Instance.new("AudioAnalyzer")
        an.Parent = workspace
        local rd = Instance.new("AudioStreamReader")
        rd.Parent = workspace
        local a = Instance.new("Wire")
        a.SourceInstance, a.TargetInstance, a.Parent = wr, an, workspace
        local b = Instance.new("Wire")
        b.SourceInstance, b.TargetInstance, b.Parent = wr, rd, workspace
        local src = buffer.create(256 * 4)
        for i = 0, 255 do buffer.writef32(src, i * 4, 0.5) end
        task.spawn(function()
            for _ = 1, 4 do
                wr:Write({ src })
                task.wait()
            end
            local into = buffer.create(256 * 4)
            local got = rd:Read({ into })
            print("graph", a.Connected, b.Connected, an.RmsLevel, an.PeakLevel,
                got, buffer.readf32(into, 0), buffer.readf32(into, 255 * 4))
        end)
    "#,
        10,
    );
    assert!(out.iter().any(|l| l == "graph true true 0.5 0.5 256 0.5 0.5"), "{out:?}");
}

/// Write -> Wire -> Read through the per-frame render: the writer's ring
/// is bounded (Write returns the frames that fit, Space shrinks and
/// recovers once the graph consumes them), the reader gets the exact
/// samples, Peek leaves them and Read removes them. SampleRate and
/// SampleFormat are fixed at 48000 / Float32.
#[test]
fn stream_writer_samples_reach_a_wired_reader() {
    let out = run_for(
        r#"
        local wr = Instance.new("AudioStreamWriter")
        wr.Parent = workspace
        local rd = Instance.new("AudioStreamReader")
        rd.Parent = workspace
        local w = Instance.new("Wire")
        w.SourceInstance, w.TargetInstance, w.Parent = wr, rd, workspace
        print("format", wr.SampleRate, rd.SampleRate, wr.SampleFormat, rd.SampleFormat)
        print("space", wr:Space())
        wr.WindowSize, rd.WindowSize = Enum.AudioWindowSize.Small, Enum.AudioWindowSize.Small
        print("small", wr:Space())
        local src = buffer.create(200 * 4)
        for i = 0, 199 do buffer.writef32(src, i * 4, (i + 1) / 256) end
        print("wrote", wr:Write({ src }), wr:Space())
        local more = buffer.create(300 * 4)
        for i = 0, 299 do buffer.writef32(more, i * 4, -1) end
        print("full", wr:Write({ more }), wr:Space())
        print("arity", pcall(wr.Write, wr, {}), pcall(rd.Read, rd, { src, src }) == false)
        task.spawn(function()
            task.wait(0.05)
            print("recovered", wr:Space())
            local a, b = buffer.create(100 * 4), buffer.create(100 * 4)
            local n1, n2 = rd:Peek({ a }), rd:Peek({ b })
            print("peek", n1, n2, buffer.readf32(a, 0) * 256, buffer.readf32(b, 99 * 4) * 256)
            local r1 = buffer.create(100 * 4)
            print("read", rd:Read({ r1 }), buffer.readf32(r1, 0) * 256, buffer.readf32(r1, 99 * 4) * 256)
            local r2 = buffer.create(400 * 4)
            print("rest", rd:Read({ r2 }), buffer.readf32(r2, 0) * 256, buffer.readf32(r2, 99 * 4) * 256,
                buffer.readf32(r2, 100 * 4), buffer.readf32(r2, 155 * 4))
            print("empty", rd:Read({ r2 }), rd:Peek({ r2 }))
        end)
    "#,
        8,
    );
    for want in [
        "format 48000 48000 Enum.AudioSampleFormat.Float32 Enum.AudioSampleFormat.Float32",
        "space 1024",
        "small 256",
        "wrote 200 56",
        "full 56 0",
        "recovered 256",
        "peek 100 100 1 100",
        "read 100 1 100",
        "rest 156 101 200 -1 -1",
        "empty 0 0",
    ] {
        assert!(out.iter().any(|l| l == want), "{want:?} not in {out:?}");
    }
    assert!(out.iter().any(|l| l.starts_with("arity false") && l.ends_with(" true")), "{out:?}");
}

#[test]
fn api_tail_legacy_sound_methods() {
    run(r#"
        local s = Instance.new("Sound")
        assert(s.play ~= s.Play and s.stop ~= s.Stop)
        assert(s.pause ~= s.Pause and s.resume ~= s.Resume)
        s:play()
        assert(s.Playing)
        s:pause()
        assert(not s.Playing)
        s:resume()
        assert(s.Playing)
        s:stop()
        assert(not s.Playing)
        assert(not pcall(s.play, workspace))
    "#);
}

/// playSoundFromSource (Laser Tag): Clone a template, parent it to a bus,
/// wire it, Play, Ended:Once(Destroy). Studio: the unparented clone
/// isn't loaded (IsReady false, TimeLength 0), it loads and plays once
/// parented, Ended fires once at its length and the clone is destroyed.
#[test]
fn cloned_player_loads_when_parented_and_ends_once() {
    let id = "rbxassetid://9900012026";
    super::pcm_store(id, std::sync::Arc::new(crate::audio::Pcm { rate: 48000, chans: vec![vec![0.25; 4800]; 2] }));
    let out = run_for(
        r#"
        local bus = Instance.new("AudioFader")
        bus.Parent = workspace
        local out = Instance.new("AudioDeviceOutput")
        out.Parent = workspace
        local w0 = Instance.new("Wire")
        w0.SourceInstance, w0.TargetInstance, w0.Parent = bus, out, bus
        local t = Instance.new("AudioPlayer")
        t.Asset = "rbxassetid://9900012026"
        t.Parent = workspace
        print("template", t.IsReady, t.TimeLength)
        local c = t:Clone()
        print("clone", c.IsReady, c.TimeLength)
        c.Parent = bus
        local w = Instance.new("Wire")
        w.SourceInstance, w.TargetInstance, w.Parent = c, bus, c
        c:Play()
        print("parented", c.IsReady, c.TimeLength, c.IsPlaying)
        local n = 0
        c.Ended:Connect(function()
            n += 1
            print("ended", n, c.IsPlaying)
            c:Destroy()
        end)
    "#,
        12,
    );
    // (the template's own load takes a frame; the clone shares it and is
    // ready as it comes in: REE audio_player "parented: ready false",
    // "with a Sound holding it: ready true")
    for want in ["template false 0", "clone false 0", "parented true 0.1 true", "ended 1 false"] {
        assert!(out.iter().any(|l| l == want), "{want:?} not in {out:?}");
    }
    assert!(!out.iter().any(|l| l.starts_with("ended 2")), "{out:?}");
}

/// TECHDEV's SoundSet:Play (sword draw / sheathe / hit): Clone a loaded
/// template Sound, parent it to a part, Play, `task.delay(TimeLength,
/// Destroy)`. Studio 0.748, measured on Client and Server in Play and in
/// Edit (checks/sound-clone-load): the unparented clone reads IsLoaded
/// false / TimeLength 0; parented, it reads true and the asset's length on
/// the next line; a clone under a Model is loaded once the Model is
/// parented; unparented again it reads false / 0. Roblox editor waited for the
/// 4 Hz media scan, so TimeLength read 0 and the sound was destroyed the
/// next frame, silent.
#[test]
fn cloned_sound_is_loaded_once_parented_in_play() {
    let id = "rbxassetid://9900012031";
    super::pcm_store(id, std::sync::Arc::new(crate::audio::Pcm { rate: 48000, chans: vec![vec![0.25; 4800]; 2] }));
    let out = run_for(
        r#"
        task.spawn(function()
        local folder = Instance.new("Folder")
        folder.Parent = game:GetService("ReplicatedStorage")
        local t = Instance.new("Sound")
        t.SoundId = "rbxassetid://9900012031"
        t.Parent = folder
        print("template", t.IsLoaded, t.TimeLength)
        local part = Instance.new("Part")
        part.Parent = workspace
        local c = t:Clone()
        print("clone", c.IsLoaded, c.TimeLength)
        c.Parent = part
        print("parented", c.IsLoaded, c.TimeLength)
        c:Play()
        local gone = false
        task.delay(c.TimeLength, function() gone = true; c:Destroy() end)
        task.wait()
        print("next frame", c.Parent ~= nil, gone, c.IsPlaying)
        local m = Instance.new("Model")
        local mp = Instance.new("Part")
        mp.Parent = m
        local c2 = t:Clone()
        c2.Parent = mp
        print("in model", c2.IsLoaded, c2.TimeLength)
        m.Parent = workspace
        print("model parented", c2.IsLoaded, c2.TimeLength)
        c2.Parent = nil
        print("unparented", c2.IsLoaded, c2.TimeLength)
        local n = Instance.new("Sound")
        n.SoundId = "rbxassetid://9900012031"
        print("new", n.IsLoaded, n.TimeLength)
        n.Parent = part
        print("new parented", n.IsLoaded, n.TimeLength)
        end)
    "#,
        3,
    );
    for want in [
        "template true 0.1",
        "clone false 0",
        "parented true 0.1",
        "next frame true false true",
        "in model false 0",
        "model parented true 0.1",
        "unparented false 0",
        "new false 0",
        "new parented true 0.1",
    ] {
        assert!(out.iter().any(|l| l == want), "{want:?} not in {out:?}");
    }
}

/// Laser Tag's AudioPlayers load with the id in AudioContent (Studio
/// saves Asset there); `Asset` reads it back like Studio, and setting
/// either keeps the other in step (2026-11-12: Asset read "").
#[test]
fn audio_player_asset_and_audio_content_are_one_property() {
    let out = run(r#"
        local p = Instance.new("AudioPlayer")
        p.AudioContent = Content.fromUri("rbxassetid://17682716783")
        print("a", p.Asset)
        p.Asset = "rbxassetid://17686647820"
        print("b", p.AudioContent.Uri, p.Asset)
        print("c", Instance.new("AudioPlayer").Asset == "")
    "#);
    assert!(out.iter().any(|l| l == "a rbxassetid://17682716783"), "{out:?}");
    assert!(out.iter().any(|l| l == "b rbxassetid://17686647820 rbxassetid://17686647820"), "{out:?}");
    assert!(out.iter().any(|l| l == "c true"), "{out:?}");
}

#[test]
fn edit_mode_loads_touched_sounds_and_allows_play_local_sound_without_place_scan() {
    let id = "rbxassetid://9900012099";
    let bulk = "rbxassetid://9900012098";
    super::pcm_store(id, std::sync::Arc::new(crate::audio::Pcm { rate: 48000, chans: vec![vec![0.25; 16300]; 2] }));
    super::pcm_store(bulk, std::sync::Arc::new(crate::audio::Pcm { rate: 48000, chans: vec![vec![0.1; 48000]; 2] }));

    let mut doc = Document::new_place();
    let ws = doc.workspace().unwrap();
    let pre = doc.dom.insert(
        ws,
        rbx_dom_weak::InstanceBuilder::new("Sound")
            .with_name("PreExisting")
            .with_property("SoundId", rbx_dom_weak::types::Variant::ContentId(bulk.into())),
    );

    let rt = Runtime::new().unwrap();
    let w = World::new(doc, RunMode::Edit);
    rt.enter(w);
    rt.bind_globals().unwrap();
    rt.step(1.0 / 60.0);
    // Place-wide scan must stay skipped in Edit mode: pre-existing untouched sound is not loaded.
    assert!(!crate::runtime::world(&rt.lua).unwrap().input.sound_len.contains_key(&pre));

    rt.lua
        .load(
            r#"
            local SS = game:GetService("SoundService")
            local s = Instance.new("Sound")
            s.SoundId = "rbxassetid://9900012099"
            assert(not s.IsLoaded and s.TimeLength == 0, "unparented sound must stay unloaded in Edit")
            s.Parent = workspace
            assert(s.IsLoaded and math.abs(s.TimeLength - (16300 / 48000)) < 1e-4, "parented sound must load in Edit")
            local ok, err = pcall(function() SS:PlayLocalSound(s) end)
            assert(ok, "PlayLocalSound must work in Edit: " .. tostring(err))
            assert(not s.Playing and not s.IsPlaying)
            s.Parent = nil
            assert(not s.IsLoaded and s.TimeLength == 0, "unparented sound must unload in Edit")
            -- Studio 0.748 Edit semantics: Play/Pause/Resume/Stop/Playing update flags and fire
            -- events without starting audible playback or advancing TimePosition.
            local pre = workspace:FindFirstChild("PreExisting")
            assert(not pre.IsLoaded)
            local evs = {}
            for _, name in { "Played", "Paused", "Resumed", "Stopped", "Ended", "DidLoop" } do
                pre[name]:Connect(function() table.insert(evs, name) end)
            end
            pre.TimePosition = 0.25
            pre:Play()
            assert(pre.IsLoaded and math.abs(pre.TimeLength - 1.0) < 1e-4)
            assert(pre.Playing and pre.IsPlaying and not pre.IsPaused and math.abs(pre.TimePosition - 0.25) < 1e-6)
            pre:Pause()
            assert(not pre.Playing and not pre.IsPlaying and pre.IsPaused and math.abs(pre.TimePosition - 0.25) < 1e-6)
            pre:Resume()
            assert(pre.Playing and pre.IsPlaying and not pre.IsPaused and math.abs(pre.TimePosition - 0.25) < 1e-6)
            pre:Stop()
            assert(not pre.Playing and not pre.IsPlaying and pre.IsPaused and pre.TimePosition == 0)
            pre.TimePosition = 0.15
            pre.Playing = true
            assert(pre.Playing and pre.IsPlaying and not pre.IsPaused and math.abs(pre.TimePosition - 0.15) < 1e-6)
            pre.Playing = false
            assert(not pre.Playing and not pre.IsPlaying and pre.IsPaused and math.abs(pre.TimePosition - 0.15) < 1e-6)
            assert(table.concat(evs, ",") == "Played,Paused,Resumed,Stopped", "unexpected events: " .. table.concat(evs, ","))
            "#,
        )
        .set_name("=edit_sound_test")
        .exec()
        .unwrap();
    rt.step(1.0 / 60.0);
    let w = rt.leave();
    assert!(
        w.requests.sounds.iter().any(|(_, c)| *c == crate::runtime::ext::SoundCmd::PlayLocal),
        "PlayLocalSound should queue a PlayLocal request"
    );
    assert!(
        !w.requests.sounds.iter().any(|(r, c)| *r == pre && *c != crate::runtime::ext::SoundCmd::PlayLocal),
        "Play/Pause/Resume/Stop in Edit must not queue audible playback"
    );
}

#[test]
fn wire_endpoint_moves_still_change_connection() {
    let out = run_for(
        r#"
        local wr = Instance.new("AudioStreamWriter", workspace)
        local rd = Instance.new("AudioStreamReader", workspace)
        local w = Instance.new("Wire")
        w.SourceInstance, w.TargetInstance = wr, rd
        w.Parent = workspace
        rd.WiringChanged:Connect(function(connected) print("reader", connected) end)
        task.defer(function()
            print("start", w.Connected)
            wr.Parent = nil
            print("source out", w.Connected)
            wr.Parent = workspace
            task.defer(function()
                print("source in", w.Connected)
                w.Parent = nil
                print("wire out", w.Connected)
                w.Parent = workspace
                task.defer(function() print("wire in", w.Connected) end)
            end)
        end)
        "#,
        4,
    );
    for line in ["start true", "source out false", "source in true", "wire out false", "wire in true"] {
        assert!(out.iter().any(|t| t.starts_with(line)), "{line}: {out:?}");
    }
    assert!(out.iter().any(|t| t.starts_with("reader false")), "{out:?}");
}
