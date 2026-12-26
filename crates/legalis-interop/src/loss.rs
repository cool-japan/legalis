//! What an export lost: the conditions, discretion and dates of the statutes
//! are looked up in the output, whatever format it is.

use crate::condition_expr::{self, excerpt};
use crate::cross_reality::spatial_markup;
use crate::future_proof::archive::has_text_conditions;
use crate::{ConversionReport, InteropResult, LegalFormat, formats_nextgen};
use legalis_core::{Condition, Effect, EffectType, Statute};
use std::collections::HashMap;

/// What [`words`] found.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Word {
    /// A whole run of letters and digits.
    Run,
    /// A part of one that has no parts itself.
    Part,
}

/// The words of `text` in lower case: runs of letters and digits, and the
/// parts of `camelCase`, `snake_case` and `v2` runs. `50,000` is `50000`.
fn words(text: &str, mut each: impl FnMut(&str, Word)) {
    let text = text.replace("&amp;", " ").replace("&lt;", " ");
    let text = text.replace("&gt;", " ").replace("&quot;", " ");
    let chars: Vec<char> = text.chars().collect();
    let digit = |at: Option<usize>| {
        at.and_then(|at| chars.get(at))
            .is_some_and(char::is_ascii_digit)
    };
    let mut run = String::new();
    let mut part = String::new();
    let mut finish = |word: &mut String, kind| {
        if !word.is_empty() {
            each(&word.to_lowercase(), kind);
            word.clear();
        }
    };
    for (at, &c) in chars.iter().enumerate() {
        let before = at.checked_sub(1).and_then(|b| chars.get(b));
        if c.is_alphanumeric() {
            let hump = before.is_some_and(|b| {
                (c.is_uppercase() && !b.is_uppercase()) || c.is_numeric() != b.is_numeric()
            });
            if hump {
                finish(&mut part, Word::Part);
            }
            run.push(c);
            part.push(c);
        } else if matches!(c, ',' | '_') && digit(at.checked_sub(1)) && digit(Some(at + 1)) {
            // A thousands separator.
        } else {
            finish(&mut run, Word::Run);
            finish(&mut part, Word::Part);
        }
    }
    finish(&mut run, Word::Run);
    finish(&mut part, Word::Part);
}

/// How often each word is in `output`. Times of day are left out: exporters
/// write the time of the export, and its digits are no condition.
fn count(output: &str) -> HashMap<String, usize> {
    count_and_times(output).0
}

/// [`count`], and the times that it leaves out.
fn count_and_times(output: &str) -> (HashMap<String, usize>, Vec<&str>) {
    let mut times = Vec::new();
    let mut counts = HashMap::new();
    let mut each = |word: &str, _| *counts.entry(word.to_string()).or_insert(0) += 1;
    let mut start = 0;
    for (at, _) in output.match_indices('T') {
        // `2026-01-31T12:30:59.123+00:00`
        let Some(day) = at.checked_sub(10).filter(|&day| day >= start) else {
            continue;
        };
        let is_day = output.get(day..at).is_some_and(|date| {
            date.bytes().enumerate().all(|(n, b)| {
                if n == 4 || n == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            })
        });
        let time = output.get(at + 1..).unwrap_or_default();
        let end =
            time.find(|c: char| !(c.is_ascii_digit() || matches!(c, ':' | '.' | '+' | '-' | 'Z')));
        let end = at + 1 + end.unwrap_or(time.len());
        if is_day && end > at + 1 {
            words(output.get(start..day).unwrap_or_default(), &mut each);
            times.push(output.get(day..end).unwrap_or_default());
            start = end;
        }
    }
    words(output.get(start..).unwrap_or_default(), &mut each);
    (counts, times)
}

/// The texts of `condition` that a reader needs to recognise it.
fn marks(condition: &Condition) -> Option<Vec<String>> {
    Some(match condition {
        Condition::Age { value, .. } => vec![value.to_string()],
        Condition::Income { value, .. } => vec![value.to_string()],
        Condition::ResidencyDuration { months, .. } => vec![months.to_string()],
        Condition::Duration { value, .. } => vec![value.to_string()],
        Condition::Percentage { value, context, .. } => vec![value.to_string(), context.clone()],
        Condition::AttributeEquals { key, value } => vec![key.clone(), value.clone()],
        Condition::HasAttribute { key } => vec![key.clone()],
        Condition::SetMembership {
            attribute, values, ..
        } => std::iter::once(attribute).chain(values).cloned().collect(),
        Condition::Custom { description } => vec![description.clone()],
        Condition::And(..) | Condition::Or(..) | Condition::Not(..) => return None,
        // The formats have many ways to write the rest; what they share is
        // the text of the condition or nothing.
        Condition::Threshold { attributes, .. } => {
            attributes.iter().map(|(key, _)| key.clone()).collect()
        }
        Condition::Pattern {
            attribute, pattern, ..
        } => vec![attribute.clone(), pattern.clone()],
        Condition::DateRange { start, end } => {
            let days = [start, end].into_iter().flatten();
            days.map(ToString::to_string).collect()
        }
        Condition::Geographic { region_id, .. } => vec![region_id.clone()],
        Condition::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => std::iter::once(format!("{relationship_type:?}"))
            .chain(target_entity_id.clone())
            .collect(),
        Condition::Calculation { formula, value, .. } => vec![formula.clone(), value.to_string()],
        Condition::Fuzzy { attribute, .. } => vec![attribute.clone()],
        Condition::Temporal {
            base_value,
            target_value,
            ..
        } => vec![base_value.to_string(), target_value.to_string()],
        // Their own numbers, and what the conditions in them say.
        Condition::Composite {
            conditions,
            threshold,
        } => {
            let inner = conditions.iter().flat_map(|(_, c)| leaves(c));
            let inner = inner.flat_map(|leaf| marks(leaf).unwrap_or_default());
            std::iter::once(threshold.to_string())
                .chain(inner)
                .collect()
        }
        Condition::Probabilistic {
            condition,
            threshold,
            ..
        } => {
            let inner = leaves(condition).into_iter();
            let inner = inner.flat_map(|leaf| marks(leaf).unwrap_or_default());
            std::iter::once(threshold.to_string())
                .chain(inner)
                .collect()
        }
    })
}

/// The leaves of `condition`, without recursion.
pub(crate) fn leaves(condition: &Condition) -> Vec<&Condition> {
    let mut open = vec![condition];
    let mut leaves = Vec::new();
    while let Some(condition) = open.pop() {
        match condition {
            Condition::And(a, b) | Condition::Or(a, b) => open.extend([&**b, &**a]),
            Condition::Not(a) => open.push(a),
            leaf => leaves.push(leaf),
        }
    }
    leaves
}

/// The formats whose conditions are [`formats_nextgen::render_condition`]
/// strings.
fn writes_canonical_strings(format: LegalFormat) -> bool {
    matches!(
        format,
        LegalFormat::LlmNative
            | LegalFormat::Embedding
            | LegalFormat::NeuralDocument
            | LegalFormat::AttentionMarkup
            | LegalFormat::SemanticChunk
            | LegalFormat::VrArAnnotation
            | LegalFormat::SpatialDocument3D
            | LegalFormat::Holographic
            | LegalFormat::SpatialMarkup
            | LegalFormat::MetaverseLegal
            // Those of 0.1.6, see `has_text_conditions`.
            | LegalFormat::PreservationArchive
    )
}

/// Names in `report` the conditions that `source` holds only as a
/// description (`expr ...`) and that were read as text for that reason.
pub(crate) fn report_import(
    source: &str,
    format: LegalFormat,
    statutes: &[Statute],
    report: &mut ConversionReport,
) {
    if !writes_canonical_strings(format)
        || (format == LegalFormat::PreservationArchive && !has_text_conditions(source))
    {
        return;
    }
    for statute in statutes {
        for condition in &statute.preconditions {
            let Condition::Custom { description } = condition else {
                continue;
            };
            let plain = format!("expr {description}");
            let quoted = serde_json::Value::from(plain.as_str()).to_string();
            if source.contains(&plain) || source.contains(quoted.trim_matches('"')) {
                report.add_unsupported(format!(
                    "a condition of statute '{}' is kept as text: {}",
                    statute.id,
                    excerpt(description)
                ));
            }
        }
    }
}

/// [`FormatExporter::export`](crate::FormatExporter::export) in terms of
/// `render`, which writes the document: the report also names what of the
/// statutes is not in it.
pub(crate) fn with_report(
    statutes: &[Statute],
    format: LegalFormat,
    render: impl Fn(&[Statute]) -> InteropResult<(String, ConversionReport)>,
) -> InteropResult<(String, ConversionReport)> {
    let (output, mut report) = render(statutes)?;
    if format != LegalFormat::Dmn {
        for statute in statutes {
            effect_losses(statute, &render, &mut report);
        }
    }
    add(statutes, format, &output, &render, &mut report);
    Ok((output, report))
}

/// Adds the notes of `notes` to `report`.
pub(crate) fn add_notes(report: &mut ConversionReport, notes: ConversionReport) {
    for note in notes.unsupported_features {
        report.add_unsupported(note);
    }
    for note in notes.warnings {
        report.add_warning(note);
    }
}

/// Names the conditions that [`condition_expr::write`] writes as text.
pub(crate) fn text_conditions(
    statute: &Statute,
    report: &mut ConversionReport,
) -> InteropResult<()> {
    for condition in &statute.preconditions {
        for text in condition_expr::write(condition)?.as_text {
            report.add_unsupported(format!(
                "a condition of statute '{}' is text for other programs: {}",
                statute.id,
                excerpt(&text)
            ));
        }
    }
    Ok(())
}

/// What a note of this module is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Feature {
    Conditions,
    Exceptions,
    Discretion,
    Dates,
    Effect,
    Parameters,
    /// What an exporter says in its own words.
    Other,
}

impl Feature {
    /// The feature that `note`, written by [`with_report`], names as lost.
    pub(crate) fn of(note: &str) -> Self {
        if note.starts_with("a condition of statute ") {
            Self::Conditions
        } else if note.contains(" exception(s) of statute ") {
            Self::Exceptions
        } else if note.starts_with("the discretion of statute ") {
            Self::Discretion
        } else if note.starts_with("the effective date of statute ")
            || note.starts_with("the expiry date of statute ")
        {
            Self::Dates
        } else if note.starts_with("the output does not tell the effect ")
            || note.starts_with("the description of the effect ")
        {
            Self::Effect
        } else if note.starts_with("parameters of the effect ") {
            Self::Parameters
        } else {
            Self::Other
        }
    }

    /// The name in [`FallbackConfig`](crate::fidelity::FallbackConfig).
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Conditions => "conditions",
            Self::Exceptions => "exceptions",
            Self::Discretion => "discretion",
            Self::Dates => "dates",
            Self::Effect => "effect",
            Self::Parameters => "parameters",
            Self::Other => "other",
        }
    }
}

/// Names what of the effect of `statute` does not matter for the output.
fn effect_losses(
    statute: &Statute,
    render: impl Fn(&[Statute]) -> InteropResult<(String, ConversionReport)>,
    report: &mut ConversionReport,
) {
    use EffectType::{
        Custom, Grant, MonetaryTransfer, Obligation, Prohibition, Revoke, StatusChange,
    };
    let render = |effect: &Effect| {
        let mut other = statute.clone();
        other.effect = effect.clone();
        let (text, _) = render(&[other]).ok()?;
        let (words, times) = count_and_times(&text);
        Some((words, times.into_iter().map(str::to_string).collect()))
    };
    let effect = &statute.effect;
    let Some((own, mut times)): Option<(_, Vec<String>)> = render(effect) else {
        return;
    };
    // The time of the export is another one the next time.
    if let Some((_, again)) = render(effect) {
        times.retain(|time| again.contains(time));
    }
    let same = |change: &dyn Fn(&mut Effect)| {
        let mut other = effect.clone();
        change(&mut other);
        render(&other)
            .is_some_and(|(words, now)| words == own && times.iter().all(|t| now.contains(t)))
    };
    let types = [
        Grant,
        Revoke,
        Obligation,
        Prohibition,
        MonetaryTransfer,
        StatusChange,
        Custom,
    ];
    let alike: Vec<String> = types
        .into_iter()
        .filter(|t| *t != effect.effect_type && same(&|e| e.effect_type = t.clone()))
        .map(|t| format!("{t:?}"))
        .collect();
    let id = &statute.id;
    // The exporters of these languages, which have one or a few kinds of
    // rules, say themselves which effects are none of them.
    let says_itself = matches!(
        report.target_format,
        Some(LegalFormat::L4 | LegalFormat::Catala | LegalFormat::Stipula)
    );
    if !alike.is_empty() && !says_itself {
        report.add_unsupported(format!(
            "the output does not tell the effect {:?} of statute '{id}' from {}",
            effect.effect_type,
            alike.join(", ")
        ));
    }
    if !effect.description.is_empty() && same(&|e| e.description.clear()) {
        report.add_unsupported(format!(
            "the description of the effect of statute '{id}' is not in the output: {}",
            excerpt(&effect.description)
        ));
    }
    let mut lost: Vec<&str> = effect
        .parameters
        .keys()
        .filter(|name| !restates_validity(statute, name))
        .filter(|name| same(&|e| drop(e.parameters.remove(*name))))
        .map(String::as_str)
        .collect();
    if !lost.is_empty() {
        lost.sort_unstable();
        report.add_unsupported(format!(
            "parameters of the effect of statute '{id}' are not in the output: {}",
            excerpt(&lost.join(", "))
        ));
    }
}

/// Whether the effect parameter `name` says again from when the statute is in
/// force, as some importers write it.
fn restates_validity(statute: &Statute, name: &str) -> bool {
    let date = statute.temporal_validity.effective_date;
    name == "effective_date"
        && date.map(|date| date.to_string()).as_ref() == statute.effect.parameters.get(name)
}

/// [`FormatExporter::can_represent`](crate::FormatExporter::can_represent)
/// in terms of `render`: what the export of `statute` loses is found by
/// exporting it.
pub(crate) fn unrepresented(
    statute: &Statute,
    format: LegalFormat,
    render: impl Fn(&[Statute]) -> InteropResult<(String, ConversionReport)>,
) -> Vec<String> {
    match with_report(std::slice::from_ref(statute), format, render) {
        Ok((_, report)) => report.unsupported_features,
        Err(error) => vec![format!("the statute cannot be exported: {error}")],
    }
}

/// Adds to `report` what of `statutes` is not in `output`: conditions,
/// exceptions, discretion and validity dates. They count as written when
/// their names and values are there more often than in the output of the same
/// statutes without them; that the output says the right thing about them is
/// for the exporter to prove. Nothing is reported twice.
pub(crate) fn add(
    statutes: &[Statute],
    format: LegalFormat,
    output: &str,
    render: impl Fn(&[Statute]) -> InteropResult<(String, ConversionReport)>,
    report: &mut ConversionReport,
) {
    // Writes every condition in one way or the other, and reports the rest.
    if format == LegalFormat::Dmn {
        return;
    }
    let validity = |s: &Statute| {
        (
            s.temporal_validity.effective_date,
            s.temporal_validity.expiry_date,
        )
    };
    let plain = |s: &Statute| {
        s.preconditions.is_empty()
            && s.exceptions.is_empty()
            && s.discretion_logic.is_none()
            && validity(s) == (None, None)
    };
    if statutes.iter().all(plain) {
        return;
    }
    let mut bare = statutes.to_vec();
    for statute in &mut bare {
        if restates_validity(statute, "effective_date") {
            statute.effect.parameters.remove("effective_date");
        }
        statute.preconditions.clear();
        statute.discretion_logic = None;
        statute.temporal_validity.effective_date = None;
        statute.temporal_validity.expiry_date = None;
    }
    let baseline = render(&bare).map(|(text, _)| text).unwrap_or_default();
    let mut found = ConversionReport::default();
    find(statutes, format, output, &baseline, &mut found);
    for note in found.unsupported_features {
        if !report.unsupported_features.contains(&note) {
            report.add_unsupported(note);
        }
    }
}

fn find(
    statutes: &[Statute],
    format: LegalFormat,
    output: &str,
    baseline: &str,
    report: &mut ConversionReport,
) {
    let mut written = count(output);
    for (word, times) in count(baseline) {
        if let Some(here) = written.get_mut(&word) {
            *here = here.saturating_sub(times);
        }
    }
    let is_written = |word: &str| written.get(word).is_some_and(|&times| times > 0);
    let is_missing = |text: &str| {
        let mut missing = false;
        words(text, |word, kind| {
            missing |= kind == Word::Part && !is_written(word);
        });
        missing
    };
    for statute in statutes {
        if let Some(discretion) = &statute.discretion_logic
            && is_missing(discretion)
        {
            report.add_unsupported(format!(
                "the discretion of statute '{}' is not in the output: {}",
                statute.id,
                excerpt(discretion)
            ));
        }
        let validity = &statute.temporal_validity;
        for (what, date) in [
            ("effective", validity.effective_date),
            ("expiry", validity.expiry_date),
        ] {
            if let Some(date) = date
                && is_missing(&date.to_string())
            {
                report.add_unsupported(format!(
                    "the {what} date of statute '{}' is not in the output: {date}",
                    statute.id
                ));
            }
        }
        // Without its exceptions the exported rule reaches further than the
        // law.
        if !statute.exceptions.is_empty() && format != LegalFormat::L4 {
            let named = |e: &legalis_core::StatuteException| {
                let text = if e.description.is_empty() {
                    &e.id
                } else {
                    &e.description
                };
                excerpt(text)
            };
            let names: Vec<String> = statute.exceptions.iter().map(named).collect();
            report.add_unsupported(format!(
                "{} exception(s) of statute '{}' are not in the output: {}",
                names.len(),
                statute.id,
                names.join("; ")
            ));
        }
        if writes_canonical_strings(format) {
            for condition in &statute.preconditions {
                let rendered = formats_nextgen::render_condition(condition);
                let quoted = serde_json::Value::from(rendered.as_str()).to_string();
                let how = if rendered.starts_with("expr ") {
                    "written as text"
                } else if output.contains(&rendered)
                    || output.contains(quoted.trim_matches('"'))
                    || (format == LegalFormat::SpatialMarkup
                        && output.contains(&spatial_markup::escape(&rendered)))
                {
                    continue;
                } else {
                    "not in the output"
                };
                report.add_unsupported(format!(
                    "a condition of statute '{}' is {how}: {}",
                    statute.id,
                    excerpt(&condition.to_string())
                ));
            }
            continue;
        }
        for leaf in statute.preconditions.iter().flat_map(leaves) {
            let mut missing = false;
            let mut found = false;
            for mark in marks(leaf).unwrap_or_default() {
                // `true` is what a bare flag means.
                if mark != "true" {
                    missing |= is_missing(&mark);
                    words(&mark, |_, _| found = true);
                }
            }
            // Nothing to look for: then at least something has to be there
            // that is not there without the conditions.
            missing |= !found && !written.values().any(|&times| times > 0);
            if missing {
                report.add_unsupported(format!(
                    "a condition of statute '{}' is not in the output: {}",
                    statute.id,
                    excerpt(&leaf.to_string())
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FormatExporter;
    use crate::LegalConverter;
    use legalis_core::{ComparisonOp, RegionType, RelationshipType};

    /// The exporters that look at their own output.
    fn exporters() -> Vec<Box<dyn FormatExporter>> {
        vec![
            Box::new(crate::ruleml::RuleMLExporter::new()),
            Box::new(crate::cmmn::CmmnExporter::new()),
            Box::new(crate::sbvr::SbvrExporter::new()),
            Box::new(crate::xbrl::XbrlExporter::new()),
            Box::new(crate::basel3::Basel3Exporter::new()),
            Box::new(crate::mifid2::MiFID2Exporter::new()),
            Box::new(crate::regml::RegMLExporter::new()),
            Box::new(crate::niem::NiemExporter::new()),
            Box::new(crate::spdx::SpdxExporter::new()),
            Box::new(crate::pdf_legal::PdfLegalExporter::new()),
            Box::new(crate::msword_legal::MsWordLegalExporter::new()),
            Box::new(crate::docusign::DocuSignExporter::new()),
            Box::new(crate::finreg::FinRegExporter::new()),
            Box::new(crate::sap_legal::SapLegalExporter::new()),
            Box::new(crate::dmn::DmnExporter::new()),
        ]
    }

    fn every_condition() -> Vec<Condition> {
        let day = |text: &str| text.parse().ok();
        let inner = || Box::new(Condition::has_attribute("zinner"));
        let operator = ComparisonOp::GreaterThan;
        vec![
            Condition::age(operator, 7373),
            Condition::income(operator, 7373),
            Condition::has_attribute("zquorum"),
            Condition::attribute_equals("zquorum", "zvalue"),
            Condition::DateRange {
                start: day("2073-03-07"),
                end: None,
            },
            Condition::DateRange {
                start: None,
                end: None,
            },
            Condition::Geographic {
                region_type: RegionType::Country,
                region_id: "zland".into(),
            },
            Condition::EntityRelationship {
                relationship_type: RelationshipType::Guardian,
                target_entity_id: None,
            },
            Condition::EntityRelationship {
                relationship_type: RelationshipType::Guardian,
                target_entity_id: Some("zward".into()),
            },
            Condition::ResidencyDuration {
                operator,
                months: 7373,
            },
            Condition::Duration {
                operator,
                value: 7373,
                unit: legalis_core::DurationUnit::Days,
            },
            Condition::Percentage {
                operator,
                value: 73,
                context: "zshare".into(),
            },
            Condition::SetMembership {
                attribute: "zset".into(),
                values: vec!["zone".into(), "ztwo".into()],
                negated: false,
            },
            Condition::Pattern {
                attribute: "zcode".into(),
                pattern: "z+".into(),
                negated: false,
            },
            Condition::Calculation {
                formula: "zrate * 2".into(),
                operator,
                value: 7373.0,
            },
            Condition::Composite {
                conditions: vec![(0.5, inner())],
                threshold: 0.73,
            },
            Condition::Threshold {
                attributes: vec![("zscore".into(), 1.0)],
                operator,
                value: 7373.0,
            },
            Condition::Fuzzy {
                attribute: "zfuzzy".into(),
                membership_points: vec![(0.0, 0.0), (1.0, 1.0)],
                min_membership: 0.73,
            },
            Condition::Probabilistic {
                condition: inner(),
                probability: 0.5,
                threshold: 0.73,
            },
            Condition::Temporal {
                base_value: 7373.0,
                reference_time: 0,
                rate: 0.1,
                operator,
                target_value: 3737.0,
            },
            Condition::custom("zcircumstance"),
            Condition::custom(""),
            Condition::Not(inner()),
            Condition::And(inner(), inner()),
            Condition::Or(inner(), inner()),
        ]
    }

    /// Every kind of condition changes the output or is named as lost.
    #[test]
    fn no_kind_of_condition_is_dropped_silently() {
        for exporter in exporters() {
            let format = exporter.format();
            let bare = Statute::new("s", "T", Effect::new(EffectType::Grant, "aid"));
            let bare = crate::probe::for_format(&bare, format);
            let without = exporter
                .export(std::slice::from_ref(&bare))
                .expect("export")
                .0;
            for condition in every_condition() {
                let statute = bare.clone().with_precondition(condition.clone());
                let lost = exporter.can_represent(&statute);
                let named = lost.iter().any(|note| note.contains("condition"));
                let output = exporter.export(&[statute]).expect("export").0;
                let shown = count(&output) != count(&without);
                assert!(named || shown, "{format:?} drops {condition}: {lost:?}");
            }
        }
    }

    /// A statute without conditions still has an effect to lose.
    #[test]
    fn a_lost_effect_is_named() {
        for exporter in exporters() {
            let format = exporter.format();
            let effect = Effect::new(EffectType::Prohibition, "zsmoking indoors");
            let statute = crate::probe::for_format(&Statute::new("s", "T", effect), format);
            let (output, report) = exporter
                .export(std::slice::from_ref(&statute))
                .expect("export");
            let lost = exporter.can_represent(&statute);
            assert_eq!(lost, report.unsupported_features, "{format:?}");
            assert!(
                output.contains("zsmoking") || !lost.is_empty(),
                "{format:?}\n{output}"
            );
            let lower = output.to_lowercase();
            let forbids = ["prohibit", "forbid", "must not", "shall not"];
            assert!(
                forbids.iter().any(|word| lower.contains(word))
                    || lost
                        .iter()
                        .any(|note| note.contains("the effect Prohibition")),
                "{format:?} {lost:?}\n{output}"
            );
        }
    }

    #[test]
    fn words_are_found_in_every_spelling() {
        let mut found = Vec::new();
        words("minAge2 is_ok 50,000 &lt;é", |w, _| {
            found.push(w.to_string())
        });
        for word in ["minage2", "min", "age", "2", "is", "ok", "50000", "é"] {
            assert!(found.contains(&word.to_string()), "{word}: {found:?}");
        }
    }

    #[test]
    fn a_time_or_a_title_is_not_a_condition() {
        assert!(!count("a 2026-01-31T12:37:59.5+00:00 b").contains_key("37"));
        assert_eq!(count("a 2026-01-31T12:37:59.5+00:00 b, b")["b"], 4);
        // The title has the number, the output has no condition.
        let statute = Statute::new("s", "At 37", Effect::new(EffectType::Grant, "aid"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 37));
        let exported = LegalConverter::new().export(&[statute], LegalFormat::LegalCite);
        assert!(exported.is_ok_and(|(_, report)| !report.is_lossless()));
    }

    #[test]
    fn a_loss_is_named_once_and_lowers_the_confidence_once() {
        let mut statute = Statute::new("s", "T", Effect::new(EffectType::Grant, "aid"));
        // CMMN writes conditions; it has no place for an exception.
        statute.exceptions.push(legalis_core::StatuteException::new(
            "e",
            "zquorum",
            Condition::has_attribute("zquorum"),
        ));
        let exporter = crate::cmmn::CmmnExporter::new();
        let direct = exporter
            .export(std::slice::from_ref(&statute))
            .expect("export")
            .1;
        let about = |notes: &[String]| notes.iter().filter(|n| n.contains("zquorum")).count();
        assert_eq!(about(&direct.unsupported_features), 1);
        assert_eq!(
            exporter.can_represent(&statute),
            direct.unsupported_features
        );
        let through = LegalConverter::new()
            .export(std::slice::from_ref(&statute), LegalFormat::Cmmn)
            .expect("export")
            .1;
        assert_eq!(through.unsupported_features, direct.unsupported_features);
        assert_eq!(through.confidence, direct.confidence);
        // Nothing of it to lose.
        statute.exceptions.clear();
        assert_eq!(about(&exporter.can_represent(&statute)), 0);
    }

    /// No export drops a condition and calls itself lossless.
    #[test]
    fn every_format_admits_a_condition_it_does_not_write() {
        let probes = [
            (Condition::age(ComparisonOp::GreaterOrEqual, 73), "73"),
            (Condition::income(ComparisonOp::LessThan, 73_731), "73731"),
            (Condition::attribute_equals("zquorum", "zvalue"), "zvalue"),
            (Condition::has_attribute("zquorum"), "zquorum"),
            (Condition::custom("zquorum"), "zquorum"),
            (
                Condition::Not(Box::new(Condition::has_attribute("zquorum"))),
                "zquorum",
            ),
        ];
        let mut converter = LegalConverter::new();
        for format in converter.supported_exports() {
            for (condition, mark) in &probes {
                let statute = Statute::new("s1", "T", Effect::new(EffectType::Grant, "g"))
                    .with_precondition(condition.clone());
                let statute = crate::probe::for_format(&statute, format);
                let (output, report) = converter.export(&[statute], format).expect("export");
                let shown = output.to_lowercase().replace([',', '_'], "");
                assert!(
                    shown.contains(mark) || !report.unsupported_features.is_empty(),
                    "{format:?} drops {condition} silently:\n{output}"
                );
            }
        }
    }
}
