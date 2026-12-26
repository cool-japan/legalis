//! Move (Aptos/Sui) smart contract to legal format conversion.
//!
//! Move is a resource-oriented programming language originally developed for
//! Libra/Diem, now used by Aptos and Sui blockchains. This module extracts
//! legal semantics from:
//! - Modules and their functions
//! - Resources (structs with key/store abilities)
//! - Entry functions (transaction endpoints)
//! - Acquires clauses (resource access)
//! - Abilities (copy, drop, store, key)
//!
//! This module provides bidirectional conversion between Move modules
//! and legalis_core::Statute format.

use crate::contract_source::{self, Names, Syntax, UniqueIds, declarations, title};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropResult, LegalFormat, loss, prose,
};
use legalis_core::text::comment_text;
use legalis_core::{Condition, Effect, EffectType, Statute};
use serde::{Deserialize, Serialize};

/// Move module structure
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveModule {
    /// Module address
    pub address: String,
    /// Module name
    pub name: String,
    /// Module structs
    pub structs: Vec<MoveStruct>,
    /// Module functions
    pub functions: Vec<MoveFunction>,
    /// Module constants
    pub constants: Vec<MoveConstant>,
}

/// Move struct (resource or regular struct)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveStruct {
    /// Struct name
    pub name: String,
    /// Struct abilities (copy, drop, store, key)
    pub abilities: Vec<String>,
    /// Struct fields
    pub fields: Vec<MoveField>,
    /// Whether this is a resource (has key ability)
    pub is_resource: bool,
}

/// Move function
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveFunction {
    /// Function name
    pub name: String,
    /// Visibility (public, public(friend), or module-private)
    pub visibility: String,
    /// Whether this is an entry function
    pub is_entry: bool,
    /// Function parameters
    pub parameters: Vec<MoveParameter>,
    /// Return types
    pub return_types: Vec<String>,
    /// Resources acquired by this function
    pub acquires: Vec<String>,
    /// Function documentation
    pub documentation: Option<String>,
}

/// Move parameter
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveParameter {
    /// Parameter name
    pub name: String,
    /// Parameter type
    pub param_type: String,
}

/// Move field
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveField {
    /// Field name
    pub name: String,
    /// Field type
    pub field_type: String,
}

/// Move constant
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveConstant {
    /// Constant name
    pub name: String,
    /// Constant type
    pub const_type: String,
    /// Constant value
    pub value: String,
}

/// Move importer
pub struct MoveImporter;

impl MoveImporter {
    /// Creates a new Move importer
    pub fn new() -> Self {
        Self
    }

    fn parse_move(&self, source: &str) -> InteropResult<MoveModule> {
        // Try to parse as JSON first (for structured module metadata)
        if let Ok(module) = serde_json::from_str::<MoveModule>(source) {
            return Ok(module);
        }

        // Declarations and `assert!` conditions of a source
        self.parse_move_source(source)
    }

    fn parse_move_source(&self, source: &str) -> InteropResult<MoveModule> {
        let mut module = MoveModule {
            address: String::new(),
            name: String::new(),
            structs: Vec::new(),
            functions: Vec::new(),
            constants: Vec::new(),
        };

        // Extract module declaration
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("module ")
                && let Some(parts) = self.parse_module_declaration(trimmed)
            {
                module.address = parts.0;
                module.name = parts.1;
                break;
            }
        }

        // Extract structs
        let mut in_struct = false;
        for line in source.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("struct ") {
                if let Some(struct_def) = self.parse_struct_declaration(trimmed) {
                    module.structs.push(struct_def);
                    in_struct = true;
                }
            } else if in_struct && trimmed == "}" {
                in_struct = false;
            }
        }

        // Extract the functions that are visible outside the module, and
        // those declared `fun` or `entry fun`.
        for declaration in declarations(source, Syntax::Fun) {
            let has = |word: &str| declaration.modifiers.iter().any(|m| m == word);
            let visibility = visibility_of(&declaration.modifiers);
            let is_entry = has("entry");
            let acquires = match declaration.header.iter().position(|w| w == "acquires") {
                Some(at) => declaration.header.iter().skip(at + 1).cloned().collect(),
                None => Vec::new(),
            };
            // A private function is part of the module only.
            if visibility == "private" && !is_entry {
                continue;
            }
            module.functions.push(MoveFunction {
                name: declaration.name,
                visibility: visibility.to_string(),
                is_entry,
                parameters: declaration
                    .parameters
                    .into_iter()
                    .map(|(name, param_type)| MoveParameter { name, param_type })
                    .collect(),
                return_types: declaration.returns.into_iter().collect(),
                acquires,
                documentation: None,
            });
        }

        Ok(module)
    }

    fn parse_module_declaration(&self, line: &str) -> Option<(String, String)> {
        // Format: "module address::name {"
        let module_start = line.find("module ")? + "module ".len();
        let module_end = line[module_start..].find(|c: char| c == '{' || c.is_whitespace())?;
        let full_name = &line[module_start..module_start + module_end];

        if let Some(separator) = full_name.find("::") {
            let address = full_name[..separator].to_string();
            let name = full_name[separator + 2..].to_string();
            Some((address, name))
        } else {
            Some(("0x1".to_string(), full_name.to_string()))
        }
    }

    fn parse_struct_declaration(&self, line: &str) -> Option<MoveStruct> {
        let struct_start = line.find("struct ")? + "struct ".len();
        let name_end =
            line[struct_start..].find(|c: char| c.is_whitespace() || c == '<' || c == '{')?;
        let name = line[struct_start..struct_start + name_end].to_string();

        let mut abilities = Vec::new();
        if line.contains(" has ") {
            let has_start = line.find(" has ")? + " has ".len();
            if let Some(has_end) = line[has_start..].find(['{', '<']) {
                let abilities_str = &line[has_start..has_start + has_end];
                abilities = abilities_str
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .collect();
            }
        }

        let is_resource = abilities.contains(&"key".to_string());

        Some(MoveStruct {
            name,
            abilities,
            fields: Vec::new(),
            is_resource,
        })
    }

    /// `ids` are the ids that the source states for its functions.
    fn convert_to_statutes(&self, module: &MoveModule, ids: &[Option<String>]) -> Vec<Statute> {
        let mut statutes = Vec::new();
        let mut unique = UniqueIds::default();

        // Convert each function to a statute
        for (n, function) in module.functions.iter().enumerate() {
            let address = module.address.replace("::", "_");
            let module_name = module.name.to_lowercase();
            let statute_id = match ids.get(n) {
                Some(Some(id)) => unique.join(&[id]),
                _ => unique.join(&[&address, &module_name, &function.name.to_lowercase()]),
            };
            let title = title(
                &[&module.address, &module.name]
                    .map(String::as_str)
                    .join("::"),
                &function.name,
            );

            let effect_type = if function.is_entry {
                EffectType::Grant
            } else if !function.return_types.is_empty() {
                EffectType::Custom
            } else {
                EffectType::Grant
            };

            let effect_value = function.documentation.as_deref().unwrap_or(&function.name);

            let mut statute =
                Statute::new(&statute_id, &title, Effect::new(effect_type, effect_value));

            // Add visibility as precondition
            if function.visibility != "public" {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Visibility: {}", function.visibility),
                });
            }

            // Add acquires as preconditions
            for acquire in &function.acquires {
                statute = statute.with_precondition(Condition::Custom {
                    description: format!("Acquires: {}", acquire),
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
            if !function.return_types.is_empty() {
                statute
                    .effect
                    .parameters
                    .insert("returns".to_string(), function.return_types.join(", "));
            }

            // Add module metadata
            statute
                .effect
                .parameters
                .insert("module_address".to_string(), module.address.clone());
            statute
                .effect
                .parameters
                .insert("module_name".to_string(), module.name.clone());
            statute
                .effect
                .parameters
                .insert("function".to_string(), function.name.clone());
            statute
                .effect
                .parameters
                .insert("blockchain".to_string(), "Move".to_string());
            if function.is_entry {
                statute
                    .effect
                    .parameters
                    .insert("entry".to_string(), "true".to_string());
            }

            statutes.push(statute);
        }

        // Convert each resource struct to a statute
        for struct_def in &module.structs {
            if struct_def.is_resource {
                let statute_id = unique.join(&[&format!(
                    "{}_{}_{}",
                    module.address.replace("::", "_"),
                    module.name.to_lowercase(),
                    struct_def.name.to_lowercase()
                )]);
                let title = format!(
                    "{}::{} - Resource: {}",
                    module.address, module.name, struct_def.name
                );

                let mut statute = Statute::new(
                    &statute_id,
                    &title,
                    Effect::new(EffectType::Grant, format!("Resource: {}", struct_def.name)),
                );

                statute
                    .effect
                    .parameters
                    .insert("module_address".to_string(), module.address.clone());
                statute
                    .effect
                    .parameters
                    .insert("module_name".to_string(), module.name.clone());
                statute
                    .effect
                    .parameters
                    .insert("struct".to_string(), struct_def.name.clone());
                statute
                    .effect
                    .parameters
                    .insert("abilities".to_string(), struct_def.abilities.join(", "));
                statute
                    .effect
                    .parameters
                    .insert("blockchain".to_string(), "Move".to_string());

                statutes.push(statute);
            }
        }

        statutes
    }
}

impl Default for MoveImporter {
    fn default() -> Self {
        Self::new()
    }
}

fn visibility_of(modifiers: &[String]) -> &'static str {
    if modifiers.iter().any(|m| m == "public(friend)") {
        "public(friend)"
    } else if modifiers.iter().any(|m| m == "public") {
        "public"
    } else {
        "private"
    }
}

impl FormatImporter for MoveImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Move
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let module = self.parse_move(source)?;
        let mut report = ConversionReport::new(LegalFormat::Move, LegalFormat::Legalis);
        let is_source = serde_json::from_str::<serde::de::IgnoredAny>(source).is_err();
        let read = if is_source {
            contract_source::read(source, Syntax::Fun)
        } else {
            contract_source::Declarations::default()
        };
        read.report_unreadable(&mut report);
        let lines: Vec<usize> = read.functions.iter().map(|d| d.line).collect();
        let mut functions = Vec::new();
        let mut ids = Vec::new();
        let stated = contract_source::stated_ids(source, &lines);
        for (declaration, id) in read.functions.iter().zip(stated) {
            let public = visibility_of(&declaration.modifiers) != "private";
            if public || declaration.modifiers.iter().any(|m| m == "entry") {
                functions.push((declaration.line, Some(ids.len())));
                ids.push(id);
            } else {
                report.add_unsupported(format!("private function: {}", declaration.name));
                functions.push((declaration.line, None));
            }
        }
        let mut statutes = self.convert_to_statutes(&module, &ids);

        if is_source {
            prose::add_guards(
                source,
                &functions,
                |line| {
                    line.strip_prefix("assert!")
                        .map(|guard| guard.trim_end_matches(';').to_string())
                },
                &mut statutes,
                &mut report,
            );
        }
        if statutes.is_empty() {
            crate::check_marks(self, source)?;
        }
        report.statutes_converted = statutes.len();

        if module.structs.is_empty() && module.functions.is_empty() {
            report.add_warning("Module has no structs or functions");
        }

        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("module ")
            || source.contains("struct ") && source.contains(" has ")
            || source.contains(" acquires ")
            || source.contains("public entry ")
            || (source.contains('{')
                && (source.contains("\"name\"") || source.contains("\"functions\"")))
    }
}

/// Move exporter
pub struct MoveExporter;

impl MoveExporter {
    /// Creates a new Move exporter
    pub fn new() -> Self {
        Self
    }

    fn convert_to_move(&self, statutes: &[Statute], report: &mut ConversionReport) -> MoveModule {
        let first = |key: &str| {
            let parameters = statutes.first().map(|s| &s.effect.parameters);
            let value = parameters.and_then(|p| p.get(key));
            value.filter(|value| !value.is_empty())
        };
        contract_source::report_other_values(statutes, "module_address", report);
        contract_source::report_other_values(statutes, "module_name", report);
        let module_address = first("module_address").map_or("0x1", String::as_str);
        let is_address = module_address
            .strip_prefix("0x")
            .is_some_and(|hex| !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()))
            || contract_source::is_identifier(module_address, Syntax::Fun);
        let module_address = if is_address {
            module_address
        } else {
            report.add_unsupported(format!(
                "'{}' is no module address; 0x1 is written",
                crate::condition_expr::excerpt(module_address)
            ));
            "0x1"
        };
        let module_name = Names::new(Syntax::Fun).name(
            first("module_name").map_or("LegalisModule", String::as_str),
            report,
        );
        let mut names = Names::new(Syntax::Fun);

        let mut functions = Vec::new();
        let mut structs = Vec::new();

        for statute in statutes {
            // Check if this is a resource statute
            if let Some(struct_name) = statute.effect.parameters.get("struct") {
                let abilities = statute.effect.parameters.get("abilities");
                let abilities = abilities.map_or("key, store", String::as_str);
                let (known, unknown): (Vec<&str>, Vec<&str>) = abilities
                    .split(',')
                    .map(str::trim)
                    .filter(|ability| !ability.is_empty())
                    .partition(|a| matches!(*a, "copy" | "drop" | "store" | "key"));
                for ability in unknown {
                    report.add_unsupported(format!(
                        "'{}' is no ability of a struct (statute '{}')",
                        crate::condition_expr::excerpt(ability),
                        statute.id
                    ));
                }
                structs.push(MoveStruct {
                    name: names.name(struct_name, report),
                    is_resource: known.contains(&"key"),
                    abilities: known.into_iter().map(str::to_string).collect(),
                    fields: Vec::new(),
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
            let visibility = match texts().find_map(|text| text.strip_prefix("Visibility: ")) {
                Some(known @ ("public" | "public(friend)")) => known,
                Some(_) => "private",
                None => {
                    // The importer leaves out `public`.
                    if stated.is_none() {
                        report.add_warning(format!(
                            "statute '{}' states no visibility; its function is public",
                            statute.id
                        ));
                    }
                    "public"
                }
            };
            // Text that is no name of a struct is not written: the report
            // names the condition as lost.
            let acquires = texts()
                .filter_map(|text| text.strip_prefix("Acquires: "))
                .filter(|text| {
                    let mut parts = text.split("::");
                    parts.all(|part| contract_source::is_identifier(part, Syntax::Fun))
                })
                .map(str::to_string)
                .collect();
            let entry = statute.effect.parameters.get("entry");

            functions.push(MoveFunction {
                name: function_name,
                visibility: visibility.to_string(),
                is_entry: entry.is_some_and(|v| v == "true"),
                parameters: Vec::new(),
                return_types: Vec::new(),
                acquires,
                documentation: Some(statute.effect.description.clone()),
            });
        }

        MoveModule {
            address: module_address.to_string(),
            name: module_name,
            structs,
            functions,
            constants: Vec::new(),
        }
    }

    /// `ids` are the ids of the statutes of the functions.
    fn generate_move_source(&self, module: &MoveModule, ids: &[&str]) -> String {
        let mut output = String::new();

        // Module declaration
        output.push_str(&format!("module {}::{} {{\n", module.address, module.name));

        // Structs
        for struct_def in &module.structs {
            output.push_str(&format!("\n    struct {}", struct_def.name));
            if !struct_def.abilities.is_empty() {
                output.push_str(&format!(" has {}", struct_def.abilities.join(", ")));
            }
            output.push_str(" {\n");
            output.push_str("        // Fields\n");
            output.push_str("    }\n");
        }

        // Functions
        for (n, func) in module.functions.iter().enumerate() {
            output.push('\n');

            // Function documentation
            if let Some(doc) = &func.documentation {
                output.push_str(&format!("    /// {}\n", comment_text(doc)));
            }

            if let Some(id) = ids.get(n) {
                output.push_str(&format!("    /// {}\n", contract_source::id_comment(id)));
            }

            // Function signature
            output.push_str("    ");
            if func.visibility == "public" {
                output.push_str("public ");
            } else if func.visibility == "public(friend)" {
                output.push_str("public(friend) ");
            }

            if func.is_entry {
                output.push_str("entry ");
            }

            output.push_str(&format!("fun {}()", func.name));

            // Acquires
            if !func.acquires.is_empty() {
                output.push_str(&format!(" acquires {}", func.acquires.join(", ")));
            }

            output.push_str(" {\n");
            output.push_str("        // Implementation\n");
            output.push_str("    }\n");
        }

        output.push_str("}\n");

        output
    }

    /// The source, and what of the statutes had to be changed for it.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Move);
        report.statutes_converted = statutes.len();
        if statutes.is_empty() {
            report.add_warning("No statutes to convert");
        }
        let module = self.convert_to_move(statutes, &mut report);
        let ids: Vec<&str> = statutes
            .iter()
            .filter(|s| !s.effect.parameters.contains_key("struct"))
            .map(|s| s.id.as_str())
            .collect();
        Ok((self.generate_move_source(&module, &ids), report))
    }
}

impl Default for MoveExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatExporter for MoveExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Move
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        loss::with_report(statutes, LegalFormat::Move, |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        loss::unrepresented(statute, LegalFormat::Move, |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_move_source_parsing() {
        let importer = MoveImporter::new();

        let source = r#"
        module 0x1::Coin {
            struct Coin has key, store {
                value: u64
            }

            public entry fun transfer() {
            }

            public fun balance() acquires Coin {
            }
        }
        "#;

        let module = importer.parse_move_source(source).unwrap();
        assert_eq!(module.address, "0x1");
        assert_eq!(module.name, "Coin");
        assert_eq!(module.structs.len(), 1);
        assert_eq!(module.functions.len(), 2);
    }

    #[test]
    fn test_move_json_parsing() {
        let importer = MoveImporter::new();

        let json = r#"{
            "address": "0x1",
            "name": "Token",
            "structs": [
                {
                    "name": "Token",
                    "abilities": ["key", "store"],
                    "fields": [],
                    "is_resource": true
                }
            ],
            "functions": [
                {
                    "name": "mint",
                    "visibility": "public",
                    "is_entry": true,
                    "parameters": [],
                    "return_types": [],
                    "acquires": [],
                    "documentation": "Mint tokens"
                }
            ],
            "constants": []
        }"#;

        let module = importer.parse_move(json).unwrap();
        assert_eq!(module.name, "Token");
        assert_eq!(module.structs.len(), 1);
        assert_eq!(module.functions.len(), 1);
    }

    #[test]
    fn test_move_import() {
        let importer = MoveImporter::new();

        let source = r#"
        module 0x1::Voting {
            public entry fun vote() {
            }
        }
        "#;

        let (statutes, report) = importer.import(source).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(!statutes.is_empty());
        assert_eq!(
            statutes[0].effect.parameters.get("module_name"),
            Some(&"Voting".to_string())
        );
        assert_eq!(
            statutes[0].effect.parameters.get("blockchain"),
            Some(&"Move".to_string())
        );
    }

    #[test]
    fn test_move_export() {
        let exporter = MoveExporter::new();

        let mut statute = Statute::new(
            "token_transfer",
            "Token Transfer",
            Effect::new(EffectType::Grant, "Transfer tokens"),
        );
        statute
            .effect
            .parameters
            .insert("module_address".to_string(), "0x1".to_string());
        statute
            .effect
            .parameters
            .insert("module_name".to_string(), "Coin".to_string());
        statute
            .effect
            .parameters
            .insert("function".to_string(), "transfer".to_string());
        statute
            .effect
            .parameters
            .insert("entry".to_string(), "true".to_string());

        let (output, report) = exporter.export(&[statute]).unwrap();
        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("module 0x1::Coin"));
        assert!(output.contains("public entry fun transfer()"));
    }

    #[test]
    fn test_move_validate() {
        let importer = MoveImporter::new();

        assert!(importer.validate("module 0x1::Test { }"));
        assert!(importer.validate("struct Token has key, store { }"));
        assert!(importer.validate("public entry fun mint() { }"));
        assert!(!importer.validate("not move code"));
    }
}
