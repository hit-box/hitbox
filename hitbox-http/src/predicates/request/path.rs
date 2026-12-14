//! Path pattern matching predicate.
//!
//! Provides [`Path`] predicate and [`Operation`] for matching request paths against
//! [path patterns](crate::path) and regular expressions.

use crate::CacheableHttpRequest;
use crate::path::{PathPattern, PathPatternError};
use async_trait::async_trait;
use hitbox::predicate::{Predicate, PredicateFailed, PredicateResult};
use regex::Regex;

/// Matching operations for request paths.
///
/// # Pattern Syntax
///
/// - `{name}` — matches a path segment
/// - `{*tail}` — matches the rest of the path
///
/// See the [`path`](crate::path) module for the details.
#[derive(Debug)]
#[non_exhaustive]
pub enum Operation {
    /// Match a path against a pattern.
    Pattern(PathPattern),
    /// Match a path against a regular expression.
    ///
    /// The regex is searched for anywhere in the path. Anchor it with `^` and `$`
    /// to match the whole path.
    Regex(Regex),
}

impl Operation {
    /// Match a path against a pattern.
    ///
    /// # Panics
    ///
    /// Panics when the pattern is malformed, which suits a pattern written in the
    /// code. Use [`try_pattern`](Self::try_pattern) for a pattern that comes from
    /// outside, such as a configuration file.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::predicates::request::path::Operation;
    ///
    /// let op = Operation::pattern("/api/users/{id}");
    /// ```
    pub fn pattern(value: impl Into<String>) -> Self {
        Self::try_pattern(value).unwrap_or_else(|error| panic!("{error}"))
    }

    /// Match a path against a pattern, rejecting a malformed one.
    ///
    /// # Errors
    ///
    /// Returns [`PathPatternError`] when the pattern is malformed.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::predicates::request::path::Operation;
    ///
    /// assert!(Operation::try_pattern("/api/users/{id}").is_ok());
    /// assert!(Operation::try_pattern("/api/users/{id").is_err());
    /// ```
    pub fn try_pattern(value: impl Into<String>) -> Result<Self, PathPatternError> {
        PathPattern::new(value).map(Operation::Pattern)
    }

    /// Match a path against a regular expression.
    ///
    /// The regex is searched for anywhere in the path. Anchor it with `^` and `$`
    /// to match the whole path.
    ///
    /// # Errors
    ///
    /// Returns an error if the regex is invalid.
    ///
    /// # Examples
    ///
    /// ```
    /// use hitbox_http::predicates::request::path::Operation;
    ///
    /// let op = Operation::regex(r"^/users/\d+$")?;
    /// # Ok::<(), regex::Error>(())
    /// ```
    pub fn regex(pattern: &str) -> Result<Self, regex::Error> {
        Regex::new(pattern).map(Operation::Regex)
    }

    fn is_match(&self, path: &str) -> bool {
        match self {
            Operation::Pattern(pattern) => pattern.is_match(path),
            Operation::Regex(regex) => regex.is_match(path),
        }
    }
}

impl From<PathPattern> for Operation {
    fn from(pattern: PathPattern) -> Self {
        Operation::Pattern(pattern)
    }
}

impl From<Regex> for Operation {
    fn from(regex: Regex) -> Self {
        Operation::Regex(regex)
    }
}

impl From<&str> for Operation {
    /// Shorthand for [`Operation::pattern`], with the same panic on a malformed
    /// pattern.
    fn from(pattern: &str) -> Self {
        Operation::pattern(pattern)
    }
}

impl From<String> for Operation {
    /// Shorthand for [`Operation::pattern`], with the same panic on a malformed
    /// pattern.
    fn from(pattern: String) -> Self {
        Operation::pattern(pattern)
    }
}

/// A predicate that matches requests by path pattern.
///
/// Returns [`Cacheable`](PredicateResult::Cacheable) when the request path
/// matches the pattern, [`NonCacheable`](PredicateResult::NonCacheable) otherwise.
///
/// # Type Parameters
///
/// * `P` - The inner predicate to chain with. Use [`request::predicate()`](super::predicate)
///   to start a new chain, then call `.path(...)`.
///
/// # Examples
///
/// ```
/// use hitbox_http::predicates::request::{self, PathPredicate};
/// use hitbox_http::predicates::request::path::Operation;
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// // Match requests to /api/users/{id}
/// let predicate = request::predicate::<Empty<Bytes>>()
///     .path(Operation::pattern("/api/users/{id}"));
/// ```
#[derive(Debug)]
pub struct Path<P> {
    pub(crate) operation: Operation,
    pub(crate) inner: P,
}

/// Extension trait for adding path matching to a predicate chain.
///
/// # For Callers
///
/// Chain this to match requests by their URL path. The path is matched
/// against a [path pattern](crate::path) supporting dynamic segments like `{id}`
/// and wildcards like `{*tail}`, or against a regular expression.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Predicate`]
/// types. You don't need to implement it manually.
pub trait PathPredicate: Sized {
    /// Adds a path pattern match to this predicate chain.
    ///
    /// Accepts an [`Operation`] or a string pattern directly.
    fn path(self, operation: impl Into<Operation>) -> Path<Self>;
}

impl<P> PathPredicate for P
where
    P: Predicate,
{
    fn path(self, operation: impl Into<Operation>) -> Path<Self> {
        Path {
            operation: operation.into(),
            inner: self,
        }
    }
}

#[async_trait]
impl<P, ReqBody> Predicate for Path<P>
where
    P: Predicate<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync,
    ReqBody: hyper::body::Body + Send + 'static,
    ReqBody::Error: Send,
{
    type Subject = P::Subject;

    async fn check(
        &self,
        request: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        Ok(match self.inner.check(request).await? {
            PredicateResult::Cacheable(request) => {
                if self.operation.is_match(request.parts().uri.path()) {
                    PredicateResult::Cacheable(request)
                } else {
                    PredicateResult::NonCacheable(request)
                }
            }
            PredicateResult::NonCacheable(request) => PredicateResult::NonCacheable(request),
        })
    }
}
