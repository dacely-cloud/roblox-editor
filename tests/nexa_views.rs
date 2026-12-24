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

/// Saves a new place that `script` fills.
fn build(home: &Path, place: &Path, script: &str) {
    let mut edit = worker(home).arg("--nexa-edit").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let request = json!({"output": place, "depth": 0, "script": script});
    edit.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
    let edited = edit.wait_with_output().unwrap();
    assert!(edited.status.success(), "{edited:?}");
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
    build(&tmp.0, &place, script);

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

/// Nobody can see in a picture that something is missing from it, so its row
/// names the parts whose mesh did not load, and only those.
#[test]
fn a_view_names_the_parts_it_lacks() {
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-lacks-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();
    let place = tmp.0.join("place.rbxl");
    let script = r#"
        local function part(name, at)
            local part = Instance.new("Part")
            part.Name, part.Anchored, part.Position, part.Parent = name, true, at, workspace
            return part
        end
        part("Whole", Vector3.new(-4, 5, 0))
        for name, transparency in {Monster = 0, Trigger = 1} do
            local lacking = part(name, Vector3.new(4, 5, 0))
            lacking.Transparency = transparency
            local mesh = Instance.new("SpecialMesh", lacking)
            mesh.MeshType, mesh.MeshId = Enum.MeshType.FileMesh, "rbxassetid://123456789012"
        end
    "#;
    build(&tmp.0, &place, script);
    let (picture, result) = (tmp.0.join("view.png"), tmp.0.join("result.json"));
    let views = json!([{"output": picture, "at": 1, "camera": [0.0, 5.0, 14.0, 0.0, 5.0, 0.0, 70.0]}]);
    let run = worker(&tmp.0)
        .arg(&place)
        .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "30hz", "--window", "320x200"])
        .args(["--nexa-views", &views.to_string(), "--result"])
        .arg(&result)
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&result).unwrap()).unwrap();
    let undrawn = report["views"][0]["stats"]["undrawn"].as_array().unwrap_or_else(|| panic!("{}", report["views"]));
    let lacks: Vec<_> = undrawn.iter().filter(|row| row["lacks"] == "mesh").collect();
    assert_eq!(lacks.len(), undrawn.len(), "{undrawn:?}");
    let named: Vec<_> = lacks.iter().map(|row| (row["part"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
    assert_eq!(named, [("Workspace.Monster", "rbxassetid://123456789012")]);
    assert!(lacks[0]["why"].as_str().unwrap().contains("not"), "{lacks:?}");
}

/// The signs of a world belong to its shots; what lies over the view does
/// not, unless the film asks for the interface.
#[test]
fn a_film_keeps_signs_and_leaves_the_interface_out() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-signs-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();
    let place = tmp.0.join("place.rbxl");
    let script = r#"
        local function fill(class, color, parent)
            local shape = Instance.new(class, parent)
            shape.Size, shape.BackgroundColor3, shape.BorderSizePixel = UDim2.fromScale(1, 1), color, 0
            return shape
        end
        for name, x in {Frame = -5, CanvasGroup = 5} do
            local board = Instance.new("Part")
            board.Anchored, board.Size, board.Position = true, Vector3.new(6, 6, 1), Vector3.new(x, 5, 0)
            board.Color, board.Parent = Color3.new(), workspace
            local sign = Instance.new("SurfaceGui", board)
            sign.Face, sign.LightInfluence = Enum.NormalId.Back, 0
            fill(name, if x < 0 then Color3.new(0, 1, 0) else Color3.new(1, 0, 0), sign)
        end
        local screen = Instance.new("ScreenGui", game:GetService("StarterGui"))
        fill("Frame", Color3.new(0, 0, 1), screen).Size = UDim2.fromScale(1, 0.1)
        local look = Instance.new("LocalScript", game:GetService("StarterPlayer").StarterPlayerScripts)
        look.Source = [[
            game:GetService("RunService"):BindToRenderStep("Look", 3000, function()
                local camera = workspace.CurrentCamera
                camera.CameraType = Enum.CameraType.Scriptable
                camera.CFrame = CFrame.lookAt(Vector3.new(0, 5, 14), Vector3.new(0, 5, 0))
            end)
        ]]
    "#;
    build(&tmp.0, &place, script);
    for gui in [false, true] {
        let [movie, report, picture] = ["mp4", "json", "png"].map(|kind| tmp.0.join(format!("{gui}.{kind}")));
        let film = json!({"output": movie, "report": report, "fps": 20, "frames": 2, "after": 0.3, "gui": gui});
        let run = worker(&tmp.0)
            .arg(&place)
            .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "60hz", "--window", "320x200"])
            .args(["--nexa-film", &film.to_string()])
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        let still = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&movie).args(["-frames:v", "1"]).arg(&picture).status().unwrap();
        assert!(still.success());
        let [group, frame, interface] = tints(&picture);
        assert!(group > 500 && frame > 500, "gui {gui}: {group} pixels of the CanvasGroup, {frame} of the Frame");
        assert_eq!(interface > 500, gui, "gui {gui}: {interface} pixels of the ScreenGui");
    }
}
