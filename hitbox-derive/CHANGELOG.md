# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed
- `#[cacheable_response(skip)]` keeps a field out of the rkyv format too: it was stored, and returned on a cache hit. The rkyv layout of such a type changes: flush its entries that an older build wrote, because a hit on one can return the skipped value in another field ([#388](https://github.com/hit-box/hitbox/pull/388))

### Changed
- The generated impls match `PredicateResult::Match` and `NoMatch`, the new names in hitbox-core; no API change ([#353](https://github.com/hit-box/hitbox/pull/353))
- Generated `CacheableResponse::cache_policy` impls take the error predicates and give `ResponseCachePolicy::Error` for an upstream error ([#352](https://github.com/hit-box/hitbox/pull/352))
- Generated `cache_policy` impls follow the `Result` of `Predicate::check`: a request whose predicate fails is not cached, a response is not stored ([#351](https://github.com/hit-box/hitbox/pull/351))
- Generated `cache_policy` impls follow the `Result` of `TagExtractor::extract_tags`: a request whose tags are rejected is not cached, and a response whose tags are rejected is not stored ([#348](https://github.com/hit-box/hitbox/pull/348))
- The code that `#[derive(CacheableRequest)]` generates follows the new `Extractor::get` and `RequestCachePolicy` of hitbox-core ([#344](https://github.com/hit-box/hitbox/pull/344))
- Generated `CacheableRequest` / `CacheableResponse` impls follow the tag-aware `cache_policy` signatures; derive users need no changes ([#280](https://github.com/hit-box/hitbox/pull/280))

### Added
- `#[cached]` macro support for generic type parameters and reference (`&'a T`) parameters ([#206](https://github.com/hit-box/hitbox/pull/206))

### Changed
- `#[cached]` codegen uses `CacheAccess` trait instead of concrete `Cache<B, CM, O>` type ([#206](https://github.com/hit-box/hitbox/pull/206))
- `#[derive(CacheableRequest)]` generates GAT-based impl to support non-`'static` request types ([#206](https://github.com/hit-box/hitbox/pull/206))

## [0.2.1] - 2026-02-17

### Fixed
- Derive macros now emit `hitbox::` paths instead of `hitbox_core::` — users no longer need `hitbox-core` as a direct dependency ([#252](https://github.com/hit-box/hitbox/pull/252))

### Added
- `IntoFuture` passthrough for unconfigured `#[cached]` functions — `cached_fn(args).await` works without cache configuration, calling the underlying function directly ([#252](https://github.com/hit-box/hitbox/pull/252))

## [0.2.0] - 2026-02-09

### Added
- `#[cached]` proc macro for transparent async function memoization ([#203](https://github.com/hit-box/hitbox/pull/203))
- `#[derive(KeyExtract)]` derive macro for automatic cache key extraction from structs ([#203](https://github.com/hit-box/hitbox/pull/203))
- `#[derive(CacheableResponse)]` derive macro for cache-aware response types with skippable fields ([#203](https://github.com/hit-box/hitbox/pull/203))

## [0.1.1] - 2021-05-30

## [0.1.0] - 2021-05-29
### Added
- Initial release
