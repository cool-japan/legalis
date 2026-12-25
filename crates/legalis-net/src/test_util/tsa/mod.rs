//! A mock RFC 3161 time-stamp authority.
//!
//! [`MockTsa`] serves `POST /tsa` over HTTP and issues **real** signed
//! tokens: a CA and a time-stamping certificate (critical
//! `id-kp-timeStamping` extended key usage) are generated at start-up, and
//! each token is a CMS `SignedData` over a `TSTInfo` with content-type,
//! message-digest and ESS signing-certificate attributes. On request it
//! misbehaves in one of the ways of [`TsaMisbehaviour`], each of which
//! [`crate::tsa::TimeStampVerifier`] must catch.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::test_util::tsa::{MockTsa, TsaMisbehaviour};
//!
//! let tsa = MockTsa::start()?;
//! let client = tsa.client_builder()?.build()?;
//! let token = client.timestamp(b"minutes of the board").await?;
//! assert_eq!(tsa.issued(), 1);
//!
//! tsa.misbehave(TsaMisbehaviour::BadSignature);
//! assert!(client.timestamp(b"minutes of the board").await.is_err());
//! # drop(token);
//! # Ok(())
//! # }
//! ```

mod issue;
mod pki;

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::asn1::Oid;
use crate::error::NetError;
use crate::http::{Clock, HttpClient, SystemClock};
use crate::test_util::x509::CrlSpec;
use crate::test_util::{MockHttpServer, MockResponse, RecordedRequest};
use crate::tsa::{
    FailureInfo, QUERY_CONTENT_TYPE, REPLY_CONTENT_TYPE, TimeStampRequest, TimeStampVerifier,
    TimeStampVerifierBuilder, TsaClient, TsaClientBuilder,
};

pub use pki::TsaKeyType;

use issue::Profile;
use pki::MockPki;

/// The path the mock serves.
pub const TSA_PATH: &str = "/tsa";
/// The policy of the mock's tokens unless the request names one.
pub const DEFAULT_POLICY: &str = "1.3.6.1.4.1.99999.3161.1";
const OTHER_POLICY: &str = "1.3.6.1.4.1.99999.3161.666";

/// A defect the mock TSA introduces into its next responses.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TsaMisbehaviour {
    /// Answer with a different nonce.
    WrongNonce,
    /// Leave the nonce out.
    OmitNonce,
    /// Time-stamp a different digest.
    WrongImprint,
    /// Issue under another policy than the requested one.
    WrongPolicy,
    /// Corrupt the signature.
    BadSignature,
    /// A message-digest attribute that does not match the `TSTInfo`.
    WrongMessageDigest,
    /// A content-type attribute other than `id-ct-TSTInfo`.
    WrongContentType,
    /// An ESS signing-certificate attribute with the hash of another
    /// certificate (and no issuerSerial).
    WrongSigningCertificate,
    /// An ESS signing-certificate attribute with the right hash but the
    /// issuer and serial number of another certificate.
    WrongIssuerSerial,
    /// No ESS signing-certificate attribute.
    OmitSigningCertificate,
    /// Sign with a certificate that expired before `genTime`.
    ExpiredCertificate,
    /// Sign with a certificate whose extended key usage is serverAuth.
    WrongPurposeCertificate,
    /// Sign with a certificate whose time-stamping EKU is not critical.
    NonCriticalEku,
    /// Sign with a certificate issued by a CA the client does not trust.
    UntrustedSigner,
    /// Put `genTime` this far in the future.
    SkewedGenTime(Duration),
    /// Leave the certificates out even when the request asks for them.
    OmitCertificates,
    /// Refuse with status `rejection` and this failure bit.
    Reject(FailureInfo),
    /// Answer with media type `text/plain`.
    WrongMediaType,
}

/// Builder for [`MockTsa`].
#[derive(Debug, Clone)]
pub struct MockTsaBuilder {
    key_type: TsaKeyType,
    clock: Arc<dyn Clock>,
    ess_v1: bool,
    key_id: bool,
}

impl MockTsaBuilder {
    /// The signing key type (default ECDSA P-256).
    pub fn key_type(mut self, key_type: TsaKeyType) -> Self {
        self.key_type = key_type;
        self
    }

    /// The clock for `genTime` and certificate validity (default: system
    /// time).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Use the ESS signing-certificate v1 attribute (SHA-1) instead of v2.
    pub fn ess_v1(mut self, ess_v1: bool) -> Self {
        self.ess_v1 = ess_v1;
        self
    }

    /// Identify the signer by subject key identifier instead of issuer and
    /// serial number.
    pub fn signer_by_key_id(mut self, key_id: bool) -> Self {
        self.key_id = key_id;
        self
    }

    /// Generate the PKI and start serving.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if key or certificate generation fails; I/O
    /// errors from binding the listener.
    pub fn start(self) -> Result<MockTsa, NetError> {
        let pki = MockPki::generate(self.key_type, self.clock.wall_time())?;
        let policy = parse_oid(DEFAULT_POLICY)?;
        let other_policy = parse_oid(OTHER_POLICY)?;
        let inner = Arc::new(Inner {
            pki,
            clock: self.clock,
            policy,
            other_policy,
            ess_v1: self.ess_v1,
            key_id: self.key_id,
            key_type: self.key_type,
            state: Mutex::new(State::default()),
        });
        let server = MockHttpServer::start()?;
        let handler = Arc::clone(&inner);
        server
            .on("POST", TSA_PATH)
            .respond_with(move |request| handler.handle(request));
        Ok(MockTsa { server, inner })
    }
}

fn parse_oid(dotted: &str) -> Result<Vec<u8>, NetError> {
    Oid::parse(dotted)
        .map(|o| o.content().to_vec())
        .ok_or_else(|| NetError::invalid_request("invalid policy OID"))
}

#[derive(Default)]
struct State {
    misbehaviour: Option<TsaMisbehaviour>,
    serial: u64,
    issued: usize,
}

struct Inner {
    pki: MockPki,
    clock: Arc<dyn Clock>,
    policy: Vec<u8>,
    other_policy: Vec<u8>,
    ess_v1: bool,
    key_id: bool,
    key_type: TsaKeyType,
    state: Mutex<State>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    fn handle(&self, request: &RecordedRequest) -> MockResponse {
        let media = request
            .header("content-type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !media.starts_with(QUERY_CONTENT_TYPE) {
            return MockResponse::text(415, "expected application/timestamp-query");
        }
        let fault = lock(&self.state).misbehaviour.clone();
        let body = match TimeStampRequest::from_der(request.body()) {
            Ok(parsed) => match self.respond(&parsed, fault.as_ref()) {
                Ok(body) => body,
                Err(_) => return MockResponse::text(500, "mock TSA failure"),
            },
            Err(_) => issue::rejection(FailureInfo::BadDataFormat, "malformed request"),
        };
        let media_type = if matches!(fault, Some(TsaMisbehaviour::WrongMediaType)) {
            "text/plain"
        } else {
            REPLY_CONTENT_TYPE
        };
        MockResponse::new(200)
            .header("content-type", media_type)
            .body(body)
    }

    fn respond(
        &self,
        request: &TimeStampRequest,
        fault: Option<&TsaMisbehaviour>,
    ) -> Result<Vec<u8>, NetError> {
        if let Some(TsaMisbehaviour::Reject(fail)) = fault {
            return Ok(issue::rejection(*fail, "request rejected by the mock TSA"));
        }
        let serial = {
            let mut state = lock(&self.state);
            state.serial += 1;
            state.serial
        };
        let profile = Profile {
            policy: &self.policy,
            other_policy: &self.other_policy,
            ess_v1: self.ess_v1,
            key_id: self.key_id,
        };
        let response = issue::grant(
            &self.pki,
            &profile,
            request,
            serial,
            self.clock.wall_time(),
            fault,
        )?;
        lock(&self.state).issued += 1;
        Ok(response)
    }
}

/// A mock RFC 3161 time-stamp authority on `127.0.0.1` (see the module
/// documentation). Stops when dropped.
pub struct MockTsa {
    server: MockHttpServer,
    inner: Arc<Inner>,
}

impl fmt::Debug for MockTsa {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockTsa")
            .field("url", &self.url())
            .field("key_type", &self.inner.key_type)
            .finish_non_exhaustive()
    }
}

impl MockTsa {
    /// Start a mock TSA with an ECDSA P-256 key and the system clock.
    ///
    /// # Errors
    ///
    /// As [`MockTsaBuilder::start`].
    pub fn start() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// Configure a mock TSA.
    pub fn builder() -> MockTsaBuilder {
        MockTsaBuilder {
            key_type: TsaKeyType::default(),
            clock: Arc::new(SystemClock),
            ess_v1: false,
            key_id: false,
        }
    }

    /// The URL to POST time-stamp queries to.
    pub fn url(&self) -> String {
        self.server.url(TSA_PATH)
    }

    /// The CA certificate (DER): the trust anchor for the mock's tokens.
    pub fn ca_der(&self) -> &[u8] {
        &self.inner.pki.ca
    }

    /// The time-stamping certificate (DER).
    pub fn signer_certificate_der(&self) -> &[u8] {
        &self.inner.pki.signer
    }

    /// Start a CRL of the mock's CA, current at the mock's clock (issued an
    /// hour ago, next update in a week). Revoke the time-stamping
    /// certificate with [`CrlSpec::revoke`] and give the result to
    /// [`TimeStampVerifierBuilder::crl`].
    pub fn crl(&self) -> CrlSpec<'_> {
        let now = self.inner.clock.wall_time();
        self.inner
            .pki
            .crl_issuer
            .crl()
            .this_update(now.checked_sub(Duration::from_secs(3600)).unwrap_or(now))
            .next_update(now.checked_add(Duration::from_secs(7 * 86_400)))
    }

    /// The signing key type.
    pub fn key_type(&self) -> TsaKeyType {
        self.inner.key_type
    }

    /// Misbehave on every following request.
    pub fn misbehave(&self, misbehaviour: TsaMisbehaviour) {
        lock(&self.inner.state).misbehaviour = Some(misbehaviour);
    }

    /// Behave correctly again.
    pub fn behave(&self) {
        lock(&self.inner.state).misbehaviour = None;
    }

    /// Number of granted tokens issued so far.
    pub fn issued(&self) -> usize {
        lock(&self.inner.state).issued
    }

    /// Number of HTTP requests received.
    pub fn requests(&self) -> usize {
        self.server.request_count()
    }

    /// Answer `request` directly, without HTTP: the DER `TimeStampResp`,
    /// with the current misbehaviour applied (except the media type).
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if signing fails.
    pub fn respond(&self, request: &TimeStampRequest) -> Result<Vec<u8>, NetError> {
        let fault = lock(&self.inner.state).misbehaviour.clone();
        self.inner.respond(request, fault.as_ref())
    }

    /// A verifier builder trusting the mock's CA, with the mock's clock.
    pub fn verifier_builder(&self) -> TimeStampVerifierBuilder {
        TimeStampVerifier::builder()
            .trust_anchor_der(self.inner.pki.ca.clone())
            .clock(Arc::clone(&self.inner.clock))
    }

    /// A client builder for this TSA: proxies disabled, the verifier of
    /// [`Self::verifier_builder`].
    ///
    /// # Errors
    ///
    /// HTTP client or verifier construction errors.
    pub fn client_builder(&self) -> Result<TsaClientBuilder, NetError> {
        Ok(TsaClient::builder(self.url())
            .verifier(self.verifier_builder().build()?)
            .http_client(HttpClient::new(&self.server.client_options())?))
    }
}
