//! JQ expression support for body predicates.
//!
//! Re-exports [`JqExpression`] for compiling jq filters, and provides
//! [`JqOperation`] for matching against jq query results.

use std::slice;

use hitbox::predicate::{PredicateFailed, PredicateFailure, PredicateResult};
use http::Extensions;
use hyper::body::Body as HttpBody;
use jaq_json::Val;
use serde_json::Value;

use super::read_failed;
use crate::BufferedBody;
use crate::jq::{ExactValue, NotExact, ParsedBody, exact_outputs};
pub use crate::jq::{JqExpression, JqExpressionError};

/// Operations for matching jq query results.
///
/// Used with [`JqExpression`] to check if a JSON body matches certain criteria.
///
/// # Variants
///
/// - [`Eq`](Self::Eq) — The jq result must equal the specified value
/// - [`Exist`](Self::Exist) — The jq result must be non-null
/// - [`Absent`](Self::Absent) — The jq result must be null or missing
/// - [`In`](Self::In) — The jq result must be one of the specified values
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum JqOperation {
    /// Match if the jq result equals this value. Numbers compare by exact
    /// decimal value: `1` equals `1.0` and `1e2` equals `100`, but a body
    /// number `1.00000000000000001` does not equal `1`.
    ///
    /// A body number is read exactly. This value is as exact as the [`Value`]
    /// holds it: without `serde_json`'s `arbitrary_precision` feature, a
    /// number that is not a 64-bit integer is an `f64`, exact to 15
    /// significant digits. Configuration reads numbers that way in every
    /// build.
    Eq(Value),
    /// Match if the jq result is non-null (path exists).
    Exist,
    /// Match if the expression gives no output or one `null`, the opposite of
    /// [`Exist`](Self::Exist). `false` is a value, and so are two `null` outputs. A body
    /// that is not JSON is a failure, not an absent value.
    Absent,
    /// Match if the jq result is one of these values, compared as in
    /// [`Eq`](Self::Eq).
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
    /// Returns [`Match`](PredicateResult::Match) if the operation is satisfied,
    /// [`NoMatch`](PredicateResult::NoMatch) otherwise. An empty body
    /// has no value, as jq gives no output for no input, so it satisfies only
    /// [`Absent`](Self::Absent).
    ///
    /// # Errors
    ///
    /// Returns [`PredicateFailed`], with the body, when the body fails to read, when
    /// a body that is not empty is not JSON, or when the filter fails at run time.
    /// [`Eq`](Self::Eq) and [`In`](Self::In) also fail when the selected value
    /// holds a string that is not UTF-8, which a lossy copy could make equal to
    /// other text, or a number that is not finite (NaN or an infinity from a
    /// computation). [`Exist`](Self::Exist) and [`Absent`](Self::Absent) answer for any value.
    ///
    /// The failure names the expression but not the values that it failed on,
    /// because failures are logged and the values come from the body.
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
        let outputs = if body_bytes.trim_ascii().is_empty() {
            Ok(Vec::new())
        } else {
            match ParsedBody::get_or_parse(extensions, &body_bytes) {
                Some(input) => filter.try_outputs(input).map_err(|reason| {
                    PredicateFailure::new(
                        "body",
                        format!("the jq expression `{}` {reason}", filter.as_str()),
                    )
                }),
                None => Err(PredicateFailure::new("body", "the body is not JSON")),
            }
        };

        let result_body = BufferedBody::Complete {
            data: Some(body_bytes),
            trailers: body_trailers,
        };
        let outputs = match outputs {
            Ok(outputs) => outputs,
            Err(failure) => return Err(PredicateFailed::new(result_body, failure)),
        };

        let matches = match self {
            JqOperation::Exist => Ok(!is_absent(&outputs)),
            JqOperation::Absent => Ok(is_absent(&outputs)),
            JqOperation::Eq(expected) => equals_any(&outputs, slice::from_ref(expected)),
            JqOperation::In(values) => equals_any(&outputs, values),
        };
        match matches {
            Ok(true) => Ok(PredicateResult::Match(result_body)),
            Ok(false) => Ok(PredicateResult::NoMatch(result_body)),
            Err(NotExact) => Err(PredicateFailed::new(
                result_body,
                PredicateFailure::new(
                    "body",
                    format!(
                        "the jq expression `{}` selected text that is not UTF-8 or a number \
                         that is not finite, so it cannot be compared",
                        filter.as_str()
                    ),
                ),
            )),
        }
    }
}

/// Whether the outputs hold no value: there are none, or only one `null`.
fn is_absent(outputs: &[Val]) -> bool {
    matches!(outputs, [] | [Val::Null])
}

/// Whether the outputs equal one of `expected`, with numbers compared by exact
/// decimal value: `1` equals `1.0`, `1e-400` does not equal `0`.
fn equals_any(outputs: &[Val], expected: &[Value]) -> Result<bool, NotExact> {
    let Some(found) = exact_outputs(outputs)? else {
        return Ok(false);
    };
    for value in expected {
        if ExactValue::from_json(value)? == found {
            return Ok(true);
        }
    }
    Ok(false)
}
