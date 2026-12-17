//! Metrics declaration and initialization.

use std::time::Duration;

#[cfg(feature = "metrics")]
use crate::context::CacheContext;

#[cfg(not(feature = "metrics"))]
use crate::context::CacheContext;

#[cfg(feature = "metrics")]
use lazy_static::lazy_static;

#[cfg(feature = "metrics")]
lazy_static! {
    // Cache status metrics

    /// Track number of cache hit events.
    pub static ref CACHE_HIT_COUNTER: &'static str = {
        metrics::describe_counter!(
            "hitbox_cache_hit_total",
            "Total number of cache hit events."
        );
        "hitbox_cache_hit_total"
    };
    /// Track number of cache miss events.
    pub static ref CACHE_MISS_COUNTER: &'static str = {
        metrics::describe_counter!(
            "hitbox_cache_miss_total",
            "Total number of cache miss events."
        );
        "hitbox_cache_miss_total"
    };
    /// Track number of cache stale events.
    pub static ref CACHE_STALE_COUNTER: &'static str = {
        metrics::describe_counter!(
            "hitbox_cache_stale_total",
            "Total number of cache stale events."
        );
        "hitbox_cache_stale_total"
    };

    /// Track requests that bypassed the cache because a key extractor rejected the key.
    pub static ref KEY_REJECTED_COUNTER: &'static str = {
        metrics::describe_counter!(
            "hitbox_key_rejected_total",
            "Total number of requests not cached because a key extractor rejected the key."
        );
        "hitbox_key_rejected_total"
    };

    /// Track requests that bypassed the cache because a request tag extractor
    /// rejected the tags.
    pub static ref TAG_REJECTED_COUNTER: &'static str = {
        metrics::describe_counter!(
            "hitbox_tag_rejected_total",
            "Total number of requests not cached because a request tag extractor rejected the tags."
        );
        "hitbox_tag_rejected_total"
    };

    /// Track requests that bypassed the cache because a request predicate failed.
    pub static ref PREDICATE_FAILED_COUNTER: &'static str = {
        metrics::describe_counter!(
            "hitbox_predicate_failed_total",
            "Total number of requests not cached because a request predicate could not evaluate them."
        );
        "hitbox_predicate_failed_total"
    };

    // Latency metrics

    /// Histogram of cache request duration.
    pub static ref CACHE_REQUEST_DURATION: &'static str = {
        metrics::describe_histogram!(
            "hitbox_request_duration_seconds",
            metrics::Unit::Seconds,
            "Duration of cache requests in seconds."
        );
        "hitbox_request_duration_seconds"
    };
    /// Metric of upstream message handling timings.
    pub static ref CACHE_UPSTREAM_HANDLING_HISTOGRAM: &'static str = {
        metrics::describe_histogram!(
            "hitbox_upstream_duration_seconds",
            metrics::Unit::Seconds,
            "Duration of upstream requests in seconds."
        );
        "hitbox_upstream_duration_seconds"
    };

    // Offload manager metrics

    /// Track number of offload tasks spawned.
    pub static ref OFFLOAD_TASKS_SPAWNED: &'static str = {
        metrics::describe_counter!(
            "hitbox_offload_tasks_spawned_total",
            "Total number of offload tasks spawned."
        );
        "hitbox_offload_tasks_spawned_total"
    };
    /// Track number of offload tasks completed successfully.
    pub static ref OFFLOAD_TASKS_COMPLETED: &'static str = {
        metrics::describe_counter!(
            "hitbox_offload_tasks_completed_total",
            "Total number of offload tasks completed successfully."
        );
        "hitbox_offload_tasks_completed_total"
    };
    /// Track number of offload tasks that timed out.
    pub static ref OFFLOAD_TASKS_TIMEOUT: &'static str = {
        metrics::describe_counter!(
            "hitbox_offload_tasks_timeout_total",
            "Total number of offload tasks that timed out."
        );
        "hitbox_offload_tasks_timeout_total"
    };
    /// Track number of offload tasks deduplicated (skipped).
    pub static ref OFFLOAD_TASKS_DEDUPLICATED: &'static str = {
        metrics::describe_counter!(
            "hitbox_offload_tasks_deduplicated_total",
            "Total number of offload tasks deduplicated (skipped because already in flight)."
        );
        "hitbox_offload_tasks_deduplicated_total"
    };
    /// Gauge of currently active offload tasks.
    pub static ref OFFLOAD_TASKS_ACTIVE: &'static str = {
        metrics::describe_gauge!(
            "hitbox_offload_tasks_active",
            "Number of currently active offload tasks."
        );
        "hitbox_offload_tasks_active"
    };
    /// Histogram of offload task duration.
    pub static ref OFFLOAD_TASK_DURATION: &'static str = {
        metrics::describe_histogram!(
            "hitbox_offload_task_duration_seconds",
            metrics::Unit::Seconds,
            "Duration of offload tasks in seconds."
        );
        "hitbox_offload_task_duration_seconds"
    };
    /// Track number of offload revalidations completed.
    pub static ref OFFLOAD_REVALIDATION_COMPLETED: &'static str = {
        metrics::describe_counter!(
            "hitbox_offload_revalidation_completed_total",
            "Total number of offload revalidation tasks completed."
        );
        "hitbox_offload_revalidation_completed_total"
    };

    // Note: Per-backend cache metrics (read/write totals, bytes, errors) are defined
    // in hitbox-backend/src/metrics.rs and recorded there. They are not duplicated here.
}

/// Record a request that bypassed the cache because a key extractor rejected the key.
///
/// The `source` label is the name of the extractor.
///
/// When the `metrics` feature is disabled, this function is a no-op.
#[cfg(feature = "metrics")]
#[inline]
pub fn record_key_rejected(rejection: &hitbox_core::ExtractorRejection) {
    metrics::counter!(*KEY_REJECTED_COUNTER, "source" => rejection.source()).increment(1);
}

/// No-op version when metrics feature is disabled.
#[cfg(not(feature = "metrics"))]
#[inline]
pub fn record_key_rejected(_rejection: &hitbox_core::ExtractorRejection) {}

/// Record a request that bypassed the cache because a request tag extractor
/// rejected the tags.
///
/// The `source` label is the name of the extractor.
///
/// When the `metrics` feature is disabled, this function is a no-op.
#[cfg(feature = "metrics")]
#[inline]
pub fn record_tag_rejected(rejection: &hitbox_core::ExtractorRejection) {
    metrics::counter!(*TAG_REJECTED_COUNTER, "source" => rejection.source()).increment(1);
}

/// No-op version when metrics feature is disabled.
#[cfg(not(feature = "metrics"))]
#[inline]
pub fn record_tag_rejected(_rejection: &hitbox_core::ExtractorRejection) {}

/// Record a request that bypassed the cache because a request predicate failed.
///
/// The `source` label is the name of the predicate.
///
/// When the `metrics` feature is disabled, this function is a no-op.
#[cfg(feature = "metrics")]
#[inline]
pub fn record_predicate_failed(failure: &hitbox_core::PredicateFailure) {
    metrics::counter!(*PREDICATE_FAILED_COUNTER, "source" => failure.source()).increment(1);
}

/// No-op version when metrics feature is disabled.
#[cfg(not(feature = "metrics"))]
#[inline]
pub fn record_predicate_failed(_failure: &hitbox_core::PredicateFailure) {}

/// Record upstream call duration.
///
/// This records the time spent calling the upstream service.
///
/// # Arguments
/// * `duration` - Duration of the upstream call
///
/// When the `metrics` feature is disabled, this function is a no-op.
#[cfg(feature = "metrics")]
#[inline]
pub fn record_upstream_duration(duration: Duration) {
    metrics::histogram!(*CACHE_UPSTREAM_HANDLING_HISTOGRAM).record(duration.as_secs_f64());
}

/// No-op version when metrics feature is disabled.
#[cfg(not(feature = "metrics"))]
#[inline]
pub fn record_upstream_duration(_duration: Duration) {}

/// Record metrics from a CacheContext after a cache operation.
///
/// This helper extracts metrics from the context and records them
/// with appropriate labels per backend and status.
///
/// # Arguments
/// * `ctx` - The cache context containing operation results
/// * `duration` - Duration of the cache request
/// * `revalidate` - If true, this was a background revalidation request
///
/// When the `metrics` feature is disabled, this function is a no-op
/// and will be eliminated by the compiler.
#[cfg(feature = "metrics")]
#[inline]
pub fn record_context_metrics(ctx: &CacheContext, duration: Duration, revalidate: bool) {
    let status = ctx.status.as_str();
    let backend = ctx.source.as_str();

    // Record request duration with status and backend labels
    metrics::histogram!(
        *CACHE_REQUEST_DURATION,
        "status" => status,
        "backend" => backend.to_string()
    )
    .record(duration.as_secs_f64());

    // Record cache status counter
    let counter = match ctx.status {
        crate::context::CacheStatus::Hit => Some(*CACHE_HIT_COUNTER),
        crate::context::CacheStatus::Miss => Some(*CACHE_MISS_COUNTER),
        crate::context::CacheStatus::Stale => Some(*CACHE_STALE_COUNTER),
        // A status that this version does not know has no counter of its own; the
        // duration histogram above still carries it as a label
        _ => None,
    };
    if let Some(counter) = counter {
        metrics::counter!(counter, "backend" => backend.to_string()).increment(1);
    }

    // Record revalidation completion
    if revalidate {
        metrics::counter!(*OFFLOAD_REVALIDATION_COMPLETED).increment(1);
    }
}

/// No-op version when metrics feature is disabled.
/// The compiler will eliminate this empty function call.
#[cfg(not(feature = "metrics"))]
#[inline]
pub fn record_context_metrics(_ctx: &CacheContext, _duration: Duration, _revalidate: bool) {}

#[cfg(all(test, feature = "metrics"))]
mod tests {
    use std::collections::HashMap;

    use hitbox_core::{ExtractorRejection, PredicateFailure};
    use metrics_util::debugging::{DebugValue, DebuggingRecorder};

    use super::*;

    #[test]
    fn rejected_keys_are_counted_by_source() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            record_key_rejected(&ExtractorRejection::new(
                "query",
                "the query string failed to parse",
            ));
            record_key_rejected(&ExtractorRejection::new(
                "query",
                "the query string failed to parse",
            ));
            record_key_rejected(&ExtractorRejection::new(
                "body",
                "the request body failed to read",
            ));
        });

        let counts: HashMap<String, u64> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| {
                if key.key().name() != "hitbox_key_rejected_total" {
                    return None;
                }
                // The message is not a label: it can hold text from the request
                assert_eq!(key.key().labels().count(), 1);
                let source = key.key().labels().find(|label| label.key() == "source")?;
                let DebugValue::Counter(count) = value else {
                    return None;
                };
                Some((source.value().to_string(), count))
            })
            .collect();

        assert_eq!(counts.len(), 2);
        assert_eq!(counts["query"], 2);
        assert_eq!(counts["body"], 1);
    }

    #[test]
    fn rejected_tags_are_counted_apart_from_rejected_keys() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            record_tag_rejected(&ExtractorRejection::new("query", "not UTF-8"));
            record_key_rejected(&ExtractorRejection::new("query", "not UTF-8"));
            record_tag_rejected(&ExtractorRejection::new("query", "not UTF-8"));
        });

        let counts: HashMap<String, u64> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| {
                let DebugValue::Counter(count) = value else {
                    return None;
                };
                let source = key.key().labels().find(|label| label.key() == "source")?;
                Some((format!("{} {}", key.key().name(), source.value()), count))
            })
            .collect();

        assert_eq!(counts["hitbox_tag_rejected_total query"], 2);
        assert_eq!(counts["hitbox_key_rejected_total query"], 1);
    }

    #[test]
    fn failed_predicates_are_counted_by_source() {
        let recorder = DebuggingRecorder::new();
        let snapshotter = recorder.snapshotter();
        metrics::with_local_recorder(&recorder, || {
            record_predicate_failed(&PredicateFailure::new("body", "the body is not JSON"));
            record_predicate_failed(&PredicateFailure::new("body", "the body failed to read"));
            record_key_rejected(&ExtractorRejection::new("body", "not UTF-8"));
        });

        let counts: HashMap<String, u64> = snapshotter
            .snapshot()
            .into_vec()
            .into_iter()
            .filter_map(|(key, _, _, value)| {
                let DebugValue::Counter(count) = value else {
                    return None;
                };
                // The message is not a label: it can hold text from the request
                assert_eq!(key.key().labels().count(), 1);
                let source = key.key().labels().find(|label| label.key() == "source")?;
                Some((format!("{} {}", key.key().name(), source.value()), count))
            })
            .collect();

        assert_eq!(counts["hitbox_predicate_failed_total body"], 2);
        assert_eq!(counts["hitbox_key_rejected_total body"], 1);
    }
}
