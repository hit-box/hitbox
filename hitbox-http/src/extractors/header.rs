//! Header extraction for cache keys.
//!
//! Provides [`Header`] extractor with support for name selection, value extraction,
//! and transformation.
//!
//! # Examples
//!
//! Extract a single header:
//!
//! ```
//! use hitbox_http::extractors::{self, MethodConfig, MethodExtractor};
//! use hitbox_http::extractors::header::HeaderExtractor;
//!
//! # use bytes::Bytes;
//! # use http_body_util::Empty;
//! # use hitbox_http::extractors::{NeutralExtractor, Method, header::Header};
//! let extractor = extractors::extractor::<Empty<Bytes>>()
//!     .method(MethodConfig::new())
//!     .header("x-api-key");
//! # let _: &Header<Method<NeutralExtractor<Empty<Bytes>>>> = &extractor;
//! ```

use std::borrow::Cow;
use std::str;

use async_trait::async_trait;
use hitbox::{Extractor, ExtractorRejected, ExtractorRejection, KeyPart, KeyParts};
use http::HeaderValue;
use regex::bytes::Regex;

pub use super::transform::Transform;
use super::transform::apply_transform_chain;
use crate::CacheableHttpRequest;

/// Selects which headers to extract.
///
/// A header that repeats (`X-Format: json` and `X-Format: xml`) gives one key
/// part per value, in the order of the request.
#[derive(Debug, Clone)]
pub enum NameSelector {
    /// Match a single header by exact name.
    Exact(String),
    /// Match all headers starting with a prefix.
    ///
    /// Results are sorted by header name for deterministic cache keys.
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

/// Extracts values from header content.
#[derive(Debug, Clone)]
pub enum ValueExtractor {
    /// Use the full header value.
    Full,
    /// Extract using a regex (returns first capture group, or full match if no groups).
    ///
    /// The regex matches the bytes of the value, as the header predicate does, so
    /// a value with bytes outside ASCII can match. A Unicode class such as `.` or
    /// `\w` matches UTF-8 characters only; `(?-u:.)` matches any byte. The capture
    /// becomes key text with one character per byte, like a full value.
    ///
    /// A value that the regex does not match rejects the key: a placeholder would
    /// give every such value one key.
    Regex(Regex),
}

/// Configuration for the header extractor.
///
/// Builder with name selection, value extraction, and transform options.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::{self, MethodConfig, MethodExtractor, header::{HeaderConfig, HeaderExtractor, NameSelector}};
/// use hitbox_http::extractors::transform::Transform;
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .method(MethodConfig::new())
///     .header(HeaderConfig::name(NameSelector::exact("x-api-key")))
///     .header(HeaderConfig::name(NameSelector::exact("accept")).transform(Transform::Lowercase));
/// ```
#[derive(Debug, Clone)]
pub struct HeaderConfig {
    pub(crate) name_selector: NameSelector,
    pub(crate) value_extractor: ValueExtractor,
    pub(crate) transforms: Vec<Transform>,
}

impl HeaderConfig {
    /// Create a header configuration from explicit parts.
    ///
    /// Lets the configuration layer build a `HeaderConfig` for either the
    /// request key extractor or the response tag extractor from one resolved
    /// set of parts. For name-only configuration, use [`HeaderConfig::name`].
    pub fn new(
        name_selector: NameSelector,
        value_extractor: ValueExtractor,
        transforms: Vec<Transform>,
    ) -> Self {
        HeaderConfig {
            name_selector,
            value_extractor,
            transforms,
        }
    }

    /// Create a header extractor configuration with the given name selector.
    pub fn name(selector: NameSelector) -> Self {
        HeaderConfig {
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

    /// Select header values into [`KeyPart`]s from a header map.
    ///
    /// The single home for header reading, shared by the request key
    /// [`Header`] extractor and the response header tag extractor
    /// ([`ResponseHeaderTagExtractor`](crate::tags::ResponseHeaderTagExtractor)).
    ///
    /// - [`Exact`](NameSelector::Exact): emits one part per value of the named
    ///   header, in the order of the request. An absent header emits one part
    ///   whose value is `None`.
    /// - [`Starts`](NameSelector::Starts): emits one part per value of each
    ///   matching header, sorted by name for deterministic output. The values
    ///   of one name keep the order of the request.
    ///
    /// # Errors
    ///
    /// Returns an [`ExtractorRejection`] with the source `"header"` when a
    /// selected value does not match the [`Regex`](ValueExtractor::Regex) of the
    /// value extractor.
    pub fn select(&self, headers: &http::HeaderMap) -> Result<Vec<KeyPart>, ExtractorRejection> {
        let mut parts = Vec::new();
        match &self.name_selector {
            NameSelector::Exact(name) => {
                // Every value counts: keying only the first would give
                // `json` and `json` + `xml` one key
                let values = headers.get_all(name.as_str());
                if values.iter().next().is_none() {
                    parts.push(KeyPart::new(name.clone(), None::<&str>));
                }
                for value in values {
                    let extracted = self.extract(name, value)?;
                    parts.push(KeyPart::new(name.clone(), Some(extracted)));
                }
            }
            NameSelector::Starts(prefix) => {
                for (name, value) in headers.iter() {
                    let name = name.as_str();
                    if name.starts_with(prefix.as_str()) {
                        let extracted = self.extract(name, value)?;
                        parts.push(KeyPart::new(name, Some(extracted)));
                    }
                }
                // Sort by header name for deterministic cache keys.
                parts.sort_by(|a, b| a.key().cmp(b.key()));
            }
        }
        Ok(parts)
    }

    /// The key text of one value: the value or its capture, then the transforms.
    fn extract(&self, name: &str, value: &HeaderValue) -> Result<String, ExtractorRejection> {
        let text = match &self.value_extractor {
            ValueExtractor::Full => header_text(value.as_bytes()),
            ValueExtractor::Regex(regex) => {
                let captures = regex.captures(value.as_bytes()).ok_or_else(|| {
                    ExtractorRejection::new(
                        "header",
                        format!("a value of the header `{name}` does not match the regex of the extractor"),
                    )
                })?;
                // The first capture group if it took part in the match, otherwise
                // the whole match
                let matched = captures.get(1).or_else(|| captures.get(0));
                header_text(matched.map_or(&[][..], |m| m.as_bytes()))
            }
        };
        Ok(apply_transform_chain(text.into_owned(), &self.transforms))
    }
}

impl From<&str> for HeaderConfig {
    fn from(name: &str) -> Self {
        HeaderConfig::name(NameSelector::exact(name))
    }
}

impl From<String> for HeaderConfig {
    fn from(name: String) -> Self {
        HeaderConfig::name(NameSelector::exact(name))
    }
}

/// Extracts header values as cache key parts.
///
/// Supports flexible header selection, value extraction, and transformation.
///
/// # Key Parts Generated
///
/// For each matched header, generates a `KeyPart` with:
/// - Key: the header name
/// - Value: the extracted (and optionally transformed) value
#[derive(Debug)]
pub struct Header<E> {
    inner: E,
    config: HeaderConfig,
}

impl<E> Header<E> {
    /// Creates a header extractor with full configuration options.
    ///
    /// This constructor provides complete control over header extraction:
    /// - Select headers by exact name or prefix pattern
    /// - Extract full values or use regex capture groups
    /// - Apply transformations (hash, lowercase, uppercase)
    ///
    /// For simple exact-name extraction without transforms, use
    /// [`HeaderExtractor::header`] instead.
    pub fn new_with(
        inner: E,
        name_selector: NameSelector,
        value_extractor: ValueExtractor,
        transforms: Vec<Transform>,
    ) -> Self {
        Self {
            inner,
            config: HeaderConfig::new(name_selector, value_extractor, transforms),
        }
    }
}

/// Extension trait for adding header extraction to an extractor chain.
///
/// # For Callers
///
/// Chain this to extract HTTP header values as cache key parts. The header
/// name becomes the key part name, and the header value becomes the key part value.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Extractor`]
/// types. You don't need to implement it manually.
pub trait HeaderExtractor: Sized {
    /// Adds header extraction with the given configuration.
    ///
    /// Accepts a [`HeaderConfig`] or a string (exact header name) directly.
    fn header(self, config: impl Into<HeaderConfig>) -> Header<Self>;
}

impl<E> HeaderExtractor for E
where
    E: Extractor,
{
    fn header(self, config: impl Into<HeaderConfig>) -> Header<Self> {
        Header {
            inner: self,
            config: config.into(),
        }
    }
}

/// Text of a header value, with one character per byte.
///
/// A value of visible ASCII is returned as it is. A value may also hold the bytes
/// `0x80`-`0xFF` (`obs-text` in RFC 9110, section 5.5), whose charset is not known:
/// a recipient treats them as opaque data. Each such byte becomes the character with
/// the same code point (`U+0080`-`U+00FF`), so different values give different text
/// and no charset is assumed.
fn header_text(bytes: &[u8]) -> Cow<'_, str> {
    match str::from_utf8(bytes) {
        Ok(text) if bytes.is_ascii() => Cow::Borrowed(text),
        _ => Cow::Owned(bytes.iter().copied().map(char::from).collect()),
    }
}

#[async_trait]
impl<ReqBody, E> Extractor for Header<E>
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
        let mut extracted_parts = match self.config.select(&subject.parts().headers) {
            Ok(parts) => parts,
            Err(rejection) => return Err(ExtractorRejected::new(subject, rejection)),
        };
        let mut parts = self.inner.get(subject).await?;
        parts.append(&mut extracted_parts);
        Ok(parts)
    }
}
