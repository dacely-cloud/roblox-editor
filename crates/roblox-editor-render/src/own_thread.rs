//! GPU state in a static, or handed to a thread, in the wasm build with
//! atomics: the browser's GPU objects belong to the thread that made them, so
//! wgpu's handles are not `Send` there. (Without atomics there is one thread,
//! and wgpu calls them `Send`.) That build runs a place's simulation and
//! draws nothing (docs/NEXA-PREVIEW.md, "Actors in parallel").

use std::ops::{Deref, DerefMut};

/// A value that only the first thread to use it may use, where its type is
/// not `Send`. Everywhere else a plain wrapper.
pub struct OwnThread<T> {
    value: T,
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    owner: std::sync::OnceLock<std::thread::ThreadId>,
}

// SAFETY: every way to the value checks that it is the owner's thread. (Its
// drop is not checked: nothing in that build makes a GPU object to drop.)
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
unsafe impl<T> Send for OwnThread<T> {}
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
unsafe impl<T> Sync for OwnThread<T> {}

impl<T> OwnThread<T> {
    pub const fn new(value: T) -> Self {
        Self {
            value,
            #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
            owner: std::sync::OnceLock::new(),
        }
    }

    #[inline(always)]
    fn check(&self) {
        #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
        {
            let me = std::thread::current().id();
            assert!(*self.owner.get_or_init(|| me) == me, "GPU state used on another thread");
        }
    }
}

impl<T> Deref for OwnThread<T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        self.check();
        &self.value
    }
}

impl<T> DerefMut for OwnThread<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        self.check();
        &mut self.value
    }
}

/// Work for the render thread, or for right after a submit.
#[cfg(not(all(target_arch = "wasm32", target_feature = "atomics")))]
pub type GpuJob = Box<dyn FnOnce() + Send>;
#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub type GpuJob = Box<dyn FnOnce()>;

/// Runs `f` on a thread of its own; false: none could be started.
#[cfg(not(all(target_arch = "wasm32", target_feature = "atomics")))]
pub(crate) fn spawn(name: &str, stack: Option<usize>, f: impl FnOnce() + Send + 'static) -> bool {
    let b = std::thread::Builder::new().name(name.into());
    match stack {
        Some(size) => b.stack_size(size),
        None => b,
    }
    .spawn(f)
    .is_ok()
}

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
pub(crate) fn spawn(_: &str, _: Option<usize>, _: impl FnOnce() + 'static) -> bool {
    false
}
