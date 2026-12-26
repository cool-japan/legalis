//! Regression tests for text analysis, alignment, prediction, maps, versions
//! and reports. Each drives a public entry point that existed in 0.1.6 and
//! fails on that release.

use chrono::{TimeZone, Utc};
use legalis_lod::compliance::{
    ComplianceFramework, ComplianceManager, ComplianceViolation, ViolationSeverity,
};
use legalis_lod::crossmodal_reasoning::CrossModalReasoner;
use legalis_lod::entity_linking::{EntityCandidate, EntityLinker, EntityMention};
use legalis_lod::geosparql::{Geometry, LegalZone};
use legalis_lod::map_exploration::legal_zone_to_geojson;
use legalis_lod::multimodal_alignment::{
    Modality, ModalityReference, MultiModalAligner, MultiModalEntity,
};
use legalis_lod::neural_symbolic::NeuralLinkPredictor;
use legalis_lod::ontology_learning::PatternBasedLearner;
use legalis_lod::ontology_versioning::{
    ChangeType, OntologyChange, OntologySnapshot, OntologyVersion, VersionHistory,
};
use legalis_lod::relation_extraction::{PatternBasedExtractor, RelationType};
use legalis_lod::void_desc::VoidDataset;
use legalis_lod::{RdfValue, Triple};

fn link(s: &str, p: &str, o: &str) -> Triple {
    Triple {
        subject: s.to_string(),
        predicate: p.to_string(),
        object: RdfValue::Uri(o.to_string()),
    }
}

#[test]
fn a_report_does_not_count_unseen_triples_as_compliant() {
    let mut manager = ComplianceManager::new();
    manager.record_violation(ComplianceViolation::new(
        ComplianceFramework::GDPR,
        ViolationSeverity::High,
        "leak",
    ));
    let start = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).unwrap();
    let end = Utc.with_ymd_and_hms(2100, 1, 1, 0, 0, 0).unwrap();
    #[allow(deprecated)]
    let report = manager.generate_report(ComplianceFramework::GDPR, start, end, 1000);
    assert_eq!(report.compliant_triples, 0, "nothing was looked at");
}

#[test]
fn a_dataset_description_does_not_depend_on_the_day_it_is_written() {
    let triples = VoidDataset::new("https://example.org/d", "D").to_triples();
    assert!(!triples.iter().any(|t| t.predicate == "dcterms:created"));
}

#[test]
fn changes_after_a_version_are_not_part_of_the_upgrade_to_it() {
    let at = |day| Utc.with_ymd_and_hms(2025, 1, day, 0, 0, 0).unwrap();
    let mut history = VersionHistory::new("https://example.org/o");
    let versions = [(1, 0, 1), (1, 1, 10), (2, 0, 20)];
    for (major, minor, day) in versions {
        let mut snapshot = OntologySnapshot::new(
            OntologyVersion::new(major, minor, 0),
            "https://example.org/o",
            Vec::new(),
        );
        snapshot.timestamp = at(day);
        history.add_snapshot(snapshot);
    }
    for (kind, day) in [(ChangeType::ClassAdded, 5), (ChangeType::ClassRemoved, 15)] {
        let mut change = OntologyChange::new(kind, "https://example.org/C", "c");
        change.timestamp = at(day);
        history.add_change(change);
    }
    let (one, next) = (OntologyVersion::new(1, 0, 0), OntologyVersion::new(1, 1, 0));
    assert_eq!(history.get_changes_between(&one, &next).len(), 1);
    assert!(!history.is_breaking_upgrade(&one, &next));
    assert!(history.is_breaking_upgrade(&next, &OntologyVersion::new(2, 0, 0)));
}

#[test]
fn a_removed_value_of_a_predicate_with_several_is_breaking() {
    let snapshot = |minor, objects: &[&str]| {
        OntologySnapshot::new(
            OntologyVersion::new(1, minor, 0),
            "https://example.org/o",
            objects
                .iter()
                .map(|o| link("ex:C", "rdfs:subClassOf", o))
                .collect(),
        )
    };
    let mut history = VersionHistory::new("https://example.org/o");
    history.add_snapshot(snapshot(0, &["ex:A", "ex:B"]));
    history.add_snapshot(snapshot(1, &["ex:B"]));
    assert!(history.is_breaking_upgrade(
        &OntologyVersion::new(1, 0, 0),
        &OntologyVersion::new(1, 1, 0)
    ));
}

#[test]
fn an_unreadable_extent_is_not_put_on_the_map_at_zero() {
    for wkt in ["POINT (nonsense)", "CIRCLE (1 1, 2)"] {
        let extent = Geometry {
            wkt: wkt.to_string(),
            ..Geometry::point(1.0, 1.0)
        };
        let zone = LegalZone::new("ex:z", "Z", "zone", extent, "ex:j");
        let feature = legal_zone_to_geojson(&zone);
        let text = serde_json::to_string(&feature).unwrap();
        assert!(!text.contains("0.0"), "{text}");
    }
    let collection = Geometry {
        wkt: "GEOMETRYCOLLECTION (POINT (3 4))".to_string(),
        ..Geometry::point(1.0, 1.0)
    };
    let zone = LegalZone::new("ex:z", "Z", "zone", collection, "ex:j");
    let value = serde_json::to_value(legal_zone_to_geojson(&zone)).unwrap();
    assert_eq!(value["geometry"]["type"], "GeometryCollection");
    assert_eq!(
        value["geometry"]["geometries"][0]["coordinates"],
        serde_json::json!([3.0, 4.0])
    );
}

#[test]
fn no_layout_is_invented() {
    let mut reasoner = CrossModalReasoner::new("https://example.org/");
    reasoner.add_entities("text", vec!["a".to_string()]);
    reasoner.add_entities("image", vec!["a".to_string()]);
    assert!(
        !reasoner
            .reason()
            .iter()
            .any(|f| f.predicate == "legalis:hasLayoutRepresentation")
    );
}

#[test]
fn relations_name_the_provisions_of_the_sentence() {
    let extractor = PatternBasedExtractor::new();
    let found = |text: &str| -> Vec<(String, RelationType, String)> {
        extractor
            .extract(text)
            .into_iter()
            .map(|r| (r.subject, r.relation, r.object))
            .collect()
    };
    let amends = |s: &str, o: &str| vec![(s.to_string(), RelationType::Amends, o.to_string())];
    assert_eq!(
        found("Article 5 amends Section 2."),
        amends("Article 5", "Section 2")
    );
    assert_eq!(
        found("Section 2 is amended by Article 5."),
        amends("Article 5", "Section 2")
    );
    assert_eq!(found("Article 5 does not amend Section 2."), Vec::new());
}

#[test]
fn every_use_of_a_property_counts() {
    let mut learner = PatternBasedLearner::new("https://example.org/");
    let ontology = learner.learn("A contract has a party. A statute has a title.");
    let has = ontology
        .properties
        .iter()
        .find(|p| p.uri == "has")
        .expect("has");
    assert_eq!(has.domain, None, "two domains, so no single one");
    assert!(has.confidence > 0.7);
    let ontology = learner.learn("A lease is a contract.");
    assert!(
        ontology
            .classes
            .iter()
            .any(|c| c.parents == ["contract".to_string()])
    );
}

fn seen_in(id: &str, label: &str, modality: Modality) -> MultiModalEntity {
    MultiModalEntity {
        id: id.to_string(),
        label: label.to_string(),
        entity_type: "Provision".to_string(),
        modality_refs: vec![ModalityReference {
            modality,
            reference_uri: format!("https://example.org/{id}"),
            bounds: None,
            confidence: 0.9,
        }],
        confidence: 0.9,
    }
}

#[test]
fn entities_of_two_modalities_are_aligned_by_their_names() {
    let mut aligner = MultiModalAligner::new("https://example.org/");
    for entity in [
        seen_in("t5", "Article 5", Modality::Text),
        seen_in("t6", "Article 6", Modality::Text),
        seen_in("i6", "article 6", Modality::Image),
        seen_in("i7", "Article 7", Modality::Image),
    ] {
        aligner.add_entity(entity);
    }
    let alignments = aligner.align();
    assert_eq!(alignments.len(), 1, "{alignments:?}");
    let references: Vec<_> = alignments[0]
        .references
        .iter()
        .map(|r| r.reference_uri.as_str())
        .collect();
    assert!(references.contains(&"https://example.org/t6"));
    assert!(references.contains(&"https://example.org/i6"));
}

#[test]
fn a_name_with_another_number_is_another_entity() {
    let mut linker = EntityLinker::new();
    linker.add_entity(EntityCandidate {
        uri: "ex:5".to_string(),
        label: "Article 5".to_string(),
        entity_type: None,
        similarity: 1.0,
        context: None,
    });
    linker.add_alias("Article 5", "ex:5");
    let mention = EntityMention {
        text: "Article 6".to_string(),
        start: 0,
        end: 9,
        entity_type: None,
    };
    assert_eq!(linker.link(&[mention]), Vec::new());
}

#[test]
fn missing_links_of_a_hierarchy_are_predicted() {
    // Statutes in chapters, chapters in codes; every fifth `inCode` is left out.
    let mut known = Vec::new();
    let mut held_out = Vec::new();
    for i in 0..60 {
        let (chapter, code) = (i % 12, i % 12 % 4);
        let s = format!("s{i}");
        known.push(link(&s, "inChapter", &format!("ch{chapter}")));
        if i % 5 == 0 {
            held_out.push((s, format!("code{code}")));
        } else {
            known.push(link(&s, "inCode", &format!("code{code}")));
        }
        if i < 12 {
            known.push(link(&format!("ch{i}"), "partOf", &format!("code{code}")));
        }
    }
    let mut predictor = NeuralLinkPredictor::new();
    let predictions = predictor.predict(&known).to_vec();
    let found = held_out
        .iter()
        .filter(|(s, code)| {
            predictions
                .iter()
                .filter(|(t, _)| &t.subject == s && t.predicate == "inCode")
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .is_some_and(|(t, _)| t.object == RdfValue::Uri(code.clone()))
        })
        .count();
    assert!(found >= 9, "{found} of {}", held_out.len());
    assert!(
        predictions
            .iter()
            .all(|(t, c)| { (0.0..=1.0).contains(c) && !known.contains(t) })
    );
}

#[test]
fn passive_past_and_agentless_forms_have_the_right_direction() {
    let extractor = PatternBasedExtractor::new();
    let found = |text: &str| -> Vec<(String, String)> {
        extractor
            .extract(text)
            .into_iter()
            .map(|r| (r.subject, r.object))
            .collect()
    };
    let pair = |s: &str, o: &str| vec![(s.to_string(), o.to_string())];
    assert_eq!(
        found("Section 2 is referred to in Article 5."),
        pair("Article 5", "Section 2")
    );
    assert_eq!(
        found("This Act amended Section 10."),
        pair("This Act", "Section 10")
    );
    assert_eq!(
        found("Section 2 is hereby repealed."),
        pair("current-provision", "Section 2")
    );
    assert_eq!(
        found("Where Section 2 is repealed, nothing changes."),
        Vec::new()
    );
    assert_eq!(
        found("Regulation No 5 amends Section 2."),
        pair("Regulation No 5", "Section 2")
    );
}

#[test]
fn a_denied_hierarchy_and_a_means_of_fraud_teach_nothing() {
    let mut learner = PatternBasedLearner::new("https://example.org/");
    let ontology =
        learner.learn("No lease is a sale. A \"lease\" obtained by means of fraud is void.");
    assert!(ontology.classes.is_empty(), "{:?}", ontology.classes);
}

#[test]
fn one_modality_twice_is_no_alignment() {
    let mut aligner = MultiModalAligner::new("https://example.org/");
    let mut entity = seen_in("t", "Article 5", Modality::Text);
    entity.modality_refs.push(entity.modality_refs[0].clone());
    aligner.add_entity(entity);
    assert!(aligner.align().is_empty());
}

#[test]
fn a_type_removed_under_its_full_iri_is_breaking() {
    let snapshot = |minor, triples| {
        OntologySnapshot::new(
            OntologyVersion::new(1, minor, 0),
            "https://example.org/o",
            triples,
        )
    };
    let typed = link(
        "https://example.org/C",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
        "http://www.w3.org/2002/07/owl#Class",
    );
    let diff = legalis_lod::ontology_versioning::OntologyDiff::compute(
        &snapshot(0, vec![typed]),
        &snapshot(1, Vec::new()),
    );
    assert!(diff.has_breaking_changes());
}
