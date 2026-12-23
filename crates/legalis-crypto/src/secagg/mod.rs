//! Secure aggregation: a server learns the sum of many clients' integer
//! vectors and nothing else about any one of them, even when some clients
//! drop out mid-protocol.
//!
//! This is the protocol of Bonawitz, Ivanov, Kreuter, Marcedone,
//! McMahan, Patel, Ramage, Segal and Seth, "Practical Secure Aggregation
//! for Privacy-Preserving Machine Learning" (ACM CCS 2017), in its
//! variant **for an active (malicious) server**: every client message is
//! signed with the client's long-term key, and a consistency-check round
//! makes all honest clients agree on the survivor set before anything is
//! revealed.
//!
//! # The protocol
//!
//! Each client `u` holds a vector `x_u` of residues modulo `m` (`2^k` or a
//! prime, [`Modulus`]).
//!
//! 0. **Advertise keys.** `u` creates two fresh KEM key pairs for this
//!    session: a channel key (to receive shares) and a mask key, derived
//!    from a secret 32-byte *mask seed*; it signs both public keys.
//! 1. **Share keys.** Given the signed keys of at least `t` clients (U1),
//!    `u` draws a 32-byte *self-mask seed* `b_u`, splits both seeds with
//!    authenticated Shamir sharing (`t` out of n, [`crate::sharing`]) and
//!    seals each peer's shares to the peer's channel key. For each peer
//!    `v > u`, `u` also encapsulates a pairwise secret to `v`'s mask key,
//!    with randomness derived from its mask seed. A signed manifest binds
//!    the two seed commitments and the digest of every entry.
//! 2. **Masked input.** Given the entries of at least `t` clients (U2),
//!    `u` sends `y_u = x_u + PRG(b_u) + Σ_{v∈U2, v>u} PRG(s_{u,v}) −
//!    Σ_{v∈U2, v<u} PRG(s_{u,v})`. The pairwise masks cancel in the sum.
//! 3. **Consistency check.** The server names the clients whose `y` it
//!    received (U3, at least `t`); each survivor signs that set.
//! 4. **Unmasking.** Given at least `t` survivor signatures on the same
//!    U3, each client reveals its share of `b_v` for every survivor `v`
//!    and its share of the mask seed of every client of U2 \ U3, and
//!    never both for one client. The server reconstructs the seeds,
//!    removes the self masks and the pairwise masks the dropped clients
//!    left behind, and obtains `Σ_{u∈U3} x_u`.
//!
//! The state machines ([`ClientAdvertised`] → [`ClientSharedKeys`] →
//! [`ClientMasked`] → [`ClientConsistent`]; [`ServerCollectingKeys`] →
//! … → [`ServerCollectingUnmask`]) take and return plain messages with
//! versioned byte encodings and no networking. [`run_session`] runs n
//! clients and a server in one process, with dropouts before any round
//! ([`DropoutPlan`]).
//!
//! # Differences from the paper
//!
//! * Diffie–Hellman key agreement is replaced by the crate's KEM
//!   ([`crate::kem`], hybrid X25519 + ML-KEM-768 by default): the pairwise
//!   secret of `u < v` is an encapsulation by `u` to `v`'s mask key with
//!   randomness derived from `u`'s mask seed, so that `u`, `v`, and the
//!   server after reconstructing the seed of a dropped client, all obtain
//!   it. Shares travel in the crate's sealed boxes instead of an AEAD
//!   under a DH key; the sender is authenticated by the signed manifest.
//! * Shamir shares are authenticated by a commitment that the owner signs
//!   in its manifest, so a corrupted share makes reconstruction fail
//!   instead of producing a wrong seed.
//!
//! # Security model
//!
//! **Adversary.** The server may be malicious (deviate arbitrarily, drop
//! or reorder messages, lie about who dropped out) and may collude with
//! up to `n_C` clients. The roster of long-term signature keys in the
//! [`SessionConfig`] is trusted: it must reach clients authentically
//! (otherwise the server can impersonate clients, the "Sybil" attack the
//! paper's PKI assumption excludes).
//!
//! **What is guaranteed.** Under the assumptions below, the server's view
//! reveals nothing about honest clients' inputs beyond the sum over a set
//! U3 of at least `t` clients, provided `n_C < t` and `2t > n + n_C`. The
//! reasoning: an honest client reveals, for each other client, either its
//! self-mask share or its mask-seed share, according to a survivor set it
//! has seen signed by `t` survivors; it signs only one survivor set. Two
//! different survivor sets would each need `t` signatures, at least
//! `2t − n_C` of them honest and distinct, which exceeds the `n − n_C`
//! honest clients when `2t > n + n_C`. This condition is derived here, for this
//! construction; it is not quoted from the paper (whose final CCS'17 text
//! could not be consulted while writing this module; the 2016 workshop
//! version states `t > n/2` against an honest-but-curious server and
//! larger fractions for stronger threat models). So all honest clients reveal the
//! same kind of share for every client, and the server holds at most
//! `n_C < t` shares of the other kind. With the default threshold
//! `t = ⌊2n/3⌋ + 1`, this tolerates `n_C` up to about `n/3`; the
//! configuration accepts any `t > n/2` (then the colluding clients must
//! be fewer than `2t − n`). Because the server chooses U3, the sum may be
//! over any subset of at least `t` clients, which includes at least
//! `t − n_C` honest ones.
//!
//! **Assumptions.** The KEM (hybrid: X25519 or ML-KEM-768 is enough;
//! with [`crate::kem::KemAlgorithm::X25519`] chosen explicitly, X25519 only,
//! so a quantum adversary who recorded the session can unmask it later),
//! HKDF-SHA256 and the ChaCha20 stream (masks), the signature scheme of
//! the roster keys (hybrid Ed25519 + ML-DSA-65 by default), and the
//! secrecy of each client's state. Shamir sharing is information
//! theoretic.
//!
//! **Dropout threshold.** Any number of clients may drop out as long as
//! at least `t` take part in every round. When fewer remain, the server's
//! state machine returns [`crate::CryptoError::QuorumNotReached`] and
//! produces no sum; there is no partial answer.
//!
//! **What is NOT protected.**
//!
//! * **Correctness against malicious clients.** A client may send any
//!   residues as its input (inputs are not range-checked by proofs) or
//!   bad shares; bad shares abort the session with a typed error
//!   (detected by the signed commitments), they do not produce a wrong
//!   sum, but a malicious input does. Robust aggregation needs input
//!   proofs, which this module does not provide.
//! * **Availability.** The server, or `n − t + 1` clients, can make a
//!   session fail.
//! * **The sum itself.** Whatever the sum reveals is revealed; add
//!   differential-privacy noise ([`crate::dp`]) when the sum of a small or
//!   chosen group would expose a person.
//! * **Traffic analysis and timing**, and the identity of participants
//!   (the server knows who took part).
//! * **Freshness.** A session id must not be reused: every message is
//!   bound to the configuration digest, which contains it, so a replay
//!   into another session is rejected, but two sessions with the same id
//!   and roster are the same session.
//! * Client secrets are zeroised on drop where the types allow it; the
//!   ChaCha20 generator state and big-integer temporaries of the KEM
//!   backends are best effort.
//! * At most [`MAX_CLIENTS`] (255) clients per session, because a client
//!   id is its Shamir evaluation point in GF(2⁸).
//!
//! # Encodings
//!
//! All formats start with a magic and the version byte `0x01`, are
//! length-checked and refuse trailing bytes; client messages carry the
//! configuration digest, the sender id and a signature over all preceding
//! bytes under a per-round context (`legalis-crypto/secagg/<round>/v1`).
//!
//! | Type | Magic | Direction |
//! |---|---|---|
//! | [`SessionConfig`] | `LGXP` | setup |
//! | [`AdvertiseKeys`] | `LGXA` | client → server |
//! | [`KeyDirectory`] | `LGXD` | server → clients |
//! | [`ShareKeys`] (with `LGXH` manifest, `LGXE` entries) | `LGXS` | client → server |
//! | [`ForwardedShares`] | `LGXF` | server → client |
//! | [`MaskedInput`] | `LGXM` | client → server |
//! | [`ConsistencyRequest`] | `LGXK` | server → clients |
//! | [`ConsistencySignature`] | `LGXG` | client → server |
//! | [`UnmaskRequest`] | `LGXU` | server → clients |
//! | [`UnmaskResponse`] (holds shares meant for the server) | `LGXR` | client → server |
//!
//! # Example
//!
//! See [`run_session`] for a whole session with a dropout, and
//! [`ClientAdvertised`] for the first client step.
//!
//! ```
//! use legalis_crypto::secagg::{Modulus, SignedEncoding};
//! // 64-bit ring, values within +-2^40, up to 255 clients: no overflow.
//! let enc = SignedEncoding::new(Modulus::power_of_two(64)?, 1 << 40, 255)?;
//! assert_eq!(enc.decode(&enc.encode(&[-3])?)?, vec![-3]);
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod client;
mod config;
mod encoding;
mod harness;
mod masks;
mod messages;
mod server;

pub use client::{ClientAdvertised, ClientConsistent, ClientMasked, ClientSharedKeys};
pub use config::{
    ClientId, MAX_CLIENTS, MAX_VECTOR_LEN, MIN_CLIENTS, Modulus, SECAGG_FORMAT_VERSION,
    SESSION_CONFIG_MAGIC, SessionConfig, SessionConfigBuilder,
};
pub use encoding::{FixedPointEncoding, SignedEncoding};
pub use harness::{DropoutPlan, Participant, Round, run_session};
pub use messages::{
    ADVERTISE_KEYS_MAGIC, AdvertiseKeys, CONSISTENCY_REQUEST_MAGIC, CONSISTENCY_SIGNATURE_MAGIC,
    ConsistencyRequest, ConsistencySignature, FORWARDED_SHARES_MAGIC, ForwardedShares,
    KEY_DIRECTORY_MAGIC, KeyDirectory, MASKED_INPUT_MAGIC, MaskedInput, SHARE_ENTRY_MAGIC,
    SHARE_KEYS_MAGIC, SHARE_MANIFEST_MAGIC, ShareEntry, ShareKeys, ShareManifest,
    UNMASK_REQUEST_MAGIC, UNMASK_RESPONSE_MAGIC, UnmaskRequest, UnmaskResponse,
};
pub use server::{
    AggregateResult, ServerCollectingInputs, ServerCollectingKeys, ServerCollectingShares,
    ServerCollectingSignatures, ServerCollectingUnmask,
};

#[cfg(test)]
mod fuzz_tests;
#[cfg(test)]
mod tests;
