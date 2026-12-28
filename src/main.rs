//! Roblox editor's entry point. The program itself is the library (`src/lib.rs`),
//! so `tests/` and `examples/` can use `roblox_editor::…` instead of including
//! source files by path.
//!
//! This file stays a binary on purpose: the attributes below are the ones that
//! describe how the *executable* is presented to the OS.

// Launch as a GUI application on Windows without opening a console window.
// (Here, not in the library: it is the binary the OS starts.)
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

// Counts bytes allocated per profiler scope while the profiler asks for it
// (one atomic load per allocation otherwise).
#[global_allocator]
static ALLOC: roblox_editor_core::profiler::alloc::CountingAlloc = roblox_editor_core::profiler::alloc::CountingAlloc;

#[cfg(any(target_os = "ios", target_os = "android"))]
use roblox_editor_core::ios_dialog as rfd;

fn should_show_startup_dialog() -> bool {
    if std::env::var_os("ROBLOX_EDITOR_NO_DIALOG").is_some() {
        return false;
    }
    let automated = std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--headless"
                | "--no-render"
                | "--selftest"
                | "--bench"
                | "--play-only"
                | "--playtest-only"
                | "--ui-shots"
                | "--fidelity"
                | "--help"
                | "-h"
                | "--version"
                | "-V"
        )
    });
    if automated {
        return false;
    }
    // Windows GUI builds detach stderr (windows_subsystem = "windows"), so
    // always surface startup failures in a dialog; on Unix only when not
    // launched from an interactive terminal.
    cfg!(windows) || !std::io::IsTerminal::is_terminal(&std::io::stderr())
}

fn show_startup_error(error: &eframe::Error) {
    let mut body = format!("Roblox editor could not start:\n\n{error}");
    if let Some(log_path) = roblox_editor_core::diagnostics::path() {
        body.push_str(&format!("\n\nDiagnostic log:\n{}", log_path.display()));
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Roblox editor failed to start")
        .set_description(&body)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

fn main() -> eframe::Result<()> {
    // A host must recognize the offline contract before handing us project data.
    // Keep this probe independent of graphics, preferences and account startup.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--nexa-capabilities") {
        println!("nexa.roblox-editor.v3");
        // Legacy supervisors compare the entire response, so only an explicit
        // format inquiry receives a second line.
        if std::env::var_os("ROBLOX_EDITOR_NEXA_EDIT_FORMATS").is_some_and(|value| value == "1") {
            println!("edit-source-v1");
        }
        return Ok(());
    }
    roblox_editor_core::profiler::alloc::CountingAlloc::mark_installed();
    roblox_editor_core::profiler::set_build(option_env!("ROBLOX_EDITOR_GIT_SHA").unwrap_or(""));
    if roblox_editor_core::offline::enabled() {
        roblox_editor_core::studio_vfs::load_cached_avatar();
    }
    if roblox_editor_core::offline::enabled() && std::env::args_os().any(|arg| arg == "--play-only") {
        roblox_editor_core::studio_vfs::trace_preview_misses();
    }
    let result = roblox_editor::run();
    match &result {
        Ok(()) => log::info!("Roblox editor exited"),
        Err(error) => {
            log::error!("Roblox editor startup or event loop failed: {error}");
            if should_show_startup_dialog() {
                show_startup_error(error);
            }
        }
    }
    result
}
