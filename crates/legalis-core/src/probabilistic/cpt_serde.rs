//! Serde encoding of a conditional probability table.
//!
//! Human-readable formats write a non-empty table as a sorted list of
//! `[states, probability]` pairs (a JSON object cannot have a `Vec<bool>`
//! key) and an empty table as an empty map, as 0.1.6 did. They read both
//! forms: a list of pairs, and a map, whose entries are read where the
//! format can carry a sequence key (YAML); in JSON only the empty map of
//! 0.1.6 can occur, and a non-empty object is refused with an error that
//! says so. Compact formats keep the map encoding of 0.1.6.

use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;

type Table = HashMap<Vec<bool>, f64>;

pub(super) fn serialize<S: Serializer>(table: &Table, serializer: S) -> Result<S::Ok, S::Error> {
    if serializer.is_human_readable() {
        if table.is_empty() {
            // `{}`: what 0.1.6 wrote, so 0.1.6 reads it back.
            return serializer.serialize_map(Some(0))?.end();
        }
        let mut pairs: Vec<(&Vec<bool>, &f64)> = table.iter().collect();
        pairs.sort_by(|a, b| a.0.cmp(b.0));
        pairs.serialize(serializer)
    } else {
        table.serialize(serializer)
    }
}

pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Table, D::Error> {
    if deserializer.is_human_readable() {
        deserializer.deserialize_any(TableVisitor)
    } else {
        Table::deserialize(deserializer)
    }
}

struct TableVisitor;

impl<'de> Visitor<'de> for TableVisitor {
    type Value = Table;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a list of [states, probability] pairs or a map from states to probabilities")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Table, A::Error> {
        let mut table = Table::with_capacity(seq.size_hint().unwrap_or(0).min(1 << 12));
        while let Some((states, probability)) = seq.next_element::<(Vec<bool>, f64)>()? {
            table.insert(states, probability);
        }
        Ok(table)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Table, A::Error> {
        let mut table = Table::with_capacity(map.size_hint().unwrap_or(0).min(1 << 12));
        while let Some(StatesKey(states)) = map.next_key::<StatesKey>()? {
            let probability = map.next_value::<f64>()?;
            table.insert(states, probability);
        }
        Ok(table)
    }
}

/// A map key of a table: a sequence of booleans.
struct StatesKey(Vec<bool>);

impl<'de> Deserialize<'de> for StatesKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer
            .deserialize_any(StatesKeyVisitor)
            .map(StatesKey)
    }
}

struct StatesKeyVisitor;

impl<'de> Visitor<'de> for StatesKeyVisitor {
    type Value = Vec<bool>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a sequence of booleans as the key of a probability table entry")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<bool>, A::Error> {
        let mut states = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(64));
        while let Some(state) = seq.next_element::<bool>()? {
            states.push(state);
        }
        Ok(states)
    }

    fn visit_str<E: de::Error>(self, key: &str) -> Result<Vec<bool>, E> {
        Err(E::custom(format_args!(
            "probability table key {key:?}: a map key must be a sequence of booleans, which \
             this format cannot carry; write the table as a list of [states, probability] pairs"
        )))
    }
}
