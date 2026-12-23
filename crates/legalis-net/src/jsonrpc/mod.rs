//! JSON-RPC 2.0 client over [`HttpClient`]: single calls, notifications and
//! batches, with id matching and typed remote errors.
//!
//! Calls are `POST`ed as `application/json`. Redirects are not followed
//! (whatever the [`HttpClient`] was built with): a followed redirect would
//! hand the request, its API-key headers and any signed transaction to
//! another origin. A `3xx` answer is [`NetError::Status`];
//! [`JsonRpcClient::follow_redirects`] opts in. A server's error object
//! becomes [`NetError::Rpc`] (code, message, `data` as JSON text); a reply
//! that is not a valid JSON-RPC 2.0 response for the request (wrong
//! version, missing or mismatched id, both or neither of `result` and
//! `error`) is [`NetError::Protocol`]. JSON-RPC requests are not retried
//! unless the client is marked idempotent ([`JsonRpcClient::idempotent`]),
//! which suits read-only methods such as Ethereum's `eth_call`.
//!
//! A runnable round trip against the `test-util` mock server:
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::http::HttpClient;
//! use legalis_net::jsonrpc::JsonRpcClient;
//! use legalis_net::test_util::{MockHttpServer, MockResponse};
//!
//! let server = MockHttpServer::start()?;
//! server.on("POST", "/rpc").respond_with(|req| {
//!     let call: serde_json::Value = req.json().unwrap_or_default();
//!     MockResponse::json(200, &serde_json::json!({"jsonrpc": "2.0", "id": call["id"], "result": "0x1"}))
//! });
//! let rpc = JsonRpcClient::new(HttpClient::new(&server.client_options())?, &server.url("/rpc"))?;
//! let chain: String = rpc.call("eth_chainId", ()).await?;
//! assert_eq!(chain, "0x1");
//! # Ok(())
//! # }
//! ```
//!
//! Against a real node:
//!
//! ```no_run
//! # async fn run() -> Result<(), legalis_net::NetError> {
//! use legalis_net::http::HttpClient;
//! use legalis_net::jsonrpc::JsonRpcClient;
//!
//! let http = HttpClient::new(&legalis_net::HttpClientOptions::new())?;
//! let rpc = JsonRpcClient::new(http, "https://node.example/rpc")?.idempotent(true);
//! let block: String = rpc.call("eth_blockNumber", ()).await?;
//!
//! let mut batch = rpc.batch();
//! let a = batch.call("eth_chainId", ())?;
//! let b = batch.call("eth_gasPrice", ())?;
//! let mut replies = batch.send().await?;
//! let chain: String = replies.take(a)?;
//! let gas: String = replies.take(b)?;
//! # drop((block, chain, gas));
//! # Ok(())
//! # }
//! ```

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};

use crate::error::NetError;
use crate::http::{Headers, HttpClient, Request, Response};

/// The protocol version string.
pub const VERSION: &str = "2.0";

/// A JSON-RPC 2.0 client for one endpoint.
#[derive(Debug, Clone)]
pub struct JsonRpcClient {
    /// The caller's client, used with [`Self::follow_redirects`].
    following: HttpClient,
    /// The same client with redirects off (the default).
    strict: HttpClient,
    follow_redirects: bool,
    url: String,
    next_id: Arc<AtomicU64>,
    idempotent: bool,
    headers: Headers,
}

/// Handle of a call inside a [`Batch`], used to take its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CallId(u64);

impl CallId {
    /// The numeric request id sent on the wire.
    pub fn value(self) -> u64 {
        self.0
    }
}

impl JsonRpcClient {
    /// A client posting to `url` through `http`. Redirects are not followed
    /// even if `http` would follow them (see [`HttpClient::without_redirects`]
    /// and [`Self::follow_redirects`]).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`]; the errors of
    /// [`HttpClient::without_redirects`].
    pub fn new(http: HttpClient, url: &str) -> Result<Self, NetError> {
        Request::post(url)?;
        Ok(Self {
            strict: http.without_redirects()?,
            following: http,
            follow_redirects: false,
            url: url.to_string(),
            next_id: Arc::new(AtomicU64::new(1)),
            idempotent: false,
            headers: Headers::new(),
        })
    }

    /// Follow redirects as the [`HttpClient`] given to [`Self::new`] is
    /// configured to (off by default).
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// Whether redirects are followed.
    pub fn follows_redirects(&self) -> bool {
        self.follow_redirects && self.following.max_redirects() != 0
    }

    fn http(&self) -> &HttpClient {
        if self.follow_redirects {
            &self.following
        } else {
            &self.strict
        }
    }

    /// Declare the endpoint's methods safe to repeat, so failed calls are
    /// retried by the HTTP layer.
    pub fn idempotent(mut self, idempotent: bool) -> Self {
        self.idempotent = idempotent;
        self
    }

    /// Send `name: value` with every request (an API key, for example).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidHeader`].
    pub fn header(mut self, name: &str, value: &str) -> Result<Self, NetError> {
        self.headers.insert(name, value)?;
        Ok(self)
    }

    /// Call `method` with `params` (a sequence, a map / struct, or `()` for
    /// none) and decode the result into `R`.
    ///
    /// # Errors
    ///
    /// [`NetError::Rpc`] for an error reply, [`NetError::Protocol`] for an
    /// invalid reply, [`NetError::Decode`] if the result does not fit `R`,
    /// [`NetError::InvalidRequest`] for unusable params, and the transport
    /// errors of [`HttpClient::send`].
    pub async fn call<P, R>(&self, method: &str, params: P) -> Result<R, NetError>
    where
        P: serde::Serialize,
        R: serde::de::DeserializeOwned,
    {
        let id = self.next_id();
        let envelope = request_object(method, &params, Some(id))?;
        let response = self.post(&Value::Object(envelope)).await?;
        let value = parse_body(&response)?;
        let object = match value {
            Value::Object(object) => object,
            _ => return Err(NetError::protocol("the reply to a call is not an object")),
        };
        let (reply_id, outcome) = parse_reply(object)?;
        if reply_id.is_none() {
            // A server that could not read the request (parse error,
            // invalid request) answers with `"id": null` and an error.
            if let Err(error) = outcome {
                return Err(error);
            }
        }
        if reply_id != Some(id) {
            return Err(NetError::protocol(format!(
                "reply id {reply_id:?} does not match request id {id}"
            )));
        }
        decode(outcome?)
    }

    /// Send a notification (no id, no reply expected).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for unusable params, and the transport
    /// errors of [`HttpClient::send`] (a non-2xx answer is
    /// [`NetError::Status`]).
    pub async fn notify<P: serde::Serialize>(
        &self,
        method: &str,
        params: P,
    ) -> Result<(), NetError> {
        let envelope = request_object(method, &params, None)?;
        let response = self.post(&Value::Object(envelope)).await?;
        response.error_for_status().map(|_| ())
    }

    /// Start a batch.
    pub fn batch(&self) -> Batch<'_> {
        Batch {
            client: self,
            entries: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn post(&self, body: &Value) -> Result<Response, NetError> {
        let request = Request::post(&self.url)?
            .headers_from(self.headers.clone())
            .header("accept", "application/json")?
            .json(body)?
            .idempotent(self.idempotent);
        self.http().send_any_status(request).await
    }
}

/// A JSON-RPC batch under construction.
#[derive(Debug)]
pub struct Batch<'a> {
    client: &'a JsonRpcClient,
    entries: Vec<Value>,
    calls: Vec<u64>,
}

impl Batch<'_> {
    /// Add a call; its result is taken from [`BatchReplies::take`].
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for unusable params.
    pub fn call<P: serde::Serialize>(
        &mut self,
        method: &str,
        params: P,
    ) -> Result<CallId, NetError> {
        let id = self.client.next_id();
        self.entries
            .push(Value::Object(request_object(method, &params, Some(id))?));
        self.calls.push(id);
        Ok(CallId(id))
    }

    /// Add a notification.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for unusable params.
    pub fn notify<P: serde::Serialize>(&mut self, method: &str, params: P) -> Result<(), NetError> {
        self.entries
            .push(Value::Object(request_object(method, &params, None)?));
        Ok(())
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Send the batch. Replies may arrive in any order; they are matched by
    /// id.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for an empty batch; [`NetError::Rpc`]
    /// when the server rejects the batch as a whole with a single error
    /// object; [`NetError::Protocol`] for replies with unknown, duplicate or
    /// missing ids; the transport errors of [`HttpClient::send`].
    pub async fn send(self) -> Result<BatchReplies, NetError> {
        if self.entries.is_empty() {
            return Err(NetError::invalid_request(
                "a JSON-RPC batch must not be empty",
            ));
        }
        let response = self.client.post(&Value::Array(self.entries)).await?;
        if self.calls.is_empty() {
            // Only notifications: the server sends nothing back.
            response.error_for_status()?;
            return Ok(BatchReplies {
                replies: HashMap::new(),
            });
        }
        let value = parse_body(&response)?;
        let items = match value {
            Value::Array(items) => items,
            Value::Object(object) => {
                // A single error object rejects the whole batch.
                let (_, outcome) = parse_reply(object)?;
                return match outcome {
                    Err(error) => Err(error),
                    Ok(_) => Err(NetError::protocol(
                        "the reply to a batch is a single result, not an array",
                    )),
                };
            }
            _ => return Err(NetError::protocol("the reply to a batch is not an array")),
        };
        let mut replies = HashMap::with_capacity(items.len());
        for item in items {
            let Value::Object(object) = item else {
                return Err(NetError::protocol("a batch reply entry is not an object"));
            };
            let (id, outcome) = parse_reply(object)?;
            let Some(id) = id else {
                // An error without id reports an invalid entry of ours.
                return match outcome {
                    Err(error) => Err(error),
                    Ok(_) => Err(NetError::protocol("a batch reply entry has no id")),
                };
            };
            if !self.calls.contains(&id) {
                return Err(NetError::protocol(format!(
                    "a batch reply carries unknown id {id}"
                )));
            }
            if replies.insert(id, outcome).is_some() {
                return Err(NetError::protocol(format!(
                    "the batch reply carries id {id} twice"
                )));
            }
        }
        if let Some(missing) = self.calls.iter().find(|id| !replies.contains_key(id)) {
            return Err(NetError::protocol(format!(
                "the batch reply lacks id {missing}"
            )));
        }
        Ok(BatchReplies { replies })
    }
}

/// Replies of a sent batch, by call.
#[derive(Debug)]
pub struct BatchReplies {
    replies: HashMap<u64, Result<Value, NetError>>,
}

impl BatchReplies {
    /// Take the outcome of `call`, decoded into `R`.
    ///
    /// # Errors
    ///
    /// [`NetError::Rpc`] if the call failed remotely, [`NetError::Decode`]
    /// if the result does not fit `R`, [`NetError::InvalidRequest`] if the
    /// call was already taken or belongs to another batch.
    pub fn take<R: serde::de::DeserializeOwned>(&mut self, call: CallId) -> Result<R, NetError> {
        let outcome = self.replies.remove(&call.0).ok_or_else(|| {
            NetError::invalid_request(format!(
                "no reply for call {} (already taken or from another batch)",
                call.0
            ))
        })?;
        decode(outcome?)
    }

    /// Calls whose replies have not been taken yet.
    pub fn remaining(&self) -> usize {
        self.replies.len()
    }
}

fn request_object<P: serde::Serialize>(
    method: &str,
    params: &P,
    id: Option<u64>,
) -> Result<Map<String, Value>, NetError> {
    if method.is_empty() {
        return Err(NetError::invalid_request(
            "the JSON-RPC method name is empty",
        ));
    }
    let params = serde_json::to_value(params)
        .map_err(|e| NetError::invalid_request(format!("JSON-RPC params: {e}")))?;
    let mut object = Map::new();
    object.insert("jsonrpc".to_string(), Value::from(VERSION));
    object.insert("method".to_string(), Value::from(method));
    match params {
        Value::Null => {}
        Value::Array(_) | Value::Object(_) => {
            object.insert("params".to_string(), params);
        }
        _ => {
            return Err(NetError::invalid_request(
                "JSON-RPC params must be an array, an object, or absent",
            ));
        }
    }
    if let Some(id) = id {
        object.insert("id".to_string(), Value::from(id));
    }
    Ok(object)
}

fn parse_body(response: &Response) -> Result<Value, NetError> {
    match serde_json::from_slice::<Value>(response.body()) {
        Ok(value) => Ok(value),
        // Not JSON: report the HTTP failure if there was one.
        Err(e) => match response.clone().error_for_status() {
            Err(status) => Err(status),
            Ok(_) => Err(NetError::Decode {
                what: "JSON-RPC reply".to_string(),
                source: Box::new(e),
            }),
        },
    }
}

/// Validate one reply object; returns its id (`None` for `null`) and the
/// result or the remote error.
fn parse_reply(
    mut object: Map<String, Value>,
) -> Result<(Option<u64>, Result<Value, NetError>), NetError> {
    if object.get("jsonrpc").and_then(Value::as_str) != Some(VERSION) {
        return Err(NetError::protocol("the reply is not JSON-RPC 2.0"));
    }
    let id = match object.get("id") {
        None => return Err(NetError::protocol("the reply has no id member")),
        Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .ok_or_else(|| NetError::protocol(format!("unexpected reply id {value}")))?,
        ),
    };
    let result = object.remove("result");
    let error = object.remove("error");
    let outcome = match (result, error) {
        (Some(result), None) => Ok(result),
        (None, Some(error)) => Err(rpc_error(error)?),
        (Some(_), Some(_)) => {
            return Err(NetError::protocol("the reply has both result and error"));
        }
        (None, None) => {
            return Err(NetError::protocol("the reply has neither result nor error"));
        }
    };
    Ok((id, outcome))
}

fn rpc_error(error: Value) -> Result<NetError, NetError> {
    let Value::Object(mut error) = error else {
        return Err(NetError::protocol("the error member is not an object"));
    };
    let code = error
        .get("code")
        .and_then(Value::as_i64)
        .ok_or_else(|| NetError::protocol("the error object has no integer code"))?;
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .ok_or_else(|| NetError::protocol("the error object has no message"))?
        .to_string();
    let data = error.remove("data").map(|d| d.to_string());
    Ok(NetError::Rpc {
        code,
        message,
        data,
    })
}

fn decode<R: serde::de::DeserializeOwned>(value: Value) -> Result<R, NetError> {
    serde_json::from_value(value).map_err(|e| NetError::Decode {
        what: "JSON-RPC result".to_string(),
        source: Box::new(e),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    }

    #[test]
    fn request_envelopes() -> Result<(), NetError> {
        let call = request_object("sum", &[1, 2], Some(7))?;
        assert_eq!(
            Value::Object(call),
            json!({"jsonrpc":"2.0","method":"sum","params":[1,2],"id":7})
        );
        let note = request_object("ping", &(), None)?;
        assert_eq!(
            Value::Object(note),
            json!({"jsonrpc":"2.0","method":"ping"})
        );
        assert!(request_object("x", &5, Some(1)).is_err());
        assert!(request_object("", &(), Some(1)).is_err());
        Ok(())
    }

    #[test]
    fn reply_validation() {
        assert!(matches!(
            parse_reply(obj(json!({"jsonrpc":"2.0","id":1,"result":3}))),
            Ok((Some(1), Ok(_)))
        ));
        assert!(matches!(
            parse_reply(obj(
                json!({"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"no"}})
            )),
            Ok((Some(1), Err(NetError::Rpc { code: -32601, .. })))
        ));
        for bad in [
            json!({"id":1,"result":3}),
            json!({"jsonrpc":"2.0","result":3}),
            json!({"jsonrpc":"2.0","id":"a","result":3}),
            json!({"jsonrpc":"2.0","id":1}),
            json!({"jsonrpc":"2.0","id":1,"result":1,"error":{"code":1,"message":"m"}}),
            json!({"jsonrpc":"2.0","id":1,"error":{"message":"m"}}),
        ] {
            assert!(
                matches!(
                    parse_reply(obj(bad.clone())),
                    Err(NetError::Protocol { .. })
                ),
                "{bad}"
            );
        }
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    fn samples() -> Vec<Vec<u8>> {
        [
            &br#"{"jsonrpc":"2.0","id":1,"result":{"a":[1,2.5,-3e10,"x\u00e9"]}}"#[..],
            br#"{"jsonrpc":"2.0","id":18446744073709551615,"error":{"code":-32601,"message":"no such method","data":{"x":1}}}"#,
            br#"[{"jsonrpc":"2.0","id":1,"result":1},{"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"bad"}}]"#,
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    fn parse(data: &[u8]) {
        let Ok(value) = serde_json::from_slice::<Value>(data) else {
            return;
        };
        let objects = match value {
            Value::Array(items) => items,
            other => vec![other],
        };
        for object in objects {
            if let Value::Object(object) = object
                && let Ok((_, Ok(result))) = parse_reply(object)
            {
                let _ = decode::<Vec<u64>>(result);
            }
        }
    }

    /// Every truncation, bit flip and number edit (ids and codes at and
    /// beyond their integer limits) of valid replies returns.
    #[test]
    fn every_mutation_of_valid_replies_returns() {
        for sample in samples() {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                parse(cut);
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                parse(&flipped);
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, true) {
                parse(&edited);
            }
        }
    }

    proptest! {

        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..512)) {
            parse(&data);
        }
        #[test]
        fn structurally_mutated_replies_never_panic(
            data in crate::fuzz_support::one_mutated_text(samples()),
        ) {
            parse(&data);
        }
    }
}
