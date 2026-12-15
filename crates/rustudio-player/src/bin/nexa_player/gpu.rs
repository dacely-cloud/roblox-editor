//! Reject software and unverifiable adapters before device creation, then
//! check eframe's actual presentation adapter and device again.

use egui_wgpu::{
    wgpu::{AdapterInfo, Backend, Backends, DeviceType, PresentMode},
    WgpuConfiguration, WgpuSetup,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

fn physical(
    kind: DeviceType,
    backend: Backend,
    name: &str,
    driver: &str,
    description: &str,
) -> bool {
    if !matches!(kind, DeviceType::DiscreteGpu | DeviceType::IntegratedGpu)
        || !matches!(backend, Backend::Vulkan | Backend::Dx12 | Backend::Metal)
        || name.trim().is_empty()
    {
        return false;
    }
    let labels = format!("{name} {driver} {description}").to_ascii_lowercase();
    ![
        "swiftshader",
        "llvmpipe",
        "softpipe",
        "lavapipe",
        "swrast",
        "software",
        "basic render",
        "warp",
    ]
    .iter()
    .any(|s| labels.contains(s))
        && !labels
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|s| s == "cpu")
}

pub fn hardware(info: &AdapterInfo) -> bool {
    physical(
        info.device_type,
        info.backend,
        &info.name,
        &info.driver,
        &info.driver_info,
    )
}

pub fn configuration(no_gpu: Arc<AtomicBool>) -> WgpuConfiguration {
    let mut options = rustudio_player::offscreen::wgpu_options(false);
    options.surface.present_mode = PresentMode::AutoVsync;
    let WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup else {
        unreachable!("standalone player always creates a new GPU device")
    };
    setup.instance_descriptor.backends = Backends::PRIMARY;
    setup.native_adapter_selector = Some(Arc::new(move |adapters, surface| {
        let surface = surface.ok_or("missing presentation surface")?;
        let selected = rustudio_render::gpu_caps::rank_adapters(adapters, Some(surface))
            .into_iter()
            .find(|adapter| hardware(&adapter.get_info()));
        no_gpu.store(selected.is_none(), Ordering::Release);
        selected.ok_or_else(|| "no hardware GPU for this window".into())
    }));
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use Backend::{Dx12, Metal, Vulkan};
    use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};

    #[test]
    fn only_known_hardware_adapters_pass() {
        for kind in [Cpu, VirtualGpu, Other] {
            assert!(!physical(kind, Vulkan, "GPU", "", ""));
        }
        for name in [
            "Microsoft Basic Render Driver",
            "llvmpipe",
            "WARP",
            "SwiftShader",
            "",
        ] {
            assert!(!physical(DiscreteGpu, Dx12, name, "", ""));
        }
        assert!(!physical(IntegratedGpu, Vulkan, "Mesa", "lavapipe", ""));
        assert!(!physical(
            IntegratedGpu,
            Vulkan,
            "Mesa",
            "",
            "software rasterizer"
        ));
        assert!(physical(DiscreteGpu, Vulkan, "NVIDIA GeForce", "", ""));
        assert!(physical(IntegratedGpu, Metal, "Apple M4", "", ""));
        assert!(physical(IntegratedGpu, Dx12, "Intel Graphics", "", ""));
    }
}
