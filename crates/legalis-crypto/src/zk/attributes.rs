//! Named attributes: the public commitments and the holder's openings.

use std::collections::BTreeMap;
use std::fmt;

use super::commitment::{Commitment, Opening, ZK_FORMAT_VERSION, commit_with};
use super::value::{
    AttributeKind, AttributeValue, decode_attribute_name, encode_attribute_name,
    validate_attribute_name,
};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};

/// Magic bytes of encoded [`CommittedAttributes`]: `"LGZA"`.
pub const ATTRIBUTES_MAGIC: [u8; 4] = *b"LGZA";

/// Largest number of attributes in one set.
pub const MAX_ATTRIBUTES: usize = 256;

const WHAT: &str = "zk committed attributes";

/// The public side of a set of attributes: for every name, the kind of the
/// value and the commitment that hides it. This is what a verifier holds.
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZA"` |
/// | version | 1 | `0x01` |
/// | count | 2 | number of attributes, big-endian, at most [`MAX_ATTRIBUTES`] |
/// | per attribute | | name (`u8` length + UTF-8), kind (1 or 2 bytes), commitment (32 bytes) |
///
/// Attributes are in ascending order of name (bytewise), each name once.
/// Text form (`Display`, `FromStr`, serde): unpadded base64url.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{AttributeKind, CommittedAttributes, Witness};
///
/// let mut witness = Witness::new();
/// witness.commit("age", 34u64)?;
/// witness.commit("country", "JP")?;
///
/// let public: CommittedAttributes = witness.commitments();
/// assert_eq!(public.len(), 2);
/// assert_eq!(public.get("age").map(|(kind, _)| kind), Some(AttributeKind::Unsigned));
/// let wire = public.to_bytes();
/// assert_eq!(CommittedAttributes::from_bytes(&wire)?, public);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommittedAttributes {
    entries: BTreeMap<String, (AttributeKind, Commitment)>,
}

impl CommittedAttributes {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an attribute.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid name or kind, a name
    /// that is already present, or the identity element as commitment (it
    /// could not be parsed back); [`CryptoError::LimitExceeded`] beyond
    /// [`MAX_ATTRIBUTES`].
    pub fn insert(
        &mut self,
        name: impl Into<String>,
        kind: AttributeKind,
        commitment: Commitment,
    ) -> Result<()> {
        let name = name.into();
        validate_attribute_name(&name)?;
        kind.validate()?;
        commitment.require_not_identity(WHAT)?;
        if self.entries.contains_key(&name) {
            return Err(CryptoError::malformed(
                WHAT,
                format!("the attribute `{name}` is already present"),
            ));
        }
        if self.entries.len() >= MAX_ATTRIBUTES {
            return Err(CryptoError::limit(format!(
                "more than {MAX_ATTRIBUTES} attributes in one set"
            )));
        }
        self.entries.insert(name, (kind, commitment));
        Ok(())
    }

    /// The kind and commitment of an attribute.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<(AttributeKind, &Commitment)> {
        self.entries.get(name).map(|(kind, c)| (*kind, c))
    }

    /// Number of attributes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when there is no attribute.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The attribute names, in ascending order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// The attributes, in ascending order of name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, AttributeKind, &Commitment)> {
        self.entries
            .iter()
            .map(|(name, (kind, c))| (name.as_str(), *kind, c))
    }

    /// Appends the count and the entries (the encoding without its
    /// header).
    pub(crate) fn encode_body(&self, out: &mut Vec<u8>) {
        // At most MAX_ATTRIBUTES (256) entries by construction.
        out.extend_from_slice(&(self.entries.len() as u16).to_be_bytes());
        for (name, (kind, commitment)) in &self.entries {
            // Names were validated on insertion: at most 128 bytes.
            out.push(name.len() as u8);
            out.extend_from_slice(name.as_bytes());
            kind.encode(out);
            out.extend_from_slice(commitment.as_bytes());
        }
    }

    /// Reads what [`CommittedAttributes::encode_body`] wrote.
    pub(crate) fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let count = usize::from(r.u16()?);
        if count > MAX_ATTRIBUTES {
            return Err(CryptoError::malformed(
                WHAT,
                format!("{count} attributes, at most {MAX_ATTRIBUTES}"),
            ));
        }
        let mut entries = BTreeMap::new();
        let mut previous: Option<String> = None;
        for _ in 0..count {
            let name = decode_attribute_name(r)?;
            if previous.as_deref().is_some_and(|p| p >= name.as_str()) {
                return Err(CryptoError::malformed(
                    WHAT,
                    "attributes must be in ascending order of name, each name once",
                ));
            }
            let kind = AttributeKind::decode(r)?;
            let commitment = Commitment::from_bytes(r.take(Commitment::LEN)?)?;
            previous = Some(name.clone());
            entries.insert(name, (kind, commitment));
        }
        Ok(Self { entries })
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for anything but a canonical encoding;
    /// [`CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&ATTRIBUTES_MAGIC, ZK_FORMAT_VERSION)?;
        let attributes = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(attributes)
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(7 + self.entries.len() * 48);
        out.extend_from_slice(&ATTRIBUTES_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        self.encode_body(&mut out);
        out
    }
}

base64url_text_impls!(
    CommittedAttributes,
    "base64url-encoded committed attributes"
);

/// The holder's side of a set of attributes: for every name, the opening
/// (value and blinding factor) of its commitment. **Secret.**
///
/// A witness is what [`prove`](super::prove) needs; the matching public
/// commitments are [`Witness::commitments`]. `Debug` shows names and kinds
/// only; the openings are zeroised when the witness is dropped.
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{AttributeValue, Witness};
///
/// let mut witness = Witness::new();
/// let commitment = witness.commit("income", AttributeValue::Amount { minor_units: 420_000, scale: 2 })?;
/// assert_eq!(witness.commitments().get("income").map(|(_, c)| *c), Some(commitment));
/// assert!(!format!("{witness:?}").contains("420000"));
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Default)]
pub struct Witness {
    entries: BTreeMap<String, (Commitment, Opening)>,
}

impl Witness {
    /// An empty witness.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Commits to `value` under `name` with randomness from the operating
    /// system and keeps the opening. Returns the commitment.
    ///
    /// # Errors
    ///
    /// As [`Witness::insert`], and [`CryptoError::RandomnessUnavailable`].
    pub fn commit(
        &mut self,
        name: impl Into<String>,
        value: impl Into<AttributeValue>,
    ) -> Result<Commitment> {
        self.commit_with(&mut SystemRandom, name, value)
    }

    /// As [`Witness::commit`], with the caller's random number generator.
    ///
    /// # Errors
    ///
    /// As [`Witness::insert`], and [`CryptoError::RandomnessUnavailable`].
    pub fn commit_with(
        &mut self,
        rng: &mut dyn SecureRandom,
        name: impl Into<String>,
        value: impl Into<AttributeValue>,
    ) -> Result<Commitment> {
        let (_, opening) = commit_with(rng, &value.into())?;
        self.insert(name, opening)
    }

    /// Adds an opening received from elsewhere (an issuer). Returns the
    /// commitment it opens.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid name, a name that is
    /// already present, or an opening of the identity element (value zero
    /// under blinding zero, which hides nothing and could not be parsed
    /// back); [`CryptoError::LimitExceeded`] beyond [`MAX_ATTRIBUTES`].
    pub fn insert(&mut self, name: impl Into<String>, opening: Opening) -> Result<Commitment> {
        let name = name.into();
        validate_attribute_name(&name)?;
        if self.entries.contains_key(&name) {
            return Err(CryptoError::malformed(
                "zk witness",
                format!("the attribute `{name}` is already present"),
            ));
        }
        if self.entries.len() >= MAX_ATTRIBUTES {
            return Err(CryptoError::limit(format!(
                "more than {MAX_ATTRIBUTES} attributes in one witness"
            )));
        }
        let commitment = opening.commitment()?;
        commitment.require_not_identity("zk witness")?;
        self.entries.insert(name, (commitment, opening));
        Ok(commitment)
    }

    /// The public commitments of every attribute of the witness.
    #[must_use]
    pub fn commitments(&self) -> CommittedAttributes {
        CommittedAttributes {
            entries: self
                .entries
                .iter()
                .map(|(name, (commitment, opening))| (name.clone(), (opening.kind(), *commitment)))
                .collect(),
        }
    }

    /// The opening of an attribute.
    #[must_use]
    pub fn opening(&self, name: &str) -> Option<&Opening> {
        self.entries.get(name).map(|(_, opening)| opening)
    }

    /// The commitment and opening of an attribute.
    pub(crate) fn entry(&self, name: &str) -> Option<(&Commitment, &Opening)> {
        self.entries.get(name).map(|(c, o)| (c, o))
    }

    /// Number of attributes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when there is no attribute.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The attribute names, in ascending order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// Appends the count and, per attribute, the name and the opening.
    pub(crate) fn encode_body(&self, out: &mut Vec<u8>) -> Result<()> {
        out.extend_from_slice(&(self.entries.len() as u16).to_be_bytes());
        for (name, (_, opening)) in &self.entries {
            encode_attribute_name(out, name)?;
            opening.encode_body(out)?;
        }
        Ok(())
    }

    /// Reads what [`Witness::encode_body`] wrote.
    pub(crate) fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let count = usize::from(r.u16()?);
        if count > MAX_ATTRIBUTES {
            return Err(CryptoError::malformed(
                "zk witness",
                format!("{count} attributes, at most {MAX_ATTRIBUTES}"),
            ));
        }
        let mut witness = Self::new();
        let mut previous: Option<String> = None;
        for _ in 0..count {
            let name = decode_attribute_name(r)?;
            if previous.as_deref().is_some_and(|p| p >= name.as_str()) {
                return Err(CryptoError::malformed(
                    "zk witness",
                    "attributes must be in ascending order of name, each name once",
                ));
            }
            let opening = Opening::decode_body(r)?;
            previous = Some(name.clone());
            witness.insert(name, opening)?;
        }
        Ok(witness)
    }
}

impl fmt::Debug for Witness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for (name, (_, opening)) in &self.entries {
            map.entry(name, &format_args!("<{}, redacted>", opening.kind()));
        }
        map.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rand::DeterministicRng;

    fn rng() -> DeterministicRng {
        DeterministicRng::from_seed([3; 32])
    }

    #[test]
    fn a_witness_and_its_commitments_agree() {
        let mut witness = Witness::new();
        let age = witness.commit_with(&mut rng(), "age", 34u64).unwrap();
        let name = witness.commit("name", "secret person").unwrap();
        assert_eq!(witness.len(), 2);
        assert!(!witness.is_empty());
        assert_eq!(witness.names().collect::<Vec<_>>(), ["age", "name"]);
        let public = witness.commitments();
        assert_eq!(public.get("age"), Some((AttributeKind::Unsigned, &age)));
        assert_eq!(public.get("name"), Some((AttributeKind::Text, &name)));
        age.verify_opening(witness.opening("age").unwrap()).unwrap();
        assert!(witness.opening("other").is_none());
        let listed: Vec<_> = public.iter().map(|(n, k, _)| (n.to_owned(), k)).collect();
        assert_eq!(
            listed,
            [
                ("age".to_owned(), AttributeKind::Unsigned),
                ("name".to_owned(), AttributeKind::Text)
            ]
        );
        // Debug shows names and kinds, never values.
        let debug = format!("{witness:?}");
        assert!(debug.contains("age") && debug.contains("unsigned") && debug.contains("redacted"));
        assert!(!debug.contains("34") && !debug.contains("secret person"));
    }

    #[test]
    fn names_are_unique_and_validated() {
        let mut witness = Witness::new();
        witness.commit("a", 1u64).unwrap();
        assert!(witness.commit("a", 2u64).unwrap_err().is_malformed());
        assert!(witness.commit("", 2u64).unwrap_err().is_malformed());
        assert!(witness.commit("line\nbreak", 2u64).is_err());
        let mut public = witness.commitments();
        let c = *public.get("a").unwrap().1;
        assert!(
            public
                .insert("a", AttributeKind::Unsigned, c)
                .unwrap_err()
                .is_malformed()
        );
        assert!(public.insert("", AttributeKind::Unsigned, c).is_err());
        assert!(
            public
                .insert("b", AttributeKind::Amount { scale: 99 }, c)
                .unwrap_err()
                .is_malformed()
        );
        for i in 1..MAX_ATTRIBUTES {
            public
                .insert(format!("n{i}"), AttributeKind::Unsigned, c)
                .unwrap();
        }
        assert!(
            public
                .insert("one-too-many", AttributeKind::Unsigned, c)
                .unwrap_err()
                .is_limit_exceeded()
        );
        assert_eq!(
            CommittedAttributes::from_bytes(&public.to_bytes()).unwrap(),
            public
        );
    }

    #[test]
    fn the_encoding_is_canonical() {
        let mut witness = Witness::new();
        witness.commit_with(&mut rng(), "b", 1u64).unwrap();
        witness.commit_with(&mut rng(), "a", "x").unwrap();
        let public = witness.commitments();
        let bytes = public.to_bytes();
        // Entries out of order, or one name twice.
        let entry_a = &bytes[7..7 + 2 + 1 + 32];
        let entry_b = &bytes[7 + 35..];
        let mut swapped = bytes[..7].to_vec();
        swapped.extend_from_slice(entry_b);
        swapped.extend_from_slice(entry_a);
        assert!(
            CommittedAttributes::from_bytes(&swapped)
                .unwrap_err()
                .is_malformed()
        );
        let mut twice = bytes[..7].to_vec();
        twice.extend_from_slice(entry_a);
        twice.extend_from_slice(entry_a);
        assert!(
            CommittedAttributes::from_bytes(&twice)
                .unwrap_err()
                .is_malformed()
        );
        // A count larger than what follows, and larger than the limit.
        let mut short = bytes.clone();
        short[6] = 3;
        assert!(CommittedAttributes::from_bytes(&short).is_err());
        let mut huge = bytes.clone();
        huge[5] = 0xff;
        assert!(
            CommittedAttributes::from_bytes(&huge)
                .unwrap_err()
                .is_malformed()
        );
        // The identity is not a commitment.
        let mut identity = bytes.clone();
        let at = bytes.len() - 32;
        identity[at..].fill(0);
        assert!(
            CommittedAttributes::from_bytes(&identity)
                .unwrap_err()
                .is_malformed()
        );
        // An empty set is a valid encoding.
        let empty = CommittedAttributes::new();
        assert!(empty.is_empty());
        assert_eq!(
            CommittedAttributes::from_bytes(&empty.to_bytes()).unwrap(),
            empty
        );

        // The witness body round-trips with the same strictness.
        let mut body = Vec::new();
        witness.encode_body(&mut body).unwrap();
        let mut r = Reader::new("test", &body);
        let decoded = Witness::decode_body(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(decoded.commitments(), public);
        for cut in 0..body.len() {
            assert!(Witness::decode_body(&mut Reader::new("test", &body[..cut])).is_err());
        }
    }
}
