//! Reading L4 text: statements, their clauses and what they mean.
//!
//! A statement starts at a line whose first word is `RULE`, `GIVEN`,
//! `DECIDE`, `DEFAULT` or `DEFINE` and goes on to the next such line.
//! `//`, `--` and `#` start comments. The supported forms:
//!
//! ```text
//! RULE name [WHEN condition] [UNLESS condition] THEN party modality action [UNLESS condition]
//! GIVEN condition [THEN] party modality action
//! DECIDE name                        a table: column titles, then one rule a row;
//! | income   | age   | bracket |     the last column is what is decided
//! | > 50000  | >= 65 | high    |
//! DECIDE name IF condition THEN value ... [OTHERWISE value]
//! DECIDE name [IS value] IF condition
//! DEFAULT [party modality] text UNLESS condition
//! ```
//!
//! with the modalities `MUST`, `SHALL`, `MAY`, `SHANT` and their negations.
//! Everything else is reported as not converted, by line.

use super::{DecisionTable, DecisionTableRow, DefaultRule, DeonticModality, TemporalOperator};
use crate::condition_expr::{self as expr, Kind, Token, excerpt, span};
use crate::record_stream::Position;
use crate::{ConversionReport, InteropError, InteropResult};
use legalis_core::{Condition, Effect, EffectType, Statute, StatuteException};
use std::collections::HashSet;

/// Most `IF` clauses of one `DECIDE`: each clause also carries the negated
/// conditions of the clauses before it.
const MAX_DECIDE_CLAUSES: usize = 256;

/// What the importer was asked to convert.
#[derive(Debug, Clone, Copy)]
pub(super) struct Options {
    pub(super) decision_tables: bool,
    pub(super) temporal: bool,
    pub(super) defaults: bool,
}

/// A statement without its comments.
struct Statement {
    /// Line of its first word (1-based).
    line: usize,
    text: String,
}

fn first_word(line: &str) -> &str {
    line.split_whitespace().next().unwrap_or_default()
}

pub(crate) fn starts_statement(line: &str) -> bool {
    ["RULE", "GIVEN", "DECIDE", "DEFAULT", "DEFINE"]
        .iter()
        .any(|k| first_word(line).eq_ignore_ascii_case(k))
}

/// `line` without its comment. A comment mark inside a word (`https://`) or
/// inside quotation marks is text.
fn without_comment(line: &str) -> &str {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        return "";
    }
    if trimmed.starts_with('|') {
        return line;
    }
    let mut quote = None;
    let mut before = ' ';
    let mut chars = line.char_indices();
    while let Some((at, c)) = chars.next() {
        match quote {
            Some(_) if c == '\\' => {
                chars.next();
            }
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '`' => quote = Some(c),
            None if before.is_whitespace() => {
                let rest = line.get(at..).unwrap_or_default();
                if rest.starts_with("//") || rest.starts_with("--") {
                    return line.get(..at).unwrap_or_default();
                }
            }
            None => {}
        }
        before = c;
    }
    line
}

fn statements(source: &str) -> Vec<Statement> {
    let mut statements: Vec<Statement> = Vec::new();
    for (n, line) in source.lines().enumerate() {
        let line = without_comment(line).trim_end();
        if line.trim().is_empty() {
            continue;
        }
        match statements.last_mut() {
            Some(open) if !starts_statement(line) => {
                open.text.push('\n');
                open.text.push_str(line);
            }
            _ => statements.push(Statement {
                line: n + 1,
                text: line.to_string(),
            }),
        }
    }
    statements
}

/// The byte offset of the line at which each statement of `source` starts.
pub(crate) fn starts(source: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut at = 0;
    let mut lines = source.split_inclusive('\n');
    let mut passed = 0;
    for statement in statements(source) {
        while passed + 1 < statement.line {
            at += lines.next().map_or(0, str::len);
            passed += 1;
        }
        found.push(at);
    }
    found
}

/// Reads every statement of `source`, which comes after what `position`
/// says.
///
/// # Errors
///
/// [`InteropError::ParseError`] naming the line of a statement that starts
/// like a supported one and does not have its form.
pub(super) fn read(
    source: &str,
    options: Options,
    position: &mut Position,
    report: &mut ConversionReport,
) -> InteropResult<Vec<Statute>> {
    let mut reader = Reader {
        options,
        report,
        statutes: Vec::new(),
        ids: &mut position.ids,
    };
    for mut statement in statements(source) {
        statement.line += position.lines;
        reader.statement(&statement).map_err(|e| {
            let message = match e {
                InteropError::ParseError(message) => message,
                other => other.to_string(),
            };
            InteropError::ParseError(format!("L4, line {}: {message}", statement.line))
        })?;
    }
    Ok(reader.statutes)
}

fn malformed(message: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(message.to_string())
}

/// The first position in `tokens`, outside parentheses, of one of `words`.
/// Parentheses that do not match (free text) are taken as text.
fn find(source: &str, tokens: &[Token], words: &[&str]) -> Option<usize> {
    let mut depth = 0i64;
    let mut lowest = 0;
    for token in tokens {
        depth += match token.kind {
            Kind::Open => 1,
            Kind::Close => -1,
            _ => 0,
        };
        lowest = depth.min(lowest);
    }
    let balanced = depth == 0 && lowest == 0;
    let mut depth = 0i64;
    tokens.iter().position(|token| {
        match token.kind {
            Kind::Open if balanced => depth += 1,
            Kind::Close if balanced => depth -= 1,
            _ => {}
        }
        depth == 0 && words.iter().any(|word| token.is(source, word))
    })
}

/// `tokens` cut at every top-level `UNLESS`.
fn split_unless<'t>(source: &str, mut tokens: &'t [Token]) -> Vec<&'t [Token]> {
    let mut parts = Vec::new();
    while let Some(at) = find(source, tokens, &["unless"]) {
        let (before, after) = tokens.split_at(at);
        parts.push(before);
        tokens = after.get(1..).unwrap_or_default();
    }
    parts.push(tokens);
    parts
}

/// The text of a name or an action: a single quoted word without its
/// quotes, anything else as written on one line.
fn phrase(source: &str, tokens: &[Token]) -> String {
    match tokens {
        [token] => token.text(source),
        _ => {
            let text = span(source, tokens);
            if text.contains('\n') {
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            } else {
                text.to_string()
            }
        }
    }
}

const MODALITIES: [&str; 5] = ["must", "shall", "may", "shant", "shan't"];

/// `party modality action [UNLESS condition]`.
struct Action<'t> {
    party: String,
    modality: DeonticModality,
    body: &'t [Token],
    exceptions: Vec<&'t [Token]>,
}

fn action<'t>(source: &str, tokens: &'t [Token]) -> InteropResult<Action<'t>> {
    let at = find(source, tokens, &MODALITIES)
        .ok_or_else(|| malformed("MUST, SHALL, MAY or SHANT is missing"))?;
    let (party, rest) = tokens.split_at(at);
    let party = phrase(source, party);
    if party.is_empty() {
        return Err(malformed("the party before the modality is missing"));
    }
    let (modality, mut rest) = rest
        .split_first()
        .ok_or_else(|| malformed("the modality is missing"))?;
    let mut modality = if modality.is(source, "may") {
        DeonticModality::May
    } else if modality.is(source, "must") || modality.is(source, "shall") {
        DeonticModality::Must
    } else {
        DeonticModality::Shant
    };
    if let Some((first, after)) = rest.split_first()
        && first.kind == Kind::Not
        && modality != DeonticModality::Shant
    {
        modality = DeonticModality::Shant;
        rest = after;
    }
    // A rule on the same line would otherwise become part of the action.
    if let Some(rule) = find(source, rest, &["rule"])
        && let Some(rest) = rest.get(rule..)
        && find(source, rest, &["when", "if"]).is_some()
        && find(source, rest, &["then"]).is_some()
    {
        return Err(malformed("a second RULE has to start on its own line"));
    }
    let mut parts = split_unless(source, rest).into_iter();
    let body = parts.next().unwrap_or_default();
    if body.is_empty() {
        return Err(malformed("the action after the modality is missing"));
    }
    Ok(Action {
        party,
        modality,
        body,
        exceptions: parts.collect(),
    })
}

const TEMPORAL: [&str; 4] = ["within", "before", "after", "until"];

/// The time limits named in the text of an action.
fn temporal_operators(source: &str, body: &[Token]) -> Vec<TemporalOperator> {
    let mut found = Vec::new();
    let mut rest = body;
    while let Some(at) = find(source, rest, &TEMPORAL) {
        let Some((keyword, after)) = rest.get(at..).and_then(<[Token]>::split_first) else {
            break;
        };
        let end = find(source, after, &TEMPORAL).unwrap_or(after.len());
        let text = phrase(source, after.get(..end).unwrap_or_default());
        if !text.is_empty() {
            found.push(match keyword.raw(source).to_ascii_lowercase().as_str() {
                "within" => TemporalOperator::Within(text),
                "before" => TemporalOperator::Before(text),
                "after" => TemporalOperator::After(text),
                _ => TemporalOperator::Until(text),
            });
        }
        rest = after;
    }
    found
}

struct Reader<'r> {
    options: Options,
    report: &'r mut ConversionReport,
    statutes: Vec<Statute>,
    ids: &'r mut HashSet<String>,
}

impl Reader<'_> {
    fn statement(&mut self, statement: &Statement) -> InteropResult<()> {
        let text = statement.text.as_str();
        let keyword = first_word(text).to_ascii_uppercase();
        if keyword == "DECIDE" && text.lines().any(|l| l.trim_start().starts_with('|')) {
            return self.table(text);
        }
        let tokens = match expr::tokenize(text) {
            Ok(tokens) => tokens,
            // Free text around the rules may contain a lone quotation mark.
            Err(_) if !starts_statement(text) => Vec::new(),
            Err(e) => return Err(e),
        };
        let rest = tokens.get(1..).unwrap_or_default();
        let has = |words: &[&str]| find(text, rest, words).is_some();
        match keyword.as_str() {
            "RULE" => self.rule(text, rest),
            // `GIVEN x IS A Number ... GIVETH` declares, it does not rule.
            "GIVEN" if has(&MODALITIES) && !has(&["giveth"]) => self.given(text, rest),
            "DECIDE" if has(&["if"]) => self.decide(text, rest),
            "DEFAULT" => self.default_rule(text, rest),
            _ => {
                self.report.add_unsupported(format!(
                    "L4 statement in line {} not converted: {}",
                    statement.line,
                    excerpt(text)
                ));
                Ok(())
            }
        }
    }

    fn condition(&mut self, source: &str, tokens: &[Token]) -> InteropResult<Option<Condition>> {
        let parsed = expr::parse_tokens(source, tokens)?;
        self.note_text(parsed.not_understood);
        Ok(parsed.condition)
    }

    fn note_text(&mut self, not_understood: Vec<String>) {
        for text in not_understood {
            self.report.add_unsupported(format!(
                "L4 condition kept as text, no program can decide it: {}",
                excerpt(&text)
            ));
        }
    }

    fn add_exceptions(
        &mut self,
        source: &str,
        parts: &[&[Token]],
        statute: &mut Statute,
    ) -> InteropResult<()> {
        for part in parts {
            let condition = self
                .condition(source, part)?
                .ok_or_else(|| malformed("UNLESS TRUE: the rule would never apply"))?;
            statute.exceptions.push(StatuteException::new(
                format!("exception-{}", statute.exceptions.len() + 1),
                phrase(source, part),
                condition,
            ));
        }
        Ok(())
    }

    /// Adds `statute` under an id that no other statute of the text has.
    fn push(&mut self, mut statute: Statute) {
        let id = statute.id.clone();
        let mut n = 1;
        while !self.ids.insert(statute.id.clone()) {
            n += 1;
            statute.id = format!("{id}-{n}");
        }
        self.statutes.push(statute);
    }

    /// The statute for an action, with its party, time limits and
    /// exceptions.
    fn deontic(
        &mut self,
        id: String,
        title: &str,
        source: &str,
        action: &Action<'_>,
    ) -> InteropResult<Statute> {
        let effect = Effect::new(
            action.modality.to_effect_type(),
            phrase(source, action.body),
        )
        .with_parameter(super::PARTY, action.party.as_str());
        let mut statute = Statute::new(id, title, effect);
        if self.options.temporal {
            let operators = temporal_operators(source, action.body);
            for operator in &operators {
                let (key, value) = operator.parts();
                let parameters = &mut statute.effect.parameters;
                parameters
                    .entry(key.to_string())
                    .or_insert(value.to_string());
            }
            if !operators.is_empty() {
                self.report.add_warning(format!(
                    "Found {} temporal operator(s): {} (kept in the text and the parameters of the effect)",
                    operators.len(),
                    operators
                        .iter()
                        .map(|o| {
                            let (key, value) = o.parts();
                            format!("{} {value}", key.to_ascii_uppercase())
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        self.add_exceptions(source, &action.exceptions, &mut statute)?;
        Ok(statute)
    }

    fn rule(&mut self, source: &str, tokens: &[Token]) -> InteropResult<()> {
        let end = find(source, tokens, &["when", "if", "unless", "then"])
            .ok_or_else(|| malformed("a RULE needs WHEN ... THEN"))?;
        let (name, rest) = tokens.split_at(end);
        let name = phrase(source, name);
        let name = name.trim_end_matches(':').trim_end();
        if name.is_empty() {
            return Err(malformed("the RULE has no name"));
        }
        let then = find(source, rest, &["then"]).ok_or_else(|| malformed("THEN is missing"))?;
        let (head, tail) = rest.split_at(then);
        let action = action(source, tail.get(1..).unwrap_or_default())?;
        let id = name.to_lowercase().replace(' ', "-");
        let mut statute = self.deontic(id, name, source, &action)?;
        let has_when = head.first().is_some_and(|t| !t.is(source, "unless"));
        let head = if has_when {
            head.get(1..).unwrap_or_default()
        } else {
            head
        };
        self.conditions(source, head, has_when, &mut statute)?;
        self.push(statute);
        Ok(())
    }

    /// `condition [UNLESS condition]`.
    fn conditions(
        &mut self,
        source: &str,
        tokens: &[Token],
        has_condition: bool,
        statute: &mut Statute,
    ) -> InteropResult<()> {
        let parts = split_unless(source, tokens);
        let Some((condition, exceptions)) = parts.split_first() else {
            return Ok(());
        };
        if has_condition {
            statute
                .preconditions
                .extend(self.condition(source, condition)?);
        }
        self.add_exceptions(source, exceptions, statute)
    }

    fn given(&mut self, source: &str, tokens: &[Token]) -> InteropResult<()> {
        let modality = find(source, tokens, &MODALITIES).unwrap_or_default();
        let before = tokens.get(..modality).unwrap_or_default();
        let (conditions, action_start) = match find(source, before, &["then"]) {
            Some(then) => (then, then + 1),
            // The word before the modality is the party.
            None => {
                let party = modality.saturating_sub(1);
                (party, party)
            }
        };
        let action = action(source, tokens.get(action_start..).unwrap_or_default())?;
        let mut statute = self.deontic("l4-rule".into(), "L4 Rule", source, &action)?;
        let conditions = tokens.get(..conditions).unwrap_or_default();
        self.conditions(source, conditions, true, &mut statute)?;
        self.push(statute);
        Ok(())
    }

    fn default_rule(&mut self, source: &str, tokens: &[Token]) -> InteropResult<()> {
        if !self.options.defaults {
            self.report.add_unsupported(format!(
                "L4 default rule not converted: {}",
                excerpt(source)
            ));
            return Ok(());
        }
        let (id, title) = ("l4-default".to_string(), "L4 Default");
        let parts = split_unless(source, tokens);
        let Some((body, exceptions)) = parts.split_first().filter(|(b, _)| !b.is_empty()) else {
            return Err(malformed("DEFAULT without a rule"));
        };
        let statute = if find(source, body, &MODALITIES).is_some() {
            let mut action = action(source, body)?;
            action.exceptions = exceptions.to_vec();
            self.deontic(id, title, source, &action)?
        } else {
            let rule = DefaultRule {
                default_value: phrase(source, body),
                exceptions: exceptions.iter().map(|e| phrase(source, e)).collect(),
            };
            let effect = Effect::new(EffectType::Custom, rule.default_value);
            let mut statute = Statute::new(id, title, effect);
            self.add_exceptions(source, exceptions, &mut statute)?;
            statute
        };
        self.push(statute);
        Ok(())
    }

    fn decision(&mut self, name: &str, n: usize, attribute: &str, value: &str) -> Statute {
        Statute::new(
            format!("{}-{n}", name.to_lowercase().replace(' ', "-")),
            format!("{name} {n}"),
            Effect::new(EffectType::StatusChange, format!("{attribute} = {value}"))
                .with_parameter(super::ATTRIBUTE, attribute)
                .with_parameter(super::VALUE, value),
        )
    }

    /// `name [IS value] { IF condition [THEN value] } [OTHERWISE value]`:
    /// the first clause whose condition holds decides.
    fn decide(&mut self, source: &str, tokens: &[Token]) -> InteropResult<()> {
        if !self.options.decision_tables {
            self.report
                .add_unsupported(format!("L4 decision not converted: {}", excerpt(source)));
            return Ok(());
        }
        const CLAUSES: [&str; 3] = ["if", "otherwise", "else"];
        let start = find(source, tokens, &CLAUSES).unwrap_or_default();
        let (head, mut rest) = tokens.split_at(start);
        let (name, fixed) = match find(source, head, &["is"]) {
            Some(at) => (
                phrase(source, head.get(..at).unwrap_or_default()),
                phrase(source, head.get(at + 1..).unwrap_or_default()),
            ),
            None => (phrase(source, head), "true".to_string()),
        };
        if name.is_empty() || fixed.is_empty() {
            return Err(malformed("DECIDE needs a name before IF"));
        }
        let mut earlier: Vec<Condition> = Vec::new();
        let mut decided = false;
        let mut n = 0;
        while let Some((keyword, after)) = rest.split_first() {
            n += 1;
            if n > MAX_DECIDE_CLAUSES {
                return Err(malformed(format!(
                    "DECIDE has more than {MAX_DECIDE_CLAUSES} clauses"
                )));
            }
            if decided {
                return Err(malformed("a DECIDE clause can never be reached"));
            }
            let end = find(source, after, &CLAUSES).unwrap_or(after.len());
            let (clause, next) = after.split_at(end);
            rest = next;
            let (condition, value) = if !keyword.is(source, "if") {
                (None, phrase(source, clause))
            } else {
                let then = find(source, clause, &["then"]);
                let condition = clause.get(..then.unwrap_or(clause.len()));
                let condition = self.condition(source, condition.unwrap_or_default())?;
                let value = then.map_or_else(
                    || fixed.clone(),
                    |at| phrase(source, clause.get(at + 1..).unwrap_or_default()),
                );
                (condition, value)
            };
            if value.is_empty() {
                return Err(malformed("a DECIDE clause has no value"));
            }
            let mut statute = self.decision(&name, n, &name, &value);
            statute.preconditions = earlier
                .iter()
                .map(|c| Condition::Not(Box::new(c.clone())))
                .chain(condition.clone())
                .collect();
            for condition in &statute.preconditions {
                condition.check_nesting().map_err(malformed)?;
            }
            self.push(statute);
            match condition {
                Some(condition) => earlier.push(condition),
                None => decided = true,
            }
        }
        Ok(())
    }

    fn table(&mut self, source: &str) -> InteropResult<()> {
        let table = self.read_table(source)?;
        if !self.options.decision_tables {
            self.report.add_unsupported(format!(
                "L4 decision table '{}' with {} rows not converted",
                table.name,
                table.rows.len()
            ));
            return Ok(());
        }
        let decided = table.columns.last().cloned().unwrap_or_default();
        for (n, row) in table.rows.iter().enumerate() {
            let mut statute = self.decision(&table.name, n + 1, &decided, &row.action);
            for (column, cell) in table.columns.iter().zip(&row.conditions) {
                if let Some(text) = cell_condition(column, cell) {
                    let parsed = expr::parse(&text)?;
                    self.note_text(parsed.not_understood);
                    statute.preconditions.extend(parsed.condition);
                }
            }
            self.push(statute);
        }
        self.report.add_warning(format!(
            "Converted decision table '{}' with {} rows, one statute a row; \
             the table does not say what holds when several rows match",
            table.name,
            table.rows.len()
        ));
        Ok(())
    }

    fn read_table(&mut self, source: &str) -> InteropResult<DecisionTable> {
        let mut lines = source.lines();
        let first = lines.next().unwrap_or_default().trim_start();
        let name = first
            .get(first_word(first).len()..)
            .unwrap_or_default()
            .trim()
            .trim_end_matches(':')
            .to_string();
        if name.is_empty() {
            return Err(malformed("the decision table has no name"));
        }
        let mut table = DecisionTable {
            name,
            columns: Vec::new(),
            rows: Vec::new(),
        };
        for line in lines {
            let line = line.trim();
            let Some(inner) = line.strip_prefix('|') else {
                self.report.add_unsupported(format!(
                    "L4 text in the decision table '{}' not converted: {}",
                    table.name,
                    excerpt(line)
                ));
                continue;
            };
            let inner = inner.strip_suffix('|').unwrap_or(inner);
            let mut cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
            if table.columns.is_empty() {
                if cells.len() < 2 || cells.iter().any(String::is_empty) {
                    return Err(malformed(
                        "a decision table needs a titled column for a condition and one for the decision",
                    ));
                }
                table.columns = cells;
                continue;
            }
            if cells
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|c| c == '-' || c == ':'))
                && cells.iter().any(|c| c.len() > 2)
            {
                continue;
            }
            if cells.len() != table.columns.len() {
                return Err(malformed(format!(
                    "a row of the decision table '{}' has {} cells for {} columns: {}",
                    table.name,
                    cells.len(),
                    table.columns.len(),
                    excerpt(line)
                )));
            }
            let action = cells.pop().unwrap_or_default();
            if action.is_empty() {
                return Err(malformed(format!(
                    "a row of the decision table '{}' decides nothing: {}",
                    table.name,
                    excerpt(line)
                )));
            }
            table.rows.push(DecisionTableRow {
                conditions: cells,
                action,
                priority: None,
            });
        }
        if table.rows.is_empty() {
            return Err(malformed(format!(
                "the decision table '{}' has no rows",
                table.name
            )));
        }
        Ok(table)
    }
}

/// What a cell says about its column, as an expression; `None` for a cell
/// that accepts everything.
fn cell_condition(column: &str, cell: &str) -> Option<String> {
    if matches!(cell, "" | "-" | "*") || cell.eq_ignore_ascii_case("any") {
        return None;
    }
    let plain = expr::tokenize(column).is_ok_and(|tokens| {
        tokens
            .iter()
            .all(|t| t.kind == Kind::Word && !t.is(column, "is"))
    });
    let column = if plain {
        column.to_string()
    } else {
        expr::quoted(column, '`')
    };
    if let Some((low, high)) = cell.split_once("..") {
        return Some(format!("{column} >= {low} AND {column} <= {high}"));
    }
    let tokens = expr::tokenize(cell).unwrap_or_default();
    let is_test = tokens.first().is_some_and(|t| {
        matches!(t.kind, Kind::Compare(_) | Kind::Not)
            || ["is", "in", "exists"].iter().any(|k| t.is(cell, k))
    });
    Some(if is_test {
        format!("{column} {cell}")
    } else if tokens.iter().any(|t| t.kind == Kind::Comma) {
        format!("{column} IN {{{cell}}}")
    } else {
        format!("{column} IS {cell}")
    })
}
