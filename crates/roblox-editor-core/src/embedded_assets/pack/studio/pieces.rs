//! Pictures larger than one EditableImage, at full resolution in the copy for
//! Roblox Studio.
//!
//! An EditableImage in Play is at most 1024 pixels wide (engine API reference,
//! EditableImage.Size), so one part cannot show a larger picture there. Such a
//! part gets pieces: its mesh, cut along a grid in its texture coordinates, and
//! for each cell a cut-out of every map. The loader lays them over the part,
//! which stays what scripts, physics and a repack know.
//!
//! Each cut-out also holds [`GUTTER`] pixels of what lies around its cell, so
//! filtering and the smaller copies of a picture meet the true neighbours at a
//! cut. Positions and normals on a cut are the same on both sides.

use super::super::super::{attribute, number, stores, text};
use super::super::{asset_id, attributes, encode_image, file_mesh, finish, module, references, Part, SourceKind, Spill, LOCAL_ID};
use super::materials::{mark, MAPS};
use super::{address, fit, hex, image_cap, Source, StudioFile, TABLE_SCHEMA};
use crate::doc::vec3_of;
use crate::math::rv3;
use crate::mech::STUDIO_NEAR_PIXELS_PER_STUD;
use crate::mesh::MeshData;
use glam::{Vec2, Vec3, Vec4};
use image::RgbaImage;
use rbx_dom_weak::{
    types::{Attributes, Content, ContentId, Enum, Ref, SharedString, Variant},
    Instance, InstanceBuilder, WeakDom,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

#[cfg(test)]
mod tests;

/// Attribute of a part with the name of its set in [`FOLDER`].
pub(super) const PIECES: &str = "NexaPieces";
/// Beside the rows of `NexaMaterials`: one folder for each set of pieces.
const FOLDER: &str = "Pieces";
/// Beside them: the cut-outs, as modules like those in `Images`.
const TILES: &str = "Tiles";
/// Largest side of an EditableImage in Play.
const SIDE: u32 = 1024;
/// Pixels of the largest map around a cell.
const GUTTER: u32 = 32;
/// Cells begin at multiples of this, so maps of half to an eighth of the size
/// are cut between their pixels as well.
const STEP: u32 = 32;
/// A texture coordinate this close to a cut lies on it.
const NEAR: f64 = 1e-5;
/// Beyond this a mesh repeats its picture so often that cuts would only
/// multiply triangles.
const MAX_TRIANGLES: usize = 400_000;

/// How one direction of a picture is cut.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
struct Axis {
    side: u32,
    cells: u32,
    cell: u32,
}

impl Axis {
    fn new(side: u32) -> Self {
        if side <= SIDE {
            return Self { side, cells: 1, cell: side };
        }
        let cells = side.div_ceil(SIDE - 2 * GUTTER);
        Self { side, cells, cell: side.div_ceil(cells).next_multiple_of(STEP) }
    }

    fn window(self) -> u32 {
        if self.cells == 1 { self.side } else { self.cell + 2 * GUTTER }
    }

    /// First pixel of a cell's cut-out, which may lie before the picture.
    fn start(self, cell: u32) -> f64 {
        if self.cells == 1 { 0.0 } else { f64::from(cell * self.cell) - f64::from(GUTTER) }
    }

    /// The cuts strictly between two coordinates, in order.
    fn cuts(self, from: f64, to: f64) -> Vec<f64> {
        if self.cells == 1 {
            return Vec::new();
        }
        let mut cuts = Vec::new();
        for turn in from.floor() as i64..=to.floor() as i64 {
            for cell in 0..self.cells {
                let at = turn as f64 + f64::from(cell * self.cell) / f64::from(self.side);
                if at > from + NEAR && at < to - NEAR {
                    cuts.push(at);
                }
            }
        }
        cuts
    }

    /// The coordinate of a cut when this one lies on it.
    fn on_cut(self, at: f64) -> f64 {
        self.cuts(at - 3.0 * NEAR, at + 3.0 * NEAR).into_iter().find(|cut| (cut - at).abs() <= NEAR).unwrap_or(at)
    }

    /// The cell around a coordinate, and which repeat of the picture it is in.
    fn cell_of(self, at: f64) -> (u32, f64) {
        if self.cells == 1 {
            return (0, 0.0);
        }
        let turn = at.floor();
        let cell = ((at - turn) * f64::from(self.side) / f64::from(self.cell)) as u32;
        (cell.min(self.cells - 1), turn)
    }

    /// A coordinate of the whole picture as one of the cut-out.
    fn place(self, at: f64, cell: u32, turn: f64) -> f32 {
        if self.cells == 1 {
            return at as f32;
        }
        (((at - turn) * f64::from(self.side) - self.start(cell)) / f64::from(self.window())) as f32
    }
}

type Grid = [Axis; 2];
type Cell = [u32; 2];

fn window_name(grid: Grid, cell: Cell) -> String {
    let [x, y] = grid;
    format!("{}x{}_{}_{}", x.side, y.side, cell[0], cell[1])
}

fn tile_name(id: u64, window: &str) -> String {
    format!("{id}_{window}")
}

#[derive(Clone, Copy)]
struct Corner {
    p: Vec3,
    n: Vec3,
    uv: [f64; 2],
    color: Vec4,
}

type Place = [u32; 3];

impl Corner {
    fn place(&self) -> Place {
        self.p.to_array().map(f32::to_bits)
    }

    /// Both ends in the order that every triangle at this edge uses.
    fn ordered(self, other: Self) -> (Self, Self) {
        if self.place() <= other.place() { (self, other) } else { (other, self) }
    }

    fn between(self, other: Self, t: f64) -> Self {
        let uv = [0, 1].map(|i| self.uv[i] + (other.uv[i] - self.uv[i]) * t);
        let s = t as f32;
        Self {
            p: self.p.lerp(other.p, s),
            n: self.n.lerp(other.n, s).normalize_or(self.n),
            uv,
            color: self.color.lerp(other.color, s),
        }
    }

    /// Where the edge meets the cut, the same for both triangles beside it.
    fn cut(self, other: Self, axis: usize, at: f64) -> Self {
        let (a, b) = self.ordered(other);
        let mut c = a.between(b, (at - a.uv[axis]) / (b.uv[axis] - a.uv[axis]));
        c.uv[axis] = at;
        c
    }
}

/// The places on the edges of a mesh where any triangle beside them is cut, from
/// the first end to the second. Where texture coordinates have a seam, its two
/// sides are cut at different places, and both get all of them.
type Edges = HashMap<(Place, Place), Vec<f64>>;

fn edges(triangles: &[[Corner; 3]], grid: Grid) -> Edges {
    let mut found = Edges::new();
    for triangle in triangles {
        for i in 0..3 {
            let (a, b) = triangle[i].ordered(triangle[(i + 1) % 3]);
            for axis in 0..2 {
                let (from, to) = (a.uv[axis], b.uv[axis]);
                for at in grid[axis].cuts(from.min(to), from.max(to)) {
                    found.entry((a.place(), b.place())).or_default().push((at - from) / (to - from));
                }
            }
        }
    }
    for places in found.values_mut() {
        places.sort_by(f64::total_cmp);
        places.dedup_by(|b, a| *b - *a < 1e-6);
    }
    found
}

/// A triangle with a corner at every place where its edges are cut.
fn outline(triangle: &[Corner; 3], edges: &Edges, grid: Grid) -> Vec<Corner> {
    let mut out = Vec::with_capacity(3);
    for i in 0..3 {
        let (from, to) = (triangle[i], triangle[(i + 1) % 3]);
        out.push(from);
        let (a, b) = from.ordered(to);
        let Some(places) = edges.get(&(a.place(), b.place())) else { continue };
        let mut row: Vec<Corner> = places
            .iter()
            .map(|&t| {
                let mut c = a.between(b, t);
                for axis in 0..2 {
                    c.uv[axis] = grid[axis].on_cut(c.uv[axis]);
                }
                c
            })
            .collect();
        if a.place() != from.place() {
            row.reverse();
        }
        out.append(&mut row);
    }
    out
}

/// A convex shape in triangles that use every one of its corners, also those
/// that lie on a straight side.
fn fan(shape: &[Corner]) -> Vec<[Corner; 3]> {
    let n = shape.len();
    let straight = |i: usize| {
        let (a, b) = (shape[i].p - shape[(i + n - 1) % n].p, shape[(i + 1) % n].p - shape[i].p);
        a.cross(b).length() <= 1e-4 * a.length() * b.length()
    };
    if n == 3 || !(0..n).any(straight) {
        return (1..n - 1).map(|i| [shape[0], shape[i], shape[i + 1]]).collect();
    }
    let share = 1.0 / n as f32;
    let middle = Corner {
        p: shape.iter().map(|c| c.p).sum::<Vec3>() * share,
        n: shape.iter().map(|c| c.n).sum::<Vec3>().normalize_or(shape[0].n),
        uv: [0, 1].map(|i| shape.iter().map(|c| c.uv[i]).sum::<f64>() / n as f64),
        color: shape.iter().map(|c| c.color).sum::<Vec4>() * share,
    };
    (0..n).map(|i| [middle, shape[i], shape[(i + 1) % n]]).collect()
}

/// A convex polygon in strips between the cuts of one direction.
fn strips(polygon: Vec<Corner>, grid: Grid, axis: usize) -> Vec<Vec<Corner>> {
    let low = polygon.iter().map(|c| c.uv[axis]).fold(f64::INFINITY, f64::min);
    let high = polygon.iter().map(|c| c.uv[axis]).fold(f64::NEG_INFINITY, f64::max);
    let mut rest = polygon;
    let mut out = Vec::new();
    // An edge along a cut has all its corners on it, and is no strip.
    let wide = |shape: &[Corner], at: f64| shape.len() > 2 && shape.iter().any(|c| (c.uv[axis] - at).abs() > NEAR);
    let mut last = f64::NAN;
    for at in grid[axis].cuts(low, high) {
        let (mut below, mut above) = (Vec::new(), Vec::new());
        for (i, &a) in rest.iter().enumerate() {
            let b = rest[(i + 1) % rest.len()];
            let (da, db) = (a.uv[axis] - at, b.uv[axis] - at);
            if da <= NEAR {
                below.push(a);
            }
            if da >= -NEAR {
                above.push(a);
            }
            if da.abs() > NEAR && db.abs() > NEAR && (da < 0.0) != (db < 0.0) {
                let c = a.cut(b, axis, at);
                below.push(c);
                above.push(c);
            }
        }
        if wide(&below, at) {
            out.push(below);
        }
        rest = above;
        last = at;
    }
    if rest.len() > 2 && (last.is_nan() || wide(&rest, last)) {
        out.push(rest);
    }
    out
}

/// The mesh in one piece for each cell that it shows, or `None` when it cannot
/// be cut: it bends with bones, or has no plain texture coordinates.
fn cut(mesh: &MeshData, grid: Grid) -> Option<BTreeMap<Cell, MeshData>> {
    let corners = mesh.positions.len();
    if mesh.skin.is_some() || !mesh.projection_tags.is_empty() || mesh.uvs.len() != corners || mesh.normals.len() != corners {
        return None;
    }
    if mesh.uvs.iter().any(|uv| !uv.is_finite()) {
        return None;
    }
    let mut out: BTreeMap<Cell, MeshData> = BTreeMap::new();
    let mut made = 0;
    let corner = |i: usize| Corner {
        p: mesh.positions[i],
        n: mesh.normals[i],
        uv: mesh.uvs[i].to_array().map(f64::from),
        color: mesh.colors.get(i).copied().unwrap_or(Vec4::ONE),
    };
    let triangles: Vec<[Corner; 3]> = (0..corners / 3).map(|t| [0, 1, 2].map(|k| corner(t * 3 + k))).collect();
    let edges = edges(&triangles, grid);
    for triangle in &triangles {
        for strip in strips(outline(triangle, &edges, grid), grid, 0) {
            for shape in strips(strip, grid, 1) {
                let middle = [0, 1].map(|i| shape.iter().map(|c| c.uv[i]).sum::<f64>() / shape.len() as f64);
                let [(x, tx), (y, ty)] = [0, 1].map(|i| grid[i].cell_of(middle[i]));
                let piece = out.entry([x, y]).or_insert_with(|| MeshData {
                    positions: Vec::new(),
                    normals: Vec::new(),
                    uvs: Vec::new(),
                    colors: Vec::new(),
                    colors_tint: mesh.colors_tint,
                    projection_tags: Vec::new(),
                    min: Vec3::ZERO,
                    max: Vec3::ZERO,
                    skin: None,
                });
                for corners in fan(&shape) {
                    for c in corners {
                        piece.positions.push(c.p);
                        piece.normals.push(c.n);
                        piece.uvs.push(Vec2::new(grid[0].place(c.uv[0], x, tx), grid[1].place(c.uv[1], y, ty)));
                        if !mesh.colors.is_empty() {
                            piece.colors.push(c.color);
                        }
                    }
                    made += 1;
                }
                if made > MAX_TRIANGLES {
                    return None;
                }
            }
        }
    }
    for piece in out.values_mut() {
        piece.min = piece.positions.iter().copied().fold(Vec3::INFINITY, Vec3::min);
        piece.max = piece.positions.iter().copied().fold(Vec3::NEG_INFINITY, Vec3::max);
    }
    Some(out)
}

/// One cut-out of a map. It covers the same part of the surface whatever the
/// map's own size is.
fn crop(map: &RgbaImage, grid: Grid, cell: Cell) -> RgbaImage {
    let own = [map.width(), map.height()];
    let sides = [0, 1].map(|i| {
        if grid[i].cells == 1 {
            own[i]
        } else {
            let exact = f64::from(grid[i].window()) * f64::from(own[i]) / f64::from(grid[i].side);
            (exact.ceil() as u32).next_multiple_of(4)
        }
    });
    // Positions between two pixels of a map take from both.
    let picks = [0, 1].map(|i| {
        let axis = grid[i];
        let wide = f64::from(own[i]);
        (0..sides[i])
            .map(|at| {
                let on = axis.start(cell[i]) + (f64::from(at) + 0.5) * f64::from(axis.window()) / f64::from(sides[i]);
                let own_at = on * wide / f64::from(axis.side) - 0.5;
                let first = (own_at + 1e-6).floor();
                let share = (own_at - first).max(0.0) as f32;
                let wrap = |v: f64| v.rem_euclid(wide) as u32;
                (wrap(first), wrap(first + 1.0), if share < 1e-4 { 0.0 } else { share })
            })
            .collect::<Vec<_>>()
    });
    RgbaImage::from_fn(sides[0], sides[1], |x, y| {
        let ((x0, x1, sx), (y0, y1, sy)) = (picks[0][x as usize], picks[1][y as usize]);
        if sx == 0.0 && sy == 0.0 {
            return *map.get_pixel(x0, y0);
        }
        let [a, b, c, d] = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| map.get_pixel(x, y).0);
        image::Rgba(std::array::from_fn(|i| {
            let [a, b, c, d] = [a[i], b[i], c[i], d[i]].map(f32::from);
            let (top, bottom) = (a + (b - a) * sx, c + (d - c) * sx);
            (top + (bottom - top) * sy).round() as u8
        }))
    })
}

fn full_name(dom: &WeakDom, part: Ref) -> String {
    let mut names = Vec::new();
    let mut at = dom.get_by_ref(part);
    while let Some(inst) = at.filter(|i| i.referent() != dom.root_ref()) {
        names.push(inst.name.as_str());
        at = dom.get_by_ref(inst.parent());
    }
    names.reverse();
    names.join(".")
}

/// The area of a mesh of this scale, and the pixels per stud that a picture of
/// these sides has on it on average.
fn density(mesh: &MeshData, scale: Vec3, sides: [f64; 2]) -> (f32, f32) {
    let (mut area, mut shown) = (0.0f64, 0.0f64);
    for (p, uv) in mesh.positions.chunks_exact(3).zip(mesh.uvs.chunks_exact(3)) {
        area += f64::from(((p[1] - p[0]) * scale).cross((p[2] - p[0]) * scale).length());
        shown += f64::from((uv[1] - uv[0]).perp_dot(uv[2] - uv[0]).abs());
    }
    ((area * 0.5) as f32, (shown * sides[0] * sides[1] / area.max(1e-9)).sqrt() as f32)
}

fn piece_id(hash: &str) -> Option<u64> {
    let prefix = u64::from_str_radix(hash.get(..16)?, 16).ok()?;
    Some(8_400_000_000_000_000 + prefix % 100_000_000_000_000)
}

/// Whether a file is a piece that an earlier copy of a place brought along.
pub(super) fn is_piece(file: &StudioFile) -> bool {
    file.kind == "mesh" && piece_id(&file.source_sha256) == Some(file.id)
}

fn mesh_uri(part: &Instance) -> Option<u64> {
    asset_id(finish::uri(part, ["MeshContent", "MeshId"])?).filter(|&id| id >= LOCAL_ID)
}

/// Drops the piece files of a copy that comes back. Their parts go with the
/// table of materials, and the whole meshes never left the place.
pub(super) fn forget(dom: &WeakDom, sources: &mut Vec<Source>) {
    let made: HashSet<u64> =
        sources.iter().filter(|s| s.kind == SourceKind::Mesh && s.id / 100_000_000_000_000 == 84).map(|s| s.id).collect();
    if made.is_empty() {
        return;
    }
    let used = references(dom, &stores(dom).into_iter().collect());
    sources.retain(|s| {
        !made.contains(&s.id) || used.contains_key(&s.id) || !s.input.read().is_ok_and(|bytes| piece_id(&hex(&bytes)) == Some(s.id))
    });
}

/// How sharp one mesh with its pictures is in the copy.
#[derive(Clone)]
pub struct Surface {
    /// The full name of one part that shows it.
    pub part: String,
    pub copies: usize,
    /// Studs² that all of them cover.
    pub area: f32,
    /// Sides of its largest picture.
    pub picture: [u32; 2],
    /// Picture pixels per stud in Studio's Play, averaged over the surface.
    pub shown: f32,
    /// The same with the picture as it was given.
    pub given: f32,
    /// Its pieces were left out to make the copy smaller.
    pub left_out: bool,
}

struct Want {
    part: Ref,
    scale: Vec3,
    grid: Grid,
    maps: Vec<u64>,
    /// Bones or a reflection keep a mesh in one piece.
    whole: bool,
}

struct Set {
    folder: InstanceBuilder,
    cells: Vec<Cell>,
}

/// One set of pieces in the finished copy.
struct Placed {
    folder: Ref,
    /// The names of its cut-outs. Other sets may show the same ones.
    tiles: Vec<String>,
}

/// The answers for all `items`, in their order, from a few threads.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8).min(items.len());
    let next = AtomicUsize::new(0);
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let running: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut own = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(at) else { break own };
                        own.push((at, work(item)));
                    }
                })
            })
            .collect();
        running
            .into_iter()
            .flat_map(|thread| thread.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    });
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, answer)| answer).collect()
}

/// The pieces of a finished copy. Without some of them it is smaller, and their
/// parts show their pictures at 1024.
#[derive(Default)]
pub struct Pieces {
    sets: BTreeMap<String, Placed>,
    /// Instance and stored bytes of every cut-out, by name.
    tiles: HashMap<String, (Ref, usize)>,
    rows: Vec<Row>,
    left_out: usize,
}

/// How sharp one part is, and by which set of pieces.
struct Row {
    part: Ref,
    set: Option<String>,
    /// Pixels per stud that the part shows without pieces.
    at_once: f32,
    surface: Surface,
}

impl Pieces {
    /// Parts whose pieces were left out to make the copy smaller.
    pub fn left_out(&self) -> usize {
        self.left_out
    }

    /// Takes sets of pieces out until about `bytes` of the place are gone. Those
    /// go first that sharpen the least surface for their size. Returns whether
    /// there was anything to take.
    pub fn leave_out(&mut self, dom: &mut WeakDom, bytes: u64) -> bool {
        let mut users: HashMap<&str, usize> = HashMap::new();
        for name in self.sets.values().flat_map(|set| &set.tiles) {
            *users.entry(name).or_default() += 1;
        }
        let mut gains: HashMap<&str, f64> = HashMap::new();
        for row in &self.rows {
            if let Some(set) = &row.set {
                *gains.entry(set).or_default() += f64::from(row.surface.area * (row.surface.shown - row.at_once));
            }
        }
        let share = |name: &String| self.tiles.get(name).map_or(0.0, |t| t.1 as f64) / users[name.as_str()] as f64;
        let mut order: Vec<(f64, String)> = self
            .sets
            .iter()
            .map(|(name, set)| {
                let cost: f64 = set.tiles.iter().map(share).sum();
                (gains.get(name.as_str()).copied().unwrap_or(0.0) / cost.max(1.0), name.clone())
            })
            .collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let mut left: HashMap<String, usize> = users.into_iter().map(|(name, n)| (name.to_string(), n)).collect();
        let (mut gone, mut freed) = (HashSet::new(), 0);
        for (_, name) in order {
            if freed >= bytes {
                break;
            }
            let Some(set) = self.sets.remove(&name) else { continue };
            dom.destroy(set.folder);
            for tile in set.tiles {
                let Some(users) = left.get_mut(&tile) else { continue };
                *users -= 1;
                if *users == 0 {
                    if let Some((module, stored)) = self.tiles.remove(&tile) {
                        dom.destroy(module);
                        freed += stored as u64;
                    }
                }
            }
            gone.insert(name);
        }
        for row in self.rows.iter_mut().filter(|row| row.set.as_ref().is_some_and(|set| gone.contains(set))) {
            row.set = None;
            row.surface.shown = row.at_once;
            row.surface.left_out = true;
            mark(dom, row.part, &[(PIECES, None)], true);
            self.left_out += 1;
        }
        !gone.is_empty()
    }

    /// How sharp every surface is, the largest first. Equal ones count once.
    pub fn surfaces(&self) -> Vec<Surface> {
        type Key<'a> = (&'a str, [u32; 2], [i64; 2], bool);
        let mut at: HashMap<Key, usize> = HashMap::new();
        let mut found: Vec<Surface> = Vec::new();
        for row in &self.rows {
            let s = &row.surface;
            // Steps of one percent.
            let step = |v: f32| (f64::from(v.max(1e-6)).ln() * 100.0).round() as i64;
            let key = (s.part.rsplit('.').next().unwrap_or_default(), s.picture, [step(s.shown), step(s.given)], s.left_out);
            match at.get(&key) {
                Some(&i) => {
                    found[i].copies += 1;
                    found[i].area += s.area;
                }
                None => {
                    at.insert(key, found.len());
                    found.push(s.clone());
                }
            }
        }
        found.sort_by(|a, b| b.area.total_cmp(&a.area));
        found
    }
}

/// The parts of a place whose pictures do not fit one EditableImage.
#[derive(Default)]
pub(super) struct Catalog {
    sides: HashMap<u64, ([u32; 2], String)>,
    wanted: HashMap<u64, Vec<Want>>,
    sets: Vec<(InstanceBuilder, BTreeSet<(u64, String)>)>,
    tiles: BTreeMap<u64, BTreeSet<(Grid, Cell)>>,
    rows: Vec<Row>,
}

impl Catalog {
    /// Reads the picture sizes from the store, which the copy loses later.
    pub(super) fn new(dom: &WeakDom) -> Self {
        let mut sides = HashMap::new();
        for folder in stores(dom).into_iter().filter_map(|r| dom.get_by_ref(r)) {
            for module in folder.children().iter().filter_map(|&r| dom.get_by_ref(r)) {
                let size = ["Width", "Height"].map(|key| number(module, key).map(|v| v as u32));
                if let (Ok(id), [Some(w), Some(h)], Some(format)) = (module.name.parse(), size, text(module, "Format")) {
                    sides.insert(id, ([w, h], format.to_string()));
                }
            }
        }
        Self { sides, ..Self::default() }
    }

    /// Looks at one part and what its material says.
    pub(super) fn add(&mut self, dom: &WeakDom, part: Ref, row: &Attributes) {
        let maps: Vec<u64> = MAPS
            .iter()
            .filter_map(|key| match row.get(*key) {
                Some(Variant::String(uri)) => asset_id(uri),
                _ => None,
            })
            .collect();
        let mut largest = [0, 0];
        for id in &maps {
            let Some((sides, _)) = self.sides.get(id) else { return };
            largest = [largest[0].max(sides[0]), largest[1].max(sides[1])];
        }
        let Some(inst) = dom.get_by_ref(part).filter(|_| !maps.is_empty()) else { return };
        let whole = inst.properties.get(&"HasSkinnedMesh".into()) == Some(&Variant::Bool(true))
            || attribute(inst, "Mirrored") == Some(&Variant::Bool(true));
        let size = |keys: &[&str]| {
            keys.iter()
                .filter_map(|&key| vec3_of(inst.properties.get(&key.into()).cloned()))
                .find(|v| v.is_finite() && v.min_element() > 0.0)
        };
        let (Some(id), Some(own), Some(now)) = (mesh_uri(inst), size(&["InitialSize", "MeshSize"]), size(&["Size", "size"])) else {
            return;
        };
        self.wanted.entry(id).or_default().push(Want { part, scale: now / own, grid: largest.map(Axis::new), maps, whole });
    }

    /// Cuts a mesh when its file passes. Returns the files of its pieces.
    pub(super) fn mesh(
        &mut self,
        dom: &mut WeakDom,
        file: &StudioFile,
        reserved: impl Fn(u64) -> bool,
    ) -> Result<Vec<StudioFile>, String> {
        if file.kind != "mesh" {
            return Ok(Vec::new());
        }
        let Some(wants) = self.wanted.remove(&file.id) else { return Ok(Vec::new()) };
        let mesh = crate::mesh::parse(&file.bytes).map_err(|e| format!("mesh {}: {e}", file.id))?;
        let mut files = Vec::new();
        let mut made: BTreeMap<Grid, Option<(usize, Vec<Cell>)>> = BTreeMap::new();
        // A place may show thousands of copies of one mesh.
        let mut measured: HashMap<([u32; 3], [u32; 2]), (f32, f32)> = HashMap::new();
        for want in wants {
            let picture = want.grid.map(|axis| axis.side);
            let sides = picture.map(f64::from);
            let shrink = (f64::from(SIDE) / sides[0].max(sides[1])).min(1.0);
            let key = (want.scale.to_array().map(f32::to_bits), picture);
            let (area, given) = *measured.entry(key).or_insert_with(|| density(&mesh, want.scale, sides));
            let at_once = given * shrink as f32;
            let surface = Surface {
                part: full_name(dom, want.part),
                copies: 1,
                area,
                picture,
                shown: at_once,
                given,
                left_out: false,
            };
            let mut row = Row { part: want.part, set: None, at_once, surface };
            if shrink == 1.0 || want.whole || at_once >= STUDIO_NEAR_PIXELS_PER_STUD {
                self.rows.push(row);
                continue;
            }
            let set = made.entry(want.grid).or_insert_with(|| {
                let set = make_set(&mesh, want.grid, &reserved, &mut files)?;
                let folder = set.folder.with_name((self.sets.len() + 1).to_string());
                self.sets.push((folder, BTreeSet::new()));
                Some((self.sets.len() - 1, set.cells))
            });
            let Some((index, cells)) = set else {
                self.rows.push(row);
                continue;
            };
            for id in want.maps {
                self.tiles.entry(id).or_default().extend(cells.iter().map(|&cell| (want.grid, cell)));
                self.sets[*index].1.extend(cells.iter().map(|&cell| (id, window_name(want.grid, cell))));
            }
            let name = (*index + 1).to_string();
            mark(dom, want.part, &[(PIECES, Some(name.clone()))], true);
            row.set = Some(name);
            row.surface.shown = given;
            self.rows.push(row);
        }
        Ok(files)
    }

    /// The pieces and their cut-outs, for the folder of materials.
    pub(super) fn finish(self, sources: &[Source], spill: Option<&Spill>) -> Result<(Vec<InstanceBuilder>, Pieces), String> {
        let mut placed = Pieces { rows: self.rows, ..Pieces::default() };
        if self.sets.is_empty() {
            return Ok((Vec::new(), placed));
        }
        let mut tiles = InstanceBuilder::new("Folder").with_name(TILES);
        for (id, cells) in &self.tiles {
            let source = sources.iter().find(|s| s.id == *id).ok_or_else(|| format!("image {id} is missing"))?;
            let map = image::load_from_memory(&source.input.read()?).map_err(|e| format!("image {id}: {e}"))?;
            let map = fit(map.to_rgba8(), image_cap(source));
            let format = self.sides.get(id).map_or("rgba8", |(_, format)| format.as_str());
            let cells: Vec<_> = cells.iter().copied().collect();
            // Block compression is nearly all of the work, and no cut-out needs another.
            let made = in_parallel(&cells, |&(grid, cell)| {
                let tile = crop(&map, grid, cell);
                let pairs = [
                    ("Format", Variant::String(format.into())),
                    ("Width", Variant::Float64(f64::from(tile.width()))),
                    ("Height", Variant::Float64(f64::from(tile.height()))),
                ];
                let part = Part::new(Some(tile.dimensions()), &encode_image(format, &tile))?;
                let name = tile_name(*id, &window_name(grid, cell));
                let (module, stored) = module(&name, &pairs, &part, spill)?;
                Ok::<_, String>((name, module, stored))
            });
            for tile in made {
                let (name, module, stored) = tile?;
                placed.tiles.insert(name, (module.referent(), stored));
                tiles = tiles.with_child(module);
            }
        }
        let sets = InstanceBuilder::new("Folder")
            .with_name(FOLDER)
            .with_property("Attributes", attributes(&[("Schema", Variant::String(TABLE_SCHEMA.into()))]))
            .with_children(self.sets.into_iter().enumerate().map(|(i, (folder, shown))| {
                let tiles = shown.iter().map(|(id, window)| tile_name(*id, window)).collect();
                placed.sets.insert((i + 1).to_string(), Placed { folder: folder.referent(), tiles });
                folder
            }));
        Ok((vec![tiles, sets], placed))
    }
}

fn make_set(mesh: &MeshData, grid: Grid, reserved: &impl Fn(u64) -> bool, files: &mut Vec<StudioFile>) -> Option<Set> {
    let mut folder = InstanceBuilder::new("Folder");
    let mut cells = Vec::new();
    let mut own: Vec<StudioFile> = Vec::new();
    for (cell, mut piece) in cut(mesh, grid)? {
        let (middle, size) = ((piece.min + piece.max) * 0.5, (piece.max - piece.min).max(Vec3::splat(0.001)));
        piece.positions.iter_mut().for_each(|p| *p -= middle);
        let bytes = file_mesh(&piece);
        let hash = hex(&bytes);
        let id = piece_id(&hash).filter(|&id| !reserved(id))?;
        let uri = format!("rbxassetid://{id}");
        let flags =
            attributes(&[("Window", Variant::String(window_name(grid, cell))), ("Offset", Variant::Vector3(rv3(middle)))]);
        let mut part = InstanceBuilder::new("MeshPart")
            .with_name("Piece")
            .with_property("MeshContent", Content::from_uri(uri.as_str()))
            .with_property("MeshId", ContentId::from(uri.as_str()))
            .with_property("Attributes", flags)
            .with_property("Anchored", true)
            .with_property("CollisionFidelity", Enum::from_u32(1))
            .with_property("PhysicalConfigData", SharedString::new(b"CSGPHS\0\0\0\0BLOCK".to_vec()));
        for key in ["Size", "InitialSize", "MeshSize"] {
            part = part.with_property(key, rv3(size));
        }
        for key in ["CanCollide", "CanTouch", "CanQuery"] {
            part = part.with_property(key, false);
        }
        folder = folder.with_child(part);
        cells.push(cell);
        if !files.iter().chain(&own).any(|f| f.id == id) {
            let name = address::file_name(id, &hash, "mesh")?;
            own.push(StudioFile { id, kind: "mesh", name, bytes, source_sha256: hash });
        }
    }
    files.append(&mut own);
    Some(Set { folder, cells })
}
