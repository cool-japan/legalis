//! What the configurations of these contracts mean. The contracts were
//! compiled and their ABIs compared; their behaviour was tested with Foundry.

use super::*;
use crate::types::ProxyPattern;

const SOMEBODY: &str = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
const ANOTHER: &str = "0xfB6916095ca1df60bB79Ce92cE3Ea74c37c5d359";

fn g(platform: TargetPlatform) -> ContractGenerator {
    ContractGenerator::new(platform)
}

fn solidity() -> ContractGenerator {
    g(TargetPlatform::Solidity)
}

/// A token with all parts that its standard has, or with as few as possible.
fn token(standard: TokenStandard, full: bool, text: &str) -> TokenConfig {
    let fungible = standard == TokenStandard::Erc20;
    TokenConfig {
        name: "Sample".to_string(),
        symbol: format!("{text}SMP"),
        initial_supply: full.then_some(1000).or(fungible.then_some(1)),
        standard,
        pausable: full,
        burnable: full,
        mintable: full || !fungible,
        snapshot: full && fungible,
        base_uri: (full && !fungible).then(|| format!("{text}https://example.org/")),
    }
}

/// The contracts with their file names. Every free text of the configurations
/// begins with `text`.
pub(crate) fn contracts(text: &str) -> Vec<(String, GeneratedContract)> {
    let mut all = Vec::new();
    for (n, full) in [("full", true), ("plain", false)] {
        for (standard, s) in [
            (TokenStandard::Erc20, "erc20"),
            (TokenStandard::Erc721, "erc721"),
            (TokenStandard::Erc1155, "erc1155"),
        ] {
            let contract = solidity().generate_token(&token(standard, full, text));
            all.push((format!("token_{s}_{n}.sol.txt"), contract));
        }
        let vyper = TokenConfig {
            snapshot: false,
            ..token(TokenStandard::Erc20, full, text)
        };
        let contract = g(TargetPlatform::Vyper).generate_token(&vyper);
        all.push((format!("token_erc20_{n}.vy.txt"), contract));
        let address = if full { SOMEBODY } else { NOBODY }.to_string();
        let two = || vec![SOMEBODY.to_string(), ANOTHER.to_string()];
        let some = || if full { two() } else { Vec::new() };
        let dao = DaoConfig {
            name: "Sample".to_string(),
            governance_token: address.clone(),
            ..DaoConfig::default()
        };
        all.push((format!("dao_{n}.sol.txt"), solidity().generate_dao(&dao)));
        let bridge = BridgeConfig {
            name: "Sample".to_string(),
            supported_tokens: some(),
            ..BridgeConfig::default()
        };
        let contract = solidity().generate_bridge(&bridge);
        all.push((format!("token_bridge_{n}.sol.txt"), contract));
        let treasury = TreasuryConfig {
            name: "Sample".to_string(),
            authorized_spenders: some(),
            ..TreasuryConfig::default()
        };
        let contract = solidity().generate_treasury(&treasury);
        all.push((format!("fund_{n}.sol.txt"), contract));
        let vesting = VestingConfig {
            name: "Sample".to_string(),
            beneficiary: address,
            start: if full { 1_700_000_000 } else { 0 },
            revocable: full,
            ..VestingConfig::default()
        };
        let contract = solidity().generate_vesting(&vesting);
        all.push((format!("vesting_{n}.sol.txt"), contract));
    }
    all.into_iter()
        .map(|(file, contract)| {
            let contract = contract.unwrap_or_else(|e| panic!("{file}: {e}"));
            (file, contract)
        })
        .collect()
}

#[test]
fn a_token_that_cannot_exist_is_refused() {
    let nothing = TokenConfig {
        initial_supply: None,
        ..TokenConfig::default()
    };
    for platform in [TargetPlatform::Solidity, TargetPlatform::Vyper] {
        assert!(g(platform).generate_token(&nothing).is_err());
        let minted = TokenConfig {
            mintable: true,
            ..nothing.clone()
        };
        assert!(g(platform).generate_token(&minted).is_ok());
        let addressed = TokenConfig {
            base_uri: Some("https://example.org/".to_string()),
            ..TokenConfig::default()
        };
        assert!(g(platform).generate_token(&addressed).is_err());
    }
    for standard in [TokenStandard::Erc721, TokenStandard::Erc1155] {
        let mut config = token(standard, true, "");
        config.snapshot = true;
        assert!(solidity().generate_token(&config).is_err());
        config.snapshot = false;
        config.mintable = false;
        assert!(solidity().generate_token(&config).is_err());
    }
}

/// What Vyper does not have is unsupported, and not left out.
#[test]
fn a_vyper_token_has_what_was_asked_for_or_is_refused() {
    let vyper = g(TargetPlatform::Vyper);
    let snapshots = token(TokenStandard::Erc20, true, "");
    assert!(
        vyper
            .generate_token(&snapshots)
            .unwrap_err()
            .is_unsupported()
    );
    let collection = token(TokenStandard::Erc721, false, "");
    assert!(
        vyper
            .generate_token(&collection)
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
fn other_platforms_have_none_of_these() {
    let other = g(TargetPlatform::Move);
    for result in [
        other.generate_token(&TokenConfig::default()),
        other.generate_dao(&DaoConfig::default()),
        other.generate_bridge(&BridgeConfig::default()),
        other.generate_treasury(&TreasuryConfig::default()),
        other.generate_vesting(&VestingConfig::default()),
        solidity().generate_vyper_token(&TokenConfig::default()),
    ] {
        assert!(result.unwrap_err().is_unsupported());
    }
}

#[test]
fn an_address_is_given_once_and_is_somebody() {
    for list in [vec![SOMEBODY, SOMEBODY], vec![NOBODY]] {
        let list: Vec<String> = list.into_iter().map(str::to_string).collect();
        let bridge = BridgeConfig {
            supported_tokens: list.clone(),
            ..BridgeConfig::default()
        };
        assert!(solidity().generate_bridge(&bridge).is_err());
        let treasury = TreasuryConfig {
            authorized_spenders: list,
            ..TreasuryConfig::default()
        };
        assert!(solidity().generate_treasury(&treasury).is_err());
    }
}

#[test]
fn a_dao_votes_for_a_time_that_the_governor_can_hold() {
    for voting_period in [0, u64::from(u32::MAX) + 1] {
        let config = DaoConfig {
            voting_period,
            ..DaoConfig::default()
        };
        assert!(solidity().generate_dao(&config).is_err());
    }
}

/// The deployment asks for the arguments that the configuration left open.
#[test]
fn a_deployment_names_the_arguments_of_the_constructor() {
    let all = contracts("");
    let script = |file: &str| {
        let (_, contract) = all.iter().find(|(name, _)| name == file).unwrap();
        contract.deployment_script.clone().unwrap()
    };
    assert!(script("vesting_plain.sol.txt").contains("\"address holder\""));
    assert!(!script("vesting_full.sol.txt").contains("CONSTRUCTOR_ARGUMENTS"));
    assert!(script("dao_plain.sol.txt").contains("\"address votingToken\""));
    assert!(script("token_bridge_full.sol.txt").contains("\"address[2] destinationTokens\""));
}

/// The plugin returns the contract at the old address, which has code whether
/// or not the upgrade went through: only its transaction tells.
#[test]
fn an_upgrade_script_waits_for_the_upgrade() {
    let contract = solidity()
        .generate_vesting(&VestingConfig::default())
        .unwrap();
    for pattern in [
        ProxyPattern::Transparent,
        ProxyPattern::Uups,
        ProxyPattern::Beacon,
    ] {
        let script = solidity()
            .generate_upgrade_script(&contract, pattern)
            .unwrap();
        let missing = script.find("if (!deployTransaction)");
        let waited = script.find("await deployTransaction.wait();");
        let done = script.find("Upgrade completed successfully");
        assert!(missing.is_some() && missing < waited && waited < done);
        assert!(!script.contains("waitForDeployment"));
    }
}

#[test]
fn an_upgrade_script_stops_without_an_address() {
    let contract = solidity()
        .generate_vesting(&VestingConfig::default())
        .unwrap();
    for (pattern, variable, call) in [
        (ProxyPattern::Transparent, "PROXY_ADDRESS", "transparent"),
        (ProxyPattern::Uups, "PROXY_ADDRESS", "uups"),
        (ProxyPattern::Beacon, "BEACON_ADDRESS", "upgradeBeacon("),
    ] {
        let script = solidity()
            .generate_upgrade_script(&contract, pattern)
            .unwrap();
        let check = script.find("if (!ethers.isAddress(address))").unwrap();
        assert!(check < script.find("getContractFactory").unwrap());
        assert!(script.contains(&format!("process.env.{variable}")));
        assert!(script.contains(call));
    }
    let evil = GeneratedContract {
        name: "A\"); evil(); (\"".to_string(),
        ..contract
    };
    assert!(
        solidity()
            .generate_upgrade_script(&evil, ProxyPattern::Uups)
            .is_err()
    );
}

/// The configuration compiles the source: a project without a compiler took
/// one that `^0.8.20` excludes.
#[test]
fn a_cross_chain_configuration_has_a_compiler_and_each_chain_once() {
    let contract = solidity()
        .generate_vesting(&VestingConfig::default())
        .unwrap();
    let config = |chains: &[&str]| solidity().generate_cross_chain_config(&contract, chains);
    let text = config(&["ethereum", "optimism"]).unwrap();
    assert!(text.contains("version: '0.8."));
    assert!(text.contains("process.env.PRIVATE_KEY ?"));
    assert!(text.contains("chainId: 10,"));
    for chains in [&[][..], &["ethereum", "ethereum"], &["Ethereum"]] {
        assert!(config(chains).is_err(), "{chains:?}");
    }
}
