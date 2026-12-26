//! Reads XBRL 2.1 instance documents (XBRL International, "Extensible
//! Business Reporting Language (XBRL) 2.1", sections 4.6 to 4.8).

use super::{XbrlContext, XbrlFact, XbrlInstance, XbrlMetadata, XbrlPeriod, date};
use crate::xml_tree::{self, Element};
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use legalis_core::{Effect, EffectType, Statute};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const INSTANCE: &str = "http://www.xbrl.org/2003/instance";
const ISO4217: &str = "http://www.xbrl.org/2003/iso4217";

/// An instance and what its types have no field for.
pub(super) struct Parsed {
    pub(super) instance: XbrlInstance,
    /// The identifier scheme of each context.
    schemes: HashMap<String, String>,
    /// The dimensions of each context that stand in its scenario.
    scenarios: HashMap<String, BTreeSet<String>>,
    /// The parameters of each fact beyond the fields of [`XbrlFact`].
    extra: Vec<BTreeMap<&'static str, String>>,
    /// The kinds of content that are not read.
    dropped: BTreeSet<String>,
}

impl From<XbrlInstance> for Parsed {
    fn from(instance: XbrlInstance) -> Self {
        Self {
            instance,
            schemes: HashMap::new(),
            scenarios: HashMap::new(),
            extra: Vec::new(),
            dropped: BTreeSet::new(),
        }
    }
}

fn invalid(message: impl Into<String>) -> InteropError {
    InteropError::ParseError(format!("XBRL: {}", message.into()))
}

/// The namespaces in force, innermost last.
type Scope = Vec<(String, String)>;

fn resolve<'s>(scope: &'s Scope, prefix: &str) -> Option<&'s str> {
    scope
        .iter()
        .rev()
        .find(|(p, _)| p == prefix)
        .map(|(_, uri)| uri.as_str())
}

fn split(qualified: &str) -> (&str, &str) {
    qualified.split_once(':').unwrap_or(("", qualified))
}

/// Checks the dates of `period`.
fn checked_period(period: &XbrlPeriod) -> InteropResult<()> {
    let day =
        |text: &str| date::parse(text).ok_or_else(|| invalid(format!("'{text}' is not a date")));
    match period {
        XbrlPeriod::Instant { date } => day(date).map(drop),
        XbrlPeriod::Duration { start, end } => {
            if date::in_order(day(start)?, day(end)?) {
                Ok(())
            } else {
                Err(invalid(format!(
                    "a period ends ({end}) before it starts ({start})"
                )))
            }
        }
    }
}

struct Context {
    context: XbrlContext,
    scheme: String,
    /// The dimensions that stand in the scenario.
    scenario: BTreeSet<String>,
    /// The prefixes of the dimensions and their namespaces.
    namespaces: BTreeMap<String, String>,
}

struct Unit {
    /// `USD`, `pure`, `shares`, `prefix:name` or `a*b/c`.
    text: String,
    currency: Option<String>,
    namespaces: BTreeMap<String, String>,
}

pub(super) fn instance(source: &str) -> InteropResult<Parsed> {
    let document = xml_tree::read(source)?;
    let root = document
        .elements()
        .find(|e| e.name == "xbrl")
        .ok_or_else(|| invalid("the document element is not <xbrl>"))?;
    let mut scope: Scope = root.namespaces.clone();
    if resolve(&scope, split(&root.qualified).0) != Some(INSTANCE) {
        return Err(invalid(format!(
            "<xbrl> is not in the namespace {INSTANCE}"
        )));
    }

    let mut contexts = HashMap::new();
    let mut units = HashMap::new();
    let mut facts = Vec::new();
    let mut schema = None;
    let mut dropped = BTreeSet::new();
    for element in root.elements() {
        match element.name.as_str() {
            "context" => {
                let context = context(element, &mut scope)?;
                if contexts
                    .insert(context.context.id.clone(), context)
                    .is_some()
                {
                    return Err(invalid("two contexts have the same id"));
                }
            }
            "unit" => {
                let id = element
                    .attribute("id")
                    .ok_or_else(|| invalid("a unit has no id"))?;
                if units
                    .insert(id.to_string(), unit(element, &mut scope)?)
                    .is_some()
                {
                    return Err(invalid(format!("two units have the id '{id}'")));
                }
            }
            "schemaRef" => {
                let href = element.attribute("href").map(str::to_string);
                if schema.is_some() {
                    dropped.insert("further schemaRef".to_string());
                } else {
                    schema = href;
                }
            }
            "roleRef" | "arcroleRef" | "linkbaseRef" | "footnoteLink" => {
                dropped.insert(element.name.clone());
            }
            _ => facts.push(element),
        }
    }
    let schema = schema
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("the instance has no schemaRef"))?;

    let mut instance = XbrlInstance {
        metadata: XbrlMetadata {
            document_id: root.attribute("id").unwrap_or_default().to_string(),
            entity_id: String::new(),
            period: String::new(),
            schema_ref: schema,
            currency: None,
        },
        contexts: Vec::new(),
        facts: Vec::new(),
    };
    let mut extra = Vec::new();
    for element in facts {
        let Some(context_ref) = element.attribute("contextRef") else {
            return Err(InteropError::UnsupportedFeature(format!(
                "XBRL tuples (<{}>) are not read",
                element.qualified
            )));
        };
        let context = contexts
            .get(context_ref)
            .ok_or_else(|| invalid(format!("no context has the id '{context_ref}'")))?;
        let added = scope.len();
        scope.extend(element.namespaces.clone());
        let (prefix, _) = split(&element.qualified);
        let namespace = resolve(&scope, prefix).map(str::to_string);
        scope.truncate(added);

        let nil = element
            .attribute("nil")
            .is_some_and(|v| v == "true" || v == "1");
        let value = element.raw_text();
        let unit = match element.attribute("unitRef") {
            Some(id) => Some(
                units
                    .get(id)
                    .ok_or_else(|| invalid(format!("no unit has the id '{id}'")))?,
            ),
            None => None,
        };
        let decimals = element.attribute("decimals");
        let precision = element.attribute("precision");
        if unit.is_some() && !nil && decimals.is_none() && precision.is_none() {
            return Err(invalid(format!(
                "the number <{}> has neither decimals nor precision",
                element.qualified
            )));
        }
        let mut parameters = BTreeMap::new();
        if unit.is_none() && !nil {
            // Without a unit the value is not a number, whatever it looks like.
            parameters.insert("numeric", "false".to_string());
        }
        if let Some(namespace) = namespace {
            parameters.insert("concept_namespace", namespace);
        }
        let decimals = match decimals {
            None => None,
            Some("INF") => {
                parameters.insert("decimals", "INF".to_string());
                None
            }
            Some(text) => Some(
                text.parse::<i32>()
                    .map_err(|_| invalid(format!("decimals '{text}' is not an integer")))?,
            ),
        };
        if let Some(precision) = precision {
            parameters.insert("precision", precision.to_string());
        }
        if nil {
            parameters.insert("nil", "true".to_string());
        }
        let mut namespaces = context.namespaces.clone();
        if let Some(unit) = unit {
            namespaces.extend(unit.namespaces.clone());
            if let Some(currency) = &unit.currency {
                parameters.insert("currency", currency.clone());
            }
        }
        if !namespaces.is_empty() {
            parameters.insert(
                "namespaces",
                serde_json::to_string(&namespaces).map_err(|e| invalid(e.to_string()))?,
            );
        }
        extra.push(parameters);
        instance.facts.push(XbrlFact {
            concept: element.qualified.clone(),
            context_ref: context_ref.to_string(),
            value: if nil { String::new() } else { value },
            unit: unit.map(|u| u.text.clone()),
            decimals,
        });
    }
    let mut schemes = HashMap::new();
    let mut scenarios = HashMap::new();
    for context in contexts.into_values() {
        scenarios.insert(context.context.id.clone(), context.scenario);
        schemes.insert(context.context.id.clone(), context.scheme);
        instance.contexts.push(context.context);
    }
    instance.contexts.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Parsed {
        instance,
        schemes,
        scenarios,
        extra,
        dropped,
    })
}

fn context(element: &Element, scope: &mut Scope) -> InteropResult<Context> {
    let id = element
        .attribute("id")
        .ok_or_else(|| invalid("a context has no id"))?
        .to_string();
    let lacks = |what: &str| invalid(format!("the context '{id}' has no {what}"));
    let entity = element.child("entity").ok_or_else(|| lacks("entity"))?;
    let identifier = entity
        .child("identifier")
        .ok_or_else(|| lacks("entity identifier"))?;
    let scheme = identifier
        .attribute("scheme")
        .ok_or_else(|| lacks("identifier scheme"))?;
    let name = identifier.text();
    if name.is_empty() {
        return Err(lacks("entity identifier"));
    }
    let period = element.child("period").ok_or_else(|| lacks("period"))?;
    let day = |name: &str| period.child(name).map(Element::text);
    let period = match (day("instant"), day("startDate"), day("endDate")) {
        (Some(date), None, None) => XbrlPeriod::Instant { date },
        (None, Some(start), Some(end)) => XbrlPeriod::Duration { start, end },
        _ if period.child("forever").is_some() => {
            return Err(InteropError::UnsupportedFeature(
                "the XBRL period <forever/> has no form in XbrlPeriod".to_string(),
            ));
        }
        _ => return Err(lacks("instant, or start and end date")),
    };

    checked_period(&period)?;

    let mut dimensions = HashMap::new();
    let mut scenario = BTreeSet::new();
    let mut namespaces = BTreeMap::new();
    let containers = [
        (entity.child("segment"), false),
        (element.child("scenario"), true),
    ];
    for (container, is_scenario) in containers {
        let Some(container) = container else { continue };
        for member in container.elements() {
            if !member.is(&["explicitMember", "typedMember"]) {
                return Err(InteropError::UnsupportedFeature(format!(
                    "XBRL segment or scenario content <{}> is not read",
                    member.qualified
                )));
            }
            if member.name == "typedMember" {
                return Err(InteropError::UnsupportedFeature(
                    "XBRL typed dimensions are not read".to_string(),
                ));
            }
            let dimension = member
                .attribute("dimension")
                .ok_or_else(|| lacks("dimension name"))?;
            let value = member.text();
            let added = scope.len();
            scope.extend(container.namespaces.clone());
            scope.extend(member.namespaces.clone());
            for qualified in [dimension, value.as_str()] {
                let (prefix, _) = split(qualified);
                let uri = resolve(scope, prefix).ok_or_else(|| {
                    invalid(format!("the prefix of '{qualified}' is not declared"))
                })?;
                namespaces.insert(prefix.to_string(), uri.to_string());
            }
            scope.truncate(added);
            if is_scenario {
                scenario.insert(dimension.to_string());
            }
            if dimensions.insert(dimension.to_string(), value).is_some() {
                return Err(invalid(format!(
                    "the context '{id}' has the dimension '{dimension}' twice"
                )));
            }
        }
    }
    Ok(Context {
        context: XbrlContext {
            id,
            entity: name,
            period,
            dimensions,
        },
        scheme: scheme.to_string(),
        scenario,
        namespaces,
    })
}

fn unit(element: &Element, scope: &mut Scope) -> InteropResult<Unit> {
    let mut namespaces = BTreeMap::new();
    let mut currency = None;
    let measures = |parent: &Element,
                    scope: &mut Scope,
                    namespaces: &mut BTreeMap<String, String>,
                    currency: &mut Option<String>|
     -> InteropResult<String> {
        let mut found = Vec::new();
        for measure in parent.elements().filter(|e| e.name == "measure") {
            let text = measure.text();
            let added = scope.len();
            scope.extend(parent.namespaces.clone());
            scope.extend(measure.namespaces.clone());
            let (prefix, local) = split(&text);
            let uri = resolve(scope, prefix)
                .ok_or_else(|| invalid(format!("the prefix of '{text}' is not declared")))?
                .to_string();
            scope.truncate(added);
            found.push(match uri.as_str() {
                ISO4217 => {
                    *currency = Some(local.to_string());
                    local.to_string()
                }
                INSTANCE => local.to_string(),
                _ => {
                    namespaces.insert(prefix.to_string(), uri);
                    text
                }
            });
        }
        if found.is_empty() {
            return Err(invalid("a unit has no measure"));
        }
        Ok(found.join("*"))
    };
    let text = match element.child("divide") {
        Some(divide) => {
            let part = |name: &str| {
                divide
                    .child(name)
                    .ok_or_else(|| invalid(format!("a ratio has no <{name}>")))
            };
            let above = measures(
                part("unitNumerator")?,
                scope,
                &mut namespaces,
                &mut currency,
            )?;
            let below = measures(
                part("unitDenominator")?,
                scope,
                &mut namespaces,
                &mut currency,
            )?;
            // A price per share is no amount of money.
            currency = None;
            format!("{above}/{below}")
        }
        None => measures(element, scope, &mut namespaces, &mut currency)?,
    };
    Ok(Unit {
        text,
        currency,
        namespaces,
    })
}

/// One statute for each fact.
pub(super) fn statutes(parsed: Parsed) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let Parsed {
        instance,
        schemes,
        scenarios,
        extra,
        dropped,
    } = parsed;
    let mut report = ConversionReport::new(LegalFormat::Xbrl, LegalFormat::Legalis);
    for name in dropped {
        report.add_unsupported(format!("XBRL content that is not read: {name}"));
    }
    let contexts: HashMap<&str, &XbrlContext> = instance
        .contexts
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    for context in &instance.contexts {
        checked_period(&context.period)?;
    }
    let mut ids = HashSet::new();
    let mut statutes = Vec::new();
    for (n, fact) in instance.facts.iter().enumerate() {
        let context = contexts
            .get(fact.context_ref.as_str())
            .ok_or_else(|| invalid(format!("no context has the id '{}'", fact.context_ref)))?;
        let mut effect = Effect::new(EffectType::Obligation, format!("Report {}", fact.concept));
        let mut set = |name: &str, value: &str| {
            effect
                .parameters
                .insert(name.to_string(), value.to_string());
        };
        set("concept", &fact.concept);
        set("value", &fact.value);
        if let Some(unit) = &fact.unit {
            set("unit", unit);
        }
        if let Some(decimals) = fact.decimals {
            set("decimals", &decimals.to_string());
        }
        set("context_id", &context.id);
        set("entity", &context.entity);
        if let Some(scheme) = schemes.get(&context.id) {
            set("entity_scheme", scheme);
        }
        if !instance.metadata.schema_ref.is_empty() {
            set("schema", &instance.metadata.schema_ref);
        }
        match &context.period {
            XbrlPeriod::Instant { date } => set("instant_date", date),
            XbrlPeriod::Duration { start, end } => {
                set("start_date", start);
                set("end_date", end);
            }
        }
        let in_scenario = |name: &String| {
            let names = scenarios.get(&context.id);
            names.is_some_and(|names| names.contains(name))
        };
        for (parameter, scenario) in [("dimensions", false), ("scenario_dimensions", true)] {
            let dimensions: BTreeMap<_, _> = context
                .dimensions
                .iter()
                .filter(|(name, _)| in_scenario(name) == scenario)
                .collect();
            if !dimensions.is_empty() {
                set(
                    parameter,
                    &serde_json::to_string(&dimensions).map_err(|e| invalid(e.to_string()))?,
                );
            }
        }
        match extra.get(n) {
            Some(extra) => {
                for (name, value) in extra {
                    set(name, value);
                }
            }
            // The JSON form names the period and the currency of the report.
            None => {
                if !instance.metadata.period.is_empty() {
                    set("period", &instance.metadata.period);
                }
                if let Some(currency) = &instance.metadata.currency {
                    set("currency", currency);
                }
            }
        }
        // From the concept and the context alone, so that a document that is
        // read in parts gives the same ids. Only a repeated fact needs a number.
        let base = format!("{}_{}", fact.concept.replace(':', "_"), context.id);
        let mut id = base.clone();
        let mut again = 1;
        while !ids.insert(id.clone()) {
            again += 1;
            id = format!("{base}_{again}");
        }
        statutes.push(Statute::new(
            id,
            format!("{} Reporting", fact.concept),
            effect,
        ));
    }
    report.statutes_converted = statutes.len();
    if instance.facts.is_empty() {
        report.add_warning("No XBRL facts found in document");
    }
    Ok((statutes, report))
}
