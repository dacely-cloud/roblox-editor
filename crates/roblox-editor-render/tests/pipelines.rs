//! Every pipeline the app compiles in the background at startup, for both
//! sample counts, on this machine's GPU or its software adapter. The other
//! tests compile only what they draw. Its own test binary: a unit test that
//! reports the GPU out of memory would stop the compiling early.

use egui_wgpu::wgpu;

#[test]
fn every_prebuilt_pipeline_compiles() {
    // OpenGL never prebuilds. (No debug flags: on DX12, FXC then optimizes
    // as in release builds; see dx12.rs.)
    let Some((_instance, adapter)) = roblox_editor_render::gpu_caps::test_adapter(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::PRIMARY,
        flags: wgpu::InstanceFlags::empty(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    }) else {
        eprintln!("no GPU adapter here: skipped");
        return;
    };
    roblox_editor_render::render::gpu_check::prebuild_every_pipeline(&adapter);
}
