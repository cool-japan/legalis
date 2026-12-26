use super::*;
use crate::vcs_integration::StatuteGitRepository;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};
use legalis_net::test_util::{MockHttpServer, MockResponse, RecordedRequest};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;

/// The example of the specification.
const EXAMPLE: &str = "version https://git-lfs.github.com/spec/v1\n\
     oid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\n\
     size 12345\n";

#[test]
fn the_pointer_of_the_specification() {
    let pointer = LfsPointer::parse(EXAMPLE.as_bytes()).unwrap();
    assert_eq!(pointer.size(), 12345);
    assert!(pointer.oid().starts_with("4d7a2146"));
    assert_eq!(pointer.to_string(), EXAMPLE);
    assert!(LfsPointer::is_pointer(EXAMPLE.as_bytes()));
    // `printf 'hello world\n' | shasum -a 256`
    let pointer = LfsPointer::of(b"hello world\n");
    assert_eq!(
        pointer.oid(),
        "a948904f2f0f479b8f8197694b30184b0d2ed1c1cd2a1ec0fb85d299a192a447"
    );
    assert_eq!(pointer.size(), 12);
    assert!(pointer.check(b"hello world\n").is_ok());
    assert!(pointer.check(b"hello World\n").is_err());
}

#[test]
fn malformed_pointers_are_refused() {
    let oid = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
    let v = "version https://git-lfs.github.com/spec/v1\n";
    for text in [
        String::new(),
        v.to_string(),
        format!("{v}oid sha256:{oid}\n"),
        format!("{v}size 1\n"),
        format!("{v}oid sha256:{}\nsize 1\n", oid.to_uppercase()),
        format!("{v}oid sha256:{}\nsize 1\n", &oid[1..]),
        format!("{v}oid md5:{oid}\nsize 1\n"),
        format!("{v}oid sha256:{oid}\nsize -1\n"),
        format!("{v}oid sha256:{oid}\nsize +1\n"),
        format!("{v}oid sha256:{oid}\nsize 1\nsize 2\n"),
        format!("version https://git-lfs.github.com/spec/v2\noid sha256:{oid}\nsize 1\n"),
        format!("{v}oid sha256:{oid}\nsize 1\n{}", "x".repeat(1024)),
    ] {
        let result = LfsPointer::parse(text.as_bytes());
        assert!(
            matches!(result, Err(ServiceError::Integrity(_))),
            "{text:?}"
        );
    }
    let extended = format!("{v}ext-0-foo sha256:{oid}\noid sha256:{oid}\nsize 1\n");
    assert!(matches!(
        LfsPointer::parse(extended.as_bytes()),
        Err(ServiceError::Unsupported { .. })
    ));
}

proptest! {
    #[test]
    fn a_damaged_pointer_is_refused_or_another_one(at in 0usize..124, byte: u8) {
        let mut file = EXAMPLE.as_bytes().to_vec();
        let at = at % file.len();
        file[at] = byte;
        if let Ok(pointer) = LfsPointer::parse(&file) {
            // What is accepted is what the file says.
            let written = pointer.to_string();
            let text = String::from_utf8(file).unwrap();
            let lines = |text: &str| -> Vec<String> { text.lines().map(str::to_string).collect() };
            if !text.contains("size 0") {
                prop_assert_eq!(lines(&written), lines(&text));
            }
        }
    }
}

type Objects = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// A Git LFS server that keeps objects, written from the API documentation.
fn lfs_server() -> (MockHttpServer, Objects) {
    let server = MockHttpServer::start().unwrap();
    let objects = Objects::default();
    let (base, stored) = (server.base_url(), Arc::clone(&objects));
    server
        .on("POST", "/laws/info/lfs/objects/batch")
        .respond_with(move |request: &RecordedRequest| {
            let body: Value = request.json().unwrap();
            let object = &body["objects"][0];
            let oid = object["oid"].as_str().unwrap();
            let known = stored.lock().unwrap().contains_key(oid);
            let href = format!("{base}/store/{oid}");
            let mut answer = json!({"oid": oid, "size": object["size"], "authenticated": true});
            let transfer = json!({"href": href, "header": {"X-Ticket": "t1"}});
            match (body["operation"].as_str().unwrap(), known) {
                ("upload", true) => {}
                ("upload", false) => {
                    answer["actions"] = json!({
                        "upload": transfer,
                        "verify": {"href": format!("{base}/verify")},
                    });
                }
                ("download", true) => answer["actions"] = json!({"download": transfer}),
                _ => answer["error"] = json!({"code": 404, "message": "no such object"}),
            }
            MockResponse::json(200, &json!({"transfer": "basic", "objects": [answer]}))
        });
    let stored = Arc::clone(&objects);
    server
        .on_prefix("PUT", "/store/")
        .respond_with(move |request: &RecordedRequest| {
            let oid = request.path().trim_start_matches("/store/").to_string();
            stored.lock().unwrap().insert(oid, request.body().to_vec());
            MockResponse::ok()
        });
    let stored = Arc::clone(&objects);
    server
        .on_prefix("GET", "/store/")
        .respond_with(move |request: &RecordedRequest| {
            let oid = request.path().trim_start_matches("/store/");
            match stored.lock().unwrap().get(oid) {
                Some(content) => MockResponse::ok().body(content.clone()),
                None => MockResponse::new(404),
            }
        });
    server.on("POST", "/verify").respond(MockResponse::ok());
    (server, objects)
}

fn config(server: &MockHttpServer) -> LfsConfig {
    LfsConfig {
        size_threshold: 0,
        enabled: true,
        server_url: server.url("/laws/info/lfs"),
    }
}

fn client(server: &MockHttpServer) -> LfsClient {
    LfsClient::new(config(server))
        .unwrap()
        .with_http_options(server.client_options())
        .with_retry_policy(RetryPolicy::no_retries())
}

/// A server that gives one answer to every batch request.
fn answering(answer: impl Fn(&str) -> Value) -> MockHttpServer {
    let server = MockHttpServer::start().unwrap();
    let answer = answer(&server.base_url());
    server
        .on("POST", "/laws/info/lfs/objects/batch")
        .respond(MockResponse::json(200, &answer));
    server
}

#[test]
fn a_client_needs_a_server() {
    assert!(
        LfsClient::new(LfsConfig::default())
            .unwrap_err()
            .is_not_configured()
    );
    let config = |enabled, url: &str| LfsConfig {
        size_threshold: 1,
        enabled,
        server_url: url.to_string(),
    };
    for (enabled, url) in [(true, ""), (false, "https://git.example.org/lfs")] {
        assert!(
            LfsClient::new(config(enabled, url))
                .unwrap_err()
                .is_not_configured()
        );
    }
    for url in ["ftp://x/lfs", "https://u:p@x/lfs", "https://x/lfs?a=b", "x"] {
        assert!(LfsClient::new(config(true, url)).is_err(), "{url}");
    }
}

#[test]
fn objects_go_to_the_server_and_come_back() {
    let (server, objects) = lfs_server();
    let client = client(&server).with_basic_auth("alice", "pass");
    let content = b"a large statute".to_vec();
    let pointer = client.upload(&content).unwrap();
    assert_eq!(objects.lock().unwrap()[pointer.oid()], content);

    let requests = server.requests();
    let paths: Vec<_> = requests.iter().map(|r| (r.method(), r.path())).collect();
    let stored_at = format!("/store/{}", pointer.oid());
    assert_eq!(
        paths,
        [
            ("POST", "/laws/info/lfs/objects/batch"),
            ("PUT", stored_at.as_str()),
            ("POST", "/verify")
        ]
    );
    let batch: Value = requests[0].json().unwrap();
    assert_eq!(
        batch,
        json!({
            "operation": "upload",
            "transfers": ["basic"],
            "objects": [{"oid": pointer.oid(), "size": 15}],
            "hash_algo": "sha256",
        })
    );
    for name in ["accept", "content-type"] {
        assert_eq!(
            requests[0].header(name),
            Some("application/vnd.git-lfs+json")
        );
        let sent = requests[0].headers().iter().filter(|(n, _)| n == name);
        assert_eq!(sent.count(), 1);
    }
    // `printf alice:pass | base64`
    assert_eq!(
        requests[0].header("authorization"),
        Some("Basic YWxpY2U6cGFzcw==")
    );
    // The server said that the transfer is authenticated already.
    assert_eq!(requests[1].header("authorization"), None);
    assert_eq!(requests[1].header("x-ticket"), Some("t1"));
    assert_eq!(
        requests[2].json::<Value>().unwrap(),
        json!({"oid": pointer.oid(), "size": 15})
    );

    // What the server has is not sent again.
    client.upload(&content).unwrap();
    assert_eq!(server.request_count(), 4);
    assert_eq!(client.download(&pointer).unwrap(), content);
}

#[test]
fn a_wrong_or_missing_object_is_not_returned() {
    let (server, objects) = lfs_server();
    let client = client(&server);
    let pointer = client.upload(b"content").unwrap();
    for wrong in [&b"Content"[..], b"conten", b"content and more"] {
        objects
            .lock()
            .unwrap()
            .insert(pointer.oid().to_string(), wrong.to_vec());
        assert!(client.download(&pointer).is_err());
    }
    objects.lock().unwrap().clear();
    let error = client.download(&pointer).unwrap_err();
    assert!(matches!(error, ServiceError::Refused(_)), "{error:?}");
}

#[test]
fn credentials_stay_with_the_server() {
    let elsewhere = MockHttpServer::start().unwrap();
    elsewhere
        .on("GET", "/x")
        .respond(MockResponse::ok().body("content"));
    let pointer = LfsPointer::of(b"content");
    let there = elsewhere.url("/x");
    let object = |href: &str| {
        json!({"objects": [{
            "oid": pointer.oid(), "size": 7,
            "actions": {"download": {"href": href}},
        }]})
    };
    let server = answering(|_| object(&there));
    let foreign = client(&server).with_bearer_token("token");
    assert_eq!(foreign.download(&pointer).unwrap(), b"content");
    assert_eq!(
        server.requests()[0].header("authorization"),
        Some("Bearer token")
    );
    assert_eq!(elsewhere.requests()[0].header("authorization"), None);

    // The same origin without an authorization of its own gets them.
    let server = answering(|base| object(&format!("{base}/x")));
    server
        .on("GET", "/x")
        .respond(MockResponse::ok().body("content"));
    client(&server)
        .with_bearer_token("token")
        .download(&pointer)
        .unwrap();
    assert_eq!(
        server.requests()[1].header("authorization"),
        Some("Bearer token")
    );

    // Never over unencrypted HTTP to another machine; nothing is sent.
    let remote = LfsClient::new(LfsConfig {
        size_threshold: 0,
        enabled: true,
        server_url: "http://lfs.invalid/x".to_string(),
    })
    .unwrap()
    .with_bearer_token("token");
    let error = remote.download(&pointer).unwrap_err();
    assert!(matches!(error, ServiceError::Refused(_)), "{error:?}");
    assert!(!format!("{remote:?}").contains("token"));
}

#[test]
fn an_encrypted_server_cannot_send_the_client_to_plain_http() {
    let server = MockHttpServer::start_tls().unwrap();
    let pointer = LfsPointer::of(b"content");
    server
        .on("POST", "/laws/info/lfs/objects/batch")
        .respond(MockResponse::json(
            200,
            &json!({"objects": [{
                "oid": pointer.oid(), "size": 7,
                "actions": {"download": {"href": "http://127.0.0.1:9/x"}},
            }]}),
        ));
    let error = client(&server).download(&pointer).unwrap_err();
    assert!(matches!(error, ServiceError::Refused(_)), "{error:?}");
}

#[test]
fn answers_that_do_not_fit_are_refused() {
    let pointer = LfsPointer::of(b"content");
    let oid = pointer.oid();
    for answer in [
        json!({"objects": []}),
        json!({"objects": [{"oid": "0".repeat(64), "size": 7}]}),
        json!({"objects": [{"oid": oid, "size": 8}]}),
        json!({"objects": [{"oid": oid, "size": 7}]}),
        json!({"transfer": "tus", "objects": [{"oid": oid, "size": 7}]}),
        json!({"hash_algo": "sha512", "objects": [{"oid": oid, "size": 7}]}),
        json!({"message": "x"}),
    ] {
        let server = answering(|_| answer.clone());
        assert!(client(&server).download(&pointer).is_err(), "{answer}");
    }
    for status in [401, 403] {
        let server = MockHttpServer::start().unwrap();
        server
            .on_prefix("POST", "/")
            .respond(MockResponse::new(status));
        let error = client(&server).upload(b"content").unwrap_err();
        assert!(matches!(error, ServiceError::Refused(_)), "{error:?}");
    }
    let huge = LfsPointer {
        oid: oid.to_string(),
        size: u64::MAX,
    };
    let (server, _) = lfs_server();
    assert!(client(&server).download(&huge).is_err());
    let content = vec![0; MAX_OBJECT_BYTES as usize + 1];
    let error = client(&server).upload(&content).unwrap_err();
    assert!(matches!(error, ServiceError::InvalidInput(_)), "{error:?}");
    assert_eq!(server.request_count(), 0);
}

// ---- With a repository -------------------------------------------------------

fn law(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

#[cfg(feature = "git")]
fn assert_same(a: &Statute, b: &Statute) {
    assert_eq!(
        serde_json::to_value(a).unwrap(),
        serde_json::to_value(b).unwrap()
    );
}

fn at(seconds: i64) -> FixedClock {
    FixedClock::new(chrono::DateTime::from_timestamp(seconds, 0).unwrap())
}

#[test]
fn a_failed_upload_commits_nothing() {
    let server = MockHttpServer::start().unwrap();
    server
        .on_prefix("POST", "/")
        .respond(MockResponse::new(403));
    let mut repo = StatuteGitRepository::new("unused".into());
    repo.set_lfs(Some(client(&server)));
    assert!(
        repo.try_commit_at(law("law", "One"), "m", "a", &at(1))
            .is_err()
    );
    assert!(repo.log("law").is_empty());
    assert_eq!(repo.list_branches()[0].head, "");
}

#[cfg(feature = "git")]
#[test]
fn a_large_statute_is_a_pointer_in_the_repository() {
    use crate::vcs_integration::objects::Kind;

    let (server, objects) = lfs_server();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("laws.git");
    let mut repo = StatuteGitRepository::init(&path).unwrap();
    repo.set_lfs(Some(LfsClient {
        config: LfsConfig {
            size_threshold: 1000,
            ..config(&server)
        },
        ..client(&server)
    }));
    let large = law("large", &"x".repeat(2000));
    repo.try_commit_at(law("small", "One"), "m", "a", &at(1))
        .unwrap();
    repo.try_commit_at(large.clone(), "m", "a", &at(2)).unwrap();
    assert_eq!(objects.lock().unwrap().len(), 1);
    assert_same(&repo.statute_on("main", "large").unwrap().statute, &large);

    let head = repo.head_of("main").unwrap().unwrap();
    let blob = |repo: &StatuteGitRepository, id: &str| {
        let entry = repo.history.state(head, id).unwrap();
        repo.store
            .reader()
            .unwrap()
            .read(&entry.blob, Kind::Blob)
            .unwrap()
    };
    assert!(!LfsPointer::is_pointer(&blob(&repo, "small")));
    let pointer = LfsPointer::parse(&blob(&repo, "large")).unwrap();
    let attributes = |repo: &StatuteGitRepository| {
        let reader = repo.store.reader().unwrap();
        let head = repo.head_of("main").unwrap().unwrap();
        let tree = reader.read_tree(&repo.history.at(head).tree).unwrap();
        tree.iter()
            .find(|e| e.name == b".gitattributes")
            .map(|entry| {
                String::from_utf8(reader.read(&entry.id, Kind::Blob).unwrap().to_vec()).unwrap()
            })
    };
    assert_eq!(
        attributes(&repo).as_deref(),
        Some("/statutes/large.statute.json filter=lfs diff=lfs merge=lfs -text\n")
    );

    // From the local copy, without a client.
    let again = StatuteGitRepository::open(&path).unwrap();
    assert_same(&again.statute_on("main", "large").unwrap().statute, &large);

    // Without the local copy: not without a client, and with one.
    let local = path.join("lfs/objects").join(&pointer.oid()[..2]);
    std::fs::remove_dir_all(local).unwrap();
    let without = StatuteGitRepository::open(&path).unwrap();
    assert!(
        without
            .statute_on("main", "large")
            .unwrap_err()
            .is_not_configured()
    );
    // A server that refuses is not a damaged repository.
    let refusing = MockHttpServer::start().unwrap();
    refusing
        .on_prefix("POST", "/")
        .respond(MockResponse::new(401));
    let refused = StatuteGitRepository::open_with_lfs(&path, client(&refusing)).unwrap();
    assert!(matches!(
        refused.statute_on("main", "large"),
        Err(ServiceError::Refused(_))
    ));
    let failing = MockHttpServer::start().unwrap();
    failing
        .on_prefix("POST", "/")
        .respond(MockResponse::new(500));
    let failed = StatuteGitRepository::open_with_lfs(&path, client(&failing)).unwrap();
    assert!(matches!(
        failed.statute_on("main", "large"),
        Err(ServiceError::Unavailable(_))
    ));

    let mut with = StatuteGitRepository::open_with_lfs(&path, client(&server)).unwrap();
    assert_same(&with.statute_on("main", "large").unwrap().statute, &large);

    // Small again: no pointer and no attribute.
    with.set_lfs(None);
    with.try_commit_at(law("large", "short"), "m", "a", &at(3))
        .unwrap();
    assert_eq!(attributes(&with), None);
}
