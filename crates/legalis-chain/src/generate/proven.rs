//! Contracts that act on zero-knowledge proofs. Each takes the address of a
//! deployed verifier in its constructor and binds what it does to the public
//! inputs of the proof.

use legalis_core::Statute;
use legalis_core::digest::statute_digest;

use super::effects::{ETHER, Outcome, outcome};
use super::post_quantum::verifier_interface;
use super::solidity_effect::SolidityEffect;
use super::{Checks, contract, only_solidity, title};
use crate::contractgenerator_type::ContractGenerator;
use crate::evm::hex_literal;
use crate::functions::{ChainResult, to_pascal_case};
use crate::ident::{checked_name, comment, contract_identifier};
use crate::lowering::circom::Circuit;
use crate::lowering::dialect::{Language, decimal, field_digest};
use crate::lowering::{InputKind, lower};
use crate::verifiers::solidity::{ProofCheck, halves, public_inputs};
use crate::{
    ChainError, GeneratedContract, PrivateStatuteConfig, QuantumResistantConfig,
    QuantumResistantPattern, RecursiveProofConfig, TargetPlatform, ZkProofConfig, ZkProofSystem,
};

fn solidity(name: String, source: String) -> GeneratedContract {
    contract(name, source, TargetPlatform::Solidity, None)
}

fn owned(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

impl ContractGenerator {
    /// Generates a contract for transfers whose amounts stay hidden in
    /// commitments. The deployer issues the first commitments; a transfer
    /// replaces a commitment by another of the same value.
    ///
    /// The constructor takes the verifiers of two circuits, which the caller
    /// provides. The transfer circuit has the public inputs `spent`,
    /// `nullifier` and `newCommitment` and has to prove that the prover may
    /// spend, that the nullifier belongs to the spent commitment and that the
    /// value is conserved. The balance circuit (with `private_balances` or
    /// `range_proofs`) has the public inputs `commitment` and `minimum`.
    /// Which commitment replaces which is visible on the chain.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier and
    /// for a configuration without any function; an error that
    /// [`ChainError::is_unsupported`] recognises for STARKs and for other
    /// platforms than Solidity.
    pub fn generate_zk_privacy(&self, config: &ZkProofConfig) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "ZK privacy contracts")?;
        let name = &config.name;
        checked_name("contract name", name)?;
        let balances = config.private_balances || config.range_proofs;
        let mut declarations = String::new();
        let mut fields = String::new();
        let mut parameters = Vec::new();
        let mut assignments = String::new();
        let mut functions = String::new();
        let mut verify = Vec::new();
        let mut add = |inputs: usize, field: &str| -> ChainResult<()> {
            let check = ProofCheck::new(config.proof_system, inputs, "ZK privacy contracts")?;
            fields.push_str(&format!(
                "    {} public immutable {field};\n",
                check.interface
            ));
            parameters.push(format!("address {field}Address"));
            assignments.push_str(&format!(
                "        require({field}Address.code.length > 0, \"Verifier required\");\n        \
                 {field} = {}({field}Address);\n",
                check.interface
            ));
            if !declarations.contains(&check.declaration) {
                declarations.push_str(&check.declaration);
                declarations.push('\n');
            }
            if !verify.contains(&check.function) {
                verify.push(check.function);
            }
            Ok(())
        };
        if config.private_transfers {
            add(3, "transferVerifier")?;
            functions.push_str(&format!(
                r#"
    /// @notice Replace a commitment by a new one of the same value
    /// @dev Public inputs: spent, nullifier, newCommitment
    function privateTransfer(
        bytes32 spent,
        bytes32 nullifier,
        bytes32 newCommitment,
        bytes calldata proof
    ) external {{
        require(commitments[spent], "Unknown commitment");
        require(!nullifiers[nullifier], "Nullifier used");
        require(!known[newCommitment], "Commitment exists");
{inputs}        require(_verify(transferVerifier, proof, inputs), "Invalid proof");

        nullifiers[nullifier] = true;
        commitments[spent] = false;
        known[newCommitment] = true;
        commitments[newCommitment] = true;
        emit NullifierUsed(nullifier);
        emit CommitmentCreated(newCommitment);
    }}
"#,
                inputs = public_inputs(&owned(&[
                    "uint256(spent)",
                    "uint256(nullifier)",
                    "uint256(newCommitment)",
                ])),
            ));
        }
        if balances {
            add(2, "balanceVerifier")?;
            functions.push_str(&format!(
                r#"
    /// @notice Whether the proof shows that a commitment holds at least `minimum`
    /// @dev Public inputs: commitment, minimum
    function holdsAtLeast(bytes32 commitment, uint256 minimum, bytes calldata proof)
        external view returns (bool)
    {{
        if (!commitments[commitment]) return false;
{inputs}        return _verify(balanceVerifier, proof, inputs);
    }}
"#,
                inputs = public_inputs(&owned(&["uint256(commitment)", "minimum"])),
            ));
        }
        if functions.is_empty() {
            return Err(ChainError::GenerationError(
                "a ZK privacy contract needs private transfers, private balances or range proofs"
                    .to_string(),
            ));
        }
        let range = if config.range_proofs {
            "/// @dev Both circuits have to range-check the values they commit to\n"
        } else {
            ""
        };
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{declarations}/// @title {name} - Privacy-Preserving Contract
/// @notice Keeps commitments and checks {system:?} proofs about them
{range}contract {name} {{
{fields}
    address public immutable issuer;

    /// @notice Commitments that can be spent
    mapping(bytes32 => bool) public commitments;
    /// @notice Commitments that exist or existed
    mapping(bytes32 => bool) public known;
    mapping(bytes32 => bool) public nullifiers;

    event CommitmentCreated(bytes32 indexed commitment);
    event NullifierUsed(bytes32 indexed nullifier);

    constructor({parameters}) {{
{assignments}        issuer = msg.sender;
    }}

    /// @notice Issue a commitment
    function createCommitment(bytes32 commitment) external {{
        require(msg.sender == issuer, "Not authorized");
        require(!known[commitment], "Commitment exists");
        known[commitment] = true;
        commitments[commitment] = true;
        emit CommitmentCreated(commitment);
    }}
{functions}
{verify}}}
"#,
            system = config.proof_system,
            parameters = parameters.join(", "),
            verify = verify.join("\n"),
        );
        Ok(solidity(name.clone(), source))
    }

    /// Generates a contract that keeps the state root of a rollup and moves
    /// it on with Groth16 proofs, and that compresses runs of zero bytes.
    ///
    /// The constructor takes the genesis state root and the verifier
    /// ([`crate::verifiers::groth16_verifier`]) of the rollup's own circuit,
    /// whose public inputs are the upper and lower halves of the old root,
    /// the new root and the Keccak-256 digest of the batch data.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity and
    /// a name that is no identifier.
    pub fn generate_rollup_helper(&self, name: &str) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Rollup helpers")?;
        checked_name("contract name", name)?;
        let inputs: Vec<String> = ["stateRoot", "newStateRoot", "keccak256(batchData)"]
            .iter()
            .flat_map(|word| halves(word))
            .collect();
        let check = ProofCheck::new(ZkProofSystem::Groth16, inputs.len(), "Rollup helpers")?;
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{declaration}
/// @title {name} Rollup Helper
/// @notice Keeps the state root of a rollup; every step needs a proof
contract {name}RollupHelper {{
    {interface} public immutable verifier;
    bytes32 public stateRoot;
    uint256 public batchCount;

    event BatchAccepted(uint256 indexed batch, bytes32 stateRoot);

    constructor(address verifierAddress, bytes32 genesisRoot) {{
        require(verifierAddress.code.length > 0, "Verifier required");
        verifier = {interface}(verifierAddress);
        stateRoot = genesisRoot;
    }}

    /// @notice Whether the proof shows that the batch leads from the current root to the new one
    /// @dev Public inputs: upper and lower halves of the current root, of the new root and of
    /// keccak256(batchData)
    function verifyBatch(bytes32 newStateRoot, bytes calldata batchData, bytes calldata proof)
        public view returns (bool)
    {{
{inputs}        return _verify(verifier, proof, inputs);
    }}

    /// @notice Move on to the new state root
    function submitBatch(bytes32 newStateRoot, bytes calldata batchData, bytes calldata proof)
        external
    {{
        require(verifyBatch(newStateRoot, batchData, proof), "Invalid proof");
        stateRoot = newStateRoot;
        batchCount += 1;
        emit BatchAccepted(batchCount, newStateRoot);
    }}

    /// @notice Replace every run of up to 255 zero bytes by a zero byte and its length
    function compressData(bytes calldata data) external pure returns (bytes memory out) {{
        out = new bytes(2 * data.length);
        uint256 length;
        uint256 i;
        while (i < data.length) {{
            bytes1 current = data[i++];
            out[length++] = current;
            if (current == 0) {{
                uint256 run = 1;
                while (i < data.length && data[i] == 0 && run < 255) {{
                    run++;
                    i++;
                }}
                out[length++] = bytes1(uint8(run));
            }}
        }}
        assembly {{
            mstore(out, length)
        }}
    }}

    /// @notice Undo compressData
    function decompressData(bytes calldata data) external pure returns (bytes memory out) {{
        uint256 length;
        for (uint256 i = 0; i < data.length; i++) {{
            if (data[i] == 0) {{
                i++;
                require(i < data.length && data[i] != 0, "Invalid data");
                length += uint8(data[i]);
            }} else {{
                length++;
            }}
        }}
        out = new bytes(length);
        uint256 position;
        for (uint256 i = 0; i < data.length; i++) {{
            if (data[i] == 0) {{
                i++;
                position += uint8(data[i]);
            }} else {{
                out[position++] = data[i];
            }}
        }}
    }}

{function}}}
"#,
            declaration = check.declaration,
            interface = check.interface,
            inputs = public_inputs(&inputs),
            function = check.function,
        );
        Ok(solidity(format!("{name}RollupHelper"), source))
    }

    /// Generates a contract that records verified proofs about statements,
    /// directly, by a proof that verifies other proofs, and in aggregate.
    ///
    /// The constructor takes one Groth16 verifier
    /// ([`crate::verifiers::groth16_verifier`]) per circuit: that of the
    /// statements, that of the recursion (`enabled`) and that of the
    /// aggregation (`aggregation`). Only the outermost proof is checked on
    /// the chain; that the circuits verify the inner proofs is for the one
    /// who wrote them to show.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity and
    /// a recursion of depth 0.
    pub fn generate_recursive_proof_verifier(
        &self,
        statute: &Statute,
        config: &RecursiveProofConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Recursive proof verifiers")?;
        if config.enabled && config.max_depth == 0 {
            return Err(ChainError::GenerationError(
                "a recursive proof verifier needs a maximum depth of at least 1".to_string(),
            ));
        }
        let name = format!("{}RecursiveVerifier", to_pascal_case(&statute.id));
        let what = "Recursive proof verifiers";
        let check = ProofCheck::new(ZkProofSystem::Groth16, 3, what)?;
        let mut verifiers = vec!["statementVerifier"];
        let mut functions = String::new();
        if config.enabled {
            verifiers.push("recursionVerifier");
            let [high, low] = halves("statement");
            functions.push_str(&format!(
                r#"
    uint256 public constant MAX_DEPTH = {depth};

    /// @notice Accept a statement by a proof that verifies `depth` nested proofs
    /// @param statement keccak256(abi.encode(publicInputs)) of the innermost proof
    /// @dev Public inputs: upper and lower half of the statement, depth
    function verifyRecursiveProof(bytes32 statement, uint256 depth, bytes calldata proof)
        external returns (bool)
    {{
        require(depth > 0 && depth <= MAX_DEPTH, "Invalid depth");
{inputs}        require(_verify(recursionVerifier, proof, inputs), "Invalid proof");
        verifiedStatements[statement] = true;
        emit ProofVerified(statement, depth);
        return true;
    }}
"#,
                depth = config.max_depth,
                inputs = public_inputs(&[high, low, "depth".to_string()]),
            ));
        }
        if config.aggregation {
            verifiers.push("aggregationVerifier");
            let [high, low] = halves("keccak256(abi.encode(statements))");
            functions.push_str(&format!(
                r#"
    event ProofsAggregated(bytes32 indexed aggregatedHash, uint256 count);

    /// @notice Accept several statements by one proof that verifies a proof of each
    /// @dev Public inputs: upper and lower half of keccak256(abi.encode(statements)), their number
    function verifyAggregatedProof(bytes32[] calldata statements, bytes calldata proof)
        external returns (bool)
    {{
        require(statements.length > 0, "Empty batch");
{inputs}        require(_verify(aggregationVerifier, proof, inputs), "Invalid proof");
        for (uint256 i = 0; i < statements.length; i++) {{
            verifiedStatements[statements[i]] = true;
        }}
        emit ProofsAggregated(keccak256(abi.encode(statements)), statements.length);
        return true;
    }}
"#,
                inputs = public_inputs(&[high, low, "statements.length".to_string()]),
            ));
        }
        if config.batch_verification {
            functions.push_str(
                r#"
    /// @notice Verify several proofs of the statement circuit one by one
    function verifyBatchProofs(bytes[] calldata proofs, uint256[][] calldata publicInputs)
        external returns (bool)
    {
        require(proofs.length > 0 && proofs.length == publicInputs.length, "Invalid batch");
        for (uint256 i = 0; i < proofs.length; i++) {
            _accept(proofs[i], publicInputs[i]);
        }
        return true;
    }
"#,
            );
        }
        let fields: String = verifiers
            .iter()
            .map(|field| format!("    {} public immutable {field};\n", check.interface))
            .collect();
        let parameters: Vec<String> = verifiers
            .iter()
            .map(|field| format!("address {field}Address"))
            .collect();
        let assignments: String = verifiers
            .iter()
            .map(|field| {
                format!(
                    "        require({field}Address.code.length > 0, \"Verifier required\");\n        \
                     {field} = {}({field}Address);\n",
                    check.interface
                )
            })
            .collect();
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{declaration}
/// @title {name} - Proof Verifier
/// @notice Records statements proved for: {title}
/// @dev A statement is keccak256(abi.encode(publicInputs)) of the statement circuit
contract {name} {{
{fields}
    mapping(bytes32 => bool) public verifiedStatements;

    event ProofVerified(bytes32 indexed statement, uint256 depth);

    constructor({parameters}) {{
{assignments}    }}

    /// @notice Verify a proof of the statement circuit
    function verifySingleProof(bytes calldata proof, uint256[] calldata publicInputs)
        external returns (bool)
    {{
        _accept(proof, publicInputs);
        return true;
    }}
{functions}
    function _accept(bytes calldata proof, uint256[] calldata publicInputs) internal {{
        require(_verify(statementVerifier, proof, publicInputs), "Invalid proof");
        bytes32 statement = keccak256(abi.encode(publicInputs));
        verifiedStatements[statement] = true;
        emit ProofVerified(statement, 0);
    }}

{function}}}
"#,
            declaration = check.declaration,
            title = title(statute),
            parameters = parameters.join(", "),
            function = check.function,
        );
        Ok(solidity(name, source))
    }

    /// Generates the circuit for
    /// [`ContractGenerator::generate_private_statute_contract`]: it proves
    /// that the statute applies to facts that nobody but the prover sees and
    /// that someone the contract trusts has committed to.
    ///
    /// The commitment is `Poseidon(facts..., beneficiary, salt)` with the
    /// facts in the order of the comment in the circuit, the nullifier is
    /// `Poseidon(salt, publicStatuteId)` (both circomlib's Poseidon). Whoever
    /// commits has to use a random salt below the field order and one
    /// commitment per beneficiary. Public signals in order: `nullifier`,
    /// `factsCommitment`, `publicStatuteId`, `publicTimestamp` and, unless
    /// `hide_effects`, `beneficiary`.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`], and those of
    /// [`ContractGenerator::generate_private_statute_contract`].
    pub fn generate_private_statute_circuit(
        &self,
        statute: &Statute,
        config: &PrivateStatuteConfig,
    ) -> ChainResult<GeneratedContract> {
        check_private(config)?;
        let name = format!(
            "{}PrivateCircuit",
            contract_identifier(TargetPlatform::Circom, &statute.id)
        );
        let rule = lower(statute, "Circom")?;
        let mut circuit = Circuit::new(&rule.inputs, "s");
        circuit.range_checks();
        let mut conditions = Vec::new();
        for (index, check) in rule.checks.iter().enumerate() {
            let condition = format!("condition_{}", index + 1);
            circuit.define(&condition, check)?;
            conditions.push(condition);
        }
        circuit.conclude("eligible", conditions);
        let mut code = circuit.into_code();
        let mut signals = String::new();
        let mut committed = Vec::new();
        for input in &rule.inputs {
            if input.kind == InputKind::Time {
                signals.push_str(&format!("    signal {};\n", input.name));
                code = format!("    {} <== publicTimestamp;\n{code}", input.name);
            } else {
                signals.push_str(&format!("    signal input {};\n", input.name));
                committed.push(input.name.clone());
            }
        }
        committed.extend(owned(&["beneficiary", "salt"]));
        code.push_str(&format!(
            "    eligible === 1;\n    publicStatuteId === {};\n    \
             component timestamp_bits = Num2Bits(64);\n    \
             timestamp_bits.in <== publicTimestamp;\n    \
             component beneficiary_bits = Num2Bits(160);\n    \
             beneficiary_bits.in <== beneficiary;\n    \
             component commitment = Poseidon({});\n",
            decimal(&field_digest(&statute.id)),
            committed.len()
        ));
        for (index, field) in committed.iter().enumerate() {
            code.push_str(&format!("    commitment.inputs[{index}] <== {field};\n"));
        }
        code.push_str(
            "    commitment.out === factsCommitment;\n    \
             component spent = Poseidon(2);\n    spent.inputs[0] <== salt;\n    \
             spent.inputs[1] <== publicStatuteId;\n    nullifier <== spent.out;\n",
        );
        let beneficiary = if config.hide_effects {
            ""
        } else {
            ", beneficiary"
        };
        let title = title(statute);
        let notes = Checks::new(Language::Noir, rule).input_notes("//   ");
        let source = format!(
            r#"pragma circom 2.0.0;

include "circomlib/circuits/bitify.circom";
include "circomlib/circuits/comparators.circom";
include "circomlib/circuits/poseidon.circom";

// {title}
// Circuit: {name}
//
// Facts, in the order of the commitment (a text is the first 31 bytes of the
// Keccak-256 digest of its UTF-8 bytes, big-endian):
{notes}
template {name}() {{
    signal input factsCommitment;
    signal input publicStatuteId;
    signal input publicTimestamp;
    signal input beneficiary;
    signal input salt;
{signals}    signal eligible;
    signal output nullifier;

{code}}}

component main {{public [factsCommitment, publicStatuteId, publicTimestamp{beneficiary}]}} = {name}();
"#
        );
        Ok(contract(name, source, TargetPlatform::Circom, None))
    }

    /// Generates a contract that executes a statute without learning the
    /// facts: it accepts proofs of the circuit of
    /// [`ContractGenerator::generate_private_statute_circuit`].
    ///
    /// The deployer commits to the facts of a person; the proof shows that
    /// the statute applies to facts under such a commitment. The constructor
    /// takes the deployed verifier of the circuit: for Groth16 that of
    /// [`crate::verifiers::groth16_verifier`], for PLONK that of
    /// [`crate::verifiers::plonk_verifier`]. With `hide_effects` the
    /// contract records only that somebody's right was executed.
    ///
    /// Otherwise an execution applies the effect to the beneficiary that the
    /// proof is about: a grant makes it `entitled`, a payment is made out of
    /// what the contract holds, every other effect is recorded in
    /// `effectApplied`. Without the money the execution is refused, and the
    /// proof can be used later.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`], and an error that
    /// [`ChainError::is_unsupported`] recognises for STARKs, for a payment
    /// with `hide_effects`, for other platforms than Solidity and where nothing would be private
    /// (`use_zk_proofs` or `hide_preconditions` not set).
    pub fn generate_private_statute_contract(
        &self,
        statute: &Statute,
        config: &PrivateStatuteConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Private statute contracts")?;
        check_private(config)?;
        // The circuit exists: refuse here what it cannot check.
        lower(statute, "Circom")?;
        let effect = SolidityEffect::new(statute, Some(ETHER))?;
        if config.hide_effects && matches!(outcome(statute, Some(ETHER))?, Outcome::Paid(_)) {
            return Err(ChainError::unsupported(
                "a payment with hidden effects: the chain shows who is paid, and how much",
            ));
        }
        let name = format!("Private{}", to_pascal_case(&statute.id));
        let mut values = owned(&[
            "uint256(nullifier)",
            "uint256(factsCommitment)",
            "STATUTE_ID",
            "timestamp",
        ]);
        let (parameter, record, state) = if config.hide_effects {
            (
                "",
                "        executions = keccak256(abi.encode(executions, nullifier));\n".to_string(),
                "    /// @notice Hash chain of the nullifiers of all executions\n    \
                 bytes32 public executions;\n"
                    .to_string(),
            )
        } else {
            values.push("uint256(uint160(beneficiary))".to_string());
            let (record, state) = effect.on_proof("attester");
            ("        address beneficiary,\n", record, state)
        };
        let check = ProofCheck::new(
            config.proof_system,
            values.len(),
            "Private statute contracts",
        )?;
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{declaration}
/// @title {name} - Private Statute Execution
/// @notice {title}
/// @dev Accepts {system:?} proofs of the circuit of generate_private_statute_circuit
contract {name} {{
    /// @notice First 31 bytes of the Keccak-256 digest of the statute's id
    uint256 public constant STATUTE_ID = {id};
    /// @notice SHA-256 digest of the statute's canonical form
    bytes32 public constant STATUTE_DIGEST = {digest};
    /// @notice Seconds for which a proof is accepted
    uint256 public constant MAX_PROOF_AGE = 1 hours;

    /// @notice Verifier contract: {verifier}
    {interface} public immutable verifier;
    /// @notice Who vouches for the facts
    address public immutable attester;

    /// @notice Commitments to facts that the attester vouches for
    mapping(bytes32 => bool) public factsCommitments;
    /// @notice Nullifiers of executed rights
    mapping(bytes32 => bool) public nullifiers;
{state}
    event FactsCommitted(bytes32 indexed factsCommitment, bool valid);
    event StatuteExecutedPrivately(bytes32 indexed factsCommitment, bytes32 indexed nullifier);

    constructor(address verifierAddress) {{
        require(verifierAddress.code.length > 0, "Verifier required");
        verifier = {interface}(verifierAddress);
        attester = msg.sender;
    }}

    /// @notice Vouch for the facts under a commitment, or withdraw that
    function setFactsCommitment(bytes32 factsCommitment, bool valid) external {{
        require(msg.sender == attester, "Not authorized");
        factsCommitments[factsCommitment] = valid;
        emit FactsCommitted(factsCommitment, valid);
    }}

    /// @notice Execute the statute with a proof that it applies
    /// @param timestamp The time the proof is about, in Unix seconds
    function executePrivate(
        bytes32 factsCommitment,
        uint256 timestamp,
{parameter}        bytes32 nullifier,
        bytes calldata proof
    ) external returns (bool) {{
        require(!nullifiers[nullifier], "Nullifier already used");
        require(factsCommitments[factsCommitment], "Unknown facts");
        require(
            timestamp <= block.timestamp && block.timestamp - timestamp <= MAX_PROOF_AGE,
            "Proof not current"
        );
{inputs}        require(_verify(verifier, proof, inputs), "Invalid zero-knowledge proof");

        nullifiers[nullifier] = true;
{record}        emit StatuteExecutedPrivately(factsCommitment, nullifier);
        return true;
    }}

{function}}}
"#,
            declaration = check.declaration,
            title = title(statute),
            system = config.proof_system,
            id = decimal(&field_digest(&statute.id)),
            digest = hex_literal(
                statute_digest(statute)
                    .map_err(|e| ChainError::GenerationError(e.to_string()))?
                    .as_bytes()
            ),
            verifier = comment(&config.verifier_name),
            interface = check.interface,
            inputs = public_inputs(&values),
            function = check.function,
        );
        Ok(solidity(name, source))
    }

    /// Generates a contract that records signatures of a post-quantum key.
    ///
    /// The EVM has no instruction for these signatures. The constructor takes
    /// the address of a verifier contract (interface
    /// `IPostQuantumVerifier`) and the public key, whose length has to fit
    /// the scheme and the security level. With `hybrid_mode` an ECDSA
    /// signature of the same message is required as well.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier and a security level for which the scheme
    /// has no parameter set; an error that [`ChainError::is_unsupported`]
    /// recognises for Kyber, which encapsulates keys and does not sign.
    pub fn generate_quantum_resistant_contract(
        &self,
        contract_name: &str,
        config: &QuantumResistantConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Quantum-resistant contracts")?;
        checked_name("contract name", contract_name)?;
        let level = config.security_level;
        let (scheme, key_length) = match (config.pattern, level) {
            (QuantumResistantPattern::Kyber, _) => {
                return Err(ChainError::unsupported(
                    "signatures with CRYSTALS-Kyber, a key encapsulation mechanism",
                ));
            }
            (QuantumResistantPattern::Dilithium, 2) => ("CRYSTALS-Dilithium", Some(1312)),
            (QuantumResistantPattern::Dilithium, 3) => ("CRYSTALS-Dilithium", Some(1952)),
            (QuantumResistantPattern::Dilithium, 5) => ("CRYSTALS-Dilithium", Some(2592)),
            (QuantumResistantPattern::Falcon, 1) => ("Falcon", Some(897)),
            (QuantumResistantPattern::Falcon, 5) => ("Falcon", Some(1793)),
            (QuantumResistantPattern::SphincsPlus, 1) => ("SPHINCS+", Some(32)),
            (QuantumResistantPattern::SphincsPlus, 3) => ("SPHINCS+", Some(48)),
            (QuantumResistantPattern::SphincsPlus, 5) => ("SPHINCS+", Some(64)),
            _ => ("", None),
        };
        let Some(key_length) = key_length else {
            return Err(ChainError::GenerationError(format!(
                "{:?} has no parameter set for security level {level}",
                config.pattern
            )));
        };
        let (field, parameter, assignment, verify) = if config.hybrid_mode {
            (
                "    /// @notice Address of the ECDSA key\n    address public immutable classicalAddress;\n",
                ", address _classicalAddress",
                "        require(_classicalAddress != address(0), \"Classical address required\");\n        \
                 classicalAddress = _classicalAddress;\n",
                r#"    /// @notice Record a message that both keys signed
    function verifyHybridSignature(
        bytes32 messageHash,
        bytes calldata pqSignature,
        uint8 v,
        bytes32 r,
        bytes32 s
    ) external returns (bool) {
        require(ecrecover(messageHash, v, r, s) == classicalAddress, "Invalid classical signature");
        return _accept(messageHash, pqSignature);
    }
"#,
            )
        } else {
            (
                "",
                "",
                "",
                r#"    /// @notice Record a message that the key signed
    function verifyQuantumResistantSignature(bytes32 messageHash, bytes calldata signature)
        external returns (bool)
    {
        return _accept(messageHash, signature);
    }
"#,
            )
        };
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{interface}
/// @title {contract_name} - Quantum-Resistant Contract
/// @notice Records messages signed with {scheme}, security level {level}
/// @dev The deployed verifier decides about the post-quantum signature
contract {contract_name} {{
    IPostQuantumVerifier public immutable pqVerifier;
    /// @notice Post-quantum public key
    bytes public quantumResistantPublicKey;
{field}
    /// @notice Messages whose signatures were verified
    mapping(bytes32 => bool) public verifiedSignatures;

    event SignatureVerified(bytes32 indexed messageHash);

    constructor(address verifierAddress, bytes memory _pqPublicKey{parameter}) {{
        require(verifierAddress.code.length > 0, "Verifier required");
        require(_pqPublicKey.length == {key_length}, "Invalid public key");
        pqVerifier = IPostQuantumVerifier(verifierAddress);
        quantumResistantPublicKey = _pqPublicKey;
{assignment}    }}

{verify}
    function _accept(bytes32 messageHash, bytes calldata signature) internal returns (bool) {{
        require(
            pqVerifier.verify(quantumResistantPublicKey, messageHash, signature),
            "Invalid post-quantum signature"
        );
        verifiedSignatures[messageHash] = true;
        emit SignatureVerified(messageHash);
        return true;
    }}
}}
"#,
            interface = verifier_interface(&format!("{scheme}, level {level}")),
        );
        Ok(solidity(contract_name.to_string(), source))
    }
}

fn check_private(config: &PrivateStatuteConfig) -> ChainResult<()> {
    if !config.use_zk_proofs || !config.hide_preconditions {
        return Err(ChainError::unsupported(
            "a private statute with public preconditions: use the contract of `generate`, which \
             checks them itself",
        ));
    }
    if config.proof_system == ZkProofSystem::Stark {
        return Err(ChainError::unsupported(
            "a private statute with STARK proofs",
        ));
    }
    Ok(())
}
