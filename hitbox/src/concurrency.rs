//! Dogpile prevention via concurrency management.
//!
//! Provides `BroadcastConcurrencyManager` to prevent redundant upstream calls
//! when cache entries expire by coordinating concurrent requests.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::Utc;
use dashmap::DashMap;
use tokio::sync::watch;

use hitbox_core::{CacheValue, CacheableResponse};

use crate::CacheKey;
use crate::policy::ConcurrencyLimit;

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
/// The request calls [`resolve`] or [`close`] when it knows its response. After
/// [`resolve`] it keeps the permit until the response is stored, and then drops it. A
/// permit that is dropped without either belongs to a cancelled request: when no other
/// leader is left, the waiters must get [`ConcurrencyError::Cancelled`].
///
/// [`resolve`]: Self::resolve
/// [`close`]: Self::close
pub trait ConcurrencyPermit<T>: Send {
    /// Gives the response to the waiting requests, and to each request that asks the
    /// manager until the permit is dropped: the cache does not have the response yet.
    fn resolve(&mut self, cache_value: &CacheValue<T>);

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

/// What the requests of a group wait for.
enum Progress<T> {
    /// A leader has no response yet.
    Running,
    /// Every leader was cancelled. The next request that joins the group leads it.
    Vacant,
    /// A leader has the response and stores it.
    Response(Arc<CacheValue<T>>),
    /// A leader has a response that is not stored, so there is none to share.
    NotStored,
}

/// The requests that share one upstream response.
struct Group<T> {
    /// Tells this group from a later one for the same key.
    id: u64,
    progress: watch::Sender<Progress<T>>,
    /// Requests that hold a permit of this group.
    leaders: usize,
    /// Requests that wait for the response.
    waiters: usize,
}

impl<T> Group<T> {
    /// Another leader can finish at any time, so only a vacant group changes its progress.
    fn add_leader(&mut self) {
        self.leaders += 1;
        self.progress.send_if_modified(|progress| {
            if matches!(progress, Progress::Vacant) {
                *progress = Progress::Running;
            }
            // The waiters wait for the outcome only
            false
        });
    }

    fn has_response(&self) -> bool {
        matches!(*self.progress.borrow(), Progress::Response(_))
    }

    /// A group that has nothing for a new request. A response can expire while a slow
    /// backend stores it.
    fn is_over(&self) -> bool {
        match &*self.progress.borrow() {
            Progress::Running | Progress::Vacant => false,
            Progress::Response(value) => value.expire().is_some_and(|expire| expire <= Utc::now()),
            Progress::NotStored => true,
        }
    }
}

/// The current group of each key. A group leaves the map when its response is stored, or
/// is known not to be, and when its last request is cancelled.
struct InFlight<T> {
    groups: DashMap<CacheKey, Group<T>>,
    next_id: AtomicU64,
}

/// The place of a request in the group of its key.
enum Place<T> {
    Leader(GroupPermit<T>),
    Waiter(GroupWaiter<T>),
}

impl<T> InFlight<T> {
    fn new() -> Self {
        Self {
            groups: DashMap::new(),
            next_id: AtomicU64::new(0),
        }
    }

    fn new_group(&self) -> Group<T> {
        Group {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            progress: watch::Sender::new(Progress::Running),
            leaders: 0,
            waiters: 0,
        }
    }

    /// Joins the group of the key, or starts one. At most `limit` requests lead a group,
    /// and none joins as a leader once the group has a response.
    fn join(self: &Arc<Self>, cache_key: &CacheKey, limit: ConcurrencyLimit) -> Place<T> {
        // The entry locks the key, so two requests never start a group each
        let mut group = self
            .groups
            .entry(cache_key.clone())
            .or_insert_with(|| self.new_group());
        if group.is_over() {
            // The requests of the old group keep its outcome
            *group = self.new_group();
        }
        let member = Member {
            in_flight: Arc::clone(self),
            cache_key: cache_key.clone(),
            group_id: group.id,
        };
        if group.has_response() || group.leaders >= usize::from(limit.get()) {
            group.waiters += 1;
            return Place::Waiter(GroupWaiter {
                progress: group.progress.subscribe(),
                member,
            });
        }
        group.add_leader();
        Place::Leader(GroupPermit {
            progress: group.progress.clone(),
            member,
            finished: false,
        })
    }
}

/// A request in one [`Group`].
struct Member<T> {
    in_flight: Arc<InFlight<T>>,
    cache_key: CacheKey,
    group_id: u64,
}

impl<T> Member<T> {
    /// Takes the request out of its group with `leave`, which tells whether the group
    /// ends. Does nothing when the key has no group any more, or a newer one.
    fn leave(&self, leave: impl FnOnce(&mut Group<T>) -> bool) {
        self.in_flight
            .groups
            .remove_if_mut(&self.cache_key, |_, group| {
                group.id == self.group_id && leave(group)
            });
    }
}

/// A leader of one [`Group`].
struct GroupPermit<T> {
    member: Member<T>,
    progress: watch::Sender<Progress<T>>,
    /// The outcome of the group is from this leader, so the group ends with it.
    finished: bool,
}

impl<T> GroupPermit<T> {
    fn is_running(&self) -> bool {
        matches!(*self.progress.borrow(), Progress::Running)
    }

    /// Gives the group its outcome, unless another leader was faster.
    fn finish(&mut self, outcome: Progress<T>) {
        self.finished |= self.progress.send_if_modified(|progress| {
            let first = matches!(progress, Progress::Running);
            if first {
                *progress = outcome;
            }
            first
        });
    }
}

impl<T> ConcurrencyPermit<T> for GroupPermit<T>
where
    T: Send + Sync + Clone,
{
    fn resolve(&mut self, cache_value: &CacheValue<T>) {
        // A leader that comes too late saves the copy
        if self.is_running() {
            self.finish(Progress::Response(Arc::new(cache_value.clone())));
        }
    }

    fn close(mut self: Box<Self>) {
        self.finish(Progress::NotStored);
    }
}

impl<T> Drop for GroupPermit<T> {
    fn drop(&mut self) {
        self.member.leave(|group| {
            group.leaders -= 1;
            if self.finished {
                return true;
            }
            if group.leaders > 0 {
                return false;
            }
            group.progress.send_replace(Progress::Vacant);
            group.waiters == 0
        });
    }
}

/// A request that waits for the response of one [`Group`].
struct GroupWaiter<T> {
    member: Member<T>,
    progress: watch::Receiver<Progress<T>>,
}

impl<T> GroupWaiter<T> {
    /// The channel keeps the last progress, so a waiter that wakes late still gets the
    /// outcome, also when a leader was cancelled before.
    async fn outcome(mut self) -> Result<Arc<CacheValue<T>>, ConcurrencyError> {
        let progress = self
            .progress
            .wait_for(|progress| !matches!(progress, Progress::Running))
            .await;
        match progress.as_deref() {
            Ok(Progress::Response(cache_value)) => Ok(Arc::clone(cache_value)),
            Ok(Progress::NotStored) => Err(ConcurrencyError::Closed),
            Ok(Progress::Vacant | Progress::Running) | Err(_) => Err(ConcurrencyError::Cancelled),
        }
    }
}

impl<T> Drop for GroupWaiter<T> {
    fn drop(&mut self) {
        self.member.leave(|group| {
            group.waiters -= 1;
            group.leaders == 0 && group.waiters == 0
        });
    }
}

/// Broadcast-based concurrency manager that prevents dogpile effect with a limit per cache key
///
/// When multiple requests arrive for the same cache key:
/// - First N requests (where N = concurrency limit) proceed to upstream as leaders
/// - Subsequent requests subscribe to the progress of the leaders and wait
/// - First leader to complete gives the result to all waiters, and to each request that
///   comes before the cache has it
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
            in_flight: Arc::new(InFlight::new()),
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
        let waiter = match self.in_flight.join(cache_key, concurrency) {
            Place::Leader(permit) => return ConcurrencyDecision::Proceed(Box::new(permit)),
            Place::Waiter(waiter) => waiter,
        };
        ConcurrencyDecision::Await(Box::pin(async move {
            let cache_value = waiter.outcome().await?;
            // Convert Res::Cached back to Res using the trait method
            Ok(Res::from_cached(cache_value.data().clone()).await)
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::TimeDelta;
    use futures::FutureExt;
    use futures::future::join_all;
    use tokio::task::yield_now;
    use tokio::time::timeout;

    use super::*;

    type Waited = Option<Result<u32, ConcurrencyError>>;

    fn key() -> CacheKey {
        CacheKey::from_str("key", "value")
    }

    fn value(data: u32) -> CacheValue<u32> {
        CacheValue::new(data, None, None)
    }

    fn lead(in_flight: &Arc<InFlight<u32>>, limit: u8) -> Box<GroupPermit<u32>> {
        match in_flight.join(&key(), ConcurrencyLimit::new(limit).unwrap()) {
            Place::Leader(permit) => Box::new(permit),
            Place::Waiter(_) => panic!("the request waits"),
        }
    }

    fn wait(in_flight: &Arc<InFlight<u32>>, limit: u8) -> GroupWaiter<u32> {
        match in_flight.join(&key(), ConcurrencyLimit::new(limit).unwrap()) {
            Place::Waiter(waiter) => waiter,
            Place::Leader(_) => panic!("the request leads"),
        }
    }

    /// What the waiter gets now, or `None` when it has to wait.
    fn poll(waiter: GroupWaiter<u32>) -> Waited {
        let outcome = waiter.outcome().now_or_never()?;
        Some(outcome.map(|value| *value.data()))
    }

    #[test]
    fn every_end_of_a_group_removes_it() {
        let in_flight = Arc::new(InFlight::new());

        let mut permit = lead(&in_flight, 1);
        permit.resolve(&value(1));
        assert_eq!(in_flight.groups.len(), 1, "the response is not stored yet");
        drop(permit);
        assert!(in_flight.groups.is_empty());

        lead(&in_flight, 1).close();
        assert!(in_flight.groups.is_empty());

        let (first, second) = (lead(&in_flight, 2), lead(&in_flight, 2));
        drop(first);
        assert_eq!(in_flight.groups.len(), 1, "one leader is left");
        drop(second);
        assert!(in_flight.groups.is_empty());

        let (leader, first, second) = (
            lead(&in_flight, 1),
            wait(&in_flight, 1),
            wait(&in_flight, 1),
        );
        drop(first);
        drop(leader);
        assert_eq!(in_flight.groups.len(), 1, "one waiter is left");
        drop(second);
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn waiters_see_why_the_group_ended() {
        let in_flight = Arc::new(InFlight::new());

        let (mut leader, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        assert!(poll(wait(&in_flight, 1)).is_none());
        leader.resolve(&value(7));
        assert!(matches!(poll(waiter), Some(Ok(7))));
        drop(leader);

        let (leader, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        leader.close();
        assert!(matches!(poll(waiter), Some(Err(ConcurrencyError::Closed))));

        let (leader, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        drop(leader);
        assert!(matches!(
            poll(waiter),
            Some(Err(ConcurrencyError::Cancelled))
        ));
    }

    #[test]
    fn a_new_request_gets_the_response_until_it_is_stored() {
        let in_flight = Arc::new(InFlight::new());
        let (mut first, second) = (lead(&in_flight, 3), lead(&in_flight, 3));
        first.resolve(&value(7));

        // A third leader would fit the limit
        assert!(matches!(poll(wait(&in_flight, 3)), Some(Ok(7))));
        drop(second);
        assert!(matches!(poll(wait(&in_flight, 3)), Some(Ok(7))));

        let late = wait(&in_flight, 3);
        drop(first);
        assert!(matches!(poll(late), Some(Ok(7))));
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn the_first_response_wins() {
        let in_flight = Arc::new(InFlight::new());
        let [mut first, mut second, third] = [(); 3].map(|()| lead(&in_flight, 3));
        first.resolve(&value(1));
        second.resolve(&value(2));
        drop(second);
        third.close();

        assert!(matches!(poll(wait(&in_flight, 3)), Some(Ok(1))));
        drop(first);
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn an_expired_response_is_not_for_a_new_request() {
        let in_flight = Arc::new(InFlight::new());
        let (mut slow, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        let expired = Utc::now() - TimeDelta::seconds(1);
        slow.resolve(&CacheValue::new(1, Some(expired), None));

        let mut leader = lead(&in_flight, 1);
        assert!(matches!(poll(waiter), Some(Ok(1))), "it came in time");
        drop(slow);
        leader.resolve(&value(2));
        assert!(matches!(poll(wait(&in_flight, 1)), Some(Ok(2))));
    }

    #[test]
    fn a_late_waiter_shares_the_response_of_the_new_leader() {
        let in_flight = Arc::new(InFlight::new());
        let cancelled = lead(&in_flight, 1);
        let (first, late) = (wait(&in_flight, 1), wait(&in_flight, 1));
        drop(cancelled);

        assert!(matches!(
            poll(first),
            Some(Err(ConcurrencyError::Cancelled))
        ));
        let mut leader = lead(&in_flight, 1);
        leader.resolve(&value(7));
        drop(leader);
        assert!(in_flight.groups.is_empty());
        assert!(matches!(poll(late), Some(Ok(7))));
    }

    #[test]
    fn a_late_leader_leaves_a_newer_group_alone() {
        let in_flight = Arc::new(InFlight::new());
        let [mut first, mut resolves, closes, cancelled] = [(); 4].map(|()| lead(&in_flight, 4));
        first.resolve(&value(1));
        drop(first);

        let _leader = lead(&in_flight, 1);
        let waiter = wait(&in_flight, 1);
        resolves.resolve(&value(1));
        drop(resolves);
        closes.close();
        drop(cancelled);

        assert!(poll(waiter).is_none());
        assert_eq!(in_flight.groups.get(&key()).unwrap().leaders, 1);
    }

    #[test]
    fn a_new_leader_keeps_a_response_that_came_meanwhile() {
        let in_flight = Arc::new(InFlight::new());
        let (mut first, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        first.resolve(&value(7));

        in_flight.groups.get_mut(&key()).unwrap().add_leader();
        assert!(matches!(poll(waiter), Some(Ok(7))));
    }

    /// A limit of 2, and some leaders are cancelled.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_of_many_threads_finish_and_leave_no_group() {
        let in_flight = Arc::new(InFlight::new());
        let limit = ConcurrencyLimit::new(2).unwrap();
        for round in 0..500 {
            let requests = (0..16).map(|request| {
                let in_flight = Arc::clone(&in_flight);
                tokio::spawn(async move {
                    loop {
                        let waiter = match in_flight.join(&key(), limit) {
                            Place::Leader(_) if request % 5 == 0 => return,
                            Place::Leader(mut permit) => {
                                yield_now().await;
                                return permit.resolve(&value(round));
                            }
                            Place::Waiter(waiter) => waiter,
                        };
                        match waiter.outcome().await {
                            Ok(value) => return assert_eq!(*value.data(), round),
                            Err(error) => {
                                assert!(matches!(error, ConcurrencyError::Cancelled));
                            }
                        }
                    }
                })
            });
            let requests = join_all(requests.collect::<Vec<_>>());
            for request in timeout(Duration::from_secs(10), requests).await.unwrap() {
                request.unwrap();
            }
            assert!(in_flight.groups.is_empty());
        }
    }
}
