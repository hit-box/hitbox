//! Selective FSM transition types.
//!
//! Transition enums represent the possible outcomes from each state's `.transition()` method.
//! Each transition enum has an `.into_state()` method to convert to the outer `SelectiveState` enum.

#![allow(missing_docs)]

use futures::future::BoxFuture;
use tracing::Span;

use super::states::{CheckPredicate, Checked, ExtractKey, Extracted, Passthrough, SelectiveState};

// =============================================================================
// CheckPredicateTransition
// =============================================================================

/// Transitions from CheckPredicate state.
pub enum CheckPredicateTransition<'a, Req, UF> {
    /// Request matched — extract cache key and request tags from this config.
    ExtractKey {
        extract_future: BoxFuture<'a, Extracted<Req>>,
        config_index: usize,
    },
    /// Request did not match — try the next enabled config.
    NextConfig {
        predicate_future: BoxFuture<'a, Checked<Req>>,
        config_index: usize,
    },
    /// No more configs to try — pass through to upstream.
    Passthrough { upstream_future: UF },
    /// The request predicates failed — pass through to upstream without trying the
    /// next config.
    Failed { upstream_future: UF },
}

impl<'a, Req, UF> CheckPredicateTransition<'a, Req, UF> {
    pub fn into_state<Inner>(self, parent: &Span) -> SelectiveState<'a, Inner, Req, UF> {
        match self {
            CheckPredicateTransition::ExtractKey {
                extract_future,
                config_index,
            } => SelectiveState::ExtractKey {
                extract_future,
                state: Some(ExtractKey::new(config_index, parent)),
            },
            CheckPredicateTransition::NextConfig {
                predicate_future,
                config_index,
            } => SelectiveState::CheckPredicate {
                predicate_future,
                state: Some(CheckPredicate::new(config_index, parent)),
            },
            CheckPredicateTransition::Passthrough { upstream_future } => {
                SelectiveState::Passthrough {
                    upstream_future,
                    state: Some(Passthrough::new(parent)),
                }
            }
            CheckPredicateTransition::Failed { upstream_future } => SelectiveState::Passthrough {
                upstream_future,
                state: Some(Passthrough::rejected(parent)),
            },
        }
    }
}

// =============================================================================
// ExtractKeyTransition
// =============================================================================

/// Transitions from ExtractKey state.
pub enum ExtractKeyTransition<Inner, UF> {
    /// Cache key extracted — delegate to CacheFuture.
    RunCacheFuture { inner: Inner },
    /// An extractor rejected the key or the request tags — pass through to upstream.
    Passthrough { upstream_future: UF },
}

impl<Inner, UF> ExtractKeyTransition<Inner, UF> {
    pub fn into_state<'a, Req>(self, parent: &Span) -> SelectiveState<'a, Inner, Req, UF> {
        match self {
            ExtractKeyTransition::RunCacheFuture { inner } => {
                SelectiveState::RunCacheFuture { inner }
            }
            ExtractKeyTransition::Passthrough { upstream_future } => SelectiveState::Passthrough {
                upstream_future,
                state: Some(Passthrough::rejected(parent)),
            },
        }
    }
}
