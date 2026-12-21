//! EIP-1559 (type 2) transactions: building, signing with
//! [`legalis_crypto::secp256k1`], and decoding signed transactions with
//! sender recovery.
//!
//! The signed form is `0x02 || rlp([chain_id, nonce,
//! max_priority_fee_per_gas, max_fee_per_gas, gas_limit, to, value, data,
//! access_list, y_parity, r, s])`; the signing hash is
//! `keccak256(0x02 || rlp([... the first nine fields ...]))`; the
//! transaction hash is `keccak256` of the signed form.
//!
//! ```
//! use legalis_crypto::secp256k1::Secp256k1SigningKey;
//! use legalis_net::ethereum::{Eip1559Transaction, SignedTransaction};
//!
//! let key = Secp256k1SigningKey::from_bytes(&[7u8; 32])?;
//! let tx = Eip1559Transaction::new(1)
//!     .nonce(0)
//!     .to(key.ethereum_address())
//!     .gas_limit(21_000)
//!     .max_priority_fee_per_gas(1_000_000_000)
//!     .max_fee_per_gas(20_000_000_000);
//! let signed = tx.sign(&key)?;
//! let decoded = SignedTransaction::decode(signed.raw())?;
//! assert_eq!(decoded.sender(), key.ethereum_address());
//! assert_eq!(decoded.hash(), signed.hash());
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use legalis_crypto::hash::keccak256;
use legalis_crypto::secp256k1::{EthereumAddress, RecoverableSignature, Secp256k1SigningKey};

use super::error::{invalid_transaction, signature_error};
use super::rlp::{self, Item};
use super::types::TxHash;
use crate::error::NetError;

/// The EIP-2718 type byte of EIP-1559 transactions.
pub const EIP1559_TX_TYPE: u8 = 0x02;

/// Gas every transaction pays before execution.
pub const INTRINSIC_GAS: u64 = 21_000;

/// One entry of an EIP-2930 access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessListItem {
    address: EthereumAddress,
    storage_keys: Vec<[u8; 32]>,
}

impl AccessListItem {
    /// An entry for `address` with `storage_keys`.
    pub fn new(address: EthereumAddress, storage_keys: Vec<[u8; 32]>) -> Self {
        Self {
            address,
            storage_keys,
        }
    }

    /// The address.
    pub fn address(&self) -> EthereumAddress {
        self.address
    }

    /// The storage keys.
    pub fn storage_keys(&self) -> &[[u8; 32]] {
        &self.storage_keys
    }
}

/// An unsigned EIP-1559 transaction. Every field starts at zero (or
/// empty); `to` starts unset, which means contract creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Eip1559Transaction {
    chain_id: u64,
    nonce: u64,
    max_priority_fee_per_gas: u128,
    max_fee_per_gas: u128,
    gas_limit: u64,
    to: Option<EthereumAddress>,
    value: u128,
    data: Vec<u8>,
    access_list: Vec<AccessListItem>,
}

impl Eip1559Transaction {
    /// A transaction for `chain_id`.
    pub fn new(chain_id: u64) -> Self {
        Self {
            chain_id,
            nonce: 0,
            max_priority_fee_per_gas: 0,
            max_fee_per_gas: 0,
            gas_limit: 0,
            to: None,
            value: 0,
            data: Vec::new(),
            access_list: Vec::new(),
        }
    }

    /// The sender's nonce.
    pub fn nonce(mut self, nonce: u64) -> Self {
        self.nonce = nonce;
        self
    }

    /// The recipient.
    pub fn to(mut self, to: EthereumAddress) -> Self {
        self.to = Some(to);
        self
    }

    /// Make this a contract creation (no recipient).
    pub fn create(mut self) -> Self {
        self.to = None;
        self
    }

    /// The value in wei.
    pub fn value(mut self, wei: u128) -> Self {
        self.value = wei;
        self
    }

    /// The gas limit.
    pub fn gas_limit(mut self, gas: u64) -> Self {
        self.gas_limit = gas;
        self
    }

    /// The tip per gas paid to the block producer.
    pub fn max_priority_fee_per_gas(mut self, wei: u128) -> Self {
        self.max_priority_fee_per_gas = wei;
        self
    }

    /// The most the sender pays per gas (base fee plus tip).
    pub fn max_fee_per_gas(mut self, wei: u128) -> Self {
        self.max_fee_per_gas = wei;
        self
    }

    /// The calldata.
    pub fn data(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.data = data.into();
        self
    }

    /// Add an access-list entry.
    pub fn access_list_entry(mut self, address: EthereumAddress, keys: Vec<[u8; 32]>) -> Self {
        self.access_list.push(AccessListItem::new(address, keys));
        self
    }

    /// The chain id.
    pub fn chain_id_value(&self) -> u64 {
        self.chain_id
    }

    /// The nonce.
    pub fn nonce_value(&self) -> u64 {
        self.nonce
    }

    /// The recipient.
    pub fn to_value(&self) -> Option<EthereumAddress> {
        self.to
    }

    /// The value in wei.
    pub fn value_value(&self) -> u128 {
        self.value
    }

    /// The gas limit.
    pub fn gas_limit_value(&self) -> u64 {
        self.gas_limit
    }

    /// The tip per gas.
    pub fn max_priority_fee_per_gas_value(&self) -> u128 {
        self.max_priority_fee_per_gas
    }

    /// The fee cap per gas.
    pub fn max_fee_per_gas_value(&self) -> u128 {
        self.max_fee_per_gas
    }

    /// The calldata.
    pub fn data_value(&self) -> &[u8] {
        &self.data
    }

    /// The access list.
    pub fn access_list_value(&self) -> &[AccessListItem] {
        &self.access_list
    }

    /// Check the rules a node would reject the transaction for without
    /// looking at state: the tip must not exceed the fee cap, and the gas
    /// limit must cover [`INTRINSIC_GAS`].
    ///
    /// # Errors
    ///
    /// [`NetError::Ethereum`] (invalid transaction).
    pub fn validate(&self) -> Result<(), NetError> {
        if self.max_priority_fee_per_gas > self.max_fee_per_gas {
            return Err(invalid_transaction(
                "max_priority_fee_per_gas exceeds max_fee_per_gas",
            ));
        }
        if self.gas_limit < INTRINSIC_GAS {
            return Err(invalid_transaction(format!(
                "gas limit {} is below the intrinsic gas of {INTRINSIC_GAS}",
                self.gas_limit
            )));
        }
        Ok(())
    }

    fn fields(&self) -> Vec<Item> {
        vec![
            Item::uint(u128::from(self.chain_id)),
            Item::uint(u128::from(self.nonce)),
            Item::uint(self.max_priority_fee_per_gas),
            Item::uint(self.max_fee_per_gas),
            Item::uint(u128::from(self.gas_limit)),
            match self.to {
                Some(to) => Item::bytes(to.as_bytes().to_vec()),
                None => Item::bytes(Vec::new()),
            },
            Item::uint(self.value),
            Item::bytes(self.data.clone()),
            Item::list(
                self.access_list
                    .iter()
                    .map(|entry| {
                        Item::list(vec![
                            Item::bytes(entry.address.as_bytes().to_vec()),
                            Item::list(
                                entry
                                    .storage_keys
                                    .iter()
                                    .map(|k| Item::bytes(k.to_vec()))
                                    .collect(),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ]
    }

    /// The bytes whose Keccak-256 hash is signed.
    pub fn signing_payload(&self) -> Vec<u8> {
        let mut out = vec![EIP1559_TX_TYPE];
        out.extend(rlp::encode(&Item::list(self.fields())));
        out
    }

    /// The hash that is signed.
    pub fn signing_hash(&self) -> [u8; 32] {
        keccak256(&self.signing_payload()).into_bytes()
    }

    /// Validate and sign with `key` (RFC 6979 deterministic, low-S).
    ///
    /// # Errors
    ///
    /// [`NetError::Ethereum`]: an invalid transaction (see
    /// [`Self::validate`]) or a signing failure.
    pub fn sign(&self, key: &Secp256k1SigningKey) -> Result<SignedTransaction, NetError> {
        self.validate()?;
        let signature = key
            .sign_prehash(&self.signing_hash())
            .map_err(signature_error)?;
        let y_parity = signature.recovery_id();
        if y_parity > 1 {
            // Recovery ids 2 and 3 (r above the group order) cannot be
            // expressed in a type-2 transaction.
            return Err(invalid_transaction(
                "signature recovery id above 1 is not representable",
            ));
        }
        SignedTransaction::assemble(self.clone(), y_parity, signature.r(), signature.s())
    }
}

/// A signed EIP-1559 transaction with its wire bytes, hash and sender.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedTransaction {
    transaction: Eip1559Transaction,
    y_parity: u8,
    r: [u8; 32],
    s: [u8; 32],
    raw: Vec<u8>,
    hash: TxHash,
    sender: EthereumAddress,
}

impl SignedTransaction {
    fn assemble(
        transaction: Eip1559Transaction,
        y_parity: u8,
        r: [u8; 32],
        s: [u8; 32],
    ) -> Result<Self, NetError> {
        let mut signature = [0u8; 65];
        signature[..32].copy_from_slice(&r);
        signature[32..64].copy_from_slice(&s);
        signature[64] = y_parity;
        let recoverable = RecoverableSignature::from_bytes(&signature).map_err(signature_error)?;
        let sender = recoverable
            .recover_prehash(&transaction.signing_hash())
            .map_err(signature_error)?
            .ethereum_address();
        let mut fields = transaction.fields();
        fields.push(Item::uint(u128::from(y_parity)));
        fields.push(Item::uint_be(&r));
        fields.push(Item::uint_be(&s));
        let mut raw = vec![EIP1559_TX_TYPE];
        raw.extend(rlp::encode(&Item::list(fields)));
        let hash = TxHash::from_bytes(keccak256(&raw).into_bytes());
        Ok(Self {
            transaction,
            y_parity,
            r,
            s,
            raw,
            hash,
            sender,
        })
    }

    /// Decode a signed type-2 transaction and recover its sender.
    ///
    /// # Errors
    ///
    /// [`NetError::Ethereum`]: not a type-2 envelope, non-canonical RLP,
    /// wrong field shapes, a y-parity other than 0 or 1, or a signature
    /// that is out of range, high-S, or does not recover.
    pub fn decode(raw: &[u8]) -> Result<Self, NetError> {
        let Some((&tx_type, body)) = raw.split_first() else {
            return Err(invalid_transaction("empty transaction"));
        };
        if tx_type != EIP1559_TX_TYPE {
            return Err(invalid_transaction(format!(
                "transaction type 0x{tx_type:02x} is not EIP-1559 (0x02)"
            )));
        }
        let item = rlp::decode(body)?;
        let fields = item
            .as_list()
            .ok_or_else(|| invalid_transaction("body is not a list"))?;
        if fields.len() != 12 {
            return Err(invalid_transaction(format!(
                "expected 12 fields, found {}",
                fields.len()
            )));
        }
        let to = match bytes_of(&fields[5], "to")? {
            [] => None,
            bytes => Some(EthereumAddress::from_bytes(
                bytes
                    .try_into()
                    .map_err(|_| invalid_transaction("to must be 20 bytes"))?,
            )),
        };
        let mut access_list = Vec::new();
        for entry in fields[8]
            .as_list()
            .ok_or_else(|| invalid_transaction("access list is not a list"))?
        {
            let parts = entry
                .as_list()
                .filter(|p| p.len() == 2)
                .ok_or_else(|| invalid_transaction("access list entry is not [address, keys]"))?;
            let address: [u8; 20] = bytes_of(&parts[0], "access list address")?
                .try_into()
                .map_err(|_| invalid_transaction("access list address must be 20 bytes"))?;
            let keys = parts[1]
                .as_list()
                .ok_or_else(|| invalid_transaction("storage keys are not a list"))?
                .iter()
                .map(|k| {
                    bytes_of(k, "storage key")?
                        .try_into()
                        .map_err(|_| invalid_transaction("storage key must be 32 bytes"))
                })
                .collect::<Result<Vec<[u8; 32]>, NetError>>()?;
            access_list.push(AccessListItem::new(
                EthereumAddress::from_bytes(address),
                keys,
            ));
        }
        let transaction = Eip1559Transaction {
            chain_id: fields[0].to_u64()?,
            nonce: fields[1].to_u64()?,
            max_priority_fee_per_gas: fields[2].to_u128()?,
            max_fee_per_gas: fields[3].to_u128()?,
            gas_limit: fields[4].to_u64()?,
            to,
            value: fields[6].to_u128()?,
            data: bytes_of(&fields[7], "data")?.to_vec(),
            access_list,
        };
        let y_parity = fields[9].to_u64()?;
        if y_parity > 1 {
            return Err(invalid_transaction("y-parity must be 0 or 1"));
        }
        let r = scalar(&fields[10], "r")?;
        let s = scalar(&fields[11], "s")?;
        // y_parity <= 1 was checked above.
        let decoded = Self::assemble(transaction, y_parity as u8, r, s)?;
        if decoded.raw != raw {
            return Err(invalid_transaction("non-canonical encoding"));
        }
        Ok(decoded)
    }

    /// The unsigned transaction.
    pub fn transaction(&self) -> &Eip1559Transaction {
        &self.transaction
    }

    /// The wire bytes (`0x02 || rlp(...)`), as sent with
    /// `eth_sendRawTransaction`.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    /// The transaction hash.
    pub fn hash(&self) -> TxHash {
        self.hash
    }

    /// The address that signed the transaction.
    pub fn sender(&self) -> EthereumAddress {
        self.sender
    }

    /// The signature's y-parity (0 or 1).
    pub fn y_parity(&self) -> u8 {
        self.y_parity
    }

    /// The signature's `r`.
    pub fn r(&self) -> [u8; 32] {
        self.r
    }

    /// The signature's `s`.
    pub fn s(&self) -> [u8; 32] {
        self.s
    }
}

fn bytes_of<'a>(item: &'a Item, what: &str) -> Result<&'a [u8], NetError> {
    item.as_bytes()
        .ok_or_else(|| invalid_transaction(format!("{what} must be a byte string")))
}

fn scalar(item: &Item, what: &str) -> Result<[u8; 32], NetError> {
    let bytes = bytes_of(item, what)?;
    if bytes.len() > 32 || bytes.first() == Some(&0) {
        return Err(invalid_transaction(format!(
            "{what} is not a canonical 256-bit integer"
        )));
    }
    let mut out = [0u8; 32];
    out[32 - bytes.len()..].copy_from_slice(bytes);
    Ok(out)
}
