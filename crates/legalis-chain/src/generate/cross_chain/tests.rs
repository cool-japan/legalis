//! The generated contracts were compiled with solc and run in Foundry with
//! bridges that take nothing, take less, call back and fail, and the scripts
//! in Node.js against several local nodes. What is checked here is that the
//! interfaces stay those of the published sources, and what is refused.

use serde_json::Value;

use crate::solidity::ast::Mutability;
use crate::solidity::interface::interface;
use crate::solidity::scope::{Sources, Type};
use crate::*;

/// Selectors, results and mutability that solc gives for the published
/// sources: LayerZero oft-evm 4.0.1 and lz-evm-protocol-v2 3.0.168, Axelar
/// axelar-gmp-sdk-solidity 6.2.0, the Token Bridge of Wormhole, Chainlink
/// contracts-ccip 2.0.0 and Hyperlane core 12.4.0.
const PUBLISHED: &str = include_str!("../../../tests/fixtures/bridge_selectors.json");

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn contract(name: &str, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

/// Compares the functions of a type in `source` with the published ones:
/// all of them, or only those when the type has more.
fn as_published(source: &GeneratedContract, name: &str, key: &str, only: bool) {
    let published: Value = serde_json::from_str(PUBLISHED).unwrap();
    let expected = published[key].as_object().unwrap();
    let sources = Sources::read([source], "a test").unwrap();
    let found = interface(&sources, sources.find(0, name).unwrap()).unwrap();
    let mut compared = 0;
    for entry in &found.entries {
        let Some(of) = expected.get(&entry.signature) else {
            assert!(!only, "{name}: {}", entry.signature);
            continue;
        };
        compared += 1;
        assert_eq!(
            of["selector"],
            format!("0x{:08x}", u32::from_be_bytes(entry.selector)),
            "{}",
            entry.signature
        );
        let returns: Vec<String> = entry
            .returns
            .iter()
            .map(|r| Type::abi(r).unwrap())
            .collect();
        assert_eq!(of["returns"], returns.join(","), "{}", entry.signature);
        let mutability = match entry.mutability {
            Mutability::View => "view",
            // An implementation may promise more than its interface.
            Mutability::Pure if !only => "view",
            Mutability::Payable => "payable",
            Mutability::Pure => "pure",
            Mutability::Nonpayable => "nonpayable",
        };
        assert_eq!(of["mutability"], mutability, "{}", entry.signature);
    }
    assert_eq!(compared, expected.len(), "{name}");
}

#[test]
fn bridges_are_called_by_their_published_interfaces() {
    for (bridge, name) in [
        ("LayerZero", "IOFT"),
        ("Wormhole", "IWormholeTokenBridge"),
        ("CCIP", "ICcipRouter"),
        ("Hyperlane", "IWarpRoute"),
    ] {
        let adapter = solidity().generate_bridge_adapter(bridge).unwrap();
        assert_eq!(adapter.name, format!("{bridge}BridgeAdapter"));
        as_published(&adapter, name, &bridge.to_lowercase(), true);
    }
}

/// The contract for LayerZero called version 1 and could receive nothing;
/// that for Axelar never paid for the gas, so that no call was delivered.
#[test]
fn messengers_speak_and_listen_by_the_published_interfaces() {
    let layerzero = solidity().generate_layerzero_integration("A").unwrap();
    assert_eq!(layerzero.name, "ALayerZero");
    as_published(&layerzero, "ILayerZeroEndpoint", "layerzero_endpoint", true);
    as_published(&layerzero, "ALayerZero", "layerzero_receiver", false);
    let axelar = solidity().generate_axelar_integration("A").unwrap();
    as_published(&axelar, "IAxelarGateway", "axelar_gateway", true);
    as_published(&axelar, "IAxelarGasService", "axelar_gas_service", true);
    as_published(&axelar, "AAxelar", "axelar_executable", false);
    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    for result in [
        vyper.generate_layerzero_integration("A"),
        vyper.generate_axelar_integration("A"),
    ] {
        assert!(result.unwrap_err().is_unsupported());
    }
}

#[test]
fn bridges_without_an_adapter_are_unsupported() {
    for bridge in ["Axelar", "PigeonPost"] {
        let error = solidity().generate_bridge_adapter(bridge).unwrap_err();
        assert!(error.to_string().contains(bridge) || error.to_string().contains("pigeonpost"));
    }
    assert!(solidity().generate_bridge_adapter("LayerZero {").is_err());
    let lower = solidity().generate_bridge_adapter("ccip").unwrap();
    assert!(
        lower
            .source
            .contains("contract ccipBridgeAdapter is TokenBridgeAdapter")
    );
    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    assert!(vyper.generate_bridge_adapter("Wormhole").is_err());
    assert!(vyper.generate_cross_chain_message_passing("A").is_err());
}

#[test]
fn a_comparison_of_states_reads_what_can_be_read() {
    let source = "contract Fund {
        struct Rate { uint256 value; string unit; }
        uint256 public total; uint256 internal hidden; address[] public members;
        mapping(address => uint256) public shares; Rate public rate;
        function names() external pure returns (string memory, uint8) { return (\"\", 1); }
        function change() external {}
        function DOMAIN_SEPARATOR() external view returns (bytes32) { return 0; }
    }";
    let script = solidity()
        .generate_cross_chain_state_verification(&contract("Fund", source))
        .unwrap();
    let start = script.find("const FUNCTIONS = [").unwrap();
    let list = &script[start..start + script[start..].find("];").unwrap()];
    let functions: Vec<&str> = list.lines().skip(1).map(str::trim).collect();
    assert_eq!(
        functions,
        [
            "\"function names() view returns (string, uint8)\",",
            "\"function total() view returns (uint256)\",",
            "\"function rate() view returns (uint256, string)\",",
        ]
    );
    assert!(script.contains("// - needs arguments: shares(address)\n"));
    assert!(script.contains("// - needs arguments: members(uint256)\n"));
    assert!(!script.contains("__"), "a placeholder is left");

    let none = contract("Empty", "contract Empty { function change() external {} }");
    assert!(
        solidity()
            .generate_cross_chain_state_verification(&none)
            .is_err()
    );
}

#[test]
fn a_script_deploys_only_solidity() {
    let mut other = contract("Fund", "contract Fund {}");
    let script = solidity()
        .generate_multi_chain_deployment_orchestration(&other)
        .unwrap();
    assert!(script.contains("const CONTRACT = \"Fund\";"));
    other.platform = TargetPlatform::Vyper;
    assert!(
        solidity()
            .generate_multi_chain_deployment_orchestration(&other)
            .is_err()
    );
}

#[test]
fn the_messages_of_hyperlane_and_ccip_match_the_routers() {
    let hyperlane = solidity().generate_hyperlane_integration("Case").unwrap();
    let ccip = solidity().generate_chainlink_ccip("Case").unwrap();
    // IMailbox.dispatch and IRouterClient.ccipSend of the published sources.
    for (contract, name, signature, selector) in [
        (
            &hyperlane,
            "IMailbox",
            "dispatch(uint32,bytes32,bytes)",
            0xfa31_de01_u32,
        ),
        (
            &ccip,
            "IRouterClient",
            "ccipSend(uint64,(bytes,bytes,(address,uint256)[],address,bytes))",
            0x96f4_e9f9,
        ),
    ] {
        let sources = Sources::read([contract], "a test").unwrap();
        let found = interface(&sources, sources.find(0, name).unwrap()).unwrap();
        assert_eq!(found.entries[0].signature, signature);
        assert_eq!(u32::from_be_bytes(found.entries[0].selector), selector);
        assert!(matches!(found.entries[0].mutability, Mutability::Payable));
        assert!(contract.source.contains("{value: msg.value}("), "{name}");
    }
}
