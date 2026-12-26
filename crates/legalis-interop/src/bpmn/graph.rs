//! Reads processes as graphs and finds the condition on the way to every
//! activity.

use crate::xml_tree::{self, Element};
use crate::xml_write;
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use legalis_core::{Condition, Effect, EffectType, Statute};
use std::collections::HashMap;

/// Most leaves of the condition of one activity. Alternatives that rejoin
/// repeat their conditions, which can grow exponentially with the gateways.
const MAX_LEAVES: usize = 1_000;

const ACTIVITIES: [&str; 11] = [
    "task",
    "userTask",
    "serviceTask",
    "manualTask",
    "businessRuleTask",
    "scriptTask",
    "sendTask",
    "receiveTask",
    "callActivity",
    "subProcess",
    "transaction",
];

/// A condition and the number of its leaves; `None` holds always.
type Path = Option<(Condition, usize)>;

fn join(a: Path, b: Path, or: bool, unclear: &mut bool) -> Path {
    match (a, b) {
        (Some((a, m)), Some((b, n))) => {
            if a == b {
                return Some((a, m));
            }
            let leaves = m.saturating_add(n);
            let deep = a.check_nesting().is_err() || b.check_nesting().is_err();
            if leaves > MAX_LEAVES || deep {
                return Some(too_complex(unclear));
            }
            let condition = if or {
                Condition::Or(Box::new(a), Box::new(b))
            } else {
                Condition::And(Box::new(a), Box::new(b))
            };
            if condition.check_nesting().is_err() {
                return Some(too_complex(unclear));
            }
            Some((condition, leaves))
        }
        // One way without a condition is enough; both have to hold otherwise.
        (a, b) if !or => a.or(b),
        _ => None,
    }
}

fn too_complex(unclear: &mut bool) -> (Condition, usize) {
    *unclear = true;
    (
        Condition::custom("the conditions on the way to this activity are too complex to combine"),
        1,
    )
}

struct Flow {
    source: usize,
    target: usize,
    condition: Path,
    /// A flow that closes a loop, which says nothing about the first arrival.
    back: bool,
}

/// Reads all processes of a document.
pub(super) fn read(source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let root = xml_tree::read(source)?;
    let processes = root.find_all(&["process"]);
    if processes.is_empty() {
        return Err(InteropError::ParseError(
            "the document has no BPMN process".to_string(),
        ));
    }
    let mut report = ConversionReport::new(LegalFormat::Bpmn, LegalFormat::Legalis);
    let mut statutes = Vec::new();
    let mut assumed = false;
    for (n, process) in processes.iter().enumerate() {
        let id = process
            .attribute("legalisId")
            .or_else(|| process.attribute("id"))
            .map_or_else(|| format!("process_{}", n + 1), str::to_string);
        let title = process.attribute("name").unwrap_or(&id).to_string();
        let mut activities = Vec::new();
        walk(process, None, &mut activities, &mut report)?;
        // A process with one activity is that activity.
        let single = activities.len() == 1;
        for (element, path) in activities {
            let own = element.attribute("id").unwrap_or("activity");
            let name = element.attribute("name").unwrap_or(own);
            let (statute_id, statute_title) = if single {
                (id.clone(), title.clone())
            } else {
                (format!("{id}.{own}"), name.to_string())
            };
            let effect_type = xml_write::effect_of(element.attribute("legalisEffect"))
                .unwrap_or_else(|| {
                    assumed = true;
                    EffectType::Obligation
                });
            let mut statute =
                Statute::new(statute_id, statute_title, Effect::new(effect_type, name));
            statute.preconditions = xml_write::preconditions(path.map(|(c, _)| c));
            statutes.push(statute);
        }
    }
    if statutes.is_empty() {
        return Err(InteropError::ParseError(
            "no BPMN process has an activity".to_string(),
        ));
    }
    if assumed {
        report.add_warning(
            "BPMN states no deontic modality; activities without legalisEffect are obligations",
        );
    }
    report.statutes_converted = statutes.len();
    Ok((statutes, report))
}

/// Finds the activities of a process or sub-process, in document order, with
/// the condition of each. `entry` is the condition of the sub-process.
fn walk<'e>(
    process: &'e Element,
    entry: Path,
    activities: &mut Vec<(&'e Element, Path)>,
    report: &mut ConversionReport,
) -> InteropResult<()> {
    let mut nodes: Vec<&Element> = Vec::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for element in process.elements() {
        let is_node = element.is(&ACTIVITIES)
            || element.name.ends_with("Event")
            || element.name.ends_with("Gateway");
        if let (true, Some(id)) = (is_node, element.attribute("id")) {
            if at.insert(id, nodes.len()).is_some() {
                return Err(InteropError::ParseError(format!(
                    "two elements have the id '{id}'"
                )));
            }
            nodes.push(element);
        }
    }
    let mut unclear = false;
    let mut flows: Vec<Flow> = Vec::new();
    let mut ids: Vec<Option<&str>> = Vec::new();
    let mut names: Vec<Option<&str>> = Vec::new();
    for element in process.elements().filter(|e| e.name == "sequenceFlow") {
        let end = |name: &str| {
            element
                .attribute(name)
                .and_then(|id| at.get(id).copied())
                .ok_or_else(|| {
                    InteropError::ParseError(format!(
                        "a sequence flow has no element as its {name}"
                    ))
                })
        };
        let (source, target) = (end("sourceRef")?, end("targetRef")?);
        // A parallel gateway ignores conditions on its outgoing flows.
        let condition = element
            .child("conditionExpression")
            .filter(|_| {
                nodes
                    .get(source)
                    .is_none_or(|n| n.name != "parallelGateway")
            })
            .and_then(|c| xml_write::read_expression(&c.text(), report))
            .map(|c| {
                let leaves = crate::loss::leaves(&c).len();
                (c, leaves)
            });
        ids.push(element.attribute("id"));
        names.push(element.attribute("name"));
        flows.push(Flow {
            source,
            target,
            condition,
            back: false,
        });
    }
    unstated_choices(&nodes, &mut flows, &ids, &names, report);
    default_flows(&nodes, &mut flows, &ids, &mut unclear);

    let mut incoming: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (n, flow) in flows.iter().enumerate() {
        if let Some(list) = incoming.get_mut(flow.target) {
            list.push(n);
        }
        if let Some(list) = outgoing.get_mut(flow.source) {
            list.push(n);
        }
    }
    // A boundary event follows the activity that it is attached to.
    let attached: Vec<Option<usize>> = nodes
        .iter()
        .map(|n| {
            n.attribute("attachedToRef")
                .and_then(|id| at.get(id).copied())
        })
        .collect();

    // Depth first from the places where the process begins, without
    // recursion: the order of the nodes and the flows that close loops.
    let starts = (0..nodes.len()).filter(|&n| {
        incoming.get(n).is_some_and(Vec::is_empty) && attached.get(n).is_some_and(Option::is_none)
    });
    let starts: Vec<usize> = starts.collect();
    let mut after: Vec<Vec<(Option<usize>, usize)>> = vec![Vec::new(); nodes.len()];
    for (n, flow) in flows.iter().enumerate() {
        if let Some(list) = after.get_mut(flow.source) {
            list.push((Some(n), flow.target));
        }
    }
    for (n, host) in attached.iter().enumerate() {
        if let Some(list) = host.and_then(|host| after.get_mut(host)) {
            list.push((None, n));
        }
    }
    let mut state = vec![0u8; nodes.len()];
    let mut finished = Vec::new();
    for &start in &starts {
        let mut stack = vec![(start, 0usize)];
        while let Some((node, next)) = stack.pop() {
            if let Some(mark) = state.get_mut(node) {
                *mark = 1;
            }
            let Some(&(flow, target)) = after.get(node).and_then(|list| list.get(next)) else {
                if let Some(mark) = state.get_mut(node) {
                    *mark = 2;
                }
                finished.push(node);
                continue;
            };
            stack.push((node, next + 1));
            match state.get(target) {
                Some(0) if !stack.iter().any(|&(n, _)| n == target) => stack.push((target, 0)),
                Some(1) => {
                    if let Some(flow) = flow.and_then(|f| flows.get_mut(f)) {
                        flow.back = true;
                        report.add_warning("A loop in the process is read once");
                    }
                }
                _ => {}
            }
        }
    }

    let mut paths: Vec<Option<Path>> = vec![None; nodes.len()];
    for &node in finished.iter().rev() {
        let Some(&element) = nodes.get(node) else {
            continue;
        };
        let mut arrivals = Vec::new();
        for &n in incoming.get(node).into_iter().flatten() {
            let Some(flow) = flows.get(n).filter(|f| !f.back) else {
                continue;
            };
            if let Some(Some(before)) = paths.get(flow.source) {
                arrivals.push(join(
                    before.clone(),
                    flow.condition.clone(),
                    false,
                    &mut unclear,
                ));
            }
        }
        let all = element.name == "parallelGateway";
        let mut arrivals = arrivals.into_iter();
        let mut path = match arrivals.next() {
            Some(first) => arrivals.fold(first, |a, b| join(a, b, !all, &mut unclear)),
            None => match attached.get(node).copied().flatten() {
                Some(host) => paths.get(host).cloned().flatten().unwrap_or(None),
                None => entry.clone(),
            },
        };
        let waits = matches!(
            element.name.as_str(),
            "intermediateCatchEvent" | "boundaryEvent"
        );
        if waits {
            let name = element
                .attribute("name")
                .or_else(|| element.attribute("id"))
                .unwrap_or("event");
            let condition = Condition::custom(format!("the event '{name}' has occurred"));
            path = join(path, Some((condition, 1)), false, &mut unclear);
        }
        if let Some(slot) = paths.get_mut(node) {
            *slot = Some(path);
        }
    }

    for (node, &element) in nodes.iter().enumerate() {
        if !element.is(&ACTIVITIES) {
            continue;
        }
        let path = match paths.get(node).cloned().flatten() {
            Some(path) => path,
            None => {
                report.add_unsupported(format!(
                    "no start event leads to the activity '{}'",
                    element.attribute("id").unwrap_or_default()
                ));
                Some((Condition::custom("no start event leads here"), 1))
            }
        };
        let path = if element.attribute("triggeredByEvent") == Some("true") {
            let name = element
                .attribute("name")
                .or_else(|| element.attribute("id"))
                .unwrap_or("sub-process");
            let condition =
                Condition::custom(format!("the event sub-process '{name}' is triggered"));
            report.add_unsupported(format!("the trigger of the event sub-process '{name}'"));
            join(path, Some((condition, 1)), false, &mut unclear)
        } else {
            path
        };
        if element.is(&["subProcess", "transaction"])
            && element.elements().any(|e| e.is(&ACTIVITIES))
        {
            walk(element, path, activities, report)?;
        } else {
            activities.push((element, path));
        }
    }
    if unclear {
        report.add_unsupported("conditions of the process that are too complex to combine");
    }
    Ok(())
}

/// A gateway that chooses between flows of which some state no condition:
/// that the flow is chosen is its condition.
fn unstated_choices(
    nodes: &[&Element],
    flows: &mut [Flow],
    ids: &[Option<&str>],
    names: &[Option<&str>],
    report: &mut ConversionReport,
) {
    for (node, element) in nodes.iter().enumerate() {
        let chooses = ["exclusiveGateway", "inclusiveGateway", "complexGateway"]
            .contains(&element.name.as_str());
        if !chooses || flows.iter().filter(|f| f.source == node).count() < 2 {
            continue;
        }
        let default = element.attribute("default");
        let gateway = element
            .attribute("name")
            .or_else(|| element.attribute("id"))
            .unwrap_or("gateway");
        for (n, flow) in flows.iter_mut().enumerate() {
            let id = ids.get(n).copied().flatten();
            if flow.source != node
                || flow.condition.is_some()
                || (default.is_some() && id == default)
            {
                continue;
            }
            let choice = names.get(n).copied().flatten().or(id).unwrap_or("unnamed");
            let text = format!("the choice '{choice}' is taken at the gateway '{gateway}'");
            report.add_unsupported(format!("flow without a condition: {text}"));
            flow.condition = Some((Condition::custom(text), 1));
        }
    }
}

/// The default flow of a gateway is taken when no other one is.
fn default_flows(nodes: &[&Element], flows: &mut [Flow], ids: &[Option<&str>], unclear: &mut bool) {
    for (node, element) in nodes.iter().enumerate() {
        let Some(default) = element.attribute("default") else {
            continue;
        };
        let Some(chosen) = ids.iter().position(|id| *id == Some(default)) else {
            continue;
        };
        let others: Vec<Path> = flows
            .iter()
            .enumerate()
            .filter(|(n, flow)| *n != chosen && flow.source == node && flow.condition.is_some())
            .map(|(_, flow)| flow.condition.clone())
            .collect();
        let mut others = others.into_iter();
        let Some(first) = others.next() else {
            continue;
        };
        let any = others.fold(first, |a, b| join(a, b, true, unclear));
        if let Some(flow) = flows.get_mut(chosen) {
            flow.condition = any.map(|(c, n)| (Condition::Not(Box::new(c)), n));
        }
    }
}
