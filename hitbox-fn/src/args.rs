//! Argument wrapper for function caching.

use std::future::Future;
use std::pin::Pin;

use hitbox::{
    CachePolicy, CacheablePolicyData, CacheableRequest, Extractor, KeyPart, NonCacheableRequest,
    Predicate, RequestCachePolicy,
    predicate::PredicateResult,
    tag::{CacheTag, TagExtractor},
};

use crate::KeyExtract;

/// Wrapper for function arguments included in cache key extraction.
///
/// This type wraps arguments that should contribute to the cache key.
/// The inner type must implement `KeyExtract`.
///
/// The parameter name is used to disambiguate cache keys:
/// - Single inner `KeyPart` → key is replaced with the parameter name
/// - Multiple inner `KeyParts` → each key is prefixed with `"param_name."`
#[derive(Clone, Debug)]
pub struct Arg<T> {
    name: &'static str,
    value: T,
}

impl<T> Arg<T> {
    /// Create a new named argument that will be included in the cache key.
    pub fn new(name: &'static str, value: T) -> Self {
        Self { name, value }
    }

    /// Get a reference to the inner value.
    pub fn value(&self) -> &T {
        &self.value
    }

    /// Unwrap and return the inner value.
    pub fn into_value(self) -> T {
        self.value
    }
}

impl<T: KeyExtract> KeyExtract for Arg<T> {
    fn extract(&self) -> Vec<KeyPart> {
        let inner = self.value.extract();
        if inner.len() == 1 {
            inner.into_iter().map(|p| p.with_key(self.name)).collect()
        } else {
            inner.into_iter().map(|p| p.prefixed(self.name)).collect()
        }
    }
}

/// Wrapper for function arguments excluded from cache key extraction.
///
/// This type wraps arguments that should NOT contribute to the cache key.
/// The inner type does NOT need to implement `KeyExtract`.
///
/// Useful for skipping types like database connections, request contexts,
/// or other non-cacheable dependencies.
#[derive(Clone, Debug)]
pub struct Skipped<T>(T);

impl<T> Skipped<T> {
    /// Create a new skipped argument that will be excluded from the cache key.
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Get a reference to the inner value.
    pub fn value(&self) -> &T {
        &self.0
    }

    /// Unwrap and return the inner value.
    pub fn into_value(self) -> T {
        self.0
    }
}

impl<T> KeyExtract for Skipped<T> {
    fn extract(&self) -> Vec<KeyPart> {
        vec![]
    }

    /// No group: the argument is skipped in every call, so a group would always
    /// be empty and tell keys of the function apart in no case.
    fn extract_groups(&self) -> Vec<Vec<KeyPart>> {
        vec![]
    }
}

/// Wrapper around tuple to satisfy orphan rule.
///
/// This wrapper enables implementing hitbox traits for tuples of function arguments.
/// Without this wrapper, we couldn't implement foreign traits (`CacheableRequest`, etc.)
/// for foreign types (tuples).
#[derive(Clone, Debug)]
pub struct Args<T>(pub T);

impl<T> Args<T> {
    /// Create a new Args wrapper.
    pub fn new(inner: T) -> Self {
        Self(inner)
    }

    /// Unwrap and return the inner value.
    pub fn into_inner(self) -> T {
        self.0
    }
}

// CacheableRequest implementations for Args<tuples>

macro_rules! impl_cacheable_request_for_args {
    () => {
        impl CacheableRequest for Args<()> {
            type CachePolicyFuture<'a, P, E, TE>
                = Pin<Box<dyn Future<Output = (RequestCachePolicy<Self>, Vec<CacheTag>)> + Send + 'a>>
            where
                Self: 'a,
                P: Predicate<Subject = Self> + Send + Sync + 'a,
                E: Extractor<Subject = Self> + Send + Sync + 'a,
                TE: TagExtractor<Subject = Self> + Send + Sync + 'a;

            fn cache_policy<'a, P, E, TE>(
                self,
                predicates: P,
                extractors: E,
                tag_extractor: Option<TE>,
            ) -> Self::CachePolicyFuture<'a, P, E, TE>
            where
                Self: 'a,
                P: Predicate<Subject = Self> + Send + Sync + 'a,
                E: Extractor<Subject = Self> + Send + Sync + 'a,
                TE: TagExtractor<Subject = Self> + Send + Sync + 'a,
            {
                Box::pin(async move {
                    match predicates.check(self).await {
                        Ok(PredicateResult::Cacheable(subject)) => {
                            let (subject, key) = match extractors.get(subject).await {
                                Ok(parts) => parts.into_cache_key(),
                                Err(rejected) => {
                                    return (
                                        CachePolicy::NonCacheable(NonCacheableRequest::key_rejected(
                                            rejected,
                                        )),
                                        Vec::new(),
                                    );
                                }
                            };
                            let (subject, tags) = match tag_extractor {
                                Some(te) => match te.extract_tags(subject).await {
                                    Ok(tagged) => tagged,
                                    Err(rejected) => {
                                        return (
                                            CachePolicy::NonCacheable(
                                                NonCacheableRequest::tag_rejected(rejected),
                                            ),
                                            Vec::new(),
                                        );
                                    }
                                },
                                None => (subject, Vec::new()),
                            };
                            (
                                CachePolicy::Cacheable(CacheablePolicyData::new(key, subject)),
                                tags,
                            )
                        }
                        Ok(PredicateResult::NonCacheable(subject)) => (
                            CachePolicy::NonCacheable(NonCacheableRequest::by_predicate(subject)),
                            Vec::new(),
                        ),
                        Err(failed) => (
                            CachePolicy::NonCacheable(NonCacheableRequest::predicate_failed(failed)),
                            Vec::new(),
                        ),
                    }
                })
            }
        }
    };
    ($($T:ident),+) => {
        impl<$($T: Send + Sync),+> CacheableRequest for Args<($($T,)+)> {
            type CachePolicyFuture<'a, P, E, TE>
                = Pin<Box<dyn Future<Output = (RequestCachePolicy<Self>, Vec<CacheTag>)> + Send + 'a>>
            where
                Self: 'a,
                P: Predicate<Subject = Self> + Send + Sync + 'a,
                E: Extractor<Subject = Self> + Send + Sync + 'a,
                TE: TagExtractor<Subject = Self> + Send + Sync + 'a;

            fn cache_policy<'a, P, E, TE>(
                self,
                predicates: P,
                extractors: E,
                tag_extractor: Option<TE>,
            ) -> Self::CachePolicyFuture<'a, P, E, TE>
            where
                Self: 'a,
                P: Predicate<Subject = Self> + Send + Sync + 'a,
                E: Extractor<Subject = Self> + Send + Sync + 'a,
                TE: TagExtractor<Subject = Self> + Send + Sync + 'a,
            {
                Box::pin(async move {
                    match predicates.check(self).await {
                        Ok(PredicateResult::Cacheable(subject)) => {
                            let (subject, key) = match extractors.get(subject).await {
                                Ok(parts) => parts.into_cache_key(),
                                Err(rejected) => {
                                    return (
                                        CachePolicy::NonCacheable(NonCacheableRequest::key_rejected(
                                            rejected,
                                        )),
                                        Vec::new(),
                                    );
                                }
                            };
                            let (subject, tags) = match tag_extractor {
                                Some(te) => match te.extract_tags(subject).await {
                                    Ok(tagged) => tagged,
                                    Err(rejected) => {
                                        return (
                                            CachePolicy::NonCacheable(
                                                NonCacheableRequest::tag_rejected(rejected),
                                            ),
                                            Vec::new(),
                                        );
                                    }
                                },
                                None => (subject, Vec::new()),
                            };
                            (
                                CachePolicy::Cacheable(CacheablePolicyData::new(key, subject)),
                                tags,
                            )
                        }
                        Ok(PredicateResult::NonCacheable(subject)) => (
                            CachePolicy::NonCacheable(NonCacheableRequest::by_predicate(subject)),
                            Vec::new(),
                        ),
                        Err(failed) => (
                            CachePolicy::NonCacheable(NonCacheableRequest::predicate_failed(failed)),
                            Vec::new(),
                        ),
                    }
                })
            }
        }
    };
}

impl_cacheable_request_for_args!();
impl_cacheable_request_for_args!(T0);
impl_cacheable_request_for_args!(T0, T1);
impl_cacheable_request_for_args!(T0, T1, T2);
impl_cacheable_request_for_args!(T0, T1, T2, T3);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5, T6);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5, T6, T7);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5, T6, T7, T8);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5, T6, T7, T8, T9);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10);
impl_cacheable_request_for_args!(T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11);
