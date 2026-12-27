//! `--nexa-surround JSON`: the six pictures of a Sky made from the place itself.
//!
//! Metal and glass outdoors mirror the Sky and nothing else, so a place whose Sky has no
//! ground shows them as an even sheet of its colour. This draws what stands around a point
//! of the running place into the Sky's own six pictures: below the horizon the ground,
//! above it only what is farther than `far`; the rest of the Sky stays as it is. What stands
//! on the ground is left out of it, for a Sky is the same from everywhere.
//!
//! The Sky shows texel² times the level of the hour (shader.wgsl `sky_level`), so what is
//! drawn is divided by that level. It can't be brighter than the level itself; how much was
//! is in the report. Packed reflections instead carry covered ground light
//! separately, so the live Sky and Atmosphere continue to light the place.
use crate::nexa_views::{Kept, Views};
use glam::{Mat3, Vec3, Vec4};
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::{is_a, Document};
use roblox_editor_player::game::Game;
use roblox_editor_render::{depth_shot, lighting};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The sides a Sky names, each with its side of the cube the renderer keeps (+X, −X, +Y,
/// −Y, +Z, −Z) and how a texel of the picture lies on it.
const SIDES: [(&str, usize, Turn); 6] = [
    ("Bk", 4, Turn::Mirrored),
    ("Dn", 3, Turn::Down),
    ("Ft", 5, Turn::Mirrored),
    ("Lf", 0, Turn::Mirrored),
    ("Rt", 1, Turn::Mirrored),
    ("Up", 2, Turn::Up),
];

/// The largest side drawn. A larger Sky keeps its size; what is drawn into it is enlarged.
const MOST_DRAWN: u32 = 1024;

/// How finely the way around the horizon is read, and up and down it (degrees).
const AROUND: usize = 1440;
const STEP: f32 = 0.1;

/// Nothing of a place is farther than this (studs), so a view from there on shows its sky alone.
const BEYOND: f32 = 1_000_000.0;

/// How far below the horizon the ground of a direction is looked for (degrees).
const DEEPEST: f32 = 80.0;

#[derive(Clone, Copy)]
enum Turn {
    Mirrored,
    Down,
    Up,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    /// The six files are this path with `-Bk.png` and so on after it.
    output: PathBuf,
    /// Seconds after Play starts.
    at: f32,
    point: [f32; 3],
    /// Keep the live sky. Write world-aligned ground radiance and coverage.
    #[serde(default)]
    reflections: bool,
    /// Above the horizon only what is farther than this (studs) is drawn in; nothing without it.
    far: Option<f32>,
    /// The side of the pictures. Without it the Sky's own, at least 512.
    size: Option<u32>,
    /// How much of the place replaces the Sky's own lower half, 0 to 1.
    #[serde(default = "whole")]
    ground: f32,
    /// How many degrees below the horizon the ground fades into the sky.
    #[serde(default = "whole")]
    seam: f32,
    /// Whether the ground goes on to the horizon where the place ends before it.
    #[serde(default = "yes")]
    reach: bool,
    /// Down to how many degrees below the horizon the ground is softened, most at the
    /// horizon. A Sky is the same from everywhere, so a wall that stands near the point
    /// must not show as a wall where the place ends for somebody who stands elsewhere.
    #[serde(default = "softened")]
    soft: f32,
    /// How many times brighter than before the Sky may light what faces sideways. The
    /// ground is drawn darker where a lamp beside the point would light the whole place.
    lift: Option<f32>,
    /// What is left out, by its path from the root (`Workspace.Car`).
    #[serde(default)]
    without: Vec<String>,
}

fn whole() -> f32 {
    1.0
}

fn softened() -> f32 {
    25.0
}

fn yes() -> bool {
    true
}

pub struct Surround {
    wanted: Wanted,
    report: serde_json::Value,
}

/// The place's Sky as it stands: its cube and the hour's level toward a direction.
struct Shown {
    size: u32,
    cube: [Vec<u8>; 6],
    levels: (Vec3, Vec3),
    half: f32,
    diffuse: f32,
    /// An Atmosphere's haze covers the lower half of whatever the Sky shows.
    hazy: bool,
}

impl Surround {
    pub fn parse(input: &str) -> Result<Self, String> {
        let wanted: Wanted = serde_json::from_str(input).map_err(|e| format!("--nexa-surround: {e}"))?;
        let bad = |what: &str| Err(format!("--nexa-surround: {what}"));
        if !wanted.output.is_absolute() {
            return bad("expected an absolute output path");
        }
        if !(0.0..=600.0).contains(&wanted.at) {
            return bad("expected a time from 0 to 600 seconds");
        }
        if wanted.point.iter().any(|v| !v.is_finite() || v.abs() > 1_000_000.0) {
            return bad("expected a point of the place");
        }
        if wanted.far.is_some_and(|far| !(2.0..=100_000.0).contains(&far)) {
            return bad("expected far from 2 to 100000 studs");
        }
        if wanted.size.is_some_and(|size| !(64..=2048).contains(&size)) {
            return bad("expected a size from 64 to 2048");
        }
        if !(0.0..=1.0).contains(&wanted.ground) || !(0.0..=30.0).contains(&wanted.seam) {
            return bad("expected ground from 0 to 1 and seam from 0 to 30 degrees");
        }
        if !(0.0..=90.0).contains(&wanted.soft) || wanted.lift.is_some_and(|lift| !(1.0..=100.0).contains(&lift)) {
            return bad("expected soft from 0 to 90 degrees and lift from 1 to 100");
        }
        Ok(Self { wanted, report: serde_json::Value::Null })
    }

    /// The side of the window the views are drawn in.
    pub fn side(&self) -> u32 {
        self.wanted.size.unwrap_or(MOST_DRAWN).min(MOST_DRAWN)
    }

    /// Everything around the point, then what is far, and the sky with its haze and nothing before it.
    pub fn views(&self) -> Views {
        let around = [Vec3::Z, Vec3::NEG_Z, Vec3::X, Vec3::NEG_X];
        let mut views: Vec<(Vec3, Option<f32>)> = around.iter().chain([&Vec3::NEG_Y]).map(|d| (*d, None)).collect();
        if self.wanted.far.is_some() {
            views.extend(around.iter().chain([&Vec3::Y]).map(|d| (*d, self.wanted.far)));
        }
        if !self.wanted.reflections {
            views.extend(around.iter().chain([&Vec3::Y]).map(|d| (*d, Some(BEYOND))));
        }
        Views::kept(self.wanted.output.clone(), self.wanted.at, Vec3::from(self.wanted.point), views)
    }

    /// Before each drawn frame: figures and what was named are not part of the surroundings.
    pub fn hide(&self, doc: &mut Document) {
        let mut roots: Vec<Ref> = self.wanted.without.iter().filter_map(|path| find(doc, path)).collect();
        if let Some(workspace) = doc.workspace() {
            for r in below(doc, workspace) {
                let figure = doc.class_of(r).filter(|c| *c == "Humanoid").and_then(|_| Some(doc.dom.get_by_ref(r)?.parent()));
                roots.extend(figure.filter(|f| f.is_some() && *f != workspace));
            }
        }
        for root in roots {
            for part in std::iter::once(root).chain(below(doc, root)) {
                let shown = !matches!(doc.prop(part, "LocalTransparencyModifier"), Some(Variant::Float32(v)) if v == 1.0);
                if shown && doc.class_of(part).is_some_and(|c| is_a(&c, "BasePart")) {
                    doc.set_prop_live(part, rbx_dom_weak::ustr("LocalTransparencyModifier"), Variant::Float32(1.0));
                }
            }
        }
    }

    /// Writes the six pictures of what the views kept.
    pub fn finish(&mut self, game: &Game, kept: &[Kept]) {
        self.report = match self.compose(game, kept) {
            Ok(mut report) => {
                let missing: Vec<&String> = self.wanted.without.iter().filter(|path| find(&game.doc, path).is_none()).collect();
                report["not_found"] = serde_json::json!(missing);
                report["showing"] = serde_json::json!({
                    "sides": lighting::sky_faces(&game.doc),
                    "haze": lighting::haze(&game.doc),
                });
                report
            }
            Err(error) => serde_json::json!({ "error": error }),
        };
    }

    pub fn report(&self) -> serde_json::Value {
        self.report.clone()
    }

    fn compose(&self, game: &Game, kept: &[Kept]) -> Result<serde_json::Value, String> {
        let sky = Shown::of(game).ok_or("the Sky of this place did not load")?;
        let size = self.wanted.size.unwrap_or(sky.size.max(512));
        let views: Vec<Seen> = kept.iter().map(Seen::of).collect::<Result<_, _>>()?;
        let (near, cut): (Vec<&Seen>, Vec<&Seen>) = views.iter().partition(|v| v.kept.near.is_none());
        let (open, far): (Vec<&Seen>, Vec<&Seen>) = cut.into_iter().partition(|v| v.kept.near == Some(BEYOND));
        if near.len() < 5 || (!self.wanted.reflections && open.len() < 5) {
            return Err("not every side was drawn: Play ended too early".into());
        }
        let edge = Edge::of(&near, &open, &sky, self.wanted.reflections);
        let bare = Bare::of(&near);
        let wanted = &self.wanted;
        // Keep coverage through softening. Lighting in this buffer is
        // premultiplied, so a gap contributes neither light nor occlusion.
        let ground = |dir: Vec3, up: f32| {
            let (seen, hit) = look(&near, dir);
            if hit {
                return bare.over(dir, up, seen).extend(1.0);
            }
            if wanted.reach {
                if let Some(fill) = edge.fill(dir, up, wanted.reflections) {
                    return fill;
                }
            }
            if wanted.reflections { Vec4::ZERO } else { seen.extend(1.0) }
        };
        let blurred = (wanted.soft > 0.0).then(|| Soft::of(&ground, wanted.soft));
        let before = lighting::sky_irradiance(&sky.cube, sky.size);
        let mut dim = 1.0;
        if let Some(lift) = wanted.lift {
            // The light of the ground adds to that of the sky, so two small Skies tell the share.
            let small = |dim: f32| {
                let faces: [Vec<u8>; 6] = std::array::from_fn(|f| {
                    let texel = |i: u32| {
                        let dir = direction(f, ((i % 32) as f32 + 0.5) / 32.0, ((i / 32) as f32 + 0.5) / 32.0);
                        let up = dir.y.clamp(-1.0, 1.0).asin().to_degrees();
                        let t = if up < 0.0 {
                            let light = blurred.as_ref().map_or_else(|| ground(dir, up), |b| b.over(dir, up, ground(dir, up))).truncate();
                            let t = sky.light(dir).lerp(light * dim, wanted.ground) / sky.level(dir).max(Vec3::splat(1e-6));
                            t.clamp(Vec3::ZERO, Vec3::ONE).map(|v| v.sqrt() * 255.0)
                        } else {
                            Vec3::from(sky.texel(dir))
                        };
                        [t.x.round() as u8, t.y.round() as u8, t.z.round() as u8, 255]
                    };
                    (0..32 * 32).flat_map(texel).collect()
                });
                let e = lighting::sky_irradiance(&faces, 32);
                (e[0] + e[1] + e[4] + e[5]).element_sum()
            };
            let was = (before[0] + before[1] + before[4] + before[5]).element_sum();
            let (dark, full) = (small(0.0), small(1.0));
            if full > lift * was && full > dark {
                dim = ((lift * was - dark) / (full - dark)).clamp(0.0, 1.0);
            }
        }
        let mut cube: [Vec<u8>; 6] = Default::default();
        let (mut above, mut drawn_above, mut clipped, mut brightest) = (0u32, 0u32, 0u32, 0.0f32);
        // Keep the requested sampling density. Without an explicit export
        // size reduce the covered light in linear space to the actual
        // reflection base, before encoding or transferring any files.
        let stored = if wanted.reflections { wanted.size.unwrap_or(roblox_editor_core::mech::ENV_PREFILTER_SIZE) } else { size };
        for (f, side) in cube.iter_mut().enumerate() {
            if wanted.reflections {
                let samples = image::Rgba32FImage::from_fn(size, size, |x, y| {
                    let dir = direction(f, (x as f32 + 0.5) / size as f32, (y as f32 + 0.5) / size as f32);
                    let up = dir.y.clamp(-1.0, 1.0).asin().to_degrees();
                    let light = if up < 0.0 {
                        let sharp = ground(dir, up);
                        let softened = blurred.as_ref().map_or(sharp, |b| b.over(dir, up, sharp));
                        let w = if wanted.seam > 0.0 { smooth(-up / wanted.seam) } else { 1.0 };
                        (softened.truncate() * dim).extend(softened.w) * (w * wanted.ground)
                    } else {
                        above += 1;
                        let (seen, hit) = look(&far, dir);
                        drawn_above += u32::from(hit);
                        if hit { seen.extend(1.0) } else { Vec4::ZERO }
                    };
                    image::Rgba(light.to_array())
                });
                let samples = if stored == size { samples } else {
                    image::imageops::resize(&samples, stored, stored, image::imageops::FilterType::Triangle)
                };
                side.extend(samples.pixels().flat_map(|p| reflection_texel(Vec4::from_array(p.0))));
                continue;
            }
            side.reserve((size * size * 4) as usize);
            for y in 0..size {
                for x in 0..size {
                    let dir = direction(f, (x as f32 + 0.5) / size as f32, (y as f32 + 0.5) / size as f32);
                    let up = dir.y.clamp(-1.0, 1.0).asin().to_degrees();
                    // What replaces the Sky's own light here. The haze of an Atmosphere is
                    // drawn in everywhere: only a Sky without it can show a ground.
                    let mut light = None;
                    if up < 0.0 {
                        let sharp = ground(dir, up);
                        let ground = blurred.as_ref().map_or(sharp, |b| b.over(dir, up, sharp)).truncate() * dim;
                        let w = if wanted.seam > 0.0 { smooth(-up / wanted.seam) } else { 1.0 };
                        light = Some(sky.light(dir).lerp(edge.horizon(dir).lerp(ground, w), wanted.ground));
                    } else {
                        above += 1;
                        let distant = if far.is_empty() { None } else { Some(look(&far, dir)) };
                        if let Some((seen, hit)) = distant {
                            drawn_above += u32::from(hit);
                            light = (hit || sky.hazy).then_some(seen);
                        } else if sky.hazy {
                            light = Some(look(&open, dir).0);
                        }
                    }
                    let texel = match light {
                        None => sky.texel(dir).map(|v| v.round() as u8),
                        Some(light) => {
                            let t = light / sky.level(dir).max(Vec3::splat(1e-6));
                            if t.max_element() > 1.0 {
                                clipped += 1;
                                brightest = brightest.max(t.max_element());
                            }
                            t.clamp(Vec3::ZERO, Vec3::ONE).to_array().map(|v| (v.sqrt() * 255.0).round() as u8)
                        }
                    };
                    side.extend([texel[0], texel[1], texel[2], 255]);
                }
            }
        }
        let after = if wanted.reflections { before } else { lighting::sky_irradiance(&cube, size) };
        let format = if wanted.reflections { image::ExtendedColorType::Rgba8 } else { image::ExtendedColorType::Rgb8 };
        let mut files = serde_json::Map::new();
        for (name, f, turn) in SIDES {
            let path = with_suffix(&wanted.output, &format!("-{name}.png"));
            let part = with_suffix(&wanted.output, &format!("-{name}.part.png"));
            image::save_buffer(&part, &turned(&cube[f], stored as usize, turn, wanted.reflections), stored, stored, format)
                .map_err(|e| e.to_string())
                .and_then(|()| std::fs::rename(&part, &path).map_err(|e| e.to_string()))?;
            files.insert(name.into(), path.display().to_string().into());
        }
        let sides = |e: &[Vec3; 6]| ((e[0] + e[1] + e[4] + e[5]) / 4.0).to_array();
        Ok(serde_json::json!({
            "files": files,
            "size": stored,
            "reflections": wanted.reflections,
            "own_size": sky.size,
            "drawn_at": views.iter().map(|v| v.width).min(),
            "haze": sky.hazy,
            // The Sky's light on a surface that faces sideways and on one that faces down.
            "sides": { "before": sides(&before), "after": sides(&after) },
            "underneath": { "before": before[3].to_array(), "after": after[3].to_array() },
            "environment_diffuse": sky.diffuse,
            "dimmed": dim,
            "ground": edge.report(),
            "above": f64::from(drawn_above) / f64::from(above),
            "clipped": f64::from(clipped) / f64::from(6 * size * size),
            "brightest": brightest,
        }))
    }
}

impl Shown {
    fn of(game: &Game) -> Option<Self> {
        let (size, cube) = game.shown_sky()?;
        let doc = &game.doc;
        let (hour, diffuse) = lighting::hour_and_diffuse(doc);
        let (top, bottom, _) = lighting::sky_levels(hour, diffuse);
        let atmosphere = lighting::atmosphere(doc);
        Some(Self {
            size,
            cube,
            levels: (top, bottom),
            half: if atmosphere.is_some() { 1350.0 } else { 2700.0 },
            diffuse,
            hazy: atmosphere.is_some_and(|a| a.fog_offset[1] > 0.0),
        })
    }

    /// shader.wgsl `sky_level`.
    fn level(&self, dir: Vec3) -> Vec3 {
        let q = (dir.y * self.half / dir.abs().max_element().max(1e-5) / 1700.0).clamp(0.0, 1.0);
        let l = self.levels.1.lerp(self.levels.0, q);
        l * l
    }

    /// The Sky's own texel, between its neighbours where another size is asked for.
    fn texel(&self, dir: Vec3) -> [f32; 3] {
        let (f, s, t) = side_of(dir);
        between(self.size, s, t, |i| {
            let p = &self.cube[f][i * 4..];
            Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
        })
        .to_array()
    }

    fn light(&self, dir: Vec3) -> Vec3 {
        let t = Vec3::from(self.texel(dir)) / 255.0;
        t * t * self.level(dir)
    }
}

/// One kept view: the light in it and what of it is not sky.
struct Seen<'a> {
    kept: &'a Kept,
    width: u32,
}

impl<'a> Seen<'a> {
    fn of(kept: &'a Kept) -> Result<Self, String> {
        let [width, height] = kept.image.size;
        if width == 0 || height != width {
            return Err("the renderer returned no picture".into());
        }
        Ok(Self { kept, width: width as u32 })
    }

    /// Where a direction falls in the picture (0 to 1 from its top left).
    fn at(&self, dir: Vec3) -> Option<(f32, f32)> {
        let rotation: Mat3 = self.kept.rotation;
        let v = rotation.transpose() * dir;
        if v.z >= -1e-4 {
            return None;
        }
        let (x, y) = (v.x / -v.z, v.y / -v.z);
        (x.abs() <= 1.0001 && y.abs() <= 1.0001).then_some(((x + 1.0) * 0.5, (1.0 - y) * 0.5))
    }

    fn light(&self, (u, v): (f32, f32)) -> Vec3 {
        let e = between(self.width, u, v, |i| {
            let p = self.kept.image.pixels[i];
            Vec3::new(p.r() as f32, p.g() as f32, p.b() as f32) / 255.0
        });
        e * e
    }

    fn hit(&self, at: (f32, f32)) -> bool {
        self.depth(at).is_some()
    }

    /// How far the thing there is along the view (studs).
    fn depth(&self, (u, v): (f32, f32)) -> Option<f32> {
        let (codes, [w, h]) = &self.kept.depth;
        let x = ((u * *w as f32) as u32).min(w - 1);
        let y = ((v * *h as f32) as u32).min(h - 1);
        let i = ((y * w + x) * 2) as usize;
        depth_shot::studs(u16::from_le_bytes([codes[i], codes[i + 1]]))
    }

    /// Where the thing in a direction is, from the point the views were drawn from.
    fn place(&self, dir: Vec3) -> Option<Vec3> {
        let along = -(self.kept.rotation.transpose() * dir).z;
        Some(dir * (self.depth(self.at(dir)?)? / along))
    }
}

/// The light from a direction and whether something other than sky is there.
fn look(views: &[&Seen], dir: Vec3) -> (Vec3, bool) {
    let seen = views.iter().find_map(|v| v.at(dir).map(|at| (v.light(at), v.hit(at))));
    seen.unwrap_or((Vec3::ZERO, false))
}

/// The ground without what stands on it.
///
/// A Sky is the same from everywhere and ends its ground at the horizon, so a wall or a stall
/// in it would be cut off there and stand once more behind the real one. Its ground is the
/// mean of the open ground at the same height of view, nearest around first.
struct Bare {
    /// For each step below the horizon the light all around, and how much of it is open (0 to 1).
    rows: Vec<Vec<(Vec3, f32)>>,
}

impl Bare {
    const AROUND: usize = 720;
    /// Degrees to a step, around and down.
    const STEP: f32 = 360.0 / Self::AROUND as f32;
    /// How many steps to each side the edge of what stands there fades into the open ground.
    const FADE: usize = 5;
    /// How far around open ground is looked for (steps to each side).
    const WIDE: [usize; 5] = [20, 45, 90, 180, Self::AROUND / 2];

    fn of(views: &[&Seen]) -> Self {
        let n = Self::AROUND;
        let eye = place(views, Vec3::NEG_Y).map_or(0.0, |p| -p.y);
        let at = |i: usize, down: f32| {
            let (s, c) = ((i as f32 + 0.5) / n as f32 * std::f32::consts::TAU).sin_cos();
            toward(Vec3::new(c, 0.0, s), -down)
        };
        let open = |i: usize, k: usize| {
            let down = (k as f32 + 0.5) * Self::STEP;
            let here = place(views, at(i, down))?;
            let level = (-here.y - eye).abs() <= (0.15 * here.length()).max(1.5);
            let (over, beside) = (place(views, at(i, down + 0.3))?, place(views, at(i + 1, down))?);
            let up = (over - here).cross(beside - here).normalize_or_zero().y.abs();
            (level && up > 0.7).then(|| look(views, at(i, down)).0)
        };
        let seen: Vec<Vec<Option<Vec3>>> =
            (0..(DEEPEST / Self::STEP) as usize).map(|k| (0..n).map(|i| open(i, k)).collect()).collect();
        // (how much is open near a spot: the least of the steps around it, then their mean)
        let f = Self::FADE;
        let close = |rows: &[Vec<f32>], k: usize, i: usize, take: fn(f32, f32) -> f32, from: f32| {
            let (a, b) = (k.saturating_sub(f), (k + f + 1).min(rows.len()));
            rows[a..b].iter().flat_map(|row| (0..=2 * f).map(move |j| row[(i + n + j - f) % n])).fold(from, take)
        };
        let share: Vec<Vec<f32>> = seen.iter().map(|row| row.iter().map(|v| f32::from(u8::from(v.is_some()))).collect()).collect();
        let least: Vec<Vec<f32>> = (0..share.len()).map(|k| (0..n).map(|i| close(&share, k, i, f32::min, 1.0)).collect()).collect();
        let mut rows: Vec<Vec<(Vec3, f32)>> = Vec::with_capacity(seen.len());
        for (k, row) in seen.iter().enumerate().rev() {
            // sums over any stretch of the way around, from running totals over three turns
            let mut total = vec![(Vec3::ZERO, 0.0f32)];
            for i in 0..3 * n {
                let (light, count) = total[i];
                total.push(row[i % n].map_or((light, count), |v| (light + v, count + 1.0)));
            }
            let mean = |i: usize| {
                let (light, count) = Self::WIDE.iter().fold((Vec3::ZERO, 0.0f32), |(light, count), wide| {
                    let (a, b) = (total[i + n - wide], total[i + n + wide + 1]);
                    let share = (*wide as f32).powi(-3);
                    (light + (b.0 - a.0) * share, count + (b.1 - a.1) * share)
                });
                (total[n].1 > 0.02 * n as f32).then(|| light / count)
            };
            let below = rows.last();
            let next = (0..n)
                .map(|i| {
                    let fill = mean(i).or_else(|| below.map(|row| row[i].0)).unwrap_or_else(|| look(views, Vec3::NEG_Y).0);
                    let (a, b) = (k.saturating_sub(f), (k + f + 1).min(share.len()));
                    (fill, close(&least, k, i, |x, y| x + y, 0.0) / ((b - a) * (2 * f + 1)) as f32)
                })
                .collect();
            rows.push(next);
        }
        rows.reverse();
        Self { rows }
    }

    /// The light there, or the open ground's where something stands.
    fn over(&self, dir: Vec3, up: f32, seen: Vec3) -> Vec3 {
        let n = Self::AROUND;
        let around = (dir.z.atan2(dir.x) / std::f32::consts::TAU).rem_euclid(1.0) * n as f32 - 0.5;
        let k = (-up / Self::STEP - 0.5).max(0.0);
        if k > self.rows.len() as f32 {
            return seen;
        }
        let (i, fx) = ((around.floor() as i32).rem_euclid(n as i32) as usize, around - around.floor());
        let row = |k: usize| {
            let row = &self.rows[k.min(self.rows.len() - 1)];
            let (a, b) = (row[i], row[(i + 1) % n]);
            (a.0.lerp(b.0, fx), a.1 + (b.1 - a.1) * fx)
        };
        let (a, b) = (row(k as usize), row(k as usize + 1));
        a.0.lerp(b.0, k.fract()).lerp(seen, smooth(a.1 + (b.1 - a.1) * k.fract()))
    }
}

/// Where the thing in a direction is, from the point the views were drawn from.
fn place(views: &[&Seen], dir: Vec3) -> Option<Vec3> {
    views.iter().find(|v| v.at(dir).is_some())?.place(dir)
}

/// Where the place ends below the horizon, all around.
struct Edge {
    /// Degrees below the horizon and the light there; None where nothing stands.
    ends: Vec<Option<(f32, Vec3)>>,
    /// The sky's light at the horizon.
    sky: Vec<Vec3>,
}

impl Edge {
    fn of(views: &[&Seen], open: &[&Seen], sky: &Shown, reflections: bool) -> Self {
        let around: Vec<Vec3> = (0..AROUND)
            .map(|i| {
                let (s, c) = (i as f32 / AROUND as f32 * std::f32::consts::TAU).sin_cos();
                Vec3::new(c, 0.0, s)
            })
            .collect();
        let end = |flat: &Vec3| {
            let down = (1..(DEEPEST / STEP) as u32).map(|k| k as f32 * STEP).find(|down| look(views, toward(*flat, -down)).1)?;
            let mut light = Vec3::ZERO;
            let mut count = 0;
            for k in 1..=8 {
                let (seen, hit) = look(views, toward(*flat, -down - k as f32 * 0.25));
                if !reflections || hit {
                    light += seen;
                    count += 1;
                }
            }
            Some((down, if count == 0 { look(views, toward(*flat, -down)).0 } else { light / count as f32 }))
        };
        let horizon = |flat: &Vec3| {
            let low = toward(*flat, 0.5);
            if sky.hazy { look(open, low).0 } else { sky.light(low) }
        };
        Self { ends: around.iter().map(end).collect(), sky: if reflections { Vec::new() } else { around.iter().map(horizon).collect() } }
    }

    fn index(dir: Vec3) -> usize {
        let turn = dir.z.atan2(dir.x) / std::f32::consts::TAU;
        (turn.rem_euclid(1.0) * AROUND as f32).round() as usize % AROUND
    }

    fn horizon(&self, dir: Vec3) -> Vec3 {
        self.sky[Self::index(dir)]
    }

    /// The light between the end of the ground and the horizon: the ground's, turning into
    /// the sky's as distance would do it. None where nothing stands.
    fn fill(&self, dir: Vec3, up: f32, reflections: bool) -> Option<Vec4> {
        let (end, light) = self.ends[Self::index(dir)]?;
        let away = (1.0 + up / end).clamp(0.0, 1.0);
        let fade = away * away * 0.8;
        Some(if reflections { light.extend(1.0) * (1.0 - fade) } else { light.lerp(self.horizon(dir), fade).extend(1.0) })
    }

    fn report(&self) -> serde_json::Value {
        let mut found: Vec<f32> = self.ends.iter().flatten().map(|e| e.0).collect();
        found.sort_by(f32::total_cmp);
        serde_json::json!({
            "all_around": found.len() as f32 / AROUND as f32,
            "ends_below": found.get(found.len() / 2),
            "deepest": found.last(),
        })
    }
}

/// The ground near the horizon, softened around: most at the horizon, less further down.
struct Soft {
    down: f32,
    /// For each degree below the horizon the light all around.
    rows: Vec<Vec<Vec4>>,
}

impl Soft {
    const AROUND: usize = 360;

    fn of(ground: &impl Fn(Vec3, f32) -> Vec4, down: f32) -> Self {
        let n = Self::AROUND;
        let row = |k: usize| {
            let up = -(k as f32 + 0.5);
            let light = |i: usize| {
                let (s, c) = ((i as f32 + 0.5) / n as f32 * std::f32::consts::TAU).sin_cos();
                ground(toward(Vec3::new(c, 0.0, s), up), up)
            };
            let mut lights: Vec<Vec4> = (0..n).map(light).collect();
            // (two passes of a mean over this many degrees to each side)
            let wide = (60.0 * (1.0 + up / down).max(0.0)).round() as usize;
            for _ in 0..2 {
                let mean = |i: usize| (0..=2 * wide).map(|j| lights[(i + n + j - wide) % n]).sum::<Vec4>() / (2 * wide + 1) as f32;
                lights = (0..n).map(mean).collect();
            }
            lights
        };
        Self { down, rows: (0..down.ceil() as usize + 1).map(row).collect() }
    }

    /// The softened ground laid over the sharp one, wholly at the horizon.
    fn over(&self, dir: Vec3, up: f32, sharp: Vec4) -> Vec4 {
        let n = Self::AROUND;
        let around = (dir.z.atan2(dir.x) / std::f32::consts::TAU).rem_euclid(1.0) * n as f32 - 0.5;
        let k = (-up - 0.5).max(0.0);
        let (i, fx) = (around.floor(), around - around.floor());
        let i = (i as i32).rem_euclid(n as i32) as usize;
        let row = |k: usize| {
            let row = &self.rows[k.min(self.rows.len() - 1)];
            row[i].lerp(row[(i + 1) % n], fx)
        };
        let soft = row(k as usize).lerp(row(k as usize + 1), k.fract());
        sharp.lerp(soft, smooth(1.0 + up / self.down))
    }
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// The same way around as `dir`, `up` degrees above the horizon.
fn toward(dir: Vec3, up: f32) -> Vec3 {
    let (s, c) = up.to_radians().sin_cos();
    Vec3::new(dir.x, 0.0, dir.z).normalize_or(Vec3::X) * c + Vec3::Y * s
}

/// Between the four nearest pixels of a square picture, given by their index.
fn between(side: u32, u: f32, v: f32, at: impl Fn(usize) -> Vec3) -> Vec3 {
    let last = side as f32 - 1.0;
    let (x, y) = ((u * side as f32 - 0.5).clamp(0.0, last), (v * side as f32 - 0.5).clamp(0.0, last));
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let i = |dx: u32, dy: u32| at(((y0 as u32 + dy).min(side - 1) * side + (x0 as u32 + dx).min(side - 1)) as usize);
    i(0, 0).lerp(i(1, 0), fx).lerp(i(0, 1).lerp(i(1, 1), fx), fy)
}

/// The direction of a point of the cube's side, as render.rs `cube_face_dir`.
fn direction(f: usize, s: f32, t: f32) -> Vec3 {
    let (a, b) = (2.0 * s - 1.0, 2.0 * t - 1.0);
    match f {
        0 => Vec3::new(1.0, -b, -a),
        1 => Vec3::new(-1.0, -b, a),
        2 => Vec3::new(a, 1.0, b),
        3 => Vec3::new(a, -1.0, -b),
        4 => Vec3::new(a, -b, 1.0),
        _ => Vec3::new(-a, -b, -1.0),
    }
    .normalize()
}

/// The way back from `direction`.
fn side_of(d: Vec3) -> (usize, f32, f32) {
    let a = d.abs();
    let (f, u, v) = if a.x >= a.y && a.x >= a.z {
        if d.x > 0.0 { (0, -d.z / a.x, -d.y / a.x) } else { (1, d.z / a.x, -d.y / a.x) }
    } else if a.y >= a.z {
        if d.y > 0.0 { (2, d.x / a.y, d.z / a.y) } else { (3, d.x / a.y, -d.z / a.y) }
    } else if d.z > 0.0 {
        (4, d.x / a.z, -d.y / a.z)
    } else {
        (5, -d.x / a.z, -d.y / a.z)
    };
    (f, (u + 1.0) * 0.5, (v + 1.0) * 0.5)
}

/// Convert premultiplied linear light to straight RGBA. The scene capture
/// is sqrt(linear) and coverage is independent of the clock and sky level.
fn reflection_texel(light: Vec4) -> [u8; 4] {
    if light.w == 0.0 {
        return [0; 4];
    }
    let [r, g, b] = (light.truncate() / light.w).to_array().map(|l| (l.sqrt() * 255.0).round() as u8);
    [r, g, b, (light.w * 255.0).round() as u8]
}

/// Undo the player cube orientation, carrying coverage for reflection pictures.
fn turned(px: &[u8], s: usize, turn: Turn, coverage: bool) -> Vec<u8> {
    let channels = if coverage { 4 } else { 3 };
    let mut out = Vec::with_capacity(s * s * channels);
    for y in 0..s {
        for x in 0..s {
            // (the cube's own texel for the picture's x and y)
            let m = s - 1 - x;
            let (cx, cy) = match turn {
                Turn::Mirrored => (m, y),
                Turn::Down => (y, x),
                Turn::Up => (s - 1 - y, m),
            };
            out.extend_from_slice(&px[(cy * s + cx) * 4..(cy * s + cx) * 4 + channels]);
        }
    }
    out
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn below(doc: &Document, root: Ref) -> Vec<Ref> {
    let mut found = Vec::new();
    let mut open = vec![root];
    while let Some(instance) = open.pop().and_then(|r| doc.dom.get_by_ref(r)) {
        found.extend(instance.children());
        open.extend(instance.children());
    }
    found
}

/// What a path names. A name may hold dots itself, so every split that fits is tried.
fn find(doc: &Document, path: &str) -> Option<Ref> {
    fn step(doc: &Document, from: Ref, path: &str) -> Option<Ref> {
        doc.dom.get_by_ref(from)?.children().iter().copied().find_map(|child| {
            let rest = path.strip_prefix(doc.dom.get_by_ref(child)?.name.as_str())?;
            if rest.is_empty() { Some(child) } else { step(doc, child, rest.strip_prefix('.')?) }
        })
    }
    step(doc, doc.dom.root_ref(), path.strip_prefix("game.").unwrap_or(path))
}

#[test]
fn reflection_coverage_stays_separate_from_radiance() {
    assert_eq!(reflection_texel(Vec4::ZERO), [0; 4]);
    let sample = reflection_texel(Vec4::new(0.125, 0.5, 0.0, 0.5));
    assert_eq!(sample, [128, 255, 0, 128]);
    let mut pixels = [0u8; 16];
    pixels[..4].copy_from_slice(&sample);
    for (turn, index) in [(Turn::Mirrored, 1), (Turn::Up, 3), (Turn::Down, 0)] {
        let face = turned(&pixels, 2, turn, true);
        assert_eq!(face[index * 4..index * 4 + 4], sample);
        let rgb = turned(&pixels, 2, turn, false);
        assert_eq!(rgb[index * 3..index * 3 + 3], sample[..3]);
    }
}
