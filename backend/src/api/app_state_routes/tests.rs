use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::Notify;

use super::*;

#[tokio::test]
async fn coalesced_snapshot_runs_one_build_for_concurrent_callers() {
    let cache = Arc::new(CoalescedSnapshot::new());
    let builds = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let first = {
        let cache = cache.clone();
        let builds = builds.clone();
        let started = started.clone();
        let release = release.clone();
        tokio::spawn(async move {
            cache
                .get_or_try_init(|| async move {
                    builds.fetch_add(1, Ordering::SeqCst);
                    started.notify_one();
                    release.notified().await;
                    Ok::<_, ()>(42)
                })
                .await
        })
    };

    started.notified().await;

    let second = {
        let cache = cache.clone();
        let builds = builds.clone();
        tokio::spawn(async move {
            cache
                .get_or_try_init(|| async move {
                    builds.fetch_add(1, Ordering::SeqCst);
                    Ok::<_, ()>(99)
                })
                .await
        })
    };

    tokio::task::yield_now().await;
    assert_eq!(builds.load(Ordering::SeqCst), 1);

    release.notify_one();
    assert_eq!(
        first
            .await
            .expect("first caller task")
            .expect("first value"),
        42
    );
    assert_eq!(
        second
            .await
            .expect("second caller task")
            .expect("second value"),
        42
    );
    assert_eq!(builds.load(Ordering::SeqCst), 1);
}

/// The reason this is not a time-based cache: a caller that arrives after a
/// build finished may have changed something in between, so it rebuilds.
#[tokio::test]
async fn a_caller_arriving_after_a_build_never_gets_that_build() {
    let cache = CoalescedSnapshot::new();
    let builds = AtomicUsize::new(0);
    let mut build = || async { Ok::<_, ()>(builds.fetch_add(1, Ordering::SeqCst) + 1) };

    assert_eq!(cache.get_or_try_init(&mut build).await, Ok(1));
    assert_eq!(cache.get_or_try_init(&mut build).await, Ok(2));
    assert_eq!(builds.load(Ordering::SeqCst), 2);
}
