//! Contracts that record what an oracle found out: identity, biometrics,
//! compliance and risk. A finding enters the contract with an EIP-712
//! signature of a registered signer, or in a transaction of the oracle.

use super::{contract, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_address, checked_name};
use crate::verifiers::solidity::{Attested, ProofCheck, Statement, halves, public_inputs};
use crate::{
    BiometricConfig, BiometricType, ChainError, ComplianceMode, DnaIdentityConfig,
    GeneratedContract, MLRiskAssessmentConfig, PersonalLegalAgentConfig,
    PredictiveComplianceConfig, RiskType, SsiConfig, SsiStandard, TargetPlatform, ZkProofSystem,
};

fn percentage(what: &str, value: u8, minimum: u8) -> ChainResult<u8> {
    if (minimum..=100).contains(&value) {
        Ok(value)
    } else {
        Err(ChainError::GenerationError(format!(
            "{what} is {value}, not between {minimum} and 100"
        )))
    }
}

fn when(condition: bool, text: &str) -> &str {
    if condition { text } else { "" }
}

impl ContractGenerator {
    /// Generates a contract that records which accounts belong to which
    /// genetic profile.
    ///
    /// The contract holds a hash of the profile only. The comparison happens
    /// off-chain: a registered signer (`oracle_address`, or the constructor's
    /// argument) signs `DnaMatch` or `AncestryResult` with the number of
    /// markers it compared, which has to reach `marker_count`.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier and an invalid oracle address.
    pub fn generate_dna_identity_contract(
        &self,
        contract_name: &str,
        config: &DnaIdentityConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "DNA identity contracts")?;
        checked_name("contract name", contract_name)?;
        let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
        let matched = Statement::new(
            "DnaMatch",
            1,
            &[
                ("address", "user", "user"),
                ("bytes32", "geneticHash", "profiles[user].geneticHash"),
                ("uint256", "markers", "markers"),
                ("bool", "matches", "matches"),
            ],
        );
        let ancestry = if config.ancestry_verification {
            let statement = Statement::new(
                "AncestryResult",
                2,
                &[
                    ("address", "user1", "user1"),
                    ("address", "user2", "user2"),
                    ("bytes32", "geneticHash1", "profiles[user1].geneticHash"),
                    ("bytes32", "geneticHash2", "profiles[user2].geneticHash"),
                    ("bool", "related", "related"),
                ],
            );
            format!(
                r#"
{declaration}
    /// @notice Whether two accounts were found to be related
    mapping(address => mapping(address => bool)) public ancestryLinks;

    event AncestryVerified(address indexed user1, address indexed user2, bool related);

    /// @notice Record the signed result of an ancestry analysis
    function verifyAncestry(
        address user1,
        address user2,
        bool related,
        uint256 deadline,
        bytes calldata signature
    ) external returns (bool) {{
        require(user1 != user2, "Same user");
        require(profiles[user1].verified && profiles[user2].verified, "Profiles not verified");
{require}
        ancestryLinks[user1][user2] = related;
        ancestryLinks[user2][user1] = related;
        emit AncestryVerified(user1, user2, related);
        return related;
    }}
"#,
                declaration = statement.declaration(),
                require = statement.require(),
            )
        } else {
            String::new()
        };
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{base}
/// @title {contract_name} - DNA-Based Identity Contract
/// @notice Records matches of genetic profiles that a registered signer attests
/// @dev Holds a hash of the profile; salt it off-chain, since genetic data can be guessed
contract {contract_name} is AttestedStatements {{
    /// @notice DNA profile (hashed genetic markers)
    struct DnaProfile {{
        bytes32 geneticHash;
        address owner;
        uint256 createdAt;
        bool verified;
    }}

    mapping(address => DnaProfile) public profiles;

    /// @notice Markers a comparison has to cover
    uint256 public constant REQUIRED_MARKERS = {markers};

{declaration}
    event DnaProfileRegistered(address indexed owner, bytes32 geneticHash);
    event DnaVerified(address indexed user, bool verified);

    constructor({parameter}) {initializer} {{}}

    /// @notice Register the hash of a DNA profile
    function registerDnaProfile(bytes32 geneticHash) external {{
        require(!profiles[msg.sender].verified, "Already registered");
        require(geneticHash != bytes32(0), "Invalid genetic hash");
        profiles[msg.sender] = DnaProfile({{
            geneticHash: geneticHash,
            owner: msg.sender,
            createdAt: block.timestamp,
            verified: false
        }});
        emit DnaProfileRegistered(msg.sender, geneticHash);
    }}

    /// @notice Record the signed result of comparing a sample with the profile
    function verifyDna(
        address user,
        uint256 markers,
        bool matches,
        uint256 deadline,
        bytes calldata signature
    ) external returns (bool) {{
        require(profiles[user].createdAt > 0, "Profile not found");
        require(markers >= REQUIRED_MARKERS, "Too few markers");
{require}
        profiles[user].verified = matches;
        emit DnaVerified(user, matches);
        return matches;
    }}
{ancestry}}}
"#,
            base = attested.base,
            markers = config.marker_count,
            declaration = matched.declaration(),
            parameter = attested.parameter,
            initializer = attested.initializer,
            require = matched.require(),
        );
        Ok(solidity(contract_name, source))
    }

    /// Generates a contract that records biometric comparisons.
    ///
    /// The contract holds a hash of the template only. The comparison happens
    /// off-chain: a registered signer (`oracle_address`, or the constructor's
    /// argument) signs `BiometricMatch` with the confidence it found and
    /// whether the sample came from a live person.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier, an invalid oracle address and a threshold
    /// that is not between 1 and 100.
    pub fn generate_biometric_contract(
        &self,
        contract_name: &str,
        config: &BiometricConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Biometric contracts")?;
        checked_name("contract name", contract_name)?;
        let threshold = percentage("the biometric threshold", config.threshold, 1)?;
        let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
        let biometric = match config.biometric_type {
            BiometricType::Fingerprint => "Fingerprint",
            BiometricType::FacialRecognition => "Facial Recognition",
            BiometricType::IrisScan => "Iris Scan",
            BiometricType::VoiceRecognition => "Voice Recognition",
            BiometricType::MultiFactor => "Multi-Factor Biometric",
        };
        let statement = Statement::new(
            "BiometricMatch",
            1,
            &[
                ("address", "user", "user"),
                ("bytes32", "templateHash", "templates[user].templateHash"),
                ("uint8", "confidenceScore", "confidenceScore"),
                ("bool", "live", "live"),
            ],
        );
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{base}
/// @title {contract_name} - Biometric Verification Contract
/// @notice Records results of {biometric} verification that a registered signer attests
/// @dev Threshold: {threshold}%, liveness required: {liveness}
contract {contract_name} is AttestedStatements {{
    /// @notice Biometric template (hash only)
    struct BiometricTemplate {{
        bytes32 templateHash;
        address owner;
        uint256 enrolledAt;
        bool active;
    }}

    mapping(address => BiometricTemplate) public templates;

    /// @notice Verification attempts
    struct VerificationAttempt {{
        uint256 timestamp;
        bool successful;
        uint8 confidenceScore;
    }}

    mapping(address => VerificationAttempt[]) public verificationHistory;

    uint8 public constant THRESHOLD = {threshold};

{declaration}
    event BiometricEnrolled(address indexed user, bytes32 templateHash);
    event VerificationAttempted(address indexed user, bool successful, uint8 score);
    event TemplateRevoked(address indexed user);

    constructor({parameter}) {initializer} {{}}

    /// @notice Enroll biometric template
    /// @dev Template data processed off-chain, only hash stored
    function enrollBiometric(bytes32 templateHash) external {{
        require(!templates[msg.sender].active, "Already enrolled");
        require(templateHash != bytes32(0), "Invalid template");
        templates[msg.sender] = BiometricTemplate({{
            templateHash: templateHash,
            owner: msg.sender,
            enrolledAt: block.timestamp,
            active: true
        }});
        emit BiometricEnrolled(msg.sender, templateHash);
    }}

    /// @notice Record the signed result of a comparison with the enrolled template
    function verifyBiometric(
        address user,
        uint8 confidenceScore,
        bool live,
        uint256 deadline,
        bytes calldata signature
    ) external returns (bool) {{
        require(templates[user].active, "User not enrolled");
        require(confidenceScore <= 100, "Invalid score");
{require}
        bool successful = confidenceScore >= THRESHOLD{live};
        verificationHistory[user].push(VerificationAttempt({{
            timestamp: block.timestamp,
            successful: successful,
            confidenceScore: confidenceScore
        }}));
        emit VerificationAttempted(user, successful, confidenceScore);
        return successful;
    }}

    /// @notice Revoke biometric template
    function revokeBiometric() external {{
        require(templates[msg.sender].active, "Not enrolled");
        templates[msg.sender].active = false;
        emit TemplateRevoked(msg.sender);
    }}

    /// @notice Get verification history count
    function getVerificationCount(address user) external view returns (uint256) {{
        return verificationHistory[user].length;
    }}
}}
"#,
            base = attested.base,
            liveness = config.liveness_detection,
            declaration = statement.declaration(),
            parameter = attested.parameter,
            initializer = attested.initializer,
            require = statement.require(),
            live = when(config.liveness_detection, " && live"),
        );
        Ok(solidity(contract_name, source))
    }

    /// Generates a contract that keeps the findings of a legal analysis
    /// service about its users: compliance checks, contract reviews and risk
    /// assessments.
    ///
    /// The analysis happens off-chain. A registered signer
    /// (`ai_model_address`, or the constructor's argument) signs every
    /// finding; the contract computes none.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier and an invalid signer address.
    pub fn generate_personal_legal_agent_contract(
        &self,
        contract_name: &str,
        config: &PersonalLegalAgentConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Personal legal agent contracts")?;
        checked_name("contract name", contract_name)?;
        let attested = Attested::new(contract_name, config.ai_model_address.as_deref())?;
        let mut parts = String::new();
        if config.auto_compliance {
            let statement = Statement::new(
                "ComplianceFinding",
                1,
                &[
                    ("address", "user", "msg.sender"),
                    ("bytes32", "checkHash", "checkHash"),
                    ("string", "jurisdiction", "jurisdiction"),
                    ("bool", "passed", "passed"),
                ],
            );
            parts.push_str(&format!(
                r#"
    /// @notice Compliance checks
    struct ComplianceCheck {{
        bytes32 checkHash;
        uint256 timestamp;
        bool passed;
        string jurisdiction;
    }}

    mapping(address => ComplianceCheck[]) public complianceHistory;

{declaration}
    event ComplianceCheckPerformed(address indexed user, bool passed, string jurisdiction);

    /// @notice Record a signed compliance finding about the caller
    /// @param checkHash Hash of what was checked
    function performComplianceCheck(
        bytes32 checkHash,
        string calldata jurisdiction,
        bool passed,
        uint256 deadline,
        bytes calldata signature
    ) external returns (bool) {{
        require(profiles[msg.sender].active, "Profile not found");
{require}
        complianceHistory[msg.sender].push(ComplianceCheck({{
            checkHash: checkHash,
            timestamp: block.timestamp,
            passed: passed,
            jurisdiction: jurisdiction
        }}));
        emit ComplianceCheckPerformed(msg.sender, passed, jurisdiction);
        return passed;
    }}
"#,
                declaration = statement.declaration(),
                require = statement.require(),
            ));
        }
        if config.contract_review {
            let statement = Statement::new(
                "ContractReview",
                1,
                &[
                    ("bytes32", "contractHash", "contractHash"),
                    ("uint256", "riskScore", "riskScore"),
                    ("bytes32", "analysisHash", "analysisHash"),
                ],
            );
            parts.push_str(&format!(
                r#"
    /// @notice Contract review results
    struct ReviewResult {{
        bytes32 contractHash;
        uint256 riskScore;
        bytes32 analysisHash;
        uint256 timestamp;
    }}

    mapping(bytes32 => ReviewResult) public reviews;

{declaration}
    event ContractReviewed(bytes32 indexed contractHash, uint256 riskScore);

    /// @notice Record the signed review of a contract
    /// @param contractHash Keccak-256 digest of the contract
    /// @param riskScore 0 (none) to 100
    /// @param analysisHash Hash of the written analysis
    function reviewContract(
        bytes32 contractHash,
        uint256 riskScore,
        bytes32 analysisHash,
        uint256 deadline,
        bytes calldata signature
    ) external returns (uint256) {{
        require(riskScore <= 100, "Invalid score");
{require}
        reviews[contractHash] = ReviewResult({{
            contractHash: contractHash,
            riskScore: riskScore,
            analysisHash: analysisHash,
            timestamp: block.timestamp
        }});
        emit ContractReviewed(contractHash, riskScore);
        return riskScore;
    }}
"#,
                declaration = statement.declaration(),
                require = statement.require(),
            ));
        }
        if config.risk_assessment {
            let statement = Statement::new(
                "RiskFinding",
                1,
                &[
                    ("address", "user", "msg.sender"),
                    ("uint256", "riskScore", "riskScore"),
                    ("bytes32", "analysisHash", "analysisHash"),
                ],
            );
            parts.push_str(&format!(
                r#"
    /// @notice Risk assessment of a user
    struct RiskResult {{
        uint256 riskScore;
        bytes32 analysisHash;
        uint256 timestamp;
    }}

    mapping(address => RiskResult) public risks;

{declaration}
    event RiskAssessed(address indexed user, uint256 riskScore);

    /// @notice Record a signed risk assessment of the caller
    /// @param riskScore 0 (none) to 100
    function recordRisk(
        uint256 riskScore,
        bytes32 analysisHash,
        uint256 deadline,
        bytes calldata signature
    ) external {{
        require(profiles[msg.sender].active, "Profile not found");
        require(riskScore <= 100, "Invalid score");
{require}
        risks[msg.sender] = RiskResult({{
            riskScore: riskScore,
            analysisHash: analysisHash,
            timestamp: block.timestamp
        }});
        emit RiskAssessed(msg.sender, riskScore);
    }}
"#,
                declaration = statement.declaration(),
                require = statement.require(),
            ));
        }
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{base}
/// @title {contract_name} - Personal Legal Agent Contract
/// @notice Keeps the findings that a registered signer attests about its users
/// @dev Compliance: {compliance}, contract review: {review}, risk assessment: {risk}
contract {contract_name} is AttestedStatements {{
    /// @notice User legal profile
    struct LegalProfile {{
        address user;
        bytes32 profileHash;
        uint256 createdAt;
        bool active;
    }}

    mapping(address => LegalProfile) public profiles;

    event ProfileCreated(address indexed user, bytes32 profileHash);

    constructor({parameter}) {initializer} {{}}

    /// @notice Create legal profile
    function createProfile(bytes32 profileHash) external {{
        require(!profiles[msg.sender].active, "Profile already exists");
        profiles[msg.sender] = LegalProfile({{
            user: msg.sender,
            profileHash: profileHash,
            createdAt: block.timestamp,
            active: true
        }});
        emit ProfileCreated(msg.sender, profileHash);
    }}
{parts}}}
"#,
            base = attested.base,
            compliance = config.auto_compliance,
            review = config.contract_review,
            risk = config.risk_assessment,
            parameter = attested.parameter,
            initializer = attested.initializer,
        );
        Ok(solidity(contract_name, source))
    }

    /// Generates a registry of identities and of the credentials that
    /// registered identities issue to each other.
    ///
    /// The contract holds hashes: of DID documents and of credentials. Who
    /// relies on a credential has to decide whether its issuer may issue it.
    /// With `zk_proofs` the constructor takes a deployed Groth16 verifier
    /// ([`crate::verifiers::groth16_verifier`]) of a circuit that proves a
    /// claim about a credential with a given hash.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier and an invalid registry address.
    pub fn generate_ssi_contract(
        &self,
        contract_name: &str,
        config: &SsiConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "SSI contracts")?;
        checked_name("contract name", contract_name)?;
        let standard = match config.standard {
            SsiStandard::Did => "W3C Decentralized Identifiers (DIDs)",
            SsiStandard::VerifiableCredentials => "W3C Verifiable Credentials",
            SsiStandard::Sovrin => "Sovrin SSI",
            SsiStandard::Uport => "uPort",
        };
        let registry = match &config.registry_address {
            Some(address) => format!(
                "    /// @notice Registry that lists this contract; not consulted here\n    \
                 address public constant REGISTRY = {};\n\n",
                checked_address("registry address", address)?
            ),
            None => String::new(),
        };
        let revoke = when(
            config.revocation_enabled,
            r#"
    event CredentialRevoked(bytes32 indexed credentialId, address indexed issuer);

    /// @notice Revoke a credential
    function revokeCredential(bytes32 credentialId) external {
        require(credentials[credentialId].issuer == msg.sender, "Only issuer can revoke");
        require(!credentials[credentialId].revoked, "Already revoked");
        credentials[credentialId].revoked = true;
        emit CredentialRevoked(credentialId, msg.sender);
    }
"#,
        );
        let (declaration, proofs) = if config.zk_proofs {
            let [high, low] = halves("credentials[credentialId].credentialHash");
            let inputs = [
                high,
                low,
                "uint256(uint160(credentials[credentialId].subject))".to_string(),
                "claim".to_string(),
            ];
            let check = ProofCheck::new(ZkProofSystem::Groth16, inputs.len(), "SSI contracts")?;
            let code = format!(
                r#"
    /// @notice Verifier of the circuit that proves claims about a credential
    {interface} public immutable claimVerifier;

    /// @notice Claims proved about a credential
    mapping(bytes32 => mapping(uint256 => bool)) public provedClaims;

    event ClaimProved(bytes32 indexed credentialId, uint256 indexed claim);

    constructor(address verifierAddress) {{
        require(verifierAddress.code.length > 0, "Verifier required");
        claimVerifier = {interface}(verifierAddress);
    }}

    /// @notice Prove a claim about a valid credential without showing the credential
    /// @dev Public inputs: upper and lower half of the credential hash, subject, claim
    function verifyZkProof(bytes32 credentialId, uint256 claim, bytes calldata proof)
        external returns (bool)
    {{
        require(verifyCredential(credentialId), "Credential not valid");
{inputs}        require(_verify(claimVerifier, proof, inputs), "Invalid proof");
        provedClaims[credentialId][claim] = true;
        emit ClaimProved(credentialId, claim);
        return true;
    }}

{function}"#,
                interface = check.interface,
                inputs = public_inputs(&inputs),
                function = check.function,
            );
            (format!("{}\n", check.declaration), code)
        } else {
            (String::new(), String::new())
        };
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{declaration}/// @title {contract_name} - Self-Sovereign Identity Contract
/// @notice Registry of hashes of identities and credentials after {standard}
/// @dev Any registered identity can issue: decide yourself which issuers to trust
contract {contract_name} {{
{registry}    /// @notice Identity registry
    struct Identity {{
        bytes32 didDocument;
        address controller;
        uint256 createdAt;
        bool active;
    }}

    mapping(address => Identity) public identities;

    /// @notice Verifiable credentials
    struct Credential {{
        bytes32 credentialHash;
        address issuer;
        address subject;
        uint256 issuedAt;
        uint256 expiresAt;
        bool revoked;
    }}

    mapping(bytes32 => Credential) public credentials;
    mapping(address => bytes32[]) public subjectCredentials;

    event IdentityRegistered(address indexed subject, bytes32 indexed didDocument);
    event IdentityUpdated(address indexed subject, bytes32 indexed newDidDocument);
    event CredentialIssued(bytes32 indexed credentialId, address indexed issuer, address indexed subject);

    /// @notice Register a new DID
    function registerIdentity(bytes32 didDocument) external {{
        require(!identities[msg.sender].active, "Identity already registered");
        require(didDocument != bytes32(0), "Invalid DID document");
        identities[msg.sender] = Identity({{
            didDocument: didDocument,
            controller: msg.sender,
            createdAt: block.timestamp,
            active: true
        }});
        emit IdentityRegistered(msg.sender, didDocument);
    }}

    /// @notice Update DID document
    function updateIdentity(bytes32 newDidDocument) external {{
        require(identities[msg.sender].active, "Identity not registered");
        require(newDidDocument != bytes32(0), "Invalid DID document");
        identities[msg.sender].didDocument = newDidDocument;
        emit IdentityUpdated(msg.sender, newDidDocument);
    }}

    /// @notice Issue a verifiable credential
    function issueCredential(
        bytes32 credentialId,
        bytes32 credentialHash,
        address subject,
        uint256 validityPeriod
    ) external {{
        require(identities[msg.sender].active, "Issuer not registered");
        require(identities[subject].active, "Subject not registered");
        require(credentials[credentialId].issuedAt == 0, "Credential already exists");
        credentials[credentialId] = Credential({{
            credentialHash: credentialHash,
            issuer: msg.sender,
            subject: subject,
            issuedAt: block.timestamp,
            expiresAt: block.timestamp + validityPeriod,
            revoked: false
        }});
        subjectCredentials[subject].push(credentialId);
        emit CredentialIssued(credentialId, msg.sender, subject);
    }}

    /// @notice Whether a credential was issued here and is neither expired nor revoked
    function verifyCredential(bytes32 credentialId) public view returns (bool) {{
        Credential storage cred = credentials[credentialId];
        return cred.issuedAt > 0 && !cred.revoked && block.timestamp < cred.expiresAt;
    }}
{revoke}{proofs}}}
"#
        );
        Ok(solidity(contract_name, source))
    }

    /// Generates a contract that keeps risk scores and reacts to them.
    ///
    /// The scores come from the oracle that the constructor names; the
    /// contract computes none. With `anomaly_detection` it marks a score as an
    /// anomaly when it is more than two standard deviations away from the
    /// mean of the scores of its type within `historical_window` blocks, of
    /// which there have to be at least 8.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier, a threshold above 100 and no risk types.
    pub fn generate_ml_risk_assessment_contract(
        &self,
        contract_name: &str,
        config: &MLRiskAssessmentConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "ML risk assessment contracts")?;
        checked_name("contract name", contract_name)?;
        let threshold = percentage("the risk threshold", config.risk_threshold, 0)?;
        if config.risk_types.is_empty() {
            return Err(ChainError::GenerationError(
                "a risk assessment contract needs at least one risk type".to_string(),
            ));
        }
        let mut mask = 0_u8;
        let mut names = Vec::new();
        for kind in &config.risk_types {
            let (index, name) = match kind {
                RiskType::Security => (0, "security"),
                RiskType::Economic => (1, "economic"),
                RiskType::Compliance => (2, "compliance"),
                RiskType::Operational => (3, "operational"),
                RiskType::Reputational => (4, "reputational"),
            };
            if mask & (1 << index) == 0 {
                mask |= 1 << index;
                names.push(format!("{index} {name}"));
            }
        }
        let detect = if config.anomaly_detection {
            r#"
    /// @notice Scores looked at for an anomaly
    uint256 public constant MAX_SAMPLES = 64;
    uint256 public constant MIN_SAMPLES = 8;

    /// @dev Whether the score is more than two standard deviations from the mean of the latest
    /// scores of its type: (n * score - sum)^2 > 4 * (n * sumOfSquares - sum^2)
    function _detectAnomaly(uint8 riskType, uint8 riskScore) internal view returns (bool) {
        uint256[] storage history = historyOf[riskType];
        uint256 n;
        uint256 sum;
        uint256 squares;
        for (uint256 i = history.length; i > 0 && n < MAX_SAMPLES; i--) {
            RiskAssessment storage past = assessments[history[i - 1]];
            if (past.blockNumber + HISTORICAL_WINDOW < block.number) break;
            n += 1;
            sum += past.riskScore;
            squares += uint256(past.riskScore) * past.riskScore;
        }
        if (n < MIN_SAMPLES) return false;
        uint256 scaled = n * riskScore;
        uint256 distance = scaled > sum ? scaled - sum : sum - scaled;
        return distance * distance > 4 * (n * squares - sum * sum);
    }
"#
        } else {
            ""
        };
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

/// @title {contract_name} - Risk Assessment
/// @notice Keeps the risk scores (0 to 100) that the oracle reports
/// @dev Risk types: {names}. Continuous monitoring expected of the oracle: {continuous}
contract {contract_name} {{
    /// @notice Risk assessment result
    struct RiskAssessment {{
        uint256 timestamp;
        uint256 blockNumber;
        uint8 riskScore;
        uint8 riskType;
        bool anomalyDetected;
        string details;
    }}

    RiskAssessment[] public assessments;
    /// @notice Indexes of the assessments of a risk type
    mapping(uint8 => uint256[]) public historyOf;

    uint8 public constant RISK_THRESHOLD = {threshold};
    /// @notice Blocks that count as recent
    uint64 public constant HISTORICAL_WINDOW = {window};
    /// @dev One bit per risk type
    uint256 private constant RISK_TYPES = {mask};

    event RiskAssessed(uint256 indexed assessmentId, uint8 riskScore, bool anomaly);
    event HighRiskDetected(uint256 indexed assessmentId, uint8 riskScore);
    event AnomalyDetected(uint256 indexed assessmentId);

    address public immutable riskOracle;

    constructor(address _riskOracle) {{
        require(_riskOracle != address(0), "Oracle required");
        riskOracle = _riskOracle;
    }}

    /// @notice Report a risk score
    function assessRisk(uint8 riskType, uint8 riskScore, string calldata details)
        external returns (uint256)
    {{
        require(msg.sender == riskOracle, "Not authorized");
        require(riskScore <= 100, "Invalid score");
        require((RISK_TYPES >> riskType) & 1 == 1, "Unknown risk type");

        bool anomaly = {anomaly};
        uint256 assessmentId = assessments.length;
        assessments.push(RiskAssessment({{
            timestamp: block.timestamp,
            blockNumber: block.number,
            riskScore: riskScore,
            riskType: riskType,
            anomalyDetected: anomaly,
            details: details
        }}));
        historyOf[riskType].push(assessmentId);

        emit RiskAssessed(assessmentId, riskScore, anomaly);
        if (riskScore >= RISK_THRESHOLD) {{
            emit HighRiskDetected(assessmentId, riskScore);
        }}
        if (anomaly) {{
            emit AnomalyDetected(assessmentId);
        }}
        return assessmentId;
    }}
{detect}
    /// @notice The score reported last
    function latestRisk() external view returns (uint8) {{
        require(assessments.length > 0, "No assessment");
        return assessments[assessments.length - 1].riskScore;
    }}
}}
"#,
            names = names.join(", "),
            continuous = config.continuous_monitoring,
            window = config.historical_window,
            anomaly = if config.anomaly_detection {
                "_detectAnomaly(riskType, riskScore)"
            } else {
                "false"
            },
        );
        Ok(solidity(contract_name, source))
    }

    /// Generates a contract that keeps compliance findings and predictions.
    ///
    /// Both come from the oracle that the constructor names; the contract
    /// computes none. With `auto_remediation` an entity found not to be
    /// compliant is restricted until a later check finds that it is; other
    /// contracts read `restricted`.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity, a
    /// name that is no identifier and an alert threshold outside 0 to 1.
    pub fn generate_predictive_compliance_contract(
        &self,
        contract_name: &str,
        config: &PredictiveComplianceConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Predictive compliance contracts")?;
        checked_name("contract name", contract_name)?;
        if !(0.0..=1.0).contains(&config.alert_threshold) {
            return Err(ChainError::GenerationError(
                "the alert threshold is not between 0 and 1".to_string(),
            ));
        }
        let mode = match config.mode {
            ComplianceMode::Realtime => "in real time",
            ComplianceMode::Periodic => "periodically",
            ComplianceMode::EventDriven => "after relevant events",
            ComplianceMode::Predictive => "with predictions",
        };
        let alert = if config.ml_predictions {
            r#"        if (violationRisk >= ALERT_THRESHOLD) {
            emit ComplianceViolationPredicted(checkId, PREDICTION_HORIZON_DAYS);
        }
"#
        } else {
            "        require(violationRisk == 0, \"Predictions not enabled\");\n"
        };
        let remediate = when(
            config.auto_remediation,
            r#"        if (restricted[entity] == compliant) {
            restricted[entity] = !compliant;
            emit RestrictionChanged(entity, !compliant);
        }
"#,
        );
        let restriction = when(
            config.auto_remediation,
            r#"    /// @notice Entities whose latest check failed
    mapping(address => bool) public restricted;

    event RestrictionChanged(address indexed entity, bool restricted);

"#,
        );
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

/// @title {contract_name} - Predictive Compliance Monitoring
/// @notice Keeps the findings and predictions that the oracle reports
/// @dev The oracle is expected to report {mode}
contract {contract_name} {{
    /// @notice Compliance check result
    struct ComplianceCheck {{
        uint256 timestamp;
        address entity;
        bool compliant;
        uint256 violationRisk;
        string details;
    }}

    /// @notice Risk of a violation, in percent, from which on an alert is given
    uint256 public constant ALERT_THRESHOLD = {threshold:.0};
    /// @notice Days that a prediction covers
    uint256 public constant PREDICTION_HORIZON_DAYS = {horizon};

    ComplianceCheck[] public checks;
    mapping(address => bool) public compliantEntities;

{restriction}    event ComplianceChecked(uint256 indexed checkId, bool compliant, uint256 violationRisk);
    event ComplianceViolationPredicted(uint256 indexed checkId, uint256 daysAhead);

    address public immutable complianceOracle;

    constructor(address _complianceOracle) {{
        require(_complianceOracle != address(0), "Oracle required");
        complianceOracle = _complianceOracle;
    }}

    /// @notice Report a finding
    /// @param compliant Whether the entity is compliant now
    /// @param violationRisk Predicted risk of a violation within the horizon, in percent
    function checkCompliance(
        address entity,
        bool compliant,
        uint256 violationRisk,
        string calldata details
    ) external returns (uint256) {{
        require(msg.sender == complianceOracle, "Not authorized");
        require(violationRisk <= 100, "Invalid risk");

        uint256 checkId = checks.length;
        checks.push(ComplianceCheck({{
            timestamp: block.timestamp,
            entity: entity,
            compliant: compliant,
            violationRisk: violationRisk,
            details: details
        }}));
        compliantEntities[entity] = compliant;
        emit ComplianceChecked(checkId, compliant, violationRisk);
{alert}{remediate}        return checkId;
    }}

    /// @notice Whether the latest check of the entity found it compliant
    function isCompliant(address entity) external view returns (bool) {{
        return compliantEntities[entity];
    }}
}}
"#,
            threshold = config.alert_threshold * 100.0,
            horizon = config.prediction_horizon,
        );
        Ok(solidity(contract_name, source))
    }
}

fn solidity(name: &str, source: String) -> GeneratedContract {
    contract(name.to_string(), source, TargetPlatform::Solidity, None)
}
