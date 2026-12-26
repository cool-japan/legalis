//! Every query this crate writes is parsed and run against exported data, and
//! no value given to a builder can leave the term it is written as.

use crate::geosparql::{GeoSparqlQuery, Geometry, Jurisdiction, LegalZone};
use crate::iri::string_literal;
use crate::jurisdiction_queries::{JurisdictionDistance, JurisdictionQuery};
use crate::query::{Dataset, QueryOptions, QueryResults, check_query_syntax, check_update_syntax};
use crate::sparql::{FederatedQueryBuilder, NamedGraphManager, SparqlTemplates, SparqlUpdate};
use crate::spatial_reasoning::RegulationApplicability;
use crate::temporal_rdf::{TemporalGraph, TemporalTriple, TimePeriod};
use crate::time_aware_queries::TimeAwareQuery;
use crate::{LodExporter, Namespaces, RdfFormat, RdfValue, Triple};
use chrono::{DateTime, Utc};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};

const HOSTILE: &str = "x\"> } ; DROP ALL # \\ \n <y> {'";

type Builder = Box<dyn Fn(&str) -> String>;

/// The builders with an argument, applied to it.
fn with_text() -> Vec<(&'static str, Builder)> {
    fn b(f: impl Fn(&str) -> String + 'static) -> Builder {
        Box::new(f)
    }
    vec![
        ("by jurisdiction", b(SparqlTemplates::find_by_jurisdiction)),
        ("by effect", b(SparqlTemplates::find_by_effect_type)),
        ("subgraph", b(SparqlTemplates::construct_statute_subgraph)),
        (
            "hierarchy",
            b(SparqlTemplates::construct_condition_hierarchy),
        ),
        ("scheme", b(SparqlTemplates::construct_concept_scheme)),
        ("nested", b(SparqlTemplates::find_all_nested_conditions)),
        (
            "effect path",
            b(SparqlTemplates::find_statutes_by_effect_type_path),
        ),
        ("operands", b(SparqlTemplates::find_condition_operands)),
        ("referencing", b(SparqlTemplates::find_referencing_statutes)),
        ("related", b(SparqlTemplates::find_related_statutes_skos)),
        ("type", b(JurisdictionQuery::find_by_type)),
        ("within", b(JurisdictionQuery::within_jurisdiction)),
        (
            "neighbours",
            b(JurisdictionQuery::neighboring_jurisdictions),
        ),
        (
            "distance",
            b(|t| JurisdictionDistance::distance_query(t, t)),
        ),
        (
            "features",
            b(|t| GeoSparqlQuery::features_within_jurisdiction(t).build()),
        ),
        (
            "zones",
            b(|t| GeoSparqlQuery::zones_intersecting_geometry(t).build()),
        ),
        (
            "regulations",
            b(RegulationApplicability::regulations_in_jurisdiction),
        ),
        ("history", b(TimeAwareQuery::history_of)),
        ("overlapping", b(TimeAwareQuery::overlapping_validities)),
        ("versions", b(TimeAwareQuery::statute_versions)),
        (
            "service",
            b(|t| {
                let mut query = FederatedQueryBuilder::new();
                query.service(t, vec!["?s owl:sameAs ?o .".to_string()], false);
                query.build()
            }),
        ),
        (
            "graph",
            b(|t| {
                let mut graphs = NamedGraphManager::new("https://example.org/");
                graphs.register_graph(t, "label");
                graphs
                    .select_from_graph(t, vec!["?s"], vec!["?s ?p ?o ."])
                    .expect("registered")
            }),
        ),
    ]
}

#[test]
fn a_value_stays_one_term() {
    for (name, build) in with_text() {
        let plain = build("https://example.org/a");
        check_query_syntax(&plain).unwrap_or_else(|e| panic!("{name}: {e}\n{plain}"));
        let hostile = build(HOSTILE);
        check_query_syntax(&hostile).unwrap_or_else(|e| panic!("{name}: {e}\n{hostile}"));
        // The query has the same words apart from the value.
        let shape = |query: &str| {
            query
                .replace(&string_literal(HOSTILE), "V")
                .replace("\"https://example.org/a\"", "V")
                .split_whitespace()
                .count()
        };
        assert_eq!(shape(&plain), shape(&hostile), "{name}: {hostile}");
    }
}

#[test]
fn an_update_keeps_its_graphs() {
    let mut update = SparqlUpdate::new();
    let graph = || Some(HOSTILE.to_string());
    update
        .insert_data(graph(), "<a:b> <a:c> 1 .")
        .delete_data(graph(), "<a:b> <a:c> 1 .")
        .modify(graph(), "?s ?p ?o", "?s ?p 2", "?s ?p ?o")
        .clear(HOSTILE, true)
        .drop(HOSTILE, false)
        .create(HOSTILE, false)
        .load(HOSTILE, graph(), true);
    let text = update.try_build().expect("seven operations");
    assert!(!text.contains("DROP ALL"), "{text}");
    check_update_syntax(&text).expect("valid");
}

fn time(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).expect("time")
}

#[test]
fn queries_without_text_are_valid() {
    for query in [
        SparqlTemplates::find_all_statutes(),
        SparqlTemplates::find_with_age_condition(),
        SparqlTemplates::find_all_effects(),
        SparqlTemplates::find_with_discretion(),
        SparqlTemplates::count_by_effect_type(),
        SparqlTemplates::construct_all_statutes_summary(),
        SparqlTemplates::construct_provenance_graph(),
        SparqlTemplates::construct_temporal_validity_graph(),
        SparqlTemplates::find_distinct_jurisdictions(),
        SparqlTemplates::count_statutes_per_jurisdiction(),
        JurisdictionQuery::find_all(),
        JurisdictionQuery::containing_point(f64::NAN, 1e300),
        JurisdictionQuery::in_bounding_box(0.0, 0.0, f64::INFINITY, 1.0),
        JurisdictionQuery::jurisdiction_hierarchy(),
        JurisdictionQuery::by_area_size(Some(f64::NAN), Some(1e20)),
        JurisdictionDistance::nearest_jurisdictions(1.0, 2.0, 3),
        GeoSparqlQuery::jurisdictions_containing_point(1.0, 2.0).build(),
        RegulationApplicability::applicable_at_point(1.0, 2.0),
        RegulationApplicability::overlapping_regulations(),
        TimeAwareQuery::valid_at(time(0)),
        TimeAwareQuery::changes_during(&TimePeriod::ongoing(time(0))),
        TimeAwareQuery::changed_between(time(0), time(1)),
        TimeAwareQuery::current_state(),
    ] {
        check_query_syntax(&query).unwrap_or_else(|e| panic!("{e}\n{query}"));
    }
}

fn run(triples: &[Triple], query: &str) -> Vec<Vec<String>> {
    let data = Dataset::from_triples(triples, &Namespaces::default()).expect("data");
    match data.query_with(query, &QueryOptions::new()) {
        Ok(QueryResults::Solutions(s)) => s
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|v| match v {
                        None => "-".to_string(),
                        Some(RdfValue::Uri(t)) => t.rsplit('/').next().unwrap_or(t).to_string(),
                        Some(
                            RdfValue::Literal(t, _)
                            | RdfValue::TypedLiteral(t, _)
                            | RdfValue::BlankNode(t),
                        ) => t.clone(),
                    })
                    .collect()
            })
            .collect(),
        other => panic!("{query}\n{other:?}"),
    }
}

fn first(rows: Vec<Vec<String>>) -> Vec<String> {
    let mut first: Vec<_> = rows.into_iter().map(|row| row[0].clone()).collect();
    first.sort();
    first
}

#[test]
fn templates_answer_from_an_export() {
    let age = |value| Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value,
    };
    let id = "§ 1 \"a\"";
    let law = Statute::new(id, "Law", Effect::new(EffectType::Grant, "Right"))
        .with_jurisdiction("JP")
        .with_precondition(Condition::And(
            Box::new(Condition::Not(Box::new(age(65)))),
            Box::new(age(18)),
        ))
        .with_exception(StatuteException::new("e", "but", age(20)));
    let other =
        Statute::new("e", "Other", Effect::new(EffectType::Revoke, "Loss")).with_jurisdiction("FR");
    let text = LodExporter::new(RdfFormat::NTriples)
        .export_batch(&[law, other])
        .expect("export");
    let data = crate::rdf_io::parse(RdfFormat::NTriples, &text, None).expect("parse");

    let titles = |query: &str| -> Vec<String> {
        run(&data, query)
            .into_iter()
            .map(|row| row[1].clone())
            .collect()
    };
    assert_eq!(
        titles(&SparqlTemplates::find_by_jurisdiction("JP")),
        ["Law"]
    );
    assert_eq!(
        titles(&SparqlTemplates::find_by_effect_type("RevokeEffect")),
        ["Other"]
    );
    assert_eq!(
        titles(&SparqlTemplates::find_statutes_by_effect_type_path(
            "GrantEffect"
        )),
        ["Law"]
    );
    let nested = run(&data, &SparqlTemplates::find_all_nested_conditions(id));
    let conditions: std::collections::HashSet<_> =
        nested.iter().map(|r| format!("{r:?}")).collect();
    // And, Not and two ages, each with the general and its own class.
    assert_eq!(conditions.len(), nested.len());
    let ages = nested
        .iter()
        .filter(|r| r[1].ends_with("AgeCondition"))
        .count();
    assert_eq!(ages, 2, "{nested:?}");
    assert_eq!(
        run(&data, &SparqlTemplates::find_condition_operands(id)).len(),
        3
    );

    let dataset = Dataset::from_triples(&data, &Namespaces::default()).expect("data");
    let graph = |query: &str| match dataset.query(query) {
        Ok(QueryResults::Graph(triples)) => triples,
        other => panic!("{other:?}"),
    };
    let part = graph(&SparqlTemplates::construct_statute_subgraph(id));
    let back = crate::statute_rdf::statutes_from_triples(&part, &Namespaces::default());
    let back = back.expect("a whole statute");
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].exceptions.len(), 1);
    assert_eq!(back[0].preconditions.len(), 1);
    let hierarchy = graph(&SparqlTemplates::construct_condition_hierarchy(id));
    assert_eq!(
        hierarchy
            .iter()
            .filter(|t| t.predicate.ends_with("#value"))
            .count(),
        2
    );
}

fn square(from: f64, to: f64) -> Geometry {
    Geometry::polygon(&[(from, from), (to, from), (to, to), (from, to), (from, from)])
}

#[test]
fn places_are_found() {
    let place = |name: &str, kind: &str, boundary| {
        Jurisdiction::new(format!("https://example.org/{name}"), name, kind, boundary)
    };
    let mut data = Vec::new();
    data.extend(place("land", "country", square(0.0, 4.0)).to_triples());
    let city = place("city", "city", square(1.0, 2.0)).with_parent("https://example.org/land");
    data.extend(city.to_triples());
    let next = Geometry::multi_polygon(&[vec![
        (4.0, 0.0),
        (8.0, 0.0),
        (8.0, 4.0),
        (4.0, 4.0),
        (4.0, 0.0),
    ]]);
    data.extend(place("next", "country", next).to_triples());
    let find = |query: &str| first(run(&data, query));
    assert_eq!(find(&JurisdictionQuery::find_by_type("city")), ["city"]);
    assert_eq!(
        find(&JurisdictionQuery::containing_point(1.5, 1.5)),
        ["city", "land"]
    );
    assert_eq!(
        find(&JurisdictionQuery::within_jurisdiction(
            "https://example.org/land"
        )),
        ["city"]
    );
    assert_eq!(
        find(&JurisdictionQuery::neighboring_jurisdictions(
            "https://example.org/land"
        )),
        ["next"]
    );
    assert_eq!(
        find(&JurisdictionQuery::in_bounding_box(5.0, 1.0, 6.0, 2.0)),
        ["next"]
    );
    assert_eq!(
        find(&JurisdictionQuery::by_area_size(None, Some(5e10))),
        ["city"]
    );
    assert_eq!(
        run(
            &data,
            &JurisdictionDistance::nearest_jurisdictions(9.0, 1.0, 1)
        )[0][0],
        "next"
    );
    let far = run(
        &data,
        &JurisdictionDistance::distance_query(
            "https://example.org/city",
            "https://example.org/next",
        ),
    );
    // Two degrees of longitude close to the equator.
    let metres: f64 = far[0][0].parse().expect("a number");
    assert!((metres - 222_300.0).abs() < 500.0, "{metres}");
    let query = GeoSparqlQuery::jurisdictions_containing_point(1.5, 1.5).build();
    assert_eq!(find(&query), ["city", "land"]);
}

#[test]
fn regulations_are_found() {
    let mut data = Vec::new();
    for (name, from, to) in [("a", 0.0, 2.0), ("b", 1.0, 3.0), ("c", 7.0, 8.0)] {
        let rule = format!("https://example.org/rule-{name}");
        let zone = LegalZone::new(
            format!("https://example.org/{name}"),
            name,
            name,
            square(from, to),
            "https://example.org/land",
        )
        .with_regulation(rule.clone());
        data.extend(zone.to_triples());
        data.push(Triple {
            subject: rule,
            predicate: "dcterms:title".to_string(),
            object: RdfValue::string(name),
        });
    }
    let at = RegulationApplicability::applicable_at_point(0.5, 0.5);
    assert_eq!(first(run(&data, &at)), ["a"]);
    // On the border.
    let at = RegulationApplicability::applicable_at_point(0.0, 0.5);
    assert_eq!(first(run(&data, &at)), ["a"]);
    let all = RegulationApplicability::regulations_in_jurisdiction("https://example.org/land");
    assert_eq!(run(&data, &all).len(), 3);
    let both = run(&data, &RegulationApplicability::overlapping_regulations());
    assert_eq!(both, [["a", "b", "rule-a", "rule-b"]]);
    let zones = GeoSparqlQuery::zones_intersecting_geometry("POINT (7.5 7.5)").build();
    assert_eq!(first(run(&data, &zones)), ["c"]);
}

#[test]
fn assertions_are_found_by_their_time() {
    let mut graph = TemporalGraph::new("https://example.org/");
    let mut add =
        |name: &str, value: &str, valid: (i64, Option<i64>), recorded: (i64, Option<i64>)| {
            let triple = Triple {
                subject: format!("https://example.org/{name}"),
                predicate: "legalis:status".to_string(),
                object: RdfValue::string(value),
            };
            let period = |(from, to): (i64, Option<i64>)| TimePeriod::new(time(from), to.map(time));
            graph.add_triple(
                TemporalTriple::new(triple)
                    .with_valid_time(period(valid))
                    .with_transaction_time(period(recorded)),
            );
        };
    add("law", "draft", (0, Some(100)), (0, Some(50)));
    add("law", "in force", (100, None), (60, None));
    add("law", "contested", (90, Some(110)), (70, None));
    add("lawful", "x", (0, None), (0, None));
    let mut data = graph.to_rdfstar_triples();
    assert_eq!(data, graph.to_rdfstar_triples());
    // The form survives a round trip, which the quoted text did not.
    let text =
        crate::rdf_io::write(RdfFormat::Turtle, &data, &Namespaces::default()).expect("write");
    let read = crate::rdf_io::parse(RdfFormat::Turtle, &text, None).expect("parse");
    let objects = |query: &str, column: usize| {
        let mut found: Vec<_> = run(&read, query)
            .into_iter()
            .map(|row| row[column].clone())
            .collect();
        found.sort();
        found
    };
    for at in [0, 95, 100, 200] {
        let mut expected: Vec<_> = graph
            .query_at_time(time(at))
            .iter()
            .map(|t| match &t.triple.object {
                RdfValue::Literal(text, _) => text.clone(),
                other => panic!("{other:?}"),
            })
            .collect();
        expected.sort();
        assert_eq!(
            objects(&TimeAwareQuery::valid_at(time(at)), 2),
            expected,
            "{at}"
        );
    }
    let changes = run(
        &read,
        &TimeAwareQuery::changes_during(&TimePeriod::new(time(40), Some(time(65)))),
    );
    let changes: Vec<_> = changes
        .iter()
        .map(|r| (r[2].as_str(), r[4].as_str()))
        .collect();
    assert_eq!(changes, [("draft", "deletion"), ("in force", "addition")]);
    // The subject is compared whole, not as the start of a text.
    let law = "https://example.org/law";
    assert_eq!(
        objects(&TimeAwareQuery::history_of(law), 1),
        ["contested", "draft", "in force"]
    );
    assert_eq!(
        run(&read, &TimeAwareQuery::overlapping_validities(law)).len(),
        2
    );
    assert_eq!(
        objects(&TimeAwareQuery::current_state(), 2),
        ["in force", "x"]
    );
    let mut between: Vec<_> = run(&read, &TimeAwareQuery::changed_between(time(10), time(200)))
        .into_iter()
        .map(|r| format!("{} {}", r[3], r[2]))
        .collect();
    between.sort();
    assert_eq!(between, ["added in force", "removed draft"]);

    for (predicate, object) in [
        (
            "eli:realizes",
            RdfValue::Uri("https://example.org/act".to_string()),
        ),
        ("dcterms:title", RdfValue::string("Act")),
    ] {
        data.push(Triple {
            subject: law.to_string(),
            predicate: predicate.to_string(),
            object,
        });
    }
    let versions = run(
        &data,
        &TimeAwareQuery::statute_versions("https://example.org/act"),
    );
    assert_eq!(versions.len(), 3);
    assert!(versions.iter().all(|r| r[0] == "law" && r[3] == "Act"));
}
