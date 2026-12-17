# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Changed
- Follows hitbox-core's rename of `PredicateResult` variants to `Match` and `NoMatch`; no API change ([#353](https://github.com/hit-box/hitbox/pull/353))
- A function call whose predicate fails is not cached (`NonCacheableReason::PredicateFailed`) ([#351](https://github.com/hit-box/hitbox/pull/351))
- A function call whose tags a tag extractor rejects is not cached (`NonCacheableReason::TagRejected`) ([#348](https://github.com/hit-box/hitbox/pull/348))
- **Breaking:** `FnExtractor` and the `CacheableRequest` impls of `Args` follow the new `Extractor::get` and `RequestCachePolicy` of hitbox-core ([#344](https://github.com/hit-box/hitbox/pull/344))
- `Args<T>` implements the tag-aware `CacheableRequest::cache_policy`; `#[cached]` users need no changes ([#280](https://github.com/hit-box/hitbox/pull/280))

### Added
- `KeyExtract::extract_groups()`: `FnExtractor` keys one group per argument, and a skipped argument adds none ([#349](https://github.com/hit-box/hitbox/pull/349))
- `CacheAccess` trait for `#[cached]` macro — supports `Cache<B,CM,O>`, `&Cache`, and `Arc<Cache>` ([#206](https://github.com/hit-box/hitbox/pull/206))

### Changed
- Relaxed `'static` bounds — `Args`, `FnExtractor`, and `FnUpstream` now support non-`'static` lifetimes ([#206](https://github.com/hit-box/hitbox/pull/206))
- Removed direct `hitbox-core` dependency in favor of `hitbox` re-exports ([#206](https://github.com/hit-box/hitbox/pull/206))

### Fixed
- Compile-fail snapshot tests run only on the MSRV, so newer compiler diagnostics don't break them ([#293](https://github.com/hit-box/hitbox/pull/293))

## [0.2.1] - 2026-02-17

### Added
- `#[cached]` functions can now be called with `.await` directly without cache configuration — acts as a transparent passthrough to the underlying function ([#252](https://github.com/hit-box/hitbox/pull/252))

## [0.2.0] - 2026-02-09
### Added
- Initial release
