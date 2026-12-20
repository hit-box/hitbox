//! Query parameter extraction for cache keys.
//!
//! Provides [`Query`] extractor with support for name selection, value extraction,
//! and transformation.
//!
//! # Examples
//!
//! Extract pagination parameters:
//!
//! ```
//! use hitbox_http::extractors::{self, MethodConfig, MethodExtractor};
//! use hitbox_http::extractors::query::QueryExtractor;
//!
//! # use bytes::Bytes;
//! # use http_body_util::Empty;
//! # use hitbox_http::extractors::{NeutralExtractor, Method, query::Query};
//! let extractor = extractors::extractor::<Empty<Bytes>>()
//!     .method(MethodConfig::new())
//!     .query("page")
//!     .query("limit");
//! # let _: &Query<Query<Method<NeutralExtractor<Empty<Bytes>>>>> = &extractor;
//! ```

use std::str;

use async_trait::async_trait;
use hitbox::{Extractor, ExtractorRejected, ExtractorRejection, KeyPart, KeyParts, KeyValue};
use regex::bytes::Regex;

pub use super::transform::Transform;
use super::transform::apply_transform_chain;
use crate::CacheableHttpRequest;
use crate::query::QueryParams;

/// Selects which query parameters to extract.
///
/// A selector is compared with the name of a parameter as the
/// [query parser](crate::query) reads it, without the `[]` list suffix: the
/// name `tags` selects the list `tags[]=a&tags[]=b`, and the name `tags[]`
/// does not.
#[derive(Debug, Clone)]
pub enum NameSelector {
    /// Match a single parameter by exact name.
    Exact(String),
    /// Match all parameters starting with a prefix.
    ///
    /// Results are sorted by parameter name for deterministic cache keys.
    ///
    /// The prefix `page[` selects `page[number]` and `page[size]`. It does not
    /// select the list `page[]=1`, because the name of that list is `page`.
    Starts(String),
}

impl NameSelector {
    /// Select by exact name.
    pub fn exact(name: impl Into<String>) -> Self {
        NameSelector::Exact(name.into())
    }

    /// Select by name prefix.
    pub fn starts(prefix: impl Into<String>) -> Self {
        NameSelector::Starts(prefix.into())
    }
}

/// Extracts values from query parameter content.
#[derive(Debug, Clone)]
pub enum ValueExtractor {
    /// Use the full parameter value.
    Full,
    /// Extract using regex (returns first capture group, or full match if no groups).
    ///
    /// The regex matches the bytes of the decoded value; a Unicode class such as
    /// `.` matches UTF-8 characters only, and `(?-u:.)` matches any byte.
    ///
    /// A selected value that the regex does not match rejects the key: dropping
    /// it would give `?v=v1` and `?v=v1&v=beta` one key.
    Regex(Regex),
}

/// Configuration for the query extractor.
///
/// Builder with name selection, value extraction, and transform options.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::{self, MethodConfig, MethodExtractor, query::{QueryConfig, QueryExtractor, NameSelector}};
/// use hitbox_http::extractors::transform::Transform;
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .method(MethodConfig::new())
///     .query(QueryConfig::name(NameSelector::exact("page")))
///     .query(QueryConfig::name(NameSelector::exact("search")).transform(Transform::Hash));
/// ```
#[derive(Debug, Clone)]
pub struct QueryConfig {
    pub(crate) name_selector: NameSelector,
    pub(crate) value_extractor: ValueExtractor,
    pub(crate) transforms: Vec<Transform>,
}

impl QueryConfig {
    /// Create a query extractor configuration with the given name selector.
    pub fn name(selector: NameSelector) -> Self {
        QueryConfig {
            name_selector: selector,
            value_extractor: ValueExtractor::Full,
            transforms: Vec::new(),
        }
    }

    /// Set value extraction strategy.
    pub fn value(mut self, extractor: ValueExtractor) -> Self {
        self.value_extractor = extractor;
        self
    }

    /// Add a transform to the chain.
    pub fn transform(mut self, t: Transform) -> Self {
        self.transforms.push(t);
        self
    }
}

impl From<&str> for QueryConfig {
    fn from(name: &str) -> Self {
        QueryConfig::name(NameSelector::exact(name))
    }
}

impl From<String> for QueryConfig {
    fn from(name: String) -> Self {
        QueryConfig::name(NameSelector::exact(name))
    }
}

/// Extracts query parameters as cache key parts.
///
/// Supports flexible parameter selection, value extraction, and transformation.
/// A parameter that repeats (`color=red&color=blue` or `color[]=red&color[]=blue`)
/// gives one key part per value, in the order of the query. A nested parameter
/// is selected by its full name, for example `filter[status]`. See
/// [`query`](crate::query) for the syntax.
///
/// # Key Parts Generated
///
/// For each matched parameter, generates a `KeyPart` with:
/// - Key: the parameter name
/// - Value: the extracted (and optionally transformed) value
///
/// # Values Are Bytes
///
/// A value is keyed as its bytes after percent-decoding, so `q=%FF` and
/// `q=%FE` get different keys.
///
/// # Rejection
///
/// The extractor rejects the cache key, with the source `"query"`, when the
/// name of a selected parameter is not UTF-8 after percent-decoding (names are
/// text), or when a selected value does not match the regex of the value
/// extractor. The request is then not cached. Parameters that are not selected
/// do not matter, and a request without a query string is not rejected.
///
/// # Performance
///
/// - Each query extractor in a chain parses the query string into a list of
///   pairs
/// - When using [`NameSelector::Starts`], results are sorted by name for
///   deterministic cache keys (O(n log n) where n is matched parameters)
/// - Regex extraction ([`ValueExtractor::Regex`]) compiles the pattern once
///   at construction time
#[derive(Debug)]
pub struct Query<E> {
    inner: E,
    name_selector: NameSelector,
    value_extractor: ValueExtractor,
    transforms: Vec<Transform>,
}

impl<E> Query<E> {
    /// Creates a query parameter extractor with full configuration options.
    ///
    /// This constructor provides complete control over query extraction:
    /// - Select parameters by exact name or prefix pattern
    /// - Extract full values or use regex capture groups
    /// - Apply transformations (hash, lowercase, uppercase)
    ///
    /// For simple exact-name extraction without transforms, use
    /// [`QueryExtractor::query`] instead.
    pub fn new_with(
        inner: E,
        name_selector: NameSelector,
        value_extractor: ValueExtractor,
        transforms: Vec<Transform>,
    ) -> Self {
        Self {
            inner,
            name_selector,
            value_extractor,
            transforms,
        }
    }
}

/// Extension trait for adding query parameter extraction to an extractor chain.
///
/// # For Callers
///
/// Chain this to extract URL query parameters as cache key parts. Each
/// extracted parameter becomes a key part with the parameter name and value.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Extractor`]
/// types. You don't need to implement it manually.
pub trait QueryExtractor: Sized {
    /// Adds query parameter extraction with the given configuration.
    ///
    /// Accepts a [`QueryConfig`] or a string (exact parameter name) directly.
    fn query(self, config: impl Into<QueryConfig>) -> Query<Self>;
}

impl<E> QueryExtractor for E
where
    E: Extractor,
{
    fn query(self, config: impl Into<QueryConfig>) -> Query<Self> {
        let config = config.into();
        Query {
            inner: self,
            name_selector: config.name_selector,
            value_extractor: config.value_extractor,
            transforms: config.transforms,
        }
    }
}

/// Extract value using the value extractor.
fn extract_value(value: &[u8], extractor: &ValueExtractor) -> Option<KeyValue> {
    match extractor {
        ValueExtractor::Full => Some(KeyValue::from(value)),
        ValueExtractor::Regex(regex) => regex
            .captures(value)
            .and_then(|caps| caps.get(1).or_else(|| caps.get(0)))
            .map(|m| KeyValue::from(m.as_bytes())),
    }
}

impl<E> Query<E> {
    /// The key parts of the selected parameters of a query string.
    fn select(&self, query: Option<&str>) -> Result<Vec<KeyPart>, ExtractorRejection> {
        let params = query.map(QueryParams::parse).unwrap_or_default();

        let selected: Vec<(&[u8], &[u8])> = match &self.name_selector {
            NameSelector::Exact(name) => params
                .iter()
                .filter(|(candidate, _)| *candidate == name.as_bytes())
                .collect(),
            NameSelector::Starts(prefix) => {
                let mut selected: Vec<(&[u8], &[u8])> = params
                    .iter()
                    .filter(|(candidate, _)| candidate.starts_with(prefix.as_bytes()))
                    .collect();
                // Sorted by name for deterministic cache keys. The sort is
                // stable, so the values of one name keep the order of the query
                selected.sort_by(|a, b| a.0.cmp(b.0));
                selected
            }
        };

        let mut extracted_parts = Vec::with_capacity(selected.len());
        for (name, value) in selected {
            // Values keep their bytes; names are text, and a name that is not
            // UTF-8 has no exact text
            let Ok(name) = str::from_utf8(name) else {
                return Err(ExtractorRejection::new(
                    "query",
                    "a selected query parameter name is not UTF-8 after percent-decoding",
                ));
            };
            // Dropping a value that the regex does not match would give
            // `v=v1` and `v=v1&v=beta` one key
            let Some(extracted) = extract_value(value, &self.value_extractor) else {
                return Err(ExtractorRejection::new(
                    "query",
                    format!(
                        "a value of the query parameter `{name}` does not match the regex of the extractor"
                    ),
                ));
            };
            let extracted = apply_transform_chain(extracted, &self.transforms);
            extracted_parts.push(KeyPart::new(name, Some(extracted)));
        }

        Ok(extracted_parts)
    }
}

#[async_trait]
impl<ReqBody, E> Extractor for Query<E>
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
        let mut parts = self.inner.get(subject).await?;
        match self.select(parts.subject().parts().uri.query()) {
            Ok(extracted_parts) => {
                parts.extend(extracted_parts);
                Ok(parts)
            }
            Err(rejection) => Err(ExtractorRejected::new(parts.take_subject().0, rejection)),
        }
    }
}
