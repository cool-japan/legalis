//! Revocation status of the certificates of a path, established from CRLs
//! (supplied by the caller or fetched from the certificates' distribution
//! points), and the bounded CRL fetcher.
//!
//! OCSP (RFC 6960) is not implemented: [`RevocationPolicy::Required`]
//! (see [`super::RevocationPolicy`]) is satisfied by CRLs only, and
//! [`CrlFetcher::ocsp`] reports the typed [`X509Error::Unsupported`].

use std::collections::HashMap;
use std::fmt;
use std::time::SystemTime;

use crate::error::NetError;
use crate::http::{HttpClient, Request};

use super::algorithm::AlgorithmPolicy;
use super::certificate::Certificate;
use super::crl::Crl;
use super::error::X509Error;
use super::extensions::{DistributionPointName, RevocationReason};
use super::general_name::GeneralName;
use super::name::Name;
use crate::asn1::{Reader, Rules, Tag, Writer};

/// Where a revocation status came from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RevocationSource {
    /// A CRL the caller supplied to the validator
    /// ([`super::PathValidatorBuilder::crl`]).
    ProvidedCrl,
    /// A CRL carried inside the message being verified (the `crls` of a
    /// CMS `SignedData`). Chosen by whoever produced the message: it can
    /// prove a revocation, and it establishes [`RevocationStatus::Good`]
    /// only while it is current at the clock time (its `nextUpdate` not
    /// yet passed), never from the past alone.
    MessageCrl,
    /// A CRL fetched from a distribution point of the certificate.
    FetchedCrl {
        /// The URL it was fetched from.
        url: String,
    },
}

impl fmt::Display for RevocationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProvidedCrl => f.write_str("supplied CRL"),
            Self::MessageCrl => f.write_str("CRL carried in the message"),
            Self::FetchedCrl { url } => write!(f, "CRL fetched from {url}"),
        }
    }
}

/// The revocation status of one certificate of a validated path.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RevocationStatus {
    /// The policy was [`super::RevocationPolicy::None`]: nothing was
    /// checked, nothing is implied.
    NotChecked,
    /// No usable CRL was available (only under
    /// [`super::RevocationPolicy::IfAvailable`]).
    Unavailable {
        /// Why no CRL could be used.
        reason: String,
    },
    /// A current CRL of the issuer does not list the certificate.
    Good {
        /// The CRL's origin.
        source: RevocationSource,
        /// The CRL's `thisUpdate`.
        this_update: SystemTime,
        /// The CRL's `nextUpdate`.
        next_update: Option<SystemTime>,
    },
    /// The certificate was revoked at or before the validation time (or
    /// for a key compromise, or without a reason code). Never part of a
    /// successful result.
    Revoked {
        /// The CRL's origin.
        source: RevocationSource,
        /// The revocation date.
        revocation_time: SystemTime,
        /// The reason code, when given.
        reason: Option<RevocationReason>,
    },
    /// The certificate was revoked after the validation time for a reason
    /// that does not cast doubt on earlier use of the key (superseded,
    /// affiliation changed, cessation of operation, ...). The path is
    /// valid at the validation time; the caller sees the later
    /// revocation.
    RevokedAfterValidationTime {
        /// The CRL's origin.
        source: RevocationSource,
        /// The revocation date.
        revocation_time: SystemTime,
        /// The reason code.
        reason: RevocationReason,
    },
}

impl RevocationStatus {
    pub(crate) fn is_revoked(&self) -> bool {
        matches!(self, Self::Revoked { .. })
    }

    pub(crate) fn is_established(&self) -> bool {
        matches!(
            self,
            Self::Good { .. } | Self::Revoked { .. } | Self::RevokedAfterValidationTime { .. }
        )
    }
}

/// One CRL download made during a validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrlFetch {
    url: String,
    outcome: Result<usize, String>,
}

impl CrlFetch {
    pub(crate) fn new(url: String, outcome: Result<usize, String>) -> Self {
        Self { url, outcome }
    }

    /// The URL.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The size of the CRL received, when the download and parse
    /// succeeded.
    pub fn bytes(&self) -> Option<usize> {
        self.outcome.as_ref().ok().copied()
    }

    /// Why the download or parse failed.
    pub fn error(&self) -> Option<&str> {
        self.outcome.as_ref().err().map(String::as_str)
    }
}

/// Default largest CRL download.
pub const DEFAULT_MAX_CRL_BYTES: u64 = 16 * 1024 * 1024;
/// Default number of distribution-point URLs tried per certificate.
pub const DEFAULT_MAX_URLS_PER_CERTIFICATE: usize = 2;

/// Downloads CRLs from `http://` and `https://` distribution points with
/// the crate's [`HttpClient`]: redirects off, a size limit, a bounded
/// number of URLs per certificate, each URL fetched at most once per
/// validation, and every download recorded in the result.
///
/// ```
/// use legalis_net::http::HttpClient;
/// use legalis_net::x509::CrlFetcher;
///
/// let client = HttpClient::new(&legalis_net::HttpClientOptions::new())?;
/// let fetcher = CrlFetcher::new(&client)?.max_bytes(4 * 1024 * 1024);
/// # drop(fetcher);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone)]
pub struct CrlFetcher {
    client: HttpClient,
    max_bytes: u64,
    max_urls: usize,
}

impl CrlFetcher {
    /// A fetcher over `client` (a redirect-free copy of it is used).
    ///
    /// # Errors
    ///
    /// Whatever [`HttpClient::without_redirects`] reports.
    pub fn new(client: &HttpClient) -> Result<Self, NetError> {
        Ok(Self {
            client: client.without_redirects()?,
            max_bytes: DEFAULT_MAX_CRL_BYTES,
            max_urls: DEFAULT_MAX_URLS_PER_CERTIFICATE,
        })
    }

    /// The largest CRL accepted (default [`DEFAULT_MAX_CRL_BYTES`], capped
    /// at [`super::crl::MAX_CRL_SIZE`]).
    #[must_use]
    pub fn max_bytes(mut self, max: u64) -> Self {
        let cap = u64::try_from(super::crl::MAX_CRL_SIZE).unwrap_or(u64::MAX);
        self.max_bytes = max.min(cap);
        self
    }

    /// How many distribution-point URLs are tried per certificate
    /// (default [`DEFAULT_MAX_URLS_PER_CERTIFICATE`]).
    #[must_use]
    pub fn max_urls_per_certificate(mut self, max: usize) -> Self {
        self.max_urls = max;
        self
    }

    /// OCSP is not implemented.
    ///
    /// # Errors
    ///
    /// Always [`X509Error::Unsupported`]: status is established from CRLs
    /// only.
    pub fn ocsp(&self) -> Result<(), NetError> {
        Err(X509Error::unsupported("OCSP (RFC 6960); use CRLs").into())
    }

    /// The fetchable URLs of `cert`'s distribution points.
    pub(crate) fn urls_for(&self, cert: &Certificate) -> Vec<String> {
        cert.crl_distribution_points()
            .iter()
            // Points naming another CRL issuer (indirect CRLs) cannot be
            // used.
            .filter(|dp| dp.crl_issuer().is_none())
            .flat_map(|dp| dp.uris())
            .filter(|uri| {
                let lower = uri.to_ascii_lowercase();
                lower.starts_with("http://") || lower.starts_with("https://")
            })
            .take(self.max_urls)
            .map(str::to_string)
            .collect()
    }

    pub(crate) async fn fetch(&self, url: &str) -> Result<Crl, String> {
        let request = Request::get(url)
            .map_err(|e| e.to_string())?
            .header("accept", "application/pkix-crl")
            .map_err(|e| e.to_string())?
            .max_response_bytes(self.max_bytes);
        let response = self.client.send(request).await.map_err(|e| e.to_string())?;
        if !response.is_success() {
            return Err(format!("HTTP status {}", response.status()));
        }
        Crl::from_der_or_pem(response.body()).map_err(|e| e.to_string())
    }
}

/// A CRL with its origin.
#[derive(Debug, Clone)]
pub(crate) struct CrlCandidate {
    pub(crate) crl: Crl,
    pub(crate) source: RevocationSource,
}

/// Fetched CRLs of one validation, by URL.
#[derive(Debug, Default)]
pub(crate) struct FetchCache {
    pub(crate) by_url: HashMap<String, Option<Crl>>,
    pub(crate) records: Vec<CrlFetch>,
}

/// Every revocation reason of `ReasonFlags` (bits 1 to 8; bit 0 is
/// `unused`).
const ALL_REASONS: u16 = 0x1fe;

/// Expand a distribution point name to general names: a name relative to
/// the issuer becomes the directory name `issuer + RDN`.
fn full_names(name: &DistributionPointName, issuer: &Name) -> Vec<GeneralName> {
    match name {
        DistributionPointName::FullName(names) => names.clone(),
        DistributionPointName::RelativeToIssuer(raw) => {
            let content = |der: &[u8]| -> Option<Vec<u8>> {
                let mut r = Reader::new(der, Rules::Der);
                let tlv = r.read_tlv().ok()?;
                r.finish("name").ok()?;
                Some(tlv.content.to_vec())
            };
            let (Some(issuer_rdns), Some(rdn)) = (content(issuer.as_der()), content(raw)) else {
                return Vec::new();
            };
            let mut w = Writer::new();
            w.sequence(|w| {
                w.raw(&issuer_rdns);
                w.constructed(Tag::SET, |w| w.raw(&rdn));
            });
            Name::parse(&w.into_bytes())
                .map(|n| vec![GeneralName::DirectoryName(n)])
                .unwrap_or_default()
        }
    }
}

/// General-name equality, comparing directory names as RFC 5280 section
/// 7.1 asks.
fn same_name(a: &GeneralName, b: &GeneralName) -> bool {
    match (a, b) {
        (GeneralName::DirectoryName(x), GeneralName::DirectoryName(y)) => x.matches(y),
        _ => a == b,
    }
}

/// Whether the CRL's scope covers `cert` (RFC 5280 section 6.3.3 (b)); on
/// success, the reasons this CRL can establish for `cert` (the IDP's
/// `onlySomeReasons` intersected with the matching distribution point's
/// `reasons`, section 6.3.3 (d)).
fn scope_covers(crl: &Crl, cert: &Certificate) -> Result<u16, String> {
    let Some(idp) = crl.issuing_distribution_point() else {
        return Ok(ALL_REASONS);
    };
    let is_ca = cert.basic_constraints().is_some_and(|bc| bc.is_ca());
    if idp.is_indirect() {
        return Err("indirect CRLs are not supported".to_string());
    }
    if idp.only_attribute_certificates() {
        return Err("the CRL covers attribute certificates only".to_string());
    }
    if idp.only_user_certificates() && is_ca {
        return Err("the CRL covers end-entity certificates only".to_string());
    }
    if idp.only_ca_certificates() && !is_ca {
        return Err("the CRL covers CA certificates only".to_string());
    }
    let idp_reasons = idp.only_some_reasons_mask().unwrap_or(ALL_REASONS);
    let Some(idp_name) = idp.name() else {
        return Ok(idp_reasons & ALL_REASONS);
    };
    let crl_names = full_names(idp_name, crl.issuer());
    let mut covered = None;
    for dp in cert.crl_distribution_points() {
        // Points naming another CRL issuer are indirect.
        if dp.crl_issuer().is_some() {
            continue;
        }
        let Some(dp_name) = dp.name() else {
            continue;
        };
        let cert_names = full_names(dp_name, cert.issuer());
        if cert_names
            .iter()
            .any(|c| crl_names.iter().any(|n| same_name(c, n)))
        {
            let mask = idp_reasons & dp.reasons_mask().unwrap_or(ALL_REASONS) & ALL_REASONS;
            covered = Some(covered.unwrap_or(0) | mask);
        }
    }
    covered
        .ok_or_else(|| "the CRL's distribution point does not match the certificate's".to_string())
}

/// Establish the status of `cert` at `validation_time` from `candidates`;
/// `now` is the clock.
///
/// `issuers` are the certificates whose keys may sign the CRL: the issuer
/// of `cert` first, then other certificates of the same validated path
/// with the issuer's name (the CA's earlier keys after a key rollover,
/// RFC 5280 section 6.3.3 (f) restricted to keys this path already
/// validated to the same trust anchor). A CRL signing key certified only
/// outside the path is not searched for.
///
/// Revocation is permanent, so a listing is looked for in every authentic
/// CRL whose scope covers `cert`, whatever the CRL's currency (an expired
/// CRL, or one without `nextUpdate`, still proves a revocation). Every
/// candidate is examined: a [`RevocationStatus::Revoked`] listing in any
/// of them wins over a [`RevocationStatus::RevokedAfterValidationTime`]
/// listing in another, which wins over every Good.
///
/// Currency gates Good only: the CRL needs a `nextUpdate` not before the
/// validation time and must have been issued before the certificate
/// expired; a [`RevocationSource::MessageCrl`] must moreover still be
/// current at `now` (the message's producer chose it, so a CRL that was
/// current only at a past validation time proves nothing about a later
/// key compromise). Of several CRLs the newest (`thisUpdate`) is
/// reported. A complete CRL establishes Good alone; CRLs partitioned by
/// reason (`onlySomeReasons`) establish Good only together, when their
/// reasons cover every reason (the reported times are then those of the
/// oldest contributing CRL).
pub(crate) fn evaluate(
    cert: &Certificate,
    issuers: &[&Certificate],
    candidates: &[CrlCandidate],
    validation_time: SystemTime,
    now: SystemTime,
    algorithms: &AlgorithmPolicy,
) -> RevocationStatus {
    let mut reasons: Vec<String> = Vec::new();
    let mut complete: Option<(&CrlCandidate, SystemTime)> = None;
    let mut partitions: Vec<(&CrlCandidate, SystemTime)> = Vec::new();
    let mut covered: u16 = 0;
    let mut seen_from_issuer = false;
    let mut revoked_later: Option<RevocationStatus> = None;
    for candidate in candidates {
        let crl = &candidate.crl;
        if !crl.issuer().matches(cert.issuer()) {
            continue;
        }
        seen_from_issuer = true;
        let mut unusable = |reason: String| {
            reasons.push(format!("{}: {reason}", candidate.source));
        };
        if crl.is_delta() {
            unusable("delta CRLs are not supported".to_string());
            continue;
        }
        if let Some(oid) = crl.unhandled_critical_extensions().first() {
            unusable(format!("unsupported critical CRL extension {oid}"));
            continue;
        }
        let mask = match scope_covers(crl, cert) {
            Ok(mask) => mask,
            Err(reason) => {
                unusable(reason);
                continue;
            }
        };
        let mut signed = Err(X509Error::malformed("CRL", "no issuer certificate"));
        for issuer in issuers {
            signed = crl.check_issued_by(issuer, algorithms);
            if signed.is_ok() {
                break;
            }
        }
        if let Err(e) = signed {
            unusable(format!("not signed by the issuer: {e}"));
            continue;
        }
        // A listing in an authentic CRL is proof whatever its currency
        // (even dated in the future by a CA clock that runs ahead).
        if let Some(entry) = crl.find_certificate(cert) {
            if entry.reason() == Some(RevocationReason::RemoveFromCrl) {
                unusable("removeFromCRL outside a delta CRL".to_string());
                continue;
            }
            let revocation_time = entry.revocation_date();
            let effective_from = entry
                .invalidity_date()
                .map_or(revocation_time, |d| d.min(revocation_time));
            match entry.reason() {
                Some(reason) if !reason.is_compromise() && effective_from > validation_time => {
                    if revoked_later.is_none() {
                        revoked_later = Some(RevocationStatus::RevokedAfterValidationTime {
                            source: candidate.source.clone(),
                            revocation_time,
                            reason,
                        });
                    }
                    continue;
                }
                reason => {
                    return RevocationStatus::Revoked {
                        source: candidate.source.clone(),
                        revocation_time,
                        reason,
                    };
                }
            }
        }
        // Absence from the CRL establishes Good only under the currency
        // rules.
        if crl.this_update() > now {
            unusable("thisUpdate is in the future".to_string());
            continue;
        }
        let Some(next_update) = crl.next_update() else {
            unusable("the CRL has no nextUpdate".to_string());
            continue;
        };
        if next_update < validation_time {
            unusable("the CRL expired before the validation time".to_string());
            continue;
        }
        if candidate.source == RevocationSource::MessageCrl && next_update < now {
            unusable(
                "the CRL carried in the message is no longer current (its nextUpdate has passed)"
                    .to_string(),
            );
            continue;
        }
        if crl.this_update() > cert.not_after() {
            // Entries may be removed once a certificate expires (RFC 5280
            // section 3.3), so absence proves nothing.
            unusable("issued after the certificate expired".to_string());
            continue;
        }
        if mask == ALL_REASONS {
            if complete.is_none_or(|(c, _)| crl.this_update() > c.crl.this_update()) {
                complete = Some((candidate, next_update));
            }
        } else if mask != 0 {
            covered |= mask;
            partitions.push((candidate, next_update));
        } else {
            unusable("the CRL covers none of the certificate's reasons".to_string());
        }
    }
    if let Some(status) = revoked_later {
        return status;
    }
    if let Some((candidate, next_update)) = complete {
        return RevocationStatus::Good {
            source: candidate.source.clone(),
            this_update: candidate.crl.this_update(),
            next_update: Some(next_update),
        };
    }
    if covered == ALL_REASONS
        && let Some((oldest, _)) = partitions.iter().min_by_key(|(c, _)| c.crl.this_update())
    {
        let next_update = partitions.iter().map(|(_, n)| *n).min();
        return RevocationStatus::Good {
            source: oldest.source.clone(),
            this_update: oldest.crl.this_update(),
            next_update,
        };
    }
    if !partitions.is_empty() {
        reasons.push("the reason-partitioned CRLs do not cover every reason".to_string());
    }
    let reason = if reasons.is_empty() {
        if seen_from_issuer {
            "no usable CRL".to_string()
        } else {
            "no CRL from the issuer".to_string()
        }
    } else {
        reasons.join("; ")
    };
    RevocationStatus::Unavailable { reason }
}
