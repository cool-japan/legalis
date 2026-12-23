//! Migration of statute documents between format versions.
//!
//! The JSON-LD and XML documents of this crate carry a format version:
//!
//! | Version | Written by | Marker |
//! |---|---|---|
//! | 1 | 0.1.6 and earlier | none |
//! | 2 | 0.1.7 | `"legalis:formatVersion": 2` / `format-version="2"` |
//!
//! [`SchemaMigration::migrate_json_ld`] and [`SchemaMigration::migrate_xml`]
//! read a document of any supported version with the strict readers of
//! [`super::JsonLdConverter`] / [`super::XmlConverter`] and write it in the
//! current version. A migration changes the *representation* only: the
//! legal `version` of the statute, its jurisdiction and every other field
//! keep the values the document holds.
//!
//! A migration cannot recover what an older writer did not record. Version
//! 1 wrote most condition kinds as `Custom` display text (for example
//! `NOT (age < 18)`), and no derivation sources, applicable entity types or
//! exceptions; those conditions stay `Custom` in the migrated document and
//! [`MigratedDocument::custom_conditions`] counts them, so a caller can
//! decide whether the document needs to be re-authored.

use super::{FormatError, json_ld, xml};
use crate::{Condition, Statute};

/// A document rewritten in the current format version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigratedDocument {
    /// The document in [`SchemaMigration::CURRENT_VERSION`].
    pub document: String,
    /// The format version of the input document.
    pub from_version: u32,
    /// The format version of [`MigratedDocument::document`].
    pub to_version: u32,
    /// The number of `Custom` conditions (preconditions and exception
    /// conditions, at any depth) in the statute: text the source document
    /// held instead of a structured condition.
    pub custom_conditions: usize,
}

/// Schema (format version) migration of statute documents.
///
/// # Examples
///
/// ```
/// use legalis_core::formats::SchemaMigration;
///
/// // A document written by 0.1.6 (format version 1, no marker).
/// let v1 = r#"{
///     "@type": "statute",
///     "legalis:id": "example",
///     "legalis:title": "Example",
///     "legalis:version": 7,
///     "legalis:effect": {
///         "legalis:effectType": "Grant",
///         "legalis:description": "Example grant"
///     }
/// }"#;
///
/// let migrated = SchemaMigration::migrate_json_ld(v1).unwrap();
/// assert_eq!(migrated.from_version, 1);
/// assert_eq!(migrated.to_version, SchemaMigration::current_version());
/// assert!(migrated.document.contains("\"legalis:formatVersion\": 2"));
///
/// // The legal version of the statute is untouched.
/// let statute = legalis_core::formats::JsonLdConverter::from_json_ld(&migrated.document).unwrap();
/// assert_eq!(statute.version, 7);
/// ```
pub struct SchemaMigration;

impl SchemaMigration {
    /// The format version written by this release (the same for JSON-LD
    /// and XML).
    pub const CURRENT_VERSION: u32 = 2;

    /// The oldest format version this release reads.
    pub const OLDEST_VERSION: u32 = 1;

    /// Rewrites a JSON-LD statute document of any supported format version
    /// in the current one.
    ///
    /// # Errors
    ///
    /// The errors of [`super::JsonLdConverter::from_json_ld`] (malformed or
    /// unknown content, a newer format version) and of
    /// [`super::JsonLdConverter::to_json_ld`].
    pub fn migrate_json_ld(document: &str) -> Result<MigratedDocument, FormatError> {
        let value: serde_json::Value =
            serde_json::from_str(document).map_err(|e| FormatError::JsonError(e.to_string()))?;
        let (statute, from) = json_ld::statute_from_value_versioned(&value)?;
        let from_version = u32::try_from(from).map_err(|_| {
            FormatError::UnsupportedVersion(format!("JSON-LD format version {from}"))
        })?;
        let document = super::JsonLdConverter::to_json_ld(&statute)?;
        Ok(MigratedDocument {
            document,
            from_version,
            to_version: json_ld_version()?,
            custom_conditions: count_custom(&statute),
        })
    }

    /// Rewrites an XML statute document of any supported format version in
    /// the current one.
    ///
    /// # Errors
    ///
    /// The errors of [`super::XmlConverter::from_xml`] and
    /// [`super::XmlConverter::to_xml`].
    pub fn migrate_xml(document: &str) -> Result<MigratedDocument, FormatError> {
        let (statute, from_version) = xml::statute_from_xml_versioned(document)?;
        let document = super::XmlConverter::to_xml(&statute)?;
        Ok(MigratedDocument {
            document,
            from_version,
            to_version: xml::XML_FORMAT_VERSION,
            custom_conditions: count_custom(&statute),
        })
    }

    /// Checks the version pair and returns `statute` unchanged.
    ///
    /// An in-memory [`Statute`] has no format version: it is the same value
    /// whichever document version it was read from, so there is nothing to
    /// migrate. 0.1.6 overwrote the legal `version` of the statute with the
    /// target schema version and set the jurisdiction `"UNSPECIFIED"`; this
    /// release changes no field.
    ///
    /// # Errors
    ///
    /// [`FormatError::UnsupportedVersion`] when `from_version` is newer than
    /// `to_version` or either is not a format version this release knows
    /// (see [`SchemaMigration::can_migrate`]).
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_core::formats::SchemaMigration;
    ///
    /// let statute = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "Grant"))
    ///     .with_version(5);
    ///
    /// # #[allow(deprecated)]
    /// let migrated = SchemaMigration::migrate(statute, 1, 2).unwrap();
    /// assert_eq!(migrated.version, 5);
    /// assert_eq!(migrated.jurisdiction, None);
    /// ```
    #[deprecated(
        since = "0.1.7",
        note = "an in-memory Statute has no format version; migrate documents with SchemaMigration::migrate_json_ld or SchemaMigration::migrate_xml"
    )]
    pub fn migrate(
        statute: Statute,
        from_version: u32,
        to_version: u32,
    ) -> Result<Statute, FormatError> {
        if from_version > to_version {
            return Err(FormatError::UnsupportedVersion(format!(
                "Cannot migrate backwards from {} to {}",
                from_version, to_version
            )));
        }
        if !Self::can_migrate(from_version, to_version) {
            return Err(FormatError::UnsupportedVersion(format!(
                "unknown format version in {from_version} -> {to_version} (known: {}..={})",
                Self::OLDEST_VERSION,
                Self::CURRENT_VERSION
            )));
        }
        Ok(statute)
    }

    /// Whether a document of format version `from_version` can be migrated
    /// to `to_version`: both are known format versions and the migration
    /// goes forward (or nowhere).
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::formats::SchemaMigration;
    ///
    /// assert!(SchemaMigration::can_migrate(1, 2));
    /// assert!(SchemaMigration::can_migrate(2, 2));
    /// assert!(!SchemaMigration::can_migrate(2, 1)); // Cannot migrate backwards
    /// assert!(!SchemaMigration::can_migrate(1, 3)); // No format version 3
    /// ```
    pub fn can_migrate(from_version: u32, to_version: u32) -> bool {
        Self::OLDEST_VERSION <= from_version
            && from_version <= to_version
            && to_version <= Self::CURRENT_VERSION
    }

    /// The format version written by this release.
    ///
    /// 0.1.6 returned 3, a number no document format ever had.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::formats::{SchemaMigration, JSON_LD_FORMAT_VERSION, XML_FORMAT_VERSION};
    ///
    /// assert_eq!(SchemaMigration::current_version(), 2);
    /// assert_eq!(u64::from(SchemaMigration::current_version()), JSON_LD_FORMAT_VERSION);
    /// assert_eq!(SchemaMigration::current_version(), XML_FORMAT_VERSION);
    /// ```
    pub fn current_version() -> u32 {
        Self::CURRENT_VERSION
    }
}

fn json_ld_version() -> Result<u32, FormatError> {
    u32::try_from(json_ld::JSON_LD_FORMAT_VERSION).map_err(|_| {
        FormatError::UnsupportedVersion(format!(
            "JSON-LD format version {}",
            json_ld::JSON_LD_FORMAT_VERSION
        ))
    })
}

/// Counts `Custom` conditions in the preconditions and exception conditions
/// of `statute`, at any depth, without recursion.
fn count_custom(statute: &Statute) -> usize {
    let mut stack: Vec<&Condition> = statute
        .preconditions
        .iter()
        .chain(statute.exceptions.iter().map(|e| &e.condition))
        .collect();
    let mut count = 0;
    while let Some(c) = stack.pop() {
        match c {
            Condition::Custom { .. } => count += 1,
            Condition::And(a, b) | Condition::Or(a, b) => {
                stack.push(a);
                stack.push(b);
            }
            Condition::Not(a) => stack.push(a),
            Condition::Composite { conditions, .. } => {
                stack.extend(conditions.iter().map(|(_, c)| c.as_ref()));
            }
            Condition::Probabilistic { condition, .. } => stack.push(condition),
            _ => {}
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::super::roundtrip_tests::{JSON_LD_V016, XML_V016};
    use super::super::{JsonLdConverter, XmlConverter};
    use super::*;
    use crate::{ComparisonOp, Effect, EffectType};

    #[test]
    fn json_ld_v1_document_migrates_to_v2_keeping_every_field() {
        // Legal version 7, distinct from both format versions.
        let v1 = JSON_LD_V016.replace("\"legalis:version\": 1,", "\"legalis:version\": 7,");
        let migrated = SchemaMigration::migrate_json_ld(&v1).unwrap();
        assert_eq!(migrated.from_version, 1);
        assert_eq!(migrated.to_version, 2);
        assert_eq!(migrated.custom_conditions, 1);
        let value: serde_json::Value = serde_json::from_str(&migrated.document).unwrap();
        assert_eq!(value["legalis:formatVersion"], 2);

        let original = JsonLdConverter::from_json_ld(&v1).unwrap();
        let after = JsonLdConverter::from_json_ld(&migrated.document).unwrap();
        super::super::roundtrip_tests::assert_same(&original, &after);
        assert_eq!(after.version, 7);
        assert_eq!(after.jurisdiction.as_deref(), Some("US"));
        assert_eq!(
            after.preconditions[2],
            Condition::custom("residency >= 12 months")
        );
    }

    #[test]
    fn json_ld_without_jurisdiction_gets_none_injected() {
        let v1 = JSON_LD_V016.replace("  \"legalis:jurisdiction\": \"US\",\n", "");
        let migrated = SchemaMigration::migrate_json_ld(&v1).unwrap();
        let after = JsonLdConverter::from_json_ld(&migrated.document).unwrap();
        assert_eq!(after.jurisdiction, None);
        assert!(!migrated.document.contains("UNSPECIFIED"));
    }

    #[test]
    fn xml_v1_document_migrates_to_v2() {
        let migrated = SchemaMigration::migrate_xml(XML_V016).unwrap();
        assert_eq!(migrated.from_version, 1);
        assert_eq!(migrated.to_version, 2);
        assert!(migrated.document.contains("format-version=\"2\""));
        let original = XmlConverter::from_xml(XML_V016).unwrap();
        let after = XmlConverter::from_xml(&migrated.document).unwrap();
        super::super::roundtrip_tests::assert_same(&original, &after);
        assert_eq!(after.version, 1);
    }

    #[test]
    fn current_documents_migrate_to_themselves() {
        let s = Statute::new("s", "S", Effect::new(EffectType::Grant, "g"))
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18))
            .with_version(9);
        let doc = JsonLdConverter::to_json_ld(&s).unwrap();
        let migrated = SchemaMigration::migrate_json_ld(&doc).unwrap();
        assert_eq!(migrated.from_version, 2);
        assert_eq!(migrated.document, doc);
        assert_eq!(migrated.custom_conditions, 0);
        let xml = XmlConverter::to_xml(&s).unwrap();
        assert_eq!(SchemaMigration::migrate_xml(&xml).unwrap().document, xml);
    }

    #[test]
    fn newer_or_broken_documents_are_errors() {
        let future = JsonLdConverter::to_json_ld(&Statute::new(
            "s",
            "S",
            Effect::new(EffectType::Grant, "g"),
        ))
        .unwrap()
        .replace(
            "\"legalis:formatVersion\": 2",
            "\"legalis:formatVersion\": 3",
        );
        assert!(matches!(
            SchemaMigration::migrate_json_ld(&future),
            Err(FormatError::UnsupportedVersion(_))
        ));
        assert!(SchemaMigration::migrate_json_ld("{").is_err());
        assert!(SchemaMigration::migrate_xml("<statute format-version=\"3\"/>").is_err());
    }

    // 0.1.6 set version = 2 and jurisdiction = "UNSPECIFIED" here.
    #[test]
    #[allow(deprecated)]
    fn in_memory_migrate_changes_no_field() {
        let s = Statute::new("m", "M", Effect::new(EffectType::Grant, "g")).with_version(1);
        let migrated = SchemaMigration::migrate(s.clone(), 1, 2).unwrap();
        super::super::roundtrip_tests::assert_same(&s, &migrated);
        assert!(SchemaMigration::migrate(s.clone(), 2, 1).is_err());
        assert!(SchemaMigration::migrate(s.clone(), 1, 3).is_err());
        assert!(SchemaMigration::migrate(s, 0, 1).is_err());
    }

    #[test]
    fn version_table() {
        assert_eq!(SchemaMigration::current_version(), 2);
        assert!(SchemaMigration::can_migrate(1, 2));
        assert!(SchemaMigration::can_migrate(1, 1));
        assert!(!SchemaMigration::can_migrate(2, 1));
        assert!(!SchemaMigration::can_migrate(1, 3));
        assert!(!SchemaMigration::can_migrate(0, 1));
    }
}
