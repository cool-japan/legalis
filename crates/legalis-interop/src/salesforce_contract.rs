//! Salesforce Contract format support.
//!
//! Salesforce Contract Management (part of Salesforce CPQ) handles:
//! - Contract lifecycle management
//! - Pricing and quoting
//! - Contract terms and conditions
//! - Approval workflows
//! - Contract amendments and renewals
//!
//! This module provides bidirectional conversion between Salesforce Contract
//! format and legalis_core::Statute format.
//!
//! The fields of the contract record come from the effect parameters
//! `salesforce_contract_id`, `salesforce_contract_number`,
//! `salesforce_account_id`, `salesforce_status`, `salesforce_start_date`,
//! `salesforce_contract_term` (months), `salesforce_owner_id` and
//! `salesforce_special_terms`, which the importer sets. The exporter leaves
//! what is not there empty and names it in a warning. The trigger condition of
//! a term is an expression such as `age >= 18 AND member EXISTS`.

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    condition_expr, loss, prose, report_fields, xml_write,
};
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Salesforce Contract document structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalesforceContract {
    /// Contract metadata
    #[serde(rename = "attributes")]
    pub attributes: SalesforceAttributes,
    /// Contract ID (Salesforce record ID)
    #[serde(rename = "Id")]
    pub id: String,
    /// Contract number
    #[serde(rename = "ContractNumber")]
    pub contract_number: String,
    /// Account ID
    #[serde(rename = "AccountId")]
    pub account_id: String,
    /// Status (Draft, InApproval, Activated, Expired)
    #[serde(rename = "Status")]
    pub status: String,
    /// Start date (YYYY-MM-DD)
    #[serde(rename = "StartDate")]
    pub start_date: String,
    /// Contract term (in months)
    #[serde(rename = "ContractTerm")]
    pub contract_term: i32,
    /// Owner ID
    #[serde(rename = "OwnerId")]
    pub owner_id: String,
    /// Special terms
    #[serde(rename = "SpecialTerms", skip_serializing_if = "Option::is_none")]
    pub special_terms: Option<String>,
    /// Contract terms (custom)
    #[serde(rename = "ContractTerms__c", skip_serializing_if = "Option::is_none")]
    pub contract_terms: Option<Vec<SalesforceContractTerm>>,
    /// Contract clauses (custom)
    #[serde(rename = "ContractClauses__c", skip_serializing_if = "Option::is_none")]
    pub contract_clauses: Option<Vec<SalesforceContractClause>>,
}

/// Salesforce API attributes
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalesforceAttributes {
    /// Object type
    #[serde(rename = "type")]
    pub object_type: String,
    /// API URL
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Salesforce contract term (custom object)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalesforceContractTerm {
    /// Term ID
    #[serde(rename = "Id")]
    pub id: String,
    /// Term type (Payment, Delivery, Service Level, etc.)
    #[serde(rename = "TermType__c")]
    pub term_type: String,
    /// Term description
    #[serde(rename = "Description__c")]
    pub description: String,
    /// Obligation party
    #[serde(rename = "ObligationParty__c")]
    pub obligation_party: String,
    /// Trigger condition
    #[serde(
        rename = "TriggerCondition__c",
        skip_serializing_if = "Option::is_none"
    )]
    pub trigger_condition: Option<String>,
    /// Due date (in days from trigger)
    #[serde(rename = "DueDays__c", skip_serializing_if = "Option::is_none")]
    pub due_days: Option<i32>,
    /// Penalty for breach
    #[serde(rename = "Penalty__c", skip_serializing_if = "Option::is_none")]
    pub penalty: Option<String>,
}

/// Salesforce contract clause (custom object)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SalesforceContractClause {
    /// Clause ID
    #[serde(rename = "Id")]
    pub id: String,
    /// Clause type (Indemnity, Warranty, Limitation, etc.)
    #[serde(rename = "ClauseType__c")]
    pub clause_type: String,
    /// Clause title
    #[serde(rename = "Title__c")]
    pub title: String,
    /// Clause text
    #[serde(rename = "ClauseText__c")]
    pub clause_text: String,
    /// Standard clause indicator
    #[serde(rename = "IsStandard__c")]
    pub is_standard: bool,
    /// Risk level (Low, Medium, High)
    #[serde(rename = "RiskLevel__c", skip_serializing_if = "Option::is_none")]
    pub risk_level: Option<String>,
}

/// Salesforce Contract importer
pub struct SalesforceContractImporter;

impl SalesforceContractImporter {
    /// Creates a new Salesforce Contract importer
    pub fn new() -> Self {
        Self
    }

    fn parse_salesforce_contract(&self, source: &str) -> InteropResult<SalesforceContract> {
        serde_json::from_str(source).map_err(|e| {
            InteropError::ParseError(format!("Failed to parse Salesforce Contract JSON: {}", e))
        })
    }

    fn convert_term_to_statute(
        &self,
        term: &SalesforceContractTerm,
        report: &mut ConversionReport,
    ) -> Statute {
        let effect_type = match term.term_type.as_str() {
            "Payment" => EffectType::Obligation,
            "Delivery" => EffectType::Grant,
            "Service Level" => EffectType::Obligation,
            "Warranty" => EffectType::Grant,
            "Termination" => EffectType::Revoke,
            "Restriction" => EffectType::Prohibition,
            "Monetary Transfer" => EffectType::MonetaryTransfer,
            "Status Change" => EffectType::StatusChange,
            "Custom" => EffectType::Custom,
            other => {
                report.add_warning(format!(
                    "term '{}' has an unknown type ('{other}'); it is imported as an obligation",
                    term.id
                ));
                EffectType::Obligation
            }
        };

        let mut effect = Effect::new(effect_type, &term.description);
        effect.parameters.insert(
            "obligation_party".to_string(),
            term.obligation_party.clone(),
        );
        effect
            .parameters
            .insert("term_type".to_string(), term.term_type.clone());

        if let Some(due_days) = term.due_days {
            effect
                .parameters
                .insert("due_days".to_string(), due_days.to_string());
        }

        if let Some(penalty) = &term.penalty {
            effect
                .parameters
                .insert("penalty".to_string(), penalty.clone());
        }

        let mut statute = Statute::new(&term.id, &term.description, effect);

        // Add trigger condition if present
        if let Some(trigger) = &term.trigger_condition {
            if trigger.starts_with('[') && trigger.ends_with(']') {
                // Up to 0.1.6 the export wrote its own data structures here.
                report.add_unsupported(format!(
                    "the trigger condition of term '{}' is kept as text: {}",
                    term.id,
                    condition_expr::excerpt(trigger)
                ));
                statute = statute.with_precondition(Condition::custom(trigger));
            } else {
                statute.preconditions =
                    xml_write::preconditions(prose::expression(trigger, report));
            }
        }

        statute
    }

    fn convert_clause_to_statute(
        &self,
        clause: &SalesforceContractClause,
        report: &mut ConversionReport,
    ) -> Statute {
        let effect_type = match clause.clause_type.as_str() {
            "Indemnity" | "Warranty" => EffectType::Grant,
            "Limitation" | "Liability" => EffectType::Prohibition,
            "Termination" => EffectType::Revoke,
            other => {
                report.add_warning(format!(
                    "clause '{}' has an unknown type ('{other}'); it is imported as a grant",
                    clause.id
                ));
                EffectType::Grant
            }
        };

        let mut effect = Effect::new(effect_type, &clause.title);
        effect
            .parameters
            .insert("clause_text".to_string(), clause.clause_text.clone());
        effect
            .parameters
            .insert("clause_type".to_string(), clause.clause_type.clone());
        effect
            .parameters
            .insert("is_standard".to_string(), clause.is_standard.to_string());

        if let Some(risk_level) = &clause.risk_level {
            effect
                .parameters
                .insert("risk_level".to_string(), risk_level.clone());
        }

        let mut statute = Statute::new(&clause.id, &clause.title, effect);
        statute.preconditions = prose::conditions(&clause.clause_text, report);
        statute
    }
}

impl Default for SalesforceContractImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for SalesforceContractImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::SalesforceContract
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let contract = self.parse_salesforce_contract(source)?;
        let mut report =
            ConversionReport::new(LegalFormat::SalesforceContract, LegalFormat::Legalis);
        let mut statutes = Vec::new();

        // Convert contract terms
        if let Some(terms) = &contract.contract_terms {
            for term in terms {
                statutes.push(self.convert_term_to_statute(term, &mut report));
            }
        }

        // Convert contract clauses
        if let Some(clauses) = &contract.contract_clauses {
            for clause in clauses {
                statutes.push(self.convert_clause_to_statute(clause, &mut report));
            }
        }

        // The values of the contract as a whole.
        let term = Some(contract.contract_term).filter(|&months| months > 0);
        let values = [
            ("salesforce_contract_id", Some(contract.id.clone())),
            (
                "salesforce_contract_number",
                Some(contract.contract_number.clone()),
            ),
            ("salesforce_account_id", Some(contract.account_id.clone())),
            ("salesforce_status", Some(contract.status.clone())),
            ("salesforce_start_date", Some(contract.start_date.clone())),
            (
                "salesforce_contract_term",
                term.map(|months| months.to_string()),
            ),
            ("salesforce_owner_id", Some(contract.owner_id.clone())),
            ("salesforce_special_terms", contract.special_terms.clone()),
        ];
        for statute in &mut statutes {
            for (name, value) in &values {
                if let Some(value) = value.as_ref().filter(|v| !v.is_empty()) {
                    statute
                        .effect
                        .parameters
                        .insert((*name).to_string(), value.clone());
                }
            }
        }

        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning(
                "No contract terms or clauses found in Salesforce Contract".to_string(),
            );
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Try to parse as JSON and check for Salesforce Contract specific fields
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source)
            && let Some(obj) = value.as_object()
        {
            return obj.contains_key("Id")
                && obj.contains_key("ContractNumber")
                && obj.contains_key("AccountId")
                && obj
                    .get("attributes")
                    .and_then(|a| a.get("type"))
                    .and_then(|t| t.as_str())
                    .map(|t| t == "Contract")
                    .unwrap_or(false);
        }
        false
    }
}

/// Salesforce Contract exporter
pub struct SalesforceContractExporter;

impl SalesforceContractExporter {
    /// Creates a new Salesforce Contract exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_statute_to_term(
        &self,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> InteropResult<SalesforceContractTerm> {
        let own = |name| report_fields::optional(statute, name);
        // The type that the term was read with, when it says the effect.
        let kinds: &[&str] = match statute.effect.effect_type {
            EffectType::Grant => &["Delivery", "Warranty"],
            EffectType::Obligation => &["Payment", "Service Level"],
            EffectType::Prohibition => &["Restriction"],
            EffectType::Revoke => &["Termination"],
            EffectType::MonetaryTransfer => &["Monetary Transfer"],
            EffectType::StatusChange => &["Status Change"],
            EffectType::Custom => &["Custom"],
        };
        let term_type = own("term_type")
            .filter(|kind| kinds.contains(kind))
            .or(kinds.first().copied())
            .unwrap_or_default();

        let obligation_party = own("obligation_party").unwrap_or_default().to_string();
        if obligation_party.is_empty() {
            report.add_warning(format!(
                "statute '{}' names no obligation_party; the term is written without one",
                statute.id
            ));
        }
        let due_days = own("due_days")
            .map(|text| {
                text.parse::<i32>().map_err(|_| {
                    report_fields::invalid(statute, "'due_days' is not a whole number")
                })
            })
            .transpose()?;
        let penalty = own("penalty").map(str::to_string);
        loss::text_conditions(statute, report)?;
        let trigger_condition = xml_write::expression(statute)?;

        Ok(SalesforceContractTerm {
            id: statute.id.clone(),
            term_type: term_type.to_string(),
            description: statute.title.clone(),
            obligation_party,
            trigger_condition,
            due_days,
            penalty,
        })
    }
}

impl Default for SalesforceContractExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl SalesforceContractExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report =
            ConversionReport::new(LegalFormat::Legalis, LegalFormat::SalesforceContract);

        let terms: Vec<SalesforceContractTerm> = statutes
            .iter()
            .map(|s| self.convert_statute_to_term(s, &mut report))
            .collect::<InteropResult<_>>()?;

        // A record that is not known stays empty; none is made up.
        let mut missing = Vec::new();
        let mut value = |name: &'static str| -> InteropResult<String> {
            let value = report_fields::agreed(statutes, name)?;
            if value.is_none() {
                missing.push(name);
            }
            Ok(value.unwrap_or_default())
        };

        let contract = SalesforceContract {
            attributes: SalesforceAttributes {
                object_type: "Contract".to_string(),
                url: None,
            },
            id: value("salesforce_contract_id")?,
            contract_number: value("salesforce_contract_number")?,
            account_id: value("salesforce_account_id")?,
            status: value("salesforce_status")?,
            start_date: value("salesforce_start_date")?,
            contract_term: match value("salesforce_contract_term")?.as_str() {
                "" => 0,
                months => months.parse().map_err(|_| {
                    InteropError::ValidationError(format!(
                        "'salesforce_contract_term' is not a number of months: '{months}'"
                    ))
                })?,
            },
            owner_id: value("salesforce_owner_id")?,
            special_terms: report_fields::agreed(statutes, "salesforce_special_terms")?,
            contract_terms: Some(terms),
            contract_clauses: None,
        };

        if !missing.is_empty() {
            report.add_warning(format!(
                "the contract record is incomplete; no statute has the effect parameters {}",
                missing.join(", ")
            ));
        }

        let json = serde_json::to_string_pretty(&contract).map_err(|e| {
            InteropError::SerializationError(format!("JSON serialization failed: {}", e))
        })?;

        report.statutes_converted = statutes.len();

        if statutes.len() > 20 {
            report.add_warning(format!(
                "Exported {} statutes as Salesforce contract terms",
                statutes.len()
            ));
        }

        Ok((json, report))
    }
}

impl FormatExporter for SalesforceContractExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::SalesforceContract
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
    use legalis_core::{Effect, EffectType, Statute};

    #[test]
    fn test_salesforce_contract_validate() {
        let importer = SalesforceContractImporter::new();

        let valid_json = r#"{
            "attributes": {
                "type": "Contract"
            },
            "Id": "800xx000000001",
            "ContractNumber": "C-00001",
            "AccountId": "001xx000000001",
            "Status": "Draft",
            "StartDate": "2024-01-01",
            "ContractTerm": 12,
            "OwnerId": "005xx000000001"
        }"#;

        assert!(importer.validate(valid_json));

        let invalid_json = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid_json));
    }

    #[test]
    fn test_salesforce_contract_import() {
        let importer = SalesforceContractImporter::new();

        let json = r#"{
            "attributes": {
                "type": "Contract"
            },
            "Id": "800xx000000001",
            "ContractNumber": "C-00001",
            "AccountId": "001xx000000001",
            "Status": "Activated",
            "StartDate": "2024-01-01",
            "ContractTerm": 12,
            "OwnerId": "005xx000000001",
            "ContractTerms__c": [
                {
                    "Id": "TERM-001",
                    "TermType__c": "Payment",
                    "Description__c": "Monthly payment obligation",
                    "ObligationParty__c": "Customer",
                    "DueDays__c": 30
                }
            ]
        }"#;

        let (statutes, report) = importer.import(json).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "TERM-001");
    }

    #[test]
    fn test_salesforce_contract_export() {
        let exporter = SalesforceContractExporter::new();

        let statute = Statute::new(
            "test-term",
            "Test Payment Term",
            Effect::new(EffectType::Obligation, "Payment due")
                .with_parameter("salesforce_contract_id", "SFDC-CONTRACT-001"),
        );

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("SFDC-CONTRACT-001"));
        assert!(output.contains("Test Payment Term"));
        // What no statute says is not in the record.
        for invented in ["ACCT-001", "C-001\"", "OWNER-001", "Customer"] {
            assert!(!output.contains(invented), "{invented}\n{output}");
        }
        let warnings = report.warnings.join("\n");
        assert!(warnings.contains("salesforce_account_id"), "{warnings}");
        assert!(!warnings.contains("salesforce_contract_id"), "{warnings}");
    }

    #[test]
    fn test_salesforce_contract_roundtrip() {
        let importer = SalesforceContractImporter::new();
        let exporter = SalesforceContractExporter::new();

        let original_json = r#"{
            "attributes": {
                "type": "Contract"
            },
            "Id": "800xx000000001",
            "ContractNumber": "C-00001",
            "AccountId": "001xx000000001",
            "Status": "Activated",
            "StartDate": "2024-01-01",
            "ContractTerm": 12,
            "OwnerId": "005xx000000001",
            "ContractTerms__c": [
                {
                    "Id": "TERM-001",
                    "TermType__c": "Delivery",
                    "Description__c": "Product delivery",
                    "ObligationParty__c": "Vendor"
                }
            ]
        }"#;

        let (statutes, _) = importer.import(original_json).unwrap();
        let (output, _) = exporter.export(&statutes).unwrap();

        // Verify the exported JSON is valid
        let contract: SalesforceContract = serde_json::from_str(&output).unwrap();
        assert!(contract.contract_terms.is_some());
        assert_eq!(contract.contract_terms.unwrap().len(), 1);
    }
}
