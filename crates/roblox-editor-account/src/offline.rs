//! Process-wide policy for a dedicated Nexa worker or preview WASM instance.
//!
//! Set ROBLOX_EDITOR_NEXA_OFFLINE=1 before launching the native worker, or call
//! enable() at entry before creating any clients or starting any threads.
//! This is intentionally one way. Authenticated work uses a separate process.
//! ROBLOX_EDITOR_OFFLINE remains the independent upstream asset-cache-only switch.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;

static OFFLINE: LazyLock<AtomicBool> = LazyLock::new(|| {
    #[cfg(target_arch = "wasm32")]
    let offline = false;
    #[cfg(not(target_arch = "wasm32"))]
    let offline = std::env::var_os("ROBLOX_EDITOR_NEXA_OFFLINE").is_some_and(|v| v == "1");
    AtomicBool::new(offline)
});

pub const MESSAGE: &str = "Roblox account and network access are disabled in Nexa offline mode";

pub fn enable() {
    OFFLINE.store(true, Ordering::Release);
}

pub fn enabled() -> bool {
    OFFLINE.load(Ordering::Acquire)
}

/// Check before resolving a host, accessing account storage or starting a session.
pub fn require_online() -> crate::Result<()> {
    if enabled() {
        return Err(crate::Error::new(MESSAGE));
    }
    Ok(())
}
