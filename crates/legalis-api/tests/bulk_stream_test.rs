//! `POST /api/v1/verify/bulk/stream` sends one `start` event, one `result`
//! event per job and one `complete` event, then ends.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use futures::StreamExt;
use legalis_api::{AppState, create_router};
use tower::ServiceExt;

const DEADLINE: Duration = Duration::from_secs(10);
/// Far more than the expected stream; a stream that repeats events forever
/// is cut here instead of filling memory.
const MAX_BYTES: usize = 1024 * 1024;

/// Collect the whole SSE body, failing if it does not end within the
/// deadline or grows past `MAX_BYTES`.
async fn collect(jobs: serde_json::Value) -> String {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/verify/bulk/stream")
        .header("Authorization", "ApiKey lgl_12345678901234567890")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::json!({ "jobs": jobs }).to_string()))
        .unwrap_or_default();
    let app = create_router(Arc::new(AppState::new()));
    let response = match tokio::time::timeout(DEADLINE, app.oneshot(request)).await {
        Ok(Ok(response)) => response,
        Ok(Err(never)) => match never {},
        Err(_) => panic!("request timed out"),
    };
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut text = Vec::new();
    let read = async {
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(bytes) => text.extend_from_slice(&bytes),
                Err(e) => panic!("body error: {e}"),
            }
            assert!(
                text.len() <= MAX_BYTES,
                "the stream did not end: {} bytes so far",
                text.len()
            );
        }
    };
    if tokio::time::timeout(DEADLINE, read).await.is_err() {
        panic!(
            "the stream did not end within the deadline ({} bytes)",
            text.len()
        );
    }
    String::from_utf8_lossy(&text).into_owned()
}

fn events(text: &str) -> Vec<(String, serde_json::Value)> {
    text.split("\n\n")
        .filter_map(|block| {
            let mut name = None;
            let mut data = None;
            for line in block.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    name = Some(value.trim().to_string());
                } else if let Some(value) = line.strip_prefix("data:") {
                    data = serde_json::from_str(value.trim()).ok();
                }
            }
            Some((name?, data?))
        })
        .collect()
}

#[tokio::test]
async fn bulk_stream_sends_start_results_complete_and_ends() {
    let text = collect(serde_json::json!([
        { "job_id": "a", "statute_ids": [] },
        { "job_id": "b", "statute_ids": ["missing"] },
    ]))
    .await;
    let events = events(&text);
    let names: Vec<&str> = events.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["start", "result", "result", "complete"], "{text}");
    assert_eq!(events[0].1["total_jobs"], serde_json::json!(2));
    assert_eq!(events[1].1["job_index"], serde_json::json!(1));
    assert_eq!(events[2].1["job_index"], serde_json::json!(2));
    assert_eq!(events[2].1["progress"], serde_json::json!(100.0));
    assert_eq!(events[3].1["total_processed"], serde_json::json!(2));
}

#[tokio::test]
async fn bulk_stream_with_one_job_ends() {
    let text = collect(serde_json::json!([{ "statute_ids": [] }])).await;
    let names: Vec<String> = events(&text).into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["start", "result", "complete"], "{text}");
}
