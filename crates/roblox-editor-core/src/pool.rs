//! The worker threads the simulation and drawing share (native players and the editor).
//!
//! There is one pool for physics steps, characters' poses and the renderer's per-frame
//! lists: a pool each had three times as many threads as cores to run them. Its threads
//! sleep while there is no work. A browser's workers can't share these structures, so
//! there `shared` is None and everything runs on the thread that asked.

/// Threads of the pool at most: the simulation, drawing and their submit thread have one
/// each beside it.
#[cfg(not(target_arch = "wasm32"))]
const THREADS: usize = 4;

/// The shared pool, or None where there is one thread only.
/// `ROBLOX_EDITOR_PHYSICS_THREADS` sets its size (1 = everything on the calling thread's
/// own terms, for comparisons).
#[cfg(not(target_arch = "wasm32"))]
pub fn shared() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        let available = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = std::env::var("ROBLOX_EDITOR_PHYSICS_THREADS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&count| count > 0)
            .unwrap_or(THREADS)
            .min(available);
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("roblox-worker-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

/// The shared pool when it has more than one thread, else None.
#[cfg(not(target_arch = "wasm32"))]
pub fn several() -> Option<&'static rayon::ThreadPool> {
    shared().filter(|pool| pool.current_num_threads() > 1)
}

/// `f` over `items` in shares of at least `least`, the caller working on the first; each
/// share fills its own entry of `out`, which is kept between calls for its buffers (`f`
/// clears what it finds). The entries in use come back in the items' order, so joining
/// them gives what one pass would have.
#[cfg(not(target_arch = "wasm32"))]
pub fn shares<'a, T: Sync, O: Default + Send>(
    items: &[T],
    least: usize,
    out: &'a mut Vec<O>,
    f: impl Fn(&[T], &mut O) + Sync,
) -> &'a mut [O] {
    let most = items.len() / least.max(1);
    let pool = if most > 1 { several() } else { None };
    let size = pool.map_or(items.len(), |pool| items.len().div_ceil(most.min(pool.current_num_threads()))).max(1);
    let count = items.len().div_ceil(size).max(1);
    if out.len() < count {
        out.resize_with(count, O::default);
    }
    let out = &mut out[..count];
    let (own, rest) = items.split_at(size.min(items.len()));
    match pool {
        Some(pool) => pool.in_place_scope(|scope| {
            let (first, others) = out.split_at_mut(1);
            for (entry, share) in others.iter_mut().zip(rest.chunks(size)) {
                let f = &f;
                scope.spawn(move |_| f(share, entry));
            }
            f(own, &mut first[0]);
        }),
        None => f(own, &mut out[0]),
    }
    out
}

/// As on native, in one share: a browser's workers don't share memory with this one.
#[cfg(target_arch = "wasm32")]
pub fn shares<'a, T, O: Default>(
    items: &[T],
    _least: usize,
    out: &'a mut Vec<O>,
    f: impl Fn(&[T], &mut O),
) -> &'a mut [O] {
    if out.is_empty() {
        out.push(O::default());
    }
    f(items, &mut out[0]);
    &mut out[..1]
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    #[test]
    fn shares_join_in_order_and_cover_everything_once() {
        let mut out: Vec<Vec<usize>> = Vec::new();
        for len in [5000usize, 0, 1, 99, 100, 199, 200, 1001] {
            let items: Vec<usize> = (0..len).collect();
            let shares = super::shares(&items, 100, &mut out, |share, out| {
                out.clear();
                out.extend_from_slice(share);
            });
            assert!(shares.len() <= (len / 100).max(1));
            assert_eq!(shares.concat(), items);
        }
    }
}
