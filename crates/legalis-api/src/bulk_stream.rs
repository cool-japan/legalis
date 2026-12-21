//! The event stream of `POST /api/v1/verify/bulk/stream`.
//!
//! The stream walks through explicit phases: one `start` event, one
//! `result` event per job (in request order), one `complete` event, and
//! then it ends. Every phase advances, so the stream is finite.

use axum::response::sse::Event;
use futures::stream::{self, Stream};
use legalis_core::Statute;
use std::collections::VecDeque;
use std::convert::Infallible;

use super::types::{BatchVerifyResult, VerifyJob};

/// Where the stream is.
enum Phase {
    /// Nothing sent yet.
    Start,
    /// `start` sent; `processed` results sent so far.
    Jobs { processed: usize },
    /// Every result sent; `complete` comes next.
    Complete { processed: usize },
    /// `complete` sent: the stream ends.
    Done,
}

struct State {
    phase: Phase,
    jobs: VecDeque<VerifyJob>,
    total: usize,
    statutes: Vec<Statute>,
}

/// Verify one job against `statutes`.
fn verify_job(job: VerifyJob, statutes: &[Statute]) -> BatchVerifyResult {
    let to_verify: Vec<Statute> = if job.statute_ids.is_empty() {
        statutes.to_vec()
    } else {
        statutes
            .iter()
            .filter(|s| job.statute_ids.contains(&s.id))
            .cloned()
            .collect()
    };
    let statute_count = to_verify.len();
    if statute_count == 0 {
        return BatchVerifyResult {
            job_id: job.job_id,
            passed: false,
            errors: vec!["No statutes found for verification".to_string()],
            warnings: vec![],
            statute_count: 0,
        };
    }
    let verify_result = legalis_verifier::StatuteVerifier::new().verify(&to_verify);
    BatchVerifyResult {
        job_id: job.job_id,
        passed: verify_result.passed,
        errors: verify_result.errors.iter().map(|e| e.to_string()).collect(),
        warnings: verify_result.warnings.clone(),
        statute_count,
    }
}

/// An SSE event with a JSON payload. Serialising these payloads cannot
/// fail; if it ever did, the event says so instead of ending the stream
/// early.
fn json_event(name: &str, payload: serde_json::Value) -> Event {
    Event::default()
        .event(name)
        .json_data(payload)
        .unwrap_or_else(|e| {
            Event::default()
                .event("error")
                .data(format!("cannot encode the {name} event: {e}"))
        })
}

/// One step: the next event and the state after it, or `None` at the end.
fn step(mut state: State) -> Option<(Event, State)> {
    match state.phase {
        Phase::Start => {
            let event = json_event(
                "start",
                serde_json::json!({ "total_jobs": state.total, "status": "started" }),
            );
            state.phase = Phase::Jobs { processed: 0 };
            Some((event, state))
        }
        Phase::Jobs { processed } => match state.jobs.pop_front() {
            Some(job) => {
                let result = verify_job(job, &state.statutes);
                let processed = processed + 1;
                let total = state.total.max(1);
                let event = json_event(
                    "result",
                    serde_json::json!({
                        "job_index": processed,
                        "total_jobs": state.total,
                        "result": result,
                        "progress": (processed as f64 / total as f64) * 100.0,
                    }),
                );
                state.phase = Phase::Jobs { processed };
                Some((event, state))
            }
            None => {
                state.phase = Phase::Complete { processed };
                step(state)
            }
        },
        Phase::Complete { processed } => {
            let event = json_event(
                "complete",
                serde_json::json!({ "status": "completed", "total_processed": processed }),
            );
            state.phase = Phase::Done;
            Some((event, state))
        }
        Phase::Done => None,
    }
}

/// The finite event stream for `jobs` over `statutes`.
pub(crate) fn bulk_verify_events(
    jobs: Vec<VerifyJob>,
    statutes: Vec<Statute>,
) -> impl Stream<Item = Result<Event, Infallible>> {
    let state = State {
        phase: Phase::Start,
        total: jobs.len(),
        jobs: jobs.into(),
        statutes,
    };
    stream::unfold(state, |state| async move {
        step(state).map(|(event, next)| (Ok::<_, Infallible>(event), next))
    })
}
