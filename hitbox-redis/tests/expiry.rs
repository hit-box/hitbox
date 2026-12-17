//! Expiry and replacement of entries, checked against a real Redis server.

use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, TimeDelta, Utc};
use hitbox_backend::{Backend, CacheKeyFormat};
use hitbox_core::tag::{CacheTag, CacheTags};
use hitbox_core::{CacheKey, CacheValue, Raw};
use hitbox_redis::{ConnectionMode, RedisBackend};
use redis::aio::MultiplexedConnection;
use redis::{AsyncCommands, Client};
use testcontainers::{ContainerAsync, runners::AsyncRunner};
use testcontainers_modules::redis::{REDIS_PORT, Redis};
use tokio::time::sleep;

/// What `PTTL` returns for a key without a timeout, and for a missing key.
const NO_TIMEOUT: i64 = -1;
const MISSING: i64 = -2;

struct Server {
    backend: RedisBackend,
    connection: MultiplexedConnection,
    _container: ContainerAsync<Redis>,
}

impl Server {
    async fn start() -> Self {
        let container = Redis::default().start().await.unwrap();
        let host = container.get_host().await.unwrap();
        let port = container.get_host_port_ipv4(REDIS_PORT).await.unwrap();
        let url = format!("redis://{host}:{port}");
        let connection = Client::open(url.as_str())
            .unwrap()
            .get_multiplexed_async_connection()
            .await
            .unwrap();
        let backend = RedisBackend::builder()
            .connection(ConnectionMode::single(url))
            .build()
            .unwrap();
        // The backend connects on first use: keep that out of the short lifetimes
        backend.read(&key("connect")).await.unwrap();
        Self {
            backend,
            connection,
            _container: container,
        }
    }

    async fn write(&self, key: &CacheKey, value: CacheValue<Raw>) {
        self.backend.write(key, value).await.unwrap();
    }

    async fn read(&self, key: &CacheKey) -> Option<CacheValue<Raw>> {
        self.backend.read(key).await.unwrap()
    }

    /// The timeout of the key on the server, in milliseconds.
    async fn pttl(&self, key: &CacheKey) -> i64 {
        self.connection.clone().pttl(stored(key)).await.unwrap()
    }

    /// The names of the hash fields of the entry, sorted.
    async fn fields(&self, key: &CacheKey) -> Vec<String> {
        let mut fields: Vec<String> = self.connection.clone().hkeys(stored(key)).await.unwrap();
        fields.sort();
        fields
    }
}

fn stored(key: &CacheKey) -> Vec<u8> {
    CacheKeyFormat::Bitcode.serialize(key).unwrap()
}

fn key(name: &str) -> CacheKey {
    CacheKey::from_str("expiry", name)
}

fn value(data: &'static str, expire: Option<DateTime<Utc>>) -> CacheValue<Raw> {
    CacheValue::new(Bytes::from_static(data.as_bytes()), expire, None)
}

fn in_millis(millis: i64) -> DateTime<Utc> {
    Utc::now() + TimeDelta::milliseconds(millis)
}

#[tokio::test]
async fn short_lifetimes_expire() {
    let server = Server::start().await;

    for millis in [500, 1_000, 1_750] {
        let key = key(&millis.to_string());
        let expire = in_millis(millis);
        // Part of the lifetime is always gone when the backend writes the entry
        sleep(Duration::from_millis(2)).await;
        server.write(&key, value("short", Some(expire))).await;

        let pttl = server.pttl(&key).await;
        assert!(
            pttl > millis - 400 && pttl <= millis,
            "{millis} ms: PTTL is {pttl}"
        );
        let read = server.read(&key).await.expect("the entry is alive");
        assert_eq!(
            read.expire().map(|at| at.timestamp_millis()),
            Some(expire.timestamp_millis()),
            "{millis} ms"
        );
    }

    sleep(Duration::from_millis(1_800)).await;
    for millis in [500, 1_000, 1_750] {
        let key = key(&millis.to_string());
        assert_eq!(server.read(&key).await, None, "{millis} ms");
        assert_eq!(server.pttl(&key).await, MISSING, "{millis} ms");
    }
}

#[tokio::test]
async fn an_expired_value_removes_the_entry() {
    let server = Server::start().await;
    let key = key("expired");

    server.write(&key, value("old", None)).await;
    server.write(&key, value("new", Some(in_millis(-1)))).await;

    assert_eq!(server.read(&key).await, None);
    assert_eq!(server.pttl(&key).await, MISSING);
}

#[tokio::test]
async fn a_write_replaces_the_complete_entry() {
    let server = Server::start().await;
    let key = key("replace");

    let tags = CacheTags::response_only(vec![CacheTag::new("etag=v1")]);
    let full = CacheValue::new(
        Bytes::from_static(b"old"),
        Some(in_millis(20_000)),
        Some(in_millis(10_000)),
    )
    .with_tags(tags);
    server.write(&key, full).await;
    assert_eq!(server.fields(&key).await, ["c", "d", "e", "s", "t"]);

    server.write(&key, value("new", None)).await;

    let read = server.read(&key).await.expect("the new entry");
    assert_eq!(read.data(), &Bytes::from_static(b"new"));
    assert_eq!(read.expire(), None);
    assert_eq!(read.stale(), None);
    assert_eq!(read.tags(), None);
    assert_eq!(server.fields(&key).await, ["c", "d"]);
    assert_eq!(server.pttl(&key).await, NO_TIMEOUT);
}

/// The stored time decides, not the timeout of the key: the clock of the server or a
/// `PERSIST` must not bring an expired entry back.
#[tokio::test]
async fn an_expired_entry_without_a_timeout_is_a_miss() {
    let server = Server::start().await;
    let key = key("persist");

    server.write(&key, value("v", Some(in_millis(600)))).await;
    let _: bool = server
        .connection
        .clone()
        .persist(stored(&key))
        .await
        .unwrap();
    sleep(Duration::from_millis(650)).await;

    assert_eq!(server.pttl(&key).await, NO_TIMEOUT);
    assert_eq!(server.read(&key).await, None);
}
