//! What a certification path must satisfy: the purpose of the end-entity
//! certificate, the algorithm policy, the revocation policy, certificate
//! policies, and the search limits.

use std::collections::BTreeSet;

use crate::asn1::Oid;
use crate::error::NetError;

use super::algorithm::AlgorithmPolicy;
use super::extensions::{KeyPurpose, KeyUsageBit};

/// Default maximum number of intermediate CA certificates in a path.
pub const DEFAULT_MAX_INTERMEDIATES: usize = 8;
/// Default path-search work budget of one validation (see
/// [`ValidationPolicy::max_candidates`]).
pub const DEFAULT_MAX_CANDIDATES: usize = 64;

/// The purpose the end-entity certificate must be fit for.
///
/// A purpose names an extended key usage (or none) and the `keyUsage` bits
/// of which the end-entity certificate must assert at least one when it
/// carries a `keyUsage` extension. By default the extended key usage must
/// be present and contain the purpose; [`Purpose::allow_absent_eku`]
/// accepts certificates without the extension, and
/// [`Purpose::allow_any_eku`] accepts `anyExtendedKeyUsage`.
///
/// CA certificates that carry an extended key usage must include the
/// purpose too (or `anyExtendedKeyUsage`), the common "EKU chaining" rule;
/// [`Purpose::ignore_ca_eku`] turns that off.
///
/// ```
/// use legalis_net::x509::{KeyPurpose, Purpose};
///
/// let signing = Purpose::document_signing();
/// assert_eq!(signing.extended_key_usage(), Some(&KeyPurpose::DocumentSigning));
/// let any = Purpose::any();
/// assert_eq!(any.extended_key_usage(), None);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Purpose {
    eku: Option<KeyPurpose>,
    key_usage: Vec<KeyUsageBit>,
    allow_absent_eku: bool,
    allow_any_eku: bool,
    exclusive_critical_eku: bool,
    ca_eku: bool,
    require_key_usage: bool,
}

impl Purpose {
    fn with(eku: Option<KeyPurpose>, key_usage: &[KeyUsageBit]) -> Self {
        Self {
            eku,
            key_usage: key_usage.to_vec(),
            allow_absent_eku: false,
            allow_any_eku: false,
            exclusive_critical_eku: false,
            ca_eku: true,
            require_key_usage: false,
        }
    }

    const SIGNING: [KeyUsageBit; 2] = [
        KeyUsageBit::DigitalSignature,
        KeyUsageBit::ContentCommitment,
    ];

    /// No purpose check at all: any extended key usage, any key usage.
    /// Only for callers that check the purpose themselves.
    pub fn any() -> Self {
        let mut purpose = Self::with(None, &[]);
        purpose.allow_absent_eku = true;
        purpose.ca_eku = false;
        purpose
    }

    /// Signatures on documents: `id-kp-documentSigning` (RFC 9336) and
    /// `digitalSignature` or `nonRepudiation`.
    pub fn document_signing() -> Self {
        Self::with(Some(KeyPurpose::DocumentSigning), &Self::SIGNING)
    }

    /// Signatures whose key usage asserts `nonRepudiation` /
    /// `contentCommitment` and that carry no extended key usage or any
    /// (the profile of many qualified and national electronic-signature
    /// certificates). The `keyUsage` extension must be present.
    pub fn content_commitment() -> Self {
        let mut purpose = Self::with(None, &[KeyUsageBit::ContentCommitment]);
        purpose.allow_absent_eku = true;
        purpose.require_key_usage = true;
        purpose
    }

    /// RFC 3161 time stamping: a critical extended key usage containing
    /// only `id-kp-timeStamping` (RFC 3161 section 2.3).
    pub fn time_stamping() -> Self {
        let mut purpose = Self::with(Some(KeyPurpose::TimeStamping), &Self::SIGNING);
        purpose.exclusive_critical_eku = true;
        purpose
    }

    /// Code signing (`id-kp-codeSigning`, `digitalSignature`).
    pub fn code_signing() -> Self {
        Self::with(
            Some(KeyPurpose::CodeSigning),
            &[KeyUsageBit::DigitalSignature],
        )
    }

    /// S/MIME (`id-kp-emailProtection`).
    pub fn email_protection() -> Self {
        Self::with(
            Some(KeyPurpose::EmailProtection),
            &[
                KeyUsageBit::DigitalSignature,
                KeyUsageBit::ContentCommitment,
                KeyUsageBit::KeyEncipherment,
                KeyUsageBit::KeyAgreement,
            ],
        )
    }

    /// TLS client authentication (`id-kp-clientAuth`).
    pub fn client_auth() -> Self {
        Self::with(
            Some(KeyPurpose::ClientAuth),
            &[KeyUsageBit::DigitalSignature, KeyUsageBit::KeyAgreement],
        )
    }

    /// TLS server authentication (`id-kp-serverAuth`).
    pub fn server_auth() -> Self {
        Self::with(
            Some(KeyPurpose::ServerAuth),
            &[
                KeyUsageBit::DigitalSignature,
                KeyUsageBit::KeyEncipherment,
                KeyUsageBit::KeyAgreement,
            ],
        )
    }

    /// OCSP response signing (`id-kp-OCSPSigning`).
    pub fn ocsp_signing() -> Self {
        Self::with(
            Some(KeyPurpose::OcspSigning),
            &[
                KeyUsageBit::DigitalSignature,
                KeyUsageBit::ContentCommitment,
            ],
        )
    }

    /// Any other extended key usage, with `digitalSignature` or
    /// `nonRepudiation`.
    pub fn for_key_purpose(purpose: KeyPurpose) -> Self {
        Self::with(Some(purpose), &Self::SIGNING)
    }

    /// Accept end-entity certificates without an extended key usage.
    #[must_use]
    pub fn allow_absent_eku(mut self) -> Self {
        self.allow_absent_eku = true;
        self
    }

    /// Accept `anyExtendedKeyUsage` in place of the purpose.
    #[must_use]
    pub fn allow_any_eku(mut self) -> Self {
        self.allow_any_eku = true;
        self
    }

    /// Do not apply the purpose to the extended key usage of CA
    /// certificates.
    #[must_use]
    pub fn ignore_ca_eku(mut self) -> Self {
        self.ca_eku = false;
        self
    }

    /// Replace the acceptable `keyUsage` bits (at least one must be
    /// asserted when the extension is present; empty = no check).
    #[must_use]
    pub fn key_usage(mut self, bits: &[KeyUsageBit]) -> Self {
        self.key_usage = bits.to_vec();
        self
    }

    /// The extended key usage the purpose names.
    pub fn extended_key_usage(&self) -> Option<&KeyPurpose> {
        self.eku.as_ref()
    }

    pub(crate) fn acceptable_key_usage(&self) -> &[KeyUsageBit] {
        &self.key_usage
    }

    pub(crate) fn requires_key_usage_extension(&self) -> bool {
        self.require_key_usage
    }

    pub(crate) fn allows_absent_eku(&self) -> bool {
        self.allow_absent_eku
    }

    pub(crate) fn allows_any_eku(&self) -> bool {
        self.allow_any_eku
    }

    pub(crate) fn exclusive_critical_eku(&self) -> bool {
        self.exclusive_critical_eku
    }

    pub(crate) fn applies_to_ca_eku(&self) -> bool {
        self.ca_eku
    }
}

/// Whether and how the revocation status of the certificates of a path is
/// established. There is no default: a caller must choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RevocationPolicy {
    /// Do not check: every certificate reports
    /// [`super::RevocationStatus::NotChecked`].
    None,
    /// Check with the CRLs that are available (supplied, or fetched when
    /// the validator fetches); a certificate without a usable CRL reports
    /// [`super::RevocationStatus::Unavailable`] and the path still passes.
    /// A certificate found revoked always fails.
    IfAvailable,
    /// Every certificate below the trust anchor must have a usable CRL
    /// that shows it not revoked at the validation time.
    Required,
}

/// What a path must satisfy (RFC 5280 section 6.1.1 inputs plus purpose,
/// algorithm, revocation and search limits). Built with
/// [`ValidationPolicy::builder`].
///
/// ```
/// use legalis_net::x509::{Purpose, RevocationPolicy, ValidationPolicy};
///
/// let policy = ValidationPolicy::builder(Purpose::document_signing())
///     .revocation(RevocationPolicy::Required)
///     .build()?;
/// assert_eq!(policy.revocation(), RevocationPolicy::Required);
///
/// // Revocation is never implied: a policy without a choice is refused.
/// let unchosen = ValidationPolicy::builder(Purpose::any()).build();
/// assert!(unchosen.is_err_and(|e| e.is_not_configured()));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationPolicy {
    purpose: Purpose,
    algorithms: AlgorithmPolicy,
    revocation: RevocationPolicy,
    max_intermediates: usize,
    max_candidates: usize,
    initial_policies: Option<BTreeSet<Vec<u8>>>,
    explicit_policy: bool,
    inhibit_policy_mapping: bool,
    inhibit_any_policy: bool,
}

impl ValidationPolicy {
    /// Start a policy for `purpose`.
    pub fn builder(purpose: Purpose) -> ValidationPolicyBuilder {
        ValidationPolicyBuilder {
            policy: Self {
                purpose,
                algorithms: AlgorithmPolicy::default(),
                revocation: RevocationPolicy::None,
                max_intermediates: DEFAULT_MAX_INTERMEDIATES,
                max_candidates: DEFAULT_MAX_CANDIDATES,
                initial_policies: None,
                explicit_policy: false,
                inhibit_policy_mapping: false,
                inhibit_any_policy: false,
            },
            revocation_chosen: false,
            error: None,
        }
    }

    /// The purpose.
    pub fn purpose(&self) -> &Purpose {
        &self.purpose
    }

    /// The algorithm policy.
    pub fn algorithms(&self) -> &AlgorithmPolicy {
        &self.algorithms
    }

    /// The revocation policy.
    pub fn revocation(&self) -> RevocationPolicy {
        self.revocation
    }

    /// The most intermediate CA certificates a path may hold.
    pub fn max_intermediates(&self) -> usize {
        self.max_intermediates
    }

    /// The path-search work budget: the most search steps of one
    /// validation. Checking a candidate path against a trust anchor,
    /// verifying a candidate issuer's signature on a certificate, and
    /// stepping down to an issuer each cost one step; the search ends with
    /// [`PathCheck::WorkLimit`](crate::x509::PathCheck::WorkLimit) when the
    /// budget is spent.
    pub fn max_candidates(&self) -> usize {
        self.max_candidates
    }

    pub(crate) fn initial_policies(&self) -> Option<&BTreeSet<Vec<u8>>> {
        self.initial_policies.as_ref()
    }

    pub(crate) fn initial_explicit_policy(&self) -> bool {
        self.explicit_policy
    }

    pub(crate) fn initial_policy_mapping_inhibit(&self) -> bool {
        self.inhibit_policy_mapping
    }

    pub(crate) fn initial_any_policy_inhibit(&self) -> bool {
        self.inhibit_any_policy
    }
}

/// Builder for [`ValidationPolicy`].
#[derive(Debug, Clone)]
pub struct ValidationPolicyBuilder {
    policy: ValidationPolicy,
    revocation_chosen: bool,
    error: Option<String>,
}

impl ValidationPolicyBuilder {
    /// The revocation policy (required).
    #[must_use]
    pub fn revocation(mut self, revocation: RevocationPolicy) -> Self {
        self.policy.revocation = revocation;
        self.revocation_chosen = true;
        self
    }

    /// The algorithm policy (default [`AlgorithmPolicy::default`]: RSA of
    /// at least 2048 bits, no SHA-1, no MD5).
    #[must_use]
    pub fn algorithms(mut self, algorithms: AlgorithmPolicy) -> Self {
        self.policy.algorithms = algorithms;
        self
    }

    /// The most intermediate CA certificates in a path (default
    /// [`DEFAULT_MAX_INTERMEDIATES`], at most 32).
    #[must_use]
    pub fn max_intermediates(mut self, max: usize) -> Self {
        if max > 32 {
            self.error = Some("max_intermediates is at most 32".to_string());
        }
        self.policy.max_intermediates = max;
        self
    }

    /// The path-search work budget in steps (default
    /// [`DEFAULT_MAX_CANDIDATES`], 1 to 1024): every check of a candidate
    /// path against a trust anchor, every signature verified while
    /// building, and every step down to an issuer costs one. See
    /// [`ValidationPolicy::max_candidates`].
    #[must_use]
    pub fn max_candidates(mut self, max: usize) -> Self {
        if max == 0 || max > 1024 {
            self.error = Some("max_candidates must be 1 to 1024".to_string());
        }
        self.policy.max_candidates = max;
        self
    }

    /// The `user-initial-policy-set` (dotted OIDs); default any policy.
    #[must_use]
    pub fn initial_policies<I, S>(mut self, policies: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut set = BTreeSet::new();
        for policy in policies {
            match Oid::parse(policy.as_ref()) {
                Some(oid) => {
                    set.insert(oid.content().to_vec());
                }
                None => {
                    self.error = Some(format!("{:?} is not a dotted OID", policy.as_ref()));
                }
            }
        }
        self.policy.initial_policies = Some(set);
        self
    }

    /// `initial-explicit-policy`: the path must be valid for at least one
    /// policy of the initial set.
    #[must_use]
    pub fn require_explicit_policy(mut self) -> Self {
        self.policy.explicit_policy = true;
        self
    }

    /// `initial-policy-mapping-inhibit`.
    #[must_use]
    pub fn inhibit_policy_mapping(mut self) -> Self {
        self.policy.inhibit_policy_mapping = true;
        self
    }

    /// `initial-any-policy-inhibit`.
    #[must_use]
    pub fn inhibit_any_policy(mut self) -> Self {
        self.policy.inhibit_any_policy = true;
        self
    }

    /// Finish the policy.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] when no revocation policy was chosen;
    /// [`NetError::InvalidRequest`] for an out-of-range limit or a policy
    /// that is not a dotted OID.
    pub fn build(self) -> Result<ValidationPolicy, NetError> {
        if let Some(error) = self.error {
            return Err(NetError::invalid_request(error));
        }
        if !self.revocation_chosen {
            return Err(NetError::not_configured(
                "x509 revocation policy (choose RevocationPolicy::None, IfAvailable or Required)",
            ));
        }
        Ok(self.policy)
    }
}
