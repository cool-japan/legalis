//! A mock Neo4j HTTP server for the Query API v2 and the legacy
//! transactional HTTP API.
//!
//! [`MockNeo4j`] has no Cypher engine: a handler registered with
//! [`MockNeo4j::on_query`] answers each statement from its text and
//! parameters. Everything around it is real state: authentication,
//! transactions with ids, statements buffered until commit and discarded
//! on rollback or failure, the Aura cluster-affinity header, and the
//! documented response and error shapes of both APIs.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::neo4j::{Neo4jApi, Neo4jClient, Statement};
//! use legalis_net::test_util::neo4j::{MockNeo4j, QueryReply};
//! use serde_json::json;
//!
//! let server = MockNeo4j::start(Neo4jApi::Query)?;
//! server.on_query(|_, params| QueryReply::rows(&["n"], vec![vec![params["x"].clone()]]));
//! let client = Neo4jClient::builder(&server.url())
//!     .http_options(server.client_options())
//!     .build()?;
//! let result = client.run(&Statement::new("RETURN $x AS n").param("x", 7)).await?;
//! assert_eq!(result.rows()[0].get::<i64>("n")?, 7);
//! assert_eq!(server.committed(), vec![("RETURN $x AS n".to_string(), json!({"x": 7}))]);
//! # Ok(())
//! # }
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::http::HttpClientOptions;
use crate::neo4j::Neo4jApi;

/// Fields and rows of a successful statement.
type ResultTable = (Vec<String>, Vec<Vec<Value>>);

/// The answer of the query handler to one statement.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryReply {
    outcome: Result<ResultTable, (String, String)>,
}

impl QueryReply {
    /// A result with these fields and rows.
    pub fn rows(fields: &[&str], rows: Vec<Vec<Value>>) -> Self {
        Self {
            outcome: Ok((fields.iter().map(|f| (*f).to_string()).collect(), rows)),
        }
    }

    /// A Neo4j error (`Neo.ClientError.Statement.SyntaxError`, ...).
    pub fn error(code: &str, message: &str) -> Self {
        Self {
            outcome: Err((code.to_string(), message.to_string())),
        }
    }
}

/// A failure the mock produces for every request until cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Neo4jFault {
    /// Answer with this Neo4j error code in the `errors` array (with the
    /// API's normal status: 202 or 200).
    Error(&'static str),
    /// Answer this HTTP status with a plain-text body.
    Status(u16),
    /// Answer with a body that is not JSON.
    MalformedReply,
    /// Answer correctly after this delay.
    Delay(Duration),
}

type Handler = Arc<dyn Fn(&str, &Value) -> QueryReply + Send + Sync>;
type Executed = (String, Value);

struct Neo4jState {
    api: Neo4jApi,
    base_url: String,
    database: String,
    authorization: Option<String>,
    handler: Option<Handler>,
    statements: Vec<Executed>,
    committed: Vec<Executed>,
    transactions: BTreeMap<String, Vec<Executed>>,
    next_id: u64,
    bookmark: u64,
    affinity: Option<String>,
    fault: Option<Neo4jFault>,
}

fn lock(state: &Mutex<Neo4jState>) -> MutexGuard<'_, Neo4jState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A mock Neo4j server on `http://127.0.0.1:<port>`.
pub struct MockNeo4j {
    server: MockHttpServer,
    state: Arc<Mutex<Neo4jState>>,
}

impl fmt::Debug for MockNeo4j {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockNeo4j")
            .field("url", &self.url())
            .finish_non_exhaustive()
    }
}

impl MockNeo4j {
    /// Start a server speaking `api` for the database `neo4j`, with
    /// authentication disabled until [`Self::basic_auth`] or
    /// [`Self::bearer_token`].
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the server cannot bind.
    pub fn start(api: Neo4jApi) -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(Neo4jState {
            api,
            base_url: server.base_url(),
            database: "neo4j".to_string(),
            authorization: None,
            handler: None,
            statements: Vec::new(),
            committed: Vec::new(),
            transactions: BTreeMap::new(),
            next_id: 0,
            bookmark: 0,
            affinity: None,
            fault: None,
        }));
        for method in ["POST", "DELETE", "GET", "PUT"] {
            let shared = Arc::clone(&state);
            server
                .on_prefix(method, "/")
                .respond_with(move |request| handle(&shared, request));
        }
        Ok(Self { server, state })
    }

    /// The base URL.
    pub fn url(&self) -> String {
        self.server.base_url()
    }

    /// Client options for this server (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Require HTTP Basic with these credentials.
    pub fn basic_auth(&self, user: &str, password: &str) {
        lock(&self.state).authorization = Some(format!(
            "Basic {}",
            STANDARD.encode(format!("{user}:{password}"))
        ));
    }

    /// Require this bearer token.
    pub fn bearer_token(&self, token: &str) {
        lock(&self.state).authorization = Some(format!("Bearer {token}"));
    }

    /// Answer statements with `handler(statement, parameters)`.
    pub fn on_query(&self, handler: impl Fn(&str, &Value) -> QueryReply + Send + Sync + 'static) {
        lock(&self.state).handler = Some(Arc::new(handler));
    }

    /// Behave like Aura: return this `neo4j-cluster-affinity` value when a
    /// transaction opens (Query API) and require it on every later request
    /// of the transaction.
    pub fn cluster_affinity(&self, value: &str) {
        lock(&self.state).affinity = Some(value.to_string());
    }

    /// Fail every request as described until [`Self::clear_fault`].
    pub fn set_fault(&self, fault: Neo4jFault) {
        lock(&self.state).fault = Some(fault);
    }

    /// Answer normally again.
    pub fn clear_fault(&self) {
        lock(&self.state).fault = None;
    }

    /// Every statement executed successfully, committed or not.
    pub fn statements(&self) -> Vec<(String, Value)> {
        lock(&self.state).statements.clone()
    }

    /// Statements whose transaction committed, in commit order.
    pub fn committed(&self) -> Vec<(String, Value)> {
        lock(&self.state).committed.clone()
    }

    /// Transactions open on the server.
    pub fn open_transactions(&self) -> usize {
        lock(&self.state).transactions.len()
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn errors_body(code: &str, message: &str) -> Value {
    json!({"errors": [{"code": code, "message": message}]})
}

impl Neo4jState {
    fn ok_status(&self) -> u16 {
        match self.api {
            Neo4jApi::LegacyHttp => 200,
            _ => 202,
        }
    }

    fn reply(&self, body: &Value) -> MockResponse {
        MockResponse::json(self.ok_status(), body)
    }

    fn error_reply(&self, code: &str, message: &str) -> MockResponse {
        let mut body = errors_body(code, message);
        if self.api == Neo4jApi::LegacyHttp {
            body["results"] = json!([]);
        }
        self.reply(&body)
    }

    /// Run the statements of a request body through the handler.
    fn execute(&mut self, statements: &[(String, Value)]) -> Result<Vec<Value>, (String, String)> {
        let handler = self.handler.clone();
        let mut results = Vec::new();
        for (text, params) in statements {
            let reply = match &handler {
                Some(handler) => handler(text, params),
                None => QueryReply::error(
                    "Neo.DatabaseError.General.UnknownError",
                    "the mock has no query handler",
                ),
            };
            let (fields, rows) = reply.outcome?;
            self.statements.push((text.clone(), params.clone()));
            results.push(json!({"fields": fields, "values": rows}));
        }
        Ok(results)
    }

    fn new_transaction(&mut self) -> String {
        self.next_id += 1;
        let id = match self.api {
            Neo4jApi::LegacyHttp => self.next_id.to_string(),
            _ => format!("tx{:04}", self.next_id),
        };
        self.transactions.insert(id.clone(), Vec::new());
        id
    }

    fn next_bookmark(&mut self) -> String {
        self.bookmark += 1;
        format!("FB:mock{}", self.bookmark)
    }
}

fn statements_of(api: Neo4jApi, body: &Value) -> Result<Vec<(String, Value)>, &'static str> {
    let one = |s: &Value| -> Result<(String, Value), &'static str> {
        let text = s
            .get("statement")
            .and_then(Value::as_str)
            .ok_or("statement missing")?;
        let params = s.get("parameters").cloned().unwrap_or_else(|| json!({}));
        if !params.is_object() {
            return Err("parameters must be an object");
        }
        Ok((text.to_string(), params))
    };
    match api {
        Neo4jApi::LegacyHttp => body
            .get("statements")
            .and_then(Value::as_array)
            .map(|items| items.iter().map(one).collect())
            .unwrap_or_else(|| Ok(Vec::new())),
        _ => match body.get("statement") {
            None => Ok(Vec::new()),
            Some(_) => one(body).map(|s| vec![s]),
        },
    }
}

fn legacy_results(results: &[Value]) -> Value {
    Value::Array(
        results
            .iter()
            .map(|r| {
                let data: Vec<Value> = r["values"]
                    .as_array()
                    .map(|rows| {
                        rows.iter()
                            .map(|row| {
                                let meta: Vec<Value> = row
                                    .as_array()
                                    .map(|v| v.iter().map(|_| Value::Null).collect())
                                    .unwrap_or_default();
                                json!({"row": row, "meta": meta})
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                json!({"columns": r["fields"], "data": data})
            })
            .collect(),
    )
}

fn handle(state: &Mutex<Neo4jState>, request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    let delay = match state.fault {
        Some(Neo4jFault::Error(code)) => return state.error_reply(code, "injected failure"),
        Some(Neo4jFault::Status(status)) => {
            return MockResponse::text(status, "Internal Server Error");
        }
        Some(Neo4jFault::MalformedReply) => {
            return MockResponse::new(state.ok_status())
                .header("content-type", "application/json")
                .body("{\"data\": ");
        }
        Some(Neo4jFault::Delay(delay)) => delay,
        None => Duration::ZERO,
    };
    if let Some(expected) = &state.authorization
        && request.header("authorization") != Some(expected.as_str())
    {
        return MockResponse::json(
            401,
            &errors_body(
                "Neo.ClientError.Security.Unauthorized",
                "Invalid username or password.",
            ),
        );
    }
    let body: Value = if request.body().is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(request.body()) {
            Ok(value) => value,
            Err(_) => {
                return state.error_reply("Neo.ClientError.Request.InvalidFormat", "invalid JSON");
            }
        }
    };
    let statements = match statements_of(state.api, &body) {
        Ok(statements) => statements,
        Err(reason) => return state.error_reply("Neo.ClientError.Request.Invalid", reason),
    };
    let database = state.database.clone();
    let path = request.path().to_string();
    let rest = match path.strip_prefix(&format!("/db/{database}/")) {
        Some(rest) => rest.to_string(),
        None => {
            return state.error_reply("Neo.ClientError.Database.DatabaseNotFound", "no database");
        }
    };
    let segments: Vec<&str> = rest.split('/').collect();
    let response = match state.api {
        Neo4jApi::LegacyHttp => legacy(&mut state, request.method(), &segments, &statements),
        _ => query_api(&mut state, request, &segments, &statements),
    };
    response.delay(delay)
}

fn query_api(
    state: &mut Neo4jState,
    request: &RecordedRequest,
    segments: &[&str],
    statements: &[(String, Value)],
) -> MockResponse {
    let method = request.method();
    let transaction_json = |id: &str| json!({"id": id, "expires": "2030-01-01T00:01:00Z"});
    let data = |results: &[Value]| {
        results
            .first()
            .cloned()
            .unwrap_or_else(|| json!({"fields": [], "values": []}))
    };
    match (method, segments) {
        ("POST", ["query", "v2"]) => match state.execute(statements) {
            Ok(results) => {
                state.committed.extend(statements.iter().cloned());
                let bookmark = state.next_bookmark();
                state.reply(&json!({"data": data(&results), "bookmarks": [bookmark]}))
            }
            Err((code, message)) => state.error_reply(&code, &message),
        },
        ("POST", ["query", "v2", "tx"]) => {
            let id = state.new_transaction();
            match state.execute(statements) {
                Ok(results) => {
                    if let Some(buffer) = state.transactions.get_mut(&id) {
                        buffer.extend(statements.iter().cloned());
                    }
                    let mut response = state.reply(&json!({
                        "data": data(&results),
                        "bookmarks": [],
                        "transaction": transaction_json(&id),
                    }));
                    if let Some(affinity) = &state.affinity {
                        response = response.header("neo4j-cluster-affinity", affinity);
                    }
                    response
                }
                Err((code, message)) => {
                    state.transactions.remove(&id);
                    state.error_reply(&code, &message)
                }
            }
        }
        (_, ["query", "v2", "tx", id, rest @ ..]) => {
            let id = (*id).to_string();
            if let Some(expected) = &state.affinity
                && request.header("neo4j-cluster-affinity") != Some(expected.as_str())
            {
                return state.error_reply(
                    "Neo.ClientError.Request.Invalid",
                    "the transaction lives on another cluster member",
                );
            }
            if !state.transactions.contains_key(&id) {
                return state.error_reply(
                    "Neo.ClientError.Request.Invalid",
                    &format!("Transaction with Id: \"{id}\" was not found."),
                );
            }
            match (method, rest) {
                ("POST", []) => match state.execute(statements) {
                    Ok(results) => {
                        if let Some(buffer) = state.transactions.get_mut(&id) {
                            buffer.extend(statements.iter().cloned());
                        }
                        state.reply(&json!({
                            "data": data(&results),
                            "bookmarks": [],
                            "transaction": transaction_json(&id),
                        }))
                    }
                    Err((code, message)) => {
                        state.transactions.remove(&id);
                        state.error_reply(&code, &message)
                    }
                },
                ("POST", ["commit"]) => {
                    let buffered = state.transactions.remove(&id).unwrap_or_default();
                    state.committed.extend(buffered);
                    let bookmark = state.next_bookmark();
                    state.reply(&json!({"bookmarks": [bookmark]}))
                }
                ("DELETE", []) => {
                    state.transactions.remove(&id);
                    MockResponse::new(202)
                }
                _ => state.error_reply("Neo.ClientError.Request.Invalid", "unknown endpoint"),
            }
        }
        _ => state.error_reply("Neo.ClientError.Request.Invalid", "unknown endpoint"),
    }
}

fn legacy(
    state: &mut Neo4jState,
    method: &str,
    segments: &[&str],
    statements: &[(String, Value)],
) -> MockResponse {
    let commit_url = |state: &Neo4jState, id: &str| {
        format!("{}/db/{}/tx/{id}/commit", state.base_url, state.database)
    };
    let open_reply = |state: &Neo4jState, id: &str, results: &[Value], status: u16| {
        MockResponse::json(
            status,
            &json!({
                "commit": commit_url(state, id),
                "results": legacy_results(results),
                "transaction": {"expires": "Wed, 01 Jan 2030 00:01:00 GMT"},
                "errors": [],
            }),
        )
    };
    match (method, segments) {
        ("POST", ["tx", "commit"]) => match state.execute(statements) {
            Ok(results) => {
                state.committed.extend(statements.iter().cloned());
                state.reply(&json!({"results": legacy_results(&results), "errors": []}))
            }
            Err((code, message)) => state.error_reply(&code, &message),
        },
        ("POST", ["tx"]) => {
            let id = state.new_transaction();
            match state.execute(statements) {
                Ok(results) => {
                    if let Some(buffer) = state.transactions.get_mut(&id) {
                        buffer.extend(statements.iter().cloned());
                    }
                    let location = format!("{}/db/{}/tx/{id}", state.base_url, state.database);
                    open_reply(state, &id, &results, 201).header("location", &location)
                }
                Err((code, message)) => {
                    state.transactions.remove(&id);
                    state.error_reply(&code, &message)
                }
            }
        }
        (_, ["tx", id, rest @ ..]) => {
            let id = (*id).to_string();
            if !state.transactions.contains_key(&id) {
                return state.error_reply(
                    "Neo.ClientError.Transaction.TransactionNotFound",
                    "Unrecognized transaction id. Transaction may have timed out and been rolled back.",
                );
            }
            match (method, rest) {
                ("POST", []) => match state.execute(statements) {
                    Ok(results) => {
                        if let Some(buffer) = state.transactions.get_mut(&id) {
                            buffer.extend(statements.iter().cloned());
                        }
                        open_reply(state, &id, &results, 200)
                    }
                    Err((code, message)) => {
                        state.transactions.remove(&id);
                        state.error_reply(&code, &message)
                    }
                },
                ("POST", ["commit"]) => match state.execute(statements) {
                    Ok(results) => {
                        let mut buffered = state.transactions.remove(&id).unwrap_or_default();
                        buffered.extend(statements.iter().cloned());
                        state.committed.extend(buffered);
                        state.reply(&json!({"results": legacy_results(&results), "errors": []}))
                    }
                    Err((code, message)) => {
                        state.transactions.remove(&id);
                        state.error_reply(&code, &message)
                    }
                },
                ("DELETE", []) => {
                    state.transactions.remove(&id);
                    state.reply(&json!({"results": [], "errors": []}))
                }
                _ => state.error_reply("Neo.ClientError.Request.Invalid", "unknown endpoint"),
            }
        }
        _ => state.error_reply("Neo.ClientError.Request.Invalid", "unknown endpoint"),
    }
}
