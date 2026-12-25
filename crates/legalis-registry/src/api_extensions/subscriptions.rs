//! Delivery of [`SubscriptionEvent`]s to subscribers, for
//! [`SubscriptionManager`].
//!
//! Each subscriber from [`SubscriptionManager::subscribe_channel`] gets a
//! bounded queue ([`DEFAULT_SUBSCRIPTION_CAPACITY`] events unless chosen)
//! and receives exactly the published events its [`SubscriptionFilter`]
//! matches:
//!
//! - every field that is `Some` and non-empty must match (an empty list
//!   constrains nothing); within a field, any listed value matches;
//! - `event_types` lists variant names (`StatuteRegistered`,
//!   `StatuteUpdated`, `StatuteDeleted`, `StatusChanged`) or their
//!   snake-case forms; an unknown name is refused at subscription;
//! - `jurisdictions` and `tags` are properties of the statute, which an
//!   event does not carry: they are looked up through the
//!   [`StatuteAttributeSource`] given with
//!   [`SubscriptionManager::with_attribute_source`], and a filter that uses
//!   them is refused without one. An event whose statute the source does
//!   not know (for example after its deletion) cannot be matched and is not
//!   delivered to such a filter; it is counted as undecided.
//!
//! A full queue drops the event for that subscriber (counted per
//! subscriber; publishing never blocks); a subscriber whose receiver was
//! dropped is removed.

use std::fmt;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};

use super::{SubscriptionEvent, SubscriptionFilter};
use crate::StatuteRegistry;
use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::{lock, read};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;

/// Queue length of a subscriber unless chosen otherwise.
pub const DEFAULT_SUBSCRIPTION_CAPACITY: usize = 1024;

/// The event type names a filter may list.
pub const SUBSCRIPTION_EVENT_TYPES: [&str; 4] = [
    "StatuteRegistered",
    "StatuteUpdated",
    "StatuteDeleted",
    "StatusChanged",
];

/// Where the jurisdiction and tags of a statute are looked up for
/// filtering.
pub trait StatuteAttributeSource: Send + Sync {
    /// The jurisdiction and tags of `statute_id`, or `None` when unknown.
    fn attributes(&self, statute_id: &str) -> Option<StatuteAttributes>;
}

/// The statute properties a subscription filter can select on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatuteAttributes {
    /// Jurisdiction of the statute.
    pub jurisdiction: String,
    /// Tags of the statute.
    pub tags: Vec<String>,
}

impl StatuteAttributeSource for RwLock<StatuteRegistry> {
    fn attributes(&self, statute_id: &str) -> Option<StatuteAttributes> {
        attributes_of(&read(self), statute_id)
    }
}

impl StatuteAttributeSource for Mutex<StatuteRegistry> {
    fn attributes(&self, statute_id: &str) -> Option<StatuteAttributes> {
        attributes_of(&lock(self), statute_id)
    }
}

fn attributes_of(registry: &StatuteRegistry, statute_id: &str) -> Option<StatuteAttributes> {
    registry
        .list()
        .into_iter()
        .find(|entry| entry.statute.id == statute_id)
        .map(|entry| StatuteAttributes {
            jurisdiction: entry.jurisdiction.clone(),
            tags: entry.tags.clone(),
        })
}

/// The receiving end of a subscription.
#[derive(Debug)]
pub struct SubscriptionReceiver {
    id: Uuid,
    receiver: Receiver<SubscriptionEvent>,
}

impl SubscriptionReceiver {
    /// The subscription id (for [`SubscriptionManager::unsubscribe`](super::SubscriptionManager::unsubscribe)).
    #[must_use]
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The next event if one is queued.
    #[must_use]
    pub fn try_recv(&self) -> Option<SubscriptionEvent> {
        self.receiver.try_recv().ok()
    }

    /// Waits up to `timeout` for the next event.
    #[must_use]
    pub fn recv_timeout(&self, timeout: std::time::Duration) -> Option<SubscriptionEvent> {
        self.receiver.recv_timeout(timeout).ok()
    }

    /// Every event queued now.
    #[must_use]
    pub fn drain(&self) -> Vec<SubscriptionEvent> {
        self.receiver.try_iter().collect()
    }
}

/// What one publication did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PublishReport {
    /// Subscribers the event was queued for.
    pub delivered: usize,
    /// Subscribers whose filter did not match.
    pub filtered_out: usize,
    /// Subscribers whose filter needs statute attributes the source did
    /// not know.
    pub undecided: usize,
    /// Subscribers whose queue was full.
    pub dropped: usize,
}

pub(super) struct Subscriber {
    filter: SubscriptionFilter,
    sender: SyncSender<SubscriptionEvent>,
    dropped: usize,
}

/// The delivery state of a [`SubscriptionManager`].
#[derive(Default)]
pub(super) struct Delivery {
    subscribers: HashMap<Uuid, Subscriber>,
    source: Option<Arc<dyn StatuteAttributeSource>>,
}

impl fmt::Debug for Delivery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Delivery")
            .field("subscribers", &self.subscribers.len())
            .field("attribute_source", &self.source.is_some())
            .finish()
    }
}

pub(super) fn event_type(event: &SubscriptionEvent) -> &'static str {
    match event {
        SubscriptionEvent::StatuteRegistered { .. } => "StatuteRegistered",
        SubscriptionEvent::StatuteUpdated { .. } => "StatuteUpdated",
        SubscriptionEvent::StatuteDeleted { .. } => "StatuteDeleted",
        SubscriptionEvent::StatusChanged { .. } => "StatusChanged",
    }
}

fn event_statute(event: &SubscriptionEvent) -> &str {
    match event {
        SubscriptionEvent::StatuteRegistered { statute_id, .. }
        | SubscriptionEvent::StatuteUpdated { statute_id, .. }
        | SubscriptionEvent::StatuteDeleted { statute_id, .. }
        | SubscriptionEvent::StatusChanged { statute_id, .. } => statute_id,
    }
}

fn canonical_type(name: &str) -> Option<&'static str> {
    SUBSCRIPTION_EVENT_TYPES
        .iter()
        .copied()
        .find(|known| *known == name || to_snake(known) == name)
}

fn to_snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn constrains(list: &Option<Vec<String>>) -> Option<&Vec<String>> {
    list.as_ref().filter(|l| !l.is_empty())
}

/// Whether `filter` needs statute attributes.
fn needs_attributes(filter: &SubscriptionFilter) -> bool {
    constrains(&filter.jurisdictions).is_some() || constrains(&filter.tags).is_some()
}

enum Match {
    Yes,
    No,
    Undecided,
}

fn matches(
    filter: &SubscriptionFilter,
    event: &SubscriptionEvent,
    attributes: &mut dyn FnMut() -> Option<StatuteAttributes>,
) -> Match {
    let statute_id = event_statute(event);
    if let Some(ids) = constrains(&filter.statute_ids)
        && !ids.iter().any(|id| id == statute_id)
    {
        return Match::No;
    }
    if let Some(types) = constrains(&filter.event_types) {
        let kind = event_type(event);
        if !types.iter().any(|t| canonical_type(t) == Some(kind)) {
            return Match::No;
        }
    }
    if !needs_attributes(filter) {
        return Match::Yes;
    }
    let Some(found) = attributes() else {
        return Match::Undecided;
    };
    if let Some(jurisdictions) = constrains(&filter.jurisdictions)
        && !jurisdictions.contains(&found.jurisdiction)
    {
        return Match::No;
    }
    if let Some(tags) = constrains(&filter.tags)
        && !tags.iter().any(|t| found.tags.contains(t))
    {
        return Match::No;
    }
    Match::Yes
}

impl Delivery {
    pub(super) fn set_source(&mut self, source: Arc<dyn StatuteAttributeSource>) {
        self.source = Some(source);
    }

    pub(super) fn subscribe(
        &mut self,
        id: Uuid,
        filter: SubscriptionFilter,
        capacity: usize,
    ) -> ServiceResult<SubscriptionReceiver> {
        if capacity == 0 {
            return Err(ServiceError::invalid("a subscription queue of capacity 0"));
        }
        if let Some(types) = constrains(&filter.event_types)
            && let Some(unknown) = types.iter().find(|t| canonical_type(t).is_none())
        {
            return Err(ServiceError::invalid(format!(
                "unknown event type {unknown:?}; expected one of {}",
                SUBSCRIPTION_EVENT_TYPES.join(", ")
            )));
        }
        if needs_attributes(&filter) && self.source.is_none() {
            return Err(ServiceError::not_configured(
                "statute attribute source for jurisdiction / tag filters \
                 (SubscriptionManager::with_attribute_source)",
            ));
        }
        let (sender, receiver) = std::sync::mpsc::sync_channel(capacity);
        self.subscribers.insert(
            id,
            Subscriber {
                filter,
                sender,
                dropped: 0,
            },
        );
        Ok(SubscriptionReceiver { id, receiver })
    }

    pub(super) fn remove(&mut self, id: &Uuid) -> bool {
        self.subscribers.remove(id).is_some()
    }

    pub(super) fn len(&self) -> usize {
        self.subscribers.len()
    }

    pub(super) fn dropped(&self, id: &Uuid) -> Option<usize> {
        self.subscribers.get(id).map(|s| s.dropped)
    }

    pub(super) fn publish(&mut self, event: &SubscriptionEvent) -> PublishReport {
        let mut report = PublishReport::default();
        let source = self.source.clone();
        let statute_id = event_statute(event).to_string();
        let mut cached: Option<Option<StatuteAttributes>> = None;
        let mut lookup = || {
            cached
                .get_or_insert_with(|| source.as_ref().and_then(|s| s.attributes(&statute_id)))
                .clone()
        };
        let mut gone = Vec::new();
        for (id, subscriber) in &mut self.subscribers {
            match matches(&subscriber.filter, event, &mut lookup) {
                Match::No => report.filtered_out += 1,
                Match::Undecided => report.undecided += 1,
                Match::Yes => match subscriber.sender.try_send(event.clone()) {
                    Ok(()) => report.delivered += 1,
                    Err(TrySendError::Full(_)) => {
                        subscriber.dropped += 1;
                        report.dropped += 1;
                    }
                    Err(TrySendError::Disconnected(_)) => gone.push(*id),
                },
            }
        }
        for id in gone {
            self.subscribers.remove(&id);
        }
        report
    }
}
