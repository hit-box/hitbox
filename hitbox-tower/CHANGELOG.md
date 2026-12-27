# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Added
- Re-export `CacheConfigs` and `SelectiveConfig` ([#253](https://github.com/hit-box/hitbox/pull/253))

### Changed
- `CacheService` now requires `C: CacheConfigs` instead of `C: CacheConfig`, routing all requests through `SelectiveCacheFuture` ([#253](https://github.com/hit-box/hitbox/pull/253))
- `hitbox-moka` is a dev-dependency only, so `hitbox-tower` no longer pulls Moka into every build ([#315](https://github.com/hit-box/hitbox/pull/315))

### Changed
- Adapted to `Upstream::call(self)` API change ([#206](https://github.com/hit-box/hitbox/pull/206))
- Updated doc examples to hitbox-http 0.3 Config-based API ([#202](https://github.com/hit-box/hitbox/pull/202))

### Fixed
- README example: the handler takes a `BufferedBody`, as the service could not be called before, and it compiles when the crate is tested alone ([#372](https://github.com/hit-box/hitbox/pull/372))
- Redundant intra-doc link targets in the `service` and `upstream` module docs rejected by rustdoc ([#293](https://github.com/hit-box/hitbox/pull/293))
- Intra-doc links in the `service` and `future` module docs rejected by rustdoc 1.101 ([#380](https://github.com/hit-box/hitbox/pull/380))
- `CacheService` calls the upstream instance that `poll_ready` made ready, not a clone of it. A miss over `ConcurrencyLimit` or `Buffer` panicked, and over `LoadShed` it failed with "service overloaded" ([#385](https://github.com/hit-box/hitbox/pull/385))

## [0.2.0] - 2026-01-27
### Added
- Initial release
