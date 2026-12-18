//! `--nexa-views JSON`: several offscreen pictures from one Play run, each
//! with its own file, time and camera.
//!
//! Play costs the same for one picture as for eight, but a software renderer
//! needs seconds for every frame it draws. Nothing is drawn until a view is
//! about to be taken, and a view draws two frames: one from its camera and
//! the picture. Only what is still loading makes it wait longer. The views
//! follow each other through one frame buffer, so eight of them need about
//! as much memory as one.
use crate::nexa_shot::Shot;
use crate::offscreen;
use crate::run_harness::save_png;
use roblox_editor_render::camera::Camera;
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The most views one run takes.
const LIMIT: usize = 8;

/// Frames drawn for each view. The last one is the picture.
const FRAMES: u32 = 2;

/// The most frames a view draws while something of it is still loading.
const LOADING_FRAMES: u32 = 12;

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
    /// What the report says, once the view was taken.
    taken: Option<serde_json::Value>,
}

/// The views of a run, in the order they are taken.
pub struct Views {
    views: Vec<View>,
    /// The view being drawn, and the frames drawn for it.
    current: usize,
    drawn: u32,
    /// The view whose frame is being read back, and its time.
    asked: Option<(usize, f32)>,
    /// Device px per point of the views still to come, and the pixels of a
    /// full-size one.
    scale: f32,
    pixels: u64,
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
            views.push(View { output: entry.output, at: entry.at, shot, core_ui: entry.core_ui, taken: None });
        }
        // (stable: views of one moment keep the order they were given in)
        views.sort_by(|a, b| a.at.total_cmp(&b.at));
        Ok(Self { views, current: 0, drawn: 0, asked: None, scale: 1.0, pixels: 0 })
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
        if now.unwrap_or(0.0) + FRAMES as f32 / 60.0 < view.at {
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
        true
    }

    /// Points the camera at the current view. Returns the gameplay camera so
    /// the caller restores it before the next tick, and whether Core UI shows.
    pub fn apply(&self, camera: &mut Camera) -> (Option<Camera>, bool) {
        match self.views.get(self.current) {
            Some(view) => (view.shot.as_ref().map(|shot| shot.apply(camera)), view.core_ui),
            None => (None, false),
        }
    }

    /// After a frame: saves the picture read back since the last one and asks
    /// for this one when it finished a view. Returns the files written.
    pub fn end_frame(&mut self, ctx: &egui::Context, now: Option<f32>, loading: bool) -> Option<PathBuf> {
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        let mut written = None;
        if let (Some(image), Some((index, time))) = (image, self.asked) {
            self.asked = None;
            let view = &mut self.views[index];
            let error = if image.size == [0, 0] {
                Some("the renderer returned no picture".to_string())
            } else {
                save_whole(&image, &view.output).err()
            };
            let [width, height] = image.size;
            drop(image);
            release_memory();
            view.taken = Some(match error {
                Some(error) => serde_json::json!({"output": view.output, "error": error}),
                None => {
                    written = Some(view.output.clone());
                    serde_json::json!({"output": view.output, "time": time, "width": width, "height": height})
                }
            });
        }
        if let (Some(view), Some(now)) = (self.views.get(self.current), now) {
            let settled = self.drawn >= if loading { LOADING_FRAMES } else { FRAMES };
            if settled && now >= view.at {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                self.asked = Some((self.current, now));
                self.current += 1;
                self.drawn = 0;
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

    fn outputs(views: &Views) -> Vec<&str> {
        views.views.iter().map(|view| view.output.to_str().unwrap()).collect()
    }

    #[test]
    fn views_are_taken_in_order_of_their_time() {
        let views = Views::parse(
            r#"[{"output":"/a.png","at":5},{"output":"/b.png","at":2,"camera":[0,5,9,0,1,0,70]},
                {"output":"/c.png","at":5,"core_ui":true}]"#,
        )
        .unwrap();
        assert_eq!(outputs(&views), ["/b.png", "/a.png", "/c.png"]);
        assert_eq!(views.first_output(), Path::new("/b.png"));
        assert!(views.views[0].shot.is_some() && views.views[1].shot.is_none());
        assert!(views.views[2].core_ui && !views.views[1].core_ui);
    }

    #[test]
    fn unusable_views_are_refused() {
        let nine = format!("[{}]", vec![r#"{"output":"/a.png","at":1}"#; 9].join(","));
        for bad in [
            "{}",
            "[]",
            nine.as_str(),
            r#"[{"output":"a.png","at":1}]"#,
            r#"[{"output":"/a.png","at":-1}]"#,
            r#"[{"output":"/a.png","at":1,"camera":[1,2,3,1,2,3,70]}]"#,
            r#"[{"output":"/a.png","at":1,"zoom":2}]"#,
        ] {
            assert!(Views::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_last_frames_before_a_view_are_drawn() {
        let mut views = Views::parse(r#"[{"output":"/a.png","at":1}]"#).unwrap();
        assert!(!views.begin_frame(None));
        assert!(!views.begin_frame(Some(0.9)));
        assert!(views.begin_frame(Some(1.0 - 1.0 / 60.0)));
        assert_eq!(views.drawn, 1);
    }

    #[test]
    fn a_view_not_taken_is_named_in_the_report() {
        let mut views = Views::parse(r#"[{"output":"/a.png","at":1},{"output":"/b.png","at":2}]"#).unwrap();
        views.views[0].taken = Some(serde_json::json!({"output": "/a.png", "time": 1.0}));
        let report = views.report();
        assert_eq!(report[0]["time"], 1.0);
        assert_eq!(report[1]["output"], "/b.png");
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
