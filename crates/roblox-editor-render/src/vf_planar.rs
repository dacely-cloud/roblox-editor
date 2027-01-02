//! A flat mirror is a cropped, off-axis view through its face. Draw it
//! from the original scene, including geometry culled by the main camera.
//! The main camera's transparency, GUI and reflection passes are never
//! replayed, so one pane cannot capture another pane's image.

#[path = "wet_planar.rs"]
pub(in crate::render) mod wet;

use std::hash::{Hash, Hasher};
use std::ops::Range;

use glam::Vec4;
use rustc_hash::{FxHashMap, FxHasher};
use roblox_editor_core::mech;

use super::{Globals, HashMap, InstanceRaw, Mat4, Pass, Ref, Renderer, Request, Vec3, wgpu};
use super::super::{
    box_visible_rel, draw_key, frustum_rel, mesh_visible, pass_of, raw_sphere,
    seen_sphere, shows, sphere_visible_rel, to_raw, Bound, Mesh, MeshLodView, PerFrameLists,
    StaticLayout, VertexSlabAlloc, ViewportPipelines, NO_PLANAR, UNBOUND,
};

#[path = "vf_damage.rs"]
pub(in crate::render) mod damage;

/// All cameras share the world's mesh and material buffers. One instance
/// stream holds off-camera movers and joins fragmented visible ranges.
#[derive(Default)]
pub(in crate::render) struct State {
    pub(super) version: u64,
    pub(in crate::render) damage: damage::Damage,
    previous: Option<(u64, u64, u64)>,
    /// The world was drawn since the views were last looked at.
    pub(super) delivered: bool,
    /// A change was shown before the world's pass delivered its data.
    pub(super) early: bool,
    visibility: StaticViews,
    spill: Option<wgpu::Buffer>,
    reserve: usize,
    elements: FxHashMap<Ref, Elements>,
}

impl State {
    pub(super) fn buffer_size(&self) -> u64 {
        self.spill_size() + self.elements.values().filter_map(|e| e.buffer.as_ref()).map(wgpu::Buffer::size).sum::<u64>()
    }

    fn spill_size(&self) -> u64 {
        self.spill.as_ref().map_or(0, wgpu::Buffer::size)
    }

    fn release(&mut self) {
        self.visibility = StaticViews::default();
        self.elements.clear();
        self.damage.begin(false);
        self.release_spill();
    }

    fn release_spill(&mut self) {
        self.reserve = 0;
        if let Some(buffer) = self.spill.take() {
            #[cfg(target_arch = "wasm32")]
            buffer.destroy();
            drop(buffer);
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone)]
struct Section {
    base: u32,
    remap: Option<std::sync::Arc<[u32]>>,
    corners: Range<u32>,
}

impl PartialEq for Section {
    fn eq(&self, other: &Self) -> bool {
        self.base == other.base && self.corners == other.corners && match (&self.remap, &other.remap) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

/// Cache only which immutable corner ranges occupy each view's element
/// buffer. A pure lighting or pose change can reuse the same indices
/// without reusing images or relying on collision-prone hashes.
#[derive(Default)]
struct Elements {
    previous: Vec<Section>,
    buffer: Option<wgpu::Buffer>,
    length: u32,
}

impl Elements {
    fn update(
        &mut self, rs: &egui_wgpu::RenderState, next: &mut Vec<Section>, length: u32,
        indices: &mut Vec<u32>, maximum: u64,
    ) -> bool {
        if self.previous == *next { return true; }
        let bytes = u64::from(length) * size_of::<u32>() as u64;
        if bytes > maximum { return false; }
        let existing = self.buffer.as_ref().filter(|b| b.size() >= bytes);
        let mut first = 0;
        let mut last = next.len();
        let mut offset = 0usize;
        let mut end = length as usize;
        if existing.is_some() {
            for (a, b) in self.previous.iter().zip(next.iter()) {
                if a != b { break; }
                first += 1;
                offset += a.corners.len();
            }
            if self.length == length {
                for (a, b) in self.previous[first..].iter().rev().zip(next[first..].iter().rev()) {
                    if a != b { break; }
                    last -= 1;
                    end -= a.corners.len();
                }
            }
        }
        indices.clear();
        if indices.try_reserve(end - offset).is_err() { return false; }
        for section in &next[first..last] {
            let span = &section.corners;
            let base = section.base;
            if let Some(remap) = &section.remap {
                let src = &remap[span.start as usize..span.end as usize];
                indices.extend(src.iter().map(|i| base + *i));
            } else {
                indices.extend(base + span.start..base + span.end);
            }
        }
        if let Some(buffer) = existing {
            if !indices.is_empty() {
                rs.queue.write_buffer(buffer, offset as u64 * size_of::<u32>() as u64,
                    bytemuck::cast_slice(indices));
            }
        } else {
            let Ok(buffer) = super::super::try_create_buffer_with_data_sized(
                &rs.device, &rs.queue, "planar corners", bytes.next_power_of_two().min(maximum),
                bytemuck::cast_slice(indices), wgpu::BufferUsages::INDEX,
            ) else { return false };
            self.buffer = Some(buffer);
        }
        self.length = length;
        std::mem::swap(&mut self.previous, next);
        true
    }
}

struct Selection {
    original: Range<u32>,
    packed: Option<Range<u32>>,
}

#[derive(Default)]
struct Scratch {
    spans: Vec<Range<u32>>,
    visible: Vec<u8>,
    sections: Vec<Section>,
    length: u32,
    indices: Vec<u32>,
    selections: Vec<Selection>,
    ready: Option<Ref>,
}

impl Scratch {

    /// Only disjoint ranges need a packed buffer. Use absolute slab
    /// indices so the draw also works without base vertex support.
    fn append(&mut self, remap: &Option<std::sync::Arc<[u32]>>, base: u32) -> Option<Range<u32>> {
        let size = self.spans.iter().map(Range::len).sum::<usize>();
        let end = self.length.checked_add(u32::try_from(size).ok()?)?;
        let range = self.length..end;
        self.sections.try_reserve(self.spans.len()).ok()?;
        self.sections.extend(self.spans.iter().map(|s| Section {
            base, remap: remap.clone(), corners: s.clone(),
        }));
        self.length = end;
        Some(range)
    }

    fn select(&mut self, mesh: &Mesh, run: &Run, parts: &[InstanceRaw], c: &Camera) -> Selection {
        let original = mesh.lod_corners(run.lod);
        let Some(bounds) = mesh.rigid_spans() else { return Selection { original, packed: None } };
        bounds.planar_runs(original, &parts[run.indices()], &c.planes, c.eye, &mut self.visible, &mut self.spans);
        let original = match self.spans.as_slice() {
            [] => 0..0,
            [span] => span.clone(),
            [first, .., last] => first.start..last.end,
        };
        let packed = if self.spans.len() > 1 && mesh.ibuf.is_some() == mesh.remap.is_some() {
            self.append(&mesh.remap, mesh.base_vertex)
        } else { None };
        Selection { original, packed }
    }
}

struct Camera {
    size: [u32; 2],
    eye: Vec3,
    globals: Globals,
    planes: [Vec4; 5],
    lod: MeshLodView,
    version: FxHasher,
    ordinal: usize,
    /// It shows a moving part whose texture has new contents.
    redraw: bool,
}

impl Camera {
    fn new(req: &Request, mut globals: Globals, world: u64) -> Option<Self> {
        let view = req.planar?;
        let d = view.distance;
        let [l, r, b, t] = view.slopes;
        if !(d > 0.0 && l < r && b < t) || !d.is_finite() || !view.slopes.iter().all(|v| v.is_finite()) {
            return None;
        }
        let n = req.cam.rot.z_axis;
        let eye = req.cam.pos - n * (2.0 * d);
        // A proper rotation keeps the world's backface winding. The GUI
        // mirrors U once. The physical face is the hardware near plane,
        // including triangles straddling the glass.
        let rot = Mat4::look_to_rh(Vec3::ZERO, n, req.cam.rot.y_axis);
        let near = d + mech::GUI_SURFACE_LIFT;
        let half = 0.5 * (t - b);
        let fov = 2.0 * half.atan();
        let aspect = (r - l) / (t - b);
        let off_axis = |mut proj: Mat4| {
            proj.z_axis.x = (r + l) / (r - l);
            proj.z_axis.y = (t + b) / (t - b);
            (proj.as_dmat4() * rot.as_dmat4()).as_mat4()
        };
        let reverse = off_axis(Mat4::perspective_infinite_reverse_rh(fov, aspect, near));
        let ordinary = off_axis(Mat4::perspective_rh(fov, aspect, near, near + mech::FAR));
        let inverse = ordinary.as_dmat4().inverse().as_mat4();
        if !eye.is_finite() || !reverse.is_finite() || !inverse.is_finite() { return None; }
        globals.view_proj = reverse.to_cols_array_2d();
        globals.inv_view_proj = inverse.to_cols_array_2d();
        globals.cam_pos[..3].copy_from_slice(&eye.to_array());
        globals.linear_parts();
        globals.env_spec[3] = 0.0;
        globals.reflection_view = [[0.0; 4]; 4];
        globals.reflection = [0.0; 4];
        let mut version = FxHasher::default();
        version.write_u64(world);
        Some(Self {
            ordinal: 0,
            redraw: false,
            size: req.size.map(|n| n.clamp(1, 4096).next_power_of_two()),
            eye, globals, planes: frustum_rel(reverse), lod: MeshLodView::new(eye, half), version,
        })
    }

    fn bit(&self) -> (usize, usize) {
        let bits = usize::BITS as usize;
        (self.ordinal / bits, 1 << (self.ordinal % bits))
    }

    fn sees(&self, lo: Vec3, hi: Vec3) -> bool {
        box_visible_rel(&self.planes, self.eye, lo, hi)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source { Static, Main, Spill }

type Key = (usize, usize);

struct Mover {
    key: Key,
    pass: Pass,
    source: Source,
    index: u32,
    visibility: usize,
}

#[derive(Clone)]
struct Run {
    source: Source,
    pass: Pass,
    key: Key,
    range: Range<u32>,
    lod: usize,
}

impl Run {
    fn indices(&self) -> Range<usize> {
        self.range.start as usize..self.range.end as usize
    }

    fn append(&self, world: &[InstanceRaw], main: &[InstanceRaw], spill: &mut Vec<InstanceRaw>) {
        match self.source {
            Source::Static => spill.extend_from_slice(&world[self.indices()]),
            Source::Main => spill.extend_from_slice(&main[self.indices()]),
            Source::Spill => spill.extend_from_within(self.indices()),
        }
    }
}

/// Preserve draw order and the original level of detail of each range.
/// Only copy transforms and per-instance attributes when it saves a draw.
/// Space already used by another view stays untouched until submission.
fn join_ranges(
    runs: &mut Vec<Run>, world: &[InstanceRaw], main: &[InstanceRaw], spill: &mut Vec<InstanceRaw>,
    capacity: usize,
) -> usize {
    let start = spill.len() as u32;
    let mut wanted = 0;
    runs.dedup_by(|next, prev| {
        if prev.key != next.key || prev.pass != next.pass || prev.lod != next.lod {
            return false;
        }
        let packed = prev.source == Source::Spill && prev.range.start >= start;
        let need = spill.len() + next.range.len() + if packed { 0 } else { prev.range.len() };
        if need > capacity {
            wanted = wanted.max(need);
            return false;
        }
        if !packed {
            let base = spill.len() as u32;
            prev.append(world, main, spill);
            prev.source = Source::Spill;
            prev.range.start = base;
        }
        next.append(world, main, spill);
        prev.range.end = spill.len() as u32;
        true
    });
    wanted
}

/// Only the static *indices* survive a frame. The current instance data,
/// transforms of moving objects, LOD, material bindings, lighting and all
/// image invalidation still come from the normal draw path.
#[derive(Default)]
struct StaticViews {
    generation: Option<u64>,
    bounds: FxHashMap<usize, Option<(Vec3, Vec3)>>,
    views: FxHashMap<Ref, Visible>,
}

struct Visible {
    eye: Vec3,
    planes: [Vec4; 5],
    runs: Vec<Run>,
    /// The boxes of what `runs` draws, once a change of light asked for
    /// them. None: one of them has no known box.
    surfaces: Option<Option<Vec<damage::Surface>>>,
}

impl StaticViews {
    /// The static instances that a camera sees, by their own bounds. The
    /// main camera's ranges, occlusion and LOD decisions say nothing about
    /// a reflected view. Cull complete static cells.
    fn visible(&mut self, st: &StaticLayout, meshes: &[Mesh], vf: Ref, c: &Camera) -> &mut Visible {
        let view = self.views.entry(vf).or_insert_with(|| Visible {
            eye: Vec3::NAN, planes: c.planes, runs: Vec::new(), surfaces: None,
        });
        if view.eye != c.eye || view.planes != c.planes {
            view.eye = c.eye;
            view.planes = c.planes;
            view.surfaces = None;
            view.runs.clear();
            static_runs(&mut view.runs, st, meshes, c);
        }
        view
    }

    fn refresh(&mut self, st: &StaticLayout, meshes: &[Mesh], cameras: &FxHashMap<Ref, Camera>) {
        // A skinned or editable mesh may move its corners without a static
        // slot write. Compare exactly what mesh_visible reads, including
        // unresolved slots and changes to/from GPU skinning.
        let bounds = |index| meshes.get(index).and_then(Mesh::screen_bounds);
        if self.generation != Some(st.planar_layout) {
            self.generation = Some(st.planar_layout);
            self.views.clear();
            self.bounds.clear();
            for b in &st.batches {
                self.bounds.entry(b.key.0).or_insert_with(|| bounds(b.key.0));
            }
        } else {
            for (&slot, last) in &mut self.bounds {
                let now = bounds(slot);
                if *last != now {
                    self.views.clear();
                    *last = now;
                }
            }
            self.views.retain(|id, _| cameras.contains_key(id));
        }
    }
}

pub(in crate::render) fn participates(raw: &InstanceRaw) -> bool {
    raw.color[3] != 0.0 && raw.extra[1] as u32 & (u32::from(NO_PLANAR) << 10) == 0
}

/// In-place writes keep the batch, its bounds, and its stored radii.
/// Check all other inputs to raw_sphere and mesh_visible here.
pub(in crate::render) fn same_visibility(a: &InstanceRaw, b: &InstanceRaw) -> bool {
    a.r0 == b.r0 && a.r1 == b.r1 && a.r2 == b.r2 && a.size[..3] == b.size[..3]
        && participates(a) == participates(b)
}

/// Per-frame work is shared by every request. Only the small range list for
/// the current camera is materialized, then reused for the next camera.
#[derive(Default)]
pub(super) struct Frame {
    cameras: FxHashMap<Ref, Camera>,
    pub(super) unchanged: bool,
    movers: Vec<Mover>,
    /// The exact tests performed for the per-view image version, indexed
    /// by mover even after sorting. No second round of culling in gather.
    visibility: Vec<usize>,
    spill: Vec<InstanceRaw>,
    runs: Vec<Run>,
    compact: Scratch,
    /// Visible terrain for just this camera, in draw order. Reused for
    /// pipeline selection and encoding within the same frame.
    terrain: Vec<VertexSlabAlloc>,
    uploaded: usize,
    limit: usize,
}

fn add(runs: &mut Vec<Run>, source: Source, pass: Pass, key: Key, index: u32) {
    if let Some(last) = runs.last_mut() {
        if last.source == source && last.pass == pass && last.key == key && last.range.end == index {
            last.range.end += 1;
            return;
        }
    }
    runs.push(Run { source, pass, key, range: index..index + 1, lod: 0 });
}

fn static_runs(runs: &mut Vec<Run>, st: &StaticLayout, meshes: &[Mesh], c: &Camera) {
    for batch in &st.batches {
        if batch.pass == Pass::Decal || !c.sees(batch.lo, batch.hi) { continue; }
        for i in batch.start..batch.start + batch.count {
            let raw = &st.raw[i as usize];
            if !participates(raw) { continue; }
            let (centre, radius) = raw_sphere(raw, st.radii[i as usize]);
            if sphere_visible_rel(&c.planes, c.eye, centre, radius)
                && mesh_visible(&c.planes, c.eye, meshes, batch.key.0, raw) {
                add(runs, Source::Static, batch.pass, batch.key, i);
            }
        }
    }
}

fn pipeline<'a>(
    viewport: &'a super::super::ViewportPipelines, device: &wgpu::Device, pass: Pass, cull_back: bool,
) -> &'a wgpu::RenderPipeline {
    match (pass, cull_back) {
        (Pass::Opaque, true) => viewport.linear_opaque(device),
        (Pass::Opaque, false) => viewport.linear_opaque_two_sided(device),
        (_, true) => viewport.linear_cutout(device),
        (_, false) => viewport.linear_cutout_two_sided(device),
    }
}

impl Frame {
    pub(super) fn size(&self, id: Ref) -> Option<[u32; 2]> {
        self.cameras.get(&id).map(|c| c.size)
    }

    pub(super) fn version(&self, id: Ref) -> u64 {
        self.cameras[&id].version.finish()
    }

    pub(super) fn prepare(renderer: &mut Renderer, requests: &HashMap<Ref, Request>) -> Self {
        let mut frame = Self::default();
        let Some(base) = renderer.vf.base else { return frame };
        let Some(size) = renderer.target.as_ref().map(|t| t.size) else { return frame };
        let delivered = std::mem::take(&mut renderer.vf.planar.delivered);
        if !requests.values().any(|r| r.planar.is_some()) {
            renderer.vf.planar.release();
            return frame;
        }
        let _time = roblox_editor_core::bench::scope("vf_planar_prepare");
        // The main camera and animation clock do not move a stationary
        // reflected view. Its own transform and lens are in Request.
        let mut light = base;
        light.view_proj = [[0.0; 4]; 4];
        light.inv_view_proj = [[0.0; 4]; 4];
        light.reflection_view = [[0.0; 4]; 4];
        light.reflection = [0.0; 4];
        light.cam_pos = [0.0; 4];
        light.env_spec[3] = 0.0;
        // Where the sun's maps lie and how many lamps shine matters to the
        // views that see them (vf_damage.rs).
        light.sun_casc = [[[0.0; 4]; 4]; 4];
        light.sun_sphere = [[0.0; 4]; 4];
        light.sun_rect = [[0.0; 4]; 4];
        light.params[0] = 0.0;
        let mut world = FxHasher::default();
        world.write(bytemuck::bytes_of(&light));
        (renderer.vf.planar.version,
            renderer.vf.globals_gen, renderer.materials.looks_generation,
            renderer.view_light.sky_gen, &renderer.probe.slot_views[renderer.probe.cur]).hash(&mut world);
        for (&id, req) in requests {
            if req.planar.is_none() || renderer.vf.items.contains_key(&id) { continue; }
            if let Some(mut camera) = Camera::new(req, base, world.finish()) {
                camera.ordinal = frame.cameras.len();
                frame.cameras.insert(id, camera);
            }
        }
        // The last pictures already hold everything that did not change.
        renderer.vf.planar.visibility.refresh(&renderer.st, &renderer.meshes, &frame.cameras);
        let damaged = frame.settle(renderer, &base);
        renderer.vf.planar.elements.retain(|id, _| frame.cameras.contains_key(id));
        // Stable allocation buckets avoid texture churn while an aperture
        // moves. Share one main image's pixel budget across *all* visible
        // views, lowering resolution together without dropping any of them.
        let pixels = |[w, h]: [u32; 2]| u64::from(w) * u64::from(h);
        let budget = pixels(size).max(frame.cameras.len() as u64);
        while frame.cameras.values().map(|c| pixels(c.size)).sum::<u64>() > budget {
            for c in frame.cameras.values_mut() {
                c.size = c.size.map(|n| (n / 2).max(1));
            }
        }
        // The last submit already has every requested image. In a still
        // room there is no reason even to visit the moving-object list.
        let source = (world.finish(), renderer.items_generation, renderer.pose_count);
        let unchanged = renderer.vf.planar.previous.replace(source) == Some(source) && !damaged;
        renderer.vf.planar.early |= !unchanged && !delivered;
        if unchanged && frame.cameras.iter().all(|(id, c)| renderer.vf.targets.get(id).is_some_and(|t| {
                t.planar && t.size == c.size && t.drawn.as_ref().is_some_and(|(req, _)| req == &requests[id])
            })) {
            frame.unchanged = true;
            return frame;
        }
        if frame.cameras.is_empty() {
            renderer.vf.planar.release();
            return frame;
        }
        frame.moving_instances(renderer, renderer.cull_scratch.per_frame_lists.first());
        renderer.vf.planar.damage.textures.clear();
        for (&id, c) in &frame.cameras {
            if !c.redraw { continue; }
            if let Some(t) = renderer.vf.targets.get_mut(&id) { t.drawn = None; }
        }
        // Scratch grows with the visible work, at most one scene's worth
        // of extra instance records across all the reflected cameras.
        let max = renderer.caps.limits.max_buffer_size.min(usize::MAX as u64) as usize;
        frame.limit = (frame.spill.len() + renderer.st.raw.len() + frame.movers.len())
            .min(max / size_of::<InstanceRaw>());
        frame
    }

    /// Which views show a change since their last picture. The rest keep
    /// their version, and with it the picture.
    fn settle(&mut self, renderer: &mut Renderer, base: &Globals) -> bool {
        let State { damage, visibility, .. } = &mut renderer.vf.planar;
        let (st, meshes, cameras) = (&renderer.st, &renderer.meshes, &self.cameras);
        // What moves or has no batch yet, by its bounding sphere.
        let mut loose: Option<Vec<damage::Surface>> = None;
        let mut near = Vec::new();
        let damaged = damage.settle(base, cameras.iter().map(|(&id, c)| (id, c.eye, &c.planes)), |id, with| {
            let c = &cameras[&id];
            let loose = loose.get_or_insert_with(|| {
                renderer.per_frame.iter().filter_map(|id| renderer.items.get(id)).flat_map(|item| &item.draws)
                    .filter(|d| shows(d) && d.surface_finish & NO_PLANAR == 0
                        && matches!(pass_of(d), Some(Pass::Opaque | Pass::Cutout)))
                    .map(|d| {
                        let (centre, radius) = seen_sphere(meshes, &renderer.skin, d);
                        damage::Surface::boxed(centre - radius, centre + radius)
                    })
                    .chain(renderer.terrain_chunks.values().chain(renderer.terrain_lod_chunks.values())
                        .chain(renderer.terrain_distant_chunks.values()).map(|t| damage::Surface::boxed(t.lo, t.hi)))
                    .collect()
            });
            near.clear();
            near.extend(loose.iter().filter(|s| s.seen(&c.planes, c.eye)));
            let view = visibility.visible(st, meshes, id, c);
            let still = view.surfaces.get_or_insert_with(|| {
                view.runs.iter().flat_map(|run| run.indices().map(|i| (run.key.0, i)))
                    .map(|(slot, i)| damage::Surface::of(meshes, slot, &st.raw[i])).collect()
            });
            with(still.as_deref().map(|still| [still, &near]));
        });
        for (&id, c) in &mut self.cameras { c.version.write_u64(damage.view(id)); }
        damaged || !damage.textures.is_empty()
    }

    fn moving_instances(&mut self, renderer: &Renderer, list: Option<&PerFrameLists>) {
        self.visibility.clear();
        if renderer.per_frame.is_empty() { return; }
        let words = self.cameras.len().div_ceil(usize::BITS as usize);
        let mut resident = FxHashMap::default();
        if let Some(list) = list {
            // The main instance buffer starts with opaque and cutout
            // draws. Shadow-only draws follow the translucent passes.
            let solids = list.dyn_opaque.iter().chain(&list.dyn_cutout);
            let shadows = list.shadow_opaque.iter().chain(&list.shadow_cutout);
            let shadow_base = list.dyn_opaque.len() + list.dyn_cutout.len() + list.dyn_decal.len()
                + list.surface_decals.len() + list.blended.len() + list.water.len();
            for (index, &(key, ref raw, _)) in solids.enumerate().chain((shadow_base..).zip(shadows)) {
                resident.insert((key, bytemuck::bytes_of(raw)), index as u32);
            }
        }
        for &id in &renderer.per_frame {
            let Some(item) = renderer.items.get(&id) else { continue };
            for draw in &item.draws {
                if !shows(draw) || draw.surface_finish & NO_PLANAR != 0 { continue; }
                let Some(pass @ (Pass::Opaque | Pass::Cutout)) = pass_of(draw) else { continue };
                let (centre, radius) = seen_sphere(&renderer.meshes, &renderer.skin, draw);
                let key = draw_key(draw);
                let raw = to_raw(draw, item.bias);
                let visibility = self.visibility.len();
                self.visibility.resize(visibility + words, 0);
                let mut visible = false;
                for c in self.cameras.values_mut() {
                    if sphere_visible_rel(&c.planes, c.eye, centre, radius)
                        && mesh_visible(&c.planes, c.eye, &renderer.meshes, key.0, &raw) {
                        visible = true;
                        let (word, bit) = c.bit();
                        self.visibility[visibility + word] |= bit;
                        (key, pass).hash(&mut c.version);
                        c.version.write(bytemuck::bytes_of(&raw));
                        if let Some(mesh) = renderer.meshes.get(key.0) { mesh.pose.hash(&mut c.version); }
                        if renderer.vf.planar.damage.textures.contains(&key.1) { c.redraw = true; }
                    }
                }
                if !visible {
                    self.visibility.truncate(visibility);
                    continue;
                }
                let (source, index) = match resident.get(&(key, bytemuck::bytes_of(&raw))) {
                    Some(&index) => (Source::Main, index),
                    None => {
                        self.spill.push(raw);
                        (Source::Spill, (self.spill.len() - 1) as u32)
                    }
                };
                self.movers.push(Mover { key, pass, source, index, visibility });
            }
        }
        self.movers.sort_unstable_by_key(|m| (m.source, m.pass, m.key, m.index));
    }

    fn gather_terrain(&mut self, renderer: &Renderer, vf: Ref) {
        let c = &self.cameras[&vf];
        self.terrain.clear();
        for chunk in renderer.terrain_chunks.values().chain(renderer.terrain_lod_chunks.values())
            .chain(renderer.terrain_distant_chunks.values())
        {
            if c.sees(chunk.lo, chunk.hi) {
                append_terrain(&mut self.terrain, chunk.alloc);
            }
        }
    }

    fn gather(
        &mut self, st: &StaticLayout, meshes: &[Mesh], vf: Ref, cache: Option<&mut StaticViews>,
    ) {
        let c = &self.cameras[&vf];
        let runs = &mut self.runs;
        runs.clear();
        match cache {
            Some(cache) => runs.extend_from_slice(&cache.visible(st, meshes, vf, c).runs),
            None => static_runs(runs, st, meshes, c),
        }
       let (word, bit) = c.bit();
        for m in &self.movers {
            if self.visibility[m.visibility + word] & bit != 0 {
                add(runs, m.source, m.pass, m.key, m.index);
            }
        }
    }

    fn batch(
        &mut self, world: &[InstanceRaw], main: &[InstanceRaw], meshes: &[Mesh],
        state: &mut State, vf: Ref,
    ) {
        let view = self.cameras[&vf].lod;
        for run in &mut self.runs {
            let Some(mesh) = meshes.get(run.key.0) else { continue };
            if mesh.lod_offsets.is_some() {
                let data = match run.source {
                    Source::Static => world,
                    Source::Main => main,
                    Source::Spill => &self.spill,
                };
                run.lod = mesh.scene_lod(view, &data[run.indices()]);
            }
        }
        // Once the encoder references this buffer it cannot be replaced.
        // Unmerged ranges draw directly from their original buffers, and
        // we can grow on the next frame if the next view needed more room.
        let capacity = if self.uploaded == 0 {
            self.limit
        } else {
            self.limit.min(state.spill_size() as usize / size_of::<InstanceRaw>())
        };
        let wanted = join_ranges(&mut self.runs, world, main, &mut self.spill, capacity);
        if capacity < self.limit {
            state.reserve = state.reserve.max(wanted.min(self.limit));
        }
    }

    fn compact(
        &mut self, vf: Ref, state: &mut State, rs: &egui_wgpu::RenderState, maximum: u64,
        meshes: &[Mesh], world: &[InstanceRaw], main: &[InstanceRaw],
    ) {
        let camera = &self.cameras[&vf];
        let scratch = &mut self.compact;
        scratch.sections.clear();
        scratch.length = 0;
        scratch.selections.clear();
        scratch.ready = None;
        for run in &self.runs {
            let Some(mesh) = meshes.get(run.key.0) else {
                scratch.selections.push(Selection { original: 0..0, packed: None });
                continue;
            };
            let parts = match run.source {
                Source::Static => world,
                Source::Main => main,
                Source::Spill => &self.spill,
            };
            let selected = scratch.select(mesh, run, parts, camera);
            scratch.selections.push(selected);
        }
        if scratch.sections.is_empty() {
            state.elements.remove(&vf);
        } else if state.elements.entry(vf).or_default().update(
            rs, &mut scratch.sections, scratch.length, &mut scratch.indices, maximum,
        ) {
            scratch.ready = Some(vf);
        }
    }

    fn upload(&mut self, state: &mut State, rs: &egui_wgpu::RenderState, max_bytes: u64) {
        if self.uploaded == self.spill.len() { return; }
        let stride = size_of::<InstanceRaw>();
        if self.uploaded == 0 {
            let reserve = std::mem::take(&mut state.reserve).min(self.limit);
            let bytes = self.spill.len().max(reserve) * stride;
            if state.spill_size() < bytes as u64 {
                let max = max_bytes.min(usize::MAX as u64) as usize;
                let size = bytes.checked_next_power_of_two().unwrap_or(max).min(max);
                state.release_spill();
                state.spill = Some(Renderer::make_buf(&rs.device, "planar instances", size));
            }
        }
        let offset = (self.uploaded * stride) as u64;
        let data = bytemuck::cast_slice(&self.spill[self.uploaded..]);
        rs.queue.write_buffer(state.spill.as_ref().unwrap(), offset, data);
        self.uploaded = self.spill.len();
    }

    pub(super) fn draw(
        &mut self, renderer: &mut Renderer, rs: &egui_wgpu::RenderState,
        encoder: &mut wgpu::CommandEncoder, vf: Ref, req: &Request, glass: &wgpu::BindGroup,
    ) -> bool {
        let _time = roblox_editor_core::bench::scope("vf_planar_draw");
        self.gather(&renderer.st, &renderer.meshes, vf, Some(&mut renderer.vf.planar.visibility));
        self.gather_terrain(renderer, vf);
        let device = &rs.device;
        let asked = crate::ahead::asked();
        renderer.ensure_pipelines(rs, renderer.probe_samples);
        let viewport = renderer.pipelines(renderer.probe_samples);
        for run in &self.runs {
            pipeline(viewport, device, run.pass, renderer.culls_back(run.key.0));
        }
        if !self.terrain.is_empty() { viewport.linear_terrain(device); }
        let now = crate::ahead::asked();
        if now != asked { renderer.vf.compiling = now; }
        if !renderer.vf.compiling.ready() {
            crate::ahead::leave_out();
            return false;
        }
        let gathered = self.runs.len();
        self.batch(&renderer.st.raw, &renderer.cull_scratch.raw, &renderer.meshes, &mut renderer.vf.planar, vf);
        roblox_editor_core::bench::add("vf_planar_ranges", 0.0, gathered as u64);
        roblox_editor_core::bench::add("vf_planar_batches", 0.0, self.runs.len() as u64);
        self.compact(vf, &mut renderer.vf.planar, rs, renderer.caps.limits.max_buffer_size,
            &renderer.meshes, &renderer.st.raw, &renderer.cull_scratch.raw);
        self.upload(&mut renderer.vf.planar, rs, renderer.caps.limits.max_buffer_size);
        renderer.restore_planar_lights(&rs.queue);
        renderer.vf_bindings(device, vf);
        let c = &self.cameras[&vf];
        rs.queue.write_buffer(&renderer.vf.targets[&vf].buffers.globals, 0, bytemuck::bytes_of(&c.globals));
        let viewport = renderer.pipelines(renderer.probe_samples);
        let mut triangles = 0;
        renderer.encode_vf(encoder, vf, req, glass, |pass, _| {
            triangles = self.encode_scene(renderer, &renderer.vf.planar, viewport, device, pass).1;
        });
        renderer.stats.reflection_triangles += triangles;
        true
    }

    fn encode_scene(
        &self, renderer: &Renderer, state: &State,
        viewport: &ViewportPipelines, device: &wgpu::Device,
        pass: &mut wgpu::RenderPass<'_>,
    ) -> (usize, u64) {
        let mut draws = 0;
        let mut triangles = 0;
        let bound = Bound::new(UNBOUND);
        let mut last_source = None;
        let mut last_tex = None;
        let mut last_pipe = None;
        let packed = self.compact.ready.and_then(|id| state.elements.get(&id)?.buffer.as_ref());
        let mut packed_bound = false;
        for (run, selection) in self.runs.iter().zip(&self.compact.selections) {
            if selection.original.is_empty() { continue; }
            let Some(mesh) = renderer.meshes.get(run.key.0) else { continue };
            if mesh.vbuf.size() == 0 { continue; }
            if last_source != Some(run.source) {
                let buffer = match run.source {
                    Source::Static => &renderer.static_buf,
                    Source::Main => &renderer.instance_buf,
                    Source::Spill => state.spill.as_ref().unwrap(),
                };
                pass.set_vertex_buffer(1, buffer.slice(..));
                last_source = Some(run.source);
            }
            let key = (run.pass, renderer.culls_back(run.key.0));
            if last_pipe != Some(key) {
                pass.set_pipeline(pipeline(viewport, device, key.0, key.1));
                last_pipe = Some(key);
            }
            if last_tex != Some(run.key.1) {
                let tex = renderer.textures.get(run.key.1).unwrap_or(&renderer.textures[0]);
                pass.set_bind_group(1, tex, &[]);
                last_tex = Some(run.key.1);
            }
            let drawn = if let Some((indices, range)) = packed.zip(selection.packed.as_ref()) {
                let mut binding = bound.get();
                if binding[0] != mesh.bind_key {
                    pass.set_vertex_buffer(0, mesh.vbuf.slice(..));
                    binding[0] = mesh.bind_key;
                }
                if !packed_bound {
                    pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint32);
                    binding[1] = UNBOUND[1];
                    packed_bound = true;
                }
                bound.set(binding);
                pass.draw_indexed(range.clone(), 0, run.range.clone());
                (range.len() / 3) as u64 * run.range.len() as u64
            } else {
                // A failed scratch allocation draws the enclosing native
                // range. The same exact clip then runs in the hardware.
                mesh.draw_bound_range(pass, run.range.clone(), selection.original.clone(), &bound);
                if mesh.ibuf.is_some() { packed_bound = false; }
                (selection.original.len() / 3) as u64 * run.range.len() as u64
            };
            if drawn != 0 {
                draws += 1;
                triangles += drawn;
            }
        }
        if !self.terrain.is_empty() {
            pass.set_pipeline(viewport.linear_terrain(device));
            pass.set_bind_group(1, &renderer.terrain_bg, &[]);
            let mut bound_slab = None;
            for alloc in &self.terrain {
                if bound_slab != Some(alloc.slab_id) {
                    let Some(buf) = renderer.terrain_solid_pool.buffer(alloc.slab_id) else { continue };
                    pass.set_vertex_buffer(0, buf.slice(..));
                    bound_slab = Some(alloc.slab_id);
                }
                pass.draw(alloc.start_vert..alloc.start_vert + alloc.count_verts, 0..1);
                draws += 1;
                triangles += u64::from(alloc.count_verts / 3);
            }
        }
        (draws, triangles)
    }
}

/// Adjacent triangle lists in a shared buffer can be drawn together.
/// Never span an invisible chunk, reorder ties or cross a slab boundary.
fn append_terrain(runs: &mut Vec<VertexSlabAlloc>, next: VertexSlabAlloc) {
    if let Some(last) = runs.last_mut() {
        if last.slab_id == next.slab_id
            && last.start_vert + last.count_verts == next.start_vert
            && last.count_verts.is_multiple_of(3)
        {
            last.count_verts += next.count_verts;
            return;
        }
    }
    runs.push(next);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflected_terrain_merges_only_consecutive_visible_triangles() {
        let chunk = |slab_id, start_vert, count_verts| VertexSlabAlloc { slab_id, start_vert, count_verts };
        let mut runs = Vec::new();
        for (slab, start) in [(1, 0), (1, 3), (1, 9), (2, 12), (2, 6), (2, 9)] {
            append_terrain(&mut runs, chunk(slab, start, 3));
        }
        assert_eq!(runs, [chunk(1, 0, 6), chunk(1, 9, 3), chunk(2, 12, 3), chunk(2, 6, 6)]);
        runs.clear();
        append_terrain(&mut runs, chunk(1, 0, 4));
        append_terrain(&mut runs, chunk(1, 4, 3));
        assert_eq!(runs.len(), 2);
    }

    fn tagged(id: f32) -> InstanceRaw {
        InstanceRaw { color: [id, 0.0, 0.0, 1.0], ..super::super::super::HIDDEN }
    }

    fn run(source: Source, range: Range<u32>) -> Run {
        Run { source, range, pass: Pass::Opaque, key: (1, 2), lod: 0 }
    }

    fn test_camera(ordinal: usize) -> Camera {
        Camera {
            size: [1; 2], eye: Vec3::ZERO, planes: [Vec4::X; 5],
            globals: bytemuck::Zeroable::zeroed(), lod: MeshLodView::new(Vec3::ZERO, 1.0),
            ordinal, redraw: false, version: FxHasher::default(),
        }
    }

    #[test]
    fn planar_runs_use_current_colours_and_follow_layout_camera_and_mesh_changes() {
        let id = Ref::none();
        let mut frame = Frame::default();
        frame.cameras.insert(id, test_camera(0));
        let mut st = StaticLayout::default();
        st.raw.push(tagged(1.0));
        st.radii.push(1.0);
        st.batches.push(super::super::super::Batch {
            pass: Pass::Opaque, key: (0, 0), lo: -Vec3::ONE, hi: Vec3::ONE,
            start: 0, count: 1, cell: 0,
        });
        let mut cache = StaticViews::default();
        cache.refresh(&st, &[], &frame.cameras);
        frame.gather(&st, &[], id, Some(&mut cache));
        frame.runs[0].range = 0..0;
        assert!(same_visibility(&st.raw[0], &tagged(2.0)));
        st.raw[0] = tagged(2.0);
        frame.gather(&st, &[], id, Some(&mut cache));
        let mut spill = Vec::new();
        frame.runs[0].append(&st.raw, &[], &mut spill);
        assert_eq!(spill[0].color[0], 2.0);
        frame.cameras.get_mut(&id).unwrap().eye = Vec3::X * 3.0;
        frame.gather(&st, &[], id, Some(&mut cache));
        assert!(frame.runs.is_empty());
        frame.cameras.get_mut(&id).unwrap().planes = [-Vec4::X; 5];
        frame.gather(&st, &[], id, Some(&mut cache));
        assert_eq!(frame.runs.len(), 1);
        // A formerly bounded slot is no longer resident.
        cache.bounds.insert(0, Some((-Vec3::ONE, Vec3::ONE)));
        cache.refresh(&st, &[], &frame.cameras);
        assert!(cache.views.is_empty());
        frame.gather(&st, &[], id, Some(&mut cache));
        st.raw[0].extra[1] = (u32::from(NO_PLANAR) << 10) as f32;
        assert!(!same_visibility(&st.raw[0], &tagged(2.0)));
        st.planar_layout += 1;
        cache.refresh(&st, &[], &frame.cameras);
        frame.gather(&st, &[], id, Some(&mut cache));
        assert!(frame.runs.is_empty());
        frame.cameras.clear();
        cache.refresh(&st, &[], &frame.cameras);
        assert!(cache.views.is_empty());
    }

    #[test]
    fn planar_mover_masks_follow_sorted_movers_across_words() {
        let id = Ref::none();
        let mut frame = Frame::default();
        let st = StaticLayout::default();
        let first = test_camera(1);
        let last = test_camera(usize::BITS as usize * 2 + 1);
        let (word, bit) = last.bit();
        let stride = word + 1;
        frame.visibility.resize(2 * stride, 0);
        frame.visibility[word] = bit;
        frame.visibility[stride + first.bit().0] = first.bit().1;
        let mover = |index, visibility| Mover {
            index, visibility, pass: Pass::Opaque, key: (0, 0), source: Source::Main,
        };
        frame.movers = vec![mover(1, stride), mover(2, 0)];
        frame.cameras.insert(id, first);
        frame.gather(&st, &[], id, None);
        assert_eq!(frame.runs[0].range, 1..2);
        frame.cameras.insert(id, last);
        frame.gather(&st, &[], id, None);
        assert_eq!(frame.runs[0].range, 2..3);
    }

    #[test]
    fn planar_batches_keep_visible_order_and_each_views_records() {
        let world = [tagged(1.0), tagged(0.0), tagged(2.0), tagged(3.0)];
        let main = [tagged(4.0)];
        let mut spill = vec![tagged(5.0)];
        let mut runs = vec![
            run(Source::Static, 0..1), run(Source::Static, 2..4),
            run(Source::Main, 0..1), run(Source::Spill, 0..1),
        ];
        assert_eq!(join_ranges(&mut runs, &world, &main, &mut spill, 6), 0);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].source == Source::Spill);
        assert_eq!(runs[0].range, 1..6);
        let first = spill.clone();

        // The first view already references the buffer. A second one
        // with no space left must use both original ranges unchanged.
        let mut second = vec![run(Source::Spill, 0..1), run(Source::Static, 0..1)];
        assert_eq!(join_ranges(&mut second, &world, &main, &mut spill, 6), 8);
        assert_eq!(second.len(), 2);
        assert!(second[0].source == Source::Spill && second[1].source == Source::Static);
        assert_eq!(join_ranges(&mut second, &world, &main, &mut spill, 8), 0);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].range, 6..8);
        assert_eq!(bytemuck::cast_slice::<_, u8>(&spill[..6]), bytemuck::cast_slice::<_, u8>(&first));
        let order: Vec<_> = spill.iter().map(|i| i.color[0] as u32).collect();
        assert_eq!(order, [5, 1, 2, 3, 4, 5, 5, 1]);
    }

    #[test]
    fn planar_batches_never_cross_a_material_pass_or_level_of_detail() {
        let mut runs = vec![
            run(Source::Static, 0..1),
            Run { lod: 1, ..run(Source::Static, 0..1) },
            Run { lod: 1, key: (1, 3), ..run(Source::Static, 0..1) },
            Run { lod: 1, key: (2, 3), ..run(Source::Static, 0..1) },
            Run { lod: 1, key: (2, 3), pass: Pass::Cutout, ..run(Source::Static, 0..1) },
            run(Source::Static, 0..1),
        ];
        let mut spill = Vec::new();
        assert_eq!(join_ranges(&mut runs, &[tagged(1.0)], &[], &mut spill, 10), 0);
        assert!(spill.is_empty());
        assert_eq!(runs.len(), 6);
    }
}
