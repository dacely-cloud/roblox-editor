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

/// Every file of a ZIP that only stores and writes its sizes ahead of the data.
fn files(path: &Path) -> Vec<(String, Vec<u8>)> {
    let zip = std::fs::read(path).unwrap();
    let word = |at: usize| u16::from_le_bytes([zip[at], zip[at + 1]]) as usize;
    let (mut at, mut files) = (0, Vec::new());
    while zip[at..].starts_with(b"PK\x03\x04") {
        assert_eq!(word(at + 8), 0, "stored");
        let (size, name, extra) = (word(at + 18) | word(at + 20) << 16, word(at + 26), word(at + 28));
        let data = at + 30 + name + extra;
        files.push((String::from_utf8(zip[at + 30..at + 30 + name].to_vec()).unwrap(), zip[data..data + size].to_vec()));
        at = data + size;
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
    let source = std::fs::read(&picture).unwrap();
    assert!(zipped.iter().any(|(name, data)| name.contains("8812000000000001-") && *data == source));
    assert!(zipped.iter().any(|(name, _)| name.ends_with("Game.rbxl")));

    // A file that changed since is not what the place carries.
    std::fs::remove_file(&kit).unwrap();
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 9, 9])).save(&picture).unwrap();
    let refused = worker(&tmp.0, "--nexa-pack", &later);
    assert_eq!(refused["error"], "asset 8812000000000001 is not the file that the place carries");
    assert!(!kit.exists());
}
