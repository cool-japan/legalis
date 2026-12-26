//! An interchange format for legal management systems (SAP Legal).
//!
//! SAP Legal Module is an enterprise legal management system that handles:
//! - Legal document management
//! - Contract lifecycle management
//! - Compliance tracking
//! - Legal obligations and deadlines
//! - Clause libraries and templates
//!
//! This module reads and writes a JSON interchange form that **Legalis
//! defines** ([`SapLegalDocument`]). SAP publishes no schema for it, and no
//! SAP system is known to read it as it is: it has to be mapped onto the
//! system in use.
//!
//! An export needs, in the effect parameters of the statutes,
//! `sap_document_id`, `sap_document_title`, `sap_document_type`,
//! `legal_entity` and `sap_status` (or
//! [`SapLegalExporter::export_with_metadata`]), a jurisdiction, and for every
//! obligation `responsible_party`. `sap_owner`, `sap_created_date` and
//! `sap_modified_date` are written when they are there. Statutes with a
//! `clause_type` parameter are written as clauses.

use crate::report_fields;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// SAP Legal Module document structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapLegalDocument {
    /// Document metadata
    pub metadata: SapLegalMetadata,
    /// Legal obligations
    pub obligations: Vec<SapLegalObligation>,
    /// Contract clauses
    pub clauses: Vec<SapLegalClause>,
}

/// SAP Legal Module metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapLegalMetadata {
    /// Document ID (SAP object ID)
    pub document_id: String,
    /// Document title
    pub title: String,
    /// Document type (e.g., "contract", "agreement", "policy")
    pub document_type: String,
    /// Legal entity
    pub legal_entity: String,
    /// Jurisdiction
    pub jurisdiction: String,
    /// Creation date (ISO 8601)
    pub created_date: Option<String>,
    /// Last modified date (ISO 8601)
    pub modified_date: Option<String>,
    /// Status (e.g., "draft", "active", "expired", "terminated")
    pub status: String,
    /// Owner/responsible person
    pub owner: Option<String>,
}

/// SAP Legal obligation
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapLegalObligation {
    /// Obligation ID
    pub obligation_id: String,
    /// Obligation title
    pub title: String,
    /// Obligation type (e.g., "reporting", "payment", "delivery", "notification")
    pub obligation_type: String,
    /// Obligation description
    pub description: String,
    /// Trigger conditions
    pub trigger_conditions: Vec<SapLegalCondition>,
    /// Responsible party
    pub responsible_party: String,
    /// Counterparty (if applicable)
    pub counterparty: Option<String>,
    /// Due date calculation rule
    pub due_date_rule: Option<String>,
    /// Deadline in days (from trigger)
    pub deadline_days: Option<i32>,
    /// Penalty for non-compliance
    pub penalty: Option<String>,
    /// Custom attributes
    pub custom_attributes: HashMap<String, String>,
}

/// SAP Legal clause
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapLegalClause {
    /// Clause ID
    pub clause_id: String,
    /// Clause type (e.g., "indemnity", "liability", "termination", "warranty")
    pub clause_type: String,
    /// Clause title
    pub title: String,
    /// Clause text
    pub text: String,
    /// Applicability conditions
    pub conditions: Vec<SapLegalCondition>,
    /// Standard/template clause reference
    pub template_ref: Option<String>,
    /// Risk level (e.g., "low", "medium", "high")
    pub risk_level: Option<String>,
}

/// SAP Legal condition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SapLegalCondition {
    /// Condition description
    pub description: String,
    /// Field name being evaluated
    pub field: String,
    /// Operator (e.g., "equals", "greater_than", "less_than", "contains")
    pub operator: String,
    /// Value to compare
    pub value: String,
    /// Data type (e.g., "string", "number", "date", "boolean")
    pub data_type: String,
}

/// SAP Legal importer
pub struct SapLegalImporter;

impl SapLegalImporter {
    /// Creates a new SAP Legal importer
    pub fn new() -> Self {
        Self
    }

    fn parse_sap_legal(&self, source: &str) -> InteropResult<SapLegalDocument> {
        serde_json::from_str(source)
            .map_err(|e| InteropError::ParseError(format!("Failed to parse SAP Legal JSON: {}", e)))
    }

    /// Reads the field, the operator and the value together. What they do
    /// not state in a form that can be decided stays as text with all three,
    /// and the report names it.
    fn convert_condition(
        &self,
        condition: &SapLegalCondition,
        report: &mut ConversionReport,
    ) -> Condition {
        // What the export writes for a condition without a field, and what
        // 0.1.6 wrote for it.
        if condition.field == "custom" {
            return Condition::custom(condition.description.clone());
        }
        let operator = match condition.operator.to_lowercase().as_str() {
            "greater_than" | "gt" | ">" => Some(ComparisonOp::GreaterThan),
            "greater_or_equal" | "gte" | ">=" => Some(ComparisonOp::GreaterOrEqual),
            "less_than" | "lt" | "<" => Some(ComparisonOp::LessThan),
            "less_or_equal" | "lte" | "<=" => Some(ComparisonOp::LessOrEqual),
            "equals" | "eq" | "==" | "=" => Some(ComparisonOp::Equal),
            "not_equals" | "ne" | "!=" | "<>" => Some(ComparisonOp::NotEqual),
            _ => None,
        };
        let is = |value: &str| {
            let equals = Condition::attribute_equals(&condition.field, value);
            match operator {
                Some(ComparisonOp::Equal) => Some(equals),
                Some(ComparisonOp::NotEqual) => Some(Condition::Not(Box::new(equals))),
                _ => None,
            }
        };
        let value = condition.value.trim();
        let read = match condition.data_type.as_str() {
            _ if condition.field.trim().is_empty() => None,
            "number" | "integer" => operator.and_then(|op| comparison(&condition.field, op, value)),
            "boolean" => match value.to_lowercase().as_str() {
                "true" | "1" => is("true"),
                "false" | "0" => is("false"),
                _ => None,
            },
            // The model compares no attribute with a date.
            "date" => None,
            _ => is(&condition.value),
        };
        read.unwrap_or_else(|| {
            let text = [&condition.field, &condition.operator, &condition.value]
                .map(String::as_str)
                .join(" ");
            report.add_unsupported(format!(
                "a condition of the type '{}' is kept as text: {}",
                condition.data_type,
                crate::condition_expr::excerpt(&text)
            ));
            Condition::custom(match condition.description.trim() {
                "" => text,
                description if description == text => text,
                description => format!("{text} ({description})"),
            })
        })
    }

    fn convert_obligation_to_statute(
        &self,
        obligation: &SapLegalObligation,
        old_export: bool,
        report: &mut ConversionReport,
    ) -> Statute {
        // The exact effect type when the export wrote it; else by the kind.
        // 0.1.6 wrote a permission as "delivery".
        let exact = obligation.custom_attributes.get(EFFECT_TYPE);
        let effect_type = match exact.and_then(|name| effect_type_named(name)) {
            Some(effect_type) => effect_type,
            None => match obligation.obligation_type.as_str() {
                "delivery" if old_export => EffectType::Grant,
                "reporting" | "notification" | "payment" | "delivery" | "obligation" => {
                    EffectType::Obligation
                }
                other => effect_type_named(other).unwrap_or_else(|| {
                    report.add_warning(format!(
                        "obligation '{}' has an unknown type ('{other}'); its effect is Custom",
                        obligation.obligation_id
                    ));
                    EffectType::Custom
                }),
            },
        };

        let mut effect = Effect::new(effect_type, &obligation.title);
        effect
            .parameters
            .insert("description".to_string(), obligation.description.clone());
        if !(old_export && obligation.responsible_party == "DefaultParty") {
            effect.parameters.insert(
                "responsible_party".to_string(),
                obligation.responsible_party.clone(),
            );
        }
        effect.parameters.insert(
            "obligation_type".to_string(),
            obligation.obligation_type.clone(),
        );
        if let Some(rule) = &obligation.due_date_rule {
            effect
                .parameters
                .insert("due_date_rule".to_string(), rule.clone());
        }

        if let Some(counterparty) = &obligation.counterparty {
            effect
                .parameters
                .insert("counterparty".to_string(), counterparty.clone());
        }

        if let Some(deadline_days) = obligation.deadline_days {
            effect
                .parameters
                .insert("deadline_days".to_string(), deadline_days.to_string());
        }

        if let Some(penalty) = &obligation.penalty {
            effect
                .parameters
                .insert("penalty".to_string(), penalty.clone());
        }

        // Add custom attributes to effect parameters
        for (key, value) in &obligation.custom_attributes {
            if key != EFFECT_TYPE {
                effect.parameters.insert(key.clone(), value.clone());
            }
        }

        let mut statute = Statute::new(&obligation.obligation_id, &obligation.title, effect);

        // Add trigger conditions as preconditions
        for condition in &obligation.trigger_conditions {
            statute = statute.with_precondition(self.convert_condition(condition, report));
        }

        statute
    }

    fn convert_clause_to_statute(
        &self,
        clause: &SapLegalClause,
        report: &mut ConversionReport,
    ) -> Statute {
        // Determine effect type based on clause type
        let effect_type = match clause.clause_type.as_str() {
            "indemnity" | "warranty" => EffectType::Grant,
            "liability" | "limitation" => EffectType::Prohibition,
            "termination" => EffectType::Revoke,
            other => {
                report.add_warning(format!(
                    "clause '{}' has an unknown type ('{other}'); its effect is Custom",
                    clause.clause_id
                ));
                EffectType::Custom
            }
        };

        let mut effect = Effect::new(effect_type, &clause.title);
        effect
            .parameters
            .insert("clause_text".to_string(), clause.text.clone());
        effect
            .parameters
            .insert("clause_type".to_string(), clause.clause_type.clone());

        if let Some(template_ref) = &clause.template_ref {
            effect
                .parameters
                .insert("template_ref".to_string(), template_ref.clone());
        }

        if let Some(risk_level) = &clause.risk_level {
            effect
                .parameters
                .insert("risk_level".to_string(), risk_level.clone());
        }

        let mut statute = Statute::new(&clause.clause_id, &clause.title, effect);

        // Add applicability conditions as preconditions
        for condition in &clause.conditions {
            statute = statute.with_precondition(self.convert_condition(condition, report));
        }

        statute
    }
}

impl Default for SapLegalImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for SapLegalImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::SapLegal
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let doc = self.parse_sap_legal(source)?;
        let mut report = ConversionReport::new(LegalFormat::SapLegal, LegalFormat::Legalis);
        let mut statutes = Vec::new();

        // 0.1.6 wrote these values when it knew none.
        let metadata = &doc.metadata;
        let old_export =
            metadata.document_id == "SAP-DOC-001" && metadata.legal_entity == "Default Entity";

        // Convert obligations to statutes
        for obligation in &doc.obligations {
            statutes.push(self.convert_obligation_to_statute(obligation, old_export, &mut report));
        }

        // Convert clauses to statutes
        for clause in &doc.clauses {
            statutes.push(self.convert_clause_to_statute(clause, &mut report));
        }

        if old_export {
            // 0.1.6 wrote the jurisdiction of the first statute, and "US"
            // when it had none.
            if metadata.jurisdiction == "US" {
                report.add_warning(
                    "the jurisdiction 'US' may be the placeholder of legalis-interop 0.1.6 \
                     and is left out"
                        .to_string(),
                );
            } else if !metadata.jurisdiction.is_empty() {
                for statute in &mut statutes {
                    statute.jurisdiction = Some(metadata.jurisdiction.clone());
                }
            }
            report.add_warning(
                "the metadata of the document are the placeholders of legalis-interop 0.1.6 \
                 and are left out"
                    .to_string(),
            );
        } else {
            let values = [
                ("sap_document_id", Some(&metadata.document_id)),
                ("sap_document_title", Some(&metadata.title)),
                ("sap_document_type", Some(&metadata.document_type)),
                ("legal_entity", Some(&metadata.legal_entity)),
                ("sap_status", Some(&metadata.status)),
                ("sap_owner", metadata.owner.as_ref()),
                ("sap_created_date", metadata.created_date.as_ref()),
                ("sap_modified_date", metadata.modified_date.as_ref()),
            ];
            for statute in &mut statutes {
                for (name, value) in values {
                    if let Some(value) = value.filter(|v| !v.is_empty()) {
                        statute
                            .effect
                            .parameters
                            .insert(name.to_string(), value.clone());
                    }
                }
                if !metadata.jurisdiction.is_empty() {
                    statute.jurisdiction = Some(metadata.jurisdiction.clone());
                }
            }
        }

        report.statutes_converted = statutes.len();

        if !doc.obligations.is_empty() {
            report.add_warning(format!(
                "Converted {} SAP Legal obligations to statutes",
                doc.obligations.len()
            ));
        }

        if !doc.clauses.is_empty() {
            report.add_warning(format!(
                "Converted {} SAP Legal clauses to statutes",
                doc.clauses.len()
            ));
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Try to parse as JSON and check for SAP Legal specific fields
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source)
            && let Some(obj) = value.as_object()
        {
            return obj.contains_key("metadata")
                && obj.contains_key("obligations")
                && obj.contains_key("clauses")
                && obj
                    .get("metadata")
                    .and_then(|m| m.get("document_id"))
                    .is_some();
        }
        false
    }
}

/// SAP Legal exporter
pub struct SapLegalExporter;

impl SapLegalExporter {
    /// Creates a new SAP Legal exporter
    pub fn new() -> Self {
        Self
    }

    /// [`FormatExporter::export`] with the metadata of the document given
    /// beside the statutes, which then need none of it in their parameters.
    pub fn export_with_metadata(
        &self,
        statutes: &[Statute],
        metadata: &SapLegalMetadata,
    ) -> InteropResult<(String, ConversionReport)> {
        let mut statutes = report_fields::with_parameters(
            statutes,
            &[
                ("sap_document_id", Some(&metadata.document_id)),
                ("sap_document_title", Some(&metadata.title)),
                ("sap_document_type", Some(&metadata.document_type)),
                ("legal_entity", Some(&metadata.legal_entity)),
                ("sap_status", Some(&metadata.status)),
                ("sap_owner", metadata.owner.as_deref()),
                ("sap_created_date", metadata.created_date.as_deref()),
                ("sap_modified_date", metadata.modified_date.as_deref()),
            ],
        )?;
        report_fields::set_jurisdiction(&mut statutes, &metadata.jurisdiction)?;
        self.export(&statutes)
    }

    fn convert_condition_from_statute(
        &self,
        statute: &Statute,
        condition: &Condition,
        report: &mut ConversionReport,
    ) -> InteropResult<SapLegalCondition> {
        condition
            .check_nesting()
            .map_err(|e| report_fields::invalid(statute, e))?;
        let comparison = |field: &str, operator: &ComparisonOp, value: String| SapLegalCondition {
            description: format!(
                "{} must be {} {}",
                if field == "age" { "Age" } else { "Income" },
                Self::operator_to_string(operator),
                value
            ),
            field: field.to_string(),
            operator: Self::operator_to_sap_operator(operator),
            value,
            data_type: "number".to_string(),
        };
        let is_field = |key: &str| key != "custom" && !key.trim().is_empty();
        let attribute = |field: &str, operator: &str, value: &str| SapLegalCondition {
            description: format!("{field} {operator} {value}"),
            field: field.to_string(),
            operator: operator.to_string(),
            value: value.to_string(),
            data_type: if matches!(value, "true" | "false") {
                "boolean"
            } else {
                "string"
            }
            .to_string(),
        };
        let text = |description: String| SapLegalCondition {
            value: description.clone(),
            description,
            field: "custom".to_string(),
            operator: "text".to_string(),
            data_type: "text".to_string(),
        };
        Ok(match condition {
            Condition::Age { operator, value } => comparison("age", operator, value.to_string()),
            Condition::Income { operator, value } => {
                comparison("income", operator, value.to_string())
            }
            Condition::Custom { description } => text(description.clone()),
            Condition::Threshold {
                attributes,
                operator,
                value,
            } if matches!(attributes.as_slice(), [(field, factor)]
                if *factor == 1.0 && field != "custom" && !field.trim().is_empty()
                    && self::comparison(field, *operator, &value.to_string()).as_ref()
                        == Some(condition)) =>
            {
                let field = attributes.first().map_or("", |(field, _)| field.as_str());
                SapLegalCondition {
                    description: format!(
                        "{field} must be {} {value}",
                        Self::operator_to_string(operator)
                    ),
                    ..comparison(field, operator, value.to_string())
                }
            }
            Condition::AttributeEquals { key, value } if is_field(key) => {
                attribute(key, "equals", value)
            }
            Condition::Not(inner) if matches!(&**inner, Condition::AttributeEquals { key, .. } if is_field(key)) => {
                match &**inner {
                    Condition::AttributeEquals { key, value } => {
                        attribute(key, "not_equals", value)
                    }
                    other => text(other.to_string()),
                }
            }
            other => {
                report.add_unsupported(format!(
                    "a condition of statute '{}' is written as text",
                    statute.id
                ));
                text(other.to_string())
            }
        })
    }

    fn operator_to_string(op: &ComparisonOp) -> &'static str {
        match op {
            ComparisonOp::GreaterThan => "greater than",
            ComparisonOp::GreaterOrEqual => "greater than or equal to",
            ComparisonOp::LessThan => "less than",
            ComparisonOp::LessOrEqual => "less than or equal to",
            ComparisonOp::Equal => "equal to",
            ComparisonOp::NotEqual => "not equal to",
        }
    }

    fn operator_to_sap_operator(op: &ComparisonOp) -> String {
        match op {
            ComparisonOp::GreaterThan => "greater_than".to_string(),
            ComparisonOp::GreaterOrEqual => "greater_or_equal".to_string(),
            ComparisonOp::LessThan => "less_than".to_string(),
            ComparisonOp::LessOrEqual => "less_or_equal".to_string(),
            ComparisonOp::Equal => "equals".to_string(),
            ComparisonOp::NotEqual => "not_equals".to_string(),
        }
    }

    fn convert_conditions(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<Vec<SapLegalCondition>> {
        statute
            .preconditions
            .iter()
            .map(|c| self.convert_condition_from_statute(statute, c, report))
            .collect()
    }

    fn convert_statute_to_obligation(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<SapLegalObligation> {
        let own = |name| report_fields::optional(statute, name);
        let effect_type = effect_type_name(&statute.effect.effect_type);
        let trigger_conditions = self.convert_conditions(statute, report)?;
        let description = own("description").unwrap_or(&statute.title).to_string();
        let responsible_party = report_fields::need(statute, "responsible_party")?.to_string();
        let deadline_days = own("deadline_days")
            .map(|text| {
                text.parse::<i32>().map_err(|_| {
                    report_fields::invalid(statute, "'deadline_days' is not a whole number")
                })
            })
            .transpose()?;

        let mut custom_attributes = HashMap::new();
        for (key, value) in &statute.effect.parameters {
            if !OWN_PARAMETERS.contains(&key.as_str()) {
                custom_attributes.insert(key.clone(), value.clone());
            }
        }
        custom_attributes.insert(EFFECT_TYPE.to_string(), effect_type.to_string());

        Ok(SapLegalObligation {
            obligation_id: statute.id.clone(),
            title: statute.title.clone(),
            obligation_type: own("obligation_type").unwrap_or(effect_type).to_string(),
            description,
            trigger_conditions,
            responsible_party,
            counterparty: own("counterparty").map(str::to_string),
            due_date_rule: own("due_date_rule").map(str::to_string),
            deadline_days,
            penalty: own("penalty").map(str::to_string),
            custom_attributes,
        })
    }

    fn convert_statute_to_clause(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<SapLegalClause> {
        let own = |name| report_fields::optional(statute, name);
        Ok(SapLegalClause {
            clause_id: statute.id.clone(),
            clause_type: report_fields::need(statute, "clause_type")?.to_string(),
            title: statute.title.clone(),
            text: statute
                .effect
                .parameters
                .get("clause_text")
                .cloned()
                .unwrap_or_default(),
            conditions: self.convert_conditions(statute, report)?,
            template_ref: own("template_ref").map(str::to_string),
            risk_level: own("risk_level").map(str::to_string),
        })
    }

    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::SapLegal);
        let value = |name| report_fields::of_the_report(statutes, name);
        let agreed = |name| report_fields::agreed(statutes, name);

        let mut obligations = Vec::new();
        let mut clauses = Vec::new();
        for statute in statutes {
            if report_fields::optional(statute, "clause_type").is_some() {
                clauses.push(self.convert_statute_to_clause(statute, &mut report)?);
            } else {
                obligations.push(self.convert_statute_to_obligation(statute, &mut report)?);
            }
        }

        let metadata = SapLegalMetadata {
            document_id: value("sap_document_id")?,
            title: value("sap_document_title")?,
            document_type: value("sap_document_type")?,
            legal_entity: value("legal_entity")?,
            jurisdiction: report_fields::jurisdiction(statutes)?,
            created_date: agreed("sap_created_date")?,
            modified_date: agreed("sap_modified_date")?,
            status: value("sap_status")?,
            owner: agreed("sap_owner")?,
        };

        let doc = SapLegalDocument {
            metadata,
            obligations,
            clauses,
        };

        let json = serde_json::to_string_pretty(&doc).map_err(|e| {
            InteropError::SerializationError(format!("JSON serialization failed: {}", e))
        })?;

        report.statutes_converted = statutes.len();
        Ok((json, report))
    }
}

/// `field operator value` for a number. Only the fields that mean the age and
/// the income of the person have a condition of their own; `account_age` is
/// the age of something else.
fn comparison(field: &str, operator: ComparisonOp, value: &str) -> Option<Condition> {
    let name = field.trim().to_ascii_lowercase();
    let own = match name.as_str() {
        "age" | "person_age" | "age_of_person" => {
            value.parse().ok().map(|v| Condition::age(operator, v))
        }
        "income" => value.parse().ok().map(|v| Condition::income(operator, v)),
        _ => None,
    };
    let number = crate::condition_expr::number(value);
    own.or_else(|| {
        number.map(|value| Condition::Threshold {
            attributes: vec![(field.to_string(), 1.0)],
            operator,
            value,
        })
    })
}

/// The custom attribute that says which effect type an obligation was.
const EFFECT_TYPE: &str = "legalis_effect_type";

/// The parameters that have a place of their own in the document.
const OWN_PARAMETERS: [&str; 16] = [
    "description",
    "responsible_party",
    "counterparty",
    "deadline_days",
    "penalty",
    "obligation_type",
    "due_date_rule",
    "sap_document_id",
    "sap_document_title",
    "sap_document_type",
    "legal_entity",
    "sap_status",
    "sap_owner",
    "sap_created_date",
    "sap_modified_date",
    EFFECT_TYPE,
];

fn effect_type_name(effect: &EffectType) -> &'static str {
    match effect {
        EffectType::Grant => "grant",
        EffectType::Revoke => "termination",
        EffectType::Obligation => "obligation",
        EffectType::Prohibition => "prohibition",
        EffectType::MonetaryTransfer => "monetary_transfer",
        EffectType::StatusChange => "status_change",
        EffectType::Custom => "custom",
    }
}

fn effect_type_named(name: &str) -> Option<EffectType> {
    [
        EffectType::Grant,
        EffectType::Revoke,
        EffectType::Obligation,
        EffectType::Prohibition,
        EffectType::MonetaryTransfer,
        EffectType::StatusChange,
        EffectType::Custom,
    ]
    .into_iter()
    .find(|effect| effect_type_name(effect) == name)
}

impl Default for SapLegalExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for SapLegalExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::SapLegal
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

    #[test]
    fn test_sap_legal_validate() {
        let importer = SapLegalImporter::new();

        let valid_json = r#"{
            "metadata": {
                "document_id": "SAP-001",
                "title": "Test Contract",
                "document_type": "contract",
                "legal_entity": "Test Corp",
                "jurisdiction": "US",
                "status": "active"
            },
            "obligations": [],
            "clauses": []
        }"#;

        assert!(importer.validate(valid_json));

        let invalid_json = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid_json));
    }

    #[test]
    fn test_sap_legal_import() {
        let importer = SapLegalImporter::new();

        let json = r#"{
            "metadata": {
                "document_id": "SAP-001",
                "title": "Employment Contract",
                "document_type": "contract",
                "legal_entity": "Test Corp",
                "jurisdiction": "US",
                "status": "active"
            },
            "obligations": [
                {
                    "obligation_id": "OBL-001",
                    "title": "Payment Obligation",
                    "obligation_type": "payment",
                    "description": "Monthly salary payment",
                    "trigger_conditions": [
                        {
                            "description": "Age must be at least 18",
                            "field": "employee_age",
                            "operator": "greater_or_equal",
                            "value": "18",
                            "data_type": "number"
                        }
                    ],
                    "responsible_party": "Employer",
                    "counterparty": "Employee",
                    "due_date_rule": "End of month",
                    "deadline_days": 30,
                    "penalty": "Interest on late payment",
                    "custom_attributes": {}
                }
            ],
            "clauses": []
        }"#;

        let (statutes, report) = importer.import(json).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "OBL-001");
        assert_eq!(statutes[0].title, "Payment Obligation");
    }

    #[test]
    fn test_sap_legal_export() {
        let exporter = SapLegalExporter::new();

        let statute = Statute::new(
            "test-obligation",
            "Test Obligation",
            Effect::new(EffectType::Grant, "Test Action"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 21,
        });

        let mut statute = statute;
        statute
            .effect
            .parameters
            .insert("responsible_party".to_string(), "HR".to_string());
        let metadata = SapLegalMetadata {
            document_id: "SAP-77".to_string(),
            title: "Policy".to_string(),
            document_type: "policy".to_string(),
            legal_entity: "Test Corp".to_string(),
            jurisdiction: "US".to_string(),
            created_date: None,
            modified_date: None,
            status: "draft".to_string(),
            owner: None,
        };
        let (output, report) = exporter
            .export_with_metadata(&[statute], &metadata)
            .unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("SAP-77"));
        assert!(output.contains("Test Obligation"));
    }

    #[test]
    fn test_sap_legal_roundtrip() {
        let importer = SapLegalImporter::new();
        let exporter = SapLegalExporter::new();

        let original_json = r#"{
            "metadata": {
                "document_id": "SAP-001",
                "title": "Test Contract",
                "document_type": "contract",
                "legal_entity": "Test Corp",
                "jurisdiction": "US",
                "status": "active"
            },
            "obligations": [
                {
                    "obligation_id": "OBL-001",
                    "title": "Reporting Obligation",
                    "obligation_type": "reporting",
                    "description": "Quarterly reports",
                    "trigger_conditions": [],
                    "responsible_party": "Company",
                    "counterparty": null,
                    "due_date_rule": null,
                    "deadline_days": 90,
                    "penalty": null,
                    "custom_attributes": {}
                }
            ],
            "clauses": []
        }"#;

        let (statutes, _) = importer.import(original_json).unwrap();
        let (output, _) = exporter.export(&statutes).unwrap();

        let original: serde_json::Value = serde_json::from_str(original_json).unwrap();
        let written: SapLegalDocument = serde_json::from_str(&output).unwrap();
        assert_eq!(
            serde_json::to_value(&written.metadata.legal_entity).unwrap(),
            original["metadata"]["legal_entity"]
        );
        assert_eq!(written.metadata.document_id, "SAP-001");
        assert_eq!(written.metadata.created_date, None);
        assert_eq!(written.obligations.len(), 1);
        let obligation = &written.obligations[0];
        assert_eq!(obligation.obligation_type, "reporting");
        assert_eq!(obligation.responsible_party, "Company");
        assert_eq!(obligation.deadline_days, Some(90));
        assert_eq!(
            statutes[0].effect.effect_type,
            EffectType::Obligation,
            "a reporting obligation is an obligation"
        );
    }

    #[test]
    fn the_placeholders_of_0_1_6_are_left_out() {
        // The shape of the document that SapLegalExporter::export of 0.1.6
        // builds (its source, commit 071089f).
        let document = |jurisdiction: &str| {
            format!(
                r#"{{"metadata": {{"document_id": "SAP-DOC-001", "title": "Exported Legal Document",
                "document_type": "contract", "legal_entity": "Default Entity",
                "jurisdiction": "{jurisdiction}", "status": "active"}},
              "obligations": [{{"obligation_id": "o", "title": "t", "obligation_type": "delivery",
                "description": "d", "trigger_conditions": [], "responsible_party": "DefaultParty",
                "counterparty": null, "due_date_rule": null, "deadline_days": null,
                "penalty": null, "custom_attributes": {{}}}}], "clauses": []}}"#
            )
        };
        let importer = SapLegalImporter::new();
        let (statutes, _) = importer.import(&document("DE")).unwrap();
        assert_eq!(statutes[0].jurisdiction.as_deref(), Some("DE"));
        assert_eq!(statutes[0].effect.effect_type, EffectType::Grant);
        for name in ["responsible_party", "legal_entity", "sap_document_id"] {
            assert!(!statutes[0].effect.parameters.contains_key(name), "{name}");
        }
        let (statutes, report) = importer.import(&document("US")).unwrap();
        assert_eq!(statutes[0].jurisdiction, None);
        assert!(report.warnings.iter().any(|w| w.contains("'US'")));
    }

    #[test]
    fn clauses_and_conditions_are_written_back() {
        let source = r#"{"metadata": {"document_id": "D", "title": "T", "document_type": "contract",
            "legal_entity": "E", "jurisdiction": "DE", "status": "draft"},
          "obligations": [],
          "clauses": [{"clause_id": "c", "clause_type": "liability", "title": "Cap", "text": "t",
            "conditions": [{"description": "the loss is indirect", "field": "custom",
              "operator": "text", "value": "the loss is indirect", "data_type": "text"}]}]}"#;
        let (statutes, _) = SapLegalImporter::new().import(source).unwrap();
        assert_eq!(
            statutes[0].preconditions,
            [Condition::custom("the loss is indirect")]
        );
        let (output, _) = SapLegalExporter::new().export(&statutes).unwrap();
        let written: SapLegalDocument = serde_json::from_str(&output).unwrap();
        assert_eq!(written.clauses.len(), 1);
        assert_eq!(
            written.clauses[0].conditions[0].description,
            "the loss is indirect"
        );
    }
}
