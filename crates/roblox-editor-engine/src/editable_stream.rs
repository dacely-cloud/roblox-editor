//! Editable triangle meshes in a playtest with a separate rendering worker.
//! A complete corner list establishes the normalization box used by native play.
//! Ordered updates apply to the last published corners, even between draws
//! or while hidden. A new viewer always receives a fresh complete list.

use super::{em, live, norm_box, DensePatch, Mesh, Vec3};
use crate::gui::link::Blob;
use roblox_editor_render::render::{Vertex, VertexChange};
use std::sync::Arc;

#[cfg_attr(target_arch = "wasm32", derive(serde::Serialize, serde::Deserialize))]
pub(crate) enum MeshUpdate<B = Blob> {
    Begin([f32; 3], [f32; 3], B),
    Positions(B),
    Shaded(bool, B),
    Colors(bool, B),
    Texture(bool, B),
    Corners(u32, bool, B),
    /// Strictly increasing corner indices with the final RGBA values.
    /// Only within an existing tinted mesh. A tint transition updates every corner.
    ColorDiff(u32, B),
    /// One byte per triangle. Each 2-bit field means a literal (0) or
    /// a source (1..=3) in the previous triangle. A gap starts with 64
    /// and its first corner index, followed by three literals.
    Joined(u32, bool, B, B),
    /// Same ordered indices as Corners, with the UV of each individual corner.
    Mapped(u32, bool, B),
}

pub(super) enum Delivery {
    Packet(MeshUpdate),
    Unchanged,
    File,
}

/// The UVs, projection, tangent and ordering of these corners have not
/// changed. Colours have exactly the byte precision of the live mesh.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ShadedCorner {
    position: [f32; 3],
    normal: [f32; 3],
    color: [u8; 4],
}

/// Changing the UVs of an existing triangle does not affect its geometry.
/// Editable meshes use the shader's derivative frame, with no baked tangents.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TextureCorner {
    uv: [f32; 2],
    color: [u8; 4],
}

fn wire_color(rgba: [f32; 4]) -> [u8; 4] {
    rgba.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

fn vertex_color(tinted: bool, color: [u8; 4]) -> [f32; 4] {
    if !tinted {
        return [0.0; 4];
    }
    let [r, g, b, a] = color.map(|x| f32::from(x) / 255.0);
    [r, g, b, -1.0 - a]
}

fn bits(v: Vec3) -> [u32; 3] {
    v.to_array().map(f32::to_bits)
}

const COLOR_WIDTH: usize = size_of::<u32>() + size_of::<[u8; 4]>();

/// Dense runs of referenced IDs need only one corner-sized index per
/// attribute. Recycled or disconnected IDs retain their full generation.
#[derive(Default)]
enum IdIndex {
    #[default]
    Empty,
    Run(u64, Vec<u32>),
    Scattered(rustc_hash::FxHashMap<u64, u32>),
}

impl IdIndex {
    fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    fn bind<T>(&mut self, values: &[(u64, T)]) {
        if !self.is_empty() || values.is_empty() {
            return;
        }
        let (first, last) = values.iter().fold((u64::MAX, 0), |(a, b), (id, _)| (a.min(*id), b.max(*id)));
        // DensePatch stores each referenced handle exactly once.
        *self = if last - first == (values.len() - 1) as u64 {
            let mut order = vec![0; values.len()];
            for (i, &(id, _)) in values.iter().enumerate() {
                order[(id - first) as usize] = i as u32;
            }
            Self::Run(first, order)
        } else {
            Self::Scattered(values.iter().enumerate().map(|(i, &(id, _))| (id, i as u32)).collect())
        };
    }

    fn get(&self, id: u64) -> Option<usize> {
        let i = match self {
            Self::Empty => return None,
            Self::Run(first, order) => order.get(usize::try_from(id.checked_sub(*first)?).ok()?)?,
            Self::Scattered(map) => map.get(&id)?,
        };
        Some(*i as usize)
    }
}

/// Invert only immutable bindings that can save bytes. Shared colours count
/// every occurrence, including UV seams. IDs include the slot generation.
#[derive(Default)]
struct ColorIndex {
    starts: Vec<usize>,
    corners: Vec<u32>,
    by_id: IdIndex,
    touched: Vec<u32>,
}

impl ColorIndex {
    fn sparse(&mut self, cache: &DensePatch<[u8; 4]>, dirty: &[usize], full: usize) -> Option<MeshUpdate> {
        if self.starts.is_empty() {
            self.starts.resize(cache.colors.len() + 1, 0);
            for &[_, _, color] in &cache.slots {
                self.starts[color as usize + 1] += 1;
            }
            for i in 1..self.starts.len() {
                self.starts[i] += self.starts[i - 1];
            }
        }
        let count: usize = dirty.iter().map(|&i| self.starts[i + 1] - self.starts[i]).sum();
        if count * COLOR_WIDTH + size_of::<u32>() >= full {
            return None;
        }
        // Build the reverse corner map only when the sparse packet is
        // smaller. It is valid until the next layout or viewer.
        if self.corners.is_empty() {
            self.by_id.bind(&cache.colors);
            self.corners.resize(cache.slots.len(), 0);
            let mut next = self.starts.clone();
            for (i, &[_, _, color]) in cache.slots.iter().enumerate() {
                let at = &mut next[color as usize];
                self.corners[*at] = i as u32;
                *at += 1;
            }
        }
        self.touched.clear();
        self.touched.reserve(count);
        for &i in dirty {
            self.touched.extend_from_slice(&self.corners[self.starts[i]..self.starts[i + 1]]);
        }
        self.touched.sort_unstable();
        let mut bytes = Vec::with_capacity(count * COLOR_WIDTH);
        for &corner in &self.touched {
            bytes.extend_from_slice(&corner.to_le_bytes());
            let color = cache.slots[corner as usize][2];
            bytes.extend_from_slice(&cache.colors[color as usize].1);
        }
        Some(MeshUpdate::ColorDiff(cache.slots.len() as u32, Blob(Arc::new(bytes))))
    }
}

pub(super) struct ShadeCache {
    dense: DensePatch<[u8; 4]>,
    // Begin uses the full draw vertices. The first bend seeds the retained
    // attributes and records which normalization box they describe.
    space: Option<[[u32; 3]; 2]>,
    uv_ids: Option<Vec<u64>>,
    marks: Vec<bool>,
    // Counts referenced colour IDs, not corners. Untinted vertices use a
    // different shader encoding even where their own colour stays white.
    nonwhite: usize,
    color_index: ColorIndex,
    changed_colors: Vec<usize>,
    position_index: IdIndex,
    // Lazily derived from the immutable bindings for this layout only.
    sources: Option<Vec<u8>>,
}

impl ShadeCache {
    /// Keep the working set in draw order. Adjacent triangles often share
    /// handles, and a later pose then reads adjacent positions and normals.
    /// Store one index per handle instead of a list of corners per handle.
    fn bindings(ids: &[[u64; 4]]) -> DensePatch<[u8; 4]> {
        fn index<T: Default>(
            ids: &[[u64; 4]], channel: usize, slots: &mut [[u32; 3]], field: usize,
        ) -> Vec<(u64, T)> {
            let (lo, hi) = ids.iter().fold((u64::MAX, 0), |(a, b), row| {
                (a.min(row[channel]), b.max(row[channel]))
            });
            let mut values = Vec::new();
            // Use a direct inverse only if it fits in one index per corner.
            // Sparse, missing and recycled handles retain all 64 bits.
            if !ids.is_empty() && hi - lo < ids.len() as u64 {
                let len = (hi - lo) as usize + 1;
                let mut seen = vec![u32::MAX; len];
                values.reserve(len);
                for (row, slot) in ids.iter().zip(slots) {
                    let id = row[channel];
                    let entry = &mut seen[(id - lo) as usize];
                    if *entry == u32::MAX {
                        *entry = values.len() as u32;
                        values.push((id, T::default()));
                    }
                    slot[field] = *entry;
                }
            } else {
                let mut seen = rustc_hash::FxHashMap::default();
                for (row, slot) in ids.iter().zip(slots) {
                    let id = row[channel];
                    slot[field] = *seen.entry(id).or_insert_with(|| {
                        let index = values.len() as u32;
                        values.push((id, T::default()));
                        index
                    });
                }
            }
            // Keep only the distinct values after the one-time inverse is dropped.
            values.shrink_to_fit();
            values
        }
        let mut slots = vec![[0; 3]; ids.len()];
        let positions = index(ids, 0, &mut slots, 0);
        let normals = index(ids, 1, &mut slots, 1);
        let colors = index(ids, 3, &mut slots, 2);
        DensePatch { slots, positions, normals, colors }
    }

    fn new(ids: &[[u64; 4]]) -> Self {
        Self {
            dense: Self::bindings(ids), space: None, uv_ids: None, marks: Vec::new(),
            nonwhite: 0, color_index: ColorIndex::default(), changed_colors: Vec::new(),
            position_index: IdIndex::default(), sources: None,
        }
    }

    fn color(m: &Mesh, id: u64) -> [u8; 4] {
        let ([r, g, b], a) = m.color(id).unwrap_or(([1.0; 3], 1.0));
        wire_color([r, g, b, a])
    }

    fn read_colors(
        cache: &mut DensePatch<[u8; 4]>, m: &Mesh, mut edit: impl FnMut(usize, bool),
    ) -> usize {
        let mut nonwhite = 0;
        for (i, (id, previous)) in cache.colors.iter_mut().enumerate() {
            let color = Self::color(m, *id);
            nonwhite += usize::from(color != [255; 4]);
            edit(i, color != *previous);
            *previous = color;
        }
        nonwhite
    }

    // A moved position affects every corner of that face, and each generated
    // normal on it also affects its other faces. Regenerate only those sums,
    // including contributions from unmodified neighbours and UV seams.
    fn moved(&mut self, m: &Mesh, centre: Vec3, extent: Vec3, edits: &em::Journal, was_tinted: bool) -> Option<MeshUpdate> {
        let verts = &edits.verts;
        let cache = &mut self.dense;
        // Reuse marks across draws. No prior packet or vertex array is retained.
        let face_count = cache.slots.len() / 3;
        self.marks.resize(cache.positions.len() + cache.colors.len() + cache.normals.len() + face_count, false);
        let (moved, rest) = self.marks.split_at_mut(cache.positions.len());
        let (painted, rest) = rest.split_at_mut(cache.colors.len());
        let (normals, faces) = rest.split_at_mut(cache.normals.len());
        let mut count = 0;
        if verts.len() < cache.positions.len() {
            // Positions, like colors, may be supplied repeatedly in one batch.
            // The first read already sees the final value for this generation.
            let index = &mut self.position_index;
            index.bind(&cache.positions);
            moved.fill(false);
            for id in verts {
                let Some(i) = index.get(*id) else { continue };
                let p = m.pos(*id).unwrap_or(Vec3::ZERO);
                let previous = &mut cache.positions[i].1;
                if bits(p) != bits(*previous) {
                    *previous = p;
                    moved[i] = true;
                    count += 1;
                }
            }
        } else {
            for ((id, previous), dirty) in cache.positions.iter_mut().zip(moved.iter_mut()) {
                let p = m.pos(*id).unwrap_or(Vec3::ZERO);
                *dirty = bits(p) != bits(*previous);
                count += usize::from(*dirty);
                *previous = p;
            }
        }
        let mapped = !edits.uvs.is_empty();
        if count == 0 && !mapped {
            return None;
        }
        let tinted = self.nonwhite != 0;
        if count == cache.positions.len() && cache.normals.iter().all(|(_, n)| n.auto) {
            for (_, n) in &mut cache.normals {
                n.value = Vec3::ZERO;
            }
            cache.prepare_normals(false);
            if mapped {
                return Some(self.mapped(m, centre, extent));
            }
            let sources = self.sources.get_or_insert_with(|| joined_sources(cache));
            return Some(joined(cache, centre, extent, tinted, sources, None, cache.slots.len()));
        }
        painted.fill(false);
        for &i in &self.changed_colors {
            painted[i] = true;
        }
        normals.fill(false);
        for (dirty, tri) in faces.iter_mut().zip(cache.slots.chunks_exact(3)) {
            let moved = tri.iter().any(|ids| moved[ids[0] as usize]);
            if moved {
                for &[_, index, _] in tri {
                    let n = &mut cache.normals[index as usize].1;
                    if n.auto {
                        n.value = Vec3::ZERO;
                        normals[index as usize] = true;
                    }
                }
            }
            *dirty = moved || tri.iter().any(|ids| painted[ids[2] as usize]);
        }
        cache.prepare_matching_normals(false, |i| normals[i]);
        let mut changed = 0;
        for (dirty, tri) in faces.iter_mut().zip(cache.slots.chunks_exact(3)) {
            *dirty |= tri.iter().any(|ids| normals[ids[1] as usize]);
            changed += usize::from(*dirty);
        }
        // UVs can be shared across triangles unrelated to the moved vertices.
        // A coordinate change does not alter the generated normals of its neighbours.
        if mapped {
            if was_tinted != tinted {
                return Some(self.mapped(m, centre, extent));
            }
            let ids = self.uv_ids.get_or_insert_with(|| uv_handles(m));
            let touched: rustc_hash::FxHashSet<_> = edits.uvs.iter().copied().collect();
            for (dirty, tri) in faces.iter_mut().zip(ids.chunks_exact(3)) {
                if !*dirty && tri.iter().any(|id| touched.contains(id)) {
                    *dirty = true;
                    changed += 1;
                }
            }
            if changed == 0 { return None; }
            return Some(indexed_corners(cache, centre, extent, tinted, Some(faces), changed * 3, Some((m, ids))));
        }
        // Tint toggles also alter the wire representation of white corners.
        // Choose the smaller encoding for all other value-only edits.
        let sources = self.sources.get_or_insert_with(|| joined_sources(cache));
        let width = SHADED_WIDTH;
        let full = cache.slots.len() * size_of::<ShadedCorner>();
        if was_tinted != tinted || changed * 3 >= full.div_ceil(width) {
            return Some(joined(cache, centre, extent, tinted, sources, None, cache.slots.len()));
        }
        if !sources.is_empty() {
            return Some(joined(cache, centre, extent, tinted, sources, Some(faces), changed * 3));
        }
        Some(indexed_corners(cache, centre, extent, tinted, Some(faces), changed * 3, None))
    }

    fn mapped(&mut self, m: &Mesh, centre: Vec3, extent: Vec3) -> MeshUpdate {
        let ids = self.uv_ids.get_or_insert_with(|| uv_handles(m));
        indexed_corners(&self.dense, centre, extent, self.nonwhite != 0, None, ids.len(), Some((m, ids)))
    }

    fn texture(&mut self, m: &Mesh) -> MeshUpdate {
        self.nonwhite = Self::read_colors(&mut self.dense, m, |_, _| {});
        let tinted = self.nonwhite != 0;
        // Retain seam-specific handles only after the first UV edit.
        let ids = self.uv_ids.get_or_insert_with(|| uv_handles(m));
        let mut bytes = Vec::with_capacity(ids.len() * size_of::<TextureCorner>());
        for (&id, &[_, _, color]) in ids.iter().zip(&self.dense.slots) {
            let uv = m.uv(id).unwrap_or_default().to_array();
            let color = self.dense.colors[color as usize].1;
            bytes.extend_from_slice(bytemuck::bytes_of(&TextureCorner { uv, color }));
        }
        MeshUpdate::Texture(tinted, Blob(Arc::new(bytes)))
    }

    fn refresh_colors(&mut self, m: &Mesh, edits: &em::Journal) {
        let ids = &edits.colors;
        let dirty = &mut self.changed_colors;
        dirty.clear();
        if ids.is_empty() {
            return;
        }
        let cache = &mut self.dense;
        let index = &mut self.color_index;
        if !edits.verts.is_empty() && ids.len() < cache.colors.len() {
            index.by_id.bind(&cache.colors);
        }
        if !index.by_id.is_empty() && ids.len() < cache.colors.len() {
            for id in ids {
                let Some(i) = index.by_id.get(*id) else { continue };
                let previous = &mut cache.colors[i].1;
                let color = Self::color(m, *id);
                // The mesh already holds the final value, even for repeated IDs.
                if color != *previous {
                    self.nonwhite -= usize::from(*previous != [255; 4]);
                    self.nonwhite += usize::from(color != [255; 4]);
                    *previous = color;
                    dirty.push(i);
                }
            }
        } else {
            self.nonwhite = Self::read_colors(cache, m, |i, changed| {
                if changed {
                    dirty.push(i);
                }
            });
        }
    }

    fn recolor(&mut self, was_tinted: bool) -> Delivery {
        let cache = &self.dense;
        let dirty = &self.changed_colors;
        let index = &mut self.color_index;
        if dirty.is_empty() {
            return Delivery::Unchanged;
        }
        let tinted = self.nonwhite != 0;
        let full = cache.slots.len() * size_of::<[u8; 4]>();
        if was_tinted && tinted && dirty.len() < cache.colors.len() {
            if let Some(packet) = index.sparse(cache, dirty, full) {
                return Delivery::Packet(packet);
            }
        }
        let mut bytes = Vec::with_capacity(full);
        for &[_, _, index] in &cache.slots {
            bytes.extend_from_slice(&cache.colors[index as usize].1);
        }
        Delivery::Packet(MeshUpdate::Colors(tinted, Blob(Arc::new(bytes))))
    }
}

fn uv_handles(m: &Mesh) -> Vec<u64> {
    m.corner_ids().into_iter().map(|ids| ids[2]).collect()
}

const SHADED_WIDTH: usize = size_of::<u32>() + size_of::<ShadedCorner>();
const MAPPED_WIDTH: usize = SHADED_WIDTH + size_of::<[f32; 2]>();

/// Geometry, normal, colour and UV handles can have different seams. Send
/// each selected corner in draw order, using only its own texture coordinate.
fn indexed_corners(
    cache: &DensePatch<[u8; 4]>, centre: Vec3, extent: Vec3, tinted: bool,
    faces: Option<&[bool]>, count: usize, mapping: Option<(&Mesh, &[u64])>,
) -> MeshUpdate {
    let width = if mapping.is_some() { MAPPED_WIDTH } else { SHADED_WIDTH };
    let mut bytes = Vec::with_capacity(count * width);
    cache.matching_corners(centre, extent, |i| faces.is_none_or(|f| f[i]), |i, position, normal, color| {
        bytes.extend_from_slice(&(i as u32).to_le_bytes());
        bytes.extend_from_slice(bytemuck::bytes_of(&ShadedCorner { position, normal, color }));
        if let Some((mesh, ids)) = mapping {
            let uv = mesh.uv(ids[i]).unwrap_or_default().to_array();
            bytes.extend_from_slice(bytemuck::bytes_of(&uv));
        }
    });
    let encode = if mapping.is_some() { MeshUpdate::Mapped } else { MeshUpdate::Corners };
    encode(cache.slots.len() as u32, tinted, Blob(Arc::new(bytes)))
}

/// The base packet fixed the corner order. Read each unique value once
/// without rebuilding faces or UVs.
fn refresh_surface(cache: &mut ShadeCache, m: &Mesh, centre: Vec3, extent: Vec3) {
    cache.space = Some([bits(centre), bits(extent)]);
    let mut nonwhite = 0;
    let fixed = cache.dense.read_values(m, |rgba| {
        let color = wire_color(rgba);
        nonwhite += usize::from(color != [255; 4]);
        color
    });
    cache.nonwhite = nonwhite;
    cache.dense.prepare_normals(fixed);
}

fn surface(cache: &mut ShadeCache, m: &Mesh, centre: Vec3, extent: Vec3) -> MeshUpdate {
    refresh_surface(cache, m, centre, extent);
    shaded(&cache.dense, centre, extent, cache.nonwhite != 0)
}

fn shaded(cache: &DensePatch<[u8; 4]>, centre: Vec3, extent: Vec3, tinted: bool) -> MeshUpdate {
    let mut bytes = Vec::with_capacity(cache.slots.len() * size_of::<ShadedCorner>());
    cache.corners(centre, extent, |position, normal, color| {
        bytes.extend_from_slice(bytemuck::bytes_of(&ShadedCorner { position, normal, color }));
    });
    MeshUpdate::Shaded(tinted, Blob(Arc::new(bytes)))
}

/// A source is usable across UV seams because these updates leave the UV
/// untouched. Position, normal and colour bindings must all coincide.
fn joined_sources(cache: &DensePatch<[u8; 4]>) -> Vec<u8> {
    let mut sources = Vec::with_capacity(cache.slots.len() / 3);
    let mut saved = 0;
    let mut last: &[[u32; 3]] = &[];
    for tri in cache.slots.chunks_exact(3) {
        let mut tag = 0;
        for (j, slot) in tri.iter().enumerate() {
            if let Some(i) = last.iter().position(|s| s == slot) {
                saved += size_of::<ShadedCorner>();
                tag |= (i as u8 + 1) << (2 * j);
            }
        }
        sources.push(tag);
        last = tri;
    }
    if saved > sources.len() { sources } else { Vec::new() }
}

fn joined(
    cache: &DensePatch<[u8; 4]>, centre: Vec3, extent: Vec3, tinted: bool,
    sources: &[u8], faces: Option<&[bool]>, count: usize,
) -> MeshUpdate {
    if sources.is_empty() { return shaded(cache, centre, extent, tinted); }
    let mut bytes = Vec::with_capacity(count * size_of::<ShadedCorner>());
    let mut layout = Vec::with_capacity(count / 3);
    let mut next = 0;
    cache.packed_corners(centre, extent, |face| {
        if let Some(flags) = faces {
            if !flags[face] { return None; }
            if face > 0 && !flags[face - 1] { return Some(0); }
        }
        Some(sources[face])
    }, |_, position, normal, color| {
        bytes.extend_from_slice(bytemuck::bytes_of(&ShadedCorner { position, normal, color }));
    }, |face, tag| {
        let start = face * 3;
        if start == next {
            layout.push(tag);
        } else {
            layout.push(64);
            layout.extend_from_slice(&(start as u32).to_le_bytes());
        }
        next = start + 3;
    });
    if faces.is_none() && layout.len() + bytes.len() >= count * size_of::<ShadedCorner>() {
        return if bytes.len() == count * size_of::<ShadedCorner>() {
            MeshUpdate::Shaded(tinted, Blob(Arc::new(bytes)))
        } else {
            shaded(cache, centre, extent, tinted)
        };
    }
    MeshUpdate::Joined(cache.slots.len() as u32, tinted, Blob(Arc::new(layout)), Blob(Arc::new(bytes)))
}

fn joined_span(count: u32, vertices: usize, mut layout: &[u8], bytes: &[u8]) -> Option<(u32, u32)> {
    if count as usize != vertices || layout.is_empty() || layout[0] & 63 != 0 {
        return None;
    }
    let mut literals = 0;
    let mut first = None;
    let mut next = 0u32;
    while let Some((&tag, rest)) = layout.split_first() {
        if tag > 64 { return None; }
        layout = rest;
        if tag & 64 != 0 {
            let index = corner_index(layout.get(..4)?);
            if index <= next || index % 3 != 0 { return None; }
            next = index;
            layout = &layout[4..];
        }
        first.get_or_insert(next);
        next = next.checked_add(3)?;
        if next > count { return None; }
        literals += usize::from(tag & 3 == 0) + usize::from(tag & 12 == 0) + usize::from(tag & 48 == 0);
    }
    if literals.checked_mul(size_of::<ShadedCorner>())? != bytes.len() { return None; }
    Some((first?,next))
}

fn corner_index(chunk: &[u8]) -> u32 {
    u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
}

/// Validate the complete packet before cloning or changing any viewer vertices.
fn corner_span(count: u32, vertices: usize, bytes: &[u8], width: usize) -> Option<(u32, u32)> {
    if count as usize != vertices || bytes.is_empty() || bytes.len() % width != 0 {
        return None;
    }
    let mut end = 0;
    for chunk in bytes.chunks_exact(width) {
        let i = corner_index(chunk);
        if i >= count || i < end {
            return None;
        }
        end = i + 1;
    }
    Some((corner_index(bytes), end))
}

#[derive(Default)]
pub(super) enum Stream {
    #[default]
    Idle,
    /// Faces whose tessellation can change as their vertices move.
    Rebuild,
    /// One vertex id per corner, including repeated vertices on UV seams.
    Sending(Vec<u64>),
    /// Generated normals or changing colours need fresh values on every bend.
    Shading(Box<ShadeCache>),
    Restart,
    Viewing(Arc<[Vertex]>, Vec3),
}

impl Stream {
    /// Send a new box only when the previous one no longer fits. Small
    /// subsequent bends then keep the compact positions-only packet.
    pub(super) fn update(&mut self, m: &Mesh, edits: &em::Journal, lo: &mut Vec3, hi: &mut Vec3) -> Delivery {
        if !m.skinned() && (edits.layout || edits.verts.iter().any(|&v| {
            m.pos(v).is_some_and(|p| super::outside(p, *lo, *hi))
        })) {
            let (a, b) = super::draw_bounds(m, *lo, *hi, !edits.layout);
            if (a, b) != (*lo, *hi) {
                *lo = a;
                *hi = b;
                *self = Self::Restart;
            }
        }
        self.publish(m, edits, *lo, *hi)
    }

    fn publish(&mut self, m: &Mesh, edits: &em::Journal, lo: Vec3, hi: Vec3) -> Delivery {
        // A value edit leaves all face bindings intact, including UV seams.
        if !edits.layout && !m.skinned() {
            let mapped = !edits.uvs.is_empty();
            if mapped && matches!(self, Self::Sending(_)) {
                let ids = m.corner_ids();
                let mut cache = Box::new(ShadeCache::new(&ids));
                cache.uv_ids = Some(ids.into_iter().map(|row| row[2]).collect());
                *self = Self::Shading(cache);
            }
            if let Self::Shading(cache) = self {
                if mapped && edits.verts.is_empty() && edits.normals.is_empty() {
                    return Delivery::Packet(cache.texture(m));
                }
                let (centre, extent) = norm_box(lo, hi);
                // Seed every attribute on the first bend, or after an explicit
                // normal change. Later edits can use just the affected faces.
                if cache.space != Some([bits(centre), bits(extent)]) || !edits.normals.is_empty() {
                    if mapped {
                        refresh_surface(cache, m, centre, extent);
                        return Delivery::Packet(cache.mapped(m, centre, extent));
                    }
                    return Delivery::Packet(surface(cache, m, centre, extent));
                }
                let was_tinted = cache.nonwhite != 0;
                cache.refresh_colors(m, edits);
                if !edits.verts.is_empty() {
                    if let Some(update) = cache.moved(m, centre, extent, edits, was_tinted) {
                        return Delivery::Packet(update);
                    }
                }
                return cache.recolor(was_tinted);
            }
        }
        self.bend(m, edits, lo, hi).map_or(Delivery::File, Delivery::Packet)
    }

    fn bend(&mut self, m: &Mesh, edits: &em::Journal, lo: Vec3, hi: Vec3) -> Option<MeshUpdate> {
        if m.skinned() {
            *self = Self::Idle;
            return None;
        }
        // A new complete triangle packet replaces the previous live upload.
        // Routing these edits through the static file pool would append a
        // fresh allocation for every change to a UV or triangle.
        if edits.layout || !edits.uvs.is_empty() {
            *self = Self::Restart;
        }
        let (centre, extent) = norm_box(lo, hi);
        match self {
            Self::Rebuild => None,
            Self::Shading(cache) => Some(surface(cache, m, centre, extent)),
            Self::Sending(ids) if edits.colors.is_empty() && edits.normals.is_empty() => {
                let mut bytes = Vec::with_capacity(ids.len() * size_of::<[f32; 3]>());
                for id in ids {
                    let p = (m.pos(*id).unwrap_or(Vec3::ZERO) - centre) / extent;
                    bytes.extend_from_slice(bytemuck::bytes_of(&p.to_array()));
                }
                Some(MeshUpdate::Positions(Blob(Arc::new(bytes))))
            }
            Self::Sending(_) => {
                // A fixed-normal stream only retained the position IDs.
                // Rebuild its attribute lookup once on the first shading edit.
                let mut cache = Box::new(ShadeCache::new(&m.corner_ids()));
                let packet = surface(&mut cache, m, centre, extent);
                *self = Self::Shading(cache);
                Some(packet)
            }
            _ => {
                let ids = m.corner_ids();
                if ids.is_empty() || m.faces.iter().any(|(_, f)| f.v.len() > 3) {
                    *self = Self::Rebuild;
                    return None;
                }
                *self = if ids.iter().all(|id| super::usable_normal(m, id[1])) {
                    Self::Sending(ids.iter().map(|id| id[0]).collect())
                } else {
                    Self::Shading(Box::new(ShadeCache::new(&ids)))
                };
                let mut bytes = Vec::with_capacity(ids.len() * size_of::<Vertex>());
                super::draw_vertices(m, lo, hi, |v| bytes.extend_from_slice(bytemuck::bytes_of(&v)));
                Some(MeshUpdate::Begin(centre.to_array(), extent.to_array(), Blob(Arc::new(bytes))))
            }
        }
    }

    pub(super) fn restarting(&self) -> bool {
        matches!(self, Self::Restart)
    }

    #[cfg(test)]
    pub(super) fn view(&self) -> Option<(&[Vertex], Vec3)> {
        match self {
            Self::Viewing(verts, extent) => Some((verts, *extent)),
            _ => None,
        }
    }

    #[cfg(test)]
    fn apply(&mut self, update: MeshUpdate) -> bool {
        self.apply_changed(&update, &mut VertexChange::Full)
    }

    /// Both workers run the same WASM binary. Accept unaligned blobs from
    /// MessagePack, and check the whole length before touching a single vertex.
    fn apply_changed(&mut self, update: &MeshUpdate<impl AsRef<[u8]>>, changed: &mut VertexChange) -> bool {
        // A position is already available here, so include it in the live
        // bounds without another pass through the interleaved vertex array.
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        let mut include = |p: [f32; 3]| {
            let point = Vec3::from(p);
            lo = lo.min(point);
            hi = hi.max(point);
        };
        let mut span = None;
        let fallback = match update {
            MeshUpdate::Texture(..) | MeshUpdate::Colors(..) | MeshUpdate::ColorDiff(..) => VertexChange::Attributes,
            _ => VertexChange::Full,
        };
        match *update {
            MeshUpdate::Begin(centre, extent, ref body) => {
                let bytes = body.as_ref();
                if !Vec3::from(centre).is_finite() || !extent.iter().all(|v| v.is_finite() && *v > 0.) {
                    return false;
                }
                if bytes.is_empty() || bytes.len() % size_of::<[Vertex; 3]>() != 0 {
                    return false;
                }
                let vertices = bytes
                    .chunks_exact(size_of::<Vertex>())
                    .map(bytemuck::pod_read_unaligned)
                    .collect();
                *self = Self::Viewing(vertices, Vec3::from_array(extent));
            }
            MeshUpdate::Positions(ref body) => {
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                let stride = size_of::<[f32; 3]>();
                if bytes.len() != vertices.len() * stride {
                    return false;
                }
                for (v, p) in Arc::make_mut(vertices).iter_mut().zip(bytes.chunks_exact(stride)) {
                    v.pos = bytemuck::pod_read_unaligned(p);
                    include(v.pos);
                }
                span = Some((0, vertices.len() as u32));
            }
            MeshUpdate::Shaded(tinted, ref body) => {
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                let stride = size_of::<ShadedCorner>();
                if bytes.len() != vertices.len() * stride {
                    return false;
                }
                for (v, packed) in Arc::make_mut(vertices).iter_mut().zip(bytes.chunks_exact(stride)) {
                    let p: ShadedCorner = bytemuck::pod_read_unaligned(packed);
                    v.pos = p.position;
                    v.normal = p.normal;
                    v.color = vertex_color(tinted, p.color);
                    include(p.position);
                }
                span = Some((0, vertices.len() as u32));
            }
            MeshUpdate::Joined(count, tinted, ref layout, ref body) => {
                let mut layout = layout.as_ref();
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                span = joined_span(count, vertices.len(), layout, bytes);
                if span.is_none() { return false; }
                let vertices = Arc::make_mut(vertices);
                let mut body = bytes.chunks_exact(size_of::<ShadedCorner>());
                let mut next = 0;
                let mut prior = 0;
                while let Some((&tag, rest)) = layout.split_first() {
                    layout = rest;
                    if tag & 64 != 0 {
                        next = corner_index(layout) as usize;
                        layout = &layout[4..];
                    }
                    for j in 0..3 {
                        let source = (tag >> (j * 2)) & 3;
                        let (position, normal, color) = if source == 0 {
                            let p: ShadedCorner = bytemuck::pod_read_unaligned(body.next().unwrap());
                            (p.position, p.normal, vertex_color(tinted,p.color))
                        } else {
                            let v = &vertices[prior + source as usize - 1];
                            (v.pos, v.normal, v.color)
                        };
                        let v = &mut vertices[next + j];
                        (v.pos, v.normal, v.color) = (position, normal, color);
                        include(position);
                    }
                    prior = next;
                    next += 3;
                }
            }
            MeshUpdate::Corners(count, tinted, ref body) | MeshUpdate::Mapped(count, tinted, ref body) => {
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                let mapped = matches!(update, MeshUpdate::Mapped(..));
                let width = if mapped { MAPPED_WIDTH } else { SHADED_WIDTH };
                span = corner_span(count, vertices.len(), bytes, width);
                if span.is_none() {
                    return false;
                }
                let vertices = Arc::make_mut(vertices);
                for update in bytes.chunks_exact(width) {
                    let v = &mut vertices[corner_index(update) as usize];
                    let p: ShadedCorner = bytemuck::pod_read_unaligned(&update[4..SHADED_WIDTH]);
                    if mapped {
                        v.uv = bytemuck::pod_read_unaligned(&update[SHADED_WIDTH..]);
                    }
                    v.pos = p.position;
                    v.normal = p.normal;
                    v.color = vertex_color(tinted, p.color);
                    include(p.position);
                }
            }
            MeshUpdate::ColorDiff(count, ref body) => {
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                if corner_span(count, vertices.len(), bytes, COLOR_WIDTH).is_none()
                    || vertices.first().is_none_or(|v| v.color[3] >= 0.0)
                {
                    return false;
                }
                let vertices = Arc::make_mut(vertices);
                for chunk in bytes.chunks_exact(COLOR_WIDTH) {
                    let color = bytemuck::pod_read_unaligned(&chunk[size_of::<u32>()..]);
                    vertices[corner_index(chunk) as usize].color = vertex_color(true, color);
                }
            }
            MeshUpdate::Texture(tinted, ref body) => {
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                let stride = size_of::<TextureCorner>();
                if bytes.len() != vertices.len() * stride {
                    return false;
                }
                for (v, packed) in Arc::make_mut(vertices).iter_mut().zip(bytes.chunks_exact(stride)) {
                    let p: TextureCorner = bytemuck::pod_read_unaligned(packed);
                    v.uv = p.uv;
                    v.color = vertex_color(tinted, p.color);
                }
            }
            MeshUpdate::Colors(tinted, ref body) => {
                let bytes = body.as_ref();
                let Self::Viewing(vertices, _) = self else { return false };
                if bytes.len() != vertices.len() * size_of::<[u8; 4]>() {
                    return false;
                }
                let colors = bytemuck::cast_slice::<u8, [u8; 4]>(bytes);
                for (v, &color) in Arc::make_mut(vertices).iter_mut().zip(colors) {
                    v.color = vertex_color(tinted, color);
                }
            }
        }
        *changed = match span {
            Some((first, end)) => VertexChange::Corners { first, end, bounds: Some((lo, hi)) },
            None => fallback,
        };
        true
    }
}

/// The new viewer has no previous positions, even for a mesh now at rest.
pub(crate) fn reset_streams() {
    live(|l| {
        for x in l.by_id.values_mut() {
            if matches!(x.stream, Stream::Sending(_) | Stream::Shading(_)) {
                x.stream = Stream::Restart;
                l.changed.insert(x.em);
            }
        }
    });
}

/// Coalesce corner IDs, never colour values. Each draw reads the final
/// snapshot, including when two packets touch the same corner. An empty
/// list keeps the existing upload policy for any mixed or full update.
pub(super) struct Pending {
    pub(super) change: VertexChange,
    pub(super) colors: Vec<u32>,
}

impl Pending {
    fn merge(&mut self, next: Self) {
        self.change = self.change.merge(next.change);
        if self.colors.is_empty() || next.colors.is_empty() {
            self.colors.clear();
        } else {
            self.colors.extend(next.colors);
            self.colors.sort_unstable();
            self.colors.dedup();
        }
    }
}

pub(crate) fn put_stream(id: &str, update: MeshUpdate<impl AsRef<[u8]>>) {
    live(|l| {
        let Some(x) = l.by_id.get_mut(id) else { return };
        let bounds = match &update {
            MeshUpdate::Begin(centre, extent, _) => Some((Vec3::from(*centre), Vec3::from(*extent))),
            _ => None,
        };
        let colors = match &update {
            MeshUpdate::ColorDiff(_, bytes) => Some(bytes.as_ref()),
            _ => None,
        };
        let mut changed = VertexChange::Full;
        if !x.stream.apply_changed(&update, &mut changed) {
            return;
        }
        if let Some((centre, extent)) = bounds {
            x.lo = centre - extent * 0.5;
            x.hi = centre + extent * 0.5;
            x.skinned = false;
            l.replaced.push(id.to_owned());
        } else {
            let colors = colors.map_or_else(Vec::new, |bytes| {
                bytes.chunks_exact(COLOR_WIDTH).map(corner_index).collect()
            });
            let pending = Pending { change: changed, colors };
            match l.moved.entry(id.to_owned()) {
                std::collections::hash_map::Entry::Occupied(mut entry) => entry.get_mut().merge(pending),
                entry => { entry.or_insert(pending); }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::build_copy;
    use super::super::live_tests::folded_sheet;
    use super::*;

    fn fans(count: usize) -> Mesh {
        let mut m = Mesh::default();
        for i in 0..count {
            let at = Vec3::X * i as f32;
            let center = m.add_vertex(at);
            let rim = [Vec3::Y, Vec3::X, -Vec3::Y, -Vec3::X].map(|p| m.add_vertex(at + p));
            for j in 0..4 {
                m.add_face(&[center, rim[j], rim[(j + 1) % 4]]).unwrap();
            }
        }
        m
    }

    #[test]
    fn value_index_keeps_generation_and_lookup_order() {
        let a = em::mk(em::K_VERTEX, 5, 1);
        let b = em::mk(em::K_VERTEX, 6, 1);
        let replacement = em::mk(em::K_VERTEX, 5, 2);
        let mut run = IdIndex::default();
        run.bind(&[(b, ()), (a, ())]);
        assert_eq!((run.get(a), run.get(b), run.get(replacement)), (Some(1), Some(0), None));
        assert_eq!(run.get(a + (1 << 32)), None);
        let mut sparse = IdIndex::default();
        sparse.bind(&[(b, ()), (replacement, ())]);
        assert_eq!((sparse.get(a), sparse.get(b), sparse.get(replacement)), (None, Some(0), Some(1)));
    }

    #[test]
    fn repeated_position_ids_and_shared_colors_follow_final_values() {
        let mut m = fans(4);
        let (lo, hi) = (-Vec3::ONE, Vec3::splat(5.0));
        let vertices = m.verts.ids();
        let colors = m.colors.ids();
        let edits = em::Journal {
            verts: vec![vertices[1], vertices[0], vertices[1]],
            colors: vec![colors[0], colors[0]],
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        for (z, value) in [(0., 1.), (0.5, 0.25), (1., 0.5), (1., 0.75), (0., 1.)] {
            m.set_wrap_positions(&[Vec3::Z * z, Vec3::Y], Vec3::ZERO);
            assert!(m.set_color_rgb(colors[0] as f64, [value; 3]));
            let Delivery::Packet(packet) = sender.publish(&m, &edits, lo, hi) else { panic!("missing update") };
            assert!(viewer.apply(packet));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
            if z != 0. {
                assert!(matches!(sender.publish(&m, &edits, lo, hi), Delivery::Unchanged));
            }
        }
    }

    #[test]
    fn repeated_edits_preserve_order_and_resume_from_a_full_mesh() {
        let mut m = fans(3);
        let (lo, hi) = m.bounds().unwrap();
        let color = m.colors.ids()[0];
        let edits = em::Journal { verts: m.verts.ids(), colors: vec![color], ..Default::default() };
        let mut sender = Stream::Idle;
        let mut viewer = Stream::Idle;
        let packet = |sender: &mut Stream, m: &Mesh, edits: &em::Journal| {
            let Delivery::Packet(update) = sender.publish(m, edits, lo, hi) else { panic!("missing mesh update") };
            update
        };
        assert!(viewer.apply(packet(&mut sender, &m, &edits)));
        m.set_wrap_positions(&[Vec3::Z], Vec3::ZERO);
        let first = packet(&mut sender, &m, &edits);
        assert!(matches!(&first, MeshUpdate::Shaded(..)));
        // Continue publishing before the next draw has read the first edit.
        assert!(m.set_color_rgb(color as f64, [0.5, 1.0, 0.3]));
        let second = packet(&mut sender, &m, &edits);
        assert!(matches!(&second, MeshUpdate::Colors(true, _)));
        assert!(m.set_color_rgb(color as f64, [0.5001, 1.0, 0.3]));
        assert!(matches!(sender.publish(&m, &edits, lo, hi), Delivery::Unchanged));
        assert!(viewer.apply(first));
        let Stream::Viewing(pending, _) = &viewer else { unreachable!() };
        let held = pending.clone();
        assert!(viewer.apply(second));
        assert_ne!(held.as_ref(), viewer.view().unwrap().0);
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        let malformed = || MeshUpdate::Colors(true, Blob(Arc::new(vec![1, 2, 3])));
        assert!(!Stream::Idle.apply(malformed()));
        assert!(!viewer.apply(malformed()));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        assert!(m.set_color_rgb(color as f64, [1.0; 3]));
        let clear = packet(&mut sender, &m, &edits);
        assert!(matches!(&clear, MeshUpdate::Colors(false, _)));
        assert!(viewer.apply(clear));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        let normals = em::Journal { normals: m.normals.ids(), ..Default::default() };
        let refreshed = packet(&mut sender, &m, &normals);
        assert!(matches!(refreshed, MeshUpdate::Shaded(..)));
        assert!(viewer.apply(refreshed));
        m.set_wrap_positions(&[Vec3::Y], Vec3::ZERO);
        let moved = packet(&mut sender, &m, &edits);
        assert!(matches!(moved, MeshUpdate::Joined(..)));
        assert!(viewer.apply(moved));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        sender = Stream::Restart;
        let mut rejoined = Stream::Idle;
        let initial = packet(&mut sender, &m, &em::Journal::default());
        assert!(matches!(&initial, MeshUpdate::Begin(..)));
        assert!(rejoined.apply(initial));
        assert_eq!(rejoined.view().unwrap().0, build_copy(&m, lo, hi).verts);
    }

    #[test]
    fn pending_colors_merge_overlaps_and_yield_to_a_full_update() {
        let colors = |ids: &[u32]| Pending { change: VertexChange::Attributes, colors: ids.to_vec() };
        let mut pending = colors(&[1, 3, 8]);
        pending.merge(colors(&[0, 3, 7]));
        assert_eq!(pending.colors, [0, 1, 3, 7, 8]);
        pending.merge(colors(&[]));
        pending.merge(colors(&[4]));
        assert!(pending.colors.is_empty());
        assert_eq!(pending.change, VertexChange::Attributes);
        pending.merge(Pending {
            change: VertexChange::Corners { first: 0, end: 3, bounds: None },
            colors: Vec::new(),
        });
        assert_eq!(pending.change, VertexChange::Full);
    }

    #[test]
    fn sparse_colors_follow_shared_corners_and_keep_tint_transitions_atomic() {
        let mut m = fans(3);
        let (lo, hi) = m.bounds().unwrap();
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        let colors = m.colors.ids();
        let (a, b) = (colors[0], colors[1]);
        let send = |stream: &mut Stream, mesh: &Mesh, ids: &[u64]| {
            let edits = em::Journal { colors: ids.to_vec(), ..Default::default() };
            let Delivery::Packet(packet) = stream.publish(mesh, &edits, lo, hi) else { panic!("missing update") };
            packet
        };
        assert!(viewer.apply(send(&mut sender, &m, &[])));
        assert!(m.set_color_rgb(a as f64, [0.25; 3]));
        assert!(viewer.apply(send(&mut sender, &m, &[a])));
        for (id, value) in [(b, 0.5), (a, 1.0)] {
            assert!(m.set_color_rgb(id as f64, [value; 3]));
            let packet = send(&mut sender, &m, &[b, a, b]);
            assert!(matches!(packet, MeshUpdate::ColorDiff(..)));
            let mut change = VertexChange::Full;
            assert!(viewer.apply_changed(&packet, &mut change));
            assert_eq!(change, VertexChange::Attributes);
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        }
        let expected = build_copy(&m, lo, hi).verts;
        let count = expected.len() as u32;
        for indices in [[0, count], [0, 0], [1, 0]] {
            let mut bytes = vec![0; COLOR_WIDTH * 2];
            for (chunk, i) in bytes.chunks_exact_mut(COLOR_WIDTH).zip(indices) {
                chunk[..4].copy_from_slice(&i.to_le_bytes());
            }
            assert!(!viewer.apply(MeshUpdate::ColorDiff(count, Blob(Arc::new(bytes)))));
            assert_eq!(viewer.view().unwrap().0, expected);
        }
        for (n, width) in [(count, COLOR_WIDTH - 1), (count + 1, COLOR_WIDTH)] {
            assert!(!viewer.apply(MeshUpdate::ColorDiff(n, Blob(Arc::new(vec![0; width])))));
            assert_eq!(viewer.view().unwrap().0, expected);
        }
        assert!(m.set_color_rgb(b as f64, [1.0; 3]));
        let clear = send(&mut sender, &m, &[b]);
        assert!(matches!(clear, MeshUpdate::Colors(false, _)));
        assert!(viewer.apply(clear));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
    }

    #[test]
    fn shaded_updates_preserve_shared_corners_and_collapsed_faces_across_restarts() {
        let mut m = fans(3);
        let (lo, hi) = (-Vec3::ONE, Vec3::new(3.0, 2.0, 0.25));
        let color = m.colors.ids()[0];
        let edits = em::Journal {
            verts: m.verts.ids(),
            colors: vec![color, color],
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        let points = [Vec3::Z, Vec3::Y, Vec3::X, -Vec3::Y, -Vec3::X];
        for (positions, rgb) in [
            (points, [1.0; 3]),
            ([Vec3::ZERO; 5], [0.5, 1.0, 0.3]),
            (points, [1.0; 3]),
            ([Vec3::Z, Vec3::Y, Vec3::Y, Vec3::ZERO, -Vec3::X], [0.2; 3]),
        ] {
            m.set_wrap_positions(&positions, Vec3::ZERO);
            assert!(m.set_color_rgb(color as f64, rgb));
            let packet = sender.bend(&m, &edits, lo, hi).unwrap();
            if let MeshUpdate::Shaded(tint, Blob(ref bytes)) = packet {
                assert_eq!(tint, rgb != [1.0; 3]);
                assert_eq!(bytes.len(), 36 * size_of::<ShadedCorner>());
            } else {
                assert!(viewer.view().is_none());
            }
            assert!(viewer.apply(packet));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        }
        sender = Stream::Restart;
        let mut rejoined = Stream::Idle;
        assert!(rejoined.apply(sender.bend(&m, &em::Journal::default(), lo, hi).unwrap()));
        assert_eq!(rejoined.view(), viewer.view());
    }

    #[test]
    #[ignore = "release timing for repeated shaded packets of 888 triangles"]
    fn measure_shaded_packets() {
        let mut m = fans(222);
        let (lo, hi) = m.bounds().unwrap();
        let edits = em::Journal {
            verts: m.verts.ids(),
            colors: m.colors.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        assert!(viewer.apply(sender.bend(&m, &edits, lo, hi).unwrap()));
        let start = std::time::Instant::now();
        for i in 0..1000 {
            m.set_wrap_positions(&[Vec3::Z * (i % 5) as f32], Vec3::ZERO);
            assert!(m.set_color_rgb(edits.colors[0] as f64, [0.5, (i % 2) as f32, 0.2]));
            let packet = sender.bend(std::hint::black_box(&m), &edits, lo, hi).unwrap();
            assert!(viewer.apply(packet));
            std::hint::black_box(&viewer);
        }
        eprintln!("1000 shaded round trips took {:?}", start.elapsed());
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
    }

    #[test]
    fn moving_past_original_bounds_and_rejoining_keep_the_native_corners() {
        let mut m = folded_sheet(Vec3::Z);
        let (lo, hi) = (-Vec3::Y, Vec3::ONE * 2.0);
        let edits = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        for n in 0..3 {
            m.set_wrap_positions(&[Vec3::X * (n * 3) as f32, Vec3::X, Vec3::Y * 1.5], Vec3::ZERO);
            let update = sender.bend(&m, &edits, lo, hi).unwrap();
            if n == 0 {
                assert!(matches!(update, MeshUpdate::Begin(..)));
            } else {
                let MeshUpdate::Positions(Blob(bytes)) = &update else {
                    panic!("expected only positions")
                };
                assert_eq!(bytes.len(), 6 * size_of::<[f32; 3]>());
            }
            assert!(viewer.apply(update));
            assert_eq!(
                viewer.view().unwrap(),
                (build_copy(&m, lo, hi).verts.as_slice(), hi - lo)
            );
        }
        sender = Stream::Restart;
        let mut rejoined = Stream::Idle;
        assert!(rejoined.apply(sender.bend(&m, &em::Journal::default(), lo, hi).unwrap()));
        assert_eq!(rejoined.view(), viewer.view());
    }

    #[test]
    fn a_bend_on_another_axis_retains_prior_headroom() {
        let mut m = folded_sheet(Vec3::Z);
        let (mut lo, mut hi) = (Vec3::ZERO, Vec3::ONE);
        let mut sender = Stream::Idle;
        let mut viewer = Stream::Idle;
        let edits = em::Journal { verts: m.verts.ids(), ..Default::default() };
        for (step, point) in [
            Vec3::new(2., 0., 0.),
            Vec3::new(2., 2., 0.),
            Vec3::new(2.01, 2., 0.),
            Vec3::new(2.01, 2.01, 0.),
        ].into_iter().enumerate() {
            m.set_wrap_positions(&[point, Vec3::X, Vec3::Y], Vec3::ZERO);
            let previous = (lo, hi);
            let Delivery::Packet(packet) = sender.update(&m, &edits, &mut lo, &mut hi) else { panic!("missing bend") };
            if step == 1 {
                assert_eq!((lo.x, hi.x), (previous.0.x, previous.1.x));
            } else if step > 1 {
                assert_eq!((lo, hi), previous);
                assert!(matches!(packet, MeshUpdate::Positions(..)));
            }
            assert!(viewer.apply(packet));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        }
        // Layout edits still choose fresh bounds for the new geometry.
        let layout = em::Journal { layout: true, ..Default::default() };
        assert!(matches!(sender.update(&m, &layout, &mut lo, &mut hi), Delivery::Packet(MeshUpdate::Begin(..))));
        assert_eq!((lo, hi), super::super::face_bounds(&m));
    }

    #[test]
    fn new_bounds_preserve_the_mesh_origin_and_small_bends_keep_the_stream() {
        let mut m = folded_sheet(Vec3::Z);
        let (mut lo, mut hi) = (-Vec3::Y, Vec3::ONE * 2.0);
        let edits = em::Journal { verts: m.verts.ids(), ..Default::default() };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        let Delivery::Packet(initial) = sender.update(&m, &edits, &mut lo, &mut hi) else { panic!("expected initial mesh") };
        assert!(viewer.apply(initial));
        m.set_wrap_positions(&[Vec3::X * 10., Vec3::X, Vec3::Y * 1.5], Vec3::ZERO);
        let Delivery::Packet(update) = sender.update(&m, &edits, &mut lo, &mut hi) else { panic!("expected new bounds") };
        let MeshUpdate::Begin(centre, extent, _) = &update else { panic!("expected new bounds") };
        let (centre, extent) = (Vec3::from(*centre), Vec3::from(*extent));
        assert_eq!((centre, extent), norm_box(lo, hi));
        assert!(viewer.apply(update));
        let (verts, _) = viewer.view().unwrap();
        assert!(verts.iter().any(|v| (Vec3::from(v.pos) * extent + centre).abs_diff_eq(Vec3::X * 10., 1e-5)));
        assert!(verts.iter().all(|v| Vec3::from(v.pos).abs().max_element() <= 0.50001));
        m.set_wrap_positions(&[Vec3::X * 10.05, Vec3::X, Vec3::Y * 1.5], Vec3::ZERO);
        let Delivery::Packet(small) = sender.update(&m, &edits, &mut lo, &mut hi) else { panic!("expected positions") };
        assert!(matches!(small, MeshUpdate::Positions(_)));
        assert!(viewer.apply(small));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
    }

    #[test]
    fn a_bend_without_published_uv_bindings_restarts_the_base() {
        let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
        let m = folded_sheet(Vec3::Z);
        let positions = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        let mut sender = Stream::Idle;
        let mut viewer = Stream::Idle;
        assert!(viewer.apply(sender.bend(&m, &positions, lo, hi).unwrap()));
        for edit in [
            em::Journal {
                layout: true,
                ..Default::default()
            },
            em::Journal {
                uvs: vec![1],
                ..Default::default()
            },
        ] {
            let replacement = sender.bend(&m, &edit, lo, hi).unwrap();
            assert!(matches!(replacement, MeshUpdate::Begin(..)));
            assert!(viewer.apply(replacement));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
            assert!(viewer.apply(sender.bend(&m, &positions, lo, hi).unwrap()));
        }
    }

    #[test]
    fn automatic_normals_and_colors_follow_a_bending_sheet() {
        let mut m = Mesh::default();
        let ids = [Vec3::ZERO, Vec3::X, Vec3::Y].map(|p| m.add_vertex(p));
        m.add_face(&ids).unwrap();
        let (lo, hi) = (-Vec3::ONE, Vec3::new(4.0, 2.0, 0.25));
        let edits = em::Journal {
            verts: ids.to_vec(),
            colors: m.colors.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        assert!(viewer.apply(sender.bend(&m, &edits, lo, hi).unwrap()));
        for (height, rgb) in [(0.25, [0.1, 0.5, 0.8]), (0.0, [1.0; 3]), (1.5, [0.5; 3])] {
            m.set_wrap_positions(&[Vec3::Z * height, Vec3::X, Vec3::Y], Vec3::ZERO);
            assert!(m.set_color_rgb(edits.colors[0] as f64, rgb));
            let update = sender.bend(&m, &edits, lo, hi).unwrap();
            assert!(matches!(update, MeshUpdate::Shaded(..)));
            assert!(viewer.apply(update));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);
        }
    }

    #[test]
    fn a_normal_edit_switches_a_position_stream_to_shading() {
        let (lo, hi) = (Vec3::ZERO, Vec3::ONE);
        let m = folded_sheet(Vec3::Z);
        let changed = folded_sheet(Vec3::X);
        let mut sender = Stream::Idle;
        let mut viewer = Stream::Idle;
        let edits = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        assert!(viewer.apply(sender.bend(&m, &edits, lo, hi).unwrap()));
        let edits = em::Journal {
            normals: m.normals.ids(),
            ..Default::default()
        };
        assert!(viewer.apply(sender.bend(&changed, &edits, lo, hi).unwrap()));
        assert_eq!(viewer.view().unwrap().0, build_copy(&changed, lo, hi).verts);
    }

    #[test]
    fn pending_upload_sees_its_own_snapshot_and_later_updates_reuse_storage() {
        for mut mesh in [folded_sheet(Vec3::Y), fans(2)] {
            let (lo, hi) = mesh.bounds().unwrap();
            let edits = em::Journal { verts: mesh.verts.ids(), ..Default::default() };
            let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            let Stream::Viewing(verts, _) = &viewer else { unreachable!() };
            let pending = Arc::clone(verts);
            assert!(!viewer.apply(MeshUpdate::Shaded(false, Blob(Arc::new(vec![0; 8])))));
            assert_eq!(viewer.view().unwrap().0.as_ptr(), pending.as_ptr());
            let original = pending[0];
            mesh.set_wrap_positions(&[Vec3::Z], Vec3::ZERO);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            let updated = viewer.view().unwrap().0;
            assert_ne!(original.pos, updated[0].pos);
            assert_eq!(original, pending[0]);
            let storage = updated.as_ptr();
            assert_ne!(storage, pending.as_ptr());
            drop(pending);
            mesh.set_wrap_positions(&[Vec3::Z * 2.0], Vec3::ZERO);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            assert_eq!(viewer.view().unwrap().0.as_ptr(), storage);
            assert_eq!(viewer.view().unwrap().0, build_copy(&mesh, lo, hi).verts);
        }
    }

    #[test]
    fn viewer_upload_uses_the_final_span_and_only_changed_positions() {
        use bytemuck::Zeroable;
        let mut viewer = Stream::Viewing(vec![Vertex::zeroed(); 6].into(), Vec3::ONE);
        let corners = |edits: &[(u32, Vec3)]| {
            let mut bytes = Vec::new();
            for &(index, p) in edits {
                bytes.extend_from_slice(&index.to_le_bytes());
                let corner = ShadedCorner { position: p.to_array(), ..ShadedCorner::zeroed() };
                bytes.extend_from_slice(bytemuck::bytes_of(&corner));
            }
            MeshUpdate::Corners(6, false, Blob(Arc::new(bytes)))
        };
        let mut first = VertexChange::Full;
        assert!(viewer.apply_changed(&corners(&[(2, Vec3::X), (4, Vec3::Y)]), &mut first));
        assert_eq!(first, VertexChange::Corners {
            first: 2, end: 5, bounds: Some((Vec3::ZERO, Vec3::new(1., 1., 0.))),
        });
        let mut second = VertexChange::Full;
        assert!(viewer.apply_changed(&corners(&[(1, -Vec3::Z), (2, Vec3::ZERO)]), &mut second));
        // The X excursion belonged to the undrawn intermediate state.
        assert_eq!(first.merge(second), VertexChange::Corners { first: 1, end: 5, bounds: None });
        let colors = MeshUpdate::Colors(true, Blob(Arc::new(vec![255; 6 * 4])));
        assert!(viewer.apply_changed(&colors, &mut second));
        assert_eq!(second, VertexChange::Attributes);
        assert_eq!(second.merge(second), VertexChange::Attributes);
        assert_eq!(first.merge(second), VertexChange::Full);
        assert_eq!(second.merge(first), VertexChange::Full);
    }

    #[test]
    fn sparse_edits_preserve_neighbor_normals_and_uv_seams() {
        use mlua::{Lua, MultiValue, Value};
        let mut mesh = fans(5);
        let face = mesh.faces.ids()[0];
        let seam = mesh.add_uv(glam::Vec2::new(-0.5, 0.25));
        let corners = mesh.corner_ids();
        let lua = Lua::new();
        let uvs = [seam, corners[1][2], corners[2][2]].map(|i| i as f64);
        let values = Value::Table(lua.create_sequence_from(uvs).unwrap());
        let args = MultiValue::from_iter([Value::Nil, Value::Number(face as f64), values]);
        em::call(&lua, &mut mesh, "SetFaceUVs", &args).unwrap();
        let (lo, hi) = (-Vec3::ONE, Vec3::splat(6.0));
        let edits = em::Journal {
            verts: mesh.verts.ids(),
            colors: mesh.colors.ids(),
            ..Default::default()
        };
        let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
        let mut pending = Vec::new();
        for (step, rim) in [Vec3::Y, Vec3::Y + Vec3::Z, Vec3::ZERO, Vec3::Y, -Vec3::Z].into_iter().enumerate() {
            mesh.set_wrap_positions(&[Vec3::ZERO, rim], Vec3::ZERO);
            assert!(mesh.set_color_rgb(edits.colors[0] as f64, [0.25, step as f32 / 8.0, 0.75]));
            let Delivery::Packet(packet) = sender.publish(&mesh, &edits, lo, hi) else { panic!("missing update") };
            if step >= 2 {
                assert!(matches!(packet, MeshUpdate::Joined(..)));
            }
            pending.push((packet, build_copy(&mesh, lo, hi).verts));
        }
        for (packet, expected) in pending {
            assert!(viewer.apply(packet));
            assert_eq!(viewer.view().unwrap().0, expected);
        }
        let expected = build_copy(&mesh, lo, hi).verts;
        let count = expected.len() as u32;
        let width = size_of::<u32>() + size_of::<ShadedCorner>();
        for indexes in [[0, count], [0, 0], [1, 0]] {
            let mut bytes = vec![0; width * 2];
            for (chunk, index) in bytes.chunks_exact_mut(width).zip(indexes) {
                chunk[..4].copy_from_slice(&index.to_le_bytes());
            }
            assert!(!viewer.apply(MeshUpdate::Corners(count, true, Blob(Arc::new(bytes)))));
            assert_eq!(viewer.view().unwrap().0, expected);
        }
        assert!(!viewer.apply(MeshUpdate::Corners(count, false, Blob(Arc::new(vec![0; width - 1])))));
        assert_eq!(viewer.view().unwrap().0, expected);
    }

    #[test]
    fn shared_corner_packets_preserve_face_normals_and_validate_before_copy() {
        let mesh = fans(2);
        let (lo, hi) = mesh.bounds().unwrap();
        let (centre, extent) = norm_box(lo, hi);
        let copy = build_copy(&mesh, lo, hi);
        let mut cache = ShadeCache::new(&copy.ids);
        surface(&mut cache, &mesh, centre, extent);
        let dense = &mut cache.dense;
        let sources = joined_sources(dense);
        assert!(!sources.is_empty());
        // Different face normals on a common binding cannot be shared.
        dense.positions[dense.slots[1][0] as usize].1.z = 1.0;
        dense.normals[dense.slots[0][1] as usize].1.value = Vec3::ZERO;
        let len = dense.slots.len();
        let original: Arc<[Vertex]> = copy.verts.into();
        let mut full = Stream::Viewing(original.clone(), extent);
        let mut packed = Stream::Viewing(original.clone(), extent);
        assert!(full.apply(shaded(dense, centre, extent, false)));
        let update = joined(dense, centre, extent, false, &sources, None, len);
        assert!(matches!(&update, MeshUpdate::Joined(..)));
        assert!(packed.apply(update));
        assert_eq!(full.view(), packed.view());
        let mut viewer = Stream::Viewing(original.clone(), extent);
        for (tags, literals) in [
            (vec![1], 2), (vec![0, 65], 5), (vec![64, 3], 3),
            (vec![0, 64, 3, 0, 0, 0], 6), (vec![0, 64, 7, 0, 0, 0], 6), (vec![0, 0], 3),
        ] {
            let data = vec![0; literals * size_of::<ShadedCorner>()];
            assert!(!viewer.apply(MeshUpdate::Joined(len as u32, true, Blob(Arc::new(tags)), Blob(Arc::new(data)))));
            let Stream::Viewing(v, _) = &viewer else { unreachable!() };
            assert!(Arc::ptr_eq(&original, v));
        }
    }

    fn set_uv(lua: &mlua::Lua, mesh: &mut Mesh, id: u64, uv: glam::Vec2) {
        use mlua::{MultiValue, Value};
        let value = lua.create_userdata(crate::ltypes::LVector2(uv)).unwrap();
        let args = MultiValue::from_iter([Value::Nil, Value::Number(id as f64), Value::UserData(value)]);
        em::call(lua, mesh, "SetUV", &args).unwrap();
    }

    #[test]
    fn invalid_mapped_edits_leave_the_view_unchanged() {
        let mesh = fans(2);
        let (lo, hi) = mesh.bounds().unwrap();
        let mut viewer = Stream::Idle;
        assert!(viewer.apply(Stream::Idle.bend(&mesh, &em::Journal::default(), lo, hi).unwrap()));
        let expected = build_copy(&mesh, lo, hi).verts;
        let count = expected.len() as u32;
        let packet = |n, body| MeshUpdate::Mapped(n, false, Blob(Arc::new(body)));
        for indices in [[0, count], [4, 4], [3, 2]] {
            let mut body = vec![0; 2 * MAPPED_WIDTH];
            for (chunk, i) in body.chunks_exact_mut(MAPPED_WIDTH).zip(indices) {
                chunk[..4].copy_from_slice(&i.to_le_bytes());
            }
            assert!(!viewer.apply(packet(count, body)));
        }
        assert!(!viewer.apply(packet(count, vec![0; MAPPED_WIDTH - 1])));
        assert!(!viewer.apply(packet(count - 3, vec![0; MAPPED_WIDTH])));
        assert_eq!(viewer.view().unwrap().0, expected);
    }

    #[test]
    fn mixed_edits_keep_the_base_and_preserve_every_corner() {
        let lua = mlua::Lua::new();
        for mut mesh in [fans(17), folded_sheet(Vec3::Z)] {
            let (mut lo, mut hi) = (Vec3::splat(-2.), Vec3::splat(20.));
            let vertices = mesh.verts.ids();
            let uv = *mesh.uvs.ids().last().unwrap();
            let color = *mesh.colors.ids().last().unwrap();
            let edits = em::Journal {
                verts: vec![vertices[0], vertices[0]],
                uvs: vec![uv, uv],
                colors: vec![color],
                ..Default::default()
            };
            let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            let mut pending = Vec::new();
            // UVs and colors need not belong to the triangles that moved.
            let changes = [(0.25, 0.1), (0.75, 0.8), (0.75, 0.5), (0., 1.), (1., 0.2)];
            for (step, (z, v)) in changes.into_iter().enumerate() {
                mesh.set_wrap_positions(&[Vec3::Z * z], Vec3::ZERO);
                set_uv(&lua, &mut mesh, uv, glam::Vec2::new(-v, v));
                assert!(mesh.set_color_rgb(color as f64, [v; 3]));
                let Delivery::Packet(packet) = sender.update(&mesh, &edits, &mut lo, &mut hi) else {
                    panic!("expected a live mesh update")
                };
                let MeshUpdate::Mapped(n, _, Blob(ref body)) = packet else { panic!("expected mapped update") };
                if step == 1 && n > 6 {
                    assert!(body.len() < n as usize * MAPPED_WIDTH);
                }
                pending.push((packet, build_copy(&mesh, lo, hi).verts));
            }
            for (packet, expected) in pending {
                assert!(viewer.apply(packet));
                assert_eq!(viewer.view().unwrap().0, expected);
            }
            mesh.set_wrap_positions(&[Vec3::Z * (hi.z + 1.)], Vec3::ZERO);
            let Delivery::Packet(base) = sender.update(&mesh, &edits, &mut lo, &mut hi) else { panic!() };
            assert!(matches!(base, MeshUpdate::Begin(..)));
            assert!(viewer.apply(base));
            assert_eq!(viewer.view().unwrap().0, build_copy(&mesh, lo, hi).verts);
        }
    }

    #[test]
    #[ignore = "release timing of mixed position, color and UV edits versus full mesh packets"]
    fn measure_mixed_packets() {
        let lua = mlua::Lua::new();
        let mut mesh = fans(1024);
        let (mut lo, mut hi) = (Vec3::splat(-2.), Vec3::splat(1025.));
        let edits = em::Journal {
            verts: mesh.verts.ids().into_iter().take(32).collect(),
            uvs: mesh.uvs.ids().into_iter().rev().take(8).collect(),
            colors: mesh.colors.ids().into_iter().step_by(109).collect(),
            ..Default::default()
        };
        let mut positions: Vec<_> = edits.verts.iter().map(|&id| mesh.pos(id).unwrap()).collect();
        for restart in [true, false, false, true] {
            let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
            assert!(viewer.apply(sender.bend(&mesh, &edits, lo, hi).unwrap()));
            let mut bytes = 0;
            let start = std::time::Instant::now();
            for i in 0..200 {
                let t = (i % 7) as f32 / 7.;
                for p in &mut positions { p.z = t; }
                mesh.set_wrap_positions(&positions, Vec3::ZERO);
                for &id in &edits.uvs { set_uv(&lua, &mut mesh, id, glam::Vec2::new(t, -t)); }
                for &id in &edits.colors { assert!(mesh.set_color_rgb(id as f64, [t; 3])); }
                if restart { sender = Stream::Restart; }
                let Delivery::Packet(packet) = sender.update(&mesh, &edits, &mut lo, &mut hi) else { panic!() };
                bytes += match &packet {
                    MeshUpdate::Begin(_, _, Blob(body)) | MeshUpdate::Mapped(_, _, Blob(body)) => body.len(),
                    _ => panic!("unexpected packet"),
                };
                assert!(viewer.apply(packet));
                std::hint::black_box(&viewer);
            }
            eprintln!("restart={restart}, 200 round trips {:?}, {} bytes per update", start.elapsed(), bytes / 200);
            assert_eq!(viewer.view().unwrap().0, build_copy(&mesh, lo, hi).verts);
        }
    }

    #[test]
    fn texture_updates_keep_gpu_corners_and_restart_cleanly() {
        let lua = mlua::Lua::new();
        for mut m in [fans(3), folded_sheet(Vec3::Z)] {
            let (lo, hi) = m.bounds().unwrap();
            let color = m.colors.ids()[0];
            let uv = m.uvs.ids()[1];
            let texture = em::Journal { uvs: vec![uv], colors: vec![color], ..Default::default() };
            let (mut sender, mut viewer) = (Stream::Idle, Stream::Idle);
            let send = |sender: &mut Stream, m: &Mesh, edits: &em::Journal| {
                let Delivery::Packet(update) = sender.publish(m, edits, lo, hi) else { panic!("expected update") };
                update
            };
            let initial = send(&mut sender, &m, &texture);
            assert!(matches!(&initial, MeshUpdate::Begin(..)));
            assert!(viewer.apply(initial));
            let malformed = || MeshUpdate::Texture(true, Blob(Arc::new(vec![0; 12])));
            assert!(!viewer.apply(malformed()));
            assert!(!Stream::Idle.apply(malformed()));
            assert_eq!(viewer.view().unwrap().0, build_copy(&m, lo, hi).verts);

            let mut queued = Vec::new();
            for value in [0.25, -0.5, 1.0] {
                set_uv(&lua, &mut m, uv, glam::Vec2::splat(value));
                assert!(m.set_color_rgb(color as f64, [value.abs(); 3]));
                let packet = send(&mut sender, &m, &texture);
                assert!(matches!(packet, MeshUpdate::Texture(..)));
                queued.push((packet, build_copy(&m, lo, hi).verts));
            }
            for (packet, expected) in queued {
                assert!(viewer.apply(packet));
                assert_eq!(viewer.view().unwrap().0, expected);
            }
            let mixed = em::Journal { verts: m.verts.ids(), ..texture.clone() };
            let complete = send(&mut sender, &m, &mixed);
            assert!(matches!(&complete, MeshUpdate::Mapped(..)));
            assert!(viewer.apply(complete));
            sender = Stream::Restart;
            let mut rejoined = Stream::Idle;
            assert!(rejoined.apply(send(&mut sender, &m, &texture)));
            assert_eq!(rejoined.view(), viewer.view());
        }
    }

    #[test]
    fn invalid_positions_leave_the_last_complete_mesh_intact() {
        let mut viewer = Stream::Idle;
        let truncated = || MeshUpdate::Positions(Blob(Arc::new(vec![0; 12])));
        assert!(!viewer.apply(truncated()));
        let m = folded_sheet(Vec3::Y);
        let edits = em::Journal {
            verts: m.verts.ids(),
            ..Default::default()
        };
        assert!(viewer.apply(Stream::Idle.bend(&m, &edits, Vec3::ZERO, Vec3::ONE).unwrap()));
        assert!(!viewer.apply(truncated()));
        assert!(!viewer.apply(MeshUpdate::Begin([0.; 3], [1.0; 3], Blob(Arc::new(vec![0; 68])))));
        assert_eq!(viewer.view().unwrap().0, build_copy(&m, Vec3::ZERO, Vec3::ONE).verts);
    }
}
