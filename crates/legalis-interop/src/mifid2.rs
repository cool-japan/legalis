//! MiFID II (Markets in Financial Instruments Directive II) reporting format support.
//!
//! MiFID II is an EU legislative framework for investment intermediaries.
//! This module reads and writes transaction reports and best execution reports.
//!
//! The document of the importer and of `export` is the JSON form of
//! [`MiFID2Report`], a form of this library. It is **not** the ISO 20022
//! message `auth.016` in which transaction reports are filed with a competent
//! authority; [`MiFID2Exporter::export_auth016`] writes a part of that message.
//!
//! The exporter invents nothing. All statutes of one report need, on at least
//! one of them and without contradiction, the effect parameters `report_id`,
//! `entity_lei` (checked as ISO 17442), `period`, `submission_date` and
//! `competent_authority`; a transaction also `transaction_id`,
//! `trading_datetime` (RFC 3339), `instrument_id`, `buy_sell`, `quantity`,
//! `price` and `venue`. A missing one is an error
//! ([`InteropError::missing_field_name`]).

mod auth016;

use crate::report_fields::{day, invalid, is_isin, is_lei, lei, need, number, of_the_report};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// MiFID II report document
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiFID2Report {
    /// Report metadata
    pub metadata: MiFID2Metadata,
    /// Transaction reports
    pub transactions: Vec<MiFID2Transaction>,
    /// Best execution reports
    pub best_execution: Vec<MiFID2BestExecution>,
}

/// MiFID II metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiFID2Metadata {
    /// Report ID
    pub report_id: String,
    /// Reporting entity LEI (Legal Entity Identifier)
    pub entity_lei: String,
    /// Reporting period
    pub period: String,
    /// Submission date
    pub submission_date: String,
    /// Competent authority
    pub competent_authority: String,
}

/// MiFID II transaction report
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiFID2Transaction {
    /// Transaction ID
    pub transaction_id: String,
    /// Trading date and time
    pub trading_datetime: String,
    /// Instrument identifier (ISIN)
    pub instrument_id: String,
    /// Buy/Sell indicator
    pub buy_sell: String,
    /// Quantity
    pub quantity: f64,
    /// Price
    pub price: f64,
    /// Venue (trading venue MIC code)
    pub venue: String,
    /// Client LEI
    pub client_lei: Option<String>,
    /// Additional fields
    pub additional_fields: HashMap<String, String>,
}

/// MiFID II best execution report
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MiFID2BestExecution {
    /// Report ID
    pub report_id: String,
    /// Instrument class
    pub instrument_class: String,
    /// Top execution venues
    pub top_venues: Vec<String>,
    /// Execution quality metrics
    pub quality_metrics: HashMap<String, f64>,
}

/// MiFID II importer
pub struct MiFID2Importer;

impl MiFID2Importer {
    /// Creates a new MiFID II importer
    pub fn new() -> Self {
        Self
    }

    fn parse_mifid2(&self, source: &str) -> InteropResult<MiFID2Report> {
        serde_json::from_str(source)
            .map_err(|e| InteropError::ParseError(format!("Failed to parse MiFID II JSON: {}", e)))
    }
}

impl Default for MiFID2Importer {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for MiFID2Importer {
    fn format(&self) -> LegalFormat {
        LegalFormat::MiFID2
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let report = self.parse_mifid2(source)?;
        let mut statutes = Vec::new();
        let mut conv_report = ConversionReport::new(LegalFormat::MiFID2, LegalFormat::Legalis);

        // Convert transactions to statutes
        for tx in &report.transactions {
            let mut effect = Effect::new(
                EffectType::Obligation,
                format!("Report transaction {}", tx.transaction_id),
            );

            effect
                .parameters
                .insert("transaction_id".to_string(), tx.transaction_id.clone());
            effect
                .parameters
                .insert("instrument_id".to_string(), tx.instrument_id.clone());
            effect
                .parameters
                .insert("buy_sell".to_string(), tx.buy_sell.clone());
            effect
                .parameters
                .insert("quantity".to_string(), tx.quantity.to_string());
            effect
                .parameters
                .insert("price".to_string(), tx.price.to_string());
            effect
                .parameters
                .insert("venue".to_string(), tx.venue.clone());

            let mut statute = Statute::new(
                format!("tx_{}", tx.transaction_id),
                format!("Transaction Report {}", tx.transaction_id),
                effect,
            );

            statute
                .effect
                .parameters
                .insert("entity_lei".to_string(), report.metadata.entity_lei.clone());
            statute
                .effect
                .parameters
                .insert("trading_datetime".to_string(), tx.trading_datetime.clone());
            statute
                .effect
                .parameters
                .insert("report_type".to_string(), "transaction".to_string());
            for (name, value) in &tx.additional_fields {
                statute
                    .effect
                    .parameters
                    .insert(format!("field.{name}"), value.clone());
            }
            document_parameters(&report.metadata, &mut statute.effect);

            if let Some(client_lei) = &tx.client_lei {
                statute
                    .effect
                    .parameters
                    .insert("client_lei".to_string(), client_lei.clone());
            }

            statutes.push(statute);
        }

        // Convert best execution reports to statutes
        for be in &report.best_execution {
            let mut effect = Effect::new(
                EffectType::Obligation,
                format!("Best execution report for {}", be.instrument_class),
            );

            effect
                .parameters
                .insert("instrument_class".to_string(), be.instrument_class.clone());
            effect
                .parameters
                .insert("top_venues".to_string(), be.top_venues.join(","));

            for (metric, value) in &be.quality_metrics {
                effect
                    .parameters
                    .insert(format!("metric.{metric}"), value.to_string());
            }
            effect
                .parameters
                .insert("best_execution_report_id".to_string(), be.report_id.clone());

            let mut statute = Statute::new(
                format!("be_{}", be.report_id),
                format!("Best Execution: {}", be.instrument_class),
                effect,
            );

            statute
                .effect
                .parameters
                .insert("entity_lei".to_string(), report.metadata.entity_lei.clone());
            statute
                .effect
                .parameters
                .insert("report_type".to_string(), "best_execution".to_string());
            document_parameters(&report.metadata, &mut statute.effect);

            statutes.push(statute);
        }

        conv_report.statutes_converted = statutes.len();
        Ok((statutes, conv_report))
    }

    fn validate(&self, source: &str) -> bool {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(source) {
            value.get("metadata").is_some()
                && (value.get("transactions").is_some() || value.get("best_execution").is_some())
                && value
                    .get("metadata")
                    .and_then(|m| m.get("entity_lei"))
                    .is_some()
        } else {
            false
        }
    }
}

/// MiFID II exporter
pub struct MiFID2Exporter;

impl MiFID2Exporter {
    /// Creates a new MiFID II exporter
    pub fn new() -> Self {
        Self
    }

    /// Writes the transactions as the ISO 20022 message
    /// `auth.016.001.01` of the ESMA usage guideline (schema version 1.0.3 of
    /// ESMA/2016/1521); a later version of the guideline may ask for more.
    /// The business application header and the file wrapper with which
    /// reports are filed are not written.
    ///
    /// Each statute is a transaction, described by the effect parameters
    /// `transaction_id`, `entity_lei` (executing party), `submitting_lei`,
    /// `investment_firm`, `buyer_id`, `seller_id` (LEI, MIC or `INTC`),
    /// `transmission`, `trading_datetime`, `trading_capacity`, `quantity`
    /// (units), `price`, `price_currency`, `venue`, `instrument_id` (ISIN),
    /// `executing_person` (`client` or `algorithm:ID`) and
    /// `securities_financing`. With `report_status` = `cancel` only the first
    /// three are needed. Natural persons, other kinds of quantity and price
    /// and instruments without an ISIN are not written.
    ///
    /// # Errors
    ///
    /// A missing field, an invalid value and
    /// [`InteropError::UnsupportedFeature`] for a natural person as executing
    /// person; nothing is filled in.
    pub fn export_auth016(
        &self,
        statutes: &[Statute],
    ) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, LegalFormat::MiFID2, |s| {
            let report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::MiFID2);
            Ok((auth016::document(s)?, report))
        })
    }
}

impl Default for MiFID2Exporter {
    fn default() -> Self {
        Self::new()
    }
}

/// The metadata of a report as effect parameters. `entity_lei` is set by the
/// caller.
fn document_parameters(metadata: &MiFID2Metadata, effect: &mut Effect) {
    for (name, value) in [
        ("report_id", &metadata.report_id),
        ("period", &metadata.period),
        ("submission_date", &metadata.submission_date),
        ("competent_authority", &metadata.competent_authority),
    ] {
        effect.parameters.insert(name.to_string(), value.clone());
    }
}

fn transaction(statute: &Statute) -> InteropResult<MiFID2Transaction> {
    let trading_datetime = need(statute, "trading_datetime")?;
    chrono::DateTime::parse_from_rfc3339(trading_datetime).map_err(|_| {
        invalid(
            statute,
            format!("'{trading_datetime}' is not a date and time of RFC 3339"),
        )
    })?;
    let instrument_id = need(statute, "instrument_id")?;
    if !is_isin(instrument_id) {
        return Err(invalid(
            statute,
            format!("'{instrument_id}' is not an ISIN with its check digit (ISO 6166)"),
        ));
    }
    let buy_sell = need(statute, "buy_sell")?;
    if !matches!(buy_sell, "BUY" | "SELL") {
        return Err(invalid(statute, "'buy_sell' is BUY or SELL"));
    }
    let quantity = number(statute, "quantity")?;
    if quantity <= 0.0 {
        return Err(invalid(statute, "'quantity' is not positive"));
    }
    let client_lei = statute
        .effect
        .parameters
        .get("client_lei")
        .map(|text| lei(statute, text).map(str::to_string))
        .transpose()?;
    Ok(MiFID2Transaction {
        transaction_id: need(statute, "transaction_id")?.to_string(),
        trading_datetime: trading_datetime.to_string(),
        instrument_id: instrument_id.to_string(),
        buy_sell: buy_sell.to_string(),
        quantity,
        price: number(statute, "price")?,
        venue: need(statute, "venue")?.to_string(),
        client_lei,
        additional_fields: statute
            .effect
            .parameters
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix("field.")?.to_string(), v.clone())))
            .collect(),
    })
}

fn best_execution(statute: &Statute) -> InteropResult<MiFID2BestExecution> {
    let mut quality_metrics = HashMap::new();
    for name in statute.effect.parameters.keys() {
        if let Some(metric) = name.strip_prefix("metric.") {
            quality_metrics.insert(metric.to_string(), number(statute, name)?);
        }
    }
    Ok(MiFID2BestExecution {
        report_id: statute
            .effect
            .parameters
            .get("best_execution_report_id")
            .unwrap_or(&statute.id)
            .clone(),
        instrument_class: need(statute, "instrument_class")?.to_string(),
        top_venues: need(statute, "top_venues")?
            .split(',')
            .map(str::to_string)
            .collect(),
        quality_metrics,
    })
}

impl MiFID2Exporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut conv_report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::MiFID2);

        let mut transactions = Vec::new();
        let mut executions = Vec::new();
        for statute in statutes {
            let kind = statute.effect.parameters.get("report_type");
            match kind.map_or("transaction", String::as_str) {
                "transaction" => transactions.push(transaction(statute)?),
                "best_execution" => executions.push(best_execution(statute)?),
                other => {
                    return Err(invalid(statute, format!("unknown report_type '{other}'")));
                }
            }
        }

        let entity_lei = of_the_report(statutes, "entity_lei")?;
        let submission_date = of_the_report(statutes, "submission_date")?;
        if let Some(first) = statutes.first() {
            lei(first, &entity_lei)?;
            day(first, "submission_date", &submission_date)?;
        }
        let metadata = MiFID2Metadata {
            report_id: of_the_report(statutes, "report_id")?,
            entity_lei,
            period: of_the_report(statutes, "period")?,
            submission_date,
            competent_authority: of_the_report(statutes, "competent_authority")?,
        };

        let report = MiFID2Report {
            metadata,
            transactions,
            best_execution: executions,
        };

        let json = serde_json::to_string_pretty(&report).map_err(|e| {
            InteropError::SerializationError(format!("Failed to serialize MiFID II: {}", e))
        })?;

        conv_report.statutes_converted = statutes.len();
        Ok((json, conv_report))
    }
}

impl FormatExporter for MiFID2Exporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::MiFID2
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

    #[test]
    fn test_mifid2_import() {
        let source = r#"{
            "metadata": {
                "report_id": "MIFID2-001",
                "entity_lei": "123456789012ABCDEF",
                "period": "2024-Q1",
                "submission_date": "2024-04-30",
                "competent_authority": "FCA"
            },
            "transactions": [
                {
                    "transaction_id": "TX001",
                    "trading_datetime": "2024-01-15T10:30:00Z",
                    "instrument_id": "GB0002374006",
                    "buy_sell": "BUY",
                    "quantity": 1000.0,
                    "price": 125.50,
                    "venue": "XLON",
                    "client_lei": "CLIENT123",
                    "additional_fields": {}
                }
            ],
            "best_execution": []
        }"#;

        let importer = MiFID2Importer::new();
        let (statutes, report) = importer.import(source).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(statutes[0].id.contains("TX001"));
    }

    #[test]
    fn test_mifid2_export() {
        let mut effect = Effect::new(EffectType::Obligation, "Report transaction TX002");
        effect
            .parameters
            .insert("transaction_id".to_string(), "TX002".to_string());
        effect
            .parameters
            .insert("instrument_id".to_string(), "US0378331005".to_string());
        effect
            .parameters
            .insert("buy_sell".to_string(), "SELL".to_string());
        effect
            .parameters
            .insert("quantity".to_string(), "500".to_string());
        effect
            .parameters
            .insert("price".to_string(), "150.25".to_string());
        effect
            .parameters
            .insert("venue".to_string(), "XNYS".to_string());

        let mut statute = Statute::new("tx_TX002", "Transaction Report TX002", effect);

        statute
            .effect
            .parameters
            .insert("entity_lei".to_string(), "5493001KJTIIGC8Y1R12".to_string());
        for (name, value) in [
            ("report_id", "R1"),
            ("period", "2024-Q1"),
            ("submission_date", "2024-04-30"),
            ("competent_authority", "BaFin"),
        ] {
            statute
                .effect
                .parameters
                .insert(name.to_string(), value.to_string());
        }
        statute.effect.parameters.insert(
            "trading_datetime".to_string(),
            "2024-02-01T14:00:00Z".to_string(),
        );
        statute
            .effect
            .parameters
            .insert("report_type".to_string(), "transaction".to_string());

        let exporter = MiFID2Exporter::new();
        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("TX002"));
        assert!(output.contains("US0378331005"));
    }

    #[test]
    fn a_report_is_written_back_and_checked() {
        let source = r#"{"metadata": {"report_id": "R", "entity_lei": "529900T8BM49AURSDO55",
            "period": "2024", "submission_date": "2024-04-30", "competent_authority": "AMF"},
            "transactions": [{"transaction_id": "T", "trading_datetime": "2024-01-15T10:30:00Z",
              "instrument_id": "GB0002374006", "buy_sell": "BUY", "quantity": 2.0, "price": 3.5,
              "venue": "XLON", "client_lei": null, "additional_fields": {"desk": "7"}}],
            "best_execution": [{"report_id": "B", "instrument_class": "c",
              "top_venues": ["a", "b"], "quality_metrics": {"m": 1.5}}]}"#;
        let (statutes, _) = MiFID2Importer::new().import(source).unwrap();
        let (output, _) = MiFID2Exporter::new().export(&statutes).unwrap();
        let written: serde_json::Value = serde_json::from_str(&output).unwrap();
        let read: serde_json::Value = serde_json::from_str(source).unwrap();
        assert_eq!(written, read);

        for (name, value) in [
            ("entity_lei", "529900T8BM49AURSDO56"),
            ("entity_lei", "ENTITY123456789012"),
            ("trading_datetime", "yesterday"),
            ("buy_sell", "HOLD"),
            ("quantity", "NaN"),
            ("competent_authority", "FCA"),
        ] {
            let mut broken = statutes.clone();
            broken[0]
                .effect
                .parameters
                .insert(name.to_string(), value.to_string());
            assert!(
                MiFID2Exporter::new().export(&broken).is_err(),
                "{name} {value}"
            );
        }
    }

    #[test]
    fn test_mifid2_validate() {
        let importer = MiFID2Importer::new();

        let valid = r#"{
            "metadata": {"entity_lei": "123"},
            "transactions": []
        }"#;
        assert!(importer.validate(valid));

        let invalid = r#"{"random": "data"}"#;
        assert!(!importer.validate(invalid));
    }
}
