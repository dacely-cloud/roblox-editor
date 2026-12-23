use super::*;
use roblox_editor_core::doc::Document;
use rbx_dom_weak::InstanceBuilder;

/// Four frames of 0.1, 0.2, 0.1 and 0.2 s.
fn gif() -> Vec<u8> {
    let mut out = Vec::new();
    let mut e = image::codecs::gif::GifEncoder::new(&mut out);
    for (i, ms) in [100, 200, 100, 200].into_iter().enumerate() {
        let picture = image::RgbaImage::from_pixel(8, 8, image::Rgba([60 * i as u8, 0, 0, 255]));
        e.encode_frame(image::Frame::from_parts(picture, 0, 0, image::Delay::from_numer_denom_ms(ms, 1))).unwrap();
    }
    drop(e);
    out
}

/// A label with an AnimationPlayer playing `uri`, and `src` run as a Script
/// for `frames` steps of 1/50 s.
fn run(uri: &str, src: &str, frames: usize) -> (Vec<String>, Option<Shown>) {
    let mut d = Document::new_place();
    let ws = d.find_child(d.dom.root_ref(), "Workspace").unwrap();
    let gui = d.dom.insert(ws, InstanceBuilder::new("BillboardGui").with_name("Gui"));
    let label = d.dom.insert(gui, InstanceBuilder::new("ImageLabel").with_name("Label"));
    d.dom.insert(
        label,
        InstanceBuilder::new("AnimationPlayer")
            .with_name("Player")
            .with_property("AnimationContent", Variant::Content(rbx_dom_weak::types::Content::from_uri(uri))),
    );
    let sss = d.find_child(d.dom.root_ref(), "ServerScriptService").unwrap();
    let src = format!("local label = workspace.Gui.Label\nlocal p = label.Player\nlocal ACP = game:GetService('AnimationClipProvider')\n{src}");
    let s = d.dom.insert(sss, InstanceBuilder::new("Script").with_name("T").with_property("Source", src));
    // (decoded before the first frame, so frames count from the start)
    while matches!(content(uri), Content::Loading) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(d, RunMode::Run));
    rt.bind_globals().unwrap();
    rt.run_script(s);
    for _ in 0..frames {
        rt.step(0.02);
    }
    let seen = {
        let w = world(&rt.lua).unwrap();
        shown(w.d(), label)
    };
    (rt.leave().output.into_iter().map(|(_, t)| t).collect(), seen)
}

fn pass(uri: &str, src: &str, frames: usize) -> Option<Shown> {
    let (out, seen) = run(uri, &format!("{src}\nprint('pass')"), frames);
    assert!(out.iter().any(|t| t.starts_with("pass")), "{out:?}");
    seen
}

fn registered(name: &str) -> String {
    let uri = format!("rbxtemp://roblox-editor/test-animated-{name}");
    roblox_editor_core::assets::register_generated(&uri, gif());
    uri
}

/// AutoPlay and Loop, the parameters, seeking, and what the label shows.
#[test]
fn plays_by_itself_and_loops() {
    let seen = pass(
        &registered("loop"),
        r#"
assert(p.AutoPlay and p.Loop and p.Enabled and p.Speed == 1)
task.wait(0.25)
assert(p.IsPlaying and p.TimePosition > 0.1 and p.TimePosition < 0.3, p.TimePosition)
assert(p:GetParameter("Clip") == "default", p:GetParameter("Clip"))
assert(p:GetParameter("CurrentFrame") == 2, p:GetParameter("CurrentFrame"))
task.wait(0.6)
assert(p.IsPlaying and p.TimePosition < 0.6, p.TimePosition)
p.Speed = 0
p:SetParameter("CurrentFrame", 3)
assert(math.abs(p.TimePosition - 0.3) < 1e-6 and p:GetParameter("CurrentFrame") == 3)
p.TimePosition = 0.45
assert(p:GetParameter("CurrentFrame") == 4)
assert(p:GetParameter("Nothing") == nil)
assert(label.Image == "")
"#,
        70,
    );
    let seen = seen.expect("the label shows a frame");
    assert_eq!(seen.size, [8.0, 8.0]);
    let Content::Ready(a) = content(&registered("loop")) else { panic!() };
    assert_eq!(seen.offset, a.frames[3].offset);
}

/// Pause resumes, Stop keeps the frame and starts over, Ended and Stopped.
#[test]
fn pause_stop_and_the_events() {
    pass(
        &registered("events"),
        r#"
local ended, stopped = 0, 0
p.Ended:Connect(function() ended += 1 end)
p.Stopped:Connect(function() stopped += 1 end)
p.Loop = false
task.wait(0.2)
p:Pause()
local at = p.TimePosition
assert(not p.IsPlaying and at > 0.1)
task.wait(0.1)
assert(p.TimePosition == at)
p:Play()
assert(p.IsPlaying and p.TimePosition == at, "resumes")
task.wait(0.1)
assert(p.TimePosition > at)
p:Stop()
local kept = p.TimePosition
task.wait(0.06)
assert(stopped == 1 and ended == 0 and kept > at and p.TimePosition == kept)
p:Stop()
p:Play()
assert(p.TimePosition == 0, "starts over")
task.wait(0.75)
assert(ended == 1 and stopped == 1 and not p.IsPlaying, `{ended} {stopped}`)
assert(p:GetParameter("CurrentFrame") == 4, "the last frame stays")
p.Speed = -1
p:Play()
assert(p:GetParameter("CurrentFrame") == 4)
task.wait(0.54)
assert(p:GetParameter("CurrentFrame") == 1, p:GetParameter("CurrentFrame"))
task.wait(0.3)
assert(ended == 2 and not p.IsPlaying)
"#,
        140,
    );
}

/// AnimationClipProvider reads the clips and makes new ones.
#[test]
fn clips_are_read_and_made() {
    let uri = registered("clips");
    pass(
        &uri,
        r#"
local content = p.AnimationContent
local heard
ACP:GetAnimatedImageClipsChangedSignal(content):Connect(function(names) heard = names end)
local names = ACP:GetAnimatedImageClipsAsync(content)
assert(#names == 1 and names[1] == "default")
local clip = ACP:GetAnimatedImageClipFramesAsync(content, "default")
assert(#clip == 4 and clip[2].Duration == 0.2 and clip[1].FrameName ~= clip[2].FrameName)
assert(ACP:GetAnimatedImageFrameIndexAtTimeAsync(content, "default", 0.35) == 3)
ACP:AddAnimatedImageClipAsync(content, "Limp", {
    { FrameName = clip[4].FrameName, Duration = 0.4 },
    { FrameName = clip[1].FrameName, Duration = 0.2 },
})
task.wait()
assert(heard and #heard == 2 and heard[2] == "Limp")
p:SetParameter("Clip", "Limp")
assert(p:GetParameter("Clip") == "Limp" and p.TimePosition == 0)
task.wait(0.45)
assert(p:GetParameter("CurrentFrame") == 2)
p:SetParameter("Clip")
assert(p:GetParameter("Clip") == "default")
assert(not pcall(function() ACP:GetAnimatedImageClipFramesAsync(content, "None") end))
assert(not pcall(function() ACP:AddAnimatedImageClipAsync(content, "Bad", { { FrameName = "nope", Duration = 1 } }) end))
assert(not pcall(function() ACP:GetAnimatedImageClipsAsync("rbxassetid://1") end))
"#,
        60,
    );
}

/// Content that is no animation says so once and leaves the label its Image.
#[test]
fn a_content_that_fails_is_reported_once() {
    let uri = "rbxtemp://roblox-editor/test-animated-bad";
    roblox_editor_core::assets::register_generated(uri, b"<roblox!".to_vec());
    let (out, seen) = run(uri, "task.wait(0.1) p:Play() task.wait(0.1) print(p:GetParameter('Clip'))", 30);
    assert_eq!(out.iter().filter(|t| t.contains("failed to load")).count(), 1, "{out:?}");
    assert!(seen.is_none());
}

/// The clip that was picked saves with the place; the state of playing doesn't.
#[test]
fn the_clip_is_kept_with_the_player() {
    pass(
        &registered("track"),
        r#"
p:SetParameter("Clip", "default")
local copy = p:Clone()
assert(copy:GetParameter("Clip") == "default" and not copy.IsPlaying)
assert(not pcall(Instance.new, "AnimationPlayer"), "a game script cannot make one")
"#,
        5,
    );
}
