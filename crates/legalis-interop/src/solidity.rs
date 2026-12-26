//! Solidity smart contract to legal format conversion.
//!
//! Solidity is the primary programming language for Ethereum and EVM-compatible
//! blockchain smart contracts. This module extracts legal semantics from:
//! - Contract functions and their modifiers
//! - Access control (onlyOwner, etc.)
//! - State-changing operations
//! - NatSpec documentation comments
//! - Events and their parameters
//!
//! This module provides bidirectional conversion between Solidity contracts
//! and legalis_core::Statute format.

use crate::contract_source::{self, Names, Syntax, UniqueIds, declarations};
use crate::{ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, loss};
use legalis_core::text::comment_text;
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Solidity contract structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityContract {
    /// Contract name
    pub name: String,
    /// Contract version (from pragma)
    pub solidity_version: String,
    /// SPDX license identifier
    pub license: Option<String>,
    /// NatSpec contract documentation
    pub documentation: Option<String>,
    /// Contract functions
    pub functions: Vec<SolidityFunction>,
    /// Contract modifiers
    pub modifiers: Vec<SolidityModifier>,
    /// State variables
    pub state_variables: Vec<SolidityStateVariable>,
    /// Events
    pub events: Vec<SolidityEvent>,
}

/// Solidity function
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityFunction {
    /// Function name
    pub name: String,
    /// Function visibility (public, external, internal, private)
    pub visibility: String,
    /// State mutability (pure, view, payable, or empty for state-changing)
    pub mutability: Option<String>,
    /// Function modifiers applied (e.g., onlyOwner)
    pub modifiers: Vec<String>,
    /// Function parameters
    pub parameters: Vec<SolidityParameter>,
    /// Return parameters
    pub returns: Vec<SolidityParameter>,
    /// NatSpec documentation
    pub documentation: Option<String>,
    /// The statements of the body. The importer of sources leaves it empty
    /// and keeps only the `require` conditions, as preconditions.
    pub body: Option<String>,
}

/// Solidity modifier
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityModifier {
    /// Modifier name
    pub name: String,
    /// Modifier parameters
    pub parameters: Vec<SolidityParameter>,
    /// Modifier body/requirement
    pub requirement: String,
    /// NatSpec documentation
    pub documentation: Option<String>,
}

/// Solidity parameter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityParameter {
    /// Parameter name
    pub name: String,
    /// Parameter type (address, uint256, bool, etc.)
    pub param_type: String,
}

/// Solidity state variable
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityStateVariable {
    /// Variable name
    pub name: String,
    /// Variable type
    pub var_type: String,
    /// Visibility
    pub visibility: String,
    /// Whether it's constant
    pub is_constant: bool,
    /// Whether it's immutable
    pub is_immutable: bool,
}

/// Solidity event
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityEvent {
    /// Event name
    pub name: String,
    /// Event parameters
    pub parameters: Vec<SolidityEventParameter>,
    /// NatSpec documentation
    pub documentation: Option<String>,
}

/// Solidity event parameter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SolidityEventParameter {
    /// Parameter name
    pub name: String,
    /// Parameter type
    pub param_type: String,
    /// Whether parameter is indexed
    pub indexed: bool,
}

/// What the source says about a function beside [`SolidityFunction`].
struct Detail {
    /// The contract around it.
    owner: Option<String>,
    /// The conditions its body requires.
    requires: Vec<String>,
    /// The id of the statute that it was written from.
    id: Option<String>,
}

/// Solidity importer
pub struct SolidityImporter;

impl SolidityImporter {
    /// Creates a new Solidity importer
    pub fn new() -> Self {
        Self
    }

    fn parse_solidity(&self, source: &str) -> InteropResult<SolidityContract> {
        // Try to parse as JSON first (for structured contract metadata)
        if let Ok(contract) = serde_json::from_str::<SolidityContract>(source) {
            return Ok(contract);
        }

        // Declarations and `require` conditions of a source
        self.parse_solidity_source(source)
    }

    fn parse_solidity_source(&self, source: &str) -> InteropResult<SolidityContract> {
        let mut contract = SolidityContract {
            name: String::new(),
            solidity_version: String::new(),
            license: None,
            documentation: None,
            functions: Vec::new(),
            modifiers: Vec::new(),
            state_variables: Vec::new(),
            events: Vec::new(),
        };

        // Extract SPDX license
        if let Some(license_line) = source
            .lines()
            .find(|l| l.contains("SPDX-License-Identifier"))
            && let Some(license) = license_line.split(':').nth(1)
        {
            contract.license = Some(license.trim().to_string());
        }

        // Extract pragma version
        if let Some(pragma_line) = source.lines().find(|l| l.contains("pragma solidity"))
            && let Some(version) = pragma_line.split("solidity").nth(1)
        {
            contract.solidity_version = version.trim().trim_end_matches(';').to_string();
        }

        // Extract contract name
        if let Some(name) = source.lines().find_map(|line| {
            let line = line.trim();
            line.strip_prefix("abstract ")
                .unwrap_or(line)
                .strip_prefix("contract ")?
                .split(|c: char| c.is_whitespace() || c == '{')
                .next()
        }) {
            contract.name = name.to_string();
        }

        for declaration in declarations(source, Syntax::Solidity) {
            let mut visibility = "public".to_string();
            let mut mutability = None;
            let mut modifiers = Vec::new();
            for word in &declaration.header {
                match word.as_str() {
                    "public" | "external" | "internal" | "private" => visibility = word.clone(),
                    "pure" | "view" | "payable" => mutability = Some(word.clone()),
                    "virtual" => {}
                    other if other.starts_with("override") => {}
                    _ => modifiers.push(word.clone()),
                }
            }
            let named = |(name, param_type): &(String, String)| SolidityParameter {
                name: name.clone(),
                param_type: param_type.clone(),
            };
            let returns = declaration.returns.as_deref().map(|text| {
                declarations(&format!("function r({text})"), Syntax::Solidity)
                    .first()
                    .map(|r| r.parameters.iter().map(named).collect())
                    .unwrap_or_default()
            });
            contract.functions.push(SolidityFunction {
                name: declaration.name,
                visibility,
                mutability,
                modifiers,
                parameters: declaration.parameters.iter().map(named).collect(),
                returns: returns.unwrap_or_default(),
                documentation: None,
                body: None,
            });
        }

        Ok(contract)
    }

    /// `details` holds for each function, in order, what
    /// [`SolidityContract`] has no field for.
    fn convert_to_statutes(&self, contract: &SolidityContract, details: &[Detail]) -> Vec<Statute> {
        let mut statutes: Vec<Statute> = Vec::new();
        let mut ids = UniqueIds::default();

        // Convert each function to a statute
        for (n, function) in contract.functions.iter().enumerate() {
            let detail = details.get(n);
            let name = detail
                .and_then(|d| d.owner.as_ref())
                .unwrap_or(&contract.name);
            // Overloads share a name.
            let statute_id = match detail.and_then(|d| d.id.as_deref()) {
                Some(id) => ids.join(&[id]),
                None => ids.join(&[&name.to_lowercase(), &function.name.to_lowercase()]),
            };
            let title = format!("{name} - {}", function.name);

            let effect_type = match function.mutability.as_deref() {
                Some("view") | Some("pure") => EffectType::Custom,
                Some("payable") => EffectType::MonetaryTransfer,
                _ => EffectType::Grant,
            };

            let effect_value = function.documentation.as_deref().unwrap_or(&function.name);

            let mut statute =
                Statute::new(&statute_id, &title, Effect::new(effect_type, effect_value));

            // Add visibility as a precondition
            if function.visibility != "public" {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Visibility: {}", function.visibility),
                });
            }

            // Add modifiers as preconditions
            for modifier in &function.modifiers {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Requires: {}", modifier),
                });
            }

            for required in detail.into_iter().flat_map(|d| &d.requires) {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Requires: {required}"),
                });
            }
            let list = |parameters: &[SolidityParameter]| {
                let all: Vec<String> = parameters
                    .iter()
                    .map(|p| format!("{} {}", p.param_type, p.name).trim().to_string())
                    .collect();
                all.join(", ")
            };
            for (key, parameters) in [
                ("parameters", &function.parameters),
                ("returns", &function.returns),
            ] {
                if !parameters.is_empty() {
                    statute
                        .effect
                        .parameters
                        .insert(key.to_string(), list(parameters));
                }
            }

            // Add contract metadata
            statute
                .effect
                .parameters
                .insert("contract".to_string(), name.clone());
            statute
                .effect
                .parameters
                .insert("function".to_string(), function.name.clone());
            if let Some(license) = &contract.license {
                statute
                    .effect
                    .parameters
                    .insert("license".to_string(), license.clone());
            }

            statutes.push(statute);
        }

        statutes
    }
}

impl Default for SolidityImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for SolidityImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Solidity
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let contract = self.parse_solidity(source)?;
        let mut report = ConversionReport::new(LegalFormat::Solidity, LegalFormat::Legalis);
        let details = if serde_json::from_str::<serde::de::IgnoredAny>(source).is_err() {
            let read = contract_source::read(source, Syntax::Solidity);
            read.report_unreadable(&mut report);
            let lines: Vec<usize> = read.functions.iter().map(|d| d.line).collect();
            let ids = contract_source::stated_ids(source, &lines);
            let functions = read.functions.into_iter().zip(ids);
            functions
                .map(|(d, id)| Detail {
                    owner: d.owner,
                    requires: d.requires,
                    id,
                })
                .collect()
        } else {
            Vec::new()
        };
        let statutes = self.convert_to_statutes(&contract, &details);

        if statutes.is_empty() {
            crate::check_marks(self, source)?;
        }
        report.statutes_converted = statutes.len();

        if !statutes.is_empty() {
            report.add_warning(
                "Of the bodies of functions and modifiers only `require` is imported; \
                 `assert`, `revert` and other statements are not",
            );
        }

        if contract.modifiers.is_empty() {
            report.add_warning("Contract has no modifiers - access control may be incomplete");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("contract ")
            || source.contains("function ")
            || source.contains("pragma solidity")
            || (source.contains('{')
                && (source.contains("\"name\"") || source.contains("\"functions\"")))
    }
}

/// Solidity exporter
pub struct SolidityExporter;

impl SolidityExporter {
    /// Creates a new Solidity exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_to_solidity(
        &self,
        statutes: &[Statute],
        report: &mut ConversionReport,
    ) -> SolidityContract {
        let first = |key: &str| {
            let parameters = statutes.first().map(|s| &s.effect.parameters);
            parameters.and_then(|p| p.get(key))
        };
        let contract_name = first("contract").filter(|name| !name.is_empty());
        let contract_name = contract_name.map_or("LegalisContract", String::as_str);
        contract_source::report_other_values(statutes, "contract", report);
        let contract_name = Names::new(Syntax::Solidity).name(contract_name, report);
        let mut names = Names::new(Syntax::Solidity);

        let mut functions = Vec::new();

        for statute in statutes {
            let parameters = &statute.effect.parameters;
            let stated = parameters.get("function").filter(|name| !name.is_empty());
            let name = stated.unwrap_or(&statute.id);
            // These have no `function` before them.
            let special =
                matches!(name.as_str(), "constructor" | "receive" | "fallback") && stated.is_some();
            let name = if special { names.reserve(name) } else { None }
                .unwrap_or_else(|| names.name(name, report));
            let special =
                special && matches!(name.as_str(), "constructor" | "receive" | "fallback");

            let mutability = match statute.effect.effect_type {
                EffectType::Custom if !special => Some("view".to_string()),
                EffectType::MonetaryTransfer => Some("payable".to_string()),
                _ if name == "receive" => Some("payable".to_string()),
                _ => None,
            };

            let mut visibility = None;
            let mut modifiers = Vec::new();
            let mut body = String::new();
            for condition in &statute.preconditions {
                let Condition::Custom { description } = condition else {
                    continue;
                };
                if let Some(stated) = description.strip_prefix("Visibility: ") {
                    let known = matches!(stated, "public" | "external" | "internal" | "private");
                    // One that is not known is lost, and the report says so.
                    visibility = Some(if known { stated } else { "private" });
                } else if let Some(required) = description.strip_prefix("Requires: ") {
                    // Text that is neither is not written: the report names
                    // the condition as lost.
                    if let Some(modifier) = contract_source::call(required, Syntax::Solidity) {
                        modifiers.push(modifier);
                    } else if let Some(expression) =
                        contract_source::expression(required, Syntax::Solidity)
                    {
                        body.push_str(&format!("        require({expression});\n"));
                    }
                }
            }
            let visibility = match (special, name.as_str()) {
                // A constructor has no visibility, the others only this one.
                (true, "constructor") => String::new(),
                (true, _) => "external".to_string(),
                _ => visibility
                    .unwrap_or_else(|| {
                        // The importer leaves out `public`.
                        if stated.is_none() {
                            report.add_warning(format!(
                                "statute '{}' states no visibility; its function is public",
                                statute.id
                            ));
                        }
                        "public"
                    })
                    .to_string(),
            };

            let list = |key: &str| {
                let written = contract_source::parameter_list(
                    parameters.get(key).map_or("", String::as_str),
                    Syntax::Solidity,
                );
                let parts = written.unwrap_or_default();
                // The type may contain spaces, the name does not.
                let parts = parts.split(", ").filter(|p| !p.is_empty()).map(|part| {
                    let (param_type, name) = match part.rsplit_once(' ') {
                        Some((kind, name)) if !matches!(name, "memory" | "payable") => (kind, name),
                        _ => (part, ""),
                    };
                    SolidityParameter {
                        name: name.to_string(),
                        param_type: param_type.to_string(),
                    }
                });
                parts.collect::<Vec<_>>()
            };
            functions.push(SolidityFunction {
                visibility,
                mutability,
                modifiers,
                parameters: if special && name != "constructor" {
                    Vec::new()
                } else {
                    list("parameters")
                },
                returns: if special { Vec::new() } else { list("returns") },
                documentation: Some(statute.effect.description.clone()),
                body: (!body.is_empty()).then_some(body),
                name,
            });
        }

        SolidityContract {
            name: contract_name,
            solidity_version: "^0.8.0".to_string(),
            license: first("license").cloned(),
            documentation: Some("Generated from Legalis statutes".to_string()),
            functions,
            modifiers: Vec::new(),
            state_variables: Vec::new(),
            events: Vec::new(),
        }
    }

    /// `ids` are the ids of the statutes of the functions.
    fn generate_solidity_source(&self, contract: &SolidityContract, ids: &[&str]) -> String {
        let mut output = String::new();

        // SPDX license
        if let Some(license) = &contract.license {
            output.push_str(&format!(
                "// SPDX-License-Identifier: {}\n",
                comment_text(license)
            ));
        }

        // Pragma
        output.push_str(&format!(
            "pragma solidity {};\n\n",
            contract.solidity_version
        ));

        // Contract documentation
        if let Some(doc) = &contract.documentation {
            output.push_str(&format!("/// @title {}\n", comment_text(doc)));
        }

        // Contract declaration
        output.push_str(&format!("contract {} {{\n", contract.name));

        // Functions
        for (n, func) in contract.functions.iter().enumerate() {
            output.push('\n');

            // Function documentation
            if let Some(doc) = &func.documentation {
                output.push_str(&format!("    /// @notice {}\n", comment_text(doc)));
            }
            if let Some(id) = ids.get(n) {
                output.push_str(&format!("    /// {}\n", contract_source::id_comment(id)));
            }

            // Function signature
            let list = |parameters: &[SolidityParameter]| {
                let parts = parameters.iter();
                let parts =
                    parts.map(|p| format!("{} {}", p.param_type, p.name).trim().to_string());
                parts.collect::<Vec<_>>().join(", ")
            };
            let keyword = match func.name.as_str() {
                "constructor" | "receive" | "fallback" => "",
                _ => "function ",
            };
            output.push_str(&format!(
                "    {keyword}{}({})",
                func.name,
                list(&func.parameters)
            ));

            // Visibility
            if !func.visibility.is_empty() {
                output.push_str(&format!(" {}", func.visibility));
            }

            // Mutability
            if let Some(mutability) = &func.mutability {
                output.push_str(&format!(" {}", mutability));
            }

            // Modifiers
            for modifier in &func.modifiers {
                output.push_str(&format!(" {}", modifier));
            }
            if !func.returns.is_empty() {
                output.push_str(&format!(" returns ({})", list(&func.returns)));
            }

            output.push_str(" {\n");
            output.push_str(func.body.as_deref().unwrap_or_default());
            output.push_str("        // Implementation\n");
            output.push_str("    }\n");
        }

        output.push_str("}\n");

        output
    }

    /// The source, and what of the statutes had to be changed for it.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Solidity);
        report.statutes_converted = statutes.len();
        if statutes.is_empty() {
            report.add_warning("No statutes to convert");
        }
        let contract = self.convert_to_solidity(statutes, &mut report);
        let ids: Vec<&str> = statutes.iter().map(|s| s.id.as_str()).collect();
        Ok((self.generate_solidity_source(&contract, &ids), report))
    }
}

impl Default for SolidityExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for SolidityExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Solidity
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        loss::with_report(statutes, LegalFormat::Solidity, |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        loss::unrepresented(statute, LegalFormat::Solidity, |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_solidity_source_parsing() {
        let importer = SolidityImporter::new();

        let source = r#"
        // SPDX-License-Identifier: MIT
        pragma solidity ^0.8.0;

        contract SimpleStorage {
            function store(uint256 value) public {
            }

            function retrieve() public view returns (uint256) {
            }
        }
        "#;

        let contract = importer.parse_solidity_source(source).unwrap();
        assert_eq!(contract.name, "SimpleStorage");
        assert_eq!(contract.license, Some("MIT".to_string()));
        assert_eq!(contract.functions.len(), 2);
    }

    #[test]
    fn test_solidity_json_parsing() {
        let importer = SolidityImporter::new();

        let json = r#"{
            "name": "Token",
            "solidity_version": "^0.8.0",
            "license": "MIT",
            "documentation": "ERC20 Token",
            "functions": [
                {
                    "name": "transfer",
                    "visibility": "public",
                    "mutability": null,
                    "modifiers": [],
                    "parameters": [],
                    "returns": [],
                    "documentation": "Transfer tokens",
                    "body": null
                }
            ],
            "modifiers": [],
            "state_variables": [],
            "events": []
        }"#;

        let contract = importer.parse_solidity(json).unwrap();
        assert_eq!(contract.name, "Token");
        assert_eq!(contract.functions.len(), 1);
    }

    #[test]
    fn test_solidity_import() {
        let importer = SolidityImporter::new();

        let source = r#"
        pragma solidity ^0.8.0;

        contract Voting {
            function vote() public {
            }
        }
        "#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(!statutes.is_empty());
        assert_eq!(
            statutes[0].effect.parameters.get("contract"),
            Some(&"Voting".to_string())
        );
    }

    #[test]
    fn test_solidity_export() {
        let exporter = SolidityExporter::new();

        let mut statute = Statute::new(
            "token_transfer",
            "Token Transfer",
            Effect::new(EffectType::MonetaryTransfer, "Transfer tokens"),
        );
        statute
            .effect
            .parameters
            .insert("contract".to_string(), "ERC20".to_string());
        statute
            .effect
            .parameters
            .insert("function".to_string(), "transfer".to_string());
        statute
            .effect
            .parameters
            .insert("license".to_string(), "MIT".to_string());

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("contract ERC20"));
        assert!(output.contains("function transfer()"));
        assert!(output.contains("SPDX-License-Identifier: MIT"));
    }

    #[test]
    fn test_solidity_validate() {
        let importer = SolidityImporter::new();

        assert!(importer.validate("contract Test { }"));
        assert!(importer.validate("pragma solidity ^0.8.0;"));
        assert!(importer.validate("function test() public { }"));
        assert!(!importer.validate("not solidity code"));
    }
}
