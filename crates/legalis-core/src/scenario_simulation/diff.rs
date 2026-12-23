//! Differences between two simulation results.

use super::{SimulationResult, StateChange};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn differences(before: &SimulationResult, after: &SimulationResult) -> Vec<StateChange> {
    let mut out = Vec::new();
    let (a, b) = (&before.final_state, &after.final_state);

    let keys: BTreeSet<&String> = a
        .all_attributes()
        .keys()
        .chain(b.all_attributes().keys())
        .collect();
    for key in keys {
        match (a.get_attribute(key), b.get_attribute(key)) {
            (Some(old), Some(new)) if old != new => out.push(StateChange::AttributeChanged {
                key: key.clone(),
                old_value: old.clone(),
                new_value: new.clone(),
            }),
            (Some(old), None) => out.push(StateChange::AttributeRemoved {
                key: key.clone(),
                value: old.clone(),
            }),
            (None, Some(new)) => out.push(StateChange::AttributeAdded {
                key: key.clone(),
                value: new.clone(),
            }),
            _ => {}
        }
    }

    let pairs = |s: &crate::digital_twin::EntityState| -> BTreeSet<(String, String)> {
        s.all_relationships()
            .iter()
            .flat_map(|(t, targets)| targets.iter().map(move |x| (t.clone(), x.clone())))
            .collect()
    };
    let (ra, rb) = (pairs(a), pairs(b));
    for (relationship_type, target_id) in rb.difference(&ra) {
        out.push(StateChange::RelationshipAdded {
            relationship_type: relationship_type.clone(),
            target_id: target_id.clone(),
        });
    }
    for (relationship_type, target_id) in ra.difference(&rb) {
        out.push(StateChange::RelationshipRemoved {
            relationship_type: relationship_type.clone(),
            target_id: target_id.clone(),
        });
    }

    // Effects compared as multisets, keyed by their Debug form (which
    // covers type, description and parameters; parameters are sorted so
    // the key does not depend on hash order).
    let key = |e: &crate::Effect| {
        let params: BTreeMap<&String, &String> = e.parameters.iter().collect();
        format!("{:?}|{}|{:?}", e.effect_type, e.description, params)
    };
    let mut remaining: BTreeMap<String, Vec<&crate::Effect>> = BTreeMap::new();
    for e in &before.effects {
        remaining.entry(key(e)).or_default().push(e);
    }
    let mut added = Vec::new();
    for e in &after.effects {
        match remaining.get_mut(&key(e)).and_then(Vec::pop) {
            Some(_) => {}
            None => added.push(e),
        }
    }
    for e in added {
        out.push(StateChange::EffectAdded { effect: e.clone() });
    }
    for list in remaining.into_values() {
        for e in list {
            out.push(StateChange::EffectRemoved { effect: e.clone() });
        }
    }
    out
}
