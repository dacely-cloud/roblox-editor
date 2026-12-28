//! Says which GPU Roblox editor runs on and why it lost it. A lost device (driver
//! reset, a Windows TDR on a long frame, out of GPU memory) used to surface
//! as an egui-wgpu staging-buffer panic with no cause; now the reason goes to
//! the diagnostic log and the crash report.

use egui_wgpu::wgpu;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

static ADAPTER: OnceLock<String> = OnceLock::new();
static LOST: OnceLock<String> = OnceLock::new();

/// Called directly from wgpu, since a lost device may never present another frame.
#[cfg(target_os = "android")]
static ANDROID_LOSS_HANDLER: OnceLock<fn(wgpu::Backend)> = OnceLock::new();

#[cfg(target_os = "android")]
pub fn on_android_device_loss(handler: fn(wgpu::Backend)) {
    let _ = ANDROID_LOSS_HANDLER.set(handler);
}

/// Set once any GPU allocation hits OutOfMemory (uncaptured or caught by a
/// scoped fallback). Tells the renderer to step down heavy optional features
/// (4× MSAA, HBAO, DoF, extra mip copies) and compact texture resolution so
/// particles, beams, trails, world GUIs and `egui_wgpu` keep drawing.
static OOM_SEEN: AtomicBool = AtomicBool::new(false);
/// Set while the OS reports tight memory pressure (e.g. an iOS memory warning
/// with low Jetsam headroom). Unlike a hardware `wgpu::Error::OutOfMemory`,
/// this clears via [`clear_memory_pressure`] once headroom recovers or the
/// user switches places so transient warnings never permanently lock the
/// renderer to 128 px textures.
static PRESSURE_SEEN: AtomicBool = AtomicBool::new(false);
/// Monotonically bumped on every `OutOfMemory` or cache-reclaim event so
/// texture/mip/target caches immediately reclaim optional VRAM instead of
/// shutting down effects.
static OOM_EPOCH: AtomicU64 = AtomicU64::new(0);
/// The first GPU error nothing captured (out of memory, validation), for the
/// editor's Output; taken once.
static UNCAPTURED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Most recent uncaptured GPU error summary, kept so `check()` can include
/// the exact failing `wgpu` call and label if the device is subsequently lost.
static LAST_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static UNCAPTURED_COUNT: AtomicUsize = AtomicUsize::new(0);
/// Validation and internal errors so far, and the first one's text. The GPU
/// drops the work they are in, so the picture stays what it was.
static REFUSED_COUNT: AtomicUsize = AtomicUsize::new(0);
static REFUSED: OnceLock<String> = OnceLock::new();

fn summarize_error(detail: &str) -> String {
    let mut summary = String::new();
    for line in detail.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !summary.is_empty() {
            summary.push_str(" | ");
        }
        summary.push_str(line);
        if summary.len() >= 320 {
            summary.truncate(summary.floor_char_boundary(320));
            summary.push('…');
            break;
        }
    }
    summary
}

fn describe(info: &wgpu::AdapterInfo) -> String {
    format!(
        "{} ({:?}, {:?}, driver {} {})",
        info.name, info.backend, info.device_type, info.driver, info.driver_info
    )
}

/// Log the adapter and watch the device for loss. Call once per device.
pub fn watch(adapter: &wgpu::Adapter, device: &wgpu::Device) {
    // Ignore allocator errors from a rejected adapter during startup.
    let _ = roblox_editor_core::diagnostics::take_gpu_allocator_error();
    let info = adapter.get_info();
    #[cfg(target_os = "android")]
    let backend = info.backend;
    let gpu = describe(&info);
    log::info!(target: "roblox_editor::gpu", "GPU: {gpu}");
    let _ = ADAPTER.set(gpu);
    // wgpu's default for an error no error scope catches is a panic: an
    // allocation the GPU refused (a 2.4M-instance place on an RTX 4070 Ti,
    // 2026-11-22: "wgpu error: Out of Memory" in Device::create_texture)
    // took the whole editor down. Log it with what failed and keep going;
    // the resource that failed just doesn't draw.
    device.on_uncaptured_error(std::sync::Arc::new(|error: wgpu::Error| {
        let n = UNCAPTURED_COUNT.fetch_add(1, Ordering::Relaxed);
        let gpu = ADAPTER.get().map(String::as_str).unwrap_or("unknown GPU");
        let kind = match &error {
            wgpu::Error::OutOfMemory { .. } => {
                OOM_SEEN.store(true, Ordering::Relaxed);
                OOM_EPOCH.fetch_add(1, Ordering::Relaxed);
                "out of GPU memory"
            }
            wgpu::Error::Validation { .. } => "GPU validation error",
            wgpu::Error::Internal { .. } => "internal GPU error",
        };
        if !matches!(error, wgpu::Error::OutOfMemory { .. }) {
            REFUSED.get_or_init(|| {
                let text = error.to_string();
                let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
                format!("{kind}: {}", lines.join(" | ")).chars().take(400).collect()
            });
            REFUSED_COUNT.fetch_add(1, Ordering::Relaxed);
        }
        // Every one goes to the diagnostic log (the first 200 in full).
        if n < 200 {
            log::error!(target: "roblox_editor::gpu", "{kind} on {gpu}: {error:?}");
        }
        let summary = summarize_error(&error.to_string());
        if !summary.is_empty() {
            if let Ok(mut last) = LAST_ERROR.lock() {
                *last = Some(format!("{kind}: {summary}"));
            }
        }
        if n == 0 {
            if let Ok(mut slot) = UNCAPTURED.lock() {
                if slot.is_none() {
                    *slot = Some(format!(
                        "{kind} on {gpu}: {summary}. Some parts or textures may not draw; the diagnostic log has the details."
                    ));
                }
            }
        }
    }));
    device.set_device_lost_callback(move |reason, message| {
        if matches!(reason, wgpu::DeviceLostReason::Destroyed) {
            return;
        }
        let gpu = ADAPTER.get().map(String::as_str).unwrap_or("unknown GPU");
        LOST.get_or_init(|| {
            // Freeze the cause now. Later writes and unmaps on destroyed
            // resources can produce many unrelated validation errors.
            let allocator = roblox_editor_core::diagnostics::take_gpu_allocator_error();
            let last = LAST_ERROR.lock().ok().and_then(|g| g.clone());
            let why = format!("GPU device lost on {gpu}: {message}");
            let report = format_device_lost_panic(&why, allocator.as_deref().or(last.as_deref()));
            log::error!(target: "roblox_editor::gpu", "{report}");
            #[cfg(target_os = "android")]
            if let Some(handler) = ANDROID_LOSS_HANDLER.get() {
                handler(backend);
            }
            report
        });
    });
}

/// True once any GPU allocation has reported `OutOfMemory`, or while the OS
/// reports tight memory pressure (`note_memory_pressure(..., true)`).
/// Used to keep heavy optional features (4× MSAA, HBAO, DoF, extra mip copies)
/// stepped down so VRAM does not bounce back into OOM — never to stop drawing
/// particles, beams, trails, or world GUIs.
pub fn oom_seen() -> bool {
    OOM_SEEN.load(Ordering::Relaxed) || PRESSURE_SEEN.load(Ordering::Relaxed)
}

/// Incremented on every `OutOfMemory` or cache-reclaim event so caches
/// immediately reclaim optional GPU memory (mip copies, unused GUI/FX
/// textures, DoF targets).
pub fn oom_epoch() -> u64 {
    OOM_EPOCH.load(Ordering::Relaxed)
}

/// Triggers one-shot optional VRAM cache compaction (GUI/WorldGui mips, DoF
/// targets) without latching `oom_seen()`. Used on place switches and
/// non-tight memory trims.
pub fn bump_pressure_epoch() {
    OOM_EPOCH.fetch_add(1, Ordering::Relaxed);
}

/// Record a host OS memory-pressure notification (such as iOS
/// `UIApplicationDidReceiveMemoryWarningNotification`). Always bumps
/// `oom_epoch()` so optional GPU caches compact immediately; only activates
/// the stepped-down `oom_seen()` latch when `tight` is true (low headroom),
/// and that latch can later clear via [`clear_memory_pressure`] once headroom
/// recovers.
pub fn note_memory_pressure(label: &str, detail: &str, tight: bool) {
    OOM_EPOCH.fetch_add(1, Ordering::Relaxed);
    if tight {
        let first = !PRESSURE_SEEN.swap(true, Ordering::Relaxed);
        if first {
            let gpu = ADAPTER.get().map(String::as_str).unwrap_or("unknown GPU");
            log::warn!(
                target: "roblox_editor::gpu",
                "tight OS memory pressure ({label}) on {gpu}: {detail}; stepping down optional GPU caches"
            );
        }
    } else {
        log::info!(
            target: "roblox_editor::gpu",
            "transient OS memory warning ({label}): {detail}; trimming optional GPU caches without latching OOM"
        );
    }
}

/// Clears a transient OS memory-pressure latch once headroom has comfortably
/// recovered or a new place is loaded. Hardware `wgpu::Error::OutOfMemory`
/// stays latched.
pub fn clear_memory_pressure() {
    if PRESSURE_SEEN.swap(false, Ordering::Relaxed) {
        log::info!(
            target: "roblox_editor::gpu",
            "OS memory headroom recovered; clearing transient memory-pressure GPU step-down"
        );
    }
}

/// Record an `OutOfMemory` caught by a scoped allocation fallback so the
/// renderer reclaims optional caches and compacts texture resolution instead
/// of halting effects or producing black frames.
pub fn mark_oom(label: &str, detail: &str) {
    let first = !OOM_SEEN.swap(true, Ordering::Relaxed);
    OOM_EPOCH.fetch_add(1, Ordering::Relaxed);
    let gpu = ADAPTER.get().map(String::as_str).unwrap_or("unknown GPU");
    if first {
        log::warn!(target: "roblox_editor::gpu", "GPU memory tight while allocating {label} on {gpu}: {detail}");
        if let Ok(mut slot) = UNCAPTURED.lock() {
            if slot.is_none() {
                *slot = Some(format!(
                    "GPU memory tight on {gpu} ({label}): compacting textures and trimming optional caches to keep rendering."
                ));
            }
        }
    }
}

/// Log once when GUI/FX texture uploads reach their VRAM budget and begin
/// LRU eviction / resolution compaction.
pub fn warn_gui_budget(used_bytes: usize, budget_bytes: usize) {
    log::warn!(
        target: "roblox_editor::gpu",
        "GUI/FX texture VRAM budget reached ({} / {} MiB); evicting unused textures and compacting resolution",
        used_bytes >> 20,
        budget_bytes >> 20,
    );
}

/// Log when optional VRAM caches are purged to recover from memory pressure.
pub fn note_vram_reclaimed(label: &str, bytes: usize) {
    if bytes > 0 {
        log::info!(
            target: "roblox_editor::gpu",
            "reclaimed {} KiB of GPU memory from {label}",
            bytes >> 10,
        );
    }
}

/// The first uncaptured GPU error, once (for a warning in Output).
pub fn take_uncaptured() -> Option<String> {
    UNCAPTURED.lock().ok()?.take()
}

/// How much work the GPU has refused as invalid.
pub fn refused_count() -> usize {
    REFUSED_COUNT.load(Ordering::Relaxed)
}

/// What the first refusal said, without the adapter's name.
pub fn refused() -> Option<&'static str> {
    REFUSED.get().map(String::as_str)
}

/// Why the device was lost, once it has been.
pub fn lost() -> Option<&'static str> {
    LOST.get().map(String::as_str)
}

/// How often a wait for the GPU looks whether the device is gone.
const WAIT_STEP: std::time::Duration = std::time::Duration::from_secs(1);

/// Waits until the GPU has done all submitted work. There is no time limit:
/// slow work is let finish. But a loss that another thread hears of ends the
/// wait with its reason (a driver that resets may leave this wait unanswered
/// for good), and a wait that goes on is written to the log, not silent.
/// A browser finishes GPU work only between its tasks, so there this asks once.
pub fn wait(device: &wgpu::Device) -> Result<(), String> {
    if cfg!(target_arch = "wasm32") {
        return device.poll(wgpu::PollType::wait_indefinitely()).map(|_| ()).map_err(|e| e.to_string());
    }
    wait_until(
        || match device.poll(wgpu::PollType::Wait { submission_index: None, timeout: Some(WAIT_STEP) }) {
            Ok(_) => Some(Ok(())),
            Err(wgpu::PollError::Timeout) => None,
            Err(e) => Some(Err(e.to_string())),
        },
        lost,
    )
    .inspect_err(|e| log::error!(target: "roblox_editor::gpu", "Waiting for the GPU ended without its answer: {e}"))
}

fn wait_until(mut step: impl FnMut() -> Option<Result<(), String>>, lost: impl Fn() -> Option<&'static str>) -> Result<(), String> {
    let mut steps = 0u32;
    loop {
        let done = step();
        // (after the step: it is often what hears of the loss)
        if let Some(why) = lost() {
            return Err(why.to_owned());
        }
        if let Some(done) = done {
            return done;
        }
        steps += 1;
        // 8 s, 16 s, 32 s...
        if steps >= 8 && steps.is_power_of_two() {
            log::warn!(target: "roblox_editor::gpu", "The GPU has not finished its work for {steps} s; still waiting");
        }
    }
}

fn format_device_lost_panic(why: &str, last_error: Option<&str>) -> String {
    let context = last_error
        .filter(|s| !s.is_empty())
        .map(|s| format!(" (last GPU error: {s})"))
        .unwrap_or_default();
    #[cfg(target_arch = "wasm32")]
    {
        format!("{why}{context}. The browser lost the WebGPU device; reload with ?webgl=1 to use WebGL2.")
    }
    #[cfg(target_os = "android")]
    {
        format!("{why}{context}. Restart Roblox editor. If this continues, switch Graphics Mode between Vulkan and OpenGL.")
    }
    #[cfg(target_os = "ios")]
    {
        format!("{why}{context}. Restart Roblox editor.")
    }
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    {
        format!("{why}{context}. Update the graphics driver; WGPU_BACKEND=dx12 or WGPU_BACKEND=vulkan picks the other graphics API.")
    }
}

/// Call at the top of a frame: once the device is lost nothing more can be
/// drawn, so stop with the reason in the crash report (shown on the next
/// start) instead of a frozen window.
pub fn check() {
    if let Some(report) = lost() {
        panic!("{report}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_wait_ends_with_the_work_or_with_the_loss_but_never_by_the_clock() {
        // Slow work is let finish, however many steps it takes.
        let mut left = 1000;
        let slow = || {
            left -= 1;
            (left == 0).then_some(Ok(()))
        };
        assert_eq!(wait_until(slow, || None), Ok(()));
        // The loss heard of elsewhere ends a wait the driver never answers.
        let asked = std::cell::Cell::new(0);
        let gone = || (asked.get() >= 3).then_some("GPU device lost on X: reset");
        let never = || {
            asked.set(asked.get() + 1);
            None
        };
        assert_eq!(wait_until(never, gone), Err("GPU device lost on X: reset".to_owned()));
        assert_eq!(asked.get(), 3);
        // The driver's own answer comes back as it is.
        assert_eq!(wait_until(|| Some(Err("no device".to_owned())), || None), Err("no device".to_owned()));
    }

    #[test]
    fn transient_memory_pressure_recovers_without_latching_hardware_oom() {
        let _g = TEST_LOCK.lock().unwrap();
        let prev_oom = OOM_SEEN.swap(false, Ordering::SeqCst);
        let prev_pressure = PRESSURE_SEEN.swap(false, Ordering::SeqCst);

        let e0 = oom_epoch();
        note_memory_pressure("iOS memory warning", "healthy headroom", false);
        assert_eq!(oom_epoch(), e0 + 1);
        assert!(!oom_seen(), "non-tight OS warning must not latch oom_seen");

        note_memory_pressure("iOS memory warning", "tight headroom", true);
        assert_eq!(oom_epoch(), e0 + 2);
        assert!(oom_seen(), "tight OS warning should step down optional GPU caches");

        clear_memory_pressure();
        assert!(!oom_seen(), "clear_memory_pressure should recover from transient OS warning");

        // Hardware OOM remains latched even after clear_memory_pressure.
        OOM_SEEN.store(true, Ordering::SeqCst);
        clear_memory_pressure();
        assert!(oom_seen(), "hardware GPU OOM must remain latched");

        OOM_SEEN.store(prev_oom, Ordering::SeqCst);
        PRESSURE_SEEN.store(prev_pressure, Ordering::SeqCst);
    }

    #[test]
    fn device_lost_panic_includes_last_uncaptured_gpu_error() {
        let with_err = format_device_lost_panic(
            "GPU device lost on PowerVR Rogue GE8320: Out of memory",
            Some("out of GPU memory: In Device::create_render_pipeline, label = 'effects particles'"),
        );
        assert!(with_err.contains("GPU device lost on PowerVR Rogue GE8320: Out of memory"));
        assert!(with_err.contains("last GPU error: out of GPU memory: In Device::create_render_pipeline"));

        let without_err = format_device_lost_panic("GPU device lost: Out of memory", None);
        assert!(!without_err.contains("last GPU error:"));
    }
}
