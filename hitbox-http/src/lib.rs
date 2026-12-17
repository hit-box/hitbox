#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

pub mod body;
mod cache_status;
mod cacheable;
mod decimal;
pub mod extractors;
pub mod jq;
pub mod path;
pub mod predicates;
pub mod query;
/// HTTP request types and cache policy evaluation.
///
/// Contains [`CacheableHttpRequest`] — the core wrapper that pairs request
/// metadata with a [`BufferedBody`] for predicate/extractor inspection.
///
/// Also re-exports [`request::predicate()`] and [`request::extractor()`] entry points for
/// building request-side predicate and extractor chains.
pub mod request;
/// HTTP response types, cache storage, and serialization.
///
/// Contains [`CacheableHttpResponse`] for cache policy evaluation and
/// [`SerializableHttpResponse`] — the serialized form stored in cache backends.
///
/// Also re-exports [`response::predicate()`] entry point for building response predicate chains.
pub mod response;
/// Response-side cache tag extractors.
///
/// Direct [`TagExtractor`](hitbox::tag::TagExtractor) implementations over
/// [`CacheableHttpResponse`] — e.g. [`ResponseHeaderTagExtractor`]
/// for tagging cached entries by a response header such as `ETag`.
pub mod tags;

pub use body::{BufferedBody, CollectExactResult, CollectedBody, PartialBufferedBody, Remaining};
pub use cache_status::DEFAULT_CACHE_STATUS_HEADER;
pub use cacheable::CacheableSubject;
pub use request::CacheableHttpRequest;
pub use response::{CacheableHttpResponse, SerializableHttpResponse};
pub use tags::ResponseHeaderTagExtractor;
