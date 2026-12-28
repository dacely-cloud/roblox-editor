//! Draws egui output to a canvas a page handed to a worker.
use egui_wgpu::{RenderState, RendererOptions, SurfaceErrorAction, WgpuConfiguration, WgpuSetup, wgpu};
use roblox_editor_core::profiler::{self, Cat};
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use wasm_bindgen::{JsCast as _, JsValue};

/// The browser has one display, so the handle carries nothing.
#[derive(Clone, Debug)]
struct BrowserDisplay;

impl wgpu::rwh::HasDisplayHandle for BrowserDisplay {
    fn display_handle(&self) -> Result<wgpu::rwh::DisplayHandle<'_>, wgpu::rwh::HandleError> {
        Ok(wgpu::rwh::DisplayHandle::web())
    }
}

/// What to do with the surface before the next frame can use it.
#[derive(PartialEq)]
enum Repair {
    None,
    Configure,
    Recreate,
}

pub struct Screen {
    canvas: web_sys::OffscreenCanvas,
    instance: wgpu::Instance,
    surface: wgpu::Surface<'static>,
    shape: wgpu::SurfaceConfiguration,
    on_status: Arc<dyn Fn(&wgpu::CurrentSurfaceTexture) -> SurfaceErrorAction>,
    repair: Repair,
    state: RenderState,
    /// Set once the GPU has finished the frame `paint` kept off the canvas.
    rehearsed: Option<Arc<AtomicBool>>,
}

impl Screen {
    pub async fn new(canvas: web_sys::OffscreenCanvas, mut config: WgpuConfiguration) -> Result<Screen, String> {
        if let WgpuSetup::CreateNew(setup) = &mut config.wgpu_setup {
            setup.display_handle = Some(Box::new(BrowserDisplay));
        }
        let instance = config.wgpu_setup.new_instance().await;
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::OffscreenCanvas(canvas.clone()))
            .map_err(|error| error.to_string())?;
        let options = RendererOptions {
            dithering: true,
            make_pipeline: |make| roblox_editor_render::ahead::soft(make),
            ..Default::default()
        };
        let state = RenderState::create(&config, &instance, Some(&surface), options)
            .await
            .map_err(|error| error.to_string())?;
        if state.adapter.get_info().backend == wgpu::Backend::BrowserWebGpu {
            // Generated mips persist across pictures. Never skip their draws.
            roblox_editor_render::ahead::make(|| state.renderer.write().prepare_mip_pipelines(&state.device));
        }
        let shape = wgpu::SurfaceConfiguration {
            format: state.target_format,
            present_mode: config.surface.present_mode,
            view_formats: vec![state.target_format],
            ..surface
                .get_default_config(&state.adapter, canvas.width().max(1), canvas.height().max(1))
                .ok_or("The canvas does not support this adapter")?
        };
        Ok(Screen {
            canvas,
            instance,
            surface,
            shape,
            on_status: Arc::clone(&config.on_surface_status) as _,
            repair: Repair::Configure,
            state,
            rehearsed: None,
        })
    }

    pub fn state(&self) -> RenderState {
        self.state.clone()
    }

    /// The longest side the device can draw or sample.
    pub fn max_side(&self) -> u32 {
        self.state.device.limits().max_texture_dimension_2d
    }

    pub fn size(&self) -> [u32; 2] {
        [self.canvas.width(), self.canvas.height()]
    }

    pub fn resize(&mut self, [width, height]: [u32; 2]) {
        if self.size() != [width, height] {
            self.canvas.set_width(width);
            self.canvas.set_height(height);
        }
    }

    /// What the canvas shows. The browser clears a presented canvas after the
    /// task that drew it, so this is for right after `paint`.
    pub fn shown(&self) -> Result<egui::ColorImage, JsValue> {
        let [width, height] = self.size();
        let copy = web_sys::OffscreenCanvas::new(width, height)?;
        let context = copy
            .get_context("2d")?
            .ok_or("The browser has no 2D canvas")?
            .dyn_into::<web_sys::OffscreenCanvasRenderingContext2d>()?;
        context.draw_image_with_offscreen_canvas(&self.canvas, 0.0, 0.0)?;
        let pixels = context.get_image_data(0.0, 0.0, f64::from(width), f64::from(height))?.data();
        Ok(egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &pixels))
    }

    /// Whether the GPU still draws the frame `paint` kept off the canvas.
    /// Not once the GPU is lost: nothing may wait for it then.
    pub fn rehearses(&self) -> bool {
        self.rehearsed.as_ref().is_some_and(|finished| !finished.load(Ordering::Relaxed))
            && roblox_editor_render::gpu_health::lost().is_none()
    }

    /// Draws one frame. Returns whether the surface needs another one to recover.
    ///
    /// A `rehearsal` does the frame's work on the GPU, the game's own passes with it, but
    /// leaves the canvas as it is. The browser shows nothing new of the whole page while a
    /// canvas on it waits for the GPU, and the first frame of a world takes the longest.
    pub fn paint(
        &mut self,
        rehearsal: bool,
        background: wgpu::Color,
        shapes: &[egui::ClippedPrimitive],
        pixels_per_point: f32,
        textures: &mut egui::TexturesDelta,
    ) -> bool {
        let size_in_pixels = self.size();
        let target = if rehearsal {
            None
        } else {
            let _surface = profiler::scope("Acquire canvas", Cat::Render);
            self.target(size_in_pixels)
        };
        let device = &self.state.device;
        let queue = &self.state.queue;
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels,
            pixels_per_point,
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("preview frame"),
        });
        // Textures and the game's own passes go ahead even when there is nothing to
        // draw to, so a frame lost to a resize loses no uploads.
        let game_passes = {
            let _prepare = profiler::scope("Prepare canvas buffers", Cat::Render);
            let mut renderer = self.state.renderer.write();
            for (id, changes) in textures.set.drain() {
                for change in changes {
                    renderer.update_texture(device, queue, id, &change);
                }
            }
            renderer.update_buffers(device, queue, &mut encoder, shapes, &screen)
        };
        if let Some(frame) = &target {
            let _encode = profiler::scope("Encode canvas interface", Cat::Render);
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("preview interface"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(background),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.state.renderer.read().render(&mut pass.forget_lifetime(), shapes, &screen);
        }
        {
            let _submit = profiler::scope("Submit canvas", Cat::Render);
            queue.submit(game_passes.into_iter().chain([encoder.finish()]));
        }
        if let Some(frame) = target {
            let _present = profiler::scope("Present canvas", Cat::Render);
            queue.present(frame);
        }
        if rehearsal {
            let finished = Arc::new(AtomicBool::new(false));
            self.rehearsed = Some(Arc::clone(&finished));
            queue.on_submitted_work_done(move || finished.store(true, Ordering::Relaxed));
        }
        // A freed texture can still be part of the frame submitted above.
        let mut renderer = self.state.renderer.write();
        for id in textures.free.drain() {
            renderer.free_texture(&id);
        }
        self.repair != Repair::None
    }

    /// The canvas image to draw this frame into, if there is one.
    fn target(&mut self, [width, height]: [u32; 2]) -> Option<wgpu::SurfaceTexture> {
        if width == 0 || height == 0 {
            return None;
        }
        if self.repair == Repair::Recreate {
            match self
                .instance
                .create_surface(wgpu::SurfaceTarget::OffscreenCanvas(self.canvas.clone()))
            {
                Ok(surface) => self.surface = surface,
                Err(error) => {
                    log::error!("Could not reopen the canvas: {error}");
                    return None;
                }
            }
        }
        if self.repair != Repair::None || [self.shape.width, self.shape.height] != [width, height] {
            self.repair = Repair::None;
            self.shape.width = width;
            self.shape.height = height;
            self.surface.configure(&self.state.device, &self.shape);
        }
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => Some(frame),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                self.repair = Repair::Configure;
                Some(frame)
            }
            status => {
                match (self.on_status)(&status) {
                    SurfaceErrorAction::Reconfigure => self.repair = Repair::Configure,
                    SurfaceErrorAction::RecreateSurface => self.repair = Repair::Recreate,
                    SurfaceErrorAction::SkipFrame => {}
                }
                None
            }
        }
    }
}
