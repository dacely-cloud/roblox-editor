//! `--headless` / `--no-render`: run the app with no window, no compositor
//! and no display server (no gamescope or Xvfb wrapper).
//!
//! `--headless` makes a wgpu device without a surface and paints each egui
//! frame into an offscreen Rgba8Unorm texture the size of `--window WxH`;
//! `ViewportCommand::Screenshot` reads that texture back and answers with an
//! `Event::Screenshot` the next frame, as eframe does for a window, so the
//! harness (--shots, --screenshot) is the same code. `--no-render` makes no
//! device at all: simulation, scripts, physics and audio state run, egui
//! lays the frame out, nothing is drawn, and screenshots come back empty
//! (the harness writes no picture, only the log and frame times).
//!
//! Frames are paced at 60 Hz (a display's vsync, which a windowed test run
//! gets from gamescope), or at `ROBLOX_EDITOR_HEADLESS_HZ`, except under --bench
//! without it, which measures unpaced. A run that only takes a picture of the
//! edit view leaves the waits out while nothing is loading; the run's clock
//! goes on as if it had waited (sim_clock::skip).
//!
//! `--device-scale S` draws at a device pixel scale, as a Roblox client on a
//! HiDPI display: the GUI lays out in the `--window WxH` logical points and
//! the frame (and every shot) is W × S by H × S device px, the egui pixels
//! per point being S.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use egui_wgpu::wgpu;
use roblox_editor_render::depth_shot;

pub(crate) mod closeup;
pub mod film;
mod jumps;
pub(crate) mod movement;
pub mod patience;
mod reads;
mod tones;
pub(crate) mod video;

pub struct Options {
    /// The window in logical points (`--window WxH`).
    pub size: [u32; 2],
    pub render: bool,
    pub paced: bool,
    /// Device px per logical point (`--device-scale`, 1 without it).
    pub scale: f32,
}

/// `--device-scale S`: a positive device pixel scale up to 8 (Roblox
/// clients run at 1, 1.25, 1.5, 2, 3 ...).
pub fn parse_device_scale(v: &str) -> Option<f32> {
    v.parse::<f32>().ok().filter(|s| s.is_finite() && *s > 0.0 && *s <= 8.0)
}

/// A smaller frame asked for while the app runs (f32 bits, 0 = none asked).
static REQUESTED_SCALE: AtomicU32 = AtomicU32::new(0);

/// Whether the frame being made is painted even if nobody looks at it.
static PAINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Paints the frame being made, so a picture asked for in the next one is
/// taken from that one and not from the frame after it.
pub fn paint() {
    PAINT.store(true, Ordering::Relaxed);
}

/// How far what a picture shows is from the camera: depth_shot's codes and their size.
pub type Depth = (Vec<u8>, [u32; 2]);

static WITH_DEPTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DEPTH: std::sync::Mutex<Option<Result<Depth, String>>> = std::sync::Mutex::new(None);

/// From now on the depth of every picture asked for is read back with it.
pub fn keep_depth(on: bool) {
    WITH_DEPTH.store(on, Ordering::Relaxed);
}

/// The depth of the picture that arrived last.
pub fn take_depth() -> Option<Result<Depth, String>> {
    DEPTH.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Draws the following frames at this fraction of their size. The GUI keeps
/// its layout: only the device px per logical point change.
pub fn set_scale(fraction: f32) {
    REQUESTED_SCALE.store(fraction.to_bits(), Ordering::Relaxed);
}

/// The window's logical points times the scale, in device px.
fn device_size(points: [u32; 2], scale: f32) -> [u32; 2] {
    points.map(|n| ((n.max(1) as f32 * scale).round() as u32).max(1))
}

/// The wgpu device as eframe would make it (Roblox editor's limits and
/// features: main.rs), without a surface.
fn render_state(config: &egui_wgpu::WgpuConfiguration) -> Result<egui_wgpu::RenderState, String> {
    pollster::block_on(async {
        let instance = config.wgpu_setup.new_instance().await;
        egui_wgpu::RenderState::create(config, &instance, None, egui_wgpu::RendererOptions::default())
            .await
            .map_err(|e| e.to_string())
    })
}

struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

fn target(rs: &egui_wgpu::RenderState, size: [u32; 2]) -> Target {
    let texture = rs.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("offscreen frame"),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: rs.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    Target { texture, view }
}

/// One staging buffer per video. Copy directly from the mapped rows to
/// the encoder, retaining the original colour conversion for screenshots.
struct Readback {
    buffer: wgpu::Buffer,
    row: u32,
}

fn readback_buffer(rs: &egui_wgpu::RenderState, [w, h]: [u32; 2]) -> Readback {
    let row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = rs.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("offscreen readback"),
        size: u64::from(row) * u64::from(h),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    Readback { buffer, row }
}

fn read_back<T>(
    rs: &egui_wgpu::RenderState,
    t: &Target,
    [w, h]: [u32; 2],
    staging: &Readback,
    read: impl FnOnce(&[u8], usize) -> Result<T, String>,
) -> Result<T, String> {
    let row = staging.row;
    let buffer = &staging.buffer;
    let mut enc = rs.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        t.texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    rs.queue.submit([enc.finish()]);
    let slice = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    roblox_editor_render::gpu_health::wait(&rs.device)?;
    rx.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
    let data = slice.get_mapped_range().map_err(|e| e.to_string())?;
    let result = read(&data, row as usize);
    drop(data);
    buffer.unmap();
    result
}

fn screenshot(rs: &egui_wgpu::RenderState, [w, h]: [u32; 2], data: &[u8], row: usize) -> egui::ColorImage {
    let order = match rs.target_format {
        wgpu::TextureFormat::Bgra8Unorm => [2, 1, 0, 3],
        _ => [0, 1, 2, 3],
    };
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        let r = &data[y * row..][..w as usize * 4];
        for p in r.chunks_exact(4) {
            pixels.push(egui::Color32::from_rgba_premultiplied(p[order[0]], p[order[1]], p[order[2]], p[order[3]]));
        }
    }
    egui::ColorImage::new([w as usize, h as usize], pixels)
}

/// What a film needs of the app it films.
pub struct FilmApp<A> {
    pub game: fn(&mut A) -> &mut crate::game::Game,
    /// Whether Play has taken its first tick.
    pub playing: fn(&A) -> bool,
    pub finish: fn(&mut A, &egui::Context),
}

/// Hands `movement.rs` the picture it asked for. A picture that can't be read costs a
/// finding and never the recording.
fn look_at(
    movement: &mut movement::Movement,
    game: &mut crate::game::Game,
    rs: &egui_wgpu::RenderState,
    (target, size, buffer): (&Target, [u32; 2], &Readback),
    depths: &mut Option<depth_shot::DepthShot>,
) {
    let cam = game.drawn_from.clone();
    let codes = match game.renderer.as_ref().filter(|_| movement.starts()) {
        Some(renderer) => depth_shot::read(depths, rs, renderer).ok(),
        None => None,
    };
    let set = codes.map(|codes| {
        let grid = closeup::grid(game, &cam, size, &codes);
        (codes, grid)
    });
    let blue_first = matches!(rs.target_format, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb);
    let read = read_back(rs, target, size, buffer, |data, row| {
        movement.take(&game.doc, &cam, size, (data, row, blue_first), set);
        Ok(())
    });
    if let Err(e) = read {
        eprintln!("movement: {e}");
        movement.skip();
    }
    // (the close-ups are looked for from the camera of the recording)
    if let Some(filmed) = movement.filmed_from() {
        game.drawn_from = filmed;
    }
}

/// FFmpeg's name for the offscreen frame's bytes.
fn pixel_format(rs: &egui_wgpu::RenderState) -> Result<&'static str, String> {
    match rs.target_format {
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => Ok("rgba"),
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => Ok("bgra"),
        other => Err(format!("unsupported offscreen texture format {other:?}")),
    }
}

/// Runs the app until it asks to close; returns the exit code.
/// For MP4 export, 'video_frame' reports whether this pass rendered Play
/// and finishes the harness when the last requested frame is ready.
/// 'between_frames' tells the app before each pass whether the video skips it.
/// A film (film.rs) decides itself what each pass moves and draws, on the
/// app's game that 'film_app' hands it.
pub fn run<A: eframe::App>(
    config: egui_wgpu::WgpuConfiguration,
    opts: Options,
    make: impl FnOnce(&egui::Context, Option<egui_wgpu::RenderState>) -> A,
    mut draw: impl FnMut(&mut A, &mut egui::Ui),
    between_frames: impl Fn(&mut A, bool),
    video_frame: impl Fn(&mut A, &egui::Context, bool) -> bool,
    mut film: Option<film::Film>,
    film_app: FilmApp<A>,
    mut skips_wait: impl FnMut(&mut A) -> bool,
) -> i32 {
    let ctx = egui::Context::default();
    let rs = if opts.render {
        match render_state(&config) {
            Ok(rs) => Some(rs),
            Err(e) => {
                eprintln!("--headless: no GPU device without a window: {e}");
                return 1;
            }
        }
    } else {
        None
    };
    let atlas_device_limit = rs.as_ref().map(|rs| rs.device.limits().max_texture_dimension_2d as usize);
    let mut font_limit = None;
    let full_scale = if opts.scale.is_finite() && opts.scale > 0.0 { opts.scale } else { 1.0 };
    let mut scale = full_scale;
    let mut size = device_size(opts.size, scale);
    if let Some(film) = &mut film {
        let opened = match rs.as_ref() {
            Some(rs) => pixel_format(rs).and_then(|format| film.open(format)),
            None => Err("a film needs --headless rendering".into()),
        };
        if let Err(e) = opened {
            eprintln!("film: {e}");
            return 1;
        }
    }
    let mut video = match video::Request::from_env(size, opts.render, roblox_editor_core::sim_clock::dt()) {
        Ok(Some(request)) => {
            let Some(rs) = rs.as_ref() else { return 1 };
            match pixel_format(rs).and_then(|format| request.start(format)) {
                Ok(encoder) => Some(encoder),
                Err(e) => {
                    eprintln!("video: {e}");
                    return 1;
                }
            }
        }
        Ok(None) => None,
        Err(e) => {
            eprintln!("video: {e}");
            return 2;
        }
    };
    let mut heard = match roblox_editor_engine::audio_capture::Render::from_env() {
        Some(Ok(render)) => Some(render),
        Some(Err(e)) => {
            eprintln!("audio render: {e}");
            return 1;
        }
        None => None,
    };
    let mut staging = None;
    let mut depths = None;
    let points = egui::vec2(size[0] as f32 / scale, size[1] as f32 / scale);
    let mut frame = rs.as_ref().map(|rs| target(rs, size));
    let mut app = make(&ctx, rs.clone());
    let recording = video.is_some() || film.is_some();
    if recording || heard.is_some() {
        // Each draw advances the game. A second layout pass would drop a tick.
        ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::MIN);
    }
    let wall_start = Instant::now();
    let start = roblox_editor_core::sim_clock::now();
    // ROBLOX_EDITOR_HEADLESS_HZ: another display rate (a 144 Hz monitor's vsync).
    let hz = std::env::var("ROBLOX_EDITOR_HEADLESS_HZ")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|hz| hz.is_finite() && *hz > 1e-6)
        .unwrap_or(60.0);
    let period = Duration::from_secs_f64(1.0 / hz);
    let mut next = Instant::now();
    let mut events: Vec<egui::Event> = vec![egui::Event::WindowFocused(true)];
    // A world's SurfaceGuis show what the frame before painted (particle
    // layers, canvases). Frames nobody looks at are not painted, so a shot
    // after one waits for the next frame.
    let mut painted = false;
    let mut waiting = Vec::new();
    loop {
        let fraction = f32::from_bits(REQUESTED_SCALE.swap(0, Ordering::Relaxed));
        if fraction > 0.0 && !recording {
            scale = full_scale * fraction;
            size = device_size(opts.size, scale);
            // Free the larger frame before allocating the smaller one.
            drop(frame.take());
            staging = None;
            frame = rs.as_ref().map(|rs| target(rs, size));
        }
        let egui_time = roblox_editor_core::sim_clock::since(start).as_secs_f64();
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, points)),
            // A film uses its own timeline, even during warm-up.
            time: Some(film.as_ref().and_then(|_| roblox_editor_core::sim_clock::seconds()).unwrap_or(egui_time)),
            predicted_dt: roblox_editor_core::sim_clock::dt().unwrap_or_else(|| period.as_secs_f32()),
            max_texture_side: font_limit,
            focused: true,
            events: std::mem::take(&mut events),
            ..Default::default()
        };
        {
            let v = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
            v.native_pixels_per_point = Some(scale);
            v.focused = Some(true);
            v.inner_rect = raw.screen_rect;
            v.outer_rect = raw.screen_rect;
            v.monitor_size = Some(points);
        }
        app.raw_input_hook(&ctx, &mut raw);
        if let Some(encoder) = &video {
            between_frames(&mut app, encoder.between_frames());
            encoder.before((film_app.game)(&mut app));
        }
        if let Some(film) = &film {
            film.before((film_app.game)(&mut app));
        }
        let mut playing = false;
        let mut capture = false;
        let mut measured = false;
        let mut look = false;
        let mut out = ctx.run_ui(raw, |ui| {
            draw(&mut app, ui);
            // (a pass that only waits has no sound of its own)
            if let Some(render) = heard.as_mut().filter(|_| !video.as_ref().is_some_and(|encoder| encoder.holds())) {
                render.tick();
            }
            if let Some(encoder) = &mut video {
                playing = (film_app.playing)(&app);
                if encoder.movement.due() {
                    look = encoder.movement.sees((film_app.game)(&mut app).film_drawn);
                } else if playing && encoder.complete((film_app.game)(&mut app)) {
                    playing = video_frame(&mut app, &ctx, encoder.last_tick());
                    capture = playing && encoder.advance();
                    if capture {
                        closeup::film_video((film_app.game)(&mut app), size, encoder.second());
                    }
                }
            }
            if let Some(film) = &mut film {
                playing = (film_app.playing)(&app);
                let taken = film.after((film_app.game)(&mut app), playing);
                capture = taken.picture;
                measured = taken.depth;
                look = taken.look;
                if taken.last {
                    (film_app.finish)(&mut app, &ctx);
                }
            }
            // RawInput defaults to a 2048 atlas offscreen. Keep its packing
            // for small scenes, but grow to the device limit when epaint
            // would otherwise discard the full atlas and start over.
            if font_limit.is_none() {
                if let Some(limit) = atlas_device_limit {
                    if ctx.fonts(|fonts| {
                        fonts.options().max_texture_side < limit && fonts.font_atlas_fill_ratio() > 0.8
                    }) {
                        font_limit = Some(limit);
                    }
                }
            }
        });
        // (epaint's debug builds assert that a TexturesDelta was handled
        // before it is dropped: applied below where there is a GPU, and
        // there is nothing to apply it to without one)
        let mut textures_delta = std::mem::take(&mut out.textures_delta);
        let mut close = false;
        let mut asked = Vec::new();
        for (_, v) in out.viewport_output.iter() {
            for c in &v.commands {
                match c {
                    egui::ViewportCommand::Close => close = true,
                    egui::ViewportCommand::Screenshot(data) => asked.push(data.clone()),
                    _ => {}
                }
            }
        }
        let mut shots = std::mem::take(&mut waiting);
        if painted || close || rs.is_none() {
            shots.append(&mut asked);
        } else {
            waiting = asked;
        }
        let ppp = out.pixels_per_point;
        let mut video_error = film.as_ref().and_then(film::Film::failure);
        if let (Some(rs), Some(t)) = (rs.as_ref(), frame.as_ref()) {
            // (egui shows the viewport texture the frame drew: its commands
            // are submitted first)
            roblox_editor_render::render_thread::wait();
            let encode = roblox_editor_core::bench::scope("offscreen_egui_encode");
            let mut renderer = rs.renderer.write();
            for (id, deltas) in &textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&rs.device, &rs.queue, *id, delta);
                }
            }
            // Keep the game, VFX and texture updates running at Play speed.
            // Only compose the final UI texture when a consumer needs it.
            painted = (video.is_none() && !roblox_editor_core::offline::enabled()) || capture || look || !shots.is_empty() || !waiting.is_empty() || PAINT.swap(false, Ordering::Relaxed);
            if painted {
                let jobs = ctx.tessellate(out.shapes, ppp);
                let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: size, pixels_per_point: ppp };
                let mut enc = rs.device.create_command_encoder(&Default::default());
                let extra = renderer.update_buffers(&rs.device, &rs.queue, &mut enc, &jobs, &screen);
                {
                    let pass = wgpu::RenderPassDescriptor {
                        label: Some("offscreen egui"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &t.view,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    };
                    renderer.render_to_texture(&rs.device, &mut enc, &t.texture, pass, &jobs, &screen);
                }
                let commands = enc.finish();
                drop(encode);
                {
                    let _submit = roblox_editor_core::bench::scope("offscreen_egui_submit");
                    roblox_editor_render::gpu_timing::submit_finished(&rs.device, &rs.queue, "gpu: egui (offscreen)", extra.into_iter().chain([commands]));
                }
            } else {
                drop(encode);
            }
            for id in &textures_delta.free {
                renderer.free_texture(id);
            }
            drop(renderer);
            let movement = match (&mut video, &mut film) {
                (Some(encoder), _) => Some(&mut encoder.movement),
                (_, Some(film)) => Some(&mut film.movement),
                _ => None,
            };
            if let Some(movement) = movement.filter(|_| look) {
                let buffer = staging.get_or_insert_with(|| readback_buffer(rs, size));
                look_at(movement, (film_app.game)(&mut app), rs, (t, size, buffer), &mut depths);
            }
            if capture || !shots.is_empty() {
                let buffer = staging.get_or_insert_with(|| readback_buffer(rs, size));
                let result = read_back(rs, t, size, buffer, |data, row| {
                    if let Some(encoder) = video.as_mut().filter(|_| capture) {
                        encoder.write(data, row)?;
                        encoder.wrote((film_app.game)(&mut app));
                    }
                    if let Some(film) = film.as_mut().filter(|_| capture) {
                        film.write(data, row)?;
                    }
                    Ok((!shots.is_empty()).then(|| Arc::new(screenshot(rs, size, data, row))))
                });
                let depth = match film.as_mut().filter(|_| measured) {
                    Some(film) => (film_app.game)(&mut app)
                        .renderer
                        .as_ref()
                        .ok_or("the world was not drawn".to_owned())
                        .and_then(|renderer| depth_shot::read(&mut depths, rs, renderer))
                        .and_then(|codes| film.write_depth(&codes)),
                    None => Ok(()),
                };
                if let Err(e) = depth {
                    video_error = Some(e);
                }
                if let Err(e) = &result {
                    if capture {
                        video_error = Some(e.clone());
                    }
                }
                if !shots.is_empty() && WITH_DEPTH.load(Ordering::Relaxed) {
                    let read = (film_app.game)(&mut app).renderer.as_ref().ok_or("the world was not drawn".to_owned()).and_then(|renderer| {
                        let drawn = renderer.drawn_depth().ok_or("the world was not drawn")?.1;
                        Ok((depth_shot::read(&mut depths, rs, renderer)?, drawn))
                    });
                    *DEPTH.lock().unwrap_or_else(|e| e.into_inner()) = Some(read);
                }
                if !shots.is_empty() {
                    let image = result.ok().flatten().unwrap_or_else(|| Arc::new(egui::ColorImage::new([0, 0], Vec::new())));
                    for user_data in shots {
                        events.push(egui::Event::Screenshot {
                            viewport_id: egui::ViewportId::ROOT,
                            user_data,
                            image: image.clone(),
                        });
                    }
                }
                if !recording {
                    staging = None;
                }
            } else {
                // Wall time waiting for this submission, including driver
                // callbacks and queue contention. GPU timestamps measure a
                // different interval and must not be added to this one.
                let _wait = roblox_editor_core::bench::scope("offscreen_gpu_wait");
                let _ = roblox_editor_render::gpu_health::wait(&rs.device);
            }
        } else {
            // No GPU: the harness gets an empty picture (it writes none).
            for user_data in shots {
                events.push(egui::Event::Screenshot {
                    viewport_id: egui::ViewportId::ROOT,
                    user_data,
                    image: Arc::new(egui::ColorImage::new([0, 0], Vec::new())),
                });
            }
        }
        textures_delta.clear();
        if video.is_some() && !playing && wall_start.elapsed() > Duration::from_secs(120) {
            video_error = Some("timed out waiting for Play".into());
        }
        if close || video_error.is_some() {
            app.on_exit();
            drop(heard);
            // The caller ends the process now. A Nexa worker's files are in a
            // private folder its host removes, so nothing is left for the
            // place, scripts and pictures to clean up one by one.
            if roblox_editor_core::offline::enabled() {
                std::mem::forget(app);
            }
            if let Some(e) = video_error {
                eprintln!("video: {e}");
                return 1;
            }
            // (its report lists the place's script errors)
            if let Some(film) = film {
                if let Err(e) = film.finish() {
                    eprintln!("video: {e}");
                    return 1;
                }
                return 0;
            }
            if let Some(encoder) = video {
                // A script error of the game fails the run, but what was filmed is still true.
                if let Err(e) = encoder.finish() {
                    eprintln!("video: {e}");
                    return 1;
                }
                if crate::run_harness::EXIT_CODE.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                    return 1;
                }
            }
            return 0;
        }
        if opts.paced {
            // RunService:setThrottleFramerateEnabled(true): at most APP_THROTTLE_FPS.
            let step = if roblox_editor_engine::runtime::THROTTLE_FRAMERATE.load(std::sync::atomic::Ordering::Relaxed) {
                period.max(Duration::from_secs_f32(1.0 / roblox_editor_core::mech::APP_THROTTLE_FPS))
            } else {
                period
            };
            next += step;
            let skips = skips_wait(&mut app);
            let now = Instant::now();
            if next > now {
                if skips {
                    roblox_editor_core::sim_clock::skip(next - now);
                    next = now;
                } else {
                    std::thread::sleep(next - now);
                }
            } else if now - next > step * 4 {
                // (fell behind: don't run a burst of catch-up frames)
                next = now;
            }
        }
    }
}

/// The interactive window presents in mailbox mode (Settings > Roblox editor >
/// Performance > Presentation, `ROBLOX_EDITOR_PERF_PRESENT=fifo` forces Fifo).
pub fn interactive_mailbox() -> bool {
    roblox_editor_core::roblox_editor_settings::performance_value("present") != "fifo"
}

fn memory_hints(
    backend: egui_wgpu::wgpu::Backend,
    android32: bool,
    android_low_ram: bool,
) -> egui_wgpu::wgpu::MemoryHints {
    use egui_wgpu::wgpu::{Backend, MemoryHints};
    if backend == Backend::Vulkan {
        if android32 {
            // gpu-allocator maps the entire host-visible block. Growing to 32 MiB
            // can exhaust contiguous address space even for a tiny staging write.
            // wgpu 30 takes the two endpoints as min/max, and halves both for host.
            let bytes = roblox_editor_core::mech::ANDROID32_VULKAN_BLOCK_BYTES;
            return MemoryHints::Manual { suballocated_device_memory_block_size: bytes..bytes };
        }
        if android_low_ram {
            // <= 4 GiB 64-bit Android devices share RAM with the GPU; bound
            // suballocation blocks to 16 MiB (8 MiB host-visible) instead of
            // gpu-allocator's 64 MiB default to avoid StagingBelt/texture OOMs.
            let bytes: u64 = 16 << 20;
            return MemoryHints::Manual { suballocated_device_memory_block_size: bytes..bytes };
        }
    }
    MemoryHints::MemoryUsage
}

pub fn wgpu_options(bench_mode: bool) -> egui_wgpu::WgpuConfiguration {
    egui_wgpu::WgpuConfiguration {
        wgpu_setup: {
            let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
            // wgpu's build-config flags turn the Khronos validation layer on
            // in every debug-assertions build (the dev profile): it checked
            // every GPU call on the render thread and tore the device down
            // under it at exit (a SIGSEGV in libVkLayer_khronos_validation
            // while the render thread freed a buffer).
            // Discard HAL labels by default as well: wgpu-hal's GLES backend
            // forwards labels to `glPushDebugGroup`, which SIGSEGVs inside
            // `libGLESv2_adreno.so` (`strlcpy`) on Android Adreno GLES drivers.
            // WGPU_VALIDATION=1 / WGPU_DEBUG=1 still turn them on.
            let base_flags = if std::env::var_os("WGPU_DEBUG").is_some() {
                egui_wgpu::wgpu::InstanceFlags::empty()
            } else {
                egui_wgpu::wgpu::InstanceFlags::DISCARD_HAL_LABELS
            };
            setup.instance_descriptor.flags = base_flags.with_env();
            #[cfg(target_os = "android")]
            if egui_wgpu::wgpu::Backends::from_env().is_none() {
                // Start with a Vulkan-only instance on Android so `create_surface`
                // never registers both Vulkan (`vkCreateAndroidSurfaceKHR`) and
                // EGL (`ANativeWindow_setBuffersGeometry`) on the same
                // `ANativeWindow` (which makes `eglCreateWindowSurface` fail with
                // `BadAlloc`/`BadSurface` if GLES is chosen). `egui_wgpu::winit`
                // cleanly drops the Vulkan surface and falls back to a GL-only
                // instance if Vulkan cannot initialize on a device.
                setup.instance_descriptor.backends = egui_wgpu::wgpu::Backends::VULKAN;
            }
            #[cfg(target_os = "windows")]
            if egui_wgpu::wgpu::Backends::from_env().is_none() {
                // Start with a DX12-only instance on Windows so `wgpu::Instance::new()`
                // never eagerly initializes OpenGL/WGL (whose `wgpu-hal WGL Instance
                // Thread` uses a 256 KiB stack that overflows on Windows 11 with modern
                // OpenGL ICDs / overlay hooks) or broken third-party implicit Vulkan
                // layers. `egui_wgpu::winit` lazily falls back to Vulkan, OpenGL, and
                // finally DX12 WARP when DX12 has no usable hardware GPU.
                setup.instance_descriptor.backends = egui_wgpu::wgpu::Backends::DX12;
            }
            let descriptor = setup.device_descriptor.clone();
            // A real GPU before a software one, a native API before
            // OpenGL (gpu_caps::rank_adapters): on Windows an HD 4600's GL
            // driver before WARP, its only DX12 adapter. The vendored
            // egui-wgpu tries the next one when a device can't be made.
            setup.native_adapter_selector = Some(std::sync::Arc::new(|adapters, surface| {
                let ranked = roblox_editor_render::gpu_caps::rank_adapters(adapters, surface);
                #[cfg(target_os = "android")]
                if egui_wgpu::wgpu::Backends::from_env().is_none() {
                    let mut skipped: Option<(String, &'static str)> = None;
                    for adapter in ranked {
                        let info = adapter.get_info();
                        if let Some(reason) = roblox_editor_render::gpu_caps::android_vulkan_blocklist_reason(&info) {
                            skipped.get_or_insert((info.name, reason));
                            continue;
                        }
                        return Ok(adapter);
                    }
                    if let Some((name, reason)) = skipped {
                        return Err(format!("skipping Vulkan on {name}: {reason}"));
                    }
                    return Err(format!(
                        "no graphics adapter can draw to this window ({} found)",
                        adapters.len()
                    ));
                }
                ranked
                    .into_iter()
                    .next()
                    .ok_or_else(|| format!("no graphics adapter can draw to this window ({} found)", adapters.len()))
            }));
            setup.device_descriptor = std::sync::Arc::new(move |adapter| {
                let mut d = descriptor(adapter);
                // Only what the adapter offers (gpu_caps.rs): unchanged on a
                // capable GPU; OpenGL's 16 texture units, WARP's limits and
                // the like get the renderer's reduced binding set.
                d.required_limits = roblox_editor_render::gpu_caps::required_limits(&adapter.limits());
                // Studio HBAO writes its full-resolution R8 visibility UAV.
                d.required_features |= adapter.features() & egui_wgpu::wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES;
                // The count capability guarantees that ordinary multi-draw
                // is native. Nonzero instance ranges require the separate
                // first-instance feature. Other adapters use ordered draws.
                use egui_wgpu::wgpu::{DownlevelFlags, Features};
                if adapter.features().contains(Features::MULTI_DRAW_INDIRECT_COUNT)
                    && adapter.get_downlevel_capabilities().flags.contains(DownlevelFlags::INDIRECT_EXECUTION)
                {
                    d.required_features |= adapter.features() & Features::INDIRECT_FIRST_INSTANCE;
                }
                let adapter_info = adapter.get_info();
                // Hardware per-fragment depth clamping for sun shadow cascades
                // (prevents giant parts like Baseplate from clipping out of cascade 0).
                // Skipped on PowerVR Rogue / A/B-Series Vulkan drivers where
                // depth clamping on depth-only passes can trigger TBDR faults.
                if !roblox_editor_render::gpu_caps::skip_depth_clip_control(&adapter_info) {
                    d.required_features |= adapter.features() & egui_wgpu::wgpu::Features::DEPTH_CLIP_CONTROL;
                }
                // Texture formats and sampler modes ReShade effects ask for.
                #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
                {
                    d.required_features |= adapter.features() & roblox_editor_render::reshade::WANTED_FEATURES;
                }
                // ROBLOX_EDITOR_GPU_TIMING: timestamp queries (gpu_timing.rs).
                // Skipped on PowerVR Rogue / A/B-Series Vulkan drivers to avoid
                // per-frame query resolves and `"gpu timing read"` map_async
                // readbacks on TBDR drivers.
                if !roblox_editor_render::gpu_caps::skip_timestamp_queries(&adapter_info) {
                    d.required_features |= roblox_editor_render::gpu_timing::features(adapter.features());
                }
                // The driver's pipeline cache, kept between runs (Vulkan;
                // pipeline_cache.rs): a second start skips the shader compiles
                // of its first. Skipped on PowerVR / low-limit Android Vulkan
                // drivers whose pipeline-cache IO crashes on launch.
                if !roblox_editor_render::gpu_caps::skip_pipeline_cache(&adapter_info, &adapter.limits()) {
                    d.required_features |= adapter.features() & egui_wgpu::wgpu::Features::PIPELINE_CACHE;
                }
                // GPU memory in blocks sized for memory use (8-64 MB), not
                // wgpu's default 128-256 MB device blocks: the allocator keeps
                // its last empty block, so a 1440 island settled 2.18-2.19 GB
                // with them and 1.79-1.81 GB with these, with the same frame
                // instructions, GPU time and texture load time (RX 9070,
                // Vulkan; Windows RTX 3070: 1.83-2.09 -> 1.58-1.61 GB).
                // ROBLOX_EDITOR_GPU_MEMORY=performance: wgpu's default blocks.
                if std::env::var("ROBLOX_EDITOR_GPU_MEMORY").ok().as_deref() != Some("performance") {
                    d.memory_hints = memory_hints(
                        adapter_info.backend,
                        cfg!(all(target_os = "android", target_pointer_width = "32")),
                        roblox_editor_render::gpu_caps::android_is_low_ram(),
                    );
                }
                d
            });
            egui_wgpu::WgpuSetup::CreateNew(setup)
        },
        surface: egui_wgpu::SurfaceConfig {
            // No vsync when measuring or driven for captures: a shot waits
            // for a few frames after each camera move.
            present_mode: if bench_mode || std::env::var_os("ROBLOX_EDITOR_CONTROL").is_some() {
                egui_wgpu::wgpu::PresentMode::AutoNoVsync
            } else if interactive_mailbox() {
                // Studio presents without waiting for the refresh (its
                // D3D11 frames run past the display rate with a higher
                // TaskSchedulerTargetFps) and paces them with its own
                // frame cap; composited, so nothing tears. Mailbox is the
                // tear-free equivalent; the vendored egui-wgpu falls back
                // to Fifo on a surface without it, and native_loop.rs
                // paces redraws. FIFO blocked a low-end laptop's main thread on
                // the GPU (a test place 24.6 -> 30.5 fps with mailbox).
                egui_wgpu::wgpu::PresentMode::Mailbox
            } else {
                egui_wgpu::wgpu::PresentMode::AutoVsync
            },
            ..egui_wgpu::SurfaceConfig::LOW_LATENCY
        },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_smaller_frame_keeps_its_proportions() {
        assert_eq!(super::device_size([1920, 1080], 1.0), [1920, 1080]);
        assert_eq!(super::device_size([1920, 1080], 0.5), [960, 540]);
        assert_eq!(super::device_size([0, 1], 0.25), [1, 1]);
    }

    #[test]
    fn only_android32_vulkan_keeps_small_mapped_blocks() {
        use egui_wgpu::wgpu::{Backend, MemoryHints};
        let MemoryHints::Manual { suballocated_device_memory_block_size: block } =
            super::memory_hints(Backend::Vulkan, true, false)
        else {
            panic!("32-bit Android must constrain Vulkan block growth");
        };
        assert_eq!((block.start, block.end), (8 << 20, 8 << 20));
        let MemoryHints::Manual { suballocated_device_memory_block_size: low_ram_block } =
            super::memory_hints(Backend::Vulkan, false, true)
        else {
            panic!("<= 4 GiB 64-bit Android must constrain Vulkan block growth");
        };
        assert_eq!((low_ram_block.start, low_ram_block.end), (16 << 20, 16 << 20));
        assert!(matches!(super::memory_hints(Backend::Gl, true, true), MemoryHints::MemoryUsage));
        assert!(matches!(super::memory_hints(Backend::Vulkan, false, false), MemoryHints::MemoryUsage));
    }

    /// A debug-assertions build (the dev profile, these tests) creates its
    /// GPU instance without the validation layer and debug labels; only
    /// WGPU_VALIDATION / WGPU_DEBUG turn them on.
    #[test]
    fn dev_builds_create_the_gpu_without_validation() {
        if std::env::var_os("WGPU_VALIDATION").is_some() || std::env::var_os("WGPU_DEBUG").is_some() {
            return;
        }
        let egui_wgpu::WgpuSetup::CreateNew(setup) = super::wgpu_options(false).wgpu_setup else {
            panic!("the player creates its own GPU instance");
        };
        let checks = egui_wgpu::wgpu::InstanceFlags::VALIDATION | egui_wgpu::wgpu::InstanceFlags::DEBUG;
        assert!(!setup.instance_descriptor.flags.intersects(checks), "{:?}", setup.instance_descriptor.flags);
        assert!(
            setup
                .instance_descriptor
                .flags
                .contains(egui_wgpu::wgpu::InstanceFlags::DISCARD_HAL_LABELS),
            "HAL labels must be discarded by default to avoid Adreno GLES glPushDebugGroup crashes: {:?}",
            setup.instance_descriptor.flags
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_defaults_to_dx12_without_eager_gl() {
        if egui_wgpu::wgpu::Backends::from_env().is_some() {
            return;
        }
        let egui_wgpu::WgpuSetup::CreateNew(setup) = super::wgpu_options(false).wgpu_setup else {
            panic!("the player creates its own GPU instance");
        };
        assert_eq!(setup.instance_descriptor.backends, egui_wgpu::wgpu::Backends::DX12);
    }
}
