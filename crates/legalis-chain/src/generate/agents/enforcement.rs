//! Agents that check accounts by rules and act on violations.

use std::collections::BTreeSet;

use super::condition::Condition;
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::control::keep;
use crate::generate::{SOLIDITY_HEAD, abi, bounded_text, compose, insert, refuse};
use crate::ident::{checked_address, checked_name, comment, quoted};
use crate::types::{AutonomousEnforcementConfig, EnforcementAction, EnforcementSeverity};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};
use crate::verifiers::solidity::{Attested, Statement};

/// Most rules: a call checks 20 accounts by all of them.
const MAX_RULES: usize = 16;
/// Most accounts that are notified of a violation.
const MAX_RECIPIENTS: usize = 32;

fn action(action: &EnforcementAction, vyper: bool) -> &'static str {
    let names = match action {
        EnforcementAction::Freeze => ("Freeze", "FREEZE"),
        EnforcementAction::Revert => ("Revert", "REVERT"),
        EnforcementAction::Penalty => ("Penalty", "PENALTY"),
        EnforcementAction::Notify => ("Notify", "NOTIFY"),
        EnforcementAction::Escalate => ("Escalate", "ESCALATE"),
        EnforcementAction::Remediate => ("Remediate", "REMEDIATE"),
    };
    if vyper { names.1 } else { names.0 }
}

fn severity(severity: &EnforcementSeverity, vyper: bool) -> &'static str {
    let names = match severity {
        EnforcementSeverity::Critical => ("Critical", "CRITICAL"),
        EnforcementSeverity::High => ("High", "HIGH"),
        EnforcementSeverity::Medium => ("Medium", "MEDIUM"),
        EnforcementSeverity::Low => ("Low", "LOW"),
    };
    if vyper { names.1 } else { names.0 }
}

/// `key` is the hash of one of `names`.
fn one_of(names: &BTreeSet<String>, vyper: bool) -> String {
    let parts: Vec<String> = names
        .iter()
        .map(|name| format!("key == keccak256(\"{name}\")"))
        .collect();
    parts.join(if vyper { " or " } else { " || " })
}

fn source(config: &AutonomousEnforcementConfig, name: &str, vyper: bool) -> ChainResult<String> {
    checked_name("contract name", name)?;
    let rules = &config.rules;
    if rules.is_empty() || rules.len() > MAX_RULES {
        return refuse(format!(
            "an agent has 1 to {MAX_RULES} rules, not {}",
            rules.len()
        ));
    }
    if config.monitoring_interval == 0 {
        return refuse("a monitoring interval of 0 blocks");
    }
    if config.execution_threshold > 100 {
        return refuse(format!(
            "the execution threshold is {}, more than 100",
            config.execution_threshold
        ));
    }
    if config.notification_addresses.len() > MAX_RECIPIENTS {
        return refuse(format!("more than {MAX_RECIPIENTS} notification addresses"));
    }
    let recipients = config
        .notification_addresses
        .iter()
        .map(|address| checked_address("notification address", address))
        .collect::<ChainResult<Vec<_>>>()?;
    for (at, rule) in rules.iter().enumerate() {
        if rules[..at]
            .iter()
            .any(|other| other.rule_id == rule.rule_id)
        {
            return refuse(format!(
                "two rules have the id '{}'",
                comment(&rule.rule_id)
            ));
        }
        if rule.action == EnforcementAction::Notify && recipients.is_empty() {
            return refuse("a rule notifies, but there is no notification address");
        }
        if rule.action == EnforcementAction::Escalate && !config.escalation_enabled {
            return refuse("a rule escalates, but escalation is not enabled");
        }
    }
    let conditions = rules
        .iter()
        .map(|rule| Condition::read(&rule.condition))
        .collect::<ChainResult<Vec<_>>>()?;
    let metrics: BTreeSet<String> = conditions.iter().flat_map(Condition::metrics).collect();
    let parameters: BTreeSet<String> = conditions.iter().flat_map(Condition::parameters).collect();
    let acts = |action| rules.iter().any(|rule| rule.action == action);
    let parts = [
        ("freeze", acts(EnforcementAction::Freeze)),
        ("revert", acts(EnforcementAction::Revert)),
        ("penalty", acts(EnforcementAction::Penalty)),
        ("remediate", acts(EnforcementAction::Remediate)),
        ("escalating", acts(EnforcementAction::Escalate)),
        ("escalate", config.escalation_enabled),
        ("notify", !recipients.is_empty()),
        ("metrics", !metrics.is_empty()),
        ("parameters", !parameters.is_empty()),
    ];
    let branches = |lines: &dyn Fn(usize) -> String| -> String {
        (0..rules.len())
            .map(|rule| {
                if vyper {
                    format!("    if rule_index == {rule}:\n{}", lines(rule))
                } else {
                    format!(
                        "        if (ruleIndex == {rule}) {{\n{}        }}\n",
                        lines(rule)
                    )
                }
            })
            .collect()
    };
    let evaluate = branches(&|rule| {
        let condition = &conditions[rule];
        let known = condition.known(vyper);
        let written = condition.written(vyper);
        match (vyper, known.is_empty()) {
            (false, true) => format!("            return (true, {written});\n"),
            (false, false) => format!(
                "            if (!({known})) return (false, false);\n            \
                 return (true, {written});\n"
            ),
            (true, true) => format!("        return True, {written}\n"),
            (true, false) => format!(
                "        if not ({known}):\n            return False, False\n        \
                 return True, {written}\n"
            ),
        }
    });
    let actions = branches(&|rule| {
        let action = action(&rules[rule].action, vyper);
        if vyper {
            format!("        return EnforcementAction.{action}\n")
        } else {
            format!("            return EnforcementAction.{action};\n")
        }
    });
    let severities = branches(&|rule| {
        let severity = severity(&rules[rule].severity, vyper);
        if vyper {
            format!("        return EnforcementSeverity.{severity}\n")
        } else {
            format!("            return EnforcementSeverity.{severity};\n")
        }
    });
    let ids = rules
        .iter()
        .map(|rule| {
            if vyper {
                bounded_text("a rule id", &rule.rule_id, 64)
            } else {
                Ok(quoted(&rule.rule_id))
            }
        })
        .collect::<ChainResult<Vec<_>>>()?;
    let texts = branches(&|rule| {
        let id = &ids[rule];
        let condition = quoted(&rules[rule].condition);
        if vyper {
            format!("        return \"{id}\", \"{condition}\"\n")
        } else {
            format!("            return (\"{id}\", \"{condition}\");\n")
        }
    });
    let notify: String = recipients
        .iter()
        .map(|recipient| {
            if vyper {
                format!("    log Notified({recipient}, violation_id)\n")
            } else {
                format!("        emit Notified({recipient}, violationId);\n")
            }
        })
        .collect();
    let template = if vyper {
        keep(include_str!("enforcement.vy"), &parts)
    } else {
        format!(
            "{SOLIDITY_HEAD}{}",
            keep(include_str!("enforcement.sol"), &parts)
        )
    };
    let attested = Attested::new(name, None)?;
    let report = Statement::new(
        "Metric",
        2,
        &[
            ("address", "account", "account"),
            ("string", "metric", "metric"),
            ("uint256", "value", "value"),
        ],
    );
    let measured = !metrics.is_empty();
    let or = |text: String| if measured { text } else { String::new() };
    let body = compose(
        &template,
        &[
            ("__BASE__", &or(format!("{}\n", attested.base))),
            ("__INHERITS__", &or(", AttestedStatements".to_string())),
            (
                "__PARAMETERS__",
                &or(if vyper {
                    "first_reporter: address"
                } else {
                    attested.parameter
                }
                .to_string()),
            ),
            ("__INITIALIZER__", &or(format!("{} ", attested.initializer))),
            ("__DECLARATION__", &or(report.declaration())),
            ("__REQUIRE__", &or(report.require())),
            ("__IS_METRIC__", &one_of(&metrics, vyper)),
            ("__IS_PARAMETER__", &one_of(&parameters, vyper)),
        ],
    );
    let agent = if vyper {
        bounded_text("the agent id", &config.agent_id, 64)?
    } else {
        quoted(&config.agent_id)
    };
    Ok(insert(
        &body,
        &[
            ("__COUNT__", &rules.len().to_string()),
            ("__INTERVAL__", &config.monitoring_interval.to_string()),
            ("__THRESHOLD__", &config.execution_threshold.to_string()),
            ("__GRACE__", &config.grace_period.to_string()),
            ("__EVALUATE__", &evaluate),
            ("__ACTIONS__", &actions),
            ("__SEVERITIES__", &severities),
            ("__RULES__", &texts),
            ("__NOTIFY__", notify.trim_end()),
            ("__AGENT__", &agent),
            ("__NAME__", name),
        ],
    ))
}

impl ContractGenerator {
    /// Generates an enforcement agent, in Solidity or Vyper: a contract that
    /// checks the accounts that an operator names by the rules of the
    /// configuration, and acts on violations.
    ///
    /// The condition of a rule describes the violation. It compares metrics
    /// of an account with limits: `balance < 1000`, or
    /// `score < limit and not (tier >= 3 or tier == 0)`.
    ///
    /// * The metric `balance` is the balance of the account in wei. Others are
    ///   reported: signed by a registered signer (Solidity) or sent by the
    ///   reporter (Vyper). They are valid for two monitoring intervals; a rule
    ///   that lacks one is not evaluated, and the event of the check says so.
    /// * A limit is a decimal number or a name whose value the administrator
    ///   sets.
    ///
    /// Everybody can call the function that checks the accounts, every
    /// `monitoring_interval` blocks, and have violations enforced when
    /// `grace_period` is over; an account that complies by then is let off.
    /// Critical violations have no grace period and are enforced at once, low
    /// ones are only logged. Below `execution_threshold` (critical counts as
    /// 100, high as 75, medium as 50) an operator has to enforce. The actions:
    ///
    /// * [`EnforcementAction::Freeze`]: the contract marks the account as
    ///   frozen.
    /// * [`EnforcementAction::Revert`]: `checkTransaction` reverts for the
    ///   account while the condition holds, and as long as nobody knows.
    /// * [`EnforcementAction::Penalty`]: an amount that the administrator sets
    ///   is taken from the deposit of the account; the rest is a debt.
    /// * [`EnforcementAction::Notify`]: an event for each of the
    ///   `notification_addresses`. (They get one for the other actions too.)
    /// * [`EnforcementAction::Escalate`]: a person decides.
    /// * [`EnforcementAction::Remediate`]: a contract that the administrator
    ///   names is called, and has to end the violation.
    ///
    /// Chains limit the size of a contract, on Ethereum to 24576 bytes: 16 rules
    /// that each compare one value fit, 16 with several comparisons and
    /// different actions do not. Divide them between agents then.
    ///
    /// A contract cannot stop the transactions of others. Those that want to
    /// honour the agent call its `checkTransaction` first.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for a condition
    /// in other words and for other platforms. [`ChainError::GenerationError`]
    /// for no or more than 16 rules, an id that is there twice, an interval of
    /// 0, a threshold above 100, an address that is none, a rule that notifies
    /// nobody, one that escalates while that is not enabled and, in Vyper, ids
    /// longer than 64 bytes.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{
    ///     AutonomousEnforcementConfig, ContractGenerator, EnforcementAction, EnforcementRule,
    ///     EnforcementSeverity, TargetPlatform,
    /// };
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = AutonomousEnforcementConfig {
    ///     agent_id: "compliance-agent-1".to_string(),
    ///     rules: vec![EnforcementRule {
    ///         rule_id: "rule-001".to_string(),
    ///         condition: "balance < threshold".to_string(),
    ///         action: EnforcementAction::Freeze,
    ///         severity: EnforcementSeverity::High,
    ///     }],
    ///     monitoring_interval: 100,
    ///     execution_threshold: 75,
    ///     grace_period: 3600,
    ///     notification_addresses: vec!["0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed".to_string()],
    ///     escalation_enabled: true,
    /// };
    /// let contract = generator.generate_autonomous_enforcement(&config).unwrap();
    /// assert!(contract.source.contains("AutonomousEnforcement"));
    /// ```
    pub fn generate_autonomous_enforcement(
        &self,
        config: &AutonomousEnforcementConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("AutonomousEnforcement{}", to_pascal_case(&config.agent_id));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_enforcement(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_enforcement(config, &name)?,
            other => return Err(ChainError::no_template("Autonomous enforcement", other)),
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_autonomous_enforcement`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_enforcement(
        &self,
        config: &AutonomousEnforcementConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(config, contract_name, false)
    }

    /// The Vyper source of [`Self::generate_autonomous_enforcement`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_enforcement(
        &self,
        config: &AutonomousEnforcementConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(config, contract_name, true)
    }
}
