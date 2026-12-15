//! The allocator. A Python program makes many small objects and a launch is too short for the C
//! library's caches to fill, so there most requests take its slow path. Here a small block comes
//! off a list of freed ones of its size, or else off the end of the current chunk. Large blocks
//! are the C library's.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr::null_mut;

/// Sizes are rounded up to a multiple of this, which is also the alignment of every block.
const STEP: usize = 16;
const LARGEST: usize = 512;
const CLASSES: usize = LARGEST / STEP + 1;
const FIRST_CHUNK: usize = 64 << 10;
const LAST_CHUNK: usize = 1 << 20;

/// What one thread allocates from. A block may be freed by another thread, whose list it joins.
struct Arena {
    /// The last block freed of each size. Its first word points to the one freed before it.
    freed: [Cell<*mut u8>; CLASSES],
    next: Cell<*mut u8>,
    left: Cell<usize>,
    /// The bytes of all chunks so far.
    total: Cell<usize>,
}

thread_local! {
    static ARENA: Arena = const {
        Arena {
            freed: [const { Cell::new(null_mut()) }; CLASSES],
            next: Cell::new(null_mut()),
            left: Cell::new(0),
            total: Cell::new(0),
        }
    };
}

pub struct Allocator;

/// The size class of a request, or None for the C library's.
const fn class(layout: Layout) -> Option<usize> {
    if layout.size() <= LARGEST && layout.align() <= STEP { Some(layout.size().div_ceil(STEP)) } else { None }
}

impl Arena {
    #[inline]
    fn take(&self, class: usize) -> *mut u8 {
        let Some(list) = self.freed.get(class) else { return null_mut() };
        let block = list.get();
        if block.is_null() {
            return self.carve(class.wrapping_mul(STEP));
        }
        // SAFETY: a listed block is free, at least 16 bytes long, and starts with a pointer.
        list.set(unsafe { block.cast::<*mut u8>().read_unaligned() });
        block
    }

    #[inline]
    fn give(&self, class: usize, block: *mut u8) {
        let size = class.wrapping_mul(STEP);
        if self.is_last(block, size) {
            self.next.set(block);
            self.left.set(self.left.get().wrapping_add(size));
        } else if let Some(list) = self.freed.get(class) {
            // SAFETY: the caller gives up the block, which is at least 16 bytes long.
            unsafe { block.cast::<*mut u8>().write_unaligned(list.get()) };
            list.set(block);
        }
    }

    /// Whether a block is the one carved most recently, and what follows it is free.
    #[inline]
    fn is_last(&self, block: *mut u8, size: usize) -> bool {
        std::ptr::eq(block.wrapping_add(size), self.next.get())
    }

    /// Grows a block in place where nothing follows it yet, as a string or list being built does.
    #[inline]
    fn extend(&self, block: *mut u8, old: usize, new: usize) -> bool {
        let more = new.wrapping_sub(old).wrapping_mul(STEP);
        let fits = new > old && self.is_last(block, old.wrapping_mul(STEP)) && more <= self.left.get();
        if fits {
            self.next.set(self.next.get().wrapping_add(more));
            self.left.set(self.left.get().wrapping_sub(more));
        }
        fits
    }

    #[inline]
    fn carve(&self, size: usize) -> *mut u8 {
        if self.left.get() < size && !self.refill() {
            return null_mut();
        }
        let block = self.next.get();
        self.next.set(block.wrapping_add(size));
        self.left.set(self.left.get().wrapping_sub(size));
        block
    }

    /// Starts another chunk. The end of the last one, under 512 bytes, stays unused.
    #[cold]
    fn refill(&self) -> bool {
        let size = (self.total.get() / 4).next_multiple_of(FIRST_CHUNK).clamp(FIRST_CHUNK, LAST_CHUNK);
        let Ok(layout) = Layout::from_size_align(size, STEP) else { return false };
        // SAFETY: the size is not zero.
        let chunk = unsafe { System.alloc(layout) };
        if chunk.is_null() {
            return false;
        }
        self.next.set(chunk);
        self.left.set(size);
        self.total.set(self.total.get().wrapping_add(size));
        true
    }
}

// SAFETY: blocks of a class are disjoint, 16-byte aligned and as long as the class says, which
// the layout decides alike when a block is taken and given back. Nothing here unwinds.
unsafe impl GlobalAlloc for Allocator {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let Some(class) = class(layout) else {
            // SAFETY: the caller's promises are those this call needs.
            return unsafe { System.alloc(layout) };
        };
        ARENA.with(|arena| arena.take(class))
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if class(layout).is_none() {
            // SAFETY: as in `alloc`.
            return unsafe { System.alloc_zeroed(layout) };
        }
        // SAFETY: as in `alloc`, and the block is as long as the layout asks.
        unsafe {
            let block = self.alloc(layout);
            if !block.is_null() {
                block.write_bytes(0, layout.size());
            }
            block
        }
    }

    #[inline]
    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        match class(layout) {
            Some(class) => ARENA.with(|arena| arena.give(class, block)),
            // SAFETY: the block came from the C library, by its layout.
            None => unsafe { System.dealloc(block, layout) },
        }
    }

    #[inline]
    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: the caller promises that `size` makes a valid layout with this alignment.
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        match (class(layout), class(new)) {
            // SAFETY: both the old and the new block are the C library's.
            (None, None) => unsafe { System.realloc(block, layout, size) },
            (old, new) if old == new => block,
            (Some(old), Some(new)) if ARENA.with(|arena| arena.extend(block, old, new)) => block,
            // SAFETY: the new block does not overlap the old one, and the copy fits both.
            _ => unsafe {
                let moved = self.alloc(new);
                if !moved.is_null() {
                    moved.copy_from_nonoverlapping(block, layout.size().min(size));
                    self.dealloc(block, layout);
                }
                moved
            },
        }
    }
}
