//! Nexa's MP4 export. Only the offscreen player opts in. The caller
//! supplies a new file in its private staging directory and owns cancellation
//! of the process group and that directory if it kills the player.
mod soundtrack;
use super::movement::Movement;
use super::patience::Patience;
use crate::game::{FilmPass, Game};
use roblox_editor_core::sim_clock;
use roblox_editor_engine::audio::export::{Speaker, PLAY_HZ};
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const MAX_BYTES: u64 = 128 * 1024 * 1024;

pub(super) struct Request {
    path: PathBuf,
    size: [u32; 2],
    ticks: u32,
    frames: u32,
    /// Leading frames that are simulated, but neither drawn nor written.
    skipped: u32,
    fps: u32,
}

impl Request {
    pub(super) fn from_env(size: [u32; 2], render: bool, dt: Option<f32>) -> Result<Option<Self>, String> {
        let Some(path) = env::var_os("ROBLOX_EDITOR_NEXA_VIDEO") else {
            return Ok(None);
        };
        if !render {
            return Err("video requires --headless rendering".into());
        }
        let number = |name| {
            env::var(name)
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| format!("expected an integer in {name}"))
        };
        let request = Request {
            path: path.into(),
            size,
            ticks: number("ROBLOX_EDITOR_NEXA_TICKS")?,
            frames: number("ROBLOX_EDITOR_NEXA_FRAMES")?,
            skipped: match env::var_os("ROBLOX_EDITOR_NEXA_SKIP") {
                Some(_) => number("ROBLOX_EDITOR_NEXA_SKIP")?,
                None => 0,
            },
            fps: number("ROBLOX_EDITOR_NEXA_FPS")?,
        };
        request.validate(dt)?;
        Ok(Some(request))
    }

    fn validate(&self, dt: Option<f32>) -> Result<(), String> {
        if !self.path.is_absolute() || !self.path.extension().is_some_and(|s| s.eq_ignore_ascii_case("mp4")) {
            return Err("expected an absolute .mp4 output path".into());
        }
        let [w, h] = self.size;
        if self.size.iter().any(|n| !(16..=1920).contains(n) || n % 2 != 0) || w * h > 1920 * 1080 {
            return Err("video requires even dimensions from 16 to 1920 and at most 1920×1080 pixels".into());
        }
        if !(1..=PLAY_HZ).contains(&self.fps) || dt != Some(1.0 / PLAY_HZ as f32) {
            return Err("expected --fixed-dt 60hz and ROBLOX_EDITOR_NEXA_FPS from 1 through 60".into());
        }
        if !(1..=1800).contains(&self.frames) || self.frames > self.fps * 60 {
            return Err("video requires 1–1800 frames and at most 60 seconds".into());
        }
        if self.skipped >= self.frames {
            return Err("ROBLOX_EDITOR_NEXA_SKIP must leave at least one frame".into());
        }
        // Both counts round the requested duration up. Their intervals
        // must overlap, including a possible partial last video frame.
        if !(1..=PLAY_HZ * 60).contains(&self.ticks)
            || (self.frames - 1) * PLAY_HZ >= self.ticks * self.fps
            || (self.ticks - 1) * self.fps >= self.frames * PLAY_HZ
        {
            return Err("ROBLOX_EDITOR_NEXA_TICKS must match the video duration at 60 Hz".into());
        }
        Ok(())
    }

    // End each frame on a simulation boundary, without accumulating
    // fractional steps for rates like 24 or 59. The last sample includes
    // all timed probes through the end of the requested simulation.
    fn sample_tick(&self, frame: u32) -> u32 {
        if frame == self.frames {
            self.ticks
        } else {
            frame * PLAY_HZ / self.fps
        }
    }

    /// The tick of the frame that follows 'written' ones in the file.
    fn next_tick(&self, written: u32) -> u32 {
        self.sample_tick(self.skipped + written + 1)
    }

    /// Whether the tick after 'elapsed' ones is not the frame that follows 'written' ones.
    fn skips(&self, elapsed: u32, written: u32) -> bool {
        elapsed > 0 && elapsed + 1 != self.next_tick(written)
    }

    pub(super) fn start(self, format: &str) -> Result<Encoder, String> {
        // Give FFmpeg an exclusively created output in the private staging directory.
        let speaker = Speaker::start(PLAY_HZ)?;
        let file = File::create_new(&self.path).map_err(|e| format!("creating new video: {e}"))?;
        let [w, h] = self.size;
        let mut encoder = Encoder {
            request: self,
            speaker,
            pcm: Vec::new(),
            child: None,
            elapsed: 0,
            written: 0,
            keep: false,
            moment: Moment::Next,
            patience: Patience::default(),
            movement: Movement::default(),
        };
        let child = Command::new("ffmpeg")
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pixel_format",
                format,
            ])
            .args([
                "-video_size",
                &format!("{w}x{h}"),
                "-framerate",
                &encoder.request.fps.to_string(),
                "-i",
                "pipe:0",
            ])
            .args([
                "-an", "-c:v", "libx264", "-threads", "2", "-preset", "veryfast", "-crf", "18",
            ])
            .args(["-maxrate", "12M", "-bufsize", "12M", "-pix_fmt", "yuv420p", "-bf", "0"])
            .args([
                "-movflags",
                "+frag_keyframe+empty_moov+default_base_moof",
                "-f",
                "mp4",
                "-fs",
                &MAX_BYTES.to_string(),
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(file)
            .spawn()
            .map_err(|e| format!("starting ffmpeg: {e}"))?;
        encoder.child = Some(child);
        Ok(encoder)
    }
}

/// Whether the file has a sample of sound so far. The Play report of a video
/// says it, because an MP4 without a soundtrack looks finished.
static HEARD: AtomicBool = AtomicBool::new(false);

/// What the first frame lacks that was written without something that never
/// finished loading (`Game::loading_names`).
static MISSING: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(crate) fn missing() -> Vec<String> {
    MISSING.lock().unwrap().clone()
}

/// Read with the last Play tick of a video, whose own samples follow after it.
pub(crate) fn heard() -> bool {
    HEARD.load(Ordering::Relaxed)
}

pub(super) struct Encoder {
    request: Request,
    speaker: Speaker,
    pcm: Vec<u8>,
    child: Option<Child>,
    elapsed: u32,
    written: u32,
    keep: bool,
    moment: Moment,
    patience: Patience,
    pub(super) movement: Movement,
}

/// What the next pass does with the moment of a frame.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Moment {
    /// Play goes on to it.
    Next,
    /// It stands still, undrawn, until what it shows is there.
    Loading,
    /// It is drawn again, complete.
    Again,
}

impl Encoder {
    pub(super) fn last_tick(&self) -> bool {
        self.elapsed + 1 == self.request.ticks
    }

    /// Whether Play stands still in this pass.
    pub(super) fn holds(&self) -> bool {
        self.moment != Moment::Next || self.movement.due()
    }

    /// Before a pass: whether Play goes on.
    pub(super) fn before(&self, game: &mut Game) {
        let looks = self.movement.due();
        sim_clock::hold(self.holds());
        game.film = self.holds().then(|| FilmPass { draw: looks || self.moment == Moment::Again, ..FilmPass::default() });
        game.film_view = self.movement.view();
        roblox_editor_render::lighting::show_paint_only(self.movement.paints());
        // (what a game writes over its world is not in the world)
        game.gui.world_only = looks;
        if self.last_tick() {
            self.movement.publish();
        }
    }

    /// After a pass: whether the moment is over. One that is a frame of the
    /// video stands still until it was drawn with all that it shows.
    pub(super) fn complete(&mut self, game: &Game) -> bool {
        if self.elapsed + 1 != self.request.next_tick(self.written) {
            return true;
        }
        let waits = self.patience.waits(game.loading_left());
        if self.patience.gave_up() {
            let mut missing = MISSING.lock().unwrap();
            if missing.is_empty() {
                *missing = game.loading_names();
            }
        }
        self.moment = match self.moment {
            _ if waits => {
                std::thread::sleep(std::time::Duration::from_millis(5));
                Moment::Loading
            }
            Moment::Loading => Moment::Again,
            Moment::Again if !game.film_drawn => Moment::Again,
            _ => Moment::Next,
        };
        self.moment == Moment::Next
    }

    /// The next Play tick is not one of the video's frames. Loading passes
    /// before the first tick are always drawn: they warm the renderer up.
    pub(super) fn between_frames(&self) -> bool {
        self.request.skips(self.elapsed, self.written) && !self.movement.due()
    }

    /// Count only Play ticks. Loading passes and layout passes do not
    /// consume simulation time or force a GPU readback.
    pub(super) fn advance(&mut self) -> bool {
        // Sounds keep running before the first written frame. The file starts with that frame.
        match self.elapsed.checked_sub(self.request.sample_tick(self.request.skipped)) {
            Some(heard) => {
                self.speaker.tick(heard, &mut self.pcm);
                HEARD.store(!self.pcm.is_empty(), Ordering::Relaxed);
            }
            None => self.speaker.tick(0, &mut Vec::new()),
        }
        self.elapsed += 1;
        self.elapsed == self.request.next_tick(self.written)
    }

    /// The second of the file that the frame to be written shows.
    pub(super) fn second(&self) -> f64 {
        f64::from(self.written) / f64::from(self.request.fps)
    }

    /// Strip wgpu's row padding without allocating an intermediate image.
    /// The pipe provides backpressure, even if encoding falls behind Play.
    pub(super) fn write(&mut self, bytes: &[u8], stride: usize) -> Result<(), String> {
        let [w, h] = self.request.size;
        let row = w as usize * 4;
        if self.written >= self.request.frames - self.request.skipped || stride < row || stride.checked_mul(h as usize) != Some(bytes.len()) {
            return Err("unexpected video frame or GPU readback size".into());
        }
        let pipe = self
            .child
            .as_mut()
            .and_then(|c| c.stdin.as_mut())
            .ok_or("ffmpeg input closed")?;
        let result = if stride == row {
            pipe.write_all(bytes)
        } else {
            bytes
                .chunks_exact(stride)
                .try_for_each(|line| pipe.write_all(&line[..row]))
        };
        result.map_err(|e| format!("writing frame {} to ffmpeg: {e}", self.written + 1))?;
        self.movement.written(bytes, stride, self.request.size, self.second());
        self.written += 1;
        Ok(())
    }

    /// After a frame was written: what `movement.rs` has to know of it.
    pub(super) fn wrote(&mut self, game: &Game) {
        self.movement.frame(&game.drawn_from, f64::from(self.written - 1) / f64::from(self.request.fps));
    }

    pub(super) fn finish(mut self) -> Result<(), String> {
        let expected = self.request.frames - self.request.skipped;
        if self.written != expected {
            return Err(format!("Play ended after {} of {expected} frames", self.written));
        }
        // wait() closes stdin first, flushing delayed frames and MP4 metadata.
        let status = self
            .child
            .as_mut()
            .ok_or("missing ffmpeg")?
            .wait()
            .map_err(|e| format!("waiting for ffmpeg: {e}"))?;
        self.child = None;
        if !status.success() {
            return Err(format!("ffmpeg failed with {status}"));
        }
        let audible = !self.pcm.is_empty();
        if !audible && env::var_os("ROBLOX_EDITOR_NEXA_REQUIRE_AUDIO").as_deref() == Some(std::ffi::OsStr::new("1")) {
            return Err("No audible game samples during recording. Check localSprites, SoundId, IsLoaded, volume and Play timing on the viewed client. Try SoundService for non-spatial audio.".into());
        }
        if audible {
            soundtrack::mux(&self.request.path, &self.pcm)?;
        }
        let len = fs::metadata(&self.request.path)
            .map_err(|e| format!("checking video: {e}"))?
            .len();
        if !(1..=MAX_BYTES).contains(&len) {
            return Err("empty or oversized video".into());
        }
        let probe = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-threads",
                "2",
                "-count_frames",
            ])
            .args(["-show_entries", "stream=codec_type,nb_read_frames", "-of", "csv=p=0"])
            .arg(&self.request.path)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .map_err(|e| format!("starting ffprobe: {e}"))?;
        let report = std::str::from_utf8(&probe.stdout).unwrap_or_default();
        let mut tracks = report.lines().filter_map(|line| line.split_once(','));
        let expected = self.written.to_string();
        if !probe.status.success() || tracks.next() != Some(("video", expected.as_str())) {
            return Err(format!("ffprobe could not verify all {} video frames", self.written));
        }
        if audible {
            let count = tracks.next().and_then(|(kind, value)| match kind {
                "audio" => value.parse::<u32>().ok(),
                _ => None,
            });
            // AAC-LC encodes 1024 stereo frames per block, with one priming
            // block that the decoder may trim. Reject truncated audio too.
            let blocks = (self.pcm.len() / 4).div_ceil(1024) as u32;
            if !matches!(count, Some(n) if n >= blocks && n <= blocks + 1) {
                return Err(format!("ffprobe could not verify {blocks} audio blocks (got {count:?})"));
            }
        }
        self.keep = true;
        Ok(())
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if !self.keep {
            let _ = fs::remove_file(&self.request.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(case: &str) -> Request {
        Request {
            path: env::temp_dir().join(format!("roblox-editor-video-{}-{case}.mp4", std::process::id())),
            size: [18, 16],
            ticks: 6,
            frames: 3,
            skipped: 0,
            fps: 30,
        }
    }

    #[test]
    fn enforce_export_budget_and_clock() {
        let dt = Some(1.0 / 60.0);
        let mut request = sample("validate");
        assert!(request.validate(dt).is_ok());
        assert!(request.validate(None).is_err());
        assert!(request.validate(Some(1.0 / 30.0)).is_err());
        for size in [[15, 16], [17, 16], [1920, 1082], [16, u32::MAX]] {
            request.size = size;
            assert!(request.validate(dt).is_err());
        }
        request.size = [1080, 1920];
        request.frames = 1800;
        request.ticks = 3600;
        assert!(request.validate(dt).is_ok());
        request.frames += 1;
        assert!(request.validate(dt).is_err());
        request.frames = 1800;
        request.fps = 24;
        assert!(request.validate(dt).is_err());
        request.frames = 0;
        assert!(request.validate(dt).is_err());
    }

    #[test]
    fn a_skipped_start_is_simulated_and_not_drawn() {
        let mut request = sample("skipped");
        request.skipped = 3;
        assert!(request.validate(Some(1.0 / 60.0)).is_err());
        request.skipped = 2;
        assert!(request.validate(Some(1.0 / 60.0)).is_ok());
        assert_eq!(request.next_tick(0), 6);
        // The first pass is always drawn. It warms the renderer up.
        let drawn: Vec<u32> = (0..6).filter(|&elapsed| !request.skips(elapsed, 0)).collect();
        assert_eq!(drawn, [0, 5]);
    }

    #[test]
    fn requested_duration_includes_the_last_probe_at_every_output_rate() {
        let mut request = sample("sampling");
        for fps in 1..=PLAY_HZ {
            request.fps = fps;
            for ticks in [1, 2, 59, 60, 129, 443, 1800] {
                request.ticks = ticks;
                request.frames = (ticks * fps).div_ceil(PLAY_HZ);
                request.validate(Some(1.0 / PLAY_HZ as f32)).unwrap();
                let mut previous = 0;
                for frame in 1..=request.frames {
                    let tick = request.sample_tick(frame);
                    assert!(tick > previous && tick <= ticks);
                    assert!(tick - previous <= PLAY_HZ.div_ceil(fps) + 1);
                    previous = tick;
                }
                assert_eq!(previous, ticks);
                // Every tick a frame is taken from is drawn. At 60 fps that is all of them.
                let mut written = 0;
                for elapsed in 0..ticks {
                    let taken = elapsed + 1 == request.sample_tick(written + 1);
                    assert_eq!(request.skips(elapsed, written), elapsed > 0 && !taken);
                    assert!(fps < PLAY_HZ || !request.skips(elapsed, written));
                    written += u32::from(taken);
                }
                assert_eq!(written, request.frames);
            }
        }
        request.fps = 24;
        request.frames = 24;
        for ticks in [0, 57, 61, u32::MAX] {
            request.ticks = ticks;
            assert!(request.validate(Some(1.0 / 60.0)).is_err());
        }
    }

    #[test]
    fn never_overwrite_existing_output() {
        let request = sample("existing");
        let path = request.path.clone();
        File::create_new(&path).unwrap().write_all(b"preserved").unwrap();
        assert!(request.start("rgba").is_err());
        let data = fs::read(&path).unwrap();
        fs::remove_file(path).unwrap();
        assert_eq!(data, b"preserved");
    }

    #[test]
    #[ignore = "requires ffmpeg with libx264 and ffprobe"]
    fn stream_padded_frames_and_remove_short_export() {
        let request = sample("padded");
        let path = request.path.clone();
        let mut encoder = request.start("rgba").unwrap();
        for i in 0..3 {
            assert!(!encoder.last_tick());
            assert!(!encoder.advance());
            assert_eq!(encoder.last_tick(), i == 2);
            assert!(encoder.advance());
            encoder.write(&[i * 80; 16 * 256], 256).unwrap();
        }
        assert!(!heard(), "nothing played while these frames were filmed");
        encoder.finish().unwrap();
        fs::remove_file(path).unwrap();

        let request = sample("short");
        let path = request.path.clone();
        let mut encoder = request.start("bgra").unwrap();
        encoder.write(&[0; 16 * 72], 72).unwrap();
        assert!(encoder.finish().is_err());
        assert!(!path.exists());
    }
}
