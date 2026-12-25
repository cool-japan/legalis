//! [`Neo4jBackend`] over the Neo4j HTTP API ([`legalis_net::neo4j`]).
//!
//! The backend speaks HTTP(S): the Query API v2 of Neo4j 5 / Aura by default,
//! or the legacy transactional HTTP API of Neo4j 4.x
//! ([`Neo4jConnectOptions::api`]). Bolt URIs (`neo4j://`, `bolt://` and
//! their `+s` / `+ssc` forms) are refused with
//! [`ServiceError::Unsupported`]: this crate has no Bolt client; give the HTTP
//! endpoint of the same server (`https://host:7473`, `http://host:7474`).
//!
//! Every write sends its values as parameters and runs in an explicit
//! transaction that is committed only when the server returned exactly the
//! row the statement promises (an edge whose end points do not exist is
//! rolled back and reported, never counted). The statistics count what the
//! server confirmed.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use legalis_net::HttpClientOptions;
use legalis_net::neo4j::{Neo4jApi, Neo4jAuth, Neo4jClient, Neo4jError, QueryResult, Statement};
use serde_json::{Map, Value};

use super::{GraphEdge, GraphError, GraphNode, GraphQuery, Neo4jBackend, Neo4jConfig, Neo4jStats};
use crate::error::{ServiceError, ServiceResult};
use crate::runtime::block_on_scoped;
use crate::sync_util;

/// Node properties the backend writes itself.
pub const RESERVED_NODE_PROPERTIES: &[&str] = &["id", "created_at", "updated_at"];
/// Relationship properties the backend writes itself.
pub const RESERVED_EDGE_PROPERTIES: &[&str] = &["id", "created_at", "weight"];

/// How [`Neo4jBackend`] reaches the server (what [`Neo4jConfig`] cannot
/// say).
#[derive(Debug, Clone)]
pub struct Neo4jConnectOptions {
    api: Neo4jApi,
    http: HttpClientOptions,
    allow_clear_text: bool,
}

impl Default for Neo4jConnectOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl Neo4jConnectOptions {
    /// The Query API v2 with legalis-net's default HTTP options (verified
    /// TLS with the public roots, environment proxies).
    pub fn new() -> Self {
        Self {
            api: Neo4jApi::Query,
            http: HttpClientOptions::new(),
            allow_clear_text: false,
        }
    }

    /// Allows sending credentials over clear-text `http://` (off by
    /// default: a user name and password with an `http://` URI are refused
    /// before anything is sent). For a server on a trusted local network or
    /// in tests; use `https://` otherwise.
    pub fn allow_clear_text(mut self, allow: bool) -> Self {
        self.allow_clear_text = allow;
        self
    }

    /// The API family of the server.
    pub fn api(mut self, api: Neo4jApi) -> Self {
        self.api = api;
        self
    }

    /// HTTP options (trust roots, client certificate, proxies, timeouts).
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.http = options;
        self
    }

    /// The configured API family.
    pub fn api_value(&self) -> Neo4jApi {
        self.api
    }
}

/// The connection state of a [`Neo4jBackend`]. Kept behind a mutex so that
/// the backend stays `Send`, `Sync`, `UnwindSafe` and `RefUnwindSafe` as in
/// 0.1.6 whatever the HTTP client holds.
#[derive(Default)]
pub(super) struct ClientSlot(Mutex<SlotState>);

#[derive(Default)]
struct SlotState {
    options: Option<Neo4jConnectOptions>,
    client: Option<Arc<Neo4jClient>>,
}

impl ClientSlot {
    pub(super) fn with_options(options: Neo4jConnectOptions) -> Self {
        Self(Mutex::new(SlotState {
            options: Some(options),
            client: None,
        }))
    }

    fn options(&self) -> Neo4jConnectOptions {
        sync_util::lock(&self.0).options.clone().unwrap_or_default()
    }

    fn client(&self) -> Option<Arc<Neo4jClient>> {
        sync_util::lock(&self.0).client.clone()
    }

    fn set_client(&self, client: Option<Arc<Neo4jClient>>) {
        sync_util::lock(&self.0).client = client;
    }
}

impl Clone for ClientSlot {
    fn clone(&self) -> Self {
        let state = sync_util::lock(&self.0);
        Self(Mutex::new(SlotState {
            options: state.options.clone(),
            client: state.client.clone(),
        }))
    }
}

impl fmt::Debug for ClientSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = sync_util::lock(&self.0);
        f.debug_struct("ClientSlot")
            .field("options", &state.options)
            .field("client", &state.client)
            .finish()
    }
}

/// Why a write failed: a graph condition, or the service.
enum Failure {
    Graph(GraphError),
    Service(ServiceError),
}

impl From<ServiceError> for Failure {
    fn from(err: ServiceError) -> Self {
        Self::Service(err)
    }
}

impl Failure {
    fn into_service(self) -> ServiceError {
        match self {
            Failure::Service(err) => err,
            Failure::Graph(err) => ServiceError::invalid(err.to_string()),
        }
    }

    fn into_graph(self) -> GraphError {
        match self {
            Failure::Graph(err) => err,
            Failure::Service(err) => service_to_graph(err),
        }
    }
}

/// The text a [`GraphError`] carries for a [`ServiceError`]: an absent
/// capability keeps legalis-core's stable `not configured: ` /
/// `unsupported: ` text (recovered by [`GraphError::backend_error`]).
pub(super) fn service_to_graph(err: ServiceError) -> GraphError {
    match err.backend_error() {
        Some(backend) => GraphError::InvalidQuery(backend.to_string()),
        None => GraphError::InvalidQuery(format!("neo4j backend: {err}")),
    }
}

/// A Neo4j authentication failure is a refusal; everything else keeps the
/// network error.
fn map_net(err: legalis_net::NetError) -> ServiceError {
    if let legalis_net::NetError::Neo4j(inner) = &err
        && matches!(inner.as_ref(), Neo4jError::Auth { .. })
    {
        return ServiceError::Refused(err.to_string());
    }
    ServiceError::from(err)
}

const BOLT_SCHEMES: &[&str] = &[
    "neo4j://",
    "neo4j+s://",
    "neo4j+ssc://",
    "bolt://",
    "bolt+s://",
    "bolt+ssc://",
];

/// Builds the HTTP client for `config`.
fn build_client(config: &Neo4jConfig, options: &Neo4jConnectOptions) -> ServiceResult<Neo4jClient> {
    let uri = config.uri.trim();
    if uri.is_empty() {
        return Err(ServiceError::not_configured("Neo4j URI"));
    }
    let lower = uri.to_ascii_lowercase();
    if BOLT_SCHEMES.iter().any(|scheme| lower.starts_with(scheme)) {
        return Err(ServiceError::unsupported(
            "the Neo4j Bolt protocol (neo4j:// / bolt://): this crate speaks the Neo4j HTTP API; \
             configure the server's HTTP endpoint (https://host:7473 or http://host:7474)",
        ));
    }
    let auth = if config.username.is_empty() && config.password.is_empty() {
        Neo4jAuth::None
    } else if config.username.is_empty() {
        return Err(ServiceError::not_configured("Neo4j user name"));
    } else if lower.starts_with("http://") && !options.allow_clear_text {
        return Err(ServiceError::Refused(
            "Neo4j credentials over clear-text http://: use https:// or \
             Neo4jConnectOptions::allow_clear_text(true)"
                .to_string(),
        ));
    } else {
        Neo4jAuth::basic(&config.username, &config.password)
    };
    let database = if config.database.is_empty() {
        "neo4j"
    } else {
        config.database.as_str()
    };
    Neo4jClient::builder(uri)
        .api(options.api)
        .database(database)
        .auth(auth)
        .http_options(options.http.clone())
        .attempt_timeout(Duration::from_secs(config.timeout_secs.max(1)))
        .build()
        .map_err(ServiceError::from)
}

/// A row value as text: strings as they are, everything else as JSON text
/// (`null`, `42`, `[1,2]`, `{"k":"v"}`).
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn rows_as_text(result: &QueryResult) -> Vec<HashMap<String, String>> {
    result
        .rows()
        .iter()
        .map(|row| {
            row.to_object()
                .iter()
                .map(|(k, v)| (k.clone(), value_text(v)))
                .collect()
        })
        .collect()
}

fn properties_param(
    properties: &HashMap<String, String>,
    reserved: &[&str],
    owner: &str,
) -> Result<Value, Failure> {
    let mut map = Map::new();
    for (key, value) in properties {
        if reserved.contains(&key.as_str()) {
            return Err(Failure::Service(ServiceError::invalid(format!(
                "property {key:?} of {owner} is written by the backend itself"
            ))));
        }
        map.insert(key.clone(), Value::String(value.clone()));
    }
    Ok(Value::Object(map))
}

/// The statement that writes `node` (MERGE on label and id).
pub(super) fn node_statement(node: &GraphNode) -> ServiceResult<Statement> {
    let props = properties_param(&node.properties, RESERVED_NODE_PROPERTIES, &node.id)
        .map_err(Failure::into_service)?;
    let label =
        legalis_core::knowledge_graph::cypher::identifier("node label", node.node_type.name())
            .map_err(|err| ServiceError::invalid(err.to_string()))?;
    Ok(Statement::new(format!(
        "MERGE (n:{label} {{id: $id}}) ON CREATE SET n.created_at = $created_at \
         SET n += $props, n.updated_at = $updated_at RETURN n.id AS id"
    ))
    .param("id", node.id.clone())
    .param("created_at", node.created_at.to_rfc3339())
    .param("updated_at", node.updated_at.to_rfc3339())
    .param("props", props))
}

/// The statement that writes `edge` (both end points must exist).
pub(super) fn edge_statement(edge: &GraphEdge) -> ServiceResult<Statement> {
    if !edge.weight.is_finite() {
        return Err(ServiceError::invalid(format!(
            "edge {} has a non-finite weight",
            edge.id
        )));
    }
    let owner = format!("edge {}", edge.id);
    let props = properties_param(&edge.properties, RESERVED_EDGE_PROPERTIES, &owner)
        .map_err(Failure::into_service)?;
    let rel_type = legalis_core::knowledge_graph::cypher::identifier(
        "relationship type",
        edge.edge_type.name(),
    )
    .map_err(|err| ServiceError::invalid(err.to_string()))?;
    Ok(Statement::new(format!(
        "MATCH (a {{id: $from}}) MATCH (b {{id: $to}}) \
         MERGE (a)-[r:{rel_type} {{id: $edge_id}}]->(b) ON CREATE SET r.created_at = $created_at \
         SET r += $props, r.weight = $weight RETURN r.id AS id"
    ))
    .param("from", edge.from_id.clone())
    .param("to", edge.to_id.clone())
    .param("edge_id", edge.id.to_string())
    .param("created_at", edge.created_at.to_rfc3339())
    .param("weight", edge.weight)
    .param("props", props))
}

/// Runs `statement` in a transaction and commits only if it returned
/// exactly one row; otherwise rolls back and returns `missing`.
async fn write_one(
    client: &Neo4jClient,
    statement: &Statement,
    missing: impl FnOnce(usize) -> GraphError,
) -> Result<(), Failure> {
    let mut tx = client.begin().await.map_err(map_net)?;
    let result = match tx.run(statement).await {
        Ok(result) => result,
        Err(err) => {
            // The server ends the transaction on a failed statement; a
            // rollback error adds nothing to the original one.
            let _ = tx.rollback().await;
            return Err(map_net(err).into());
        }
    };
    let rows = result.rows().len();
    if rows != 1 {
        tx.rollback().await.map_err(map_net)?;
        return Err(Failure::Graph(missing(rows)));
    }
    tx.commit().await.map_err(map_net)?;
    Ok(())
}

impl Neo4jBackend {
    /// A backend for `config` reached with `options` (API family, HTTP
    /// options). Nothing is contacted until [`Self::connect`].
    pub fn with_options(config: Neo4jConfig, options: Neo4jConnectOptions) -> Self {
        Self {
            config,
            connected: false,
            stats: Neo4jStats::default(),
            client: ClientSlot::with_options(options),
        }
    }

    fn connected_client(&self) -> ServiceResult<Arc<Neo4jClient>> {
        match (self.connected, self.client.client()) {
            (true, Some(client)) => Ok(client),
            _ => Err(ServiceError::invalid(
                "not connected to Neo4j: call connect first",
            )),
        }
    }

    /// Connects: builds the HTTP client and runs `RETURN 1` against the
    /// database, so a wrong URL, database, password or certificate is an
    /// error here.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for an empty URI or a password without
    /// a user name; [`ServiceError::Unsupported`] for a Bolt URI;
    /// [`ServiceError::Refused`] when Neo4j refuses the credentials;
    /// [`ServiceError::Integrity`] when the server's answer is not the
    /// expected row; network errors.
    pub async fn connect_async(&mut self) -> ServiceResult<()> {
        self.connected = false;
        self.client.set_client(None);
        let client = build_client(&self.config, &self.client.options())?;
        let result = client
            .run(&Statement::new("RETURN 1 AS ok"))
            .await
            .map_err(map_net)?;
        let answered_one = result.rows().len() == 1
            && result.rows()[0].value("ok").and_then(Value::as_i64) == Some(1);
        if !answered_one {
            return Err(ServiceError::Integrity(
                "the Neo4j server did not answer RETURN 1 with one row".to_string(),
            ));
        }
        self.client.set_client(Some(Arc::new(client)));
        self.connected = true;
        Ok(())
    }

    /// [`Self::connect_async`] for synchronous callers (on a dedicated I/O
    /// thread).
    ///
    /// # Errors
    ///
    /// As [`Self::connect_async`].
    pub fn try_connect(&mut self) -> ServiceResult<()> {
        block_on_scoped(self.connect_async())?
    }

    /// Writes `node` (MERGE on its label and id; properties are set, the
    /// creation time only when the node is new).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when not connected or for a reserved
    /// property ([`RESERVED_NODE_PROPERTIES`]); the errors of the server.
    pub async fn create_node_async(&mut self, node: &GraphNode) -> ServiceResult<()> {
        self.create_node_inner(node)
            .await
            .map_err(Failure::into_service)
    }

    async fn create_node_inner(&mut self, node: &GraphNode) -> Result<(), Failure> {
        let client = self.connected_client()?;
        let statement = node_statement(node)?;
        write_one(&client, &statement, |_| {
            GraphError::NodeNotFound(node.id.clone())
        })
        .await?;
        self.stats.nodes_created += 1;
        Ok(())
    }

    /// [`Self::create_node_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::create_node_async`].
    pub fn try_create_node(&mut self, node: &GraphNode) -> ServiceResult<()> {
        block_on_scoped(self.create_node_async(node))?
    }

    /// Writes `edge` between two existing nodes (matched by id); the
    /// transaction is rolled back when an end point is missing.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when not connected, for a reserved
    /// property ([`RESERVED_EDGE_PROPERTIES`]), a non-finite weight, or end
    /// points that do not exist (or are not unique); the errors of the
    /// server.
    pub async fn create_edge_async(&mut self, edge: &GraphEdge) -> ServiceResult<()> {
        self.create_edge_inner(edge)
            .await
            .map_err(Failure::into_service)
    }

    async fn create_edge_inner(&mut self, edge: &GraphEdge) -> Result<(), Failure> {
        let client = self.connected_client()?;
        let statement = edge_statement(edge)?;
        write_one(&client, &statement, |rows| {
            if rows == 0 {
                GraphError::NodeNotFound(format!("{} or {}", edge.from_id, edge.to_id))
            } else {
                GraphError::InvalidQuery(format!(
                    "the end points of edge {} match {rows} node pairs; ids must be unique",
                    edge.id
                ))
            }
        })
        .await?;
        self.stats.edges_created += 1;
        Ok(())
    }

    /// [`Self::create_edge_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::create_edge_async`].
    pub fn try_create_edge(&mut self, edge: &GraphEdge) -> ServiceResult<()> {
        block_on_scoped(self.create_edge_async(edge))?
    }

    /// Runs `statement` (with its parameters) in its own auto-commit
    /// transaction and returns the typed result.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] when not connected; Neo4j errors
    /// (syntax, constraints) as [`ServiceError::Network`] with the Neo4j
    /// code; [`ServiceError::Refused`] for authentication.
    pub async fn run_async(&mut self, statement: &Statement) -> ServiceResult<QueryResult> {
        let client = self.connected_client()?;
        let result = client.run(statement).await.map_err(map_net)?;
        self.stats.queries_executed += 1;
        Ok(result)
    }

    /// [`Self::run_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::run_async`].
    pub fn run(&mut self, statement: &Statement) -> ServiceResult<QueryResult> {
        block_on_scoped(self.run_async(statement))?
    }

    /// Runs a [`GraphQuery`] through [`GraphQuery::try_to_statement`].
    ///
    /// # Errors
    ///
    /// As [`Self::run`], and [`ServiceError::InvalidInput`] for a query that
    /// cannot match anything.
    pub fn run_query(&mut self, query: &GraphQuery) -> ServiceResult<QueryResult> {
        let statement = query
            .try_to_statement()
            .map_err(|err| ServiceError::invalid(err.to_string()))?;
        self.run(&statement)
    }

    /// Runs Cypher text with parameters; rows as text (see
    /// [`Self::execute_cypher`]).
    ///
    /// # Errors
    ///
    /// As [`Self::run`].
    pub fn try_execute_cypher_with(
        &mut self,
        query: &str,
        parameters: &Map<String, Value>,
    ) -> ServiceResult<Vec<HashMap<String, String>>> {
        let mut statement = Statement::new(query);
        for (key, value) in parameters {
            statement = statement.param(key, value.clone());
        }
        Ok(rows_as_text(&self.run(&statement)?))
    }

    pub(super) fn execute_cypher_inner(
        &mut self,
        query: &str,
    ) -> Result<Vec<HashMap<String, String>>, GraphError> {
        if !self.connected {
            return Err(GraphError::NotConnected);
        }
        self.try_execute_cypher_with(query, &Map::new())
            .map_err(service_to_graph)
    }

    pub(super) fn connect_inner(&mut self) -> Result<(), GraphError> {
        self.try_connect().map_err(service_to_graph)
    }

    pub(super) fn create_node_sync(&mut self, node: &GraphNode) -> Result<(), GraphError> {
        if !self.connected {
            return Err(GraphError::NotConnected);
        }
        block_on_scoped(self.create_node_inner(node))
            .map_err(service_to_graph)?
            .map_err(Failure::into_graph)
    }

    pub(super) fn create_edge_sync(&mut self, edge: &GraphEdge) -> Result<(), GraphError> {
        if !self.connected {
            return Err(GraphError::NotConnected);
        }
        block_on_scoped(self.create_edge_inner(edge))
            .map_err(service_to_graph)?
            .map_err(Failure::into_graph)
    }

    pub(super) fn disconnect_inner(&mut self) {
        self.connected = false;
        self.client.set_client(None);
    }
}
