//! Dogpile prevention via concurrency management.
//!
//! Provides `BroadcastConcurrencyManager` to prevent redundant upstream calls
//! when cache entries expire by coordinating concurrent requests.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use dashmap::DashMap;
use dashmap::mapref::entry::Entry;
use tokio::sync::broadcast::{self, error::RecvError};

use hitbox_core::{CacheValue, CacheableResponse};

use crate::CacheKey;
use crate::policy::ConcurrencyLimit;

/// Broadcast channel capacity per cache key.
/// Only one message is ever sent per channel (the outcome of the first leader that
/// finishes), so capacity of 1 is sufficient.
const CHANNEL_CAPACITY: usize = 1;

/// Why a waiting request gets no response from another request
#[derive(Debug, Clone)]
pub enum ConcurrencyError {
    /// Receiver lagged behind and missed messages. The waiter calls the upstream.
    Lagged(u64),
    /// A leading request finished, and its response is not stored, for example because
    /// it is an error. The waiter calls the upstream.
    Closed,
    /// Every leading request was cancelled before it had a response. The waiter asks the
    /// manager again, so that one waiter takes over and the others wait for it.
    Cancelled,
}

/// The right of a leading request to call the upstream for one cache key.
///
/// The request holds it until it knows its response, and then calls [`resolve`] or
/// [`close`]. A permit that is dropped without them belongs to a cancelled request: when
/// no other leader is left, the waiters must get [`ConcurrencyError::Cancelled`].
///
/// [`resolve`]: Self::resolve
/// [`close`]: Self::close
pub trait ConcurrencyPermit<T>: Send {
    /// Gives the response to the waiting requests.
    fn resolve(self: Box<Self>, cache_value: &CacheValue<T>);

    /// Tells the waiting requests that there is no response to share
    /// ([`ConcurrencyError::Closed`]).
    fn close(self: Box<Self>);
}

/// Result of concurrency check - whether to proceed with upstream call or await existing response
pub enum ConcurrencyDecision<Res>
where
    Res: CacheableResponse,
{
    /// Proceed with the upstream call as a leader, holding a permit
    Proceed(Box<dyn ConcurrencyPermit<Res::Cached>>),
    /// Proceed without a permit (no concurrency control)
    ProceedWithoutPermit,
    /// Await response from another in-flight request
    Await(Pin<Box<dyn Future<Output = Result<Res, ConcurrencyError>> + Send>>),
}

/// Trait for managing concurrent requests to prevent dogpile effect
pub trait ConcurrencyManager<Res>: Send + Sync
where
    Res: CacheableResponse,
{
    /// Check if this request should proceed to upstream or await an existing request
    fn check(
        &self,
        cache_key: &CacheKey,
        concurrency: ConcurrencyLimit,
    ) -> ConcurrencyDecision<Res>;
}

impl<Res, T> ConcurrencyManager<Res> for Arc<T>
where
    T: ConcurrencyManager<Res>,
    Res: CacheableResponse,
{
    fn check(
        &self,
        cache_key: &CacheKey,
        concurrency: ConcurrencyLimit,
    ) -> ConcurrencyDecision<Res> {
        self.as_ref().check(cache_key, concurrency)
    }
}

/// No-op implementation that always allows requests to proceed without concurrency control
#[derive(Clone)]
pub struct NoopConcurrencyManager;

impl<Res> ConcurrencyManager<Res> for NoopConcurrencyManager
where
    Res: CacheableResponse + Send + 'static,
{
    fn check(
        &self,
        _cache_key: &CacheKey,
        _concurrency: ConcurrencyLimit,
    ) -> ConcurrencyDecision<Res> {
        ConcurrencyDecision::ProceedWithoutPermit
    }
}

/// What the waiters of a group get: the response, or `None` when it is not stored.
type Outcome<T> = Option<Arc<CacheValue<T>>>;

/// The requests that share one upstream response: the leaders, and the waiters that
/// subscribe to `sender`.
struct Group<T> {
    /// Tells this group from a later one for the same key.
    id: u64,
    sender: broadcast::Sender<Outcome<T>>,
    /// Requests that hold a permit of this group.
    leaders: usize,
}

/// The groups that still wait for a response. A group leaves the map with its first
/// outcome, or when its last leader is cancelled.
struct InFlight<T> {
    groups: DashMap<CacheKey, Group<T>>,
    next_id: AtomicU64,
}

/// The place of a request in the group of its key.
enum Place<T> {
    Leader(GroupPermit<T>),
    Waiter(broadcast::Receiver<Outcome<T>>),
}

impl<T> InFlight<T> {
    /// Joins the group of the key, or starts one. At most `limit` requests lead a group.
    fn join(self: &Arc<Self>, cache_key: &CacheKey, limit: ConcurrencyLimit) -> Place<T> {
        // Use entry() API for atomic insert-if-absent to prevent race conditions
        let group_id = match self.groups.entry(cache_key.clone()) {
            Entry::Occupied(mut entry) => {
                let group = entry.get_mut();
                if group.leaders >= usize::from(limit.get()) {
                    return Place::Waiter(group.sender.subscribe());
                }
                group.leaders += 1;
                group.id
            }
            Entry::Vacant(entry) => {
                let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let (sender, _receiver) = broadcast::channel(CHANNEL_CAPACITY);
                entry.insert(Group {
                    id,
                    sender,
                    leaders: 1,
                });
                id
            }
        };
        Place::Leader(GroupPermit {
            in_flight: Arc::clone(self),
            cache_key: cache_key.clone(),
            group_id,
        })
    }
}

/// A leader of one [`Group`].
struct GroupPermit<T> {
    in_flight: Arc<InFlight<T>>,
    cache_key: CacheKey,
    group_id: u64,
}

impl<T> GroupPermit<T> {
    /// Ends the group with `outcome`. Does nothing when another leader already ended it:
    /// the key then has no group, or a newer one.
    fn finish(&self, outcome: impl FnOnce() -> Outcome<T>) {
        let group = self
            .in_flight
            .groups
            .remove_if(&self.cache_key, |_, group| group.id == self.group_id);
        if let Some((_, group)) = group {
            // An error means that no one waits
            let _ = group.sender.send(outcome());
        }
    }
}

impl<T> ConcurrencyPermit<T> for GroupPermit<T>
where
    T: Send + Sync + Clone,
{
    fn resolve(self: Box<Self>, cache_value: &CacheValue<T>) {
        // Wrap in Arc to avoid expensive clones for each subscriber
        self.finish(|| Some(Arc::new(cache_value.clone())));
    }

    fn close(self: Box<Self>) {
        self.finish(|| None);
    }
}

impl<T> Drop for GroupPermit<T> {
    /// Leaves the group. The last leader removes it, which closes the channel and wakes
    /// the waiters. After [`GroupPermit::finish`] the group is gone, so nothing happens.
    fn drop(&mut self) {
        self.in_flight
            .groups
            .remove_if_mut(&self.cache_key, |_, group| {
                if group.id != self.group_id {
                    return false;
                }
                group.leaders -= 1;
                group.leaders == 0
            });
    }
}

/// Broadcast-based concurrency manager that prevents dogpile effect with a limit per cache key
///
/// When multiple requests arrive for the same cache key:
/// - First N requests (where N = concurrency limit) proceed to upstream as leaders
/// - Subsequent requests subscribe to the broadcast channel and wait
/// - First leader to complete broadcasts the result to all waiters
/// - Waiters reconstruct the response using CacheableResponse::from_cached
/// - When every leader is cancelled, one waiter takes over and the others wait for it
pub struct BroadcastConcurrencyManager<Res>
where
    Res: CacheableResponse,
{
    in_flight: Arc<InFlight<Res::Cached>>,
}

// Manual Clone impl to avoid unnecessary Res: Clone bound
// (the derive would add it even though Arc<...> doesn't need it)
impl<Res> Clone for BroadcastConcurrencyManager<Res>
where
    Res: CacheableResponse,
{
    fn clone(&self) -> Self {
        Self {
            in_flight: Arc::clone(&self.in_flight),
        }
    }
}

impl<Res> Default for BroadcastConcurrencyManager<Res>
where
    Res: CacheableResponse,
{
    fn default() -> Self {
        Self::new()
    }
}

impl<Res> BroadcastConcurrencyManager<Res>
where
    Res: CacheableResponse,
{
    /// Creates a new broadcast-based concurrency manager.
    pub fn new() -> Self {
        Self {
            in_flight: Arc::new(InFlight {
                groups: DashMap::new(),
                next_id: AtomicU64::new(0),
            }),
        }
    }
}

impl<Res> ConcurrencyManager<Res> for BroadcastConcurrencyManager<Res>
where
    Res: CacheableResponse + Send + 'static,
    Res::Cached: Send + Sync + Clone + 'static,
{
    fn check(
        &self,
        cache_key: &CacheKey,
        concurrency: ConcurrencyLimit,
    ) -> ConcurrencyDecision<Res> {
        let mut receiver = match self.in_flight.join(cache_key, concurrency) {
            Place::Leader(permit) => return ConcurrencyDecision::Proceed(Box::new(permit)),
            Place::Waiter(receiver) => receiver,
        };
        ConcurrencyDecision::Await(Box::pin(async move {
            match receiver.recv().await {
                // Convert Res::Cached back to Res using the trait method
                Ok(Some(cache_value)) => Ok(Res::from_cached(cache_value.data().clone()).await),
                Ok(None) => Err(ConcurrencyError::Closed),
                Err(RecvError::Lagged(n)) => Err(ConcurrencyError::Lagged(n)),
                // The last leader left without an outcome
                Err(RecvError::Closed) => Err(ConcurrencyError::Cancelled),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::broadcast::error::TryRecvError;

    use super::*;

    fn in_flight() -> Arc<InFlight<u32>> {
        Arc::new(InFlight {
            groups: DashMap::new(),
            next_id: AtomicU64::new(0),
        })
    }

    fn key() -> CacheKey {
        CacheKey::from_str("key", "value")
    }

    fn lead(in_flight: &Arc<InFlight<u32>>, limit: u8) -> Box<GroupPermit<u32>> {
        match in_flight.join(&key(), ConcurrencyLimit::new(limit).unwrap()) {
            Place::Leader(permit) => Box::new(permit),
            Place::Waiter(_) => panic!("the group is full"),
        }
    }

    fn wait(in_flight: &Arc<InFlight<u32>>, limit: u8) -> broadcast::Receiver<Outcome<u32>> {
        match in_flight.join(&key(), ConcurrencyLimit::new(limit).unwrap()) {
            Place::Waiter(receiver) => receiver,
            Place::Leader(_) => panic!("the group has a free place"),
        }
    }

    #[test]
    fn every_end_of_a_group_removes_it() {
        let in_flight = in_flight();
        let value = CacheValue::new(1, None, None);

        lead(&in_flight, 1).resolve(&value);
        assert!(in_flight.groups.is_empty());
        lead(&in_flight, 1).close();
        assert!(in_flight.groups.is_empty());

        let (first, second) = (lead(&in_flight, 2), lead(&in_flight, 2));
        drop(first);
        assert_eq!(in_flight.groups.len(), 1, "one leader is left");
        drop(second);
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn waiters_see_why_the_group_ended() {
        let in_flight = in_flight();

        let (leader, mut waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        assert!(matches!(waiter.try_recv(), Err(TryRecvError::Empty)));
        leader.resolve(&CacheValue::new(7, None, None));
        let outcome = waiter.try_recv().unwrap();
        assert_eq!(outcome.map(|value| *value.data()), Some(7));

        let (leader, mut waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        leader.close();
        assert!(matches!(waiter.try_recv(), Ok(None)));

        let (leader, mut waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        drop(leader);
        assert!(matches!(waiter.try_recv(), Err(TryRecvError::Closed)));
    }

    #[test]
    fn a_late_leader_leaves_a_newer_group_alone() {
        let in_flight = in_flight();
        let value = CacheValue::new(1, None, None);
        let late = [
            (lead(&in_flight, 4), lead(&in_flight, 4)),
            (lead(&in_flight, 4), lead(&in_flight, 4)),
        ];
        let [(first, resolves), (closes, cancelled)] = late;
        first.resolve(&value);

        let _leader = lead(&in_flight, 1);
        let mut waiter = wait(&in_flight, 1);
        resolves.resolve(&value);
        closes.close();
        drop(cancelled);

        assert!(matches!(waiter.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(in_flight.groups.get(&key()).unwrap().leaders, 1);
    }
}
