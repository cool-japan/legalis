//! Contracts that decide who may act: access control, a wallet of several
//! signers, a vote, smart accounts and the bundler side of ERC-4337; and the
//! price average and the intents that others rely on.
//!
//! Each is one template with optional parts, see [`keep`].

#[cfg(test)]
pub(crate) mod tests;

use super::{SOLIDITY_HEAD, contract, insert, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_address, checked_name, comment, quoted};
use crate::types::{AclConfig, ModularAccountConfig, MultisigThresholdConfig, TwapConfig};
use crate::types_19::{BundlerConfig, ChainError, GeneratedContract, IntentConfig, TargetPlatform};

/// The targets of these contracts besides Solidity itself.
const ROLLUPS: [TargetPlatform; 5] = [
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
];

/// Most signers of a wallet, as `MAX_SIGNERS` in the contract.
const MAX_SIGNERS: usize = 50;

/// The entry points of ERC-4337 that a contract can call, by their address,
/// which is the same on every chain.
const ENTRY_POINTS: [(&str, &str); 3] = [
    ("v0.6", "0x5FF137D4b0FDCD49DcA30c7CF57E578a026d2789"),
    ("v0.7", "0x0000000071727De22E5E9d8BAf0edAc6f37da032"),
    ("v0.8", "0x4337084D9E255Ff0702461CF8895CE9E3b5Ff108"),
];

/// EntryPoint v0.9 takes bundles from accounts without code only.
const ENTRY_POINT_V9: &str = "0x433709009B8330FDa32311DF1C2AFA402eD8D009";

/// A template without the parts that were not asked for. A part stands
/// between the lines `//[name` and `//name]`, or `//[!name` and `//!name]`
/// for what stands in its place; parts can hold others.
pub(crate) fn keep(template: &str, parts: &[(&str, bool)]) -> String {
    let wanted = |name: &str| {
        let (name, asked) = match name.strip_prefix('!') {
            Some(name) => (name, false),
            None => (name, true),
        };
        parts
            .iter()
            .any(|(part, present)| *part == name && *present == asked)
    };
    let mut open: Vec<bool> = Vec::new();
    let mut out = String::with_capacity(template.len());
    for line in template.lines() {
        if let Some(name) = line.strip_prefix("//[") {
            open.push(wanted(name));
        } else if line.starts_with("//") && line.ends_with(']') && !line.contains(' ') {
            open.pop();
        } else if open.iter().all(|kept| *kept) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

impl ContractGenerator {
    /// The platform, for a contract that Solidity and the rollups have.
    fn on_rollups(&self, what: &str, further: &[TargetPlatform]) -> ChainResult<()> {
        if self.platform == TargetPlatform::Solidity
            || ROLLUPS.contains(&self.platform)
            || further.contains(&self.platform)
        {
            Ok(())
        } else {
            Err(ChainError::no_template(what, self.platform))
        }
    }

    fn controlled(&self, name: &str, body: &str) -> GeneratedContract {
        let source = format!("{SOLIDITY_HEAD}{body}");
        contract(name.to_string(), source, self.platform, None)
    }

    /// Generates a contract that says who may do what.
    ///
    /// The deployer is its first admin; only admins grant and revoke, and the
    /// last one cannot be removed.
    ///
    /// - `rbac`: roles that admins grant. Those of `config.roles` are there
    ///   from the start, each as the constant `<ROLE>_ROLE`, the hash of its
    ///   text; `addRole` adds more.
    /// - `role_hierarchy`: who has a role has the roles below it. The roles of
    ///   the configuration start in their order, each above the next.
    /// - `time_based`: `grantRoleFor` grants a role for a period.
    /// - `abac`: admins state attributes of accounts and set, per action, what
    ///   they have to be; `isAllowed` answers.
    ///
    /// Roles, their hierarchy and their periods belong to `rbac`; without it
    /// they are not used.
    ///
    /// # Errors
    ///
    /// An error for a configuration with neither `rbac` nor `abac`, for a role
    /// that is no identifier or is named twice, for more than 16 roles in a
    /// hierarchy, and for a platform without a template.
    pub fn generate_acl(&self, config: &AclConfig) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        self.on_rollups("access control", &[])?;
        if !config.rbac && !config.abac {
            return refuse("an access control needs roles (rbac) or attributes (abac)");
        }
        let mut constants = String::new();
        let mut roles = String::new();
        if config.rbac {
            if config.role_hierarchy && config.roles.len() > 16 {
                return refuse("a hierarchy has at most 16 roles");
            }
            let mut names: Vec<String> = Vec::new();
            for role in &config.roles {
                checked_name("role", role)?;
                let name = format!("{}_ROLE", role.to_ascii_uppercase());
                if names.contains(&name) || name == "DEFAULT_ADMIN_ROLE" {
                    return refuse(format!("the role {role} is there twice"));
                }
                constants.push_str(&format!(
                    "    bytes32 public constant {name} = keccak256(\"{role}\");\n"
                ));
                roles.push_str(&format!("        _addRole({name});\n"));
                names.push(name);
            }
            if config.role_hierarchy {
                for pair in names.windows(2) {
                    if let [above, below] = pair {
                        roles.push_str(&format!("        _setParent({below}, {above});\n"));
                    }
                }
            }
        }
        let body = keep(
            include_str!("acl.sol"),
            &[
                ("rbac", config.rbac),
                ("abac", config.abac),
                ("role_hierarchy", config.role_hierarchy),
                ("time_based", config.time_based),
            ],
        );
        let texts = [
            ("__NAME__", config.name.as_str()),
            ("__CONSTANTS__", constants.as_str()),
            ("__ROLES__", roles.as_str()),
        ];
        Ok(self.controlled(&config.name, &insert(&body, &texts)))
    }

    /// Generates a wallet that executes a transaction once `threshold` of its
    /// signers have confirmed it, and with `timelock` no sooner than
    /// `timelock_delay` seconds after that.
    ///
    /// The signers of the configuration are written into the contract. Without
    /// any, the constructor takes them. Signers and threshold change by a
    /// transaction of the wallet to itself only.
    ///
    /// # Errors
    ///
    /// An error for a signer that is no address or is named twice, a threshold
    /// that is 0 or more than the signers, a timelock without a delay, and for
    /// a platform without a template.
    pub fn generate_multisig_threshold(
        &self,
        config: &MultisigThresholdConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        self.on_rollups("a wallet of several signers", &[])?;
        let mut signers: Vec<String> = Vec::new();
        for signer in &config.signers {
            let signer = checked_address("signer", signer)?;
            if signers.contains(&signer) {
                return refuse(format!("the signer {signer} is there twice"));
            }
            signers.push(signer);
        }
        let threshold = config.threshold as usize;
        let most = if signers.is_empty() {
            MAX_SIGNERS
        } else {
            signers.len()
        };
        if threshold == 0 || threshold > most || most > MAX_SIGNERS {
            return refuse(format!(
                "{threshold} of {} signers cannot agree (at most {MAX_SIGNERS} signers)",
                signers.len()
            ));
        }
        if config.timelock && config.timelock_delay == 0 {
            return refuse("a timelock needs a delay");
        }
        let (constructor, setup) = if signers.is_empty() {
            (
                "address[] memory initialSigners",
                "        for (uint256 i = 0; i < initialSigners.length; i++) {\n            \
                 _addSigner(initialSigners[i]);\n        }\n"
                    .to_string(),
            )
        } else {
            let calls = signers
                .iter()
                .map(|signer| format!("        _addSigner({signer});\n"))
                .collect();
            ("", calls)
        };
        let body = keep(
            include_str!("multisig.sol"),
            &[("timelock", config.timelock)],
        );
        let texts = [
            ("__NAME__", config.name.as_str()),
            ("__DELAY__", &config.timelock_delay.to_string()),
            ("__CONSTRUCTOR__", constructor),
            ("__SIGNERS__", &setup),
            ("__THRESHOLD__", &config.threshold.to_string()),
        ];
        Ok(self.controlled(&config.name, &insert(&body, &texts)))
    }

    /// Generates a contract with the average price of a feed over the last
    /// `window_size` seconds, weighted by time.
    ///
    /// Its constructor takes the feed: one of Chainlink, or a contract with
    /// the same interface. Anybody may have it read the feed, `update_interval`
    /// seconds after the last time at the earliest. An average needs readings
    /// back to the start of the window, and `min_observations` of them, the one
    /// at its start included.
    ///
    /// With `cumulative_price` each reading keeps the running sum of price
    /// times seconds, which others can read too, and an average costs the same
    /// for every window; without it, `getTwap` adds up the readings.
    ///
    /// # Errors
    ///
    /// An error for an interval or window of 0, for more readings than fit into
    /// the window, and for a platform without a template.
    pub fn generate_twap_oracle(&self, config: &TwapConfig) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        self.on_rollups("a price average", &[])?;
        if config.update_interval == 0 || config.window_size == 0 {
            return refuse("a price average needs an interval and a window of at least a second");
        }
        // One reading at the start of the window, and one per interval.
        let most = config.window_size / config.update_interval + 1;
        if config.min_observations == 0 || u64::from(config.min_observations) > most {
            return refuse(format!(
                "a window of {} seconds holds 1 to {most} readings every {} seconds, not {}",
                config.window_size, config.update_interval, config.min_observations
            ));
        }
        let body = keep(
            include_str!("twap.sol"),
            &[("cumulative", config.cumulative_price)],
        );
        let texts = [
            ("__NAME__", config.name.as_str()),
            ("__INTERVAL__", &config.update_interval.to_string()),
            ("__WINDOW__", &config.window_size.to_string()),
            ("__MINIMUM__", &config.min_observations.to_string()),
        ];
        Ok(self.controlled(&config.name, &insert(&body, &texts)))
    }

    /// Generates a contract for intents: a user hands over an amount of one
    /// token and states how much of another it wants for it; whoever delivers
    /// that gets the first.
    ///
    /// - `verify_intents`: others can bring an intent that its user has signed
    ///   (EIP-712, or ERC-1271 for a contract).
    /// - `solver_integration`: only solvers that the deployer has authorized
    ///   execute intents; otherwise anybody may.
    /// - `partial_fills`: an intent can be executed in parts, each at the price
    ///   of the whole or better for the user.
    /// - `max_validity`: most seconds until the deadline of an intent.
    ///
    /// The contract imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for a `max_validity` of 0 and for a platform without a
    /// template.
    pub fn generate_intent_contract(
        &self,
        config: &IntentConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        if !matches!(
            self.platform,
            TargetPlatform::Solidity | TargetPlatform::ZkSyncEra | TargetPlatform::Base
        ) {
            return Err(ChainError::no_template(
                "a contract for intents",
                self.platform,
            ));
        }
        if config.max_validity == 0 {
            return refuse("an intent has to be valid for at least a second");
        }
        let body = keep(
            include_str!("intents.sol"),
            &[
                ("signed", config.verify_intents),
                ("solvers", config.solver_integration),
                ("partial", config.partial_fills),
            ],
        );
        let constructor = if config.verify_intents {
            format!("EIP712(\"{}\", \"1\") ", config.name)
        } else {
            String::new()
        };
        let texts = [
            ("__NAME__", config.name.as_str()),
            ("__VALIDITY__", &config.max_validity.to_string()),
            ("__CONSTRUCTOR__", &constructor),
        ];
        Ok(self.controlled(&config.name, &insert(&body, &texts)))
    }

    /// Generates a contract that works with the ERC-4337 entry point at
    /// `entry_point`, which it does not replace.
    ///
    /// - `bundler_compatible`: bundlers that the deployer has authorized hand
    ///   it user operations, which it passes on: a bundle with
    ///   `batch_operations`, one at a time otherwise.
    /// - `gas_sponsorship`: it is a paymaster too, that pays the gas of an
    ///   account up to a budget which the deployer sets.
    ///
    /// The address tells the version, and with it the form of an operation:
    /// v0.6, v0.7 and v0.8 are known.
    ///
    /// # Errors
    ///
    /// An error for another address, for a configuration with neither of the
    /// two parts, and for a platform without a template. An error that
    /// [`ChainError::is_unsupported`] recognises for v0.9 with
    /// `bundler_compatible`: it takes bundles from no contract.
    pub fn generate_bundler_entry_point(
        &self,
        config: &BundlerConfig,
    ) -> ChainResult<GeneratedContract> {
        self.on_rollups(
            "a contract for bundlers",
            &[TargetPlatform::AvalancheSubnet],
        )?;
        if !config.bundler_compatible && !config.gas_sponsorship {
            return refuse("nothing is left without bundler_compatible and gas_sponsorship");
        }
        let address = checked_address("entry point", &config.entry_point)?;
        if address == ENTRY_POINT_V9 {
            return Err(ChainError::unsupported(
                "EntryPoint v0.9 takes bundles from accounts without code only, so no contract can \
                 hand it operations",
            ));
        }
        let Some((version, _)) = ENTRY_POINTS.iter().find(|(_, known)| *known == address) else {
            let known: Vec<String> = ENTRY_POINTS
                .iter()
                .map(|(version, address)| format!("{version} {address}"))
                .collect();
            return refuse(format!(
                "{address} is no known entry point of ERC-4337, and the form of its operations \
                 depends on its version (known: {})",
                known.join(", ")
            ));
        };
        let first = *version == "v0.6";
        let body = keep(
            include_str!("bundler.sol"),
            &[
                ("v6", first),
                ("relay", config.bundler_compatible),
                ("batch", config.batch_operations),
                ("sponsor", config.gas_sponsorship),
            ],
        );
        let texts = [
            ("__VERSION__", *version),
            ("__ENTRY_POINT__", address.as_str()),
            (
                "__OPERATION__",
                if first {
                    "UserOperation"
                } else {
                    "PackedUserOperation"
                },
            ),
        ];
        Ok(self.controlled("BundlerEntryPoint", &insert(&body, &texts)))
    }

    /// Generates an account that makes calls for its owner.
    ///
    /// - `plugin_system`: the owner installs modules, contracts with
    ///   `initialize(address)` and `execute(bytes)`, and runs them; a module can
    ///   have the account make calls.
    /// - `modules`: the names of modules that are there from the start; the
    ///   constructor takes their addresses in this order.
    /// - `permissions`: a module can have the account call only what the owner
    ///   has permitted, function by function.
    /// - `module_registry`: the account lists its modules.
    ///
    /// Without a `plugin_system` there are no permissions and no list. The
    /// interface of the modules is that of this crate, not ERC-7579, and the
    /// account is none of ERC-4337.
    ///
    /// # Errors
    ///
    /// An error for modules without a `plugin_system`, for a module that is
    /// named twice, and for a platform without a template.
    pub fn generate_modular_account(
        &self,
        config: &ModularAccountConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        self.on_rollups("a modular account", &[])?;
        if !config.plugin_system && !config.modules.is_empty() {
            return refuse("modules need the plugin system");
        }
        for (at, module) in config.modules.iter().enumerate() {
            if config.modules[..at].contains(module) {
                return refuse(format!("the module {} is there twice", comment(module)));
            }
        }
        let install: String = config
            .modules
            .iter()
            .enumerate()
            .map(|(at, name)| {
                format!(
                    "        _install(initialModules[{at}], \"{}\");\n",
                    quoted(name)
                )
            })
            .collect();
        let constructor = match config.modules.len() {
            0 => String::new(),
            count => format!("address[{count}] memory initialModules"),
        };
        let body = keep(
            include_str!("account.sol"),
            &[
                ("modules", config.plugin_system),
                ("registry", config.module_registry),
                ("permissions", config.permissions),
            ],
        );
        let texts = [
            ("__NAME__", config.name.as_str()),
            (
                "__MODULAR__",
                if config.plugin_system {
                    ", and for the modules that the owner installs"
                } else {
                    ""
                },
            ),
            ("__CONSTRUCTOR__", &constructor),
            ("__INSTALL__", &install),
        ];
        Ok(self.controlled(&config.name, &insert(&body, &texts)))
    }

    /// Generates `StatuteGovernance`: proposals that accounts with voting
    /// power make and vote on for 7 days, and calls that the contract makes
    /// when one has passed.
    ///
    /// A proposal passes with more votes for it than against it, when at least
    /// 40 percent of the voting power has voted. The power in the block before
    /// the proposal counts. An admin, first the deployer, grants it.
    ///
    /// # Errors
    ///
    /// None at present.
    pub fn generate_solidity_governance(&self) -> ChainResult<GeneratedContract> {
        let source = format!("{SOLIDITY_HEAD}{}", include_str!("governance.sol"));
        Ok(contract(
            "StatuteGovernance".to_string(),
            source,
            TargetPlatform::Solidity,
            None,
        ))
    }
}
