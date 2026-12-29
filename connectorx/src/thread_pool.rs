//! The rayon thread pool partitions are read on, and a helper for keeping process-wide pools
//! usable in a forked child.
//!
//! A child created by `fork()` inherits a copy of the parent's memory, including any thread pool
//! it built, but none of its threads. Work handed to such a pool waits forever for workers that
//! don't exist. So `read_sql` hung, at 0% CPU, in children forked (`multiprocessing` with the
//! `fork` start method, pre-forking web servers, ...) after the parent had read anything with
//! ConnectorX (#123, #814). Every process-wide pool is therefore kept with the id of the process
//! that built it, and rebuilt when that id changes.

use rayon::ThreadPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A value built once per process: a forked child gets its own instead of the parent's.
pub(crate) struct PerProcess<T> {
    slot: Mutex<Option<(u32, Arc<T>)>>,
}

impl<T> PerProcess<T> {
    pub(crate) const fn new() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }

    /// This process's value, built with `init` the first time it is asked for.
    pub(crate) fn get(&self, init: impl FnOnce() -> T) -> Arc<T> {
        let pid = std::process::id();
        // A panic while building leaves `None` behind, so poisoning holds nothing to protect.
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((owner, value)) = slot.as_ref() {
            if *owner == pid {
                return value.clone();
            }
        }
        if let Some((_, inherited)) = slot.take() {
            // The parent's pool, without its threads. Dropping it would signal and wait on
            // workers that don't exist in this process, so it is leaked instead: one per fork.
            std::mem::forget(inherited);
        }
        let value = Arc::new(init());
        *slot = Some((pid, value.clone()));
        value
    }

    /// Forget this process's value, so the next `get` builds a new one.
    pub(crate) fn reset(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = None;
    }
}

static RAYON_POOL: PerProcess<ThreadPool> = PerProcess::new();
/// Threads for the rayon pool; 0 means rayon's default (one per CPU, or `RAYON_NUM_THREADS`).
static NUM_THREADS: AtomicUsize = AtomicUsize::new(0);

/// Set how many threads read partitions in parallel. Applies to reads started afterwards.
pub fn set_num_threads(num: usize) {
    NUM_THREADS.store(num, Ordering::Relaxed);
    RAYON_POOL.reset();
}

/// The rayon pool of this process.
pub(crate) fn rayon_pool() -> Arc<ThreadPool> {
    RAYON_POOL.get(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(NUM_THREADS.load(Ordering::Relaxed))
            .thread_name(|i| format!("cx-worker-{i}"))
            .build()
            .expect("cannot start the ConnectorX worker threads")
    })
}

/// Run `op` on this process's rayon pool, so that the parallel iterators inside it use that
/// pool rather than rayon's global one, which a forked child can't use.
pub fn install<R: Send>(op: impl FnOnce() -> R + Send) -> R {
    rayon_pool().install(op)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_built_once_per_process() {
        static VALUE: PerProcess<usize> = PerProcess::new();
        let a = VALUE.get(|| 1);
        let b = VALUE.get(|| 2);
        assert!(Arc::ptr_eq(&a, &b));
        VALUE.reset();
        assert_eq!(*VALUE.get(|| 3), 3);
    }

    #[test]
    fn a_value_from_another_process_is_rebuilt() {
        static VALUE: PerProcess<usize> = PerProcess::new();
        // Pretend the slot was filled by the parent before a fork.
        *VALUE.slot.lock().unwrap() = Some((std::process::id().wrapping_add(1), Arc::new(1)));
        assert_eq!(*VALUE.get(|| 2), 2);
    }

    #[test]
    fn install_runs_on_the_connectorx_pool() {
        let name = install(|| std::thread::current().name().map(str::to_string));
        assert!(name.is_some_and(|n| n.starts_with("cx-worker-")));
    }
}
