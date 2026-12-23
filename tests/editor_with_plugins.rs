//! Starts the editor as a user does, with its bundled plugins and one of the
//! user's own, and runs frames in Edit and in Play.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A place with a Sound and a listener set on a part. Before, the first frame
/// with any plugin loaded ended the editor: its sound step asked the plugins'
/// runtime for the listener while that runtime had no document. Every other test
/// of the whole program turned plugins off.
#[test]
fn runs_frames_with_plugins_and_a_sound_in_edit_and_in_play() {
    let tmp = Scratch(std::env::temp_dir().join(format!("roblox-editor-plugins-{}", std::process::id())));
    fs::create_dir(&tmp.0).unwrap();
    let editor = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_roblox-editor"));
        c.current_dir(&tmp.0)
            .env("HOME", &tmp.0)
            .env("ROBLOX_EDITOR_PLUGIN_DATA", tmp.0.join("plugin-data"))
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("ROBLOX_EDITOR_NEXA_OFFLINE")
            .env_remove("ROBLOX_EDITOR_NO_PLUGINS");
        c
    };
    let place = tmp.0.join("sound.rbxl");
    let script = r#"
        local ear = Instance.new("Part")
        ear.Anchored = true
        ear.Parent = workspace
        local sound = Instance.new("Sound", ear)
        sound.SoundId = "rbxasset://sounds/none.wav"
        game:GetService("SoundService"):SetListener(Enum.ListenerType.ObjectPosition, ear)
    "#;
    let mut child = editor().arg("--nexa-edit").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(json!({"output":place,"script":script}).to_string().as_bytes()).unwrap();
    let made = child.wait_with_output().unwrap();
    assert!(made.status.success(), "{made:?}");

    let plugin = tmp.0.join("mine.lua");
    fs::write(
        &plugin,
        r#"
            local frames = 0
            game:GetService("RunService").Heartbeat:Connect(function()
                frames += 1
                if frames == 30 then
                    print("the plugin saw 30 frames")
                end
            end)
        "#,
    )
    .unwrap();
    for mode in ["--no-ui", "--play-only"] {
        let report = tmp.0.join("result.json");
        let _ = fs::remove_file(&report);
        let run = editor()
            .arg(&place)
            .args([mode, "--no-render", "--fixed-dt", "60hz", "--seconds", "2", "--plugin"])
            .arg(&plugin)
            .arg("--result")
            .arg(&report)
            .output()
            .unwrap();
        assert!(run.status.success(), "{mode}: {}", String::from_utf8_lossy(&run.stderr));
        let result: Value = serde_json::from_slice(&fs::read(&report).unwrap()).unwrap();
        assert!(result["output"].to_string().contains("the plugin saw 30 frames"), "{mode}: {result}");
    }
}
