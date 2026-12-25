//! Tests of the Neo4j backend (against legalis-net's `MockNeo4j`) and of the
//! Cypher generator.

use super::*;
use crate::ServiceError;
use legalis_net::neo4j::{Neo4jApi, Statement};
use legalis_net::test_util::neo4j::{MockNeo4j, QueryReply};
use serde_json::{Value, json};

/// A server that knows nodes `a` and `b`, answers `RETURN 1`, MERGE
/// statements and a MATCH listing.
fn server(api: Neo4jApi) -> MockNeo4j {
    let server = MockNeo4j::start(api).expect("mock Neo4j starts");
    server.basic_auth("neo4j", "secret");
    server.on_query(|text, params| {
        if text == "RETURN 1 AS ok" {
            return QueryReply::rows(&["ok"], vec![vec![json!(1)]]);
        }
        if text.starts_with("MERGE (n:") {
            return QueryReply::rows(&["id"], vec![vec![params["id"].clone()]]);
        }
        if text.starts_with("MATCH (a {id: $from})") {
            let known = |v: &Value| v == "a" || v == "b";
            return if known(&params["from"]) && known(&params["to"]) {
                QueryReply::rows(&["id"], vec![vec![params["edge_id"].clone()]])
            } else {
                QueryReply::rows(&["id"], vec![])
            };
        }
        if text.starts_with("MATCH (n) RETURN") {
            return QueryReply::rows(
                &["id", "n"],
                vec![
                    vec![json!("a"), json!(1)],
                    vec![json!("b"), json!({"k": "v"})],
                ],
            );
        }
        QueryReply::error(
            "Neo.ClientError.Statement.SyntaxError",
            "Invalid input 'BOGUS'",
        )
    });
    server
}

fn backend(server: &MockNeo4j, password: &str, api: Neo4jApi) -> Neo4jBackend {
    Neo4jBackend::with_options(
        Neo4jConfig::new(server.url(), "neo4j", "neo4j", password),
        Neo4jConnectOptions::new()
            .api(api)
            .http_options(server.client_options())
            .allow_clear_text(true),
    )
}

#[test]
fn credentials_over_clear_text_need_an_opt_in() {
    let server = server(Neo4jApi::Query);
    let mut refused = Neo4jBackend::with_options(
        Neo4jConfig::new(server.url(), "neo4j", "neo4j", "secret"),
        Neo4jConnectOptions::new().http_options(server.client_options()),
    );
    assert!(matches!(
        refused.try_connect(),
        Err(ServiceError::Refused(_))
    ));
    assert!(
        server.requests().is_empty(),
        "the password stayed in the process"
    );
    let mut allowed = backend(&server, "secret", Neo4jApi::Query);
    assert!(allowed.try_connect().is_ok());
}

#[test]
fn connect_checks_credentials_against_the_server() {
    let server = server(Neo4jApi::Query);
    let mut wrong = backend(&server, "wrong", Neo4jApi::Query);
    let err = wrong.try_connect().err();
    assert!(matches!(err, Some(ServiceError::Refused(_))), "{err:?}");
    assert!(!wrong.is_connected());
    assert!(wrong.connect().is_err());

    let mut right = backend(&server, "secret", Neo4jApi::Query);
    assert!(right.connect().is_ok());
    assert!(right.is_connected());
    assert_eq!(
        server.committed(),
        vec![("RETURN 1 AS ok".to_string(), json!({}))]
    );
    right.disconnect();
    assert!(!right.is_connected());
    assert!(matches!(
        right.execute_cypher("RETURN 1 AS ok"),
        Err(GraphError::NotConnected)
    ));
}

#[test]
fn an_unexpected_probe_answer_is_not_a_connection() {
    let server = MockNeo4j::start(Neo4jApi::Query).expect("mock");
    server.on_query(|_, _| QueryReply::rows(&["ok"], vec![]));
    let mut backend = Neo4jBackend::with_options(
        Neo4jConfig::new(server.url(), "neo4j", "", ""),
        Neo4jConnectOptions::new().http_options(server.client_options()),
    );
    assert!(matches!(
        backend.try_connect(),
        Err(ServiceError::Integrity(_))
    ));
    assert!(!backend.is_connected());
}

#[test]
fn create_node_sends_a_parameterised_merge_and_commits() {
    for api in [Neo4jApi::Query, Neo4jApi::LegacyHttp] {
        let server = server(api);
        let mut backend = backend(&server, "secret", api);
        assert!(backend.connect().is_ok());
        let mut node = GraphNode::new("a' }) DETACH DELETE (m) //", GraphNodeType::Statute);
        node.add_property("title", "Act ' on `quotes`");
        assert!(backend.create_node(&node).is_ok());
        assert_eq!(backend.stats().nodes_created, 1);

        let committed = server.committed();
        assert_eq!(committed.len(), 2, "{api:?}");
        let (text, params) = &committed[1];
        assert_eq!(
            text,
            "MERGE (n:`Statute` {id: $id}) ON CREATE SET n.created_at = $created_at \
             SET n += $props, n.updated_at = $updated_at RETURN n.id AS id"
        );
        assert_eq!(params["id"], json!("a' }) DETACH DELETE (m) //"));
        assert_eq!(params["props"], json!({"title": "Act ' on `quotes`"}));
        assert_eq!(params["created_at"], json!(node.created_at.to_rfc3339()));
    }
}

#[test]
fn reserved_properties_are_refused() {
    let server = server(Neo4jApi::Query);
    let mut backend = backend(&server, "secret", Neo4jApi::Query);
    assert!(backend.connect().is_ok());
    let mut node = GraphNode::new("a", GraphNodeType::Tag);
    node.add_property("id", "other");
    assert!(matches!(
        backend.try_create_node(&node),
        Err(ServiceError::InvalidInput(_))
    ));
    assert_eq!(backend.stats().nodes_created, 0);
    assert_eq!(server.committed().len(), 1);
}

#[test]
fn create_edge_needs_both_end_points() {
    let server = server(Neo4jApi::Query);
    let mut backend = backend(&server, "secret", Neo4jApi::Query);
    assert!(backend.connect().is_ok());

    let edge = GraphEdge::new("a", "b", GraphEdgeType::Amends).with_weight(2.5);
    assert!(backend.create_edge(&edge).is_ok());
    assert_eq!(backend.stats().edges_created, 1);
    let committed = server.committed();
    let (text, params) = &committed[1];
    assert_eq!(
        text,
        "MATCH (a {id: $from}) MATCH (b {id: $to}) MERGE (a)-[r:`AMENDS` {id: $edge_id}]->(b) \
         ON CREATE SET r.created_at = $created_at SET r += $props, r.weight = $weight \
         RETURN r.id AS id"
    );
    assert_eq!(params["from"], json!("a"));
    assert_eq!(params["to"], json!("b"));
    assert_eq!(params["weight"], json!(2.5));
    assert_eq!(params["edge_id"], json!(edge.id.to_string()));

    // A missing end point: rolled back, reported, not counted.
    let dangling = GraphEdge::new("a", "missing", GraphEdgeType::References);
    assert!(matches!(
        backend.create_edge(&dangling),
        Err(GraphError::NodeNotFound(_))
    ));
    assert_eq!(backend.stats().edges_created, 1);
    assert_eq!(server.committed().len(), 2);
    assert_eq!(server.open_transactions(), 0);

    // A weight JSON cannot carry.
    let nan = GraphEdge::new("a", "b", GraphEdgeType::References).with_weight(f64::NAN);
    assert!(matches!(
        backend.try_create_edge(&nan),
        Err(ServiceError::InvalidInput(_))
    ));
}

#[test]
fn execute_cypher_returns_the_rows_and_the_errors_of_the_server() {
    let server = server(Neo4jApi::Query);
    let mut backend = backend(&server, "secret", Neo4jApi::Query);
    assert!(backend.connect().is_ok());
    let rows = backend
        .execute_cypher("MATCH (n) RETURN n.id AS id, n")
        .unwrap_or_default();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get("id").map(String::as_str), Some("a"));
    assert_eq!(rows[0].get("n").map(String::as_str), Some("1"));
    assert_eq!(rows[1].get("n").map(String::as_str), Some(r#"{"k":"v"}"#));
    assert_eq!(backend.stats().queries_executed, 1);

    let err = backend.execute_cypher("BOGUS").err();
    assert!(
        matches!(&err, Some(GraphError::InvalidQuery(m)) if m.contains("SyntaxError")),
        "{err:?}"
    );
    assert_eq!(backend.stats().queries_executed, 1);

    let mut params = serde_json::Map::new();
    params.insert("x".to_string(), json!("y"));
    let typed = backend.try_execute_cypher_with("MATCH (n) RETURN n.id AS id, n", &params);
    assert!(typed.is_ok());
    let last = server.committed().pop();
    assert_eq!(last.map(|(_, p)| p), Some(json!({"x": "y"})));
}

#[test]
fn graph_queries_run_with_their_values_in_parameters() {
    let server = MockNeo4j::start(Neo4jApi::Query).expect("mock");
    server.on_query(|text, params| {
        if text == "RETURN 1 AS ok" {
            QueryReply::rows(&["ok"], vec![vec![json!(1)]])
        } else {
            QueryReply::rows(&["start"], vec![vec![params["start_ids"][0].clone()]])
        }
    });
    let mut backend = Neo4jBackend::with_options(
        Neo4jConfig::new(server.url(), "neo4j", "", ""),
        Neo4jConnectOptions::new().http_options(server.client_options()),
    );
    assert!(backend.connect().is_ok());
    let query = GraphQuery::new().start_from(vec!["x' OR 1=1 //".to_string()]);
    let result = backend.run_query(&query).ok();
    assert_eq!(
        result.map(|r| r.rows()[0].values().to_vec()),
        Some(vec![json!("x' OR 1=1 //")])
    );
}

#[test]
fn cypher_text_is_quoted_and_valid() {
    let query = GraphQuery::new()
        .start_from(vec!["s-1".to_string(), "x' OR 1=1 //".to_string()])
        .follow_edges(vec![GraphEdgeType::Amends, GraphEdgeType::DependsOn])
        .max_depth(3)
        .filter(QueryFilter::NodeTypeIs(GraphNodeType::Statute))
        .filter(QueryFilter::EdgeTypeIs(GraphEdgeType::Amends))
        .filter(QueryFilter::NodePropertyEquals {
            key: "st`atus".to_string(),
            value: "act\\ive'".to_string(),
        });
    assert_eq!(
        query.to_cypher(),
        "MATCH (start)-[r:`AMENDS`|`DEPENDS_ON`*1..3]->(end) WHERE \
         start.id IN ['s-1', 'x\\' OR 1=1 //'] AND end:`Statute` AND \
         all(rel IN r WHERE type(rel) = 'AMENDS') AND end.`st``atus` = 'act\\\\ive\\'' \
         RETURN start, r, end"
    );

    let single = GraphQuery::new()
        .filter(QueryFilter::EdgePropertyEquals {
            key: String::new(),
            value: "v".to_string(),
        })
        .filter(QueryFilter::EdgeTypeIs(GraphEdgeType::References));
    assert_eq!(
        single.to_cypher(),
        "MATCH (start)-[r]->(end) WHERE r[''] = 'v' AND type(r) = 'REFERENCES' \
         RETURN start, r, end"
    );
    assert_eq!(
        QueryFilter::NodeTypeIs(GraphNodeType::Concept).to_cypher(),
        "end:`Concept`"
    );
    assert_eq!(
        QueryFilter::EdgePropertyEquals {
            key: "k".to_string(),
            value: "v".to_string()
        }
        .to_cypher(),
        "r.`k` = 'v'"
    );
    // Depth zero matches nothing.
    assert!(
        GraphQuery::new()
            .max_depth(0)
            .to_cypher()
            .contains("WHERE false")
    );
    assert!(GraphQuery::new().max_depth(0).try_to_statement().is_err());
}

#[test]
fn statements_keep_every_value_out_of_the_text() {
    let hostile = "x' }) MATCH (m) DETACH DELETE m //";
    let query = GraphQuery::new()
        .start_from(vec![hostile.to_string()])
        .max_depth(2)
        .filter(QueryFilter::EdgePropertyEquals {
            key: "note".to_string(),
            value: hostile.to_string(),
        })
        .filter(QueryFilter::NodePropertyEquals {
            key: String::new(),
            value: hostile.to_string(),
        });
    let statement: Statement = match query.try_to_statement() {
        Ok(statement) => statement,
        Err(err) => panic!("{err}"),
    };
    assert_eq!(
        statement.text(),
        "MATCH (start)-[r*1..2]->(end) WHERE start.id IN $start_ids AND \
         all(rel IN r WHERE rel.`note` = $p0) AND end[$p1] = $p2 RETURN start, r, end"
    );
    assert!(!statement.text().contains('\''));
    let params = statement.parameters();
    assert_eq!(params["start_ids"], json!([hostile]));
    assert_eq!(params["p0"], json!(hostile));
    assert_eq!(params["p1"], json!(""));
    assert_eq!(params["p2"], json!(hostile));
}

/// Tokenises Cypher string literals the way Cypher reads them, and returns
/// what is outside of literals.
fn outside_literals(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\'' {
            loop {
                match chars.next() {
                    Some('\\') => {
                        chars.next();
                    }
                    Some('\'') | None => break,
                    Some(_) => {}
                }
            }
            out.push_str("<lit>");
        } else {
            out.push(c);
        }
    }
    out
}

proptest::proptest! {
    #[test]
    fn literal_values_never_leave_their_literal(id in ".{0,40}", value in ".{0,40}") {
        let query = GraphQuery::new()
            .start_from(vec![id])
            .filter(QueryFilter::NodePropertyEquals { key: "k".to_string(), value });
        let outside = outside_literals(&query.to_cypher());
        proptest::prop_assert_eq!(
            outside,
            "MATCH (start)-[r]->(end) WHERE start.id IN [<lit>] AND end.`k` = <lit> RETURN start, r, end"
        );
    }
}

#[test]
fn config_debug_hides_the_password() {
    let config = Neo4jConfig::new("https://db.example:7473", "neo4j", "neo4j", "hunter2");
    let text = format!("{config:?}");
    assert!(!text.contains("hunter2"), "{text}");
    let backend = Neo4jBackend::new(config);
    assert!(!format!("{backend:?}").contains("hunter2"));
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<Neo4jBackend>();
    check::<Neo4jConfig>();
    check::<GraphQuery>();
    check::<GraphError>();
    // Clone shares the connection state.
    let backend = Neo4jBackend::new(Neo4jConfig::local());
    let copy = backend.clone();
    assert!(!copy.is_connected());
}
