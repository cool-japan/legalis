//! Disclosures: chosen fields of a committed record, with their salts and
//! inclusion proofs, verified against the issuer-signed root.

use std::collections::BTreeSet;
use std::fmt;
use std::time::SystemTime;

use super::hash::{COMMIT_FORMAT_VERSION, MAX_COMMITTED_VALUE_LEN, SALT_LEN};
use super::record::{MAX_ROOT_BYTES, SignedRecordRoot, WHAT, check_field_name, field_commitment};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::hash::Digest;
use crate::merkle::{MAX_PROOF_LEN, leaf_hash, verify_inclusion};
use crate::sign::{PublicKeyId, TrustStore};

/// Magic bytes of an encoded [`Disclosure`]: `"LGCD"`.
pub const DISCLOSURE_MAGIC: [u8; 4] = *b"LGCD";

/// One revealed field: its position, name, value, salt and the Merkle path
/// from its commitment to the signed root.
#[derive(Clone, PartialEq, Eq)]
pub struct DisclosedField {
    index: u32,
    name: String,
    value: Vec<u8>,
    salt: [u8; SALT_LEN],
    path: Vec<Digest<32>>,
}

impl DisclosedField {
    pub(crate) fn new(
        index: u32,
        name: String,
        value: Vec<u8>,
        salt: [u8; SALT_LEN],
        path: Vec<Digest<32>>,
    ) -> Self {
        Self {
            index,
            name,
            value,
            salt,
            path,
        }
    }

    /// Position of the field in the record (zero-based).
    #[must_use]
    pub fn index(&self) -> u32 {
        self.index
    }

    /// The field name (as claimed; authenticated by
    /// [`Disclosure::verify`]).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The field value (as claimed; authenticated by
    /// [`Disclosure::verify`]).
    #[must_use]
    pub fn value(&self) -> &[u8] {
        &self.value
    }
}

impl fmt::Debug for DisclosedField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "DisclosedField(#{} {:?}, {} bytes)",
            self.index,
            self.name,
            self.value.len()
        )
    }
}

/// A selective disclosure: the signed root of a record and some of its
/// fields, each with the salt that opens its commitment and its inclusion
/// proof. The other fields stay hidden: neither their names nor their
/// values nor their lengths appear, only their number.
///
/// # Byte layout (version 1)
///
/// | Field | Size |
/// |---|---|
/// | magic `"LGCD"`, version `0x01` | 5 |
/// | `u32` length and the [`SignedRecordRoot`] encoding | 4 + r |
/// | `u32` number of disclosed fields | 4 |
/// | per field, in strictly increasing index order: | |
/// | &nbsp; index (`u32`) | 4 |
/// | &nbsp; `u16` name length and UTF-8 name | 2 + n |
/// | &nbsp; `u32` value length and value | 4 + v |
/// | &nbsp; salt | 32 |
/// | &nbsp; `u8` path length and the path digests | 1 + 32·p |
///
/// Text form (`Display`, `FromStr`, serde): unpadded base64url.
///
/// # Example
///
/// See [`super::RecordBuilder`].
#[derive(Clone, PartialEq, Eq)]
pub struct Disclosure {
    root: SignedRecordRoot,
    fields: Vec<DisclosedField>,
}

/// The fields of a [`Disclosure`] that verified, with the issuer that
/// signed the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedDisclosure {
    issuer: PublicKeyId,
    context: String,
    field_count: u32,
    fields: Vec<DisclosedField>,
}

impl VerifiedDisclosure {
    /// The key that signed the record root.
    #[must_use]
    pub fn issuer(&self) -> PublicKeyId {
        self.issuer
    }

    /// The record's context.
    #[must_use]
    pub fn context(&self) -> &str {
        &self.context
    }

    /// Number of fields in the record, disclosed or not.
    #[must_use]
    pub fn field_count(&self) -> u32 {
        self.field_count
    }

    /// The value of the disclosed field `name`, or `None` if it was not
    /// disclosed.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_slice())
    }

    /// The disclosed fields in record order: `(index, name, value)`.
    pub fn fields(&self) -> impl Iterator<Item = (u32, &str, &[u8])> {
        self.fields
            .iter()
            .map(|f| (f.index, f.name.as_str(), f.value.as_slice()))
    }
}

impl Disclosure {
    /// Builds a disclosure, checking the structural rules of the encoding.
    pub(crate) fn new(root: SignedRecordRoot, fields: Vec<DisclosedField>) -> Result<Self> {
        check_fields(&root, &fields)?;
        Ok(Self { root, fields })
    }

    /// Builds a disclosure without the structural checks, so that tests can
    /// show that [`Disclosure::from_bytes`] and [`Disclosure::verify`]
    /// refuse what the checks would refuse.
    #[cfg(test)]
    pub(crate) fn assemble_for_tests(root: SignedRecordRoot, fields: Vec<DisclosedField>) -> Self {
        Self { root, fields }
    }

    /// The signed root the fields claim to belong to.
    #[must_use]
    pub fn root(&self) -> &SignedRecordRoot {
        &self.root
    }

    /// The disclosed fields, unverified.
    #[must_use]
    pub fn field_proofs(&self) -> &[DisclosedField] {
        &self.fields
    }

    /// Verifies the disclosure:
    ///
    /// 1. the record's context equals `expected_context` (a disclosure of
    ///    one kind of record is never accepted as another kind);
    /// 2. the root signature verifies with `trust` as of `at`;
    /// 3. every disclosed field's commitment — over the context, its index,
    ///    name, salt and value — is included in the signed root at its
    ///    index.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] for another context, a bad
    /// signature or a field that does not belong to the root (including a
    /// renamed, moved or altered field); [`CryptoError::KeyNotFound`] /
    /// [`CryptoError::KeyUnusable`] from the trust store;
    /// [`CryptoError::Malformed`] for a structurally invalid disclosure.
    pub fn verify(
        &self,
        trust: &TrustStore,
        at: SystemTime,
        expected_context: &str,
    ) -> Result<VerifiedDisclosure> {
        if self.root.context() != expected_context {
            return Err(CryptoError::verification(
                "disclosure is for another record context",
            ));
        }
        check_fields(&self.root, &self.fields)?;
        let issuer = self.root.verify(trust, at)?;
        let size = u64::from(self.root.field_count());
        let root = self.root.merkle_root();
        for f in &self.fields {
            let c = field_commitment(
                self.root.context(),
                u64::from(f.index),
                &f.name,
                &f.salt,
                &f.value,
            )?;
            verify_inclusion(
                &leaf_hash(c.as_bytes()),
                u64::from(f.index),
                size,
                &f.path,
                &root,
            )
            .map_err(|e| {
                if e.is_verification_failure() {
                    CryptoError::verification("disclosed field")
                } else {
                    e
                }
            })?;
        }
        Ok(VerifiedDisclosure {
            issuer,
            context: self.root.context().to_owned(),
            field_count: self.root.field_count(),
            fields: self.fields.clone(),
        })
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let root = self.root.to_bytes();
        let mut out = Vec::with_capacity(64 + root.len());
        out.extend_from_slice(&DISCLOSURE_MAGIC);
        out.push(COMMIT_FORMAT_VERSION);
        out.extend_from_slice(&(root.len() as u32).to_be_bytes());
        out.extend_from_slice(&root);
        out.extend_from_slice(&(self.fields.len() as u32).to_be_bytes());
        for f in &self.fields {
            out.extend_from_slice(&f.index.to_be_bytes());
            out.extend_from_slice(&(f.name.len() as u16).to_be_bytes());
            out.extend_from_slice(f.name.as_bytes());
            out.extend_from_slice(&(f.value.len() as u32).to_be_bytes());
            out.extend_from_slice(&f.value);
            out.extend_from_slice(&f.salt);
            out.push(f.path.len() as u8);
            for d in &f.path {
                out.extend_from_slice(d.as_bytes());
            }
        }
        out
    }

    /// Parses the encoded form. Nothing is verified cryptographically here.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding, fields out of order or
    /// repeated, an index outside the record or an over-long path;
    /// [`CryptoError::UnsupportedVersion`] / [`CryptoError::UnsupportedAlgorithm`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("disclosure", bytes);
        r.header(&DISCLOSURE_MAGIC, COMMIT_FORMAT_VERSION)?;
        let root = SignedRecordRoot::from_bytes(r.bytes_u32(MAX_ROOT_BYTES)?)?;
        let count = r.u32()?;
        if count > root.field_count() {
            return Err(CryptoError::malformed(
                WHAT,
                "more disclosed fields than the record has",
            ));
        }
        let mut fields = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let index = r.u32()?;
            let len = usize::from(r.u16()?);
            let name = std::str::from_utf8(r.take(len)?)
                .map_err(|_| CryptoError::malformed(WHAT, "field name is not UTF-8"))?
                .to_owned();
            let value = r.bytes_u32(MAX_COMMITTED_VALUE_LEN)?.to_vec();
            let salt = r.array::<SALT_LEN>()?;
            let path_len = usize::from(r.u8()?);
            if path_len > MAX_PROOF_LEN {
                return Err(CryptoError::malformed(WHAT, "inclusion path too long"));
            }
            let mut path = Vec::with_capacity(path_len);
            for _ in 0..path_len {
                path.push(Digest::from_bytes(r.array()?));
            }
            fields.push(DisclosedField {
                index,
                name,
                value,
                salt,
                path,
            });
        }
        r.finish()?;
        Self::new(root, fields)
    }
}

/// Structural rules: indices strictly increasing and inside the record,
/// names valid and distinct, paths not over-long, values bounded.
fn check_fields(root: &SignedRecordRoot, fields: &[DisclosedField]) -> Result<()> {
    let mut names = BTreeSet::new();
    let mut last: Option<u32> = None;
    for f in fields {
        if f.index >= root.field_count() {
            return Err(CryptoError::malformed(
                WHAT,
                "field index outside the record",
            ));
        }
        if last.is_some_and(|l| f.index <= l) {
            return Err(CryptoError::malformed(
                WHAT,
                "disclosed fields must be in strictly increasing index order",
            ));
        }
        last = Some(f.index);
        check_field_name(&f.name)?;
        if !names.insert(f.name.as_str()) {
            return Err(CryptoError::malformed(WHAT, "a field name appears twice"));
        }
        if f.path.len() > MAX_PROOF_LEN || f.value.len() > MAX_COMMITTED_VALUE_LEN {
            return Err(CryptoError::malformed(WHAT, "field proof out of bounds"));
        }
    }
    Ok(())
}

impl fmt::Debug for Disclosure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Disclosure({:?}, {} of {} fields)",
            self.root,
            self.fields.len(),
            self.root.field_count()
        )
    }
}

base64url_text_impls!(Disclosure, "a base64url-encoded selective disclosure");
