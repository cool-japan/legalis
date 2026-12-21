//! Neo4j client against the mock server, for both HTTP API families: the
//! Query API v2 (Neo4j 5) and the legacy transactional HTTP API (4.x and
//! 5.x until its removal).

use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::neo4j::{Neo4jApi, Neo4jAuth, Neo4jClient, Neo4jError, Statement};
use legalis_net::test_util::neo4j::{MockNeo4j, Neo4jFault, QueryReply};
use serde_json::{Value, json};

const APIS: [Neo4jApi; 2] = [Neo4jApi::Query, Neo4jApi::LegacyHttp];

fn people(statement: &str, params: &Value) -> QueryReply {
    if statement.starts_with("MATCH (p:Person {id: $id})") {
        let id = params["id"].as_i64().unwrap_or(-1);
        if id == 1 {
            QueryReply::rows(&["name", "age"], vec![vec![json!("Ada"), json!(36)]])
        } else {
            QueryReply::rows(&["name", "age"], vec![])
        }
    } else if statement.starts_with("CREATE") {
        QueryReply::rows(&["id"], vec![vec![params["id"].clone()]])
    } else {
        QueryReply::error(
            "Neo.ClientError.Statement.SyntaxError",
            "Invalid input 'SELEC'",
        )
    }
}

fn client(server: &MockNeo4j, api: Neo4jApi, auth: Neo4jAuth) -> Result<Neo4jClient, NetError> {
    Neo4jClient::builder(&server.url())
        .api(api)
        .database("neo4j")
        .auth(auth)
        .http_options(server.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .build()
}

fn neo4j_error(result: &Result<impl std::fmt::Debug, NetError>) -> &Neo4jError {
    match result {
        Err(error) => error
            .as_neo4j()
            .unwrap_or_else(|| panic!("not a Neo4j error: {error:?}")),
        Ok(value) => panic!("expected an error, got {value:?}"),
    }
}

#[derive(Debug, serde::Deserialize, PartialEq)]
struct Person {
    name: String,
    age: u32,
}

#[tokio::test]
async fn auto_commit_queries_carry_parameters_and_give_typed_rows() -> Result<(), NetError> {
    for api in APIS {
        let server = MockNeo4j::start(api)?;
        server.basic_auth("neo4j", "pw");
        server.on_query(people);
        let client = client(&server, api, Neo4jAuth::basic("neo4j", "pw"))?;

        let statement =
            Statement::new("MATCH (p:Person {id: $id}) RETURN p.name AS name, p.age AS age")
                .param("id", 1);
        let result = client.run(&statement).await?;
        assert_eq!(result.fields(), ["name", "age"]);
        assert_eq!(result.rows().len(), 1);
        assert_eq!(result.rows()[0].get::<String>("name")?, "Ada");
        assert_eq!(result.rows()[0].get::<u32>("age")?, 36);
        assert_eq!(
            result.deserialize_rows::<Person>()?,
            vec![Person {
                name: "Ada".into(),
                age: 36
            }]
        );
        let missing = result.rows()[0].get::<String>("nope");
        assert!(matches!(
            neo4j_error(&missing),
            Neo4jError::InvalidResponse { .. }
        ));

        // The statement text is sent unchanged; values travel as parameters.
        let sent = server.statements();
        assert_eq!(sent.last().map(|(_, p)| p.clone()), Some(json!({"id": 1})));
        assert!(sent.iter().all(|(s, _)| !s.contains("Ada")));
        assert_eq!(server.committed().len(), 1, "{api:?}");

        let empty = client
            .run(&Statement::new("MATCH (p:Person {id: $id}) RETURN p").param("id", 2))
            .await?;
        assert!(empty.rows().is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn explicit_transactions_commit_and_roll_back() -> Result<(), NetError> {
    for api in APIS {
        let server = MockNeo4j::start(api)?;
        server.bearer_token("tok");
        server.on_query(people);
        if api == Neo4jApi::Query {
            server.cluster_affinity("member-2");
        }
        let client = client(&server, api, Neo4jAuth::bearer("tok"))?;

        let mut tx = client.begin().await?;
        tx.run(&Statement::new("CREATE (p:Person {id: $id})").param("id", 7))
            .await?;
        tx.run(&Statement::new("CREATE (p:Person {id: $id})").param("id", 8))
            .await?;
        assert!(
            server.committed().is_empty(),
            "{api:?}: nothing visible before commit"
        );
        assert_eq!(server.open_transactions(), 1);
        tx.commit().await?;
        assert_eq!(server.committed().len(), 2, "{api:?}");
        assert_eq!(server.open_transactions(), 0);

        let mut tx = client.begin().await?;
        tx.run(&Statement::new("CREATE (p:Person {id: $id})").param("id", 9))
            .await?;
        tx.rollback().await?;
        assert_eq!(server.committed().len(), 2, "{api:?}: rolled back");
        assert_eq!(server.open_transactions(), 0);

        // A failing statement closes the transaction; later calls are
        // refused locally.
        let mut tx = client.begin().await?;
        let failed = tx.run(&Statement::new("SELEC 1")).await;
        match neo4j_error(&failed) {
            Neo4jError::Client { code, .. } => {
                assert_eq!(code, "Neo.ClientError.Statement.SyntaxError");
            }
            other => panic!("{other:?}"),
        }
        let after = tx
            .run(&Statement::new("CREATE (p:Person {id: $id})").param("id", 10))
            .await;
        assert!(matches!(neo4j_error(&after), Neo4jError::TransactionClosed));
        assert_eq!(server.committed().len(), 2);

        if api == Neo4jApi::Query {
            let affinity: Vec<_> = server
                .requests()
                .iter()
                .filter(|r| r.path().contains("/tx/"))
                .map(|r| r.header("neo4j-cluster-affinity").map(str::to_string))
                .collect();
            assert!(!affinity.is_empty());
            assert!(
                affinity.iter().all(|a| a.as_deref() == Some("member-2")),
                "{affinity:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn auth_failures_are_typed_and_hide_credentials() -> Result<(), NetError> {
    for api in APIS {
        let server = MockNeo4j::start(api)?;
        server.basic_auth("neo4j", "right-password");
        server.on_query(people);
        let client = client(&server, api, Neo4jAuth::basic("neo4j", "wrong-password"))?;
        let result = client
            .run(&Statement::new("MATCH (p:Person {id: $id}) RETURN p").param("id", 1))
            .await;
        match neo4j_error(&result) {
            Neo4jError::Auth { code, .. } => {
                assert_eq!(code, "Neo.ClientError.Security.Unauthorized");
            }
            other => panic!("{api:?}: {other:?}"),
        }
        let text = format!(
            "{result:?} {} {client:?}",
            result
                .as_ref()
                .err()
                .map(ToString::to_string)
                .unwrap_or_default()
        );
        assert!(!text.contains("wrong-password"), "{text}");
    }
    Ok(())
}

#[tokio::test]
async fn server_errors_timeouts_and_malformed_replies() -> Result<(), NetError> {
    for api in APIS {
        let server = MockNeo4j::start(api)?;
        server.basic_auth("neo4j", "pw");
        server.on_query(people);
        let client = client(&server, api, Neo4jAuth::basic("neo4j", "pw"))?;
        let query = Statement::new("MATCH (p:Person {id: $id}) RETURN p").param("id", 1);

        server.set_fault(Neo4jFault::Error(
            "Neo.TransientError.Transaction.DeadlockDetected",
        ));
        let result = client.run(&query).await;
        let error = neo4j_error(&result);
        assert!(matches!(error, Neo4jError::Transient { .. }), "{error:?}");
        assert!(error.is_transient());

        server.set_fault(Neo4jFault::Error("Neo.DatabaseError.General.UnknownError"));
        let result = client.run(&query).await;
        assert!(matches!(neo4j_error(&result), Neo4jError::Database { .. }));

        server.set_fault(Neo4jFault::Status(500));
        let result = client.run(&query).await;
        assert!(
            matches!(result, Err(ref e) if e.status() == Some(500)),
            "{result:?}"
        );

        server.set_fault(Neo4jFault::MalformedReply);
        let result = client.run(&query).await;
        assert!(matches!(
            neo4j_error(&result),
            Neo4jError::InvalidResponse { .. }
        ));

        server.set_fault(Neo4jFault::Delay(Duration::from_secs(3)));
        let slow = Neo4jClient::builder(&server.url())
            .api(api)
            .auth(Neo4jAuth::basic("neo4j", "pw"))
            .http_options(server.client_options())
            .attempt_timeout(Duration::from_millis(200))
            .build()?;
        let result = slow.run(&query).await;
        assert!(matches!(result, Err(ref e) if e.is_timeout()), "{result:?}");

        server.clear_fault();
        assert_eq!(client.run(&query).await?.rows().len(), 1);
    }
    Ok(())
}

#[tokio::test]
async fn commits_are_never_retried() -> Result<(), NetError> {
    for api in APIS {
        let server = MockNeo4j::start(api)?;
        server.basic_auth("neo4j", "pw");
        server.on_query(people);
        let client = Neo4jClient::builder(&server.url())
            .api(api)
            .auth(Neo4jAuth::basic("neo4j", "pw"))
            .http_options(server.client_options())
            .retry_policy(RetryPolicy::new().max_attempts(5))
            .build()?;
        let mut tx = client.begin().await?;
        tx.run(&Statement::new("CREATE (p:Person {id: $id})").param("id", 1))
            .await?;
        server.set_fault(Neo4jFault::Status(503));
        assert!(tx.commit().await.is_err());
        let commits = server
            .requests()
            .iter()
            .filter(|r| r.path().ends_with("/commit"))
            .count();
        assert_eq!(commits, 1, "{api:?}");
    }
    Ok(())
}

#[test]
fn configuration_is_required() {
    let missing = Neo4jClient::builder("").build();
    assert!(
        matches!(missing, Err(ref e) if e.is_not_configured()),
        "{missing:?}"
    );
    let debug = format!("{:?}", Neo4jAuth::basic("u", "hunter2"));
    assert!(!debug.contains("hunter2"));
}
