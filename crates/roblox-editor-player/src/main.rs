#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[global_allocator]
static ALLOC: roblox_editor_core::profiler::alloc::CountingAlloc = roblox_editor_core::profiler::alloc::CountingAlloc;

fn main() -> eframe::Result<()> {
    roblox_editor_core::profiler::alloc::CountingAlloc::mark_installed();
    roblox_editor_player::player_app::run()
}
