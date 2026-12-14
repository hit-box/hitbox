//! Body content predicates for cache decisions.
//!
//! These predicates evaluate the body content of requests or responses.
//!
//! # Operations
//!
//! | Operation | Description |
//! |-----------|-------------|
//! | [`Operation::Limit`] | Cache only if body size is within limit |
//! | [`Operation::Plain`] | Match body as plain text (contains, regex, etc.) |
//! | [`Operation::Jq`] | Evaluate body as JSON using JQ expressions |
//!
//! # Caveats
//!
//! Body predicates consume bytes from the stream. After evaluation:
//! - The body transitions to [`BufferedBody::Partial`] or [`BufferedBody::Complete`]
//! - Subsequent predicates receive the modified body state
//! - Order your predicates to minimize body consumption
//!
//! # Examples
//!
//! Only cache responses with non-empty JSON arrays:
//!
//! ```
//! use hitbox_http::predicates::body::{Operation, JqExpression, JqOperation};
//!
//! let op = Operation::Jq {
//!     filter: JqExpression::compile(".items | length > 0").unwrap(),
//!     operation: JqOperation::Eq(serde_json::Value::Bool(true)),
//! };
//! ```
//!
//! [`BufferedBody::Partial`]: crate::BufferedBody::Partial
//! [`BufferedBody::Complete`]: crate::BufferedBody::Complete

mod jq;
mod operation;
mod plain;
mod predicate;

use hitbox::predicate::{PredicateFailed, PredicateFailure};
use hyper::body::Body as HttpBody;

use crate::BufferedBody;

pub use jq::{JqExpression, JqExpressionError, JqOperation};
pub use operation::Operation;
pub use plain::PlainOperation;
pub use predicate::{Body, BodyPredicate};

/// The failure of a body predicate on a body that failed to read.
///
/// The body keeps the read error, so the upstream or the client still gets it.
pub(crate) fn read_failed<B: HttpBody>(body: BufferedBody<B>) -> PredicateFailed<BufferedBody<B>> {
    PredicateFailed::new(
        body,
        PredicateFailure::new("body", "the body failed to read"),
    )
}
