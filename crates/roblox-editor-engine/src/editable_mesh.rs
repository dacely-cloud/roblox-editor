//! EditableMesh's data and methods, measured against Studio (offline Studio, slot
//! of my own; notes in checks/parity/geometry.md):
//!
//! - ids are int64: `((generation - 1) * 8 + kind) << 32 | slot`, slots
//!   1-based; kinds Vertex 1, Normal 2, Color 3, UV 4, Face 5, Bone 6. A
//!   removed slot is reused with the next generation (`IdDebugString`
//!   shows `f1,2`). The Get* lists come in creation order.
//! - AddTriangle / AddFace (3 or 4 vertices) give each corner its vertex's
//!   default normal / UV / colour, made on the vertex's first face: an
//!   automatic (smooth) normal, UV (0,0), white alpha 1. An automatic
//!   normal is the sum of the unit normals of the faces that use it, each
//!   weighted by sin² of the face's angle at that corner (Studio 0.747,
//!   GetNormal on fans of 2-3 triangles: 10 values within 1e-5; area or
//!   angle weighting miss by up to 0.2), recomputed when positions move.
//! - bones (Name, CFrame, Virtual, optional ParentId), per-vertex bone ids
//!   and weights (stored as bytes: 0.5 reads back 128/255), FACS poses and
//!   correctives (virtual bones only).
//! - MergeVertices(tolerance) greedily maps later vertices within tolerance
//!   onto the first, rewrites faces and keeps the vertices (as Studio).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, Weak};

use glam::{Vec2, Vec3};
use mlua::{Lua, MultiValue, Table, Value};

use crate::lent::Lent;
use crate::ltypes::*;
use crate::runtime::{RunMode, world};
use roblox_editor_core::math::Xform;

pub const K_VERTEX: u64 = 1;
pub const K_NORMAL: u64 = 2;
pub const K_COLOR: u64 = 3;
pub const K_UV: u64 = 4;
pub const K_FACE: u64 = 5;
pub const K_BONE: u64 = 6;

/// Studio stores each mesh channel in 256 bins. Values above the last bin
/// saturate, while negative bins wrap to a byte. Readback multiplies by
/// the single-precision reciprocal rather than dividing by 255.
#[inline]
fn color_channel(value: f32) -> f32 {
    let bin = (value * 256.0).floor();
    let byte = if (-2_147_483_648.0..2_147_483_648.0).contains(&bin) {
        (bin as i32).min(255) as u8
    } else {
        0
    };
    byte as f32 * (1.0 / 255.0)
}

fn kind_name(k: u64) -> &'static str {
    match k {
        K_VERTEX => "Vertex",
        K_NORMAL => "Normal",
        K_COLOR => "Color",
        K_UV => "UV",
        K_FACE => "Face",
        K_BONE => "Bone",
        _ => "Unknown",
    }
}

fn kind_letter(k: u64) -> &'static str {
    match k {
        K_VERTEX => "v",
        K_NORMAL => "n",
        K_COLOR => "c",
        K_UV => "u",
        K_FACE => "f",
        K_BONE => "b",
        _ => "?",
    }
}

pub fn mk(kind: u64, slot: usize, gen: u32) -> u64 {
    (((gen as u64 - 1) * 8 + kind) << 32) | (slot as u64 + 1)
}

/// (kind, slot, generation) of an id, or None when it isn't one.
pub fn parse(id: f64) -> Option<(u64, usize, u32)> {
    if !(id >= 1.0) || id.fract() != 0.0 || id >= 9.007e15 {
        return None;
    }
    unpack_id(id as u64)
}

fn unpack_id(id: u64) -> Option<(u64, usize, u32)> {
    let low = id & 0xffff_ffff;
    let high = id >> 32;
    let kind = high % 8;
    if low == 0 || !(1..=6).contains(&kind) {
        return None;
    }
    Some((kind, low as usize - 1, (high / 8) as u32 + 1))
}

#[derive(Clone, Debug)]
pub struct Slab<T> {
    items: Vec<Option<T>>,
    gens: Vec<u32>,
    order: Vec<u32>,
    free: Vec<u32>,
    kind: u64,
}

impl<T> Slab<T> {
    fn new(kind: u64) -> Self {
        Slab { items: Vec::new(), gens: Vec::new(), order: Vec::new(), free: Vec::new(), kind }
    }
    fn add(&mut self, v: T) -> u64 {
        self.insert(v).0
    }
    fn insert(&mut self, v: T) -> (u64, usize) {
        let slot = match self.free.pop() {
            Some(s) => s as usize,
            None => {
                self.items.push(None);
                self.gens.push(0);
                self.items.len() - 1
            }
        };
        self.gens[slot] += 1;
        self.items[slot] = Some(v);
        self.order.push(slot as u32);
        (mk(self.kind, slot, self.gens[slot]), slot)
    }
    fn reserve_slots(&mut self, n: usize) {
        let have = self.free.len();
        if n > have {
            let add = n - have;
            let base = self.items.len();
            self.items.resize_with(base + add, || None);
            self.gens.resize(base + add, 0);
            for i in 0..add {
                self.free.push((base + i) as u32);
            }
        }
    }
    fn take_slot(&mut self) -> usize {
        self.free.pop().expect("reserved") as usize
    }
    fn put_slot(&mut self, slot: usize, v: T) -> u64 {
        self.gens[slot] += 1;
        self.items[slot] = Some(v);
        self.order.push(slot as u32);
        mk(self.kind, slot, self.gens[slot])
    }
    fn slot(&self, id: u64) -> Option<usize> {
        self.slot_number(id as f64)
    }
    // Validate the original Lua number before converting it to an integer.
    fn batch_value(&mut self, raw: f64) -> mlua::Result<&mut T> {
        let kind = self.kind;
        self.number_mut(raw).ok_or_else(|| want(raw, kind))
    }
    fn number_mut(&mut self, raw: f64) -> Option<&mut T> {
        let slot = self.slot_number(raw)?;
        self.items[slot].as_mut()
    }
    fn slot_number(&self, raw: f64) -> Option<usize> {
        let (k, s, g) = parse(raw)?;
        (k == self.kind && self.gens.get(s) == Some(&g) && self.items[s].is_some()).then_some(s)
    }
    pub fn get(&self, id: u64) -> Option<&T> {
        self.slot(id).and_then(|s| self.items[s].as_ref())
    }
    fn get_mut(&mut self, id: u64) -> Option<&mut T> {
        let s = self.slot(id)?;
        self.items[s].as_mut()
    }
    fn remove(&mut self, id: u64) -> Option<T> {
        let s = self.slot(id)?;
        // (the last listed takes the removed one's place: REE
        // editable_mesh_queries "closest-order ... {1:4,1:2,1:3}" after
        // RemoveUnused took 1:1)
        let at = self.order.iter().position(|x| *x as usize == s);
        self.remove_slot(s, at)
    }
    fn remove_slot(&mut self, s: usize, at: Option<usize>) -> Option<T> {
        if let Some(at) = at {
            self.order.swap_remove(at);
        }
        self.free.push(s as u32);
        self.items[s].take()
    }
    /// Reuse the per-slot reference marks as an inverse index. Collect the
    /// result in the original order before swaps can change it. Each swap
    /// updates only the former last entry, even when it too will be removed.
    fn remove_unused(&mut self, mut positions: Vec<u32>, removed: &mut Vec<u64>) {
        let first = removed.len();
        for (at, &slot) in self.order.iter().enumerate() {
            let s = slot as usize;
            if positions[s] == 0 {
                removed.push(mk(self.kind, s, self.gens[s]));
            }
            positions[s] = at as u32;
        }
        for &id in &removed[first..] {
            self.remove_indexed(id, &mut positions);
        }
    }
    /// Swap-remove with a caller-owned inverse of order. The returned index
    /// is where the old tail moved, or the new length for a tail removal.
    fn remove_indexed(&mut self, id: u64, positions: &mut [u32]) -> Option<(usize, T)> {
        let s = self.slot(id)?;
        let at = positions[s] as usize;
        let value = self.remove_slot(s, Some(at))?;
        if let Some(&moved) = self.order.get(at) {
            positions[moved as usize] = at as u32;
        }
        Some((at, value))
    }
    pub(super) fn len(&self) -> usize {
        self.order.len()
    }
    fn ordered_ids(&self) -> impl ExactSizeIterator<Item = u64> + '_ {
        self.order.iter().map(|&s| mk(self.kind, s as usize, self.gens[s as usize]))
    }

    pub fn ids(&self) -> Vec<u64> {
        self.ordered_ids().collect()
    }
    pub fn iter(&self) -> impl Iterator<Item = (u64, &T)> {
        self.order.iter().filter_map(move |&s| {
            let s = s as usize;
            self.items[s].as_ref().map(|v| (mk(self.kind, s, self.gens[s]), v))
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Vertex {
    pub p: Vec3,
}

// Working copies write positions independently, while inherited corner
// defaults and skinning stay shared until either copy edits them.
#[derive(Clone, Debug, Default)]
struct VertexBindings {
    // Zero is an invalid ID, so absence needs no extra tag per channel.
    dflt: [Option<NonZeroU64>; 3],
    // A vertex's ordered bone IDs and their stored byte weights move
    // together, including repeated IDs and zero-weight entries.
    influences: Vec<(u64, u8)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Normal {
    v: Vec3,
    auto: bool,
}

#[derive(Clone, Debug)]
pub struct Face {
    pub v: Vec<u64>,
    pub n: Vec<u64>,
    pub uv: Vec<u64>,
    pub c: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct Bone {
    name: String,
    cf: Xform,
    parent: u64,
    virt: bool,
}

/// What changed since the renderer last copied the mesh (kept only while
/// a MeshPart shows it, `Mesh::live`): value edits by id, or `layout` for
/// anything that changes which corners exist or which ids they use.
#[derive(Clone, Debug, Default)]
pub struct Journal {
    pub layout: bool,
    pub verts: Vec<u64>,
    pub normals: Vec<u64>,
    pub uvs: Vec<u64>,
    pub colors: Vec<u64>,
}

impl Journal {
    pub fn is_empty(&self) -> bool {
        !self.layout && self.verts.is_empty() && self.normals.is_empty() && self.uvs.is_empty() && self.colors.is_empty()
    }
}

#[path = "editable_pairs.rs"]
mod pairs;

#[path = "editable_batch.rs"]
mod batch;

/// One weak hint per family of object copies. The generated asset is
/// still owned and retired by its own ID. A hit shares only its bytes.
#[derive(Debug)]
struct Publication {
    layout: std::cell::OnceCell<Option<pairs::Layout>>,
    positions: std::cell::OnceCell<Box<[PositionSpan]>>,
    faces: Weak<Slab<Face>>,
    normals: Weak<Slab<Normal>>,
    uvs: Weak<Slab<Vec2>>,
    colors: Weak<Slab<([f32; 3], f32)>>,
    bytes: Weak<Vec<u8>>,
    /// Start at the last differing face when comparing related copies.
    first: usize,
    lo: Vec3,
    hi: Vec3,
}

#[derive(Clone, Debug)]
pub struct Mesh {
    copies: std::cell::OnceCell<Arc<Mutex<Option<Publication>>>>,
    pub n: u64,
    pub gen: u64,
    pub fixed: bool,
    /// WrapDeformer results do not receive AssetService's Edit exception.
    pub(super) fixed_in_edit: bool,
    /// A MeshPart draws it (CreateMeshPartAsync): edits go in `journal`.
    pub live: bool,
    pub journal: Journal,
    pub verts: Slab<Vertex>,
    bindings: Lent<Vec<VertexBindings>>,
    pub normals: Lent<Slab<Normal>>,
    pub uvs: Lent<Slab<Vec2>>,
    pub colors: Lent<Slab<([f32; 3], f32)>>,
    /// Copies usually change positions and colours, keeping these
    /// corner bindings. A topology edit detaches the writing copy.
    pub faces: Lent<Slab<Face>>,
    bones: Slab<Bone>,
    /// FacsActionUnit value → (bone, cframe) pairs.
    facs: BTreeMap<u32, Vec<(u64, Xform)>>,
    /// Sorted FacsActionUnit values (2 or 3) → pose.
    correctives: Vec<(Vec<u32>, Vec<(u64, Xform)>)>,
    /// Vertex → the faces using it, in face order (`vertex_corners`: one
    /// GetVertexColors per vertex of a 7000-face mesh was 0.3 s). Built when
    /// asked for; dropped by every call that can change a face (`call`).
    vert_faces: batch::Adjacency,
    /// (face, vertex) → when that corner was made or last given another
    /// attribute: a vertex's faces list the latest first, and its next new
    /// face takes the latest one's values (REE editable_mesh_vertex_batch
    /// "touch-*": "which edits bring a face's corner to the front of its
    /// vertex's faces"). A corner of a loaded mesh has none (0).
    corner_stamps: Lent<rustc_hash::FxHashMap<(u64, u64), u64>>,
    pub(super) corner_clock: u64,
}

/// sin² of the angle at `p` between `a - p` and `b - p`: a corner's weight
/// in an automatic normal (Studio 0.747: a 45° or 135° corner counts half a
/// right angle, 30° a quarter, whatever the edge lengths).
pub fn corner_weight(p: Vec3, a: Vec3, b: Vec3) -> f32 {
    let (e1, e2) = (a - p, b - p);
    let d = e1.length_squared() * e2.length_squared();
    if d <= 0.0 {
        return 0.0;
    }
    e1.cross(e2).length_squared() / d
}

/// Vertex positions of a zero-area triangle that centres the box on `centre`.
fn padding(lo: Vec3, hi: Vec3, centre: Vec3) -> [Vec3; 3] {
    let (a, b) = (centre * 2.0 - lo, centre * 2.0 - hi);
    [a, b, b]
}

/// Adds a zero-area triangle so the corners' bounds centre on `centre`.
fn pad_about(corners: &mut Vec<(Vec3, Vec3, Vec2, [f32; 4])>, centre: Option<Vec3>) -> bool {
    let Some(c) = centre else { return false };
    if corners.is_empty() {
        return false;
    }
    let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
    for k in corners.iter() {
        lo = lo.min(k.0);
        hi = hi.max(k.0);
    }
    corners.reserve_exact(3);
    for p in padding(lo, hi, c) {
        corners.push((p, Vec3::Y, Vec2::ZERO, [1.0; 4]));
    }
    true
}

impl Default for Mesh {
    fn default() -> Self {
        Mesh {
            copies: Default::default(),
            n: 0,
            gen: 0,
            fixed: false,
            fixed_in_edit: false,
            live: false,
            journal: Journal::default(),
            verts: Slab::new(K_VERTEX),
            bindings: Lent::default(),
            normals: Slab::new(K_NORMAL).into(),
            uvs: Slab::new(K_UV).into(),
            colors: Slab::new(K_COLOR).into(),
            faces: Slab::new(K_FACE).into(),
            bones: Slab::new(K_BONE),
            vert_faces: Default::default(),
            facs: BTreeMap::new(),
            correctives: Vec::new(),
            corner_stamps: Lent::default(),
            corner_clock: 0,
        }
    }
}

/// Studio's id error: the wrong kind, or not an id at all.
fn want(id: f64, kind: u64) -> mlua::Error {
    if id == 0.0 {
        return rt_err("Invalid id");
    }
    // (NaN is no id at all: REE editable_mesh_vertex_batch
    // "vertex-attributes-nan ... received value that doesn't appear to be an id")
    if id.is_nan() {
        return rt_err(format!(
            "Unexpected EditableMesh id type. Expected {} id, received value that doesn't appear to be an id",
            kind_name(kind)
        ));
    }
    if id < 0.0 || !id.is_finite() {
        return rt_err(format!(
            "Unexpected EditableMesh id type. Expected {} id, received Unknown id",
            kind_name(kind)
        ));
    }
    let raw = id as u64;
    let raw_kind = (raw >> 32) % 8;
    let low = raw & 0xffff_ffff;
    if raw_kind == 7 {
        return rt_err(format!(
            "Unexpected EditableMesh id type. Expected {} id, received Unknown id",
            kind_name(kind)
        ));
    }
    if raw_kind == kind && low == 0 {
        return rt_err("Invalid id");
    }
    match parse(id) {
        Some((k, _, _)) if k != kind => rt_err(format!(
            "Unexpected EditableMesh id type. Expected {} id, received {} id",
            kind_name(kind),
            kind_name(k)
        )),
        Some(_) => rt_err("Invalid id"),
        None => rt_err(format!(
            "Unexpected EditableMesh id type. Expected {} id, received value that doesn't appear to be an id",
            kind_name(kind)
        )),
    }
}

/// `want` for RemoveFace / BatchRemove, where a zero (or a word, or a hole
/// in the list) is no id at all (REE editable_mesh_vertex_batch "remove-zero",
/// "remove-word", "remove-hole", "single-remove-face-zero ... received value
/// that doesn't appear to be an id").
fn want_removable(id: f64, kind: u64) -> mlua::Error {
    if id == 0.0 {
        return want(f64::NAN, kind);
    }
    // (a face id's slot 0 is a face that is not there: REE
    // editable_mesh_vertex_batch "remove-index-zero ok string:Invalid faceId")
    let raw = id as u64;
    if id >= 1.0 && (raw >> 32) % 8 == kind && raw & 0xffff_ffff == 0 {
        return rt_err("Invalid faceId");
    }
    want(id, kind)
}

// AssetService preserves FixedSize in Edit but sets a separate Edit bypass.
fn check_fixed(lua: &Lua, m: &Mesh) -> mlua::Result<()> {
    if m.fixed && (m.fixed_in_edit || world(lua)?.mode != RunMode::Edit) {
        return Err(rt_err(
            "EditableMesh is fixed-size, adding or removing elements is not allowed in-experience",
        ));
    }
    Ok(())
}

fn second_diagonal(p: [Vec3; 4]) -> bool {
    (p[1] - p[3]).length_squared() < (p[0] - p[2]).length_squared()
}

/// Already-triangulated snapshots can read faces directly in their original
/// order. Polygons still need diagonal selection and per-face weighting.
enum SnapshotFaces<'a> {
    Direct(usize, Vec<Vec3>),
    General(Vec<(u64, &'a Face, [usize; 3])>, HashMap<u64, Vec3>),
}

impl SnapshotFaces<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Direct(count, _) => *count,
            Self::General(faces, _) => faces.len(),
        }
    }
}

#[inline]
fn file_color(c: [f32; 4]) -> [u8; 4] {
    // The float-to-byte cast saturates and maps NaN to zero. Treat the
    // first bin separately because 0.5.next_down() + 0.5 rounds to 1.
    let scaled = glam::Vec4::from_array(c) * 255.0;
    let half = glam::Vec4::splat(0.5);
    glam::Vec4::select(scaled.cmplt(half), glam::Vec4::ZERO, scaled + half)
        .to_array().map(|x| x as u8)
}

#[inline]
fn write_vertex(out: &mut Vec<u8>, p: Vec3, n: Vec3, uv: Vec2, c: [f32; 4]) {
    out.extend_from_slice(vertex_bytes(p, n, uv, c).as_flattened());
}

#[inline]
fn vertex_bytes(p: Vec3, n: Vec3, uv: Vec2, c: [f32; 4]) -> [[u8; 4]; VERTEX as usize / 4] {
    [
        p.x.to_le_bytes(), p.y.to_le_bytes(), p.z.to_le_bytes(),
        n.x.to_le_bytes(), n.y.to_le_bytes(), n.z.to_le_bytes(),
        uv.x.to_le_bytes(), uv.y.to_le_bytes(), 0.0f32.to_le_bytes(),
        file_color(c),
    ]
}

const VERSION: &[u8] = b"version 2.00\n";
const HEADER: u16 = 12;
const VERTEX: u8 = 40;
const FACE: u8 = 12;

/// Consecutive slots with the same generation and exact position in a
/// verified publication. The corner index points into the weak file.
#[derive(Debug)]
struct PositionSpan {
    start: u32,
    end: u32,
    generation: u32,
    corner: u32,
}

impl Publication {
    // Called only after the full comparison has established that each
    // face is triangular and each referenced ID is valid. Any one of a
    // vertex's corners is then a complete witness for that vertex.
    fn position_spans(mesh: &Mesh, file: &[u8]) -> Box<[PositionSpan]> {
        let mut refs = vec![None; mesh.verts.items.len()];
        for (index, &id) in mesh.faces.iter().flat_map(|(_, f)| &f.v).enumerate() {
            refs[id as u32 as usize - 1] = std::num::NonZeroU32::new(index as u32 + 1);
        }
        let mut spans: Vec<PositionSpan> = Vec::new();
        for (index, reference) in refs.into_iter().enumerate() {
            let Some(reference) = reference else { continue };
            let corner = reference.get() - 1;
            let generation = mesh.verts.gens[index];
            let start = index as u32;
            if let Some(previous) = spans.last_mut() {
                if previous.end == start && previous.generation == generation
                    && Self::xyz(file, previous.corner) == Self::xyz(file, corner)
                {
                    previous.end += 1;
                    continue;
                }
            }
            spans.push(PositionSpan { start, end: start + 1, generation, corner });
        }
        spans.into_boxed_slice()
    }

    #[inline]
    fn xyz(file: &[u8], corner: u32) -> &[u8] {
        &file[corner as usize * VERTEX as usize..][..size_of::<[f32; 3]>()]
    }

    fn reuse(&self, mesh: &Mesh, first: &mut usize) -> Option<Arc<Vec<u8>>> {
        if !self.same_layout(mesh) || !std::ptr::eq(self.colors.as_ptr(), &*mesh.colors) {
            return None;
        }
        // An unpadded 2.00 file with one triangle per face has no skips
        // when every face is triangular. Compare every position bit in
        // face order, including signed zero. Normals then depend only on
        // these positions and the common immutable corner attributes.
        let bytes = self.bytes.upgrade()?;
        let head = VERSION.len() + HEADER as usize;
        let stride = VERTEX as usize;
        let faces = bytes[head..].chunks_exact(3 * stride + FACE as usize);
        if faces.len() != mesh.faces.len() || !faces.remainder().is_empty() {
            return None;
        }
        if let Some(spans) = self.positions.get() {
            for span in spans {
                let range = span.start as usize..span.end as usize;
                let expected = Self::xyz(&bytes[head..], span.corner);
                if mesh.verts.gens.get(range.clone())?.iter().any(|&g| g != span.generation)
                    || mesh.verts.items.get(range)?.iter().any(|v| v.as_ref().is_none_or(|v|
                        v.p.to_array().map(f32::to_le_bytes).as_flattened() != expected))
                {
                    *first = span.corner as usize / 3;
                    return None;
                }
            }
            return Some(bytes);
        }
        // Start where related poses last differed. Sparse animation
        // can then reject early, even for a joint late in the file.
        // A hit still requires a complete pass over both ranges.
        let order = &mesh.faces.order;
        for (offset, slots) in [(self.first, &order[self.first..]), (0, &order[..self.first])] {
            let mut corners = bytes[head + offset * 3 * stride..].chunks_exact(stride);
            for (index, &slot) in slots.iter().enumerate() {
                let face = mesh.faces.items[slot as usize].as_ref()?;
                if face.v.len() != 3 { return None; }
                for &id in &face.v {
                    let p = mesh.pos(id)?;
                    if &corners.next()?[..size_of::<[f32; 3]>()] != p.to_array().map(f32::to_le_bytes).as_flattened() {
                        *first = offset + index;
                        return None;
                    }
                }
            }
        }
        self.positions.get_or_init(|| Self::position_spans(mesh, &bytes[head..]));
        Some(bytes)
    }
}

impl Mesh {
    /// An object copy preserves every published ID and corner ordering,
    /// but has no viewer or pending edits until it acquires its own part.
    /// Copying a nonempty journal would suppress its first change notice.
    pub(super) fn copy_asset(&self, fixed: bool) -> Self {
        Self {
            copies: self.copies.get_or_init(Default::default).clone().into(),
            n: 0, gen: 0, fixed, fixed_in_edit: false, live: false, journal: Journal::default(),
            verts: self.verts.clone(), bindings: self.bindings.clone(),
            normals: self.normals.clone(), uvs: self.uvs.clone(),
            colors: self.colors.clone(), faces: self.faces.clone(), bones: self.bones.clone(),
            facs: self.facs.clone(), correctives: self.correctives.clone(),
            vert_faces: Default::default(), corner_stamps: self.corner_stamps.clone(),
            corner_clock: self.corner_clock,
        }
    }

    /// WrapDeformer returns a position-welded triangle mesh in first-use
    /// order. Keep the source's per-corner UV, color and normal seams.
    pub(super) fn wrap_result(&self) -> mlua::Result<Mesh> {
        // A fixed output pays per triangle. Copy only referenced attributes,
        // never the source's potentially large unused slabs.
        fn copy<T: Copy>(
            src: &Slab<T>, dst: &mut Slab<T>, ids: &mut HashMap<u64, u64>, attrs: &[u64], corners: [usize; 3],
        ) -> Vec<u64> {
            corners.into_iter().filter_map(|i| {
                let key = *attrs.get(i)?;
                let value = *src.get(key)?;
                Some(*ids.entry(key).or_insert_with(|| dst.add(value)))
            }).collect()
        }
        let mut result = Mesh { fixed: true, fixed_in_edit: true, ..Default::default() };
        let (mut normals, mut uvs, mut colors) = (HashMap::new(), HashMap::new(), HashMap::new());
        let mut by_position = HashMap::new();
        for (_, face, corners) in self.tris() {
            let mut ids = Vec::with_capacity(3);
            for i in corners {
                let p = self.pos(face.v[i]).ok_or_else(|| rt_err("Failed to create EditableMesh from deformed mesh"))?;
                ids.push(*by_position.entry(p.to_array().map(f32::to_bits)).or_insert_with(|| result.add_vertex(p)));
            }
            let n = copy(&self.normals, &mut result.normals, &mut normals, &face.n, corners);
            let uv = copy(&self.uvs, &mut result.uvs, &mut uvs, &face.uv, corners);
            let c = copy(&self.colors, &mut result.colors, &mut colors, &face.c, corners);
            result.faces.add(Face { v: ids, n, uv, c });
        }
        Ok(result)
    }

    /// Only for unpublished snapshots. No renderer or cage edits to queue.
    pub(super) fn set_wrap_positions(&mut self, points: &[Vec3], offset: Vec3) {
        for (&slot, &p) in self.verts.order.iter().zip(points) {
            if let Some(v) = &mut self.verts.items[slot as usize] {
                v.p = p + offset;
            }
        }
    }

    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut it = self.verts.iter().map(|(_, v)| v.p);
        let first = it.next()?;
        Some(it.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
    }

    pub fn pos(&self, id: u64) -> Option<Vec3> {
        self.verts.get(id).map(|v| v.p)
    }

    fn face_normal(&self, f: &Face) -> Vec3 {
        let p: Vec<Vec3> = f.v.iter().filter_map(|v| self.pos(*v)).collect();
        if p.len() < 3 {
            return Vec3::ZERO;
        }
        let mut n = Vec3::ZERO;
        for i in 1..p.len() - 1 {
            n += (p[i] - p[0]).cross(p[i + 1] - p[0]);
        }
        n
    }

    /// A normal's value: an automatic one is the sum of the unit normals
    /// of the faces that use it, each weighted by sin² of the face's angle
    /// at the corner that uses it (`corner_weight`).
    pub fn normal_value(&self, id: u64) -> Option<Vec3> {
        let n = self.normals.get(id)?;
        if !n.auto {
            return Some(n.v);
        }
        let mut s = Vec3::ZERO;
        for (_, f) in self.faces.iter() {
            if !f.n.contains(&id) {
                continue;
            }
            let fnm = self.face_normal(f).normalize_or_zero();
            for (i, n) in f.n.iter().enumerate() {
                if *n == id {
                    s += fnm * self.face_corner_weight(f, i);
                }
            }
        }
        Some(s.normalize_or_zero())
    }

    fn face_corner_weight(&self, f: &Face, i: usize) -> f32 {
        let k = f.v.len();
        let (Some(p), Some(a), Some(b)) =
            (self.pos(f.v[i]), self.pos(f.v[(i + 1) % k]), self.pos(f.v[(i + k - 1) % k]))
        else {
            return 0.0;
        };
        corner_weight(p, a, b)
    }

    /// Every automatic normal's value in one pass over the faces (the
    /// per-normal `normal_value` walked every face for each corner:
    /// quadratic, ~4 ms for a 650-triangle snapshot).
    pub fn auto_normals(&self) -> HashMap<u64, Vec3> {
        let mut out: HashMap<u64, Vec3> = HashMap::new();
        for (_, f) in self.faces.iter() {
            if !f.n.iter().any(|n| self.normals.get(*n).is_some_and(|n| n.auto)) {
                continue;
            }
            let fnm = self.face_normal(f).normalize_or_zero();
            for (i, n) in f.n.iter().enumerate() {
                if self.normals.get(*n).is_some_and(|n| n.auto) {
                    *out.entry(*n).or_insert(Vec3::ZERO) += fnm * self.face_corner_weight(f, i);
                }
            }
        }
        for v in out.values_mut() {
            *v = v.normalize_or_zero();
        }
        out
    }

    /// Whether normal `id` is automatic.
    pub fn normal_is_auto(&self, id: u64) -> bool {
        self.normals.get(id).is_some_and(|n| n.auto)
    }

    /// An explicit normal's value (None: automatic or gone).
    pub fn normal_set(&self, id: u64) -> Option<Vec3> {
        self.normals.get(id).filter(|n| !n.auto).map(|n| n.v)
    }

    /// Triangles as (face id, [corner index; 3]) (quads split along shorter diagonal).
    pub fn tris(&self) -> Vec<(u64, &Face, [usize; 3])> {
        let mut out = Vec::new();
        for (id, f) in self.faces.iter() {
            if f.v.len() == 4 {
                let p = |i: usize| self.pos(f.v[i]).unwrap_or(Vec3::ZERO);
                if second_diagonal([p(0), p(1), p(2), p(3)]) {
                    out.push((id, f, [1, 2, 3]));
                    out.push((id, f, [3, 0, 1]));
                } else {
                    out.push((id, f, [0, 1, 2]));
                    out.push((id, f, [2, 3, 0]));
                }
            } else if f.v.len() >= 3 {
                out.push((id, f, [0, 1, 2]));
            }
        }
        out
    }

    /// Query triangles (FindClosestPointOnSurface, RaycastLocal): quad fan from
    /// shorter diagonal start (adapted from `roblox-engine-emulator` `src/meshes.rs`).
    fn query_tris(&self) -> Vec<(u64, &Face, [usize; 3])> {
        let mut out = Vec::new();
        for (id, f) in self.faces.iter() {
            if f.v.len() == 4 {
                let p = |i: usize| self.pos(f.v[i]).unwrap_or(Vec3::ZERO);
                if second_diagonal([p(0), p(1), p(2), p(3)]) {
                    out.push((id, f, [1, 2, 3]));
                    out.push((id, f, [1, 3, 0]));
                } else {
                    out.push((id, f, [0, 1, 2]));
                    out.push((id, f, [0, 2, 3]));
                }
            } else if f.v.len() >= 3 {
                out.push((id, f, [0, 1, 2]));
            }
        }
        out
    }

    fn remove_unused(&mut self) -> Vec<u64> {
        let mut verts = vec![0; self.verts.items.len()];
        let mut normals = vec![0; self.normals.items.len()];
        let mut colors = vec![0; self.colors.items.len()];
        let mut uvs = vec![0; self.uvs.items.len()];
        for (_, f) in self.faces.iter() {
            for &id in f.v.iter().chain(&f.n).chain(&f.uv).chain(&f.c) {
                let Some((kind, slot, gen)) = unpack_id(id) else { continue };
                let (gens, used) = match kind {
                    K_VERTEX => (&self.verts.gens, &mut verts),
                    K_NORMAL => (&self.normals.gens, &mut normals),
                    K_COLOR => (&self.colors.gens, &mut colors),
                    K_UV => (&self.uvs.gens, &mut uvs),
                    _ => continue,
                };
                if gens.get(slot) == Some(&gen) {
                    used[slot] = 1;
                }
            }
        }
        let mut removed = Vec::new();
        self.verts.remove_unused(verts, &mut removed);
        if !removed.is_empty() {
            let bindings = &mut *self.bindings;
            for &id in &removed {
                if let Some((_, slot, _)) = unpack_id(id) {
                    bindings[slot] = VertexBindings::default();
                }
            }
        }
        self.normals.remove_unused(normals, &mut removed);
        self.colors.remove_unused(colors, &mut removed);
        self.uvs.remove_unused(uvs, &mut removed);
        removed
    }

    fn binding(&self, id: u64) -> Option<&VertexBindings> {
        self.bindings.get(self.verts.slot(id)?)
    }

    fn binding_mut(&mut self, id: u64) -> Option<&mut VertexBindings> {
        let slot = self.verts.slot(id)?;
        self.bindings.get_mut(slot)
    }

    // The three channels allocate independently in vertex order. Resolve
    // the vertex once and detach its bindings only if a default changed.
    fn vertex_defaults(&mut self, vertex: u64) -> [u64; 3] {
        let slot = self.verts.slot(vertex);
        let prior = slot.map(|s| self.bindings[s].dflt).unwrap_or([None; 3]);
        let [n, uv, c] = prior.map(|id| id.map(NonZeroU64::get));
        let ids = [
            n.filter(|&id| self.normals.get(id).is_some())
                .unwrap_or_else(|| self.normals.add(Normal { v: Vec3::ZERO, auto: true })),
            uv.filter(|&id| self.uvs.get(id).is_some()).unwrap_or_else(|| self.uvs.add(Vec2::ZERO)),
            c.filter(|&id| self.colors.get(id).is_some()).unwrap_or_else(|| self.colors.add(([1.0; 3], 1.0))),
        ];
        if let Some(slot) = slot {
            let next = ids.map(NonZeroU64::new);
            if prior != next {
                self.bindings[slot].dflt = next;
            }
        }
        ids
    }

    /// After a face goes, each of its vertices gives its next face the values
    /// of its newest remaining face, or new ones when none is left, the old
    /// ones staying until RemoveUnused (REE editable_mesh_batch "removed-face
    /// ok 6v 6n 6u 6c 1f ... n{2:4,2:5,2:6}"; editable_mesh_vertex_batch
    /// "reuse-one ... n{2:1,2:3,2:7}").
    fn forget_unused_defaults(&mut self, fid: u64, vs: &[u64]) {
        for v in vs {
            self.corner_stamps.remove(&(fid, *v));
        }
        for v in vs {
            let latest = self.vertex_corners_latest(*v).first().copied();
            self.set_vertex_defaults(*v, latest);
        }
    }

    fn set_vertex_defaults(&mut self, v: u64, latest: Option<(u64, usize)>) {
        let dflt = match latest.and_then(|(fid, k)| self.faces.get(fid).map(|f| (f, k))) {
            Some((f, k)) => [f.n[k], f.uv[k], f.c[k]].map(NonZeroU64::new),
            None => [None; 3],
        };
        if let Some(x) = self.binding_mut(v) {
            x.dflt = dflt;
        }
    }

    /// Recompute each affected vertex once. Its final defaults come from
    /// its last incident removal, when all its surviving faces were present.
    fn batch_remove(&mut self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        let mut positions = vec![0; self.faces.items.len()];
        for (rank, &slot) in self.faces.order.iter().enumerate() {
            positions[slot as usize] = rank as u32;
        }
        let mut prior = vec![0; self.faces.order.len()];
        // A nonzero entry points to a touched vertex (one-based). Store
        // the vertex id, face count at last touch and winning corner.
        let mut touched = vec![0u32; self.verts.items.len()];
        let mut affected = Vec::new();
        for &fid in ids {
            let Some((at, f)) = self.faces.remove_indexed(fid, &mut positions) else { continue };
            let remaining = self.faces.order.len();
            // The former last rank is the new length. Older links stay in
            // the discarded suffix when the same face moves again.
            if at < remaining {
                prior[at] = remaining as u32;
            }
            for v in f.v {
                self.corner_stamps.remove(&(fid, v));
                let Some(s) = self.verts.slot(v) else { continue };
                if touched[s] == 0 {
                    affected.push((v, remaining, None));
                    touched[s] = affected.len() as u32;
                } else {
                    affected[touched[s] as usize - 1].1 = remaining;
                }
            }
        }
        // Unstamped corners tie by face rank. Undo later swaps for that
        // vertex. Each chain belongs to one survivor. A strict comparison
        // keeps the first corner if the vertex occurs twice in a face.
        for (rank, (fid, f)) in self.faces.iter().enumerate() {
            for (k, &v) in f.v.iter().enumerate() {
                let Some((_, slot, _)) = unpack_id(v) else { continue };
                let Some(i) = touched.get(slot).and_then(|n| n.checked_sub(1)) else { continue };
                let (vertex, remaining, best) = &mut affected[i as usize];
                if *vertex != v {
                    continue;
                }
                let mut then = rank;
                while prior[then] != 0 && (prior[then] as usize) < *remaining {
                    then = prior[then] as usize;
                }
                let stamp = self.corner_stamps.get(&(fid, v)).copied().unwrap_or(0);
                if best.is_none_or(|(t, r, _, _)| (stamp, then) > (t, r)) {
                    *best = Some((stamp, then, fid, k));
                }
            }
        }
        for (v, _, best) in affected {
            self.set_vertex_defaults(v, best.map(|(_, _, fid, k)| (fid, k)));
        }
    }

    /// `v`'s corners as (face, corner), the latest made or changed first
    /// (`corner_stamps`; equal stamps: the newer face first).
    fn vertex_corners_latest(&self, v: u64) -> Vec<(u64, usize)> {
        let mut out: Vec<(u64, usize, u64, usize)> = Vec::new();
        let mut take = |rank: usize, fid: u64, f: &Face| {
            for (k, x) in f.v.iter().enumerate() {
                if *x == v {
                    out.push((self.corner_stamps.get(&(fid, v)).copied().unwrap_or(0), rank, fid, k));
                }
            }
        };
        match self.vert_faces.built.get() {
            // (in face order as well, so a place in it ranks as in the list)
            Some(around) => {
                for (rank, &fid) in self.verts.slot(v).map_or(&[][..], |s| around.of(s)).iter().enumerate() {
                    if let Some(f) = self.faces.get(fid) {
                        take(rank, fid, f);
                    }
                }
            }
            None => self.faces.iter().enumerate().for_each(|(rank, (fid, f))| take(rank, fid, f)),
        }
        out.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
        out.into_iter().map(|(_, _, fid, k)| (fid, k)).collect()
    }

    fn stamp_corner(&mut self, fid: u64, v: u64) {
        self.corner_clock += 1;
        self.corner_stamps.insert((fid, v), self.corner_clock);
    }

    fn stamp_face(&mut self, fid: u64) {
        let vs = self.faces.get(fid).map(|f| f.v.clone()).unwrap_or_default();
        for v in vs {
            self.stamp_corner(fid, v);
        }
    }

    /// Sets corner `k` of face `fid` (`which`: normal 0, UV 1, colour 2);
    /// the corner's vertex gives its next new face that value, and a new
    /// value brings the face to the front of the vertex's faces (REE
    /// editable_mesh_batch "set-normal ... n{2:4,2:3,2:5}", "newest-face",
    /// "set-uv-color"; editable_mesh_vertex_batch "set-then-triangle",
    /// "touch-normals", "touch-normals-same").
    fn set_corner(&mut self, fid: u64, k: usize, which: usize, id: u64) {
        let Some(f) = self.faces.get_mut(fid) else { return };
        let list = corner_list_mut(f, which);
        let changed = list[k] != id;
        list[k] = id;
        let v = f.v[k];
        if let Some(x) = self.binding_mut(v) {
            x.dflt[which] = NonZeroU64::new(id);
        }
        if changed {
            self.stamp_corner(fid, v);
        }
    }

    pub fn add_face(&mut self, vs: &[u64]) -> mlua::Result<u64> {
        for v in vs {
            if self.verts.get(*v).is_none() {
                return Err(want(*v as f64, K_VERTEX));
            }
        }
        let face = self.build_face_data(vs);
        let fid = self.faces.add(face);
        self.stamp_face(fid);
        Ok(fid)
    }
    fn build_face_data(&mut self, vs: &[u64]) -> Face {
        let mut n = Vec::with_capacity(vs.len());
        let mut uv = Vec::with_capacity(vs.len());
        let mut c = Vec::with_capacity(vs.len());
        for &v in vs {
            let [normal, texture, color] = self.vertex_defaults(v);
            n.push(normal);
            uv.push(texture);
            c.push(color);
        }
        Face { v: vs.to_vec(), n, uv, c }
    }

    pub fn add_vertex(&mut self, p: Vec3) -> u64 {
        let (id, slot) = self.verts.insert(Vertex { p });
        if slot == self.bindings.len() {
            self.bindings.push(VertexBindings::default());
        } else {
            self.bindings[slot] = VertexBindings::default();
        }
        id
    }

    pub fn add_normal(&mut self, v: Option<Vec3>) -> u64 {
        self.normals.add(Normal { v: v.unwrap_or(Vec3::ZERO), auto: v.is_none() })
    }

    pub fn add_uv(&mut self, v: Vec2) -> u64 {
        self.uvs.add(v)
    }

    pub fn add_color(&mut self, c: [f32; 3], a: f32) -> u64 {
        self.colors.add((c.map(color_channel), color_channel(a)))
    }

    /// Positions, normals, uvs and colours as triangle corners (for the
    /// renderer snapshot and CSG).
    pub fn corners(&self) -> Vec<(Vec3, Vec3, Vec2, [f32; 4])> {
        let tris = self.snapshot_faces();
        let mut out = Vec::with_capacity(tris.len() * 3);
        self.visit_corners(tris, |p, n, uv, c| out.push((p, n, uv, c)));
        out
    }

    fn snapshot_faces(&self) -> SnapshotFaces<'_> {
        let count = self.faces.order.len();
        // A dense sum array should never need more entries than corners.
        // Keep the original referenced-ID map for sparse normal storage.
        if self.normals.items.len() > count * 3 || self.faces.iter().any(|(_, f)| f.v.len() != 3 || f.n.len() > 3) {
            return SnapshotFaces::General(self.tris(), self.auto_normals());
        }
        if !self.normals.items.iter().any(|n| n.is_some_and(|n| n.auto)) {
            return SnapshotFaces::Direct(count, Vec::new());
        }
        let mut sums = vec![Vec3::ZERO; self.normals.items.len()];
        for (_, f) in self.faces.iter() {
            let (Some(a), Some(b), Some(c)) = (self.pos(f.v[0]), self.pos(f.v[1]), self.pos(f.v[2])) else {
                // Missing positions contribute zero weight to a triangle.
                continue;
            };
            if a == b && b == c && a.is_finite() {
                continue;
            }
            let mut indices = [None; 3];
            for (i, &id) in f.n.iter().enumerate() {
                let Some(slot) = self.normals.slot(id) else { continue };
                if self.normals.items[slot].is_some_and(|n| n.auto) {
                    indices[i] = Some(slot);
                }
            }
            if indices == [None; 3] { continue; }
            // Match face_normal's initial +0 and the exact accumulation
            // order in auto_normals, including repeated IDs on one face.
            let normal = (Vec3::ZERO + (b - a).cross(c - a)).normalize_or_zero();
            let p = [a, b, c];
            for (i, slot) in indices.into_iter().enumerate() {
                if let Some(slot) = slot {
                    sums[slot] += normal * corner_weight(p[i], p[(i + 1) % 3], p[(i + 2) % 3]);
                }
            }
        }
        for n in &mut sums { *n = n.normalize_or_zero(); }
        SnapshotFaces::Direct(count, sums)
    }

    /// Use the same corner order and fallbacks for files, CSG and rendering.
    fn visit_corners(&self, tris: SnapshotFaces<'_>, mut emit: impl FnMut(Vec3, Vec3, Vec2, [f32; 4])) {
        let value = |id: u64| match &tris {
            SnapshotFaces::Direct(_, sums) => {
                let slot = self.normals.slot(id)?;
                let n = self.normals.items[slot]?;
                Some(if n.auto { sums[slot] } else { n.v })
            }
            SnapshotFaces::General(_, auto) => auto.get(&id).copied().or_else(|| self.normal_set(id)),
        };
        let mut visit = |f: &Face, k: [usize; 3]| {
            let [Some(a), Some(b), Some(c)] = k.map(|i| self.pos(f.v[i])) else { return };
            let p = [a, b, c];
            let mut flat = None;
            for (j, &i) in k.iter().enumerate() {
                let n = f.n.get(i).and_then(|n| value(*n)).filter(|n| n.length_squared() > 1e-12)
                    .unwrap_or_else(|| *flat.get_or_insert_with(|| (b - a).cross(c - a).normalize_or_zero()));
                let uv = f.uv.get(i).and_then(|u| self.uvs.get(*u).copied()).unwrap_or(Vec2::ZERO);
                let c = f.c.get(i).and_then(|c| self.colors.get(*c).copied()).unwrap_or(([1.0; 3], 1.0));
                emit(p[j], n, uv, [c.0[0], c.0[1], c.0[2], c.1]);
            }
        };
        match &tris {
            SnapshotFaces::Direct(..) => {
                for (_, f) in self.faces.iter() { visit(f, [0, 1, 2]); }
            }
            SnapshotFaces::General(list, _) => {
                for &(_, f, k) in list { visit(f, k); }
            }
        }
    }

    /// SetColor without the generic call path: false when `id` is not one
    /// of its colours (the caller then takes the normal path for the error).
    pub fn set_color_rgb(&mut self, id: f64, rgb: [f32; 3]) -> bool {
        if !matches!(parse(id), Some((K_COLOR, _, _))) {
            return false;
        }
        let Some(x) = self.colors.get_mut(id as u64) else { return false };
        x.0 = rgb.map(color_channel);
        if self.live && !self.journal.layout {
            self.journal.colors.push(id as u64);
        }
        true
    }

    /// Whether it has bones (its snapshot is then a skinned 4.00 mesh).
    pub fn skinned(&self) -> bool {
        self.bones.iter().next().is_some()
    }

    /// The (vertex, normal, UV, colour) ids behind each corner of
    /// `corners()` (same order and skips; u64::MAX where a face has none).
    pub fn corner_ids(&self) -> Vec<[u64; 4]> {
        let mut out = Vec::new();
        for (_, f, k) in self.tris() {
            if k.iter().any(|&i| self.pos(f.v[i]).is_none()) {
                continue;
            }
            let at = |l: &Vec<u64>, i: usize| l.get(i).copied().unwrap_or(u64::MAX);
            out.extend(k.iter().map(|&i| [f.v[i], at(&f.n, i), at(&f.uv, i), at(&f.c, i)]));
        }
        out
    }

    /// A UV's value.
    pub fn uv(&self, id: u64) -> Option<Vec2> {
        self.uvs.get(id).copied()
    }

    /// A colour's value (RGB, alpha).
    pub fn color(&self, id: u64) -> Option<([f32; 3], f32)> {
        self.colors.get(id).copied()
    }

    /// The vertex behind each corner of `corners()` (same order and skips).
    fn corner_vertices(&self) -> Vec<u64> {
        let mut out = Vec::new();
        for (_, f, k) in self.tris() {
            if k.iter().any(|&i| self.pos(f.v[i]).is_none()) {
                continue;
            }
            out.extend(k.iter().map(|&i| f.v[i]));
        }
        out
    }

    /// Whether this EditableMesh has at least one triangle face.
    pub fn has_triangles(&self) -> bool {
        self.faces.iter().any(|(_, f)| f.v.len() >= 3)
    }

    /// The mesh as binary mesh bytes (one vertex per face corner) and its
    /// bounds: 2.00, or with bones a skinned 4.00 (bones in mesh space from
    /// their CFrames, each corner's four largest weights, subsets of at
    /// most 26 bones), which the skinning path (skin.rs) deforms like any
    /// skinned .mesh: Studio's CreateMeshPartAsync part from a boned
    /// EditableMesh is skinned (HasSkinnedMesh true, AUDIT.md (f)).
    pub fn to_mesh_bytes(&self) -> (Vec<u8>, Vec3, Vec3) {
        self.to_mesh_bytes_about(None)
    }

    /// New generations still receive their own asset ID, ownership and
    /// journal. Only identical, unpadded snapshots can share storage.
    pub(super) fn published_bytes(&self) -> (Arc<Vec<u8>>, Vec3, Vec3) {
        let mut first = 0;
        let copies = self.copies.get().filter(|_| !self.skinned());
        if let Some(copies) = copies {
            if let Some(old) = super::lock(copies).as_ref() {
                if let Some(bytes) = old.reuse(self, &mut first) {
                    return (bytes, old.lo, old.hi);
                }
            }
        }
        let (file, lo, hi) = self.to_mesh_bytes();
        let bytes = Arc::new(file);
        if let Some(copies) = copies {
            let mut latest = super::lock(copies);
            let layout = latest.as_mut().filter(|old| old.same_layout(self))
                .map(|old| std::mem::take(&mut old.layout)).unwrap_or_default();
            *latest = Some(Publication {
                layout, positions: Default::default(),
                faces: self.faces.witness(), normals: self.normals.witness(),
                uvs: self.uvs.witness(), colors: self.colors.witness(),
                bytes: Arc::downgrade(&bytes), first, lo, hi,
            });
        }
        (bytes, lo, hi)
    }

    /// A last pose with no new part or bounds. Existing users still
    /// receive the ordinary, unpadded mesh file under their own ID.
    pub(super) fn frozen_bytes(&self) -> Vec<u8> {
        self.paired_snapshot::<false>().unwrap_or_else(|| self.to_mesh_bytes().0)
    }

    pub(super) fn wire_snapshot(&self) -> roblox_editor_core::assets::paired::Generated {
        use roblox_editor_core::assets::paired::Generated;
        self.paired_snapshot::<true>().and_then(Generated::pairs)
            .unwrap_or_else(|| Generated::file(Arc::new(self.to_mesh_bytes().0)))
    }

    /// `to_mesh_bytes`, its bounds centred on `centre` when given (one
    /// zero-area triangle stretches them): a live re-snapshot keeps the
    /// first snapshot's mesh-to-part offset, as Studio's part keeps drawing
    /// the mesh where it was when edits grow its bounds.
    pub fn to_mesh_bytes_about(&self, centre: Option<Vec3>) -> (Vec<u8>, Vec3, Vec3) {
        if self.skinned() {
            return self.to_skinned_bytes(centre);
        }
        // 2.00 stores all corners followed by one index triple per triangle.
        // Reserve both sections together. The generated asset keeps this buffer.
        let tris = self.snapshot_faces();
        let faces = tris.len() + usize::from(centre.is_some());
        let mut out = Vec::with_capacity(VERSION.len() + HEADER as usize + faces * (3 * VERTEX as usize + FACE as usize));
        out.extend_from_slice(VERSION);
        out.extend_from_slice(&HEADER.to_le_bytes());
        out.extend_from_slice(&[VERTEX, FACE]);
        let counts = out.len();
        out.extend_from_slice(&[0; 2 * size_of::<u32>()]);
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let mut corners = 0u32;
        self.visit_corners(tris, |p, n, uv, c| {
            lo = lo.min(p);
            hi = hi.max(p);
            write_vertex(&mut out, p, n, uv, c);
            corners += 1;
        });
        if let Some(c) = centre.filter(|_| corners != 0) {
            for p in padding(lo, hi, c) {
                lo = lo.min(p);
                hi = hi.max(p);
                write_vertex(&mut out, p, Vec3::Y, Vec2::ZERO, [1.0; 4]);
                corners += 1;
            }
        }
        // Missing position IDs skip an entire triangle. Count only written ones.
        let nfaces = corners / 3;
        let split = counts + size_of::<u32>();
        out[counts..split].copy_from_slice(&corners.to_le_bytes());
        out[split..split + size_of::<u32>()].copy_from_slice(&nfaces.to_le_bytes());
        for i in 0..corners {
            out.extend_from_slice(&i.to_le_bytes());
        }
        if nfaces == 0 {
            (lo, hi) = (Vec3::ZERO, Vec3::ZERO);
        }
        (out, lo, hi)
    }

    /// Builds a `roblox_editor_core::mesh::Facs` rig from this mesh's stored FACS
    /// poses and correctives (None when empty).
    pub fn to_facs(&self) -> Option<roblox_editor_core::mesh::Facs> {
        if self.facs.is_empty() && self.correctives.is_empty() {
            return None;
        }
        // Collect referenced bones in mesh bone order.
        let mut ref_bones: HashSet<u64> = HashSet::new();
        for pose in self.facs.values() {
            for (b, _) in pose {
                ref_bones.insert(*b);
            }
        }
        for (_, pose) in &self.correctives {
            for (b, _) in pose {
                ref_bones.insert(*b);
            }
        }
        let mut bone_ids: Vec<u64> = Vec::new();
        let mut bone_names: Vec<String> = Vec::new();
        for (id, b) in self.bones.iter() {
            if ref_bones.contains(&id) {
                bone_ids.push(id);
                bone_names.push(b.name.clone());
            }
        }
        if bone_ids.is_empty() {
            return None;
        }
        let bone_row: HashMap<u64, usize> = bone_ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();

        // Collect all referenced FacsActionUnit enum values in ascending order.
        let mut action_set: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        for (&a, pose) in &self.facs {
            if !pose.is_empty() {
                action_set.insert(a);
            }
        }
        for (acts, pose) in &self.correctives {
            if !pose.is_empty() {
                for &a in acts {
                    action_set.insert(a);
                }
            }
        }
        let mut actions: Vec<u32> = Vec::new();
        let mut controls: Vec<String> = Vec::new();
        for a in action_set {
            if let Some(item) = LEnumItem::from_value("FacsActionUnit", a) {
                actions.push(a);
                controls.push(item.name);
            }
        }
        if controls.is_empty() {
            return None;
        }
        let ctrl_col: HashMap<u32, usize> = actions.iter().enumerate().map(|(i, &a)| (a, i)).collect();

        let mut two: Vec<[u16; 2]> = Vec::new();
        let mut two_poses: Vec<&[(u64, Xform)]> = Vec::new();
        let mut three: Vec<[u16; 3]> = Vec::new();
        let mut three_poses: Vec<&[(u64, Xform)]> = Vec::new();
        for (acts, pose) in &self.correctives {
            if pose.is_empty() {
                continue;
            }
            if acts.len() == 2 {
                if let (Some(&c0), Some(&c1)) = (ctrl_col.get(&acts[0]), ctrl_col.get(&acts[1])) {
                    two.push([c0 as u16, c1 as u16]);
                    two_poses.push(pose.as_slice());
                }
            } else if acts.len() == 3 {
                if let (Some(&c0), Some(&c1), Some(&c2)) =
                    (ctrl_col.get(&acts[0]), ctrl_col.get(&acts[1]), ctrl_col.get(&acts[2]))
                {
                    three.push([c0 as u16, c1 as u16, c2 as u16]);
                    three_poses.push(pose.as_slice());
                }
            }
        }
        let rows = bone_ids.len();
        let cols = controls.len() + two.len() + three.len();
        let mut mats: [Vec<f32>; 6] = std::array::from_fn(|_| vec![0.0f32; rows * cols]);
        let write_col = |mats: &mut [Vec<f32>; 6], col: usize, pose: &[(u64, Xform)]| {
            for &(b, xf) in pose {
                let Some(&row) = bone_row.get(&b) else { continue };
                let idx = row * cols + col;
                let (rx, ry, rz) = xf.rot.to_euler(glam::EulerRot::XYZ);
                let vals = [xf.pos.x, xf.pos.y, xf.pos.z, rx.to_degrees(), ry.to_degrees(), rz.to_degrees()];
                for k in 0..6 {
                    mats[k][idx] = vals[k];
                }
            }
        };
        for (&a, pose) in &self.facs {
            if let Some(&col) = ctrl_col.get(&a) {
                write_col(&mut mats, col, pose);
            }
        }
        let two_base = controls.len();
        for (i, pose) in two_poses.iter().enumerate() {
            write_col(&mut mats, two_base + i, pose);
        }
        let three_base = two_base + two.len();
        for (i, pose) in three_poses.iter().enumerate() {
            write_col(&mut mats, three_base + i, pose);
        }
        Some(roblox_editor_core::mesh::Facs { bones: bone_names, controls, mats, cols, two, three })
    }

    /// Selection-sort a vertex's up to 4
    /// `(bone_idx, u8 weight)` pairs descending by weight, drop zero weights,
    /// and normalize active weights to sum to exact 255 via error diffusion.
    fn normalize_studio_envelope(pairs: &mut [(usize, u8); 4], len: usize) -> usize {
        for i in 0..len {
            let mut max_idx = i;
            for j in (i + 1)..len {
                if pairs[j].1 > pairs[max_idx].1 {
                    max_idx = j;
                }
            }
            if max_idx != i {
                pairs.swap(i, max_idx);
            }
        }
        let mut active = 0usize;
        let mut sum = 0u16;
        while active < len && pairs[active].1 > 0 {
            sum += u16::from(pairs[active].1);
            active += 1;
        }
        if sum > 0 {
            let scale = 255.0f32 / (f32::from(sum) + f32::from_bits(0x047f_0000));
            let mut carry = 0.5f32;
            for pair in &mut pairs[..active] {
                let v = f32::from(pair.1) * scale + carry;
                let int_part = v.trunc();
                carry = v - int_part;
                pair.1 = int_part as u8;
            }
        }
        active
    }

    fn to_skinned_bytes(&self, centre: Option<Vec3>) -> (Vec<u8>, Vec3, Vec3) {
        let mut corners = self.corners();
        let mut cv = self.corner_vertices();
        if pad_about(&mut corners, centre) {
            cv.extend([u64::MAX; 3]);
        }
        let order: Vec<u64> = self.bones.iter().map(|(id, _)| id).collect();
        let order_idx: HashMap<u64, usize> =
            order.iter().enumerate().map(|(i, &id)| (id, i)).collect();
        let bone_pos: Vec<Vec3> = order
            .iter()
            .map(|id| self.bones.get(*id).expect("listed").cf.pos)
            .collect();
        // Normalize vertex envelopes once per unique EditableMesh vertex
        // so every weighted vertex sums to exact 255/255.
        let mut vert_env: HashMap<u64, ([(usize, u8); 4], usize)> =
            HashMap::with_capacity(self.verts.order.len());
        let infl: Vec<([(usize, u8); 4], usize)> = cv
            .iter()
            .map(|&v| {
                if v == u64::MAX {
                    return ([(0, 0); 4], 0);
                }
                *vert_env.entry(v).or_insert_with(|| {
                    let mut pairs = [(0usize, 0u8); 4];
                    let mut len = 0usize;
                    if let Some(x) = self.binding(v) {
                        for &(b, w) in &x.influences {
                            if let Some(&bi) = order_idx.get(&b) {
                                if len < 4 {
                                    pairs[len] = (bi, w);
                                    len += 1;
                                }
                            }
                        }
                    }
                    let n = Self::normalize_studio_envelope(&mut pairs, len);
                    (pairs, n)
                })
            })
            .collect();
        // Subsets: whole triangles, at most 26 bones each, O(1) membership lookup.
        let mut subsets: Vec<(usize, usize, Vec<usize>)> = Vec::new(); // (first corner, corners, bones)
        let mut bone_to_local = vec![u8::MAX; order.len()];
        for t in 0..corners.len() / 3 {
            let mut add = [0usize; 12];
            let mut add_len = 0usize;
            let cur_len = subsets.last().map_or(usize::MAX, |s| s.2.len());
            for k in 0..3 {
                let (pairs, n) = infl[t * 3 + k];
                for &(b, _) in &pairs[..n] {
                    if (cur_len == usize::MAX || bone_to_local[b] == u8::MAX)
                        && !add[..add_len].contains(&b)
                    {
                        add[add_len] = b;
                        add_len += 1;
                    }
                }
            }
            if cur_len == usize::MAX || cur_len + add_len > 26 {
                if let Some(prev) = subsets.last() {
                    for &b in &prev.2 {
                        bone_to_local[b] = u8::MAX;
                    }
                }
                let mut new_bones = Vec::with_capacity(26);
                for k in 0..3 {
                    let (pairs, n) = infl[t * 3 + k];
                    for &(b, _) in &pairs[..n] {
                        if bone_to_local[b] == u8::MAX {
                            bone_to_local[b] = new_bones.len() as u8;
                            new_bones.push(b);
                        }
                    }
                }
                subsets.push((t * 3, 3, new_bones));
            } else {
                let s = subsets.last_mut().expect("pushed");
                s.1 += 3;
                for &b in &add[..add_len] {
                    bone_to_local[b] = s.2.len() as u8;
                    s.2.push(b);
                }
            }
        }
        if let Some(last) = subsets.last() {
            for &b in &last.2 {
                bone_to_local[b] = u8::MAX;
            }
        }
        let (mut lo, mut hi) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        let mut verts: Vec<u8> = Vec::with_capacity(corners.len() * 40);
        for (p, n, uv, c) in &corners {
            lo = lo.min(*p);
            hi = hi.max(*p);
            write_vertex(&mut verts, *p, *n, *uv, *c);
        }
        // Per-bone culling radius and O(1)
        // subset-local envelope encoding.
        let mut max_dist_sq = vec![-1.0f32; order.len()];
        let mut env = Vec::with_capacity(corners.len() * 8);
        for s in &subsets {
            for (local_i, &b) in s.2.iter().enumerate() {
                bone_to_local[b] = local_i as u8;
            }
            for c in s.0..s.0 + s.1 {
                let mut ids = [0u8; 4];
                let mut ws = [0u8; 4];
                let (pairs, n) = infl[c];
                let p = corners[c].0;
                for (k, &(b, w)) in pairs[..n].iter().enumerate() {
                    ids[k] = bone_to_local[b];
                    ws[k] = w;
                    if w > 0 {
                        let d2 = (p - bone_pos[b]).length_squared();
                        if d2 > max_dist_sq[b] {
                            max_dist_sq[b] = d2;
                        }
                    }
                }
                env.extend_from_slice(&ids);
                env.extend_from_slice(&ws);
            }
            for &b in &s.2 {
                bone_to_local[b] = u8::MAX;
            }
        }
        let mut names = Vec::new();
        let mut bones = Vec::new();
        for (bi, id) in order.iter().enumerate() {
            let b = self.bones.get(*id).expect("listed");
            let off = names.len() as u32;
            names.extend_from_slice(b.name.as_bytes());
            names.push(0);
            let parent = order_idx.get(&b.parent).map(|&p| p as u16).unwrap_or(0xFFFF);
            let radius = if max_dist_sq[bi] >= 0.0 {
                max_dist_sq[bi].max(1e-6).sqrt()
            } else {
                0.0
            };
            bones.extend_from_slice(&off.to_le_bytes());
            bones.extend_from_slice(&parent.to_le_bytes());
            bones.extend_from_slice(&parent.to_le_bytes());
            bones.extend_from_slice(&radius.to_le_bytes());
            let r = b.cf.rot;
            for row in 0..3 {
                for col in 0..3 {
                    bones.extend_from_slice(&r.col(col)[row].to_le_bytes());
                }
            }
            for x in [b.cf.pos.x, b.cf.pos.y, b.cf.pos.z] {
                bones.extend_from_slice(&x.to_le_bytes());
            }
        }
        let nv = corners.len() as u32;
        let nf = nv / 3;
        let facs_bytes = self.to_facs().map(|f| roblox_editor_core::mesh::encode_facs_block(&f));
        let mut out = if facs_bytes.is_some() {
            b"version 5.00\n".to_vec()
        } else {
            b"version 4.00\n".to_vec()
        };
        let header_size: u16 = if facs_bytes.is_some() { 32 } else { 24 };
        out.extend_from_slice(&header_size.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&nv.to_le_bytes());
        out.extend_from_slice(&nf.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(order.len() as u16).to_le_bytes());
        out.extend_from_slice(&(names.len() as u32).to_le_bytes());
        out.extend_from_slice(&(subsets.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        if let Some(fb) = &facs_bytes {
            out.extend_from_slice(&1u32.to_le_bytes());
            out.extend_from_slice(&(fb.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(&verts);
        out.extend_from_slice(&env);
        for i in 0..nv {
            out.extend_from_slice(&i.to_le_bytes());
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&nf.to_le_bytes());
        out.extend_from_slice(&bones);
        out.extend_from_slice(&names);
        for s in &subsets {
            for x in [s.0 as u32 / 3, s.1 as u32 / 3, s.0 as u32, s.1 as u32, s.2.len() as u32] {
                out.extend_from_slice(&x.to_le_bytes());
            }
            for k in 0..26 {
                out.extend_from_slice(&s.2.get(k).map(|b| *b as u16).unwrap_or(0xFFFF).to_le_bytes());
            }
        }
        if let Some(fb) = &facs_bytes {
            out.extend_from_slice(fb);
        }
        if nf == 0 {
            (lo, hi) = (Vec3::ZERO, Vec3::ZERO);
        }
        (out, lo, hi)
    }

    /// A mesh file as AssetService:CreateEditableMeshAsync loads it in
    /// Studio 0.747 (checks/mesh-deform/tools/idprobe.py, AUDIT.md (f)):
    /// - 3.00 and later: every stored vertex in file order, unused ones
    ///   too, each with its own normal, UV and colour id (in that order);
    ///   faces (LOD0) in file order. A Layered-clothing cage (2.00, 4949
    ///   vertices) keeps all of them.
    /// - 2.00: vertices equal in position, normal, UV and colour are one,
    ///   numbered in the order the faces first use them; unused ones are
    ///   dropped (the jacket cage's two vertices that differ only in their
    ///   colour bytes stay two: 4949).
    /// Ids are numbered as Studio's (kind << 32 | index), so scripts that
    /// edit by id or by list index reach the same vertices.
    ///
    /// A skinned file (4.00+, `skin`) keeps its skeleton, as in Studio 0.747
    /// (checks/mesh-deform/AUDIT.md (f), "EditableMesh from a skinned file"):
    /// the bones in file order (name, mesh-space bind CFrame, parent, not
    /// virtual; a root's parent reads 0) and every vertex's four envelope
    /// slots as stored, zero weights included. A MeshPart made from it is
    /// skinned and deforms with Bones named like the mesh's.
    pub fn from_stored(
        d: &roblox_editor_core::mesh::Stored,
        skin: Option<&roblox_editor_core::mesh::Skin>,
        facs: Option<&roblox_editor_core::mesh::Facs>,
    ) -> Mesh {
        let mut m = Mesh::default();
        let bone_ids: Vec<u64> = match skin {
            Some(sk) if d.major >= 4 && sk.vertex_bones.len() == d.pos.len() => {
                let ids: Vec<u64> = sk
                    .bones
                    .iter()
                    .map(|b| m.bones.add(Bone { name: b.name.clone(), cf: Xform { pos: b.pos, rot: b.rot }, parent: 0, virt: false }))
                    .collect();
                for (b, id) in sk.bones.iter().zip(&ids) {
                    if let (Some(p), Some(x)) = (b.parent.and_then(|p| ids.get(p).copied()), m.bones.get_mut(*id)) {
                        x.parent = p;
                    }
                }
                ids
            }
            _ => Vec::new(),
        };
        if let Some(f) = facs {
            if !bone_ids.is_empty() && f.cols > 0 {
                let name_to_id: HashMap<String, u64> = m
                    .bones
                    .iter()
                    .map(|(id, b)| (b.name.clone(), id))
                    .collect();
                let mut facs_bone_ids: Vec<Option<u64>> = Vec::with_capacity(f.bones.len());
                for bname in &f.bones {
                    let bid = name_to_id.get(bname).copied();
                    if let Some(id) = bid {
                        if let Some(b) = m.bones.get_mut(id) {
                            b.virt = true;
                        }
                    }
                    facs_bone_ids.push(bid);
                }
                let enum_items = roblox_editor_core::doc::db().enums.get("FacsActionUnit");
                let ctrl_actions: Vec<Option<u32>> = f
                    .controls
                    .iter()
                    .map(|c| {
                        let prop = roblox_editor_core::mesh::control_property(c);
                        enum_items.and_then(|e| e.items.get(prop).or_else(|| e.items.get(c.as_str())).copied())
                    })
                    .collect();
                let read_col = |col: usize| -> Vec<(u64, Xform)> {
                    let mut pose = Vec::new();
                    for (row, bid) in facs_bone_ids.iter().enumerate() {
                        let Some(id) = *bid else { continue };
                        let idx = row * f.cols + col;
                        let px = f.mats[0].get(idx).copied().unwrap_or(0.0);
                        let py = f.mats[1].get(idx).copied().unwrap_or(0.0);
                        let pz = f.mats[2].get(idx).copied().unwrap_or(0.0);
                        let rx = f.mats[3].get(idx).copied().unwrap_or(0.0);
                        let ry = f.mats[4].get(idx).copied().unwrap_or(0.0);
                        let rz = f.mats[5].get(idx).copied().unwrap_or(0.0);
                        if px.abs() < 1e-7 && py.abs() < 1e-7 && pz.abs() < 1e-7 && rx.abs() < 1e-5 && ry.abs() < 1e-5 && rz.abs() < 1e-5 {
                            continue;
                        }
                        let rot = glam::Mat3::from_euler(glam::EulerRot::XYZ, rx.to_radians(), ry.to_radians(), rz.to_radians());
                        pose.push((id, Xform { pos: Vec3::new(px, py, pz), rot }));
                    }
                    pose.sort_by_key(|(id, _)| *id);
                    pose
                };
                for (col, act) in ctrl_actions.iter().enumerate() {
                    let Some(a) = *act else { continue };
                    let pose = read_col(col);
                    if !pose.is_empty() {
                        m.facs.insert(a, pose);
                    }
                }
                let two_base = f.controls.len();
                for (i, pair) in f.two.iter().enumerate() {
                    if let (Some(Some(a0)), Some(Some(a1))) = (ctrl_actions.get(pair[0] as usize), ctrl_actions.get(pair[1] as usize)) {
                        let pose = read_col(two_base + i);
                        if !pose.is_empty() {
                            let mut key = vec![*a0, *a1];
                            key.sort_unstable();
                            key.dedup();
                            if key.len() == 2 {
                                m.correctives.push((key, pose));
                            }
                        }
                    }
                }
                let three_base = two_base + f.two.len();
                for (i, triple) in f.three.iter().enumerate() {
                    if let (Some(Some(a0)), Some(Some(a1)), Some(Some(a2))) = (
                        ctrl_actions.get(triple[0] as usize),
                        ctrl_actions.get(triple[1] as usize),
                        ctrl_actions.get(triple[2] as usize),
                    ) {
                        let pose = read_col(three_base + i);
                        if !pose.is_empty() {
                            let mut key = vec![*a0, *a1, *a2];
                            key.sort_unstable();
                            key.dedup();
                            if key.len() == 3 {
                                m.correctives.push((key, pose));
                            }
                        }
                    }
                }
            }
        }
        let mut own = |m: &mut Mesh, i: usize| -> (u64, u64, u64, u64) {
            let v = m.add_vertex(d.pos[i]);
            let n = m.normals.add(Normal { v: d.nrm[i], auto: false });
            let u = m.uvs.add(d.uv[i]);
            let c = d.col[i];
            let channel = |b: u8| b as f32 * (1.0 / 255.0);
            let c = m.colors.add(([channel(c[0]), channel(c[1]), channel(c[2])], channel(c[3])));
            if let Some(x) = m.binding_mut(v) {
                x.dflt = [n, u, c].map(NonZeroU64::new);
            }
            (v, n, u, c)
        };
        let ids: Vec<Option<(u64, u64, u64, u64)>> = if d.major <= 2 {
            let mut key: HashMap<[u32; 9], (u64, u64, u64, u64)> = HashMap::new();
            let mut map = vec![None; d.pos.len()];
            for f in &d.faces {
                for &i in f {
                    let i = i as usize;
                    if map[i].is_some() {
                        continue;
                    }
                    let (p, n, u) = (d.pos[i], d.nrm[i], d.uv[i]);
                    let c = u32::from_le_bytes(d.col[i]);
                    let [a0, a1, a2, a3, a4, a5, a6, a7] = [p.x, p.y, p.z, n.x, n.y, n.z, u.x, u.y].map(f32::to_bits);
                    let k = [a0, a1, a2, a3, a4, a5, a6, a7, c];
                    let got = match key.get(&k) {
                        Some(x) => *x,
                        None => {
                            let x = own(&mut m, i);
                            key.insert(k, x);
                            x
                        }
                    };
                    map[i] = Some(got);
                }
            }
            map
        } else {
            (0..d.pos.len())
                .map(|i| {
                    let x = own(&mut m, i);
                    if let (false, Some(sk)) = (bone_ids.is_empty(), skin) {
                        let (bs, ws) = (sk.vertex_bones[i], sk.vertex_weights[i]);
                        if let Some(v) = m.binding_mut(x.0) {
                            for k in 0..4 {
                                if let Some(b) = bone_ids.get(bs[k] as usize) {
                                    v.influences.push((*b, ws[k]));
                                }
                            }
                        }
                    }
                    Some(x)
                })
                .collect()
        };
        for f in &d.faces {
            let c: Vec<(u64, u64, u64, u64)> = f.iter().filter_map(|&i| ids[i as usize]).collect();
            if c.len() == 3 {
                m.faces.add(Face {
                    v: c.iter().map(|x| x.0).collect(),
                    n: c.iter().map(|x| x.1).collect(),
                    uv: c.iter().map(|x| x.2).collect(),
                    c: c.iter().map(|x| x.3).collect(),
                });
            }
        }
        m
    }

    /// A mesh file's triangles: corners at one position share a vertex, as
    /// the file's indices do.
    pub fn from_mesh_data(d: &roblox_editor_core::mesh::MeshData) -> Mesh {
        let mut m = Mesh::default();
        let key3 = |v: Vec3| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
        let mut vmap: HashMap<[u32; 3], u64> = HashMap::new();
        let mut nmap: HashMap<[u32; 3], u64> = HashMap::new();
        let mut umap: HashMap<[u32; 2], u64> = HashMap::new();
        let mut cmap: HashMap<[u32; 4], u64> = HashMap::new();
        for t in 0..d.positions.len() / 3 {
            let mut f = Face { v: vec![], n: vec![], uv: vec![], c: vec![] };
            for k in 0..3 {
                let i = t * 3 + k;
                let p = d.positions[i];
                let v = *vmap.entry(key3(p)).or_insert_with(|| m.add_vertex(p));
                f.v.push(v);
                let n = d.normals.get(i).copied().unwrap_or(Vec3::Y);
                f.n.push(*nmap.entry(key3(n)).or_insert_with(|| m.normals.add(Normal { v: n, auto: false })));
                let uv = d.uvs.get(i).copied().unwrap_or(Vec2::ZERO);
                f.uv.push(*umap.entry([uv.x.to_bits(), uv.y.to_bits()]).or_insert_with(|| m.uvs.add(uv)));
                let c = d.colors.get(i).copied().unwrap_or(glam::Vec4::ONE);
                f.c.push(*cmap.entry(c.to_array().map(f32::to_bits)).or_insert_with(|| m.add_color([c.x, c.y, c.z], c.w)));
            }
            for (k, v) in f.v.iter().enumerate() {
                if let Some(x) = m.binding_mut(*v) {
                    for (dst, id) in x.dflt.iter_mut().zip([f.n[k], f.uv[k], f.c[k]]) {
                        if dst.is_none() { *dst = NonZeroU64::new(id); }
                    }
                }
            }
            m.faces.add(f);
        }
        m
    }
}

// ------------------------------------------------------------------ Lua

fn arg(args: &MultiValue, i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

/// An id argument as a number: a numeric string casts as an int64 does
/// (REE editable_mesh_vertex_batch "vertex-face-single-string ok 2:1").
fn idv(v: &Value) -> f64 {
    match v {
        Value::String(s) => s.to_str().ok().and_then(|t| t.trim().parse::<f64>().ok()).unwrap_or(-1.0),
        _ => num(v).unwrap_or(-1.0),
    }
}

fn ud<T: Clone + 'static>(v: &Value) -> Option<T> {
    if let Some(x) = crate::ltypes::vec_any::<T>(v) {
        return Some(x);
    }
    match v {
        Value::UserData(u) => u.borrow::<T>().ok().map(|x| x.clone()),
        _ => None,
    }
}

fn v3(v: &Value) -> Option<Vec3> {
    ud::<LVector3>(v).map(|v| v.0)
}

fn v2(v: &Value) -> Option<Vec2> {
    ud::<LVector2>(v).map(|v| v.0)
}

fn cf(v: &Value) -> Option<Xform> {
    ud::<LCFrame>(v).map(|v| v.0)
}

fn enum_of(v: &Value) -> Option<LEnumItem> {
    ud::<LEnumItem>(v)
}

fn ids_of(v: &Value) -> Vec<f64> {
    match v {
        Value::Table(t) => t.clone().sequence_values::<Value>().filter_map(Result::ok).map(|v| idv(&v)).collect(),
        _ => Vec::new(),
    }
}

fn table_arg(v: &Value, name: &str, i: usize) -> mlua::Result<Table> {
    match v {
        Value::Table(t) => Ok(t.clone()),
        Value::Nil => Err(rt_err(format!("Argument {i} missing or nil"))),
        other => Err(rt_err(format!("Unable to cast {} to Array", lua_type_name(other)))).map_err(|e| {
            let _ = name;
            e
        }),
    }
}

fn lua_type_name(v: &Value) -> &'static str {
    match v {
        Value::Number(_) | Value::Integer(_) => "double",
        Value::String(_) => "string",
        Value::Boolean(_) => "bool",
        _ => "value",
    }
}

fn list(lua: &Lua, ids: impl IntoIterator<Item = u64>) -> mlua::Result<Value> {
    let mut ids = ids.into_iter();
    let (count, end) = ids.size_hint();
    if end == Some(count) {
        if let Ok(n) = std::ffi::c_int::try_from(count) {
            // SAFETY: exec_raw protects the table allocation and leaves a
            // fresh stack. Only the table and one number are ever on it.
            // The iterator remains owned outside the protected call.
            return unsafe {
                lua.exec_raw::<Value>((), |state| {
                    mlua::ffi::lua_createtable(state, n, 0);
                    for (i, id) in ids.by_ref().enumerate() {
                        mlua::ffi::lua_pushnumber(state, id as f64);
                        mlua::ffi::lua_rawseti(state, 1, (i + 1) as _);
                    }
                })
            };
        }
    }
    Ok(Value::Table(lua.create_sequence_from(ids.map(|id| id as f64))?))
}

fn one(v: Value) -> mlua::Result<MultiValue> {
    Ok(MultiValue::from_iter([v]))
}

fn none() -> mlua::Result<MultiValue> {
    Ok(MultiValue::new())
}

fn v3v(lua: &Lua, v: Vec3) -> mlua::Result<Value> {
    Ok(LVector3(v).into_value())
}

fn v2v(lua: &Lua, v: Vec2) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(LVector2(v))?))
}

fn cfv(lua: &Lua, x: Xform) -> mlua::Result<Value> {
    Ok(LCFrame(x).into_lua(lua)?)
}

fn colv(lua: &Lua, c: [f32; 3]) -> mlua::Result<Value> {
    Ok(Value::UserData(lua.create_userdata(LColor3(c))?))
}

fn facs_value(lua: &Lua, v: u32) -> mlua::Result<Value> {
    match LEnumItem::from_value("FacsActionUnit", v) {
        Some(e) => enum_value(lua, e),
        None => Ok(Value::Number(v as f64)),
    }
}

#[allow(dead_code)]
pub const METHODS: &[(&str, &str)] = &[
    ("Destroy", "EditableMesh"),
    ("AddVertex", "EditableMesh"),
    ("AddNormal", "EditableMesh"),
    ("AddUV", "EditableMesh"),
    ("AddColor", "EditableMesh"),
    ("AddTriangle", "EditableMesh"),
    ("AddFace", "EditableMesh"),
    ("AddBone", "EditableMesh"),
    ("RemoveFace", "EditableMesh"),
    ("RemoveUnused", "EditableMesh"),
    ("RemoveBone", "EditableMesh"),
    ("Clear", "EditableMesh"),
    ("GetVertices", "EditableMesh"),
    ("GetFaces", "EditableMesh"),
    ("GetNormals", "EditableMesh"),
    ("GetUVs", "EditableMesh"),
    ("GetColors", "EditableMesh"),
    ("GetBones", "EditableMesh"),
    ("GetPosition", "EditableMesh"),
    ("SetPosition", "EditableMesh"),
    ("GetNormal", "EditableMesh"),
    ("SetNormal", "EditableMesh"),
    ("ResetNormal", "EditableMesh"),
    ("GetUV", "EditableMesh"),
    ("SetUV", "EditableMesh"),
    ("GetColor", "EditableMesh"),
    ("SetColor", "EditableMesh"),
    ("GetColorAlpha", "EditableMesh"),
    ("SetColorAlpha", "EditableMesh"),
    ("GetFaceVertices", "EditableMesh"),
    ("SetFaceVertices", "EditableMesh"),
    ("GetFaceNormals", "EditableMesh"),
    ("SetFaceNormals", "EditableMesh"),
    ("GetFaceUVs", "EditableMesh"),
    ("SetFaceUVs", "EditableMesh"),
    ("GetFaceColors", "EditableMesh"),
    ("SetFaceColors", "EditableMesh"),
    ("GetVertexFaces", "EditableMesh"),
    ("GetAdjacentVertices", "EditableMesh"),
    ("GetAdjacentFaces", "EditableMesh"),
    ("GetCenter", "EditableMesh"),
    ("GetSize", "EditableMesh"),
    ("RaycastLocal", "EditableMesh"),
    ("FindClosestVertex", "EditableMesh"),
    ("FindVerticesWithinSphere", "EditableMesh"),
    ("FindClosestPointOnSurface", "EditableMesh"),
    ("BatchAdd", "EditableMesh"),
    ("BatchSetValues", "EditableMesh"),
    ("BatchGetValues", "EditableMesh"),
    ("BatchRemove", "EditableMesh"),
    ("BatchGetFaceAttributes", "EditableMesh"),
    ("BatchGetVertexAttributes", "EditableMesh"),
    ("BatchGetVertexFaceAttributes", "EditableMesh"),
    ("BatchSetFaceAttributes", "EditableMesh"),
    ("BatchSetVertexFaceAttributes", "EditableMesh"),
    ("GetBoneByName", "EditableMesh"),
    ("GetBoneCFrame", "EditableMesh"),
    ("GetBoneIsVirtual", "EditableMesh"),
    ("GetBoneName", "EditableMesh"),
    ("GetBoneParent", "EditableMesh"),
    ("SetBoneCFrame", "EditableMesh"),
    ("SetBoneIsVirtual", "EditableMesh"),
    ("SetBoneName", "EditableMesh"),
    ("SetBoneParent", "EditableMesh"),
    ("GetVertexBones", "EditableMesh"),
    ("GetVertexBoneWeights", "EditableMesh"),
    ("SetVertexBones", "EditableMesh"),
    ("SetVertexBoneWeights", "EditableMesh"),
    ("GetFacesWithAttribute", "EditableMesh"),
    ("GetFacesWithColor", "EditableMesh"),
    ("GetFacesWithNormal", "EditableMesh"),
    ("GetFacesWithUV", "EditableMesh"),
    ("GetVerticesWithAttribute", "EditableMesh"),
    ("GetVerticesWithColor", "EditableMesh"),
    ("GetVerticesWithNormal", "EditableMesh"),
    ("GetVerticesWithUV", "EditableMesh"),
    ("GetVertexNormals", "EditableMesh"),
    ("GetVertexUVs", "EditableMesh"),
    ("GetVertexColors", "EditableMesh"),
    ("GetVertexFaceNormal", "EditableMesh"),
    ("GetVertexFaceUV", "EditableMesh"),
    ("GetVertexFaceColor", "EditableMesh"),
    ("SetVertexFaceNormal", "EditableMesh"),
    ("SetVertexFaceUV", "EditableMesh"),
    ("SetVertexFaceColor", "EditableMesh"),
    ("IdDebugString", "EditableMesh"),
    ("MergeVertices", "EditableMesh"),
    ("Triangulate", "EditableMesh"),
    ("GetFacsPose", "EditableMesh"),
    ("GetFacsPoses", "EditableMesh"),
    ("GetFacsCorrectivePose", "EditableMesh"),
    ("GetFacsCorrectivePoses", "EditableMesh"),
    ("SetFacsPose", "EditableMesh"),
    ("SetFacsBonePose", "EditableMesh"),
    ("SetFacsCorrectivePose", "EditableMesh"),
];

/// Which corner attribute list (0 normal, 1 uv, 2 colour) a kind is.
fn attr_slot(kind: u64) -> Option<usize> {
    match kind {
        K_NORMAL => Some(0),
        K_UV => Some(1),
        K_COLOR => Some(2),
        _ => None,
    }
}

fn corner_list(f: &Face, which: usize) -> &Vec<u64> {
    match which {
        0 => &f.n,
        1 => &f.uv,
        _ => &f.c,
    }
}

fn corner_list_mut(f: &mut Face, which: usize) -> &mut Vec<u64> {
    match which {
        0 => &mut f.n,
        1 => &mut f.uv,
        _ => &mut f.c,
    }
}

/// Enum.MeshAttribute: Vertex 0, Normal 1, Color 2, UV 3, Face 4 → kind.
fn mesh_attr_kind(v: &Value) -> mlua::Result<u64> {
    if let Some(e) = enum_of(v) {
        if e.enum_type != "MeshAttribute" {
            return Err(rt_err(format!("Invalid type '{}' for enum 'MeshAttribute'", e.enum_type)));
        }
        return Ok(match e.value {
            0 => K_VERTEX,
            1 => K_NORMAL,
            2 => K_COLOR,
            3 => K_UV,
            _ => K_FACE,
        });
    }
    Err(rt_err("Invalid value for enum 'MeshAttribute'"))
}

fn lua_typeof(v: &Value) -> &'static str {
    match v {
        Value::Nil => "nil",
        Value::Boolean(_) => "boolean",
        Value::Integer(_) | Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Table(_) => "table",
        Value::Function(_) => "function",
        Value::Thread(_) => "thread",
        Value::Buffer(_) => "buffer",
        Value::Vector(_) => "Vector3",
        Value::UserData(_) => "userdata",
        _ => "userdata",
    }
}

fn batch_kind(ids: &Table, method: &str) -> mlua::Result<u64> {
    let first = idv(&ids.raw_get::<Value>(1)?);
    let kind = parse(first).map_or(0, |p| p.0);
    match kind {
        K_VERTEX | K_NORMAL | K_UV | K_COLOR => Ok(kind),
        _ => Err(rt_err(format!("{method}: unsupported ID type {kind}"))),
    }
}

/// Read one native prefix. Resume the ordinary reader at the first
/// unhandled pair for coercions and precise errors after earlier writes.
/// Returns the prefix length and whether it selected the alpha channel.
fn native_batch_prefix(
    lua: &Lua, mesh: &mut Mesh, kind: u64, ids: &Table, values: &Table, count: usize,
) -> mlua::Result<(usize, bool)> {
    use mlua::ffi;

    // SAFETY: the caller supplies both tables at 1 and 2 and space for two
    // temporaries. Check each tag and copy its value before popping. No
    // element pointer outlives the lookup or crosses a Lua call.
    unsafe fn read<const TAG: std::ffi::c_int>(
        state: *mut ffi::lua_State, mesh: &mut Mesh, kind: u64, count: usize,
    ) -> usize {
        // A native batch is one edit to a channel. Detach shared
        // attributes once, outside the loop over individual values.
        let mut normals = (kind == K_NORMAL).then(|| &mut *mesh.normals);
        let mut colors = (kind == K_COLOR).then(|| &mut *mesh.colors);
        let mut uvs = (kind == K_UV).then(|| &mut *mesh.uvs);
        let mut done = 0;
        unsafe {
            for i in 1..=count {
                if ffi::lua_rawgeti(state, 1, i as _) != ffi::LUA_TNUMBER {
                    break;
                }
                let id = ffi::lua_tonumber(state, -1);
                if ffi::lua_rawgeti(state, 2, i as _) != TAG {
                    break;
                }
                let changed = match (kind, TAG) {
                    (K_VERTEX | K_NORMAL, ffi::LUA_TVECTOR) => {
                        let p = ffi::lua_tovector(state, -1);
                        let point = Vec3::new(*p, *p.add(1), *p.add(2));
                        if kind == K_VERTEX {
                            let Some(vertex) = mesh.verts.number_mut(id) else { break };
                            vertex.p = point;
                        } else {
                            let Some(normal) = normals.as_deref_mut().and_then(|n| n.number_mut(id)) else { break };
                            *normal = Normal { v: point, auto: false };
                        }
                        true
                    }
                    (K_UV, ffi::LUA_TUSERDATA) => {
                        let Some(uv) = uvs.as_deref_mut().and_then(|u| u.number_mut(id)) else { break };
                        let Some(point) = vector2_at(state, -1) else { break };
                        *uv = point.0;
                        true
                    }
                    (K_COLOR, ffi::LUA_TNUMBER) => {
                        let Some(slot) = colors.as_deref_mut().and_then(|c| c.number_mut(id)) else { break };
                        write_alpha(&mut slot.1, ffi::lua_tonumber(state, -1))
                    }
                    (K_COLOR, ffi::LUA_TUSERDATA) => {
                        let Some(slot) = colors.as_deref_mut().and_then(|c| c.number_mut(id)) else { break };
                        if ffi::lua_objlen(state, -1) != size_of::<LColor3>() { break; }
                        let Some(rgb) = color3_at(state, -1) else { break };
                        write_rgb(&mut slot.0, rgb)
                    }
                    _ => break,
                };
                ffi::lua_pop(state, 2);
                if changed {
                    record_batch_change(&mut mesh.journal, mesh.live, kind, id);
                }
                done = i;
            }
        }
        done
    }

    let mut result = (0, false);
    // SAFETY: exec_raw provides a fresh stack frame. Both table lookups
    // are raw. Discard the remaining temporaries after a short prefix.
    unsafe {
        lua.exec_raw::<()>((ids, values), |state| {
            if kind == K_COLOR {
                let tag = ffi::lua_rawgeti(state, 2, 1);
                ffi::lua_pop(state, 1);
                result = match tag {
                    ffi::LUA_TNUMBER => (read::<{ ffi::LUA_TNUMBER }>(state, mesh, kind, count), true),
                    ffi::LUA_TUSERDATA => (read::<{ ffi::LUA_TUSERDATA }>(state, mesh, kind, count), false),
                    _ => (0, false),
                };
            } else if kind == K_UV {
                result.0 = read::<{ ffi::LUA_TUSERDATA }>(state, mesh, kind, count);
            } else {
                result.0 = read::<{ ffi::LUA_TVECTOR }>(state, mesh, kind, count);
            }
            ffi::lua_settop(state, 0);
        })?;
    }
    Ok(result)
}

fn write_rgb(slot: &mut [f32; 3], rgb: LColor3) -> bool {
    let stored = rgb.0.map(color_channel);
    if *slot == stored {
        return false;
    }
    *slot = stored;
    true
}

fn write_alpha(slot: &mut f32, alpha: f64) -> bool {
    let stored = color_channel(alpha as f32);
    if *slot == stored {
        return false;
    }
    *slot = stored;
    true
}

fn record_batch_change(journal: &mut Journal, live: bool, kind: u64, raw: f64) {
    if live && !journal.layout {
        let id = raw as u64;
        match kind {
            K_VERTEX => journal.verts.push(id),
            K_NORMAL => journal.normals.push(id),
            K_UV => journal.uvs.push(id),
            K_COLOR => journal.colors.push(id),
            _ => unreachable!(),
        }
    }
}

fn batch_type_error(index: i32, expected: &str, v: &Value) -> mlua::Error {
    let got = if ud::<LColor3>(v).is_some() { "Color3" }
        else if v2(v).is_some() { "Vector2" }
        else if v3(v).is_some() { "Vector3" }
        else { lua_typeof(v) };
    crate::cmeta::located(format!("invalid argument #{index} ({expected} expected, got {got})"))
}

fn luau_int64_arg(v: &Value, arg_pos: usize, method: Option<&str>) -> mlua::Result<i64> {
    match v {
        Value::Integer(n) => Ok(i64::from(*n)),
        Value::Number(n) => Ok(n.round() as i64),
        other => {
            let to = match method {
                Some(m) => format!(" to '{m}'"),
                None => String::new(),
            };
            Err(crate::cmeta::located(format!(
                "invalid argument #{arg_pos}{to} (int64 expected, got {})",
                lua_typeof(other)
            )))
        }
    }
}

fn elem_id_num(v: &Value, method: &str, label: &str, idx: usize) -> mlua::Result<f64> {
    match v {
        Value::Number(n) => Ok(n.trunc()),
        Value::Integer(n) => Ok(*n as f64),
        Value::String(s) => s
            .to_str()
            .ok()
            .and_then(|st| st.trim().parse::<f64>().ok())
            .map(|n| n.trunc())
            .ok_or_else(|| rt_err(format!("{method}: {label} at index {idx} is not a number"))),
        _ => Err(rt_err(format!("{method}: {label} at index {idx} is not a number"))),
    }
}

fn loose_id(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.trunc(),
        Value::Integer(n) => *n as f64,
        Value::String(s) => s
            .to_str()
            .ok()
            .and_then(|st| st.trim().parse::<f64>().ok())
            .map_or(0.0, |n| n.trunc()),
        _ => 0.0,
    }
}

/// Vertex id resolution for AddTriangle / AddFace (adapted from `roblox-engine-emulator` `src/meshes.rs`).
fn triangle_vertex(m: &Mesh, raw: i64) -> mlua::Result<u64> {
    let invalid = || rt_err(format!("Unable to add new triangle, vertex id {raw} is invalid"));
    if raw <= 0 {
        return Err(invalid());
    }
    let u = raw as u64;
    let kind = (u >> 32) % 8;
    if kind == 7 {
        return Err(rt_err("Unexpected Attribute Type"));
    }
    if kind == K_VERTEX {
        if m.verts.get(u).is_some() {
            return Ok(u);
        }
        return Err(invalid());
    }
    if kind == K_NORMAL {
        if let Some(slot) = m.normals.slot(u) {
            if m.verts.items.get(slot).and_then(|x| x.as_ref()).is_some() {
                let vid = mk(K_VERTEX, slot, m.verts.gens[slot]);
                return Ok(vid);
            }
        }
        return Err(invalid());
    }
    Err(invalid())
}

impl Mesh {
    fn check(&self, id: f64, kind: u64) -> mlua::Result<u64> {
        let ok = match kind {
            K_VERTEX => self.verts.get(id as u64).is_some(),
            K_NORMAL => self.normals.get(id as u64).is_some(),
            K_UV => self.uvs.get(id as u64).is_some(),
            K_COLOR => self.colors.get(id as u64).is_some(),
            K_FACE => self.faces.get(id as u64).is_some(),
            _ => self.bones.get(id as u64).is_some(),
        };
        if ok && parse(id).is_some() {
            Ok(id as u64)
        } else {
            Err(want(id, kind))
        }
    }

    fn face(&self, id: f64) -> mlua::Result<&Face> {
        let id = self.check(id, K_FACE)?;
        Ok(self.faces.get(id).expect("checked"))
    }

    fn bone(&self, id: f64) -> mlua::Result<&Bone> {
        let id = self.check(id, K_BONE)?;
        Ok(self.bones.get(id).expect("checked"))
    }

    fn corner(&self, v: f64, f: f64) -> mlua::Result<(u64, usize)> {
        let fid = self.check(f, K_FACE)?;
        // (a fractional vertex id rounds half up: REE editable_mesh_vertex_batch
        // "single-round ok 2:3 2:2 2:3" for V2 + 0.5, V2 + 0.25, V3 - 0.5)
        let v = (v + 0.5).floor();
        let v_id = if parse(v).is_some_and(|(k, _, _)| k == K_VERTEX) { Some(v as u64) } else { None };
        let face = self.faces.get(fid).expect("checked");
        let k = v_id
            .and_then(|vv| face.v.iter().position(|x| *x == vv))
            .ok_or_else(|| rt_err("vertexId not found on requested face"))?;
        Ok((fid, k))
    }

    fn pair_corner(&self, method: &str, idx: usize, v: f64, f: f64) -> mlua::Result<(u64, usize)> {
        let v = self.check(v, K_VERTEX)?;
        let fid = self.check(f, K_FACE)?;
        let face = self.faces.get(fid).expect("checked");
        let k = face
            .v
            .iter()
            .position(|x| *x == v)
            .ok_or_else(|| rt_err(format!("{method}: vertexId not found on requested face at index {idx}")))?;
        Ok((fid, k))
    }

    /// Corners using attribute `id`, the latest made or changed first
    /// (`corner_stamps`; equal stamps: the newer face, then the later
    /// corner first) (REE editable_mesh_queries "s3 2:5 ... v{1:3,1:2,1:1}",
    /// "s4 2:5 f{5:2,5:1,5:1,5:1} ... v{1:2,1:3,1:2,1:1}", "s3 4:2
    /// F{5:1,5:2}").
    fn attr_corners_lifo(&self, id: u64) -> Vec<(u64, u64)> {
        let Some((kind, _, _)) = parse(id as f64) else { return vec![] };
        let Some(which) = attr_slot(kind) else { return vec![] };
        let mut found: Vec<(u64, usize, usize, u64, u64)> = Vec::new();
        for (rank, (fid, f)) in self.faces.iter().enumerate() {
            let l = corner_list(f, which);
            for k in 0..l.len() {
                if l[k] == id {
                    let v = f.v[k];
                    found.push((self.corner_stamps.get(&(fid, v)).copied().unwrap_or(0), rank, k, fid, v));
                }
            }
        }
        found.sort_by(|a, b| (b.0, b.1, b.2).cmp(&(a.0, a.1, a.2)));
        found.into_iter().map(|(_, _, _, fid, v)| (fid, v)).collect()
    }

    fn vertex_corners(&self, v: u64, which: usize) -> Vec<u64> {
        let mut out = Vec::new();
        // Studio stores vertex-to-face adjacency LIFO (newest face first).
        let faces = self.verts.slot(v).map_or(&[][..], |s| self.around().of(s));
        for f in faces.iter().rev().filter_map(|id| self.faces.get(*id)) {
            for (k, x) in f.v.iter().enumerate() {
                if *x == v {
                    out.push(corner_list(f, which)[k]);
                }
            }
        }
        out
    }

    fn vertex_faces_lifo(&self, v: u64, include_duplicates: bool) -> Vec<u64> {
        // (the latest made or changed corner first: `corner_stamps`)
        let mut out = Vec::new();
        for (fid, _) in self.vertex_corners_latest(v) {
            if include_duplicates || !out.contains(&fid) {
                out.push(fid);
            }
        }
        out
    }

    // Only virtual bones take part in facial poses. Both removal and
    // switching off Virtual discard that bone's entries (Studio).
    fn clear_bone_poses(&mut self, bone: u64) {
        let keep = |pose: &mut Vec<(u64, Xform)>| {
            pose.retain(|(id, _)| *id != bone);
            !pose.is_empty()
        };
        self.facs.retain(|_, pose| keep(pose));
        self.correctives.retain_mut(|(_, pose)| keep(pose));
    }

    fn check_virtual(&self, bone: u64) -> mlua::Result<()> {
        let b = self.bones.get(bone).expect("checked");
        if !b.virt {
            return Err(rt_err(format!(
                "Only virtual bones can be used in Facs Poses, unable to use bone \"{}\", id {}",
                b.name, bone
            )));
        }
        Ok(())
    }

    pub(super) fn closest_on_tri(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, Vec3) {
        // Ericson, Real-Time Collision Detection 5.1.5, with barycentrics.
        let ab = b - a;
        let ac = c - a;
        let ap = p - a;
        let d1 = ab.dot(ap);
        let d2 = ac.dot(ap);
        if d1 <= 0.0 && d2 <= 0.0 {
            return (a, Vec3::X);
        }
        let bp = p - b;
        let d3 = ab.dot(bp);
        let d4 = ac.dot(bp);
        if d3 >= 0.0 && d4 <= d3 {
            return (b, Vec3::Y);
        }
        let vc = d1 * d4 - d3 * d2;
        if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
            let v = d1 / (d1 - d3);
            return (a + ab * v, Vec3::new(1.0 - v, v, 0.0));
        }
        let cp = p - c;
        let d5 = ab.dot(cp);
        let d6 = ac.dot(cp);
        if d6 >= 0.0 && d5 <= d6 {
            return (c, Vec3::Z);
        }
        let vb = d5 * d2 - d1 * d6;
        if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
            let w = d2 / (d2 - d6);
            return (a + ac * w, Vec3::new(1.0 - w, 0.0, w));
        }
        let va = d3 * d6 - d5 * d4;
        if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
            let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
            return (b + (c - b) * w, Vec3::new(0.0, 1.0 - w, w));
        }
        let denom = 1.0 / (va + vb + vc);
        let v = vb * denom;
        let w = vc * denom;
        (a + ab * v + ac * w, Vec3::new(1.0 - v - w, v, w))
    }
}

fn ray_tri(o: Vec3, d: Vec3, t: [Vec3; 3]) -> Option<(f32, Vec3)> {
    let e1 = t[1] - t[0];
    let e2 = t[2] - t[0];
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - t[0];
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let tt = e2.dot(q) * inv;
    (0.0..1.0).contains(&tt).then_some((tt, Vec3::new(1.0 - u - v, u, v)))
}

/// One EditableMesh method on `m`. Returns Ok(None) for a name that isn't
/// an EditableMesh method.
/// Records a successful edit in the journal of a mesh a MeshPart shows:
/// value edits by id, anything that changes the drawn layout as `layout`.
/// Edits that change nothing drawn (new unused vertices / normals / UVs /
/// colours, FACS poses) leave it alone.
pub fn note_edit(m: &mut Mesh, name: &str, args: &MultiValue) {
    if !m.live || m.journal.layout {
        return;
    }
    let id1 = idv(&arg(args, 1)) as u64;
    let j = &mut m.journal;
    match name {
        "SetPosition" => j.verts.push(id1),
        "SetNormal" | "ResetNormal" => j.normals.push(id1),
        "SetUV" => j.uvs.push(id1),
        "SetColor" | "SetColorAlpha" => j.colors.push(id1),
        // The batch loop records its successful prefix as it goes.
        "BatchSetValues" => {}
        "AddVertex" | "AddNormal" | "AddUV" | "AddColor" => {}
        "BatchAdd" if mesh_attr_kind(&arg(args, 1)).is_ok_and(|kind| kind != K_FACE) => {}
        _ => j.layout = true,
    }
    // A huge backlog costs more to replay than a fresh copy.
    if j.verts.len() + j.normals.len() + j.uvs.len() + j.colors.len() > 1 << 20 {
        *j = Journal { layout: true, ..Default::default() };
    }
}

pub fn call(lua: &Lua, m: &mut Mesh, name: &str, args: &MultiValue) -> mlua::Result<Option<MultiValue>> {
    // The call a per-frame vertex painter makes thousands of times: no
    // argument copies, no walk down the name list.
    if name == "SetColor" {
        if let (Some(Value::Number(id)), Some(Value::UserData(u))) = (args.get(1), args.get(2)) {
            if let (Ok(c), Some((K_COLOR, _, _))) = (u.borrow::<LColor3>(), parse(*id)) {
                if let Some(x) = m.colors.get_mut(*id as u64) {
                    x.0 = c.0.map(color_channel);
                    return Ok(Some(MultiValue::new()));
                }
            }
        }
    }
    // (anything but a read or a plain value write may change which faces
    // use a vertex)
    if !(name.starts_with("Get")
        || name.starts_with("BatchGet")
        || name.starts_with("Find")
        || name.starts_with("Raycast")
        || matches!(name, "SetPosition" | "SetNormal" | "ResetNormal" | "SetUV" | "SetColor" | "SetColorAlpha" | "BatchSetValues"))
    {
        m.vert_faces = Default::default();
    }
    let a1 = arg(args, 1);
    let a2 = arg(args, 2);
    let a3 = arg(args, 3);
    let id1 = idv(&a1);
    let r = match name {
        "AddVertex" => {
            check_fixed(lua, m)?;
            let p = v3(&a1).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            one(Value::Number(m.add_vertex(p) as f64))
        }
        "AddNormal" => {
            check_fixed(lua, m)?;
            let n = v3(&a1);
            one(Value::Number(m.add_normal(n) as f64))
        }
        "AddUV" => {
            check_fixed(lua, m)?;
            let p = v2(&a1).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            one(Value::Number(m.add_uv(p) as f64))
        }
        "AddColor" => {
            check_fixed(lua, m)?;
            let c = ud::<LColor3>(&a1).map(|c| c.0).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let a = num(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))? as f32;
            one(Value::Number(m.add_color(c, a) as f64))
        }
        "AddTriangle" => {
            check_fixed(lua, m)?;
            let vs = [loose_id(&a1) as i64, loose_id(&a2) as i64, loose_id(&a3) as i64];
            let mut ok = Vec::with_capacity(3);
            for v in vs {
                ok.push(triangle_vertex(m, v)?);
            }
            one(Value::Number(m.add_face(&ok)? as f64))
        }
        "AddFace" => {
            // Adapted from `roblox-engine-emulator` `src/meshes.rs` AddFace.
            check_fixed(lua, m)?;
            if matches!(a1, Value::Table(_)) {
                return Err(rt_err(
                    "AddFace takes vertex IDs as separate arguments, e.g. AddFace(v0, v1, v2).",
                ));
            }
            let count = args.len().saturating_sub(1);
            if count != 3 && count != 4 {
                return Err(rt_err(format!(
                    "AddFace called with {count} vertices, currently only supports 3 or 4 vertices"
                )));
            }
            let mut ids = Vec::with_capacity(count);
            for at in 1..=count {
                ids.push(luau_int64_arg(&arg(args, at), at + 1, None)?);
            }
            let mut ok = Vec::with_capacity(count);
            for v in ids {
                ok.push(triangle_vertex(m, v)?);
            }
            one(Value::Number(m.add_face(&ok)? as f64))
        }
        "RemoveFace" => {
            check_fixed(lua, m)?;
            if !matches!(parse(id1), Some((K_FACE, _, _))) {
                return Err(want_removable(id1, K_FACE));
            }
            let fid = id1 as u64;
            if m.faces.get(fid).is_none() {
                return Err(rt_err("Invalid faceId"));
            }
            if let Some(f) = m.faces.remove(fid) {
                m.forget_unused_defaults(fid, &f.v);
            }
            none()
        }
        "BatchRemove" => {
            check_fixed(lua, m)?;
            if args.len() != 2 {
                return Err(rt_err("BatchRemove: expects 1 argument (faceIds)"));
            }
            let Value::Table(t) = &a1 else {
                return Err(rt_err("BatchRemove: faceIds must be an array"));
            };
            let n = t.raw_len();
            let ids = batch::Ids::read(lua, t)?;
            let mut ok = Vec::with_capacity(n);
            for i in 1..=n {
                let id = loose_id(&ids.at(i)?);
                if !matches!(parse(id), Some((K_FACE, _, _))) {
                    return Err(want_removable(id, K_FACE));
                }
                let fid = id as u64;
                if m.faces.get(fid).is_none() {
                    return Err(rt_err("Invalid faceId"));
                }
                ok.push(fid);
            }
            m.batch_remove(&ok);
            none()
        }
        "RemoveUnused" => {
            check_fixed(lua, m)?;
            one(list(lua, m.remove_unused())?)
        }
        "Clear" => {
            check_fixed(lua, m)?;
            let (n, gen, fixed, live) = (m.n, m.gen, m.fixed, m.live);
            *m = Mesh { n, gen, fixed, live, ..Default::default() };
            none()
        }
        "GetVertices" => one(list(lua, m.verts.ordered_ids())?),
        "GetFaces" => one(list(lua, m.faces.ordered_ids())?),
        "GetNormals" => one(list(lua, m.normals.ordered_ids())?),
        "GetUVs" => one(list(lua, m.uvs.ordered_ids())?),
        "GetColors" => one(list(lua, m.colors.ordered_ids())?),
        "GetBones" => one(list(lua, m.bones.ordered_ids())?),
        "GetPosition" => {
            let v = m.check(id1, K_VERTEX)?;
            one(v3v(lua, m.pos(v).unwrap_or(Vec3::ZERO))?)
        }
        "SetPosition" => {
            let v = m.check(id1, K_VERTEX)?;
            let p = v3(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            m.verts.get_mut(v).expect("checked").p = p;
            none()
        }
        "GetNormal" => {
            let n = m.check(id1, K_NORMAL)?;
            one(v3v(lua, m.normal_value(n).unwrap_or(Vec3::ZERO))?)
        }
        "SetNormal" => {
            let n = m.check(id1, K_NORMAL)?;
            let v = v3(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            *m.normals.get_mut(n).expect("checked") = Normal { v, auto: false };
            none()
        }
        "ResetNormal" => {
            let n = m.check(id1, K_NORMAL)?;
            m.normals.get_mut(n).expect("checked").auto = true;
            none()
        }
        "GetUV" => {
            let u = m.check(id1, K_UV)?;
            one(v2v(lua, *m.uvs.get(u).expect("checked"))?)
        }
        "SetUV" => {
            let u = m.check(id1, K_UV)?;
            let v = v2(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            *m.uvs.get_mut(u).expect("checked") = v;
            none()
        }
        "GetColor" => {
            let c = m.check(id1, K_COLOR)?;
            one(colv(lua, m.colors.get(c).expect("checked").0)?)
        }
        "GetColorAlpha" => {
            let c = m.check(id1, K_COLOR)?;
            one(Value::Number(m.colors.get(c).expect("checked").1 as f64))
        }
        "SetColor" => {
            let c = m.check(id1, K_COLOR)?;
            let v = ud::<LColor3>(&a2).ok_or_else(|| {
                if a2.is_nil() { rt_err("Argument 2 missing or nil") }
                else { rt_err(format!("Unable to cast {} to Color3", lua_type_name(&a2))) }
            })?;
            m.colors.get_mut(c).expect("checked").0 = v.0.map(color_channel);
            none()
        }
        "SetColorAlpha" => {
            let c = m.check(id1, K_COLOR)?;
            let a = lua.coerce_number(a2.clone())?.ok_or_else(|| {
                if a2.is_nil() { rt_err("Argument 2 missing or nil") }
                else if ud::<LColor3>(&a2).is_some() { rt_err("Unable to cast Color3 to float") }
                else { rt_err(format!("Unable to cast {} to float", lua_type_name(&a2))) }
            })?;
            m.colors.get_mut(c).expect("checked").1 = color_channel(a as f32);
            none()
        }
        "GetFaceVertices" | "GetFaceNormals" | "GetFaceUVs" | "GetFaceColors" => {
            if args.len() != 2 {
                return Err(rt_err("EditableMesh function: expects 1 argument"));
            }
            if !matches!(a1, Value::Integer(_) | Value::Number(_)) {
                return Err(rt_err(format!("invalid argument #2 to '{name}' (int64 expected, got {})", a1.type_name())));
            }
            let f = m.face(id1)?;
            let l = match name {
                "GetFaceVertices" => &f.v,
                "GetFaceNormals" => &f.n,
                "GetFaceUVs" => &f.uv,
                _ => &f.c,
            };
            one(list(lua, l.clone())?)
        }
        "SetFaceVertices" => {
            let fid = m.check(id1, K_FACE)?;
            let Value::Table(t) = &a2 else {
                return Err(rt_err("SetFaceVertices: second argument should be an array"));
            };
            let len = t.raw_len();
            if len != 3 && len != 4 {
                return Err(rt_err("SetFaceVertices: only 3 or 4 vertices supported"));
            }
            let mut ok = Vec::with_capacity(len);
            for i in 1..=len {
                let raw: Value = t.raw_get(i)?;
                let id = loose_id(&raw);
                ok.push(m.check(id, K_VERTEX)?);
            }
            let old_len = m.faces.get(fid).expect("checked").v.len();
            if len > old_len {
                let [dn, du, dc] = m.vertex_defaults(ok[3]);
                let f = m.faces.get_mut(fid).expect("checked");
                f.v = ok;
                f.n.push(dn);
                f.uv.push(du);
                f.c.push(dc);
            } else {
                let f = m.faces.get_mut(fid).expect("checked");
                f.v = ok;
                f.n.truncate(len);
                f.uv.truncate(len);
                f.c.truncate(len);
            }
            // (every corner comes to the front of its vertex's faces: REE
            // editable_mesh_vertex_batch "touch-vertices-same",
            // "vertex-attributes-moved-face")
            m.stamp_face(fid);
            none()
        }
        "SetFaceNormals" | "SetFaceUVs" | "SetFaceColors" => {
            let (kind, which) = match name {
                "SetFaceNormals" => (K_NORMAL, 0),
                "SetFaceUVs" => (K_UV, 1),
                _ => (K_COLOR, 2),
            };
            let fid = m.check(id1, K_FACE)?;
            let Value::Table(t) = &a2 else {
                return Err(rt_err("EditableMesh function: second argument should be a table"));
            };
            let need = m.faces.get(fid).expect("checked").v.len();
            let len = t.raw_len();
            if len != need {
                return Err(rt_err("Number of attributes provided does not match face"));
            }
            for i in 1..=len {
                let raw: Value = t.raw_get(i)?;
                let id = loose_id(&raw);
                let checked = m.check(id, kind)?;
                m.set_corner(fid, i - 1, which, checked);
            }
            none()
        }
        "GetVertexFaces" => {
            if args.len() != 2 {
                return Err(rt_err("EditableMesh function: expects 1 argument"));
            }
            if !matches!(a1, Value::Integer(_) | Value::Number(_)) {
                return Err(rt_err(format!("invalid argument #2 to '{name}' (int64 expected, got {})", a1.type_name())));
            }
            let v = m.check(id1, K_VERTEX)?;
            m.ask_around();
            one(list(lua, m.vertex_faces_lifo(v, true))?)
        }
        "GetAdjacentVertices" => {
            let v = m.check(id1, K_VERTEX)?;
            m.ask_around();
            // (its faces in GetVertexFaces' order, the latest corner first:
            // REE editable_mesh_quads "quad-lists ... v1=f{5:2,5:1}...
            // a{1:4,1:2,1:5,1:3}")
            // Each corner gives its incoming then its outgoing edge's other
            // end; an edge whose twin (the same edge the other way round) was
            // given already is skipped, one the same way round is not (REE
            // editable_mesh_vertex_batch "vertex-singles ... v1 ...
            // a{1:4,1:3,1:2}; v2 ... a{1:5,1:3,1:1,1:3}").
            let mut out: Vec<u64> = Vec::new();
            let mut given: Vec<(u64, u64)> = Vec::new();
            for (fid, k) in m.vertex_corners_latest(v) {
                let Some(f) = m.faces.get(fid) else { continue };
                let n = f.v.len();
                let (p, q) = (f.v[(k + n - 1) % n], f.v[(k + 1) % n]);
                for (x, edge) in [(p, (p, v)), (q, (v, q))] {
                    if x != v && !given.contains(&(edge.1, edge.0)) {
                        given.push(edge);
                        out.push(x);
                    }
                }
            }
            one(list(lua, out)?)
        }
        "GetAdjacentFaces" => {
            let fid = m.check(id1, K_FACE)?;
            let f = m.faces.get(fid).expect("checked");
            let edges = |f: &Face| -> Vec<(u64, u64)> {
                let n = f.v.len();
                (0..n).map(|k| (f.v[k], f.v[(k + 1) % n])).collect()
            };
            let mine = edges(f);
            let out: Vec<u64> = m
                .faces
                .iter()
                .filter(|(id, g)| *id != fid && edges(g).iter().any(|(a, b)| mine.contains(&(*b, *a))))
                .map(|(id, _)| id)
                .collect();
            one(list(lua, out)?)
        }
        "GetCenter" => one(v3v(lua, m.bounds().map(|(lo, hi)| (lo + hi) * 0.5).unwrap_or(Vec3::ZERO))?),
        "GetSize" => one(v3v(lua, m.bounds().map(|(lo, hi)| hi - lo).unwrap_or(Vec3::ZERO))?),
        "RaycastLocal" => {
            let o = v3(&a1).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let d = v3(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            let mut best: Option<(f32, u64, Vec3, [u64; 3])> = None;
            for (fid, f, k) in m.query_tris() {
                let (Some(p0), Some(p1), Some(p2)) = (m.pos(f.v[k[0]]), m.pos(f.v[k[1]]), m.pos(f.v[k[2]])) else { continue };
                if let Some((t, bary)) = ray_tri(o, d, [p0, p1, p2]) {
                    if best.is_none_or(|b| t < b.0) {
                        best = Some((t, fid, bary, [f.v[k[0]], f.v[k[1]], f.v[k[2]]]));
                    }
                }
            }
            match best {
                None => none(),
                Some((t, f, b, vs)) => Ok(MultiValue::from_iter([
                    Value::Number(f as f64),
                    v3v(lua, o + d * t)?,
                    v3v(lua, b)?,
                    Value::Number(vs[0] as f64),
                    Value::Number(vs[1] as f64),
                    Value::Number(vs[2] as f64),
                ])),
            }
        }
        "FindClosestPointOnSurface" => {
            let p = v3(&a1).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let mut best: Option<(f32, u64, Vec3, Vec3, [u64; 3])> = None;
            for (fid, f, k) in m.query_tris() {
                let (Some(q0), Some(q1), Some(q2)) = (m.pos(f.v[k[0]]), m.pos(f.v[k[1]]), m.pos(f.v[k[2]])) else { continue };
                let (c, bary) = Mesh::closest_on_tri(p, q0, q1, q2);
                let d = c.distance_squared(p);
                if best.is_none_or(|b| d < b.0) {
                    best = Some((d, fid, c, bary, [f.v[k[0]], f.v[k[1]], f.v[k[2]]]));
                }
            }
            match best {
                None => return Err(rt_err("EditableMesh Error: Empty Result")),
                Some((_, f, c, b, vs)) => Ok(MultiValue::from_iter([
                    Value::Number(f as f64),
                    v3v(lua, c)?,
                    v3v(lua, b)?,
                    Value::Number(vs[0] as f64),
                    Value::Number(vs[1] as f64),
                    Value::Number(vs[2] as f64),
                ])),
            }
        }
        "FindClosestVertex" => {
            let p = v3(&a1).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            // (a tie goes to the lowest slot, a reused slot's new vertex
            // included: REE editable_mesh_queries "closest-order ... 1:2",
            // "sorted-generations ... 9:1")
            let best = m
                .verts
                .iter()
                .map(|(id, v)| (id, v.p.distance_squared(p)))
                .min_by(|a, b| a.1.total_cmp(&b.1).then((a.0 & 0xffff_ffff).cmp(&(b.0 & 0xffff_ffff))));
            one(Value::Number(best.map(|b| b.0).unwrap_or(0) as f64))
        }
        "FindVerticesWithinSphere" => {
            let r = num(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))? as f32;
            let c = v3(&a1).ok_or_else(|| rt_err("Argument 1 missing or nil"))?;
            let reach = r * r;
            one(list(lua, m.verts.iter().filter(|(_, v)| v.p.distance_squared(c) <= reach).map(|(i, _)| i))?)
        }
        "BatchAdd" => {
            check_fixed(lua, m)?;
            if args.len() < 3 {
                return Err(rt_err("BatchAdd: expects at least 2 arguments (attr, data)"));
            }
            let kind = mesh_attr_kind(&a1)?;
            let (label, expects, wanted) = match kind {
                K_VERTEX => ("Vertex", "1 argument (positions)", 1usize),
                K_NORMAL => ("Normal", "1 argument (normals)", 1),
                K_COLOR => ("Color", "2 arguments (colors, alphas)", 2),
                K_UV => ("UV", "1 argument (uvs)", 1),
                _ => ("Face", "1 argument (vertexIds)", 1),
            };
            let prefix = format!("BatchAdd(Enum.MeshAttribute.{label}, ...)");
            if args.len() - 2 != wanted {
                return Err(rt_err(format!("{prefix}: expects {expects}")));
            }
            let array = |at: usize, field: &str| match arg(args, at) {
                Value::Table(t) => Ok(t),
                _ => Err(rt_err(format!("{prefix}: {field} must be an array"))),
            };
            let wrong = |expected: &str, number: i32, v: &Value| {
                crate::cmeta::located(format!(
                    "invalid argument #{number} ({expected} expected, got {})",
                    lua_typeof(v)
                ))
            };
            let out: Vec<u64> = match kind {
                // All elements exist before the first value is read: a value
                // of the wrong type leaves them behind, as it does in Studio.
                K_VERTEX => {
                    let items = array(2, "positions")?;
                    let ids: Vec<u64> = (0..items.raw_len()).map(|_| m.add_vertex(Vec3::ZERO)).collect();
                    let read = batch::elements::<Vec3>(lua, &items)?;
                    for (&id, &p) in ids.iter().zip(&read) {
                        m.verts.get_mut(id).expect("made").p = p;
                    }
                    for i in read.len()..ids.len() {
                        let item: Value = items.raw_get(i + 1)?;
                        m.verts.get_mut(ids[i]).expect("made").p = v3(&item).ok_or_else(|| wrong("Vector3", -1, &item))?;
                    }
                    ids
                }
                K_NORMAL => {
                    let items = array(2, "normals")?;
                    let normals = &mut *m.normals;
                    let ids: Vec<u64> =
                        (0..items.raw_len()).map(|_| normals.add(Normal { v: Vec3::ZERO, auto: true })).collect();
                    let read = batch::elements::<Vec3>(lua, &items)?;
                    for (&id, &v) in ids.iter().zip(&read) {
                        *normals.get_mut(id).expect("made") = Normal { v, auto: false };
                    }
                    for i in read.len()..ids.len() {
                        let item: Value = items.raw_get(i + 1)?;
                        if !item.is_nil() {
                            let v = v3(&item).ok_or_else(|| wrong("Vector3", -1, &item))?;
                            *normals.get_mut(ids[i]).expect("made") = Normal { v, auto: false };
                        }
                    }
                    ids
                }
                K_COLOR => {
                    let colors = array(2, "colors")?;
                    let alphas = array(3, "alphas")?;
                    if colors.raw_len() != alphas.raw_len() {
                        return Err(rt_err(format!("{prefix}: colors and alphas arrays must be the same length")));
                    }
                    let slots = &mut *m.colors;
                    let ids: Vec<u64> = (0..colors.raw_len()).map(|_| slots.add(([1.0; 3], 1.0))).collect();
                    let rgb = batch::elements::<[f32; 3]>(lua, &colors)?;
                    let opacity = batch::elements::<f64>(lua, &alphas)?;
                    for (i, &id) in ids.iter().enumerate() {
                        let rgb = match rgb.get(i) {
                            Some(&rgb) => rgb,
                            None => {
                                let item: Value = colors.raw_get(i + 1)?;
                                ud::<LColor3>(&item).ok_or_else(|| wrong("Color3", 5, &item))?.0
                            }
                        };
                        let alpha = match opacity.get(i) {
                            Some(&a) => a,
                            None => match alphas.raw_get::<Value>(i + 1)? {
                                Value::Integer(n) => n as f64,
                                Value::String(s) => s.to_str().ok().and_then(|t| t.trim().parse::<f64>().ok()).unwrap_or(0.0),
                                _ => 0.0,
                            },
                        };
                        *slots.get_mut(id).expect("made") = (rgb.map(color_channel), color_channel(alpha as f32));
                    }
                    ids
                }
                K_UV => {
                    let items = array(2, "uvs")?;
                    let uvs = &mut *m.uvs;
                    let ids: Vec<u64> = (0..items.raw_len()).map(|_| uvs.add(Vec2::ZERO)).collect();
                    let read = batch::elements::<Vec2>(lua, &items)?;
                    for (&id, &uv) in ids.iter().zip(&read) {
                        *uvs.get_mut(id).expect("made") = uv;
                    }
                    for i in read.len()..ids.len() {
                        let item: Value = items.raw_get(i + 1)?;
                        *uvs.get_mut(ids[i]).expect("made") = v2(&item).ok_or_else(|| wrong("Vector2", 4, &item))?;
                    }
                    ids
                }
                _ => {
                    let Value::Table(items) = arg(args, 2) else {
                        return Err(rt_err(format!("{prefix}: vertexIds must be a 2D array")));
                    };
                    let rows = batch::Rows::read(lua, &items)?;
                    let mut faces: Vec<Vec<u64>> = Vec::with_capacity(rows.len());
                    for index in 1..=rows.len() {
                        let Some(row) = rows.at(index)? else {
                            return Err(rt_err(format!("{prefix}: element {index} must be an array of 3 or 4 vertex ids")));
                        };
                        let n = row.len();
                        if !(3..=4).contains(&n) {
                            return Err(rt_err(format!("{prefix}: element {index} must have 3 or 4 vertex ids, got {n}")));
                        }
                        let mut vs = Vec::with_capacity(n);
                        for k in 1..=n {
                            vs.push(m.check(idv(&row.at(k)?), K_VERTEX)?);
                        }
                        faces.push(vs);
                    }
                    m.faces.reserve_slots(faces.len());
                    let slots: Vec<usize> = (0..faces.len()).map(|_| m.faces.take_slot()).collect();
                    let mut made: Vec<Option<Face>> = vec![None; faces.len()];
                    for quads in [false, true] {
                        for (index, vs) in faces.iter().enumerate() {
                            if (vs.len() == 4) == quads {
                                made[index] = Some(m.build_face_data(vs));
                            }
                        }
                    }
                    let mut ids = Vec::with_capacity(faces.len());
                    for (face, slot) in made.into_iter().zip(slots) {
                        let id = m.faces.put_slot(slot, face.expect("made"));
                        m.stamp_face(id);
                        ids.push(id);
                    }
                    ids
                }
            };
            one(list(lua, out)?)
        }
        "BatchSetValues" => {
            if args.len() != 3 {
                return Err(rt_err("BatchSetValues: expects 2 arguments (ids, values)"));
            }
            let Value::Table(ids) = &a1 else {
                return Err(rt_err("BatchSetValues: ids must be an array"));
            };
            let n = ids.raw_len();
            let values = match &a2 {
                Value::Table(t) if t.raw_len() == n => Some(t),
                Value::Table(_) => return Err(rt_err("BatchSetValues: ids and values arrays must be the same length")),
                Value::Nil => None,
                _ => return Err(rt_err("BatchSetValues: values must be an array or nil")),
            };
            if n == 0 {
                return Ok(Some(MultiValue::new()));
            }
            let kind = batch_kind(ids, name)?;
            if values.is_none() && kind != K_NORMAL {
                return Err(rt_err("BatchSetValues: values may only be nil for normals"));
            }
            // The first value selects one color channel mode for the whole
            // call. Studio retains preceding writes if a later element fails.
            let (written, mut alpha) = match (kind, values) {
                (_, Some(t)) => native_batch_prefix(lua, m, kind, ids, t, n)?,
                _ => (0, false),
            };
            if written == n {
                return Ok(Some(MultiValue::new()));
            }
            let ids = batch::Ids::read(lua, ids)?;
            for i in written + 1..=n {
                let raw = idv(&ids.at(i)?);
                let value = match values {
                    Some(t) => t.raw_get::<Value>(i)?,
                    None => Value::Nil,
                };
                let v = &value;
                match kind {
                    K_VERTEX => {
                        let vertex = m.verts.batch_value(raw)?;
                        vertex.p = v3(v).ok_or_else(|| batch_type_error(-1, "Vector3", v))?;
                    }
                    K_NORMAL => {
                        let normal = m.normals.batch_value(raw)?;
                        *normal = if values.is_none() {
                            Normal { v: Vec3::ZERO, auto: true }
                        } else {
                            Normal { v: v3(v).ok_or_else(|| batch_type_error(-1, "Vector3", v))?, auto: false }
                        };
                    }
                    K_UV => {
                        let uv = m.uvs.batch_value(raw)?;
                        *uv = v2(v).ok_or_else(|| batch_type_error(4, "Vector2", v))?;
                    }
                    K_COLOR => {
                        let slot = m.colors.batch_value(raw)?;
                        let number = match v {
                            Value::String(_) => lua.coerce_number(value.clone())?,
                            _ => num(v),
                        };
                        if i == 1 { alpha = number.is_some(); }
                        // Keep validation and prefix writes in input order. Only
                        // a change in the stored channel can dirty the viewer.
                        if alpha {
                            let a = number.ok_or_else(|| batch_type_error(-1, "number", v))?;
                            if !write_alpha(&mut slot.1, a) { continue; }
                        } else {
                            let rgb = ud::<LColor3>(v).ok_or_else(|| batch_type_error(4, "Color3", v))?;
                            if !write_rgb(&mut slot.0, rgb) { continue; }
                        }
                    }
                    _ => unreachable!(),
                }
                record_batch_change(&mut m.journal, m.live, kind, raw);
            }
            none()
        }
        "BatchGetValues" => {
            if args.len() != 2 {
                return Err(rt_err("BatchGetValues: expects 1 argument (ids)"));
            }
            let Value::Table(ids) = &a1 else {
                return Err(rt_err("BatchGetValues: ids must be an array"));
            };
            let n = ids.raw_len();
            let kind = if n == 0 { K_COLOR } else { batch_kind(ids, name)? };
            let ids = batch::Ids::read(lua, ids)?;
            let mut found = Vec::with_capacity(n);
            for i in 1..=n {
                found.push(m.check(idv(&ids.at(i)?), kind)?);
            }
            match kind {
                K_VERTEX => {
                    let out: Vec<Vec3> = found.iter().map(|&id| m.pos(id).expect("checked")).collect();
                    one(batch::array(lua, &out)?)
                }
                K_NORMAL => {
                    // One automatic normal walks the faces; more share a walk.
                    let several = found.iter().filter(|&&id| m.normal_is_auto(id)).nth(1).is_some();
                    let automatic = several.then(|| m.auto_normals());
                    let value = |&id: &u64| match &automatic {
                        Some(all) if m.normal_is_auto(id) => all.get(&id).copied().unwrap_or(Vec3::ZERO),
                        _ => m.normal_value(id).expect("checked"),
                    };
                    let out: Vec<Vec3> = found.iter().map(value).collect();
                    one(batch::array(lua, &out)?)
                }
                K_UV => {
                    let out: Vec<Vec2> = found.iter().map(|&id| *m.uvs.get(id).expect("checked")).collect();
                    one(batch::array(lua, &out)?)
                }
                _ => {
                    let (rgb, alphas): (Vec<[f32; 3]>, Vec<f64>) = found
                        .iter()
                        .map(|&id| m.colors.get(id).map(|c| (c.0, f64::from(c.1))).expect("checked"))
                        .unzip();
                    Ok(MultiValue::from_iter([batch::array(lua, &rgb)?, batch::array(lua, &alphas)?]))
                }
            }
        }
        "BatchGetVertexAttributes" => {
            const METHOD: &str = "BatchGetVertexAttributes";
            if args.len() != 3 {
                return Err(rt_err(format!("{METHOD}: expects 2 arguments (attr, vertexIds)")));
            }
            let kind = mesh_attr_kind(&a1)?;
            if kind == K_VERTEX {
                return Err(rt_err(format!("{METHOD}: Enum.MeshAttribute.Vertex is not supported")));
            }
            let Value::Table(arr) = &a2 else {
                return Err(rt_err(format!("{METHOD}: ids must be an array")));
            };
            let n = arr.raw_len();
            let ids = batch::Ids::read(lua, arr)?;
            let (mut out, mut ends) = (Vec::with_capacity(n), Vec::with_capacity(n));
            for i in 1..=n {
                let v = m.check(elem_id_num(&ids.at(i)?, METHOD, "id", i)?, K_VERTEX)?;
                m.ask_around();
                match attr_slot(kind) {
                    Some(w) => out.append(&mut m.vertex_corners(v, w)),
                    None => out.append(&mut m.vertex_faces_lifo(v, true)),
                }
                ends.push(out.len());
            }
            one(batch::arrays(lua, &out, &ends)?)
        }
        "BatchGetFaceAttributes" => {
            const METHOD: &str = "BatchGetFaceAttributes";
            if args.len() != 3 {
                return Err(rt_err(format!("{METHOD}: expects 2 arguments (attr, faceIds)")));
            }
            let kind = mesh_attr_kind(&a1)?;
            if kind == K_FACE {
                return Err(rt_err(format!("{METHOD}: Enum.MeshAttribute.Face is not supported")));
            }
            let Value::Table(arr) = &a2 else {
                return Err(rt_err(format!("{METHOD}: ids must be an array")));
            };
            let n = arr.raw_len();
            let ids = batch::Ids::read(lua, arr)?;
            let (mut out, mut ends) = (Vec::with_capacity(n * 3), Vec::with_capacity(n));
            for i in 1..=n {
                let f = m.face(elem_id_num(&ids.at(i)?, METHOD, "id", i)?)?;
                out.extend_from_slice(match attr_slot(kind) {
                    Some(w) => corner_list(f, w),
                    None => &f.v,
                });
                ends.push(out.len());
            }
            one(batch::arrays(lua, &out, &ends)?)
        }
        "BatchGetVertexFaceAttributes" => {
            const METHOD: &str = "BatchGetVertexFaceAttributes";
            if args.len() != 4 {
                return Err(rt_err(format!("{METHOD}: expects 3 arguments (attr, vertexIds, faceIds)")));
            }
            let kind = mesh_attr_kind(&a1)?;
            if kind == K_VERTEX {
                return Err(rt_err(format!("{METHOD}: Enum.MeshAttribute.Vertex is not supported")));
            }
            if kind == K_FACE {
                return Err(rt_err(format!("{METHOD}: Enum.MeshAttribute.Face is not supported")));
            }
            let Value::Table(vt) = &a2 else {
                return Err(rt_err(format!("{METHOD}: vertexIds must be an array")));
            };
            let Value::Table(ft) = &a3 else {
                return Err(rt_err(format!("{METHOD}: faceIds must be an array")));
            };
            let n = vt.raw_len();
            if n != ft.raw_len() {
                return Err(rt_err(format!("{METHOD}: vertexIds and faceIds arrays must be the same length")));
            }
            let (vt, ft) = (batch::Ids::read(lua, vt)?, batch::Ids::read(lua, ft)?);
            let mut out = Vec::with_capacity(n);
            for i in 1..=n {
                let vr = vt.at(i)?;
                let fr = ft.at(i)?;
                let v = elem_id_num(&vr, METHOD, "vertexId", i)?;
                let f = elem_id_num(&fr, METHOD, "faceId", i)?;
                let (fid, k) = m.pair_corner(METHOD, i, v, f)?;
                let face = m.faces.get(fid).expect("checked");
                out.push(match attr_slot(kind) {
                    Some(w) => corner_list(face, w)[k],
                    None => face.v[k],
                });
            }
            one(list(lua, out)?)
        }
        "BatchSetFaceAttributes" => {
            const METHOD: &str = "BatchSetFaceAttributes";
            if args.len() != 3 {
                return Err(rt_err(format!("{METHOD}: expects 2 arguments (faceIds, attributeIdArrays)")));
            }
            let Value::Table(ft) = &a1 else {
                return Err(rt_err(format!("{METHOD}: faceIds must be an array")));
            };
            let Value::Table(at) = &a2 else {
                return Err(rt_err(format!("{METHOD}: attributeIdArrays must be an array of arrays")));
            };
            let n = ft.raw_len();
            if n != at.raw_len() {
                return Err(rt_err(format!("{METHOD}: faceIds and attributeIdArrays must be the same length")));
            }
            if n == 0 {
                return Ok(Some(MultiValue::new()));
            }
            let first_arr: Value = at.raw_get(1)?;
            let Value::Table(first_t) = first_arr else {
                return Err(rt_err(format!("{METHOD}: element 1 of attributeIdArrays is not an array")));
            };
            let kind = if first_t.raw_len() > 0 {
                let first_v: Value = first_t.raw_get(1)?;
                let id0 = elem_id_num(&first_v, METHOD, "attributeId", 1)
                    .map_err(|_| rt_err(format!("{METHOD}: attributeId at face 1 corner 1 is not a number")))?;
                parse(id0).map(|p| p.0).unwrap_or(0)
            } else {
                0
            };
            if !matches!(kind, K_VERTEX | K_NORMAL | K_COLOR | K_UV) {
                return Err(rt_err(format!("{METHOD}: unsupported attribute ID type")));
            }
            let (ft, rows) = (batch::Ids::read(lua, ft)?, batch::Rows::read(lua, at)?);
            for i in 1..=n {
                let f_num = elem_id_num(&ft.at(i)?, METHOD, "faceId", i)?;
                let fid = m.check(f_num, K_FACE)?;
                let Some(inner) = rows.at(i)? else {
                    return Err(rt_err(format!("{METHOD}: element {i} of attributeIdArrays is not an array")));
                };
                let corners = m.faces.get(fid).expect("checked").v.len();
                let ilen = inner.len();
                if ilen != corners {
                    return Err(rt_err(format!("{METHOD}: inner array at index {i} has {ilen} elements but face has {corners} corners")));
                }
                if kind == K_VERTEX {
                    let mut ok = Vec::with_capacity(corners);
                    for c in 1..=corners {
                        let cv = inner.at(c)?;
                        let id = elem_id_num(&cv, METHOD, "attributeId", c)
                            .map_err(|_| rt_err(format!("{METHOD}: attributeId at face {i} corner {c} is not a number")))?;
                        ok.push(m.check(id, K_VERTEX)?);
                    }
                    m.faces.get_mut(fid).expect("checked").v = ok;
                    m.stamp_face(fid);
                } else {
                    let w = attr_slot(kind).unwrap();
                    for c in 1..=corners {
                        let cv = inner.at(c)?;
                        let id = elem_id_num(&cv, METHOD, "attributeId", c)
                            .map_err(|_| rt_err(format!("{METHOD}: attributeId at face {i} corner {c} is not a number")))?;
                        let checked = m.check(id, kind)?;
                        m.set_corner(fid, c - 1, w, checked);
                    }
                }
            }
            none()
        }
        "BatchSetVertexFaceAttributes" => {
            const METHOD: &str = "BatchSetVertexFaceAttributes";
            if args.len() != 4 {
                return Err(rt_err(format!("{METHOD}: expects 3 arguments (vertexIds, faceIds, attributeIds)")));
            }
            let Value::Table(vt) = &a1 else {
                return Err(rt_err(format!("{METHOD}: vertexIds must be an array")));
            };
            let n = vt.raw_len();
            let Value::Table(ft) = &a2 else {
                return Err(rt_err(format!("{METHOD}: faceIds must be an array the same size as vertexIds")));
            };
            if ft.raw_len() != n {
                return Err(rt_err(format!("{METHOD}: faceIds must be an array the same size as vertexIds")));
            }
            let Value::Table(xt) = &a3 else {
                return Err(rt_err(format!("{METHOD}: attributeIds must be an array the same size as vertexIds")));
            };
            if xt.raw_len() != n {
                return Err(rt_err(format!("{METHOD}: attributeIds must be an array the same size as vertexIds")));
            }
            if n == 0 {
                return Ok(Some(MultiValue::new()));
            }
            let first_x: Value = xt.raw_get(1)?;
            let x0 = elem_id_num(&first_x, METHOD, "attributeId", 1)?;
            let kind = if x0 >= 0.0 { ((x0 as u64) >> 32) % 8 } else { 0 };
            if !matches!(kind, K_NORMAL | K_COLOR | K_UV) {
                return Err(rt_err(format!("{METHOD}: unsupported attribute ID type {kind}")));
            }
            let which = attr_slot(kind).unwrap();
            let (vt, ft, xt) = (batch::Ids::read(lua, vt)?, batch::Ids::read(lua, ft)?, batch::Ids::read(lua, xt)?);
            for i in 1..=n {
                let vr = vt.at(i)?;
                let fr = ft.at(i)?;
                let xr = xt.at(i)?;
                let v = elem_id_num(&vr, METHOD, "vertexId", i)?;
                let f = elem_id_num(&fr, METHOD, "faceId", i)?;
                let x = elem_id_num(&xr, METHOD, "attributeId", i)?;
                let (fid, k) = m.pair_corner(METHOD, i, v, f)?;
                let checked = m.check(x, kind)?;
                m.set_corner(fid, k, which, checked);
            }
            none()
        }
        "GetVertexFaceNormal" | "GetVertexFaceUV" | "GetVertexFaceColor" => {
            let (fid, k) = m.corner(id1, idv(&a2))?;
            let w = match name {
                "GetVertexFaceNormal" => 0,
                "GetVertexFaceUV" => 1,
                _ => 2,
            };
            one(Value::Number(corner_list(m.faces.get(fid).expect("checked"), w)[k] as f64))
        }
        "SetVertexFaceNormal" | "SetVertexFaceUV" | "SetVertexFaceColor" => {
            let (fid, k) = m.corner(id1, idv(&a2))?;
            let (w, kind) = match name {
                "SetVertexFaceNormal" => (0, K_NORMAL),
                "SetVertexFaceUV" => (1, K_UV),
                _ => (2, K_COLOR),
            };
            let x = m.check(idv(&a3), kind)?;
            m.set_corner(fid, k, w, x);
            none()
        }
        "GetVertexNormals" | "GetVertexUVs" | "GetVertexColors" => {
            if args.len() != 2 {
                return Err(rt_err("EditableMesh function: expects 1 argument"));
            }
            if !matches!(a1, Value::Integer(_) | Value::Number(_)) {
                return Err(rt_err(format!("invalid argument #2 to '{name}' (int64 expected, got {})", a1.type_name())));
            }
            let v = m.check(id1, K_VERTEX)?;
            let w = match name {
                "GetVertexNormals" => 0,
                "GetVertexUVs" => 1,
                _ => 2,
            };
            one(list(lua, m.vertex_corners(v, w))?)
        }
        "GetFacesWithColor" | "GetFacesWithNormal" | "GetFacesWithUV" | "GetVerticesWithColor"
        | "GetVerticesWithNormal" | "GetVerticesWithUV" => {
            if args.len() != 2 {
                return Err(rt_err("EditableMesh function: expects 1 argument"));
            }
            let raw = luau_int64_arg(&a1, 2, Some(name))? as f64;
            let kind = if name.ends_with("Color") {
                K_COLOR
            } else if name.ends_with("Normal") {
                K_NORMAL
            } else {
                K_UV
            };
            let id = m.check(raw, kind)?;
            let corners = m.attr_corners_lifo(id);
            let out: Vec<u64> = corners
                .into_iter()
                .map(|(f, v)| if name.starts_with("GetFaces") { f } else { v })
                .collect();
            one(list(lua, out)?)
        }
        "GetFacesWithAttribute" | "GetVerticesWithAttribute" => {
            let want_faces = name == "GetFacesWithAttribute";
            if args.len() < 2 || a1.is_nil() {
                return Err(rt_err("Argument 1 missing or nil"));
            }
            if !matches!(a1, Value::Integer(_) | Value::Number(_)) {
                let kind_name = match &a1 {
                    Value::Table(_) => "Array",
                    Value::Boolean(_) => "bool",
                    Value::String(_) => "string",
                    _ => a1.type_name(),
                };
                return Err(rt_err(format!("Unable to cast {kind_name} to int64")));
            }
            let raw = luau_int64_arg(&a1, 2, Some(name))? as f64;
            let kind = parse(raw).map(|p| p.0).unwrap_or(0);
            let mut out: Vec<u64> = Vec::new();
            let mut push = |id: u64| {
                if !out.contains(&id) {
                    out.push(id);
                }
            };
            match kind {
                K_VERTEX => {
                    let v = m.check(raw, K_VERTEX)?;
                    if want_faces {
                        for fid in m.vertex_faces_lifo(v, false) {
                            push(fid);
                        }
                    } else if !m.vertex_faces_lifo(v, false).is_empty() {
                        push(v);
                    }
                }
                K_FACE if !want_faces => {
                    let fid = m.check(raw, K_FACE)?;
                    for &v in &m.faces.get(fid).expect("checked").v {
                        push(v);
                    }
                }
                K_NORMAL | K_COLOR | K_UV => {
                    let id = m.check(raw, kind)?;
                    let corners = m.attr_corners_lifo(id);
                    if want_faces {
                        if let Some(&(first_f, first_v)) = corners.first() {
                            push(first_f);
                            for fid in m.vertex_faces_lifo(first_v, false) {
                                push(fid);
                            }
                        }
                    } else {
                        let mut vs: Vec<u64> = corners.into_iter().map(|(_, v)| v).collect();
                        vs.sort_unstable();
                        vs.dedup();
                        for v in vs {
                            push(v);
                        }
                    }
                }
                _ => return Err(rt_err("Invalid attribute type index used")),
            }
            one(list(lua, out)?)
        }
        "IdDebugString" => {
            let id: i64 = match &a1 {
                Value::Nil => return Err(rt_err("Argument 1 missing or nil")),
                Value::Integer(n) => i64::from(*n),
                Value::Number(n) => n.round() as i64,
                Value::String(s) => s
                    .to_str()
                    .ok()
                    .and_then(|st| st.trim().parse::<f64>().ok())
                    .map(|n| n.round() as i64)
                    .ok_or_else(|| rt_err("Unable to cast string to int64"))?,
                other => return Err(rt_err(format!("Unable to cast {} to int64", lua_type_name(other)))),
            };
            let s = if id == 0 || id == i64::MIN {
                "Invalid".to_string()
            } else {
                let u = id as u64;
                let low = (u & 0xffff_ffff) as u32;
                let high = (u >> 32) as u32;
                let kind = (high % 8) as u64;
                let gen = high / 8;
                let letter = match kind {
                    0 => "?",
                    1 => "v",
                    2 => "n",
                    3 => "c",
                    4 => "u",
                    5 => "f",
                    6 => "b",
                    _ => "",
                };
                if gen != 0 {
                    format!("{letter}{low},{}", (gen.wrapping_add(1)) & 0x1fff_ffff)
                } else {
                    format!("{letter}{low}")
                }
            };
            one(Value::String(lua.create_string(&s)?))
        }
        "MergeVertices" => {
            // Adapted from `roblox-engine-emulator` `src/meshes.rs::merge_vertices`.
            let tol = match &a1 {
                Value::Nil => return Err(rt_err("Argument 1 missing or nil")),
                Value::Number(n) => *n as f32,
                Value::Integer(n) => *n as f32,
                Value::Boolean(b) => if *b { 1.0 } else { 0.0 },
                Value::String(s) => s
                    .to_str()
                    .ok()
                    .and_then(|st| st.trim().parse::<f32>().ok())
                    .ok_or_else(|| rt_err("Unable to cast string to float"))?,
                other => return Err(rt_err(format!("Unable to cast {} to float", lua_type_name(other)))),
            };
            let reach = tol * tol;
            // Slot order: lower slot index first.
            let mut vs: Vec<(usize, u64, Vec3)> = m
                .verts
                .items
                .iter()
                .enumerate()
                .filter_map(|(s, v)| v.as_ref().map(|v| (s, mk(K_VERTEX, s, m.verts.gens[s]), v.p)))
                .collect();
            vs.sort_unstable_by_key(|(s, _, _)| *s);
            let mut targets: Vec<(u64, u64)> = Vec::new();
            for i in 0..vs.len() {
                let (_, a, pa) = vs[i];
                for &(_, b, pb) in &vs[..i] {
                    if pa.distance_squared(pb) <= reach {
                        targets.push((a, b));
                        break;
                    }
                }
            }
            let lookup: HashMap<u64, u64> = targets.iter().copied().collect();
            // (a merged vertex's corners go ahead of the target's own, its
            // oldest first: each is restamped in turn from its latest, REE
            // editable_mesh_queries "merge-pair ... {5:2,5:1}",
            // "merge-later-first ... {5:1,5:2}", "merge-chain ... {5:2,5:3}")
            let moved: Vec<(u64, u64, Vec<u64>)> = targets
                .iter()
                .map(|&(from, to)| (from, to, m.vertex_corners_latest(from).into_iter().map(|(fid, _)| fid).collect()))
                .collect();
            for s in m.faces.order.clone() {
                if let Some(f) = m.faces.items[s as usize].as_mut() {
                    for v in f.v.iter_mut() {
                        if let Some(&t) = lookup.get(v) {
                            *v = t;
                        }
                    }
                }
            }
            for (from, to, fids) in moved {
                for fid in fids {
                    m.corner_stamps.remove(&(fid, from));
                    m.stamp_corner(fid, to);
                }
            }
            let mut taken: HashMap<u64, usize> = HashMap::new();
            for &(_, to) in &targets {
                *taken.entry(to).or_insert(0) += 1;
            }
            let t = lua.create_table()?;
            for (from, to) in targets {
                if taken.get(&to).copied().unwrap_or(0) >= 2 {
                    t.raw_set(format!("{from}"), to as f64)?;
                }
            }
            one(Value::Table(t))
        }
        "Triangulate" => {
            // The quads leave first; their triangles then take ids from the
            // end of the new list back and sit where their quad was (REE
            // editable_mesh_quads "triangulate ... 5:1 5:5=v{1,2,3}
            // 5:4=v{3,4,1} 13:2=v{3,6,5} 13:3=v{5,2,3}").
            let mut layout: Vec<(u64, Option<Face>)> = Vec::new();
            let mut quads = Vec::new();
            for fid in m.faces.ids() {
                let f = m.faces.get(fid).expect("listed").clone();
                if f.v.len() != 4 {
                    layout.push((fid, None));
                    continue;
                }
                let p = |i: usize| m.pos(f.v[i]).unwrap_or(Vec3::ZERO);
                let (k1, k2) = if second_diagonal([p(0), p(1), p(2), p(3)]) {
                    ([1, 2, 3], [3, 0, 1])
                } else {
                    ([0, 1, 2], [2, 3, 0])
                };
                let pick = |l: &Vec<u64>, k: [usize; 3]| k.iter().map(|&i| l[i]).collect::<Vec<_>>();
                let tri = |k: [usize; 3]| Face { v: pick(&f.v, k), n: pick(&f.n, k), uv: pick(&f.uv, k), c: pick(&f.c, k) };
                layout.push((0, Some(tri(k1))));
                layout.push((0, Some(tri(k2))));
                quads.push(fid);
            }
            if quads.is_empty() {
                return none().map(Some);
            }
            for q in quads {
                m.faces.remove(q);
            }
            for item in layout.iter_mut().rev() {
                if let Some(f) = item.1.take() {
                    item.0 = m.faces.add(f);
                    m.stamp_face(item.0);
                }
            }
            let order: Vec<u32> = layout.iter().filter_map(|(id, _)| m.faces.slot(*id).map(|s| s as u32)).collect();
            m.faces.order = order;
            none()
        }
        // ---------------------------------------------------------- bones
        "AddBone" => {
            check_fixed(lua, m)?;
            let t = match &a1 {
                Value::Nil => return Err(rt_err("Argument 1 missing or nil")),
                Value::Table(t) => t.clone(),
                other => {
                    return Err(rt_err(format!(
                        "Unable to cast {} to Dictionary",
                        crate::runtime::ext::cast_type_name(other)
                    )));
                }
            };
            for pair in t.clone().pairs::<Value, Value>() {
                let (k, _) = pair?;
                let k = match &k {
                    Value::String(s) => s.to_str()?.to_string(),
                    other => format!("{other:?}"),
                };
                if !matches!(k.as_str(), "Name" | "CFrame" | "Virtual" | "ParentId") {
                    return Err(rt_err(format!("Unexpected entry in table: {k}")));
                }
            }
            let name_raw = match t.get::<Value>("Name")? {
                Value::Nil => return Err(rt_err("Missing bone Name value")),
                Value::String(s) => s.as_bytes().to_vec(),
                _ => return Err(rt_err("Variant cast failed")),
            };
            let name_bytes = name_raw.split(|&b| b == 0).next().unwrap_or(&[]);
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            let cframe = match t.get::<Value>("CFrame")? {
                Value::Nil => return Err(rt_err("Missing bone CFrame value")),
                v => cf(&v).ok_or_else(|| rt_err("Variant cast failed"))?,
            };
            let virt = match t.get::<Value>("Virtual")? {
                Value::Nil => return Err(rt_err("Missing bone Virtual value")),
                Value::Boolean(b) => b,
                _ => return Err(rt_err("Variant cast failed")),
            };
            let parent = match t.get::<Value>("ParentId")? {
                Value::Nil => 0,
                v => m.check(idv(&v), K_BONE)?,
            };
            if name.is_empty() {
                return Err(rt_err("EditableMesh Error: Bone name missing"));
            }
            if name.len() > 100 {
                return Err(rt_err("EditableMesh Error: Bone name too long"));
            }
            if m.bones.iter().any(|(_, b)| b.name == name) {
                return Err(rt_err("EditableMesh Error: Bone name already exists in the mesh"));
            }
            one(Value::Number(m.bones.add(Bone { name, cf: cframe, parent, virt }) as f64))
        }
        "RemoveBone" => {
            check_fixed(lua, m)?;
            let b = m.check(id1, K_BONE)?;
            m.bones.remove(b);
            for s in m.bones.order.clone() {
                if let Some(x) = m.bones.items[s as usize].as_mut() {
                    if x.parent == b {
                        x.parent = 0;
                    }
                }
            }
            let bindings = &mut *m.bindings;
            for &s in &m.verts.order {
                let influences = &mut bindings[s as usize].influences;
                if let Some(i) = influences.iter().position(|&(bone, _)| bone == b) {
                    influences.remove(i);
                }
            }
            m.clear_bone_poses(b);
            none()
        }
        "GetBoneByName" => {
            let s = match &a1 {
                Value::String(s) => s.to_str()?.to_string(),
                _ => return Err(rt_err("Argument 1 missing or nil")),
            };
            let b = m.bones.iter().find(|(_, b)| b.name == s).map(|(i, _)| i);
            one(Value::Number(b.ok_or_else(|| rt_err(format!("No bone named \"{s}\"")))? as f64))
        }
        "GetBoneCFrame" => one(cfv(lua, m.bone(id1)?.cf)?),
        "GetBoneIsVirtual" => one(Value::Boolean(m.bone(id1)?.virt)),
        "GetBoneName" => one(Value::String(lua.create_string(&m.bone(id1)?.name)?)),
        "GetBoneParent" => one(Value::Number(m.bone(id1)?.parent as f64)),
        "SetBoneCFrame" => {
            let b = m.check(id1, K_BONE)?;
            let x = cf(&a2).ok_or_else(|| rt_err("Argument 2 missing or nil"))?;
            m.bones.get_mut(b).expect("checked").cf = x;
            none()
        }
        "SetBoneIsVirtual" => {
            let b = m.check(id1, K_BONE)?;
            let v = !matches!(a2, Value::Nil | Value::Boolean(false));
            let bone = m.bones.get_mut(b).expect("checked");
            let was_virtual = bone.virt;
            bone.virt = v;
            if was_virtual && !v {
                m.clear_bone_poses(b);
            }
            none()
        }
        "SetBoneName" => {
            let b = m.check(id1, K_BONE)?;
            let raw = match &a2 {
                Value::Nil => return Err(rt_err("Argument 2 missing or nil")),
                Value::String(s) => s.as_bytes().to_vec(),
                other => {
                    return Err(rt_err(format!(
                        "Unable to cast {} to string",
                        crate::runtime::ext::cast_type_name(other)
                    )));
                }
            };
            let bytes = raw.split(|&c| c == 0).next().unwrap_or(&[]);
            let s = String::from_utf8_lossy(bytes).into_owned();
            if s.is_empty() {
                return Err(rt_err("EditableMesh Error: Bone name missing"));
            }
            if s.len() > 100 {
                return Err(rt_err("EditableMesh Error: Bone name too long"));
            }
            if m.bones.iter().any(|(id, bone)| id != b && bone.name == s) {
                return Err(rt_err("EditableMesh Error: Bone name already exists in the mesh"));
            }
            m.bones.get_mut(b).expect("checked").name = s;
            none()
        }
        "SetBoneParent" => {
            let b = m.check(id1, K_BONE)?;
            let p = idv(&a2);
            let p = if p == 0.0 { 0 } else { m.check(p, K_BONE)? };
            // A bone can't become its own ancestor.
            let mut at = p;
            while at != 0 {
                if at == b {
                    return Err(rt_err("EditableMesh Error: Invalid bone parent"));
                }
                at = m.bones.get(at).map(|x| x.parent).unwrap_or(0);
            }
            m.bones.get_mut(b).expect("checked").parent = p;
            none()
        }
        "GetVertexBones" => {
            let v = m.check(id1, K_VERTEX)?;
            one(list(lua, m.binding(v).expect("checked").influences.iter().map(|&(bone, _)| bone))?)
        }
        "GetVertexBoneWeights" => {
            let v = m.check(id1, K_VERTEX)?;
            let t = lua.create_table()?;
            for (i, (_, w)) in m.binding(v).expect("checked").influences.iter().enumerate() {
                t.raw_set(i + 1, (*w as f32 / 255.0) as f64)?;
            }
            one(Value::Table(t))
        }
        "SetVertexBones" => {
            let v = m.check(id1, K_VERTEX)?;
            let current = &m.binding(v).expect("checked").influences;
            let mut ok = Vec::new();
            for b in ids_of(&a2) {
                // Replacing bone IDs preserves weights by slot.
                let weight = current.get(ok.len()).map_or(0, |pair| pair.1);
                ok.push((m.check(b, K_BONE)?, weight));
            }
            if ok.len() > 4 {
                return Err(rt_err("More skinning elements than allowed"));
            }
            m.binding_mut(v).expect("checked").influences = ok;
            none()
        }
        "SetVertexBoneWeights" => {
            // Match Studio validation: max 4 elements, finite >= 0.0,
            // quantized via `min(floor(w * 256.0), 255)`.
            let v = m.check(id1, K_VERTEX)?;
            let ws: Vec<f64> = match &a2 {
                Value::Table(t) => t.clone().sequence_values::<f64>().filter_map(Result::ok).collect(),
                _ => Vec::new(),
            };
            if ws.len() > 4 {
                return Err(rt_err("More skinning elements than allowed"));
            }
            let x = m.binding_mut(v).expect("checked");
            if ws.len() != x.influences.len() {
                return Err(rt_err("Number of bone weights provided does not match number of bone ids"));
            }
            for &w in &ws {
                if !w.is_finite() || w < 0.0 {
                    return Err(rt_err(format!("Invalid bone weight: {:.6}", w)));
                }
            }
            // Preserve atomic failure by checking all entries before writing.
            for ((_, slot), w) in x.influences.iter_mut().zip(ws) {
                *slot = ((w as f32 * 256.0).floor().min(255.0)) as u8;
            }
            none()
        }
        // ----------------------------------------------------------- FACS
        "GetFacsPoses" => {
            let t = lua.create_table()?;
            for (i, a) in m.facs.iter().filter(|(_, p)| !p.is_empty()).map(|(a, _)| *a).enumerate() {
                t.raw_set(i + 1, facs_value(lua, a)?)?;
            }
            one(Value::Table(t))
        }
        "GetFacsPose" => {
            let a = facs_arg(&a1)?;
            let pose = m.facs.get(&a).cloned().unwrap_or_default();
            pose_out(lua, &pose)
        }
        "SetFacsPose" => {
            check_fixed(lua, m)?;
            let a = facs_arg(&a1)?;
            let pose = pose_in(m, &a2, &a3)?;
            if pose.is_empty() {
                m.facs.remove(&a);
            } else {
                m.facs.insert(a, pose);
            }
            none()
        }
        "SetFacsBonePose" => {
            check_fixed(lua, m)?;
            let a = facs_arg(&a1)?;
            let b = m.check(idv(&a2), K_BONE)?;
            m.check_virtual(b)?;
            let x = match &a3 {
                Value::Nil => return Err(rt_err("Argument 3 missing or nil")),
                other => cf(other).ok_or_else(|| {
                    rt_err(format!(
                        "Unable to cast {} to CoordinateFrame",
                        crate::runtime::ext::cast_type_name(other)
                    ))
                })?,
            };
            let pose = m.facs.entry(a).or_default();
            let is_id = x.pos.length_squared() == 0.0
                && (x.rot.x_axis - Vec3::X).length_squared() < 1e-12
                && (x.rot.y_axis - Vec3::Y).length_squared() < 1e-12
                && (x.rot.z_axis - Vec3::Z).length_squared() < 1e-12;
            if is_id {
                pose.retain(|(y, _)| *y != b);
                if pose.is_empty() {
                    m.facs.remove(&a);
                }
            } else {
                match pose.iter_mut().find(|(y, _)| *y == b) {
                    Some(p) => p.1 = x,
                    None => {
                        pose.push((b, x));
                        pose.sort_by_key(|(id, _)| *id);
                    }
                }
            }
            none()
        }
        "GetFacsCorrectivePoses" => {
            let t = lua.create_table()?;
            for (i, (acts, _)) in m.correctives.iter().enumerate() {
                let inner = lua.create_table()?;
                for (j, a) in acts.iter().enumerate() {
                    inner.raw_set(j + 1, facs_value(lua, *a)?)?;
                }
                t.raw_set(i + 1, inner)?;
            }
            one(Value::Table(t))
        }
        "GetFacsCorrectivePose" => {
            let acts = corrective_key(&a1)?;
            let pose = m.correctives.iter().find(|(k, _)| *k == acts).map(|(_, p)| p.clone()).unwrap_or_default();
            pose_out(lua, &pose)
        }
        "SetFacsCorrectivePose" => {
            check_fixed(lua, m)?;
            let acts = corrective_key(&a1)?;
            let pose = pose_in(m, &a2, &a3)?;
            if pose.is_empty() {
                m.correctives.retain(|(k, _)| k != &acts);
            } else {
                match m.correctives.iter_mut().find(|(k, _)| *k == acts) {
                    Some(c) => c.1 = pose,
                    None => m.correctives.push((acts, pose)),
                }
            }
            none()
        }
        _ => return Ok(None),
    };
    r.map(Some)
}

fn facs_arg(v: &Value) -> mlua::Result<u32> {
    if let Some(e) = enum_of(v) {
        if e.enum_type == "FacsActionUnit" {
            return Ok(e.value);
        }
        return Err(rt_err(format!("Unable to cast {} to FacsActionUnit", e.enum_type)));
    }
    match v {
        Value::Nil => Err(rt_err("Argument 1 missing or nil")),
        Value::Integer(n) if *n >= 0 && LEnumItem::from_value("FacsActionUnit", *n as u32).is_some() => Ok(*n as u32),
        Value::Number(n) if n.is_finite() => {
            let t = n.trunc();
            if t >= 0.0 && t <= u32::MAX as f64 && LEnumItem::from_value("FacsActionUnit", t as u32).is_some() {
                Ok(t as u32)
            } else {
                Err(rt_err("Unable to cast double to FacsActionUnit"))
            }
        }
        Value::Integer(_) | Value::Number(_) => Err(rt_err("Unable to cast double to FacsActionUnit")),
        Value::String(s) => {
            let name = s.to_str()?.to_string();
            roblox_editor_core::doc::db()
                .enums
                .get("FacsActionUnit")
                .and_then(|e| e.items.get(name.as_str()).copied())
                .ok_or_else(|| rt_err("Unable to cast string to FacsActionUnit"))
        }
        other => Err(rt_err(format!(
            "Unable to cast {} to FacsActionUnit",
            crate::runtime::ext::cast_type_name(other)
        ))),
    }
}

fn corrective_key(v: &Value) -> mlua::Result<Vec<u32>> {
    if matches!(v, Value::Nil) {
        return Err(rt_err("Argument 1 missing or nil"));
    }
    let mut acts: Vec<u32> = match v {
        Value::Table(t) => t
            .clone()
            .sequence_values::<Value>()
            .filter_map(Result::ok)
            .filter_map(|v| facs_arg(&v).ok())
            .collect(),
        _ => Vec::new(),
    };
    if !(2..=3).contains(&acts.len()) {
        return Err(rt_err("Correctives must have 2 or 3 FACS controls"));
    }
    let orig_len = acts.len();
    acts.sort_unstable();
    acts.dedup();
    if acts.len() != orig_len {
        return Err(rt_err("Unable to use actions together in a corrective"));
    }
    Ok(acts)
}

fn pose_in(m: &Mesh, bones: &Value, cframes: &Value) -> mlua::Result<Vec<(u64, Xform)>> {
    let bt = match bones {
        Value::Table(t) => t,
        other => {
            return Err(rt_err(format!(
                "Unable to cast {} to Array",
                crate::runtime::ext::cast_type_name(other)
            )));
        }
    };
    let ct = match cframes {
        Value::Table(t) => t,
        other => {
            return Err(rt_err(format!(
                "Unable to cast {} to Array",
                crate::runtime::ext::cast_type_name(other)
            )));
        }
    };
    let bs: Vec<Value> = bt.clone().sequence_values::<Value>().filter_map(Result::ok).collect();
    let cs: Vec<Value> = ct.clone().sequence_values::<Value>().filter_map(Result::ok).collect();
    if bs.len() != cs.len() {
        return Err(rt_err(format!(
            "boneIds and cframes size mismatch ({} and {})",
            bs.len(),
            cs.len()
        )));
    }
    let mut out: Vec<(u64, Xform)> = Vec::new();
    for (bv, c) in bs.into_iter().zip(cs) {
        let bid = match bv {
            Value::Integer(n) => n as f64,
            Value::Number(n) => n,
            _ => return Err(rt_err("Variant cast failed")),
        };
        let b = m.check(bid, K_BONE)?;
        m.check_virtual(b)?;
        let x = cf(&c).ok_or_else(|| rt_err("Variant cast failed"))?;
        // Repeated ids compose in input order, not last-write-wins
        // (Studio measurements in roblox-engine-emulator, meshes.rs).
        if let Some((_, held)) = out.iter_mut().find(|(id, _)| *id == b) {
            *held = roblox_editor_core::math::cf_mul(held, &x);
        } else {
            out.push((b, x));
        }
    }
    out.retain(|(_, x)| {
        let is_id = x.pos.length_squared() == 0.0
            && (x.rot.x_axis - Vec3::X).length_squared() < 1e-12
            && (x.rot.y_axis - Vec3::Y).length_squared() < 1e-12
            && (x.rot.z_axis - Vec3::Z).length_squared() < 1e-12;
        !is_id
    });
    out.sort_by_key(|(id, _)| *id);
    Ok(out)
}

fn pose_out(lua: &Lua, pose: &[(u64, Xform)]) -> mlua::Result<MultiValue> {
    let bs = lua.create_table()?;
    let cs = lua.create_table()?;
    for (i, (b, x)) in pose.iter().enumerate() {
        bs.raw_set(i + 1, *b as f64)?;
        cs.raw_set(i + 1, cfv(lua, *x)?)?;
    }
    Ok(MultiValue::from_iter([Value::Table(bs), Value::Table(cs)]))
}


#[cfg(test)]
#[test]
fn triangle_snapshot_matches_sparse_normal_storage() {
    let mut m = Mesh::default();
    let [a, b, c, d] = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z].map(|p| m.add_vertex(p));
    for tri in [[a, b, c], [c, b, d], [a, a, a]] {
        m.add_face(&tri).unwrap();
    }
    let centre = Some(Vec3::new(-1.0, 0.0, 3.0));
    let dense = m.to_mesh_bytes_about(centre);
    assert!(matches!(m.snapshot_faces(), SnapshotFaces::Direct(..)));
    // Unused normal IDs must have no effect on the stored vertices.
    for _ in 0..m.faces.order.len() * 3 { m.add_normal(None); }
    assert!(matches!(m.snapshot_faces(), SnapshotFaces::General(..)));
    assert_eq!(dense, m.to_mesh_bytes_about(centre));
}

#[cfg(test)]
#[test]
fn triangle_snapshot_preserves_byte_rounding() {
    for bin in 0..u8::MAX {
        let half = (bin as f32 + 0.5) / 255.0;
        for x in [half.next_down(), half, half.next_up()] {
            assert_eq!(file_color([x; 4]), [(x * 255.0).round() as u8; 4]);
        }
    }
    for x in [f32::NEG_INFINITY, -0.0, 1.0, f32::INFINITY, f32::NAN] {
        assert_eq!(file_color([x; 4]), [(x.clamp(0.0, 1.0) * 255.0).round() as u8; 4]);
    }
}

#[cfg(test)]
#[test]
fn triangle_file_counts_written_corners_and_centres_the_box() {
    let mut m = Mesh::default();
    let points = [Vec3::ZERO, Vec3::X, Vec3::Y];
    let vertices = points.map(|p| m.add_vertex(p));
    let uv = m.add_uv(Vec2::new(0.5, 0.25));
    let color = m.add_color([0.0, 0.5, 1.0], 0.25);
    let face = Face { v: vertices.to_vec(), n: vec![], uv: vec![uv; 3], c: vec![color; 3] };
    let mut missing = face.clone();
    missing.v[1] = 0;
    m.faces.add(missing);
    let (empty, lo, hi) = m.to_mesh_bytes_about(Some(Vec3::X));
    assert_eq!((lo, hi), (Vec3::ZERO, Vec3::ZERO));
    let header = b"version 2.00\n\x0c\0\x28\x0c";
    assert_eq!(empty, [header.as_slice(), &[0; 8]].concat());

    m.faces.add(face);
    let (bytes, lo, hi) = m.to_mesh_bytes_about(Some(Vec3::X));
    let a = Vec3::new(2.0, 0.0, 0.0);
    let b = Vec3::new(1.0, -1.0, 0.0);
    assert_eq!((lo, hi), (-Vec3::Y, a + Vec3::Y));
    let mut expected = header.to_vec();
    expected.extend_from_slice(&6u32.to_le_bytes());
    expected.extend_from_slice(&2u32.to_le_bytes());
    for (ps, n, uv, color) in [
        (points, Vec3::Z, [0.5, 0.25], [0, 128, 255, 64]),
        ([a, b, b], Vec3::Y, [0.0; 2], [255; 4]),
    ] {
        for p in ps {
            for x in [p.x, p.y, p.z, n.x, n.y, n.z, uv[0], uv[1], 0.0] {
                expected.extend_from_slice(&x.to_le_bytes());
            }
            expected.extend_from_slice(&color);
        }
    }
    for index in 0..6u32 {
        expected.extend_from_slice(&index.to_le_bytes());
    }
    assert_eq!(bytes, expected);
}

#[cfg(test)]
mod skinned_file_tests {
    use super::*;

    /// Studio 0.747, CreateEditableMeshAsync on the probe minifig
    /// (a generated 23-bone test mesh): 23 bones in file order, roots'
    /// parent 0, none virtual, each vertex's four stored slots as they are.
    #[test]
    fn skinned_file_keeps_its_skeleton() {
        for bytes in [
            &include_bytes!("../../../checks/mesh-deform/meshes/minifig-v400.mesh")[..],
            &include_bytes!("../../../checks/mesh-deform/meshes/minifig-v600.mesh")[..],
        ] {
            let st = roblox_editor_core::mesh::stored(bytes).unwrap();
            let skin = roblox_editor_core::mesh::parse(bytes).unwrap().skin;
            let m = Mesh::from_stored(&st, skin.as_ref(), None);
            let bones = m.bones.ids();
            assert_eq!(bones.len(), 23);
            assert_eq!(bones[0], (K_BONE << 32) | 1);
            let index = |b: u64| bones.iter().position(|x| *x == b).map(|i| i + 1).unwrap_or(0);
            let parents: Vec<usize> = bones[..6].iter().map(|b| index(m.bones.get(*b).unwrap().parent)).collect();
            assert_eq!(parents, [0, 1, 2, 3, 4, 5]);
            let hips = m.bones.get(bones[1]).unwrap();
            assert_eq!((hips.name.as_str(), hips.cf.pos, hips.virt), ("Hips", Vec3::new(0.0, 2.4, 0.0), false));
            let verts = m.verts.ids();
            assert_eq!(verts.len(), 1006);
            let slots = |i: usize| {
                let v = m.binding(verts[i - 1]).unwrap();
                v.influences.iter().map(|&(b, w)| (index(b), w)).unzip::<_, _, Vec<_>, Vec<_>>()
            };
            assert_eq!(slots(1), (vec![12, 1, 2, 1], vec![220, 20, 15, 0]));
            assert_eq!(slots(500), (vec![16, 4, 5, 1], vec![246, 5, 4, 0]));
            assert_eq!(slots(1000), (vec![22, 23, 21, 1], vec![112, 65, 65, 13]));
            assert!(m.skinned());
        }
    }

    #[test]
    fn editable_mesh_facs_serializes_and_round_trips() {
        let mut m = Mesh::default();
        let v0 = m.add_vertex(Vec3::new(0.0, 0.0, 0.0));
        let v1 = m.add_vertex(Vec3::new(1.0, 0.0, 0.0));
        let v2 = m.add_vertex(Vec3::new(0.0, 1.0, 0.0));
        m.add_face(&[v0, v1, v2]).unwrap();
        let b_jaw = m.bones.add(Bone {
            name: "Jaw".into(),
            cf: Xform { pos: Vec3::new(0.0, -0.5, 0.0), rot: glam::Mat3::IDENTITY },
            parent: 0,
            virt: true,
        });
        for v in [v0, v1, v2] {
            let x = m.binding_mut(v).unwrap();
            x.influences = vec![(b_jaw, 255)];
        }
        let jaw_drop = roblox_editor_core::doc::db().enums["FacsActionUnit"].items["JawDrop"];
        let pucker = roblox_editor_core::doc::db().enums["FacsActionUnit"].items["Pucker"];
        let mut corr = vec![jaw_drop, pucker];
        corr.sort_unstable();
        m.facs.insert(
            jaw_drop,
            vec![(
                b_jaw,
                Xform {
                    pos: Vec3::new(0.0, -0.4, 0.0),
                    rot: glam::Mat3::from_euler(glam::EulerRot::XYZ, 20.0f32.to_radians(), 0.0, 0.0),
                },
            )],
        );
        m.correctives.push((
            corr.clone(),
            vec![(b_jaw, Xform { pos: Vec3::new(0.0, 0.1, 0.0), rot: glam::Mat3::IDENTITY })],
        ));

        let (bytes, _, _) = m.to_mesh_bytes();
        assert!(bytes.starts_with(b"version 5.00\n"));
        let facs = roblox_editor_core::mesh::parse_mesh_facs(&bytes).expect("v5.00 FACS block parsed");
        let posed = roblox_editor_core::mesh::pose(&facs, &|c| match c {
            "JawDrop" => 1.0,
            "Pucker" => 0.5,
            _ => 0.0,
        });
        assert_eq!(posed.len(), 1);
        assert_eq!(posed[0].0, "Jaw");
        assert!((posed[0].1[1] - (-0.35)).abs() < 1e-4, "expected y=-0.35, got {:?}", posed[0].1);
        assert!((posed[0].2[0] - 20.0).abs() < 1e-3, "expected rx=20 deg, got {:?}", posed[0].2);

        // Round-trip back through Mesh::from_stored keeps FACS poses, correctives, and virtual flag.
        let st = roblox_editor_core::mesh::stored(&bytes).unwrap();
        let skin = roblox_editor_core::mesh::parse(&bytes).unwrap().skin;
        let round = Mesh::from_stored(&st, skin.as_ref(), Some(&facs));
        let bid = round.bones.ids()[0];
        assert!(round.bones.get(bid).unwrap().virt);
        assert!(round.facs.contains_key(&jaw_drop));
        assert_eq!(round.correctives.len(), 1);
        assert_eq!(round.correctives[0].0, corr);
    }

    #[test]
    fn studio_envelope_normalization_sums_to_exact_255_across_subsets() {
        // Exact error-diffusion envelope normalization checks:
        let mut p4 = [(0, 64), (1, 64), (2, 64), (3, 64)];
        assert_eq!(Mesh::normalize_studio_envelope(&mut p4, 4), 4);
        assert_eq!(p4.map(|p| p.1), [64, 64, 63, 64]);
        assert_eq!(p4.iter().map(|p| u16::from(p.1)).sum::<u16>(), 255);

        let mut p3 = [(0, 84), (1, 85), (2, 85), (0, 0)];
        assert_eq!(Mesh::normalize_studio_envelope(&mut p3, 3), 3);
        assert_eq!(p3[..3].iter().map(|p| p.1).collect::<Vec<_>>(), vec![85, 86, 84]);
        assert_eq!(p3.iter().map(|p| u16::from(p.1)).sum::<u16>(), 255);

        // Multi-subset skinned EditableMesh (40 bones > 26 per subset) with
        // thousandth weights that previously summed to 254 or 256 in u8.
        let mut m = Mesh::default();
        let mut bone_ids = Vec::new();
        for i in 0..40 {
            bone_ids.push(m.bones.add(Bone {
                name: format!("B{i}"),
                cf: Xform { pos: Vec3::new(i as f32, 0.0, 0.0), rot: glam::Mat3::IDENTITY },
                parent: 0,
                virt: false,
            }));
        }
        let triplets = [[85u8, 85, 84], [64, 64, 64], [128, 128, 0], [50, 50, 50]];
        for t in 0..36usize {
            let v0 = m.add_vertex(Vec3::new(t as f32, 0.0, 0.0));
            let v1 = m.add_vertex(Vec3::new(t as f32 + 1.0, 0.0, 0.0));
            let v2 = m.add_vertex(Vec3::new(t as f32, 1.0, 0.0));
            m.add_face(&[v0, v1, v2]).unwrap();
            let ws = triplets[t % triplets.len()];
            for (k, v) in [v0, v1, v2].into_iter().enumerate() {
                let x = m.binding_mut(v).unwrap();
                let b0 = (t + k) % 40;
                let b1 = (t + k + 1) % 40;
                let b2 = (t + k + 2) % 40;
                let b3 = (t + k + 3) % 40;
                if ws == [64, 64, 64] {
                    x.influences = [b0, b1, b2, b3].map(|i| (bone_ids[i], 64)).to_vec();
                } else {
                    x.influences = [b0, b1, b2].into_iter().zip(ws).map(|(i, w)| (bone_ids[i], w)).collect();
                }
            }
        }
        let (bytes, _, _) = m.to_mesh_bytes();
        let parsed = roblox_editor_core::mesh::parse(&bytes).expect("parse skinned v4.00");
        let skin = parsed.skin.expect("skin present");
        assert_eq!(skin.bones.len(), 40);
        for (i, w) in skin.vertex_weights.iter().enumerate() {
            let sum: u16 = w.iter().map(|&b| u16::from(b)).sum();
            assert_eq!(sum, 255, "vertex {i} weights {w:?} summed to {sum} != 255");
        }
    }

    #[test]
    fn set_vertex_bone_weights_matches_studio_quantization_and_validation() {
        use crate::runtime::{RunMode, Runtime, World};
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(roblox_editor_core::doc::Document::new_place(), RunMode::Run));
        rt.bind_globals().unwrap();
        rt.lua
            .load(
                r#"
                _G.__test_done = false
                _G.__test_err = nil
                task.spawn(function()
                    local ok, err = pcall(function()
                        local as = game:GetService("AssetService")
                        local em = as:CreateEditableMesh()
                        local v0 = em:AddVertex(Vector3.new(10, 0, 0))
                        local v1 = em:AddVertex(Vector3.new(11, 0, 0))
                        local v2 = em:AddVertex(Vector3.new(10, 1, 0))
                        em:AddTriangle(v0, v1, v2)
                        local bs = {}
                        for i = 1, 5 do
                            bs[i] = em:AddBone({ Name = "B" .. i, CFrame = CFrame.new(10, 0, 0), Virtual = false })
                        end
                        local ok5, err5 = pcall(function() em:SetVertexBones(v0, bs) end)
                        assert(not ok5 and string.find(tostring(err5), "More skinning elements than allowed", 1, true), tostring(err5))

                        em:SetVertexBones(v0, { bs[1], bs[2], bs[3], bs[4] })
                        em:SetVertexBoneWeights(v0, { 0.25, 0.25, 0.25, 0.25 })
                        local got = em:GetVertexBoneWeights(v0)
                        for i = 1, 4 do
                            assert(math.abs(got[i] - 64/255) < 1e-6, tostring(got[i]))
                        end
                        local okNeg, errNeg = pcall(function() em:SetVertexBoneWeights(v0, { -0.1, 0.5, 0.5, 0.1 }) end)
                        assert(not okNeg and string.find(tostring(errNeg), "Invalid bone weight", 1, true), tostring(errNeg))
                        local okNan, errNan = pcall(function() em:SetVertexBoneWeights(v0, { 0/0, 0.5, 0.5, 0 }) end)
                        assert(not okNan and string.find(tostring(errNan), "Invalid bone weight", 1, true), tostring(errNan))

                        em:SetVertexBones(v1, {bs[1], bs[2]})
                        em:SetVertexBoneWeights(v1, {0.25, 0.75})
                        local saved = em:GetVertexBoneWeights(v1)
                        em:SetVertexBones(v1, {bs[2], bs[1], bs[3]})
                        local ids, weights = em:GetVertexBones(v1), em:GetVertexBoneWeights(v1)
                        assert(ids[1] == bs[2] and ids[2] == bs[1] and ids[3] == bs[3])
                        assert(weights[1] == saved[1] and weights[2] == saved[2] and weights[3] == 0)
                        assert(not pcall(function() em:SetVertexBoneWeights(v1, {1, 1, -1}) end))
                        assert(not pcall(function() em:SetVertexBoneWeights(v1, {1, 1}) end))
                        assert(em:GetVertexBoneWeights(v1)[1] == saved[1])
                        em:SetVertexBones(v1, {bs[4]})
                        assert(#em:GetVertexBoneWeights(v1) == 1 and em:GetVertexBoneWeights(v1)[1] == saved[1])
                        em:SetVertexBones(v1, {})
                        assert(#em:GetVertexBones(v1) == 0 and #em:GetVertexBoneWeights(v1) == 0)

                        -- Opaque DataModel content from CreateDataModelContentAsync preserves off-center EditableMesh bounds
                        local res, opaque = as:CreateDataModelContentAsync(Content.fromObject(em))
                        assert(res == Enum.CreateContentResult.Success)
                        assert(tostring(opaque) == "Content{SourceType=Opaque}")
                        local mp = as:CreateMeshPartAsync(opaque, { CollisionFidelity = Enum.CollisionFidelity.Box })
                        assert(mp.MeshSize.X > 0.99 and mp.MeshSize.Y > 0.99)
                        em:Destroy()
                    end)
                    if not ok then
                        _G.__test_err = tostring(err)
                    end
                    _G.__test_done = true
                end)
                "#,
            )
            .exec()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !rt.lua.globals().get::<bool>("__test_done").unwrap_or(false)
            && std::time::Instant::now() < deadline
        {
            rt.step(1.0 / 60.0);
            std::thread::yield_now();
        }
        let err: Option<String> = rt.lua.globals().get("__test_err").unwrap();
        assert!(err.is_none(), "lua test error: {err:?}");
        assert!(rt.lua.globals().get::<bool>("__test_done").unwrap(), "lua test timed out");
    }
}

#[cfg(test)]
mod batch_tests {
    #[test]
    fn asset_copies_share_bindings_until_either_topology_changes() {
        use super::*;
        let mut mesh = Mesh::default();
        let ids = [Vec3::ZERO, Vec3::X, Vec3::Y].map(|p| mesh.add_vertex(p));
        let face = mesh.add_face(&ids).unwrap();
        let mut copy = mesh.copy_asset(false);
        assert!(std::ptr::eq(&*mesh.faces, &*copy.faces));
        assert!(std::ptr::eq(&*mesh.corner_stamps, &*copy.corner_stamps));
        let previous = mesh.to_mesh_bytes();
        assert_eq!(copy.to_mesh_bytes(), previous);
        copy.stamp_corner(face, ids[0]);
        assert_ne!(mesh.corner_stamps[&(face, ids[0])], copy.corner_stamps[&(face, ids[0])]);
        assert!(std::ptr::eq(&*mesh.faces, &*copy.faces));
        mesh.add_face(&[ids[2], ids[1], ids[0]]).unwrap();
        assert!(!std::ptr::eq(&*mesh.faces, &*copy.faces));
        assert_eq!(copy.to_mesh_bytes(), previous);
        copy.faces.remove(face).unwrap();
        assert!(mesh.faces.get(face).is_some());
    }

    #[test]
    fn batch_remove_preserves_defaults_at_last_incident_removal() {
        use super::*;
        let mut m = Mesh::default();
        let [v, a, b, c] = [Vec3::ZERO, Vec3::X, Vec3::Y, Vec3::Z].map(|p| m.add_vertex(p));
        // Loaded faces have no corner stamps. The tail will move twice
        // after the last removal touching v, ending before the other face.
        let [first, other, second, tail, incident] =
            [[a, b, c], [v, a, b], [a, c, b], [v, v, a], [v, b, c]].map(|vs| {
                let face = m.build_face_data(&vs);
                m.faces.add(face)
            });
        let color = m.add_color([0.5; 3], 1.0);
        m.faces.get_mut(tail).unwrap().c[0] = color;
        m.batch_remove(&[incident, second, second, first]);
        assert_eq!(m.faces.ids(), [tail, other]);
        assert_eq!(m.build_face_data(&[v, a, b]).c[0], color);
        assert_eq!(m.faces.free.len(), 3);
    }

    #[test]
    fn remove_unused_preserves_swap_order_and_slot_reuse() {
        use super::*;
        let mut m = Mesh::default();
        let v = [Vec3::ZERO, Vec3::X, Vec3::Y].map(|p| m.add_vertex(p));
        let face = m.build_face_data(&v);
        let fid = m.faces.add(face);
        let defaults = m.colors.ids();
        let extra = m.add_vertex(Vec3::Z);
        let normal = m.add_normal(None);
        let uv = m.add_uv(Vec2::Y);
        let colors = [0.0, 0.25, 0.5, 0.75, 1.0].map(|a| m.add_color([a; 3], a));
        for (i, c) in [colors[0], colors[2], colors[3]].into_iter().enumerate() {
            m.set_corner(fid, i, 2, c);
        }
        assert_eq!(m.remove_unused(), [extra, normal, defaults[0], defaults[1], defaults[2], colors[1], colors[4], uv]);
        assert_eq!(m.colors.ids(), [colors[0], colors[3], colors[2]]);
        assert!(m.remove_unused().is_empty());
        for old in [colors[4], colors[1], defaults[2], defaults[1], defaults[0]] {
            let (_, slot, gen) = parse(old as f64).unwrap();
            let new = m.add_color([1.0; 3], 1.0);
            assert_eq!(new, mk(K_COLOR, slot, gen + 1));
            assert!(m.colors.get(old).is_none());
        }
    }

    #[test]
    fn mesh_batches_reuse_adjacency_and_ignore_table_metamethods() {
        use super::*;
        let lua = Lua::new();
        let mut mesh = Mesh::default();
        let ids = [Vec3::ZERO, Vec3::X, Vec3::Y].map(|v| mesh.add_vertex(v));
        mesh.add_face(&ids).unwrap();
        let corners = mesh.vertex_corners(ids[0], 0);
        let keys = lua.create_sequence_from(ids.map(|k| k as f64)).unwrap();
        let data = lua.create_sequence_from([Vec3::Y, Vec3::X, Vec3::Z].map(|v| LVector3(v).into_value())).unwrap();
        let mt: Table = lua.load("return { __index = function() error('unexpected lookup') end }").eval().unwrap();
        keys.set_metatable(Some(mt.clone())).unwrap();
        data.set_metatable(Some(mt)).unwrap();
        let args = MultiValue::from_iter([Value::Nil, Value::Table(keys), Value::Table(data)]);
        call(&lua, &mut mesh, "BatchSetValues", &args).unwrap();
        assert!(mesh.vert_faces.built.get().is_some());
        assert_eq!(mesh.vertex_corners(ids[0], 0), corners);
        assert_eq!(mesh.pos(ids[2]), Some(Vec3::Z));
    }

    #[test]
    fn mesh_batches_reject_holes_and_stale_ids_after_recording_the_prefix() {
        use super::*;
        let lua = Lua::new();
        let mut mesh = Mesh::default();
        let a = mesh.add_vertex(Vec3::ZERO);
        let stale = mesh.add_vertex(Vec3::ZERO);
        mesh.verts.remove(stale).unwrap();
        let b = mesh.add_vertex(Vec3::ZERO);
        mesh.live = true;
        let ids = lua.create_sequence_from([a as f64, b as f64, b as f64, a as f64]).unwrap();
        let points = lua.create_sequence_from([Vec3::X, Vec3::Y, Vec3::Y, Vec3::Z].map(|p| LVector3(p).into_value())).unwrap();
        let args = MultiValue::from_iter([Value::Nil, Value::Table(ids.clone()), Value::Table(points.clone())]);
        points.raw_set(2, Value::Nil).unwrap();
        assert_eq!(points.raw_len(), 4);
        for (id, error) in [
            (Value::Number(stale as f64), "Invalid id"),
            (Value::Number(b as f64 + 0.5), "doesn't appear to be an id"),
            (Value::Nil, "Expected Vertex id, received Unknown id"),
            (Value::Number(b as f64), "Vector3 expected, got nil"),
        ] {
            ids.raw_set(2, id).unwrap();
            assert_eq!(ids.raw_len(), 4);
            let err = call(&lua, &mut mesh, "BatchSetValues", &args).unwrap_err();
            assert!(err.to_string().contains(error), "{err}");
            assert_eq!(mesh.pos(a), Some(Vec3::X));
            assert_eq!(mesh.pos(b), Some(Vec3::ZERO));
            assert_eq!(std::mem::take(&mut mesh.journal.verts), [a]);
        }
        points.raw_set(2, LVector3(Vec3::X).into_value()).unwrap();
        ids.raw_set(1, a.to_string()).unwrap();
        call(&lua, &mut mesh, "BatchSetValues", &args).unwrap();
        assert_eq!(mesh.journal.verts, [a, b, b, a]);
        assert_eq!(mesh.pos(a), Some(Vec3::Z));
        assert_eq!(mesh.pos(b), Some(Vec3::Y));
    }

    #[test]
    fn mesh_batches_continue_native_pairs_at_the_first_coercion() {
        use super::*;
        let lua = Lua::new();
        let mut mesh = Mesh::default();
        let a = mesh.add_normal(None);
        let b = mesh.add_normal(None);
        let c = mesh.add_color([0.5; 3], 0.0);
        let d = mesh.add_color([1.0; 3], 0.0);
        mesh.live = true;
        let ids = lua.create_sequence_from([a as f64, b as f64, a as f64]).unwrap();
        let values = lua.create_sequence_from([Vec3::X, Vec3::Y, Vec3::Z].map(|v| LVector3(v).into_value())).unwrap();
        ids.raw_set(2, b.to_string()).unwrap();
        let mut args = MultiValue::from_iter([Value::Nil, Value::Table(ids.clone()), Value::Table(values.clone())]);
        call(&lua, &mut mesh, "BatchSetValues", &args).unwrap();
        assert_eq!(mesh.journal.normals, [a, b, a]);
        assert_eq!(mesh.normals.get(a).unwrap().v, Vec3::Z);
        assert_eq!(mesh.normals.get(b).unwrap().v, Vec3::Y);
        assert!(!mesh.normals.get(a).unwrap().auto);
        args[2] = Value::Nil;
        call(&lua, &mut mesh, "BatchSetValues", &args).unwrap();
        assert!(mesh.normals.get(a).unwrap().auto && mesh.normals.get(b).unwrap().auto);

        // The first numeric pair still selects alpha when the next one
        // needs coercion. A later RGB value must fail after both writes.
        args[2] = Value::Table(values.clone());
        for (i, id) in [c, d, c].into_iter().enumerate() {
            ids.raw_set(i + 1, id as f64).unwrap();
        }
        values.raw_set(1, 0.25).unwrap();
        values.raw_set(2, "0.75").unwrap();
        values.raw_set(3, colv(&lua, [1.0; 3]).unwrap()).unwrap();
        let error = call(&lua, &mut mesh, "BatchSetValues", &args).unwrap_err();
        assert!(error.to_string().contains("number expected"), "{error}");
        assert_eq!(mesh.journal.colors, [c, d]);
        assert_eq!(mesh.color(c).unwrap().1, color_channel(0.25));
        assert_eq!(mesh.color(d).unwrap().1, color_channel(0.75));
        // A second write in the same storage bin is still a no-op.
        mesh.journal.colors.clear();
        values.raw_set(2, 0.75).unwrap();
        values.raw_set(3, 0.251).unwrap();
        call(&lua, &mut mesh, "BatchSetValues", &args).unwrap();
        assert!(mesh.journal.colors.is_empty());
    }

    #[test]
    fn mesh_color_batches_record_only_real_changes_in_input_order() {
        use super::*;
        let lua = Lua::new();
        let mut mesh = Mesh::default();
        let a = mesh.add_color([0.5; 3], 0.25);
        let b = mesh.add_color([1.0; 3], 0.5);
        mesh.live = true;
        let ids = lua.create_sequence_from([a, b, b, b, a].map(|k| k as f64)).unwrap();
        let values = lua.create_sequence_from([0.251, 0.25, 0.251, 0.5, 0.25]).unwrap();
        let args = MultiValue::from_iter([Value::Nil, Value::Table(ids), Value::Table(values.clone())]);
        call(&lua, &mut mesh, "BatchSetValues", &args).unwrap();
        assert_eq!(std::mem::take(&mut mesh.journal.colors), [b, b]);
        assert_eq!(mesh.color(b), Some(([1.0; 3], color_channel(0.5))));
        for (i, color) in [[0.501; 3], [1.0; 3], [0.25; 3], [0.251; 3]].into_iter().enumerate() {
            values.raw_set(i + 1, colv(&lua, color).unwrap()).unwrap();
        }
        let error = call(&lua, &mut mesh, "BatchSetValues", &args).unwrap_err();
        assert!(error.to_string().contains("Color3 expected"), "{error}");
        assert_eq!(mesh.journal.colors, [b]);
        assert_eq!(mesh.color(a), Some(([color_channel(0.5); 3], color_channel(0.25))));
        assert_eq!(mesh.color(b), Some(([color_channel(0.25); 3], color_channel(0.5))));
    }

    #[test]
    fn mesh_batches_answer_as_the_calls_for_one_element_do() {
        use crate::runtime::{RunMode, Runtime, World};
        use roblox_editor_core::doc::Document;
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(Document::new_place(), RunMode::Run));
        rt.bind_globals().unwrap();
        rt.lua
            .load(
                r#"
                local A = Enum.MeshAttribute
                local new = function() return game:GetService("AssetService"):CreateEditableMesh() end
                local one, many = new(), new()
                local points, normals, uvs, colors, alphas = {}, {}, {}, {}, {}
                for z = 0, 5 do
                    for x = 0, 5 do
                        table.insert(points, Vector3.new(x, math.sin(x * z), z))
                        table.insert(normals, Vector3.new(x, 1, z))
                        table.insert(uvs, Vector2.new(x / 5, z / 5))
                        table.insert(colors, Color3.new(x / 5, z / 5, 0.3))
                        table.insert(alphas, x / 7)
                    end
                end
                local rows = {}
                for z = 0, 4 do
                    for x = 1, 5 do
                        local a = z * 6 + x
                        table.insert(rows, if x % 2 == 0 then { a, a + 6, a + 7, a + 1 } else { a, a + 6, a + 1 })
                    end
                end
                local function pick(ids, row)
                    local out = {}
                    for i, k in row do out[i] = ids[k] end
                    return out
                end
                local function same(what, a, b)
                    assert(typeof(a) == typeof(b), what)
                    if type(a) ~= "table" then
                        assert(a == b, `{what}: {a} is not {b}`)
                        return
                    end
                    assert(#a == #b, `{what}: {#a} is not {#b}`)
                    for i in a do same(`{what}[{i}]`, a[i], b[i]) end
                end
                local function each(ids, get)
                    local out = {}
                    for i, id in ids do out[i] = get(id) end
                    return out
                end

                local v, n, u, c = {}, {}, {}, {}
                for i, p in points do
                    v[i], n[i], u[i] = one:AddVertex(p), one:AddNormal(normals[i]), one:AddUV(uvs[i])
                    c[i] = one:AddColor(colors[i], alphas[i])
                end
                same("vertices", many:BatchAdd(A.Vertex, points), v)
                same("normals", many:BatchAdd(A.Normal, normals), n)
                same("uvs", many:BatchAdd(A.UV, uvs), u)
                same("colors", many:BatchAdd(A.Color, colors, alphas), c)
                local corners = {}
                for i, row in rows do corners[i] = pick(v, row) end
                local faces = many:BatchAdd(A.Face, corners)
                -- (only a batch makes quads)
                local f = one:BatchAdd(A.Face, corners)
                local shared = { { A.Normal, n, "Normals" }, { A.UV, u, "UVs" }, { A.Color, c, "Colors" } }
                for _, kind in shared do
                    local ids = {}
                    for i, row in rows do
                        ids[i] = pick(kind[2], row)
                        one["SetFace" .. kind[3]](one, f[i], ids[i])
                    end
                    many:BatchSetFaceAttributes(faces, ids)
                end
                for _, kind in { { A.Vertex, "Vertices" }, { A.Normal, "Normals" }, { A.UV, "UVs" }, { A.Color, "Colors" } } do
                    same("corners " .. kind[2], many:BatchGetFaceAttributes(kind[1], faces), each(f, function(id)
                        return one["GetFace" .. kind[2]](one, id)
                    end))
                end
                local function compare(what)
                    same(what .. " positions", many:BatchGetValues(v), each(v, function(id) return one:GetPosition(id) end))
                    same(what .. " normals", many:BatchGetValues(n), each(n, function(id) return one:GetNormal(id) end))
                    same(what .. " uvs", many:BatchGetValues(u), each(u, function(id) return one:GetUV(id) end))
                    local rgb, a = many:BatchGetValues(c)
                    same(what .. " colors", rgb, each(c, function(id) return one:GetColor(id) end))
                    same(what .. " alphas", a, each(c, function(id) return one:GetColorAlpha(id) end))
                    for _, kind in { { A.Face, "Faces" }, { A.Normal, "Normals" }, { A.UV, "UVs" }, { A.Color, "Colors" } } do
                        same(what .. " around " .. kind[2], many:BatchGetVertexAttributes(kind[1], v), each(v, function(id)
                            return one["GetVertex" .. kind[2]](one, id)
                        end))
                    end
                end
                compare("built")

                many:BatchSetValues(n, nil)
                for _, id in n do one:ResetNormal(id) end
                many:BatchSetValues(v, each(points, function(p) return p * 2 end))
                for i, id in v do one:SetPosition(id, points[i] * 2) end
                many:BatchSetValues(u, each(uvs, function(p) return p * 3 end))
                for i, id in u do one:SetUV(id, uvs[i] * 3) end
                compare("automatic")

                -- A corner that changes comes to the front of its vertex's faces.
                many:BatchSetVertexFaceAttributes({ v[7], v[15] }, { faces[1], faces[8] }, { u[1], u[2] })
                one:SetVertexFaceUV(v[7], f[1], u[1])
                one:SetVertexFaceUV(v[15], f[8], u[2])
                compare("corner")
                many:BatchRemove({ faces[2], faces[9] })
                one:RemoveFace(f[2])
                one:RemoveFace(f[9])
                compare("removed")

                local ok, why = pcall(function() many:BatchSetValues({ v[1], n[1] }, { Vector3.one, Vector3.one }) end)
                assert(not ok and why ~= nil and many:GetPosition(v[1]) == Vector3.one, "the first value stays")
                "#,
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn mesh_color_setters_share_byte_precision_and_preserve_other_channels() {
        use crate::runtime::{RunMode, Runtime, World};
        use roblox_editor_core::doc::Document;
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(Document::new_place(), RunMode::Run));
        rt.bind_globals().unwrap();
        rt.lua
            .load(
                r#"
                local em = game:GetService("AssetService"):CreateEditableMesh()
                local red = Color3.new(1, 0, 0)
                local rgb = Color3.new(0.25, 0.5, 0.75)
                local c1 = em:AddColor(red, 1)
                local c2 = em:AddColor(rgb, 0.1)
                local scalar = em:AddColor(red, 1)
                local function near(x,y) assert(math.abs(x-y)<1e-7, tostring(x)) end
                local packed = em:GetColor(c2)
                near(packed.R, 64/255); near(packed.G, 128/255); near(packed.B, 192/255)
                near(em:GetColorAlpha(c2), 25/255)
                for _, pair in {{0,0},{1/256,1},{0.1,25},{0.25,64},{0.5,128},{0.75,192},{1,255},{2,255},{-0.1,230},{-0.25,192}} do
                    local x, byte = pair[1], pair[2]
                    em:SetColorAlpha(scalar, x)
                    em:BatchSetValues({c1,c2}, {x,x})
                    local colors,alphas=em:BatchGetValues({c2,c1})
                    assert(colors[1]==packed and colors[2]==red)
                    assert(alphas[1]==em:GetColorAlpha(scalar) and alphas[2]==alphas[1])
                    near(alphas[1],byte/255)
                    em:SetColor(scalar, Color3.new(x,x,x))
                    assert(em:GetColor(scalar).R==alphas[1])
                end
                em:BatchSetValues({c1,c2}, {rgb,red})
                assert(em:GetColor(c1)==packed and em:GetColor(c2)==red)
                near(em:GetColorAlpha(c1),192/255)
                local empty,opacity=em:BatchGetValues({})
                assert(#empty==0 and #opacity==0)
                em:Destroy()
                "#,
            )
            .exec()
            .unwrap();
    }

    #[test]
    fn mesh_batches_reject_mixed_kinds_after_writing_the_valid_prefix() {
        use crate::runtime::{RunMode, Runtime, World};
        let rt = Runtime::new().unwrap();
        rt.enter(World::new(roblox_editor_core::doc::Document::new_place(), RunMode::Run));
        rt.bind_globals().unwrap();
        rt.lua.load(r#"
            local m=game:GetService('AssetService'):CreateEditableMesh()
            local red,blue=Color3.new(1,0,0),Color3.new(0,0,1)
            local a,b=m:AddColor(red,1),m:AddColor(red,1)
            local function rejects(ids, values, reason)
                local ok,err=pcall(function() m:BatchSetValues(ids,values) end)
                assert(not ok and string.find(tostring(err),reason,1,true),tostring(err))
            end
            rejects({a,b},{0.25,blue},'invalid argument #-1 (number expected, got Color3)')
            assert(math.abs(m:GetColorAlpha(a)-64/255)<1e-7 and m:GetColor(b)==red)
            rejects({a,b},{blue,0.5},'invalid argument #4 (Color3 expected, got number)')
            assert(m:GetColor(a)==blue and m:GetColorAlpha(b)==1)
            local v,u=m:AddVertex(Vector3.zero),m:AddUV(Vector2.zero)
            rejects({v,u},{Vector3.one,Vector2.one},'Expected Vertex id, received UV id')
            assert(m:GetPosition(v)==Vector3.one and m:GetUV(u)==Vector2.zero)
            assert(not pcall(function() m:BatchGetValues({a,u}) end))
            rejects({a,b},{red},'ids and values arrays must be the same length')
            assert(m:GetColor(a)==blue)
            m:Destroy()
        "#).exec().unwrap();
    }
}
