//! A shared reflection of the scene above a wet surface. Use the same
//! world buffers, skinning and draw grouping as the other planar views.
//! The screen ray remains available at other heights and orientations.

use super::{pipeline, Camera, Frame, State};
use crate::render::{
    frustum_rel, Globals, InstanceRaw, MeshLodView, Pass, PerFrameLists, Renderer, StaticRange, TargetSsao,
    DEPTH_FORMAT, HDR_FORMAT, WET_COVER,
};
use egui_wgpu::{wgpu, RenderState};
use glam::{Mat4, Vec3, Vec4};
use rbx_dom_weak::types::Ref;
use rustc_hash::FxHasher;
use std::hash::{Hash, Hasher};

// Clip the water itself out of the reflected view. Use the same bias as
// the other planar cameras, so the two views agree at a shared edge.
const CLEARANCE: f32 = roblox_editor_core::mech::GUI_SURFACE_LIFT;

/// The exporter keeps the tile's own transform. Score only the water
/// receivers in the main view, using solid angle at the upper face.
/// Mesh-local height may be along any axis after a rotation.
fn candidate(raw: &InstanceRaw, eye: Vec3) -> Option<(f32, f32)> {
    if raw.extra[1] as u32 & ((u32::from(WET_COVER) << 10) | (1 << 20)) != u32::from(WET_COVER) << 10
        || raw.color[3] < 0.999 || (raw.extra[0] as u32 >> 13) & 15 == 1
    {
        return None;
    }
    let size = Vec3::from_slice(&raw.size).abs();
    let up = Vec3::new(raw.r0[1], raw.r1[1], raw.r2[1]).abs();
    let top = raw.r1[3] + 0.5 * up.dot(size);
    let d = eye.y - top;
    let delta = Vec3::new(raw.r0[3] - eye.x, -d, raw.r2[3] - eye.z);
    let area = up.dot(Vec3::new(size.y * size.z, size.z * size.x, size.x * size.y));
    let depth = delta.length_squared().max(0.25 * area);
    let score = d * area / (depth * depth.sqrt());
    (d > CLEARANCE && score.is_finite() && score > 0.0).then_some((d, score))
}

pub(in crate::render) fn plane(
    eye: Vec3, ranges: &[StaticRange], world: &[InstanceRaw], list: &PerFrameLists,
) -> Option<f32> {
    let tiles = ranges.iter().filter(|r| r.0 != Pass::Decal)
        .flat_map(|r| &world[r.2 as usize..r.3 as usize]);
    let moving = list.dyn_opaque.iter().chain(&list.dyn_cutout).map(|item| &item.1);
    tiles.chain(moving).filter_map(|raw| candidate(raw, eye))
        .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.total_cmp(&a.0)))
        .map(|(distance, _)| distance)
}

/// Reflect Y in world space and X in clip space. Two reversals preserve
/// primitive winding. Use the water itself for hardware near clipping.
/// With reverse Z, a vertex survives when 0 <= z <= w, so placing the
/// plane at w - z = 0 also clips triangles that straddle the surface.
fn projection(vp: Mat4, d: f32) -> Option<Mat4> {
    let mut reflected = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)) * vp;
    reflected.y_axis = -reflected.y_axis;
    let plane = Vec4::new(0.0, 1.0, 0.0, -(d + CLEARANCE));
    let inv = reflected.as_dmat4().inverse().as_mat4();
    // Max plane distance over all four far directions at clip W = 1.
    let p = inv.transpose() * plane;
    let span = p.x.abs() + p.y.abs() + p.w;
    if !(span > 1e-6 && span.is_finite()) { return None; }
    let z = reflected.row(3) - plane / span;
    reflected.x_axis.z = z.x;
    reflected.y_axis.z = z.y;
    reflected.z_axis.z = z.z;
    reflected.w_axis.z = z.w;
    reflected.is_finite().then_some(reflected)
}

fn camera(mut g: Globals, size: [u32; 2], d: f32) -> Option<Camera> {
    let vp = projection(Mat4::from_cols_array_2d(&g.view_proj), d)?;
    let eye = Vec3::from_slice(&g.cam_pos) - Vec3::Y * (2.0 * d);
    if !eye.is_finite() { return None; }
    g.cam_pos[..3].copy_from_slice(&eye.to_array());
    g.view_proj = vp.to_cols_array_2d();
    let mut inv = Mat4::from_cols_array_2d(&g.inv_view_proj);
    inv.x_axis = -inv.x_axis;
    g.inv_view_proj = (Mat4::from_scale(Vec3::new(1.0, -1.0, 1.0)) * inv).to_cols_array_2d();
    g.env_spec[3] = 0.0;
    g.reflection_view = [[0.0; 4]; 4];
    g.reflection = [0.0; 4];
    g.wet_view = [0.0; 4];
    g.low_outdoor[3] = 0.0;
    let half = 0.5 / g.ssao[1];
    Some(Camera {
        size, eye, globals: g, planes: frustum_rel(vp), ordinal: 0,
        lod: MeshLodView::new(eye, half), version: FxHasher::default(),
    })
}

/// Retain one image per viewport. Its color is sampled only during the
/// main pass, never by the reflected view, transparent pass or sky probe.
struct Image {
    color: wgpu::TextureView,
    msaa: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    uniform: wgpu::Buffer,
    globals: wgpu::BindGroup,
    source: wgpu::BindGroup,
    scene: wgpu::BindGroup,
    samples: u32,
}

impl Image {
    fn new(renderer: &Renderer, device: &wgpu::Device, history: &TargetSsao, size: [u32; 2], samples: u32) -> Self {
        let create = |label, format, n, usage| {
            Renderer::vf_attachment(device, size, label, format, n, usage).create_view(&Default::default())
        };
        let color = create("wet lighting", HDR_FORMAT, 1, wgpu::TextureUsages::TEXTURE_BINDING);
        let depth = create("wet depth", DEPTH_FORMAT, samples, wgpu::TextureUsages::empty());
        let msaa = (samples > 1).then(|| {
            create("wet samples", HDR_FORMAT, samples, wgpu::TextureUsages::empty())
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("wet camera"), size: size_of::<Globals>() as u64, mapped_at_creation: false,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let globals = renderer.view_group(device, &uniform);
        let scene = Renderer::glass_group(
            device, &renderer.glass_layout, &renderer.caps,
            &history.scene_half_view, &history.depth_view, Some(&color),
        );
        Self { color, depth, msaa, uniform, globals, source: renderer.globals_bg.clone(), scene, samples }
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Image {
    fn drop(&mut self) {
        self.uniform.destroy();
        self.depth.texture().destroy();
        self.color.texture().destroy();
        if let Some(view) = &self.msaa { view.texture().destroy(); }
    }
}

#[derive(Default)]
pub(in crate::render) struct Wet {
    scene: Frame,
    state: State,
    image: Option<Image>,
    visible: Option<u64>,
    ready: u8,
    pending: Option<(u8, crate::ahead::Ticket)>,
    draw: bool,
    terrain: usize,
}

impl Wet {
    /// Publish only complete images. A stationary camera may reuse the
    /// exact same lighting while the main shader continues to move waves.
    pub(in crate::render) fn prepare(
        &mut self, renderer: &Renderer, rs: &RenderState, main: &[InstanceRaw], list: &PerFrameLists,
        owner: (u64, Ref), globals: Globals, d: f32,
    ) -> bool {
        let _t = roblox_editor_core::bench::scope("wet_prepare");
        self.draw = false;
        let Some(target) = &renderer.target else { return false };
        let size = target.size.map(|n| n.div_ceil(2).max(1));
        let samples = renderer.face_samples(target.samples);
        let Some(mut c) = camera(globals, size, d) else { return false };
        let mut light = c.globals;
        light.cam_pos[3] = 0.0;
        c.version.write(bytemuck::bytes_of(&light));
        (owner, renderer.static_gen, renderer.mesh_gen, renderer.vf.planar.version,
            renderer.vf.globals_gen, renderer.materials.looks_generation,
            renderer.view_light.sky_gen, renderer.view_light.grid_gen, renderer.view_light.local_gen,
            &renderer.globals_bg, renderer.probe_gen).hash(&mut c.version);
        let version = (c.version.finish(), renderer.items_generation, renderer.pose_count);
        let cache = self.image.is_some() && !renderer.view_light.detached && self.visible.is_some();
        if cache && self.state.previous == Some(version) { return true; }

        let id = Ref::none();
        let scene = &mut self.scene;
        scene.cameras.insert(id, c);
        scene.movers.clear();
        scene.spill.clear();
        scene.uploaded = 0;
        scene.moving_instances(renderer, Some(list));
        let version_visible = scene.version(id);
        if cache && self.visible == Some(version_visible) {
            self.state.previous = Some(version);
            return true;
        }
        scene.gather(&renderer.st, &renderer.meshes, id, None);
        let c = &scene.cameras[&id];
        self.terrain = renderer.terrain_chunks.values().chain(renderer.terrain_lod_chunks.values())
            .chain(renderer.terrain_distant_chunks.values())
            .filter(|t| c.sees(t.lo, t.hi)).count();
        if scene.runs.is_empty() && self.terrain == 0 { return false; }

        let device = &rs.device;
        let viewport = renderer.pipelines(samples);
        // Request only the variants the mirror actually sees. Use ordinary
        // screen rays while a browser is still linking a required program.
        if let Some((mask, ticket)) = self.pending {
            if ticket.ready() {
                self.ready |= mask;
                self.pending = None;
            }
        }
        let mut needed = 0u8;
        for run in &scene.runs {
            let back = renderer.culls_back(run.key.0);
            let bit = 1 << (u8::from(run.pass == Pass::Cutout) * 2 + u8::from(back));
            if (needed | self.ready) & bit == 0 {
                pipeline(viewport, device, run.pass, back);
            }
            needed |= bit;
        }
        if self.terrain != 0 {
            needed |= 16;
            if self.ready & 16 == 0 { viewport.linear_terrain(device); }
        }
        // Once linked, a pipeline stays usable even while unrelated UI
        // and lighting programs are being compiled in the background.
        let missing = needed & !self.ready;
        if missing != 0 {
            let waiting = self.pending.map_or(0, |(mask, _)| mask);
            if missing & !waiting == 0 { return false; }
            let ticket = crate::ahead::asked();
            if !ticket.ready() {
                self.pending = Some((waiting | missing, ticket));
                return false;
            }
            self.ready |= waiting | missing;
            self.pending = None;
        }
        let max = renderer.caps.limits.max_buffer_size;
        scene.limit = (scene.spill.len() + renderer.st.raw.len() + scene.movers.len())
            .min(max.min(usize::MAX as u64) as usize / size_of::<InstanceRaw>());
        if scene.spill.len() > scene.limit { return false; }
        scene.batch(&renderer.st.raw, main, &renderer.meshes, &mut self.state, id);
        scene.compact(id, &mut self.state, rs, max, &renderer.meshes, &renderer.st.raw, main);
        scene.upload(&mut self.state, rs, max);
        let Some(history) = target.ssao(device, renderer.pipelines(target.samples)) else { return false };
        let image = self.image.get_or_insert_with(|| Image::new(renderer, device, history, size, samples));
        if image.source != renderer.globals_bg {
            image.globals = renderer.view_group(device, &image.uniform);
            image.source = renderer.globals_bg.clone();
        }
        rs.queue.write_buffer(&image.uniform, 0, bytemuck::bytes_of(&scene.cameras[&id].globals));
        self.state.previous = Some(version);
        self.visible = Some(version_visible);
        self.draw = true;
        true
    }

    pub(in crate::render) fn bindings(&self) -> Option<&wgpu::BindGroup> {
        self.image.as_ref().map(|v| &v.scene)
    }

    pub(in crate::render) fn encode(
        &self, renderer: &Renderer, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, glass: &wgpu::BindGroup,
    ) -> (usize, u64) {
        if !self.draw { return (0, 0); }
        let Some(image) = &self.image else { return (0, 0) };
        let _t = roblox_editor_core::bench::scope("wet_draw");
        let viewport = renderer.pipelines(image.samples);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("reflection in pooled water"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: image.msaa.as_ref().unwrap_or(&image.color),
                resolve_target: image.msaa.as_ref().map(|_| &image.color), depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: if image.msaa.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &image.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            timestamp_writes: None, occlusion_query_set: None, multiview_mask: None,
        });
        pass.set_bind_group(0, &image.globals, &[]);
        pass.set_bind_group(2, glass, &[]);
        let c = &self.scene.cameras[&Ref::none()];
        let (draws, triangles) = self.scene.encode_scene(renderer, &self.state, c, viewport, device, &mut pass, self.terrain > 0);
        drop(pass);
        roblox_editor_core::bench::add("wet_draw_calls", 0.0, draws as u64);
        crate::gpu_timing::mark(encoder, "gpu: wet reflection");
        (draws, triangles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planar_water_clips_the_bank_and_preserves_the_reflected_screen_position() {
        let d = 3.25;
        for (pitch, roll) in [(0.0, 0.0), (-0.6, 0.2), (-1.5, -1.25), (0.22, -0.4)] {
            let vp = Mat4::perspective_infinite_reverse_rh(1.2, 1.6, 0.1)
                * Mat4::from_rotation_z(roll) * Mat4::from_rotation_x(-pitch);
            let mirror = projection(vp, d).unwrap();
            // A point directly on the water projects to the same pixel
            // from either side after undoing the winding reversal.
            let rel = Vec3::new(-1.0, -d, -5.0);
            let at = vp.project_point3(rel);
            let from_below = mirror.project_point3(rel + Vec3::Y * (2.0 * d));
            assert!((from_below.x + at.x).abs() < 1e-5 && (from_below.y - at.y).abs() < 1e-5);
            let clip = |h| mirror * Vec4::new(0.0, d + h, -6.0, 1.0);
            let below = clip(-0.2);
            let above = clip(0.2);
            assert!(below.z > below.w && above.z < above.w && above.z >= 0.0, "pitch {pitch} roll {roll}");
        }
        assert!(projection(Mat4::ZERO, d).is_none());
    }
}
