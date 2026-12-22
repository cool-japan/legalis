//! Key-exchange groups of the crate's rustls provider: the hybrid
//! post-quantum group X25519MLKEM768 and an X25519 group that rejects
//! all-zero shared secrets.
//!
//! # Wire format of X25519MLKEM768
//!
//! `draft-ietf-tls-ecdhe-mlkem` (code point `0x11EC`), in the layout rustls's
//! own `aws-lc-rs` provider uses, with the post-quantum part first in every
//! field:
//!
//! | field | content | length |
//! |-------|---------|--------|
//! | client key share | ML-KEM-768 encapsulation key `ek` ‖ X25519 public key | 1184 + 32 = 1216 |
//! | server key share | ML-KEM-768 ciphertext `ct` ‖ X25519 public key | 1088 + 32 = 1120 |
//! | shared secret | ML-KEM-768 shared key ‖ X25519 shared secret | 32 + 32 = 64 |
//!
//! A key share of any other length is rejected with
//! [`PeerMisbehaved::InvalidKeyShare`], as is an encapsulation key that
//! fails the FIPS 203 §7.2 modulus check and an X25519 public key that
//! yields the all-zero shared secret (RFC 8446 §7.4.2, RFC 7748 §6.1).
//! Nothing here panics on peer input.
//!
//! # Secrets
//!
//! The X25519 scalars, the ML-KEM seed `d ‖ z` and message `m`, and both
//! component secrets live in zeroising buffers; the ML-KEM decapsulation
//! key zeroises itself (ml-kem's `zeroize` feature); the combined secret is
//! handed to rustls as a [`SharedSecret`], which zeroises on drop. X25519
//! (`x25519-dalek` through oxicrypto-kex) and ML-KEM decapsulation (with
//! implicit rejection) run in constant time; the all-zero check is a
//! constant-time comparison.
//!
//! # Client optimisation
//!
//! The client's active exchange reports its X25519 half through
//! [`ActiveKeyExchange::hybrid_component`], so rustls sends an X25519 key
//! share taken from the hybrid one (one X25519 key pair, not two) and, if a
//! classical server picks X25519, completes only that half
//! ([`ActiveKeyExchange::complete_hybrid_component`]).

use ml_kem::kem::{Decapsulate, KeyExport};
use ml_kem::{B32, MlKem768, Seed};
use oxicrypto_core::{KeyAgreement, Rng};
use rustls::crypto::{ActiveKeyExchange, CompletedKeyExchange, SharedSecret, SupportedKxGroup};
use rustls::ffdhe_groups::FfdheGroup;
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};
use zeroize::{Zeroize, Zeroizing};

/// Length of an X25519 public key or shared secret.
pub const X25519_LEN: usize = 32;
/// Length of an ML-KEM-768 encapsulation key.
pub const MLKEM768_ENCAPSULATION_KEY_LEN: usize = 1184;
/// Length of an ML-KEM-768 ciphertext.
pub const MLKEM768_CIPHERTEXT_LEN: usize = 1088;
/// Length of an ML-KEM-768 shared key.
pub const MLKEM768_SHARED_KEY_LEN: usize = 32;
/// Length of the client's X25519MLKEM768 key share (`ek ‖ X25519`).
pub const X25519MLKEM768_CLIENT_SHARE_LEN: usize = MLKEM768_ENCAPSULATION_KEY_LEN + X25519_LEN;
/// Length of the server's X25519MLKEM768 key share (`ct ‖ X25519`).
pub const X25519MLKEM768_SERVER_SHARE_LEN: usize = MLKEM768_CIPHERTEXT_LEN + X25519_LEN;
/// Length of the X25519MLKEM768 shared secret (ML-KEM key ‖ X25519 secret).
pub const X25519MLKEM768_SECRET_LEN: usize = MLKEM768_SHARED_KEY_LEN + X25519_LEN;

/// The hybrid post-quantum group X25519MLKEM768 (TLS 1.3 only), implemented
/// in Pure Rust. See [the `tls` module](crate::tls#wire-format-of-x25519mlkem768)
/// for the wire format.
pub static X25519MLKEM768: &dyn SupportedKxGroup = &X25519MlKem768;

/// X25519 (RFC 7748) with the RFC 8446 §7.4.2 all-zero check, which the
/// provider's own X25519 group omits. It replaces that group in every
/// provider this crate builds.
pub static X25519: &dyn SupportedKxGroup = &X25519Group;

/// The X25519 base point `u = 9` (RFC 7748 §4.1).
const X25519_BASE_POINT: [u8; X25519_LEN] = {
    let mut point = [0_u8; X25519_LEN];
    point[0] = 9;
    point
};

fn invalid_share() -> Error {
    Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare)
}

/// Fill `buf` from the CSPRNG.
fn fill_random(buf: &mut [u8]) -> Result<(), Error> {
    oxicrypto_rand::with_thread_rng(|rng| rng.fill(buf)).map_err(|_| Error::FailedToGetRandomBytes)
}

/// A fresh X25519 scalar.
fn random_scalar() -> Result<Zeroizing<[u8; X25519_LEN]>, Error> {
    let mut scalar = Zeroizing::new([0_u8; X25519_LEN]);
    fill_random(scalar.as_mut_slice())?;
    Ok(scalar)
}

/// `X25519(scalar, u)`. An all-zero result (a low-order peer point) is
/// rejected in constant time by oxicrypto-kex; any failure is reported as
/// an invalid key share.
fn x25519(scalar: &[u8; X25519_LEN], u: &[u8]) -> Result<Zeroizing<[u8; X25519_LEN]>, Error> {
    if u.len() != X25519_LEN {
        return Err(invalid_share());
    }
    let mut out = Zeroizing::new([0_u8; X25519_LEN]);
    oxicrypto_kex::X25519
        .agree(scalar, u, out.as_mut_slice())
        .map_err(|_| invalid_share())?;
    Ok(out)
}

/// The public key `X25519(scalar, 9)`.
fn x25519_public(scalar: &[u8; X25519_LEN]) -> Result<[u8; X25519_LEN], Error> {
    // The base point has prime order, so the result is never all-zero; a
    // failure here would be an internal error, reported as such.
    x25519(scalar, &X25519_BASE_POINT)
        .map(|public| *public)
        .map_err(|_| Error::General("X25519 public key derivation failed".to_string()))
}

// ---------------------------------------------------------------------------
// X25519
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct X25519Group;

impl SupportedKxGroup for X25519Group {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let scalar = random_scalar()?;
        let public = x25519_public(&scalar)?;
        Ok(Box::new(ActiveX25519 { scalar, public }))
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

struct ActiveX25519 {
    scalar: Zeroizing<[u8; X25519_LEN]>,
    public: [u8; X25519_LEN],
}

impl ActiveKeyExchange for ActiveX25519 {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        let shared = x25519(&self.scalar, peer_pub_key)?;
        Ok(SharedSecret::from(&shared[..]))
    }

    fn pub_key(&self) -> &[u8] {
        &self.public
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519
    }
}

// ---------------------------------------------------------------------------
// ML-KEM-768
// ---------------------------------------------------------------------------

type DecapsulationKey768 = ml_kem::DecapsulationKey<MlKem768>;
type EncapsulationKey768 = ml_kem::EncapsulationKey<MlKem768>;

/// ML-KEM-768 decapsulation key of the 64-byte seed `d ‖ z`
/// (`ML-KEM.KeyGen_internal`, FIPS 203 §6.1). The key zeroises itself.
fn mlkem_key_from_seed(seed: &[u8; 64]) -> DecapsulationKey768 {
    let mut array = Seed::from(*seed);
    let key = DecapsulationKey768::from_seed(array);
    array.as_mut_slice().zeroize();
    key
}

/// `ML-KEM.Decaps` of `ct` (implicit rejection: a tampered ciphertext of the
/// right length yields an unrelated key, never an error).
fn mlkem_decapsulate(
    key: &DecapsulationKey768,
    ct: &[u8],
) -> Result<Zeroizing<[u8; MLKEM768_SHARED_KEY_LEN]>, Error> {
    let mut shared = key.decapsulate_slice(ct).map_err(|_| invalid_share())?;
    let mut out = Zeroizing::new([0_u8; MLKEM768_SHARED_KEY_LEN]);
    out.copy_from_slice(shared.as_slice());
    shared.as_mut_slice().zeroize();
    Ok(out)
}

/// `ML-KEM.Encaps_internal(ek, m)` (FIPS 203 §6.2) after the §7.2 input
/// checks on `ek`: `(ciphertext, shared key)`.
fn mlkem_encapsulate(
    ek: &[u8],
    m: &[u8; 32],
) -> Result<(Vec<u8>, Zeroizing<[u8; MLKEM768_SHARED_KEY_LEN]>), Error> {
    let encoded =
        ml_kem::kem::Key::<EncapsulationKey768>::try_from(ek).map_err(|_| invalid_share())?;
    let ek = EncapsulationKey768::new(&encoded).map_err(|_| invalid_share())?;
    let mut message = B32::from(*m);
    let (ct, mut shared) = ek.encapsulate_deterministic(&message);
    message.as_mut_slice().zeroize();
    let mut out = Zeroizing::new([0_u8; MLKEM768_SHARED_KEY_LEN]);
    out.copy_from_slice(shared.as_slice());
    shared.as_mut_slice().zeroize();
    Ok((ct.as_slice().to_vec(), out))
}

/// `ml-kem ‖ x25519`, the combined secret in the draft's order.
fn combine(mlkem: &[u8; MLKEM768_SHARED_KEY_LEN], x25519: &[u8; X25519_LEN]) -> Zeroizing<Vec<u8>> {
    let mut secret = Zeroizing::new(Vec::with_capacity(X25519MLKEM768_SECRET_LEN));
    secret.extend_from_slice(mlkem);
    secret.extend_from_slice(x25519);
    secret
}

// ---------------------------------------------------------------------------
// X25519MLKEM768
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct X25519MlKem768;

impl X25519MlKem768 {
    /// The client side from explicit randomness (tests use known values).
    fn start_with(
        seed: &[u8; 64],
        scalar: Zeroizing<[u8; X25519_LEN]>,
    ) -> Result<ActiveX25519MlKem768, Error> {
        let decapsulation_key = mlkem_key_from_seed(seed);
        let public = x25519_public(&scalar)?;
        let mut share = Vec::with_capacity(X25519MLKEM768_CLIENT_SHARE_LEN);
        share.extend_from_slice(decapsulation_key.encapsulation_key().to_bytes().as_slice());
        share.extend_from_slice(&public);
        Ok(ActiveX25519MlKem768 {
            decapsulation_key,
            scalar,
            share,
        })
    }

    /// The server side from explicit randomness: `(server share, secret)`.
    fn respond_with(
        client_share: &[u8],
        m: &[u8; 32],
        scalar: &[u8; X25519_LEN],
    ) -> Result<(Vec<u8>, Zeroizing<Vec<u8>>), Error> {
        if client_share.len() != X25519MLKEM768_CLIENT_SHARE_LEN {
            return Err(invalid_share());
        }
        let (ek, peer_x25519) = client_share.split_at(MLKEM768_ENCAPSULATION_KEY_LEN);
        let (ct, mlkem_secret) = mlkem_encapsulate(ek, m)?;
        let x25519_secret = x25519(scalar, peer_x25519)?;
        let public = x25519_public(scalar)?;
        let mut share = Vec::with_capacity(X25519MLKEM768_SERVER_SHARE_LEN);
        share.extend_from_slice(&ct);
        share.extend_from_slice(&public);
        Ok((share, combine(&mlkem_secret, &x25519_secret)))
    }
}

impl SupportedKxGroup for X25519MlKem768 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let mut seed = Zeroizing::new([0_u8; 64]);
        fill_random(seed.as_mut_slice())?;
        let scalar = random_scalar()?;
        Ok(Box::new(Self::start_with(&seed, scalar)?))
    }

    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        // Length first, so a malformed share costs no randomness.
        if client_share.len() != X25519MLKEM768_CLIENT_SHARE_LEN {
            return Err(invalid_share());
        }
        let mut m = Zeroizing::new([0_u8; 32]);
        fill_random(m.as_mut_slice())?;
        let scalar = random_scalar()?;
        let (pub_key, mut secret) = Self::respond_with(client_share, &m, &scalar)?;
        Ok(CompletedKeyExchange {
            group: NamedGroup::X25519MLKEM768,
            pub_key,
            // Moved out without a copy; `SharedSecret` zeroises on drop.
            secret: SharedSecret::from(std::mem::take(&mut *secret)),
        })
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn name(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

struct ActiveX25519MlKem768 {
    decapsulation_key: DecapsulationKey768,
    scalar: Zeroizing<[u8; X25519_LEN]>,
    /// `ek ‖ X25519 public key`.
    share: Vec<u8>,
}

impl ActiveX25519MlKem768 {
    fn finish(&self, server_share: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        if server_share.len() != X25519MLKEM768_SERVER_SHARE_LEN {
            return Err(invalid_share());
        }
        let (ct, peer_x25519) = server_share.split_at(MLKEM768_CIPHERTEXT_LEN);
        let mlkem_secret = mlkem_decapsulate(&self.decapsulation_key, ct)?;
        let x25519_secret = x25519(&self.scalar, peer_x25519)?;
        Ok(combine(&mlkem_secret, &x25519_secret))
    }
}

impl ActiveKeyExchange for ActiveX25519MlKem768 {
    fn complete(self: Box<Self>, peer_pub_key: &[u8]) -> Result<SharedSecret, Error> {
        let mut secret = self.finish(peer_pub_key)?;
        Ok(SharedSecret::from(std::mem::take(&mut *secret)))
    }

    fn hybrid_component(&self) -> Option<(NamedGroup, &[u8])> {
        self.share
            .get(MLKEM768_ENCAPSULATION_KEY_LEN..)
            .map(|public| (NamedGroup::X25519, public))
    }

    fn complete_hybrid_component(
        self: Box<Self>,
        peer_pub_key: &[u8],
    ) -> Result<SharedSecret, Error> {
        let shared = x25519(&self.scalar, peer_pub_key)?;
        Ok(SharedSecret::from(&shared[..]))
    }

    fn pub_key(&self) -> &[u8] {
        &self.share
    }

    fn ffdhe_group(&self) -> Option<FfdheGroup<'static>> {
        None
    }

    fn group(&self) -> NamedGroup {
        NamedGroup::X25519MLKEM768
    }
}

#[cfg(test)]
mod tests;
