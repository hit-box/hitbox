# Hitbox

[![Build status](https://github.com/hit-box/hitbox/actions/workflows/CI.yml/badge.svg)](https://github.com/hit-box/hitbox/actions?query=workflow)
[![Coverage Status](https://codecov.io/gh/hit-box/hitbox/branch/main/graph/badge.svg?token=tgAm8OBLkY)](https://codecov.io/gh/hit-box/hitbox)
[![MIT licensed](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Blog](https://img.shields.io/badge/blog-hitbox.rs-orange)](https://blog.hitbox.rs/)

> `main` holds unreleased changes and may differ from the published crates. See [docs.rs](https://docs.rs/hitbox) for the released version; 0.2.x fixes land on the [`release-0.2.x`](https://github.com/hit-box/hitbox/tree/release-0.2.x) branch.

Highly customizable async caching framework for Rust designed for high-performance applications.

Protocol-agnostic async core + first-class HTTP support via hitbox-http. Pluggable backends from in-memory to distributed solutions such as Redis. Built on tower, works with any tokio-based service.

There are several common approaches to caching. The first is a low-level approach where you work directly with a cache instance, calling `get`, `set`, and `delete` methods and deciding exactly when and where to use them in your code. The second is a middleware approach where a caching layer wraps your handlers or services transparently, keeping your business logic clean and business-focused. The third is function-level memoization — like Python decorators — where you simply annotate a function and work with it as if no caching exists. Hitbox supports the second and third approaches, keeping caching logic out of your business code in both cases.

While Hitbox is designed for large, high-load projects, it works equally well for small and simple ones. The configuration complexity scales with your project: simple projects need only simple settings.

- [Motivation](#motivation)
- [Quick Start](#quick-start)
- [Features](#features)
- [Project Structure](#project-structure)
- [Benchmarks](#benchmarks)
- [License](#license)

## Motivation

Every real-world system brings a combination of shared challenges and unique constraints. We tried using existing caching frameworks for our services, but each time they failed to fully match our requirements. As a result, we repeatedly ended up building custom caching mechanisms from scratch instead of relying on ready-made solutions.

Hitbox was created to break this cycle.

We think of Hitbox not as a library, but as a platform for caching, designed from day one to be easily extensible without enforcing a single backend, protocol, or caching strategy. New storage backends, new protocols such as GraphQL or even the PostgreSQL protocol, as well as new serialization or compression strategies, are expected use cases - not special exceptions. You simply implement the required traits and go for it. Hitbox is built to be hacked, extended, bent, and reshaped.

A key principle of Hitbox is that every new integration automatically inherits the full set of advanced optimizations we built through real-world experience: dogpile-effect prevention, composable multi-layer caching (L1/L2/L3), offload caching, and more. Instead of re-implementing these mechanisms for every project, they come for free with the platform.

At the same time, Hitbox is not just an abstract foundation. It already provides a production-ready HTTP caching implementation based on [tower::Service](https://docs.rs/tower/latest/tower/trait.Service.html), covering the most common use case out of the box while also serving as a reference implementation for building additional integrations.

---

## Quick Start

### HTTP Middleware (Axum / Tower)

#### Cargo.toml

```toml
[package]
name = "hitbox-example"
version = "0.1.0"
edition = "2024"

[dependencies]
axum = "0.8"
tokio = { version = "1", features = ["full"] }
hitbox = "0.2"
hitbox-http = "0.2"
hitbox-moka = "0.2"
hitbox-tower = "0.2"
http = "1"
```

#### Basic Usage

```rust
use std::time::Duration;

use axum::{Router, extract::Path, routing::get};
use hitbox::policy::PolicyConfig;
use hitbox::Config;
use hitbox_http::extractors::{MethodConfig, MethodExtractor, PathExtractor};
use hitbox_http::predicates::request::{MethodPredicate, PathPredicate};
use hitbox_http::predicates::response::{StatusClass, StatusCodePredicate};
use hitbox_http::{request, response};
use hitbox_moka::MokaBackend;
use hitbox_tower::Cache;

async fn get_users() -> &'static str {
    "users list"
}
async fn get_user(Path(id): Path<String>) -> String {
    format!("user {id}")
}

#[tokio::main]
async fn main() {
    // Create backend
    let backend = MokaBackend::builder().max_entries(10_000).build();

    // Users list - long TTL (60s)
    let users_config = Config::builder()
        .request_predicate(request::predicate().method(http::Method::GET).path("/api/users"))
        .response_predicate(response::predicate().status(StatusClass::Success))
        .extractor(request::extractor().method(MethodConfig::new()).path("/api/users"))
        .policy(
            PolicyConfig::builder()
                .ttl(Duration::from_secs(60))
                .stale(Duration::from_secs(30))
                .build(),
        )
        .build();

    // Single user - short TTL (10s)
    let user_config = Config::builder()
        .request_predicate(request::predicate().method(http::Method::GET).path("/api/users/{id}"))
        .response_predicate(response::predicate().status(StatusClass::Success))
        .extractor(request::extractor().method(MethodConfig::new()).path("/api/users/{id}"))
        .policy(
            PolicyConfig::builder()
                .ttl(Duration::from_secs(10))
                .stale(Duration::from_secs(5))
                .build(),
        )
        .build();

    // Build cache layers
    let users_cache = Cache::builder()
        .backend(backend.clone())
        .config(users_config)
        .build();

    let user_cache = Cache::builder()
        .backend(backend)
        .config(user_config)
        .build();

    // Router with per-route cache layers
    let app = Router::new()
        .route("/api/users", get(get_users).layer(users_cache))
        .route("/api/users/{id}", get(get_user).layer(user_cache));


    println!("Starting server on http://localhost:3000");
    println!("Try:");
    println!("  curl -v http://localhost:3000/api/users");
    println!("  curl -v http://localhost:3000/api/users/42");

    let listener = tokio::net::TcpListener::bind("0.0.0.0:3000").await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
```

### Function Memoization

The [`hitbox-fn`](./hitbox-fn) crate provides function-level memoization — cache async function results without touching your business logic. Annotate functions with `#[cached]`, derive `KeyExtract` on argument types to control cache key generation, and derive `CacheableResponse` on return types to control what gets stored. Build a reusable `Cache` instance with a backend and policy, then call your function via `.cache(&cache)`. Without cache configuration, `#[cached]` functions can be called directly with `.await` — a transparent passthrough to the underlying function. Enable the `derive` feature flag for macro support.

See the [memoization_derive](./examples/examples/memoization_derive.rs) example for a complete walkthrough including multi-argument functions, skipped fields, and `CacheableResponse` with excluded fields.

### What's Next

- [Predicates](https://docs.rs/hitbox-http/latest/hitbox_http/#request-predicates) - Control what gets cached
- [Stale Cache](#stale-cache) - Configure TTL and background revalidation
- [Composable Backends](#composable-backends) - Add Redis as L2
- [Examples](./examples) - More complete examples
- [Blog](https://blog.hitbox.rs/) - Find useful information on using Hitbox

---

## Features

### Core Features
- [Stale Cache](#stale-cache) Serve stale data within grace period while revalidating in background
- [Upstream Errors](#upstream-errors) A 5xx or a response that your error predicates match is served and never stored
- [Dogpile Prevention](#dogpile-prevention) Configurable concurrency limit with broadcast to prevent redundant upstream calls
- [Tag Invalidation](#tag-invalidation) Expire every entry carrying a tag, with tags derived from requests or responses
- [Pluggable Backends](#pluggable-backends) Choose Moka, Redis, FeOxDB, or implement the Backend trait for your own storage
- [Composable Backends](#composable-backends) Combine backends into L1/L2/L3 tiers for optimal performance
- [Serialization](#serialization) Choose between MessagePack (default), postcard, rkyv, JSON, or RON formats
- [Compression](#compression) Reduce storage size with zstd or gzip compression
- [Observability](#observability) Track cache status, latency, backend I/O, and offload tasks
- [Predicate and Extractor Traits](#predicate-and-extractor-traits) Protocol-agnostic traits to control caching and generate cache keys
- [Function Memoization](#function-memoization) Cache async function results with `#[cached]` macro and derive-based cache key extraction

### HTTP Caching Features
- [HTTP Predicates](#http-predicates) Control caching with rules based on any part of request or response, including body
- [HTTP Extractors](#http-extractors) Automatically generate cache keys from request components
- [Framework Integration](#framework-integration) Works with Axum, Hyper client, Reqwest, and any tower-based framework or client
- [YAML Configuration](#yaml-configuration) Define entire caching setup in a configuration file

---

## Stale Cache

Stale cache enables serving outdated data while refreshing in the background. Each cache entry has a TTL (fresh period) and an optional stale window (grace period). During TTL, data is fresh. After TTL but within the stale window, data is stale but servable. Three policies control stale behavior: `Return` serves stale data immediately without revalidation, `Revalidate` blocks until fresh data is fetched, and `OffloadRevalidate` serves stale data immediately while refreshing in the background (Stale-While-Revalidate pattern). The OffloadManager handles background revalidation with task deduplication, configurable timeouts (none, cancel, or warn), and metrics tracking.

### OffloadManager Configuration

| Option | Description | Default |
|--------|-------------|---------|
| `max_concurrent_tasks` | Limit parallel background tasks | Unlimited |
| `timeout_policy` | `None`, `Cancel(duration)`, or `Warn(duration)` | `None` |
| `deduplicate` | Prevent duplicate revalidation for same key | `true` |

**Code example**

```rust
// Configure how background tasks are executed
let offload_config = OffloadConfig::builder()
    .max_concurrent_tasks(10)
    .timeout(Duration::from_secs(30))
    .deduplicate(true)
    .build();

let manager = OffloadManager::new(offload_config);

// Configure stale policy via PolicyConfig
let policy = PolicyConfig::builder()
    .ttl(Duration::from_secs(60))
    .stale(Duration::from_secs(300))
    .stale_policy(StalePolicy::OffloadRevalidate)
    .build();

// Add manager to Cache via .offload()
let cache = Cache::builder()
    .backend(backend)
    .config(policy)
    .offload(manager)
    .build();
```

## Upstream Errors

An upstream error is served to the client and never stored, whatever the response predicates say. A refresh that gets an error, synchronous (`Revalidate`) or in the background (`OffloadRevalidate`), keeps the cached entry for the next requests.

A response is an upstream error when:
- it reports one itself (`CacheableResponse::is_error`): an HTTP 5xx, or the `Err` of a `Result`;
- the error predicates of the config match it;
- the error predicates cannot evaluate it, such as a jq check on an HTML error page.

Error predicates add to the 5xx check; there are none by default. Use them for failures, which traces then show as `upstream.error`. To only keep a response out of the cache, a response predicate is enough.

**Code example**

```rust
// A 429, or a JSON body with a non-empty `errors` list, is an upstream error too.
// jq reads the whole body and fails on other content, so check the type and the size first
let config = Config::builder()
    .request_predicate(request::predicate().method(http::Method::GET))
    .response_predicate(response::predicate().status(StatusClass::Success))
    .error_predicate(
        response::predicate()
            .status(http::StatusCode::TOO_MANY_REQUESTS)
            .or(response::predicate()
                .header(HeaderOperation::contains(http::header::CONTENT_TYPE, "json"))
                .body(Operation::limit(64 * 1024))
                .body(Operation::jq(".errors?[]?", JqOperation::Exist)?)),
    )
    .extractor(request::extractor().method(MethodConfig::new()))
    .build();
```

## Dogpile Prevention

When a cache entry expires or is missing, multiple simultaneous requests can trigger redundant upstream calls - this is the "dogpile" or "thundering herd" problem.

Hitbox uses a configurable concurrency limit per cache key:
- First N requests (where N = concurrency limit) proceed to upstream
- Additional requests wait for the response of any of them
- When one completes, all waiters receive its response without calling upstream. A response that is not cached is not shared: each waiter calls upstream
- While the cache stores this response, it is a cache hit for a new request: its expiry, stale policy and tags apply
- If the fetching requests are cancelled, for example by a client disconnect, waiters take over, up to the limit
- The limit also covers a stale entry with the `Revalidate` policy. `OffloadRevalidate` refreshes in the background, where the `OffloadManager` runs one task per key by default

The limit has one small gap: a request whose cache read misses just before the response is stored can still call upstream once more.

With `concurrency: 1`, only one request fetches from upstream while others wait. But if that single request is slow, all waiting requests become slow too. Setting `concurrency: 2` or higher allows parallel fetches - the first to complete broadcasts to all waiters, reducing the impact of slow upstream responses.

**Code example**

```rust
// Create concurrency manager for dogpile prevention
let concurrency_manager = BroadcastConcurrencyManager::<Response>::new();

// Configure policy with concurrency limit
let policy = PolicyConfig::builder()
    .ttl(Duration::from_secs(60))
    .stale(Duration::from_secs(300))
    .concurrency(1)  // Only one request fetches, others wait
    .build();

// Add concurrency manager to Cache
let cache = Cache::builder()
    .backend(backend)
    .config(policy)
    .concurrency_manager(concurrency_manager)
    .build();
```

## Tag Invalidation

TTL expires entries on a schedule; tags expire them when the data behind them changes. Each cached entry carries tags derived from the request (such as `user_id=42` from the path) or from the upstream response (such as its `ETag`), and invalidating a tag expires every entry that carries it. Invalidation is passive: it records a timestamp for the tag, and any entry created before that timestamp is a miss on its next read. Nothing is scanned or deleted, so invalidating a tag costs one small write however many entries carry it.

- Request tags are derived on every read; response tags are stored with the entry
- An entry is stamped with the time its upstream call started, so an invalidation issued while that call is in flight still expires it
- If the tag lookup fails, the entry is treated as a miss rather than served unchecked
- `TagInvalidation::Skip` turns off tag extraction and the lookups on read
- Every backend supports tags; on Redis, use a `volatile-*` `maxmemory-policy` so tag records (which have no TTL) are never evicted

**Code example**

```rust
// Tag each cached user with "user_id=<id>", reusing the path extractor,
// and with the ETag the upstream returned
let config = Config::builder()
    .request_predicate(request::predicate().method(http::Method::GET).path("/api/users/{user_id}"))
    .response_predicate(response::predicate().status(StatusClass::Success))
    .extractor(request::extractor().method(MethodConfig::new()).path("/api/users/{user_id}"))
    .request_tags(request::extractor().path("/api/users/{user_id}").into_tag_extractor())
    .response_tags(ResponseHeaderTagExtractor::new("etag"))
    .policy(PolicyConfig::builder().ttl(Duration::from_secs(300)).build())
    .build();

// After user 42 changes, expire every cached response tagged with it
backend.invalidate(&CacheTag::new("user_id=42")).await?;
```

## Pluggable Backends

Backends store cached data. Each backend implements the `Backend` trait with `read`, `write`, and `remove` operations. All backends support configurable serialization format (MessagePack by default, Postcard, JSON, RON, Rkyv), key format (Bitcode, UrlEncoded), compression (Gzip, Zstd), and custom naming for metrics. Implement the `Backend` trait to add your own storage.

| Backend | Type | Configuration |
|---------|------|---------------|
| Moka | In-memory | `max_capacity` |
| Redis | Distributed | `connection` (single or cluster mode) |
| FeOxDB | Embedded | `path` or `in_memory()` |

**Code example**

```rust
// Moka (in-memory)
let moka = MokaBackend::builder()
    .max_entries(10_000)
    .compressor(ZstdCompressor::default())
    .build();

// Redis (distributed)
let redis = RedisBackend::builder()
    .connection(ConnectionMode::single("redis://127.0.0.1/"))
    .build()?;

// FeOxDB (embedded persistent)
let feoxdb = FeOxDbBackend::builder()
    .path("/tmp/cache".into())
    .build()?;

// ...

// Use backend with Cache
let cache = Cache::builder()
    .backend(moka)
    .config(policy)
    .build();
```

## Composable Backends

Compose multiple backends into tiered cache hierarchies, similar to CPU cache levels. Each composition has configurable read, write, and refill policies. Read policies control how layers are queried: Sequential (L1 first, then L2), Race (first hit wins), or Parallel (both queried, prefer fresher). Write policies control how data propagates: Sequential (L1 then L2), OptimisticParallel (both in parallel, succeed if any succeeds), or Race (first success wins). Refill policies control L1 population on L2 hits: Always or Never. Compositions can be nested for L1/L2/L3 hierarchies.

| Policy Type | Options | Default |
|-------------|---------|---------|
| Read | Sequential, Race, Parallel | Sequential |
| Write | Sequential, OptimisticParallel, Race | OptimisticParallel |
| Refill | Always, Never | Never |

**Code example**

```rust
// L1 (Moka) + L2 (Redis) composition
let offload = OffloadManager::with_defaults();
let backend = moka.compose(redis, offload);

// With custom policies
let composition_policy = CompositionPolicy::new()
    .read(RaceReadPolicy::new())
    .write(SequentialWritePolicy::new())
    .refill(RefillPolicy::Always);

let backend = moka.compose_with(redis, offload, composition_policy);

// ...

// Use composed backend with Cache
let cache = Cache::builder()
    .backend(backend)
    .config(policy)
    .build();
```

## Serialization

Hitbox supports multiple serialization formats via the `Format` trait. MessagePack, the default, writes struct fields by name, so `#[serde(untagged)]`, `#[serde(flatten)]`, `#[serde(skip_serializing_if)]` and `serde_json::Value` work. Postcard stores structs smaller and reads them faster, but isn't self-describing and fails at runtime on those types. Rkyv is the fastest to read but needs its derives on every cached type. RON balances performance with human-readable output. JSON is slowest but useful for debugging. Choose based on your read/write ratio and debugging needs. Stored entries don't record which format or compressor wrote them: when you change either, or change a cached type, use a fresh store or flush the old one.

## Compression

Reduce cache storage size with optional compression via the `Compressor` trait. Zstd provides excellent compression ratio with fast decompression (levels -7 to 22, default 3). Gzip offers wide compatibility (levels 0-9, default 6). Both require feature flags (`zstd`, `gzip`). Skip compression for small payloads where overhead exceeds savings.

## Observability

Track cache performance with built-in metrics (via `metrics` crate):

- **Cache status** — hit, miss, and stale counters per backend
- **Latency histograms** — request duration and upstream call timing
- **Backend I/O** — reads, writes, bytes transferred, and errors per backend
- **Offload tasks** — spawned, completed, deduplicated, active, and timed out

Integrates with any `metrics`-compatible exporter (Prometheus, StatsD, etc.).

## Predicate and Extractor Traits

Hitbox provides two protocol-agnostic traits for extending caching to any protocol (GraphQL, gRPC, PostgreSQL wire protocol, etc.):

- **Predicate** controls what gets cached. Implement `check` to return `Match` or `NoMatch` for your request/response type, or `PredicateFailed` when it cannot evaluate the input (the request then bypasses the cache).
- **Extractor** generates cache keys. Implement `get` to extract key components from requests. Multiple extractors can be chained, each contributing parts to the final key.

Hitbox provides a complete HTTP implementation in `hitbox-http`—use it as a reference when implementing your own protocol support.

## HTTP Predicates

HTTP Predicates control what gets cached. Request predicates filter incoming requests by method, path, headers, query parameters, and body. Response predicates filter upstream responses by status code, headers, and body. Both support operations like equality, existence, list matching, containment, and regex. Body predicates additionally support size limits and JQ expressions for JSON filtering. Combine predicates with AND (chaining), OR, and NOT logic.

**Tip:** Use `Operation::Limit { bytes: N }` on response body to prevent caching large responses (e.g., file downloads). This avoids cache bloat without reading the entire body.

**Code example**

```rust
use http::{Method, StatusCode, header::CACHE_CONTROL};
use hitbox_http::predicates::{
    request::Method as RequestMethod,
    response::StatusCode as ResponseStatusCode,
    header::{Header as RequestHeader, Operation as HeaderOperation},
};

// Request predicate: cache GET requests to /api/authors/{id}, skip if Cache-Control: no-cache
RequestMethod::new(Method::GET)
    .unwrap()
    .path("/api/authors/{id}".to_string())
    .and(
        RequestHeader::new(HeaderOperation::Contains(
            CACHE_CONTROL,
            "no-cache".to_string(),
        )).not()
    )

// Response predicate: only cache successful responses
ResponseStatusCode::new(StatusCode::OK)
```

## HTTP Extractors

HTTP Extractors build cache keys from request components. They extract values from method, path parameters (using `{param}` patterns), headers, query parameters, and body content. Headers and query parameters support exact name matching or prefix-based selection, with optional regex extraction for partial values. Body extraction supports full-body hashing, JQ expressions for JSON (with a custom `hash` function), and regex with named capture groups. Extracted values can be transformed using hash (SHA256), lowercase, or uppercase. Extractors chain together, combining all extracted parts into a single cache key.

**Code example**

```rust
use hitbox_http::request;
use hitbox_http::extractors::{MethodConfig, MethodExtractor, PathExtractor};
use hitbox_http::extractors::query::QueryExtractor;
use hitbox_http::extractors::header::HeaderExtractor;

// Extract method, path params, query params, and headers for cache key
request::extractor()
    .method(MethodConfig::new())
    .path("/v1/authors/{author_id}/books/{book_id}")
    .query("page")
    .header("Accept-Language")
```

A request to `/v1/authors/123/books/456?page=1` with `Accept-Language: en` produces a cache key with `method`, `author_id`, `book_id`, `page`, and `Accept-Language` components.

## Framework Integration

Hitbox integrates with both server-side frameworks and HTTP clients.

**Servers**

| Framework | Support |
|-----------|---------|
| Axum | Full support via tower layer |

Since Hitbox is built on tower, it integrates as a standard layer without framework-specific code. Any tower-compatible framework can use Hitbox.

**Clients**

| Client | Support |
|--------|---------|
| Hyper | Full support via tower layer |
| Reqwest | Full support via reqwest-middleware |

Since Hitbox is built on Tower, the same `hitbox-tower` Cache layer works for both server-side handlers and client-side hyper requests. For Reqwest, use `hitbox-reqwest` with `reqwest-middleware`.

## YAML Configuration (TBA)

Define your entire caching setup in a configuration file:

```yaml
backend:
  type: Moka
  max_capacity: 10000
  key:
    format: Bitcode
  value:
    format: MessagePack
    compression:
      type: Zstd
      level: 3

request:
  - Method: GET
  - Path: "/api/authors/{author_id}"

response:
  - Status: Success

extractors:
  - Method:
  - Path: "/api/authors/{author_id}"
  - Query: page

policy:
  Enabled:
    ttl: 60
    stale: 300
    policy:
      stale: OffloadRevalidate
    concurrency: 1
```

Change caching rules at runtime - no recompilation needed.

## Project Structure

| Crate | Description |
|-------|-------------|
| `hitbox` | Main crate with policy configuration, stale cache, and feature flags for backends |
| `hitbox-core` | Core traits (`Predicate`, `Extractor`) and types for protocol-agnostic caching |
| `hitbox-backend` | `Backend` trait and utilities for implementing storage backends |
| `hitbox-fn` | Function memoization with `#[cached]` macro and cache key extraction |
| `hitbox-derive` | Derive macros (`#[cached]`, `KeyExtract`, `CacheableResponse`, `CacheableRequest`) |
| `hitbox-http` | HTTP-specific predicates and extractors for request/response caching |
| `hitbox-tower` | Tower middleware integration (`Cache` layer) for server-side caching |
| `hitbox-configuration` | YAML/file-based configuration support |
| `hitbox-moka` | In-memory backend using [Moka](https://github.com/moka-rs/moka) |
| `hitbox-redis` | Distributed backend using Redis |
| `hitbox-feoxdb` | Embedded persistent backend using FeOxDB |
| `hitbox-reqwest` | Client-side caching for [reqwest](https://github.com/seanmonstar/reqwest) via reqwest-middleware |

## Benchmarks

These benchmarks help you understand the performance characteristics of Hitbox and make informed decisions about configuration. All micro-benchmarks use [Criterion.rs](https://github.com/bheisler/criterion.rs) with 100 samples. Every number comes from one machine, described in [Benchmark Environment](#benchmark-environment), and is the mean of the medians of two runs. Backends use the default MessagePack format unless a table says otherwise.

### Is Hitbox Worth It?

**Worst case (100% cache misses):** Hitbox adds about **9 µs** (microseconds, not milliseconds) per request. This is negligible for most services.

**With cache hits:** Even if your handler is trivial (just returning static JSON with no I/O or CPU-heavy operations), cache hits are faster because they skip response serialization. Reading pre-serialized bytes from cache (~0.8 µs) is faster than serializing a struct to JSON every time.

**With slow upstreams:** The improvement scales with your upstream latency.

**Load test (50 ms simulated backend latency, 50 connections, Moka with the Rkyv format):**

| Metric | Without Cache | With Hitbox | Improvement |
|--------|---------------|-------------|-------------|
| Throughput | 971 req/s | 563,400 req/s | **580x** |
| Avg Latency | 51.5 ms | 0.088 ms | **588x** |
| p99 Latency | 52.5 ms | 0.218 ms | **241x** |

The load generator runs on the same machine as the server. The slower your upstream, the bigger the win from caching.

### What Latency Does Hitbox Add?

**On cache HIT:** Hitbox *replaces* your upstream latency with about 5 µs — this is a win.

**On cache MISS:** Hitbox *adds* about 9 µs on top of your upstream latency.

The exact overhead depends on your predicates, extractors, and backend choice. Here's a typical breakdown of a hit:

| Component | Latency Added |
|-----------|---------------|
| Predicate evaluation (method + path + 2 headers) | 0.9–1.2 µs |
| Cache key extraction (method, path, query, hashed header) | 3.0–3.3 µs |
| Backend read (Moka, 5 KB response) | 0.8 µs |
| **Total** | **5.1–5.6 µs** |

For comparison: a read from Redis on the same host takes about 12 µs, a Redis read over a network is bounded by the round trip, and a database query takes 1–500 ms.

**Predicate latency by type:**

| Predicate Type | Latency |
|----------------|---------|
| Method match | 275 ns |
| Path match | 306 ns |
| Header check | 291 ns |
| Query parameter | 940 ns |
| 7-predicate chain | 2.0 µs |

**JQ body predicates and extractors** parse the body as JSON, so their cost follows the body size, not the number of expressions:

| Body | One JQ predicate | Three predicates and three extractors |
|------|------------------|---------------------------------------|
| 1 KB | 5.9 µs | 13 µs |
| 32 KB | 216 µs | 234 µs |
| 500 KB | 3.6 ms | 3.9 ms |

A chain stops at the first predicate that says no. Predicates are cheap, so the order matters little: a no from the first of several predicates took 382 ns and passing all of them 412 ns.

**When Hitbox overhead matters:**
- If your upstream answers in under 10 µs (rare), caching may not help
- If you use JQ on bodies, add the JSON parse of the body: microseconds for 1 KB, milliseconds for hundreds of kilobytes
- If your response is > 100 KB, copying and serialization become the bottleneck (see format selection below)

### Which Backend Should I Choose?

| Choose | When | Read (1 KB) | Trade-off |
|--------|------|-------------|-----------|
| **Moka** | Single instance, maximum speed | 0.5 µs | No persistence, no sharing |
| **Moka + Redis** | Multiple instances, need consistency | 1 µs hit in Moka, a Redis read on refill | Best of both worlds |
| **Redis** | Distributed cache, shared state | 12 µs on the same host | Network latency |
| **FeOxDB** | Persistence without Redis | 5 µs | Local only |

**Backend latency comparison** for an HTTP response with a body of the given size:

| Backend | | 1 KB | 10 KB | 100 KB | Best For |
|---------|-|------|-------|--------|----------|
| Moka | read | 515 ns | 635 ns | 4.3 µs | Hot path, single instance |
| | write | 905 ns | 1.1 µs | 5.0 µs | |
| FeOxDB | read | 5.3 µs | 7.0 µs | 12 µs | Persistent local cache |
| | write | 11 µs | 16 µs | 58 µs | |
| Redis | read | 12 µs | 14 µs | 28 µs | Distributed, shared cache |
| | write | 11 µs | 13 µs | 28 µs | |

*Note: Redis ran as a native `redis-server` on the loopback interface of the same machine, with no container between. Your network latency will dominate in a real deployment (same datacenter, cross-region, etc.). The two runs of the Redis rows for 10 KB and 100 KB differed by 9–21%, more than the other rows (under 5%).*

**Metrics:** the `metrics` feature records timings and sizes for every backend operation. It adds about 0.55 µs to each read or write: a 1 KB Moka read takes 425 ns without the feature and 990 ns with it.

### Which Serialization Format Should I Choose?

| Choose | When |
|--------|------|
| **MessagePack** (default) | Your cached types use `#[serde(flatten)]`, `#[serde(untagged)]`, tagged enums, `skip_serializing_if` or dynamic values such as `serde_json::Value`, or their fields change between deployments. |
| **Postcard** | You control the cached types and care about throughput or memory footprint: HTTP responses, stable structs. |
| **Rkyv** | Reads dominate, you can derive the archive traits on every cached type, and you measured a benefit. |
| **RON** | You want to inspect cache entries while debugging. |
| **JSON** | You need JSON interoperability or existing tooling. |

What each choice costs:

- **MessagePack** writes struct fields by name. `flatten`, `untagged`, tagged enums, `skip_serializing_if` and `serde_json::Value` work, and a reader accepts values written before a field was added with `#[serde(default)]`, reordered or removed. Field names make structs larger and slower to read than Postcard; HTTP responses are not affected. As in JSON, `Some(None)` in an `Option<Option<T>>` reads back as `None`.
- **Postcard** stores fields by position and no types. Types that use `flatten`, `untagged`, internally or adjacently tagged enums, `skip_serializing_if` or `serde_json::Value` fail at runtime, not at compile time. When two fields of the same type swap places, old entries decode into the wrong fields without an error.
- **Rkyv** is a crate-wide feature (`rkyv_format`): once it is on, every cached type in the build needs the rkyv derives. Hitbox validates the bytes and builds an owned value on each read, so it is read-optimized, not zero-copy.
  With `hitbox-tower` or `hitbox-reqwest`, enable `hitbox-http/rkyv_format` when you configure the format in Rust, even if another crate such as `hitbox-fn` already enables rkyv.
  For `format: Rkyv` in YAML, enable `hitbox-configuration/rkyv_format`. It also enables the HTTP feature.
- **RON** can't read back some combinations of serde attributes that it writes, and has no `u128`.
- **JSON** stores byte strings, such as HTTP bodies, as arrays of numbers.

Bincode is deprecated and will be removed in 0.4: bincode 2 is unmaintained ([RUSTSEC-2025-0141](https://rustsec.org/advisories/RUSTSEC-2025-0141)).

**Latency by input**, one `Backend::get` (read) or `Backend::set` (write) on Moka:

| Input | | Postcard | MessagePack | Rkyv | Bincode | RON | JSON |
|-------|-|----------|-------------|------|---------|-----|------|
| HTTP response, 10 KB body | read | 651 ns | 662 ns | 597 ns | 721 ns | 3.3 µs | 334 µs |
| | write | 974 ns | 975 ns | 1.05 µs | 964 ns | 15.6 µs | 26.6 µs |
| HTTP response, 1 MB body | read | 33.5 µs | 33.8 µs | 33.3 µs | 41.5 µs | 128 µs | 34.4 ms |
| | write | 35.6 µs | 35.3 µs | 70.2 µs | 35.3 µs | 1.45 ms | 2.7 ms |
| 100 flat records | read | 22.3 µs | 28 µs | 18.5 µs | 22.7 µs | 237 µs | 111 µs |
| | write | 3.35 µs | 5.16 µs | 3.45 µs | 3.51 µs | 68.7 µs | 25.8 µs |
| 100 nested orders | read | 47 µs | 75.5 µs | 41.6 µs | 54 µs | 849 µs | 405 µs |
| | write | 9.52 µs | 16.8 µs | 7.31 µs | 10.2 µs | 225 µs | 93.8 µs |
| 10,000 numeric points | read | 31.2 µs | 48.8 µs | 2.86 µs | 30 µs | 3.25 ms | 754 µs |
| | write | 51.7 µs | 80.2 µs | 5.74 µs | 27.5 µs | 908 µs | 324 µs |
| 100 events with `flatten`, `untagged`, `Value` | read | — | 90.1 µs | — | — | — | 242 µs |
| | write | — | 15.7 µs | — | — | — | 41.7 µs |

**Stored size** of the same inputs, in bytes:

| Input | Postcard | MessagePack | Rkyv | Bincode | RON | JSON |
|-------|----------|-------------|------|---------|-----|------|
| HTTP response, 10 KB body | 10,314 | 10,317 | 10,364 | 10,315 | 10,375 | 41,103 |
| 100 flat records | 6,776 | 12,235 | 10,808 | 7,276 | 14,730 | 16,032 |
| 100 nested orders | 14,621 | 44,230 | 35,208 | 15,596 | 52,754 | 57,881 |
| 10,000 numeric points | 140,004 | 180,025 | 160,016 | 170,006 | 325,723 | 325,727 |
| 100 events | — | 13,716 | — | — | — | 19,232 |

MessagePack stays within 4% of Postcard on reads and writes for HTTP responses, byte blobs and string maps, at the same size. On structs it reads 1.1–1.7× slower, writes 1.1–1.8× slower and takes 1.3–3× the space; the costs grow with nesting, because every nested struct repeats its field names. With a size-bounded cache, larger entries also mean fewer entries.

Read these tables for the broad pattern, not as a ranking of close formats. In the published pair of runs, Postcard, MessagePack and Bincode rows differed by at most 5.1% between the two runs. Between builds the difference can be much larger: after a compiler patch release and small unrelated source changes, a few rows moved by 20–90% with the same format crate versions.

These numbers come from `hitbox-test/benches/backend_format.rs`, pinned to one core, with postcard 1.2.0, rmp-serde 1.3.1, bincode 2.0.1, rkyv 0.8.18, ron 0.12.3 and serde_json 1.0.154. The Rkyv column is a separate build with `rkyv_format`. See [Running Benchmarks](#running-benchmarks) to reproduce them.

### Should I Use Backend Composition (L1/L2)?

Composition adds overhead but provides benefits like local caching with distributed backup. To show the cost of composition itself, every layer in this benchmark is Moka and the read is a hit in the first layer:

| Configuration | Read (1 KB) | Write (1 KB) | Use Case |
|---------------|-------------|--------------|----------|
| Moka only | 0.44 µs | 0.94 µs | Single server |
| 2 layers | 1.0 µs | 2.2 µs | Multi-server with local cache |
| 3 layers (one composition inside another) | 2.0 µs | 4.2 µs | Complex hierarchies |
| 4 layers | 3.2 µs | 6.5 µs | |

**Each layer adds about 1 µs to a read and 2 µs to a write** for small payloads. A write goes to every layer, so with a real second layer its latency is that of the slowest backend. For large payloads, copying dominates.

### Cache Key Format

Cache keys can be serialized as Bitcode (compact) or UrlEncoded (readable):

| Key Complexity | Bitcode | UrlEncoded | Savings |
|----------------|---------|------------|---------|
| Simple (method + path) | 36 bytes | 51 bytes | 29% |
| Complex (9 parts) | 306 bytes | 346 bytes | 12% |

Bitcode is the default. Use UrlEncoded if you need to inspect keys in Redis, such as `_h=1:data:pos.0:0::0:1.1&method=GET&path=/api/users`.

### Running Benchmarks

```bash
# Micro-benchmarks
cargo bench -p hitbox-test
cargo bench -p hitbox-http
cargo bench -p hitbox-backend

# With Rkyv format
cargo bench -p hitbox-test --features rkyv_format

# Load test (requires oha: cargo install oha)
cargo bench -p hitbox-test --bench load_test --features rkyv_format -- --duration 10 --connections 50 --sleep 50
```

The Redis benchmarks connect to `REDIS_URL` when it is set, and start a container otherwise.

To reproduce the published numbers, run each benchmark twice on an idle machine with `run-bench.sh` and compare the two saved baselines. Inputs are generated in code with no randomness. The repository has no `Cargo.lock`, so each run's log records the commit, toolchain and crate versions it used:

```bash
# usage: run-bench.sh <label> <package> <bench> [--features <list>] [<filter>]
# Each run is pinned to one core (BENCH_CORE, default 2).
# On Linux it refuses to start on battery, without the performance governor or under load.
hitbox-test/benches/scripts/run-bench.sh r1 hitbox-test cache_future_reference
hitbox-test/benches/scripts/run-bench.sh r1 hitbox-http predicate_performance

# The serialization format tables: about 50 minutes per run, 20 for the Rkyv build
hitbox-test/benches/scripts/run-bench.sh r1 hitbox-test backend_format
hitbox-test/benches/scripts/run-bench.sh rkyv-r1 hitbox-test backend_format --features rkyv_format rkyv
hitbox-test/benches/scripts/run-bench.sh r2 hitbox-test backend_format
hitbox-test/benches/scripts/run-bench.sh rkyv-r2 hitbox-test backend_format --features rkyv_format rkyv

# Median times, MessagePack ratios, the difference between the two runs, stored sizes
hitbox-test/benches/scripts/format-table.py r1 r2 --rkyv rkyv-r1 rkyv-r2
```

Compare numbers only within one machine, one build and one pair of runs.

### Benchmark Environment

| Component | Details |
|-----------|---------|
| CPU | AMD Ryzen AI Max+ PRO 395 (16 cores, 32 threads) |
| RAM | 128 GB |
| Disk | NVMe SSD (SK hynix PC801) |
| OS | Linux 7.3 (Debian) |
| Rust | 1.100.1 |
| Redis | 8.0.6, native, loopback |
| Load generator | oha 1.14.0 |

Criterion benchmarks ran pinned to one core, on AC power with the `performance` governor. The load test and the concurrency test ran unpinned.

*Your absolute numbers may vary, but ratios between options should be similar.*

## License

This project is licensed under the [MIT license](LICENSE).
