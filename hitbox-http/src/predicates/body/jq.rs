//! JQ expression support for body predicates.
//!
//! Re-exports [`JqExpression`] for compiling jq filters, and provides
//! [`JqOperation`] for matching against jq query results.

use hitbox::predicate::{PredicateFailed, PredicateFailure, PredicateResult};
use http::Extensions;
use hyper::body::Body as HttpBody;
use serde_json::Value;

use super::read_failed;
use crate::BufferedBody;
use crate::jq::ParsedBody;
pub use crate::jq::{JqExpression, JqExpressionError};

/// Operations for matching jq query results.
///
/// Used with [`JqExpression`] to check if a JSON body matches certain criteria.
///
/// # Variants
///
/// - [`Eq`](Self::Eq) — The jq result must equal the specified value
/// - [`Exist`](Self::Exist) — The jq result must be non-null
/// - [`In`](Self::In) — The jq result must be one of the specified values
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum JqOperation {
    /// Match if the jq result equals this value.
    Eq(Value),
    /// Match if the jq result is non-null (path exists).
    Exist,
    /// Match if the jq result is one of these values.
    In(Vec<Value>),
}

impl JqOperation {
    /// Checks if the jq operation matches the body.
    ///
    /// Collects the entire body, parses it as JSON, applies the jq filter,
    /// and checks if the result satisfies this operation.
    ///
    /// `extensions` are the subject's: the parsed body is kept there, so other
    /// jq predicates and extractors on the same subject reuse it.
    ///
    /// Returns [`Cacheable`](PredicateResult::Cacheable) if the operation is satisfied,
    /// [`NonCacheable`](PredicateResult::NonCacheable) otherwise. An empty body
    /// has no value, as jq gives no output for no input, so it does not satisfy
    /// an operation.
    ///
    /// # Errors
    ///
    /// Returns [`PredicateFailed`], with the body, when the body fails to read, when
    /// a body that is not empty is not JSON, or when the filter fails at run time.
    ///
    /// # Caveats
    ///
    /// - The entire body is buffered into memory for JSON parsing
    pub async fn check<B>(
        &self,
        filter: &JqExpression,
        body: BufferedBody<B>,
        extensions: &mut Extensions,
    ) -> Result<PredicateResult<BufferedBody<B>>, PredicateFailed<BufferedBody<B>>>
    where
        B: HttpBody + Unpin,
        B::Data: Send,
    {
        // Collect the full body to parse as JSON
        let collected = match body.collect().await {
            Ok(c) => c,
            Err(error_body) => return Err(read_failed(error_body)),
        };
        let (body_bytes, body_trailers) = (collected.data, collected.trailers);

        // Most GET requests have no body: that is no value, not broken input
        let found_value = if body_bytes.trim_ascii().is_empty() {
            Ok(None)
        } else {
            match ParsedBody::get_or_parse(extensions, &body_bytes) {
                Some(input) => filter.try_apply_val(input).map_err(|reason| {
                    PredicateFailure::new(
                        "body",
                        format!("the jq expression `{}` failed: {reason}", filter.as_str()),
                    )
                }),
                None => Err(PredicateFailure::new("body", "the body is not JSON")),
            }
        };

        let result_body = BufferedBody::Complete {
            data: Some(body_bytes),
            trailers: body_trailers,
        };
        let found_value = match found_value {
            Ok(found_value) => found_value,
            Err(failure) => return Err(PredicateFailed::new(result_body, failure)),
        };

        let matches = match self {
            JqOperation::Eq(expected) => found_value.as_ref() == Some(expected),
            JqOperation::Exist => found_value.is_some(),
            JqOperation::In(values) => found_value.as_ref().is_some_and(|v| values.contains(v)),
        };
        Ok(if matches {
            PredicateResult::Cacheable(result_body)
        } else {
            PredicateResult::NonCacheable(result_body)
        })
    }
}
