use async_trait::async_trait;
use hitbox::{Extractor, KeyPart, KeyParts};

use crate::CacheableHttpRequest;
use crate::path::{PathPattern, PathPatternError};

/// Extracts path parameters as cache key parts.
///
/// Uses [path patterns](crate::path) to match and extract named segments from the
/// request path. A path that does not match the pattern adds no key parts.
///
/// # Type Parameters
///
/// * `E` - The inner extractor to chain with. Use [`extractors::extractor()`](super::extractor)
///   to start a new chain, then call `.path(...)`.
///
/// # Pattern Syntax
///
/// - `{name}` — captures a path segment (characters until `/`)
/// - `{*tail}` — captures the rest of the path (e.g., `/blob/{*path}` matches `/blob/a/b/c`)
///
/// See the [`path`](crate::path) module for the details.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::{self, MethodConfig, MethodExtractor, PathExtractor};
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// # use hitbox_http::extractors::{NeutralExtractor, Method, Path};
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .method(MethodConfig::new())
///     .path("/users/{user_id}/posts/{post_id}");
/// # let _: &Path<Method<NeutralExtractor<Empty<Bytes>>>> = &extractor;
/// ```
///
/// # Key Parts Generated
///
/// For path `/users/42/posts/123` with pattern `/users/{user_id}/posts/{post_id}`:
/// - `KeyPart { key: "user_id", value: Some("42") }`
/// - `KeyPart { key: "post_id", value: Some("123") }`
///
/// # Format Examples
///
/// | Request Path | Pattern | Generated Key Parts |
/// |--------------|---------|---------------------|
/// | `/users/42` | `/users/{id}` | `id=42` |
/// | `/api/v2/items` | `/api/{version}/items` | `version=v2` |
/// | `/files/docs/report.pdf` | `/files/{*path}` | `path=docs/report.pdf` |
/// | `/orders/123/items/456` | `/orders/{order_id}/items/{item_id}` | `order_id=123&item_id=456` |
#[derive(Debug)]
pub struct Path<E> {
    inner: E,
    pattern: PathPattern,
}

/// Configuration for the path extractor.
///
/// Wraps a compiled [path pattern](crate::path).
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::{self, PathConfig, PathExtractor};
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .path(PathConfig::pattern("/users/{user_id}/posts/{post_id}"));
/// ```
#[derive(Debug, Clone)]
pub struct PathConfig {
    pub(crate) pattern: PathPattern,
}

impl PathConfig {
    /// Creates a path extractor configuration with the given pattern.
    ///
    /// See [`Path`] for pattern syntax documentation.
    ///
    /// # Panics
    ///
    /// Panics when the pattern is malformed, which suits a pattern written in the
    /// code. Use [`try_pattern`](Self::try_pattern) for a pattern that comes from
    /// outside, such as a configuration file.
    pub fn pattern(pattern: impl Into<String>) -> Self {
        Self::try_pattern(pattern).unwrap_or_else(|error| panic!("{error}"))
    }

    /// Creates a path extractor configuration, rejecting a malformed pattern.
    ///
    /// # Errors
    ///
    /// Returns [`PathPatternError`] when the pattern is malformed.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::extractors::PathConfig;
    ///
    /// assert!(PathConfig::try_pattern("/users/{user_id}").is_ok());
    /// assert!(PathConfig::try_pattern("/users/{user_id").is_err());
    /// ```
    pub fn try_pattern(pattern: impl Into<String>) -> Result<Self, PathPatternError> {
        PathPattern::new(pattern).map(|pattern| PathConfig { pattern })
    }
}

impl From<PathPattern> for PathConfig {
    fn from(pattern: PathPattern) -> Self {
        PathConfig { pattern }
    }
}

impl From<&str> for PathConfig {
    /// Shorthand for [`PathConfig::pattern`], with the same panic on a malformed
    /// pattern.
    fn from(pattern: &str) -> Self {
        PathConfig::pattern(pattern)
    }
}

impl From<String> for PathConfig {
    /// Shorthand for [`PathConfig::pattern`], with the same panic on a malformed
    /// pattern.
    fn from(pattern: String) -> Self {
        PathConfig::pattern(pattern)
    }
}

impl From<&String> for PathConfig {
    /// Shorthand for [`PathConfig::pattern`], with the same panic on a malformed
    /// pattern.
    fn from(pattern: &String) -> Self {
        PathConfig::pattern(pattern.as_str())
    }
}

/// Extension trait for adding path extraction to an extractor chain.
///
/// # For Callers
///
/// Chain this to extract named segments from the request path. Each captured
/// segment becomes a cache key part. Use patterns like `/users/{user_id}` to
/// capture dynamic path segments.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Extractor`]
/// types. You don't need to implement it manually.
pub trait PathExtractor: Sized {
    /// Adds path parameter extraction with the given configuration.
    ///
    /// Accepts a [`PathConfig`] or a string pattern directly.
    ///
    /// See [`Path`] for pattern syntax documentation.
    fn path(self, config: impl Into<PathConfig>) -> Path<Self>;
}

impl<E> PathExtractor for E
where
    E: Extractor,
{
    fn path(self, config: impl Into<PathConfig>) -> Path<Self> {
        Path {
            inner: self,
            pattern: config.into().pattern,
        }
    }
}

#[async_trait]
impl<ReqBody, E> Extractor for Path<E>
where
    ReqBody: hyper::body::Body + Send + 'static,
    ReqBody::Error: Send,
    E: Extractor<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync,
{
    type Subject = E::Subject;

    async fn get(&self, subject: Self::Subject) -> KeyParts<Self::Subject> {
        let mut matched_parts = self
            .pattern
            .captures(subject.parts().uri.path())
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| KeyPart::new(key, Some(value)))
            .collect::<Vec<_>>();
        let mut parts = self.inner.get(subject).await;
        parts.append(&mut matched_parts);
        parts
    }
}
