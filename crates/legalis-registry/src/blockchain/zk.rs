//! Verifiable proofs for [`ZkProofManager`].
//!
//! Two kinds of proof, both checked against a [`ZkVerificationKey`] that the
//! *verifier* registered (a proof never brings its own key: a proof that
//! names the statement it proves proves nothing about the statement the
//! verifier cares about):
//!
//! - [`ZkProofType::Existence`] and [`ZkProofType::Version`]: an RFC 6962
//!   Merkle inclusion proof ([`legalis_crypto::merkle`]) that a leaf
//!   `(statute id, version, content digest)` is in a [`RegistrySnapshot`]
//!   whose root and size the key holds. This is an inclusion proof, not a
//!   zero-knowledge proof: it reveals the statute id, the version, the
//!   content digest and the sibling hashes of the path, but not the statute
//!   text or the other statutes of the snapshot.
//! - [`ZkProofType::Compliance`], [`ZkProofType::Range`] and
//!   [`ZkProofType::Ownership`]: a zero-knowledge proof
//!   ([`legalis_crypto::zk`]: Pedersen commitments in ristretto255, sigma
//!   protocols and Bulletproofs range proofs) that committed attributes
//!   satisfy the key's predicate, made for the key's context (one context
//!   domain per proof type, the statute id as subject, an optional verifier
//!   nonce against replay). The attribute values stay hidden. Sound under the
//!   discrete-logarithm assumption, so **not** post-quantum sound (hiding is
//!   unconditional); see the security model of `legalis_crypto::zk`.
//!
//! **Where the commitments come from.** A statement key holds the committed
//! attributes the proof is about. A verified statement proof shows that the
//! *committed* values satisfy the predicate, so the commitments must come
//! from a source the verifier trusts: commitments an issuer signed (for
//! example a credential checked against a `legalis_crypto` trust store), or
//! commitments the verifier recorded itself earlier (at minting or
//! registration). A key built from commitments the prover has just sent only
//! shows that the prover knows *some* values, of its own choosing, that
//! satisfy the predicate.
//!
//! `proof_data` is this crate's format, version 1:
//! `"LGRZ" || 0x01 || kind || body`, with kind 1 (inclusion: leaf index u64,
//! tree size u64, path length u8 (at most 64), path hashes, version u32,
//! content digest, all big-endian) or kind 2 (statement proof: length u32,
//! then the `legalis_crypto::zk::Proof` bytes, at most [`MAX_ZK_PROOF_BYTES`]).
//! Nothing may follow. `public_inputs` and `verification_key_hash` are
//! derived from the key and checked, so they cannot misstate what was
//! proven.

use std::collections::HashMap;

use legalis_crypto::hash::Transcript;
use legalis_crypto::merkle::{InclusionProof, MerkleTree};
use legalis_crypto::zk::{self, CommittedAttributes, Predicate, ProofContext, Statement, Witness};
use serde::{Deserialize, Serialize};

use super::{ZkProof, ZkProofManager, ZkProofType};
use crate::crypto_contexts;
use crate::error::{ServiceError, ServiceResult};

/// Magic of `proof_data`.
pub const ZK_PROOF_MAGIC: &[u8; 4] = b"LGRZ";
/// Version of the `proof_data` format.
pub const ZK_PROOF_FORMAT_VERSION: u8 = 1;
/// Magic of a snapshot leaf.
pub const SNAPSHOT_LEAF_MAGIC: &[u8; 4] = b"LGRL";
/// The most bytes of a statement proof inside `proof_data`.
pub const MAX_ZK_PROOF_BYTES: usize = 1 << 20;
/// The longest Merkle path accepted (a tree of up to 2^64 leaves).
pub const MAX_PATH_LEN: usize = 64;
/// The longest statute id in a snapshot leaf.
pub const MAX_LEAF_ID_LEN: usize = 4096;

const KIND_INCLUSION: u8 = 1;
const KIND_STATEMENT: u8 = 2;

/// The bytes of the snapshot leaf for one statute version:
/// `"LGRL" || 0x01 || id length (u32 BE) || id || version (u32 BE) ||
/// content digest (32 bytes)`. Its Merkle leaf hash is
/// `SHA-256(0x00 || leaf)` (RFC 6962).
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] for an empty id or one longer than
/// [`MAX_LEAF_ID_LEN`] bytes.
pub fn snapshot_leaf(
    statute_id: &str,
    version: u32,
    content_digest: &[u8; 32],
) -> ServiceResult<Vec<u8>> {
    if statute_id.is_empty() || statute_id.len() > MAX_LEAF_ID_LEN {
        return Err(ServiceError::invalid(format!(
            "a snapshot leaf needs a statute id of 1 to {MAX_LEAF_ID_LEN} bytes"
        )));
    }
    let mut out = Vec::with_capacity(4 + 1 + 4 + statute_id.len() + 4 + 32);
    out.extend_from_slice(SNAPSHOT_LEAF_MAGIC);
    out.push(1);
    out.extend_from_slice(&(statute_id.len() as u32).to_be_bytes());
    out.extend_from_slice(statute_id.as_bytes());
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(content_digest);
    Ok(out)
}

/// A registry snapshot: an RFC 6962 Merkle tree over statute versions, the
/// source of [`ZkProofType::Existence`] / [`ZkProofType::Version`] proofs.
#[derive(Debug, Clone, Default)]
pub struct RegistrySnapshot {
    tree: MerkleTree,
    leaves: Vec<(String, u32, [u8; 32])>,
    index: HashMap<(String, u32), u64>,
}

impl RegistrySnapshot {
    /// An empty snapshot.
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a statute version and returns its leaf index.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an invalid id
    /// ([`snapshot_leaf`]) or a statute version already in the snapshot.
    pub fn push(
        &mut self,
        statute_id: &str,
        version: u32,
        content_digest: [u8; 32],
    ) -> ServiceResult<u64> {
        let key = (statute_id.to_string(), version);
        if self.index.contains_key(&key) {
            return Err(ServiceError::invalid(format!(
                "{statute_id} version {version} is already in the snapshot"
            )));
        }
        let leaf = snapshot_leaf(statute_id, version, &content_digest)?;
        let index = self.tree.push(&leaf);
        self.leaves.push((key.0.clone(), version, content_digest));
        self.index.insert(key, index);
        Ok(index)
    }

    /// Appends `entry` with its canonical content digest
    /// ([`crypto_contexts::statute_content_digest`]).
    ///
    /// # Errors
    ///
    /// As [`Self::push`], and when the statute has no canonical digest.
    pub fn push_entry(&mut self, entry: &crate::StatuteEntry) -> ServiceResult<u64> {
        let digest = crypto_contexts::statute_content_digest(entry)?;
        let bytes: [u8; 32] = digest
            .as_bytes()
            .try_into()
            .map_err(|_| ServiceError::Internal("statute digest is not 32 bytes".to_string()))?;
        self.push(&entry.statute.id, entry.version, bytes)
    }

    /// The number of leaves.
    pub fn len(&self) -> u64 {
        self.tree.len()
    }

    /// Whether the snapshot is empty.
    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }

    /// The Merkle root.
    pub fn root(&self) -> [u8; 32] {
        self.tree.root().into_bytes()
    }

    /// The leaf index of a statute version.
    pub fn find(&self, statute_id: &str, version: u32) -> Option<u64> {
        self.index.get(&(statute_id.to_string(), version)).copied()
    }

    /// The verification key of this snapshot (root and size).
    pub fn verification_key(&self) -> ZkVerificationKey {
        ZkVerificationKey {
            inner: KeyInner::Snapshot {
                root: self.root(),
                tree_size: self.len(),
            },
        }
    }

    /// A proof that a statute version is in this snapshot:
    /// [`ZkProofType::Existence`] (public inputs: root and size) or
    /// [`ZkProofType::Version`] (also the version).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for another proof type or a statute
    /// version that is not in the snapshot.
    pub fn prove(
        &self,
        proof_type: ZkProofType,
        statute_id: &str,
        version: u32,
    ) -> ServiceResult<ZkProof> {
        if !matches!(proof_type, ZkProofType::Existence | ZkProofType::Version) {
            return Err(ServiceError::invalid(format!(
                "a snapshot proves existence or version, not {}",
                proof_type.name()
            )));
        }
        let index = self.find(statute_id, version).ok_or_else(|| {
            ServiceError::invalid(format!(
                "{statute_id} version {version} is not in the snapshot"
            ))
        })?;
        let (_, _, digest) = self
            .leaves
            .get(usize::try_from(index).map_err(|_| ServiceError::Internal("index".to_string()))?)
            .ok_or_else(|| ServiceError::Internal("snapshot index out of step".to_string()))?;
        let started = std::time::Instant::now();
        let path = self.tree.inclusion_proof(index, self.len())?;
        let mut data = header(KIND_INCLUSION);
        data.extend_from_slice(&path.leaf_index().to_be_bytes());
        data.extend_from_slice(&path.tree_size().to_be_bytes());
        // At most 64 hashes for a tree of at most 2^64 leaves.
        data.push(path.path().len() as u8);
        for hash in path.path() {
            data.extend_from_slice(hash.as_ref());
        }
        data.extend_from_slice(&version.to_be_bytes());
        data.extend_from_slice(digest);
        let key = self.verification_key();
        let public_inputs = key.public_inputs(proof_type, Some(version));
        Ok(
            ZkProof::new(proof_type, statute_id, data, public_inputs, key.key_hash()?)
                .with_generation_time(elapsed_ms(started)),
        )
    }
}

fn elapsed_ms(started: std::time::Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn header(kind: u8) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(ZK_PROOF_MAGIC);
    data.push(ZK_PROOF_FORMAT_VERSION);
    data.push(kind);
    data
}

/// The context domain of a statement proof type.
fn statement_domain(proof_type: ZkProofType) -> Option<&'static str> {
    match proof_type {
        ZkProofType::Compliance => Some(crypto_contexts::ZK_COMPLIANCE_PROOF),
        ZkProofType::Range => Some(crypto_contexts::ZK_RANGE_PROOF),
        ZkProofType::Ownership => Some(crypto_contexts::ZK_OWNERSHIP_PROOF),
        ZkProofType::Existence | ZkProofType::Version => None,
    }
}

fn type_of_domain(domain: &str) -> Option<ZkProofType> {
    [
        ZkProofType::Compliance,
        ZkProofType::Range,
        ZkProofType::Ownership,
    ]
    .into_iter()
    .find(|t| statement_domain(*t) == Some(domain))
}

#[derive(Debug, Clone, PartialEq)]
enum KeyInner {
    Snapshot {
        root: [u8; 32],
        tree_size: u64,
    },
    Statement {
        statement: Statement,
        attributes: CommittedAttributes,
    },
}

/// What a verifier checks a [`ZkProof`] against: a registry snapshot (root
/// and size), or a statement (predicate, context, the prover's committed
/// attributes). Register it with
/// [`ZkProofManager::register_verification_key`].
#[derive(Debug, Clone, PartialEq)]
pub struct ZkVerificationKey {
    inner: KeyInner,
}

impl ZkVerificationKey {
    /// A snapshot key from a root and size received from a trusted source.
    pub fn snapshot(root: [u8; 32], tree_size: u64) -> Self {
        Self {
            inner: KeyInner::Snapshot { root, tree_size },
        }
    }

    /// The key for a statement proof of `proof_type` ([`ZkProofType::Compliance`],
    /// [`ZkProofType::Range`] or [`ZkProofType::Ownership`]) about
    /// `statute_id`: `predicate` over the prover's committed `attributes`, in
    /// the proof type's context, with the verifier's fresh `nonce` (16 to 64
    /// bytes) when replay matters.
    ///
    /// `attributes` must come from a source the verifier trusts (an issuer's
    /// signed commitments, or commitments recorded earlier); see the module
    /// documentation.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an existence or version type;
    /// [`ServiceError::Crypto`] for a predicate or nonce legalis-crypto
    /// refuses.
    pub fn statement(
        proof_type: ZkProofType,
        statute_id: &str,
        predicate: Predicate,
        attributes: CommittedAttributes,
        nonce: Option<&[u8]>,
    ) -> ServiceResult<Self> {
        let domain = statement_domain(proof_type).ok_or_else(|| {
            ServiceError::invalid(format!(
                "{} proofs are snapshot proofs, not statement proofs",
                proof_type.name()
            ))
        })?;
        let mut context = ProofContext::new(domain, statute_id)?;
        if let Some(nonce) = nonce {
            context = context.with_nonce(nonce)?;
        }
        let statement = Statement::new(predicate, context)?;
        Ok(Self {
            inner: KeyInner::Statement {
                statement,
                attributes,
            },
        })
    }

    /// The key for a [`ZkProofType::Range`] proof: `low <= attribute <=
    /// high`.
    ///
    /// The commitments must come from a trusted source, as for
    /// [`Self::statement`].
    ///
    /// # Errors
    ///
    /// As [`Self::statement`].
    pub fn range(
        statute_id: &str,
        attribute: &str,
        low: u64,
        high: u64,
        attributes: CommittedAttributes,
        nonce: Option<&[u8]>,
    ) -> ServiceResult<Self> {
        Self::statement(
            ZkProofType::Range,
            statute_id,
            Predicate::between(attribute, low, high),
            attributes,
            nonce,
        )
    }

    /// The key for a [`ZkProofType::Ownership`] proof: the prover knows the
    /// opening of the committed attribute `owner` (the owner's identity,
    /// which stays hidden).
    ///
    /// The commitments must come from a trusted source, as for
    /// [`Self::statement`].
    ///
    /// # Errors
    ///
    /// As [`Self::statement`].
    pub fn ownership(
        statute_id: &str,
        attributes: CommittedAttributes,
        nonce: Option<&[u8]>,
    ) -> ServiceResult<Self> {
        Self::statement(
            ZkProofType::Ownership,
            statute_id,
            Predicate::knows("owner"),
            attributes,
            nonce,
        )
    }

    /// The canonical bytes: kind 1 = root (32) || size (u64 BE); kind 2 =
    /// statement length (u32 BE) || statement || commitments.
    fn encode(&self) -> Vec<u8> {
        match &self.inner {
            KeyInner::Snapshot { root, tree_size } => {
                let mut out = vec![KIND_INCLUSION];
                out.extend_from_slice(root);
                out.extend_from_slice(&tree_size.to_be_bytes());
                out
            }
            KeyInner::Statement {
                statement,
                attributes,
            } => {
                let statement = statement.to_bytes();
                let mut out = vec![KIND_STATEMENT];
                out.extend_from_slice(&(statement.len() as u32).to_be_bytes());
                out.extend_from_slice(&statement);
                out.extend_from_slice(&attributes.to_bytes());
                out
            }
        }
    }

    fn decode(bytes: &[u8]) -> ServiceResult<Self> {
        let mut reader = Reader::new(bytes);
        let inner = match reader.u8()? {
            KIND_INCLUSION => {
                let root = reader.array::<32>()?;
                let tree_size = reader.u64()?;
                reader.finish()?;
                KeyInner::Snapshot { root, tree_size }
            }
            KIND_STATEMENT => {
                let len = reader.u32()? as usize;
                let statement = Statement::from_bytes(reader.take(len)?)?;
                let attributes = CommittedAttributes::from_bytes(reader.rest())?;
                KeyInner::Statement {
                    statement,
                    attributes,
                }
            }
            _ => return Err(ServiceError::invalid("unknown verification key kind")),
        };
        Ok(Self { inner })
    }

    /// The hash a proof names in `verification_key_hash`: SHA-256 over the
    /// canonical key bytes under [`crypto_contexts::ZK_VERIFICATION_KEY`], hex.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Crypto`] (not expected).
    pub fn key_hash(&self) -> ServiceResult<String> {
        let mut transcript = Transcript::new(crypto_contexts::ZK_VERIFICATION_KEY)?;
        transcript.append("key", &self.encode());
        Ok(transcript.finalize_sha256()?.to_hex())
    }

    fn public_inputs(&self, proof_type: ZkProofType, version: Option<u32>) -> Vec<String> {
        match &self.inner {
            KeyInner::Snapshot { root, tree_size } => {
                let mut inputs = vec![
                    format!(
                        "snapshot-root:{}",
                        legalis_crypto::encoding::hex_encode(root)
                    ),
                    format!("tree-size:{tree_size}"),
                ];
                if let (ZkProofType::Version, Some(version)) = (proof_type, version) {
                    inputs.push(format!("version:{version}"));
                }
                inputs
            }
            KeyInner::Statement {
                statement,
                attributes,
            } => vec![
                format!(
                    "statement:{}",
                    legalis_crypto::hash::sha256(&statement.to_bytes()).to_hex()
                ),
                format!(
                    "commitments:{}",
                    legalis_crypto::hash::sha256(&attributes.to_bytes()).to_hex()
                ),
            ],
        }
    }
}

/// Proves the statement of `key` from the prover's `witness` (whose
/// commitments must be the key's attributes).
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] for a snapshot key or a witness whose
/// commitments differ from the key's; [`ServiceError::Crypto`] when the
/// witness does not satisfy the predicate (`is_not_satisfied`) or the
/// statement cannot be proven.
pub fn prove_statement(key: &ZkVerificationKey, witness: &Witness) -> ServiceResult<ZkProof> {
    prove_statement_with(&mut legalis_crypto::rand::SystemRandom, key, witness)
}

/// As [`prove_statement`], with the caller's random number generator.
///
/// # Errors
///
/// As [`prove_statement`].
pub fn prove_statement_with(
    rng: &mut dyn legalis_crypto::rand::SecureRandom,
    key: &ZkVerificationKey,
    witness: &Witness,
) -> ServiceResult<ZkProof> {
    let KeyInner::Statement {
        statement,
        attributes,
    } = &key.inner
    else {
        return Err(ServiceError::invalid(
            "a snapshot key is proven with RegistrySnapshot::prove",
        ));
    };
    if witness.commitments().to_bytes() != attributes.to_bytes() {
        return Err(ServiceError::invalid(
            "the witness does not open the key's committed attributes",
        ));
    }
    let proof_type = type_of_domain(statement.context().domain())
        .ok_or_else(|| ServiceError::invalid("the statement has no registry proof domain"))?;
    let statute_id = String::from_utf8(statement.context().subject().to_vec())
        .map_err(|_| ServiceError::invalid("the statement subject is not a statute id"))?;
    let started = std::time::Instant::now();
    let proof = zk::prove_with(rng, statement, witness)?;
    let bytes = proof.to_bytes();
    if bytes.len() > MAX_ZK_PROOF_BYTES {
        return Err(ServiceError::invalid(
            "the proof exceeds MAX_ZK_PROOF_BYTES",
        ));
    }
    let mut data = header(KIND_STATEMENT);
    data.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    data.extend_from_slice(&bytes);
    Ok(ZkProof::new(
        proof_type,
        statute_id,
        data,
        key.public_inputs(proof_type, None),
        key.key_hash()?,
    )
    .with_generation_time(elapsed_ms(started)))
}

/// A strict reader over bytes; every read is bounded.
struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    fn take(&mut self, len: usize) -> ServiceResult<&'a [u8]> {
        if len > self.bytes.len() {
            return Err(ServiceError::invalid("proof data is truncated"));
        }
        let (head, tail) = self.bytes.split_at(len);
        self.bytes = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> ServiceResult<[u8; N]> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u8(&mut self) -> ServiceResult<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u32(&mut self) -> ServiceResult<u32> {
        Ok(u32::from_be_bytes(self.array()?))
    }

    fn u64(&mut self) -> ServiceResult<u64> {
        Ok(u64::from_be_bytes(self.array()?))
    }

    fn rest(&mut self) -> &'a [u8] {
        std::mem::take(&mut self.bytes)
    }

    fn finish(&self) -> ServiceResult<()> {
        if self.bytes.is_empty() {
            Ok(())
        } else {
            Err(ServiceError::invalid("trailing bytes after the proof data"))
        }
    }
}

/// The parsed body of `proof_data`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProofBody {
    Inclusion {
        leaf_index: u64,
        tree_size: u64,
        path: Vec<[u8; 32]>,
        version: u32,
        digest: [u8; 32],
    },
    Statement(Vec<u8>),
}

/// Parses `proof_data` strictly.
pub(super) fn parse_proof_data(bytes: &[u8]) -> ServiceResult<ProofBody> {
    let mut reader = Reader::new(bytes);
    if reader.take(4)? != ZK_PROOF_MAGIC {
        return Err(ServiceError::invalid("proof data does not start with LGRZ"));
    }
    if reader.u8()? != ZK_PROOF_FORMAT_VERSION {
        return Err(ServiceError::invalid("unsupported proof data version"));
    }
    let body = match reader.u8()? {
        KIND_INCLUSION => {
            let leaf_index = reader.u64()?;
            let tree_size = reader.u64()?;
            let len = usize::from(reader.u8()?);
            if len > MAX_PATH_LEN {
                return Err(ServiceError::invalid("Merkle path too long"));
            }
            let mut path = Vec::with_capacity(len);
            for _ in 0..len {
                path.push(reader.array::<32>()?);
            }
            let version = reader.u32()?;
            let digest = reader.array::<32>()?;
            ProofBody::Inclusion {
                leaf_index,
                tree_size,
                path,
                version,
                digest,
            }
        }
        KIND_STATEMENT => {
            let len = reader.u32()? as usize;
            if len > MAX_ZK_PROOF_BYTES {
                return Err(ServiceError::invalid("statement proof too long"));
            }
            ProofBody::Statement(reader.take(len)?.to_vec())
        }
        _ => return Err(ServiceError::invalid("unknown proof data kind")),
    };
    reader.finish()?;
    Ok(body)
}

/// Verifies `proof` against `key` (see the module documentation).
///
/// # Errors
///
/// [`ServiceError::Integrity`] when the proof does not verify, names another
/// key, or misstates its public inputs; [`ServiceError::InvalidInput`] for
/// malformed proof data.
pub fn verify_zk_proof(proof: &ZkProof, key: &ZkVerificationKey) -> ServiceResult<()> {
    let fail = |why: &str| {
        ServiceError::Integrity(format!("zero-knowledge proof {}: {why}", proof.proof_id))
    };
    if proof.verification_key_hash != key.key_hash()? {
        return Err(fail("names another verification key"));
    }
    match (&key.inner, parse_proof_data(&proof.proof_data)?) {
        (
            KeyInner::Snapshot { root, tree_size },
            ProofBody::Inclusion {
                leaf_index,
                tree_size: proof_size,
                path,
                version,
                digest,
            },
        ) => {
            if !matches!(
                proof.proof_type,
                ZkProofType::Existence | ZkProofType::Version
            ) {
                return Err(fail(
                    "a snapshot proof must be of type existence or version",
                ));
            }
            if proof.public_inputs != key.public_inputs(proof.proof_type, Some(version)) {
                return Err(fail("the public inputs do not match the key"));
            }
            if proof_size != *tree_size {
                return Err(fail("the proof is for another tree size"));
            }
            let leaf = snapshot_leaf(&proof.statute_id, version, &digest)?;
            let leaf_hash = legalis_crypto::merkle::leaf_hash(&leaf);
            let path = path.into_iter().map(Into::into).collect();
            InclusionProof::new(leaf_index, proof_size, path)
                .verify(&leaf_hash, &(*root).into())
                .map_err(|_| fail("the inclusion proof does not lead to the root"))
        }
        (
            KeyInner::Statement {
                statement,
                attributes,
            },
            ProofBody::Statement(bytes),
        ) => {
            let context = statement.context();
            if type_of_domain(context.domain()) != Some(proof.proof_type) {
                return Err(fail("the proof type does not match the statement's domain"));
            }
            if context.subject() != proof.statute_id.as_bytes() {
                return Err(fail("the statement is about another statute"));
            }
            if proof.public_inputs != key.public_inputs(proof.proof_type, None) {
                return Err(fail("the public inputs do not match the key"));
            }
            let inner =
                zk::Proof::from_bytes(&bytes).map_err(|_| fail("malformed statement proof"))?;
            zk::verify(statement, attributes, &inner)
                .map_err(|_| fail("the statement proof does not verify"))
        }
        _ => Err(fail("the proof kind does not match the key")),
    }
}

/// The serialized form of a registered key (hex of the canonical bytes).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct StoredKey {
    bytes: String,
}

impl ZkProofManager {
    /// Registers a verification key the verifier trusts and returns its hash
    /// (the `verification_key_hash` of proofs made for it).
    ///
    /// # Errors
    ///
    /// [`ServiceError::Crypto`] (not expected).
    pub fn register_verification_key(&mut self, key: &ZkVerificationKey) -> ServiceResult<String> {
        let hash = key.key_hash()?;
        self.keys.insert(
            hash.clone(),
            StoredKey {
                bytes: legalis_crypto::encoding::hex_encode(&key.encode()),
            },
        );
        Ok(hash)
    }

    /// The registered key with this hash.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown hash or a stored key
    /// that does not decode (or no longer has this hash).
    pub fn verification_key(&self, key_hash: &str) -> ServiceResult<ZkVerificationKey> {
        let stored = self.keys.get(key_hash).ok_or_else(|| {
            ServiceError::invalid(format!("no verification key {key_hash} is registered"))
        })?;
        let bytes = legalis_crypto::encoding::hex_decode(&stored.bytes)
            .map_err(|_| ServiceError::invalid("stored verification key is not hex"))?;
        let key = ZkVerificationKey::decode(&bytes)?;
        if key.key_hash()? != key_hash {
            return Err(ServiceError::Integrity(
                "stored verification key does not match its hash".to_string(),
            ));
        }
        Ok(key)
    }

    /// Verifies a stored proof against the registered key it names and
    /// records the verdict in its `verified` flag (cleared on failure).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown proof or key; the
    /// errors of [`verify_zk_proof`].
    pub fn try_verify_proof(&mut self, proof_id: &uuid::Uuid) -> ServiceResult<()> {
        let proof = self
            .get_proof(proof_id)
            .ok_or_else(|| ServiceError::invalid(format!("no proof {proof_id}")))?;
        let outcome = self
            .verification_key(&proof.verification_key_hash)
            .and_then(|key| verify_zk_proof(proof, &key));
        if let Some(stored) = self.get_proof_mut(proof_id) {
            stored.verified = outcome.is_ok();
        }
        outcome
    }
}
