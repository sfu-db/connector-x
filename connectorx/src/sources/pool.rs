//! Shared settings for the r2d2 connection pools of the blocking sources.

use crate::thread_pool::PerProcess;
use r2d2::ManageConnection;
use scheduled_thread_pool::ScheduledThreadPool;
use std::sync::Arc;

/// The worker threads every r2d2 pool hands its connection jobs to.
///
/// Without this, each pool, and so each `read_sql` call, spawns three threads of its own. They
/// exit only after the pool is dropped, so calling `read_sql` in a tight loop could pile up
/// threads until spawning one failed and `scheduled-thread-pool` panicked with `WouldBlock`
/// ("Resource temporarily unavailable", #421).
///
/// One per process: a forked child gets its own, since the parent's threads don't exist there
/// and r2d2 would wait for them to open connections (#123).
fn shared_thread_pool() -> Arc<ScheduledThreadPool> {
    static POOL: PerProcess<ScheduledThreadPool> = PerProcess::new();
    POOL.get(|| {
        let threads = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .max(3);
        ScheduledThreadPool::builder()
            .num_threads(threads)
            .thread_name_pattern("cx-r2d2-worker-{}")
            .build()
    })
}

/// An r2d2 pool builder for a source: up to `max_size` connections, on the shared worker threads.
///
/// Idle and lifetime reaping are off. A source's pool lives for one query, so there is nothing to
/// reap, and r2d2 never cancels a pool's reaper job: on the shared threads, every dropped pool would
/// leave one behind, firing every 30 seconds forever.
///
/// Connections aren't tested on checkout either: they were all opened moments ago for this query,
/// and the test is a round trip to the server for every partition, taken one after another before
/// any data is read (#1240). A connection that did break still fails its first query.
pub(crate) fn builder<M: ManageConnection>(max_size: usize) -> r2d2::Builder<M> {
    r2d2::Pool::builder()
        .max_size(max_size as u32)
        .thread_pool(shared_thread_pool())
        .idle_timeout(None)
        .max_lifetime(None)
        .test_on_check_out(false)
}

#[cfg(test)]
mod tests {
    use super::shared_thread_pool;
    use std::sync::Arc;

    #[test]
    fn pools_share_one_thread_pool() {
        assert!(Arc::ptr_eq(&shared_thread_pool(), &shared_thread_pool()));
    }
}
