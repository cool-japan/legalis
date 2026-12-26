//! The REST APIs of GitHub and GitLab: comments on pull requests and new pull
//! requests.
//!
//! Written from the documentation of the GitHub REST API, version 2022-11-28
//! ("Create an issue comment", "Create a pull request"), and of the GitLab
//! REST API v4 ("Create new merge request note", "Create MR").

use super::{Platform, PullRequestIntegration};
use crate::StatuteDiff;
use crate::endpoint::{HttpSetup, checked_base, excerpt};
use crate::runtime::block_on_scoped;
use crate::service_error::{ServiceError, ServiceResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{Request, RetryPolicy};
use legalis_net::redact::REDACTED;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt;

/// Longest comment of GitHub, in characters.
const GITHUB_COMMENT_LIMIT: usize = 65_536;
/// Longest comment of GitLab, in characters.
const GITLAB_COMMENT_LIMIT: usize = 1_000_000;

/// A client of GitHub or GitLab, the public services or an own instance.
///
/// The access token needs the right to write to pull requests (GitHub: "Pull
/// requests: write"; GitLab: scope `api`). It is only sent to the configured
/// address, and never shown by `Debug`.
///
/// # Examples
///
/// ```
/// use legalis_diff::integration::{HostingClient, Platform};
///
/// let public = HostingClient::new(Platform::GitHub).with_token("token");
/// assert_eq!(public.api_url(), "https://api.github.com");
/// let own = HostingClient::new(Platform::GitLab)
///     .with_api_url("https://git.example/api/v4")?
///     .with_token("token");
/// assert!(!format!("{own:?}").contains("token\""));
/// # Ok::<(), legalis_diff::service_error::ServiceError>(())
/// ```
#[derive(Clone)]
pub struct HostingClient {
    platform: Platform,
    api_url: String,
    token: Option<String>,
    http: HttpSetup,
}

impl fmt::Debug for HostingClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostingClient")
            .field("platform", &self.platform)
            .field("api_url", &self.api_url)
            .field("authorization", &self.token.as_ref().map(|_| REDACTED))
            .finish_non_exhaustive()
    }
}

/// Something that the platform has created.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HostedItem {
    /// Of a comment its id, of a pull request its number.
    pub id: u64,
    /// Where people see it, if the platform said so (GitLab does not for
    /// comments).
    pub url: Option<String>,
}

#[derive(Deserialize)]
struct GitHubItem {
    id: u64,
    number: Option<u64>,
    html_url: Option<String>,
}

#[derive(Deserialize)]
struct GitLabItem {
    id: u64,
    iid: Option<u64>,
    web_url: Option<String>,
}

/// The project in a path of the API. A name comes from data, so nothing but a
/// name may get into the address.
fn project(platform: Platform, repository: &str) -> ServiceResult<String> {
    let segments: Vec<&str> = repository.split('/').collect();
    let named = segments.iter().all(|segment| {
        !matches!(*segment, "" | "." | "..")
            && segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    });
    let depth = match platform {
        Platform::GitHub => segments.len() == 2,
        // Groups can be nested.
        Platform::GitLab => segments.len() >= 2,
    };
    if !named || !depth {
        return Err(ServiceError::invalid(format!(
            "{} is not the name of a repository",
            excerpt(repository)
        )));
    }
    Ok(match platform {
        Platform::GitHub => repository.to_string(),
        Platform::GitLab => segments.join("%2F"),
    })
}

/// A comment within the limit of the platform. One that is too long loses its
/// end, and says so.
fn within(comment: &str, limit: usize) -> String {
    let length = comment.chars().count();
    if length <= limit {
        return comment.to_string();
    }
    let notice = format!("\n\n**Shortened:** the full comment has {length} characters.\n");
    let room = limit.saturating_sub(notice.chars().count());
    let end = comment
        .char_indices()
        .nth(room)
        .map_or(comment.len(), |(at, _)| at);
    // Whole lines only, so that no code span stays open.
    let end = comment[..end].rfind('\n').unwrap_or(0);
    format!("{}{notice}", &comment[..end])
}

impl HostingClient {
    /// A client of the public service: `github.com` or `gitlab.com`.
    #[must_use]
    pub fn new(platform: Platform) -> Self {
        let api_url = match platform {
            Platform::GitHub => "https://api.github.com",
            Platform::GitLab => "https://gitlab.com/api/v4",
        };
        Self {
            platform,
            api_url: api_url.to_string(),
            token: None,
            http: HttpSetup::default(),
        }
    }

    /// The API of an own instance, for example
    /// `https://github.example/api/v3` or `https://gitlab.example/api/v4`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an address that is neither `https`
    /// nor on the loopback interface, or that has credentials, a query or a
    /// fragment in it; an address that is no URL.
    pub fn with_api_url(mut self, url: &str) -> ServiceResult<Self> {
        self.api_url = checked_base("the hosting platform", url)?;
        Ok(self)
    }

    /// The access token.
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// HTTP options: private certificate authorities, proxies, time limits.
    /// Redirects are never followed.
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// Which failed requests are repeated. A request that may have been
    /// carried out is never repeated, whatever the policy says.
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.http.set_retry(policy);
        self
    }

    /// The platform.
    #[must_use]
    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// The address of the API, without a slash at its end.
    #[must_use]
    pub fn api_url(&self) -> &str {
        &self.api_url
    }

    /// Adds a comment to a pull request (GitLab: a note to a merge request).
    /// One that is longer than the platform allows is shortened at the end of
    /// a line, with a notice.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a token;
    /// [`ServiceError::InvalidInput`] for a pull request of another platform
    /// or for what is not the name of a repository; [`ServiceError::Refused`]
    /// when the platform refuses the token or does not show it the pull
    /// request; network failures. When
    /// [`ServiceError::is_outcome_unknown`], the comment may be there.
    pub fn post_comment(
        &self,
        pull_request: &PullRequestIntegration,
        comment: &str,
    ) -> ServiceResult<HostedItem> {
        block_on_scoped(self.post_comment_async(pull_request, comment))?
    }

    /// [`Self::post_comment`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::post_comment`].
    pub async fn post_comment_async(
        &self,
        pull_request: &PullRequestIntegration,
        comment: &str,
    ) -> ServiceResult<HostedItem> {
        if pull_request.platform != self.platform {
            return Err(ServiceError::invalid(format!(
                "a pull request on {:?} given to a client of {:?}",
                pull_request.platform, self.platform
            )));
        }
        let project = project(self.platform, &pull_request.repository)?;
        let number = pull_request.pr_number;
        let (path, limit) = match self.platform {
            Platform::GitHub => (
                format!("repos/{project}/issues/{number}/comments"),
                GITHUB_COMMENT_LIMIT,
            ),
            Platform::GitLab => (
                format!("projects/{project}/merge_requests/{number}/notes"),
                GITLAB_COMMENT_LIMIT,
            ),
        };
        self.create(&path, &json!({"body": within(comment, limit)}))
            .await
    }

    /// Opens a pull request (GitLab: a merge request) that takes `head` into
    /// `base`. Both branches have to be on the platform already: nothing is
    /// pushed.
    ///
    /// # Errors
    ///
    /// As [`Self::post_comment`]; the platform refuses a second pull request
    /// for the same branches, and one without commits.
    pub fn open_pull_request(
        &self,
        repository: &str,
        title: &str,
        description: &str,
        head: &str,
        base: &str,
    ) -> ServiceResult<HostedItem> {
        block_on_scoped(self.open_pull_request_async(repository, title, description, head, base))?
    }

    /// [`Self::open_pull_request`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::open_pull_request`].
    pub async fn open_pull_request_async(
        &self,
        repository: &str,
        title: &str,
        description: &str,
        head: &str,
        base: &str,
    ) -> ServiceResult<HostedItem> {
        let project = project(self.platform, repository)?;
        if [title, head, base]
            .iter()
            .any(|text| text.trim().is_empty())
        {
            return Err(ServiceError::invalid(
                "a pull request needs a title and two branches",
            ));
        }
        let (path, body) = match self.platform {
            Platform::GitHub => (
                format!("repos/{project}/pulls"),
                json!({"title": title, "body": description, "head": head, "base": base}),
            ),
            Platform::GitLab => (
                format!("projects/{project}/merge_requests"),
                json!({
                    "title": title,
                    "description": description,
                    "source_branch": head,
                    "target_branch": base,
                }),
            ),
        };
        self.create(&path, &body).await
    }

    /// Not marked as idempotent: a repeated request would create a second
    /// item.
    async fn create(&self, path: &str, body: &Value) -> ServiceResult<HostedItem> {
        let what = match self.platform {
            Platform::GitHub => "GitHub",
            Platform::GitLab => "GitLab",
        };
        let token = self
            .token
            .as_deref()
            .filter(|token| !token.is_empty())
            .ok_or_else(|| ServiceError::not_configured(format!("access token of {what}")))?;
        let request = Request::post(&format!("{}/{path}", self.api_url))?.json(body)?;
        let request = match self.platform {
            Platform::GitHub => request
                .bearer_auth(token)?
                .header("accept", "application/vnd.github+json")?
                .header("x-github-api-version", "2022-11-28")?,
            Platform::GitLab => request.header("private-token", token)?,
        };
        let answer = self.http.client()?.send_any_status(request).await?;
        if let status @ (400..=404 | 409 | 422) = answer.status() {
            // The API answers with its reason, but does not say which header
            // or right is missing.
            let reason = excerpt(&String::from_utf8_lossy(answer.body()));
            return Err(ServiceError::Refused(format!(
                "{what} answered {status}: {reason}"
            )));
        }
        let answer = answer.error_for_status()?;
        Ok(match self.platform {
            Platform::GitHub => {
                let item: GitHubItem = answer.json()?;
                HostedItem {
                    id: item.number.unwrap_or(item.id),
                    url: item.html_url,
                }
            }
            Platform::GitLab => {
                let item: GitLabItem = answer.json()?;
                HostedItem {
                    id: item.iid.unwrap_or(item.id),
                    url: item.web_url,
                }
            }
        })
    }
}

impl PullRequestIntegration {
    /// Puts the summary of a diff ([`Self::generate_comment`]) under the pull
    /// request.
    ///
    /// # Errors
    ///
    /// As [`HostingClient::post_comment`].
    pub fn post_comment(
        &self,
        client: &HostingClient,
        diff: &StatuteDiff,
    ) -> ServiceResult<HostedItem> {
        client.post_comment(self, &self.generate_comment(diff))
    }
}

#[cfg(test)]
mod tests;
