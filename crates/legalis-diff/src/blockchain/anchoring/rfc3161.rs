//! Anchoring at an RFC 3161 time-stamp authority.

use super::payload_digest;
use crate::blockchain::{AnchorReceipt, ChainAnchor};
use crate::runtime::block_on_scoped;
use crate::service_error::{ServiceError, ServiceResult};
use crate::{DiffError, DiffResult};
use legalis_crypto::encoding::hex_encode;
use legalis_net::tsa::{TimeStampToken, TimeStampVerifier, TsaClient, VerifiedTimeStamp};
use std::collections::BTreeMap;
use std::time::SystemTime;

/// A [`ChainAnchor`] at a time-stamp authority.
///
/// The authority signs the time at which it saw [`payload_digest`]. The
/// receipt states the serial number of the token as `anchor_id`, the time of
/// the token as `timestamp`, and as `height` the order within this object
/// (authorities have no blocks). The receipt proves nothing without the token:
/// store [`Self::token`] with it.
///
/// The client verifies every token before it is accepted, so it needs the
/// trust anchors of the authority
/// ([`TimeStampVerifier::builder`]).
#[derive(Debug)]
pub struct TimeStampAnchor {
    client: Option<TsaClient>,
    network: String,
    tokens: BTreeMap<String, (AnchorReceipt, TimeStampToken)>,
}

impl TimeStampAnchor {
    /// Anchors with a client. `name` labels the authority in the receipts,
    /// as `rfc3161:<name>`.
    #[must_use]
    pub fn new(name: &str, client: TsaClient) -> Self {
        Self {
            client: Some(client),
            network: format!("rfc3161:{name}"),
            tokens: BTreeMap::new(),
        }
    }

    /// Holds stored tokens only: `anchor` of a new payload is
    /// [`ServiceError::NotConfigured`].
    #[must_use]
    pub fn offline(name: &str) -> Self {
        Self {
            client: None,
            network: format!("rfc3161:{name}"),
            tokens: BTreeMap::new(),
        }
    }

    /// The token of an anchored payload; [`TimeStampToken::as_der`] is the
    /// form to store.
    #[must_use]
    pub fn token(&self, payload_hash: &str) -> Option<&TimeStampToken> {
        self.tokens.get(payload_hash).map(|(_, token)| token)
    }

    /// Verifies a stored token for a payload and takes it over.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] with a [`legalis_net::tsa::TsaError`] when
    /// the token is malformed, is for another payload, or is not signed by an
    /// authority the verifier trusts.
    pub fn import(
        &mut self,
        payload_hash: &str,
        token_der: &[u8],
        verifier: &TimeStampVerifier,
    ) -> ServiceResult<AnchorReceipt> {
        let token = TimeStampToken::from_der(token_der)?;
        verify_token(payload_hash, &token, verifier)?;
        self.accept(payload_hash, token)
    }

    /// [`ChainAnchor::anchor`] with the error type of this crate's
    /// integrations.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a client, and the errors of
    /// [`TsaClient::timestamp`].
    pub fn try_anchor(&mut self, payload_hash: &str) -> ServiceResult<AnchorReceipt> {
        let digest = payload_digest(payload_hash)?;
        if let Some((receipt, _)) = self.tokens.get(payload_hash) {
            return Ok(receipt.clone());
        }
        let client = self
            .client
            .as_ref()
            .ok_or_else(|| ServiceError::not_configured("time-stamp authority"))?;
        let token = block_on_scoped(client.timestamp(&digest))??;
        self.accept(payload_hash, token)
    }

    fn accept(
        &mut self,
        payload_hash: &str,
        token: TimeStampToken,
    ) -> ServiceResult<AnchorReceipt> {
        let timestamp = token
            .gen_time()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|_| ServiceError::Integrity("the token is dated before 1970".to_string()))?
            .as_secs();
        let height = match self.tokens.get(payload_hash) {
            Some((receipt, _)) => receipt.height,
            None => self.tokens.len() as u64,
        };
        let receipt = AnchorReceipt {
            payload_hash: payload_hash.to_string(),
            anchor_id: hex_encode(token.serial_number()),
            height,
            timestamp,
            network: self.network.clone(),
        };
        self.tokens
            .insert(payload_hash.to_string(), (receipt.clone(), token));
        Ok(receipt)
    }
}

/// Verifies that a token is for a payload and signed by an authority the
/// verifier trusts.
///
/// # Errors
///
/// As [`TimeStampAnchor::import`].
pub fn verify_token(
    payload_hash: &str,
    token: &TimeStampToken,
    verifier: &TimeStampVerifier,
) -> ServiceResult<VerifiedTimeStamp> {
    Ok(token.verify_data(verifier, &payload_digest(payload_hash)?)?)
}

impl ChainAnchor for TimeStampAnchor {
    fn anchor(&mut self, payload_hash: &str) -> DiffResult<AnchorReceipt> {
        self.try_anchor(payload_hash).map_err(DiffError::from)
    }

    fn is_anchored(&self, payload_hash: &str) -> bool {
        self.tokens.contains_key(payload_hash)
    }

    fn receipt(&self, payload_hash: &str) -> Option<AnchorReceipt> {
        self.tokens
            .get(payload_hash)
            .map(|(receipt, _)| receipt.clone())
    }

    fn network(&self) -> &str {
        &self.network
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_net::test_util::tsa::{MockTsa, TsaMisbehaviour};

    fn anchor_at(tsa: &MockTsa) -> TimeStampAnchor {
        let client = tsa
            .client_builder()
            .and_then(|builder| builder.build())
            .expect("client");
        TimeStampAnchor::new("mock", client)
    }

    #[test]
    fn a_receipt_is_a_verified_token() {
        let tsa = MockTsa::start().expect("tsa");
        let verifier = tsa.verifier_builder().build().expect("verifier");
        let mut anchor = anchor_at(&tsa);
        let receipt = anchor.anchor("diff-1").expect("anchored");
        assert_eq!(anchor.anchor("diff-1").expect("again"), receipt);
        assert_eq!(tsa.issued(), 1);
        assert_eq!(receipt.network, "rfc3161:mock");

        let der = anchor.token("diff-1").expect("token").as_der().to_vec();
        let mut offline = TimeStampAnchor::offline("mock");
        assert!(offline.import("diff-2", &der, &verifier).is_err());
        assert!(offline.import("diff-1", b"garbage", &verifier).is_err());
        let stranger = MockTsa::start().expect("tsa");
        let distrusting = stranger.verifier_builder().build().expect("verifier");
        assert!(offline.import("diff-1", &der, &distrusting).is_err());
        assert!(!offline.is_anchored("diff-1"));
        assert_eq!(
            offline.import("diff-1", &der, &verifier).expect("genuine"),
            receipt
        );
        let error = offline.try_anchor("diff-2").expect_err("no client");
        assert!(error.is_not_configured());
    }

    #[test]
    fn a_misbehaving_authority_gives_no_receipt() {
        let tsa = MockTsa::start().expect("tsa");
        let mut anchor = anchor_at(&tsa);
        tsa.misbehave(TsaMisbehaviour::WrongNonce);
        assert!(anchor.anchor("diff-1").is_err());
        assert!(!anchor.is_anchored("diff-1"));
    }
}
