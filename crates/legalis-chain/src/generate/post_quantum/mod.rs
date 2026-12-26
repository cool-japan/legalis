//! Contracts around post-quantum and quantum cryptography: encrypted data and
//! key encapsulation with lattices, keys from quantum key distribution, and a
//! register of digests.
//!
//! Each `.sol` file beside this module is the text of one output or of a part
//! of it, with `__NAME__` in place of the name.

#[cfg(test)]
mod tests;

use super::{SOLIDITY_HEAD, compose, contract, insert, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::checked_name;
use crate::types::{LatticeCryptoConfig, QuantumSafeHash, QuantumSafeHashConfig};
use crate::types_19::{
    ChainError, GeneratedContract, LatticeCryptoPattern, QkdConfig, QkdProtocol, TargetPlatform,
};
use crate::verifiers::solidity::{Attested, Statement};

/// Times a digest can be hashed again: a transaction has at most 2^24 gas
/// (EIP-7825), and hashing a digest costs up to 0.7 million.
const MAX_ITERATIONS: u32 = 16;

/// The interface of a contract that verifies post-quantum signatures.
/// `what` completes "A contract that implements the verification of".
pub(super) fn verifier_interface(what: &str) -> String {
    format!(
        r#"/// @dev A contract that implements the verification of {what}
interface IPostQuantumVerifier {{
    function verify(bytes calldata publicKey, bytes32 messageHash, bytes calldata signature)
        external view returns (bool);
}}
"#
    )
}

fn solidity(name: &str, text: &str, parts: &[(&str, &str)]) -> GeneratedContract {
    let text = compose(&format!("{SOLIDITY_HEAD}{text}"), parts);
    contract(
        name.to_string(),
        insert(&text, &[("__NAME__", name)]),
        TargetPlatform::Solidity,
        None,
    )
}

/// A parameter set of a key encapsulation mechanism.
struct ParameterSet {
    name: &'static str,
    /// Bytes of a public key.
    public_key: u32,
    /// Bytes of a ciphertext.
    capsule: u32,
}

/// The parameter set with the strength of AES with `security` bits.
///
/// Lengths: FIPS 203 (table 3) for ML-KEM; the round-3 submissions to the
/// post-quantum project of NIST for NTRU and NTRU Prime, whose own assignment
/// to the categories 1, 3 and 5 is used; the round-2 submission for NewHope,
/// which has no set in category 3.
fn parameter_set(pattern: LatticeCryptoPattern, security: u32) -> Option<ParameterSet> {
    let (name, public_key, capsule) = match (pattern, security) {
        (LatticeCryptoPattern::ModuleLwe, 128) => ("ML-KEM-512", 800, 768),
        (LatticeCryptoPattern::ModuleLwe, 192) => ("ML-KEM-768", 1184, 1088),
        (LatticeCryptoPattern::ModuleLwe, 256) => ("ML-KEM-1024", 1568, 1568),
        (LatticeCryptoPattern::Ntru, 128) => ("NTRU ntruhps2048509", 699, 699),
        (LatticeCryptoPattern::Ntru, 192) => ("NTRU ntruhps2048677", 930, 930),
        (LatticeCryptoPattern::Ntru, 256) => ("NTRU ntruhps4096821", 1230, 1230),
        (LatticeCryptoPattern::RingLwe, 128) => ("NewHope512-CCA", 928, 1120),
        (LatticeCryptoPattern::RingLwe, 256) => ("NewHope1024-CCA", 1824, 2208),
        (LatticeCryptoPattern::NtruPrime, 128) => ("NTRU Prime sntrup653", 994, 897),
        (LatticeCryptoPattern::NtruPrime, 192) => ("NTRU Prime sntrup857", 1322, 1184),
        (LatticeCryptoPattern::NtruPrime, 256) => ("NTRU Prime sntrup1277", 2067, 1847),
        _ => return None,
    };
    Some(ParameterSet {
        name,
        public_key,
        capsule,
    })
}

impl ContractGenerator {
    /// Generates a contract that keeps data encrypted for the holder of a
    /// lattice key and, with `kem_mode`, records key encapsulations between
    /// registered parties.
    ///
    /// `pattern` and `security_parameter` (128, 192 or 256: the strength of
    /// AES with such a key) select the parameter set, whose lengths the
    /// contract enforces; `key_size` is the smallest length in bits that its
    /// public key has to have. The cryptography happens off-chain.
    ///
    /// A session needs two post-quantum signatures, checked by the verifier
    /// contract that the constructor takes (interface `IPostQuantumVerifier`),
    /// and a confirmation that only the shared secret gives: the initiator
    /// commits to it together with the capsule, the responder reveals it.
    /// Neither the shared secret nor a hash that is used elsewhere goes on
    /// the chain.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, a
    /// `security_parameter` for which the pattern has no parameter set, and a
    /// parameter set whose key is shorter than `key_size`; an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms than
    /// Solidity.
    pub fn generate_lattice_crypto_contract(
        &self,
        contract_name: &str,
        config: &LatticeCryptoConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Lattice cryptography contracts")?;
        checked_name("contract name", contract_name)?;
        let set = parameter_set(config.pattern, config.security_parameter).ok_or_else(|| {
            ChainError::GenerationError(format!(
                "{:?} has no parameter set for a security parameter of {}",
                config.pattern, config.security_parameter
            ))
        })?;
        if set.public_key * 8 < config.key_size {
            return Err(ChainError::GenerationError(format!(
                "a public key of {} has {} bits, less than the key size {}",
                set.name,
                set.public_key * 8,
                config.key_size
            )));
        }
        let key_length = set.public_key.to_string();
        let capsule_length = set.capsule.to_string();
        let mut text = include_str!("lattice.sol").to_string();
        let (notice, state, parameter, setup, functions) = if config.kem_mode {
            text = format!(
                "{}\n{text}",
                verifier_interface("the signature scheme that the parties use")
            );
            (
                ",\n/// and shared secrets that two registered parties establish with it",
                include_str!("kem_state.sol"),
                ", address verifierAddress",
                "        require(verifierAddress.code.length > 0, \"Verifier required\");\n        \
                 pqVerifier = IPostQuantumVerifier(verifierAddress);\n",
                include_str!("kem.sol"),
            )
        } else {
            ("", "", "", "", "")
        };
        Ok(solidity(
            contract_name,
            &text,
            &[
                ("__KEM_NOTICE__", notice),
                ("__KEM_STATE__", state),
                ("__KEM_PARAMETER__", parameter),
                ("__KEM_SETUP__", setup),
                ("__KEM_FUNCTIONS__", functions),
                ("__KEY_LENGTH__", &key_length),
                ("__CAPSULE_LENGTH__", &capsule_length),
                ("__SCHEME__", set.name),
            ],
        ))
    }

    /// Generates a contract that follows the keys of a quantum key
    /// distribution link by their hashes.
    ///
    /// The management system of the link (`oracle_address`, or the
    /// constructor's argument) signs an EIP-712 report `QkdKey` about every
    /// new key; reports are accepted once, in order and from authorised
    /// parties. With `qrng_enabled` a report also carries a random value of
    /// the link's generator, meant as the salt with which both ends derive
    /// their session keys from the key. It is public: it adds no secrecy.
    /// The contract cannot check the quantum channel itself.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier and
    /// an invalid oracle address; an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms than
    /// Solidity.
    pub fn generate_qkd_contract(
        &self,
        contract_name: &str,
        config: &QkdConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "QKD contracts")?;
        checked_name("contract name", contract_name)?;
        let protocol = match config.protocol {
            QkdProtocol::Bb84 => "BB84",
            QkdProtocol::E91 => "E91",
            QkdProtocol::B92 => "B92",
            QkdProtocol::Sarg04 => "SARG04",
        };
        let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
        let mut fields = vec![
            ("string", "protocol", "PROTOCOL"),
            ("bytes32", "newKeyHash", "newKeyHash"),
        ];
        if config.qrng_enabled {
            fields.push(("bytes32", "quantumEntropy", "quantumEntropy"));
        }
        let statement = Statement::new("QkdKey", 0, &fields);
        let only = |text: &'static str| if config.qrng_enabled { text } else { "" };
        let text = format!("{}\n{}", attested.base, include_str!("qkd.sol"));
        Ok(solidity(
            contract_name,
            &text,
            &[
                (
                    "__ENTROPY_STATE__",
                    only(
                        "\n    /// @notice Salt for deriving session keys from the key in use; public, not secret\n    \
                         bytes32 public currentEntropy;\n\n    \
                         event QuantumEntropyUsed(bytes32 indexed entropy, uint256 indexed version);\n",
                    ),
                ),
                (
                    "__ENTROPY_NOTE__",
                    only(
                        "\n    /// @param quantumEntropy Random value of the link's generator, in the same report",
                    ),
                ),
                (
                    "__ENTROPY_PARAMETER__",
                    only("        bytes32 quantumEntropy,\n"),
                ),
                (
                    "__ENTROPY_CHECK__",
                    only("        require(quantumEntropy != bytes32(0), \"Invalid entropy\");\n"),
                ),
                (
                    "__ENTROPY_RECORD__",
                    only(
                        "        currentEntropy = quantumEntropy;\n        \
                         emit QuantumEntropyUsed(quantumEntropy, keyVersion);\n",
                    ),
                ),
                ("__DECLARATION__", &statement.declaration()),
                ("__PARAMETER__", attested.parameter),
                ("__INITIALIZER__", &attested.initializer),
                ("__REQUIRE__", &statement.require()),
                ("__PROTOCOL__", protocol),
                ("__INTERVAL__", &config.refresh_interval.to_string()),
            ],
        ))
    }

    /// Generates a register of digests that the contract computes itself with
    /// the configured function.
    ///
    /// * [`QuantumSafeHash::Sha3`]: SHA3-224, -256, -384 or -512 of FIPS 202,
    ///   which is not the `keccak256` of the EVM (other padding).
    /// * [`QuantumSafeHash::Shake256`] and [`QuantumSafeHash::Blake3`]: any
    ///   whole number of bytes from 224 to 4096 bits.
    /// * [`QuantumSafeHash::Whirlpool`]: 512 bits.
    /// * [`QuantumSafeHash::Groestl`]: 224, 256, 384 or 512 bits, as in the
    ///   final round of the SHA-3 competition.
    ///
    /// With `use_salt` the digest is that of the data followed by the 32
    /// bytes of the salt, which the constructor takes and everybody can read.
    /// These functions have a fixed number of internal rounds; `rounds` is the
    /// number of times, at most 16, that the digest is hashed again.
    ///
    /// The EVM has no instruction for these functions. With the optimizer a
    /// block of SHA-3 or SHAKE256 (136 bytes at 256 bits, 72 bytes at 512)
    /// costs about 0.7 million gas and a block of 64 bytes with BLAKE3 about
    /// 0.2 million, so that a transaction hashes a few kilobytes at most.
    /// Whirlpool costs about 0.5 million gas for every 64 bytes, Groestl about
    /// 0.7 million up to 256 bits of digest and above that 1.8 million for
    /// every 128 bytes.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, a
    /// length that the function does not have, and more than 16 `rounds`; an
    /// error that [`ChainError::is_unsupported`] recognises for other platforms
    /// than Solidity.
    pub fn generate_quantum_safe_hash_contract(
        &self,
        contract_name: &str,
        config: &QuantumSafeHashConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Quantum-safe hash contracts")?;
        checked_name("contract name", contract_name)?;
        let bits = config.output_length;
        let bytes = bits / 8;
        let extendable = bits.is_multiple_of(8) && (224..=4096).contains(&bits);
        let (function, code, rate, suffix, gas) = match config.hash_function {
            QuantumSafeHash::Sha3 if matches!(bits, 224 | 256 | 384 | 512) => (
                format!("SHA3-{bits}"),
                include_str!("sha3.sol"),
                200 - 2 * bytes,
                "0x06",
                format!("about 0.7 million gas for every {} bytes", 200 - 2 * bytes),
            ),
            QuantumSafeHash::Shake256 if extendable => (
                "SHAKE256".to_string(),
                include_str!("sha3.sol"),
                136,
                "0x1f",
                "about 0.7 million gas for every 136 bytes of input and of output".to_string(),
            ),
            QuantumSafeHash::Blake3 if extendable => (
                "BLAKE3".to_string(),
                include_str!("blake3.sol"),
                0,
                "",
                "about 0.2 million gas for every 64 bytes of input and of output".to_string(),
            ),
            QuantumSafeHash::Whirlpool if bits == 512 => (
                "Whirlpool".to_string(),
                include_str!("whirlpool.sol"),
                0,
                "",
                "about 0.5 million gas for every 64 bytes".to_string(),
            ),
            QuantumSafeHash::Groestl if matches!(bits, 224 | 256 | 384 | 512) => (
                format!("Groestl-{bits}"),
                include_str!("groestl.sol"),
                0,
                "",
                if bits > 256 {
                    "about 1.8 million gas for every 128 bytes".to_string()
                } else {
                    "about 0.7 million gas for every 64 bytes".to_string()
                },
            ),
            _ => {
                return Err(ChainError::GenerationError(format!(
                    "{:?} has no output of {bits} bits here",
                    config.hash_function
                )));
            }
        };
        let rounds = config.rounds.unwrap_or(0);
        if rounds > MAX_ITERATIONS {
            return Err(ChainError::GenerationError(format!(
                "a digest hashed {rounds} more times: at most {MAX_ITERATIONS} fit into a transaction"
            )));
        }
        let mut notice = format!("The {function} digest of the data");
        if config.use_salt {
            notice.push_str(" followed by the salt");
        }
        let mut compute = format!(
            "        out = _hash({});\n",
            if config.use_salt {
                "abi.encodePacked(data, globalSalt)"
            } else {
                "data"
            }
        );
        if rounds > 0 {
            notice.push_str(&format!(", hashed {rounds} more times"));
            compute.push_str(&format!(
                "        for (uint256 i = 0; i < {rounds}; i++) {{\n            out = _hash(out);\n        }}\n"
            ));
        }
        let salted = |text: &'static str| if config.use_salt { text } else { "" };
        let text = format!("{}{code}", include_str!("hash.sol"));
        Ok(solidity(
            contract_name,
            &text,
            &[
                (
                    "__SALT_FIELD__",
                    salted(
                        "\n    /// @notice Hashed after the data: separates this register from others; not secret\n    \
                         bytes32 public immutable globalSalt;\n",
                    ),
                ),
                ("__SALT_PARAMETER__", salted("bytes32 _salt")),
                (
                    "__SALT_SETUP__",
                    salted(
                        "\n        require(_salt != bytes32(0), \"Invalid salt\");\n        globalSalt = _salt;\n    ",
                    ),
                ),
                (
                    "__DIGEST_KIND__",
                    if config.use_salt { "view" } else { "pure" },
                ),
                ("__DIGEST_NOTICE__", &notice),
                ("__DIGEST_BODY__", &compute),
                ("__FUNCTION__", &function),
                ("__GAS__", &gas),
                ("__BITS__", &bits.to_string()),
                ("__BYTES__", &bytes.to_string()),
                ("__RATE__", &rate.to_string()),
                ("__SUFFIX__", suffix),
            ],
        ))
    }
}
