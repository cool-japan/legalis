//! Judging the triples of a graph against violations and retention periods.

use super::{
    ComplianceFramework, ComplianceManager, ComplianceReport, DataClassification, RequestStatus,
};
use crate::{LodError, LodResult, RdfValue, Triple};
use chrono::{DateTime, Duration, Utc};
use std::collections::{BTreeSet, HashMap, HashSet};

/// What is known about the data of a resource.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ResourceRecord {
    /// The classification of its data.
    pub classification: DataClassification,
    /// When its data was created.
    pub created_at: DateTime<Utc>,
    /// Whether it is under a legal hold.
    pub legal_hold: bool,
}

impl ResourceRecord {
    /// A record of a resource under no legal hold.
    #[must_use]
    pub fn new(classification: DataClassification, created_at: DateTime<Utc>) -> Self {
        Self {
            classification,
            created_at,
            legal_hold: false,
        }
    }

    /// Puts the resource under a legal hold, or releases it.
    #[must_use]
    pub fn with_legal_hold(mut self, legal_hold: bool) -> Self {
        self.legal_hold = legal_hold;
        self
    }
}

/// A [`ComplianceReport`] that was made by looking at triples.
///
/// Each distinct triple is counted once: as non-compliant, else as
/// undetermined, else as compliant.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TripleEvaluation {
    /// The report. Its totals are of distinct triples.
    pub report: ComplianceReport,
    /// Triples of a resource named by an open violation, or kept beyond its
    /// retention period.
    pub non_compliant: usize,
    /// Triples of which it cannot be told: nothing is known about their
    /// subject, or no retention policy covers its classification, or there is
    /// a violation that names no resource.
    pub undetermined: usize,
    /// Resources kept beyond their retention period, in order.
    pub expired_resources: Vec<String>,
    /// Open violations that name no resource, so that no triple can be told
    /// to be unaffected.
    pub unattributed_violations: usize,
}

impl ComplianceManager {
    /// Judges each distinct triple at the end of the period.
    ///
    /// A triple is non-compliant when its subject or object is a resource of
    /// a violation of the framework that was detected by then and is not
    /// remediated, or when the data of its subject is older than the shortest
    /// retention period of the policies for its classification. A legal hold
    /// keeps data from expiring under a policy that is not
    /// `legal_hold_exempt`.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the period ends before it starts.
    pub fn evaluate_triples(
        &self,
        framework: ComplianceFramework,
        period_start: DateTime<Utc>,
        period_end: DateTime<Utc>,
        triples: &[Triple],
        resources: &HashMap<String, ResourceRecord>,
    ) -> LodResult<TripleEvaluation> {
        if period_end < period_start {
            return Err(LodError::SerializationError(
                "the period ends before it starts".to_string(),
            ));
        }
        let open: Vec<_> = self
            .violations
            .iter()
            .filter(|v| v.framework == framework && !v.remediated && v.detected_at <= period_end)
            .collect();
        let violating: HashSet<&str> = open
            .iter()
            .flat_map(|v| v.affected_resources.iter().map(String::as_str))
            .collect();
        let unattributed = open
            .iter()
            .filter(|v| v.affected_resources.is_empty())
            .count();

        let mut seen = HashSet::new();
        let mut expired = BTreeSet::new();
        let (mut total, mut non_compliant, mut undetermined) = (0, 0, 0);
        for triple in triples {
            if !seen.insert((&triple.subject, &triple.predicate, &triple.object)) {
                continue;
            }
            total += 1;
            let kept = resources
                .get(&triple.subject)
                .and_then(|record| self.expired(record, period_end));
            if kept == Some(true) {
                expired.insert(triple.subject.clone());
            }
            let object = match &triple.object {
                RdfValue::Uri(uri) => Some(uri.as_str()),
                _ => None,
            };
            if kept == Some(true)
                || violating.contains(triple.subject.as_str())
                || object.is_some_and(|o| violating.contains(o))
            {
                non_compliant += 1;
            } else if kept.is_none() || unattributed > 0 {
                undetermined += 1;
            }
        }

        let mut report = ComplianceReport::new(framework, period_start, period_end);
        report.total_triples = total;
        report.compliant_triples = total - non_compliant - undetermined;
        report.violations = self
            .violations
            .iter()
            .filter(|v| {
                v.framework == framework
                    && v.detected_at <= period_end
                    && (!v.remediated || v.detected_at >= period_start)
            })
            .cloned()
            .collect();
        report.rights_requests_processed = self.completed_requests(period_start, period_end);
        Ok(TripleEvaluation {
            report,
            non_compliant,
            undetermined,
            expired_resources: expired.into_iter().collect(),
            unattributed_violations: unattributed,
        })
    }

    pub(super) fn completed_requests(&self, start: DateTime<Utc>, end: DateTime<Utc>) -> usize {
        self.requests
            .values()
            .filter(|r| {
                r.status == RequestStatus::Completed
                    && r.completed_at.is_some_and(|c| c >= start && c <= end)
            })
            .count()
    }

    /// Whether data is older than it may be; `None` when no policy tells.
    fn expired(&self, record: &ResourceRecord, at: DateTime<Utc>) -> Option<bool> {
        let policies = self
            .policies
            .values()
            .filter(|p| p.classification == record.classification);
        let mut covered = false;
        let mut expired = false;
        for policy in policies {
            covered = true;
            if record.legal_hold && !policy.legal_hold_exempt {
                continue;
            }
            // A period too long to be represented never ends.
            let period = i64::try_from(policy.retention_days)
                .ok()
                .and_then(Duration::try_days);
            expired |= period.is_some_and(|p| at.signed_duration_since(record.created_at) > p);
        }
        covered.then_some(expired)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compliance::{ComplianceViolation, RetentionPolicy, ViolationSeverity};
    use chrono::TimeZone;

    fn day(month: u32, day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, month, day, 0, 0, 0)
            .single()
            .expect("a date")
    }

    fn triple(s: &str) -> Triple {
        Triple {
            subject: s.to_string(),
            predicate: "rdfs:label".to_string(),
            object: RdfValue::string("x"),
        }
    }

    fn evaluate(manager: &ComplianceManager) -> TripleEvaluation {
        let records = [
            (
                "ex:new",
                ResourceRecord::new(DataClassification::PII, day(6, 1)),
            ),
            (
                "ex:old",
                ResourceRecord::new(DataClassification::PII, day(1, 1)),
            ),
            (
                "ex:held",
                ResourceRecord::new(DataClassification::PII, day(1, 1)).with_legal_hold(true),
            ),
            (
                "ex:public",
                ResourceRecord::new(DataClassification::Public, day(1, 1)),
            ),
            (
                "ex:bad",
                ResourceRecord::new(DataClassification::PII, day(6, 1)),
            ),
        ];
        let records = records
            .into_iter()
            .map(|(name, record)| (name.to_string(), record))
            .collect();
        let triples: Vec<_> = [
            "ex:new",
            "ex:new",
            "ex:old",
            "ex:held",
            "ex:public",
            "ex:bad",
            "ex:unknown",
        ]
        .into_iter()
        .map(triple)
        .collect();
        manager
            .evaluate_triples(
                ComplianceFramework::GDPR,
                day(1, 1),
                day(7, 1),
                &triples,
                &records,
            )
            .expect("evaluated")
    }

    fn violation(detected: DateTime<Utc>) -> ComplianceViolation {
        let mut violation =
            ComplianceViolation::new(ComplianceFramework::GDPR, ViolationSeverity::High, "leak");
        violation.detected_at = detected;
        violation
    }

    #[test]
    fn retention_and_violations_decide_and_the_unknown_is_not_compliant() {
        let mut manager = ComplianceManager::new();
        manager.add_policy(RetentionPolicy::new(
            "p",
            "PII",
            DataClassification::PII,
            90,
        ));
        manager.record_violation(violation(day(2, 1)).add_affected_resource("ex:bad"));
        let result = evaluate(&manager);
        assert_eq!(result.report.total_triples, 6);
        // new, and held by the legal hold
        assert_eq!(result.report.compliant_triples, 2);
        // old and bad
        assert_eq!(result.non_compliant, 2);
        // public without a policy, and unknown
        assert_eq!(result.undetermined, 2);
        assert_eq!(result.expired_resources, ["ex:old"]);

        manager.record_violation(violation(day(3, 1)));
        let result = evaluate(&manager);
        assert_eq!(result.report.compliant_triples, 0);
        assert_eq!(result.unattributed_violations, 1);
        assert_eq!(result.non_compliant, 2);
    }

    #[test]
    fn a_policy_longer_than_time_never_ends_and_a_bad_period_is_refused() {
        let mut manager = ComplianceManager::new();
        manager.add_policy(RetentionPolicy::new(
            "p",
            "forever",
            DataClassification::PII,
            usize::MAX,
        ));
        assert!(evaluate(&manager).expired_resources.is_empty());
        let error = manager.evaluate_triples(
            ComplianceFramework::GDPR,
            day(7, 1),
            day(1, 1),
            &[],
            &HashMap::new(),
        );
        assert!(error.is_err());
    }
}
