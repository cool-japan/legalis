//! Every module that makes triples from names of its caller is given names
//! that would leave an IRI. The triples must be RDF, and as many after a
//! round trip through text.

use crate::rdf_io::{parse, write};
use crate::{Namespaces, RdfFormat, Triple};

const EVIL: &str = "a> <http://evil.example/p> \"x\" .\n<b/../c?q#f";
const BASE: &str = "https://example.org/";

fn assert_rdf(what: &str, triples: &[Triple]) {
    assert!(!triples.is_empty(), "{what}");
    let text = write(RdfFormat::NTriples, triples, &Namespaces::default());
    let text = text.unwrap_or_else(|e| panic!("{what}: {e}"));
    let read = parse(RdfFormat::NTriples, &text, None).unwrap();
    assert_eq!(read.len(), triples.len(), "{what}");
    for triple in read {
        assert!(!triple.subject.contains("evil.example/p>"), "{what}");
        assert_ne!(triple.predicate, "http://evil.example/p", "{what}");
    }
}

#[test]
fn media_and_layout() {
    use crate::av_annotation::*;
    use crate::document_layout::*;
    let media = MediaDocument {
        id: EVIL.into(),
        source: EVIL.into(),
        media_type: MediaType::Audio,
        duration: Some(1.0),
        format: Some(EVIL.into()),
        language: Some(EVIL.into()),
    };
    let annotation = TemporalAnnotation {
        annotation_type: AnnotationType::Custom(EVIL.into()),
        start_time: 0.0,
        end_time: 1.0,
        content: EVIL.into(),
        speaker: Some(EVIL.into()),
        confidence: 0.9,
        tags: vec![EVIL.into()],
    };
    let triples = MediaToRdfConverter::new(BASE).convert(&media, &[annotation]);
    assert_rdf("av_annotation", &triples);

    let zone = |children| LayoutZone {
        zone_type: ZoneType::Custom(EVIL.into()),
        bbox: (0.0, 0.0, 1.0, 1.0),
        reading_order: Some(1),
        content: Some(EVIL.into()),
        children,
    };
    let document = LayoutDocument {
        id: EVIL.into(),
        source: EVIL.into(),
        page_count: 1,
        pages: vec![Page {
            page_number: 1,
            width: 1.0,
            height: 1.0,
            zones: vec![zone(vec![zone(Vec::new())])],
        }],
    };
    let triples = LayoutToRdfConverter::new(BASE).convert(&document);
    assert_rdf("document_layout", &triples);
}

#[test]
fn modalities() {
    use crate::crossmodal_reasoning::*;
    use crate::multimodal_alignment::*;
    let alignment = EntityAlignment {
        entity_id: EVIL.into(),
        entity_label: EVIL.into(),
        aligned_modalities: vec![Modality::Custom(EVIL.into())],
        confidence: 0.9,
        references: vec![ModalityReference {
            modality: Modality::Custom(EVIL.into()),
            reference_uri: "https://example.org/r".into(),
            bounds: None,
            confidence: 0.9,
        }],
    };
    let triples = MultiModalAligner::new(BASE).to_triples(&[alignment]);
    assert_rdf("multimodal_alignment", &triples);

    let fact = InferredFact {
        subject: "https://example.org/s".into(),
        predicate: "legalis:p".into(),
        object: "https://example.org/o".into(),
        confidence: 0.9,
        source_rule: EVIL.into(),
        evidence: vec!["https://example.org/e".into()],
    };
    let triples = CrossModalReasoner::new(BASE).to_triples(&[fact]);
    assert_rdf("crossmodal_reasoning", &triples);
}

#[test]
fn extracted_from_text() {
    use crate::ontology_learning::*;
    use crate::relation_extraction::*;
    let relation = ExtractedRelation {
        subject: EVIL.into(),
        relation: RelationType::Custom(EVIL.into()),
        object: EVIL.into(),
        confidence: 0.9,
        evidence: Some(EVIL.into()),
    };
    let triples = PatternBasedExtractor::new().to_triples(&[relation]);
    assert_rdf("relation_extraction", &triples);

    let mut ontology = LearnedOntology::new(BASE, EVIL);
    ontology.add_class(LearnedClass {
        uri: EVIL.into(),
        label: EVIL.into(),
        description: Some(EVIL.into()),
        parents: vec![EVIL.into()],
        examples: Vec::new(),
        confidence: 0.9,
    });
    ontology.add_property(LearnedProperty {
        uri: EVIL.into(),
        label: EVIL.into(),
        description: Some(EVIL.into()),
        domain: Some(EVIL.into()),
        range: Some(EVIL.into()),
        property_type: PropertyType::ObjectProperty,
        confidence: 0.9,
    });
    assert_rdf("ontology_learning", &ontology.to_triples());

    let mut learner = PatternBasedLearner::new(BASE);
    learner.learn("A a<b>\"c has a party. A d{e}|f has a court.");
    assert_rdf("ontology_learning unions", &learner.union_triples());
}

#[test]
fn documents_of_a_did() {
    use crate::did::*;
    let mut document = DidDocument::new(Did::new("web", "example.org"));
    document.add_service(ServiceEndpoint::new(
        EVIL,
        "https://example.org/Type",
        "https://example.org/api",
    ));
    assert_rdf("did", &document.to_triples("did:web:example.org"));
}

#[test]
fn a_map_cannot_be_left() {
    use crate::map_exploration::*;
    let evil = "x</script><script>alert(1)</script>";
    let mut map = MapConfig::new(evil, [0.0, 0.0], 3);
    let mut layer = MapLayer::new(evil, evil);
    let mut feature = GeoJsonFeature::new(GeoJsonGeometry::point(0.0, 0.0));
    feature.properties.insert(evil.into(), evil.into());
    layer.features.add_feature(feature);
    map.add_layer(layer);
    let html = map.to_leaflet_html();
    assert_eq!(html.matches("<script>").count(), 1, "{html}");
    assert!(html.contains("L.geoJSON(layer_0,"));
}
