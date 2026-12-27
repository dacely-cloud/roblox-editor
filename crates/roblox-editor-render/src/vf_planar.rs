//! A flat mirror is a cropped, off-axis view through its face. Draw it
//! from the original scene, including geometry culled by the main camera.
//! The main camera's transparency, GUI and reflection passes are never
//! replayed, so one pane cannot capture another pane's image.

use std::hash::{Hash, Hasher};
use std::ops::Range;

use glam::Vec4;
use rustc_hash::{FxHashMap, FxHasher};
use roblox_editor_core::mech;

use super::{Globals, HashMap, InstanceRaw, Mat4, Pass, Ref, Renderer, Request, Vec3, wgpu};
use super::super::{
    box_visible_rel, draw_key, frustum_rel, mesh_visible, pass_of, raw_sphere,
    seen_sphere, shows, sphere_visible_rel, to_raw, Bound, MeshLodView, NO_PLANAR, UNBOUND,
};

/// All cameras share the world's resident buffers. A moving object outside
/// both the main and shadow frusta can need one additional instance record.
#[derive(Default)]
pub(super) struct State {
    pub(super) version: u64,
    previous: Option<(u64, u64, u64)>,
    spill: Option<wgpu::Buffer>,
}

impl State {
    pub(super) fn buffer_size(&self) -> u64 {
        self.spill.as_ref().map_or(0, wgpu::Buffer::size)
    }

    fn release(&mut self) {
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

struct Camera {
    size: [u32; 2],
    eye: Vec3,
    globals: Globals,
    planes: [Vec4; 5],
    lod: MeshLodView,
    version: FxHasher,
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
        globals.env_spec[3] = 0.0;
        globals.reflection_view = [[0.0; 4]; 4];
        globals.reflection = [0.0; 4];
        let mut version = FxHasher::default();
        version.write_u64(world);
        Some(Self {
            size: req.size.map(|n| n.clamp(1, 4096).next_power_of_two()),
            eye, globals, planes: frustum_rel(reverse), lod: MeshLodView::new(eye, half), version,
        })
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
    centre: Vec3,
    radius: f32,
}

struct Run {
    source: Source,
    pass: Pass,
    key: Key,
    range: Range<u32>,
}

/// Per-frame work is shared by every request. Only the small range list for
/// the current camera is materialized, then reused for the next camera.
#[derive(Default)]
pub(super) struct Frame {
    cameras: FxHashMap<Ref, Camera>,
    pub(super) unchanged: bool,
    movers: Vec<Mover>,
    spill: Vec<InstanceRaw>,
    runs: Vec<Run>,
    uploaded: bool,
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
        let Some(target) = &renderer.target else { return frame };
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
        let mut world = FxHasher::default();
        world.write(bytemuck::bytes_of(&light));
        (renderer.static_gen, renderer.mesh_gen, renderer.vf.planar.version,
            renderer.vf.globals_gen, renderer.materials.looks_generation,
            renderer.sky_gen, renderer.probe.cur).hash(&mut world);
        for (&id, req) in requests {
            if req.planar.is_none() || renderer.vf.items.contains_key(&id) { continue; }
            if let Some(camera) = Camera::new(req, base, world.finish()) {
                frame.cameras.insert(id, camera);
            }
        }
        // Stable allocation buckets avoid texture churn while an aperture
        // moves. Share one main image's pixel budget across *all* visible
        // views, lowering resolution together without dropping any of them.
        let pixels = |[w, h]: [u32; 2]| u64::from(w) * u64::from(h);
        let budget = pixels(target.size).max(frame.cameras.len() as u64);
        while frame.cameras.values().map(|c| pixels(c.size)).sum::<u64>() > budget {
            for c in frame.cameras.values_mut() {
                c.size = c.size.map(|n| (n / 2).max(1));
            }
        }
        // The last submit already has every requested image. In a still
        // room there is no reason even to visit the moving-object list.
        let source = (world.finish(), renderer.items_generation, renderer.pose_count);
        if renderer.vf.planar.previous.replace(source) == Some(source)
            && frame.cameras.iter().all(|(id, c)| renderer.vf.targets.get(id).is_some_and(|t| {
                t.planar && t.size == c.size && t.drawn.as_ref().is_some_and(|(req, _)| req == &requests[id])
            })) {
            frame.unchanged = true;
            return frame;
        }
        if !frame.cameras.is_empty() {
            frame.moving_instances(renderer);
        }
        if frame.spill.is_empty() { renderer.vf.planar.release(); }
        frame
    }

    fn moving_instances(&mut self, renderer: &Renderer) {
        if renderer.per_frame.is_empty() { return; }
        let scratch = &renderer.cull_scratch;
        let mut resident = FxHashMap::default();
        if let Some(list) = scratch.per_frame_lists.first() {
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
                let mut visible = false;
                for c in self.cameras.values_mut() {
                    if sphere_visible_rel(&c.planes, c.eye, centre, radius)
                        && mesh_visible(&c.planes, c.eye, &renderer.meshes, key.0, &raw) {
                        visible = true;
                        (key, pass).hash(&mut c.version);
                        c.version.write(bytemuck::bytes_of(&raw));
                        if let Some(mesh) = renderer.meshes.get(key.0) { mesh.pose.hash(&mut c.version); }
                    }
                }
                if !visible { continue; }
                let (source, index) = match resident.get(&(key, bytemuck::bytes_of(&raw))) {
                    Some(&index) => (Source::Main, index),
                    None => {
                        self.spill.push(raw);
                        (Source::Spill, (self.spill.len() - 1) as u32)
                    }
                };
                self.movers.push(Mover { key, pass, source, index, centre, radius });
            }
        }
        self.movers.sort_unstable_by_key(|m| (m.source, m.pass, m.key, m.index));
    }

    fn gather(&mut self, renderer: &Renderer, vf: Ref) {
        self.runs.clear();
        let c = &self.cameras[&vf];
        let runs = &mut self.runs;
        let mut add = |source, pass, key, index| {
            if let Some(last) = runs.last_mut() {
                if last.source == source && last.pass == pass && last.key == key && last.range.end == index {
                    last.range.end += 1;
                    return;
                }
            }
            runs.push(Run { source, pass, key, range: index..index + 1 });
        };
        // These are the complete static cells. The main camera's ranges,
        // occlusion and LOD decisions say nothing about a reflected view.
        for batch in &renderer.st.batches {
            if batch.pass == Pass::Decal || !c.sees(batch.lo, batch.hi) { continue; }
            for i in batch.start..batch.start + batch.count {
                let raw = &renderer.st.raw[i as usize];
                if raw.color[3] == 0.0 || raw.extra[1] as u32 & (u32::from(NO_PLANAR) << 10) != 0 { continue; }
                let (centre, radius) = raw_sphere(raw, renderer.st.radii[i as usize]);
                if sphere_visible_rel(&c.planes, c.eye, centre, radius)
                    && mesh_visible(&c.planes, c.eye, &renderer.meshes, batch.key.0, raw) {
                    add(Source::Static, batch.pass, batch.key, i);
                }
            }
        }
        for m in &self.movers {
            let raw = match m.source {
                Source::Main => &renderer.cull_scratch.raw[m.index as usize],
                _ => &self.spill[m.index as usize],
            };
            if sphere_visible_rel(&c.planes, c.eye, m.centre, m.radius)
                && mesh_visible(&c.planes, c.eye, &renderer.meshes, m.key.0, raw) {
                add(m.source, m.pass, m.key, m.index);
            }
        }
    }

    fn upload(&mut self, renderer: &mut Renderer, rs: &egui_wgpu::RenderState) {
        if self.uploaded || self.spill.is_empty() { return; }
        let state = &mut renderer.vf.planar;
        let data = bytemuck::cast_slice(&self.spill);
        if state.buffer_size() < data.len() as u64 {
            state.release();
            state.spill = Some(Renderer::make_buf(&rs.device, "planar offscreen movers", data.len().next_power_of_two()));
        }
        rs.queue.write_buffer(state.spill.as_ref().unwrap(), 0, data);
        self.uploaded = true;
    }

    pub(super) fn draw(
        &mut self, renderer: &mut Renderer, rs: &egui_wgpu::RenderState,
        encoder: &mut wgpu::CommandEncoder, vf: Ref, req: &Request, glass: &wgpu::BindGroup,
    ) -> bool {
        let _time = roblox_editor_core::bench::scope("vf_planar_draw");
        self.gather(renderer, vf);
        let device = &rs.device;
        let asked = crate::ahead::asked();
        renderer.ensure_pipelines(rs, renderer.probe_samples);
        let viewport = renderer.pipelines(renderer.probe_samples);
        for run in &self.runs {
            pipeline(viewport, device, run.pass, renderer.culls_back(run.key.0));
        }
        let terrain = !renderer.terrain_chunks.is_empty() || !renderer.terrain_lod_chunks.is_empty();
        if terrain { viewport.linear_terrain(device); }
        let now = crate::ahead::asked();
        if now != asked { renderer.vf.compiling = now; }
        if !renderer.vf.compiling.ready() {
            crate::ahead::leave_out();
            return false;
        }
        self.upload(renderer, rs);
        renderer.vf_bindings(device, vf);
        let c = &self.cameras[&vf];
        rs.queue.write_buffer(&renderer.vf.targets[&vf].globals_buf, 0, bytemuck::bytes_of(&c.globals));
        let viewport = renderer.pipelines(renderer.probe_samples);
        renderer.encode_vf(encoder, vf, req, glass, |pass, _| {
            let bound = Bound::new(UNBOUND);
            let mut last_source = None;
            let mut last_tex = None;
            let mut last_pipe = None;
            for run in &self.runs {
                let Some(mesh) = renderer.meshes.get(run.key.0) else { continue };
                let (buffer, raw) = match run.source {
                    Source::Static => (&renderer.static_buf, &renderer.st.raw),
                    Source::Main => (&renderer.instance_buf, &renderer.cull_scratch.raw),
                    Source::Spill => (renderer.vf.planar.spill.as_ref().unwrap(), &self.spill),
                };
                if last_source != Some(run.source) {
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
                let instances = &raw[run.range.start as usize..run.range.end as usize];
                let lod = mesh.scene_lod(c.lod, instances);
                mesh.draw_bound_range(pass, run.range.clone(), mesh.lod_corners(lod), &bound);
            }
            if terrain {
                pass.set_pipeline(viewport.linear_terrain(device));
                pass.set_bind_group(1, &renderer.terrain_bg, &[]);
                for chunk in renderer.terrain_chunks.values().chain(renderer.terrain_lod_chunks.values()) {
                    if c.sees(chunk.lo, chunk.hi) {
                        pass.set_vertex_buffer(0, chunk.vbuf.slice(..));
                        pass.draw(0..chunk.count, 0..1);
                    }
                }
            }
        });
        true
    }
}
