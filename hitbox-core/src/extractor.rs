//! Cache key extraction from requests.
//!
//! This module provides the [`Extractor`] trait for extracting data from
//! requests to build cache keys.
//!
//! ## Overview
//!
//! Extractors pull relevant data from requests (like HTTP method, path,
//! query parameters) and produce [`KeyParts`] that form the cache key.
//! Multiple extractors can be chained to build complex cache keys.
//!
//! ## Composability
//!
//! Extractors are designed to be composed. Protocol-specific crates like
//! `hitbox-http` provide extractors for common request components that
//! can be combined to create precise cache keys.
//!
//! ## Example
//!
//! ```ignore
//! use hitbox_core::{Extractor, KeyParts, KeyPart, ExtractorRejected, ExtractorRejection};
//!
//! #[derive(Debug)]
//! struct MethodExtractor;
//!
//! #[async_trait::async_trait]
//! impl Extractor for MethodExtractor {
//!     type Subject = HttpRequest;
//!
//!     async fn get(
//!         &self,
//!         request: Self::Subject,
//!     ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
//!         let method = request.method().to_string();
//!         if method.is_empty() {
//!             // No correct key exists: hand the request back with the reason
//!             let rejection = ExtractorRejection::new("method", "the request has no method");
//!             return Err(ExtractorRejected::new(request, rejection));
//!         }
//!         let mut parts = KeyParts::new(request);
//!         parts.push(KeyPart::new("method", Some(method)));
//!         Ok(parts)
//!     }
//! }
//! ```
//!
//! ## Adding parts
//!
//! An extractor adds its parts with one call: [`KeyParts::push`] for one part,
//! [`KeyParts::extend`] for any number of parts (none included). The key keeps
//! one group per call, so the parts of two extractors cannot pass for each
//! other: with a header and a query extractor, `x=json, x=xml` from the header
//! and `x=json` from the header plus `x=xml` from the query are different keys.
//! Values are bytes ([`KeyValue`](crate::KeyValue)); names are text.
//!
//! ## Wrapping another extractor
//!
//! An extractor that wraps another calls it first, then reads
//! [`KeyParts::subject`] and adds its own parts. So the extractors of a chain run
//! in the order they were added, which is also the order of their parts in the key.
//! An extractor that consumes the subject, such as one that reads a body, takes it
//! out with [`KeyParts::take_subject`] and puts it back with
//! [`KeyParts::with_subject`].
//!
//! ```ignore
//! async fn get(
//!     &self,
//!     request: Self::Subject,
//! ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
//!     let mut parts = self.inner.get(request).await?;
//!     let method = parts.subject().method().to_string();
//!     parts.push(KeyPart::new("method", Some(method)));
//!     Ok(parts)
//! }
//! ```
//!
//! ## Rejecting the input
//!
//! An extractor that cannot build a correct key returns [`ExtractorRejected`] with the
//! subject and an [`ExtractorRejection`]. The request then goes to the upstream, and the
//! cache is not read or written: a wrong key could return the response of another
//! request. A predicate says that a request should not be cached; a rejection says
//! that it cannot be.
//!
//! An extractor that wraps another passes a rejection of the inner one on with `?`
//! and does no work of its own, so the first rejection ends the chain.
//!
//! Tag extractors return the same error ([`TagExtractor`](crate::tag::TagExtractor)): a
//! request whose tags are rejected bypasses the cache, and a response whose tags are
//! rejected is not stored.

use std::borrow::Cow;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use async_trait::async_trait;

use crate::{KeyPart, KeyParts};

/// Why an extractor rejected its input.
///
/// A key or tag extractor returns it, inside [`ExtractorRejected`], for input that has
/// no correct key or tags: a query that cannot be parsed, a body that fails to read.
/// The request then goes to the upstream and the cache is not read or written.
///
/// Data that is valid but unusual (a binary body, a header value outside ASCII) is
/// not a reason to reject: such data gets a key.
///
/// # Examples
///
/// ```
/// use hitbox_core::ExtractorRejection;
///
/// let rejection = ExtractorRejection::new("query", "the query string failed to parse");
///
/// assert_eq!(rejection.source(), "query");
/// assert_eq!(rejection.to_string(), "query: the query string failed to parse");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractorRejection {
    source: &'static str,
    message: Cow<'static, str>,
}

impl ExtractorRejection {
    /// Creates a rejection.
    ///
    /// `source` names the extractor (`"query"`, `"body"`). It is a metric label, so
    /// it takes a fixed name, never a value from the request. `message` says what
    /// was wrong, for logs and traces.
    pub fn new(source: &'static str, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            source,
            message: message.into(),
        }
    }

    /// The extractor that rejected the input.
    pub fn source(&self) -> &'static str {
        self.source
    }

    /// What was wrong with the input.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ExtractorRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.source, self.message)
    }
}

/// The error of [`Extractor::get`] and of
/// [`TagExtractor::extract_tags`](crate::tag::TagExtractor::extract_tags): no key
/// parts or tags, and the subject handed back.
///
/// The subject is returned so that the request can still go to the upstream, as
/// [`PredicateResult::NoMatch`](crate::predicate::PredicateResult::NoMatch)
/// returns it for a predicate.
pub struct ExtractorRejected<S> {
    subject: S,
    rejection: ExtractorRejection,
}

impl<S> ExtractorRejected<S> {
    /// Rejects `subject`, the input of an extractor.
    pub fn new(subject: S, rejection: ExtractorRejection) -> Self {
        Self { subject, rejection }
    }

    /// Why the input was rejected.
    pub fn rejection(&self) -> &ExtractorRejection {
        &self.rejection
    }

    /// Returns the subject and the rejection.
    pub fn into_parts(self) -> (S, ExtractorRejection) {
        (self.subject, self.rejection)
    }
}

impl<S> fmt::Debug for ExtractorRejected<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExtractorRejected")
            .field("rejection", &self.rejection)
            .finish_non_exhaustive()
    }
}

impl<S> fmt::Display for ExtractorRejected<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "input rejected by the {} extractor: {}",
            self.rejection.source, self.rejection.message
        )
    }
}

impl<S> std::error::Error for ExtractorRejected<S> {}

/// Trait for extracting cache key components from a subject.
///
/// Extractors are the mechanism for building cache keys from requests.
/// They are **protocol-agnostic** - the same trait works for HTTP requests,
/// gRPC messages, or any other protocol type.
///
/// # Type Parameters
///
/// The `Subject` associated type defines what this extractor processes.
/// Typically this is a request type from which cache key components
/// are extracted.
///
/// # Ownership
///
/// The `get` method takes ownership of the subject and returns it wrapped
/// in [`KeyParts`] along with the extracted key components. This allows
/// extractors to be chained without cloning.
///
/// # Blanket Implementations
///
/// This trait is implemented for:
/// - `&T` where `T: Extractor`
/// - `Box<T>` where `T: Extractor`
/// - `Arc<T>` where `T: Extractor`
#[async_trait]
pub trait Extractor {
    /// The type from which cache key components are extracted.
    type Subject;

    /// Extract cache key components from the subject.
    ///
    /// Returns a [`KeyParts`] containing the subject and accumulated key parts.
    ///
    /// # Errors
    ///
    /// Returns [`ExtractorRejected`], with the subject, when the input has no correct
    /// key. The request is then not cached. An extractor that wraps another one
    /// passes the error of the inner extractor on, usually with `?`.
    async fn get(
        &self,
        subject: Self::Subject,
    ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>>;
}

#[async_trait]
impl<T> Extractor for &T
where
    T: Extractor + ?Sized + Sync,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn get(
        &self,
        subject: T::Subject,
    ) -> Result<KeyParts<T::Subject>, ExtractorRejected<T::Subject>> {
        // `self.get` would resolve to this impl again and never return
        (**self).get(subject).await
    }
}

#[async_trait]
impl<T> Extractor for Box<T>
where
    T: Extractor + ?Sized + Sync,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn get(
        &self,
        subject: T::Subject,
    ) -> Result<KeyParts<T::Subject>, ExtractorRejected<T::Subject>> {
        self.as_ref().get(subject).await
    }
}

#[async_trait]
impl<T> Extractor for Arc<T>
where
    T: Extractor + Send + Sync + ?Sized,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn get(
        &self,
        subject: T::Subject,
    ) -> Result<KeyParts<T::Subject>, ExtractorRejected<T::Subject>> {
        self.as_ref().get(subject).await
    }
}

/// Extractor that emits a fixed list of [`KeyPart`]s regardless of subject.
///
/// Useful for embedding constant data in cache keys — environment markers,
/// service identifiers, deployment tags — and, when wrapped via
/// [`ExtractorExt::into_tag_extractor`](crate::tag::ExtractorExt::into_tag_extractor), for
/// constant-tag invalidation namespaces.
///
/// `Subject` is a phantom slot — the extractor never inspects the subject.
/// The `PhantomData<fn() -> S>` variance keeps `StaticExtractor<S>` `Send + Sync`
/// even when `S` isn't.
///
/// # Examples
///
/// As a key extractor:
/// ```ignore
/// use hitbox_core::{Extractor, KeyPart, StaticExtractor};
///
/// let ext = StaticExtractor::<()>::new(vec![
///     KeyPart::new("env", Some("prod")),
///     KeyPart::new("region", Some("eu-west-1")),
/// ]);
/// ```
///
/// As a tag extractor (via `into_tag_extractor`):
/// ```ignore
/// use hitbox_core::{KeyPart, StaticExtractor};
/// use hitbox_core::tag::ExtractorExt;
///
/// // Each KeyPart becomes a `"key=value"` CacheTag.
/// let tag_ext = StaticExtractor::<()>::new(vec![
///     KeyPart::new("user", Some("42")),
///     KeyPart::new("region", Some("eu")),
/// ]).into_tag_extractor();
/// ```
pub struct StaticExtractor<S> {
    parts: Vec<KeyPart>,
    _phantom: PhantomData<fn() -> S>,
}

impl<S> StaticExtractor<S> {
    /// Create a static extractor that emits `parts` for every subject.
    pub fn new(parts: Vec<KeyPart>) -> Self {
        Self {
            parts,
            _phantom: PhantomData,
        }
    }
}

impl<S> Default for StaticExtractor<S> {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl<S> std::fmt::Debug for StaticExtractor<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticExtractor")
            .field("parts", &self.parts)
            .finish()
    }
}

#[async_trait]
impl<S> Extractor for StaticExtractor<S>
where
    S: Send,
{
    type Subject = S;

    async fn get(&self, subject: S) -> Result<KeyParts<S>, ExtractorRejected<S>> {
        let mut key_parts = KeyParts::new(subject);
        key_parts.extend(self.parts.iter().cloned());
        Ok(key_parts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag::{ExtractorExt, TagExtractor};

    #[tokio::test]
    async fn static_extractor_emits_configured_parts() {
        let ext = StaticExtractor::<u32>::new(vec![
            KeyPart::new("env", Some("prod")),
            KeyPart::new("region", Some("eu")),
        ]);

        let key_parts = ext.get(7).await.unwrap();
        let (subject, key) = key_parts.into_cache_key();

        assert_eq!(subject, 7);
        let parts: Vec<_> = key.parts().collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].key(), "env");
        assert_eq!(parts[0].value_str(), Some("prod"));
        assert_eq!(parts[1].key(), "region");
        assert_eq!(parts[1].value_str(), Some("eu"));
    }

    #[tokio::test]
    async fn static_extractor_default_emits_no_parts() {
        let ext = StaticExtractor::<u32>::default();
        let key_parts = ext.get(0).await.unwrap();
        let (_subject, key) = key_parts.into_cache_key();
        assert_eq!(key.parts().count(), 0);
    }

    #[tokio::test]
    async fn static_extractor_via_as_tag_yields_key_value_tags() {
        // KeyPart with Some value → CacheTag is "key=value".
        let tag_ext = StaticExtractor::<u32>::new(vec![
            KeyPart::new("user", Some("42")),
            KeyPart::new("region", Some("eu")),
        ])
        .into_tag_extractor();

        let (subject, tags) = tag_ext.extract_tags(123).await.unwrap();
        assert_eq!(subject, 123);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].as_str(), "user=42");
        assert_eq!(tags[1].as_str(), "region=eu");
    }

    /// Rejects each subject: it stands for an extractor that got bad input.
    struct Rejecting;

    #[async_trait]
    impl Extractor for Rejecting {
        type Subject = u32;

        async fn get(&self, subject: u32) -> Result<KeyParts<u32>, ExtractorRejected<u32>> {
            Err(ExtractorRejected::new(
                subject,
                ExtractorRejection::new("test", "bad input"),
            ))
        }
    }

    #[tokio::test]
    async fn rejection_hands_the_subject_back() {
        let rejected = Rejecting.get(7).await.unwrap_err();

        assert_eq!(
            rejected.to_string(),
            "input rejected by the test extractor: bad input"
        );
        let (subject, rejection) = rejected.into_parts();
        assert_eq!(subject, 7);
        assert_eq!(rejection.source(), "test");
        assert_eq!(rejection.message(), "bad input");
    }

    #[tokio::test]
    async fn rejection_passes_through_the_wrappers() {
        // The call names the impl for `&T`: a method call on the reference would
        // resolve to `Rejecting::get` and leave that impl unused
        let by_reference: &Rejecting = &Rejecting;
        assert!(
            <&Rejecting as Extractor>::get(&by_reference, 1)
                .await
                .is_err()
        );
        assert!(Box::new(Rejecting).get(1).await.is_err());
        assert!(Arc::new(Rejecting).get(1).await.is_err());
    }

    #[tokio::test]
    async fn reference_to_an_extractor_extracts_the_key() {
        let extractor = StaticExtractor::<u32>::new(vec![KeyPart::new("env", Some("prod"))]);
        let by_reference = &extractor;

        let key_parts = <&StaticExtractor<u32> as Extractor>::get(&by_reference, 7)
            .await
            .unwrap();

        let (subject, key) = key_parts.into_cache_key();
        assert_eq!(subject, 7);
        assert_eq!(key.parts().count(), 1);
    }

    #[tokio::test]
    async fn rejected_key_debug_output_leaves_the_subject_out() {
        /// A subject without `Debug`, as a request body can be.
        struct Opaque;

        let rejected = ExtractorRejected::new(Opaque, ExtractorRejection::new("test", "bad input"));

        let text = format!("{rejected:?}");
        assert!(text.contains("test"));
        assert!(text.contains("bad input"));
    }

    #[tokio::test]
    async fn rejecting_extractor_rejects_the_tags() {
        // An empty tag list in its place would skip the invalidation check of
        // the tags that the input should have given
        let rejected = Rejecting
            .into_tag_extractor()
            .extract_tags(7)
            .await
            .unwrap_err();

        let (subject, rejection) = rejected.into_parts();
        assert_eq!(subject, 7);
        assert_eq!(rejection.source(), "test");
    }
}
