# Changelog
All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]
### Added
- `BackendError::KeyTooLong` with the length of the encoded key, for a store that limits it ([#373](https://github.com/hit-box/hitbox/pull/373))
- `Backend::invalidate()` and `Backend::invalidated()` with default implementations that store tag invalidation timestamps as regular entries under `Backend::tag_key_prefix()` (`__hitbox_tag` by default), so every backend supports tag invalidation ([#280](https://github.com/hit-box/hitbox/pull/280))
- `CompositionBackend` records invalidations in both layers and merges lookups so the latest timestamp per tag wins ([#280](https://github.com/hit-box/hitbox/pull/280))
- `serialize_tags` / `deserialize_tags` helpers for backends that store tags alongside entries ([#280](https://github.com/hit-box/hitbox/pull/280))
- With the `metrics` feature, `hitbox_backend_serialize_errors_total` and `hitbox_backend_deserialize_errors_total` count values the backend's format couldn't encode or decode ([#310](https://github.com/hit-box/hitbox/pull/310))
- `PostcardFormat`, which calls postcard directly through `FormatSerializer::Postcard` and `FormatDeserializer::Postcard` rather than erased-serde, and rejects input with bytes left after the value ([#311](https://github.com/hit-box/hitbox/pull/311))
- `WIRE_VERSION`: the version of everything hitbox stores, written at the start of every key, with golden-bytes tests for each stored layout ([#318](https://github.com/hit-box/hitbox/pull/318))
- `MessagePackFormat`: self-describing MessagePack with named fields through rmp-serde, so `flatten`, `untagged`, tagged enums, `skip_serializing_if` and `serde_json::Value` work, called directly through `FormatSerializer::MessagePack` and `FormatDeserializer::MessagePack`; rejects input with bytes left after the value ([#322](https://github.com/hit-box/hitbox/pull/322))

### Changed
- **Breaking:** `BackendError` is `#[non_exhaustive]` ([#373](https://github.com/hit-box/hitbox/pull/373))
- A refill of a `CompositionBackend` runs under its write policy also when the backend is used directly, as behind a trait object ([#367](https://github.com/hit-box/hitbox/pull/367))
- **Breaking:** the default `CacheBackend::set` writes also with a `ReadMode::Refill` context, and the default `get` leaves the refill to its caller: a `CompositionBackend` gives each level its own context, so a refill reaches only the layers it is for; a custom layered backend must not pass a refill context to a plain layer ([#367](https://github.com/hit-box/hitbox/pull/367))
- **Breaking:** `Bitcode` keys store the prefix, the versions and the kind only when they are set, and need no group lengths for one part per extractor: GET + id takes 26 bytes, not 34 ([#362](https://github.com/hit-box/hitbox/pull/362))
- **Breaking:** `UrlEncoded` keys hold their metadata in one short header, such as `_h=1:data:pos.0:0::0:1.1&method=GET&id=42`, write a space as `+` and keep `/`, `:`, `,` and `@` ([#361](https://github.com/hit-box/hitbox/pull/361))
- The `Bitcode` key format uses the derive macros of bitcode in place of its private API; key bytes do not change ([#360](https://github.com/hit-box/hitbox/pull/360))
- The test response types follow the new `CacheableResponse::cache_policy` of hitbox-core; no API change ([#352](https://github.com/hit-box/hitbox/pull/352))
- **Breaking:** both key formats store group lengths, byte values, the key kind and the config scope; `UrlEncoded` writes a part without a value as `name` and keeps a part with an empty name; both reject group lengths that do not add up, and `serde_urlencoded` is replaced by `percent-encoding` ([#349](https://github.com/hit-box/hitbox/pull/349))
- **Breaking:** `FormatSerializer`, `FormatDeserializer` and `FormatTypeId` gain a `Postcard` variant ([#311](https://github.com/hit-box/hitbox/pull/311))
- **Breaking:** `FormatSerializer`, `FormatDeserializer` and `FormatTypeId` gain a `MessagePack` variant ([#322](https://github.com/hit-box/hitbox/pull/322))
- `BincodeFormat` inlines its buffer writes, so a moka write of a 1 KB response is about 18% faster ([#311](https://github.com/hit-box/hitbox/pull/311))
- **Breaking:** `Compressor::compress` and `Compressor::decompress` take and return `Raw` (`Bytes`) instead of `&[u8]` → `Vec<u8>`, so `PassthroughCompressor` returns the value without copying it ([#300](https://github.com/hit-box/hitbox/pull/300))
- `CompositionBackend` behind `dyn Backend` or nested in another composition stores a payload shared by both layers once in its envelope, halving the copies per write when L1 and L2 use the same format without compression ([#303](https://github.com/hit-box/hitbox/pull/303))
- With the `metrics` feature, backend metrics reuse a `backend` label interned once per backend name (the first 1024 names, kept for the process lifetime) instead of allocating a `String` and a `Vec` on every call, so recording no longer allocates and a moka `get` is about 11% faster with a Prometheus recorder ([#309](https://github.com/hit-box/hitbox/pull/309))
- Drop the unused `serde-saphyr` dependency and the unused `http`, `http-serde`, `flexbuffers` and `serial_test` dev-dependencies ([#315](https://github.com/hit-box/hitbox/pull/315))
- **Breaking:** `CacheKeyFormat` starts every key with `WIRE_VERSION` (one byte for Bitcode, the first header field for UrlEncoded), so releases with another storage layout never read each other's entries, and `deserialize` rejects keys of another version. 0.2 keys carry no version and in rare cases equal a 0.3 key: flush the store when upgrading from 0.2 ([#318](https://github.com/hit-box/hitbox/pull/318))
- `BincodeFormat` rejects input with bytes left after the decoded value, like `PostcardFormat` ([#318](https://github.com/hit-box/hitbox/pull/318))
- **Breaking:** `Backend::value_format` defaults to `MessagePackFormat` instead of `BincodeFormat`, so third-party backends that don't override it write MessagePack. MessagePack writes struct fields by name; `PostcardFormat` stores structs smaller but fails at runtime on `#[serde(untagged)]`, `#[serde(flatten)]`, `#[serde(skip_serializing_if)]` and `serde_json::Value` ([#319](https://github.com/hit-box/hitbox/pull/319))
- **Breaking:** `serialize_tags` and `deserialize_tags` write and read postcard instead of bincode, and `deserialize_tags` rejects bytes left after the tags ([#319](https://github.com/hit-box/hitbox/pull/319))

### Deprecated
- `BincodeFormat` and the `Bincode` variants of `FormatSerializer`, `FormatDeserializer` and `FormatTypeId`: bincode 2 is unmaintained (RUSTSEC-2025-0141), so 0.4 removes them. Use `MessagePackFormat` or `PostcardFormat` ([#323](https://github.com/hit-box/hitbox/pull/323))

### Fixed
- Docs: `Backend::remove` and `CacheBackend::delete` do not stop a write in progress, which can store an older value after the removal; with tag checks on, the cache refuses such a value when one of its tags was invalidated after it was created ([#372](https://github.com/hit-box/hitbox/pull/372))
- A `CompositionBackend` of two compositions no longer stores the first one's bytes in the second when their formats or compressors differ; a value written through `(a + b) + (c + d)` could be read back wrong from `c` or `d` ([#368](https://github.com/hit-box/hitbox/pull/368))
- `RefillPolicy::Always` now refills behind a trait object, as `hitbox-configuration` builds layered backends, and each nested level follows its own policy, also when the layered backend is the first layer, as a chain of `compose` calls builds it; nested layers used directly no longer write the layer that provided the entry again ([#367](https://github.com/hit-box/hitbox/pull/367))
- `ParallelReadPolicy` compares expire times, so an expired value is not preferred as one without expiry ([#364](https://github.com/hit-box/hitbox/pull/364))
- Bincode, JSON and RON formats and the gzip and zstd compressors return buffers without spare capacity, so in-process backends such as moka no longer hold up to 2× the memory their byte limit counts ([#302](https://github.com/hit-box/hitbox/pull/302))
- `CompositionBackend` behind a trait object, as hitbox-configuration builds it, or nested in another composition stores the creation time, expiry, stale time and tags of an entry in every layer; they were lost, so an expired, stale or invalidated entry was still served ([#356](https://github.com/hit-box/hitbox/pull/356))
- `CacheKeyFormat::UrlEncoded` reads `_prefix` and `_version` by position, so key parts with those names round-trip instead of replacing the key's metadata ([#318](https://github.com/hit-box/hitbox/pull/318))

## [0.2.2] - 2026-10-30

### Security
- Require `zstd` 0.14, which fixes RUSTSEC-2026-0391, RUSTSEC-2026-0398 and RUSTSEC-2026-0403 in the `zstd` feature ([#307](https://github.com/hit-box/hitbox/pull/307))

## [0.2.1] - 2026-02-05

### Changed
- Race policies use `Offload::register` instead of deprecated `spawn` ([#204](https://github.com/hit-box/hitbox/pull/204))

## [0.2.0] - 2026-01-27
### Changed
- Complete rewrite with protocol-agnostic core
- Migrated from actix to tokio/tower ecosystem

## [0.1.0] - 2021-05-29
### Added
- Initial release

