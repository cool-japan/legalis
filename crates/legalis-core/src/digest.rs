//! Canonical content digests of statutes, conditions and effects.
//!
//! One function family gives the content digest of a [`Statute`], a
//! [`Condition`] and an [`Effect`]. Every crate that identifies, signs,
//! anchors, de-duplicates or compares statute content uses these digests
//! instead of hashing a `Debug` or `Display` text of its own.
//!
//! # How a digest is computed
//!
//! 1. The value is mapped to a *digest model*: a JSON value defined here,
//!    field by field, independent of the serde derives of the public types
//!    (so adding a serde attribute or a field elsewhere never changes a
//!    digest). The model is versioned by its domain tag.
//! 2. The model is encoded with RFC 8785 (JSON Canonicalization Scheme) by
//!    `legalis_crypto::canonical`, so the order of map entries (for example
//!    the parameters of an [`Effect`], a `HashMap`) never matters.
//! 3. The canonical bytes are hashed with SHA-256 in a domain-separated
//!    transcript (`legalis_crypto::canonical::canonical_digest`) under a tag
//!    that names the kind of value: [`STATUTE_DOMAIN`], [`CONDITION_DOMAIN`]
//!    or [`EFFECT_DOMAIN`]. A condition and an effect can therefore never
//!    share a digest even if their models were spelled alike.
//!
//! # The digest model, version 1
//!
//! * Text is kept exactly (no trimming, no Unicode normalisation).
//! * Optional fields that are absent and lists or maps that are empty are
//!   omitted, so a later version can add a field without changing the
//!   digest of a value that does not use it.
//! * `u64` and `i64` values (`Income`, the reference time of `Temporal`) are
//!   written as decimal strings, because a JSON number holds integers
//!   exactly only up to 2^53. `u32` values are numbers.
//! * `f64` values are numbers in the RFC 8785 form; `-0.0` and `0.0` are the
//!   same number (as they are for `==`). NaN and the infinities, which JSON
//!   numbers cannot hold, are the strings `"NaN"`, `"Infinity"` and
//!   `"-Infinity"`; every NaN has the same digest.
//! * Enumerations are written by name (`"GreaterOrEqual"`, `"Grant"`), from
//!   tables in this module rather than from `Debug`.
//! * Timestamps are RFC 3339 in UTC with nine fractional digits; dates are
//!   `YYYY-MM-DD`.
//! * A condition is a flat list of nodes in post-order: the operands of a
//!   node come before it, `And` / `Or` take two, `Not` and `Probabilistic`
//!   one, `Composite` as many as it has weights. The list is unambiguous
//!   and flat, so a condition of any depth has a digest and computing it
//!   never recurses.
//!
//! The model is private: it exists only to be hashed, and it is not a second
//! representation of conditions to reason about.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Statute, Effect, Condition, ComparisonOp};
//! use legalis_core::digest::{statute_digest, condition_digest};
//!
//! let a = Statute::new("pension", "Old-age pension", Effect::grant("pension"))
//!     .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65));
//! let b = a.clone().with_version(2);
//!
//! let da = statute_digest(&a).unwrap();
//! assert_eq!(da, statute_digest(&a.clone()).unwrap());
//! assert_ne!(da, statute_digest(&b).unwrap());
//! assert_eq!(da.to_hex().len(), 64);
//!
//! let c = condition_digest(&Condition::age(ComparisonOp::GreaterOrEqual, 65)).unwrap();
//! assert_ne!(c.as_bytes(), da.as_bytes());
//! ```

use chrono::SecondsFormat;
use serde_json::{Map, Number, Value};

use crate::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType, RelationshipType,
    Statute, StatuteException, TemporalValidity,
};

pub use legalis_crypto::hash::{Digest, PrefixedDigest};

/// Domain tag of statute digests (digest model version 1).
pub const STATUTE_DOMAIN: &str = "legalis/core/statute/v1";
/// Domain tag of condition digests (digest model version 1).
pub const CONDITION_DOMAIN: &str = "legalis/core/condition/v1";
/// Domain tag of effect digests (digest model version 1).
pub const EFFECT_DOMAIN: &str = "legalis/core/effect/v1";

/// Why a digest could not be computed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DigestError {
    /// The canonical encoding or the hash failed (reported by
    /// legalis-crypto; the digest model of this module is designed so that
    /// this does not happen for any value of the public types).
    #[error("canonical digest failed: {reason}")]
    Canonicalization {
        /// The error reported by legalis-crypto.
        reason: String,
    },
}

impl From<legalis_crypto::CryptoError> for DigestError {
    fn from(err: legalis_crypto::CryptoError) -> Self {
        Self::Canonicalization {
            reason: err.to_string(),
        }
    }
}

/// The SHA-256 content digest of a statute (domain [`STATUTE_DOMAIN`]).
///
/// Covers every field of [`Statute`]: id, title, preconditions, effect,
/// discretion logic, temporal validity, version, jurisdiction, derivation
/// sources, applicable entity types and exceptions.
///
/// # Errors
///
/// [`DigestError::Canonicalization`] if legalis-crypto rejects the model.
pub fn statute_digest(statute: &Statute) -> Result<Digest<32>, DigestError> {
    Ok(legalis_crypto::canonical::canonical_digest(
        STATUTE_DOMAIN,
        &statute_model(statute),
    )?)
}

/// The SHA-256 content digest of a condition (domain [`CONDITION_DOMAIN`]).
///
/// # Errors
///
/// [`DigestError::Canonicalization`] if legalis-crypto rejects the model.
pub fn condition_digest(condition: &Condition) -> Result<Digest<32>, DigestError> {
    Ok(legalis_crypto::canonical::canonical_digest(
        CONDITION_DOMAIN,
        &condition_model(condition),
    )?)
}

/// The SHA-256 content digest of an effect (domain [`EFFECT_DOMAIN`]).
///
/// # Errors
///
/// [`DigestError::Canonicalization`] if legalis-crypto rejects the model.
pub fn effect_digest(effect: &Effect) -> Result<Digest<32>, DigestError> {
    Ok(legalis_crypto::canonical::canonical_digest(
        EFFECT_DOMAIN,
        &effect_model(effect),
    )?)
}

/// [`statute_digest`] as an algorithm-tagged digest (`"sha256:<hex>"`), the
/// form to store next to a record.
///
/// # Errors
///
/// As for [`statute_digest`].
pub fn statute_digest_prefixed(statute: &Statute) -> Result<PrefixedDigest, DigestError> {
    Ok(legalis_crypto::canonical::canonical_digest_with(
        legalis_crypto::HashAlgorithm::Sha256,
        STATUTE_DOMAIN,
        &statute_model(statute),
    )?)
}

/// Whether `statute` has the digest `expected`, compared in constant time.
///
/// # Errors
///
/// As for [`statute_digest`].
pub fn verify_statute_digest(
    statute: &Statute,
    expected: &Digest<32>,
) -> Result<bool, DigestError> {
    Ok(statute_digest(statute)? == *expected)
}

// ---------------------------------------------------------------------------
// Digest model (private)
// ---------------------------------------------------------------------------

fn obj(entries: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (k, v) in entries {
        map.insert(k.to_string(), v);
    }
    Value::Object(map)
}

fn text(s: &str) -> Value {
    Value::String(s.to_string())
}

pub(crate) fn float(x: f64) -> Value {
    match Number::from_f64(x) {
        Some(n) => Value::Number(n),
        None if x.is_nan() => text("NaN"),
        None if x > 0.0 => text("Infinity"),
        None => text("-Infinity"),
    }
}

pub(crate) fn op_name(op: ComparisonOp) -> &'static str {
    match op {
        ComparisonOp::Equal => "Equal",
        ComparisonOp::NotEqual => "NotEqual",
        ComparisonOp::GreaterThan => "GreaterThan",
        ComparisonOp::GreaterOrEqual => "GreaterOrEqual",
        ComparisonOp::LessThan => "LessThan",
        ComparisonOp::LessOrEqual => "LessOrEqual",
    }
}

pub(crate) fn effect_type_name(t: &EffectType) -> &'static str {
    match t {
        EffectType::Grant => "Grant",
        EffectType::Revoke => "Revoke",
        EffectType::Obligation => "Obligation",
        EffectType::Prohibition => "Prohibition",
        EffectType::MonetaryTransfer => "MonetaryTransfer",
        EffectType::StatusChange => "StatusChange",
        EffectType::Custom => "Custom",
    }
}

pub(crate) fn region_name(r: RegionType) -> &'static str {
    match r {
        RegionType::Country => "Country",
        RegionType::State => "State",
        RegionType::City => "City",
        RegionType::District => "District",
        RegionType::PostalCode => "PostalCode",
        RegionType::Custom => "Custom",
    }
}

pub(crate) fn relationship_name(r: RelationshipType) -> &'static str {
    match r {
        RelationshipType::ParentChild => "ParentChild",
        RelationshipType::Spouse => "Spouse",
        RelationshipType::Employment => "Employment",
        RelationshipType::Guardian => "Guardian",
        RelationshipType::BusinessOwner => "BusinessOwner",
        RelationshipType::Contractual => "Contractual",
    }
}

pub(crate) fn duration_unit_name(u: DurationUnit) -> &'static str {
    match u {
        DurationUnit::Days => "Days",
        DurationUnit::Weeks => "Weeks",
        DurationUnit::Months => "Months",
        DurationUnit::Years => "Years",
    }
}

/// The model of one condition node without its operands.
fn node_model(condition: &Condition) -> Value {
    match condition {
        Condition::Age { operator, value } => obj(vec![
            ("type", text("Age")),
            ("operator", text(op_name(*operator))),
            ("value", Value::from(*value)),
        ]),
        Condition::Income { operator, value } => obj(vec![
            ("type", text("Income")),
            ("operator", text(op_name(*operator))),
            ("value", Value::String(value.to_string())),
        ]),
        Condition::HasAttribute { key } => {
            obj(vec![("type", text("HasAttribute")), ("key", text(key))])
        }
        Condition::AttributeEquals { key, value } => obj(vec![
            ("type", text("AttributeEquals")),
            ("key", text(key)),
            ("value", text(value)),
        ]),
        Condition::DateRange { start, end } => {
            let mut e = vec![("type", text("DateRange"))];
            if let Some(s) = start {
                e.push(("start", Value::String(s.to_string())));
            }
            if let Some(d) = end {
                e.push(("end", Value::String(d.to_string())));
            }
            obj(e)
        }
        Condition::Geographic {
            region_type,
            region_id,
        } => obj(vec![
            ("type", text("Geographic")),
            ("region_type", text(region_name(*region_type))),
            ("region_id", text(region_id)),
        ]),
        Condition::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => {
            let mut e = vec![
                ("type", text("EntityRelationship")),
                (
                    "relationship_type",
                    text(relationship_name(*relationship_type)),
                ),
            ];
            if let Some(t) = target_entity_id {
                e.push(("target_entity_id", text(t)));
            }
            obj(e)
        }
        Condition::ResidencyDuration { operator, months } => obj(vec![
            ("type", text("ResidencyDuration")),
            ("operator", text(op_name(*operator))),
            ("months", Value::from(*months)),
        ]),
        Condition::Duration {
            operator,
            value,
            unit,
        } => obj(vec![
            ("type", text("Duration")),
            ("operator", text(op_name(*operator))),
            ("value", Value::from(*value)),
            ("unit", text(duration_unit_name(*unit))),
        ]),
        Condition::Percentage {
            operator,
            value,
            context,
        } => obj(vec![
            ("type", text("Percentage")),
            ("operator", text(op_name(*operator))),
            ("value", Value::from(*value)),
            ("context", text(context)),
        ]),
        Condition::SetMembership {
            attribute,
            values,
            negated,
        } => obj(vec![
            ("type", text("SetMembership")),
            ("attribute", text(attribute)),
            (
                "values",
                Value::Array(values.iter().map(|v| text(v)).collect()),
            ),
            ("negated", Value::Bool(*negated)),
        ]),
        Condition::Pattern {
            attribute,
            pattern,
            negated,
        } => obj(vec![
            ("type", text("Pattern")),
            ("attribute", text(attribute)),
            ("pattern", text(pattern)),
            ("negated", Value::Bool(*negated)),
        ]),
        Condition::Calculation {
            formula,
            operator,
            value,
        } => obj(vec![
            ("type", text("Calculation")),
            ("formula", text(formula)),
            ("operator", text(op_name(*operator))),
            ("value", float(*value)),
        ]),
        Condition::Composite {
            conditions,
            threshold,
        } => obj(vec![
            ("type", text("Composite")),
            (
                "weights",
                Value::Array(conditions.iter().map(|(w, _)| float(*w)).collect()),
            ),
            ("threshold", float(*threshold)),
        ]),
        Condition::Threshold {
            attributes,
            operator,
            value,
        } => obj(vec![
            ("type", text("Threshold")),
            (
                "attributes",
                Value::Array(
                    attributes
                        .iter()
                        .map(|(name, m)| Value::Array(vec![text(name), float(*m)]))
                        .collect(),
                ),
            ),
            ("operator", text(op_name(*operator))),
            ("value", float(*value)),
        ]),
        Condition::Fuzzy {
            attribute,
            membership_points,
            min_membership,
        } => obj(vec![
            ("type", text("Fuzzy")),
            ("attribute", text(attribute)),
            (
                "membership_points",
                Value::Array(
                    membership_points
                        .iter()
                        .map(|(x, y)| Value::Array(vec![float(*x), float(*y)]))
                        .collect(),
                ),
            ),
            ("min_membership", float(*min_membership)),
        ]),
        Condition::Probabilistic {
            probability,
            threshold,
            ..
        } => obj(vec![
            ("type", text("Probabilistic")),
            ("probability", float(*probability)),
            ("threshold", float(*threshold)),
        ]),
        Condition::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        } => obj(vec![
            ("type", text("Temporal")),
            ("base_value", float(*base_value)),
            ("reference_time", Value::String(reference_time.to_string())),
            ("rate", float(*rate)),
            ("operator", text(op_name(*operator))),
            ("target_value", float(*target_value)),
        ]),
        Condition::And(..) => obj(vec![("type", text("And"))]),
        Condition::Or(..) => obj(vec![("type", text("Or"))]),
        Condition::Not(..) => obj(vec![("type", text("Not"))]),
        Condition::Custom { description } => obj(vec![
            ("type", text("Custom")),
            ("description", text(description)),
        ]),
    }
}

/// The operands of a condition node, in order.
fn operands(condition: &Condition) -> Vec<&Condition> {
    match condition {
        Condition::And(l, r) | Condition::Or(l, r) => vec![l.as_ref(), r.as_ref()],
        Condition::Not(inner) => vec![inner.as_ref()],
        Condition::Probabilistic { condition, .. } => vec![condition.as_ref()],
        Condition::Composite { conditions, .. } => {
            conditions.iter().map(|(_, c)| c.as_ref()).collect()
        }
        _ => Vec::new(),
    }
}

/// The post-order node list of a condition, built without recursion.
fn condition_model(condition: &Condition) -> Value {
    let mut out = Vec::new();
    // (node, operands already pushed)
    let mut stack: Vec<(&Condition, bool)> = vec![(condition, false)];
    while let Some((node, expanded)) = stack.pop() {
        if expanded {
            out.push(node_model(node));
        } else {
            stack.push((node, true));
            // Push operands in reverse so the first operand is emitted first.
            for child in operands(node).into_iter().rev() {
                stack.push((child, false));
            }
        }
    }
    Value::Array(out)
}

fn effect_model(effect: &Effect) -> Value {
    let mut e = vec![
        ("type", text(effect_type_name(&effect.effect_type))),
        ("description", text(&effect.description)),
    ];
    if !effect.parameters.is_empty() {
        let params: Map<String, Value> = effect
            .parameters
            .iter()
            .map(|(k, v)| (k.clone(), text(v)))
            .collect();
        e.push(("parameters", Value::Object(params)));
    }
    obj(e)
}

fn temporal_model(t: &TemporalValidity) -> Option<Value> {
    let mut e = Vec::new();
    if let Some(d) = t.effective_date {
        e.push(("effective_date", Value::String(d.to_string())));
    }
    if let Some(d) = t.expiry_date {
        e.push(("expiry_date", Value::String(d.to_string())));
    }
    if let Some(ts) = t.enacted_at {
        e.push((
            "enacted_at",
            Value::String(ts.to_rfc3339_opts(SecondsFormat::Nanos, true)),
        ));
    }
    if let Some(ts) = t.amended_at {
        e.push((
            "amended_at",
            Value::String(ts.to_rfc3339_opts(SecondsFormat::Nanos, true)),
        ));
    }
    if e.is_empty() { None } else { Some(obj(e)) }
}

fn exception_model(x: &StatuteException) -> Value {
    obj(vec![
        ("id", text(&x.id)),
        ("description", text(&x.description)),
        ("condition", condition_model(&x.condition)),
    ])
}

fn statute_model(s: &Statute) -> Value {
    let mut e = vec![
        ("id", text(&s.id)),
        ("title", text(&s.title)),
        ("effect", effect_model(&s.effect)),
        ("version", Value::from(s.version)),
    ];
    if !s.preconditions.is_empty() {
        e.push((
            "preconditions",
            Value::Array(s.preconditions.iter().map(condition_model).collect()),
        ));
    }
    if let Some(d) = &s.discretion_logic {
        e.push(("discretion_logic", text(d)));
    }
    if let Some(t) = temporal_model(&s.temporal_validity) {
        e.push(("temporal_validity", t));
    }
    if let Some(j) = &s.jurisdiction {
        e.push(("jurisdiction", text(j)));
    }
    if !s.derives_from.is_empty() {
        e.push((
            "derives_from",
            Value::Array(s.derives_from.iter().map(|x| text(x)).collect()),
        ));
    }
    if !s.applies_to.is_empty() {
        e.push((
            "applies_to",
            Value::Array(s.applies_to.iter().map(|x| text(x)).collect()),
        ));
    }
    if !s.exceptions.is_empty() {
        e.push((
            "exceptions",
            Value::Array(s.exceptions.iter().map(exception_model).collect()),
        ));
    }
    obj(e)
}

#[cfg(test)]
mod tests;
