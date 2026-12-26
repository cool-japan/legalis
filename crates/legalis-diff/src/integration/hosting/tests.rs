use super::*;
use crate::diff;
use legalis_core::{Effect, EffectType, Statute};
use legalis_net::test_util::{MockHttpServer, MockResponse};

fn client(platform: Platform, server: &MockHttpServer) -> HostingClient {
    HostingClient::new(platform)
        .with_api_url(&server.base_url())
        .unwrap()
        .with_http_options(server.client_options())
        .with_token("s3cret-token")
}

fn pull_request(platform: Platform, repository: &str, number: u64) -> PullRequestIntegration {
    PullRequestIntegration::new(number, repository, platform, "main", "change")
}

fn change() -> StatuteDiff {
    let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    let mut new = old.clone();
    new.title = "New `title` for @everyone\n# not a heading".into();
    diff(&old, &new).unwrap()
}

#[test]
fn a_comment_is_posted_to_github() {
    let server = MockHttpServer::start().unwrap();
    // The answer in the documentation of "Create an issue comment", shortened.
    let url = "https://github.com/octocat/Hello-World/issues/1347#issuecomment-1";
    server
        .on("POST", "/repos/octocat/Hello-World/issues/1347/comments")
        .respond(MockResponse::json(
            201,
            &json!({"id": 1, "node_id": "MDEy", "html_url": url, "body": "Me too"}),
        ));
    let request = pull_request(Platform::GitHub, "octocat/Hello-World", 1347);
    let comment = request
        .post_comment(&client(Platform::GitHub, &server), &change())
        .unwrap();
    assert_eq!((comment.id, comment.url.as_deref()), (1, Some(url)));

    let sent = &server.requests()[0];
    assert_eq!(sent.header("authorization"), Some("Bearer s3cret-token"));
    assert_eq!(sent.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(sent.header("x-github-api-version"), Some("2022-11-28"));
    assert!(sent.header("user-agent").is_some());
    let body: Value = sent.json().unwrap();
    let text = body["body"].as_str().unwrap();
    assert_eq!(body, json!({ "body": text }));
    assert_eq!(text, request.generate_comment(&change()));
    assert!(
        text.contains("  - new: `` New `title` for @everyone # not a heading ``\n"),
        "{text}"
    );
}

#[test]
fn a_comment_is_posted_to_gitlab() {
    let server = MockHttpServer::start().unwrap();
    let answer = json!({"id": 301, "body": "Comment", "noteable_iid": 11});
    server
        .on(
            "POST",
            "/projects/group%2Fsub%2Flaws/merge_requests/11/notes",
        )
        .respond(MockResponse::json(201, &answer));
    let request = pull_request(Platform::GitLab, "group/sub/laws", 11);
    let client = client(Platform::GitLab, &server);
    let comment = client.post_comment(&request, "text").unwrap();
    assert_eq!((comment.id, comment.url), (301, None));
    let sent = &server.requests()[0];
    assert_eq!(sent.header("private-token"), Some("s3cret-token"));
    assert_eq!(sent.header("authorization"), None);
    assert_eq!(sent.json::<Value>().unwrap(), json!({"body": "text"}));

    let elsewhere = pull_request(Platform::GitHub, "a/b", 1);
    assert!(matches!(
        client.post_comment(&elsewhere, "text"),
        Err(ServiceError::InvalidInput(_))
    ));
}

#[test]
fn pull_requests_are_opened() {
    let server = MockHttpServer::start().unwrap();
    let url = "https://github.com/a/b/pull/7";
    server
        .on("POST", "/repos/a/b/pulls")
        .respond(MockResponse::json(
            201,
            &json!({"id": 99, "number": 7, "html_url": url}),
        ));
    server
        .on("POST", "/projects/a%2Fb/merge_requests")
        .respond(MockResponse::json(
            201,
            &json!({"id": 99, "iid": 3, "web_url": "https://gitlab.com/x"}),
        ));
    let open = |platform| {
        client(platform, &server)
            .open_pull_request("a/b", "Title", "Text", "change", "main")
            .unwrap()
    };
    assert_eq!(open(Platform::GitHub).id, 7);
    assert_eq!(open(Platform::GitLab).id, 3);
    let bodies: Vec<Value> = server
        .requests()
        .iter()
        .map(|sent| sent.json().unwrap())
        .collect();
    assert_eq!(
        bodies,
        [
            json!({"title": "Title", "body": "Text", "head": "change", "base": "main"}),
            json!({
                "title": "Title", "description": "Text",
                "source_branch": "change", "target_branch": "main",
            }),
        ]
    );
}

#[test]
fn a_name_from_data_does_not_change_the_address() {
    let server = MockHttpServer::start().unwrap();
    for name in [
        "", "a", "a/", "/a", "a/b/c", "../b", "a/..", "a/b?x=1", "a/b#", "a/b%2f", "a/b c",
        "a\\b/c", "a/b\n", "法/律",
    ] {
        let request = pull_request(Platform::GitHub, name, 1);
        let result = client(Platform::GitHub, &server).post_comment(&request, "text");
        assert!(
            matches!(result, Err(ServiceError::InvalidInput(_))),
            "{name:?}"
        );
    }
    assert!(server.requests().is_empty());
}

#[test]
fn only_a_created_comment_is_a_success() {
    let request = pull_request(Platform::GitHub, "a/b", 1);
    let path = "/repos/a/b/issues/1/comments";
    let result = |answer: MockResponse| {
        let server = MockHttpServer::start().unwrap();
        server.on("POST", path).respond(answer);
        let result = client(Platform::GitHub, &server).post_comment(&request, "text");
        (result.unwrap_err(), server.requests().len())
    };
    for status in [401, 403, 404, 422] {
        let answer = MockResponse::json(status, &json!({"message": "Bad credentials"}));
        let (err, _) = result(answer);
        assert!(matches!(err, ServiceError::Refused(_)), "{err}");
        assert!(err.to_string().contains("Bad credentials"));
        assert!(!err.to_string().contains("s3cret"));
    }
    // Not posted twice, and not followed.
    let (err, requests) = result(MockResponse::new(500));
    assert!(err.is_outcome_unknown(), "{err}");
    assert_eq!(requests, 1);
    let (err, requests) = result(MockResponse::close());
    assert!(err.is_outcome_unknown(), "{err}");
    assert_eq!(requests, 1);
    let moved = MockResponse::new(307).header("location", "https://evil.example/");
    assert_eq!(result(moved).1, 1);
    let (err, _) = result(MockResponse::text(201, "<html>"));
    assert!(err.is_outcome_unknown(), "{err}");

    let server = MockHttpServer::start().unwrap();
    let anonymous = HostingClient::new(Platform::GitHub)
        .with_api_url(&server.base_url())
        .unwrap();
    for client in [anonymous.clone(), anonymous.with_token("")] {
        let err = client.post_comment(&request, "text").unwrap_err();
        assert!(matches!(err, ServiceError::NotConfigured { .. }), "{err}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn a_long_comment_is_shortened_at_a_line() {
    assert_eq!(within("a\nb", 3), "a\nb");
    let long = "- `法律 text`\n".repeat(10_000);
    let short = within(&long, GITHUB_COMMENT_LIMIT);
    assert!(short.chars().count() <= GITHUB_COMMENT_LIMIT);
    let (text, notice) = short.split_once("\n\n**Shortened:**").unwrap();
    assert!(text.ends_with("- `法律 text`") && long.starts_with(text));
    assert_eq!(notice, " the full comment has 120000 characters.\n");
}

#[test]
fn the_token_is_not_shown() {
    let client = HostingClient::new(Platform::GitLab).with_token("s3cret-token");
    assert!(!format!("{client:?}").contains("s3cret"));
    for bad in ["http://git.example/api/v4", "https://u:p@git.example/"] {
        assert!(client.clone().with_api_url(bad).is_err());
    }
}
