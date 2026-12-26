//! Statutes with what the reporting formats require, to measure what a
//! format carries and to test the exporters.

use crate::LegalFormat;
use legalis_core::Statute;

/// `statute` with the effect parameters without which `format` is not
/// written; other formats get it unchanged.
pub(crate) fn for_format(statute: &Statute, format: LegalFormat) -> Statute {
    let parameters: &[(&str, &str)] = match format {
        LegalFormat::Xbrl => &[
            ("concept", "fx:Item"),
            ("concept_namespace", "urn:fx"),
            ("value", "yes"),
            ("entity", "Entity"),
            ("entity_scheme", "urn:fx"),
            ("schema", "fx.xsd"),
            ("start_date", "2001-02-03"),
            ("end_date", "2001-02-04"),
        ],
        LegalFormat::MiFID2 => &[
            ("report_id", "R"),
            ("entity_lei", "5493001KJTIIGC8Y1R12"),
            ("period", "P"),
            ("submission_date", "2001-02-05"),
            ("competent_authority", "A"),
            ("transaction_id", "T"),
            ("trading_datetime", "2001-02-03T04:05:06Z"),
            ("instrument_id", "GB0002374006"),
            ("buy_sell", "BUY"),
            ("quantity", "1"),
            ("price", "1"),
            ("venue", "XLON"),
        ],
        LegalFormat::Basel3 => &[
            ("report_id", "R"),
            ("bank_lei", "5493001KJTIIGC8Y1R12"),
            ("reporting_date", "2001-02-03"),
            ("supervisor", "A"),
            ("capital_type", "CET1"),
            ("minimum_ratio", "4.5"),
        ],
        LegalFormat::RegML => &[
            ("regulation_id", "R"),
            ("regulation_title", "T"),
            ("authority", "A"),
        ],
        LegalFormat::FinReg => &[
            ("document_id", "D"),
            ("document_title", "T"),
            ("framework", "F"),
            ("version", "1"),
        ],
        LegalFormat::SapLegal => &[
            ("sap_document_id", "D"),
            ("sap_document_title", "T"),
            ("sap_document_type", "contract"),
            ("legal_entity", "E"),
            ("sap_status", "draft"),
            ("responsible_party", "P"),
        ],
        LegalFormat::DocuSign => &[("signer_email", "a@b.example"), ("signer_name", "N")],
        _ => &[],
    };
    let mut statute = statute.clone();
    if matches!(
        format,
        LegalFormat::Basel3 | LegalFormat::RegML | LegalFormat::FinReg | LegalFormat::SapLegal
    ) {
        statute.jurisdiction.get_or_insert_with(|| "XX".to_string());
    }
    for (name, value) in parameters {
        statute
            .effect
            .parameters
            .entry((*name).to_string())
            .or_insert_with(|| (*value).to_string());
    }
    statute
}
