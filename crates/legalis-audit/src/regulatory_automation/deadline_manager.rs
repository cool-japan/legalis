//! Deadline management for regulatory compliance.
//!
//! Tracks regulatory deadlines, sends reminders, and monitors
//! compliance submission timeliness.

use crate::{AuditResult, timespan};
use chrono::{DateTime, Duration, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Deadline manager for regulatory compliance
pub struct DeadlineManager {
    deadlines: HashMap<Uuid, Deadline>,
    reminders: ReminderConfig,
    notifications: Vec<DeadlineNotification>,
    /// What was notified, per deadline: the limits, `None` for overdue.
    notified: HashSet<(Uuid, Option<usize>)>,
    clock: Arc<dyn Clock>,
}

impl DeadlineManager {
    /// Create a new deadline manager
    pub fn new() -> Self {
        Self::with_reminders(ReminderConfig::default())
    }

    /// Create with custom reminder configuration
    pub fn with_reminders(reminders: ReminderConfig) -> Self {
        Self {
            deadlines: HashMap::new(),
            reminders,
            notifications: Vec::new(),
            notified: HashSet::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Uses `clock` for everything that depends on the current time.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Add a deadline. One with the id of an existing deadline replaces it,
    /// and its reminders start again.
    pub fn add_deadline(&mut self, deadline: Deadline) -> Uuid {
        let id = deadline.id;
        self.deadlines.insert(id, deadline);
        self.notified.retain(|(of, _)| *of != id);
        id
    }

    /// Get a deadline by ID
    pub fn get_deadline(&self, id: Uuid) -> Option<&Deadline> {
        self.deadlines.get(&id)
    }

    /// Get all deadlines
    pub fn all_deadlines(&self) -> Vec<&Deadline> {
        self.deadlines.values().collect()
    }

    /// Open deadlines due within `days` from now, overdue ones included.
    pub fn get_upcoming_deadlines(&self, days: i64) -> Vec<&Deadline> {
        let cutoff = timespan::after(self.clock.now(), timespan::days(days));
        self.deadlines
            .values()
            .filter(|d| {
                d.due_date <= cutoff
                    && d.status != DeadlineStatus::Completed
                    && d.status != DeadlineStatus::Cancelled
            })
            .collect()
    }

    /// Get overdue deadlines
    pub fn get_overdue_deadlines(&self) -> Vec<&Deadline> {
        let now = self.clock.now();
        self.deadlines
            .values()
            .filter(|d| {
                d.due_date < now
                    && d.status != DeadlineStatus::Completed
                    && d.status != DeadlineStatus::Cancelled
            })
            .collect()
    }

    /// Mark deadline as completed
    pub fn complete_deadline(&mut self, id: Uuid) -> AuditResult<()> {
        let deadline = self
            .deadlines
            .get_mut(&id)
            .ok_or(crate::AuditError::RecordNotFound(id))?;

        deadline.status = DeadlineStatus::Completed;
        deadline.completed_at = Some(self.clock.now());

        Ok(())
    }

    /// Cancel a deadline
    pub fn cancel_deadline(&mut self, id: Uuid) -> AuditResult<()> {
        let deadline = self
            .deadlines
            .get_mut(&id)
            .ok_or(crate::AuditError::RecordNotFound(id))?;

        deadline.status = DeadlineStatus::Cancelled;
        Ok(())
    }

    /// Creates the notifications that became due since the last call: for
    /// every open deadline one reminder when a configured limit is reached
    /// (only for the closest one when several were passed since then), and
    /// one when it is overdue. Each is given once.
    pub fn check_reminders(&mut self) -> Vec<DeadlineNotification> {
        let now = self.clock.now();
        let mut open: Vec<&Deadline> = self.deadlines.values().filter(|d| d.is_open()).collect();
        open.sort_by_key(|d| (d.due_date, d.id));
        let mut new_notifications = Vec::new();
        for deadline in open {
            let mut notify = |message: String, severity| {
                new_notifications.push(DeadlineNotification {
                    id: Uuid::new_v4(),
                    deadline_id: deadline.id,
                    regulation: deadline.regulation.clone(),
                    message,
                    severity,
                    created_at: now,
                    sent: false,
                });
            };
            if deadline.due_date < now {
                if self.reminders.notify_overdue && self.notified.insert((deadline.id, None)) {
                    let ago = match (now - deadline.due_date).num_days() {
                        0 => "less than a day".to_string(),
                        1 => "1 day".to_string(),
                        days => format!("{days} days"),
                    };
                    notify(
                        format!("OVERDUE: {} deadline passed {ago} ago", deadline.title),
                        NotificationSeverity::Critical,
                    );
                }
                continue;
            }
            let remaining = deadline.due_date - now;
            let mut reached: Vec<usize> = self
                .reminders
                .remind_before_days
                .iter()
                .copied()
                .filter(|days| {
                    remaining <= timespan::days(i64::try_from(*days).unwrap_or(i64::MAX))
                })
                .collect();
            reached.sort_unstable();
            let mut closest = None;
            for limit in reached {
                if self.notified.insert((deadline.id, Some(limit))) && closest.is_none() {
                    closest = Some(limit);
                }
            }
            let Some(limit) = closest else { continue };
            let days =
                remaining.num_days() + i64::from(remaining > Duration::days(remaining.num_days()));
            notify(
                format!(
                    "Reminder: {} deadline in {days} day{}",
                    deadline.title,
                    if days == 1 { "" } else { "s" }
                ),
                if limit <= 3 {
                    NotificationSeverity::Urgent
                } else if limit <= 7 {
                    NotificationSeverity::Warning
                } else {
                    NotificationSeverity::Info
                },
            );
        }
        self.notifications.extend(new_notifications.iter().cloned());
        new_notifications
    }

    /// Mark notification as sent
    pub fn mark_notification_sent(&mut self, notification_id: Uuid) -> AuditResult<()> {
        let notification = self
            .notifications
            .iter_mut()
            .find(|n| n.id == notification_id)
            .ok_or(crate::AuditError::RecordNotFound(notification_id))?;

        notification.sent = true;
        Ok(())
    }

    /// Get pending notifications
    pub fn get_pending_notifications(&self) -> Vec<&DeadlineNotification> {
        self.notifications.iter().filter(|n| !n.sent).collect()
    }

    /// Get all notifications
    pub fn all_notifications(&self) -> &[DeadlineNotification] {
        &self.notifications
    }

    /// Get deadlines by regulation
    pub fn get_deadlines_by_regulation(&self, regulation: &str) -> Vec<&Deadline> {
        self.deadlines
            .values()
            .filter(|d| d.regulation == regulation)
            .collect()
    }

    /// Get deadline statistics
    pub fn get_statistics(&self) -> DeadlineStatistics {
        let total = self.deadlines.len();
        let completed = self
            .deadlines
            .values()
            .filter(|d| d.status == DeadlineStatus::Completed)
            .count();
        let pending = self
            .deadlines
            .values()
            .filter(|d| d.status == DeadlineStatus::Pending)
            .count();
        let overdue = self.get_overdue_deadlines().len();

        // Decided: completed, or open and past due.
        let decided = completed + overdue;
        let on_time = self
            .deadlines
            .values()
            .filter(|d| d.status == DeadlineStatus::Completed)
            .filter(|d| d.completed_at.is_some_and(|at| at <= d.due_date))
            .count();
        let on_time_rate = if decided > 0 {
            (on_time as f64 / decided as f64) * 100.0
        } else {
            f64::NAN
        };

        DeadlineStatistics {
            total_deadlines: total,
            completed,
            pending,
            overdue,
            on_time_rate,
        }
    }
}

impl Default for DeadlineManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Regulatory deadline
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deadline {
    pub id: Uuid,
    pub title: String,
    pub regulation: String,
    pub description: String,
    pub due_date: DateTime<Utc>,
    pub status: DeadlineStatus,
    pub priority: DeadlinePriority,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

impl Deadline {
    /// Create a new deadline
    pub fn new(
        title: String,
        regulation: String,
        description: String,
        due_date: DateTime<Utc>,
        priority: DeadlinePriority,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            title,
            regulation,
            description,
            due_date,
            status: DeadlineStatus::Pending,
            priority,
            created_at: Utc::now(),
            completed_at: None,
        }
    }

    /// Check if deadline is overdue
    pub fn is_overdue(&self) -> bool {
        self.is_open() && Utc::now() > self.due_date
    }

    /// Neither completed nor cancelled.
    fn is_open(&self) -> bool {
        !matches!(
            self.status,
            DeadlineStatus::Completed | DeadlineStatus::Cancelled
        )
    }

    /// Get days until deadline
    pub fn days_until(&self) -> i64 {
        (self.due_date - Utc::now()).num_days()
    }
}

/// Deadline status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeadlineStatus {
    Pending,
    InProgress,
    Completed,
    Cancelled,
}

/// Deadline priority
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeadlinePriority {
    Low,
    Medium,
    High,
    Critical,
}

/// Reminder configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReminderConfig {
    /// Days before deadline to send reminders
    pub remind_before_days: Vec<usize>,
    /// Whether to notify when overdue
    pub notify_overdue: bool,
}

impl Default for ReminderConfig {
    fn default() -> Self {
        Self {
            remind_before_days: vec![30, 14, 7, 3, 1],
            notify_overdue: true,
        }
    }
}

/// Deadline notification
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadlineNotification {
    pub id: Uuid,
    pub deadline_id: Uuid,
    pub regulation: String,
    pub message: String,
    pub severity: NotificationSeverity,
    pub created_at: DateTime<Utc>,
    pub sent: bool,
}

/// Notification severity
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NotificationSeverity {
    Critical,
    Urgent,
    Warning,
    Info,
}

/// Deadline statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadlineStatistics {
    pub total_deadlines: usize,
    pub completed: usize,
    pub pending: usize,
    pub overdue: usize,
    /// The percentage of the deadlines completed or past due that were
    /// completed by their due date (one without a completion time counts as
    /// late); NaN (`null` in JSON) when there are none. See
    /// [`DeadlineStatistics::measured_on_time_rate`].
    #[serde(deserialize_with = "super::rate_or_null")]
    pub on_time_rate: f64,
}

impl DeadlineStatistics {
    /// The on-time rate, or `None` when no deadline is completed or past due.
    #[must_use]
    pub fn measured_on_time_rate(&self) -> Option<f64> {
        (!self.on_time_rate.is_nan()).then_some(self.on_time_rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deadline_manager_creation() {
        let manager = DeadlineManager::new();
        assert!(manager.deadlines.is_empty());
        assert!(manager.notifications.is_empty());
    }

    #[test]
    fn test_add_deadline() {
        let mut manager = DeadlineManager::new();
        let deadline = Deadline::new(
            "GDPR Report".to_string(),
            "GDPR".to_string(),
            "Annual GDPR compliance report".to_string(),
            Utc::now() + Duration::days(30),
            DeadlinePriority::High,
        );

        let id = manager.add_deadline(deadline);
        assert!(manager.get_deadline(id).is_some());
    }

    #[test]
    fn test_get_upcoming_deadlines() {
        let mut manager = DeadlineManager::new();

        // Deadline in 10 days
        manager.add_deadline(Deadline::new(
            "Test 1".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(10),
            DeadlinePriority::Medium,
        ));

        // Deadline in 40 days
        manager.add_deadline(Deadline::new(
            "Test 2".to_string(),
            "SOX".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(40),
            DeadlinePriority::Low,
        ));

        let upcoming = manager.get_upcoming_deadlines(30);
        assert_eq!(upcoming.len(), 1);
        assert_eq!(upcoming[0].title, "Test 1");
    }

    #[test]
    fn test_get_overdue_deadlines() {
        let mut manager = DeadlineManager::new();

        // Past deadline
        manager.add_deadline(Deadline::new(
            "Overdue Test".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() - Duration::days(5),
            DeadlinePriority::High,
        ));

        // Future deadline
        manager.add_deadline(Deadline::new(
            "Future Test".to_string(),
            "SOX".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(5),
            DeadlinePriority::Low,
        ));

        let overdue = manager.get_overdue_deadlines();
        assert_eq!(overdue.len(), 1);
        assert_eq!(overdue[0].title, "Overdue Test");
    }

    #[test]
    fn test_complete_deadline() {
        let mut manager = DeadlineManager::new();
        let deadline = Deadline::new(
            "Test".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(10),
            DeadlinePriority::Medium,
        );

        let id = manager.add_deadline(deadline);
        manager.complete_deadline(id).unwrap();

        let deadline = manager.get_deadline(id).unwrap();
        assert_eq!(deadline.status, DeadlineStatus::Completed);
        assert!(deadline.completed_at.is_some());
    }

    #[test]
    fn test_cancel_deadline() {
        let mut manager = DeadlineManager::new();
        let deadline = Deadline::new(
            "Test".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(10),
            DeadlinePriority::Low,
        );

        let id = manager.add_deadline(deadline);
        manager.cancel_deadline(id).unwrap();

        let deadline = manager.get_deadline(id).unwrap();
        assert_eq!(deadline.status, DeadlineStatus::Cancelled);
    }

    #[test]
    fn test_deadline_is_overdue() {
        let past_deadline = Deadline::new(
            "Test".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() - Duration::days(1),
            DeadlinePriority::High,
        );

        assert!(past_deadline.is_overdue());

        let future_deadline = Deadline::new(
            "Test".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(1),
            DeadlinePriority::Low,
        );

        assert!(!future_deadline.is_overdue());
    }

    #[test]
    fn test_deadline_days_until() {
        let deadline = Deadline::new(
            "Test".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(10),
            DeadlinePriority::Medium,
        );

        let days = deadline.days_until();
        assert!((9..=10).contains(&days));
    }

    #[test]
    fn test_get_deadlines_by_regulation() {
        let mut manager = DeadlineManager::new();

        manager.add_deadline(Deadline::new(
            "GDPR 1".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(10),
            DeadlinePriority::High,
        ));

        manager.add_deadline(Deadline::new(
            "GDPR 2".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(20),
            DeadlinePriority::Medium,
        ));

        manager.add_deadline(Deadline::new(
            "SOX 1".to_string(),
            "SOX".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(15),
            DeadlinePriority::Low,
        ));

        let gdpr_deadlines = manager.get_deadlines_by_regulation("GDPR");
        assert_eq!(gdpr_deadlines.len(), 2);
    }

    #[test]
    fn test_get_statistics() {
        let mut manager = DeadlineManager::new();

        let deadline1 = Deadline::new(
            "Test 1".to_string(),
            "GDPR".to_string(),
            "Description".to_string(),
            Utc::now() + Duration::days(10),
            DeadlinePriority::High,
        );
        let id1 = manager.add_deadline(deadline1);

        manager.add_deadline(Deadline::new(
            "Test 2".to_string(),
            "SOX".to_string(),
            "Description".to_string(),
            Utc::now() - Duration::days(5),
            DeadlinePriority::Medium,
        ));

        manager.complete_deadline(id1).unwrap();

        let stats = manager.get_statistics();
        assert_eq!(stats.total_deadlines, 2);
        assert_eq!(stats.completed, 1);
        assert_eq!(stats.pending, 1); // The overdue deadline is still Pending status
        assert_eq!(stats.overdue, 1);
    }

    #[test]
    fn test_custom_reminder_config() {
        let config = ReminderConfig {
            remind_before_days: vec![7, 3, 1],
            notify_overdue: true,
        };

        let manager = DeadlineManager::with_reminders(config);
        assert_eq!(manager.reminders.remind_before_days.len(), 3);
    }
}
