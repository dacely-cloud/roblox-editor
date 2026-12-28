//! The work layered clothing needs once per outfit: trimming the body under it
//! (hsr.rs) and fitting it onto the character (wrap.rs).
//!
//! A frame only asks a [`Desk`]; the work runs on a thread of its own, or in
//! the browser on the page's decode workers. Every file is read once for all the
//! parts and characters that use it ([`Parsed`]).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use roblox_editor_core::asset_work::Pace;
#[cfg(not(target_arch = "wasm32"))]
use roblox_editor_core::asset_work::finish;
#[cfg(target_arch = "wasm32")]
use roblox_editor_core::asset_work::SLICE;
use roblox_editor_core::assets;
use roblox_editor_core::time::Instant;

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

    pub(crate) fn clear(&self) {
        self.slots.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// One kind of work.
pub(crate) trait Work: Send + Sized + 'static {
    /// What the asker gets.
    type Made: Clone + Send;
    /// Its thread's name.
    const NAME: &'static str;
    /// Results kept that nobody uses ([`Work::unused`]).
    const SPARE: usize = 64;
    /// How the browser's decode workers do it.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    const AWAY: Option<Away<Self>> = None;

    fn desk() -> &'static Desk<Self>;
    /// Every file the job reads.
    fn contents(&self) -> Vec<String>;
    /// Does it here, giving way where `pace` says so.
    fn run(&self, pace: &Pace) -> impl Future<Output = Self::Made>;
    /// Whether only the desk still holds a result.
    fn unused(made: &Self::Made) -> bool;
    /// Whether it went wrong: tried again when somebody asks later.
    fn failed(_: &Self::Made) -> bool {
        false
    }
}

/// A job as the browser's decode workers do it (offload.rs).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) struct Away<W: Work> {
    pub(crate) kind: u32,
    /// All it takes, files included: a worker shares nothing with this thread.
    pub(crate) pack: fn(&W) -> Result<Vec<u8>, String>,
    /// Reads the worker's answer, or its error.
    pub(crate) read: fn(&W, Result<Vec<u8>, String>) -> W::Made,
}

enum State<T> {
    Pending,
    /// A preview's host has these files to hand over still.
    Awaiting(Vec<String>),
    Made(T),
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    /// It broke the worker that did it: this answer stays, nobody tries again.
    Final(T),
}

/// How long a result nobody uses stays for sure: an outfit's lower layers wait
/// for the upper ones.
const LINGER: Duration = Duration::from_secs(10);

/// When a job that went wrong may be tried again.
const RETRY: Duration = Duration::from_secs(5);

struct Entry<T> {
    state: State<T>,
    /// When it was last asked for.
    asked: Instant,
    since: Instant,
}

struct Shelf<T> {
    entries: HashMap<String, Entry<T>>,
    /// The job under way for each asker, by its key.
    busy: HashMap<String, String>,
    /// Counts the places served: work begun for an earlier one is dropped.
    place: u64,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Shelf { entries: HashMap::new(), busy: HashMap::new(), place: 0 }
    }
}

/// Where one kind of job is asked for; each is done once, and what it made
/// stays for the next who asks.
pub(crate) struct Desk<W: Work> {
    shelf: LazyLock<Mutex<Shelf<W::Made>>>,
}

impl<W: Work> Desk<W> {
    pub(crate) const fn new() -> Self {
        Desk { shelf: LazyLock::new(Default::default) }
    }

    fn shelf(&self) -> MutexGuard<'_, Shelf<W::Made>> {
        self.shelf.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What was made for `key`; None while it is on its way. `job` is called
    /// when it has to be started: for an asker `who`, not before its last one
    /// is done, so a body that keeps growing asks for one size at a time.
    pub(crate) fn ask(&'static self, key: &str, who: Option<&str>, job: impl FnOnce() -> W) -> Option<W::Made> {
        let now = Instant::now();
        let mut shelf = self.shelf();
        let place = shelf.place;
        if let Some(entry) = shelf.entries.get_mut(key) {
            entry.asked = now;
            match &mut entry.state {
                State::Made(made) if !W::failed(made) || entry.since.elapsed() < RETRY => return Some(made.clone()),
                State::Made(_) => {}
                State::Final(made) => return Some(made.clone()),
                State::Pending => return None,
                State::Awaiting(files) => {
                    *files = undelivered(std::mem::take(files));
                    if !files.is_empty() {
                        return None;
                    }
                }
            }
        }
        if let Some(who) = who {
            if shelf.busy.contains_key(who) {
                return None;
            }
            shelf.busy.insert(who.to_string(), key.to_string());
        }
        shelf.entries.insert(key.to_string(), Entry { state: State::Pending, asked: now, since: now });
        drop(shelf);
        self.start(key.to_string(), place, job());
        None
    }

    /// Forgets everything: the place it was made for ended.
    pub(crate) fn clear(&self) {
        let mut shelf = self.shelf();
        shelf.entries.clear();
        shelf.busy.clear();
        shelf.place += 1;
    }

    fn put(&self, key: &str, place: u64, state: State<W::Made>) {
        let mut shelf = self.shelf();
        if shelf.place != place {
            return;
        }
        if let Some(entry) = shelf.entries.get_mut(key) {
            entry.state = state;
            entry.since = Instant::now();
        }
        shelf.busy.retain(|_, job| job != key);
        let spare = |entry: &Entry<W::Made>| matches!(&entry.state, State::Made(made) | State::Final(made) if W::unused(made));
        let mut unused: Vec<(Instant, String)> = shelf
            .entries
            .iter()
            .filter(|(_, entry)| entry.asked.elapsed() > LINGER && spare(entry))
            .map(|(key, entry)| (entry.asked, key.clone()))
            .collect();
        unused.sort_unstable();
        for (_, old) in &unused[..unused.len().saturating_sub(W::SPARE)] {
            shelf.entries.remove(old);
        }
        drop(shelf);
        crate::wrap::bump_generation();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start(&'static self, key: String, place: u64, job: W) {
        let work = move || {
            let missing = undelivered(job.contents());
            let state = if missing.is_empty() { State::Made(finish(job.run(&Pace::unbroken()))) } else { State::Awaiting(missing) };
            self.put(&key, place, state);
        };
        std::thread::Builder::new().name(W::NAME.into()).spawn(roblox_editor_core::loading::counted(work)).ok();
    }

    #[cfg(target_arch = "wasm32")]
    fn start(&'static self, key: String, place: u64, job: W) {
        wasm_bindgen_futures::spawn_local(async move {
            for id in job.contents() {
                let _ = assets::prefetch_content_async(&id).await;
            }
            let missing = undelivered(job.contents());
            let state = if missing.is_empty() { made_in_browser(&job).await } else { State::Awaiting(missing) };
            self.put(&key, place, state);
        });
    }
}

/// On the page's decode workers; between frames where it has none, or they
/// broke.
#[cfg(target_arch = "wasm32")]
async fn made_in_browser<W: Work>(job: &W) -> State<W::Made> {
    use roblox_editor_core::offload::{available, run, Outcome, Slot};
    use std::cell::Cell;
    if let Some(away) = W::AWAY.filter(|_| available()) {
        let slot = Slot::acquire().await;
        let request = match (away.pack)(job) {
            Ok(request) => request,
            Err(error) => return State::Made((away.read)(job, Err(error))),
        };
        let outcome = run(away.kind, &request, 0).await;
        drop(slot);
        match outcome {
            Outcome::Done(answer) => return State::Made((away.read)(job, Ok(answer))),
            Outcome::Failed(error) => return State::Made((away.read)(job, Err(error))),
            Outcome::Died => return State::Final((away.read)(job, Err("the browser ran out of room for it".into()))),
            Outcome::Unavailable => {}
        }
    }
    // (one after the other: the slices of several would add up between two frames)
    thread_local!(static BUSY: Cell<bool> = const { Cell::new(false) });
    struct Turn;
    impl Drop for Turn {
        fn drop(&mut self) {
            BUSY.set(false);
        }
    }
    loop {
        roblox_editor_core::studio_vfs::sleep_ms(0).await;
        if !BUSY.replace(true) {
            break;
        }
    }
    let _turn = Turn;
    State::Made(job.run(&Pace::in_slices(SLICE)).await)
}

/// Asks for all of `ids`: those a preview's host may still hand over.
fn undelivered(mut ids: Vec<String>) -> Vec<String> {
    if !roblox_editor_core::offline::enabled() {
        return Vec::new();
    }
    ids.retain(|id| assets::content_blocking(id).is_err() && assets::preview_delivery::waiting(id, false));
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Hands back its number, or fails with an odd one.
    struct Count(usize);
    static RUNS: AtomicUsize = AtomicUsize::new(0);

    impl Work for Count {
        type Made = Result<Arc<usize>, String>;
        const NAME: &'static str = "count";
        const SPARE: usize = 2;

        fn desk() -> &'static Desk<Self> {
            static DESK: Desk<Count> = Desk::new();
            &DESK
        }

        fn contents(&self) -> Vec<String> {
            Vec::new()
        }

        async fn run(&self, _: &Pace) -> Self::Made {
            RUNS.fetch_add(1, Ordering::SeqCst);
            if self.0 % 2 == 1 { Err("odd".into()) } else { Ok(Arc::new(self.0)) }
        }

        fn unused(made: &Self::Made) -> bool {
            made.as_ref().map_or(true, |made| Arc::strong_count(made) == 1)
        }

        fn failed(made: &Self::Made) -> bool {
            made.is_err()
        }
    }

    fn wait(key: &str, n: usize) -> Result<Arc<usize>, String> {
        loop {
            match Count::desk().ask(key, None, || Count(n)) {
                Some(made) => return made,
                None => std::thread::yield_now(),
            }
        }
    }

    /// Everything asked for long ago.
    fn age() {
        for entry in Count::desk().shelf().entries.values_mut() {
            entry.asked -= LINGER * 2;
            entry.since -= LINGER * 2;
        }
    }

    #[test]
    fn a_desk_keeps_what_is_used_and_little_else() {
        let held = wait("held", 0).unwrap();
        for n in 1..6 {
            wait(&format!("{}", n * 2), n * 2).unwrap();
        }
        // (fresh ones wait for their upper layers)
        assert_eq!(Count::desk().shelf().entries.len(), 6);
        age();
        wait("new", 20).unwrap();
        // The one in use, the new one and two spare.
        assert_eq!(Count::desk().shelf().entries.len(), 4);
        assert!(Arc::ptr_eq(&held, &wait("held", 0).unwrap()));

        // One that failed is tried again, but not every time it is asked for.
        let runs = RUNS.load(Ordering::SeqCst);
        assert!(wait("odd", 1).is_err() && wait("odd", 1).is_err());
        assert_eq!(RUNS.load(Ordering::SeqCst), runs + 1);
        age();
        assert!(wait("odd", 1).is_err());
        assert_eq!(RUNS.load(Ordering::SeqCst), runs + 2);

        // One that broke its worker is not tried again.
        let place = Count::desk().shelf().place;
        Count::desk().put("odd", place, State::Final(Err("broke".into())));
        age();
        assert_eq!(wait("odd", 1), Err("broke".into()));
        assert_eq!(RUNS.load(Ordering::SeqCst), runs + 2);

        // An asker has one job under way; what a gone place asked for is dropped.
        Count::desk().shelf().busy.insert("who".into(), "slow".into());
        assert!(Count::desk().ask("next", Some("who"), || unreachable!()).is_none());
        Count::desk().put("slow", place, State::Made(Ok(Arc::new(0))));
        assert!(Count::desk().shelf().busy.is_empty());
        Count::desk().clear();
        Count::desk().put("held", place, State::Made(Ok(held)));
        assert!(Count::desk().shelf().entries.is_empty());
    }
}
