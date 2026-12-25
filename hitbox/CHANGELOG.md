# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Added
- `ConfigBuilder::error_predicate()` (`Never` by default) and `CacheFuture::with_error_predicates()`: an upstream error is served and not written, so a refresh that gets one keeps the stale entry; visible as the `upstream.error` span field and a debug event ([#352](https://github.com/hit-box/hitbox/pull/352))
- A request whose predicate fails goes to the upstream like a request with a rejected key, visible as the `cache.predicate_failed` span field, a debug event and the `hitbox_predicate_failed_total` counter; `SelectiveCacheFuture` does not try the next config ([#351](https://github.com/hit-box/hitbox/pull/351))
- `ConfigBuilder::namespace()` and `version()`, and `CacheFuture::with_key_scope(KeyScope, version)`: configs that share a backend keep their keys apart, the prefix and version that a request set stay, and a version bump makes old entries miss ([#349](https://github.com/hit-box/hitbox/pull/349))
- A request whose request tags a tag extractor rejects goes to the upstream like a request with a rejected key, in `CacheFuture` and in `SelectiveCacheFuture`, and is visible as the `cache.tag_rejected` span field, a debug event and the `hitbox_tag_rejected_total` counter with a `source` label; a response whose tags are rejected is served but not stored ([#348](https://github.com/hit-box/hitbox/pull/348))
- A request whose cache key an extractor rejects goes to the upstream without a cache read or write, in `CacheFuture` and in `SelectiveCacheFuture` (later configs are not tried); both count it as a miss from the upstream, and it is visible as the `cache.key_rejected` span field, a debug event and the `hitbox_key_rejected_total` counter with a `source` label ([#344](https://github.com/hit-box/hitbox/pull/344))
- Tag invalidation in the cache FSM: request tags are looked up concurrently with the cache read, response tags stored on an entry are checked after a hit, and an entry whose tag was invalidated after it was created is treated as a miss, as is any entry whose tag lookup fails. Entries are stamped with the time their upstream call started, so an invalidation issued during that call still expires them ([#280](https://github.com/hit-box/hitbox/pull/280))
- `ConfigBuilder::request_tags()` / `response_tags()` and `CacheFuture::new_with_tags()` ([#280](https://github.com/hit-box/hitbox/pull/280))
- `hitbox::tag` module re-exporting the tag primitives, and `TagInvalidation` in `hitbox::policy` ([#280](https://github.com/hit-box/hitbox/pull/280))

### Changed
- **Breaking:** `fsm::transitions::HandleStaleTransition` loses the `Revalidate` variant and the `Req` and `U` parameters ([#371](https://github.com/hit-box/hitbox/pull/371))
- **Breaking:** `fsm::transitions::PollCacheTransition` gains a `PollCache` variant, and `AwaitResponseTransition` loses `AwaitResponse` ([#370](https://github.com/hit-box/hitbox/pull/370))
- **Breaking:** `ConcurrencyDecision` has a `Hit` variant for a response that is being stored, and `ConcurrencyManager::check` takes the creation time of a response that the request refused. `ConcurrencyDecision::Await` gives an `Awaited`, which replaces `ConcurrencyError`. The FSM holds a `ConcurrencyPermit` until the cache write ends ([#370](https://github.com/hit-box/hitbox/pull/370))
- **Breaking:** `ConcurrencyDecision::Proceed` holds a `ConcurrencyPermit`, which takes over `resolve` and `cleanup` (now `close`) of `ConcurrencyManager`; a permit that is dropped means a cancelled request ([#365](https://github.com/hit-box/hitbox/pull/365))
- **Breaking:** the re-exported `PredicateResult` has the variants `Match` and `NoMatch` (were `Cacheable` and `NonCacheable`) ([#353](https://github.com/hit-box/hitbox/pull/353))
- **Breaking:** `Config` and `ConfigBuilder` gain a type parameter for the error predicate, and `CacheFuture` a defaulted one; `CacheFuture::revalidate` takes the error predicates ([#352](https://github.com/hit-box/hitbox/pull/352))
- **Breaking:** re-exports the new `Predicate::check` signature of hitbox-core, with `PredicateFailed` and `PredicateFailure` ([#351](https://github.com/hit-box/hitbox/pull/351))
- `SelectiveCacheFuture` scopes each key to its config; a config without a name uses its position (never equal to a name), so tower and reqwest layers key under position `0` by default ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** re-exports the new `Extractor::get` signature and `RequestCachePolicy` of hitbox-core, with `ExtractorRejected`, `ExtractorRejection`, `NonCacheableRequest` and `NonCacheableReason` ([#344](https://github.com/hit-box/hitbox/pull/344))
- **Breaking:** `Config` and `ConfigBuilder` gain type parameters for the request and response tag extractors ([#280](https://github.com/hit-box/hitbox/pull/280))
- **Breaking:** `CacheFuture::revalidate` takes the response tag extractor, so background revalidation re-tags the refreshed entry ([#280](https://github.com/hit-box/hitbox/pull/280))
- Drop the unused `hitbox-moka` dev-dependency ([#315](https://github.com/hit-box/hitbox/pull/315))

### Fixed
- The concurrency limit holds for a stale entry with `StalePolicy::Revalidate`, stored or being stored: each request for it called the upstream ([#371](https://github.com/hit-box/hitbox/pull/371))
- A response that is being stored is a cache hit for new requests, with its expiry, stale policy and tags: a busy key with a concurrency limit of 1 could call the upstream twice on each expiry. Waiters of a cancelled request always share the response of the one that takes over ([#370](https://github.com/hit-box/hitbox/pull/370))
- A response of the upstream after a hit on a lower layer of `CompositionBackend` (tag invalidated, stale or expired entry) is stored in every layer; behind a trait object it was not stored at all ([#366](https://github.com/hit-box/hitbox/pull/366))
- Requests that wait for a cancelled one no longer hang: one of them takes over and the others wait for it; a late request no longer answers the waiters of a newer one ([#365](https://github.com/hit-box/hitbox/pull/365))
- `ConfigBuilder::error_predicate()` docs: a jq check needs a content type check and a size limit before it ([#358](https://github.com/hit-box/hitbox/pull/358))
- `OffloadManager` tracks each registered task until its future is dropped: `wait_all` no longer hangs when its last task ends during the check, panics, or is cancelled before its first poll, a task cancelled before its first poll never runs and frees its key only once its future is dropped, and with deduplication off every task under one key is waited for, counted and cancelled ([#355](https://github.com/hit-box/hitbox/pull/355))
- A cache write that fails, because the backend can't encode or store the value, is logged at warn level instead of being dropped silently ([#310](https://github.com/hit-box/hitbox/pull/310))

### Added
- `SelectiveCacheFuture` for multi-config routing with first-match-wins strategy ([#253](https://github.com/hit-box/hitbox/pull/253))
- `SelectiveConfig` container for multiple `CacheConfig` instances ([#253](https://github.com/hit-box/hitbox/pull/253))

### Changed
- `Config` now implements `CacheConfigs` via `slice::from_ref` ([#253](https://github.com/hit-box/hitbox/pull/253))
- `Config` now stores `policy` as `Arc<PolicyConfig>` ([#253](https://github.com/hit-box/hitbox/pull/253))

### Changed
- **Breaking:** Relaxed FSM lifetime bounds from `'static` to `'offload` for `Req`, `ReqP`, and `E` — enables caching of request types containing references ([#206](https://github.com/hit-box/hitbox/pull/206))

### Added
- Re-export `Upstream`, `Cacheable`, and `OffloadKey` from `hitbox-core` ([#206](https://github.com/hit-box/hitbox/pull/206))

### Fixed
- Redundant intra-doc link targets in the `context` module docs rejected by rustdoc ([#293](https://github.com/hit-box/hitbox/pull/293))
- Clippy `unnecessary_box_pin` and `items_after_test_module` in the unit tests, rejected by Rust 1.101 ([#380](https://github.com/hit-box/hitbox/pull/380))

## [0.2.4] - 2026-02-17

### Added
- Re-export `DisabledOffload`, `Offload`, and `serde` from `hitbox-core` — derive macros now resolve all types through `hitbox::` ([#252](https://github.com/hit-box/hitbox/pull/252))

## [0.2.3] - 2026-02-10

### Fixed
- Correct `stale` field documentation — it is time from cache write until entry becomes stale, not a window after TTL
- Remove arbitrary 5s default TTL from `EnabledCacheConfig` — default is now `None` (cache indefinitely), consistent with `PolicyConfigBuilder` and `EntityPolicyConfig`

## [0.2.2] - 2026-02-09

### Fixed
- Replace `wait_all()` busy-wait loop with `Notify`-based wakeup to avoid burning CPU ([#210](https://github.com/hit-box/hitbox/issues/210))
- Use `DashMap::entry()` to prevent TOCTOU race in offload deduplication check ([#214](https://github.com/hit-box/hitbox/issues/214))
- `OffloadManager::register` now enforces the `max_concurrent_tasks` limit ([#209](https://github.com/hit-box/hitbox/issues/209))

## [0.2.1] - 2026-02-05

### Added
- `OffloadManager::register` method with `OffloadKey` support ([#204](https://github.com/hit-box/hitbox/pull/204))

### Fixed
- SWR revalidation deduplication now works correctly via `OffloadKey::Keyed` ([#204](https://github.com/hit-box/hitbox/pull/204))

### Deprecated
- `OffloadManager::spawn` and `spawn_with_key` in favor of `register` ([#204](https://github.com/hit-box/hitbox/pull/204))

## [0.2.0] - 2026-01-27
### Changed
- Complete rewrite with protocol-agnostic core
- Migrated from actix to tokio/tower ecosystem

## [0.1.0] - 2021-05-29
### Added
- Initial release
