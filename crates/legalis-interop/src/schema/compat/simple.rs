//! Whether the values of one simple type are values of another.

use oxixml_schema::components::{Facets, SimpleTypeInfo, TypeId, Variety};
use oxixml_schema::value::{NamespaceContext, Primitive, Value};
use oxixml_schema::{Schema, XSD_NS};
use std::cmp::Ordering;

/// Unions and lists in each other are followed this far.
const MAX_DEPTH: usize = 16;

pub(super) enum Answer {
    /// Every value is a value of the target.
    Included,
    /// This value is not, for the reason given.
    Refused(String, String),
    Undecided,
}

pub(super) fn compare(s: &Schema, ts: TypeId, t: &Schema, tt: TypeId) -> Answer {
    if included(s, ts, t, tt, 0) {
        return Answer::Included;
    }
    let names = NamespaceContext::new();
    let mut candidates = Vec::new();
    samples(s, ts, &mut candidates, 0);
    samples(t, tt, &mut candidates, 0);
    for value in candidates {
        if oxixml_schema::simple::validate(s, ts, &value, &names).is_ok()
            && let Err(why) = oxixml_schema::simple::validate(t, tt, &value, &names)
        {
            return Answer::Refused(value, why.message);
        }
    }
    Answer::Undecided
}

pub(super) fn is_builtin(schema: &Schema, id: TypeId) -> Option<&str> {
    let name = schema.type_definition(id).name.as_ref()?;
    let local = name.local_name();
    let builtin = name.namespace() == Some(XSD_NS) && schema.builtin(local) == Some(id);
    builtin.then_some(local)
}

/// The kinds of values whose validity depends on the rest of the document.
pub(super) fn references(schema: &Schema, id: TypeId, depth: usize) -> Vec<&'static str> {
    let mut found = Vec::new();
    if depth > MAX_DEPTH {
        return vec!["nested too deeply"];
    }
    for kind in ["ID", "IDREF", "ENTITY", "NOTATION"] {
        if schema
            .builtin(kind)
            .is_some_and(|k| schema.is_derived_from(id, k))
        {
            found.push(kind);
        }
    }
    match schema.simple_type(id).map(|info| &info.variety) {
        Some(Variety::List(item)) => found.extend(references(schema, *item, depth + 1)),
        Some(Variety::Union(members)) => {
            for member in members {
                found.extend(references(schema, *member, depth + 1));
            }
        }
        _ => {}
    }
    found.sort_unstable();
    found.dedup();
    found
}

fn included(s: &Schema, ts: TypeId, t: &Schema, tt: TypeId, depth: usize) -> bool {
    if depth > MAX_DEPTH || references(s, ts, 0) != references(t, tt, 0) {
        return false;
    }
    let (Some(one), Some(other)) = (s.simple_type(ts), t.simple_type(tt)) else {
        return false;
    };
    // Restrictions of a built-in type have values of it.
    if let Some(local) = is_builtin(t, tt)
        && s.builtin(local)
            .is_some_and(|b| s.derivation_path(ts, b).is_some())
    {
        return true;
    }
    let (f, g) = (&one.facets, &other.facets);
    if any_text(other) {
        return true;
    }
    if let Variety::Union(members) = &one.variety {
        // Whatever else restricts the union, its values are of its members.
        if members.iter().all(|m| included(s, *m, t, tt, depth + 1)) {
            return true;
        }
    }
    match (&one.variety, &other.variety) {
        (_, Variety::Union(members)) => {
            // The first member that accepts a value wins, so a value may be
            // read as another type; facets of the union would then see that.
            g.is_unconstrained() && members.iter().any(|m| included(s, ts, t, *m, depth + 1))
        }
        (Variety::Atomic(p), Variety::Atomic(q)) => p == q && facets_included(f, g, *p),
        (Variety::List(a), Variety::List(b)) => {
            included(s, *a, t, *b, depth + 1)
                && g.enumeration.is_none()
                && lengths_included(f, g)
                && patterns_included(f, g)
                && assertions_included(f, g)
        }
        _ => false,
    }
}

/// Whether the type accepts every text.
fn any_text(info: &SimpleTypeInfo) -> bool {
    matches!(
        info.variety,
        Variety::Absent | Variety::Atomic(Primitive::String)
    ) && info.facets.is_unconstrained()
}

fn facets_included(f: &Facets, g: &Facets, primitive: Primitive) -> bool {
    // The same text is measured and matched after another normalization.
    if primitive == Primitive::String && f.white_space != g.white_space {
        return false;
    }
    let bounded = |limit: Option<usize>, by: Option<usize>| match limit {
        None => true,
        Some(limit) => by.is_some_and(|by| by <= limit),
    };
    let enumeration = match (&g.enumeration, &f.enumeration) {
        (None, _) => true,
        (Some(allowed), Some(values)) => values.iter().all(|v| allowed.contains(v)),
        (Some(_), None) => false,
    };
    enumeration
        && lengths_included(f, g)
        && patterns_included(f, g)
        && assertions_included(f, g)
        && bounds_included(f, g)
        && bounded(g.total_digits, f.total_digits)
        && bounded(g.fraction_digits, f.fraction_digits)
        && (g.explicit_timezone.is_none() || g.explicit_timezone == f.explicit_timezone)
}

fn lengths_included(f: &Facets, g: &Facets) -> bool {
    let least = f.length.or(f.min_length).unwrap_or(0);
    let most = f.length.or(f.max_length);
    let low = g.length.or(g.min_length).unwrap_or(0);
    let high = g.length.or(g.max_length);
    low <= least && high.is_none_or(|high| most.is_some_and(|most| most <= high))
}

fn patterns_included(f: &Facets, g: &Facets) -> bool {
    // Every step of the target has to allow all of some step of the source.
    let allows = |step: &Vec<String>, of: &Vec<String>| of.iter().all(|p| step.contains(p));
    g.pattern_sources
        .iter()
        .all(|step| f.pattern_sources.iter().any(|of| allows(step, of)))
}

fn assertions_included(f: &Facets, g: &Facets) -> bool {
    let _ = f;
    g.assertions.is_empty()
}

fn bounds_included(f: &Facets, g: &Facets) -> bool {
    use Ordering::{Equal, Greater, Less};
    // Whether every value on the inner side of the source's bound is on the
    // inner side of `limit`.
    let inside = |inclusive: &Option<Value>,
                  exclusive: &Option<Value>,
                  limit: &Value,
                  limit_included: bool,
                  inner: Ordering| {
        let by = |bound: &Option<Value>, equal_is_enough: bool| {
            let order = bound.as_ref().and_then(|b| b.partial_cmp_value(limit));
            order == Some(inner) || (equal_is_enough && order == Some(Equal))
        };
        by(inclusive, limit_included) || by(exclusive, true)
    };
    let (low, low_open) = (&f.min_inclusive, &f.min_exclusive);
    let (high, high_open) = (&f.max_inclusive, &f.max_exclusive);
    let check = |limit: &Option<Value>, included: bool, inner: Ordering| {
        limit.as_ref().is_none_or(|limit| match inner {
            Greater => inside(low, low_open, limit, included, Greater),
            _ => inside(high, high_open, limit, included, Less),
        })
    };
    check(&g.min_inclusive, true, Greater)
        && check(&g.min_exclusive, false, Greater)
        && check(&g.max_inclusive, true, Less)
        && check(&g.max_exclusive, false, Less)
}

/// Texts that are near the limits of the type, to try them with both types.
fn samples(schema: &Schema, id: TypeId, out: &mut Vec<String>, depth: usize) {
    const COMMON: [&str; 32] = [
        "",
        "a",
        "A b",
        " a ",
        "a-b",
        "_x1",
        "é",
        "a:b",
        "true",
        "0",
        "1",
        "-1",
        "0.5",
        "1.50",
        "1e3",
        "INF",
        "2026",
        "2026-02",
        "2026-02-03",
        "2026-02-03Z",
        "--02",
        "---03",
        "--02-03",
        "12:00:00",
        "12:00:00Z",
        "2026-02-03T12:00:00",
        "2026-02-03T12:00:00Z",
        "P1Y",
        "P1D",
        "0A",
        "en-GB",
        "http://example.org/a%20b",
    ];
    let Some(info) = schema.simple_type(id) else {
        return;
    };
    let facets = &info.facets;
    out.extend(facets.enumeration_lexical.iter().take(200).cloned());
    if depth == 0 {
        out.extend(COMMON.map(String::from));
    }
    if depth > MAX_DEPTH {
        return;
    }
    let lengths = [facets.length, facets.min_length, facets.max_length];
    let near = |n: usize| [n.saturating_sub(1), n, n + 1];
    let lengths: Vec<usize> = lengths
        .into_iter()
        .flatten()
        .filter(|n| *n < 5_000)
        .collect();
    for length in lengths.iter().copied().flat_map(near) {
        out.push("a".repeat(length));
        out.push("1".repeat(length));
        out.push("00".repeat(length));
    }
    let bounds = [
        &facets.min_inclusive,
        &facets.max_inclusive,
        &facets.min_exclusive,
        &facets.max_exclusive,
    ];
    for bound in bounds.into_iter().flatten() {
        if let Some(decimal) = bound.as_decimal() {
            let text = decimal.to_string();
            if let Ok(whole) = text.parse::<i128>() {
                for value in [whole.saturating_sub(1), whole.saturating_add(1)] {
                    out.push(value.to_string());
                }
            }
            out.push(text);
        }
    }
    if let Some(digits) = facets.total_digits.filter(|n| *n < 5_000) {
        out.push("9".repeat(digits));
        out.push("9".repeat(digits + 1));
    }
    if let Some(digits) = facets.fraction_digits.filter(|n| *n < 5_000) {
        out.push(format!("0.{}", "1".repeat(digits + 1)));
    }
    match &info.variety {
        Variety::List(item) => {
            let mut items = Vec::new();
            samples(schema, *item, &mut items, 0);
            items.retain(|i| !i.is_empty() && !i.contains(' '));
            for item in items {
                out.push(item.clone());
                for length in lengths.iter().copied().flat_map(near).chain([2]) {
                    out.push(vec![item.as_str(); length].join(" "));
                }
            }
        }
        Variety::Union(members) => {
            for member in members {
                samples(schema, *member, out, depth + 1);
            }
        }
        Variety::Absent | Variety::Atomic(_) => {}
    }
}
