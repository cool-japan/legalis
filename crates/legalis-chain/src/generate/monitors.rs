//! Compliance monitors, AI models and cross-chain intents: contracts whose
//! state follows what a registered signer, or a proof, says.

use std::collections::BTreeSet;

use super::{abi, bounded_text, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::ident::{checked_address, checked_name, comment, quoted};
use crate::verifiers::solidity::{Attested, ProofCheck, Statement};
use crate::{
    AiModelConfig, ChainError, ComplianceMonitoringConfig, ComplianceSeverity,
    CrossChainSettlementConfig, GeneratedContract, InferenceMode, IntentSpecification,
    SelfExecutingRegulatoryConfig, TargetPlatform, ZkProofSystem,
};

fn severity(severity: &ComplianceSeverity) -> &'static str {
    match severity {
        ComplianceSeverity::Critical => "Critical",
        ComplianceSeverity::High => "High",
        ComplianceSeverity::Medium => "Medium",
        ComplianceSeverity::Low => "Low",
        ComplianceSeverity::Info => "Info",
    }
}

fn alert_threshold(config: &ComplianceMonitoringConfig) -> ChainResult<u8> {
    if config.alert_threshold > 100 {
        return Err(ChainError::GenerationError(format!(
            "the alert threshold is {}, more than 100",
            config.alert_threshold
        )));
    }
    Ok(config.alert_threshold)
}

fn distinct<'a>(what: &str, ids: impl Iterator<Item = &'a str>) -> ChainResult<()> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(ChainError::GenerationError(format!(
                "two {what} have the id '{}'",
                comment(id)
            )));
        }
    }
    Ok(())
}

impl ContractGenerator {
    /// A compliance monitor: its status follows the risk scores that a
    /// registered signer (`model_config.oracle_address`, or the constructor's
    /// argument) signs. With `auto_enforcement` a score of 75 or more sets
    /// `suspended`, which other contracts read, until the owner lifts it.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, an
    /// invalid oracle address, a threshold above 100 and repeated rule ids.
    pub fn generate_solidity_compliance_monitor(
        &self,
        config: &ComplianceMonitoringConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let threshold = alert_threshold(config)?;
        distinct(
            "rules",
            config.rules.iter().map(|rule| rule.rule_id.as_str()),
        )?;
        let attested = Attested::new(contract_name, config.model_config.oracle_address.as_deref())?;
        let statement = Statement::new(
            "RiskScore",
            0,
            &[
                ("uint8", "riskScore", "riskScore"),
                ("bytes32", "scopeHash", "keccak256(bytes(scope))"),
            ],
        );
        let rules: String = config
            .rules
            .iter()
            .map(|rule| {
                format!(
                    "        _addRule(\"{}\", \"{}\", RuleSeverity.{});\n",
                    quoted(&rule.rule_id),
                    quoted(&rule.description),
                    severity(&rule.severity)
                )
            })
            .collect();
        Ok(format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{base}
/// @title {contract_name}
/// @notice Compliance monitoring for {scope_comment}
/// @dev Risk scores are computed off-chain and signed by a registered signer
contract {contract_name} is AttestedStatements {{
    address public owner;
    string public scope;
    uint8 public alertThreshold;
    /// @notice Blocks between two checks
    uint256 public monitoringFrequency;
    /// @notice Block of the last check
    uint256 public lastCheck;
    bool public autoEnforcement;
    /// @notice Set by automatic enforcement; contracts under supervision have to read it
    bool public suspended;

    enum ComplianceStatus {{ Compliant, Warning, Violation, Critical }}
    enum RuleSeverity {{ Info, Low, Medium, High, Critical }}

    struct ComplianceRule {{
        string ruleId;
        string description;
        RuleSeverity severity;
        bool active;
    }}

    struct ViolationRecord {{
        uint256 timestamp;
        string ruleId;
        RuleSeverity severity;
        bytes details;
        bool resolved;
    }}

    mapping(string => ComplianceRule) public rules;
    ViolationRecord[] public violations;
    ComplianceStatus public currentStatus;

{declaration}
    event ComplianceChecked(uint256 timestamp, ComplianceStatus status);
    event ViolationDetected(string indexed ruleId, RuleSeverity severity, uint256 timestamp);
    event ViolationResolved(uint256 indexed violationIndex, uint256 timestamp);
    event AlertTriggered(string reason, uint8 riskScore);
    event EnforcementAction(string action, uint256 timestamp);

    constructor({parameter}) {initializer} {{
        owner = msg.sender;
        scope = "{scope}";
        alertThreshold = {threshold};
        monitoringFrequency = {frequency};
        autoEnforcement = {enforcement};
        currentStatus = ComplianceStatus.Compliant;
        lastCheck = block.number;
{rules}    }}

    function _addRule(string memory ruleId, string memory description, RuleSeverity severity) private {{
        rules[ruleId] = ComplianceRule(ruleId, description, severity, true);
    }}

    /// @notice Record a signed risk score (0 to 100) and update the status
    function checkCompliance(uint8 riskScore, uint256 deadline, bytes calldata signature)
        external returns (uint8)
    {{
        require(isMonitoringDue(), "Too soon");
        require(riskScore <= 100, "Invalid score");
{require}
        lastCheck = block.number;

        if (riskScore >= 75) {{
            currentStatus = ComplianceStatus.Critical;
            if (autoEnforcement && !suspended) {{
                suspended = true;
                emit EnforcementAction("Suspended", block.timestamp);
            }}
        }} else if (riskScore >= 50) {{
            currentStatus = ComplianceStatus.Violation;
        }} else if (riskScore >= alertThreshold) {{
            currentStatus = ComplianceStatus.Warning;
        }} else {{
            currentStatus = ComplianceStatus.Compliant;
        }}
        if (riskScore >= alertThreshold) {{
            emit AlertTriggered("Risk threshold exceeded", riskScore);
        }}

        emit ComplianceChecked(block.timestamp, currentStatus);
        return riskScore;
    }}

    /// @notice Lift a suspension
    function resume() external {{
        require(msg.sender == owner, "Not authorized");
        require(suspended, "Not suspended");
        suspended = false;
        emit EnforcementAction("Resumed", block.timestamp);
    }}

    /// @notice Record a violation of a known rule
    function recordViolation(string calldata ruleId, bytes calldata details) external {{
        require(msg.sender == owner, "Not authorized");
        require(rules[ruleId].active, "Unknown rule");
        RuleSeverity severity = rules[ruleId].severity;
        violations.push(ViolationRecord({{
            timestamp: block.timestamp,
            ruleId: ruleId,
            severity: severity,
            details: details,
            resolved: false
        }}));
        emit ViolationDetected(ruleId, severity, block.timestamp);
    }}

    /// @notice Mark a violation as resolved
    function resolveViolation(uint256 violationIndex) external {{
        require(msg.sender == owner, "Not authorized");
        require(!violations[violationIndex].resolved, "Already resolved");
        violations[violationIndex].resolved = true;
        emit ViolationResolved(violationIndex, block.timestamp);
    }}

    /// @notice Get violation count
    function getViolationCount() external view returns (uint256) {{
        return violations.length;
    }}

    /// @notice Whether enough blocks have passed for the next check
    function isMonitoringDue() public view returns (bool) {{
        return block.number >= lastCheck + monitoringFrequency;
    }}
}}
"#,
            base = attested.base,
            scope_comment = comment(&config.scope),
            declaration = statement.declaration(),
            parameter = attested.parameter,
            initializer = attested.initializer,
            scope = quoted(&config.scope),
            frequency = config.monitoring_frequency,
            enforcement = config.auto_enforcement,
            require = statement.require(),
        ))
    }

    /// The Vyper form of
    /// [`ContractGenerator::generate_solidity_compliance_monitor`], without
    /// the register of violations: the oracle itself sends the risk scores.
    ///
    /// # Errors
    ///
    /// As there, and for a scope longer than 64 bytes.
    pub fn generate_vyper_compliance_monitor(
        &self,
        config: &ComplianceMonitoringConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let threshold = alert_threshold(config)?;
        let (parameter, oracle) = match &config.model_config.oracle_address {
            Some(address) => ("", checked_address("oracle address", address)?),
            None => ("oracle: address", "oracle".to_string()),
        };
        let python = |value: bool| if value { "True" } else { "False" };
        Ok(format!(
            r#"# @version ^0.3.0
# @title {contract_name}
# @notice Compliance monitoring for {scope_comment}
# @dev Risk scores are computed off-chain and sent by the oracle

enum ComplianceStatus:
    COMPLIANT
    WARNING
    VIOLATION
    CRITICAL

owner: public(address)
risk_oracle: public(address)
scope: public(String[64])
alert_threshold: public(uint8)
# Blocks between two checks, and the block of the last one
monitoring_frequency: public(uint256)
last_check: public(uint256)
auto_enforcement: public(bool)
# Set by automatic enforcement; contracts under supervision have to read it
suspended: public(bool)
current_status: public(ComplianceStatus)

event ComplianceChecked:
    timestamp: uint256
    status: ComplianceStatus

event AlertTriggered:
    risk_score: uint8

event EnforcementAction:
    suspended: bool
    timestamp: uint256

@external
def __init__({parameter}):
    first_oracle: address = {oracle}
    assert first_oracle != empty(address), "Oracle required"
    self.owner = msg.sender
    self.risk_oracle = first_oracle
    self.scope = "{scope}"
    self.alert_threshold = {threshold}
    self.monitoring_frequency = {frequency}
    self.auto_enforcement = {enforcement}
    self.current_status = ComplianceStatus.COMPLIANT
    self.last_check = block.number

@external
def check_compliance(risk_score: uint8) -> uint8:
    """Record a risk score (0 to 100) and update the status"""
    assert msg.sender == self.risk_oracle, "Not authorized"
    assert risk_score <= 100, "Invalid score"
    assert block.number >= self.last_check + self.monitoring_frequency, "Too soon"
    self.last_check = block.number

    if risk_score >= 75:
        self.current_status = ComplianceStatus.CRITICAL
        if self.auto_enforcement and not self.suspended:
            self.suspended = True
            log EnforcementAction(True, block.timestamp)
    elif risk_score >= 50:
        self.current_status = ComplianceStatus.VIOLATION
    elif risk_score >= self.alert_threshold:
        self.current_status = ComplianceStatus.WARNING
    else:
        self.current_status = ComplianceStatus.COMPLIANT
    if risk_score >= self.alert_threshold:
        log AlertTriggered(risk_score)

    log ComplianceChecked(block.timestamp, self.current_status)
    return risk_score

@external
def resume():
    """Lift a suspension"""
    assert msg.sender == self.owner, "Not authorized"
    assert self.suspended, "Not suspended"
    self.suspended = False
    log EnforcementAction(False, block.timestamp)

@external
@view
def is_monitoring_due() -> bool:
    return block.number >= self.last_check + self.monitoring_frequency
"#,
            scope_comment = comment(&config.scope),
            scope = bounded_text("the monitoring scope", &config.scope, 64)?,
            frequency = config.monitoring_frequency,
            enforcement = python(config.auto_enforcement),
        ))
    }

    /// See [`ContractGenerator::generate_self_executing_regulatory`].
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, no
    /// rules, more than 256 rules and repeated rule ids.
    pub fn generate_solidity_regulatory(
        &self,
        config: &SelfExecutingRegulatoryConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        distinct(
            "rules",
            config.rules.iter().map(|rule| rule.rule_id.as_str()),
        )?;
        let count = config.rules.len();
        if count == 0 || count > 256 {
            return Err(ChainError::GenerationError(format!(
                "a regulatory contract checks 1 to 256 rules, not {count}"
            )));
        }
        let attested = Attested::new(contract_name, None)?;
        let statement = Statement::new(
            "ComplianceResult",
            0,
            &[
                ("uint256", "failedRules", "failedRules"),
                ("bytes32", "evidenceHash", "evidenceHash"),
            ],
        );
        let rules: String = config
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| {
                format!(
                    "        // Rule {index}: {} ({}; {:?})\n        ruleIds.push(\"{}\");\n",
                    comment(&rule.description),
                    comment(&rule.requirement),
                    rule.verification_method,
                    quoted(&rule.rule_id)
                )
            })
            .collect();
        let known = if count == 256 {
            String::new()
        } else {
            format!("        require(failedRules >> {count} == 0, \"Unknown rule\");\n")
        };
        Ok(format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

import "@openzeppelin/contracts/access/AccessControl.sol";

{base}
/// @title {contract_name}
/// @notice Regulatory compliance for {jurisdiction_comment}
/// @dev The rules are checked off-chain; a registered signer signs which of them failed
contract {contract_name} is AccessControl, AttestedStatements {{
    bytes32 public constant COMPLIANCE_OFFICER_ROLE = keccak256("COMPLIANCE_OFFICER_ROLE");

    string public frameworkName;
    string public jurisdiction;
    /// @notice Blocks between two checks
    uint256 public complianceInterval;
    uint256 public lastComplianceCheck;
    bool public autoRemediation;
    bool public auditTrailEnabled;
    /// @notice Blocks between two reports
    uint256 public reportingFrequency;
    uint256 public lastReport;
    /// @notice Set while rules fail and remediation is automatic; contracts under
    /// supervision have to read it
    bool public suspended;
    string[] public ruleIds;

    enum ComplianceStatus {{ Compliant, Warning, NonCompliant, Remediated }}

    struct ComplianceReport {{
        uint256 timestamp;
        ComplianceStatus status;
        uint256 failedRules;
        bytes32 evidenceHash;
    }}

    ComplianceReport[] public reports;
    ComplianceStatus public currentStatus;

{declaration}
    event ComplianceCheckExecuted(uint256 timestamp, ComplianceStatus status, uint256 failedRules);
    event AutoRemediationTriggered(uint256 timestamp, bool suspended);
    event ReportGenerated(uint256 indexed reportId, uint256 timestamp);

    constructor({parameter}) {initializer} {{
        frameworkName = "{framework}";
        jurisdiction = "{jurisdiction}";
        complianceInterval = {interval};
        reportingFrequency = {reporting};
        autoRemediation = {remediation};
        auditTrailEnabled = {audit};
        lastComplianceCheck = block.number;
        lastReport = block.number;
{rules}
        _grantRole(DEFAULT_ADMIN_ROLE, msg.sender);
        _grantRole(COMPLIANCE_OFFICER_ROLE, msg.sender);
    }}

    /// @notice Record a signed check of all rules
    /// @param failedRules Bit i is set when rule i failed
    /// @param evidenceHash Hash of the evidence for the result
    function executeComplianceCheck(
        uint256 failedRules,
        bytes32 evidenceHash,
        uint256 deadline,
        bytes calldata signature
    ) external {{
        require(
            block.number >= lastComplianceCheck + complianceInterval,
            "Compliance interval not elapsed"
        );
{known}{require}
        ComplianceStatus status = failedRules != 0
            ? ComplianceStatus.NonCompliant
            : currentStatus == ComplianceStatus.NonCompliant
                ? ComplianceStatus.Remediated
                : ComplianceStatus.Compliant;
        currentStatus = status;
        lastComplianceCheck = block.number;

        if (auditTrailEnabled) {{
            reports.push(ComplianceReport({{
                timestamp: block.timestamp,
                status: status,
                failedRules: failedRules,
                evidenceHash: evidenceHash
            }}));
        }}
        if (autoRemediation && suspended != (failedRules != 0)) {{
            suspended = failedRules != 0;
            emit AutoRemediationTriggered(block.timestamp, suspended);
        }}
        emit ComplianceCheckExecuted(block.timestamp, status, failedRules);
    }}

    /// @notice Announce the latest entry of the audit trail as the periodic report
    function generateReport() external onlyRole(COMPLIANCE_OFFICER_ROLE) {{
        require(reports.length > 0, "Nothing to report");
        require(block.number >= lastReport + reportingFrequency, "Report not due");
        lastReport = block.number;
        emit ReportGenerated(reports.length - 1, block.timestamp);
    }}

    function getReportCount() external view returns (uint256) {{
        return reports.length;
    }}

    function getRuleCount() external view returns (uint256) {{
        return ruleIds.length;
    }}
}}
"#,
            base = attested.base,
            jurisdiction_comment = comment(&config.jurisdiction),
            declaration = statement.declaration(),
            parameter = attested.parameter,
            initializer = attested.initializer,
            framework = quoted(&config.framework_name),
            jurisdiction = quoted(&config.jurisdiction),
            interval = config.compliance_interval,
            reporting = config.reporting_frequency,
            remediation = config.auto_remediation,
            audit = config.audit_trail,
            require = statement.require(),
        ))
    }

    /// A contract around an AI model that runs off-chain. What it accepts as
    /// the model's output depends on the inference mode:
    ///
    /// * on-chain (zkML): a Groth16 proof of a circuit with the public inputs
    ///   upper and lower half of `modelHash`, model inputs, output. The
    ///   constructor takes its [`crate::verifiers::groth16_verifier`];
    /// * oracle: an output signed by a registered signer (`oracle_address`,
    ///   or the constructor's argument);
    /// * hybrid: both.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier and
    /// an invalid oracle address.
    pub fn generate_solidity_ai_model(
        &self,
        config: &AiModelConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let proves = matches!(
            config.inference_mode,
            InferenceMode::OnChain | InferenceMode::Hybrid
        );
        let signs = matches!(
            config.inference_mode,
            InferenceMode::Oracle | InferenceMode::Hybrid
        );
        let mut heading = String::new();
        let mut parameters = Vec::new();
        let mut setup = String::new();
        let mut body = String::new();
        let mut base = String::new();
        let mut initializer = String::new();
        if proves {
            let check = ProofCheck::new(ZkProofSystem::Groth16, 0, "AI model contracts")?;
            heading.push_str(&check.declaration);
            heading.push('\n');
            parameters.push("address verifierAddress".to_string());
            setup.push_str(&format!(
                "        require(verifierAddress.code.length > 0, \"Verifier required\");\n        \
                 verifier = {}(verifierAddress);\n",
                check.interface
            ));
            body.push_str(&format!(
                r#"
    /// @notice Verifier of the circuit of the model
    {interface} public immutable verifier;

    /// @notice Whether the proof shows that the current model gives the output for the inputs
    /// @dev Public inputs: upper and lower half of modelHash, the model's inputs, the output
    function verifyInference(bytes calldata proof, uint256[] calldata modelInputs, uint256 output)
        public view onlyActive returns (bool)
    {{
        uint256[] memory inputs = new uint256[](modelInputs.length + 3);
        inputs[0] = uint256(modelHash) >> 128;
        inputs[1] = uint256(uint128(uint256(modelHash)));
        for (uint256 i = 0; i < modelInputs.length; i++) {{
            inputs[i + 2] = modelInputs[i];
        }}
        inputs[modelInputs.length + 2] = output;
        return _verify(verifier, proof, inputs);
    }}

{function}"#,
                interface = check.interface,
                function = check.function,
            ));
        }
        if signs {
            let attested = Attested::new(contract_name, config.oracle_address.as_deref())?;
            heading.push_str(attested.base);
            heading.push('\n');
            if !attested.parameter.is_empty() {
                parameters.push(attested.parameter.to_string());
            }
            base.push_str(" is AttestedStatements");
            initializer = format!(" {}", attested.initializer);
            let statement = Statement::new(
                "Inference",
                1,
                &[
                    ("bytes32", "requestId", "requestId"),
                    ("bytes32", "modelHash", "modelHash"),
                    ("bytes32", "inputsHash", "request.inputsHash"),
                    ("uint256", "output", "output"),
                ],
            );
            let (function, extra, proof) = if proves {
                (
                    "hybridInference",
                    "        uint256[] calldata modelInputs,\n        uint256 output,\n        bytes calldata proof,\n",
                    "        require(keccak256(abi.encode(modelInputs)) == request.inputsHash, \"Other inputs\");\n        \
                     require(verifyInference(proof, modelInputs, output), \"Invalid proof\");\n",
                )
            } else {
                ("fulfillInference", "        uint256 output,\n", "")
            };
            body.push_str(&format!(
                r#"
    struct Request {{
        address requester;
        bytes32 inputsHash;
        bool completed;
        uint256 output;
    }}

    mapping(bytes32 => Request) public requests;
    uint256 public requestCount;

{declaration}
    event InferenceRequested(bytes32 indexed requestId, uint256[] inputs);
    event InferenceCompleted(bytes32 indexed requestId, uint256 output);

    /// @notice Ask the signers for an inference
    function requestInference(uint256[] calldata inputs)
        external onlyActive returns (bytes32 requestId)
    {{
        requestId = keccak256(abi.encode(address(this), requestCount++));
        requests[requestId] = Request(msg.sender, keccak256(abi.encode(inputs)), false, 0);
        emit InferenceRequested(requestId, inputs);
    }}

    /// @notice Complete a request
    function {function}(
        bytes32 requestId,
{extra}        uint256 deadline,
        bytes calldata signature
    ) external onlyActive {{
        Request storage request = requests[requestId];
        require(request.requester != address(0), "Unknown request");
        require(!request.completed, "Already completed");
{proof}{require}
        request.completed = true;
        request.output = output;
        emit InferenceCompleted(requestId, output);
    }}
"#,
                declaration = statement.declaration(),
                require = statement.require(),
            ));
        }
        Ok(format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{heading}/// @title {contract_name}
/// @notice Accepts outputs of an AI model ({model:?}) that runs off-chain
/// @dev Inference mode: {mode:?}
contract {contract_name}{base} {{
    address public owner;
    string public modelId;
    /// @notice Hash of the model; outputs are accepted for this one only
    bytes32 public modelHash;
    bool public active;

    event ModelUpdated(string modelId, uint256 timestamp);

    modifier onlyActive() {{
        require(active && modelHash != bytes32(0), "Model not active");
        _;
    }}

    constructor({parameters}){initializer} {{
        owner = msg.sender;
        modelId = "{model_id}";
        active = true;
{setup}    }}

    /// @notice Set the hash of the model
    function updateModel(bytes32 newModelHash) external {{
        require(msg.sender == owner, "Not authorized");
        modelHash = newModelHash;
        emit ModelUpdated(modelId, block.timestamp);
    }}

    /// @notice Deactivate the model
    function deactivate() external {{
        require(msg.sender == owner, "Not authorized");
        active = false;
    }}
{body}}}
"#,
            model = config.model_type,
            mode = config.inference_mode,
            parameters = parameters.join(", "),
            model_id = quoted(&config.model_id),
        ))
    }

    /// A Vyper contract that names an AI model and keeps its hash. It
    /// accepts no outputs of the model: the Solidity form does.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier and a
    /// model id longer than 64 bytes.
    pub fn generate_vyper_ai_model(
        &self,
        config: &AiModelConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        Ok(format!(
            r#"# @version ^0.3.0
# @title {contract_name}
# @notice Register of an AI model ({:?}) that runs off-chain

owner: public(address)
model_id: public(String[64])
active: public(bool)
model_hash: public(bytes32)

event ModelUpdated:
    model_id: String[64]
    timestamp: uint256

@external
def __init__():
    self.owner = msg.sender
    self.model_id = "{}"
    self.active = True

@external
def update_model(new_model_hash: bytes32):
    assert msg.sender == self.owner, "Not authorized"
    self.model_hash = new_model_hash
    log ModelUpdated(self.model_id, block.timestamp)

@external
def deactivate():
    assert msg.sender == self.owner, "Not authorized"
    self.active = False
"#,
            config.model_type,
            bounded_text("the model id", &config.model_id, 64)?
        ))
    }

    /// A contract that follows an intent across two chains. It settles only
    /// on a message that a registered signer of the bridge signed, and not
    /// before `settlement_delay` blocks after the lock.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier.
    pub fn generate_solidity_cross_chain_intent(
        &self,
        intent: &IntentSpecification,
        config: &CrossChainSettlementConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let attested = Attested::new(contract_name, None)?;
        let statement = Statement::new(
            "IntentSettlement",
            0,
            &[
                ("string", "intentId", "intentId"),
                ("string", "sourceChain", "sourceChain"),
                ("string", "targetChain", "targetChain"),
                ("bytes32", "messageHash", "messageHash"),
            ],
        );
        Ok(format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

{base}
/// @title {contract_name}
/// @notice Cross-chain intent settlement for: {outcome}
/// @dev From {source_comment} to {target_comment}; signers relay messages of {bridge_comment}
/// ({method})
contract {contract_name} is AttestedStatements {{
    address public owner;
    string public intentId;
    string public sourceChain;
    string public targetChain;
    string public bridgeProtocol;
    /// @notice Blocks between lock and settlement
    uint256 public settlementDelay;
    uint256 public lockedAt;
    /// @notice Hash of the bridge message that settled the intent
    bytes32 public settlementMessage;

    enum SettlementStatus {{ Pending, Locked, Settled }}
    SettlementStatus public status;

{declaration}
    event IntentInitiated(string id, string source, string target);
    event IntentLocked(string id, uint256 timestamp);
    event IntentSettled(string id, uint256 timestamp);

    constructor({parameter}) {initializer} {{
        owner = msg.sender;
        intentId = "{id}";
        sourceChain = "{source}";
        targetChain = "{target}";
        bridgeProtocol = "{bridge}";
        settlementDelay = {delay};
        status = SettlementStatus.Pending;

        emit IntentInitiated(intentId, sourceChain, targetChain);
    }}

    /// @notice Lock the intent
    function lockIntent() external {{
        require(msg.sender == owner, "Not authorized");
        require(status == SettlementStatus.Pending, "Invalid status");

        status = SettlementStatus.Locked;
        lockedAt = block.number;
        emit IntentLocked(intentId, block.timestamp);
    }}

    /// @notice Settle the intent with a signed message of the bridge
    function settleIntent(bytes32 messageHash, uint256 deadline, bytes calldata signature) external {{
        require(msg.sender == owner, "Not authorized");
        require(status == SettlementStatus.Locked, "Not locked");
        require(block.number >= lockedAt + settlementDelay, "Settlement delay not elapsed");
{require}
        status = SettlementStatus.Settled;
        settlementMessage = messageHash;
        emit IntentSettled(intentId, block.timestamp);
    }}

    /// @notice Whether a registered signer signed the message for this intent
    function verifyProof(bytes32 messageHash, uint256 deadline, bytes calldata signature)
        external view returns (bool)
    {{
{test}    }}
}}
"#,
            base = attested.base,
            outcome = comment(&intent.outcome),
            source_comment = comment(&config.source_chain),
            target_comment = comment(&config.target_chain),
            bridge_comment = comment(&config.bridge_protocol),
            method = comment(&config.verification_method),
            declaration = statement.declaration(),
            parameter = attested.parameter,
            initializer = attested.initializer,
            id = quoted(&intent.id),
            source = quoted(&config.source_chain),
            target = quoted(&config.target_chain),
            bridge = quoted(&config.bridge_protocol),
            delay = config.settlement_delay,
            require = statement.require(),
            test = statement.test(),
        ))
    }

    /// The Vyper contract in which the owner records the lock and the
    /// settlement of a cross-chain intent. It checks no message of a bridge:
    /// the Solidity form does.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, an
    /// id longer than 64 bytes and names longer than 32 bytes.
    pub fn generate_vyper_cross_chain_intent(
        &self,
        intent: &IntentSpecification,
        config: &CrossChainSettlementConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        Ok(format!(
            r#"# @version ^0.3.0
# @title {contract_name}
# @notice Cross-chain intent, recorded by its owner: {outcome}
# @dev From {source_comment} to {target_comment} via {bridge_comment}; checks no bridge message

enum SettlementStatus:
    PENDING
    LOCKED
    SETTLED

owner: public(address)
intent_id: public(String[64])
source_chain: public(String[32])
target_chain: public(String[32])
bridge_protocol: public(String[32])
# Blocks between lock and settlement
settlement_delay: public(uint256)
locked_at: public(uint256)
status: public(SettlementStatus)

event IntentInitiated:
    id: String[64]
    source: String[32]
    target: String[32]

event IntentLocked:
    id: String[64]
    timestamp: uint256

event IntentSettled:
    id: String[64]
    timestamp: uint256

@external
def __init__():
    self.owner = msg.sender
    self.intent_id = "{id}"
    self.source_chain = "{source}"
    self.target_chain = "{target}"
    self.bridge_protocol = "{bridge}"
    self.settlement_delay = {delay}
    self.status = SettlementStatus.PENDING

    log IntentInitiated(self.intent_id, self.source_chain, self.target_chain)

@external
def lock_intent():
    assert msg.sender == self.owner, "Not authorized"
    assert self.status == SettlementStatus.PENDING, "Invalid status"

    self.status = SettlementStatus.LOCKED
    self.locked_at = block.number
    log IntentLocked(self.intent_id, block.timestamp)

@external
def settle_intent():
    assert msg.sender == self.owner, "Not authorized"
    assert self.status == SettlementStatus.LOCKED, "Not locked"
    assert block.number >= self.locked_at + self.settlement_delay, "Settlement delay not elapsed"

    self.status = SettlementStatus.SETTLED
    log IntentSettled(self.intent_id, block.timestamp)
"#,
            outcome = comment(&intent.outcome),
            source_comment = comment(&config.source_chain),
            target_comment = comment(&config.target_chain),
            bridge_comment = comment(&config.bridge_protocol),
            id = bounded_text("the intent id", &intent.id, 64)?,
            source = bounded_text("the source chain", &config.source_chain, 32)?,
            target = bounded_text("the target chain", &config.target_chain, 32)?,
            bridge = bounded_text("the bridge protocol", &config.bridge_protocol, 32)?,
            delay = config.settlement_delay,
        ))
    }

    /// Generates a contract that follows the regulatory compliance of what
    /// it supervises.
    ///
    /// The rules are checked off-chain; a registered signer (the
    /// constructor's argument) signs which of them failed. With
    /// `auto_remediation` the contract sets `suspended`, which other
    /// contracts read, while rules fail.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for other platforms than Solidity and
    /// for no rules, more than 256 rules and repeated rule ids.
    pub fn generate_self_executing_regulatory(
        &self,
        config: &SelfExecutingRegulatoryConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Self-executing regulatory contracts")?;
        let name = format!(
            "SelfExecutingRegulatory{}",
            to_pascal_case(&config.framework_name)
        );
        let source = self.generate_solidity_regulatory(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// Generates a cross-chain intent: the owner locks it on this chain, and
    /// it is settled when a registered signer has signed that the message is
    /// on the other one. In Solidity, or in Vyper with an owner who settles.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_cross_chain_intent`] and
    /// [`Self::generate_vyper_cross_chain_intent`], and an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms.
    pub fn generate_cross_chain_intent(
        &self,
        intent: &IntentSpecification,
        settlement_config: &CrossChainSettlementConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("CrossChainIntent{}", to_pascal_case(&intent.id));
        let source = match self.platform {
            TargetPlatform::Solidity => {
                self.generate_solidity_cross_chain_intent(intent, settlement_config, &name)?
            }
            TargetPlatform::Vyper => {
                self.generate_vyper_cross_chain_intent(intent, settlement_config, &name)?
            }
            other => return Err(ChainError::no_template("Cross-chain intents", other)),
        };
        abi::described(name, source, self.platform)
    }

    /// Generates a contract for the answers of an AI model that runs
    /// elsewhere: they come with a proof, a signature or both, as
    /// `inference_mode` says.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_ai_model`] and
    /// [`Self::generate_vyper_ai_model`], and an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms.
    pub fn generate_ai_model_contract(
        &self,
        config: &AiModelConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("AiModel{}", to_pascal_case(&config.model_id));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_ai_model(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_ai_model(config, &name)?,
            other => return Err(ChainError::no_template("AI model contracts", other)),
        };
        abi::described(name, source, self.platform)
    }

    /// Generates a compliance monitor.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_compliance_monitor`] and
    /// [`Self::generate_vyper_compliance_monitor`], and an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms.
    pub fn generate_compliance_monitor_contract(
        &self,
        config: &ComplianceMonitoringConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("ComplianceMonitor{}", to_pascal_case(&config.scope));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_compliance_monitor(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_compliance_monitor(config, &name)?,
            other => return Err(ChainError::no_template("Compliance monitors", other)),
        };
        abi::described(name, source, self.platform)
    }
}
