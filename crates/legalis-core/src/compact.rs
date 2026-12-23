//! Memory-optimized statute representation.
//!
//! This module provides `CompactStatute`, a memory-efficient representation
//! of statutes optimized for:
//!
//! - Large-scale statute collections
//! - Memory-constrained environments
//! - Cache-efficient batch processing
//! - Reduced heap allocations
//!
//! ## Memory Savings
//!
//! `CompactStatute` reduces memory usage through:
//!
//! - String interning for the identifier, title, effect description and
//!   jurisdiction (repeated strings are stored once per interner)
//! - Bit flags for which optional parts are present
//! - One pointer for every less common field: preconditions, discretion
//!   logic, temporal validity, effect parameters, derivation sources,
//!   applicable entity types and exceptions live together in one boxed
//!   block that is not allocated at all when they are all empty
//!
//! Nothing is dropped: [`CompactStatute::to_statute`] gives back every field
//! of the statute it was made from.
//!
//! ## Example
//!
//! ```
//! use legalis_core::compact::CompactStatute;
//! use legalis_core::interning::StringInterner;
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//!
//! let mut interner = StringInterner::new();
//!
//! // Create a regular statute
//! let statute = Statute::new("tax-law-2025", "Income Tax", Effect::new(EffectType::Grant, "Tax credit"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
//!
//! // Convert to compact representation
//! let compact = CompactStatute::from_statute(&statute, &mut interner);
//!
//! // Convert back to regular statute
//! let reconstructed = compact.to_statute(&interner);
//! assert_eq!(&reconstructed.id, &statute.id);
//! assert_eq!(reconstructed.preconditions, statute.preconditions);
//! ```

use std::collections::HashMap;

use crate::interning::{StringInterner, Symbol};
use crate::{Condition, Effect, EffectType, Statute, StatuteException, TemporalValidity};

/// Bit flags for statute properties.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StatuteFlags(u8);

impl StatuteFlags {
    const HAS_JURISDICTION: u8 = 1 << 0;
    const HAS_PRECONDITIONS: u8 = 1 << 1;
    const HAS_DISCRETION: u8 = 1 << 2;
    const HAS_TEMPORAL: u8 = 1 << 3;
    const HAS_EXCEPTIONS: u8 = 1 << 4;

    fn new() -> Self {
        Self(0)
    }

    fn set(&mut self, flag: u8, value: bool) {
        if value {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }

    fn get(&self, flag: u8) -> bool {
        (self.0 & flag) != 0
    }
}

/// Compact effect representation.
#[derive(Clone, Debug)]
struct CompactEffect {
    effect_type: EffectType,
    description: Symbol,
}

/// The less common fields of a statute, allocated only when one of them is
/// set.
#[derive(Clone, Debug, Default)]
struct ColdFields {
    preconditions: Box<[Condition]>,
    discretion_logic: Option<Box<str>>,
    temporal_validity: TemporalValidity,
    effect_parameters: Box<[(Box<str>, Box<str>)]>,
    derives_from: Box<[Symbol]>,
    applies_to: Box<[Symbol]>,
    exceptions: Box<[StatuteException]>,
}

impl ColdFields {
    /// The size of the box and the inline size of its slices (a lower
    /// bound: heap data inside conditions is not counted).
    fn heap_size(&self) -> usize {
        use std::mem::size_of;
        size_of::<Self>()
            + self.preconditions.len() * size_of::<Condition>()
            + self.discretion_logic.as_deref().map_or(0, str::len)
            + self
                .effect_parameters
                .iter()
                .map(|(k, v)| size_of::<(Box<str>, Box<str>)>() + k.len() + v.len())
                .sum::<usize>()
            + (self.derives_from.len() + self.applies_to.len()) * size_of::<Symbol>()
            + self.exceptions.len() * size_of::<StatuteException>()
    }

    fn is_empty(&self) -> bool {
        self.preconditions.is_empty()
            && self.discretion_logic.is_none()
            && self.temporal_validity == TemporalValidity::default()
            && self.effect_parameters.is_empty()
            && self.derives_from.is_empty()
            && self.applies_to.is_empty()
            && self.exceptions.is_empty()
    }
}

/// Memory-optimized statute representation.
///
/// Uses string interning and compact encoding to reduce memory footprint;
/// every field of the original statute is kept (see the module
/// documentation).
#[derive(Clone, Debug)]
pub struct CompactStatute {
    id: Symbol,
    title: Symbol,
    effect: CompactEffect,
    jurisdiction: Option<Symbol>,
    version: u32,
    flags: StatuteFlags,
    cold: Option<Box<ColdFields>>,
}

impl CompactStatute {
    /// Creates a compact statute from a regular statute.
    ///
    /// Interns the identifier, title, effect description, jurisdiction,
    /// derivation sources and applicable entity types, and keeps every
    /// other field in one boxed block (none when they are all empty).
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatute;
    /// use legalis_core::interning::StringInterner;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let mut interner = StringInterner::new();
    /// let statute = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let compact = CompactStatute::from_statute(&statute, &mut interner);
    /// ```
    pub fn from_statute(statute: &Statute, interner: &mut StringInterner) -> Self {
        let mut flags = StatuteFlags::new();
        flags.set(
            StatuteFlags::HAS_JURISDICTION,
            statute.jurisdiction.is_some(),
        );
        flags.set(
            StatuteFlags::HAS_PRECONDITIONS,
            !statute.preconditions.is_empty(),
        );
        flags.set(
            StatuteFlags::HAS_DISCRETION,
            statute.discretion_logic.is_some(),
        );
        flags.set(
            StatuteFlags::HAS_TEMPORAL,
            statute.temporal_validity != TemporalValidity::default(),
        );
        flags.set(StatuteFlags::HAS_EXCEPTIONS, !statute.exceptions.is_empty());

        let jurisdiction = statute.jurisdiction.as_ref().map(|j| interner.intern(j));

        let effect = CompactEffect {
            effect_type: statute.effect.effect_type.clone(),
            description: interner.intern(&statute.effect.description),
        };

        // Parameters are sorted so that equal statutes give equal compact
        // forms whatever the iteration order of the map.
        let mut parameters: Vec<(Box<str>, Box<str>)> = statute
            .effect
            .parameters
            .iter()
            .map(|(k, v)| (Box::from(k.as_str()), Box::from(v.as_str())))
            .collect();
        parameters.sort();

        let cold = ColdFields {
            preconditions: statute.preconditions.clone().into_boxed_slice(),
            discretion_logic: statute.discretion_logic.as_deref().map(Box::from),
            temporal_validity: statute.temporal_validity.clone(),
            effect_parameters: parameters.into_boxed_slice(),
            derives_from: statute
                .derives_from
                .iter()
                .map(|s| interner.intern(s))
                .collect(),
            applies_to: statute
                .applies_to
                .iter()
                .map(|s| interner.intern(s))
                .collect(),
            exceptions: statute.exceptions.clone().into_boxed_slice(),
        };

        Self {
            id: interner.intern(&statute.id),
            title: interner.intern(&statute.title),
            effect,
            jurisdiction,
            version: statute.version,
            flags,
            cold: if cold.is_empty() {
                None
            } else {
                Some(Box::new(cold))
            },
        }
    }

    /// Converts the compact statute back to a regular statute, with every
    /// field of the statute it was made from.
    ///
    /// The symbols hold their own text, so `interner` is not consulted; the
    /// parameter is kept for compatibility.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatute;
    /// use legalis_core::interning::StringInterner;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let mut interner = StringInterner::new();
    /// let statute = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"))
    ///     .with_discretion("Officer decides");
    /// let compact = CompactStatute::from_statute(&statute, &mut interner);
    ///
    /// let reconstructed = compact.to_statute(&interner);
    /// assert_eq!(&reconstructed.id, "id-1");
    /// assert_eq!(reconstructed.discretion_logic.as_deref(), Some("Officer decides"));
    /// ```
    pub fn to_statute(&self, _interner: &StringInterner) -> Statute {
        let mut effect = Effect::new(
            self.effect.effect_type.clone(),
            self.effect.description.as_str(),
        );
        if let Some(cold) = &self.cold {
            effect.parameters = cold
                .effect_parameters
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<HashMap<_, _>>();
        }

        let mut statute = Statute::new(self.id.as_str(), self.title.as_str(), effect);
        statute.jurisdiction = self.jurisdiction.as_ref().map(|j| j.as_str().to_string());
        statute.version = self.version;

        if let Some(cold) = &self.cold {
            statute.preconditions = cold.preconditions.to_vec();
            statute.discretion_logic = cold.discretion_logic.as_deref().map(str::to_string);
            statute.temporal_validity = cold.temporal_validity.clone();
            statute.derives_from = cold
                .derives_from
                .iter()
                .map(|s| s.as_str().to_string())
                .collect();
            statute.applies_to = cold
                .applies_to
                .iter()
                .map(|s| s.as_str().to_string())
                .collect();
            statute.exceptions = cold.exceptions.to_vec();
        }

        statute
    }

    /// Returns the statute ID.
    pub fn id(&self) -> &str {
        self.id.as_str()
    }

    /// Returns the statute title.
    pub fn title(&self) -> &str {
        self.title.as_str()
    }

    /// Returns the jurisdiction, if any.
    pub fn jurisdiction(&self) -> Option<&str> {
        self.jurisdiction.as_ref().map(|s| s.as_str())
    }

    /// Returns the version number.
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Returns the preconditions (empty when there are none).
    pub fn preconditions(&self) -> &[Condition] {
        self.cold.as_ref().map_or(&[], |c| &c.preconditions)
    }

    /// Returns the exceptions (empty when there are none).
    pub fn exceptions(&self) -> &[StatuteException] {
        self.cold.as_ref().map_or(&[], |c| &c.exceptions)
    }

    /// Returns the discretion logic, if any.
    pub fn discretion_logic(&self) -> Option<&str> {
        self.cold
            .as_ref()
            .and_then(|c| c.discretion_logic.as_deref())
    }

    /// Checks if the statute has preconditions.
    pub fn has_preconditions(&self) -> bool {
        self.flags.get(StatuteFlags::HAS_PRECONDITIONS)
    }

    /// Checks if the statute has a jurisdiction.
    pub fn has_jurisdiction(&self) -> bool {
        self.flags.get(StatuteFlags::HAS_JURISDICTION)
    }

    /// Checks if the statute has discretion logic.
    pub fn has_discretion(&self) -> bool {
        self.flags.get(StatuteFlags::HAS_DISCRETION)
    }

    /// Checks if the statute has any temporal validity data.
    pub fn has_temporal_validity(&self) -> bool {
        self.flags.get(StatuteFlags::HAS_TEMPORAL)
    }

    /// Checks if the statute has exceptions.
    pub fn has_exceptions(&self) -> bool {
        self.flags.get(StatuteFlags::HAS_EXCEPTIONS)
    }

    /// Returns the size of the inline part in bytes.
    ///
    /// This is `size_of::<CompactStatute>()`: it does not count the interned
    /// strings (shared through the interner) or the boxed block of less
    /// common fields.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatute;
    /// use legalis_core::interning::StringInterner;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let mut interner = StringInterner::new();
    /// let statute = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let compact = CompactStatute::from_statute(&statute, &mut interner);
    ///
    /// let size = compact.memory_size();
    /// assert!(size > 0);
    /// ```
    pub fn memory_size(&self) -> usize {
        std::mem::size_of::<Self>()
    }
}

/// Collection of compact statutes with shared string interner.
///
/// Provides efficient storage for large statute collections.
pub struct CompactStatuteCollection {
    statutes: Vec<CompactStatute>,
    interner: StringInterner,
}

impl CompactStatuteCollection {
    /// Creates a new empty collection.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatuteCollection;
    ///
    /// let collection = CompactStatuteCollection::new();
    /// assert_eq!(collection.len(), 0);
    /// ```
    pub fn new() -> Self {
        Self {
            statutes: Vec::new(),
            interner: StringInterner::new(),
        }
    }

    /// Creates a new collection with pre-allocated capacity.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatuteCollection;
    ///
    /// let collection = CompactStatuteCollection::with_capacity(1000);
    /// assert!(collection.capacity() >= 1000);
    /// ```
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            statutes: Vec::with_capacity(capacity),
            interner: StringInterner::with_capacity(capacity * 3),
        }
    }

    /// Adds a statute to the collection.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatuteCollection;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let mut collection = CompactStatuteCollection::new();
    /// let statute = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// collection.add(statute);
    /// assert_eq!(collection.len(), 1);
    /// ```
    pub fn add(&mut self, statute: Statute) {
        let compact = CompactStatute::from_statute(&statute, &mut self.interner);
        self.statutes.push(compact);
    }

    /// Returns the number of statutes in the collection.
    pub fn len(&self) -> usize {
        self.statutes.len()
    }

    /// Returns `true` if the collection is empty.
    pub fn is_empty(&self) -> bool {
        self.statutes.is_empty()
    }

    /// Returns the allocated capacity.
    pub fn capacity(&self) -> usize {
        self.statutes.capacity()
    }

    /// Gets a reference to a statute by index.
    pub fn get(&self, index: usize) -> Option<&CompactStatute> {
        self.statutes.get(index)
    }

    /// Returns an iterator over compact statutes.
    pub fn iter(&self) -> impl Iterator<Item = &CompactStatute> {
        self.statutes.iter()
    }

    /// Converts all statutes back to regular statutes.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatuteCollection;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let mut collection = CompactStatuteCollection::new();
    /// collection.add(Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit")));
    /// collection.add(Statute::new("id-2", "Title 2", Effect::new(EffectType::Revoke, "Penalty")));
    ///
    /// let statutes = collection.to_statutes();
    /// assert_eq!(statutes.len(), 2);
    /// ```
    pub fn to_statutes(&self) -> Vec<Statute> {
        self.statutes
            .iter()
            .map(|compact| compact.to_statute(&self.interner))
            .collect()
    }

    /// Returns an estimate of the memory used, in bytes: a lower bound.
    ///
    /// Counts the vector of statutes (by capacity), the interner, and for
    /// each statute its boxed block of less common fields with the inline
    /// size of every element of its slices and its parameter strings. Heap
    /// data owned by conditions and exceptions themselves (nested
    /// conditions, their strings) is not counted.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::compact::CompactStatuteCollection;
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let mut collection = CompactStatuteCollection::new();
    /// collection.add(Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit")));
    ///
    /// let usage = collection.memory_usage();
    /// assert!(usage > 0);
    /// ```
    pub fn memory_usage(&self) -> usize {
        let vec_overhead = std::mem::size_of::<Vec<CompactStatute>>()
            + self.statutes.capacity() * std::mem::size_of::<CompactStatute>();

        let interner_usage = self.interner.memory_usage();

        let cold_usage: usize = self
            .statutes
            .iter()
            .filter_map(|c| c.cold.as_deref())
            .map(ColdFields::heap_size)
            .sum();

        vec_overhead + interner_usage + cold_usage
    }

    /// Returns statistics about string interning.
    pub fn interner_stats(&self) -> InternerStats {
        InternerStats {
            unique_strings: self.interner.len(),
            total_memory: self.interner.memory_usage(),
        }
    }
}

impl Default for CompactStatuteCollection {
    fn default() -> Self {
        Self::new()
    }
}

/// Statistics about string interning in a collection.
#[derive(Clone, Debug)]
pub struct InternerStats {
    /// Number of unique interned strings
    pub unique_strings: usize,
    /// Total memory used by interner
    pub total_memory: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compact_statute_from_statute() {
        let mut interner = StringInterner::new();
        let statute = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"));
        let compact = CompactStatute::from_statute(&statute, &mut interner);

        assert_eq!(compact.id(), "id-1");
        assert_eq!(compact.title(), "Title");
    }

    #[test]
    fn test_compact_statute_to_statute() {
        let mut interner = StringInterner::new();
        let statute = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"));
        let compact = CompactStatute::from_statute(&statute, &mut interner);

        let reconstructed = compact.to_statute(&interner);
        assert_eq!(&reconstructed.id, "id-1");
        assert_eq!(&reconstructed.title, "Title");
    }

    #[test]
    fn test_compact_collection() {
        let mut collection = CompactStatuteCollection::new();
        collection.add(Statute::new(
            "id-1",
            "Title",
            Effect::new(EffectType::Grant, "Benefit"),
        ));
        collection.add(Statute::new(
            "id-2",
            "Title 2",
            Effect::new(EffectType::Revoke, "Penalty"),
        ));

        assert_eq!(collection.len(), 2);
    }

    #[test]
    fn test_compact_collection_to_statutes() {
        let mut collection = CompactStatuteCollection::new();
        collection.add(Statute::new(
            "id-1",
            "Title",
            Effect::new(EffectType::Grant, "Benefit"),
        ));

        let statutes = collection.to_statutes();
        assert_eq!(statutes.len(), 1);
        assert_eq!(&statutes[0].id, "id-1");
    }

    #[test]
    fn test_memory_usage() {
        let mut collection = CompactStatuteCollection::new();
        collection.add(Statute::new(
            "id-1",
            "Title",
            Effect::new(EffectType::Grant, "Benefit"),
        ));

        let usage = collection.memory_usage();
        assert!(usage > 0);
    }

    fn full_statute() -> Statute {
        use crate::{ComparisonOp, Condition};
        let mut s = Statute::new(
            "full",
            "Full",
            Effect::new(EffectType::Obligation, "Pay").with_parameter("amount", "100"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
        .with_discretion("Officer decides")
        .with_jurisdiction("JP")
        .with_version(4);
        s.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2025, 4, 1);
        s.derives_from = vec!["parent".into()];
        s.applies_to = vec!["person".into()];
        s.exceptions = vec![StatuteException {
            id: "x".into(),
            description: "minor".into(),
            condition: Condition::age(ComparisonOp::LessThan, 16),
        }];
        s
    }

    // 0.1.6 dropped everything below the version: this fails there.
    #[test]
    fn every_field_survives_the_round_trip() {
        let statute = full_statute();
        let mut interner = StringInterner::new();
        let compact = CompactStatute::from_statute(&statute, &mut interner);
        assert!(compact.has_discretion());
        assert!(compact.has_temporal_validity());
        assert!(compact.has_exceptions());
        assert_eq!(compact.preconditions(), statute.preconditions.as_slice());
        let back = compact.to_statute(&interner);
        crate::formats::roundtrip_tests::assert_same(&statute, &back);
    }

    #[test]
    fn memory_usage_counts_the_cold_block() {
        let mut plain = CompactStatuteCollection::with_capacity(1);
        plain.add(Statute::new(
            "full",
            "Full",
            Effect::new(EffectType::Obligation, "Pay"),
        ));
        let mut full = CompactStatuteCollection::with_capacity(1);
        full.add(full_statute());
        assert!(full.memory_usage() > plain.memory_usage() + std::mem::size_of::<ColdFields>());
    }

    #[test]
    fn plain_statute_allocates_no_cold_block() {
        let mut interner = StringInterner::new();
        let s = Statute::new("id-1", "Title", Effect::new(EffectType::Grant, "Benefit"));
        let compact = CompactStatute::from_statute(&s, &mut interner);
        assert!(compact.cold.is_none());
        assert!(!compact.has_discretion());
        crate::formats::roundtrip_tests::assert_same(&s, &compact.to_statute(&interner));
    }

    #[test]
    fn collection_round_trip_keeps_preconditions() {
        let mut collection = CompactStatuteCollection::new();
        collection.add(full_statute());
        let back = collection.to_statutes();
        crate::formats::roundtrip_tests::assert_same(&full_statute(), &back[0]);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]
        #[test]
        fn compact_round_trip_is_exact(s in crate::formats::roundtrip_tests::statute()) {
            let mut interner = StringInterner::new();
            let compact = CompactStatute::from_statute(&s, &mut interner);
            crate::formats::roundtrip_tests::assert_same(&s, &compact.to_statute(&interner));
        }
    }
}
