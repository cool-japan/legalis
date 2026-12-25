//! JSON and XML renderings of a forensic package.

use super::CourtAdmissiblePackage;
use crate::{AuditError, AuditResult, ComplianceReport};

/// Name of the JSON rendering.
const JSON_FORMAT: &str = "legalis-audit-forensic-json/2";

/// Renders `package` and `report` as JSON:
/// `{"forensic_package": .., "compliance_report": .., "export_certification": ..}`.
/// The certification names the package's own authority and export time
/// and says whether the chain verified and whether the package is signed,
/// time-stamped and witnessed (these flags describe the package; check
/// the signatures with the `verify_*` methods of
/// [`CourtAdmissiblePackage`]).
///
/// # Errors
///
/// [`AuditError::SerializationError`].
pub fn export_forensic_json_package(
    package: &CourtAdmissiblePackage,
    report: &ComplianceReport,
) -> AuditResult<String> {
    let export_data = serde_json::json!({
        "forensic_package": package,
        "compliance_report": report,
        "export_certification": {
            "certified_by": package.metadata.authority,
            "certification_date": package.exported_at,
            "integrity_verified": package.integrity.chain_verified,
            "signed": package.signature.is_some(),
            "timestamps": package.integrity.timestamps.len(),
            "witnesses": package.integrity.witness_signatures.len(),
            "format_standard": JSON_FORMAT,
        }
    });
    serde_json::to_string_pretty(&export_data).map_err(AuditError::SerializationError)
}

/// Escapes XML special characters, and replaces characters XML 1.0 cannot
/// carry (controls other than tab, line feed and carriage return) with
/// U+FFFD.
fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c.is_control() => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

fn element(xml: &mut String, indent: usize, name: &str, value: &str) {
    for _ in 0..indent {
        xml.push(' ');
    }
    xml.push('<');
    xml.push_str(name);
    xml.push('>');
    xml.push_str(&escape_xml(value));
    xml.push_str("</");
    xml.push_str(name);
    xml.push_str(">\n");
}

/// Renders `package` and `report` as XML (`ForensicAuditEvidence`
/// version 2): metadata, the compliance summary, the integrity proof
/// (Merkle root, chain check, signature, time-stamps, witnesses), the
/// records and the chain of custody of the package. Every text value is
/// escaped.
///
/// # Errors
///
/// None today; the `Result` mirrors the JSON rendering.
pub fn export_forensic_xml_package(
    package: &CourtAdmissiblePackage,
    report: &ComplianceReport,
) -> AuditResult<String> {
    let m = &package.metadata;
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<ForensicAuditEvidence version=\"2\">\n");

    xml.push_str("  <Metadata>\n");
    element(&mut xml, 4, "PackageID", &m.package_id.to_string());
    if let Some(case_ref) = &m.case_reference {
        element(&mut xml, 4, "CaseReference", case_ref);
    }
    element(&mut xml, 4, "Jurisdiction", &m.jurisdiction);
    element(&mut xml, 4, "Purpose", &m.purpose);
    element(&mut xml, 4, "Authority", &m.authority);
    element(&mut xml, 4, "Contact", &m.contact);
    element(&mut xml, 4, "LegalBasis", &m.legal_basis);
    element(
        &mut xml,
        4,
        "TimeRangeStart",
        &m.time_range.start.to_rfc3339(),
    );
    element(&mut xml, 4, "TimeRangeEnd", &m.time_range.end.to_rfc3339());
    element(&mut xml, 4, "RecordCount", &m.record_count.to_string());
    element(&mut xml, 4, "FormatVersion", &m.format_version);
    element(
        &mut xml,
        4,
        "ExportTimestamp",
        &package.exported_at.to_rfc3339(),
    );
    xml.push_str("  </Metadata>\n");

    xml.push_str("  <ComplianceSummary>\n");
    element(
        &mut xml,
        4,
        "TotalDecisions",
        &report.total_decisions.to_string(),
    );
    element(
        &mut xml,
        4,
        "AutomaticDecisions",
        &report.automatic_decisions.to_string(),
    );
    element(
        &mut xml,
        4,
        "IntegrityVerified",
        &report.integrity_verified.to_string(),
    );
    xml.push_str("  </ComplianceSummary>\n");

    let integrity = &package.integrity;
    xml.push_str("  <Integrity>\n");
    element(&mut xml, 4, "MerkleRoot", &integrity.merkle_root);
    element(
        &mut xml,
        4,
        "ChainVerified",
        &integrity.chain_verified.to_string(),
    );
    if let Some(signature) = &package.signature {
        element(&mut xml, 4, "Signature", signature);
    }
    for token in &integrity.timestamps {
        xml.push_str("    <Timestamp>\n");
        element(&mut xml, 6, "Authority", &token.authority);
        element(&mut xml, 6, "IssuedAt", &token.issued_at.to_rfc3339());
        element(&mut xml, 6, "Token", &token.token);
        xml.push_str("    </Timestamp>\n");
    }
    for witness in &integrity.witness_signatures {
        xml.push_str("    <Witness>\n");
        element(&mut xml, 6, "ID", &witness.witness_id);
        element(&mut xml, 6, "Name", &witness.witness_name);
        element(&mut xml, 6, "SignedAt", &witness.signed_at.to_rfc3339());
        element(&mut xml, 6, "Signature", &witness.signature);
        xml.push_str("    </Witness>\n");
    }
    xml.push_str("  </Integrity>\n");

    xml.push_str("  <AuditRecords>\n");
    for record in &package.records {
        xml.push_str("    <Record>\n");
        element(&mut xml, 6, "ID", &record.id.to_string());
        element(&mut xml, 6, "Timestamp", &record.timestamp.to_rfc3339());
        element(&mut xml, 6, "StatuteID", &record.statute_id);
        element(&mut xml, 6, "SubjectID", &record.subject_id.to_string());
        if let Some(previous) = &record.previous_hash {
            element(&mut xml, 6, "PreviousHash", previous);
        }
        element(&mut xml, 6, "RecordHash", &record.record_hash);
        xml.push_str("    </Record>\n");
    }
    xml.push_str("  </AuditRecords>\n");

    xml.push_str("  <ChainOfCustody>\n");
    for event in &package.chain_of_custody {
        xml.push_str("    <Event>\n");
        element(&mut xml, 6, "Timestamp", &event.timestamp.to_rfc3339());
        element(&mut xml, 6, "Type", &format!("{:?}", event.event_type));
        element(&mut xml, 6, "Actor", &event.actor);
        element(&mut xml, 6, "Role", &event.role);
        element(&mut xml, 6, "Description", &event.description);
        element(&mut xml, 6, "EvidenceHash", &event.evidence_hash);
        xml.push_str("    </Event>\n");
    }
    xml.push_str("  </ChainOfCustody>\n");

    xml.push_str("</ForensicAuditEvidence>\n");
    Ok(xml)
}

#[cfg(test)]
pub(super) fn escape_for_tests(s: &str) -> String {
    escape_xml(s)
}
