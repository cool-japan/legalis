//! Per-user behaviour baselines and anomaly scoring for
//! [`super::IntrusionDetector`].
//!
//! For every user the detector learns, from that user's own events:
//!
//! - an hour-of-day histogram (UTC). An event in an hour whose
//!   Laplace-smoothed probability (count + 1) / (n + 24) is below
//!   [`RARE_HOUR_PROBABILITY`] is unusual for that user, once the baseline
//!   holds at least [`MIN_BASELINE_EVENTS`] events;
//! - the logarithms of the gaps between consecutive events (the last
//!   [`MAX_GAPS_PER_USER`]). A gap whose Iglewicz–Hoaglin modified z-score
//!   is below −3.5 (far faster than this user's usual pace) is a rapid
//!   access, once [`MIN_BASELINE_EVENTS`] gaps are known.
//!
//! Two rules need no baseline because they count what the log shows: more
//! than five failed logins from one address within ten minutes, and a rate
//! limiter's own report of an exceeded limit.
//!
//! An event flagged as an anomaly is not added to the baseline, so an
//! attacker cannot teach the detector that the attack is normal by
//! repeating it.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Timelike, Utc};

use super::stats::{MODIFIED_Z_OUTLIER, RobustScale};
use super::{AnomalyDetection, SecurityEvent, SecurityEventType};

/// Events (or gaps) a baseline needs before it judges anything.
pub const MIN_BASELINE_EVENTS: usize = 20;
/// Baseline size at which [`AnomalyDetection::confidence`] reaches 0.5;
/// confidence of a baseline judgement is n / (n + this).
pub const BASELINE_HALF_CONFIDENCE: f64 = 20.0;
/// Below this smoothed probability an hour of the day is unusual for a
/// user.
pub const RARE_HOUR_PROBABILITY: f64 = 0.01;
/// Gaps between events remembered per user.
pub const MAX_GAPS_PER_USER: usize = 500;
/// Users whose baselines are kept; the least recently seen is dropped
/// beyond this.
pub const MAX_TRACKED_USERS: usize = 100_000;
/// Failed logins from one address within [`FAILED_LOGIN_WINDOW_MINUTES`]
/// above which the address is attacking.
pub const FAILED_LOGIN_BURST: usize = 5;
/// The window of the failed-login rule.
pub const FAILED_LOGIN_WINDOW_MINUTES: i64 = 10;

/// What one user's past events look like.
#[derive(Debug, Clone, Default)]
pub(super) struct UserBaseline {
    hours: [u32; 24],
    events: usize,
    log_gaps: VecDeque<f64>,
    last_seen: Option<DateTime<Utc>>,
}

impl UserBaseline {
    fn learn(&mut self, at: DateTime<Utc>) {
        self.hours[at.hour() as usize % 24] += 1;
        self.events += 1;
        if let Some(gap) = self.gap_seconds(at) {
            self.log_gaps.push_back(gap.ln_1p());
            if self.log_gaps.len() > MAX_GAPS_PER_USER {
                self.log_gaps.pop_front();
            }
        }
        if self.last_seen.is_none_or(|last| at > last) {
            self.last_seen = Some(at);
        }
    }

    fn gap_seconds(&self, at: DateTime<Utc>) -> Option<f64> {
        let last = self.last_seen?;
        let delta = at - last;
        let micros = delta.num_microseconds()?;
        (micros >= 0).then(|| micros as f64 / 1e6)
    }

    fn hour_probability(&self, at: DateTime<Utc>) -> f64 {
        let count = f64::from(self.hours[at.hour() as usize % 24]);
        (count + 1.0) / (self.events as f64 + 24.0)
    }
}

fn baseline_confidence(n: usize) -> f64 {
    let n = n as f64;
    n / (n + BASELINE_HALF_CONFIDENCE)
}

/// The per-user baselines of one detector.
#[derive(Debug, Default)]
pub(super) struct Baselines {
    users: HashMap<String, UserBaseline>,
}

impl Baselines {
    pub(super) fn events_of(&self, user: &str) -> usize {
        self.users.get(user).map_or(0, |b| b.events)
    }

    fn learn(&mut self, user: &str, at: DateTime<Utc>) {
        if !self.users.contains_key(user) && self.users.len() >= MAX_TRACKED_USERS {
            let oldest = self
                .users
                .iter()
                .min_by_key(|(_, b)| b.last_seen)
                .map(|(name, _)| name.clone());
            if let Some(oldest) = oldest {
                self.users.remove(&oldest);
            }
        }
        self.users.entry(user.to_string()).or_default().learn(at);
    }

    /// Scores `event` against the history and the user's baseline, then
    /// learns from it unless it is an anomaly.
    pub(super) fn assess(
        &mut self,
        event: &SecurityEvent,
        history: &VecDeque<SecurityEvent>,
    ) -> AnomalyDetection {
        let mut threat_score = event.event_type.base_threat_score();
        let mut reasons = Vec::new();
        let mut is_anomaly = false;
        // Confidence of each judgement made: 1.0 for counted facts, the
        // baseline weight for statistical ones.
        let mut judgements: Vec<f64> = Vec::new();

        if event.event_type == SecurityEventType::FailedLogin {
            let recent_failures = history
                .iter()
                .filter(|e| {
                    e.event_type == SecurityEventType::FailedLogin
                        && e.source_ip == event.source_ip
                        && e.timestamp <= event.timestamp
                        && (event.timestamp - e.timestamp).num_minutes()
                            < FAILED_LOGIN_WINDOW_MINUTES
                })
                .count();
            if recent_failures > FAILED_LOGIN_BURST {
                threat_score += 0.3;
                is_anomaly = true;
                judgements.push(1.0);
                reasons.push(format!(
                    "{recent_failures} failed logins from {} in {FAILED_LOGIN_WINDOW_MINUTES} minutes",
                    event.source_ip
                ));
            }
        }

        if event.event_type == SecurityEventType::RateLimitExceeded {
            is_anomaly = true;
            judgements.push(1.0);
            reasons.push("Rate limit exceeded".to_string());
        }

        let mut baseline_weight = 0.0;
        if let Some(user) = &event.user_id
            && let Some(baseline) = self.users.get(user)
        {
            baseline_weight = baseline_confidence(baseline.events);
            if baseline.events >= MIN_BASELINE_EVENTS {
                let p = baseline.hour_probability(event.timestamp);
                if p < RARE_HOUR_PROBABILITY {
                    threat_score += 0.2;
                    is_anomaly = true;
                    judgements.push(baseline_weight);
                    reasons.push(format!(
                        "Access at {:02}:00 UTC, an hour this user is seen in with probability {p:.4}",
                        event.timestamp.hour()
                    ));
                }
            }
            if baseline.log_gaps.len() >= MIN_BASELINE_EVENTS
                && let Some(gap) = baseline.gap_seconds(event.timestamp)
            {
                let samples: Vec<f64> = baseline.log_gaps.iter().copied().collect();
                let z = RobustScale::of(&samples).modified_z_score(gap.ln_1p());
                if z < -MODIFIED_Z_OUTLIER {
                    threat_score += 0.3;
                    is_anomaly = true;
                    judgements.push(baseline_confidence(samples.len()));
                    reasons.push(format!(
                        "Access {gap:.3} s after the previous one, far faster than this user's usual \
                         pace (modified z-score {z:.2})"
                    ));
                }
            }
        }

        let threat_score = threat_score.min(1.0);
        let is_anomaly = is_anomaly || threat_score > 0.7;
        let confidence = judgements
            .iter()
            .copied()
            .fold(None, |acc: Option<f64>, c| {
                Some(acc.map_or(c, |a| a.max(c)))
            })
            .unwrap_or(baseline_weight);

        if !is_anomaly && let Some(user) = &event.user_id {
            self.learn(user, event.timestamp);
        }

        AnomalyDetection {
            event: event.clone(),
            is_anomaly,
            threat_score,
            confidence,
            reason: reasons.join("; "),
        }
    }
}
