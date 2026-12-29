//! `--nexa-views JSON`: several offscreen pictures from one Play run, each
//! with its own file, time and camera.
//!
//! Play costs the same for one picture as for eight, but a software renderer
//! needs seconds for every frame it draws. Nothing is drawn until a view is
//! about to be taken, and a view draws two frames: one from its camera and
//! the picture. Only what is still loading makes it wait longer, in frames
//! that load but draw nothing (offscreen/patience.rs). The views
//! follow each other through one frame buffer, so eight of them need about
//! as much memory as one.
//!
//! The scripts of the place see a view's camera as their CurrentCamera, for
//! `LOOKS` steps before the picture: glass and floors that mirror, dust in the
//! air, near-only detail and readable faces are then there as for a player who
//! stands at that spot. Play runs these steps as far as the time since the
//! last view allows. For the rest the world stands still and only the client's
//! render steps go on (Game::look_around), so the views of one moment show it.
//!
//! `--frame-time N` measures what a frame costs before each picture: the
//! view draws `WARMUP` frames, then N timed ones as in play (the camera
//! walks forward at `WALK_SPEED`, lights' shadows are spread over frames,
//! not all redrawn), then the picture from where it stood. Its `[render]`
//! line gains `frame_ms`: the median, 95th and 99th percentile of the frames' GPU
//! time (timestamp queries: the sum of the timed passes, when the adapter
//! has them) and of the wall-clock time between their starts (no vsync, so
//! the CPU's frame and, once the GPU is the slower, the GPU's). `gpu_passes`
//! lists the mean GPU milliseconds a frame spends in each pass, when
//! ROBLOX_EDITOR_GPU_TIMING is set.
use crate::nexa_shot::Shot;
use roblox_editor_engine::runtime::domains::world::camera::Shot as Seen;
use crate::offscreen;
use crate::offscreen::patience::Patience;
use crate::run_harness::save_png;
use roblox_editor_player::game::Loading;
use roblox_editor_render::camera::Camera;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use roblox_editor_core::time::{Duration, Instant};

/// The most views one run takes.
const LIMIT: usize = 8;

/// Frames drawn for each view. The last one is the picture.
const FRAMES: u32 = 2;

/// Steps in which the scripts see a view's camera before its picture: a glass
/// pane is chosen within 0.3 s, filled over a few frames and faded in.
const LOOKS: u32 = 90;

/// One step of Play.
const STEP: f32 = 1.0 / 60.0;

/// The pause after a frame that only waits: loading goes on in other
/// threads, while every frame moves Play's clock on past the time asked for.
const LOADING_PAUSE: Duration = Duration::from_millis(100);

/// The same with a fixed step (--fixed-dt), where Play stands still meanwhile.
const HELD_PAUSE: Duration = Duration::from_millis(5);

/// `--frame-time`: frames a view draws before the timed ones, for its
/// pipelines, shadow maps and caches to settle.
const WARMUP: u32 = 30;

/// The most frames `--frame-time` times per view.
pub const MAX_TIMED: u32 = 1200;

/// Studs a second a view's camera walks forward through its timed frames,
/// as a player does (Humanoid.WalkSpeed's default): the sun's cascades
/// follow it and are redrawn as in play, not kept from a still frame.
const WALK_SPEED: f32 = 16.0;

/// Memory (MB) that stays free for the rest of the machine.
const SPARE_MB: u64 = 96;

/// Memory (MB) for the renderer's first frame at any size: its pipelines,
/// shadow maps and material textures.
const FIRST_FRAME_MB: u64 = 320;

/// Bytes every pixel of the picture takes in the renderer's buffers.
const PIXEL_BYTES: u64 = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    output: PathBuf,
    /// Seconds after Play starts.
    at: f32,
    /// Eye XYZ, target XYZ and field of view. Without it the player's camera.
    camera: Option<[f32; 7]>,
    #[serde(default)]
    core_ui: bool,
}

struct View {
    output: PathBuf,
    at: f32,
    shot: Option<Shot>,
    core_ui: bool,
    /// Kept for `--nexa-surround` as the light it holds, not written.
    kept: bool,
    /// Nothing nearer is drawn (studs).
    near: Option<f32>,
    /// What the report says, once the view was taken.
    taken: Option<serde_json::Value>,
}

/// A view of `--nexa-surround`: the light in it, how far things are, and how it looks out.
pub struct Kept {
    pub image: std::sync::Arc<egui::ColorImage>,
    pub depth: offscreen::Depth,
    pub rotation: glam::Mat3,
    pub near: Option<f32>,
}

/// The views of a run, in the order they are taken.
pub struct Views {
    views: Vec<View>,
    kept: Vec<Kept>,
    /// The view being drawn, and the frames drawn for it.
    current: usize,
    drawn: u32,
    /// How many of those were drawn in full: the others only waited.
    rasterized: u32,
    /// The view whose frame is being read back, and its time.
    asked: Option<(usize, f32)>,
    /// What the asked view's frame cost to draw.
    asked_stats: Option<serde_json::Value>,
    /// Device px per point of the views still to come, and the pixels of a
    /// full-size one.
    scale: f32,
    pixels: u64,
    /// `--frame-time`: frames timed per view (0: none), the current view's
    /// frame intervals and GPU times so far (ms), and when its last frame
    /// began.
    timed: u32,
    cpu_ms: Vec<f64>,
    gpu_ms: Vec<f64>,
    /// GPU milliseconds of every labelled pass over the timed frames.
    passes: Vec<(&'static str, f64)>,
    last_start: Option<Instant>,
    /// The current view's wait for what is still loading.
    patience: Patience,
    /// Play stands still in the next frame, which only waits.
    holds: bool,
    /// The room that metal and gloss mirror is still being captured.
    mirror: bool,
    /// The camera that the place's scripts see, and for how many steps already.
    seen: Option<Seen>,
    looked: u32,
}

impl Views {
    pub fn parse(input: &str) -> Result<Self, String> {
        let entries: Vec<Entry> = serde_json::from_str(input).map_err(|e| format!("--nexa-views: {e}"))?;
        if entries.is_empty() || entries.len() > LIMIT {
            return Err(format!("--nexa-views: expected 1 to {LIMIT} views"));
        }
        let mut views = Vec::with_capacity(entries.len());
        for (i, entry) in entries.into_iter().enumerate() {
            let invalid = |what: &str| format!("--nexa-views: view {}: {what}", i + 1);
            if !entry.output.is_absolute() {
                return Err(invalid("expected an absolute output path"));
            }
            if !(0.0..=600.0).contains(&entry.at) {
                return Err(invalid("expected a time from 0 to 600 seconds"));
            }
            let shot = entry
                .camera
                .map(|values| Shot::new(values).ok_or_else(|| invalid("invalid camera")))
                .transpose()?;
            views.push(View { output: entry.output, at: entry.at, shot, core_ui: entry.core_ui, kept: false, near: None, taken: None });
        }
        // (stable: views of one moment keep the order they were given in)
        views.sort_by(|a, b| a.at.total_cmp(&b.at));
        Ok(Self::of(views))
    }

    /// `--nexa-surround`: square views from one point, a quarter turn wide each.
    pub fn kept(output: PathBuf, at: f32, from: glam::Vec3, looks: Vec<(glam::Vec3, Option<f32>)>) -> Self {
        let view = |(way, near): (glam::Vec3, Option<f32>)| {
            let to = from + way * 10.0;
            let shot = Shot::new([from.x, from.y, from.z, to.x, to.y, to.z, 90.0])?;
            Some(View { output: output.clone(), at, shot: Some(shot), core_ui: false, kept: true, near, taken: None })
        };
        Self::of(looks.into_iter().filter_map(view).collect())
    }

    fn of(views: Vec<View>) -> Self {
        Self {
            views,
            kept: Vec::new(),
            current: 0,
            drawn: 0,
            rasterized: 0,
            asked: None,
            asked_stats: None,
            scale: 1.0,
            pixels: 0,
            timed: 0,
            cpu_ms: Vec::new(),
            gpu_ms: Vec::new(),
            passes: Vec::new(),
            last_start: None,
            patience: Patience::default(),
            holds: false,
            mirror: false,
            seen: None,
            looked: 0,
        }
    }

    /// What was kept, once.
    pub fn take_kept(&mut self) -> Vec<Kept> {
        std::mem::take(&mut self.kept)
    }

    /// Whether the view being drawn shows no interface of the place.
    pub fn plain(&self) -> bool {
        self.views.get(self.current).is_some_and(|view| view.kept)
    }

    /// `--frame-time N`: times N frames before each picture.
    pub fn set_frame_time(&mut self, frames: u32) {
        self.timed = frames.min(MAX_TIMED);
        roblox_editor_render::gpu_timing::set_measuring(self.timed > 0);
    }

    /// Frames a view draws when nothing of it is loading: the warm-up and
    /// timed ones, then the picture's.
    fn frames(&self) -> u32 {
        FRAMES + if self.timed > 0 { WARMUP + self.timed } else { 0 }
    }

    /// Every requested still starts its own camera history, including
    /// adjacent shots at the same simulated instant.
    pub fn starts_view(&self) -> bool {
        self.drawn == 1
    }

    /// Whether the frame being drawn may be a picture (all shadows redrawn,
    /// Game::still) rather than one timed as in play.
    pub fn picture_frame(&self) -> bool {
        self.drawn + FRAMES > self.frames()
    }

    /// The window's size in points and the device px of a point, as asked for.
    pub fn set_size(&mut self, [width, height]: [u32; 2], device_scale: f32) {
        self.pixels = (width as f32 * device_scale) as u64 * (height as f32 * device_scale) as u64;
    }

    /// The first picture's file, which makes this a screenshot run.
    pub fn first_output(&self) -> PathBuf {
        self.views[0].output.clone()
    }

    /// Counts this frame for the view it is drawn for. False before a view's
    /// last frames: the scene need not be drawn.
    pub fn begin_frame(&mut self, now: Option<f32>) -> bool {
        let Some(view) = self.views.get(self.current) else {
            return false;
        };
        if now.unwrap_or(0.0) + self.frames() as f32 / 60.0 < view.at {
            return false;
        }
        if self.drawn == 0 {
            let first = self.current == 0;
            let scale = available_mb().map_or(self.scale, |mb| fitting_scale(self.scale, self.pixels, mb, first));
            if scale < self.scale {
                self.scale = scale;
                offscreen::set_scale(scale);
            }
        }
        self.drawn += 1;
        // (no frame is drawn after the picture's, so it can't wait for one)
        offscreen::paint();
        if self.timed > 0 {
            self.time_frame();
        }
        true
    }

    /// Before a step of Play: the camera that the place's scripts see in it.
    /// It is the next view's from `LOOKS` steps before the picture on.
    pub fn look(&mut self, now: Option<f32>) -> Option<Seen> {
        let Some(view) = self.views.get(self.current).filter(|view| !view.kept) else {
            return None;
        };
        if now.unwrap_or(0.0) + (LOOKS + FRAMES) as f32 * STEP < view.at {
            return self.seen;
        }
        let seen = view.shot.as_ref().map(|shot| shot.seen(self.walked()));
        if seen != self.seen && self.timed_frames() == 0 {
            self.looked = 0;
        }
        self.seen = seen;
        self.looked += 1;
        seen
    }

    /// How many timed frames of the current view were begun.
    fn timed_frames(&self) -> u32 {
        if self.timed == 0 { 0 } else { self.drawn.saturating_sub(WARMUP) }
    }

    /// As a view's first frame begins: the steps that its camera still has to
    /// be seen for, while the world stands still.
    pub fn looks_left(&mut self) -> u32 {
        let still = self.views.get(self.current).is_some_and(|view| !view.kept);
        if self.drawn != 1 || !still {
            return 0;
        }
        let left = LOOKS.saturating_sub(self.looked);
        self.looked = self.looked.max(LOOKS);
        left
    }

    /// Whether the frame begun only waits for what is `left` to load: it can't be
    /// the picture, so it need not be drawn. A scene uploads one material a
    /// frame, and a software renderer took seconds to draw each of them.
    pub fn only_waits(&mut self, left: Option<Loading>) -> bool {
        self.patience.waits(left) && self.timed == 0
    }

    /// Whether frames are timed as in play before each picture.
    pub fn times_frames(&self) -> bool {
        self.timed > 0
    }

    /// Notes whether the picture has to wait for what the room's metal mirrors.
    pub fn note_mirror(&mut self, busy: bool) {
        self.mirror = busy && self.drawn > 0;
    }

    /// Whether Play stands still in the next frame, so that the picture shows
    /// the moment asked for however long its things take to load.
    pub fn holds(&self) -> bool {
        self.holds
    }

    /// Notes that the frame begun was drawn in full.
    pub fn frame_rasterized(&mut self) {
        self.rasterized += 1;
    }

    /// Studs the camera has walked in the frame being drawn: none but in
    /// timed frames.
    fn walked(&self) -> f32 {
        if self.timed == 0 || !(WARMUP + 1..=WARMUP + self.timed).contains(&self.drawn) {
            return 0.0;
        }
        (self.drawn - WARMUP) as f32 * WALK_SPEED / 60.0
    }

    /// Notes when this frame began: the interval since the last one is a
    /// timed frame's. The warm-up's GPU times are dropped; the timed frames'
    /// are collected as the picture's first frame begins (those finished by
    /// then: a frame's arrive a frame or two after it).
    fn time_frame(&mut self) {
        let start = Instant::now();
        let first_timed = WARMUP + 1;
        if self.drawn == first_timed {
            roblox_editor_render::gpu_timing::take();
            self.cpu_ms.clear();
            self.gpu_ms.clear();
        } else if (first_timed + 1..=first_timed + self.timed).contains(&self.drawn) {
            if let Some(last) = self.last_start {
                self.cpu_ms.push(start.duration_since(last).as_secs_f64() * 1000.0);
            }
            if self.drawn == first_timed + self.timed {
                (self.passes, self.gpu_ms) = roblox_editor_render::gpu_timing::take();
            }
        }
        self.last_start = Some(start);
    }

    /// The timed frames' costs for the `[render]` line, None without
    /// `--frame-time`. `loading`: something was still loading when the
    /// picture was asked for, so the times may include that work.
    fn frame_time(&mut self, loading: bool) -> Option<serde_json::Value> {
        if self.timed == 0 {
            return None;
        }
        let cpu = summary(&mut std::mem::take(&mut self.cpu_ms));
        let frames = self.gpu_ms.len().max(1) as f64;
        let mut passes = std::collections::BTreeMap::<&str, f64>::new();
        for (label, ms) in std::mem::take(&mut self.passes) {
            *passes.entry(label).or_default() += ms / frames;
        }
        let gpu = summary(&mut std::mem::take(&mut self.gpu_ms));
        Some(serde_json::json!({
            "frames": cpu.map(|s| s.0),
            "cpu_median": cpu.map(|s| s.1),
            "cpu_p95": cpu.map(|s| s.2),
            "cpu_p99": cpu.map(|s| s.3),
            "gpu_frames": gpu.map(|s| s.0),
            "gpu_median": gpu.map(|s| s.1),
            "gpu_p95": gpu.map(|s| s.2),
            "gpu_p99": gpu.map(|s| s.3),
            // (the mean of a frame, so rare work shows its share)
            "gpu_passes": passes,
            "loading": loading,
        }))
    }

    /// Points the camera at the current view. Returns the gameplay camera so
    /// the caller restores it before the next tick, and whether Core UI shows.
    pub fn apply(&self, camera: &mut Camera) -> (Option<Camera>, bool) {
        match self.views.get(self.current) {
            Some(view) => {
                let original = view.shot.as_ref().map(|shot| shot.apply(camera, self.walked()));
                if let Some(near) = view.near {
                    camera.near = near;
                }
                (original, view.core_ui)
            }
            None => (None, false),
        }
    }

    /// After a frame: saves the picture read back since the last one and asks
    /// for this one when it finished a view, noting what that frame cost
    /// (`stats`, Game::shot_stats). `left`: what of the scene is not loaded
    /// yet (Game::loading_left); `elsewhere`: other threads are still working on it;
    /// `missing`: its names (Game::loading_names), for a picture taken without it. Returns
    /// the file written and its cost.
    pub fn end_frame(
        &mut self,
        ctx: &egui::Context,
        now: Option<f32>,
        left: Option<Loading>,
        elsewhere: bool,
        missing: impl FnOnce() -> Vec<String>,
        stats: impl FnOnce() -> Option<serde_json::Value>,
    ) -> Option<(PathBuf, serde_json::Value)> {
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let mut written = None;
        if let (Some(image), Some((index, time))) = (image, self.asked) {
            self.asked = None;
            let stats = self.asked_stats.take().unwrap_or(serde_json::Value::Null);
            let view = &mut self.views[index];
            let error = if image.size == [0, 0] {
                Some("the renderer returned no picture".to_string())
            } else if view.kept {
                match (offscreen::take_depth(), &view.shot) {
                    (Some(Ok(depth)), Some(shot)) => {
                        self.kept.push(Kept { image: image.clone(), depth, rotation: shot.rotation(), near: view.near });
                        None
                    }
                    (Some(Err(error)), _) => Some(error),
                    _ => Some("the renderer returned no depth".to_string()),
                }
            } else {
                save_whole(&image, &view.output).err()
            };
            let [width, height] = image.size;
            drop(image);
            release_memory();
            let mut stats = stats;
            if let Some(map) = stats.as_object_mut() {
                map.insert("width".into(), width.into());
                map.insert("height".into(), height.into());
            }
            view.taken = Some(match error {
                Some(error) => serde_json::json!({"output": view.output, "error": error}),
                None => {
                    written = Some((view.output.clone(), stats.clone()));
                    serde_json::json!({"output": view.output, "time": time, "width": width, "height": height, "stats": stats})
                }
            });
        }
        if let (Some(view), Some(now)) = (self.views.get(self.current), now) {
            let frames = self.frames();
            let waiting = self.drawn > 0 && self.patience.waits(left);
            self.holds = (waiting || self.mirror) && self.timed == 0 && roblox_editor_core::sim_clock::on();
            let settled = self.rasterized >= frames && !waiting && !self.mirror;
            if self.holds {
                if elsewhere {
                    std::thread::sleep(HELD_PAUSE);
                }
            } else if waiting && elsewhere && self.drawn >= frames && now >= view.at {
                std::thread::sleep(LOADING_PAUSE);
            }
            if settled && now >= view.at {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                self.asked = Some((self.current, now));
                let frame_ms = self.frame_time(left.is_some());
                self.asked_stats = stats().map(|mut stats| {
                    if let Some(map) = stats.as_object_mut() {
                        if let Some(frame_ms) = frame_ms {
                            map.insert("frame_ms".into(), frame_ms);
                        }
                        if left.is_some() {
                            map.insert("unloaded".into(), true.into());
                            map.insert("missing".into(), missing().into());
                        }
                    }
                    stats
                });
                self.current += 1;
                self.drawn = 0;
                self.rasterized = 0;
            }
        }
        written
    }

    pub fn finished(&self) -> bool {
        self.current == self.views.len() && self.asked.is_none()
    }

    /// One row per view. A run that ended early has not taken the last ones.
    pub fn report(&self) -> serde_json::Value {
        self.views
            .iter()
            .map(|view| {
                view.taken.clone().unwrap_or_else(
                    || serde_json::json!({"output": view.output, "error": "Play ended before this view"}),
                )
            })
            .collect()
    }
}

/// The count, median, 95th and 99th percentile (nearest rank, ms to 0.01) of
/// `samples`, None when there are none. Sorts them.
fn summary(samples: &mut [f64]) -> Option<(usize, f64, f64, f64)> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_by(f64::total_cmp);
    let n = samples.len();
    let rank = |p: f64| samples[((p * n as f64).ceil() as usize).clamp(1, n) - 1];
    let ms = |v: f64| (v * 100.0).round() / 100.0;
    Some((n, ms(rank(0.5)), ms(rank(0.95)), ms(rank(0.99))))
}

/// A picture appears under its name only when all of it is written, so the
/// caller can keep the finished ones of a run that was ended.
fn save_whole(image: &egui::ColorImage, path: &Path) -> Result<(), String> {
    let part = path.with_extension("part.png");
    save_png(image, &part)?;
    std::fs::rename(&part, path).map_err(|e| e.to_string())
}

/// The scale the next view fits in. A view halves its sides while its frame
/// has no room, down to a quarter. Later views already hold their buffers.
fn fitting_scale(scale: f32, pixels: u64, available_mb: u64, first: bool) -> f32 {
    let mut scale = scale;
    while scale > 0.25 {
        let frame_mb = (pixels as f32 * scale * scale) as u64 * PIXEL_BYTES / (1 << 20);
        let needed = SPARE_MB + if first { FIRST_FRAME_MB + frame_mb } else { 0 };
        if available_mb >= needed {
            break;
        }
        scale *= 0.5;
    }
    scale
}

fn available_mb() -> Option<u64> {
    let info = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = info.lines().find_map(|line| line.strip_prefix("MemAvailable:"))?;
    Some(line.split_whitespace().next()?.parse::<u64>().ok()? / 1024)
}

/// Hands the last picture's memory back to the system before the next view.
fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only returns free heap pages.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn output(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    fn single_view(at: u32) -> Views {
        Views::parse(&json!([{"output": output("a.png"), "at": at}]).to_string()).unwrap()
    }

    #[test]
    fn views_are_taken_in_order_of_their_time() {
        let input = json!([
            {"output": output("a.png"), "at": 5},
            {"output": output("b.png"), "at": 2, "camera": [0,5,9,0,1,0,70]},
            {"output": output("c.png"), "at": 5, "core_ui": true}
        ]);
        let views = Views::parse(&input.to_string()).unwrap();
        let paths: Vec<_> = views.views.iter().map(|v| v.output.as_path()).collect();
        assert_eq!(paths, [output("b.png"), output("a.png"), output("c.png")]);
        assert_eq!(views.first_output(), output("b.png"));
        assert!(views.views[0].shot.is_some() && views.views[1].shot.is_none());
        assert!(views.views[2].core_ui && !views.views[1].core_ui);
    }

    #[test]
    fn unusable_views_are_refused() {
        let nine = vec![json!({"output": output("a.png"), "at": 1}); LIMIT + 1];
        for bad in [
            json!({}),
            json!([]),
            json!(nine),
            json!([{"output": "a.png", "at": 1}]),
            json!([{"output": output("a.png"), "at": -1}]),
            json!([{"output": output("a.png"), "at": 1, "camera": [1,2,3,1,2,3,70]}]),
            json!([{"output": output("a.png"), "at": 1, "zoom": 2}]),
        ] {
            assert!(Views::parse(&bad.to_string()).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_last_frames_before_a_view_are_drawn() {
        let mut views = single_view(1);
        assert!(!views.begin_frame(None));
        assert!(!views.begin_frame(Some(0.9)));
        assert!(views.begin_frame(Some(1.0 - 1.0 / 60.0)));
        assert_eq!(views.drawn, 1);
    }

    /// Files still on their way.
    fn files(left: usize) -> Option<Loading> {
        Some(Loading { coming: [left, 0, 0], ..Loading::default() })
    }

    /// Begins a frame and draws it unless it only waits.
    fn draw(views: &mut Views, loading: Option<Loading>) -> bool {
        assert!(views.begin_frame(Some(1.0)));
        let drawn = !views.only_waits(loading);
        if drawn {
            views.frame_rasterized();
        }
        drawn
    }

    #[test]
    fn a_view_waits_for_what_is_loading_but_not_forever() {
        let ctx = egui::Context::default();
        let mut views = single_view(1);
        for left in (0..6).rev() {
            assert!(!draw(&mut views, files(left)), "a frame that only waits is not drawn");
            views.end_frame(&ctx, Some(1.0), files(left), false, Vec::new, || None);
            // (long ago, but something arrives before the next)
            views.patience.expire();
        }
        assert!(views.asked.is_none(), "it waits as long as something arrives");
        for asked in [false, true] {
            assert!(draw(&mut views, files(0)));
            let missing = || vec!["rbxassetid://7".to_string()];
            views.end_frame(&ctx, Some(1.0), files(0), false, missing, || Some(serde_json::json!({})));
            assert_eq!(views.asked.is_some(), asked, "the picture still has its two frames");
        }
        let said = serde_json::json!({ "unloaded": true, "missing": ["rbxassetid://7"] });
        assert_eq!(views.asked_stats, Some(said), "the result names what the picture lacks");

        let mut views = single_view(1);
        for _ in 0..FRAMES {
            assert!(draw(&mut views, None));
        }
        views.end_frame(&ctx, Some(1.0), None, false, Vec::new, || None);
        assert!(views.asked.is_some(), "nothing loading: the usual two frames");
    }

    #[test]
    fn a_view_draws_its_two_frames_once_everything_is_loaded() {
        let ctx = egui::Context::default();
        let mut views = Views::parse(&json!([
            {"output": output("a.png"), "at": 1},
            {"output": output("b.png"), "at": 1}
        ]).to_string()).unwrap();
        // (five materials to upload, one a frame)
        let drawn: Vec<bool> = [files(4), files(3), files(2), files(1), None, None]
            .into_iter()
            .map(|loading| {
                assert!(views.asked.is_none());
                let drawn = draw(&mut views, loading);
                views.end_frame(&ctx, Some(1.0), loading, false, Vec::new, || None);
                drawn
            })
            .collect();
        assert_eq!(drawn, [false, false, false, false, true, true]);
        assert_eq!((views.current, views.drawn, views.rasterized), (1, 0, 0));
        // Loaded between the draw and the frame's end: that frame showed less.
        let mut views = single_view(1);
        for _ in 0..FRAMES {
            draw(&mut views, files(1));
        }
        views.end_frame(&ctx, Some(1.0), None, false, Vec::new, || None);
        assert!(views.asked.is_none());
    }

    #[test]
    fn timed_frames_come_before_the_picture_and_play_as_in_game() {
        let mut views = single_view(3);
        views.set_frame_time(4);
        roblox_editor_render::gpu_timing::set_measuring(false);
        let frames = FRAMES + WARMUP + 4;
        assert!(!views.begin_frame(Some(2.9 - frames as f32 / 60.0)));
        let (mut pictures, mut walked) = (0, 0.0f32);
        for _ in 0..frames {
            assert!(views.begin_frame(Some(3.0 - frames as f32 / 60.0)));
            pictures += views.picture_frame() as u32;
            walked = walked.max(views.walked());
        }
        assert_eq!(pictures, FRAMES);
        assert_eq!((walked, views.walked()), (4.0 * WALK_SPEED / 60.0, 0.0));
        assert_eq!(views.cpu_ms.len(), 4);
        let timed = views.frame_time(false).unwrap();
        assert_eq!(timed["frames"], 4);
        assert!(timed["gpu_median"].is_null());
    }

    #[test]
    fn frame_times_give_the_median_and_high_percentiles() {
        let mut samples: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        assert_eq!(summary(&mut samples), Some((100, 50.0, 95.0, 99.0)));
        assert_eq!(summary(&mut [7.004]), Some((1, 7.0, 7.0, 7.0)));
        assert_eq!(summary(&mut []), None);
    }

    #[test]
    fn a_view_not_taken_is_named_in_the_report() {
        let mut views = Views::parse(&json!([
            {"output": output("a.png"), "at": 1},
            {"output": output("b.png"), "at": 2}
        ]).to_string()).unwrap();
        views.views[0].taken = Some(json!({"output": output("a.png"), "time": 1.0}));
        let report = views.report();
        assert_eq!(report[0]["time"], 1.0);
        assert_eq!(report[1]["output"], json!(output("b.png")));
        assert!(report[1]["error"].is_string());
        assert!(!views.finished());
    }

    #[test]
    fn short_memory_makes_the_views_smaller() {
        let full_hd = 1920 * 1080;
        assert_eq!(fitting_scale(1.0, full_hd, 2000, true), 1.0);
        assert_eq!(fitting_scale(1.0, full_hd, 500, true), 0.5);
        assert_eq!(fitting_scale(1.0, full_hd, 100, true), 0.25);
        // (the buffers of a later view are already there)
        assert_eq!(fitting_scale(1.0, full_hd, 300, false), 1.0);
        assert_eq!(fitting_scale(0.5, full_hd, 50, false), 0.25);
        // (never larger again)
        assert_eq!(fitting_scale(0.5, full_hd, 4000, false), 0.5);
    }
}
