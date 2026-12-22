//! Subscriptions: a queue of messages fed by the connection driver.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::mpsc;

use super::client::Handle;
use super::message::Message;

/// What the driver puts into a subscription's queue.
#[derive(Debug)]
pub(crate) enum Item {
    Message(Message),
    Reconnected,
}

/// What [`Subscription::next_event`] yields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubscriptionEvent {
    /// A message.
    Message(Message),
    /// Messages were discarded because the subscription's queue was full
    /// (the reader is slower than the publishers). Core NATS does not
    /// redeliver them.
    Dropped {
        /// How many since the last report.
        count: u64,
    },
    /// The connection was lost and a new one subscribed again. Messages
    /// published in between were not received (core NATS keeps nothing
    /// for absent subscribers; use JetStream for that).
    Reconnected,
}

/// A subscription (`SUB`), optionally in a queue group.
///
/// Messages arrive in order in a bounded queue
/// ([`super::NatsClientBuilder::subscription_capacity`]); when the queue
/// is full, further messages are dropped and reported by
/// [`Self::next_event`] as [`SubscriptionEvent::Dropped`]. Dropping the
/// subscription unsubscribes it.
pub struct Subscription {
    sid: u64,
    subject: String,
    receiver: mpsc::Receiver<Item>,
    dropped: Arc<AtomicU64>,
    dropped_total: u64,
    reconnects: u64,
    handle: Handle,
    active: bool,
}

impl fmt::Debug for Subscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Subscription")
            .field("sid", &self.sid)
            .field("subject", &self.subject)
            .field("dropped", &self.dropped_total)
            .finish_non_exhaustive()
    }
}

impl Subscription {
    pub(crate) fn new(
        sid: u64,
        subject: String,
        receiver: mpsc::Receiver<Item>,
        dropped: Arc<AtomicU64>,
        handle: Handle,
    ) -> Self {
        Self {
            sid,
            subject,
            receiver,
            dropped,
            dropped_total: 0,
            reconnects: 0,
            handle,
            active: true,
        }
    }

    /// The subject (or wildcard) subscribed to.
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Messages dropped so far because the queue was full (including those
    /// not yet reported by [`Self::next_event`]).
    pub fn dropped(&self) -> u64 {
        self.dropped_total + self.dropped.load(Ordering::SeqCst)
    }

    /// Reconnections seen so far.
    pub fn reconnects(&self) -> u64 {
        self.reconnects
    }

    /// The next message, a report of dropped messages, or a reconnection.
    /// `None` once the subscription is closed (unsubscribed, or the client
    /// closed or gave up reconnecting).
    pub async fn next_event(&mut self) -> Option<SubscriptionEvent> {
        let count = self.dropped.swap(0, Ordering::SeqCst);
        if count > 0 {
            self.dropped_total += count;
            return Some(SubscriptionEvent::Dropped { count });
        }
        match self.receiver.recv().await? {
            Item::Message(message) => Some(SubscriptionEvent::Message(message)),
            Item::Reconnected => {
                self.reconnects += 1;
                Some(SubscriptionEvent::Reconnected)
            }
        }
    }

    /// The next message, skipping the reports of [`Self::next_event`]
    /// (they stay visible through [`Self::dropped`] and
    /// [`Self::reconnects`]). `None` once the subscription is closed.
    pub async fn next(&mut self) -> Option<Message> {
        loop {
            match self.next_event().await? {
                SubscriptionEvent::Message(message) => return Some(message),
                SubscriptionEvent::Dropped { .. } | SubscriptionEvent::Reconnected => {}
            }
        }
    }

    /// Stop receiving. Messages already queued can still be read.
    pub fn unsubscribe(&mut self) {
        if self.active {
            self.active = false;
            self.handle.unsubscribe(self.sid);
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.unsubscribe();
    }
}
