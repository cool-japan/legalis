//! A client for services that compute diffs, as [`crate::api`] describes them.

use super::DiffApi;
use crate::api::{
    self, BatchDiffRequest, BatchDiffResponse, DiffRequest, DiffResponse, ImpactAnalysisRequest,
    ImpactAnalysisResponse,
};
use crate::endpoint::{HttpSetup, checked_base, excerpt};
use crate::runtime::block_on_scoped;
use crate::service_error::{ServiceError, ServiceResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{Request, RetryPolicy};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

/// Sends the requests of [`crate::api`] to the service that a [`DiffApi`]
/// names.
///
/// # Protocol
///
/// Every operation is a `POST` of JSON to `{base_url}/diff/{operation}`, with
/// the API key, if there is one, as a bearer token:
///
/// | operation | request | answer |
/// |---|---|---|
/// | `compare` | [`DiffRequest`] | [`DiffResponse`] |
/// | `batch` | [`BatchDiffRequest`] | [`BatchDiffResponse`] |
/// | `impact` | [`ImpactAnalysisRequest`] | [`ImpactAnalysisResponse`] |
///
/// A failure is a status of 4xx or 5xx with an [`api::DiffError`] as its body.
/// The operations change nothing, so failed ones are repeated.
///
/// This crate defines the protocol and has the client only. The server of
/// `legalis-api` does not have these operations.
///
/// # Examples
///
/// ```
/// use legalis_diff::integration::{DiffApi, DiffApiClient};
///
/// let api = DiffApi::new("https://diffs.example/v1").with_api_key("key");
/// let client = DiffApiClient::new(api)?;
/// assert!(DiffApiClient::new(DiffApi::new("http://diffs.example")).is_err());
/// # Ok::<(), legalis_diff::service_error::ServiceError>(())
/// ```
#[derive(Clone)]
pub struct DiffApiClient {
    /// With a checked address.
    api: DiffApi,
    http: HttpSetup,
}

impl std::fmt::Debug for DiffApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiffApiClient")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}

fn unexpected(what: String) -> ServiceError {
    ServiceError::Integrity(format!("answer of the diff service: {what}"))
}

impl DiffApiClient {
    /// A client of a service.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without an address;
    /// [`ServiceError::InvalidInput`] for one that is neither `https` nor on
    /// the loopback interface, or that has credentials, a query or a fragment
    /// in it; an address that is no URL.
    pub fn new(mut api: DiffApi) -> ServiceResult<Self> {
        if api.base_url.trim().is_empty() {
            return Err(ServiceError::not_configured("address of the diff service"));
        }
        api.base_url = checked_base("the diff service", &api.base_url)?;
        Ok(Self {
            api,
            http: HttpSetup::default(),
        })
    }

    /// HTTP options: private certificate authorities, proxies, time limits.
    /// Redirects are never followed.
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// Which failed requests are repeated, and how often.
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.http.set_retry(policy);
        self
    }

    /// The service.
    #[must_use]
    pub fn api(&self) -> &DiffApi {
        &self.api
    }

    /// Asks for the diff of two versions of a statute.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when the service refuses the key (401, 403);
    /// [`ServiceError::InvalidInput`] when it refuses the request (any other
    /// 4xx, for example an unknown version); [`ServiceError::Integrity`] for
    /// the diff of another statute; network failures.
    pub fn compare(&self, request: &DiffRequest) -> ServiceResult<DiffResponse> {
        block_on_scoped(self.compare_async(request))?
    }

    /// [`Self::compare`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::compare`].
    pub async fn compare_async(&self, request: &DiffRequest) -> ServiceResult<DiffResponse> {
        let answer: DiffResponse = self.call("compare", request).await?;
        if answer.diff.statute_id != request.statute_id {
            return Err(unexpected(format!(
                "the diff of {} instead of {:?}",
                excerpt(&answer.diff.statute_id),
                request.statute_id
            )));
        }
        Ok(answer)
    }

    /// Asks for several diffs at once. Those that failed are in
    /// [`BatchDiffResponse::errors`].
    ///
    /// # Errors
    ///
    /// As [`Self::compare`]. [`ServiceError::Integrity`] also when the answer
    /// does not account for every request: there have to be as many results
    /// and errors together as there were requests (fewer with `fail_fast`, if
    /// one failed), and the counts of the answer have to be those of its
    /// lists.
    pub fn batch(&self, request: &BatchDiffRequest) -> ServiceResult<BatchDiffResponse> {
        block_on_scoped(self.batch_async(request))?
    }

    /// [`Self::batch`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::batch`].
    pub async fn batch_async(
        &self,
        request: &BatchDiffRequest,
    ) -> ServiceResult<BatchDiffResponse> {
        let answer: BatchDiffResponse = self.call("batch", request).await?;
        let mut open: BTreeMap<&str, usize> = BTreeMap::new();
        for one in &request.diffs {
            *open.entry(&one.statute_id).or_default() += 1;
        }
        let answered = answer
            .results
            .iter()
            .map(|one| one.diff.statute_id.as_str());
        let failed = answer.errors.iter().filter_map(|e| e.statute_id.as_deref());
        for id in answered.chain(failed) {
            match open.get_mut(id) {
                Some(left) if *left > 0 => *left -= 1,
                _ => {
                    return Err(unexpected(format!(
                        "{} was not asked for, or not as often",
                        excerpt(id)
                    )));
                }
            }
        }
        let (asked, done, failed) = (
            request.diffs.len(),
            answer.results.len(),
            answer.errors.len(),
        );
        let stopped = request.options.fail_fast && failed > 0;
        if done + failed > asked || (done + failed < asked && !stopped) {
            return Err(unexpected(format!(
                "{done} results and {failed} errors for {asked} requests"
            )));
        }
        let counts = &answer.metadata;
        if (counts.total_requested, counts.successful, counts.failed) != (asked, done, failed) {
            return Err(unexpected("its counts are not those of its lists".into()));
        }
        Ok(answer)
    }

    /// Asks for an assessment of the changes between versions of a statute.
    ///
    /// # Errors
    ///
    /// As [`Self::compare`]; [`ServiceError::Integrity`] also for a score that
    /// is not between 0 and 100.
    pub fn impact(&self, request: &ImpactAnalysisRequest) -> ServiceResult<ImpactAnalysisResponse> {
        block_on_scoped(self.impact_async(request))?
    }

    /// [`Self::impact`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::impact`].
    pub async fn impact_async(
        &self,
        request: &ImpactAnalysisRequest,
    ) -> ServiceResult<ImpactAnalysisResponse> {
        let answer: ImpactAnalysisResponse = self.call("impact", request).await?;
        if answer.statute_id != request.statute_id {
            return Err(unexpected(format!(
                "the impact of {} instead of {:?}",
                excerpt(&answer.statute_id),
                request.statute_id
            )));
        }
        if !(0.0..=100.0).contains(&answer.impact_score) {
            return Err(unexpected(format!("a score of {}", answer.impact_score)));
        }
        Ok(answer)
    }

    async fn call<Q: Serialize, A: DeserializeOwned>(
        &self,
        operation: &str,
        body: &Q,
    ) -> ServiceResult<A> {
        let mut request = Request::post(&self.api.get_endpoint(operation))?
            .json(body)?
            .header("accept", "application/json")?
            // It computes an answer and changes nothing.
            .idempotent(true);
        if let Some(key) = &self.api.api_key {
            request = request.bearer_auth(key)?;
        }
        let answer = self.http.client()?.send_any_status(request).await?;
        let status = answer.status();
        if (400..500).contains(&status) && status != 429 {
            let reason = match answer.json::<api::DiffError>() {
                Ok(error) => format!("{} {}", excerpt(&error.code), excerpt(&error.message)),
                Err(_) => "no reason given".to_string(),
            };
            let text = format!("the diff service answered {status}: {reason}");
            return Err(match status {
                401 | 403 => ServiceError::Refused(text),
                _ => ServiceError::InvalidInput(text),
            });
        }
        Ok(answer.error_for_status()?.json()?)
    }
}

#[cfg(test)]
mod tests;
