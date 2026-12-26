//! `--nexa-pack` as Nexa runs it: the place first, its ZIP for Roblox Studio
//! from that place in a second run.

use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn worker(home: &Path, job: &str, request: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_roblox-editor"))
        .arg(job)
        .current_dir(home)
        .env("HOME", home)
        .env("ROBLOX_EDITOR_CACHE_DIR", home)
        .env("ROBLOX_EDITOR_OFFLINE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// The name and unpacked size of every file of a ZIP that names both ahead of the data.
fn files(path: &Path) -> Vec<(String, usize)> {
    let zip = std::fs::read(path).unwrap();
    let word = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]) as usize;
    let (mut at, mut files) = (0, Vec::new());
    while zip[at..].starts_with(b"PK\x03\x04") {
        let (packed, size) = (word(at + 18) | word(at + 20) << 16, word(at + 22) | word(at + 24) << 16);
        let (name, extra) = (word(at + 26), word(at + 28));
        files.push((String::from_utf8(zip[at + 30..at + 30 + name].to_vec()).unwrap(), size));
        at += 30 + name + extra + packed;
    }
    files
}

#[test]
fn a_kit_follows_the_place_that_was_sent_first() {
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-pack-{}", std::process::id())));
    let sent = tmp.0.join("sent");
    std::fs::create_dir_all(&sent).unwrap();
    let [place, packed, kit, picture] =
        [tmp.0.join("Game.rbxl"), sent.join("Game.rbxl"), tmp.0.join("late.zip"), tmp.0.join("sky.png")];
    let script = r#"
        local part = Instance.new("Part", workspace)
        Instance.new("Decal", part).Texture = "rbxassetid://8812000000000001"
    "#;
    worker(&tmp.0, "--nexa-edit", &json!({"output": place, "depth": 0, "script": script}));
    image::RgbImage::from_pixel(8, 8, image::Rgb([9, 90, 200])).save(&picture).unwrap();
    let assets = json!([{"id": "8812000000000001", "kind": "texture", "path": picture}]);

    let first = worker(&tmp.0, "--nexa-pack", &json!({"input": place, "output": packed, "assets": assets}));
    assert_eq!((&first["ok"], &first["kitBytes"]), (&json!(true), &Value::Null), "{first}");
    let before = std::fs::read(&packed).unwrap();
    let later = json!({"input": packed, "kit": kit, "assets": assets});
    let second = worker(&tmp.0, "--nexa-pack", &later);
    assert_eq!((&second["ok"], &second["outputBytes"]), (&json!(true), &Value::Null), "{second}");
    assert_eq!(std::fs::read(&packed).unwrap(), before);
    let zipped = files(&kit);
    let source = std::fs::read(&picture).unwrap().len();
    assert!(zipped.iter().any(|(name, size)| name.contains("8812000000000001-") && *size == source));
    assert!(zipped.iter().any(|(name, _)| name.ends_with("Game.rbxl")));

    // A file that changed since is not what the place carries.
    std::fs::remove_file(&kit).unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 9, 9])).save(&picture).unwrap();
    let refused = worker(&tmp.0, "--nexa-pack", &later);
    assert_eq!(refused["error"], "asset 8812000000000001 is not the file that the place carries");
    assert!(!kit.exists());
}

/// A full-size conversion waits for all smaller jobs. Failures must release
/// their reservations even when a picture write throws.
#[test]
fn streamed_materials_share_the_temporary_image_budget() {
    let lua = mlua::Lua::new();
    lua.globals()
        .set("BAKE_BYTES", roblox_editor_core::mech::STUDIO_BAKE_BYTES)
        .unwrap();
    let program = concat!(
        r#"
        local Codec, task = {}, {}
        local used, created = 0, 0
        function task.wait() coroutine.yield("waiting") end
        function Codec.newEditableImage(service, w, h)
            if service == "refused" then return nil, "budget" end
            local bytes = w * h * 4
            used += bytes
            created += 1
            assert(used <= BAKE_BYTES, "allocated before space was available")
            return { Destroy = function() used -= bytes end }
        end
        function Codec.imageContent(service, image, pixels, w, h, keep)
            assert(not keep)
            coroutine.yield("baking")
            if service == "throw" then error("write failed") end
            image:Destroy()
            if service == "fail" then return nil, "conversion" end
            return pixels
        end
        "#,
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/MaterialBaker.luau"),
        r#"
        local function picture(service, side)
            side = side or 1024
            return coroutine.wrap(function() return bakeMaterialImage(service, "ready", side, side) end)
        end
        local image, msg = picture("refused")()
        assert(not image and msg == "budget")
        assert(BAKE_BYTES == 1024 * 1024 * 4)
        local first, failed = picture("throw", 512), picture("fail", 512)
        assert(first() == "baking" and failed() == "baking")
        local others = {}
        while used < BAKE_BYTES do
            local nextImage = picture("OK", 512)
            assert(nextImage() == "baking")
            table.insert(others, nextImage)
        end
        local extra, count = picture("OK"), created
        assert(extra() == "waiting" and created == count)
        local value, err = first()
        assert(not value and string.find(err, "write failed"))
        assert(extra() == "waiting")
        local retry = picture("OK", 512)
        assert(retry() == "baking" and used == BAKE_BYTES)
        local queued = picture("OK", 512)
        assert(queued() == "waiting")
        value, err = failed()
        assert(not value and err == "conversion")
        assert(queued() == "baking")
        assert(retry() == "ready" and queued() == "ready")
        for _, complete in others do assert(complete() == "ready") end
        assert(extra() == "baking" and used == BAKE_BYTES)
        assert(extra() == "ready")
        assert(used == 0)
        "#,
    );
    lua.load(program).exec().unwrap();
}

/// SurfaceAppearance metadata is needed by the lighting scripts in Edit and Play.
/// The row also has loader settings that are not user attributes on the surface.
#[test]
fn studio_materials_keep_glow_markers_and_false_values() {
    let lua = mlua::Lua::new();
    let program = concat!(
        r#"
        local metadata = { Own_Glows = true, Own_Dim = false, Own_Title = "Shop", Title = "SurfaceAppearance",
            Own_Own_Layer = 3, Tags = "Neon\nAnimated", ColorMap = "tile" }
        local row = {
            GetAttributes = function() return metadata end,
            GetAttribute = function(_, key) return metadata[key] end,
        }
        local attrs, tags = {}, {}
        local surface = {
            SetAttribute = function(_, key, value) attrs[key] = value end,
            AddTag = function(_, value) tags[value] = true end,
        }
        "#,
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/MaterialBaker.luau"),
        r#"
        restoreMaterialMetadata(row, surface)
        assert(attrs.Glows == true and attrs.Dim == false and attrs.Title == "Shop")
        assert(attrs.Own_Layer == 3 and not attrs.Layer)
        assert(not attrs.Own_Glows and not attrs.ColorMap and not attrs.Tags)
        assert(tags.Neon and tags.Animated)
        "#,
    );
    lua.load(program).exec().unwrap();
}

/// Studio treats string IDs as images. The Tokyo sample has 29 pictures,
/// ten meshes and one sound. Run the real editor check with typed probes
/// and exercise the outcome of a callback that never arrives.
#[test]
fn studio_file_check_uses_asset_types_and_reports_partial_results() {
    let lua = mlua::Lua::new();
    let program = concat!(
        r#"
        local function check(mode)
            local rows, made, now, report, warning = {}, {}, 0
            for i = 1, 41 do
                local kind = if i == 41 then "sound" elseif i <= 29 or i == 40 then "image" else "mesh"
                if mode == "mixed" and i == 39 then kind = "unknown" end
                local attrs = { Kind = kind, File = string.format("%02d.%s", i, kind) }
                rows[i] = { Name = string.format("%02d", i), GetAttribute = function(_, k) return attrs[k] end }
            end
            local function schema() return "nexa.roblox.files.v1" end
            local list = { GetAttribute = schema, GetChildren = function() return rows end }
            local folder = { Name = "NexaMaterials", GetAttribute = schema, FindFirstChild = function() return {} end }
            local status = { Success = 0, Failure = 1, TimedOut = 4 }
            local Enum = { AssetFetchStatus = status, MeshType = { FileMesh = 5 } }
            local Content = { fromUri = function(uri) return { Uri = uri } end }
            local Instance = { new = function(class)
                local probe = { ClassName = class }
                function probe:Destroy() assert(not self.destroyed) self.destroyed = true end
                table.insert(made, probe)
                return probe
            end }
            local function preload(_, probes, callback)
                if mode == "error" then error("preload unavailable") end
                assert(#probes == (if mode == "mixed" then 39 else 40))
                callback("rbxasset://unrelated.png", status.Success)
                for index, probe in probes do
                    assert(not probe.Parent and not probe.destroyed)
                    local address
                    if index == 1 then
                        assert(probe.ClassName == "Sound" and probe.SoundId == "rbxasset://nexa/41.sound")
                        address = probe.SoundId
                    elseif index <= 30 then
                        assert(probe.ClassName == "Decal")
                        address = probe.ColorMapContent.Uri
                        assert(address == string.format("rbxasset://nexa/%02d.image", index - 1))
                    else
                        assert(probe.ClassName == "SpecialMesh" and probe.MeshType == Enum.MeshType.FileMesh)
                        address = probe.MeshId
                        assert(address == string.format("rbxasset://nexa/%02d.mesh", index - 1))
                    end
                    if mode == "deadline" and index == 3 then coroutine.yield() end
                    if mode == "mixed" and index == 2 then continue end
                    local result = status.Success
                    if mode == "mixed" and index == 1 then result = status.Failure end
                    if mode == "mixed" and index == 3 then result = status.TimedOut end
                    callback(address, result)
                    callback(address, result)
                end
            end
            local services = {
                CollectionService = {
                    GetInstanceAddedSignal = function() return { Connect = function() end } end,
                    GetTagged = function() return {} end,
                },
                ContentProvider = { PreloadAsync = preload },
                ReplicatedStorage = { FindFirstChild = function() return folder end },
                ServerStorage = { FindFirstChild = function() return list end },
            }
            local game = { GetService = function(_, key) return services[key] end }
            local os = { clock = function() return now end }
            local task = { spawn = function(fn, ...) coroutine.wrap(fn)(...) end, wait = function(dt) now += dt end }
            local Codec = { LOG = "[NexaAssets]", newPacer = function() end, warnOnce = function(_, m) warning = m end }
            local plugin = {}
            local function print(line) report = line end
        "#,
        include_str!("../crates/roblox-editor-core/src/embedded_assets/loader/Materials.luau"),
        r#"
            assert(report and #made == (if mode == "mixed" then 39 else 40))
            assert((warning ~= nil) == (mode == "error"), warning)
            for _, probe in made do assert(probe.destroyed) end
            return report
        end
        local function expect(mode, text)
            local report = check(mode)
            assert(string.find(report, text, 1, true), report)
        end
        expect("ok", "loaded 40 of 40 sampled files")
        expect("mixed", "loaded 36 of 40 sampled files, 1 failed (rbxasset://nexa/41.sound), 1 timed out, 1 unsupported, 1 unconfirmed")
        expect("deadline", "loaded 2 of 40 sampled files, 38 timed out")
        expect("error", "loaded 0 of 40 sampled files, 40 unconfirmed")
        "#,
    );
    lua.load(program).exec().unwrap();
}
