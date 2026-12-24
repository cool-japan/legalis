//! Format conversion helpers for legal data interchange.
//!
//! This module provides conversion utilities to/from common legal data formats:
//! - JSON-LD (Linked Data format for semantic web integration)
//! - XML (eXtensible Markup Language for legacy systems)
//! - YAML (Human-readable configuration format)
//! - TOML (Tom's Obvious Minimal Language configuration format)
//!
//! # JSON-LD and XML Support
//!
//! JSON-LD is a lightweight Linked Data format that makes it easy to integrate
//! legal data with semantic web technologies. Each statute can be represented
//! with proper @context and @type annotations.
//!
//! Both [`JsonLdConverter`] and [`XmlConverter`] write format version 2
//! (marked `"legalis:formatVersion": 2` and `format-version="2"`), which
//! carries every field of a statute: all condition variants, effect
//! parameters, temporal validity, derivation sources, applicable entity
//! types and exceptions; reading a version-2 document gives back the
//! statute that was written. Documents written by 0.1.6 (no marker) are
//! read as what they contain: that release wrote only some condition
//! variants structurally and the others as `Custom` display text. Reading
//! is strict: anything not understood is an error, never skipped. Numbers
//! that are NaN or infinite, and (in XML) characters XML 1.0 cannot carry,
//! make writing fail.
//!
//! [`SchemaMigration::migrate_json_ld`] and [`SchemaMigration::migrate_xml`]
//! rewrite a document of an older format version in the current one; the
//! legal `version` of the statute is never changed by a migration.
//!
//! # YAML and TOML Support
//!
//! YAML and TOML provide human-readable configuration formats suitable for
//! statute definitions and legal rule specifications. Both formats support
//! complete round-trip conversion with all statute fields preserved.
//!
//! # Examples
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
//! use legalis_core::formats::JsonLdConverter;
//!
//! let statute = Statute::new(
//!     "tax-credit-2025",
//!     "Low Income Tax Credit",
//!     Effect::new(EffectType::Grant, "Tax credit of $1000")
//! )
//! .with_precondition(Condition::Income {
//!     operator: ComparisonOp::LessThan,
//!     value: 50000
//! })
//! .with_jurisdiction("US");
//!
//! let json_ld = JsonLdConverter::to_json_ld(&statute).unwrap();
//! println!("{}", json_ld);
//!
//! // Round-trip conversion
//! let parsed = JsonLdConverter::from_json_ld(&json_ld).unwrap();
//! assert_eq!(statute.id, parsed.id);
//! ```

use serde_json::Value;

use crate::Statute;

pub(crate) mod json_ld;
mod migration;
mod names;
#[cfg(test)]
pub(crate) mod roundtrip_tests;
mod xml;

pub use json_ld::JSON_LD_FORMAT_VERSION;
pub use migration::{MigratedDocument, SchemaMigration};
pub use xml::{MAX_XML_DEPTH, XML_FORMAT_VERSION};

/// Errors that can occur during format conversion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    /// JSON parsing or serialization failed
    JsonError(String),
    /// XML parsing or serialization failed
    XmlError(String),
    /// YAML parsing or serialization failed
    YamlError(String),
    /// TOML parsing or serialization failed
    TomlError(String),
    /// Required field is missing
    MissingField(String),
    /// Invalid value for a field
    InvalidValue(String),
    /// Unsupported format version
    UnsupportedVersion(String),
}

impl std::fmt::Display for FormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FormatError::JsonError(msg) => write!(f, "JSON error: {}", msg),
            FormatError::XmlError(msg) => write!(f, "XML error: {}", msg),
            FormatError::YamlError(msg) => write!(f, "YAML error: {}", msg),
            FormatError::TomlError(msg) => write!(f, "TOML error: {}", msg),
            FormatError::MissingField(field) => write!(f, "Missing required field: {}", field),
            FormatError::InvalidValue(msg) => write!(f, "Invalid value: {}", msg),
            FormatError::UnsupportedVersion(ver) => write!(f, "Unsupported version: {}", ver),
        }
    }
}

impl std::error::Error for FormatError {}

/// JSON-LD converter for legal data structures.
///
/// Provides conversion to/from JSON-LD format with proper semantic annotations.
///
/// Needs no cargo feature: it is built on `serde_json`, which is always a
/// dependency (the `serde` feature only adds the serde derives of the
/// public types).
pub struct JsonLdConverter;

impl JsonLdConverter {
    /// Convert a statute to JSON-LD format (format version 2).
    ///
    /// The resulting JSON-LD includes:
    /// - @context with legal vocabulary URIs
    /// - @type indicating this is a legal statute
    /// - `legalis:formatVersion` (2)
    /// - every field of the statute: all condition variants, effect
    ///   parameters, temporal validity, derivation sources, applicable
    ///   entity types and exceptions
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidValue`] for a number JSON cannot hold (NaN or
    /// an infinity in a condition) or conditions nested deeper than the
    /// reader accepts.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_core::formats::JsonLdConverter;
    ///
    /// let statute = Statute::new(
    ///     "example",
    ///     "Example Statute",
    ///     Effect::new(EffectType::Grant, "Example grant")
    /// );
    ///
    /// let json_ld = JsonLdConverter::to_json_ld(&statute).unwrap();
    /// assert!(json_ld.contains("@context"));
    /// assert!(json_ld.contains("@type"));
    /// ```
    pub fn to_json_ld(statute: &Statute) -> Result<String, FormatError> {
        let value = json_ld::statute_to_value(statute)?;
        serde_json::to_string_pretty(&value).map_err(|e| FormatError::JsonError(e.to_string()))
    }

    /// Parse a statute from JSON-LD format (format versions 1 and 2).
    ///
    /// Version 2 documents read back to the statute that was written.
    /// Version 1 documents (written by 0.1.6, no `legalis:formatVersion`)
    /// read back to what they contain: `Age`, `Income`, `And`, `Or` and
    /// `Not` conditions as such, every other condition as the `Custom`
    /// display text 0.1.6 wrote for it.
    ///
    /// # Errors
    ///
    /// Any member, condition type or value this reader does not understand
    /// is an error; nothing is skipped. A newer format version is
    /// [`FormatError::UnsupportedVersion`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::formats::JsonLdConverter;
    ///
    /// let json_ld = r#"{
    ///     "@context": {"legalis": "http://legalis.org/vocab#"},
    ///     "@type": "statute",
    ///     "legalis:id": "example",
    ///     "legalis:title": "Example",
    ///     "legalis:version": 1,
    ///     "legalis:effect": {
    ///         "legalis:effectType": "Grant",
    ///         "legalis:description": "Example grant"
    ///     }
    /// }"#;
    ///
    /// let statute = JsonLdConverter::from_json_ld(json_ld).unwrap();
    /// assert_eq!(statute.id, "example");
    /// ```
    pub fn from_json_ld(json_ld: &str) -> Result<Statute, FormatError> {
        let value: Value =
            serde_json::from_str(json_ld).map_err(|e| FormatError::JsonError(e.to_string()))?;
        json_ld::statute_from_value(&value)
    }
}

/// XML converter for legal data structures.
///
/// Provides conversion to/from XML format for interoperability with
/// legacy legal information systems.
pub struct XmlConverter;

impl XmlConverter {
    /// Convert a statute to XML format (format version 2, every field of
    /// the statute).
    ///
    /// # Errors
    ///
    /// [`FormatError::InvalidValue`] for text holding a character XML 1.0
    /// cannot carry (most C0 control characters), a number that is NaN or
    /// infinite, or conditions nested deeper than the reader accepts.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_core::formats::XmlConverter;
    ///
    /// let statute = Statute::new(
    ///     "example",
    ///     "Example Statute",
    ///     Effect::new(EffectType::Grant, "Example grant")
    /// );
    ///
    /// let xml = XmlConverter::to_xml(&statute).unwrap();
    /// assert!(xml.contains("<statute"));
    /// assert!(xml.contains("</statute>"));
    /// ```
    pub fn to_xml(statute: &Statute) -> Result<String, FormatError> {
        xml::statute_to_xml(statute)
    }

    /// Parse a statute from XML format (format versions 1 and 2).
    ///
    /// Version 2 documents read back to the statute that was written.
    /// Version 1 documents (written by 0.1.6, no `format-version`
    /// attribute) read back to what they contain: `Age` and `Income`
    /// conditions as such, every other condition as the `Custom` display
    /// text 0.1.6 wrote for it.
    ///
    /// # Errors
    ///
    /// Any element, attribute or value this reader does not understand is
    /// an error; nothing is skipped. A newer format version is
    /// [`FormatError::UnsupportedVersion`].
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_core::formats::XmlConverter;
    ///
    /// let statute = Statute::new(
    ///     "xml-test",
    ///     "XML Test Statute",
    ///     Effect::new(EffectType::Grant, "Test grant"),
    /// )
    /// .with_jurisdiction("JP")
    /// .with_version(2);
    ///
    /// let xml = XmlConverter::to_xml(&statute).unwrap();
    /// let parsed = XmlConverter::from_xml(&xml).unwrap();
    /// assert_eq!(parsed.id, "xml-test");
    /// assert_eq!(parsed.jurisdiction, Some("JP".to_string()));
    /// assert_eq!(parsed.version, 2);
    /// ```
    pub fn from_xml(xml: &str) -> Result<Statute, FormatError> {
        xml::statute_from_xml(xml)
    }
}

/// YAML converter for legal data structures.
///
/// Provides conversion to/from YAML format for human-readable statute definitions.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// # #[cfg(feature = "yaml")]
/// use legalis_core::formats::YamlConverter;
///
/// # #[cfg(feature = "yaml")]
/// # {
/// let statute = Statute::new(
///     "example",
///     "Example Statute",
///     Effect::new(EffectType::Grant, "Example grant")
/// );
///
/// let yaml = YamlConverter::to_yaml(&statute).unwrap();
/// let parsed = YamlConverter::from_yaml(&yaml).unwrap();
/// assert_eq!(statute.id, parsed.id);
/// # }
/// ```
#[cfg(feature = "yaml")]
pub struct YamlConverter;

#[cfg(feature = "yaml")]
impl YamlConverter {
    /// Convert a statute to YAML format.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    /// # #[cfg(feature = "yaml")]
    /// use legalis_core::formats::YamlConverter;
    ///
    /// # #[cfg(feature = "yaml")]
    /// # {
    /// let statute = Statute::new(
    ///     "tax-credit-2025",
    ///     "Low Income Tax Credit",
    ///     Effect::new(EffectType::Grant, "Tax credit")
    /// )
    /// .with_precondition(Condition::Income {
    ///     operator: ComparisonOp::LessThan,
    ///     value: 50000
    /// })
    /// .with_jurisdiction("US");
    ///
    /// let yaml = YamlConverter::to_yaml(&statute).unwrap();
    /// assert!(yaml.contains("id:"));
    /// assert!(yaml.contains("title:"));
    /// # }
    /// ```
    pub fn to_yaml(statute: &Statute) -> Result<String, FormatError> {
        on_converter_stack(
            || serde_yaml::to_string(statute).map_err(|e| FormatError::YamlError(e.to_string())),
            FormatError::YamlError,
        )
    }

    /// Parse a statute from YAML format.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// # #[cfg(feature = "yaml")]
    /// use legalis_core::formats::YamlConverter;
    ///
    /// # #[cfg(feature = "yaml")]
    /// # {
    /// let statute = Statute::new(
    ///     "example",
    ///     "Example Statute",
    ///     Effect::new(EffectType::Grant, "Example grant")
    /// );
    ///
    /// let yaml = YamlConverter::to_yaml(&statute).unwrap();
    /// let parsed = YamlConverter::from_yaml(&yaml).unwrap();
    /// assert_eq!(statute.id, parsed.id);
    /// assert_eq!(statute.title, parsed.title);
    /// # }
    /// ```
    pub fn from_yaml(yaml: &str) -> Result<Statute, FormatError> {
        on_converter_stack(
            || serde_yaml::from_str(yaml).map_err(|e| FormatError::YamlError(e.to_string())),
            FormatError::YamlError,
        )
    }

    /// Parse multiple statutes from a YAML document.
    ///
    /// Supports both YAML arrays and YAML document separators (---).
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// # #[cfg(feature = "yaml")]
    /// use legalis_core::formats::YamlConverter;
    ///
    /// # #[cfg(feature = "yaml")]
    /// # {
    /// let yaml = r#"
    /// - id: law-1
    ///   title: First Law
    ///   effect:
    ///     effect_type: Grant
    ///     description: Grant benefit
    ///     parameters: {}
    ///   preconditions: []
    ///   temporal_validity: {}
    ///   version: 1
    ///   derives_from: []
    ///   applies_to: []
    ///   exceptions: []
    /// - id: law-2
    ///   title: Second Law
    ///   effect:
    ///     effect_type: Revoke
    ///     description: Revoke benefit
    ///     parameters: {}
    ///   preconditions: []
    ///   temporal_validity: {}
    ///   version: 1
    ///   derives_from: []
    ///   applies_to: []
    ///   exceptions: []
    /// "#;
    ///
    /// let statutes = YamlConverter::from_yaml_multi(yaml).unwrap();
    /// assert_eq!(statutes.len(), 2);
    /// assert_eq!(statutes[0].id, "law-1");
    /// assert_eq!(statutes[1].id, "law-2");
    /// # }
    /// ```
    pub fn from_yaml_multi(yaml: &str) -> Result<Vec<Statute>, FormatError> {
        on_converter_stack(
            || serde_yaml::from_str(yaml).map_err(|e| FormatError::YamlError(e.to_string())),
            FormatError::YamlError,
        )
    }
}

/// TOML converter for legal data structures.
///
/// Provides conversion to/from TOML format for configuration-style statute definitions.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// # #[cfg(feature = "toml")]
/// use legalis_core::formats::TomlConverter;
///
/// # #[cfg(feature = "toml")]
/// # {
/// let statute = Statute::new(
///     "example",
///     "Example Statute",
///     Effect::new(EffectType::Grant, "Example grant")
/// );
///
/// let toml = TomlConverter::to_toml(&statute).unwrap();
/// let parsed = TomlConverter::from_toml(&toml).unwrap();
/// assert_eq!(statute.id, parsed.id);
/// # }
/// ```
#[cfg(feature = "toml")]
pub struct TomlConverter;

#[cfg(feature = "toml")]
impl TomlConverter {
    /// Convert a statute to TOML format.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType, Condition, ComparisonOp};
    /// # #[cfg(feature = "toml")]
    /// use legalis_core::formats::TomlConverter;
    ///
    /// # #[cfg(feature = "toml")]
    /// # {
    /// let statute = Statute::new(
    ///     "tax-credit-2025",
    ///     "Low Income Tax Credit",
    ///     Effect::new(EffectType::Grant, "Tax credit")
    /// )
    /// .with_jurisdiction("US")
    /// .with_version(1);
    ///
    /// let toml = TomlConverter::to_toml(&statute).unwrap();
    /// assert!(toml.contains("id ="));
    /// assert!(toml.contains("title ="));
    /// # }
    /// ```
    pub fn to_toml(statute: &Statute) -> Result<String, FormatError> {
        on_converter_stack(
            || toml::to_string(statute).map_err(|e| FormatError::TomlError(e.to_string())),
            FormatError::TomlError,
        )
    }

    /// Parse a statute from TOML format.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// # #[cfg(feature = "toml")]
    /// use legalis_core::formats::TomlConverter;
    ///
    /// # #[cfg(feature = "toml")]
    /// # {
    /// let statute = Statute::new(
    ///     "example",
    ///     "Example Statute",
    ///     Effect::new(EffectType::Grant, "Example grant")
    /// );
    ///
    /// let toml = TomlConverter::to_toml(&statute).unwrap();
    /// let parsed = TomlConverter::from_toml(&toml).unwrap();
    /// assert_eq!(statute.id, parsed.id);
    /// assert_eq!(statute.title, parsed.title);
    /// # }
    /// ```
    pub fn from_toml(toml: &str) -> Result<Statute, FormatError> {
        on_converter_stack(
            || toml::from_str(toml).map_err(|e| FormatError::TomlError(e.to_string())),
            FormatError::TomlError,
        )
    }
}

/// Stack of the thread [`YamlConverter`] and [`TomlConverter`] run the
/// `serde_yaml` / `toml` serializers and parsers on. They use a large stack
/// frame per level of a nested condition (measured in a debug build: about
/// 15 KiB per level for `toml`, so 40 levels do not fit in 512 KiB; YAML
/// reading of 100 levels of `And` does not fit either); serde stops a
/// condition nested deeper than [`crate::MAX_CONDITION_DEPTH`], which then
/// fits with room to spare. The stack is reserved address space; only the
/// pages used are committed.
#[cfg(any(feature = "yaml", feature = "toml"))]
const CONVERTER_STACK: usize = 64 * 1024 * 1024;

/// Runs `work` on a thread with a [`CONVERTER_STACK`] stack, so that a
/// nested condition within the limit converts whatever the caller's stack
/// is. Where no thread can be started (a target without threads), `work`
/// runs on the caller's thread. `failure` makes the error of a converter
/// thread that panicked.
#[cfg(any(feature = "yaml", feature = "toml"))]
fn on_converter_stack<T: Send>(
    work: impl FnOnce() -> Result<T, FormatError> + Send,
    failure: fn(String) -> FormatError,
) -> Result<T, FormatError> {
    let mut pending = Some(work);
    let spawned = std::thread::scope(|scope| {
        let slot = &mut pending;
        let worker = std::thread::Builder::new()
            .name("legalis-format".to_string())
            .stack_size(CONVERTER_STACK)
            .spawn_scoped(scope, move || slot.take().map(|work| work()));
        match worker {
            Ok(handle) => Some(
                handle
                    .join()
                    .unwrap_or_else(|_| Some(Err(failure("the converter panicked".to_string())))),
            ),
            Err(_) => None,
        }
    });
    match (spawned, pending.take()) {
        (Some(Some(result)), _) => result,
        (_, Some(work)) => work(),
        (_, None) => Err(failure("the converter did not run".to_string())),
    }
}

/// Streaming deserializer for large statute collections.
///
/// This module provides streaming deserialization support to process
/// large statute collections without loading everything into memory.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// # #[cfg(feature = "yaml")]
/// use legalis_core::formats::StreamingDeserializer;
///
/// # #[cfg(feature = "yaml")]
/// # {
/// let yaml = r#"
/// - id: law-1
///   title: First Law
///   effect:
///     effect_type: Grant
///     description: Grant benefit
///     parameters: {}
///   preconditions: []
///   temporal_validity: {}
///   version: 1
///   derives_from: []
///   applies_to: []
///   exceptions: []
/// - id: law-2
///   title: Second Law
///   effect:
///     effect_type: Revoke
///     description: Revoke benefit
///     parameters: {}
///   preconditions: []
///   temporal_validity: {}
///   version: 1
///   derives_from: []
///   applies_to: []
///   exceptions: []
/// "#;
///
/// let mut count = 0;
/// StreamingDeserializer::from_yaml_stream(yaml.as_bytes(), |statute| {
///     count += 1;
///     println!("Processing statute: {}", statute.id);
///     Ok(())
/// }).unwrap();
/// assert_eq!(count, 2);
/// # }
/// ```
#[cfg(any(feature = "yaml", feature = "serde"))]
pub struct StreamingDeserializer;

#[cfg(any(feature = "yaml", feature = "serde"))]
impl StreamingDeserializer {
    /// Stream statutes from a YAML document.
    ///
    /// Calls the provided callback for each statute in the stream.
    /// This is memory-efficient for large datasets.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::formats::StreamingDeserializer;
    /// # #[cfg(feature = "yaml")]
    /// # {
    ///
    /// let yaml = r#"
    /// - id: law-1
    ///   title: First Law
    ///   effect:
    ///     effect_type: Grant
    ///     description: Grant benefit
    ///     parameters: {}
    ///   preconditions: []
    ///   temporal_validity: {}
    ///   version: 1
    ///   derives_from: []
    ///   applies_to: []
    ///   exceptions: []
    /// "#;
    ///
    /// let mut ids = Vec::new();
    /// StreamingDeserializer::from_yaml_stream(yaml.as_bytes(), |statute| {
    ///     ids.push(statute.id.clone());
    ///     Ok(())
    /// }).unwrap();
    /// assert_eq!(ids, vec!["law-1"]);
    /// # }
    /// ```
    #[cfg(feature = "yaml")]
    pub fn from_yaml_stream<R, F>(reader: R, mut callback: F) -> Result<(), FormatError>
    where
        R: std::io::Read,
        F: FnMut(Statute) -> Result<(), FormatError>,
    {
        let statutes: Vec<Statute> =
            serde_yaml::from_reader(reader).map_err(|e| FormatError::YamlError(e.to_string()))?;

        for statute in statutes {
            callback(statute)?;
        }

        Ok(())
    }

    /// Stream statutes from a JSON array.
    ///
    /// Calls the provided callback for each statute in the stream.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::formats::StreamingDeserializer;
    /// # #[cfg(feature = "serde")]
    /// # {
    ///
    /// let json = r#"[
    ///   {
    ///     "id": "law-1",
    ///     "title": "First Law",
    ///     "effect": {
    ///       "effect_type": "Grant",
    ///       "description": "Grant benefit",
    ///       "parameters": {}
    ///     },
    ///     "preconditions": [],
    ///     "temporal_validity": {},
    ///     "version": 1,
    ///     "derives_from": [],
    ///     "applies_to": [],
    ///     "exceptions": []
    ///   }
    /// ]"#;
    ///
    /// let mut count = 0;
    /// StreamingDeserializer::from_json_stream(json.as_bytes(), |_statute| {
    ///     count += 1;
    ///     Ok(())
    /// }).unwrap();
    /// assert_eq!(count, 1);
    /// # }
    /// ```
    #[cfg(feature = "serde")]
    pub fn from_json_stream<R, F>(reader: R, mut callback: F) -> Result<(), FormatError>
    where
        R: std::io::Read,
        F: FnMut(Statute) -> Result<(), FormatError>,
    {
        let statutes: Vec<Statute> =
            serde_json::from_reader(reader).map_err(|e| FormatError::JsonError(e.to_string()))?;

        for statute in statutes {
            callback(statute)?;
        }

        Ok(())
    }
}

/// Content-addressable hashing for statutes.
///
/// Since 0.1.7 the hash is the canonical statute digest of
/// [`crate::digest`]: SHA-256 over the RFC 8785 canonical form of every
/// field of the statute, domain-separated as [`crate::digest::STATUTE_DOMAIN`]
/// and independent of the order of effect parameters. It is used for
/// de-duplication, version control, integrity verification and
/// content-addressable storage.
///
/// Hashes stored by 0.1.6 (SHA-256 over a concatenation of some fields and
/// the display text of the conditions) differ from these; check them with
/// [`StatuteHasher::verify_legacy_v016`], and re-hash.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_core::formats::StatuteHasher;
///
/// let statute = Statute::new(
///     "example",
///     "Example Statute",
///     Effect::new(EffectType::Grant, "Example grant")
/// );
///
/// let hash = StatuteHasher::try_hash(&statute).unwrap();
/// assert_eq!(hash.len(), 64); // SHA-256 hex string
/// assert!(StatuteHasher::try_verify(&statute, &hash).unwrap());
/// ```
pub struct StatuteHasher;

impl StatuteHasher {
    /// The canonical content digest of `statute` as lowercase hex (see
    /// [`crate::digest::statute_digest`]).
    ///
    /// # Errors
    ///
    /// [`crate::digest::DigestError`] when the digest cannot be computed.
    pub fn try_hash(statute: &Statute) -> Result<String, crate::digest::DigestError> {
        crate::digest::statute_digest(statute).map(|d| d.to_hex())
    }

    /// Whether `statute` has the canonical digest `expected_hash` (lowercase
    /// or uppercase hex). Malformed hex is a mismatch.
    ///
    /// # Errors
    ///
    /// [`crate::digest::DigestError`] when the digest cannot be computed.
    pub fn try_verify(
        statute: &Statute,
        expected_hash: &str,
    ) -> Result<bool, crate::digest::DigestError> {
        let Ok(expected) = legalis_crypto::Digest::<32>::from_hex(expected_hash) else {
            return Ok(false);
        };
        crate::digest::verify_statute_digest(statute, &expected)
    }

    /// Compute the content hash of a statute (hex).
    ///
    /// Returns the same value as [`StatuteHasher::try_hash`]. If the digest
    /// cannot be computed this returns an empty string, which never
    /// verifies; use `try_hash` to see the error.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_core::formats::StatuteHasher;
    ///
    /// let statute1 = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "Grant"));
    /// let statute2 = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "Grant"));
    ///
    /// // Identical content produces identical hashes
    /// # #[allow(deprecated)]
    /// # {
    /// assert_eq!(StatuteHasher::try_hash(&statute1).unwrap(), StatuteHasher::try_hash(&statute2).unwrap());
    /// # }
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "use StatuteHasher::try_hash (or legalis_core::digest::statute_digest), which reports errors"
    )]
    ///
    /// The signature cannot carry an error: if the digest cannot be computed
    /// this returns an empty string, which is never a valid digest and never
    /// verifies. The digest model is flat (no nesting deeper than a few
    /// levels) and holds no number JSON cannot represent, so this case is
    /// not expected; [`StatuteHasher::try_hash`] reports it.
    pub fn hash(statute: &Statute) -> String {
        Self::try_hash(statute).unwrap_or_default()
    }

    /// Verify that a statute matches its expected hash (as returned by
    /// [`StatuteHasher::try_hash`]). A digest that cannot be computed does
    /// not verify.
    #[deprecated(
        since = "0.1.7",
        note = "use StatuteHasher::try_verify, which reports errors"
    )]
    pub fn verify(statute: &Statute, expected_hash: &str) -> bool {
        Self::try_verify(statute, expected_hash).unwrap_or(false)
    }

    /// Checks a hash stored by legalis-core 0.1.6 (`StatuteHasher::hash` of
    /// that release). Read path for old records only: that hash covers
    /// fewer fields (not effect parameters, temporal validity or exception
    /// conditions) and concatenates them without separators, so different
    /// statutes can share it. Re-hash with [`StatuteHasher::try_hash`].
    #[must_use]
    pub fn verify_legacy_v016(statute: &Statute, expected_hash: &str) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(statute.id.as_bytes());
        buf.extend_from_slice(statute.title.as_bytes());
        buf.extend_from_slice(statute.effect.description.as_bytes());
        buf.extend_from_slice(format!("{:?}", statute.effect.effect_type).as_bytes());
        for precondition in &statute.preconditions {
            buf.extend_from_slice(format!("{}", precondition).as_bytes());
        }
        if let Some(ref discretion) = statute.discretion_logic {
            buf.extend_from_slice(discretion.as_bytes());
        }
        if let Some(ref jurisdiction) = statute.jurisdiction {
            buf.extend_from_slice(jurisdiction.as_bytes());
        }
        buf.extend_from_slice(statute.version.to_string().as_bytes());
        for source in &statute.derives_from {
            buf.extend_from_slice(source.as_bytes());
        }
        for entity_type in &statute.applies_to {
            buf.extend_from_slice(entity_type.as_bytes());
        }
        for exception in &statute.exceptions {
            buf.extend_from_slice(exception.id.as_bytes());
            buf.extend_from_slice(exception.description.as_bytes());
        }
        let Ok(expected) = legalis_crypto::Digest::<32>::from_hex(expected_hash) else {
            return false;
        };
        legalis_crypto::hash::sha256(&buf) == expected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ComparisonOp, Condition, Effect, EffectType};

    #[test]
    #[cfg(feature = "serde")]
    fn test_json_ld_roundtrip_basic() {
        let statute = Statute::new(
            "test-1",
            "Test Statute",
            Effect::new(EffectType::Grant, "Test grant"),
        );

        let json_ld = JsonLdConverter::to_json_ld(&statute).unwrap();
        let parsed = JsonLdConverter::from_json_ld(&json_ld).unwrap();

        assert_eq!(statute.id, parsed.id);
        assert_eq!(statute.title, parsed.title);
    }

    #[test]
    #[cfg(feature = "serde")]
    fn test_json_ld_with_jurisdiction() {
        let statute = Statute::new(
            "test-2",
            "Test Statute",
            Effect::new(EffectType::Prohibition, "Test prohibition"),
        )
        .with_jurisdiction("US-CA")
        .with_version(2);

        let json_ld = JsonLdConverter::to_json_ld(&statute).unwrap();
        let parsed = JsonLdConverter::from_json_ld(&json_ld).unwrap();

        assert_eq!(parsed.jurisdiction, Some("US-CA".to_string()));
        assert_eq!(parsed.version, 2);
    }

    #[test]
    fn test_xml_basic() {
        let statute = Statute::new(
            "test-3",
            "Test Statute",
            Effect::new(EffectType::Obligation, "Test obligation"),
        );

        let xml = XmlConverter::to_xml(&statute).unwrap();
        assert!(xml.contains("<statute"));
        assert!(xml.contains("<id>test-3</id>"));
        assert!(xml.contains("<title>Test Statute</title>"));
        assert!(xml.contains("</statute>"));
    }

    #[test]
    fn test_xml_escape() {
        let statute = Statute::new(
            "test-4",
            "Test <Statute> & \"Quote\"",
            Effect::new(EffectType::Grant, "Test 'grant'"),
        );

        let xml = XmlConverter::to_xml(&statute).unwrap();
        assert!(xml.contains("&lt;Statute&gt;"));
        assert!(xml.contains("&amp;"));
        // Quotes need no escaping in element text (they are escaped in
        // attribute values); the text reads back exactly.
        let parsed = XmlConverter::from_xml(&xml).unwrap();
        assert_eq!(parsed.title, statute.title);
        assert_eq!(parsed.effect.description, statute.effect.description);
    }

    #[test]
    fn test_xml_roundtrip_escaped_entities() {
        // `quick-xml` 0.40 emits entity references as separate events and splits
        // the surrounding text, so this round-trip guards that `from_xml`
        // reassembles entities (and the spaces around them) into the exact value.
        let statute = Statute::new(
            "test-escape-rt",
            "Test <Statute> & \"Quote\"",
            Effect::new(EffectType::Grant, "Fee is 5 < 10 & > 1"),
        )
        .with_discretion("if a & b > c then 'allow'");

        let xml = XmlConverter::to_xml(&statute).unwrap();
        let parsed = XmlConverter::from_xml(&xml).unwrap();

        assert_eq!(parsed.id, "test-escape-rt");
        assert_eq!(parsed.title, "Test <Statute> & \"Quote\"");
        assert_eq!(parsed.effect.description, "Fee is 5 < 10 & > 1");
        assert_eq!(
            parsed.discretion_logic.as_deref(),
            Some("if a & b > c then 'allow'")
        );
    }

    #[test]
    #[cfg(feature = "yaml")]
    fn test_yaml_roundtrip_basic() {
        let statute = Statute::new(
            "test-5",
            "Test YAML Statute",
            Effect::new(EffectType::Grant, "YAML test grant"),
        );

        let yaml = YamlConverter::to_yaml(&statute).unwrap();
        let parsed = YamlConverter::from_yaml(&yaml).unwrap();

        assert_eq!(statute.id, parsed.id);
        assert_eq!(statute.title, parsed.title);
        assert_eq!(statute.effect.description, parsed.effect.description);
    }

    #[test]
    #[cfg(feature = "yaml")]
    fn test_yaml_with_jurisdiction() {
        let statute = Statute::new(
            "test-6",
            "Test YAML Statute",
            Effect::new(EffectType::Revoke, "YAML revoke"),
        )
        .with_jurisdiction("EU")
        .with_version(3);

        let yaml = YamlConverter::to_yaml(&statute).unwrap();
        let parsed = YamlConverter::from_yaml(&yaml).unwrap();

        assert_eq!(parsed.jurisdiction, Some("EU".to_string()));
        assert_eq!(parsed.version, 3);
    }

    #[test]
    #[cfg(feature = "yaml")]
    fn test_yaml_multi() {
        let statute1 = Statute::new(
            "multi-1",
            "First Statute",
            Effect::new(EffectType::Grant, "First grant"),
        );
        let statute2 = Statute::new(
            "multi-2",
            "Second Statute",
            Effect::new(EffectType::Obligation, "Second obligation"),
        );

        let statutes = vec![statute1, statute2];
        let yaml = serde_yaml::to_string(&statutes).unwrap();
        let parsed = YamlConverter::from_yaml_multi(&yaml).unwrap();

        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "multi-1");
        assert_eq!(parsed[1].id, "multi-2");
    }

    #[test]
    #[cfg(feature = "toml")]
    fn test_toml_roundtrip_basic() {
        let statute = Statute::new(
            "test-7",
            "Test TOML Statute",
            Effect::new(EffectType::Grant, "TOML test grant"),
        );

        let toml = TomlConverter::to_toml(&statute).unwrap();
        let parsed = TomlConverter::from_toml(&toml).unwrap();

        assert_eq!(statute.id, parsed.id);
        assert_eq!(statute.title, parsed.title);
        assert_eq!(statute.effect.description, parsed.effect.description);
    }

    #[test]
    #[cfg(feature = "toml")]
    fn test_toml_with_jurisdiction() {
        let statute = Statute::new(
            "test-8",
            "Test TOML Statute",
            Effect::new(EffectType::Prohibition, "TOML prohibition"),
        )
        .with_jurisdiction("UK")
        .with_version(5);

        let toml = TomlConverter::to_toml(&statute).unwrap();
        let parsed = TomlConverter::from_toml(&toml).unwrap();

        assert_eq!(parsed.jurisdiction, Some("UK".to_string()));
        assert_eq!(parsed.version, 5);
    }

    #[test]
    #[cfg(feature = "yaml")]
    fn test_streaming_yaml() {
        let yaml = r#"
- id: stream-1
  title: First Statute
  effect:
    effect_type: Grant
    description: Grant benefit
    parameters: {}
  preconditions: []
  temporal_validity: {}
  version: 1
  derives_from: []
  applies_to: []
  exceptions: []
- id: stream-2
  title: Second Statute
  effect:
    effect_type: Revoke
    description: Revoke benefit
    parameters: {}
  preconditions: []
  temporal_validity: {}
  version: 1
  derives_from: []
  applies_to: []
  exceptions: []
"#;

        let mut ids = Vec::new();
        StreamingDeserializer::from_yaml_stream(yaml.as_bytes(), |statute| {
            ids.push(statute.id.clone());
            Ok(())
        })
        .unwrap();

        assert_eq!(ids, vec!["stream-1", "stream-2"]);
    }

    #[test]
    #[cfg(feature = "serde")]
    fn test_streaming_json() {
        let json = r#"[
  {
    "id": "json-stream-1",
    "title": "First Statute",
    "effect": {
      "effect_type": "Grant",
      "description": "Grant benefit",
      "parameters": {}
    },
    "preconditions": [],
    "temporal_validity": {},
    "version": 1,
    "derives_from": [],
    "applies_to": [],
    "exceptions": []
  }
]"#;

        let mut count = 0;
        StreamingDeserializer::from_json_stream(json.as_bytes(), |statute| {
            assert_eq!(statute.id, "json-stream-1");
            count += 1;
            Ok(())
        })
        .unwrap();

        assert_eq!(count, 1);
    }

    #[test]
    fn test_statute_hashing() {
        let statute1 = Statute::new(
            "hash-test",
            "Hash Test Statute",
            Effect::new(EffectType::Grant, "Grant"),
        );

        let statute2 = Statute::new(
            "hash-test",
            "Hash Test Statute",
            Effect::new(EffectType::Grant, "Grant"),
        );

        let hash1 = StatuteHasher::try_hash(&statute1).unwrap();
        let hash2 = StatuteHasher::try_hash(&statute2).unwrap();

        // Identical content produces identical hashes
        assert_eq!(hash1, hash2);
        assert_eq!(hash1.len(), 64); // SHA-256 hex string

        // Different content produces different hashes
        let statute3 = statute1.with_version(2);
        let hash3 = StatuteHasher::try_hash(&statute3).unwrap();
        assert_ne!(hash1, hash3);
    }

    // 0.1.6 concatenated fields without framing ("ab"+"c" == "a"+"bc") and
    // left out effect parameters, temporal validity and exception
    // conditions; every pair below shared a hash there.
    #[test]
    fn statute_hash_is_framed_and_covers_every_field() {
        let grant = || Effect::new(EffectType::Grant, "g");
        let h = |s: &Statute| StatuteHasher::try_hash(s).unwrap();
        assert_ne!(
            h(&Statute::new("ab", "c", grant())),
            h(&Statute::new("a", "bc", grant()))
        );
        let base = Statute::new("s", "t", grant());
        let mut param = base.clone();
        param.effect.parameters.insert("amount".into(), "1".into());
        let mut temporal = base.clone();
        temporal.temporal_validity.effective_date = chrono::NaiveDate::from_ymd_opt(2025, 1, 1);
        let exception = |c: Condition| {
            let mut s = base.clone();
            s.exceptions.push(crate::StatuteException {
                id: "x".into(),
                description: "d".into(),
                condition: c,
            });
            s
        };
        let e1 = exception(Condition::age(ComparisonOp::LessThan, 16));
        let e2 = exception(Condition::age(ComparisonOp::LessThan, 17));
        for other in [&param, &temporal, &e1] {
            assert_ne!(h(&base), h(other));
            assert!(!StatuteHasher::try_verify(other, &h(&base)).unwrap());
        }
        assert_ne!(h(&e1), h(&e2));
    }

    #[test]
    fn test_statute_hash_verification() {
        let statute = Statute::new(
            "verify-test",
            "Verification Test",
            Effect::new(EffectType::Grant, "Grant"),
        );

        let hash = StatuteHasher::try_hash(&statute).unwrap();
        assert!(StatuteHasher::try_verify(&statute, &hash).unwrap());

        // Modified statute fails verification
        let modified = statute.with_version(2);
        assert!(!StatuteHasher::try_verify(&modified, &hash).unwrap());
    }

    #[test]
    fn test_xml_roundtrip_basic() {
        let statute = Statute::new(
            "xml-rt-1",
            "XML Roundtrip Statute",
            Effect::new(EffectType::Obligation, "Test obligation"),
        );

        let xml = XmlConverter::to_xml(&statute).unwrap();
        let parsed = XmlConverter::from_xml(&xml).unwrap();

        assert_eq!(statute.id, parsed.id);
        assert_eq!(statute.title, parsed.title);
        assert_eq!(
            format!("{:?}", statute.effect.effect_type),
            format!("{:?}", parsed.effect.effect_type)
        );
        assert_eq!(statute.effect.description, parsed.effect.description);
    }

    #[test]
    fn test_xml_roundtrip_with_jurisdiction_version() {
        let statute = Statute::new(
            "xml-rt-2",
            "XML Roundtrip With Jurisdiction",
            Effect::new(EffectType::Grant, "Grant benefit"),
        )
        .with_jurisdiction("JP")
        .with_version(3);

        let xml = XmlConverter::to_xml(&statute).unwrap();
        let parsed = XmlConverter::from_xml(&xml).unwrap();

        assert_eq!(parsed.id, "xml-rt-2");
        assert_eq!(parsed.jurisdiction, Some("JP".to_string()));
        assert_eq!(parsed.version, 3);
    }

    #[test]
    fn test_xml_roundtrip_effect_types() {
        for effect_type in [
            EffectType::Grant,
            EffectType::Revoke,
            EffectType::Obligation,
            EffectType::Prohibition,
            EffectType::MonetaryTransfer,
            EffectType::StatusChange,
            EffectType::Custom,
        ] {
            let statute = Statute::new(
                "xml-et-test",
                "Effect Type Test",
                Effect::new(effect_type.clone(), "Test description"),
            );
            let xml = XmlConverter::to_xml(&statute).unwrap();
            let parsed = XmlConverter::from_xml(&xml).unwrap();
            assert_eq!(
                format!("{:?}", statute.effect.effect_type),
                format!("{:?}", parsed.effect.effect_type)
            );
        }
    }

    #[test]
    fn test_xml_roundtrip_with_discretion() {
        let statute = Statute::new(
            "xml-rt-3",
            "Discretion Test",
            Effect::new(EffectType::Grant, "Discretionary grant"),
        )
        .with_discretion("judicial_discretion_allowed");

        let xml = XmlConverter::to_xml(&statute).unwrap();
        let parsed = XmlConverter::from_xml(&xml).unwrap();

        assert_eq!(
            parsed.discretion_logic,
            Some("judicial_discretion_allowed".to_string())
        );
    }
}
