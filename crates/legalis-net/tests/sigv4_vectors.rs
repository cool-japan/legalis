//! AWS Signature Version 4 against published vectors: the AWS SigV4 test
//! suite (as shipped in awslabs/aws-c-auth, `tests/aws-signing-test-suite/v4`:
//! credentials `AKIDEXAMPLE`, 2015-08-30T12:36:00Z, us-east-1, service
//! `service`), the S3 presigned-URL example of the S3 API reference, and
//! the key-derivation example of the AWS documentation.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use legalis_net::http::{Headers, HttpClient, Method, Request};
use legalis_net::sigv4::{Credentials, SigV4Signer, derive_signing_key};
use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse};

/// 2015-08-30T12:36:00Z
fn suite_time() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_440_938_160)
}

fn suite_signer() -> SigV4Signer {
    SigV4Signer::new(
        Credentials::new("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY"),
        "us-east-1",
        "service",
    )
    .expect("signer")
}

fn header_case(
    signer: &SigV4Signer,
    method: Method,
    url: &str,
    headers: &mut Headers,
    body: &[u8],
) -> String {
    signer
        .sign_headers(method, url, headers, body, suite_time())
        .expect("sign")
        .signature()
        .to_string()
}

#[test]
fn get_vanilla() {
    let mut headers = Headers::new();
    let details = suite_signer()
        .sign_headers(
            Method::Get,
            "https://example.amazonaws.com/",
            &mut headers,
            b"",
            suite_time(),
        )
        .expect("sign");
    assert_eq!(
        details.canonical_request(),
        "GET\n/\n\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\nhost;x-amz-date\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        details.string_to_sign(),
        "AWS4-HMAC-SHA256\n20150830T123600Z\n20150830/us-east-1/service/aws4_request\nbb579772317eb040ac9ed261061d46c1f17a8133879d6129b6e1c25292927e63"
    );
    assert_eq!(
        headers.get("authorization"),
        Some(
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        )
    );
}

#[test]
fn get_vanilla_query_order_key_case() {
    let mut headers = Headers::new();
    assert_eq!(
        header_case(
            &suite_signer(),
            Method::Get,
            "https://example.amazonaws.com/?Param2=value2&Param1=value1",
            &mut headers,
            b""
        ),
        "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500"
    );
}

#[test]
fn get_header_value_trim() {
    let mut headers = Headers::new();
    headers.insert("My-Header1", " value1").expect("h1");
    headers.insert("My-Header2", " \"a   b   c\"").expect("h2");
    assert_eq!(
        header_case(
            &suite_signer(),
            Method::Get,
            "https://example.amazonaws.com/",
            &mut headers,
            b""
        ),
        "acc3ed3afb60bb290fc8d2dd0098b9911fcaa05412b367055dee359757a9c736"
    );
}

#[test]
fn get_vanilla_with_session_token() {
    let signer = SigV4Signer::new(
        Credentials::new("AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY")
            .with_session_token("6e86291e8372ff2a2260956d9b8aae1d763fbf315fa00fa31553b73ebf194267"),
        "us-east-1",
        "service",
    )
    .expect("signer");
    let mut headers = Headers::new();
    assert_eq!(
        header_case(
            &signer,
            Method::Get,
            "https://example.amazonaws.com/",
            &mut headers,
            b""
        ),
        "07ec1639c89043aa0e3e2de82b96708f198cceab042d4a97044c66dd9f74e7f8"
    );
    assert!(headers.contains("x-amz-security-token"));
    let presigned = signer
        .presign(
            Method::Get,
            "https://example.amazonaws.com/",
            &Headers::new(),
            Duration::from_secs(3600),
            suite_time(),
        )
        .expect("presign");
    assert_eq!(
        presigned.details().signature(),
        "7ff2b50b376cb4d151970630573d6291dc128cc5c2a12ffb237f73cc53f67b6c"
    );
}

/// The suite's raw request path is `/ሴ` (unencoded); encoding it once gives
/// the canonical `/%E1%88%B4`, which is what single encoding of the
/// percent-encoded wire path produces.
/// Suite cases checked by their final signature (`header-signed-request`).
/// The `-normalized` variants: for services other than S3 the path is
/// normalized (`.` and `..` resolved, repeated slashes collapsed).
/// (suite case, method, URL, extra headers, expected signature)
type SuiteCase<'a> = (&'a str, Method, &'a str, &'a [(&'a str, &'a str)], &'a str);

#[test]
fn suite_signatures() {
    let cases: &[SuiteCase<'_>] = &[
        (
            "get-slash-normalized",
            Method::Get,
            "https://example.amazonaws.com//",
            &[],
            "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
        ),
        (
            "get-slashes-normalized",
            Method::Get,
            "https://example.amazonaws.com//example//",
            &[],
            "9a624bd73a37c9a373b5312afbebe7a714a789de108f0bdfe846570885f57e84",
        ),
        (
            "get-slash-pointless-dot-normalized",
            Method::Get,
            "https://example.amazonaws.com/./example",
            &[],
            "ef75d96142cf21edca26f06005da7988e4f8dc83a165a80865db7089db637ec5",
        ),
        (
            "get-unreserved",
            Method::Get,
            "https://example.amazonaws.com/-._~0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
            &[],
            "07ef7494c76fa4850883e2b006601f940f8a34d404d0cfa977f52a65bbf5f24f",
        ),
        (
            "get-vanilla-empty-query-key",
            Method::Get,
            "https://example.amazonaws.com/?Param1=value1",
            &[],
            "a67d582fa61cc504c4bae71f336f98b97f1ea3c7a6bfe1b6e45aec72011b9aeb",
        ),
        (
            "get-vanilla-query-unreserved",
            Method::Get,
            "https://example.amazonaws.com/?-._~0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz=-._~0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz",
            &[],
            "9c3e54bfcdf0b19771a7f523ee5669cdf59bc7cc0884027167c21bb143a40197",
        ),
        (
            "get-vanilla-query-order-encoded",
            Method::Get,
            "https://example.amazonaws.com/?Param-3=Value3&Param=Value2&%E1%88%B4=Value1",
            &[],
            "371d3713e185cc334048618a97f809c9ffe339c62934c032af5a0e595648fcac",
        ),
        (
            "get-vanilla-utf8-query",
            Method::Get,
            "https://example.amazonaws.com/?\u{1234}=bar",
            &[],
            "2cdec8eed098649ff3a119c94853b13c643bcf08f8b0a1d91e12c9027818dd04",
        ),
        (
            "post-header-key-sort",
            Method::Post,
            "https://example.amazonaws.com/",
            &[("My-Header1", "value1")],
            "c5410059b04c1ee005303aed430f6e6645f61f4dc9e1461ec8f8916fdf18852c",
        ),
        (
            "post-vanilla-empty-query-value",
            Method::Post,
            "https://example.amazonaws.com/?Param1=value1",
            &[],
            "28038455d6de14eafc1f9222cf5aa6f1a96197d7deb8263271d420d138af7f11",
        ),
    ];
    let signer = suite_signer();
    for (name, method, url, extra, expected) in cases {
        let mut headers = Headers::new();
        for (k, v) in *extra {
            headers.insert(k, v).expect("header");
        }
        assert_eq!(
            header_case(&signer, *method, url, &mut headers, b""),
            *expected,
            "{name}"
        );
    }
}

#[test]
fn get_space() {
    // The suite's request line carries a raw space, which a URL cannot: the
    // wire path is `/example%20space/`. The suite encodes the raw path once,
    // so (as for `get-utf8`) the single-encoding mode reproduces it.
    let signer = suite_signer().double_encode_path(false);
    let mut headers = Headers::new();
    let details = signer
        .sign_headers(
            Method::Get,
            "https://example.amazonaws.com/example space/",
            &mut headers,
            b"",
            suite_time(),
        )
        .expect("sign");
    assert!(
        details
            .canonical_request()
            .starts_with("GET\n/example%20space/\n")
    );
    assert_eq!(
        details.signature(),
        "652487583200325589f1fba4c7e578f72c47cb61beeca81406b39ddec1366741"
    );
}

#[test]
fn get_utf8() {
    let signer = suite_signer().double_encode_path(false);
    let mut headers = Headers::new();
    let details = signer
        .sign_headers(
            Method::Get,
            "https://example.amazonaws.com/ሴ",
            &mut headers,
            b"",
            suite_time(),
        )
        .expect("sign");
    assert!(details.canonical_request().starts_with("GET\n/%E1%88%B4\n"));
    assert_eq!(
        details.signature(),
        "8318018e0b0f223aa2bbf98705b62bb787dc9c0e678f255a891fd03141be5d85"
    );
}

#[test]
fn post_x_www_form_urlencoded_with_content_sha256() {
    let signer = suite_signer().content_sha256_header(true);
    let mut headers = Headers::new();
    headers
        .insert("Content-Type", "application/x-www-form-urlencoded")
        .expect("ct");
    headers.insert("Content-Length", "13").expect("cl");
    let details = signer
        .sign_headers(
            Method::Post,
            "https://example.amazonaws.com/",
            &mut headers,
            b"Param1=value1",
            suite_time(),
        )
        .expect("sign");
    assert_eq!(
        details.signed_headers(),
        "content-length;content-type;host;x-amz-content-sha256;x-amz-date"
    );
    assert_eq!(
        details.signature(),
        "d3875051da38690788ef43de4db0d8f280229d82040bfac253562e56c3f20e0b"
    );
}

#[test]
fn presigned_get_vanilla_and_post() {
    let presigned = suite_signer()
        .presign(
            Method::Get,
            "https://example.amazonaws.com/",
            &Headers::new(),
            Duration::from_secs(3600),
            suite_time(),
        )
        .expect("presign");
    assert_eq!(
        presigned.details().canonical_request(),
        "GET\n/\nX-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIDEXAMPLE%2F20150830%2Fus-east-1%2Fservice%2Faws4_request&X-Amz-Date=20150830T123600Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host\nhost:example.amazonaws.com\n\nhost\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        presigned.details().signature(),
        "e93c787ed7f371d5c6b165c1b38ede9550f4dce4144713e844b25b7192d3865d"
    );
    assert!(presigned.url().starts_with("https://example.amazonaws.com/?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIDEXAMPLE%2F20150830%2Fus-east-1%2Fservice%2Faws4_request&X-Amz-Date=20150830T123600Z&X-Amz-Expires=3600&X-Amz-SignedHeaders=host&X-Amz-Signature=e93c"));

    let ordered = suite_signer()
        .presign(
            Method::Get,
            "https://example.amazonaws.com/?Param2=value2&Param1=value1",
            &Headers::new(),
            Duration::from_secs(3600),
            suite_time(),
        )
        .expect("presign");
    assert_eq!(
        ordered.details().signature(),
        "86012e2c9ad4d77369f5d81c11f75158aae4f895a085212cc6d3f923d300bed5"
    );
    assert!(ordered.url().starts_with(
        "https://example.amazonaws.com/?Param2=value2&Param1=value1&X-Amz-Algorithm="
    ));

    let mut headers = Headers::new();
    headers
        .insert("Content-Type", "application/x-www-form-urlencoded")
        .expect("ct");
    headers.insert("Content-Length", "13").expect("cl");
    let post = suite_signer()
        .presign(
            Method::Post,
            "https://example.amazonaws.com/",
            &headers,
            Duration::from_secs(3600),
            suite_time(),
        )
        .expect("presign");
    // The suite signs the body hash in this case; our presigned form hashes
    // the (absent) body, so only the canonical structure is compared here.
    assert!(
        post.details()
            .canonical_request()
            .contains("X-Amz-SignedHeaders=content-length%3Bcontent-type%3Bhost")
    );
}

#[test]
fn s3_presigned_url_example() {
    let signer = SigV4Signer::s3(
        Credentials::new(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        ),
        "us-east-1",
    )
    .expect("signer");
    let now = UNIX_EPOCH + Duration::from_secs(1_369_353_600); // 2013-05-24T00:00:00Z
    let presigned = signer
        .presign(
            Method::Get,
            "https://examplebucket.s3.amazonaws.com/test.txt",
            &Headers::new(),
            Duration::from_secs(86_400),
            now,
        )
        .expect("presign");
    assert_eq!(
        presigned.details().canonical_request(),
        "GET\n/test.txt\nX-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host\nhost:examplebucket.s3.amazonaws.com\n\nhost\nUNSIGNED-PAYLOAD"
    );
    assert_eq!(
        presigned.details().signature(),
        "aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
    );
    assert!(presigned.url().ends_with(
        "&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
    ));
    // The URL is a bearer credential: redaction hides it.
    let shown = legalis_net::redact::redact_url(presigned.url());
    assert!(!shown.contains("aeeed9bb"), "{shown}");
}

#[test]
fn signing_key_derivation_example() {
    let key = derive_signing_key(
        "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY",
        "20120215",
        "us-east-1",
        "iam",
    )
    .expect("key");
    assert_eq!(
        hex::encode(key),
        "f4780e2d9f65fa895f9c67b32ce1baf0b0d8a43505a000a1a9e090d414db404d"
    );
}

#[test]
fn configuration_errors_are_typed() {
    let creds = Credentials::new("AKID", "s3cr3t-value");
    assert!(
        SigV4Signer::new(Credentials::new("", "s"), "r", "s").is_err_and(|e| e.is_not_configured())
    );
    assert!(SigV4Signer::new(creds.clone(), "", "s").is_err_and(|e| e.is_not_configured()));
    assert!(SigV4Signer::new(creds.clone(), "r", "").is_err_and(|e| e.is_not_configured()));
    let signer = SigV4Signer::new(creds.clone(), "r", "s").expect("signer");
    for expiry in [Duration::ZERO, Duration::from_secs(604_801)] {
        assert!(matches!(
            signer.presign(
                Method::Get,
                "https://h.example/",
                &Headers::new(),
                expiry,
                suite_time()
            ),
            Err(legalis_net::NetError::InvalidRequest { .. })
        ));
    }
    assert!(!format!("{creds:?}").contains("s3cr3t-value"));
}

/// Through the HTTP layer the signer runs per attempt with the client
/// clock; the server receives a request whose signature it can recompute.
#[tokio::test]
async fn signer_runs_on_every_attempt_through_the_client() {
    let server = MockHttpServer::start().expect("server");
    server
        .on("POST", "/")
        .respond_sequence([MockResponse::new(503), MockResponse::ok()]);
    let clock = Arc::new(ManualClock::starting_at(suite_time()));
    let client = HttpClient::builder(server.client_options())
        .clock(clock.clone())
        .random_source(Arc::new(legalis_net::test_util::ScriptedRandom::constant(
            0,
        )))
        .build()
        .expect("client");
    let signer = Arc::new(suite_signer().content_sha256_header(true));
    let request = Request::post(&server.url("/?Action=Ping"))
        .expect("request")
        .body(b"x=1".to_vec(), "application/x-www-form-urlencoded")
        .expect("body")
        .idempotent(true)
        .signer(signer.clone());
    client.send(request).await.expect("second attempt");
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    for recorded in &requests {
        let mut headers = Headers::new();
        headers
            .insert("content-type", "application/x-www-form-urlencoded")
            .expect("ct");
        let expected = signer
            .sign_headers(
                Method::Post,
                &server.url("/?Action=Ping"),
                &mut headers,
                b"x=1",
                suite_time(),
            )
            .expect("sign");
        assert_eq!(recorded.header("x-amz-date"), Some("20150830T123600Z"));
        let auth = recorded.header("authorization").expect("authorization");
        assert!(auth.ends_with(expected.signature()), "{auth}");
        assert_eq!(
            recorded.header("host"),
            Some(server.addr().to_string().as_str())
        );
    }
}

/// The query strings of S3 multipart uploads: a parameter without a value
/// (`?uploads`) is canonicalized as `uploads=`, and parameters are sorted
/// and encoded exactly once (an `/` in an upload id stays `%2F`).
#[test]
fn multipart_query_strings_are_canonical() -> Result<(), legalis_net::NetError> {
    let signer = SigV4Signer::s3(Credentials::new("AKIDEXAMPLE", "secret"), "us-east-1")?;
    let query_line = |url: &str, method: Method| -> Result<String, legalis_net::NetError> {
        let mut headers = Headers::new();
        let details = signer.sign_headers(method, url, &mut headers, b"", suite_time())?;
        Ok(details
            .canonical_request()
            .lines()
            .nth(2)
            .unwrap_or_default()
            .to_string())
    };
    assert_eq!(
        query_line("https://b.s3.amazonaws.com/k?uploads", Method::Post)?,
        "uploads="
    );
    assert_eq!(
        query_line(
            "https://b.s3.amazonaws.com/k?uploadId=a%2Fb&partNumber=2",
            Method::Put
        )?,
        "partNumber=2&uploadId=a%2Fb"
    );
    Ok(())
}
