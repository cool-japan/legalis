//! DocuSign envelope format support.
//!
//! DocuSign is an electronic signature and digital transaction management platform.
//! This module handles:
//! - Envelope structure and recipients
//! - Document tabs and fields
//! - Routing and signing workflow
//! - Envelope status and events
//!
//! This module converts between the JSON of an envelope and
//! [`legalis_core::Statute`]; it does not talk to DocuSign. An export needs
//! the effect parameters `signer_email` (an RFC 5322 address) and
//! `signer_name` of every statute. `envelope_id`, `envelope_status`,
//! `email_subject`, `documents` and `carbon_copies` (both JSON) are written
//! when they are there; no document, subject or id is made up.

use crate::report_fields;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// DocuSign envelope structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignEnvelope {
    /// Envelope ID
    #[serde(rename = "envelopeId")]
    pub envelope_id: String,
    /// Envelope status (created, sent, delivered, signed, completed, declined, voided)
    pub status: String,
    /// Email subject
    #[serde(rename = "emailSubject")]
    pub email_subject: String,
    /// Documents in the envelope
    pub documents: Vec<DocuSignDocument>,
    /// Recipients (signers, carbon copies, etc.)
    pub recipients: DocuSignRecipients,
    /// Custom fields
    #[serde(rename = "customFields", skip_serializing_if = "Option::is_none")]
    pub custom_fields: Option<DocuSignCustomFields>,
}

/// DocuSign document
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignDocument {
    /// Document ID
    #[serde(rename = "documentId")]
    pub document_id: String,
    /// Document name
    pub name: String,
    /// File extension
    #[serde(rename = "fileExtension")]
    pub file_extension: String,
    /// Document order
    pub order: String,
    /// Pages count
    pub pages: Option<String>,
}

/// DocuSign recipients container
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignRecipients {
    /// Signers
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signers: Option<Vec<DocuSignSigner>>,
    /// Carbon copy recipients
    #[serde(rename = "carbonCopies", skip_serializing_if = "Option::is_none")]
    pub carbon_copies: Option<Vec<DocuSignCarbonCopy>>,
}

/// DocuSign signer
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignSigner {
    /// Recipient ID
    #[serde(rename = "recipientId")]
    pub recipient_id: String,
    /// Email address
    pub email: String,
    /// Name
    pub name: String,
    /// Routing order
    #[serde(rename = "routingOrder")]
    pub routing_order: String,
    /// Status
    pub status: Option<String>,
    /// Tabs (signature fields, text fields, etc.)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tabs: Option<DocuSignTabs>,
}

/// DocuSign carbon copy recipient
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignCarbonCopy {
    /// Recipient ID
    #[serde(rename = "recipientId")]
    pub recipient_id: String,
    /// Email address
    pub email: String,
    /// Name
    pub name: String,
    /// Routing order
    #[serde(rename = "routingOrder")]
    pub routing_order: String,
}

/// DocuSign tabs (fields)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignTabs {
    /// Signature tabs
    #[serde(rename = "signHereTabs", skip_serializing_if = "Option::is_none")]
    pub sign_here_tabs: Option<Vec<DocuSignTab>>,
    /// Text tabs
    #[serde(rename = "textTabs", skip_serializing_if = "Option::is_none")]
    pub text_tabs: Option<Vec<DocuSignTab>>,
    /// Date tabs
    #[serde(rename = "dateSignedTabs", skip_serializing_if = "Option::is_none")]
    pub date_signed_tabs: Option<Vec<DocuSignTab>>,
}

/// DocuSign tab (field)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignTab {
    /// Tab label
    #[serde(rename = "tabLabel")]
    pub tab_label: String,
    /// Document ID
    #[serde(rename = "documentId")]
    pub document_id: String,
    /// Page number
    #[serde(rename = "pageNumber", skip_serializing_if = "Option::is_none")]
    pub page_number: Option<String>,
    /// Required
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<String>,
}

/// DocuSign custom fields
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignCustomFields {
    /// Text custom fields
    #[serde(rename = "textCustomFields", skip_serializing_if = "Option::is_none")]
    pub text_custom_fields: Option<Vec<DocuSignTextField>>,
}

/// DocuSign text field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocuSignTextField {
    /// Field ID
    #[serde(rename = "fieldId")]
    pub field_id: String,
    /// Name
    pub name: String,
    /// Value
    pub value: String,
}

/// DocuSign importer
pub struct DocuSignImporter;

impl DocuSignImporter {
    /// Creates a new DocuSign importer
    pub fn new() -> Self {
        Self
    }

    fn parse_docusign(&self, source: &str) -> InteropResult<DocuSignEnvelope> {
        serde_json::from_str(source).map_err(|e| {
            InteropError::ParseError(format!("Failed to parse DocuSign envelope JSON: {}", e))
        })
    }

    fn convert_signer_to_statute(&self, signer: &DocuSignSigner) -> InteropResult<Statute> {
        let mut effect = Effect::new(EffectType::Obligation, "Sign document");
        effect
            .parameters
            .insert("signer_email".to_string(), signer.email.clone());
        effect
            .parameters
            .insert("signer_name".to_string(), signer.name.clone());
        effect
            .parameters
            .insert("routing_order".to_string(), signer.routing_order.clone());

        if let Some(status) = &signer.status {
            effect
                .parameters
                .insert("status".to_string(), status.clone());
        }

        // Add tab information
        if let Some(tabs) = &signer.tabs {
            effect.parameters.insert("tabs".to_string(), json_of(tabs)?);
            if let Some(sign_tabs) = &tabs.sign_here_tabs {
                effect
                    .parameters
                    .insert("signature_tabs".to_string(), sign_tabs.len().to_string());
            }
            if let Some(text_tabs) = &tabs.text_tabs {
                effect
                    .parameters
                    .insert("text_tabs".to_string(), text_tabs.len().to_string());
            }
        }

        Ok(Statute::new(&signer.recipient_id, &signer.name, effect))
    }
}

/// The kinds of recipients in the envelope that [`DocuSignRecipients`] has no
/// field for, such as `witnesses` or `inPersonSigners`, with their number.
fn other_recipients(source: &str) -> Vec<(String, usize)> {
    #[derive(Deserialize)]
    struct Envelope {
        recipients: std::collections::BTreeMap<String, serde_json::Value>,
    }
    let Ok(envelope) = serde_json::from_str::<Envelope>(source) else {
        return Vec::new();
    };
    let known = ["signers", "carbonCopies"];
    let kinds = envelope.recipients.into_iter();
    kinds
        .filter(|(kind, _)| !known.contains(&kind.as_str()))
        .filter_map(|(kind, value)| Some((kind, value.as_array()?.len())))
        .filter(|&(_, count)| count > 0)
        .collect()
}

impl Default for DocuSignImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for DocuSignImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::DocuSign
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let envelope = self.parse_docusign(source)?;
        let mut report = ConversionReport::new(LegalFormat::DocuSign, LegalFormat::Legalis);
        let mut statutes = Vec::new();

        // Convert signers to statutes (signing obligations)
        if let Some(signers) = envelope.recipients.signers {
            for signer in &signers {
                statutes.push(self.convert_signer_to_statute(signer)?);
            }
        }

        // The values of the envelope as a whole.
        let mut values = vec![
            ("envelope_id", envelope.envelope_id.clone()),
            ("envelope_status", envelope.status.clone()),
            ("email_subject", envelope.email_subject.clone()),
        ];
        if !envelope.documents.is_empty() {
            values.push(("documents", json_of(&envelope.documents)?));
        }
        if let Some(copies) = &envelope.recipients.carbon_copies {
            values.push(("carbon_copies", json_of(copies)?));
        }
        for statute in &mut statutes {
            for (name, value) in &values {
                if !value.is_empty() {
                    statute
                        .effect
                        .parameters
                        .insert((*name).to_string(), value.clone());
                }
            }
        }
        if envelope.custom_fields.is_some() {
            report.add_unsupported("the custom fields of the envelope are not read");
        }

        for (kind, count) in other_recipients(source) {
            report.add_unsupported(format!(
                "{count} recipient(s) of the kind '{kind}' are not imported"
            ));
        }

        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No signers found in DocuSign envelope".to_string());
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Try to parse as JSON and check for DocuSign specific fields
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source)
            && let Some(obj) = value.as_object()
        {
            return obj.contains_key("envelopeId")
                && obj.contains_key("status")
                && obj.contains_key("recipients");
        }
        false
    }
}

/// DocuSign exporter
pub struct DocuSignExporter;

impl DocuSignExporter {
    /// Creates a new DocuSign exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_statute_to_signer(
        &self,
        statute: &Statute,
        routing_order: usize,
    ) -> InteropResult<DocuSignSigner> {
        let email = report_fields::need(statute, "signer_email")?;
        if !report_fields::is_email(email) {
            return Err(report_fields::invalid(
                statute,
                format!("signer_email '{email}' is no e-mail address (RFC 5322)"),
            ));
        }
        let tabs = report_fields::optional(statute, "tabs")
            .map(|text| value_of::<DocuSignTabs>(statute, "tabs", text))
            .transpose()?;

        Ok(DocuSignSigner {
            recipient_id: statute.id.clone(),
            email: email.to_string(),
            name: report_fields::need(statute, "signer_name")?.to_string(),
            routing_order: report_fields::optional(statute, "routing_order")
                .map_or_else(|| routing_order.to_string(), str::to_string),
            status: statute.effect.parameters.get("status").cloned(),
            tabs,
        })
    }
}

fn json_of<T: Serialize>(value: &T) -> InteropResult<String> {
    serde_json::to_string(value)
        .map_err(|e| InteropError::SerializationError(format!("JSON serialization failed: {}", e)))
}

fn value_of<T: for<'de> Deserialize<'de>>(
    statute: &Statute,
    name: &str,
    text: &str,
) -> InteropResult<T> {
    serde_json::from_str(text)
        .map_err(|e| report_fields::invalid(statute, format!("'{name}' cannot be read: {e}")))
}

impl Default for DocuSignExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl DocuSignExporter {
    /// Writes the envelope definition. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::DocuSign);

        let signers = statutes
            .iter()
            .enumerate()
            .map(|(i, s)| self.convert_statute_to_signer(s, i + 1))
            .collect::<InteropResult<Vec<_>>>()?;

        let agreed = |name| report_fields::agreed(statutes, name);
        let first = statutes.first();
        let documents: Vec<DocuSignDocument> = match (agreed("documents")?, first) {
            (Some(text), Some(first)) => value_of(first, "documents", &text)?,
            _ => Vec::new(),
        };
        let carbon_copies = match (agreed("carbon_copies")?, first) {
            (Some(text), Some(first)) => Some(value_of(first, "carbon_copies", &text)?),
            _ => None,
        };
        if documents.is_empty() {
            report.add_warning(
                "the envelope has no document to sign; add one before sending it".to_string(),
            );
        }
        let email_subject = agreed("email_subject")?.unwrap_or_default();
        if email_subject.is_empty() {
            report.add_warning(
                "the envelope has no e-mail subject; DocuSign needs one to send it".to_string(),
            );
        }

        let envelope = DocuSignEnvelope {
            // DocuSign gives the id when it creates the envelope.
            envelope_id: agreed("envelope_id")?.unwrap_or_default(),
            // A definition that has not been sent is a draft.
            status: agreed("envelope_status")?.unwrap_or_else(|| "created".to_string()),
            email_subject,
            documents,
            recipients: DocuSignRecipients {
                signers: Some(signers),
                carbon_copies,
            },
            custom_fields: None,
        };

        let json = serde_json::to_string_pretty(&envelope).map_err(|e| {
            InteropError::SerializationError(format!("JSON serialization failed: {}", e))
        })?;

        report.statutes_converted = statutes.len();

        Ok((json, report))
    }
}

impl FormatExporter for DocuSignExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::DocuSign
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
    fn test_docusign_validate() {
        let importer = DocuSignImporter::new();

        let valid_json = r#"{
            "envelopeId": "abc123",
            "status": "sent",
            "emailSubject": "Please sign",
            "documents": [],
            "recipients": {
                "signers": []
            }
        }"#;

        assert!(importer.validate(valid_json));

        let invalid_json = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid_json));
    }

    #[test]
    fn test_docusign_import() {
        let importer = DocuSignImporter::new();

        let json = r#"{
            "envelopeId": "abc123",
            "status": "sent",
            "emailSubject": "Please sign this contract",
            "documents": [
                {
                    "documentId": "1",
                    "name": "Contract.pdf",
                    "fileExtension": "pdf",
                    "order": "1"
                }
            ],
            "recipients": {
                "signers": [
                    {
                        "recipientId": "1",
                        "email": "john@example.com",
                        "name": "John Doe",
                        "routingOrder": "1",
                        "status": "sent"
                    }
                ]
            }
        }"#;

        let (statutes, report) = importer.import(json).unwrap();
        assert_eq!(statutes.len(), 1);
        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes[0].id, "1");
    }

    #[test]
    fn test_docusign_export() {
        let exporter = DocuSignExporter::new();

        let mut statute = Statute::new(
            "signer-1",
            "Signature",
            Effect::new(EffectType::Obligation, "Sign document"),
        );
        statute
            .effect
            .parameters
            .insert("signer_name".to_string(), "John Doe".to_string());
        assert!(exporter.export(std::slice::from_ref(&statute)).is_err());
        statute
            .effect
            .parameters
            .insert("signer_email".to_string(), "not an address".to_string());
        assert!(exporter.export(std::slice::from_ref(&statute)).is_err());
        statute
            .effect
            .parameters
            .insert("signer_email".to_string(), "john@example.org".to_string());

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(!output.contains("ENV-001") && !output.contains("Legal Document"));
        assert!(output.contains("John Doe"));
    }

    #[test]
    fn test_docusign_roundtrip() {
        let importer = DocuSignImporter::new();
        let exporter = DocuSignExporter::new();

        let original_json = r#"{
            "envelopeId": "abc123",
            "status": "sent",
            "emailSubject": "Sign contract",
            "documents": [],
            "recipients": {
                "signers": [
                    {
                        "recipientId": "1",
                        "email": "alice@example.com",
                        "name": "Alice Smith",
                        "routingOrder": "1"
                    }
                ]
            }
        }"#;

        let (statutes, _) = importer.import(original_json).unwrap();
        let (output, _) = exporter.export(&statutes).unwrap();

        // Verify the exported JSON is valid
        let envelope: DocuSignEnvelope = serde_json::from_str(&output).unwrap();
        let signers = envelope.recipients.signers.unwrap();
        assert_eq!(signers.len(), 1);
        assert_eq!(signers[0].email, "alice@example.com");
        assert_eq!(envelope.envelope_id, "abc123");
        assert_eq!(envelope.status, "sent");
        assert_eq!(envelope.email_subject, "Sign contract");
    }
}
