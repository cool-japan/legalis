//! Names of the enumerations in the interchange formats, and their parsers.
//!
//! The writers use the tables of [`crate::digest`] (variant names, the same
//! text that 0.1.6 wrote through `Debug`); the readers accept exactly those
//! names and nothing else.

use super::FormatError;
use crate::{ComparisonOp, DurationUnit, EffectType, RegionType, RelationshipType};

pub(crate) use crate::digest::{
    duration_unit_name, effect_type_name, op_name, region_name, relationship_name,
};

fn unknown(kind: &str, name: &str) -> FormatError {
    FormatError::InvalidValue(format!("unknown {kind}: {name:?}"))
}

pub(crate) fn parse_op(name: &str) -> Result<ComparisonOp, FormatError> {
    Ok(match name {
        "Equal" => ComparisonOp::Equal,
        "NotEqual" => ComparisonOp::NotEqual,
        "GreaterThan" => ComparisonOp::GreaterThan,
        "GreaterOrEqual" => ComparisonOp::GreaterOrEqual,
        "LessThan" => ComparisonOp::LessThan,
        "LessOrEqual" => ComparisonOp::LessOrEqual,
        other => return Err(unknown("comparison operator", other)),
    })
}

pub(crate) fn parse_effect_type(name: &str) -> Result<EffectType, FormatError> {
    Ok(match name {
        "Grant" => EffectType::Grant,
        "Revoke" => EffectType::Revoke,
        "Obligation" => EffectType::Obligation,
        "Prohibition" => EffectType::Prohibition,
        "MonetaryTransfer" => EffectType::MonetaryTransfer,
        "StatusChange" => EffectType::StatusChange,
        "Custom" => EffectType::Custom,
        other => return Err(unknown("effect type", other)),
    })
}

pub(crate) fn parse_region(name: &str) -> Result<RegionType, FormatError> {
    Ok(match name {
        "Country" => RegionType::Country,
        "State" => RegionType::State,
        "City" => RegionType::City,
        "District" => RegionType::District,
        "PostalCode" => RegionType::PostalCode,
        "Custom" => RegionType::Custom,
        other => return Err(unknown("region type", other)),
    })
}

pub(crate) fn parse_relationship(name: &str) -> Result<RelationshipType, FormatError> {
    Ok(match name {
        "ParentChild" => RelationshipType::ParentChild,
        "Spouse" => RelationshipType::Spouse,
        "Employment" => RelationshipType::Employment,
        "Guardian" => RelationshipType::Guardian,
        "BusinessOwner" => RelationshipType::BusinessOwner,
        "Contractual" => RelationshipType::Contractual,
        other => return Err(unknown("relationship type", other)),
    })
}

pub(crate) fn parse_duration_unit(name: &str) -> Result<DurationUnit, FormatError> {
    Ok(match name {
        "Days" => DurationUnit::Days,
        "Weeks" => DurationUnit::Weeks,
        "Months" => DurationUnit::Months,
        "Years" => DurationUnit::Years,
        other => return Err(unknown("duration unit", other)),
    })
}

/// Parses a `YYYY-MM-DD` date.
pub(crate) fn parse_date(text: &str, field: &str) -> Result<chrono::NaiveDate, FormatError> {
    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d")
        .map_err(|e| FormatError::InvalidValue(format!("{field}: invalid date {text:?}: {e}")))
}

/// Parses an RFC 3339 timestamp into UTC.
pub(crate) fn parse_timestamp(
    text: &str,
    field: &str,
) -> Result<chrono::DateTime<chrono::Utc>, FormatError> {
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|t| t.with_timezone(&chrono::Utc))
        .map_err(|e| FormatError::InvalidValue(format!("{field}: invalid timestamp {text:?}: {e}")))
}

/// Writes a timestamp so that it reads back to the same instant
/// (nanosecond precision, UTC).
pub(crate) fn format_timestamp(t: &chrono::DateTime<chrono::Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

/// Checks that a number can be written: JSON numbers cannot hold NaN or
/// the infinities, and the XML form follows the same rule.
pub(crate) fn finite(value: f64, field: &str) -> Result<f64, FormatError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(FormatError::InvalidValue(format!(
            "{field}: {value} is not a finite number and cannot be written"
        )))
    }
}
