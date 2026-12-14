use std::fmt;

use async_trait::async_trait;
use hitbox::{Extractor, ExtractorRejected, ExtractorRejection, KeyPart, KeyParts};
use regex::Regex;

use crate::CacheableHttpRequest;
use crate::path::{PathPattern, PathPatternError};

/// Extracts path parameters as cache key parts.
///
/// Uses a [path pattern](crate::path) or a regular expression to match the request
/// path and extract named parts of it.
///
/// A path that does not match rejects the key, and the request bypasses the cache:
/// without its parts, the key of `/orders/5` would be the key of `/orders/6`.
/// Request predicates run before the extractors, so a path predicate that turns a
/// request away keeps it from being reported as a rejected key. Give a path
/// extractor a path predicate when the config also serves other paths.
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
/// # Regular Expressions
///
/// A pattern cannot constrain a segment. [`PathConfig::regex`] takes a regular
/// expression for that: each named capture group becomes a key part. The regex is
/// searched for anywhere in the path; anchor it with `^` and `$` to match the whole
/// path.
///
/// ```
/// use hitbox_http::extractors::{self, PathConfig, PathExtractor};
/// use regex::Regex;
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .path(PathConfig::regex(Regex::new(r"^/users/(?P<user_id>\d+)$").unwrap()));
/// ```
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
    source: PathSource,
}

/// What the extractor matches the path against.
#[derive(Debug, Clone)]
pub(crate) enum PathSource {
    Pattern(PathPattern),
    Regex(Regex),
}

impl PathSource {
    /// The key parts of a path, or a rejection when the path does not match.
    fn key_parts(&self, path: &str) -> Result<Vec<KeyPart>, ExtractorRejection> {
        match self {
            PathSource::Pattern(pattern) => pattern
                .captures(path)
                .map(|captures| {
                    captures
                        .into_iter()
                        .map(|(key, value)| KeyPart::new(key, Some(value)))
                        .collect()
                })
                .ok_or_else(|| {
                    ExtractorRejection::new(
                        "path",
                        format!("the request path does not match the path pattern `{pattern}`"),
                    )
                }),
            PathSource::Regex(regex) => match regex.captures(path) {
                // A group that took no part in the match keeps its key part, without
                // a value, so the key has the same parts for each path that matches
                Some(captures) => Ok(regex
                    .capture_names()
                    .flatten()
                    .map(|name| KeyPart::new(name, captures.name(name).map(|m| m.as_str())))
                    .collect()),
                None => Err(ExtractorRejection::new(
                    "path",
                    format!(
                        "the request path does not match the path regex `{}`",
                        regex.as_str()
                    ),
                )),
            },
        }
    }
}

/// A regular expression that a path extractor cannot use: it has no named capture
/// group, so it would add no key parts and all matching paths would share a key.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::PathConfig;
/// use regex::Regex;
///
/// let error = PathConfig::try_regex(Regex::new(r"^/users/(\d+)$").unwrap()).unwrap_err();
///
/// assert_eq!(error.regex(), r"^/users/(\d+)$");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRegexError {
    regex: String,
}

impl PathRegexError {
    /// Returns the regular expression that was rejected.
    pub fn regex(&self) -> &str {
        &self.regex
    }
}

impl fmt::Display for PathRegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid path extractor regex `{}`: it has no named capture group; \
             name each part of the key, as in `(?P<id>\\d+)`",
            self.regex
        )
    }
}

impl std::error::Error for PathRegexError {}

/// Configuration for the path extractor.
///
/// Wraps a compiled [path pattern](crate::path) or a regular expression.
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
    pub(crate) source: PathSource,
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
        PathPattern::new(pattern).map(PathConfig::from)
    }

    /// Creates a path extractor configuration from a regular expression.
    ///
    /// Each named capture group becomes a key part with the name of the group. A
    /// group that takes no part in a match gives a key part without a value. Groups
    /// without a name add nothing. The regex is searched for anywhere in the path.
    ///
    /// # Panics
    ///
    /// Panics when the regex has no named capture group, which suits a regex
    /// written in the code. Use [`try_regex`](Self::try_regex) for a regex that
    /// comes from outside, such as a configuration file.
    pub fn regex(regex: Regex) -> Self {
        Self::try_regex(regex).unwrap_or_else(|error| panic!("{error}"))
    }

    /// Creates a path extractor configuration from a regular expression, rejecting
    /// one that would add no key parts.
    ///
    /// # Errors
    ///
    /// Returns [`PathRegexError`] when the regex has no named capture group.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::extractors::PathConfig;
    /// use regex::Regex;
    ///
    /// let named = Regex::new(r"^/users/(?P<user_id>\d+)$").unwrap();
    /// assert!(PathConfig::try_regex(named).is_ok());
    ///
    /// let unnamed = Regex::new(r"^/users/(\d+)$").unwrap();
    /// assert!(PathConfig::try_regex(unnamed).is_err());
    /// ```
    pub fn try_regex(regex: Regex) -> Result<Self, PathRegexError> {
        if regex.capture_names().flatten().next().is_none() {
            return Err(PathRegexError {
                regex: regex.as_str().to_owned(),
            });
        }
        Ok(PathConfig {
            source: PathSource::Regex(regex),
        })
    }
}

impl From<PathPattern> for PathConfig {
    fn from(pattern: PathPattern) -> Self {
        PathConfig {
            source: PathSource::Pattern(pattern),
        }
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
            source: config.into().source,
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

    async fn get(
        &self,
        subject: Self::Subject,
    ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
        // A path that does not match rejects before the inner extractors run, so
        // none of them reads the body for a request that bypasses the cache
        let matched_parts = match self.source.key_parts(subject.parts().uri.path()) {
            Ok(parts) => parts,
            Err(rejection) => return Err(ExtractorRejected::new(subject, rejection)),
        };
        let mut parts = self.inner.get(subject).await?;
        parts.extend(matched_parts);
        Ok(parts)
    }
}
