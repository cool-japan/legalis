//! JSON-LD reading and writing of statutes (format versions 1 and 2).
//!
//! Version 2 (written since 0.1.7) carries every field of a [`Statute`]:
//! all condition variants, effect parameters, temporal validity, derivation
//! sources, applicable entity types and exceptions. It is marked by
//! `"legalis:formatVersion": 2`.
//!
//! Version 1 (0.1.6) has no marker. It wrote `Age`, `Income`, `And`, `Or`
//! and `Not` conditions as structures and every other condition as a
//! `Custom` condition holding its display text; that is exactly what reading
//! it gives back (the text is all the document holds). A version-1 document
//! without `legalis:version` was written for a statute of version 0.
//!
//! Reading is strict: an unknown member, condition type or enumeration name,
//! a value of the wrong type or a number out of range is an error, never
//! skipped, so a document never reads as a statute with fewer conditions or
//! fields than it states.

use serde_json::{Map, Value, json};

use super::FormatError;
use super::names::{
    duration_unit_name, effect_type_name, finite, format_timestamp, op_name, parse_date,
    parse_duration_unit, parse_effect_type, parse_op, parse_region, parse_relationship,
    parse_timestamp, region_name, relationship_name,
};
use crate::{Condition, Effect, Statute, StatuteException, TemporalValidity};

/// The JSON-LD format version written by this release.
pub const JSON_LD_FORMAT_VERSION: u64 = 2;

/// Deepest JSON nesting the writer produces: below the parser's limit of
/// 128, so that everything written can be read back.
const MAX_JSON_DEPTH: usize = 120;

const VERSION_KEY: &str = "legalis:formatVersion";

// ---------------------------------------------------------------------------
// Writing (version 2)
// ---------------------------------------------------------------------------

fn too_deep() -> FormatError {
    FormatError::InvalidValue(format!(
        "condition nesting exceeds the JSON-LD limit of {MAX_JSON_DEPTH} levels"
    ))
}

fn num(value: f64, field: &str) -> Result<Value, FormatError> {
    let v = finite(value, field)?;
    serde_json::Number::from_f64(v)
        .map(Value::Number)
        .ok_or_else(|| FormatError::InvalidValue(format!("{field}: {value} cannot be written")))
}

fn condition_obj(entries: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    map.insert("@type".to_string(), json!("condition"));
    for (k, v) in entries {
        map.insert(format!("legalis:{k}"), v);
    }
    Value::Object(map)
}

/// Writes one condition at JSON nesting level `depth`.
pub(crate) fn condition_to_value(c: &Condition, depth: usize) -> Result<Value, FormatError> {
    if depth > MAX_JSON_DEPTH {
        return Err(too_deep());
    }
    let v = match c {
        Condition::Composite {
            conditions,
            threshold,
        } => composite_to_value(conditions, *threshold, depth)?,
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => probabilistic_to_value(condition, *probability, *threshold, depth)?,
        Condition::And(l, r) => binary_to_value("And", l, r, depth)?,
        Condition::Or(l, r) => binary_to_value("Or", l, r, depth)?,
        Condition::Not(inner) => condition_obj(vec![
            ("conditionType", json!("Not")),
            ("inner", condition_to_value(inner, depth + 1)?),
        ]),
        _ => leaf_to_value(c)?,
    };
    Ok(v)
}

/// A `Composite` (its own function, so that the recursive frame of
/// [`condition_to_value`] stays small).
#[inline(never)]
fn composite_to_value(
    conditions: &[(f64, Box<Condition>)],
    threshold: f64,
    depth: usize,
) -> Result<Value, FormatError> {
    let mut items = Vec::with_capacity(conditions.len());
    for (w, sub) in conditions {
        items.push(json!({
            "legalis:weight": num(*w, "Composite weight")?,
            "legalis:condition": condition_to_value(sub, depth + 3)?,
        }));
    }
    Ok(condition_obj(vec![
        ("conditionType", json!("Composite")),
        ("conditions", Value::Array(items)),
        ("threshold", num(threshold, "Composite threshold")?),
    ]))
}

/// A `Probabilistic` condition (its own function, as
/// [`composite_to_value`]).
#[inline(never)]
fn probabilistic_to_value(
    condition: &Condition,
    probability: f64,
    threshold: f64,
    depth: usize,
) -> Result<Value, FormatError> {
    Ok(condition_obj(vec![
        ("conditionType", json!("Probabilistic")),
        ("condition", condition_to_value(condition, depth + 1)?),
        (
            "probability",
            num(probability, "Probabilistic probability")?,
        ),
        ("threshold", num(threshold, "Probabilistic threshold")?),
    ]))
}

/// An `And` or `Or` (its own function, as [`composite_to_value`]).
#[inline(never)]
fn binary_to_value(
    kind: &str,
    l: &Condition,
    r: &Condition,
    depth: usize,
) -> Result<Value, FormatError> {
    Ok(condition_obj(vec![
        ("conditionType", json!(kind)),
        ("left", condition_to_value(l, depth + 1)?),
        ("right", condition_to_value(r, depth + 1)?),
    ]))
}

/// [`condition_to_value`] of a condition without operands (kept out of the
/// recursive function so that its stack frame stays small).
#[inline(never)]
fn leaf_to_value(c: &Condition) -> Result<Value, FormatError> {
    let v = match c {
        Condition::Age { operator, value } => condition_obj(vec![
            ("conditionType", json!("Age")),
            ("operator", json!(op_name(*operator))),
            ("value", json!(value)),
        ]),
        Condition::Income { operator, value } => condition_obj(vec![
            ("conditionType", json!("Income")),
            ("operator", json!(op_name(*operator))),
            ("value", json!(value)),
        ]),
        Condition::HasAttribute { key } => condition_obj(vec![
            ("conditionType", json!("HasAttribute")),
            ("key", json!(key)),
        ]),
        Condition::AttributeEquals { key, value } => condition_obj(vec![
            ("conditionType", json!("AttributeEquals")),
            ("key", json!(key)),
            ("value", json!(value)),
        ]),
        Condition::DateRange { start, end } => {
            let mut e = vec![("conditionType", json!("DateRange"))];
            if let Some(s) = start {
                e.push(("start", json!(s.to_string())));
            }
            if let Some(d) = end {
                e.push(("end", json!(d.to_string())));
            }
            condition_obj(e)
        }
        Condition::Geographic {
            region_type,
            region_id,
        } => condition_obj(vec![
            ("conditionType", json!("Geographic")),
            ("regionType", json!(region_name(*region_type))),
            ("regionId", json!(region_id)),
        ]),
        Condition::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => {
            let mut e = vec![
                ("conditionType", json!("EntityRelationship")),
                (
                    "relationshipType",
                    json!(relationship_name(*relationship_type)),
                ),
            ];
            if let Some(t) = target_entity_id {
                e.push(("targetEntityId", json!(t)));
            }
            condition_obj(e)
        }
        Condition::ResidencyDuration { operator, months } => condition_obj(vec![
            ("conditionType", json!("ResidencyDuration")),
            ("operator", json!(op_name(*operator))),
            ("months", json!(months)),
        ]),
        Condition::Duration {
            operator,
            value,
            unit,
        } => condition_obj(vec![
            ("conditionType", json!("Duration")),
            ("operator", json!(op_name(*operator))),
            ("value", json!(value)),
            ("unit", json!(duration_unit_name(*unit))),
        ]),
        Condition::Percentage {
            operator,
            value,
            context,
        } => condition_obj(vec![
            ("conditionType", json!("Percentage")),
            ("operator", json!(op_name(*operator))),
            ("value", json!(value)),
            ("context", json!(context)),
        ]),
        Condition::SetMembership {
            attribute,
            values,
            negated,
        } => condition_obj(vec![
            ("conditionType", json!("SetMembership")),
            ("attribute", json!(attribute)),
            ("values", json!(values)),
            ("negated", json!(negated)),
        ]),
        Condition::Pattern {
            attribute,
            pattern,
            negated,
        } => condition_obj(vec![
            ("conditionType", json!("Pattern")),
            ("attribute", json!(attribute)),
            ("pattern", json!(pattern)),
            ("negated", json!(negated)),
        ]),
        Condition::Calculation {
            formula,
            operator,
            value,
        } => condition_obj(vec![
            ("conditionType", json!("Calculation")),
            ("formula", json!(formula)),
            ("operator", json!(op_name(*operator))),
            ("value", num(*value, "Calculation value")?),
        ]),
        Condition::Threshold {
            attributes,
            operator,
            value,
        } => {
            let mut items = Vec::with_capacity(attributes.len());
            for (name, m) in attributes {
                items.push(json!({
                    "legalis:attribute": name,
                    "legalis:multiplier": num(*m, "Threshold multiplier")?,
                }));
            }
            condition_obj(vec![
                ("conditionType", json!("Threshold")),
                ("attributes", Value::Array(items)),
                ("operator", json!(op_name(*operator))),
                ("value", num(*value, "Threshold value")?),
            ])
        }
        Condition::Fuzzy {
            attribute,
            membership_points,
            min_membership,
        } => {
            let mut items = Vec::with_capacity(membership_points.len());
            for (x, y) in membership_points {
                items.push(json!({
                    "legalis:x": num(*x, "Fuzzy point")?,
                    "legalis:degree": num(*y, "Fuzzy degree")?,
                }));
            }
            condition_obj(vec![
                ("conditionType", json!("Fuzzy")),
                ("attribute", json!(attribute)),
                ("membershipPoints", Value::Array(items)),
                ("minMembership", num(*min_membership, "Fuzzy minimum")?),
            ])
        }
        Condition::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        } => condition_obj(vec![
            ("conditionType", json!("Temporal")),
            ("baseValue", num(*base_value, "Temporal base value")?),
            ("referenceTime", json!(reference_time)),
            ("rate", num(*rate, "Temporal rate")?),
            ("operator", json!(op_name(*operator))),
            ("targetValue", num(*target_value, "Temporal target value")?),
        ]),
        Condition::Custom { description } => condition_obj(vec![
            ("conditionType", json!("Custom")),
            ("description", json!(description)),
        ]),
        Condition::Composite { .. }
        | Condition::Probabilistic { .. }
        | Condition::And(..)
        | Condition::Or(..)
        | Condition::Not(..) => {
            return Err(FormatError::InvalidValue(
                "a compound condition outside the compound writer".to_string(),
            ));
        }
    };
    Ok(v)
}

fn temporal_to_value(t: &TemporalValidity) -> Value {
    let mut map = Map::new();
    if let Some(d) = t.effective_date {
        map.insert("legalis:effectiveDate".into(), json!(d.to_string()));
    }
    if let Some(d) = t.expiry_date {
        map.insert("legalis:expiryDate".into(), json!(d.to_string()));
    }
    if let Some(ts) = t.enacted_at {
        map.insert("legalis:enactedAt".into(), json!(format_timestamp(&ts)));
    }
    if let Some(ts) = t.amended_at {
        map.insert("legalis:amendedAt".into(), json!(format_timestamp(&ts)));
    }
    Value::Object(map)
}

/// Writes a statute as a version-2 JSON-LD value.
pub(crate) fn statute_to_value(statute: &Statute) -> Result<Value, FormatError> {
    let mut params = Map::new();
    let mut keys: Vec<&String> = statute.effect.parameters.keys().collect();
    keys.sort();
    for k in keys {
        if let Some(v) = statute.effect.parameters.get(k) {
            params.insert(k.clone(), json!(v));
        }
    }
    let mut obj = json!({
        "@context": {
            "@vocab": "http://schema.org/",
            "legalis": "http://legalis.org/vocab#",
            "statute": "legalis:Statute",
            "effect": "legalis:Effect",
            "condition": "legalis:Condition",
            "exception": "legalis:Exception"
        },
        "@type": "statute",
        VERSION_KEY: JSON_LD_FORMAT_VERSION,
        "legalis:id": statute.id,
        "legalis:title": statute.title,
        "legalis:version": statute.version,
        "legalis:effect": {
            "@type": "effect",
            "legalis:effectType": effect_type_name(&statute.effect.effect_type),
            "legalis:description": statute.effect.description,
            "legalis:parameters": Value::Object(params),
        },
        "legalis:temporalValidity": temporal_to_value(&statute.temporal_validity),
    });
    let Some(map) = obj.as_object_mut() else {
        return Err(FormatError::JsonError("statute is not an object".into()));
    };
    if !statute.preconditions.is_empty() {
        let mut conds = Vec::with_capacity(statute.preconditions.len());
        for c in &statute.preconditions {
            conds.push(condition_to_value(c, 3)?);
        }
        map.insert("legalis:preconditions".into(), Value::Array(conds));
    }
    if let Some(d) = &statute.discretion_logic {
        map.insert("legalis:discretion".into(), json!(d));
    }
    if let Some(j) = &statute.jurisdiction {
        map.insert("legalis:jurisdiction".into(), json!(j));
    }
    if !statute.derives_from.is_empty() {
        map.insert("legalis:derivesFrom".into(), json!(statute.derives_from));
    }
    if !statute.applies_to.is_empty() {
        map.insert("legalis:appliesTo".into(), json!(statute.applies_to));
    }
    if !statute.exceptions.is_empty() {
        let mut items = Vec::with_capacity(statute.exceptions.len());
        for x in &statute.exceptions {
            items.push(json!({
                "@type": "exception",
                "legalis:id": x.id,
                "legalis:description": x.description,
                "legalis:condition": condition_to_value(&x.condition, 4)?,
            }));
        }
        map.insert("legalis:exceptions".into(), Value::Array(items));
    }
    Ok(obj)
}

// ---------------------------------------------------------------------------
// Reading (versions 1 and 2)
// ---------------------------------------------------------------------------

/// Strict access to the members of one JSON object: every member must be
/// consumed, or [`Fields::finish`] reports it.
struct Fields<'a> {
    what: &'static str,
    map: &'a Map<String, Value>,
    used: Vec<&'a str>,
}

impl<'a> Fields<'a> {
    fn new(value: &'a Value, what: &'static str, expected_type: &str) -> Result<Self, FormatError> {
        let map = value
            .as_object()
            .ok_or_else(|| FormatError::InvalidValue(format!("{what}: expected an object")))?;
        let mut f = Self {
            what,
            map,
            used: Vec::new(),
        };
        if let Some(t) = f.opt("@type")? {
            let t = t
                .as_str()
                .ok_or_else(|| FormatError::InvalidValue(format!("{what}: @type is not text")))?;
            if t != expected_type {
                return Err(FormatError::InvalidValue(format!(
                    "{what}: @type is {t:?}, expected {expected_type:?}"
                )));
            }
        }
        Ok(f)
    }

    fn opt(&mut self, key: &str) -> Result<Option<&'a Value>, FormatError> {
        match self.map.get_key_value(key) {
            Some((k, v)) => {
                self.used.push(k.as_str());
                Ok(Some(v))
            }
            None => Ok(None),
        }
    }

    fn req(&mut self, key: &str) -> Result<&'a Value, FormatError> {
        self.opt(key)?
            .ok_or_else(|| FormatError::MissingField(format!("{}: {key}", self.what)))
    }

    fn bad(&self, key: &str, expected: &str) -> FormatError {
        FormatError::InvalidValue(format!("{}: {key} must be {expected}", self.what))
    }

    fn req_str(&mut self, key: &str) -> Result<&'a str, FormatError> {
        let v = self.req(key)?;
        v.as_str().ok_or_else(|| self.bad(key, "text"))
    }

    fn opt_str(&mut self, key: &str) -> Result<Option<&'a str>, FormatError> {
        match self.opt(key)? {
            None => Ok(None),
            Some(v) => v.as_str().map(Some).ok_or_else(|| self.bad(key, "text")),
        }
    }

    fn req_u64(&mut self, key: &str) -> Result<u64, FormatError> {
        let v = self.req(key)?;
        v.as_u64()
            .ok_or_else(|| self.bad(key, "a non-negative integer"))
    }

    fn req_u32(&mut self, key: &str) -> Result<u32, FormatError> {
        let v = self.req_u64(key)?;
        u32::try_from(v).map_err(|_| self.bad(key, "an integer below 2^32"))
    }

    fn req_i64(&mut self, key: &str) -> Result<i64, FormatError> {
        let v = self.req(key)?;
        v.as_i64().ok_or_else(|| self.bad(key, "a 64-bit integer"))
    }

    fn req_f64(&mut self, key: &str) -> Result<f64, FormatError> {
        let v = self.req(key)?;
        v.as_f64().ok_or_else(|| self.bad(key, "a number"))
    }

    fn req_bool(&mut self, key: &str) -> Result<bool, FormatError> {
        let v = self.req(key)?;
        v.as_bool().ok_or_else(|| self.bad(key, "true or false"))
    }

    fn req_array(&mut self, key: &str) -> Result<&'a Vec<Value>, FormatError> {
        let v = self.req(key)?;
        v.as_array().ok_or_else(|| self.bad(key, "an array"))
    }

    fn opt_array(&mut self, key: &str) -> Result<Option<&'a Vec<Value>>, FormatError> {
        match self.opt(key)? {
            None => Ok(None),
            Some(v) => v
                .as_array()
                .map(Some)
                .ok_or_else(|| self.bad(key, "an array")),
        }
    }

    fn finish(self) -> Result<(), FormatError> {
        for key in self.map.keys() {
            if !self.used.contains(&key.as_str()) {
                return Err(FormatError::InvalidValue(format!(
                    "{}: unknown member {key:?}",
                    self.what
                )));
            }
        }
        Ok(())
    }
}

fn strings(values: &[Value], what: &str) -> Result<Vec<String>, FormatError> {
    values
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .ok_or_else(|| FormatError::InvalidValue(format!("{what}: expected text")))
        })
        .collect()
}

fn read_condition(value: &Value, version: u64) -> Result<Condition, FormatError> {
    let mut f = Fields::new(value, "condition", "condition")?;
    let kind = f.req_str("legalis:conditionType")?;
    let c = match (version, kind) {
        (_, "Age") => Condition::Age {
            operator: parse_op(f.req_str("legalis:operator")?)?,
            value: f.req_u32("legalis:value")?,
        },
        (_, "Income") => Condition::Income {
            operator: parse_op(f.req_str("legalis:operator")?)?,
            value: f.req_u64("legalis:value")?,
        },
        (_, "And") => Condition::And(
            Box::new(read_condition(f.req("legalis:left")?, version)?),
            Box::new(read_condition(f.req("legalis:right")?, version)?),
        ),
        (_, "Or") => Condition::Or(
            Box::new(read_condition(f.req("legalis:left")?, version)?),
            Box::new(read_condition(f.req("legalis:right")?, version)?),
        ),
        (_, "Not") => Condition::Not(Box::new(read_condition(f.req("legalis:inner")?, version)?)),
        (_, "Custom") => Condition::Custom {
            description: f.req_str("legalis:description")?.to_string(),
        },
        (1, other) => {
            return Err(FormatError::InvalidValue(format!(
                "condition type {other:?} does not occur in format version 1"
            )));
        }
        (_, "HasAttribute") => Condition::HasAttribute {
            key: f.req_str("legalis:key")?.to_string(),
        },
        (_, "AttributeEquals") => Condition::AttributeEquals {
            key: f.req_str("legalis:key")?.to_string(),
            value: f.req_str("legalis:value")?.to_string(),
        },
        (_, "DateRange") => Condition::DateRange {
            start: f
                .opt_str("legalis:start")?
                .map(|s| parse_date(s, "DateRange start"))
                .transpose()?,
            end: f
                .opt_str("legalis:end")?
                .map(|s| parse_date(s, "DateRange end"))
                .transpose()?,
        },
        (_, "Geographic") => Condition::Geographic {
            region_type: parse_region(f.req_str("legalis:regionType")?)?,
            region_id: f.req_str("legalis:regionId")?.to_string(),
        },
        (_, "EntityRelationship") => Condition::EntityRelationship {
            relationship_type: parse_relationship(f.req_str("legalis:relationshipType")?)?,
            target_entity_id: f.opt_str("legalis:targetEntityId")?.map(str::to_string),
        },
        (_, "ResidencyDuration") => Condition::ResidencyDuration {
            operator: parse_op(f.req_str("legalis:operator")?)?,
            months: f.req_u32("legalis:months")?,
        },
        (_, "Duration") => Condition::Duration {
            operator: parse_op(f.req_str("legalis:operator")?)?,
            value: f.req_u32("legalis:value")?,
            unit: parse_duration_unit(f.req_str("legalis:unit")?)?,
        },
        (_, "Percentage") => Condition::Percentage {
            operator: parse_op(f.req_str("legalis:operator")?)?,
            value: f.req_u32("legalis:value")?,
            context: f.req_str("legalis:context")?.to_string(),
        },
        (_, "SetMembership") => Condition::SetMembership {
            attribute: f.req_str("legalis:attribute")?.to_string(),
            values: strings(f.req_array("legalis:values")?, "SetMembership values")?,
            negated: f.req_bool("legalis:negated")?,
        },
        (_, "Pattern") => Condition::Pattern {
            attribute: f.req_str("legalis:attribute")?.to_string(),
            pattern: f.req_str("legalis:pattern")?.to_string(),
            negated: f.req_bool("legalis:negated")?,
        },
        (_, "Calculation") => Condition::Calculation {
            formula: f.req_str("legalis:formula")?.to_string(),
            operator: parse_op(f.req_str("legalis:operator")?)?,
            value: f.req_f64("legalis:value")?,
        },
        (_, "Composite") => {
            let items = f.req_array("legalis:conditions")?;
            let mut conditions = Vec::with_capacity(items.len());
            for item in items {
                let mut g = Fields::new(item, "weighted condition", "weightedCondition")?;
                let w = g.req_f64("legalis:weight")?;
                let c = read_condition(g.req("legalis:condition")?, version)?;
                g.finish()?;
                conditions.push((w, Box::new(c)));
            }
            Condition::Composite {
                conditions,
                threshold: f.req_f64("legalis:threshold")?,
            }
        }
        (_, "Threshold") => {
            let items = f.req_array("legalis:attributes")?;
            let mut attributes = Vec::with_capacity(items.len());
            for item in items {
                let mut g = Fields::new(item, "threshold term", "thresholdTerm")?;
                let name = g.req_str("legalis:attribute")?.to_string();
                let m = g.req_f64("legalis:multiplier")?;
                g.finish()?;
                attributes.push((name, m));
            }
            Condition::Threshold {
                attributes,
                operator: parse_op(f.req_str("legalis:operator")?)?,
                value: f.req_f64("legalis:value")?,
            }
        }
        (_, "Fuzzy") => {
            let items = f.req_array("legalis:membershipPoints")?;
            let mut points = Vec::with_capacity(items.len());
            for item in items {
                let mut g = Fields::new(item, "membership point", "membershipPoint")?;
                let x = g.req_f64("legalis:x")?;
                let y = g.req_f64("legalis:degree")?;
                g.finish()?;
                points.push((x, y));
            }
            Condition::Fuzzy {
                attribute: f.req_str("legalis:attribute")?.to_string(),
                membership_points: points,
                min_membership: f.req_f64("legalis:minMembership")?,
            }
        }
        (_, "Probabilistic") => Condition::Probabilistic {
            condition: Box::new(read_condition(f.req("legalis:condition")?, version)?),
            probability: f.req_f64("legalis:probability")?,
            threshold: f.req_f64("legalis:threshold")?,
        },
        (_, "Temporal") => Condition::Temporal {
            base_value: f.req_f64("legalis:baseValue")?,
            reference_time: f.req_i64("legalis:referenceTime")?,
            rate: f.req_f64("legalis:rate")?,
            operator: parse_op(f.req_str("legalis:operator")?)?,
            target_value: f.req_f64("legalis:targetValue")?,
        },
        (_, other) => {
            return Err(FormatError::InvalidValue(format!(
                "unknown condition type {other:?}"
            )));
        }
    };
    f.finish()?;
    Ok(c)
}

fn read_temporal(value: &Value) -> Result<TemporalValidity, FormatError> {
    let mut f = Fields::new(value, "temporal validity", "temporalValidity")?;
    let t = TemporalValidity {
        effective_date: f
            .opt_str("legalis:effectiveDate")?
            .map(|s| parse_date(s, "effectiveDate"))
            .transpose()?,
        expiry_date: f
            .opt_str("legalis:expiryDate")?
            .map(|s| parse_date(s, "expiryDate"))
            .transpose()?,
        enacted_at: f
            .opt_str("legalis:enactedAt")?
            .map(|s| parse_timestamp(s, "enactedAt"))
            .transpose()?,
        amended_at: f
            .opt_str("legalis:amendedAt")?
            .map(|s| parse_timestamp(s, "amendedAt"))
            .transpose()?,
    };
    f.finish()?;
    Ok(t)
}

fn read_effect(value: &Value, version: u64) -> Result<Effect, FormatError> {
    let mut f = Fields::new(value, "effect", "effect")?;
    let effect_type = parse_effect_type(f.req_str("legalis:effectType")?)?;
    let description = f.req_str("legalis:description")?.to_string();
    let mut effect = Effect::new(effect_type, description);
    if version >= 2
        && let Some(params) = f.opt("legalis:parameters")?
    {
        let map = params.as_object().ok_or_else(|| {
            FormatError::InvalidValue("effect parameters: expected an object".into())
        })?;
        for (k, v) in map {
            let v = v.as_str().ok_or_else(|| {
                FormatError::InvalidValue(format!("effect parameter {k:?}: expected text"))
            })?;
            effect.parameters.insert(k.clone(), v.to_string());
        }
    }
    f.finish()?;
    Ok(effect)
}

fn read_exception(value: &Value, version: u64) -> Result<StatuteException, FormatError> {
    let mut f = Fields::new(value, "exception", "exception")?;
    let x = StatuteException {
        id: f.req_str("legalis:id")?.to_string(),
        description: f.req_str("legalis:description")?.to_string(),
        condition: read_condition(f.req("legalis:condition")?, version)?,
    };
    f.finish()?;
    Ok(x)
}

/// Reads a statute from a parsed JSON-LD value of format version 1 or 2.
pub(crate) fn statute_from_value(value: &Value) -> Result<Statute, FormatError> {
    statute_from_value_versioned(value).map(|(statute, _)| statute)
}

/// As [`statute_from_value`], also returning the format version of the
/// document (1 or 2).
pub(crate) fn statute_from_value_versioned(value: &Value) -> Result<(Statute, u64), FormatError> {
    let mut f = Fields::new(value, "statute", "statute")?;
    let version = match f.opt(VERSION_KEY)? {
        None => 1,
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                FormatError::InvalidValue(format!("{VERSION_KEY} must be a positive integer"))
            })?;
            if n == 2 {
                n
            } else {
                return Err(FormatError::UnsupportedVersion(format!(
                    "JSON-LD format version {n} (this release reads 1 and 2)"
                )));
            }
        }
    };
    // The context only names vocabulary; it carries no statute content.
    let _ = f.opt("@context")?;
    let _ = f.opt("@id")?;

    let id = f.req_str("legalis:id")?.to_string();
    let title = f.req_str("legalis:title")?.to_string();
    let effect = read_effect(f.req("legalis:effect")?, version)?;
    let mut statute = Statute::new(id, title, effect);

    statute.version = match f.opt("legalis:version")? {
        Some(v) => {
            let n = v.as_u64().ok_or_else(|| {
                FormatError::InvalidValue("legalis:version must be an integer".into())
            })?;
            u32::try_from(n)
                .map_err(|_| FormatError::InvalidValue("legalis:version exceeds 2^32".into()))?
        }
        // Version 1 omitted the member exactly when the version was 0.
        None if version == 1 => 0,
        None => return Err(FormatError::MissingField("legalis:version".into())),
    };
    if let Some(items) = f.opt_array("legalis:preconditions")? {
        for item in items {
            statute.preconditions.push(read_condition(item, version)?);
        }
    }
    statute.discretion_logic = f.opt_str("legalis:discretion")?.map(str::to_string);
    statute.jurisdiction = f.opt_str("legalis:jurisdiction")?.map(str::to_string);
    if let Some(t) = f.opt("legalis:temporalValidity")? {
        statute.temporal_validity = read_temporal(t)?;
    }
    if version >= 2 {
        if let Some(items) = f.opt_array("legalis:derivesFrom")? {
            statute.derives_from = strings(items, "legalis:derivesFrom")?;
        }
        if let Some(items) = f.opt_array("legalis:appliesTo")? {
            statute.applies_to = strings(items, "legalis:appliesTo")?;
        }
        if let Some(items) = f.opt_array("legalis:exceptions")? {
            for item in items {
                statute.exceptions.push(read_exception(item, version)?);
            }
        }
    }
    f.finish()?;
    Ok((statute, version))
}
