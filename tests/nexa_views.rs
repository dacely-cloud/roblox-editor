//! `--nexa-views` with drawing offline, as Nexa takes its pictures. The
//! views run in the worker process: nothing but a view draws a frame there.

use serde_json::json;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn worker(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_roblox-editor"));
    command
        .current_dir(home)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", home)
        .env("ROBLOX_EDITOR_CACHE_DIR", home)
        .env("ROBLOX_EDITOR_NEXA_OFFLINE", "1")
        .env("ROBLOX_EDITOR_OFFLINE", "1")
        .env("ROBLOX_EDITOR_NO_AUDIO", "1");
    command
}

/// The pixels of a picture that are clearly red, clearly green and clearly blue.
fn tints(path: &Path) -> [usize; 3] {
    let image = image::open(path).unwrap().into_rgb8();
    [0, 1, 2].map(|c| {
        image
            .pixels()
            .filter(|p| p[c] > 110 && (0..3).all(|other| other == c || u32::from(p[other]) * 2 < u32::from(p[c])))
            .count()
    })
}

/// A view draws nothing after its last frame, so its picture has to come from
/// that one. The layered particles of a ParticleEmitter2D on a SurfaceGui
/// show as the frame before painted them, also in a run's only picture.
#[test]
fn a_view_shows_the_place_and_what_its_surface_guis_paint() {
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-views-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();
    let place = tmp.0.join("place.rbxl");
    let mut edit = worker(&tmp.0).arg("--nexa-edit").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let script = r#"
        local function block(name, at, color)
            local part = Instance.new("Part")
            part.Name, part.Anchored, part.Size, part.Position = name, true, Vector3.new(6, 6, 1), at
            part.Color, part.Material = color, Enum.Material.Neon
            part.Parent = workspace
            return part
        end
        block("Block", Vector3.new(-8, 5, 0), Color3.new(0, 0, 1))
        local function screen(name, at)
            local gui = Instance.new("SurfaceGui", block(name, at, Color3.new(0, 0, 0)))
            gui.Face, gui.LightInfluence = Enum.NormalId.Back, 0
            return gui
        end
        local group = Instance.new("CanvasGroup", screen("Canvas", Vector3.new(0, 5, 0)))
        group.Size, group.BackgroundColor3 = UDim2.fromScale(1, 1), Color3.new(1, 0, 0)
        local area = Instance.new("Frame", screen("Particles", Vector3.new(8, 5, 0)))
        area.Size, area.BackgroundTransparency = UDim2.fromScale(1, 1), 1
        local emitter = Instance.new("ParticleEmitter2D", area)
        emitter.Rate, emitter.Lifetime = 400, NumberRange.new(5)
        emitter.Color = ColorSequence.new(Color3.new(0, 1, 0))
        emitter.AlphaErosion = NumberSequence.new(0, 0.1)
    "#;
    let request = json!({"output": place, "depth": 0, "script": script});
    edit.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
    let edited = edit.wait_with_output().unwrap();
    assert!(edited.status.success(), "{edited:?}");

    let camera = [0.0, 5.0, 14.0, 0.0, 5.0, 0.0, 70.0];
    for names in [&["single"][..], &["first", "second"]] {
        let files: Vec<PathBuf> = names.iter().map(|name| tmp.0.join(name).with_extension("png")).collect();
        let views: Vec<_> = files.iter().enumerate().map(|(i, file)| json!({"output": file, "at": 1 + i, "camera": camera})).collect();
        let run = worker(&tmp.0)
            .arg(&place)
            .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "30hz", "--window", "320x200"])
            .args(["--nexa-views", &serde_json::to_string(&views).unwrap()])
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        for file in &files {
            let [canvas, particles, block] = tints(file);
            assert!(
                canvas > 500 && particles > 500 && block > 500,
                "{}: {canvas} pixels of the canvas, {particles} of the particles, {block} of the block",
                file.display()
            );
        }
    }
}
