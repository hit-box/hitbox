//! Cache tag types for group invalidation.
//!
//! This module provides types for tagging cached entries and extracting tags:
//!
//! - [`CacheTag`] - A single cache tag for group invalidation
//! - [`CacheTags`] - Request and response tags stored with a cache entry
//! - [`TagExtractor`] - Trait for deriving tags from requests or responses
//! - [`TagAdapter`] - Adapter to reuse any [`Extractor`] as a [`TagExtractor`]
//!
//! ## Tag-Based Invalidation
//!
//! Tags allow invalidating groups of cache entries without knowing their exact keys.
//! For example, tagging all entries related to a user allows invalidating them all
//! when the user's data changes:
//!
//! ```
//! use hitbox_core::tag::CacheTag;
//!
//! let tag = CacheTag::new("user:42");
//! assert_eq!(tag.as_str(), "user:42");
//! ```
//!
//! ## Tag Extraction
//!
//! Tags can be derived from requests (known before cache read, enabling parallel
//! prefetch) or from responses (stored in the cache entry for post-read checks).
//!
//! Existing [`Extractor`] implementations can be reused as tag extractors via
//! [`TagAdapter`], which converts [`KeyPart`]s into [`CacheTag`]s.
//!
//! [`Extractor`]: crate::Extractor
//! [`KeyPart`]: crate::KeyPart

use std::sync::Arc;

use async_trait::async_trait;
use smol_str::SmolStr;

use crate::key::{CacheKey, KeyKind, KeyPart};
use crate::{Extractor, ExtractorRejected, ExtractorRejection};

/// A cache tag for group invalidation.
///
/// Tags are lightweight string identifiers associated with cache entries.
/// Invalidating a tag marks all entries with that tag as stale.
///
/// Uses [`SmolStr`] internally for small string optimization — tags up to
/// 23 bytes are stored inline without heap allocation.
///
/// # Example
///
/// ```
/// use hitbox_core::tag::CacheTag;
///
/// let tag = CacheTag::new("user:42");
/// assert_eq!(tag.as_str(), "user:42");
///
/// // Tags can be compared
/// assert_eq!(CacheTag::new("user:42"), CacheTag::new("user:42"));
/// assert_ne!(CacheTag::new("user:42"), CacheTag::new("user:43"));
/// ```
#[derive(Clone, Debug, Eq, PartialEq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CacheTag(SmolStr);

impl CacheTag {
    /// Creates a new cache tag.
    pub fn new(tag: impl Into<SmolStr>) -> Self {
        CacheTag(tag.into())
    }

    /// Returns the tag as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Converts this tag into a [`CacheKey`] for storing invalidation timestamps.
    ///
    /// Uses the given prefix as the key namespace. The tag value is stored
    /// as a key part. The key has the kind [`KeyKind::Tag`], so it never equals
    /// the key of a cached response, whatever the prefix and the parts of that key.
    pub fn to_cache_key(&self, prefix: &str) -> CacheKey {
        CacheKey::new(prefix, 0, vec![KeyPart::new("tag", Some(self.as_str()))])
            .with_kind(KeyKind::Tag)
    }
}

impl std::fmt::Display for CacheTag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl TryFrom<&KeyPart> for CacheTag {
    type Error = ExtractorRejection;

    /// Converts a [`KeyPart`] into a [`CacheTag`].
    ///
    /// Format: `"key=value"` or `"key"` (if value is `None`).
    ///
    /// # Errors
    ///
    /// A tag is text that a user types to invalidate, so a value that is not
    /// UTF-8 has no tag: the conversion returns an [`ExtractorRejection`] with the
    /// source `"tag"`.
    fn try_from(part: &KeyPart) -> Result<Self, Self::Error> {
        match part.key_value() {
            None => Ok(CacheTag::new(part.key())),
            Some(value) => match value.as_str() {
                Some(text) => Ok(CacheTag::new(format!("{}={}", part.key(), text))),
                None => Err(ExtractorRejection::new(
                    "tag",
                    format!("the value of the tag `{}` is not UTF-8", part.key()),
                )),
            },
        }
    }
}

/// Request and response tags stored with a cache entry.
///
/// Each side is `Option<Vec<CacheTag>>` so we can distinguish:
/// - `None`: tag extractor was not configured for this side
/// - `Some(vec![])`: extractor ran, produced no tags
/// - `Some(vec![...])`: extractor produced tags
///
/// This matters for forensics / drift detection — empty vs unconfigured are
/// different states. For invalidation correctness, both encodings produce
/// the same behavior.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CacheTags {
    /// Tags derived from the request at write time.
    pub request: Option<Vec<CacheTag>>,
    /// Tags derived from the response at write time.
    pub response: Option<Vec<CacheTag>>,
}

impl CacheTags {
    /// Creates empty tags (both sides `None`).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Creates `CacheTags` with both request and response tag lists.
    pub fn new(request: Vec<CacheTag>, response: Vec<CacheTag>) -> Self {
        Self {
            request: Some(request),
            response: Some(response),
        }
    }

    /// Creates `CacheTags` with only request tags configured.
    pub fn request_only(request: Vec<CacheTag>) -> Self {
        Self {
            request: Some(request),
            response: None,
        }
    }

    /// Creates `CacheTags` with only response tags configured.
    pub fn response_only(response: Vec<CacheTag>) -> Self {
        Self {
            request: None,
            response: Some(response),
        }
    }

    /// Returns true if neither side has any tag info (both `None` or empty).
    pub fn is_empty(&self) -> bool {
        self.request.as_ref().is_none_or(Vec::is_empty)
            && self.response.as_ref().is_none_or(Vec::is_empty)
    }
}

/// Trait for extracting cache tags from a subject.
///
/// Mirrors the [`Extractor`] trait: async, takes ownership of the subject,
/// and returns it alongside the extracted tags. This allows tag extractors
/// to consume request/response bodies if needed (e.g., JQ body extraction).
///
/// [`Extractor`]: crate::Extractor
///
/// # Example
///
/// ```ignore
/// use hitbox_core::ExtractorRejected;
/// use hitbox_core::tag::{CacheTag, TagExtractor};
///
/// struct UserTagExtractor;
///
/// #[async_trait::async_trait]
/// impl TagExtractor for UserTagExtractor {
///     type Subject = u64;
///
///     async fn extract_tags(
///         &self,
///         user_id: u64,
///     ) -> Result<(u64, Vec<CacheTag>), ExtractorRejected<u64>> {
///         Ok((user_id, vec![CacheTag::new(format!("user:{user_id}"))]))
///     }
/// }
/// ```
#[async_trait]
pub trait TagExtractor {
    /// The type from which tags are extracted.
    type Subject;

    /// Extract cache tags from the subject.
    ///
    /// Takes ownership of the subject and returns it alongside the tags,
    /// mirroring the [`Extractor`] ownership pattern.
    ///
    /// # Errors
    ///
    /// Returns [`ExtractorRejected`], with the subject, when the input has no
    /// correct tags. A request is then not cached, and a response is not stored:
    /// an empty tag list in its place would skip the invalidation check for the
    /// tags the input should have given. A tag extractor that wraps another one
    /// passes the error of the inner extractor on, usually with `?`.
    async fn extract_tags(
        &self,
        subject: Self::Subject,
    ) -> Result<(Self::Subject, Vec<CacheTag>), ExtractorRejected<Self::Subject>>;
}

#[async_trait]
impl<T> TagExtractor for &T
where
    T: TagExtractor + ?Sized + Sync,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn extract_tags(
        &self,
        subject: T::Subject,
    ) -> Result<(T::Subject, Vec<CacheTag>), ExtractorRejected<T::Subject>> {
        (**self).extract_tags(subject).await
    }
}

#[async_trait]
impl<T> TagExtractor for Box<T>
where
    T: TagExtractor + ?Sized + Sync,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn extract_tags(
        &self,
        subject: T::Subject,
    ) -> Result<(T::Subject, Vec<CacheTag>), ExtractorRejected<T::Subject>> {
        self.as_ref().extract_tags(subject).await
    }
}

#[async_trait]
impl<T> TagExtractor for Arc<T>
where
    T: TagExtractor + Send + Sync + ?Sized,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn extract_tags(
        &self,
        subject: T::Subject,
    ) -> Result<(T::Subject, Vec<CacheTag>), ExtractorRejected<T::Subject>> {
        self.as_ref().extract_tags(subject).await
    }
}

/// Adapter that wraps an [`Extractor`] to use it as a [`TagExtractor`].
///
/// Converts each [`KeyPart`] produced by the extractor into a [`CacheTag`]. A
/// rejection of the extractor ([`ExtractorRejected`]) is passed on unchanged, and
/// a value that is not UTF-8 rejects the tags (see
/// [`CacheTag::try_from`](CacheTag#impl-TryFrom%3C%26KeyPart%3E-for-CacheTag)).
/// An extractor can give a value another text for its tag, see
/// [`KeyParts::extend_with_tag_text`](crate::KeyParts::extend_with_tag_text).
/// This allows reusing existing extractor implementations (e.g., HTTP method,
/// path extractors) for tag-based invalidation.
///
/// # Example
///
/// ```ignore
/// use hitbox_core::tag::TagAdapter;
/// use hitbox_http::extractors::MethodExtractor;
///
/// // Reuse the HTTP method extractor as a tag extractor
/// let tag_extractor = TagAdapter::new(MethodExtractor::new(MethodConfig::new()));
/// ```
pub struct TagAdapter<E>(E);

impl<E> TagAdapter<E> {
    /// Wraps an extractor as a tag extractor.
    pub fn new(extractor: E) -> Self {
        TagAdapter(extractor)
    }
}

#[async_trait]
impl<E> TagExtractor for TagAdapter<E>
where
    E: Extractor + Send + Sync,
    E::Subject: Send,
{
    type Subject = E::Subject;

    async fn extract_tags(
        &self,
        subject: E::Subject,
    ) -> Result<(E::Subject, Vec<CacheTag>), ExtractorRejected<E::Subject>> {
        match self.0.get(subject).await?.into_tags() {
            (subject, Ok(tags)) => Ok((subject, tags)),
            (subject, Err(rejection)) => Err(ExtractorRejected::new(subject, rejection)),
        }
    }
}

/// Extension trait for converting any [`Extractor`] into a [`TagExtractor`].
///
/// This is automatically implemented for all [`Extractor`] types.
///
/// # Example
///
/// ```ignore
/// use hitbox_core::tag::ExtractorExt;
///
/// let tag_extractor = request::extractor::<Body>().path().into_tag_extractor();
/// ```
///
/// [`Extractor`]: crate::Extractor
pub trait ExtractorExt: Extractor + Sized {
    /// Wraps this extractor as a [`TagExtractor`].
    ///
    /// Each [`KeyPart`] produced by the extractor is converted
    /// into a [`CacheTag`].
    fn into_tag_extractor(self) -> TagAdapter<Self> {
        TagAdapter::new(self)
    }
}

impl<T: Extractor> ExtractorExt for T {}

/// Tag extractor that runs a sequence of inner extractors and concatenates
/// their tags.
///
/// Useful for composing multiple [`TagExtractor`]s — for example a static
/// list of literal tags plus a [`TagAdapter`] over a request `Path`/`Header`
/// extractor — into a single tag extractor that the FSM can consume.
///
/// Subjects are threaded through each inner extractor in order: each one
/// receives the subject value, may produce tags, and returns the subject
/// for the next extractor in the chain. The first rejection stops the chain and
/// is passed on.
pub struct ChainTagExtractor<S> {
    inner: Vec<Box<dyn TagExtractor<Subject = S> + Send + Sync>>,
}

impl<S> ChainTagExtractor<S> {
    /// Create a chain from an explicit vector of boxed inner tag extractors.
    pub fn new(inner: Vec<Box<dyn TagExtractor<Subject = S> + Send + Sync>>) -> Self {
        Self { inner }
    }
}

impl<S> std::fmt::Debug for ChainTagExtractor<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainTagExtractor")
            .field("count", &self.inner.len())
            .finish()
    }
}

#[async_trait]
impl<S> TagExtractor for ChainTagExtractor<S>
where
    S: Send,
{
    type Subject = S;

    async fn extract_tags(
        &self,
        mut subject: S,
    ) -> Result<(S, Vec<CacheTag>), ExtractorRejected<S>> {
        let mut tags = Vec::new();
        for ext in &self.inner {
            let (returned_subject, mut new_tags) = ext.extract_tags(subject).await?;
            subject = returned_subject;
            tags.append(&mut new_tags);
        }
        Ok((subject, tags))
    }
}

/// A no-op tag extractor that produces no tags.
///
/// Used as the default when no tag extraction is configured.
///
/// Uses `PhantomData<fn() -> S>` so that `NeutralTagExtractor<S>` is always
/// `Send + Sync`, even when `S` is not. The phantom variance is "produces S"
/// rather than "contains S" — appropriate for an extractor that never holds one.
pub struct NeutralTagExtractor<S>(std::marker::PhantomData<fn() -> S>);

impl<S> Default for NeutralTagExtractor<S> {
    fn default() -> Self {
        NeutralTagExtractor(std::marker::PhantomData)
    }
}

#[async_trait]
impl<S> TagExtractor for NeutralTagExtractor<S>
where
    S: Send,
{
    type Subject = S;

    async fn extract_tags(&self, subject: S) -> Result<(S, Vec<CacheTag>), ExtractorRejected<S>> {
        Ok((subject, Vec::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ExtractorRejection;

    /// Tag extractor that emits a fixed list of tags. Test-only — production
    /// code should use [`StaticExtractor`](crate::StaticExtractor) plus
    /// [`ExtractorExt::into_tag_extractor`].
    struct FixedTags(Vec<CacheTag>);

    #[async_trait]
    impl TagExtractor for FixedTags {
        type Subject = u32;

        async fn extract_tags(
            &self,
            subject: u32,
        ) -> Result<(u32, Vec<CacheTag>), ExtractorRejected<u32>> {
            Ok((subject, self.0.clone()))
        }
    }

    /// Tag extractor that rejects each subject: it stands for bad input.
    struct RejectingTags;

    #[async_trait]
    impl TagExtractor for RejectingTags {
        type Subject = u32;

        async fn extract_tags(
            &self,
            subject: u32,
        ) -> Result<(u32, Vec<CacheTag>), ExtractorRejected<u32>> {
            Err(ExtractorRejected::new(
                subject,
                ExtractorRejection::new("test", "bad input"),
            ))
        }
    }

    #[test]
    fn key_part_value_that_is_not_utf8_has_no_tag() {
        let tag = CacheTag::try_from(&KeyPart::new("user", Some("тенант"))).unwrap();
        assert_eq!(tag.as_str(), "user=тенант");
        assert_eq!(
            CacheTag::try_from(&KeyPart::new("flag", None::<&str>))
                .unwrap()
                .as_str(),
            "flag"
        );

        let rejection = CacheTag::try_from(&KeyPart::new("user", Some(&b"\xff"[..]))).unwrap_err();
        assert_eq!(rejection.source(), "tag");
    }

    #[tokio::test]
    async fn chain_concatenates_tags_in_order() {
        let chain = ChainTagExtractor::<u32>::new(vec![
            Box::new(FixedTags(vec![CacheTag::new("a"), CacheTag::new("b")])),
            Box::new(FixedTags(vec![CacheTag::new("c")])),
        ]);

        let (subject, tags) = chain.extract_tags(7).await.unwrap();
        assert_eq!(subject, 7);
        let strs: Vec<&str> = tags.iter().map(|t| t.as_str()).collect();
        assert_eq!(strs, vec!["a", "b", "c"]);
    }

    #[tokio::test]
    async fn empty_chain_produces_no_tags() {
        let chain: ChainTagExtractor<u32> = ChainTagExtractor::new(Vec::new());
        let (_subject, tags) = chain.extract_tags(0).await.unwrap();
        assert!(tags.is_empty());
    }

    #[tokio::test]
    async fn chain_threads_subject_through_each_link() {
        // Even a no-tag link must still pass the subject onward unchanged.
        let chain = ChainTagExtractor::<u32>::new(vec![
            Box::new(NeutralTagExtractor::<u32>::default()),
            Box::new(FixedTags(vec![CacheTag::new("only-tag")])),
        ]);

        let (subject, tags) = chain.extract_tags(99).await.unwrap();
        assert_eq!(subject, 99);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].as_str(), "only-tag");
    }

    #[tokio::test]
    async fn chain_stops_at_the_first_rejection() {
        // The tags before the rejection are dropped with it: a partial list
        // would skip the invalidation check of the missing tags
        let chain = ChainTagExtractor::<u32>::new(vec![
            Box::new(FixedTags(vec![CacheTag::new("a")])),
            Box::new(RejectingTags),
            Box::new(FixedTags(vec![CacheTag::new("b")])),
        ]);

        let (subject, rejection) = chain.extract_tags(5).await.unwrap_err().into_parts();
        assert_eq!(subject, 5);
        assert_eq!(rejection.message(), "bad input");
    }

    #[tokio::test]
    async fn wrappers_pass_the_rejection_on() {
        let by_reference: &RejectingTags = &RejectingTags;
        assert!(
            <&RejectingTags as TagExtractor>::extract_tags(&by_reference, 1)
                .await
                .is_err()
        );
        assert!(Box::new(RejectingTags).extract_tags(1).await.is_err());
        assert!(Arc::new(RejectingTags).extract_tags(1).await.is_err());
    }
}
