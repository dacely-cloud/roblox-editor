//! Exercise the worker process, including offline defaults and transaction boundaries.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("roblox-editor-edit-{}-{label}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn run(&self, request: Value, success: bool) -> Value {
        self.worker("--nexa-edit", request, success)
    }

    fn worker(&self, mode: &str, request: Value, success: bool) -> Value {
        self.raw(mode, request.to_string().as_bytes(), success)
    }

    fn raw(&self, mode: &str, request: &[u8], success: bool) -> Value {
        let mut child = Command::new(env!("CARGO_BIN_EXE_roblox-editor"))
            .arg(mode)
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("ROBLOX_EDITOR_NEXA_OFFLINE")
            .env("HOME", &self.0)
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(request).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.stdout.len() <= 65536);
        assert_eq!(out.status.success(), success, "{out:?}");
        let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reply["ok"], success);
        if !success {
            assert!(!reply["error"].as_str().unwrap().is_empty());
        }
        reply
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn creates_edits_imports_and_saves_without_playing() {
    let tmp = Scratch::new("roundtrip");
    let binary = tmp.0.join("scene.rbxl");
    let xml = tmp.0.join("scene.rbxlx");
    let prop = tmp.0.join("prop.rbxmx");
    fs::write(
        &prop,
        r#"<roblox version="4"><Item class="Model" referent="RBX1"><Properties><string name="Name">Bench</string></Properties></Item></roblox>"#,
    )
    .unwrap();
    let create = r#"
        assert(game:GetService("RunService"):IsEdit())
        local part = Instance.new("Part")
        part.Name = "Lamp"
        part.Anchored = true
        part.Parent = workspace
        Instance.new("ParticleEmitter", part).Rate = 23
        local anim = Instance.new("KeyframeSequence", game:GetService("ReplicatedStorage"))
        anim.Name = "Greeting"
        Instance.new("Keyframe", anim).Time = 0.25
        local program = Instance.new("Script", game:GetService("ServerScriptService"))
        program.Name = "Runtime"
        program.Source = "error('play only')"
        task.wait()
        print("edited", part.Name)
    "#;
    let reply = tmp.run(json!({"output": binary, "script": create}), true);
    assert_eq!(reply["saved"], true);
    assert!(reply["output"].to_string().contains("edited"));
    assert!(reply["tree"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["path"] == "Workspace.Lamp.ParticleEmitter"));
    let modify = r#"
        assert(workspace.Lamp.ParticleEmitter.Rate == 23)
        assert(workspace.Lamp.Bench:IsA("Model"))
        assert(game.ReplicatedStorage.Greeting.Keyframe.Time == 0.25)
        assert(game.ServerScriptService.Runtime.Source == "error('play only')")
        workspace.Lamp.Name = "Lantern"
    "#;
    tmp.run(
        json!({
            "input": binary, "output": xml, "script": modify,
            "imports": [{"path": prop, "parent": "Workspace.Lamp"}]
        }),
        true,
    );
    let reply = tmp.run(
        json!({"input": xml, "script": "assert(workspace.Lantern.Bench)", "depth": 0}),
        true,
    );
    assert_eq!(reply["saved"], false);
    assert_eq!(reply["tree"], json!([]));
    assert!(reply["instances"].as_u64().unwrap() > 4);
}

#[test]
fn part_position_updates_only_the_translation_and_preserves_gui_positions() {
    let tmp = Scratch::new("position");
    let binary = tmp.0.join("scene.rbxl");
    let setup = r#"
        local tiles = Instance.new("Folder", workspace)
        tiles.Name = "Tiles"
        local tile = Instance.new("Part", tiles)
        tile.Name = "Tile0"
        tile.CFrame = CFrame.new(10, 20, 30) * CFrame.Angles(0, 1, 0)
        Instance.new("SpawnLocation", workspace).Name = "Spawn"
        Instance.new("Frame", game:GetService("StarterGui")).Name = "Hud"
    "#;
    tmp.run(json!({"output": binary, "script": setup}), true);
    let reply = tmp.run(
        json!({"input": binary, "output": binary, "settings": {
            "Workspace.Tiles.Tile0": {"Position": [1, 2.5, -3], "Anchored": true},
            "Workspace.Spawn": {"Position": {"x": 4, "y": 5, "z": 6}},
            "StarterGui.Hud": {"Position": [[0.5, 8], [1, -4]]}
        }}),
        true,
    );
    assert_eq!(reply["configured"], 4);
    let verify = r#"
        local tile = workspace.Tiles.Tile0
        assert(tile.Anchored and tile.Position == Vector3.new(1, 2.5, -3))
        local rotation = CFrame.Angles(0, 1, 0)
        assert((tile.CFrame.LookVector - rotation.LookVector).Magnitude < 1e-5)
        assert((tile.CFrame.UpVector - rotation.UpVector).Magnitude < 1e-5)
        assert(workspace.Spawn.Position == Vector3.new(4, 5, 6))
        assert(game.StarterGui.Hud.Position == UDim2.new(0.5, 8, 1, -4))
    "#;
    tmp.run(json!({"input": binary, "script": verify}), true);
    let before = fs::read(&binary).unwrap();
    for properties in [
        json!({"Position": [1, 2]}),
        json!({"Position": {"Vector3": [1, 2, "3"]}}),
        json!({"Position": [1, 2, 3], "CFrame": [9, 8, 7, 1, 0, 0, 0, 1, 0, 0, 0, 1]}),
    ] {
        tmp.run(
            json!({"input": binary, "output": binary, "settings": {
                "Workspace.Tiles.Tile0": properties
            }}),
            false,
        );
        assert_eq!(fs::read(&binary).unwrap(), before);
    }
}

#[test]
fn new_material_and_avatar_defaults_survive_both_place_formats() {
    use rbx_dom_weak::types::{BrickColor, Color3uint8, Variant};
    use roblox_editor_core::doc::{use_2022_materials, Document};

    let tmp = Scratch::new("materials");
    let binary = tmp.0.join("scene.rbxl");
    let xml = tmp.0.join("scene.rbxlx");
    // The active Studio table supplies Grass, including after a reload.
    let check = r#"
        assert(workspace.Terrain:GetMaterialColor(Enum.Material.Grass) == Color3.fromRGB(111,126,62))
        assert(workspace.Tint.Color == Color3.fromRGB(255,85,0))
        assert(workspace.Tint.BrickColor.Number == 1004)
    "#;
    let create = r#"
        local tint = Instance.new("Part", workspace)
        tint.Name = "Tint"
        tint.Color = Color3.fromRGB(255,85,0)
    "#;
    tmp.run(
        json!({"output": binary, "script": format!("{create}{check}")}),
        true,
    );
    tmp.run(
        json!({"input": binary, "output": xml, "script": check}),
        true,
    );
    for path in [&binary, &xml] {
        let doc =
            Document::from_place_bytes_owned(fs::read(path).unwrap(), "saved".into()).unwrap();
        let root = doc.dom.root_ref();
        let materials = doc.find_child(root, "MaterialService").unwrap();
        let starter = doc.find_child(root, "StarterPlayer").unwrap();
        let tint = doc.find_named(doc.workspace().unwrap(), "Tint").unwrap();
        assert!(use_2022_materials(&doc));
        assert_eq!(
            doc.prop(materials, "Use2022Materials"),
            Some(Variant::Bool(true))
        );
        assert_eq!(doc.explicit_avatar_type(), Some(1));
        assert_eq!(
            doc.prop(starter, "LoadCharacterAppearance"),
            Some(Variant::Bool(true))
        );
        assert_eq!(
            doc.prop(tint, "Color"),
            Some(Variant::Color3uint8(Color3uint8::new(255, 85, 0)))
        );
        assert_eq!(
            doc.prop(tint, "BrickColor"),
            Some(Variant::BrickColor(BrickColor::ReallyRed))
        );
    }
}

#[test]
fn reopening_preserves_legacy_materials_r6_and_authored_terrain_colors() {
    use rbx_dom_weak::types::Variant;
    use roblox_editor_core::doc::{use_2022_materials, Document};

    let tmp = Scratch::new("legacy-materials");
    let legacy = tmp.0.join("legacy.rbxlx");
    let saved = tmp.0.join("saved.rbxl");
    fs::write(
        &legacy,
        r#"<roblox version="4">
        <Item class="MaterialService" referent="RBX1"><Properties>
            <bool name="Use2022MaterialsXml">false</bool>
        </Properties></Item>
        <Item class="StarterPlayer" referent="RBX2"><Properties>
            <token name="GameSettingsAvatar">0</token>
            <bool name="LoadCharacterAppearance">false</bool>
        </Properties></Item>
    </roblox>"#,
    )
    .unwrap();
    tmp.run(json!({
        "input": legacy, "output": saved,
        "script": "workspace.Terrain:SetMaterialColor(Enum.Material.Grass, Color3.fromRGB(56,70,90))"
    }), true);
    let doc = Document::from_place_bytes_owned(fs::read(&saved).unwrap(), "legacy".into()).unwrap();
    assert!(!use_2022_materials(&doc));
    assert_eq!(doc.explicit_avatar_type(), Some(0));
    let starter = doc.find_child(doc.dom.root_ref(), "StarterPlayer").unwrap();
    assert_eq!(
        doc.prop(starter, "LoadCharacterAppearance"),
        Some(Variant::Bool(false))
    );
    tmp.run(json!({
        "input": saved,
        "script": "assert(workspace.Terrain:GetMaterialColor(Enum.Material.Grass) == Color3.fromRGB(56,70,90))"
    }), true);
}

#[test]
fn errors_leave_destination_intact() {
    let tmp = Scratch::new("fail");
    let path = tmp.0.join("scene.rbxl");
    fs::write(&path, b"original").unwrap();
    for request in [
        json!({"output": path, "script": "Instance.new('Part', workspace) error('abort')"}),
        json!({"output": path, "script": "this is invalid Luau"}),
        json!({"output": path, "script": "task.wait(60)"}),
        json!({"output": path, "input": "relative.rbxl"}),
        json!({"output": path, "imports": [{"path": path}]}),
        json!({"output": path, "depth": 17}),
        json!({"output": path, "unexpected": true}),
    ] {
        tmp.run(request, false);
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }
}

#[test]
fn caps_request_tree_console_and_return_expansion() {
    let tmp = Scratch::new("caps");
    tmp.run(json!({"script": " ".repeat(1024 * 1024)}), false);
    let script = r#"
        for n=1,300 do Instance.new("Folder", workspace).Name = tostring(n) end
        local msg = string.rep("🌿", 2000)
        for n=1,100 do print(msg) end
        -- A small shared value whose expanded JSON would be huge.
        local t = {}
        for i=1,7 do t = table.create(100, t) end
        return t
    "#;
    let reply = tmp.run(json!({"script": script}), true);
    assert_eq!(reply["truncated"], true);
    assert_eq!(reply["tree"].as_array().unwrap().len(), 256);
    assert!(reply["output"].to_string().contains('🌿'));
}

#[test]
fn exports_only_the_named_subtree_as_an_editable_model() {
    let tmp = Scratch::new("selection");
    let script = r#"
        local sequence = Instance.new("KeyframeSequence", workspace)
        sequence.Name = "Wave.01"
        local frame = Instance.new("Keyframe", sequence)
        frame.Time = 0.25
        Instance.new("Pose", frame).Name = "Right Arm"
        Instance.new("Part", workspace).Name = "Excluded"
    "#;
    for extension in ["rbxm", "rbxmx"] {
        let output = tmp.0.join(format!("wave.{extension}"));
        tmp.run(
            json!({"script":script,"selection":r#"game.Workspace["Wave.01"]"#,"output":output}),
            true,
        );
        tmp.run(
            json!({"imports":[{"path":output,"parent":"ServerStorage"}], "script":r#"
                local items = game.ServerStorage:GetChildren()
                assert(#items == 1 and items[1]:IsA("KeyframeSequence"))
                local frame = items[1].Keyframe
                assert(frame.Time == 0.25 and frame["Right Arm"]:IsA("Pose"))
            "#}),
            true,
        );
    }
    let output = tmp.0.join("untouched.rbxmx");
    fs::write(&output, b"original").unwrap();
    for request in [
        json!({"output":output}),
        json!({"selection":"game","output":output}),
        json!({"selection":"Workspace","output":output}),
        json!({"selection":"ReplicatedStorage","output":output}),
        json!({"selection":"Workspace.Missing","output":output}),
        json!({"selection":"Workspace.Missing"}),
        json!({"selection":"Workspace.Part","output":tmp.0.join("place.rbxl")}),
        json!({"selection":"Workspace.Part","output":output,"script":"Instance.new('Part',workspace) Instance.new('Part',workspace)"}),
    ] {
        tmp.run(request, false);
        assert_eq!(fs::read(&output).unwrap(), b"original");
    }
}

#[test]
fn standalone_models_use_the_preview_stage_only_during_play() {
    let tmp = Scratch::new("preview");
    for extension in ["rbxm", "rbxmx"] {
        let input = tmp.0.join(format!("spark.{extension}"));
        tmp.run(
            json!({
                "script": "Instance.new('Fire',workspace).Name='Spark'",
                "selection": "Workspace.Spark",
                "output": input
            }),
            true,
        );
        let original = fs::read(&input).unwrap();
        tmp.run(
            json!({"input":input,"script":"assert(workspace.Spark:IsA('Fire'))"}),
            true,
        );
        let probe = tmp.0.join("probe.luau");
        fs::write(&probe, "assert(workspace.PreviewOrigin.Spark:IsA('Fire') and workspace.Gravity == 0) print('mounted')").unwrap();
        let report = tmp.0.join(format!("{extension}.json"));
        let play = Command::new(env!("CARGO_BIN_EXE_roblox-editor"))
            .current_dir(&tmp.0)
            .env("HOME", &tmp.0)
            .env("ROBLOX_EDITOR_NEXA_OFFLINE", "1")
            .env("ROBLOX_EDITOR_NO_PLUGINS", "1")
            .arg(&input)
            .args([
                "--play-only",
                "--no-render",
                "--fixed-dt",
                "60hz",
                "--from-play",
                "--seconds",
                "0.3",
                "--fail-on-error",
                "--luau",
                "server",
            ])
            .arg(format!("{}@0.1", probe.display()))
            .arg("--result")
            .arg(&report)
            .output()
            .unwrap();
        assert!(play.status.success(), "{play:?}");
        let result: Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
        assert!(result["output"].to_string().contains("mounted"));
        assert_eq!(fs::read(input).unwrap(), original);
    }
}

#[test]
fn inspection_ranks_engine_materials_separately_from_user_assets() {
    let tmp = Scratch::new("packs");
    let path = tmp.0.join("surfaces.rbxl");
    let edit = tmp.run(json!({"output":path, "script":r#"
        for _, surface in {Enum.Material.Slate, Enum.Material.Metal, Enum.Material.Slate} do
            local p = Instance.new("Part", workspace)
            p.Material = surface
        end
    "#}), true);
    assert!(edit.get("materialPacks").is_none());
    let inspection = tmp.run(json!({"input": path}), true);
    let packs = inspection["materialPacks"].as_array().unwrap();
    assert_eq!(packs[0], "130174615834794");
    assert_eq!(packs[1], "71003343637114");
    assert_eq!(packs.iter().filter(|id| **id == packs[0]).count(), 1);
    assert!(inspection.get("assetIds").is_none_or(|ids| ids == &json!([])));
}

#[test]
fn skips_only_unknown_properties_and_bounds_the_report() {
    let tmp = Scratch::new("partial");
    let path = tmp.0.join("settings.rbxl");
    let reply = tmp.run(
        json!({"output":path,"settings":{"Workspace":{"Gravity":42,"NotAField":true}}}),
        true,
    );
    assert_eq!(reply["configured"], 1);
    assert_eq!(
        reply["skippedUnknownProperties"],
        json!([{"path":"Workspace","property":"NotAField"}])
    );
    tmp.run(
        json!({"input":path,"script":"assert(workspace.Gravity == 42)"}),
        true,
    );
    let original = fs::read(&path).unwrap();
    for fields in [
        json!({"NotAField":true}),
        json!({"Gravity":12,"Parent":false}),
        json!({"Gravity":"invalid","NotAField":1}),
    ] {
        tmp.run(
            json!({"input":path,"output":path,"settings":{"Workspace":fields}}),
            false,
        );
        assert_eq!(original, fs::read(&path).unwrap());
    }
    let mut fields = json!({"Gravity":100});
    for i in 0..255 {
        fields[format!("Unknown{i:0110}")] = json!(1);
    }
    let reply = tmp.run(json!({"input":path,"settings":{"Workspace":fields}}), true);
    assert_eq!(reply["truncated"], true);
    assert_eq!(reply["skippedUnknownPropertyCount"], 255);
    assert!(reply["skippedUnknownProperties"].as_array().unwrap().len() < 255);
    fields["Extra"] = json!(1);
    let reply = tmp.run(json!({"input":path,"settings":{"Workspace":fields}}), true);
    assert_eq!(reply["configured"], 1);
    assert_eq!(reply["skippedUnknownPropertyCount"], 256);
    assert_eq!(reply["truncated"], true);
}

#[test]
fn large_settings_batches_validate_before_writing() {
    let tmp = Scratch::new("settings-batch");
    let path = tmp.0.join("settings.rbxl");
    let setup = r#"
        for i = 1, 65 do
            Instance.new("Part", workspace).Name = "Tile" .. i
        end
    "#;
    tmp.run(json!({"output":path,"script":setup}), true);
    let mut settings = json!({});
    for i in 1..=65 {
        settings[format!("Workspace.Tile{i}")] = json!({
            "Anchored":true, "CanCollide":false, "CanTouch":false, "Transparency":0.25,
        });
    }
    let original = fs::read(&path).unwrap();
    let mut invalid = settings.clone();
    invalid["Workspace.Tile65"]["Transparency"] = json!("invalid");
    tmp.run(
        json!({"input":path,"output":path,"settings":invalid}),
        false,
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    let reply = tmp.run(
        json!({"input":path,"output":path,"settings":settings}),
        true,
    );
    assert_eq!(reply["configured"], 260);
    let check = r#"
        for i = 1, 65 do
            local part = workspace["Tile" .. i]
            assert(part.Anchored and not part.CanCollide and not part.CanTouch)
            assert(part.Transparency == 0.25)
        end
    "#;
    tmp.run(json!({"input":path,"script":check}), true);
}

#[test]
fn imports_every_model_the_request_names() {
    let tmp = Scratch::new("many-imports");
    let output = tmp.0.join("kit.rbxl");
    let imports: Vec<Value> = (0..40)
        .map(|index| {
            let path = tmp.0.join(format!("piece{index}.rbxmx"));
            fs::write(
                &path,
                format!(
                    r#"<roblox version="4"><Item class="Model" referent="RBX1"><Properties><string name="Name">Piece{index}</string></Properties></Item></roblox>"#
                ),
            )
            .unwrap();
            json!({"path": path, "parent": "ServerStorage"})
        })
        .collect();
    let reply = tmp.run(
        json!({
            "output": output, "imports": imports,
            "script": "assert(#game:GetService('ServerStorage'):GetChildren() == 40)"
        }),
        true,
    );
    assert_eq!(reply["saved"], true);
}

#[test]
fn a_script_gets_the_union_and_the_cut_it_waits_for() {
    let tmp = Scratch::new("csg");
    let reply = tmp.run(
        json!({
            "output": tmp.0.join("scene.rbxl"),
            "script": "local a = Instance.new('Part') a.Size = Vector3.new(3, 3, 3) a.Parent = workspace\n\
                local b = a:Clone() b.Shape = 'Ball' b.CFrame = CFrame.new(1, 1, 1) b.Parent = workspace\n\
                print(a:UnionAsync({b}).ClassName, a:SubtractAsync({b}).ClassName)",
            "depth": 0,
        }),
        true,
    );
    let said = reply["output"][0].as_str().unwrap();
    assert!(said.contains("UnionOperation UnionOperation"), "{said}");
}

/// Files from before places carried their joints: whichever way the worker
/// reads and writes them, their parts stay joined, and it says so.
#[test]
fn an_older_file_keeps_its_surface_joints_through_an_edit_an_import_and_a_pack() {
    let tmp = Scratch::new("joints");
    let part = |y: f32| {
        format!(
            r#"<Item class="Part"><Properties><Vector3 name="size"><X>4</X><Y>2</Y><Z>4</Z></Vector3><CoordinateFrame name="CFrame"><X>0</X><Y>{y}</Y><Z>0</Z><R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22></CoordinateFrame></Properties></Item>"#
        )
    };
    let parts = part(501.0) + &part(503.0);
    let (place, model) = (tmp.0.join("old.rbxlx"), tmp.0.join("old.rbxmx"));
    fs::write(&place, format!(r#"<roblox version="4"><Item class="Workspace"><Properties></Properties>{parts}</Item></roblox>"#)).unwrap();
    fs::write(&model, format!(r#"<roblox version="4">{parts}</roblox>"#)).unwrap();
    let count = "local n = 0 for _, i in workspace:GetDescendants() do if i:IsA('Snap') then n += 1 end end print('snaps', n)";
    let (edited, imported, packed) = (tmp.0.join("edited.rbxl"), tmp.0.join("imported.rbxl"), tmp.0.join("packed.rbxl"));
    for request in [
        json!({"input": place, "output": edited}),
        json!({"imports": [{"path": model}], "output": imported}),
    ] {
        let said = tmp.run(request, true)["output"][0].as_str().unwrap().to_owned();
        assert!(said.starts_with("Warn: Joints made") && said.contains(": 1. The file"), "{said}");
    }
    let reply = tmp.worker("--nexa-pack", json!({"input": place, "output": packed, "loader": false}), true);
    assert!(reply["joints"].as_str().unwrap().contains(": 1. The file"), "{reply}");
    for file in [edited, imported, packed] {
        let reply = tmp.run(json!({"input": file, "script": count}), true);
        assert_eq!(reply["output"], json!(["Info: snaps 1  \u{2014}  nexa:1"]), "{}", file.display());
    }
}

#[test]
fn edit_source_is_negotiated_and_checked_before_a_single_transaction() {
    use sha2::{Digest, Sha256};

    let tmp = Scratch::new("source-frame");
    let inquiry = |opt_in: bool| {
        let mut probe = Command::new(env!("CARGO_BIN_EXE_roblox-editor"));
        probe
            .args(["--nexa-capabilities", "--help"])
            .env_remove("ROBLOX_EDITOR_NEXA_EDIT_FORMATS")
            .env("HOME", &tmp.0)
            .current_dir(&tmp.0);
        if opt_in {
            probe.env("ROBLOX_EDITOR_NEXA_EDIT_FORMATS", "1");
        }
        let result = probe.output().unwrap();
        assert!(result.status.success());
        String::from_utf8(result.stdout).unwrap()
    };
    assert_eq!(inquiry(false).trim(), "nexa.roblox-editor.v3");
    assert_eq!(
        inquiry(true).trim(),
        "nexa.roblox-editor.v3\nedit-source-v1"
    );

    let output = tmp.0.join("selected.rbxmx");
    let request = json!({"selection": "Workspace.Checked", "output": output});
    let header = |source: &[u8]| {
        json!({
            "request": request,
            "sourceBytes": source.len(),
            "sourceSha256": roblox_editor_core::lower_hex(Sha256::digest(source)),
        })
    };
    let frame = |control: Value, source: &[u8]| {
        let mut bytes = format!("\x1e{control}\n").into_bytes();
        bytes.extend_from_slice(source);
        bytes
    };
    let source = format!(
        "--[[{}]]\r\nInstance.new('Model', workspace).Name='Checked'\nprint('once')",
        "é".repeat(1024 * 1024 / 2)
    );
    let valid = frame(header(source.as_bytes()), source.as_bytes());
    let reply = tmp.raw("--nexa-edit", &valid, true);
    assert_eq!(reply["output"].to_string().matches("once").count(), 1);
    let saved = fs::read(&output).unwrap();
    assert!(String::from_utf8_lossy(&saved).contains("Checked"));

    let source = b"Instance.new('Model',workspace).Name='Checked'";
    let mut changed = *source;
    changed[0] ^= 1;
    let mut conflict = header(source);
    conflict["request"]["script"] = json!("print('inline')");
    let mut huge = header(source);
    huge["sourceBytes"] = json!(usize::MAX);
    let mut extra = header(source);
    extra["sourcePath"] = json!("unused");
    for invalid in [
        frame(header(source), &source[1..]),
        frame(header(&source[1..]), source),
        frame(header(source), &changed),
        frame(header(&[0xff]), &[0xff]),
        frame(conflict, source),
        frame(huge, source),
        frame(extra, source),
    ] {
        tmp.raw("--nexa-edit", &invalid, false);
        assert_eq!(fs::read(&output).unwrap(), saved);
    }
}
