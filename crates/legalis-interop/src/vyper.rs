//! Vyper smart contract to legal format conversion.
//!
//! Vyper is a Pythonic smart contract language for Ethereum that emphasizes
//! security and auditability. This module extracts legal semantics from:
//! - Contract functions (external, internal, view, pure, payable)
//! - State variables and their visibility
//! - Events and their indexed parameters
//! - Decorators (@external, @internal, @view, @pure, @payable, @nonreentrant)
//! - NatSpec-style documentation
//!
//! This module provides bidirectional conversion between Vyper contracts
//! and legalis_core::Statute format.

use crate::contract_source::{self, Names, Syntax, UniqueIds, declarations, title};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, loss, prose,
};
use legalis_core::text::comment_text;
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Vyper contract structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VyperContract {
    /// Contract name (from filename or first comment)
    pub name: String,
    /// Vyper version pragma
    pub version: String,
    /// License
    pub license: Option<String>,
    /// Contract documentation
    pub documentation: Option<String>,
    /// Contract functions
    pub functions: Vec<VyperFunction>,
    /// State variables
    pub state_variables: Vec<VyperStateVariable>,
    /// Events
    pub events: Vec<VyperEvent>,
    /// Interfaces
    pub interfaces: Vec<String>,
}

/// Vyper function
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VyperFunction {
    /// Function name
    pub name: String,
    /// Function decorators (@external, @internal, @view, @pure, @payable, @nonreentrant)
    pub decorators: Vec<String>,
    /// Function parameters
    pub parameters: Vec<VyperParameter>,
    /// Return type
    pub return_type: Option<String>,
    /// Function documentation
    pub documentation: Option<String>,
}

/// Vyper parameter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VyperParameter {
    /// Parameter name
    pub name: String,
    /// Parameter type (uint256, address, bool, etc.)
    pub param_type: String,
}

/// Vyper state variable
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VyperStateVariable {
    /// Variable name
    pub name: String,
    /// Variable type
    pub var_type: String,
    /// Visibility (public creates automatic getter)
    pub is_public: bool,
    /// Whether it's constant
    pub is_constant: bool,
    /// Whether it's immutable
    pub is_immutable: bool,
}

/// Vyper event
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VyperEvent {
    /// Event name
    pub name: String,
    /// Event parameters
    pub parameters: Vec<VyperEventParameter>,
}

/// Vyper event parameter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VyperEventParameter {
    /// Parameter name
    pub name: String,
    /// Parameter type
    pub param_type: String,
    /// Whether parameter is indexed
    pub indexed: bool,
}

/// Vyper importer
pub struct VyperImporter;

impl VyperImporter {
    /// Creates a new Vyper importer
    pub fn new() -> Self {
        Self
    }

    fn parse_vyper(&self, source: &str) -> InteropResult<VyperContract> {
        // Try to parse as JSON first (for structured contract metadata)
        if let Ok(contract) = serde_json::from_str::<VyperContract>(source) {
            return Ok(contract);
        }

        // Declarations and `assert` conditions of a source
        self.parse_vyper_source(source)
    }

    fn parse_vyper_source(&self, source: &str) -> InteropResult<VyperContract> {
        let mut contract = VyperContract {
            name: String::new(),
            version: String::new(),
            license: None,
            documentation: None,
            functions: Vec::new(),
            state_variables: Vec::new(),
            events: Vec::new(),
            interfaces: Vec::new(),
        };

        // Extract version pragma
        if let Some(version_line) = source.lines().find(|l| l.trim().starts_with("# @version "))
            && let Some(version) = version_line.split("@version").nth(1)
        {
            contract.version = version.trim().to_string();
        }

        // Extract license
        if let Some(license_line) = source
            .lines()
            .find(|l| l.contains("# @license ") || l.contains("#@license"))
            && let Some(license) = license_line.split("@license").nth(1)
        {
            contract.license = Some(license.trim().to_string());
        }

        // Extract contract name from first comment or use default
        for line in source.lines() {
            let trimmed = line.trim();
            if let Some(name) = trimmed.strip_prefix("# ")
                && !name.contains('@')
            {
                contract.name = name.to_string();
                break;
            }
        }

        // Extract events
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("event ")
                && let Some(event) = self.parse_event_declaration(trimmed)
            {
                contract.events.push(event);
            }
        }

        // Extract state variables
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.contains(": ")
                && !trimmed.starts_with("def ")
                && !trimmed.starts_with("#")
                && (trimmed.starts_with("public(") || !trimmed.starts_with("@"))
                && let Some(var) = self.parse_state_variable(trimmed)
            {
                contract.state_variables.push(var);
            }
        }

        // Extract functions; a declaration may span several lines.
        for declaration in declarations(source, Syntax::Vyper) {
            contract.functions.push(VyperFunction {
                name: declaration.name,
                decorators: declaration.modifiers,
                parameters: declaration
                    .parameters
                    .into_iter()
                    .map(|(name, param_type)| VyperParameter { name, param_type })
                    .collect(),
                return_type: declaration.returns,
                documentation: None,
            });
        }

        Ok(contract)
    }

    fn parse_event_declaration(&self, line: &str) -> Option<VyperEvent> {
        let event_start = line.find("event ")? + "event ".len();
        let name_end = line[event_start..].find([':', '('])?;
        let name = line[event_start..event_start + name_end].to_string();

        Some(VyperEvent {
            name,
            parameters: Vec::new(),
        })
    }

    fn parse_state_variable(&self, line: &str) -> Option<VyperStateVariable> {
        let is_public = line.starts_with("public(");
        let is_constant = line.contains("constant(");
        let is_immutable = line.contains("immutable(");

        let colon_pos = line.find(": ")?;

        let name_start = if is_public || is_constant || is_immutable {
            let paren_start = line.find('(')?;
            paren_start + 1
        } else {
            0
        };

        let name_end = if is_public || is_constant || is_immutable {
            line[name_start..].find(')')?
        } else {
            colon_pos
        };

        let name = line[name_start..name_start + name_end].trim().to_string();

        let type_start = colon_pos + 2;
        let type_end = line[type_start..]
            .find(['=', '#'])
            .unwrap_or(line[type_start..].len());
        let var_type = line[type_start..type_start + type_end].trim().to_string();

        Some(VyperStateVariable {
            name,
            var_type,
            is_public,
            is_constant,
            is_immutable,
        })
    }

    /// `ids` are the ids that the source states for its functions.
    fn convert_to_statutes(
        &self,
        contract: &VyperContract,
        ids: &[Option<String>],
    ) -> Vec<Statute> {
        let mut statutes = Vec::new();
        let mut unique = UniqueIds::default();

        // Convert each function to a statute
        for (n, function) in contract.functions.iter().enumerate() {
            let statute_id = match ids.get(n) {
                Some(Some(id)) => unique.join(&[id]),
                _ => unique.join(&[
                    &contract.name.to_lowercase().replace(' ', "_"),
                    &function.name.to_lowercase(),
                ]),
            };
            let title = title(&contract.name, &function.name);

            let effect_type = if function.decorators.contains(&"@view".to_string())
                || function.decorators.contains(&"@pure".to_string())
            {
                EffectType::Custom
            } else if function.decorators.contains(&"@payable".to_string()) {
                EffectType::MonetaryTransfer
            } else {
                EffectType::Grant
            };

            let effect_value = function.documentation.as_deref().unwrap_or(&function.name);

            let mut statute =
                Statute::new(&statute_id, &title, Effect::new(effect_type, effect_value));

            // Add decorators as preconditions
            for decorator in &function.decorators {
                if decorator == "@external" || decorator == "@internal" {
                    statute = statute.with_precondition(Condition::Custom {
                        description: format!("Visibility: {}", decorator),
                    });
                } else if decorator != "@view" && decorator != "@pure" && decorator != "@payable" {
                    statute = statute.with_precondition(Condition::Custom {
                        description: format!("Modifier: {}", decorator),
                    });
                }
            }

            if !function.parameters.is_empty() {
                let parameters: Vec<String> = function
                    .parameters
                    .iter()
                    .map(|p| format!("{}: {}", p.name, p.param_type))
                    .collect();
                statute
                    .effect
                    .parameters
                    .insert("parameters".to_string(), parameters.join(", "));
            }
            if let Some(returns) = &function.return_type {
                statute
                    .effect
                    .parameters
                    .insert("returns".to_string(), returns.clone());
            }

            // Add contract metadata
            statute
                .effect
                .parameters
                .insert("contract".to_string(), contract.name.clone());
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
            statute
                .effect
                .parameters
                .insert("language".to_string(), "Vyper".to_string());

            statutes.push(statute);
        }

        statutes
    }
}

impl Default for VyperImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for VyperImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Vyper
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let contract = self.parse_vyper(source)?;
        let mut report = ConversionReport::new(LegalFormat::Vyper, LegalFormat::Legalis);
        let is_source = serde_json::from_str::<serde::de::IgnoredAny>(source).is_err();
        let read = if is_source {
            contract_source::read(source, Syntax::Vyper)
        } else {
            contract_source::Declarations::default()
        };
        read.report_unreadable(&mut report);
        let lines: Vec<usize> = read.functions.iter().map(|d| d.line).collect();
        let ids = contract_source::stated_ids(source, &lines);
        let mut statutes = self.convert_to_statutes(&contract, &ids);

        if is_source {
            let functions: Vec<(usize, Option<usize>)> = lines
                .iter()
                .enumerate()
                .map(|(n, line)| (*line, Some(n)))
                .collect();
            prose::add_guards(
                source,
                &functions,
                |line| line.strip_prefix("assert ").map(str::to_string),
                &mut statutes,
                &mut report,
            );
        }
        if statutes.is_empty() {
            crate::check_marks(self, source)?;
        }
        report.statutes_converted = statutes.len();

        if contract.functions.is_empty() {
            report.add_warning("Contract has no functions");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("# @version ")
            || source.contains("@external")
            || source.contains("@internal")
            || source.contains("def ") && (source.contains("@view") || source.contains("@pure"))
            || (source.contains('{')
                && (source.contains("\"name\"") || source.contains("\"functions\"")))
    }
}

/// Vyper exporter
pub struct VyperExporter;

impl VyperExporter {
    /// Creates a new Vyper exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_to_vyper(
        &self,
        statutes: &[Statute],
        report: &mut ConversionReport,
    ) -> VyperContract {
        let first = |key: &str| {
            let parameters = statutes.first().map(|s| &s.effect.parameters);
            parameters.and_then(|p| p.get(key))
        };
        contract_source::report_other_values(statutes, "contract", report);
        // Only a comment names the contract.
        let contract_name = first("contract").filter(|name| !name.is_empty());
        let contract_name = contract_name.map_or("LegalisContract", String::as_str);
        let contract_name = comment_text(contract_name);
        let license = first("license").cloned();
        let mut names = Names::new(Syntax::Vyper);

        let mut functions = Vec::new();

        for statute in statutes {
            let stated = statute.effect.parameters.get("function");
            let stated = stated.filter(|name| !name.is_empty());
            let function_name = names.name(stated.unwrap_or(&statute.id), report);

            // Add visibility decorator
            let visibility = statute.preconditions.iter().find_map(|cond| match cond {
                Condition::Custom { description } => description.strip_prefix("Visibility: "),
                _ => None,
            });
            let visibility = match visibility {
                Some("@external") => "@external",
                // One that is not known is lost, and the report says so.
                Some(_) => "@internal",
                None => {
                    report.add_warning(format!(
                        "statute '{}' states no visibility; its function is external",
                        statute.id
                    ));
                    "@external"
                }
            };
            let mut decorators = vec![visibility.to_string()];

            // Add state mutability decorators
            match statute.effect.effect_type {
                EffectType::Custom => decorators.push("@view".to_string()),
                EffectType::MonetaryTransfer => decorators.push("@payable".to_string()),
                _ => {}
            }

            // Add other modifiers. Text that is no decorator is not written:
            // the report names the condition as lost.
            for cond in &statute.preconditions {
                if let Condition::Custom { description } = cond
                    && let Some(modifier) = description.strip_prefix("Modifier: @")
                    && let Some(modifier) = contract_source::call(modifier, Syntax::Vyper)
                {
                    decorators.push(format!("@{modifier}"));
                }
            }

            functions.push(VyperFunction {
                name: function_name,
                decorators,
                parameters: Vec::new(),
                return_type: None,
                documentation: Some(statute.effect.description.clone()),
            });
        }

        VyperContract {
            name: contract_name,
            version: "0.3.0".to_string(),
            license,
            documentation: Some("Generated from Legalis statutes".to_string()),
            functions,
            state_variables: Vec::new(),
            events: Vec::new(),
            interfaces: Vec::new(),
        }
    }

    /// `ids` are the ids of the statutes of the functions.
    fn generate_vyper_source(&self, contract: &VyperContract, ids: &[&str]) -> String {
        let mut output = String::new();

        // License
        if let Some(license) = &contract.license {
            output.push_str(&format!("# @license {}\n", comment_text(license)));
        }

        // Version
        output.push_str(&format!("# @version {}\n\n", contract.version));

        // Contract name as comment
        output.push_str(&format!("# {}\n", comment_text(&contract.name)));
        if let Some(doc) = &contract.documentation {
            output.push_str(&format!("# {}\n", comment_text(doc)));
        }
        output.push('\n');

        // Events
        for event in &contract.events {
            output.push_str(&format!("event {}:\n", event.name));
            output.push_str("    pass\n\n");
        }

        // State variables
        for var in &contract.state_variables {
            if var.is_public {
                output.push_str(&format!("public({}: {})\n", var.name, var.var_type));
            } else if var.is_constant {
                output.push_str(&format!("constant({}: {})\n", var.name, var.var_type));
            } else {
                output.push_str(&format!("{}: {}\n", var.name, var.var_type));
            }
        }

        if !contract.state_variables.is_empty() {
            output.push('\n');
        }

        // Functions
        for (n, func) in contract.functions.iter().enumerate() {
            // Function documentation
            if let Some(doc) = &func.documentation {
                output.push_str(&format!("# {}\n", comment_text(doc)));
            }

            if let Some(id) = ids.get(n) {
                output.push_str(&format!("# {}\n", contract_source::id_comment(id)));
            }

            // Decorators
            for decorator in &func.decorators {
                output.push_str(&format!("{}\n", decorator));
            }

            // Function signature
            output.push_str(&format!("def {}()", func.name));

            // Return type
            if let Some(return_type) = &func.return_type {
                output.push_str(&format!(" -> {}", return_type));
            }

            output.push_str(":\n");
            output.push_str("    # Implementation\n");
            output.push_str("    pass\n\n");
        }

        output
    }

    /// The source, and what of the statutes had to be changed for it.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Vyper);
        report.statutes_converted = statutes.len();
        if statutes.is_empty() {
            report.add_warning("No statutes to convert");
        }
        let contract = self.convert_to_vyper(statutes, &mut report);
        let ids: Vec<&str> = statutes.iter().map(|s| s.id.as_str()).collect();
        Ok((self.generate_vyper_source(&contract, &ids), report))
    }
}

impl Default for VyperExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for VyperExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Vyper
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        loss::with_report(statutes, LegalFormat::Vyper, |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        loss::unrepresented(statute, LegalFormat::Vyper, |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_vyper_source_parsing() {
        let importer = VyperImporter::new();

        let source = r#"
        # @version 0.3.0
        # @license MIT

        event Transfer:
            sender: indexed(address)

        owner: public(address)

        @external
        def transfer():
            pass

        @external
        @view
        def balance() -> uint256:
            pass
        "#;

        let contract = importer.parse_vyper_source(source).unwrap();
        assert_eq!(contract.version, "0.3.0");
        assert_eq!(contract.license, Some("MIT".to_string()));
        assert_eq!(contract.events.len(), 1);
        assert_eq!(contract.functions.len(), 2);
    }

    #[test]
    fn test_vyper_json_parsing() {
        let importer = VyperImporter::new();

        let json = r#"{
            "name": "Token",
            "version": "0.3.0",
            "license": "MIT",
            "documentation": "ERC20 Token",
            "functions": [
                {
                    "name": "transfer",
                    "decorators": ["@external"],
                    "parameters": [],
                    "return_type": null,
                    "documentation": "Transfer tokens"
                }
            ],
            "state_variables": [],
            "events": [],
            "interfaces": []
        }"#;

        let contract = importer.parse_vyper(json).unwrap();
        assert_eq!(contract.name, "Token");
        assert_eq!(contract.functions.len(), 1);
    }

    #[test]
    fn test_vyper_import() {
        let importer = VyperImporter::new();

        let source = r#"
        # @version 0.3.0

        @external
        def vote():
            pass
        "#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(!statutes.is_empty());
        assert_eq!(
            statutes[0].effect.parameters.get("language"),
            Some(&"Vyper".to_string())
        );
    }

    #[test]
    fn test_vyper_export() {
        let exporter = VyperExporter::new();

        let mut statute = Statute::new(
            "token_transfer",
            "Token Transfer",
            Effect::new(EffectType::Grant, "Transfer tokens"),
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
        assert!(output.contains("# ERC20"));
        assert!(output.contains("@external"));
        assert!(output.contains("def transfer()"));
        assert!(output.contains("# @license MIT"));
    }

    #[test]
    fn test_vyper_validate() {
        let importer = VyperImporter::new();

        assert!(importer.validate("# @version 0.3.0"));
        assert!(importer.validate("@external\ndef test(): pass"));
        assert!(importer.validate("@view\ndef balance() -> uint256: pass"));
        assert!(!importer.validate("not vyper code"));
    }
}
