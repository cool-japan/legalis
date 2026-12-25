use super::*;

/// GraphQL subscription events for real-time updates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SubscriptionEvent {
    /// Statute was registered
    StatuteRegistered {
        statute_id: String,
        timestamp: DateTime<Utc>,
    },
    /// Statute was updated
    StatuteUpdated {
        statute_id: String,
        version: u32,
        timestamp: DateTime<Utc>,
    },
    /// Statute was deleted
    StatuteDeleted {
        statute_id: String,
        timestamp: DateTime<Utc>,
    },
    /// Statute status changed
    StatusChanged {
        statute_id: String,
        old_status: StatuteStatus,
        new_status: StatuteStatus,
        timestamp: DateTime<Utc>,
    },
}

mod subscriptions;

pub use subscriptions::{
    DEFAULT_SUBSCRIPTION_CAPACITY, PublishReport, SUBSCRIPTION_EVENT_TYPES, StatuteAttributeSource,
    StatuteAttributes, SubscriptionReceiver,
};

/// Subscription manager: delivers published events to the subscribers
/// whose filter matches (see [`SubscriptionManager::subscribe_channel`]).
#[derive(Debug, Clone)]
pub struct SubscriptionManager {
    /// Filters registered with [`SubscriptionManager::subscribe`] (no
    /// receiving end).
    subscriptions: Arc<Mutex<HashMap<Uuid, SubscriptionFilter>>>,
    /// Published events (stored for testing/replay)
    published_events: Arc<Mutex<Vec<SubscriptionEvent>>>,
    /// Subscribers with a queue.
    delivery: Arc<Mutex<subscriptions::Delivery>>,
}

/// Filter for subscriptions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionFilter {
    /// Filter by statute IDs
    pub statute_ids: Option<Vec<String>>,
    /// Filter by jurisdictions
    pub jurisdictions: Option<Vec<String>>,
    /// Filter by tags
    pub tags: Option<Vec<String>>,
    /// Filter by event types
    pub event_types: Option<Vec<String>>,
}

impl SubscriptionManager {
    /// Creates a new subscription manager.
    pub fn new() -> Self {
        Self {
            subscriptions: Arc::new(Mutex::new(HashMap::new())),
            published_events: Arc::new(Mutex::new(Vec::new())),
            delivery: Arc::new(Mutex::new(subscriptions::Delivery::default())),
        }
    }

    /// Looks up the jurisdiction and tags of statutes in `source`, which
    /// filters on `jurisdictions` or `tags` need (for example an
    /// `Arc<RwLock<StatuteRegistry>>`).
    #[must_use]
    pub fn with_attribute_source(self, source: Arc<dyn StatuteAttributeSource>) -> Self {
        crate::sync_util::lock(&self.delivery).set_source(source);
        self
    }

    /// Registers `filter` without a receiving end: nothing is ever
    /// delivered to it. Use [`SubscriptionManager::subscribe_channel`] to
    /// receive events.
    pub fn subscribe(&self, filter: SubscriptionFilter) -> Uuid {
        let subscription_id = Uuid::new_v4();
        crate::sync_util::lock(&self.subscriptions).insert(subscription_id, filter);
        subscription_id
    }

    /// Subscribes with `filter` and a queue of
    /// [`DEFAULT_SUBSCRIPTION_CAPACITY`] events; see
    /// [`SubscriptionManager::subscribe_channel_with_capacity`].
    ///
    /// # Errors
    ///
    /// As [`SubscriptionManager::subscribe_channel_with_capacity`].
    pub fn subscribe_channel(
        &self,
        filter: SubscriptionFilter,
    ) -> ServiceResult<SubscriptionReceiver> {
        self.subscribe_channel_with_capacity(filter, DEFAULT_SUBSCRIPTION_CAPACITY)
    }

    /// Subscribes with `filter`; matching events are queued (up to
    /// `capacity`; further events are dropped for this subscriber and
    /// counted) for the returned receiver.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown event type name or a
    /// capacity of 0; [`ServiceError::NotConfigured`] for a filter on
    /// jurisdictions or tags without an attribute source.
    pub fn subscribe_channel_with_capacity(
        &self,
        filter: SubscriptionFilter,
        capacity: usize,
    ) -> ServiceResult<SubscriptionReceiver> {
        crate::sync_util::lock(&self.delivery).subscribe(Uuid::new_v4(), filter, capacity)
    }

    /// Unsubscribes.
    pub fn unsubscribe(&self, subscription_id: Uuid) -> bool {
        let filter_only = crate::sync_util::lock(&self.subscriptions)
            .remove(&subscription_id)
            .is_some();
        let with_queue = crate::sync_util::lock(&self.delivery).remove(&subscription_id);
        filter_only || with_queue
    }

    /// Publishes an event to every subscriber whose filter matches, and
    /// records it in the replay log.
    pub fn publish(&self, event: SubscriptionEvent) {
        let _ = self.publish_with_report(event);
    }

    /// As [`SubscriptionManager::publish`], reporting what happened to the
    /// event per subscriber.
    pub fn publish_with_report(&self, event: SubscriptionEvent) -> PublishReport {
        let report = crate::sync_util::lock(&self.delivery).publish(&event);
        crate::sync_util::lock(&self.published_events).push(event);
        report
    }

    /// Events dropped for subscriber `subscription_id` because its queue
    /// was full; `None` for an unknown subscriber.
    #[must_use]
    pub fn dropped_events(&self, subscription_id: Uuid) -> Option<usize> {
        crate::sync_util::lock(&self.delivery).dropped(&subscription_id)
    }

    /// Gets active subscription count (with and without a queue).
    pub fn subscription_count(&self) -> usize {
        crate::sync_util::lock(&self.subscriptions).len()
            + crate::sync_util::lock(&self.delivery).len()
    }

    /// Gets published events (for testing).
    pub fn get_published_events(&self) -> Vec<SubscriptionEvent> {
        crate::sync_util::lock(&self.published_events).clone()
    }

    /// Clears published events.
    pub fn clear_events(&self) {
        crate::sync_util::lock(&self.published_events).clear();
    }
}

impl Default for SubscriptionManager {
    fn default() -> Self {
        Self::new()
    }
}

pub mod grpc;

pub mod streaming;

/// Enhanced bulk operations.
pub mod bulk {
    use super::*;

    /// Bulk operation type.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    pub enum BulkOperationType {
        /// Register multiple statutes
        Register,
        /// Update multiple statutes
        Update,
        /// Delete multiple statutes
        Delete,
        /// Archive multiple statutes
        Archive,
        /// Change status for multiple statutes
        ChangeStatus,
    }

    /// Bulk operation request.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct BulkOperationRequest {
        /// Operation type
        pub operation_type: BulkOperationType,
        /// Statute IDs (for update/delete/archive/status change)
        pub statute_ids: Vec<String>,
        /// Statute entries (for register)
        pub statute_entries: Vec<StatuteEntry>,
        /// New status (for status change)
        pub new_status: Option<StatuteStatus>,
        /// Continue on error flag
        pub continue_on_error: bool,
    }

    /// Bulk operation response.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct BulkOperationResponse {
        /// Operation type
        pub operation_type: BulkOperationType,
        /// Total items processed
        pub total_processed: usize,
        /// Successful operations
        pub successful: usize,
        /// Failed operations
        pub failed: usize,
        /// Error details
        pub errors: Vec<BulkOperationError>,
        /// Duration in milliseconds
        pub duration_ms: u64,
    }

    /// Bulk operation error.
    #[derive(Debug, Clone, Serialize, Deserialize)]
    pub struct BulkOperationError {
        /// Statute ID
        pub statute_id: String,
        /// Error message
        pub error: String,
    }

    impl BulkOperationResponse {
        /// Creates a new bulk operation response.
        pub fn new(operation_type: BulkOperationType) -> Self {
            Self {
                operation_type,
                total_processed: 0,
                successful: 0,
                failed: 0,
                errors: Vec::new(),
                duration_ms: 0,
            }
        }

        /// Calculates success rate (0.0 to 1.0).
        pub fn success_rate(&self) -> f64 {
            if self.total_processed == 0 {
                0.0
            } else {
                self.successful as f64 / self.total_processed as f64
            }
        }

        /// Checks if all operations succeeded.
        pub fn is_complete_success(&self) -> bool {
            self.failed == 0 && self.total_processed > 0
        }
    }

    /// Bulk operation executor.
    pub struct BulkOperationExecutor {
        registry: Arc<Mutex<StatuteRegistry>>,
    }

    impl BulkOperationExecutor {
        /// Creates a new bulk operation executor.
        pub fn new(registry: Arc<Mutex<StatuteRegistry>>) -> Self {
            Self { registry }
        }

        /// Executes a bulk operation.
        pub fn execute(&self, request: BulkOperationRequest) -> BulkOperationResponse {
            let start = std::time::Instant::now();
            let mut response = BulkOperationResponse::new(request.operation_type);

            match request.operation_type {
                BulkOperationType::Register => {
                    for entry in request.statute_entries {
                        response.total_processed += 1;
                        let statute_id = entry.statute.id.clone();
                        let mut registry = crate::sync_util::lock(&self.registry);
                        match registry.register(entry) {
                            Ok(_) => response.successful += 1,
                            Err(e) => {
                                response.failed += 1;
                                response.errors.push(BulkOperationError {
                                    statute_id: statute_id.clone(),
                                    error: e.to_string(),
                                });
                                if !request.continue_on_error {
                                    break;
                                }
                            }
                        }
                    }
                }
                BulkOperationType::Delete => {
                    for statute_id in &request.statute_ids {
                        response.total_processed += 1;
                        let mut registry = crate::sync_util::lock(&self.registry);
                        match registry.delete(statute_id) {
                            Ok(_) => response.successful += 1,
                            Err(e) => {
                                response.failed += 1;
                                response.errors.push(BulkOperationError {
                                    statute_id: statute_id.clone(),
                                    error: e.to_string(),
                                });
                                if !request.continue_on_error {
                                    break;
                                }
                            }
                        }
                    }
                }
                BulkOperationType::Archive => {
                    for statute_id in &request.statute_ids {
                        response.total_processed += 1;
                        let mut registry = crate::sync_util::lock(&self.registry);
                        match registry.archive_statute(statute_id, "Bulk archive".to_string()) {
                            Ok(_) => response.successful += 1,
                            Err(e) => {
                                response.failed += 1;
                                response.errors.push(BulkOperationError {
                                    statute_id: statute_id.clone(),
                                    error: e.to_string(),
                                });
                                if !request.continue_on_error {
                                    break;
                                }
                            }
                        }
                    }
                }
                BulkOperationType::ChangeStatus => {
                    if let Some(new_status) = request.new_status {
                        for statute_id in &request.statute_ids {
                            response.total_processed += 1;
                            let mut registry = crate::sync_util::lock(&self.registry);
                            match registry.set_status(statute_id, new_status) {
                                Ok(_) => response.successful += 1,
                                Err(e) => {
                                    response.failed += 1;
                                    response.errors.push(BulkOperationError {
                                        statute_id: statute_id.clone(),
                                        error: e.to_string(),
                                    });
                                    if !request.continue_on_error {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                BulkOperationType::Update => {
                    // Update operations would need statute entries
                    for entry in request.statute_entries {
                        response.total_processed += 1;
                        let statute_id = entry.statute.id.clone();
                        let mut registry = crate::sync_util::lock(&self.registry);
                        match registry.update(&statute_id, entry.statute.clone()) {
                            Ok(_) => response.successful += 1,
                            Err(e) => {
                                response.failed += 1;
                                response.errors.push(BulkOperationError {
                                    statute_id,
                                    error: e.to_string(),
                                });
                                if !request.continue_on_error {
                                    break;
                                }
                            }
                        }
                    }
                }
            }

            response.duration_ms = start.elapsed().as_millis() as u64;
            response
        }
    }
}

pub mod sdk_gen;

#[cfg(test)]
mod tests_subscriptions;
