//! Predicate that never matches.

use std::fmt::{self, Debug, Formatter};
use std::marker::PhantomData;

use async_trait::async_trait;

use super::{Predicate, PredicateFailed, PredicateResult};

/// A predicate that never matches: it always returns `NonCacheable`.
///
/// The default of the error predicate slot
/// ([`CacheConfig::error_predicates`](crate::CacheConfig::error_predicates)):
/// no response is an upstream error beyond the ones that report an error
/// themselves ([`CacheableResponse::is_error`](crate::CacheableResponse::is_error)).
#[derive(Clone, Copy)]
pub struct Never<S> {
    _phantom: PhantomData<fn(S) -> S>,
}

impl<S> Debug for Never<S> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Never").finish()
    }
}

impl<S> Default for Never<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S> Never<S> {
    /// Creates a new predicate that never matches.
    pub fn new() -> Self {
        Self {
            _phantom: PhantomData,
        }
    }
}

#[async_trait]
impl<S> Predicate for Never<S>
where
    S: Send,
{
    type Subject = S;

    async fn check(
        &self,
        subject: Self::Subject,
    ) -> Result<PredicateResult<Self::Subject>, PredicateFailed<Self::Subject>> {
        Ok(PredicateResult::NonCacheable(subject))
    }
}
