//! Findings of the two reviews of 0.1.7. Every test here uses the API of
//! 0.1.6 and failed on the code as it was reviewed.

use chrono::{DateTime, Duration, TimeZone, Utc};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
use legalis_diff::analysis::*;
use legalis_diff::governance::audit_log::{
    AuditEvent, AuditOutcome, AuditQuery, EnterpriseAuditLog, RetentionPolicy,
};
use legalis_diff::governance::compliance_report::*;
use legalis_diff::governance::directory::{
    DirectoryEntry, DirectoryService, InMemoryDirectory, LdapFilter, SearchScope,
};
use legalis_diff::governance::rbac::{RbacEngine, RequestContext, Role};
use legalis_diff::semantic::{BreakingType, analyze_semantic_diff};
use legalis_diff::{ChangeTarget, Severity, StatuteDiff, diff};
use serde_json::{Value, json};

fn law() -> Statute {
    titled("Law")
}

fn titled(title: &str) -> Statute {
    Statute::new("law", title, Effect::new(EffectType::Grant, "Benefit"))
}

fn with(conditions: &[Condition]) -> Statute {
    let mut statute = law();
    statute.preconditions = conditions.to_vec();
    statute
}

fn age(operator: ComparisonOp, value: u32) -> Condition {
    Condition::Age { operator, value }
}

fn income(operator: ComparisonOp, value: u64) -> Condition {
    Condition::Income { operator, value }
}

fn has(key: &str) -> Condition {
    Condition::HasAttribute { key: key.into() }
}

fn changes(old: &Statute, new: &Statute) -> StatuteDiff {
    diff(old, new).expect("same id")
}

/// A statute whose effect has many parameters. Their order in memory differs
/// from one call to the next.
fn with_parameters(amount: &str) -> Statute {
    let mut statute = law();
    for i in 0..10 {
        let name = format!("p{i}");
        statute.effect.parameters.insert(name, "x".into());
    }
    statute
        .effect
        .parameters
        .insert("amount".into(), amount.into());
    statute
}

fn at(day: i64) -> DateTime<Utc> {
    let first = Utc.with_ymd_and_hms(2025, 1, 1, 0, 0, 0).single();
    first.expect("a date") + Duration::days(day)
}

mod wildcards {
    use super::*;

    #[test]
    fn a_deny_rule_is_not_escaped_with_an_asterisk() {
        let mut rbac = RbacEngine::new();
        rbac.add_role(Role::new("r").allow("*", "*").deny("*", "secret:*"));
        rbac.assign_role("eve", "r");
        let ctx = RequestContext::new("eve");
        for resource in ["secret:plan", "secret:*", "secret:*plan", "secret:**"] {
            assert!(!rbac.is_allowed(&ctx, "read", resource), "{resource}");
        }
        assert!(rbac.is_allowed(&ctx, "read", "public:*plan"));
    }

    #[test]
    fn an_audit_query_finds_a_resource_with_an_asterisk() {
        let mut log = EnterpriseAuditLog::new();
        let event = AuditEvent::new("eve", "read", "secret:*plan", AuditOutcome::Failure);
        log.append_at(event, at(0));
        let found = log.query(&AuditQuery::new().resource("secret:*"));
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn a_substring_filter_finds_a_value_with_an_asterisk() {
        let entry = DirectoryEntry::new("uid=x,dc=e").with_attr("uid", "*abc");
        let filter = LdapFilter::parse("(uid=*c)").expect("filter");
        assert!(filter.matches(&entry));
    }
}

mod approval {
    use legalis_diff::collaborative::{ApprovalStatus, ApprovalWorkflow, Vote, VoteType};

    #[test]
    fn nobody_approves_where_nobody_has_to() {
        for vote in [
            VoteType::Reject,
            VoteType::RequestChanges,
            VoteType::Abstain,
            VoteType::Approve,
        ] {
            let mut workflow = ApprovalWorkflow::new("law", vec![]);
            workflow.add_vote(Vote::new("stranger", vote));
            assert_eq!(workflow.status, ApprovalStatus::Pending, "{vote:?}");
            assert!(workflow.completed_at.is_none());
        }
    }
}

mod analysis_results {
    use super::*;
    use ComparisonOp::*;

    #[test]
    fn no_deadline_is_invented() {
        let mut new = with(&[age(GreaterOrEqual, 18)]);
        new.title = "Other".into();
        let found = analyze_regulatory_compliance(&changes(&law(), &new)).impacts;
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|impact| impact.deadline_days.is_none()));
    }

    #[test]
    fn no_working_hours_are_invented() {
        let effort = estimate_migration_effort(&changes(&law(), &titled("Other")));
        assert!(effort.estimated_hours.is_nan());
        let nothing = estimate_migration_effort(&changes(&law(), &law()));
        assert_eq!(nothing.estimated_hours, 0.0);
    }

    #[test]
    fn equivalence_at_the_ends_of_the_number_range() {
        for (a, b) in [
            (age(GreaterOrEqual, 0), age(GreaterThan, u32::MAX)),
            (age(LessOrEqual, u32::MAX), age(LessThan, 0)),
            (income(GreaterOrEqual, 0), income(GreaterThan, u64::MAX)),
            (income(LessOrEqual, u64::MAX), income(LessThan, 0)),
        ] {
            for (a, b) in [(&a, &b), (&b, &a)] {
                let found = detect_equivalent_conditions(a, b);
                assert_eq!(found, EquivalenceResult::NotEquivalent, "{a:?} {b:?}");
            }
        }
        let last = detect_equivalent_conditions(
            &age(GreaterOrEqual, u32::MAX),
            &age(GreaterThan, u32::MAX - 1),
        );
        assert_eq!(last, EquivalenceResult::Equivalent);
    }

    #[test]
    fn a_bound_is_compared_in_its_own_direction() {
        use ConditionComparison::{Equivalent, Relaxed, Tightened};
        for (old, new, expected) in [
            (age(LessThan, 25), age(LessThan, 30), Relaxed),
            (age(LessOrEqual, 65), age(LessOrEqual, 30), Tightened),
            (
                income(GreaterThan, 100),
                income(GreaterThan, 200),
                Tightened,
            ),
            (
                income(GreaterOrEqual, 100),
                income(GreaterOrEqual, 0),
                Relaxed,
            ),
            (
                income(LessOrEqual, 100),
                income(LessOrEqual, u64::MAX),
                Relaxed,
            ),
            (
                income(LessOrEqual, u64::MAX),
                income(LessOrEqual, u64::MAX - 1),
                Tightened,
            ),
            (
                age(GreaterOrEqual, 0),
                age(GreaterOrEqual, u32::MAX),
                Tightened,
            ),
            (age(GreaterOrEqual, 18), age(GreaterThan, 17), Equivalent),
            (has("citizen"), has("citizen"), Equivalent),
        ] {
            assert_eq!(compare_conditions(&old, &new), expected, "{old:?} {new:?}");
        }
        let turned = compare_conditions(&age(LessThan, 25), &age(GreaterThan, 25));
        assert_eq!(turned, ConditionComparison::Different);
    }

    #[test]
    fn the_scope_is_decided_by_who_is_covered() {
        use EffectScopeChange::{Changed, Expanded, Narrowed, Unchanged};
        let adult = age(GreaterOrEqual, 18);
        let poor = |limit| income(LessOrEqual, limit);
        let mut excluding = with(std::slice::from_ref(&adult));
        excluding
            .exceptions
            .push(StatuteException::new("e", "", age(GreaterThan, 65)));
        let text = |text: &str| Condition::Custom {
            description: text.into(),
        };
        for (old, new, expected) in [
            // One condition fewer, but almost everybody is shut out.
            (
                with(&[adult.clone(), has("citizen")]),
                with(&[age(GreaterOrEqual, 90)]),
                Changed,
            ),
            (
                with(&[adult.clone(), poor(100)]),
                with(&[poor(50), adult.clone()]),
                Narrowed,
            ),
            (
                with(&[adult.clone(), poor(100)]),
                with(&[poor(100), adult.clone()]),
                Unchanged,
            ),
            // One more condition that everybody already met.
            (
                with(std::slice::from_ref(&adult)),
                with(&[adult.clone(), age(GreaterOrEqual, 16)]),
                Unchanged,
            ),
            (
                with(&[adult.clone(), poor(100)]),
                with(&[age(GreaterOrEqual, 16), poor(50)]),
                Changed,
            ),
            (with(std::slice::from_ref(&adult)), excluding, Narrowed),
            // Free texts: what they say is not known.
            (law(), with(&[text("resident")]), Narrowed),
            (with(&[text("resident")]), law(), Expanded),
            (with(&[text("a")]), with(&[text("b")]), Changed),
        ] {
            let found = analyze_effect_scope_change(&old, &new);
            assert_eq!(found, expected, "{old:?} {new:?}");
        }
    }
}

mod posture {
    use super::*;

    #[test]
    fn a_flag_does_not_fulfil_a_control_that_asks_for_more() {
        let all = SecurityPosture {
            access_control: true,
            audit_logging: true,
            audit_integrity_verified: true,
            encryption_in_transit: true,
            encryption_at_rest: true,
            data_retention_policy: true,
            data_access_supported: true,
            data_erasure_supported: true,
            breach_notification: true,
            change_management: true,
        };
        for (framework, controls) in [
            (ComplianceFramework::Gdpr, &["Art30", "Art32", "Art33"][..]),
            (ComplianceFramework::Soc2, &["A1.2"]),
            (ComplianceFramework::Hipaa, &["164.312(a)", "164.312(c)"]),
        ] {
            for control in controls {
                let mut a = ComplianceAssessment::new(framework.clone());
                a.assess_from_posture(&all);
                let found = a.status_of(control);
                assert_eq!(found, ControlStatus::PartiallyCompliant, "{control}");
                let mut none = ComplianceAssessment::new(framework.clone());
                none.assess_from_posture(&SecurityPosture::default());
                assert_eq!(none.status_of(control), ControlStatus::NonCompliant);
            }
        }
    }
}

mod meaning {
    use super::*;

    fn excepted(condition: Condition) -> Statute {
        let mut statute = law();
        statute
            .exceptions
            .push(StatuteException::new("e1", "text", condition));
        statute
    }

    #[test]
    fn an_exception_that_shuts_people_out_is_breaking() {
        let minors = |limit| excepted(age(ComparisonOp::LessThan, limit));
        for (old, new) in [(law(), minors(18)), (minors(18), minors(21))] {
            let found = analyze_semantic_diff(&changes(&old, &new));
            let breaking = found.breaking_classification;
            assert!(breaking.is_breaking);
            assert!(
                breaking
                    .breaking_types
                    .contains(&BreakingType::TightenedConditions)
            );
            assert!(breaking.compatibility_score < 1.0);
        }
        let relaxed = analyze_semantic_diff(&changes(&minors(21), &minors(18)));
        assert!(!relaxed.breaking_classification.is_breaking);
        // An added precondition is counted once.
        let added = changes(&law(), &with(&[age(ComparisonOp::GreaterThan, 18)]));
        let types = analyze_semantic_diff(&added)
            .breaking_classification
            .breaking_types;
        assert_eq!(types, [BreakingType::NewMandatoryConditions]);
    }

    #[test]
    fn the_intent_names_a_changed_requirement() {
        use legalis_diff::nlp::extract_intent;
        let from = |value| with(&[age(ComparisonOp::GreaterOrEqual, value)]);
        let raised = extract_intent(&changes(&from(18), &from(65)));
        assert!(raised.contains("restrict eligibility"), "{raised}");
        let lowered = extract_intent(&changes(&from(65), &from(18)));
        assert!(lowered.contains("expand eligibility"), "{lowered}");
        let minors = extract_intent(&changes(&law(), &excepted(age(ComparisonOp::LessThan, 18))));
        assert!(minors.contains("restrict eligibility"), "{minors}");
        let mut moved = law();
        moved.jurisdiction = Some("JP".into());
        let moved = extract_intent(&changes(&law(), &moved));
        assert!(!moved.contains("technical or administrative"), "{moved}");
        let mut version = law();
        version.version += 1;
        let version = extract_intent(&changes(&law(), &version));
        assert!(version.contains("technical or administrative"), "{version}");
    }
}

mod blame {
    use super::*;
    use legalis_diff::timeline::{AmendmentChain, BlameAnnotation};

    #[test]
    fn a_part_comes_from_the_version_that_brought_it() {
        let version = |number: u32, ages: &[u32]| {
            let mut statute = with_parameters("1");
            statute.version = number;
            statute.preconditions = ages
                .iter()
                .map(|value| age(ComparisonOp::NotEqual, *value))
                .collect();
            statute
        };
        let mut chain = AmendmentChain::new(version(1, &[1]));
        chain.add_version(version(2, &[2, 1]), None, Some("Act 2".into()));
        for number in 3..8 {
            chain.add_version(version(number, &[number, 2, 1]), None, None);
        }
        let blame = BlameAnnotation::from_chain(&chain);
        let of = |name: &str| {
            let found = blame.annotations.iter().find(|a| a.component == name);
            found.expect("annotated").introduced_in_version
        };
        assert_eq!(of("Title"), 1);
        assert_eq!(of("Effect"), 1);
        assert_eq!(of("Precondition #1"), 7);
        assert_eq!(of("Precondition #2"), 2);
        assert_eq!(of("Precondition #3"), 1);
    }
}

mod rules {
    use super::*;
    use legalis_diff::dsl::{Action, RuleBuilder, RuleEngine, parse_rule};
    use legalis_diff::plugins::{AnalysisResult, Finding, FindingSeverity};

    #[test]
    fn a_callback_is_one_action_among_others() {
        let rule = parse_rule(
            "RULE r\n\
             THEN Flag(severity=\"critical\", message=\"before\")\n\
             THEN Callback(\"cb\")\n\
             THEN AddMetadata(key=\"after\", value=\"yes\")",
        )
        .expect("rule");
        let mut engine = RuleEngine::new();
        engine.register_callback("cb".into(), |_| AnalysisResult {
            plugin_name: "cb".into(),
            findings: vec![Finding {
                severity: FindingSeverity::Low,
                category: "c".into(),
                message: "called".into(),
                location: None,
                suggestion: None,
            }],
            confidence: 0.5,
            metadata: [("called".to_string(), "yes".to_string())].into(),
        });
        engine.try_add_rule(rule).expect("valid");
        let found = engine
            .try_evaluate(&changes(&law(), &titled("New")))
            .expect("evaluated");
        assert_eq!(found.len(), 1);
        let messages: Vec<_> = found[0].findings.iter().map(|f| &f.message).collect();
        assert_eq!(messages, ["before", "called"]);
        assert_eq!(found[0].metadata["called"], "yes");
        assert_eq!(found[0].metadata["after"], "yes");
        assert_eq!(found[0].confidence, 0.5);
    }

    #[test]
    fn an_unknown_severity_is_refused() {
        let text = "RULE r\nTHEN Flag(severity=\"sever\", message=\"m\")";
        assert!(parse_rule(text).is_err());
        let rule = RuleBuilder::new("r")
            .then(Action::Flag {
                severity: "sever".into(),
                message: "m".into(),
            })
            .build();
        let mut engine = RuleEngine::new();
        assert!(engine.try_add_rule(rule.clone()).is_err());
        engine.add_rule(rule);
        let result = changes(&law(), &titled("New"));
        assert!(engine.try_evaluate(&result).is_err());
        let found = engine.evaluate(&result);
        assert_eq!(found[0].findings[0].severity, FindingSeverity::Critical);
    }
}

mod statistics {
    use super::*;
    use legalis_diff::timeseries::*;

    fn series(days: &[i64]) -> Vec<TimestampedDiff> {
        let result = changes(&law(), &titled("New"));
        days.iter()
            .map(|day| TimestampedDiff::with_timestamp(result.clone(), at(*day)))
            .collect()
    }

    #[test]
    fn a_steady_rate_does_not_accelerate() {
        for days in [
            &[0][..],
            &[0, 0, 0],
            &[0, 1],
            &[0, 1, 2],
            &[0, 1, 2, 3, 4, 5, 6],
            &[0, 7, 14],
            &[0, 7, 14, 21],
        ] {
            let velocity = calculate_velocity(&series(days));
            assert!(!velocity.is_accelerating, "{days:?}");
            assert_eq!(velocity.acceleration, 0.0, "{days:?}");
            let drift = detect_compliance_drift(&series(days), at(0));
            assert!(!drift.is_accelerating, "{days:?}");
        }
        let faster = calculate_velocity(&series(&[0, 8, 9]));
        assert!(faster.is_accelerating && faster.acceleration > 0.0);
        assert!(detect_compliance_drift(&series(&[0, 8, 9]), at(0)).is_accelerating);
        let slower = calculate_velocity(&series(&[0, 1, 9]));
        assert!(!slower.is_accelerating && slower.acceleration < 0.0);
        assert!(!detect_compliance_drift(&series(&[0, 1, 9]), at(0)).is_accelerating);
    }

    #[test]
    fn the_report_calls_a_steady_rate_steady() {
        let report = generate_trend_report(&series(&[0, 1, 2]), None);
        let told = report.insights.join("\n");
        assert!(told.contains("steady"), "{told}");
        assert!(!told.contains("decelerating"), "{told}");
    }

    #[test]
    fn the_average_impact_is_an_average() {
        let minor = changes(&law(), &titled("New"));
        let mut moderate = minor.clone();
        moderate.impact.severity = Severity::Moderate;
        let mut learner = legalis_diff::ml::PatternLearner::new();
        learner.learn_from_diffs(&[minor, moderate.clone()]);
        learner.learn_from_diffs(&[moderate.clone(), moderate]);
        let found = learner.get_patterns();
        assert_eq!((found.len(), found[0].frequency), (1, 4));
        assert!((found[0].avg_impact - (0.2 + 3.0 * 0.5) / 4.0).abs() < 1e-9);
    }

    #[test]
    fn a_pattern_without_outcomes_has_no_success_rate() {
        let mut tracker = legalis_diff::patterns::HistoricalPatternTracker::new();
        tracker.record_pattern("p");
        assert!(tracker.success_rate("p").is_nan());
        tracker.record_success("p");
        tracker.record_failure("p");
        assert_eq!(tracker.success_rate("p"), 0.5);
    }

    #[test]
    fn what_is_read_from_the_diff_is_certain() {
        use legalis_diff::patterns::analyze_patterns;
        use legalis_diff::recommendation::analyze_and_recommend;
        let mut new = titled("New");
        new.discretion_logic = Some("the authority decides".into());
        new.effect.description = "Other".into();
        for result in [changes(&law(), &new), changes(&new, &law())] {
            let found = analyze_patterns(&result).patterns;
            assert!(!found.is_empty());
            for pattern in found {
                assert_eq!(pattern.confidence, 1.0, "{}", pattern.id);
            }
            let found = analyze_and_recommend(&result, &[]);
            assert!(found.len() > 3);
            assert!(found.iter().all(|one| one.confidence == 1.0));
        }
        // From history: the share of the changes that are of this type.
        let title = changes(&law(), &titled("New"));
        let mut history = vec![title.clone(); 6];
        history.extend(vec![changes(&law(), &with(&[has("citizen")])); 2]);
        let found = analyze_and_recommend(&title, &history);
        let common = found
            .iter()
            .find(|one| one.title == "Common change pattern detected")
            .expect("six modifications");
        assert_eq!(common.confidence, 0.75);
    }
}

mod texts {
    use super::*;
    use legalis_diff::legal_domain::LegalStructure;
    use legalis_diff::legislative_history::*;

    #[test]
    fn a_keyword_is_a_word_of_its_own() {
        let parse = LegalStructure::parse;
        let alone = parse("Subsection 4");
        assert_eq!(alone.subsection.as_deref(), Some("4"));
        assert_eq!(alone.section, None);
        assert_eq!(alone.depth(), 1);
        let both = parse("Subsection 4 of Section 5");
        assert_eq!(both.subsection.as_deref(), Some("4"));
        assert_eq!(both.section.as_deref(), Some("5"));
        assert_eq!(parse("The party 7 and the department 8").part, None);
        assert_eq!(parse("Part 2").part.as_deref(), Some("2"));
        assert_eq!(parse("Part One").part.as_deref(), Some("one"));
        assert_eq!(parse("as part of this Act").part, None);
        assert_eq!(parse("this section applies").section, None);
    }

    #[test]
    fn the_timeline_has_the_debates() {
        let mut history = LegislativeHistory::new("law", Bill::new("HB-1", "Bill", at(0)));
        history.add_debate(Debate {
            date: at(1),
            chamber: Chamber::Senate,
            statements: vec![],
        });
        let events = history.timeline();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].event_type, EventType::Debate);
        assert_eq!(events[1].timestamp, at(1));
    }
}

mod chain {
    use super::*;
    use legalis_diff::blockchain::nft::NftRegistry;
    use legalis_diff::blockchain::{Address, DiffLedger, DiffRecord, record_diff};

    fn record() -> DiffRecord {
        let mut new = law();
        new.effect = Effect::new(EffectType::Revoke, "gone");
        DiffRecord::from_diff(&changes(&law(), &new), "clerk").expect("record")
    }

    /// Records that say something else than the diff they hold.
    fn contradictions() -> [DiffRecord; 4] {
        std::array::from_fn(|which| {
            let mut record = record();
            match which {
                0 => record.severity = Severity::None,
                1 => record.change_count += 1,
                2 => record.statute_id = "another".into(),
                _ => record.diff_hash = "ab".repeat(32),
            }
            record
        })
    }

    #[test]
    fn a_record_that_contradicts_its_diff_is_refused() {
        for record in contradictions() {
            assert!(!record.verify_content().expect("json"));
            let mut ledger = DiffLedger::new(0);
            ledger.stage(record.clone());
            assert!(ledger.seal_pending().is_err());
            assert_eq!(ledger.pending().len(), 1, "nothing is lost");
            let owner = Address::from_label("mallory");
            assert!(
                NftRegistry::new()
                    .mint_from_record(&record, &owner)
                    .is_err()
            );
        }
    }

    #[test]
    fn a_stored_ledger_that_cannot_be_is_refused() {
        let mut ledger = DiffLedger::new(0);
        record_diff(&mut ledger, &record().diff, "clerk").expect("staged");
        ledger.seal_pending().expect("sealed");
        let stored = serde_json::to_value(&ledger).expect("json");
        let edited = |edit: &dyn Fn(&mut Value)| {
            let mut value = stored.clone();
            edit(&mut value);
            serde_json::from_value::<DiffLedger>(value)
        };
        assert!(edited(&|_| ()).expect("unchanged").validate().is_ok());
        for edit in [
            &(|v: &mut Value| v["blocks"] = json!([])) as &dyn Fn(&mut Value),
            &|v| v["difficulty"] = json!(7),
            &|v| v["difficulty"] = json!(64),
            &|v| v["blocks"][1]["index"] = json!(u64::MAX),
            &|v| v["blocks"][1]["index"] = json!(2),
            &|v| v["blocks"][0]["index"] = json!(1),
        ] {
            assert!(edited(edit).is_err());
        }
    }

    #[test]
    fn one_change_has_one_text_one_key_and_one_token() {
        let same = || changes(&with_parameters("1"), &with_parameters("2"));
        let first = same();
        let text = serde_json::to_string(&first).expect("json");
        let mut registry = NftRegistry::new();
        let owner = Address::from_label("alice");
        registry.mint(&first, &owner).expect("minted");
        for _ in 0..20 {
            let again = same();
            assert_eq!(serde_json::to_string(&again).expect("json"), text);
            assert!(registry.mint(&again, &owner).is_err());
            let only = legalis_diff::diff_effect_only(&with_parameters("1"), &with_parameters("2"))
                .expect("same id")
                .expect("changed");
            assert_eq!(only.target, ChangeTarget::Effect);
            assert_eq!(only.new_value, first.changes[0].new_value);
        }
    }
}

mod sync {
    use super::*;
    use legalis_diff::mobile::sync::*;

    fn payload(statute: Statute) -> SyncPayload {
        SyncPayload::Statute {
            statute: Box::new(statute),
        }
    }

    #[test]
    fn a_forged_id_does_not_keep_out_the_real_change() {
        let mut alice = SyncEngine::new("alice");
        let mut bob = SyncEngine::new("bob");
        let mut eve = SyncEngine::new("eve");
        let real = alice.local_change(payload(titled("Real")));
        let mut forged = eve.local_change(SyncPayload::Tombstone {
            resource_id: "other".into(),
        });
        forged.op_id = real.op_id.clone();
        bob.receive(forged);
        assert_eq!(bob.applied_count(), 0);
        assert_eq!(bob.receive(real), SyncOutcome::NewResource);
    }

    #[test]
    fn an_operation_is_filed_under_the_resource_it_changes() {
        let mut op = SyncEngine::new("other").local_change(payload(law()));
        op.resource_id = "another-law".into();
        let mut mine = SyncEngine::new("mine");
        mine.receive(op);
        assert!(mine.current("another-law").is_none());
        assert_eq!(mine.applied_count(), 0);
    }
}

mod offline {
    use super::*;
    use legalis_diff::mobile::offline::OfflineEngine;

    #[test]
    fn a_failed_save_keeps_the_file() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("state.json");
        let mut engine = OfflineEngine::new("phone");
        engine.put_statute(titled("precious"));
        engine.save_to_path(&path).expect("saved");
        let one = |value| age(ComparisonOp::NotEqual, value);
        let deep = (0..90).fold(one(200), |all, value| {
            Condition::And(Box::new(all), Box::new(one(value)))
        });
        engine.put_statute(with(&[deep]));
        assert!(engine.save_to_path(&path).is_err());
        let kept = OfflineEngine::load_from_path(&path).expect("still readable");
        assert_eq!(kept.latest("law").expect("kept").title, "precious");
        let files = std::fs::read_dir(dir.path()).expect("directory");
        assert_eq!(files.count(), 1, "nothing is left behind");
    }

    #[test]
    fn the_last_sequence_number_is_the_end() {
        let mut snapshot = OfflineEngine::new("phone").snapshot();
        snapshot.next_seq = u64::MAX;
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("state.json");
        std::fs::write(&path, serde_json::to_vec(&snapshot).expect("json")).expect("written");
        assert!(OfflineEngine::load_from_path(&path).is_err());

        let mut engine = OfflineEngine::from_snapshot(snapshot.clone());
        engine.put_statute(law());
        assert!(engine.latest("law").is_none(), "not queued, not stored");
        assert!(engine.record_diff(&law(), &titled("New")).is_err());
        assert_eq!(engine.operation_count(), 0);
        // Room for one operation, but a diff needs two.
        snapshot.next_seq = u64::MAX - 1;
        let mut engine = OfflineEngine::from_snapshot(snapshot);
        assert!(engine.record_diff(&law(), &titled("New")).is_err());
        assert_eq!((engine.operation_count(), engine.statute_count()), (0, 0));
    }
}

mod exports {
    use super::*;

    #[test]
    fn extreme_retention_times_do_not_panic() {
        for (field, seconds, left) in [
            ("max_age_seconds", i64::MAX, 1),
            ("max_age_seconds", i64::MIN, 0),
            ("min_retention_seconds", i64::MAX, 1),
            ("min_retention_seconds", i64::MIN, 0),
        ] {
            let policy: RetentionPolicy = serde_json::from_value(json!({
                "max_entries": if field == "max_age_seconds" { Value::Null } else { json!(0) },
                field: seconds,
                "frozen": false,
            }))
            .expect("policy");
            let mut log = EnterpriseAuditLog::new().with_retention(policy);
            log.append_at(AuditEvent::new("a", "b", "c", AuditOutcome::Success), at(0));
            log.enforce_retention(at(3));
            assert_eq!(log.len(), left, "{field} {seconds}");
        }
    }

    #[test]
    fn a_csv_field_is_one_field_and_no_formula() {
        let mut log = EnterpriseAuditLog::new();
        for actor in ["=1+1", "+1", "-1", "@x", "\tx", "\rx"] {
            let event = AuditEvent::new(actor, "a\rb", "c", AuditOutcome::Success);
            log.append_at(event, at(0));
        }
        let csv = log.export_csv();
        assert_eq!(csv.matches(",\"a\rb\",").count(), 6);
        for start in [",=", ",+", ",-", ",@", ",\t", ",\r", ",\"\r"] {
            assert!(!csv.contains(start), "{start:?} in {csv:?}");
        }
        assert!(csv.contains(",'=1+1,"));
        let result = changes(&titled("=HYPERLINK(1)"), &titled("a\rb"));
        let csv = legalis_diff::formats::format_batch_csv(&[result]);
        assert!(csv.contains(",'=HYPERLINK(1),\"a\rb\","), "{csv:?}");
    }

    #[test]
    fn the_name_of_an_attribute_does_not_change_the_filter() {
        let injected = || LdapFilter::Equality("uid=*)(objectClass".into(), "x".into());
        let entry = DirectoryEntry::new("uid=alice,dc=e")
            .with_object_class("person")
            .with_attr("uid", "alice");
        let mut directory = InMemoryDirectory::new();
        directory.add_entry(entry.clone());
        for filter in [
            injected(),
            LdapFilter::Not(Box::new(injected())),
            LdapFilter::And(vec![LdapFilter::Present("uid".into()), injected()]),
            LdapFilter::Or(vec![LdapFilter::Present("uid".into()), injected()]),
            LdapFilter::Present(String::new()),
        ] {
            let text = filter.to_rfc4515();
            let read = LdapFilter::parse(&text).expect("a filter");
            assert!(!read.matches(&entry), "{text}");
            let found = directory.search("dc=e", SearchScope::Subtree, &filter);
            assert!(found.is_err(), "{filter:?}");
        }
    }

    #[test]
    fn a_quick_diff_notices_every_field() {
        use legalis_diff::optimization::PrecompiledDiffMetadata as Metadata;
        let edits: [fn(&mut Statute); 7] = [
            |s| s.discretion_logic = Some("the authority decides".into()),
            |s| s.jurisdiction = Some("JP".into()),
            |s| s.version += 1,
            |s| s.applies_to.push("person".into()),
            |s| s.derives_from.push("other".into()),
            |s| s.temporal_validity.expiry_date = Some(at(0).date_naive()),
            |s| s.temporal_validity.amended_at = Some(at(0)),
        ];
        let old = Metadata::compile(&law());
        for (which, edit) in edits.iter().enumerate() {
            let mut new = law();
            edit(&mut new);
            assert!(!old.is_valid_for(&new), "{which}");
            let found = old.quick_diff(&Metadata::compile(&new));
            assert!(found.has_changes(), "{which}");
            assert!(!found.title_changed && !found.effect_changed);
        }
        assert!(!old.quick_diff(&Metadata::compile(&law())).has_changes());
    }
}
