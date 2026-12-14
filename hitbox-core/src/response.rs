//! Cacheable response types and traits.
//!
//! This module provides types for working with cacheable responses:
//!
//! - [`CacheableResponse`] - Trait for types that can be cached
//! - [`CacheState`] - Freshness state of cached data
//! - [`ResponseCachePolicy`] - What the cache policy decided about a response:
//!   store it, serve it unstored, or treat it as an upstream error
//! - [`check_error`] - Whether a response is an upstream error
//!
//! ## CacheableResponse Trait
//!
//! The [`CacheableResponse`] trait defines how response types are converted
//! to and from their cached representation. This allows responses to be
//! stored efficiently in cache backends.
//!
//! ## Cache States
//!
//! Cached data can be in three states:
//!
//! - [`CacheState::Actual`] - Data is fresh and valid
//! - [`CacheState::Stale`] - Data is usable but should be refreshed
//! - [`CacheState::Expired`] - Data is no longer valid
//!
//! ## Result Handling
//!
//! This module provides a blanket implementation of `CacheableResponse` for
//! `Result<T, E>` where `T: CacheableResponse`. An `Err` is an upstream error:
//! it is served and never stored, while successful responses are cached.
//!
//! ## Upstream Errors
//!
//! A response that reports an error itself ([`CacheableResponse::is_error`],
//! such as an HTTP 5xx), or that the error predicates of a config match, is an
//! upstream error ([`ResponseCachePolicy::Error`]). It is served and not stored,
//! so a refresh that gets an error keeps the entry that the key already has.

use std::fmt::{self, Debug, Formatter};
use std::future::Future;

const POLL_AFTER_READY_ERROR: &str = "ResultIntoCachedFuture can't be polled after finishing";
use std::marker::PhantomData;
use std::pin::Pin;
use std::task::{Context, Poll};

use pin_project::pin_project;
use tracing::debug;

use crate::{
    CachePolicy, EntityPolicyConfig,
    predicate::{Predicate, PredicateFailed, PredicateResult},
    value::CacheValue,
};

/// What [`CacheableResponse::cache_policy`] decided about an upstream response.
pub enum ResponseCachePolicy<R>
where
    R: CacheableResponse,
{
    /// Store the response: its cached representation with TTL metadata.
    Cacheable(CacheValue<R::Cached>),
    /// Serve the response and do not store it: a response predicate declined it
    /// or could not evaluate it, or the response tags were rejected.
    NonCacheable(R),
    /// The upstream failed: the response reports an error itself (an HTTP 5xx, a
    /// Rust `Err`), or the error predicates match it or cannot evaluate it. The
    /// response is served and not stored, so an entry that the key already has
    /// stays as it is.
    Error(R),
}

impl<R> Debug for ResponseCachePolicy<R>
where
    R: CacheableResponse + Debug,
    R::Cached: Debug,
{
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cacheable(value) => f.debug_tuple("Cacheable").field(value).finish(),
            Self::NonCacheable(response) => f.debug_tuple("NonCacheable").field(response).finish(),
            Self::Error(response) => f.debug_tuple("Error").field(response).finish(),
        }
    }
}

/// Checks whether an upstream response is an error.
///
/// It is when the response reports an error itself
/// ([`CacheableResponse::is_error`], such as an HTTP 5xx), when the error
/// predicates match it, or when they cannot evaluate it. The error predicates add
/// to the response's own check: they cannot turn an error into a success.
///
/// Returns the response in `Err` when it is an error, in `Ok` otherwise.
/// [`CacheableResponse::cache_policy`] implementations call it before the
/// response predicates.
pub async fn check_error<EP>(
    response: EP::Subject,
    error_predicates: &EP,
) -> Result<EP::Subject, EP::Subject>
where
    EP: Predicate + Send + Sync + ?Sized,
    EP::Subject: CacheableResponse,
{
    if response.is_error() {
        return Err(response);
    }
    match error_predicates.check(response).await {
        Ok(PredicateResult::Cacheable(response)) => Err(response),
        Ok(PredicateResult::NonCacheable(response)) => Ok(response),
        Err(failed) => {
            let (response, failure) = failed.into_parts();
            debug!(
                source = failure.source(),
                reason = failure.message(),
                "Error predicate failed, the response counts as an upstream error"
            );
            Err(response)
        }
    }
}

/// Freshness state of cached data.
///
/// Represents the time-based state of a cached value relative to its
/// staleness and expiration timestamps.
#[derive(Debug, PartialEq, Eq)]
pub enum CacheState<Cached> {
    /// Data is stale but not expired (usable, should refresh in background).
    Stale(Cached),
    /// Data is fresh and valid.
    Actual(Cached),
    /// Data has expired (must refresh before use).
    Expired(Cached),
}

/// Trait for response types that can be cached.
///
/// This trait defines how responses are converted to and from their cached
/// representation. Implementations must provide methods for:
///
/// - Determining if a response should be cached (`cache_policy`)
/// - Converting to the cached format (`into_cached`)
/// - Reconstructing from cached data (`from_cached`)
///
/// # Associated Types
///
/// - `Cached` - The serializable representation stored in cache
/// - `Subject` - The type that predicates evaluate (for wrapper types like `Result`)
/// - `IntoCachedFuture` - Future returned by `into_cached`
/// - `FromCachedFuture` - Future returned by `from_cached`
///
/// # Blanket Implementation
///
/// A blanket implementation is provided for `Result<T, E>` where `T: CacheableResponse`.
/// This allows:
/// - `Ok(response)` to be cached if the inner response is cacheable
/// - `Err(error)` to count as an upstream error: it is served and never stored
///
/// # Example Implementation
///
/// ```
/// use hitbox_core::{CacheableResponse, CachePolicy, EntityPolicyConfig};
/// use hitbox_core::predicate::{Predicate, PredicateResult};
/// use hitbox_core::response::{ResponseCachePolicy, check_error};
/// use hitbox_core::tag::{CacheTag, TagExtractor};
/// use hitbox_core::value::CacheValue;
///
/// #[derive(Clone)]
/// struct MyResponse {
///     body: String,
///     status: u16,
/// }
///
/// impl CacheableResponse for MyResponse {
///     type Cached = String;
///     type Subject = Self;
///     type IntoCachedFuture = std::future::Ready<CachePolicy<String, Self>>;
///     type FromCachedFuture = std::future::Ready<Self>;
///
///     async fn cache_policy<P, EP, TE>(
///         self,
///         predicates: P,
///         error_predicates: EP,
///         tag_extractor: Option<TE>,
///         config: &EntityPolicyConfig,
///     ) -> (ResponseCachePolicy<Self>, Vec<CacheTag>)
///     where
///         P: Predicate<Subject = Self::Subject> + Send + Sync,
///         EP: Predicate<Subject = Self::Subject> + Send + Sync,
///         TE: TagExtractor<Subject = Self::Subject> + Send + Sync,
///     {
///         // An upstream error is served and not stored
///         let data = match check_error(self, &error_predicates).await {
///             Ok(data) => data,
///             Err(data) => return (ResponseCachePolicy::Error(data), Vec::new()),
///         };
///         match predicates.check(data).await {
///             Ok(PredicateResult::Cacheable(data)) => {
///                 let (data, tags) = match tag_extractor {
///                     Some(te) => match te.extract_tags(data).await {
///                         Ok(tagged) => tagged,
///                         // Without its tags the entry could not be invalidated
///                         Err(rejected) => {
///                             let (data, _rejection) = rejected.into_parts();
///                             return (ResponseCachePolicy::NonCacheable(data), Vec::new());
///                         }
///                     },
///                     None => (data, Vec::new()),
///                 };
///                 let cached = data.body.clone();
///                 (
///                     ResponseCachePolicy::Cacheable(CacheValue::from_config(cached, config)),
///                     tags,
///                 )
///             }
///             Ok(PredicateResult::NonCacheable(data)) => {
///                 (ResponseCachePolicy::NonCacheable(data), Vec::new())
///             }
///             // The predicate could not evaluate the response: serve it, do not
///             // store it
///             Err(failed) => {
///                 let (data, _failure) = failed.into_parts();
///                 (ResponseCachePolicy::NonCacheable(data), Vec::new())
///             }
///         }
///     }
///
///     // A server error is an upstream error even without error predicates
///     fn is_error(&self) -> bool {
///         self.status >= 500
///     }
///
///     fn into_cached(self) -> Self::IntoCachedFuture {
///         std::future::ready(CachePolicy::Cacheable(self.body))
///     }
///
///     fn from_cached(cached: String) -> Self::FromCachedFuture {
///         std::future::ready(MyResponse { body: cached, status: 200 })
///     }
/// }
/// ```
pub trait CacheableResponse
where
    Self: Sized + Send + 'static,
    Self::Cached: Clone,
{
    /// The serializable type stored in cache.
    type Cached;

    /// The type that response predicates evaluate.
    ///
    /// For simple responses, this is `Self`. For wrapper types like `Result<T, E>`,
    /// this is the inner type `T`.
    type Subject: CacheableResponse;

    /// Future type for `into_cached` method.
    type IntoCachedFuture: Future<Output = CachePolicy<Self::Cached, Self>> + Send;

    /// Future type for `from_cached` method.
    type FromCachedFuture: Future<Output = Self> + Send;

    /// Determine if this response should be cached and (optionally) extract
    /// response tags.
    ///
    /// First checks whether the response is an upstream error with
    /// [`check_error`]: an error gives [`ResponseCachePolicy::Error`] and the
    /// response predicates do not run. Then applies the response predicates to
    /// determine cacheability and converts cacheable responses to their cached
    /// representation with TTL metadata. A response that a predicate cannot
    /// evaluate ([`PredicateFailed`]) is served and not stored, as a non-cacheable
    /// one is. The
    /// response tag extractor runs only when the response is cacheable
    /// **and** `tag_extractor` is `Some`. When it is `None`, no extractor
    /// future is constructed (used to skip extraction entirely via
    /// [`TagInvalidation::Skip`](crate::policy::TagInvalidation)); the
    /// returned tag list is empty. Non-cacheable responses and errors also yield
    /// an empty tag list.
    ///
    /// # Arguments
    ///
    /// * `predicates` - Predicates to evaluate whether the response is cacheable
    /// * `error_predicates` - Predicates that detect an upstream error, in
    ///   addition to [`is_error`](Self::is_error)
    /// * `tag_extractor` - Optional extractor for response-side cache tags;
    ///   `None` skips tag extraction
    /// * `config` - TTL configuration for the cached entry
    fn cache_policy<P, EP, TE>(
        self,
        predicates: P,
        error_predicates: EP,
        tag_extractor: Option<TE>,
        config: &EntityPolicyConfig,
    ) -> impl Future<Output = (ResponseCachePolicy<Self>, Vec<crate::tag::CacheTag>)> + Send
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: crate::tag::TagExtractor<Subject = Self::Subject> + Send + Sync;

    /// Whether this response reports an upstream error by itself, such as an
    /// HTTP 5xx. `false` by default.
    ///
    /// The error predicates of a config add to this check (see [`check_error`]).
    fn is_error(&self) -> bool {
        false
    }

    /// Convert this response to its cached representation.
    ///
    /// Returns `Cacheable` with the serializable data, or `NonCacheable`
    /// if the response should not be cached.
    fn into_cached(self) -> Self::IntoCachedFuture;

    /// Reconstruct a response from cached data.
    ///
    /// Creates a new response instance from previously cached data.
    fn from_cached(cached: Self::Cached) -> Self::FromCachedFuture;
}

/// Hands back the response that a response predicate could not evaluate: it is
/// served and not stored. The failure is logged at the debug level, as an upstream
/// can send such a response with each request.
fn unstored<S>(failed: PredicateFailed<S>) -> S {
    let (response, failure) = failed.into_parts();
    debug!(
        source = failure.source(),
        reason = failure.message(),
        "Response predicate failed, the response is not stored"
    );
    response
}

// =============================================================================
// Scalar type implementations
// =============================================================================

macro_rules! impl_cacheable_response_for_scalar {
    ($($ty:ty),* $(,)?) => {
        $(
            impl CacheableResponse for $ty {
                type Cached = Self;
                type Subject = Self;
                type IntoCachedFuture = std::future::Ready<CachePolicy<Self, Self>>;
                type FromCachedFuture = std::future::Ready<Self>;

                async fn cache_policy<P, EP, TE>(
                    self,
                    predicates: P,
                    error_predicates: EP,
                    tag_extractor: Option<TE>,
                    config: &EntityPolicyConfig,
                ) -> (ResponseCachePolicy<Self>, Vec<crate::tag::CacheTag>)
                where
                    P: Predicate<Subject = Self::Subject> + Send + Sync,
                    EP: Predicate<Subject = Self::Subject> + Send + Sync,
                    TE: crate::tag::TagExtractor<Subject = Self::Subject> + Send + Sync,
                {
                    let data = match check_error(self, &error_predicates).await {
                        Ok(data) => data,
                        Err(data) => return (ResponseCachePolicy::Error(data), Vec::new()),
                    };
                    match predicates.check(data).await {
                        Ok(PredicateResult::Cacheable(data)) => {
                            let (data, tags) = match tag_extractor {
                                Some(te) => match te.extract_tags(data).await {
                                    Ok(tagged) => tagged,
                                    // Without its tags the entry could not be
                                    // invalidated: serve it, do not store it
                                    Err(rejected) => {
                                        let (data, _rejection) = rejected.into_parts();
                                        return (ResponseCachePolicy::NonCacheable(data), Vec::new());
                                    }
                                },
                                None => (data, Vec::new()),
                            };
                            let cached = data.clone();
                            (
                                ResponseCachePolicy::Cacheable(CacheValue::from_config(cached, config)),
                                tags,
                            )
                        }
                        Ok(PredicateResult::NonCacheable(data)) => {
                            (ResponseCachePolicy::NonCacheable(data), Vec::new())
                        }
                        Err(failed) => {
                            (ResponseCachePolicy::NonCacheable(unstored(failed)), Vec::new())
                        }
                    }
                }

                fn into_cached(self) -> Self::IntoCachedFuture {
                    std::future::ready(CachePolicy::Cacheable(self))
                }

                fn from_cached(cached: Self) -> Self::FromCachedFuture {
                    std::future::ready(cached)
                }
            }
        )*
    };
}

impl_cacheable_response_for_scalar! {
    // Unsigned integers
    u8, u16, u32, u64, u128, usize,
    // Signed integers
    i8, i16, i32, i64, i128, isize,
    // Other primitives
    bool, char,
    // Common types
    String,
}

// =============================================================================
// Vec<T> implementation
// =============================================================================

impl<T> CacheableResponse for Vec<T>
where
    T: CacheableResponse<Cached = T, Subject = T> + Clone + Send + 'static,
{
    type Cached = Self;
    type Subject = Self;
    type IntoCachedFuture = std::future::Ready<CachePolicy<Self, Self>>;
    type FromCachedFuture = std::future::Ready<Self>;

    async fn cache_policy<P, EP, TE>(
        self,
        predicates: P,
        error_predicates: EP,
        tag_extractor: Option<TE>,
        config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<crate::tag::CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: crate::tag::TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        let data = match check_error(self, &error_predicates).await {
            Ok(data) => data,
            Err(data) => return (ResponseCachePolicy::Error(data), Vec::new()),
        };
        match predicates.check(data).await {
            Ok(PredicateResult::Cacheable(data)) => {
                let (data, tags) = match tag_extractor {
                    Some(te) => match te.extract_tags(data).await {
                        Ok(tagged) => tagged,
                        // Without its tags the entry could not be invalidated:
                        // serve it, do not store it
                        Err(rejected) => {
                            let (data, _rejection) = rejected.into_parts();
                            return (ResponseCachePolicy::NonCacheable(data), Vec::new());
                        }
                    },
                    None => (data, Vec::new()),
                };
                let cached = data.clone();
                (
                    ResponseCachePolicy::Cacheable(CacheValue::from_config(cached, config)),
                    tags,
                )
            }
            Ok(PredicateResult::NonCacheable(data)) => {
                (ResponseCachePolicy::NonCacheable(data), Vec::new())
            }
            Err(failed) => (
                ResponseCachePolicy::NonCacheable(unstored(failed)),
                Vec::new(),
            ),
        }
    }

    fn into_cached(self) -> Self::IntoCachedFuture {
        std::future::ready(CachePolicy::Cacheable(self))
    }

    fn from_cached(cached: Self) -> Self::FromCachedFuture {
        std::future::ready(cached)
    }
}

// =============================================================================
// Result<T, E> wrapper futures
// =============================================================================

#[doc(hidden)]
#[pin_project(project = ResultIntoCachedProj)]
pub enum ResultIntoCachedFuture<T, E>
where
    T: CacheableResponse,
{
    /// Ok variant - wraps the inner type's future
    Ok(#[pin] T::IntoCachedFuture),
    /// Err variant - contains the error to return immediately
    Err(Option<E>),
}

impl<T, E> Future for ResultIntoCachedFuture<T, E>
where
    T: CacheableResponse,
{
    type Output = CachePolicy<T::Cached, Result<T, E>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            ResultIntoCachedProj::Ok(fut) => fut.poll(cx).map(|policy| match policy {
                CachePolicy::Cacheable(res) => CachePolicy::Cacheable(res),
                CachePolicy::NonCacheable(res) => CachePolicy::NonCacheable(Ok(res)),
            }),
            ResultIntoCachedProj::Err(e) => Poll::Ready(CachePolicy::NonCacheable(Err(e
                .take()
                .expect(POLL_AFTER_READY_ERROR)))),
        }
    }
}

#[doc(hidden)]
#[pin_project]
pub struct ResultFromCachedFuture<T, E>
where
    T: CacheableResponse,
{
    #[pin]
    inner: T::FromCachedFuture,
    _marker: PhantomData<E>,
}

impl<T, E> Future for ResultFromCachedFuture<T, E>
where
    T: CacheableResponse,
{
    type Output = Result<T, E>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.project().inner.poll(cx).map(Ok)
    }
}

// =============================================================================
// Result<T, E> implementation
// =============================================================================

impl<T, E> CacheableResponse for Result<T, E>
where
    T: CacheableResponse + 'static,
    E: Send + 'static,
    T::Cached: Send,
{
    type Cached = <T as CacheableResponse>::Cached;
    type Subject = T;
    type IntoCachedFuture = ResultIntoCachedFuture<T, E>;
    type FromCachedFuture = ResultFromCachedFuture<T, E>;

    async fn cache_policy<P, EP, TE>(
        self,
        predicates: P,
        error_predicates: EP,
        tag_extractor: Option<TE>,
        config: &EntityPolicyConfig,
    ) -> (ResponseCachePolicy<Self>, Vec<crate::tag::CacheTag>)
    where
        P: Predicate<Subject = Self::Subject> + Send + Sync,
        EP: Predicate<Subject = Self::Subject> + Send + Sync,
        TE: crate::tag::TagExtractor<Subject = Self::Subject> + Send + Sync,
    {
        let response = match self {
            Ok(response) => response,
            Err(error) => return (ResponseCachePolicy::Error(Err(error)), Vec::new()),
        };
        let response = match check_error(response, &error_predicates).await {
            Ok(response) => response,
            Err(response) => return (ResponseCachePolicy::Error(Ok(response)), Vec::new()),
        };
        match predicates.check(response).await {
            Ok(PredicateResult::Cacheable(cacheable)) => {
                let (cacheable, tags) = match tag_extractor {
                    Some(te) => match te.extract_tags(cacheable).await {
                        Ok(tagged) => tagged,
                        // Without its tags the entry could not be
                        // invalidated: serve it, do not store it
                        Err(rejected) => {
                            let (res, _rejection) = rejected.into_parts();
                            return (ResponseCachePolicy::NonCacheable(Ok(res)), Vec::new());
                        }
                    },
                    None => (cacheable, Vec::new()),
                };
                match cacheable.into_cached().await {
                    CachePolicy::Cacheable(res) => (
                        ResponseCachePolicy::Cacheable(CacheValue::from_config(res, config)),
                        tags,
                    ),
                    CachePolicy::NonCacheable(res) => {
                        (ResponseCachePolicy::NonCacheable(Ok(res)), tags)
                    }
                }
            }
            Ok(PredicateResult::NonCacheable(res)) => {
                (ResponseCachePolicy::NonCacheable(Ok(res)), Vec::new())
            }
            Err(failed) => (
                ResponseCachePolicy::NonCacheable(Ok(unstored(failed))),
                Vec::new(),
            ),
        }
    }

    /// An `Err` is an upstream error; an `Ok` is one when its response reports one.
    fn is_error(&self) -> bool {
        match self {
            Ok(response) => response.is_error(),
            Err(_) => true,
        }
    }

    fn into_cached(self) -> Self::IntoCachedFuture {
        match self {
            Ok(response) => ResultIntoCachedFuture::Ok(response.into_cached()),
            Err(error) => ResultIntoCachedFuture::Err(Some(error)),
        }
    }

    fn from_cached(cached: Self::Cached) -> Self::FromCachedFuture {
        ResultFromCachedFuture {
            inner: T::from_cached(cached),
            _marker: PhantomData,
        }
    }
}
