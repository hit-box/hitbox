use hitbox::predicate::{PredicateFailed, PredicateResult};
use http::Extensions;
use hyper::body::Body as HttpBody;

use super::{
    jq::{JqExpression, JqExpressionError, JqOperation},
    plain::PlainOperation,
    read_failed,
};
use crate::BufferedBody;

/// Matching operations for HTTP body content.
///
/// # Caveats
///
/// Body predicates may consume bytes from the stream. The body is transitioned
/// to [`BufferedBody::Partial`] or [`BufferedBody::Complete`] after evaluation.
///
/// # Examples
///
/// ## Size Limit
///
/// Only cache responses smaller than 1MB:
///
/// ```
/// use hitbox_http::predicates::body::Operation;
///
/// let op = Operation::Limit { bytes: 1024 * 1024 };
/// ```
///
/// ## Plain Text Matching
///
/// Cache only if body contains a success marker:
///
/// ```
/// use bytes::Bytes;
/// use hitbox_http::predicates::body::{Operation, PlainOperation};
///
/// let op = Operation::Plain(PlainOperation::Contains(Bytes::from("\"success\":true")));
/// ```
///
/// Cache only if body starts with JSON array:
///
/// ```
/// use bytes::Bytes;
/// use hitbox_http::predicates::body::{Operation, PlainOperation};
///
/// let op = Operation::Plain(PlainOperation::Starts(Bytes::from("[")));
/// ```
///
/// Cache only if body matches a regex pattern:
///
/// ```
/// use hitbox_http::predicates::body::{Operation, PlainOperation};
///
/// let regex = regex::bytes::Regex::new(r#""status":\s*"(ok|success)""#).unwrap();
/// let op = Operation::Plain(PlainOperation::RegExp(regex));
/// ```
///
/// ## JQ (JSON) Matching
///
/// Cache only if response has non-empty items array:
///
/// ```
/// use hitbox_http::predicates::body::{Operation, JqExpression, JqOperation};
///
/// let op = Operation::Jq {
///     filter: JqExpression::compile(".items | length > 0").unwrap(),
///     operation: JqOperation::Eq(serde_json::Value::Bool(true)),
/// };
/// ```
///
/// Cache only if user role exists:
///
/// ```
/// use hitbox_http::predicates::body::{Operation, JqExpression, JqOperation};
///
/// let op = Operation::Jq {
///     filter: JqExpression::compile(".user.role").unwrap(),
///     operation: JqOperation::Exist,
/// };
/// ```
///
/// Cache only if status is one of allowed values:
///
/// ```
/// use hitbox_http::predicates::body::{Operation, JqExpression, JqOperation};
///
/// let op = Operation::Jq {
///     filter: JqExpression::compile(".status").unwrap(),
///     operation: JqOperation::In(vec![
///         serde_json::json!("published"),
///         serde_json::json!("approved"),
///     ]),
/// };
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum Operation {
    /// Use when you need to limit cached response sizes.
    ///
    /// Best for preventing cache bloat from large responses like file downloads.
    /// Reads up to `bytes + 1` to determine if the limit is exceeded.
    Limit {
        /// Maximum body size in bytes.
        bytes: usize,
    },
    /// Use when matching raw body bytes without parsing.
    ///
    /// Best for text responses, checking signatures, or simple content matching.
    Plain(PlainOperation),
    /// Use when caching depends on JSON content structure or values.
    ///
    /// Best for APIs where cacheability depends on response data (e.g., user roles, feature flags).
    Jq {
        /// The compiled JQ filter expression.
        filter: JqExpression,
        /// The operation to apply to the filter result.
        operation: JqOperation,
    },
}

impl Operation {
    /// Creates an operation that limits cached body size.
    pub fn limit(bytes: usize) -> Self {
        Operation::Limit { bytes }
    }

    /// Creates an operation matching raw body bytes.
    pub fn plain(op: PlainOperation) -> Self {
        Operation::Plain(op)
    }

    /// Creates an operation matching JSON body content using a JQ expression.
    ///
    /// # Errors
    ///
    /// Returns [`JqExpressionError`] if the jq expression does not parse or compile.
    pub fn jq(filter: &str, operation: JqOperation) -> Result<Self, JqExpressionError> {
        Ok(Operation::Jq {
            filter: JqExpression::compile(filter)?,
            operation,
        })
    }

    /// Check if the operation matches the body.
    /// Returns `PredicateResult::Cacheable` if the operation is satisfied,
    /// `PredicateResult::NonCacheable` otherwise. A body over the limit of
    /// [`Limit`](Self::Limit) is `NonCacheable`.
    ///
    /// `extensions` are the subject's; jq operations keep the parsed body
    /// there (see [`JqOperation::check`]).
    ///
    /// # Errors
    ///
    /// Returns [`PredicateFailed`], with the body, when the operation cannot
    /// evaluate the body: see [`PlainOperation::check`] and [`JqOperation::check`].
    /// [`Limit`](Self::Limit) fails when the body fails to read within the limit.
    pub async fn check<B>(
        &self,
        body: BufferedBody<B>,
        extensions: &mut Extensions,
    ) -> Result<PredicateResult<BufferedBody<B>>, PredicateFailed<BufferedBody<B>>>
    where
        B: HttpBody + Unpin,
        B::Data: Send,
    {
        match self {
            Operation::Limit { bytes } => {
                use crate::CollectExactResult;

                // The lower bound of the size hint shows that the body is over the limit
                // before a read. The upper bound does not: the body can be smaller.
                if body.size_hint().lower() > *bytes as u64 {
                    return Ok(PredicateResult::NonCacheable(body));
                }

                // Try to read limit+1 bytes to check if body exceeds limit
                let result = body.collect_exact(*bytes + 1).await;

                match result {
                    CollectExactResult::AtLeast { .. } => {
                        // Got limit+1 bytes, so body exceeds limit
                        Ok(PredicateResult::NonCacheable(result.into_buffered_body()))
                    }
                    CollectExactResult::Incomplete { ref error, .. } => {
                        let is_error = error.is_some();
                        let body = result.into_buffered_body();
                        if is_error {
                            // The size of the rest is unknown
                            Err(read_failed(body))
                        } else {
                            // Within limit, no error - cacheable
                            Ok(PredicateResult::Cacheable(body))
                        }
                    }
                }
            }
            Operation::Plain(plain_op) => plain_op.check(body).await,
            Operation::Jq { filter, operation } => operation.check(filter, body, extensions).await,
        }
    }
}
