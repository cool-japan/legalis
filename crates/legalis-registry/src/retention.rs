//! What the registry's retention policy ([`RetentionPolicy`], archiving)
//! and data-retention rules ([`DataRetentionConfig`], archiving and
//! deletion) decide for one statute, and their execution.

use std::collections::HashSet;

use chrono::{DateTime, Utc};

use crate::time_util::days_before;
use crate::{
    DataRetentionConfig, DataRetentionRule, RetentionExecutionResult, RetentionPolicy,
    RetentionRule, StatuteEntry, StatuteRegistry, StatuteStatus,
};

/// What the data-retention rules decide for one statute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Keep,
    Archive,
    Delete,
}

/// The one outcome of all `rules` for `entry` at `now` (see
/// [`StatuteRegistry::apply_retention_rules`]).
fn outcome(rules: &[DataRetentionRule], entry: &StatuteEntry, now: DateTime<Utc>) -> Outcome {
    let older_than = |since: DateTime<Utc>, days: u32| {
        now.signed_duration_since(since).num_days() > i64::from(days)
    };
    let (mut archive, mut delete, mut period_running) = (false, false, false);
    for rule in rules {
        match rule {
            DataRetentionRule::RetainIndefinitely => return Outcome::Keep,
            DataRetentionRule::RetainUntil(until) if now <= *until => return Outcome::Keep,
            DataRetentionRule::RetainUntil(_) => delete = true,
            DataRetentionRule::RetainForDays(days) => {
                if older_than(entry.created_at, *days) {
                    delete = true;
                } else {
                    period_running = true;
                }
            }
            DataRetentionRule::DeleteInactiveAfterDays(days) => {
                delete |= !entry.is_active_at(now) && older_than(entry.modified_at, *days);
            }
            DataRetentionRule::ArchiveAfterDays(days) => {
                archive |= older_than(entry.created_at, *days);
            }
        }
    }
    if archive {
        Outcome::Archive
    } else if delete && !period_running {
        Outcome::Delete
    } else {
        Outcome::Keep
    }
}

impl StatuteRegistry {
    /// Applies data retention rules and returns the statutes deleted and
    /// archived (in a dry run: those that would be).
    ///
    /// All rules together give one outcome per statute, whatever their
    /// order:
    ///
    /// 1. [`DataRetentionRule::RetainIndefinitely`] and a
    ///    [`DataRetentionRule::RetainUntil`] date not yet passed keep the
    ///    statute where it is.
    /// 2. A due [`DataRetentionRule::ArchiveAfterDays`] archives it, "instead
    ///    of deleting" it.
    /// 3. A [`DataRetentionRule::RetainForDays`] period still running
    ///    prevents deletion (with several, the longest counts).
    /// 4. A `RetainForDays` period or `RetainUntil` date that is over and a
    ///    due [`DataRetentionRule::DeleteInactiveAfterDays`] delete it.
    ///
    /// Ages are counted in whole days on the registry's clock and must exceed
    /// the rule's number.
    pub fn apply_retention_rules(
        &mut self,
        config: &DataRetentionConfig,
    ) -> RetentionExecutionResult {
        let now = self.now();
        let mut decided: Vec<(String, Outcome)> = self
            .statutes
            .iter()
            .map(|(id, entry)| (id.clone(), outcome(config.rules(), entry, now)))
            .filter(|(_, outcome)| *outcome != Outcome::Keep)
            .collect();
        decided.sort_by(|a, b| a.0.cmp(&b.0));

        let (mut deleted, mut archived) = (Vec::new(), Vec::new());
        for (id, outcome) in decided {
            // Only what was really done is reported as done.
            match outcome {
                Outcome::Keep => {}
                Outcome::Delete => {
                    if config.is_dry_run() || self.delete(&id).is_ok() {
                        deleted.push(id);
                    }
                }
                Outcome::Archive => {
                    let reason = "Automatic retention policy".to_string();
                    if config.is_dry_run() || self.archive_statute(&id, reason).is_ok() {
                        archived.push(id);
                    }
                }
            }
        }
        let mut result = RetentionExecutionResult::new(deleted, archived, config.is_dry_run());
        result.executed_at = now;
        result
    }

    /// The statutes the registry's retention policy archives at `now`, with
    /// the reason (the decision of
    /// [`StatuteRegistry::apply_retention_policy`] and of its dry runs).
    pub(crate) fn due_for_archiving(&self, now: DateTime<Utc>) -> Vec<(String, String)> {
        let superseded: HashSet<&str> = self
            .statutes
            .values()
            .filter(|entry| took_effect(entry, now))
            .flat_map(|entry| {
                entry
                    .supersedes
                    .iter()
                    .map(String::as_str)
                    .filter(|id| *id != entry.statute.id)
            })
            .collect();
        self.statutes
            .iter()
            .filter_map(|(id, entry)| {
                let superseded = superseded.contains(id.as_str());
                retention_reason(&self.retention_policy, entry, superseded, now)
                    .map(|reason| (id.clone(), reason))
            })
            .collect()
    }
}

/// Whether `entry` is, or has been, law at `now`. Until then a statute
/// supersedes nothing: a bill does not take the law it would replace out of
/// force.
fn took_effect(entry: &StatuteEntry, now: DateTime<Utc>) -> bool {
    let reached = entry.effective_date.is_none_or(|date| date <= now);
    match entry.status {
        StatuteStatus::Active | StatuteStatus::Repealed | StatuteStatus::Superseded => reached,
        StatuteStatus::Draft | StatuteStatus::UnderReview | StatuteStatus::Approved => false,
    }
}

/// The reason of the first rule of `policy` that archives `entry` at `now`;
/// `superseded` tells whether another statute that took effect names it. A
/// number of days that leads out of the calendar never applies.
fn retention_reason(
    policy: &RetentionPolicy,
    entry: &StatuteEntry,
    superseded: bool,
    now: DateTime<Utc>,
) -> Option<String> {
    policy.rules.iter().find_map(|rule| {
        let (applies, reason) = match rule {
            RetentionRule::ExpiredStatutes { reason } => {
                (entry.expiry_date.is_some_and(|expiry| expiry < now), reason)
            }
            RetentionRule::OlderThanDays { days, reason } => (
                entry
                    .effective_date
                    .zip(days_before(now, *days))
                    .is_some_and(|(effective, limit)| effective < limit),
                reason,
            ),
            RetentionRule::ByStatus { status, reason } => (entry.status == *status, reason),
            RetentionRule::SupersededStatutes { reason } => (
                superseded || entry.status == StatuteStatus::Superseded,
                reason,
            ),
            RetentionRule::InactiveForDays { days, reason } => (
                days_before(now, *days).is_some_and(|limit| entry.modified_at < limit),
                reason,
            ),
        };
        applies.then(|| reason.clone())
    })
}
