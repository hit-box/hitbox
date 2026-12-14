//! A request with a rejected cache key or a failed request predicate is counted as a
//! miss by both state machines.
//!
//! The test binary has one test: the recorder is global, and a second test would
//! record into the same counters.
#![cfg(feature = "metrics")]

use hitbox_test::fsm::FsmWorld;
use hitbox_test::fsm::world::FsmConfig;
use metrics_util::debugging::{DebugValue, DebuggingRecorder, Snapshotter};

/// What the recorder got since the last call, for the metrics of one request.
#[derive(Debug, PartialEq)]
struct Recorded {
    key_rejected: u64,
    predicate_failed: u64,
    miss_from_upstream: u64,
    request_durations: usize,
    upstream_durations: usize,
}

fn recorded(snapshotter: &Snapshotter) -> Recorded {
    let mut recorded = Recorded {
        key_rejected: 0,
        predicate_failed: 0,
        miss_from_upstream: 0,
        request_durations: 0,
        upstream_durations: 0,
    };
    for (key, _, _, value) in snapshotter.snapshot().into_vec() {
        let key = key.key();
        let has_label = |name: &str, value: &str| {
            key.labels()
                .any(|label| label.key() == name && label.value() == value)
        };
        match (key.name(), value) {
            ("hitbox_key_rejected_total", DebugValue::Counter(count))
                if has_label("source", "fixed") =>
            {
                recorded.key_rejected += count;
            }
            ("hitbox_predicate_failed_total", DebugValue::Counter(count))
                if has_label("source", "fixed_predicate") =>
            {
                recorded.predicate_failed += count;
            }
            ("hitbox_cache_miss_total", DebugValue::Counter(count))
                if has_label("backend", "upstream") =>
            {
                recorded.miss_from_upstream += count;
            }
            ("hitbox_request_duration_seconds", DebugValue::Histogram(samples))
                if has_label("status", "miss") =>
            {
                recorded.request_durations += samples.len();
            }
            ("hitbox_upstream_duration_seconds", DebugValue::Histogram(samples)) => {
                recorded.upstream_durations += samples.len();
            }
            _ => {}
        }
    }
    recorded
}

fn world() -> FsmWorld {
    let mut world = FsmWorld::new();
    world.upstream_delay_ms = 0;
    world
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_key_and_failed_predicate_are_counted_as_a_miss_by_both_state_machines() {
    let recorder = DebuggingRecorder::new();
    let snapshotter = recorder.snapshotter();
    recorder.install().expect("no other recorder is installed");

    let one_rejected_request = Recorded {
        key_rejected: 1,
        predicate_failed: 0,
        miss_from_upstream: 1,
        request_durations: 1,
        upstream_durations: 1,
    };

    // CacheFuture
    let mut plain = world();
    plain.config.key_rejected = true;
    plain.run_requests(1, 100).await;
    assert_eq!(plain.results.upstream_call_count, 1);
    assert_eq!(recorded(&snapshotter), one_rejected_request);

    // SelectiveCacheFuture: the config matches and its extractor rejects the key
    let mut selective = world();
    selective.selective_configs = vec![FsmConfig {
        key_rejected: true,
        ..selective.config.clone()
    }];
    selective.run_selective_requests(1, 100).await;
    assert_eq!(selective.results.upstream_call_count, 1);
    assert_eq!(recorded(&snapshotter), one_rejected_request);

    let one_failed_request = Recorded {
        key_rejected: 0,
        predicate_failed: 1,
        miss_from_upstream: 1,
        request_durations: 1,
        upstream_durations: 1,
    };

    // CacheFuture: the request predicate fails
    let mut plain = world();
    plain.config.request_predicate_fails = true;
    plain.run_requests(1, 100).await;
    assert_eq!(plain.results.upstream_call_count, 1);
    assert_eq!(recorded(&snapshotter), one_failed_request);

    // SelectiveCacheFuture: the request predicates of the config fail
    let mut selective = world();
    selective.selective_configs = vec![FsmConfig {
        request_predicate_fails: true,
        ..selective.config.clone()
    }];
    selective.run_selective_requests(1, 100).await;
    assert_eq!(selective.results.upstream_call_count, 1);
    assert_eq!(recorded(&snapshotter), one_failed_request);

    // SelectiveCacheFuture: no config matches, so the request is outside the cache
    // and is not counted
    let mut unmatched = world();
    unmatched.selective_configs = vec![FsmConfig {
        request_cacheable: false,
        ..unmatched.config.clone()
    }];
    unmatched.run_selective_requests(1, 100).await;
    assert_eq!(unmatched.results.upstream_call_count, 1);
    assert_eq!(
        recorded(&snapshotter),
        Recorded {
            key_rejected: 0,
            predicate_failed: 0,
            miss_from_upstream: 0,
            request_durations: 0,
            upstream_durations: 0,
        }
    );
}
