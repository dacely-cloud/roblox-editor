//! Readiness of Sound instances whose assets are already in the preview.
use super::{
    audio_allowed, probe_len, sound_len_cached, start_sound_len, take_sync_decode, GotLen,
};
use roblox_editor_core::{assets, studio_vfs};

/// Built-in Studio clips keep their eager loader. Merely assigning a numeric ID
/// must never start network or disk work on the script thread.
pub(super) fn initial_length(id: &str) -> Option<GotLen> {
    if id.starts_with("rbxasset://") && !roblox_editor_core::embedded_assets::address::is_ours(id) {
        Some(start_sound_len(id, true))
    } else {
        resident_length(id)
    }
}

/// As for a parented clone of an already loaded Sound, a small local clip can
/// expose its duration in the same script turn. Otherwise preserve the normal
/// media queue, including delayed host replies and the frame's decode limit.
pub(super) fn resident_length(id: &str) -> Option<GotLen> {
    if id.trim().is_empty() || !audio_allowed(id) {
        return None;
    }
    if let Some(secs) = sound_len_cached(id) {
        return Some(GotLen::Ready(secs));
    }
    let asset = assets::asset_ref(id)?;
    if asset.version.is_some() {
        return None;
    }
    let bytes = studio_vfs::cached_rbx_asset(asset.id)?;
    if !take_sync_decode(bytes.len()) {
        return None;
    }
    Some(probe_len(id, bytes, true))
}
