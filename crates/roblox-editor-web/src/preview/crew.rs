//! The player's simulation for a page that may share memory between workers:
//! the build with atomics (scripts/build-nexa-preview.sh), with no viewport.
//! Actors run their parallel phases on the workers in `serve_actors`.
use roblox_editor_engine::runtime;
use wasm_bindgen::prelude::*;

#[path = "page_file.rs"]
mod page_file;
#[path = "simulation.rs"]
mod simulation;

pub fn initialize() {
    roblox_editor_core::offline::enable();
    roblox_editor_engine::audio::set_muted_global(false);
    console_error_panic_hook::set_once();
}

/// How many workers the page reserves for the Actors, before a place loads.
#[wasm_bindgen]
pub fn expect_actor_workers(workers: usize) {
    runtime::expect_actor_workers(workers);
}

/// Keeps a worker of the page for the Actors' parallel phases. Never returns.
#[wasm_bindgen]
pub fn serve_actors() {
    runtime::serve_actors();
}
