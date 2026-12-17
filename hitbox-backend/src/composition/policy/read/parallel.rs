//! Parallel read policy implementation.
//!
//! This policy queries both L1 and L2 simultaneously and waits for both to complete,
//! preferring the response with the longest remaining TTL (freshest data).

use async_trait::async_trait;
use hitbox_core::{BoxContext, CacheContext, CacheKey, CacheValue, Offload};
use std::future::Future;

use super::{CompositionReadPolicy, ReadResult};
use crate::composition::CompositionLayer;

/// Parallel read policy: Query both L1 and L2 in parallel, prefer freshest data (by TTL).
///
/// This strategy provides:
/// - Freshness guarantee (returns data with longest remaining TTL)
/// - Cache warming (keeps both layers hot)
/// - Observability into both layer performance
/// - Natural cache coherency (prefers recently updated data)
///
/// # Behavior
/// 1. Start both `read_l1(key)` and `read_l2(key)` in parallel
/// 2. Wait for **both** to complete
/// 3. Compare expire times and prefer the response with the **latest** one
/// 4. Fall back to any available value if one layer misses/errors
///
/// # TTL Comparison Rules
/// When both L1 and L2 have data:
/// - Compare `CacheValue::expire()`, to the millisecond
/// - Prefer response with longer TTL (fresher data)
/// - If one has no expiry (`None` TTL), prefer it (infinite freshness)
/// - If TTLs are equal, prefer L1 (tie-breaker)
/// - If both have no expiry, prefer L1 (tie-breaker)
///
/// # Tradeoffs
/// - **Pros**: Freshness guarantee, handles L1/L2 consistency naturally, production-viable
/// - **Cons**: 2x backend load, latency limited by slower backend
///
/// # Use Cases
/// - Production systems where data freshness is critical
/// - Multi-region setups where L2 may get updated first
/// - Cache warming while ensuring freshest data
/// - Validating L1/L2 consistency
/// - Monitoring both layer health
///
/// # Note
/// Unlike `RaceReadPolicy`, this policy always waits for both backends to complete,
/// making it slower but providing freshness guarantees and better observability.
#[derive(Debug, Clone, Copy, Default)]
pub struct ParallelReadPolicy;

impl ParallelReadPolicy {
    /// Create a new parallel read policy.
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl CompositionReadPolicy for ParallelReadPolicy {
    #[tracing::instrument(skip(self, key, read_l1, read_l2, _offload), level = "trace")]
    async fn execute_with<T, E, F1, F2, Fut1, Fut2, O>(
        &self,
        key: CacheKey,
        read_l1: F1,
        read_l2: F2,
        _offload: &O,
    ) -> Result<ReadResult<T>, E>
    where
        T: Send + 'static,
        E: Send + std::fmt::Debug + 'static,
        F1: FnOnce(CacheKey) -> Fut1 + Send,
        F2: FnOnce(CacheKey) -> Fut2 + Send,
        Fut1: Future<Output = (Result<Option<CacheValue<T>>, E>, BoxContext)> + Send + 'static,
        Fut2: Future<Output = (Result<Option<CacheValue<T>>, E>, BoxContext)> + Send + 'static,
        O: Offload<'static>,
    {
        // Query both in parallel and wait for both to complete
        let ((l1_result, l1_ctx), (l2_result, l2_ctx)) =
            futures::join!(read_l1(key.clone()), read_l2(key));

        // Aggregate results, preferring freshest data (by TTL)
        match (l1_result, l2_result) {
            // Both hit - compare TTLs to select freshest
            (Ok(Some(l1_value)), Ok(Some(l2_value))) => {
                // Prefer the later expire time, or L1 on tie. Some backends store it in
                // milliseconds, so a finer comparison finds no tie between two copies.
                let expire = |value: &CacheValue<T>| value.expire().map(|at| at.timestamp_millis());
                match (expire(&l1_value), expire(&l2_value)) {
                    (Some(l1_expire), Some(l2_expire)) if l2_expire > l1_expire => {
                        tracing::trace!("Both hit, preferring L2 (fresher TTL)");
                        Ok(ReadResult {
                            value: Some(l2_value),
                            source: CompositionLayer::L2,
                            context: l2_ctx,
                        })
                    }
                    (Some(_), None) => {
                        tracing::trace!("Both hit, preferring L2 (no expiry)");
                        Ok(ReadResult {
                            value: Some(l2_value),
                            source: CompositionLayer::L2,
                            context: l2_ctx,
                        })
                    }
                    _ => {
                        // L1 >= L2, or L1 has no expiry, or both no expiry - prefer L1
                        tracing::trace!("Both hit, preferring L1 (fresher or equal TTL)");
                        Ok(ReadResult {
                            value: Some(l1_value),
                            source: CompositionLayer::L1,
                            context: l1_ctx,
                        })
                    }
                }
            }
            // L1 hit, L2 miss/error
            (Ok(Some(value)), _) => {
                tracing::trace!("L1 hit, L2 miss/error");
                Ok(ReadResult {
                    value: Some(value),
                    source: CompositionLayer::L1,
                    context: l1_ctx,
                })
            }
            // L2 hit, L1 miss/error
            (_, Ok(Some(value))) => {
                tracing::trace!("L2 hit, L1 miss/error");
                Ok(ReadResult {
                    value: Some(value),
                    source: CompositionLayer::L2,
                    context: l2_ctx,
                })
            }
            // Both miss
            (Ok(None), Ok(None)) => {
                tracing::trace!("Both layers miss");
                Ok(ReadResult {
                    value: None,
                    source: CompositionLayer::L2,
                    context: CacheContext::default().boxed(),
                })
            }
            // Both error
            (Err(e1), Err(e2)) => {
                tracing::error!(l1_error = ?e1, l2_error = ?e2, "Both layers failed");
                Err(e2)
            }
            // One error, one miss
            (Ok(None), Err(e)) | (Err(e), Ok(None)) => {
                tracing::warn!(error = ?e, "One layer failed, one missed");
                Ok(ReadResult {
                    value: None,
                    source: CompositionLayer::L2,
                    context: CacheContext::default().boxed(),
                })
            }
        }
    }
}
