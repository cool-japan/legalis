//! Shell scripts that build a contract or a circuit, and deploy it where the
//! tools of its platform can do that.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::comment;
use crate::types::DeploymentConfig;
use crate::types_19::{ChainError, GeneratedContract};

/// Every script stops at the first command that fails.
const HEAD: &str = "#!/bin/bash\n";

const TON: &str = r#"# TON FunC deployment script: builds the code of the contract
# Needs func and fift, and imports/stdlib.fc beside the contract
set -euo pipefail

echo "Building __NAME__ for TON..."

# Compile the FunC contract, with the Fift code that writes __NAME__.boc
func -o __NAME__.fif -W __NAME__.boc -SPA __NAME__.fc

# Assemble it
fift __NAME__.fif

echo "Built __NAME__.boc. It is not deployed yet:"
echo "send it with a wallet, as the code of a new contract. Its initial data are the address of"
echo "the owner and an empty dictionary (one 0 bit)."
"#;

const TEAL: &str = r#"# Algorand Teal deployment script
# Deploys to the network of the node in $ALGORAND_DATA, for the account $CREATOR
set -euo pipefail

echo "Deploying __NAME__ to Algorand..."

# An account can always leave the application
printf '#pragma version 8\nint 1\n' > __NAME__.clear.teal

# Check that both programs compile
goal clerk compile __NAME__.teal -o __NAME__.teal.tok
goal clerk compile __NAME__.clear.teal -o __NAME__.clear.teal.tok

# Deploy the application. Its only global value is the address of the owner
goal app create --creator "$CREATOR" \
  --approval-prog __NAME__.teal \
  --clear-prog __NAME__.clear.teal \
  --global-byteslices 1 \
  --global-ints 0 \
  --local-byteslices 0 \
  --local-ints 0

echo "Deployment complete!"
"#;

const CLARITY: &str = r#"# Clarity (Stacks) deployment script
# Run it in a Clarinet project whose Clarinet.toml lists the contract __NAME__,
# with the account in settings/
set -euo pipefail

echo "Deploying __NAME__ to Stacks (__NETWORK__)..."

clarinet check

# Write the plan for the contracts of the project: deployments/default.__NETWORK__-plan.yaml
clarinet deployments generate --__NETWORK__ --medium-cost

# Deploy them. Clarinet shows the plan and asks first
clarinet deployments apply --__NETWORK__

echo "Deployment complete!"
"#;

const NOIR: &str = r#"# Noir circuit script: writes a verifier contract
# The package in Nargo.toml is __NAME__; bb is the Barretenberg version that belongs to nargo
set -euo pipefail

echo "Compiling __NAME__ circuit..."

# Compile the Noir circuit
nargo compile

# Generate the verifier contract
bb write_vk -b ./target/__NAME__.json -o ./target --verifier_target evm
bb write_solidity_verifier -k ./target/vk -o ./target/Verifier.sol

echo "Circuit compiled and verifier generated: target/Verifier.sol"
echo "Deploy the verifier contract to your target chain"
"#;

const CIRCOM: &str = r#"# Circom ZK circuit setup script: writes a verifier contract
# Needs circom, and snarkjs and circomlib from npm
set -euo pipefail

echo "Compiling __NAME__ circuit..."

mkdir -p build
circom __NAME__.circom --r1cs --wasm --sym -o build/ -l . -l node_modules

# The powers of tau: the circuit has to fit into 2^POWER
size=$(snarkjs r1cs info build/__NAME__.r1cs | awk '/# of (Constraints|Public Inputs|Outputs):/ { n += $NF } END { print n + 1 }')
POWER=1
while [ $((1 << POWER)) -lt "$size" ]; do POWER=$((POWER + 1)); done

# Whoever knows the secrets of every contribution can prove false statements. Here one machine
# makes them all. For real use set PTAU to a published file of a ceremony that is prepared for
# phase 2, and let several people who do not work together contribute to the zkey.
if [ -z "${PTAU:-}" ]; then
  PTAU=build/pot_final.ptau
  snarkjs powersoftau new bn128 "$POWER" build/pot_0.ptau
  snarkjs powersoftau contribute build/pot_0.ptau build/pot_1.ptau --name="First" -e="$(openssl rand -hex 64)"
  snarkjs powersoftau prepare phase2 build/pot_1.ptau "$PTAU"
fi

# Setup of the circuit, with a secret of its own
snarkjs groth16 setup build/__NAME__.r1cs "$PTAU" build/__NAME___0.zkey
snarkjs zkey contribute build/__NAME___0.zkey __NAME__.zkey --name="First" -e="$(openssl rand -hex 64)"
snarkjs zkey verify build/__NAME__.r1cs "$PTAU" __NAME__.zkey

snarkjs zkey export verificationkey __NAME__.zkey verification_key.json
snarkjs zkey export solidityverifier __NAME__.zkey verifier.sol

# With inputs, check the whole way: a proof that the key accepts
if [ -f input.json ]; then
  snarkjs groth16 fullprove input.json build/__NAME___js/__NAME__.wasm __NAME__.zkey proof.json public.json
  snarkjs groth16 verify verification_key.json public.json proof.json
fi

echo "Circuit compiled and verifier generated: verifier.sol"
echo "Deploy verifier.sol to your target EVM chain"
"#;

const STYLUS: &str = r#"# Arbitrum Stylus deployment script
# RPC_URL is the network, PRIVATE_KEY_PATH a file with the key of the owner
set -euo pipefail

echo "Deploying __NAME__ to Arbitrum Stylus..."

# Build the contract, and ask the network whether it would take it
cargo stylus check --endpoint="$RPC_URL"

# Deploy and activate it
cargo stylus deploy --endpoint="$RPC_URL" --private-key-path="$PRIVATE_KEY_PATH"

echo "Contract deployed to Arbitrum Stylus!"
"#;

const NEAR: &str = r#"# NEAR Protocol deployment script
# Deploys the package __NAME__ to the account $NEAR_ACCOUNT, whose key is in the keychain
set -euo pipefail

OWNER="${OWNER:-$NEAR_ACCOUNT}"

echo "Deploying __NAME__ to $NEAR_ACCOUNT (__NETWORK__)..."

# Build the contract, deploy it and call new() in the same transaction: nobody else can
# make themselves the owner
cargo near deploy build-non-reproducible-wasm "$NEAR_ACCOUNT" \
  with-init-call new json-args "{\"owner\": \"$OWNER\"}" \
  prepaid-gas '30.0 Tgas' attached-deposit '0 NEAR' \
  network-config __NETWORK__ sign-with-keychain send

echo "Contract deployed to NEAR!"
"#;

fn script(template: &str, contract: &GeneratedContract, network: &str) -> ChainResult<String> {
    let name = &contract.name;
    let plain = name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
    if !plain {
        return Err(ChainError::GenerationError(format!(
            "'{}' is no name for a file in a script",
            comment(name)
        )));
    }
    Ok(format!("{HEAD}{template}")
        .replace("__NAME__", name)
        .replace("__NETWORK__", network))
}

/// The network of `config`, which must be one of `known`.
fn network<'a>(config: &DeploymentConfig, chain: &str, known: &[&'a str]) -> ChainResult<&'a str> {
    let asked = config.network.to_lowercase();
    known.iter().find(|n| **n == asked).copied().ok_or_else(|| {
        ChainError::GenerationError(format!(
            "'{}' is not a network of {chain} ({})",
            comment(&config.network),
            known.join(", ")
        ))
    })
}

impl ContractGenerator {
    /// A script that builds a FunC contract. It does not deploy it, and says
    /// what is left to do; `config` changes nothing.
    ///
    /// # Errors
    ///
    /// An error for a contract whose name is no file name.
    pub fn generate_ton_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        script(TON, contract, "")
    }

    /// A script that deploys a Teal application with `goal`. The network is
    /// that of the node which `goal` uses; `config` changes nothing.
    ///
    /// # Errors
    ///
    /// An error for a contract whose name is no file name.
    pub fn generate_teal_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        script(TEAL, contract, "")
    }

    /// A script that deploys a Clarity contract with Clarinet to the network
    /// of `config`.
    ///
    /// # Errors
    ///
    /// An error for a network other than `mainnet`, `testnet` and `devnet`, and
    /// for a contract whose name is no file name.
    pub fn generate_clarity_deployment(
        &self,
        contract: &GeneratedContract,
        config: &DeploymentConfig,
    ) -> ChainResult<String> {
        let network = network(config, "Stacks", &["mainnet", "testnet", "devnet"])?;
        script(CLARITY, contract, network)
    }

    /// A script that writes a verifier contract for a Noir circuit, with
    /// `nargo` and `bb`. `config` changes nothing.
    ///
    /// # Errors
    ///
    /// An error for a circuit whose name is no file name.
    pub fn generate_noir_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        script(NOIR, contract, "")
    }

    /// A script that writes a Groth16 verifier contract for a Circom circuit,
    /// with `snarkjs`. The secrets of the setup are random, but all of one
    /// machine: the script says what real use needs. `config` changes nothing.
    ///
    /// # Errors
    ///
    /// An error for a circuit whose name is no file name.
    pub fn generate_circom_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        script(CIRCOM, contract, "")
    }

    /// A script that deploys a Stylus contract. The network is that of the
    /// variable `RPC_URL`; `config` changes nothing.
    ///
    /// # Errors
    ///
    /// An error for a contract whose name is no file name.
    pub fn generate_arbitrum_stylus_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        script(STYLUS, contract, "")
    }

    /// A script that builds a NEAR contract, deploys it to the network of
    /// `config` and initializes it, with `cargo near`.
    ///
    /// # Errors
    ///
    /// An error for a network other than `mainnet` and `testnet`, and for a
    /// contract whose name is no file name.
    pub fn generate_near_deployment(
        &self,
        contract: &GeneratedContract,
        config: &DeploymentConfig,
    ) -> ChainResult<String> {
        script(
            NEAR,
            contract,
            network(config, "NEAR", &["mainnet", "testnet"])?,
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::types_19::TargetPlatform;

    const SCRIPTED: [TargetPlatform; 9] = [
        TargetPlatform::Ton,
        TargetPlatform::Teal,
        TargetPlatform::Clarity,
        TargetPlatform::Noir,
        TargetPlatform::Circom,
        TargetPlatform::ArbitrumStylus,
        TargetPlatform::Near,
        TargetPlatform::Sway,
        TargetPlatform::Leo,
    ];

    fn written(platform: TargetPlatform, name: &str, network: &str) -> ChainResult<String> {
        ContractGenerator::new(platform).generate_deployment_script(
            &GeneratedContract {
                name: name.to_string(),
                source: String::new(),
                platform,
                abi: None,
                deployment_script: None,
            },
            &DeploymentConfig {
                network: network.to_string(),
                gas_limit: None,
                gas_price: None,
            },
        )
    }

    /// `(file, script)`: what is reviewed.
    pub(crate) fn samples() -> Vec<(String, String)> {
        SCRIPTED
            .into_iter()
            .map(|platform| {
                let text = written(platform, "aid", "testnet").unwrap();
                (format!("deploy_{platform:?}.sh.txt"), text)
            })
            .collect()
    }

    #[test]
    fn scripts_stop_at_a_failure() {
        for platform in SCRIPTED {
            let text = written(platform, "aid", "testnet").unwrap();
            assert!(text.starts_with("#!/bin/bash\n"), "{platform:?}");
            assert!(text.contains("set -euo pipefail\n"), "{platform:?}: {text}");
            assert!(!text.contains("__N"), "{platform:?}: {text}");
            assert!(
                written(platform, "aid; true", "testnet").is_err(),
                "{platform:?}"
            );
        }
    }

    #[test]
    fn scripts_deploy_to_the_network_that_was_asked_for() {
        let near = written(TargetPlatform::Near, "aid", "mainnet").unwrap();
        assert!(near.contains("network-config mainnet "), "{near}");
        let clarity = written(TargetPlatform::Clarity, "aid", "Mainnet").unwrap();
        assert!(clarity.contains("clarinet deployments apply --mainnet\n"));
        for platform in [TargetPlatform::Near, TargetPlatform::Clarity] {
            assert!(written(platform, "aid", "sepolia").is_err());
        }
    }

    #[test]
    fn a_setup_has_secrets_and_a_verifier_has_a_tool() {
        let circom = written(TargetPlatform::Circom, "aid", "any").unwrap();
        // Both phases have a contribution, and what is exported is the last.
        assert_eq!(circom.matches("-e=\"$(openssl rand -hex 64)\"").count(), 2);
        assert!(circom.contains("export solidityverifier aid.zkey"));
        let noir = written(TargetPlatform::Noir, "aid", "any").unwrap();
        assert!(noir.contains("bb write_solidity_verifier") && !noir.contains("codegen"));
        // The program that lets accounts leave is written, not presupposed.
        let teal = written(TargetPlatform::Teal, "aid", "any").unwrap();
        assert!(teal.contains("> aid.clear.teal\n"));
    }
}
