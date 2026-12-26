//! Conclusions about statutes that need to know that something is *not*
//! stated. They are drawn once, when everything else is known.

use super::closure::Closure;
use super::terms::Id;
use crate::{LodResult, RdfValue, Triple};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub(super) const INHERITANCE: &str = "LegalInheritanceRule";
pub(super) const TEMPORAL: &str = "TemporalReasoningRule";

pub(super) const IN_FORCE: &str = "eli:InForce-inForce";
pub(super) const NOT_IN_FORCE: &str = "eli:InForce-notInForce";

struct Conclusion {
    triple: Triple,
    rule: &'static str,
    sources: Vec<u32>,
}

/// Adds the conclusions for the state of the law on `day`.
pub(super) fn conclude(closure: &mut Closure, day: NaiveDate) -> LodResult<()> {
    let mut conclusions = inherit(closure);
    conclusions.extend(in_force(closure, day));
    for conclusion in conclusions {
        closure.conclude(&conclusion.triple, conclusion.rule, conclusion.sources)?;
    }
    Ok(())
}

/// A statute without a jurisdiction gets that of the statutes it refers to:
/// of the nearest ones that have any.
fn inherit(closure: &mut Closure) -> Vec<Conclusion> {
    let jurisdiction = closure.terms.name("eli:jurisdiction");
    let references = ["legalis:references", "dcterms:references"].map(|p| closure.terms.name(p));
    let mut referring: HashMap<Id, Vec<(Id, u32)>> = HashMap::new();
    for predicate in references {
        for (from, to, fact) in closure.pairs(predicate) {
            referring.entry(to).or_default().push((from, fact));
        }
    }
    // What the statutes at one distance pass on, with the reasons.
    type Passed = BTreeMap<Id, BTreeMap<Id, Vec<u32>>>;
    let mut nearest: Passed = BTreeMap::new();
    for (statute, value, fact) in closure.pairs(jurisdiction) {
        nearest
            .entry(statute)
            .or_default()
            .insert(value, vec![fact]);
    }
    let mut settled: HashSet<Id> = nearest.keys().copied().collect();
    let mut conclusions = Vec::new();
    while !nearest.is_empty() {
        let mut further: Passed = BTreeMap::new();
        for (statute, values) in &nearest {
            for (from, reference) in referring.get(statute).into_iter().flatten() {
                if settled.contains(from) {
                    continue;
                }
                let own = further.entry(*from).or_default();
                for (value, sources) in values {
                    own.entry(*value).or_insert_with(|| {
                        // The statute, and why it has the jurisdiction.
                        let mut all = vec![*reference];
                        all.extend(sources);
                        all
                    });
                }
            }
        }
        for (statute, values) in &further {
            settled.insert(*statute);
            for (value, sources) in values {
                if let Some(triple) = closure.terms.written([*statute, jurisdiction, *value]) {
                    conclusions.push(Conclusion {
                        triple,
                        rule: INHERITANCE,
                        sources: sources.clone(),
                    });
                }
            }
        }
        nearest = further;
    }
    conclusions
}

/// The day of an `xsd:date` or `xsd:dateTime`, as it is written there.
fn day_of(closure: &Closure, id: Id) -> Option<NaiveDate> {
    let (text, datatype) = closure.terms.literal(id)?;
    let kind = datatype.strip_prefix("http://www.w3.org/2001/XMLSchema#")?;
    let (day, rest) = text.split_at_checked(10)?;
    let fits = match kind {
        "date" => rest.is_empty() || rest.starts_with(['Z', '+', '-']),
        "dateTime" | "dateTimeStamp" => rest.starts_with('T'),
        _ => false,
    };
    fits.then(|| NaiveDate::parse_from_str(day, "%Y-%m-%d").ok())?
}

/// Whether a statute is in force follows from its dates, when they are
/// clear and nothing is stated about it.
fn in_force(closure: &mut Closure, day: NaiveDate) -> Vec<Conclusion> {
    let terms = &mut closure.terms;
    let state = terms.name("eli:in_force");
    let kind = terms.name("rdf:type");
    let statute_class = terms.name("legalis:Statute");
    let start = terms.name("eli:first_date_entry_in_force");
    // For the statutes of this crate, the day on which they take effect;
    // elsewhere it may be that of the signature.
    let document = terms.name("eli:date_document");
    let last = terms.name("legalis:expiryDate");
    // Whatever its name says, ELI defines it as the last date on which any
    // part of the legislation is in force.
    let end = terms.name("eli:date_no_longer_in_force");
    let subjects: BTreeSet<Id> = [start, document, last, end]
        .into_iter()
        .flat_map(|predicate| closure.pairs(predicate).map(|(s, _, _)| s))
        .collect();
    let mut conclusions = Vec::new();
    for subject in subjects {
        if closure.objects(subject, state).next().is_some() {
            continue;
        }
        let ours = closure
            .objects(subject, kind)
            .find(|(class, _)| *class == statute_class);
        let mut sources = Vec::new();
        let mut unclear = false;
        // For each date whether it allows the statute to be in force.
        let mut dates = |predicate: Id, allows: &dyn Fn(NaiveDate) -> bool| -> Vec<bool> {
            closure
                .objects(subject, predicate)
                .filter_map(|(date, fact)| {
                    sources.push(fact);
                    let date = day_of(closure, date);
                    unclear |= date.is_none();
                    date.map(allows)
                })
                .collect()
        };
        let mut starts = dates(start, &|date| date <= day);
        let mut ends = dates(last, &|date| day <= date);
        ends.extend(dates(end, &|date| day <= date));
        if starts.is_empty() && ours.is_some() {
            starts = dates(document, &|date| date <= day);
        }
        if unclear {
            continue;
        }
        let all = |dates: &[bool], value: bool| {
            !dates.is_empty() && dates.iter().all(|allows| *allows == value)
        };
        let value = if all(&starts, false) || all(&ends, false) {
            NOT_IN_FORCE
        } else if all(&starts, true) && (ends.is_empty() || all(&ends, true)) {
            IN_FORCE
        } else {
            continue;
        };
        sources.extend(ours.map(|(_, fact)| fact));
        let value = RdfValue::Uri(value.to_string());
        // Any object gives the subject as the caller wrote it.
        if let Some(mut triple) = closure.terms.written([subject, state, kind]) {
            triple.object = value;
            conclusions.push(Conclusion {
                triple,
                rule: TEMPORAL,
                sources,
            });
        }
    }
    conclusions
}
