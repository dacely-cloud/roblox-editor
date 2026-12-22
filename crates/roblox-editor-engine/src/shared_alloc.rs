//! The allocator of the wasm build with atomics (docs/NEXA-PREVIEW.md,
//! "Actors in parallel"), for Rust and for C.
//!
//! std's own there is dlmalloc behind one spinning lock: eight workers in a
//! parallel phase took longer than one. Here each thread keeps free blocks by
//! size class and takes or gives a whole batch at a time, so the lock of a
//! class is held for two writes. Blocks over 32 KiB still go to std's.
//!
//! C has to use it too. wasi-libc's malloc starts at `__heap_base`, where
//! wasm-bindgen keeps the page that counts the build's threads: a worker
//! starting wrote into Luau's allocations.
//! (vendor/luau0-src/wasi_shim.c defines C's functions.)

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

const LARGEST: usize = 32 << 10;
const CLASSES: usize = 44;
/// What a thread takes from a class at a time, in bytes.
const BATCH: usize = 32 << 10;

/// The class of `layout`: steps of 16 bytes to 256, then four to a doubling.
/// None: std's allocator has it.
#[inline(always)]
fn class(layout: Layout) -> Option<usize> {
    let size = layout.size();
    if size > LARGEST || layout.align() > 16 {
        return None;
    }
    let last = size.max(1) - 1;
    if last < 256 {
        return Some(last / 16);
    }
    let doubling = last.ilog2() as usize;
    Some(16 + (doubling - 8) * 4 + ((last >> (doubling - 2)) & 3))
}

const fn class_size(class: usize) -> usize {
    if class < 16 {
        (class + 1) * 16
    } else {
        (5 + (class - 16) % 4) << ((class - 16) / 4 + 6)
    }
}

/// Blocks in a batch of `class`.
const fn batch(class: usize) -> usize {
    let fit = BATCH / class_size(class);
    if fit > 64 { 64 } else { fit }
}

/// A free block. The first of a batch also links the next batch.
struct Free {
    next: *mut Free,
    next_batch: *mut Free,
}

/// One thread's free blocks of a class.
#[derive(Clone, Copy)]
struct Kept {
    head: *mut Free,
    count: usize,
    /// A whole batch, or null.
    spare: *mut Free,
}

thread_local! {
    static KEPT: UnsafeCell<[Kept; CLASSES]> =
        const { UnsafeCell::new([Kept { head: null_mut(), count: 0, spare: null_mut() }; CLASSES]) };
}

/// The whole batches of a class no thread keeps.
struct Shared {
    locked: AtomicBool,
    batches: UnsafeCell<*mut Free>,
}

// SAFETY: `batches` is only used in `with`, by the thread that holds `locked`.
unsafe impl Sync for Shared {}

impl Shared {
    fn with<R>(&self, f: impl FnOnce(&mut *mut Free) -> R) -> R {
        while self.locked.swap(true, Ordering::Acquire) {
            std::hint::spin_loop();
        }
        // SAFETY: `locked` is ours.
        let r = f(unsafe { &mut *self.batches.get() });
        self.locked.store(false, Ordering::Release);
        r
    }
}

static SHARED: [Shared; CLASSES] =
    [const { Shared { locked: AtomicBool::new(false), batches: UnsafeCell::new(null_mut()) } }; CLASSES];

pub struct SharedAlloc;

/// A batch of `class`: one another thread gave back, or new memory.
#[cold]
unsafe fn take_batch(class: usize) -> *mut Free {
    unsafe {
        let given = SHARED[class].with(|batches| {
            let first = *batches;
            if !first.is_null() {
                *batches = (*first).next_batch;
            }
            first
        });
        if !given.is_null() {
            return given;
        }
        let (size, count) = (class_size(class), batch(class));
        let memory = System.alloc(Layout::from_size_align_unchecked(size * count, 16));
        if memory.is_null() {
            return null_mut();
        }
        let mut next = null_mut();
        for i in (0..count).rev() {
            let block = memory.add(i * size).cast::<Free>();
            (*block).next = next;
            next = block;
        }
        next
    }
}

// SAFETY: a block belongs to the caller from `alloc` to `dealloc`. In between
// it is on one list, of the thread that freed it or, under the class's lock,
// of all. Its class follows from its layout alone, and a class's blocks hold
// its largest layout at a multiple of 16.
unsafe impl GlobalAlloc for SharedAlloc {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(class) = class(layout) else { return unsafe { System.alloc(layout) } };
        KEPT.with(|kept| unsafe {
            let kept = &mut (*kept.get())[class];
            if kept.head.is_null() {
                kept.head = std::mem::replace(&mut kept.spare, null_mut());
                if kept.head.is_null() {
                    kept.head = take_batch(class);
                    if kept.head.is_null() {
                        return null_mut();
                    }
                }
                kept.count = batch(class);
            }
            let block = kept.head;
            kept.head = (*block).next;
            kept.count -= 1;
            block.cast()
        })
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        let Some(class) = class(layout) else { return unsafe { System.dealloc(block, layout) } };
        KEPT.with(|kept| unsafe {
            let kept = &mut (*kept.get())[class];
            if kept.count == batch(class) {
                let spare = std::mem::replace(&mut kept.spare, kept.head);
                if !spare.is_null() {
                    SHARED[class].with(|batches| {
                        (*spare).next_batch = *batches;
                        *batches = spare;
                    });
                }
                kept.head = null_mut();
                kept.count = 0;
            }
            let block = block.cast::<Free>();
            (*block).next = kept.head;
            kept.head = block;
            kept.count += 1;
        })
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        unsafe {
            let new = Layout::from_size_align_unchecked(size, layout.align());
            match (class(layout), class(new)) {
                (None, None) => return System.realloc(block, layout, size),
                (old, new) if old == new => return block,
                _ => {}
            }
            let next = self.alloc(new);
            if !next.is_null() {
                std::ptr::copy_nonoverlapping(block, next, layout.size().min(size));
                self.dealloc(block, layout);
            }
            next
        }
    }
}

#[global_allocator]
static ALLOC: SharedAlloc = SharedAlloc;

/// Before each of C's blocks: its size and that of this head.
const HEAD: usize = 16;

/// `size` bytes at a multiple of `align` (a power of two), or null.
#[unsafe(no_mangle)]
extern "C" fn roblox_editor_c_alloc(size: usize, align: usize) -> *mut u8 {
    let head = align.max(HEAD);
    let Some(Ok(layout)) = size.checked_add(head).map(|s| Layout::from_size_align(s, head)) else {
        return null_mut();
    };
    // SAFETY: the layout holds the head, whose two words end where the
    // returned block starts.
    unsafe {
        let base = ALLOC.alloc(layout);
        if base.is_null() {
            return base;
        }
        let block = base.add(head);
        block.cast::<usize>().sub(1).write(size);
        block.cast::<usize>().sub(2).write(head);
        block
    }
}

/// The size `block` was made with.
///
/// # Safety
/// `block` came from `roblox_editor_c_alloc` and is not freed.
#[unsafe(no_mangle)]
unsafe extern "C" fn roblox_editor_c_size(block: *const u8) -> usize {
    unsafe { block.cast::<usize>().sub(1).read() }
}

/// Frees `block`.
///
/// # Safety
/// `block` came from `roblox_editor_c_alloc` and is not freed.
#[unsafe(no_mangle)]
unsafe extern "C" fn roblox_editor_c_free(block: *mut u8) {
    unsafe {
        let (size, head) = (block.cast::<usize>().sub(1).read(), block.cast::<usize>().sub(2).read());
        ALLOC.dealloc(block.sub(head), Layout::from_size_align_unchecked(size + head, head));
    }
}
