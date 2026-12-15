//! One bounded set of host requests per player. A script can never initiate a download.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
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

pub(super) fn record(id: u64) {
    if TRACE_MISSES.load(Ordering::Relaxed) && (1..=i64::MAX as u64).contains(&id) {
        if let Ok(mut misses) = PREVIEW_MISSES.lock() {
            misses.record(id);
        }
    }
}

pub(super) fn delivered(id: u64) {
    if TRACE_MISSES.load(Ordering::Relaxed) {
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
static PREVIEW_MISSES: Mutex<PreviewMisses> = Mutex::new(PreviewMisses {
    ids: Vec::new(),
    sent: 0,
});

struct PreviewMisses {
    ids: Vec<(u64, PreviewWait)>,
    sent: usize,
}

impl PreviewMisses {
    fn record(&mut self, id: u64) {
        if self.ids.len() < 32 && !self.ids.iter().any(|(number, _)| *number == id) {
            self.ids.push((id, PreviewWait::default()));
        }
    }

    fn resolved(&mut self, id: u64) {
        if let Some(offset) = self.ids[self.sent..]
            .iter()
            .position(|(item, _)| *item == id)
        {
            self.ids.remove(self.sent + offset).1.wake();
        }
    }

    fn find(&self, id: u64) -> Option<&PreviewWait> {
        self.ids
            .iter()
            .find(|(number, _)| *number == id)
            .map(|(_, wait)| wait)
    }

    fn next(&mut self) -> Option<u64> {
        let id = self.ids.get(self.sent)?.0;
        self.sent += 1;
        Some(id)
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
    if TRACE_MISSES.load(Ordering::Relaxed) {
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
    let mut misses = PreviewMisses {
        ids: Vec::new(),
        sent: 0,
    };
    misses.record(i64::MAX as u64);
    assert_eq!(misses.next(), Some(i64::MAX as u64));
    misses.record(i64::MAX as u64);
    misses.record(2000);
    misses.resolved(2000);
    assert_eq!(misses.next(), None);
    for id in 1..1000 {
        misses.record(id);
    }
    assert_eq!(misses.ids.len(), 32);
    assert_eq!(
        std::iter::from_fn(|| misses.next()).collect::<Vec<_>>(),
        (1..32).collect::<Vec<_>>()
    );
}

#[test]
fn only_the_delivered_id_wakes_and_sent_ids_remain_deduplicated() {
    let mut misses = PreviewMisses {
        ids: Vec::new(),
        sent: 0,
    };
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
