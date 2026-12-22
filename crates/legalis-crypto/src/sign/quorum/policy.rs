//! Quorum policies and their verification.

use std::collections::BTreeSet;
use std::fmt;
use std::time::SystemTime;

use super::certificate::QuorumCertificate;
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::hash::{Digest, Transcript, frame, validate_domain};
use crate::sign::{PublicKeyId, Signature, Signer, TrustStore};

/// Magic bytes of an encoded [`QuorumPolicy`]: `"LGQP"`.
pub const QUORUM_POLICY_MAGIC: [u8; 4] = *b"LGQP";
/// Format version of quorum policies and certificates.
pub const QUORUM_FORMAT_VERSION: u8 = 1;
/// Most members of one policy (and signatures in one certificate).
pub const MAX_QUORUM_MEMBERS: usize = 255;
/// Transcript domain of [`QuorumPolicy::digest`].
pub const QUORUM_POLICY_DOMAIN: &str = "legalis-crypto/sign/quorum-policy/v1";
/// First framed field of the message a member signs.
pub const QUORUM_SHARE_DOMAIN: &str = "legalis-crypto/sign/quorum-share/v1";

const WHAT: &str = "quorum policy";
const FLAG_ALLOW_CLASSICAL: u8 = 0x01;
const FLAG_IGNORE_INVALID: u8 = 0x02;

/// What verification does with a certificate entry that does not count
/// (not a member, a repeated key, a bad or classical signature, a key the
/// trust store does not admit).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InvalidSignatures {
    /// Any such entry makes [`QuorumPolicy::verify`] fail, even when the
    /// valid signatures reach the threshold. The default: a certificate is
    /// accepted only if every entry in it is sound.
    #[default]
    Reject,
    /// Such entries are reported by [`QuorumVerification::rejected`] and do
    /// not count; the certificate is accepted when the valid signatures
    /// reach the threshold.
    Ignore,
}

/// Why a certificate entry did not count.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RejectionReason {
    /// The signing key is not a member of the policy.
    NotAMember,
    /// The key has already signed in this certificate; it counts once.
    Duplicate,
    /// A classical-only signature (Ed25519) under a policy that does not
    /// allow classical members.
    ClassicalAlgorithm,
    /// The trust store does not know the key.
    KeyNotFound,
    /// The trust store does not admit the key at the verification time
    /// (revoked, not yet valid or expired).
    KeyUnusable,
    /// The signature does not verify over the quorum message.
    InvalidSignature,
}

/// A certificate entry that did not count, with the reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RejectedSignature {
    key_id: PublicKeyId,
    reason: RejectionReason,
}

impl RejectedSignature {
    /// The key the signature names (as claimed by the signature).
    #[must_use]
    pub fn key_id(&self) -> PublicKeyId {
        self.key_id
    }

    /// Why it did not count.
    #[must_use]
    pub fn reason(&self) -> RejectionReason {
        self.reason
    }
}

/// The outcome of [`QuorumPolicy::examine`] / [`QuorumPolicy::verify`].
///
/// From [`QuorumPolicy::examine`] it is a report only: it says who signed
/// and does not by itself mean that the threshold was reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuorumVerification {
    threshold: u16,
    signers: Vec<PublicKeyId>,
    rejected: Vec<RejectedSignature>,
}

impl QuorumVerification {
    /// The distinct members whose signatures verified, in ascending key-id
    /// order.
    #[must_use]
    pub fn signers(&self) -> &[PublicKeyId] {
        &self.signers
    }

    /// The entries that did not count, in certificate order.
    #[must_use]
    pub fn rejected(&self) -> &[RejectedSignature] {
        &self.rejected
    }

    /// `true` when the valid signatures reach the threshold (regardless of
    /// rejected entries; [`QuorumPolicy::verify`] also applies
    /// [`InvalidSignatures`]).
    #[must_use]
    pub fn is_satisfied(&self) -> bool {
        self.signers.len() >= usize::from(self.threshold)
    }
}

/// A k-of-n signing policy over keys in a [`TrustStore`].
///
/// A [`QuorumCertificate`] satisfies the policy when at least `threshold`
/// **distinct** member keys signed the same message under the same context
/// (each key counts once however often it appears). Members sign through
/// [`QuorumPolicy::sign`]; the signed message is framed with the policy
/// digest (see the [module documentation](super)), so a share made for one
/// policy, or an ordinary signature over the same message, never counts for
/// another.
///
/// # Byte layout (version 1)
///
/// | Field | Size |
/// |---|---|
/// | magic `"LGQP"`, version `0x01` | 5 |
/// | name length, name (a domain tag) | 1 + n |
/// | threshold, big-endian | 2 |
/// | flags: `0x01` allow classical, `0x02` ignore invalid entries | 1 |
/// | member count, big-endian | 2 |
/// | member key ids, strictly ascending | 32 each |
///
/// Text form: unpadded base64url. [`QuorumPolicy::digest`] is the SHA-256
/// transcript under [`QUORUM_POLICY_DOMAIN`] of that encoding.
///
/// # Example
///
/// ```
/// use std::time::SystemTime;
/// use legalis_crypto::sign::quorum::{QuorumCertificate, QuorumPolicy};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
///
/// let judges: Vec<SigningKey> = (0..3)
///     .map(|_| SigningKey::generate(SignatureAlgorithm::default()))
///     .collect::<Result<_, _>>()?;
/// let mut trust = TrustStore::new();
/// for j in &judges {
///     trust.insert(j.public_key().clone(), Validity::unbounded())?;
/// }
/// let panel = QuorumPolicy::builder("legalis/court/panel-ruling/v1")
///     .members(judges.iter().map(SigningKey::key_id))
///     .threshold(2)
///     .build()?;
///
/// let ruling = b"case 117: appeal granted";
/// let mut cert = QuorumCertificate::new(&panel);
/// cert.add(panel.sign(&judges[0], "legalis/court/ruling/v1", ruling)?)?;
/// cert.add(panel.sign(&judges[2], "legalis/court/ruling/v1", ruling)?)?;
///
/// let checked = panel.verify(&trust, SystemTime::now(), "legalis/court/ruling/v1", ruling, &cert)?;
/// assert_eq!(checked.signers().len(), 2);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct QuorumPolicy {
    name: String,
    threshold: u16,
    members: BTreeSet<PublicKeyId>,
    invalid: InvalidSignatures,
    allow_classical: bool,
    digest: Digest<32>,
}

/// Builds a [`QuorumPolicy`]; see [`QuorumPolicy::builder`].
#[derive(Debug, Clone)]
#[must_use]
pub struct QuorumPolicyBuilder {
    name: String,
    threshold: u16,
    members: Vec<PublicKeyId>,
    invalid: InvalidSignatures,
    allow_classical: bool,
}

impl QuorumPolicyBuilder {
    /// Adds a member key.
    pub fn member(mut self, id: PublicKeyId) -> Self {
        self.members.push(id);
        self
    }

    /// Adds member keys.
    pub fn members(mut self, ids: impl IntoIterator<Item = PublicKeyId>) -> Self {
        self.members.extend(ids);
        self
    }

    /// Sets the number of distinct members that must sign (1 to the member
    /// count).
    pub fn threshold(mut self, k: u16) -> Self {
        self.threshold = k;
        self
    }

    /// Sets what verification does with entries that do not count
    /// (default [`InvalidSignatures::Reject`]).
    pub fn invalid_signatures(mut self, policy: InvalidSignatures) -> Self {
        self.invalid = policy;
        self
    }

    /// Lets classical-only (Ed25519) signatures count. Off by default: the
    /// default policy accepts only post-quantum or hybrid signatures, so a
    /// future quantum adversary cannot forge a quorum.
    pub fn allow_classical(mut self, allow: bool) -> Self {
        self.allow_classical = allow;
        self
    }

    /// Validates and builds the policy.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid name, a repeated member or
    /// a threshold outside `1..=members`; [`CryptoError::LimitExceeded`]
    /// past [`MAX_QUORUM_MEMBERS`] members.
    pub fn build(self) -> Result<QuorumPolicy> {
        validate_domain(&self.name)?;
        if self.name.len() > usize::from(u8::MAX) {
            return Err(CryptoError::malformed(WHAT, "name longer than 255 bytes"));
        }
        if self.members.len() > MAX_QUORUM_MEMBERS {
            return Err(CryptoError::limit("quorum members"));
        }
        let members: BTreeSet<PublicKeyId> = self.members.iter().copied().collect();
        if members.len() != self.members.len() {
            return Err(CryptoError::malformed(WHAT, "a member is listed twice"));
        }
        QuorumPolicy::assemble(
            self.name,
            self.threshold,
            members,
            self.invalid,
            self.allow_classical,
        )
    }
}

impl QuorumPolicy {
    /// Starts a policy named `name` (a domain tag such as
    /// `legalis/registry/release-board/v1`).
    pub fn builder(name: &str) -> QuorumPolicyBuilder {
        QuorumPolicyBuilder {
            name: name.to_owned(),
            threshold: 0,
            members: Vec::new(),
            invalid: InvalidSignatures::default(),
            allow_classical: false,
        }
    }

    fn assemble(
        name: String,
        threshold: u16,
        members: BTreeSet<PublicKeyId>,
        invalid: InvalidSignatures,
        allow_classical: bool,
    ) -> Result<Self> {
        if threshold == 0 || usize::from(threshold) > members.len() {
            return Err(CryptoError::malformed(
                WHAT,
                "threshold must be between 1 and the number of members",
            ));
        }
        let mut policy = Self {
            name,
            threshold,
            members,
            invalid,
            allow_classical,
            digest: Digest::from_bytes([0; 32]),
        };
        let mut t = Transcript::new(QUORUM_POLICY_DOMAIN)?;
        t.append("policy", &policy.to_bytes());
        policy.digest = t.finalize_sha256()?;
        Ok(policy)
    }

    /// The policy name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The number of distinct members that must sign.
    #[must_use]
    pub fn threshold(&self) -> u16 {
        self.threshold
    }

    /// The member key ids, ascending.
    pub fn members(&self) -> impl Iterator<Item = &PublicKeyId> {
        self.members.iter()
    }

    /// `true` when `id` is a member.
    #[must_use]
    pub fn is_member(&self, id: &PublicKeyId) -> bool {
        self.members.contains(id)
    }

    /// What verification does with entries that do not count.
    #[must_use]
    pub fn invalid_signatures(&self) -> InvalidSignatures {
        self.invalid
    }

    /// `true` when classical-only signatures count.
    #[must_use]
    pub fn allows_classical(&self) -> bool {
        self.allow_classical
    }

    /// The policy digest: what certificates and member signatures name.
    #[must_use]
    pub fn digest(&self) -> Digest<32> {
        self.digest
    }

    /// The message a member actually signs (under the caller's context):
    /// `F(QUORUM_SHARE_DOMAIN) ‖ F(policy digest) ‖ F(message)`.
    pub(crate) fn share_message(&self, message: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(96 + message.len());
        frame(&mut out, QUORUM_SHARE_DOMAIN.as_bytes());
        frame(&mut out, self.digest.as_bytes());
        frame(&mut out, message);
        out
    }

    /// A member's signature over `message` under `context`, for a
    /// [`QuorumCertificate`] of this policy. The signer need not be a
    /// member (verification decides), so that a key can sign before it is
    /// added to a policy.
    ///
    /// # Errors
    ///
    /// The signer's errors.
    pub fn sign(&self, signer: &dyn Signer, context: &str, message: &[u8]) -> Result<Signature> {
        signer.sign(context, &self.share_message(message))
    }

    /// Examines every entry of `certificate` and reports who signed and
    /// which entries do not count, without applying the policy's decision.
    ///
    /// This is **not** a verification: an `Ok` report may be below the
    /// threshold. Use [`QuorumPolicy::verify`] to rely on a certificate, or
    /// check [`QuorumVerification::is_satisfied`] yourself.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the certificate names
    /// another policy. Individual bad entries are not errors here; they are
    /// listed in [`QuorumVerification::rejected`].
    #[must_use = "examine reports who signed; it does not enforce the threshold - call is_satisfied() or use QuorumPolicy::verify"]
    pub fn examine(
        &self,
        trust: &TrustStore,
        at: SystemTime,
        context: &str,
        message: &[u8],
        certificate: &QuorumCertificate,
    ) -> Result<QuorumVerification> {
        if certificate.policy_digest() != self.digest {
            return Err(CryptoError::verification(
                "quorum certificate for another policy",
            ));
        }
        let framed = self.share_message(message);
        let mut signers = BTreeSet::new();
        let mut rejected = Vec::new();
        for sig in certificate.signatures() {
            let key_id = sig.key_id();
            let reason = if !self.members.contains(&key_id) {
                Some(RejectionReason::NotAMember)
            } else if signers.contains(&key_id) {
                Some(RejectionReason::Duplicate)
            } else if !self.allow_classical && !sig.algorithm().is_post_quantum() {
                Some(RejectionReason::ClassicalAlgorithm)
            } else {
                match trust.verify_at(at, context, &framed, sig) {
                    Ok(id) if id == key_id => None,
                    Ok(_) => Some(RejectionReason::InvalidSignature),
                    Err(CryptoError::KeyNotFound { .. }) => Some(RejectionReason::KeyNotFound),
                    Err(CryptoError::KeyUnusable { .. }) => Some(RejectionReason::KeyUnusable),
                    Err(e) if e.is_verification_failure() || e.is_malformed() => {
                        Some(RejectionReason::InvalidSignature)
                    }
                    Err(e) => return Err(e),
                }
            };
            match reason {
                None => {
                    signers.insert(key_id);
                }
                Some(reason) => rejected.push(RejectedSignature { key_id, reason }),
            }
        }
        Ok(QuorumVerification {
            threshold: self.threshold,
            signers: signers.into_iter().collect(),
            rejected,
        })
    }

    /// Verifies `certificate` and returns who signed.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the certificate names
    /// another policy, when fewer than `threshold` distinct members signed
    /// validly, or — under [`InvalidSignatures::Reject`] — when any entry
    /// does not count (use [`QuorumPolicy::examine`] to see which).
    pub fn verify(
        &self,
        trust: &TrustStore,
        at: SystemTime,
        context: &str,
        message: &[u8],
        certificate: &QuorumCertificate,
    ) -> Result<QuorumVerification> {
        let report = self.examine(trust, at, context, message, certificate)?;
        if self.invalid == InvalidSignatures::Reject && !report.rejected.is_empty() {
            return Err(CryptoError::verification(
                "quorum certificate contains a signature that does not count",
            ));
        }
        if !report.is_satisfied() {
            return Err(CryptoError::verification(
                "quorum certificate below the threshold",
            ));
        }
        Ok(report)
    }

    /// The encoded form (see the type documentation).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + self.name.len() + 32 * self.members.len());
        out.extend_from_slice(&QUORUM_POLICY_MAGIC);
        out.push(QUORUM_FORMAT_VERSION);
        // Name length and member count were bounded by the builder/parser.
        out.push(self.name.len() as u8);
        out.extend_from_slice(self.name.as_bytes());
        out.extend_from_slice(&self.threshold.to_be_bytes());
        let mut flags = 0u8;
        if self.allow_classical {
            flags |= FLAG_ALLOW_CLASSICAL;
        }
        if self.invalid == InvalidSignatures::Ignore {
            flags |= FLAG_IGNORE_INVALID;
        }
        out.push(flags);
        out.extend_from_slice(&(self.members.len() as u16).to_be_bytes());
        for m in &self.members {
            out.extend_from_slice(m.as_bytes());
        }
        out
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding (unknown flags, members
    /// not strictly ascending, a bad threshold, trailing bytes);
    /// [`CryptoError::UnsupportedVersion`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&QUORUM_POLICY_MAGIC, QUORUM_FORMAT_VERSION)?;
        let name_len = usize::from(r.u8()?);
        let name = std::str::from_utf8(r.take(name_len)?)
            .map_err(|_| CryptoError::malformed(WHAT, "name is not UTF-8"))?
            .to_owned();
        validate_domain(&name)?;
        let threshold = r.u16()?;
        let flags = r.u8()?;
        if flags & !(FLAG_ALLOW_CLASSICAL | FLAG_IGNORE_INVALID) != 0 {
            return Err(CryptoError::malformed(WHAT, "unknown flags"));
        }
        let count = usize::from(r.u16()?);
        if count > MAX_QUORUM_MEMBERS {
            return Err(CryptoError::malformed(WHAT, "too many members"));
        }
        let mut members = BTreeSet::new();
        let mut last: Option<PublicKeyId> = None;
        for _ in 0..count {
            let id = PublicKeyId::from_bytes(r.array()?);
            if last.is_some_and(|l| id <= l) {
                return Err(CryptoError::malformed(
                    WHAT,
                    "members must be strictly ascending",
                ));
            }
            last = Some(id);
            members.insert(id);
        }
        r.finish()?;
        let invalid = if flags & FLAG_IGNORE_INVALID != 0 {
            InvalidSignatures::Ignore
        } else {
            InvalidSignatures::Reject
        };
        Self::assemble(
            name,
            threshold,
            members,
            invalid,
            flags & FLAG_ALLOW_CLASSICAL != 0,
        )
    }
}

impl fmt::Debug for QuorumPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "QuorumPolicy({}, {} of {}, {:?}, classical {}, digest {})",
            self.name,
            self.threshold,
            self.members.len(),
            self.invalid,
            self.allow_classical,
            self.digest
        )
    }
}

base64url_text_impls!(QuorumPolicy, "a base64url-encoded quorum policy");
