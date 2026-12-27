//! The threads that run a batch of jobs at once (an Actor side's parallel
//! phase, several Luau VMs being built): one crew for the process, at most a
//! thread per core with the caller's, started when there is work for them
//! and gone after `IDLE` without any. The caller works on its own batch from
//! the start and each thread that joins wakes the next, so a batch of tiny
//! jobs is over before it costs more than one wake, while one of long jobs
//! soon has every core. A batch like the last one of which was over within
//! `ALONE` wakes nobody: the caller asks for help once it has worked that long.
//!
//! On wasm32 the embeddings have no threads (docs/WEB.md): the caller runs
//! every job in turn. The build with atomics (docs/NEXA-PREVIEW.md, "Actors
//! in parallel") cannot start threads itself either. Its page starts workers
//! on the same memory, and each stays in `serve`.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use std::collections::VecDeque;
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use roblox_editor_core::time::Instant;
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};

/// How many jobs run at once.
pub(super) fn width() -> usize {
    #[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
    {
        1
    }
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    {
        1 + HANDS.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *CORES.get_or_init(|| std::thread::available_parallelism().map_or(2, |n| n.get()).max(2))
    }
}

/// The workers the page starts for the crew.
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
static HANDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// The simulation thread owns both sides. Only it can ask its page for workers.
#[cfg(target_arch = "wasm32")]
thread_local! {
    static START: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

/// Reserve the VM layout before the first Actor starts. A serial script in
/// an Actor needs that VM, but only a parallel phase needs worker threads.
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub fn expect(workers: usize) {
    HANDS.store(workers, std::sync::atomic::Ordering::Relaxed);
}

/// The ordinary worker prepares a future Play. A shared one can use helpers now.
#[cfg(target_arch = "wasm32")]
pub fn on_parallel(start: impl FnOnce() + 'static) {
    START.set(Some(Box::new(start)));
}

/// Post the request once. The simulation never waits for the page.
#[cfg(target_arch = "wasm32")]
pub(super) fn request() {
    if let Some(start) = START.take() {
        start();
    }
}

/// Works for the crew until the page ends the worker.
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub fn serve() {
    lock(&CREW.state).threads += 1;
    CREW.run();
}

/// `f` of every item, in the items' order. `f` must not panic.
#[cfg(all(target_arch = "wasm32", not(target_feature = "atomics")))]
pub(super) fn map<T, R>(items: Vec<T>, f: fn(T) -> R) -> Vec<R> {
    items.into_iter().map(f).collect()
}

/// A crew thread's stack: the engine's deepest Rust recursion (nested
/// requires, deep table copies) runs on it as on the main thread.
#[cfg(not(target_arch = "wasm32"))]
const STACK: usize = 8 << 20;
#[cfg(not(target_arch = "wasm32"))]
const IDLE: std::time::Duration = std::time::Duration::from_secs(10);

/// `f` of every item, in the items' order. `f` must not panic.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
pub(super) fn map<T: Send + 'static, R: Send + 'static>(items: Vec<T>, f: fn(T) -> R) -> Vec<R> {
    let n = items.len();
    if n < 2 {
        return items.into_iter().map(f).collect();
    }
    let (tx, rx) = mpsc::channel();
    let batch = Arc::new(Batch { items: Mutex::new(items.into_iter().enumerate()), f, done: tx });
    let mut alone = if LAST.load(Ordering::Relaxed) < ALONE { 0 } else { ALONE };
    while alone < ALONE {
        let Some(ns) = batch.step() else { break };
        alone += ns;
    }
    if batch.left() > 0 {
        CREW.offer(batch.clone());
    }
    batch.work();
    drop(batch);
    let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();
    let mut spent = 0;
    for _ in 0..n {
        let (i, r, ns) = rx.recv().expect("a crew job ends with its result");
        out[i] = Some(r);
        spent += ns;
    }
    LAST.store(spent, Ordering::Relaxed);
    out.into_iter().flatten().collect()
}

/// The work, in ns, that costs less than handing part of it to another
/// thread: a wake, the caches it moves and the messages back.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
const ALONE: u64 = 100_000;

/// All threads' work on the last batch, in ns: a side's phases resemble the
/// ones before, so it says whether to wake the crew at once.
#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
static LAST: AtomicU64 = AtomicU64::new(u64::MAX);

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
struct Batch<T, R> {
    items: Mutex<std::iter::Enumerate<std::vec::IntoIter<T>>>,
    f: fn(T) -> R,
    /// Each item's place, result and time in ns.
    done: mpsc::Sender<(usize, R, u64)>,
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
trait Work: Send + Sync {
    /// Runs items until none is left to take.
    fn work(&self);
    fn left(&self) -> usize;
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
impl<T, R> Batch<T, R> {
    /// Runs the next item and says how many ns it took; None when none is
    /// left to take.
    fn step(&self) -> Option<u64> {
        let next = lock(&self.items).next();
        let (i, item) = next?;
        let start = Instant::now();
        let result = (self.f)(item);
        let ns = start.elapsed().as_nanos() as u64;
        let _ = self.done.send((i, result, ns));
        Some(ns)
    }
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
impl<T: Send, R: Send> Work for Batch<T, R> {
    fn work(&self) {
        while self.step().is_some() {}
    }

    fn left(&self) -> usize {
        lock(&self.items).len()
    }
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
#[derive(Default)]
struct State {
    batches: VecDeque<Arc<dyn Work>>,
    threads: usize,
    idle: usize,
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
struct Crew {
    state: Mutex<State>,
    wake: Condvar,
}

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
static CREW: std::sync::LazyLock<Crew> =
    std::sync::LazyLock::new(|| Crew { state: Mutex::default(), wake: Condvar::new() });

#[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
impl Crew {
    /// Lets one more thread join `batch`.
    fn offer(&'static self, batch: Arc<dyn Work>) {
        let mut s = lock(&self.state);
        // While no worker has entered serve(), the caller drains the batch.
        // Do not retain completed batches waiting for a worker that may never start.
        #[cfg(target_arch = "wasm32")]
        if s.threads == 0 {
            return;
        }
        s.batches.push_back(batch);
        if s.idle >= s.batches.len() {
            drop(s);
            self.wake.notify_one();
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if s.threads < width() - 1 {
            s.threads += 1;
            drop(s);
            let made = std::thread::Builder::new().name("luau-actors".into()).stack_size(STACK).spawn(|| self.run());
            if made.is_err() {
                lock(&self.state).threads -= 1;
            }
        }
    }

    /// Waits for work; None: none came in `IDLE`, the thread ends.
    fn rest<'a>(&self, mut s: MutexGuard<'a, State>) -> Option<MutexGuard<'a, State>> {
        s.idle += 1;
        #[cfg(target_arch = "wasm32")]
        let mut s = self.wake.wait(s).unwrap_or_else(|e| e.into_inner());
        #[cfg(not(target_arch = "wasm32"))]
        let mut s = {
            let (mut s, waited) = self.wake.wait_timeout(s, IDLE).unwrap_or_else(|e| e.into_inner());
            if waited.timed_out() && s.batches.is_empty() {
                s.idle -= 1;
                s.threads -= 1;
                return None;
            }
            s
        };
        s.idle -= 1;
        Some(s)
    }

    fn run(&'static self) {
        loop {
            let batch = {
                let mut s = lock(&self.state);
                loop {
                    if let Some(b) = s.batches.pop_front() {
                        break b;
                    }
                    s = match self.rest(s) {
                        Some(s) => s,
                        None => return,
                    };
                }
            };
            if batch.left() > 1 {
                self.offer(Arc::clone(&batch));
            }
            batch.work();
        }
    }
}
