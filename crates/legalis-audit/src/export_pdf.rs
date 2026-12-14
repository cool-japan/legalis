//! PDF rendering backend (requires the `pdf` feature).

use crate::{AuditError, AuditRecord, AuditResult, ComplianceReport};
use fop_render::{PdfBuiltinFont, SimpleDocumentBuilder};
use std::path::Path;

/// Renders a compliance report to a PDF file.
pub(crate) fn render_pdf<P: AsRef<Path>>(
    records: &[AuditRecord],
    report: &ComplianceReport,
    path: P,
    title: &str,
) -> AuditResult<()> {
    let mut builder = SimpleDocumentBuilder::new(title);
    let left_margin = 20.0_f32;
    let mut y_position = 280.0_f32;

    // Title
    builder.text(
        title,
        18.0,
        left_margin,
        y_position,
        PdfBuiltinFont::HelveticaBold,
    );
    y_position -= 15.0;

    // Report summary header
    builder.text(
        "Compliance Report Summary",
        14.0,
        left_margin,
        y_position,
        PdfBuiltinFont::HelveticaBold,
    );
    y_position -= 10.0;

    // Report details
    builder.text(
        &format!("Generated: {}", report.generated_at.to_rfc3339()),
        10.0,
        left_margin,
        y_position,
        PdfBuiltinFont::Helvetica,
    );
    y_position -= 7.0;

    builder.text(
        &format!("Total Decisions: {}", report.total_decisions),
        10.0,
        left_margin,
        y_position,
        PdfBuiltinFont::Helvetica,
    );
    y_position -= 7.0;

    builder.text(
        &format!("Automatic Decisions: {}", report.automatic_decisions),
        10.0,
        left_margin,
        y_position,
        PdfBuiltinFont::Helvetica,
    );
    y_position -= 7.0;

    builder.text(
        &format!(
            "Discretionary Decisions: {}",
            report.discretionary_decisions
        ),
        10.0,
        left_margin,
        y_position,
        PdfBuiltinFont::Helvetica,
    );
    y_position -= 7.0;

    builder.text(
        &format!("Human Overrides: {}", report.human_overrides),
        10.0,
        left_margin,
        y_position,
        PdfBuiltinFont::Helvetica,
    );
    y_position -= 7.0;

    builder.text(
        &format!(
            "Integrity Verified: {}",
            if report.integrity_verified {
                "Yes"
            } else {
                "No"
            }
        ),
        10.0,
        left_margin,
        y_position,
        PdfBuiltinFont::Helvetica,
    );
    y_position -= 15.0;

    // Recent records section header
    builder.text(
        &format!("Recent Records (showing up to 20 of {})", records.len()),
        12.0,
        left_margin,
        y_position,
        PdfBuiltinFont::HelveticaBold,
    );
    y_position -= 10.0;

    // Table headers
    builder.text(
        "Timestamp",
        9.0,
        20.0,
        y_position,
        PdfBuiltinFont::HelveticaBold,
    );
    builder.text(
        "Statute ID",
        9.0,
        70.0,
        y_position,
        PdfBuiltinFont::HelveticaBold,
    );
    builder.text(
        "Result",
        9.0,
        120.0,
        y_position,
        PdfBuiltinFont::HelveticaBold,
    );
    y_position -= 7.0;

    // List records (up to 20)
    for record in records.iter().take(20) {
        if y_position < 20.0 {
            break; // Prevent writing off the page
        }

        let result_str = match &record.result {
            crate::DecisionResult::Deterministic { .. } => "Deterministic",
            crate::DecisionResult::RequiresDiscretion { .. } => "Discretionary",
            crate::DecisionResult::Void { .. } => "Void",
            crate::DecisionResult::Overridden { .. } => "Overridden",
        };

        builder.text(
            &record.timestamp.format("%Y-%m-%d %H:%M").to_string(),
            8.0,
            20.0,
            y_position,
            PdfBuiltinFont::Helvetica,
        );
        builder.text(
            &record.statute_id,
            8.0,
            70.0,
            y_position,
            PdfBuiltinFont::Helvetica,
        );
        builder.text(
            result_str,
            8.0,
            120.0,
            y_position,
            PdfBuiltinFont::Helvetica,
        );
        y_position -= 6.0;
    }

    let pdf_bytes = builder.save();

    std::fs::write(&path, pdf_bytes)
        .map_err(|e| AuditError::ExportError(format!("Failed to write PDF file: {}", e)))?;

    Ok(())
}
