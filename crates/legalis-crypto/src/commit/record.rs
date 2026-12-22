//! Committed records: one salted commitment per named field, a Merkle root
//! over them, and the issuer's signature on the root.

use std::collections::BTreeSet;
use std::fmt;
use std::time::SystemTime;

use zeroize::Zeroizing;

use super::disclosure::{DisclosedField, Disclosure};
use super::hash::{COMMIT_FORMAT_VERSION, MAX_COMMITTED_VALUE_LEN, SALT_LEN};
use crate::codec::{Reader, base64url_text_impls, put_bytes_u32};
use crate::error::{CryptoError, Result};
use crate::hash::{Digest, Transcript, validate_domain};
use crate::merkle::MerkleTree;
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;
use crate::sign::{PublicKeyId, Signature, Signer, TrustStore};

/// The signature context of a record root. No other signature made with
/// the issuer's key verifies as a record root.
pub const RECORD_ROOT_CONTEXT: &str = "legalis-crypto/commit/record-root/v1";
/// Transcript domain of a field commitment.
pub const FIELD_COMMITMENT_DOMAIN: &str = "legalis-crypto/commit/disclosure-field/v1";
/// Magic bytes of an encoded [`SignedRecordRoot`]: `"LGCR"`.
pub const RECORD_ROOT_MAGIC: [u8; 4] = *b"LGCR";
/// Magic bytes of an encoded [`SignedRecord`] (secret): `"LGCH"`.
pub const SIGNED_RECORD_MAGIC: [u8; 4] = *b"LGCH";
/// Most fields in one record.
pub const MAX_RECORD_FIELDS: usize = 4096;
/// Longest field name, in bytes.
pub const MAX_FIELD_NAME_LEN: usize = 128;

/// Longest encoded signature accepted inside a record root.
const MAX_SIGNATURE_BYTES: usize = 16 * 1024;
/// Longest encoded record root accepted inside another encoding.
pub(crate) const MAX_ROOT_BYTES: usize = 32 * 1024;

pub(crate) const WHAT: &str = "committed record";

/// Checks a field name: 1 to [`MAX_FIELD_NAME_LEN`] bytes of UTF-8 without
/// control characters.
pub(crate) fn check_field_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > MAX_FIELD_NAME_LEN {
        return Err(CryptoError::malformed(
            WHAT,
            format!("field names must be 1..={MAX_FIELD_NAME_LEN} bytes"),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(CryptoError::malformed(
            WHAT,
            "field names must not contain control characters",
        ));
    }
    Ok(())
}

/// The commitment of field `index`:
/// SHA-256 transcript under [`FIELD_COMMITMENT_DOMAIN`] with the fields
/// `record-context`, `index` (u64), `name`, `salt` and `value`.
pub(crate) fn field_commitment(
    context: &str,
    index: u64,
    name: &str,
    salt: &[u8; SALT_LEN],
    value: &[u8],
) -> Result<Digest<32>> {
    let mut t = Transcript::new(FIELD_COMMITMENT_DOMAIN)?;
    t.append("record-context", context.as_bytes())
        .append_u64("index", index)
        .append("name", name.as_bytes())
        .append("salt", salt)
        .append("value", value);
    t.finalize_sha256()
}

/// One field of a committed record, held by the issuer and the holder.
#[derive(Clone)]
pub(crate) struct FieldSecret {
    pub(crate) name: String,
    pub(crate) value: Zeroizing<Vec<u8>>,
    pub(crate) salt: Zeroizing<[u8; SALT_LEN]>,
}

/// Collects the named fields of a record, in order.
///
/// Field order is significant: the position of a field is part of its
/// commitment.
///
/// # Example
///
/// ```
/// use std::time::SystemTime;
/// use legalis_crypto::commit::RecordBuilder;
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
///
/// let issuer = SigningKey::generate(SignatureAlgorithm::default())?;
/// let mut trust = TrustStore::new();
/// trust.insert(issuer.public_key().clone(), Validity::unbounded())?;
///
/// let record = RecordBuilder::new("legalis/audit/case-file/v1")?
///     .field("case", b"2026-W-117")?
///     .field("claimant", b"Hanako Yamada")?
///     .field("decision", b"granted")?
///     .build()?
///     .sign(&issuer)?;
///
/// // Reveal only the decision; the other fields stay hidden.
/// let disclosure = record.disclose(&["decision"])?;
/// let verified = disclosure.verify(&trust, SystemTime::now(), "legalis/audit/case-file/v1")?;
/// assert_eq!(verified.get("decision"), Some(&b"granted"[..]));
/// assert_eq!(verified.get("claimant"), None);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone)]
pub struct RecordBuilder {
    context: String,
    fields: Vec<(String, Zeroizing<Vec<u8>>)>,
    names: BTreeSet<String>,
}

impl RecordBuilder {
    /// Starts a record for the purpose named by `context` (a domain tag such
    /// as `legalis/audit/record/v1`). The context is bound into every field
    /// commitment and into the signed root.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid domain tag.
    pub fn new(context: &str) -> Result<Self> {
        validate_domain(context)?;
        Ok(Self {
            context: context.to_owned(),
            fields: Vec::new(),
            names: BTreeSet::new(),
        })
    }

    /// Appends a field.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an invalid or repeated name;
    /// [`CryptoError::LimitExceeded`] past [`MAX_RECORD_FIELDS`] fields or
    /// for a value over 16 MiB.
    pub fn field(mut self, name: &str, value: &[u8]) -> Result<Self> {
        check_field_name(name)?;
        if value.len() > MAX_COMMITTED_VALUE_LEN {
            return Err(CryptoError::limit("record field value longer than 16 MiB"));
        }
        if self.fields.len() >= MAX_RECORD_FIELDS {
            return Err(CryptoError::limit("too many record fields"));
        }
        if !self.names.insert(name.to_owned()) {
            return Err(CryptoError::malformed(
                WHAT,
                format!("field {name:?} appears twice"),
            ));
        }
        self.fields
            .push((name.to_owned(), Zeroizing::new(value.to_vec())));
        Ok(self)
    }

    /// Appends a field whose value is the RFC 8785 canonical JSON of
    /// `value`, so that equal JSON values always commit to equal bytes.
    ///
    /// # Errors
    ///
    /// As [`RecordBuilder::field`], and the errors of
    /// [`crate::canonical::canonicalize_value`].
    pub fn json_field(self, name: &str, value: &serde_json::Value) -> Result<Self> {
        let text = Zeroizing::new(crate::canonical::canonicalize_value(value)?);
        self.field(name, text.as_bytes())
    }

    /// Commits every field with fresh salts from the system CSPRNG.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a record without fields;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn build(self) -> Result<CommittedRecord> {
        self.build_with(&mut SystemRandom)
    }

    /// As [`RecordBuilder::build`], drawing the salts from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`RecordBuilder::build`].
    pub fn build_with(self, rng: &mut dyn SecureRandom) -> Result<CommittedRecord> {
        if self.fields.is_empty() {
            return Err(CryptoError::malformed(
                WHAT,
                "a record needs at least one field",
            ));
        }
        let mut fields = Vec::with_capacity(self.fields.len());
        for (name, value) in self.fields {
            let mut salt = Zeroizing::new([0u8; SALT_LEN]);
            rng.fill_bytes(salt.as_mut_slice())?;
            fields.push(FieldSecret { name, value, salt });
        }
        CommittedRecord::from_fields(self.context, fields)
    }
}

impl fmt::Debug for RecordBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "RecordBuilder({}, {} fields, redacted)",
            self.context,
            self.fields.len()
        )
    }
}

/// A record whose fields are committed but whose root is not yet signed.
///
/// Secret: it holds the values and salts. Produced by
/// [`RecordBuilder::build`], turned into a [`SignedRecord`] by
/// [`CommittedRecord::sign`].
pub struct CommittedRecord {
    context: String,
    fields: Vec<FieldSecret>,
    tree: MerkleTree,
}

impl CommittedRecord {
    pub(crate) fn from_fields(context: String, fields: Vec<FieldSecret>) -> Result<Self> {
        let mut tree = MerkleTree::new();
        for (i, f) in fields.iter().enumerate() {
            let c = field_commitment(&context, i as u64, &f.name, &f.salt, &f.value)?;
            tree.push(c.as_bytes());
        }
        Ok(Self {
            context,
            fields,
            tree,
        })
    }

    /// The record's context.
    #[must_use]
    pub fn context(&self) -> &str {
        &self.context
    }

    /// The Merkle root over the field commitments.
    #[must_use]
    pub fn merkle_root(&self) -> Digest<32> {
        self.tree.root()
    }

    /// Number of fields.
    #[must_use]
    pub fn field_count(&self) -> usize {
        self.fields.len()
    }

    /// Signs the root with `signer` under [`RECORD_ROOT_CONTEXT`].
    ///
    /// # Errors
    ///
    /// The signer's errors.
    pub fn sign(self, signer: &dyn Signer) -> Result<SignedRecord> {
        let tbs = root_tbs(&self.context, self.fields.len(), &self.tree.root())?;
        let signature = signer.sign(RECORD_ROOT_CONTEXT, &tbs)?;
        let root = SignedRecordRoot {
            context: self.context.clone(),
            field_count: self.fields.len() as u32,
            merkle_root: self.tree.root(),
            signature,
            tbs,
        };
        Ok(SignedRecord { record: self, root })
    }
}

impl fmt::Debug for CommittedRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "CommittedRecord({}, {} fields, root {}, redacted)",
            self.context,
            self.fields.len(),
            self.tree.root()
        )
    }
}

/// The signed bytes of a record root: everything of the encoding before
/// the signature field.
fn root_tbs(context: &str, field_count: usize, root: &Digest<32>) -> Result<Vec<u8>> {
    let ctx_len = u8::try_from(context.len())
        .map_err(|_| CryptoError::malformed(WHAT, "context longer than 255 bytes"))?;
    let count = u32::try_from(field_count)
        .ok()
        .filter(|&n| n as usize <= MAX_RECORD_FIELDS)
        .ok_or_else(|| CryptoError::limit("too many record fields"))?;
    let mut out = Vec::with_capacity(48 + context.len());
    out.extend_from_slice(&RECORD_ROOT_MAGIC);
    out.push(COMMIT_FORMAT_VERSION);
    out.push(ctx_len);
    out.extend_from_slice(context.as_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(root.as_bytes());
    Ok(out)
}

/// The issuer-signed head of a committed record: its context, its number of
/// fields and the Merkle root over the field commitments.
///
/// # Byte layout (version 1)
///
/// | Field | Size |
/// |---|---|
/// | magic `"LGCR"` | 4 |
/// | version `0x01` | 1 |
/// | context length, context (a domain tag) | 1 + n |
/// | field count, big-endian | 4 |
/// | Merkle root (RFC 6962, over the 32-byte field commitments) | 32 |
/// | signature length (big-endian) and encoded [`Signature`] | 4 + s |
///
/// The signature is over every byte before the signature length, under the
/// context [`RECORD_ROOT_CONTEXT`]. Text form: unpadded base64url.
#[derive(Clone, PartialEq, Eq)]
pub struct SignedRecordRoot {
    context: String,
    field_count: u32,
    merkle_root: Digest<32>,
    signature: Signature,
    /// The signed prefix of the encoding (magic through root).
    tbs: Vec<u8>,
}

impl SignedRecordRoot {
    /// The record's context.
    #[must_use]
    pub fn context(&self) -> &str {
        &self.context
    }

    /// Number of fields of the record (disclosed or not).
    #[must_use]
    pub fn field_count(&self) -> u32 {
        self.field_count
    }

    /// The Merkle root over the field commitments.
    #[must_use]
    pub fn merkle_root(&self) -> Digest<32> {
        self.merkle_root
    }

    /// The id of the key that signed the root (as written in the signature;
    /// authenticated only by [`SignedRecordRoot::verify`]).
    #[must_use]
    pub fn signer(&self) -> PublicKeyId {
        self.signature.key_id()
    }

    /// The issuer's signature.
    #[must_use]
    pub fn signature(&self) -> &Signature {
        &self.signature
    }

    /// Verifies the issuer's signature with `trust` as of `at` and returns
    /// the issuer's key id.
    ///
    /// # Errors
    ///
    /// As [`TrustStore::verify_at`].
    pub fn verify(&self, trust: &TrustStore, at: SystemTime) -> Result<PublicKeyId> {
        trust.verify_at(at, RECORD_ROOT_CONTEXT, &self.tbs, &self.signature)
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.tbs.clone();
        let sig = self.signature.to_bytes();
        out.extend_from_slice(&(sig.len() as u32).to_be_bytes());
        out.extend_from_slice(&sig);
        out
    }

    /// Parses the encoded form. The signature is not verified here.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] / [`CryptoError::UnsupportedVersion`] /
    /// [`CryptoError::UnsupportedAlgorithm`] for a bad encoding.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("signed record root", bytes);
        r.header(&RECORD_ROOT_MAGIC, COMMIT_FORMAT_VERSION)?;
        let ctx_len = usize::from(r.u8()?);
        let context = std::str::from_utf8(r.take(ctx_len)?)
            .map_err(|_| CryptoError::malformed(WHAT, "context is not UTF-8"))?
            .to_owned();
        validate_domain(&context)?;
        let field_count = r.u32()?;
        if field_count == 0 || field_count as usize > MAX_RECORD_FIELDS {
            return Err(CryptoError::malformed(WHAT, "field count out of range"));
        }
        let merkle_root = Digest::from_bytes(r.array()?);
        let tbs = bytes[..r.position()].to_vec();
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_BYTES)?)?;
        r.finish()?;
        Ok(Self {
            context,
            field_count,
            merkle_root,
            signature,
            tbs,
        })
    }
}

impl fmt::Debug for SignedRecordRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SignedRecordRoot({}, {} fields, root {}, signer {})",
            self.context,
            self.field_count,
            self.merkle_root,
            self.signer()
        )
    }
}

base64url_text_impls!(SignedRecordRoot, "a base64url-encoded signed record root");

/// A committed record with its signed root: what the holder keeps in order
/// to make disclosures. Secret (values and salts); zeroised on drop,
/// redacted in `Debug`.
///
/// Secret byte layout of [`SignedRecord::to_secret_bytes`] (version 1):
/// magic `"LGCH"`, version `0x01`, `u32` length and the
/// [`SignedRecordRoot`] encoding, `u32` field count, then per field: `u16`
/// name length and name, 32-byte salt, `u32` value length and value.
/// Parsing recomputes the Merkle root and refuses a record that does not
/// match its signed root.
pub struct SignedRecord {
    record: CommittedRecord,
    root: SignedRecordRoot,
}

impl SignedRecord {
    /// The signed root.
    #[must_use]
    pub fn root(&self) -> &SignedRecordRoot {
        &self.root
    }

    /// The field names, in record order.
    pub fn field_names(&self) -> impl Iterator<Item = &str> {
        self.record.fields.iter().map(|f| f.name.as_str())
    }

    /// The value of field `name`.
    #[must_use]
    pub fn value(&self, name: &str) -> Option<&[u8]> {
        self.record
            .fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.value.as_slice())
    }

    /// A disclosure of the named fields (in any order; they are written in
    /// record order). Every other field stays hidden.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a name that is not a field of the
    /// record or that is named twice.
    pub fn disclose(&self, names: &[&str]) -> Result<Disclosure> {
        let wanted: BTreeSet<&str> = names.iter().copied().collect();
        if wanted.len() != names.len() {
            return Err(CryptoError::malformed(WHAT, "a field is named twice"));
        }
        for name in &wanted {
            if !self.record.fields.iter().any(|f| f.name == *name) {
                return Err(CryptoError::malformed(
                    WHAT,
                    format!("the record has no field {name:?}"),
                ));
            }
        }
        let size = self.record.tree.len();
        let mut out = Vec::with_capacity(wanted.len());
        for (i, f) in self.record.fields.iter().enumerate() {
            if !wanted.contains(f.name.as_str()) {
                continue;
            }
            let proof = self.record.tree.inclusion_proof(i as u64, size)?;
            out.push(DisclosedField::new(
                i as u32,
                f.name.clone(),
                f.value.to_vec(),
                *f.salt,
                proof.path().to_vec(),
            ));
        }
        Disclosure::new(self.root.clone(), out)
    }

    /// The secret encoding (see the type documentation).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] when a length does not fit its prefix
    /// (not reachable for records built by this crate).
    pub fn to_secret_bytes(&self) -> Result<SecretBytes> {
        let mut out = Zeroizing::new(Vec::new());
        out.extend_from_slice(&SIGNED_RECORD_MAGIC);
        out.push(COMMIT_FORMAT_VERSION);
        put_bytes_u32(&mut out, &self.root.to_bytes())?;
        out.extend_from_slice(&(self.record.fields.len() as u32).to_be_bytes());
        for f in &self.record.fields {
            let len = u16::try_from(f.name.len())
                .map_err(|_| CryptoError::limit("field name too long"))?;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(f.name.as_bytes());
            out.extend_from_slice(f.salt.as_slice());
            put_bytes_u32(&mut out, &f.value)?;
        }
        Ok(SecretBytes::from_slice(&out))
    }

    /// Parses [`SignedRecord::to_secret_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad encoding or fields that do not
    /// reproduce the signed root; [`CryptoError::UnsupportedVersion`].
    pub fn from_secret_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("signed record", bytes);
        r.header(&SIGNED_RECORD_MAGIC, COMMIT_FORMAT_VERSION)?;
        let root = SignedRecordRoot::from_bytes(r.bytes_u32(MAX_ROOT_BYTES)?)?;
        let count = r.u32()? as usize;
        if count != root.field_count as usize {
            return Err(CryptoError::malformed(
                WHAT,
                "field count differs from the signed root",
            ));
        }
        let mut fields = Vec::with_capacity(count.min(MAX_RECORD_FIELDS));
        let mut names = BTreeSet::new();
        for _ in 0..count {
            let len = usize::from(r.u16()?);
            let name = std::str::from_utf8(r.take(len)?)
                .map_err(|_| CryptoError::malformed(WHAT, "field name is not UTF-8"))?
                .to_owned();
            check_field_name(&name)?;
            if !names.insert(name.clone()) {
                return Err(CryptoError::malformed(WHAT, "a field name appears twice"));
            }
            let salt = Zeroizing::new(r.array::<SALT_LEN>()?);
            let value = Zeroizing::new(r.bytes_u32(MAX_COMMITTED_VALUE_LEN)?.to_vec());
            fields.push(FieldSecret { name, value, salt });
        }
        r.finish()?;
        let record = CommittedRecord::from_fields(root.context.clone(), fields)?;
        if record.tree.root() != root.merkle_root {
            return Err(CryptoError::malformed(
                WHAT,
                "the fields do not reproduce the signed root",
            ));
        }
        Ok(Self { record, root })
    }
}

impl fmt::Debug for SignedRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SignedRecord({:?}, redacted)", self.root)
    }
}
