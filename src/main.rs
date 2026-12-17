//! rustudio's entry point. The program itself is the library (`src/lib.rs`),
//! so `tests/` and `examples/` can use `rustudio::…` instead of including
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
static ALLOC: rustudio_core::profiler::alloc::CountingAlloc = rustudio_core::profiler::alloc::CountingAlloc;

#[cfg(any(target_os = "ios", target_os = "android"))]
use rustudio_core::ios_dialog as rfd;

fn should_show_startup_dialog() -> bool {
    if std::env::var_os("RUSTUDIO_NO_DIALOG").is_some() {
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
    let mut body = format!("Rustudio could not start:\n\n{error}");
    if let Some(log_path) = rustudio_core::diagnostics::path() {
        body.push_str(&format!("\n\nDiagnostic log:\n{}", log_path.display()));
    }
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Rustudio failed to start")
        .set_description(&body)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

/// Nexa names this worker's settings with the neutral `ROBLOX_EDITOR_` prefix
/// (`ROBLOX_EDITOR_OFFLINE` for `RUSTUDIO_OFFLINE`). Copy each one to the
/// program's own name before anything reads the environment; a setting given
/// under the program's own name wins.
fn adopt_neutral_environment() {
    for (key, value) in std::env::vars_os() {
        let Some(name) = key.to_str().and_then(|k| k.strip_prefix("ROBLOX_EDITOR_")) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let own = format!("RUSTUDIO_{name}");
        if std::env::var_os(&own).is_none() {
            std::env::set_var(own, value);
        }
    }
}

fn main() -> eframe::Result<()> {
    // A host must recognize the offline contract before handing us project data.
    // Keep this probe independent of graphics, preferences and account startup.
    // The second line is the program's own name, which a host can keep out of
    // what it shows when it presents the worker under another name.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "--nexa-capabilities") {
        println!("nexa.roblox-editor.v3");
        println!("{}", env!("CARGO_PKG_NAME"));
        return Ok(());
    }
    adopt_neutral_environment();
    rustudio_core::profiler::alloc::CountingAlloc::mark_installed();
    rustudio_core::profiler::set_build(option_env!("RUSTUDIO_GIT_SHA").unwrap_or(""));
    if rustudio_core::offline::enabled() {
        rustudio_core::studio_vfs::load_cached_avatar();
    }
    if rustudio_core::offline::enabled() && std::env::args_os().any(|arg| arg == "--play-only") {
        rustudio_core::studio_vfs::trace_preview_misses();
    }
    let result = rustudio::run();
    match &result {
        Ok(()) => log::info!("Rustudio exited"),
        Err(error) => {
            log::error!("Rustudio startup or event loop failed: {error}");
            if should_show_startup_dialog() {
                show_startup_error(error);
            }
        }
    }
    result
}
