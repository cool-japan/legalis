use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};

use super::*;
use crate::natural_language::Interpretation;

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

/// A model that answers with one statute, for the tests.
pub(crate) struct Fixed {
    pub(crate) name: String,
    pub(crate) statute: Statute,
    pub(crate) unexpressed: Vec<String>,
}

impl LanguageModel for Fixed {
    fn name(&self) -> &str {
        &self.name
    }

    fn interpret(&self, _: &Request<'_>) -> ChainResult<Interpretation> {
        Ok(Interpretation {
            statute: self.statute.clone(),
            unexpressed: self.unexpressed.clone(),
        })
    }
}

fn age(operator: ComparisonOp, value: u32) -> Condition {
    Condition::Age { operator, value }
}

/// A model for the text "Adults below 65 get a card", whose texts are `text`.
pub(crate) fn model(text: &str) -> Fixed {
    Fixed {
        name: text.to_string(),
        statute: Statute::new("card", text, Effect::new(EffectType::Grant, text))
            .with_precondition(age(ComparisonOp::GreaterOrEqual, 18))
            .with_exception(StatuteException::new(
                "elderly",
                text,
                age(ComparisonOp::GreaterOrEqual, 65),
            ))
            .with_jurisdiction("JP"),
        unexpressed: Vec::new(),
    }
}

const TEXT: &str = "Adults below 65 get a card.";

fn read(config: &NaturalLanguageContractConfig, model: &Fixed) -> ChainResult<GeneratedContract> {
    solidity().generate_natural_language_contract_with("Card", TEXT, config, Some(model))
}

#[test]
fn a_text_becomes_the_contract_of_its_statute() {
    let config = NaturalLanguageContractConfig::default();
    let source = read(&config, &model("reader")).unwrap().source;
    assert!(source.contains("contract Card {"), "{source}");
    assert!(source.contains("require(age >= 18"), "{source}");
    // The exception takes away what the condition gives.
    assert!(source.contains("age < 65") || source.contains("!(age >= 65)"));
    // cast keccak "Adults below 65 get a card."
    assert!(source.contains(&format!(
        "DESCRIPTION_HASH = 0x{};",
        hex(&crate::evm::keccak(TEXT.as_bytes()))
    )));
    assert!(source.contains("Read by the model reader."));
    assert!(!source.contains("executeIntent"));
}

#[test]
fn what_the_statute_does_not_say_is_an_error() {
    let config = NaturalLanguageContractConfig::default();
    let mut partial = model("reader");
    partial.unexpressed = vec!["the card costs 5 euros".to_string()];
    let error = read(&config, &partial).unwrap_err().to_string();
    assert!(error.contains("the card costs 5 euros"), "{error}");
    let mut judged = model("reader");
    judged.statute = judged.statute.with_discretion("the librarian decides");
    assert!(matches!(
        read(&config, &judged),
        Err(ChainError::DiscretionaryStatute(_))
    ));
    // A statute without a title is not valid.
    let mut untitled = model("reader");
    untitled.statute.title = String::new();
    let error = read(&config, &untitled).unwrap_err().to_string();
    assert!(error.contains("not valid"), "{error}");
    let lenient = NaturalLanguageContractConfig {
        legal_validation: false,
        ..config
    };
    assert!(read(&lenient, &untitled).is_ok());
}

#[test]
fn a_text_is_looked_at_before_the_model() {
    let config = NaturalLanguageContractConfig {
        max_input_length: 10,
        ..NaturalLanguageContractConfig::default()
    };
    let error = |name: &str, text: &str| {
        solidity()
            .generate_natural_language_contract(name, text, &config)
            .unwrap_err()
    };
    assert!(error("Card", "short").is_not_configured());
    assert!(error("Card", TEXT).to_string().contains("maximum length"));
    assert!(error("Card", " \n").to_string().contains("empty"));
    assert!(!error("no name", "short").is_not_configured());
}

#[test]
fn a_clause_contract_has_what_was_asked_for() {
    let source = |config: &LegalClauseOptimizationConfig| {
        solidity()
            .generate_legal_clause_optimization_contract("Clauses", config)
            .map(|contract| contract.source)
    };
    let all = LegalClauseOptimizationConfig::default();
    let text = source(&all).unwrap();
    // Liability, payment and dispute resolution: bits 0, 1 and 3.
    assert!(text.contains("CLAUSE_TYPES = 11;"), "{text}");
    for part in ["optimizeClause", "reviseClause", "recommendClause"] {
        assert!(text.contains(&format!("function {part}(")));
    }
    let none = LegalClauseOptimizationConfig {
        clause_types: vec![ClauseType::ForceMajeure, ClauseType::ForceMajeure],
        gas_optimization: false,
        readability_optimization: false,
        clause_recommendation: false,
        ..all.clone()
    };
    let text = source(&none).unwrap();
    assert!(text.contains("CLAUSE_TYPES = 16;"));
    for part in ["optimizeClause", "reviseClause", "recommendClause"] {
        assert!(!text.contains(&format!("function {part}(")));
    }
    let empty = LegalClauseOptimizationConfig {
        clause_types: Vec::new(),
        ..all
    };
    assert!(source(&empty).is_err());
}

#[test]
fn a_name_is_not_a_mark() {
    let config = LegalClauseOptimizationConfig {
        jurisdiction: "US; the rest".to_string(),
        ..LegalClauseOptimizationConfig::default()
    };
    let source = solidity()
        .generate_legal_clause_optimization_contract("A__JURISDICTION__", &config)
        .unwrap()
        .source;
    assert!(
        source.contains("\ncontract A__JURISDICTION__ {"),
        "{source}"
    );
}

#[test]
fn governance_that_cannot_work_is_refused() {
    let generate = |config: VirtualGovernanceConfig| {
        solidity().generate_virtual_governance_contract("World", &config)
    };
    let base = VirtualGovernanceConfig::default();
    let source = generate(VirtualGovernanceConfig {
        quorum_percentage: 100,
        voting_power_method: "Token_Weighted".to_string(),
        ..base.clone()
    })
    .unwrap()
    .source;
    assert!(source.contains("QUORUM_PERCENTAGE = 100;"));
    assert!(!source.contains("__"), "{source}");
    assert!(
        generate(VirtualGovernanceConfig {
            voting_power_method: "quadratic".to_string(),
            ..base.clone()
        })
        .unwrap_err()
        .is_unsupported()
    );
    for wrong in [
        VirtualGovernanceConfig {
            quorum_percentage: 101,
            ..base.clone()
        },
        VirtualGovernanceConfig {
            dao_enabled: false,
            ..base.clone()
        },
        VirtualGovernanceConfig {
            proposal_system: false,
            ..base
        },
    ] {
        assert!(generate(wrong).is_err());
    }
}
