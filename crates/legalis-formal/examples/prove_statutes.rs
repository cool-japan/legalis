//! Proves what can be proved about three statutes and prints the report a
//! lawyer reads, then checks one certificate again from its JSON.
//!
//! Run with `cargo run -p legalis-formal --example prove_statutes --features smt,lean`.

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
use legalis_formal::engine::{
    EngineCertificate, ObligationKind, ProveOptions, VerifyOptions, prove, reverify,
};

fn statutes() -> Vec<Statute> {
    let yes = |k: &str| Condition::attribute_equals(k, "true");
    vec![
        Statute::new(
            "minpo-709",
            "民法第709条 不法行為による損害賠償 / Article 709: Tort Liability",
            Effect::new(
                EffectType::Obligation,
                "損害賠償責任 (Liability for Damages)",
            ),
        )
        .with_jurisdiction("JP")
        .with_precondition(Condition::Or(
            Box::new(yes("intent")),
            Box::new(yes("negligence")),
        ))
        .with_precondition(yes("infringement"))
        .with_precondition(yes("causation"))
        .with_precondition(yes("damages_exist")),
        Statute::new(
            "benefit",
            "Old-age benefit",
            Effect::new(EffectType::Grant, "benefit"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
        .with_precondition(Condition::has_attribute("resident"))
        .with_exception(StatuteException::new(
            "high-income",
            "income above 5,000,000",
            Condition::income(ComparisonOp::GreaterThan, 5_000_000),
        )),
        Statute::new(
            "pension",
            "Impossible pension",
            Effect::new(EffectType::Grant, "pension"),
        )
        .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 65))
        .with_precondition(Condition::age(ComparisonOp::LessThan, 18)),
    ]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let statutes = statutes();
    let options = ProveOptions::new().with_kinds(&[
        ObligationKind::CanApply,
        ObligationKind::ElementNecessary,
        ObligationKind::ExceptionDefeats,
    ]);
    let report = prove(&statutes, &options)?;
    println!("{}", report.render());

    // A certificate travels as JSON and is checked again from scratch.
    let first = report
        .results()
        .first()
        .ok_or("the report has no result")?
        .certificate();
    let text = first.to_json()?;
    let again = reverify(
        &statutes,
        &EngineCertificate::from_json(&text)?,
        &VerifyOptions::new(),
    )?;
    println!("Re-verified: {:?}", again.trust());
    for line in again.checks() {
        println!("  - {line}");
    }
    Ok(())
}
