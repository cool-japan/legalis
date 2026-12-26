//! Triples back to statutes.

use super::{effect_type_from, operator_from, region_from, relationship_from, unit_from};
use crate::rdf_io::PrefixMap;
use crate::types::{LodError, LodResult, Namespaces, Triple};
use chrono::{DateTime, NaiveDate, Utc};
use legalis_core::{
    ComparisonOp, Condition, Effect, MAX_CONDITION_DEPTH, Statute, StatuteException,
    TemporalValidity,
};
use oxixml_model::{Literal, NamedOrBlankNode, Term, vocab::xsd};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::str::FromStr;

/// Reads the statutes described by `triples`, in order of appearance.
///
/// Accepts prefixed names and full IRIs alike. Statements outside the
/// vocabulary of [`crate::statute_rdf`] (provenance, licence, other
/// ontologies) are ignored.
///
/// # Errors
///
/// [`LodError::MissingMetadata`] when a statute, exception or condition
/// lacks a statement it needs, [`LodError::SerializationError`] when one has
/// two different values, an unknown kind or a value out of range. A statute
/// is never returned with a condition or an exception left out.
pub fn statutes_from_triples(
    triples: &[Triple],
    namespaces: &Namespaces,
) -> LodResult<Vec<Statute>> {
    let reader = Reader::new(triples, namespaces)?;
    let class = Term::from(reader.prefixes.expand("legalis:Statute")?);
    let mut seen = HashSet::new();
    let mut statutes = Vec::new();
    for (subject, object) in &reader.types {
        if *object == class && seen.insert(subject) {
            statutes.push(reader.statute(subject)?);
        }
    }
    Ok(statutes)
}

struct Reader {
    prefixes: PrefixMap,
    index: HashMap<(NamedOrBlankNode, String), Vec<Term>>,
    types: Vec<(NamedOrBlankNode, Term)>,
    /// Conditions read so far: a tree reaches each of its nodes once.
    visited: RefCell<HashSet<NamedOrBlankNode>>,
}

fn wrong(node: &NamedOrBlankNode, what: impl std::fmt::Display) -> LodError {
    LodError::SerializationError(format!("{node}: {what}"))
}

impl Reader {
    fn new(triples: &[Triple], namespaces: &Namespaces) -> LodResult<Self> {
        let prefixes = PrefixMap::new(namespaces)?;
        let mut index: HashMap<_, Vec<Term>> = HashMap::new();
        let mut types = Vec::new();
        for triple in triples {
            let triple = prefixes.to_model(triple)?;
            if triple.predicate == oxixml_model::vocab::rdf::TYPE {
                types.push((triple.subject.clone(), triple.object.clone()));
            }
            let values = index
                .entry((triple.subject, triple.predicate.as_str().to_string()))
                .or_default();
            if !values.contains(&triple.object) {
                values.push(triple.object);
            }
        }
        Ok(Self {
            prefixes,
            index,
            types,
            visited: RefCell::new(HashSet::new()),
        })
    }

    fn values(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<&[Term]> {
        let predicate = self.prefixes.expand(predicate)?.as_str().to_string();
        Ok(self
            .index
            .get(&(node.clone(), predicate))
            .map_or(&[], Vec::as_slice))
    }

    fn optional(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<Option<&Term>> {
        match self.values(node, predicate)? {
            [] => Ok(None),
            [one] => Ok(Some(one)),
            _ => Err(wrong(node, format!("more than one {predicate}"))),
        }
    }

    fn required(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<&Term> {
        self.optional(node, predicate)?
            .ok_or_else(|| LodError::MissingMetadata(format!("{predicate} of {node}")))
    }

    fn literal<'t>(&self, node: &NamedOrBlankNode, term: &'t Term) -> LodResult<&'t Literal> {
        match term {
            Term::Literal(literal) => Ok(literal),
            other => Err(wrong(node, format!("{other} where a literal belongs"))),
        }
    }

    fn text(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<String> {
        let term = self.required(node, predicate)?;
        Ok(self.literal(node, term)?.value().to_string())
    }

    fn optional_text(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<Option<String>> {
        self.optional(node, predicate)?
            .map(|term| Ok(self.literal(node, term)?.value().to_string()))
            .transpose()
    }

    fn parsed<T: FromStr>(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<T> {
        let text = self.text(node, predicate)?;
        text.parse()
            .map_err(|_| wrong(node, format!("{text:?} is out of range for {predicate}")))
    }

    fn double(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<f64> {
        let text = self.text(node, predicate)?;
        oxixml_xsd::Double::from_str(&text)
            .map(f64::from)
            .map_err(|_| wrong(node, format!("{text:?} is no number for {predicate}")))
    }

    fn boolean(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<bool> {
        let term = self.required(node, predicate)?;
        let literal = self.literal(node, term)?;
        match (literal.datatype() == xsd::BOOLEAN, literal.value()) {
            (true, "true" | "1") => Ok(true),
            (true, "false" | "0") => Ok(false),
            _ => Err(wrong(node, format!("{literal} is no boolean"))),
        }
    }

    fn date(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<Option<NaiveDate>> {
        self.optional_text(node, predicate)?
            .map(|text| {
                NaiveDate::parse_from_str(&text, "%Y-%m-%d")
                    .map_err(|e| wrong(node, format!("{predicate} {text:?}: {e}")))
            })
            .transpose()
    }

    fn time(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<Option<DateTime<Utc>>> {
        self.optional_text(node, predicate)?
            .map(|text| {
                DateTime::parse_from_rfc3339(&text)
                    .map(|at| at.with_timezone(&Utc))
                    .map_err(|e| wrong(node, format!("{predicate} {text:?}: {e}")))
            })
            .transpose()
    }

    fn resource(&self, node: &NamedOrBlankNode, term: &Term) -> LodResult<NamedOrBlankNode> {
        match term {
            Term::NamedNode(iri) => Ok(iri.clone().into()),
            Term::BlankNode(blank) => Ok(blank.clone().into()),
            other => Err(wrong(node, format!("{other} where a resource belongs"))),
        }
    }

    fn target(&self, node: &NamedOrBlankNode, predicate: &str) -> LodResult<NamedOrBlankNode> {
        self.resource(node, self.required(node, predicate)?)
    }

    /// The members linked by `predicate`, ordered by their `legalis:index`,
    /// which must count from 0 without a gap.
    fn members(
        &self,
        node: &NamedOrBlankNode,
        predicate: &str,
    ) -> LodResult<Vec<NamedOrBlankNode>> {
        let mut members = Vec::new();
        for term in self.values(node, predicate)? {
            let member = self.resource(node, term)?;
            let index: usize = self.parsed(&member, "legalis:index")?;
            members.push((index, member));
        }
        members.sort_by_key(|(index, _)| *index);
        if members
            .iter()
            .enumerate()
            .any(|(i, (index, _))| i != *index)
        {
            return Err(LodError::MissingMetadata(format!(
                "{predicate} of {node}: the members are not numbered 0 to {}",
                members.len().saturating_sub(1)
            )));
        }
        Ok(members.into_iter().map(|(_, member)| member).collect())
    }

    /// The local name of a term in the `legalis:` namespace.
    fn local_name<'t>(&self, term: &'t Term) -> Option<&'t str> {
        match term {
            Term::NamedNode(iri) => iri
                .as_str()
                .strip_prefix(self.prefixes.namespace("legalis")?),
            _ => None,
        }
    }

    fn named<T>(
        &self,
        node: &NamedOrBlankNode,
        predicate: &str,
        parse: impl Fn(&str) -> Option<T>,
    ) -> LodResult<T> {
        let text = self.text(node, predicate)?;
        parse(&text).ok_or_else(|| wrong(node, format!("unknown {predicate} {text:?}")))
    }

    fn operator(&self, node: &NamedOrBlankNode) -> LodResult<ComparisonOp> {
        let term = self.required(node, "legalis:operator")?;
        self.local_name(term)
            .and_then(operator_from)
            .ok_or_else(|| wrong(node, format!("unknown operator {term}")))
    }

    fn statute(&self, node: &NamedOrBlankNode) -> LodResult<Statute> {
        let mut statute = Statute::new(
            self.text(node, "dcterms:identifier")?,
            self.text(node, "eli:title")?,
            self.effect(&self.target(node, "legalis:hasEffect")?)?,
        );
        for condition in self.members(node, "legalis:hasPrecondition")? {
            statute.preconditions.push(self.condition(&condition, 0)?);
        }
        for exception in self.members(node, "legalis:hasException")? {
            let condition = self.target(&exception, "legalis:hasCondition")?;
            statute.exceptions.push(StatuteException::new(
                self.text(&exception, "dcterms:identifier")?,
                self.text(&exception, "dcterms:description")?,
                self.condition(&condition, 0)?,
            ));
        }
        statute.discretion_logic = self.optional_text(node, "legalis:discretionLogic")?;
        if statute.discretion_logic.is_none()
            && self.optional(node, "legalis:hasDiscretion")?.is_some()
            && self.boolean(node, "legalis:hasDiscretion")?
        {
            // Written by 0.1.6, which kept only the fact.
            return Err(LodError::MissingMetadata(format!(
                "legalis:discretionLogic of {node}"
            )));
        }
        statute.temporal_validity = TemporalValidity {
            effective_date: self.date(node, "eli:date_document")?,
            expiry_date: self.date(node, "legalis:expiryDate")?,
            enacted_at: self.time(node, "legalis:enactedAt")?,
            amended_at: self.time(node, "legalis:amendedAt")?,
        };
        statute.version = match self.optional(node, "eli:version")? {
            Some(_) => self.parsed(node, "eli:version")?,
            None => 0,
        };
        statute.jurisdiction = self.optional_text(node, "eli:jurisdiction")?;
        for source in self.members(node, "legalis:derivesFrom")? {
            statute
                .derives_from
                .push(self.text(&source, "dcterms:identifier")?);
        }
        for kind in self.members(node, "legalis:appliesTo")? {
            statute
                .applies_to
                .push(self.text(&kind, "legalis:entityType")?);
        }
        Ok(statute)
    }

    fn effect(&self, node: &NamedOrBlankNode) -> LodResult<Effect> {
        let term = self.required(node, "legalis:effectType")?;
        let effect_type = self
            .local_name(term)
            .and_then(effect_type_from)
            .ok_or_else(|| wrong(node, format!("unknown effect type {term}")))?;
        let mut effect = Effect::new(effect_type, self.text(node, "rdfs:label")?);
        for parameter in self.members(node, "legalis:hasParameter")? {
            effect = effect.with_parameter(
                self.text(&parameter, "legalis:parameterName")?,
                self.text(&parameter, "legalis:parameterValue")?,
            );
        }
        Ok(effect)
    }

    fn kind(&self, node: &NamedOrBlankNode) -> LodResult<&str> {
        let mut kinds = self
            .values(node, "rdf:type")?
            .iter()
            .filter_map(|term| self.local_name(term))
            .filter(|name| *name != "Condition");
        match (kinds.next(), kinds.next()) {
            (Some(kind), None) => Ok(kind),
            (None, _) => Err(LodError::MissingMetadata(format!(
                "the kind of the condition {node}"
            ))),
            (Some(a), Some(b)) => Err(wrong(node, format!("both {a} and {b}"))),
        }
    }

    fn condition(&self, node: &NamedOrBlankNode, depth: usize) -> LodResult<Condition> {
        if depth > MAX_CONDITION_DEPTH {
            return Err(wrong(node, "conditions nested too deeply"));
        }
        if !self.visited.borrow_mut().insert(node.clone()) {
            return Err(wrong(node, "a condition used twice"));
        }
        match self.kind(node)? {
            "AndCondition" => Ok(Condition::And(
                self.operand(node, "legalis:leftOperand", depth)?,
                self.operand(node, "legalis:rightOperand", depth)?,
            )),
            "OrCondition" => Ok(Condition::Or(
                self.operand(node, "legalis:leftOperand", depth)?,
                self.operand(node, "legalis:rightOperand", depth)?,
            )),
            "NotCondition" => Ok(Condition::Not(self.operand(
                node,
                "legalis:operand",
                depth,
            )?)),
            "ProbabilisticCondition" => Ok(Condition::Probabilistic {
                condition: self.operand(node, "legalis:operand", depth)?,
                probability: self.double(node, "legalis:probability")?,
                threshold: self.double(node, "legalis:threshold")?,
            }),
            "CompositeCondition" => {
                let mut conditions = Vec::new();
                for member in self.members(node, "legalis:hasComponent")? {
                    conditions.push((
                        self.double(&member, "legalis:weight")?,
                        self.operand(&member, "legalis:hasCondition", depth)?,
                    ));
                }
                Ok(Condition::Composite {
                    conditions,
                    threshold: self.double(node, "legalis:threshold")?,
                })
            }
            kind => self.leaf(node, kind),
        }
    }

    fn operand(
        &self,
        node: &NamedOrBlankNode,
        predicate: &str,
        depth: usize,
    ) -> LodResult<Box<Condition>> {
        let target = self.target(node, predicate)?;
        Ok(Box::new(self.condition(&target, depth + 1)?))
    }

    /// A condition without operands (kept out of the recursive function so
    /// that its stack frame stays small).
    #[inline(never)]
    fn leaf(&self, node: &NamedOrBlankNode, kind: &str) -> LodResult<Condition> {
        let key = || self.text(node, "legalis:attributeKey");
        Ok(match kind {
            "AgeCondition" => Condition::Age {
                operator: self.operator(node)?,
                value: self.parsed(node, "legalis:value")?,
            },
            "IncomeCondition" => Condition::Income {
                operator: self.operator(node)?,
                value: self.parsed(node, "legalis:value")?,
            },
            "AttributeCondition" => Condition::HasAttribute { key: key()? },
            "AttributeEqualsCondition" => Condition::AttributeEquals {
                key: key()?,
                value: self.text(node, "legalis:attributeValue")?,
            },
            "DateRangeCondition" => Condition::DateRange {
                start: self.date(node, "legalis:startDate")?,
                end: self.date(node, "legalis:endDate")?,
            },
            "GeographicCondition" => Condition::Geographic {
                region_type: self.named(node, "legalis:regionType", region_from)?,
                region_id: self.text(node, "legalis:regionId")?,
            },
            "EntityRelationshipCondition" => Condition::EntityRelationship {
                relationship_type: self.named(
                    node,
                    "legalis:relationshipType",
                    relationship_from,
                )?,
                target_entity_id: self.optional_text(node, "legalis:targetEntityId")?,
            },
            "ResidencyDurationCondition" => Condition::ResidencyDuration {
                operator: self.operator(node)?,
                months: self.parsed(node, "legalis:months")?,
            },
            "DurationCondition" => Condition::Duration {
                operator: self.operator(node)?,
                value: self.parsed(node, "legalis:value")?,
                unit: self.named(node, "legalis:unit", unit_from)?,
            },
            "PercentageCondition" => Condition::Percentage {
                operator: self.operator(node)?,
                value: self.parsed(node, "legalis:value")?,
                context: self.text(node, "legalis:context")?,
            },
            "SetMembershipCondition" => {
                let mut values = Vec::new();
                for member in self.members(node, "legalis:hasMember")? {
                    values.push(self.text(&member, "legalis:memberValue")?);
                }
                Condition::SetMembership {
                    attribute: key()?,
                    values,
                    negated: self.boolean(node, "legalis:negated")?,
                }
            }
            "PatternCondition" => Condition::Pattern {
                attribute: key()?,
                pattern: self.text(node, "legalis:pattern")?,
                negated: self.boolean(node, "legalis:negated")?,
            },
            "CalculationCondition" => Condition::Calculation {
                formula: self.text(node, "legalis:formula")?,
                operator: self.operator(node)?,
                value: self.double(node, "legalis:value")?,
            },
            "ThresholdCondition" => {
                let mut attributes = Vec::new();
                for member in self.members(node, "legalis:hasSummand")? {
                    attributes.push((
                        self.text(&member, "legalis:attributeKey")?,
                        self.double(&member, "legalis:multiplier")?,
                    ));
                }
                Condition::Threshold {
                    attributes,
                    operator: self.operator(node)?,
                    value: self.double(node, "legalis:value")?,
                }
            }
            "FuzzyCondition" => {
                let mut membership_points = Vec::new();
                for member in self.members(node, "legalis:hasPoint")? {
                    membership_points.push((
                        self.double(&member, "legalis:x")?,
                        self.double(&member, "legalis:degree")?,
                    ));
                }
                Condition::Fuzzy {
                    attribute: key()?,
                    membership_points,
                    min_membership: self.double(node, "legalis:minMembership")?,
                }
            }
            "TemporalCondition" => Condition::Temporal {
                base_value: self.double(node, "legalis:baseValue")?,
                reference_time: self.parsed(node, "legalis:referenceTime")?,
                rate: self.double(node, "legalis:rate")?,
                operator: self.operator(node)?,
                target_value: self.double(node, "legalis:targetValue")?,
            },
            "CustomCondition" => Condition::Custom {
                description: self.text(node, "dcterms:description")?,
            },
            other => return Err(wrong(node, format!("unknown kind of condition {other}"))),
        })
    }
}
