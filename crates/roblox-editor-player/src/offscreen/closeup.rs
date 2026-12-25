//! What stands large in the picture and how finely it is made: a plain part
//! with one colour holds until it fills about a tenth of the picture, and
//! nothing but the final camera knows when it does.
//!
//! `grid` tells the nearest drawn thing for every area of the picture,
//! `Closeups` keeps what filled a tenth of it, and when. A film (film.rs), a
//! video (video.rs) and a shot (run_harness.rs) report it as `closeups`.
use crate::asset_report::{full_name, short};
use crate::game::Game;
use egui::{Pos2, Rect};
use glam::Vec3;
use rbx_dom_weak::types::{Ref, Variant};
use roblox_editor_core::doc::{is_a, Document};
use roblox_editor_core::mesh_bvh;
use roblox_editor_engine::env_probe::world_ray;
use roblox_editor_physics::query_shapes;
use roblox_editor_render::camera::Camera;
use roblox_editor_render::scene::{content_string, xform_of, ScenePart};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

/// Areas along the long and the short side of the picture.
const LONG: usize = 32;
const SHORT: usize = 18;
/// The share of the picture from which on something counts as large.
const LARGE: f32 = 0.1;
/// Seconds between two looks at a moving picture.
pub(super) const EVERY: f64 = 0.5;
/// How many things a report names.
const NAMED: usize = 12;

/// The nearest drawn part in every area of the picture and its distance along
/// the ray in studs, row by row from the top left. Terrain is no part: what
/// stands behind a hill is still named.
pub(crate) struct Grid {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Option<(Ref, f32)>>,
    /// Where the nearest part is a mist or a glass that the drawn picture has no depth of.
    pub through: Vec<bool>,
    /// The solid part that is seen through it there.
    pub behind: Vec<Option<Ref>>,
}

impl Grid {
    /// Looks through what the drawn picture has no depth of: `far` are the studs along each ray to
    /// what does have one, none where that is the sky.
    pub(super) fn look_through(&mut self, game: &Game, camera: &Camera, size: [u32; 2], far: &[Option<f32>]) {
        let from = |far: f32| far * 0.95 - 1.0;
        self.through = self.cells.iter().zip(far).map(|(cell, far)| cell.is_some_and(|(_, near)| far.is_none_or(|far| near < from(far)))).collect();
        self.behind = (0..self.cells.len())
            .map(|k| {
                let (far, from) = far[k].filter(|_| self.through[k]).map(|far| (far, from(far)))?;
                let (origin, dir) = ray(camera, [self.cols, self.rows], size, k);
                nearest(game, origin + dir * from, dir, far * 0.1 + 2.0).map(|(part, _)| part)
            })
            .collect();
    }
}

/// The ray through the middle of area `k`.
fn ray(camera: &Camera, [cols, rows]: [usize; 2], size: [u32; 2], k: usize) -> (Vec3, Vec3) {
    let picture = Rect::from_min_size(Pos2::ZERO, egui::vec2(size[0] as f32, size[1] as f32));
    let share = |i: usize, of: usize| (i as f32 + 0.5) / of as f32;
    let ray = camera.ray(picture, Pos2::new(share(k % cols, cols) * picture.width(), share(k / cols, rows) * picture.height()));
    (ray.origin, ray.dir)
}

fn nearest(game: &Game, origin: Vec3, dir: Vec3, len: f32) -> Option<(Ref, f32)> {
    let mut nearest: Option<(Ref, f32)> = None;
    game.scene.raycast_candidates(origin, dir, len, |_, part, limit| {
        if !covers(&game.doc, part.r) {
            return limit;
        }
        match hit(game, part, origin, dir, limit).filter(|t| *t < limit) {
            Some(t) => {
                nearest = Some((part.r, t));
                t
            }
            None => limit,
        }
    });
    nearest
}

pub(crate) fn grid(game: &Game, camera: &Camera, size: [u32; 2]) -> Grid {
    let (cols, rows) = if size[0] >= size[1] { (LONG, SHORT) } else { (SHORT, LONG) };
    let cells: Vec<Option<(Ref, f32)>> = (0..cols * rows)
        .map(|k| {
            let (origin, dir) = ray(camera, [cols, rows], size, k);
            nearest(game, origin, dir, f32::INFINITY)
        })
        .collect();
    Grid { cols, rows, through: vec![false; cells.len()], behind: vec![None; cells.len()], cells }
}

/// Whether a part hides what is behind it.
fn covers(doc: &Document, r: Ref) -> bool {
    let shell = matches!(doc.prop(r, "Material"), Some(Variant::Enum(kind)) if kind.to_u32() == FORCE_FIELD);
    !shell && opaque(doc, r)
}

/// Enum.Material.ForceField, which shows its rim only.
const FORCE_FIELD: u32 = 1584;

pub(super) fn opaque(doc: &Document, r: Ref) -> bool {
    !matches!(doc.prop(r, "Transparency"), Some(Variant::Float32(t)) if t >= 0.9)
}

/// A part's size as it is drawn: a classic head is a wide part with a round
/// mesh that is as wide as the part's smaller side.
pub(super) fn drawn_size(doc: &Document, r: Ref, size: Vec3) -> Vec3 {
    let Some(part) = doc.dom.get_by_ref(r) else { return size };
    let head = part.children().iter().copied().find(|c| {
        let special = doc.dom.get_by_ref(*c).is_some_and(|i| i.class == "SpecialMesh");
        special && matches!(doc.prop(*c, "MeshType"), Some(Variant::Enum(kind)) if kind.to_u32() == 0)
    });
    let Some(mesh) = head else { return size };
    let scale = match doc.prop(mesh, "Scale") {
        Some(Variant::Vector3(v)) => Vec3::new(v.x, v.y, v.z),
        _ => Vec3::ONE,
    };
    let across = size.x.min(size.z);
    Vec3::new(across, size.y, across) * scale
}

/// How far along a ray a part is drawn. It goes by what is drawn and not by
/// what collides: a file mesh shows its front faces only, unless a MeshPart is
/// DoubleSided.
pub(super) fn hit(game: &Game, part: &ScenePart, eye: Vec3, dir: Vec3, len: f32) -> Option<f32> {
    let doc = &game.doc;
    let (xf, class) = (xform_of(doc, part.r)?, doc.class_of(part.r)?);
    let size = drawn_size(doc, part.r, part.size);
    if let Some(tree) = mesh_of(doc, part.r) {
        let (inv, unit) = (xf.rot.transpose(), size.max(Vec3::splat(1e-4)));
        let (o, d) = (inv * (eye - xf.pos) / unit, inv * dir / unit);
        if matches!(doc.prop(part.r, "DoubleSided"), Some(Variant::Bool(true))) {
            tree.ray_normal(o, d).map(|hit| hit.0)
        } else {
            tree.ray_front(o, d)
        }
    } else if is_a(&class, "PartOperation") {
        world_ray(doc, &game.scene, eye, dir, len, &|other| other.r != part.r)
    } else {
        query_shapes::ray_part(&xf, size, query_shapes::kind_of(doc, part.r, &class), eye, dir).map(|hit| hit.0)
    }
}

fn mesh_of(doc: &Document, r: Ref) -> Option<std::sync::Arc<mesh_bvh::MeshBvh>> {
    if doc.class_of(r)? != "MeshPart" {
        return None;
    }
    content_string(doc.prop(r, "MeshId")).filter(|id| !id.is_empty()).and_then(|id| mesh_bvh::for_mesh(&id))
}

/// Whether what a part belongs to says that something else will take its
/// place: attribute `StandIn`, set and not false.
fn stands_in(doc: &Document, r: Ref) -> bool {
    let mut at = doc.dom.get_by_ref(r);
    while let Some(i) = at {
        if let Some(Variant::Attributes(own)) = i.properties.get(&rbx_dom_weak::ustr("Attributes")) {
            if own.get("StandIn").is_some_and(|value| !matches!(value, Variant::Bool(false))) {
                return true;
            }
        }
        at = doc.dom.get_by_ref(i.parent());
    }
    false
}

/// Whether a part belongs to a figure. Limbs of one colour are how Roblox's
/// own people look.
fn of_figure(doc: &Document, r: Ref) -> bool {
    let mut at = doc.dom.get_by_ref(r);
    while let Some(i) = at {
        if i.children().iter().any(|&child| doc.class_of(child).is_some_and(|class| class == "Humanoid")) {
            return true;
        }
        at = doc.dom.get_by_ref(i.parent());
    }
    false
}

/// One thing that stood large in the picture. Parts of one path are one thing.
struct Large {
    share: f32,
    pixels: f32,
    from: f64,
    to: f64,
    looks: u32,
    facts: Value,
    plain: bool,
    /// It stands in the picture as a whole and does not run out of it.
    free: bool,
}

/// What stood large in a picture or in a row of them.
#[derive(Default)]
pub(crate) struct Closeups {
    looks: u32,
    found: BTreeMap<String, Large>,
}

impl Closeups {
    /// Looks at the picture `t` seconds after the first one, unless the last
    /// look was just before. The report calls that second `named`.
    pub(super) fn follow(&mut self, game: &Game, camera: &Camera, size: [u32; 2], t: f64, named: f64) {
        if f64::from(self.looks) * EVERY <= t + 1e-6 {
            self.look(game, camera, size, named);
        }
    }

    pub(crate) fn look(&mut self, game: &Game, camera: &Camera, size: [u32; 2], t: f64) {
        self.looks += 1;
        let grid = grid(game, camera, size);
        // How much of the picture each part covers, and which sides it reaches.
        let mut counts: HashMap<Ref, (u32, [bool; 4])> = HashMap::new();
        for (i, cell) in grid.cells.iter().enumerate() {
            let Some((r, _)) = cell else { continue };
            let (x, y) = (i % grid.cols, i / grid.cols);
            let (count, sides) = counts.entry(*r).or_default();
            *count += 1;
            let at = [x == 0, x + 1 == grid.cols, y == 0, y + 1 == grid.rows];
            (0..4).for_each(|side| sides[side] |= at[side]);
        }
        let mut now: BTreeMap<String, (f32, Ref, bool)> = BTreeMap::new();
        for (r, (count, sides)) in counts {
            let share = count as f32 / (grid.cols * grid.rows) as f32;
            if share >= LARGE && !stands_in(&game.doc, r) {
                let it = now.entry(full_name(&game.doc, r)).or_insert((0.0, r, false));
                if share > it.0 {
                    // A floor or a wall runs out of the picture on several sides.
                    *it = (share, r, sides.iter().filter(|&&side| side).count() < 2);
                }
            }
        }
        for (path, (share, r, free)) in now {
            let Some(part) = game.scene.parts.iter().find(|part| part.r == r) else { continue };
            let it = self.found.entry(path).or_insert_with(|| Large { share: 0.0, pixels: 0.0, from: t, to: t, looks: 0, facts: Value::Null, plain: false, free });
            (it.to, it.looks) = (t, it.looks + 1);
            if share > it.share {
                it.share = share;
                it.pixels = share * size[0] as f32 * size[1] as f32;
                (it.plain, it.facts) = facts(game, part);
                it.free = free;
            }
        }
    }

    /// The largest of them, plain ones first. None when nothing was large.
    pub(crate) fn report(&self) -> Option<Value> {
        if self.found.is_empty() {
            return None;
        }
        let mut found: Vec<_> = self.found.iter().collect();
        found.sort_by(|(_, a), (_, b)| b.plain.cmp(&a.plain).then(b.share.total_cmp(&a.share)));
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let named = found.into_iter().take(NAMED).map(|(path, it)| {
            let mut row = json!({
                "part": short(path),
                "share": round(f64::from(it.share)),
                "pixels": it.pixels.round(),
                "from": round(it.from),
                "to": round(it.to),
                "seconds": f64::from(it.looks) * EVERY,
                "plain": it.plain,
                "free": it.free,
            });
            if let (Some(row), Some(facts)) = (row.as_object_mut(), it.facts.as_object()) {
                row.extend(facts.clone());
            }
            row
        });
        Some(named.collect())
    }
}

/// Whether a part is only a shape with one colour or a stock material, and
/// what it is made of.
fn facts(game: &Game, part: &ScenePart) -> (bool, Value) {
    let triangles = mesh_of(&game.doc, part.r).map(|tree| tree.tris.len());
    let mesh = triangles.is_some() || part.mesh_asset.is_some();
    let drawn = part.texture_id.is_some() || !part.decals.is_empty() || part.clothing.is_some() || part.r15_look.is_some() || part.variant;
    let class = game.doc.class_of(part.r).map(|class| class.to_string()).unwrap_or_default();
    let plain = !mesh && !drawn && !is_a(&class, "PartOperation") && !of_figure(&game.doc, part.r);
    let material = match game.doc.prop(part.r, "Material") {
        Some(Variant::Enum(kind)) => kind.to_u32(),
        _ => 0,
    };
    let texture = part.texture_id.as_ref().and_then(|id| game.textures.size(id));
    let shape = format!("{:?}", part.draw.mesh);
    (plain, json!({ "class": class, "shape": shape, "material": material, "triangles": triangles, "texture": texture, "drawn": drawn }))
}

/// What a video saw, for the report at its end (`video::missing` is told the
/// same way).
static VIDEO: Mutex<Option<Closeups>> = Mutex::new(None);

pub(super) fn film_video(game: &Game, size: [u32; 2], t: f64) {
    VIDEO.lock().unwrap().get_or_insert_default().follow(game, &game.drawn_from, size, t, t);
}

pub(crate) fn of_video() -> Option<Value> {
    VIDEO.lock().unwrap().as_ref()?.report()
}
