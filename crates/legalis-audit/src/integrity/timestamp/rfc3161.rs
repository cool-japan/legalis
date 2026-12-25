//! RFC 3161 time-stamps of audit records through legalis-net's TSA client.
//!
//! [`TsaTimestamper`] sends a `TimeStampReq` (fresh nonce, the configured
//! hash and policy) to the configured authority and verifies the answer
//! before storing it: the CMS signature, the signer's time-stamping
//! certificate and its path to a trust anchor YOU configured, valid at
//! `genTime` (see `legalis_net::tsa`). [`TimestampToken::verify_with`]
//! repeats that check on a stored token at any later time and binds it to
//! the record: the record's hash is recomputed, the imprint must be the
//! hash of [`record_timestamp_data`], and the token's stored fields must be
//! the verified ones.
//!
//! Revocation of the TSA's certificates is checked when the
//! [`TimeStampVerifier`] was built with CRLs and a revocation policy
//! (`TimeStampVerifier::builder().revocation(..).crl(..)`); a revoked
//! certificate is then an error. [`VerifiedRecordTimestamp::revocation`]
//! reports the status of every certificate, `NotChecked` without a policy.
//! OCSP is not supported.

use super::{
    RevocationStatus, TIMESTAMP_FORMAT_KEY, TIMESTAMP_FORMAT_RFC3161, TimestampRegistry,
    TimestampToken, TimestampVerification, TsaConfig, record_timestamp_data,
};
use crate::bridge::{StateFuture, Worker};
use crate::{AuditError, AuditRecord, AuditResult};
use base64::Engine;
use chrono::{DateTime, Utc};
use legalis_net::HttpClientOptions;
use legalis_net::http::HttpClient;
use legalis_net::tsa::{HashAlgorithm, TimeStampToken, TimeStampVerifier, TsaClient};
use std::time::Duration;
use uuid::Uuid;

/// Largest stored token accepted (base64 text), the client's own bound on
/// a token plus the base64 overhead.
const MAX_TOKEN_TEXT: usize = 1024 * 1024;

/// What [`TimestampToken::verify_with`] established about a record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct VerifiedRecordTimestamp {
    record_id: Uuid,
    gen_time: DateTime<Utc>,
    accuracy: Option<Duration>,
    policy: String,
    serial_number: String,
    hash_algorithm: String,
    signer_certificate: Vec<u8>,
    revocation: Vec<RevocationStatus>,
}

impl VerifiedRecordTimestamp {
    /// The record.
    #[must_use]
    pub fn record_id(&self) -> Uuid {
        self.record_id
    }

    /// The time the authority vouches for (the verified `genTime`): the
    /// record existed no later than this.
    #[must_use]
    pub fn gen_time(&self) -> DateTime<Utc> {
        self.gen_time
    }

    /// The accuracy the authority states for [`Self::gen_time`].
    #[must_use]
    pub fn accuracy(&self) -> Option<Duration> {
        self.accuracy
    }

    /// The TSA policy (dotted OID).
    #[must_use]
    pub fn policy(&self) -> &str {
        &self.policy
    }

    /// The token serial number (lower-case hex).
    #[must_use]
    pub fn serial_number(&self) -> &str {
        &self.serial_number
    }

    /// The imprint hash (`SHA-256`, `SHA-384` or `SHA-512`).
    #[must_use]
    pub fn hash_algorithm(&self) -> &str {
        &self.hash_algorithm
    }

    /// The DER certificate that signed the token.
    #[must_use]
    pub fn signer_certificate(&self) -> &[u8] {
        &self.signer_certificate
    }

    /// The revocation status of each certificate of the TSA's path, from
    /// the signer up, without the trust anchor
    /// ([`RevocationStatus::NotChecked`] when the verifier has no
    /// revocation policy).
    #[must_use]
    pub fn revocation(&self) -> &[RevocationStatus] {
        &self.revocation
    }
}

/// The hash algorithm named by [`TsaConfig::hash_algorithm`].
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] for a name other than SHA-256, SHA-384 or
/// SHA-512 (spelt with or without the dash, any case).
pub fn parse_hash_algorithm(name: &str) -> AuditResult<HashAlgorithm> {
    match name.trim().to_ascii_uppercase().replace('-', "").as_str() {
        "SHA256" => Ok(HashAlgorithm::Sha256),
        "SHA384" => Ok(HashAlgorithm::Sha384),
        "SHA512" => Ok(HashAlgorithm::Sha512),
        _ => Err(AuditError::InvalidRecord(format!(
            "unsupported time-stamp hash algorithm {name:?} (SHA-256, SHA-384 or SHA-512)"
        ))),
    }
}

fn to_utc(t: std::time::SystemTime) -> DateTime<Utc> {
    DateTime::<Utc>::from(t)
}

/// A token as stored in a [`TimestampToken`] (fields from the verified
/// token, the DER in `token`).
fn stored_token(
    record: &AuditRecord,
    tsa_id: &str,
    tsa_name: &str,
    token: &TimeStampToken,
) -> TimestampToken {
    let mut stored = TimestampToken::new(
        record.id,
        tsa_id.to_string(),
        tsa_name.to_string(),
        token.message_imprint().algorithm().to_string(),
        record.record_hash.clone(),
        base64::engine::general_purpose::STANDARD.encode(token.as_der()),
    )
    .with_serial_number(legalis_crypto::encoding::hex_encode(token.serial_number()))
    .with_policy_oid(token.policy().to_string())
    .with_metadata(TIMESTAMP_FORMAT_KEY.into(), TIMESTAMP_FORMAT_RFC3161.into());
    stored.timestamp = to_utc(token.gen_time());
    stored.accuracy_microseconds = token
        .accuracy()
        .and_then(|a| i64::try_from(a.as_micros()).ok());
    stored
}

/// Obtains RFC 3161 time-stamp tokens for audit records from a time-stamp
/// authority.
///
/// Every token is verified before it is returned (see the
/// [module documentation](self)); a refusal, a network failure or a token
/// that does not verify is an error, never a token.
pub struct TsaTimestamper {
    tsa_id: String,
    tsa_name: String,
    client: TsaClient,
    worker: Worker<TsaClient>,
}

impl std::fmt::Debug for TsaTimestamper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TsaTimestamper")
            .field("tsa_id", &self.tsa_id)
            .field("tsa_name", &self.tsa_name)
            .field("client", &self.client)
            .finish_non_exhaustive()
    }
}

impl TsaTimestamper {
    /// A timestamper for the authority of `config`, checking tokens with
    /// `verifier` (the trust anchors you chose for this authority).
    ///
    /// # Errors
    ///
    /// A not-configured error ([`AuditError::is_not_configured`]) when
    /// [`TsaConfig::tsa_url`] is empty; [`AuditError::InvalidRecord`] for an
    /// unsupported hash algorithm; the client's construction errors (bad
    /// URL or policy OID).
    pub fn new(config: &TsaConfig, verifier: TimeStampVerifier) -> AuditResult<Self> {
        if config.tsa_url.trim().is_empty() {
            return Err(AuditError::not_configured("time-stamp authority URL"));
        }
        let http = HttpClient::new(
            &HttpClientOptions::new()
                .timeout(Duration::from_secs(config.timeout_seconds.max(1)))
                .max_redirects(0),
        )?;
        Self::with_http_client(config, verifier, http)
    }

    /// Like [`TsaTimestamper::new`] with your own HTTP client (trust roots,
    /// proxy and timeout settings; [`TsaConfig::timeout_seconds`] is then
    /// the client's business). Redirects are never followed.
    ///
    /// # Errors
    ///
    /// As [`TsaTimestamper::new`].
    pub fn with_http_client(
        config: &TsaConfig,
        verifier: TimeStampVerifier,
        http: HttpClient,
    ) -> AuditResult<Self> {
        if config.tsa_url.trim().is_empty() {
            return Err(AuditError::not_configured("time-stamp authority URL"));
        }
        let hash = parse_hash_algorithm(&config.hash_algorithm)?;
        let mut builder = TsaClient::builder(config.tsa_url.clone())
            .verifier(verifier)
            .http_client(http)
            .hash_algorithm(hash);
        if let Some(policy) = config.policy_oid.as_deref().filter(|p| !p.is_empty()) {
            builder = builder.policy(policy);
        }
        Self::from_client(config, builder.build()?)
    }

    /// A timestamper using an already configured client (its URL, hash,
    /// policy, verifier and HTTP options); `config` supplies the TSA id and
    /// name recorded in the tokens.
    ///
    /// # Errors
    ///
    /// When the worker thread for the blocking calls cannot start.
    pub fn from_client(config: &TsaConfig, client: TsaClient) -> AuditResult<Self> {
        let for_worker = client.clone();
        let worker = Worker::start("legalis-audit-tsa", move || async move { Ok(for_worker) })?;
        Ok(Self {
            tsa_id: config.tsa_id.clone(),
            tsa_name: config.tsa_name.clone(),
            client,
            worker,
        })
    }

    /// Time-stamps `record`: the record's hash is checked, the hash of
    /// [`record_timestamp_data`] is sent, and the verified token is stored
    /// in a [`TimestampToken`] whose `timestamp` is the verified `genTime`.
    ///
    /// # Errors
    ///
    /// The record's hash error ([`AuditRecord::try_verify`]); network
    /// errors and the authority's refusal ([`AuditError::ExportError`]);
    /// verification failures of the answer.
    pub async fn timestamp(&self, record: &AuditRecord) -> AuditResult<TimestampToken> {
        timestamp_with(&self.client, &self.tsa_id, &self.tsa_name, record).await
    }

    /// Time-stamps each record (one request per record), stopping at the
    /// first failure.
    ///
    /// # Errors
    ///
    /// As [`TsaTimestamper::timestamp`].
    pub async fn timestamp_batch(
        &self,
        records: &[AuditRecord],
    ) -> AuditResult<Vec<TimestampToken>> {
        let mut tokens = Vec::with_capacity(records.len());
        for record in records {
            tokens.push(self.timestamp(record).await?);
        }
        Ok(tokens)
    }

    /// [`TsaTimestamper::timestamp`] for synchronous callers: the request
    /// runs on the timestamper's own thread, so this is safe inside or
    /// outside a Tokio runtime.
    ///
    /// # Errors
    ///
    /// As [`TsaTimestamper::timestamp`].
    pub fn timestamp_blocking(&self, record: &AuditRecord) -> AuditResult<TimestampToken> {
        let record = record.clone();
        let tsa_id = self.tsa_id.clone();
        let tsa_name = self.tsa_name.clone();
        self.worker.call(
            move |client: &TsaClient| -> StateFuture<'_, AuditResult<TimestampToken>> {
                Box::pin(async move { timestamp_with(client, &tsa_id, &tsa_name, &record).await })
            },
        )
    }
}

async fn timestamp_with(
    client: &TsaClient,
    tsa_id: &str,
    tsa_name: &str,
    record: &AuditRecord,
) -> AuditResult<TimestampToken> {
    record.try_verify()?;
    let token = client.timestamp(&record_timestamp_data(record)).await?;
    Ok(stored_token(record, tsa_id, tsa_name, &token))
}

fn tamper(what: impl std::fmt::Display) -> AuditError {
    AuditError::TamperDetected(format!("time-stamp token: {what}"))
}

impl TimestampToken {
    /// The RFC 3161 token carried in [`TimestampToken::token`].
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a 0.1.6 token (self-issued text,
    /// no format marker), text that is not base64 or DER that is not a
    /// time-stamp token.
    pub fn rfc3161_token(&self) -> AuditResult<TimeStampToken> {
        if self.metadata.get(TIMESTAMP_FORMAT_KEY).map(String::as_str)
            != Some(TIMESTAMP_FORMAT_RFC3161)
        {
            return Err(AuditError::InvalidRecord(
                "time-stamp token was not issued by a time-stamp authority (0.1.6 self-issued token or unsubmitted)".into(),
            ));
        }
        if self.token.len() > MAX_TOKEN_TEXT {
            return Err(AuditError::InvalidRecord(
                "time-stamp token is too long".into(),
            ));
        }
        let der = base64::engine::general_purpose::STANDARD
            .decode(self.token.trim())
            .map_err(|e| {
                AuditError::InvalidRecord(format!("time-stamp token is not base64: {e}"))
            })?;
        TimeStampToken::from_der(&der)
            .map_err(|e| AuditError::InvalidRecord(format!("time-stamp token: {e}")))
    }

    /// Verifies this token for `record` with `verifier` (your trust
    /// anchors): the record id, the record's own hash (recomputed), the
    /// imprint over [`record_timestamp_data`], the CMS signature and the
    /// TSA certificate path at `genTime`, and that the stored `timestamp`,
    /// `serial_number`, `policy_oid` and `hash_algorithm` are those of the
    /// verified token. Revocation is checked under the verifier's policy
    /// ([`VerifiedRecordTimestamp::revocation`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for another record, a 0.1.6 or
    /// malformed token; the record's hash error;
    /// [`AuditError::TamperDetected`] when the token does not verify or its
    /// stored fields differ from the verified ones.
    pub fn verify_with(
        &self,
        record: &AuditRecord,
        verifier: &TimeStampVerifier,
    ) -> AuditResult<VerifiedRecordTimestamp> {
        if record.id != self.record_id {
            return Err(AuditError::InvalidRecord(format!(
                "time-stamp token is for record {}, not {}",
                self.record_id, record.id
            )));
        }
        record.try_verify()?;
        if self.record_hash != record.record_hash {
            return Err(tamper("stored record hash differs from the record's"));
        }
        let token = self.rfc3161_token()?;
        let verified = token
            .verify_data(verifier, &record_timestamp_data(record))
            .map_err(tamper)?;
        let gen_time = to_utc(verified.gen_time());
        if self.timestamp != gen_time {
            return Err(tamper("stored time differs from the verified genTime"));
        }
        let serial = legalis_crypto::encoding::hex_encode(verified.serial_number());
        if self.serial_number.as_deref() != Some(serial.as_str()) {
            return Err(tamper("stored serial number differs from the token's"));
        }
        if self.policy_oid.as_deref() != Some(verified.policy()) {
            return Err(tamper("stored policy differs from the token's"));
        }
        let algorithm = verified.message_imprint().algorithm().to_string();
        if self.hash_algorithm != algorithm {
            return Err(tamper("stored hash algorithm differs from the token's"));
        }
        Ok(VerifiedRecordTimestamp {
            record_id: record.id,
            gen_time,
            accuracy: verified.accuracy(),
            policy: verified.policy().to_string(),
            serial_number: serial,
            hash_algorithm: algorithm,
            signer_certificate: verified.signer_certificate().to_vec(),
            revocation: verified.revocation().to_vec(),
        })
    }
}

impl TimestampRegistry {
    /// Verifies every token of `record` with `verifier`:
    /// [`TimestampVerification::NoTimestamp`] without tokens,
    /// [`TimestampVerification::Invalid`] naming the first token that does
    /// not verify, [`TimestampVerification::Valid`] when all do.
    pub fn verify_record_with(
        &self,
        record: &AuditRecord,
        verifier: &TimeStampVerifier,
    ) -> TimestampVerification {
        let tokens = self.get_tokens(record.id);
        if tokens.is_empty() {
            return TimestampVerification::NoTimestamp;
        }
        for token in tokens {
            if let Err(e) = token.verify_with(record, verifier) {
                return TimestampVerification::Invalid(format!("token {}: {e}", token.id));
            }
        }
        TimestampVerification::Valid
    }

    /// The verified time-stamps of `record` (tokens that do not verify are
    /// left out), earliest first.
    pub fn verified_timestamps(
        &self,
        record: &AuditRecord,
        verifier: &TimeStampVerifier,
    ) -> Vec<VerifiedRecordTimestamp> {
        let mut verified: Vec<VerifiedRecordTimestamp> = self
            .get_tokens(record.id)
            .into_iter()
            .filter_map(|t| t.verify_with(record, verifier).ok())
            .collect();
        verified.sort_by_key(VerifiedRecordTimestamp::gen_time);
        verified
    }

    /// The earliest verified `genTime` of `record`: the earliest time the
    /// record is proven to have existed.
    pub fn earliest_verified_timestamp(
        &self,
        record: &AuditRecord,
        verifier: &TimeStampVerifier,
    ) -> Option<DateTime<Utc>> {
        self.verified_timestamps(record, verifier)
            .first()
            .map(VerifiedRecordTimestamp::gen_time)
    }
}
