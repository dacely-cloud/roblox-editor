//! The interactive host can answer a miss after the frame that discovered it.
//! VM workers and standalone sessions keep their synchronous offline behavior.
use super::{asset_ref, content_track, generated, place_content_ok};
use crate::studio_vfs::{self, PREVIEW_ASSET_LIMIT};
use crate::time::{Duration, Instant};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, LazyLock, Mutex, Weak,
};

static ENABLED: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicBool = AtomicBool::new(false);
static REQUESTS: LazyLock<Mutex<HashMap<u64, Request>>> = LazyLock::new(Default::default);
type ResultSlot = Mutex<Option<bool>>;

struct Request {
    started: Instant,
    texture: bool,
    subscribers: Vec<Weak<ResultSlot>>,
    failed: bool,
    /// The host said no itself: a file that only takes long still comes.
    refused: bool,
}

/// Called only by interactive hosts that send terminal replies for missing assets.
pub fn enable() {
    if crate::offline::enabled() {
        ENABLED.store(true, Ordering::Release);
    }
}

/// Whether the host of this preview delivers files after a miss.
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

fn apply(id: u64, action: impl FnOnce(&mut Request)) -> bool {
    let mut requests = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    if studio_vfs::preview_wait(id).is_none() {
        return false;
    }
    // Only the VFS's bounded, already authorized set of reported IDs can be pending.
    if requests.len() >= PREVIEW_ASSET_LIMIT && !requests.contains_key(&id) {
        return false;
    }
    let entry = requests.entry(id).or_insert_with(|| Request {
        started: Instant::now(),
        texture: false,
        subscribers: Vec::new(),
        failed: false,
        refused: false,
    });
    if entry.failed {
        return false;
    }
    action(entry);
    PENDING.store(true, Ordering::Release);
    true
}

/// Whether the host may still answer for `uri`, which is missing now.
pub fn waiting(uri: &str, texture: bool) -> bool {
    studio_vfs::coming_from_beside(uri)
        || ENABLED.load(Ordering::Acquire)
            && asset_ref(uri)
                .filter(|a| a.version.is_none())
                .is_some_and(|a| apply(a.id, |entry| entry.texture |= texture))
}

/// Join the host request directly. No download thread, blocking wait or Luau reference.
pub(super) fn preload(uri: &str, slot: &Arc<ResultSlot>) -> bool {
    if !ENABLED.load(Ordering::Acquire) || !place_content_ok(uri) {
        return false;
    }
    let Some(asset) = asset_ref(uri).filter(|a| a.version.is_none()) else {
        return false;
    };
    if generated(uri).is_some()
        || studio_vfs::read_uri(uri).is_some()
        || studio_vfs::want_rbx_asset(asset.id)
    {
        content_track(uri, 2);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(true);
        return true;
    }
    if apply(asset.id, |entry| {
        entry.subscribers.retain(|w| w.strong_count() != 0);
        if entry.subscribers.len() < PREVIEW_ASSET_LIMIT {
            entry.subscribers.push(Arc::downgrade(slot));
        } else {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(false);
        }
    }) {
        return true;
    }
    // Already rejected, or outside the bounded set of reportable IDs.
    // A reply may also have installed the bytes between the two lookups.
    let ok = studio_vfs::want_rbx_asset(asset.id);
    content_track(uri, if ok { 2 } else { 3 });
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(ok);
    true
}

/// A failed public lookup can still be supplied later by an approved local import.
pub fn finish(id: u64, success: bool) -> bool {
    if !ENABLED.load(Ordering::Acquire) {
        return false;
    }
    // A mesh or runtime lookup can have reported the miss before the first
    // preload. Remember its rejection so a later preload cannot wait forever.
    if !success && !apply(id, |_| {}) {
        return false;
    }
    let (texture, subscribers) = {
        let mut requests = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(request) = requests.get_mut(&id) else {
            return false;
        };
        if request.failed && !success {
            return false;
        }
        request.failed = !success;
        let result = (request.texture, std::mem::take(&mut request.subscribers));
        if success {
            requests.remove(&id);
        }
        PENDING.store(requests.values().any(|r| !r.failed), Ordering::Release);
        result
    };
    content_track(&format!("rbxassetid://{id}"), if success { 2 } else { 3 });
    for slot in subscribers.into_iter().filter_map(|w| w.upgrade()) {
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(success);
    }
    texture && !success
}

/// The host answered that it has no such file, which `finish` was told.
pub fn refuse(id: u64) {
    if let Some(request) = REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&id) {
        request.refused = true;
    }
}

pub fn refused(id: u64) -> bool {
    REQUESTS.lock().unwrap_or_else(|e| e.into_inner()).get(&id).is_some_and(|request| request.refused)
}

/// Protect a game from a dropped host reply. The ordinary preload deadline still
/// bounds the script's own wait. No clock read on frames without pending assets.
pub fn expired() -> Vec<u64> {
    if !PENDING.load(Ordering::Acquire) {
        return Vec::new();
    }
    let now = Instant::now();
    REQUESTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter_map(|(&id, r)| {
            (!r.failed && now.saturating_duration_since(r.started) >= Duration::from_secs(20))
                .then_some(id)
        })
        .collect()
}
