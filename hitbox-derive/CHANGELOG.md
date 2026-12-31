# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.2] - 2026-12-31

### Fixed
- `#[cacheable_response(skip)]` works with the rkyv format: the value of a skipped field was stored, and returned on a cache hit. Now its default value is stored, so use a default that is safe to store, and a hit always gives a new default value. Entries of 0.2.1 can still be read, but they keep the old value in the store until they expire or are deleted ([#389](https://github.com/hit-box/hitbox/pull/389))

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
