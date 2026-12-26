//! Contracts for regulations and for the rules of a market: securities, data
//! protection, customer checks, liquidations, launches, roles, supply chains
//! and audit trails.
//!
//! Each `.sol` file beside this module is one template with optional parts,
//! see [`keep`]. A part that a configuration does not ask for is not in the
//! contract; one that makes no sense without another is refused. What a
//! contract cannot know, such as who is accredited, it takes from the account
//! that has the role for it, and says so in its `@dev` comment.

#[cfg(test)]
mod tests;

use serde_json::Value;

use super::control::keep;
use super::defi::{EXACT_TRANSFERS, PRICE_FEED};
use super::{SOLIDITY_HEAD, abi, insert, only_solidity, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_name, quoted};
use crate::types::{
    AuditTrailConfig, FairLaunchConfig, KycAmlConfig, RbacConfig, SecComplianceConfig,
    SupplyChainConfig,
};
use crate::types_19::{
    ChainError, GdprComplianceConfig, GeneratedContract, LiquidationCascadeConfig, TargetPlatform,
};

/// A script for Hardhat 2 with ethers 6 that deploys `contract`. The
/// arguments of its constructor come from the environment: nobody but the
/// caller knows them.
///
/// # Errors
///
/// An error for a contract without an ABI, or with one that is not JSON.
pub(super) fn hardhat_deployment(contract: &GeneratedContract) -> ChainResult<String> {
    let name = &contract.name;
    let entries: Vec<Value> = contract
        .abi
        .as_deref()
        .and_then(|abi| serde_json::from_str(abi).ok())
        .ok_or_else(|| ChainError::GenerationError(format!("no ABI for {name}")))?;
    let arguments: Vec<String> = entries
        .iter()
        .filter(|entry| entry["type"] == "constructor")
        .filter_map(|entry| entry["inputs"].as_array())
        .flatten()
        .filter_map(|input| {
            Some(format!(
                "\"{} {}\"",
                input["type"].as_str()?,
                input["name"].as_str()?
            ))
        })
        .collect();
    let (note, read) = if arguments.is_empty() {
        (String::new(), "    const values = [];\n".to_string())
    } else {
        (
            "// The variable CONSTRUCTOR_ARGUMENTS holds the arguments of the constructor as a JSON\n\
             // array, large numbers as text\n"
                .to_string(),
            format!(
                "    const wanted = [{}];\n    \
                 const values = JSON.parse(process.env.CONSTRUCTOR_ARGUMENTS || \"[]\");\n    \
                 if (!Array.isArray(values) || values.length !== wanted.length) {{\n        \
                 throw new Error(`Set CONSTRUCTOR_ARGUMENTS to a JSON array of: ${{wanted.join(\", \")}}`);\n    \
                 }}\n",
                arguments.join(", ")
            ),
        )
    };
    Ok(format!(
        r#"// Deployment script for {name}
{note}const hre = require("hardhat");

async function main() {{
{read}    const Contract = await hre.ethers.getContractFactory("{name}");
    const contract = await Contract.deploy(...values);
    await contract.waitForDeployment();
    console.log("{name} deployed to:", await contract.getAddress());
}}

main().catch((error) => {{
    console.error(error);
    process.exitCode = 1;
}});
"#
    ))
}

/// `true` or `false`, as Solidity writes them.
fn flag(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// A share of something in percent.
fn percentage(what: &str, value: u8) -> ChainResult<String> {
    if (1..=100).contains(&value) {
        Ok(value.to_string())
    } else {
        refuse(format!("{what} of {value} percent"))
    }
}

impl ContractGenerator {
    fn regulated(
        &self,
        what: &str,
        name: &str,
        template: &str,
        parts: &[(&str, bool)],
        texts: &[(&str, &str)],
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, what)?;
        let source = format!("{SOLIDITY_HEAD}{}", insert(&keep(template, parts), texts));
        let mut contract = abi::described(name.to_string(), source, TargetPlatform::Solidity)?;
        contract.deployment_script = Some(hardhat_deployment(&contract)?);
        Ok(contract)
    }

    /// Generates a security token whose issue and transfers are restricted by
    /// the exemptions of US law from registration.
    ///
    /// Tokens are issued under one of the exemptions of the configuration:
    /// under Regulation D to accredited investors and under Regulation S to
    /// persons outside of the United States, both locked for
    /// `lockup_period_days`; under Regulation A+ to anybody. With
    /// `accredited_investor_check` transfers go to accredited or listed
    /// accounts only. The compliance officer states who is which. Limits on
    /// the size of an offering and filings are not checked.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for Regulation D or S without
    /// `transfer_restrictions` or without a lock-up period, which the
    /// exemptions depend on.
    pub fn generate_sec_compliance(
        &self,
        config: &SecComplianceConfig,
    ) -> ChainResult<GeneratedContract> {
        if (config.regulation_d || config.regulation_s)
            && (!config.transfer_restrictions || config.lockup_period_days == 0)
        {
            return refuse(
                "securities under Regulation D or S are restricted: they need transfer \
                 restrictions and a lock-up period",
            );
        }
        self.regulated(
            "SEC compliance",
            "SecCompliantToken",
            include_str!("securities.sol"),
            &[],
            &[
                ("__REGULATION_D__", flag(config.regulation_d)),
                ("__REGULATION_S__", flag(config.regulation_s)),
                ("__REGULATION_A__", flag(config.regulation_a_plus)),
                ("__ACCREDITED__", flag(config.accredited_investor_check)),
                ("__RESTRICTED__", flag(config.transfer_restrictions)),
                ("__LOCKUP__", &config.lockup_period_days.to_string()),
            ],
        )
    }

    /// Generates a register of personal data that is kept elsewhere: salted
    /// digests, the purposes they were stored for, and consent.
    ///
    /// With `purpose_limitation` the controller declares the purposes and
    /// data is used for its own only; with `data_minimization` a person has
    /// at most one record per purpose; with `consent_management` nothing is
    /// stored or used without consent. The rights to erasure, rectification
    /// and portability are functions for the person. Nothing is ever deleted
    /// from the history of a chain, so no personal data belongs here.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity.
    pub fn generate_gdpr_compliance(
        &self,
        config: &GdprComplianceConfig,
    ) -> ChainResult<GeneratedContract> {
        self.regulated(
            "GDPR compliance",
            "GdprCompliantDataVault",
            include_str!("privacy.sol"),
            &[
                ("purposes", config.purpose_limitation),
                ("minimal", config.data_minimization),
                ("consent", config.consent_management),
                ("erasure", config.right_to_erasure),
                ("rectification", config.right_to_rectification),
                ("portability", config.right_to_portability),
            ],
            &[
                ("__ERASURE__", flag(config.right_to_erasure)),
                ("__PORTABILITY__", flag(config.right_to_portability)),
                ("__RECTIFICATION__", flag(config.right_to_rectification)),
                ("__PURPOSES__", flag(config.purpose_limitation)),
                ("__MINIMAL__", flag(config.data_minimization)),
                ("__CONSENT__", flag(config.consent_management)),
            ],
        )
    }

    /// Generates a register of customer checks.
    ///
    /// An officer records what was found out about an account that has asked
    /// for it; `isKycVerified` answers for a year, and never for a prohibited
    /// one. With `transaction_monitoring`, accounts with `MONITOR_ROLE`
    /// (contracts that carry out transactions) report the volumes of verified
    /// users. The constructor takes the volumes per day and per 30 days, and
    /// the single amount of a high-risk user, above which a user is flagged.
    /// With `suspicious_activity_reporting` the digest of a report can be
    /// recorded; the report itself goes to the authority by its own way.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for a level that is not 1 to 5.
    pub fn generate_kyc_aml_contract(
        &self,
        config: &KycAmlConfig,
    ) -> ChainResult<GeneratedContract> {
        if !(1..=5).contains(&config.verification_level) {
            return refuse(format!(
                "a verification level is 1 to 5, not {}",
                config.verification_level
            ));
        }
        self.regulated(
            "KYC/AML",
            "KycAmlCompliance",
            include_str!("kyc.sol"),
            &[
                ("monitoring", config.transaction_monitoring),
                ("reports", config.suspicious_activity_reporting),
            ],
            &[
                ("__LEVEL__", &config.verification_level.to_string()),
                ("__ADDRESS__", flag(config.address_verification)),
                ("__FUNDS__", flag(config.source_of_funds)),
                ("__PEP__", flag(config.pep_screening)),
                ("__SANCTIONS__", flag(config.sanctions_screening)),
            ],
        )
    }

    /// Generates loans against collateral whose liquidations are kept from
    /// setting each other off.
    ///
    /// A position whose collateral is worth too little can be liquidated:
    /// somebody pays its debt and gets collateral. With `circuit_breaker` no
    /// block liquidates more than `max_liquidation_per_block` percent of all
    /// collateral, and with `emergency_pause` a block that has reached that
    /// pauses the contract, but for repayments and new collateral. A sale of
    /// more than `price_impact_threshold` percent is refused, or with
    /// `gradual_liquidation` becomes a series of Dutch auctions of tranches
    /// of that size, which ends as soon as the position is safe.
    ///
    /// The constructor takes the collateral and the debt token, a Chainlink
    /// feed for the price of the collateral in debt tokens, the age in seconds
    /// from which a price is refused, and two ratios of collateral to debt in
    /// percent: that of liquidation and that which borrowing has to leave.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for percentages that are not 1 to 100
    /// and for `emergency_pause` without the circuit breaker that triggers it.
    pub fn generate_liquidation_cascade_prevention(
        &self,
        config: &LiquidationCascadeConfig,
    ) -> ChainResult<GeneratedContract> {
        let per_block = percentage(
            "a maximum liquidation per block",
            config.max_liquidation_per_block,
        )?;
        let impact = percentage("a price impact threshold", config.price_impact_threshold)?;
        if config.emergency_pause && !config.circuit_breaker {
            return refuse("an emergency pause needs the circuit breaker that triggers it");
        }
        self.regulated(
            "Liquidation cascade prevention",
            "LiquidationProtection",
            include_str!("liquidation.sol"),
            &[
                ("pause", config.emergency_pause),
                ("gradual", config.gradual_liquidation),
            ],
            &[
                ("__PARTS__", &format!("{PRICE_FEED}\n{EXACT_TRANSFERS}\n")),
                ("__BREAKER__", flag(config.circuit_breaker)),
                ("__PER_BLOCK__", &per_block),
                ("__IMPACT__", &impact),
                ("__PAUSE__", flag(config.emergency_pause)),
                ("__GRADUAL__", flag(config.gradual_liquidation)),
            ],
        )
    }

    /// Generates a token that is sold once, to everybody at the same price:
    /// the contributors share a million tokens by what they gave.
    ///
    /// The constructor takes the wallet and the tokens of the team, at most
    /// as many as are sold. They vest month by month after the sale. With
    /// `no_premine` they are created only then, otherwise the contract holds
    /// them from the start. Contributions are in wei.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for a sale of no blocks and for a
    /// maximum of 0 or below the minimum.
    pub fn generate_fair_launch(
        &self,
        config: &FairLaunchConfig,
    ) -> ChainResult<GeneratedContract> {
        if config.sale_duration_blocks == 0 {
            return refuse("a sale of no blocks");
        }
        if config
            .max_contribution_per_address
            .is_some_and(|most| most == 0 || most < config.min_contribution)
        {
            return refuse("a maximum contribution below the minimum");
        }
        self.regulated(
            "Fair launch",
            "FairLaunchToken",
            include_str!("fair_launch.sol"),
            &[("premine", !config.no_premine)],
            &[
                ("__DURATION__", &config.sale_duration_blocks.to_string()),
                ("__MINIMUM__", &config.min_contribution.to_string()),
                (
                    "__MAXIMUM__",
                    &config
                        .max_contribution_per_address
                        .unwrap_or_default()
                        .to_string(),
                ),
                ("__MONTHS__", &config.team_vesting_months.to_string()),
                ("__ANTI_BOT__", flag(config.anti_bot_protection)),
            ],
        )
    }

    /// Generates the roles of an enterprise.
    ///
    /// `roles` become constants. With `dynamic_assignment` admins grant them
    /// at any time, with `role_expiration` also for a period; without it the
    /// constructor takes one holder for each role in their order, and roles
    /// can only be taken away. With `hierarchical` admins put roles above
    /// each other, and `hasRoleOrParent` answers for both. With
    /// `audit_logging` the reasons and periods are events.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for a role that is no identifier or is
    /// there twice, and for `role_expiration` without `dynamic_assignment`.
    pub fn generate_enterprise_rbac(&self, config: &RbacConfig) -> ChainResult<GeneratedContract> {
        if config.role_expiration && !config.dynamic_assignment {
            return refuse("a role with an end is granted later: that needs dynamic assignment");
        }
        let (mut constants, names) = role_constants(&config.roles)?;
        if !names.is_empty() {
            constants.push('\n');
        }
        let given = !config.dynamic_assignment && !names.is_empty();
        let mut constructor = String::from("    constructor() {\n");
        let mut holders = String::new();
        if given {
            constructor = format!(
                "    /// @param holders Who has the roles, in this order: {}\n    \
                 constructor(address[{}] memory holders) {{\n",
                names.join(", "),
                names.len()
            );
            for (at, name) in names.iter().enumerate() {
                holders.push_str(&format!(
                    "        require(holders[{at}] != address(0), \"Holder required\");\n        \
                     _grantRole({name}, holders[{at}]);\n"
                ));
            }
        }
        self.regulated(
            "Enterprise RBAC",
            "EnterpriseRBAC",
            include_str!("roles.sol"),
            &[
                ("hierarchy", config.hierarchical),
                ("dynamic", config.dynamic_assignment),
                ("expiration", config.role_expiration),
                ("audit", config.audit_logging),
            ],
            &[
                ("__ROLES__", &constants),
                ("__CONSTRUCTOR__", &constructor),
                ("__HOLDERS__", &holders),
                ("__HIERARCHY__", flag(config.hierarchical)),
                ("__DYNAMIC__", flag(config.dynamic_assignment)),
                ("__EXPIRATION__", flag(config.role_expiration)),
                ("__AUDIT__", flag(config.audit_logging)),
            ],
        )
    }

    /// Generates a record of who has had a product and what was found out
    /// about it.
    ///
    /// With `custody_chain` the holder hands a product over and the recipient
    /// confirms it; with `qa_checkpoints` and `compliance_certification`
    /// inspectors record findings and certify, after a passed inspection;
    /// with `condition_monitoring` sensors report temperatures, and one
    /// outside of the limits ends the certification; with
    /// `counterfeit_protection` the tag of a product has a key that signs
    /// challenges. The contract sees no product: it holds statements.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity.
    pub fn generate_supply_chain_verification(
        &self,
        config: &SupplyChainConfig,
    ) -> ChainResult<GeneratedContract> {
        self.regulated(
            "Supply chain verification",
            "SupplyChainVerification",
            include_str!("supply_chain.sol"),
            &[
                ("custody", config.custody_chain),
                ("quality", config.qa_checkpoints),
                ("conditions", config.condition_monitoring),
                ("authentic", config.counterfeit_protection),
                ("certification", config.compliance_certification),
            ],
            &[
                ("__ORIGIN__", flag(config.track_origin)),
                ("__CUSTODY__", flag(config.custody_chain)),
                ("__QUALITY__", flag(config.qa_checkpoints)),
                ("__CONDITIONS__", flag(config.condition_monitoring)),
                ("__AUTHENTIC__", flag(config.counterfeit_protection)),
                ("__CERTIFICATION__", flag(config.compliance_certification)),
            ],
        )
    }

    /// Generates a log to which entries are added and from which none is
    /// taken.
    ///
    /// With `cryptographic_proof` every entry has the digest of the one
    /// before it, and batches have Merkle roots. With `comprehensive` the
    /// contract logs changes of its own roles. With `include_sensitive_data`
    /// an entry can have a payload that everybody can read; `encrypted` lets
    /// the logger state that it is encrypted, and refuses it otherwise.
    /// Without `immutable` an auditor can remove payloads that are older than
    /// `retention_days`; their digests stay.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity.
    pub fn generate_audit_trail(
        &self,
        config: &AuditTrailConfig,
    ) -> ChainResult<GeneratedContract> {
        let payload = config.include_sensitive_data;
        self.regulated(
            "Audit trail",
            "AuditTrail",
            include_str!("audit_trail.sol"),
            &[
                ("proof", config.cryptographic_proof),
                ("comprehensive", config.comprehensive),
                ("payload", payload),
                ("encrypted", payload && config.encrypted),
                ("open", payload && !config.encrypted),
                ("purge", payload && !config.immutable),
            ],
            &[
                ("__IMMUTABLE__", flag(config.immutable)),
                ("__COMPREHENSIVE__", flag(config.comprehensive)),
                ("__SENSITIVE__", flag(payload)),
                ("__RETENTION__", &config.retention_days.to_string()),
                ("__ENCRYPTED__", flag(config.encrypted)),
                ("__PROOF__", flag(config.cryptographic_proof)),
            ],
        )
    }
}

/// The declarations of the roles of an enterprise, and their names.
fn role_constants(roles: &[String]) -> ChainResult<(String, Vec<String>)> {
    let mut lines = String::new();
    let mut names: Vec<String> = Vec::new();
    for role in roles {
        let name = format!("{}_ROLE", role.to_uppercase().replace(' ', "_"));
        checked_name("role", &name)?;
        if name == "DEFAULT_ADMIN_ROLE" || names.contains(&name) {
            return refuse(format!("the role {name} is there twice"));
        }
        lines.push_str(&format!(
            "    bytes32 public constant {name} = keccak256(\"{}\");\n",
            quoted(role)
        ));
        names.push(name);
    }
    Ok((lines, names))
}
