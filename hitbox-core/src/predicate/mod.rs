//! Caching decision predicates.
//!
//! This module provides the [`Predicate`] trait and [`PredicateResult`] enum
//! for determining whether requests and responses should be cached.
//!
//! ## Overview
//!
//! Predicates are the core mechanism for controlling cache behavior. They
//! evaluate a subject (request or response) and return whether it should
//! be cached or passed through without caching.
//!
//! ## Composability
//!
//! Predicates are designed to be composed using logical combinators:
//!
//! - [`Not`] - Inverts a predicate result
//! - [`Or`] - Either predicate returning `Match` is sufficient
//!
//! Chaining predicates sequentially provides AND semantics by default.
//!
//! ## Failing
//!
//! A predicate that cannot evaluate its input returns [`PredicateFailed`] with the
//! subject and a [`PredicateFailure`]: a body that fails to read, a body that is not
//! JSON for a jq expression. A request then goes to the upstream, and the cache is
//! not read or written. A response is served and not stored.
//!
//! A failure is not a "no". [`Not`] would turn a "no" into a match, so the
//! combinators pass a failure on with `?`: `Not(failed)` and `Or(failed, matching)`
//! fail too. A predicate after a "no" in a chain does not run, so it cannot fail.

pub mod combinators;
pub mod neutral;
pub mod never;

use std::borrow::Cow;
use std::fmt;
use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;

pub use combinators::{And, Not, Or, PredicateExt};
pub use neutral::Neutral;
pub use never::Never;

/// Why a predicate could not evaluate its input.
///
/// A predicate returns it, inside [`PredicateFailed`], when it cannot say whether the
/// subject is cacheable: a body that fails to read, a body that is not JSON for a jq
/// expression, a jq expression that fails at run time.
///
/// Input that the predicate can evaluate and declines is not a failure: it is
/// [`PredicateResult::NoMatch`]. A body over a size limit is a "no".
///
/// # Examples
///
/// ```
/// use hitbox_core::PredicateFailure;
///
/// let failure = PredicateFailure::new("body", "the body is not JSON");
///
/// assert_eq!(failure.source(), "body");
/// assert_eq!(failure.to_string(), "body: the body is not JSON");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredicateFailure {
    source: &'static str,
    message: Cow<'static, str>,
}

impl PredicateFailure {
    /// Creates a failure.
    ///
    /// `source` names the predicate (`"body"`). It is a metric label, so it takes a
    /// fixed name, never a value from the request. `message` says what went wrong,
    /// for logs and traces.
    pub fn new(source: &'static str, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            source,
            message: message.into(),
        }
    }

    /// The predicate that failed.
    pub fn source(&self) -> &'static str {
        self.source
    }

    /// What went wrong.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for PredicateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.source, self.message)
    }
}

/// The error of [`Predicate::check`]: no answer, and the subject handed back.
///
/// The subject is returned so that a request can still go to the upstream and a
/// response can still be served, as
/// [`ExtractorRejected`](crate::ExtractorRejected) returns it for an extractor.
pub struct PredicateFailed<S> {
    subject: S,
    failure: PredicateFailure,
}

impl<S> PredicateFailed<S> {
    /// Fails on `subject`, the input of a predicate.
    pub fn new(subject: S, failure: PredicateFailure) -> Self {
        Self { subject, failure }
    }

    /// Why the predicate failed.
    pub fn failure(&self) -> &PredicateFailure {
        &self.failure
    }

    /// Returns the subject and the failure.
    pub fn into_parts(self) -> (S, PredicateFailure) {
        (self.subject, self.failure)
    }
}

impl<S> fmt::Debug for PredicateFailed<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PredicateFailed")
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

impl<S> fmt::Display for PredicateFailed<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the {} predicate failed: {}",
            self.failure.source, self.failure.message
        )
    }
}

impl<S> std::error::Error for PredicateFailed<S> {}

/// Result of a predicate evaluation: whether the subject matches, with the
/// subject itself, so it can go on to the next step without a clone.
///
/// The predicate only says whether the subject matches. What a match means
/// depends on where the predicate is used:
///
/// | Predicate role | `Match` | `NoMatch` |
/// | --- | --- | --- |
/// | Request | Extract the key and read the cache | Bypass this config |
/// | Response | Store the response, after the other checks | Serve it, do not store it |
/// | Upstream error | An error: serve it, do not store it | Not an error: go on to the response predicates |
///
/// A predicate that cannot evaluate its subject returns [`PredicateFailed`]
/// instead.
#[derive(Debug)]
pub enum PredicateResult<S> {
    /// The subject matches the predicate.
    Match(S),
    /// The subject does not match the predicate.
    NoMatch(S),
}

impl<S> PredicateResult<S> {
    /// Chains predicate checks.
    ///
    /// If `Match`, applies the function, which may return `Match`, `NoMatch` or
    /// a failure. If already `NoMatch`, short-circuits and stays `NoMatch`
    /// without calling the function.
    ///
    /// This enables predicate chaining where `NoMatch` is "sticky":
    ///
    /// ```ignore
    /// predicate1.check(request).await?
    ///     .and_then(|req| predicate2.check(req)).await?
    ///     .and_then(|req| predicate3.check(req)).await
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the [`PredicateFailed`] of the function.
    pub async fn and_then<F, Fut>(self, f: F) -> Result<PredicateResult<S>, PredicateFailed<S>>
    where
        F: FnOnce(S) -> Fut,
        Fut: Future<Output = Result<PredicateResult<S>, PredicateFailed<S>>>,
    {
        match self {
            PredicateResult::Match(value) => f(value).await,
            PredicateResult::NoMatch(value) => Ok(PredicateResult::NoMatch(value)),
        }
    }
}

/// Trait for evaluating whether a subject should be cached.
///
/// Predicates are the core abstraction for cache decision logic. They are
/// **protocol-agnostic** - the same trait works for HTTP requests, gRPC
/// messages, or any other protocol type.
///
/// # Type Parameters
///
/// The `Subject` associated type defines what this predicate evaluates.
/// For request predicates, this is typically a request type. For response
/// predicates, this is typically a response type.
///
/// # Ownership
///
/// The `check` method takes ownership of the subject and returns it wrapped
/// in a [`PredicateResult`], or in a [`PredicateFailed`]. This allows the
/// subject to flow through a chain of predicates without cloning.
///
#[async_trait]
pub trait Predicate {
    /// The type being evaluated by this predicate.
    type Subject;

    /// Evaluates whether the subject matches.
    ///
    /// Returns [`PredicateResult::Match`] or [`PredicateResult::NoMatch`]; what
    /// a match means depends on the role of the predicate (see
    /// [`PredicateResult`]).
    ///
    /// # Errors
    ///
    /// Returns [`PredicateFailed`], with the subject, when the predicate cannot
    /// evaluate the input. A request then bypasses the cache, and a response is
    /// not stored. A predicate that wraps another one passes the failure of the
    /// inner predicate on, usually with `?`.
    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>>;
}

#[async_trait]
impl<T> Predicate for Box<T>
where
    T: Predicate + ?Sized + Sync,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn check(
        &self,
        subject: T::Subject,
    ) -> Result<PredicateResult<T::Subject>, PredicateFailed<T::Subject>> {
        self.as_ref().check(subject).await
    }
}

#[async_trait]
impl<T> Predicate for &T
where
    T: Predicate + ?Sized + Sync,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn check(
        &self,
        subject: T::Subject,
    ) -> Result<PredicateResult<T::Subject>, PredicateFailed<T::Subject>> {
        (**self).check(subject).await
    }
}

#[async_trait]
impl<T> Predicate for Arc<T>
where
    T: Predicate + Send + Sync + ?Sized,
    T::Subject: Send,
{
    type Subject = T::Subject;

    async fn check(
        &self,
        subject: T::Subject,
    ) -> Result<PredicateResult<T::Subject>, PredicateFailed<T::Subject>> {
        self.as_ref().check(subject).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_predicate_ext_with_box_dyn() {
        let p1: Box<dyn Predicate<Subject = i32> + Send + Sync> = Box::new(Neutral::<i32>::new());
        let p2: Box<dyn Predicate<Subject = i32> + Send + Sync> = Box::new(Neutral::<i32>::new());

        // PredicateExt works on Box<dyn Predicate> because Box<T> is Sized
        let combined = p1.or(p2);

        let result = combined.check(42).await;
        assert!(matches!(result, Ok(PredicateResult::Match(42))));
    }

    #[tokio::test]
    async fn test_predicate_ext_chaining_with_box_dyn() {
        let p1: Box<dyn Predicate<Subject = i32> + Send + Sync> = Box::new(Neutral::<i32>::new());
        let p2: Box<dyn Predicate<Subject = i32> + Send + Sync> = Box::new(Neutral::<i32>::new());
        let p3: Box<dyn Predicate<Subject = i32> + Send + Sync> = Box::new(Neutral::<i32>::new());

        // Chain: p1.and(p2).or(p3).not()
        let combined = p1.and(p2).or(p3).not();

        let result = combined.check(42).await;
        // Neutral returns Match, so: Match AND Match = Match, OR Match = Match, NOT = NoMatch
        assert!(matches!(result, Ok(PredicateResult::NoMatch(42))));
    }

    #[tokio::test]
    async fn test_predicate_ext_boxed() {
        // Use .boxed() for type erasure
        let p1 = Neutral::<i32>::new().boxed();
        let p2 = Neutral::<i32>::new().boxed();

        // Can chain after boxing
        let combined = p1.or(p2);

        let result = combined.check(42).await;
        assert!(matches!(result, Ok(PredicateResult::Match(42))));
    }

    #[tokio::test]
    async fn test_predicate_ext_boxed_in_vec() {
        // Store heterogeneous predicates in a Vec
        let predicates: Vec<Box<dyn Predicate<Subject = i32> + Send + Sync>> = vec![
            Neutral::<i32>::new().boxed(),
            Neutral::<i32>::new().not().boxed(),
        ];

        let result1 = predicates[0].check(1).await;
        let result2 = predicates[1].check(2).await;

        assert!(matches!(result1, Ok(PredicateResult::Match(1))));
        assert!(matches!(result2, Ok(PredicateResult::NoMatch(2))));
    }

    /// Fails on each subject: it stands for a predicate that cannot read its input.
    struct Failing;

    #[async_trait]
    impl Predicate for Failing {
        type Subject = i32;

        async fn check(&self, subject: i32) -> Result<PredicateResult<i32>, PredicateFailed<i32>> {
            Err(PredicateFailed::new(
                subject,
                PredicateFailure::new("test", "bad input"),
            ))
        }
    }

    #[tokio::test]
    async fn failure_hands_the_subject_back() {
        let failed = Failing.check(7).await.unwrap_err();

        assert_eq!(failed.to_string(), "the test predicate failed: bad input");
        let (subject, failure) = failed.into_parts();
        assert_eq!(subject, 7);
        assert_eq!(failure.source(), "test");
        assert_eq!(failure.message(), "bad input");
    }

    #[tokio::test]
    async fn not_passes_a_failure_on() {
        // A "no" would become a match here
        let failed = Failing.not().check(7).await.unwrap_err();
        assert_eq!(failed.failure().source(), "test");
    }

    #[tokio::test]
    async fn or_passes_a_failure_on_before_a_matching_right_side() {
        let failed = Failing.or(Neutral::new()).check(7).await.unwrap_err();
        assert_eq!(failed.into_parts().0, 7);
    }

    #[tokio::test]
    async fn and_passes_a_failure_on_from_either_side() {
        assert!(Failing.and(Neutral::new()).check(7).await.is_err());
        assert!(Neutral::new().and(Failing).check(7).await.is_err());
    }

    #[tokio::test]
    async fn predicate_after_a_no_does_not_fail() {
        let declined = Neutral::new().not().and(Failing).check(7).await;
        assert!(matches!(declined, Ok(PredicateResult::NoMatch(7))));

        let accepted = Neutral::new().or(Failing).check(7).await;
        assert!(matches!(accepted, Ok(PredicateResult::Match(7))));
    }

    #[tokio::test]
    async fn failure_passes_through_the_wrappers() {
        let by_reference: &Failing = &Failing;
        assert!(
            <&Failing as Predicate>::check(&by_reference, 1)
                .await
                .is_err()
        );
        assert!(Box::new(Failing).check(1).await.is_err());
        assert!(Arc::new(Failing).check(1).await.is_err());
    }

    #[tokio::test]
    async fn and_then_stops_at_a_no_and_passes_a_failure_on() {
        let declined = PredicateResult::NoMatch(1)
            .and_then(|subject| Failing.check(subject))
            .await;
        assert!(matches!(declined, Ok(PredicateResult::NoMatch(1))));

        let failed = PredicateResult::Match(1)
            .and_then(|subject| Failing.check(subject))
            .await;
        assert!(failed.is_err());
    }

    #[test]
    fn failed_debug_output_leaves_the_subject_out() {
        /// A subject without `Debug`, as a request body can be.
        struct Opaque;

        let failed = PredicateFailed::new(Opaque, PredicateFailure::new("test", "bad input"));

        let text = format!("{failed:?}");
        assert!(text.contains("test"));
        assert!(text.contains("bad input"));
    }
}
