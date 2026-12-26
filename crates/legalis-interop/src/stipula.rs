//! Stipula format support.
//!
//! Stipula is a domain-specific language for smart legal contracts,
//! developed at the University of Bologna, Italy.
//!
//! Key features:
//! - Party-based agreements
//! - Asset management
//! - State machine semantics
//! - Temporal obligations

use crate::condition_expr::{self, Level};
use crate::contract_source;
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::text::comment_text;
use legalis_core::{Condition, Effect, EffectType, Statute};
use std::collections::{HashMap, HashSet};

/// Stipula state machine transition.
#[derive(Debug, Clone)]
pub struct StateMachineTransition {
    /// From state
    pub from: String,
    /// To state
    pub to: String,
    /// Trigger event
    pub trigger: Option<String>,
    /// Guard condition
    pub guard: Option<String>,
}

/// Stipula asset transfer.
#[derive(Debug, Clone)]
pub struct AssetTransfer {
    /// Asset name
    pub asset: String,
    /// Asset type
    pub asset_type: String,
    /// From party
    pub from: String,
    /// To party
    pub to: String,
    /// Amount or quantity
    pub amount: Option<String>,
}

/// An asset that a contract declares.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AssetDeclaration {
    /// Asset name
    pub name: String,
    /// The declared type, if any
    pub asset_type: Option<String>,
    /// The declared initial value, if any
    pub value: Option<String>,
}

/// Stipula temporal obligation.
#[derive(Debug, Clone)]
pub struct TemporalObligation {
    /// Obligation description
    pub description: String,
    /// Deadline expression (e.g., "now + 30 days")
    pub deadline: Option<String>,
    /// Recurring pattern
    pub recurring: Option<String>,
}

/// Stipula format importer.
pub struct StipulaImporter {
    /// Whether to preserve party definitions
    _preserve_parties: bool,
    /// Whether to look for state transitions, which are named in the report
    convert_state_machines: bool,
    /// Whether to track temporal obligations
    track_temporal: bool,
    /// Whether to track asset transfers
    track_assets: bool,
}

impl StipulaImporter {
    /// Creates a new Stipula importer.
    pub fn new() -> Self {
        Self {
            _preserve_parties: true,
            convert_state_machines: true,
            track_temporal: true,
            track_assets: true,
        }
    }

    /// Sets whether to convert state machines.
    pub fn with_state_machine_conversion(mut self, convert: bool) -> Self {
        self.convert_state_machines = convert;
        self
    }

    /// Sets whether to track temporal obligations.
    pub fn with_temporal_tracking(mut self, track: bool) -> Self {
        self.track_temporal = track;
        self
    }

    /// Sets whether to track asset transfers.
    pub fn with_asset_tracking(mut self, track: bool) -> Self {
        self.track_assets = track;
        self
    }

    /// Extracts state machine transitions from Stipula code.
    fn extract_state_transitions(&self, content: &str) -> Vec<StateMachineTransition> {
        let mut transitions = Vec::new();

        // Look for state transitions: "state -> newState"
        let transition_re = regex_lite::Regex::new(r"(?m)(\w+)\s*->\s*(\w+)").ok();

        if let Some(re) = transition_re {
            for cap in re.captures_iter(content) {
                if let (Some(from), Some(to)) = (cap.get(1), cap.get(2)) {
                    transitions.push(StateMachineTransition {
                        from: from.as_str().to_string(),
                        to: to.as_str().to_string(),
                        trigger: None,
                        guard: None,
                    });
                }
            }
        }

        transitions
    }

    /// Extracts temporal obligations from Stipula code.
    fn extract_temporal_obligations(&self, content: &str) -> Vec<TemporalObligation> {
        let mut obligations = Vec::new();

        // Look for "before", "after", "within" temporal keywords
        let temporal_re = regex_lite::Regex::new(r"(?i)(before|after|within)\s+(.+?)(?:\{|$)").ok();

        if let Some(re) = temporal_re {
            for cap in re.captures_iter(content) {
                if let (Some(keyword), Some(expr)) = (cap.get(1), cap.get(2)) {
                    obligations.push(TemporalObligation {
                        description: format!("{} {}", keyword.as_str(), expr.as_str().trim()),
                        deadline: Some(expr.as_str().trim().to_string()),
                        recurring: None,
                    });
                }
            }
        }

        // Look for "now" expressions
        let now_re =
            regex_lite::Regex::new(r"now\s*([+\-])\s*(\d+)\s*(days?|hours?|months?|years?)").ok();

        if let Some(re) = now_re {
            for cap in re.captures_iter(content) {
                if let (Some(op), Some(num), Some(unit)) = (cap.get(1), cap.get(2), cap.get(3)) {
                    obligations.push(TemporalObligation {
                        description: format!(
                            "Deadline: now {} {} {}",
                            op.as_str(),
                            num.as_str(),
                            unit.as_str()
                        ),
                        deadline: Some(format!(
                            "now {} {} {}",
                            op.as_str(),
                            num.as_str(),
                            unit.as_str()
                        )),
                        recurring: None,
                    });
                }
            }
        }

        obligations
    }

    /// The assets that the code declares: `asset name : Type = value` and
    /// the list `assets h, k` of the paper. A declaration moves nothing.
    #[must_use]
    pub fn asset_declarations(&self, content: &str) -> Vec<AssetDeclaration> {
        let mut found = Vec::new();
        for line in code_lines(content) {
            if let Some(rest) = line.strip_prefix("assets ") {
                let names = rest.trim_end_matches(';').split(',');
                found.extend(names.map(str::trim).filter(|n| is_name(n)).map(|name| {
                    AssetDeclaration {
                        name: name.to_string(),
                        asset_type: None,
                        value: None,
                    }
                }));
            } else if let Some(rest) = line.strip_prefix("asset ") {
                let rest = rest.trim_end_matches(';');
                let (left, value) = match rest.split_once('=') {
                    Some((left, value)) => (left, Some(value.trim().to_string())),
                    None => (rest, None),
                };
                let (name, asset_type) = match left.split_once(':') {
                    Some((name, kind)) => (name.trim(), Some(kind.trim().to_string())),
                    None => (left.trim(), None),
                };
                if is_name(name) {
                    found.push(AssetDeclaration {
                        name: name.to_string(),
                        asset_type,
                        value: value.filter(|v| !v.is_empty()),
                    });
                }
            }
        }
        found
    }

    /// The movements of assets in the code: the statements `E ⊸ h, h'` and
    /// `E ⊸ h, A` of Stipula (Crafa, Laneve and Sartor, "Pacta sunt
    /// servanda: legal contracts in Stipula", Table 1; `-o` is the ASCII
    /// form of `⊸`), which take the value `E` out of the asset `h` and add it
    /// to the asset `h'` or send it to the party `A`, their short forms `h ⊸
    /// h'` and `h ⊸ A` for all of `h`, and `transfer x from a to b`. `from`
    /// is the asset (or, in the last form, the party) the value is taken
    /// from; no party is guessed. `asset_type` is the declared type, or
    /// `unknown`.
    #[must_use]
    pub fn asset_transfers(&self, content: &str) -> Vec<AssetTransfer> {
        let declared = self.asset_declarations(content);
        let type_of = |name: &str| {
            declared
                .iter()
                .find(|d| d.name == name)
                .and_then(|d| d.asset_type.clone())
                .unwrap_or_else(|| "unknown".to_string())
        };
        let mut transfers = Vec::new();
        for statement in code_lines(content).flat_map(|l| l.split(['{', '}', ';'])) {
            let statement = statement.trim();
            if let Some((left, right)) = statement
                .split_once('⊸')
                .or_else(|| statement.split_once("-o "))
            {
                let left = left.trim();
                let mut targets = right.split(',').map(str::trim);
                let (first, second, more) = (targets.next(), targets.next(), targets.next());
                let (asset, to, amount) = match (first, second, more) {
                    (Some(to), None, None) if is_name(left) => (left, to, None),
                    (Some(from), Some(to), None) => {
                        (from, to, (left != from).then(|| left.to_string()))
                    }
                    _ => continue,
                };
                if is_name(asset) && is_name(to) && !left.is_empty() {
                    transfers.push(AssetTransfer {
                        asset: asset.to_string(),
                        asset_type: type_of(asset),
                        from: asset.to_string(),
                        to: to.to_string(),
                        amount,
                    });
                }
            } else {
                let words: Vec<&str> = statement.split_whitespace().collect();
                if let [verb, asset, from_word, from, to_word, to] = words[..]
                    && (verb.eq_ignore_ascii_case("transfer") || verb.eq_ignore_ascii_case("send"))
                    && from_word.eq_ignore_ascii_case("from")
                    && to_word.eq_ignore_ascii_case("to")
                {
                    transfers.push(AssetTransfer {
                        asset: asset.to_string(),
                        asset_type: type_of(asset),
                        from: from.to_string(),
                        to: to.to_string(),
                        amount: None,
                    });
                }
            }
        }
        transfers
    }

    /// Parses a Stipula agreement.
    fn parse_agreement(
        &self,
        content: &str,
        id: Option<String>,
        report: &mut ConversionReport,
    ) -> Option<Statute> {
        // Look for agreement declaration: "agreement AgreementName(parties) {"
        let agreement_re = regex_lite::Regex::new(r"agreement\s+(\w+)\s*\(([^)]*)\)\s*\{").ok()?;
        let captures = agreement_re.captures(content)?;
        let agreement_name = captures.get(1)?.as_str();
        let parties_str = captures.get(2).map(|m| m.as_str()).unwrap_or("");

        // Parse parties
        let parties: Vec<&str> = parties_str.split(',').map(|s| s.trim()).collect();

        // Transitions have no place in a statute; `import` says so.
        if self.convert_state_machines {
            for transition in self.extract_state_transitions(content) {
                report.add_unsupported(format!(
                    "the state transition '{} -> {}' of agreement '{agreement_name}' is not in a \
                     statute",
                    transition.from, transition.to
                ));
            }
        }

        // Extract temporal obligations if enabled
        if self.track_temporal {
            let obligations = self.extract_temporal_obligations(content);
            if !obligations.is_empty() {
                report.add_warning(format!(
                    "Found {} temporal obligation(s): {}",
                    obligations.len(),
                    obligations
                        .iter()
                        .map(|o| o.description.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }

        // Create statute from agreement
        let mut statute = Statute::new(
            id.unwrap_or_else(|| agreement_name.to_lowercase()),
            agreement_name,
            Effect::new(EffectType::Grant, "Agreement execution"),
        );

        // The agreement is for each of its parties; nobody is all of them.
        let alternatives = parties
            .iter()
            .filter(|party| !party.is_empty())
            .map(|party| Condition::AttributeEquals {
                key: "party".to_string(),
                value: party.to_string(),
            })
            .collect();
        statute.preconditions.extend(any_of(alternatives));

        // Each `when` clause is a handler of its own: any of them makes the
        // agreement act. A clause that cannot be read stays as its text.
        let clauses: Vec<Condition> = when_clauses(content)
            .into_iter()
            .map(|text| {
                self.parse_condition(text, report)
                    .unwrap_or_else(|| Condition::custom(text))
            })
            .collect();
        if clauses.len() > 1 {
            report.add_warning(format!(
                "agreement '{agreement_name}' has {} 'when' clauses; their conditions are \
                 alternatives",
                clauses.len()
            ));
        }
        statute.preconditions.extend(any_of(clauses));

        Some(statute)
    }

    /// Parses a Stipula condition expression; `None` (with a warning) when
    /// it is not understood.
    fn parse_condition(&self, expr: &str, report: &mut ConversionReport) -> Option<Condition> {
        let condition = crate::prose::expression(expr, report);
        if condition.is_none() {
            report.add_warning(format!("Could not parse condition: {}", expr));
        }
        condition
    }
}

/// `source` with every character of a comment replaced by spaces, so that
/// all positions and lines stay.
fn without_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_block = false;
    for line in source.split_inclusive('\n') {
        let mut at = 0;
        let mut open_ended = false;
        while let Some(c) = line.get(at..).and_then(|rest| rest.chars().next()) {
            let rest = line.get(at..).unwrap_or_default();
            let end = if in_block {
                in_block = !rest.contains("*/");
                rest.find("*/").map_or(line.len(), |end| at + end + 2)
            } else if rest.starts_with("//") {
                line.len()
            } else if rest.starts_with("/*") {
                in_block = true;
                at + 2
            } else {
                let quoted = matches!(c, '"' | '`') && !open_ended;
                let closed = quoted
                    .then(|| condition_expr::closing(line, at, c))
                    .flatten();
                open_ended |= quoted && closed.is_none();
                let end = closed.map_or(at + c.len_utf8(), |end| end + 1);
                out.push_str(line.get(at..end).unwrap_or_default());
                at = end;
                continue;
            };
            let comment = line.get(at..end).unwrap_or_default();
            out.extend(comment.chars().flat_map(|c| {
                let blank = if c == '\n' { '\n' } else { ' ' };
                std::iter::repeat_n(blank, c.len_utf8())
            }));
            at = end;
        }
    }
    out
}

/// Where the declarations `agreement Name(...) {` begin: outside of braces
/// and quotation marks.
fn agreement_starts(code: &str) -> Vec<usize> {
    const WORD: &str = "agreement";
    let masked = condition_expr::masked(code, false);
    let mut depth = 0usize;
    let mut starts = Vec::new();
    let mut before = ' ';
    for (at, c) in masked.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            'a' if depth == 0 && !(before.is_alphanumeric() || before == '_') => {
                let rest = masked.get(at..).unwrap_or_default();
                let after = rest.strip_prefix(WORD);
                if after.is_some_and(|after| after.starts_with(char::is_whitespace)) {
                    starts.push(at);
                }
            }
            _ => {}
        }
        before = c;
    }
    starts
}

/// The conditions of the `when ... {` clauses of `code`. The braces of a set
/// (`x IN {a, b}`) belong to the condition.
fn when_clauses(code: &str) -> Vec<&str> {
    let masked = condition_expr::masked(code, false);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut clauses = Vec::new();
    let mut at = 0;
    while let Some(found) = masked.get(at..).and_then(|rest| rest.find("when")) {
        let start = at + found;
        let from = start + "when".len();
        at = from;
        let before = masked.get(..start).and_then(|b| b.chars().next_back());
        let rest = masked.get(from..).unwrap_or_default();
        if before.is_some_and(is_word) || !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let mut end = 0;
        while let Some(brace) = rest.get(end..).and_then(|r| r.find('{')) {
            let condition = rest.get(..end + brace).unwrap_or_default().trim_end();
            let is_set = condition
                .rsplit(|c: char| !is_word(c))
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("in"));
            let set = rest.get(end + brace..).and_then(|r| r.find('}'));
            match set {
                Some(length) if is_set => end += brace + length + 1,
                _ => {
                    clauses.push(
                        code.get(from..from + end + brace)
                            .unwrap_or_default()
                            .trim(),
                    );
                    at = from + end + brace;
                    break;
                }
            }
        }
    }
    clauses
}

/// Names for the agreements of one document: valid, and each one given once.
#[derive(Default)]
struct AgreementNames {
    given: HashSet<String>,
    next: HashMap<String, usize>,
}

impl AgreementNames {
    /// The words of `id` as one CamelCase name.
    fn name(&mut self, id: &str) -> String {
        let mut name: String = id
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .flat_map(|word| {
                let mut chars = word.chars();
                let first = chars.next().map(char::to_uppercase);
                first.into_iter().flatten().chain(chars)
            })
            .collect();
        if !is_name(&name) {
            name.insert_str(0, "Agreement");
        }
        let count = self.next.entry(name.clone()).or_insert(1);
        let mut free = name.clone();
        while !self.given.insert(free.clone()) {
            *count += 1;
            free = format!("{name}_{count}");
        }
        free
    }
}

/// The lines of `content` without their `//` comments.
fn code_lines(content: &str) -> impl Iterator<Item = &str> {
    content
        .lines()
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code).trim())
}

fn is_name(text: &str) -> bool {
    text.chars().next().is_some_and(char::is_alphabetic)
        && text.chars().all(|c| c.is_alphanumeric() || c == '_')
}

impl Default for StipulaImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for StipulaImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Stipula
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Stipula, LegalFormat::Legalis);
        let mut statutes = Vec::new();

        // Comments and texts are no declarations.
        let code = without_comments(source);
        let starts = agreement_starts(&code);
        let lines: Vec<usize> = starts
            .iter()
            .scan((0, 0), |(at, line), &start| {
                *line += code.get(*at..start).map_or(0, |t| t.matches('\n').count());
                *at = start;
                Some(*line)
            })
            .collect();
        let ids = contract_source::stated_ids(source, &lines);
        for (n, (&start, id)) in starts.iter().zip(ids).enumerate() {
            let end = starts.get(n + 1).copied().unwrap_or(code.len());
            let section = code.get(start..end).unwrap_or_default();
            match self.parse_agreement(section, id, &mut report) {
                Some(statute) => statutes.push(statute),
                None => report.add_unsupported(format!(
                    "an agreement cannot be read: {}",
                    condition_expr::excerpt(section)
                )),
            }
        }
        let source = code.as_str();

        if statutes.is_empty() {
            return Err(InteropError::ParseError(
                "No valid Stipula agreements found".to_string(),
            ));
        }

        // Note unsupported features
        if source.contains('@') {
            report.add_unsupported("Stipula event handlers (@)");
        }
        if source.contains("now") {
            report.add_unsupported("Stipula temporal expressions (now)");
        }

        // Assets have no place in a statute: say what was read, also what
        // stands outside of an agreement.
        if self.track_assets {
            for declaration in self.asset_declarations(source) {
                report.add_unsupported(format!(
                    "the asset declaration '{}' is not in a statute",
                    declaration.name
                ));
            }
            for transfer in self.asset_transfers(source) {
                report.add_unsupported(format!(
                    "the asset transfer of '{}' to '{}' is not in a statute",
                    transfer.asset, transfer.to
                ));
            }
        }

        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("agreement ") && source.contains('{')
    }
}

/// Stipula format exporter.
pub struct StipulaExporter {
    /// Default party names
    default_parties: Vec<String>,
}

impl StipulaExporter {
    /// Creates a new Stipula exporter.
    pub fn new() -> Self {
        Self {
            default_parties: vec!["PartyA".to_string(), "PartyB".to_string()],
        }
    }

    /// Sets default parties for export.
    pub fn with_parties(mut self, parties: Vec<String>) -> Self {
        self.default_parties = parties;
        self
    }

    /// `condition` in Stipula syntax, as an operand of an operator that
    /// binds as `level`. The connectives are those of Stipula; the other
    /// conditions are written as [`condition_expr::write`] writes them, which
    /// the importer reads. What that cannot express stays as quoted text and
    /// is reported.
    fn condition_to_stipula(
        condition: &Condition,
        level: Level,
        report: &mut ConversionReport,
    ) -> InteropResult<String> {
        let (own, text) = match condition {
            Condition::Or(left, right) => {
                let left = Self::condition_to_stipula(left, Level::And, report)?;
                let right = Self::condition_to_stipula(right, Level::Or, report)?;
                (Level::Or, format!("{left} || {right}"))
            }
            Condition::And(left, right) => {
                let left = Self::condition_to_stipula(left, Level::Not, report)?;
                let right = Self::condition_to_stipula(right, Level::And, report)?;
                (Level::And, format!("{left} && {right}"))
            }
            Condition::Not(inner) => {
                let inner = Self::condition_to_stipula(inner, Level::Or, report)?;
                (Level::Not, format!("!({inner})"))
            }
            atom => {
                let written = condition_expr::write(atom)?;
                for text in written.as_text {
                    report.add_unsupported(format!("a condition is written as text: {text}"));
                }
                (Level::Not, written.text)
            }
        };
        Ok(if own < level {
            format!("({text})")
        } else {
            text
        })
    }
}

impl Default for StipulaExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl StipulaExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Stipula);
        let mut output = String::new();

        if self.default_parties == ["PartyA", "PartyB"] {
            report.add_warning(
                "the parties 'PartyA' and 'PartyB' are placeholders; name the real ones with \
                 StipulaExporter::with_parties",
            );
        }

        if let Some(party) = self.default_parties.iter().find(|party| !is_name(party)) {
            return Err(InteropError::ValidationError(format!(
                "'{party}' is not the name of a party in Stipula"
            )));
        }
        let mut names = AgreementNames::default();

        // Stipula header
        output.push_str("// Generated by Legalis-RS\n\n");

        for statute in statutes {
            if statute.effect.effect_type != EffectType::Grant {
                report.add_unsupported(format!(
                    "the effect {:?} of statute '{}' is not in the output",
                    statute.effect.effect_type, statute.id
                ));
            }
            let agreement_name = names.name(&statute.id);
            if agreement_name.to_lowercase() != statute.id {
                output.push_str(&format!(
                    "// {}\n",
                    contract_source::id_comment(&statute.id)
                ));
            }

            // Parties
            let parties = self.default_parties.join(", ");

            // Agreement declaration
            output.push_str(&format!("agreement {}({}) {{\n", agreement_name, parties));

            // Fields section
            output.push_str("  fields {\n");
            output.push_str("    // Auto-generated fields\n");
            output.push_str("  }\n\n");

            // Init clause
            output.push_str("  init {\n");
            output.push_str(&format!("    // {}\n", comment_text(&statute.title)));
            output.push_str("  }\n\n");

            // When clause for conditions
            if !statute.preconditions.is_empty() {
                // The preconditions are joined with `&&`; an `||` among
                // them keeps its parentheses.
                let level = if statute.preconditions.len() > 1 {
                    Level::And
                } else {
                    Level::Or
                };
                let conditions = statute
                    .preconditions
                    .iter()
                    .map(|c| {
                        c.check_nesting()
                            .map_err(|e| InteropError::ConversionError(e.to_string()))?;
                        Self::condition_to_stipula(c, level, &mut report)
                    })
                    .collect::<InteropResult<Vec<_>>>()?;

                output.push_str(&format!("  when {} {{\n", conditions.join(" && ")));
                output.push_str(&format!(
                    "    // Effect: {}\n",
                    comment_text(&statute.effect.description)
                ));
                output.push_str("  }\n");
            }

            // Handle discretion
            if let Some(ref discretion) = statute.discretion_logic {
                report.add_warning(format!("Discretion '{}' converted to comment", discretion));
                output.push_str(&format!(
                    "\n  // DISCRETION: {}\n",
                    comment_text(discretion)
                ));
            }

            output.push_str("}\n\n");
            report.statutes_converted += 1;
        }

        Ok((output, report))
    }
}

impl FormatExporter for StipulaExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Stipula
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

/// One of `conditions`, as a balanced tree: the document says how many there
/// are, and nesting is limited.
fn any_of(mut conditions: Vec<Condition>) -> Option<Condition> {
    while conditions.len() > 1 {
        let mut rest = conditions.into_iter();
        let mut pairs = Vec::with_capacity(rest.len().div_ceil(2));
        while let Some(a) = rest.next() {
            pairs.push(match rest.next() {
                Some(b) => Condition::Or(Box::new(a), Box::new(b)),
                None => a,
            });
        }
        conditions = pairs;
    }
    conditions.pop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::ComparisonOp;

    #[test]
    fn test_stipula_importer_validate() {
        let importer = StipulaImporter::new();
        assert!(importer.validate("agreement Test(A, B) { }"));
        assert!(!importer.validate("declaration scope Test:"));
    }

    #[test]
    fn test_stipula_exporter_basic() {
        let exporter = StipulaExporter::new();
        let statute = Statute::new(
            "simple-contract",
            "Simple Contract",
            Effect::new(EffectType::Grant, "Contract execution"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert!(output.contains("agreement SimpleContract"));
        assert!(output.contains("age >= 18"));
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn transfers_are_the_asset_statements_of_the_code() {
        // The rent contract of the paper (Listing 1.1), in ASCII.
        let source = "stipula Bike_Rental {\n  assets wallet\n  fields cost, use_code\n\
            @Proposal Borrower : accept [y] (y == cost) {\n    y -o wallet\n\
            use_code -> Borrower\n    wallet ⊸ Lender\n    cost -o wallet, Lender // part\n\
            } => @Using\n}";
        let importer = StipulaImporter::new();
        let moves: Vec<(String, String, Option<String>)> = importer
            .asset_transfers(source)
            .into_iter()
            .map(|t| (t.from, t.to, t.amount))
            .collect();
        let owned = |a: &str, b: &str, c: Option<&str>| {
            (a.to_string(), b.to_string(), c.map(str::to_string))
        };
        assert_eq!(
            moves,
            [
                owned("y", "wallet", None),
                owned("wallet", "Lender", None),
                owned("wallet", "Lender", Some("cost")),
            ]
        );
        let declared = importer.asset_declarations(source);
        assert_eq!(declared.len(), 1);
        assert_eq!(declared[0].name, "wallet");
    }

    #[test]
    fn nested_conditions_are_read_back_as_they_were() {
        let flag = Condition::has_attribute;
        let and = |a, b| Condition::And(Box::new(a), Box::new(b));
        let or = |a, b| Condition::Or(Box::new(a), Box::new(b));
        let not = |a| Condition::Not(Box::new(a));
        let adult = Condition::age(ComparisonOp::GreaterOrEqual, 18);
        for preconditions in [
            vec![or(flag("a"), flag("b")), flag("c")],
            vec![and(or(flag("a"), flag("b")), flag("c"))],
            vec![not(and(flag("a"), flag("b")))],
            vec![not(adult.clone())],
            vec![or(
                and(flag("a"), flag("b")),
                not(or(flag("c"), adult.clone())),
            )],
        ] {
            let mut statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"));
            statute.preconditions = preconditions.clone();
            let exporter = StipulaExporter::new().with_parties(vec!["X".to_string()]);
            let (output, _) = exporter.export(&[statute]).unwrap();
            let (back, _) = StipulaImporter::new().import(&output).unwrap();
            let same = |conditions: &[Condition]| {
                crate::comparison::conjuncts(conditions)
                    .into_keys()
                    .collect::<Vec<_>>()
            };
            // The first condition names the party.
            assert_eq!(
                same(&back[0].preconditions[1..]),
                same(&preconditions),
                "{output}"
            );
        }
    }

    #[test]
    fn assets_outside_of_an_agreement_are_reported() {
        let source = "assets wallet\nagreement A(X) {\n  y -o wallet\n}\n";
        let (_, report) = StipulaImporter::new().import(source).unwrap();
        for word in ["declaration 'wallet'", "transfer of 'y'"] {
            assert!(
                report.unsupported_features.iter().any(|u| u.contains(word)),
                "{word}: {:?}",
                report.unsupported_features
            );
        }
    }

    #[test]
    fn test_stipula_with_multiple_conditions() {
        let exporter = StipulaExporter::new();
        let statute = Statute::new(
            "multi-cond",
            "Multi Condition",
            Effect::new(EffectType::Grant, "Grant"),
        )
        .with_precondition(Condition::And(
            Box::new(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            }),
            Box::new(Condition::AttributeEquals {
                key: "verified".to_string(),
                value: "true".to_string(),
            }),
        ));

        let (output, _) = exporter.export(&[statute]).unwrap();
        assert!(output.contains("&&"));
    }
}
