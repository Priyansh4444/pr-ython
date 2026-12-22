//! Small persistent worker pool for parallel pure-CPU scans over borrowed immutable slices
//! (regex matching, JSONL pre-scanning). Threads are spawned lazily once per process (up to 3
//! background workers plus the calling thread) so repeated calls pay only a condvar wake instead
//! of OS thread creation.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;

/// Type-erased scoped job. The caller guarantees via [`WaitOnDrop`] that `ctx` stays valid until
/// every submitted copy of this job has returned.
#[derive(Clone, Copy)]
struct Task {
    ctx: *const (),
    call: unsafe fn(*const ()),
}

// SAFETY: `parallel_map` only constructs `Task` for a `Sync` context struct and blocks in
// `WaitOnDrop` until every worker finishes invoking `call(ctx)`.
unsafe impl Send for Task {}

struct Shared {
    queue: Mutex<VecDeque<Task>>,
    wake: Condvar,
    shutdown: AtomicBool,
}

struct Pool {
    shared: Arc<Shared>,
    workers: usize,
}

static POOL: OnceLock<Pool> = OnceLock::new();

fn pool() -> &'static Pool {
    POOL.get_or_init(|| {
        let cores = thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let workers = cores.clamp(1, 6).saturating_sub(1);
        let shared = Arc::new(Shared {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            shutdown: AtomicBool::new(false),
        });
        let mut spawned = 0_usize;
        for idx in 0..workers {
            let state = Arc::clone(&shared);
            let built = thread::Builder::new().name(format!("pr-ython-w{idx}")).spawn(move || worker_loop(&state));
            if built.is_ok() {
                spawned = spawned.saturating_add(1);
            }
        }
        Pool { shared, workers: spawned }
    })
}

fn worker_loop(shared: &Shared) {
    loop {
        let task = {
            let Ok(mut guard) = shared.queue.lock() else { return };
            loop {
                if let Some(job) = guard.pop_front() {
                    break Some(job);
                }
                if shared.shutdown.load(Ordering::Acquire) {
                    break None;
                }
                guard = match shared.wake.wait(guard) {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
        };
        match task {
            Some(job) => {
                // SAFETY: `parallel_map` keeps the pointed-to context alive via `WaitOnDrop` until
                // this call returns (even if the task unwinds).
                let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (job.call)(job.ctx) }));
            }
            None => return,
        }
    }
}

/// Completion counter shared across all participants of one [`parallel_map`] call.
struct Barrier {
    pending: AtomicUsize,
    mu: Mutex<()>,
    cv: Condvar,
}

impl Barrier {
    fn done(&self) {
        // Decrement and notify while holding the lock. The barrier lives on the caller's stack,
        // and `wait` can only see zero after this guard is released, so the caller cannot return
        // and free the barrier while a helper is still touching it.
        let _guard = match self.mu.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if self.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.cv.notify_one();
        }
    }

    fn wait(&self) {
        // No lock-free fast path: reading zero without the lock could return while the last
        // helper is still inside `done`.
        let mut guard = match self.mu.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        while self.pending.load(Ordering::Acquire) != 0 {
            guard = match self.cv.wait(guard) {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
        drop(guard);
    }
}

struct WaitOnDrop<'a>(&'a Barrier);

impl Drop for WaitOnDrop<'_> {
    fn drop(&mut self) {
        self.0.wait();
    }
}

struct JobCtx<'a, T, R, F> {
    items: &'a [T],
    f: &'a F,
    next: &'a AtomicUsize,
    results: &'a [Mutex<Option<thread::Result<R>>>],
    barrier: &'a Barrier,
}

impl<T: Sync, R: Send, F: Fn(&T) -> R + Sync> JobCtx<'_, T, R, F> {
    fn run(&self) {
        loop {
            let idx = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = self.items.get(idx) else { break };
            let out = catch_unwind(AssertUnwindSafe(|| (self.f)(item)));
            if let Some(slot) = self.results.get(idx) {
                let mut guard = match slot.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                *guard = Some(out);
            }
        }
    }

    unsafe fn entry(raw: *const ()) {
        // SAFETY: `parallel_map` created `raw` from a reference to `Self` and keeps it alive
        // until `barrier.done()` has been called by every helper.
        let ctx = unsafe { &*raw.cast::<Self>() };
        let _ = catch_unwind(AssertUnwindSafe(|| ctx.run()));
        ctx.barrier.done();
    }
}

/// Applies `f` to every element of `items` in parallel using the persistent worker pool (and the
/// calling thread) with dynamic index claiming, returning the results in input order.
pub fn parallel_map<T, R, F>(items: &[T], f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    let count = items.len();
    if count == 0 {
        return Vec::new();
    }
    if count == 1 {
        return items.iter().map(f).collect();
    }
    let pool = pool();
    if pool.workers == 0 {
        return items.iter().map(f).collect();
    }
    let helper_count = pool.workers.min(count.saturating_sub(1));
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<thread::Result<R>>>> = (0..count).map(|_| Mutex::new(None)).collect();
    let barrier = Barrier { pending: AtomicUsize::new(helper_count), mu: Mutex::new(()), cv: Condvar::new() };
    let ctx = JobCtx { items, f: &f, next: &next, results: &results, barrier: &barrier };
    let task = Task { ctx: std::ptr::from_ref(&ctx).cast::<()>(), call: JobCtx::<'_, T, R, F>::entry };

    {
        let _wait = WaitOnDrop(&barrier);
        {
            let Ok(mut guard) = pool.shared.queue.lock() else {
                barrier.pending.store(0, Ordering::Release);
                return items.iter().map(f).collect();
            };
            for _ in 0..helper_count {
                guard.push_back(task);
            }
        }
        if helper_count == 1 {
            pool.shared.wake.notify_one();
        } else {
            pool.shared.wake.notify_all();
        }
        // Calling thread participates alongside workers.
        ctx.run();
    }

    let mut out = Vec::with_capacity(count);
    for slot in results {
        let taken = slot.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
        match taken {
            Some(Ok(val)) => out.push(val),
            Some(Err(payload)) => resume_unwind(payload),
            None => {}
        }
    }
    out
}

/// Number of total threads (workers + calling thread) available for [`parallel_map`].
pub fn max_threads() -> usize {
    pool().workers.saturating_add(1)
}
