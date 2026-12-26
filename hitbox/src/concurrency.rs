//! Dogpile prevention via concurrency management.
//!
//! Provides `BroadcastConcurrencyManager` to prevent redundant upstream calls
//! when cache entries expire by coordinating concurrent requests.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use dashmap::DashMap;
use tokio::sync::watch;

use hitbox_core::{CacheValue, CacheableResponse};

use crate::CacheKey;
use crate::policy::ConcurrencyLimit;

/// The right of a leading request to call the upstream for one cache key.
///
/// The request calls [`resolve`] or [`close`] when it knows its response. After
/// [`resolve`] it keeps the permit until the response is stored, and then drops it. A
/// permit that is dropped without either belongs to a cancelled request: when no other
/// leader is left, waiters must lead, as many as the limit permits ([`Awaited::Lead`]).
///
/// [`resolve`]: Self::resolve
/// [`close`]: Self::close
pub trait ConcurrencyPermit<T>: Send {
    /// Gives the response to the waiting requests, and to each request that asks the
    /// manager until the permit is dropped ([`ConcurrencyDecision::Hit`]): the cache does
    /// not have the response yet.
    fn resolve(&mut self, cache_value: &CacheValue<T>);

    /// Tells the waiting requests that there is no response to share
    /// ([`Awaited::NotShared`]).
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
    /// A leader has this response and stores it now. It is a cache hit for this request,
    /// which still has to check the expiry, the stale policy and the tags.
    Hit(CacheValue<Res::Cached>),
    /// Await response from another in-flight request
    Await(Pin<Box<dyn Future<Output = Awaited<Res>> + Send>>),
}

/// What a waiting request gets
pub enum Awaited<Res>
where
    Res: CacheableResponse,
{
    /// The response of a leading request
    Response(Res),
    /// The leading requests were cancelled, and this one leads now. The waiters that the
    /// limit has no room for keep waiting.
    Lead(Box<dyn ConcurrencyPermit<Res::Cached>>),
    /// A leading request finished, and its response is not stored, for example because
    /// it is an error. This request calls the upstream without a permit.
    NotShared,
}

/// Trait for managing concurrent requests to prevent dogpile effect
pub trait ConcurrencyManager<Res>: Send + Sync
where
    Res: CacheableResponse,
{
    /// Check if this request should proceed to upstream or await an existing request
    ///
    /// `refused` is the creation time of a response that this request has seen and cannot
    /// use, because it expired or one of its tags was invalidated. The manager must not
    /// answer with a [`Hit`](ConcurrencyDecision::Hit) that is not newer.
    fn check(
        &self,
        cache_key: &CacheKey,
        concurrency: ConcurrencyLimit,
        refused: Option<DateTime<Utc>>,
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
        refused: Option<DateTime<Utc>>,
    ) -> ConcurrencyDecision<Res> {
        self.as_ref().check(cache_key, concurrency, refused)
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
        _refused: Option<DateTime<Utc>>,
    ) -> ConcurrencyDecision<Res> {
        ConcurrencyDecision::ProceedWithoutPermit
    }
}

/// What the requests of a group wait for.
enum Progress<T> {
    /// A leader has no response yet.
    Running,
    /// Every leader was cancelled. The waiters wake, and as many as the limit permits
    /// lead next. A new request can be faster.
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

    /// Whether one more request can call the upstream for this group.
    fn has_room(&self, limit: ConcurrencyLimit) -> bool {
        let no_outcome = matches!(
            *self.progress.borrow(),
            Progress::Running | Progress::Vacant
        );
        no_outcome && self.leaders < usize::from(limit.get())
    }

    /// The response that a leader stores now.
    fn response(&self) -> Option<Arc<CacheValue<T>>> {
        match &*self.progress.borrow() {
            Progress::Response(value) => Some(Arc::clone(value)),
            Progress::Running | Progress::Vacant | Progress::NotStored => None,
        }
    }

    /// A group that has nothing for a request that `refused` a response of this time.
    fn is_over(&self, refused: Option<DateTime<Utc>>) -> bool {
        match &*self.progress.borrow() {
            Progress::Running | Progress::Vacant => false,
            Progress::Response(value) => refused.is_some_and(|refused| value.created() <= refused),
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
    /// It needs no place: a leader stores this response now.
    Hit(Arc<CacheValue<T>>),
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

    /// Joins the group of the key, or starts one. At most `limit` requests lead a group.
    /// A group that has a response gives it to the request, unless the request `refused`
    /// this response: then the request starts the next group.
    fn join(
        self: &Arc<Self>,
        cache_key: &CacheKey,
        limit: ConcurrencyLimit,
        refused: Option<DateTime<Utc>>,
    ) -> Place<T> {
        // The entry locks the key, so two requests never start a group each
        let mut group = self
            .groups
            .entry(cache_key.clone())
            .or_insert_with(|| self.new_group());
        if group.is_over(refused) {
            // The requests of the old group keep its outcome
            *group = self.new_group();
        }
        if let Some(response) = group.response() {
            return Place::Hit(response);
        }
        let member = Member {
            in_flight: Arc::clone(self),
            cache_key: cache_key.clone(),
            group_id: group.id,
        };
        if !group.has_room(limit) {
            group.waiters += 1;
            return Place::Waiter(GroupWaiter {
                progress: group.progress.subscribe(),
                member: Some(member),
                limit,
            });
        }
        group.add_leader();
        Place::Leader(GroupPermit {
            progress: group.progress.clone(),
            member,
            finished: false,
        })
    }

    /// Makes a waiter a leader of its group, if the limit has room.
    fn take_over(
        &self,
        member: &Member<T>,
        limit: ConcurrencyLimit,
    ) -> Option<watch::Sender<Progress<T>>> {
        let mut group = self.groups.get_mut(&member.cache_key)?;
        if group.id != member.group_id || !group.has_room(limit) {
            return None;
        }
        group.waiters -= 1;
        group.add_leader();
        Some(group.progress.clone())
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
    /// `None` when the request leads the group now.
    member: Option<Member<T>>,
    progress: watch::Receiver<Progress<T>>,
    limit: ConcurrencyLimit,
}

/// What a [`GroupWaiter`] gets.
enum Outcome<T> {
    Response(Arc<CacheValue<T>>),
    Lead(GroupPermit<T>),
    NotShared,
}

impl<T> GroupWaiter<T> {
    /// The channel keeps the last progress, so a waiter that wakes late still gets the
    /// outcome, also when a leader was cancelled before.
    async fn outcome(mut self) -> Outcome<T> {
        loop {
            // `take_over` locks the key and then the channel, so this borrow ends first
            match &*self.progress.borrow_and_update() {
                Progress::Response(cache_value) => {
                    return Outcome::Response(Arc::clone(cache_value));
                }
                Progress::NotStored => return Outcome::NotShared,
                Progress::Running | Progress::Vacant => {}
            }
            if let Some(permit) = self.take_over() {
                return Outcome::Lead(permit);
            }
            if self.progress.changed().await.is_err() {
                // Not reached: a group with a waiter keeps its channel until the outcome
                return Outcome::NotShared;
            }
        }
    }

    /// Makes the waiter a leader, if the limit has room. The waiter never leaves its
    /// group for this, so it cannot miss a response of the group.
    fn take_over(&mut self) -> Option<GroupPermit<T>> {
        let member = self.member.as_ref()?;
        let progress = member.in_flight.take_over(member, self.limit)?;
        Some(GroupPermit {
            member: self.member.take()?,
            progress,
            finished: false,
        })
    }
}

impl<T> Drop for GroupWaiter<T> {
    fn drop(&mut self) {
        if let Some(member) = &self.member {
            member.leave(|group| {
                group.waiters -= 1;
                group.leaders == 0 && group.waiters == 0
            });
        }
    }
}

/// Broadcast-based concurrency manager that prevents dogpile effect with a limit per cache key
///
/// When multiple requests arrive for the same cache key:
/// - First N requests (where N = concurrency limit) proceed to upstream as leaders
/// - Subsequent requests subscribe to the progress of the leaders and wait
/// - First leader to complete gives the result to all waiters
/// - Waiters reconstruct the response using CacheableResponse::from_cached
/// - A request that comes before the cache has this result gets it as a cache hit
/// - When every leader is cancelled, up to N waiters take over and the others wait for them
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
        refused: Option<DateTime<Utc>>,
    ) -> ConcurrencyDecision<Res> {
        let waiter = match self.in_flight.join(cache_key, concurrency, refused) {
            Place::Leader(permit) => return ConcurrencyDecision::Proceed(Box::new(permit)),
            Place::Hit(response) => return ConcurrencyDecision::Hit(CacheValue::clone(&response)),
            Place::Waiter(waiter) => waiter,
        };
        ConcurrencyDecision::Await(Box::pin(async move {
            match waiter.outcome().await {
                // Convert Res::Cached back to Res using the trait method
                Outcome::Response(cache_value) => {
                    Awaited::Response(Res::from_cached(cache_value.data().clone()).await)
                }
                Outcome::Lead(permit) => Awaited::Lead(Box::new(permit)),
                Outcome::NotShared => Awaited::NotShared,
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::FutureExt;
    use futures::future::join_all;
    use tokio::task::yield_now;
    use tokio::time::timeout;

    use super::*;

    fn key() -> CacheKey {
        CacheKey::from_str("key", "value")
    }

    fn value(data: u32) -> CacheValue<u32> {
        CacheValue::new(data, None, None)
    }

    fn join(in_flight: &Arc<InFlight<u32>>, limit: u8) -> Place<u32> {
        in_flight.join(&key(), ConcurrencyLimit::new(limit).unwrap(), None)
    }

    fn lead(in_flight: &Arc<InFlight<u32>>, limit: u8) -> Box<GroupPermit<u32>> {
        match join(in_flight, limit) {
            Place::Leader(permit) => Box::new(permit),
            Place::Waiter(_) | Place::Hit(_) => panic!("the request does not lead"),
        }
    }

    fn wait(in_flight: &Arc<InFlight<u32>>, limit: u8) -> GroupWaiter<u32> {
        match join(in_flight, limit) {
            Place::Waiter(waiter) => waiter,
            Place::Leader(_) | Place::Hit(_) => panic!("the request does not wait"),
        }
    }

    /// The response that a new request gets at once.
    fn hit(in_flight: &Arc<InFlight<u32>>, limit: u8) -> u32 {
        match join(in_flight, limit) {
            Place::Hit(response) => *response.data(),
            Place::Leader(_) | Place::Waiter(_) => panic!("there is no response"),
        }
    }

    /// The response that the waiter gets now.
    fn response(waiter: GroupWaiter<u32>) -> Option<u32> {
        match waiter.outcome().now_or_never()? {
            Outcome::Response(response) => Some(*response.data()),
            Outcome::Lead(_) | Outcome::NotShared => None,
        }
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
        assert!(wait(&in_flight, 1).outcome().now_or_never().is_none());
        leader.resolve(&value(7));
        assert_eq!(response(waiter), Some(7));
        drop(leader);

        let (leader, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        leader.close();
        let outcome = waiter.outcome().now_or_never();
        assert!(matches!(outcome, Some(Outcome::NotShared)));

        let (leader, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        drop(leader);
        let outcome = waiter.outcome().now_or_never();
        assert!(matches!(outcome, Some(Outcome::Lead(_))));
        drop(outcome);
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn a_new_request_gets_the_response_until_it_is_stored() {
        let in_flight = Arc::new(InFlight::new());
        let (mut first, second) = (lead(&in_flight, 3), lead(&in_flight, 3));
        first.resolve(&value(7));

        // A third leader would fit the limit
        assert_eq!(hit(&in_flight, 3), 7);
        drop(second);
        assert_eq!(hit(&in_flight, 3), 7);
        drop(first);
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

        assert_eq!(hit(&in_flight, 3), 1);
        drop(first);
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn a_request_never_gets_a_response_that_it_refused() {
        let in_flight = Arc::new(InFlight::new());
        let limit = ConcurrencyLimit::new(1).unwrap();
        let (mut slow, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        let old = value(1);
        slow.resolve(&old);

        let refused = Some(old.created());
        let Place::Leader(mut leader) = in_flight.join(&key(), limit, refused) else {
            panic!("the refused response starts a new group");
        };
        assert_eq!(response(waiter), Some(1), "it waited for this response");
        drop(slow);

        // The others wait for the new response, and it is good for each of them
        let waiter = in_flight.join(&key(), limit, refused);
        assert!(matches!(waiter, Place::Waiter(_)));
        leader.resolve(&value(2).with_creation_time(old.created() + Duration::from_millis(1)));
        assert!(matches!(
            in_flight.join(&key(), limit, refused),
            Place::Hit(response) if *response.data() == 2
        ));
    }

    /// Both waiters see the cancellation before one of them has a response.
    #[test]
    fn waiters_that_are_awake_share_the_response_of_the_new_leader() {
        let in_flight = Arc::new(InFlight::new());
        let cancelled = lead(&in_flight, 1);
        let [mut first, mut second] = [(); 2].map(|()| Box::pin(wait(&in_flight, 1).outcome()));
        assert!(first.as_mut().now_or_never().is_none());
        assert!(second.as_mut().now_or_never().is_none());
        drop(cancelled);

        let Some(Outcome::Lead(mut leader)) = first.as_mut().now_or_never() else {
            panic!("the first waiter leads");
        };
        assert!(second.as_mut().now_or_never().is_none());
        leader.resolve(&value(7));
        drop(leader);
        assert!(in_flight.groups.is_empty());
        assert!(matches!(
            second.now_or_never(),
            Some(Outcome::Response(response)) if *response.data() == 7
        ));
    }

    #[test]
    fn a_late_waiter_shares_the_response_of_the_new_leader() {
        let in_flight = Arc::new(InFlight::new());
        let cancelled = lead(&in_flight, 1);
        let (first, late) = (wait(&in_flight, 1), wait(&in_flight, 1));
        drop(cancelled);

        let Some(Outcome::Lead(mut leader)) = first.outcome().now_or_never() else {
            panic!("the first waiter leads");
        };
        leader.resolve(&value(7));
        drop(leader);
        assert!(in_flight.groups.is_empty());
        assert_eq!(response(late), Some(7));
    }

    #[test]
    fn as_many_waiters_take_over_as_the_limit_permits() {
        let in_flight = Arc::new(InFlight::new());
        let cancelled = [(); 2].map(|()| lead(&in_flight, 2));
        let [first, second, third] = [(); 3].map(|()| wait(&in_flight, 2));
        drop(cancelled);

        let first = first.outcome().now_or_never();
        assert!(matches!(first, Some(Outcome::Lead(_))));
        let second = second.outcome().now_or_never();
        assert!(matches!(second, Some(Outcome::Lead(_))));
        assert!(third.outcome().now_or_never().is_none());

        assert_eq!(in_flight.groups.get(&key()).unwrap().leaders, 2);
        drop((first, second));
        assert!(in_flight.groups.is_empty());
    }

    #[test]
    fn a_late_leader_leaves_a_newer_group_alone() {
        let in_flight = Arc::new(InFlight::new());
        let [mut first, mut resolves, closes, cancelled] = [(); 4].map(|()| lead(&in_flight, 4));
        first.resolve(&value(1));
        drop(first);

        let _leader = lead(&in_flight, 1);
        let mut waiter = std::pin::pin!(wait(&in_flight, 1).outcome());
        resolves.resolve(&value(1));
        drop(resolves);
        closes.close();
        drop(cancelled);

        assert!(waiter.as_mut().now_or_never().is_none());
        assert_eq!(in_flight.groups.get(&key()).unwrap().leaders, 1);
    }

    #[test]
    fn a_new_leader_keeps_a_response_that_came_meanwhile() {
        let in_flight = Arc::new(InFlight::new());
        let (mut first, waiter) = (lead(&in_flight, 1), wait(&in_flight, 1));
        first.resolve(&value(7));

        in_flight.groups.get_mut(&key()).unwrap().add_leader();
        assert_eq!(response(waiter), Some(7));
    }

    /// A limit of 2. Some leaders are cancelled, and some requests refuse a response.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_of_many_threads_finish_and_leave_no_group() {
        async fn request(in_flight: Arc<InFlight<u32>>, request: u32, round: u32) {
            let limit = ConcurrencyLimit::new(2).unwrap();
            let mut refused = None;
            let mut permit = loop {
                let outcome = match in_flight.join(&key(), limit, refused) {
                    Place::Leader(permit) => break permit,
                    Place::Waiter(waiter) => waiter.outcome().await,
                    Place::Hit(response) if request.is_multiple_of(3) && refused.is_none() => {
                        refused = Some(response.created());
                        continue;
                    }
                    Place::Hit(response) => Outcome::Response(response),
                };
                match outcome {
                    Outcome::Response(response) => return assert_eq!(*response.data(), round),
                    Outcome::Lead(permit) => break permit,
                    Outcome::NotShared => panic!("every response is shared"),
                }
            };
            if !request.is_multiple_of(5) {
                yield_now().await;
                permit.resolve(&value(round));
                yield_now().await;
            }
        }

        let in_flight = Arc::new(InFlight::new());
        for round in 0..500 {
            let requests = (0..16).map(|index| {
                let in_flight = Arc::clone(&in_flight);
                tokio::spawn(request(in_flight, index, round))
            });
            let requests = join_all(requests.collect::<Vec<_>>());
            for request in timeout(Duration::from_secs(10), requests).await.unwrap() {
                request.unwrap();
            }
            assert!(in_flight.groups.is_empty());
        }
    }
}
