//! Static library entry point for the iOS `.ipa` bundle (`tools/ios/`).
//!
//! `tools/ios/Sources/main.m` calls `roblox_editor_ios_main()` directly before
//! `UIApplicationMain`; `winit 0.30` then invokes `UIApplicationMain` inside
//! `EventLoop::run_app`.

#![cfg(target_os = "ios")]

use std::ffi::c_int;

#[global_allocator]
static ALLOC: roblox_editor_core::profiler::alloc::CountingAlloc =
    roblox_editor_core::profiler::alloc::CountingAlloc;

#[no_mangle]
pub extern "C" fn roblox_editor_ios_main() -> c_int {
    roblox_editor_core::profiler::alloc::CountingAlloc::mark_installed();
    roblox_editor_core::profiler::set_build(option_env!("ROBLOX_EDITOR_GIT_SHA").unwrap_or(""));
    roblox_editor_core::diagnostics::init();
    roblox_editor_core::android_telemetry::init(
        env!("CARGO_PKG_VERSION"),
        option_env!("ROBLOX_EDITOR_GIT_SHA").or(option_env!("ROBLOX_EDITOR_GIT")),
    );
    roblox_editor_core::thermal::init();
    log::info!(
        target: "roblox_editor::ios",
        "Starting Roblox editor iOS (sid={})",
        roblox_editor_core::android_telemetry::session_id(),
    );
    match roblox_editor::run() {
        Ok(()) => {
            log::info!(target: "roblox_editor::ios", "Roblox editor iOS exited cleanly");
            roblox_editor_core::android_telemetry::flush_now();
            0
        }
        Err(error) => {
            log::error!(target: "roblox_editor::ios", "Roblox editor iOS startup or event loop failed: {error}");
            roblox_editor_core::android_telemetry::flush_now();
            let mut body = format!("Roblox editor could not start:\n\n{error}");
            if let Some(log_path) = roblox_editor_core::diagnostics::path() {
                body.push_str(&format!("\n\nDiagnostic log:\n{}", log_path.display()));
            }
            roblox_editor_core::ios_ffi::alert("Roblox editor failed to start", &body);
            1
        }
    }
}
