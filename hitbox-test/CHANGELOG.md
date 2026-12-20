# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Changed
- FSM scenarios for requests that come while a slow cache stores the response, also a stale or expired one; the scenarios for a lagging broadcast channel are gone, as the channel no longer lags ([#370](https://github.com/hit-box/hitbox/pull/370))
- Backend tests compare expire times to the millisecond and check that a write replaces the old times and tags ([#364](https://github.com/hit-box/hitbox/pull/364))
- BDD scenario for invalidation by a tag from a jq string ([#363](https://github.com/hit-box/hitbox/pull/363))
- FSM scenarios for upstream errors and the `Revalidate` stale policy, with error predicates that match or fail on demand ([#352](https://github.com/hit-box/hitbox/pull/352))
- FSM scenarios and a metrics check for failed request and response predicates, with predicates that fail on demand ([#351](https://github.com/hit-box/hitbox/pull/351))
- FSM scenarios for rejected request and response tags, with tag extractors that reject on demand ([#348](https://github.com/hit-box/hitbox/pull/348))
- jq step and benches use `JqExpression`; direct jaq dependencies dropped ([#294](https://github.com/hit-box/hitbox/pull/294))
- Drop the unused `reqwest`, `assert-json-diff` and `serial_test` dependencies; `tempfile` and `testcontainers-modules` move to dev-dependencies ([#315](https://github.com/hit-box/hitbox/pull/315))
- `backend_format` benchmark: a postcard row, groups with a valid JSON body (1 KB to 1 MB, 6 headers) and with 20 headers, and each backend is dropped after its row ([#311](https://github.com/hit-box/hitbox/pull/311))

### Added
- Test and FSM scenario for concurrent requests that revalidate a stale entry ([#371](https://github.com/hit-box/hitbox/pull/371))
- Tests and FSM scenarios for the refill of layered backends used directly, behind trait objects and nested, with a step that puts the layered backend behind a trait object ([#367](https://github.com/hit-box/hitbox/pull/367))
- Tests and an FSM scenario for a new response after a hit on a lower layer of a layered backend ([#366](https://github.com/hit-box/hitbox/pull/366))
- Tests and FSM scenarios for cancelled requests with a concurrency limit, with a step that cancels a request ([#365](https://github.com/hit-box/hitbox/pull/365))
- Initial release
- BDD coverage for tag invalidation: request and response tags, the `Skip` policy, response `Header` tags, and invalidation during an in-flight upstream call ([#280](https://github.com/hit-box/hitbox/pull/280))
