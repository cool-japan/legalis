# legalis-interop

Interoperability layer for legal DSL formats.

## Overview

`legalis-interop` imports statutes from other legal formats and exports them to
these formats. The model of `legalis_core::Statute` and that of another format
seldom match exactly, so every conversion comes with a report of what was lost.

## Supported Formats

`LegalFormat` lists all formats; `LegalConverter::supported_imports` and
`supported_exports` give those that a build reads and writes. Among them:

| Format | Origin | What is read |
|--------|--------|--------------|
| Catala | Inria | scopes; the condition of a scope with one rule or one definition. Several of them are default logic and are kept as text |
| Stipula | University of Bologna | agreements and their clauses |
| L4 | Singapore | rules with conditions, exceptions (`UNLESS`), `MUST`, `MAY`, `SHANT`, decision tables |
| Akoma Ntoso, LegalDocML | OASIS | provisions, headings, the conditions stated in their text |

Importers of documents and contract templates understand a few fixed phrases
about age and income. Every other conditional sentence is kept as
`Condition::Custom`, which no evaluator takes for fulfilled, and named in the
report.

## Usage

```rust
use legalis_interop::{LegalConverter, LegalFormat};

let mut converter = LegalConverter::new();
let source = r#"RULE "voting" WHEN AGE >= 18 THEN Person MAY vote"#;

let (statutes, report) = converter.import(source, LegalFormat::L4)?;
assert_eq!(statutes.len(), 1);
assert!(report.is_lossless());

let (output, report) = converter.export(&statutes, LegalFormat::Catala)?;
for lost in &report.unsupported_features {
    println!("not represented: {lost}");
}
```

`LegalConverter::convert` goes from one format to another in one step, and
`auto_import` detects the format of a source.

## Conversion Reports

`ConversionReport` has a confidence between 0 and 1, the constructs that were
not represented (`unsupported_features`) and warnings. `is_lossless()` is true
only when nothing was noted.

- Every exporter names each condition, exception, validity date and discretion
  that is missing from the output, and what is lost of the effect: its type (when
  the output is the same for another type), its description, its parameters.
  `FormatExporter::can_represent` tells the same before the export.
- Only L4, DMN and preservation archives write the exceptions of a statute
  (`Statute::exceptions`). For every other format the report names the statutes
  whose exceptions are missing.
- `LegalConverter::validate_roundtrip` and `fidelity::FidelityAnalyzer` export,
  read the output again and compare the statutes field by field. They tell what
  is missing, added or changed.
- `fidelity::FallbackConfig` says what `FidelityAnalyzer::convert` and
  `verify_roundtrip` do with each feature that the target cannot hold: leave it
  out, fail, write a given text, say it in another way, or (the default) keep it
  as JSON in the effect parameter `legalis_preserved`, from which the analyzer
  restores it. Formats without a place for parameters lose that too, and the
  report says so.
- `FormatNegotiator` and `FidelityAnalyzer::is_conversion_recommended` convert a
  measured statute from the one format to the other and answer by what is left.
- The importers of L4, Catala and the document and contract-template formats
  keep a condition they do not understand as text and name it, or return an
  error. Other importers may keep one as `Condition::Custom` without a note.

## Contract Languages

Solidity, Vyper, Cadence and Move sources are read for their functions,
visibility and guards; the statements in the bodies are not. A declaration that
cannot be read is named with its line. The exporters write the skeleton of a
contract: valid, unique names (the id of a statute that is no name is in a
comment, from which the importer restores it), text only in comments, guards as
`require` in the body, and the visibility that the statute states. The skeleton
is not a contract to deploy.

## Rule, Process and Reporting Formats

- BPMN, CMMN, RuleML and SBVR are read structurally; a document without a
  process, case, rule or rule statement is an error.
- XBRL is read and written as an XBRL 2.1 instance. The exporter fills nothing
  in: a statute without its concept, entity, period and value is an error that
  names the missing field (`InteropError::missing_field_name`). Dates have to be
  XML Schema dates, and a period to end after it begins. `dimensions` are the
  members of the segment, `scenario_dimensions` those of the scenario.
  Taxonomies are not loaded.
- The MiFID II documents are a JSON form of this library, with checked Legal
  Entity Identifiers, ISINs (ISO 6166 check digit) and submission dates. `MiFID2Exporter::export_auth016` writes transactions as
  the ISO 20022 message `auth.016.001.01` (ESMA usage guideline, schema 1.0.3
  of 2016): legal entities and markets as parties, unit quantities, monetary
  prices, instruments by ISIN. Not written: natural persons, other kinds of
  quantity and price, the application header and file wrapper of a filing.
- ULF keeps every kind of condition, exceptions, parameters and dates of a
  statute.

## Analysis Utilities

`ai_converter` detects formats, recovers lost parts from the source, reads
provisions from plain text, measures migration targets by a round trip and
documents formats. All of it works by rules. The `*_with_model` methods ask a
language model (`LegalTextModel`; with the feature `llm`, `ProviderModel` wraps
a `legalis-llm` provider) and check its answers against the source.

## Damaged Documents

`error_handling::ResilientConverter` imports the records of a document (rules,
articles, requirements, statements) that can be read, and reports each of the
others with its place. It does so for the XML and JSON formats whose records
are separate elements and for L4; any other format has one error for the whole
document. A partial export is one document with the statutes that can be
exported.

## Schemas

`schema::XmlSchemaValidator` validates against XML Schema 1.0 and 1.1 and RELAX
NG, `schema::JsonSchemaValidator` against JSON Schema (drafts 4 to 2020-12).
Schemas are not part of the crate, and none is fetched: register the schema and
the documents it refers to. `schema::SchemaCompatibilityChecker` answers whether
every document of one schema is valid under another; where that is not decided,
it says so and does not call the schemas compatible.

`format_validation::FormatValidator` checks a document in three steps: that it
is well-formed and has a document element of the format, that it is valid
against the schema registered for the format, and what it says: its importer
has to read it, no statute may have conditions that exclude each other, and
statutes that contradict each other are named. What was not checked (no schema,
no importer) or could not be decided is in the report too. `ConsistencyChecker`
compares two versions of the same statutes by their content.

## Preservation Archives

`future_proof::signed` signs an archive of statutes as a whole, with a
post-quantum scheme (by default the hybrid of Ed25519 and ML-DSA-65; ML-DSA and
SLH-DSA alone too), and can encrypt it to a recipient (ML-KEM):

```rust
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
use legalis_interop::future_proof::signed::{SignedArchiveExporter, VerifyingArchiveImporter};
use legalis_interop::{FormatExporter, FormatImporter};
use std::sync::Arc;

let key = SigningKey::generate(SignatureAlgorithm::default())?;
let mut trusted = TrustStore::new();
trusted.insert(key.public_key().clone(), Validity::unbounded())?;

let (document, report) = SignedArchiveExporter::new(Arc::new(key)).export(&statutes)?;
let (statutes, report) = VerifyingArchiveImporter::new(trusted).import(&document)?;
```

- `VerifyingArchiveImporter` returns statutes only from signers it was told to
  trust. The importer behind `LegalConverter` has no keys: it reads the archive
  and warns that the signer was not verified.
- Archives with the hash-based signature of 0.1.6 are read and verified with
  `PreservationArchive::verify_signature_with` and the key of the signer.
- An archive holds statutes whole: exceptions, discretion, validity dates and
  compound conditions come back as they were. Those of 0.1.6 are read too; they
  have no exceptions, discretion or validity dates.

## PDF and Word Files

`export` and `import` of `LegalFormat::PdfLegal` and `LegalFormat::MsWordLegal`
work on text: a JSON form that is specific to this crate and, for the import of
Word, also the Word document that is one XML text. The files themselves are
bytes and have functions of their own:

```rust
use legalis_core::clock::SystemClock;
use legalis_interop::msword_legal::{MsWordLegalExporter, MsWordLegalImporter, MsWordMetadata};

let metadata = MsWordMetadata::new("Lease", &SystemClock);
let (docx, report) = MsWordLegalExporter::new().export_docx(&statutes, &metadata)?;
let (statutes, report) = MsWordLegalImporter::new().import_docx(&docx)?;
```

- **Word** (`.docx`): a content control around whole paragraphs is a clause, one
  inside of a paragraph a field. Values bound to custom XML and the document
  properties are read. In a file that this crate writes, every value is in a
  content control, and what is changed there in Word is what is read again.
  Text outside of clauses is named in the report. `.doc` files and files with a
  password are an error.
- **PDF** (`pdf_legal`, `import_pdf`, `export_pdf`, `annotate_pdf`): the
  annotations, form fields and document information are read. The text of the
  pages is not, encrypted files are an error, and digital signatures are not
  verified.

## Large Documents and Caching

`streaming::StreamingImporter` reads Akoma Ntoso, LegalDocML, LegalRuleML, LKIF,
LegalCite, MetaLex, MPEG-21 REL, FORMEX, NIEM and L4 a chunk at a time, with the
result of an import of the whole text; `streaming_v2::ChunkedConverter` does so
for files, and for eight JSON formats too (`reads_in_chunks`). Any other format
is read as a whole. Exporters write one document, so that the statutes are in
memory until it is written. `streaming_v2::IncrementalUpdater` converts a file
again when the SHA-256 of its content has changed.

`performance::HighPerformanceConverter` caches imports, in memory or on disk
(`PersistentCache::with_disk_cache`, least recently used entries go first), and
reads FinReg, MiFID II, Basel III, RegML and NIEM documents a few records at a
time. Files are read with ordinary file operations; nothing is memory-mapped.

## Reporting formats

Basel III, FinReg, RegML, SAP Legal and DocuSign documents need values that a
statute does not have by itself. They are read from the effect parameters of
the statutes, or given with `export_with_metadata` where the format has
document metadata. A value that is absent is an error
(`InteropError::missing_field_name`); none is made up. Identifiers are checked:
Legal Entity Identifiers (ISO 17442) and signer addresses (RFC 5322). The
importers keep what the exporters need, so an imported document can be written
again.

| Format | Needed by an export |
|--------|---------------------|
| Basel III | `report_id`, `bank_lei`, `reporting_date`, `supervisor`, jurisdiction; per statute a capital or liquidity type and `minimum_ratio` |
| FinReg | `document_id`, `document_title`, `framework`, `version`, jurisdiction |
| RegML | `regulation_id`, `regulation_title`, `authority`, jurisdiction |
| SAP Legal | `sap_document_id`, `sap_document_title`, `sap_document_type`, `legal_entity`, `sap_status`, jurisdiction, `responsible_party` per obligation |
| DocuSign | `signer_email`, `signer_name` per statute |

`effective_date` of a FinReg or RegML document is the effective date of its
statutes, in both directions.

Salesforce contract records, Creative Commons licenses and MPEG-21 REL grants are
written without values that no statute states, and the report names what is
missing: the record fields come from the effect parameters
`salesforce_contract_id`, `salesforce_account_id` and so on, the holder and the
content of a grant from `principal` and `resource`, the address of a license from
`license_url` or from its terms, when they are those of a Creative Commons
license.

The SAP Legal form is a JSON schema that Legalis defines; SAP publishes none.
The DocuSign conversion reads and writes envelope JSON and does not call the
service.

`Validator::check_equivalence` answers equivalent, different or undecided;
`are_equivalent` is true only when equivalence is established.

## Features

| Feature | Default | Adds |
|---------|---------|------|
| `schema` | yes | validation against schemas and their comparison; without it, both are an error |
| `office` | yes | `.docx` files; without it, they are an error |
| `net` | yes | `HttpWebhook` sends events over HTTP(S); without it, sending is an error |
| `async` | no | `AsyncConverter` |
| `llm` | no | `ai_converter::ProviderModel`, providers of `legalis-llm` as the model |
| `batch` | no | batch conversion with directory watching |
| `parallel` | no | parallel conversion |

`HttpWebhook` alone sends unsigned requests; `HttpDelivery::with_secret` signs them.

## License

Apache-2.0
