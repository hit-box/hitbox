//! Body content extraction for cache keys.
//!
//! Provides [`Body`] extractor with support for hashing, jq (JSON) queries,
//! and regular expression matching.
//!
//! # Extraction Modes
//!
//! - **Hash**: Full SHA256 hash of the entire body (64 hex characters)
//! - **Jq**: Extract values from JSON bodies using jq expressions. A value is
//!   keyed as its JSON text, so a string is quoted (`"US"`) and values of
//!   different JSON types never share a key; a `null` gives a part without a
//!   value. In a tag, a string has no quotes (`country=US`)
//! - **Regex**: Extract values using regular expression capture groups
//!
//! # Performance
//!
//! All modes buffer the body into memory. For large bodies, consider
//! using hash mode to minimize cache key size.

use std::collections::HashMap;
use std::fmt::Debug;

use async_trait::async_trait;
use hitbox::{Extractor, ExtractorRejected, ExtractorRejection, KeyPart, KeyParts, KeyValue};
use hyper::body::Body as HttpBody;
use jaq_json::Val;
use regex::bytes::Regex;
use tracing::warn;

pub use super::transform::Transform;
use super::transform::{apply_transform_chain, hash_bytes};
use crate::CacheableHttpRequest;
use crate::jq::{self, ParsedBody};
pub use crate::jq::{JqExpression, JqExpressionError};

/// Body extraction mode for generating cache key parts.
///
/// # Variants
///
/// - [`Hash`](Self::Hash): SHA256 hash of entire body
/// - [`Jq`](Self::Jq): Extract from JSON using jq expressions
/// - [`Regex`](Self::Regex): Extract using regular expression captures
#[derive(Debug, Clone)]
pub enum BodyExtraction {
    /// Hash the entire body using SHA256 (full 64 hex characters).
    Hash,
    /// Extract values from JSON body using a jq expression.
    Jq(JqExpression),
    /// Extract values using regular expression captures.
    Regex(RegexExtraction),
}

/// Configuration for regex-based body extraction.
///
/// Extracts values using regular expression captures. Supports both named
/// and unnamed capture groups, with optional transformations.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::body::{RegexExtraction, Transforms};
/// use regex::bytes::Regex;
///
/// // Extract order ID from body
/// let extraction = RegexExtraction {
///     regex: Regex::new(r#""order_id":\s*"(\w+)""#).unwrap(),
///     key: Some("order_id".to_string()),
///     global: false,
///     transforms: Transforms::None,
/// };
/// ```
#[derive(Debug, Clone)]
pub struct RegexExtraction {
    /// The regular expression pattern. It matches the bytes of the body, so a
    /// body that is not UTF-8 can match; a Unicode class such as `.` matches
    /// UTF-8 characters only, and `(?-u:.)` matches any byte.
    pub regex: Regex,
    /// Key name for unnamed captures. Defaults to `"body"` if `None`.
    pub key: Option<String>,
    /// If `true`, extract all matches; if `false`, extract first match only.
    pub global: bool,
    /// Transformations to apply to captured values.
    pub transforms: Transforms,
}

/// Transformations to apply to extracted values.
///
/// Apply hash, lowercase, or other transforms to captured values
/// before using them in cache keys.
///
/// Use [`Transforms::builder()`] for ergonomic construction:
///
/// ```
/// use hitbox_http::extractors::body::Transforms;
/// use hitbox_http::extractors::transform::Transform;
///
/// let t: Transforms = Transforms::builder()
///     .full(Transform::Hash)
///     .full(Transform::Truncate(16))
///     .into();
/// ```
#[derive(Debug, Clone, Default)]
pub enum Transforms {
    /// No transformations applied.
    #[default]
    None,
    /// Apply transforms to all captured values.
    FullBody(Vec<Transform>),
    /// Apply different transforms per capture group name.
    PerKey(HashMap<String, Vec<Transform>>),
}

impl Transforms {
    /// Create a [`TransformBuilder`] for ergonomic construction.
    pub fn builder() -> TransformBuilder<BuilderEmpty> {
        TransformBuilder {
            state: BuilderEmpty,
        }
    }
}

/// Builder for [`Transforms`], created via [`Transforms::builder()`].
///
/// Uses typestate to enforce at compile time that `.full()` and `.key()`
/// cannot be mixed.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::body::Transforms;
/// use hitbox_http::extractors::transform::Transform;
///
/// // Full-body transform chain
/// let transforms = Transforms::builder()
///     .full(Transform::Hash)
///     .full(Transform::Truncate(16));
///
/// // Per-key transforms
/// let transforms = Transforms::builder()
///     .key("token", Transform::Hash)
///     .key("name", Transform::Lowercase);
/// ```
#[derive(Debug, Clone)]
pub struct TransformBuilder<S> {
    state: S,
}

/// Initial state: no transforms added yet.
#[derive(Debug, Clone)]
pub struct BuilderEmpty;

/// State after adding full-body transforms.
#[derive(Debug, Clone)]
pub struct BuilderFull(Vec<Transform>);

/// State after adding per-key transforms.
#[derive(Debug, Clone)]
pub struct BuilderPerKey(HashMap<String, Vec<Transform>>);

impl TransformBuilder<BuilderEmpty> {
    /// Add a transform applied to all captured values.
    ///
    /// Transitions to full-body mode. Only `.full()` can be called after this.
    pub fn full(self, t: Transform) -> TransformBuilder<BuilderFull> {
        TransformBuilder {
            state: BuilderFull(vec![t]),
        }
    }

    /// Add a transform for a specific capture group by name.
    ///
    /// Transitions to per-key mode. Only `.key()` can be called after this.
    pub fn key(self, name: impl Into<String>, t: Transform) -> TransformBuilder<BuilderPerKey> {
        let mut map = HashMap::new();
        map.insert(name.into(), vec![t]);
        TransformBuilder {
            state: BuilderPerKey(map),
        }
    }
}

impl TransformBuilder<BuilderFull> {
    /// Add another transform to the full-body chain.
    pub fn full(mut self, t: Transform) -> Self {
        self.state.0.push(t);
        self
    }
}

impl TransformBuilder<BuilderPerKey> {
    /// Add a transform for a specific capture group by name.
    ///
    /// Multiple calls for the same key chain transforms in order.
    pub fn key(mut self, name: impl Into<String>, t: Transform) -> Self {
        self.state.0.entry(name.into()).or_default().push(t);
        self
    }
}

impl From<TransformBuilder<BuilderEmpty>> for Transforms {
    fn from(_: TransformBuilder<BuilderEmpty>) -> Self {
        Transforms::None
    }
}

impl From<TransformBuilder<BuilderFull>> for Transforms {
    fn from(builder: TransformBuilder<BuilderFull>) -> Self {
        Transforms::FullBody(builder.state.0)
    }
}

impl From<TransformBuilder<BuilderPerKey>> for Transforms {
    fn from(builder: TransformBuilder<BuilderPerKey>) -> Self {
        Transforms::PerKey(builder.state.0)
    }
}

/// Trait for converting a body extraction config into a [`BodyExtraction`].
pub trait IntoBodyExtraction {
    /// Convert into a [`BodyExtraction`].
    fn into_extraction(self) -> BodyExtraction;
}

impl IntoBodyExtraction for BodyExtraction {
    fn into_extraction(self) -> BodyExtraction {
        self
    }
}

/// Initial state for [`BodyConfig`] before a mode is chosen.
#[derive(Debug, Clone)]
pub struct NoMode;

/// Hash mode for [`BodyConfig`].
#[derive(Debug, Clone)]
pub struct HashMode;

/// JQ mode for [`BodyConfig`].
#[derive(Debug, Clone)]
pub struct JqMode {
    extraction: JqExpression,
}

/// Regex mode for [`BodyConfig`].
#[derive(Debug, Clone)]
pub struct RegexMode {
    regex: Regex,
    global: bool,
}

/// Configuration for the body extractor, parameterized by extraction mode.
///
/// Start with [`BodyConfig::new()`] to set shared options (key, transforms),
/// then choose a mode. Or use the mode constructors directly as shortcuts.
///
/// # Examples
///
/// ```
/// use hitbox_http::extractors::{self, MethodConfig, MethodExtractor, body::{BodyConfig, BodyExtractor}};
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// // Hash mode
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .method(MethodConfig::new())
///     .body(BodyConfig::new().hash());
///
/// // Shared config then mode
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .method(MethodConfig::new())
///     .body(BodyConfig::new().key("token").regex(r"(\w+)").unwrap().global());
///
/// // Mode-first shortcut with key
/// let extractor = extractors::extractor::<Empty<Bytes>>()
///     .method(MethodConfig::new())
///     .body(BodyConfig::new().regex(r"token=(\w+)").unwrap().key("api-token").global());
/// ```
#[derive(Debug, Clone)]
pub struct BodyConfig<M> {
    key: Option<String>,
    transforms: Transforms,
    mode: M,
}

// Shared builder methods available on all states.
impl<M> BodyConfig<M> {
    /// Set the key name for generated key parts. Defaults to `"body"`.
    ///
    /// Behavior varies by mode:
    /// - **Hash**: used as the key part name (replaces default `"body"`).
    /// - **Regex**: used as the key part name for unnamed capture groups.
    ///   Named captures use their own names regardless of this setting.
    /// - **Jq**: used as the key part name for scalar and array-of-scalar
    ///   outputs. Object outputs use their field names, and array-of-object
    ///   outputs use each object's field names — this setting is ignored
    ///   in those cases.
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = Some(key.into());
        self
    }

    /// Set transforms for extracted values.
    ///
    /// Accepts [`Transforms`] directly or a [`TransformBuilder`].
    pub fn transforms(mut self, transforms: impl Into<Transforms>) -> Self {
        self.transforms = transforms.into();
        self
    }
}

impl BodyConfig<NoMode> {
    /// Create a new body config without a mode. Set shared options,
    /// then choose a mode with `.hash()`, `.jq()`, or `.regex()`.
    pub fn new() -> Self {
        BodyConfig {
            key: None,
            transforms: Transforms::None,
            mode: NoMode,
        }
    }

    /// Switch to hash mode.
    pub fn hash(self) -> BodyConfig<HashMode> {
        BodyConfig {
            key: self.key,
            transforms: self.transforms,
            mode: HashMode,
        }
    }

    /// Switch to jq mode.
    ///
    /// # Errors
    ///
    /// Returns [`JqExpressionError`] if the jq expression does not parse or compile.
    pub fn jq(self, expression: &str) -> Result<BodyConfig<JqMode>, JqExpressionError> {
        Ok(BodyConfig {
            key: self.key,
            transforms: self.transforms,
            mode: JqMode {
                extraction: JqExpression::compile(expression)?,
            },
        })
    }

    /// Switch to regex mode.
    ///
    /// # Errors
    ///
    /// Returns `Err` if the regex pattern is invalid.
    pub fn regex(self, pattern: &str) -> Result<BodyConfig<RegexMode>, regex::Error> {
        Ok(BodyConfig {
            key: self.key,
            transforms: self.transforms,
            mode: RegexMode {
                regex: Regex::new(pattern)?,
                global: false,
            },
        })
    }
}

impl Default for BodyConfig<NoMode> {
    fn default() -> Self {
        Self::new()
    }
}

impl BodyConfig<RegexMode> {
    /// Enable global matching (extract all matches instead of first).
    pub fn global(mut self) -> Self {
        self.mode.global = true;
        self
    }
}

impl IntoBodyExtraction for BodyConfig<HashMode> {
    fn into_extraction(self) -> BodyExtraction {
        BodyExtraction::Hash
    }
}

impl IntoBodyExtraction for BodyConfig<JqMode> {
    fn into_extraction(self) -> BodyExtraction {
        BodyExtraction::Jq(self.mode.extraction)
    }
}

impl IntoBodyExtraction for BodyConfig<RegexMode> {
    fn into_extraction(self) -> BodyExtraction {
        BodyExtraction::Regex(RegexExtraction {
            regex: self.mode.regex,
            key: self.key,
            global: self.mode.global,
            transforms: self.transforms,
        })
    }
}

/// Extracts cache key parts from request bodies.
///
/// Supports hash, jq (JSON), and regex extraction modes.
/// Chain with other extractors using the builder pattern.
///
/// # Rejection
///
/// The extractor rejects the cache key, with the source `"body"`, when the body
/// fails to read. The message names the read error. The request is then not
/// cached and goes to the upstream with the body in its error state.
///
/// # Caveats
///
/// The entire body is buffered into memory during extraction.
/// The body is returned as [`BufferedBody::Complete`](crate::BufferedBody::Complete)
/// after extraction.
///
/// Extractors run in the order they are added. Add this one last, so that a request
/// that another extractor rejects goes to the upstream with its body unread.
#[derive(Debug)]
pub struct Body<E> {
    inner: E,
    extraction: BodyExtraction,
}

/// Extension trait for adding body extraction to an extractor chain.
///
/// # For Callers
///
/// Chain this to extract cache key parts from request bodies. Choose an
/// extraction mode via [`BodyConfig`]:
/// - [`BodyConfig::hash()`] for opaque body identification
/// - [`BodyConfig::jq()`] for JSON content extraction
/// - [`BodyConfig::regex()`] for pattern-based extraction
///
/// **Important**: Body extraction buffers the entire body into memory.
/// The body is returned as [`BufferedBody::Complete`](crate::BufferedBody::Complete) after extraction.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Extractor`]
/// types. You don't need to implement it manually.
pub trait BodyExtractor: Sized {
    /// Adds body extraction with the specified configuration.
    fn body(self, config: impl IntoBodyExtraction) -> Body<Self>;
}

impl<E> BodyExtractor for E
where
    E: hitbox::Extractor,
{
    fn body(self, config: impl IntoBodyExtraction) -> Body<Self> {
        Body {
            inner: self,
            extraction: config.into_extraction(),
        }
    }
}

/// Extract key parts from jq result, each with the text for its tag.
fn extract_jq_parts(values: Vec<Val>) -> Result<Vec<BodyPart>, ExtractorRejection> {
    let mut parts = Vec::new();

    for value in values {
        match &value {
            Val::Obj(map) => push_jq_fields(&mut parts, map.iter())?,
            Val::Arr(items) => {
                for item in items.iter() {
                    match item {
                        Val::Obj(map) => push_jq_fields(&mut parts, map.iter())?,
                        other => parts.push(jq_part("body", other)?),
                    }
                }
            }
            other => parts.push(jq_part("body", other)?),
        }
    }

    Ok(parts)
}

/// One key part per object field: the field name as plain text, the value as
/// its JSON text, and a `null` value gives a part without a value.
fn push_jq_fields<'a>(
    parts: &mut Vec<BodyPart>,
    fields: impl Iterator<Item = (&'a Val, &'a Val)>,
) -> Result<(), ExtractorRejection> {
    for (key, value) in fields {
        // Names are text: a key that is not a UTF-8 string has no exact name
        let name = jq::key_name(key).ok_or_else(|| {
            ExtractorRejection::new("body", "a key of the jq output is not a UTF-8 string")
        })?;
        parts.push(jq_part(&name, value)?);
    }
    Ok(())
}

/// A key part, with the text for its tag when the tag does not show the key value.
type BodyPart = (KeyPart, Option<String>);

/// The key part of a jq output, or a rejection for a number that has no exact
/// decimal value (NaN or an infinity from a computation in the filter).
fn jq_part(name: &str, value: &Val) -> Result<BodyPart, ExtractorRejection> {
    let key_value = jq::key_value(value).map_err(|jq::NoDecimalValue| {
        ExtractorRejection::new("body", "the jq output holds a number that is not finite")
    })?;
    Ok((KeyPart::new(name, key_value), jq::tag_text(value)))
}

/// Extract key parts from regex matches.
fn extract_regex_parts(
    body: &[u8],
    regex: &Regex,
    key: &Option<String>,
    global: bool,
    transforms: &Transforms,
) -> Vec<KeyPart> {
    let mut parts = Vec::new();
    let capture_names: Vec<_> = regex.capture_names().flatten().collect();
    let has_named_groups = !capture_names.is_empty();

    let apply_transforms = |key_name: &str, value: KeyValue| -> KeyValue {
        match transforms {
            Transforms::None => value,
            Transforms::FullBody(chain) => apply_transform_chain(value, chain),
            Transforms::PerKey(map) => {
                if let Some(chain) = map.get(key_name) {
                    apply_transform_chain(value, chain)
                } else {
                    value
                }
            }
        }
    };

    if global {
        for caps in regex.captures_iter(body) {
            if has_named_groups {
                for name in &capture_names {
                    if let Some(m) = caps.name(name) {
                        let value = apply_transforms(name, KeyValue::from(m.as_bytes()));
                        parts.push(KeyPart::new(*name, Some(value)));
                    }
                }
            } else if let Some(m) = caps.get(1).or_else(|| caps.get(0)) {
                let key_name = key.as_deref().unwrap_or("body");
                let value = apply_transforms(key_name, KeyValue::from(m.as_bytes()));
                parts.push(KeyPart::new(key_name, Some(value)));
            }
        }
    } else if let Some(caps) = regex.captures(body) {
        if has_named_groups {
            for name in &capture_names {
                if let Some(m) = caps.name(name) {
                    let value = apply_transforms(name, KeyValue::from(m.as_bytes()));
                    parts.push(KeyPart::new(*name, Some(value)));
                }
            }
        } else if let Some(m) = caps.get(1).or_else(|| caps.get(0)) {
            let key_name = key.as_deref().unwrap_or("body");
            let value = apply_transforms(key_name, KeyValue::from(m.as_bytes()));
            parts.push(KeyPart::new(key_name, Some(value)));
        }
    }

    parts
}

#[async_trait]
impl<ReqBody, E> Extractor for Body<E>
where
    ReqBody: HttpBody + Send + 'static,
    ReqBody::Error: Debug + Send,
    ReqBody::Data: Send,
    E: Extractor<Subject = CacheableHttpRequest<ReqBody>> + Send + Sync,
{
    type Subject = E::Subject;

    async fn get(
        &self,
        subject: Self::Subject,
    ) -> Result<KeyParts<Self::Subject>, ExtractorRejected<Self::Subject>> {
        // The inner extractors run first: the body is read only for a request
        // that all of them accept
        let (subject, key_parts) = self.inner.get(subject).await?.take_subject();
        let (mut parts, body) = subject.into_parts();

        // Collect body
        let collected = match body.collect().await {
            Ok(c) => c,
            Err(error_body) => {
                // The cause tells a dropped connection from a body over a size limit
                let message = match error_body.pending_error() {
                    Some(error) => format!("the request body failed to read: {error:?}"),
                    None => "the request body failed to read".to_owned(),
                };
                let request = CacheableHttpRequest::from_request(http::Request::from_parts(
                    parts, error_body,
                ));
                // A body that failed to read has no key. The request goes on with
                // the body in its error state
                return Err(ExtractorRejected::new(
                    request,
                    ExtractorRejection::new("body", message),
                ));
            }
        };
        let (payload, payload_trailers) = (collected.data, collected.trailers);

        // The hash covers the bytes of the body. Text of the body would not do: a body
        // that is not UTF-8 has no exact text, and two such bodies could get one key.
        let extracted_parts = match &self.extraction {
            BodyExtraction::Hash => {
                let hash = hash_bytes(&payload);
                Ok(vec![(KeyPart::new("body", Some(hash)), None)])
            }
            BodyExtraction::Jq(expression) => {
                match ParsedBody::get_or_parse(&mut parts.extensions, &payload) {
                    // A run that fails gives no key: the outputs before the
                    // failure, or none, would match other requests
                    Some(input) => expression
                        .try_outputs(input)
                        .map_err(|reason| {
                            ExtractorRejection::new(
                                "body",
                                format!("the jq expression `{}` {reason}", expression.as_str()),
                            )
                        })
                        .and_then(extract_jq_parts),
                    None => {
                        warn!("Jq body extraction failed: invalid JSON, falling back to body hash");
                        let hash = hash_bytes(&payload);
                        Ok(vec![(KeyPart::new("body", Some(hash)), None)])
                    }
                }
            }
            BodyExtraction::Regex(regex_ext) => Ok(extract_regex_parts(
                &payload,
                &regex_ext.regex,
                &regex_ext.key,
                regex_ext.global,
                &regex_ext.transforms,
            )
            .into_iter()
            .map(|part| (part, None))
            .collect()),
        };

        let body = crate::BufferedBody::Complete {
            data: Some(payload),
            trailers: payload_trailers,
        };
        let request = CacheableHttpRequest::from_request(http::Request::from_parts(parts, body));

        let extracted_parts = match extracted_parts {
            Ok(extracted_parts) => extracted_parts,
            Err(rejection) => return Err(ExtractorRejected::new(request, rejection)),
        };
        let mut key_parts = key_parts.with_subject(request);
        key_parts.extend_with_tag_text(extracted_parts);
        Ok(key_parts)
    }
}
