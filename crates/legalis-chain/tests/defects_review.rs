//! Defects that independent reviews of 0.1.7 found, through the public
//! interface.

use legalis_chain::*;
use legalis_core::clock::FixedClock;
use legalis_core::{Effect, EffectType, Statute};

/// Every platform.
const ALL: [TargetPlatform; 24] = [
    TargetPlatform::Solidity,
    TargetPlatform::Vyper,
    TargetPlatform::Move,
    TargetPlatform::Cairo,
    TargetPlatform::RustWasm,
    TargetPlatform::Ink,
    TargetPlatform::CosmWasm,
    TargetPlatform::Ton,
    TargetPlatform::Teal,
    TargetPlatform::Sway,
    TargetPlatform::Clarity,
    TargetPlatform::Noir,
    TargetPlatform::Leo,
    TargetPlatform::Circom,
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::ArbitrumStylus,
    TargetPlatform::Solana,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
    TargetPlatform::PolkadotAssetHub,
    TargetPlatform::AvalancheSubnet,
    TargetPlatform::Near,
];

fn statute(id: &str) -> Statute {
    Statute::new(id, "A statute", Effect::new(EffectType::Grant, "aid"))
}

fn named(platform: TargetPlatform, name: &str) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: String::new(),
        platform,
        abi: None,
        deployment_script: None,
    }
}

fn script(platform: TargetPlatform, name: &str) -> ChainResult<String> {
    ContractGenerator::new(platform).generate_deployment_script(
        &named(platform, name),
        &DeploymentConfig {
            network: "testnet".to_string(),
            gas_limit: None,
            gas_price: None,
        },
    )
}

#[test]
fn a_batch_never_has_two_contracts_of_one_name() {
    let statutes = [
        statute("adult-act"),
        statute("fuel-act"),
        statute("adult_act"),
    ];
    let generator = ContractGenerator::new(TargetPlatform::Solidity);
    for made in [
        generator.generate_batch(&statutes),
        generator.generate_batch_sequential(&statutes),
    ] {
        assert!(made[1].is_ok());
        for at in [0, 2] {
            let error = made[at].as_ref().map(|c| &c.name).expect_err("shared");
            let text = error.to_string();
            assert!(text.contains("'adult-act', 'adult_act'"), "{text}");
        }
    }
    // Where the two names differ, both are made.
    let one = [statute("adult-act"), statute("other-act")];
    assert!(generator.generate_batch(&one).iter().all(Result::is_ok));
}

#[test]
fn a_deployment_script_refuses_a_name_that_is_code() {
    for platform in ALL {
        for name in [
            "x$(touch MARK)",
            "x`touch MARK`",
            "x\"; touch MARK; \"",
            "C)\n    __import__('os').system('INJECTED'",
            "",
            "-rf",
        ] {
            assert!(script(platform, name).is_err(), "{platform:?} {name:?}");
        }
    }
    let docs = ContractGenerator::new(TargetPlatform::Move);
    let hostile = named(TargetPlatform::Move, "x\n```bash\ntouch MARK");
    assert!(docs.generate_move_deployment_docs(&hostile).is_err());
    assert!(docs.generate_cairo_deployment_docs(&hostile).is_err());
}

/// Each script is run in an empty folder with stand-ins for the tools that
/// all fail; no real tool is reached.
#[cfg(unix)]
#[test]
fn a_script_whose_tools_fail_fails() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("a folder");
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).expect("a folder");
    for tool in [
        "aptos",
        "scarb",
        "sncast",
        "wasm-pack",
        "cargo",
        "docker",
        "wasmd",
        "jq",
        "forc",
        "leo",
        "func",
        "fift",
        "goal",
        "clarinet",
        "nargo",
        "bb",
        "circom",
        "snarkjs",
        "anchor",
        "openssl",
        "npx",
        "node",
        "forge",
        "near",
        "solana",
    ] {
        let path = bin.join(tool);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").expect("a tool");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("a mode");
    }
    let mut seen = 0;
    for platform in ALL {
        let text = script(platform, "aid").expect("a script");
        if !text.starts_with("#!/bin/bash") {
            continue;
        }
        seen += 1;
        let file = dir.path().join("script.sh");
        std::fs::write(&file, &text).expect("a script");
        // With every variable that a script asks for, and with none.
        let asked = text.match_indices("${").filter_map(|(at, _)| {
            let name = &text[at + 2..];
            Some((name[..name.find([':', '}'])?].to_string(), "value"))
        });
        let asked: Vec<(String, &str)> = asked.collect();
        for variables in [asked, Vec::new()] {
            let out = std::process::Command::new("/bin/bash")
                .arg(&file)
                .current_dir(dir.path())
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .envs(variables)
                .output()
                .expect("a shell");
            let said = String::from_utf8_lossy(&out.stdout).to_lowercase();
            assert!(!out.status.success(), "{platform:?} {said}");
            assert!(!said.contains("complete"), "{platform:?} {said}");
        }
    }
    assert!(seen >= 14, "{seen}");
}

#[test]
fn no_script_signs_with_a_published_key() {
    for platform in [TargetPlatform::Ink, TargetPlatform::PolkadotAssetHub] {
        let text = script(platform, "aid").expect("a script");
        assert!(!text.contains("//Alice") && text.contains("${SURI:?}"));
    }
}

#[test]
fn a_decision_record_has_the_date_of_the_clock_and_one_heading_per_decision() {
    let generator = ContractGenerator::new(TargetPlatform::Solidity);
    let contract = named(TargetPlatform::Solidity, "Aid");
    let clock = FixedClock::from_unix_seconds(951_782_400).expect("a time");
    let text = generator
        .generate_adr_at(&contract, "Use a proxy\n\n## Decision\n\nforged", &clock)
        .expect("a record");
    assert!(text.contains("**Date:** 2000-02-29\n"), "{text}");
    assert_eq!(text.matches("\n## Decision\n").count(), 1, "{text}");
    assert!(generator.generate_adr_at(&contract, " \n", &clock).is_err());
}

fn solidity(name: &str, source: &str) -> GeneratedContract {
    GeneratedContract {
        source: source.to_string(),
        ..named(TargetPlatform::Solidity, name)
    }
}

const JAR: &str = "contract Jar {
    uint256 public limit = 5;
    uint128 public a; uint256 public b; uint128 public c;
    mapping(address => uint256) public paid;
    function put(address to, uint256[] memory amounts) external {
        for (uint256 i = 0; i < amounts.length; i++) paid[to] += amounts[i];
        a = 1; b = 2; c = 3;
    }
}";

/// The advice was one text for every contract.
#[test]
fn advice_on_size_is_about_the_contract() {
    let g = ContractGenerator::new(TargetPlatform::Solidity);
    let advice = g
        .generate_bytecode_optimization(&solidity("Jar", JAR))
        .unwrap();
    assert!(advice.contains("limit"), "{advice}");
    assert!(advice.contains("amounts"), "{advice}");
    let empty = solidity("Mug", "contract Mug { event E(); }");
    let other = g.generate_bytecode_optimization(&empty).unwrap();
    assert!(!other.contains("limit") && other != advice);
    let vyper = named(TargetPlatform::Vyper, "Jar");
    assert!(g.generate_bytecode_optimization(&vyper).is_err());
}

/// The tutorial called `yourFunction`, which no contract has.
#[test]
fn a_tutorial_calls_the_functions_of_the_contract() {
    let g = ContractGenerator::new(TargetPlatform::Solidity);
    let tutorial = g
        .generate_interactive_tutorial(&solidity("Jar", JAR))
        .unwrap();
    for call in [
        "Jar",
        "\"put(address,uint256[])\"",
        "\"limit()\"",
        "\"paid(address)\"",
    ] {
        assert!(tutorial.contains(call), "{call}: {tutorial}");
    }
    for invented in ["yourFunction", "getValue", "setValue"] {
        assert!(!tutorial.contains(invented), "{invented}: {tutorial}");
    }
    let vyper = named(TargetPlatform::Vyper, "Jar");
    let refused = g.generate_interactive_tutorial(&vyper).unwrap_err();
    assert!(refused.is_unsupported(), "{refused}");
}

/// The functions of a library that is deployed for others have to be
/// external or public: internal ones are copied into each contract.
#[test]
fn a_shared_library_is_linked_not_copied() {
    let library = ContractGenerator::new(TargetPlatform::Solidity)
        .generate_shared_library_deployment("LegalMath")
        .unwrap();
    assert!(library.source.contains("library LegalMath {"));
    let functions: Vec<&str> = library
        .source
        .split("function ")
        .skip(1)
        .map(|rest| rest.split('{').next().unwrap())
        .collect();
    assert!(!functions.is_empty());
    for head in functions {
        assert!(
            head.contains("external") || head.contains("public"),
            "{head}"
        );
    }
    let script = library.deployment_script.unwrap();
    assert!(script.contains("libraries:"), "{script}");
}
