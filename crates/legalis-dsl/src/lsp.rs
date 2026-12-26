//! Language Server Protocol (LSP) implementation for Legalis DSL.
//!
//! This module provides LSP support for the Legalis DSL, enabling features like:
//! - Real-time syntax error diagnostics
//! - Hover information for keywords and statutes
//! - Code completion for keywords
//! - Document symbols navigation

use crate::{DslError, LegalDslParser};
use std::collections::HashMap;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer, LspService, Server};

/// The Legalis LSP backend.
pub struct LegalisLspBackend {
    client: Client,
    document_map: tokio::sync::RwLock<HashMap<String, String>>,
}

impl LegalisLspBackend {
    /// Creates a new LSP backend.
    pub fn new(client: Client) -> Self {
        Self {
            client,
            document_map: tokio::sync::RwLock::new(HashMap::new()),
        }
    }

    /// Parses a document and returns diagnostics.
    async fn validate_document(&self, _uri: &Url, text: &str) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let parser = LegalDslParser::new();

        match parser.parse_document(text) {
            Ok(_doc) => {
                // Document parsed successfully
                // Check for warnings
                for warning in parser.warnings() {
                    let diagnostic = Diagnostic {
                        range: Range {
                            start: Position {
                                line: (warning.location().line.saturating_sub(1)) as u32,
                                character: (warning.location().column.saturating_sub(1)) as u32,
                            },
                            end: Position {
                                line: (warning.location().line.saturating_sub(1)) as u32,
                                character: (warning.location().column + 10) as u32,
                            },
                        },
                        severity: Some(DiagnosticSeverity::WARNING),
                        code: None,
                        source: Some("legalis-dsl".to_string()),
                        message: format!("{}", warning),
                        related_information: None,
                        tags: None,
                        code_description: None,
                        data: None,
                    };
                    diagnostics.push(diagnostic);
                }
            }
            Err(e) => {
                // Parse error occurred
                let (line, column, message) = match &e {
                    DslError::ParseError { location, message } => {
                        if let Some(loc) = location {
                            (loc.line, loc.column, message.clone())
                        } else {
                            (1, 1, message.clone())
                        }
                    }
                    DslError::SyntaxError {
                        location, message, ..
                    } => (location.line, location.column, message.clone()),
                    DslError::UndefinedReference { location, name, .. } => (
                        location.line,
                        location.column,
                        format!("Undefined reference: {}", name),
                    ),
                    DslError::UnclosedComment(location) => {
                        if let Some(loc) = location {
                            (loc.line, loc.column, "Unclosed comment".to_string())
                        } else {
                            (1, 1, "Unclosed comment".to_string())
                        }
                    }
                    _ => (1, 1, format!("{}", e)),
                };

                let diagnostic = Diagnostic {
                    range: Range {
                        start: Position {
                            line: (line.saturating_sub(1)) as u32,
                            character: (column.saturating_sub(1)) as u32,
                        },
                        end: Position {
                            line: (line.saturating_sub(1)) as u32,
                            character: (column + 10) as u32,
                        },
                    },
                    severity: Some(DiagnosticSeverity::ERROR),
                    code: None,
                    source: Some("legalis-dsl".to_string()),
                    message,
                    related_information: None,
                    tags: None,
                    code_description: None,
                    data: None,
                };
                diagnostics.push(diagnostic);
            }
        }

        diagnostics
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for LegalisLspBackend {
    async fn initialize(&self, _: InitializeParams) -> Result<InitializeResult> {
        Ok(InitializeResult {
            server_info: Some(ServerInfo {
                name: "legalis-lsp".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Kind(
                    TextDocumentSyncKind::FULL,
                )),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                completion_provider: Some(CompletionOptions {
                    resolve_provider: Some(false),
                    trigger_characters: Some(vec![" ".to_string(), "\n".to_string()]),
                    ..Default::default()
                }),
                document_symbol_provider: Some(OneOf::Left(true)),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                document_formatting_provider: Some(OneOf::Left(true)),
                ..Default::default()
            },
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        self.client
            .log_message(MessageType::INFO, "Legalis LSP server initialized")
            .await;
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let uri = params.text_document.uri.to_string();
        let text = params.text_document.text;

        // Store document
        self.document_map
            .write()
            .await
            .insert(uri.clone(), text.clone());

        // Validate and send diagnostics
        let diagnostics = self
            .validate_document(&params.text_document.uri, &text)
            .await;
        self.client
            .publish_diagnostics(params.text_document.uri, diagnostics, None)
            .await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri.to_string();
        if let Some(change) = params.content_changes.first() {
            let text = change.text.clone();

            // Update document
            self.document_map
                .write()
                .await
                .insert(uri.clone(), text.clone());

            // Validate and send diagnostics
            let diagnostics = self
                .validate_document(&params.text_document.uri, &text)
                .await;
            self.client
                .publish_diagnostics(params.text_document.uri, diagnostics, None)
                .await;
        }
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri.to_string();
        self.document_map.write().await.remove(&uri);
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let uri = params
            .text_document_position_params
            .text_document
            .uri
            .to_string();
        let position = params.text_document_position_params.position;

        let doc_map = self.document_map.read().await;
        if let Some(text) = doc_map.get(&uri) {
            // Get the word at cursor position
            let lines: Vec<&str> = text.lines().collect();
            if let Some(line) = lines.get(position.line as usize) {
                let word = get_word_at_position(line, position.character as usize);

                let hover_text = match word.to_uppercase().as_str() {
                    "STATUTE" => "Defines a legal statute with conditions and effects.",
                    "WHEN" => "Specifies conditions that must be met for the statute to apply.",
                    "THEN" => "Defines the effect or outcome when conditions are satisfied.",
                    "UNLESS" => "Specifies negative conditions (inverted WHEN).",
                    "REQUIRES" => "Declares dependencies on other statutes.",
                    "DISCRETION" => "Describes discretionary enforcement or interpretation.",
                    "EXCEPTION" => "Defines exception cases to the main rule.",
                    "AMENDMENT" => "Tracks amendments to other statutes.",
                    "SUPERSEDES" => "Indicates this statute replaces older statutes.",
                    "DEFAULT" => "Specifies default values for attributes.",
                    "AND" => "Logical AND operator for combining conditions.",
                    "OR" => "Logical OR operator for combining conditions.",
                    "NOT" => "Logical NOT operator for negating conditions.",
                    "HAS" => "Checks if an entity has a specific attribute.",
                    "BETWEEN" => "Range operator (e.g., AGE BETWEEN 18 AND 65).",
                    "IN" => "Set membership operator (e.g., status IN (\"active\", \"pending\")).",
                    "LIKE" => "Pattern matching operator for strings.",
                    "MATCHES" => "Regular expression pattern matching.",
                    "IN_RANGE" => "Numeric range with inclusive/exclusive bounds.",
                    "GRANT" => "Grants a right or permission.",
                    "REVOKE" => "Revokes a right or permission.",
                    "OBLIGATION" => "Imposes a duty or requirement.",
                    "PROHIBITION" => "Forbids an action.",
                    "TRANSFER" | "MONETARY" | "MONETARY_TRANSFER" => {
                        "Pays an amount: TRANSFER \"...\" WITH amount = \"350.50\", currency = \"EUR\"."
                    }
                    "STATUS" | "STATUS_CHANGE" => "Changes a status.",
                    "JURISDICTION" => "Specifies the geographic or legal jurisdiction.",
                    "VERSION" => "Specifies the version number of the statute.",
                    "EFFECTIVE_DATE" => "Date when the statute takes effect.",
                    "EXPIRY_DATE" => "Date when the statute expires (sunset clause).",
                    "AGE" => "Built-in attribute for age-based conditions.",
                    "INCOME" => "Built-in attribute for income-based conditions.",
                    _ => return Ok(None),
                };

                return Ok(Some(Hover {
                    contents: HoverContents::Scalar(MarkedString::String(hover_text.to_string())),
                    range: None,
                }));
            }
        }

        Ok(None)
    }

    async fn completion(&self, _params: CompletionParams) -> Result<Option<CompletionResponse>> {
        let keywords = vec![
            "STATUTE",
            "WHEN",
            "UNLESS",
            "REQUIRES",
            "THEN",
            "DISCRETION",
            "EXCEPTION",
            "AMENDMENT",
            "SUPERSEDES",
            "DEFAULT",
            "AND",
            "OR",
            "NOT",
            "HAS",
            "BETWEEN",
            "IN",
            "LIKE",
            "MATCHES",
            "IN_RANGE",
            "NOT_IN_RANGE",
            "GRANT",
            "REVOKE",
            "OBLIGATION",
            "PROHIBITION",
            "TRANSFER",
            "STATUS_CHANGE",
            "WITH",
            "JURISDICTION",
            "VERSION",
            "EFFECTIVE_DATE",
            "EXPIRY_DATE",
            "AGE",
            "INCOME",
        ];

        let completions: Vec<CompletionItem> = keywords
            .iter()
            .map(|&keyword| CompletionItem {
                label: keyword.to_string(),
                kind: Some(CompletionItemKind::KEYWORD),
                detail: Some(get_keyword_detail(keyword)),
                ..Default::default()
            })
            .collect();

        Ok(Some(CompletionResponse::Array(completions)))
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri.to_string();

        let doc_map = self.document_map.read().await;
        if let Some(text) = doc_map.get(&uri) {
            let parser = LegalDslParser::new();
            if let Ok(doc) = parser.parse_document(text) {
                let mut symbols = Vec::new();

                for statute in doc.statutes {
                    #[allow(deprecated)]
                    let symbol = DocumentSymbol {
                        name: statute.id.clone(),
                        detail: Some(statute.title.clone()),
                        kind: SymbolKind::CLASS,
                        tags: None,
                        deprecated: None,
                        range: Range::default(), // Would need source location tracking
                        selection_range: Range::default(),
                        children: None,
                    };
                    symbols.push(symbol);
                }

                return Ok(Some(DocumentSymbolResponse::Nested(symbols)));
            }
        }

        Ok(None)
    }

    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        let uri = params.text_document.uri.to_string();
        let mut actions = Vec::new();

        // Get diagnostics for this document
        let doc_map = self.document_map.read().await;
        if let Some(text) = doc_map.get(&uri) {
            let parser = LegalDslParser::new();
            let _ = parser.parse_document(text);

            // Generate quick fixes for deprecated syntax warnings
            for warning in parser.warnings() {
                if let crate::DslWarning::DeprecatedSyntax {
                    location,
                    old_syntax,
                    new_syntax,
                    ..
                } = warning
                {
                    let line_idx = location.line.saturating_sub(1);
                    if let Some(line) = text.lines().nth(line_idx) {
                        // Create a code action to replace deprecated syntax
                        if let Some(start_col) = line.find(&old_syntax) {
                            let range = Range {
                                start: Position {
                                    line: line_idx as u32,
                                    character: start_col as u32,
                                },
                                end: Position {
                                    line: line_idx as u32,
                                    character: (start_col + old_syntax.len()) as u32,
                                },
                            };

                            let edit = TextEdit {
                                range,
                                new_text: new_syntax.clone(),
                            };

                            let mut changes = HashMap::new();
                            changes.insert(params.text_document.uri.clone(), vec![edit]);

                            let workspace_edit = WorkspaceEdit {
                                changes: Some(changes),
                                document_changes: None,
                                change_annotations: None,
                            };

                            let action = CodeAction {
                                title: format!("Replace '{}' with '{}'", old_syntax, new_syntax),
                                kind: Some(CodeActionKind::QUICKFIX),
                                diagnostics: None,
                                edit: Some(workspace_edit),
                                command: None,
                                is_preferred: Some(true),
                                disabled: None,
                                data: None,
                            };

                            actions.push(CodeActionOrCommand::CodeAction(action));
                        }
                    }
                }
            }
        }

        if actions.is_empty() {
            Ok(None)
        } else {
            Ok(Some(actions))
        }
    }

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        let uri = params.text_document.uri.to_string();

        let doc_map = self.document_map.read().await;
        if let Some(text) = doc_map.get(&uri) {
            let parser = LegalDslParser::new();
            if let Ok(doc) = parser.parse_document(text) {
                // Use the pretty-printer to format the document
                let formatted = crate::format_document(&doc);

                // Create a single edit that replaces the entire document
                let lines: Vec<&str> = text.lines().collect();
                let last_line = lines.len().saturating_sub(1);
                let last_char = lines.last().map(|l| l.len()).unwrap_or(0);

                let edit = TextEdit {
                    range: Range {
                        start: Position {
                            line: 0,
                            character: 0,
                        },
                        end: Position {
                            line: last_line as u32,
                            character: last_char as u32,
                        },
                    },
                    new_text: formatted,
                };

                return Ok(Some(vec![edit]));
            }
        }

        Ok(None)
    }

    /// Provides semantic tokens for syntax highlighting (v0.1.7)
    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri.to_string();
        let doc_map = self.document_map.read().await;

        if let Some(text) = doc_map.get(&uri) {
            let parser = LegalDslParser::new();
            if let Ok(document) = parser.parse_document(text) {
                let mut tokens = Vec::new();
                let mut prev_line = 0;
                let mut prev_char = 0;

                // Generate semantic tokens for statutes (using placeholder positions)
                for statute in &document.statutes {
                    let line: u32 = 0;
                    let char: u32 = 0;
                    tokens.push(SemanticToken {
                        delta_line: line.saturating_sub(prev_line),
                        delta_start: if line == prev_line {
                            char.saturating_sub(prev_char)
                        } else {
                            char
                        },
                        length: statute.id.len() as u32,
                        token_type: 0,
                        token_modifiers_bitset: 0,
                    });
                    prev_line = line;
                    prev_char = char;
                }

                return Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
                    result_id: None,
                    data: tokens,
                })));
            }
        }

        Ok(None)
    }

    /// Provides inlay hints for inferred types (v0.1.7)
    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri.to_string();
        let doc_map = self.document_map.read().await;

        if let Some(text) = doc_map.get(&uri) {
            let parser = LegalDslParser::new();
            if let Ok(_document) = parser.parse_document(text) {
                // Example: Add type hints (would be enhanced with actual type inference)
                let hints = vec![InlayHint {
                    position: Position {
                        line: 5,
                        character: 20,
                    },
                    label: InlayHintLabel::String(": Integer".to_string()),
                    kind: Some(InlayHintKind::TYPE),
                    text_edits: None,
                    tooltip: None,
                    padding_left: None,
                    padding_right: None,
                    data: None,
                }];

                return Ok(Some(hints));
            }
        }

        Ok(None)
    }

    /// Provides code lens for statute references count (v0.1.7)
    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let uri = params.text_document.uri.to_string();
        let doc_map = self.document_map.read().await;

        if let Some(text) = doc_map.get(&uri) {
            let parser = LegalDslParser::new();
            if let Ok(document) = parser.parse_document(text) {
                let mut lenses = Vec::new();

                // Count references for each statute
                let mut reference_counts: HashMap<String, usize> = HashMap::new();
                for statute in &document.statutes {
                    for required in &statute.requires {
                        *reference_counts.entry(required.clone()).or_insert(0) += 1;
                    }
                    for superseded in &statute.supersedes {
                        *reference_counts.entry(superseded.clone()).or_insert(0) += 1;
                    }
                }

                // Create code lens for each statute
                for (id, count) in reference_counts {
                    lenses.push(CodeLens {
                        range: Range {
                            start: Position {
                                line: 0,
                                character: 0,
                            },
                            end: Position {
                                line: 0,
                                character: 0,
                            },
                        },
                        command: Some(Command {
                            title: format!("{} references", count),
                            command: "legalis.showReferences".to_string(),
                            arguments: Some(vec![serde_json::json!(id)]),
                        }),
                        data: None,
                    });
                }

                return Ok(Some(lenses));
            }
        }

        Ok(None)
    }

    /// Provides signature help for condition constructors (v0.1.7)
    async fn signature_help(&self, _params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        // Provide signature help for common condition patterns
        let signatures = vec![
            SignatureInformation {
                label: "WHEN field operator value".to_string(),
                documentation: Some(Documentation::String(
                    "Creates a conditional expression".to_string(),
                )),
                parameters: Some(vec![
                    ParameterInformation {
                        label: ParameterLabel::Simple("field".to_string()),
                        documentation: Some(Documentation::String(
                            "The field to compare".to_string(),
                        )),
                    },
                    ParameterInformation {
                        label: ParameterLabel::Simple("operator".to_string()),
                        documentation: Some(Documentation::String(
                            "Comparison operator (=, !=, <, >, etc.)".to_string(),
                        )),
                    },
                    ParameterInformation {
                        label: ParameterLabel::Simple("value".to_string()),
                        documentation: Some(Documentation::String(
                            "The value to compare against".to_string(),
                        )),
                    },
                ]),
                active_parameter: None,
            },
            SignatureInformation {
                label: "WHEN field BETWEEN min AND max".to_string(),
                documentation: Some(Documentation::String(
                    "Creates a range condition".to_string(),
                )),
                parameters: Some(vec![
                    ParameterInformation {
                        label: ParameterLabel::Simple("field".to_string()),
                        documentation: Some(Documentation::String(
                            "The field to check".to_string(),
                        )),
                    },
                    ParameterInformation {
                        label: ParameterLabel::Simple("min".to_string()),
                        documentation: Some(Documentation::String(
                            "Minimum value (inclusive)".to_string(),
                        )),
                    },
                    ParameterInformation {
                        label: ParameterLabel::Simple("max".to_string()),
                        documentation: Some(Documentation::String(
                            "Maximum value (inclusive)".to_string(),
                        )),
                    },
                ]),
                active_parameter: None,
            },
        ];

        Ok(Some(SignatureHelp {
            signatures,
            active_signature: Some(0),
            active_parameter: None,
        }))
    }

    /// Workspace symbol search across multiple files.
    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        let query = params.query.to_lowercase();
        let mut symbols = Vec::new();

        // Search through all documents in the workspace
        let documents = self.document_map.read().await;
        for (uri_str, text) in documents.iter() {
            let parser = LegalDslParser::new();
            if let Ok(doc) = parser.parse_document(text) {
                for statute in &doc.statutes {
                    // Match statute ID or title
                    if statute.id.to_lowercase().contains(&query)
                        || statute.title.to_lowercase().contains(&query)
                    {
                        #[allow(deprecated)]
                        symbols.push(SymbolInformation {
                            name: statute.id.clone(),
                            kind: SymbolKind::FUNCTION,
                            tags: None,
                            deprecated: None,
                            location: Location {
                                uri: Url::parse(uri_str).unwrap_or_else(|_| {
                                    Url::parse("file:///")
                                        .expect("invariant: file:/// is a valid URL")
                                }),
                                range: Range {
                                    start: Position {
                                        line: 0,
                                        character: 0,
                                    },
                                    end: Position {
                                        line: 0,
                                        character: statute.id.len() as u32,
                                    },
                                },
                            },
                            container_name: Some(statute.title.clone()),
                        });
                    }
                }
            }
        }

        Ok(if symbols.is_empty() {
            None
        } else {
            Some(symbols)
        })
    }

    /// Prepare call hierarchy for statute references.
    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let documents = self.document_map.read().await;
        if let Some(text) = documents.get(uri.as_str()) {
            let parser = LegalDslParser::new();
            if let Ok(doc) = parser.parse_document(text) {
                // Find statute at position (return first match)
                if let Some(statute) = doc.statutes.first() {
                    let item = CallHierarchyItem {
                        name: statute.id.clone(),
                        kind: SymbolKind::FUNCTION,
                        tags: None,
                        detail: Some(statute.title.clone()),
                        uri: uri.clone(),
                        range: Range {
                            start: position,
                            end: Position {
                                line: position.line,
                                character: position.character + statute.id.len() as u32,
                            },
                        },
                        selection_range: Range {
                            start: position,
                            end: Position {
                                line: position.line,
                                character: position.character + statute.id.len() as u32,
                            },
                        },
                        data: None,
                    };
                    return Ok(Some(vec![item]));
                }
            }
        }

        Ok(None)
    }

    /// Find incoming calls (who references this statute).
    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        let target_name = params.item.name;
        let mut calls = Vec::new();

        let documents = self.document_map.read().await;
        for (uri_str, text) in documents.iter() {
            let parser = LegalDslParser::new();
            if let Ok(doc) = parser.parse_document(text) {
                for statute in &doc.statutes {
                    // Check if this statute requires or supersedes the target
                    if statute.requires.contains(&target_name)
                        || statute.supersedes.contains(&target_name)
                    {
                        let from_item = CallHierarchyItem {
                            name: statute.id.clone(),
                            kind: SymbolKind::FUNCTION,
                            tags: None,
                            detail: Some(statute.title.clone()),
                            uri: Url::parse(uri_str).unwrap_or_else(|_| {
                                Url::parse("file:///").expect("invariant: file:/// is a valid URL")
                            }),
                            range: Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: statute.id.len() as u32,
                                },
                            },
                            selection_range: Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: statute.id.len() as u32,
                                },
                            },
                            data: None,
                        };

                        calls.push(CallHierarchyIncomingCall {
                            from: from_item,
                            from_ranges: vec![Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: statute.id.len() as u32,
                                },
                            }],
                        });
                    }
                }
            }
        }

        Ok(if calls.is_empty() { None } else { Some(calls) })
    }

    /// Find outgoing calls (what does this statute reference).
    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        let source_name = params.item.name;
        let uri = params.item.uri;
        let mut calls = Vec::new();

        let documents = self.document_map.read().await;
        if let Some(text) = documents.get(uri.as_str()) {
            let parser = LegalDslParser::new();
            if let Ok(doc) = parser.parse_document(text) {
                // Find the source statute
                if let Some(statute) = doc.statutes.iter().find(|s| s.id == source_name) {
                    // Add requires references
                    for req in &statute.requires {
                        let to_item = CallHierarchyItem {
                            name: req.clone(),
                            kind: SymbolKind::FUNCTION,
                            tags: None,
                            detail: Some("Required statute".to_string()),
                            uri: uri.clone(),
                            range: Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: req.len() as u32,
                                },
                            },
                            selection_range: Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: req.len() as u32,
                                },
                            },
                            data: None,
                        };

                        calls.push(CallHierarchyOutgoingCall {
                            to: to_item,
                            from_ranges: vec![Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: req.len() as u32,
                                },
                            }],
                        });
                    }

                    // Add supersedes references
                    for sup in &statute.supersedes {
                        let to_item = CallHierarchyItem {
                            name: sup.clone(),
                            kind: SymbolKind::FUNCTION,
                            tags: None,
                            detail: Some("Superseded statute".to_string()),
                            uri: uri.clone(),
                            range: Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: sup.len() as u32,
                                },
                            },
                            selection_range: Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: sup.len() as u32,
                                },
                            },
                            data: None,
                        };

                        calls.push(CallHierarchyOutgoingCall {
                            to: to_item,
                            from_ranges: vec![Range {
                                start: Position {
                                    line: 0,
                                    character: 0,
                                },
                                end: Position {
                                    line: 0,
                                    character: sup.len() as u32,
                                },
                            }],
                        });
                    }
                }
            }
        }

        Ok(if calls.is_empty() { None } else { Some(calls) })
    }

    /// Prepare type hierarchy for condition types.
    async fn prepare_type_hierarchy(
        &self,
        params: TypeHierarchyPrepareParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let documents = self.document_map.read().await;
        if let Some(text) = documents.get(uri.as_str()) {
            let lines: Vec<&str> = text.lines().collect();
            if let Some(line) = lines.get(position.line as usize) {
                // Simple type detection based on keywords
                let type_name = if line.contains("Comparison") {
                    "ComparisonCondition"
                } else if line.contains("BETWEEN") {
                    "RangeCondition"
                } else if line.contains("IN") {
                    "SetCondition"
                } else if line.contains("HAS") {
                    "AttributeCondition"
                } else {
                    "Condition"
                };

                let item = TypeHierarchyItem {
                    name: type_name.to_string(),
                    kind: SymbolKind::CLASS,
                    tags: None,
                    detail: Some("Condition type".to_string()),
                    uri: uri.clone(),
                    range: Range {
                        start: position,
                        end: Position {
                            line: position.line,
                            character: position.character + type_name.len() as u32,
                        },
                    },
                    selection_range: Range {
                        start: position,
                        end: Position {
                            line: position.line,
                            character: position.character + type_name.len() as u32,
                        },
                    },
                    data: None,
                };

                return Ok(Some(vec![item]));
            }
        }

        Ok(None)
    }

    /// Provide linked editing ranges for rename refactoring.
    async fn linked_editing_range(
        &self,
        params: LinkedEditingRangeParams,
    ) -> Result<Option<LinkedEditingRanges>> {
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;

        let documents = self.document_map.read().await;
        if let Some(text) = documents.get(uri.as_str()) {
            let lines: Vec<&str> = text.lines().collect();
            if let Some(line) = lines.get(position.line as usize) {
                let word = get_word_at_position(line, position.character as usize);

                if !word.is_empty() {
                    let mut ranges = Vec::new();

                    // Find all occurrences of the word in the document
                    for (line_idx, line_text) in lines.iter().enumerate() {
                        let mut start_pos = 0;
                        while let Some(pos) = line_text[start_pos..].find(word.as_str()) {
                            let actual_pos = start_pos + pos;
                            ranges.push(Range {
                                start: Position {
                                    line: line_idx as u32,
                                    character: actual_pos as u32,
                                },
                                end: Position {
                                    line: line_idx as u32,
                                    character: (actual_pos + word.len()) as u32,
                                },
                            });
                            start_pos = actual_pos + word.len();
                        }
                    }

                    if !ranges.is_empty() {
                        return Ok(Some(LinkedEditingRanges {
                            ranges,
                            word_pattern: None,
                        }));
                    }
                }
            }
        }

        Ok(None)
    }

    /// Provide selection ranges for smart selection.
    async fn selection_range(
        &self,
        params: SelectionRangeParams,
    ) -> Result<Option<Vec<SelectionRange>>> {
        let uri = params.text_document.uri;
        let mut selection_ranges = Vec::new();

        let documents = self.document_map.read().await;
        if let Some(text) = documents.get(uri.as_str()) {
            let lines: Vec<&str> = text.lines().collect();

            for position in params.positions {
                if let Some(line) = lines.get(position.line as usize) {
                    // Build selection hierarchy: word -> line -> block -> document
                    let word = get_word_at_position(line, position.character as usize);
                    let word_start = line.find(word.as_str()).unwrap_or(0);

                    // Document level (outermost)
                    let document_range = SelectionRange {
                        range: Range {
                            start: Position {
                                line: 0,
                                character: 0,
                            },
                            end: Position {
                                line: lines.len().saturating_sub(1) as u32,
                                character: lines.last().map_or(0, |l| l.len()) as u32,
                            },
                        },
                        parent: None,
                    };

                    // Line level
                    let line_range = SelectionRange {
                        range: Range {
                            start: Position {
                                line: position.line,
                                character: 0,
                            },
                            end: Position {
                                line: position.line,
                                character: line.len() as u32,
                            },
                        },
                        parent: Some(Box::new(document_range)),
                    };

                    // Word level (innermost)
                    let word_range = SelectionRange {
                        range: Range {
                            start: Position {
                                line: position.line,
                                character: word_start as u32,
                            },
                            end: Position {
                                line: position.line,
                                character: (word_start + word.len()) as u32,
                            },
                        },
                        parent: Some(Box::new(line_range)),
                    };

                    selection_ranges.push(word_range);
                }
            }
        }

        Ok(if selection_ranges.is_empty() {
            None
        } else {
            Some(selection_ranges)
        })
    }
}

/// Gets the word at a specific position in a line.
fn get_word_at_position(line: &str, char_pos: usize) -> String {
    let chars: Vec<char> = line.chars().collect();
    if char_pos >= chars.len() {
        return String::new();
    }

    // Find word boundaries
    let mut start = char_pos;
    let mut end = char_pos;

    // Move start back to word beginning
    while start > 0 && (chars[start - 1].is_alphanumeric() || chars[start - 1] == '_') {
        start -= 1;
    }

    // Move end forward to word ending
    while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
        end += 1;
    }

    chars[start..end].iter().collect()
}

/// Gets detailed description for a keyword.
fn get_keyword_detail(keyword: &str) -> String {
    match keyword {
        "STATUTE" => "Statute definition block".to_string(),
        "WHEN" => "Condition clause".to_string(),
        "UNLESS" => "Negative condition clause".to_string(),
        "REQUIRES" => "Statute dependency".to_string(),
        "THEN" => "Effect clause".to_string(),
        "DISCRETION" => "Discretionary interpretation".to_string(),
        "EXCEPTION" => "Exception to the rule".to_string(),
        "AMENDMENT" => "Amendment tracking".to_string(),
        "SUPERSEDES" => "Replaces old statute".to_string(),
        "DEFAULT" => "Default attribute value".to_string(),
        "GRANT" => "Grant permission or right".to_string(),
        "REVOKE" => "Revoke permission or right".to_string(),
        "OBLIGATION" => "Impose duty or requirement".to_string(),
        "PROHIBITION" => "Forbid action".to_string(),
        "TRANSFER" => "Pay an amount".to_string(),
        "STATUS_CHANGE" => "Change a status".to_string(),
        "WITH" => "Parameters of an effect".to_string(),
        _ => format!("{} keyword", keyword),
    }
}

/// Starts the LSP server.
pub async fn run_lsp_server() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();

    let (service, socket) = LspService::new(LegalisLspBackend::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_get_word_at_position() {
        let line = "STATUTE test_statute: \"Test\" {";
        assert_eq!(get_word_at_position(line, 0), "STATUTE");
        assert_eq!(get_word_at_position(line, 8), "test_statute");
        assert_eq!(get_word_at_position(line, 9), "test_statute");
    }

    #[test]
    fn test_get_keyword_detail() {
        assert!(get_keyword_detail("STATUTE").contains("Statute"));
        assert!(get_keyword_detail("GRANT").contains("Grant"));
    }
}
