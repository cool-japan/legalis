//! Tests of the reasoner.

use super::*;
use crate::{RdfFormat, RdfValue, rdf_io};
use chrono::TimeZone;
use legalis_core::clock::FixedClock;
use proptest::prelude::*;

#[test]
fn test_transitivity_rule() {
    let triples = vec![
        Triple {
            subject: "A".to_string(),
            predicate: "rdfs:subClassOf".to_string(),
            object: RdfValue::Uri("B".to_string()),
        },
        Triple {
            subject: "B".to_string(),
            predicate: "rdfs:subClassOf".to_string(),
            object: RdfValue::Uri("C".to_string()),
        },
    ];

    let engine = ReasoningEngine::new();
    let inferred = engine.reason(&triples).unwrap();

    // Should infer A subClassOf C
    assert!(inferred.iter().any(|t| {
        t.subject == "A"
            && t.predicate == "rdfs:subClassOf"
            && matches!(&t.object, RdfValue::Uri(u) if u == "C")
    }));
}

#[test]
fn test_symmetric_property_rule() {
    let triples = vec![Triple {
        subject: "A".to_string(),
        predicate: "owl:sameAs".to_string(),
        object: RdfValue::Uri("B".to_string()),
    }];

    let inferred = ReasoningEngine::new().reason(&triples).unwrap();

    // Should infer B sameAs A
    assert!(inferred.iter().any(|t| {
        t.subject == "B"
            && t.predicate == "owl:sameAs"
            && matches!(&t.object, RdfValue::Uri(u) if u == "A")
    }));
}

#[test]
fn test_subclass_rule() {
    let triples = vec![
        Triple {
            subject: "legalis:Statute".to_string(),
            predicate: "rdfs:subClassOf".to_string(),
            object: RdfValue::Uri("eli:LegalResource".to_string()),
        },
        Triple {
            subject: "statute:1".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:Statute".to_string()),
        },
    ];

    let inferred = ReasoningEngine::new().reason(&triples).unwrap();

    // Should infer statute:1 type LegalResource
    assert!(inferred.iter().any(|t| {
        t.subject == "statute:1"
            && t.predicate == "rdf:type"
            && matches!(&t.object, RdfValue::Uri(u) if u == "eli:LegalResource")
    }));
}

#[test]
fn test_reasoning_fixed_point() {
    let triples = vec![
        Triple {
            subject: "A".to_string(),
            predicate: "rdfs:subClassOf".to_string(),
            object: RdfValue::Uri("B".to_string()),
        },
        Triple {
            subject: "B".to_string(),
            predicate: "rdfs:subClassOf".to_string(),
            object: RdfValue::Uri("C".to_string()),
        },
    ];

    let engine = ReasoningEngine::new();
    let inferred = engine.reason(&triples).unwrap();

    // Should reach fixed point and not generate duplicates
    let a_to_c_count = inferred
        .iter()
        .filter(|t| {
            t.subject == "A"
                && t.predicate == "rdfs:subClassOf"
                && matches!(&t.object, RdfValue::Uri(u) if u == "C")
        })
        .count();

    assert_eq!(a_to_c_count, 1);
}

#[test]
fn test_explanation_generation() {
    let triples = vec![Triple {
        subject: "A".to_string(),
        predicate: "owl:sameAs".to_string(),
        object: RdfValue::Uri("B".to_string()),
    }];

    let engine = ReasoningEngine::new();

    let inferred_triple = Triple {
        subject: "B".to_string(),
        predicate: "owl:sameAs".to_string(),
        object: RdfValue::Uri("A".to_string()),
    };

    let explanations = engine.explain(&inferred_triple, &triples);
    assert!(!explanations.is_empty());
}

#[test]
fn test_legal_inheritance_rule() {
    let triples = vec![
        Triple {
            subject: "statute:1".to_string(),
            predicate: "legalis:references".to_string(),
            object: RdfValue::Uri("statute:2".to_string()),
        },
        Triple {
            subject: "statute:2".to_string(),
            predicate: "eli:jurisdiction".to_string(),
            object: RdfValue::string("EU"),
        },
    ];

    let inferred = ReasoningEngine::new().reason(&triples).unwrap();

    // Should inherit jurisdiction from referenced statute
    assert!(
        inferred
            .iter()
            .any(|t| { t.subject == "statute:1" && t.predicate == "eli:jurisdiction" })
    );
}

#[test]
fn test_reason_all() {
    let triples = vec![Triple {
        subject: "A".to_string(),
        predicate: "owl:sameAs".to_string(),
        object: RdfValue::Uri("B".to_string()),
    }];

    let engine = ReasoningEngine::new();
    let all = engine.reason_all(&triples).unwrap();

    // Should include both original and inferred
    assert!(all.len() > triples.len());
}

const PREFIXES: &str = "
@prefix : <https://x.example/> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix skos: <http://www.w3.org/2004/02/skos/core#> .
@prefix geo: <http://www.opengis.net/ont/geosparql#> .
@prefix eli: <http://data.europa.eu/eli/ontology#> .
@prefix legalis: <https://legalis.dev/ontology#> .
";

fn graph(turtle: &str) -> Vec<Triple> {
    rdf_io::parse(RdfFormat::Turtle, &format!("{PREFIXES}{turtle}"), None).unwrap()
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

fn infer(turtle: &str) -> Inference {
    ReasoningEngine::new()
        .as_of(day("2026-06-01"))
        .infer(&graph(turtle))
        .unwrap()
}

/// With prefixes wherever there is one.
fn short(triples: &[Triple]) -> Vec<Triple> {
    let prefixes = rdf_io::PrefixMap::new(&crate::Namespaces::default()).unwrap();
    triples.iter().map(|t| prefixes.compact_triple(t)).collect()
}

/// Every triple of `expected` follows from `turtle`, whichever triple comes
/// first in the graph.
fn follows(turtle: &str, expected: &str) {
    let mut given = graph(turtle);
    for _ in 0..given.len().min(12) {
        given.rotate_left(1);
        let engine = ReasoningEngine::new().as_of(day("2026-06-01"));
        let inferred = short(&engine.reason(&given).unwrap());
        for triple in short(&graph(expected)) {
            assert!(
                inferred.contains(&triple),
                "{triple:?} is not in {inferred:?}"
            );
        }
    }
}

fn follows_not(turtle: &str, unexpected: &str) {
    let inferred = short(&infer(turtle).inferred);
    for triple in short(&graph(unexpected)) {
        assert!(!inferred.contains(&triple), "{triple:?}");
    }
}

#[test]
fn a_type_goes_up_through_an_inferred_subclass() {
    follows(
        ":p rdfs:domain :A . :A rdfs:subClassOf :B . :B rdfs:subClassOf :C .
         :C owl:equivalentClass :D . :D rdfs:subClassOf :E . :x :p :y .",
        ":x a :A, :B, :C, :D, :E . :A rdfs:subClassOf :E .",
    );
    // A chain much longer than the ten iterations of before.
    let mut long = String::from(":x a :c0 .");
    for n in 0..100 {
        long.push_str(&format!(":c{n} rdfs:subClassOf :c{} .", n + 1));
    }
    let end = RdfValue::Uri("https://x.example/c100".to_string());
    let inferred = infer(&long).inferred;
    assert!(
        inferred
            .iter()
            .any(|t| t.subject == "https://x.example/x" && t.object == end)
    );
}

#[test]
fn each_rule_about_properties_and_equality_applies() {
    for (given, expected) in [
        (
            ":a owl:sameAs :b . :b owl:sameAs :c .",
            ":c owl:sameAs :a .",
        ),
        (
            ":a owl:sameAs :b . :a :p :x . :y :q :a .",
            ":b :p :x . :y :q :b .",
        ),
        (":p owl:sameAs :q . :x :p :y .", ":x :q :y ."),
        (":p rdfs:range :C . :x :p :y .", ":y a :C ."),
        (
            ":p a owl:FunctionalProperty . :x :p :a, :b .",
            ":a owl:sameAs :b .",
        ),
        (
            ":p a owl:InverseFunctionalProperty . :a :p :x . :b :p :x .",
            ":a owl:sameAs :b .",
        ),
        (":p a owl:SymmetricProperty . :x :p :y .", ":y :p :x ."),
        (
            ":p a owl:TransitiveProperty . :a :p :b . :b :p :c . :c :p :d .",
            ":a :p :d .",
        ),
        (
            ":p rdfs:subPropertyOf :q . :q rdfs:subPropertyOf :r . :x :p 1 .",
            ":x :r 1 .",
        ),
        (
            ":p owl:equivalentProperty :q . :x :p :y . :z :q :y .",
            ":x :q :y . :z :p :y .",
        ),
        (
            ":p owl:inverseOf :q . :x :p :y . :z :q :y .",
            ":y :q :x . :y :p :z .",
        ),
        (
            ":uncle owl:propertyChainAxiom ( :parent :parent :brother ) .
             :a :parent :b . :b :parent :c . :c :brother :d .",
            ":a :uncle :d .",
        ),
        (
            ":Act owl:hasKey ( :number :year ) . :a a :Act ; :number 5 ; :year 2020 .
             :b a :Act ; :number 5 ; :year 2020 .",
            ":a owl:sameAs :b .",
        ),
        // A subproperty and a transitive property together.
        (
            ":p a owl:TransitiveProperty . :q rdfs:subPropertyOf :p .
             :a :q :b . :b :q :c .",
            ":a :p :c .",
        ),
    ] {
        follows(given, expected);
    }
    follows_not(
        ":Act owl:hasKey ( :number :year ) . :a a :Act ; :number 5 ; :year 2020 .
         :b a :Act ; :number 5 ; :year 2021 .",
        ":a owl:sameAs :b .",
    );
}

#[test]
fn each_rule_about_classes_applies() {
    for (given, expected) in [
        (
            ":C owl:intersectionOf ( :A :B ) . :x a :A, :B . :y a :C .",
            ":x a :C . :y a :A, :B . :C rdfs:subClassOf :A, :B .",
        ),
        (
            ":C owl:unionOf ( :A :B ) . :x a :B .",
            ":x a :C . :A rdfs:subClassOf :C .",
        ),
        (":C owl:oneOf ( :a :b ) .", ":a a :C . :b a :C ."),
        (
            ":R owl:someValuesFrom :C ; owl:onProperty :p . :x :p :y . :y a :C .",
            ":x a :R .",
        ),
        (
            ":R owl:someValuesFrom owl:Thing ; owl:onProperty :p . :x :p :y .",
            ":x a :R .",
        ),
        (
            ":R owl:someValuesFrom xsd:integer ; owl:onProperty :p . :x :p 1 .",
            ":x a :R .",
        ),
        (
            ":R owl:allValuesFrom :C ; owl:onProperty :p . :x a :R ; :p :y .",
            ":y a :C .",
        ),
        (
            ":R owl:hasValue :v ; owl:onProperty :p . :x a :R . :y :p :v .",
            ":x :p :v . :y a :R .",
        ),
        // The number may be written with another datatype.
        (
            ":R owl:maxCardinality 1 ; owl:onProperty :p . :x a :R ; :p :a, :b .",
            ":a owl:sameAs :b .",
        ),
        (
            ":R owl:maxQualifiedCardinality 1 ; owl:onProperty :p ; owl:onClass :C .
             :x a :R ; :p :a, :b, :c . :a a :C . :b a :C .",
            ":a owl:sameAs :b .",
        ),
        (
            ":R owl:someValuesFrom :A ; owl:onProperty :p .
             :S owl:someValuesFrom :B ; owl:onProperty :p . :A rdfs:subClassOf :B .",
            ":R rdfs:subClassOf :S .",
        ),
        (
            ":A rdfs:subClassOf :B . :B rdfs:subClassOf :A .",
            ":A owl:equivalentClass :B .",
        ),
        // The list of the class is only complete after a conclusion.
        (
            ":C owl:unionOf :l . :l rdf:first :A . :m owl:sameAs :l .
             :m rdf:rest rdf:nil . :x a :A .",
            ":x a :C .",
        ),
    ] {
        follows(given, expected);
    }
    follows_not(
        ":R owl:someValuesFrom xsd:integer ; owl:onProperty :p . :x :p 1.5 .",
        ":x a :R .",
    );
    follows_not(
        ":R owl:maxQualifiedCardinality 1 ; owl:onProperty :p ; owl:onClass :C .
         :x a :R ; :p :a, :b . :a a :C .",
        ":a owl:sameAs :b .",
    );
}

#[test]
fn contradictions_are_found() {
    for (rule, given) in [
        ("eq-diff1", ":a owl:sameAs :b . :b owl:differentFrom :a ."),
        ("eq-diff1", ":a owl:differentFrom :a ."),
        (
            "eq-diff2",
            "[ a owl:AllDifferent ; owl:members ( :a :b :c ) ] . :a owl:sameAs :c .",
        ),
        (
            "eq-diff3",
            "[ a owl:AllDifferent ; owl:distinctMembers ( :a :b ) ] . :a owl:sameAs :b .",
        ),
        ("prp-irp", ":p a owl:IrreflexiveProperty . :x :p :x ."),
        (
            "prp-asyp",
            ":p a owl:AsymmetricProperty . :x :p :y . :y :p :x .",
        ),
        (
            "prp-pdw",
            ":p owl:propertyDisjointWith :q . :x :p :y ; :q :y .",
        ),
        (
            "prp-adp",
            "[ a owl:AllDisjointProperties ; owl:members ( :o :p :q ) ] . :x :p :y ; :q :y .",
        ),
        (
            "prp-npa1",
            "[ owl:sourceIndividual :x ; owl:assertionProperty :p ; owl:targetIndividual :y ] .
             :x :p :y .",
        ),
        (
            "prp-npa2",
            "[ owl:sourceIndividual :x ; owl:assertionProperty :p ; owl:targetValue 1 ] .
             :x :p 1 .",
        ),
        ("cls-nothing2", ":x a owl:Nothing ."),
        ("cls-com", ":A owl:complementOf :B . :x a :A, :B ."),
        (
            "cls-maxc1",
            ":R owl:maxCardinality 0 ; owl:onProperty :p . :x a :R ; :p :y .",
        ),
        (
            "cls-maxqc1",
            ":R owl:maxQualifiedCardinality 0 ; owl:onProperty :p ; owl:onClass :C .
             :x a :R ; :p :y . :y a :C .",
        ),
        (
            "cls-maxqc2",
            ":R owl:maxQualifiedCardinality 0 ; owl:onProperty :p ; owl:onClass owl:Thing .
             :x a :R ; :p :y .",
        ),
        ("cax-dw", ":A owl:disjointWith :B . :x a :A, :B ."),
        (
            "cax-adc",
            "[ a owl:AllDisjointClasses ; owl:members ( :A :B :C ) ] . :x a :A, :C .",
        ),
        ("dt-diff", ":p a owl:FunctionalProperty . :x :p 1, 2 ."),
        ("dt-not-type", ":p rdfs:range xsd:integer . :x :p \"one\" ."),
        (
            "dt-not-type",
            ":p rdfs:range xsd:integer . :x :p \"one\"^^xsd:integer .",
        ),
    ] {
        let found = infer(given).contradictions;
        assert!(
            found
                .iter()
                .any(|c| c.rule == rule && !c.triples.is_empty()),
            "{rule}: {found:?}"
        );
    }
    for given in [
        ":p a owl:FunctionalProperty . :x :p 1, 01, 1.0 .",
        ":A owl:disjointWith :B . :x a :A . :y a :B .",
        ":p rdfs:range xsd:decimal . :x :p 1 .",
        "[ a owl:AllDisjointClasses ; owl:members ( :A :B ) ] . :x a :A .",
    ] {
        let found = infer(given).contradictions;
        assert!(found.is_empty(), "{given}: {found:?}");
    }
}

#[test]
fn conclusions_that_say_nothing_are_not_told() {
    assert!(infer("").inferred.is_empty());
    let inferred = infer(":A a owl:Class . :x a :A ; :p 1 .").inferred;
    assert!(inferred.is_empty(), "{inferred:?}");
    // The type of a literal cannot be written.
    let inferred = infer(":p rdfs:range xsd:integer . :x :p 1 .").inferred;
    assert!(inferred.is_empty(), "{inferred:?}");
}

#[test]
fn prefixed_names_and_iris_are_the_same_terms() {
    let triple = |s: &str, p: &str, o: &str| Triple {
        subject: s.to_string(),
        predicate: p.to_string(),
        object: RdfValue::Uri(o.to_string()),
    };
    let triples = [
        triple(
            "legalis:Statute",
            "http://www.w3.org/2000/01/rdf-schema#subClassOf",
            "eli:LegalResource",
        ),
        triple("urn:x", "rdf:type", "https://legalis.dev/ontology#Statute"),
        triple(
            "urn:x",
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
            "eli:LegalResource",
        ),
    ];
    let engine = ReasoningEngine::new();
    assert_eq!(engine.reason(&triples[..2]).unwrap().len(), 1);
    let inferred = engine
        .reason(&graph(":A rdfs:subClassOf :B . :x a :A ."))
        .unwrap();
    let (kind, rest) = (&inferred[0].predicate, &inferred[1..]);
    assert_eq!(kind, "http://www.w3.org/1999/02/22-rdf-syntax-ns#type");
    assert!(rest.is_empty());
    // It is known already, in another spelling.
    assert!(engine.reason(&triples).unwrap().is_empty());
}

#[test]
fn places_and_related_concepts_have_the_meaning_of_their_vocabulary() {
    follows(
        ":district geo:sfWithin :city . :state geo:sfContains :city .
         :a skos:related :b .",
        ":district geo:sfWithin :state . :b skos:related :a .",
    );
    // The law of the state is not that of the city.
    follows_not(
        ":city geo:sfWithin :state . :act eli:jurisdiction :city .",
        ":act eli:jurisdiction :state .",
    );
}

#[test]
fn a_jurisdiction_comes_from_the_nearest_reference() {
    let given = ":a legalis:references :b . :b legalis:references :c, :d .
        :c eli:jurisdiction \"EU\" . :d legalis:references :e .
        :e eli:jurisdiction \"US\" .";
    follows(
        given,
        ":a eli:jurisdiction \"EU\" . :d eli:jurisdiction \"US\" .",
    );
    follows_not(
        given,
        ":a eli:jurisdiction \"US\" . :c eli:jurisdiction \"US\" .",
    );
    // A circle ends.
    assert!(
        infer(":a legalis:references :b . :b legalis:references :a .")
            .inferred
            .is_empty()
    );
}

#[test]
fn dates_decide_what_is_in_force() {
    let state = |dates: &str| {
        let given = format!(":act a legalis:Statute ; {dates} .");
        infer(&given)
            .inferred
            .into_iter()
            .find(|triple| triple.predicate.ends_with("in_force"))
            .map(|triple| triple.object)
    };
    let is = |name: &str| Some(RdfValue::Uri(name.to_string()));
    let date = |d: &str| format!("\"{d}\"^^xsd:date");
    let (yes, no) = (is(legal::IN_FORCE), is(legal::NOT_IN_FORCE));
    for (dates, expected) in [
        (format!("eli:date_document {}", date("2026-06-01")), &yes),
        (format!("eli:date_document {}", date("2026-06-02")), &no),
        // Both kinds of end name the last day in force.
        (
            format!(
                "eli:date_document {} ; legalis:expiryDate {}",
                date("2020-01-01"),
                date("2026-06-01")
            ),
            &yes,
        ),
        (
            format!(
                "eli:date_document {} ; legalis:expiryDate {}",
                date("2020-01-01"),
                date("2026-05-31")
            ),
            &no,
        ),
        (
            format!(
                "eli:first_date_entry_in_force {} ; eli:date_no_longer_in_force {}",
                date("2020-01-01"),
                date("2026-06-01")
            ),
            &yes,
        ),
        (
            format!(
                "eli:first_date_entry_in_force {} ; eli:date_no_longer_in_force {}",
                date("2020-01-01"),
                date("2026-05-31")
            ),
            &no,
        ),
        // The day of entry into force goes before that of the document.
        (
            format!(
                "eli:date_document {} ; eli:first_date_entry_in_force {}",
                date("2020-01-01"),
                date("2027-01-01")
            ),
            &no,
        ),
        // Nothing is said when it is not clear, or stated.
        (
            format!(
                "eli:date_document {}, {}",
                date("2020-01-01"),
                date("2027-01-01")
            ),
            &None,
        ),
        ("eli:date_document \"soon\"".to_string(), &None),
        (format!("legalis:expiryDate {}", date("2027-01-01")), &None),
        (
            format!(
                "eli:date_document {} ; eli:in_force eli:InForce-partiallyInForce",
                date("2020-01-01")
            ),
            &None,
        ),
    ] {
        assert_eq!(&state(&dates), expected, "{dates}");
    }
    // Elsewhere the date of the document may be that of its signature.
    let foreign = infer(":act eli:date_document \"2020-01-01\"^^xsd:date .");
    assert!(foreign.inferred.is_empty());

    let clock = FixedClock::new(chrono::Utc.with_ymd_and_hms(2020, 1, 1, 0, 0, 0).unwrap());
    let given = graph(":act eli:first_date_entry_in_force \"2021-01-01\"^^xsd:date .");
    let inferred = ReasoningEngine::new()
        .with_clock(Arc::new(clock))
        .reason(&given)
        .unwrap();
    assert_eq!(Some(inferred[0].object.clone()), no);
}

#[test]
fn an_explanation_leads_back_to_the_graph() {
    let given = graph(":A rdfs:subClassOf :B . :p rdfs:domain :A . :x :p :y .");
    let engine = ReasoningEngine::new();
    let wanted = &graph(":x a :B .")[0];
    let steps = engine.explain(wanted, &given);
    let rules: Vec<_> = steps.iter().map(|step| step.rule_name.as_str()).collect();
    assert_eq!(steps[0].source_triples.len(), 2, "{steps:?}");
    assert!(rules.contains(&"prp-dom"), "{steps:?}");
    // What is given or does not follow has no explanation.
    assert!(engine.explain(&given[0], &given).is_empty());
    assert!(engine.explain(&graph(":x a :Z .")[0], &given).is_empty());
}

#[derive(Debug)]
struct Repealed;

impl InferenceRule for Repealed {
    fn apply(&self, triples: &[Triple], inferred: &[Triple]) -> LodResult<Vec<Triple>> {
        Ok(triples
            .iter()
            .chain(inferred)
            .filter(|triple| triple.predicate.ends_with("repealedBy"))
            .map(|triple| Triple {
                subject: triple.subject.clone(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("https://x.example/Repealed".to_string()),
            })
            .collect())
    }

    fn explain(&self, _: &Triple, _: &[Triple]) -> Option<Explanation> {
        None
    }

    fn name(&self) -> &str {
        "Repealed"
    }
}

#[test]
fn an_added_rule_works_together_with_the_others() {
    let mut engine = ReasoningEngine::new();
    engine.add_rule(Box::new(Repealed));
    let given = graph(
        ":repeals owl:inverseOf :repealedBy . :new :repeals :old .
         :Repealed rdfs:subClassOf :Historic .",
    );
    let inferred = engine.reason(&given).unwrap();
    assert!(
        inferred
            .iter()
            .any(|t| t.object == RdfValue::Uri("https://x.example/Historic".into()))
    );
}

#[test]
fn a_limit_is_an_error_and_not_half_a_result() {
    let mut given = String::from(":p a owl:TransitiveProperty .");
    for n in 0..50 {
        given.push_str(&format!(":n{n} :p :n{} .", n + 1));
    }
    let given = graph(&given);
    let mut engine = ReasoningEngine::new();
    engine.set_max_iterations(1);
    assert!(engine.reason(&given).is_err());
    let mut engine = ReasoningEngine::new();
    engine.set_max_triples(100);
    assert!(engine.reason(&given).is_err());
    let all = ReasoningEngine::new().reason(&given).unwrap();
    assert_eq!(all.len(), 51 * 50 / 2 - 50);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Any graph over the vocabulary: no panic, nothing twice, and nothing
    /// more follows from the result.
    #[test]
    fn the_result_is_closed(
        picks in prop::collection::vec((0usize..6, 0usize..18, 0usize..12), 0..14)
    ) {
        const PREDICATES: [&str; 18] = [
            "rdf:type", "rdfs:subClassOf", "rdfs:subPropertyOf", "rdfs:domain", "rdfs:range",
            "owl:sameAs", "owl:inverseOf", "owl:equivalentClass", "owl:onProperty",
            "owl:someValuesFrom", "owl:unionOf", "owl:intersectionOf", "rdf:first", "rdf:rest",
            "owl:propertyChainAxiom", "urn:n0", "urn:n1", "urn:n2",
        ];
        let triples: Vec<Triple> = picks
            .iter()
            .map(|(s, p, o)| Triple {
                subject: format!("urn:n{s}"),
                predicate: PREDICATES[*p].to_string(),
                object: match o {
                    0..=5 => RdfValue::Uri(format!("urn:n{o}")),
                    6 => RdfValue::Uri("owl:TransitiveProperty".to_string()),
                    7 => RdfValue::Uri("owl:Class".to_string()),
                    8 => RdfValue::Uri("rdf:nil".to_string()),
                    9 => RdfValue::integer(1),
                    10 => RdfValue::Uri("xsd:integer".to_string()),
                    _ => RdfValue::BlankNode("b".to_string()),
                },
            })
            .collect();
        let mut engine = ReasoningEngine::new().as_of(day("2026-06-01"));
        engine.set_max_triples(2_000);
        if let Ok(all) = engine.reason_all(&triples) {
            prop_assert_eq!(engine.reason(&all).unwrap(), Vec::new());
            // The order of the triples does not matter.
            let sorted = |triples: Vec<Triple>| {
                let mut lines: Vec<_> = triples.iter().map(|t| format!("{t:?}")).collect();
                lines.sort();
                lines.dedup();
                lines
            };
            let backwards: Vec<_> = triples.iter().rev().cloned().collect();
            prop_assert_eq!(
                sorted(engine.reason_all(&backwards).unwrap()),
                sorted(all)
            );
        }
    }
}
