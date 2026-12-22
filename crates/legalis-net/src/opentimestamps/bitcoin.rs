//! Bitcoin block headers: parsing, block hash, and the proof-of-work check
//! a header source's answer must pass.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use legalis_crypto::hash::sha256;

use super::error::malformed;
use crate::error::NetError;

/// Length of a serialized block header.
pub const HEADER_LEN: usize = 80;

/// A Bitcoin network, which fixes the easiest proof of work a header may
/// carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BitcoinNetwork {
    /// The main network. OpenTimestamps attestations are made here.
    Mainnet,
    /// testnet3 and testnet4 (the same proof-of-work limit).
    Testnet,
    /// The default signet.
    Signet,
    /// A local regression-test network (almost no proof of work; for tests
    /// only).
    Regtest,
}

impl BitcoinNetwork {
    /// The compact encoding of the network's proof-of-work limit.
    pub const fn pow_limit_bits(self) -> u32 {
        match self {
            Self::Mainnet | Self::Testnet => 0x1d00_ffff,
            Self::Signet => 0x1e03_77ae,
            Self::Regtest => 0x207f_ffff,
        }
    }

    /// The network name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Mainnet => "mainnet",
            Self::Testnet => "testnet",
            Self::Signet => "signet",
            Self::Regtest => "regtest",
        }
    }
}

impl fmt::Display for BitcoinNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The least proof of work a header must carry, beyond the network limit.
///
/// A header's own proof of work only shows that someone spent the work its
/// `bits` field asks for. At the network limit (difficulty 1) that is about
/// 2^32 double SHA-256 computations, which a lying header source can do in
/// minutes. A floor makes forging a header as expensive as mining a real
/// block of that era.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkFloor {
    /// Mainnet only: for a height at or above one of this crate's
    /// checkpoints (every 50 000 blocks from 100 000 to 900 000), the
    /// target may be at most four times the target of the checkpoint block,
    /// i.e. the difficulty at least a quarter of the checkpoint's. Below
    /// height 100 000 only the network limit applies. The default for
    /// [`BitcoinNetwork::Mainnet`].
    Checkpoints,
    /// The target may be at most the one encoded by these compact `bits`.
    MaxTargetBits(u32),
    /// Only the network's proof-of-work limit (weak; the default for test
    /// networks).
    NetworkLimitOnly,
}

impl WorkFloor {
    /// The default floor of `network`.
    pub const fn default_for(network: BitcoinNetwork) -> Self {
        match network {
            BitcoinNetwork::Mainnet => Self::Checkpoints,
            _ => Self::NetworkLimitOnly,
        }
    }
}

/// `(height, bits)` of mainnet blocks, read from two independent block
/// explorers (they agreed byte for byte on the whole header, and each
/// header hashes to the published block hash).
const MAINNET_CHECKPOINTS: [(u32, u32); 17] = [
    (100_000, 0x1b04_864c),
    (150_000, 0x1a0b_6d4b),
    (200_000, 0x1a05_db8b),
    (250_000, 0x1972_dbf2),
    (300_000, 0x1900_896c),
    (350_000, 0x1817_88f2),
    (400_000, 0x1806_b99f),
    (450_000, 0x1802_cc47),
    (500_000, 0x1800_9645),
    (550_000, 0x1727_2d92),
    (600_000, 0x1715_a35c),
    (650_000, 0x170e_92aa),
    (700_000, 0x170f_48e4),
    (750_000, 0x1709_ed88),
    (800_000, 0x1705_3894),
    (850_000, 0x1703_5d25),
    (900_000, 0x1702_3774),
];

/// A 256-bit unsigned integer, big-endian.
type U256 = [u8; 32];

/// Decode the compact `bits` encoding into a target.
///
/// # Errors
///
/// [`super::OtsError::Malformed`] for a negative, zero or overflowing
/// target.
pub(crate) fn target_from_bits(bits: u32) -> Result<U256, NetError> {
    let exponent = (bits >> 24) as usize;
    let mantissa = bits & 0x007f_ffff;
    if bits & 0x0080_0000 != 0 && mantissa != 0 {
        return Err(malformed(format!("negative target in bits 0x{bits:08x}")));
    }
    if mantissa == 0 {
        return Err(malformed(format!("zero target in bits 0x{bits:08x}")));
    }
    let mantissa_bytes = [
        (mantissa >> 16) as u8,
        (mantissa >> 8) as u8,
        mantissa as u8,
    ];
    let mut target = [0u8; 32];
    // The mantissa occupies bytes [32 - exponent, 32 - exponent + 3).
    for (i, byte) in mantissa_bytes.iter().enumerate() {
        let position = 32 + i;
        if position < exponent {
            if *byte != 0 {
                return Err(malformed(format!(
                    "overflowing target in bits 0x{bits:08x}"
                )));
            }
            continue;
        }
        let index = position - exponent;
        if index < 32 {
            target[index] = *byte;
        }
    }
    if target.iter().all(|b| *b == 0) {
        return Err(malformed(format!("zero target in bits 0x{bits:08x}")));
    }
    Ok(target)
}

fn times_four(value: &U256) -> U256 {
    let mut out = [0u8; 32];
    let mut carry = 0u16;
    for i in (0..32).rev() {
        let v = (u16::from(value[i]) << 2) | carry;
        out[i] = v as u8;
        carry = v >> 8;
    }
    if carry != 0 {
        return [0xff; 32];
    }
    out
}

/// The hash of a block, in internal byte order (displayed reversed).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockHash([u8; 32]);

impl BlockHash {
    /// From the usual display form (64 hex digits, most significant byte
    /// first).
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] for anything else.
    pub fn from_display_hex(text: &str) -> Result<Self, NetError> {
        let text = text.trim();
        if text.len() != 64 {
            return Err(malformed("a block hash has 64 hex digits"));
        }
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(text, &mut bytes)
            .map_err(|_| malformed("a block hash is hexadecimal"))?;
        bytes.reverse();
        Ok(Self(bytes))
    }

    /// The internal byte order (as in the next block's header).
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The display form (64 lower-case hex digits, reversed).
    pub fn to_display_hex(&self) -> String {
        let mut reversed = self.0;
        reversed.reverse();
        hex::encode(reversed)
    }
}

impl fmt::Display for BlockHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_display_hex())
    }
}

impl fmt::Debug for BlockHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BlockHash({})", self.to_display_hex())
    }
}

/// An 80-byte Bitcoin block header.
///
/// ```
/// use legalis_net::opentimestamps::{BitcoinNetwork, BlockHeader, WorkFloor};
///
/// // The genesis block.
/// let header = BlockHeader::from_hex(concat!(
///     "0100000000000000000000000000000000000000000000000000000000000000",
///     "000000003ba3edfd7a7b12b27ac72c3e67768f617fc81bc3888a51323a9fb8aa",
///     "4b1e5e4a29ab5f49ffff001d1dac2b7c",
/// ))?;
/// assert_eq!(
///     header.block_hash().to_string(),
///     "000000000019d6689c085ae165831e934ff763ae46a2a6c172b3f1b60a8ce26f"
/// );
/// header.check_proof_of_work(BitcoinNetwork::Mainnet, 0, WorkFloor::Checkpoints)?;
/// assert_eq!(header.time_unix(), 1_231_006_505);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct BlockHeader([u8; HEADER_LEN]);

impl BlockHeader {
    /// From the 80 serialized bytes.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] for any other length.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NetError> {
        let array: [u8; HEADER_LEN] = bytes.try_into().map_err(|_| {
            malformed(format!(
                "a block header has {HEADER_LEN} bytes, not {}",
                bytes.len()
            ))
        })?;
        Ok(Self(array))
    }

    /// From 160 hex digits.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] for anything else.
    pub fn from_hex(text: &str) -> Result<Self, NetError> {
        let text = text.trim();
        if text.len() != 2 * HEADER_LEN {
            return Err(malformed("a block header has 160 hex digits"));
        }
        let mut bytes = [0u8; HEADER_LEN];
        hex::decode_to_slice(text, &mut bytes)
            .map_err(|_| malformed("a block header is hexadecimal"))?;
        Ok(Self(bytes))
    }

    /// The serialized bytes.
    pub fn as_bytes(&self) -> &[u8; HEADER_LEN] {
        &self.0
    }

    fn u32_at(&self, offset: usize) -> u32 {
        u32::from_le_bytes([
            self.0[offset],
            self.0[offset + 1],
            self.0[offset + 2],
            self.0[offset + 3],
        ])
    }

    /// The version field.
    pub fn version(&self) -> u32 {
        self.u32_at(0)
    }

    /// The previous block's hash.
    pub fn prev_block_hash(&self) -> BlockHash {
        let mut out = [0u8; 32];
        out.copy_from_slice(&self.0[4..36]);
        BlockHash(out)
    }

    /// The Merkle root of the block's transactions, in internal byte order
    /// (what an OpenTimestamps Bitcoin attestation commits to).
    pub fn merkle_root(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        out.copy_from_slice(&self.0[36..68]);
        out
    }

    /// The block time as seconds since the Unix epoch (set by the miner,
    /// within about two hours of the real time; see the module's security
    /// model).
    pub fn time_unix(&self) -> u32 {
        self.u32_at(68)
    }

    /// The block time.
    pub fn time(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(u64::from(self.time_unix()))
    }

    /// The compact target.
    pub fn bits(&self) -> u32 {
        self.u32_at(72)
    }

    /// The nonce.
    pub fn nonce(&self) -> u32 {
        self.u32_at(76)
    }

    /// The block hash: double SHA-256 of the header.
    pub fn block_hash(&self) -> BlockHash {
        BlockHash(sha256(sha256(&self.0).as_bytes()).into_bytes())
    }

    /// Check the header's proof of work: its target is valid, within the
    /// network limit and `floor` for `height`, and the block hash does not
    /// exceed it.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] naming the failed check.
    pub fn check_proof_of_work(
        &self,
        network: BitcoinNetwork,
        height: u32,
        floor: WorkFloor,
    ) -> Result<(), NetError> {
        let target = target_from_bits(self.bits())?;
        let limit = target_from_bits(network.pow_limit_bits())?;
        if target > limit {
            return Err(malformed(format!(
                "target of bits 0x{:08x} is above the {network} limit",
                self.bits()
            )));
        }
        let floor_target = match floor {
            WorkFloor::NetworkLimitOnly => None,
            WorkFloor::MaxTargetBits(bits) => Some(target_from_bits(bits)?),
            WorkFloor::Checkpoints => match network {
                BitcoinNetwork::Mainnet => MAINNET_CHECKPOINTS
                    .iter()
                    .rev()
                    .find(|(checkpoint, _)| height >= *checkpoint)
                    .map(|(_, bits)| target_from_bits(*bits).map(|t| times_four(&t)))
                    .transpose()?,
                _ => None,
            },
        };
        if let Some(floor_target) = floor_target
            && target > floor_target
        {
            return Err(malformed(format!(
                "target of bits 0x{:08x} is easier than the work floor for height {height}",
                self.bits()
            )));
        }
        let mut hash_be = self.block_hash().0;
        hash_be.reverse();
        if hash_be > target {
            return Err(malformed("the block hash does not meet its own target"));
        }
        Ok(())
    }
}

impl fmt::Debug for BlockHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlockHeader")
            .field("hash", &self.block_hash())
            .field("time", &self.time_unix())
            .field("bits", &format_args!("0x{:08x}", self.bits()))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_targets() -> Result<(), NetError> {
        let t = target_from_bits(0x1d00_ffff)?;
        assert_eq!(hex::encode(t), format!("00000000ffff{}", "0".repeat(52)));
        let t = target_from_bits(0x207f_ffff)?;
        assert_eq!(hex::encode(t), format!("7fffff{}", "0".repeat(58)));
        // Small exponents shift the mantissa right.
        let t = target_from_bits(0x0312_3456)?;
        assert_eq!(&t[29..], &[0x12, 0x34, 0x56]);
        let t = target_from_bits(0x0212_3456)?;
        assert_eq!(&t[30..], &[0x12, 0x34]);
        assert!(target_from_bits(0x0180_0001).is_err(), "negative");
        assert!(target_from_bits(0x1d00_0000).is_err(), "zero");
        assert!(target_from_bits(0x2301_0000).is_err(), "overflow");
        assert!(target_from_bits(0x0100_0001).is_err(), "shifted to zero");
        Ok(())
    }

    #[test]
    fn checkpoints_are_ordered_and_valid() -> Result<(), NetError> {
        for pair in MAINNET_CHECKPOINTS.windows(2) {
            assert!(pair[0].0 < pair[1].0);
        }
        for (_, bits) in MAINNET_CHECKPOINTS {
            target_from_bits(bits)?;
        }
        Ok(())
    }
}
