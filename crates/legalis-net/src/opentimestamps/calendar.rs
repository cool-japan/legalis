//! Calendar servers: submitting digests and fetching completed proofs.

use std::sync::Arc;

use tokio::task::JoinSet;

use super::allow::CalendarAllowList;
use super::error::{OtsError, malformed};
use super::file::DetachedTimestamp;
use super::op::Op;
use super::timestamp::Timestamp;
use crate::error::NetError;
use crate::http::{HttpClient, OsRandom, RandomSource, Request};
use crate::redact::redact_url;

/// The public aggregation servers the reference client submits to.
pub const DEFAULT_CALENDARS: [&str; 4] = [
    "https://a.pool.opentimestamps.org",
    "https://b.pool.opentimestamps.org",
    "https://a.pool.eternitywall.com",
    "https://ots.btc.catallaxy.com",
];

/// Largest calendar answer read (10 000 bytes, as in the reference
/// implementation).
pub const MAX_CALENDAR_REPLY: u64 = 10_000;

/// Most documents stamped in one [`CalendarClient::stamp_batch`] call.
pub const MAX_BATCH: usize = 65_536;

/// Length of the random nonce appended to every document digest before
/// submission.
pub const NONCE_LEN: usize = 16;

const ACCEPT: &str = "application/vnd.opentimestamps.v1";

/// The `User-Agent` of every calendar request: neutral, so that public
/// calendars are not told which software (or which version of it) stamps.
/// It replaces the User-Agent of the [`HttpClient`] given to
/// [`CalendarClient::new`].
pub const CALENDAR_USER_AGENT: &str = "opentimestamps";

/// What [`CalendarClient::stamp`] achieved.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StampReport {
    /// Calendars that accepted the commitment (redacted URLs).
    pub accepted: Vec<String>,
    /// One redacted line per calendar that failed.
    pub failures: Vec<String>,
}

/// What [`CalendarClient::upgrade`] achieved.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct UpgradeReport {
    /// Whether the proof gained attestations.
    pub changed: bool,
    /// Whether the proof now has a Bitcoin attestation (still to be
    /// verified with [`super::Verifier`]).
    pub has_bitcoin_attestation: bool,
    /// Calendars that answered "not yet" (HTTP 404).
    pub still_pending: Vec<String>,
    /// Pending attestations naming a calendar outside the allow list; they
    /// were not contacted.
    pub not_allowed: Vec<String>,
    /// One redacted line per calendar request that failed.
    pub failures: Vec<String>,
}

/// A client for OpenTimestamps calendar servers.
///
/// - [`Self::stamp`] / [`Self::stamp_batch`]: append a random 16-byte
///   nonce to each document digest, hash it with SHA-256 (several documents
///   are combined in the reference client's Merkle tree), and `POST` the
///   commitment to every configured calendar concurrently; the answers are
///   merged into the proof. The calendars learn only the commitment, not
///   the document digest.
/// - [`Self::upgrade`]: for every pending attestation whose calendar is on
///   the [`CalendarAllowList`], `GET {calendar}/timestamp/{commitment}` and
///   merge the answer; `404` means "not in a block yet".
///
/// Requests go through the crate's [`HttpClient`] with redirects off and
/// the neutral [`CALENDAR_USER_AGENT`] (not the client's own User-Agent),
/// and every answer is read up to [`MAX_CALENDAR_REPLY`] bytes and parsed
/// strictly. The nonce comes from the injected [`RandomSource`].
///
/// ```no_run
/// # async fn run() -> Result<(), legalis_net::NetError> {
/// use legalis_net::HttpClientOptions;
/// use legalis_net::http::HttpClient;
/// use legalis_net::opentimestamps::{CalendarClient, DetachedTimestamp, FileHashOp};
///
/// let calendars = CalendarClient::new(HttpClient::new(&HttpClientOptions::new())?)?;
/// let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"statute v1");
/// calendars.stamp(&mut proof).await?;
/// std::fs::write("statute.ots", proof.to_bytes()?).map_err(|e| legalis_net::NetError::io("writing", e))?;
/// // Hours later:
/// let report = calendars.upgrade(&mut proof).await?;
/// assert!(report.changed || !report.has_bitcoin_attestation);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct CalendarClient {
    http: HttpClient,
    calendars: Vec<String>,
    allow: CalendarAllowList,
    min_accepted: usize,
    random: Arc<dyn RandomSource>,
}

impl CalendarClient {
    /// A client submitting to [`DEFAULT_CALENDARS`] (at least two must
    /// accept), upgrading from [`CalendarAllowList::default`], with nonces
    /// from the operating system.
    ///
    /// # Errors
    ///
    /// The errors of [`HttpClient::without_redirects`].
    pub fn new(http: HttpClient) -> Result<Self, NetError> {
        Ok(Self {
            http: http.without_redirects()?,
            calendars: DEFAULT_CALENDARS.iter().map(|c| (*c).to_string()).collect(),
            allow: CalendarAllowList::default(),
            min_accepted: 2,
            random: Arc::new(OsRandom),
        })
    }

    /// Submit to these calendars instead (each is also allowed for
    /// upgrades). `min_accepted` is capped at their number.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidUrl`] for a URL that is not usable.
    pub fn calendars<I, S>(mut self, urls: I) -> Result<Self, NetError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut calendars = Vec::new();
        for url in urls {
            let url = url.as_ref().trim_end_matches('/').to_string();
            Request::post(&format!("{url}/digest"))?;
            self.allow = self.allow.allow(&url)?;
            calendars.push(url);
        }
        self.calendars = calendars;
        Ok(self)
    }

    /// The calendars that may be contacted for upgrades.
    pub fn allow_list(mut self, allow: CalendarAllowList) -> Self {
        self.allow = allow;
        self
    }

    /// How many calendars must accept a submission (default 2, at least 1,
    /// capped at the number of calendars).
    pub fn min_accepted(mut self, count: usize) -> Self {
        self.min_accepted = count.max(1);
        self
    }

    /// The source of the nonces.
    pub fn random_source(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// The submission calendars.
    pub fn calendar_urls(&self) -> &[String] {
        &self.calendars
    }

    /// Stamp one proof (normally fresh from
    /// [`DetachedTimestamp::for_document`]).
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without calendars;
    /// [`OtsError::InsufficientCalendars`] when fewer than the required
    /// number accepted; [`OtsError::LimitExceeded`] when the proof with the
    /// answers would exceed the limits of [`Timestamp`] or
    /// [`super::MAX_PROOF_LEN`]; [`NetError::Crypto`] when the random
    /// source fails. On every error the proof is left unchanged.
    ///
    /// A calendar whose answer does not parse, or would take the merged
    /// answers past the limits, counts as failed (listed in
    /// [`StampReport::failures`]); its answer is not used.
    pub async fn stamp(&self, proof: &mut DetachedTimestamp) -> Result<StampReport, NetError> {
        self.stamp_batch(std::slice::from_mut(proof)).await
    }

    /// Stamp several proofs with one submission: their nonce-appended
    /// digests are the leaves of the reference client's Merkle tree, and
    /// the tree's tip is submitted. Each proof receives its own path to the
    /// tip and a copy of the calendars' answers.
    ///
    /// The batch is all or nothing: every proof's new tree is built and
    /// checked before any proof is changed.
    ///
    /// # Errors
    ///
    /// As for [`Self::stamp`] (when any one proof of the batch cannot take
    /// the answers, none is changed), and [`OtsError::LimitExceeded`] above
    /// [`MAX_BATCH`] proofs.
    pub async fn stamp_batch(
        &self,
        proofs: &mut [DetachedTimestamp],
    ) -> Result<StampReport, NetError> {
        if self.calendars.is_empty() {
            return Err(NetError::not_configured("OpenTimestamps calendar"));
        }
        if proofs.is_empty() {
            return Err(NetError::invalid_request("nothing to stamp"));
        }
        if proofs.len() > MAX_BATCH {
            return Err(super::error::limit("documents per batch", MAX_BATCH as u64));
        }
        // Leaves: digest -> append(nonce) -> sha256.
        let mut paths: Vec<Vec<Op>> = Vec::with_capacity(proofs.len());
        let mut level: Vec<(Vec<u8>, Vec<usize>)> = Vec::with_capacity(proofs.len());
        for (index, proof) in proofs.iter().enumerate() {
            let nonce = random_nonce(self.random.as_ref())?;
            let append = Op::append(nonce.to_vec())?;
            let leaf = Op::Sha256.apply(&append.apply(proof.digest())?)?;
            paths.push(vec![append, Op::Sha256]);
            level.push((leaf, vec![index]));
        }
        let tip = merkle_tip(level, &mut paths)?;
        let answers = self.submit_all(&tip).await;
        let mut accepted = Vec::new();
        let mut failures = Vec::new();
        let mut merged = Timestamp::new(tip.clone())?;
        for (calendar, answer) in answers {
            // An answer that would take the merged tree past the limits is
            // that calendar's failure; `merge` leaves `merged` unchanged.
            match answer.and_then(|timestamp| merged.merge(&timestamp)) {
                Ok(()) => accepted.push(calendar),
                Err(error) => failures.push(format!("{calendar}: {error}")),
            }
        }
        let required = self.min_accepted.min(self.calendars.len());
        if accepted.len() < required {
            return Err(OtsError::InsufficientCalendars {
                required,
                succeeded: accepted.len(),
                failures,
            }
            .into());
        }
        // Build every proof's new tree first, and commit only when all of
        // them are within the limits and storable: a batch is all or
        // nothing.
        let mut candidates = Vec::with_capacity(proofs.len());
        for (proof, path) in proofs.iter().zip(&paths) {
            let mut candidate = proof.clone();
            let mut node = candidate.timestamp_mut();
            for op in path {
                node = node.add_op(op.clone())?;
            }
            node.merge(&merged)?;
            candidate.to_bytes()?;
            candidates.push(candidate);
        }
        for (proof, candidate) in proofs.iter_mut().zip(candidates) {
            *proof = candidate;
        }
        Ok(StampReport { accepted, failures })
    }

    async fn submit_all(&self, commitment: &[u8]) -> Vec<(String, Result<Timestamp, NetError>)> {
        let mut tasks = JoinSet::new();
        for (index, calendar) in self.calendars.iter().enumerate() {
            let http = self.http.clone();
            let url = format!("{calendar}/digest");
            let commitment = commitment.to_vec();
            tasks.spawn(async move {
                let result = submit_one(&http, &url, &commitment).await;
                (index, result)
            });
        }
        let mut results: Vec<(usize, Result<Timestamp, NetError>)> = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(result) => results.push(result),
                Err(error) => tracing::warn!(%error, "calendar task failed"),
            }
        }
        results.sort_by_key(|(index, _)| *index);
        results
            .into_iter()
            .filter_map(|(index, result)| {
                self.calendars.get(index).map(|c| (redact_url(c), result))
            })
            .collect()
    }

    /// Ask the calendars of the proof's pending attestations for the
    /// complete proof and merge what they return. One round, no waiting:
    /// call it again later while [`UpgradeReport::has_bitcoin_attestation`]
    /// is `false`.
    ///
    /// # Errors
    ///
    /// [`OtsError::CalendarNotAllowed`] when the proof has pending
    /// attestations but none names an allowed calendar (nothing is sent).
    ///
    /// Everything else is per calendar and listed in
    /// [`UpgradeReport::failures`]: a request that fails, an answer that
    /// does not parse, and an answer that would take the proof past the
    /// limits of [`Timestamp`] or [`super::MAX_PROOF_LEN`]. Such an answer
    /// is not merged; the proof is changed only by answers after which it
    /// is still within the limits, so it can always be stored with
    /// [`DetachedTimestamp::to_bytes`].
    pub async fn upgrade(&self, proof: &mut DetachedTimestamp) -> Result<UpgradeReport, NetError> {
        let pending = proof.timestamp().pending_paths();
        let mut report = UpgradeReport::default();
        let mut tasks = JoinSet::new();
        for (index, (_, commitment, uri)) in pending.iter().enumerate() {
            if !self.allow.allows(uri) {
                report.not_allowed.push(uri.clone());
                continue;
            }
            let http = self.http.clone();
            let url = format!(
                "{}/timestamp/{}",
                uri.trim_end_matches('/'),
                hex::encode(commitment)
            );
            let commitment = commitment.clone();
            tasks.spawn(async move { (index, fetch_one(&http, &url, &commitment).await) });
        }
        if tasks.is_empty() {
            if let Some(uri) = report.not_allowed.first() {
                return Err(OtsError::CalendarNotAllowed { uri: uri.clone() }.into());
            }
            report.has_bitcoin_attestation = proof.timestamp().has_bitcoin_attestation();
            return Ok(report);
        }
        let mut answers = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(answer) => answers.push(answer),
                Err(error) => report
                    .failures
                    .push(format!("calendar task failed: {error}")),
            }
        }
        answers.sort_by_key(|(index, _)| *index);
        for (index, answer) in answers {
            let Some((path, _, uri)) = pending.get(index) else {
                continue;
            };
            match answer {
                Ok(Some(upgraded)) => match merged_into(proof, path, &upgraded) {
                    Ok(candidate) => {
                        let before = proof.timestamp().all_attestations().len();
                        if candidate.timestamp().all_attestations().len() > before {
                            report.changed = true;
                        }
                        *proof = candidate;
                    }
                    Err(error) => report
                        .failures
                        .push(format!("{}: {error}", redact_url(uri))),
                },
                Ok(None) => report.still_pending.push(redact_url(uri)),
                Err(error) => report
                    .failures
                    .push(format!("{}: {error}", redact_url(uri))),
            }
        }
        report.has_bitcoin_attestation = proof.timestamp().has_bitcoin_attestation();
        Ok(report)
    }
}

/// `proof` with `upgraded` merged at the node reached by `path`, if the
/// result is still within the limits and storable; `proof` itself is not
/// touched.
fn merged_into(
    proof: &DetachedTimestamp,
    path: &[Op],
    upgraded: &Timestamp,
) -> Result<DetachedTimestamp, NetError> {
    let mut candidate = proof.clone();
    candidate
        .timestamp_mut()
        .follow_mut(path)
        .ok_or_else(|| malformed("pending attestation path vanished"))?
        .merge(upgraded)?;
    candidate.to_bytes()?;
    Ok(candidate)
}

async fn submit_one(
    http: &HttpClient,
    url: &str,
    commitment: &[u8],
) -> Result<Timestamp, NetError> {
    let request = Request::post(url)?
        .header("accept", ACCEPT)?
        .header("user-agent", CALENDAR_USER_AGENT)?
        .body(commitment.to_vec(), "application/x-www-form-urlencoded")?
        // Submitting the same commitment twice is harmless.
        .idempotent(true)
        .max_response_bytes(MAX_CALENDAR_REPLY);
    let response = http.send(request).await?;
    Timestamp::parse(response.body(), commitment)
}

async fn fetch_one(
    http: &HttpClient,
    url: &str,
    commitment: &[u8],
) -> Result<Option<Timestamp>, NetError> {
    let request = Request::get(url)?
        .header("accept", ACCEPT)?
        .header("user-agent", CALENDAR_USER_AGENT)?
        .max_response_bytes(MAX_CALENDAR_REPLY);
    let response = http.send_any_status(request).await?;
    match response.status() {
        200 => Timestamp::parse(response.body(), commitment).map(Some),
        404 => Ok(None),
        _ => Err(response
            .error_for_status()
            .err()
            .unwrap_or_else(|| NetError::protocol("unexpected calendar status"))),
    }
}

fn random_nonce(random: &dyn RandomSource) -> Result<[u8; NONCE_LEN], NetError> {
    let mut nonce = [0u8; NONCE_LEN];
    for chunk in nonce.chunks_mut(8) {
        let value = random.next_u64().ok_or_else(|| NetError::Crypto {
            reason: "random source failed".to_string(),
        })?;
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    Ok(nonce)
}

/// The reference client's Merkle tree (`make_merkle_tree` with
/// `cat_sha256`): pair neighbours left to right, carry an odd one to the
/// next level. Extends each leaf's path and returns the tip.
fn merkle_tip(
    mut level: Vec<(Vec<u8>, Vec<usize>)>,
    paths: &mut [Vec<Op>],
) -> Result<Vec<u8>, NetError> {
    loop {
        if level.len() == 1
            && let Some((tip, _)) = level.pop()
        {
            return Ok(tip);
        }
        if level.is_empty() {
            return Err(NetError::invalid_request("nothing to stamp"));
        }
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut items = level.into_iter();
        while let Some((left, left_leaves)) = items.next() {
            let Some((right, right_leaves)) = items.next() else {
                next.push((left, left_leaves));
                break;
            };
            let append = Op::append(right.clone())?;
            let prepend = Op::prepend(left.clone())?;
            let parent = Op::Sha256.apply(&append.apply(&left)?)?;
            for leaf in &left_leaves {
                if let Some(path) = paths.get_mut(*leaf) {
                    path.extend([append.clone(), Op::Sha256]);
                }
            }
            for leaf in &right_leaves {
                if let Some(path) = paths.get_mut(*leaf) {
                    path.extend([prepend.clone(), Op::Sha256]);
                }
            }
            next.push((parent, [left_leaves, right_leaves].concat()));
        }
        level = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merkle_paths_reach_the_tip() -> Result<(), NetError> {
        for count in 1..=9usize {
            let leaves: Vec<Vec<u8>> = (0..count).map(|i| vec![i as u8; 32]).collect();
            let mut paths = vec![Vec::new(); count];
            let level = leaves
                .iter()
                .enumerate()
                .map(|(i, l)| (l.clone(), vec![i]))
                .collect();
            let tip = merkle_tip(level, &mut paths)?;
            for (leaf, path) in leaves.iter().zip(&paths) {
                let mut msg = leaf.clone();
                for op in path {
                    msg = op.apply(&msg)?;
                }
                assert_eq!(msg, tip, "{count} leaves");
            }
        }
        Ok(())
    }
}
