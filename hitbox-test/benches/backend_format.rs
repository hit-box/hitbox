//! Benchmarks comparing serialization formats (JSON, Bincode, Postcard, MessagePack, RON, Rkyv)
//! through `Backend::set` and `Backend::get` on Moka.
//! All tests use PassthroughCompressor to isolate format performance.
//!
//! HTTP responses (`SerializableHttpResponse`):
//! - `write`, `read`: a body of repeated bytes and 2 headers.
//! - `write_json_body`, `read_json_body`: a valid JSON body made of the `data` items of
//!   `fixtures/reference_response.json`, and the 6 headers that `cache_future_reference` uses.
//! - `write_many_headers`, `read_many_headers`: the 1 KB JSON body and 20 headers.
//!
//! User types, as `#[cached]` functions and custom responses store them:
//! - `profile`: one small struct of four fields.
//! - `records`: 10, 100 and 1000 flat records with strings, numbers, a list and an option.
//! - `orders`: 10 and 100 nested orders with five line items and an enum status each.
//! - `settings`: a string-to-string map with 100 and 1000 entries.
//! - `series`: 1000 and 10000 points of an `i64` timestamp and an `f64` value.
//! - `blob`: a 10 KB and a 1 MB byte payload with two short strings.
//! - `events`: 10 and 100 events that use `flatten`, `untagged`, an internally tagged enum,
//!   `serde_json::Value` and `skip_serializing_if`. Only JSON and MessagePack can store them,
//!   so this group has no other rows and no rkyv build. RON writes these events but fails to
//!   read them back ("Expected identifier"), one of the combinations its README lists. The
//!   `Value` payload holds no numbers: hurl turns on serde_json's `arbitrary_precision` in
//!   this crate, which stores `Value` numbers as strings.
//!
//! Each write group prints the stored size of every input in every format before timing.
//! Writes and reads cycle through 100 keys, so a row holds at most 100 entries.

// Compares formats, including the deprecated BincodeFormat.
#![allow(deprecated)]

use std::collections::BTreeMap;
use std::marker::PhantomData;

use bytes::Bytes;
use criterion::measurement::WallTime;
use criterion::{
    BenchmarkGroup, BenchmarkId, Criterion, Throughput, criterion_group, criterion_main,
};
use hitbox::{CacheKey, CachePolicy, CacheableResponse};
#[cfg(feature = "rkyv_format")]
use hitbox_backend::format::RkyvFormat;
use hitbox_backend::format::{
    BincodeFormat, Format, FormatExt, JsonFormat, MessagePackFormat, PostcardFormat, RonFormat,
};
use hitbox_backend::{Backend, CacheBackend, PassthroughCompressor};
use hitbox_core::{CacheContext, CacheValue, Cacheable};
use hitbox_derive::CacheableResponse;
use hitbox_http::{BufferedBody, CacheableHttpResponse, SerializableHttpResponse};
use hitbox_moka::MokaBackend;
use http::Response;
use http_body_util::Empty;
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_str, to_string};
use tokio::runtime::Runtime;

type BenchBody = Empty<Bytes>;
type BenchResponse = CacheableHttpResponse<BenchBody>;

const RESPONSE_BODY: &str = include_str!("fixtures/reference_response.json");

/// Keys each row writes and reads in turn.
const KEYS: u64 = 100;

const SIZES: [(&str, usize); 4] = [
    ("1KB", 1024),
    ("10KB", 10 * 1024),
    ("100KB", 100 * 1024),
    ("1MB", 1024 * 1024),
];

const PLAIN_HEADERS: [(&str, &str); 2] = [
    ("content-type", "application/json"),
    ("cache-control", "public, max-age=3600"),
];

const REFERENCE_HEADERS: [(&str, &str); 6] = [
    ("content-type", "application/json; charset=utf-8"),
    ("cache-control", "public, max-age=300"),
    ("x-request-id", "req-550e8400-e29b-41d4-a716-446655440000"),
    ("x-response-time", "42ms"),
    ("x-ratelimit-limit", "1000"),
    ("x-ratelimit-remaining", "999"),
];

const MANY_HEADERS: [(&str, &str); 20] = [
    ("content-type", "application/json; charset=utf-8"),
    ("cache-control", "public, max-age=300"),
    ("x-request-id", "req-550e8400-e29b-41d4-a716-446655440000"),
    ("x-response-time", "42ms"),
    ("x-ratelimit-limit", "1000"),
    ("x-ratelimit-remaining", "999"),
    ("date", "Wed, 04 Nov 2026 10:00:00 GMT"),
    ("etag", "\"5f3c-1a2b3c4d\""),
    ("vary", "accept-encoding, accept-language"),
    ("server", "nginx"),
    ("content-language", "en-US"),
    ("strict-transport-security", "max-age=31536000"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "DENY"),
    ("referrer-policy", "strict-origin-when-cross-origin"),
    ("access-control-allow-origin", "*"),
    ("set-cookie", "session=abc123; Path=/; HttpOnly; Secure"),
    ("set-cookie", "tenant=acme; Path=/; Secure"),
    ("x-cache", "MISS"),
    ("x-trace-id", "4bf92f3577b34da6a3ce929d0e0e4736"),
];

/// One input of a group: the value `R` caches, and its label in the benchmark ID.
struct Input<R: CacheableResponse> {
    param: String,
    /// Body size for HTTP throughput; `None` for user types.
    body_len: Option<u64>,
    value: R::Cached,
    response: PhantomData<R>,
}

impl<R: CacheableResponse> Input<R> {
    fn new(param: impl Into<String>, value: R::Cached) -> Self {
        Self {
            param: param.into(),
            body_len: None,
            value,
            response: PhantomData,
        }
    }
}

// ---------------------------------------------------------------------------
// HTTP responses
// ---------------------------------------------------------------------------

/// Valid JSON of at least `size` bytes: the `data` items of the reference response, repeated.
fn json_body(size: usize) -> Bytes {
    let fixture: Value = from_str(RESPONSE_BODY).unwrap();
    let items: Vec<String> = fixture["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| to_string(item).unwrap())
        .collect();
    let mut body = String::from(r#"{"data":["#);
    for item in items.iter().cycle() {
        body.push_str(item);
        if body.len() + 2 >= size {
            break;
        }
        body.push(',');
    }
    body.push_str("]}");
    Bytes::from(body)
}

/// Generate test HTTP response with the specified body and headers
fn generate_response(body: Bytes, headers: &[(&str, &str)]) -> SerializableHttpResponse {
    let mut builder = Response::builder().status(200);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let response = builder
        .body(BufferedBody::<BenchBody>::Complete {
            data: Some(body),
            trailers: None,
        })
        .unwrap();

    let cacheable = CacheableHttpResponse::from_response(response);

    let runtime = Runtime::new().unwrap();
    runtime.block_on(async {
        match cacheable.into_cached().await {
            CachePolicy::Cacheable(serializable) => serializable,
            CachePolicy::NonCacheable(_) => panic!("Response should be cacheable"),
        }
    })
}

fn http_input(size_name: &str, body: Bytes, headers: &[(&str, &str)]) -> Input<BenchResponse> {
    Input {
        param: size_name.to_owned(),
        body_len: Some(body.len() as u64),
        value: generate_response(body, headers),
        response: PhantomData,
    }
}

fn plain_inputs() -> Vec<Input<BenchResponse>> {
    SIZES
        .into_iter()
        .map(|(size_name, size)| {
            http_input(size_name, Bytes::from(vec![b'x'; size]), &PLAIN_HEADERS)
        })
        .collect()
}

fn json_inputs() -> Vec<Input<BenchResponse>> {
    SIZES
        .into_iter()
        .map(|(size_name, size)| {
            let body = json_body(size);
            println!("JSON body {size_name}: {} bytes", body.len());
            http_input(size_name, body, &REFERENCE_HEADERS)
        })
        .collect()
}

fn many_headers_inputs() -> Vec<Input<BenchResponse>> {
    vec![http_input("1KB", json_body(1024), &MANY_HEADERS)]
}

// ---------------------------------------------------------------------------
// User types
// ---------------------------------------------------------------------------

#[derive(Clone, Serialize, Deserialize, CacheableResponse)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Profile {
    id: u64,
    name: String,
    email: String,
    active: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Record {
    id: u64,
    name: String,
    email: String,
    active: bool,
    score: f64,
    created_at: i64,
    tags: Vec<String>,
    note: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, CacheableResponse)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Records {
    items: Vec<Record>,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Address {
    street: String,
    city: String,
    zip: String,
    country: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Customer {
    id: u64,
    name: String,
    address: Address,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct LineItem {
    sku: String,
    quantity: u32,
    price_cents: u64,
    discount_pct: Option<u8>,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
enum OrderStatus {
    Pending,
    Shipped { carrier: String, tracking: String },
    Delivered { at: i64 },
    Cancelled(String),
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Order {
    id: u64,
    customer: Customer,
    items: Vec<LineItem>,
    status: OrderStatus,
    total_cents: u64,
}

#[derive(Clone, Serialize, Deserialize, CacheableResponse)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Orders {
    items: Vec<Order>,
}

#[derive(Clone, Serialize, Deserialize, CacheableResponse)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Settings {
    values: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize, CacheableResponse)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Series {
    timestamps: Vec<i64>,
    values: Vec<f64>,
}

#[derive(Clone, Serialize, Deserialize, CacheableResponse)]
#[cfg_attr(
    feature = "rkyv_format",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
struct Blob {
    name: String,
    content_type: String,
    data: Bytes,
}

const BASE_TS: i64 = 1_767_225_600_000;

fn profile_inputs() -> Vec<Input<Profile>> {
    vec![Input::new(
        "1",
        Profile {
            id: 42,
            name: "Ada Lovelace".to_owned(),
            email: "ada@example.com".to_owned(),
            active: true,
        },
    )]
}

fn records_inputs() -> Vec<Input<Records>> {
    [10, 100, 1000]
        .into_iter()
        .map(|count| {
            let items = (0..count)
                .map(|i| Record {
                    id: 1_000_000 + i,
                    name: format!("user-{i}"),
                    email: format!("user-{i}@example.com"),
                    active: i % 3 != 0,
                    score: i as f64 * 1.25,
                    created_at: BASE_TS + i as i64 * 1000,
                    tags: vec!["customer".to_owned(), format!("tier-{}", i % 4)],
                    note: (i % 2 == 0).then(|| format!("note {i}")),
                })
                .collect();
            Input::new(count.to_string(), Records { items })
        })
        .collect()
}

fn orders_inputs() -> Vec<Input<Orders>> {
    [10, 100]
        .into_iter()
        .map(|count| {
            let items = (0..count)
                .map(|i| Order {
                    id: 500_000 + i,
                    customer: Customer {
                        id: 9_000 + i % 50,
                        name: format!("Customer {}", i % 50),
                        address: Address {
                            street: format!("{} Main Street", i % 200),
                            city: "Springfield".to_owned(),
                            zip: format!("{:05}", 10_000 + i % 900),
                            country: "US".to_owned(),
                        },
                    },
                    items: (0..5)
                        .map(|n| LineItem {
                            sku: format!("SKU-{:06}", i * 5 + n),
                            quantity: (n % 3 + 1) as u32,
                            price_cents: 1_999 + n * 250,
                            discount_pct: (n % 2 == 0).then_some(10),
                        })
                        .collect(),
                    status: match i % 4 {
                        0 => OrderStatus::Pending,
                        1 => OrderStatus::Shipped {
                            carrier: "UPS".to_owned(),
                            tracking: format!("1Z{:016}", i),
                        },
                        2 => OrderStatus::Delivered {
                            at: BASE_TS + i as i64,
                        },
                        _ => OrderStatus::Cancelled("customer request".to_owned()),
                    },
                    total_cents: 12_345 + i * 7,
                })
                .collect();
            Input::new(count.to_string(), Orders { items })
        })
        .collect()
}

fn settings_inputs() -> Vec<Input<Settings>> {
    [100, 1000]
        .into_iter()
        .map(|count| {
            let values = (0..count)
                .map(|i| (format!("feature.flag.{i:04}"), format!("value-{i}")))
                .collect();
            Input::new(count.to_string(), Settings { values })
        })
        .collect()
}

fn series_inputs() -> Vec<Input<Series>> {
    [1000, 10_000]
        .into_iter()
        .map(|count| {
            let timestamps = (0..count).map(|i| BASE_TS + i * 15_000).collect();
            let values = (0..count).map(|i| (i as f64 * 0.1).sin() * 100.0).collect();
            Input::new(count.to_string(), Series { timestamps, values })
        })
        .collect()
}

fn blob_inputs() -> Vec<Input<Blob>> {
    [("10KB", 10 * 1024), ("1MB", 1024 * 1024)]
        .into_iter()
        .map(|(name, size)| {
            let data: Vec<u8> = (0..size).map(|i| (i * 31 % 251) as u8).collect();
            Input::new(
                name,
                Blob {
                    name: "report.bin".to_owned(),
                    content_type: "application/octet-stream".to_owned(),
                    data: Bytes::from(data),
                },
            )
        })
        .collect()
}

/// Types that only self-describing formats can store. rkyv can't archive
/// `serde_json::Value`, so they don't exist in the `rkyv_format` build.
#[cfg(not(feature = "rkyv_format"))]
mod dynamic {
    use super::*;

    #[derive(Clone, Serialize, Deserialize)]
    pub struct Meta {
        source: String,
        version: u32,
    }

    #[derive(Clone, Serialize, Deserialize)]
    #[serde(untagged)]
    pub enum EventId {
        Number(u64),
        Text(String),
    }

    #[derive(Clone, Serialize, Deserialize)]
    #[serde(tag = "type")]
    pub enum Kind {
        Click { x: i32, y: i32 },
        View { path: String },
        Purchase { amount_cents: u64, currency: String },
    }

    #[derive(Clone, Serialize, Deserialize)]
    pub struct Event {
        id: EventId,
        #[serde(flatten)]
        meta: Meta,
        kind: Kind,
        payload: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
    }

    #[derive(Clone, Serialize, Deserialize, CacheableResponse)]
    pub struct Events {
        items: Vec<Event>,
    }

    pub fn events_inputs() -> Vec<Input<Events>> {
        [10, 100]
            .into_iter()
            .map(|count| {
                let items = (0..count)
                    .map(|i| Event {
                        id: if i % 2 == 0 {
                            EventId::Number(i)
                        } else {
                            EventId::Text(format!("evt-{i}"))
                        },
                        meta: Meta {
                            source: "web".to_owned(),
                            version: 3,
                        },
                        kind: match i % 3 {
                            0 => Kind::Click {
                                x: i as i32,
                                y: -(i as i32),
                            },
                            1 => Kind::View {
                                path: format!("/products/{i}"),
                            },
                            _ => Kind::Purchase {
                                amount_cents: 4_999 + i,
                                currency: "EUR".to_owned(),
                            },
                        },
                        payload: serde_json::json!({
                            "ua": "Mozilla/5.0",
                            "ab": ["checkout-v2", format!("bucket-{}", i % 5)],
                            "mobile": i % 2 == 0,
                            "ref": null,
                        }),
                        session: (i % 4 != 0).then(|| format!("sess-{}", i / 4)),
                    })
                    .collect();
                Input::new(count.to_string(), Events { items })
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

fn moka_backend<S: Format + 'static>(format: S) -> MokaBackend<S, PassthroughCompressor> {
    MokaBackend::builder()
        .max_entries(10000)
        .value_format(format)
        .compressor(PassthroughCompressor)
        .build()
}

fn bench_key(key_num: u64) -> CacheKey {
    CacheKey::from_str("bench", &format!("key-{}", key_num))
}

async fn write_one<R, B>(backend: &B, value: &CacheValue<R::Cached>, key_num: u64)
where
    R: CacheableResponse,
    R::Cached: Cacheable,
    B: Backend + CacheBackend,
{
    let mut ctx = CacheContext::default().boxed();
    backend
        .set::<R>(&bench_key(key_num), value, &mut ctx)
        .await
        .unwrap();
}

async fn read_one<R, B>(backend: &B, key_num: u64) -> Option<CacheValue<R::Cached>>
where
    R: CacheableResponse,
    R::Cached: Cacheable,
    B: Backend + CacheBackend,
{
    let mut ctx = CacheContext::default().boxed();
    backend
        .get::<R>(&bench_key(key_num), &mut ctx)
        .await
        .unwrap()
}

fn bench_write<R, S>(
    group: &mut BenchmarkGroup<'_, WallTime>,
    runtime: &Runtime,
    group_name: &str,
    name: &str,
    input: &Input<R>,
    format: S,
) where
    R: CacheableResponse,
    R::Cached: Cacheable + Clone,
    S: Format + 'static,
{
    let size = format
        .serialize(&input.value, &CacheContext::default())
        .map(|raw| raw.len().to_string())
        .unwrap_or_else(|err| format!("error: {err}"));
    println!("size {group_name}/{name}/{}: {size}", input.param);

    let backend = moka_backend(format);
    // Built once: the timed part is `set` alone, without a copy of the input
    let value = CacheValue::new(input.value.clone(), None, None);
    group.bench_function(BenchmarkId::new(name, &input.param), |b| {
        let mut counter = 0u64;
        b.to_async(runtime).iter(|| {
            let key_num = counter % KEYS;
            counter = counter.wrapping_add(1);
            write_one::<R, _>(&backend, &value, key_num)
        });
    });
}

fn bench_read<R, S>(
    group: &mut BenchmarkGroup<'_, WallTime>,
    runtime: &Runtime,
    name: &str,
    input: &Input<R>,
    format: S,
) where
    R: CacheableResponse,
    R::Cached: Cacheable + Clone,
    S: Format + 'static,
{
    let backend = moka_backend(format);
    let value = CacheValue::new(input.value.clone(), None, None);
    runtime.block_on(async {
        for key_num in 0..KEYS {
            write_one::<R, _>(&backend, &value, key_num).await;
        }
        // A format that can't decode the input would time a miss.
        assert!(
            read_one::<R, _>(&backend, 0).await.is_some(),
            "{name} can't read back {}",
            input.param
        );
    });
    group.bench_function(BenchmarkId::new(name, &input.param), |b| {
        let mut counter = 0u64;
        b.to_async(runtime).iter(|| {
            let key_num = counter % KEYS;
            counter = counter.wrapping_add(1);
            read_one::<R, _>(&backend, key_num)
        });
    });
}

/// Which formats a group compares.
#[derive(Clone, Copy)]
#[cfg_attr(feature = "rkyv_format", allow(dead_code))]
enum Formats {
    All,
    /// JSON and MessagePack: the formats that can store every serde type.
    SelfDescribing,
}

/// rkyv rows: HTTP groups keep the 128 KB buffer hint they always had, user types use
/// the default.
#[cfg(feature = "rkyv_format")]
fn rkyv_format<R: CacheableResponse>(input: &Input<R>) -> RkyvFormat {
    if input.body_len.is_some() {
        RkyvFormat::with_buffer_hint(128 * 1024)
    } else {
        RkyvFormat::new()
    }
}

fn write_group<R>(c: &mut Criterion, group_name: &str, inputs: &[Input<R>], formats: Formats)
where
    R: CacheableResponse,
    R::Cached: Cacheable + Clone,
{
    let mut group = c.benchmark_group(group_name);
    let runtime = Runtime::new().unwrap();

    for input in inputs {
        if let Some(len) = input.body_len {
            group.throughput(Throughput::Bytes(len));
        }
        let (g, rt) = (group_name, &runtime);
        bench_write(&mut group, rt, g, "json", input, JsonFormat);
        bench_write(&mut group, rt, g, "message_pack", input, MessagePackFormat);
        if let Formats::All = formats {
            bench_write(&mut group, rt, g, "bincode", input, BincodeFormat);
            bench_write(&mut group, rt, g, "postcard", input, PostcardFormat);
            bench_write(&mut group, rt, g, "ron", input, RonFormat);
            #[cfg(feature = "rkyv_format")]
            bench_write(&mut group, rt, g, "rkyv", input, rkyv_format(input));
        }
    }

    group.finish();
}

fn read_group<R>(c: &mut Criterion, group_name: &str, inputs: &[Input<R>], formats: Formats)
where
    R: CacheableResponse,
    R::Cached: Cacheable + Clone,
{
    let mut group = c.benchmark_group(group_name);
    let runtime = Runtime::new().unwrap();

    for input in inputs {
        if let Some(len) = input.body_len {
            group.throughput(Throughput::Bytes(len));
        }
        let rt = &runtime;
        bench_read(&mut group, rt, "json", input, JsonFormat);
        bench_read(&mut group, rt, "message_pack", input, MessagePackFormat);
        if let Formats::All = formats {
            bench_read(&mut group, rt, "bincode", input, BincodeFormat);
            bench_read(&mut group, rt, "postcard", input, PostcardFormat);
            bench_read(&mut group, rt, "ron", input, RonFormat);
            #[cfg(feature = "rkyv_format")]
            bench_read(&mut group, rt, "rkyv", input, rkyv_format(input));
        }
    }

    group.finish();
}

/// Write and read groups for one kind of input.
fn groups<R>(c: &mut Criterion, name: &str, inputs: &[Input<R>], formats: Formats)
where
    R: CacheableResponse,
    R::Cached: Cacheable + Clone,
{
    write_group(c, &format!("write_{name}"), inputs, formats);
    read_group(c, &format!("read_{name}"), inputs, formats);
}

fn http_benchmarks(c: &mut Criterion) {
    let plain = plain_inputs();
    write_group(c, "write", &plain, Formats::All);
    read_group(c, "read", &plain, Formats::All);
    groups(c, "json_body", &json_inputs(), Formats::All);
    groups(c, "many_headers", &many_headers_inputs(), Formats::All);
}

fn user_type_benchmarks(c: &mut Criterion) {
    groups(c, "profile", &profile_inputs(), Formats::All);
    groups(c, "records", &records_inputs(), Formats::All);
    groups(c, "orders", &orders_inputs(), Formats::All);
    groups(c, "settings", &settings_inputs(), Formats::All);
    groups(c, "series", &series_inputs(), Formats::All);
    groups(c, "blob", &blob_inputs(), Formats::All);
    #[cfg(not(feature = "rkyv_format"))]
    groups(
        c,
        "events",
        &dynamic::events_inputs(),
        Formats::SelfDescribing,
    );
}

criterion_group!(benches, http_benchmarks, user_type_benchmarks);
criterion_main!(benches);
