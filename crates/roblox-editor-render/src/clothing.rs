//! The work layered clothing needs once per outfit: trimming the body under it
//! (hsr.rs) and fitting it onto the character (wrap.rs).
//!
//! A frame only asks a [`Desk`]; the work runs on a thread of its own, or in
//! the browser as a task between frames. Every file is read once for all the
//! parts and characters that use it ([`Parsed`]).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use roblox_editor_core::assets;

type Slot<T> = Arc<OnceLock<Result<Arc<T>, String>>>;

/// Files read once, by the hash of their bytes: whoever asks for one that is
/// being read waits for that reading.
pub(crate) struct Parsed<T: 'static> {
    slots: LazyLock<Mutex<HashMap<blake3::Hash, Slot<T>>>>,
    /// Files kept; one more starts over, so a long session holds no pile of outfits.
    keep: usize,
}

impl<T: 'static> Parsed<T> {
    pub(crate) const fn new(keep: usize) -> Self {
        Parsed { slots: LazyLock::new(Default::default), keep }
    }

    pub(crate) fn get(&self, bytes: &[u8], read: impl FnOnce(&[u8]) -> Result<T, String>) -> Result<Arc<T>, String> {
        let hash = blake3::hash(bytes);
        let slot = {
            let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            if slots.len() >= self.keep && !slots.contains_key(&hash) {
                slots.clear();
            }
            slots.entry(hash).or_default().clone()
        };
        slot.get_or_init(|| read(bytes).map(Arc::new)).clone()
    }
}

/// One kind of work.
pub(crate) trait Work: Send + Sized + 'static {
    /// What the asker gets.
    type Made: Clone + Send;
    /// Its thread's name.
    const NAME: &'static str;

    fn desk() -> &'static Desk<Self>;
    /// Every file the job reads.
    fn contents(&self) -> Vec<String>;
    fn run(&self) -> Self::Made;
}

enum State<T> {
    Pending,
    /// A preview's host has these files to hand over still.
    Awaiting(Vec<String>),
    Made(T),
}

/// Where one kind of job is asked for; each is done once.
pub(crate) struct Desk<W: Work> {
    states: LazyLock<Mutex<HashMap<String, State<W::Made>>>>,
}

impl<W: Work> Desk<W> {
    pub(crate) const fn new() -> Self {
        Desk { states: LazyLock::new(Default::default) }
    }

    /// What was made for `key`; None while it is on its way. `job` is called
    /// when it has to be started.
    pub(crate) fn ask(&'static self, key: String, job: impl FnOnce() -> W) -> Option<W::Made> {
        let mut states = self.states.lock().unwrap_or_else(|e| e.into_inner());
        match states.get_mut(&key) {
            Some(State::Made(made)) => return Some(made.clone()),
            Some(State::Pending) => return None,
            Some(State::Awaiting(files)) => {
                *files = undelivered(std::mem::take(files));
                if !files.is_empty() {
                    return None;
                }
            }
            None => {}
        }
        states.insert(key.clone(), State::Pending);
        drop(states);
        self.start(key, job());
        None
    }

    fn finish(&self, key: String, job: &W) {
        let missing = undelivered(job.contents());
        let state = if missing.is_empty() { State::Made(job.run()) } else { State::Awaiting(missing) };
        self.states.lock().unwrap_or_else(|e| e.into_inner()).insert(key, state);
        crate::wrap::bump_generation();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start(&'static self, key: String, job: W) {
        std::thread::Builder::new().name(W::NAME.into()).spawn(move || self.finish(key, &job)).ok();
    }

    #[cfg(target_arch = "wasm32")]
    fn start(&'static self, key: String, job: W) {
        wasm_bindgen_futures::spawn_local(async move {
            for id in job.contents() {
                let _ = assets::prefetch_content_async(&id).await;
            }
            // One job a task, so that frames come between them.
            roblox_editor_core::studio_vfs::sleep_ms(0).await;
            self.finish(key, &job);
        });
    }
}

/// Asks for all of `ids`: those a preview's host may still hand over.
fn undelivered(mut ids: Vec<String>) -> Vec<String> {
    if !roblox_editor_core::offline::enabled() {
        return Vec::new();
    }
    ids.retain(|id| assets::content_blocking(id).is_err() && assets::preview_delivery::waiting(id, false));
    ids
}
