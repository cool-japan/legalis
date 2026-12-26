//! Format coverage analysis and reporting.
//!
//! This module provides tools to analyze what features of each legal DSL format
//! are supported by the interop layer, enabling users to understand conversion
//! capabilities and limitations.

use crate::{LegalConverter, LegalFormat};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Feature coverage information for a format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatCoverage {
    /// Format name
    pub format: LegalFormat,
    /// Supported features
    pub supported_features: Vec<String>,
    /// Unsupported features
    pub unsupported_features: Vec<String>,
    /// Partially supported features with notes
    pub partial_features: HashMap<String, String>,
    /// Overall coverage percentage (0.0 - 100.0)
    pub coverage_percentage: f64,
}

impl FormatCoverage {
    /// Creates coverage for a format.
    pub fn new(format: LegalFormat) -> Self {
        let (supported, unsupported, partial) = Self::analyze_format(format);
        let total = supported.len() + unsupported.len() + partial.len();
        let coverage = if total > 0 {
            (supported.len() as f64 / total as f64) * 100.0
        } else {
            0.0
        };

        Self {
            format,
            supported_features: supported,
            unsupported_features: unsupported,
            partial_features: partial,
            coverage_percentage: coverage,
        }
    }

    fn analyze_format(format: LegalFormat) -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        match format {
            LegalFormat::Catala => Self::analyze_catala(),
            LegalFormat::Stipula => Self::analyze_stipula(),
            LegalFormat::L4 => Self::analyze_l4(),
            LegalFormat::AkomaNtoso => Self::analyze_akoma_ntoso(),
            LegalFormat::LegalRuleML => Self::analyze_legalruleml(),
            LegalFormat::LegalDocML => Self::analyze_legaldocml(),
            LegalFormat::LKIF => Self::analyze_lkif(),
            LegalFormat::LegalCite => Self::analyze_legalcite(),
            LegalFormat::MetaLex => Self::analyze_metalex(),
            LegalFormat::Mpeg21Rel => Self::analyze_mpeg21rel(),
            LegalFormat::CreativeCommons => Self::analyze_creativecommons(),
            LegalFormat::Spdx => Self::analyze_spdx(),
            LegalFormat::Legalis => Self::analyze_legalis(),
            LegalFormat::Bpmn => Self::analyze_bpmn(),
            LegalFormat::Dmn => Self::analyze_dmn(),
            LegalFormat::Cmmn => Self::analyze_cmmn(),
            LegalFormat::RuleML => Self::analyze_ruleml(),
            LegalFormat::Sbvr => Self::analyze_sbvr(),
            LegalFormat::OpenLaw => Self::analyze_openlaw(),
            LegalFormat::Cicero => Self::analyze_cicero(),
            LegalFormat::CommonForm => Self::analyze_commonform(),
            LegalFormat::ClauseIo => Self::analyze_clauseio(),
            LegalFormat::ContractExpress => Self::analyze_contractexpress(),
            LegalFormat::Formex => Self::analyze_formex(),
            LegalFormat::Niem => Self::analyze_niem(),
            LegalFormat::FinReg => Self::analyze_finreg(),
            LegalFormat::Xbrl => Self::analyze_xbrl(),
            LegalFormat::RegML => Self::analyze_regml(),
            LegalFormat::MiFID2 => Self::analyze_mifid2(),
            LegalFormat::Basel3 => Self::analyze_basel3(),
            LegalFormat::SapLegal => Self::analyze_saplegal(),
            LegalFormat::SalesforceContract => Self::analyze_salesforce_contract(),
            LegalFormat::DocuSign => Self::analyze_docusign(),
            LegalFormat::MsWordLegal => Self::analyze_msword_legal(),
            LegalFormat::PdfLegal => Self::analyze_pdf_legal(),
            LegalFormat::Solidity => Self::analyze_solidity(),
            LegalFormat::Vyper => Self::analyze_vyper(),
            LegalFormat::Cadence => Self::analyze_cadence(),
            LegalFormat::Move => Self::analyze_move(),
            LegalFormat::LlmNative => Self::analyze_llm_native(),
            LegalFormat::Embedding => Self::analyze_embedding(),
            LegalFormat::NeuralDocument => Self::analyze_neural_document(),
            LegalFormat::AttentionMarkup => Self::analyze_attention_markup(),
            LegalFormat::SemanticChunk => Self::analyze_semantic_chunk(),
            LegalFormat::PreservationArchive => Self::analyze_preservation_archive(),
            LegalFormat::VrArAnnotation => Self::analyze_vr_ar_annotation(),
            LegalFormat::SpatialDocument3D => Self::analyze_spatial_document_3d(),
            LegalFormat::Holographic => Self::analyze_holographic(),
            LegalFormat::SpatialMarkup => Self::analyze_spatial_markup(),
            LegalFormat::MetaverseLegal => Self::analyze_metaverse_legal(),
        }
    }

    fn analyze_legaldocml() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Section/Article structure".to_string(),
            "Document metadata".to_string(),
            "Cross-references".to_string(),
            "Basic conditions".to_string(),
        ];

        let unsupported = vec![
            "Amendments".to_string(),
            "Quoted structures".to_string(),
            "Complex versioning".to_string(),
        ];

        let mut partial = HashMap::new();
        partial.insert(
            "Natural language parsing".to_string(),
            "Simple heuristics only".to_string(),
        );

        (supported, unsupported, partial)
    }

    fn analyze_catala() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Scope declarations".to_string(),
            "Context variables".to_string(),
            "Definitions".to_string(),
            "Conditional logic".to_string(),
            "Age conditions".to_string(),
            "Literate programming style".to_string(),
            "Basic expressions".to_string(),
        ];

        let unsupported = vec![
            "Exception handling".to_string(),
            "Scope inheritance".to_string(),
            "Legal article references".to_string(),
            "Complex data structures".to_string(),
        ];

        let mut partial = HashMap::new();
        partial.insert(
            "Temporal logic".to_string(),
            "Basic date ranges supported, advanced temporal operators not yet implemented"
                .to_string(),
        );

        (supported, unsupported, partial)
    }

    fn analyze_stipula() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Agreement declarations".to_string(),
            "Party definitions".to_string(),
            "Basic conditions".to_string(),
            "Age requirements".to_string(),
            "Contract structure".to_string(),
        ];

        let unsupported = vec![
            "State machines".to_string(),
            "Temporal obligations".to_string(),
            "Asset transfer semantics (assets and transfers are read and reported, not kept)"
                .to_string(),
            "Event handling".to_string(),
        ];

        let partial = HashMap::new();

        (supported, unsupported, partial)
    }

    fn analyze_l4() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Rule declarations".to_string(),
            "Deontic logic (MAY, MUST, SHANT)".to_string(),
            "When-Then structure".to_string(),
            "Age conditions".to_string(),
            "Boolean conditions".to_string(),
            "Entity-action pairs".to_string(),
            "Logical operators (AND, OR, NOT)".to_string(),
            "Parenthesized expressions".to_string(),
            "Operator precedence".to_string(),
        ];

        let unsupported = vec![
            "Decision tables".to_string(),
            "Temporal operators".to_string(),
            "Default logic".to_string(),
            "Complex event patterns".to_string(),
        ];

        let partial = HashMap::new();

        (supported, unsupported, partial)
    }

    fn analyze_akoma_ntoso() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Article structure".to_string(),
            "Document metadata".to_string(),
            "Hierarchical sections".to_string(),
            "Title and headings".to_string(),
            "Basic content".to_string(),
        ];

        let unsupported = vec![
            "Amendments".to_string(),
            "References".to_string(),
            "Complex document relationships".to_string(),
            "Lifecycle events".to_string(),
        ];

        let partial = HashMap::new();

        (supported, unsupported, partial)
    }

    fn analyze_legalruleml() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Legal rules".to_string(),
            "Premises (conditions)".to_string(),
            "Conclusions (effects)".to_string(),
            "Rule metadata".to_string(),
            "Prescriptive/Constitutive rules".to_string(),
        ];

        let unsupported = vec![
            "Defeasibility".to_string(),
            "Argumentation structures".to_string(),
            "Rule overrides".to_string(),
        ];

        let mut partial = HashMap::new();
        partial.insert(
            "Deontic qualifiers".to_string(),
            "Basic qualifiers supported, complex deontic logic partial".to_string(),
        );

        (supported, unsupported, partial)
    }

    fn analyze_lkif() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Rule definitions".to_string(),
            "Atoms (predicates)".to_string(),
            "Rule body (premises)".to_string(),
            "Rule head (conclusions)".to_string(),
            "Logical operators (AND, OR, NOT)".to_string(),
        ];

        let unsupported = vec![
            "Case representations".to_string(),
            "Arguments".to_string(),
            "Ontologies".to_string(),
            "Complex domain models".to_string(),
        ];

        let partial = HashMap::new();

        (supported, unsupported, partial)
    }

    fn analyze_legalcite() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Citation metadata".to_string(),
            "Jurisdiction".to_string(),
            "Basic citation structure".to_string(),
        ];
        let unsupported = vec![
            "Complex preconditions".to_string(),
            "Effect semantics beyond citations".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_metalex() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Document structure".to_string(),
            "Article metadata".to_string(),
            "Bibliographic information".to_string(),
        ];
        let unsupported = vec![
            "Complex preconditions".to_string(),
            "Temporal aspects (full support)".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_mpeg21rel() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Rights grants".to_string(),
            "Principal/resource model".to_string(),
            "Basic permissions".to_string(),
        ];
        let unsupported = vec![
            "Complex legal preconditions".to_string(),
            "General legal rules".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_creativecommons() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "License type detection".to_string(),
            "Permissions/requirements/prohibitions".to_string(),
            "URL-based license detection".to_string(),
        ];
        let unsupported = vec![
            "Complex legal rules".to_string(),
            "Preconditions beyond license terms".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_spdx() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "License identifiers".to_string(),
            "License expressions (AND/OR)".to_string(),
            "License exceptions".to_string(),
        ];
        let unsupported = vec![
            "Complex legal rules".to_string(),
            "Preconditions".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_legalis() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "All core features".to_string(),
            "Statutes and rules".to_string(),
            "Conditions (all types)".to_string(),
            "Effects (all types)".to_string(),
            "Metadata".to_string(),
            "Temporal logic".to_string(),
            "Entity relationships".to_string(),
        ];

        let unsupported = vec![];
        let partial = HashMap::new();

        (supported, unsupported, partial)
    }

    fn analyze_bpmn() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Activities of processes and sub-processes".to_string(),
            "Conditions of sequence flows, exclusive, inclusive and parallel gateways, default flows".to_string(),
        ];
        let unsupported = vec![
            "Data objects".to_string(),
            "Exceptions".to_string(),
            "Validity dates and discretion".to_string(),
        ];
        let partial = HashMap::from([
            (
                "Events".to_string(),
                "Intermediate and boundary events are conditions in words".to_string(),
            ),
            ("Loops".to_string(), "Read once, with a warning".to_string()),
        ]);
        (supported, unsupported, partial)
    }

    fn analyze_dmn() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Decision tables with their rules and hit policies UNIQUE, ANY and FIRST".to_string(),
            "FEEL comparisons, ranges, lists, null, matches, and/or/not, linear sums".to_string(),
            "Exceptions, as negated inputs".to_string(),
        ];
        let unsupported = vec![
            "Literal expressions and other FEEL functions (kept as text)".to_string(),
            "Business knowledge models".to_string(),
            "Decision services".to_string(),
        ];
        let partial = HashMap::from([
            (
                "Hit policies PRIORITY, COLLECT, RULE ORDER and OUTPUT ORDER".to_string(),
                "The rules are imported; what the policy adds is named in the report".to_string(),
            ),
            (
                "Validity dates and discretion".to_string(),
                "Exported in extension elements, which other tools ignore".to_string(),
            ),
        ]);
        (supported, unsupported, partial)
    }

    fn analyze_cmmn() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Tasks, milestones and stages of case plans".to_string(),
            "Entry criteria: sentries with if-parts and on-parts".to_string(),
        ];
        let unsupported = vec![
            "Exit criteria (named in the report)".to_string(),
            "Discretionary items".to_string(),
            "Exceptions".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_ruleml() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Implies rules with atoms, And, Or and Neg".to_string(),
            "Comparisons of a variable with a constant".to_string(),
        ];
        let unsupported = vec![
            "Queries and facts outside rules".to_string(),
            "Negation as failure (kept as text)".to_string(),
            "Exceptions".to_string(),
        ];
        let partial = HashMap::from([(
            "Deontic modality".to_string(),
            "RuleML has none; an effect type of its own is kept when this library wrote it"
                .to_string(),
        )]);
        (supported, unsupported, partial)
    }

    fn analyze_sbvr() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Obligation, prohibition and permission rule statements".to_string(),
            "if, only if and unless clauses".to_string(),
        ];
        let unsupported = vec![
            "Vocabulary and fact types".to_string(),
            "Exceptions".to_string(),
        ];
        let partial = HashMap::from([
            (
                "Conditions".to_string(),
                "Only fixed phrases and the expressions this library writes are understood; other text is kept".to_string(),
            ),
        ]);
        (supported, unsupported, partial)
    }

    fn analyze_openlaw() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Template variables".to_string(),
            "Conditional sections".to_string(),
            "Basic preconditions".to_string(),
        ];
        let unsupported = vec![
            "Smart contract integration".to_string(),
            "Complex workflows".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_cicero() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "CiceroMark templates".to_string(),
            "Variable placeholders".to_string(),
            "Basic clause logic".to_string(),
        ];
        let unsupported = vec![
            "Ergo logic language".to_string(),
            "Complex data models".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_commonform() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "JSON structure".to_string(),
            "Nested content".to_string(),
            "Definitions and references".to_string(),
        ];
        let unsupported = vec![
            "Form composition".to_string(),
            "Complex component reuse".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_clauseio() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Template structure".to_string(),
            "Variable definitions".to_string(),
            "Conditional sections".to_string(),
        ];
        let unsupported = vec![
            "Complex workflows".to_string(),
            "Advanced versioning".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_contractexpress() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Merge fields".to_string(),
            "Template sections".to_string(),
            "Conditional logic".to_string(),
        ];
        let unsupported = vec![
            "Word integration".to_string(),
            "Complex questionnaires".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_formex() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Article structure".to_string(),
            "EU Official Journal format".to_string(),
            "Multilingual support markers".to_string(),
        ];
        let unsupported = vec![
            "Complex amendments".to_string(),
            "Full publication metadata".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_niem() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Statute codes".to_string(),
            "Jurisdiction information".to_string(),
            "Basic exchange content".to_string(),
        ];
        let unsupported = vec![
            "Domain-specific extensions".to_string(),
            "Complex case structures".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_finreg() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Regulatory requirements".to_string(),
            "Compliance rules".to_string(),
            "Threshold values".to_string(),
        ];
        let unsupported = vec![
            "Complex formulas".to_string(),
            "Conditions other than age and income comparisons (written as text)".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_xbrl() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "XBRL 2.1 instances: contexts, units, item facts".to_string(),
            "Explicit dimensions in segments and scenarios".to_string(),
        ];
        let unsupported = vec![
            "Taxonomies and validation against them".to_string(),
            "Tuples, typed dimensions and the period forever (refused)".to_string(),
            "Conditions of statutes".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_regml() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Regulatory provisions".to_string(),
            "Obligations and prohibitions".to_string(),
            "Authority metadata; no value is filled in".to_string(),
        ];
        let unsupported = vec![
            "Complex regulatory networks".to_string(),
            "Typed conditions (written and read as text)".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_mifid2() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Transaction reports and best execution reports in a JSON form of this library"
                .to_string(),
            "Checked Legal Entity Identifiers; no value is filled in".to_string(),
            "Writing auth.016.001.01 transaction reports for legal entities".to_string(),
        ];
        let unsupported = vec![
            "Reading ISO 20022 auth.016 messages; natural persons and header in writing them"
                .to_string(),
            "Conditions of statutes".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_basel3() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Capital requirements".to_string(),
            "Liquidity requirements".to_string(),
            "Checked Legal Entity Identifiers; no value is filled in".to_string(),
        ];
        let unsupported = vec![
            "Advanced risk metrics".to_string(),
            "Calculating ratios".to_string(),
            "Conditions of statutes".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_saplegal() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Legal obligations".to_string(),
            "Contract clauses".to_string(),
            "Trigger conditions".to_string(),
            "Document metadata".to_string(),
            "Responsible parties".to_string(),
        ];
        let unsupported = vec![
            "SAP systems: the JSON form is defined by Legalis, not by SAP".to_string(),
            "SAP-specific workflow integration".to_string(),
            "Advanced approval processes".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_salesforce_contract() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Contract terms".to_string(),
            "Contract clauses".to_string(),
            "Obligations and parties".to_string(),
            "Due dates and penalties".to_string(),
            "Contract metadata".to_string(),
        ];
        let unsupported = vec![
            "Salesforce CPQ pricing rules".to_string(),
            "Approval workflow configuration".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_docusign() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Envelope structure".to_string(),
            "Signer recipients".to_string(),
            "Signing obligations".to_string(),
            "Routing order".to_string(),
            "Document metadata".to_string(),
        ];
        let unsupported = vec![
            "Form field data".to_string(),
            "Calling the DocuSign service".to_string(),
            "Embedded signing workflows".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_msword_legal() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Document sections and clauses".to_string(),
            "Clause libraries".to_string(),
            "Conditions of clauses".to_string(),
            "Content controls of .docx files, with their custom XML".to_string(),
        ];
        let unsupported = vec![
            "Text outside of clauses (named in the report)".to_string(),
            "Fields and document properties other than the jurisdiction".to_string(),
            "Word 97-2003 files and files with a password".to_string(),
            "Formatting, comments, footnotes and macros".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_pdf_legal() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Annotations and their comments, read from and written to PDF files".to_string(),
            "Form fields".to_string(),
            "Legal categories".to_string(),
            "Conditions".to_string(),
        ];
        let unsupported = vec![
            "Text of the pages".to_string(),
            "Encrypted files".to_string(),
            "Validation of digital signatures".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_solidity() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Contract functions with parameters, return values and modifiers".to_string(),
            "Visibility, mutability and require guards".to_string(),
        ];
        let unsupported = vec![
            "State variables, events and NatSpec documentation".to_string(),
            "Function bodies beyond require".to_string(),
            "Assembly blocks".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_vyper() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Functions with parameters, return type and decorators".to_string(),
            "assert guards".to_string(),
        ];
        let unsupported = vec![
            "Events and state variables as statutes".to_string(),
            "Function bodies beyond assert".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_cadence() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Functions with parameters and return type".to_string(),
            "Resources".to_string(),
            "Access control, pre blocks and assert guards".to_string(),
        ];
        let unsupported = vec![
            "Post conditions".to_string(),
            "Capability-based security patterns".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    #[allow(dead_code)]
    fn analyze_move() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Public and entry functions with parameters and return type".to_string(),
            "Resource structs, acquires clauses and assert guards".to_string(),
        ];
        let unsupported = vec![
            "Private functions (named in the report)".to_string(),
            "Generic type parameters".to_string(),
        ];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_llm_native() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Markdown prompt blocks".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
            "Salience-based section ordering".to_string(),
            "Token-budget-aware rendering".to_string(),
        ];
        let unsupported = vec!["Native temporal validity ranges".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "Compound conditions".to_string(),
            "Rendered descriptively; re-imported as custom conditions".to_string(),
        );
        (supported, unsupported, partial)
    }

    fn analyze_embedding() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Fixed-dimension embedding vectors".to_string(),
            "Deterministic feature-hashing embedder".to_string(),
            "Cosine-similarity retrieval".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Learned/contextual embeddings".to_string()];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_neural_document() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Activation graph nodes".to_string(),
            "PageRank salience and activation".to_string(),
            "Semantic-similarity and derivation edges".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Trained attention weights".to_string()];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_attention_markup() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Role-tagged spans".to_string(),
            "Softmax attention distribution".to_string(),
            "Span cross-references".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Sub-token character offsets".to_string()];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_semantic_chunk() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Overlap-controlled chunking".to_string(),
            "Stable content-addressed chunk identifiers".to_string(),
            "Per-chunk source attribution".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Embedding vectors per chunk".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "Statute granularity".to_string(),
            "Chunks may merge or split statutes; provenance preserves originals".to_string(),
        );
        (supported, unsupported, partial)
    }

    fn analyze_preservation_archive() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Whole statutes (conditions, exceptions, discretion and validity dates as data)"
                .to_string(),
            "Redundant quantum-aware fixity checksums".to_string(),
            "Post-quantum hash-based signatures (Lamport/Merkle)".to_string(),
            "Post-quantum signatures of the whole archive (ML-DSA, SLH-DSA, hybrid with Ed25519)"
                .to_string(),
            "Encryption to a recipient (ML-KEM, hybrid with X25519)".to_string(),
            "Cryptographic agility (algorithm registry + versioned envelope)".to_string(),
            "Migration history metadata".to_string(),
            "BagIt-like container projection".to_string(),
        ];
        let unsupported =
            vec!["Evidence of the time of archiving (dates are claims of the signer)".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "Signing".to_string(),
            "Requires a key of the caller; archives are unsigned by default, and the default \
             importer has no trusted keys (use VerifyingArchiveImporter)"
                .to_string(),
        );
        partial.insert(
            "Archives of 0.1.6".to_string(),
            "Read without exceptions, discretion and validity dates, which they do not hold"
                .to_string(),
        );
        (supported, unsupported, partial)
    }

    fn analyze_vr_ar_annotation() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Spatially-anchored annotations".to_string(),
            "Multiple anchor kinds (world, marker, plane, geo)".to_string(),
            "Effect-coloured, salience-scaled annotations".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Animation / interaction timelines".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "Billboarding".to_string(),
            "Recorded as a scene flag; rendering is viewer-dependent".to_string(),
        );
        (supported, unsupported, partial)
    }

    fn analyze_spatial_document_3d() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "3D scene-graph of statute panels".to_string(),
            "Deterministic layouts (grid, circle, helix, stack)".to_string(),
            "Derivation edges between nodes".to_string(),
            "X3D-like XML projection".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Imported X3D geometry parsing".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "X3D export".to_string(),
            "Lossy visualisation view; JSON remains canonical".to_string(),
        );
        (supported, unsupported, partial)
    }

    fn analyze_holographic() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Depth-layered light-field planes".to_string(),
            "Per-element parallax and luminance".to_string(),
            "Salience-ordered plane assignment".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Physical interference / phase reconstruction".to_string()];
        let partial = HashMap::new();
        (supported, unsupported, partial)
    }

    fn analyze_spatial_markup() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Parseable textual spatial DSL (SLM)".to_string(),
            "Explicit per-node transforms and anchors".to_string(),
            "Full statute payload (lossless roundtrip)".to_string(),
            "Human-readable, diff-friendly text".to_string(),
        ];
        let unsupported = vec!["Nested / hierarchical node grouping".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "Transform precision".to_string(),
            "Coordinates are rounded to three decimals on export".to_string(),
        );
        (supported, unsupported, partial)
    }

    fn analyze_metaverse_legal() -> (Vec<String>, Vec<String>, HashMap<String, String>) {
        let supported = vec![
            "Interactive entity scene graph".to_string(),
            "Effect-derived avatar interactions".to_string(),
            "Portals from derivation links".to_string(),
            "World metadata (spawn, coordinate system)".to_string(),
            "Structured provenance (lossless roundtrip)".to_string(),
        ];
        let unsupported = vec!["Live avatar presence / networking".to_string()];
        let mut partial = HashMap::new();
        partial.insert(
            "Interaction gating".to_string(),
            "Gated on the first precondition only".to_string(),
        );
        (supported, unsupported, partial)
    }
}

/// Coverage report for all formats.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoverageReport {
    /// Coverage for each format
    pub format_coverage: HashMap<LegalFormat, FormatCoverage>,
    /// Overall average coverage percentage
    pub average_coverage: f64,
}

impl CoverageReport {
    /// Generates a full coverage report.
    pub fn generate() -> Self {
        let formats = vec![
            LegalFormat::Catala,
            LegalFormat::Stipula,
            LegalFormat::L4,
            LegalFormat::AkomaNtoso,
            LegalFormat::LegalRuleML,
            LegalFormat::LKIF,
            LegalFormat::Legalis,
        ];

        let mut format_coverage = HashMap::new();
        let mut total_coverage = 0.0;

        for format in formats {
            let coverage = FormatCoverage::new(format);
            total_coverage += coverage.coverage_percentage;
            format_coverage.insert(format, coverage);
        }

        let average_coverage = total_coverage / format_coverage.len() as f64;

        Self {
            format_coverage,
            average_coverage,
        }
    }

    /// Generates coverage report from a converter instance.
    pub fn from_converter(converter: &LegalConverter) -> Self {
        let imports = converter.supported_imports();
        let exports = converter.supported_exports();

        let mut all_formats = imports;
        all_formats.extend(exports);
        all_formats.sort();
        all_formats.dedup();

        let mut format_coverage = HashMap::new();
        let mut total_coverage = 0.0;

        for format in all_formats {
            let coverage = FormatCoverage::new(format);
            total_coverage += coverage.coverage_percentage;
            format_coverage.insert(format, coverage);
        }

        let average_coverage = if !format_coverage.is_empty() {
            total_coverage / format_coverage.len() as f64
        } else {
            0.0
        };

        Self {
            format_coverage,
            average_coverage,
        }
    }

    /// Returns a markdown-formatted report.
    pub fn to_markdown(&self) -> String {
        let mut md = String::from("# Format Coverage Report\n\n");
        md.push_str(&format!(
            "**Average Coverage:** {:.1}%\n\n",
            self.average_coverage
        ));

        let mut formats: Vec<_> = self.format_coverage.keys().collect();
        formats.sort_by_key(|f| format!("{:?}", f));

        for format in formats {
            if let Some(coverage) = self.format_coverage.get(format) {
                md.push_str(&format!("## {:?}\n\n", coverage.format));
                md.push_str(&format!(
                    "**Coverage:** {:.1}%\n\n",
                    coverage.coverage_percentage
                ));

                if !coverage.supported_features.is_empty() {
                    md.push_str("### Supported Features\n");
                    for feature in &coverage.supported_features {
                        md.push_str(&format!("- ✅ {}\n", feature));
                    }
                    md.push('\n');
                }

                if !coverage.partial_features.is_empty() {
                    md.push_str("### Partially Supported Features\n");
                    for (feature, note) in &coverage.partial_features {
                        md.push_str(&format!("- ⚠️  {} ({})\n", feature, note));
                    }
                    md.push('\n');
                }

                if !coverage.unsupported_features.is_empty() {
                    md.push_str("### Unsupported Features\n");
                    for feature in &coverage.unsupported_features {
                        md.push_str(&format!("- ❌ {}\n", feature));
                    }
                    md.push('\n');
                }
            }
        }

        md
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_coverage() {
        let coverage = FormatCoverage::new(LegalFormat::Catala);
        assert!(!coverage.supported_features.is_empty());
        assert!(coverage.coverage_percentage > 0.0);
        assert!(coverage.coverage_percentage <= 100.0);
    }

    #[test]
    fn test_coverage_report() {
        let report = CoverageReport::generate();
        assert!(!report.format_coverage.is_empty());
        assert!(report.average_coverage > 0.0);
        assert!(report.average_coverage <= 100.0);
    }

    #[test]
    fn test_coverage_from_converter() {
        let converter = LegalConverter::new();
        let report = CoverageReport::from_converter(&converter);
        assert!(!report.format_coverage.is_empty());
    }

    #[test]
    fn test_markdown_output() {
        let report = CoverageReport::generate();
        let md = report.to_markdown();
        assert!(md.contains("# Format Coverage Report"));
        assert!(md.contains("Average Coverage"));
    }

    #[test]
    fn test_all_formats_covered() {
        let report = CoverageReport::generate();
        assert!(report.format_coverage.contains_key(&LegalFormat::Catala));
        assert!(report.format_coverage.contains_key(&LegalFormat::Stipula));
        assert!(report.format_coverage.contains_key(&LegalFormat::L4));
        assert!(
            report
                .format_coverage
                .contains_key(&LegalFormat::AkomaNtoso)
        );
        assert!(
            report
                .format_coverage
                .contains_key(&LegalFormat::LegalRuleML)
        );
        assert!(report.format_coverage.contains_key(&LegalFormat::LKIF));
        assert!(report.format_coverage.contains_key(&LegalFormat::Legalis));
    }
}
