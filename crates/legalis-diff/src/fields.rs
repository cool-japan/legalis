//! The comparison of two statutes, field by field.
//!
//! This is the only place that decides what the changes between two statutes
//! are and how much each of them weighs. [`crate::diff`], the streaming, the
//! edge and the batch differs all go through [`visit_changes`] and
//! [`rate_change`], so they cannot disagree.
//!
//! [`ChangeTarget`] is matched exhaustively outside this crate and gets no new
//! variants. A change of a field that has no variant of its own is reported
//! under [`ChangeTarget::Metadata`] with one of the keys below, and code that
//! classifies changes asks [`metadata_field`] before it treats a metadata
//! change as harmless.

use crate::alignment::{Edit, Pairing, classes_of, edits, edits_from};
use crate::{Change, ChangeTarget, ChangeType, ImpactAssessment, Severity};
use legalis_core::{ComparisonOp, Condition, Effect, Statute, StatuteException, TemporalValidity};
use std::collections::BTreeMap;
use std::fmt::{Debug, Formatter};
use std::ops::ControlFlow;

pub(crate) const EXCEPTION_PREFIX: &str = "exceptions[";
pub(crate) const EFFECTIVE_DATE: &str = "temporal_validity.effective_date";
pub(crate) const EXPIRY_DATE: &str = "temporal_validity.expiry_date";
pub(crate) const ENACTED_AT: &str = "temporal_validity.enacted_at";
pub(crate) const AMENDED_AT: &str = "temporal_validity.amended_at";
pub(crate) const VERSION: &str = "version";
pub(crate) const JURISDICTION: &str = "jurisdiction";
pub(crate) const DERIVES_FROM: &str = "derives_from";
pub(crate) const APPLIES_TO: &str = "applies_to";

/// What a [`ChangeTarget::Metadata`] change of a statute is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetadataField {
    /// An exception: decides who the statute applies to.
    Exception,
    /// The effective or the expiry date: decides when the statute applies.
    ValidityPeriod,
    /// The jurisdiction: decides where the statute applies.
    Jurisdiction,
    /// The entity types: decides to whom the statute applies.
    AppliesTo,
    /// Version, derivation, enactment and amendment instants, and keys this
    /// crate does not produce: no effect on whom the statute applies to.
    Bookkeeping,
}

impl MetadataField {
    /// Whether a change of the field can change whether the statute applies.
    pub(crate) fn decides_applicability(self) -> bool {
        self != Self::Bookkeeping
    }
}

/// The field behind a metadata target; `None` for every other target.
pub(crate) fn metadata_field(target: &ChangeTarget) -> Option<MetadataField> {
    let ChangeTarget::Metadata { key } = target else {
        return None;
    };
    Some(match key.as_str() {
        EFFECTIVE_DATE | EXPIRY_DATE => MetadataField::ValidityPeriod,
        JURISDICTION => MetadataField::Jurisdiction,
        APPLIES_TO => MetadataField::AppliesTo,
        key if key.starts_with(EXCEPTION_PREFIX) => MetadataField::Exception,
        _ => MetadataField::Bookkeeping,
    })
}

/// Whether a target other than a precondition, the effect or the discretion
/// decides whether the statute applies.
pub(crate) fn metadata_decides_applicability(target: &ChangeTarget) -> bool {
    metadata_field(target).is_some_and(MetadataField::decides_applicability)
}

/// Whether two statutes agree in every field that decides whom, where and when
/// they apply to, apart from preconditions and exceptions.
pub(crate) fn same_reach(a: &Statute, b: &Statute) -> bool {
    a.temporal_validity.effective_date == b.temporal_validity.effective_date
        && a.temporal_validity.expiry_date == b.temporal_validity.expiry_date
        && a.jurisdiction == b.jurisdiction
        && same_members(&a.applies_to, &b.applies_to)
}

/// Whether two lists have the same members, each as often.
pub(crate) fn same_members(a: &[String], b: &[String]) -> bool {
    let sorted = |list: &[String]| {
        let mut list = list.to_vec();
        list.sort();
        list
    };
    a.len() == b.len() && sorted(a) == sorted(b)
}

/// The `Debug` text of an effect with its parameters in alphabetical order.
/// The derived text has them in the order of a hash map, which differs from one
/// call to the next, and with it every hash over the text.
pub(crate) fn effect_text(effect: &Effect) -> String {
    format!("{:?}", InOrder(effect))
}

/// The `Debug` text of a statute with its effect as in [`effect_text`].
pub(crate) fn statute_text(statute: &Statute) -> String {
    format!("{:?}", InOrder(statute))
}

struct InOrder<'a, T>(&'a T);

impl Debug for InOrder<'_, Effect> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Effect {
            effect_type,
            description,
            parameters,
        } = self.0;
        f.debug_struct("Effect")
            .field("effect_type", effect_type)
            .field("description", description)
            .field("parameters", &parameters.iter().collect::<BTreeMap<_, _>>())
            .finish()
    }
}

impl Debug for InOrder<'_, Statute> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        let Statute {
            id,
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
        } = self.0;
        f.debug_struct("Statute")
            .field("id", id)
            .field("title", title)
            .field("preconditions", preconditions)
            .field("effect", &InOrder(effect))
            .field("discretion_logic", discretion_logic)
            .field("temporal_validity", temporal_validity)
            .field("version", version)
            .field("jurisdiction", jurisdiction)
            .field("derives_from", derives_from)
            .field("applies_to", applies_to)
            .field("exceptions", exceptions)
            .finish()
    }
}

/// The equality classes of the preconditions of a pair of statutes, computed
/// elsewhere (see [`crate::compute`]).
pub(crate) type PreconditionClasses<'a> = Option<&'a [u32]>;

/// Calls `visit` with every change between two statutes, in this order: title,
/// preconditions, exceptions, effect, discretion logic, then the remaining
/// fields. Later fields are not compared once `visit` breaks.
pub(crate) fn visit_changes(
    old: &Statute,
    new: &Statute,
    classes: PreconditionClasses<'_>,
    visit: &mut dyn FnMut(Change) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let preconditions = precondition_changes(&old.preconditions, &new.preconditions, classes);
    visit_with(old, new, preconditions, visit)
}

/// [`visit_changes`] with the preconditions aligned on the given positions
/// (those a diff algorithm keeps, increasing in both lists).
pub(crate) fn visit_changes_aligned(
    old: &Statute,
    new: &Statute,
    kept: &[(usize, usize)],
    visit: &mut dyn FnMut(Change) -> ControlFlow<()>,
) -> ControlFlow<()> {
    let classes = classes_of(&old.preconditions, &new.preconditions);
    let edits = edits_from(
        &old.preconditions,
        &new.preconditions,
        &classes,
        kept,
        &PRECONDITION_PAIRING,
    );
    let preconditions = described(&old.preconditions, &new.preconditions, edits);
    visit_with(old, new, preconditions, visit)
}

fn visit_with(
    old: &Statute,
    new: &Statute,
    preconditions_changed: impl Iterator<Item = Change>,
    visit: &mut dyn FnMut(Change) -> ControlFlow<()>,
) -> ControlFlow<()> {
    // Without `..`: a field added to `Statute` must be compared here.
    let Statute {
        id: _,
        title,
        preconditions: _,
        effect,
        discretion_logic,
        temporal_validity,
        version,
        jurisdiction,
        derives_from,
        applies_to,
        exceptions,
    } = old;

    if *title != new.title {
        visit(Change {
            change_type: ChangeType::Modified,
            target: ChangeTarget::Title,
            description: "Title was modified".to_string(),
            old_value: Some(title.clone()),
            new_value: Some(new.title.clone()),
        })?;
    }
    for change in preconditions_changed {
        visit(change)?;
    }
    for change in exception_changes(exceptions, &new.exceptions) {
        visit(change)?;
    }
    if *effect != new.effect {
        visit(Change {
            change_type: ChangeType::Modified,
            target: ChangeTarget::Effect,
            description: "Effect was modified".to_string(),
            old_value: Some(effect_text(effect)),
            new_value: Some(effect_text(&new.effect)),
        })?;
    }
    if let Some(change) = optional_change(
        ChangeTarget::DiscretionLogic,
        "Discretion logic",
        discretion_logic.clone(),
        new.discretion_logic.clone(),
    ) {
        visit(change)?;
    }

    let TemporalValidity {
        effective_date,
        expiry_date,
        enacted_at,
        amended_at,
    } = temporal_validity;
    let text = |value: &dyn ToString| value.to_string();
    let after = &new.temporal_validity;
    let scalars = [
        (
            EFFECTIVE_DATE,
            "Effective date",
            effective_date.as_ref().map(|d| text(d)),
            after.effective_date.as_ref().map(|d| text(d)),
        ),
        (
            EXPIRY_DATE,
            "Expiry date",
            expiry_date.as_ref().map(|d| text(d)),
            after.expiry_date.as_ref().map(|d| text(d)),
        ),
        (
            ENACTED_AT,
            "Enactment time",
            enacted_at.as_ref().map(|t| t.to_rfc3339()),
            after.enacted_at.as_ref().map(|t| t.to_rfc3339()),
        ),
        (
            AMENDED_AT,
            "Amendment time",
            amended_at.as_ref().map(|t| t.to_rfc3339()),
            after.amended_at.as_ref().map(|t| t.to_rfc3339()),
        ),
        (
            VERSION,
            "Version",
            Some(text(version)),
            Some(text(&new.version)),
        ),
        (
            JURISDICTION,
            "Jurisdiction",
            jurisdiction.clone(),
            new.jurisdiction.clone(),
        ),
    ];
    for (key, name, before, after) in scalars {
        if let Some(change) = optional_change(metadata(key), name, before, after) {
            visit(change)?;
        }
    }
    for (key, name, before, after) in [
        (
            DERIVES_FROM,
            "Derivation sources",
            derives_from,
            &new.derives_from,
        ),
        (
            APPLIES_TO,
            "Applicable entity types",
            applies_to,
            &new.applies_to,
        ),
    ] {
        if let Some(change) = list_change(key, name, before, after) {
            visit(change)?;
        }
    }
    ControlFlow::Continue(())
}

fn metadata(key: &str) -> ChangeTarget {
    ChangeTarget::Metadata {
        key: key.to_string(),
    }
}

fn optional_change(
    target: ChangeTarget,
    name: &str,
    before: Option<String>,
    after: Option<String>,
) -> Option<Change> {
    let (change_type, verb) = match (&before, &after) {
        (None, None) => return None,
        (Some(a), Some(b)) if a == b => return None,
        (None, Some(_)) => (ChangeType::Added, "added"),
        (Some(_), None) => (ChangeType::Removed, "removed"),
        (Some(_), Some(_)) => (ChangeType::Modified, "modified"),
    };
    Some(Change {
        change_type,
        target,
        description: format!("{name} was {verb}"),
        old_value: before,
        new_value: after,
    })
}

fn list_change(key: &str, name: &str, before: &[String], after: &[String]) -> Option<Change> {
    if before == after {
        return None;
    }
    let text = |list: &[String]| (!list.is_empty()).then(|| format!("{list:?}"));
    let (change_type, verb) = if before.is_empty() {
        (ChangeType::Added, "added")
    } else if after.is_empty() {
        (ChangeType::Removed, "removed")
    } else if same_members(before, after) {
        (ChangeType::Reordered, "reordered")
    } else {
        (ChangeType::Modified, "modified")
    };
    Some(Change {
        change_type,
        target: metadata(key),
        description: format!("{name} were {verb}"),
        old_value: text(before),
        new_value: text(after),
    })
}

/// The changes between two lists of preconditions.
pub(crate) fn precondition_changes<'a>(
    old: &'a [Condition],
    new: &'a [Condition],
    classes: PreconditionClasses<'_>,
) -> impl Iterator<Item = Change> + use<'a> {
    let computed;
    let classes = match classes {
        Some(classes) if classes.len() == old.len() + new.len() => classes,
        _ => {
            computed = classes_of(old, new);
            &computed
        }
    };
    described(old, new, edits(old, new, classes, &PRECONDITION_PAIRING))
}

const PRECONDITION_PAIRING: Pairing<'static, Condition> = Pairing {
    same_item: &[shape, kind],
    same_place_only: true,
};

/// The edits of a list of preconditions as changes.
fn described<'a>(
    old: &'a [Condition],
    new: &'a [Condition],
    edits: Vec<Edit>,
) -> impl Iterator<Item = Change> + use<'a> {
    edits.into_iter().map(move |edit| {
        let (index, description) = match edit {
            Edit::Added(j) => (j, format!("New precondition added at position {}", j + 1)),
            Edit::Removed(i) => (i, format!("Precondition removed from position {}", i + 1)),
            Edit::Modified(i, j) if i == j => (j, format!("Precondition {} was modified", j + 1)),
            Edit::Modified(i, j) => (
                j,
                format!("Precondition {} (previously {}) was modified", j + 1, i + 1),
            ),
            Edit::Moved(i, j) => (
                j,
                format!("Precondition moved from position {} to {}", i + 1, j + 1),
            ),
        };
        change_of(
            edit,
            old,
            new,
            ChangeTarget::Precondition { index },
            description,
        )
    })
}

/// The changes between two lists of exceptions, matched by their ids.
pub(crate) fn exception_changes<'a>(
    old: &'a [StatuteException],
    new: &'a [StatuteException],
) -> impl Iterator<Item = Change> + use<'a> {
    const PAIRING: Pairing<'static, StatuteException> = Pairing {
        same_item: &[|exception| exception.id.clone()],
        same_place_only: false,
    };
    edits(old, new, &classes_of(old, new), &PAIRING)
        .into_iter()
        .map(move |edit| {
            let (index, verb, before) = match edit {
                Edit::Added(j) => (j, "added", None),
                Edit::Removed(i) => (i, "removed", None),
                Edit::Modified(i, j) => (j, "modified", (i != j).then_some(i)),
                Edit::Moved(i, j) => (j, "moved", (i != j).then_some(i)),
            };
            let before = before.map_or(String::new(), |i| format!(" (previously {})", i + 1));
            change_of(
                edit,
                old,
                new,
                metadata(&format!("{EXCEPTION_PREFIX}{index}]")),
                format!("Exception {}{before} was {verb}", index + 1),
            )
        })
}

fn change_of<T: Debug>(
    edit: Edit,
    old: &[T],
    new: &[T],
    target: ChangeTarget,
    description: String,
) -> Change {
    let (change_type, before, after) = match edit {
        Edit::Added(j) => (ChangeType::Added, None, Some(j)),
        Edit::Removed(i) => (ChangeType::Removed, Some(i), None),
        Edit::Modified(i, j) => (ChangeType::Modified, Some(i), Some(j)),
        Edit::Moved(i, j) => (ChangeType::Reordered, Some(i), Some(j)),
    };
    Change {
        change_type,
        target,
        description,
        old_value: before.map(|i| format!("{:?}", old[i])),
        new_value: after.map(|j| format!("{:?}", new[j])),
    }
}

/// The variant of a condition.
pub(crate) fn kind(condition: &Condition) -> String {
    format!("{:?}", std::mem::discriminant(condition))
}

/// The variant of a condition together with what it asks about and the
/// direction of its comparison: two conditions of one shape differ only in the
/// value they compare with.
pub(crate) fn shape(condition: &Condition) -> String {
    let direction = |operator: &ComparisonOp| match operator {
        ComparisonOp::GreaterOrEqual | ComparisonOp::GreaterThan => "lower bound",
        ComparisonOp::LessOrEqual | ComparisonOp::LessThan => "upper bound",
        ComparisonOp::Equal => "equal",
        ComparisonOp::NotEqual => "not equal",
    };
    let detail = match condition {
        Condition::Age { operator, .. }
        | Condition::Income { operator, .. }
        | Condition::ResidencyDuration { operator, .. }
        | Condition::Temporal { operator, .. } => direction(operator).to_string(),
        Condition::Duration { operator, unit, .. } => format!("{} {unit:?}", direction(operator)),
        Condition::Percentage {
            operator, context, ..
        } => format!("{} {context:?}", direction(operator)),
        Condition::Calculation {
            operator, formula, ..
        } => format!("{} {formula:?}", direction(operator)),
        Condition::Threshold {
            operator,
            attributes,
            ..
        } => format!("{} {attributes:?}", direction(operator)),
        Condition::HasAttribute { key } | Condition::AttributeEquals { key, .. } => key.clone(),
        Condition::SetMembership {
            attribute, negated, ..
        }
        | Condition::Pattern {
            attribute, negated, ..
        } => format!("{negated} {attribute:?}"),
        Condition::Fuzzy { attribute, .. } => attribute.clone(),
        Condition::Geographic { region_type, .. } => format!("{region_type:?}"),
        Condition::EntityRelationship {
            relationship_type, ..
        } => format!("{relationship_type:?}"),
        _ => String::new(),
    };
    format!("{} {detail}", kind(condition))
}

/// Adds the weight of one change to an assessment.
pub(crate) fn rate_change(change: &Change, impact: &mut ImpactAssessment) {
    let (severity, note) = match (&change.target, change.change_type) {
        (ChangeTarget::Title, _) => (Severity::Minor, None),
        (ChangeTarget::Precondition { .. }, ChangeType::Added) => {
            (Severity::Major, Some("New eligibility conditions added"))
        }
        (ChangeTarget::Precondition { .. }, ChangeType::Removed) => {
            (Severity::Major, Some("Eligibility conditions removed"))
        }
        (ChangeTarget::Precondition { .. }, ChangeType::Modified) => (Severity::Moderate, None),
        (ChangeTarget::Precondition { .. }, ChangeType::Reordered) => (Severity::Minor, None),
        (ChangeTarget::Effect, _) => (
            Severity::Major,
            Some("Outcome of statute application changed"),
        ),
        (ChangeTarget::DiscretionLogic, ChangeType::Added) => {
            (Severity::Major, Some("Human judgment now required"))
        }
        (ChangeTarget::DiscretionLogic, ChangeType::Removed) => (
            Severity::Major,
            Some("Human judgment no longer required - now deterministic"),
        ),
        (ChangeTarget::DiscretionLogic, _) => (Severity::Moderate, None),
        (ChangeTarget::Metadata { .. }, change_type) => match metadata_field(&change.target) {
            None | Some(MetadataField::Bookkeeping) => (Severity::Minor, None),
            Some(_) if change_type == ChangeType::Reordered => (Severity::Minor, None),
            Some(MetadataField::Exception) => (
                if change_type == ChangeType::Modified {
                    Severity::Moderate
                } else {
                    Severity::Major
                },
                Some("Exceptions to the statute changed"),
            ),
            Some(MetadataField::ValidityPeriod) => (
                Severity::Major,
                Some("The period in which the statute applies changed"),
            ),
            Some(MetadataField::Jurisdiction) => (
                Severity::Major,
                Some("The jurisdiction of the statute changed"),
            ),
            Some(MetadataField::AppliesTo) => (
                Severity::Major,
                Some("The entity types the statute applies to changed"),
            ),
        },
    };
    impact.severity = impact.severity.max(severity);
    let moved = change.change_type == ChangeType::Reordered;
    match &change.target {
        ChangeTarget::Precondition { .. } => impact.affects_eligibility |= !moved,
        ChangeTarget::Effect => impact.affects_outcome = true,
        ChangeTarget::DiscretionLogic => impact.discretion_changed = true,
        target if metadata_decides_applicability(target) => impact.affects_eligibility |= !moved,
        ChangeTarget::Title | ChangeTarget::Metadata { .. } => {}
    }
    if let Some(note) = note
        && !impact.notes.iter().any(|known| known == note)
    {
        impact.notes.push(note.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn age(operator: ComparisonOp, value: u32) -> Condition {
        Condition::Age { operator, value }
    }

    #[test]
    fn a_text_has_the_derived_form_with_the_parameters_in_order() {
        let effect = |names: &[&str]| {
            let effect = Effect::new(EffectType::Grant, "a \"b\"");
            names
                .iter()
                .fold(effect, |effect, name| effect.with_parameter(*name, "1"))
        };
        for names in [&[][..], &["one"]] {
            let statute = Statute::new("law", "Law", effect(names))
                .with_precondition(age(ComparisonOp::GreaterOrEqual, 18));
            assert_eq!(
                effect_text(&statute.effect),
                format!("{:?}", statute.effect)
            );
            assert_eq!(statute_text(&statute), format!("{statute:?}"));
        }
        let text = effect_text(&effect(&["b", "a", "c"]));
        assert!(text.ends_with(r#"parameters: {"a": "1", "b": "1", "c": "1"} }"#));
        let read = crate::debug_text::read::<Effect>(&text);
        assert_eq!(read, Some(effect(&["a", "b", "c"])));
    }

    #[test]
    fn a_modified_bound_is_paired_with_its_own_direction() {
        let old = [
            age(ComparisonOp::GreaterOrEqual, 18),
            age(ComparisonOp::LessOrEqual, 65),
        ];
        let new = [age(ComparisonOp::LessOrEqual, 60)];
        let changes: Vec<_> = precondition_changes(&old, &new, None).collect();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].change_type, ChangeType::Modified);
        assert!(
            changes[0]
                .old_value
                .as_deref()
                .is_some_and(|v| v.contains("65"))
        );
        assert_eq!(changes[1].change_type, ChangeType::Removed);
        assert_eq!(changes[1].target, ChangeTarget::Precondition { index: 0 });
    }

    #[test]
    fn a_moved_precondition_changes_no_eligibility() {
        let (a, b) = (
            age(ComparisonOp::GreaterOrEqual, 18),
            Condition::HasAttribute { key: "x".into() },
        );
        let (before, after) = ([a.clone(), b.clone()], [b, a]);
        let changes: Vec<_> = precondition_changes(&before, &after, None).collect();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].change_type, ChangeType::Reordered);
        let mut impact = ImpactAssessment::default();
        rate_change(&changes[0], &mut impact);
        assert!(!impact.affects_eligibility);
        assert_eq!(impact.severity, Severity::Minor);
    }

    #[test]
    fn exceptions_are_matched_by_id() {
        let exception =
            |id: &str, value| StatuteException::new(id, "text", age(ComparisonOp::LessThan, value));
        let old = [exception("a", 1), exception("b", 2)];
        let new = [exception("x", 9), exception("a", 1), exception("b", 3)];
        let changes: Vec<_> = exception_changes(&old, &new).collect();
        let kinds: Vec<_> = changes.iter().map(|c| c.change_type).collect();
        assert_eq!(kinds, [ChangeType::Added, ChangeType::Modified]);
        assert_eq!(changes[1].target.to_string(), "Metadata[exceptions[2]]");
    }

    #[test]
    fn a_visitor_can_stop() {
        let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "a"));
        let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "b"));
        let mut seen = 0;
        let flow = visit_changes(&old, &new, None, &mut |_| {
            seen += 1;
            ControlFlow::Break(())
        });
        assert!(flow.is_break());
        assert_eq!(seen, 1);
    }
}
