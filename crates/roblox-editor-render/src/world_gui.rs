//! SurfaceGuis and BillboardGuis in the world (round 23): their egui
//! triangles drawn onto the finished view, each pixel tested against the
//! scene's depth, so parts in front hide them as in Studio (AlwaysOnTop
//! false). AlwaysOnTop ones and ScreenGuis are still painted over the view
//! by egui.
//!
//! The scene's depth is 4× multisampled and reverse-Z (1 near, 0 far); the
//! fragment shader reads sample 0 and drops what lies behind it. Colours are
//! egui's: premultiplied, gamma-space, on an Rgba8Unorm target (egui's
//! "gamma framebuffer" path), so they come out as egui would paint them.

use crate::own_thread::OwnThread;
use egui_wgpu::wgpu;
use glam::Vec3;

/// One world-GUI vertex (`BillboardGui` or curved `SurfaceGui`): NDC position,
/// reverse-Z depth, egui's UV and colour, plus world position, distance, outward
/// surface normal, and `[sqrt(LightInfluence), Brightness]` so the GPU runs
/// the full lit-and-fogged world GUI lighting pipeline.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct GuiVertex {
    pub ndc: [f32; 2],
    pub depth: f32,
    pub uv: [f32; 2],
    pub color: [u8; 4],
    /// World position (for 3D LightGrid, LocalGrid, and EVSM shadow cascades).
    pub world: [f32; 3],
    /// Studs from the camera (fog and shadow cascade handoff).
    pub dist: f32,
    /// Outward unit face normal (for Lamp0/Lamp1 N·L and 6-stud LightGrid offset).
    pub normal: [f32; 3],
    /// `[sqrt(LightInfluence), Brightness]`.
    pub look: [f32; 2],
}

/// Frame-wide lighting terms consumed by the world GUI pass (read from `Renderer`'s `Globals`).
#[derive(Clone, Copy, Debug, Default)]
pub struct GuiLighting {
    /// Camera world position (`Globals::cam_pos`).
    pub cam_pos: [f32; 3],
    /// Studio `CB0[13]` (`AmbientColor`): `Ambient² + s · mean(indoor_irr)`.
    pub ambient: [f32; 3],
    /// Studio `CB0[14]` (`SkyAmbient`): `max(OutdoorAmbient² − Ambient², 0) + ½s(c0² + c1²)·mean(sky_irr) − s·mean(indoor_irr)`.
    pub sky_ambient: [f32; 3],
    /// Studio `CB0[15]` (`Lamp0Color`): `sun_color · sun_dir.w`.
    pub lamp0: [f32; 3],
    /// Studio `CB0[17]` (`Lamp1Color`): back-side fill light.
    pub lamp1: [f32; 3],
    /// Studio `−CB0[16]` (`−Lamp0Dir`): unit direction toward active sun/moon.
    pub sun_dir: [f32; 3],
}

/// How an effect is lit, per vertex / particle: x Brightness × (1 − w),
/// y w = √LightInfluence (0: unlit, Brightness alone), z the mode (0 unlit,
/// 1 lit, 2 lit with the sun's shadow per pixel: Beams and Trails), w 1 − LightEmission
/// (alpha scale: additive toward 1 under premultiplied blending). The GPU
/// lights it from the light grid, the local lights and the sun
/// (`fx_light`, the same terms as effects::SceneLight::at).
pub type FxLook = [f32; 4];

/// A beam / trail / constraint strip vertex in world space (Studio's
/// TrailVSLightUnified takes world positions and lights at the pixel's
/// light-grid coordinate): the GPU projects and lights it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FxVertex {
    /// World position before the strip's ZOffset.
    pub pos: [f32; 3],
    /// Studs the row moves toward the camera (Beam.ZOffset, TrailVS).
    pub zoff: f32,
    /// Where the light is read: the row's centre (before ZOffset).
    pub at: [f32; 3],
    pub color: [u8; 4],
    pub uv: [f32; 2],
    pub look: FxLook,
    /// ROBLOX_EDITOR_FX_LIGHT_CHECK: the CPU's light (SceneLight), compared.
    pub check: [f32; 3],
    /// The glass in front (first, count in FxFrame::glass_idx).
    pub glass: [u32; 2],
    /// FaceCamera beams: the row's tangent and ± half width; the GPU puts
    /// the vertex at `pos` + normalize(tangent × (camera − pos)) × w
    /// (0: `pos` is the vertex).
    pub face: [f32; 4],
    /// Taken off the texture's v (Beam.TextureSpeed).
    pub scroll: f32,
}

/// One particle (Studio's ParticleCustomVS: the CPU writes the particle,
/// the vertex shader makes its quad): the four corners are centre ± e1 ±
/// e2 (size, squash, rotation and orientation already in e1 / e2).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FxParticle {
    pub centre: [f32; 3],
    /// ParticleEmitter.ZOffset: moves the depth only (ParticleCustomVS).
    pub zoffset: f32,
    pub e1: [f32; 3],
    /// Soft particles (ParticleCustomFS_Soft): 1 / the fade distance (the
    /// half size), 0 = hard.
    pub soft: f32,
    pub e2: [f32; 3],
    /// FlipbookBlendFrames: how far toward the next frame (ParticleCustomFS
    /// mixes the two frames' texels).
    pub blend: f32,
    /// The flipbook frame's and the next frame's top-left UV, and the cell
    /// size (0 when untextured: both UVs egui's white texel).
    pub uv0: [f32; 2],
    pub uv1: [f32; 2],
    pub cell: [f32; 2],
    pub color: [u8; 4],
    pub look: FxLook,
    pub check: [f32; 3],
    /// The glass in front (first, count in FxFrame::glass_idx).
    pub glass: [u32; 2],
}

/// What a particle with a Detail or Warp texture or Alpha Erosion has more.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FxLayer {
    /// From a place on the quad to one in the Detail's and in the Warp's
    /// texture: two rows each, and both offsets.
    pub detail: [f32; 4],
    pub warp: [f32; 4],
    pub offset: [f32; 4],
    /// How far the warp moves the image and the detail, the erosion, and 1
    /// with a detail.
    pub amount: [f32; 4],
}

/// A see-through part effects behind it are dimmed by (effects::Glass):
/// its rotation's columns with the half size in w, and its position with
/// the opacity in w.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
pub struct FxGlass {
    pub x: [f32; 4],
    pub y: [f32; 4],
    pub z: [f32; 4],
    pub pos: [f32; 4],
}

/// Which pipeline draws an `FxDraw` (strips, standard ParticleEmitter,
/// legacy Sparkles, additive curve particles such as ForceField & Fire sparks,
/// premultiplied curve particles such as Fire flames & ForceField glow, or
/// lit modulated curve particles such as Smoke).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FxKind {
    Strip,
    Particles,
    Sparkles,
    CurveAdd,
    CurveCrazy,
    CurveModulate,
    /// A ParticleEmitter with extra textures: its first in `FxFrame::layers`,
    /// and its Detail and Warp texture (none: still loading, or off).
    Layered(u32, [Option<egui::TextureId>; 2]),
}

/// One draw of effects, far to near: a texture and a range of `FxFrame`'s
/// strip indices or particles.
#[derive(Clone, Copy, Debug)]
pub struct FxDraw {
    pub depth: f32,
    pub texture: egui::TextureId,
    pub wrap: bool,
    pub kind: FxKind,
    pub start: u32,
    pub end: u32,
}

/// The frame's particles, beams and trails (effects.rs), and what the GPU
/// needs to project and light them.
#[derive(Default)]
pub struct FxFrame {
    /// Reverse-Z view-projection the effects were laid out for.
    pub vp: [[f32; 4]; 4],
    /// Camera position; w 1 = ROBLOX_EDITOR_FX_LIGHT_CHECK.
    pub cam: [f32; 4],
    /// The camera's right (FaceCamera's fallback side).
    pub right: [f32; 4],
    /// Camera +Z axis (-view.forward, Studio's CB0[10]) for particle ZOffset.
    pub cam_back: [f32; 4],
    /// effects::SceneLight: ambient, outdoor, sun, env (linear RGB).
    pub light: [[f32; 4]; 4],
    /// Depth of the next emitter or strip in camera space.
    pub sort_depth: f32,
    pub draws: Vec<FxDraw>,
    pub strips: Vec<FxVertex>,
    /// The boxes around the submitted Beams and Trails that read the local
    /// radiance volume, even in Realistic, and the sun's shadow maps.
    pub lit_strips: Vec<(Vec3, Vec3)>,
    pub indices: Vec<u32>,
    pub particles: Vec<FxParticle>,
    /// Of the particles of `FxKind::Layered` draws, in their order.
    pub layers: Vec<FxLayer>,
    /// Source effect `Ref` for each entry in `particles` (1:1 when populated by `Effects::frame`).
    pub particle_sources: Vec<rbx_dom_weak::types::Ref>,
    /// Source effect `Ref` and `(start_index, end_index)` into `indices` for each drawn strip.
    pub strip_sources: Vec<(rbx_dom_weak::types::Ref, u32, u32)>,
    /// The see-through parts in view, and per effect the ones in front of
    /// it (FxVertex / FxParticle::glass).
    pub glass: Vec<FxGlass>,
    pub glass_idx: Vec<u32>,
}

impl FxFrame {
    pub fn clear(&mut self) {
        self.glass.clear();
        self.glass_idx.clear();
        self.sort_depth = 0.0;
        self.draws.clear();
        self.strips.clear();
        self.lit_strips.clear();
        self.indices.clear();
        self.particles.clear();
        self.layers.clear();
        self.particle_sources.clear();
        self.strip_sources.clear();
    }

    /// Appends a strip's triangles, joining the last draw when it has the
    /// same texture.
    pub fn push_strip(&mut self, texture: egui::TextureId, wrap: bool, vertices: &[FxVertex], indices: &[u32]) {
        // Look is constant over a strip, including cached geometry.
        if vertices.first().is_some_and(|v| v.look[2] > 1.5) {
            self.lit_strips.push(vertices.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), v| {
                let (at, side) = (Vec3::from(v.pos), Vec3::splat(v.face[3].abs()));
                (lo.min(at - side), hi.max(at + side))
            }));
        }
        let base = self.strips.len() as u32;
        self.strips.extend_from_slice(vertices);
        let start = self.indices.len() as u32;
        self.indices.extend(indices.iter().map(|i| base + i));
        self.join(FxDraw { depth: self.sort_depth, texture, wrap, kind: FxKind::Strip, start, end: self.indices.len() as u32 });
    }

    /// Appends particles (one draw, joined like `push_strip`).
    pub fn push_particles(&mut self, texture: egui::TextureId, particles: &[FxParticle]) {
        let start = self.particles.len() as u32;
        self.particles.extend_from_slice(particles);
        self.join(FxDraw { depth: self.sort_depth, texture, wrap: false, kind: FxKind::Particles, start, end: self.particles.len() as u32 });
    }

    /// Appends particles with their extra textures, `layers` one for each.
    pub fn push_layered(&mut self, texture: egui::TextureId, maps: [Option<egui::TextureId>; 2], particles: &[FxParticle], layers: &[FxLayer]) {
        let start = self.particles.len() as u32;
        let kind = FxKind::Layered(self.layers.len() as u32, maps);
        self.particles.extend_from_slice(particles);
        self.layers.extend_from_slice(layers);
        self.join(FxDraw { depth: self.sort_depth, texture, wrap: false, kind, start, end: self.particles.len() as u32 });
    }

    /// Appends legacy Sparkles particles (ParticleCurveCrazySparklesFS).
    pub fn push_sparkles(&mut self, texture: egui::TextureId, particles: &[FxParticle]) {
        let start = self.particles.len() as u32;
        self.particles.extend_from_slice(particles);
        self.join(FxDraw { depth: self.sort_depth, texture, wrap: false, kind: FxKind::Sparkles, start, end: self.particles.len() as u32 });
    }

    /// Appends legacy additive curve particles (ParticleCurveAddFS:
    /// (tex.rgb + colorCurve.rgb) * ModulateColor.rgb, BlendMode 1 or 5).
    pub fn push_curve_add(&mut self, texture: egui::TextureId, particles: &[FxParticle]) {
        let start = self.particles.len() as u32;
        self.particles.extend_from_slice(particles);
        self.join(FxDraw { depth: self.sort_depth, texture, wrap: false, kind: FxKind::CurveAdd, start, end: self.particles.len() as u32 });
    }

    /// Appends legacy premultiplied curve particles (ParticleCurveCrazyFS:
    /// tex.rgb * ModulateColor.rgb, BlendMode 4; Fire flames & ForceField glow).
    pub fn push_curve_crazy(&mut self, texture: egui::TextureId, particles: &[FxParticle]) {
        let start = self.particles.len() as u32;
        self.particles.extend_from_slice(particles);
        self.join(FxDraw { depth: self.sort_depth, texture, wrap: false, kind: FxKind::CurveCrazy, start, end: self.particles.len() as u32 });
    }

    /// Appends legacy lit modulated curve particles (ParticleCurveModulateFS:
    /// straight RGBA tex * colorCurve * ModulateColor, lit by scene light; Smoke).
    pub fn push_curve_modulate(&mut self, texture: egui::TextureId, particles: &[FxParticle]) {
        let start = self.particles.len() as u32;
        self.particles.extend_from_slice(particles);
        self.join(FxDraw { depth: self.sort_depth, texture, wrap: false, kind: FxKind::CurveModulate, start, end: self.particles.len() as u32 });
    }

    /// Both lists are already far to near. Keep each effect intact, merging
    /// compatible draws only when no intervening instance separates them.
    fn interleaved(&self, parts: &[f32], base: u32) -> Vec<(u32, FxDraw)> {
        let mut sorted: Vec<_> = self.draws.iter().map(|&draw| {
            let at = parts.partition_point(|d| d.total_cmp(&draw.depth).is_ge());
            (base + at as u32, draw)
        }).collect();
        sorted.dedup_by(|(at, d), (prev, l)| {
            if at == prev && l.texture == d.texture && l.wrap == d.wrap && l.kind == d.kind && l.end == d.start {
                l.end = d.end;
                true
            } else {
                false
            }
        });
        sorted
    }

    fn join(&mut self, d: FxDraw) {
        if d.start == d.end {
            return;
        }
        if let Some(l) = self.draws.last_mut() {
            if l.depth == d.depth && l.texture == d.texture && l.wrap == d.wrap && l.kind == d.kind && l.end == d.start {
                l.end = d.end;
                return;
            }
        }
        self.draws.push(d);
    }
}

/// Triangles drawn with one egui texture, in drawing order.
#[derive(Default, Clone)]
pub struct GuiBatch {
    pub texture: Option<egui::TextureId>,
    /// Sampled repeating (beam and trail textures tile), else clamped.
    pub wrap: bool,
    pub vertices: Vec<GuiVertex>,
    pub indices: Vec<u32>,
    /// A SurfaceGui's kept canvas meshes instead (`vertices` and `indices`
    /// empty): the GPU puts them where `SurfaceRun::place` says.
    pub surface: Option<SurfaceRun>,
}

impl GuiBatch {
    /// Whether it draws no triangle.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.surface.as_ref().is_none_or(|s| s.meshes.iter().all(|m| m.indices.is_empty()))
    }
}

/// One SurfaceGui's items with one texture, in drawing order: their egui
/// meshes in canvas units, as the GUI walk keeps them. The GPU projects
/// each vertex (`vs_surface`), as it does a part's: a kept mesh is uploaded
/// once and drawn from then on with the frame's `SurfacePlace`, with no
/// work per vertex on the CPU. Where the CPU split triangles until
/// screen-space interpolation came within `GUI_SURFACE_AFFINE_ERR_PX` of
/// perspective-correct, the GPU interpolates perspective-correctly; where
/// it cut them at the near plane, the GPU clips them at the same plane
/// (reverse-Z clip z ≤ w is view depth ≥ `NEAR`).
#[derive(Clone)]
pub struct SurfaceRun {
    /// The SurfaceGui: one placement per GUI per frame.
    pub root: rbx_dom_weak::types::Ref,
    pub place: SurfacePlace,
    pub meshes: Vec<std::sync::Arc<egui::epaint::Mesh>>,
}

/// Where a SurfaceGui's canvas is this frame: canvas (x, y) to reverse-Z
/// clip space, `x · clip[0] + y · clip[1] + clip[2]`, and to its world point
/// less the camera's, `x · rel[0].xyz + y · rel[1].xyz + rel[2].xyz`.
/// `rel[0].w` holds `sqrt(LightInfluence)` (`CB1[5].z`) and `rel[1].w` holds
/// `Brightness` (`CB1[5].w`); the outward face normal is derived on the GPU as
/// `normalize(cross(normalize(rel[1].xyz), normalize(rel[0].xyz)))`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SurfacePlace {
    pub clip: [[f32; 4]; 3],
    pub rel: [[f32; 4]; 3],
}

/// A kept SurfaceGui vertex: canvas position, egui's UV and colour, and
/// the slot of its GUI's `SurfacePlace` in the frame's list.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
struct SurfaceVertex {
    pos: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
    slot: u32,
}

/// Appends one of a SurfaceGui's kept meshes, starting a new batch when the
/// texture or the GUI changes (so later items stay over earlier ones).
pub fn push_surface(batches: &mut Vec<GuiBatch>, root: rbx_dom_weak::types::Ref, place: SurfacePlace, mesh: std::sync::Arc<egui::epaint::Mesh>) {
    let texture = mesh.texture_id;
    if let Some(run) = batches.last_mut().filter(|b| b.texture == Some(texture) && !b.wrap).and_then(|b| b.surface.as_mut()) {
        if run.root == root {
            run.meshes.push(mesh);
            return;
        }
    }
    batches.push(GuiBatch { texture: Some(texture), surface: Some(SurfaceRun { root, place, meshes: vec![mesh] }), ..Default::default() });
}

/// The SurfaceGui meshes kept on the GPU (`SurfaceRun`): their vertices in
/// one buffer, each mesh uploaded the first frame its GUI draws it and
/// drawn from there while it is kept. A full buffer starts over with the
/// frame's meshes alone, in one twice their size.
#[derive(Default)]
struct SurfaceStore {
    buf: Option<wgpu::Buffer>,
    /// Vertices `buf` holds, and how many are taken.
    cap: usize,
    used: usize,
    /// (mesh, slot) → the mesh (kept: its address is the key) and its first
    /// vertex in `buf`.
    entries: rustc_hash::FxHashMap<(usize, u32), (std::sync::Arc<egui::epaint::Mesh>, u32)>,
    /// Each SurfaceGui's slot (`SurfaceVertex::slot`), until the next start over.
    slots: rustc_hash::FxHashMap<rbx_dom_weak::types::Ref, u32>,
    /// This frame's placements, by slot.
    places: Vec<SurfacePlace>,
    /// Vertices of `buf` from `write_at` on (to `used`) not written yet:
    /// written before the frame's draws (`flushed`), or by a later frame's
    /// if this one draws nothing.
    pending: Vec<SurfaceVertex>,
    write_at: usize,
    /// Without storage buffers each draw binds one page of placements.
    /// Retain global slots in the mesh cache and recycle inactive ones
    /// before creating more pages as SurfaceGuis enter and leave the view.
    paged: bool,
    free_slots: Vec<u32>,
}

impl SurfaceStore {
    /// Makes room for and stages the frame's new meshes, and lays out its
    /// placements. `alloc(buf, vertices)` puts a buffer holding at least
    /// that many in `buf` and returns how many it holds (0: none). False:
    /// nothing to draw.
    fn prepare(&mut self, batches: &[GuiBatch], mut alloc: impl FnMut(&mut Option<wgpu::Buffer>, usize) -> usize) -> bool {
        let runs = || batches.iter().filter_map(|b| b.surface.as_ref());
        if runs().next().is_none() {
            return false;
        }
        // (slots of GUIs long gone pile up: start over past a bound)
        let roots = runs().map(|r| r.root).collect::<rustc_hash::FxHashSet<_>>();
        let allocated = self.slots.len() + self.free_slots.len();
        if allocated > roots.len() * 4 + 256 {
            self.start_over();
        } else if self.paged && self.slots.len() + roots.len() > UNIFORM_MAX_PLACES
            && roots.iter().any(|r| !self.slots.contains_key(r))
        {
            // Never renumber a still-visible GUI. Its cached vertices
            // remain valid even when another GUI takes an adjacent slot.
            self.slots.retain(|root, slot| {
                let keep = roots.contains(root);
                if !keep { self.free_slots.push(*slot); }
                keep
            });
        }
        let mut fresh = Vec::new();
        for attempt in 0..2 {
            let (mut new, mut all) = (0usize, 0usize);
            fresh.clear();
            for run in runs() {
                let next = self.slots.len() as u32;
                let slot = *self.slots.entry(run.root).or_insert_with(|| self.free_slots.pop().unwrap_or(next));
                for m in &run.meshes {
                    all += m.vertices.len();
                    let key = (std::sync::Arc::as_ptr(m) as usize, slot);
                    if let std::collections::hash_map::Entry::Vacant(e) = self.entries.entry(key) {
                        e.insert((m.clone(), (self.used + new) as u32));
                        new += m.vertices.len();
                        fresh.push(key);
                    }
                }
            }
            if self.used + new <= self.cap {
                if self.pending.is_empty() {
                    self.write_at = self.used;
                }
                self.used += new;
                break;
            }
            // Full: only the frame's meshes, from the start.
            self.start_over();
            if attempt == 1 {
                return false;
            }
            self.cap = alloc(&mut self.buf, (all * 2).next_power_of_two().max(1 << 16));
        }
        for key in &fresh {
            let (m, _) = &self.entries[key];
            let slot = if self.paged { key.1 % UNIFORM_MAX_PLACES as u32 } else { key.1 };
            self.pending.extend(m.vertices.iter().map(|v| SurfaceVertex {
                pos: [v.pos.x, v.pos.y],
                uv: [v.uv.x, v.uv.y],
                color: v.color.to_array(),
                slot,
            }));
        }
        self.places.clear();
        self.places.resize(self.slots.len() + self.free_slots.len(), SurfacePlace::default());
        for run in runs() {
            self.places[self.slots[&run.root] as usize] = run.place;
        }
        true
    }

    /// The staged vertices are in `buf`.
    fn flushed(&mut self) {
        self.pending.clear();
    }

    fn start_over(&mut self) {
        self.entries.clear();
        self.slots.clear();
        self.free_slots.clear();
        self.pending.clear();
        (self.used, self.write_at) = (0, 0);
    }

    /// Even a partially used last page must fit the whole uniform binding.
    fn placement_bytes(&self) -> usize {
        let bytes = std::mem::size_of_val(self.places.as_slice());
        if self.paged { bytes.next_multiple_of(PLACE_PAGE_BYTES) } else { bytes }
    }

    /// Append a run's triangles and return the binding offset of its page.
    fn indices(&self, run: &SurfaceRun, out: &mut Vec<u32>) -> u32 {
        let Some(&slot) = self.slots.get(&run.root) else { return 0 };
        for m in &run.meshes {
            if let Some((_, base)) = self.entries.get(&(std::sync::Arc::as_ptr(m) as usize, slot)) {
                out.extend(m.indices.iter().map(|i| base + i));
            }
        }
        if self.paged { slot / UNIFORM_MAX_PLACES as u32 * PLACE_PAGE_BYTES as u32 } else { 0 }
    }
}

/// Appends a mesh's triangles, starting a new batch when the texture changes
/// (so later items stay over earlier ones).
/// Textures egui only knows by bind group (`register_native_texture`
/// keeps no texture): ViewportFrame images (vf_render.rs) and layered
/// particles (gui_canvas_gpu.rs), with a count
/// bumped each time one is drawn again. Without this a SurfaceGui's or
/// BillboardGui's ViewportFrame drew only its background.
static NATIVE: std::sync::Mutex<OwnThread<Option<std::collections::HashMap<egui::TextureId, (wgpu::Texture, u64)>>>> =
    std::sync::Mutex::new(OwnThread::new(None));

pub fn register_native(id: egui::TextureId, tex: wgpu::Texture) {
    NATIVE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).insert(id, (tex, 0));
}

pub fn native_changed(id: egui::TextureId) {
    if let Some((_, g)) = NATIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|m| m.get_mut(&id)) {
        *g += 1;
    }
}

pub fn unregister_native(id: egui::TextureId) {
    if let Some(m) = NATIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        m.remove(&id);
    }
}

fn native(id: egui::TextureId) -> Option<(wgpu::Texture, u64)> {
    NATIVE.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&id).cloned()
}

pub fn push(batches: &mut Vec<GuiBatch>, texture: egui::TextureId, vertices: impl IntoIterator<Item = GuiVertex>, indices: &[u32]) {
    push_wrap(batches, texture, false, vertices, indices);
}

/// Returns a finished non-surface `GuiBatch` to `pool` so subsequent frames
/// reuse its `vertices` / `indices` heap buffers instead of reallocating them.
pub fn recycle_batch(pool: &mut Vec<GuiBatch>, mut batch: GuiBatch) {
    const MAX_POOL: usize = 256;
    const MAX_VERTS_CAP: usize = 65_536;
    const MAX_INDICES_CAP: usize = 131_072;
    batch.texture = None;
    batch.wrap = false;
    batch.surface = None;
    batch.vertices.clear();
    batch.indices.clear();
    if batch.vertices.capacity() == 0 && batch.indices.capacity() == 0 {
        return;
    }
    if batch.vertices.capacity() > MAX_VERTS_CAP {
        batch.vertices.shrink_to(MAX_VERTS_CAP);
    }
    if batch.indices.capacity() > MAX_INDICES_CAP {
        batch.indices.shrink_to(MAX_INDICES_CAP);
    }
    if pool.len() < MAX_POOL {
        pool.push(batch);
    }
}

/// Like `push`, reusing a pooled `GuiBatch` allocation when starting a new batch.
pub fn push_pooled(
    batches: &mut Vec<GuiBatch>,
    pool: &mut Vec<GuiBatch>,
    texture: egui::TextureId,
    vertices: impl IntoIterator<Item = GuiVertex>,
    indices: &[u32],
) {
    if batches.last().is_none_or(|b| b.texture != Some(texture) || b.wrap || b.surface.is_some()) {
        let mut b = pool.pop().unwrap_or_default();
        b.texture = Some(texture);
        b.wrap = false;
        b.surface = None;
        b.vertices.clear();
        b.indices.clear();
        batches.push(b);
    }
    let b = batches.last_mut().expect("batch");
    let base = b.vertices.len() as u32;
    b.vertices.extend(vertices);
    b.indices.extend(indices.iter().map(|i| base + i));
}

/// Appends an already-built `GuiBatch` into `batches`, moving its buffers
/// directly when a new batch is needed or merging and recycling into `pool`.
pub fn push_batch(batches: &mut Vec<GuiBatch>, pool: &mut Vec<GuiBatch>, batch: GuiBatch) {
    let Some(texture) = batch.texture else {
        recycle_batch(pool, batch);
        return;
    };
    if batch.surface.is_some() || batch.indices.is_empty() {
        if !batch.is_empty() {
            batches.push(batch);
        } else {
            recycle_batch(pool, batch);
        }
        return;
    }
    if let Some(last) = batches
        .last_mut()
        .filter(|b| b.texture == Some(texture) && b.wrap == batch.wrap && b.surface.is_none())
    {
        let base = last.vertices.len() as u32;
        last.vertices.extend_from_slice(&batch.vertices);
        last.indices.extend(batch.indices.iter().map(|i| base + i));
        recycle_batch(pool, batch);
    } else {
        batches.push(batch);
    }
}

/// `push`, with the texture sampled repeating (`wrap`) or clamped.
pub fn push_wrap(batches: &mut Vec<GuiBatch>, texture: egui::TextureId, wrap: bool, vertices: impl IntoIterator<Item = GuiVertex>, indices: &[u32]) {
    if batches.last().is_none_or(|b| b.texture != Some(texture) || b.wrap != wrap || b.surface.is_some()) {
        batches.push(GuiBatch { texture: Some(texture), wrap, ..Default::default() });
    }
    let b = batches.last_mut().expect("batch");
    let base = b.vertices.len() as u32;
    b.vertices.extend(vertices);
    b.indices.extend(indices.iter().map(|i| base + i));
}

mod draw;
mod mips;
mod pipeline;
#[cfg(test)]
pub(crate) use pipeline::gles_shader_source_for_test;
mod pipes;
#[cfg(test)]
pub(crate) mod tests;

pub use pipes::Kinds;
use pipes::{Pipe, Pipes};
pub use mips::{font_atlas_key, mip_copy_key};
use mips::{MIP_SHADER, MipCopy, draw_mips, mip_tex_bytes};
#[cfg(test)]
use mips::mip_dirty_rect;

const SHADER: &str = include_str!("world_gui/world.wgsl");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TextureRevision {
    Static,
    Atlas(u64),
    Native(u64),
    UntrackedAtlas(u64),
}

/// The sun's shadow cascades as the beams' shader reads them
/// (render.rs Globals sun_casc / sun_sphere / sun_rect).
#[derive(Clone, Copy, Default)]
pub struct SunCascades {
    pub local: [[[f32; 4]; 4]; 4],
    pub sphere: [[f32; 4]; 4],
    pub rect: [[f32; 4]; 4],
}

pub struct WorldGuiPass {
    // GUI and scene effects can be encoded before one coalesced submit.
    // Keep their uniforms separate for wasm's direct queue.write_buffer.
    tone_buf: [wgpu::Buffer; 2],
    staging: wgpu::util::StagingBelt,
    /// Use `queue.write_buffer` directly instead of `StagingBelt` (`wasm32`
    /// WebKit and legacy PowerVR Rogue Vulkan drivers).
    direct_queue: bool,
    /// The sun's shadow cascades (sun_shadow.rs): the EVSM atlas.
    pub sun_atlas: wgpu::TextureView,
    sun_sampler: wgpu::Sampler,
    pub sun_grid: wgpu::TextureView,
    pub local_grid: wgpu::TextureView,
    pub lightgrid: [f32; 4],
    pub sun_params: [f32; 4],
    pub sun_cascades: SunCascades,
    pub gui_lighting: GuiLighting,
    depth_bgl: wgpu::BindGroupLayout,
    depth_sampler: Option<wgpu::Sampler>,
    depth_binding: [Option<DepthBinding>; 2],
    tex_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// For images with `ResampleMode` Pixelated: nearest neighbour at any
    /// size, as Roblox documents it, so without a mip copy.
    sampler_nearest: wgpu::Sampler,
    /// Repeating, for beams' and trails' tiled textures (round 25).
    sampler_wrap: wgpu::Sampler,
    /// Effects' textures with mip levels (Studio samples particle, beam and
    /// trail images mipmapped: far or small particles are the image's
    /// average, not a sparse sample of its texels), made from egui's copy
    /// on first use. Keyed by egui's texture; the copy, its view, and the
    /// frame each was last used (and, for the font atlas, refilled).
    mips: std::collections::HashMap<wgpu::Texture, MipCopy>,
    /// Static textures' mip copies being made on another thread (receiver + reserved bytes).
    mips_making: std::collections::HashMap<wgpu::Texture, (std::sync::mpsc::Receiver<(wgpu::Texture, wgpu::TextureView)>, usize)>,
    /// Mip copies pending release and whether their textures are unreferenced.
    mips_release: std::collections::VecDeque<(wgpu::Texture, bool)>,
    mip_copy_pipeline: wgpu::RenderPipeline,
    mip_pipeline: wgpu::RenderPipeline,
    mip_bgl: wgpu::BindGroupLayout,
    sampler_mip: wgpu::Sampler,
    sampler_mip_wrap: wgpu::Sampler,
    frame: u64,
    pipes: Pipes,
    /// SurfaceGuis kept on the GPU (`SurfaceRun`): the kept meshes, and the
    /// frame's placements (a storage binding: never empty).
    surface: SurfaceStore,
    places: wgpu::Buffer,
    /// The frame's local lights (render.rs lights_buf) and how many.
    pub lights: wgpu::Buffer,
    pub n_lights: u32,
    /// Whether bindings 5/6/7 use storage buffers (`false` on OpenGL 4.0 / Intel HD 4000).
    storage_buffers: bool,
    /// Vertex / index buffers kept from frame to frame, grown as needed
    /// (Studio's particle buffer is one 4 MB dynamic vertex buffer).
    bufs: [Option<wgpu::Buffer>; 6],
    previous_fx: FxUploads,
    /// The glass and its lists (FxFrame::glass / glass_idx), never empty.
    glass: [Option<wgpu::Buffer>; 2],
    /// Texture bind groups by egui id and wrap: the egui texture they were
    /// made for, and the frame each was last used.
    tex_groups: std::collections::HashMap<(egui::TextureId, bool, bool), (wgpu::Texture, wgpu::BindGroup, u64)>,
    /// Atlas upload revision from the preceding completed egui pass.
    pub(crate) font_texture_update: Option<(u64, Option<[u32; 4]>)>,
    /// Untextured effects: one white texel.
    white: wgpu::BindGroup,
    /// Last `gpu_health::oom_epoch()` reacted to by purging optional mips.
    last_oom_epoch: u64,
    /// Reused per-frame staging vectors for `upload` / `record`.
    scratch_vertices: Vec<GuiVertex>,
    scratch_indices: Vec<u32>,
    scratch_draws: Vec<(Kind, wgpu::BindGroup, u32, u32, u32)>,
    /// The Detail and Warp textures of `Kind::Layered` draws.
    scratch_maps: Vec<[wgpu::BindGroup; 2]>,
}

/// Studio's R10G10B10A2 sqrt-encoded scene target
/// (`e = sqrt(clamp(L * 0.25 * exposure, 0, 1))`, render.rs `SCENE_FORMAT`).
const FX_BUF_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;

/// Uniform-array capacities when the adapter has no storage buffers (OpenGL 4.0):
/// 64 Glass entries (4096 B) and 64 vec4<u32> = 256 u32 glass indices (1024 B).
const UNIFORM_MAX_GLASS: usize = 64;
/// SurfaceGui placements without storage buffers: a uniform array of
/// `SurfacePlace` (96 bytes each) within the 16 KiB a uniform binding is
/// guaranteed.
const UNIFORM_MAX_PLACES: usize = 128;
// 12 KiB per window, a multiple of the 256-byte uniform offset alignment.
const PLACE_PAGE_BYTES: usize = UNIFORM_MAX_PLACES * std::mem::size_of::<SurfacePlace>();
const UNIFORM_MAX_GLASS_IDX: usize = 64 * 4;

fn ensure_fixed_uniform_buf(device: &wgpu::Device, slot: &mut Option<wgpu::Buffer>, size: usize) -> usize {
    if let Some(existing) = slot.as_ref() {
        return existing.size() as usize;
    }
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world gui / effects uniform"),
        size: size as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if let Some(err) = crate::gpu_caps::block_on(oom.pop()) {
        crate::gpu_health::mark_oom("world gui / effects uniform", &err.to_string());
        0
    } else {
        let cap = buf.size() as usize;
        *slot = Some(buf);
        cap
    }
}

struct DepthBinding {
    views: [wgpu::TextureView; 5],
    buffers: [wgpu::Buffer; 4],
    group: wgpu::BindGroup,
}

/// `WorldGuiPass::upload`'s result.
pub(crate) struct Upload {
    depth_bg: wgpu::BindGroup,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Gui,
    Strip,
    Particles,
    Sparkles,
    CurveAdd,
    CurveCrazy,
    CurveModulate,
    /// Its first in `FxFrame::layers`, and its `scratch_maps`.
    Layered(u32, u32),
    /// Byte offset of the placement page. Always zero with storage buffers.
    Surface(u32),
}

// The FX buffers persist between submits. Skip identical writes before they
// allocate staging space or schedule a map callback. Compare the exact bytes,
// including draw order and particle attributes. Stream large batches as usual.
#[derive(Default)]
struct FxUploads {
    uniforms: Vec<u8>,
    glass: Vec<u8>,
    glass_idx: Vec<u8>,
    vertices: Vec<u8>,
    indices: Vec<u8>,
    particles: Vec<u8>,
    layers: Vec<u8>,
}

fn changed(previous: &mut Vec<u8>, bytes: &[u8], limit: usize) -> bool {
    if bytes.is_empty() || bytes == previous.as_slice() {
        return false;
    }
    previous.clear();
    if bytes.len() <= limit && !cfg!(any(target_arch = "wasm32", target_os = "android", target_os = "ios")) {
        previous.extend_from_slice(bytes);
    }
    true
}

fn ensure_fx_buf(
    device: &wgpu::Device,
    slot: &mut Option<wgpu::Buffer>,
    previous: &mut Vec<u8>,
    usage: wgpu::BufferUsages,
    len: usize,
) -> usize {
    // Invalidate before any allocation attempt, even if the OOM fallback
    // replaces a buffer with one of the same size or skips this upload.
    if slot.as_ref().is_none_or(|b| b.size() < len as u64) {
        previous.clear();
    }
    ensure_buf(device, slot, usage, len)
}

fn stage(
    staging: &mut wgpu::util::StagingBelt,
    queue: &wgpu::Queue,
    direct_queue: bool,
    target: &wgpu::Buffer,
    encoder: &mut wgpu::CommandEncoder,
    data: &[u8],
) {
    if direct_queue {
        if !data.is_empty() {
            queue.write_buffer(target, 0, data);
        }
        return;
    }
    if let Some(size) = wgpu::BufferSize::new(data.len() as u64) {
        staging.write_buffer(encoder, target, 0, size).copy_from_slice(data);
    }
}

/// The effects' shader constants (mech.rs).
fn fx_constants() -> String {
    let w = egui::epaint::WHITE_UV;
    format!(
        "const FX_VOXEL: f32 = {:?};\nconst FX_GRID_BORDER: f32 = {:?};\nconst FX_LOCAL_REACH: f32 = {:?};\nconst FX_LOCAL_SLOPE: f32 = {:?};\nconst FX_LIGHT_INTENSITY: f32 = {:?};\nconst FX_LIGHT_CAP: f32 = {:?};\nconst FX_LIGHT_TOWARD_CAMERA: f32 = {:?};\nconst FX_WARP_UV: f32 = {:?};\nconst FX_WHITE_UV = vec2<f32>({:?}, {:?});\n",
        roblox_editor_core::terrain::VOXEL,
        roblox_editor_core::mech::LIGHTGRID_BORDER,
        roblox_editor_core::mech::FX_LOCAL_REACH,
        roblox_editor_core::mech::FX_LOCAL_SLOPE,
        roblox_editor_core::mech::LIGHT_INTENSITY,
        roblox_editor_core::mech::FX_LIGHT_CAP,
        roblox_editor_core::mech::FX_LIGHT_TOWARD_CAMERA,
        roblox_editor_core::mech::FX_WARP_UV,
        w.x,
        w.y,
    )
}

/// Ensures `slot` holds a buffer of at least `len` bytes (growing to the next
/// power of two), catching `OutOfMemory` so an invalid buffer never poisons
/// the command encoder. On OOM, drops the old buffer first and retries exact /
/// reduced capacities so partial effects still draw instead of vanishing.
fn ensure_buf(
    device: &wgpu::Device,
    slot: &mut Option<wgpu::Buffer>,
    usage: wgpu::BufferUsages,
    len: usize,
) -> usize {
    if len == 0 {
        return slot.as_ref().map_or(0, |b| b.size() as usize);
    }
    if let Some(existing) = slot.as_ref() {
        if existing.size() >= len as u64 {
            return existing.size() as usize;
        }
    }
    let try_alloc = |size: u64| -> Option<wgpu::Buffer> {
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("world gui / effects"),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if let Some(err) = crate::gpu_caps::pop_error_scope(oom) {
            crate::gpu_health::mark_oom("world gui / effects", &err.to_string());
            None
        } else {
            Some(buf)
        }
    };
    let replace_slot = |slot: &mut Option<wgpu::Buffer>, next: Option<wgpu::Buffer>| {
        if let Some(old) = std::mem::replace(slot, next) {
            #[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
            old.destroy();
            #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
            drop(old);
        }
    };
    let need = (len as u64).next_power_of_two().max(4096);
    if let Some(buf) = try_alloc(need) {
        let cap = buf.size() as usize;
        replace_slot(slot, Some(buf));
        return cap;
    }
    // Keep existing buffer if it already has usable capacity and exact alloc
    // fails, or free old buffer first so exact/reduced size has room.
    let exact = ((len as u64).div_ceil(256) * 256).max(256);
    let old_size = slot.as_ref().map_or(0, |b| b.size());
    if exact < need {
        if let Some(buf) = try_alloc(exact) {
            let cap = buf.size() as usize;
            replace_slot(slot, Some(buf));
            return cap;
        }
    }
    if old_size > 0 {
        // Reclaim old buffer before retrying exact size; if that still fails,
        // fall back to smaller capacities down to 4 KiB.
        replace_slot(slot, None);
    }
    let mut attempt = exact;
    loop {
        if let Some(buf) = try_alloc(attempt) {
            let cap = buf.size() as usize;
            replace_slot(slot, Some(buf));
            return cap;
        }
        if attempt <= 4096 {
            return 0;
        }
        attempt = (attempt / 2).max(4096);
    }
}

/// Writes `data` into an already-sized buffer `slot` (see [`ensure_buf`]).
fn fill_existing(
    staging: &mut wgpu::util::StagingBelt,
    queue: &wgpu::Queue,
    direct_queue: bool,
    encoder: &mut wgpu::CommandEncoder,
    slot: &Option<wgpu::Buffer>,
    data: &[u8],
) {
    if data.is_empty() {
        return;
    }
    if let Some(b) = slot {
        stage(staging, queue, direct_queue, b, encoder, data);
    }
}
