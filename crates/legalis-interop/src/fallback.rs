//! The strategies of [`FallbackConfig`](crate::fidelity::FallbackConfig) for
//! what a target format cannot hold.

use crate::condition_expr::{self, excerpt};
use crate::fidelity::{FallbackConfig, FallbackStrategy};
use crate::loss::Feature;
use crate::{ConversionReport, InteropError, InteropResult, LegalConverter, LegalFormat};
use legalis_core::{Condition, Effect, Statute, StatuteException};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The effect parameter with what [`FallbackStrategy::PreserveAsMetadata`]
/// keeps, as JSON.
pub(crate) const PRESERVED: &str = "legalis_preserved";

/// What is preserved of a statute.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preserved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect: Option<Effect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parameters: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conditions: Option<Vec<Condition>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    exceptions: Option<Vec<StatuteException>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    discretion: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dates: Option<[Option<chrono::NaiveDate>; 2]>,
}

/// Exports `statutes`; `config` says what to do with each feature that the
/// report of the export names as lost.
pub(crate) fn export(
    converter: &mut LegalConverter,
    config: &FallbackConfig,
    statutes: &[Statute],
    format: LegalFormat,
) -> InteropResult<(String, ConversionReport)> {
    let (output, report) = converter.export(statutes, format)?;
    if report.unsupported_features.is_empty() {
        return Ok((output, report));
    }
    // Also what only the statutes together lose, such as a second date for a
    // document that has one.
    for note in &report.unsupported_features {
        let feature = Feature::of(note).name();
        if matches!(config.get_strategy(feature), FallbackStrategy::Fail) {
            return Err(InteropError::UnsupportedFeature(format!(
                "{feature}: {note}"
            )));
        }
    }
    let mut adapted = statutes.to_vec();
    let mut notes = Vec::new();
    for (statute, source) in adapted.iter_mut().zip(statutes) {
        let Ok((_, own)) = converter.export(std::slice::from_ref(statute), format) else {
            continue;
        };
        let mut lost: BTreeMap<Feature, Vec<String>> = BTreeMap::new();
        let quoted = format!("'{}'", statute.id);
        let together = report.unsupported_features.iter();
        let together = together
            .filter(|note| note.contains(&quoted) && !own.unsupported_features.contains(note))
            .cloned()
            .collect::<Vec<_>>();
        for note in own.unsupported_features.into_iter().chain(together) {
            lost.entry(Feature::of(&note)).or_default().push(note);
        }
        let mut preserved = Vec::new();
        for (feature, losses) in lost {
            match config.get_strategy(feature.name()) {
                FallbackStrategy::Skip => {}
                FallbackStrategy::Fail => {
                    return Err(InteropError::UnsupportedFeature(format!(
                        "{}: {}",
                        feature.name(),
                        losses.join("; ")
                    )));
                }
                FallbackStrategy::PreserveAsMetadata => preserved.push(feature),
                FallbackStrategy::UseDefault(value) => {
                    say(statute, value);
                    notes.push(format!(
                        "'{}' stands for the {} of statute '{}'",
                        excerpt(value),
                        feature.name(),
                        statute.id
                    ));
                }
                FallbackStrategy::Approximate => {
                    if let Some(how) = approximate(statute, feature)? {
                        notes.push(format!(
                            "the {} of statute '{}' are {how}",
                            feature.name(),
                            statute.id
                        ));
                    }
                }
            }
        }
        if let Some(note) = preserve(statute, source, &preserved)? {
            notes.push(note);
        }
    }
    if notes.is_empty() {
        return Ok((output, report));
    }
    match converter.export(&adapted, format) {
        Ok((output, mut report)) => {
            for note in notes {
                report.add_warning(note);
            }
            Ok((output, report))
        }
        // The plain document is better than none.
        Err(error) => {
            let mut report = report;
            report.add_warning(format!("the fallback strategies were not applied: {error}"));
            Ok((output, report))
        }
    }
}

/// Adds a sentence to the description of the effect.
fn say(statute: &mut Statute, text: &str) {
    let description = &mut statute.effect.description;
    if !description.is_empty() {
        description.push(' ');
    }
    description.push('(');
    description.push_str(text);
    description.push(')');
}

/// Says `feature` in the nearest way that most formats have; how, or `None`
/// when there is no other way.
fn approximate(statute: &mut Statute, feature: Feature) -> InteropResult<Option<&'static str>> {
    const WORDS: &str = "said in words in the description of the effect";
    let text = match feature {
        Feature::Exceptions => {
            for exception in std::mem::take(&mut statute.exceptions) {
                statute
                    .preconditions
                    .push(Condition::Not(Box::new(exception.condition)));
            }
            return Ok(Some("written as conditions that must not hold"));
        }
        Feature::Conditions => {
            let written = statute.preconditions.iter().map(condition_expr::write);
            let texts = written
                .map(|w| w.map(|w| w.text))
                .collect::<InteropResult<Vec<_>>>()?;
            format!("only if {}", texts.join(" and "))
        }
        Feature::Discretion => match &statute.discretion_logic {
            Some(discretion) => format!("at discretion: {discretion}"),
            None => return Ok(None),
        },
        Feature::Dates => {
            let validity = &statute.temporal_validity;
            let from = validity
                .effective_date
                .map(|d| format!("in force from {d}"));
            let until = validity.expiry_date.map(|d| format!("in force until {d}"));
            let days: Vec<String> = [from, until].into_iter().flatten().collect();
            days.join(", ")
        }
        Feature::Parameters => {
            let mut all: Vec<String> = statute
                .effect
                .parameters
                .iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect();
            all.sort_unstable();
            all.join(", ")
        }
        Feature::Effect => format!("effect: {:?}", statute.effect.effect_type),
        Feature::Other => return Ok(None),
    };
    say(statute, &text);
    Ok(Some(WORDS))
}

/// Puts `features` of `source`, which `statute` was before another strategy
/// changed it, into [`PRESERVED`].
fn preserve(
    statute: &mut Statute,
    source: &Statute,
    features: &[Feature],
) -> InteropResult<Option<String>> {
    let mut kept = Preserved::default();
    let mut names = Vec::new();
    for feature in features {
        match feature {
            Feature::Effect => {
                kept.effect = Some(Effect::new(
                    source.effect.effect_type.clone(),
                    source.effect.description.clone(),
                ));
            }
            Feature::Parameters => {
                let parameters = source.effect.parameters.clone();
                kept.parameters = Some(parameters.into_iter().collect());
            }
            Feature::Conditions => kept.conditions = Some(source.preconditions.clone()),
            Feature::Exceptions => kept.exceptions = Some(source.exceptions.clone()),
            Feature::Discretion => kept.discretion.clone_from(&source.discretion_logic),
            Feature::Dates => {
                let validity = &source.temporal_validity;
                kept.dates = Some([validity.effective_date, validity.expiry_date]);
            }
            Feature::Other => continue,
        }
        names.push(feature.name());
    }
    if names.is_empty() || source.effect.parameters.contains_key(PRESERVED) {
        return Ok(None);
    }
    let text = serde_json::to_string(&kept)
        .map_err(|e| InteropError::SerializationError(e.to_string()))?;
    let parameters = &mut statute.effect.parameters;
    parameters.insert(PRESERVED.to_string(), text);
    Ok(Some(format!(
        "{} of statute '{}' kept in the parameter '{PRESERVED}'",
        names.join(", "),
        statute.id
    )))
}

/// Puts back what [`preserve`] kept, where the format carried it.
/// # Errors
///
/// [`InteropError::ParseError`] when a condition in it is one that no import
/// lets through.
pub(crate) fn restore(
    statutes: &mut [Statute],
    report: &mut ConversionReport,
) -> InteropResult<()> {
    for statute in statutes {
        let Some(text) = statute.effect.parameters.get(PRESERVED) else {
            continue;
        };
        let kept: Preserved = match serde_json::from_str(text) {
            Ok(kept) => kept,
            Err(error) => {
                report.add_warning(format!(
                    "the parameter '{PRESERVED}' of statute '{}' cannot be read: {error}",
                    statute.id
                ));
                continue;
            }
        };
        statute.effect.parameters.remove(PRESERVED);
        let mut replaced = Vec::new();
        if let Some(effect) = kept.effect {
            replaced.push(Feature::Effect);
            statute.effect.effect_type = effect.effect_type;
            statute.effect.description = effect.description;
        }
        if let Some(parameters) = kept.parameters {
            replaced.push(Feature::Parameters);
            statute.effect.parameters = parameters.into_iter().collect();
        }
        if let Some(conditions) = kept.conditions {
            replaced.push(Feature::Conditions);
            statute.preconditions = conditions;
        }
        if let Some(exceptions) = kept.exceptions {
            replaced.push(Feature::Exceptions);
            statute.exceptions = exceptions;
        }
        if kept.discretion.is_some() {
            replaced.push(Feature::Discretion);
            statute.discretion_logic = kept.discretion;
        }
        if let Some([from, until]) = kept.dates {
            replaced.push(Feature::Dates);
            statute.temporal_validity.effective_date = from;
            statute.temporal_validity.expiry_date = until;
        }
        crate::check_conditions(statute)?;
        let replaced: Vec<_> = replaced.into_iter().map(Feature::name).collect();
        report.add_warning(format!(
            "{} of statute '{}' taken from the parameter '{PRESERVED}', not from the text",
            replaced.join(", "),
            statute.id
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fidelity::FidelityAnalyzer;
    use legalis_core::{ComparisonOp, EffectType};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An L4 rule with an exception; Cicero has no exceptions.
    fn source() -> Result<String, Box<dyn std::error::Error>> {
        let mut statute = Statute::new(
            "entry",
            "entry",
            Effect::new(EffectType::Obligation, "register"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
        statute.exceptions.push(StatuteException::new(
            "guest",
            "a guest",
            Condition::has_attribute("guest"),
        ));
        Ok(LegalConverter::new().export(&[statute], LegalFormat::L4)?.0)
    }

    fn with(strategy: FallbackStrategy) -> FidelityAnalyzer {
        let mut config = FallbackConfig::new();
        config.default_strategy = FallbackStrategy::Skip;
        config.set_strategy("exceptions".to_string(), strategy);
        let mut analyzer = FidelityAnalyzer::new();
        analyzer.set_fallback_config(config);
        analyzer
    }

    const TARGET: LegalFormat = LegalFormat::Sbvr;

    #[test]
    fn skip_leaves_it_out_and_says_so() -> TestResult {
        let (text, report) =
            with(FallbackStrategy::Skip).convert(&source()?, LegalFormat::L4, TARGET)?;
        assert!(!text.contains("guest"), "{text}");
        let notes = report.unsupported_features.join("\n");
        assert!(notes.contains("1 exception(s)"), "{notes}");
        Ok(())
    }

    #[test]
    fn fail_is_an_error() -> TestResult {
        let result = with(FallbackStrategy::Fail).convert(&source()?, LegalFormat::L4, TARGET);
        assert!(
            matches!(&result, Err(InteropError::UnsupportedFeature(e)) if e.contains("exception")),
            "{result:?}"
        );
        // Nothing is lost here.
        let same =
            with(FallbackStrategy::Fail).convert(&source()?, LegalFormat::L4, LegalFormat::L4);
        assert!(same.is_ok(), "{same:?}");
        Ok(())
    }

    #[test]
    fn a_default_stands_in_the_description() -> TestResult {
        let strategy = FallbackStrategy::UseDefault("exceptions apply".to_string());
        let (text, report) = with(strategy).convert(&source()?, LegalFormat::L4, TARGET)?;
        assert!(text.contains("exceptions apply"), "{text}");
        assert!(!report.is_lossless());
        Ok(())
    }

    #[test]
    fn an_exception_is_nearly_a_negated_condition() -> TestResult {
        let (text, report) =
            with(FallbackStrategy::Approximate).convert(&source()?, LegalFormat::L4, TARGET)?;
        let (read, _) = LegalConverter::new().import(&text, TARGET)?;
        let guest = Condition::Not(Box::new(Condition::has_attribute("guest")));
        let conditions = format!("{:?}", read[0].preconditions);
        assert!(
            conditions.contains(&format!("{guest:?}")),
            "{text}\n{conditions}"
        );
        assert!(report.warnings.iter().any(|w| w.contains("must not hold")));
        Ok(())
    }

    #[test]
    fn metadata_brings_it_back() -> TestResult {
        let source = source()?;
        let verify = |strategy| with(strategy).verify_roundtrip(&source, LegalFormat::L4, TARGET);
        let skipped = verify(FallbackStrategy::Skip)?;
        assert!(!skipped.success);
        // SBVR has no place for parameters: the report says that they are lost.
        let kept = verify(FallbackStrategy::PreserveAsMetadata)?;
        assert_eq!(kept.fidelity.semantic, skipped.fidelity.semantic);
        let notes = kept.export_report.unsupported_features.join("\n");
        assert!(notes.contains(PRESERVED), "{notes}");

        let target = LegalFormat::LlmNative;
        let mut analyzer = with(FallbackStrategy::PreserveAsMetadata);
        let (text, _) = analyzer.convert(&source, LegalFormat::L4, target)?;
        assert!(text.contains(PRESERVED), "{text}");
        let kept = analyzer.verify_roundtrip(&source, LegalFormat::L4, target)?;
        assert!(kept.success, "{:?}", kept.delta);
        // And the way back through the document.
        let (back, _) = analyzer.convert(&text, target, LegalFormat::L4)?;
        assert!(
            back.contains("guest") && !back.contains(PRESERVED),
            "{back}"
        );
        Ok(())
    }

    #[test]
    fn metadata_that_is_no_json_is_named() {
        let mut statutes = [Statute::new(
            "s",
            "s",
            Effect::new(EffectType::Grant, "x").with_parameter(PRESERVED, "{"),
        )];
        let mut report = ConversionReport::default();
        assert!(restore(&mut statutes, &mut report).is_ok());
        assert_eq!(report.warnings.len(), 1);
        assert!(statutes[0].effect.parameters.contains_key(PRESERVED));
    }

    #[test]
    fn a_loss_of_the_whole_document_can_fail_too() -> TestResult {
        // Each statute alone fits; one document has one date.
        let format = LegalFormat::FinReg;
        let statutes = [("a", 1), ("b", 2)].map(|(id, day)| {
            let effect = Effect::new(EffectType::Obligation, "report");
            let mut statute = crate::probe::for_format(&Statute::new(id, id, effect), format);
            statute.temporal_validity.effective_date =
                chrono::NaiveDate::from_ymd_opt(2030, 1, day);
            statute
        });
        let mut config = FallbackConfig::new();
        config.default_strategy = FallbackStrategy::Skip;
        let run =
            |config: &FallbackConfig| export(&mut LegalConverter::new(), config, &statutes, format);
        assert!(run(&config).is_ok());
        config.set_strategy("dates".to_string(), FallbackStrategy::Fail);
        let failed = run(&config);
        assert!(
            matches!(&failed, Err(InteropError::UnsupportedFeature(_))),
            "{failed:?}"
        );
        Ok(())
    }

    #[test]
    fn statutes_with_one_id_keep_their_own_parts() -> TestResult {
        let statutes = ["guest", "minor"].map(|flag| {
            let mut statute = Statute::new("s", flag, Effect::new(EffectType::Grant, flag));
            let condition = Condition::has_attribute(flag);
            statute
                .exceptions
                .push(StatuteException::new(flag, flag, condition));
            statute
        });
        let format = LegalFormat::LlmNative;
        let mut converter = LegalConverter::new();
        let (text, _) = export(&mut converter, &FallbackConfig::new(), &statutes, format)?;
        let (mut read, mut report) = converter.import(&text, format)?;
        restore(&mut read, &mut report)?;
        let flags: Vec<_> = read.iter().map(|s| s.exceptions[0].id.as_str()).collect();
        assert_eq!(flags, ["guest", "minor"]);
        Ok(())
    }

    #[test]
    fn what_metadata_replaces_is_named_and_checked() -> TestResult {
        let with = |kept: &str| {
            [Statute::new(
                "entry",
                "s",
                Effect::new(EffectType::Grant, "x").with_parameter(PRESERVED, kept),
            )
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))]
        };
        let mut report = ConversionReport::default();
        restore(&mut with(r#"{"conditions": []}"#), &mut report)?;
        let warnings = report.warnings.join("|");
        assert!(
            warnings.contains("'entry'") && warnings.contains("conditions"),
            "{warnings}"
        );
        // Deeper than any evaluator goes.
        let atom = r#"{"HasAttribute":{"key":"a"}}"#;
        let deep = legalis_core::MAX_CONDITION_DEPTH + 5;
        let nested = format!("{}{atom}{}", r#"{"Not":"#.repeat(deep), "}".repeat(deep));
        let kept = format!(r#"{{"conditions": [{nested}]}}"#);
        let mut report = ConversionReport::default();
        let mut statutes = with(&kept);
        let result = restore(&mut statutes, &mut report);
        // Refused by the parser of JSON or by the check of the nesting.
        assert!(result.is_err() || report.warnings.iter().any(|w| w.contains("cannot be read")));
        assert!(result.is_err() || statutes[0].preconditions.len() == 1);
        Ok(())
    }
}
