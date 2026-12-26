//! Runbooks for taking back a new version of a contract, and for giving it to
//! a part of the users first; the configuration of Aderyn; and the ABI in few
//! bytes. All of them come from the interface of the contract.

use serde_json::Value;

use super::control::keep;
use super::guarded::EVM;
use super::{abi, insert, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::evolution::{GradualRolloutConfig, RolloutStrategy};
use crate::functions::ChainResult;
use crate::ident::checked_name;
use crate::solidity::scope::Sources;
use crate::types_19::{ChainError, GeneratedContract, Jurisdiction, TargetPlatform};

const ROLLBACK: &str = r#"# Rollback Runbook for __NAME__

//[uups
The contract upgrades itself (`upgradeToAndCall`, UUPS): the way back is an upgrade to the
previous implementation.
//uups]
//[own
The contract keeps the address of its implementation (`upgradeTo`): the way back is an upgrade
to the previous one.
//own]
//[transparent
The contract has an initializer and no upgrade function of its own. It can be taken back if it
runs behind a transparent proxy, through the ProxyAdmin of that proxy. Without a proxy its code
is final.
//transparent]
//[final
The code of this contract is final: nothing can put a previous version in its place. What can be
done is to pause it, and to deploy another contract at another address.
//final]

//[!final
Only the code goes back. The storage stays as the new version left it: whatever it wrote, sent or
emitted remains, and the previous version reads it with its own layout. Before the upgrade, run
the tests of `generate_rollback_safety_verification` and `generate_storage_upgrade_check`.

//!final]
## Before the deployment

//[uups
- Write down the implementation that is in use: `cast implementation "$CONTRACT"`
//uups]
//[transparent
- Write down the implementation that is in use, `cast implementation "$CONTRACT"`, and the
  ProxyAdmin, `cast admin "$CONTRACT"`
//transparent]
//[own
- Write down the implementation that is in use: `cast call "$CONTRACT" "implementation()(address)"`
//own]
- Know who may call the functions below, and that this account can be reached
- Go through the script on a fork: `anvil --fork-url "$RPC_URL"`

## Script

```bash
#!/bin/bash
# Needs cast from Foundry, and an account in its keystore
set -euo pipefail
: "${RPC_URL:?}" "${ACCOUNT:?}" "${CONTRACT:?the address that the users call}"
//[!final
: "${PREVIOUS:?the address of the previous implementation}"
//!final]
//[transparent
: "${PROXY_ADMIN:?the address of the ProxyAdmin}"
//transparent]
export ETH_RPC_URL="$RPC_URL"
send() { cast send --account "$ACCOUNT" "$@"; }

//[!final
if [ "$(cast code "$PREVIOUS")" = "0x" ]; then
  echo "There is no code at $PREVIOUS" >&2
  exit 1
fi

//!final]
//[pause
# Stop the contract
send "$CONTRACT" "pause()"
//pause]
//[!pause
# The contract has no pause(): users can call it while this runs
//!pause]
//[uups

# Go back to the previous implementation
send "$CONTRACT" "upgradeToAndCall(address,bytes)" "$PREVIOUS" 0x
now=$(cast implementation "$CONTRACT")
//uups]
//[own

# Go back to the previous implementation
send "$CONTRACT" "upgradeTo(address)" "$PREVIOUS"
now=$(cast call "$CONTRACT" "implementation()(address)")
//own]
//[transparent

# Go back to the previous implementation
send "$PROXY_ADMIN" "upgradeAndCall(address,address,bytes)" "$CONTRACT" "$PREVIOUS" 0x
now=$(cast implementation "$CONTRACT")
//transparent]
//[!final
if [ "$(cast to-check-sum-address "$now")" != "$(cast to-check-sum-address "$PREVIOUS")" ]; then
  echo "The implementation is $now, not $PREVIOUS" >&2
  exit 1
fi
echo "Back at $PREVIOUS"
//!final]
```
//[pause

The contract is paused now. When its state has been looked at:

```bash
cast send --account "$ACCOUNT" --rpc-url "$RPC_URL" "$CONTRACT" "unpause()"
```
//pause]

## What to look at afterwards

__READS__"#;

const CANARY: &str = r#"# Canary Deployment of __NAME__

A chain does not divide calls between two versions. Here the application does: it asks the
contract `__NAME__Rollout` below whether a user gets the new version, and calls the one address or
the other. Who calls the contract directly can choose either.

Both versions run beside each other and share no state: what a user has in the one is not in the
other. If that matters, upgrade a proxy instead (see `generate_rollback_strategy`).

The share of users starts with 5 % and grows by 9.5 % of all every hour, up to everybody after ten
hours. An account on the list of `setAllowlist` gets the new version at once.

## Script

```bash
#!/bin/bash
# Needs forge and cast from Foundry, version 5 of the OpenZeppelin contracts, and an account in
# the keystore. Run it in the project with src/__NAME__.sol and src/__NAME__Rollout.sol.
set -euo pipefail
: "${RPC_URL:?}" "${ACCOUNT:?}" "${GUARDIAN:?who may take the new version back}"
export ETH_RPC_URL="$RPC_URL"
//[arguments
# The constructor takes: __ARGUMENTS__
: "${CONSTRUCTOR_ARGS:?the arguments, separated by spaces}"
read -r -a arguments <<< "$CONSTRUCTOR_ARGS"
//arguments]

deployed() { sed -n 's/^Deployed to: //p'; }

new=$(forge create --broadcast --account "$ACCOUNT" "src/__NAME__.sol:__NAME__"__PASS__ | deployed)
rollout=$(forge create --broadcast --account "$ACCOUNT" \
  "src/__NAME__Rollout.sol:__NAME__Rollout" --constructor-args "$GUARDIAN" | deployed)
: "${new:?not deployed}" "${rollout:?not deployed}"

cast send --account "$ACCOUNT" "$rollout" "activate()"
echo "New version: $new"
echo "Rollout: $rollout"
```

The application asks for each user:

```bash
cast call --rpc-url "$RPC_URL" "$ROLLOUT" "isActiveFor(address)(bool)" "$USER_ADDRESS"
```

## While it runs

The share grows by itself. Somebody has to look at the new version in every hour of it: failed
transactions to its address, its balance, and __EVENTS__.

If something is wrong, the guardian or the owner ends it. Everybody but the accounts on the list
gets the old version from then on; what the new version has done stays done:

```bash
cast send --rpc-url "$RPC_URL" --account "$ACCOUNT" "$ROLLOUT" "rollback()"
```

## src/__NAME__Rollout.sol

```solidity
__CONTROLLER__```
"#;

/// The parts of an ABI that a runbook needs.
struct Known {
    /// The name in the source, which is not always that of the
    /// [`GeneratedContract`].
    name: String,
    entries: Vec<Value>,
}

impl Known {
    fn of(what: &str, contract: &GeneratedContract) -> ChainResult<Self> {
        checked_name("contract name", &contract.name)?;
        if !EVM.contains(&contract.platform) {
            return Err(ChainError::no_template(what, contract.platform));
        }
        let text = abi::of(&contract.source, &contract.name, contract.platform)?;
        let entries = serde_json::from_str(&text)
            .map_err(|e| ChainError::GenerationError(format!("the ABI of {what}: {e}")))?;
        let sources = Sources::read(std::slice::from_ref(contract), what)?;
        let name = sources.contract(sources.main(0)?).name.clone();
        Ok(Self { name, entries })
    }

    /// The names of the entries of a kind, with the types they take.
    fn signatures(&self, kind: &str) -> Vec<(String, &Value)> {
        let text = |entry: &Value, key: &str| entry[key].as_str().unwrap_or_default().to_string();
        self.entries
            .iter()
            .filter(|entry| entry["type"] == kind)
            .map(|entry| {
                let types: Vec<String> = entry["inputs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|input| text(input, "type"))
                    .collect();
                let name = text(entry, "name");
                (format!("{name}({})", types.join(",")), entry)
            })
            .collect()
    }

    fn has(&self, signature: &str) -> bool {
        self.signatures("function")
            .iter()
            .any(|(known, _)| known == signature)
    }
}

impl ContractGenerator {
    /// The ABI of the contract as JSON without white space: its constructor,
    /// functions, events and errors with everything that a client needs, and
    /// without the `internalType` that compilers add.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "TestContract".to_string(),
    ///     source: "contract TestContract { function test() public {} }".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let abi = generator.generate_optimized_abi(&contract).unwrap();
    /// assert!(abi.contains(r#""name":"test""#));
    /// ```
    ///
    /// # Errors
    ///
    /// An error for a source that cannot be read, or with a base or a type
    /// that is not in it, except for those of OpenZeppelin; and for a platform
    /// other than Vyper and those that take Solidity.
    pub fn generate_optimized_abi(&self, contract: &GeneratedContract) -> ChainResult<String> {
        let vyper = contract.platform == TargetPlatform::Vyper;
        if !vyper && !EVM.contains(&contract.platform) {
            return Err(ChainError::no_template("an ABI in JSON", contract.platform));
        }
        let text = abi::of(&contract.source, &contract.name, contract.platform)?;
        let entries: Value = serde_json::from_str(&text)
            .map_err(|e| ChainError::GenerationError(format!("the ABI: {e}")))?;
        Ok(entries.to_string())
    }

    /// Pyrometer has no configuration file: it takes the path of a source and
    /// options on the command line.
    ///
    /// # Errors
    ///
    /// Always an error that [`ChainError::is_unsupported`] recognises, with the
    /// command to run.
    pub fn generate_pyrometer_config(&self, contract: &GeneratedContract) -> ChainResult<String> {
        checked_name("contract name", &contract.name)?;
        let name = &contract.name;
        Err(ChainError::unsupported(format!(
            "a configuration file for Pyrometer, which reads none; run: pyrometer src/{name}.sol \
             --contracts \"{name}\" --remappings remappings.txt"
        )))
    }

    /// The file `aderyn.toml` for Aderyn, which looks at `src/<name>.sol` of a
    /// Foundry project with all of its detectors. Run `aderyn` where the file
    /// is.
    ///
    /// # Errors
    ///
    /// An error for a name that is no identifier, and for a platform that does
    /// not take Solidity.
    pub fn generate_aderyn_config(&self, contract: &GeneratedContract) -> ChainResult<String> {
        checked_name("contract name", &contract.name)?;
        let name = &contract.name;
        if !EVM.contains(&contract.platform) {
            return Err(ChainError::no_template(
                "a configuration of Aderyn",
                contract.platform,
            ));
        }
        Ok(format!(
            "# Aderyn looks at {name} with all of its detectors.\n\
             # `aderyn registry` lists them; `exclude` in a table [detectors] leaves some out.\n\
             version = 1\nroot = \".\"\nsrc = \"src\"\ninclude = [\"src/{name}.sol\"]\n"
        ))
    }

    /// A runbook for going back to the previous version of a contract, with
    /// the calls that this contract, or the proxy before it, has for that: UUPS,
    /// an `upgradeTo` of its own, or a transparent proxy for a contract with
    /// an initializer. The contract is paused where it can be.
    ///
    /// # Errors
    ///
    /// An error for a contract that can neither be upgraded nor paused: there
    /// is no way back from it. Also for a source whose interface cannot be
    /// read, and for a platform that does not take Solidity.
    pub fn generate_rollback_strategy(&self, contract: &GeneratedContract) -> ChainResult<String> {
        let known = Known::of("a rollback runbook", contract)?;
        let uups = known.has("upgradeToAndCall(address,bytes)");
        let own = !uups && known.has("upgradeTo(address)") && known.has("implementation()");
        let functions = known.signatures("function");
        let initialized = functions
            .iter()
            .any(|(signature, _)| signature.starts_with("initialize("));
        let transparent = !uups && !own && initialized;
        let last = !uups && !own && !transparent;
        let pause = known.has("pause()") && known.has("unpause()");
        if last && !pause {
            return refuse(format!(
                "{} has no function that upgrades or pauses it, and no initializer for a proxy: \
                 there is no way back from its deployment",
                contract.name
            ));
        }
        let reads: Vec<String> = functions
            .iter()
            .filter(|(signature, entry)| {
                signature.ends_with("()")
                    // It answers at the implementation only.
                    && signature != "proxiableUUID()"
                    && matches!(entry["stateMutability"].as_str(), Some("view" | "pure"))
            })
            .map(|(signature, _)| format!("- `cast call \"$CONTRACT\" \"{signature}\"`\n"))
            .collect();
        let reads = if reads.is_empty() {
            "The contract has no function without parameters that shows its state.\n".to_string()
        } else {
            reads.concat()
        };
        let body = keep(
            ROLLBACK,
            &[
                ("uups", uups),
                ("own", own),
                ("transparent", transparent),
                ("final", last),
                ("pause", pause),
            ],
        );
        Ok(insert(
            &body,
            &[("__NAME__", known.name.as_str()), ("__READS__", &reads)],
        ))
    }

    /// A runbook for giving a new version to a growing share of the users, with
    /// the contract that says which user gets it
    /// ([`Self::generate_gradual_rollout`]) and the script that deploys both.
    ///
    /// # Errors
    ///
    /// An error for a source whose interface cannot be read, and for a
    /// platform that does not take Solidity.
    pub fn generate_canary_deployment(&self, contract: &GeneratedContract) -> ChainResult<String> {
        let known = Known::of("a canary deployment", contract)?;
        let controller = self.generate_gradual_rollout(&GradualRolloutConfig {
            name: format!("{}Rollout", known.name),
            strategy: RolloutStrategy::Canary,
            start_basis_points: 500,
            target_basis_points: 10_000,
            step_basis_points: 950,
            step_interval_seconds: 3600,
            guardian_rollback: true,
            jurisdiction: Jurisdiction::Custom,
        })?;
        let arguments = known
            .signatures("constructor")
            .first()
            .map(|(types, _)| types.trim_matches(['(', ')']).replace(',', ", "))
            .unwrap_or_default();
        let events: Vec<String> = known
            .signatures("event")
            .into_iter()
            .map(|(event, _)| format!("`{event}`"))
            .collect();
        let events = if events.is_empty() {
            "what its functions return, since it has no events".to_string()
        } else {
            format!("its events:\n{}", events.join(",\n"))
        };
        let body = keep(CANARY, &[("arguments", !arguments.is_empty())]);
        let pass = if arguments.is_empty() {
            ""
        } else {
            " \\\n  --constructor-args \"${arguments[@]}\""
        };
        Ok(insert(
            &body,
            &[
                ("__NAME__", known.name.as_str()),
                ("__ARGUMENTS__", &arguments),
                ("__PASS__", pass),
                ("__EVENTS__", &events),
                ("__CONTROLLER__", &controller.source),
            ],
        ))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const STOPPABLE: &str = r#"pragma solidity ^0.8.20;
import "@openzeppelin/contracts/utils/Pausable.sol";
contract Stoppable is Pausable {
    event Done(uint256 n);
    uint256 public n;
    constructor(uint256 first, address) { n = first; }
    function pause() external { _pause(); }
    function unpause() external { _unpause(); }
}"#;
    const PLAIN: &str = "contract Plain { uint256 public n; }";
    const BEHIND: &str =
        "contract Behind { uint256 public n; function initialize(uint256 x) external { n = x; } }";

    fn contract(name: &str, source: &str) -> GeneratedContract {
        crate::generate::contract(name.into(), source.into(), TargetPlatform::Solidity, None)
    }

    fn g() -> ContractGenerator {
        ContractGenerator::new(TargetPlatform::Solidity)
    }

    /// `(file, text)` of the reviewed runbooks. Their scripts ran on a local
    /// node, against proxies of OpenZeppelin.
    pub(crate) fn samples() -> Vec<(String, String)> {
        let g = g();
        let stoppable = contract("Stoppable", STOPPABLE);
        let text = |text: ChainResult<String>| text.unwrap();
        vec![
            (
                "rollback_uups.txt".into(),
                text(g.generate_rollback_strategy(&g.generate_uups_proxy("Housing").unwrap())),
            ),
            (
                "rollback_own.txt".into(),
                text(g.generate_rollback_strategy(&g.generate_solidity_proxy("Housing").unwrap())),
            ),
            (
                "rollback_transparent.txt".into(),
                text(g.generate_rollback_strategy(&contract("Behind", BEHIND))),
            ),
            (
                "rollback_pause.txt".into(),
                text(g.generate_rollback_strategy(&stoppable)),
            ),
            (
                "canary.txt".into(),
                text(g.generate_canary_deployment(&stoppable)),
            ),
            (
                "canary_plain.txt".into(),
                text(g.generate_canary_deployment(&contract("Plain", PLAIN))),
            ),
            (
                "aderyn.toml.txt".into(),
                text(g.generate_aderyn_config(&stoppable)),
            ),
        ]
    }

    #[test]
    fn a_rollback_calls_what_the_contract_has() {
        for (file, text) in samples() {
            // `upgradeTo` left OpenZeppelin with version 5.
            let own = file == "rollback_own.txt";
            assert_eq!(text.contains("\"upgradeTo(address)\""), own, "{file}");
            assert!(!text.contains("--private-key"), "{file}");
            assert!(!text.contains("//["), "{file}");
        }
        // Neither upgrade nor pause: 0.1.6 told the user to do both.
        let e = g().generate_rollback_strategy(&contract("Plain", PLAIN));
        assert!(e.is_err_and(|e| e.to_string().contains("no way back")));
        let other = GeneratedContract {
            platform: TargetPlatform::Move,
            ..contract("Plain", PLAIN)
        };
        assert!(g().generate_rollback_strategy(&other).is_err());
        assert!(g().generate_canary_deployment(&other).is_err());
    }

    #[test]
    fn a_canary_has_the_contract_that_divides_the_users() {
        let text = g()
            .generate_canary_deployment(&contract("Stoppable", STOPPABLE))
            .unwrap();
        for part in [
            "contract StoppableRollout is Ownable2Step",
            "# The constructor takes: uint256, address",
            "`Done(uint256)`",
            "\"rollback()\"",
        ] {
            assert!(text.contains(part), "{part}");
        }
        // Scripts that nothing in the crate writes.
        assert!(!text.contains("./scripts/"));
    }

    #[test]
    fn an_abi_is_complete_and_compact() {
        let abi = |source: &str| g().generate_optimized_abi(&contract("C", source));
        let source = "contract C { event E(uint256 indexed a); constructor(address o) {} \
                      function f(uint8 a) external view returns (bool) { return a > 0; } \
                      function hidden() internal {}\n// function gone() public {}\n}";
        let text = abi(source).unwrap();
        assert!(!text.contains([' ', '\n']) && !text.contains("hidden") && !text.contains("gone"));
        let entries: Value = serde_json::from_str(&text).unwrap();
        let of = |kind: &str| {
            let all = entries.as_array().unwrap();
            all.iter().find(|e| e["type"] == kind).unwrap().clone()
        };
        assert_eq!(of("function")["inputs"][0]["type"], "uint8");
        assert_eq!(of("function")["outputs"][0]["type"], "bool");
        assert_eq!(of("function")["stateMutability"], "view");
        assert_eq!(of("event")["inputs"][0]["indexed"], true);
        assert_eq!(of("constructor")["inputs"][0]["type"], "address");
        assert!(abi("import \"./b.sol\"; contract C is B {}").is_err());
        let uups = g().generate_uups_proxy("Housing").unwrap();
        let text = g().generate_optimized_abi(&uups).unwrap();
        assert!(text.contains("\"name\":\"upgradeToAndCall\""));
    }

    #[test]
    fn pyrometer_has_no_configuration_file() {
        let e = g().generate_pyrometer_config(&contract("Plain", PLAIN));
        assert!(e.is_err_and(|e| e.is_unsupported() && e.to_string().contains("src/Plain.sol")));
    }

    #[test]
    fn the_audit_report_says_what_was_found_and_when() {
        let clock = legalis_core::clock::FixedClock::new(
            chrono::DateTime::from_timestamp(1_775_000_000, 0).unwrap(),
        );
        let report = |source: &str| {
            g().generate_comprehensive_audit_report_at(&contract("C", source), &clock)
                .unwrap()
        };
        let text =
            report("contract C { function f(address payable to) external { selfdestruct(to); } }");
        assert!(text.contains("2026-03-31") && text.contains("**Critical** AccessControl"));
        let text = report("contract C { uint256 public n; }");
        assert!(!text.contains("strong security posture"));
        // What cannot be read has no score.
        assert!(report("contract C { broken").contains("**Score of the rules:** none"));
    }
}
