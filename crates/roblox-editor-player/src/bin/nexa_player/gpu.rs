//! Reject software and unverifiable adapters before device creation, then
//! check eframe's actual presentation adapter and device again.

use egui_wgpu::{
    wgpu::{AdapterInfo, Backend, Backends, DeviceType, PresentMode},
    WgpuConfiguration, WgpuSetup,
};
use std::sync::{Arc, OnceLock};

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    NoHardware,
    MemoryPressure,
}

// Level 21 needs room for multisampled targets, shadows and mesh slabs.
// A busy Vulkan device may have no usable budget estimate. Prefer a
// verified fit over the first device with an unknown memory budget.
const MIN_HEADROOM: u64 = 512 << 20;
fn choose<T>(
    candidates: impl Iterator<Item = T>,
    free: impl Fn(&T) -> Option<u64>,
) -> Result<T, Unavailable> {
    let mut reason = Unavailable::NoHardware;
    let mut unmeasured = None;
    for candidate in candidates {
        match free(&candidate) {
            Some(bytes) if bytes >= MIN_HEADROOM => return Ok(candidate),
            Some(_) => reason = Unavailable::MemoryPressure,
            None if unmeasured.is_none() => unmeasured = Some(candidate),
            None => {}
        }
    }
    unmeasured.ok_or(reason)
}

pub fn configuration(failure: Arc<OnceLock<Unavailable>>) -> WgpuConfiguration {
    #[cfg(target_os = "linux")]
    egui_wgpu::winit::enable_present_thread();
    let mut options = roblox_editor_player::offscreen::wgpu_options(false);
    options.surface.present_mode = PresentMode::AutoNoVsync;
    // Allow the GPU to finish a present while the client prepares the next.
    options.surface.desired_maximum_frame_latency = Some(2);
    let WgpuSetup::CreateNew(setup) = &mut options.wgpu_setup else {
        unreachable!("standalone player always creates a new GPU device")
    };
    setup.instance_descriptor.backends = Backends::PRIMARY;
    setup.native_adapter_selector = Some(Arc::new(move |adapters, surface| {
        let surface = surface.ok_or("missing presentation surface")?;
        let eligible = roblox_editor_render::gpu_caps::rank_adapters(adapters, Some(surface))
            .into_iter()
            .filter(|adapter| hardware(&adapter.get_info()));
        choose(eligible, roblox_editor_render::gpu_caps::discrete_headroom).map_err(|reason| {
            let _ = failure.set(reason);
            match reason {
                Unavailable::NoHardware => "no hardware GPU for this window",
                Unavailable::MemoryPressure => "insufficient GPU memory for the player",
            }
            .into()
        })
    }));
    options
}

#[cfg(test)]
mod tests {
    use super::*;
    use Backend::{Dx12, Metal, Vulkan};
    use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu, Other, VirtualGpu};

    #[test]
    fn skips_busy_devices_without_rejecting_unknown_budgets() {
        let pick = |budgets: &[Option<u64>]| choose(budgets.iter().copied(), |v| *v);
        assert_eq!(pick(&[]), Err(Unavailable::NoHardware));
        assert_eq!(
            pick(&[Some(0), Some(120 << 20)]),
            Err(Unavailable::MemoryPressure)
        );
        assert_eq!(
            pick(&[Some(55 << 20), Some(1024 << 20)]),
            Ok(Some(1024 << 20))
        );
        assert_eq!(pick(&[Some(0), None]), Ok(None));
        assert_eq!(pick(&[None, Some(MIN_HEADROOM)]), Ok(Some(MIN_HEADROOM)));
        assert_eq!(pick(&[Some(456 << 20)]), Err(Unavailable::MemoryPressure));
    }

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
