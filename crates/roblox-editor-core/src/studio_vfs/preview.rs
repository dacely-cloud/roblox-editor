//! One bounded set of host requests per player. A script can never initiate a download.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, LazyLock, Mutex,
};

/// Clones share a flag so idle tracks need no locks, URI parsing or repeated asset fetches.
#[derive(Clone, Default)]
pub struct PreviewWait(Arc<AtomicBool>);

impl PreviewWait {
    pub fn ready(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    fn wake(&self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Only keep waiting for a miss the preview can actually report. Workers and
/// Studio sessions retain their usual failure semantics.
pub fn preview_wait(id: u64) -> Option<PreviewWait> {
    if !TRACE_MISSES.load(Ordering::Relaxed) {
        return None;
    }
    PREVIEW_MISSES
        .lock()
        .ok()?
        .find(id)
        .filter(|wait| !wait.ready())
        .cloned()
}

pub(super) fn tracing() -> bool {
    TRACE_MISSES.load(Ordering::Relaxed)
}

pub(super) fn record(id: u64) {
    if tracing() && (1..=i64::MAX as u64).contains(&id) {
        if let Ok(mut misses) = PREVIEW_MISSES.lock() {
            misses.record(id);
        }
    }
}

pub(super) fn delivered(id: u64) {
    if tracing() {
        if let Ok(mut misses) = PREVIEW_MISSES.lock() {
            if let Some(wait) = misses.find(id) {
                wait.wake();
            }
            misses.resolved(id);
        }
    }
}

// Only enabled by single-document playtests. Never retain URLs, script
// source, account data, or raw bytes. No lookup can cause a network call.
static TRACE_MISSES: AtomicBool = AtomicBool::new(false);
/// Distinct missing IDs one player reports to its host. Ours, and not a file
/// count: places carry any number of files, and real games ask for thousands.
/// It only stops a script that invents IDs in a loop from growing this table
/// and the host's queue without end (about 1 MiB of IDs). Recording a miss
/// never grants permission to retrieve the corresponding file.
pub const PREVIEW_ASSET_LIMIT: usize = 1 << 17;
static STUDIO_MISSES: LazyLock<Mutex<StudioMisses>> = LazyLock::new(Mutex::default);

/// Built-in files (`rbxasset://`) a game asked an isolated player for in vain:
/// those already reported, and those still to report.
#[derive(Default)]
struct StudioMisses(HashSet<String>, VecDeque<String>);

/// A built-in file this player neither has nor draws itself was wanted for the
/// game. Each path is kept once, for a line in Output.
pub fn missing_studio_file(id: &str) {
    let id = id.trim();
    let builtin = id.get(..11).is_some_and(|s| s.eq_ignore_ascii_case("rbxasset://"));
    if !builtin || !crate::offline::enabled() {
        return;
    }
    if let Ok(mut misses) = STUDIO_MISSES.lock() {
        if misses.0.len() < PREVIEW_ASSET_LIMIT && misses.0.insert(id.to_ascii_lowercase()) {
            misses.1.push_back(id.to_owned());
        }
    }
}

pub fn next_missing_studio_file() -> Option<String> {
    STUDIO_MISSES.lock().ok()?.1.pop_front()
}

static PREVIEW_MISSES: LazyLock<Mutex<PreviewMisses>> = LazyLock::new(Mutex::default);

#[derive(Default)]
struct PreviewMisses {
    // Retain reported IDs across restarts, including inaccessible assets.
    ids: HashMap<u64, PreviewWait>,
    pending: VecDeque<u64>,
}

impl PreviewMisses {
    fn record(&mut self, id: u64) {
        if self.ids.len() < PREVIEW_ASSET_LIMIT {
            self.ids.entry(id).or_insert_with(|| {
                self.pending.push_back(id);
                PreviewWait::default()
            });
        }
    }

    fn resolved(&mut self, id: u64) {
        if let Some(offset) = self.pending.iter().position(|item| *item == id) {
            self.pending.remove(offset);
            if let Some(wait) = self.ids.remove(&id) {
                wait.wake();
            }
        }
    }

    fn find(&self, id: u64) -> Option<&PreviewWait> {
        self.ids.get(&id)
    }

    fn next(&mut self) -> Option<u64> {
        self.pending.pop_front()
    }
}

/// The native child and WASM module have one document per lifetime. Keep
/// deduplication across Restart, including IDs that the account cannot read.
pub fn trace_preview_misses() {
    TRACE_MISSES.store(true, Ordering::Relaxed);
}

/// A later local fallback (for example a built-in motion slot) satisfied the
/// earlier lookup before the host needed to be involved.
pub fn resolved_preview_asset(id: u64) {
    if tracing() {
        if let Ok(mut misses) = PREVIEW_MISSES.lock() {
            misses.resolved(id);
        }
    }
}

/// Drain once per batch of frames. The host must independently authorize
/// retrieval. The caller has no access to the user's Open Cloud connection.
pub fn next_preview_miss() -> Option<u64> {
    PREVIEW_MISSES.lock().ok()?.next()
}

#[test]
fn preview_misses_are_bounded_and_reported_once() {
    let mut misses = PreviewMisses::default();
    misses.record(i64::MAX as u64);
    assert_eq!(misses.next(), Some(i64::MAX as u64));
    misses.record(i64::MAX as u64);
    misses.record(2000);
    misses.resolved(2000);
    assert_eq!(misses.next(), None);
    let past = PREVIEW_ASSET_LIMIT as u64 + 1000;
    for id in 1..past {
        misses.record(id);
    }
    assert_eq!(misses.ids.len(), PREVIEW_ASSET_LIMIT);
    assert_eq!(
        std::iter::from_fn(|| misses.next()).collect::<Vec<_>>(),
        (1..PREVIEW_ASSET_LIMIT as u64).collect::<Vec<_>>()
    );
}

#[test]
fn only_the_delivered_id_wakes_and_sent_ids_remain_deduplicated() {
    let mut misses = PreviewMisses::default();
    let id = 9007199254741029;
    misses.record(id);
    misses.record(id - 1);
    let first = misses.find(id).unwrap().clone();
    let other = misses.find(id - 1).unwrap().clone();
    assert_eq!(misses.next(), Some(id));
    misses.resolved(id - 1);
    assert!(!first.ready());
    assert!(other.ready());
    misses.find(id).unwrap().wake();
    assert!(first.ready());
    misses.record(id);
    assert_eq!(misses.next(), None);
}
