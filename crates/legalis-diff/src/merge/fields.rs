//! The three-way merge of a statute, field by field.

use super::lists::{ListRules, merge_list};
use super::{ConflictResolution, ConflictType, MergeConflict, MergeStrategy};
use crate::DiffResult;
use crate::alignment::Pairing;
use crate::fields::{kind, shape};
use legalis_core::{Condition, Statute, StatuteException, TemporalValidity};
use std::fmt::Debug;

/// The versions of one field. Without a base every difference is a conflict,
/// because it is unknown which side made it.
pub(super) struct Versions<'a, T: ?Sized> {
    pub(super) base: Option<&'a T>,
    pub(super) ours: &'a T,
    pub(super) theirs: &'a T,
}

/// Decides a conflict; the flag tells whether both values can be combined.
pub(super) type Choose<'a> = dyn FnMut(&ConflictType, bool) -> DiffResult<ConflictResolution> + 'a;

/// Decides every conflict by a strategy.
pub(super) fn by_strategy(
    strategy: MergeStrategy,
) -> impl FnMut(&ConflictType, bool) -> DiffResult<ConflictResolution> {
    move |_, can_combine| {
        Ok(match strategy {
            MergeStrategy::Union if can_combine => ConflictResolution::Combined,
            MergeStrategy::Ours | MergeStrategy::Union => ConflictResolution::UsedOurs,
            MergeStrategy::Theirs => ConflictResolution::UsedTheirs,
            MergeStrategy::Strict => ConflictResolution::Unresolved,
        })
    }
}

/// Collects the conflicts and their resolutions.
pub(super) struct Merger<'a> {
    pub(super) conflicts: Vec<MergeConflict>,
    choose: &'a mut Choose<'a>,
}

impl<'a> Merger<'a> {
    pub(super) fn new(choose: &'a mut Choose<'a>) -> Self {
        Self {
            conflicts: Vec::new(),
            choose,
        }
    }

    pub(super) fn conflict(
        &mut self,
        conflict_type: ConflictType,
        description: String,
        can_combine: bool,
    ) -> DiffResult<ConflictResolution> {
        let resolution = (self.choose)(&conflict_type, can_combine)?;
        self.conflicts.push(MergeConflict {
            conflict_type,
            description,
            resolution: Some(resolution.clone()),
        });
        Ok(resolution)
    }

    /// Merges a field as a whole. `combine` gives the combination of both
    /// values, if there is one.
    fn whole<T: Clone + PartialEq>(
        &mut self,
        versions: Versions<'_, T>,
        conflict_type: ConflictType,
        describe: impl FnOnce(&T, &T) -> String,
        combine: impl FnOnce(&T, &T) -> Option<T>,
    ) -> DiffResult<T> {
        let Versions { base, ours, theirs } = versions;
        if ours == theirs || base == Some(theirs) {
            return Ok(ours.clone());
        }
        if base == Some(ours) {
            return Ok(theirs.clone());
        }
        let combined = combine(ours, theirs);
        let resolution =
            self.conflict(conflict_type, describe(ours, theirs), combined.is_some())?;
        Ok(match (resolution, combined) {
            (ConflictResolution::UsedTheirs, _) => theirs.clone(),
            (ConflictResolution::Combined, Some(combined)) => combined,
            _ => ours.clone(),
        })
    }

    fn named<T: Clone + PartialEq + Debug>(
        &mut self,
        name: &str,
        versions: Versions<'_, T>,
        combine: impl FnOnce(&T, &T) -> Option<T>,
    ) -> DiffResult<T> {
        self.whole(
            versions,
            ConflictType::IncompatibleChanges,
            |ours, theirs| format!("{name} conflict: ours={ours:?}, theirs={theirs:?}"),
            combine,
        )
    }
}

/// Merges all fields. The ids must be equal.
pub(super) fn merge_statutes(
    base: Option<&Statute>,
    ours: &Statute,
    theirs: &Statute,
    merger: &mut Merger<'_>,
) -> DiffResult<Statute> {
    macro_rules! versions {
        ($field:ident) => {
            Versions {
                base: base.map(|statute| &statute.$field),
                ours: &ours.$field,
                theirs: &theirs.$field,
            }
        };
    }
    let title = merger.whole(
        versions!(title),
        ConflictType::TitleConflict,
        |ours, theirs| format!("Title conflict: ours='{ours}', theirs='{theirs}'"),
        |_, _| None,
    )?;
    let preconditions = merge_list(
        merger,
        Versions {
            base: base.map(|statute| statute.preconditions.as_slice()),
            ours: &ours.preconditions,
            theirs: &theirs.preconditions,
        },
        &ListRules::<Condition> {
            pairing: Pairing {
                same_item: &[shape, kind],
                same_place_only: true,
            },
            rival: shape,
            name: "Precondition",
        },
    )?;
    let base_exceptions = base.map_or(&[][..], |statute| &statute.exceptions);
    let exceptions = merger.whole(
        versions!(exceptions),
        ConflictType::IncompatibleChanges,
        |_, _| "Exceptions changed in both branches".to_string(),
        |ours, theirs| combine_exceptions(base_exceptions, ours, theirs),
    )?;
    let effect = merger.whole(
        versions!(effect),
        ConflictType::EffectConflict,
        |_, _| "Effect changed in both branches".to_string(),
        |_, _| None,
    )?;
    let discretion_logic = merger.whole(
        versions!(discretion_logic),
        ConflictType::DiscretionConflict,
        |_, _| "Discretion logic changed in both branches".to_string(),
        |ours, theirs| {
            Some(match (ours, theirs) {
                (Some(ours), Some(theirs)) => Some(format!("{ours} AND {theirs}")),
                (one, other) => one.clone().or_else(|| other.clone()),
            })
        },
    )?;
    let temporal_validity = merge_validity(merger, versions!(temporal_validity))?;
    let version = merger.named("version", versions!(version), |_, _| None)?;
    let jurisdiction = merger.named("jurisdiction", versions!(jurisdiction), |_, _| None)?;
    let derives_from = merger.named("derives_from", versions!(derives_from), |ours, theirs| {
        Some(combine_names(
            base.map(|statute| statute.derives_from.as_slice()),
            ours,
            theirs,
        ))
    })?;
    let applies_to = merger.named("applies_to", versions!(applies_to), |ours, theirs| {
        Some(combine_names(
            base.map(|statute| statute.applies_to.as_slice()),
            ours,
            theirs,
        ))
    })?;
    // Without `..`: a field added to `Statute` must be merged here.
    Ok(Statute {
        id: ours.id.clone(),
        title,
        preconditions,
        effect,
        discretion_logic,
        temporal_validity,
        version,
        jurisdiction,
        derives_from,
        applies_to,
        exceptions,
    })
}

/// Everything either side has, without what one side removed from the base.
fn combine_names(base: Option<&[String]>, ours: &[String], theirs: &[String]) -> Vec<String> {
    let base = base.unwrap_or(&[]);
    let removed =
        |name: &String| base.contains(name) && !(ours.contains(name) && theirs.contains(name));
    let mut all: Vec<String> = Vec::new();
    for name in ours.iter().chain(theirs) {
        if !removed(name) && !all.contains(name) {
            all.push(name.clone());
        }
    }
    all
}

/// The same for exceptions, which are identified by their id. There is no
/// combination when both sides have different versions of one exception and
/// neither is the one of the base, or one side removed what the other
/// modified.
fn combine_exceptions(
    base: &[StatuteException],
    ours: &[StatuteException],
    theirs: &[StatuteException],
) -> Option<Vec<StatuteException>> {
    let find = |list: &[StatuteException], id: &str| -> Option<Vec<StatuteException>> {
        let found: Vec<_> = list.iter().filter(|e| e.id == id).cloned().collect();
        (!found.is_empty()).then_some(found)
    };
    let mut all = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for exception in ours.iter().chain(theirs) {
        let id = exception.id.as_str();
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let (before, our, their) = (find(base, id), find(ours, id), find(theirs, id));
        let merged = if our == their || their == before {
            our
        } else if our == before {
            their
        } else {
            return None;
        };
        all.extend(merged.into_iter().flatten());
    }
    Some(all)
}

/// Merges the dates one by one and reports at most one conflict. A period
/// that ends before it starts, made of one date of either side, is a conflict
/// too.
fn merge_validity(
    merger: &mut Merger<'_>,
    versions: Versions<'_, TemporalValidity>,
) -> DiffResult<TemporalValidity> {
    fn date<T: Copy + PartialEq>(
        base: Option<Option<T>>,
        ours: Option<T>,
        theirs: Option<T>,
    ) -> Option<Option<T>> {
        if ours == theirs || base == Some(theirs) {
            Some(ours)
        } else if base == Some(ours) {
            Some(theirs)
        } else {
            None
        }
    }
    let Versions { base, ours, theirs } = versions;
    let mut differing = Vec::new();
    macro_rules! merged {
        ($field:ident) => {{
            let merged = date(base.map(|b| b.$field), ours.$field, theirs.$field);
            if merged.is_none() {
                differing.push(stringify!($field));
            }
            merged
        }};
    }
    let effective_date = merged!(effective_date);
    let expiry_date = merged!(expiry_date);
    let enacted_at = merged!(enacted_at);
    let amended_at = merged!(amended_at);
    let with = |side: &TemporalValidity| TemporalValidity {
        effective_date: effective_date.unwrap_or(side.effective_date),
        expiry_date: expiry_date.unwrap_or(side.expiry_date),
        enacted_at: enacted_at.unwrap_or(side.enacted_at),
        amended_at: amended_at.unwrap_or(side.amended_at),
    };
    let inverted = |validity: &TemporalValidity| {
        matches!(
            (validity.effective_date, validity.expiry_date),
            (Some(from), Some(until)) if until < from
        )
    };
    let made_inverted =
        |merged: &TemporalValidity| inverted(merged) && !inverted(ours) && !inverted(theirs);
    let description = if !differing.is_empty() {
        format!("temporal_validity conflict: {}", differing.join(", "))
    } else if made_inverted(&with(ours)) {
        "temporal_validity conflict: the effective date of one branch is after the expiry \
         date of the other"
            .to_string()
    } else {
        return Ok(with(ours));
    };
    let resolution = merger.conflict(ConflictType::IncompatibleChanges, description, false)?;
    let side = if matches!(resolution, ConflictResolution::UsedTheirs) {
        theirs
    } else {
        ours
    };
    let merged = with(side);
    Ok(if made_inverted(&merged) {
        side.clone()
    } else {
        merged
    })
}

#[cfg(test)]
mod tests {
    use super::super::{auto_merge, three_way_merge};
    use super::*;
    use chrono::NaiveDate;
    use legalis_core::{ComparisonOp, Effect, EffectType};

    fn base() -> Statute {
        Statute::new("law", "Law", Effect::new(EffectType::Grant, "Benefit"))
    }

    fn day(year: i32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(year, 1, 1)
    }

    fn exception(id: &str, value: u32) -> StatuteException {
        let condition = Condition::Age {
            operator: ComparisonOp::LessThan,
            value,
        };
        StatuteException::new(id, "text", condition)
    }

    #[test]
    fn dates_of_either_side_do_not_make_an_empty_period() {
        let mut base = base();
        base.temporal_validity.effective_date = day(2020);
        base.temporal_validity.expiry_date = day(2030);
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        ours.temporal_validity.effective_date = day(2028);
        theirs.temporal_validity.expiry_date = day(2025);
        let merged = three_way_merge(&base, &ours, &theirs, MergeStrategy::Theirs).expect("merge");
        assert_eq!(merged.conflicts.len(), 1);
        assert_eq!(merged.statute.temporal_validity.effective_date, day(2020));
        assert_eq!(merged.statute.temporal_validity.expiry_date, day(2025));

        theirs.temporal_validity.expiry_date = day(2035);
        let merged = three_way_merge(&base, &ours, &theirs, MergeStrategy::Strict).expect("merge");
        assert!(merged.clean);
        assert_eq!(merged.statute.temporal_validity.effective_date, day(2028));
        assert_eq!(merged.statute.temporal_validity.expiry_date, day(2035));
    }

    #[test]
    fn a_union_of_exceptions_never_has_two_versions_of_one_id() {
        let mut base = base();
        base.exceptions = vec![exception("a", 1), exception("b", 1)];
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        ours.exceptions[0] = exception("a", 2);
        theirs.exceptions.remove(1);
        theirs.exceptions.push(exception("c", 1));
        let merged = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).expect("merge");
        assert_eq!(
            merged.statute.exceptions,
            vec![exception("a", 2), exception("c", 1)]
        );

        theirs.exceptions[0] = exception("a", 3);
        let merged = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).expect("merge");
        assert_eq!(merged.statute.exceptions, ours.exceptions);
        assert!(matches!(
            merged.conflicts[0].resolution,
            Some(ConflictResolution::UsedOurs)
        ));
    }

    #[test]
    fn a_union_of_names_carries_out_removals() {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let mut base = base();
        base.applies_to = list(&["a", "b"]);
        let (mut ours, mut theirs) = (base.clone(), base.clone());
        ours.applies_to = list(&["a", "b", "c"]);
        theirs.applies_to = list(&["b", "d"]);
        let merged = three_way_merge(&base, &ours, &theirs, MergeStrategy::Union).expect("merge");
        assert_eq!(merged.statute.applies_to, list(&["b", "c", "d"]));
        let merged = auto_merge(&ours, &theirs, MergeStrategy::Union).expect("merge");
        assert_eq!(merged.statute.applies_to, list(&["a", "b", "c", "d"]));
        assert!(!merged.clean);
    }
}
