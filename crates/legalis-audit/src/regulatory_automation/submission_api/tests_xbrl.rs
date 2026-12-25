//! XBRL instances: written, read back, validated against the bundled
//! taxonomy, and refused when they break a rule.

use super::xbrl::*;
use super::*;
use proptest::prelude::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn report() -> ComplianceReport {
    ComplianceReport {
        total_decisions: 100,
        automatic_decisions: 80,
        discretionary_decisions: 15,
        human_overrides: 5,
        integrity_verified: false,
        generated_at: chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 24, 9, 0, 0)
            .single()
            .unwrap_or_default(),
    }
}

fn instance() -> AuditResult<String> {
    write_instance(&report(), &XbrlEntity::sec_cik("320193")?)
}

#[test]
fn the_instance_reads_back_with_every_fact() -> TestResult {
    let xml = instance()?;
    let facts = validate_instance(&xml)?;
    assert_eq!(facts.entity.scheme(), SEC_CIK_SCHEME);
    assert_eq!(facts.entity.identifier(), "0000320193");
    assert_eq!(facts.instant, "2026-12-24T09:00:00Z");
    let expected = [
        ("TotalDecisions", "100"),
        ("AutomaticDecisions", "80"),
        ("DiscretionaryDecisions", "15"),
        ("HumanOverrides", "5"),
        ("IntegrityVerified", "false"),
    ];
    assert_eq!(facts.facts.len(), expected.len());
    for (concept, value) in expected {
        assert_eq!(
            facts.facts.get(concept).map(String::as_str),
            Some(value),
            "{concept}"
        );
    }
    // Every namespace the instance uses is declared on the root.
    for ns in [
        XBRLI_NAMESPACE,
        LINK_NAMESPACE,
        XLINK_NAMESPACE,
        TAXONOMY_NAMESPACE,
    ] {
        assert!(xml.contains(&format!("\"{ns}\"")), "{ns}");
    }
    assert!(xml.contains(TAXONOMY_FILE_NAME));
    assert!(!xml.contains("0000000000"));
    Ok(())
}

#[test]
fn submissions_take_the_entity_from_metadata() -> TestResult {
    let mut api = SubmissionApi::new();
    let lei = HashMap::from([("lei".to_string(), "5493001KJTIIGC8Y1R12".to_string())]);
    let id = api.create_submission_with_metadata(
        "MiFID".into(),
        &[],
        &report(),
        SubmissionFormat::Xbrl,
        lei,
    )?;
    let content = &api.get_submission(id).ok_or("submission")?.content;
    let facts = validate_instance(content)?;
    assert_eq!(facts.entity.scheme(), LEI_SCHEME);
    assert_eq!(facts.entity.identifier(), "5493001KJTIIGC8Y1R12");

    let custom = HashMap::from([
        (
            "entity_scheme".to_string(),
            "urn:example:registry".to_string(),
        ),
        (
            "entity_identifier".to_string(),
            "A&B <Holdings>".to_string(),
        ),
    ]);
    let id = api.create_submission_with_metadata(
        "Local".into(),
        &[],
        &report(),
        SubmissionFormat::Xbrl,
        custom,
    )?;
    let content = &api.get_submission(id).ok_or("submission")?.content;
    assert!(content.contains("A&amp;B &lt;Holdings&gt;"));
    assert_eq!(
        validate_instance(content)?.entity.identifier(),
        "A&B <Holdings>"
    );
    Ok(())
}

#[test]
fn entity_identifiers_are_checked() {
    assert!(XbrlEntity::sec_cik("").is_err());
    assert!(XbrlEntity::sec_cik("12345678901").is_err());
    assert!(XbrlEntity::sec_cik("12a").is_err());
    // ISO 7064 MOD 97-10 check digits (verified independently).
    assert!(XbrlEntity::lei("529900T8BM49AURSDO55").is_ok());
    assert!(XbrlEntity::lei("529900T8BM49AURSDO56").is_err());
    assert!(XbrlEntity::lei("5493001KJTIIGC8Y1R1").is_err());
    assert!(XbrlEntity::new("ftp://x", "1").is_err());
    assert!(XbrlEntity::new("urn:x", " padded").is_err());
    assert!(XbrlEntity::new("urn:x", "").is_err());
    assert!(XbrlEntity::from_metadata(&HashMap::new()).is_err());
}

/// The instance with `from` replaced by `to` (once).
fn edited(xml: &str, from: &str, to: &str) -> String {
    assert!(xml.contains(from), "{from}");
    xml.replacen(from, to, 1)
}

#[test]
fn instances_that_break_a_rule_are_refused() -> TestResult {
    let xml = instance()?;
    let broken = [
        // A numeric fact without decimals.
        edited(&xml, " decimals=\"INF\">100<", ">100<"),
        // Both decimals and precision.
        edited(
            &xml,
            "decimals=\"INF\">100<",
            "decimals=\"INF\" precision=\"3\">100<",
        ),
        // A unit on a boolean fact.
        edited(
            &xml,
            "<lgl:IntegrityVerified contextRef=\"report\">",
            "<lgl:IntegrityVerified contextRef=\"report\" unitRef=\"decisions\">",
        ),
        // A boolean that is not one.
        edited(&xml, ">false<", ">no<"),
        // A negative count.
        edited(&xml, ">80<", ">-80<"),
        // An undeclared concept.
        edited(&xml, "lgl:HumanOverrides", "lgl:HumanOverridez").replacen(
            "lgl:HumanOverrides",
            "lgl:HumanOverridez",
            1,
        ),
        // An unknown context.
        edited(
            &xml,
            "contextRef=\"report\" unitRef",
            "contextRef=\"other\" unitRef",
        ),
        // An unknown unit.
        edited(
            &xml,
            "unitRef=\"decisions\" decimals=\"INF\">15",
            "unitRef=\"shares\" decimals=\"INF\">15",
        ),
        // No schema reference.
        edited(
            &xml,
            "<link:schemaRef xlink:type=\"simple\" xlink:href=\"legalis-audit-2026-12.xsd\"/>",
            "",
        ),
        // Another taxonomy.
        edited(&xml, "legalis-audit-2026-12.xsd", "us-gaap-2026.xsd"),
        // An undeclared prefix.
        edited(&xml, " xmlns:lgl=", " xmlns:other="),
        // A duration context for instant concepts.
        edited(
            &xml,
            "<xbrli:instant>2026-12-24T09:00:00Z</xbrli:instant>",
            "<xbrli:startDate>2026-01-01</xbrli:startDate><xbrli:endDate>2026-12-24</xbrli:endDate>",
        ),
        // A malformed instant.
        edited(&xml, "2026-12-24T09:00:00Z", "yesterday"),
        // A duplicated fact.
        edited(
            &xml,
            "</xbrli:xbrl>",
            "<lgl:HumanOverrides contextRef=\"report\" unitRef=\"decisions\" decimals=\"INF\">6</lgl:HumanOverrides></xbrli:xbrl>",
        ),
        // A foreign element.
        edited(&xml, "</xbrli:xbrl>", "<note>hi</note></xbrli:xbrl>"),
        // A document type declaration.
        edited(
            &xml,
            "<xbrli:xbrl",
            "<!DOCTYPE x [<!ENTITY a \"b\">]><xbrli:xbrl",
        ),
        // An entity without a scheme.
        edited(&xml, " scheme=\"http://www.sec.gov/CIK\"", ""),
    ];
    for (i, doc) in broken.iter().enumerate() {
        assert!(
            validate_instance(doc).is_err(),
            "case {i} was accepted:\n{doc}"
        );
    }
    assert!(validate_instance("").is_err());
    assert!(validate_instance(&"<a>".repeat(100)).is_err());
    assert!(validate_instance(&" ".repeat(MAX_INSTANCE_BYTES + 1)).is_err());
    Ok(())
}

#[test]
fn the_bundled_taxonomy_declares_the_written_concepts() -> TestResult {
    for concept in [
        "TotalDecisions",
        "AutomaticDecisions",
        "DiscretionaryDecisions",
        "HumanOverrides",
        "IntegrityVerified",
    ] {
        assert!(
            TAXONOMY_XSD.contains(&format!("name=\"{concept}\"")),
            "{concept}"
        );
    }
    assert!(TAXONOMY_XSD.contains(&format!("targetNamespace=\"{TAXONOMY_NAMESPACE}\"")));
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Mutated valid instances never panic the validator.
    #[test]
    fn mutated_instances_never_panic(
        edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..8)
    ) {
        let mut bytes = instance().map_err(|e| TestCaseError::fail(e.to_string()))?.into_bytes();
        for (at, byte, kind) in edits {
            if bytes.is_empty() {
                break;
            }
            let i = at.index(bytes.len());
            match kind {
                0 => bytes[i] = byte,
                1 => bytes.insert(i, byte),
                _ => {
                    bytes.remove(i);
                }
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let _ = validate_instance(&text);
    }
}
