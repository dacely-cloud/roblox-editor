//! The threads that run a batch of jobs at once (an Actor side's parallel
//! phase, several Luau VMs being built): one crew for the process, at most a
//! thread per core with the caller's, started when there is work for them
//! and gone after `IDLE` without any. The caller works on its own batch from
//! the start and each thread that joins wakes the next, so a batch of tiny
//! jobs is over before it costs more than one wake, while one of long jobs
//! soon has every core.
//!
//! On wasm32 the embeddings have no threads (docs/WEB.md): the caller runs
//! every job in turn.
#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{mpsc, Arc, Condvar, Mutex, MutexGuard};

/// How many jobs run at once.
pub(super) fn width() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *CORES.get_or_init(|| std::thread::available_parallelism().map_or(2, |n| n.get()).max(2))
    }
}

/// `f` of every item, in the items' order. `f` must not panic.
#[cfg(target_arch = "wasm32")]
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
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn map<T: Send + 'static, R: Send + 'static>(items: Vec<T>, f: fn(T) -> R) -> Vec<R> {
    let n = items.len();
    if n < 2 {
        return items.into_iter().map(f).collect();
    }
    let (tx, rx) = mpsc::channel();
    let batch = Arc::new(Batch { items: Mutex::new(items.into_iter().enumerate()), f, done: tx });
    CREW.offer(batch.clone());
    batch.work();
    drop(batch);
    let mut out: Vec<Option<R>> = (0..n).map(|_| None).collect();
    for _ in 0..n {
        let (i, r) = rx.recv().expect("a crew job ends with its result");
        out[i] = Some(r);
    }
    out.into_iter().flatten().collect()
}

#[cfg(not(target_arch = "wasm32"))]
struct Batch<T, R> {
    items: Mutex<std::iter::Enumerate<std::vec::IntoIter<T>>>,
    f: fn(T) -> R,
    done: mpsc::Sender<(usize, R)>,
}

#[cfg(not(target_arch = "wasm32"))]
trait Work: Send + Sync {
    /// Runs items until none is left to take.
    fn work(&self);
    fn left(&self) -> usize;
}

#[cfg(not(target_arch = "wasm32"))]
impl<T: Send, R: Send> Work for Batch<T, R> {
    fn work(&self) {
        loop {
            let next = lock(&self.items).next();
            let Some((i, item)) = next else { return };
            let _ = self.done.send((i, (self.f)(item)));
        }
    }

    fn left(&self) -> usize {
        lock(&self.items).len()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct State {
    batches: VecDeque<Arc<dyn Work>>,
    threads: usize,
    idle: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct Crew {
    state: Mutex<State>,
    wake: Condvar,
}

#[cfg(not(target_arch = "wasm32"))]
static CREW: std::sync::LazyLock<Crew> =
    std::sync::LazyLock::new(|| Crew { state: Mutex::default(), wake: Condvar::new() });

#[cfg(not(target_arch = "wasm32"))]
impl Crew {
    /// Lets one more thread join `batch`.
    fn offer(&'static self, batch: Arc<dyn Work>) {
        let mut s = lock(&self.state);
        s.batches.push_back(batch);
        if s.idle >= s.batches.len() {
            drop(s);
            self.wake.notify_one();
        } else if s.threads < width() - 1 {
            s.threads += 1;
            drop(s);
            let made = std::thread::Builder::new().name("luau-actors".into()).stack_size(STACK).spawn(|| self.run());
            if made.is_err() {
                lock(&self.state).threads -= 1;
            }
        }
    }

    fn run(&'static self) {
        loop {
            let batch = {
                let mut s = lock(&self.state);
                loop {
                    if let Some(b) = s.batches.pop_front() {
                        break b;
                    }
                    s.idle += 1;
                    let (guard, waited) = self.wake.wait_timeout(s, IDLE).unwrap_or_else(|e| e.into_inner());
                    s = guard;
                    s.idle -= 1;
                    if waited.timed_out() && s.batches.is_empty() {
                        s.threads -= 1;
                        return;
                    }
                }
            };
            if batch.left() > 1 {
                self.offer(Arc::clone(&batch));
            }
            batch.work();
        }
    }
}
