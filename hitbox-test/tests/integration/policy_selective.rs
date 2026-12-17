//! The selective cache future routes a request to the first config whose request
//! predicates match: a config that does not match never keys the request, a
//! rejected key or rejected request tags bypass the cache without trying later
//! configs, and a refresh of a stale entry writes the scoped key of the matched
//! config and keeps the entry when the upstream fails.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{TimeDelta, Utc};
use hitbox::backend::CacheBackend;
use hitbox::concurrency::NoopConcurrencyManager;
use hitbox::fsm::SelectiveCacheFuture;
use hitbox::offload::OffloadManager;
use hitbox::policy::{PolicyConfig, StalePolicy};
use hitbox::predicate::PredicateResult;
use hitbox::{
    CacheContext, CacheKey, CacheStatus, CacheValue, Config, ConfigBuilder, Extractor,
    ExtractorRejected, ExtractorRejection, KeyPart, KeyParts, KeyScope, Predicate, PredicateFailed,
    SelectiveConfig,
};
use hitbox_test::fsm::world::{
    ConfigurableErrorPredicate, ConfigurableResponsePredicate, ConfigurableUpstream,
    FixedRequestTags, FixedResponseTags, SimpleRequest, SimpleResponse,
};
use hitbox_test::mock_backend::MockBackend;

/// How often the request predicate and the key extractor of one config ran.
#[derive(Clone, Default)]
struct Calls {
    predicate: Arc<AtomicUsize>,
    extractor: Arc<AtomicUsize>,
}

impl Calls {
    fn predicate(&self) -> usize {
        self.predicate.load(Ordering::SeqCst)
    }

    fn extractor(&self) -> usize {
        self.extractor.load(Ordering::SeqCst)
    }
}

/// A request predicate that counts its calls and gives a fixed answer.
struct CountingPredicate {
    calls: Arc<AtomicUsize>,
    matches: bool,
}

#[async_trait]
impl Predicate for CountingPredicate {
    type Subject = SimpleRequest;

    async fn check(
        &self,
        subject: SimpleRequest,
    ) -> Result<PredicateResult<SimpleRequest>, PredicateFailed<SimpleRequest>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(if self.matches {
            PredicateResult::Match(subject)
        } else {
            PredicateResult::NoMatch(subject)
        })
    }
}

/// A key extractor that counts its calls and gives every request the fixed key,
/// or rejects the key when `reject` is set.
struct CountingExtractor {
    calls: Arc<AtomicUsize>,
    reject: bool,
}

#[async_trait]
impl Extractor for CountingExtractor {
    type Subject = SimpleRequest;

    async fn get(
        &self,
        subject: SimpleRequest,
    ) -> Result<KeyParts<SimpleRequest>, ExtractorRejected<SimpleRequest>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.reject {
            return Err(ExtractorRejected::new(
                subject,
                ExtractorRejection::new("counting", "the test rejects the key"),
            ));
        }
        let mut parts = KeyParts::new(subject);
        parts.push(KeyPart::new("fixed_key", Some("value")));
        Ok(parts)
    }
}

type TestConfig = Config<
    CountingPredicate,
    ConfigurableResponsePredicate,
    CountingExtractor,
    FixedRequestTags,
    FixedResponseTags,
    ConfigurableErrorPredicate,
>;

/// A config whose request predicate answers `matches` and whose extractor gives
/// the fixed key, both counted in `calls`. Responses are cacheable and are not
/// upstream errors.
fn config(
    matches: bool,
    calls: &Calls,
) -> ConfigBuilder<
    CountingPredicate,
    ConfigurableResponsePredicate,
    CountingExtractor,
    FixedRequestTags,
    FixedResponseTags,
    ConfigurableErrorPredicate,
> {
    Config::builder()
        .request_predicate(CountingPredicate {
            calls: calls.predicate.clone(),
            matches,
        })
        .response_predicate(ConfigurableResponsePredicate {
            cacheable: true,
            fails: false,
        })
        .error_predicate(ConfigurableErrorPredicate {
            is_error: false,
            fails: false,
        })
        .extractor(CountingExtractor {
            calls: calls.extractor.clone(),
            reject: false,
        })
        .request_tags(FixedRequestTags { reject: false })
        .response_tags(FixedResponseTags { reject: false })
        .policy(PolicyConfig::builder().ttl(Duration::from_secs(60)).build())
}

/// A policy that refreshes a stale entry with `stale_policy`.
fn refreshing(stale_policy: StalePolicy) -> PolicyConfig {
    PolicyConfig::builder()
        .ttl(Duration::from_secs(60))
        .stale_policy(stale_policy)
        .build()
}

/// The fixed key in a config scope and version.
fn key(scope: KeyScope, version: u32) -> CacheKey {
    CacheKey::from_str("fixed_key", "value").scoped(scope, version)
}

/// What one request through the selective cache future gave.
struct Served {
    value: u32,
    status: CacheStatus,
    upstream_calls: usize,
}

/// Runs one request for `value` through `configs`. A background refresh that
/// the request started has finished when it returns.
async fn run(configs: Vec<TestConfig>, backend: &Arc<MockBackend>, value: u32) -> Served {
    let calls = Arc::new(AtomicUsize::new(0));
    let offload = OffloadManager::with_defaults();
    let (response, ctx) = SelectiveCacheFuture::new(
        SelectiveConfig::new(configs),
        backend.clone(),
        SimpleRequest(value),
        ConfigurableUpstream::new(calls.clone(), 0),
        offload.clone(),
        NoopConcurrencyManager,
    )
    .await;
    offload.wait_all().await;
    Served {
        value: response.0,
        status: ctx.status,
        upstream_calls: calls.load(Ordering::SeqCst),
    }
}

/// Stores `value` at `key` as an entry that is stale but not expired.
async fn store_stale(backend: &MockBackend, key: &CacheKey, value: u32) {
    let expire = Some(Utc::now() + TimeDelta::hours(1));
    let stale = Some(Utc::now() - TimeDelta::seconds(1));
    let mut ctx = CacheContext::default().boxed();
    backend
        .set::<SimpleResponse>(key, &CacheValue::new(value, expire, stale), &mut ctx)
        .await
        .unwrap();
}

/// The value stored at `key`.
async fn stored(backend: &MockBackend, key: &CacheKey) -> Option<u32> {
    let mut ctx = CacheContext::default().boxed();
    backend
        .get::<SimpleResponse>(key, &mut ctx)
        .await
        .unwrap()
        .map(CacheValue::into_inner)
}

/// A request predicate that does not match skips the key extraction of its
/// config: only the config that matches keys the request.
#[tokio::test]
async fn a_config_that_does_not_match_never_extracts_a_key() {
    let backend = Arc::new(MockBackend::new());
    let first = Calls::default();
    let second = Calls::default();

    let served = run(
        vec![config(false, &first).build(), config(true, &second).build()],
        &backend,
        1,
    )
    .await;

    assert_eq!(first.predicate(), 1);
    assert_eq!(
        first.extractor(),
        0,
        "a config that does not match keys nothing"
    );
    assert_eq!(second.predicate(), 1);
    assert_eq!(second.extractor(), 1);
    assert_eq!(served.upstream_calls, 1);
    assert_eq!(
        stored(&backend, &key(KeyScope::Position(1), 0)).await,
        Some(1)
    );
}

/// A rejected key bypasses the cache: the backend is neither read nor written,
/// the upstream answers, and the later config is not tried.
#[tokio::test]
async fn a_rejected_key_reads_and_writes_nothing_and_skips_later_configs() {
    let backend = Arc::new(MockBackend::new());
    let first = Calls::default();
    let second = Calls::default();
    let rejecting = config(true, &first).extractor(CountingExtractor {
        calls: first.extractor.clone(),
        reject: true,
    });

    let served = run(
        vec![rejecting.build(), config(true, &second).build()],
        &backend,
        1,
    )
    .await;

    assert_eq!(served.value, 1);
    assert_eq!(served.upstream_calls, 1);
    assert_eq!(backend.read_count(), 0);
    assert_eq!(backend.write_count(), 0);
    assert_eq!(first.extractor(), 1);
    assert_eq!(second.predicate(), 0, "a later config must not be tried");
    assert_eq!(second.extractor(), 0);
}

/// Rejected request tags bypass the cache: the backend is neither read nor
/// written, the upstream answers, and the later config is not tried.
#[tokio::test]
async fn rejected_request_tags_read_and_write_nothing_and_skip_later_configs() {
    let backend = Arc::new(MockBackend::new());
    let first = Calls::default();
    let second = Calls::default();
    let rejecting = config(true, &first).request_tags(FixedRequestTags { reject: true });

    let served = run(
        vec![rejecting.build(), config(true, &second).build()],
        &backend,
        1,
    )
    .await;

    assert_eq!(served.value, 1);
    assert_eq!(served.upstream_calls, 1);
    assert_eq!(backend.read_count(), 0);
    assert_eq!(backend.write_count(), 0);
    // The key was extracted before the tags were rejected
    assert_eq!(first.extractor(), 1);
    assert_eq!(second.predicate(), 0, "a later config must not be tried");
    assert_eq!(second.extractor(), 0);
}

/// One config that refreshes a stale entry with `stale_policy`, named "users"
/// with version 1, whose error predicate makes every response an upstream error
/// when `upstream_error` is set.
fn refreshing_config(stale_policy: StalePolicy, upstream_error: bool) -> Vec<TestConfig> {
    let config = config(true, &Calls::default())
        .error_predicate(ConfigurableErrorPredicate {
            is_error: upstream_error,
            fails: false,
        })
        .policy(refreshing(stale_policy))
        .namespace("users")
        .version(1)
        .build();
    vec![config]
}

/// An upstream error during the refresh of a stale entry is not written: the
/// stale entry stays, with the synchronous and with the background refresh.
#[tokio::test]
async fn an_upstream_error_during_a_refresh_keeps_the_stale_entry() {
    for (stale_policy, served_value, served_status) in [
        // The request waits for the refresh and gets the error
        (StalePolicy::Revalidate, 2, CacheStatus::Miss),
        // The request gets the stale value, the refresh runs in the background
        (StalePolicy::OffloadRevalidate, 1, CacheStatus::Stale),
    ] {
        let backend = Arc::new(MockBackend::new());
        let scoped = key(KeyScope::name("users"), 1);
        store_stale(&backend, &scoped, 1).await;
        backend.reset_counters();

        let served = run(refreshing_config(stale_policy, true), &backend, 2).await;

        assert_eq!(served.value, served_value, "{stale_policy:?}");
        assert_eq!(served.status, served_status, "{stale_policy:?}");
        // The request read the stale entry, and the refresh ran and got the error
        assert_eq!(backend.read_hit_count(), 1, "{stale_policy:?}");
        assert_eq!(served.upstream_calls, 1, "{stale_policy:?}");
        assert_eq!(backend.write_count(), 0, "{stale_policy:?}");
        assert_eq!(stored(&backend, &scoped).await, Some(1), "{stale_policy:?}");
    }
}

/// A refresh that gets a cacheable response replaces the stale entry, with the
/// synchronous and with the background refresh.
#[tokio::test]
async fn a_successful_refresh_replaces_the_stale_entry() {
    for stale_policy in [StalePolicy::Revalidate, StalePolicy::OffloadRevalidate] {
        let backend = Arc::new(MockBackend::new());
        let scoped = key(KeyScope::name("users"), 1);
        store_stale(&backend, &scoped, 1).await;
        backend.reset_counters();

        let served = run(refreshing_config(stale_policy, false), &backend, 2).await;

        // The request read the stale entry, and the refresh ran
        assert_eq!(backend.read_hit_count(), 1, "{stale_policy:?}");
        assert_eq!(served.upstream_calls, 1, "{stale_policy:?}");
        assert_eq!(backend.write_count(), 1, "{stale_policy:?}");
        assert_eq!(stored(&backend, &scoped).await, Some(2), "{stale_policy:?}");
    }
}

/// A refresh writes the key in the scope of the matched config: its name when
/// it has one, else its position, with its version. The backend holds no entry
/// at another scope.
#[tokio::test]
async fn a_refresh_writes_the_scoped_key_of_the_matched_config() {
    let named = |stale_policy| {
        config(true, &Calls::default())
            .policy(refreshing(stale_policy))
            .namespace("users")
            .version(3)
            .build()
    };
    let unnamed = |stale_policy| {
        config(true, &Calls::default())
            .policy(refreshing(stale_policy))
            .version(3)
            .build()
    };
    // The first config does not match, so the second one handles the request
    let skipped = || config(false, &Calls::default()).build();

    for stale_policy in [StalePolicy::Revalidate, StalePolicy::OffloadRevalidate] {
        let cases = [
            (
                named(stale_policy),
                KeyScope::name("users"),
                KeyScope::Position(1),
            ),
            (
                unnamed(stale_policy),
                KeyScope::Position(1),
                KeyScope::Position(0),
            ),
        ];
        for (matched, scope, other) in cases {
            let backend = Arc::new(MockBackend::new());
            let scoped = key(scope.clone(), 3);
            store_stale(&backend, &scoped, 1).await;
            backend.reset_counters();

            let served = run(vec![skipped(), matched], &backend, 2).await;

            // The request read the stale entry, and the refresh ran
            assert_eq!(backend.read_hit_count(), 1, "{stale_policy:?} {scope:?}");
            assert_eq!(served.upstream_calls, 1, "{stale_policy:?} {scope:?}");
            assert_eq!(
                stored(&backend, &scoped).await,
                Some(2),
                "{stale_policy:?} {scope:?}"
            );
            assert_eq!(backend.cache_entry_count(), 1, "{stale_policy:?} {scope:?}");
            assert_eq!(stored(&backend, &key(other, 3)).await, None);
            assert_eq!(stored(&backend, &key(KeyScope::None, 0)).await, None);
        }
    }
}
