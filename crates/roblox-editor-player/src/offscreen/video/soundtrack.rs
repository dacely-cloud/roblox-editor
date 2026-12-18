//! Remux only an audible export, copying the already encoded H.264 stream.
//! The VM owns a private staging directory. Never send game paths to FFmpeg
//! as outputs. Both outputs are created exclusively and cleaned on failure.
use super::MAX_BYTES;
use roblox_editor_engine::audio::export::RATE;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub(super) fn mux(path: &Path, pcm: &[u8]) -> Result<(), String> {
    let stage = path.with_extension("mix.mp4");
    let file = File::create_new(&stage).map_err(|e| format!("creating audio mix: {e}"))?;
    let result = encode(path, file, pcm)
        .and_then(|()| fs::rename(&stage, path).map_err(|e| format!("installing audio mix: {e}")));
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}

fn encode(path: &Path, output: File, pcm: &[u8]) -> Result<(), String> {
    let mut child = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-xerror"])
        .args(["-protocol_whitelist", "file", "-f", "mov", "-i"])
        .arg(path)
        .args([
            "-f",
            "s16le",
            "-ar",
            &RATE.to_string(),
            "-ac",
            "2",
            "-i",
            "pipe:0",
        ])
        .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"])
        .args(["-c:a", "aac", "-threads", "1", "-b:a", "160k"])
        .args(["-movflags", "+frag_keyframe+delay_moov+default_base_moof"])
        .args(["-f", "mp4", "-fs", &MAX_BYTES.to_string(), "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(output)
        .spawn()
        .map_err(|e| format!("starting audio encoder: {e}"))?;
    let result = child.stdin.take().unwrap().write_all(pcm);
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| format!("waiting for audio encoder: {e}"))?;
    result.map_err(|e| format!("feeding audio mix: {e}"))?;
    if !status.success() {
        return Err(format!("encoding audio failed with {status}"));
    }
    Ok(())
}
