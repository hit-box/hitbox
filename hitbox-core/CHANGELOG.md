# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Added
- `KeyParts::subject()`, `KeyParts::take_subject()` and `KeyParts::with_subject()`: an extractor can call the extractor it wraps first and then read the subject ([#369](https://github.com/hit-box/hitbox/pull/369))
- `KeyParts::extend_with_tag_text()`, for key values that read differently in a tag ([#363](https://github.com/hit-box/hitbox/pull/363))
- `CacheableResponse::is_error` (`false` by default), `check_error` and the `Never` predicate: a response that reports an error itself, or that the error predicates of a config match or cannot evaluate, is an upstream error ([#352](https://github.com/hit-box/hitbox/pull/352))
- `PredicateFailed` and `PredicateFailure`, the error of `Predicate::check`; `NonCacheableReason::PredicateFailed` and `NonCacheableRequest::predicate_failed` ([#351](https://github.com/hit-box/hitbox/pull/351))
- `KeyValue`, the byte value of a key part; `KeyParts::extend()`, `CacheKey::from_groups()` and `CacheKey::groups()` ([#349](https://github.com/hit-box/hitbox/pull/349))
- `KeyScope` and `KeyKind`: a key holds the scope of its config (a name or a position, never equal) and its version apart from the prefix and version of the request, and a tag key never equals a data key; `CacheKey::scoped()`, `scope()`, `scope_version()`, `kind()` and `with_kind()` ([#349](https://github.com/hit-box/hitbox/pull/349))
- `CacheConfig::namespace()` and `CacheConfig::version()`, with defaults, scope the keys of a config; unnamed configs key by position, which moves with a reorder ([#349](https://github.com/hit-box/hitbox/pull/349))
- `ExtractorRejected` and `ExtractorRejection`, the error of `Extractor::get` and `TagExtractor::extract_tags` ([#344](https://github.com/hit-box/hitbox/pull/344), [#348](https://github.com/hit-box/hitbox/pull/348))
- Tag-based cache invalidation primitives: `CacheTag`, `CacheTags`, the `TagExtractor` trait, `ChainTagExtractor`, `NeutralTagExtractor`, and `TagAdapter` / `ExtractorExt::into_tag_extractor()` to reuse any key `Extractor` as a tag extractor ([#280](https://github.com/hit-box/hitbox/pull/280))
- `StaticExtractor` for fixed key parts or tags ([#280](https://github.com/hit-box/hitbox/pull/280))
- `TagInvalidation` on `EnabledCacheConfig` (`Check` by default, or `Skip` to disable tag extraction and the read-time check), with `PolicyConfigBuilder::tag_invalidation()` and `PolicyConfig::tag_invalidation_enabled()` ([#280](https://github.com/hit-box/hitbox/pull/280))
- `CacheValue` carries its creation time and optional tags: `with_created()`, `created()`, `with_creation_time()`, `with_tags()`, `with_optional_tags()`, `tags()` ([#280](https://github.com/hit-box/hitbox/pull/280))

### Changed
- `ReadMode::Refill` documents the contract between `get` and `set` of a layered backend ([#367](https://github.com/hit-box/hitbox/pull/367))
- **Breaking:** `CacheKey` and `KeyPart` no longer implement bitcode's `Encode` and `Decode`; `CacheKeyFormat` of hitbox-backend encodes keys ([#360](https://github.com/hit-box/hitbox/pull/360))
- The `key` module is split into private submodules; public paths and key bytes do not change ([#359](https://github.com/hit-box/hitbox/pull/359))
- Predicate docs say "match" instead of "cacheable" ([#358](https://github.com/hit-box/hitbox/pull/358))
- **Breaking:** `PredicateResult::Cacheable` and `NonCacheable` are renamed to `Match` and `NoMatch`: a predicate says whether its subject matches, and its role gives the meaning (a match of an error predicate means do not store). Replace the variant names; behavior does not change ([#353](https://github.com/hit-box/hitbox/pull/353))
- **Breaking:** `ResponseCachePolicy` is an enum with `Cacheable`, `NonCacheable` and `Error`, and `CacheableResponse::cache_policy` takes the error predicates: an upstream error (a Rust `Err` too) is served and not stored, so an entry that the key has stays ([#352](https://github.com/hit-box/hitbox/pull/352))
- **Breaking:** `CacheConfig` gains the `ErrorPredicate` associated type and `error_predicates()`: predicates that detect an upstream error, in addition to `CacheableResponse::is_error` ([#352](https://github.com/hit-box/hitbox/pull/352))
- **Breaking:** `CacheStatus`, `StalePolicy`, `CacheBehaviorPolicy` and `EnabledCacheConfig` are `#[non_exhaustive]`; build the structs with `PolicyConfig::builder()` or from `Default` ([#352](https://github.com/hit-box/hitbox/pull/352))
- **Breaking:** `Predicate::check` returns `Result<PredicateResult<Subject>, PredicateFailed<Subject>>`: a predicate that cannot evaluate its input fails, the request bypasses the cache and a response is not stored; `Not`, `And` and `Or` pass a failure on, so `Not` cannot turn it into cacheable; `PredicateResult::and_then` returns the `Result` ([#351](https://github.com/hit-box/hitbox/pull/351))
- `CacheableRequest::cache_policy` documents the order of its checks: the predicates first, then the extractors, only for a request that the predicates accept ([#350](https://github.com/hit-box/hitbox/pull/350))
- **Breaking:** key part values are bytes: `KeyPart::new` takes `impl Into<KeyValue>`, `KeyPart::value()` returns `Option<&[u8]>` (`value_str()` for text) ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** a key keeps one group per extractor (`KeyParts::push` or `extend`), and equality and hashing include the groups; `KeyParts::append` is removed, and a Bitcode key whose group lengths do not add up fails to decode ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** `CacheTag::try_from(&KeyPart)` replaces `From` and rejects a value that is not UTF-8 ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** `TagExtractor::extract_tags` returns `Result<(Subject, Vec<CacheTag>), ExtractorRejected<Subject>>`: `TagAdapter` passes the rejection of its extractor on and `ChainTagExtractor` stops at the first one; a request whose tags are rejected is not cached, and a response whose tags are rejected is not stored, where an empty tag list let an invalidated entry be served or a stored entry escape invalidation ([#348](https://github.com/hit-box/hitbox/pull/348))
- **Breaking:** `RequestCachePolicy::NonCacheable` holds `NonCacheableRequest` (`#[non_exhaustive]`: the request and a `NonCacheableReason`, `Predicate`, `KeyRejected` or `TagRejected`) instead of the bare request, so an implementation of `CacheableRequest::cache_policy` builds it with `NonCacheableRequest::by_predicate`, `key_rejected` or `tag_rejected` ([#344](https://github.com/hit-box/hitbox/pull/344), [#348](https://github.com/hit-box/hitbox/pull/348))
- **Breaking:** `Extractor::get` returns `Result<KeyParts<Subject>, ExtractorRejected<Subject>>`: an extractor that cannot build a correct key rejects it, with the subject handed back, and the request is not cached; an extractor that never rejects wraps its result in `Ok`, and one that wraps another passes the error on with `?` ([#344](https://github.com/hit-box/hitbox/pull/344))
- **Breaking:** `CacheableRequest::cache_policy` and `CacheableResponse::cache_policy` take an `Option` tag extractor and return the extracted tags alongside the policy (`None` skips extraction); the `CachePolicyFuture` GAT gains a tag-extractor parameter ([#280](https://github.com/hit-box/hitbox/pull/280))
- **Breaking:** `CacheConfig` gains `RequestTagExtractor` / `ResponseTagExtractor` associated types and `request_tag_extractors()` / `response_tag_extractors()` ([#280](https://github.com/hit-box/hitbox/pull/280))

### Fixed
- `CacheValue::ttl()` keeps fractions of a second; it was `None` below one second ([#364](https://github.com/hit-box/hitbox/pull/364))
- `Extractor::get` called on a reference to an extractor (`impl Extractor for &T`) called itself without end; it now calls the extractor behind the reference ([#344](https://github.com/hit-box/hitbox/pull/344))

### Added
- `CacheConfig` and `CacheConfigs` traits for cache configuration abstraction ([#253](https://github.com/hit-box/hitbox/pull/253))

### Changed
- `PolicyConfig` and related policy types moved from `hitbox` crate ([#253](https://github.com/hit-box/hitbox/pull/253))
- **Breaking:** `CacheConfig::policy()` now returns `Arc<PolicyConfig>` instead of `&PolicyConfig` for consistency with other trait methods ([#253](https://github.com/hit-box/hitbox/pull/253))

### Changed
- **Breaking:** `Upstream::call` now takes `self` by value instead of `&mut self` — the FSM calls upstream exactly once, so consuming is semantically correct and simplifies lifetime handling ([#206](https://github.com/hit-box/hitbox/pull/206))
- **Breaking:** `CacheableRequest::cache_policy` now uses a GAT (`CachePolicyFuture<'a, P, E>`) instead of RPITIT, allowing request types with non-`'static` references (e.g. `&'a str`) ([#206](https://github.com/hit-box/hitbox/pull/206))

## [0.2.2] - 2026-02-09

### Added
- `KeyPart::with_key()` method to replace key while keeping the value ([#203](https://github.com/hit-box/hitbox/pull/203))
- `KeyPart::prefixed()` method to add dot-separated prefix to key ([#203](https://github.com/hit-box/hitbox/pull/203))
- `CacheValue::from_config()` constructor from `EntityPolicyConfig` ([#203](https://github.com/hit-box/hitbox/pull/203))
- `CacheableResponse` implementations for scalar types (integers, `bool`, `char`, `String`) and `Vec<T>` ([#203](https://github.com/hit-box/hitbox/pull/203))

## [0.2.1] - 2026-02-05

### Added
- `OffloadKey` enum with `Keyed`, `Explicit`, and `Auto` variants ([#204](https://github.com/hit-box/hitbox/pull/204))
- `Offload::register` method as primary API for background tasks ([#204](https://github.com/hit-box/hitbox/pull/204))

### Deprecated
- `Offload::spawn` in favor of `register` ([#204](https://github.com/hit-box/hitbox/pull/204))

## [0.2.0] - 2026-01-27
### Added
- Initial release
