//! Path predicate configuration.

use hitbox_http::predicates::conditions::{And, Or};
use hitbox_http::predicates::request::path::Operation;
use hitbox_http::predicates::request::{self, PathPredicate};
use hyper::body::Body as HttpBody;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{RequestPredicate, error::ConfigError};

/// Path predicate operation.
///
/// Supports a single pattern, a list of patterns and a regular expression:
/// ```yaml
/// # Single pattern (backwards compatible)
/// - Path: "/api/v1/{resource}/{id}"
///
/// # Multiple patterns
/// - Path:
///     in:
///       - "/api/v1/users"
///       - "/api/v2/users"
///
/// # Regular expression, searched for anywhere in the path
/// - Path:
///     regex: '^/api/v\d+/users$'
/// ```
///
/// A mapping holds one operation: `in` together with `regex`, or any other key next
/// to one of them, is an error.
#[derive(Serialize, Deserialize, Debug, Eq, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum PathOperation {
    /// Single pattern: `Path: "/api/{id}"`
    Pattern(String),
    /// Multiple patterns: `Path: { in: [...] }`
    In { r#in: Vec<String> },
    /// Regular expression: `Path: { regex: '^/api/v\d+/' }`
    Regex { regex: String },
}

impl PathOperation {
    pub fn into_predicates<ReqBody>(
        self,
        inner: RequestPredicate<ReqBody>,
    ) -> Result<RequestPredicate<ReqBody>, ConfigError>
    where
        ReqBody: HttpBody + Send + Unpin + 'static,
        ReqBody::Error: std::fmt::Debug + Send,
        ReqBody::Data: Send,
    {
        match self {
            PathOperation::Pattern(pattern) => {
                Ok(Box::new(inner.path(Operation::try_pattern(pattern)?)))
            }
            PathOperation::In { r#in: patterns } => patterns
                .into_iter()
                .map(
                    |pattern| -> Result<RequestPredicate<ReqBody>, ConfigError> {
                        Ok(Box::new(
                            request::predicate().path(Operation::try_pattern(pattern)?),
                        ))
                    },
                )
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .reduce(|acc, predicate| Box::new(Or::new(predicate, acc)))
                .map(|any_path| -> RequestPredicate<ReqBody> {
                    Box::new(And::new(inner, any_path))
                })
                .ok_or(ConfigError::EmptyPathList),
            PathOperation::Regex { regex: pattern } => match Regex::new(&pattern) {
                Ok(regex) => Ok(Box::new(inner.path(Operation::Regex(regex)))),
                Err(error) => Err(ConfigError::InvalidRegex { pattern, error }),
            },
        }
    }
}
