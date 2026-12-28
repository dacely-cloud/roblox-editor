//! Lighting retained by a rendered document. A view can keep the same
//! texture as another view until one of them actually changes its pixels.
use super::{Globals, LightRaw, Renderer, SkyEnvKey};
use crate::lightgrid::{LightGrid, LocalLights, Occupancy};
use crate::lightgrid_gpu::GridUpload;
use egui_wgpu::wgpu;
use glam::Vec3;
use std::sync::{Arc, Weak, mpsc};

type SkySource = (Vec<Arc<Vec<u8>>>, Vec3);
type LocalSource = (Weak<Occupancy>, Vec<LightRaw>);

/// A sibling can join the first atmosphere bake of the same raw sky.
/// Any view may collect it, even while the original requester is hidden.
pub(super) struct SkyJob {
    pub(super) generation: u64,
    pub(super) key: Option<SkyEnvKey>,
    pub(super) rx: Arc<std::sync::Mutex<mpsc::Receiver<Vec<(u32, Vec<u8>)>>>>,
}

/// A certificate for a completed upload. Weak references avoid pinning
/// worker scratch or defeating Arc::try_unwrap in incremental grid builds.
#[derive(Default)]
pub(super) struct Content {
    sky: Option<SkySource>,
    pending: Option<(SkySource, Arc<Vec<u8>>)>,
    grid: Weak<LightGrid>,
    lamps: Option<LocalSource>,
    blockers: Option<Arc<Vec<u8>>>,
}

impl Content {
    pub(super) fn forget_sky(&mut self) {
        self.sky = None;
        self.pending = None;
    }

    pub(super) fn patched(&mut self, up: &GridUpload) {
        if up.writes_sky() { self.grid = Weak::new(); }
        if up.writes_local() { self.lamps = None; }
    }
}

/// A daytime camera may hide the moon while another camera uses its image.
/// Keep each camera's selection, pending fetch and group with its sky.
#[derive(Default, Clone)]
pub(super) struct Celestial {
    pub(super) sun: Disc,
    pub(super) moon: Disc,
    pub(super) group: Option<wgpu::BindGroup>,
}

#[derive(Default, Clone)]
pub(super) struct Disc {
    token: u32,
    pending: bool,
    pub(super) view: Option<wgpu::TextureView>,
}

impl Disc {
    pub(super) fn update(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue, label: &str,
        token: u32, shared: Option<wgpu::TextureView>,
    ) -> bool {
        if let Some(view) = shared {
            self.token = token;
            self.pending = false;
            self.view = Some(view);
            return true;
        }
        Renderer::load_celestial_view(
            device, queue, label, token, crate::lighting::sun_texture_uri, None,
            &mut self.token, &mut self.view, &mut self.pending,
        )
    }
}

pub(super) struct Images {
    /// A shared shadow atlas retains only a weak identity, never the camera's GPU resources.
    pub(super) owner: Arc<()>,
    pub(super) discs: Celestial,
    pub(super) sky_globals: Option<(wgpu::BindGroupLayout, wgpu::BindGroup)>,
    pub(super) sky_view: wgpu::TextureView,
    pub(super) sky_base_raw: Option<Arc<Vec<u8>>>,
    pub(super) sky_env_key: Option<SkyEnvKey>,
    pub(super) sky_env_job: Option<SkyJob>,
    pub(super) sky_gen: u64,
    pub(super) lightgrid_view: wgpu::TextureView,
    pub(super) localgrid_view: wgpu::TextureView,
    pub(super) ground: super::ground_reflections::Ground,
    pub(super) lightocc_view: wgpu::TextureView,
    pub(super) grid_uploads: Vec<GridUpload>,
    pub(super) grid_gen: u64,
    pub(super) local_gen: u64,
    pub(super) content: Content,
    pub(super) detached: bool,
}

impl Images {
    /// Only completed grids with the same occluders, lights and reflection
    /// slices can be reused. Partial writes clear the source certificate.
    fn has_local(&self, source: &LocalSource, ground: &super::ground_reflections::Ground) -> bool {
        let Some((prior, lights)) = &self.content.lamps else { return false; };
        if self.ground.pending || self.grid_uploads.iter().any(GridUpload::writes_local)
            || bytemuck::cast_slice::<_, u8>(lights) != bytemuck::cast_slice::<_, u8>(&source.1)
            || self.ground.pixels != ground.pixels
        {
            return false;
        }
        lights.is_empty() || prior.upgrade().zip(source.0.upgrade())
            .is_some_and(|(a, b)| Arc::ptr_eq(&a, &b) || (a.origin == b.origin && a.planes == b.planes))
    }

    fn has_sky(&self, source: &SkySource, size: u32) -> bool {
        self.content.pending.is_none() && self.sky_view.texture().width() == size
            && self.content.sky.as_ref() == Some(source)
    }
}

/// Even on adapters without dynamic probes the sampled sky and grid
/// bindings belong to the view. Keep the main frame for later ViewportFrames.
pub(super) struct Window {
    images: Images,
    base: Option<Globals>,
    sky_size: u32,
    groups: Option<(u64, wgpu::BindGroup, wgpu::BindGroup)>,
}

impl Window {
    pub(super) fn new(shared: &Images) -> Self {
        // These handles are placeholders until this document receives data.
        // Its CPU state has no loaded sky, voxel or light-occupancy origins.
        let images = Images {
            owner: Default::default(), discs: shared.discs.clone(),
            sky_globals: shared.sky_globals.clone(), sky_view: shared.sky_view.clone(),
            sky_base_raw: None, sky_env_job: None, sky_env_key: None, sky_gen: 0,
            lightgrid_view: shared.lightgrid_view.clone(), localgrid_view: shared.localgrid_view.clone(),
            lightocc_view: shared.lightocc_view.clone(), grid_uploads: Vec::new(),
            grid_gen: 0, local_gen: 0, content: Content::default(), detached: true,
            ground: Default::default(),
        };
        Self { images, base: None, sky_size: 0, groups: None }
    }

    pub(super) fn exchange(
        &mut self, active: &mut Images, size: &mut u32, base: &mut Option<Globals>,
        generation: u64, main: &mut wgpu::BindGroup, faces: &mut wgpu::BindGroup,
    ) -> bool {
        use std::mem::swap;
        swap(&mut self.images, active);
        swap(&mut self.sky_size, size);
        swap(&mut self.base, base);
        let first = self.groups.is_none();
        let (old, saved_main, saved_faces) = self.groups.get_or_insert_with(|| (generation, main.clone(), faces.clone()));
        swap(saved_main, main);
        swap(saved_faces, faces);
        std::mem::replace(old, generation) != generation || first
    }
}

/// A full write replaces every sampled texel. Before a partial update of
/// shared storage, preserve the previous image, including the untouched mips.
/// Queue writes land before the next submit, so submit the copy first.
fn separate(
    device: &wgpu::Device, source: &wgpu::TextureView, preserve: Option<(&wgpu::Queue, u32)>,
) -> wgpu::TextureView {
    separate_sized(device, source, source.texture().size(), preserve)
}

fn separate_sized(
    device: &wgpu::Device, source: &wgpu::TextureView, size: wgpu::Extent3d,
    preserve: Option<(&wgpu::Queue, u32)>,
) -> wgpu::TextureView {
    let old = source.texture();
    let new = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("view lighting"), size, mip_level_count: old.mip_level_count(),
        sample_count: old.sample_count(), dimension: old.dimension(), format: old.format(),
        usage: old.usage(), view_formats: &[],
    });
    if let Some((queue, levels)) = preserve {
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("separate shared lighting") });
        for mip_level in 0..levels {
            enc.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo { mip_level, ..old.as_image_copy() },
                wgpu::TexelCopyTextureInfo { mip_level, ..new.as_image_copy() },
                wgpu::Extent3d {
                    depth_or_array_layers: old.size().depth_or_array_layers.min(size.depth_or_array_layers),
                    ..old.size()
                }.mip_level_size(mip_level, old.dimension()),
            );
        }
        queue.submit([enc.finish()]);
    }
    new.create_view(&wgpu::TextureViewDescriptor {
        dimension: (old.dimension() == wgpu::TextureDimension::D2).then_some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    })
}

impl Renderer {
    fn other_images(&self) -> impl Iterator<Item = &Images> {
        self.extra_viewports.values().filter_map(|entry| Some(&entry.scene.as_ref()?.lighting.images))
    }

    /// A nonzero disc token interns one concrete asset URI. Only reuse
    /// successful loads, and only look for one on a change or a pending fetch.
    pub(super) fn shared_disc(&self, current: &Disc, token: u32) -> Option<wgpu::TextureView> {
        if token == 0 || current.token == token && !current.pending { return None; }
        std::iter::once(&self.view_light).chain(self.other_images())
            .flat_map(|s| [&s.discs.sun, &s.discs.moon])
            .filter(|d| d.token == token)
            .find_map(|d| d.view.clone())
    }

    /// A prepared face set may have different atmosphere mips in another
    /// document. Match those too, once the actual frame globals are known.
    pub fn set_view_sky(
        &mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: u32, cube: Arc<Vec<u8>>,
        files: &[Arc<Vec<u8>>], orientation: Vec3,
    ) {
        if self.extra_viewports.is_empty() {
            self.set_sky(device, queue, size, Some(cube.as_slice()));
            self.view_light.content.sky = Some((files.to_vec(), orientation));
        } else {
            self.sky_size = size;
            self.view_light.sky_env_job = None;
            self.view_light.content.pending = Some(((files.to_vec(), orientation), cube));
        }
    }

    pub(super) fn resolve_view_sky(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, g: &Globals) {
        let Some((source, cube)) = self.view_light.content.pending.take() else { return };
        let wanted = (g.atmos[3] > 0.5 && g.params[3] > 0.5)
            .then(|| SkyEnvKey::from_globals(0, g).1);
        let generation = self.view_light.sky_gen.wrapping_add(1);
        let shared = self.other_images().find_map(|s| {
            if !s.has_sky(&source, self.sky_size) { return None; }
            let key = s.sky_env_key.map(|k| SkyEnvKey(generation, k.1));
            let job = if s.sky_base_raw.is_none() || key.map(|k| k.1) == wanted {
                None
            } else {
                let job = s.sky_env_job.as_ref()?;
                // While waiting, show the same plain sky as a fresh upload.
                if key.is_some() || job.key.map(|k| k.1) != wanted { return None; }
                Some(SkyJob { generation, key: wanted.map(|k| SkyEnvKey(generation, k)), rx: job.rx.clone() })
            };
            Some((s.sky_view.clone(), s.sky_base_raw.clone(), key, job))
        });
        if let Some((view, base, key, job)) = shared {
            let v = &mut self.view_light;
            v.sky_gen = generation;
            v.sky_view = view;
            v.sky_base_raw = base;
            v.sky_env_key = key;
            v.sky_env_job = job;
            self.rebind_view(device);
        } else {
            self.set_sky(device, queue, self.sky_size, Some(cube.as_slice()));
        }
        self.view_light.content.sky = Some(source);
    }

    pub(super) fn separate_sky(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, base: u32) {
        if self.other_images().any(|s| s.sky_view == self.view_light.sky_view) {
            self.view_light.sky_view = separate(device, &self.view_light.sky_view, Some((queue, base)));
            self.rebind_view(device);
        }
    }

    /// Keep full uploads shared only for byte-identical sky/sun or exactly
    /// matching inputs to LocalLights::build. Incremental writes have their
    /// own arithmetic history, so they stop advertising the old result.
    pub fn upload_view_grid(
        &mut self, device: &wgpu::Device, mut up: GridUpload, grid: &Arc<LightGrid>,
        occ: &Arc<Occupancy>, locals: &LocalLights, incremental: bool,
    ) {
        if incremental || up.is_empty() {
            self.upload_lightgrid(up);
            return;
        }
        let lamps = (Arc::downgrade(occ), locals.lights.clone());
        let mut sky = None;
        let mut local = None;
        let packed = self.direct.pages.is_some();
        for s in self.other_images().filter(|s| s.grid_uploads.is_empty()) {
            if packed {
                if s.content.grid.upgrade().is_some_and(|v| v.data == grid.data)
                    && s.has_local(&lamps, &self.view_light.ground) {
                    sky = Some(s.localgrid_view.clone());
                    local = Some((s.localgrid_view.clone(), s.ground.pixels.clone()));
                    break;
                }
                continue;
            }
            if sky.is_none() && s.content.grid.upgrade().is_some_and(|v| v.data == grid.data) {
                sky = Some(s.lightgrid_view.clone());
            }
            if local.is_none() && s.has_local(&lamps, &self.view_light.ground) {
                local = Some((s.localgrid_view.clone(), s.ground.pixels.clone()));
            }
            if sky.is_some() && local.is_some() { break; }
        }
        // A full build supersedes any earlier patches still pending here.
        self.view_light.grid_uploads.clear();
        self.view_light.grid_gen = self.view_light.grid_gen.wrapping_add(1);
        self.view_light.content.grid = Arc::downgrade(grid);
        self.view_light.content.lamps = Some(lamps);
        if !self.view_light.detached { self.vf.planar_changed(); }
        if sky.is_some() || local.is_some() {
            up.omit_shared(sky.is_some(), local.is_some());
            if let Some(view) = sky { self.view_light.lightgrid_view = view; }
            if let Some((view, pixels)) = local {
                self.view_light.localgrid_view = view;
                self.view_light.ground.pixels = pixels;
                self.view_light.ground.pending = false;
            }
            self.rebind_view(device);
        }
        if !up.is_empty() { self.view_light.grid_uploads.push(up); }
    }

    /// Never write into a texture that an inactive window still displays.
    pub(super) fn separate_grid(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        let v = &self.view_light;
        if !v.ground.pending && (v.grid_uploads.is_empty() || self.extra_viewports.is_empty()) { return; }
        let packed = self.direct.pages.is_some();
        let sky_write = v.grid_uploads.iter().any(GridUpload::writes_sky);
        let sky = sky_write
            && self.other_images().any(|s| s.lightgrid_view == v.lightgrid_view);
        let writes = v.grid_uploads.iter().any(GridUpload::writes_local);
        // A worker can finish after otherwise identical clients have
        // already shared their grid. Join the first completed installation.
        let completed = if v.ground.pending && !writes {
            v.content.lamps.as_ref().and_then(|source| {
                self.other_images().find(|s| s.has_local(source, &v.ground) && (!packed || (
                    !sky_write && !s.grid_uploads.iter().any(GridUpload::writes_sky)
                    && s.content.grid.upgrade().zip(v.content.grid.upgrade()).is_some_and(|(a, b)| {
                        Arc::ptr_eq(&a, &b) || a.data == b.data
                    })
                )))
                    .map(|s| (s.localgrid_view.clone(), s.ground.pixels.clone()))
            })
        } else { None };
        let joined = completed.is_some();
        if let Some((view, pixels)) = completed {
            self.view_light.localgrid_view = view;
            self.view_light.ground.pixels = pixels;
            self.view_light.ground.pending = false;
        }
        let v = &self.view_light;
        let shared = (writes || v.ground.pending || (packed && sky_write))
            && self.other_images().any(|s| s.localgrid_view == v.localgrid_view);
        let dims = crate::lightgrid::dims();
        let first = (crate::lightgrid::local_dims(dims)[1] + if packed { dims[1] } else { 0 }) as u32;
        let depth = first + if v.ground.pixels.is_some() {
            super::ground_reflections::layout().depth_or_array_layers
        } else { 0 };
        let old = v.localgrid_view.texture().size();
        let local = shared || old.depth_or_array_layers < depth;
        if sky && !packed {
            let preserve = self.view_light.content.grid.upgrade().is_none().then_some((queue, 1));
            self.view_light.lightgrid_view = separate(device, &self.view_light.lightgrid_view, preserve);
        }
        if local {
            // The grid and reflection slices have independent lifetimes.
            // Full grid replacement leaves only the reflection to upload.
            let v = &mut self.view_light;
            let full = writes && v.content.lamps.is_some()
                && (!packed || (sky_write && v.content.grid.upgrade().is_some()));
            let preserve = (!full).then_some((queue, 1));
            let size = wgpu::Extent3d { depth_or_array_layers: depth, ..old };
            v.localgrid_view = separate_sized(device, &v.localgrid_view, size, preserve);
            if preserve.is_none() { v.ground.pending = v.ground.pixels.is_some(); }
        }
        if self.view_light.ground.pending {
            let v = &mut self.view_light;
            v.ground.upload(queue, v.localgrid_view.texture(), first);
        }
        if sky || local || joined {
            if packed { self.view_light.lightgrid_view = self.view_light.localgrid_view.clone(); }
            self.rebind_view(device);
        }
    }

    /// This volume is always written in full. Retain a comparison only
    /// during multi-window play and share the matching bytes as well.
    pub fn set_view_lightocc(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: Vec<u8>) {
        if self.extra_viewports.is_empty() {
            self.view_light.content.blockers = None;
            self.set_lightocc(queue, &data);
            return;
        }
        if self.view_light.content.blockers.as_deref() == Some(&data) { return; }
        let shared = self.other_images().find_map(|s| {
            let old = s.content.blockers.as_ref()?;
            (**old == data).then(|| (s.lightocc_view.clone(), old.clone()))
        });
        if let Some((view, content)) = shared {
            self.view_light.lightocc_view = view;
            self.view_light.content.blockers = Some(content);
            self.view_light.grid_gen = self.view_light.grid_gen.wrapping_add(1);
            if !self.view_light.detached { self.vf.planar_changed(); }
            self.rebind_view(device);
        } else {
            if self.other_images().any(|s| s.lightocc_view == self.view_light.lightocc_view) {
                self.view_light.lightocc_view = separate(device, &self.view_light.lightocc_view, None);
                self.rebind_view(device);
            }
            self.set_lightocc(queue, &data);
            self.view_light.content.blockers = Some(Arc::new(data));
        }
    }

    /// A sibling may already have collected this result. Reuse only an
    /// exact match still on display. If it left, normal scheduling resumes.
    pub(super) fn recover_sky_bake(&mut self, device: &wgpu::Device, key: Option<SkyEnvKey>) {
        let Some(source) = &self.view_light.content.sky else { return };
        let shared = self.other_images().find(|s| {
            s.sky_env_key.map(|k| k.1) == key.map(|k| k.1) && s.has_sky(source, self.sky_size)
        }).map(|s| s.sky_view.clone());
        if let Some(view) = shared {
            self.view_light.sky_view = view;
            self.view_light.sky_env_key = key;
            self.rebind_view(device);
        }
    }
}
