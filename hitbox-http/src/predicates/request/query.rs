//! Query parameter matching predicate.
//!
//! Provides [`Query`] predicate and [`Operation`] for matching URL query parameters.

use crate::CacheableHttpRequest;
use crate::query::QueryParams;
use async_trait::async_trait;
use hitbox::predicate::{Predicate, PredicateFailed, PredicateResult};

/// Operations for matching query parameters.
///
/// # Variants
///
/// - [`Eq`](Self::Eq) — Parameter must equal a specific value
/// - [`Exist`](Self::Exist) — Parameter must be present
/// - [`Absent`](Self::Absent) — Parameter must not be present
/// - [`In`](Self::In) — Parameter value must be one of the specified values
///
/// # Repeated Parameters
///
/// A parameter that repeats (`tag=a&tag=b` or `tag[]=a&tag[]=b`) has a list of
/// values. [`Eq`](Self::Eq) and [`In`](Self::In) match when any value of the
/// list matches, while an upstream may read only the first value or the last.
///
/// If the response depends on a parameter that a predicate tests, add the
/// parameter to the cache key with a
/// [query extractor](crate::extractors::query). The key then has one part per
/// value, so `format=json&format=xml` does not get the key of `format=json`.
///
/// # Bytes
///
/// Names and values are compared as bytes, after percent-decoding:
/// `q=caf%C3%A9` equals the value `café`, and `q=%FF` is the one byte `0xFF`,
/// which equals no text value. A byte that is not UTF-8 in one parameter does
/// not change how the other parameters match.
#[derive(Debug)]
#[non_exhaustive]
pub enum Operation {
    /// Match if the parameter equals the value. Format: `(name, expected_value)`.
    Eq(String, String),
    /// Match if the parameter exists (regardless of value).
    Exist(String),
    /// Match if the parameter does not exist. `?name` and `?name=` have the parameter.
    Absent(String),
    /// Match if the parameter value is one of these values. Format: `(name, allowed_values)`.
    In(String, Vec<String>),
}

impl Operation {
    /// Creates an operation matching a query parameter with an exact value.
    pub fn eq(name: impl Into<String>, value: impl Into<String>) -> Self {
        Operation::Eq(name.into(), value.into())
    }

    /// Creates an operation matching the existence of a query parameter.
    pub fn exist(name: impl Into<String>) -> Self {
        Operation::Exist(name.into())
    }

    /// Creates an operation matching the absence of a query parameter.
    pub fn absent(name: impl Into<String>) -> Self {
        Operation::Absent(name.into())
    }

    /// Creates an operation matching a query parameter against multiple values.
    pub fn any(name: impl Into<String>, values: Vec<String>) -> Self {
        Operation::In(name.into(), values)
    }
}

impl From<&str> for Operation {
    /// Shorthand for `Operation::exist(name)`.
    fn from(name: &str) -> Self {
        Operation::exist(name)
    }
}

impl From<(&str, &str)> for Operation {
    /// Shorthand for `Operation::eq(name, value)`.
    fn from((name, value): (&str, &str)) -> Self {
        Operation::eq(name, value)
    }
}

/// A predicate that matches requests by query parameters.
///
/// Returns [`Match`](PredicateResult::Match) when the query parameter
/// satisfies the operation, [`NoMatch`](PredicateResult::NoMatch) otherwise.
///
/// # Type Parameters
///
/// * `P` - The inner predicate to chain with. Use [`request::predicate()`](super::predicate)
///   to start a new chain, then call `.query(...)`.
///
/// # Examples
///
/// ```
/// use hitbox_http::predicates::request::{self, QueryPredicate};
/// use hitbox_http::predicates::request::query::Operation;
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// // Cache only when "format" query parameter is "json"
/// let predicate = request::predicate::<Empty<Bytes>>()
///     .query(Operation::eq("format", "json"));
/// ```
#[derive(Debug)]
pub struct Query<P> {
    pub(crate) operation: Operation,
    pub(crate) inner: P,
}

/// Extension trait for adding query parameter matching to a predicate chain.
///
/// # For Callers
///
/// Chain this to match requests by their URL query parameters. Use the
/// [`Operation`] enum to specify exact matches, existence checks, or
/// set membership.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Predicate`]
/// types. You don't need to implement it manually.
pub trait QueryPredicate: Sized {
    /// Adds a query parameter match to this predicate chain.
    ///
    /// Accepts an [`Operation`], a `&str` (existence check), or
    /// `(&str, &str)` (exact match) directly.
    fn query(self, operation: impl Into<Operation>) -> Query<Self>;
}

impl<P> QueryPredicate for P
where
    P: Predicate,
{
    fn query(self, operation: impl Into<Operation>) -> Query<Self> {
        Query {
            operation: operation.into(),
            inner: self,
        }
    }
}

#[async_trait]
impl<P, ReqBody> Predicate for Query<P>
where
    ReqBody: hyper::body::Body + Send + 'static,
    ReqBody::Error: Send,
    P: Predicate<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync,
{
    type Subject = P::Subject;

    async fn check(
        &self,
        request: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        Ok(match self.inner.check(request).await? {
            PredicateResult::Match(request) => {
                // The bytes always have a reading, so a query that is not
                // UTF-8 never leaves the predicate without an answer that
                // `Not` could turn into a match
                let params = request
                    .parts()
                    .uri
                    .query()
                    .map(QueryParams::parse)
                    .unwrap_or_default();
                let matches = match &self.operation {
                    Operation::Eq(name, expected) => params
                        .get_all(name)
                        .any(|value| value == expected.as_bytes()),
                    Operation::Exist(name) => params.get_all(name).next().is_some(),
                    Operation::Absent(name) => params.get_all(name).next().is_none(),
                    Operation::In(name, expected) => params.get_all(name).any(|value| {
                        expected
                            .iter()
                            .any(|candidate| value == candidate.as_bytes())
                    }),
                };
                if matches {
                    PredicateResult::Match(request)
                } else {
                    PredicateResult::NoMatch(request)
                }
            }
            PredicateResult::NoMatch(request) => PredicateResult::NoMatch(request),
        })
    }
}
