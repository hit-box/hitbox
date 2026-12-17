//! Body predicate implementation.
//!
//! Provides [`Body`] predicate for matching request or response bodies.

use async_trait::async_trait;
use hitbox::predicate::{Predicate, PredicateFailed, PredicateResult};
use hyper::body::Body as HttpBody;

use super::operation::Operation;
use crate::CacheableSubject;

/// A predicate that matches HTTP bodies against an [`Operation`].
///
/// Works with both requests and responses through the [`CacheableSubject`] trait.
/// Chain with other predicates using the builder pattern.
///
/// # Type Parameters
///
/// * `P` - The inner predicate to chain with. Use the `predicate()` entry point
///   from [`request`](crate::predicates::request) or [`response`](crate::predicates::response)
///   to start a new chain, then call `.body(...)`.
///
/// # Examples
///
/// ```
/// use hitbox_http::predicates::body::{BodyPredicate, Operation};
/// use hitbox_http::predicates::response;
///
/// # use bytes::Bytes;
/// # use http_body_util::Empty;
/// // Only cache responses smaller than 1MB
/// let predicate = response::predicate::<Empty<Bytes>>()
///     .body(Operation::limit(1024 * 1024));
/// ```
///
/// # Caveats
///
/// Body predicates consume bytes from the stream. The body is buffered during
/// evaluation and returned in a [`BufferedBody`](crate::BufferedBody) state.
/// Order body predicates last in a chain when possible.
///
/// The body is read only when the inner predicates accept the subject: a subject
/// that they decline goes on with its body unread, and a body that fails to read
/// cannot turn their "no" into a failure.
///
/// A body that fails to read, or that a jq expression cannot evaluate, fails the
/// predicate (see [`Operation::check`]).
#[derive(Debug)]
pub struct Body<P> {
    pub(crate) operation: Operation,
    pub(crate) inner: P,
}

/// Extension trait for adding body matching to a predicate chain.
///
/// # For Callers
///
/// Chain this to add body content matching to your predicate. The body is
/// inspected and matched against the provided [`Operation`].
///
/// **Important**: Body predicates consume bytes from the stream. Place them
/// last in your predicate chain when possible.
///
/// # For Implementors
///
/// This trait is automatically implemented for all [`Predicate`](hitbox::predicate::Predicate)
/// types. You don't need to implement it manually.
pub trait BodyPredicate: Sized {
    /// Adds a body matching operation to this predicate chain.
    fn body(self, operation: Operation) -> Body<Self>;
}

impl<P> BodyPredicate for P
where
    P: Predicate,
{
    fn body(self, operation: Operation) -> Body<Self> {
        Body {
            operation,
            inner: self,
        }
    }
}

// Generic implementation for any CacheableSubject
#[async_trait]
impl<P> Predicate for Body<P>
where
    P: Predicate + Send + Sync,
    P::Subject: CacheableSubject + Send,
    <P::Subject as CacheableSubject>::Body: Send + Unpin + 'static,
    <P::Subject as CacheableSubject>::Parts: Send,
    <<P::Subject as CacheableSubject>::Body as HttpBody>::Error: Send,
    <<P::Subject as CacheableSubject>::Body as HttpBody>::Data: Send,
{
    type Subject = P::Subject;

    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        let subject = match self.inner.check(subject).await? {
            PredicateResult::Cacheable(subject) => subject,
            non_cacheable => return Ok(non_cacheable),
        };

        let (mut parts, body) = subject.into_parts();
        let extensions = P::Subject::extensions_mut(&mut parts);
        match self.operation.check(body, extensions).await {
            Ok(PredicateResult::Cacheable(body)) => Ok(PredicateResult::Cacheable(
                P::Subject::from_parts(parts, body),
            )),
            Ok(PredicateResult::NonCacheable(body)) => Ok(PredicateResult::NonCacheable(
                P::Subject::from_parts(parts, body),
            )),
            Err(failed) => {
                let (body, failure) = failed.into_parts();
                Err(PredicateFailed::new(
                    P::Subject::from_parts(parts, body),
                    failure,
                ))
            }
        }
    }
}
