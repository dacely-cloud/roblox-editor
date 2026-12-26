//! Test every pass on DX12. The default test uses WARP and the hardware
//! run requires a DX12 graphics card. Use a separate binary. On an RTX 3070 a D3D12
//! device made in a process that has already made and dropped another
//! backend's device came back "Parent device is lost".

#![cfg(target_os = "windows")]

use egui_wgpu::wgpu;

#[test]
fn renderer_builds_on_the_selected_dx12_adapter() {
    // (no debug flags: FXC then optimizes, as in release builds, and only
    // an optimized compile runs its UAV race check)
    let descriptor = wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        flags: wgpu::InstanceFlags::empty(),
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    };
    let Some((instance, adapter)) = roblox_editor_render::gpu_caps::test_adapter(descriptor) else {
        return;
    };
    roblox_editor_render::render::gpu_check::build_and_draw(&instance, &adapter, None);
}
