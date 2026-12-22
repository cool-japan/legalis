//! What a proof is for: the context bound into every transcript.

use super::transcript::ZkTranscript;
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::hash::validate_domain;

/// Longest subject identifier of a [`ProofContext`], in bytes.
pub const MAX_CONTEXT_SUBJECT_LEN: usize = 1024;
/// Shortest verifier nonce accepted by [`ProofContext::with_nonce`], in
/// bytes.
pub const MIN_NONCE_LEN: usize = 16;
/// Longest verifier nonce, in bytes.
pub const MAX_NONCE_LEN: usize = 255;

/// The purpose a proof is made for. Every field is hashed into the
/// Fiat-Shamir transcript, so a proof made under one context is rejected
/// under any other.
///
/// * `domain`: the purpose, a tag of the form
///   `legalis/<crate-or-area>/<purpose>/v<N>` (1 to 255 bytes of printable
///   ASCII, as everywhere in this crate).
/// * `subject`: what the proof is about, typically the identifier of the
///   statute or of the record (any bytes, at most
///   [`MAX_CONTEXT_SUBJECT_LEN`]).
/// * `nonce` (optional): a fresh random value chosen by the verifier, at
///   least [`MIN_NONCE_LEN`] bytes. With it a proof cannot be replayed: it
///   was necessarily made after the verifier chose the nonce. Without it a
///   proof is a bearer document that anyone who sees it can show again.
///
/// # Example
///
/// ```
/// use legalis_crypto::rand::random_array;
/// use legalis_crypto::zk::ProofContext;
///
/// let nonce: [u8; 32] = random_array()?;
/// let context = ProofContext::new("legalis/core/eligibility/v1", "JP-NENKIN-26")?
///     .with_nonce(nonce)?;
/// assert_eq!(context.domain(), "legalis/core/eligibility/v1");
/// assert_eq!(context.subject(), b"JP-NENKIN-26");
/// assert_eq!(context.nonce(), Some(&nonce[..]));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProofContext {
    domain: String,
    subject: Vec<u8>,
    nonce: Option<Vec<u8>>,
}

impl ProofContext {
    /// A context for `domain` about `subject`, without a nonce.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid domain tag;
    /// [`CryptoError::LimitExceeded`] for a subject longer than
    /// [`MAX_CONTEXT_SUBJECT_LEN`].
    pub fn new(domain: &str, subject: impl AsRef<[u8]>) -> Result<Self> {
        validate_domain(domain)?;
        let subject = subject.as_ref();
        if subject.len() > MAX_CONTEXT_SUBJECT_LEN {
            return Err(CryptoError::limit(format!(
                "a proof context subject of {} bytes exceeds the limit of {MAX_CONTEXT_SUBJECT_LEN}",
                subject.len()
            )));
        }
        Ok(Self {
            domain: domain.to_owned(),
            subject: subject.to_vec(),
            nonce: None,
        })
    }

    /// Adds the verifier's nonce.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the nonce is shorter than
    /// [`MIN_NONCE_LEN`] or longer than [`MAX_NONCE_LEN`].
    pub fn with_nonce(mut self, nonce: impl AsRef<[u8]>) -> Result<Self> {
        let nonce = nonce.as_ref();
        if nonce.len() < MIN_NONCE_LEN || nonce.len() > MAX_NONCE_LEN {
            return Err(CryptoError::malformed(
                "zk proof context",
                format!(
                    "a nonce must be {MIN_NONCE_LEN}..={MAX_NONCE_LEN} bytes, found {}",
                    nonce.len()
                ),
            ));
        }
        self.nonce = Some(nonce.to_vec());
        Ok(self)
    }

    /// The purpose tag.
    #[must_use]
    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// The subject identifier.
    #[must_use]
    pub fn subject(&self) -> &[u8] {
        &self.subject
    }

    /// The verifier's nonce, if any.
    #[must_use]
    pub fn nonce(&self) -> Option<&[u8]> {
        self.nonce.as_deref()
    }

    /// Absorbs the context: four items, in this order.
    pub(crate) fn absorb(&self, transcript: &mut ZkTranscript) {
        transcript.append_bytes("context-domain", self.domain.as_bytes());
        transcript.append_bytes("context-subject", &self.subject);
        transcript.append_u64("context-nonce-present", u64::from(self.nonce.is_some()));
        transcript.append_bytes("context-nonce", self.nonce.as_deref().unwrap_or_default());
    }

    /// Appends the encoding: `u8` length + domain, `u16` length + subject,
    /// a presence byte and `u8` length + nonce.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) -> Result<()> {
        let too_long = || CryptoError::Internal {
            context: "proof context field length",
        };
        out.push(u8::try_from(self.domain.len()).map_err(|_| too_long())?);
        out.extend_from_slice(self.domain.as_bytes());
        out.extend_from_slice(
            &u16::try_from(self.subject.len())
                .map_err(|_| too_long())?
                .to_be_bytes(),
        );
        out.extend_from_slice(&self.subject);
        match &self.nonce {
            None => out.push(0),
            Some(nonce) => {
                out.push(1);
                out.push(u8::try_from(nonce.len()).map_err(|_| too_long())?);
                out.extend_from_slice(nonce);
            }
        }
        Ok(())
    }

    /// Reads the encoding written by [`ProofContext::encode`].
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self> {
        let domain_len = usize::from(r.u8()?);
        let domain = std::str::from_utf8(r.take(domain_len)?)
            .map_err(|_| CryptoError::malformed("zk proof context", "domain is not ASCII"))?;
        let subject_len = usize::from(r.u16()?);
        if subject_len > MAX_CONTEXT_SUBJECT_LEN {
            return Err(CryptoError::malformed(
                "zk proof context",
                "subject longer than the limit",
            ));
        }
        let context = Self::new(domain, r.take(subject_len)?)?;
        match r.u8()? {
            0 => Ok(context),
            1 => {
                let nonce_len = usize::from(r.u8()?);
                context.with_nonce(r.take(nonce_len)?)
            }
            other => Err(CryptoError::malformed(
                "zk proof context",
                format!("the nonce marker is 0 or 1, found {other}"),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAMILY: &str = "legalis-crypto/zk/test/v1";

    fn challenge(context: &ProofContext) -> curve25519_dalek::scalar::Scalar {
        let mut t = ZkTranscript::new(FAMILY, "context").unwrap();
        context.absorb(&mut t);
        t.challenge_scalar("c").unwrap()
    }

    #[test]
    fn every_field_separates_transcripts() {
        let base = ProofContext::new("legalis/test/a/v1", "statute-1").unwrap();
        let other_domain = ProofContext::new("legalis/test/b/v1", "statute-1").unwrap();
        let other_subject = ProofContext::new("legalis/test/a/v1", "statute-2").unwrap();
        let with_nonce = base.clone().with_nonce([7u8; 16]).unwrap();
        let other_nonce = base.clone().with_nonce([8u8; 16]).unwrap();
        // A nonce of zero bytes is still different from no nonce.
        let zero_nonce = base.clone().with_nonce([0u8; 16]).unwrap();
        let all = [
            challenge(&base),
            challenge(&other_domain),
            challenge(&other_subject),
            challenge(&with_nonce),
            challenge(&other_nonce),
            challenge(&zero_nonce),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_eq!(challenge(&base), challenge(&base.clone()));
    }

    #[test]
    fn construction_is_validated() {
        assert!(ProofContext::new("", "x").unwrap_err().is_malformed());
        assert!(ProofContext::new("has space", "x").is_err());
        assert!(ProofContext::new("legalis/x/v1", "").is_ok());
        assert!(
            ProofContext::new("legalis/x/v1", vec![0u8; MAX_CONTEXT_SUBJECT_LEN + 1])
                .unwrap_err()
                .is_limit_exceeded()
        );
        let c = ProofContext::new("legalis/x/v1", "s").unwrap();
        assert!(c.clone().with_nonce([0u8; 15]).unwrap_err().is_malformed());
        assert!(c.clone().with_nonce([0u8; 256]).is_err());
        assert!(c.clone().with_nonce([0u8; 255]).is_ok());
        assert_eq!(c.nonce(), None);
    }

    #[test]
    fn encoding_round_trips_and_is_strict() {
        let plain = ProofContext::new("legalis/x/v1", [0u8, 1, 2]).unwrap();
        let fresh = plain.clone().with_nonce([9u8; 32]).unwrap();
        for context in [&plain, &fresh] {
            let mut bytes = Vec::new();
            context.encode(&mut bytes).unwrap();
            let mut r = Reader::new("test", &bytes);
            assert_eq!(&ProofContext::decode(&mut r).unwrap(), context);
            r.finish().unwrap();
            for cut in 0..bytes.len() {
                let mut r = Reader::new("test", &bytes[..cut]);
                assert!(ProofContext::decode(&mut r).is_err(), "cut {cut}");
            }
        }
        let mut bytes = Vec::new();
        plain.encode(&mut bytes).unwrap();
        let last = bytes.len() - 1;
        bytes[last] = 2;
        assert!(ProofContext::decode(&mut Reader::new("test", &bytes)).is_err());
        // A short nonce is refused when read back, too.
        bytes[last] = 1;
        bytes.push(3);
        bytes.extend_from_slice(&[1, 2, 3]);
        assert!(ProofContext::decode(&mut Reader::new("test", &bytes)).is_err());
    }
}
