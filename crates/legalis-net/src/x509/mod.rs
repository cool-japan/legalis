//! X.509 certificates, certification paths, revocation lists and CMS
//! signatures, as one shared implementation.
//!
//! - [`Certificate`]: strict, bounded DER / PEM parsing with typed
//!   extensions (basic constraints, key usage, extended key usage,
//!   subject alternative names, key identifiers, CRL distribution points,
//!   authority information access, certificate policies, name
//!   constraints), unknown critical extensions recorded, SHA-256
//!   fingerprint, and signature checks with the certificate's key
//!   ([`Certificate::verify_signature`]).
//! - [`PathValidator`]: RFC 5280 section 6 path building and validation at
//!   a caller-chosen time, for a caller-chosen [`Purpose`], under an
//!   [`AlgorithmPolicy`] and an explicit [`RevocationPolicy`]; failures
//!   name the [`PathCheck`] and the certificate.
//! - [`Crl`]: version 2 CRLs, supplied by the caller or fetched from
//!   distribution points by a [`CrlFetcher`]; per-certificate
//!   [`RevocationStatus`].
//! - [`cms`]: CMS `SignedData` (RFC 5652) verification (attached or
//!   detached content, signed attributes, several signers, signer paths
//!   validated at the signing time or a caller time) and creation with a
//!   caller-supplied [`RawSigner`] (a key store, a cloud KMS, or the
//!   in-memory [`SoftwareSigner`]).
//!
//! Signature algorithms: RSA PKCS #1 v1.5 and RSASSA-PSS with SHA-256 /
//! 384 / 512, ECDSA on P-256 / P-384 / P-521, Ed25519 (and Ed448
//! verification), and ML-DSA-44 / 65 / 87 (FIPS 204, RFC 9881 / RFC 9882
//! object identifiers, pure mode with the empty context). SHA-1 is refused
//! unless the caller opts into [`AlgorithmPolicy::legacy_allow_sha1`];
//! MD5 is always refused; RSA keys below 2048 bits are refused by
//! default. CMS message digests: SHA-256 / 384 / 512 and SHAKE256 (RFC
//! 8702; ML-DSA signers only).
//!
//! ```
//! use std::time::SystemTime;
//! use legalis_net::test_util::x509::{KeyKind, TestCa};
//! use legalis_net::x509::{
//!     PathCheck, PathValidator, Purpose, RevocationPolicy, RevocationStatus, ValidationPolicy,
//! };
//!
//! let root = TestCa::new(KeyKind::EcdsaP384)?;
//! let issuing = root.issue_intermediate("CN=Issuing CA", KeyKind::MlDsa65)?;
//! let leaf = issuing.issue_end_entity("CN=Clerk", KeyKind::MlDsa44, Purpose::document_signing())?;
//!
//! let validator = PathValidator::builder()
//!     .trust_anchor(root.certificate().clone())
//!     .crl(root.crl().build()?)
//!     .crl(issuing.crl().build()?)
//!     .build()?;
//! let policy = ValidationPolicy::builder(Purpose::document_signing())
//!     .revocation(RevocationPolicy::Required)
//!     .build()?;
//! let path = validator.validate_offline(
//!     leaf.certificate(),
//!     &[issuing.certificate().clone()],
//!     SystemTime::now(),
//!     &policy,
//! )?;
//! assert!(matches!(path.revocation()[0], RevocationStatus::Good { .. }));
//!
//! // A certificate for another purpose fails, naming the check.
//! let err = validator
//!     .validate_offline(leaf.certificate(), &[issuing.certificate().clone()], SystemTime::now(),
//!         &ValidationPolicy::builder(Purpose::time_stamping())
//!             .revocation(RevocationPolicy::None)
//!             .build()?)
//!     .err();
//! let check = err.as_ref().and_then(|e| e.as_x509()).and_then(|e| e.path_error()).map(|p| p.check());
//! assert_eq!(check, Some(PathCheck::ExtendedKeyUsage));
//! # Ok::<(), legalis_net::NetError>(())
//! ```
//!
//! # Security model
//!
//! - Nothing here trusts anything by itself: trust comes only from the
//!   anchors the caller configures. Parsing a certificate, CRL or CMS
//!   message establishes structure, never trust.
//! - Path validation is this crate's own implementation of RFC 5280
//!   section 6.1 on its DER reader, not `rustls-webpki` (which keeps
//!   serving TLS): document signing, time stamping and other purposes
//!   beyond TLS, validation at a past signing time, per-certificate
//!   failure reports and revocation status, ML-DSA, RSASSA-PSS with any
//!   salt, certificate policy processing and the opt-in legacy SHA-1
//!   policy need it.
//! - Trust anchors contribute their name and key only; their validity,
//!   constraints and revocation are not checked (RFC 5280 section
//!   6.1.1 (d)). An end-entity certificate that is itself an anchor is
//!   accepted after its own validity, purpose and key checks.
//! - Revocation is never implied: a [`ValidationPolicy`] cannot be built
//!   without choosing a [`RevocationPolicy`], and the result reports the
//!   status of every certificate. Statuses come from CRLs only: direct
//!   CRLs signed by the certificate's issuer, with its key or with a key
//!   of the same CA name that the same path validated (key rollover);
//!   CRLs partitioned by reason count only together, when they cover every
//!   reason. Indirect CRLs are unusable; delta CRLs are not processed, so
//!   a complete CRL's status stands as of its `thisUpdate`.
//! - Revocation is permanent: a certificate listed in any authentic CRL
//!   of its issuer is revoked, even when that CRL has expired. Absence
//!   from a CRL establishes Good only when the CRL is current at the
//!   validation time; of several, the newest is reported. CRLs carried
//!   inside a CMS message ([`RevocationSource::MessageCrl`]) were chosen
//!   by the message's producer: they prove revocations, but establish
//!   Good only while they are still current at the clock time, so a
//!   signer cannot hide a later key compromise behind an old CRL and a
//!   back-dated signing time. For archival validation at a past time,
//!   pass the CRLs you trust to [`PathValidatorBuilder::crl`]. With a
//!   [`CrlFetcher`], distribution points are fetched unless a supplied
//!   CRL already revokes the certificate or proves it good and is still
//!   current at the clock time. OCSP is not
//!   implemented ([`CrlFetcher::ocsp`] reports
//!   [`X509Error::Unsupported`]).
//! - Name constraints on the forms DNS name, e-mail address, URI host, IP
//!   address and directory name are enforced; a constraint on any other
//!   form that applies to a name in the path refuses the path
//!   ([`PathCheck::UnsupportedNameConstraint`]).
//! - Every input is bounded (sizes, element counts, nesting depth, path
//!   length, search work) and parsed as strict DER; arbitrary bytes never
//!   panic. Path building follows only edges whose signature verifies and
//!   charges every anchor check, signature verification and step to the
//!   policy's work budget ([`ValidationPolicy::max_candidates`], default
//!   64 steps), so the certificates carried in an untrusted message (at
//!   most 64 in a CMS message, 256 in the pool) cannot make the search
//!   run for long; it then fails with [`PathCheck::WorkLimit`].
//! - Private keys of [`SoftwareSigner`] are zeroized on drop and never
//!   appear in `Debug` output or errors.

pub mod cms;

mod algorithm;
mod certificate;
mod crl;
pub(crate) mod digest;
mod error;
mod extensions;
mod general_name;
mod name;
pub(crate) mod oids;
mod path;
mod pem;
mod pkcs8;
mod policy;
mod public_key;
mod revocation;
mod signer;

pub use algorithm::{
    AlgorithmIdentifier, AlgorithmPolicy, DEFAULT_MIN_RSA_BITS, SignatureAlgorithm,
};
pub use certificate::{Certificate, Extension, MAX_CERTIFICATE_SIZE};
pub use crl::{Crl, IssuingDistributionPoint, MAX_CRL_SIZE, RevokedCertificate};
pub use error::{PathCheck, PathError, X509Error};
pub use extensions::{
    AccessDescription, AccessMethod, AuthorityKeyIdentifier, BasicConstraints, DistributionPoint,
    DistributionPointName, KeyPurpose, KeyUsage, KeyUsageBit, NameConstraints, PolicyInformation,
    RevocationReason,
};
pub use general_name::GeneralName;
pub use name::{AttributeTypeAndValue, Name};
pub use path::{PathValidator, PathValidatorBuilder, ValidatedPath};
pub use policy::{
    DEFAULT_MAX_CANDIDATES, DEFAULT_MAX_INTERMEDIATES, Purpose, RevocationPolicy, ValidationPolicy,
    ValidationPolicyBuilder,
};
pub use public_key::{EcCurve, PublicKeyAlgorithm, SubjectPublicKeyInfo};
pub use revocation::{
    CrlFetch, CrlFetcher, DEFAULT_MAX_CRL_BYTES, DEFAULT_MAX_URLS_PER_CERTIFICATE,
    RevocationSource, RevocationStatus,
};
pub use signer::{RawSigner, SignFuture, SoftwareSigner};

#[cfg(feature = "test-util")]
pub(crate) use pem::encode as pem_encode;
