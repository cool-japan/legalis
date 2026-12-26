//! Solidity shared by the contracts that rely on a proof or on a signed
//! statement.

use crate::functions::ChainResult;
use crate::ident::{checked_address, quoted};
use crate::types_19::{ChainError, ZkProofSystem};

/// The interface of [`super::groth16_verifier`], which the contracts that
/// accept proofs call. A verifier exported by snarkjs has a public input
/// array of fixed length and needs an adapter.
pub const GROTH16_INTERFACE: &str = r#"interface IGroth16Verifier {
    function verifyProof(
        uint256[2] calldata a,
        uint256[2][2] calldata b,
        uint256[2] calldata c,
        uint256[] calldata publicInputs
    ) external view returns (bool);
}
"#;

/// How a contract asks a deployed verifier about proofs with a fixed number
/// of public inputs.
pub(crate) struct ProofCheck {
    /// Type of the verifier's address.
    pub(crate) interface: String,
    /// Declaration of that type, at file level.
    pub(crate) declaration: String,
    /// `_verify(verifier, bytes proof, uint256[] memory publicInputs)`.
    pub(crate) function: String,
}

impl ProofCheck {
    /// Groth16 verifiers have [`GROTH16_INTERFACE`]; the interface of PLONK
    /// verifiers, those of [`super::plonk_verifier`] and those that `snarkjs
    /// zkey export solidityverifier` writes, depends on the number of public
    /// inputs.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for STARKs.
    pub(crate) fn new(system: ZkProofSystem, inputs: usize, what: &str) -> ChainResult<Self> {
        match system {
            ZkProofSystem::Groth16 => Ok(Self {
                interface: "IGroth16Verifier".to_string(),
                declaration: format!("/// @dev Written by verifiers::groth16_verifier\n{GROTH16_INTERFACE}"),
                function: r#"    /// @dev The proof is abi.encode(uint256[2] a, uint256[2][2] b, uint256[2] c)
    function _verify(IGroth16Verifier target, bytes calldata proof, uint256[] memory publicInputs)
        internal view returns (bool)
    {
        if (proof.length != 256) return false;
        (uint256[2] memory a, uint256[2][2] memory b, uint256[2] memory c) =
            abi.decode(proof, (uint256[2], uint256[2][2], uint256[2]));
        return target.verifyProof(a, b, c, publicInputs);
    }
"#
                .to_string(),
            }),
            ZkProofSystem::Plonk => {
                let interface = format!("IPlonkVerifier{inputs}");
                Ok(Self {
                    declaration: format!(
                        r#"/// @dev Written by verifiers::plonk_verifier, or by snarkjs, for {inputs} public inputs
interface {interface} {{
    function verifyProof(
        uint256[24] calldata proof,
        uint256[{inputs}] calldata publicInputs
    ) external view returns (bool);
}}
"#
                    ),
                    function: format!(
                        r#"    /// @dev The proof is abi.encode(uint256[24])
    function _verify({interface} target, bytes calldata proof, uint256[] memory publicInputs)
        internal view returns (bool)
    {{
        if (proof.length != 768) return false;
        uint256[{inputs}] memory signals;
        for (uint256 i = 0; i < {inputs}; i++) {{
            signals[i] = publicInputs[i];
        }}
        return target.verifyProof(abi.decode(proof, (uint256[24])), signals);
    }}
"#
                    ),
                    interface,
                })
            }
            ZkProofSystem::Stark => {
                Err(ChainError::unsupported(format!("{what} with STARK proofs")))
            }
        }
    }
}

/// Fills an array of public inputs.
pub(crate) fn public_inputs(values: &[String]) -> String {
    let mut out = format!(
        "        uint256[] memory inputs = new uint256[]({});\n",
        values.len()
    );
    for (index, value) in values.iter().enumerate() {
        out.push_str(&format!("        inputs[{index}] = {value};\n"));
    }
    out
}

/// A 256-bit word as two public inputs, its upper and its lower half: one
/// input holds less than 254 bits.
pub(crate) fn halves(word: &str) -> [String; 2] {
    [
        format!("uint256({word}) >> 128"),
        format!("uint256(uint128(uint256({word})))"),
    ]
}

/// A base contract that accepts statements signed by registered signers.
///
/// A statement is EIP-712 typed data under a domain with the contract's
/// name, version `1`, chain id and address, so that it is valid for one
/// contract on one chain. Its struct ends in `uint256 nonce, uint256
/// deadline`; the nonce counts the statements about one subject, so that each
/// is used once and in order.
const ATTESTED: &str = r#"/// @dev Accepts EIP-712 statements of registered signers
abstract contract AttestedStatements {
    address public immutable signerAdmin;
    mapping(address => bool) public isSigner;
    /// @notice The nonce of the next statement about a subject
    mapping(bytes32 => uint256) public nonces;
    bytes32 private immutable _nameHash;

    event SignerSet(address indexed signer, bool accepted);

    constructor(string memory name, address firstSigner) {
        require(firstSigner != address(0), "Signer required");
        signerAdmin = msg.sender;
        _nameHash = keccak256(bytes(name));
        isSigner[firstSigner] = true;
        emit SignerSet(firstSigner, true);
    }

    /// @notice Register or remove a signer
    function setSigner(address signer, bool accepted) external {
        require(msg.sender == signerAdmin, "Not authorized");
        require(signer != address(0), "Signer required");
        isSigner[signer] = accepted;
        emit SignerSet(signer, accepted);
    }

    /// @notice The EIP-712 domain separator
    function domainSeparator() public view returns (bytes32) {
        return keccak256(abi.encode(
            keccak256("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)"),
            _nameHash,
            keccak256("1"),
            block.chainid,
            address(this)
        ));
    }

    /// @dev Whether a registered signer signed the statement
    function _isAttested(bytes32 structHash, uint256 deadline, bytes calldata signature)
        internal view returns (bool)
    {
        if (block.timestamp > deadline || signature.length != 65) return false;
        bytes32 r = bytes32(signature[0:32]);
        bytes32 s = bytes32(signature[32:64]);
        uint8 v = uint8(signature[64]);
        // Of the two signatures (r, s) and (r, -s) only the lower one is accepted.
        if (uint256(s) > 0x7fffffffffffffffffffffffffffffff5d576e7357a4501ddfe92f46681b20a0) return false;
        bytes32 digest = keccak256(abi.encodePacked("\x19\x01", domainSeparator(), structHash));
        address signer = ecrecover(digest, v, r, s);
        return signer != address(0) && isSigner[signer];
    }

    /// @dev Requires the statement and uses up the nonce it was signed with
    function _requireAttested(
        bytes32 subject,
        bytes32 structHash,
        uint256 deadline,
        bytes calldata signature
    ) internal {
        require(_isAttested(structHash, deadline, signature), "Statement not attested");
        nonces[subject] += 1;
    }
}
"#;

/// The first signer of a contract with [`AttestedStatements`]: fixed by the
/// configuration, or a constructor argument.
pub(crate) struct Attested {
    /// The base contract.
    pub(crate) base: &'static str,
    /// The constructor's parameter list.
    pub(crate) parameter: &'static str,
    /// The call of the base constructor.
    pub(crate) initializer: String,
}

impl Attested {
    /// # Errors
    ///
    /// [`crate::ChainError::GenerationError`] when the configured address is
    /// not one.
    pub(crate) fn new(contract_name: &str, signer: Option<&str>) -> ChainResult<Self> {
        let (parameter, first) = match signer {
            Some(address) => ("", checked_address("oracle address", address)?),
            None => ("address firstSigner", "firstSigner".to_string()),
        };
        Ok(Self {
            base: ATTESTED,
            parameter,
            initializer: format!("AttestedStatements(\"{}\", {first})", quoted(contract_name)),
        })
    }
}

/// An EIP-712 statement that a contract accepts from its signers.
pub(crate) struct Statement {
    name: &'static str,
    /// How many of the fields tell what the statement is about.
    subject: usize,
    /// `(type, field, expression)`.
    fields: Vec<(&'static str, &'static str, &'static str)>,
}

impl Statement {
    pub(crate) fn new(
        name: &'static str,
        subject: usize,
        fields: &[(&'static str, &'static str, &'static str)],
    ) -> Self {
        Self {
            name,
            subject,
            fields: fields.to_vec(),
        }
    }

    /// `encodeType` of EIP-712.
    fn type_text(&self) -> String {
        let fields: String = self
            .fields
            .iter()
            .map(|(kind, field, _)| format!("{kind} {field},"))
            .collect();
        format!("{}({fields}uint256 nonce,uint256 deadline)", self.name)
    }

    /// The constant with the type hash.
    pub(crate) fn declaration(&self) -> String {
        format!(
            "    /// @notice Type of the statement a signer signs\n    \
             bytes32 public constant {} = keccak256(\n        \"{}\"\n    );\n",
            self.constant(),
            self.type_text()
        )
    }

    fn constant(&self) -> String {
        let mut out = String::new();
        for (index, c) in self.name.char_indices() {
            if c.is_ascii_uppercase() && index > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_uppercase());
        }
        out + "_TYPEHASH"
    }

    fn arguments(&self, count: usize) -> String {
        self.fields
            .iter()
            .take(count)
            .map(|(kind, _, value)| match *kind {
                "string" => format!(", keccak256(bytes({value}))"),
                "bytes" => format!(", keccak256({value})"),
                _ => format!(", {value}"),
            })
            .collect()
    }

    fn hashes(&self) -> String {
        let constant = self.constant();
        format!(
            "        bytes32 subject = keccak256(abi.encode({constant}{}));\n        \
             bytes32 statement = keccak256(abi.encode(\n            \
             {constant}{}, nonces[subject], deadline\n        ));\n",
            self.arguments(self.subject),
            self.arguments(self.fields.len())
        )
    }

    /// Requires `signature` over the statement and uses up its nonce.
    pub(crate) fn require(&self) -> String {
        format!(
            "{}        _requireAttested(subject, statement, deadline, signature);\n",
            self.hashes()
        )
    }

    /// Returns whether `signature` is a valid one now.
    pub(crate) fn test(&self) -> String {
        format!(
            "{}        return _isAttested(statement, deadline, signature);\n",
            self.hashes()
        )
    }
}
