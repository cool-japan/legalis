//! The messages of the protocol and their byte formats.
//!
//! Every client message starts with its magic, the version byte, the
//! session's configuration digest and the sender's id, and ends with a
//! `u32`-length-prefixed signature by the sender's roster key over every
//! byte before it, under a context naming the round. Server messages are
//! not signed; what they carry that matters (keys, shares, survivor
//! signatures) is signed by clients.

use std::fmt;

use super::config::{ClientId, MAX_CLIENTS, MAX_VECTOR_LEN, SECAGG_FORMAT_VERSION, SessionConfig};
use crate::codec::{Reader, base64url_text_impls};
use crate::error::{CryptoError, Result};
use crate::hash::Transcript;
use crate::kem::{RecipientPublicKey, SealedBox};
use crate::secret::SecretBytes;
use crate::sharing::Share;
use crate::sign::{Signature, Signer};

/// Magic of [`AdvertiseKeys`]: `"LGXA"`.
pub const ADVERTISE_KEYS_MAGIC: [u8; 4] = *b"LGXA";
/// Magic of [`KeyDirectory`]: `"LGXD"`.
pub const KEY_DIRECTORY_MAGIC: [u8; 4] = *b"LGXD";
/// Magic of the signed manifest inside [`ShareKeys`]: `"LGXH"`.
pub const SHARE_MANIFEST_MAGIC: [u8; 4] = *b"LGXH";
/// Magic of one encrypted share entry: `"LGXE"`.
pub const SHARE_ENTRY_MAGIC: [u8; 4] = *b"LGXE";
/// Magic of [`ShareKeys`]: `"LGXS"`.
pub const SHARE_KEYS_MAGIC: [u8; 4] = *b"LGXS";
/// Magic of [`ForwardedShares`]: `"LGXF"`.
pub const FORWARDED_SHARES_MAGIC: [u8; 4] = *b"LGXF";
/// Magic of [`MaskedInput`]: `"LGXM"`.
pub const MASKED_INPUT_MAGIC: [u8; 4] = *b"LGXM";
/// Magic of [`ConsistencyRequest`]: `"LGXK"`.
pub const CONSISTENCY_REQUEST_MAGIC: [u8; 4] = *b"LGXK";
/// Magic of [`ConsistencySignature`]: `"LGXG"`.
pub const CONSISTENCY_SIGNATURE_MAGIC: [u8; 4] = *b"LGXG";
/// Magic of [`UnmaskRequest`]: `"LGXU"`.
pub const UNMASK_REQUEST_MAGIC: [u8; 4] = *b"LGXU";
/// Magic of [`UnmaskResponse`]: `"LGXR"`.
pub const UNMASK_RESPONSE_MAGIC: [u8; 4] = *b"LGXR";

pub(crate) const ADVERTISE_CONTEXT: &str = "legalis-crypto/secagg/advertise-keys/v1";
pub(crate) const SHARE_CONTEXT: &str = "legalis-crypto/secagg/share-keys/v1";
pub(crate) const MASKED_CONTEXT: &str = "legalis-crypto/secagg/masked-input/v1";
pub(crate) const CONSISTENCY_CONTEXT: &str = "legalis-crypto/secagg/consistency/v1";
pub(crate) const UNMASK_CONTEXT: &str = "legalis-crypto/secagg/unmask/v1";
const ENTRY_DOMAIN: &str = "legalis-crypto/secagg/share-entry/v1";
pub(crate) const SHARE_AD_TAG: &[u8] = b"legalis-crypto/secagg/share/v1";

const MAX_KEY_LEN: usize = 1 << 14;
const MAX_SIGNATURE_LEN: usize = 1 << 14;
const MAX_SEALED_LEN: usize = 1 << 16;
const MAX_CIPHERTEXT_LEN: usize = 1 << 13;
const MAX_SHARE_LEN: usize = 1 << 10;
const MAX_ITEM_LEN: usize = 1 << 20;

/// Appends a `u32` length and the bytes. Every field written this way is
/// bounded by the limits of this module, far below 4 GiB.
fn put_blob(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn put_id(out: &mut Vec<u8>, id: ClientId) {
    out.extend_from_slice(&id.get().to_be_bytes());
}

/// Writes a `u16` count. Every list this module encodes is bounded by
/// [`MAX_CLIENTS`] by construction (the parsers, the state machines and
/// [`UnmaskRequest::new`] enforce it), so the fallback is unreachable.
fn put_count(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u16::try_from(n).unwrap_or(u16::MAX).to_be_bytes());
}

fn read_count(r: &mut Reader<'_>, what: &'static str) -> Result<usize> {
    let n = usize::from(r.u16()?);
    if n > MAX_CLIENTS {
        return Err(CryptoError::malformed(what, "too many entries"));
    }
    Ok(n)
}

fn header(magic: &[u8; 4], digest: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(magic);
    out.push(SECAGG_FORMAT_VERSION);
    out.extend_from_slice(digest);
    out
}

fn read_ids_ascending(r: &mut Reader<'_>, what: &'static str) -> Result<Vec<ClientId>> {
    let n = read_count(r, what)?;
    let mut out: Vec<ClientId> = Vec::with_capacity(n);
    for _ in 0..n {
        let id = ClientId::read(r)?;
        if out.last().is_some_and(|&p| p >= id) {
            return Err(CryptoError::malformed(
                what,
                "ids must be strictly ascending",
            ));
        }
        out.push(id);
    }
    Ok(out)
}

fn put_ids(out: &mut Vec<u8>, ids: &[ClientId]) {
    put_count(out, ids.len());
    for &id in ids {
        put_id(out, id);
    }
}

fn sign_body(signer: &dyn Signer, context: &str, body: &[u8]) -> Result<Signature> {
    signer.sign(context, body)
}

fn check_digest(config: &SessionConfig, digest: &[u8; 32], what: &'static str) -> Result<()> {
    if digest == config.digest() {
        Ok(())
    } else {
        Err(CryptoError::verification(what))
    }
}

/// Round 0, client → server: the client's two fresh public keys for this
/// session (one to receive encrypted shares, one for pairwise masks),
/// signed with its roster key.
#[derive(Clone, PartialEq, Eq)]
pub struct AdvertiseKeys {
    pub(crate) digest: [u8; 32],
    pub(crate) sender: ClientId,
    pub(crate) channel_key: RecipientPublicKey,
    pub(crate) mask_key: RecipientPublicKey,
    pub(crate) signature: Signature,
}

impl fmt::Debug for AdvertiseKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AdvertiseKeys({:?})", self.sender)
    }
}

impl AdvertiseKeys {
    fn body(
        digest: &[u8; 32],
        sender: ClientId,
        channel: &RecipientPublicKey,
        mask: &RecipientPublicKey,
    ) -> Vec<u8> {
        let mut out = header(&ADVERTISE_KEYS_MAGIC, digest);
        put_id(&mut out, sender);
        put_blob(&mut out, &channel.to_bytes());
        put_blob(&mut out, &mask.to_bytes());
        out
    }

    pub(crate) fn create(
        config: &SessionConfig,
        sender: ClientId,
        channel_key: RecipientPublicKey,
        mask_key: RecipientPublicKey,
        signer: &dyn Signer,
    ) -> Result<Self> {
        let body = Self::body(config.digest(), sender, &channel_key, &mask_key);
        let signature = signer.sign(ADVERTISE_CONTEXT, &body)?;
        Ok(Self {
            digest: *config.digest(),
            sender,
            channel_key,
            mask_key,
            signature,
        })
    }

    /// The sender.
    #[must_use]
    pub const fn sender(&self) -> ClientId {
        self.sender
    }

    pub(crate) fn channel_key(&self) -> &RecipientPublicKey {
        &self.channel_key
    }

    pub(crate) fn mask_key(&self) -> &RecipientPublicKey {
        &self.mask_key
    }

    /// Checks the session binding, the roster signature and the key
    /// algorithms.
    pub(crate) fn verify(&self, config: &SessionConfig) -> Result<()> {
        check_digest(
            config,
            &self.digest,
            "secure-aggregation message from another session",
        )?;
        let body = Self::body(&self.digest, self.sender, &self.channel_key, &self.mask_key);
        config
            .require_key(self.sender)?
            .verify(ADVERTISE_CONTEXT, &body, &self.signature)?;
        if self.channel_key.algorithm() != config.kem() || self.mask_key.algorithm() != config.kem()
        {
            return Err(CryptoError::malformed(
                "secure-aggregation keys",
                "a key of another KEM algorithm than the session's",
            ));
        }
        if self.channel_key == self.mask_key {
            return Err(CryptoError::malformed(
                "secure-aggregation keys",
                "the channel key and the mask key must differ",
            ));
        }
        Ok(())
    }

    /// The encoding: magic `"LGXA"`, version, digest (32), `u16` sender,
    /// `u32`-prefixed channel key, `u32`-prefixed mask key, `u32`-prefixed
    /// signature.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Self::body(&self.digest, self.sender, &self.channel_key, &self.mask_key);
        put_blob(&mut out, &self.signature.to_bytes());
        out
    }

    /// Parses [`Self::to_bytes`] (structure only; the signature is checked
    /// by the receiving state machine).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`], [`CryptoError::UnsupportedVersion`],
    /// [`CryptoError::UnsupportedAlgorithm`].
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("secure-aggregation advertise-keys message", bytes);
        r.header(&ADVERTISE_KEYS_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let sender = ClientId::read(&mut r)?;
        let channel_key = RecipientPublicKey::from_bytes(r.bytes_u32(MAX_KEY_LEN)?)?;
        let mask_key = RecipientPublicKey::from_bytes(r.bytes_u32(MAX_KEY_LEN)?)?;
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_LEN)?)?;
        r.finish()?;
        Ok(Self {
            digest,
            sender,
            channel_key,
            mask_key,
            signature,
        })
    }
}

/// Round 0, server → clients: every accepted advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyDirectory {
    pub(crate) adverts: Vec<AdvertiseKeys>,
}

impl KeyDirectory {
    /// The senders listed, ascending.
    #[must_use]
    pub fn senders(&self) -> Vec<ClientId> {
        self.adverts.iter().map(AdvertiseKeys::sender).collect()
    }

    /// Magic `"LGXD"`, version, `u16` count, `u32`-prefixed
    /// advertisements in ascending sender order.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = KEY_DIRECTORY_MAGIC.to_vec();
        out.push(SECAGG_FORMAT_VERSION);
        put_count(&mut out, self.adverts.len());
        for a in &self.adverts {
            put_blob(&mut out, &a.to_bytes());
        }
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// As for [`AdvertiseKeys::from_bytes`]; senders must be ascending.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation key directory";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&KEY_DIRECTORY_MAGIC, SECAGG_FORMAT_VERSION)?;
        let n = read_count(&mut r, WHAT)?;
        let mut adverts: Vec<AdvertiseKeys> = Vec::with_capacity(n);
        for _ in 0..n {
            let a = AdvertiseKeys::from_bytes(r.bytes_u32(MAX_ITEM_LEN)?)?;
            if adverts.last().is_some_and(|p| p.sender >= a.sender) {
                return Err(CryptoError::malformed(
                    WHAT,
                    "senders must be strictly ascending",
                ));
            }
            adverts.push(a);
        }
        r.finish()?;
        Ok(Self { adverts })
    }
}

/// One encrypted entry of [`ShareKeys`], for one recipient: the sealed
/// shares and, when the sender's id is the lower of the pair, the KEM
/// ciphertext of the pairwise mask.
#[derive(Clone, PartialEq, Eq)]
pub struct ShareEntry {
    pub(crate) sender: ClientId,
    pub(crate) recipient: ClientId,
    pub(crate) sealed: SealedBox,
    pub(crate) encapsulation: Option<Vec<u8>>,
}

impl fmt::Debug for ShareEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ShareEntry({:?} -> {:?})", self.sender, self.recipient)
    }
}

impl ShareEntry {
    /// Magic `"LGXE"`, version, `u16` sender, `u16` recipient,
    /// `u32`-prefixed sealed box, flag `0x00`/`0x01`, and when `0x01` the
    /// `u32`-prefixed KEM ciphertext.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = SHARE_ENTRY_MAGIC.to_vec();
        out.push(SECAGG_FORMAT_VERSION);
        put_id(&mut out, self.sender);
        put_id(&mut out, self.recipient);
        put_blob(&mut out, &self.sealed.to_bytes());
        match &self.encapsulation {
            None => out.push(0),
            Some(ct) => {
                out.push(1);
                put_blob(&mut out, ct);
            }
        }
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the sealed box's errors.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation share entry";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&SHARE_ENTRY_MAGIC, SECAGG_FORMAT_VERSION)?;
        let sender = ClientId::read(&mut r)?;
        let recipient = ClientId::read(&mut r)?;
        let sealed = SealedBox::from_bytes(r.bytes_u32(MAX_SEALED_LEN)?)?;
        let encapsulation = match r.u8()? {
            0 => None,
            1 => Some(r.bytes_u32(MAX_CIPHERTEXT_LEN)?.to_vec()),
            _ => return Err(CryptoError::malformed(WHAT, "bad encapsulation flag")),
        };
        r.finish()?;
        if sender == recipient {
            return Err(CryptoError::malformed(WHAT, "an entry to oneself"));
        }
        Ok(Self {
            sender,
            recipient,
            sealed,
            encapsulation,
        })
    }

    pub(crate) fn digest(&self) -> Result<[u8; 32]> {
        let mut t = Transcript::new(ENTRY_DOMAIN)?;
        t.append("entry", &self.to_bytes());
        Ok(t.finalize_sha256()?.into_bytes())
    }
}

/// The signed part of [`ShareKeys`]: the commitments of the two shared
/// seeds and the digest of every entry, by recipient.
#[derive(Clone, PartialEq, Eq)]
pub struct ShareManifest {
    pub(crate) digest: [u8; 32],
    pub(crate) sender: ClientId,
    pub(crate) mask_commitment: [u8; 32],
    pub(crate) self_commitment: [u8; 32],
    pub(crate) entries: Vec<(ClientId, [u8; 32])>,
    pub(crate) signature: Signature,
}

impl fmt::Debug for ShareManifest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ShareManifest({:?}, {} entries)",
            self.sender,
            self.entries.len()
        )
    }
}

impl ShareManifest {
    pub(crate) fn body(
        digest: &[u8; 32],
        sender: ClientId,
        mask_commitment: &[u8; 32],
        self_commitment: &[u8; 32],
        entries: &[(ClientId, [u8; 32])],
    ) -> Vec<u8> {
        let mut out = header(&SHARE_MANIFEST_MAGIC, digest);
        put_id(&mut out, sender);
        out.extend_from_slice(mask_commitment);
        out.extend_from_slice(self_commitment);
        put_count(&mut out, entries.len());
        for (id, h) in entries {
            put_id(&mut out, *id);
            out.extend_from_slice(h);
        }
        out
    }

    pub(crate) fn sign(
        config: &SessionConfig,
        sender: ClientId,
        mask_commitment: [u8; 32],
        self_commitment: [u8; 32],
        entries: Vec<(ClientId, [u8; 32])>,
        signer: &dyn Signer,
    ) -> Result<Self> {
        let body = Self::body(
            config.digest(),
            sender,
            &mask_commitment,
            &self_commitment,
            &entries,
        );
        let signature = sign_body(signer, SHARE_CONTEXT, &body)?;
        Ok(Self {
            digest: *config.digest(),
            sender,
            mask_commitment,
            self_commitment,
            entries,
            signature,
        })
    }

    pub(crate) fn verify(&self, config: &SessionConfig) -> Result<()> {
        check_digest(
            config,
            &self.digest,
            "secure-aggregation message from another session",
        )?;
        let body = Self::body(
            &self.digest,
            self.sender,
            &self.mask_commitment,
            &self.self_commitment,
            &self.entries,
        );
        config
            .require_key(self.sender)?
            .verify(SHARE_CONTEXT, &body, &self.signature)?;
        Ok(())
    }

    /// The digest the manifest lists for `recipient`.
    pub(crate) fn entry_for(&self, recipient: ClientId) -> Option<&[u8; 32]> {
        self.entries
            .iter()
            .find(|(id, _)| *id == recipient)
            .map(|(_, h)| h)
    }

    /// Magic `"LGXH"`, version, digest, `u16` sender, mask-seed commitment
    /// (32), self-seed commitment (32), `u16` count, (`u16` recipient,
    /// entry digest (32)) in ascending recipient order, `u32`-prefixed
    /// signature.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Self::body(
            &self.digest,
            self.sender,
            &self.mask_commitment,
            &self.self_commitment,
            &self.entries,
        );
        put_blob(&mut out, &self.signature.to_bytes());
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation share manifest";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&SHARE_MANIFEST_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let sender = ClientId::read(&mut r)?;
        let mask_commitment = r.array()?;
        let self_commitment = r.array()?;
        let n = read_count(&mut r, WHAT)?;
        let mut entries: Vec<(ClientId, [u8; 32])> = Vec::with_capacity(n);
        for _ in 0..n {
            let id = ClientId::read(&mut r)?;
            if entries.last().is_some_and(|(p, _)| *p >= id) || id == sender {
                return Err(CryptoError::malformed(
                    WHAT,
                    "recipients must be ascending and not the sender",
                ));
            }
            entries.push((id, r.array()?));
        }
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_LEN)?)?;
        r.finish()?;
        Ok(Self {
            digest,
            sender,
            mask_commitment,
            self_commitment,
            entries,
            signature,
        })
    }
}

/// Round 1, client → server: the signed manifest and one encrypted entry
/// per other client of the key directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareKeys {
    pub(crate) manifest: ShareManifest,
    pub(crate) entries: Vec<ShareEntry>,
}

impl ShareKeys {
    /// The sender.
    #[must_use]
    pub const fn sender(&self) -> ClientId {
        self.manifest.sender
    }

    /// Magic `"LGXS"`, version, `u32`-prefixed manifest, `u16` count,
    /// `u32`-prefixed entries in ascending recipient order.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = SHARE_KEYS_MAGIC.to_vec();
        out.push(SECAGG_FORMAT_VERSION);
        put_blob(&mut out, &self.manifest.to_bytes());
        put_count(&mut out, self.entries.len());
        for e in &self.entries {
            put_blob(&mut out, &e.to_bytes());
        }
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation share-keys message";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&SHARE_KEYS_MAGIC, SECAGG_FORMAT_VERSION)?;
        let manifest = ShareManifest::from_bytes(r.bytes_u32(MAX_ITEM_LEN)?)?;
        let n = read_count(&mut r, WHAT)?;
        let mut entries = Vec::with_capacity(n);
        for _ in 0..n {
            entries.push(ShareEntry::from_bytes(r.bytes_u32(MAX_ITEM_LEN)?)?);
        }
        r.finish()?;
        Ok(Self { manifest, entries })
    }
}

/// Round 1, server → one client: from every client that sent
/// [`ShareKeys`], its signed manifest and the entry addressed to this
/// client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedShares {
    pub(crate) recipient: ClientId,
    pub(crate) items: Vec<(ShareManifest, ShareEntry)>,
}

impl ForwardedShares {
    /// The recipient.
    #[must_use]
    pub const fn recipient(&self) -> ClientId {
        self.recipient
    }

    /// Magic `"LGXF"`, version, `u16` recipient, `u16` count, then per
    /// sender (ascending) the `u32`-prefixed manifest and entry.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = FORWARDED_SHARES_MAGIC.to_vec();
        out.push(SECAGG_FORMAT_VERSION);
        put_id(&mut out, self.recipient);
        put_count(&mut out, self.items.len());
        for (m, e) in &self.items {
            put_blob(&mut out, &m.to_bytes());
            put_blob(&mut out, &e.to_bytes());
        }
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation forwarded shares";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&FORWARDED_SHARES_MAGIC, SECAGG_FORMAT_VERSION)?;
        let recipient = ClientId::read(&mut r)?;
        let n = read_count(&mut r, WHAT)?;
        let mut items: Vec<(ShareManifest, ShareEntry)> = Vec::with_capacity(n);
        for _ in 0..n {
            let m = ShareManifest::from_bytes(r.bytes_u32(MAX_ITEM_LEN)?)?;
            let e = ShareEntry::from_bytes(r.bytes_u32(MAX_ITEM_LEN)?)?;
            if items.last().is_some_and(|(p, _)| p.sender >= m.sender) {
                return Err(CryptoError::malformed(
                    WHAT,
                    "senders must be strictly ascending",
                ));
            }
            items.push((m, e));
        }
        r.finish()?;
        Ok(Self { recipient, items })
    }
}

/// Round 2, client → server: the masked input vector, signed.
#[derive(Clone, PartialEq, Eq)]
pub struct MaskedInput {
    pub(crate) digest: [u8; 32],
    pub(crate) sender: ClientId,
    pub(crate) values: Vec<u64>,
    pub(crate) signature: Signature,
}

impl fmt::Debug for MaskedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MaskedInput({:?}, {} values)",
            self.sender,
            self.values.len()
        )
    }
}

impl MaskedInput {
    fn body(digest: &[u8; 32], sender: ClientId, values: &[u64]) -> Vec<u8> {
        let mut out = header(&MASKED_INPUT_MAGIC, digest);
        put_id(&mut out, sender);
        out.extend_from_slice(
            &u32::try_from(values.len())
                .unwrap_or(u32::MAX)
                .to_be_bytes(),
        );
        for v in values {
            out.extend_from_slice(&v.to_be_bytes());
        }
        out
    }

    pub(crate) fn sign(
        config: &SessionConfig,
        sender: ClientId,
        values: Vec<u64>,
        signer: &dyn Signer,
    ) -> Result<Self> {
        let signature = sign_body(
            signer,
            MASKED_CONTEXT,
            &Self::body(config.digest(), sender, &values),
        )?;
        Ok(Self {
            digest: *config.digest(),
            sender,
            values,
            signature,
        })
    }

    pub(crate) fn verify(&self, config: &SessionConfig) -> Result<()> {
        check_digest(
            config,
            &self.digest,
            "secure-aggregation message from another session",
        )?;
        config.require_key(self.sender)?.verify(
            MASKED_CONTEXT,
            &Self::body(&self.digest, self.sender, &self.values),
            &self.signature,
        )?;
        if self.values.len() != config.vector_len() {
            return Err(CryptoError::malformed(
                "secure-aggregation masked input",
                "wrong vector length",
            ));
        }
        self.values
            .iter()
            .try_for_each(|&v| config.modulus().check(v))
    }

    /// The sender.
    #[must_use]
    pub const fn sender(&self) -> ClientId {
        self.sender
    }

    /// The masked values (uniformly random-looking residues).
    #[must_use]
    pub fn values(&self) -> &[u64] {
        &self.values
    }

    /// Magic `"LGXM"`, version, digest, `u16` sender, `u32` length,
    /// `u64` values, `u32`-prefixed signature.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Self::body(&self.digest, self.sender, &self.values);
        put_blob(&mut out, &self.signature.to_bytes());
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation masked input";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&MASKED_INPUT_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let sender = ClientId::read(&mut r)?;
        let len = usize::try_from(r.u32()?).map_err(|_| CryptoError::limit(WHAT))?;
        if len > MAX_VECTOR_LEN {
            return Err(CryptoError::malformed(WHAT, "vector too long"));
        }
        let raw = r.take(len.checked_mul(8).ok_or_else(|| CryptoError::limit(WHAT))?)?;
        let values = raw
            .chunks_exact(8)
            .map(|c| {
                let mut a = [0u8; 8];
                a.copy_from_slice(c);
                u64::from_be_bytes(a)
            })
            .collect();
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_LEN)?)?;
        r.finish()?;
        Ok(Self {
            digest,
            sender,
            values,
            signature,
        })
    }
}

/// Round 3, server → clients: the clients whose masked input the server
/// received (U3), which every survivor signs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsistencyRequest {
    pub(crate) digest: [u8; 32],
    pub(crate) survivors: Vec<ClientId>,
}

impl ConsistencyRequest {
    /// The survivors, ascending.
    #[must_use]
    pub fn survivors(&self) -> &[ClientId] {
        &self.survivors
    }

    /// Magic `"LGXK"`, version, digest, `u16` count, ascending `u16` ids.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = header(&CONSISTENCY_REQUEST_MAGIC, &self.digest);
        put_ids(&mut out, &self.survivors);
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation consistency request";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&CONSISTENCY_REQUEST_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let survivors = read_ids_ascending(&mut r, WHAT)?;
        r.finish()?;
        Ok(Self { digest, survivors })
    }
}

/// The message a survivor signs in round 3.
pub(crate) fn consistency_message(digest: &[u8; 32], survivors: &[ClientId]) -> Vec<u8> {
    let mut out = header(&CONSISTENCY_REQUEST_MAGIC, digest);
    put_ids(&mut out, survivors);
    out
}

/// Round 3, client → server: the client's signature on the survivor set.
#[derive(Clone, PartialEq, Eq)]
pub struct ConsistencySignature {
    pub(crate) digest: [u8; 32],
    pub(crate) sender: ClientId,
    pub(crate) signature: Signature,
}

impl fmt::Debug for ConsistencySignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ConsistencySignature({:?})", self.sender)
    }
}

impl ConsistencySignature {
    pub(crate) fn verify(&self, config: &SessionConfig, survivors: &[ClientId]) -> Result<()> {
        check_digest(
            config,
            &self.digest,
            "secure-aggregation message from another session",
        )?;
        config.require_key(self.sender)?.verify(
            CONSISTENCY_CONTEXT,
            &consistency_message(&self.digest, survivors),
            &self.signature,
        )?;
        Ok(())
    }

    /// The sender.
    #[must_use]
    pub const fn sender(&self) -> ClientId {
        self.sender
    }

    /// Magic `"LGXG"`, version, digest, `u16` sender, `u32`-prefixed
    /// signature (over the consistency request's encoding).
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = header(&CONSISTENCY_SIGNATURE_MAGIC, &self.digest);
        put_id(&mut out, self.sender);
        put_blob(&mut out, &self.signature.to_bytes());
        out
    }

    /// Parses [`Self::to_bytes`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation consistency signature";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&CONSISTENCY_SIGNATURE_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let sender = ClientId::read(&mut r)?;
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_LEN)?)?;
        r.finish()?;
        Ok(Self {
            digest,
            sender,
            signature,
        })
    }
}

/// Round 4, server → clients: the survivor set U3 with the survivors'
/// signatures on it, and the clients the server declares dropped (those
/// that shared keys but sent no masked input). An honest client checks
/// that the two sets are disjoint and together are exactly the clients it
/// received shares from, then reveals self-mask shares for survivors and
/// mask-key shares for the dropped, never both for one client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmaskRequest {
    pub(crate) digest: [u8; 32],
    pub(crate) survivors: Vec<ClientId>,
    pub(crate) dropped: Vec<ClientId>,
    pub(crate) signatures: Vec<ConsistencySignature>,
}

impl UnmaskRequest {
    /// A request; the state machine builds it, this constructor exists for
    /// custom servers and for tests of the honest client's refusals. Only
    /// the structure is checked here (each list strictly ascending, at
    /// most [`MAX_CLIENTS`] entries, so that the encoding round-trips);
    /// whether the sets make sense is the client's check in
    /// [`super::ClientConsistent::unmask`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an unsorted or repeated id or a list
    /// that is too long.
    pub fn new(
        config: &SessionConfig,
        survivors: Vec<ClientId>,
        dropped: Vec<ClientId>,
        signatures: Vec<ConsistencySignature>,
    ) -> Result<Self> {
        const WHAT: &str = "secure-aggregation unmask request";
        for ids in [&survivors, &dropped] {
            if ids.len() > MAX_CLIENTS || ids.windows(2).any(|w| w[0] >= w[1]) {
                return Err(CryptoError::malformed(
                    WHAT,
                    "id lists must be strictly ascending, at most 255 entries",
                ));
            }
        }
        if signatures.len() > MAX_CLIENTS {
            return Err(CryptoError::malformed(WHAT, "too many signatures"));
        }
        Ok(Self {
            digest: *config.digest(),
            survivors,
            dropped,
            signatures,
        })
    }

    /// The survivors.
    #[must_use]
    pub fn survivors(&self) -> &[ClientId] {
        &self.survivors
    }

    /// The clients declared dropped.
    #[must_use]
    pub fn dropped(&self) -> &[ClientId] {
        &self.dropped
    }

    /// The survivors' signatures.
    #[must_use]
    pub fn signatures(&self) -> &[ConsistencySignature] {
        &self.signatures
    }

    /// Magic `"LGXU"`, version, digest, survivors (`u16` count, ids),
    /// dropped (`u16` count, ids), `u16` count and `u32`-prefixed
    /// consistency signatures.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = header(&UNMASK_REQUEST_MAGIC, &self.digest);
        put_ids(&mut out, &self.survivors);
        put_ids(&mut out, &self.dropped);
        put_count(&mut out, self.signatures.len());
        for s in &self.signatures {
            put_blob(&mut out, &s.to_bytes());
        }
        out
    }

    /// Parses [`Self::to_bytes`]. The id lists must be strictly
    /// ascending (structure only: the overlap check is the client's).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation unmask request";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&UNMASK_REQUEST_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let survivors = read_ids_ascending(&mut r, WHAT)?;
        let dropped = read_ids_ascending(&mut r, WHAT)?;
        let n = read_count(&mut r, WHAT)?;
        let mut signatures = Vec::with_capacity(n);
        for _ in 0..n {
            signatures.push(ConsistencySignature::from_bytes(
                r.bytes_u32(MAX_ITEM_LEN)?,
            )?);
        }
        r.finish()?;
        Ok(Self {
            digest,
            survivors,
            dropped,
            signatures,
        })
    }
}

/// Round 4, client → server: shares of the mask seeds of the dropped
/// clients and of the self-mask seeds of the survivors, signed.
#[derive(Clone, PartialEq, Eq)]
pub struct UnmaskResponse {
    pub(crate) digest: [u8; 32],
    pub(crate) sender: ClientId,
    pub(crate) mask_shares: Vec<(ClientId, Share)>,
    pub(crate) self_shares: Vec<(ClientId, Share)>,
    pub(crate) signature: Signature,
}

impl fmt::Debug for UnmaskResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "UnmaskResponse({:?}, {} mask-seed shares, {} self-seed shares, redacted)",
            self.sender,
            self.mask_shares.len(),
            self.self_shares.len()
        )
    }
}

impl UnmaskResponse {
    fn body(
        digest: &[u8; 32],
        sender: ClientId,
        mask_shares: &[(ClientId, Share)],
        self_shares: &[(ClientId, Share)],
    ) -> zeroize::Zeroizing<Vec<u8>> {
        let mut out = zeroize::Zeroizing::new(header(&UNMASK_RESPONSE_MAGIC, digest));
        put_id(&mut out, sender);
        for list in [mask_shares, self_shares] {
            put_count(&mut out, list.len());
            for (owner, share) in list {
                put_id(&mut out, *owner);
                put_blob(&mut out, share.to_secret_bytes().expose());
            }
        }
        out
    }

    pub(crate) fn sign(
        config: &SessionConfig,
        sender: ClientId,
        mask_shares: Vec<(ClientId, Share)>,
        self_shares: Vec<(ClientId, Share)>,
        signer: &dyn Signer,
    ) -> Result<Self> {
        let body = Self::body(config.digest(), sender, &mask_shares, &self_shares);
        let signature = signer.sign(UNMASK_CONTEXT, &body)?;
        Ok(Self {
            digest: *config.digest(),
            sender,
            mask_shares,
            self_shares,
            signature,
        })
    }

    pub(crate) fn verify(&self, config: &SessionConfig) -> Result<()> {
        check_digest(
            config,
            &self.digest,
            "secure-aggregation message from another session",
        )?;
        let body = Self::body(
            &self.digest,
            self.sender,
            &self.mask_shares,
            &self.self_shares,
        );
        config
            .require_key(self.sender)?
            .verify(UNMASK_CONTEXT, &body, &self.signature)?;
        Ok(())
    }

    /// The sender.
    #[must_use]
    pub const fn sender(&self) -> ClientId {
        self.sender
    }

    /// The owners whose mask seed this response helps open.
    #[must_use]
    pub fn mask_share_owners(&self) -> Vec<ClientId> {
        self.mask_shares.iter().map(|(o, _)| *o).collect()
    }

    /// The owners whose self-mask seed this response helps open.
    #[must_use]
    pub fn self_share_owners(&self) -> Vec<ClientId> {
        self.self_shares.iter().map(|(o, _)| *o).collect()
    }

    /// Magic `"LGXR"`, version, digest, `u16` sender, then twice (mask-seed
    /// shares, self-seed shares) a `u16` count and per share the `u16`
    /// owner and the `u32`-prefixed secret share encoding; finally the
    /// `u32`-prefixed signature. Contains secret shares meant for the
    /// server only.
    #[must_use]
    pub fn to_bytes(&self) -> SecretBytes {
        let mut out = Self::body(
            &self.digest,
            self.sender,
            &self.mask_shares,
            &self.self_shares,
        );
        put_blob(&mut out, &self.signature.to_bytes());
        SecretBytes::from_vec(std::mem::take(&mut *out))
    }

    /// Parses [`Self::to_bytes`]. Owners must be strictly ascending in
    /// each list.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] and the like.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        const WHAT: &str = "secure-aggregation unmask response";
        let mut r = Reader::new(WHAT, bytes);
        r.header(&UNMASK_RESPONSE_MAGIC, SECAGG_FORMAT_VERSION)?;
        let digest = r.array()?;
        let sender = ClientId::read(&mut r)?;
        let mut lists: [Vec<(ClientId, Share)>; 2] = [Vec::new(), Vec::new()];
        for list in &mut lists {
            let n = read_count(&mut r, WHAT)?;
            for _ in 0..n {
                let owner = ClientId::read(&mut r)?;
                if list.last().is_some_and(|(p, _)| *p >= owner) {
                    return Err(CryptoError::malformed(
                        WHAT,
                        "owners must be strictly ascending",
                    ));
                }
                list.push((
                    owner,
                    Share::from_secret_bytes(r.bytes_u32(MAX_SHARE_LEN)?)?,
                ));
            }
        }
        let signature = Signature::from_bytes(r.bytes_u32(MAX_SIGNATURE_LEN)?)?;
        r.finish()?;
        let [mask_shares, self_shares] = lists;
        Ok(Self {
            digest,
            sender,
            mask_shares,
            self_shares,
            signature,
        })
    }
}

base64url_text_impls!(
    AdvertiseKeys,
    "a base64url secure-aggregation advertisement"
);
base64url_text_impls!(KeyDirectory, "a base64url secure-aggregation key directory");
base64url_text_impls!(
    ShareKeys,
    "a base64url secure-aggregation share-keys message"
);
base64url_text_impls!(
    ForwardedShares,
    "base64url secure-aggregation forwarded shares"
);
base64url_text_impls!(MaskedInput, "a base64url secure-aggregation masked input");
base64url_text_impls!(
    ConsistencyRequest,
    "a base64url secure-aggregation consistency request"
);
base64url_text_impls!(
    ConsistencySignature,
    "a base64url secure-aggregation consistency signature"
);
base64url_text_impls!(
    UnmaskRequest,
    "a base64url secure-aggregation unmask request"
);
