//! Neo4j over HTTP.
//!
//! Two API families are supported, chosen with [`Neo4jApi`]; both were
//! implemented from the official Neo4j documentation:
//!
//! * [`Neo4jApi::Query`]: the Query API v2 of Neo4j 5 and Aura
//!   (`neo4j.com/docs/query-api/current/`). Auto-commit
//!   `POST /db/{db}/query/v2`; explicit transactions
//!   `POST /db/{db}/query/v2/tx`, `POST .../tx/{id}`,
//!   `POST .../tx/{id}/commit`, `DELETE .../tx/{id}`. Every answer is
//!   `202` (or `401`), so the `errors` array is checked on every
//!   response. The `neo4j-cluster-affinity` header Aura returns when a
//!   transaction opens is sent back on every later request of it.
//! * [`Neo4jApi::LegacyHttp`]: the transactional HTTP API of Neo4j 4.x
//!   (and 5.x until its removal; deprecated in 5.26,
//!   `neo4j.com/docs/http-api/current/`). Auto-commit
//!   `POST /db/{db}/tx/commit`; explicit transactions
//!   `POST /db/{db}/tx`, `POST /db/{db}/tx/{id}`,
//!   `POST /db/{db}/tx/{id}/commit`, `DELETE /db/{db}/tx/{id}`.
//!
//! Statements always carry their values as parameters ([`Statement`]);
//! there is no helper that splices values into Cypher text. Rows are
//! typed with serde ([`Row::get`], [`QueryResult::deserialize_rows`]).
//! Neo4j status codes map to [`Neo4jError`] by classification
//! (`Security` is [`Neo4jError::Auth`], `TransientError` is
//! [`Neo4jError::Transient`], ...). Commits and auto-commit queries are
//! sent exactly once; they are never retried. Basic and bearer
//! authentication; credentials never appear in errors or `Debug` output.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::neo4j::{Neo4jApi, Neo4jAuth, Neo4jClient, Statement};
//! use legalis_net::test_util::neo4j::{MockNeo4j, QueryReply};
//!
//! let server = MockNeo4j::start(Neo4jApi::Query)?;
//! server.basic_auth("neo4j", "secret");
//! server.on_query(|_, _| QueryReply::rows(&["id"], vec![]));
//!
//! let client = Neo4jClient::builder(&server.url())
//!     .api(Neo4jApi::Query)
//!     .database("neo4j")
//!     .auth(Neo4jAuth::basic("neo4j", "secret"))
//!     .http_options(server.client_options())
//!     .build()?;
//! let mut tx = client.begin().await?;
//! tx.run(&Statement::new("CREATE (:Case {id: $id})").param("id", "C-1")).await?;
//! let bookmarks = tx.commit().await?;
//! assert_eq!(bookmarks.len(), 1);
//! assert_eq!(server.committed().len(), 1);
//! # Ok(())
//! # }
//! ```

mod client;
mod error;
mod statement;

pub use client::{
    CLUSTER_AFFINITY_HEADER, DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_MAX_RESPONSE_BYTES, Neo4jApi,
    Neo4jAuth, Neo4jClient, Neo4jClientBuilder, Transaction,
};
pub use error::Neo4jError;
pub use statement::{QueryResult, Row, Statement};
