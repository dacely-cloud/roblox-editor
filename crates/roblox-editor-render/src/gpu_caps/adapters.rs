use egui_wgpu::wgpu;

/// Rank for picking an adapter: a real GPU before a software one, then the
/// one WGPU_ADAPTER_NAME names (`wanted`, lowercase), a native API before
/// OpenGL, discrete before integrated: Studio runs on the high-performance
/// GPU of a hybrid laptop (observed: it uses the discrete GPU by default).
/// With WGPU_FORCE_FALLBACK_ADAPTER=1, software adapters rank first.
pub fn adapter_rank(info: &wgpu::AdapterInfo, force_fallback: bool, wanted: Option<&str>) -> u32 {
    let cpu = is_software(info);
    let device = match info.device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    };
    let api = if info.backend == wgpu::Backend::Gl {
        1
    } else {
        0
    };
    let soft = if cpu != force_fallback { 1 } else { 0 };
    let other = if wanted.is_some_and(|w| !named(info, w)) {
        1
    } else {
        0
    };
    soft * 1000 + other * 100 + api * 10 + device
}

/// Whether the processor does the drawing (llvmpipe, WARP).
pub fn is_software(info: &wgpu::AdapterInfo) -> bool {
    info.device_type == wgpu::DeviceType::Cpu
        || info.name.contains("Microsoft Basic Render Driver")
        || info.name.to_ascii_lowercase().contains("llvmpipe")
}

/// WGPU_FORCE_FALLBACK_ADAPTER=1: pick the software adapter (WARP on
/// Windows DX12, llvmpipe on Linux) to test it.
pub fn force_fallback() -> bool {
    matches!(
        std::env::var("WGPU_FORCE_FALLBACK_ADAPTER").ok().as_deref(),
        Some("1" | "true")
    )
}

/// WGPU_ADAPTER_NAME (wgpu's own variable), lowercase: run on the adapter
/// whose name contains it ("7700S" or "780M" on a hybrid laptop).
pub fn wanted_adapter_name() -> Option<String> {
    std::env::var("WGPU_ADAPTER_NAME")
        .ok()
        .map(|n| n.trim().to_lowercase())
        .filter(|n| !n.is_empty())
}

/// Whether the adapter's name contains `wanted` (lowercase).
fn named(info: &wgpu::AdapterInfo, wanted: &str) -> bool {
    info.name.to_lowercase().contains(wanted)
}

/// The adapters in the order to try them: surface-compatible ones ranked
/// by [`adapter_rank`] (so on Windows a real GPU through OpenGL beats WARP,
/// the only DX12 adapter of an HD 4600 without a DX12 driver). Tests and what
/// they start get software adapters only (`software_only`).
pub fn rank_adapters(
    adapters: &[wgpu::Adapter],
    surface: Option<&wgpu::Surface<'_>>,
) -> Vec<wgpu::Adapter> {
    let fallback = force_fallback();
    let software_only = super::software_only();
    let wanted = wanted_adapter_name();
    let wanted = wanted.as_deref();
    let mut found = false;
    let mut ranked: Vec<(u32, &wgpu::Adapter)> = Vec::with_capacity(adapters.len());
    for a in adapters {
        if surface.is_some_and(|s| !a.is_surface_supported(s)) {
            continue;
        }
        let info = a.get_info();
        if software_only && !is_software(&info) {
            continue;
        }
        found |= wanted.is_some_and(|w| named(&info, w));
        ranked.push((adapter_rank(&info, fallback, wanted), a));
    }
    if software_only && ranked.is_empty() {
        log::error!(target: "roblox_editor::gpu", "no software adapter among {}: a test doesn't take the graphics card unless {}=1 is set", adapters.len(), super::HARDWARE_SWITCH);
    }
    if let Some(w) = wanted.filter(|_| !found) {
        log::warn!(target: "roblox_editor::gpu", "WGPU_ADAPTER_NAME={w}: no adapter that can draw here has that name; taking the default one");
    }
    ranked.sort_by_key(|(rank, _)| *rank);
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "freebsd"))]
    prefer_headroom(&mut ranked, discrete_headroom);
    ranked.into_iter().map(|(_, a)| a.clone()).collect()
}

/// Remaining device-local bytes when the driver can report them. Integrated
/// adapters share system memory, so a dedicated-heap estimate does not apply.
pub fn discrete_headroom(adapter: &wgpu::Adapter) -> Option<u64> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "freebsd"))]
    {
        let info = adapter.get_info();
        if info.backend == wgpu::Backend::Vulkan
            && info.device_type == wgpu::DeviceType::DiscreteGpu
        {
            return super::vulkan_budget::available(adapter);
        }
    }
    let _ = adapter;
    None
}

/// Compare free device-local memory only between equally preferred adapters.
/// Leave unknown budgets in their original slots, including other backends.
/// Query each candidate once and skip the query entirely on single-GPU hosts.
#[cfg(any(
    test,
    target_os = "linux",
    target_os = "windows",
    target_os = "freebsd"
))]
fn prefer_headroom<T: Copy>(ranked: &mut [(u32, T)], budget: impl Fn(T) -> Option<u64>) {
    for group in ranked.chunk_by_mut(|a, b| a.0 == b.0) {
        if group.len() < 2 {
            continue;
        }
        let mut slots = Vec::new();
        let mut measured = Vec::new();
        for (index, &(_, adapter)) in group.iter().enumerate() {
            if let Some(bytes) = budget(adapter) {
                slots.push(index);
                measured.push((bytes, adapter));
            }
        }
        measured.sort_by_key(|&(bytes, _)| std::cmp::Reverse(bytes));
        for (index, (_, adapter)) in slots.into_iter().zip(measured) {
            group[index].1 = adapter;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::prefer_headroom;

    #[test]
    fn picks_the_largest_budget_without_crossing_adapter_preferences() {
        let mut devices = [(0, 0), (0, 1), (0, 2), (0, 3), (0, 4), (1, 5), (1, 6)];
        let free = [
            Some(504),
            None,
            Some(3431),
            Some(0),
            Some(3431),
            Some(2),
            Some(9999),
        ];
        prefer_headroom(&mut devices, |index| free[index]);
        assert_eq!(
            devices,
            [(0, 2), (0, 1), (0, 4), (0, 0), (0, 3), (1, 6), (1, 5)]
        );
    }

    #[test]
    fn single_adapter_and_explicit_preferences_do_not_need_budget_queries() {
        let mut devices = [(0, 1), (100, 2), (1004, 3)];
        prefer_headroom(&mut devices, |_| panic!("unexpected query"));
        assert_eq!(devices, [(0, 1), (100, 2), (1004, 3)]);
    }
}
