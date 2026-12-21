//! JSON-RPC 2.0 client against a scripted server: calls, typed remote
//! errors, id matching, batches in any order, notifications.

use legalis_net::NetError;
use legalis_net::http::HttpClient;
use legalis_net::jsonrpc::JsonRpcClient;
use legalis_net::test_util::{MockHttpServer, MockResponse, RecordedRequest};
use serde_json::{Value, json};

/// Answer every call in the request (single or batch) with `result` =
/// params[0] + params[1]; method "fail" answers with an error; replies to a
/// batch are reversed to exercise id matching.
fn calculator(req: &RecordedRequest) -> MockResponse {
    let answer = |call: &Value| -> Option<Value> {
        let id = call.get("id")?.clone();
        if call["method"] == "fail" {
            return Some(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"it failed","data":{"why":"test"}}}),
            );
        }
        let p = &call["params"];
        let sum = p[0].as_i64().unwrap_or(0) + p[1].as_i64().unwrap_or(0);
        Some(json!({"jsonrpc":"2.0","id":id,"result":sum}))
    };
    match req.json::<Value>() {
        Ok(Value::Array(calls)) => {
            let mut replies: Vec<Value> = calls.iter().filter_map(answer).collect();
            if replies.is_empty() {
                return MockResponse::new(204);
            }
            replies.reverse();
            MockResponse::json(200, &Value::Array(replies))
        }
        Ok(call) => match answer(&call) {
            Some(reply) => MockResponse::json(200, &reply),
            None => MockResponse::new(204),
        },
        Err(_) => MockResponse::new(400),
    }
}

fn rpc(server: &MockHttpServer) -> JsonRpcClient {
    let http = HttpClient::new(&server.client_options()).expect("http");
    JsonRpcClient::new(http, &server.url("/rpc")).expect("rpc")
}

#[tokio::test]
async fn single_call_and_envelope() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(calculator);
    let sum: i64 = rpc(&server).call("add", [2, 3]).await.expect("call");
    assert_eq!(sum, 5);
    let sent: Value = server.requests()[0].json().expect("json");
    assert_eq!(sent["jsonrpc"], "2.0");
    assert_eq!(sent["method"], "add");
    assert_eq!(sent["params"], json!([2, 3]));
    assert!(sent["id"].is_u64());
}

#[tokio::test]
async fn remote_error_is_typed() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(calculator);
    let err = rpc(&server)
        .call::<_, i64>("fail", [1])
        .await
        .expect_err("remote error");
    match err {
        NetError::Rpc {
            code,
            message,
            data,
            ..
        } => {
            assert_eq!(code, -32000);
            assert_eq!(message, "it failed");
            assert_eq!(data.as_deref(), Some(r#"{"why":"test"}"#));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn error_reply_with_http_500_is_still_an_rpc_error() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(|req| {
        let id = req
            .json::<Value>()
            .map(|v| v["id"].clone())
            .unwrap_or(Value::Null);
        MockResponse::json(
            500,
            &json!({"jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"internal"}}),
        )
    });
    let err = rpc(&server)
        .call::<_, Value>("x", ())
        .await
        .expect_err("error");
    assert!(matches!(err, NetError::Rpc { code: -32603, .. }), "{err:?}");
}

#[tokio::test]
async fn mismatched_or_malformed_replies_are_protocol_errors() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond(MockResponse::json(
        200,
        &json!({"jsonrpc":"2.0","id":999_999,"result":1}),
    ));
    let err = rpc(&server)
        .call::<_, i64>("add", [1, 1])
        .await
        .expect_err("bad id");
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");

    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond(MockResponse::json(
        200,
        &json!({"jsonrpc":"1.0","id":1,"result":1}),
    ));
    let err = rpc(&server)
        .call::<_, i64>("add", [1, 1])
        .await
        .expect_err("bad version");
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");

    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/rpc")
        .respond(MockResponse::text(502, "bad gateway"));
    let err = rpc(&server)
        .call::<_, i64>("add", [1, 1])
        .await
        .expect_err("not json");
    assert!(
        matches!(err, NetError::Status { status: 502, .. }),
        "{err:?}"
    );
}

#[tokio::test]
async fn result_of_the_wrong_type_is_a_decode_error() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(calculator);
    let err = rpc(&server)
        .call::<_, String>("add", [1, 2])
        .await
        .expect_err("type");
    assert!(matches!(err, NetError::Decode { .. }), "{err:?}");
}

#[tokio::test]
async fn batch_matches_out_of_order_replies_by_id() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(calculator);
    let client = rpc(&server);
    let mut batch = client.batch();
    let a = batch.call("add", [1, 2]).expect("a");
    let b = batch.call("add", [10, 20]).expect("b");
    let c = batch.call("fail", [0]).expect("c");
    batch.notify("log", json!({"msg": "hi"})).expect("note");
    assert_eq!(batch.len(), 4);
    let mut replies = batch.send().await.expect("batch");
    assert_eq!(replies.take::<i64>(b).expect("b"), 30);
    assert_eq!(replies.take::<i64>(a).expect("a"), 3);
    assert!(matches!(
        replies.take::<i64>(c),
        Err(NetError::Rpc { code: -32000, .. })
    ));
    assert!(matches!(
        replies.take::<i64>(a),
        Err(NetError::InvalidRequest { .. })
    ));
    let sent: Value = server.requests()[0].json().expect("json");
    assert_eq!(sent.as_array().map(Vec::len), Some(4));
    assert!(sent[3].get("id").is_none(), "notifications carry no id");
}

#[tokio::test]
async fn batch_reply_missing_an_id_is_a_protocol_error() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(|req| {
        let calls = req.json::<Value>().unwrap_or(Value::Null);
        let first = calls[0]["id"].clone();
        MockResponse::json(200, &json!([{"jsonrpc":"2.0","id":first,"result":1}]))
    });
    let client = rpc(&server);
    let mut batch = client.batch();
    batch.call("add", [1, 0]).expect("a");
    batch.call("add", [2, 0]).expect("b");
    let err = batch.send().await.expect_err("missing reply");
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
}

#[tokio::test]
async fn whole_batch_rejection_is_an_rpc_error() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond(MockResponse::json(
        200,
        &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600,"message":"Invalid Request"}}),
    ));
    let client = rpc(&server);
    let mut batch = client.batch();
    batch.call("add", [1, 0]).expect("a");
    let err = batch.send().await.expect_err("rejected");
    assert!(matches!(err, NetError::Rpc { code: -32600, .. }), "{err:?}");
    assert!(matches!(
        client.batch().send().await,
        Err(NetError::InvalidRequest { .. })
    ));
}

#[tokio::test]
async fn notifications_expect_no_reply() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond_with(calculator);
    let client = rpc(&server);
    client.notify("ping", ()).await.expect("notify");
    let mut batch = client.batch();
    batch.notify("a", [1]).expect("a");
    batch.notify("b", [2]).expect("b");
    let replies = batch.send().await.expect("notification batch");
    assert_eq!(replies.remaining(), 0);
    let sent: Value = server.requests()[0].json().expect("json");
    assert_eq!(sent, json!({"jsonrpc":"2.0","method":"ping"}));

    server.on("POST", "/down").respond(MockResponse::new(503));
    let http = HttpClient::new(&server.client_options()).expect("http");
    let down = JsonRpcClient::new(http, &server.url("/down")).expect("rpc");
    assert!(matches!(
        down.notify("ping", ()).await,
        Err(NetError::Status { status: 503, .. })
    ));
}

#[tokio::test]
async fn idempotent_endpoints_are_retried_others_are_not() {
    let server = MockHttpServer::start().expect("server");
    let flaky = |server: &MockHttpServer, path: &str| {
        server.on("POST", path).respond_sequence([
            MockResponse::new(503),
            MockResponse::json(200, &json!({"jsonrpc":"2.0","id":1,"result":"ok"})),
        ]);
    };
    flaky(&server, "/ro");
    flaky(&server, "/rw");
    let http = HttpClient::builder(server.client_options())
        .random_source(std::sync::Arc::new(
            legalis_net::test_util::ScriptedRandom::constant(0),
        ))
        .build()
        .expect("http");
    let ro = JsonRpcClient::new(http.clone(), &server.url("/ro"))
        .expect("rpc")
        .idempotent(true);
    let got: String = ro.call("eth_chainId", ()).await.expect("retried");
    assert_eq!(got, "ok");
    let rw = JsonRpcClient::new(http, &server.url("/rw")).expect("rpc");
    assert!(rw.call::<_, String>("send", ()).await.is_err());
    let paths: Vec<String> = server
        .requests()
        .iter()
        .map(|r| r.path().to_string())
        .collect();
    assert_eq!(paths, vec!["/ro", "/ro", "/rw"]);
}

#[tokio::test]
async fn error_reply_with_null_id_is_an_rpc_error() {
    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond(MockResponse::json(
        200,
        &json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
    ));
    let err = rpc(&server)
        .call::<_, i64>("add", [1, 1])
        .await
        .expect_err("parse error");
    assert!(matches!(err, NetError::Rpc { code: -32700, .. }), "{err:?}");

    let server = MockHttpServer::start().expect("server");
    server.on("POST", "/rpc").respond(MockResponse::json(
        200,
        &json!({"jsonrpc":"2.0","id":null,"result":1}),
    ));
    let err = rpc(&server)
        .call::<_, i64>("add", [1, 1])
        .await
        .expect_err("null id");
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
}
