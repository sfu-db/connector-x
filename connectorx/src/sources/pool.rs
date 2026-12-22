//! Shared settings for the r2d2 connection pools of the blocking sources.

use crate::thread_pool::PerProcess;
use r2d2::ManageConnection;
use scheduled_thread_pool::ScheduledThreadPool;
use std::sync::Arc;
use std::time::Duration;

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
/// `connect_timeout` (the URL's `connect_timeout` parameter) bounds how long building the pool and
/// each checkout wait for a connection; r2d2's default is 30 seconds. While it waits, r2d2 retries
/// failed connects, and its timeout error carries the last connect error.
///
/// Idle and lifetime reaping are off. A source's pool lives for one query, so there is nothing to
/// reap, and r2d2 never cancels a pool's reaper job: on the shared threads, every dropped pool would
/// leave one behind, firing every 30 seconds forever.
///
/// Connections aren't tested on checkout either: they were all opened moments ago for this query,
/// and the test is a round trip to the server for every partition, taken one after another before
/// any data is read (#1240). A connection that did break still fails its first query.
pub(crate) fn builder<M: ManageConnection>(
    max_size: usize,
    connect_timeout: Option<Duration>,
) -> r2d2::Builder<M> {
    let builder = r2d2::Pool::builder()
        .max_size(max_size as u32)
        .thread_pool(shared_thread_pool())
        .idle_timeout(None)
        .max_lifetime(None)
        .test_on_check_out(false);
    match connect_timeout {
        Some(timeout) => builder.connection_timeout(timeout),
        None => builder,
    }
}

/// An r2d2 error handler that keeps the last connect error with all its causes.
///
/// r2d2's timeout error carries only the last connect error's own message. For tokio-postgres
/// that is just "db error"; the server's message (e.g. a failed login) is in its source.
#[cfg(feature = "src_postgres")]
#[derive(Debug, Default, Clone)]
pub(crate) struct LastError(Arc<std::sync::Mutex<Option<String>>>);

#[cfg(feature = "src_postgres")]
impl<E: std::error::Error> r2d2::HandleError<E> for LastError {
    fn handle_error(&self, error: E) {
        // What r2d2's default handler does.
        log::error!("{error}");
        let mut message = error.to_string();
        let mut source = error.source();
        while let Some(cause) = source {
            message.push_str(": ");
            message.push_str(&cause.to_string());
            source = cause.source();
        }
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
    }
}

#[cfg(feature = "src_postgres")]
impl LastError {
    /// `err` with the last connect error and its causes, if one was recorded.
    pub(crate) fn explain(&self, err: r2d2::Error) -> anyhow::Error {
        match self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            Some(cause) => anyhow::anyhow!("timed out waiting for connection: {cause}"),
            None => err.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::shared_thread_pool;
    use std::sync::Arc;

    #[test]
    fn pools_share_one_thread_pool() {
        assert!(Arc::ptr_eq(&shared_thread_pool(), &shared_thread_pool()));
    }

    #[cfg(feature = "src_postgres")]
    mod last_error {
        use super::super::{builder, LastError};
        use std::time::Duration;

        #[derive(Debug)]
        struct Outer(std::io::Error);
        impl std::fmt::Display for Outer {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("db error")
            }
        }
        impl std::error::Error for Outer {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        /// A connection manager whose connects always fail like a rejected tokio-postgres login.
        #[derive(Debug)]
        struct Failing;
        impl r2d2::ManageConnection for Failing {
            type Connection = ();
            type Error = Outer;
            fn connect(&self) -> Result<(), Outer> {
                Err(Outer(std::io::Error::other(
                    "password authentication failed",
                )))
            }
            fn is_valid(&self, _: &mut ()) -> Result<(), Outer> {
                Ok(())
            }
            fn has_broken(&self, _: &mut ()) -> bool {
                false
            }
        }

        #[test]
        fn timeout_error_keeps_the_causes_of_the_last_connect_error() {
            let last = LastError::default();
            let start = std::time::Instant::now();
            let Err(err) = builder(1, Some(Duration::from_secs(1)))
                .error_handler(Box::new(last.clone()))
                .build(Failing)
            else {
                panic!("no connection can be opened");
            };
            assert!(start.elapsed() < Duration::from_secs(10));
            assert_eq!(
                last.explain(err).to_string(),
                "timed out waiting for connection: db error: password authentication failed"
            );
        }
    }
}
