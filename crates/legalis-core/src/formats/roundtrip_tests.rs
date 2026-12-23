//! Round trips of every statute field through JSON-LD and XML, the read
//! path of documents written by 0.1.6, and hostile input.

use super::*;
use crate::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType, RelationshipType,
    StatuteException, TemporalValidity,
};
use chrono::{DateTime, NaiveDate, Utc};
use proptest::prelude::*;

// ---------------------------------------------------------------------------
// Generators
// ---------------------------------------------------------------------------

fn xml_char() -> impl Strategy<Value = char> {
    prop_oneof![
        8 => any::<char>().prop_filter("XML 1.0 character", |c| {
            matches!(c, '\t' | '\n' | '\r')
                || ('\u{20}'..='\u{D7FF}').contains(c)
                || ('\u{E000}'..='\u{FFFD}').contains(c)
                || *c >= '\u{10000}'
        }),
        1 => prop::sample::select(vec!['&', '<', '>', '"', '\'', ' ', '\n', '\r', '\t', ';', '#']),
    ]
}

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(xml_char(), 0..10).prop_map(|v| v.into_iter().collect())
}

fn num() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<f64>().prop_filter("finite", |x| x.is_finite()),
        Just(0.0),
        Just(-0.0),
        Just(0.1),
        Just(1e300),
        Just(5e-324),
    ]
}

fn op() -> impl Strategy<Value = ComparisonOp> {
    prop::sample::select(vec![
        ComparisonOp::Equal,
        ComparisonOp::NotEqual,
        ComparisonOp::GreaterThan,
        ComparisonOp::GreaterOrEqual,
        ComparisonOp::LessThan,
        ComparisonOp::LessOrEqual,
    ])
}

fn date() -> impl Strategy<Value = NaiveDate> {
    (-700_000i32..1_000_000)
        .prop_map(|d| NaiveDate::from_num_days_from_ce_opt(d).unwrap_or(NaiveDate::MIN))
}

fn timestamp() -> impl Strategy<Value = DateTime<Utc>> {
    (-60_000_000_000i64..200_000_000_000, 0u32..1_000_000_000).prop_map(|(s, n)| {
        DateTime::<Utc>::from_timestamp(s, n).unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    })
}

fn leaf_condition() -> impl Strategy<Value = Condition> {
    prop_oneof![
        (op(), any::<u32>()).prop_map(|(operator, value)| Condition::Age { operator, value }),
        (op(), any::<u64>()).prop_map(|(operator, value)| Condition::Income { operator, value }),
        text().prop_map(|key| Condition::HasAttribute { key }),
        (text(), text()).prop_map(|(key, value)| Condition::AttributeEquals { key, value }),
        (prop::option::of(date()), prop::option::of(date()))
            .prop_map(|(start, end)| Condition::DateRange { start, end }),
        (
            prop::sample::select(vec![
                RegionType::Country,
                RegionType::State,
                RegionType::City,
                RegionType::District,
                RegionType::PostalCode,
                RegionType::Custom,
            ]),
            text()
        )
            .prop_map(|(region_type, region_id)| Condition::Geographic {
                region_type,
                region_id
            }),
        (
            prop::sample::select(vec![
                RelationshipType::ParentChild,
                RelationshipType::Spouse,
                RelationshipType::Employment,
                RelationshipType::Guardian,
                RelationshipType::BusinessOwner,
                RelationshipType::Contractual,
            ]),
            prop::option::of(text())
        )
            .prop_map(|(relationship_type, target_entity_id)| {
                Condition::EntityRelationship {
                    relationship_type,
                    target_entity_id,
                }
            }),
        (op(), any::<u32>())
            .prop_map(|(operator, months)| Condition::ResidencyDuration { operator, months }),
        (
            op(),
            any::<u32>(),
            prop::sample::select(vec![
                DurationUnit::Days,
                DurationUnit::Weeks,
                DurationUnit::Months,
                DurationUnit::Years,
            ])
        )
            .prop_map(|(operator, value, unit)| Condition::Duration {
                operator,
                value,
                unit
            }),
        (op(), any::<u32>(), text()).prop_map(|(operator, value, context)| {
            Condition::Percentage {
                operator,
                value,
                context,
            }
        }),
        (text(), prop::collection::vec(text(), 0..4), any::<bool>()).prop_map(
            |(attribute, values, negated)| Condition::SetMembership {
                attribute,
                values,
                negated
            }
        ),
        (text(), text(), any::<bool>()).prop_map(|(attribute, pattern, negated)| {
            Condition::Pattern {
                attribute,
                pattern,
                negated,
            }
        }),
        (text(), op(), num()).prop_map(|(formula, operator, value)| Condition::Calculation {
            formula,
            operator,
            value
        }),
        (prop::collection::vec((text(), num()), 0..3), op(), num()).prop_map(
            |(attributes, operator, value)| Condition::Threshold {
                attributes,
                operator,
                value
            }
        ),
        (text(), prop::collection::vec((num(), num()), 0..4), num()).prop_map(
            |(attribute, membership_points, min_membership)| Condition::Fuzzy {
                attribute,
                membership_points,
                min_membership
            }
        ),
        (num(), any::<i64>(), num(), op(), num()).prop_map(
            |(base_value, reference_time, rate, operator, target_value)| Condition::Temporal {
                base_value,
                reference_time,
                rate,
                operator,
                target_value
            }
        ),
        text().prop_map(|description| Condition::Custom { description }),
    ]
}

fn condition() -> impl Strategy<Value = Condition> {
    leaf_condition().prop_recursive(4, 24, 3, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone())
                .prop_map(|(l, r)| Condition::And(Box::new(l), Box::new(r))),
            (inner.clone(), inner.clone())
                .prop_map(|(l, r)| Condition::Or(Box::new(l), Box::new(r))),
            inner.clone().prop_map(|c| Condition::Not(Box::new(c))),
            (prop::collection::vec((num(), inner.clone()), 0..3), num()).prop_map(
                |(items, threshold)| Condition::Composite {
                    conditions: items.into_iter().map(|(w, c)| (w, Box::new(c))).collect(),
                    threshold,
                }
            ),
            (inner, num(), num()).prop_map(|(c, probability, threshold)| {
                Condition::Probabilistic {
                    condition: Box::new(c),
                    probability,
                    threshold,
                }
            }),
        ]
    })
}

fn effect() -> impl Strategy<Value = Effect> {
    (
        prop::sample::select(vec![
            EffectType::Grant,
            EffectType::Revoke,
            EffectType::Obligation,
            EffectType::Prohibition,
            EffectType::MonetaryTransfer,
            EffectType::StatusChange,
            EffectType::Custom,
        ]),
        text(),
        prop::collection::hash_map(text(), text(), 0..4),
    )
        .prop_map(|(effect_type, description, parameters)| Effect {
            effect_type,
            description,
            parameters,
        })
}

pub(crate) fn statute() -> impl Strategy<Value = Statute> {
    (
        (
            text(),
            text(),
            effect(),
            prop::collection::vec(condition(), 0..3),
        ),
        (
            prop::option::of(text()),
            prop::option::of(date()),
            prop::option::of(date()),
            prop::option::of(timestamp()),
            prop::option::of(timestamp()),
        ),
        (
            any::<u32>(),
            prop::option::of(text()),
            prop::collection::vec(text(), 0..3),
            prop::collection::vec(text(), 0..3),
            prop::collection::vec((text(), text(), condition()), 0..2),
        ),
    )
        .prop_map(
            |(
                (id, title, effect, preconditions),
                (discretion, eff, exp, enacted, amended),
                (version, jurisdiction, derives_from, applies_to, exceptions),
            )| {
                let mut s = Statute::new(id, title, effect);
                s.preconditions = preconditions;
                s.discretion_logic = discretion;
                s.temporal_validity = TemporalValidity {
                    effective_date: eff,
                    expiry_date: exp,
                    enacted_at: enacted,
                    amended_at: amended,
                };
                s.version = version;
                s.jurisdiction = jurisdiction;
                s.derives_from = derives_from;
                s.applies_to = applies_to;
                s.exceptions = exceptions
                    .into_iter()
                    .map(|(id, description, condition)| StatuteException {
                        id,
                        description,
                        condition,
                    })
                    .collect();
                s
            },
        )
}

pub(crate) fn assert_same(a: &Statute, b: &Statute) {
    assert_eq!(a.id, b.id);
    assert_eq!(a.title, b.title);
    assert_eq!(a.effect, b.effect);
    assert_eq!(a.preconditions, b.preconditions);
    assert_eq!(a.discretion_logic, b.discretion_logic);
    assert_eq!(a.temporal_validity, b.temporal_validity);
    assert_eq!(a.version, b.version);
    assert_eq!(a.jurisdiction, b.jurisdiction);
    assert_eq!(a.derives_from, b.derives_from);
    assert_eq!(a.applies_to, b.applies_to);
    assert_eq!(a.exceptions, b.exceptions);
    // Same content, same canonical digest.
    assert_eq!(
        crate::digest::statute_digest(a).ok(),
        crate::digest::statute_digest(b).ok()
    );
}

/// Applies small edits to a valid document (at character boundaries).
fn mutate(doc: &str, edits: &[(usize, u8, char)]) -> String {
    let mut chars: Vec<char> = doc.chars().collect();
    for &(pos, kind, ch) in edits {
        if chars.is_empty() {
            chars.push(ch);
            continue;
        }
        let i = pos % chars.len();
        match kind % 4 {
            0 => chars[i] = ch,
            1 => {
                chars.remove(i);
            }
            2 => chars.insert(i, ch),
            _ => chars.truncate(i),
        }
    }
    chars.into_iter().collect()
}

fn edit_char() -> impl Strategy<Value = char> {
    prop::sample::select(vec![
        '<', '>', '/', '"', '\'', '&', ';', '{', '}', '[', ']', ',', ':', '0', '9', '-', 'e', '.',
        'a', ' ', '\n', '\u{0}', '\u{FFFF}', '#',
    ])
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    #[test]
    fn xml_round_trip(s in statute()) {
        let xml = XmlConverter::to_xml(&s).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let back = XmlConverter::from_xml(&xml).map_err(|e| TestCaseError::fail(format!("{e}\n{xml}")))?;
        assert_same(&s, &back);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn json_ld_round_trip(s in statute()) {
        let doc = JsonLdConverter::to_json_ld(&s).map_err(|e| TestCaseError::fail(e.to_string()))?;
        let back = JsonLdConverter::from_json_ld(&doc).map_err(|e| TestCaseError::fail(format!("{e}\n{doc}")))?;
        assert_same(&s, &back);
    }

    #[test]
    fn mutated_xml_never_panics(
        s in statute(),
        edits in prop::collection::vec((any::<usize>(), any::<u8>(), edit_char()), 1..6),
    ) {
        if let Ok(xml) = XmlConverter::to_xml(&s) {
            let _ = XmlConverter::from_xml(&mutate(&xml, &edits));
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn mutated_json_ld_never_panics(
        s in statute(),
        edits in prop::collection::vec((any::<usize>(), any::<u8>(), edit_char()), 1..6),
    ) {
        if let Ok(doc) = JsonLdConverter::to_json_ld(&s) {
            let _ = JsonLdConverter::from_json_ld(&mutate(&doc, &edits));
        }
    }

    #[test]
    fn arbitrary_text_never_panics(input in "\\PC{0,200}") {
        let _ = XmlConverter::from_xml(&input);
        #[cfg(feature = "serde")]
        let _ = JsonLdConverter::from_json_ld(&input);
    }
}

// ---------------------------------------------------------------------------
// Documents written by 0.1.6 (no format marker)
// ---------------------------------------------------------------------------

/// What 0.1.6 `JsonLdConverter::to_json_ld` wrote for a statute with an
/// income limit, a negated age limit and a residency condition.
pub(crate) const JSON_LD_V016: &str = r#"{
  "@context": {
    "@vocab": "http://schema.org/",
    "legalis": "http://legalis.org/vocab#",
    "statute": "legalis:Statute",
    "effect": "legalis:Effect",
    "condition": "legalis:Condition"
  },
  "@type": "statute",
  "legalis:id": "tax-credit-2025",
  "legalis:title": "Low Income Tax Credit",
  "legalis:effect": {
    "@type": "effect",
    "legalis:effectType": "Grant",
    "legalis:description": "Tax credit of $1000"
  },
  "legalis:preconditions": [
    {
      "@type": "condition",
      "legalis:conditionType": "Income",
      "legalis:operator": "LessThan",
      "legalis:value": 50000
    },
    {
      "@type": "condition",
      "legalis:conditionType": "Not",
      "legalis:inner": {
        "@type": "condition",
        "legalis:conditionType": "Age",
        "legalis:operator": "LessThan",
        "legalis:value": 18
      }
    },
    {
      "@type": "condition",
      "legalis:conditionType": "Custom",
      "legalis:description": "residency >= 12 months"
    }
  ],
  "legalis:discretion": "Officer decides",
  "legalis:jurisdiction": "US",
  "legalis:version": 1,
  "legalis:temporalValidity": {
    "legalis:effectiveDate": "2025-01-01",
    "legalis:enactedAt": "2024-06-01T00:00:00+00:00"
  }
}"#;

/// What 0.1.6 `XmlConverter::to_xml` wrote for a similar statute.
pub(crate) const XML_V016: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<statute jurisdiction="US" version="1">
  <id>tax-credit-2025</id>
  <title>Low Income Tax Credit</title>
  <effect>
    <type>Grant</type>
    <description>Tax credit of $1000</description>
    <parameters>
      <parameter name="amount">1000</parameter>
    </parameters>
  </effect>
  <preconditions>
    <condition type="Income" operator="LessThan" value="50000"/>
    <condition type="Custom">NOT (age &lt; 18)</condition>
  </preconditions>
  <discretion>Officer &amp; judge</discretion>
  <temporalValidity>
    <effectiveDate>2025-01-01</effectiveDate>
    <enactedAt>2024-06-01T00:00:00+00:00</enactedAt>
  </temporalValidity>
</statute>"#;

#[cfg(feature = "serde")]
#[test]
fn json_ld_written_by_0_1_6_keeps_its_conditions() {
    // 0.1.6 read this document as a statute without preconditions.
    let s = JsonLdConverter::from_json_ld(JSON_LD_V016).unwrap();
    assert_eq!(
        s.preconditions,
        vec![
            Condition::income(ComparisonOp::LessThan, 50000),
            Condition::age(ComparisonOp::LessThan, 18).not(),
            Condition::custom("residency >= 12 months"),
        ]
    );
    assert_eq!(s.version, 1);
    assert_eq!(s.jurisdiction.as_deref(), Some("US"));
    assert_eq!(s.discretion_logic.as_deref(), Some("Officer decides"));
    assert_eq!(
        s.temporal_validity.effective_date,
        NaiveDate::from_ymd_opt(2025, 1, 1)
    );
    assert!(s.temporal_validity.enacted_at.is_some());
}

#[cfg(feature = "serde")]
#[test]
fn json_ld_0_1_6_without_version_was_version_zero() {
    let doc = JSON_LD_V016.replace("  \"legalis:version\": 1,\n", "");
    assert_eq!(JsonLdConverter::from_json_ld(&doc).unwrap().version, 0);
}

#[test]
fn xml_written_by_0_1_6_keeps_its_conditions() {
    // 0.1.6 read this document as a statute without preconditions.
    let s = XmlConverter::from_xml(XML_V016).unwrap();
    assert_eq!(
        s.preconditions,
        vec![
            Condition::income(ComparisonOp::LessThan, 50000),
            Condition::custom("NOT (age < 18)"),
        ]
    );
    assert_eq!(
        s.effect.parameters.get("amount").map(String::as_str),
        Some("1000")
    );
    assert_eq!(s.discretion_logic.as_deref(), Some("Officer & judge"));
    assert_eq!(
        s.temporal_validity.effective_date,
        NaiveDate::from_ymd_opt(2025, 1, 1)
    );
    assert!(s.temporal_validity.enacted_at.is_some());
}

// ---------------------------------------------------------------------------
// Errors instead of silent loss
// ---------------------------------------------------------------------------

fn with_condition(c: Condition) -> Statute {
    Statute::new("s", "S", Effect::grant("x")).with_precondition(c)
}

#[test]
fn non_finite_numbers_are_refused_by_both_writers() {
    let s = with_condition(Condition::calculation("x", ComparisonOp::Equal, f64::NAN));
    assert!(matches!(
        XmlConverter::to_xml(&s),
        Err(FormatError::InvalidValue(_))
    ));
    #[cfg(feature = "serde")]
    assert!(matches!(
        JsonLdConverter::to_json_ld(&s),
        Err(FormatError::InvalidValue(_))
    ));
}

#[test]
fn characters_xml_cannot_carry_are_refused() {
    let s = Statute::new("s\u{1}", "S", Effect::grant("x"));
    assert!(matches!(
        XmlConverter::to_xml(&s),
        Err(FormatError::InvalidValue(_))
    ));
}

#[test]
fn unknown_xml_content_is_an_error() {
    let xml = XmlConverter::to_xml(&with_condition(Condition::has_attribute("a"))).unwrap();
    let extra_element = xml.replace("<id>", "<future>x</future>\n  <id>");
    assert!(XmlConverter::from_xml(&extra_element).is_err());
    let extra_attr = xml.replace(
        "type=\"HasAttribute\"",
        "type=\"HasAttribute\" weight=\"2\"",
    );
    assert!(XmlConverter::from_xml(&extra_attr).is_err());
    let unknown_type = xml.replace("HasAttribute", "QuantumEntangled");
    assert!(XmlConverter::from_xml(&unknown_type).is_err());
    let newer = xml.replace("format-version=\"2\"", "format-version=\"3\"");
    assert!(matches!(
        XmlConverter::from_xml(&newer),
        Err(FormatError::UnsupportedVersion(_))
    ));
}

#[cfg(feature = "serde")]
#[test]
fn unknown_json_ld_content_is_an_error() {
    let doc = JsonLdConverter::to_json_ld(&with_condition(Condition::has_attribute("a"))).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&doc).unwrap();
    v["legalis:futureField"] = serde_json::json!(1);
    assert!(JsonLdConverter::from_json_ld(&v.to_string()).is_err());

    let mut v: serde_json::Value = serde_json::from_str(&doc).unwrap();
    v["legalis:preconditions"][0]["legalis:conditionType"] = serde_json::json!("Teleport");
    assert!(JsonLdConverter::from_json_ld(&v.to_string()).is_err());

    let mut v: serde_json::Value = serde_json::from_str(&doc).unwrap();
    v["legalis:formatVersion"] = serde_json::json!(3);
    assert!(matches!(
        JsonLdConverter::from_json_ld(&v.to_string()),
        Err(FormatError::UnsupportedVersion(_))
    ));

    // A version-1 document cannot smuggle in a version-2 condition type.
    let mut v: serde_json::Value = serde_json::from_str(&doc).unwrap();
    if let Some(map) = v.as_object_mut() {
        map.remove("legalis:formatVersion");
    }
    assert!(JsonLdConverter::from_json_ld(&v.to_string()).is_err());
}

#[test]
fn deep_nesting_is_an_error_not_a_crash() {
    let mut c = Condition::has_attribute("x");
    for _ in 0..300 {
        c = Condition::Not(Box::new(c));
    }
    let s = with_condition(c);
    assert!(XmlConverter::to_xml(&s).is_err());
    #[cfg(feature = "serde")]
    assert!(JsonLdConverter::to_json_ld(&s).is_err());

    let deep = format!(
        "<statute format-version=\"2\" version=\"1\">{}{}</statute>",
        "<x>".repeat(5000),
        "</x>".repeat(5000)
    );
    assert!(XmlConverter::from_xml(&deep).is_err());
}

#[test]
fn leaf_text_is_exact_in_version_2() {
    let s = Statute::new("  padded id \r\n", "\ttitle\n", Effect::grant(" a & b "));
    let back = XmlConverter::from_xml(&XmlConverter::to_xml(&s).unwrap()).unwrap();
    assert_eq!(back.id, s.id);
    assert_eq!(back.title, s.title);
    assert_eq!(back.effect.description, s.effect.description);
}
