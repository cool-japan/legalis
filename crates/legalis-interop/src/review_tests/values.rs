//! Values, dates, names and claims of the importers, exporters and utilities.

use super::*;
use crate::ai_converter::LossyConversionRecovery;
use crate::fidelity::FidelityAnalyzer;
use crate::rest_api::{RestApiService, ValidateRequest};
use crate::universal_format::{FormatNegotiator, UniversalLegalDocument};
use crate::{ConversionReport, FormatExporter, LegalFormat};
use legalis_core::{Condition, EffectType};

#[test]
fn a_xbrl_writer_refuses_markup_after_a_date() -> TestResult {
    let (mut statutes, _) = import(XBRL, LegalFormat::Xbrl)?;
    let evil = "2019-03-31</xbrli:instant><evil/><xbrli:instant>2019-03-31";
    statutes[0]
        .effect
        .parameters
        .insert("instant_date".into(), evil.into());
    if let Ok((text, _)) = export(&statutes, LegalFormat::Xbrl) {
        assert!(!text.contains("<evil/>"), "injected markup:\n{text}");
    }
    Ok(())
}

#[test]
fn a_xbrl_writer_refuses_garbage_after_a_date() -> TestResult {
    let (mut statutes, _) = import(XBRL, LegalFormat::Xbrl)?;
    statutes[0]
        .effect
        .parameters
        .insert("instant_date".into(), "2019-03-31 or so".into());
    assert!(export(&statutes, LegalFormat::Xbrl).is_err());
    Ok(())
}

#[test]
fn a_xbrl_reader_refuses_garbage_after_a_date() {
    let source = XBRL.replace("2019-03-31<", "2019-03-31garbage<");
    assert!(import(&source, LegalFormat::Xbrl).is_err());
}

#[test]
fn b_xbrl_a_period_does_not_end_before_it_starts() {
    let source = XBRL.replace(
        "<xbrli:instant>2019-03-31</xbrli:instant>",
        "<xbrli:startDate>2019-12-31</xbrli:startDate><xbrli:endDate>2019-01-01</xbrli:endDate>",
    );
    assert!(import(&source, LegalFormat::Xbrl).is_err());
}

#[test]
fn b_xbrl_two_units_with_one_id_are_refused() {
    let unit = r#"<xbrli:unit id="u"><xbrli:measure>iso4217:JPY</xbrli:measure></xbrli:unit>"#;
    let other = unit.replace("JPY", "USD");
    let source = XBRL.replace(unit, &format!("{unit}{other}"));
    let found = import(&source, LegalFormat::Xbrl);
    assert!(
        found.is_err(),
        "currency {:?}",
        found.map(|f| f.0[0].effect.parameters.get("currency").cloned())
    );
}

#[test]
fn b_xbrl_a_scenario_dimension_is_not_silently_a_segment() -> TestResult {
    let member = r#"<xbrldi:explicitMember dimension="ex:Axis">ex:Plan</xbrldi:explicitMember>"#;
    let source = XBRL.replace(
        "</xbrli:period>",
        &format!("</xbrli:period><xbrli:scenario>{member}</xbrli:scenario>"),
    );
    let (statutes, read) = import(&source, LegalFormat::Xbrl)?;
    let (text, written) = export(&statutes, LegalFormat::Xbrl)?;
    let said = format!("{} {}", notes(&read), notes(&written));
    assert!(
        text.contains("scenario>") || said.contains("scenario"),
        "{said}\n{text}"
    );
    Ok(())
}

#[test]
fn e_a_direct_confidence_is_that_of_the_conversion() -> TestResult {
    // DocuSign keeps no condition, SAP needs six fields the other has not.
    let result = FormatNegotiator::new().negotiate(LegalFormat::DocuSign, LegalFormat::Basel3);
    let other = FormatNegotiator::new().negotiate(LegalFormat::CommonForm, LegalFormat::PdfLegal);
    let third = FormatNegotiator::new().negotiate(LegalFormat::AkomaNtoso, LegalFormat::RegML);
    let all = [result.confidence, other.confidence, third.confidence];
    assert!(
        all.iter().any(|c| (c - 0.85).abs() > 1e-9),
        "three unlike pairs, one number: {all:?}; {}",
        result.reasoning
    );
    Ok(())
}

#[test]
fn f_a_revocation_is_not_labelled_a_grant() -> TestResult {
    let mut labels = Vec::new();
    for kind in [
        EffectType::Revoke,
        EffectType::MonetaryTransfer,
        EffectType::StatusChange,
        EffectType::Custom,
    ] {
        let text = UniversalLegalDocument::from_statute(
            &statute("s", kind.clone(), "x"),
            LegalFormat::Legalis,
        )
        .to_json()?;
        let value: serde_json::Value = serde_json::from_str(&text)?;
        let label = value["provisions"][0]["provision_type"].to_string();
        if label.to_lowercase().contains("grant") {
            labels.push(format!("{kind:?} -> {label}"));
        }
    }
    assert!(labels.is_empty(), "{labels:?}");
    Ok(())
}

#[test]
fn g_a_second_effect_of_a_ulf_provision_is_not_dropped_silently() -> TestResult {
    let text = UniversalLegalDocument::from_statute(
        &statute("s", EffectType::Grant, "may enter"),
        LegalFormat::Legalis,
    )
    .to_json()?;
    let mut value: serde_json::Value = serde_json::from_str(&text)?;
    let mut second = value["provisions"][0]["effects"][0].clone();
    second["description"] = "must pay the fee".into();
    value["provisions"][0]["effects"]
        .as_array_mut()
        .ok_or("no list")?
        .push(second);
    let doc = UniversalLegalDocument::from_json(&value.to_string())?;
    if let Ok(statutes) = doc.to_statutes() {
        assert!(
            format!("{statutes:?}").contains("must pay the fee"),
            "{statutes:?}"
        );
    }
    Ok(())
}

#[test]
fn h_some_conversion_is_not_recommended() {
    let analyzer = FidelityAnalyzer::new();
    let formats = [
        LegalFormat::Catala,
        LegalFormat::Stipula,
        LegalFormat::L4,
        LegalFormat::AkomaNtoso,
        LegalFormat::LegalRuleML,
        LegalFormat::DocuSign,
        LegalFormat::Basel3,
        LegalFormat::Xbrl,
        LegalFormat::MiFID2,
        LegalFormat::Solidity,
        LegalFormat::PdfLegal,
        LegalFormat::LegalCite,
    ];
    let refused = formats
        .iter()
        .flat_map(|a| formats.iter().map(move |b| (*a, *b)))
        .filter(|(a, b)| !analyzer.is_conversion_recommended(*a, *b))
        .count();
    assert!(
        refused > 0,
        "all {} pairs are recommended",
        formats.len() * formats.len()
    );
}

#[test]
fn i_a_date_of_one_statute_is_not_given_to_another() -> TestResult {
    let source = "Article 1\neffective_date: 2020-01-01\nA person must register.\n\nArticle 2\nA person must pay.";
    let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Legalis);
    report.source_format = None;
    report.add_warning("something was lost");
    let lossy = [
        statute("article-1", EffectType::Obligation, "register"),
        statute("article-2", EffectType::Obligation, "pay"),
    ];
    let recovered = LossyConversionRecovery::new().recover(&lossy, &report, source)?;
    assert_eq!(
        recovered
            .get(1)
            .and_then(|s| s.temporal_validity.effective_date),
        None,
        "article 2 names no date"
    );
    Ok(())
}

#[test]
fn k_garbage_is_not_a_valid_document() {
    let mut wrong = Vec::new();
    for format in crate::LegalConverter::new().supported_imports() {
        for source in ["", "%%% lorem ipsum \u{1F600} 12"] {
            let request = ValidateRequest {
                source: source.into(),
                format,
            };
            if let Ok(answer) = RestApiService::new().handle_validate(request)
                && answer.valid
            {
                wrong.push(format!(
                    "{format:?}({source:.3?}) statutes={} confidence={}",
                    answer.statutes_count, answer.confidence
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} are called valid:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

const STIPULA: &str = "agreement Lease(Lender, Borrower) {\n  @Inactive Lender : offer(x) {\n    x -> fee\n  } => @Proposal\n  must age >= 18\n}\n";

#[test]
fn l_no_transition_is_called_converted_when_none_is() -> TestResult {
    let (statutes, report) = import(STIPULA, LegalFormat::Stipula)?;
    let said = notes(&report);
    let claims = said.contains("Converted 1 state transition");
    let there = format!("{statutes:?}").contains("fee");
    assert!(!claims || there, "claimed: {said}\nstatutes: {statutes:?}");
    Ok(())
}

fn sap(condition: &str) -> String {
    format!(
        r#"{{"metadata": {{"document_id": "D", "title": "T", "document_type": "contract", "legal_entity": "E", "jurisdiction": "DE", "status": "active"}},
      "obligations": [{{"obligation_id": "o", "title": "t", "obligation_type": "payment", "description": "d", "trigger_conditions": [{condition}],
      "responsible_party": "p", "custom_attributes": {{}}}}], "clauses": []}}"#
    )
}

#[test]
fn m_a_sap_flag_keeps_its_polarity() -> TestResult {
    let mut texts = Vec::new();
    for (operator, value) in [
        ("equals", "true"),
        ("not_equals", "true"),
        ("equals", "1"),
        ("equals", "yes"),
    ] {
        let c = format!(
            r#"{{"field": "insured", "operator": "{operator}", "value": "{value}", "data_type": "boolean", "description": "insured?"}}"#
        );
        let (statutes, report) = import(&sap(&c), LegalFormat::SapLegal)?;
        texts.push((format!("{:?}", statutes[0].preconditions), notes(&report)));
    }
    assert_ne!(
        texts[0].0, texts[1].0,
        "equals and not_equals say the same: {texts:?}"
    );
    assert!(
        !texts[2].0.contains("false") && !texts[3].0.contains("false"),
        "1 and yes became false: {texts:?}"
    );
    Ok(())
}

#[test]
fn m_the_age_of_an_account_is_not_the_age_of_a_person() -> TestResult {
    let c = r#"{"field": "account_age", "operator": "greater_than", "value": "30", "data_type": "number", "description": "d"}"#;
    let (statutes, report) = import(&sap(c), LegalFormat::SapLegal)?;
    assert!(
        !matches!(statutes[0].preconditions[0], Condition::Age { .. }),
        "{:?} {}",
        statutes[0].preconditions,
        notes(&report)
    );
    Ok(())
}

#[test]
fn m_a_sap_text_condition_keeps_its_value() -> TestResult {
    let c = r#"{"field": "country", "operator": "equals", "value": "JP", "data_type": "string", "description": "Country check"}"#;
    let (statutes, report) = import(&sap(c), LegalFormat::SapLegal)?;
    let all = format!("{:?} {}", statutes[0].preconditions, notes(&report));
    assert!(
        all.contains("JP"),
        "the value is gone without a word: {all}"
    );
    Ok(())
}

#[test]
fn n_the_effective_date_of_a_regulation_is_that_of_its_statutes() -> TestResult {
    let finreg = r#"{"metadata": {"id": "d", "title": "t", "framework": "f", "jurisdiction": "EU", "version": "1", "effective_date": "2030-01-01"},
      "requirements": [{"id": "a", "title": "T", "requirement_type": "reporting", "conditions": [], "obligation": "report", "thresholds": {}, "penalties": []}]}"#;
    let (statutes, report) = import(finreg, LegalFormat::FinReg)?;
    let date = statutes[0]
        .temporal_validity
        .effective_date
        .map(|d| d.to_string());
    assert!(
        date.as_deref() == Some("2030-01-01") || notes(&report).contains("effective"),
        "{date:?} {}",
        notes(&report)
    );
    Ok(())
}

#[test]
fn p_a_recipient_that_is_not_imported_is_named() -> TestResult {
    let source = r#"{"envelopeId": "e", "status": "sent", "emailSubject": "s", "documents": [], "recipients": {"signers": [
      {"recipientId": "1", "email": "a@b.example", "name": "A", "routingOrder": "1", "status": "sent"}],
      "certifiedDeliveries": [{"recipientId": "2", "email": "notary@c.example", "name": "Notary", "routingOrder": "2"}]}}"#;
    let (statutes, report) = import(source, LegalFormat::DocuSign)?;
    let all = format!("{statutes:?} {}", notes(&report));
    assert!(
        all.contains("otary") || all.contains("certifiedDeliveries"),
        "{all}"
    );
    Ok(())
}

#[test]
fn r_solidity_a_guard_is_exported_as_valid_solidity() -> TestResult {
    let source = "pragma solidity ^0.8.0;\ncontract Pay {\n function send(uint256 amount) internal {\n  require(amount > 0);\n }\n}";
    let (statutes, _) = import(source, LegalFormat::Solidity)?;
    let (text, report) = export(&statutes, LegalFormat::Solidity)?;
    let header = text
        .lines()
        .find(|l| l.contains("function send"))
        .ok_or("no function")?
        .to_string();
    // A modifier is a name, with arguments perhaps: `amount > 0` is none.
    assert!(
        !header.contains("amount > 0 {"),
        "{header}\n{}",
        notes(&report)
    );
    Ok(())
}

#[test]
fn r_solidity_an_internal_function_does_not_become_public() -> TestResult {
    let source = "contract Pay {\n function send() internal {\n }\n}";
    let (statutes, _) = import(source, LegalFormat::Solidity)?;
    let (text, report) = export(&statutes, LegalFormat::Solidity)?;
    assert!(
        !text.contains("function send() public"),
        "{text}\n{}",
        notes(&report)
    );
    Ok(())
}

#[test]
fn r_code_exporters_a_description_does_not_leave_its_comment() {
    let mut out = Vec::new();
    for format in [
        LegalFormat::Solidity,
        LegalFormat::Vyper,
        LegalFormat::Cadence,
        LegalFormat::Move,
        LegalFormat::Stipula,
        LegalFormat::Catala,
    ] {
        let s = statute("s", EffectType::Grant, "harmless\nINJECTED");
        if let Ok((text, _)) = export(&[s], format)
            && text.lines().any(|l| l.trim_start().starts_with("INJECTED"))
        {
            out.push(format!("{format:?}"));
        }
    }
    assert!(out.is_empty(), "text becomes code in {out:?}");
}

#[test]
fn r_can_represent_names_a_condition_that_the_export_drops() {
    let s = statute("s", EffectType::Obligation, "pay").with_precondition(adult());
    let solidity = crate::solidity::SolidityExporter::new();
    let vyper = crate::vyper::VyperExporter::new();
    let cadence = crate::cadence::CadenceExporter::new();
    let mv = crate::move_lang::MoveExporter::new();
    let exporters: [&dyn FormatExporter; 4] = [&solidity, &vyper, &cadence, &mv];
    let mut silent = Vec::new();
    for e in exporters {
        let text = e
            .export(std::slice::from_ref(&s))
            .map(|r| r.0)
            .unwrap_or_default();
        if !text.contains("18") && e.can_represent(&s).is_empty() {
            silent.push(format!("{:?}", e.format()));
        }
    }
    assert!(
        silent.is_empty(),
        "'can represent' a statute whose condition is not written: {silent:?}"
    );
}

#[test]
fn s_a_lossless_report_is_true() {
    // A bare statute of every effect type with one parameter.
    let mut lies = Vec::new();
    for format in crate::LegalConverter::new().supported_exports() {
        for kind in [
            EffectType::Grant,
            EffectType::Obligation,
            EffectType::Prohibition,
            EffectType::Revoke,
            EffectType::MonetaryTransfer,
        ] {
            let mut s = statute("s", kind.clone(), "pay the fee");
            s.effect.parameters.insert("amount".into(), "7319".into());
            let Ok((text, report)) = export(&[s], format) else {
                continue;
            };
            if !report.is_lossless() {
                continue;
            }
            let back = import(&text, format).map(|r| r.0).unwrap_or_default();
            let kept = back.first().is_some_and(|b| b.effect.effect_type == kind);
            if !kept || !text.contains("7319") {
                lies.push(format!(
                    "{format:?} {kind:?}: type back {:?}, parameter written {}",
                    back.first().map(|b| b.effect.effect_type.clone()),
                    text.contains("7319")
                ));
            }
        }
    }
    assert!(
        lies.is_empty(),
        "{} 'lossless' exports lose something:\n{}",
        lies.len(),
        lies.join("\n")
    );
}

#[test]
fn t_sbvr_a_leading_condition_is_not_lost() -> TestResult {
    let (statutes, report) = import(
        "If the age is at least 18, it is obligatory that the person registers.",
        LegalFormat::Sbvr,
    )?;
    let said = format!("{:?}", statutes[0].preconditions);
    assert!(
        !statutes[0].preconditions.is_empty(),
        "an unconditional duty: {said} {}",
        notes(&report)
    );
    Ok(())
}

fn mifid(instrument: &str, date: &str) -> String {
    format!(
        r#"{{"metadata": {{"report_id": "r", "entity_lei": "5493001KJTIIGC8Y1R12", "period": "2024", "submission_date": "{date}", "competent_authority": "FCA"}},
      "transactions": [{{"transaction_id": "t", "trading_datetime": "2024-01-01T00:00:00Z", "instrument_id": "{instrument}", "buy_sell": "BUY", "quantity": 1, "price": 1.5, "venue": "XLON", "client_lei": null, "additional_fields": {{}}}}], "best_execution": []}}"#
    )
}

#[test]
fn d_a_mifid_report_with_wrong_check_digit_or_date_is_not_written() -> TestResult {
    let mut accepted = Vec::new();
    for (isin, date) in [("US0378331006", "2024-01-02"), ("US0378331005", "soon")] {
        let Ok((statutes, _)) = import(&mifid(isin, date), LegalFormat::MiFID2) else {
            continue;
        };
        if export(&statutes, LegalFormat::MiFID2).is_ok() {
            accepted.push((isin, date));
        }
    }
    assert!(accepted.is_empty(), "{accepted:?}");
    Ok(())
}

#[test]
fn d_an_auth_016_report_needs_a_genuine_isin() -> TestResult {
    let mut s = statute("a", EffectType::Obligation, "report");
    for (name, value) in [
        ("transaction_id", "T1"),
        ("entity_lei", "5493001KJTIIGC8Y1R12"),
        ("submitting_lei", "5493001KJTIIGC8Y1R12"),
        ("investment_firm", "true"),
        ("buyer_id", "5493001KJTIIGC8Y1R12"),
        ("seller_id", "INTC"),
        ("transmission", "false"),
        ("trading_datetime", "2024-03-01T10:00:00+01:00"),
        ("trading_capacity", "DEAL"),
        ("quantity", "100"),
        ("price", "12.5"),
        ("price_currency", "USD"),
        ("venue", "XLON"),
        ("instrument_id", "US0378331005"),
        ("executing_person", "client"),
        ("securities_financing", "false"),
    ] {
        s.effect.parameters.insert(name.into(), value.into());
    }
    let exporter = crate::mifid2::MiFID2Exporter::new();
    assert!(
        exporter.export_auth016(std::slice::from_ref(&s)).is_ok(),
        "the genuine ISIN"
    );
    s.effect
        .parameters
        .insert("instrument_id".into(), "US0378331006".into());
    assert!(
        exporter.export_auth016(&[s]).is_err(),
        "Luhn check digit 6 instead of 5"
    );
    Ok(())
}

#[test]
fn e_a_conversion_that_fails_has_no_direct_confidence_of_85_percent() {
    let mut converter = crate::LegalConverter::new();
    let source = r#"{"envelopeId": "e", "status": "sent", "emailSubject": "s", "documents": [], "recipients": {"signers": [
      {"recipientId": "1", "email": "a@b.example", "name": "A", "routingOrder": "1", "status": "sent"}]}}"#;
    let done = converter.convert(source, LegalFormat::DocuSign, LegalFormat::Basel3);
    let promise = FormatNegotiator::new().negotiate(LegalFormat::DocuSign, LegalFormat::Basel3);
    assert!(
        done.is_ok() || promise.confidence < 0.5,
        "{:?} although: {} ({})",
        done.err(),
        promise.reasoning,
        promise.confidence
    );
}

#[test]
fn s_a_prohibition_is_not_exported_as_a_permission_without_a_word() -> TestResult {
    let s = statute("s", EffectType::Prohibition, "sublet the flat");
    let mut lies = Vec::new();
    for format in crate::LegalConverter::new().supported_exports() {
        let Ok((text, report)) = export(std::slice::from_ref(&s), format) else {
            continue;
        };
        if let Ok((back, read)) = import(&text, format)
            && back
                .first()
                .is_some_and(|b| b.effect.effect_type == EffectType::Grant)
            && report.is_lossless()
        {
            lies.push(format!(
                "{format:?} (import lossless: {})",
                read.is_lossless()
            ));
        }
    }
    assert!(lies.is_empty(), "{lies:?}");
    Ok(())
}
