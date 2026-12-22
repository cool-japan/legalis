//! Multi-party signing: k-of-n quorum certificates (post-quantum by
//! default).
//!
//! A [`QuorumPolicy`] names its members by [`crate::sign::PublicKeyId`] and
//! a threshold `k`. Each member signs with its own key through
//! [`QuorumPolicy::sign`]; the signatures are collected in a
//! [`QuorumCertificate`]; [`QuorumPolicy::verify`] checks it against a
//! [`crate::sign::TrustStore`] and returns the distinct members that signed
//! ([`QuorumVerification::signers`]) together with every entry that did
//! not count and why ([`QuorumVerification::rejected`]).
//!
//! # What a member signs
//!
//! Under the caller's context `c`, the member signs (with the usual
//! [`crate::sign`] transcript, which also binds its algorithm and key id)
//! the message
//!
//! `F("legalis-crypto/sign/quorum-share/v1") ‖ F(policy digest) ‖ F(message)`
//!
//! with `F(x) = u64be(len(x)) ‖ x`. The policy digest is the SHA-256
//! transcript under `legalis-crypto/sign/quorum-policy/v1` of the policy
//! encoding (name, threshold, flags, members), so a share counts only for
//! the exact policy it was made for, and an ordinary signature of the
//! message by a member is never a share.
//!
//! # Security model
//!
//! * **Soundness.** A certificate that verifies proves that at least `k`
//!   distinct member keys, each admitted by the trust store at the given
//!   time, signed this message under this context for this policy. A key
//!   counts once however often it appears (certificates refuse repeated
//!   keys when built or parsed, and verification counts distinct keys
//!   regardless).
//! * **Post-quantum by default.** Each share is an ordinary signature of
//!   the member's algorithm; with the default hybrid Ed25519 + ML-DSA-65
//!   (or ML-DSA alone) the quorum resists quantum forgery. A policy counts
//!   classical-only Ed25519 shares only when built with
//!   [`QuorumPolicyBuilder::allow_classical`]`(true)`.
//! * **Invalid entries.** [`InvalidSignatures::Reject`] (the default) fails
//!   the whole certificate when any entry does not count;
//!   [`InvalidSignatures::Ignore`] accepts it if the valid entries reach
//!   the threshold. Either way [`QuorumPolicy::examine`] reports every
//!   entry.
//! * **Not provided.** A certificate is `k` signatures, not one compact
//!   signature: its size grows with `k` and it reveals which members
//!   signed. It is not a threshold signature, and members hold ordinary
//!   independent keys (no dealer, no shared secret). The policy itself is
//!   not signed: distribute it through a trusted channel or sign its
//!   encoding.
//!
//! # Encodings
//!
//! | Type | Magic |
//! |---|---|
//! | [`QuorumPolicy`] | `LGQP` |
//! | [`QuorumCertificate`] | `LGQC` |
//!
//! Both are versioned (`0x01`), canonical (sorted, no duplicates), strictly
//! length-checked and never panic on arbitrary input.
//!
//! # Example
//!
//! See [`QuorumPolicy`].

mod certificate;
mod policy;

pub use certificate::{QUORUM_CERTIFICATE_MAGIC, QuorumCertificate};
pub use policy::{
    InvalidSignatures, MAX_QUORUM_MEMBERS, QUORUM_FORMAT_VERSION, QUORUM_POLICY_DOMAIN,
    QUORUM_POLICY_MAGIC, QUORUM_SHARE_DOMAIN, QuorumPolicy, QuorumPolicyBuilder,
    QuorumVerification, RejectedSignature, RejectionReason,
};

#[cfg(test)]
mod tests;
