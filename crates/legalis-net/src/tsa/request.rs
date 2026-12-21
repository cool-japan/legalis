//! `TimeStampReq` and `TimeStampResp` (RFC 3161 sections 2.4.1 and 2.4.2).

use std::fmt;

use crate::asn1::{Oid, Reader, Rules, Tag, Writer, integer_to_i64, unsigned_magnitude};
use crate::error::NetError;
use crate::http::RandomSource;

use super::error::{FailureInfo, PkiStatus, TsaError};
use super::hash::MessageImprint;
use super::token::{MAX_TOKEN_SIZE, TimeStampToken};

/// A time-stamp request.
///
/// ```
/// use legalis_net::http::OsRandom;
/// use legalis_net::tsa::{HashAlgorithm, MessageImprint, TimeStampRequest};
///
/// let imprint = MessageImprint::of(HashAlgorithm::Sha256, b"contract v3")?;
/// let request = TimeStampRequest::new(imprint).with_random_nonce(&OsRandom)?;
/// assert!(request.nonce().is_some_and(|n| n.len() <= 8));
/// let der = request.to_der();
/// assert_eq!(der[0], 0x30);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct TimeStampRequest {
    imprint: MessageImprint,
    policy: Option<String>,
    nonce: Option<Vec<u8>>,
    cert_req: bool,
}

impl fmt::Debug for TimeStampRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TimeStampRequest")
            .field("imprint_algorithm", &self.imprint.algorithm())
            .field("policy", &self.policy)
            .field("nonce", &self.nonce.as_ref().map(hex::encode))
            .field("cert_req", &self.cert_req)
            .finish()
    }
}

impl TimeStampRequest {
    /// A request for `imprint`, asking for the TSA certificate
    /// (`certReq`), without nonce or policy.
    pub fn new(imprint: MessageImprint) -> Self {
        Self {
            imprint,
            policy: None,
            nonce: None,
            cert_req: true,
        }
    }

    /// Add a 64-bit nonce from `random` (use [`crate::http::OsRandom`], the
    /// operating system's CSPRNG, outside tests).
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails: a request is never
    /// sent with a made-up nonce.
    pub fn with_random_nonce(self, random: &dyn RandomSource) -> Result<Self, NetError> {
        let value = random.next_u64().ok_or_else(|| NetError::Crypto {
            reason: "the random source failed to produce a time-stamp nonce".to_string(),
        })?;
        Ok(self.with_nonce(&value.to_be_bytes()))
    }

    /// Use this nonce (big-endian magnitude; leading zero octets are
    /// dropped, so zero is the empty magnitude). Prefer
    /// [`Self::with_random_nonce`].
    pub fn with_nonce(mut self, nonce: &[u8]) -> Self {
        let start = nonce.iter().position(|&b| b != 0).unwrap_or(nonce.len());
        self.nonce = Some(nonce[start..].to_vec());
        self
    }

    /// Ask for a token under this TSA policy (dotted OID).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] if `oid` is not a dotted OID.
    pub fn with_policy(mut self, oid: &str) -> Result<Self, NetError> {
        if Oid::parse(oid).is_none() {
            return Err(NetError::invalid_request(format!(
                "{oid:?} is not an object identifier"
            )));
        }
        self.policy = Some(oid.to_string());
        Ok(self)
    }

    /// Whether the TSA should include its certificate (default true).
    pub fn with_cert_req(mut self, cert_req: bool) -> Self {
        self.cert_req = cert_req;
        self
    }

    /// The imprint.
    pub fn message_imprint(&self) -> &MessageImprint {
        &self.imprint
    }

    /// The nonce (big-endian magnitude).
    pub fn nonce(&self) -> Option<&[u8]> {
        self.nonce.as_deref()
    }

    /// The requested policy.
    pub fn policy(&self) -> Option<&str> {
        self.policy.as_deref()
    }

    /// Whether the TSA certificate is requested.
    pub fn cert_req(&self) -> bool {
        self.cert_req
    }

    /// The DER encoding (`application/timestamp-query`).
    pub fn to_der(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.sequence(|w| {
            w.integer_i64(Tag::INTEGER, 1);
            self.imprint.encode(w);
            if let Some(policy) = self.policy.as_deref().and_then(Oid::parse) {
                w.oid(policy.content());
            }
            if let Some(nonce) = &self.nonce {
                w.integer_unsigned(nonce);
            }
            if self.cert_req {
                w.boolean(Tag::BOOLEAN, true);
            }
        });
        w.into_bytes()
    }

    /// Parse a DER `TimeStampReq` (used by servers and the mock TSA).
    ///
    /// # Errors
    ///
    /// [`TsaError::Malformed`] or [`TsaError::UnsupportedAlgorithm`] inside
    /// [`NetError::Tsa`].
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        let malformed = |e: crate::asn1::Asn1Error| TsaError::malformed(e.to_string());
        let mut outer = Reader::new(der, Rules::Der);
        let mut req = outer.sequence("TimeStampReq").map_err(malformed)?;
        outer.finish("TimeStampReq").map_err(malformed)?;
        if req.i64(Tag::INTEGER, "version").map_err(malformed)? != 1 {
            return Err(TsaError::malformed("unsupported TimeStampReq version").into());
        }
        let imprint = MessageImprint::decode(&mut req)?;
        let policy = req
            .optional(Tag::OID)
            .map_err(malformed)?
            .map(|t| Oid::from_content(t.content).to_string());
        let nonce = match req.optional(Tag::INTEGER).map_err(malformed)? {
            Some(t) => Some(
                unsigned_magnitude(t.content)
                    .ok_or_else(|| TsaError::malformed("negative nonce"))?
                    .to_vec(),
            ),
            None => None,
        };
        let cert_req = if req.peek_tag() == Some(Tag::BOOLEAN) {
            req.boolean(Tag::BOOLEAN, "certReq").map_err(malformed)?
        } else {
            false
        };
        // Extensions [0]: not interpreted.
        req.optional(Tag::context(0, true)).map_err(malformed)?;
        req.finish("TimeStampReq").map_err(malformed)?;
        Ok(Self {
            imprint,
            policy,
            nonce,
            cert_req,
        })
    }
}

/// A parsed `TimeStampResp`.
///
/// ```
/// use legalis_net::tsa::{FailureInfo, PkiStatus, TimeStampResponse};
///
/// // status: rejection (2), failInfo: badAlg (bit 0).
/// let der = [0x30, 0x09, 0x30, 0x07, 0x02, 0x01, 0x02, 0x03, 0x02, 0x07, 0x80];
/// let response = TimeStampResponse::from_der(&der)?;
/// assert_eq!(response.status(), PkiStatus::Rejection);
/// assert_eq!(response.fail_info(), [FailureInfo::BadAlg]);
/// assert!(response.into_token().is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeStampResponse {
    status: PkiStatus,
    text: Vec<String>,
    fail_info: Vec<FailureInfo>,
    token: Option<TimeStampToken>,
}

impl TimeStampResponse {
    /// Parse a DER `TimeStampResp` (`application/timestamp-reply`).
    ///
    /// # Errors
    ///
    /// [`TsaError::Malformed`] inside [`NetError::Tsa`]; the token's own
    /// parse errors.
    pub fn from_der(der: &[u8]) -> Result<Self, NetError> {
        if der.len() > MAX_TOKEN_SIZE + 64 * 1024 {
            return Err(TsaError::malformed("response too large").into());
        }
        let malformed = |e: crate::asn1::Asn1Error| TsaError::malformed(e.to_string());
        let mut outer = Reader::new(der, Rules::Der);
        let mut resp = outer.sequence("TimeStampResp").map_err(malformed)?;
        outer.finish("TimeStampResp").map_err(malformed)?;
        let mut info = resp.sequence("PKIStatusInfo").map_err(malformed)?;
        let status = info
            .integer_bytes(Tag::INTEGER, "status")
            .map_err(malformed)?;
        let status = PkiStatus::from_i64(
            integer_to_i64(status).ok_or_else(|| TsaError::malformed("status out of range"))?,
        );
        let mut text = Vec::new();
        if info.peek_tag() == Some(Tag::SEQUENCE) {
            let mut free = info.sequence("PKIFreeText").map_err(malformed)?;
            while !free.is_empty() {
                let line = free
                    .primitive(Tag::UTF8_STRING, "PKIFreeText")
                    .map_err(malformed)?;
                // Bounded and lossy: the text is informational only.
                let line = String::from_utf8_lossy(&line[..line.len().min(512)]).into_owned();
                text.push(line);
            }
        }
        let mut fail_info = Vec::new();
        if let Some(bits) = info.optional(Tag::BIT_STRING).map_err(malformed)? {
            let (unused, bytes) = bits
                .content
                .split_first()
                .ok_or_else(|| TsaError::malformed("empty failInfo"))?;
            if *unused > 7 {
                return Err(TsaError::malformed("invalid failInfo").into());
            }
            for (index, byte) in bytes.iter().enumerate() {
                for bit in 0..8_u32 {
                    if byte & (0x80 >> bit) != 0 {
                        let number =
                            u32::try_from(index).unwrap_or(u32::MAX).saturating_mul(8) + bit;
                        fail_info.push(FailureInfo::from_bit(number));
                    }
                }
            }
        }
        info.finish("PKIStatusInfo").map_err(malformed)?;
        let token = if resp.is_empty() {
            None
        } else {
            let tlv = resp.read_tlv().map_err(malformed)?;
            Some(TimeStampToken::parse(tlv.raw)?)
        };
        resp.finish("TimeStampResp").map_err(malformed)?;
        if status.is_granted() && token.is_none() {
            return Err(TsaError::malformed("status granted without a token").into());
        }
        Ok(Self {
            status,
            text,
            fail_info,
            token,
        })
    }

    /// The status.
    pub fn status(&self) -> PkiStatus {
        self.status
    }

    /// The status text lines.
    pub fn status_text(&self) -> &[String] {
        &self.text
    }

    /// The failure bits.
    pub fn fail_info(&self) -> &[FailureInfo] {
        &self.fail_info
    }

    /// The token, unverified.
    pub fn token(&self) -> Option<&TimeStampToken> {
        self.token.as_ref()
    }

    /// The token if the status is granted (with or without
    /// modifications), otherwise [`TsaError::Rejected`].
    ///
    /// # Errors
    ///
    /// [`TsaError::Rejected`] inside [`NetError::Tsa`].
    pub fn into_token(self) -> Result<TimeStampToken, NetError> {
        match self.token {
            Some(token) if self.status.is_granted() => Ok(token),
            _ => Err(TsaError::Rejected {
                status: self.status,
                fail_info: self.fail_info,
                text: self.text,
            }
            .into()),
        }
    }
}
