use super::*;
use crate::{LodExporter, Namespaces, RdfFormat, RdfValue, Triple, rdf_io};
use chrono::{DateTime, NaiveDate};
use legalis_core::{
    Condition, Effect, MAX_CONDITION_DEPTH, Statute, StatuteException, TemporalValidity,
};

fn day(year: i32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, 4, 1).expect("date")
}

/// One condition of every kind.
fn all_conditions() -> Vec<Condition> {
    let age = Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    };
    vec![
        age.clone(),
        Condition::Income {
            operator: ComparisonOp::LessThan,
            value: u64::MAX,
        },
        Condition::HasAttribute {
            key: "a \"b\"".into(),
        },
        Condition::AttributeEquals {
            key: "status".into(),
            value: "有効".into(),
        },
        Condition::DateRange {
            start: Some(day(2020)),
            end: None,
        },
        Condition::Geographic {
            region_type: RegionType::PostalCode,
            region_id: "100-0001".into(),
        },
        Condition::EntityRelationship {
            relationship_type: RelationshipType::Guardian,
            target_entity_id: Some("x".into()),
        },
        Condition::ResidencyDuration {
            operator: ComparisonOp::GreaterThan,
            months: 12,
        },
        Condition::Duration {
            operator: ComparisonOp::NotEqual,
            value: 5,
            unit: DurationUnit::Weeks,
        },
        Condition::Percentage {
            operator: ComparisonOp::LessOrEqual,
            value: 25,
            context: "ownership".into(),
        },
        Condition::SetMembership {
            attribute: "status".into(),
            values: vec!["b".into(), "a".into(), "b".into()],
            negated: true,
        },
        Condition::Pattern {
            attribute: "plate".into(),
            pattern: r"^\d+\\".into(),
            negated: false,
        },
        Condition::Calculation {
            formula: "income * 0.2".into(),
            operator: ComparisonOp::Equal,
            value: 0.1 + 0.2,
        },
        Condition::Composite {
            conditions: vec![
                (0.25, Box::new(age.clone())),
                (1e-30, Box::new(age.clone())),
            ],
            threshold: 0.5,
        },
        Condition::Threshold {
            attributes: vec![("z".into(), 1.0), ("a".into(), -0.5)],
            operator: ComparisonOp::GreaterThan,
            value: 1e21,
        },
        Condition::Fuzzy {
            attribute: "height".into(),
            membership_points: vec![(0.0, 0.0), (2.0, 1.0)],
            min_membership: 0.5,
        },
        Condition::Probabilistic {
            condition: Box::new(age.clone()),
            probability: 0.9,
            threshold: 0.1,
        },
        Condition::Temporal {
            base_value: 1.5,
            reference_time: -7,
            rate: -0.01,
            operator: ComparisonOp::LessThan,
            target_value: 3.0,
        },
        Condition::And(
            Box::new(Condition::Not(Box::new(age.clone()))),
            Box::new(Condition::Or(Box::new(age.clone()), Box::new(age))),
        ),
        Condition::Custom {
            description: "a judge decides".into(),
        },
    ]
}

fn full_statute() -> Statute {
    let at = |text| DateTime::parse_from_rfc3339(text).expect("time").to_utc();
    let mut statute = Statute::new(
        "民法/§ 1 <x>",
        "Civil \"Code\"",
        Effect::new(EffectType::MonetaryTransfer, "pays")
            .with_parameter("rate", "0.2")
            .with_parameter("amount", "10"),
    );
    statute.preconditions = all_conditions();
    statute.exceptions = all_conditions()
        .into_iter()
        .enumerate()
        .map(|(i, c)| StatuteException::new(format!("e{i}"), format!("exception {i}"), c))
        .collect();
    statute.discretion_logic = Some("weigh the interests".into());
    statute.temporal_validity = TemporalValidity {
        effective_date: Some(day(2020)),
        expiry_date: Some(day(2030)),
        enacted_at: Some(at("2019-01-02T03:04:05.678901234Z")),
        amended_at: Some(at("2021-01-02T03:04:05Z")),
    };
    statute.version = 7;
    statute.jurisdiction = Some("JP".into());
    statute.derives_from = vec!["b/c".into(), "a d".into()];
    statute.applies_to = vec!["person".into(), "company".into()];
    statute
}

fn same(a: &Statute, b: &Statute) {
    // Every field, through the exhaustive serialized form.
    let value = |s: &Statute| serde_json::to_value(s).expect("json");
    assert_eq!(value(a), value(b));
}

#[test]
fn a_statute_survives_every_format() {
    let law = full_statute();
    let namespaces = Namespaces::default();
    for format in RdfFormat::all_formats() {
        let text = LodExporter::new(format)
            .with_ontologies(true)
            .export(&law)
            .expect("export");
        let quads = rdf_io::parse_quads(format, &text, None).expect("parse");
        let triples: Vec<Triple> = quads.into_iter().map(|q| q.triple).collect();
        let back = statutes_from_triples(&triples, &namespaces).expect("read");
        assert_eq!(back.len(), 1, "{format:?}");
        same(&back[0], &law);
    }
}

#[test]
fn a_batch_keeps_statutes_apart() {
    // The identifiers contain each other.
    let laws: Vec<Statute> = ["law", "law-1", "law-10", "1"]
        .iter()
        .map(|id| {
            let mut law = Statute::new(*id, *id, Effect::new(EffectType::Grant, *id));
            law.exceptions.push(StatuteException::new(
                format!("exception of {id}"),
                "d",
                Condition::has_attribute(*id),
            ));
            law
        })
        .collect();
    for format in RdfFormat::all_formats() {
        let text = LodExporter::new(format)
            .export_batch(&laws)
            .expect("export");
        let quads = rdf_io::parse_quads(format, &text, None).expect("parse");
        if format == RdfFormat::TriG {
            for quad in &quads {
                let graph = quad.graph.as_deref().expect("graph");
                let id = graph.rsplit('/').next().expect("id");
                let about = &quad.triple.subject;
                assert!(
                    about.split('/').any(|part| part == id),
                    "{about} in {graph}"
                );
            }
        }
        let triples: Vec<Triple> = quads.into_iter().map(|q| q.triple).collect();
        let back = statutes_from_triples(&triples, &Namespaces::default()).expect("read");
        assert_eq!(back.len(), laws.len());
        for (a, b) in back.iter().zip(&laws) {
            same(a, b);
        }
    }
}

#[test]
fn two_statutes_with_one_id_are_refused() {
    let one = Statute::new("x", "One", Effect::new(EffectType::Grant, "e"));
    let two = Statute::new("x", "Two", Effect::new(EffectType::Grant, "e"));
    let exporter = LodExporter::new(RdfFormat::Turtle);
    assert!(exporter.export_batch(&[one.clone(), two]).is_err());
    assert!(exporter.export_batch(&[one.clone(), one]).is_ok());
}

#[test]
fn a_lost_statement_is_an_error() {
    let law = full_statute();
    let triples = LodExporter::new(RdfFormat::Turtle)
        .statute_to_triples(&law)
        .expect("triples");
    let namespaces = Namespaces::default();
    let refuses = |what: &str, triples: &[Triple]| {
        assert!(
            statutes_from_triples(triples, &namespaces).is_err(),
            "{what} went unnoticed"
        );
    };
    for predicate in [
        "legalis:operator",
        "legalis:index",
        "legalis:hasCondition",
        "legalis:leftOperand",
        "legalis:negated",
        "legalis:effectType",
    ] {
        let at = triples
            .iter()
            .position(|t| t.predicate == predicate)
            .expect(predicate);
        let mut damaged = triples.clone();
        damaged.remove(at);
        refuses(predicate, &damaged);
    }
    // One exception fewer leaves a gap in the numbering.
    let mut damaged = triples.clone();
    let at = damaged
        .iter()
        .position(|t| t.predicate == "legalis:hasException")
        .expect("exception");
    damaged.remove(at);
    refuses("an exception", &damaged);
}

#[test]
fn a_condition_graph_with_a_loop_is_refused() {
    let mut law = Statute::new("x", "X", Effect::new(EffectType::Grant, "e"));
    law.preconditions = vec![Condition::Not(Box::new(Condition::has_attribute("a")))];
    let mut triples = LodExporter::new(RdfFormat::Turtle)
        .statute_to_triples(&law)
        .expect("triples");
    let node = triples
        .iter()
        .find(|t| t.predicate == "legalis:operand")
        .map(|t| t.subject.clone())
        .expect("operand");
    for t in &mut triples {
        if t.predicate == "legalis:operand" {
            t.object = RdfValue::Uri(node.clone());
        }
    }
    assert!(statutes_from_triples(&triples, &Namespaces::default()).is_err());
}

#[test]
fn nesting_is_limited() {
    let nested = |depth: usize| {
        (0..depth).fold(Condition::has_attribute("a"), |c, _| {
            Condition::Not(Box::new(c))
        })
    };
    let mut law = Statute::new("x", "X", Effect::new(EffectType::Grant, "e"));
    law.preconditions = vec![nested(MAX_CONDITION_DEPTH)];
    let triples = LodExporter::new(RdfFormat::Turtle)
        .statute_to_triples(&law)
        .expect("the deepest condition allowed");
    let back = statutes_from_triples(&triples, &Namespaces::default()).expect("read");
    assert_eq!(back[0].preconditions, law.preconditions);
    law.preconditions = vec![nested(MAX_CONDITION_DEPTH + 1)];
    assert!(LodExporter::new(RdfFormat::Turtle).export(&law).is_err());
    let deep = nested(200_000);
    assert!(condition_triples("https://example.org/c", &deep).is_err());
    deep.drop_deep();
}

#[test]
fn the_shex_schema_has_every_kind_of_condition() {
    let schema = crate::shex::ShexSchemaGenerator::new().generate_statute_schema();
    let mut classes = std::collections::BTreeSet::new();
    for condition in all_conditions() {
        let triples = condition_triples("https://example.org/c", &condition).expect("triples");
        let class = triples
            .iter()
            .filter(|t| t.subject == "https://example.org/c" && t.predicate == "rdf:type")
            .filter_map(|t| match &t.object {
                RdfValue::Uri(class) if class != "legalis:Condition" => Some(class.clone()),
                _ => None,
            })
            .next()
            .expect("a class of its own");
        let name = class.trim_start_matches("legalis:").to_string();
        let shape = schema
            .split("\n\n")
            .find(|shape| shape.starts_with(&format!("<{name}Shape> {{")))
            .unwrap_or_else(|| panic!("no shape for {name}"));
        for triple in triples.iter().filter(|t| t.predicate.contains(':')) {
            let known = shape.contains(&format!("{} ", triple.predicate));
            let own = triple.subject == "https://example.org/c";
            assert!(
                !own || triple.predicate == "rdf:type" || known,
                "{name}: {triple:?}"
            );
        }
        assert!(schema.contains(&format!("@<{name}Shape>")));
        // Those of the operands as well.
        classes.extend(
            triples
                .iter()
                .filter(|t| t.predicate == "rdf:type")
                .filter_map(|t| match &t.object {
                    RdfValue::Uri(class) if class != "legalis:Condition" => Some(class.clone()),
                    _ => None,
                }),
        );
    }
    assert_eq!(
        classes.len(),
        schema.matches("a [ legalis:Condition ]").count()
    );
    assert!(schema.contains("legalis:hasException @<ExceptionShape>"));
}
