//! The server side: collects each round's messages, checks them, and
//! finishes the round (or aborts it with a typed error when fewer than
//! `t` clients remain; no partial sum is ever produced).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::config::{ClientId, SessionConfig};
use super::masks::{
    MASK_SEED_CONTEXT, SELF_SEED_CONTEXT, apply_mask, decapsulate_pair, encapsulate_pair, mask_key,
    pairwise_key, self_key,
};
use super::messages::{
    AdvertiseKeys, ConsistencyRequest, ConsistencySignature, ForwardedShares, KeyDirectory,
    MaskedInput, ShareEntry, ShareKeys, ShareManifest, UnmaskRequest, UnmaskResponse,
};
use crate::commit::Commitment;
use crate::error::{CryptoError, Result};
use crate::kem::{KemCiphertext, RecipientPublicKey};
use crate::sharing::{Share, combine_verified};

fn reject(reason: impl Into<std::borrow::Cow<'static, str>>) -> CryptoError {
    CryptoError::malformed("secure-aggregation message rejected", reason)
}

fn duplicate(id: ClientId) -> CryptoError {
    reject(format!("a second message from {id} in this round (replay)"))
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

/// The result of a session: the sum, modulo the session's modulus, of the
/// inputs of exactly the clients in [`AggregateResult::contributors`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AggregateResult {
    sum: Vec<u64>,
    contributors: Vec<ClientId>,
}

impl AggregateResult {
    /// The aggregate residues.
    #[must_use]
    pub fn sum(&self) -> &[u64] {
        &self.sum
    }

    /// The clients whose inputs are in the sum (U3), ascending.
    #[must_use]
    pub fn contributors(&self) -> &[ClientId] {
        &self.contributors
    }
}

/// Round 0 of the server: collecting [`AdvertiseKeys`].
pub struct ServerCollectingKeys {
    config: SessionConfig,
    adverts: BTreeMap<ClientId, AdvertiseKeys>,
}

impl fmt::Debug for ServerCollectingKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerCollectingKeys({} received)", self.adverts.len())
    }
}

impl ServerCollectingKeys {
    /// A server for the session `config`.
    #[must_use]
    pub fn new(config: &SessionConfig) -> Self {
        Self {
            config: config.clone(),
            adverts: BTreeMap::new(),
        }
    }

    /// Accepts one advertisement.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] for another session or a bad
    /// signature (including a re-labelled sender);
    /// [`CryptoError::Malformed`] for a second message from the same
    /// client or a sender outside the roster.
    pub fn receive(&mut self, message: AdvertiseKeys) -> Result<()> {
        message.verify(&self.config)?;
        let sender = message.sender();
        if self.adverts.contains_key(&sender) {
            return Err(duplicate(sender));
        }
        self.adverts.insert(sender, message);
        Ok(())
    }

    /// Ends round 0: U1 = the clients heard from.
    ///
    /// # Errors
    ///
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` clients.
    pub fn finish(self) -> Result<(ServerCollectingShares, KeyDirectory)> {
        quorum(
            "secure-aggregation advertise round",
            self.config.threshold(),
            self.adverts.len(),
        )?;
        let directory = KeyDirectory {
            adverts: self.adverts.values().cloned().collect(),
        };
        Ok((
            ServerCollectingShares {
                config: self.config,
                adverts: self.adverts,
                shares: BTreeMap::new(),
            },
            directory,
        ))
    }
}

/// Round 1 of the server: collecting [`ShareKeys`].
pub struct ServerCollectingShares {
    config: SessionConfig,
    adverts: BTreeMap<ClientId, AdvertiseKeys>,
    shares: BTreeMap<ClientId, ShareKeys>,
}

impl fmt::Debug for ServerCollectingShares {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerCollectingShares({} received)", self.shares.len())
    }
}

impl ServerCollectingShares {
    /// Accepts one client's shares: its manifest must be signed for this
    /// session, list exactly the other clients of U1, and match every
    /// entry; entries must carry a pairwise encapsulation exactly when the
    /// sender has the lower id.
    ///
    /// # Errors
    ///
    /// As for [`ServerCollectingKeys::receive`], plus
    /// [`CryptoError::Malformed`] for entries that do not match.
    pub fn receive(&mut self, message: ShareKeys) -> Result<()> {
        let sender = message.sender();
        if !self.adverts.contains_key(&sender) {
            return Err(reject(format!("{sender} did not advertise keys")));
        }
        message.manifest.verify(&self.config)?;
        if self.shares.contains_key(&sender) {
            return Err(duplicate(sender));
        }
        let expected: Vec<ClientId> = self
            .adverts
            .keys()
            .copied()
            .filter(|&id| id != sender)
            .collect();
        let listed: Vec<ClientId> = message.manifest.entries.iter().map(|(id, _)| *id).collect();
        let carried: Vec<ClientId> = message.entries.iter().map(|e| e.recipient).collect();
        if listed != expected || carried != expected {
            return Err(reject(
                "the entries are not exactly one per other client of the directory",
            ));
        }
        for (entry, (_, digest)) in message.entries.iter().zip(&message.manifest.entries) {
            if entry.sender != sender || entry.digest()? != *digest {
                return Err(reject("an entry does not match the signed manifest"));
            }
            match (&entry.encapsulation, sender < entry.recipient) {
                (Some(ct), true) => {
                    KemCiphertext::from_bytes(self.config.kem(), ct)?;
                }
                (None, false) => {}
                _ => return Err(reject("pairwise encapsulation in the wrong direction")),
            }
        }
        self.shares.insert(sender, message);
        Ok(())
    }

    /// Ends round 1: U2 = the clients whose shares arrived; each member of
    /// U2 gets the entries addressed to it by the other members.
    ///
    /// # Errors
    ///
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` clients.
    pub fn finish(self) -> Result<(ServerCollectingInputs, Vec<ForwardedShares>)> {
        quorum(
            "secure-aggregation share round",
            self.config.threshold(),
            self.shares.len(),
        )?;
        let mut out = Vec::with_capacity(self.shares.len());
        for &recipient in self.shares.keys() {
            let mut items = Vec::new();
            for (&sender, msg) in &self.shares {
                if sender == recipient {
                    continue;
                }
                let entry = msg
                    .entries
                    .iter()
                    .find(|e| e.recipient == recipient)
                    .ok_or(CryptoError::Internal {
                        context: "missing entry",
                    })?;
                items.push((msg.manifest.clone(), entry.clone()));
            }
            out.push(ForwardedShares { recipient, items });
        }
        Ok((
            ServerCollectingInputs {
                config: self.config,
                adverts: self.adverts,
                shares: self.shares,
                inputs: BTreeMap::new(),
            },
            out,
        ))
    }
}

/// Round 2 of the server: collecting [`MaskedInput`].
pub struct ServerCollectingInputs {
    config: SessionConfig,
    adverts: BTreeMap<ClientId, AdvertiseKeys>,
    shares: BTreeMap<ClientId, ShareKeys>,
    inputs: BTreeMap<ClientId, MaskedInput>,
}

impl fmt::Debug for ServerCollectingInputs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerCollectingInputs({} received)", self.inputs.len())
    }
}

impl ServerCollectingInputs {
    /// Accepts one masked input from a member of U2.
    ///
    /// # Errors
    ///
    /// As for [`ServerCollectingKeys::receive`]; [`CryptoError::Malformed`]
    /// for a wrong length or an unreduced element.
    pub fn receive(&mut self, message: MaskedInput) -> Result<()> {
        let sender = message.sender();
        if !self.shares.contains_key(&sender) {
            return Err(reject(format!("{sender} did not share keys")));
        }
        message.verify(&self.config)?;
        if self.inputs.contains_key(&sender) {
            return Err(duplicate(sender));
        }
        self.inputs.insert(sender, message);
        Ok(())
    }

    /// Ends round 2: U3 = the clients whose masked input arrived.
    ///
    /// # Errors
    ///
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` clients.
    pub fn finish(self) -> Result<(ServerCollectingSignatures, ConsistencyRequest)> {
        quorum(
            "secure-aggregation masked-input round",
            self.config.threshold(),
            self.inputs.len(),
        )?;
        let request = ConsistencyRequest {
            digest: *self.config.digest(),
            survivors: self.inputs.keys().copied().collect(),
        };
        Ok((
            ServerCollectingSignatures {
                survivors: request.survivors.clone(),
                signatures: BTreeMap::new(),
                inner: self,
            },
            request,
        ))
    }
}

/// Round 3 of the server: collecting [`ConsistencySignature`].
pub struct ServerCollectingSignatures {
    survivors: Vec<ClientId>,
    signatures: BTreeMap<ClientId, ConsistencySignature>,
    inner: ServerCollectingInputs,
}

impl fmt::Debug for ServerCollectingSignatures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ServerCollectingSignatures({} received)",
            self.signatures.len()
        )
    }
}

impl ServerCollectingSignatures {
    /// Accepts one survivor's signature on the survivor set.
    ///
    /// # Errors
    ///
    /// As for [`ServerCollectingKeys::receive`].
    pub fn receive(&mut self, message: ConsistencySignature) -> Result<()> {
        let sender = message.sender();
        if !self.survivors.contains(&sender) {
            return Err(reject(format!("{sender} is not a survivor")));
        }
        message.verify(&self.inner.config, &self.survivors)?;
        if self.signatures.contains_key(&sender) {
            return Err(duplicate(sender));
        }
        self.signatures.insert(sender, message);
        Ok(())
    }

    /// Ends round 3: the unmask request names U3, the dropped clients
    /// U2 \ U3, and carries the survivors' signatures.
    ///
    /// # Errors
    ///
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` signatures.
    pub fn finish(self) -> Result<(ServerCollectingUnmask, UnmaskRequest)> {
        let config = &self.inner.config;
        quorum(
            "secure-aggregation consistency round",
            config.threshold(),
            self.signatures.len(),
        )?;
        let survivors: BTreeSet<ClientId> = self.survivors.iter().copied().collect();
        let dropped: Vec<ClientId> = self
            .inner
            .shares
            .keys()
            .filter(|id| !survivors.contains(id))
            .copied()
            .collect();
        let request = UnmaskRequest {
            digest: *config.digest(),
            survivors: self.survivors.clone(),
            dropped: dropped.clone(),
            signatures: self.signatures.values().cloned().collect(),
        };
        Ok((
            ServerCollectingUnmask {
                responders: self.signatures.keys().copied().collect(),
                survivors: self.survivors,
                dropped,
                responses: BTreeMap::new(),
                inner: self.inner,
            },
            request,
        ))
    }
}

/// Round 4 of the server: collecting [`UnmaskResponse`] and computing the
/// sum.
pub struct ServerCollectingUnmask {
    responders: BTreeSet<ClientId>,
    survivors: Vec<ClientId>,
    dropped: Vec<ClientId>,
    responses: BTreeMap<ClientId, UnmaskResponse>,
    inner: ServerCollectingInputs,
}

impl fmt::Debug for ServerCollectingUnmask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ServerCollectingUnmask({} received)",
            self.responses.len()
        )
    }
}

impl ServerCollectingUnmask {
    /// Accepts one response: it must come from a client that signed the
    /// survivor set and hold exactly one share per dropped client and per
    /// survivor, at the responder's own evaluation point.
    ///
    /// # Errors
    ///
    /// As for [`ServerCollectingKeys::receive`].
    pub fn receive(&mut self, message: UnmaskResponse) -> Result<()> {
        let sender = message.sender();
        if !self.responders.contains(&sender) {
            return Err(reject(format!("{sender} did not sign the survivor set")));
        }
        message.verify(&self.inner.config)?;
        if self.responses.contains_key(&sender) {
            return Err(duplicate(sender));
        }
        if message.mask_share_owners() != self.dropped
            || message.self_share_owners() != self.survivors
        {
            return Err(reject(
                "the response does not cover exactly the dropped clients and the survivors",
            ));
        }
        let at_own_point = message
            .mask_shares
            .iter()
            .chain(&message.self_shares)
            .all(|(_, s)| s.index() == sender.point());
        if !at_own_point {
            return Err(reject("a share is not at the responder's evaluation point"));
        }
        self.responses.insert(sender, message);
        Ok(())
    }

    /// Ends the session: reconstructs the self-mask seed of every survivor
    /// and the mask seed of every dropped client (each from at least `t`
    /// shares, checked against the commitment its owner signed), removes
    /// the self masks and the pairwise masks left by the dropped clients,
    /// and returns the sum over U3.
    ///
    /// # Errors
    ///
    /// [`CryptoError::QuorumNotReached`] for fewer than `t` responses;
    /// [`CryptoError::VerificationFailed`] when a reconstruction does not
    /// open its commitment or a reconstructed key differs from the one its
    /// owner advertised (a malicious client sent bad shares). Nothing is
    /// returned in either case.
    pub fn finish(self) -> Result<AggregateResult> {
        let inner = &self.inner;
        let config = &inner.config;
        quorum(
            "secure-aggregation unmask round",
            config.threshold(),
            self.responses.len(),
        )?;
        let modulus = config.modulus();
        let mut total = vec![0u64; config.vector_len()];
        for input in inner.inputs.values() {
            for (acc, &v) in total.iter_mut().zip(&input.values) {
                *acc = modulus.add(*acc, v);
            }
        }
        let collect = |owner: ClientId, mask: bool| -> Vec<Share> {
            self.responses
                .values()
                .filter_map(|r| {
                    let list = if mask { &r.mask_shares } else { &r.self_shares };
                    list.iter()
                        .find(|(o, _)| *o == owner)
                        .map(|(_, s)| s.clone())
                })
                .collect()
        };
        let manifest = |owner: ClientId| -> Result<&ShareManifest> {
            inner
                .shares
                .get(&owner)
                .map(|s| &s.manifest)
                .ok_or(CryptoError::Internal {
                    context: "missing manifest",
                })
        };
        let seed_of = |owner: ClientId, mask: bool| -> Result<zeroize::Zeroizing<[u8; 32]>> {
            let m = manifest(owner)?;
            let (context, commitment) = if mask {
                (MASK_SEED_CONTEXT, m.mask_commitment)
            } else {
                (SELF_SEED_CONTEXT, m.self_commitment)
            };
            let secret = combine_verified(
                context,
                &collect(owner, mask),
                &Commitment::from_bytes(commitment),
            )?;
            let mut seed = zeroize::Zeroizing::new([0u8; 32]);
            if secret.len() != 32 {
                return Err(CryptoError::verification(
                    "reconstructed seed has the wrong length",
                ));
            }
            seed.copy_from_slice(secret.expose());
            Ok(seed)
        };
        for &owner in &self.survivors {
            let seed = seed_of(owner, false)?;
            apply_mask(
                modulus,
                &*self_key(config, owner, &seed)?,
                &mut total,
                false,
            );
        }
        let entry = |from: ClientId, to: ClientId| -> Result<&ShareEntry> {
            inner
                .shares
                .get(&from)
                .and_then(|s| s.entries.iter().find(|e| e.recipient == to))
                .ok_or(CryptoError::Internal {
                    context: "missing entry",
                })
        };
        let advert_mask = |id: ClientId| -> Result<&RecipientPublicKey> {
            inner
                .adverts
                .get(&id)
                .map(AdvertiseKeys::mask_key)
                .ok_or(CryptoError::Internal {
                    context: "missing advertisement",
                })
        };
        for &gone in &self.dropped {
            let seed = seed_of(gone, true)?;
            let key = mask_key(config, gone, &seed)?;
            if key.public_key() != advert_mask(gone)? {
                return Err(CryptoError::verification(
                    "reconstructed mask key differs from the advertised one",
                ));
            }
            for &v in &self.survivors {
                if gone < v {
                    let (ct, ss) = encapsulate_pair(config, gone, &seed, v, advert_mask(v)?)?;
                    if entry(gone, v)?.encapsulation.as_deref() != Some(ct.as_bytes()) {
                        return Err(CryptoError::verification(
                            "re-derived pairwise encapsulation differs from the one sent",
                        ));
                    }
                    // v (higher) subtracted this mask: add it back.
                    let k = pairwise_key(config, gone, v, &ss, &ct)?;
                    apply_mask(modulus, &k, &mut total, true);
                } else {
                    let raw =
                        entry(v, gone)?
                            .encapsulation
                            .as_deref()
                            .ok_or(CryptoError::Internal {
                                context: "missing encapsulation",
                            })?;
                    let ct = KemCiphertext::from_bytes(config.kem(), raw)?;
                    let ss = decapsulate_pair(&key, &ct)?;
                    // v (lower) added this mask: subtract it.
                    let k = pairwise_key(config, v, gone, &ss, &ct)?;
                    apply_mask(modulus, &k, &mut total, false);
                }
            }
        }
        Ok(AggregateResult {
            sum: total,
            contributors: self.survivors,
        })
    }
}
