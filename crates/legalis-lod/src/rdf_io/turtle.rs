//! Turtle text, used for TriG blocks too.

use super::{PrefixMap, SubjectGroup};
use oxixml_model::{NamedNode, NamedOrBlankNode, Term, vocab::xsd};

pub(crate) fn header(prefixes: &PrefixMap) -> String {
    let mut out = String::new();
    for (prefix, iri) in prefixes.iter() {
        out.push_str(&format!("@prefix {prefix}: <{iri}> .\n"));
    }
    out.push_str(&format!("@base <{}> .\n\n", prefixes.base()));
    out
}

fn node(node: &NamedNode, prefixes: &PrefixMap) -> String {
    prefixes
        .compact(node.as_str())
        .unwrap_or_else(|| node.to_string())
}

fn term(value: &Term, prefixes: &PrefixMap) -> String {
    match value {
        Term::NamedNode(iri) => node(iri, prefixes),
        Term::Literal(literal) => {
            let text = literal.value();
            let datatype = literal.datatype();
            let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
            let bare = (datatype == xsd::INTEGER
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit()))
                || (datatype == xsd::BOOLEAN && matches!(text, "true" | "false"));
            if bare {
                return text.to_string();
            }
            match prefixes.compact(datatype.as_str()) {
                Some(name) if literal.language().is_none() && datatype != xsd::STRING => {
                    format!("{}^^{name}", crate::iri::string_literal(text))
                }
                _ => literal.to_string(),
            }
        }
        other => other.to_string(),
    }
}

/// The statements of each subject, every line indented by `indent`.
pub(crate) fn subjects(groups: &[SubjectGroup], prefixes: &PrefixMap, indent: &str) -> String {
    let mut out = String::new();
    for group in groups {
        out.push_str(indent);
        match &group.subject {
            NamedOrBlankNode::NamedNode(iri) => out.push_str(&node(iri, prefixes)),
            NamedOrBlankNode::BlankNode(blank) => out.push_str(&blank.to_string()),
        }
        for (i, (predicate, object)) in group.statements.iter().enumerate() {
            out.push_str(if i == 0 { "\n    " } else { " ;\n    " });
            out.push_str(indent);
            out.push_str(&node(predicate, prefixes));
            out.push(' ');
            out.push_str(&term(object, prefixes));
        }
        out.push_str(" .\n\n");
    }
    out
}
