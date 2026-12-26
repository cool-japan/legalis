//! Bitemporal knowledge modeling for legal data.
//!
//! This module provides comprehensive bitemporal modeling capabilities,
//! supporting both valid time (when facts are true in reality) and
//! transaction time (when facts were recorded in the system).
//!
//! ## Use Cases
//! - Legal statute amendments with retroactive effects
//! - Corrections to historical legal data
//! - Audit trails for legal knowledge changes
//! - Time-travel queries (what did we know when?)

use crate::temporal_rdf::{BitemporalTriple, TimePeriod};
use crate::{LodError, LodResult, RdfValue, Triple};
use chrono::{DateTime, TimeDelta, Utc};
use std::collections::{BTreeMap, HashMap};

/// Bitemporal database for legal knowledge
#[derive(Debug, Clone)]
pub struct BitemporalDatabase {
    /// Base namespace
    pub base_uri: String,
    /// Bitemporal triples
    pub triples: Vec<BitemporalTriple>,
}

/// All of time.
const ALWAYS: TimePeriod = TimePeriod {
    start: DateTime::<Utc>::MIN_UTC,
    end: None,
};

/// The next time that can be told apart.
fn just_after(time: DateTime<Utc>) -> DateTime<Utc> {
    time.checked_add_signed(TimeDelta::nanoseconds(1))
        .unwrap_or(time)
}

/// Whether a period contains all of another.
fn covers(outer: TimePeriod, inner: TimePeriod) -> bool {
    outer.start <= inner.start
        && outer
            .end
            .is_none_or(|end| inner.end.is_some_and(|inner| inner <= end))
}

/// What is left of a period without the part it shares with another.
fn without(whole: TimePeriod, part: &TimePeriod) -> Vec<TimePeriod> {
    let mut rest = Vec::new();
    if whole.start < part.start {
        rest.push(TimePeriod::new(whole.start, Some(part.start)));
    }
    // An instant includes its end.
    let after = match part.end {
        Some(end) if end == part.start => Some(just_after(end)),
        end => end,
    };
    if let Some(after) = after
        && whole.end.is_none_or(|end| after < end)
    {
        rest.push(TimePeriod::new(after, whole.end));
    }
    rest
}

impl BitemporalDatabase {
    /// Creates a new bitemporal database
    pub fn new(base_uri: impl Into<String>) -> Self {
        Self {
            base_uri: base_uri.into(),
            triples: Vec::new(),
        }
    }

    /// Inserts a new bitemporal triple
    pub fn insert(&mut self, triple: BitemporalTriple) {
        self.triples.push(triple);
    }

    /// Inserts a triple with current transaction time
    pub fn insert_now(&mut self, triple: Triple, valid_time: TimePeriod) {
        let transaction_time = TimePeriod::ongoing(Utc::now());
        let bitemp = BitemporalTriple::new(triple, valid_time, transaction_time);
        self.triples.push(bitemp);
    }

    /// Records now that a property has a value during a period, see
    /// [`Self::update_at`]. When the clock is behind the records that this
    /// replaces, the update is recorded just after them.
    pub fn update(
        &mut self,
        subject: &str,
        predicate: &str,
        new_object: RdfValue,
        valid_time: TimePeriod,
    ) {
        let replaced = self.replaced_by(subject, predicate, &valid_time);
        let now = self
            .latest_start(&replaced)
            .map_or_else(Utc::now, |latest| Utc::now().max(just_after(latest)));
        self.replace(replaced, subject, predicate, new_object, valid_time, now);
    }

    /// Records at a given time that a property has a value during a period.
    ///
    /// The records of the property that hold for a part of the period are
    /// closed: they are no longer known from `recorded_at` on. What they say
    /// about the time before and after the period still holds and is recorded
    /// again. Records for other times stay as they are.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`], and nothing is changed, when the period
    /// ends before it starts or a record to be closed is not older than
    /// `recorded_at`.
    pub fn update_at(
        &mut self,
        subject: &str,
        predicate: &str,
        new_object: RdfValue,
        valid_time: TimePeriod,
        recorded_at: DateTime<Utc>,
    ) -> LodResult<()> {
        if valid_time.end.is_some_and(|end| end < valid_time.start) {
            return Err(LodError::SerializationError(
                "the valid time ends before it starts".to_string(),
            ));
        }
        let replaced = self.replaced_by(subject, predicate, &valid_time);
        if let Some(latest) = self
            .latest_start(&replaced)
            .filter(|latest| *latest >= recorded_at)
        {
            return Err(LodError::SerializationError(format!(
                "an update of {recorded_at} cannot replace what was recorded at {latest}"
            )));
        }
        self.replace(
            replaced,
            subject,
            predicate,
            new_object,
            valid_time,
            recorded_at,
        );
        Ok(())
    }

    /// The open records of a property that hold for a part of a period.
    fn replaced_by(&self, subject: &str, predicate: &str, period: &TimePeriod) -> Vec<usize> {
        let concerned = |bitemp: &BitemporalTriple| {
            let record = &bitemp.temporal;
            record.triple.subject == subject
                && record.triple.predicate == predicate
                && record.transaction_time.is_none_or(|tt| tt.end.is_none())
                && record.valid_time.is_none_or(|valid| valid.overlaps(period))
        };
        (0..self.triples.len())
            .filter(|&at| concerned(&self.triples[at]))
            .collect()
    }

    /// When the latest of some records was made.
    fn latest_start(&self, records: &[usize]) -> Option<DateTime<Utc>> {
        records
            .iter()
            .filter_map(|&at| self.triples[at].temporal.transaction_time)
            .map(|recorded| recorded.start)
            .max()
    }

    fn replace(
        &mut self,
        replaced: Vec<usize>,
        subject: &str,
        predicate: &str,
        object: RdfValue,
        period: TimePeriod,
        now: DateTime<Utc>,
    ) {
        let mut remaining = Vec::new();
        for at in replaced {
            let record = &mut self.triples[at].temporal;
            // A record without a time holds, or is known, at all times.
            let recorded = record.transaction_time.unwrap_or(ALWAYS);
            record.transaction_time = Some(TimePeriod::new(recorded.start, Some(now)));
            for rest in without(record.valid_time.unwrap_or(ALWAYS), &period) {
                let triple = record.triple.clone();
                remaining.push(BitemporalTriple::new(
                    triple,
                    rest,
                    TimePeriod::ongoing(now),
                ));
            }
        }
        self.triples.extend(remaining);
        let triple = Triple {
            subject: subject.to_string(),
            predicate: predicate.to_string(),
            object,
        };
        self.insert(BitemporalTriple::new(
            triple,
            period,
            TimePeriod::ongoing(now),
        ));
    }

    /// For every record whether it only repeats a part of one that was closed
    /// when it was made, as [`Self::update_at`] writes them.
    fn carried_over(&self) -> Vec<bool> {
        type Key<'a> = (&'a str, &'a str, DateTime<Utc>);
        let mut closed: HashMap<Key, Vec<&BitemporalTriple>> = HashMap::new();
        for bitemp in &self.triples {
            let triple = &bitemp.temporal.triple;
            if let Some(end) = bitemp.temporal.transaction_time.and_then(|tt| tt.end) {
                closed
                    .entry((&triple.subject, &triple.predicate, end))
                    .or_default()
                    .push(bitemp);
            }
        }
        let repeats = |bitemp: &BitemporalTriple| {
            let record = &bitemp.temporal;
            let (Some(valid), Some(recorded)) = (record.valid_time, record.transaction_time) else {
                return false;
            };
            let key: Key = (
                &record.triple.subject,
                &record.triple.predicate,
                recorded.start,
            );
            closed.get(&key).into_iter().flatten().any(|old| {
                old.temporal.triple.object == record.triple.object
                    && covers(old.temporal.valid_time.unwrap_or(ALWAYS), valid)
            })
        };
        self.triples.iter().map(repeats).collect()
    }

    /// Queries what was known at a specific transaction time about a specific valid time
    pub fn query_at(
        &self,
        valid_time: DateTime<Utc>,
        transaction_time: DateTime<Utc>,
    ) -> Vec<Triple> {
        self.triples
            .iter()
            .filter(|bt| bt.is_valid_and_recorded_at(valid_time, transaction_time))
            .map(|bt| bt.temporal.triple.clone())
            .collect()
    }

    /// Queries the current state (latest transaction time) at a valid time
    pub fn current_at(&self, valid_time: DateTime<Utc>) -> Vec<Triple> {
        let now = Utc::now();
        self.query_at(valid_time, now)
    }

    /// Reconstructs the database as it was known at a past transaction time
    pub fn as_of(&self, transaction_time: DateTime<Utc>) -> Vec<Triple> {
        self.triples
            .iter()
            .filter(|bt| bt.temporal.was_recorded_at(transaction_time))
            .map(|bt| bt.temporal.triple.clone())
            .collect()
    }

    /// Gets the complete history of a subject
    pub fn history(&self, subject: &str) -> Vec<BitemporalVersion> {
        let mut versions = Vec::new();

        for bitemp in &self.triples {
            if bitemp.temporal.triple.subject == subject {
                versions.push(BitemporalVersion {
                    triple: bitemp.temporal.triple.clone(),
                    valid_time: bitemp.temporal.valid_time,
                    transaction_time: bitemp.temporal.transaction_time,
                });
            }
        }

        // Sort by transaction time
        versions.sort_by(|a, b| {
            let a_time = a.transaction_time.as_ref().map(|t| t.start);
            let b_time = b.transaction_time.as_ref().map(|t| t.start);
            a_time.cmp(&b_time)
        });

        versions
    }

    /// Finds corrections (changes to past valid times)
    pub fn corrections(&self) -> Vec<Correction> {
        let mut corrections = Vec::new();

        // Group by subject+predicate
        let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (bitemp, carried) in self.triples.iter().zip(self.carried_over()) {
            let triple = &bitemp.temporal.triple;
            groups
                .entry((&triple.subject, &triple.predicate))
                .or_default()
                .push((bitemp, carried));
        }

        // Find corrections within each group
        for (_key, bitemps) in groups {
            for i in 0..bitemps.len() {
                for j in (i + 1)..bitemps.len() {
                    let (earlier, _) = bitemps[i];
                    let (later, carried) = bitemps[j];
                    if carried {
                        continue;
                    }

                    if let (Some(vt_early), Some(vt_late), Some(tt_early), Some(tt_late)) = (
                        &earlier.temporal.valid_time,
                        &later.temporal.valid_time,
                        &earlier.temporal.transaction_time,
                        &later.temporal.transaction_time,
                    ) {
                        // A correction is when valid time overlaps, transaction time is
                        // later and the earlier record was known until then
                        if vt_early.overlaps(vt_late)
                            && tt_late.start > tt_early.start
                            && tt_early.end.is_none_or(|end| end >= tt_late.start)
                        {
                            corrections.push(Correction {
                                subject: earlier.temporal.triple.subject.clone(),
                                predicate: earlier.temporal.triple.predicate.clone(),
                                old_value: earlier.temporal.triple.object.clone(),
                                new_value: later.temporal.triple.object.clone(),
                                valid_time: *vt_late,
                                correction_time: tt_late.start,
                            });
                        }
                    }
                }
            }
        }

        corrections
    }

    /// Gets retroactive changes (valid time before transaction time)
    pub fn retroactive_changes(&self) -> Vec<&BitemporalTriple> {
        self.triples
            .iter()
            .zip(self.carried_over())
            .filter_map(|(bt, carried)| (!carried).then_some(bt))
            .filter(|bt| {
                if let (Some(vt), Some(tt)) =
                    (&bt.temporal.valid_time, &bt.temporal.transaction_time)
                {
                    vt.start < tt.start
                } else {
                    false
                }
            })
            .collect()
    }
}

/// A version in the bitemporal history
#[derive(Debug, Clone)]
pub struct BitemporalVersion {
    /// The triple
    pub triple: Triple,
    /// Valid time period
    pub valid_time: Option<TimePeriod>,
    /// Transaction time period
    pub transaction_time: Option<TimePeriod>,
}

/// A correction to historical data
#[derive(Debug, Clone)]
pub struct Correction {
    /// Subject that was corrected
    pub subject: String,
    /// Predicate that was corrected
    pub predicate: String,
    /// Old (incorrect) value
    pub old_value: RdfValue,
    /// New (corrected) value
    pub new_value: RdfValue,
    /// Valid time that was corrected
    pub valid_time: TimePeriod,
    /// When the correction was made
    pub correction_time: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn sample_triple(value: &str) -> Triple {
        Triple {
            subject: "ex:law1".to_string(),
            predicate: "ex:hasStatus".to_string(),
            object: RdfValue::string(value),
        }
    }

    #[test]
    fn test_bitemporal_database_insert() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let now = Utc::now();
        let valid_period = TimePeriod::new(now, None);
        let trans_period = TimePeriod::new(now, None);

        let bitemp = BitemporalTriple::new(sample_triple("active"), valid_period, trans_period);

        db.insert(bitemp);
        assert_eq!(db.triples.len(), 1);
    }

    #[test]
    fn test_insert_now() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let now = Utc::now();
        let valid_period = TimePeriod::new(now, None);

        db.insert_now(sample_triple("active"), valid_period);
        assert_eq!(db.triples.len(), 1);

        // Transaction time should be set to now (ongoing)
        assert!(db.triples[0].temporal.transaction_time.is_some());
    }

    #[test]
    fn test_update() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let now = Utc::now();
        let valid_period = TimePeriod::new(now, None);

        // Insert initial version
        db.insert_now(sample_triple("active"), valid_period);

        // Update to new value
        let new_valid = TimePeriod::new(now + chrono::Duration::days(1), None);
        db.update(
            "ex:law1",
            "ex:hasStatus",
            RdfValue::string("inactive"),
            new_valid,
        );

        // The first version, what remains of it, and the new one
        assert_eq!(db.triples.len(), 3);

        // First version should have end transaction time
        assert!(
            db.triples[0]
                .temporal
                .transaction_time
                .as_ref()
                .unwrap()
                .end
                .is_some()
        );
    }

    /// Days since the start of 2020.
    fn day(days: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_577_836_800, 0).unwrap() + TimeDelta::days(days)
    }

    fn period(start: i64, end: impl Into<Option<i64>>) -> TimePeriod {
        TimePeriod::new(day(start), end.into().map(day))
    }

    /// The values valid on a day, as known on another.
    fn values(db: &BitemporalDatabase, valid: i64, known: i64) -> Vec<String> {
        let found = db.query_at(day(valid), day(known)).into_iter();
        let mut values: Vec<_> = found.map(|t| t.object.to_string()).collect();
        values.sort();
        values
    }

    fn set(db: &mut BitemporalDatabase, value: &str, valid: TimePeriod, known: i64) {
        let value = RdfValue::string(value);
        db.update_at("ex:law1", "ex:hasStatus", value, valid, day(known))
            .unwrap();
    }

    #[test]
    fn an_update_replaces_its_period_only() {
        let mut db = BitemporalDatabase::new("https://example.org/");
        set(&mut db, "a", period(0, None), 0);
        set(&mut db, "b", period(100, 200), 1);
        let text = |value: &str| vec![RdfValue::string(value).to_string()];
        for (valid, now) in [
            (0, "a"),
            (99, "a"),
            (100, "b"),
            (199, "b"),
            (200, "a"),
            (999, "a"),
        ] {
            assert_eq!(values(&db, valid, 5), text(now), "{valid}");
            // What was known before is still known to have been known.
            assert_eq!(values(&db, valid, 0), text("a"), "{valid}");
        }
        // Another period is left alone, and its record stays open.
        set(&mut db, "c", period(-10, 0), 2);
        assert_eq!(values(&db, 50, 5), text("a"));
        assert_eq!(values(&db, -1, 5), text("c"));
        // Closing at one point in time leaves the times around it.
        set(&mut db, "d", TimePeriod::instant(day(150)), 3);
        assert_eq!(values(&db, 150, 5), text("d"));
        assert_eq!(values(&db, 149, 5), text("b"));
        assert_eq!(values(&db, 151, 5), text("b"));

        // Only the updates are corrections, each of the value it replaced.
        let corrections: Vec<_> = db
            .corrections()
            .into_iter()
            .map(|c| (c.old_value, c.new_value))
            .collect();
        let pair = |old, new| (RdfValue::string(old), RdfValue::string(new));
        assert_eq!(corrections, [pair("a", "b"), pair("b", "d")]);
        // `a` was recorded on the day it began, `c` after.
        let retroactive = db.retroactive_changes();
        assert_eq!(retroactive.len(), 1);
        assert_eq!(retroactive[0].temporal.triple.object, RdfValue::string("c"));
    }

    #[test]
    fn records_without_times_are_replaced_too() {
        let mut db = BitemporalDatabase::new("https://example.org/");
        db.insert(BitemporalTriple {
            temporal: crate::temporal_rdf::TemporalTriple::new(sample_triple("a")),
        });
        set(&mut db, "b", period(0, 10), 1);
        let text = |value: &str| vec![RdfValue::string(value).to_string()];
        assert_eq!(values(&db, -5, 1), text("a"));
        assert_eq!(values(&db, 5, 1), text("b"));
        assert_eq!(values(&db, 5, 0), text("a"));
        assert_eq!(values(&db, 10, 1), text("a"));
    }

    #[test]
    fn an_update_before_what_it_replaces_is_refused() {
        let mut db = BitemporalDatabase::new("https://example.org/");
        set(&mut db, "a", period(0, None), 5);
        let before = db.triples.clone();
        for (valid, known) in [
            (period(0, None), 5),
            (period(0, None), 4),
            (period(9, 8), 6),
        ] {
            let value = RdfValue::string("b");
            let refused = db.update_at("ex:law1", "ex:hasStatus", value, valid, day(known));
            assert!(refused.is_err());
        }
        assert_eq!(db.triples, before);
    }

    #[test]
    fn test_query_at() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let base_time = Utc::now();
        let valid1 = TimePeriod::new(base_time, Some(base_time + chrono::Duration::days(30)));
        let trans1 = TimePeriod::new(base_time, Some(base_time + chrono::Duration::days(60)));

        let bitemp = BitemporalTriple::new(sample_triple("active"), valid1, trans1);
        db.insert(bitemp);

        // Query at a time when both valid and transaction are active
        let query_time = base_time + chrono::Duration::days(15);
        let results = db.query_at(query_time, query_time);

        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_current_at() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let now = Utc::now();
        let valid_period = TimePeriod::new(now, None);

        db.insert_now(sample_triple("active"), valid_period);

        let results = db.current_at(now + chrono::Duration::hours(1));
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_as_of() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let base_time = Utc::now();
        let valid_period = TimePeriod::new(base_time, None);

        // First version with explicit transaction time
        let trans1 = TimePeriod::new(base_time, None);
        let bitemp1 = BitemporalTriple::new(sample_triple("v1"), valid_period, trans1);
        db.insert(bitemp1);

        // Second version a bit later
        let update_time = base_time + chrono::Duration::seconds(1);
        let trans2 = TimePeriod::new(update_time, None);
        let bitemp2 = BitemporalTriple::new(sample_triple("v2"), valid_period, trans2);
        db.insert(bitemp2);

        // Query as of first version time
        let as_of_first = db.as_of(base_time);
        assert_eq!(as_of_first.len(), 1);

        // Query as of second version time
        let as_of_second = db.as_of(update_time);
        assert_eq!(as_of_second.len(), 2);
    }

    #[test]
    fn test_history() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let now = Utc::now();

        // Add multiple versions
        for i in 0..3 {
            let valid = TimePeriod::new(now + chrono::Duration::hours(i as i64), None);
            db.insert_now(sample_triple(&format!("v{}", i)), valid);
        }

        let history = db.history("ex:law1");
        assert_eq!(history.len(), 3);

        // Should be sorted by transaction time
        for i in 1..history.len() {
            let prev_time = history[i - 1].transaction_time.as_ref().unwrap().start;
            let curr_time = history[i].transaction_time.as_ref().unwrap().start;
            assert!(curr_time >= prev_time);
        }
    }

    #[test]
    fn test_retroactive_changes() {
        let mut db = BitemporalDatabase::new("https://example.org/");

        let now = Utc::now();
        let past_valid = TimePeriod::new(now - chrono::Duration::days(30), None);
        let current_trans = TimePeriod::new(now, None);

        // Insert a retroactive change (valid time in the past, transaction time now)
        let bitemp = BitemporalTriple::new(sample_triple("retroactive"), past_valid, current_trans);
        db.insert(bitemp);

        let retroactive = db.retroactive_changes();
        assert_eq!(retroactive.len(), 1);
    }
}
