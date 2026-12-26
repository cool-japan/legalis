//! The `Implies` rules of a RuleML document.

use crate::condition_expr::{self, excerpt};
use crate::xml_tree::{self, Element};
use crate::xml_write;
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

/// The relation of an atom that holds an expression of this library.
const EXPRESSION: &str = "expression";

const COMPARISONS: [(&str, ComparisonOp); 6] = [
    ("eq", ComparisonOp::Equal),
    ("neq", ComparisonOp::NotEqual),
    ("gt", ComparisonOp::GreaterThan),
    ("geq", ComparisonOp::GreaterOrEqual),
    ("lt", ComparisonOp::LessThan),
    ("leq", ComparisonOp::LessOrEqual),
];

/// The elements that are formulas.
const FORMULAS: [&str; 5] = ["Atom", "And", "Or", "Neg", "Naf"];

fn invalid(message: impl Into<String>) -> InteropError {
    InteropError::ParseError(message.into())
}

pub(super) fn read(source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
    let root = xml_tree::read(source)?;
    if !root.elements().any(|e| e.name == "RuleML") {
        return Err(invalid("not a RuleML document"));
    }
    let rules = root.find_all(&["Implies"]);
    if rules.is_empty() {
        return Err(invalid("the document has no Implies rule"));
    }
    let mut report = ConversionReport::new(LegalFormat::RuleML, LegalFormat::Legalis);
    let mut statutes = Vec::new();
    for (n, rule) in rules.iter().enumerate() {
        statutes.push(statute(rule, n + 1, &mut report)?);
    }
    report.statutes_converted = statutes.len();
    Ok((statutes, report))
}

/// The child that holds the formula with the role `names`.
fn role<'e>(rule: &'e Element, names: &[&str]) -> Option<&'e Element> {
    rule.elements()
        .find(|e| e.is(names))
        .and_then(|e| e.elements().find(|f| f.is(&FORMULAS)))
}

fn statute(rule: &Element, n: usize, report: &mut ConversionReport) -> InteropResult<Statute> {
    let mut body = role(rule, &["if", "body"]);
    let mut head = role(rule, &["then", "head"]);
    if body.is_none() && head.is_none() {
        // Without role tags the premise stands first.
        let mut formulas = rule.elements().filter(|e| e.is(&FORMULAS));
        let first = formulas.next();
        head = formulas.next();
        body = first;
        if head.is_none() {
            (head, body) = (body, None);
        }
    }
    let head = head.ok_or_else(|| invalid(format!("rule {n} has no conclusion")))?;
    let id = rule
        .attribute("legalisId")
        .or_else(|| rule.attribute("key"))
        .map(str::to_string)
        .or_else(|| rule.child("oid").map(Element::text))
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("rule_{n}"));
    let conclusion = match head.name.as_str() {
        "Atom" => {
            let (relation, arguments) = parts(head)?;
            if arguments.is_empty() {
                relation
            } else {
                let arguments: Vec<&str> = arguments.iter().map(|(_, t)| t.as_str()).collect();
                format!("{relation}({})", arguments.join(", "))
            }
        }
        _ => {
            return Err(invalid(format!(
                "the conclusion of rule {n} is not one atom"
            )));
        }
    };
    let written = rule.attribute("legalisEffect");
    let effect_type = xml_write::effect_of(written).unwrap_or_else(|| {
        report.add_warning("RuleML does not say what kind of effect a conclusion is");
        EffectType::Custom
    });
    let description = match written {
        Some(_) => parts(head)?.0,
        None => conclusion,
    };
    let title = rule.attribute("legalisTitle").unwrap_or(&id).to_string();
    let mut statute = Statute::new(id, title, Effect::new(effect_type, description));
    if let Some(body) = body {
        let condition = formula(body, report)?;
        condition
            .check_nesting()
            .map_err(|e| invalid(format!("rule {n} is nested too deeply: {e}")))?;
        statute.preconditions = xml_write::preconditions(Some(condition));
    }
    Ok(statute)
}

/// The relation and the arguments (element name and text) of an atom.
fn parts(atom: &Element) -> InteropResult<(String, Vec<(&str, String)>)> {
    let relation = atom
        .elements()
        .find(|e| e.is(&["Rel", "op"]))
        .map(Element::text)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| invalid("an atom has no relation"))?;
    let arguments = atom
        .elements()
        .filter(|e| !e.is(&["Rel", "op", "oid", "degree"]))
        .map(|e| (e.name.as_str(), e.text()))
        .collect();
    Ok((relation, arguments))
}

fn atom(atom: &Element, report: &mut ConversionReport) -> InteropResult<Condition> {
    let (relation, arguments) = parts(atom)?;
    let constant = |kind: &str| matches!(kind, "Ind" | "Data");
    Ok(match arguments.as_slice() {
        [] => Condition::has_attribute(relation),
        [("Data", text)] if relation == EXPRESSION => {
            crate::prose::expression(text, report).unwrap_or_else(|| Condition::custom(text))
        }
        [(kind, _)] if !constant(kind) => Condition::has_attribute(relation),
        [(left, field), (right, value)] if !constant(left) && constant(right) => {
            match COMPARISONS.iter().find(|(name, _)| *name == relation) {
                Some((_, operator)) => condition_expr::numeric(field, *operator, value)
                    .or_else(|| match operator {
                        ComparisonOp::Equal => {
                            Some(Condition::attribute_equals(field.as_str(), value.as_str()))
                        }
                        ComparisonOp::NotEqual => Some(Condition::Not(Box::new(
                            Condition::attribute_equals(field.as_str(), value.as_str()),
                        ))),
                        _ => None,
                    })
                    .map_or_else(|| kept(&relation, &arguments, report), Ok)?,
                None => Condition::attribute_equals(relation, value.as_str()),
            }
        }
        _ => kept(&relation, &arguments, report)?,
    })
}

fn kept(
    relation: &str,
    arguments: &[(&str, String)],
    report: &mut ConversionReport,
) -> InteropResult<Condition> {
    let arguments: Vec<&str> = arguments.iter().map(|(_, t)| t.as_str()).collect();
    let text = format!("{relation}({})", arguments.join(", "));
    report.add_unsupported(format!("atom kept as text: {}", excerpt(&text)));
    Ok(Condition::custom(text))
}

/// The condition of a formula. The recursion is bounded by the nesting limit
/// of [`xml_tree`].
fn formula(element: &Element, report: &mut ConversionReport) -> InteropResult<Condition> {
    let inner = |report: &mut ConversionReport| -> InteropResult<Vec<Condition>> {
        element
            .elements()
            .flat_map(|e| {
                // `<formula>` wraps the operands of `And` and `Or`.
                if e.name == "formula" {
                    e.elements().collect()
                } else {
                    vec![e]
                }
            })
            .filter(|e| e.is(&FORMULAS))
            .map(|e| formula(e, report))
            .collect()
    };
    match element.name.as_str() {
        "Atom" => atom(element, report),
        "And" | "Or" => {
            let mut operands = inner(report)?.into_iter().rev();
            let last = operands
                .next()
                .ok_or_else(|| invalid(format!("<{}> has no operand", element.name)))?;
            Ok(operands.fold(last, |right, left| {
                let (left, right) = (Box::new(left), Box::new(right));
                if element.name == "And" {
                    Condition::And(left, right)
                } else {
                    Condition::Or(left, right)
                }
            }))
        }
        "Neg" => match <[Condition; 1]>::try_from(inner(report)?) {
            Ok([one]) => Ok(Condition::Not(Box::new(one))),
            Err(_) => Err(invalid("<Neg> takes one operand")),
        },
        _ => {
            let text = format!("not provable: {}", element.text());
            report.add_unsupported(format!(
                "negation as failure kept as text: {}",
                excerpt(&text)
            ));
            Ok(Condition::custom(text))
        }
    }
}

/// The `Implies` element of a statute.
pub(super) fn write(statute: &Statute) -> InteropResult<String> {
    let mut output = format!(
        "    <Implies legalisId=\"{}\" legalisTitle=\"{}\" legalisEffect=\"{}\">\n",
        xml_write::escape(&statute.id)?,
        xml_write::escape(&statute.title)?,
        xml_write::effect_name(&statute.effect.effect_type),
    );
    if !statute.preconditions.is_empty() {
        let mut atoms = Vec::new();
        for condition in &statute.preconditions {
            condition.check_nesting().map_err(|e| {
                InteropError::ConversionError(format!("the condition is nested too deeply: {e}"))
            })?;
            atoms.push(write_formula(condition)?);
        }
        let body = if atoms.len() == 1 {
            atoms.concat()
        } else {
            format!("<And>{}</And>", atoms.concat())
        };
        output.push_str(&format!("      <if>{body}</if>\n"));
    }
    output.push_str(&format!(
        "      <then><Atom><Rel>{}</Rel></Atom></then>\n    </Implies>\n",
        xml_write::escape(&statute.effect.description)?
    ));
    Ok(output)
}

/// Whether `text` survives the joining of white space in element content.
fn is_tidy(text: &str) -> bool {
    text.split_whitespace().collect::<Vec<_>>().join(" ") == text
}

fn write_formula(condition: &Condition) -> InteropResult<String> {
    let compare = |operator: ComparisonOp, field: &str, value: String| -> InteropResult<String> {
        let name = COMPARISONS
            .iter()
            .find(|(_, o)| *o == operator)
            .map_or("eq", |(name, _)| name);
        Ok(format!(
            "<Atom><Rel>{name}</Rel><Var>{}</Var><Data>{}</Data></Atom>",
            xml_write::escape(field)?,
            xml_write::escape(&value)?
        ))
    };
    Ok(match condition {
        Condition::And(a, b) => format!("<And>{}{}</And>", write_formula(a)?, write_formula(b)?),
        Condition::Or(a, b) => format!("<Or>{}{}</Or>", write_formula(a)?, write_formula(b)?),
        Condition::Not(a) => format!("<Neg>{}</Neg>", write_formula(a)?),
        Condition::Age { operator, value } => compare(*operator, "age", value.to_string())?,
        Condition::Income { operator, value } => compare(*operator, "income", value.to_string())?,
        Condition::HasAttribute { key } if key != EXPRESSION && is_tidy(key) => format!(
            "<Atom><Rel>{}</Rel><Var>x</Var></Atom>",
            xml_write::escape(key)?
        ),
        Condition::AttributeEquals { key, value }
            if condition_expr::numeric(key, ComparisonOp::Equal, value).is_none()
                && is_tidy(key)
                && is_tidy(value) =>
        {
            compare(ComparisonOp::Equal, key, value.clone())?
        }
        other => {
            let text = condition_expr::write(other)?.text;
            format!(
                "<Atom><Rel>{EXPRESSION}</Rel><Data>{}</Data></Atom>",
                xml_write::escape(&text)?
            )
        }
    })
}
