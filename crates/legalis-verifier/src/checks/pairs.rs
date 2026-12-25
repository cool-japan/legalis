//! Whether two statutes clash: conflicting effects on one subject, and a
//! case in which both apply.

use super::logic::{Decision, can_apply_together};
use legalis_core::contradiction::effects_conflict;
use legalis_core::text::normalize::matching_key;
use legalis_core::{Effect, Statute};

/// Whether two effects conflict once the spelling of their descriptions is
/// normalised ([`matching_key`]: case, width, spacing): the comparison
/// between statutes of different origin.
pub(crate) fn effects_conflict_by_subject(a: &Effect, b: &Effect) -> bool {
    matching_key(&a.description) == matching_key(&b.description) && opposite_effects(a, b)
}

/// Whether the effect *types* are opposed, whatever the effects are about.
pub(crate) fn opposite_effects(a: &Effect, b: &Effect) -> bool {
    effects_conflict(
        &Effect::new(a.effect_type.clone(), ""),
        &Effect::new(b.effect_type.clone(), ""),
    )
}

/// Whether two statutes contradict each other, by the rule of
/// [`legalis_core::contradiction`]: `No` when their effects do not conflict
/// or no case satisfies both, `Yes` with a common case, `Undecided` when
/// the effects conflict and the overlap was not decided.
pub(crate) fn contradict(a: &Statute, b: &Statute) -> Decision {
    if effects_conflict(&a.effect, &b.effect) {
        can_apply_together(a, b)
    } else {
        Decision::No { evidence: None }
    }
}
