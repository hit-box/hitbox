# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Changed
- **Breaking:** `exist: false` (headers, jq) and `exists: false` (query) match when the value is absent; they matched when it was present. Give an affected endpoint a new `version`, so that entries stored under the old meaning are not served. For headers and query parameters, a value that is not a boolean is an error, and an empty one still means `true`. `HeaderValueOperation::Exist` has a `bool` ([#375](https://github.com/hit-box/hitbox/pull/375))
- `extractors` run in the order they are written, as the other lists do: a `Body` extractor listed last reads the body only of a request that the others accept ([#369](https://github.com/hit-box/hitbox/pull/369))
- **Breaking:** YAML lists run in the order they are written; most ran the last item first. Cache keys follow the order of `extractors` ([#357](https://github.com/hit-box/hitbox/pull/357))
- A 5xx response is never stored, whatever the response predicates say; `Endpoint` gains `error_predicates` (`Never`, no YAML field yet) and `EndpointBuilder::error_predicate()` ([#352](https://github.com/hit-box/hitbox/pull/352))
- A `Path` extractor whose pattern or regex does not match the request path bypasses the cache instead of giving every such path one key; request predicates run before the extractors ([#350](https://github.com/hit-box/hitbox/pull/350))
- Query and body regexes match bytes ([#349](https://github.com/hit-box/hitbox/pull/349))
- A header extractor `regex` matches the bytes of the value, and a query or header value that its `regex` does not match bypasses the cache instead of sharing a key ([#345](https://github.com/hit-box/hitbox/pull/345))
- A request whose configured request tags cannot be extracted (for example a `Body` tag on a body that fails to read) is not cached, and a response whose response tags cannot be extracted is not stored; they were tagged with nothing ([#348](https://github.com/hit-box/hitbox/pull/348))
- **Breaking:** a jq expression that does not parse or compile is `ConfigError::InvalidJq`, which wraps the `JqExpressionError` of hitbox-http and names the expression; `ConfigError::InvalidPredicate` is removed ([#346](https://github.com/hit-box/hitbox/pull/346))
- Header `regex` and `contains` predicates match the bytes of the value, so a value with bytes outside visible ASCII can match; it never matched before ([#345](https://github.com/hit-box/hitbox/pull/345))
- **Breaking:** the `Path` extractor is an enum (`Pattern`, `Regex`) instead of a tuple struct; `Path::new` still makes a pattern ([#343](https://github.com/hit-box/hitbox/pull/343))
- **Breaking:** `extractors::path::Path::into_extractors` returns `Result`, as the other extractors do ([#327](https://github.com/hit-box/hitbox/pull/327))
- **Breaking:** path patterns follow the `matchit` syntax of hitbox-http: the rest of the path is `{*name}` instead of `{name}*` and is never empty (`Path: /files/{*path}` does not match `/files/`), and `{name:regex}` is replaced by `Path: {regex: ...}` ([#327](https://github.com/hit-box/hitbox/pull/327))
- **Breaking:** a `Path` predicate mapping holds one operation: a second key, such as `regex` next to `in`, is an error; it was ignored ([#327](https://github.com/hit-box/hitbox/pull/327))
- Body `jq` extractors use `JqExpression` on jaq 3 ([#294](https://github.com/hit-box/hitbox/pull/294))
- **Breaking:** YAML is parsed with serde-saphyr 2.1, so `ConfigError::Yaml` wraps its `Error`, and null for a list or mapping, wrong-case `null`/`true`/`false` spellings and non-finite untyped floats are now errors; it no longer pulls a `smallvec` pre-release that needs Rust 1.100 ([#316](https://github.com/hit-box/hitbox/pull/316))
- **Breaking:** `Method` and `Version` extractors are unit structs, so `- Method:` keeps parsing under serde-saphyr 2.1 ([#316](https://github.com/hit-box/hitbox/pull/316))
- Drop the unused `bytesize` dependency ([#315](https://github.com/hit-box/hitbox/pull/315))
- **Breaking:** `ConfigError` is `#[non_exhaustive]`: a `match` on it needs a wildcard arm, and a later release can add an error variant without a breaking change ([#337](https://github.com/hit-box/hitbox/pull/337))
- **Breaking:** `ConfigError` does not implement `From<http::method::InvalidMethod>`: the conversion made an `InvalidMethod` error with an empty method name, and no code used it ([#337](https://github.com/hit-box/hitbox/pull/337))

### Added
- The endpoint name is the scope of its cache keys (an endpoint without a name keys by its position, which moves with a reorder), and `version` (YAML, `EndpointBuilder::version()`) bumps them ([#349](https://github.com/hit-box/hitbox/pull/349))
- `Path: {regex: '...'}` extractor form (also as a request tag): each named capture group of the regex becomes a key part; `ConfigError::InvalidPathRegex` reports a regex without a named group ([#343](https://github.com/hit-box/hitbox/pull/343))
- `Path: {regex: ...}` request predicate matches the path against a regular expression ([#327](https://github.com/hit-box/hitbox/pull/327))
- `Postcard` value format ([#311](https://github.com/hit-box/hitbox/pull/311))
- `MessagePack` value format ([#322](https://github.com/hit-box/hitbox/pull/322))
- `tags:` endpoint section with `request` and `response` lists: request tags accept `Static` and every extractor variant (`Path`, `Method`, `Query`, `Header`, `Body`, `Version`), response tags accept `Static` and `Header` ([#280](https://github.com/hit-box/hitbox/pull/280))
- `Static` tag form: a string or a list emits literal tags, a mapping emits `key=value` tags ([#280](https://github.com/hit-box/hitbox/pull/280))
- `tag_invalidation: Check | Skip` under `policy: Enabled` ([#280](https://github.com/hit-box/hitbox/pull/280))
- `HeaderOperation::into_header_config()` ([#280](https://github.com/hit-box/hitbox/pull/280))

### Added
- Initial release
- `Endpoint` now implements `CacheConfigs` for use with `SelectiveCacheFuture` ([#253](https://github.com/hit-box/hitbox/pull/253))
- `ConfigEndpoints` wrapper type for parsing a list of endpoints from YAML, and optional `name` field on `ConfigEndpoint` / `Endpoint` / `EndpointBuilder` for identifying endpoints in multi-endpoint configurations ([#276](https://github.com/hit-box/hitbox/pull/276))
- `ConfigError::EndpointAt { index, name, source }` variant carrying positional context when `ConfigEndpoints::into_endpoints` fails on a specific entry ([#276](https://github.com/hit-box/hitbox/pull/276))

### Changed
- `Endpoint` now stores `policy` as `Arc<PolicyConfig>` ([#253](https://github.com/hit-box/hitbox/pull/253))
- Adapted to hitbox-http 0.3 Config-based extractor/predicate API, added `Transform::Truncate` ([#202](https://github.com/hit-box/hitbox/pull/202))

### Deprecated
- `ValueSerialization::Bincode` (`format: Bincode`): 0.4 removes bincode support. Use `MessagePack` or `Postcard` ([#323](https://github.com/hit-box/hitbox/pull/323))

### Fixed
- `EndpointBuilder::error_predicate()` example no longer counts a body that is not JSON, a JSON array or an empty `errors` list as an error ([#358](https://github.com/hit-box/hitbox/pull/358))
- `Path: {in: [...]}` in a predicate list, and `Or` and `Not` inside `And`, no longer drop the predicates listed next to them, which made the endpoint cache requests and responses that those predicates exclude ([#340](https://github.com/hit-box/hitbox/pull/340))
- A malformed path pattern in a `Path` predicate, a `Path: {in: [...]}` list, a `Path` extractor or a `Path` tag is `ConfigError::InvalidPathPattern` with the pattern and the reason; `into_endpoint()` panicked on it. A trailing `*` (`Path: /api/*`), which matched no request, is rejected the same way ([#327](https://github.com/hit-box/hitbox/pull/327))
- README doctest missing type annotations for `Endpoint::builder()` ([#253](https://github.com/hit-box/hitbox/pull/253))
- `rkyv_format` also enables `hitbox-http/rkyv_format`: with this crate's feature alone the cached HTTP response type lacked rkyv support, so `hitbox-tower` did not compile; the unused direct `rkyv` dependency is dropped ([#329](https://github.com/hit-box/hitbox/pull/329))
