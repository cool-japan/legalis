//! RFC 3161 time-stamps of forensic packages through legalis-net's TSA
//! client.

use super::package::{PackageTimestamper, TIMESTAMP_TOKEN_PREFIX, forensic_timestamp_data};
use super::{CourtAdmissiblePackage, TimestampToken};
use crate::bridge::{StateFuture, Worker};
use crate::{AuditError, AuditResult};
use chrono::{DateTime, Utc};
use legalis_net::tsa::{TimeStampToken, TimeStampVerifier, TsaClient};

/// Largest stored token text accepted (base64), the client's own bound on
/// a token plus the base64 overhead.
const MAX_TOKEN_TEXT: usize = 1024 * 1024;

/// Time-stamps package content digests at an RFC 3161 authority.
///
/// The client verifies every answer (CMS signature, time-stamping
/// certificate and its path to the trust anchors configured in the
/// client's `TimeStampVerifier`, at `genTime`) before a token is returned;
/// a refusal, a network failure or a token that does not verify is an
/// error. Revocation of the authority's certificates is checked when that
/// verifier has a revocation policy and CRLs.
pub struct Rfc3161PackageTimestamper {
    authority: String,
    worker: Worker<TsaClient>,
}

impl std::fmt::Debug for Rfc3161PackageTimestamper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rfc3161PackageTimestamper")
            .field("authority", &self.authority)
            .finish_non_exhaustive()
    }
}

fn token_of(authority: &str, token: &TimeStampToken) -> TimestampToken {
    TimestampToken {
        authority: authority.to_string(),
        token: format!(
            "{TIMESTAMP_TOKEN_PREFIX}{}",
            legalis_crypto::encoding::base64_encode(token.as_der())
        ),
        issued_at: DateTime::<Utc>::from(token.gen_time()),
    }
}

impl Rfc3161PackageTimestamper {
    /// A timestamper using `client` (its URL, hash, policy and verifier);
    /// `authority` names the authority in the stored tokens.
    ///
    /// # Errors
    ///
    /// When the worker thread for blocking calls cannot start.
    pub fn from_client(authority: impl Into<String>, client: TsaClient) -> AuditResult<Self> {
        let worker = Worker::start(
            "legalis-audit-forensic-tsa",
            move || async move { Ok(client) },
        )?;
        Ok(Self {
            authority: authority.into(),
            worker,
        })
    }

    /// [`PackageTimestamper::timestamp_package`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`PackageTimestamper::timestamp_package`].
    pub async fn timestamp_package_async(
        &self,
        content_digest: &[u8; 32],
    ) -> AuditResult<TimestampToken> {
        let data = forensic_timestamp_data(content_digest);
        let authority = self.authority.clone();
        self.worker
            .call_async(
                move |client: &TsaClient| -> StateFuture<'_, AuditResult<TimestampToken>> {
                    Box::pin(async move {
                        let token = client.timestamp(&data).await?;
                        Ok(token_of(&authority, &token))
                    })
                },
            )
            .await
    }
}

impl PackageTimestamper for Rfc3161PackageTimestamper {
    /// Runs the request on the timestamper's own thread, so this is safe
    /// inside or outside a Tokio runtime.
    fn timestamp_package(&self, content_digest: &[u8; 32]) -> AuditResult<TimestampToken> {
        let data = forensic_timestamp_data(content_digest);
        let authority = self.authority.clone();
        self.worker.call(
            move |client: &TsaClient| -> StateFuture<'_, AuditResult<TimestampToken>> {
                Box::pin(async move {
                    let token = client.timestamp(&data).await?;
                    Ok(token_of(&authority, &token))
                })
            },
        )
    }
}

fn tamper(what: impl std::fmt::Display) -> AuditError {
    AuditError::TamperDetected(format!("forensic time-stamp: {what}"))
}

impl CourtAdmissiblePackage {
    /// Verifies every time-stamp token with `verifier` (your trust anchors
    /// for the authority): the token's CMS signature and certificate path
    /// at `genTime`, that its imprint is over this package's content, and
    /// that the stored `issued_at` is the verified `genTime`. Returns the
    /// verified times, in order. Revocation is checked under the verifier's
    /// policy (`TimeStampVerifier::builder().revocation(..).crl(..)`; not at
    /// all without one).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the package carries no token or a
    /// token is malformed; [`AuditError::TamperDetected`] when a token does
    /// not verify for this package; the errors of
    /// [`CourtAdmissiblePackage::verify_integrity`].
    pub fn verify_timestamps(
        &self,
        verifier: &TimeStampVerifier,
    ) -> AuditResult<Vec<DateTime<Utc>>> {
        self.verify_integrity()?;
        if self.integrity.timestamps.is_empty() {
            return Err(AuditError::InvalidRecord(
                "forensic package: no time-stamp tokens".into(),
            ));
        }
        let data = forensic_timestamp_data(&self.content_digest()?);
        self.integrity
            .timestamps
            .iter()
            .map(|stored| {
                let text = stored
                    .token
                    .strip_prefix(TIMESTAMP_TOKEN_PREFIX)
                    .ok_or_else(|| {
                        AuditError::InvalidRecord(
                        "forensic time-stamp: not an RFC 3161 token (0.1.6 packages carried none)"
                            .into(),
                    )
                    })?;
                if text.len() > MAX_TOKEN_TEXT {
                    return Err(AuditError::InvalidRecord(
                        "forensic time-stamp: token too long".into(),
                    ));
                }
                let der = legalis_crypto::encoding::base64_decode(text).map_err(|_| {
                    AuditError::InvalidRecord("forensic time-stamp: not base64".into())
                })?;
                let token = TimeStampToken::from_der(&der)
                    .map_err(|e| AuditError::InvalidRecord(format!("forensic time-stamp: {e}")))?;
                let verified = token.verify_data(verifier, &data).map_err(tamper)?;
                let gen_time = DateTime::<Utc>::from(verified.gen_time());
                if gen_time != stored.issued_at {
                    return Err(tamper("stored time differs from the verified genTime"));
                }
                Ok(gen_time)
            })
            .collect()
    }
}
