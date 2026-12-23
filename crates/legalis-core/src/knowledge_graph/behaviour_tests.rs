use super::cypher::{float_literal, identifier, string_literal};
use super::semantic::cosine;
use super::*;
use crate::{Effect, EffectType};

fn graph(labels: &[(&str, &str)]) -> KnowledgeGraph {
    let mut kg = KnowledgeGraph::new();
    for (id, label) in labels {
        kg.add_node(Node::new(*id, "Statute", *label));
    }
    kg
}

/// Splits Cypher text into the parts outside quoted strings / identifiers
/// (a deliberately independent mini lexer: `'` strings with backslash
/// escapes, backtick identifiers with doubled backticks).
fn outside_quotes(cypher: &str) -> String {
    let mut out = String::new();
    let mut chars = cypher.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                while let Some(d) = chars.next() {
                    match d {
                        '\\' => {
                            chars.next();
                        }
                        '\'' => break,
                        _ => {}
                    }
                }
                out.push('S');
            }
            '`' => {
                while let Some(d) = chars.next() {
                    if d == '`' {
                        if chars.peek() == Some(&'`') {
                            chars.next();
                        } else {
                            break;
                        }
                    }
                }
                out.push('I');
            }
            c => out.push(c),
        }
    }
    out
}

#[test]
fn hostile_text_stays_inside_literals() {
    // 0.1.6 interpolated the title between single quotes unescaped.
    let evil = "x'}) DETACH DELETE (n) //";
    let mut kg = KnowledgeGraph::new();
    kg.add_node(
        Node::new("n1", "Statute", evil).with_property("k'ey", "a\\'; MATCH (m) DELETE m; //"),
    );
    kg.add_node(Node::new("n2", "Sta`tute) DETACH DELETE (z", "ok"));
    kg.add_edge(Edge::new(
        "n1",
        "n2",
        RelationType::Custom("R`EL]->() DETACH DELETE (q".into()),
    ));
    let cypher = kg.try_to_cypher().unwrap();
    let skeleton = outside_quotes(&cypher);
    assert!(!skeleton.contains("DETACH"), "{skeleton}");
    assert!(!skeleton.contains("DELETE"), "{skeleton}");
    // Every statement is complete: n nodes + 1 edge, all ending in `;`.
    assert_eq!(skeleton.matches(";\n").count(), 3, "{skeleton}");
    assert!(cypher.contains(r"label: 'x\'}) DETACH DELETE (n) //'"));
    assert!(cypher.contains("`Sta``tute) DETACH DELETE (z`"));
}

#[test]
fn literal_escapes() {
    assert_eq!(string_literal("a'b\\c\nd\te\r"), r"'a\'b\\c\nd\te\r'");
    assert_eq!(string_literal("\u{1}\u{7f}é日"), "'\\u0001\\u007fé日'");
    assert_eq!(identifier("l", "a`b").unwrap(), "`a``b`");
    assert!(identifier("l", "").is_err());
    assert!(identifier("l", "a\0b").is_err());
    assert_eq!(float_literal(0.5), "0.5");
    assert_eq!(float_literal(f64::NAN), "(0.0/0.0)");
    assert_eq!(float_literal(f64::INFINITY), "(1.0/0.0)");
    assert_eq!(float_literal(f64::NEG_INFINITY), "(-1.0/0.0)");
}

#[test]
fn export_is_deterministic_and_complete() {
    let mut kg = KnowledgeGraph::new();
    let s = Statute::new("s-1", "Tax Law", Effect::new(EffectType::Grant, "Credit"));
    kg.add_statute(&s);
    let a = kg.try_to_cypher().unwrap();
    assert_eq!(a, kg.try_to_cypher().unwrap());
    assert_eq!(
        a,
        "CREATE (n0:`Statute` {id: 's-1', label: 'Tax Law', `version`: '1'});\n\
         CREATE (n1:`Effect` {id: 's-1_effect', label: 'Credit', `type`: 'Grant'});\n\
         MATCH (a {id: 's-1'}), (b {id: 's-1_effect'}) CREATE (a)-[:`PRODUCES` {weight: 1.0}]->(b);\n"
    );
}

#[test]
fn unexportable_graphs_are_errors() {
    let mut kg = KnowledgeGraph::new();
    kg.add_node(Node::new("n", "", "x"));
    assert!(matches!(
        kg.try_to_cypher(),
        Err(CypherError::InvalidIdentifier { .. })
    ));
    let mut kg = KnowledgeGraph::new();
    kg.add_node(Node::new("n", "T", "x").with_property("id", "other"));
    assert!(matches!(
        kg.try_to_cypher(),
        Err(CypherError::ReservedProperty { .. })
    ));
    let mut kg = KnowledgeGraph::new();
    kg.add_node(Node::new("n", "T", "x"));
    kg.add_edge(Edge::new("n", "missing", RelationType::References));
    assert!(matches!(
        kg.try_to_cypher(),
        Err(CypherError::DanglingEdge { .. })
    ));
    #[allow(deprecated)]
    let empty = kg.to_cypher();
    assert!(empty.is_empty());
}

#[test]
fn tf_idf_ranking_matches_the_reference_values() {
    // Reference values computed independently (python, smooth idf, l2).
    let kg = graph(&[
        ("a", "income tax credit"),
        ("b", "tax credit for families"),
        ("c", "maritime safety regulation"),
        ("d", "credit"),
    ]);
    let index = kg.label_index();
    let scores = index.scores("tax credit");
    let expect = [
        0.7121426207783114,
        0.5828522431461891,
        0.0,
        0.6292275146695526,
    ];
    for (got, want) in scores.iter().zip(expect) {
        assert!((got - want).abs() < 1e-12, "{got} vs {want}");
    }
    let ranked = kg.search_nodes("tax credit", 4);
    let ids: Vec<&str> = ranked.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["a", "d", "b"]); // "c" shares no word: not returned
}

#[test]
fn similar_titles_rank_above_unrelated_ones() {
    let kg = graph(&[
        ("a", "Income Tax Credit Act"),
        ("b", "Tax Credit for Families Act"),
        ("c", "Maritime Safety Regulation"),
    ]);
    let similar = kg.similar_nodes("a", 5).unwrap();
    assert!(similar.iter().all(|r| r.id != "a"));
    assert_eq!(similar[0].id, "b");
    assert_eq!(similar.len(), 1); // "c" shares no word with "a"
    assert!(similar[0].score > 0.0);
    assert!(matches!(
        kg.similar_nodes("zz", 1),
        Err(SemanticError::UnknownNode(_))
    ));
    assert_eq!(kg.similar_nodes("a", 1).unwrap().len(), 1);
}

#[test]
fn hashing_embedder_cosine() {
    let e = HashingEmbedder::new(4096).unwrap();
    assert!((e.similarity("tax credit", "tax credit") - 1.0).abs() < 1e-12);
    // tf-1 tokens: dot 2, norms sqrt(2) and sqrt(3) (no slot collision at 4096).
    let expected = 2.0 / 6.0_f64.sqrt();
    assert!((e.similarity("tax credit", "tax credit family") - expected).abs() < 1e-12);
    assert_eq!(e.similarity("tax", "maritime"), 0.0);
    assert_eq!(e.similarity("", "tax"), 0.0);
    assert_eq!(e.embed("a b").len(), 4096);
    let unit: f64 = e.embed("tax credit").iter().map(|x| x * x).sum();
    assert!((unit - 1.0).abs() < 1e-12);
    assert!(matches!(
        HashingEmbedder::new(0),
        Err(SemanticError::ZeroDimensions)
    ));
    assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
}

#[test]
fn entity_linking_by_normalised_label() {
    let mut kg = graph(&[
        ("s1", "Ｔａｘ  Credit"),
        ("s2", "Maritime Safety"),
        ("s3", "Tax Credits"),
    ]);
    let concepts = [
        Concept::new("c-tax", "tax credit").with_alias("fiscal relief"),
        Concept::new("c-sea", "Seafaring"),
    ];
    let exact = kg.link_entities(&concepts, 1.0).unwrap();
    assert_eq!(exact.len(), 1);
    assert_eq!(
        (exact[0].node_id.as_str(), exact[0].concept_id.as_str()),
        ("s1", "c-tax")
    );
    assert_eq!(exact[0].similarity, 1.0);
    assert_eq!(
        kg.get_node("c-tax").map(|n| n.node_type.as_str()),
        Some("Concept")
    );
    let linked = kg.neighbors("s1", Some(RelationType::LinkedTo));
    assert_eq!(linked.len(), 1);
    // A second run adds no duplicate edge; fuzzy matching adds s3.
    let before = kg.edge_count();
    let fuzzy = kg.link_entities(&concepts, 0.8).unwrap();
    assert_eq!(kg.edge_count(), before + 1);
    let s3 = fuzzy.iter().find(|l| l.node_id == "s3").unwrap();
    // "tax credits" vs "tax credit": 1 edit over 11 graphemes.
    assert!((s3.similarity - (1.0 - 1.0 / 11.0)).abs() < 1e-12);
    assert!(fuzzy.iter().all(|l| l.node_id != "s2"));
    // Alias match.
    let mut kg2 = graph(&[("x", "Fiscal Relief")]);
    assert_eq!(
        kg2.link_entities(&concepts, 1.0).unwrap()[0].concept_id,
        "c-tax"
    );
    // Invalid thresholds change nothing.
    assert!(kg2.link_entities(&concepts, 0.0).is_err());
    assert!(kg2.link_entities(&concepts, f64::NAN).is_err());
    assert!(kg2.link_entities(&concepts, 1.5).is_err());
}
