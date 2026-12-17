use hitbox_http::extractors::path::{PathConfig, PathExtractor};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{ConfigError, RequestExtractor};

/// Path extractor configuration.
///
/// Takes a path pattern or a regular expression:
/// ```yaml
/// # Pattern: each `{name}` becomes a key part
/// - Path: "/users/{user_id}/posts/{post_id}"
///
/// # Regular expression: each named capture group becomes a key part
/// - Path:
///     regex: '^/users/(?P<user_id>\d+)$'
/// ```
///
/// The regex is searched for anywhere in the path; anchor it with `^` and `$` to
/// match the whole path. It must have a named capture group.
///
/// A path that does not match the pattern or the regex rejects the key, and the
/// request bypasses the cache. Request predicates run first, so a `Path`
/// predicate keeps other paths away from the extractor. `{*path}` matches every
/// path, `/` included.
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Clone)]
#[serde(untagged, deny_unknown_fields)]
pub enum Path {
    /// Path pattern: `Path: "/users/{id}"`
    Pattern(String),
    /// Regular expression: `Path: { regex: '^/users/(?P<id>\d+)$' }`
    Regex { regex: String },
}

impl Path {
    /// A path extractor with a pattern.
    pub fn new(pattern: impl Into<String>) -> Self {
        Self::Pattern(pattern.into())
    }

    /// A path extractor with a regular expression.
    pub fn regex(regex: impl Into<String>) -> Self {
        Self::Regex {
            regex: regex.into(),
        }
    }

    /// Adds this path extractor on top of `inner`.
    ///
    /// # Errors
    ///
    /// - [`ConfigError::InvalidPathPattern`] when the pattern is malformed.
    /// - [`ConfigError::InvalidRegex`] when the regular expression does not compile.
    /// - [`ConfigError::InvalidPathRegex`] when it has no named capture group.
    pub fn into_extractors<ReqBody>(
        self,
        inner: RequestExtractor<ReqBody>,
    ) -> Result<RequestExtractor<ReqBody>, ConfigError>
    where
        ReqBody: hyper::body::Body + Send + 'static,
        ReqBody::Error: Send,
        ReqBody::Data: Send,
    {
        let config = match self {
            Path::Pattern(pattern) => PathConfig::try_pattern(pattern)?,
            Path::Regex { regex: pattern } => match Regex::new(&pattern) {
                Ok(regex) => PathConfig::try_regex(regex)?,
                Err(error) => return Err(ConfigError::InvalidRegex { pattern, error }),
            },
        };
        Ok(Box::new(inner.path(config)))
    }
}
