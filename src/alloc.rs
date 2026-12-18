//! The allocator. A Python program makes many small objects and a launch is too short for the C
//! library's caches to fill, so there most requests take its slow path. Here a small block comes
//! off a list of freed ones of its size, or else off the end of the current chunk. Large blocks
//! are the C library's, and so are those of other threads, which only carry a child process's
//! input and output, though it is told to hold on to memory once a program reuses a lot of it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::mem::ManuallyDrop;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};

/// Sizes are rounded up to a multiple of this, which is also the alignment of every block.
const STEP: usize = 16;
const LARGEST: usize = 512;
const CLASSES: usize = LARGEST / STEP + 1;
const FIRST_CHUNK: usize = 64 << 10;
const LAST_CHUNK: usize = 1 << 20;
/// Below this much memory nothing goes back to the C library.
const KEEP: usize = 4 << 20;

/// Memory from the C library that blocks are carved from. Its first `STEP` bytes come before
/// `start` and stay unused, so no block of one chunk ends where those of another begin.
struct Chunk {
    start: *mut u8,
    size: usize,
    /// How much of it has become blocks, and how much of that is free: see `Arena::reclaim`.
    used: usize,
    free: usize,
}

/// What one thread allocates from. A block may be freed by another thread, whose list it joins.
struct Arena {
    /// The last block freed of each size. Its first word points to the one freed before it.
    freed: [Cell<*mut u8>; CLASSES],
    next: Cell<*mut u8>,
    left: Cell<usize>,
    /// The bytes of all chunks.
    total: Cell<usize>,
    /// The total at which to look for free chunks next; zero in a thread without chunks.
    reclaim_at: Cell<usize>,
    /// Never dropped, so that using the arena needs no check for a thread that is ending. Its
    /// own memory is the C library's: it starts out longer than the largest small block.
    chunks: ManuallyDrop<Cell<Vec<Chunk>>>,
}

thread_local! {
    static ARENA: Arena = const {
        Arena {
            freed: [const { Cell::new(null_mut()) }; CLASSES],
            next: Cell::new(null_mut()),
            left: Cell::new(0),
            total: Cell::new(0),
            reclaim_at: Cell::new(0),
            chunks: ManuallyDrop::new(Cell::new(Vec::new())),
        }
    };
}

pub struct Allocator;

impl Allocator {
    /// Gives the calling thread chunks of its own. The thread must last as long as the process.
    pub fn serve_this_thread() {
        ARENA.with(|arena| {
            arena.chunks.set(Vec::with_capacity(LARGEST));
            arena.reclaim_at.set(KEEP);
        });
    }
}

/// The size class of a request, or None for the C library's.
const fn class(layout: Layout) -> Option<usize> {
    if layout.size() <= LARGEST && layout.align() <= STEP { Some(layout.size().div_ceil(STEP)) } else { None }
}

/// The size of a block of the C library whose release says that the program works with large ones.
const BIG: usize = 128 << 10;
static HOLDS: AtomicBool = AtomicBool::new(false);

/// Tells the C library to keep what large blocks leave behind for the next ones. By itself it
/// gives the end of the heap back each time, and then every round of a program that builds a
/// table and drops it again has the kernel clear the same pages. Its own limits grow with the
/// blocks it has seen, but only up to twice the largest.
#[cold]
fn hold_on() {
    HOLDS.store(true, Ordering::Relaxed);
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: this only sets limits, at most those that the C library reaches by itself.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 32 << 20);
        libc::mallopt(libc::M_TRIM_THRESHOLD, 64 << 20);
    }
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
        if self.left.get() < size {
            return self.carve_elsewhere(size);
        }
        let block = self.next.get();
        self.next.set(block.wrapping_add(size));
        self.left.set(self.left.get().wrapping_sub(size));
        block
    }

    /// Carves a block from another chunk. The end of the last one, under 512 bytes, stays unused.
    #[cold]
    fn carve_elsewhere(&self, size: usize) -> *mut u8 {
        if self.reclaim_at.get() == 0 {
            return c_library(size);
        }
        self.retire();
        if self.total.get() >= self.reclaim_at.get() {
            self.reclaim();
            self.reclaim_at.set(self.total.get().saturating_add(self.total.get() / 4).max(KEEP));
        }
        let length = (self.total.get() / 4).next_multiple_of(FIRST_CHUNK).clamp(FIRST_CHUNK, LAST_CHUNK);
        let memory = c_library(length);
        if memory.is_null() {
            return memory;
        }
        let chunk = Chunk { start: memory.wrapping_add(STEP), size: length.wrapping_sub(STEP), used: 0, free: 0 };
        let start = chunk.start;
        self.next.set(start.wrapping_add(size));
        self.left.set(chunk.size.wrapping_sub(size));
        self.total.set(self.total.get().wrapping_add(length));
        let mut chunks = self.chunks.take();
        chunks.push(chunk);
        self.chunks.set(chunks);
        start
    }

    /// Notes how much of the current chunk was used, and stops using it.
    fn retire(&self) {
        let mut chunks = self.chunks.take();
        if let Some(chunk) = chunks.last_mut().filter(|chunk| chunk.used == 0) {
            chunk.used = chunk.size.wrapping_sub(self.left.get());
        }
        self.chunks.set(chunks);
        self.left.set(0);
        self.next.set(null_mut());
    }

    /// Returns chunks to the C library whose every block is free. Otherwise a program that drops
    /// many objects of one size and goes on to make others would hold the memory of both. This
    /// walks the lists, but only each time the total has grown by a quarter.
    fn reclaim(&self) {
        let mut chunks = self.chunks.take();
        chunks.sort_unstable_by_key(|chunk| chunk.start);
        for (size, list) in (0..).step_by(STEP).zip(&self.freed) {
            let mut block = list.get();
            while !block.is_null() {
                if let Some(chunk) = chunk_of(&mut chunks, block) {
                    chunk.free = chunk.free.wrapping_add(size);
                }
                // SAFETY: a listed block starts with a pointer to the next.
                block = unsafe { block.cast::<*mut u8>().read_unaligned() };
            }
        }
        if chunks.iter().any(|chunk| chunk.free == chunk.used) {
            for list in &self.freed {
                let mut kept = null_mut::<u8>();
                let mut block = list.replace(null_mut());
                while !block.is_null() {
                    // SAFETY: as above. The chunks are still allocated.
                    let next = unsafe { block.cast::<*mut u8>().read_unaligned() };
                    if chunk_of(&mut chunks, block).is_none_or(|chunk| chunk.free != chunk.used) {
                        if kept.is_null() {
                            list.set(block);
                        } else {
                            // SAFETY: `kept` is a listed block, so its first word is ours.
                            unsafe { kept.cast::<*mut u8>().write_unaligned(block) };
                        }
                        kept = block;
                    }
                    block = next;
                }
                if !kept.is_null() {
                    // SAFETY: as for the block before it.
                    unsafe { kept.cast::<*mut u8>().write_unaligned(null_mut()) };
                }
            }
        }
        chunks.retain_mut(|chunk| {
            let empty = chunk.free == chunk.used;
            chunk.free = 0;
            let length = chunk.size.wrapping_add(STEP);
            if let (true, Some(layout)) = (empty, chunk_layout(length)) {
                self.total.set(self.total.get().wrapping_sub(length));
                // SAFETY: from `c_library`, with this layout, and no list mentions it any more.
                unsafe { System.dealloc(chunk.start.wrapping_sub(STEP), layout) };
            }
            !empty
        });
        self.chunks.set(chunks);
    }
}

/// The chunk a block was carved from, among chunks in order of address.
fn chunk_of(chunks: &mut [Chunk], block: *mut u8) -> Option<&mut Chunk> {
    let after = chunks.partition_point(|chunk| chunk.start <= block);
    chunks.get_mut(after.checked_sub(1)?).filter(|chunk| block < chunk.start.wrapping_add(chunk.size))
}

const fn chunk_layout(size: usize) -> Option<Layout> {
    match Layout::from_size_align(size, STEP) {
        Ok(layout) => Some(layout),
        Err(_) => None,
    }
}

fn c_library(size: usize) -> *mut u8 {
    // SAFETY: no caller asks for zero bytes.
    chunk_layout(size).map_or(null_mut(), |layout| unsafe { System.alloc(layout) })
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
        if let Some(class) = class(layout) {
            return ARENA.with(|arena| arena.give(class, block));
        }
        // SAFETY: the block came from the C library, by its layout.
        unsafe { System.dealloc(block, layout) };
        if layout.size() >= BIG && !HOLDS.load(Ordering::Relaxed) {
            hold_on();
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

#[cfg(test)]
mod tests {
    use super::{Allocator, KEEP, LARGEST, STEP};
    use std::alloc::{GlobalAlloc, Layout};

    /// A block that knows what it should hold.
    struct Block(*mut u8, Layout, u8);

    impl Block {
        fn new(size: usize, mark: u8) -> Self {
            let layout = Layout::from_size_align(size, 8).unwrap();
            // SAFETY: the size is not zero, and the block is written within its bounds.
            unsafe {
                let start = Allocator.alloc(layout);
                assert_eq!(start.addr() % STEP, 0);
                start.write_bytes(mark, size);
                Self(start, layout, mark)
            }
        }

        fn check(&self) {
            // SAFETY: the block is live and was written in full.
            let bytes = unsafe { std::slice::from_raw_parts(self.0, self.1.size()) };
            assert!(bytes.iter().all(|byte| *byte == self.2));
        }

        fn resize(self, size: usize) -> Self {
            self.check();
            let layout = Layout::from_size_align(size, 8).unwrap();
            // SAFETY: the block is live with this layout, and the old one is not used again.
            unsafe {
                let start = Allocator.realloc(self.0, self.1, size);
                let kept = std::slice::from_raw_parts(start, size.min(self.1.size()));
                assert!(kept.iter().all(|byte| *byte == self.2));
                start.write_bytes(self.2, size);
                Self(start, layout, self.2)
            }
        }

        fn free(self) {
            self.check();
            // SAFETY: the block is live with this layout, and this is its last use.
            unsafe { Allocator.dealloc(self.0, self.1) };
        }
    }

    #[test]
    fn blocks_never_overlap_while_chunks_come_and_go() {
        Allocator::serve_this_thread();
        let mut state = 1u64;
        let mut random = |below: usize| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 33).unwrap() % below
        };
        let mut live = Vec::new();
        for round in 0..12 {
            // Each round favors its own sizes, then frees nearly everything, in mixed order.
            for _ in 0..3 * KEEP / 100 {
                let size = 1 + random(40) + 45 * (round % 11);
                live.push(Block::new(size, u8::try_from(random(256)).unwrap()));
                if random(4) == 0 {
                    let index = random(live.len());
                    let block = live.swap_remove(index).resize(1 + random(LARGEST + 200));
                    live.push(block);
                }
                if random(3) == 0 {
                    let index = random(live.len());
                    live.swap_remove(index).free();
                }
            }
            let keep = random(50);
            while live.len() > keep {
                let index = random(live.len());
                live.swap_remove(index).free();
            }
        }
        live.into_iter().for_each(Block::free);
    }
}
