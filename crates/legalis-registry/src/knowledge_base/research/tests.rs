use super::*;
use crate::knowledge_base::{
    CaseLawReference, ConceptLinkType, KnowledgeGraph, LegalOntology, StatuteConceptLink,
};
use legalis_core::{Effect, EffectType, Statute};

fn concept(name: &str, description: &str) -> LegalConcept {
    LegalConcept::new(name.into(), description.into(), "c".into())
}

struct Base {
    base: KnowledgeBaseManager,
    contract: Uuid,
    sale: Uuid,
    tort: Uuid,
}

fn base() -> Base {
    let mut base = KnowledgeBaseManager::new();
    let mut us = LegalOntology::new("us".into(), "1".into(), "US".into());
    let contract = us.add_concept(concept("Contract", "A binding agreement"));
    let sale = us.add_concept(concept("Sale of goods", "A contract to sell").with_parent(contract));
    base.add_ontology(us);
    let mut jp = LegalOntology::new("jp".into(), "1".into(), "JP".into());
    let tort = jp.add_concept(concept("不法行為", "故意又は過失による損害賠償"));
    base.add_ontology(jp);
    for (id, name, jurisdiction) in [
        ("c-us", "Smith contract dispute", "US"),
        ("c-uk", "Jones contract dispute", "UK"),
    ] {
        base.add_case_reference(
            CaseLawReference::new(
                id.into(),
                name.into(),
                "court".into(),
                jurisdiction.into(),
                id.into(),
            )
            .with_concepts(vec![contract]),
        );
    }
    base.link_statute_to_concept(StatuteConceptLink::new(
        "ucc".into(),
        sale,
        ConceptLinkType::Applies,
        1.0,
    ));
    Base {
        base,
        contract,
        sale,
        tort,
    }
}

fn entry(id: &str, title: &str, jurisdiction: &str) -> StatuteEntry {
    let effect = Effect::new(EffectType::Obligation, "duty");
    StatuteEntry::new(Statute::new(id, title, effect), jurisdiction)
}

#[test]
fn a_single_matching_term_passes_the_default_threshold() {
    let Base {
        base,
        contract,
        sale,
        ..
    } = base();
    let found = base.research(&LegalResearchQuery::new("contract".into()));
    assert_eq!(found.concepts[0].0, contract);
    assert!(found.concepts[0].1 > 0.99, "{found:?}");
    assert!(
        found
            .concepts
            .iter()
            .any(|(id, s)| *id == sale && *s >= 0.75)
    );
    assert_eq!(found.cases.len(), 2);
    assert_eq!(found.related_queries, ["Sale of goods"]);
}

#[test]
fn one_word_of_three_is_not_enough() {
    let found = base()
        .base
        .research(&LegalResearchQuery::new("agreement lunar mining".into()));
    assert!(!found.has_results(), "{found:?}");
}

#[test]
fn a_word_found_nowhere_does_not_empty_the_results() {
    let Base { base, contract, .. } = base();
    let found = base.research(&LegalResearchQuery::new("contract formation".into()));
    assert!(
        found.concepts.iter().any(|(id, _)| *id == contract),
        "{found:?}"
    );
    assert!(
        found
            .insights
            .contains(&"Found nowhere: formation".to_string()),
        "{found:?}"
    );
}

#[test]
fn filters_apply_to_statutes_cases_and_concepts() {
    let Base {
        mut base, contract, ..
    } = base();
    let statutes = [
        entry("a", "Contract Act", "US"),
        entry("b", "Contract Act", "UK"),
    ];
    let query = LegalResearchQuery::new("contract".into()).with_jurisdictions(vec!["uk".into()]);
    let found = base.research_with_statutes(&query, &statutes);
    assert_eq!(found.statutes.len(), 1, "{found:?}");
    assert_eq!(found.statutes[0].0, "b");
    assert_eq!(found.cases.len(), 1);
    assert_eq!(found.cases[0].0, "c-uk");
    assert!(found.concepts.is_empty());

    // A statute known only by a link has no jurisdiction to match.
    let query = LegalResearchQuery::new("goods".into()).with_jurisdictions(vec!["US".into()]);
    let found = base.research(&query);
    assert!(found.statutes.is_empty());
    assert!(
        found
            .insights
            .iter()
            .any(|i| i.contains("unknown jurisdiction")),
        "{found:?}"
    );

    let query = LegalResearchQuery::new("contract".into()).with_concepts(vec![contract]);
    let found = base.research_with_statutes(&query, &statutes);
    assert!(found.statutes.is_empty(), "{found:?}");
    assert_eq!(found.concepts.len(), 1);
    assert_eq!(found.cases.len(), 2);

    // Graph nodes make a statute's title and jurisdiction known.
    let mut graph = KnowledgeGraph::new("g".into());
    graph.add_node(KnowledgeNode::Statute {
        statute_id: "civil".into(),
        title: "Civil Code".into(),
        jurisdiction: "JP".into(),
    });
    base.graphs.insert(graph.graph_id, graph);
    let found = base.research(&LegalResearchQuery::new("civil code".into()));
    assert_eq!(found.statutes[0].0, "civil");
}

#[test]
fn japanese_is_matched_by_bigrams() {
    let Base { base, tort, .. } = base();
    let found = base.research(&LegalResearchQuery::new("損害賠償".into()));
    assert_eq!(found.concepts.len(), 1, "{found:?}");
    assert_eq!(found.concepts[0].0, tort);
}

#[test]
fn cyclic_hierarchies_end() {
    let mut ontology = LegalOntology::new("o".into(), "1".into(), "US".into());
    let a = ontology.add_concept(concept("a", "a"));
    let b = ontology.add_concept(concept("b", "b").with_parent(a));
    ontology.hierarchy.insert(a, b);
    assert_eq!(ontology.get_concept_path(a), [b, a]);
}
