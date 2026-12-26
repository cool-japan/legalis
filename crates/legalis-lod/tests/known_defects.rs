//! Regression tests for defects found by the 0.1.7 production review.
//!
//! Each test drives a public entry point that existed in 0.1.6 and fails on
//! that release.

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};
use legalis_lod::blockchain::{AnchorContract, MerkleProof, TimestampProof};
use legalis_lod::competency_questions::{
    CompetencyQuestion, CompetencyQuestionTester, QueryResultType,
};
use legalis_lod::content_addressed::{CaExporter, CaFormat, ContentAddressedStore};
use legalis_lod::entity_linking::{EntityCandidate, EntityLinker, EntityMention, LLMEntityLinker};
use legalis_lod::geosparql::{Geometry, LegalZone, SpatialRelation};
use legalis_lod::ipld::Cid;
use legalis_lod::link_prediction::{EmbeddingLinkPredictor, ScoringFunction};
use legalis_lod::realtime::{GraphUpdate, UpdatePublisher, UpdateSubscriber};
use legalis_lod::spatial_reasoning::SpatialReasoner;
use legalis_lod::streaming_sparql::{
    StreamElement, StreamJoin, StreamingSparqlProcessor, TimeWindow,
};
use legalis_lod::verifiable::{
    CredentialSubject, Proof, VerifiableCredential, VerifiablePresentation,
};
use legalis_lod::{LodExporter, RdfFormat, RdfValue, Triple};
use std::sync::mpsc;
use std::time::Duration;

fn statute(id: &str) -> Statute {
    Statute::new(id, "Title", Effect::new(EffectType::Grant, "Effect"))
}

fn uri_triple(s: &str, p: &str, o: &str) -> Triple {
    Triple {
        subject: s.to_string(),
        predicate: p.to_string(),
        object: RdfValue::Uri(o.to_string()),
    }
}

#[test]
fn a_forged_credential_does_not_verify() {
    let forged = VerifiableCredential::new(
        "did:example:ministry",
        CredentialSubject::new("did:example:mallory"),
    )
    .with_proof(Proof::new(
        "Ed25519Signature2020",
        "did:example:ministry#key-1",
        "not a signature",
    ));
    #[allow(deprecated)]
    let verified = forged.verify();
    assert!(!verified, "a made-up proof value was accepted");

    let mut presentation = VerifiablePresentation::new("did:example:mallory");
    presentation.add_credential(forged);
    #[allow(deprecated)]
    let verified = presentation.verify();
    assert!(!verified);
}

#[test]
fn a_forged_merkle_proof_does_not_verify() {
    let mut proof = MerkleProof::new("00".repeat(32), "11".repeat(32));
    proof.add_proof("22".repeat(32), true);
    assert!(!proof.verify(), "no hash was computed");
    #[allow(deprecated)]
    let stamped = TimestampProof::new("content", "ethereum", "0xabc", 1).verify();
    assert!(!stamped, "a time stamp without any proof was accepted");
}

#[test]
fn different_ids_get_different_iris() {
    let exporter = LodExporter::new(RdfFormat::NTriples);
    for (a, b) in [
        ("a b", "a_b"),
        ("a/b", "a-b"),
        ("a&b", "a-and-b"),
        ("a%20b", "a b"),
    ] {
        let one = exporter.export(&statute(a)).expect("export");
        let two = exporter.export(&statute(b)).expect("export");
        let subject = |text: &str| text.split(' ').next().map(str::to_string);
        assert_ne!(subject(&one), subject(&two), "{a:?} and {b:?} collide");
    }
}

#[test]
fn an_id_cannot_inject_a_triple() {
    let id = "x> <http://evil.example/p> <http://evil.example/o> .\n<http://evil.example/s";
    for format in RdfFormat::all_formats() {
        let out = LodExporter::new(format)
            .export(&statute(id))
            .expect("export");
        // Inside of a literal the text is harmless; a statement of its own
        // would start a line.
        let injected = out
            .lines()
            .map(str::trim_start)
            .any(|line| line.starts_with("<http://evil.") || line.starts_with("<http:--evil."));
        assert!(!injected, "{format:?} let a statement through: {out}");
    }
}

#[test]
fn a_jurisdiction_cannot_change_a_query() {
    let query = legalis_lod::sparql::SparqlTemplates::find_by_jurisdiction("JP\" || true || \"");
    assert!(
        query.contains(r#"JP\" || true || \""#),
        "the text left its string literal: {query}"
    );
}

#[test]
fn entities_get_different_embeddings() {
    let mut predictor = EmbeddingLinkPredictor::new(16, ScoringFunction::TransE);
    predictor.initialize_from_triples(&[uri_triple("ex:a", "ex:p", "ex:b")]);
    let similarity = predictor.entity_similarity("ex:a", "ex:b").expect("known");
    assert!(similarity < 0.999, "every entity has the same vector");
}

#[test]
fn a_wrong_dimension_does_not_panic() {
    let outcome = std::panic::catch_unwind(|| {
        let mut predictor = EmbeddingLinkPredictor::new(5, ScoringFunction::TransE);
        #[allow(deprecated)]
        {
            predictor.set_entity_embedding("e", vec![0.1, 0.2]);
            predictor.set_relation_embedding("r", vec![0.1, 0.2]);
        }
        predictor.stats().num_entities + predictor.stats().num_relations
    });
    assert_eq!(outcome.ok(), Some(0));
}

struct Reentrant {
    publisher: std::sync::Weak<UpdatePublisher>,
    seen: mpsc::Sender<usize>,
}

impl UpdateSubscriber for Reentrant {
    fn on_update(&self, _update: &GraphUpdate) {
        if let Some(publisher) = self.publisher.upgrade() {
            let _ = self.seen.send(publisher.subscriber_count());
        }
    }
}

#[test]
fn a_subscriber_may_call_the_publisher() {
    let (seen, received) = mpsc::channel();
    std::thread::spawn(move || {
        let publisher = std::sync::Arc::new_cyclic(|weak| {
            let mut publisher = UpdatePublisher::new();
            publisher.subscribe(
                "again",
                Box::new(Reentrant {
                    publisher: weak.clone(),
                    seen,
                }),
            );
            publisher
        });
        publisher.publish(&GraphUpdate::Add(uri_triple("ex:s", "ex:p", "ex:o")));
    });
    assert_eq!(received.recv_timeout(Duration::from_secs(10)), Ok(1));
}

struct Counter(mpsc::Sender<()>);

impl UpdateSubscriber for Counter {
    fn on_update(&self, _update: &GraphUpdate) {
        let _ = self.0.send(());
    }
}

#[test]
fn unsubscribing_leaves_the_topic() {
    let (sender, received) = mpsc::channel();
    let mut publisher = UpdatePublisher::new();
    publisher.subscribe_topic("tax", "one", Box::new(Counter(sender.clone())));
    assert!(publisher.unsubscribe("one"));
    // The same id comes back, but not for the topic.
    publisher.subscribe("one", Box::new(Counter(sender)));
    publisher.publish_topic("tax", &GraphUpdate::Add(uri_triple("ex:s", "ex:p", "ex:o")));
    assert!(received.try_recv().is_err(), "a stale topic entry survived");
}

#[test]
fn streamed_trig_names_a_graph() {
    let mut buffer = Vec::new();
    let mut out = legalis_lod::streaming::StreamingSerializer::new(
        &mut buffer,
        RdfFormat::TriG,
        legalis_lod::Namespaces::default(),
    );
    out.write_triples(&[uri_triple(
        "https://example.org/s",
        "rdf:type",
        "legalis:Statute",
    )])
    .expect("write");
    out.finalize().expect("finalize");
    let text = String::from_utf8(buffer).expect("utf-8");
    assert!(text.contains('{') && text.contains('}'), "{text}");
}

#[test]
fn exceptions_are_exported() {
    let mut law = statute("curfew");
    law.exceptions.push(StatuteException::new(
        "emergency",
        "Medical emergencies",
        Condition::Age {
            operator: ComparisonOp::LessThan,
            value: 18,
        },
    ));
    for format in RdfFormat::all_formats() {
        let out = LodExporter::new(format).export(&law).expect("export");
        assert!(
            out.contains("Medical emergencies"),
            "{format:?} dropped the exception"
        );
    }
}

#[test]
fn json_ld_keeps_every_value_of_a_predicate() {
    let law = statute("two")
        .with_precondition(Condition::has_attribute("first"))
        .with_precondition(Condition::has_attribute("second"));
    let out = LodExporter::new(RdfFormat::JsonLd)
        .export(&law)
        .expect("export");
    assert!(out.contains("first") && out.contains("second"), "{out}");
}

fn square(name: &str, from: f64, to: f64) -> LegalZone {
    LegalZone::new(
        format!("https://example.org/zone/{name}"),
        name,
        name,
        Geometry::polygon(&[(from, from), (to, from), (to, to), (from, to), (from, from)]),
        "https://example.org/jurisdiction",
    )
    .with_regulation(format!("https://example.org/rule/{name}"))
}

#[test]
fn zones_are_related_by_their_geometry() {
    let mut reasoner = SpatialReasoner::new("https://example.org/");
    reasoner.add_zone(square("a", 0.0, 2.0));
    reasoner.add_zone(square("b", 1.0, 3.0));
    reasoner.add_zone(square("inside-a", 0.2, 0.4));
    assert!(reasoner.zones_at_location(50.0, 50.0).is_empty());
    assert_eq!(reasoner.zones_at_location(0.3, 0.3).len(), 2);
    reasoner.infer_relationships();
    let a = "https://example.org/zone/a";
    assert_eq!(reasoner.find_overlapping_zones(a).len(), 1);
    assert_eq!(reasoner.find_contained_zones(a).len(), 1);
    assert_eq!(reasoner.detect_conflicts().len(), 1);
    let _ = SpatialRelation::Overlaps;
}

#[test]
fn a_question_without_answers_fails() {
    let tester = CompetencyQuestionTester::new(vec![uri_triple(
        "https://example.org/s",
        "rdf:type",
        "legalis:Statute",
    )]);
    let question = CompetencyQuestion::new(
        "q1",
        "Which statutes repeal another one?",
        "SELECT ?s WHERE { ?s <https://example.org/repeals> ?o }",
        QueryResultType::Select,
    )
    .with_min_results(1);
    let result = tester.test_question(&question);
    assert!(!result.passed, "nothing matches: {:?}", result.messages);
    assert_eq!(result.result_count, Some(0));
}

#[test]
fn a_linker_without_a_model_does_not_claim_one() {
    let text = "The Supreme Court decided.";
    let mention = EntityMention {
        text: "Supreme Court".to_string(),
        start: 4,
        end: 17,
        entity_type: None,
    };
    let make = || {
        let mut linker = EntityLinker::new();
        linker.add_entity(EntityCandidate {
            uri: "https://example.org/court".to_string(),
            label: "Supreme Court".to_string(),
            entity_type: None,
            similarity: 1.0,
            context: None,
        });
        linker.add_alias("Supreme Court", "https://example.org/court");
        linker
    };
    let plain = make().link(std::slice::from_ref(&mention));
    #[allow(deprecated)]
    let boosted = LLMEntityLinker::new(make()).link_with_llm(text, &[mention]);
    assert_eq!(plain.len(), 1);
    assert_eq!(
        plain, boosted,
        "confidence or method changed without evidence"
    );
}

#[test]
fn context_of_a_mention_respects_characters() {
    let text = "最高裁判所は判決した";
    let mention = EntityMention {
        text: "判決".to_string(),
        start: 18,
        end: 24,
        entity_type: None,
    };
    let outcome = std::panic::catch_unwind(|| {
        #[allow(deprecated)]
        LLMEntityLinker::new({
            let mut linker = EntityLinker::new();
            linker.add_entity(EntityCandidate {
                uri: "https://example.org/judgment".to_string(),
                label: "判決".to_string(),
                entity_type: None,
                similarity: 1.0,
                context: None,
            });
            linker.add_alias("判決", "https://example.org/judgment");
            linker
        })
        .with_context_window(4)
        .link_with_llm(text, &[mention])
        .len()
    });
    assert_eq!(outcome.ok(), Some(1));
}

#[test]
fn training_twice_gives_the_same_embeddings() {
    let triples = vec![
        uri_triple("ex:a", "ex:p", "ex:b"),
        uri_triple("ex:b", "ex:p", "ex:c"),
    ];
    let train = || {
        let mut generator = legalis_lod::embeddings::EmbeddingGenerator::with_config(
            legalis_lod::embeddings::EmbeddingConfig {
                dimension: 8,
                epochs: 5,
                ..Default::default()
            },
        );
        generator.train_transe(&triples);
        generator.get_entity_embedding("ex:a").cloned()
    };
    assert_eq!(train(), train());
}

fn stored_graph() -> (ContentAddressedStore, Cid) {
    let mut store = ContentAddressedStore::new();
    let cid = store
        .put_triples(&[
            uri_triple("ex:a", "ex:p", "ex:b"),
            uri_triple("ex:b", "ex:p", "ex:c"),
        ])
        .expect("stored");
    (store, cid)
}

#[test]
fn a_binary_export_is_not_a_text_that_describes_it() {
    let (store, cid) = stored_graph();
    for format in [CaFormat::Car, CaFormat::DagCbor] {
        let exported = CaExporter::new(format).export(&store, &cid);
        assert!(exported.is_err(), "{format:?}: {exported:?}");
    }
}

#[test]
fn a_dag_json_export_has_the_identifier_asked_for() {
    let (store, cid) = stored_graph();
    let text = CaExporter::new(CaFormat::DagJson)
        .export(&store, &cid)
        .expect("export");
    let digest = legalis_crypto::hash::sha256(text.as_bytes());
    let asked = cid.to_multiformats().expect("a CID");
    assert_eq!(asked.hash().digest(), digest.as_bytes(), "{text}");
    let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let links = value["triples"].as_array().expect("links");
    assert_eq!(links.len(), 2);
    assert!(links.iter().all(|link| link["/"].is_string()), "{text}");
}

#[test]
fn a_contract_call_is_call_data() {
    let contract = AnchorContract::new("0x00000000000000000000000000000000000000aa", "ethereum");
    #[allow(deprecated)]
    let (anchor, verify) = (
        contract.anchor_call(&"11".repeat(32)),
        contract.verify_call("no digest"),
    );
    assert_eq!(anchor.len(), 2 + 2 * 36, "{anchor}");
    assert!(anchor.starts_with("0x") && anchor.ends_with(&"11".repeat(32)));
    assert_eq!(verify, "");
}

/// An element `seconds` after 2026-01-01T00:00:00Z.
fn at(seconds: i64, triple: Triple) -> StreamElement {
    let time = chrono::DateTime::from_timestamp(1_767_225_600 + seconds, 0).unwrap();
    StreamElement::with_timestamp(triple, time)
}

#[test]
fn a_streamed_query_joins_its_patterns() {
    let mut processor = StreamingSparqlProcessor::new(TimeWindow::sliding(60));
    processor.add_pattern(
        "?act <https://example.org/amends> ?old . ?old <https://example.org/inForce> ?state",
    );
    let amends = uri_triple("urn:act:2", "https://example.org/amends", "urn:act:1");
    let state = uri_triple("urn:act:1", "https://example.org/inForce", "urn:yes");
    let other = uri_triple("urn:act:9", "https://example.org/inForce", "urn:no");
    assert!(processor.process(at(0, amends)).unwrap().is_empty());
    assert!(processor.process(at(1, other)).unwrap().is_empty());
    let results = processor.process(at(2, state)).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].bindings["act"], "urn:act:2");
    assert_eq!(results[0].bindings["old"], "urn:act:1");
    assert_eq!(results[0].bindings["state"], "urn:yes");
}

#[test]
fn tumbling_windows_do_not_overlap() {
    let mut processor = StreamingSparqlProcessor::new(TimeWindow::tumbling(10));
    let triple = |n: &str| uri_triple(n, "urn:p", "urn:o");
    let first = processor.process(at(8, triple("urn:a"))).unwrap();
    let second = processor.process(at(11, triple("urn:b"))).unwrap();
    assert_eq!(second.len(), 1, "three seconds later, but another window");
    assert!(first[0].window_id.is_some());
    assert_ne!(first[0].window_id, second[0].window_id);
}

#[test]
fn a_session_lasts_until_its_gap() {
    let mut processor = StreamingSparqlProcessor::new(TimeWindow::session(10));
    let triple = |n: &str| uri_triple(n, "urn:p", "urn:o");
    for (seconds, expected) in [(0, 1), (8, 2), (16, 3), (27, 1)] {
        let name = format!("urn:{seconds}");
        let results = processor.process(at(seconds, triple(&name))).unwrap();
        assert_eq!(results.len(), expected, "at {seconds}");
    }
}

#[test]
#[allow(deprecated)]
fn streams_join_on_the_key_and_inside_of_the_window() {
    let left = uri_triple("urn:a", "urn:p", "urn:same");
    let right = uri_triple("urn:b", "urn:q", "urn:same");
    let mut join = StreamJoin::new("object", TimeWindow::sliding(10));
    assert!(join.process_left(at(0, left.clone())).is_empty());
    assert_eq!(join.process_right(at(1, right.clone())).len(), 1);

    let mut join = StreamJoin::new("object", TimeWindow::sliding(10));
    join.process_left(at(0, left.clone()));
    assert!(join.process_right(at(60, right.clone())).is_empty());

    let subject = uri_triple("urn:a", "urn:q", "urn:other");
    let mut join = StreamJoin::new("object", TimeWindow::sliding(10));
    join.process_left(at(0, left));
    assert!(join.process_right(at(1, subject)).is_empty());
}

fn literal_triple(s: &str, p: &str, object: RdfValue) -> Triple {
    Triple {
        subject: s.to_string(),
        predicate: p.to_string(),
        object,
    }
}

#[test]
fn a_changed_ipld_node_is_not_imported() {
    use legalis_lod::ipld::IpldStore;
    let mut store = IpldStore::new();
    let triple = literal_triple("ex:s", "ex:p", RdfValue::string("original"));
    store.put_triple(&triple).expect("put");
    let json = store.export_json().expect("export");
    assert!(IpldStore::import_json(&json).is_ok());
    let changed = json.replace("original", "forged");
    assert!(IpldStore::import_json(&changed).is_err());
}

#[test]
fn a_graph_with_a_missing_triple_is_not_returned_as_whole() {
    use legalis_lod::ipld::{IpldData, IpldStore};
    let mut store = IpldStore::new();
    let there = store
        .put_triple(&literal_triple("ex:s", "ex:p", RdfValue::integer(1)))
        .expect("put");
    let absent = IpldStore::new()
        .put_triple(&literal_triple("ex:s", "ex:p", RdfValue::integer(2)))
        .expect("put");
    let graph = store
        .put(IpldData::Graph {
            triples: vec![there, absent],
        })
        .expect("put");
    assert!(store.get_graph(&graph).is_err());
}

#[test]
fn a_blank_node_comes_back_from_the_ipld_store() {
    let mut store = legalis_lod::ipld::IpldStore::new();
    let triples = [
        literal_triple("_:a", "ex:p", RdfValue::BlankNode("b".to_string())),
        literal_triple("_:a", "ex:p", RdfValue::string("_:b")),
    ];
    let graph = store.put_graph(&triples).expect("put");
    assert_eq!(store.get_graph(&graph).expect("get"), triples);
}

#[test]
fn a_link_nobody_looked_at_is_not_valid() {
    use legalis_lod::linked_data::{LinkValidator, ValidationResult};
    let mut validator = LinkValidator::new();
    let link = "http://www.w3.org/this/page/does/not/exist";
    validator.add_uri(link);
    validator.add_uri("http://127.0.0.1/statute");
    validator.add_uri("http://not a host/");
    validator.validate_all();
    let results = validator.get_results();
    assert_eq!(results[link], ValidationResult::Skipped);
    assert_eq!(
        results["http://127.0.0.1/statute"],
        ValidationResult::Skipped
    );
    assert_eq!(results["http://not a host/"], ValidationResult::Broken);
}

#[test]
fn a_continuous_query_compares_whole_objects() {
    use legalis_lod::continuous_query::QueryPattern;
    let pattern = QueryPattern::new(None, None, Some("1".to_string()));
    let object = |object| literal_triple("ex:s", "ex:p", object);
    assert!(pattern.matches(&object(RdfValue::integer(1))));
    assert!(pattern.matches(&object(RdfValue::string("1"))));
    assert!(!pattern.matches(&object(RdfValue::integer(10))));
    assert!(!pattern.matches(&object(RdfValue::Uri("ex:1".to_string()))));
    let pattern = QueryPattern::new(None, None, Some("integer".to_string()));
    assert!(!pattern.matches(&object(RdfValue::integer(10))));
}

#[test]
fn removing_another_triple_keeps_a_result() {
    use legalis_lod::continuous_query::{ContinuousQuery, QueryPattern};
    let pattern = QueryPattern::new(Some("ex:one".to_string()), None, None);
    let mut query = ContinuousQuery::new("q", pattern);
    query
        .add_triple(&uri_triple("ex:one", "ex:p", "ex:o"))
        .expect("add");
    query
        .remove_triple(&uri_triple("ex:two", "ex:p", "ex:o"))
        .expect("remove");
    assert_eq!(query.result_count(), 1);
}

#[test]
fn a_continuous_query_sees_what_was_there_before_it() {
    use legalis_lod::continuous_query::{ContinuousQuery, ContinuousQueryManager, QueryPattern};
    let mut manager = ContinuousQueryManager::new();
    manager
        .add_triple(uri_triple("ex:s", "ex:p", "ex:o"))
        .expect("add");
    manager.register_query(ContinuousQuery::new("q", QueryPattern::any()));
    assert_eq!(manager.get_query("q").map(|q| q.result_count()), Some(1));
}

#[test]
fn a_resource_pattern_is_anchored() {
    use legalis_lod::rbac::AccessPolicy;
    let policy = AccessPolicy::new("p", "https://x.example/public/*");
    assert!(policy.matches_resource("https://x.example/public/a/b"));
    for other in [
        "https://evil.example/?https://x.example/public/",
        "https://x.example/public",
        "https://x.example/public/../private/a",
        "https://x.example/public/%2E%2e/private/a",
    ] {
        assert!(!policy.matches_resource(other), "{other}");
    }
    let two = AccessPolicy::new("p", "https://x.example/*/open/*");
    assert!(two.matches_resource("https://x.example/a/open/b"));
    assert!(!two.matches_resource("https://x.example/a/closed/b"));
    let hosts = AccessPolicy::new("p", "https://*.example/*");
    assert!(hosts.matches_resource("https://law.example/a"));
    assert!(!hosts.matches_resource("https://evil.test/a.example/b"));
}

#[test]
fn a_quoted_pattern_is_compared_inside() {
    use legalis_lod::rdfstar::RdfStarTriple;
    use legalis_lod::sparqlstar::{PatternNode, SparqlStarExecutor, TriplePattern};
    let said = |subject: &str| {
        RdfStarTriple::annotate_triple(
            &uri_triple(subject, "urn:p", "urn:o"),
            "urn:saidBy".to_string(),
            RdfValue::Uri("urn:john".to_string()),
        )
    };
    let uri = |iri: &str| PatternNode::Uri(iri.to_string());
    let var = |name: &str| PatternNode::Variable(name.to_string());
    let executor = SparqlStarExecutor::new(vec![said("urn:a"), said("urn:b")]);
    let found = executor.execute_pattern(&TriplePattern {
        subject: PatternNode::Quoted(Box::new(TriplePattern {
            subject: uri("urn:a"),
            predicate: uri("urn:p"),
            object: var("o"),
        })),
        predicate: uri("urn:saidBy"),
        object: var("who"),
    });
    assert_eq!(found.len(), 1);
    assert!(found[0].contains_key("o") && found[0].contains_key("who"));
    // A predicate is compared whatever kind of node the pattern has there.
    let found = executor.execute_pattern(&TriplePattern {
        subject: var("s"),
        predicate: PatternNode::Value(RdfValue::Uri("urn:other".to_string())),
        object: var("who"),
    });
    assert!(found.is_empty());
}

#[test]
fn a_blank_node_is_found_in_the_store() {
    use legalis_lod::store::TripleStore;
    let object = RdfValue::BlankNode("b".to_string());
    let store = TripleStore::from_triples(vec![literal_triple("ex:s", "ex:p", object.clone())]);
    assert_eq!(store.find(None, None, Some(&object)).len(), 1);
}
