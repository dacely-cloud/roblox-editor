//! What the GPU can do and what Roblox editor asks of it: the device limits
//! (only what the adapter offers), whether the renderer builds its reduced
//! binding set (adapters under 24 sampled textures per stage, and OpenGL),
//! weak-GPU mode (software adapters, OpenGL, integrated GPUs, low-VRAM
//! discrete GPUs: start at the lowest Automatic quality level) and which adapter to pick.

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "freebsd"))]
#[path = "vulkan_budget.rs"]
mod vulkan_budget;

use egui_wgpu::wgpu;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Process-wide GPU VRAM & low-VRAM flags populated once `decide_lowend` runs,
/// so `roblox-editor-engine` (`gui.rs`) and `world_gui.rs` share the same budgets.
static GLOBAL_VRAM_BYTES: AtomicU64 = AtomicU64::new(0);
static GLOBAL_LOW_VRAM: AtomicBool = AtomicBool::new(false);
static GLOBAL_DISCRETE: AtomicBool = AtomicBool::new(false);
/// `Rgba16Float` format feature flags recorded from the active adapter in
/// `GpuCaps::of_adapter` so `postfx.rs` can gate additive float blending
/// without adding a field to `GpuCaps`.
static RGBA16F_FORMAT_FLAGS_SET: AtomicBool = AtomicBool::new(false);
static RGBA16F_FORMAT_FLAGS: AtomicU32 = AtomicU32::new(0);
static RGBA16F_RENDERABLE: AtomicBool = AtomicBool::new(true);

pub fn record_rgba16f_format_flags(flags: wgpu::TextureFormatFeatureFlags) {
    RGBA16F_FORMAT_FLAGS.store(flags.bits(), Ordering::Relaxed);
    RGBA16F_FORMAT_FLAGS_SET.store(true, Ordering::Relaxed);
}

pub fn record_rgba16f_format_features(features: wgpu::TextureFormatFeatures) {
    RGBA16F_RENDERABLE.store(
        features.allowed_usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT),
        Ordering::Relaxed,
    );
    record_rgba16f_format_flags(features.flags);
}

pub fn rgba16f_format_flags() -> Option<wgpu::TextureFormatFeatureFlags> {
    RGBA16F_FORMAT_FLAGS_SET
        .load(Ordering::Relaxed)
        .then(|| wgpu::TextureFormatFeatureFlags::from_bits_truncate(RGBA16F_FORMAT_FLAGS.load(Ordering::Relaxed)))
}

/// True when the active adapter supports both rendering to and linearly
/// sampling `Rgba16Float` textures (some Android GLES3 GPUs lack
/// `EXT_color_buffer_half_float` or `OES_texture_half_float_linear`).
pub fn rgba16f_renderable_and_filterable() -> bool {
    if !RGBA16F_FORMAT_FLAGS_SET.load(Ordering::Relaxed) {
        return true;
    }
    let flags = wgpu::TextureFormatFeatureFlags::from_bits_truncate(RGBA16F_FORMAT_FLAGS.load(Ordering::Relaxed));
    RGBA16F_RENDERABLE.load(Ordering::Relaxed)
        && flags.contains(wgpu::TextureFormatFeatureFlags::FILTERABLE)
}

/// True when `name` identifies an Imagination PowerVR A-Series or B-Series
/// mobile GPU (e.g. PowerVR BXM-8-256 on MediaTek Dimensity 7020/7025/7060,
/// PowerVR BXE/BXS/BXT/AXE/AXM).
fn is_powervr_ab_series_gpu(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|tok| {
        matches!(tok, "bxm" | "bxe" | "bxs" | "bxt" | "axe" | "axm")
    })
}

/// True when `name` identifies an Imagination PowerVR mobile GPU (legacy
/// PowerVR Rogue / GE8xxx on budget MediaTek Helio devices, PowerVR A/B-Series
/// such as BXM-8-256 on MediaTek Dimensity 7020/7025/7060, or newer
/// Imagination DXT/E-Series GPUs such as Google Tensor G5/G6).
pub fn is_powervr_gpu(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("powervr")
        || lower.contains("rogue")
        || lower.contains("ge8")
        || is_powervr_ab_series_gpu(&lower)
}

/// True when `name` identifies a legacy Imagination PowerVR Rogue / GE8xxx /
/// GM9xxx / GX6xxx / SGX mobile GPU (e.g. PowerVR Rogue GE8320 on budget
/// MediaTek Helio devices), as opposed to modern flagship Imagination GPUs
/// such as Google Tensor G5/G6 (PowerVR DXT / E-Series).
pub fn is_powervr_rogue_gpu(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("rogue")
        || lower.contains("ge8")
        || lower.contains("gm9")
        || lower.contains("gx6")
        || lower.contains("sgx")
}

/// True when `name` identifies an Imagination PowerVR Rogue or A/B-Series
/// mobile GPU (e.g. PowerVR Rogue GE8320, PowerVR BXM-8-256 on Moto G54/G55/G56
/// 5G / MediaTek Dimensity 7020/7025/7060) running Imagination's Vulkan 1.1 PVR
/// DDK, as opposed to flagship Imagination GPUs such as Google Tensor G5/G6
/// (PowerVR DXT / E-Series).
pub fn is_powervr_legacy_vulkan_gpu(name: &str) -> bool {
    is_powervr_rogue_gpu(name) || is_powervr_ab_series_gpu(name)
}

/// Extracts the 3-digit Qualcomm Adreno model number from an adapter name
/// (e.g. `"Adreno (TM) 505"` -> `Some(505)`, `"Adreno (TM) 642L"` -> `Some(642)`),
/// returning `None` for non-Adreno GPUs and X-series laptop GPUs (`"Adreno X1-85"`).
pub fn adreno_model_number(name: &str) -> Option<u32> {
    let lower = name.to_ascii_lowercase();
    let idx = lower.find("adreno")?;
    let after = &lower[idx + "adreno".len()..];
    for tok in after.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()) {
        if matches!(tok, "tm" | "r" | "qualcomm" | "gpu") {
            continue;
        }
        let digits: String = tok.bytes().take_while(u8::is_ascii_digit).map(char::from).collect();
        if !digits.is_empty() {
            return digits.parse::<u32>().ok();
        }
        return None;
    }
    None
}

/// Extracts the ARM Mali proprietary driver release number `r<N>p<M>`
/// (e.g. `"v1.r20p0-01rel0..."` -> `Some(20)`).
pub fn mali_driver_release(driver_info: &str) -> Option<u32> {
    let bytes = driver_info.as_bytes();
    for i in 0..bytes.len() {
        if !matches!(bytes[i], b'r' | b'R') {
            continue;
        }
        if i > 0 && bytes[i - 1].is_ascii_alphanumeric() {
            continue;
        }
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > i + 1 && j + 1 < bytes.len() && matches!(bytes[j], b'p' | b'P') && bytes[j + 1].is_ascii_digit() {
            if let Ok(num) = std::str::from_utf8(&bytes[i + 1..j]).ok()?.parse::<u32>() {
                return Some(num);
            }
        }
    }
    None
}

/// Returns a human-readable reason when an Android Vulkan adapter should be
/// skipped in favor of the OpenGL ES fallback (`winit.rs` Vulkan -> GLES path).
///
/// - Qualcomm's proprietary Adreno 5xx/4xx/3xx Vulkan drivers (`qglinternal`,
///   e.g. Adreno 505 on vivo 1906, Adreno 506 on SM-A207M / Vsmart Joy 3)
///   exhibit severe flashing/jittering on presentation and `SIGSEGV` inside
///   `qglinternal::vkCmdDraw` / `vkCmdDrawIndexed`, whereas their OpenGL ES 3.2
///   drivers work cleanly. Open-source Mesa Turnip/Freedreno drivers are excluded.
/// - Legacy ARM Mali proprietary Vulkan drivers `r28p0` and earlier (e.g.
///   Mali-G72 MP3 `v1.r20p0-01rel0`, Mali-G52 `v1.r27p0-01eac0`) return
///   `VK_ERROR_FRAGMENTED_POOL` from `vkAllocateDescriptorSets` on identical
///   layouts, tripping `unreachable!` in `wgpu-hal`'s descriptor pool
///   allocator, and suffer repeated mid-session driver faults; their OpenGL ES
///   3.2 drivers work cleanly. Open-source Mesa PanVK drivers are excluded.
pub fn android_vulkan_blocklist_reason(info: &wgpu::AdapterInfo) -> Option<&'static str> {
    if info.backend != wgpu::Backend::Vulkan {
        return None;
    }
    let name_l = info.name.to_ascii_lowercase();
    let driver_l = info.driver.to_ascii_lowercase();
    let driver_info_l = info.driver_info.to_ascii_lowercase();
    if name_l.contains("turnip")
        || name_l.contains("freedreno")
        || name_l.contains("panvk")
        || name_l.contains("mesa")
        || driver_l.contains("turnip")
        || driver_l.contains("freedreno")
        || driver_l.contains("panvk")
        || driver_l.contains("mesa")
    {
        return None;
    }
    if adreno_model_number(&info.name).is_some_and(|n| (300..600).contains(&n)) {
        return Some("legacy Adreno 5xx/4xx/3xx Vulkan driver has broken presentation and vkCmdDraw crashes");
    }
    if name_l.contains("mali") {
        let rel = mali_driver_release(&driver_info_l).or_else(|| mali_driver_release(&driver_l));
        if rel.is_some_and(|r| r <= 28) {
            return Some("legacy Mali r28p0 and earlier Vulkan drivers suffer VK_ERROR_FRAGMENTED_POOL and driver crashes");
        }
    }
    None
}

// The cache creation guard cannot catch a crash during later compilation or
// serialization. Keep the low-limit Android exclusion from 0.10.4. Avoid
// loading the whole cache into the smaller 32-bit address space as well.
fn android_skip_pipeline_cache(pointer_bits: u32, sampled_textures: u32) -> bool {
    pointer_bits == 32 || sampled_textures <= 16
}

/// Skip Vulkan pipeline caching on known fragile drivers and after a failed init.
pub fn skip_pipeline_cache(info: &wgpu::AdapterInfo, limits: &wgpu::Limits) -> bool {
    if info.backend != wgpu::Backend::Vulkan {
        return false;
    }
    is_powervr_gpu(&info.name)
        || (cfg!(target_os = "android")
            && android_skip_pipeline_cache(usize::BITS, limits.max_sampled_textures_per_shader_stage))
        || crate::pipeline_cache::is_disabled_for(info)
}

/// Skip Vulkan timestamp queries (`TIMESTAMP_QUERY` /
/// `TIMESTAMP_QUERY_INSIDE_ENCODERS`) on PowerVR Rogue and A/B-Series Vulkan
/// drivers (e.g. PowerVR BXM-8-256), where per-frame query resolves and
/// `"gpu timing read"` `map_async` readbacks add driver/queue-loss instability
/// while TBDR encoder timestamps under-report tiled work anyway.
pub fn skip_timestamp_queries(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(&info.name)
}

/// Skip Vulkan `DEPTH_CLIP_CONTROL` (`depthClampEnable` / `unclipped_depth`)
/// on PowerVR Rogue and A/B-Series Vulkan drivers, where hardware depth
/// clamping on depth-only shadow passes can trigger TBDR firmware faults; the
/// shadow vertex shaders fall back to `clip.z = max(clip.z, 0.0)`.
pub fn skip_depth_clip_control(info: &wgpu::AdapterInfo) -> bool {
    info.backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(&info.name)
}

const ANDROID_LOW_RAM_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const ANDROID_MID_RAM_BYTES: u64 = 6 * 1024 * 1024 * 1024;

/// Parse `MemTotal:` from Linux/Android `/proc/meminfo` text into bytes.
pub fn parse_meminfo_total_bytes(meminfo: &str) -> Option<u64> {
    for line in meminfo.lines() {
        let Some(rest) = line.strip_prefix("MemTotal:") else { continue };
        let mut parts = rest.split_whitespace();
        let val: u64 = parts.next()?.parse().ok()?;
        if val == 0 {
            return None;
        }
        let unit = parts.next().unwrap_or("kB");
        let mult: u64 = match unit.to_ascii_lowercase().as_str() {
            "kb" | "kib" => 1024,
            "mb" | "mib" => 1024 * 1024,
            "gb" | "gib" => 1024 * 1024 * 1024,
            "b" => 1,
            _ => 1024,
        };
        return Some(val.saturating_mul(mult));
    }
    None
}

/// Total device RAM in bytes on Android (read once from `/proc/meminfo`).
pub fn android_total_ram_bytes() -> Option<u64> {
    #[cfg(target_os = "android")]
    {
        static TOTAL: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        *TOTAL.get_or_init(|| {
            std::fs::read_to_string("/proc/meminfo")
                .ok()
                .and_then(|s| parse_meminfo_total_bytes(&s))
        })
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

// A 32-bit process has at most 4 GiB of address space even on a large phone.
#[cfg(any(target_os = "android", test))]
fn android_low_ram_for(pointer_bits: u32, total: Option<u64>, low_memory: bool) -> bool {
    pointer_bits == 32 || low_memory || total.is_some_and(|b| b <= ANDROID_LOW_RAM_BYTES)
}

/// Apply the lowest Android texture tier on 32-bit builds and low-memory devices.
pub fn android_is_low_ram() -> bool {
    #[cfg(target_os = "android")]
    {
        android_low_ram_for(usize::BITS, android_total_ram_bytes(), roblox_editor_core::android_ffi::low_memory())
    }
    #[cfg(not(target_os = "android"))]
    {
        false
    }
}

/// Returns `(part_texture_vram_budget, gui_vram_budget)` in bytes for an
/// Android device given its total RAM and OS low-memory flag:
/// - `<= 4 GiB` or low-memory: `(64 MiB, 32 MiB)`
/// - `<= 6 GiB`: `(128 MiB, 64 MiB)`
/// - `> 6 GiB`: `(160 MiB, 96 MiB)`
/// - unknown RAM: `(96 MiB, 48 MiB)`
pub fn android_vram_budgets_for(total_ram_bytes: Option<u64>, low_memory: bool) -> (usize, usize) {
    const MIB: usize = 1024 * 1024;
    if low_memory {
        return (64 * MIB, 32 * MIB);
    }
    match total_ram_bytes {
        Some(b) if b <= ANDROID_LOW_RAM_BYTES => (64 * MIB, 32 * MIB),
        Some(b) if b <= ANDROID_MID_RAM_BYTES => (128 * MIB, 64 * MIB),
        Some(_) => (160 * MIB, 96 * MIB),
        None => (96 * MIB, 48 * MIB),
    }
}

/// True on iOS devices with <= 3 GB total RAM (iPhone 7/8/8 Plus/X/XR/SE 2,
/// iPad 6–9th gen) or under OS low-memory pressure. Always false on 4 GB+ iOS
/// devices (when not under OS memory pressure) and non-iOS platforms.
pub fn ios_is_low_ram() -> bool {
    #[cfg(target_os = "ios")]
    {
        roblox_editor_core::platform::ios_is_low_ram() || roblox_editor_core::ios_ffi::low_memory()
    }
    #[cfg(not(target_os = "ios"))]
    {
        false
    }
}

/// Returns `(part_texture_vram_budget, gui_vram_budget)` in bytes for an iOS
/// device given its total physical RAM and OS low-memory flag:
/// - `<= 2.5 GB` (2 GB iPhone 7/8/iPad 6) or low-memory: `(64 MiB, 32 MiB)`
/// - `<= 3.5 GB` (3 GB iPhone 8 Plus/X/XR/SE 2/iPad 7–9): `(96 MiB, 48 MiB)`
/// - `> 3.5 GB` (4 GB+ iPhones/iPads) or unknown RAM: `(160 MiB, 96 MiB)` (unchanged)
pub fn ios_vram_budgets_for(total_ram_bytes: Option<u64>, low_memory: bool) -> (usize, usize) {
    const MIB: usize = 1024 * 1024;
    if low_memory || roblox_editor_core::platform::ios_is_ultra_low_ram_for(total_ram_bytes) {
        return (64 * MIB, 32 * MIB);
    }
    if roblox_editor_core::platform::ios_is_low_ram_for(total_ram_bytes) {
        return (96 * MIB, 48 * MIB);
    }
    (160 * MIB, 96 * MIB)
}
/// Set on web boots whose probed WebGL renderer identifies a constrained
/// mobile/console GPU (e.g. Adreno/Mali/PowerVR on Android tablets sending a
/// desktop Linux UA, or Xbox Edge `SraKmd`). Keeps `weak_reason()` and texture
/// budgets conservative even when `mobile_ui()` is false or `BrowserWebGpu`
/// reports blank adapter info.
static WEB_CONSTRAINED_GPU: AtomicBool = AtomicBool::new(false);

pub fn set_web_constrained_gpu(constrained: bool) {
    WEB_CONSTRAINED_GPU.store(constrained, Ordering::Relaxed);
}

pub fn web_constrained_gpu() -> bool {
    WEB_CONSTRAINED_GPU.load(Ordering::Relaxed)
}

/// The graphics of this browser hold a computer's sizes: large skies and material
/// layers (`Renderer::new` says so; false on phones and weak graphics).
static WEB_ROOM: AtomicBool = AtomicBool::new(false);

pub fn web_has_room() -> bool {
    WEB_ROOM.load(Ordering::Relaxed)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn measure_web_room(texture_budget: usize) {
    let room = web_desktop() && texture_budget >= 512 << 20;
    WEB_ROOM.store(room, Ordering::Relaxed);
    crate::matpack::set_layer_size(if room { 1024 } else { 512 });
}

/// A browser on a computer: weak only for its WebGL backend, not for memory.
#[cfg(target_arch = "wasm32")]
fn web_desktop() -> bool {
    !roblox_editor_core::roblox_editor_settings::mobile_ui() && !web_constrained_gpu()
}

/// True when a browser WebGL renderer string identifies a mobile SoC GPU
/// (Adreno, Mali, PowerVR, Immortalis, Xclipse, Maleoon). Excludes Windows /
/// Direct3D11/12 so Snapdragon X Windows laptops are not misclassified.
pub fn is_mobile_gpu_renderer(renderer: &str, user_agent: &str) -> bool {
    let r = renderer.trim();
    if r.is_empty() || r.eq_ignore_ascii_case("none") || r.eq_ignore_ascii_case("webgl2") {
        return false;
    }
    let lower = r.to_ascii_lowercase();
    if ["mali", "powervr", "immortalis", "xclipse", "maleoon"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return true;
    }
    if lower.contains("adreno")
        && !lower.contains("direct3d")
        && !lower.contains("d3d11")
        && !lower.contains("d3d12")
        && !user_agent.to_ascii_lowercase().contains("windows")
    {
        return true;
    }
    false
}

/// Sampled textures per stage the full binding set needs (the part pass's
/// globals, texture and glass groups: 13 + 3 + 2, rounded to wgpu's tier).
pub const FULL_SAMPLED_TEXTURES: u32 = 24;

/// Discrete GPUs at or below this dedicated VRAM (e.g. 2 GiB MX150 / GT 1030 /
/// GTX 1050, 3 GiB GTX 1060) start in weak-GPU mode and cap part texture sizes
/// so large places do not exhaust VRAM and starve egui_wgpu.
pub const LOW_VRAM_BYTES: u64 = 3 * 1024 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct GpuCaps {
    pub name: String,
    pub vendor: u32,
    pub backend: wgpu::Backend,
    pub device_type: wgpu::DeviceType,
    pub limits: wgpu::Limits,
    pub features: wgpu::Features,
    pub downlevel: wgpu::DownlevelFlags,
    /// R8Unorm storage textures (HBAO's visibility output); else it writes
    /// Rgba8Unorm.
    pub r8_storage: bool,
    /// Device-local GPU memory in bytes, capped by the startup budget when available
    /// (Vulkan `VK_MEMORY_HEAP_DEVICE_LOCAL_BIT` / Linux sysfs).
    pub vram_bytes: Option<u64>,
}

/// Query dedicated GPU memory in bytes for `adapter` (`ROBLOX_EDITOR_VRAM_MB`
/// overrides for testing).
pub fn adapter_vram_bytes(adapter: &wgpu::Adapter) -> Option<u64> {
    if let Ok(v) = std::env::var("ROBLOX_EDITOR_VRAM_MB") {
        if let Ok(mb) = v.trim().parse::<u64>() {
            return (mb > 0).then_some(mb.saturating_mul(1024 * 1024));
        }
    }
    let info = adapter.get_info();
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "android", target_os = "freebsd"))]
    if info.backend == wgpu::Backend::Vulkan {
        // SAFETY: we only read the physical device's immutable memory heap
        // properties through the live wgpu-hal Vulkan adapter.
        if let Some(hal) = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() } {
            let props = unsafe {
                hal.shared_instance()
                    .raw_instance()
                    .get_physical_device_memory_properties(hal.raw_physical_device())
            };
            // Take the largest DEVICE_LOCAL heap (bit 0 = VK_MEMORY_HEAP_DEVICE_LOCAL_BIT)
            // rather than summing, so a 256 MiB host-visible BAR heap is never
            // double-counted alongside the main VRAM heap.
            let count = (props.memory_heap_count as usize).min(props.memory_heaps.len());
            let max_local = props.memory_heaps[..count]
                .iter()
                .filter(|h| (h.flags.as_raw() & 1) != 0)
                .map(|h| h.size)
                .max()
                .filter(|&b| b > 0);
            if max_local.is_some() {
                return max_local;
            }
        }
    }
    #[cfg(target_os = "windows")]
    if info.backend == wgpu::Backend::Dx12 {
        // SAFETY: read-only DXGI adapter descriptor query through the live
        // wgpu-hal DX12 adapter.
        if let Some(hal) = unsafe { adapter.as_hal::<wgpu::hal::api::Dx12>() } {
            if let Ok(desc) = unsafe { hal.as_raw().GetDesc2() } {
                if desc.DedicatedVideoMemory > 0 {
                    return Some(desc.DedicatedVideoMemory as u64);
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    if !info.device_pci_bus_id.is_empty() {
        let path = format!("/sys/bus/pci/devices/{}/mem_info_vram_total", info.device_pci_bus_id);
        if let Ok(text) = std::fs::read_to_string(path) {
            if let Ok(bytes) = text.trim().parse::<u64>() {
                if bytes > 0 {
                    return Some(bytes);
                }
            }
        }
    }
    None
}

impl GpuCaps {
    /// The device made from `adapter`.
    pub fn of_adapter(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Self {
        let mut caps = Self::of_device(device);
        caps.downlevel = adapter.get_downlevel_capabilities().flags;
        caps.r8_storage = device.features().contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
            && adapter
                .get_texture_format_features(wgpu::TextureFormat::R8Unorm)
                .allowed_usages
                .contains(wgpu::TextureUsages::STORAGE_BINDING);
        caps.vram_bytes = adapter_vram_bytes(adapter);
        if let Some(available) = discrete_headroom(adapter) {
            caps.vram_bytes = Some(available.min(caps.vram_bytes.unwrap_or(u64::MAX)));
        }
        record_rgba16f_format_features(
            adapter.get_texture_format_features(wgpu::TextureFormat::Rgba16Float),
        );
        caps
    }

    /// The device's limits and features with its adapter's info, where the
    /// adapter is not at hand: compute from its limits, R8 storage from the
    /// adapter-specific format feature.
    pub fn of_device(device: &wgpu::Device) -> Self {
        let info = device.adapter_info();
        // wgpu reports a zero PCI vendor on WebGPU, even on devices that
        // expose a vendor string. Consult only the device already drawing.
        let vendor = info.vendor;
        #[cfg(target_arch = "wasm32")]
        let vendor = if vendor == 0 && device.as_webgpu().is_some_and(|gpu| {
            gpu.adapter_info().vendor().eq_ignore_ascii_case("apple")
        }) {
            APPLE_VENDOR
        } else {
            vendor
        };
        let limits = device.limits();
        let mut downlevel = wgpu::DownlevelFlags::compliant();
        downlevel.set(wgpu::DownlevelFlags::COMPUTE_SHADERS, limits.max_compute_workgroups_per_dimension > 0);
        Self {
            name: info.name,
            vendor,
            backend: info.backend,
            device_type: info.device_type,
            r8_storage: info.backend != wgpu::Backend::Gl
                && device.features().contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES),
            limits,
            features: device.features(),
            downlevel,
            vram_bytes: None,
        }
    }

    /// Whether the adapter supports storage buffers in shaders (OpenGL 4.0 /
    /// WebGL2 / Intel HD 4000 report 0; storage buffers require OpenGL 4.3+).
    pub fn storage_buffers(&self) -> bool {
        self.limits.max_storage_buffers_per_shader_stage > 0
    }

    /// The renderer's main pass binds 13 + 3 + 2 textures in one stage; under
    /// 24 (OpenGL's 16) it draws the local light shadows into the sun's atlas
    /// and drops the scene probe's blend target and the BRDF table (render.rs
    /// REDUCED_BINDINGS). OpenGL also numbers texture units across every group
    /// of a pipeline layout, whatever the stage, with 16 in all. Adapters
    /// without storage buffers (OpenGL 4.0) use the same set: it has none.
    pub fn reduced_bindings(&self) -> bool {
        self.backend == wgpu::Backend::Gl
            || self.limits.max_sampled_textures_per_shader_stage < FULL_SAMPLED_TEXTURES
            || !self.storage_buffers()
    }

    /// Ultra-tight fragment texture budget (<= 13 sampled textures per stage):
    /// PowerVR Rogue GPUs under ANGLE/WebGL2 (e.g. PowerVR Rogue GE8320) report
    /// 16 `max_sampled_textures_per_shader_stage` to satisfy WebGL2's minimum
    /// while ANGLE/PowerVR rejects fragment shaders above `MAX_TEXTURE_IMAGE_UNITS(13)`.
    /// Tight mode drops `lightocc_tex`, `indoor_tex`, and glass refraction.
    /// Parts use 11 fragment texture units plus two for opaque history on
    /// devices with room for all 13.
    /// 16 is WebGPU's own minimum, which its implementations hold to, so there
    /// the reduced set is enough, as on WebGL2.
    pub fn tight_bindings(&self) -> bool {
        self.limits.max_sampled_textures_per_shader_stage < 16
            || is_powervr_rogue_gpu(&self.name)
            || (self.backend == wgpu::Backend::Gl && is_powervr_gpu(&self.name))
            || (!matches!(self.backend, wgpu::Backend::Gl | wgpu::Backend::BrowserWebGpu)
                && self.limits.max_sampled_textures_per_shader_stage <= 16)
    }

    /// A clamp on a pipeline's depth bias (the decals' cap: render.rs
    /// decal_bias). OpenGL ES has none, and `of_device` assumes a compliant
    /// adapter, so OpenGL never takes it.
    pub fn depth_bias_clamp(&self) -> bool {
        self.backend != wgpu::Backend::Gl && self.downlevel.contains(wgpu::DownlevelFlags::DEPTH_BIAS_CLAMP)
    }

    /// Whether the opaque pass should run a depth prepass before shading
    /// (`render.rs`). Disabled on mobile TBDR GPUs (Android/iOS,
    /// Mali, Adreno, PowerVR, Immortalis, Xclipse, Maleoon), Apple GPUs and OpenGL/GLES:
    /// TBDR hardware already performs hidden-surface removal / forward pixel
    /// kill in tile memory, so a prepass doubles vertex/tiler cost.
    pub fn use_depth_prepass(&self) -> bool {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            return false;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.backend != wgpu::Backend::Gl
                && !is_apple_silicon(self.vendor, self.backend, &self.name)
                && !is_mobile_gpu_renderer(&self.name, "")
        }
    }

    /// Whether loaded meshes and streamed terrain chunks should be suballocated
    /// into shared vertex/index slabs (`MeshPool` / `VertexSlabPool` in
    /// `render.rs`). Disabled on PowerVR Rogue and A/B-Series Vulkan drivers
    /// (e.g. GE8320, BXM-8-256), where creating multi-MiB slabs and writing to
    /// suballocated buffers at non-zero `dstOffset` can trigger
    /// `VK_ERROR_OUT_OF_DEVICE_MEMORY` / `DeviceLost`. Dedicated per-chunk /
    /// per-mesh buffers avoid both.
    pub fn use_mesh_pool(&self) -> bool {
        !(self.backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(&self.name))
    }

    /// Whether `WorldGuiPass` should stream per-frame effect/GUI updates via
    /// `wgpu::util::StagingBelt` (`world_gui.rs`). Disabled on `wasm32` (WebKit
    /// WebGPU validation bug) and PowerVR Rogue / A/B-Series Vulkan drivers
    /// (e.g. GE8320, BXM-8-256), where multi-offset staging copies and
    /// `map_async` / `vkMapMemory` can trip `DeviceLost` or panic on staging
    /// belt mapping.
    pub fn use_world_gui_staging_belt(&self) -> bool {
        !cfg!(target_arch = "wasm32")
            && !(self.backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(&self.name))
    }

    /// Whether the backend reliably supports `Depth32Float` texture-to-texture
    /// copies (`vkCmdCopyImage` followed by `LoadOp::Load` on a depth
    /// attachment). Disabled on PowerVR Rogue and A/B-Series Vulkan drivers
    /// (e.g. GE8320, BXM-8-256) where depth-attachment image copies can trigger
    /// `VK_ERROR_DEVICE_LOST`.
    pub fn use_depth_texture_copy(&self) -> bool {
        !(self.backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(&self.name))
    }

    /// Whether `SunCache` should reuse static shadow cascades via
    /// `Depth32Float` texture-to-texture copies (`render.rs`). Disabled on
    /// OpenGL/GLES and PowerVR Rogue / A/B-Series Vulkan drivers (e.g. GE8320,
    /// BXM-8-256), where `vkCmdCopyImage` + `LoadOp::Load` on `Depth32Float`
    /// triggers `VK_ERROR_DEVICE_LOST` once Automatic quality enables shadows
    /// (Level 4) in Play mode.
    pub fn use_sun_cache(&self) -> bool {
        self.backend != wgpu::Backend::Gl && self.use_depth_texture_copy()
    }

    /// Whether terrain decoration grass should also cast into sun shadow
    /// cascades (`render.rs`). Disabled on PowerVR Rogue / A/B-Series Vulkan
    /// drivers to avoid overflowing TBDR parameter buffers with hundreds of
    /// thousands of sub-pixel grass blade triangles in shadow passes when
    /// Automatic quality enables shadows and grass simultaneously at Level 4.
    pub fn use_grass_shadows(&self) -> bool {
        !(self.backend == wgpu::Backend::Vulkan && is_powervr_legacy_vulkan_gpu(&self.name))
    }

    /// Multisampled textures the shaders read (the 3D view's MSAA colour,
    /// depth and see-through targets). wgpu-hal's OpenGL backend makes a
    /// sampled multisampled texture a GL_TEXTURE_2D (it has no
    /// GL_TEXTURE_2D_MULTISAMPLE path), so every pass drawing into one is an
    /// incomplete framebuffer: on OpenGL the view draws one sample a pixel
    /// (as Studio does through quality level 16), which also leaves out the
    /// 4x-only HBAO.
    pub fn sampled_msaa(&self) -> bool {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            // Mobile TBDR + high-DPI displays stay crisp at 1x while avoiding
            // 4x MSAA render-target memory & resolve bandwidth bottlenecks.
            return false;
        }
        #[cfg(target_arch = "wasm32")]
        if self.weak_reason().is_some() || roblox_editor_core::roblox_editor_settings::touch_device() {
            // (a phone's browser, as the apps above)
            return false;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.backend != wgpu::Backend::Gl
        }
    }

    /// Compute shaders (skinning, HBAO, light grid builds).
    pub fn compute(&self) -> bool {
        self.downlevel.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            && self.limits.max_compute_workgroups_per_dimension > 0
            && self.limits.max_compute_invocations_per_workgroup >= 64
            && self.storage_buffers()
    }


    /// True for discrete GPUs with tight dedicated VRAM (<= 3 GiB), or iOS/Android
    /// where CPU + GPU share a tight mobile unified memory budget.
    pub fn is_low_vram(&self) -> bool {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            return true;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.device_type == wgpu::DeviceType::DiscreteGpu
                && self.vram_bytes.is_some_and(|b| b <= LOW_VRAM_BYTES)
        }
    }

    /// Approximate GPU memory budget (bytes) reserved for part textures so
    /// large places cannot exhaust VRAM and starve viewport targets / egui.
    /// `ROBLOX_EDITOR_TEXTURE_VRAM_MB=0` disables the cap.
    pub fn texture_vram_budget(&self) -> usize {
        if let Ok(v) = std::env::var("ROBLOX_EDITOR_TEXTURE_VRAM_MB") {
            if let Ok(mb) = v.trim().parse::<u64>() {
                return if mb == 0 { usize::MAX } else { (mb as usize).saturating_mul(1024 * 1024) };
            }
        }
        #[cfg(target_os = "android")]
        {
            return android_vram_budgets_for(android_total_ram_bytes(), android_is_low_ram()).0;
        }
        #[cfg(target_os = "ios")]
        {
            return ios_vram_budgets_for(
                roblox_editor_core::platform::ios_total_ram_bytes(),
                roblox_editor_core::ios_ffi::low_memory(),
            )
            .0;
        }
        #[cfg(target_arch = "wasm32")]
        if roblox_editor_core::roblox_editor_settings::mobile_ui() {
            return 32 * 1024 * 1024;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        texture_vram_budget_for(self.device_type, self.vram_bytes, self.weak_reason().is_some())
    }

    /// Starting maximum dimension for uploaded part textures before budget
    /// pressure steps it down further. Capable > 3 GiB GPUs upload full size.
    pub fn initial_texture_max_dim(&self) -> u32 {
        #[cfg(target_os = "android")]
        {
            return if android_is_low_ram() { 256 } else { 512 };
        }
        #[cfg(target_os = "ios")]
        {
            return if ios_is_low_ram() { 256 } else { 512 };
        }
        #[cfg(target_arch = "wasm32")]
        if roblox_editor_core::roblox_editor_settings::mobile_ui() {
            return 256;
        }
        #[cfg(target_arch = "wasm32")]
        if web_constrained_gpu() {
            return 512;
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if self.is_low_vram() {
            512
        } else {
            u32::MAX
        }
    }

    /// Why this adapter runs in weak-GPU mode, if it does (before the
    /// ROBLOX_EDITOR_LOWEND override).
    pub fn weak_reason(&self) -> Option<String> {
        #[cfg(target_os = "ios")]
        {
            return Some("iOS unified memory budget".into());
        }
        #[cfg(target_os = "android")]
        {
            return Some(format!("Android mobile GPU ({})", self.name));
        }
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            #[cfg(target_arch = "wasm32")]
            if roblox_editor_core::roblox_editor_settings::mobile_ui() {
                return Some("mobile browser memory budget".into());
            }
            #[cfg(target_arch = "wasm32")]
            if web_constrained_gpu() {
                return Some("constrained mobile/console web GPU".into());
            }
            if self.device_type == wgpu::DeviceType::Cpu {
                return Some("software adapter".into());
            }
            if self.backend == wgpu::Backend::Gl {
                return Some("OpenGL backend".into());
            }
            if old_intel(self.vendor, &self.name) {
                return Some("pre-Skylake Intel graphics".into());
            }
            if old_amd_apu(self.vendor, &self.name) {
                return Some(format!("AMD APU ({})", self.name));
            }
            if self.device_type == wgpu::DeviceType::IntegratedGpu
                && !is_apple_silicon(self.vendor, self.backend, &self.name)
            {
                return Some(format!("integrated GPU ({})", self.name));
            }
            if self.is_low_vram() {
                return Some(format!("low VRAM ({} MiB)", self.vram_bytes.unwrap_or(0) >> 20));
            }
            if self.limits.max_sampled_textures_per_shader_stage < FULL_SAMPLED_TEXTURES
                || self.limits.max_texture_dimension_2d < 8192
            {
                return Some(format!(
                    "downlevel limits ({} sampled textures per stage, {} px textures)",
                    self.limits.max_sampled_textures_per_shader_stage, self.limits.max_texture_dimension_2d
                ));
            }
            None
        }
    }
}

const APPLE_VENDOR: u32 = 0x106b;

fn is_apple_silicon(vendor: u32, backend: wgpu::Backend, name: &str) -> bool {
    vendor == APPLE_VENDOR
        || ((backend == wgpu::Backend::Metal || (vendor == 0 && backend == wgpu::Backend::BrowserWebGpu))
            && name.get(..5).is_some_and(|prefix| prefix.eq_ignore_ascii_case("apple")))
}

pub(crate) fn texture_vram_budget_for(
    device_type: wgpu::DeviceType,
    vram_bytes: Option<u64>,
    weak: bool,
) -> usize {
    const MIB: u64 = 1024 * 1024;
    let bytes = match vram_bytes {
        Some(v) if device_type == wgpu::DeviceType::DiscreteGpu => {
            // Keep headroom for GUI/FX textures, render targets, shadow maps,
            // meshes, pipelines, egui and driver overhead:
            //   2 GiB MX150 -> 512 MiB parts (+ 256 MiB GUI/FX + 128 MiB mips = 896 MiB)
            //   4 GiB       -> 1433 MiB parts
            //  16 GiB       -> 6553 MiB parts
            let pct = if v <= LOW_VRAM_BYTES { 25 } else { 40 };
            let share = v * pct / 100;
            let headroom = v.saturating_sub(1024 * MIB);
            let floor = if v >= 512 * MIB { 192 * MIB } else { v / 4 };
            share.min(headroom).max(floor)
        }
        Some(v) => (v * 35 / 100).clamp(256 * MIB, 4096 * MIB),
        None => {
            #[cfg(target_arch = "wasm32")]
            {
                match weak {
                    false => 512 * MIB,
                    true if web_desktop() => 256 * MIB,
                    true => 96 * MIB,
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                if weak { 384 * MIB } else { 2048 * MIB }
            }
        }
    };
    bytes.min(usize::MAX as u64) as usize
}

/// GPU memory budget (bytes) for GUI + 3D effect (`egui_texid_Managed`)
/// textures. `ROBLOX_EDITOR_GUI_VRAM_MB=0` disables the cap.
pub(crate) fn gui_vram_budget_for(
    device_type: wgpu::DeviceType,
    vram_bytes: Option<u64>,
    weak: bool,
) -> usize {
    const MIB: u64 = 1024 * 1024;
    let bytes = match vram_bytes {
        Some(v) if device_type == wgpu::DeviceType::DiscreteGpu => {
            // 2 GiB -> 256 MiB, 4 GiB -> 512 MiB, 8 GiB -> 1024 MiB, 16 GiB -> 2048 MiB.
            (v / 8).clamp(128 * MIB, 2048 * MIB)
        }
        Some(v) => (v / 10).clamp(192 * MIB, 2048 * MIB),
        None => {
            #[cfg(target_arch = "wasm32")]
            {
                match weak {
                    false => 256 * MIB,
                    true if web_desktop() => 128 * MIB,
                    true => 64 * MIB,
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                if weak { 256 * MIB } else { 1024 * MIB }
            }
        }
    };
    bytes.min(usize::MAX as u64) as usize
}

/// True when the active adapter is a low-VRAM discrete GPU (<= 3 GiB).
pub fn is_low_vram_global() -> bool {
    GLOBAL_LOW_VRAM.load(Ordering::Relaxed)
}

/// Process-wide GPU memory budget (bytes) for GUI & 3D effect textures.
pub fn gui_vram_budget() -> usize {
    if let Ok(v) = std::env::var("ROBLOX_EDITOR_GUI_VRAM_MB") {
        if let Ok(mb) = v.trim().parse::<u64>() {
            return if mb == 0 { usize::MAX } else { (mb as usize).saturating_mul(1024 * 1024) };
        }
    }
    #[cfg(target_os = "android")]
    {
        return android_vram_budgets_for(android_total_ram_bytes(), android_is_low_ram()).1;
    }
    #[cfg(target_os = "ios")]
    {
        return ios_vram_budgets_for(
            roblox_editor_core::platform::ios_total_ram_bytes(),
            roblox_editor_core::ios_ffi::low_memory(),
        )
        .1;
    }
    #[cfg(target_arch = "wasm32")]
    if roblox_editor_core::roblox_editor_settings::mobile_ui() {
        return 24 * 1024 * 1024;
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let raw = GLOBAL_VRAM_BYTES.load(Ordering::Relaxed);
        let vram = (raw > 0).then_some(raw);
        let dtype = if GLOBAL_DISCRETE.load(Ordering::Relaxed) {
            wgpu::DeviceType::DiscreteGpu
        } else {
            wgpu::DeviceType::IntegratedGpu
        };
        gui_vram_budget_for(dtype, vram, roblox_editor_core::roblox_editor_settings::weak_gpu())
    }
}

/// Process-wide GPU memory budget (bytes) for `WorldGuiPass` mipmap copies.
pub fn world_gui_mips_budget() -> usize {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        // Mobile shares CPU + GPU RAM; sample base textures directly instead of
        // holding duplicate mipmapped copies.
        return 0;
    }
    #[cfg(target_arch = "wasm32")]
    if roblox_editor_core::roblox_editor_settings::weak_gpu() && !web_desktop() {
        // Mobile browsers (especially iOS Safari) run under strict ~350–500 MB
        // process Jetsam limits; skip duplicate mipmapped copies of world GUI /
        // particle textures and sample the base textures directly instead.
        return 0;
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let b = gui_vram_budget();
        if b == usize::MAX { usize::MAX } else { (b / 4).clamp(64 * 1024 * 1024, 256 * 1024 * 1024) }
    }
}

/// Intel's Gen7/Gen7.5/Gen8 graphics (HD 2500/4000, HD 4200-5200 Haswell,
/// HD 5300-6300 and Iris 5100-6200 Broadwell, Bay Trail's unnumbered "HD
/// Graphics"): no Vulkan on Windows, DX12 only on old Haswell drivers.
/// Skylake's HD 5xx and every UHD / Iris Xe / Arc are not old.
pub fn old_intel(vendor: u32, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if vendor != 0x8086 && !lower.contains("intel") {
        return false;
    }
    if lower.contains("uhd") || lower.contains("xe") || lower.contains("arc") {
        return false;
    }
    // Linux names the chip: "Intel(R) HD Graphics 4600 (HSW GT2)", "Mesa
    // Intel(R) HD Graphics 4600 (HSW GT2)", "... (BDW GT2)", "(IVB GT2)".
    for gen in ["(hsw", "(ivb", "(bdw", "(byt", "(chv", "(snb", "(ilk", "hsw gt", "ivb gt", "bdw gt"] {
        if lower.contains(gen) {
            return true;
        }
    }
    if !(lower.contains("hd graphics") || lower.contains("iris")) {
        return false;
    }
    let number: Option<u32> = lower
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .find(|n| *n >= 100);
    match number {
        // "Intel(R) HD Graphics" alone: Bay Trail / Cherry Trail / Ivy Bridge.
        None => lower.contains("hd graphics"),
        Some(n) => (2000..=6300).contains(&n),
    }
}

/// AMD APUs (A-series / E-series Kaveri / Carrizo / Bristol Ridge "Radeon R2..R9
/// Graphics" and Ryzen "Radeon Vega 3..11 / RX Vega 10..11 Graphics"). Some
/// Windows/Vulkan/DX12 drivers report these integrated GPUs with carved-out UMA
/// framebuffers as `DiscreteGpu` or `Other`, bypassing the `IntegratedGpu`
/// check. Discrete Radeon RX/Pro cards and numbered discrete R5/R7/R9 GPUs
/// (e.g. `R7 260X`, `R9 290`, `RX Vega 56/64`, `RX 9070`) are excluded.
pub fn old_amd_apu(vendor: u32, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if vendor != 0x1002 && !lower.contains("amd") && !lower.contains("radeon") {
        return false;
    }
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    // Exclude workstation/discrete product families.
    if tokens.iter().any(|&t| matches!(t, "pro" | "fury" | "nano" | "vii" | "instinct" | "firepro" | "frontier")) {
        return false;
    }
    // Vega APUs: "Vega 3", "Vega 6", "Vega 8", "RX Vega 10", "RX Vega 11"
    // (discrete RX Vega cards are 56/64 or unnumbered "RX Vega").
    for w in tokens.windows(2) {
        if w[0] == "vega" {
            if let Ok(n) = w[1].parse::<u32>() {
                if (1..=11).contains(&n) {
                    return true;
                }
            }
        }
    }
    // Pre-Ryzen A-series / E-series APUs: "Radeon (TM) R2..R9 Graphics".
    // Exclude discrete RX cards and discrete numbered R-series ("R7 260X", "R9 290", "R7 200 Series").
    if tokens.contains(&"rx") {
        return false;
    }
    for w in tokens.windows(2) {
        if matches!(w[0], "r2" | "r3" | "r4" | "r5" | "r6" | "r7" | "r8" | "r9") && w[1] == "graphics" {
            return true;
        }
    }
    false
}

/// The limits Roblox editor asks of `adapter`: wgpu's defaults with 24 sampled
/// textures per stage and 8192-pixel textures where the adapter has them
/// (every Vulkan / DX12 / Metal GPU of the last decade: unchanged), else
/// the same with each limit lowered to what the adapter offers, so the
/// device never fails for a limit (OpenGL's 16 textures, WARP's, ...).
pub fn required_limits(adapter_limits: &wgpu::Limits) -> wgpu::Limits {
    let full = wgpu::Limits {
        max_sampled_textures_per_shader_stage: FULL_SAMPLED_TEXTURES,
        max_texture_dimension_2d: 8192,
        ..wgpu::Limits::default()
    };
    if full.check_limits(adapter_limits) {
        full
    } else {
        full.or_worse_values_from(adapter_limits)
    }
}

/// ROBLOX_EDITOR_LOWEND=1 forces weak-GPU mode, =0 turns it off.
pub fn lowend_override() -> Option<bool> {
    match std::env::var("ROBLOX_EDITOR_LOWEND").ok()?.trim() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

/// Decide weak-GPU mode for this device and log it under `roblox_editor::gpu`.
/// Returns whether it is on.
pub fn decide_lowend(caps: &GpuCaps) -> bool {
    GLOBAL_VRAM_BYTES.store(caps.vram_bytes.unwrap_or(0), Ordering::Relaxed);
    GLOBAL_LOW_VRAM.store(caps.is_low_vram(), Ordering::Relaxed);
    GLOBAL_DISCRETE.store(caps.device_type == wgpu::DeviceType::DiscreteGpu, Ordering::Relaxed);
    let reason = caps.weak_reason();
    let forced = lowend_override();
    let on = forced.unwrap_or(reason.is_some());
    let why = match (forced, &reason) {
        (Some(true), _) => "ROBLOX_EDITOR_LOWEND=1".to_string(),
        (Some(false), Some(r)) => format!("ROBLOX_EDITOR_LOWEND=0 (would be on: {r})"),
        (Some(false), None) => "ROBLOX_EDITOR_LOWEND=0".to_string(),
        (None, Some(r)) => r.clone(),
        (None, None) => "capable GPU".to_string(),
    };
    if let Some(vram) = caps.vram_bytes {
        log::info!(
            target: "roblox_editor::gpu",
            "GPU memory: {} MiB (part textures {} MiB, GUI/FX textures {} MiB, FX mips {} MiB)",
            vram >> 20,
            caps.texture_vram_budget() >> 20,
            gui_vram_budget() >> 20,
            world_gui_mips_budget() >> 20,
        );
    }
    if on {
        log::info!(
            target: "roblox_editor::gpu",
            "weak-GPU mode on ({why}): Automatic quality from level 1 (no HBAO, sun or light shadows, clouds, grass, depth of field, bloom or scene probe until frame times allow); ROBLOX_EDITOR_LOWEND=0 turns it off"
        );
    } else {
        log::info!(target: "roblox_editor::gpu", "weak-GPU mode off ({why})");
    }
    if !caps.sampled_msaa() {
        log::info!(target: "roblox_editor::gpu", "no sampled multisample textures ({:?}): 3D view without MSAA", caps.backend);
    }
    if !caps.compute() {
        log::info!(target: "roblox_editor::gpu", "no compute shaders: skinned meshes drawn at rest");
    }
    if caps.reduced_bindings() {
        log::info!(
            target: "roblox_editor::gpu",
            "reduced shader bindings ({:?}, {} sampled textures per stage): local light shadows in the sun's atlas, no scene probe blending or BRDF table (analytic fit)",
            caps.backend, caps.limits.max_sampled_textures_per_shader_stage
        );
    }
    if caps.tight_bindings() {
        log::info!(
            target: "roblox_editor::gpu",
            "tight shader bindings ({:?}, {}): dropping glass refraction, indoor probe, and voxel occupancy textures to stay <= 13 fragment texture units",
            caps.backend, caps.name
        );
    }
    on
}

mod adapters;
mod backend;
mod test_gpu;
pub use adapters::{adapter_rank, discrete_headroom, force_fallback, is_software, rank_adapters, wanted_adapter_name};
pub use test_gpu::{software_only, test_adapter, HARDWARE_SWITCH};
pub use backend::{
    block_on, compact_mat_params, depth_as_float, depth_loads_as_float, depth_sample_type,
    depth_nearest_sampler, depth_sampler_layout_entry, safe_d2_array_layers, safe_d2_array_layers_for,
    single_context_backend_for, gl_shader, pop_error_scope, shader_for, single_context_backend, single_layer_arrays_break,
};
#[cfg(not(target_arch = "wasm32"))]
pub use backend::probe_gles_3d_render;

#[cfg(test)]
mod tests;
