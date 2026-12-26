//! Cadence (Flow blockchain) smart contract to legal format conversion.
//!
//! Cadence is the resource-oriented programming language for Flow blockchain.
//! This module extracts legal semantics from:
//! - Contracts and their capabilities
//! - Resources and their ownership semantics
//! - Transactions and scripts
//! - Access control (pub, access(all), access(self), etc.)
//! - Pre/post conditions
//!
//! This module provides bidirectional conversion between Cadence contracts
//! and legalis_core::Statute format.

use crate::contract_source::{self, Names, Syntax, UniqueIds, declarations, title};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, loss, prose,
};
use legalis_core::text::comment_text;
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Cadence contract structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadenceContract {
    /// Contract name
    pub name: String,
    /// Contract resources
    pub resources: Vec<CadenceResource>,
    /// Contract functions
    pub functions: Vec<CadenceFunction>,
    /// Contract fields
    pub fields: Vec<CadenceField>,
    /// Contract events
    pub events: Vec<CadenceEvent>,
    /// Contract init function
    pub init_function: Option<CadenceFunction>,
}

/// Cadence resource (owned type)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadenceResource {
    /// Resource name
    pub name: String,
    /// Access modifier
    pub access: String,
    /// Resource fields
    pub fields: Vec<CadenceField>,
    /// Resource functions
    pub functions: Vec<CadenceFunction>,
    /// Resource interfaces implemented
    pub interfaces: Vec<String>,
}

/// Cadence function
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadenceFunction {
    /// Function name
    pub name: String,
    /// Access modifier (pub, access(all), access(self), access(contract), access(account))
    pub access: String,
    /// Function parameters
    pub parameters: Vec<CadenceParameter>,
    /// Return type
    pub return_type: Option<String>,
    /// Pre-conditions
    pub pre_conditions: Vec<String>,
    /// Post-conditions
    pub post_conditions: Vec<String>,
    /// Function documentation
    pub documentation: Option<String>,
}

/// Cadence parameter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadenceParameter {
    /// Parameter name
    pub name: String,
    /// Parameter type
    pub param_type: String,
}

/// Cadence field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadenceField {
    /// Field name
    pub name: String,
    /// Field type
    pub field_type: String,
    /// Access modifier
    pub access: String,
    /// Whether field is variable (var) or constant (let)
    pub is_variable: bool,
}

/// Cadence event
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CadenceEvent {
    /// Event name
    pub name: String,
    /// Event parameters
    pub parameters: Vec<CadenceParameter>,
    /// Event documentation
    pub documentation: Option<String>,
}

/// Cadence importer
pub struct CadenceImporter;

impl CadenceImporter {
    /// Creates a new Cadence importer
    pub fn new() -> Self {
        Self
    }

    fn parse_cadence(&self, source: &str) -> InteropResult<CadenceContract> {
        // Try to parse as JSON first (for structured contract metadata)
        if let Ok(contract) = serde_json::from_str::<CadenceContract>(source) {
            return Ok(contract);
        }

        // Declarations and conditions of a source
        self.parse_cadence_source(source)
    }

    fn parse_cadence_source(&self, source: &str) -> InteropResult<CadenceContract> {
        let mut contract = CadenceContract {
            name: String::new(),
            resources: Vec::new(),
            functions: Vec::new(),
            fields: Vec::new(),
            events: Vec::new(),
            init_function: None,
        };

        // Extract contract name
        for line in source.lines() {
            let trimmed = line.trim();
            if (trimmed.starts_with("pub contract ")
                || trimmed.starts_with("access(all) contract "))
                && let Some(name_start) = trimmed.find("contract ")
            {
                let name_start = name_start + "contract ".len();
                if let Some(name_end) =
                    trimmed[name_start..].find(|c: char| c.is_whitespace() || c == '{' || c == ':')
                {
                    contract.name = trimmed[name_start..name_start + name_end].to_string();
                    break;
                }
            }
        }

        // Extract functions
        for declaration in declarations(source, Syntax::Fun) {
            let access = declaration
                .modifiers
                .iter()
                .find(|w| w.starts_with("access(") || w.starts_with("pub") || *w == "priv")
                .cloned();
            contract.functions.push(CadenceFunction {
                name: declaration.name,
                access: access.unwrap_or_else(|| "access(self)".to_string()),
                parameters: declaration
                    .parameters
                    .into_iter()
                    .map(|(name, param_type)| CadenceParameter { name, param_type })
                    .collect(),
                return_type: declaration.returns,
                pre_conditions: Vec::new(),
                post_conditions: Vec::new(),
                documentation: None,
            });
        }

        // Resources: their names only. Fields, functions and interfaces are
        // named as missing by `import`.
        for line in source.lines() {
            let trimmed = line.trim();
            if (trimmed.starts_with("pub resource ")
                || (trimmed.starts_with("access(") && trimmed.contains(" resource ")))
                && let Some(resource_name) = self.extract_resource_name(trimmed)
            {
                contract.resources.push(CadenceResource {
                    name: resource_name,
                    access: "pub".to_string(),
                    fields: Vec::new(),
                    functions: Vec::new(),
                    interfaces: Vec::new(),
                });
            }
        }

        Ok(contract)
    }

    fn extract_resource_name(&self, line: &str) -> Option<String> {
        let resource_pos = line.find(" resource ")?;
        let name_start = resource_pos + " resource ".len();
        line[name_start..]
            .find(|c: char| c.is_whitespace() || c == '{' || c == ':')
            .map(|name_end| line[name_start..name_start + name_end].to_string())
    }

    /// `ids` are the ids that the source states for its functions.
    fn convert_to_statutes(
        &self,
        contract: &CadenceContract,
        ids: &[Option<String>],
    ) -> Vec<Statute> {
        let mut statutes = Vec::new();
        let mut unique = UniqueIds::default();

        // Convert each function to a statute
        for (n, function) in contract.functions.iter().enumerate() {
            let statute_id = match ids.get(n) {
                Some(Some(id)) => unique.join(&[id]),
                _ => unique.join(&[&contract.name.to_lowercase(), &function.name.to_lowercase()]),
            };
            let title = title(&contract.name, &function.name);

            let effect_type = if function.return_type.is_some() {
                EffectType::Custom
            } else {
                EffectType::Grant
            };

            let effect_value = function.documentation.as_deref().unwrap_or(&function.name);

            let mut statute =
                Statute::new(&statute_id, &title, Effect::new(effect_type, effect_value));

            // Add access control as precondition
            if function.access != "pub" && function.access != "access(all)" {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Access: {}", function.access),
                });
            }

            // Add pre-conditions
            for pre in &function.pre_conditions {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Precondition: {}", pre),
                });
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
            statute
                .effect
                .parameters
                .insert("blockchain".to_string(), "Flow".to_string());

            statutes.push(statute);
        }

        // Convert each resource to a statute
        for resource in &contract.resources {
            let statute_id = unique.join(&[&format!(
                "{}_resource_{}",
                contract.name.to_lowercase(),
                resource.name.to_lowercase()
            )]);
            let title = format!("{} - Resource: {}", contract.name, resource.name);

            let mut statute = Statute::new(
                &statute_id,
                &title,
                Effect::new(EffectType::Grant, format!("Resource: {}", resource.name)),
            );

            statute
                .effect
                .parameters
                .insert("contract".to_string(), contract.name.clone());
            statute
                .effect
                .parameters
                .insert("resource".to_string(), resource.name.clone());
            statute
                .effect
                .parameters
                .insert("blockchain".to_string(), "Flow".to_string());

            statutes.push(statute);
        }

        statutes
    }
}

impl Default for CadenceImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for CadenceImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Cadence
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let contract = self.parse_cadence(source)?;
        let mut report = ConversionReport::new(LegalFormat::Cadence, LegalFormat::Legalis);
        let is_source = serde_json::from_str::<serde::de::IgnoredAny>(source).is_err();
        let read = if is_source {
            contract_source::read(source, Syntax::Fun)
        } else {
            contract_source::Declarations::default()
        };
        read.report_unreadable(&mut report);
        let lines: Vec<usize> = read.functions.iter().map(|d| d.line).collect();
        let ids = contract_source::stated_ids(source, &lines);
        let mut statutes = self.convert_to_statutes(&contract, &ids);

        if is_source {
            if !contract.resources.is_empty() {
                report.add_warning(
                    "Of resources only the names are imported, not their fields and interfaces",
                );
            }
            // The lines of `pre { ... }` and `assert(...)`.
            let inside = std::cell::Cell::new(false);
            // The statutes of the functions come first, in their order.
            let functions: Vec<(usize, Option<usize>)> = lines
                .iter()
                .enumerate()
                .map(|(n, line)| (*line, Some(n)))
                .collect();
            prose::add_guards(
                source,
                &functions,
                |line| {
                    if let Some(rest) = line.strip_prefix("pre") {
                        let rest = rest.trim_start().strip_prefix('{')?.trim();
                        inside.set(!rest.ends_with('}'));
                        let guard = rest.trim_end_matches('}').trim();
                        return (!guard.is_empty()).then(|| guard.to_string());
                    }
                    if inside.get() {
                        inside.set(!line.starts_with('}'));
                        let guard = !line.starts_with('}') && !line.is_empty();
                        return guard.then(|| line.to_string());
                    }
                    line.strip_prefix("assert(").map(str::to_string)
                },
                &mut statutes,
                &mut report,
            );
        }
        if statutes.is_empty() {
            crate::check_marks(self, source)?;
        }
        report.statutes_converted = statutes.len();

        if contract.resources.is_empty() && contract.functions.is_empty() {
            report.add_warning("Contract has no resources or functions");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("pub contract ")
            || source.contains("access(all) contract ")
            || source.contains("pub resource ")
            || source.contains("pub fun ")
            || (source.contains('{')
                && (source.contains("\"name\"") || source.contains("\"functions\"")))
    }
}

/// Cadence exporter
pub struct CadenceExporter;

impl CadenceExporter {
    /// Creates a new Cadence exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_to_cadence(
        &self,
        statutes: &[Statute],
        report: &mut ConversionReport,
    ) -> CadenceContract {
        let name = statutes.first();
        let name = name.and_then(|s| s.effect.parameters.get("contract"));
        let name = name.filter(|name| !name.is_empty());
        contract_source::report_other_values(statutes, "contract", report);
        let contract_name =
            Names::new(Syntax::Fun).name(name.map_or("LegalisContract", String::as_str), report);
        let mut names = Names::new(Syntax::Fun);

        let mut functions = Vec::new();
        let mut resources = Vec::new();

        for statute in statutes {
            // Check if this is a resource statute
            if let Some(resource) = statute.effect.parameters.get("resource") {
                resources.push(CadenceResource {
                    name: names.name(resource, report),
                    access: "pub".to_string(),
                    fields: Vec::new(),
                    functions: Vec::new(),
                    interfaces: Vec::new(),
                });
                continue;
            }
            // This is a function statute
            let stated = statute.effect.parameters.get("function");
            let stated = stated.filter(|name| !name.is_empty());
            let function_name = names.name(stated.unwrap_or(&statute.id), report);

            let texts = || {
                statute.preconditions.iter().filter_map(|cond| match cond {
                    Condition::Custom { description } => Some(description.as_str()),
                    _ => None,
                })
            };
            let access = match texts().find_map(|text| text.strip_prefix("Access: ")) {
                Some(access) if is_access(access) => access,
                // One that is not known is lost, and the report says so.
                Some(_) => "access(self)",
                None => {
                    // The importer leaves out `pub`.
                    if stated.is_none() {
                        report.add_warning(format!(
                            "statute '{}' states no access; its function is public",
                            statute.id
                        ));
                    }
                    "pub"
                }
            };
            // Text that is no expression is not written: the report names
            // the condition as lost.
            let pre_conditions = texts()
                .filter_map(|text| {
                    text.strip_prefix("Precondition: ")
                        .or_else(|| text.strip_prefix("Requires: "))
                })
                .filter_map(|text| contract_source::expression(text, Syntax::Fun))
                .collect();

            functions.push(CadenceFunction {
                name: function_name,
                access: access.to_string(),
                parameters: Vec::new(),
                return_type: None,
                pre_conditions,
                post_conditions: Vec::new(),
                documentation: Some(statute.effect.description.clone()),
            });
        }

        CadenceContract {
            name: contract_name,
            resources,
            functions,
            fields: Vec::new(),
            events: Vec::new(),
            init_function: None,
        }
    }

    /// `ids` are the ids of the statutes of the functions.
    fn generate_cadence_source(&self, contract: &CadenceContract, ids: &[&str]) -> String {
        let mut output = String::new();

        // Contract declaration
        output.push_str(&format!("pub contract {} {{\n", contract.name));

        // Resources
        for resource in &contract.resources {
            output.push_str(&format!("\n    pub resource {} {{\n", resource.name));
            output.push_str("        // Resource implementation\n");
            output.push_str("    }\n");
        }

        // Functions
        for (n, func) in contract.functions.iter().enumerate() {
            output.push('\n');

            // Function documentation
            if let Some(doc) = &func.documentation {
                output.push_str(&format!("    /// {}\n", comment_text(doc)));
            }

            if let Some(id) = ids.get(n) {
                output.push_str(&format!("    /// {}\n", contract_source::id_comment(id)));
            }

            // Function signature
            output.push_str(&format!("    {} fun {}()", func.access, func.name));

            // Return type
            if let Some(return_type) = &func.return_type {
                output.push_str(&format!(": {}", return_type));
            }

            output.push_str(" {\n");
            if !func.pre_conditions.is_empty() {
                output.push_str("        pre {\n");
                for pre in &func.pre_conditions {
                    output.push_str(&format!("            {pre}\n"));
                }
                output.push_str("        }\n");
            }
            output.push_str("        // Implementation\n");
            output.push_str("    }\n");
        }

        // Init function
        output.push_str("\n    init() {\n");
        output.push_str("        // Initialize contract\n");
        output.push_str("    }\n");

        output.push_str("}\n");

        output
    }

    /// The source, and what of the statutes had to be changed for it.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Cadence);
        report.statutes_converted = statutes.len();
        if statutes.is_empty() {
            report.add_warning("No statutes to convert");
        }
        let contract = self.convert_to_cadence(statutes, &mut report);
        let ids: Vec<&str> = statutes
            .iter()
            .filter(|s| !s.effect.parameters.contains_key("resource"))
            .map(|s| s.id.as_str())
            .collect();
        Ok((self.generate_cadence_source(&contract, &ids), report))
    }
}

/// Whether `text` is an access modifier.
fn is_access(text: &str) -> bool {
    let inside = text
        .strip_prefix("access(")
        .and_then(|rest| rest.strip_suffix(')'));
    matches!(text, "pub" | "priv" | "pub(set)")
        || inside.is_some_and(|inside| {
            matches!(inside, "all" | "self" | "contract" | "account")
                || inside
                    .split([',', '|'])
                    .all(|name| contract_source::is_identifier(name.trim(), Syntax::Fun))
        })
}

impl Default for CadenceExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for CadenceExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Cadence
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        loss::with_report(statutes, LegalFormat::Cadence, |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        loss::unrepresented(statute, LegalFormat::Cadence, |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cadence_source_parsing() {
        let importer = CadenceImporter::new();

        let source = r#"
        pub contract FlowToken {
            pub resource Vault {
                pub var balance: UFix64
            }

            pub fun createEmptyVault(): @Vault {
            }

            init() {
            }
        }
        "#;

        let contract = importer.parse_cadence_source(source).unwrap();
        assert_eq!(contract.name, "FlowToken");
        assert_eq!(contract.resources.len(), 1);
        assert_eq!(contract.functions.len(), 1);
    }

    #[test]
    fn test_cadence_json_parsing() {
        let importer = CadenceImporter::new();

        let json = r#"{
            "name": "NFTContract",
            "resources": [
                {
                    "name": "NFT",
                    "access": "pub",
                    "fields": [],
                    "functions": [],
                    "interfaces": []
                }
            ],
            "functions": [
                {
                    "name": "mintNFT",
                    "access": "pub",
                    "parameters": [],
                    "return_type": null,
                    "pre_conditions": [],
                    "post_conditions": [],
                    "documentation": "Mint new NFT"
                }
            ],
            "fields": [],
            "events": [],
            "init_function": null
        }"#;

        let contract = importer.parse_cadence(json).unwrap();
        assert_eq!(contract.name, "NFTContract");
        assert_eq!(contract.resources.len(), 1);
        assert_eq!(contract.functions.len(), 1);
    }

    #[test]
    fn test_cadence_import() {
        let importer = CadenceImporter::new();

        let source = r#"
        pub contract Voting {
            pub fun vote() {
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
        assert_eq!(
            statutes[0].effect.parameters.get("blockchain"),
            Some(&"Flow".to_string())
        );
    }

    #[test]
    fn test_cadence_export() {
        let exporter = CadenceExporter::new();

        let mut statute = Statute::new(
            "token_transfer",
            "Token Transfer",
            Effect::new(EffectType::Grant, "Transfer tokens"),
        );
        statute
            .effect
            .parameters
            .insert("contract".to_string(), "FlowToken".to_string());
        statute
            .effect
            .parameters
            .insert("function".to_string(), "transfer".to_string());

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("pub contract FlowToken"));
        assert!(output.contains("pub fun transfer()"));
    }

    #[test]
    fn test_cadence_validate() {
        let importer = CadenceImporter::new();

        assert!(importer.validate("pub contract Test { }"));
        assert!(importer.validate("access(all) contract Test { }"));
        assert!(importer.validate("pub resource NFT { }"));
        assert!(!importer.validate("not cadence code"));
    }
}
