//! What the probes of the reviews did not ask for but the fixes promise.

use super::*;
use crate::condition_expr;
use crate::rest_api::{ConversionOptions, ConvertRequest, RestApiService, ValidateRequest};

fn on(day: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

#[test]
fn a_report_has_one_effective_date() -> TestResult {
    for format in [LegalFormat::FinReg, LegalFormat::RegML] {
        let mut both = ["a", "b"].map(|id| {
            let statute = statute(id, EffectType::Obligation, "report");
            crate::probe::for_format(&statute, format)
        });
        for statute in &mut both {
            statute.temporal_validity.effective_date = on("2030-01-01");
        }
        let (text, _) = export(&both, format)?;
        let (read, _) = import(&text, format)?;
        for statute in &read {
            let date = statute.temporal_validity.effective_date;
            assert_eq!(date, on("2030-01-01"), "{format:?} {text}");
        }
        // Two dates do not fit into one document.
        both[1].temporal_validity.effective_date = on("2031-01-01");
        let (other, report) = export(&both, format)?;
        let lost = report.unsupported_features.join("|");
        for part in ["'a'", "2030-01-01", "'b'", "2031-01-01"] {
            assert!(lost.contains(part), "{format:?} {part}: {lost}");
        }
        assert!(!other.contains("2030-01-01") && !other.contains("2031-01-01"));
        // And a date is a date.
        let broken = text.replace("2030-01-01", "2030-13-01");
        assert!(import(&broken, format).is_err(), "{format:?}");
    }
    Ok(())
}

#[test]
fn sap_keeps_comparisons_as_fields() -> TestResult {
    let conditions = vec![
        Condition::AttributeEquals {
            key: "country".to_string(),
            value: "JP".to_string(),
        },
        Condition::Not(Box::new(Condition::attribute_equals("insured", "true"))),
        adult(),
    ];
    let mut own = statute("s", EffectType::Obligation, "pay");
    own.preconditions.clone_from(&conditions);
    let own = crate::probe::for_format(&own, LegalFormat::SapLegal);
    let (text, _) = export(&[own], LegalFormat::SapLegal)?;
    let (read, _) = import(&text, LegalFormat::SapLegal)?;
    assert_eq!(read[0].preconditions, conditions, "{text}");
    Ok(())
}

#[test]
fn docusign_names_other_recipients_only_when_there_are_some() -> TestResult {
    let envelope = |more: &str| {
        format!(
            r#"{{"envelopeId": "e", "status": "sent", "emailSubject": "s", "documents": [], "recipients": {{"signers": [
      {{"recipientId": "1", "email": "a@b.example", "name": "A", "routingOrder": "1", "status": "sent"}}]{more}}}}}"#
        )
    };
    let none = r#", "witnesses": [], "recipientCount": "1""#;
    let (_, report) = import(&envelope(none), LegalFormat::DocuSign)?;
    assert!(!notes(&report).contains("recipient"), "{report:?}");
    let some = r#", "witnesses": [{"name": "W"}, {"name": "V"}]"#;
    let (_, report) = import(&envelope(some), LegalFormat::DocuSign)?;
    let lost = report.unsupported_features.join("|");
    assert!(
        lost.contains("2 recipient(s) of the kind 'witnesses'"),
        "{lost}"
    );
    Ok(())
}

#[test]
fn an_xbrl_dimension_is_in_one_place() -> TestResult {
    let mut fact = statute("f", EffectType::Custom, "f");
    fact = crate::probe::for_format(&fact, LegalFormat::Xbrl);
    let member = r#"{"fx:Region": "fx:Asia"}"#;
    let parameters = &mut fact.effect.parameters;
    parameters.insert("namespaces".to_string(), r#"{"fx": "urn:fx"}"#.to_string());
    parameters.insert("scenario_dimensions".to_string(), member.to_string());
    let (text, _) = export(std::slice::from_ref(&fact), LegalFormat::Xbrl)?;
    assert!(text.contains("<xbrli:scenario>"), "{text}");
    let (read, _) = import(&text, LegalFormat::Xbrl)?;
    let back = read[0].effect.parameters.get("scenario_dimensions");
    assert!(back.is_some_and(|d| d.contains("fx:Asia")), "{read:?}");
    assert!(!read[0].effect.parameters.contains_key("dimensions"));
    fact.effect
        .parameters
        .insert("dimensions".to_string(), member.to_string());
    assert!(export(&[fact], LegalFormat::Xbrl).is_err());
    Ok(())
}

#[test]
fn quoted_text_is_read_as_it_was_written() {
    for text in [" a", "a  b", "a\nb", "5%", "\u{a0}x", "\"q\" \\ '", ""] {
        let condition = Condition::AttributeEquals {
            key: "key".to_string(),
            value: text.to_string(),
        };
        let written = condition_expr::write(&condition).map(|w| w.text);
        let read = written.as_deref().map(condition_expr::parse);
        assert!(
            matches!(&read, Ok(Ok(back)) if back.condition.as_ref() == Some(&condition)),
            "{text:?} {written:?}"
        );
    }
}

#[test]
fn a_salesforce_record_keeps_effect_and_conditions() -> TestResult {
    for kind in [
        EffectType::Obligation,
        EffectType::Grant,
        EffectType::Prohibition,
        EffectType::MonetaryTransfer,
        EffectType::StatusChange,
    ] {
        let own = statute("s", kind.clone(), "act").with_precondition(adult());
        let (text, _) = export(&[own], LegalFormat::SalesforceContract)?;
        let (read, _) = import(&text, LegalFormat::SalesforceContract)?;
        assert_eq!(read[0].effect.effect_type, kind, "{text}");
        assert_eq!(read[0].preconditions, [adult()], "{text}");
    }
    Ok(())
}

#[test]
fn templates_of_several_statutes_come_back() -> TestResult {
    let own = ["first duty", "second duty"].map(|id| {
        statute(id, EffectType::Obligation, "pay --- the fee").with_precondition(adult())
    });
    for format in [LegalFormat::OpenLaw, LegalFormat::ContractExpress] {
        let (text, _) = export(&own, format)?;
        let (read, _) = import(&text, format)?;
        assert_eq!(read.len(), 2, "{format:?} {text}");
        assert!(read.iter().all(|s| s.preconditions == [adult()]), "{text}");
    }
    Ok(())
}

#[test]
fn stipula_ids_survive_what_no_name_can_hold() -> TestResult {
    let own = ["tax-duty", "tax_duty", "1st"].map(|id| statute(id, EffectType::Obligation, "pay"));
    let (text, _) = export(&own, LegalFormat::Stipula)?;
    let (read, _) = import(&text, LegalFormat::Stipula)?;
    let ids: Vec<_> = read.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["tax-duty", "tax_duty", "1st"], "{text}");
    Ok(())
}

#[test]
fn validation_says_what_is_wrong() -> TestResult {
    let mut service = RestApiService::new();
    let mut ask = |source: &str, format| {
        service.handle_validate(ValidateRequest {
            source: source.to_string(),
            format,
        })
    };
    let answer = ask("nothing of that", LegalFormat::Solidity).map_err(|e| e.error)?;
    assert!(!answer.valid && answer.confidence == 0.0);
    assert!(!answer.warnings.is_empty());
    let answer = ask(
        "contract C { function pay() public { } }",
        LegalFormat::Solidity,
    )
    .map_err(|e| e.error)?;
    assert!(answer.valid, "{answer:?}");
    Ok(())
}

#[test]
fn conversion_ids_come_from_the_given_source() -> TestResult {
    let mut next = 0;
    let mut service = RestApiService::new().with_conversion_ids(move || {
        next += 1;
        format!("id-{next}")
    });
    for expected in ["id-1", "id-2"] {
        let answer = service
            .handle_convert(ConvertRequest {
                source: "RULE r WHEN age >= 18 THEN P MAY vote".to_string(),
                source_format: LegalFormat::L4,
                target_format: LegalFormat::Bpmn,
                options: ConversionOptions::default(),
            })
            .map_err(|e| e.error)?;
        assert_eq!(answer.conversion_id.as_deref(), Some(expected));
    }
    Ok(())
}

#[test]
fn an_archive_plan_depends_on_the_given_time() -> TestResult {
    use crate::future_proof::archive::ArchivalStrategy;
    use chrono::{TimeZone, Utc};
    let now = Utc
        .with_ymd_and_hms(2030, 1, 1, 0, 0, 0)
        .single()
        .ok_or("time")?;
    let own = [statute("s", EffectType::Grant, "x")];
    let strategy = ArchivalStrategy::default();
    let plan = strategy.plan_at(&own, now)?;
    assert_eq!(
        format!("{plan:?}"),
        format!("{:?}", strategy.plan_at(&own, now)?)
    );
    let late = strategy.plan_at(&own, chrono::DateTime::<Utc>::MAX_UTC);
    assert!(late.is_err());
    Ok(())
}

#[test]
fn saved_state_has_the_time_of_the_clock() -> TestResult {
    use crate::performance::PersistentCache;
    use crate::streaming_v2::ResumableJob;
    use chrono::{TimeZone, Utc};
    use legalis_core::clock::FixedClock;
    let at = Utc.timestamp_opt(1_234_567_890, 0).single().ok_or("time")?;
    let clock = std::sync::Arc::new(FixedClock::new(at));
    let dir = tempfile::tempdir()?;
    let cache =
        PersistentCache::with_disk_cache(8, dir.path().join("cache"))?.with_clock(clock.clone());
    let own = vec![statute("s", EffectType::Grant, "x")];
    let report = ConversionReport::new(LegalFormat::L4, LegalFormat::Legalis);
    cache.try_put("s", LegalFormat::L4, own, report)?;
    let mut job = ResumableJob::new("j".to_string(), dir.path().join("job")).with_clock(clock);
    let rule = dir.path().join("a.l4");
    std::fs::write(&rule, "RULE r WHEN age >= 18 THEN P MAY vote")?;
    job.process_files(
        &[rule],
        LegalFormat::L4,
        LegalFormat::Bpmn,
        dir.path().join("out"),
    )?;
    let mut saved = String::new();
    let mut open = vec![dir.path().to_path_buf()];
    while let Some(path) = open.pop() {
        if path.is_dir() {
            for entry in std::fs::read_dir(path)? {
                open.push(entry?.path());
            }
        } else {
            saved += &String::from_utf8_lossy(&std::fs::read(path)?);
        }
    }
    assert!(saved.matches("1234567890").count() >= 2, "{saved}");
    Ok(())
}
