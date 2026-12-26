use super::*;
use crate::{ContractGenerator, TargetPlatform};

fn contract(source: &str) -> GeneratedContract {
    GeneratedContract {
        name: "Case".to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

fn generator() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

/// A compiler whose contracts have the sizes given.
struct Fixed(Vec<CompiledSize>);

impl SolidityCompiler for Fixed {
    fn name(&self) -> &str {
        "fixed"
    }

    fn sizes(
        &self,
        _: &GeneratedContract,
        settings: &CompilerSettings,
    ) -> ChainResult<Vec<CompiledSize>> {
        if settings.via_ir {
            return Err(failed("stack too deep"));
        }
        Ok(self.0.clone())
    }
}

#[test]
fn the_limits_of_the_chain_are_exact() {
    let fits = |runtime, creation| CompiledSize::new("Case", runtime, creation).fits();
    assert!(fits(24_576, 49_152));
    assert!(!fits(24_577, 24_600));
    assert!(!fits(1000, 49_153));
    let report = generator()
        .generate_contract_size_report(
            &contract("contract Case {}"),
            &Fixed(vec![
                CompiledSize::new("Case", 24_577, 24_600),
                CompiledSize::new("Small", 24_576, 24_600),
                CompiledSize::new("ICase", 0, 0),
            ]),
        )
        .expect("a report");
    assert!(
        report.contains("| Case | 24577 | -1 | 24600 | **no** |"),
        "{report}"
    );
    assert!(
        report.contains("| Small | 24576 | 0 | 24600 | yes |"),
        "{report}"
    );
    assert!(!report.contains("ICase"), "{report}");
    assert!(
        report.contains("through Yul (`viaIR`) | failed: "),
        "{report}"
    );
}

#[test]
fn without_a_compiler_there_is_no_size() {
    let missing = SolcCommand::from_config(None).expect_err("no program");
    assert!(missing.is_not_configured());
    let folder = tempfile::tempdir().expect("a folder");
    let absent = SolcCommand::new(folder.path().join("solc"));
    let error = generator()
        .generate_contract_size_report(&contract("contract Case {}"), &absent)
        .expect_err("no such program");
    assert!(error.is_not_configured(), "{error}");
    let only_interface = Fixed(vec![CompiledSize::new("ICase", 0, 0)]);
    assert!(
        generator()
            .generate_contract_size_report(&contract("interface ICase {}"), &only_interface)
            .is_err()
    );
}

#[test]
fn answers_are_read_strictly() {
    let object = |runtime: &str| {
        format!(
            r#"{{"contracts":{{"contract.sol":{{"Case":{{"evm":{{"bytecode":{{"object":"6000"}},"deployedBytecode":{{"object":"{runtime}"}}}}}}}}}}}}"#
        )
    };
    let sizes = read_answer(object("600160").as_bytes()).expect("sizes");
    assert_eq!(sizes, [CompiledSize::new("Case", 3, 2)]);
    // An address of a library that is not linked yet takes 20 bytes.
    let placeholder = format!("73__${}$__50", "a".repeat(34));
    assert_eq!(
        read_answer(object(&placeholder).as_bytes()).expect("sizes")[0].runtime_bytes,
        22
    );
    for bad in [
        "",
        "{}",
        r#"{"contracts":{}}"#,
        r#"{"contracts":{"contract.sol":{}}}"#,
        r#"{"contracts":{"contract.sol":{"Case":{}}}}"#,
        &object("600"),
        // solc reports errors with a successful end.
        r#"{"errors":[{"severity":"error","formattedMessage":"ParserError: x"}],"contracts":{"contract.sol":{"Case":{"evm":{"bytecode":{"object":""},"deployedBytecode":{"object":""}}}}}}"#,
    ] {
        assert!(read_answer(bad.as_bytes()).is_err(), "{bad}");
    }
}

#[cfg(unix)]
mod programs {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn stub(folder: &Path, script: &str) -> SolcCommand {
        let path = folder.join("solc-stub");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("written");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("allowed");
        SolcCommand::new(path).with_timeout(Duration::from_secs(20))
    }

    #[test]
    fn solc_is_asked_in_its_own_format() {
        let folder = tempfile::tempdir().expect("a folder");
        let seen = folder.path().join("request.json");
        let arguments = folder.path().join("arguments");
        let solc = stub(
            folder.path(),
            &format!(
                "echo \"$@\" > '{}'\ncat > '{}'\necho '{}'",
                arguments.display(),
                seen.display(),
                r#"{"errors":[{"severity":"warning","message":"w"}],"contracts":{"contract.sol":{"Case":{"evm":{"bytecode":{"object":"60006000"},"deployedBytecode":{"object":"6000"}}}}}}"#
            ),
        )
        .with_base_path("base")
        .with_include_paths(vec![PathBuf::from("node_modules")])
        .with_remappings(vec!["@a/=b/".to_string()]);
        let settings = CompilerSettings::optimized(7).without_revert_texts();
        let sizes = solc
            .sizes(&contract("contract Case {}"), &settings)
            .expect("sizes");
        assert_eq!(sizes, [CompiledSize::new("Case", 2, 4)]);
        assert_eq!(
            std::fs::read_to_string(arguments)
                .expect("arguments")
                .trim(),
            "--standard-json --base-path base --include-path node_modules"
        );
        let request: Value =
            serde_json::from_slice(&std::fs::read(seen).expect("a request")).expect("JSON");
        assert_eq!(request["sources"][FILE]["content"], "contract Case {}");
        assert_eq!(
            request["settings"]["optimizer"],
            json!({"enabled": true, "runs": 7})
        );
        assert_eq!(request["settings"]["debug"]["revertStrings"], "strip");
        assert_eq!(request["settings"]["remappings"][0], "@a/=b/");
    }

    #[test]
    fn a_compiler_that_fails_is_an_error() {
        let folder = tempfile::tempdir().expect("a folder");
        for script in ["cat > /dev/null; exit 1", "cat > /dev/null; echo nonsense"] {
            let solc = stub(folder.path(), script);
            let error = solc
                .sizes(
                    &contract("contract Case {}"),
                    &CompilerSettings::unoptimized(),
                )
                .expect_err(script);
            assert!(!error.is_not_configured(), "{error}");
        }
    }
}

#[test]
fn gas_comes_from_the_compiler() {
    let answer = r#"{"contracts":{"contract.sol":{
        "Case":{"evm":{"gasEstimates":{"creation":{"codeDepositCost":"98200","executionCost":"147","totalCost":"98347"},
            "external":{"f(uint256)":"431","g(string)":"infinite","":"55"},"internal":{"h()":"9"}}}},
        "ICase":{"evm":{}}}}}"#;
    let gas = read_gas(answer.as_bytes()).expect("gas");
    assert_eq!(gas.len(), 1);
    assert_eq!(
        (gas[0].code_deposit, gas[0].construction),
        (Some(98_200), Some(147))
    );
    assert_eq!(gas[0].functions.len(), 3);
    assert!(gas[0].functions.contains(&("g(string)".to_string(), None)));
    assert!(read_gas(answer.replace("\"431\"", "\"many\"").as_bytes()).is_err());
    assert!(
        read_gas(
            answer
                .replace("\"codeDepositCost\":\"98200\",", "")
                .as_bytes()
        )
        .is_err()
    );

    struct Known(Vec<CompiledGas>);
    impl SolidityCompiler for Known {
        fn name(&self) -> &str {
            "known"
        }
        fn sizes(
            &self,
            _: &GeneratedContract,
            _: &CompilerSettings,
        ) -> ChainResult<Vec<CompiledSize>> {
            Ok(Vec::new())
        }
        fn gas(
            &self,
            _: &GeneratedContract,
            _: &CompilerSettings,
        ) -> ChainResult<Vec<CompiledGas>> {
            Ok(self.0.clone())
        }
    }
    let case = contract("contract Case {}");
    let report = generator()
        .generate_gas_report(&case, &Known(gas))
        .expect("a report");
    for row in [
        "| **Total** | 98347 |",
        "| `f(uint256)` | 431 |",
        "| `g(string)` | no bound |",
        "| `fallback or receive` | 55 |",
    ] {
        assert!(report.contains(row), "no {row}: {report}");
    }
    // A compiler that has no estimates says so; so does one without contracts.
    let none = generator().generate_gas_report(&case, &Fixed(Vec::new()));
    assert!(none.is_err_and(|e| e.is_unsupported()));
    assert!(
        generator()
            .generate_gas_report(&case, &Known(Vec::new()))
            .is_err()
    );
}
