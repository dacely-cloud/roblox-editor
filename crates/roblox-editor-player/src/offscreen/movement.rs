//! What moves in a recording, with the camera taken out: a person sees at once
//! that a tree stands dead for half a minute, however well the camera flies
//! past it.
//!
//! About once a second Play stands still for three more pictures that never reach
//! the file: one from the camera of a frame, one of the same moment that shows only
//! the paint of things (`reads.rs`), and one from that same camera a moment later. What differs between them moved by itself, whatever moved it:
//! a part, a bone, an effect or a light. That takes the camera out exactly, so
//! it needs no knowledge of how a game moves its camera.
//!
//! The result is a list of facts for whoever makes the film. Nothing is refused.
use super::closeup::Grid;
use super::jumps::Jumps;
use super::reads::{self, Read};
use super::tones::Tones;
use crate::asset_report::{full_name, short};
use egui::{Pos2, Rect};
use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::{is_a, Document};
use roblox_editor_core::math::Xform;
use roblox_editor_render::camera::Camera;
use roblox_editor_render::depth_shot;
use roblox_editor_render::scene::xform_of;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// Seconds from one pair of pictures to the next, and between the two of a pair.
const EVERY: f64 = 1.0;
const APART: f64 = 0.4;
/// A cell of the grid has this many small pixels along each side.
pub(super) const FINE: usize = 5;
/// How much of its 255 steps a small pixel changes when something moves there.
const CHANGE: f32 = 8.0;
/// Changed small pixels that make a cell one that moves.
const MOVED: usize = 3;
/// Two pictures darker than this show nothing.
const DARK: f32 = 4.0;
/// How far one frame may carry the picture, in heights of it. More is a cut.
const CUT: f32 = 0.25;
/// The smallest share of the picture at which a thing is looked at by itself.
const SHARE: f32 = 0.03;
/// The same for a character.
const FIGURE: f32 = 0.01;
/// The share of its cells that moves when a thing does.
const ALIVE: f32 = 0.15;
/// Seconds a thing has to stand still to be named, and how long it may be out of
/// the picture meanwhile.
const STILL: f64 = 2.0;
const AWAY: f64 = 5.0;
/// Passes that Play stands still for a picture of this module while the world is not drawn.
const HELD: usize = 60;
/// Parts of one thing that are compared, and things that are named.
const PARTS: usize = 400;
const NAMED: usize = 12;
/// Half the height of a head as a share of its figure, where only its bone is known.
const HEAD: f32 = 0.09;
/// The attribute of what its author wants to stand still.
const MEANT: &str = "MeantStill";

/// The findings of a video, for its Play report.
static FOUND: Mutex<Value> = Mutex::new(Value::Null);

pub(crate) fn found() -> Value {
    FOUND.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

type Placed = (Xform, Vec3);

/// A picture made small, without its fourth channel.
type Small = Vec<[f32; 3]>;

/// The first picture of a pair and what stood in it.
struct First {
    t: f64,
    cam: Camera,
    small: Small,
    /// Studs from the camera to the middle of each cell, and none for the sky.
    far: Vec<Option<f32>>,
    /// The thing in each cell, by its place in `things`.
    owner: Vec<Option<usize>>,
    things: Vec<Thing>,
    /// The thing that the picture is about, while its paint has still to be seen.
    subject: Option<Subject>,
}

/// What the picture of a moment is about, for the picture of its paint.
struct Subject {
    own: Vec<bool>,
    /// Which of its small pixels are its head, when it has one that is seen.
    head: Option<Vec<bool>>,
}

struct Thing {
    model: Ref,
    path: String,
    /// The set it is a piece of, when it is no model of its own. What a builder left as loose
    /// pieces, such as the branches of a tree, is seen as one.
    set: Option<Ref>,
    /// The camera is inside it: a sky or a ground all around, which is nobody's subject.
    around: bool,
    /// A floor or a ground, which is nobody's subject.
    floor: bool,
    /// A character, which is the subject before anything else is.
    person: bool,
    meant: bool,
    parts: Vec<(Ref, Placed)>,
}

/// How the parts of a thing got from one picture to the next.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Motion {
    Still,
    /// It is the same thing in the same place, larger or smaller.
    Swells,
    Moves,
}

/// What a pair told of one thing.
struct Seen {
    model: Ref,
    path: String,
    share: f32,
    /// How much of the middle of the picture it has.
    middle: f32,
    person: bool,
    around: bool,
    motion: Motion,
}

/// What a pair told.
struct Sample {
    t: f64,
    until: f64,
    cells: Vec<bool>,
    /// Cells that may stand still, because their author wants it so.
    meant: Vec<bool>,
    /// Cells of characters and right beside them, where a moving arm shows what is behind it.
    people: Vec<bool>,
    /// Near, middle, far: each cell's.
    band: Vec<usize>,
    things: Vec<Seen>,
}

#[derive(Default)]
pub(super) struct Movement {
    /// When the next pair starts.
    next: f64,
    first: Option<First>,
    /// The next pass is a picture of this module.
    due: bool,
    /// Passes that it has been due for without a world to look at.
    held: usize,
    t: f64,
    last: Option<Camera>,
    cuts: Vec<f64>,
    /// Studs to what the camera looks at, as the last pair found it.
    reach: Option<f32>,
    /// Models that the camera stood in: a set is looked at by what is in it.
    opened: HashSet<Ref>,
    grid: [usize; 2],
    samples: Vec<Sample>,
    jumps: Jumps,
    tones: Tones,
    reads: Vec<Read>,
}

impl Movement {
    /// After a frame of the recording, at second `t` of it.
    pub(super) fn frame(&mut self, cam: &Camera, t: f64) {
        self.t = t;
        if self.last.as_ref().is_some_and(|last| jumps(last, cam, self.reach.unwrap_or(30.0))) {
            self.cuts.push(t);
            self.first = None;
            self.next = t;
        }
        self.last = Some(cam.clone());
        self.due = match &self.first {
            Some(first) => t + 1e-6 >= first.t + APART,
            None => t + 1e-6 >= self.next,
        };
    }

    /// A picture as it goes into the file, at second `t` of it.
    pub(super) fn written(&mut self, bytes: &[u8], stride: usize, size: [u32; 2], t: f64) {
        self.jumps.picture(bytes, stride, size, t);
        self.tones.picture(bytes, stride, size, t, self.cuts.last().copied());
    }

    /// Whether Play stands still for a picture of this module.
    pub(super) fn due(&self) -> bool {
        self.due
    }

    /// Whether this pass, which `drew` the world or not, is that picture. One that never comes is
    /// left out, so that it holds no recording.
    pub(super) fn sees(&mut self, drew: bool) -> bool {
        self.held = if drew { 0 } else { self.held + 1 };
        if self.held > HELD {
            self.held = 0;
            self.skip();
        }
        drew
    }

    /// Where that picture is taken from, when it isn't the game's own camera.
    pub(super) fn view(&self) -> Option<Camera> {
        self.first.as_ref().filter(|_| self.due).map(|first| first.cam.clone())
    }

    /// Where the last frame of the recording was taken from.
    pub(super) fn filmed_from(&self) -> Option<Camera> {
        self.last.clone()
    }

    /// The picture that was due could not be read.
    pub(super) fn skip(&mut self) {
        self.due = false;
        self.first = None;
        self.next = self.t + EVERY;
    }

    /// Whether that picture shows only the paint of things.
    pub(super) fn paints(&self) -> bool {
        self.due && self.first.as_ref().is_some_and(|first| first.subject.is_some())
    }

    /// Whether the picture that is due is the first of a pair, which needs what stands in it.
    pub(super) fn starts(&self) -> bool {
        self.first.is_none()
    }

    /// The picture that was due, taken from `cam`: its bytes with the length of a row and whether
    /// blue comes first in them, and for the first of a pair its depth (`depth_shot::read`) and what stands in it.
    pub(super) fn take(&mut self, doc: &Document, cam: &Camera, size: [u32; 2], (bytes, stride, blue_first): (&[u8], usize, bool), set: Option<(Vec<u8>, Grid)>) {
        self.due = false;
        if let Some((first, subject)) = self.first.as_mut().and_then(|first| first.subject.take().map(|subject| (first, subject))) {
            let paint = shrink(bytes, stride, size, self.grid);
            if let Some(read) = self.reads.last_mut() {
                read.colour(&first.small, &paint, &subject.own, subject.head.as_deref(), self.grid, blue_first);
            }
            return;
        }
        let Some(first) = self.first.take() else {
            self.next = self.t + EVERY;
            let Some((codes, grid)) = set else { return };
            self.grid = [grid.cols, grid.rows];
            let far = distances(&codes, size, self.grid);
            let mut hits = seen_hits(&grid.cells, &far, cam, self.grid, size);
            // (somebody in a mist is still whom the picture is about)
            for (hit, behind) in hits.iter_mut().zip(&grid.behind) {
                if let Some(part) = behind.filter(|part| models(doc, *part).any(|model| person(doc, model))) {
                    *hit = Some(part);
                }
            }
            let (owner, things) = self.things(doc, cam, &hits);
            let small = shrink(bytes, stride, size, self.grid);
            let solid = solid(&owner, &things, &grid.through);
            let subject = subject(&solid, &things, self.grid).and_then(|main| {
                let own: Vec<bool> = solid.iter().map(|own| *own == Some(main)).collect();
                self.reads.push(reads::read(&small, &own, self.grid, self.t, &things[main].path, things[main].person)?);
                let head = if things[main].person { head(doc, &things[main], cam, size, self.grid) } else { None };
                Some(Subject { own, head })
            });
            // (its paint is seen at once, before anything moves on)
            self.due = subject.is_some();
            self.first = Some(First { t: self.t, cam: cam.clone(), small, far, owner, things, subject });
            return;
        };
        let small = shrink(bytes, stride, size, self.grid);
        if brightness(&first.small).max(brightness(&small)) < DARK {
            return;
        }
        let cells = moving(&first.small, &small, self.grid);
        self.compare(doc, first, cells);
    }

    /// What stands in the cells: whole models, but what is in a model that the camera is in.
    fn things(&mut self, doc: &Document, cam: &Camera, hits: &[Option<Ref>]) -> (Vec<Option<usize>>, Vec<Thing>) {
        let inside = |parts: &[(Ref, Placed)]| extent(parts).is_some_and(|(low, high)| cam.pos.cmpge(low).all() && cam.pos.cmple(high).all());
        let mut known: HashMap<Ref, usize> = HashMap::new();
        let mut closed: HashSet<Ref> = HashSet::new();
        let mut index: HashMap<Ref, usize> = HashMap::new();
        let mut things: Vec<Thing> = Vec::new();
        let mut owner = Vec::with_capacity(hits.len());
        for hit in hits {
            let Some(part) = *hit else {
                owner.push(None);
                continue;
            };
            if let Some(thing) = known.get(&part) {
                owner.push(Some(*thing));
                continue;
            }
            let model = models(doc, part).find(|m| {
                if !closed.contains(m) && !self.opened.contains(m) {
                    if inside(&placed(doc, &[*m])) { self.opened.insert(*m) } else { closed.insert(*m) };
                }
                closed.contains(m)
            });
            let set = if model.is_none() { set_of(doc, part) } else { None };
            // (pieces of one name, such as the tiles of a sea, are one thing)
            let own = match (model, set) {
                (Some(model), _) => vec![model],
                (None, Some(set)) => namesakes(doc, set, part),
                (None, None) => vec![part],
            };
            let thing = *index.entry(own[0]).or_insert_with(|| {
                let parts = placed(doc, &own);
                let floor = extent(&parts).is_some_and(|(low, high)| {
                    let size = high - low;
                    size.y < 0.1 * size.x.max(size.z) && cam.pos.y > high.y
                });
                things.push(Thing { model: own[0], path: short(&full_name(doc, own[0])), set, around: inside(&parts), floor, person: person(doc, own[0]), meant: meant(doc, own[0]), parts });
                things.len() - 1
            });
            known.insert(part, thing);
            owner.push(Some(thing));
        }
        (owner, things)
    }

    fn compare(&mut self, doc: &Document, first: First, cells: Vec<bool>) {
        let [cols, rows] = self.grid;
        let count = cells.len().max(1) as f32;
        let mut things: Vec<Seen> = Vec::new();
        let mut sets: HashMap<Ref, Vec<Seen>> = HashMap::new();
        let mut subject: Option<(f32, f32)> = None;
        for (index, thing) in first.things.iter().enumerate() {
            let own: Vec<usize> = (0..cells.len()).filter(|at| first.owner[*at] == Some(index)).collect();
            if own.is_empty() {
                continue;
            }
            let share = own.len() as f32 / count;
            let middle: f32 = own.iter().map(|at| centred(*at, cols, rows)).sum::<f32>() / count;
            if share >= SHARE && !thing.floor && !thing.around && subject.is_none_or(|(most, _)| middle > most) {
                let mut far: Vec<f32> = own.iter().filter_map(|at| first.far[*at]).collect();
                far.sort_by(f32::total_cmp);
                if let Some(half) = far.get(far.len() / 2) {
                    subject = Some((middle, *half));
                }
            }
            if thing.floor || thing.meant {
                continue;
            }
            let alive = own.iter().filter(|at| cells[**at]).count() as f32 >= ALIVE * own.len() as f32;
            let motion = match alive.then(|| motion(doc, &thing.parts)) {
                None => Motion::Still,
                Some(Motion::Swells) => Motion::Swells,
                // (what changes on parts that stand is an effect, a light or a bone)
                Some(_) => Motion::Moves,
            };
            let seen = Seen { model: thing.model, path: thing.path.clone(), share, middle, person: thing.person, around: thing.around, motion };
            match thing.set.filter(|_| motion != Motion::Moves && !thing.around) {
                Some(set) => sets.entry(set).or_default().push(seen),
                None => things.push(seen),
            }
        }
        things.extend(sets.into_iter().map(|(set, pieces)| as_one(set, pieces)));
        things.retain(|seen| seen.share >= SHARE);
        let mut all: Vec<f32> = first.far.iter().flatten().copied().collect();
        all.sort_by(f32::total_cmp);
        let reach = subject.map(|(_, far)| far).or_else(|| all.get(all.len() / 2).copied());
        self.reach = reach.or(self.reach);
        let band = |far: &Option<f32>| match (far, reach) {
            (Some(far), Some(reach)) if *far < 0.6 * reach => 0,
            (Some(far), Some(reach)) if *far <= 2.0 * reach => 1,
            _ => 2,
        };
        self.samples.push(Sample {
            t: first.t,
            until: self.t,
            cells,
            meant: first.owner.iter().map(|own| own.is_some_and(|i| first.things[i].meant)).collect(),
            people: beside(&first.owner.iter().map(|own| own.is_some_and(|i| first.things[i].person)).collect::<Vec<_>>(), cols),
            band: first.far.iter().map(band).collect(),
            things,
        });
    }

    /// The findings, once the recording is over. Its second `lead` is their second 0.
    pub(super) fn report(&self, lead: f64) -> Value {
        let round = |t: f64| round((t - lead).max(0.0));
        json!({
            "samples": self.samples.len(),
            "every": EVERY,
            "cuts": self.cuts.iter().map(|t| round(*t)).collect::<Vec<_>>(),
            "shots": self.shots(&round),
            "still": self.still(&round),
            "tones": self.tones.report(&self.cuts, lead),
            "reads": reads::report(&self.reads, &self.cuts, lead, self.t),
            "jumps": self.jumps.report(&self.cuts, lead),
        })
    }

    pub(super) fn publish(&self) {
        *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = self.report(0.0);
    }

    fn shots(&self, round: &dyn Fn(f64) -> f64) -> Vec<Value> {
        let mut shots: Vec<(f64, Vec<&Sample>)> = Vec::new();
        for sample in &self.samples {
            let from = self.cuts.iter().rev().copied().find(|cut| *cut <= sample.t + 1e-6).unwrap_or(0.0);
            match shots.last_mut().filter(|(start, _)| *start == from) {
                Some((_, own)) => own.push(sample),
                None => shots.push((from, vec![sample])),
            }
        }
        let [cols, rows] = self.grid;
        shots
            .into_iter()
            .map(|(from, own)| {
                let to = self.cuts.iter().copied().find(|cut| *cut > from).unwrap_or(self.t);
                let mean = |of: &dyn Fn(&Sample, usize) -> bool, among: &dyn Fn(&Sample, usize) -> bool| -> Option<f32> {
                    let (mut some, mut all) = (0, 0);
                    for sample in &own {
                        for at in (0..sample.cells.len()).filter(|at| among(sample, *at)) {
                            all += 1;
                            some += usize::from(of(sample, at));
                        }
                    }
                    (all > 0).then(|| some as f32 / all as f32)
                };
                let moves = |s: &Sample, at: usize| s.cells[at];
                let band = |band: usize| {
                    let inside = |s: &Sample, at: usize| s.band[at] == band;
                    json!({
                        "share": mean(&inside, &|_, _| true).map(share),
                        "moving": mean(&moves, &inside).map(share),
                    })
                };
                let dead: Vec<bool> = (0..cols * rows).map(|at| own.iter().all(|s| !s.cells[at] && !s.meant[at])).collect();
                let stands = dead.iter().filter(|dead| **dead).count() as f32 / dead.len().max(1) as f32;
                json!({
                    "from": round(from),
                    "to": round(to),
                    "samples": own.len(),
                    "moving": mean(&moves, &|_, _| true).map(share),
                    "near": band(0),
                    "middle": band(1),
                    "far": band(2),
                    // The place without the characters in it.
                    "set": { "share": mean(&|s, at| !s.people[at], &|_, _| true).map(share), "moving": mean(&moves, &|s, at| !s.people[at]).map(share) },
                    // What moved in none of the pairs, and the largest rectangle of it.
                    "dead": { "share": share(stands), "box": largest(&dead, cols).map(|b| {
                        let [x0, y0, x1, y1] = b.map(|v| v as f32);
                        [x0 / cols as f32, y0 / rows as f32, x1 / cols as f32, y1 / rows as f32].map(share)
                    }) },
                })
            })
            .collect()
    }

    /// Things that stood still for a while, across cuts.
    fn still(&self, round: &dyn Fn(f64) -> f64) -> Vec<Value> {
        struct Span {
            path: String,
            around: bool,
            from: f64,
            to: f64,
            share: f32,
            swells: usize,
            main: usize,
            pairs: usize,
        }
        let mut open: HashMap<Ref, Span> = HashMap::new();
        let mut done: Vec<Span> = Vec::new();
        for sample in &self.samples {
            let main = sample.things.iter().filter(|thing| !thing.around).max_by(|a, b| (a.person && a.share >= SHARE).cmp(&(b.person && b.share >= SHARE)).then(a.middle.total_cmp(&b.middle))).map(|thing| thing.model);
            for thing in &sample.things {
                let over = thing.motion == Motion::Moves || open.get(&thing.model).is_some_and(|span| sample.t - span.to > AWAY);
                if over {
                    done.extend(open.remove(&thing.model));
                }
                if thing.motion == Motion::Moves {
                    continue;
                }
                let span = open
                    .entry(thing.model)
                    .or_insert_with(|| Span { path: String::new(), around: thing.around, from: sample.t, to: sample.until, share: 0.0, swells: 0, main: 0, pairs: 0 });
                span.to = sample.until;
                if thing.share > span.share {
                    (span.path, span.share) = (thing.path.clone(), thing.share);
                }
                span.swells += usize::from(thing.motion == Motion::Swells);
                span.main += usize::from(main == Some(thing.model));
                span.pairs += 1;
            }
        }
        done.extend(open.into_values());
        done.retain(|span| span.to - span.from + 1e-6 >= STILL);
        let weight = |span: &Span| (span.main * 2 >= span.pairs, f64::from(span.share) * (span.to - span.from));
        done.sort_by(|p, q| {
            let ((a_main, a), (b_main, b)) = (weight(p), weight(q));
            b_main.cmp(&a_main).then(b.total_cmp(&a)).then(p.path.cmp(&q.path))
        });
        done.truncate(NAMED);
        done.into_iter()
            .map(|span| {
                json!({
                    "thing": span.path,
                    "from": round(span.from),
                    "to": round(span.to),
                    "share": share(span.share),
                    // The camera was inside it, as in a sky.
                    "around": span.around,
                    // It had the middle of the picture in most of the pairs.
                    "main": span.main * 2 >= span.pairs,
                    // It only got larger or smaller.
                    "swells": span.swells * 2 >= span.pairs,
                })
            })
            .collect()
    }
}

/// Who has which cell, without the mists and panes that one looks through: no picture is about those.
fn solid(owner: &[Option<usize>], things: &[Thing], through: &[bool]) -> Vec<Option<usize>> {
    owner.iter().zip(through).map(|(own, through)| own.filter(|own| !through || things[*own].person)).collect()
}

/// The thing that a picture is about: a character before anything else, and then what has most of its middle.
fn subject(owner: &[Option<usize>], things: &[Thing], [cols, rows]: [usize; 2]) -> Option<usize> {
    let mut held = vec![(0usize, 0.0f32); things.len()];
    for (at, thing) in owner.iter().enumerate().filter_map(|(at, own)| Some((at, (*own)?))) {
        held[thing].0 += 1;
        held[thing].1 += centred(at, cols, rows);
    }
    // A character is looked for also where it is small.
    let least = |thing: usize| if things[thing].person { FIGURE } else { SHARE };
    (0..things.len())
        .filter(|thing| !things[*thing].around && !things[*thing].floor && held[*thing].0 as f32 >= least(*thing) * owner.len() as f32)
        .max_by(|a, b| things[*a].person.cmp(&things[*b].person).then(held[*a].1.total_cmp(&held[*b].1)))
}

fn round(t: f64) -> f64 {
    (t * 100.0).round() / 100.0
}

fn share(v: f32) -> f64 {
    (f64::from(v) * 100.0).round() / 100.0
}

/// Whether the picture of `b` can't be the next frame after `a`: two points at the
/// distance looked at land too far from where they were.
fn jumps(a: &Camera, b: &Camera, reach: f32) -> bool {
    let picture = Rect::from_min_size(Pos2::ZERO, egui::vec2(1.0, 1.0));
    let ahead = a.pos + a.forward() * reach;
    let beside = ahead + a.right() * reach * 0.5 * (a.fov_deg.to_radians() * 0.5).tan();
    [ahead, beside].into_iter().any(|at| match (a.project(picture, at), b.project(picture, at)) {
        (Some(p), Some(q)) => p.distance(q) > CUT,
        _ => true,
    })
}

/// The studs from the camera to the middle of each cell, from the codes of `depth_shot`.
fn distances(codes: &[u8], [w, h]: [u32; 2], [cols, rows]: [usize; 2]) -> Vec<Option<f32>> {
    let (w, h) = (w as usize, h as usize);
    (0..cols * rows)
        .map(|at| {
            let (x, y) = ((2 * (at % cols) + 1) * w / (2 * cols), (2 * (at / cols) + 1) * h / (2 * rows));
            let code = codes.get((y * w + x) * 2..)?.first_chunk::<2>()?;
            depth_shot::studs(u16::from_le_bytes(*code))
        })
        .collect()
}

/// How much longer the ray through the middle of a cell is than what the drawn depth counts, which runs along the view.
fn slant(cam: &Camera, [cols, rows]: [usize; 2], [w, h]: [u32; 2], at: usize) -> f32 {
    let up = (cam.fov_deg.to_radians() * 0.5).tan();
    let across = up * w as f32 / h.max(1) as f32;
    let x = (((at % cols) as f32 + 0.5) / cols as f32 * 2.0 - 1.0) * across;
    let y = (((at / cols) as f32 + 0.5) / rows as f32 * 2.0 - 1.0) * up;
    (1.0 + x * x + y * y).sqrt()
}

/// `distances` along the ray through each cell.
pub(super) fn along_rays(codes: &[u8], cam: &Camera, size: [u32; 2], grid: [usize; 2]) -> Vec<Option<f32>> {
    distances(codes, size, grid).into_iter().enumerate().map(|(at, far)| far.map(|far| far * slant(cam, grid, size, at))).collect()
}

/// The parts of the grid that really are the nearest thing drawn there. Terrain is no part.
fn seen_hits(hits: &[Option<(Ref, f32)>], far: &[Option<f32>], cam: &Camera, [cols, rows]: [usize; 2], [w, h]: [u32; 2]) -> Vec<Option<Ref>> {
    hits.iter()
        .zip(far)
        .enumerate()
        .map(|(at, (hit, far))| {
            let (part, along) = (*hit)?;
            let deep = along / slant(cam, [cols, rows], [w, h], at);
            // Glass and other see-through parts have no depth of their own.
            far.is_none_or(|far| deep < far * 1.1 + 1.0).then_some(part)
        })
        .collect()
}

/// The mean colour of small squares, `FINE` along each side of a cell.
fn shrink(bytes: &[u8], stride: usize, [w, h]: [u32; 2], [cols, rows]: [usize; 2]) -> Small {
    let (w, h) = (w as usize, h as usize);
    let (across, down) = (cols * FINE, rows * FINE);
    let column: Vec<usize> = (0..w).map(|x| x * across / w).collect();
    let mut sums = vec![[0u32; 4]; across * down];
    for y in 0..h {
        let line = &bytes[y * stride..][..w * 4];
        let sums = &mut sums[y * down / h * across..][..across];
        for (pixel, x) in line.chunks_exact(4).zip(&column) {
            let sum = &mut sums[*x];
            for channel in 0..3 {
                sum[channel] += u32::from(pixel[channel]);
            }
            sum[3] += 1;
        }
    }
    sums.into_iter().map(|[a, b, c, n]| [a, b, c].map(|v| v as f32 / n.max(1) as f32)).collect()
}

fn light(pixel: &[f32; 3]) -> f32 {
    pixel.iter().sum::<f32>() / 3.0
}

fn brightness(small: &Small) -> f32 {
    small.iter().map(light).sum::<f32>() / small.len().max(1) as f32
}

/// The cells in which something moved. The brightness of the whole picture is taken out
/// first: a fade is no movement.
fn moving(a: &Small, b: &Small, [cols, rows]: [usize; 2]) -> Vec<bool> {
    let (gain, lift) = exposure(a, b);
    let mut counts = vec![0usize; cols * rows];
    for (at, (a, b)) in a.iter().zip(b).enumerate() {
        let (x, y) = (at % (cols * FINE) / FINE, at / (cols * FINE) / FINE);
        let differs = a.iter().zip(b).any(|(a, b)| (b - (a * gain + lift).clamp(0.0, 255.0)).abs() > CHANGE);
        counts[y * cols + x] += usize::from(differs);
    }
    counts.into_iter().map(|n| n >= MOVED).collect()
}

/// The gain and lift of brightness that most of the picture went through.
fn exposure(a: &Small, b: &Small) -> (f32, f32) {
    let pairs: Vec<(f32, f32)> = a.iter().map(light).zip(b.iter().map(light)).collect();
    let mut kept = pairs.clone();
    let (mut gain, mut lift) = (1.0, 0.0);
    for _ in 0..4 {
        let n = kept.len().max(1) as f32;
        let (ma, mb) = (kept.iter().map(|p| p.0).sum::<f32>() / n, kept.iter().map(|p| p.1).sum::<f32>() / n);
        let spread: f32 = kept.iter().map(|p| (p.0 - ma).powi(2)).sum();
        let both: f32 = kept.iter().map(|p| (p.0 - ma) * (p.1 - mb)).sum();
        gain = if spread / n < 4.0 { 1.0 } else { (both / spread).clamp(0.0, 4.0) };
        lift = mb - ma * gain;
        let off = |p: &(f32, f32)| (p.1 - (p.0 * gain + lift)).abs();
        let mut sizes: Vec<f32> = pairs.iter().map(off).collect();
        sizes.sort_by(f32::total_cmp);
        let limit = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0) * 1.5 + 0.25;
        kept = pairs.iter().copied().filter(|p| off(p) <= limit).collect();
    }
    (gain, lift)
}

/// How much the middle of the picture a cell is: 1 there, 0 at the corners.
fn centred(at: usize, cols: usize, rows: usize) -> f32 {
    let x = ((at % cols) as f32 + 0.5) / cols as f32 * 2.0 - 1.0;
    let y = ((at / cols) as f32 + 0.5) / rows as f32 * 2.0 - 1.0;
    (1.0 - x * x) * (1.0 - y * y)
}

/// The largest rectangle of cells that are set, as its left, top, right and bottom edge.
fn largest(cells: &[bool], cols: usize) -> Option<[usize; 4]> {
    let mut best: Option<(usize, [usize; 4])> = None;
    let mut heights = vec![0usize; cols];
    for (y, row) in cells.chunks_exact(cols).enumerate() {
        for (height, set) in heights.iter_mut().zip(row) {
            *height = if *set { *height + 1 } else { 0 };
        }
        for left in 0..cols {
            let mut height = usize::MAX;
            for right in left..cols {
                height = height.min(heights[right]);
                let area = height * (right + 1 - left);
                if area > best.map_or(0, |(area, _)| area) {
                    best = Some((area, [left, y + 1 - height, right + 1, y + 1]));
                }
            }
        }
    }
    best.map(|(_, edges)| edges)
}

/// The Models a part is in, from the outermost. The Workspace is none of them.
fn models(doc: &Document, part: Ref) -> impl Iterator<Item = Ref> {
    let mut found = Vec::new();
    let mut at = doc.dom.get_by_ref(part).map(|i| i.parent());
    while let Some(i) = at.and_then(|r| doc.dom.get_by_ref(r)) {
        if is_a(&i.class, "Model") && !is_a(&i.class, "WorldRoot") {
            found.push(i.referent());
        }
        at = Some(i.parent());
    }
    found.into_iter().rev()
}

/// The model or folder that a loose part lies in. The Workspace is none.
fn set_of(doc: &Document, part: Ref) -> Option<Ref> {
    let set = doc.dom.get_by_ref(part)?.parent();
    let class = doc.class_of(set)?;
    ((is_a(&class, "Model") && !is_a(&class, "WorldRoot")) || class == "Folder").then_some(set)
}

/// The parts of a set that have the name of this one, in the set's order.
fn namesakes(doc: &Document, set: Ref, part: Ref) -> Vec<Ref> {
    let Some((set, one)) = doc.dom.get_by_ref(set).zip(doc.dom.get_by_ref(part)) else { return vec![part] };
    let same = |r: &Ref| doc.dom.get_by_ref(*r).is_some_and(|i| i.name == one.name && is_a(&i.class, "BasePart"));
    set.children().iter().copied().filter(same).collect()
}

/// The still pieces of one set as one thing, named after the largest.
fn as_one(set: Ref, mut pieces: Vec<Seen>) -> Seen {
    pieces.sort_by(|a, b| b.share.total_cmp(&a.share).then(a.path.cmp(&b.path)));
    let mut path = pieces[0].path.clone();
    let others: Vec<&str> = pieces[1..].iter().take(2).filter_map(|piece| piece.path.rsplit('.').next()).collect();
    for name in &others {
        path = format!("{path}, {name}");
    }
    if pieces.len() > 1 + others.len() {
        path = format!("{path} and {} more beside it", pieces.len() - 1 - others.len());
    }
    let still = pieces.iter().any(|piece| piece.motion == Motion::Still);
    Seen {
        model: set,
        path,
        share: pieces.iter().map(|piece| piece.share).sum(),
        middle: pieces.iter().map(|piece| piece.middle).sum(),
        person: false,
        around: false,
        motion: if still { Motion::Still } else { Motion::Swells },
    }
}

/// Whether the author of a thing, or of what it is in, wants it to stand still.
fn meant(doc: &Document, of: Ref) -> bool {
    let mut at = doc.dom.get_by_ref(of);
    while let Some(i) = at {
        if let Some(Variant::Attributes(a)) = doc.prop(i.referent(), "Attributes") {
            if a.get(MEANT).is_some_and(|v| !matches!(v, Variant::Bool(false))) {
                return true;
            }
        }
        at = doc.dom.get_by_ref(i.parent());
    }
    false
}

fn size_of(doc: &Document, part: Ref) -> Option<Vec3> {
    match doc.prop(part, "Size")? {
        Variant::Vector3(v) => Some(Vec3::new(v.x, v.y, v.z)),
        _ => None,
    }
}

fn person(doc: &Document, model: Ref) -> bool {
    doc.dom.get_by_ref(model).is_some_and(|i| i.children().iter().any(|&child| doc.class_of(child).is_some_and(|class| class == "Humanoid" || class == "AnimationController")))
}

/// The small pixels in which the head of a character is, whether it is a part or a bone.
fn head(doc: &Document, of: &Thing, cam: &Camera, [w, h]: [u32; 2], [cols, rows]: [usize; 2]) -> Option<Vec<bool>> {
    let named = doc.dom.descendants_of(of.model).filter(|i| i.name.eq_ignore_ascii_case("head"));
    let (at, wide) = named.filter_map(|i| {
        if is_a(&i.class, "BasePart") {
            return Some((xform_of(doc, i.referent())?.pos, size_of(doc, i.referent())?.y * 0.6));
        }
        if i.class != "Bone" {
            return None;
        }
        // (a bone sits where the head begins)
        let (low, high) = extent(&of.parts)?;
        let wide = (high.y - low.y) * HEAD;
        Some((roblox_editor_render::skin::bone_world(doc, i.referent()).pos + Vec3::Y * wide * 0.7, wide))
    }).next()?;
    let picture = Rect::from_min_size(Pos2::ZERO, egui::vec2((cols * FINE) as f32, (rows * FINE) as f32));
    let middle = cam.project(Rect::from_min_size(Pos2::ZERO, egui::vec2(w as f32, h as f32)), at)?;
    let middle = Pos2::new(middle.x / w as f32 * picture.width(), middle.y / h as f32 * picture.height());
    let wide = wide / cam.world_per_px(picture, at);
    let across = cols * FINE;
    Some((0..across * rows * FINE).map(|k| Pos2::new((k % across) as f32 + 0.5, (k / across) as f32 + 0.5).distance(middle) <= wide).collect())
}

/// The cells marked and those within two of them.
fn beside(marked: &[bool], cols: usize) -> Vec<bool> {
    let near = |a: usize, b: usize| (a % cols).abs_diff(b % cols) <= 2 && (a / cols).abs_diff(b / cols) <= 2;
    let on: Vec<usize> = (0..marked.len()).filter(|at| marked[*at]).collect();
    (0..marked.len()).map(|at| on.iter().any(|mark| near(*mark, at))).collect()
}

/// Where the parts of a thing are, itself or below it: all, or evenly picked ones.
fn placed(doc: &Document, of: &[Ref]) -> Vec<(Ref, Placed)> {
    let all: Vec<Ref> = of
        .iter()
        .flat_map(|r| doc.dom.descendants_of(*r).map(|i| i.referent()))
        .filter(|r| doc.class_of(*r).is_some_and(|class| is_a(&class, "BasePart")))
        .collect();
    all.iter()
        .step_by(all.len().div_ceil(PARTS).max(1))
        .filter_map(|r| Some((*r, (xform_of(doc, *r)?, size_of(doc, *r)?))))
        .collect()
}

/// The box around the parts, along the world's axes.
fn extent(parts: &[(Ref, Placed)]) -> Option<(Vec3, Vec3)> {
    parts
        .iter()
        .map(|(_, (xf, size))| {
            let half = (xf.rot.x_axis * size.x).abs() + (xf.rot.y_axis * size.y).abs() + (xf.rot.z_axis * size.z).abs();
            (xf.pos - half * 0.5, xf.pos + half * 0.5)
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

fn motion(doc: &Document, parts: &[(Ref, Placed)]) -> Motion {
    let mut pairs = Vec::with_capacity(parts.len());
    for (part, before) in parts {
        match xform_of(doc, *part).zip(size_of(doc, *part)) {
            Some(after) => pairs.push((*before, after)),
            None => return Motion::Moves,
        }
    }
    moved(&pairs)
}

/// How things got from one place to another, each with its size.
fn moved(pairs: &[(Placed, Placed)]) -> Motion {
    let n = pairs.len().max(1) as f32;
    let (a, b) = pairs.iter().fold((Vec3::ZERO, Vec3::ZERO), |(a, b), (p, q)| (a + p.0.pos / n, b + q.0.pos / n));
    let grown = pairs.iter().map(|(p, q)| q.1.length() / p.1.length().max(1e-4)).sum::<f32>() / n;
    let (mut stands, mut swells) = (true, true);
    for ((from, small), (to, large)) in pairs {
        let slack = 0.01 + 0.002 * small.max_element();
        let turned = [(from.rot.x_axis, to.rot.x_axis), (from.rot.y_axis, to.rot.y_axis)];
        let turned = turned.iter().any(|(p, q)| p.distance(*q) > 0.003);
        stands &= !turned && from.pos.distance(to.pos) <= slack && small.distance(*large) <= slack;
        swells &= !turned
            && a.distance(b) <= slack
            && (*small * grown).distance(*large) <= slack
            && ((from.pos - a) * grown).distance(to.pos - b) <= slack;
    }
    match (stands, swells) {
        (true, _) => Motion::Still,
        (_, true) => Motion::Swells,
        _ => Motion::Moves,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat3;

    const GRID: [usize; 2] = [32, 18];
    const SIZE: [u32; 2] = [160, 90];

    /// A picture of noise that never repeats within itself, and a white square in it.
    fn picture(square: Option<[usize; 2]>, gain: f32) -> Vec<u8> {
        let mut out = Vec::new();
        for y in 0..90usize {
            for x in 0..160usize {
                let inside = square.is_some_and(|[left, top]| (left..left + 20).contains(&x) && (top..top + 20).contains(&y));
                let grey = if inside { 250 } else { 40 + (x * 37 + y * 61) % 120 };
                let grey = (grey as f32 * gain) as u8;
                out.extend([grey, grey, grey, 255]);
            }
        }
        out
    }

    fn small(bytes: &[u8]) -> Small {
        shrink(bytes, 160 * 4, SIZE, GRID)
    }

    #[test]
    fn a_mist_before_a_scene_is_not_what_a_picture_is_about() {
        let thing = |path: &str, person| Thing { model: Ref::new(), path: path.into(), set: None, around: false, floor: false, person, meant: false, parts: Vec::new() };
        let things = [thing("Mist", false), thing("Rock", false), thing("Ghost", true)];
        // The mist has all of the picture but the four cells of the rock before it.
        let owner: Vec<Option<usize>> = (0..16).map(|at| Some(usize::from([5, 6, 9, 10].contains(&at)))).collect();
        let through: Vec<bool> = owner.iter().map(|own| *own == Some(0)).collect();
        assert_eq!(subject(&owner, &things, [4, 4]), Some(0));
        assert_eq!(subject(&solid(&owner, &things, &through), &things, [4, 4]), Some(1));
        // Somebody who can be looked through is still somebody.
        let ghost = vec![Some(2); 16];
        assert_eq!(solid(&ghost, &things, &[true; 16]), ghost);
    }

    #[test]
    fn a_fade_is_no_movement_and_a_thing_that_moves_during_one_is() {
        let before = small(&picture(Some([20, 30]), 1.0));
        assert!(!moving(&before, &before, GRID).contains(&true));
        assert!(!moving(&before, &small(&picture(Some([20, 30]), 0.6)), GRID).contains(&true));
        let cells = moving(&before, &small(&picture(Some([60, 30]), 0.6)), GRID);
        // The square leaves four by four cells and covers four by four others.
        assert_eq!(cells.iter().filter(|c| **c).count(), 32);
        assert!(cells[6 * 32 + 4] && cells[6 * 32 + 12] && !cells[0]);
    }

    fn at(x: f32, y: f32, size: f32) -> Placed {
        (Xform { pos: Vec3::new(x, y, 0.0), rot: Mat3::IDENTITY }, Vec3::splat(size))
    }

    #[test]
    fn what_only_swells_stands_still_and_what_grows_away_from_its_foot_does_not() {
        let ball = |scale: f32| [at(-scale, 5.0, 2.0 * scale), at(scale, 5.0, 2.0 * scale)];
        let pairs = |a: [Placed; 2], b: [Placed; 2]| a.into_iter().zip(b).collect::<Vec<_>>();
        assert_eq!(moved(&pairs(ball(1.0), ball(1.0))), Motion::Still);
        assert_eq!(moved(&pairs(ball(1.0), ball(1.2))), Motion::Swells);
        assert_eq!(moved(&pairs(ball(1.0), [at(-1.0, 6.0, 2.0), at(1.0, 6.0, 2.0)])), Motion::Moves);
        assert_eq!(moved(&pairs(ball(1.0), [at(-1.0, 5.0, 2.0), at(1.4, 5.0, 2.0)])), Motion::Moves);
        let turned = (Xform { rot: Mat3::from_rotation_y(0.05), ..at(0.0, 5.0, 2.0).0 }, Vec3::splat(2.0));
        assert_eq!(moved(&[(at(0.0, 5.0, 2.0), turned)]), Motion::Moves);
        // A trunk that gets taller on its foot.
        let trunk = |height: f32| (Xform { pos: Vec3::Y * height * 0.5, rot: Mat3::IDENTITY }, Vec3::new(1.0, height, 1.0));
        assert_eq!(moved(&[(trunk(4.0), trunk(5.0))]), Motion::Moves);
    }

    #[test]
    fn a_quick_pan_is_no_cut_and_another_place_is() {
        let from = |x: f32, yaw: f32| {
            let mut cam = crate::game::Game::new(None).cam;
            cam.pos = Vec3::new(x, 5.0, 40.0);
            cam.focus = cam.pos - Vec3::Z * 40.0;
            cam.set_rotation(Mat3::from_rotation_y(yaw));
            cam.fov_deg = 60.0;
            cam
        };
        let cam = from(0.0, 0.0);
        assert!(!jumps(&cam, &from(1.0, 0.0), 40.0));
        assert!(!jumps(&cam, &from(0.0, 0.1), 40.0));
        assert!(jumps(&cam, &from(30.0, 0.0), 40.0));
        assert!(jumps(&cam, &from(0.0, 3.0), 40.0));
    }

    #[test]
    fn the_largest_dead_part_of_a_picture_is_a_rectangle() {
        #[rustfmt::skip]
        let cells = [
            true,  false, true, true,
            false, false, true, true,
            true,  true,  true, true,
        ];
        assert_eq!(largest(&cells, 4), Some([2, 0, 4, 3]));
        assert_eq!(largest(&[false; 12], 4), None);
    }

    /// A tree and a lamp before the camera, filmed for ten seconds. `lamp` is where the
    /// lamp's square is in the picture at each second.
    fn filmed(tree: &str, lamp: impl Fn(f64) -> [usize; 2]) -> Value {
        let place = format!(
            r#"<roblox version="4"><Item class="Workspace" referent="W"><Properties><string name="Name">Workspace</string></Properties>
            <Item class="Model" referent="T"><Properties><string name="Name">Tree</string>{tree}</Properties>
            <Item class="Part" referent="P"><Properties><string name="Name">Trunk</string><Vector3 name="size"><X>8</X><Y>20</Y><Z>4</Z></Vector3></Properties></Item></Item>
            <Item class="Part" referent="L"><Properties><string name="Name">Lamp</string><Vector3 name="size"><X>4</X><Y>4</Y><Z>4</Z></Vector3></Properties></Item>
            </Item></roblox>"#
        );
        let doc = Document::from_place_bytes(place.as_bytes(), "still.rbxlx".into()).unwrap();
        let find = |name: &str| doc.dom.descendants().find(|i| i.name == name).unwrap().referent();
        let (trunk, lamp_part) = (find("Trunk"), find("Lamp"));
        let mut cam = crate::game::Game::new(None).cam;
        cam.pos = Vec3::new(0.0, 0.0, 40.0);
        cam.set_rotation(Mat3::IDENTITY);
        let codes: Vec<u8> = (0..160 * 90).flat_map(|_| depth_shot::code(roblox_editor_core::mech::NEAR / 40.0).to_le_bytes()).collect();
        let cells: Vec<Option<(Ref, f32)>> = (0..32 * 18)
            .map(|at| match (at % 32, at / 32) {
                (12..20, 3..15) => Some((trunk, 40.0)),
                (24..28, 6..10) => Some((lamp_part, 40.0)),
                _ => None,
            })
            .collect();
        let mut movement = Movement::default();
        for frame in 0..300 {
            let t = f64::from(frame) / 30.0;
            movement.frame(&cam, t);
            while movement.due() {
                assert_eq!(movement.view().is_none(), movement.starts());
                let set = movement.starts().then(|| (codes.clone(), Grid { cols: 32, rows: 18, cells: cells.clone(), through: vec![false; cells.len()], behind: vec![None; cells.len()] }));
                let bytes = picture(Some(lamp(t)), 1.0);
                movement.take(&doc, &cam, SIZE, (&bytes, 160 * 4, false), set);
            }
        }
        movement.report(0.0)
    }

    #[test]
    fn a_film_tells_what_stands_still_in_it_and_for_how_long() {
        let report = filmed("", |t| [120 + (t * 20.0) as usize % 16, 30]);
        let shot = &report["shots"][0];
        assert_eq!((report["samples"].as_u64(), report["shots"].as_array().map(Vec::len)), (Some(10), Some(1)));
        assert_eq!((&shot["from"], &shot["near"]["share"], &shot["middle"]["share"]), (&json!(0.0), &json!(0.0), &json!(1.0)));
        assert!(shot["dead"]["share"].as_f64().is_some_and(|dead| (0.9..1.0).contains(&dead)), "{shot}");
        assert_eq!(shot["dead"]["box"], json!([0.0, 0.0, 0.75, 1.0]));
        let still = report["still"].as_array().unwrap();
        let tree = &still[0];
        assert_eq!((&tree["thing"], &tree["main"], &tree["from"]), (&json!("Workspace.Tree"), &json!(true), &json!(0.0)));
        assert!(tree["to"].as_f64().is_some_and(|to| to > 9.0), "{tree}");
        assert_eq!(still.len(), 1, "the lamp's place changes: {report}");
    }

    #[test]
    fn a_world_that_is_never_drawn_holds_no_recording() {
        let mut movement = Movement::default();
        movement.frame(&crate::game::Game::new(None).cam, 0.0);
        assert!(movement.due() && movement.sees(true) && movement.due());
        let held = (0..1000).take_while(|_| movement.due() && !movement.sees(false)).count();
        assert_eq!((held, movement.due()), (HELD + 1, false));
    }

    #[test]
    fn what_is_beside_a_character_is_not_the_place() {
        let mut marked = vec![false; 50];
        marked[22] = true;
        let near = beside(&marked, 10);
        assert_eq!(near.iter().filter(|near| **near).count(), 25);
        assert!(near[0] && near[44] && !near[5] && !near[45]);
    }

    #[test]
    fn the_loose_pieces_of_a_set_are_one_thing() {
        let seen = |name: &str, share: f32, motion| Seen { model: Ref::none(), path: format!("Workspace.Set.{name}"), share, middle: share, person: false, around: false, motion };
        let pieces = ["Leaf", "Trunk", "Bough", "Twig"].into_iter().zip([0.02, 0.2, 0.1, 0.01]);
        let one = as_one(Ref::none(), pieces.map(|(name, share)| seen(name, share, Motion::Still)).collect());
        assert_eq!(one.path, "Workspace.Set.Trunk, Bough, Leaf and 1 more beside it");
        assert!((one.share - 0.33).abs() < 1e-5);
        let alone = as_one(Ref::none(), vec![seen("Moon", 0.1, Motion::Swells)]);
        assert_eq!((alone.path.as_str(), alone.motion), ("Workspace.Set.Moon", Motion::Swells));
    }

    #[test]
    fn what_its_author_wants_to_stand_still_is_not_named() {
        let mark = rbx_dom_weak::types::Attributes::new().with(MEANT, true);
        let mut blob = Vec::new();
        mark.to_writer(&mut blob).unwrap();
        let tree = format!(r#"<BinaryString name="AttributesSerialize">{}</BinaryString>"#, base64(&blob));
        let report = filmed(&tree, |t| [120 + (t * 20.0) as usize % 16, 30]);
        assert_eq!(report["still"], json!([]));
        assert_eq!(report["shots"][0]["dead"]["box"], json!([0.0, 0.0, 0.38, 1.0]));
    }

    fn base64(bytes: &[u8]) -> String {
        const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        bytes
            .chunks(3)
            .flat_map(|c| {
                let n = c.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
                (0..4).map(move |i| if i <= c.len() { char::from(LETTERS[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' })
            })
            .collect()
    }
}
