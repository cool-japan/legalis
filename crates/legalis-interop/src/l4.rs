//! L4 format support.
//!
//! L4 is a legal DSL developed in Singapore for expressing legal rules
//! with deontic logic (obligations, permissions, prohibitions).
//!
//! Key features:
//! - Deontic operators (MUST, MAY, SHANT)
//! - Rule-based reasoning
//! - Decision tables
//! - Natural language integration

use crate::record_stream::Position;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    condition_expr,
};
use legalis_core::{EffectType, Statute};

mod statement;
pub(crate) use statement::{starts as statement_starts, starts_statement};

/// Effect parameter that holds the party an imported rule binds.
const PARTY: &str = "party";
/// Effect parameters of an imported decision: what is decided, and its value.
const ATTRIBUTE: &str = "attribute";
const VALUE: &str = "value";

/// L4 decision table row.
#[derive(Debug, Clone)]
pub struct DecisionTableRow {
    /// Condition columns
    pub conditions: Vec<String>,
    /// Action/outcome
    pub action: String,
    /// Priority or order
    pub priority: Option<u32>,
}

/// L4 decision table.
#[derive(Debug, Clone)]
pub struct DecisionTable {
    /// Table name
    pub name: String,
    /// Column headers (condition names)
    pub columns: Vec<String>,
    /// Rows of the table
    pub rows: Vec<DecisionTableRow>,
}

/// L4 temporal operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemporalOperator {
    /// WITHIN timeframe
    Within(String),
    /// BEFORE deadline
    Before(String),
    /// AFTER event
    After(String),
    /// UNTIL condition
    Until(String),
}

impl TemporalOperator {
    /// The effect parameter for this operator and its text.
    fn parts(&self) -> (&'static str, &str) {
        match self {
            Self::Within(text) => ("within", text),
            Self::Before(text) => ("before", text),
            Self::After(text) => ("after", text),
            Self::Until(text) => ("until", text),
        }
    }
}

/// L4 default logic rule.
#[derive(Debug, Clone)]
pub struct DefaultRule {
    /// Default value or action
    pub default_value: String,
    /// Exceptions to the default
    pub exceptions: Vec<String>,
}

/// Deontic modality in L4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeonticModality {
    /// Obligation - MUST
    Must,
    /// Permission - MAY
    May,
    /// Prohibition - SHANT
    Shant,
}

impl DeonticModality {
    /// Converts to L4 keyword.
    pub fn to_l4(&self) -> &'static str {
        match self {
            DeonticModality::Must => "MUST",
            DeonticModality::May => "MAY",
            DeonticModality::Shant => "SHANT",
        }
    }

    /// Parses from L4 keyword.
    pub fn from_l4(s: &str) -> Option<Self> {
        match s.to_uppercase().as_str() {
            "MUST" | "SHALL" | "OBLIGED" => Some(DeonticModality::Must),
            "MAY" | "PERMITTED" | "CAN" => Some(DeonticModality::May),
            "SHANT" | "SHAN'T" | "SHALL NOT" | "MUST NOT" | "MAY NOT" | "FORBIDDEN" => {
                Some(DeonticModality::Shant)
            }
            _ => None,
        }
    }

    /// Maps to Legalis effect type.
    pub fn to_effect_type(&self) -> EffectType {
        match self {
            DeonticModality::Must => EffectType::Obligation,
            DeonticModality::May => EffectType::Grant,
            DeonticModality::Shant => EffectType::Prohibition,
        }
    }
}

/// L4 format importer.
pub struct L4Importer {
    /// Whether to preserve decision tables
    _preserve_tables: bool,
    /// Whether to convert decision tables to rules
    convert_decision_tables: bool,
    /// Whether to track temporal operators
    track_temporal: bool,
    /// Whether to handle default logic
    handle_defaults: bool,
}

impl L4Importer {
    /// Creates a new L4 importer.
    pub fn new() -> Self {
        Self {
            _preserve_tables: true,
            convert_decision_tables: true,
            track_temporal: true,
            handle_defaults: true,
        }
    }

    /// Sets whether to convert decision tables.
    pub fn with_decision_table_conversion(mut self, convert: bool) -> Self {
        self.convert_decision_tables = convert;
        self
    }

    /// Sets whether to track temporal operators.
    pub fn with_temporal_tracking(mut self, track: bool) -> Self {
        self.track_temporal = track;
        self
    }

    /// Sets whether to handle default logic.
    pub fn with_default_handling(mut self, handle: bool) -> Self {
        self.handle_defaults = handle;
        self
    }
}

impl Default for L4Importer {
    fn default() -> Self {
        Self::new()
    }
}

impl L4Importer {
    /// Reads a part of a text, after what `position` says.
    pub(crate) fn import_from(
        &self,
        source: &str,
        position: &mut Position,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
        let options = statement::Options {
            decision_tables: self.convert_decision_tables,
            temporal: self.track_temporal,
            defaults: self.handle_defaults,
        };
        let statutes = statement::read(source, options, position, &mut report)?;

        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }
}

impl FormatImporter for L4Importer {
    fn format(&self) -> LegalFormat {
        LegalFormat::L4
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, report) = self.import_from(source, &mut Position::default())?;
        if statutes.is_empty() {
            let mut message = "No valid L4 rules found".to_string();
            for note in report.unsupported_features.iter().take(3) {
                message.push_str("; ");
                message.push_str(note);
            }
            return Err(InteropError::ParseError(message));
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        let upper = source.to_uppercase();
        (upper.contains("RULE ") || upper.contains("GIVEN "))
            && (upper.contains("MUST") || upper.contains("MAY") || upper.contains("SHANT"))
    }
}

/// L4 format exporter.
pub struct L4Exporter {
    /// Default party name
    default_party: String,
}

impl L4Exporter {
    /// Creates a new L4 exporter.
    pub fn new() -> Self {
        Self {
            default_party: "Party".to_string(),
        }
    }

    /// Sets the default party name.
    pub fn with_party(mut self, party: impl Into<String>) -> Self {
        self.default_party = party.into();
        self
    }

    /// The deontic modality for an effect, and whether it says what the
    /// effect is: L4 rules only oblige, permit and prohibit.
    fn effect_to_modality(effect_type: &EffectType) -> (DeonticModality, bool) {
        match effect_type {
            EffectType::Grant => (DeonticModality::May, true),
            EffectType::Prohibition => (DeonticModality::Shant, true),
            EffectType::Obligation => (DeonticModality::Must, true),
            _ => (DeonticModality::May, false),
        }
    }

    /// The name of the rule for `id`: `voting-rights` becomes
    /// `VotingRights`.
    fn rule_name(id: &str) -> String {
        let name: String = id
            .split('-')
            .map(|s| {
                let mut c = s.chars();
                match c.next() {
                    None => String::new(),
                    Some(f) => f.to_uppercase().chain(c).collect(),
                }
            })
            .collect();
        if condition_expr::is_plain_word(&name) {
            name
        } else {
            condition_expr::quoted(&name, '`')
        }
    }

    /// The action as one line that the importer reads as the same text.
    fn action_text(description: &str) -> String {
        let safe = condition_expr::tokenize(description).is_ok_and(|tokens| {
            !tokens.is_empty()
                && tokens.iter().all(|t| {
                    t.kind != condition_expr::Kind::Quoted
                        && !["unless", "rule"].iter().any(|k| t.is(description, k))
                })
                && tokens
                    .first()
                    .is_some_and(|t| t.kind != condition_expr::Kind::Not)
        }) && description.trim() == description
            && !description.contains(['\n', '\r'])
            && !description.contains("//")
            && !description.contains("--");
        if safe {
            description.to_string()
        } else {
            condition_expr::quoted(description, '"')
        }
    }

    /// Whether `party` is read back as the same party.
    fn party_text(party: &str) -> String {
        if condition_expr::is_plain_word(party) {
            party.to_string()
        } else {
            condition_expr::quoted(party, '`')
        }
    }

    fn write_condition(
        written: condition_expr::Written,
        statute: &Statute,
        report: &mut ConversionReport,
    ) -> String {
        for text in written.as_text {
            report.add_unsupported(format!(
                "a condition of statute '{}' is written as text only: {text}",
                statute.id
            ));
        }
        written.text
    }
}

impl Default for L4Exporter {
    fn default() -> Self {
        Self::new()
    }
}

impl L4Exporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::L4);
        let mut output = String::new();

        // L4 header
        output.push_str("// Generated by Legalis-RS\n");
        output.push_str("// L4 Legal Rules\n\n");

        for statute in statutes {
            let (modality, exact) = Self::effect_to_modality(&statute.effect.effect_type);
            if !exact {
                report.add_unsupported(format!(
                    "the effect {:?} of statute '{}' is written as MAY",
                    statute.effect.effect_type, statute.id
                ));
            }

            // Several preconditions are joined with AND.
            let level = if statute.preconditions.len() > 1 {
                condition_expr::Level::Not
            } else {
                condition_expr::Level::Or
            };
            let mut conditions = Vec::with_capacity(statute.preconditions.len());
            for condition in &statute.preconditions {
                let written = condition_expr::write_operand(condition, level)?;
                conditions.push(Self::write_condition(written, statute, &mut report));
            }
            let condition_str = if conditions.is_empty() {
                "TRUE".to_string()
            } else {
                conditions.join(" AND ")
            };

            output.push_str(&format!("RULE {}\n", Self::rule_name(&statute.id)));
            output.push_str(&format!("  WHEN {}\n", condition_str));
            for exception in &statute.exceptions {
                let written = condition_expr::write(&exception.condition)?;
                let text = Self::write_condition(written, statute, &mut report);
                output.push_str(&format!("  UNLESS {text}\n"));
            }
            let party = statute
                .effect
                .parameters
                .get(PARTY)
                .map_or(self.default_party.as_str(), String::as_str);
            output.push_str(&format!(
                "  THEN {} {} {}\n",
                Self::party_text(party),
                modality.to_l4(),
                Self::action_text(&statute.effect.description)
            ));

            if let Some(ref discretion) = statute.discretion_logic {
                report.add_warning(format!("Discretion '{}' converted to comment", discretion));
                output.push_str(&format!(
                    "  // DISCRETION: {}\n",
                    legalis_core::text::comment_text(discretion)
                ));
            }

            output.push('\n');
            report.statutes_converted += 1;
        }

        Ok((output, report))
    }
}

impl FormatExporter for L4Exporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::L4
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

#[cfg(test)]
mod tests;
