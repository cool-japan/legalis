//! The Fiat-Shamir transcript shared by every protocol of [`crate::zk`],
//! and the prover's hedged nonce generator.
//!
//! # Transcript
//!
//! [`ZkTranscript`] is the crate's [`crate::hash::Transcript`] run with
//! SHA-512: every item is a `(label, value)` pair, both length-prefixed, so
//! no two different sequences of items hash the same bytes. A protocol
//! starts its transcript with
//!
//! ```text
//! domain   = "legalis-crypto/zk/<protocol family>/v1"
//! protocol = <protocol name>        version = 1 (u64)
//! generators = "legalis-crypto/zk/generators/v1"
//! ```
//!
//! then absorbs the caller's [`super::ProofContext`], every public input and
//! every prover message in the order the protocol fixes. A challenge is
//! drawn by absorbing the item `("challenge", <challenge label>)` and
//! hashing a copy of the state: the 64-byte digest, reduced modulo the
//! group order, is the challenge. The state keeps the marker, so a later
//! challenge depends on everything before it, including the fact that the
//! earlier challenge was drawn.
//!
//! This is the *strong* Fiat-Shamir transformation: nothing a prover can
//! choose - the statement, the commitments, the context, its own messages -
//! is left out of the hash that produces a challenge.
//!
//! # Prover randomness
//!
//! A sigma protocol that reuses a nonce under two challenges reveals its
//! witness. [`ProverRng`] therefore never hands out raw generator output:
//! it derives every nonce from 32 fresh bytes of the caller's
//! [`crate::rand::SecureRandom`] **and** the transcript so far **and** the
//! prover's secrets. If the random source repeats (a restored virtual
//! machine snapshot), two different statements or witnesses still get
//! unrelated nonces, and the same statement with the same witness gets the
//! same proof, which leaks nothing.

use curve25519_dalek::ristretto::CompressedRistretto;
use curve25519_dalek::scalar::Scalar;
use zeroize::Zeroizing;

use super::group::GENERATORS_DOMAIN;
use crate::error::{CryptoError, Result};
use crate::hash::{HashAlgorithm, Transcript};
use crate::rand::SecureRandom;

/// Version of every transcript layout in this module.
pub(crate) const TRANSCRIPT_VERSION: u64 = 1;

/// Domain of the prover's nonce derivation.
const PROVER_RNG_DOMAIN: &str = "legalis-crypto/zk/prover-rng/v1";

/// The Fiat-Shamir transcript of one proof.
#[derive(Clone)]
pub(crate) struct ZkTranscript {
    inner: Transcript,
}

impl ZkTranscript {
    /// Starts the transcript of `protocol` in the family `domain`.
    pub(crate) fn new(domain: &'static str, protocol: &'static str) -> Result<Self> {
        let mut inner = Transcript::with_algorithm(HashAlgorithm::Sha512, domain)?;
        inner
            .append("protocol", protocol.as_bytes())
            .append_u64("version", TRANSCRIPT_VERSION)
            .append("generators", GENERATORS_DOMAIN.as_bytes());
        Ok(Self { inner })
    }

    /// Absorbs labelled bytes.
    pub(crate) fn append_bytes(&mut self, label: &'static str, bytes: &[u8]) {
        self.inner.append(label, bytes);
    }

    /// Absorbs a labelled integer.
    pub(crate) fn append_u64(&mut self, label: &'static str, value: u64) {
        self.inner.append_u64(label, value);
    }

    /// Absorbs a labelled group element.
    pub(crate) fn append_point(&mut self, label: &'static str, point: &CompressedRistretto) {
        self.inner.append(label, point.as_bytes());
    }

    /// Absorbs a labelled scalar.
    pub(crate) fn append_scalar(&mut self, label: &'static str, scalar: &Scalar) {
        self.inner.append(label, scalar.as_bytes());
    }

    /// The 64-byte digest of the state as it is now.
    fn digest(&self) -> Result<Zeroizing<[u8; 64]>> {
        let digest = self.inner.clone().finalize()?;
        let mut out = Zeroizing::new([0u8; 64]);
        if digest.as_bytes().len() != 64 {
            return Err(CryptoError::Internal {
                context: "SHA-512 transcript length",
            });
        }
        out.copy_from_slice(digest.as_bytes());
        Ok(out)
    }

    /// Draws a challenge scalar.
    pub(crate) fn challenge_scalar(&mut self, label: &'static str) -> Result<Scalar> {
        self.inner.append("challenge", label.as_bytes());
        Ok(Scalar::from_bytes_mod_order_wide(&*self.digest()?))
    }
}

/// The prover's nonce generator (see the module documentation).
pub(crate) struct ProverRng {
    key: Zeroizing<[u8; 64]>,
    counter: u64,
}

impl ProverRng {
    /// Keys the generator with fresh randomness, the transcript so far and
    /// the prover's secret scalars.
    pub(crate) fn new<'a>(
        rng: &mut dyn SecureRandom,
        transcript: &ZkTranscript,
        secrets: impl IntoIterator<Item = &'a Scalar>,
    ) -> Result<Self> {
        let mut fresh = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(fresh.as_mut_slice())?;
        let mut t = Transcript::with_algorithm(HashAlgorithm::Sha512, PROVER_RNG_DOMAIN)?;
        t.append("fresh", fresh.as_slice());
        t.append("transcript", transcript.digest()?.as_slice());
        for secret in secrets {
            t.append("secret", secret.as_bytes());
        }
        let digest = t.finalize()?;
        let mut key = Zeroizing::new([0u8; 64]);
        if digest.as_bytes().len() != 64 {
            return Err(CryptoError::Internal {
                context: "SHA-512 transcript length",
            });
        }
        key.copy_from_slice(digest.as_bytes());
        Ok(Self { key, counter: 0 })
    }

    /// The next scalar of the stream.
    pub(crate) fn scalar(&mut self) -> Result<Scalar> {
        let mut t = Transcript::with_algorithm(HashAlgorithm::Sha512, PROVER_RNG_DOMAIN)?;
        t.append("key", self.key.as_slice());
        t.append_u64("counter", self.counter);
        self.counter = self.counter.checked_add(1).ok_or(CryptoError::Internal {
            context: "prover nonce counter",
        })?;
        let digest = t.finalize()?;
        let mut wide = Zeroizing::new([0u8; 64]);
        if digest.as_bytes().len() != 64 {
            return Err(CryptoError::Internal {
                context: "SHA-512 transcript length",
            });
        }
        wide.copy_from_slice(digest.as_bytes());
        Ok(Scalar::from_bytes_mod_order_wide(&wide))
    }

    /// `count` scalars.
    pub(crate) fn scalars(&mut self, count: usize) -> Result<Zeroizing<Vec<Scalar>>> {
        let mut out = Zeroizing::new(Vec::with_capacity(count));
        for _ in 0..count {
            out.push(self.scalar()?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha512;
    use crate::rand::DeterministicRng;

    const DOMAIN: &str = "legalis-crypto/zk/test/v1";

    fn frame(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        out.extend_from_slice(bytes);
    }

    #[test]
    fn challenge_matches_the_documented_layout() {
        let mut t = ZkTranscript::new(DOMAIN, "demo").unwrap();
        t.append_bytes("statement", b"age >= 18");
        t.append_u64("count", 3);
        let c = t.challenge_scalar("c").unwrap();

        let mut manual = Vec::new();
        for part in [
            &b"legalis-crypto/transcript/v1"[..],
            DOMAIN.as_bytes(),
            b"protocol",
            b"demo",
            b"version",
            &1u64.to_be_bytes(),
            b"generators",
            b"legalis-crypto/zk/generators/v1",
            b"statement",
            b"age >= 18",
            b"count",
            &3u64.to_be_bytes(),
            b"challenge",
            b"c",
        ] {
            frame(&mut manual, part);
        }
        let expected = Scalar::from_bytes_mod_order_wide(sha512(&manual).as_bytes());
        assert_eq!(c, expected);
    }

    #[test]
    fn every_absorbed_item_changes_the_challenge() {
        let base = |edit: u8| {
            let mut t = ZkTranscript::new(
                if edit == 1 {
                    "legalis-crypto/zk/other/v1"
                } else {
                    DOMAIN
                },
                if edit == 2 { "other" } else { "demo" },
            )
            .unwrap();
            t.append_bytes(
                if edit == 3 { "y" } else { "x" },
                if edit == 4 { b"b" } else { b"a" },
            );
            t.append_u64("n", if edit == 5 { 2 } else { 1 });
            t.append_scalar("s", &Scalar::from(if edit == 6 { 8u64 } else { 7u64 }));
            let mut point = [0u8; 32];
            point[0] = u8::from(edit == 7);
            t.append_point("p", &CompressedRistretto(point));
            t.challenge_scalar(if edit == 8 { "d" } else { "c" })
                .unwrap()
        };
        let reference = base(0);
        assert_eq!(reference, base(0));
        for edit in 1..=8 {
            assert_ne!(reference, base(edit), "edit {edit}");
        }
    }

    #[test]
    fn successive_challenges_differ_and_bind_what_came_between() {
        let mut t = ZkTranscript::new(DOMAIN, "demo").unwrap();
        let first = t.challenge_scalar("c").unwrap();
        let second = t.challenge_scalar("c").unwrap();
        assert_ne!(first, second);

        let mut a = ZkTranscript::new(DOMAIN, "demo").unwrap();
        let mut b = ZkTranscript::new(DOMAIN, "demo").unwrap();
        assert_eq!(
            a.challenge_scalar("c").unwrap(),
            b.challenge_scalar("c").unwrap()
        );
        a.append_bytes("message", b"1");
        b.append_bytes("message", b"2");
        assert_ne!(
            a.challenge_scalar("c").unwrap(),
            b.challenge_scalar("c").unwrap()
        );
        // Moving bytes between adjacent items changes the hash.
        let mut c = ZkTranscript::new(DOMAIN, "demo").unwrap();
        let mut d = ZkTranscript::new(DOMAIN, "demo").unwrap();
        c.append_bytes("m", b"ab");
        c.append_bytes("m", b"c");
        d.append_bytes("m", b"a");
        d.append_bytes("m", b"bc");
        assert_ne!(
            c.challenge_scalar("c").unwrap(),
            d.challenge_scalar("c").unwrap()
        );
    }

    #[test]
    fn prover_nonces_depend_on_randomness_transcript_and_secrets() {
        let stream = |seed: u8, statement: &[u8], secret: u64| {
            let mut t = ZkTranscript::new(DOMAIN, "demo").unwrap();
            t.append_bytes("statement", statement);
            let mut rng = DeterministicRng::from_seed([seed; 32]);
            let secret = Scalar::from(secret);
            let mut prng = ProverRng::new(&mut rng, &t, [&secret]).unwrap();
            (prng.scalar().unwrap(), prng.scalar().unwrap())
        };
        let (a0, a1) = stream(1, b"s", 5);
        assert_ne!(a0, a1);
        assert_eq!((a0, a1), stream(1, b"s", 5));
        // The same (repeated) randomness with another statement or another
        // witness gives unrelated nonces.
        assert_ne!(a0, stream(1, b"t", 5).0);
        assert_ne!(a0, stream(1, b"s", 6).0);
        assert_ne!(a0, stream(2, b"s", 5).0);

        let mut t = ZkTranscript::new(DOMAIN, "demo").unwrap();
        t.append_bytes("statement", b"s");
        let mut rng = DeterministicRng::from_seed([1; 32]);
        let mut prng = ProverRng::new(&mut rng, &t, []).unwrap();
        let many = prng.scalars(16).unwrap();
        let mut bytes: Vec<[u8; 32]> = many.iter().map(Scalar::to_bytes).collect();
        bytes.sort_unstable();
        bytes.dedup();
        assert_eq!(bytes.len(), 16);
    }
}
