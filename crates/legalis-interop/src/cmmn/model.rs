//! Reads the plan items of case plans and the sentries that guard them.

use crate::xml_tree::{self, Element};
use crate::xml_write;
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use legalis_core::{Condition, Effect, EffectType, Statute};

/// A case plan item that is a statute: its definition and its conditions.
struct Item<'e> {
    definition: &'e Element,
    conditions: Vec<Condition>,
}

fn invalid(message: impl Into<String>) -> InteropError {
    InteropError::ParseError(message.into())
}

/// Reads all cases of a document.
pub(super) fn read(source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let root = xml_tree::read(source)?;
    let cases = root.find_all(&["case"]);
    if cases.is_empty() {
        return Err(invalid("the document has no CMMN case"));
    }
    let mut report = ConversionReport::new(LegalFormat::Cmmn, LegalFormat::Legalis);
    let mut statutes = Vec::new();
    let mut assumed = false;
    for (n, case) in cases.iter().enumerate() {
        let id = case
            .attribute("legalisId")
            .or_else(|| case.attribute("id"))
            .map_or_else(|| format!("case_{}", n + 1), str::to_string);
        let title = case.attribute("name").unwrap_or(&id).to_string();
        let mut items = Vec::new();
        if let Some(plan) = case.child("casePlanModel") {
            stage(plan, &mut Vec::new(), &mut items, &mut report)?;
        }
        if items.is_empty() {
            report.add_warning(format!(
                "the case '{id}' has no task and states no condition"
            ));
            statutes.push(Statute::new(
                id.clone(),
                title.clone(),
                Effect::new(EffectType::Custom, title),
            ));
            continue;
        }
        let single = items.len() == 1;
        for item in items {
            let own = item.definition.attribute("id").unwrap_or("task");
            let name = item.definition.attribute("name").unwrap_or(own);
            let (statute_id, statute_title) = if single {
                (id.clone(), title.clone())
            } else {
                (format!("{id}.{own}"), name.to_string())
            };
            let effect_type = xml_write::effect_of(item.definition.attribute("legalisEffect"))
                .unwrap_or_else(|| {
                    assumed = true;
                    EffectType::Obligation
                });
            let mut statute =
                Statute::new(statute_id, statute_title, Effect::new(effect_type, name));
            statute.preconditions = item.conditions;
            statutes.push(statute);
        }
    }
    if assumed {
        report.add_warning(
            "CMMN states no deontic modality; tasks without legalisEffect are obligations",
        );
    }
    report.statutes_converted = statutes.len();
    Ok((statutes, report))
}

/// Reads the plan items of a stage. `outer` are the conditions of the stage.
/// The recursion is bounded by the nesting limit of [`xml_tree`].
fn stage<'e>(
    stage_element: &'e Element,
    outer: &mut Vec<Condition>,
    items: &mut Vec<Item<'e>>,
    report: &mut ConversionReport,
) -> InteropResult<()> {
    let find = |id: &str| {
        stage_element
            .elements()
            .find(|e| e.attribute("id") == Some(id))
    };
    for plan_item in stage_element.elements().filter(|e| e.name == "planItem") {
        let reference = plan_item
            .attribute("definitionRef")
            .ok_or_else(|| invalid("a plan item has no definitionRef"))?;
        let definition = find(reference)
            .ok_or_else(|| invalid(format!("no definition has the id '{reference}'")))?;
        let mut alternatives: Vec<Option<Condition>> = Vec::new();
        for criterion in plan_item.elements() {
            if criterion.name == "exitCriterion" {
                report.add_unsupported("exit criteria of the case plan");
            }
            if criterion.name != "entryCriterion" {
                continue;
            }
            let reference = criterion
                .attribute("sentryRef")
                .ok_or_else(|| invalid("an entry criterion has no sentryRef"))?;
            let sentry = find(reference)
                .ok_or_else(|| invalid(format!("no sentry has the id '{reference}'")))?;
            alternatives.push(sentry_condition(sentry, &find, report)?);
        }
        // Any entry criterion lets the item start; one without a condition
        // lets it start always.
        let own = if alternatives.iter().any(Option::is_none) {
            None
        } else {
            let mut alternatives = alternatives.into_iter().flatten();
            alternatives.next().map(|first| {
                alternatives.fold(first, |a, b| Condition::Or(Box::new(a), Box::new(b)))
            })
        };
        let added = xml_write::preconditions(own);
        let conditions: Vec<Condition> = outer.iter().cloned().chain(added.clone()).collect();
        for condition in &conditions {
            condition
                .check_nesting()
                .map_err(|e| invalid(format!("the entry criteria are too deep: {e}")))?;
        }
        if definition.name == "stage" {
            let before = outer.len();
            outer.extend(added);
            stage(definition, outer, items, report)?;
            outer.truncate(before);
        } else if definition.is(&[
            "task",
            "humanTask",
            "processTask",
            "caseTask",
            "decisionTask",
            "milestone",
        ]) {
            items.push(Item {
                definition,
                conditions,
            });
        } else {
            report.add_unsupported(format!("plan item definition <{}>", definition.name));
        }
    }
    Ok(())
}

fn sentry_condition<'e>(
    sentry: &'e Element,
    find: &impl Fn(&str) -> Option<&'e Element>,
    report: &mut ConversionReport,
) -> InteropResult<Option<Condition>> {
    let mut parts = Vec::new();
    for part in sentry.elements() {
        match part.name.as_str() {
            "ifPart" => {
                if let Some(condition) = part.child("condition")
                    && let Some(condition) = xml_write::read_expression(&condition.text(), report)
                {
                    parts.push(condition);
                }
            }
            name if name.ends_with("OnPart") => {
                let source = part.attribute("sourceRef").unwrap_or_default();
                let source = find(source)
                    .and_then(|item| item.attribute("definitionRef").and_then(find))
                    .and_then(|definition| definition.attribute("name"))
                    .unwrap_or(source);
                let event = part
                    .child("standardEvent")
                    .map_or_else(|| "occurs".to_string(), Element::text);
                parts.push(Condition::custom(format!(
                    "the event '{event}' of '{source}' has occurred"
                )));
            }
            _ => {}
        }
    }
    let mut parts = parts.into_iter();
    Ok(parts
        .next()
        .map(|first| parts.fold(first, |a, b| Condition::And(Box::new(a), Box::new(b)))))
}
