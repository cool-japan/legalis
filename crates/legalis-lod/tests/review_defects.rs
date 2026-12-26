//! Regression tests for defects that two reviews of the 0.1.7 work found.
//!
//! Each test states the right behaviour through an entry point that existed
//! when the defect was found, and failed there.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use legalis_lod::*;

fn t(s: &str, p: &str, o: RdfValue) -> Triple {
    Triple {
        subject: s.into(),
        predicate: p.into(),
        object: o,
    }
}
fn uri(s: &str, p: &str, o: &str) -> Triple {
    t(s, p, RdfValue::Uri(o.into()))
}
fn day(y: i32, m: u32, d: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, 0, 0, 0).unwrap()
}
fn data(triples: &[Triple]) -> query::Dataset {
    query::Dataset::from_triples(triples, &Namespaces::default()).unwrap()
}

#[test]
fn geometry_negative_zero_does_not_panic() {
    use legalis_lod::geosparql::{Geometry, LegalZone};
    use legalis_lod::spatial_reasoning::SpatialReasoner;
    // A valid square whose ring is closed with -0 (what -1.0 * 0.0 gives).
    let ring = [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0), (-0.0, 0.0)];
    let plain = [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0), (0.0, 0.0)];
    let mut r = SpatialReasoner::new("https://e.org/");
    r.add_zone(LegalZone::new(
        "https://e.org/a",
        "a",
        "x",
        Geometry::polygon(&ring),
        "https://e.org/j",
    ));
    r.add_zone(LegalZone::new(
        "https://e.org/b",
        "b",
        "y",
        Geometry::polygon(&plain),
        "https://e.org/j",
    ));
    let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        r.try_infer_relationships()
            .map(|()| r.relationships().to_vec())
    }));
    let relations = got
        .expect("a method that returns a Result panicked")
        .expect("both are valid");
    assert_eq!(relations.len(), 1);
    assert_eq!(
        relations[0].relation,
        legalis_lod::geosparql::SpatialRelation::Equals
    );
}

#[test]
fn geometry_negative_zero_in_a_query_does_not_panic() {
    let wkt = |s: &str| RdfValue::TypedLiteral(s.into(), "geo:wktLiteral".into());
    let g = [
        t(
            "https://e.org/a",
            "geo:asWKT",
            wkt("POLYGON ((0 0, 4 0, 4 4, 0 4, -0 0))"),
        ),
        t(
            "https://e.org/b",
            "geo:asWKT",
            wkt("POLYGON ((0 0, 4 0, 4 4, 0 4, 0 0), (1 1, 2 1, 2 2, 1 1))"),
        ),
    ];
    let data = legalis_lod::query::Dataset::from_triples(&g, &Namespaces::default()).unwrap();
    let q = "PREFIX geof: <http://www.opengis.net/def/function/geosparql/> SELECT ?x { ?x geo:asWKT ?a . ?y geo:asWKT ?b FILTER(geof:sfIntersects(?a, ?b)) }";
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        data.query(q).map(|a| a.count())
    }));
    assert_eq!(
        r.expect("a stored literal made the query panic").unwrap(),
        Some(4)
    );
}

fn in_force_on(day: NaiveDate) -> bool {
    use legalis_lod::reasoning::ReasoningEngine;
    let date = |s: &str| RdfValue::TypedLiteral(s.into(), "xsd:date".into());
    let g = [
        t(
            "https://e.org/s",
            "eli:first_date_entry_in_force",
            date("2020-01-01"),
        ),
        t(
            "https://e.org/s",
            "eli:date_no_longer_in_force",
            date("2024-12-31"),
        ),
    ];
    let mut e = ReasoningEngine::new().as_of(day);
    let _ = &mut e;
    let out = e.reason(&g).unwrap();
    let state: Vec<String> = out
        .iter()
        .filter(|t| t.predicate.contains("in_force"))
        .map(|t| format!("{:?}", t.object))
        .collect();
    assert_eq!(state.len(), 1, "{state:?}");
    state[0].contains("InForce-inForce")
}

#[test]
fn eli_date_no_longer_in_force_is_the_last_day_in_force() {
    // ELI: "The last date any part of the legislation is in force".
    assert!(!in_force_on(NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()));
    assert!(in_force_on(NaiveDate::from_ymd_opt(2024, 12, 30).unwrap()));
    assert!(in_force_on(NaiveDate::from_ymd_opt(2024, 12, 31).unwrap()));
}

#[test]
fn nothing_audited_with_a_violation_is_not_100_percent() {
    use legalis_lod::compliance::*;
    let mut r = ComplianceReport::new(ComplianceFramework::GDPR, day(2026, 1, 1), day(2026, 2, 1));
    r.violations.push(ComplianceViolation::new(
        ComplianceFramework::GDPR,
        ViolationSeverity::Critical,
        "x",
    ));
    assert!(r.compliance_rate() < 100.0);
}

#[test]
fn a_removed_role_grants_nothing() {
    use legalis_lod::rbac::*;
    let mut m = RbacManager::new();
    m.add_role(Role::new("clerk", "Clerk")).unwrap();
    let mut u = User::new("u", "u", "u@e.org");
    u.add_role("clerk");
    m.add_user(u).unwrap();
    m.add_policy(
        AccessPolicy::new("p", "https://e.org/*")
            .with_permission(Permission::Write)
            .for_role("clerk"),
    );
    assert!(m.check_permission("u", "https://e.org/1", Permission::Write, None));
    m.remove_role("clerk").unwrap();
    assert!(!m.check_permission("u", "https://e.org/1", Permission::Write, None));
}

fn in_review() -> legalis_lod::governance::GovernanceWorkflow {
    use legalis_lod::governance::*;
    let mut w = GovernanceWorkflow::new(
        "w",
        "w",
        "submitter",
        vec![uri("https://e.org/s", "rdf:type", "legalis:Statute")],
    );
    w.assign_reviewer("rev");
    w.assign_approver("boss");
    w.submit_for_review().unwrap();
    w.add_review(Review::new("rev", ReviewDecision::Approve, ""))
        .unwrap();
    w
}

#[test]
fn the_submitter_cannot_approve_in_place_of_the_approver() {
    use legalis_lod::governance::*;
    let mut w = in_review();
    let _ = w.add_approval(Approval::new("submitter", true, "me"));
    assert_ne!(w.state, WorkflowState::Approved);
}

#[test]
fn one_approver_counts_once() {
    use legalis_lod::governance::*;
    let mut w = in_review();
    w.assign_approver("second");
    let _ = w.add_approval(Approval::new("boss", true, ""));
    let _ = w.add_approval(Approval::new("boss", true, ""));
    assert_ne!(w.state, WorkflowState::Approved);
}

#[test]
fn a_rejecting_review_blocks_approval() {
    use legalis_lod::governance::*;
    let mut w = GovernanceWorkflow::new("w", "w", "s", vec![]);
    w.assign_reviewer("rev");
    w.assign_approver("boss");
    w.submit_for_review().unwrap();
    let _ = w.add_review(Review::new("rev", ReviewDecision::Reject, "wrong"));
    let _ = w.add_approval(Approval::new("boss", true, ""));
    assert!(w.publish().is_err());
}

#[test]
fn an_unassigned_review_is_refused() {
    use legalis_lod::governance::*;
    let mut w = GovernanceWorkflow::new("w", "w", "s", vec![]);
    w.assign_reviewer("rev");
    w.submit_for_review().unwrap();
    assert!(
        w.add_review(Review::new("mallory", ReviewDecision::Approve, ""))
            .is_err()
    );
}

#[test]
fn a_steward_area_is_anchored() {
    use legalis_lod::governance::*;
    let mut s = DataSteward::new("s", "s", "s@e.org");
    s.add_area("https://e.org/legal/*");
    assert!(s.is_responsible_for("https://e.org/legal/1"));
    assert!(!s.is_responsible_for("https://evil.test/?x=https://e.org/legal/1"));
}

#[test]
fn a_proposal_cannot_bring_its_own_approval() {
    use legalis_lod::crowdsourced_evolution::*;
    let mut m = EvolutionManager::new();
    let mut p = ChangeProposal::new("p", ChangeProposalType::AddClass, "mallory", "t", "d")
        .with_rationale("r")
        .with_triples_to_add(vec![uri("https://e.org/C", "rdf:type", "owl:Class")]);
    p.status = ProposalStatus::Approved;
    let _ = m.submit_proposal(p);
    let mut graph = Vec::new();
    let _ = m.apply_proposal("p", &mut graph);
    assert!(graph.is_empty(), "applied without a vote");
}

#[test]
fn a_known_proposal_is_not_replaced() {
    use legalis_lod::crowdsourced_evolution::*;
    let mut m = EvolutionManager::new();
    let p = |author: &str| {
        ChangeProposal::new("p", ChangeProposalType::AddClass, author, "t", "d")
            .with_rationale("r")
            .with_triples_to_add(vec![uri("https://e.org/C", "rdf:type", "owl:Class")])
    };
    m.submit_proposal(p("alice")).unwrap();
    let _ = m.submit_proposal(p("mallory"));
    assert_eq!(m.get_proposal("p").unwrap().author, "alice");
}

#[test]
fn the_audit_filter_looks_at_the_resource() {
    use legalis_lod::audit_log::*;
    let f = AuditFilter {
        resource_pattern: Some("https://e.org/a/*".into()),
        ..Default::default()
    };
    assert!(f.matches(&AuditEvent::new("u", AuditAction::Read).with_resource("https://e.org/a/1")));
    assert!(
        !f.matches(&AuditEvent::new("u", AuditAction::Read).with_resource("https://e.org/b/1"))
    );
}

#[test]
fn records_out_of_order_are_reported() {
    use legalis_lod::temporal_consistency::*;
    use legalis_lod::temporal_rdf::*;
    let mut g = TemporalGraph::new("https://e.org/");
    for d in [5, 1] {
        g.add_triple(
            TemporalTriple::new(uri("https://e.org/s", "eli:x", "https://e.org/o"))
                .with_transaction_time(TimePeriod::ongoing(day(2026, 1, d))),
        );
    }
    let mut c = TemporalConsistencyChecker::new();
    c.add_rule(ConsistencyRule::ChronologicalOrder);
    let r = c.validate(&g);
    assert!(
        r.violations
            .iter()
            .any(|v| v.rule == ConsistencyRule::ChronologicalOrder)
    );
}

#[test]
fn a_covered_period_has_no_gap() {
    use legalis_lod::temporal_consistency::*;
    use legalis_lod::temporal_rdf::*;
    let mut g = TemporalGraph::new("https://e.org/");
    // [1,20) covers [2,3), and [10,12) starts inside of it.
    for (a, b) in [(1, 20), (2, 3), (10, 12)] {
        g.add_triple(
            TemporalTriple::new(uri("https://e.org/s", "eli:x", "https://e.org/o"))
                .with_valid_time(TimePeriod::new(day(2026, 1, a), Some(day(2026, 1, b)))),
        );
    }
    let mut c = TemporalConsistencyChecker::new();
    c.add_rule(ConsistencyRule::NoGapsInCoverage);
    let r = c.validate(&g);
    assert!(
        !r.violations
            .iter()
            .any(|v| v.rule == ConsistencyRule::NoGapsInCoverage)
    );
}

#[test]
fn an_instant_at_the_start_overlaps() {
    use legalis_lod::temporal_rdf::*;
    let p = TimePeriod::new(day(2026, 1, 1), Some(day(2026, 2, 1)));
    assert!(p.contains(day(2026, 1, 1)));
    assert!(p.overlaps(&TimePeriod::instant(day(2026, 1, 1))));
}

#[test]
fn diff_covers_the_versions_between() {
    use legalis_lod::versioning::*;
    let mut h = VersionHistory::new("https://e.org/d");
    for v in ["1", "2", "3"] {
        let mut d = DatasetVersion::new(v, v, format!("https://e.org/d/{v}"));
        d.add_change(Change::new(ChangeType::Addition, format!("change of {v}")));
        h.add_version(d);
    }
    let d: Vec<String> = h
        .diff("1", "3")
        .unwrap()
        .into_iter()
        .map(|c| c.description)
        .collect();
    assert_eq!(d, ["change of 2", "change of 3"]);
}

#[test]
fn equivalent_entities_become_one() {
    use legalis_lod::fusion::*;
    let mut r = EntityResolver::new(0.8);
    r.add_equivalence("https://a.org/x", "https://b.org/x");
    assert_eq!(r.resolve("https://a.org/x"), r.resolve("https://b.org/x"));
}

#[test]
fn similarity_counts_characters() {
    use legalis_lod::fusion::*;
    // Two names without a character in common.
    let m = EntityResolver::new(0.0).find_matches("民法", &["刑事".to_string()]);
    assert!(m[0].1.abs() < 1e-9, "{}", m[0].1);
}

#[test]
fn a_published_metric_is_computed() {
    use legalis_lod::ontology_metrics::*;
    let g = vec![
        uri("ex:A", "rdf:type", "owl:Class"),
        uri("ex:B", "rdf:type", "owl:Class"),
        uri("ex:B", "rdfs:subClassOf", "ex:A"),
        uri("ex:p", "rdf:type", "owl:ObjectProperty"),
        uri("ex:p", "rdfs:domain", "ex:A"),
        uri("ex:B", "rdfs:subClassOf", "_:r"),
        uri("_:r", "rdf:type", "owl:Restriction"),
    ];
    let q = OntologyAnalyzer::new(g).assess_quality();
    assert!(q.cohesion.avg_path_length > 0.0, "avg_path_length");
    assert!(
        q.richness.avg_properties_per_class > 0.0,
        "avg_properties_per_class"
    );
    assert!(
        q.richness.avg_restrictions_per_class > 0.0,
        "avg_restrictions_per_class"
    );
}

#[test]
fn a_cycle_below_a_root_ends() {
    // Without the fix the process dies of a stack overflow.
    use legalis_lod::ontology_metrics::*;
    let g = vec![
        uri("ex:R", "rdf:type", "owl:Class"),
        uri("ex:A", "rdf:type", "owl:Class"),
        uri("ex:B", "rdf:type", "owl:Class"),
        uri("ex:A", "rdfs:subClassOf", "ex:R"),
        uri("ex:B", "rdfs:subClassOf", "ex:A"),
        uri("ex:A", "rdfs:subClassOf", "ex:B"),
    ];
    assert!(
        OntologyAnalyzer::new(g)
            .assess_quality()
            .structural
            .max_hierarchy_depth
            <= 3
    );
}

#[test]
fn components_are_undirected() {
    use legalis_lod::ontology_metrics::*;
    // 40 nodes that all point at one: a single component.
    let g: Vec<_> = (0..40)
        .map(|i| uri(&format!("ex:n{i}"), "ex:p", "ex:hub"))
        .collect();
    assert_eq!(
        OntologyAnalyzer::new(g)
            .assess_quality()
            .cohesion
            .connected_components,
        1
    );
}

#[test]
fn a_celex_number_gives_the_address_of_the_act() {
    // http://data.europa.eu/eli/32016R0679 answers 404 (2026-12-25);
    // http://publications.europa.eu/resource/celex/32016R0679 is the act.
    let got = legalis_lod::external::eurlex::create_eurlex_link("https://e.org/s", "32016R0679");
    assert_eq!(
        got[0].object,
        RdfValue::Uri("http://publications.europa.eu/resource/celex/32016R0679".into())
    );
}

#[test]
fn the_resolver_links_celex_numbers_likewise() {
    let mut r = legalis_lod::linked_data::EntityResolver::new("https://e.org/");
    r.link_to_eurlex("s", "32016R0679");
    let got = r.generate_same_as_triples("s");
    assert_eq!(
        got[0].object,
        RdfValue::Uri("http://publications.europa.eu/resource/celex/32016R0679".into())
    );
}

#[test]
fn the_effect_shape_allows_every_effect_the_exporter_writes() {
    use legalis_core::{Effect, EffectType, Statute};
    let shapes = legalis_lod::shacl::ShaclShapeGenerator::new().generate_statute_shapes();
    let mut missing = Vec::new();
    for e in [
        EffectType::Grant,
        EffectType::Revoke,
        EffectType::MonetaryTransfer,
        EffectType::Obligation,
        EffectType::Prohibition,
        EffectType::StatusChange,
        EffectType::Custom,
    ] {
        let s = Statute::new("s", "S", Effect::new(e, "x"));
        let nt = LodExporter::new(RdfFormat::NTriples).export(&s).unwrap();
        let g = legalis_lod::rdf_io::parse(RdfFormat::NTriples, &nt, None).unwrap();
        let kind = g
            .iter()
            .find(|t| t.predicate.ends_with("effectType"))
            .map(|t| t.object.clone())
            .unwrap();
        let RdfValue::Uri(kind) = kind else { panic!() };
        let name = kind.rsplit(['#', ':', '/']).next().unwrap().to_string();
        let allowed = shapes.iter().any(|t| {
            t.predicate == "rdf:first"
                && matches!(&t.object, RdfValue::Uri(u) if u.ends_with(&format!(":{name}")))
        });
        if !allowed {
            missing.push(name);
        }
    }
    assert!(missing.is_empty(), "sh:in refuses {missing:?}");
}

#[test]
fn a_property_shape_has_a_path() {
    let shapes = legalis_lod::shacl::ShaclShapeGenerator::new().generate_comprehensive_shapes();
    for p in shapes.iter().filter(|t| t.predicate == "sh:property") {
        let RdfValue::Uri(shape) = &p.object else {
            panic!()
        };
        assert!(
            shapes
                .iter()
                .any(|t| t.subject == *shape && t.predicate == "sh:path"),
            "{shape}"
        );
    }
}

#[test]
fn subsumes_is_written_as_a_statement_of_the_other_side() {
    use legalis_lod::ontology_alignment::*;
    let a = EntityAlignment::new(
        "https://e.org/General",
        "https://e.org/Special",
        AlignmentRelation::Subsumes,
        1.0,
    );
    assert_eq!(
        a.to_triples(),
        vec![uri(
            "https://e.org/Special",
            "rdfs:subClassOf",
            "https://e.org/General"
        )]
    );
}

#[test]
fn a_quota_does_not_overflow() {
    use legalis_lod::enterprise_deployment::ResourceQuota;
    let q = ResourceQuota::default();
    let r = std::panic::catch_unwind(|| q.can_add_triples(usize::MAX, 2));
    assert_eq!(r.ok(), Some(false));
}

#[test]
fn an_empty_store_can_be_partitioned() {
    let r = std::panic::catch_unwind(|| {
        legalis_lod::store::TripleStore::new()
            .partition_by_size(4)
            .len()
    });
    assert!(r.is_ok());
}

#[test]
fn dot_labels_cannot_leave_their_quotes() {
    use legalis_core::{Effect, EffectType, Statute};
    let mut b = legalis_lod::knowledge_graph::KnowledgeGraphBuilder::new("https://e.org/");
    b.add_statute(&Statute::new(
        "s",
        "x\\",
        Effect::new(EffectType::Grant, "g"),
    ));
    let dot = b.export_dot();
    assert!(dot.contains(r#"[label="x\\"];"#), "{dot}");
}

#[test]
fn a_uri_with_a_space_is_reported() {
    use legalis_lod::validation::*;
    let g = [uri("http://e.org/a b<c>", "rdf:type", "legalis:Statute")];
    let bad = RdfValidator::new()
        .with_orphaned_node_check(false)
        .validate(&g);
    let good = RdfValidator::new()
        .with_orphaned_node_check(false)
        .validate(&[uri("http://e.org/ab", "rdf:type", "legalis:Statute")]);
    assert!(bad.issue_count() > good.issue_count());
}

const ODD: &str = "POLYGON ((0 0, 4 0, 4 4, 0 4, -0 0), (1 1, 2 1, 2 2, 1 1))";
const GOOD: &str = "POLYGON ((0 0, 4 0, 4 4, 0 4, 0 0), (1 1, 2 1, 2 2, 1 1))";
#[test]
fn a_ring_closed_with_negative_zero_is_read() {
    let odd = geometry::Shape::parse(ODD).unwrap();
    let good = geometry::Shape::parse(GOOD).unwrap();
    assert_eq!(
        odd.relation(&good).unwrap(),
        geosparql::SpatialRelation::Equals
    );
    let graph = [ODD, GOOD].map(|wkt| {
        t(
            "urn:a",
            "geo:asWKT",
            RdfValue::TypedLiteral(wkt.into(), "geo:wktLiteral".into()),
        )
    });
    let q = "PREFIX geof: <http://www.opengis.net/def/function/geosparql/> SELECT ?x { ?a geo:asWKT ?x . ?b geo:asWKT ?y FILTER(geof:sfIntersects(?x, ?y)) }";
    assert_eq!(data(&graph).query(q).unwrap().count(), Some(4));
}

#[test]
fn reasoning_over_foreign_zones_does_not_panic() {
    let r = std::panic::catch_unwind(|| {
        let mut r = spatial_reasoning::SpatialReasoner::new("https://e.org/");
        for (n, w) in [("urn:a", ODD), ("urn:b", GOOD)] {
            let mut g = geosparql::Geometry::point(0.0, 0.0);
            g.wkt = w.to_string();
            g.geom_type = geosparql::GeometryType::Polygon;
            r.add_zone(geosparql::LegalZone::new(n, "zone", "t", g, "urn:j"));
        }
        r.infer_relationships()
    });
    assert!(r.is_ok(), "panicked");
}

/// A query of 1 KB with 1000 steps must not be able to make a 256 MB string.
#[test]
fn concat_doubling_is_bounded() {
    use legalis_lod::query::*;
    let d = data(&[uri("https://e.org/a", "https://e.org/p", "https://e.org/b")]);
    let mut q = String::from("SELECT (STRLEN(?v28) AS ?n) WHERE { BIND(\"x\" AS ?v0) ");
    for i in 0..28 {
        q.push_str(&format!("BIND(CONCAT(?v{i},?v{i}) AS ?v{}) ", i + 1));
    }
    q.push('}');
    let mut limits = QueryLimits::default();
    limits.max_steps = 1000;
    limits.max_solutions = 10;
    let r = d.query_with(&q, &QueryOptions::new().with_limits(limits));
    assert!(
        matches!(r, Err(QueryError::Limit(_))),
        "{} bytes of query gave {:?}",
        q.len(),
        r
    );
}

#[test]
fn replace_growth_is_bounded() {
    use legalis_lod::query::*;
    let d = data(&[uri("https://e.org/a", "https://e.org/p", "https://e.org/b")]);
    // 1000 x 1000 x ... by nested REPLACE
    let mut q = String::from("SELECT (STRLEN(?v4) AS ?n) WHERE { BIND(\"xxxxxxxxxx\" AS ?v0) ");
    let big = "x".repeat(60);
    for i in 0..4 {
        q.push_str(&format!(
            "BIND(REPLACE(?v{i},\"x\",\"{big}\") AS ?v{}) ",
            i + 1
        ));
    }
    q.push('}');
    let mut limits = QueryLimits::default();
    limits.max_steps = 1000;
    let r = d.query_with(&q, &QueryOptions::new().with_limits(limits));
    assert!(matches!(r, Err(QueryError::Limit(_))), "{:?}", r);
}

#[test]
fn xml_entities_do_not_expand_without_limit() {
    let mut dtd =
        String::from("<!DOCTYPE rdf:RDF [<!ENTITY a0 \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\">");
    for i in 1..22 {
        dtd.push_str(&format!("<!ENTITY a{i} \"&a{0};&a{0};\">", i - 1));
    }
    dtd.push_str("]>");
    let xml = format!(
        "<?xml version=\"1.0\"?>{dtd}<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:e=\"urn:e:\"><rdf:Description rdf:about=\"urn:x\"><e:p>&a21;</e:p></rdf:Description></rdf:RDF>"
    );
    let r = rdf_io::parse(RdfFormat::RdfXml, &xml, None);
    let size = r.as_ref().map(|t| {
        t.iter()
            .map(|t| format!("{:?}", t.object).len())
            .sum::<usize>()
    });
    assert!(
        size.as_ref().map_or(true, |s| *s < 4 << 20),
        "{} bytes of XML gave {:?}",
        xml.len(),
        size.map_err(|e| e.to_string())
    );
}

#[test]
fn a_program_timeout_of_any_length_does_not_panic() {
    use legalis_lod::entity_linking::*;
    use std::sync::Arc;
    let mut l = EntityLinker::new();
    l.add_entity(EntityCandidate {
        uri: "urn:x".into(),
        label: "x".into(),
        entity_type: None,
        similarity: 0.0,
        context: None,
    });
    let m = CommandDisambiguator::new("/bin/cat").with_timeout(std::time::Duration::MAX);
    let l = LLMEntityLinker::new(l).with_model(Arc::new(m));
    let mention = EntityMention {
        text: "x".into(),
        start: 0,
        end: 1,
        entity_type: None,
    };
    let r = std::panic::catch_unwind(|| l.try_link_with_llm("x", &[mention]).is_err());
    assert_eq!(r.ok(), Some(true));
}

/// 40 KB of text must not give gigabytes of mentions.
#[test]
fn mention_extraction_is_not_quadratic() {
    use legalis_lod::entity_linking::MentionExtractor;
    let text = "Act ".repeat(10_000);
    let total: usize = MentionExtractor::new()
        .extract(&text)
        .iter()
        .map(|m| m.text.len())
        .sum();
    assert!(
        total < 100 * text.len(),
        "{} bytes of text gave {} bytes of mentions",
        text.len(),
        total
    );
}

#[test]
fn deny_policies_know_the_graph_under_both_names() {
    use legalis_lod::rbac::*;
    let mut m = RbacManager::new();
    let mut u = User::new("u", "n", "e");
    u.add_role("reader");
    m.add_user(u).unwrap();
    assert!(m.check_permission("u", "legalis:x", Permission::Read, None));
    m.add_deny_policy(
        AccessPolicy::new("d", "*")
            .for_graph("https://legalis.dev/ontology#sealed")
            .with_permission(Permission::Read)
            .for_role("reader"),
    );
    assert!(!m.check_permission(
        "u",
        "legalis:x",
        Permission::Read,
        Some("https://legalis.dev/ontology#sealed")
    ));
    assert!(
        !m.check_permission("u", "legalis:x", Permission::Read, Some("legalis:sealed")),
        "allowed under the prefixed name"
    );
}

#[test]
fn deny_policies_know_the_host_in_any_case_and_escapes() {
    use legalis_lod::rbac::*;
    let mut m = RbacManager::new();
    let mut u = User::new("u", "n", "e");
    u.add_role("reader");
    m.add_user(u).unwrap();
    m.add_deny_policy(
        AccessPolicy::new("d", "https://example.org/sealed/*")
            .with_permission(Permission::Read)
            .for_role("reader"),
    );
    let mut open = Vec::new();
    for r in [
        "https://EXAMPLE.org/sealed/1",
        "HTTPS://example.org/sealed/1",
        "https://example.org/%73ealed/1",
        "https://example.org:443/sealed/1",
        "https://example.org/a/../sealed/1",
        "https://example.org//sealed/1",
    ] {
        if m.check_permission("u", r, Permission::Read, None) {
            open.push(r)
        }
    }
    assert!(open.is_empty(), "{open:?}");
}
