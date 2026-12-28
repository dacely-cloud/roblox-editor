//! `--nexa-film JSON`: one shot of a film, exactly as many frames as asked for.
//!
//! The recording of `video.rs` shows whatever Play shows from its first tick.
//! A film needs the opposite: the clock waits for the picture. Play runs
//! undrawn until the place says that the shot is set (Workspace attribute
//! `ShortReady`) or for the seconds asked for. Then time stands still while
//! meshes, textures, materials, light and reflections finish, and does so
//! again whenever a later frame shows something that hasn't loaded, so
//! nothing pops in and a slow machine films the same frames as a fast one.
//!
//! The first Play tick after that is frame 0, or the one just played when the
//! place already stepped its film second (`ShortTime`) in it. With `samples` a frame is the
//! mean of several following ticks (an open shutter: motion blur), of all of
//! them where something goes far in the picture and of fewer where nothing does
//! (`swift.rs`), with
//! `smooth` each of them is drawn several times, the camera turned by a
//! fraction of a pixel (finer edges without a larger picture in memory).
//!
//! Beside the silent clip go the place's sound (WAV, same first and last
//! frame) and what the camera saw ten times a second (`view.rs`).
mod swift;
mod view;
mod writer;

use super::movement::Movement;
use super::patience::Patience;
use crate::game::{FilmPass, Game, Loading};
use rbx_dom_weak::types::{Attributes, Variant};
use rbx_dom_weak::ustr;
use roblox_editor_core::doc::Document;
use roblox_editor_core::log::{Level, LogLine};
use roblox_editor_core::{mech, sim_clock};
use roblox_editor_engine::audio::export::Speaker;
use roblox_editor_render::depth_shot;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use roblox_editor_core::time::{Duration, Instant};

/// The most pixels of a frame, and the longest side.
const MAX_PIXELS: u32 = 1920 * 1080;
const MAX_SIDE: u32 = 1920;
/// The most frames of one shot: two minutes at 60 a second.
const MAX_FRAMES: u32 = 7200;
/// Pictures in one frame: ticks in the open shutter times pictures of each.
const MAX_LAYERS: u32 = 64;
/// Seconds of Play the place has for `ShortReady`.
const READY_SECONDS: f64 = 60.0;
/// Wall-clock time Play has to start.
const START_WAIT: Duration = Duration::from_secs(300);

/// How often a take is checked for parts that its pictures lack.
const UNDRAWN_SECONDS: u32 = 1;
/// Passes in which nothing may turn out to be loading before the shot starts.
const QUIET_PASSES: u32 = 3;
/// Passes the light has before the shot starts, and the most it gets.
const LIGHT_PASSES: u32 = 12;
const LIGHT_PASSES_MAX: u32 = 600;
/// The picture drawn while only the reflections of the set are made.
const SMALL: [u32; 2] = [64, 64];
/// Seconds between two entries of the report.
const REPORT_SECONDS: f64 = 0.1;
const MAX_LINES: usize = 20;

/// One shot, as `--nexa-film` gives it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    /// New files in the caller's private folder.
    output: PathBuf,
    sound: Option<PathBuf>,
    report: PathBuf,
    /// How far every pixel of every frame is from the camera, for work on the
    /// picture afterwards.
    depth: Option<PathBuf>,
    fps: u32,
    frames: u32,
    /// Play ticks the shutter is open in one frame (motion blur).
    #[serde(default = "one")]
    samples: u32,
    /// Pictures of each tick of a calm frame, turned by fractions of a pixel.
    #[serde(default = "one")]
    smooth: u32,
    /// Workspace attribute `ShortShot`, set before Play.
    shot: Option<String>,
    /// Seconds of Play before frame 0. Without it the shot starts when the
    /// place sets `ShortReady`.
    after: Option<f64>,
    /// Film second of frame 0, and how far that is before the shot's start.
    #[serde(default)]
    start: f64,
    #[serde(default)]
    lead: f64,
    /// Whether the game's own ScreenGuis and names are in the picture. What
    /// stands in the world, such as a sign's SurfaceGui, always is.
    #[serde(default)]
    gui: bool,
    /// Who the report follows: name to the path of the Model.
    #[serde(default)]
    actors: BTreeMap<String, String>,
    /// Objects and effects to keep an eye on, by name, with their paths.
    #[serde(default)]
    things: BTreeMap<String, String>,
}

fn one() -> u32 {
    1
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// Play runs undrawn until the shot is set.
    Setting,
    /// Time stands still: assets load.
    Loading { quiet: u32 },
    /// Play stands still: light and reflections settle.
    Lighting { passes: u32 },
    Rolling,
}

/// What the pass just drawn was to the film.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Taken {
    /// One of the pictures a frame is made of.
    pub picture: bool,
    /// The one whose depth is the frame's.
    pub depth: bool,
    /// A picture that only `movement.rs` looks at.
    pub look: bool,
    /// Nothing follows it.
    pub last: bool,
}

pub struct Film {
    request: Request,
    size: [u32; 2],
    /// Play ticks a second and in one frame.
    hz: u32,
    step: u32,
    phase: Phase,
    /// The tick of the shot being drawn.
    tick: u32,
    /// Its pictures taken so far.
    layer: u32,
    /// At how many ticks of the open shutter this frame is drawn, and how
    /// often each.
    drawn: u32,
    turns: u32,
    /// For how many ticks it is open in this frame. A face that flies closes
    /// it sooner.
    open: u32,
    /// Where things stood in the picture one tick ago.
    places: swift::Places,
    /// The pass draws the tick again, without a step of Play.
    again: bool,
    /// The place took the shot's first step while Play ran undrawn, so tick 0
    /// is the moment that stands.
    stands: bool,
    /// Ticks of Play before the shot.
    waited: u32,
    patience: Patience,
    /// Whether the last pass found something loading that it waits for.
    waits: bool,
    /// What a picture lacks that never finished loading (`Game::loading_names`).
    missing: Vec<String>,
    /// The parts that a picture looked at lacked (`Game::undrawn`).
    undrawn: Option<serde_json::Value>,
    /// Pictures that a frame showed with fewer texels than it had pixels for them,
    /// for want of memory: the side each was to have and got.
    lowered: std::collections::BTreeMap<String, (u32, u32)>,
    closeups: super::closeup::Closeups,
    /// The farthest the place's film second was from ours, once it tells it.
    drift: Option<f64>,
    speaker: Speaker,
    pcm: Vec<u8>,
    writer: Option<writer::Writer>,
    depth: Option<writer::Writer>,
    /// The camera of every frame that has a depth.
    cameras: Vec<serde_json::Value>,
    mean: writer::Mean,
    seen: Vec<serde_json::Value>,
    pub(super) movement: Movement,
    started: Instant,
    set_at: Option<Instant>,
    rolled_at: Option<Instant>,
    /// When each picture was handed to the encoder.
    handed: Vec<Instant>,
    failed: Option<String>,
    errors: Vec<String>,
    warnings: Vec<String>,
}

impl Film {
    pub fn parse(json: &str, size: [u32; 2], dt: Option<f64>) -> Result<Self, String> {
        let request: Request = serde_json::from_str(json).map_err(|e| format!("--nexa-film: {e}"))?;
        let hz = dt.map_or(0, |dt| (1.0 / dt).round() as u32);
        if !(1..=60).contains(&request.fps) || !(1..=960).contains(&hz) || hz % request.fps != 0 {
            return Err("--nexa-film: --fixed-dt must be a whole number of ticks in a frame (60hz or 240hz for 30 frames a second)".into());
        }
        let step = hz / request.fps;
        if !(1..=MAX_FRAMES).contains(&request.frames) {
            return Err(format!("--nexa-film: 1 to {MAX_FRAMES} frames"));
        }
        if !(1..=step).contains(&request.samples) || request.smooth == 0 || request.samples.saturating_mul(request.smooth) > MAX_LAYERS {
            return Err(format!("--nexa-film: 1 to {step} samples at this --fixed-dt, and at most {MAX_LAYERS} pictures a frame"));
        }
        if size.iter().any(|n| !(16..=MAX_SIDE).contains(n) || n % 2 != 0) || size[0] * size[1] > MAX_PIXELS {
            return Err("--nexa-film: an even --window of up to 1920x1080 pixels, either way up".into());
        }
        if request.after.is_some_and(|s| !(0.0..=600.0).contains(&s)) || !request.start.is_finite() || !request.lead.is_finite() {
            return Err("--nexa-film: after is 0 to 600 seconds, start and lead are seconds".into());
        }
        let paths = [Some(&request.output), Some(&request.report), request.sound.as_ref(), request.depth.as_ref()];
        if paths.into_iter().flatten().any(|p| !p.is_absolute() || p.exists()) {
            return Err("--nexa-film: output, sound, report and depth are absolute paths of new files".into());
        }
        Ok(Self {
            mean: writer::Mean::new(size),
            drawn: request.samples,
            open: request.samples,
            turns: request.smooth,
            places: swift::Places::default(),
            speaker: Speaker::start(hz)?,
            request,
            size,
            hz,
            step,
            phase: Phase::Setting,
            tick: 0,
            layer: 0,
            again: false,
            stands: false,
            waited: 0,
            patience: Patience::default(),
            waits: false,
            missing: Vec::new(),
            undrawn: None,
            lowered: Default::default(),
            closeups: Default::default(),
            drift: None,
            pcm: Vec::new(),
            writer: None,
            depth: None,
            cameras: Vec::new(),
            seen: Vec::new(),
            movement: Movement::default(),
            started: Instant::now(),
            handed: Vec::new(),
            set_at: None,
            rolled_at: None,
            failed: None,
            errors: Vec::new(),
            warnings: Vec::new(),
        })
    }

    /// The shot the place has to be told (`announce`), if any.
    pub fn shot(&self) -> Option<String> {
        self.request.shot.clone()
    }

    pub(super) fn open(&mut self, format: &str) -> Result<(), String> {
        self.writer = Some(writer::Writer::start(&self.request.output, self.size, self.request.fps, format)?);
        self.depth = self.request.depth.as_ref().map(|path| writer::Writer::depth(path, self.size, self.request.fps)).transpose()?;
        Ok(())
    }

    /// Whether a tick is drawn: the shutter is open and the frame needs it.
    fn exposed(&self, tick: u32) -> bool {
        self.nth(tick).is_some()
    }

    /// Which picture of its frame a tick gives, if any. A shutter that is
    /// open for less stays in the middle, so nothing jumps between frames.
    fn nth(&self, tick: u32) -> Option<u32> {
        let since = (tick % self.step).checked_sub((self.request.samples - self.open) / 2)?;
        let stride = self.open / self.drawn;
        (since < self.open && since.is_multiple_of(stride)).then(|| since / stride)
    }

    /// Before the first picture of a frame: how many it needs. Pictures of
    /// following ticks smooth the edges as well as several of the same one do.
    fn measure(&mut self, game: &Game) {
        let last = self.tick % self.step == self.step - 1;
        let first = self.tick % self.step == 0;
        if self.request.samples == 1 || !(first || last) {
            return;
        }
        let places = swift::Places::of(game, self.size);
        if first {
            let calm = swift::pictures(self.request.samples, 0.0, self.size);
            self.open = places.open(&self.places, self.request.samples, self.size);
            self.drawn = swift::pictures(self.open, places.farthest(&self.places, self.size), self.size);
            self.turns = (calm * self.request.smooth).div_ceil(self.drawn);
        }
        self.places = places;
    }

    /// Before a pass: what it may move and draw.
    pub fn before(&self, game: &mut Game) {
        let pass = match self.phase {
            Phase::Setting => FilmPass { play: true, clock: true, ..FilmPass::default() },
            Phase::Loading { .. } => FilmPass::default(),
            Phase::Lighting { .. } => FilmPass { clock: true, probe: true, size: Some(SMALL), ..FilmPass::default() },
            Phase::Rolling if self.movement.due() => FilmPass { draw: true, ..FilmPass::default() },
            Phase::Rolling => {
                let draw = self.exposed(self.tick);
                let count = self.drawn * self.turns;
                let step = !self.again && !self.stands;
                FilmPass {
                    play: step,
                    clock: step,
                    // (nothing is drawn again before it has loaded)
                    draw: draw && !self.waits,
                    probe: draw && !self.again,
                    jitter: jitter(self.nth(self.tick).unwrap_or(0) * self.turns + self.layer, count),
                    size: None,
                }
            }
        };
        sim_clock::hold(!pass.play);
        if pass.clock && !pass.play {
            sim_clock::advance_scenery();
        }
        game.still = true;
        game.gui.world_only = !self.request.gui || self.movement.due();
        game.film_view = self.movement.view();
        roblox_editor_render::lighting::show_paint_only(self.movement.paints());
        game.film = Some(pass);
    }

    /// After a pass was laid out and its world drawn.
    pub fn after(&mut self, game: &Game, playing: bool) -> Taken {
        let nothing = Taken { picture: false, depth: false, look: false, last: false };
        if !playing {
            if self.started.elapsed() > START_WAIT {
                self.failed = Some(format!("Play did not run within {} seconds", START_WAIT.as_secs()));
            }
            return nothing;
        }
        let left = game.loading_left();
        match self.phase {
            Phase::Setting => {
                // (only the last tick before the shot can belong to it)
                self.pcm.clear();
                self.speaker.tick(0, &mut self.pcm);
                self.waited += 1;
                self.set(game);
            }
            Phase::Loading { quiet } => {
                let waits = self.waits(game, left);
                self.phase = if !waits && (left.is_some() || quiet + 1 >= QUIET_PASSES) {
                    // (the place joins and gets ready a tick sooner or later
                    // each time, which must not show in the light)
                    sim_clock::round_up_scenery(READY_SECONDS + 1.0);
                    Phase::Lighting { passes: 0 }
                } else {
                    Phase::Loading { quiet: if waits { 0 } else { quiet + 1 } }
                };
                if waits {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            Phase::Lighting { passes } => {
                let settled = passes >= LIGHT_PASSES && (!game.film_probe || game.env_probe.settled());
                self.phase = if settled || passes >= LIGHT_PASSES_MAX {
                    self.rolled_at = Some(Instant::now());
                    Phase::Rolling
                } else {
                    Phase::Lighting { passes: passes + 1 }
                };
            }
            Phase::Rolling if self.movement.due() => return Taken { look: self.movement.sees(game.film_drawn), ..nothing },
            Phase::Rolling => return self.roll(game, left),
        }
        nothing
    }

    /// Ends the wait for the shot to be set, or fails it.
    fn set(&mut self, game: &Game) {
        let seconds = f64::from(self.waited) / f64::from(self.hz);
        let set = match self.request.after {
            None => matches!(workspace_attribute(&game.doc, "ShortReady"), Some(Variant::Bool(true))),
            Some(after) => seconds + 1e-9 >= after,
        };
        if set {
            self.stands = self.off(&game.doc).is_some_and(|off| off.abs() < 0.5 / f64::from(self.hz));
            if !self.stands {
                self.pcm.clear();
            }
            self.set_at = Some(Instant::now());
            self.phase = Phase::Loading { quiet: 0 };
        } else if self.request.after.is_none() && seconds > READY_SECONDS {
            let errors = said(&game.log, Level::Error).join("; ");
            self.failed = Some(format!(
                "the place did not set the Workspace attribute ShortReady within {READY_SECONDS:.0} seconds of Play. {errors}"
            ));
        }
    }

    /// Whether this moment waits for what is `left` to load.
    fn waits(&mut self, game: &Game, left: Option<Loading>) -> bool {
        self.waits = self.patience.waits(left);
        if self.patience.gave_up() && self.missing.is_empty() {
            self.missing = game.loading_names();
        }
        self.waits
    }

    fn roll(&mut self, game: &Game, left: Option<Loading>) -> Taken {
        if !self.again {
            if !std::mem::take(&mut self.stands) {
                self.speaker.tick(self.tick, &mut self.pcm);
            }
            self.check_clock(&game.doc);
            self.measure(game);
            if self.tick % self.step == 0 {
                self.look(game);
            }
        }
        let picture = self.exposed(self.tick);
        let mut depth = false;
        if picture {
            self.again = true;
            if self.waits(game, left) || !game.film_drawn {
                return Taken { picture: false, depth: false, look: false, last: false };
            }
            // (the middle of the open shutter, where a moving edge's mean lies)
            depth = self.depth.is_some() && self.layer == 0 && self.nth(self.tick) == Some(self.drawn / 2);
            if depth {
                self.cameras.push(view::camera(&game.cam, 1e6));
            }
            self.layer += 1;
            if self.layer < self.turns {
                return Taken { picture: true, depth, look: false, last: false };
            }
            self.layer = 0;
            self.again = false;
            if self.undrawn.is_none() && self.tick % (self.hz * UNDRAWN_SECONDS) == 0 {
                self.undrawn = game.undrawn();
            }
            for (picture, sides) in &game.textures.lowered {
                let worst = self.lowered.entry(picture.clone()).or_insert(*sides);
                if sides.1 < worst.1 {
                    *worst = *sides;
                }
            }
            // (the frame is complete with the last picture of its open shutter)
            if self.nth(self.tick) == Some(self.drawn - 1) {
                self.movement.frame(&game.drawn_from, f64::from(self.tick / self.step) / f64::from(self.request.fps));
            }
        }
        self.tick += 1;
        // (the ticks after the last shutter closed still belong to the sound)
        let last = self.tick == self.request.frames * self.step;
        if last {
            self.errors = said(&game.log, Level::Error);
            self.warnings = said(&game.log, Level::Warn);
        }
        Taken { picture, depth, look: false, last }
    }

    /// How far the place's own film second is from ours, when it tells it.
    fn off(&self, doc: &Document) -> Option<f64> {
        // (a take of gameplay starts in the middle of it, not on the film clock)
        if self.request.after.is_some() {
            return None;
        }
        let told = match workspace_attribute(doc, "ShortTime")? {
            Variant::Float64(t) => t,
            Variant::Float32(t) => f64::from(t),
            _ => return None,
        };
        Some(told - (self.request.start + f64::from(self.tick) / f64::from(self.hz)))
    }

    fn check_clock(&mut self, doc: &Document) {
        let Some(off) = self.off(doc) else { return };
        if self.drift.is_none_or(|worst| off.abs() > worst.abs()) {
            self.drift = Some(off);
        }
    }

    fn look(&mut self, game: &Game) {
        let t = f64::from(self.tick / self.step) / f64::from(self.request.fps);
        self.closeups.follow(game, &game.cam, self.size, t, t - self.request.lead);
        if self.seen.len() as f64 * REPORT_SECONDS <= t + 1e-6 {
            self.seen.push(view::entry(game, self.size, [&self.request.actors, &self.request.things], t - self.request.lead));
        }
    }

    /// One picture, read back from the GPU.
    pub(super) fn write(&mut self, bytes: &[u8], stride: usize) -> Result<(), String> {
        let writer = self.writer.as_mut().ok_or("film: no encoder")?;
        let layers = self.drawn * self.turns;
        let t = f64::from(writer.written()) / f64::from(self.request.fps);
        if layers == 1 {
            self.movement.written(bytes, stride, self.size, t);
            writer.frame(bytes, stride)?;
            self.handed.push(Instant::now());
            return Ok(());
        }
        if self.mean.add(bytes, stride)? == layers {
            let (mean, row) = (self.mean.take(layers), self.size[0] as usize * 4);
            self.movement.written(mean, row, self.size, t);
            writer.frame(mean, row)?;
            self.handed.push(Instant::now());
        }
        Ok(())
    }

    /// The distances of the picture just drawn (`depth_shot::read`).
    pub(super) fn write_depth(&mut self, codes: &[u8]) -> Result<(), String> {
        self.depth.as_mut().ok_or("film: no depth asked for")?.frame(codes, self.size[0] as usize * 2)
    }

    /// Why the shot cannot be filmed, once that is certain.
    pub(super) fn failure(&self) -> Option<String> {
        self.failed.clone()
    }

    pub(super) fn finish(mut self) -> Result<(), String> {
        let writer = self.writer.take().ok_or("film: no encoder")?;
        writer.finish(self.request.frames)?;
        if let Some(depth) = self.depth.take() {
            depth.finish(self.request.frames)?;
        }
        let sound = self.request.sound.as_ref().filter(|_| !self.pcm.is_empty());
        if let Some(path) = sound {
            writer::wav(path, &self.pcm)?;
        }
        let now = Instant::now();
        let between = |a: Option<Instant>, b: Option<Instant>| a.zip(b).map_or(0.0, |(a, b)| (b - a).as_secs_f64());
        let mut pace: Vec<f64> = self.handed.windows(2).map(|pair| (pair[1] - pair[0]).as_secs_f64()).collect();
        pace.sort_by(f64::total_cmp);
        // (the picture that this share of them needed no longer than)
        let share = |part: f64| pace.get(((pace.len() as f64 * part).ceil() as usize).saturating_sub(1)).copied();
        let mut report = serde_json::json!({
            "fps": self.request.fps,
            "count": self.request.frames,
            "size": self.size,
            "sound": sound.is_some(),
            "drift": self.drift,
            "unloaded": !self.missing.is_empty(),
            "missing": self.missing,
            "undrawn": self.undrawn,
            "lowered": self.lowered.iter().map(|(picture, (wanted, given))| serde_json::json!({ "picture": picture, "wanted": wanted, "given": given })).collect::<Vec<_>>(),
            "closeups": self.closeups.report(),
            "errors": self.errors,
            "warnings": self.warnings,
            "seconds": {
                "set": between(Some(self.started), self.set_at),
                "settle": between(self.set_at, self.rolled_at),
                "roll": between(self.rolled_at, Some(now)),
                "picture": { "half": share(0.5), "most": share(0.99), "longest": share(1.0) },
            },
            "frames": self.seen,
            "movement": self.movement.report(self.request.lead),
        });
        if self.request.depth.is_some() {
            report["depth"] = serde_json::json!({ "near": mech::NEAR, "far": depth_shot::FAR, "cameras": self.cameras });
        }
        writer::new_file(&self.request.report, report.to_string().as_bytes())
    }
}

/// Tells the place which shot it plays, right before Play starts.
pub fn announce(shot: &str, doc: &mut Document) {
    let Some(workspace) = doc.workspace() else { return };
    let mut attributes = match doc.prop(workspace, "Attributes") {
        Some(Variant::Attributes(a)) => a,
        _ => Attributes::new(),
    };
    attributes.insert("ShortShot".into(), Variant::String(shot.into()));
    attributes.remove("ShortReady");
    doc.set_prop_live(workspace, ustr("Attributes"), Variant::Attributes(attributes));
}

fn workspace_attribute(doc: &Document, name: &str) -> Option<Variant> {
    match doc.prop(doc.workspace()?, "Attributes")? {
        Variant::Attributes(a) => a.get(name).cloned(),
        _ => None,
    }
}

/// The first lines of a level in the Output, each once.
fn said(log: &[LogLine], level: Level) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in log.iter().filter(|line| line.level == level) {
        let text: String = line.text.chars().take(400).collect();
        if !lines.contains(&text) {
            lines.push(text);
        }
        if lines.len() == MAX_LINES {
            break;
        }
    }
    lines
}

/// Where in the pixel the `index`th of `count` pictures looks: the Halton
/// sequence in 2 and 3, centred. A single picture looks at the middle.
fn jitter(index: u32, count: u32) -> [f32; 2] {
    if count <= 1 {
        return [0.0; 2];
    }
    [2, 3].map(|base| {
        let (mut i, mut f, mut r) = (index + 1, 1.0, 0.0);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r - 0.5
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(extra: &str) -> String {
        let dir = std::env::temp_dir().join(format!("roblox-editor-film-{}", std::process::id()));
        let path = |ext: &str| serde_json::to_string(&dir.join(format!("a.{ext}"))).unwrap();
        format!(r#"{{"output":{},"report":{},"fps":30,"frames":12{extra}}}"#, path("mp4"), path("json"))
    }

    #[test]
    fn refuses_what_cannot_be_filmed_exactly() {
        let size = [1080, 1920];
        let at = |hz: f64| Some(1.0 / hz);
        let bad = [
            (request(""), size, None),
            (request(""), size, at(50.0)),
            (request(r#","samples":3"#), size, at(60.0)),
            (request(r#","smooth":0"#), size, at(60.0)),
            (request(r#","nope":1"#), size, at(60.0)),
            (request(""), [1081, 1920], at(60.0)),
            (request(""), [1920, 1920], at(60.0)),
        ];
        for (json, size, dt) in bad {
            assert!(Film::parse(&json, size, dt).is_err(), "{json} {size:?} {dt:?}");
        }
    }

    #[test]
    fn a_take_tells_each_warning_once() {
        let line = |level, text: &str| LogLine { at: String::new(), level, text: text.into() };
        let mut log: Vec<LogLine> = (0..50).map(|_| line(Level::Warn, "Layered clothing couldn't be fitted: Jacket")).collect();
        log.push(line(Level::Info, "score 3"));
        log.push(line(Level::Warn, "no spawn"));
        assert_eq!(said(&log, Level::Warn), ["Layered clothing couldn't be fitted: Jacket", "no spawn"]);
        assert!(said(&log, Level::Error).is_empty());
        log.extend((0..50).map(|n| line(Level::Warn, &n.to_string())));
        assert_eq!(said(&log, Level::Warn).len(), MAX_LINES);
    }

    #[test]
    fn the_pictures_of_a_pixel_stay_inside_it_and_differ() {
        assert_eq!(jitter(0, 1), [0.0, 0.0]);
        let all: Vec<[f32; 2]> = (0..16).map(|i| jitter(i, 16)).collect();
        assert!(all.iter().flatten().all(|v| v.abs() <= 0.5));
        let mean = all.iter().fold([0.0f32; 2], |m, j| [m[0] + j[0] / 16.0, m[1] + j[1] / 16.0]);
        assert!(mean[0].abs() < 0.08 && mean[1].abs() < 0.08, "{mean:?}");
        assert!(all.windows(2).all(|w| w[0] != w[1]));
    }

    /// Keeps the job threads busy until it is opened or dropped.
    struct Gate(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl Gate {
        fn closed() -> Self {
            let open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            for _ in 0..roblox_editor_core::mech::ASSET_WORK_THREADS {
                let open = open.clone();
                roblox_editor_core::asset_work::spawn(move || {
                    while !open.load(std::sync::atomic::Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                });
            }
            Self(open)
        }

        fn open(&self) {
            self.0.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    impl Drop for Gate {
        fn drop(&mut self) {
            self.open();
        }
    }

    /// How wide the label of a take is drawn, in hundredths of a point, whose font is named by
    /// asset ID: in every pass, and in its pictures alone. The font's check takes longer than a take
    /// waits for anything else. `each` runs before every pass.
    fn labelled_take(id: u64, mut each: impl FnMut(&mut Game)) -> (Vec<Option<i32>>, Vec<Option<i32>>) {
        use roblox_editor_engine::gui::{DrawIn, Roots};
        // (one take at a time has the sound)
        static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        let gate = Gate::closed();
        let mut waited = 0;
        let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let family = format!(r#"{{"faces":[{{"weight":400,"style":"normal","assetId":"rbxassetid://{}"}}]}}"#, id + 1);
        roblox_editor_core::studio_vfs::insert_rbx_asset(id, std::sync::Arc::new(family.into_bytes()));
        let file = std::fs::read(fonts.join("AccanthisADFStd-Regular.otf")).unwrap();
        roblox_editor_core::studio_vfs::insert_rbx_asset(id + 1, std::sync::Arc::new(file));
        let place = format!(
            r#"<roblox version="4"><Item class="StarterGui" referent="S"><Properties><string name="Name">StarterGui</string></Properties>
            <Item class="ScreenGui" referent="G"><Properties><string name="Name">Gui</string></Properties>
            <Item class="TextLabel" referent="T"><Properties><string name="Name">Title</string><string name="Text">Title</string>
            <float name="BackgroundTransparency">1</float><float name="TextSize">40</float>
            <Font name="FontFace"><Family><url>rbxassetid://{id}</url></Family><Weight>400</Weight><Style>Normal</Style></Font>
            <UDim2 name="Size"><XS>1</XS><XO>0</XO><YS>1</YS><YO>0</YO></UDim2></Properties></Item></Item></Item></roblox>"#
        );
        let mut game = Game::new(None);
        game.doc = Document::from_place_bytes(place.as_bytes(), "take.rbxlx".into()).unwrap();
        let json = request(r#","after":0,"gui":true"#).replace("a.mp4", &format!("{id}.mp4")).replace("a.json", &format!("{id}.json"));
        let mut film = Film::parse(&json, [320, 240], Some(1.0 / 60.0)).unwrap();
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 240.0));
        let (mut passes, mut pictures) = (Vec::new(), Vec::new());
        loop {
            assert!(film.started.elapsed() < Duration::from_secs(30), "stalled after {} pictures", pictures.len());
            each(&mut game);
            waited += u32::from(game.gui.decoding());
            if waited > 2 * (QUIET_PASSES + LIGHT_PASSES) {
                gate.open();
            }
            film.before(&mut game);
            game.poll_assets();
            let raw = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
            let mut out = ctx.run_ui(raw, |ui| {
                let Game { doc, cam, assets, gui, .. } = &mut game;
                gui.sync_roots(doc);
                let shown = DrawIn {
                    render_state: None,
                    doc,
                    cam,
                    rect,
                    store: assets,
                    doc_dir: None,
                    sight: None,
                    playing: false,
                    fixed_step: true,
                    roots: Roots::View,
                };
                gui.draw(ui.ctx(), ui.painter(), shown);
            });
            out.textures_delta.clear();
            game.film_drawn = true;
            let taken = film.after(&game, true);
            // The test draws GUI only. A real offscreen pass acknowledges
            // every movement probe, even if the world buffer is unreadable.
            if taken.look {
                film.movement.skip();
            }
            assert!(film.failed.is_none() && film.missing.is_empty(), "{:?} {:?}", film.failed, film.missing);
            let mut drawn = egui::Rect::NOTHING;
            for shape in &out.shapes {
                if let egui::Shape::Mesh(mesh) = &shape.shape {
                    drawn |= mesh.calc_bounds();
                }
            }
            let width = drawn.is_positive().then(|| (drawn.width() * 100.0).round() as i32);
            passes.push(width);
            if taken.picture {
                pictures.push(width);
            }
            if taken.last {
                return (passes, pictures);
            }
        }
    }

    #[test]
    fn a_take_has_a_font_that_is_slow_to_check_from_its_first_picture() {
        let (passes, pictures) = labelled_take(9_100_000_000_000_000_401, |_| {});
        let (substitute, own) = (passes.iter().flatten().next().unwrap(), pictures[0].unwrap());
        assert_ne!(*substitute, own, "the label never stood in the default font");
        assert_eq!(pictures, [Some(own); 12]);
    }

    #[test]
    fn a_text_that_goes_while_its_font_is_checked_holds_no_take_up() {
        let (passes, pictures) = labelled_take(9_100_000_000_000_000_411, |game| {
            // (as soon as its check has begun)
            if let (true, Some(gui)) = (game.gui.decoding(), game.doc.find_child(game.doc.dom.root_ref(), "StarterGui")) {
                game.doc.set_prop_live(gui, ustr("ShowDevelopmentGui"), Variant::Bool(false));
            }
        });
        assert!(passes.iter().any(Option::is_some), "the label was never drawn");
        assert_eq!(pictures, [None; 12]);
    }
}
