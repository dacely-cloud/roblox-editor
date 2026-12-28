//! Shared library (`cdylib`) entry point for the Android `.apk` bundle (`tools/android/`).
//!
//! `android-activity`'s `native-activity` backend exports `ANativeActivity_onCreate`,
//! spawns the Rust thread, and calls `android_main(app)`. We initialize the JNI
//! bridge (`roblox_editor_core::android_ffi`), diagnostic logging (teed to both
//! `logcat` and external `Logs/`), and early-release telemetry before handing
//! `app` to `roblox_editor::run_android`.

#![cfg(target_os = "android")]

use std::path::PathBuf;

use android_activity::AndroidApp;

#[global_allocator]
static ALLOC: roblox_editor_core::profiler::alloc::CountingAlloc =
    roblox_editor_core::profiler::alloc::CountingAlloc;

#[no_mangle]
pub fn android_main(app: AndroidApp) {
    roblox_editor_core::profiler::alloc::CountingAlloc::mark_installed();
    roblox_editor_core::profiler::set_build(option_env!("ROBLOX_EDITOR_GIT_SHA").unwrap_or(""));

    let files_dir = app
        .internal_data_path()
        .unwrap_or_else(|| PathBuf::from("/data/local/tmp/roblox-editor"));
    let cache_dir = files_dir
        .parent()
        .map(|p| p.join("cache"))
        .unwrap_or_else(|| files_dir.join("cache"));
    let resource_dir = files_dir.join("resources");

    let _ = std::fs::create_dir_all(&files_dir);
    let _ = std::fs::create_dir_all(&cache_dir);

    // Ensure `HOME` / XDG fallbacks point to app-private writable storage.
    // SAFETY: called once on the single startup thread before worker threads spawn.
    unsafe {
        std::env::set_var("HOME", &files_dir);
        std::env::set_var("TMPDIR", &cache_dir);
    }

    // SAFETY: `vm_as_ptr` and `activity_as_ptr` are valid for the lifetime of `AndroidApp`.
    unsafe {
        roblox_editor_core::android_ffi::init(
            app.vm_as_ptr(),
            app.activity_as_ptr(),
            files_dir,
            cache_dir,
            resource_dir,
        );
    }

    // On Android 11 the x86 ARM translator aborts in vkGetPhysicalDeviceProperties2
    // on VkPhysicalDeviceSubgroupSizeControlProperties (1000225000), before
    // wgpu can return an error. Select GLES in the guest before any GPU probe.
    #[cfg(target_arch = "arm")]
    if std::env::var_os("WGPU_BACKEND").is_none()
        && roblox_editor_core::android_ffi::primary_abi().starts_with("x86")
    {
        // SAFETY: still on the startup thread, before spawning workers as above.
        unsafe { std::env::set_var("WGPU_BACKEND", "gl") };
    }

    // Initialize diagnostics first so `DiagnosticLogger` owns the global logger
    // and tees every record to Android `logcat`, `Android/data/.../files/Logs/`,
    // and early-release auto-telemetry.
    roblox_editor_core::diagnostics::init();
    roblox_editor_core::android_telemetry::init(
        env!("CARGO_PKG_VERSION"),
        option_env!("ROBLOX_EDITOR_GIT_SHA").or(option_env!("ROBLOX_EDITOR_GIT")),
    );
    roblox_editor_core::thermal::init();

    log::info!(
        target: "roblox_editor::android",
        "Starting Roblox editor Android (sid={}, test_loop={})",
        roblox_editor_core::android_telemetry::session_id(),
        roblox_editor_core::android_ffi::is_test_loop(),
    );

    match roblox_editor::run_android(app) {
        Ok(()) => {
            log::info!(target: "roblox_editor::android", "Roblox editor Android exited cleanly");
            roblox_editor_core::android_telemetry::flush_now();
        }
        Err(error) => {
            log::error!(target: "roblox_editor::android", "Roblox editor Android startup or event loop failed: {error}");
            roblox_editor_core::android_telemetry::flush_now();
            let mut body = format!("Roblox editor could not start:\n\n{error}");
            if let Some(log_path) = roblox_editor_core::diagnostics::path() {
                body.push_str(&format!("\n\nDiagnostic log:\n{}", log_path.display()));
            }
            roblox_editor_core::android_ffi::alert("Roblox editor failed to start", &body);
        }
    }
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeMouseCapture(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    action: i32,
    dx: f32,
    dy: f32,
    button_state: i32,
    action_button: i32,
    scroll_x: f32,
    scroll_y: f32,
    abs_x: f32,
    abs_y: f32,
    is_captured: u8,
) {
    roblox_editor::virtual_mouse::on_mouse_capture(
        action,
        dx,
        dy,
        button_state,
        action_button,
        scroll_x,
        scroll_y,
        abs_x,
        abs_y,
        is_captured != 0,
    );
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeHardwareMouseDetected(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    active: u8,
) {
    roblox_editor::virtual_mouse::on_hardware_mouse_detected(active != 0);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativePointerCaptureChanged(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    has_capture: u8,
) {
    roblox_editor::virtual_mouse::on_pointer_capture_changed(has_capture != 0);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeWindowMetrics(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    l: f32,
    t: f32,
    r: f32,
    b: f32,
    ime_h: f32,
) {
    roblox_editor_core::android_ffi::on_window_metrics(l, t, r, b, ime_h);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeInputBlurred(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    roblox_editor_core::android_ffi::on_input_blurred();
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeImeEventsDirty(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    roblox_editor_core::android_ffi::on_ime_events_dirty();
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativePendingOpenDirty(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    roblox_editor_core::android_ffi::on_pending_open_dirty();
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeExportOutcome(
    env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    id: *mut std::ffi::c_void,
    code: i32,
    detail: *mut std::ffi::c_void,
) {
    // SAFETY: the JVM passes this thread's `JNIEnv` and valid local references.
    unsafe { roblox_editor_core::android_ffi::on_export_outcome(env, id, code, detail) };
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeHardwareKeyboardChanged(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    active: u8,
) {
    roblox_editor_core::android_ffi::on_hardware_keyboard_changed(active != 0);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeLowMemory(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    roblox_editor_core::android_ffi::set_low_memory(true);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeHasClipboardText(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    has_text: u8,
) {
    roblox_editor_core::android_ffi::on_has_clipboard_text(has_text != 0);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeThermalStatusChanged(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    status: i32,
) {
    roblox_editor_core::thermal::on_platform_status_changed(status);
}

#[no_mangle]
pub extern "C" fn Java_io_github_rippelz_robloxeditor_RobloxEditorActivity_nativeDisplayRefreshHz(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    hz: f32,
) {
    roblox_editor_core::android_ffi::on_display_refresh_hz(hz);
}
