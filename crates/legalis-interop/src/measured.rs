//! What a conversion keeps, measured by carrying one out.

use crate::fidelity::{FidelityAnalyzer, FidelityScore};
use crate::{InteropResult, LegalConverter, LegalFormat};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};

/// The statute with which the formats are measured: a prohibition with two
/// conditions, an exception, a parameter, a jurisdiction and a date.
pub(crate) fn statute() -> Statute {
    let mut statute = Statute::new(
        "probe",
        "Probe",
        Effect::new(EffectType::Prohibition, "enter the area").with_parameter("limit", "value"),
    )
    .with_precondition(Condition::age(ComparisonOp::LessThan, 18))
    .with_precondition(Condition::Or(
        Box::new(Condition::income(ComparisonOp::GreaterOrEqual, 5000)),
        Box::new(Condition::has_attribute("permit")),
    ))
    .with_jurisdiction("JP");
    statute.exceptions.push(StatuteException::new(
        "escort",
        "with a guardian",
        Condition::has_attribute("guardian"),
    ));
    statute.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2030, 1, 1);
    statute
}

fn through(statutes: &[Statute], format: LegalFormat) -> InteropResult<Vec<Statute>> {
    if format == LegalFormat::Legalis {
        return Ok(statutes.to_vec());
    }
    let mut converter = LegalConverter::new();
    let (text, _) = converter.export(statutes, format)?;
    Ok(converter.import_uncached(&text, format)?.0)
}

/// The statutes that a document of `format` with the data of [`statute`]
/// gives. The document also has what the format requires.
pub(crate) fn carried(format: LegalFormat) -> InteropResult<Vec<Statute>> {
    through(&[crate::probe::for_format(&statute(), format)], format)
}

/// How much of `source`, which is what [`carried`] gave, a conversion to
/// `target` keeps.
///
/// # Errors
///
/// When it cannot be converted, as when `target` requires data that the
/// source format does not have.
pub(crate) fn kept(source: &[Statute], target: LegalFormat) -> InteropResult<FidelityScore> {
    let back = through(source, target)?;
    Ok(FidelityAnalyzer::new().calculate_fidelity(source, &back))
}

/// Whether a conversion with this result keeps the law: every statute, and at
/// least half of the fields that say what the law is.
pub(crate) fn keeps_the_law(score: &FidelityScore) -> bool {
    score.structure >= 1.0 && score.semantic >= 0.5
}

/// One number for `score`. Names and origins do not make up for a law that is
/// not kept.
pub(crate) fn confidence(score: &FidelityScore) -> f64 {
    let all = score.overall.clamp(0.0, 1.0);
    if keeps_the_law(score) {
        all
    } else {
        all.min(score.semantic).min(score.structure)
    }
}

/// [`kept`] for a document of `source`.
pub(crate) fn conversion(source: LegalFormat, target: LegalFormat) -> InteropResult<FidelityScore> {
    kept(&carried(source)?, target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_measurement_depends_on_both_formats() -> Result<(), crate::InteropError> {
        let semantic = |source, target| conversion(source, target).map(|score| score.semantic);
        let (catala, solidity) = (LegalFormat::Catala, LegalFormat::Solidity);
        assert!(semantic(catala, LegalFormat::Dmn)? > semantic(catala, solidity)?);
        assert!(semantic(solidity, LegalFormat::Vyper)? > semantic(solidity, catala)?);
        // Catala has no fields for a report to a supervisor.
        assert!(conversion(catala, LegalFormat::Basel3).is_err());
        Ok(())
    }
}
