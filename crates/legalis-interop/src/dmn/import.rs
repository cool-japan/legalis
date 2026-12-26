//! Reads the decision tables of a DMN document of any version.

use super::export::EFFECTS;
use super::feel::{Scope, read_cell, read_expression, string_literal};
use crate::condition_expr::excerpt;
use crate::xml_tree::{self, Element};
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use chrono::{DateTime, NaiveDate, Utc};
use legalis_core::{Condition, Effect, EffectType, Statute, StatuteException, TemporalValidity};
use std::collections::HashSet;

/// For the hit policy FIRST every rule is given the negation of the rules
/// before it; the size of that grows with the square of their number.
const MAX_ORDERED_RULES: usize = 64;

fn error(message: impl std::fmt::Display) -> InteropError {
    InteropError::ParseError(format!("Not a valid DMN document: {message}"))
}

pub(super) fn read(source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let document = xml_tree::read(source.trim_start_matches('\u{feff}'))?;
    let mut roots = document.elements();
    let root = match (roots.next(), roots.next()) {
        (Some(root), None) if root.name == "definitions" => root,
        _ => return Err(error("the root element has to be 'definitions'")),
    };
    let decisions: Vec<&Element> = root.elements().filter(|e| e.name == "decision").collect();
    if decisions.is_empty() {
        return Err(error("there is no decision"));
    }
    let mut report = ConversionReport::new(LegalFormat::Dmn, LegalFormat::Legalis);
    let mut reader = Reader {
        scope: scope(root),
        feel: is_feel(root, true),
        report: &mut report,
        used: HashSet::new(),
    };
    for (kind, what) in [
        ("businessKnowledgeModel", "business knowledge model"),
        ("decisionService", "decision service"),
    ] {
        for element in root.elements().filter(|e| e.name == kind) {
            let name = element.attribute("name").unwrap_or_default();
            reader.lost(format!("the {what} '{name}' is not imported"));
        }
    }
    let mut statutes = Vec::new();
    for (n, decision) in decisions.into_iter().enumerate() {
        reader.decision(decision, n + 1, &mut statutes)?;
    }
    report.statutes_converted = statutes.len();
    Ok((statutes, report))
}

/// The names that expressions can use.
fn scope(root: &Element) -> Scope {
    let mut scope = Scope::default();
    for element in root.find_all(&["inputData", "decision"]) {
        let variable = element.child("variable").and_then(|v| v.attribute("name"));
        for name in [element.attribute("name"), variable].into_iter().flatten() {
            scope.names.push(name.trim().to_string());
        }
        let described = element
            .child("extensionElements")
            .is_some_and(|e| e.child("described").is_some());
        if described && let Some(name) = element.attribute("name") {
            let text = element.child("description").map(Element::raw_text);
            scope
                .described
                .insert(name.to_string(), text.unwrap_or_default());
        }
    }
    scope
        .names
        .sort_by_key(|name| std::cmp::Reverse(name.len()));
    scope.names.dedup();
    scope
}

/// Whether the expressions of an element are FEEL. Without a word about it
/// they are what those around them are.
fn is_feel(element: &Element, around: bool) -> bool {
    let language = element.attribute("expressionLanguage");
    language.map_or(around, |l| {
        l.is_empty() || l.to_ascii_lowercase().contains("feel")
    })
}

struct Reader<'r> {
    scope: Scope,
    feel: bool,
    report: &'r mut ConversionReport,
    used: HashSet<String>,
}

struct Input {
    label: String,
    expression: String,
    feel: bool,
    exception: Option<(String, String)>,
}

/// The text of the `text` child.
fn text_of(element: &Element) -> String {
    element
        .child("text")
        .map(Element::raw_text)
        .unwrap_or_default()
}

fn attribute(element: &Element, name: &str) -> Option<String> {
    element.attribute(name).map(str::to_string)
}

impl Reader<'_> {
    fn lost(&mut self, note: String) {
        self.report.add_unsupported(note);
    }

    /// An id that no other statute of the document has.
    fn id(&mut self, wanted: String) -> String {
        let mut id = wanted.clone();
        let mut n = 2;
        while !self.used.insert(id.clone()) {
            id = format!("{wanted}-{n}");
            n += 1;
        }
        if id != wanted {
            self.report.add_warning(format!(
                "the id '{wanted}' is there twice; one is now '{id}'"
            ));
        }
        id
    }

    fn decision(
        &mut self,
        decision: &Element,
        n: usize,
        statutes: &mut Vec<Statute>,
    ) -> InteropResult<()> {
        let id = attribute(decision, "id").unwrap_or_else(|| format!("decision-{n}"));
        let name = attribute(decision, "name").unwrap_or_else(|| id.clone());
        let own = decision
            .child("extensionElements")
            .and_then(|e| e.child("statute"));
        if let Some(table) = decision.child("decisionTable") {
            return self.table(&id, &name, own, table, statutes);
        }
        // Not a grant without conditions: nobody knows what is decided.
        let logic = match decision.child("literalExpression") {
            Some(literal) => {
                let text = text_of(literal);
                self.lost(format!(
                    "the expression of decision '{id}' is kept as text: {}",
                    excerpt(&text)
                ));
                text.trim().to_string()
            }
            None => {
                self.lost(format!(
                    "the logic of decision '{id}' is not a decision table"
                ));
                String::new()
            }
        };
        let logic = if logic.is_empty() {
            format!("the decision '{name}' has no logic that can be read")
        } else {
            logic
        };
        let id = self.id(id);
        let effect = Effect::new(EffectType::Custom, name.clone());
        statutes.push(Statute::new(id, name, effect).with_precondition(Condition::custom(logic)));
        Ok(())
    }

    fn table(
        &mut self,
        id: &str,
        name: &str,
        own: Option<&Element>,
        table: &Element,
        statutes: &mut Vec<Statute>,
    ) -> InteropResult<()> {
        let feel = is_feel(table, self.feel);
        let inputs: Vec<Input> = table
            .elements()
            .filter(|e| e.name == "input")
            .enumerate()
            .map(|(k, input)| {
                let expression = input.child("inputExpression");
                let label = attribute(input, "label").unwrap_or_default();
                let text = expression
                    .map(text_of)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let exception = input
                    .child("extensionElements")
                    .and_then(|e| e.child("exception"))
                    .map(|e| {
                        let text = |name| attribute(e, name).unwrap_or_default();
                        (text("id"), text("description"))
                    });
                let expression_text = match (text.is_empty(), label.trim().is_empty()) {
                    (false, _) => text,
                    (true, false) => label.trim().to_string(),
                    (true, true) => format!("input {}", k + 1),
                };
                Input {
                    label,
                    expression: expression_text,
                    feel: expression.map_or(feel, |e| is_feel(e, feel)),
                    exception,
                }
            })
            .collect();
        // A column that is an expression with a name in it that nobody
        // declared: `Guest Count`.
        let outputs: Vec<&Element> = table.elements().filter(|e| e.name == "output").collect();
        for input in &inputs {
            if input.expression == input.label.trim() && !input.label.is_empty() {
                self.scope.names.push(input.expression.clone());
            }
        }
        self.scope
            .names
            .sort_by_key(|name| std::cmp::Reverse(name.len()));
        if outputs
            .iter()
            .any(|o| o.child("defaultOutputEntry").is_some())
        {
            self.lost(format!(
                "the default output of the table of decision '{id}'"
            ));
        }

        let policy = table
            .attribute("hitPolicy")
            .unwrap_or("UNIQUE")
            .to_uppercase();
        let policy = policy.replace('_', " ");
        let rules: Vec<&Element> = table.elements().filter(|e| e.name == "rule").collect();
        if rules.is_empty() {
            self.lost(format!("the table of decision '{id}' has no rules"));
        }
        let mut before: Vec<Vec<Condition>> = Vec::new();
        let single = rules.len() == 1;
        for (k, rule) in rules.iter().enumerate() {
            let rule_id = attribute(rule, "id").unwrap_or_else(|| (k + 1).to_string());
            let place = format!("rule '{rule_id}' of decision '{id}'");
            let entries = |kind: &'static str| -> Vec<&Element> {
                rule.elements().filter(|e| e.name == kind).collect()
            };
            let (cells, results) = (entries("inputEntry"), entries("outputEntry"));
            if cells.len() != inputs.len() || results.len() != outputs.len() {
                return Err(error(format!(
                    "{place} has {} and {} entries for {} inputs and {} outputs",
                    cells.len(),
                    results.len(),
                    inputs.len(),
                    outputs.len()
                )));
            }
            let mut preconditions = Vec::new();
            let mut exceptions = Vec::new();
            for (input, cell) in inputs.iter().zip(cells) {
                let text = text_of(cell);
                if let Some((id, description)) = &input.exception
                    && let Some(condition) = self.exception(input, &text)
                {
                    exceptions.push(StatuteException::new(id, description, condition));
                    continue;
                }
                let feel = is_feel(cell, input.feel);
                preconditions.extend(self.condition(input, &text, feel, &place));
            }
            let conditions = match policy.as_str() {
                "FIRST" => {
                    let earlier = before.clone();
                    before.push(preconditions.clone());
                    match self.unless_earlier(preconditions, &earlier, &place) {
                        Some(conditions) => conditions,
                        None => continue,
                    }
                }
                "PRIORITY" if !single => {
                    self.lost(format!(
                        "{place}: the priority of the rules is kept as text"
                    ));
                    let rest = "no rule with an output of a higher priority applies";
                    preconditions.push(Condition::custom(rest));
                    preconditions
                }
                _ => preconditions,
            };
            let mut statute = match own {
                Some(own) if single => self.own_statute(own, name, id)?,
                _ => {
                    let id = if single {
                        id.to_string()
                    } else {
                        format!("{id}-{rule_id}")
                    };
                    let id = self.id(id);
                    Statute::new(id, name, Effect::new(EffectType::Custom, name))
                }
            };
            statute.preconditions = conditions;
            statute.exceptions = exceptions;
            statute.effect = self.effect(name, own.is_some(), rule, &outputs, &results, &place);
            statutes.push(statute);
        }
        if !single && !rules.is_empty() {
            match policy.as_str() {
                "UNIQUE" | "ANY" | "FIRST" | "PRIORITY" => {}
                "COLLECT" => {
                    if let Some(how) = table.attribute("aggregation") {
                        self.lost(format!(
                            "the table of decision '{id}' combines its results with {how}"
                        ));
                    }
                }
                "RULE ORDER" | "OUTPUT ORDER" => {
                    self.lost(format!("the order of the results of decision '{id}'"));
                }
                other => self.lost(format!("the hit policy '{other}' of decision '{id}'")),
            }
        }
        Ok(())
    }

    fn condition(
        &mut self,
        input: &Input,
        cell: &str,
        feel: bool,
        place: &str,
    ) -> Option<Condition> {
        if !(feel && input.feel) {
            let cell = cell.trim();
            if cell.is_empty() || cell == "-" {
                return None;
            }
            let text = format!("{}: {cell}", input.expression);
            self.lost(format!(
                "{place}: a condition in another language than FEEL is kept as text: {}",
                excerpt(&text)
            ));
            return Some(Condition::custom(text));
        }
        let (condition, unknown) = read_cell(&input.expression, cell, &self.scope);
        for text in unknown {
            self.lost(format!(
                "{place}: a condition is kept as text: {}",
                excerpt(&text)
            ));
        }
        condition
    }

    /// The condition `c` of an input `not(c)` that is an exception.
    fn exception(&mut self, input: &Input, cell: &str) -> Option<Condition> {
        let inner = input.expression.strip_prefix("not(")?.strip_suffix(')')?;
        if cell.trim() != "true" {
            return None;
        }
        let (condition, unknown) = read_expression(inner, &self.scope);
        unknown.is_empty().then_some(condition)
    }

    /// The conditions of a rule that applies when none before it does;
    /// `None` when it never applies.
    fn unless_earlier(
        &mut self,
        mut conditions: Vec<Condition>,
        earlier: &[Vec<Condition>],
        place: &str,
    ) -> Option<Vec<Condition>> {
        if earlier.iter().any(Vec::is_empty) {
            self.report.add_warning(format!(
                "{place} never applies: a rule before it always does"
            ));
            return None;
        }
        if earlier.len() >= MAX_ORDERED_RULES {
            self.lost(format!("{place}: the order of the rules is kept as text"));
            conditions.push(Condition::custom("no earlier rule of the table applies"));
            return Some(conditions);
        }
        for rule in earlier {
            let mut parts = rule.iter().rev().cloned();
            let last = parts.next()?;
            let all = parts.fold(last, |right, left| {
                Condition::And(Box::new(left), Box::new(right))
            });
            let none = Condition::Not(Box::new(all));
            if none.check_nesting().is_err() {
                self.lost(format!("{place}: the order of the rules is kept as text"));
                conditions.push(Condition::custom("no earlier rule of the table applies"));
                return Some(conditions);
            }
            conditions.push(none);
        }
        Some(conditions)
    }

    fn effect(
        &mut self,
        name: &str,
        own: bool,
        rule: &Element,
        outputs: &[&Element],
        results: &[&Element],
        place: &str,
    ) -> Effect {
        let mut values = Vec::new();
        for (k, (output, result)) in outputs.iter().zip(results).enumerate() {
            let named = attribute(output, "name").or_else(|| attribute(output, "label"));
            let named = named.filter(|n| !n.is_empty()).unwrap_or_else(|| {
                if outputs.len() == 1 {
                    name.to_string()
                } else {
                    format!("output {}", k + 1)
                }
            });
            let text = text_of(result);
            let value = string_literal(&text).unwrap_or_else(|| text.trim().to_string());
            values.push((named, value));
        }
        if own
            && let [(first, kind), (second, description), rest @ ..] = values.as_slice()
            && first == "effect type"
            && second == "effect"
            && let Some((kind, _)) = EFFECTS.iter().find(|(_, name)| name == kind)
        {
            let mut effect = Effect::new(kind.clone(), description.clone());
            effect.parameters.extend(rest.iter().cloned());
            return effect;
        }
        let mut described: Vec<String> = rule
            .elements()
            .filter(|e| e.name == "description" || e.name == "annotationEntry")
            .map(Element::text)
            .filter(|text| !text.is_empty())
            .collect();
        if described.is_empty() {
            let shown = values.iter().filter(|(_, value)| !value.is_empty());
            described.extend(shown.map(|(name, value)| format!("{name}: {value}")));
        }
        if described.is_empty() {
            described.push(name.to_string());
        }
        let mut effect = Effect::new(EffectType::Custom, described.join("; "));
        for (named, value) in values {
            if value.is_empty() || value == "-" {
                continue;
            }
            if effect.parameters.insert(named.clone(), value).is_some() {
                self.lost(format!("{place}: the output '{named}' is there twice"));
            }
        }
        effect
    }

    /// The statute that this crate exported, without conditions and effect.
    fn own_statute(&mut self, own: &Element, name: &str, id: &str) -> InteropResult<Statute> {
        let id = self.id(attribute(own, "id").unwrap_or_else(|| id.to_string()));
        let mut statute = Statute::new(id, name, Effect::new(EffectType::Custom, name));
        let wrong =
            |what: &str, value: &str| error(format!("'{value}' as the {what} of a statute"));
        if let Some(version) = own.attribute("version") {
            statute.version = version.parse().map_err(|_| wrong("version", version))?;
        }
        let day = |what: &str| -> InteropResult<Option<NaiveDate>> {
            let value = own.attribute(what);
            value
                .map(|v| v.parse().map_err(|_| wrong(what, v)))
                .transpose()
        };
        let time = |what: &str| -> InteropResult<Option<DateTime<Utc>>> {
            let value = own.attribute(what);
            value
                .map(|v| v.parse().map_err(|_| wrong(what, v)))
                .transpose()
        };
        let mut validity = TemporalValidity::new();
        validity.effective_date = day("effective")?;
        validity.expiry_date = day("expiry")?;
        validity.enacted_at = time("enacted")?;
        validity.amended_at = time("amended")?;
        statute.temporal_validity = validity;
        statute.jurisdiction = attribute(own, "jurisdiction");
        statute.discretion_logic = attribute(own, "discretion");
        for element in own.elements() {
            let value = attribute(element, "value").unwrap_or_default();
            match element.name.as_str() {
                "derivesFrom" => statute.derives_from.push(value),
                "appliesTo" => statute.applies_to.push(value),
                _ => {}
            }
        }
        Ok(statute)
    }
}
