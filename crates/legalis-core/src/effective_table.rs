//! Effective-dated parameter tables: values that change on known dates.
//!
//! Minimum wages, thresholds, tax brackets, fee schedules and adequacy lists
//! are set by law for a time and replaced by later amendments. An
//! [`EffectiveTable`] holds such values with the dates between which each
//! is in force and the source that sets it ([`Provenance`]), and answers
//! "which value applied on date D" exactly:
//!
//! * Each entry is valid on the half-open range `[valid_from, valid_until)`:
//!   `valid_from` is the first day in force and `valid_until` the first day
//!   no longer in force (the day the next entry takes effect). An entry
//!   with no `valid_until` is open-ended: the source sets no end.
//! * Entries never overlap; [`EffectiveTable::insert`] and deserialization
//!   reject a table that would.
//! * A lookup never falls back to the nearest value. A date before the
//!   first entry, in a gap between entries, after the last closed entry, or
//!   in an open-ended entry beyond the date through which the table has
//!   been checked against its sources ([`EffectiveTable::known_through`])
//!   is a typed [`TableError`].
//!
//! The serialized form carries `format_version` (currently 1).
//!
//! ```
//! use chrono::NaiveDate;
//! use legalis_core::effective_table::{EffectiveEntry, EffectiveTable, Provenance, TableError};
//!
//! let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).ok_or("date");
//! // German statutory minimum wage in euro cents per hour.
//! let mut wages = EffectiveTable::new("DE Mindestlohn");
//! wages.insert(EffectiveEntry::new(d(2024, 1, 1)?, Some(d(2025, 1, 1)?), 1241,
//!     Provenance::new("Vierte Mindestlohnanpassungsverordnung, § 1 Nr. 1")))?;
//! wages.insert(EffectiveEntry::new(d(2025, 1, 1)?, None, 1282,
//!     Provenance::new("Vierte Mindestlohnanpassungsverordnung, § 1 Nr. 2")))?;
//! wages.set_known_through(Some(d(2025, 3, 31)?));
//!
//! assert_eq!(*wages.value_at(d(2024, 12, 31)?)?, 1241);
//! assert_eq!(*wages.value_at(d(2025, 1, 1)?)?, 1282);
//! assert!(matches!(wages.value_at(d(2023, 12, 31)?), Err(TableError::BeforeFirstEntry { .. })));
//! assert!(matches!(wages.value_at(d(2026, 1, 1)?), Err(TableError::BeyondKnownThrough { .. })));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use chrono::NaiveDate;

/// The format version written by [`EffectiveTable`]'s serializer.
pub const FORMAT_VERSION: u32 = 1;

/// Where a value comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Provenance {
    /// The citation of the source (statute, ordinance, notice, official
    /// list), e.g. `"Mindestlohnanpassungsverordnung 2024, § 1"`.
    pub citation: String,
    /// Where the source can be read.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub url: Option<String>,
    /// Free-text remarks (scope, rounding, transitional rules).
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub note: Option<String>,
}

impl Provenance {
    /// A provenance with a citation only.
    #[must_use]
    pub fn new(citation: impl Into<String>) -> Self {
        Self {
            citation: citation.into(),
            url: None,
            note: None,
        }
    }

    /// The same provenance with a URL.
    #[must_use]
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.url = Some(url.into());
        self
    }

    /// The same provenance with a note.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

/// One value with its validity range and source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EffectiveEntry<V> {
    /// First day on which the value is in force.
    pub valid_from: NaiveDate,
    /// First day on which the value is no longer in force; `None` if the
    /// source sets no end.
    pub valid_until: Option<NaiveDate>,
    /// The value.
    pub value: V,
    /// The source of the value.
    pub provenance: Provenance,
}

impl<V> EffectiveEntry<V> {
    /// An entry valid on `[valid_from, valid_until)`.
    #[must_use]
    pub fn new(
        valid_from: NaiveDate,
        valid_until: Option<NaiveDate>,
        value: V,
        provenance: Provenance,
    ) -> Self {
        Self {
            valid_from,
            valid_until,
            value,
            provenance,
        }
    }

    /// Whether `date` lies in `[valid_from, valid_until)`.
    #[must_use]
    pub fn covers(&self, date: NaiveDate) -> bool {
        date >= self.valid_from && self.valid_until.is_none_or(|until| date < until)
    }
}

/// Why a table could not be built or answer a lookup.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TableError {
    /// The table has no entries.
    #[error("table {table} has no entries")]
    Empty {
        /// Table name.
        table: String,
    },
    /// The date is before the first entry.
    #[error("{date} is before the first entry of {table}, which starts on {first}")]
    BeforeFirstEntry {
        /// Table name.
        table: String,
        /// The date asked about.
        date: NaiveDate,
        /// First day of the first entry.
        first: NaiveDate,
    },
    /// The date falls between two entries.
    #[error("{date} falls in a gap of {table} between {gap_from} and {gap_until}")]
    Gap {
        /// Table name.
        table: String,
        /// The date asked about.
        date: NaiveDate,
        /// First day of the gap.
        gap_from: NaiveDate,
        /// First day after the gap.
        gap_until: NaiveDate,
    },
    /// The date is on or after the end of the last (closed) entry.
    #[error("{date} is after the last entry of {table}, which ends before {last_until}")]
    AfterLastEntry {
        /// Table name.
        table: String,
        /// The date asked about.
        date: NaiveDate,
        /// The first day the last entry is no longer in force.
        last_until: NaiveDate,
    },
    /// The date is in an open-ended entry but later than the date through
    /// which the table has been checked against its sources.
    #[error("{date} is beyond the date through which {table} is known ({known_through:?})")]
    BeyondKnownThrough {
        /// Table name.
        table: String,
        /// The date asked about.
        date: NaiveDate,
        /// [`EffectiveTable::known_through`].
        known_through: Option<NaiveDate>,
    },
    /// An entry ends before or on the day it starts.
    #[error("entry of {table} from {from} until {until} is empty")]
    InvalidRange {
        /// Table name.
        table: String,
        /// `valid_from`.
        from: NaiveDate,
        /// `valid_until`.
        until: NaiveDate,
    },
    /// Two entries overlap.
    #[error("entries of {table} starting {first} and {second} overlap")]
    Overlap {
        /// Table name.
        table: String,
        /// `valid_from` of the earlier entry.
        first: NaiveDate,
        /// `valid_from` of the later entry.
        second: NaiveDate,
    },
    /// The serialized form has a format version this build cannot read.
    #[error("unsupported effective table format version {0}")]
    UnsupportedFormatVersion(u32),
}

/// A table of values valid between dates (see the [module
/// documentation](self)).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectiveTable<V> {
    name: String,
    entries: Vec<EffectiveEntry<V>>,
    known_through: Option<NaiveDate>,
}

impl<V> EffectiveTable<V> {
    /// An empty table named `name`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            entries: Vec::new(),
            known_through: None,
        }
    }

    /// A table built from `entries` (in any order).
    ///
    /// # Errors
    ///
    /// As for [`EffectiveTable::insert`].
    pub fn from_entries(
        name: impl Into<String>,
        entries: impl IntoIterator<Item = EffectiveEntry<V>>,
        known_through: Option<NaiveDate>,
    ) -> Result<Self, TableError> {
        let mut table = Self::new(name);
        for entry in entries {
            table.insert(entry)?;
        }
        table.known_through = known_through;
        Ok(table)
    }

    /// The name of the table.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The entries, ordered by `valid_from`.
    #[must_use]
    pub fn entries(&self) -> &[EffectiveEntry<V>] {
        &self.entries
    }

    /// The last date for which the table has been checked against its
    /// sources. Open-ended entries answer lookups up to this date only.
    #[must_use]
    pub fn known_through(&self) -> Option<NaiveDate> {
        self.known_through
    }

    /// Sets [`EffectiveTable::known_through`].
    pub fn set_known_through(&mut self, date: Option<NaiveDate>) {
        self.known_through = date;
    }

    /// Adds an entry.
    ///
    /// # Errors
    ///
    /// [`TableError::InvalidRange`] if `valid_until <= valid_from`,
    /// [`TableError::Overlap`] if the entry overlaps an existing one (an
    /// open-ended entry overlaps every later entry).
    pub fn insert(&mut self, entry: EffectiveEntry<V>) -> Result<(), TableError> {
        if let Some(until) = entry.valid_until
            && until <= entry.valid_from
        {
            return Err(TableError::InvalidRange {
                table: self.name.clone(),
                from: entry.valid_from,
                until,
            });
        }
        let position = self
            .entries
            .partition_point(|existing| existing.valid_from < entry.valid_from);
        if let Some(previous) = position.checked_sub(1).and_then(|i| self.entries.get(i))
            && previous
                .valid_until
                .is_none_or(|until| until > entry.valid_from)
        {
            return Err(TableError::Overlap {
                table: self.name.clone(),
                first: previous.valid_from,
                second: entry.valid_from,
            });
        }
        if let Some(next) = self.entries.get(position)
            && entry
                .valid_until
                .is_none_or(|until| until > next.valid_from)
        {
            return Err(TableError::Overlap {
                table: self.name.clone(),
                first: entry.valid_from,
                second: next.valid_from,
            });
        }
        self.entries.insert(position, entry);
        Ok(())
    }

    /// The entry in force on `date`.
    ///
    /// # Errors
    ///
    /// [`TableError::Empty`], [`TableError::BeforeFirstEntry`],
    /// [`TableError::Gap`], [`TableError::AfterLastEntry`] or
    /// [`TableError::BeyondKnownThrough`]; never the nearest entry.
    pub fn get(&self, date: NaiveDate) -> Result<&EffectiveEntry<V>, TableError> {
        let first = self.entries.first().ok_or_else(|| TableError::Empty {
            table: self.name.clone(),
        })?;
        if date < first.valid_from {
            return Err(TableError::BeforeFirstEntry {
                table: self.name.clone(),
                date,
                first: first.valid_from,
            });
        }
        // The last entry starting on or before `date`.
        let index = self
            .entries
            .partition_point(|entry| entry.valid_from <= date)
            .saturating_sub(1);
        let entry = self.entries.get(index).ok_or_else(|| TableError::Empty {
            table: self.name.clone(),
        })?;
        match entry.valid_until {
            Some(until) if date < until => Ok(entry),
            Some(until) => match self.entries.get(index + 1) {
                Some(next) => Err(TableError::Gap {
                    table: self.name.clone(),
                    date,
                    gap_from: until,
                    gap_until: next.valid_from,
                }),
                None => Err(TableError::AfterLastEntry {
                    table: self.name.clone(),
                    date,
                    last_until: until,
                }),
            },
            None => match self.known_through {
                Some(known) if date <= known => Ok(entry),
                known_through => Err(TableError::BeyondKnownThrough {
                    table: self.name.clone(),
                    date,
                    known_through,
                }),
            },
        }
    }

    /// The value in force on `date`.
    ///
    /// # Errors
    ///
    /// As for [`EffectiveTable::get`].
    pub fn value_at(&self, date: NaiveDate) -> Result<&V, TableError> {
        self.get(date).map(|entry| &entry.value)
    }

    /// Checks the invariants (ordered, non-empty ranges, no overlap).
    /// Tables built through this API always satisfy them; this is for
    /// tables whose entries were assembled elsewhere.
    ///
    /// # Errors
    ///
    /// The first violation found.
    pub fn validate(&self) -> Result<(), TableError> {
        for entry in &self.entries {
            if let Some(until) = entry.valid_until
                && until <= entry.valid_from
            {
                return Err(TableError::InvalidRange {
                    table: self.name.clone(),
                    from: entry.valid_from,
                    until,
                });
            }
        }
        for pair in self.entries.windows(2) {
            if let [a, b] = pair
                && (b.valid_from <= a.valid_from
                    || a.valid_until.is_none_or(|until| until > b.valid_from))
            {
                return Err(TableError::Overlap {
                    table: self.name.clone(),
                    first: a.valid_from,
                    second: b.valid_from,
                });
            }
        }
        Ok(())
    }
}

#[cfg(feature = "serde")]
mod serde_impl {
    use super::{EffectiveEntry, EffectiveTable, FORMAT_VERSION, TableError};
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize)]
    struct ReprRef<'a, V> {
        format_version: u32,
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        known_through: Option<NaiveDate>,
        entries: &'a [EffectiveEntry<V>],
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Repr<V> {
        format_version: u32,
        name: String,
        #[serde(default)]
        known_through: Option<NaiveDate>,
        entries: Vec<EffectiveEntry<V>>,
    }

    impl<V: Serialize> Serialize for EffectiveTable<V> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            ReprRef {
                format_version: FORMAT_VERSION,
                name: &self.name,
                known_through: self.known_through,
                entries: &self.entries,
            }
            .serialize(serializer)
        }
    }

    impl<'de, V: Deserialize<'de>> Deserialize<'de> for EffectiveTable<V> {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            let repr = Repr::<V>::deserialize(deserializer)?;
            if repr.format_version != FORMAT_VERSION {
                return Err(serde::de::Error::custom(
                    TableError::UnsupportedFormatVersion(repr.format_version),
                ));
            }
            EffectiveTable::from_entries(repr.name, repr.entries, repr.known_through)
                .map_err(serde::de::Error::custom)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn d(y: i32, m: u32, day: u32) -> Result<NaiveDate, Box<dyn std::error::Error>> {
        NaiveDate::from_ymd_opt(y, m, day).ok_or_else(|| "date".into())
    }

    // German statutory minimum wage (Mindestlohngesetz § 1(2) as adjusted):
    // 12.00 EUR from 1 October 2022 (MiLoG § 1(2) as amended), 12.41 from
    // 1 January 2024 and 12.82 from 1 January 2025 (Vierte
    // Mindestlohnanpassungsverordnung), in cents.
    fn wages() -> Result<EffectiveTable<u32>, Box<dyn std::error::Error>> {
        Ok(EffectiveTable::from_entries(
            "DE Mindestlohn",
            [
                EffectiveEntry::new(
                    d(2024, 1, 1)?,
                    Some(d(2025, 1, 1)?),
                    1241,
                    Provenance::new("4. MiLoV § 1 Nr. 1"),
                ),
                EffectiveEntry::new(
                    d(2022, 10, 1)?,
                    Some(d(2024, 1, 1)?),
                    1200,
                    Provenance::new("MiLoG § 1(2)"),
                ),
                EffectiveEntry::new(
                    d(2025, 1, 1)?,
                    None,
                    1282,
                    Provenance::new("4. MiLoV § 1 Nr. 2"),
                ),
            ],
            Some(d(2025, 12, 31)?),
        )?)
    }

    #[test]
    fn lookups_hit_the_entry_in_force() -> TestResult {
        let table = wages()?;
        assert_eq!(*table.value_at(d(2022, 10, 1)?)?, 1200);
        assert_eq!(*table.value_at(d(2023, 12, 31)?)?, 1200);
        assert_eq!(*table.value_at(d(2024, 1, 1)?)?, 1241);
        assert_eq!(*table.value_at(d(2025, 6, 1)?)?, 1282);
        assert_eq!(
            table.get(d(2024, 6, 1)?)?.provenance.citation,
            "4. MiLoV § 1 Nr. 1"
        );
        assert_eq!(table.entries().first().map(|e| e.value), Some(1200));
        Ok(())
    }

    #[test]
    fn out_of_range_dates_are_errors_not_nearest_values() -> TestResult {
        let table = wages()?;
        assert!(matches!(
            table.value_at(d(2022, 9, 30)?),
            Err(TableError::BeforeFirstEntry { .. })
        ));
        assert!(matches!(
            table.value_at(d(2026, 1, 1)?),
            Err(TableError::BeyondKnownThrough {
                known_through: Some(_),
                ..
            })
        ));
        let mut unknown = table.clone();
        unknown.set_known_through(None);
        assert!(matches!(
            unknown.value_at(d(2025, 1, 1)?),
            Err(TableError::BeyondKnownThrough { .. })
        ));
        let closed = EffectiveTable::from_entries(
            "closed",
            [
                EffectiveEntry::new(
                    d(2020, 1, 1)?,
                    Some(d(2021, 1, 1)?),
                    1,
                    Provenance::new("a"),
                ),
                EffectiveEntry::new(
                    d(2022, 1, 1)?,
                    Some(d(2023, 1, 1)?),
                    2,
                    Provenance::new("b"),
                ),
            ],
            None,
        )?;
        assert!(matches!(
            closed.value_at(d(2021, 6, 1)?),
            Err(TableError::Gap { gap_from, gap_until, .. }) if gap_from == d(2021, 1, 1)? && gap_until == d(2022, 1, 1)?
        ));
        assert!(matches!(
            closed.value_at(d(2023, 1, 1)?),
            Err(TableError::AfterLastEntry { .. })
        ));
        assert!(matches!(
            EffectiveTable::<u8>::new("e").value_at(d(2020, 1, 1)?),
            Err(TableError::Empty { .. })
        ));
        Ok(())
    }

    #[test]
    fn overlaps_and_empty_ranges_are_rejected() -> TestResult {
        let mut table = wages()?;
        let overlap = EffectiveEntry::new(
            d(2023, 6, 1)?,
            Some(d(2023, 7, 1)?),
            0,
            Provenance::new("x"),
        );
        assert!(matches!(
            table.insert(overlap),
            Err(TableError::Overlap { .. })
        ));
        let after_open = EffectiveEntry::new(d(2027, 1, 1)?, None, 0, Provenance::new("x"));
        assert!(matches!(
            table.insert(after_open),
            Err(TableError::Overlap { .. })
        ));
        let before = EffectiveEntry::new(
            d(2022, 1, 1)?,
            Some(d(2022, 10, 2)?),
            0,
            Provenance::new("x"),
        );
        assert!(matches!(
            table.insert(before),
            Err(TableError::Overlap { .. })
        ));
        let empty = EffectiveEntry::new(
            d(2020, 1, 1)?,
            Some(d(2020, 1, 1)?),
            0,
            Provenance::new("x"),
        );
        assert!(matches!(
            table.insert(empty),
            Err(TableError::InvalidRange { .. })
        ));
        let adjacent = EffectiveEntry::new(
            d(2022, 1, 1)?,
            Some(d(2022, 10, 1)?),
            1100,
            Provenance::new("x"),
        );
        table.insert(adjacent)?;
        assert_eq!(*table.value_at(d(2022, 9, 30)?)?, 1100);
        table.validate()?;
        Ok(())
    }

    #[cfg(feature = "serde")]
    #[test]
    fn serde_round_trip_and_validation() -> TestResult {
        let table = wages()?;
        let json = serde_json::to_string(&table)?;
        assert!(json.contains("\"format_version\":1"));
        let back: EffectiveTable<u32> = serde_json::from_str(&json)?;
        assert_eq!(back, table);
        let overlapping =
            json.replace("2024-01-01\",\"value\":1200", "2024-02-01\",\"value\":1200");
        assert_ne!(overlapping, json);
        assert!(serde_json::from_str::<EffectiveTable<u32>>(&overlapping).is_err());
        let future = json.replace("\"format_version\":1", "\"format_version\":2");
        assert!(serde_json::from_str::<EffectiveTable<u32>>(&future).is_err());
        Ok(())
    }
}
