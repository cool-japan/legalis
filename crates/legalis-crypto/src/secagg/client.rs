//! The client side: one value per round, data in and data out.
//!
//! Each state is consumed by the step that leaves it, so a client answers
//! each round at most once; a step that fails leaves the client aborted
//! (there is no way to retry a round with other data).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use zeroize::Zeroizing;

use super::config::{ClientId, SessionConfig};
use super::masks::{
    MASK_SEED_CONTEXT, SELF_SEED_CONTEXT, apply_mask, decapsulate_pair, encapsulate_pair, mask_key,
    pairwise_key, self_key,
};
use super::messages::{
    AdvertiseKeys, CONSISTENCY_CONTEXT, ConsistencyRequest, ConsistencySignature, ForwardedShares,
    KeyDirectory, MaskedInput, SHARE_AD_TAG, ShareEntry, ShareKeys, ShareManifest, UnmaskRequest,
    UnmaskResponse, consistency_message,
};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::kem::{KemCiphertext, RecipientPublicKey, RecipientSecretKey, open, seal_with};
use crate::rand::{SecureRandom, SystemRandom};
use crate::sharing::{Share, split_authenticated_with};
use crate::sign::Signer;

const MAX_SHARE_LEN: usize = 1 << 10;

fn refuse(reason: impl Into<std::borrow::Cow<'static, str>>) -> CryptoError {
    CryptoError::malformed("secure-aggregation request refused", reason)
}

fn quorum(what: &'static str, required: usize, available: usize) -> Result<()> {
    if available < required {
        Err(CryptoError::QuorumNotReached {
            what,
            required,
            available,
        })
    } else {
        Ok(())
    }
}

/// Associated data of the sealed shares from `sender` to `recipient`.
pub(crate) fn share_ad(config: &SessionConfig, sender: ClientId, recipient: ClientId) -> Vec<u8> {
    let mut ad = Vec::new();
    frame(&mut ad, SHARE_AD_TAG);
    frame(&mut ad, config.digest());
    ad.extend_from_slice(&sender.get().to_be_bytes());
    ad.extend_from_slice(&recipient.get().to_be_bytes());
    ad
}

fn check_signer(config: &SessionConfig, id: ClientId, signer: &dyn Signer) -> Result<()> {
    let expected = config.require_key(id)?;
    if signer.key_id() != expected.key_id() {
        return Err(CryptoError::malformed(
            "secure-aggregation client",
            "the signer is not this client's roster key",
        ));
    }
    Ok(())
}

/// A client that has sent its [`AdvertiseKeys`] and waits for the
/// [`KeyDirectory`].
///
/// # Example
///
/// The whole protocol with the in-process harness is in
/// [`super::run_session`]; a single client's first step:
///
/// ```
/// use legalis_crypto::kem::KemAlgorithm;
/// use legalis_crypto::secagg::{ClientAdvertised, ClientId, Modulus, SessionConfig};
/// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
///
/// let keys: Vec<SigningKey> = (0..3)
///     .map(|_| SigningKey::generate(SignatureAlgorithm::Ed25519))
///     .collect::<Result<_, _>>()?;
/// let mut b = SessionConfig::builder(Modulus::power_of_two(32)?, 2).kem(KemAlgorithm::X25519);
/// for (i, k) in keys.iter().enumerate() {
///     b = b.client(ClientId::new(u16::try_from(i + 1).unwrap_or(1))?, k.public_key().clone());
/// }
/// let config = b.build()?;
/// let (_state, advert) = ClientAdvertised::start(&config, ClientId::new(1)?, &keys[0])?;
/// let wire = advert.to_bytes(); // send to the server
/// # let _ = wire;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub struct ClientAdvertised {
    config: SessionConfig,
    id: ClientId,
    channel: RecipientSecretKey,
    mask_seed: Zeroizing<[u8; 32]>,
    mask: RecipientSecretKey,
    advert: AdvertiseKeys,
}

impl fmt::Debug for ClientAdvertised {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClientAdvertised({:?}, redacted)", self.id)
    }
}

impl ClientAdvertised {
    /// Round 0: fresh channel and mask keys for this session, advertised
    /// under the client's roster key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `id` is not in the roster or
    /// `signer` is not its key; the signer's errors;
    /// [`CryptoError::RandomnessUnavailable`].
    pub fn start(
        config: &SessionConfig,
        id: ClientId,
        signer: &dyn Signer,
    ) -> Result<(Self, AdvertiseKeys)> {
        Self::start_with(config, id, signer, &mut SystemRandom)
    }

    /// As [`Self::start`], drawing randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`Self::start`].
    pub fn start_with(
        config: &SessionConfig,
        id: ClientId,
        signer: &dyn Signer,
        rng: &mut dyn SecureRandom,
    ) -> Result<(Self, AdvertiseKeys)> {
        check_signer(config, id, signer)?;
        let channel = RecipientSecretKey::generate_with(config.kem(), rng)?;
        let mut mask_seed = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(mask_seed.as_mut_slice())?;
        let mask = mask_key(config, id, &mask_seed)?;
        let advert = AdvertiseKeys::create(
            config,
            id,
            channel.public_key().clone(),
            mask.public_key().clone(),
            signer,
        )?;
        Ok((
            Self {
                config: config.clone(),
                id,
                channel,
                mask_seed,
                mask,
                advert: advert.clone(),
            },
            advert,
        ))
    }

    /// Round 1: checks the directory (every advertisement signed by its
    /// roster key, for this session, this client's own advertisement
    /// unchanged, at least `t` clients), Shamir-shares the mask seed and a
    /// fresh self-mask seed `t`-out-of-n, and encrypts each other client's
    /// shares to its channel key. For each pair in which this client has
    /// the lower id, it also encapsulates the pairwise mask secret to the
    /// peer's mask key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] or [`CryptoError::Malformed`]
    /// for a directory that does not check;
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` clients; the
    /// signer's errors.
    pub fn share_keys(
        self,
        directory: &KeyDirectory,
        signer: &dyn Signer,
    ) -> Result<(ClientSharedKeys, ShareKeys)> {
        self.share_keys_with(directory, signer, &mut SystemRandom)
    }

    /// As [`Self::share_keys`], drawing randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As for [`Self::share_keys`].
    pub fn share_keys_with(
        self,
        directory: &KeyDirectory,
        signer: &dyn Signer,
        rng: &mut dyn SecureRandom,
    ) -> Result<(ClientSharedKeys, ShareKeys)> {
        let config = &self.config;
        check_signer(config, self.id, signer)?;
        let mut peers: BTreeMap<ClientId, (RecipientPublicKey, RecipientPublicKey)> =
            BTreeMap::new();
        let mut saw_self = false;
        for advert in &directory.adverts {
            advert.verify(config)?;
            if advert.sender() == self.id {
                if *advert != self.advert {
                    return Err(refuse("the directory altered this client's own keys"));
                }
                saw_self = true;
            } else if peers
                .insert(
                    advert.sender(),
                    (advert.channel_key().clone(), advert.mask_key().clone()),
                )
                .is_some()
            {
                return Err(refuse("a client appears twice in the directory"));
            }
        }
        if !saw_self {
            return Err(refuse("the directory omits this client"));
        }
        let all_keys: BTreeSet<_> = directory
            .adverts
            .iter()
            .flat_map(|a| [a.channel_key().key_id(), a.mask_key().key_id()])
            .collect();
        if all_keys.len() != 2 * directory.adverts.len() {
            return Err(refuse("two advertisements share a key"));
        }
        quorum(
            "secure-aggregation key directory",
            config.threshold(),
            peers.len() + 1,
        )?;

        let t = u8::try_from(config.threshold()).map_err(|_| CryptoError::limit("threshold"))?;
        let points = config.largest_id();
        let mut self_seed = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(self_seed.as_mut_slice())?;
        let mask_shares =
            split_authenticated_with(rng, MASK_SEED_CONTEXT, self.mask_seed.as_slice(), t, points)?;
        let self_shares =
            split_authenticated_with(rng, SELF_SEED_CONTEXT, self_seed.as_slice(), t, points)?;
        let commitment = |shares: &[Share]| -> Result<[u8; 32]> {
            shares
                .first()
                .and_then(Share::commitment)
                .map(|c| *c.as_bytes())
                .ok_or(CryptoError::Internal {
                    context: "authenticated shares without commitment",
                })
        };
        let mask_commitment = commitment(&mask_shares)?;
        let self_commitment = commitment(&self_shares)?;
        let share_for = |shares: &[Share], id: ClientId| -> Result<Share> {
            shares
                .iter()
                .find(|s| s.index() == id.point())
                .cloned()
                .ok_or(CryptoError::Internal {
                    context: "missing share",
                })
        };

        let mut entries = Vec::with_capacity(peers.len());
        let mut manifest_entries = Vec::with_capacity(peers.len());
        let mut sent_ciphertexts = BTreeMap::new();
        for (&peer, (channel_key, mask_pk)) in &peers {
            let mut plaintext = Zeroizing::new(Vec::new());
            for share in [
                share_for(&mask_shares, peer)?,
                share_for(&self_shares, peer)?,
            ] {
                let bytes = share.to_secret_bytes();
                crate::codec::put_bytes_u32(&mut plaintext, bytes.expose())?;
            }
            let sealed = seal_with(
                rng,
                channel_key,
                &plaintext,
                &share_ad(config, self.id, peer),
            )?;
            let encapsulation = if self.id < peer {
                let (ct, _) = encapsulate_pair(config, self.id, &self.mask_seed, peer, mask_pk)?;
                sent_ciphertexts.insert(peer, ct.as_bytes().to_vec());
                Some(ct.as_bytes().to_vec())
            } else {
                None
            };
            let entry = ShareEntry {
                sender: self.id,
                recipient: peer,
                sealed,
                encapsulation,
            };
            manifest_entries.push((peer, entry.digest()?));
            entries.push(entry);
        }
        let manifest = ShareManifest::sign(
            config,
            self.id,
            mask_commitment,
            self_commitment,
            manifest_entries,
            signer,
        )?;
        let own = (
            share_for(&mask_shares, self.id)?,
            share_for(&self_shares, self.id)?,
        );
        let next = ClientSharedKeys {
            config: self.config.clone(),
            id: self.id,
            mask_seed: self.mask_seed,
            mask: self.mask,
            channel: self.channel,
            self_seed,
            peers,
            own_shares: own,
        };
        Ok((next, ShareKeys { manifest, entries }))
    }
}

/// A client that has sent its [`ShareKeys`] and waits for the
/// [`ForwardedShares`].
pub struct ClientSharedKeys {
    config: SessionConfig,
    id: ClientId,
    mask_seed: Zeroizing<[u8; 32]>,
    mask: RecipientSecretKey,
    channel: RecipientSecretKey,
    self_seed: Zeroizing<[u8; 32]>,
    peers: BTreeMap<ClientId, (RecipientPublicKey, RecipientPublicKey)>,
    own_shares: (Share, Share),
}

impl fmt::Debug for ClientSharedKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClientSharedKeys({:?}, redacted)", self.id)
    }
}

fn parse_shares(
    config: &SessionConfig,
    me: ClientId,
    plaintext: &[u8],
    manifest: &ShareManifest,
) -> Result<(Share, Share)> {
    let mut r = Reader::new("secure-aggregation shares", plaintext);
    let mask = Share::from_secret_bytes(r.bytes_u32(MAX_SHARE_LEN)?)?;
    let own = Share::from_secret_bytes(r.bytes_u32(MAX_SHARE_LEN)?)?;
    r.finish()?;
    for (share, commitment) in [
        (&mask, &manifest.mask_commitment),
        (&own, &manifest.self_commitment),
    ] {
        let ok = share.index() == me.point()
            && usize::from(share.threshold()) == config.threshold()
            && share.commitment().map(|c| *c.as_bytes()) == Some(*commitment);
        if !ok {
            return Err(refuse("a share does not match its signed manifest"));
        }
    }
    Ok((mask, own))
}

impl ClientSharedKeys {
    /// Round 2: checks every forwarded entry against its sender's signed
    /// manifest, decrypts and checks the shares, computes
    /// `y = x + PRG(b) + Σ ±PRG(s_{u,v})` over the clients that shared
    /// keys (U2) and signs it.
    ///
    /// `input` holds residues of the session's modulus (see
    /// [`super::SignedEncoding`] and [`super::FixedPointEncoding`]).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an input of the wrong length or an
    /// unreduced element, or a forwarded entry that does not check;
    /// [`CryptoError::VerificationFailed`] for a bad signature or a sealed
    /// box that does not open; [`CryptoError::QuorumNotReached`] for fewer
    /// than `t` clients in U2.
    pub fn masked_input(
        self,
        forwarded: &ForwardedShares,
        input: &[u64],
        signer: &dyn Signer,
    ) -> Result<(ClientMasked, MaskedInput)> {
        let config = &self.config;
        check_signer(config, self.id, signer)?;
        if input.len() != config.vector_len() {
            return Err(CryptoError::malformed(
                "secure-aggregation input",
                format!(
                    "expected {} elements, found {}",
                    config.vector_len(),
                    input.len()
                ),
            ));
        }
        input.iter().try_for_each(|&v| config.modulus().check(v))?;
        if forwarded.recipient != self.id {
            return Err(refuse("shares forwarded to another client"));
        }
        let mut received: BTreeMap<ClientId, (Share, Share)> = BTreeMap::new();
        let mut ciphertexts: BTreeMap<ClientId, KemCiphertext> = BTreeMap::new();
        for (manifest, entry) in &forwarded.items {
            manifest.verify(config)?;
            let sender = manifest.sender;
            if !self.peers.contains_key(&sender)
                || entry.sender != sender
                || entry.recipient != self.id
            {
                return Err(refuse(
                    "a forwarded entry is not from a directory client to this client",
                ));
            }
            if manifest.entry_for(self.id) != Some(&entry.digest()?) {
                return Err(refuse("a forwarded entry is not the one its sender signed"));
            }
            match (&entry.encapsulation, sender < self.id) {
                (Some(ct), true) => {
                    ciphertexts.insert(sender, KemCiphertext::from_bytes(config.kem(), ct)?);
                }
                (None, false) => {}
                _ => return Err(refuse("pairwise encapsulation in the wrong direction")),
            }
            let plaintext = Zeroizing::new(open(
                &self.channel,
                &entry.sealed,
                &share_ad(config, sender, self.id),
            )?);
            if received
                .insert(sender, parse_shares(config, self.id, &plaintext, manifest)?)
                .is_some()
            {
                return Err(refuse("a sender appears twice"));
            }
        }
        quorum(
            "secure-aggregation share round",
            config.threshold(),
            received.len() + 1,
        )?;

        let modulus = config.modulus();
        let mut y = input.to_vec();
        apply_mask(
            modulus,
            &*self_key(config, self.id, &self.self_seed)?,
            &mut y,
            true,
        );
        for &peer in received.keys() {
            if peer < self.id {
                let ct = ciphertexts.get(&peer).ok_or(CryptoError::Internal {
                    context: "missing ciphertext",
                })?;
                let ss = decapsulate_pair(&self.mask, ct)?;
                let key = pairwise_key(config, peer, self.id, &ss, ct)?;
                apply_mask(modulus, &key, &mut y, false);
            } else {
                let (_, mask_pk) = self.peers.get(&peer).ok_or(CryptoError::Internal {
                    context: "missing peer",
                })?;
                let (ct, ss) = encapsulate_pair(config, self.id, &self.mask_seed, peer, mask_pk)?;
                let key = pairwise_key(config, self.id, peer, &ss, &ct)?;
                apply_mask(modulus, &key, &mut y, true);
            }
        }
        let message = MaskedInput::sign(config, self.id, y, signer)?;
        let mut u2: BTreeSet<ClientId> = received.keys().copied().collect();
        u2.insert(self.id);
        received.insert(self.id, self.own_shares);
        Ok((
            ClientMasked {
                config: self.config,
                id: self.id,
                u2,
                received,
            },
            message,
        ))
    }
}

/// A client that has sent its masked input and waits for the
/// [`ConsistencyRequest`].
pub struct ClientMasked {
    config: SessionConfig,
    id: ClientId,
    u2: BTreeSet<ClientId>,
    received: BTreeMap<ClientId, (Share, Share)>,
}

impl fmt::Debug for ClientMasked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClientMasked({:?}, redacted)", self.id)
    }
}

impl ClientMasked {
    /// Round 3: signs the survivor set U3 if it is a subset of U2 of at
    /// least `t` clients that includes this client.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a request that does not check;
    /// [`CryptoError::QuorumNotReached`] below `t`.
    pub fn sign_survivors(
        self,
        request: &ConsistencyRequest,
        signer: &dyn Signer,
    ) -> Result<(ClientConsistent, ConsistencySignature)> {
        let config = &self.config;
        check_signer(config, self.id, signer)?;
        if request.digest != *config.digest() {
            return Err(CryptoError::verification(
                "secure-aggregation message from another session",
            ));
        }
        let survivors = &request.survivors;
        if !survivors.iter().all(|id| self.u2.contains(id)) || !survivors.contains(&self.id) {
            return Err(refuse(
                "the survivor set is not a subset of the clients that shared keys",
            ));
        }
        quorum(
            "secure-aggregation masked-input round",
            config.threshold(),
            survivors.len(),
        )?;
        let signature = signer.sign(
            CONSISTENCY_CONTEXT,
            &consistency_message(config.digest(), survivors),
        )?;
        let message = ConsistencySignature {
            digest: request.digest,
            sender: self.id,
            signature,
        };
        Ok((
            ClientConsistent {
                survivors: survivors.clone(),
                inner: self,
            },
            message,
        ))
    }
}

/// A client that has signed the survivor set and waits for the
/// [`UnmaskRequest`].
pub struct ClientConsistent {
    survivors: Vec<ClientId>,
    inner: ClientMasked,
}

impl fmt::Debug for ClientConsistent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ClientConsistent({:?}, redacted)", self.inner.id)
    }
}

impl ClientConsistent {
    /// Round 4: the honest client's checks before it reveals anything:
    ///
    /// * the survivor set is the one this client signed;
    /// * the dropped set is exactly U2 minus the survivors, so no client is
    ///   in both sets and none is added;
    /// * at least `t` distinct survivors signed this survivor set.
    ///
    /// Then it reveals, for every dropped client, its share of that
    /// client's mask seed, and for every survivor its share of the
    /// survivor's self-mask seed. Consuming `self` makes a second answer
    /// impossible.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] (request refused) or
    /// [`CryptoError::VerificationFailed`] when a check fails;
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` signatures.
    pub fn unmask(self, request: &UnmaskRequest, signer: &dyn Signer) -> Result<UnmaskResponse> {
        let inner = &self.inner;
        let config = &inner.config;
        check_signer(config, inner.id, signer)?;
        if request.digest != *config.digest() {
            return Err(CryptoError::verification(
                "secure-aggregation message from another session",
            ));
        }
        if request.survivors != self.survivors {
            return Err(refuse(
                "the survivor set differs from the one this client signed",
            ));
        }
        let survivors: BTreeSet<ClientId> = request.survivors.iter().copied().collect();
        if request.dropped.iter().any(|id| survivors.contains(id)) {
            return Err(refuse(
                "a client is listed both as survivor and as dropped: its self mask and its pairwise masks would both be revealed",
            ));
        }
        let expected_dropped: Vec<ClientId> = inner
            .u2
            .iter()
            .filter(|id| !survivors.contains(id))
            .copied()
            .collect();
        if request.dropped != expected_dropped {
            return Err(refuse(
                "the dropped set is not the clients that shared keys minus the survivors",
            ));
        }
        let mut signers = BTreeSet::new();
        for s in &request.signatures {
            if !survivors.contains(&s.sender) || !signers.insert(s.sender) {
                return Err(refuse(
                    "a consistency signature from a non-survivor or a repeated signer",
                ));
            }
            s.verify(config, &request.survivors)?;
        }
        quorum(
            "secure-aggregation consistency round",
            config.threshold(),
            signers.len(),
        )?;
        let pick = |ids: &[ClientId], mask: bool| -> Result<Vec<(ClientId, Share)>> {
            ids.iter()
                .map(|id| {
                    let (m, s) = inner.received.get(id).ok_or(CryptoError::Internal {
                        context: "missing received share",
                    })?;
                    Ok((*id, if mask { m.clone() } else { s.clone() }))
                })
                .collect()
        };
        let mask_shares = pick(&request.dropped, true)?;
        let self_shares = pick(&request.survivors, false)?;
        UnmaskResponse::sign(config, inner.id, mask_shares, self_shares, signer)
    }
}
