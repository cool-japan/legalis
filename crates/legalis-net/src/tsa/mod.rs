//! RFC 3161 time-stamp protocol: client, token parsing and verification.
//!
//! - [`TsaClient`] obtains tokens over HTTP(S) through the resilient
//!   [`crate::http::HttpClient`] and verifies each one before returning it.
//! - [`TimeStampToken`] is the stored form (DER); [`TimeStampToken::verify`]
//!   re-checks a stored token against a digest at any later time.
//! - [`TimeStampVerifier`] holds the caller's trust anchors and checks the
//!   imprint, the nonce, the CMS `SignedData` signature over the signed
//!   attributes (content-type, message-digest, ESS signing-certificate v1 /
//!   v2), the signer's critical `id-kp-timeStamping` purpose, and the
//!   certificate chain with validity at `genTime` (RFC 5280 path
//!   validation and signatures by the shared [`crate::x509`] module: RSA
//!   PKCS #1 v1.5 and RSASSA-PSS, ECDSA P-256 / P-384 / P-521, Ed25519,
//!   ML-DSA-44 / 65 / 87).
//! - [`TimeStampRequest`] / [`TimeStampResponse`] are the wire messages.
//!
//! Every failure is a typed [`TsaError`] inside [`crate::NetError::Tsa`].
//! Revocation of the TSA's certificates is checked against the CRLs given to
//! the verifier, under the policy chosen with
//! [`TimeStampVerifierBuilder::revocation`]; without that choice nothing is
//! checked and [`VerifiedTimeStamp::revocation`] says so. CRLs are not
//! downloaded here ([`crate::x509::CrlFetcher`] does that) and OCSP is not
//! supported.
//!
//! Post-quantum note: the TSA chooses the signature scheme; this module
//! only verifies. Tokens signed with ML-DSA-44 / 65 / 87 following RFC 9882
//! (pure mode, empty context, `id-ml-dsa-*` with absent parameters) are
//! verified like any other; an algorithm outside the list above is
//! reported as [`TsaError::UnsupportedAlgorithm`].
//!
//! The mock TSA for tests is `legalis_net::test_util::tsa::MockTsa`
//! (feature `test-util`); it issues real signed tokens and can misbehave
//! on request.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::tsa::TsaError;
//! use legalis_net::test_util::tsa::{MockTsa, TsaMisbehaviour};
//!
//! let tsa = MockTsa::start()?;
//! tsa.misbehave(TsaMisbehaviour::WrongNonce);
//! let err = tsa.client_builder()?.build()?.timestamp(b"x").await.err().ok_or("caught")?;
//! assert_eq!(err.as_tsa(), Some(&TsaError::NonceMismatch));
//! # Ok(())
//! # }
//! ```

mod cert;
mod client;
mod error;
mod hash;
pub(crate) mod oids;
mod request;
mod signature;
mod token;
mod verify;

pub use client::{QUERY_CONTENT_TYPE, REPLY_CONTENT_TYPE, TsaClient, TsaClientBuilder};
pub use error::{FailureInfo, PkiStatus, TsaError};
pub use hash::{HashAlgorithm, MessageImprint};
pub use request::{TimeStampRequest, TimeStampResponse};
pub use token::TimeStampToken;
pub use verify::{TimeStampVerifier, TimeStampVerifierBuilder, VerifiedTimeStamp};

#[cfg(feature = "test-util")]
pub(crate) use cert::Certificate;
#[cfg(feature = "test-util")]
pub(crate) use hash::{DigestAlgorithm, write_digest_algorithm};
