//! ViewportFrames drawn by the 3D view's own renderer (a child module of
//! render.rs). A ViewportFrame's parts go through the same scene and draw
//! resolution as the world's (scene.rs `Scene::viewport_frames`, the
//! viewport's `sync_draws`): file meshes, skinning, live EditableMeshes,
//! vertex colours, textures, Decals / Textures, SurfaceAppearances and
//! material packs are the world's own; only the light differs. Each frame
//! is its own layer of renderer items, drawn into its own target with the
//! part shader's ViewportFrame lighting (shader.wgsl `part_shade`, lamp1.w):
//! the frame's Ambient + LightColor × N·L (from LightDirection), clamped to
//! 1, times the surface colour, in sRGB; no shadows, sky, fog or local
//! lights. Then it is turned into the 8-bit premultiplied sRGB image the
//! GUI composites (ImageColor3 / ImageTransparency there).
//!
//! A frame is drawn again only when what it shows changed: one of its parts
//! (any `set_item` / removal in its layer), its camera, size or lighting.
//! A static frame is drawn once.
use std::collections::HashMap;
use std::sync::{Arc, Weak};

#[path = "vf_planar.rs"]
pub(super) mod planar;
use roblox_editor_core::{bench, mech};
use roblox_editor_core::time::Instant;

use egui_wgpu::wgpu;
use glam::{Mat4, Vec3};
use rbx_dom_weak::types::Ref;

use super::{
    corner_sphere, corners_box, draw_key, leaves_box, pass_of, radius_of, shows, sphere_visible, frustum, to_raw, transparent_order, Globals,
    InstanceRaw, Pass, Renderer, TexMode, DEPTH_FORMAT, HDR_FORMAT,
};
use roblox_editor_core::math::Xform;

/// A live, depth-tested SurfaceGui's aperture. Slopes are signed offsets
/// from the optical axis at unit depth in the reflected camera's +Z view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanarView {
    pub distance: f32,
    pub slopes: [f32; 4], // left, right, bottom, top
}

/// What a ViewportFrame shows, as the GUI walk read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Request {
    /// Render size, physical pixels.
    pub size: [u32; 2],
    /// Its CurrentCamera: CFrame and vertical field of view (radians).
    pub cam: Xform,
    pub fov_y: f32,
    pub planar: Option<PlanarView>,
    /// Ambient, LightColor (sRGB 0..1) and the direction light travels.
    pub ambient: [f32; 3],
    pub light: [f32; 3],
    pub light_dir: Vec3,
    /// BackgroundColor3 (sRGB) and 1 - BackgroundTransparency: the image's
    /// colour where no part is.
    pub background: [f32; 4],
}

/// Each frame's parts and how often they changed.
#[derive(Default)]
pub struct Layers {
    /// Item → the ViewportFrame it is drawn in.
    pub layer_of: HashMap<Ref, Ref>,
    /// Frame → its parts, each with its instances as the frame draws them
    /// (made when its draws change, `set_item`: a redraw only gathers and
    /// sorts them).
    items: HashMap<Ref, rustc_hash::FxHashMap<Ref, Vec<Prep>>>,
    gen: HashMap<Ref, u64>,
    targets: HashMap<Ref, Target>,
    /// Unassigned outputs sharing the active planar workspace.
    spares: rustc_hash::FxHashMap<[u32; 2], Vec<Target>>,
    spare_epoch: u64,
    /// Views draw and resolve sequentially. Only their 8-bit images and
    /// uniforms need independent storage between draws.
    scratch: rustc_hash::FxHashMap<[u32; 2], Weak<Attachments>>,
    idle: Option<IdleScratch>,
    planar: planar::State,
    /// A mesh painted this frame can still sample a replaced image. Keep
    /// its WebGPU storage with the ID until the next submission boundary.
    retired: Vec<FrameOutput>,
    blit: Option<Blit>,
    /// What the frames are drawn with, as far as it was asked for.
    compiling: crate::ahead::Ticket,
    fallback_glass: Option<wgpu::BindGroup>,
    /// The world's globals from the last frame (material params, exposure).
    pub(super) base: Option<Globals>,
    /// Bumped whenever Renderer::rebind_globals replaces any globals binding.
    pub(super) globals_gen: u64,
    /// A view batch awaiting the same frame's post submission.
    pub(super) pending_post: bool,
    /// Frames drawn in the last call (bench / checks).
    pub drawn: u32,
}

impl Layers {
    pub(super) fn has_planar_targets(&self) -> bool {
        self.targets.values().any(|t| t.planar)
    }

    pub(super) fn planar_changed(&mut self) {
        self.planar.version = self.planar.version.wrapping_add(1);
    }

    /// The world's pass delivers what waited for it, such as the light
    /// grid. A view drawn before that showed a change without its data.
    pub(super) fn world_drawn(&mut self) {
        self.planar.delivered = true;
        if std::mem::take(&mut self.planar.early) { self.planar_changed(); }
    }

    pub fn touch(&mut self, layer: Ref) {
        *self.gen.entry(layer).or_default() += 1;
    }

    /// What the reflected views' kept pictures may no longer show.
    pub(super) fn damage(&mut self) -> &mut planar::damage::Damage {
        &mut self.planar.damage
    }

    /// Texture slot `slot` has new contents.
    pub(super) fn touch_texture(&mut self, slot: usize) {
        self.planar.damage.texture(slot);
        self.touch_users(|(_, texture)| texture == slot);
    }

    /// A view can share a mesh or texture with the world or another view.
    fn touch_users(&mut self, changed: impl Fn((usize, usize)) -> bool) {
        for (&layer, items) in &self.items {
            if items.values().flatten().any(|p| changed(p.key)) {
                *self.gen.entry(layer).or_default() += 1;
            }
        }
    }

    /// Part `r`'s draws changed (`set_item`).
    pub(super) fn prepare(&mut self, layer: Ref, r: Ref, draws: &[super::PartDraw], bias: f32) {
        let solid_host = draws.first().is_some_and(|h| {
            h.tex_mode != TexMode::Decal && shows(h) && h.alpha >= 0.999 && h.material_id != 1584
        });
        let mut out = Vec::with_capacity(draws.len());
        for d in draws {
            if !shows(d) {
                continue;
            }
            let class = match pass_of(d) {
                Some(Pass::Opaque) => Class::Opaque,
                Some(Pass::Cutout) => Class::Blended,
                Some(Pass::Decal) => Class::Decal,
                // (terrain water has no place in a frame)
                None if d.custom_mesh.is_some() && d.material == 5.0 => continue,
                None if solid_host && d.tex_mode == TexMode::Decal && d.texture.is_some() => Class::SurfaceDecal,
                None => Class::Blended,
            };
            out.push(Prep { class, key: draw_key(d), raw: to_raw(d, bias), pos: d.xf.pos, radius: radius_of(d) });
        }
        self.items.entry(layer).or_default().insert(r, out);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Opaque,
    Decal,
    SurfaceDecal,
    Blended,
}

struct Prep {
    class: Class,
    key: (usize, usize),
    raw: InstanceRaw,
    pos: Vec3,
    radius: f32,
}

fn pixels([w, h]: [u32; 2]) -> u64 {
    u64::from(w) * u64::from(h)
}

/// A new shared attachment may cost at most the requested pixels. While
/// views remain active, reuse their previous capacity within the main
/// view's budget. Incompatible tall and wide views keep exact-size buckets.
fn planar_scratch_size(
    requested: impl Iterator<Item = [u32; 2]>,
    previous: impl Iterator<Item = [u32; 2]>,
    viewport: [u32; 2],
) -> Option<[u32; 2]> {
    let mut bounds = [0, 0];
    let mut total = 0;
    for [w, h] in requested {
        bounds = [bounds[0].max(w), bounds[1].max(h)];
        total += pixels([w, h]);
    }
    if total == 0 { return None; }
    // Frame::prepare already fits all requests in the main view, allowing
    // a single pixel per camera even when there are more cameras than pixels.
    let budget = pixels(viewport).max(total);
    previous.filter(|&size| size[0] >= bounds[0] && size[1] >= bounds[1] && pixels(size) <= budget)
        .min_by_key(|&size| (pixels(size), size))
        .or_else(|| (pixels(bounds) <= total).then_some(bounds))
}

#[cfg(test)]
mod scratch_tests {
    use super::planar_scratch_size;

    #[test]
    fn planar_scratch_survives_width_changes_until_the_last_view_retires() {
        let viewport = [1280, 800];
        let mut last = None;
        for width in [512, 256, 64, 16, 1, 32, 256, 512] {
            let height = if width == 512 { 128 } else { 64 };
            last = planar_scratch_size([[width, height]].into_iter(), last.into_iter(), viewport);
            assert_eq!(last, Some([512, 128]));
        }
        last = planar_scratch_size(std::iter::empty(), last.into_iter(), viewport);
        assert_eq!(last, None);
        assert_eq!(planar_scratch_size([[1, 64]].into_iter(), last.into_iter(), viewport), Some([1, 64]));
    }

    #[test]
    fn planar_scratch_fits_the_views_and_the_main_target_budget() {
        let wanted = [[128, 32], [64, 64]];
        let old = [[512, 128]];
        let capacity = |screen| planar_scratch_size(wanted.into_iter(), old.into_iter(), screen);
        assert_eq!(capacity([1280, 800]), Some([512, 128]));
        assert_eq!(capacity([128, 64]), Some([128, 64]));
        let opposite = [[512, 16], [16, 512]];
        assert_eq!(planar_scratch_size(opposite.into_iter(), old.into_iter(), [1280, 800]), None);
    }
}

struct Attachments {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolve: wgpu::TextureView,
    blit_bg: wgpu::BindGroup,
    textures: Vec<wgpu::Texture>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for Attachments {
    fn drop(&mut self) {
        for texture in &self.textures {
            texture.destroy();
        }
    }
}

/// Between adjacent panes, only keep the shared depth and colour workspace.
/// No scene, output texture, GUI registration or draw survives on its behalf.
struct IdleScratch {
    storage: Arc<Attachments>,
    since: Instant,
    epoch: u64,
}

impl Layers {
    /// The expiry starts when the last view leaves. Another empty frame
    /// cannot renew it. On memory pressure discard it before drawing.
    pub(super) fn expire_idle(&mut self, now: Instant) {
        if self.idle.as_ref().is_some_and(|s| {
            now.saturating_duration_since(s.since) >= std::time::Duration::from_millis(mech::PLANAR_IDLE_MS)
                || crate::gpu_health::oom_seen() || s.epoch != crate::gpu_health::oom_epoch()
        }) {
            self.discard_idle();
        }
    }

    pub(super) fn discard_idle(&mut self) {
        if let Some(idle) = self.idle.take() {
            let _drop = bench::scope("vf_idle_scratch_release");
            drop(idle);
        }
    }

    /// Borrow exact-size colour targets and their GUI mip chains as
    /// apertures open, resize, and close. The image has no owner until a
    /// complete redraw. No old camera, geometry, or light binding survives.
    fn match_planar(
        &mut self,
        plan: &planar::Frame,
        requests: &HashMap<Ref, Request>,
        viewport: [u32; 2],
        shared: Option<[u32; 2]>,
        gone: &mut Vec<egui::TextureId>,
    ) {
        for (_, mut t) in self.targets.extract_if(|id, t| t.planar && plan.size(*id) != Some(t.size)) {
            t.drawn = None;
            t.globals_bg = None;
            self.spares.entry(t.size).or_default().push(t);
        }
        let epoch = crate::gpu_health::oom_epoch();
        let reclaim = std::mem::replace(&mut self.spare_epoch, epoch) != epoch || crate::gpu_health::oom_seen();
        if self.spares.is_empty() {
            return;
        }
        let mut used = 0;
        for &id in requests.keys() {
            let Some(size) = plan.size(id) else { continue };
            used += pixels(size);
            if self.targets.contains_key(&id) { continue; }
            if let Some(target) = self.spares.get_mut(&size).and_then(Vec::pop) {
                self.targets.insert(id, target);
            }
        }

        // Use only spare room in the main image's pixel budget. Keep at
        // most the current views' footprint and don't pin another scratch
        // allocation. With no visible mirrors all outputs go immediately.
        let mut room = pixels(viewport).saturating_sub(used).min(used);
        if reclaim {
            room = 0;
        }
        self.spares.retain(|&size, slots| {
            for t in slots.extract_if(.., |t| {
                let cost = pixels(size) + t.buffers.globals.size().div_ceil(4);
                let keep = room >= cost && shared == Some(t.scratch.size);
                if keep { room -= cost; }
                !keep
            }) {
                let _drop = bench::scope(if Arc::strong_count(&t.scratch) == 1 {
                    "vf_last_scratch_drop"
                } else {
                    "vf_target_drop"
                });
                gone.push(t.output.id);
                drop(t);
            }
            !slots.is_empty()
        });
    }

    fn share_planar(
        &mut self, requested: impl Iterator<Item = [u32; 2]>, viewport: [u32; 2], now: Instant,
    ) -> (Option<[u32; 2]>, Option<Arc<Attachments>>) {
        self.expire_idle(now);
        let mut requested = requested.peekable();
        let active = self.targets.values().filter(|t| t.planar).map(|t| &t.scratch);
        if requested.peek().is_none() {
            if cfg!(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))
                && self.idle.is_none() && !crate::gpu_health::oom_seen()
            {
                let budget = pixels(viewport).min(mech::PLANAR_IDLE_PIXELS);
                if let Some(previous) = active.filter(|s| pixels(s.size) <= budget).max_by_key(|s| (pixels(s.size), s.size)) {
                    self.idle = Some(IdleScratch { storage: previous.clone(), since: now, epoch: crate::gpu_health::oom_epoch() });
                    bench::add("vf_idle_scratch_saved", 0.0, 1);
                }
            }
            return (None, None);
        }
        let previous = active.map(|s| s.size).chain(self.idle.iter().map(|s| s.storage.size));
        let size = planar_scratch_size(requested, previous, viewport);
        let storage = size.and_then(|s| self.scratch.get(&s)?.upgrade());
        if self.idle.as_ref().is_some_and(|s| size == Some(s.storage.size)) {
            bench::add("vf_idle_scratch_reused", 0.0, 1);
        }
        self.discard_idle();
        (size, storage)
    }
}

/// The two reflection views are owned as a pair. The current view
/// identifies both the camera's pair and which slot is sampled first.
struct FrameBindings {
    generation: u64,
    room: wgpu::TextureView,
    reduced: bool,
    group: wgpu::BindGroup,
}

struct FrameOutput {
    id: egui::TextureId,
    texture: wgpu::Texture,
}

#[cfg(target_arch = "wasm32")]
impl Drop for FrameOutput {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

// Scratch attachments and instance data can be released independently
// of the finished image sampled by the GUI.
struct FrameBuffers {
    globals: wgpu::Buffer,
    instances: Option<wgpu::Buffer>,
    inst_cap: usize,
}

struct Target {
    size: [u32; 2],
    planar: bool,
    output: FrameOutput,
    scratch: Arc<Attachments>,
    out_view: wgpu::TextureView,
    buffers: FrameBuffers,
    globals_bg: Option<FrameBindings>,
    /// What it was last drawn from (request, layer generation).
    drawn: Option<(Request, u64)>,
    used: Instant,
}

#[cfg(target_arch = "wasm32")]
impl Drop for FrameBuffers {
    fn drop(&mut self) {
        self.globals.destroy();
        if let Some(instances) = &self.instances { instances.destroy(); }
    }
}

struct Blit {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
}

const BLIT: &str = r#"
@group(0) @binding(0) var src: texture_2d<f32>;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(p * 2.0 - vec2<f32>(1.0), 0.0, 1.0);
}
// The frame was shaded as sRGB² (premultiplied): back to 8-bit sRGB,
// premultiplied, which the GUI composites.
@fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
    let c = textureLoad(src, vec2<i32>(p.xy), 0);
    let a = clamp(c.a, 0.0, 1.0);
    if (a <= 0.0) { return vec4<f32>(0.0); }
    return vec4<f32>(sqrt(max(c.rgb / a, vec3<f32>(0.0))) * a, a);
}
"#;

/// Detached clients need their own scene, planar scratch and deferred texture releases.
pub(super) type ViewportFrameSlot = Layers;

impl Layers {
    /// Keep the compiled pipelines and the binding generation on the renderer.
    pub(super) fn swap_slot(&mut self, slot: &mut ViewportFrameSlot) {
        std::mem::swap(self, slot);
        std::mem::swap(&mut self.blit, &mut slot.blit);
        std::mem::swap(&mut self.compiling, &mut slot.compiling);
        std::mem::swap(&mut self.globals_gen, &mut slot.globals_gen);
        std::mem::swap(&mut self.fallback_glass, &mut slot.fallback_glass);
    }

    /// (live ViewportFrame target count, estimated GPU bytes across their targets).
    pub(super) fn target_memory(&self) -> (usize, u64) {
        let mut bytes = self.planar.buffer_size();
        for t in self.targets.values().chain(self.spares.values().flatten()) {
            bytes += u64::from(t.size[0]) * u64::from(t.size[1]) * 4 + t.buffers.globals.size()
                + t.buffers.instances.as_ref().map_or(0, wgpu::Buffer::size);
        }
        for image in &self.retired {
            bytes += u64::from(image.texture.width()) * u64::from(image.texture.height()) * 4;
        }
        for scratch in self.scratch.values().filter_map(Weak::upgrade) {
            for t in &scratch.textures {
                let bpp = if t.format() == HDR_FORMAT { 8 } else { 4 };
                bytes += u64::from(t.width()) * u64::from(t.height()) * u64::from(t.sample_count()) * bpp;
            }
        }
        (self.targets.len(), bytes)
    }

    /// Releases every ViewportFrame render target and layer state (on place switch).
    pub(super) fn clear_all(&mut self, rs: &egui_wgpu::RenderState) {
        let gone: Vec<egui::TextureId> = self.targets.drain().map(|(_, t)| t)
            .chain(self.spares.drain().flat_map(|(_, slots)| slots))
            .map(|t| t.output).chain(self.retired.drain(..)).map(|image| image.id).collect();
        if !gone.is_empty() {
            let mut egui_r = rs.renderer.write();
            for id in &gone {
                egui_r.free_texture(id);
            }
            drop(egui_r);
            for id in gone {
                crate::world_gui::unregister_native(id);
            }
        }
        self.discard_idle();
        self.scratch.clear();
        self.planar = planar::State::default();
        self.pending_post = false;
        self.layer_of.clear();
        self.items.clear();
        self.gen.clear();
        self.base = None;
    }
}

impl Renderer {
    /// Puts item `r` in ViewportFrame `layer` (None: the world). Its draws
    /// are dropped; `set_item` hands them again.
    pub fn set_layer(&mut self, r: Ref, layer: Option<Ref>) {
        let old = self.vf.layer_of.get(&r).copied();
        if old == layer {
            return;
        }
        match old {
            Some(o) => {
                self.items.remove(&r);
                self.vf.layer_of.remove(&r);
                if let Some(s) = self.vf.items.get_mut(&o) {
                    s.remove(&r);
                    if s.is_empty() {
                        self.vf.items.remove(&o);
                    }
                }
                self.vf.touch(o);
            }
            None => self.remove_item(r),
        }
        if let Some(l) = layer {
            self.vf.layer_of.insert(r, l);
            self.vf.items.entry(l).or_default().insert(r, Vec::new());
            self.vf.touch(l);
        }
    }

    /// Removes `r` if it is a ViewportFrame's part (a part that moved to
    /// the world keeps its world item).
    pub fn remove_layered_item(&mut self, r: Ref) {
        if self.vf.layer_of.contains_key(&r) {
            self.set_layer(r, None);
        }
    }

    /// Every ViewportFrame part goes (their scene is rebuilt).
    pub fn clear_layered_items(&mut self) {
        let all: Vec<Ref> = self.vf.layer_of.keys().copied().collect();
        for r in all {
            self.set_layer(r, None);
            for slot in crate::skin::forget_part(r) {
                self.free_skin_slot(slot);
            }
        }
    }

    /// Live edits keep the draw key but change its GPU data. Invalidate every
    /// user, even a hidden view, before the world consumes the mesh pose set.
    pub fn touch_patched_layers(&mut self, textures: &rustc_hash::FxHashSet<usize>) {
        // (the reflected views learn of the meshes when the world is drawn)
        textures.iter().for_each(|&slot| self.vf.planar.damage.texture(slot));
        self.vf.touch_users(|(mesh, texture)| self.reposed.contains(&mesh) || textures.contains(&texture));
    }

    /// The texture a ViewportFrame was last drawn into, and its size.
    /// A reassigned target is private until the new owner has drawn into it.
    pub fn vf_texture(&self, vf: Ref) -> Option<(egui::TextureId, [u32; 2])> {
        self.vf.targets.get(&vf).filter(|t| t.drawn.is_some()).map(|t| (t.output.id, t.size))
    }

    /// Reads back a rendered ViewportFrame's 8-bit sRGB target as PNG bytes
    /// (for `ViewportFrame:CaptureSnapshotAsync`). Unpremultiplies alpha back
    /// to straight RGBA8 so PNG viewers and GUI decoding composite cleanly.
    pub fn readback_vf_png(&self, rs: &egui_wgpu::RenderState, vf: Ref) -> Option<Vec<u8>> {
        // (the frame's draw is submitted on the render thread before the copy)
        crate::render_thread::wait();
        let t = self.vf.targets.get(&vf).filter(|t| t.drawn.is_some())?;
        let [w, h] = t.size;
        if w == 0 || h == 0 {
            return None;
        }
        let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = rs.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vf snapshot readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("vf snapshot copy"),
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &t.output.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(h),
                },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        rs.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        crate::gpu_health::wait(&rs.device).ok()?;
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let o = (y * row) as usize;
            rgba.extend_from_slice(&data[o..o + (w * 4) as usize]);
        }
        drop(data);
        buf.unmap();
        for px in rgba.chunks_exact_mut(4) {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                px[0] = ((px[0] as u32 * 255 + a / 2) / a).min(255) as u8;
                px[1] = ((px[1] as u32 * 255 + a / 2) / a).min(255) as u8;
                px[2] = ((px[2] as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
        let mut png = Vec::new();
        use image::ImageEncoder;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
            .ok()?;
        Some(png)
    }

    fn retire_vf(&mut self, rs: &egui_wgpu::RenderState, id: egui::TextureId) {
        rs.renderer.write().free_texture(&id);
        crate::world_gui::unregister_native(id);
        for pass in self.world_gui.iter_mut().flatten() {
            pass.retire_viewport(id);
        }
    }

    /// True when any offscreen ViewportFrame target or deferred free is live.
    pub fn has_vf_targets(&self) -> bool {
        !self.vf.targets.is_empty() || !self.vf.retired.is_empty() || !self.vf.spares.is_empty() || self.vf.idle.is_some()
    }

    /// Resets the per-frame material upload throttle for preview-only frames
    /// that have no main world render pass.
    pub fn reset_material_uploads(&mut self) {
        self.material_uploads = 0;
    }

    /// The same output pass serves every ViewportFrame and planar mirror.
    /// It needs no view, texture or render target to compile.
    pub(super) fn prepare_vf_blit(&mut self, device: &wgpu::Device) {
        if self.vf.blit.is_none() {
            let asked = crate::ahead::asked();
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("viewport frame blit"),
                entries: &[wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                }],
            });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[Some(&layout)],
                immediate_size: 0,
            });
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("viewport frame blit"),
                source: wgpu::ShaderSource::Wgsl(BLIT.into()),
            });
            let pipeline = crate::ahead::make(|| device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("viewport frame blit"),
                layout: Some(&pl),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: crate::pipeline_cache::current(),
            }));
            self.vf.blit = Some(Blit { pipeline, layout });
            let now = crate::ahead::asked();
            if now != asked { self.vf.compiling = now; }
        }
    }

    /// Draws the ViewportFrames in `reqs` whose parts, camera, size or
    /// lighting changed since their last draw. Empty retired views can lend
    /// a matching target to a replacement. Other unused targets expire in
    /// 30 s. After the frame's `render` (skinned vertices
    /// and the world's globals are this frame's).
    pub fn render_viewport_frames(&mut self, rs: &egui_wgpu::RenderState, reqs: &HashMap<Ref, Request>) {
        // A second request before finish_frame could overwrite uniforms or
        // destroy an attachment still referenced by the held command buffer.
        if std::mem::take(&mut self.vf.pending_post) {
            crate::render_thread::wait();
        }
        // Without a world pass since an upload, its smaller levels are empty.
        self.flush_pending_mips(&rs.device, &rs.queue);
        self.pool.flush();
        self.vf.drawn = 0;
        let mut plan = planar::Frame::prepare(self, reqs);
        let retire = bench::scope("vf_retire");
        while let Some(image) = self.vf.retired.pop() {
            self.retire_vf(rs, image.id);
        }
        let now = Instant::now();
        // Bridge both a same-frame handoff and a brief gap when the
        // camera sweeps between panes. A size may be new or already held.
        let (shared, _lease) = self.vf.share_planar(
            reqs.keys().filter_map(|&id| plan.size(id)),
            self.target.as_ref().map_or([0; 2], |t| t.size),
            now,
        );
        let mut gone = Vec::new();
        let main = self.target.as_ref().map_or([0; 2], |t| t.size);
        self.vf.match_planar(&plan, reqs, main, shared, &mut gone);
        // A shop window can go away and another of the same size appear
        // in its place. Reuse all attachments, buffers and world GUI mips.
        // Reserve every current request before walking them in hash order.
        let replacing = reqs.keys().any(|r| !self.vf.targets.contains_key(r));
        let mut spare = rustc_hash::FxHashMap::<[u32; 2], Vec<Ref>>::default();
        self.vf.targets.retain(|r, t| {
            let asked = reqs.contains_key(r);
            if t.planar { return true; }
            let keep = reqs.get(r).map_or_else(|| t.used.elapsed().as_secs() < 30, |req| req.planar.is_none());
            if !keep {
                gone.push(t.output.id);
            } else if replacing && !asked && !self.vf.items.contains_key(r) {
                spare.entry(t.size).or_default().push(*r);
            }
            keep
        });
        for id in gone {
            self.retire_vf(rs, id);
        }
        self.vf.scratch.retain(|_, t| t.strong_count() != 0);
        drop(retire);
        // Layers no frame asks for and nothing holds: forget their generation.
        let Renderer { vf, .. } = self;
        vf.gen.retain(|l, _| vf.items.get(l).is_some_and(|s| !s.is_empty()) || vf.targets.contains_key(l));
        if reqs.is_empty() {
            return;
        }
        // A restored widget can be visible before the first world draw.
        // ViewportFrames supply their own camera and lighting. Their shader
        // doesn't sample the glass snapshot, but the pipeline needs its group.
        let device = &rs.device;
        let base = self.vf.base.unwrap_or_else(bytemuck::Zeroable::zeroed);
        let glass_bg = match &self.target {
            Some(target) => target.glass_bg.clone(),
            None => self.vf.fallback_glass.get_or_insert_with(|| {
                Self::glass_group(device, &self.glass_layout, &self.caps, &self.black_view, &self.black_view, None)
            }).clone(),
        };
        self.prepare_vf_blit(device);
        let mut encoder: Option<wgpu::CommandEncoder> = None;
        let mut drew_planar = false;
        for (&vf, req) in reqs {
            let planar = req.planar.is_some();
            let (size, gen) = if planar {
                let Some(size) = plan.size(vf) else { continue };
                (size, plan.version(vf))
            } else {
                (req.size.map(|n| n.clamp(1, 4096)), self.vf.gen.get(&vf).copied().unwrap_or(0))
            };
            let capacity = if planar { shared.unwrap_or(size) } else { size };
            if self.vf.targets.get(&vf).is_none_or(|t| t.size != size) {
                if let Some(old) = self.vf.targets.remove(&vf) {
                    // Defer freeing until the next pass so any mesh already
                    // emitted earlier in this frame still resolves `old.output.id`.
                    self.vf.retired.push(old.output);
                }
                let t = if let Some(retired) = spare.get_mut(&size).filter(|_| !planar).and_then(Vec::pop) {
                    let mut t = self.vf.targets.remove(&retired).unwrap();
                    self.vf.gen.remove(&retired);
                    // Identical requests and generation numbers can describe
                    // different geometry. The next pass clears colour and depth.
                    t.drawn = None;
                    t
                } else {
                    self.vf_target(rs, size, planar, capacity)
                };
                self.vf.targets.insert(vf, t);
            } else if planar && self.vf.targets[&vf].scratch.size != capacity {
                // The final image stays valid when another view grows the
                // shared attachments or a smaller main target limits them.
                let scratch = self.vf_scratch(device, capacity);
                self.vf.targets.get_mut(&vf).unwrap().scratch = scratch;
            }
            if planar && plan.unchanged { continue; }
            let t = self.vf.targets.get_mut(&vf).unwrap();
            t.used = now;
            if t.drawn == Some((*req, gen)) {
                continue;
            }
            if planar {
                t.drawn = None;
            }
            let _s = bench::scope("vf_draw");
            let enc = encoder.get_or_insert_with(|| {
                let mut e = rs.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("viewport frame") });
                self.encode_pending_mips(&rs.device, &mut e);
                e
            });
            let drawn = if planar {
                // Never composite a partial image or the previous camera
                // while the browser is linking a new material pipeline.
                plan.draw(self, rs, enc, vf, req, &glass_bg)
            } else {
                self.draw_vf(rs, enc, vf, req, size, base, &glass_bg)
            };
            if drawn {
                drew_planar |= planar;
                self.vf.drawn += 1;
                if let Some(target) = self.vf.targets.get_mut(&vf) {
                    target.drawn = Some((*req, gen));
                }
            }
        }
        if let Some(enc) = encoder {
            let _up = bench::scope("vf_submit");
            let views = crate::gpu_timing::timed_encoders(&rs.device, &rs.queue, "gpu: viewport frames", [enc]);
            if drew_planar && self.post_due {
                // Finish while the GUI is prepared, then submit these views
                // before their mip passes and composites in the same batch.
                // Snapshots and replacement requests flush held views first.
                crate::render_thread::finish(&rs.queue, views, None);
                self.vf.pending_post = true;
            } else {
                crate::render_thread::perform(&rs.queue, views, None);
            }
        }
    }

    fn vf_attachment(
        device: &wgpu::Device, size: [u32; 2], label: &str, format: wgpu::TextureFormat, samples: u32, usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
    }

    fn vf_scratch(&mut self, device: &wgpu::Device, size: [u32; 2]) -> Arc<Attachments> {
        self.vf.scratch.get(&size).and_then(Weak::upgrade).unwrap_or_else(|| {
            let _scratch = bench::scope("vf_scratch_new");
            bench::add("vf_scratch_pixels", 0.0, pixels(size));
            // The sample count of the pipelines it is drawn with (1 on OpenGL);
            // at one sample the scene is drawn straight into `resolve`.
            let samples = self.probe_samples;
            let mut owned_textures = Vec::with_capacity(3);
            let depth_time = bench::scope("vf_depth_new");
            let depth_tex = Self::vf_attachment(device, size, "viewport frame depth", DEPTH_FORMAT, samples, wgpu::TextureUsages::empty());
            drop(depth_time);
            let depth = depth_tex.create_view(&Default::default());
            owned_textures.push(depth_tex);
            let resolve_tex = Self::vf_attachment(device, size, "viewport frame resolve", HDR_FORMAT, 1, wgpu::TextureUsages::TEXTURE_BINDING);
            let resolve = resolve_tex.create_view(&Default::default());
            owned_textures.push(resolve_tex);
            let msaa = if samples == 1 {
                resolve.clone()
            } else {
                let t = Self::vf_attachment(device, size, "viewport frame msaa", HDR_FORMAT, samples, wgpu::TextureUsages::empty());
                let v = t.create_view(&Default::default());
                owned_textures.push(t);
                v
            };
            let blit = self.vf.blit.as_ref().unwrap();
            let blit_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("viewport frame blit"),
                layout: &blit.layout,
                entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&resolve) }],
            });
            let shared = Arc::new(Attachments { size, msaa, depth, resolve, blit_bg, textures: owned_textures });
            self.vf.scratch.insert(size, Arc::downgrade(&shared));
            shared
        })
    }

    fn vf_target(&mut self, rs: &egui_wgpu::RenderState, size: [u32; 2], planar: bool, capacity: [u32; 2]) -> Target {
        let _target = bench::scope("vf_target_new");
        bench::add("vf_target_pixels", 0.0, pixels(size));
        let device = &rs.device;
        let scratch = self.vf_scratch(device, capacity);
        let out = Self::vf_attachment(
            device, size,
            "viewport frame",
            wgpu::TextureFormat::Rgba8Unorm,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        );
        let out_view = out.create_view(&Default::default());
        let id = rs.renderer.write().register_native_texture(device, &out_view, wgpu::FilterMode::Linear);
        // (the world GUI pass draws it on SurfaceGuis / BillboardGuis)
        crate::world_gui::register_native(id, out.clone());
        let globals_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("viewport frame globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Target {
            size,
            output: FrameOutput { id, texture: out },
            planar,
            scratch,
            out_view,
            buffers: FrameBuffers { globals: globals_buf, instances: None, inst_cap: 0 },
            globals_bg: None,
            drawn: None,
            used: Instant::now(),
        }
    }

    /// What a frame's parts with mesh `key.0` are drawn with.
    fn vf_pipeline<'a>(&self, viewport: &'a super::ViewportPipelines, device: &wgpu::Device, opaque: bool, key: (usize, usize), part: &InstanceRaw) -> &'a wgpu::RenderPipeline {
        let cull = self.culls_back(key.0);
        match (opaque, cull) {
            (true, true) => viewport.linear_opaque(device),
            (true, false) => viewport.linear_opaque_two_sided(device),
            // (on the face's plane, by Studio's decal depth bias)
            _ if part.extra[3] == super::DECAL_TEX_MODE => viewport.linear_decal_color(device),
            (false, true) => viewport.linear_transparent_culled(device),
            (false, false) => viewport.linear_transparent(device),
        }
    }

    /// False if its pipelines still compile and nothing was drawn.
    fn draw_vf(
        &mut self,
        rs: &egui_wgpu::RenderState,
        encoder: &mut wgpu::CommandEncoder,
        vf: Ref,
        req: &Request,
        size: [u32; 2],
        base: Globals,
        glass_bg: &wgpu::BindGroup,
    ) -> bool {
        let asked = crate::ahead::asked();
        // (a frame draws at probe_samples: the set for it, made on first use)
        self.ensure_pipelines(rs, self.probe_samples);
        let (device, queue) = (&rs.device, &rs.queue);
        // The frame's camera: reverse-Z like the world's.
        let aspect = size[0] as f32 / size[1].max(1) as f32;
        let fov = req.fov_y.clamp(1e-3, 3.1);
        let view_rel = Mat4::look_to_rh(Vec3::ZERO, -req.cam.rot.z_axis, req.cam.rot.y_axis);
        let reverse = Mat4::perspective_infinite_reverse_rh(fov, aspect, roblox_editor_core::mech::NEAR);
        let ordinary = Mat4::perspective_rh(fov, aspect, roblox_editor_core::mech::NEAR, roblox_editor_core::mech::FAR);
        let mut g = base;
        g.view_proj = (reverse.as_dmat4() * view_rel.as_dmat4()).as_mat4().to_cols_array_2d();
        g.inv_view_proj = (ordinary.as_dmat4() * view_rel.as_dmat4()).inverse().as_mat4().to_cols_array_2d();
        g.cam_pos = [req.cam.pos.x, req.cam.pos.y, req.cam.pos.z, base.cam_pos[3]];
        let l = (-req.light_dir).normalize_or_zero();
        g.sun_dir = [l.x, l.y, l.z, 1.0];
        // (added squared: Studio's frames light in gamma-2 space)
        let sq = |c: [f32; 3]| c.map(|v| v * v);
        let (a, lc) = (sq(req.ambient), sq(req.light));
        g.ambient[..3].copy_from_slice(&a);
        g.linear_parts();
        g.sun_color = [lc[0], lc[1], lc[2], base.sun_color[3]];
        // ViewportFrame lighting (shader.wgsl part_shade); no local lights,
        // fog, sky light or shadows.
        g.lamp1[3] = 2.0;
        g.params[0] = 0.0;
        g.fog[2] = 0.0;
        g.bloom[2] = 0.0;
        g.env_spec[3] = 0.0;
        g.sky_rot[2] = 0.0;
        let planes = frustum((ordinary.as_dmat4() * view_rel.as_dmat4()).as_mat4());
        let cam = req.cam.pos;
        let Some(t) = self.vf.targets.get(&vf) else { return false };
        queue.write_buffer(&t.buffers.globals, 0, bytemuck::bytes_of(&g));
        // The frame's parts, as the world's per-frame list sorts them.
        let mut opaque: Vec<((usize, usize), InstanceRaw)> = Vec::new();
        let mut decal: Vec<((usize, usize), InstanceRaw)> = Vec::new();
        let mut surface_decals: Vec<(f32, (usize, usize), InstanceRaw)> = Vec::new();
        let mut blended: Vec<(f32, (usize, usize), InstanceRaw)> = Vec::new();
        let gather = roblox_editor_core::bench::scope("vf_gather");
        for preps in self.vf.items.get(&vf).into_iter().flat_map(|m| m.values()) {
            for p in preps {
                let posed = corners_box(&self.meshes, &self.skin, p.key.0).filter(|corners| leaves_box(*corners));
                let (centre, radius) = posed.map_or((p.pos, p.radius), |corners| corner_sphere(&p.raw, corners));
                if !sphere_visible(&planes, centre - cam, radius) {
                    continue;
                }
                match p.class {
                    Class::Opaque => opaque.push((p.key, p.raw)),
                    Class::Decal => decal.push((p.key, p.raw)),
                    Class::SurfaceDecal => surface_decals.push(((p.pos - cam).length(), p.key, p.raw)),
                    Class::Blended => blended.push(((p.pos - cam).length(), p.key, p.raw)),
                }
            }
        }
        drop(gather);
        let sort = roblox_editor_core::bench::scope("vf_sort");
        opaque.sort_unstable_by_key(|e| e.0);
        decal.sort_unstable_by_key(|e| e.0);
        // Back to front (glass with the rest: no scene behind it to bend).
        blended.sort_by(|a, b| transparent_order(0.0, a.0, 0.0, b.0));
        surface_decals.sort_by(|a, b| b.0.total_cmp(&a.0));
        let viewport = self.pipelines(self.probe_samples);
        for (key, part) in &opaque {
            self.vf_pipeline(viewport, device, true, *key, part);
        }
        for (key, part) in decal.iter().map(|e| (e.0, &e.1)).chain(surface_decals.iter().chain(&blended).map(|e| (e.1, &e.2))) {
            self.vf_pipeline(viewport, device, false, key, part);
        }
        let now = crate::ahead::asked();
        if now != asked {
            self.vf.compiling = now;
        }
        if !self.vf.compiling.ready() {
            crate::ahead::leave_out();
            return false;
        }
        let raw: Vec<InstanceRaw> = opaque
            .iter()
            .map(|e| e.1)
            .chain(decal.iter().map(|e| e.1))
            .chain(surface_decals.iter().map(|e| e.2))
            .chain(blended.iter().map(|e| e.2))
            .collect();
        drop(sort);
        let _up = roblox_editor_core::bench::scope("vf_upload");
        let t = self.vf.targets.get_mut(&vf).unwrap();
        if raw.len() > t.buffers.inst_cap {
            t.buffers.inst_cap = raw.len().next_power_of_two();
            let old = t.buffers.instances.replace(Self::make_buf(device, "viewport frame instances",
                t.buffers.inst_cap * std::mem::size_of::<InstanceRaw>()));
            #[cfg(target_arch = "wasm32")]
            if let Some(old) = old { old.destroy(); }
            #[cfg(not(target_arch = "wasm32"))]
            drop(old);
        }
        if !raw.is_empty() {
            queue.write_buffer(t.buffers.instances.as_ref().unwrap(), 0, bytemuck::cast_slice(&raw));
        }
        let runs = |keys: &mut dyn Iterator<Item = (usize, usize)>, base: u32| -> Vec<((usize, usize), u32, u32)> {
            let mut out: Vec<((usize, usize), u32, u32)> = Vec::new();
            for (i, k) in keys.enumerate() {
                let at = base + i as u32;
                match out.last_mut() {
                    Some(l) if l.0 == k && l.2 == at => l.2 = at + 1,
                    _ => out.push((k, at, at + 1)),
                }
            }
            out
        };
        let mut at = 0u32;
        let opaque_runs = runs(&mut opaque.iter().map(|e| e.0), at);
        at += opaque.len() as u32;
        let mut see_runs = runs(&mut decal.iter().map(|e| e.0), at);
        at += decal.len() as u32;
        see_runs.extend(runs(&mut surface_decals.iter().map(|e| e.1), at));
        at += surface_decals.len() as u32;
        let blended_base = at;
        for (i, e) in blended.iter().enumerate() {
            let idx = blended_base + i as u32;
            let is_decal = e.2.extra[3] == super::DECAL_TEX_MODE;
            match see_runs.last_mut() {
                Some(l)
                    if l.1 >= blended_base
                        && l.0 == e.1
                        && l.2 == idx
                        && (raw[l.1 as usize].extra[3] == super::DECAL_TEX_MODE) == is_decal =>
                {
                    l.2 = idx + 1;
                }
                _ => see_runs.push((e.1, idx, idx + 1)),
            }
        }
        self.vf_bindings(device, vf);
        let mut triangles = 0;
        self.encode_vf(encoder, vf, req, glass_bg, |pass, t| {
            let bound = super::Bound::new(super::UNBOUND);
            pass.set_vertex_buffer(1, t.buffers.instances.as_ref().unwrap_or(&self.instance_buf).slice(..));
            let mut draw = |pass: &mut wgpu::RenderPass, key: (usize, usize), range: std::ops::Range<u32>| {
                let Some(mesh) = self.meshes.get(key.0) else { return };
                pass.set_bind_group(1, self.textures.get(key.1).unwrap_or(&self.textures[0]), &[]);
                triangles += mesh.draw_visible(pass, range, 0, &raw, (&planes, cam), &bound);
            };
            let viewport = self.pipelines(self.probe_samples);
            for r in &opaque_runs {
                pass.set_pipeline(self.vf_pipeline(viewport, device, true, r.0, &raw[r.1 as usize]));
                draw(pass, r.0, r.1..r.2);
            }
            for r in &see_runs {
                pass.set_pipeline(self.vf_pipeline(viewport, device, false, r.0, &raw[r.1 as usize]));
                draw(pass, r.0, r.1..r.2);
            }
        });
        self.stats.viewport_triangles += triangles;
        true
    }

    fn vf_bindings(&mut self, device: &wgpu::Device, vf: Ref) {
        let room = &self.probe.slot_views[self.probe.cur];
        let need_bg = self
            .vf
            .targets
            .get(&vf)
            .and_then(|t| t.globals_bg.as_ref())
            .is_none_or(|bindings| {
                bindings.generation != self.vf.globals_gen || bindings.room != *room || bindings.reduced != self.reduced
            });
        if need_bg {
            let bg = self.view_group(device, &self.vf.targets[&vf].buffers.globals);
            self.vf.targets.get_mut(&vf).unwrap().globals_bg = Some(FrameBindings {
                generation: self.vf.globals_gen,
                room: room.clone(),
                reduced: self.reduced,
                group: bg,
            });
        }
    }

    fn encode_vf(
        &self, encoder: &mut wgpu::CommandEncoder, vf: Ref, req: &Request, glass_bg: &wgpu::BindGroup,
        draw: impl FnOnce(&mut wgpu::RenderPass, &Target),
    ) {
        let t = self.vf.targets.get(&vf).unwrap();
        let globals_bg = &t.globals_bg.as_ref().unwrap().group;
        // The background, premultiplied, in the frame's squared space.
        let b = req.background;
        let clear = wgpu::Color { r: (b[0] * b[0] * b[3]) as f64, g: (b[1] * b[1] * b[3]) as f64, b: (b[2] * b[2] * b[3]) as f64, a: b[3] as f64 };
        let multisampled = self.probe_samples > 1;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.scratch.msaa,
                    depth_slice: None,
                    resolve_target: multisampled.then_some(&t.scratch.resolve),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: if multisampled { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &t.scratch.depth,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                    stencil_ops: None,
                }),
                timestamp_writes: crate::gpu_timing::pass("gpu: viewport frame").render(),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if t.size != t.scratch.size {
                // Keep fragment coordinates identical. The exact-size
                // output pass below reads the top left via textureLoad.
                let [w, h] = t.size;
                pass.set_viewport(0.0, 0.0, w as f32, h as f32, 0.0, 1.0);
                pass.set_scissor_rect(0, 0, w, h);
            }
            pass.set_bind_group(0, globals_bg, &[]);
            pass.set_bind_group(2, glass_bg, &[]);
            draw(&mut pass, t);
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport frame out"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &t.out_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: crate::gpu_timing::pass("gpu: viewport frame out").render(),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.vf.blit.as_ref().unwrap().pipeline);
            pass.set_bind_group(0, &t.scratch.blit_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        crate::world_gui::native_changed(t.output.id);
    }
}
