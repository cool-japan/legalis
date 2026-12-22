//! Certification path building and validation (RFC 5280 section 6) at a
//! caller-chosen time, with revocation from CRLs.

mod checks;
mod name_constraints;
mod policy_tree;

use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use crate::asn1::Oid;
use crate::error::NetError;
use crate::http::{Clock, SystemClock};

use super::certificate::Certificate;
use super::crl::Crl;
use super::error::{PathCheck, PathError, X509Error};
use super::policy::{RevocationPolicy, ValidationPolicy};
use super::revocation::{
    CrlCandidate, CrlFetch, CrlFetcher, FetchCache, RevocationSource, RevocationStatus, evaluate,
};

/// Most valid candidate paths kept for the revocation stage.
const MAX_VALID_CANDIDATES: usize = 4;
/// Most certificates in the search pool.
const MAX_POOL: usize = 256;

/// A path that passed validation.
#[derive(Debug, Clone)]
pub struct ValidatedPath {
    certificates: Vec<Certificate>,
    anchor: Certificate,
    revocation: Vec<RevocationStatus>,
    policies: Option<Vec<String>>,
    validation_time: SystemTime,
    fetches: Vec<CrlFetch>,
}

impl ValidatedPath {
    /// The certificates from the end entity (index 0) towards the trust
    /// anchor, not including the anchor. Empty when the end entity is
    /// itself a trust anchor.
    pub fn certificates(&self) -> &[Certificate] {
        &self.certificates
    }

    /// The end-entity certificate.
    pub fn end_entity(&self) -> &Certificate {
        self.certificates.first().unwrap_or(&self.anchor)
    }

    /// The trust anchor the path ends in.
    pub fn trust_anchor(&self) -> &Certificate {
        &self.anchor
    }

    /// The revocation status of each certificate of
    /// [`ValidatedPath::certificates`], in the same order. The trust
    /// anchor is never checked.
    pub fn revocation(&self) -> &[RevocationStatus] {
        &self.revocation
    }

    /// The certificate policies (dotted OIDs) the path is valid for;
    /// `None` when policy processing ended without a policy (allowed
    /// unless an explicit policy is required). `2.5.29.32.0` stands for
    /// any policy.
    pub fn valid_policies(&self) -> Option<&[String]> {
        self.policies.as_deref()
    }

    /// The time the path was validated at.
    pub fn validation_time(&self) -> SystemTime {
        self.validation_time
    }

    /// The CRL downloads made.
    pub fn crl_fetches(&self) -> &[CrlFetch] {
        &self.fetches
    }
}

/// Builder for [`PathValidator`].
#[derive(Debug, Clone)]
pub struct PathValidatorBuilder {
    anchors: Vec<Certificate>,
    intermediates: Vec<Certificate>,
    crls: Vec<Crl>,
    fetcher: Option<CrlFetcher>,
    clock: Arc<dyn Clock>,
}

impl PathValidatorBuilder {
    /// Trust `anchor`. Only its name and key are used: its validity
    /// period, constraints and revocation are not checked (RFC 5280
    /// section 6.1.1 (d)).
    #[must_use]
    pub fn trust_anchor(mut self, anchor: Certificate) -> Self {
        self.anchors.push(anchor);
        self
    }

    /// Trust every certificate of `anchors`.
    #[must_use]
    pub fn trust_anchors(mut self, anchors: impl IntoIterator<Item = Certificate>) -> Self {
        self.anchors.extend(anchors);
        self
    }

    /// Trust every certificate of a PEM text.
    ///
    /// # Errors
    ///
    /// As [`Certificate::chain_from_pem`].
    pub fn trust_anchors_pem(mut self, pem: &[u8]) -> Result<Self, NetError> {
        self.anchors.extend(Certificate::chain_from_pem(pem)?);
        Ok(self)
    }

    /// An intermediate CA certificate available for building paths (not
    /// trusted by itself).
    #[must_use]
    pub fn intermediate(mut self, certificate: Certificate) -> Self {
        self.intermediates.push(certificate);
        self
    }

    /// Several intermediate CA certificates.
    #[must_use]
    pub fn intermediates(mut self, certificates: impl IntoIterator<Item = Certificate>) -> Self {
        self.intermediates.extend(certificates);
        self
    }

    /// A CRL to use for revocation checking.
    #[must_use]
    pub fn crl(mut self, crl: Crl) -> Self {
        self.crls.push(crl);
        self
    }

    /// Several CRLs.
    #[must_use]
    pub fn crls(mut self, crls: impl IntoIterator<Item = Crl>) -> Self {
        self.crls.extend(crls);
        self
    }

    /// Fetch CRLs from the certificates' distribution points unless a
    /// supplied CRL already revokes the certificate or proves it good and
    /// is still current at the clock time (only in
    /// [`PathValidator::validate`], never in
    /// [`PathValidator::validate_offline`]). Off by default.
    #[must_use]
    pub fn crl_fetcher(mut self, fetcher: CrlFetcher) -> Self {
        self.fetcher = Some(fetcher);
        self
    }

    /// The clock used to refuse CRLs issued in the future, to decide
    /// whether a CRL is still current (for fetching, and for CRLs carried
    /// in a message) (default: system time).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Build the validator.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a trust anchor.
    pub fn build(self) -> Result<PathValidator, NetError> {
        if self.anchors.is_empty() {
            return Err(NetError::not_configured("x509 trust anchors"));
        }
        Ok(PathValidator {
            inner: Arc::new(self),
        })
    }
}

/// Builds and validates certification paths from an end-entity
/// certificate to caller-configured trust anchors.
///
/// Path building searches depth first over the configured intermediates
/// and those passed per call (for example the certificates carried in a
/// CMS message), preferring issuers whose subject key identifier matches
/// the authority key identifier. It follows only cryptographically linked
/// edges: a candidate issuer must carry the right name, be a CA allowed to
/// sign certificates, and its key must verify the signature of the
/// certificate below it; each edge is checked once per validation. The
/// search is bounded by [`ValidationPolicy::max_intermediates`] and by the
/// work budget [`ValidationPolicy::max_candidates`], which every anchor
/// check, signature verification and step down the path is charged to, so
/// a message that carries many certificates with one name (each
/// cross-certifying the others) ends in [`PathCheck::WorkLimit`] after a
/// bounded amount of work instead of a search through every ordering. Every candidate path is checked
/// with the full RFC 5280 section 6.1 algorithm (signatures, validity at
/// the validation time, name chaining, basic constraints and path
/// length, key usage, name constraints, certificate policies, unknown
/// critical extensions) plus the caller's purpose and algorithm policy;
/// then the revocation policy is applied. A failure names the check and
/// the certificate.
///
/// ```
/// use std::time::SystemTime;
/// use legalis_net::x509::{Certificate, PathValidator, Purpose, RevocationPolicy, ValidationPolicy};
///
/// # let pki = legalis_net::test_util::TestPki::generate()?;
/// let anchor = Certificate::from_pem(pki.ca_pem().as_bytes())?;
/// let validator = PathValidator::builder().trust_anchor(anchor.clone()).build()?;
/// let policy = ValidationPolicy::builder(Purpose::any())
///     .revocation(RevocationPolicy::None)
///     .build()?;
/// // The anchor itself, trusted directly.
/// let path = validator.validate_offline(&anchor, &[], SystemTime::now(), &policy)?;
/// assert!(path.certificates().is_empty());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone)]
pub struct PathValidator {
    inner: Arc<PathValidatorBuilder>,
}

/// The outcome of the structural search.
struct Search {
    valid: Vec<(Vec<Certificate>, Certificate, checks::ValidPolicies)>,
    first_error: Option<PathError>,
    no_issuer: Option<PathError>,
    budget_left: usize,
    work_limit_hit: bool,
}

/// The certificates a node of the search may be issued by, computed once
/// per node and search.
#[derive(Clone)]
struct Links {
    /// Pool indices of the certificates that issued the node.
    issuers: Vec<usize>,
    /// Why the first refused candidate was refused, and whether the
    /// failure is about the candidate (one position above the node) rather
    /// than the node; the position is filled in where the node is met.
    rejection: Option<(PathError, bool)>,
}

impl Links {
    /// The refusal as an error for the node at `position` of the current
    /// path.
    fn rejection_at(&self, position: usize) -> Option<PathError> {
        self.rejection.as_ref().map(|(error, about_issuer)| {
            let index = if *about_issuer {
                position + 1
            } else {
                position
            };
            PathError::new(error.check(), index, error.subject(), error.detail())
        })
    }
}

/// The search pool and its memoised issuer edges: node `pool.len()` is the
/// end entity, every other node a pool certificate.
struct Graph<'a> {
    pool: &'a [Certificate],
    links: Vec<Option<Links>>,
}

fn same_key(a: &Certificate, b: &Certificate) -> bool {
    a.subject().matches(b.subject()) && a.public_key().as_der() == b.public_key().as_der()
}

/// Order issuer candidates: matching key identifiers first.
fn key_id_rank(child: &Certificate, candidate: &Certificate) -> u8 {
    let aki = child
        .authority_key_identifier()
        .and_then(|a| a.key_identifier());
    match (aki, candidate.subject_key_identifier()) {
        (Some(a), Some(s)) if a == s => 0,
        (Some(_), Some(_)) => 2,
        _ => 1,
    }
}

impl PathValidator {
    /// Start configuring a validator.
    pub fn builder() -> PathValidatorBuilder {
        PathValidatorBuilder {
            anchors: Vec::new(),
            intermediates: Vec::new(),
            crls: Vec::new(),
            fetcher: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// The configured trust anchors.
    pub fn trust_anchors(&self) -> &[Certificate] {
        &self.inner.anchors
    }

    /// The configured intermediates and anchors, for finding signer
    /// certificates.
    pub(crate) fn known_certificates(&self) -> impl Iterator<Item = &Certificate> {
        self.inner.intermediates.iter().chain(&self.inner.anchors)
    }

    /// Validate `end_entity` at `time` under `policy`, with
    /// `certificates` as additional untrusted intermediates. CRLs are
    /// fetched when a fetcher is configured and the policy checks
    /// revocation.
    ///
    /// # Errors
    ///
    /// [`X509Error::Path`] naming the failed check and certificate.
    pub async fn validate(
        &self,
        end_entity: &Certificate,
        certificates: &[Certificate],
        time: SystemTime,
        policy: &ValidationPolicy,
    ) -> Result<ValidatedPath, NetError> {
        Ok(self
            .validate_inner(end_entity, certificates, &[], time, policy, true)
            .await?)
    }

    /// Like [`PathValidator::validate`] without any network access: only
    /// the supplied CRLs are used.
    ///
    /// # Errors
    ///
    /// As [`PathValidator::validate`].
    pub fn validate_offline(
        &self,
        end_entity: &Certificate,
        certificates: &[Certificate],
        time: SystemTime,
        policy: &ValidationPolicy,
    ) -> Result<ValidatedPath, NetError> {
        Ok(self.validate_sync(end_entity, certificates, &[], time, policy)?)
    }

    pub(crate) fn validate_sync(
        &self,
        end_entity: &Certificate,
        certificates: &[Certificate],
        crls: &[Crl],
        time: SystemTime,
        policy: &ValidationPolicy,
    ) -> Result<ValidatedPath, X509Error> {
        let search = self.search(end_entity, certificates, time, policy)?;
        let mut cache = FetchCache::default();
        self.finish(search, crls, &mut cache, time, policy)
    }

    pub(crate) async fn validate_inner(
        &self,
        end_entity: &Certificate,
        certificates: &[Certificate],
        crls: &[Crl],
        time: SystemTime,
        policy: &ValidationPolicy,
        fetch: bool,
    ) -> Result<ValidatedPath, X509Error> {
        let search = self.search(end_entity, certificates, time, policy)?;
        let mut cache = FetchCache::default();
        if let (true, Some(fetcher), false) = (
            fetch,
            self.inner.fetcher.as_ref(),
            policy.revocation() == RevocationPolicy::None,
        ) {
            let now = self.inner.clock.wall_time();
            for (path, anchor, _) in &search.valid {
                for (k, cert) in path.iter().enumerate() {
                    let issuers = crl_issuers(path, k, anchor);
                    let candidates = self.candidates(crls, &cache);
                    let status =
                        evaluate(cert, &issuers, &candidates, time, now, policy.algorithms());
                    if !needs_fetch(&status, now) {
                        continue;
                    }
                    for url in fetcher.urls_for(cert) {
                        if cache.by_url.contains_key(&url) {
                            continue;
                        }
                        let result = fetcher.fetch(&url).await;
                        cache.records.push(CrlFetch::new(
                            url.clone(),
                            result
                                .as_ref()
                                .map(|c| c.as_der().len())
                                .map_err(Clone::clone),
                        ));
                        cache.by_url.insert(url, result.ok());
                    }
                }
            }
        }
        self.finish(search, crls, &mut cache, time, policy)
    }

    /// The CRLs to evaluate: the validator's own (supplied by the caller),
    /// `message_crls` (carried in the message being verified) and the
    /// fetched ones, each labelled with its origin.
    fn candidates(&self, message_crls: &[Crl], cache: &FetchCache) -> Vec<CrlCandidate> {
        self.inner
            .crls
            .iter()
            .map(|crl| CrlCandidate {
                crl: crl.clone(),
                source: RevocationSource::ProvidedCrl,
            })
            .chain(message_crls.iter().map(|crl| CrlCandidate {
                crl: crl.clone(),
                source: RevocationSource::MessageCrl,
            }))
            .chain(cache.by_url.iter().filter_map(|(url, crl)| {
                crl.as_ref().map(|crl| CrlCandidate {
                    crl: crl.clone(),
                    source: RevocationSource::FetchedCrl { url: url.clone() },
                })
            }))
            .collect()
    }

    /// Apply the revocation policy to the structurally valid paths.
    fn finish(
        &self,
        search: Search,
        crls: &[Crl],
        cache: &mut FetchCache,
        time: SystemTime,
        policy: &ValidationPolicy,
    ) -> Result<ValidatedPath, X509Error> {
        let now = self.inner.clock.wall_time();
        let candidates = self.candidates(crls, cache);
        let mut first_error = None;
        for (path, anchor, policies) in search.valid {
            let mut statuses = Vec::with_capacity(path.len());
            let mut failure = None;
            for (k, cert) in path.iter().enumerate() {
                let issuers = crl_issuers(&path, k, &anchor);
                let status = match policy.revocation() {
                    RevocationPolicy::None => RevocationStatus::NotChecked,
                    _ => evaluate(cert, &issuers, &candidates, time, now, policy.algorithms()),
                };
                let subject = cert.subject().to_string();
                if status.is_revoked() {
                    failure = Some(PathError::new(
                        PathCheck::Revoked,
                        k,
                        subject,
                        format!("{status:?}"),
                    ));
                    break;
                }
                if policy.revocation() == RevocationPolicy::Required && !status.is_established() {
                    let detail = match &status {
                        RevocationStatus::Unavailable { reason } => reason.clone(),
                        other => format!("{other:?}"),
                    };
                    failure = Some(PathError::new(
                        PathCheck::RevocationUnavailable,
                        k,
                        subject,
                        detail,
                    ));
                    break;
                }
                statuses.push(status);
            }
            match failure {
                Some(error) => {
                    first_error.get_or_insert(error);
                }
                None => {
                    return Ok(ValidatedPath {
                        certificates: path,
                        anchor,
                        revocation: statuses,
                        policies: policies.map(|set| {
                            set.iter()
                                .map(|oid| Oid::from_content(oid).to_string())
                                .collect()
                        }),
                        validation_time: time,
                        fetches: std::mem::take(&mut cache.records),
                    });
                }
            }
        }
        let error = first_error
            .or(search.first_error)
            .or(search.no_issuer)
            .unwrap_or_else(|| {
                PathError::new(
                    PathCheck::NoTrustedIssuer,
                    0,
                    String::new(),
                    "no path to a trust anchor",
                )
            });
        Err(X509Error::Path(error))
    }

    fn search(
        &self,
        end_entity: &Certificate,
        certificates: &[Certificate],
        time: SystemTime,
        policy: &ValidationPolicy,
    ) -> Result<Search, X509Error> {
        let mut search = Search {
            valid: Vec::new(),
            first_error: None,
            no_issuer: None,
            budget_left: policy.max_candidates(),
            work_limit_hit: false,
        };
        // The end entity trusted directly.
        if self
            .inner
            .anchors
            .iter()
            .any(|a| a.as_der() == end_entity.as_der())
        {
            match checks::check_trusted_end_entity(end_entity, time, policy) {
                Ok(()) => {
                    search.valid.push((Vec::new(), end_entity.clone(), None));
                    return Ok(search);
                }
                Err(e) => search.first_error = Some(e),
            }
        }
        let mut pool: Vec<Certificate> = Vec::new();
        for cert in self.inner.intermediates.iter().chain(certificates) {
            if pool.len() >= MAX_POOL {
                return Err(X509Error::TooLarge {
                    what: "intermediate certificates",
                    limit: MAX_POOL,
                });
            }
            let is_anchor = self
                .inner
                .anchors
                .iter()
                .any(|a| a.as_der() == cert.as_der());
            if !is_anchor
                && cert.as_der() != end_entity.as_der()
                && !pool.iter().any(|p| p.as_der() == cert.as_der())
            {
                pool.push(cert.clone());
            }
        }
        let mut chain = vec![end_entity.clone()];
        let mut graph = Graph {
            links: vec![None; pool.len() + 1],
            pool: &pool,
        };
        let mut ids = vec![pool.len()];
        self.dfs(&mut chain, &mut ids, &mut graph, time, policy, &mut search);
        if search.work_limit_hit && search.valid.is_empty() && search.first_error.is_none() {
            search.first_error = Some(PathError::new(
                PathCheck::WorkLimit,
                0,
                end_entity.subject().to_string(),
                format!(
                    "the path search took more than {} steps",
                    policy.max_candidates()
                ),
            ));
        }
        Ok(search)
    }

    /// Charge one step of search work; `false` (and the work limit
    /// recorded) when the budget is spent.
    fn charge(search: &mut Search) -> bool {
        if search.budget_left == 0 {
            search.work_limit_hit = true;
            return false;
        }
        search.budget_left -= 1;
        true
    }

    /// The pool certificates that issued node `id` (`top`, at position
    /// `position` of the path): name match, a CA allowed to sign
    /// certificates, and a signature on `top` that verifies under the
    /// candidate's key. Computed once per node and search, so no edge is
    /// ever checked twice; each signature verification is charged to the
    /// search budget. `None` when the budget ran out (nothing cached).
    fn links(
        &self,
        id: usize,
        top: &Certificate,
        position: usize,
        graph: &mut Graph<'_>,
        policy: &ValidationPolicy,
        search: &mut Search,
    ) -> Option<Links> {
        if let Some(Some(links)) = graph.links.get(id) {
            return Some(links.clone());
        }
        let mut candidates: Vec<usize> = (0..graph.pool.len())
            .filter(|&c| graph.pool[c].subject().matches(top.issuer()))
            .collect();
        candidates.sort_by_key(|&c| key_id_rank(top, &graph.pool[c]));
        let mut links = Links {
            issuers: Vec::new(),
            rejection: None,
        };
        for c in candidates {
            let issuer = &graph.pool[c];
            if let Err(e) = checks::check_issuer_is_ca(issuer, position + 1) {
                links.rejection.get_or_insert((e, true));
                continue;
            }
            if !Self::charge(search) {
                return None;
            }
            match checks::check_signed_by(top, position, issuer, policy) {
                Ok(()) => links.issuers.push(c),
                Err(e) => {
                    links.rejection.get_or_insert((e, false));
                }
            }
        }
        if let Some(slot) = graph.links.get_mut(id) {
            *slot = Some(links.clone());
        }
        Some(links)
    }

    fn dfs(
        &self,
        chain: &mut Vec<Certificate>,
        ids: &mut Vec<usize>,
        graph: &mut Graph<'_>,
        time: SystemTime,
        policy: &ValidationPolicy,
        search: &mut Search,
    ) {
        let (Some(top), Some(&id)) = (chain.last().cloned(), ids.last()) else {
            return;
        };
        let position = chain.len() - 1;
        let mut anchors: Vec<&Certificate> = self
            .inner
            .anchors
            .iter()
            .filter(|a| a.subject().matches(top.issuer()))
            .collect();
        anchors.sort_by_key(|a| key_id_rank(&top, a));
        for anchor in anchors {
            if search.valid.len() >= MAX_VALID_CANDIDATES {
                return;
            }
            if !Self::charge(search) {
                return;
            }
            match checks::check_path(chain, anchor, time, policy) {
                Ok(policies) => search.valid.push((chain.clone(), anchor.clone(), policies)),
                Err(error) => {
                    search.first_error.get_or_insert(error);
                }
            }
        }
        let named = graph
            .pool
            .iter()
            .filter(|c| c.subject().matches(top.issuer()))
            .filter(|c| !chain.iter().any(|in_chain| same_key(in_chain, c)))
            .count();
        if named == 0 {
            Self::record_no_issuer(search, position, &top);
            return;
        }
        if chain.len() > policy.max_intermediates() {
            search.first_error.get_or_insert(PathError::new(
                PathCheck::PathTooLong,
                position,
                top.subject().to_string(),
                format!(
                    "a path would hold more than {} intermediate certificates",
                    policy.max_intermediates()
                ),
            ));
            return;
        }
        let Some(links) = self.links(id, &top, position, graph, policy, search) else {
            return;
        };
        if links.issuers.is_empty() {
            // Every certificate with the issuer's name was refused as an
            // issuer: report why (a wrong key, not a CA, ...).
            match links.rejection_at(position) {
                Some(error) => {
                    search.first_error.get_or_insert(error);
                }
                None => Self::record_no_issuer(search, position, &top),
            }
            return;
        }
        let mut descended = false;
        for next in links.issuers {
            let Some(issuer) = graph.pool.get(next) else {
                continue;
            };
            if chain.iter().any(|in_chain| same_key(in_chain, issuer)) {
                continue;
            }
            if search.valid.len() >= MAX_VALID_CANDIDATES || search.work_limit_hit {
                return;
            }
            if !Self::charge(search) {
                return;
            }
            descended = true;
            chain.push(issuer.clone());
            ids.push(next);
            self.dfs(chain, ids, graph, time, policy, search);
            ids.pop();
            chain.pop();
        }
        if !descended {
            // Only issuers already in the path (a loop).
            Self::record_no_issuer(search, position, &top);
        }
    }

    /// Remember the deepest certificate for which no issuer was found.
    fn record_no_issuer(search: &mut Search, position: usize, top: &Certificate) {
        if search
            .no_issuer
            .as_ref()
            .is_none_or(|e| position > e.index())
        {
            search.no_issuer = Some(PathError::new(
                PathCheck::NoTrustedIssuer,
                position,
                top.subject().to_string(),
                format!(
                    "no trust anchor or intermediate certificate for issuer {}",
                    top.issuer()
                ),
            ));
        }
    }
}

impl fmt::Display for ValidatedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for cert in &self.certificates {
            write!(f, "{} <- ", cert.subject())?;
        }
        write!(f, "{} (trust anchor)", self.anchor.subject())
    }
}

/// Whether the distribution points must be fetched for a certificate
/// whose status from the CRLs at hand is `status`: always, unless it is
/// already revoked, or good by a CRL the caller supplied (or fetched)
/// that is still current at the clock time `now`. A CRL that was current
/// only at a past validation time, and any CRL carried in the message,
/// never stop the fetch of a fresher one.
fn needs_fetch(status: &RevocationStatus, now: SystemTime) -> bool {
    match status {
        RevocationStatus::Revoked { .. } => false,
        RevocationStatus::Good {
            source,
            next_update,
            ..
        } => *source == RevocationSource::MessageCrl || next_update.is_none_or(|next| next < now),
        _ => true,
    }
}

/// The certificates whose keys may sign CRLs about `path[k]`: its issuer,
/// then the other certificates of the path (and the anchor) with the
/// issuer's name, nearest first.
fn crl_issuers<'a>(
    path: &'a [Certificate],
    k: usize,
    anchor: &'a Certificate,
) -> Vec<&'a Certificate> {
    let rest = path.get(k + 1..).unwrap_or_default();
    let mut above = rest.iter().chain(std::iter::once(anchor));
    let Some(issuer) = above.next() else {
        return Vec::new();
    };
    let mut out = vec![issuer];
    out.extend(above.filter(|c| c.subject().matches(issuer.subject())));
    out
}
