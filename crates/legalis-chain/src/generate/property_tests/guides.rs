//! Configurations for tools that run or judge the generated tests.

use super::echidna;
use super::subject::Subject;
use crate::functions::ChainResult;
use crate::solidity::ast::Mutability;
use crate::types_19::ChainError;

/// The mutation operators of Gambit 1 that are enabled.
const OPERATORS: [&str; 8] = [
    "binary-op-mutation",
    "unary-operator-mutation",
    "require-mutation",
    "assignment-mutation",
    "delete-expression-mutation",
    "if-cond-mutation",
    "swap-arguments-operator-mutation",
    "elim-delegate-mutation",
];

/// A configuration for Gambit, and how to count what the tests find.
pub(super) fn mutation(subject: &Subject) -> ChainResult<String> {
    let mut functions: Vec<&str> = subject
        .entries
        .iter()
        .filter(|e| {
            e.function.is_some()
                && (e.name == "checkEligibility"
                    || !matches!(e.mutability, Mutability::View | Mutability::Pure))
        })
        .map(|e| e.name.as_str())
        .collect();
    functions.dedup();
    if functions.is_empty() {
        return Err(ChainError::GenerationError(format!(
            "{} has no function that a mutation could change",
            subject.name
        )));
    }
    let quoted = |all: &[&str]| {
        all.iter()
            .map(|one| format!("    \"{one}\""))
            .collect::<Vec<_>>()
            .join(",\n")
    };
    let (name, file) = (&subject.name, &subject.file);
    Ok(format!(
        r#"# Mutation Testing of {name}

Gambit (https://github.com/Certora/gambit) writes copies of the contract with one
change each. Tests that are worth something fail on most of them.

## Configuration

`gambit_conf.json`, beside `foundry.toml`:

```json
{{
  "filename": "src/{file}.sol",
  "contract": "{name}",
  "functions": [
{functions}
  ],
  "mutations": [
{operators}
  ]
}}
```

The option `solc_remappings` takes the remappings of the project, if the contract has
imports.

## Tests

Write the result of `generate_property_tests` to `test/{file}.t.sol`, with the statute in its
options, and check that it passes on the contract itself:

```bash
forge test --match-contract {name}
```

## Running

Gambit is installed from its repository with `cargo install --path .`

```bash
gambit mutate --json gambit_conf.json
cp src/{file}.sol {file}.sol.original
survived=0
total=0
for mutant in gambit_out/mutants/*/; do
  total=$((total + 1))
  cp "$mutant/src/{file}.sol" src/{file}.sol
  if forge test --match-contract {name} > /dev/null 2>&1; then
    survived=$((survived + 1))
    echo "not noticed: $mutant"
  fi
done
mv {file}.sol.original src/{file}.sol
echo "$survived of $total mutants were not noticed"
```

A mutant that does not compile counts as noticed, because `forge test` fails on it. Look at
each one that was not noticed (`gambit summary --mids <number>`): it behaves like the
original, or a test is missing.
"#,
        functions = quoted(&functions),
        operators = quoted(&OPERATORS),
    ))
}

/// The properties for Echidna with configurations that keep what covers new
/// code, for Echidna and Medusa.
pub(super) fn coverage(subject: &Subject) -> ChainResult<String> {
    let test = echidna::render(subject)?;
    let (name, file) = (&subject.name, &subject.file);
    Ok(format!(
        r#"# Coverage-Guided Fuzzing of {name}

Both tools change the calls that reached new code and keep them in a corpus. They need
crytic-compile, and OpenZeppelin where the contract imports it.

## Properties

`echidna/{file}.sol`:

```solidity
{test}```

## Echidna

`echidna.yaml`:

```yaml
testMode: property
testLimit: 500000
seqLen: 100
shrinkLimit: 5000
coverage: true
corpusDir: "corpus"
coverageFormats: ["txt", "html", "lcov"]
```

```bash
echidna . --contract {name}Echidna --config echidna.yaml
```

## Medusa

`medusa.json`; what is not named has its default:

```json
{{
  "fuzzing": {{
    "testLimit": 1000000,
    "callSequenceLength": 100,
    "corpusDirectory": "medusa-corpus",
    "coverageEnabled": true,
    "targetContracts": ["{name}Echidna"],
    "testing": {{
      "assertionTesting": {{ "enabled": false }},
      "propertyTesting": {{ "enabled": true, "testPrefixes": ["echidna_"] }},
      "optimizationTesting": {{ "enabled": false }}
    }}
  }},
  "compilation": {{
    "platform": "crytic-compile",
    "platformConfig": {{ "target": "." }}
  }}
}}
```

```bash
medusa fuzz --config medusa.json
```

## Reading the Report

The corpus directory has a coverage report. A line of `{name}` that no call reached was not
tested: a property that holds says nothing about it.
"#
    ))
}
