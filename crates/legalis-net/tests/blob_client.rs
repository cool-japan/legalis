//! Object storage facade. Without a configured backend every operation is
//! a typed `NotConfigured` error; with the backend features each backend
//! runs against its mock: S3 (every SigV4 signature verified with this
//! crate's own signer), Azure (every Shared Key signature recomputed by the
//! mock's separate implementation, and the client's signature compared
//! with an independently written signer) and GCS (the service-account
//! assertion verified with the account's public key, bearer tokens
//! checked).

use legalis_net::blob::BlobClient;

#[tokio::test]
async fn an_absent_configuration_is_not_configured() {
    let result = BlobClient::from_config(None);
    assert!(
        matches!(result, Err(ref e) if e.is_not_configured()),
        "{result:?}"
    );
}

#[cfg(feature = "blob-s3")]
mod s3 {
    use std::time::Duration;

    use legalis_net::NetError;
    use legalis_net::blob::{BlobClient, BlobConfig, BlobError, S3Settings};
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::blob::{MockS3, S3Fault};

    const ACCESS_KEY: &str = "AKIDEXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    fn settings(server: &MockS3, secret: &str) -> S3Settings {
        S3Settings::new(
            &server.endpoint(),
            "eu-west-1",
            "evidence",
            ACCESS_KEY,
            secret,
        )
        .path_style(true)
        .timeout(Duration::from_secs(5))
    }

    fn client(server: &MockS3) -> Result<BlobClient, NetError> {
        BlobClient::builder(BlobConfig::s3(settings(server, SECRET)))
            .http_options(server.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .build()
    }

    fn blob_error(result: &Result<impl std::fmt::Debug, NetError>) -> &BlobError {
        match result {
            Err(error) => error
                .as_blob()
                .unwrap_or_else(|| panic!("not a blob error: {error:?}")),
            Ok(value) => panic!("expected an error, got {value:?}"),
        }
    }

    fn start() -> MockS3 {
        MockS3::start("eu-west-1", "evidence", ACCESS_KEY, SECRET).expect("mock S3")
    }

    #[tokio::test]
    async fn put_get_head_list_delete() -> Result<(), NetError> {
        let server = start();
        let client = client(&server)?;
        client
            .put("cases/2026/a b.json", b"{\"a\":1}".to_vec())
            .await?;
        client.put("cases/2026/c.json", b"[]".to_vec()).await?;
        client.put("other/x", b"x".to_vec()).await?;

        assert_eq!(client.get("cases/2026/a b.json").await?, b"{\"a\":1}");
        let info = client.head("cases/2026/c.json").await?;
        assert_eq!(info.size(), 2);
        assert_eq!(info.key(), "cases/2026/c.json");
        assert!(info.etag().is_some());

        server.set_page_size(1);
        let mut listed = client.list("cases/").await?;
        listed.sort();
        assert_eq!(listed, ["cases/2026/a b.json", "cases/2026/c.json"]);

        client.delete("cases/2026/c.json").await?;
        let gone = client.get("cases/2026/c.json").await;
        assert!(
            matches!(blob_error(&gone), BlobError::NotFound { .. }),
            "{gone:?}"
        );
        let gone = client.head("cases/2026/c.json").await;
        assert!(
            matches!(blob_error(&gone), BlobError::NotFound { .. }),
            "{gone:?}"
        );

        // Every request was signed, and every signature verified.
        assert!(server.verified_signatures() >= 8);
        assert!(
            server
                .requests()
                .iter()
                .all(|r| r.path().starts_with("/evidence"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn conditional_put_is_atomic_on_the_server() -> Result<(), NetError> {
        let server = start();
        let client = client(&server)?;
        client.put_if_absent("lock", b"one".to_vec()).await?;
        let second = client.put_if_absent("lock", b"two".to_vec()).await;
        assert!(
            matches!(blob_error(&second), BlobError::AlreadyExists { .. }),
            "{second:?}"
        );
        assert_eq!(client.get("lock").await?, b"one");
        let conditional = server
            .requests()
            .into_iter()
            .filter(|r| r.header("if-none-match") == Some("*"))
            .count();
        assert_eq!(conditional, 2);
        Ok(())
    }

    #[tokio::test]
    async fn streaming_upload_and_download() -> Result<(), NetError> {
        let server = start();
        let client = client(&server)?;
        // 11 MiB: three multipart parts of at most 5 MiB.
        let data: Vec<u8> = (0..11 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let uploaded = client.put_reader("big.bin", &data[..]).await?;
        assert_eq!(uploaded, data.len() as u64);
        assert_eq!(server.completed_multipart_uploads(), 1);
        assert_eq!(server.object("big.bin").map(|o| o.len()), Some(data.len()));

        let mut sink = Vec::new();
        let downloaded = client.download_to("big.bin", &mut sink).await?;
        assert_eq!(downloaded, data.len() as u64);
        assert!(sink == data, "downloaded bytes differ");
        assert!(
            server
                .requests()
                .iter()
                .any(|r| r.header("range").is_some())
        );

        // Small bodies go up in one PUT.
        let small = client.put_reader("small.bin", &b"tiny"[..]).await?;
        assert_eq!(small, 4);
        assert_eq!(server.completed_multipart_uploads(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn the_response_size_limit_is_enforced() -> Result<(), NetError> {
        let server = start();
        let small = BlobClient::builder(BlobConfig::s3(settings(&server, SECRET)))
            .http_options(server.client_options())
            .max_object_bytes(16)
            .build()?;
        small.put("big", vec![7u8; 64]).await?;
        let result = small.get("big").await;
        assert!(
            matches!(result, Err(NetError::TooLarge { limit: 16, .. })),
            "{result:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn wrong_credentials_are_refused_without_leaking_them() -> Result<(), NetError> {
        let server = start();
        let bad = BlobClient::builder(BlobConfig::s3(settings(&server, "not-the-real-secret")))
            .http_options(server.client_options())
            .build()?;
        let put = bad.put("k", b"v".to_vec()).await;
        assert!(
            matches!(blob_error(&put), BlobError::AccessDenied { .. }),
            "{put:?}"
        );
        let get = bad.get("k").await;
        assert!(
            matches!(blob_error(&get), BlobError::AccessDenied { .. }),
            "{get:?}"
        );
        let text = format!(
            "{put:?} {get:?} {} {bad:?}",
            put.as_ref()
                .err()
                .map(ToString::to_string)
                .unwrap_or_default()
        );
        assert!(!text.contains("not-the-real-secret"), "{text}");
        assert!(!text.contains("Signature="), "{text}");
        assert_eq!(server.object("k"), None);
        Ok(())
    }

    #[tokio::test]
    async fn server_errors_timeouts_and_malformed_replies() -> Result<(), NetError> {
        let server = start();
        let client = client(&server)?;
        client.put("k", b"v".to_vec()).await?;

        server.set_fault(S3Fault::Status(500));
        let result = client.get("k").await;
        assert!(
            matches!(result, Err(ref e) if e.status() == Some(500)),
            "{result:?}"
        );
        let result = client.put("k", b"w".to_vec()).await;
        assert!(
            matches!(result, Err(ref e) if e.status() == Some(500)),
            "{result:?}"
        );

        server.set_fault(S3Fault::MalformedList);
        let result = client.list("").await;
        assert!(result.is_err(), "{result:?}");

        server.set_fault(S3Fault::MissingContentLength);
        let result = client.head("k").await;
        assert!(
            matches!(blob_error(&result), BlobError::InvalidResponse { .. }),
            "{result:?}"
        );

        server.set_fault(S3Fault::Delay(Duration::from_secs(3)));
        let slow = BlobClient::builder(BlobConfig::s3(settings(&server, SECRET)))
            .http_options(server.client_options())
            .attempt_timeout(Duration::from_millis(200))
            .build()?;
        let result = slow.get("k").await;
        assert!(matches!(result, Err(ref e) if e.is_timeout()), "{result:?}");

        server.clear_fault();
        assert_eq!(client.get("k").await?, b"v");
        Ok(())
    }

    #[test]
    fn configuration_problems_are_typed() {
        let result = BlobClient::builder(BlobConfig::s3(S3Settings::new(
            "http://127.0.0.1:1",
            "",
            "bucket",
            ACCESS_KEY,
            SECRET,
        )))
        .build();
        assert!(
            matches!(result, Err(ref e) if e.is_not_configured()),
            "{result:?}"
        );
        let shown = format!(
            "{:?}",
            S3Settings::new("http://h", "r", "b", ACCESS_KEY, SECRET)
        );
        assert!(!shown.contains(SECRET), "{shown}");
    }

    /// A conditional create is never repeated: after a lost answer the
    /// retry would meet the caller's own object and report
    /// `AlreadyExists` for a write that succeeded.
    #[tokio::test]
    async fn conditional_puts_are_not_retried() -> Result<(), NetError> {
        use legalis_net::test_util::{MockHttpServer, MockResponse};
        let store = MockHttpServer::start()?;
        store
            .on_prefix("PUT", "/")
            .respond_sequence([MockResponse::new(503), MockResponse::new(412)]);
        let settings = S3Settings::new(&store.base_url(), "eu-west-1", "b", ACCESS_KEY, SECRET)
            .path_style(true);
        let client = BlobClient::builder(BlobConfig::s3(settings))
            .http_options(store.client_options())
            .retry_policy(
                RetryPolicy::new()
                    .max_attempts(3)
                    .initial_backoff(Duration::ZERO),
            )
            .build()?;
        let result = client.put_if_absent("k", b"v".to_vec()).await;
        assert!(
            matches!(result, Err(ref e) if e.status() == Some(503)),
            "{result:?}"
        );
        assert_eq!(store.request_count(), 1);
        Ok(())
    }

    /// Every answer has a size limit, also those that carry no object
    /// bytes (here a hostile store answering a PUT with 9 MiB).
    #[tokio::test]
    async fn metadata_answers_are_size_limited() -> Result<(), NetError> {
        use legalis_net::test_util::{MockHttpServer, MockResponse};
        let hostile = MockHttpServer::start()?;
        hostile
            .on_prefix("PUT", "/")
            .respond(MockResponse::new(200).body(vec![b'x'; 9 * 1024 * 1024]));
        hostile
            .on_prefix("DELETE", "/")
            .respond(MockResponse::new(200).body(vec![b'x'; 9 * 1024 * 1024]));
        let settings = S3Settings::new(&hostile.base_url(), "eu-west-1", "b", ACCESS_KEY, SECRET)
            .path_style(true);
        let client = BlobClient::builder(BlobConfig::s3(settings))
            .http_options(hostile.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .build()?;
        for result in [
            client.put("k", b"v".to_vec()).await,
            client.delete("k").await,
        ] {
            assert!(
                matches!(result, Err(NetError::TooLarge { .. })),
                "{result:?}"
            );
        }
        Ok(())
    }
}

#[cfg(feature = "blob-azure")]
mod azure {
    use std::time::Duration;

    use legalis_net::NetError;
    use legalis_net::blob::{AzureSettings, BlobClient, BlobConfig, BlobError};
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::blob::{AzureFault, MockAzureBlob};
    use legalis_net::test_util::{MockHttpServer, MockResponse};

    const ACCOUNT: &str = "devaccount";
    // Base64 of "0123456789abcdef0123456789abcdef".
    const KEY: &str = "MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=";
    const CONTAINER: &str = "evidence";

    fn settings(endpoint: &str, key: &str) -> AzureSettings {
        AzureSettings::new(ACCOUNT, key, CONTAINER)
            .endpoint(endpoint)
            .timeout(Duration::from_secs(5))
    }

    fn client(server: &MockAzureBlob) -> Result<BlobClient, NetError> {
        BlobClient::builder(BlobConfig::azure(settings(&server.endpoint(), KEY)))
            .http_options(server.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .build()
    }

    fn blob_error<T: std::fmt::Debug>(result: &Result<T, NetError>) -> Option<&BlobError> {
        result.as_ref().err().and_then(NetError::as_blob)
    }

    #[tokio::test]
    async fn every_operation_against_the_verifying_mock() -> Result<(), NetError> {
        let server = MockAzureBlob::start(ACCOUNT, KEY, CONTAINER)?;
        let client = client(&server)?;
        client.put("cases/a b.json", b"{\"a\":1}".to_vec()).await?;
        client.put("cases/c.json", b"[]".to_vec()).await?;
        client.put("other/x", b"x".to_vec()).await?;
        assert_eq!(client.get("cases/a b.json").await?, b"{\"a\":1}");
        let info = client.head("cases/c.json").await?;
        assert_eq!((info.key(), info.size()), ("cases/c.json", 2));
        assert!(info.etag().is_some() && info.last_modified().is_some());

        server.set_page_size(1);
        assert_eq!(
            client.list("cases/").await?,
            ["cases/a b.json", "cases/c.json"]
        );

        client.put_if_absent("lock", b"one".to_vec()).await?;
        let second = client.put_if_absent("lock", b"two".to_vec()).await;
        assert!(
            matches!(blob_error(&second), Some(BlobError::AlreadyExists { .. })),
            "{second:?}"
        );
        assert_eq!(server.blob("lock").as_deref(), Some(&b"one"[..]));

        client.delete("cases/c.json").await?;
        for result in [
            client.get("cases/c.json").await.map(drop),
            client.head("cases/c.json").await.map(drop),
            client.delete("cases/c.json").await,
        ] {
            assert!(
                matches!(blob_error(&result), Some(BlobError::NotFound { .. })),
                "{result:?}"
            );
        }
        assert!(server.verified_signatures() >= 12);
        Ok(())
    }

    #[tokio::test]
    async fn streaming_upload_in_blocks_and_ranged_download() -> Result<(), NetError> {
        let server = MockAzureBlob::start(ACCOUNT, KEY, CONTAINER)?;
        let client = client(&server)?;
        let data: Vec<u8> = (0..11 * 1024 * 1024u32).map(|i| (i % 253) as u8).collect();
        assert_eq!(
            client.put_reader("big.bin", &data[..]).await?,
            data.len() as u64
        );
        assert_eq!(server.committed_block_lists(), 1);
        assert!(
            server.blob("big.bin") == Some(data.clone()),
            "stored bytes differ"
        );
        let mut sink = Vec::new();
        assert_eq!(
            client.download_to("big.bin", &mut sink).await?,
            data.len() as u64
        );
        assert!(sink == data, "downloaded bytes differ");

        client.put("empty", Vec::new()).await?;
        let mut sink = Vec::new();
        assert_eq!(client.download_to("empty", &mut sink).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn wrong_key_missing_size_malformed_listing_and_limits() -> Result<(), NetError> {
        let server = MockAzureBlob::start(ACCOUNT, KEY, CONTAINER)?;
        let client = client(&server)?;
        client.put("k", b"value".to_vec()).await?;

        // "wrong-key-wrong-key-wrong-key!!!" in Base64.
        let wrong = "d3Jvbmcta2V5LXdyb25nLWtleS13cm9uZy1rZXkhISE=";
        let bad = BlobClient::builder(BlobConfig::azure(settings(&server.endpoint(), wrong)))
            .http_options(server.client_options())
            .build()?;
        let denied = bad.get("k").await;
        assert!(
            matches!(blob_error(&denied), Some(BlobError::AccessDenied { reason, .. }) if reason == "AuthenticationFailed"),
            "{denied:?}"
        );
        let text = format!("{denied:?} {bad:?}");
        assert!(
            !text.contains(wrong) && !text.contains("SharedKey"),
            "{text}"
        );

        // A size that is not reported is an error, never 0.
        server.set_fault(AzureFault::MissingContentLength);
        let head = client.head("k").await;
        assert!(
            matches!(blob_error(&head), Some(BlobError::InvalidResponse { .. })),
            "{head:?}"
        );
        server.set_fault(AzureFault::MalformedList);
        let list = client.list("").await;
        assert!(
            matches!(blob_error(&list), Some(BlobError::InvalidResponse { .. })),
            "{list:?}"
        );
        server.set_fault(AzureFault::Status(503));
        let failed = client.get("k").await;
        assert!(
            matches!(failed, Err(ref e) if e.status() == Some(503)),
            "{failed:?}"
        );
        server.clear_fault();

        let small = BlobClient::builder(BlobConfig::azure(settings(&server.endpoint(), KEY)))
            .http_options(server.client_options())
            .max_object_bytes(4)
            .build()?;
        let big = small.get("k").await;
        assert!(
            matches!(big, Err(NetError::TooLarge { limit: 4, .. })),
            "{big:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn timeouts_and_configuration_errors_are_typed() -> Result<(), NetError> {
        let slow = MockHttpServer::start()?;
        slow.on_prefix("GET", "/")
            .respond(MockResponse::new(200).delay(Duration::from_secs(3)));
        let client = BlobClient::builder(BlobConfig::azure(
            settings(&slow.base_url(), KEY).timeout(Duration::from_millis(200)),
        ))
        .http_options(slow.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .build()?;
        let result = client.get("k").await;
        assert!(matches!(result, Err(ref e) if e.is_timeout()), "{result:?}");

        let missing = BlobClient::builder(BlobConfig::azure(AzureSettings::new(
            ACCOUNT, "", CONTAINER,
        )))
        .build();
        assert!(
            matches!(missing, Err(ref e) if e.is_not_configured()),
            "{missing:?}"
        );
        let not_base64 = BlobClient::builder(BlobConfig::azure(AzureSettings::new(
            ACCOUNT, "%%%", CONTAINER,
        )))
        .build();
        assert!(
            matches!(not_base64, Err(NetError::Blob(_))),
            "{not_base64:?}"
        );
        let shown = format!("{:?}", AzureSettings::new(ACCOUNT, KEY, CONTAINER));
        assert!(!shown.contains(KEY), "{shown}");
        Ok(())
    }

    /// A conditional create is never repeated (see the S3 test of the
    /// same name).
    #[tokio::test]
    async fn conditional_puts_are_not_retried() -> Result<(), NetError> {
        let store = MockHttpServer::start()?;
        store
            .on_prefix("PUT", "/")
            .respond_sequence([MockResponse::new(503), MockResponse::new(409)]);
        let client = BlobClient::builder(BlobConfig::azure(settings(&store.base_url(), KEY)))
            .http_options(store.client_options())
            .retry_policy(
                RetryPolicy::new()
                    .max_attempts(3)
                    .initial_backoff(Duration::ZERO),
            )
            .build()?;
        let result = client.put_if_absent("k", b"v".to_vec()).await;
        assert!(
            matches!(result, Err(ref e) if e.status() == Some(503)),
            "{result:?}"
        );
        assert_eq!(store.request_count(), 1);
        Ok(())
    }

    /// The client's Shared Key signature equals the one computed by the
    /// independently written signer of `oxistore-blob-azure` for requests
    /// that signer can express (no conditional or range headers).
    #[tokio::test]
    async fn signatures_match_an_independent_signer() -> Result<(), NetError> {
        let recorder = MockHttpServer::start()?;
        recorder
            .on_prefix("PUT", "/")
            .respond(MockResponse::new(201));
        recorder
            .on_prefix("GET", "/")
            .respond(MockResponse::new(200).body("v"));
        let client = BlobClient::builder(BlobConfig::azure(settings(&recorder.base_url(), KEY)))
            .http_options(recorder.client_options())
            .build()?;
        client.put("dir/a b.txt", b"hello".to_vec()).await?;
        client.get("dir/a b.txt").await?;
        let key = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, KEY)
            .map_err(|e| NetError::not_configured(e.to_string()))?;
        let reference = oxistore_blob_azure::SharedKeySigner::new(ACCOUNT.to_string(), key);
        let requests = recorder.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            let url = format!(
                "{}{}{}",
                recorder.base_url(),
                request.path(),
                request.query().map(|q| format!("?{q}")).unwrap_or_default()
            );
            let ms: Vec<(&str, &str)> = request
                .headers()
                .iter()
                .filter(|(n, _)| n.starts_with("x-ms-"))
                .map(|(n, v)| (n.as_str(), v.as_str()))
                .collect();
            let length = request.body().len() as u64;
            let expected = reference
                .sign(
                    request.method(),
                    &url,
                    &ms,
                    Some(length),
                    request.header("content-type"),
                )
                .map_err(|e| NetError::not_configured(e.to_string()))?;
            assert_eq!(request.header("authorization"), Some(expected.as_str()));
        }
        Ok(())
    }
}

#[cfg(feature = "blob-gcs")]
mod gcs {
    use std::time::Duration;

    use legalis_net::NetError;
    use legalis_net::blob::{BlobClient, BlobConfig, BlobError, GcsSettings};
    use legalis_net::http::RetryPolicy;
    use legalis_net::test_util::blob::{GcsFault, MockGcs};

    fn client(server: &MockGcs) -> Result<BlobClient, NetError> {
        let settings = GcsSettings::new("evidence", &server.service_account_json())
            .endpoint(&server.endpoint())
            .timeout(Duration::from_secs(10));
        BlobClient::builder(BlobConfig::gcs(settings))
            .http_options(server.client_options())
            .retry_policy(RetryPolicy::no_retries())
            .build()
    }

    fn blob_error<T: std::fmt::Debug>(result: &Result<T, NetError>) -> Option<&BlobError> {
        result.as_ref().err().and_then(NetError::as_blob)
    }

    /// One mock (its RSA key takes seconds to generate in debug builds)
    /// for the whole flow: operations, streaming, faults, token rotation.
    #[tokio::test]
    async fn every_operation_token_refresh_and_failures() -> Result<(), NetError> {
        let server = MockGcs::start("evidence")?;
        let client = client(&server)?;
        client.put("cases/a b.json", b"{\"a\":1}".to_vec()).await?;
        client.put("cases/c.json", b"[]".to_vec()).await?;
        client.put("other/x", b"x".to_vec()).await?;
        assert_eq!(server.issued_tokens(), 1, "the token is cached");
        assert_eq!(client.get("cases/a b.json").await?, b"{\"a\":1}");
        let info = client.head("cases/c.json").await?;
        assert_eq!((info.key(), info.size()), ("cases/c.json", 2));
        assert_eq!(info.last_modified(), Some("Thu, 01 Jan 2026 00:00:00 GMT"));

        server.set_page_size(1);
        assert_eq!(
            client.list("cases/").await?,
            ["cases/a b.json", "cases/c.json"]
        );

        client.put_if_absent("lock", b"one".to_vec()).await?;
        let second = client.put_if_absent("lock", b"two".to_vec()).await;
        assert!(
            matches!(blob_error(&second), Some(BlobError::AlreadyExists { .. })),
            "{second:?}"
        );

        // 11 MiB through a resumable session, then back in ranged reads.
        let data: Vec<u8> = (0..11 * 1024 * 1024u32).map(|i| (i % 241) as u8).collect();
        assert_eq!(
            client.put_reader("big.bin", &data[..]).await?,
            data.len() as u64
        );
        assert!(
            server.object("big.bin") == Some(data.clone()),
            "stored bytes differ"
        );
        let mut sink = Vec::new();
        assert_eq!(
            client.download_to("big.bin", &mut sink).await?,
            data.len() as u64
        );
        assert!(sink == data, "downloaded bytes differ");

        // A revoked token is replaced once, transparently.
        server.revoke_tokens();
        assert_eq!(client.get("lock").await?, b"one");
        assert_eq!(server.issued_tokens(), 2);

        client.delete("cases/c.json").await?;
        let gone = client.head("cases/c.json").await;
        assert!(
            matches!(blob_error(&gone), Some(BlobError::NotFound { .. })),
            "{gone:?}"
        );

        // A size that is not reported is an error, never 0.
        server.set_fault(GcsFault::MissingSize);
        let head = client.head("lock").await;
        assert!(
            matches!(blob_error(&head), Some(BlobError::InvalidResponse { .. })),
            "{head:?}"
        );
        server.set_fault(GcsFault::Status(503));
        let failed = client.get("lock").await;
        assert!(
            matches!(failed, Err(ref e) if e.status() == Some(503)),
            "{failed:?}"
        );

        // A refused grant is an access error without the assertion in it.
        server.clear_fault();
        server.revoke_tokens();
        server.set_fault(GcsFault::RefuseGrants);
        let refused = client.get("lock").await;
        assert!(
            matches!(blob_error(&refused), Some(BlobError::AccessDenied { reason, .. }) if reason.contains("invalid_grant")),
            "{refused:?}"
        );
        let text = format!("{refused:?} {client:?}");
        assert!(
            !text.contains("PRIVATE KEY") && !text.contains("ya29."),
            "{text}"
        );
        assert!(
            server
                .rejected_assertions()
                .iter()
                .all(|r| r.contains("refused"))
        );

        server.clear_fault();
        let small = BlobClient::builder(BlobConfig::gcs(
            GcsSettings::new("evidence", &server.service_account_json())
                .endpoint(&server.endpoint()),
        ))
        .http_options(server.client_options())
        .max_object_bytes(2)
        .build()?;
        let big = small.get("lock").await;
        assert!(
            matches!(big, Err(NetError::TooLarge { limit: 2, .. })),
            "{big:?}"
        );
        Ok(())
    }
}
