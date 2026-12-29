//! The GPU renderer: the wgpu viewport renderer with its scene build,
//! lighting, shadow maps, skinning and effects. No mlua, rapier3d or parry3d
//! dependencies. The scene probe
//! that casts rays through the collision meshes is engine's (`env_probe`);
//! its GPU half is [`render::env_probe_gpu`] and stays here.
//!
//! What is not added here: anything that runs Luau or steps physics, editor
//! state, and any reference to `roblox-editor-engine` or the studio crate — those
//! do not compile. `cargo test -p roblox-editor-render` and
//! `cargo build -p roblox-editor-render --example dof_regression` build without
//! the editor.

#[cfg(test)]
roblox_editor_core::isolate_tests!();

pub mod ahead;
pub mod quality;
pub mod ui_blur;
pub mod postfx;
#[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
pub mod reshade;
pub mod occlusion;
pub mod render;
mod own_thread;
mod depth_copy;
pub mod depth_shot;
pub use own_thread::{GpuJob, OwnThread};
pub mod render_thread;
pub mod gpu_timing;
pub mod gpu_health;
pub mod gpu_caps;
pub mod pixel_probe;
pub mod pipeline_cache;
pub mod world_gui;
pub mod sun_shadow;
pub mod highlight;
pub mod forcefield;
pub mod adorn;
pub mod terrain_stream;
pub mod water;
mod procedural;
pub mod clouds;
pub mod skin;
mod skin_cpu;
pub mod skin_gpu;
pub mod clothing;
pub mod wrap;
mod wrap_fit;
pub mod hsr;
pub mod lightgrid;
pub mod lightgrid_gpu;
pub mod lightocc;
pub mod lshadow;
pub mod light_cells;
pub mod matpack;
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub mod soft_layers;
pub mod surface_look;
pub mod grass_temporal;
pub mod drawing_time;
pub mod keeping_up;
pub mod effects;
pub mod lighting;
pub mod scene;
pub mod camera;
pub mod snapshot;

/// Stack size for threads that parse WGSL shaders or emit Metal/SPIR-V/HLSL
/// via `naga`. iOS gives the main thread 1 MiB and secondary pthreads 512 KiB
/// by default, which `naga`'s recursive WGSL expression parser overflows on
/// `shader.wgsl`.
pub const SHADER_STACK_SIZE: usize = 8 * 1024 * 1024;

#[cfg(any(target_os = "ios", target_os = "android"))]
std::thread_local! {
    static IN_SHADER_STACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` on an 8 MiB stack on iOS/Android (inline on other targets).
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn with_shader_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if IN_SHADER_STACK.with(|c| c.get()) {
        return f();
    }
    std::thread::scope(|s| {
        std::thread::Builder::new()
            .name("ios-shader".into())
            .stack_size(SHADER_STACK_SIZE)
            .spawn_scoped(s, || {
                IN_SHADER_STACK.with(|c| c.set(true));
                f()
            })
            .expect("spawn ios-shader thread")
            .join()
            .unwrap_or_else(|e| std::panic::resume_unwind(e))
    })
}

#[cfg(all(not(any(target_os = "ios", target_os = "android")), not(target_arch = "wasm32")))]
#[inline(always)]
pub(crate) fn with_shader_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    f()
}

#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(crate) fn with_shader_stack<R>(f: impl FnOnce() -> R) -> R {
    f()
}

/// Does a job of the browser's decode workers, whichever crate it belongs to.
pub fn offloaded(kind: u32, bytes: &[u8], args: u32) -> Result<Vec<u8>, String> {
    match kind {
        roblox_editor_core::offload::kind::CLOTHING => wrap_fit::offloaded(bytes),
        roblox_editor_core::offload::kind::SURFACE => matpack::offloaded(bytes, args),
        roblox_editor_core::offload::kind::WATER => water::offloaded(args),
        roblox_editor_core::offload::kind::SKY_REFLECTIONS => render::sky_env_work::offloaded(bytes),
        #[cfg(target_arch = "wasm32")]
        roblox_editor_core::offload::kind::MATERIAL => matpack::offload::offloaded(bytes, args),
        roblox_editor_core::offload::kind::LIGHT_GRID => lightgrid::apart::offloaded(bytes),
        roblox_editor_core::offload::kind::GRID_LAMPS => lightgrid::apart::lamps_offloaded(bytes),
        _ => roblox_editor_core::offload::work(kind, bytes, args),
    }
}
