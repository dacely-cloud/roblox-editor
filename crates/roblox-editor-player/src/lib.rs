//! Play sessions, the game viewport and the standalone player.

#[cfg(test)]
roblox_editor_core::isolate_tests!();

pub mod account;
pub mod asset_report;
pub mod device_view;
pub mod edit_audio;
mod editor_edits;
pub mod emote_wheel;
pub mod game;
pub mod game_view;
mod grid_mesh;
pub mod keys;
pub mod luau_eval;
#[cfg(not(target_arch = "wasm32"))]
pub mod offscreen;
pub mod pixel_inspect;
pub mod page_quality;
pub mod play;
pub mod preview;
#[cfg(not(target_arch = "wasm32"))]
mod play_link;
#[cfg(not(target_arch = "wasm32"))]
pub mod device_play;
#[cfg(not(target_arch = "wasm32"))]
pub mod play_teleport;
pub mod touch;
pub mod play_control;
mod play_worker;
pub mod sky_work;
mod light_follow;
mod surface_need;
pub mod surface_work;
#[cfg(not(target_arch = "wasm32"))]
mod gamepad;
mod pad_menu;
mod virtual_pad;
#[cfg(not(target_arch = "wasm32"))]
pub mod player_app;
pub mod profiler_counters;
pub mod profiler_overlay;
#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
pub mod reshade;
#[cfg(not(target_arch = "wasm32"))]
pub mod run_harness;

#[cfg(target_arch = "wasm32")]
mod wasm_stubs;
#[cfg(target_arch = "wasm32")]
pub use wasm_stubs::{gamepad, offscreen, play_teleport, player_app, run_harness};
