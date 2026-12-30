//! Entry point for `roblox-editor-web`.
//!
//! On `wasm32`, attaches `eframe::WebRunner` to `<canvas id="roblox_editor_canvas">`.
//! On native targets, starts a matching desktop `eframe` window so
//! `cargo check --workspace` and local UI iteration work seamlessly.

#[cfg(all(target_arch = "wasm32", feature = "preview", not(feature = "editor")))]
#[cfg_attr(target_feature = "atomics", path = "preview/crew.rs")]
mod preview;

#[cfg(target_arch = "wasm32")]
static WASM_MAIN_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = performance, js_name = now)]
    fn perf_now_ms() -> f64;
    #[wasm_bindgen(thread_local_v2, js_namespace = performance, js_name = timeOrigin)]
    static TIME_ORIGIN: f64;
}

#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
pub extern "C" fn roblox_editor_wasi_clock_ns(clock_id: u32) -> u64 {
    if !WASM_MAIN_STARTED.load(std::sync::atomic::Ordering::Relaxed) {
        // Called from C++ static constructors (`__wasm_call_ctors`) before
        // wasm-bindgen's JS runtime is ready; return epoch 0.
        return 0;
    }
    if clock_id == 0 {
        // CLOCK_REALTIME: Unix epoch milliseconds from JS Date.now() -> ns.
        (js_sys::Date::now().max(0.0) * 1_000_000.0) as u64
    } else {
        // CLOCK_MONOTONIC / process clocks: high-res performance.now() -> ns.
        // Each worker counts from its own start, so where several share the
        // memory the clock counts from the epoch (as roblox_editor_core::time does).
        let origin = if cfg!(target_feature = "atomics") { TIME_ORIGIN.with(|t| *t) } else { 0.0 };
        ((origin + perf_now_ms()).max(0.0) * 1_000_000.0) as u64
    }
}

#[cfg(target_arch = "wasm32")]
unsafe extern "C" {
    /// Linker-synthesized C++ static constructor runner (for vendored Luau).
    /// Referencing and invoking this once from `main()` also tells `wasm-ld`
    /// that constructors are managed explicitly, preventing it from wrapping
    /// every wasm export in a `.command_export` thunk that re-runs all C++
    /// constructors & destructors on every JS↔WASM boundary call.
    fn __wasm_call_ctors();
}

/// Detects iOS / iPadOS browsers (including iPadOS Safari in Desktop Mode,
/// which reports `Macintosh` with `maxTouchPoints > 1`). All iOS browsers use WebKit.
#[allow(dead_code)]
fn is_ios_browser(ua: &str, max_touch_points: u32) -> bool {
    ua.contains("iPhone")
        || ua.contains("iPad")
        || ua.contains("iPod")
        || (ua.contains("Macintosh") && max_touch_points > 1)
}

/// Chromium on Windows uses its existing adapter and warns on every
/// requestAdapter with a powerPreference. See https://crbug.com/369219127.
#[cfg(any(test, all(target_arch = "wasm32", any(feature = "editor", not(target_feature = "atomics")))))]
fn chromium_picks_windows_adapter(ua: &str) -> bool {
    ua.contains("Windows NT ") && (ua.contains("Chrome/") || ua.contains("Chromium/"))
}

/// Decides whether `roblox-editor-web` should select the WebGL2 backend up front
/// instead of attempting WebGPU first.
///
/// Defaults to WebGL2 (when available, unless `?webgpu=1` is passed) on:
/// - iOS / iPadOS (all iOS browsers use WebKit): WebKit WebGPU `requestAdapter()` /
///   `requestDevice()` can hang indefinitely in WKWebView / third-party iOS browsers
///   and Safari's WebGPU WGSL→MSL pipeline compilation stalls/OOMs iOS GPUs, while
///   WebGL2 initializes reliably.
/// - Firefox/LibreWolf Linux: Gecko's experimental Wayland/dmabuf WebGPU
///   swapchain currently renders a blank transparent canvas on RADV/Mesa.
/// - Android Chrome (including Android tablets sending a Desktop `X11; Linux` UA
///   with an Adreno/Mali/PowerVR OpenGL ES GPU): uncached Dawn->Vulkan shader
///   compilation stalls Adreno/Mali GPUs and trips Chrome's GPU watchdog.
/// - ChromeOS (CrOS): low-power Chromebook Intel/ARM GPUs stutter on Dawn WebGPU.
/// - Xbox Edge (`SraKmd_*`): Dawn's D3D12 backend fails in the SRA UWP sandbox.
#[allow(dead_code)]
fn should_default_to_webgl2(
    ua: &str,
    max_touch_points: u32,
    is_mobile_gpu_boot: bool,
    is_xbox_boot: bool,
    webgl2_available: bool,
    force_webgl: bool,
    force_webgpu: bool,
) -> bool {
    let firefox_linux = ua.contains("Firefox") && ua.contains("Linux");
    let android = ua.contains("Android");
    let ios = is_ios_browser(ua, max_touch_points);
    let chromeos = ua.contains("CrOS");
    force_webgl
        || ((firefox_linux || android || ios || is_mobile_gpu_boot || chromeos || is_xbox_boot)
            && !force_webgpu
            && webgl2_available)
}

#[cfg(target_arch = "wasm32")]
fn replace_canvas_for_webgl_fallback(
    document: &web_sys::Document,
    old_canvas: &web_sys::HtmlCanvasElement,
) -> Option<web_sys::HtmlCanvasElement> {
    use wasm_bindgen::JsCast as _;
    // Per the HTML Canvas spec, once getContext("webgpu") has been called on a
    // <canvas>, that element is permanently bound to the WebGPU context mode and
    // getContext("webgl2") returns null. Replace the element in-place so the
    // WebGL2 fallback starts with a clean canvas.
    let parent = old_canvas.parent_node()?;
    let fresh = document
        .create_element("canvas")
        .ok()?
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .ok()?;
    fresh.set_id("roblox_editor_canvas");
    if let Some(style) = old_canvas.get_attribute("style") {
        let _ = fresh.set_attribute("style", &style);
    }
    let _ = parent.replace_child(&fresh, old_canvas).ok()?;
    if let Some(win) = web_sys::window() {
        if let Ok(rebind) = js_sys::Reflect::get(&win, &"__rswRebindCanvas".into())
            .and_then(|v| v.dyn_into::<js_sys::Function>())
        {
            let _ = rebind.call1(&wasm_bindgen::JsValue::NULL, &fresh);
        }
    }
    Some(fresh)
}

#[cfg(target_arch = "wasm32")]
fn main() {
    // Every worker of the build with atomics runs `main` on the same memory,
    // the page's first one before the others start.
    if WASM_MAIN_STARTED.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    // Run C++ static constructors (Luau FFlags, libc++, etc.) exactly once,
    // before marking main started so any ctor clock query returns 0 without
    // touching JS imports prematurely.
    unsafe {
        __wasm_call_ctors();
    }
    WASM_MAIN_STARTED.store(true, std::sync::atomic::Ordering::Release);

    #[cfg(feature = "editor")]
    {
        initialize_editor();
        start_web_editor(web_graphics(&page_search()));
    }
    #[cfg(all(feature = "preview", not(feature = "editor")))]
    preview::initialize();
}

#[cfg(all(target_arch = "wasm32", feature = "editor"))]
fn initialize_editor() {
    console_error_panic_hook::set_once();
    // Also surface panics in #loading_overlay (creating one if startup already
    // finished and removed the boot overlay) so panics never leave a silent black canvas.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        prev_hook(info);
        let msg = info.to_string();
        if let Some(win) = web_sys::window() {
            if let Some(doc) = win.document() {
                let overlay = doc.get_element_by_id("loading_overlay").or_else(|| {
                    let div = doc.create_element("div").ok()?;
                    div.set_id("loading_overlay");
                    doc.body()?.append_child(&div).ok()?;
                    Some(div)
                });
                if let Some(overlay) = overlay {
                    let is_gpu_loss = msg.contains("GPU device lost") || msg.contains("WebGPU");
                    let actions_html = if is_gpu_loss {
                        "<div class=\"error-actions\">\
                           <a class=\"error-btn\" id=\"rsw_reload_webgl\">Reload with WebGL2</a>\
                           <a class=\"error-btn secondary\" id=\"rsw_reload_page\">Reload</a>\
                         </div>"
                    } else {
                        ""
                    };
                    overlay.set_inner_html(&format!(
                        "<div class=\"error-box\"><h2>Roblox editor Web encountered an error</h2><pre></pre>{actions_html}</div>"
                    ));
                    if let Some(pre) = overlay.query_selector("pre").ok().flatten() {
                        pre.set_text_content(Some(&msg));
                    }
                    if is_gpu_loss {
                        let loc = win.location();
                        let path = loc.pathname().unwrap_or_default();
                        let raw_search = loc.search().unwrap_or_default();
                        let hash = loc.hash().unwrap_or_default();
                        let mut params: Vec<&str> = raw_search
                            .trim_start_matches('?')
                            .split('&')
                            .filter(|p| {
                                !p.is_empty()
                                    && *p != "webgpu=1"
                                    && *p != "backend=webgpu"
                                    && *p != "webgl=1"
                                    && *p != "backend=webgl"
                            })
                            .collect();
                        params.push("webgl=1");
                        let webgl_url = format!("{path}?{}{hash}", params.join("&"));
                        if let Some(btn) = overlay.query_selector("#rsw_reload_webgl").ok().flatten() {
                            let _ = btn.set_attribute("href", &webgl_url);
                        }
                        if let Some(btn) = overlay.query_selector("#rsw_reload_page").ok().flatten() {
                            let href = loc.href().unwrap_or_else(|_| format!("{path}{raw_search}{hash}"));
                            let _ = btn.set_attribute("href", &href);
                        }
                    }
                }
            }
        }
    }));
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    roblox_editor_core::log::record_boot(
        env!("CARGO_PKG_VERSION"),
        option_env!("ROBLOX_EDITOR_GIT_SHA").or(option_env!("ROBLOX_EDITOR_GIT")),
        "web",
        std::env::consts::ARCH,
    );
}

/// The page's query string. A worker has none of its own and is told its page's.
#[cfg(all(target_arch = "wasm32", any(feature = "editor", not(target_feature = "atomics"))))]
fn page_search() -> String {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default()
}

/// Whether this page or worker can draw with WebGL2.
#[cfg(all(target_arch = "wasm32", any(feature = "editor", not(target_feature = "atomics"))))]
fn webgl2_context_available() -> bool {
    use wasm_bindgen::JsCast as _;
    match web_sys::window().and_then(|w| w.document()) {
        Some(document) => document
            .create_element("canvas")
            .ok()
            .and_then(|el| el.dyn_into::<web_sys::HtmlCanvasElement>().ok())
            .and_then(|c| c.get_context("webgl2").ok().flatten())
            .is_some(),
        None => web_sys::OffscreenCanvas::new(1, 1)
            .ok()
            .and_then(|c| c.get_context("webgl2").ok().flatten())
            .is_some(),
    }
}

#[cfg(all(target_arch = "wasm32", any(feature = "editor", not(target_feature = "atomics"))))]
struct WebGraphics {
    selected_gl: bool,
    omit_power_preference: bool,
    is_ios_boot: bool,
    is_xbox_boot: bool,
    is_mobile_gpu_boot: bool,
    fallback: bool,
    max_tex_override: Option<u32>,
}

#[cfg(all(target_arch = "wasm32", any(feature = "editor", not(target_feature = "atomics"))))]
fn web_graphics(search_str: &str) -> WebGraphics {
    use wasm_bindgen::JsCast as _;
    if search_str.trim_start_matches('?').split('&').any(|p| p == "perf=1" || p == "perf=true") {
        roblox_editor_core::load_trace::set_web_perf(true);
    }
    // ?quality=N: draw at graphics quality N (1..=21), graphics_quality.rs.
    if let Some(level) = search_str
        .trim_start_matches('?')
        .split('&')
        .find_map(|pair| pair.strip_prefix("quality="))
        .and_then(roblox_editor_core::graphics_quality::parse)
    {
        roblox_editor_core::graphics_quality::set(Some(level));
    }
    let is_mobile_boot = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"__rswIsMobile".into()).ok())
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call0(&wasm_bindgen::JsValue::NULL).ok())
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let is_xbox_boot = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"__rswIsXbox".into()).ok())
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call0(&wasm_bindgen::JsValue::NULL).ok())
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let ua = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w.navigator(), &"userAgent".into()).ok())
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let max_touch_points = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w.navigator(), &"maxTouchPoints".into()).ok())
        .and_then(|v| v.as_f64())
        .map(|n| n.max(0.0) as u32)
        .unwrap_or(0);
    let is_ios_boot = is_ios_browser(&ua, max_touch_points);
    let webgl_renderer = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"__rswWebGlRenderer".into()).ok())
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call0(&wasm_bindgen::JsValue::NULL).ok())
        .and_then(|v| v.as_string());
    let is_mobile_gpu_boot = web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"__rswIsMobileGpu".into()).ok())
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call0(&wasm_bindgen::JsValue::NULL).ok())
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| {
            webgl_renderer
                .as_deref()
                .is_some_and(|r| roblox_editor_render::gpu_caps::is_mobile_gpu_renderer(r, &ua))
        });
    roblox_editor_render::gpu_caps::set_web_constrained_gpu(is_mobile_gpu_boot || is_xbox_boot || is_ios_boot);
    let max_tex_override: Option<u32> = search_str
        .trim_start_matches('?')
        .split('&')
        .find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (k == "max_tex").then(|| v.parse::<u32>().ok()).flatten()
        })
        .or_else(|| {
            Some(if is_mobile_boot || is_ios_boot || is_xbox_boot || is_mobile_gpu_boot {
                2048
            } else {
                4096
            })
        });
    let query_params: Vec<&str> = search_str.trim_start_matches('?').split('&').collect();
    let force_webgl = query_params.iter().any(|p| *p == "webgl=1" || *p == "backend=webgl");
    let force_webgpu = query_params.iter().any(|p| *p == "webgpu=1" || *p == "backend=webgpu");
    let webgl2_available = webgl_renderer
        .as_deref()
        .map(|s| !s.is_empty() && s != "none")
        .unwrap_or_else(webgl2_context_available);
    let selected_gl = should_default_to_webgl2(
        &ua,
        max_touch_points,
        is_mobile_gpu_boot,
        is_xbox_boot,
        webgl2_available,
        force_webgl,
        force_webgpu,
    );
    if selected_gl {
        log::info!(
            "Selecting WebGL2 backend (ios={is_ios_boot}, mobile_gpu={is_mobile_gpu_boot}, xbox={is_xbox_boot}, force_webgl={force_webgl})"
        );
    }
    WebGraphics {
        selected_gl,
        omit_power_preference: chromium_picks_windows_adapter(&ua),
        is_ios_boot,
        is_xbox_boot,
        is_mobile_gpu_boot,
        fallback: !selected_gl && !force_webgpu && webgl2_available,
        max_tex_override,
    }
}

#[cfg(all(target_arch = "wasm32", any(feature = "editor", not(target_feature = "atomics"))))]
impl WebGraphics {
    fn options(&self, use_gl: bool) -> eframe::WebOptions {
        use wasm_bindgen::JsCast as _;
        let max_tex_override = self.max_tex_override;
        let mut opts = eframe::WebOptions::default();
        if let egui_wgpu::WgpuSetup::CreateNew(ref mut create_new) = opts.wgpu_options.wgpu_setup {
            if use_gl {
                create_new.instance_descriptor.backends = egui_wgpu::wgpu::Backends::GL;
            } else if self.omit_power_preference {
                // wgpu omits the optional WebGPU field for this value.
                create_new.power_preference = egui_wgpu::wgpu::PowerPreference::None;
            }
            create_new.device_descriptor = std::sync::Arc::new(move |adapter| {
                let mut required_limits = roblox_editor_render::gpu_caps::required_limits(&adapter.limits());
                if let Some(cap) = max_tex_override {
                    required_limits.max_texture_dimension_2d =
                        required_limits.max_texture_dimension_2d.min(cap.max(256));
                }
                // Inform index.html's ResizeObserver/DPR cap of the adapter's exact
                // max_texture_dimension_2d (e.g. 2048 under Firefox/LibreWolf RFP)
                // before eframe observes the canvas and configures the wgpu Surface.
                let surface_cap = required_limits.max_texture_dimension_2d;
                if let Some(win) = web_sys::window() {
                    if let Ok(func) = js_sys::Reflect::get(&win, &"__rswSetMaxSurfaceDim".into())
                        .and_then(|v| v.dyn_into::<js_sys::Function>())
                    {
                        let _ = func.call1(
                            &wasm_bindgen::JsValue::NULL,
                            &wasm_bindgen::JsValue::from(surface_cap),
                        );
                    }
                }
                egui_wgpu::wgpu::DeviceDescriptor {
                    label: Some("roblox-editor-web wgpu device"),
                    required_features: adapter.features()
                        & (egui_wgpu::wgpu::Features::DEPTH_CLIP_CONTROL
                            | egui_wgpu::wgpu::Features::TIMESTAMP_QUERY
                            | egui_wgpu::wgpu::Features::TEXTURE_COMPRESSION_BC),
                    required_limits,
                    ..Default::default()
                }
            });
        }
        opts
    }
}

#[cfg(all(target_arch = "wasm32", feature = "editor"))]
fn start_web_editor(graphics: WebGraphics) {
    use wasm_bindgen::JsCast as _;
    let WebGraphics { selected_gl, is_ios_boot, is_xbox_boot, is_mobile_gpu_boot, .. } = graphics;
    let web_options = graphics.options(selected_gl);
    wasm_bindgen_futures::spawn_local(async move {
        let document = web_sys::window()
            .expect("no browser window")
            .document()
            .expect("no browser document");

        if let Some(sub) = document.query_selector("#loading_overlay .subtitle").ok().flatten() {
            sub.set_text_content(Some("Loading Roblox Studio assets…"));
        }
        let mut use_cdn_packs = false;
        match roblox_editor_core::studio_vfs::fetch_url_bytes("./studio-boot.pack.gz").await {
            Ok(bytes) => match roblox_editor_core::studio_vfs::install_bundle(&bytes) {
                Ok(n) => log::info!("Loaded Studio asset bundle ({n} files)"),
                Err(e) => log::warn!("Studio asset bundle unpack failed: {e}"),
            },
            Err(e) => {
                log::info!("Local studio-boot.pack.gz unavailable ({e}); fetching Studio content from Roblox CDN…");
                use_cdn_packs = true;
                if let Some(sub) = document.query_selector("#loading_overlay .subtitle").ok().flatten() {
                    sub.set_text_content(Some("Downloading Roblox Studio assets from CDN…"));
                }
                match roblox_editor_core::studio_vfs::cdn::load_boot_from_cdn().await {
                    Ok(n) => log::info!("Loaded Studio boot assets from Roblox CDN ({n} files)"),
                    Err(cdn_err) => log::warn!("Roblox CDN Studio boot fetch failed: {cdn_err}"),
                }
            }
        }
        if let Some(sub) = document.query_selector("#loading_overlay .subtitle").ok().flatten() {
            sub.set_text_content(Some(if selected_gl {
                "Initializing WebGL2…"
            } else {
                "Initializing WebGPU / WebGL2…"
            }));
        }

        let canvas = document
            .get_element_by_id("roblox_editor_canvas")
            .expect("failed to find #roblox_editor_canvas")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("#roblox_editor_canvas is not an HtmlCanvasElement");

        roblox_editor::studio_settings::init(true);
        roblox_editor_core::roblox_editor_settings::init(true);
        let search = web_sys::window()
            .and_then(|w| w.location().search().ok())
            .unwrap_or_default();
        let open_demo = search.contains("place=castle") || search.contains("place=demo");
        // On mobile browsers (e.g. iPhone Safari with a strict ~1 GB
        // WebContent Jetsam memory limit) and Xbox Edge (SRA UWP sandbox),
        // skip auto-loading the 41 MB extra pack and 17 MB CoreGui patch
        // unless `?extra=1` / `?core=1` is passed.
        let is_mobile = web_sys::window()
            .and_then(|w| js_sys::Reflect::get(&w, &"__rswIsMobile".into()).ok())
            .and_then(|v| v.dyn_into::<js_sys::Function>().ok())
            .and_then(|f| f.call0(&wasm_bindgen::JsValue::NULL).ok())
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let is_constrained = is_mobile || is_ios_boot || is_xbox_boot || is_mobile_gpu_boot;
        let force_extra = search.contains("extra=1");
        let skip_extra = search.contains("noextra=1") || search.contains("extra=0");
        let force_core = search.contains("core=1");
        let will_load_extra = (!is_constrained || force_extra) && !skip_extra;
        let will_load_core = (!is_constrained || force_core) && !search.contains("nocore=1");
        // Mark background packs as in-flight BEFORE starting eframe so frame 1
        // treats not-yet-loaded `rbxasset://` textures/sounds as Pending instead
        // of permanently caching them as failed.
        if will_load_extra {
            roblox_editor_core::studio_vfs::begin_bg_load();
        }
        if will_load_core {
            roblox_editor_core::studio_vfs::begin_bg_load();
        }

        let first_result = eframe::WebRunner::new()
            .start(
                canvas.clone(),
                web_options,
                Box::new(move |cc| Ok(Box::new(roblox_editor::app::RobloxEditorApp::new_web(cc, open_demo)))),
            )
            .await;

        // If WebGPU startup failed (e.g. requestDevice rejected/timed out or
        // surface configuration failed) and WebGL2 is available, replace the
        // canvas (resetting its HTML context mode) and fall back to WebGL2.
        let start_result = match first_result {
            Ok(()) => Ok(()),
            Err(webgpu_err) if graphics.fallback => {
                log::warn!(
                    "WebGPU startup failed ({webgpu_err:?}); falling back to WebGL2 on a fresh canvas"
                );
                if let Some(sub) = document.query_selector("#loading_overlay .subtitle").ok().flatten() {
                    sub.set_text_content(Some("WebGPU unavailable — falling back to WebGL2…"));
                }
                if let Some(fresh_canvas) = replace_canvas_for_webgl_fallback(&document, &canvas) {
                    eframe::WebRunner::new()
                        .start(
                            fresh_canvas,
                            graphics.options(true),
                            Box::new(move |cc| {
                                Ok(Box::new(roblox_editor::app::RobloxEditorApp::new_web(cc, open_demo)))
                            }),
                        )
                        .await
                } else {
                    Err(webgpu_err)
                }
            }
            Err(err) => Err(err),
        };

        match start_result {
            Ok(()) => {
                if let Some(win) = web_sys::window() {
                    if let Ok(clear_wd) = js_sys::Reflect::get(&win, &"__rswClearBootWatchdog".into())
                        .and_then(|v| v.dyn_into::<js_sys::Function>())
                    {
                        let _ = clear_wd.call0(&wasm_bindgen::JsValue::NULL);
                    }
                }
                if let Some(loading) = document.get_element_by_id("loading_overlay") {
                    loading.remove();
                }
                if will_load_extra {
                    // Stream the remaining Studio assets (extra fonts, water normals,
                    // volumetric clouds, R15/R6 avatar rigs & animations, PlayerScripts,
                    // sounds, UI textures) silently in the background once interactive.
                    wasm_bindgen_futures::spawn_local(async move {
                        let loaded_local = if !use_cdn_packs {
                            match roblox_editor_core::studio_vfs::fetch_url_bytes("./studio-extra.pack.gz").await {
                                Ok(bytes) => match roblox_editor_core::studio_vfs::install_bundle(&bytes) {
                                    Ok(n) => {
                                        log::info!("Loaded extra Studio assets in background ({n} files)");
                                        true
                                    }
                                    Err(e) => {
                                        log::warn!("Extra Studio asset unpack failed: {e}");
                                        false
                                    }
                                },
                                Err(e) => {
                                    log::info!("Local studio-extra.pack.gz unavailable ({e}); falling back to Roblox CDN");
                                    false
                                }
                            }
                        } else {
                            false
                        };
                        if !loaded_local {
                            match roblox_editor_core::studio_vfs::cdn::load_extra_from_cdn().await {
                                Ok(n) => log::info!("Loaded extra Studio assets from Roblox CDN ({n} files)"),
                                Err(e) => log::warn!("Extra Studio CDN fetch failed: {e}"),
                            }
                        }
                        roblox_editor_core::studio_vfs::end_bg_load();
                    });
                } else if is_xbox_boot {
                    log::info!("xbox_ctx: skipped 41MB studio-extra preload to stay responsive in Xbox Edge SRA sandbox (pass ?extra=1 to opt in)");
                } else if is_mobile_gpu_boot && !is_mobile {
                    log::info!("mobile_gpu: skipped 41MB studio-extra preload on constrained mobile GPU (pass ?extra=1 to opt in)");
                } else {
                    log::info!("mobile_ctx: skipped 41MB studio-extra preload to stay under iOS Safari memory limit");
                }
                // Load Roblox's real CoreGui UI sprites + DataModelPatch.rbxm sequentially
                // in the background on desktop so Play Mode runs the real latest Roblox Chrome
                // Unibar, ExperienceChat, SettingsHub Pause Menu, PlayerList Leaderboard, and
                // Backpack without overlapping their peak WASM allocations at boot.
                // On mobile browsers, skip by default (decoding the 17 MB DataModelPatch.rbxm
                // on Play stalls single-threaded mobile WASM for 30+ seconds and trips Android
                // WebGPU device-lost / iOS Jetsam OOM kills; Roblox editor's built-in CoreGui runs
                // instantaneously instead). Pass `?core=1` on mobile to opt back in.
                if will_load_core {
                    wasm_bindgen_futures::spawn_local(async move {
                        let loaded_local_ui = if !use_cdn_packs {
                            match roblox_editor_core::studio_vfs::fetch_url_bytes("./studio-coreui.pack.gz").await {
                                Ok(bytes) => {
                                    let res = roblox_editor_core::studio_vfs::install_bundle(&bytes);
                                    drop(bytes);
                                    match res {
                                        Ok(n) => {
                                            log::info!("Loaded CoreGui UI sprites ({n} files)");
                                            true
                                        }
                                        Err(e) => {
                                            log::warn!("CoreGui UI sprites unpack failed: {e}");
                                            false
                                        }
                                    }
                                }
                                Err(_) => false,
                            }
                        } else {
                            false
                        };
                        if !loaded_local_ui {
                            match roblox_editor_core::studio_vfs::cdn::load_coreui_from_cdn().await {
                                Ok(n) => log::info!("Loaded CoreGui UI sprites from Roblox CDN ({n} files)"),
                                Err(e) => log::warn!("CoreGui UI sprites CDN fetch failed: {e}"),
                            }
                        }
                        roblox_editor_core::studio_vfs::end_bg_load();
                        let pre = web_sys::window().and_then(|w| {
                            let p = js_sys::Reflect::get(&w, &"__rswCorePatch".into())
                                .ok()
                                .and_then(|v| v.dyn_into::<js_sys::Promise>().ok());
                            if p.is_some() {
                                let _ = js_sys::Reflect::delete_property(&w, &"__rswCorePatch".into());
                            }
                            p
                        });
                        let bytes_res = if !use_cdn_packs {
                            if let Some(promise) = pre {
                                match wasm_bindgen_futures::JsFuture::from(promise).await {
                                    Ok(val) if !val.is_null() && !val.is_undefined() => {
                                        let arr = js_sys::Uint8Array::new(&val);
                                        let mut buf = vec![0u8; arr.length() as usize];
                                        arr.copy_to(&mut buf);
                                        Ok(buf)
                                    }
                                    _ => roblox_editor_core::studio_vfs::fetch_url_bytes("./DataModelPatch.rbxm").await,
                                }
                            } else {
                                roblox_editor_core::studio_vfs::fetch_url_bytes("./DataModelPatch.rbxm").await
                            }
                        } else {
                            Err("static CDN mode".to_string())
                        };
                        let bytes_res = match bytes_res {
                            Ok(bytes) => Ok(bytes),
                            Err(_) => roblox_editor_core::studio_vfs::cdn::load_core_patch_from_cdn().await,
                        };
                        match bytes_res {
                            Ok(bytes) => {
                                let mb = bytes.len() / (1024 * 1024);
                                roblox_editor_core::studio_vfs::set_core_patch(bytes);
                                log::info!("Loaded DataModelPatch.rbxm ({mb} MB) — real Roblox CoreScripts ready for Play");
                            }
                            Err(e) => log::warn!("DataModelPatch.rbxm fetch failed: {e}"),
                        }
                    });
                } else if is_xbox_boot {
                    log::info!("xbox_ctx: skipped CoreGui DataModelPatch.rbxm on Xbox Edge (using lightweight built-in CoreGui; pass ?core=1 to opt in)");
                } else if is_mobile_gpu_boot && !is_mobile {
                    log::info!("mobile_gpu: skipped CoreGui DataModelPatch.rbxm on constrained mobile GPU (using lightweight built-in CoreGui; pass ?core=1 to opt in)");
                } else if is_mobile {
                    log::info!("mobile_ctx: skipped CoreGui DataModelPatch.rbxm on mobile (using lightweight built-in CoreGui; pass ?core=1 to opt in)");
                }
            }
            Err(err) => {
                if let Some(win) = web_sys::window() {
                    if let Ok(clear_wd) = js_sys::Reflect::get(&win, &"__rswClearBootWatchdog".into())
                        .and_then(|v| v.dyn_into::<js_sys::Function>())
                    {
                        let _ = clear_wd.call0(&wasm_bindgen::JsValue::NULL);
                    }
                }
                if will_load_extra {
                    roblox_editor_core::studio_vfs::end_bg_load();
                }
                if will_load_core {
                    roblox_editor_core::studio_vfs::end_bg_load();
                }
                let probe = document
                    .create_element("canvas")
                    .ok()
                    .and_then(|el| el.dyn_into::<web_sys::HtmlCanvasElement>().ok());
                let webgl2_ok = probe
                    .as_ref()
                    .and_then(|c| c.get_context("webgl2").ok().flatten())
                    .is_some();
                let webgpu_present = web_sys::window()
                    .and_then(|w| js_sys::Reflect::get(&w.navigator(), &"gpu".into()).ok())
                    .is_some_and(|v| !v.is_undefined() && !v.is_null());
                let secure = web_sys::window()
                    .map(|w| w.is_secure_context())
                    .unwrap_or(false);
                log::error!(
                    "Failed to start Roblox editor Web (secureContext={secure}, navigator.gpu={webgpu_present}, webgl2={webgl2_ok}): {err:?}"
                );
                if let Some(loading) = document.get_element_by_id("loading_overlay") {
                    let hint = if !webgl2_ok && !webgpu_present {
                        "<p><strong>WebGPU and WebGL2 are both unavailable in this browser.</strong></p>\
                         <ul>\
                           <li>In <strong>LibreWolf</strong>: Settings → LibreWolf → enable <em>WebGL</em> (or set <code>webgl.disabled = false</code> in <code>about:config</code>).</li>\
                           <li>In <strong>Firefox</strong>: check <code>about:support</code> → Graphics, ensure <code>webgl.disabled</code> is <code>false</code>.</li>\
                           <li>In <strong>Chromium / Chrome / Edge / Brave</strong>: enable Hardware / Graphics Acceleration in Settings, or enable <code>chrome://flags/#enable-unsafe-webgpu</code>.</li>\
                         </ul>"
                    } else if !webgl2_ok {
                        "<p><strong>WebGL2 context creation failed</strong> (WebGPU adapter was unavailable and WebGL2 returned null). Check browser GPU / hardware acceleration settings.</p>"
                    } else {
                        ""
                    };
                    let ios_btn = if is_ios_boot {
                        "<a class=\"error-btn secondary\" href=\"/mobile\">Native iOS App</a>"
                    } else {
                        ""
                    };
                    loading.set_inner_html(&format!(
                        "<div class=\"error-box\">\
                           <h2>Failed to start Roblox editor Web</h2>\
                           {hint}\
                           <p style=\"font-size:12px;opacity:.85\">Diagnostics: secureContext={secure}, navigator.gpu={webgpu_present}, webgl2={webgl2_ok}, ios={is_ios_boot}</p>\
                           <pre></pre>\
                           <div class=\"error-actions\">\
                             <a class=\"error-btn\" href=\"?webgl=1\">Reload with WebGL2</a>\
                             <a class=\"error-btn secondary\" href=\"javascript:location.reload()\">Reload</a>\
                             {ios_btn}\
                           </div>\
                         </div>"
                    ));
                    if let Some(pre) = loading.query_selector("pre").ok().flatten() {
                        pre.set_text_content(Some(&format!("{err:?}")));
                    }
                }
            }
        }
    });
}

#[cfg(all(not(target_arch = "wasm32"), feature = "editor"))]
fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Roblox editor Web (Native Preview)")
            .with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Roblox editor Web",
        options,
        Box::new(|cc| Ok(Box::new(roblox_editor_web::WebShellApp::new(cc)))),
    )
}

#[cfg(all(not(target_arch = "wasm32"), not(feature = "editor")))]
fn main() {
    eprintln!("The embedded preview requires wasm32-unknown-unknown.");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_windows_chromium_omits_the_webgpu_power_hint() {
        let chrome = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/156.0.0.0 Safari/537.36";
        assert!(chromium_picks_windows_adapter(chrome));
        assert!(chromium_picks_windows_adapter(&format!("{chrome} Edg/156.0.0.0")));
        assert!(chromium_picks_windows_adapter("Windows NT 10.0 Chromium/156.0.0.0"));
        for ua in [
            "Windows NT 10.0; Win64; x64; rv:155.0 Firefox/155.0",
            "Macintosh; Intel Mac OS X 10_15_7 Chrome/156.0.0.0",
            "X11; Linux x86_64 Chromium/156.0.0.0",
            "Linux; Android 10 Chrome/156.0.0.0 Mobile",
            "",
        ] {
            assert!(!chromium_picks_windows_adapter(ua), "{ua}");
        }
    }

    #[test]
    fn ios_and_ipados_browsers_default_to_webgl2_unless_webgpu_forced() {
        let iphone_safari = "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Mobile/15E148 Safari/604.1";
        let iphone_chrome = "Mozilla/5.0 (iPhone; CPU iPhone OS 26_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/136.0.0.0 Mobile/15E148 Safari/604.1";
        let ipados_desktop_ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
        let macos_desktop_ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

        assert!(should_default_to_webgl2(iphone_safari, 5, false, false, true, false, false));
        assert!(should_default_to_webgl2(iphone_chrome, 5, false, false, true, false, false));
        // iPadOS Desktop Mode sends Macintosh UA with maxTouchPoints > 1.
        assert!(should_default_to_webgl2(ipados_desktop_ua, 5, false, false, true, false, false));
        // Real macOS desktop has maxTouchPoints == 0 and keeps WebGPU default.
        assert!(!should_default_to_webgl2(macos_desktop_ua, 0, false, false, true, false, false));
        // Explicit ?webgpu=1 opts back in even on iOS.
        assert!(!should_default_to_webgl2(iphone_safari, 5, false, false, true, false, true));
        // If WebGL2 is unavailable, do not force GL unless ?webgl=1 was requested.
        assert!(!should_default_to_webgl2(iphone_safari, 5, false, false, false, false, false));
        assert!(should_default_to_webgl2(macos_desktop_ua, 0, false, false, false, true, false));
    }
}
