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
    // HOME alone doesn't hide a system Studio install on Windows or macOS.
    // The pictures and missing-mesh counts must come from the fixture alone.
    let studio = home.join("studio");
    command
        .current_dir(home)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env("HOME", home)
        .env("XDG_RUNTIME_DIR", home)
        .env("ROBLOX_EDITOR_CACHE_DIR", home)
        .env("ROBLOX_EDITOR_SETTINGS_FILE", home.join("settings.json"))
        .env("ROBLOX_EDITOR_STUDIO_DIR", &studio)
        .env("ROBLOX_EDITOR_CONTENT_DIR", studio.join("content"))
        .env_remove("ROBLOX_EDITOR_LOCAL_ASSETS")
        .env("ROBLOX_EDITOR_NO_STUDIO_FETCH", "1")
        .env("ROBLOX_EDITOR_NO_UPDATE_CHECK", "1")
        .env("ROBLOX_EDITOR_NO_PIPELINE_PREBUILD", "1")
        .env("ROBLOX_EDITOR_NEXA_OFFLINE", "1")
        .env("ROBLOX_EDITOR_OFFLINE", "1")
        .env("ROBLOX_EDITOR_NO_AUDIO", "1");
    command
}

fn render(command: &mut Command) {
    let run = command.output().expect("start offline view worker");
    assert!(run.status.success(), "view worker exited with {}\n{}", run.status, String::from_utf8_lossy(&run.stderr));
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
    let mut first_count = None;
    for names in [&["single"][..], &["first", "second"]] {
        let files: Vec<PathBuf> = names.iter().map(|name| tmp.0.join(name).with_extension("png")).collect();
        let views: Vec<_> = files.iter().enumerate().map(|(i, file)| json!({"output": file, "at": 1 + i, "camera": camera})).collect();
        render(worker(&tmp.0)
            .arg(&place)
            .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "30hz", "--window", "320x200"])
            .args(["--nexa-views", &serde_json::to_string(&views).unwrap()]));
        for (i, file) in files.iter().enumerate() {
            let [canvas, particles, block] = tints(file);
            // A warm renderer can prepare the second run faster. Its first
            // picture still represents exactly the same second of emission.
            if i == 0 {
                assert_eq!(*first_count.get_or_insert(particles), particles, "the first picture changed");
            }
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
    render(worker(&tmp.0)
        .arg(&place)
        .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "30hz", "--window", "320x200"])
        .args(["--nexa-views", &views.to_string(), "--result"])
        .arg(&result));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&result).unwrap()).unwrap();
    let undrawn = &report["views"][0]["stats"]["undrawn"];
    assert_eq!(undrawn["count"], 1, "{report}");
    assert_eq!(undrawn["parts"], json!([{"part": "Workspace.Monster", "id": "rbxassetid://123456789012"}]));
    let why = undrawn["why"].as_object().unwrap();
    assert!(why.len() == 1 && why.iter().all(|(why, count)| why.starts_with("mesh ") && *count == 1), "{undrawn}");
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
        local function character(name, x)
            local body = Instance.new("Model")
            local root = Instance.new("Part", body)
            root.Name, root.Anchored, root.Size, root.Position = "HumanoidRootPart", true, Vector3.one, Vector3.new(x, 1, 2)
            root.Transparency = 1
            local head = root:Clone()
            head.Name, head.Transparency, head.Parent = "Head", 0, body
            body.Name, body.PrimaryPart = name, root
            local humanoid = Instance.new("Humanoid", body)
            humanoid.RigType, humanoid.HealthDisplayType = Enum.HumanoidRigType.R15, Enum.HumanoidHealthDisplayType.AlwaysOn
            body.Parent = workspace
            return head
        end
        character("A Long Name Over A Head", -4)
        local bubble = Instance.new("BillboardGui", character("Speaker", 4))
        bubble.AlwaysOnTop, bubble.Size, bubble.LightInfluence = true, UDim2.fromScale(3, 1), 0
        fill("Frame", Color3.new(1, 0, 1), bubble)
        local post = Instance.new("Part", workspace)
        post.Anchored, post.Transparency, post.Position = true, 1, Vector3.new(0, 9, 2)
        local billboard = Instance.new("BillboardGui", post)
        billboard.Size, billboard.LightInfluence = UDim2.fromScale(3, 1), 0
        fill("Frame", Color3.new(1, 1, 0), billboard)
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
    let names = [false, true].map(|gui| {
        let [movie, report, picture] = ["mp4", "json", "png"].map(|kind| tmp.0.join(format!("{gui}.{kind}")));
        let film = json!({"output": movie, "report": report, "fps": 20, "frames": 2, "after": 4, "gui": gui});
        render(worker(&tmp.0)
            .arg(&place)
            .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "60hz", "--window", "320x200"])
            .args(["--nexa-film", &film.to_string()]));
        let still = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&movie).args(["-frames:v", "1"]).arg(&picture).status().unwrap();
        assert!(still.success());
        let [group, frame, interface] = tints(&picture);
        assert!(group > 500 && frame > 500, "gui {gui}: {group} pixels of the CanvasGroup, {frame} of the Frame");
        assert_eq!(interface > 500, gui, "gui {gui}: {interface} pixels of the ScreenGui");
        let image = image::open(&picture).unwrap().into_rgb8();
        let count = |like: fn([u8; 3]) -> bool| image.pixels().filter(|p| like(p.0)).count();
        let bubble = count(|[r, g, b]| r > 150 && b > 150 && g < 90);
        let billboard = count(|[r, g, b]| r > 150 && g > 150 && b < 90);
        assert!(bubble > 50 && billboard > 50, "gui {gui}: {bubble} pixels of the bubble, {billboard} of the BillboardGui");
        count(|[r, g, b]| r > 225 && g > 225 && b > 225)
    });
    assert!(names[0] + 20 < names[1], "white pixels without and with names and health bars: {names:?}");
}

/// A sleeve or a sign that a person holds before their own face is told apart
/// from what others put there, and a hat belongs to its face.
#[test]
fn a_film_report_tells_the_own_arms_before_a_face_apart() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-arms-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();
    let place = tmp.0.join("place.rbxl");
    let script = r#"
        local function person(name, x, piece, size, at)
            local body = Instance.new("Model")
            body.Name, body.Parent = name, workspace
            local function part(name, size, at)
                local made = Instance.new("Part", body)
                made.Name, made.Anchored, made.Size, made.Position = name, true, size, at + Vector3.new(x, 0, 0)
                return made
            end
            part("Head", Vector3.new(2, 2, 2), Vector3.new(0, 5, 0))
            local hand = part("RightHand", Vector3.new(0.4, 0.4, 0.4), Vector3.new(1.6, 3, -2))
            local held = part(piece, size, at)
            local weld = Instance.new("WeldConstraint", held)
            weld.Part0, weld.Part1 = if piece == "Hat" then body.Head else hand, held
        end
        person("Sleeve", -6, "Cuff", Vector3.new(1.2, 0.5, 0.2), Vector3.new(0, 4.4, -2))
        person("Sign", 0, "Board", Vector3.new(3, 3, 0.2), Vector3.new(0, 5, -2))
        person("Hatted", 6, "Hat", Vector3.new(3, 3, 0.2), Vector3.new(0, 5, -2))
        local look = Instance.new("LocalScript", game:GetService("StarterPlayer").StarterPlayerScripts)
        look.Source = [[
            game:GetService("RunService"):BindToRenderStep("Look", 3000, function()
                local camera = workspace.CurrentCamera
                camera.CameraType = Enum.CameraType.Scriptable
                camera.CFrame = CFrame.lookAt(Vector3.new(0, 5, -40), Vector3.new(0, 5, 0))
            end)
        ]]
    "#;
    build(&tmp.0, &place, script);
    let [movie, report, depth, bytes] = ["mp4", "json", "mkv", "raw"].map(|kind| tmp.0.join(format!("film.{kind}")));
    let film = json!({"output": movie, "report": report, "depth": depth, "fps": 20, "frames": 2, "after": 1, "actors": {
        "sleeve": "Workspace.Sleeve", "sign": "Workspace.Sign", "hatted": "Workspace.Hatted",
    }});
    render(worker(&tmp.0)
        .arg(&place)
        .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "60hz", "--window", "320x200"])
        .args(["--nexa-film", &film.to_string()]));
    let read: serde_json::Value = serde_json::from_slice(&std::fs::read(&report).unwrap()).unwrap();
    let seen = |who: &str| ["covered", "mouth", "hidden", "own"].map(|key| read["frames"][0]["actors"][who][key].clone());
    let free = [json!(0.0), json!(0.0), json!(false)];
    let of = |own: serde_json::Value| [free[0].clone(), free[1].clone(), free[2].clone(), own];
    assert_eq!(seen("sleeve"), of(json!({"covered": 0.2, "mouth": 1.0})), "{read}");
    assert_eq!(seen("sign"), of(json!({"covered": 1.0, "mouth": 1.0})), "{read}");
    assert_eq!(seen("hatted"), of(json!(null)), "{read}");
    // How far away things are: the sign in the middle, and the sky beside everybody.
    let raw = Command::new("ffmpeg").args(["-v", "error", "-i"]).arg(&depth).args(["-f", "rawvideo"]).arg(&bytes).status().unwrap();
    assert!(raw.success());
    let codes = std::fs::read(&bytes).unwrap();
    assert_eq!(codes.len(), 2 * 320 * 200 * 2, "two frames of 16 bits");
    let at = |x: usize, y: usize| u16::from_le_bytes([codes[(y * 320 + x) * 2], codes[(y * 320 + x) * 2 + 1]]);
    let [near, far] = ["near", "far"].map(|key| read["depth"][key].as_f64().unwrap());
    let studs = near * (far / near).powf((f64::from(at(160, 100)) - 1.0) / 65534.0);
    assert!((studs - 37.9).abs() < 0.05, "the sign is {studs} studs away");
    assert_eq!(at(20, 20), 0, "the sky is no thing");
    let cameras = read["depth"]["cameras"].as_array().unwrap();
    assert_eq!(cameras.len(), 2);
    assert_eq!(cameras[1]["cframe"][2], json!(-40.0));
}

/// What stands large and is only a shape with a colour is named. What is
/// marked as a stand-in, belongs to a figure or is small is not.
#[test]
fn a_view_names_what_is_large_and_plain() {
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-views-large-{}", std::process::id())));
    std::fs::create_dir(&tmp.0).unwrap();
    let place = tmp.0.join("place.rbxl");
    let script = r#"
        local function ball(name, x, size, parent)
            local part = Instance.new("Part")
            part.Name, part.Anchored, part.Shape = name, true, Enum.PartType.Ball
            part.Size, part.Position, part.Parent = Vector3.one * size, Vector3.new(x, 5, 0), parent
            return part
        end
        ball("Plain", 0, 7, workspace)
        local floor = Instance.new("Part", workspace)
        floor.Name, floor.Anchored, floor.Size = "Floor", true, Vector3.new(90, 1, 90)
        ball("Small", 5, 1, workspace)
        local rough = Instance.new("Folder", workspace)
        rough:SetAttribute("StandIn", true)
        ball("Rough", 8.5, 7, rough)
        local figure = Instance.new("Model", workspace)
        Instance.new("Humanoid", figure)
        ball("Limb", -8.5, 7, figure)
    "#;
    build(&tmp.0, &place, script);
    let (file, result) = (tmp.0.join("view.png"), tmp.0.join("result.json"));
    let views = json!([{"output": file, "at": 0.5, "camera": [0.0, 5.0, 10.0, 0.0, 5.0, 0.0, 70.0]}]);
    render(worker(&tmp.0)
        .arg(&place)
        .args(["--play-only", "--headless", "--from-play", "--fixed-dt", "30hz", "--window", "640x360"])
        .args(["--nexa-views", &views.to_string(), "--result"])
        .arg(&result));
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(&result).unwrap()).unwrap();
    let rows = report["views"][0]["stats"]["closeups"].as_array().cloned().unwrap_or_default();
    let mut named: Vec<_> = rows.iter().map(|it| (it["part"].as_str().unwrap(), &it["plain"], &it["free"])).collect();
    named.sort_by_key(|row| row.0);
    let (yes, no) = (json!(true), json!(false));
    assert_eq!(named, [("Workspace.Floor", &yes, &no), ("Workspace.Model.Limb", &no, &yes), ("Workspace.Plain", &yes, &yes)], "{report}");
}
