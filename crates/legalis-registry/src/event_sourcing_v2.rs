//! Event sourcing: time-travel replay, projections, notifications on
//! events, cold-storage archiving and schema evolution.

use super::*;
use crate::ServiceResult;
use std::collections::BTreeMap;

mod archive;
mod notify;
mod replay;

pub use archive::{ARCHIVE_FILE_EXTENSION, ARCHIVE_FORMAT_VERSION, MAX_ARCHIVE_FILE_BYTES};
pub use notify::{
    ChannelDelivery, DeliveryStatus, InAppNotification, MAX_INBOX_PER_RECIPIENT,
    NotificationDispatcher, NotificationReport, SmsGateway, notification_event_id,
};
pub(crate) use notify::{ExternalTarget, OutgoingMessage};
pub use replay::StatuteSnapshots;

// ========================================================================
// 1. Event Replay with Time-Travel Queries
// ========================================================================

/// Time-travel query builder for replaying events.
#[derive(Debug, Clone)]
pub struct TimeTravelQuery {
    /// Target point in time
    pub target_time: DateTime<Utc>,
    /// Optional statute filter
    pub statute_filter: Option<String>,
    /// Include only specific event types
    pub event_types: Vec<String>,
}

impl TimeTravelQuery {
    /// Creates a new time-travel query for a specific point in time.
    pub fn new(target_time: DateTime<Utc>) -> Self {
        Self {
            target_time,
            statute_filter: None,
            event_types: Vec::new(),
        }
    }

    /// Filters for a specific statute.
    pub fn for_statute(mut self, statute_id: String) -> Self {
        self.statute_filter = Some(statute_id);
        self
    }

    /// Filters for specific event types.
    pub fn with_event_types(mut self, event_types: Vec<String>) -> Self {
        self.event_types = event_types;
        self
    }
}

/// Result of replaying events to reconstruct state at a point in time.
#[derive(Debug, Clone)]
pub struct ReplayResult {
    /// Reconstructed statute state
    pub statutes: HashMap<String, StatuteEntry>,
    /// Number of events replayed
    pub events_replayed: usize,
    /// Target timestamp
    pub target_time: DateTime<Utc>,
    /// Replay duration
    pub replay_duration: std::time::Duration,
}

/// Event replay engine for time-travel queries.
///
/// See [`StatuteSnapshots`] for the rules. An engine made with
/// [`EventReplayEngine::new`] has no statute content and refuses every
/// replay that reaches a registration or an update; give it content with
/// [`EventReplayEngine::with_snapshots`], [`EventReplayEngine::from_registry`]
/// or [`EventReplayEngine::set_snapshots`].
#[derive(Debug)]
pub struct EventReplayEngine {
    event_store: Arc<Mutex<EventStore>>,
    snapshots: replay::SnapshotSlot,
}

impl EventReplayEngine {
    /// Creates a new event replay engine without statute content.
    pub fn new(event_store: Arc<Mutex<EventStore>>) -> Self {
        Self {
            event_store,
            snapshots: Mutex::new(None),
        }
    }

    /// An engine replaying `event_store` with the content in `snapshots`.
    pub fn with_snapshots(
        event_store: Arc<Mutex<EventStore>>,
        snapshots: StatuteSnapshots,
    ) -> Self {
        Self {
            event_store,
            snapshots: Mutex::new(Some(Arc::new(snapshots))),
        }
    }

    /// An engine over a copy of the registry's events and every version
    /// the registry still holds ([`StatuteSnapshots::from_registry`]).
    pub fn from_registry(registry: &StatuteRegistry) -> Self {
        Self::with_snapshots(
            Arc::new(Mutex::new(registry.event_store.clone())),
            StatuteSnapshots::from_registry(registry),
        )
    }

    /// Replaces the statute content used by later replays.
    pub fn set_snapshots(&self, snapshots: StatuteSnapshots) {
        *crate::sync_util::lock(&self.snapshots) = Some(Arc::new(snapshots));
    }

    /// Replays events up to a specific point in time.
    ///
    /// The error text is the one of [`EventReplayEngine::replay_checked`].
    pub fn replay(&self, query: TimeTravelQuery) -> Result<ReplayResult, String> {
        self.replay_checked(query).map_err(|e| e.to_string())
    }

    /// Replays events up to `query.target_time` (see [`StatuteSnapshots`]
    /// for the rules).
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::Refused`] naming the event and statute when
    /// the replay reaches a version without content or an event about a
    /// statute that is not registered at that point.
    pub fn replay_checked(&self, query: TimeTravelQuery) -> crate::ServiceResult<ReplayResult> {
        let start = std::time::Instant::now();
        let events = replay::events_of(&self.event_store);
        let snapshots = replay::snapshots_of(&self.snapshots).unwrap_or_default();
        let (statutes, applied) = replay::replay_events(&events, &snapshots, &query)?;
        Ok(replay::result(
            statutes,
            applied,
            query.target_time,
            start.elapsed(),
        ))
    }
}

/// The time an event happened.
pub(crate) fn event_timestamp(event: &RegistryEvent) -> DateTime<Utc> {
    match event {
        RegistryEvent::StatuteRegistered { timestamp, .. }
        | RegistryEvent::StatuteUpdated { timestamp, .. }
        | RegistryEvent::StatusChanged { timestamp, .. }
        | RegistryEvent::TagAdded { timestamp, .. }
        | RegistryEvent::TagRemoved { timestamp, .. }
        | RegistryEvent::ReferenceAdded { timestamp, .. }
        | RegistryEvent::ReferenceRemoved { timestamp, .. }
        | RegistryEvent::MetadataUpdated { timestamp, .. }
        | RegistryEvent::StatuteDeleted { timestamp, .. }
        | RegistryEvent::StatuteArchived { timestamp, .. } => *timestamp,
    }
}

/// The statute an event is about.
pub(crate) fn event_statute_id(event: &RegistryEvent) -> &str {
    match event {
        RegistryEvent::StatuteRegistered { statute_id, .. }
        | RegistryEvent::StatuteUpdated { statute_id, .. }
        | RegistryEvent::StatusChanged { statute_id, .. }
        | RegistryEvent::TagAdded { statute_id, .. }
        | RegistryEvent::TagRemoved { statute_id, .. }
        | RegistryEvent::ReferenceAdded { statute_id, .. }
        | RegistryEvent::ReferenceRemoved { statute_id, .. }
        | RegistryEvent::MetadataUpdated { statute_id, .. }
        | RegistryEvent::StatuteDeleted { statute_id, .. }
        | RegistryEvent::StatuteArchived { statute_id, .. } => statute_id,
    }
}

/// The name of an event's variant (`"StatuteRegistered"`, ...).
pub(crate) fn event_type_name(event: &RegistryEvent) -> &'static str {
    match event {
        RegistryEvent::StatuteRegistered { .. } => "StatuteRegistered",
        RegistryEvent::StatuteUpdated { .. } => "StatuteUpdated",
        RegistryEvent::StatusChanged { .. } => "StatusChanged",
        RegistryEvent::TagAdded { .. } => "TagAdded",
        RegistryEvent::TagRemoved { .. } => "TagRemoved",
        RegistryEvent::ReferenceAdded { .. } => "ReferenceAdded",
        RegistryEvent::ReferenceRemoved { .. } => "ReferenceRemoved",
        RegistryEvent::MetadataUpdated { .. } => "MetadataUpdated",
        RegistryEvent::StatuteDeleted { .. } => "StatuteDeleted",
        RegistryEvent::StatuteArchived { .. } => "StatuteArchived",
    }
}

// ========================================================================
// 2. Event Projections for Analytics
// ========================================================================

/// Projection types for analytics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectionType {
    /// Count events by type
    EventTypeCount,
    /// Count events by statute
    StatuteActivityCount,
    /// Track status changes over time
    StatusChangeTimeline,
    /// Tag usage statistics
    TagUsageStats,
    /// Daily activity summary
    DailyActivitySummary,
}

/// Event projection result.
#[derive(Debug, Clone)]
pub struct ProjectionResult {
    /// Projection type
    pub projection_type: ProjectionType,
    /// Aggregated data
    pub data: BTreeMap<String, usize>,
    /// Number of events processed
    pub events_processed: usize,
    /// Time range covered
    pub time_range: (DateTime<Utc>, DateTime<Utc>),
}

/// Event projection engine for analytics.
#[derive(Debug)]
pub struct ProjectionEngine {
    event_store: Arc<Mutex<EventStore>>,
}

impl ProjectionEngine {
    /// Creates a new projection engine.
    pub fn new(event_store: Arc<Mutex<EventStore>>) -> Self {
        Self { event_store }
    }

    /// Computes a projection from the event stream.
    pub fn project(&self, projection_type: ProjectionType) -> ProjectionResult {
        let store = crate::sync_util::lock(&self.event_store);
        let events = store.all_events();

        let mut data = BTreeMap::new();
        let mut min_time = Utc::now();
        let mut max_time = DateTime::<Utc>::MIN_UTC;

        for event in &events {
            let timestamp = self.get_event_timestamp(event);
            if timestamp < min_time {
                min_time = timestamp;
            }
            if timestamp > max_time {
                max_time = timestamp;
            }

            match projection_type {
                ProjectionType::EventTypeCount => {
                    let event_type = self.get_event_type_name(event);
                    *data.entry(event_type).or_insert(0) += 1;
                }
                ProjectionType::StatuteActivityCount => {
                    if let Some(statute_id) = self.get_statute_id(event) {
                        *data.entry(statute_id).or_insert(0) += 1;
                    }
                }
                ProjectionType::StatusChangeTimeline => {
                    if let RegistryEvent::StatusChanged { new_status, .. } = event {
                        let status_str = format!("{:?}", new_status);
                        *data.entry(status_str).or_insert(0) += 1;
                    }
                }
                ProjectionType::TagUsageStats => {
                    if let RegistryEvent::TagAdded { tag, .. } = event {
                        *data.entry(tag.clone()).or_insert(0) += 1;
                    }
                }
                ProjectionType::DailyActivitySummary => {
                    let date_key = timestamp.format("%Y-%m-%d").to_string();
                    *data.entry(date_key).or_insert(0) += 1;
                }
            }
        }

        ProjectionResult {
            projection_type,
            data,
            events_processed: events.len(),
            time_range: (min_time, max_time),
        }
    }

    fn get_event_timestamp(&self, event: &RegistryEvent) -> DateTime<Utc> {
        match event {
            RegistryEvent::StatuteRegistered { timestamp, .. }
            | RegistryEvent::StatuteUpdated { timestamp, .. }
            | RegistryEvent::StatusChanged { timestamp, .. }
            | RegistryEvent::TagAdded { timestamp, .. }
            | RegistryEvent::TagRemoved { timestamp, .. }
            | RegistryEvent::ReferenceAdded { timestamp, .. }
            | RegistryEvent::ReferenceRemoved { timestamp, .. }
            | RegistryEvent::MetadataUpdated { timestamp, .. }
            | RegistryEvent::StatuteDeleted { timestamp, .. }
            | RegistryEvent::StatuteArchived { timestamp, .. } => *timestamp,
        }
    }

    fn get_event_type_name(&self, event: &RegistryEvent) -> String {
        match event {
            RegistryEvent::StatuteRegistered { .. } => "StatuteRegistered".to_string(),
            RegistryEvent::StatuteUpdated { .. } => "StatuteUpdated".to_string(),
            RegistryEvent::StatusChanged { .. } => "StatusChanged".to_string(),
            RegistryEvent::TagAdded { .. } => "TagAdded".to_string(),
            RegistryEvent::TagRemoved { .. } => "TagRemoved".to_string(),
            RegistryEvent::ReferenceAdded { .. } => "ReferenceAdded".to_string(),
            RegistryEvent::ReferenceRemoved { .. } => "ReferenceRemoved".to_string(),
            RegistryEvent::MetadataUpdated { .. } => "MetadataUpdated".to_string(),
            RegistryEvent::StatuteDeleted { .. } => "StatuteDeleted".to_string(),
            RegistryEvent::StatuteArchived { .. } => "StatuteArchived".to_string(),
        }
    }

    fn get_statute_id(&self, event: &RegistryEvent) -> Option<String> {
        match event {
            RegistryEvent::StatuteRegistered { statute_id, .. }
            | RegistryEvent::StatuteUpdated { statute_id, .. }
            | RegistryEvent::StatusChanged { statute_id, .. }
            | RegistryEvent::TagAdded { statute_id, .. }
            | RegistryEvent::TagRemoved { statute_id, .. }
            | RegistryEvent::ReferenceAdded { statute_id, .. }
            | RegistryEvent::ReferenceRemoved { statute_id, .. }
            | RegistryEvent::MetadataUpdated { statute_id, .. }
            | RegistryEvent::StatuteDeleted { statute_id, .. }
            | RegistryEvent::StatuteArchived { statute_id, .. } => Some(statute_id.clone()),
        }
    }
}

// ========================================================================
// 3. Event-Driven Notifications
// ========================================================================

/// Notification channel for event-driven updates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotificationChannel {
    /// Email notification
    Email(String),
    /// Webhook URL
    Webhook(String),
    /// SMS notification
    Sms(String),
    /// In-app notification
    InApp(String),
}

/// Notification rule configuration.
#[derive(Debug, Clone)]
pub struct NotificationRule {
    /// Rule ID
    pub id: Uuid,
    /// Rule name
    pub name: String,
    /// Event filter pattern
    pub event_pattern: String,
    /// Notification channels
    pub channels: Vec<NotificationChannel>,
    /// Enabled flag
    pub enabled: bool,
}

impl NotificationRule {
    /// Creates a new notification rule.
    pub fn new(name: String, event_pattern: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            event_pattern,
            channels: Vec::new(),
            enabled: true,
        }
    }

    /// Adds a notification channel.
    pub fn add_channel(mut self, channel: NotificationChannel) -> Self {
        self.channels.push(channel);
        self
    }
}

/// Event notification manager.
///
/// Matching rules deliver through a [`NotificationDispatcher`] (see
/// [`notify`](self::NotificationDispatcher) for the channels). A new manager
/// has a dispatcher with in-app delivery only: email, webhook and SMS
/// channels report [`DeliveryStatus::NotConfigured`] until
/// [`NotificationManager::with_dispatcher`] provides their transports.
#[derive(Debug)]
pub struct NotificationManager {
    rules: Arc<Mutex<Vec<NotificationRule>>>,
    dispatcher: Mutex<Arc<NotificationDispatcher>>,
}

impl NotificationManager {
    /// Creates a new notification manager.
    pub fn new() -> Self {
        Self {
            rules: Arc::new(Mutex::new(Vec::new())),
            dispatcher: Mutex::new(Arc::new(NotificationDispatcher::new())),
        }
    }

    /// Delivers through `dispatcher`.
    pub fn with_dispatcher(self, dispatcher: NotificationDispatcher) -> Self {
        self.set_dispatcher(dispatcher);
        self
    }

    /// Replaces the dispatcher used by later deliveries.
    pub fn set_dispatcher(&self, dispatcher: NotificationDispatcher) {
        *crate::sync_util::lock(&self.dispatcher) = Arc::new(dispatcher);
    }

    /// The dispatcher in use (for its in-app inbox).
    pub fn dispatcher(&self) -> Arc<NotificationDispatcher> {
        Arc::clone(&crate::sync_util::lock(&self.dispatcher))
    }

    /// Adds a notification rule.
    pub fn add_rule(&self, rule: NotificationRule) {
        crate::sync_util::lock(&self.rules).push(rule);
    }

    /// Removes a notification rule.
    pub fn remove_rule(&self, rule_id: Uuid) -> bool {
        let mut rules = crate::sync_util::lock(&self.rules);
        if let Some(pos) = rules.iter().position(|r| r.id == rule_id) {
            rules.remove(pos);
            true
        } else {
            false
        }
    }

    /// Processes an event and returns the number of notifications the
    /// receivers acknowledged (see
    /// [`NotificationManager::process_event_with_report`]).
    ///
    /// 0.1.6 counted every matching channel as sent without sending
    /// anything.
    pub fn process_event(&self, event: &RegistryEvent) -> usize {
        self.process_event_with_report(event).delivered()
    }

    /// Delivers `event` on every channel of every enabled rule whose
    /// pattern matches (`*`, or a substring of the event type name) and
    /// reports each delivery. Runs the network I/O on a dedicated thread,
    /// so it may be called from inside an async runtime.
    pub fn process_event_with_report(&self, event: &RegistryEvent) -> NotificationReport {
        let plan = self.plan(event);
        if plan.is_empty() {
            return NotificationReport::default();
        }
        let dispatcher = self.dispatcher();
        let event_owned = event.clone();
        let outcome = crate::runtime::block_on_dedicated(async move {
            deliver_all(&dispatcher, &plan, &event_owned).await
        });
        match outcome {
            Ok(report) => report,
            Err(err) => NotificationReport {
                deliveries: self
                    .plan(event)
                    .into_iter()
                    .map(|(rule_id, _, channel)| ChannelDelivery {
                        rule_id,
                        channel,
                        event_id: String::new(),
                        status: DeliveryStatus::Failed {
                            error: err.to_string(),
                        },
                    })
                    .collect(),
            },
        }
    }

    /// As [`NotificationManager::process_event_with_report`], in the
    /// caller's runtime.
    pub async fn process_event_async(&self, event: &RegistryEvent) -> NotificationReport {
        let plan = self.plan(event);
        let dispatcher = self.dispatcher();
        deliver_all(&dispatcher, &plan, event).await
    }

    /// The (rule id, rule name, channel) triples to deliver, taken with the
    /// rules lock released before any I/O.
    fn plan(&self, event: &RegistryEvent) -> Vec<(Uuid, String, NotificationChannel)> {
        let rules = crate::sync_util::lock(&self.rules);
        let mut plan = Vec::new();
        for rule in rules.iter() {
            if rule.enabled && Self::event_matches_pattern(event, &rule.event_pattern) {
                for channel in &rule.channels {
                    plan.push((rule.id, rule.name.clone(), channel.clone()));
                }
            }
        }
        plan
    }

    fn event_matches_pattern(event: &RegistryEvent, pattern: &str) -> bool {
        pattern == "*" || event_type_name(event).contains(pattern)
    }

    /// Lists all notification rules.
    pub fn list_rules(&self) -> Vec<NotificationRule> {
        crate::sync_util::lock(&self.rules).clone()
    }
}

async fn deliver_all(
    dispatcher: &NotificationDispatcher,
    plan: &[(Uuid, String, NotificationChannel)],
    event: &RegistryEvent,
) -> NotificationReport {
    let mut deliveries = Vec::with_capacity(plan.len());
    for (rule_id, rule_name, channel) in plan {
        deliveries.push(
            dispatcher
                .deliver(*rule_id, rule_name, channel, event)
                .await,
        );
    }
    NotificationReport { deliveries }
}

impl Default for NotificationManager {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 4. Event Archiving with Cold Storage
// ========================================================================

/// Cold storage configuration.
///
/// `compression` writes the batch payload gzip-compressed;
/// `archive_path` is the directory of the archive files.
#[derive(Debug, Clone)]
pub struct ColdStorageConfig {
    /// Archive events older than this duration
    pub archive_after: chrono::Duration,
    /// Compression enabled
    pub compression: bool,
    /// Archive path
    pub archive_path: String,
}

impl Default for ColdStorageConfig {
    fn default() -> Self {
        Self {
            archive_after: chrono::Duration::days(90),
            compression: true,
            archive_path: std::env::temp_dir()
                .join("legalis-coldstore")
                .to_string_lossy()
                .into_owned(),
        }
    }
}

/// Archived event batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchivedEventBatch {
    /// Archive ID
    pub id: Uuid,
    /// Events in this batch
    pub events: Vec<RegistryEvent>,
    /// Archive timestamp
    pub archived_at: DateTime<Utc>,
    /// Compressed flag
    pub compressed: bool,
}

/// Event archiver for cold storage management.
///
/// Batches are files under [`ColdStorageConfig::archive_path`] (format in
/// [`archive`](self::ARCHIVE_FORMAT_VERSION)): a new archiver over the same
/// directory lists and restores what an earlier one wrote.
#[derive(Debug)]
pub struct EventArchiver {
    config: ColdStorageConfig,
    archived_batches: Arc<Mutex<Vec<ArchivedEventBatch>>>,
    clock: Arc<dyn legalis_core::clock::Clock>,
}

impl EventArchiver {
    /// Creates a new event archiver.
    pub fn new(config: ColdStorageConfig) -> Self {
        Self {
            config,
            archived_batches: Arc::new(Mutex::new(Vec::new())),
            clock: Arc::new(legalis_core::clock::SystemClock),
        }
    }

    /// Takes the archiving cut-off and timestamps from `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn legalis_core::clock::Clock>) -> Self {
        self.clock = clock;
        self
    }

    fn dir(&self) -> ServiceResult<std::path::PathBuf> {
        if self.config.archive_path.trim().is_empty() {
            return Err(crate::ServiceError::not_configured(
                "cold-storage archive path",
            ));
        }
        Ok(std::path::PathBuf::from(&self.config.archive_path))
    }

    /// Archives old events from the event store.
    ///
    /// The error text is the one of [`EventArchiver::try_archive_old_events`].
    pub fn archive_old_events(&self, event_store: &mut EventStore) -> Result<usize, String> {
        self.try_archive_old_events(event_store)
            .map_err(|e| e.to_string())
    }

    /// Moves the events older than `archive_after` (by the archiver's
    /// clock) into a new archive file and returns their number. The store
    /// keeps them until the file is durably in place.
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::NotConfigured`] for an empty archive path;
    /// [`crate::ServiceError::Persistence`] when the file cannot be written
    /// (the store is unchanged).
    pub fn try_archive_old_events(&self, event_store: &mut EventStore) -> ServiceResult<usize> {
        let dir = self.dir()?;
        let now = self.clock.now();
        let cutoff_time = crate::time_util::sub(now, self.config.archive_after);
        let (to_archive, to_keep): (Vec<_>, Vec<_>) = event_store
            .all_events()
            .into_iter()
            .cloned()
            .partition(|event| event_timestamp(event) < cutoff_time);
        if to_archive.is_empty() {
            return Ok(0);
        }
        let batch = ArchivedEventBatch {
            id: Uuid::new_v4(),
            events: to_archive,
            archived_at: now,
            compressed: self.config.compression,
        };
        archive::write(&dir, &batch)?;
        let archived_count = batch.events.len();
        crate::sync_util::lock(&self.archived_batches).push(batch);
        event_store.clear();
        for event in to_keep {
            event_store.record(event);
        }
        Ok(archived_count)
    }

    /// The archived batches on disk, oldest first; files that fail
    /// verification are left out ([`EventArchiver::try_get_archived_events`]
    /// reports them).
    pub fn get_archived_events(&self) -> Vec<ArchivedEventBatch> {
        let Ok(dir) = self.dir() else {
            return Vec::new();
        };
        let mut batches: Vec<ArchivedEventBatch> = archive::list(&dir)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|id| archive::read(&dir, id).ok())
            .collect();
        batches.sort_by(|a, b| a.archived_at.cmp(&b.archived_at).then(a.id.cmp(&b.id)));
        batches
    }

    /// The archived batches on disk, oldest first.
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::Integrity`] for the first file that fails
    /// verification; [`crate::ServiceError::Persistence`] for I/O failures.
    pub fn try_get_archived_events(&self) -> ServiceResult<Vec<ArchivedEventBatch>> {
        let dir = self.dir()?;
        let mut batches = Vec::new();
        for id in archive::list(&dir)? {
            batches.push(archive::read(&dir, id)?);
        }
        batches.sort_by(|a, b| a.archived_at.cmp(&b.archived_at).then(a.id.cmp(&b.id)));
        Ok(batches)
    }

    /// Restores events from an archived batch.
    ///
    /// The error text is the one of [`EventArchiver::try_restore_batch`].
    pub fn restore_batch(
        &self,
        batch_id: Uuid,
        event_store: &mut EventStore,
    ) -> Result<usize, String> {
        self.try_restore_batch(batch_id, event_store)
            .map_err(|e| e.to_string())
    }

    /// Reads and verifies the archive file of `batch_id` and records its
    /// events in `event_store` (the file stays).
    ///
    /// # Errors
    ///
    /// [`crate::ServiceError::InvalidInput`] for an unknown batch;
    /// [`crate::ServiceError::Integrity`] for a file that fails
    /// verification (nothing is recorded).
    pub fn try_restore_batch(
        &self,
        batch_id: Uuid,
        event_store: &mut EventStore,
    ) -> ServiceResult<usize> {
        let batch = archive::read(&self.dir()?, batch_id)?;
        let count = batch.events.len();
        for event in batch.events {
            event_store.record(event);
        }
        Ok(count)
    }
}

// ========================================================================
// 5. Event Schema Evolution Support
// ========================================================================

/// Event schema version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SchemaVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SchemaVersion {
    /// Creates a new schema version.
    pub fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Returns the current schema version.
    pub fn current() -> Self {
        Self::new(1, 0, 0)
    }
}

impl std::fmt::Display for SchemaVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Event envelope with schema versioning.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionedEvent {
    /// Schema version
    pub schema_version: SchemaVersion,
    /// Event ID
    pub event_id: Uuid,
    /// Timestamp
    pub timestamp: DateTime<Utc>,
    /// Event data
    pub event: RegistryEvent,
    /// Migration history
    pub migration_history: Vec<SchemaVersion>,
}

impl VersionedEvent {
    /// Creates a new versioned event.
    pub fn new(event: RegistryEvent) -> Self {
        Self {
            schema_version: SchemaVersion::current(),
            event_id: Uuid::new_v4(),
            timestamp: Utc::now(),
            event,
            migration_history: Vec::new(),
        }
    }
}

/// Schema migration handler.
#[allow(clippy::wrong_self_convention)]
pub trait SchemaMigration: Send + Sync {
    /// Source schema version.
    fn from_version(&self) -> SchemaVersion;

    /// Target schema version.
    fn to_version(&self) -> SchemaVersion;

    /// Migrates an event to the new schema.
    fn migrate(&self, event: RegistryEvent) -> Result<RegistryEvent, String>;
}

/// Schema evolution manager.
pub struct SchemaEvolutionManager {
    current_version: SchemaVersion,
    migrations: Vec<Box<dyn SchemaMigration>>,
}

impl SchemaEvolutionManager {
    /// Creates a new schema evolution manager.
    pub fn new() -> Self {
        Self {
            current_version: SchemaVersion::current(),
            migrations: Vec::new(),
        }
    }

    /// Registers a schema migration.
    pub fn register_migration(&mut self, migration: Box<dyn SchemaMigration>) {
        self.migrations.push(migration);
    }

    /// Migrates an event to the current schema version.
    pub fn migrate_event(&self, mut versioned: VersionedEvent) -> Result<VersionedEvent, String> {
        while versioned.schema_version < self.current_version {
            let migration = self.find_migration(versioned.schema_version)?;
            versioned.event = migration.migrate(versioned.event)?;
            versioned.migration_history.push(versioned.schema_version);
            versioned.schema_version = migration.to_version();
        }
        Ok(versioned)
    }

    fn find_migration(&self, from_version: SchemaVersion) -> Result<&dyn SchemaMigration, String> {
        self.migrations
            .iter()
            .find(|m| m.from_version() == from_version)
            .map(|b| b.as_ref())
            .ok_or_else(|| format!("No migration found from version {}", from_version))
    }

    /// Gets the current schema version.
    pub fn current_version(&self) -> SchemaVersion {
        self.current_version
    }
}

impl Default for SchemaEvolutionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
