//! Handing updates to subscribers in this process.

use super::DiffUpdate;
use crate::{DiffError, DiffResult};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::Notify;
use uuid::Uuid;

/// The updates that wait for one subscriber.
const MAX_WAITING: usize = 256;

/// The latest updates, of all statutes together, that a subscriber can still
/// get when it comes back.
const MAX_REPLAY: usize = 1024;

/// An update with its place in the sequence of all updates.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Event {
    /// What to give to [`ServerSentEvents::subscribe_after`] to go on after
    /// this update.
    pub id: String,
    /// The update.
    pub update: Arc<DiffUpdate>,
}

/// What came for a subscriber since it last asked.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Delivery {
    /// The updates, the oldest one first.
    pub updates: Vec<Event>,
    /// How many updates followed these but were not kept, because 256 were
    /// waiting already. If this is not 0, the subscriber has to read the
    /// statute anew.
    pub missed: u64,
}

/// A subscriber that came back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Resumed {
    /// The id of the new subscription.
    pub subscriber_id: String,
    /// Whether every update since the given one waits for it. If not, some are
    /// forgotten, and the subscriber has to read the statute anew.
    pub complete: bool,
}

/// What waits for a subscriber.
#[derive(Default)]
struct Mailbox {
    statute_id: String,
    waiting: VecDeque<Event>,
    missed: u64,
    /// Wakes whoever waits in `next`.
    wake: Arc<Notify>,
}

struct Hub {
    /// Tells the ids of this hub from the ones of another process.
    id: Uuid,
    /// The number of the last update.
    last: u64,
    replay: VecDeque<(u64, String, Event)>,
    mailboxes: HashMap<String, Mailbox>,
}

/// Hands the updates of a statute to everybody who subscribed to it. Clones
/// share the subscriptions.
///
/// Each subscriber has a queue of up to 256 updates, which it empties with
/// [`Self::take`] or, waiting for something to come, [`Self::next`]. An
/// `EventServer` (feature `event-server`) sends the updates over the network.
///
/// # Examples
///
/// ```
/// use legalis_diff::realtime::ServerSentEvents;
///
/// let sse = ServerSentEvents::new();
/// let subscriber = sse.subscribe("statute-123");
/// assert!(sse.take(&subscriber)?.updates.is_empty());
/// # Ok::<(), legalis_diff::DiffError>(())
/// ```
#[derive(Clone)]
pub struct ServerSentEvents {
    hub: Arc<Mutex<Hub>>,
}

impl Default for ServerSentEvents {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerSentEvents {
    /// Creates a new SSE handler.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::ServerSentEvents;
    ///
    /// let sse = ServerSentEvents::new();
    /// ```
    pub fn new() -> Self {
        Self {
            hub: Arc::new(Mutex::new(Hub {
                id: Uuid::new_v4(),
                last: 0,
                replay: VecDeque::new(),
                mailboxes: HashMap::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Subscribes to updates for a statute.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::ServerSentEvents;
    ///
    /// let sse = ServerSentEvents::new();
    /// let subscriber_id = sse.subscribe("statute-123");
    /// assert!(!subscriber_id.is_empty());
    /// ```
    pub fn subscribe(&self, statute_id: &str) -> String {
        self.lock().subscribe(statute_id, VecDeque::new())
    }

    /// Subscribes to updates for a statute, beginning after the update with
    /// this [`Event::id`].
    pub fn subscribe_after(&self, statute_id: &str, event_id: &str) -> Resumed {
        let mut hub = self.lock();
        let after = hub.number(event_id);
        let mut waiting: VecDeque<_> = hub
            .replay
            .iter()
            .filter(|(number, of, _)| {
                of == statute_id && after.is_some_and(|after| *number > after)
            })
            .map(|(_, _, event)| event.clone())
            .collect();
        let forgotten = hub.last - hub.replay.len() as u64;
        let mut complete = after.is_some_and(|after| after >= forgotten && after <= hub.last);
        if waiting.len() > MAX_WAITING {
            waiting.drain(..waiting.len() - MAX_WAITING);
            complete = false;
        }
        Resumed {
            subscriber_id: hub.subscribe(statute_id, waiting),
            complete,
        }
    }

    /// Unsubscribes from updates.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::ServerSentEvents;
    ///
    /// let sse = ServerSentEvents::new();
    /// let subscriber_id = sse.subscribe("statute-123");
    /// sse.unsubscribe("statute-123", &subscriber_id);
    /// ```
    pub fn unsubscribe(&self, statute_id: &str, subscriber_id: &str) {
        let mut hub = self.lock();
        let subscribed = hub
            .mailboxes
            .get(subscriber_id)
            .is_some_and(|mailbox| mailbox.statute_id == statute_id);
        if subscribed && let Some(mailbox) = hub.mailboxes.remove(subscriber_id) {
            mailbox.wake.notify_one();
        }
    }

    /// Puts an update into the queue of every subscriber of the statute, and
    /// returns how many of them have it now. A subscriber whose queue is full
    /// does not; it learns so from [`Delivery::missed`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::{ServerSentEvents, DiffUpdate, UpdateType};
    ///
    /// let sse = ServerSentEvents::new();
    /// let subscriber = sse.subscribe("statute-123");
    ///
    /// let update = DiffUpdate {
    ///     update_id: "update-1".to_string(),
    ///     session_id: "session-1".to_string(),
    ///     update_type: UpdateType::Initial,
    ///     timestamp: 1000000,
    ///     diff: None,
    ///     change: None,
    ///     conflict: None,
    ///     user_id: None,
    /// };
    ///
    /// assert_eq!(sse.notify("statute-123", &update), 1);
    /// let delivery = sse.take(&subscriber)?;
    /// assert_eq!(delivery.updates[0].update.update_id, "update-1");
    /// # Ok::<(), legalis_diff::DiffError>(())
    /// ```
    pub fn notify(&self, statute_id: &str, update: &DiffUpdate) -> usize {
        let mut hub = self.lock();
        hub.last += 1;
        let number = hub.last;
        let event = Event {
            id: format!("{}-{number}", hub.id.simple()),
            update: Arc::new(update.clone()),
        };
        let mut reached = 0;
        for mailbox in hub.mailboxes.values_mut() {
            if mailbox.statute_id != statute_id {
                continue;
            }
            if mailbox.waiting.len() < MAX_WAITING {
                mailbox.waiting.push_back(event.clone());
                reached += 1;
            } else {
                mailbox.missed += 1;
            }
            mailbox.wake.notify_one();
        }
        hub.replay
            .push_back((number, statute_id.to_string(), event));
        if hub.replay.len() > MAX_REPLAY {
            hub.replay.pop_front();
        }
        reached
    }

    /// Empties the queue of a subscriber. It does not wait.
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] when nobody is subscribed under this
    /// id.
    pub fn take(&self, subscriber_id: &str) -> DiffResult<Delivery> {
        self.lock()
            .mailboxes
            .get_mut(subscriber_id)
            .map(Mailbox::take)
            .ok_or_else(|| unknown(subscriber_id))
    }

    /// Waits until something is in the queue of a subscriber, and empties it.
    /// One task at a time can wait for a subscriber. Dropping the future loses
    /// no update.
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] when nobody is subscribed under this
    /// id, or no longer.
    pub async fn next(&self, subscriber_id: &str) -> DiffResult<Delivery> {
        loop {
            let wake = {
                let mut hub = self.lock();
                let mailbox = hub
                    .mailboxes
                    .get_mut(subscriber_id)
                    .ok_or_else(|| unknown(subscriber_id))?;
                if !mailbox.waiting.is_empty() {
                    return Ok(mailbox.take());
                }
                Arc::clone(&mailbox.wake)
            };
            // A wake-up between the look into the queue and here is stored.
            wake.notified().await;
        }
    }

    /// Gets subscriber count for a statute.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::realtime::ServerSentEvents;
    ///
    /// let sse = ServerSentEvents::new();
    /// sse.subscribe("statute-123");
    /// assert_eq!(sse.subscriber_count("statute-123"), 1);
    /// ```
    pub fn subscriber_count(&self, statute_id: &str) -> usize {
        self.lock()
            .mailboxes
            .values()
            .filter(|mailbox| mailbox.statute_id == statute_id)
            .count()
    }
}

fn unknown(subscriber_id: &str) -> DiffError {
    DiffError::InvalidComparison(format!("Subscriber not found: {subscriber_id}"))
}

impl Hub {
    fn subscribe(&mut self, statute_id: &str, waiting: VecDeque<Event>) -> String {
        let subscriber_id = Uuid::new_v4().to_string();
        let mailbox = Mailbox {
            statute_id: statute_id.to_string(),
            waiting,
            ..Mailbox::default()
        };
        self.mailboxes.insert(subscriber_id.clone(), mailbox);
        subscriber_id
    }

    /// The number in an event id of this hub.
    fn number(&self, event_id: &str) -> Option<u64> {
        let (hub, number) = event_id.split_once('-')?;
        (hub == self.id.simple().to_string()).then(|| number.parse().ok())?
    }
}

impl Mailbox {
    fn take(&mut self) -> Delivery {
        Delivery {
            updates: std::mem::take(&mut self.waiting).into(),
            missed: std::mem::take(&mut self.missed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{UpdateType, update};
    use super::*;
    use legalis_core::clock::SystemClock;
    use std::time::Duration;

    fn numbered(number: usize) -> DiffUpdate {
        DiffUpdate {
            update_id: number.to_string(),
            ..update("session", UpdateType::Incremental, &SystemClock)
        }
    }

    fn ids(delivery: &Delivery) -> Vec<&str> {
        let ids = delivery.updates.iter();
        ids.map(|event| event.update.update_id.as_str()).collect()
    }

    #[test]
    fn an_update_reaches_the_subscribers_of_its_statute() {
        let sse = ServerSentEvents::new();
        let (a, b) = (sse.subscribe("law"), sse.subscribe("law"));
        let other = sse.subscribe("other");
        assert_eq!(sse.notify("law", &numbered(1)), 2);
        assert_eq!(sse.notify("law", &numbered(2)), 2);
        assert_eq!(sse.notify("nobody", &numbered(3)), 0);
        for subscriber in [&a, &b] {
            assert_eq!(ids(&sse.take(subscriber).expect("subscribed")), ["1", "2"]);
            assert!(sse.take(subscriber).expect("subscribed").updates.is_empty());
        }
        assert!(sse.take(&other).expect("subscribed").updates.is_empty());

        // Only under the right statute.
        sse.unsubscribe("other", &a);
        assert_eq!(sse.subscriber_count("law"), 2);
        sse.unsubscribe("law", &a);
        assert_eq!(sse.subscriber_count("law"), 1);
        assert!(sse.take(&a).is_err());
        assert_eq!(sse.notify("law", &numbered(4)), 1);
    }

    #[test]
    fn a_full_queue_says_what_it_missed() {
        let sse = ServerSentEvents::new();
        let slow = sse.subscribe("law");
        for number in 0..MAX_WAITING {
            assert_eq!(sse.notify("law", &numbered(number)), 1);
        }
        assert_eq!(sse.notify("law", &numbered(0)), 0);
        assert_eq!(sse.notify("law", &numbered(0)), 0);
        let delivery = sse.take(&slow).expect("subscribed");
        assert_eq!((delivery.updates.len(), delivery.missed), (MAX_WAITING, 2));
        assert_eq!(sse.notify("law", &numbered(7)), 1);
        let delivery = sse.take(&slow).expect("subscribed");
        assert_eq!((ids(&delivery), delivery.missed), (vec!["7"], 0));
    }

    #[test]
    fn a_subscriber_can_come_back() {
        let sse = ServerSentEvents::new();
        let first = sse.subscribe("law");
        for number in 1..=3 {
            sse.notify("law", &numbered(number));
            sse.notify("other", &numbered(100 + number));
        }
        let seen = sse.take(&first).expect("subscribed").updates[0].id.clone();
        let back = sse.subscribe_after("law", &seen);
        assert!(back.complete);
        let delivery = sse.take(&back.subscriber_id).expect("subscribed");
        assert_eq!(ids(&delivery), ["2", "3"]);

        for strange in ["", "x-1", "1", &seen.replace('-', "")] {
            assert!(!sse.subscribe_after("law", strange).complete);
        }
        // An id that was never given.
        let future = format!("{}-999", seen.split('-').next().expect("hub"));
        assert!(!sse.subscribe_after("law", &future).complete);
        for number in 0..MAX_REPLAY {
            sse.notify("other", &numbered(number));
        }
        assert!(!sse.subscribe_after("law", &seen).complete);
    }

    #[tokio::test]
    async fn next_waits_for_an_update() {
        let sse = ServerSentEvents::new();
        let subscriber = sse.subscribe("law");
        let waiting = tokio::spawn({
            let (sse, subscriber) = (sse.clone(), subscriber.clone());
            async move { (sse.next(&subscriber).await, sse.next(&subscriber).await) }
        });
        tokio::task::yield_now().await;
        sse.notify("law", &numbered(1));
        while !sse.lock().mailboxes[&subscriber].waiting.is_empty() {
            tokio::task::yield_now().await;
        }
        sse.unsubscribe("law", &subscriber);
        let (delivered, ended) = tokio::time::timeout(Duration::from_secs(20), waiting)
            .await
            .expect("in time")
            .expect("no panic");
        assert_eq!(ids(&delivered.expect("an update")), ["1"]);
        assert!(ended.is_err());
    }
}
