# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- `Absent` for header, query and jq predicates, the opposite of `Exist`; `query::Operation::absent` ([#375](https://github.com/hit-box/hitbox/pull/375))
- `PathConfig::regex` and `PathConfig::try_regex`: the path extractor takes a regular expression, and each named capture group becomes a key part; this replaces a 0.2 pattern with a segment regex such as `{id:\d+}`. A regex without a named group is `PathRegexError` ([#343](https://github.com/hit-box/hitbox/pull/343))
- `jq_body` benchmark comparing jq predicates and extractors with 0.2 ([#294](https://github.com/hit-box/hitbox/pull/294))
- `hitbox_http::path` with `PathPattern` and `PathPatternError`: a malformed path pattern is an error that names the pattern and the reason; `path::Operation::try_pattern` and `PathConfig::try_pattern` build the predicate and the extractor without panicking, and both take a `PathPattern` ([#327](https://github.com/hit-box/hitbox/pull/327))
- `path::Operation::Regex` and `path::Operation::regex` match the request path against a regular expression ([#327](https://github.com/hit-box/hitbox/pull/327))

### Changed
- **Breaking:** the header extractor's `NameSelector::Starts` holds an `http::HeaderName`, so the case of the prefix does not matter; a prefix with a capital letter matched no header ([#387](https://github.com/hit-box/hitbox/pull/387))
- **Breaking:** extractors run in the order they are added; the last one ran first. A body extractor added last reads the body only of a request that the others accept; cache keys do not change ([#369](https://github.com/hit-box/hitbox/pull/369))
- Predicate docs say "match" instead of "cacheable" ([#358](https://github.com/hit-box/hitbox/pull/358))
- **Breaking:** predicates and their `check` methods return `PredicateResult::Match` and `NoMatch` (were `Cacheable` and `NonCacheable`) ([#353](https://github.com/hit-box/hitbox/pull/353))
- **Breaking:** a 5xx response is an upstream error (`CacheableResponse::is_error`): it is served and never stored, whatever the response predicates say, and a refresh that gets one keeps the cached entry ([#352](https://github.com/hit-box/hitbox/pull/352))
- `BufferedBody::collect` keeps the bytes read before a stream error: the returned body gives them, then the error, where they were dropped. A predicate or extractor that reads the body, such as a jq error predicate, no longer cuts them off the request that goes upstream or the response that goes to the client. Error predicates run before response predicates, so start a body-reading error chain with its own size limit ([#352](https://github.com/hit-box/hitbox/pull/352))
- **Breaking:** body predicates fail (`PredicateFailed`) on a body that fails to read, a body that is not JSON for jq, or a jq run-time error, where they said no and `.not()` made the request cacheable; an empty body under jq is a no ([#351](https://github.com/hit-box/hitbox/pull/351))
- **Breaking:** jq `Eq` and `In` compare numbers by exact decimal value: `1` equals `1.0` and `1e2` equals `100`, `1e-400` does not equal `0`. A body number is read exactly in every build of `serde_json`; an expected number is as exact as its `Value`, so configuration gives 64-bit integers exactly and other numbers as an `f64` (15 significant digits). They fail on text that is not UTF-8 and on a computed NaN or infinity, where a lossy copy could equal another value; `Exist` still answers. A jq failure names the expression, not the body values it failed on, because failures are logged ([#351](https://github.com/hit-box/hitbox/pull/351))
- **Breaking:** a jq body extractor whose filter fails at run time rejects the key; it kept the outputs before the error, so requests that differ could share a key, and a filter that kept failing never returned ([#351](https://github.com/hit-box/hitbox/pull/351))
- **Breaking:** `body::Operation::check`, `PlainOperation::check` and `JqOperation::check` return the `Result` of `Predicate::check` ([#351](https://github.com/hit-box/hitbox/pull/351))
- The body predicate reads the body only after the inner predicates accept the subject; a declined request goes on with its body unread ([#351](https://github.com/hit-box/hitbox/pull/351))
- **Breaking:** request predicates run before the key extractors in `CacheableHttpRequest::cache_policy`, as in the multi-config state machine and hitbox-fn; a request that a predicate turns away is not keyed, so an extractor that would reject it is not reported ([#350](https://github.com/hit-box/hitbox/pull/350))
- **Breaking:** the path extractor rejects a path that does not match its pattern or regex, and the request bypasses the cache; such paths added no key parts and shared one key. To key every path, root included, use `{*path}`: `/{*path}` does not match `/` ([#350](https://github.com/hit-box/hitbox/pull/350))
- **Breaking:** extractors key values as bytes: a query value that is not UTF-8 is keyed (a name still rejects), header values and jq strings keep their bytes, and the query, header and body regexes are `regex::bytes::Regex` ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** `Transform::apply` takes and returns `KeyValue`; a value that is not UTF-8 is changed by bytes ([#349](https://github.com/hit-box/hitbox/pull/349))
- Each extractor adds its parts as one group of the key; a response header tag that is not UTF-8 rejects the tags ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** jq keys and `hash` render a number as its exact decimal value, the same in every build of `serde_json`: `1`, `1.0` and `1e0` give one key, numbers `serde_json` would round (`1e400`, `2^64+1`, `1e-400`) keep their own; a computed NaN or infinity rejects the key ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** jq key values and `hash` input are typed JSON: a string is quoted (`"US"`, not `US`), so values of different JSON types never share a key (`1` and `"1"`, `true` and `"true"`, `null` and `"null"` under `hash`) ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** `ResponseHeaderTagExtractor` returns the `Result` of `TagExtractor::extract_tags`; a request whose tags are rejected is not cached, and a response whose tags are rejected is not stored ([#348](https://github.com/hit-box/hitbox/pull/348))
- **Breaking:** `JqExpression::compile`, `body::Operation::jq` and `BodyConfig::jq` return `JqExpressionError` instead of a `String`; it names the expression and tells a syntax error from an unsupported module `include`, as `PathPatternError` names a path pattern ([#346](https://github.com/hit-box/hitbox/pull/346))
- **Breaking:** `Transform::apply` replaces the free functions `apply_hash`, `apply_single_transform` and `apply_transform_chain` of `extractors::transform` ([#346](https://github.com/hit-box/hitbox/pull/346))
- **Breaking:** the query string is read as a flat list of byte pairs in place of `serde_qs`: `query::QueryParams` (`parse`, `iter`, `get_all`) replaces `query::parse` and `query::Value`; a name that repeats keeps each value, with or without `[]` (`a=1&a=2`); a nested name is kept whole (`page[number]=2` is the parameter `page[number]`, where it failed to parse); `item[0]=a&item[1]=b` is two parameters and no longer a list, so a selector or a predicate on `item` no longer sees it (select the indexed form with `NameSelector::starts("item[")`); the 5-level depth limit is gone; query predicates compare bytes and match a query with nested or repeated names ([#345](https://github.com/hit-box/hitbox/pull/345))
- **Breaking:** the header extractor's `ValueExtractor::Regex` holds a `regex::bytes::Regex` and matches the bytes of the value, as the header predicate does (a pattern that the predicate matched used to capture nothing from a value outside ASCII); `HeaderConfig::select` returns `Result` ([#345](https://github.com/hit-box/hitbox/pull/345))
- **Breaking:** header `Operation::Regex` holds a `regex::bytes::Regex`, and `Contains` and `Regex` compare the bytes of the value ([#345](https://github.com/hit-box/hitbox/pull/345))
- **Breaking:** the extractors return `Result` from `Extractor::get`, as the trait of hitbox-core now does; the body extractor needs `ReqBody::Error: Debug` ([#344](https://github.com/hit-box/hitbox/pull/344))
- **Breaking:** the operation enums of the predicates (`Operation` of `method`, `path`, `query`, `header`, `status`, `version` and `body`, `PlainOperation`, `JqOperation`) are `#[non_exhaustive]`, so a later release can add an operation; a `match` on one needs a wildcard arm ([#342](https://github.com/hit-box/hitbox/pull/342))
- **Breaking:** path patterns are matched by `matchit`, the router that axum uses, not by `actix-router`: `path::Operation::Pattern` holds a `PathPattern` instead of `actix_router::ResourceDef`, and the dependency is dropped together with the second copy of `http` it pulled in; a pattern may have more than 16 segments, and at most 25 parameters ([#327](https://github.com/hit-box/hitbox/pull/327))
- **Breaking:** path patterns follow the `matchit` syntax: the rest of the path is `{*name}` instead of `{name}*` and is never empty (`/files/{*path}` does not match `/files/`), one path segment holds one `{name}`, a name is used once, and `{name:regex}` is replaced by the `Regex` operation of the path predicate; a pattern in one of the two earlier forms, or with a trailing `*` such as `/api/*`, is rejected with a message that names the new form ([#327](https://github.com/hit-box/hitbox/pull/327))
- jq predicates and extractors share one parse of the body per request or response ([#294](https://github.com/hit-box/hitbox/pull/294))
- **Breaking:** jq runs on jaq 3; some jq-derived keys change (indexing `null`, number literal text, big integers, `NaN` bodies) ([#294](https://github.com/hit-box/hitbox/pull/294))
- **Breaking:** `JqExtraction` is replaced by `JqExpression` (`hitbox_http::jq`); `CacheableSubject` gains `extensions_mut`; `Operation::check` takes `&mut Extensions` ([#294](https://github.com/hit-box/hitbox/pull/294))
- Drop the unused `axum`, `prost`, `prost-reflect`, `protox` and `serde_bytes` dependencies ([#315](https://github.com/hit-box/hitbox/pull/315))
- **Breaking:** binary formats store a response as two byte strings, a postcard-encoded head (status, version, headers, trailers) and the body, so headers no longer pass through the outer format: a Moka read with 20 headers takes 1.3 µs instead of 2.2 µs, one with 6 headers 0.82 µs instead of 1.0 µs, and a 1 MB write 38 µs instead of 64 µs; JSON and RON keep their shape ([#317](https://github.com/hit-box/hitbox/pull/317))

### Fixed
- README: `rkyv_format` is the feature to turn on with the HTTP adapters, and reads are not zero-copy ([#374](https://github.com/hit-box/hitbox/pull/374))
- A tag from a jq string has no JSON quotes: `user_id=42`, not `user_id="42"`, so it equals the tag of the path extractor; keys do not change ([#363](https://github.com/hit-box/hitbox/pull/363))
- A query or header value that the regex of a value extractor does not match rejects the key; the query extractor dropped such a value (`?v=v1` and `?v=v1&v=beta` shared a key) and the header extractor gave it a part without a value (every such value shared a key); a response whose header tag regex does not match is not stored ([#345](https://github.com/hit-box/hitbox/pull/345))
- The header extractor and the response header tag extractor key every value of a repeated header with `NameSelector::Exact`; they keyed only the first, so `X-Format: json` and `X-Format: json` + `X-Format: xml` got one cache key ([#347](https://github.com/hit-box/hitbox/pull/347))
- An object key that is not a string, which jaq reads (`{1:2}`, `{{}:1}`), stays as it is in a jq key and in `hash`. It was a string with its JSON, which doubled in size with each level of nesting, so a body of 124 bytes took 1.5 GB, and `{1:2}` and `{"1":2}` shared a cache key. As the name of a key part it rejects the key ([#383](https://github.com/hit-box/hitbox/pull/383))
- Query parameters no longer share a cache key by mistake: `q=%FF` and `q=%FE` were both read as U+FFFD, and the query extractor now rejects the key when a parameter it selects is not UTF-8 after percent-decoding; a query with a bare `[]` (`?q=a&[]`) was read as empty and got the key of the same path without a query ([#345](https://github.com/hit-box/hitbox/pull/345))
- Query predicates and header `Contains` and `Regex` no longer answer "no match" for bytes that are not text: a query predicate missed its parameter when another one was not UTF-8, and the header operations missed any value with a byte outside visible ASCII, so under `Not` such a request was cached ([#345](https://github.com/hit-box/hitbox/pull/345))
- A request whose body fails to read during key extraction is not cached: the body extractor rejects the key, and the rejection names the read error; it emitted a `body` key part without a value, so all such requests got one cache key ([#344](https://github.com/hit-box/hitbox/pull/344))
- A request whose query string failed to parse (a repeated or a nested name) no longer gets the key of the same path without a query: the query extractor rejected the key, and the flat parser now reads such a query ([#344](https://github.com/hit-box/hitbox/pull/344), [#345](https://github.com/hit-box/hitbox/pull/345))
- `Transform::Truncate` counts characters and no longer panics when the length falls inside a multi-byte character, such as a percent-decoded non-ASCII query value ([#328](https://github.com/hit-box/hitbox/pull/328))
- jq integer overflow near `i64::MAX`/`i64::MIN` ([#294](https://github.com/hit-box/hitbox/pull/294))
- JSON and RON formats keep header and trailer values with non-ASCII bytes (such as a raw UTF-8 filename in `Content-Disposition`); `http_serde` dropped them, so cache hits returned responses without those headers ([#313](https://github.com/hit-box/hitbox/pull/313))
- Body `hash` extraction (and the hash fallback of a jq extractor) hashes the bytes of the body; it hashed a lossy UTF-8 text, so bodies that are not UTF-8 and differ only in invalid bytes got one cache key. Hashes of UTF-8 bodies do not change ([#341](https://github.com/hit-box/hitbox/pull/341))
- The header extractor and the response header tag extractor keep a value with bytes outside ASCII, one character (`U+0080`-`U+00FF`) per byte; they treated such a value as absent, so all such values got one cache key ([#341](https://github.com/hit-box/hitbox/pull/341))
- The body `Limit` operation rejects a body before a read only when the lower bound of its size hint is over the limit; it rejected a body under the limit when the upper bound was over it, such as a body of unknown length in `http_body_util::Limited` ([#335](https://github.com/hit-box/hitbox/pull/335))

### Added
- `ResponseHeaderTagExtractor` (`hitbox_http::tags`) tags cached entries by a response header such as `ETag`, with the same name selection, regex value extraction, and transforms as the request `Header` extractor ([#280](https://github.com/hit-box/hitbox/pull/280))
- `HeaderConfig::new()` and `HeaderConfig::select()`; the request `Header` extractor and the response tag extractor share one header-reading path ([#280](https://github.com/hit-box/hitbox/pull/280))

### Changed
- `CacheableHttpRequest` and `CacheableHttpResponse` implement the tag-aware `cache_policy` signatures ([#280](https://github.com/hit-box/hitbox/pull/280))

### Added
- Preserve HTTP/2 trailers through body buffering and cache serialization roundtrip ([#261](https://github.com/hit-box/hitbox/pull/261))

### Changed
- **Breaking:** Unified Config-based extractor/predicate API with `Into` shorthands, `Transform::Truncate`, `Transforms::builder()` with typestate, and full 64-char SHA256 for `Hash` ([#202](https://github.com/hit-box/hitbox/pull/202))
- Adapted `CacheableRequest` impl to GAT-based `CachePolicyFuture` ([#206](https://github.com/hit-box/hitbox/pull/206))
- **Breaking:** `BufferedBody::Complete` and `collect()` API changed to carry optional trailers ([#261](https://github.com/hit-box/hitbox/pull/261))

### Fixed
- Clippy `result_large_err` on `BufferedBody::collect()` and query extractor tests rejected by `http` 1.5 ([#293](https://github.com/hit-box/hitbox/pull/293))
- Redundant intra-doc link targets in the `tags` module docs rejected by rustdoc 1.101 ([#380](https://github.com/hit-box/hitbox/pull/380))

## [0.2.1] - 2026-02-09

### Fixed
- Fall back to body hash on JSON parse failure in jq extractor to avoid cache key collisions ([#211](https://github.com/hit-box/hitbox/issues/211))
- Return errors instead of silent defaults in rkyv deserialization for HTTP version, status code, and headers ([#213](https://github.com/hit-box/hitbox/issues/213))

## [0.2.0] - 2026-01-27
### Added
- Initial release
