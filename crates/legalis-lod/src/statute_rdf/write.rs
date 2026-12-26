//! Statutes and conditions to triples.

use super::{operator_name, region_name, relationship_name, unit_name};
use crate::iri::encode_segment;
use crate::types::{LodError, LodResult, RdfValue, Triple};
use legalis_core::{ComparisonOp, Condition, Statute};

/// Collects the statements about one resource.
struct Node<'a> {
    out: &'a mut Vec<Triple>,
    subject: String,
}

impl Node<'_> {
    fn add(&mut self, predicate: &str, object: RdfValue) {
        self.out.push(Triple {
            subject: self.subject.clone(),
            predicate: predicate.to_string(),
            object,
        });
    }

    fn class(&mut self, name: &str) {
        self.add("rdf:type", RdfValue::Uri(format!("legalis:{name}")));
    }

    fn text(&mut self, predicate: &str, text: &str) {
        self.add(predicate, RdfValue::string(text));
    }

    fn number(&mut self, predicate: &str, value: impl ToString) {
        self.add(
            predicate,
            RdfValue::TypedLiteral(value.to_string(), "xsd:integer".to_string()),
        );
    }

    fn double(&mut self, predicate: &str, value: f64) {
        self.add(predicate, double(value));
    }

    fn operator(&mut self, operator: ComparisonOp) {
        self.add(
            "legalis:operator",
            RdfValue::Uri(format!("legalis:{}", operator_name(&operator))),
        );
    }

    fn link(&mut self, predicate: &str, target: &str) {
        self.add(predicate, RdfValue::Uri(target.to_string()));
    }

    /// Links an ordered member and returns the node to describe it with.
    fn member(&mut self, predicate: &str, segment: &str, index: usize) -> Node<'_> {
        let uri = format!("{}/{segment}/{index}", self.subject);
        self.link(predicate, &uri);
        let mut node = Node {
            out: self.out,
            subject: uri,
        };
        node.number("legalis:index", index);
        node
    }
}

/// An `xsd:double` that reads back as the same number.
fn double(value: f64) -> RdfValue {
    let text = if value.is_nan() {
        "NaN".to_string()
    } else if value.is_infinite() {
        if value > 0.0 { "INF" } else { "-INF" }.to_string()
    } else {
        format!("{value:?}")
    };
    RdfValue::TypedLiteral(text, "xsd:double".to_string())
}

/// The statements of a condition whose IRI is `uri`, operands included.
///
/// # Errors
///
/// [`LodError::SerializationError`] when the condition is nested deeper than
/// [`legalis_core::MAX_CONDITION_DEPTH`].
pub fn condition_triples(uri: &str, condition: &Condition) -> LodResult<Vec<Triple>> {
    condition
        .check_nesting()
        .map_err(|e| LodError::SerializationError(format!("condition {uri}: {e}")))?;
    let mut out = Vec::new();
    let mut pending = vec![(uri.to_string(), condition)];
    while let Some((uri, condition)) = pending.pop() {
        let operands = one_condition(&uri, condition, &mut out);
        pending.extend(operands.into_iter().rev());
    }
    Ok(out)
}

/// Writes the statements of one node and returns its operands.
fn one_condition<'c>(
    uri: &str,
    condition: &'c Condition,
    out: &mut Vec<Triple>,
) -> Vec<(String, &'c Condition)> {
    let mut node = Node {
        out,
        subject: uri.to_string(),
    };
    node.class("Condition");
    let mut operands = Vec::new();
    match condition {
        Condition::Age { operator, value } => {
            node.class("AgeCondition");
            node.operator(*operator);
            node.number("legalis:value", value);
        }
        Condition::Income { operator, value } => {
            node.class("IncomeCondition");
            node.operator(*operator);
            node.number("legalis:value", value);
        }
        Condition::HasAttribute { key } => {
            node.class("AttributeCondition");
            node.text("legalis:attributeKey", key);
        }
        Condition::AttributeEquals { key, value } => {
            node.class("AttributeEqualsCondition");
            node.text("legalis:attributeKey", key);
            node.text("legalis:attributeValue", value);
        }
        Condition::DateRange { start, end } => {
            node.class("DateRangeCondition");
            if let Some(start) = start {
                node.add("legalis:startDate", RdfValue::date(*start));
            }
            if let Some(end) = end {
                node.add("legalis:endDate", RdfValue::date(*end));
            }
        }
        Condition::Geographic {
            region_type,
            region_id,
        } => {
            node.class("GeographicCondition");
            node.text("legalis:regionType", region_name(region_type));
            node.text("legalis:regionId", region_id);
        }
        Condition::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => {
            node.class("EntityRelationshipCondition");
            node.text(
                "legalis:relationshipType",
                relationship_name(relationship_type),
            );
            if let Some(target) = target_entity_id {
                node.text("legalis:targetEntityId", target);
            }
        }
        Condition::ResidencyDuration { operator, months } => {
            node.class("ResidencyDurationCondition");
            node.operator(*operator);
            node.number("legalis:months", months);
        }
        Condition::Duration {
            operator,
            value,
            unit,
        } => {
            node.class("DurationCondition");
            node.operator(*operator);
            node.number("legalis:value", value);
            node.text("legalis:unit", unit_name(unit));
        }
        Condition::Percentage {
            operator,
            value,
            context,
        } => {
            node.class("PercentageCondition");
            node.operator(*operator);
            node.number("legalis:value", value);
            node.text("legalis:context", context);
        }
        Condition::SetMembership {
            attribute,
            values,
            negated,
        } => {
            node.class("SetMembershipCondition");
            node.text("legalis:attributeKey", attribute);
            node.add("legalis:negated", RdfValue::boolean(*negated));
            for (i, value) in values.iter().enumerate() {
                node.member("legalis:hasMember", "member", i)
                    .text("legalis:memberValue", value);
            }
        }
        Condition::Pattern {
            attribute,
            pattern,
            negated,
        } => {
            node.class("PatternCondition");
            node.text("legalis:attributeKey", attribute);
            node.text("legalis:pattern", pattern);
            node.add("legalis:negated", RdfValue::boolean(*negated));
        }
        Condition::Calculation {
            formula,
            operator,
            value,
        } => {
            node.class("CalculationCondition");
            node.text("legalis:formula", formula);
            node.operator(*operator);
            node.double("legalis:value", *value);
        }
        Condition::Composite {
            conditions,
            threshold,
        } => {
            node.class("CompositeCondition");
            node.double("legalis:threshold", *threshold);
            for (i, (weight, inner)) in conditions.iter().enumerate() {
                let mut member = node.member("legalis:hasComponent", "component", i);
                member.double("legalis:weight", *weight);
                let target = format!("{}/condition", member.subject);
                member.link("legalis:hasCondition", &target);
                operands.push((target, inner.as_ref()));
            }
        }
        Condition::Threshold {
            attributes,
            operator,
            value,
        } => {
            node.class("ThresholdCondition");
            node.operator(*operator);
            node.double("legalis:value", *value);
            for (i, (attribute, multiplier)) in attributes.iter().enumerate() {
                let mut member = node.member("legalis:hasSummand", "summand", i);
                member.text("legalis:attributeKey", attribute);
                member.double("legalis:multiplier", *multiplier);
            }
        }
        Condition::Fuzzy {
            attribute,
            membership_points,
            min_membership,
        } => {
            node.class("FuzzyCondition");
            node.text("legalis:attributeKey", attribute);
            node.double("legalis:minMembership", *min_membership);
            for (i, (x, degree)) in membership_points.iter().enumerate() {
                let mut member = node.member("legalis:hasPoint", "point", i);
                member.double("legalis:x", *x);
                member.double("legalis:degree", *degree);
            }
        }
        Condition::Probabilistic {
            condition,
            probability,
            threshold,
        } => {
            node.class("ProbabilisticCondition");
            node.double("legalis:probability", *probability);
            node.double("legalis:threshold", *threshold);
            let target = format!("{uri}/inner");
            node.link("legalis:operand", &target);
            operands.push((target, condition.as_ref()));
        }
        Condition::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        } => {
            node.class("TemporalCondition");
            node.double("legalis:baseValue", *base_value);
            node.number("legalis:referenceTime", reference_time);
            node.double("legalis:rate", *rate);
            node.operator(*operator);
            node.double("legalis:targetValue", *target_value);
        }
        Condition::And(left, right) | Condition::Or(left, right) => {
            node.class(if matches!(condition, Condition::And(..)) {
                "AndCondition"
            } else {
                "OrCondition"
            });
            let left_uri = format!("{uri}/left");
            let right_uri = format!("{uri}/right");
            node.link("legalis:leftOperand", &left_uri);
            node.link("legalis:rightOperand", &right_uri);
            operands.push((left_uri, left.as_ref()));
            operands.push((right_uri, right.as_ref()));
        }
        Condition::Not(inner) => {
            node.class("NotCondition");
            let inner_uri = format!("{uri}/inner");
            node.link("legalis:operand", &inner_uri);
            operands.push((inner_uri, inner.as_ref()));
        }
        Condition::Custom { description } => {
            node.class("CustomCondition");
            node.text("dcterms:description", description);
            node.text("rdfs:label", description);
        }
    }
    operands
}

/// The statements about preconditions, exceptions, effect parameters and the
/// fields that have no term in ELI or Dublin Core.
pub(crate) fn statute_details(base: &str, statute: &Statute) -> LodResult<Vec<Triple>> {
    let id = encode_segment(&statute.id);
    let subject = format!("{base}statute/{id}");
    let mut out = Vec::new();

    for (i, condition) in statute.preconditions.iter().enumerate() {
        let uri = format!("{base}condition/{id}/{i}");
        let mut node = Node {
            out: &mut out,
            subject: subject.clone(),
        };
        node.link("legalis:hasPrecondition", &uri);
        out.extend(condition_triples(&uri, condition)?);
        let mut node = Node {
            out: &mut out,
            subject: uri,
        };
        node.number("legalis:index", i);
    }

    for (i, exception) in statute.exceptions.iter().enumerate() {
        let uri = format!("{base}exception/{id}/{i}");
        let condition_uri = format!("{uri}/condition");
        let mut node = Node {
            out: &mut out,
            subject: subject.clone(),
        };
        node.link("legalis:hasException", &uri);
        let mut node = Node {
            out: &mut out,
            subject: uri,
        };
        node.class("Exception");
        node.number("legalis:index", i);
        node.text("dcterms:identifier", &exception.id);
        node.text("dcterms:description", &exception.description);
        node.link("legalis:hasCondition", &condition_uri);
        out.extend(condition_triples(&condition_uri, &exception.condition)?);
    }

    let mut parameters: Vec<_> = statute.effect.parameters.iter().collect();
    parameters.sort();
    let mut effect = Node {
        out: &mut out,
        subject: format!("{base}effect/{id}"),
    };
    for (i, (name, value)) in parameters.into_iter().enumerate() {
        let mut member = effect.member("legalis:hasParameter", "parameter", i);
        member.text("legalis:parameterName", name);
        member.text("legalis:parameterValue", value);
    }

    let mut node = Node {
        out: &mut out,
        subject,
    };
    if let Some(logic) = &statute.discretion_logic {
        node.add("legalis:hasDiscretion", RdfValue::boolean(true));
        node.text("legalis:discretionLogic", logic);
    }
    let validity = &statute.temporal_validity;
    if let Some(at) = validity.enacted_at {
        node.add("legalis:enactedAt", RdfValue::datetime(at));
    }
    if let Some(at) = validity.amended_at {
        node.add("legalis:amendedAt", RdfValue::datetime(at));
    }
    for (i, source) in statute.derives_from.iter().enumerate() {
        let mut member = node.member("legalis:derivesFrom", "derives-from", i);
        member.text("dcterms:identifier", source);
        let target = format!("{base}statute/{}", encode_segment(source));
        member.link("dcterms:source", &target);
    }
    for (i, kind) in statute.applies_to.iter().enumerate() {
        node.member("legalis:appliesTo", "applies-to", i)
            .text("legalis:entityType", kind);
    }
    Ok(out)
}
