//! Writes XBRL 2.1 instance documents.

use super::{XbrlPeriod, date};
use crate::xml_write::{self, escape};
use crate::{InteropError, InteropResult};
use legalis_core::Statute;
use std::collections::{BTreeMap, HashMap, HashSet};

const INSTANCE: &str = "http://www.xbrl.org/2003/instance";
const ISO4217: &str = "http://www.xbrl.org/2003/iso4217";

/// The prefixes that the writer declares for itself.
const OWN: [(&str, &str); 5] = [
    ("xbrli", INSTANCE),
    ("link", "http://www.xbrl.org/2003/linkbase"),
    ("xlink", "http://www.w3.org/1999/xlink"),
    ("iso4217", ISO4217),
    ("xbrldi", "http://xbrl.org/2006/xbrldi"),
];

fn invalid(statute: &Statute, message: impl std::fmt::Display) -> InteropError {
    InteropError::ValidationError(format!("statute '{}': {message}", statute.id))
}

fn need<'s>(statute: &'s Statute, name: &str) -> InteropResult<&'s str> {
    statute
        .effect
        .parameters
        .get(name)
        .map(String::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            InteropError::missing_field(format!(
                "effect parameter '{name}' of statute '{}'",
                statute.id
            ))
        })
}

fn optional<'s>(statute: &'s Statute, name: &str) -> Option<&'s str> {
    statute.effect.parameters.get(name).map(String::as_str)
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Namespace declarations of the document.
#[derive(Default)]
struct Namespaces(BTreeMap<String, String>);

impl Namespaces {
    fn declare(&mut self, statute: &Statute, prefix: &str, uri: &str) -> InteropResult<()> {
        if let Some((_, own)) = OWN.iter().find(|(p, _)| *p == prefix) {
            return if *own == uri {
                Ok(())
            } else {
                Err(invalid(
                    statute,
                    format!("the prefix '{prefix}' is reserved"),
                ))
            };
        }
        match self.0.insert(prefix.to_string(), uri.to_string()) {
            Some(before) if before != uri => Err(invalid(
                statute,
                format!("the prefix '{prefix}' stands for two namespaces"),
            )),
            _ => Ok(()),
        }
    }
}

/// Checks `prefix:name` and returns the prefix.
fn qualified<'t>(statute: &Statute, text: &'t str) -> InteropResult<&'t str> {
    match text.split_once(':') {
        Some((prefix, name)) if is_name(prefix) && is_name(name) => Ok(prefix),
        _ => Err(invalid(
            statute,
            format!("'{text}' is not a name of the form prefix:name"),
        )),
    }
}

fn period(statute: &Statute) -> InteropResult<XbrlPeriod> {
    let day = |name: &str| -> InteropResult<Option<(String, date::Moment)>> {
        let Some(text) = optional(statute, name) else {
            return Ok(None);
        };
        let moment = date::parse(text)
            .ok_or_else(|| invalid(statute, format!("{name} '{text}' is not a date")))?;
        Ok(Some((text.to_string(), moment)))
    };
    match (day("instant_date")?, day("start_date")?, day("end_date")?) {
        (Some((date, _)), None, None) => Ok(XbrlPeriod::Instant { date }),
        (None, Some((start, from)), Some((end, to))) => {
            if !date::in_order(from, to) {
                return Err(invalid(
                    statute,
                    format!("the period ends ({end}) before it starts ({start})"),
                ));
            }
            Ok(XbrlPeriod::Duration { start, end })
        }
        (None, None, None) => Err(InteropError::missing_field(format!(
            "effect parameter 'instant_date' (or 'start_date' and 'end_date') of statute '{}'",
            statute.id
        ))),
        _ => Err(invalid(
            statute,
            "the period is an instant or a start and an end",
        )),
    }
}

/// The measures of one side of a unit.
fn measures(
    statute: &Statute,
    text: &str,
    given: &BTreeMap<String, String>,
    namespaces: &mut Namespaces,
) -> InteropResult<String> {
    let mut out = String::new();
    for measure in text.split('*') {
        let measure = match measure {
            "pure" | "shares" => format!("xbrli:{measure}"),
            code if code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()) => {
                format!("iso4217:{code}")
            }
            other => {
                let prefix = qualified(statute, other)?;
                let uri = given.get(prefix).ok_or_else(|| {
                    InteropError::missing_field(format!(
                        "namespace of the unit '{other}' of statute '{}'",
                        statute.id
                    ))
                })?;
                namespaces.declare(statute, prefix, uri)?;
                other.to_string()
            }
        };
        out.push_str(&format!("<xbrli:measure>{measure}</xbrli:measure>"));
    }
    Ok(out)
}

pub(super) fn instance(statutes: &[Statute]) -> InteropResult<String> {
    let mut namespaces = Namespaces::default();
    let mut ids = xml_write::Ids::default();
    let mut contexts: HashMap<String, String> = HashMap::new();
    let mut units: HashMap<String, String> = HashMap::new();
    let mut definitions = String::new();
    let mut facts = String::new();
    let mut schema: Option<&str> = None;

    for statute in statutes {
        let this_schema = need(statute, "schema")?;
        if schema
            .replace(this_schema)
            .is_some_and(|s| s != this_schema)
        {
            return Err(invalid(statute, "one instance has one schema reference"));
        }
        let given: BTreeMap<String, String> = match optional(statute, "namespaces") {
            Some(text) => serde_json::from_str(text)
                .map_err(|e| invalid(statute, format!("namespaces: {e}")))?,
            None => BTreeMap::new(),
        };
        let concept = need(statute, "concept")?;
        let prefix = qualified(statute, concept)?;
        namespaces.declare(statute, prefix, need(statute, "concept_namespace")?)?;

        let entity = escape(need(statute, "entity")?)?;
        let scheme = escape(need(statute, "entity_scheme")?)?;
        let period = match period(statute)? {
            XbrlPeriod::Instant { date } => {
                format!("<xbrli:instant>{}</xbrli:instant>", escape(&date)?)
            }
            XbrlPeriod::Duration { start, end } => format!(
                "<xbrli:startDate>{}</xbrli:startDate><xbrli:endDate>{}</xbrli:endDate>",
                escape(&start)?,
                escape(&end)?
            ),
        };
        let mut used = HashSet::new();
        let mut members = |parameter: &str| -> InteropResult<String> {
            let mut written = String::new();
            let Some(text) = optional(statute, parameter) else {
                return Ok(written);
            };
            let dimensions: BTreeMap<String, String> = serde_json::from_str(text)
                .map_err(|e| invalid(statute, format!("{parameter}: {e}")))?;
            for (dimension, member) in &dimensions {
                if !used.insert(dimension.clone()) {
                    return Err(invalid(
                        statute,
                        format!(
                            "the dimension '{dimension}' is in the segment and in the scenario"
                        ),
                    ));
                }
                for name in [dimension, member] {
                    let prefix = qualified(statute, name)?;
                    let uri = given.get(prefix).ok_or_else(|| {
                        InteropError::missing_field(format!(
                            "namespace of '{name}' of statute '{}'",
                            statute.id
                        ))
                    })?;
                    namespaces.declare(statute, prefix, uri)?;
                }
                written.push_str(&format!(
                    "<xbrldi:explicitMember dimension=\"{dimension}\">{member}</xbrldi:explicitMember>"
                ));
            }
            Ok(written)
        };
        let within = |container: &str, members: String| {
            if members.is_empty() {
                members
            } else {
                format!("<xbrli:{container}>{members}</xbrli:{container}>")
            }
        };
        let segment = within("segment", members("dimensions")?);
        let scenario = within("scenario", members("scenario_dimensions")?);
        let body = format!(
            "<xbrli:entity><xbrli:identifier scheme=\"{scheme}\">{entity}</xbrli:identifier>{segment}</xbrli:entity><xbrli:period>{period}</xbrli:period>{scenario}"
        );
        let context = match contexts.get(&body) {
            Some(id) => id.clone(),
            None => {
                let id = ids.id(optional(statute, "context_id").unwrap_or("c"));
                definitions.push_str(&format!(
                    "  <xbrli:context id=\"{id}\">{body}</xbrli:context>\n"
                ));
                contexts.insert(body, id.clone());
                id
            }
        };

        let nil = optional(statute, "nil") == Some("true");
        let value = if nil { "" } else { need(statute, "value")? };
        let numeric =
            value.trim().parse::<f64>().is_ok() && optional(statute, "numeric") != Some("false");
        let unit = match optional(statute, "unit") {
            Some(unit) => Some(unit),
            None if numeric => Some(need(statute, "unit")?),
            None => None,
        };
        let mut attributes = format!(" contextRef=\"{context}\"");
        if let Some(unit) = unit {
            let id = match units.get(unit) {
                Some(id) => id.clone(),
                None => {
                    let content = match unit.split_once('/') {
                        Some((above, below)) => format!(
                            "<xbrli:divide><xbrli:unitNumerator>{}</xbrli:unitNumerator><xbrli:unitDenominator>{}</xbrli:unitDenominator></xbrli:divide>",
                            measures(statute, above, &given, &mut namespaces)?,
                            measures(statute, below, &given, &mut namespaces)?
                        ),
                        None => measures(statute, unit, &given, &mut namespaces)?,
                    };
                    let id = ids.id(&format!("u_{unit}"));
                    definitions.push_str(&format!(
                        "  <xbrli:unit id=\"{id}\">{content}</xbrli:unit>\n"
                    ));
                    units.insert(unit.to_string(), id.clone());
                    id
                }
            };
            attributes.push_str(&format!(" unitRef=\"{id}\""));
            if !nil {
                if let Some(precision) = optional(statute, "precision") {
                    if precision != "INF" && precision.parse::<u32>().is_err() {
                        return Err(invalid(statute, "precision is not a number"));
                    }
                    attributes.push_str(&format!(" precision=\"{precision}\""));
                } else {
                    let decimals = need(statute, "decimals")?;
                    if decimals != "INF" && decimals.parse::<i32>().is_err() {
                        return Err(invalid(statute, "decimals is not an integer"));
                    }
                    attributes.push_str(&format!(" decimals=\"{decimals}\""));
                }
            }
        }
        if nil {
            namespaces.declare(statute, "xsi", "http://www.w3.org/2001/XMLSchema-instance")?;
            attributes.push_str(" xsi:nil=\"true\"");
        }
        facts.push_str(&format!(
            "  <{concept}{attributes}>{}</{concept}>\n",
            escape(value)?
        ));
    }
    let schema =
        schema.ok_or_else(|| InteropError::missing_field("statutes to report as facts"))?;

    let mut output = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbrli:xbrl");
    for (prefix, uri) in OWN {
        output.push_str(&format!(" xmlns:{prefix}=\"{uri}\""));
    }
    for (prefix, uri) in &namespaces.0 {
        output.push_str(&format!(" xmlns:{prefix}=\"{}\"", escape(uri)?));
    }
    output.push_str(&format!(
        ">\n  <link:schemaRef xlink:type=\"simple\" xlink:href=\"{}\"/>\n",
        escape(schema)?
    ));
    output.push_str(&definitions);
    output.push_str(&facts);
    output.push_str("</xbrli:xbrl>\n");
    Ok(output)
}
