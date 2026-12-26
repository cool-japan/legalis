//! The RDF form of a statute, written and read back.
//!
//! [`crate::LodExporter`] writes every field of a [`legalis_core::Statute`] with the
//! vocabulary below, and [`statutes_from_triples`] reads it again. All names
//! are in the `legalis:` namespace unless stated.
//!
//! | Field | Statement |
//! |---|---|
//! | `id`, `title` | `dcterms:identifier`, `eli:title` |
//! | `preconditions` | `hasPrecondition` to a condition with an `index` |
//! | `exceptions` | `hasException` to an `Exception` with `dcterms:identifier`, `dcterms:description`, `index` and `hasCondition` |
//! | `effect` | `hasEffect` to an `Effect` with `effectType`, `rdfs:label` and `hasParameter` |
//! | `discretion_logic` | `discretionLogic` (and `hasDiscretion true`) |
//! | dates | `eli:date_document`, `expiryDate`, `enactedAt`, `amendedAt` |
//! | `derives_from`, `applies_to` | `derivesFrom` (ordered nodes), `appliesTo` (ordered nodes) |
//!
//! An exception limits when a statute applies. A consumer that reads
//! `hasPrecondition` must read `hasException` as well: the statute does not
//! apply where the condition of an exception holds.
//!
//! Every kind of condition has its own class and properties; nothing is
//! reduced to a text label.

mod read;
mod write;

pub use read::statutes_from_triples;
pub use write::condition_triples;

pub(crate) use write::statute_details;

use legalis_core::{ComparisonOp, DurationUnit, EffectType, RegionType, RelationshipType};

/// The pairs of an enumeration and its name, usable in both directions.
macro_rules! names {
    ($to:ident, $from:ident, $all:ident, $type:ident { $($variant:ident => $name:literal),+ $(,)? }) => {
        /// Every name of the enumeration.
        pub(crate) const $all: &[&str] = &[$($name),+];
        names!($to, $from, $type { $($variant => $name),+ });
    };
    ($to:ident, $from:ident, $type:ident { $($variant:ident => $name:literal),+ $(,)? }) => {
        pub(crate) fn $to(value: &$type) -> &'static str {
            match value {
                $($type::$variant => $name,)+
            }
        }
        pub(crate) fn $from(name: &str) -> Option<$type> {
            match name {
                $($name => Some($type::$variant),)+
                _ => None,
            }
        }
    };
}

names!(effect_type_name, effect_type_from, EFFECT_TYPE_NAMES, EffectType {
    Grant => "GrantEffect",
    Revoke => "RevokeEffect",
    MonetaryTransfer => "MonetaryTransferEffect",
    Obligation => "ObligationEffect",
    Prohibition => "ProhibitionEffect",
    StatusChange => "StatusChangeEffect",
    Custom => "CustomEffect",
});
names!(operator_name, operator_from, ComparisonOp {
    Equal => "Equal",
    NotEqual => "NotEqual",
    GreaterThan => "GreaterThan",
    GreaterOrEqual => "GreaterOrEqual",
    LessThan => "LessThan",
    LessOrEqual => "LessOrEqual",
});
names!(region_name, region_from, RegionType {
    Country => "Country",
    State => "State",
    City => "City",
    District => "District",
    PostalCode => "PostalCode",
    Custom => "Custom",
});
names!(relationship_name, relationship_from, RelationshipType {
    ParentChild => "ParentChild",
    Spouse => "Spouse",
    Employment => "Employment",
    Guardian => "Guardian",
    BusinessOwner => "BusinessOwner",
    Contractual => "Contractual",
});
names!(unit_name, unit_from, DurationUnit {
    Days => "Days",
    Weeks => "Weeks",
    Months => "Months",
    Years => "Years",
});

#[cfg(test)]
mod tests;
