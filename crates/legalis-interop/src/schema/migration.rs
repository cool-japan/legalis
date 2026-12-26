//! Structural schema migration of JSON and XML documents.
//!
//! The document is scanned into fields with their positions, and a step
//! changes exactly the bytes of the fields it names: a name inside a value,
//! or as a part of another name, is never touched, and everything else -
//! layout, comments, the digits of a number - stays as it was.

use super::{MigrationStep, SchemaMigration};
use crate::condition_expr::excerpt;
use crate::{InteropError, InteropResult};
use std::collections::BTreeMap;
use std::ops::Range;
use std::panic::{RefUnwindSafe, UnwindSafe};

mod json;
mod xml;

#[cfg(test)]
mod tests;

type Transformation =
    Box<dyn Fn(&str) -> Result<String, String> + Send + Sync + UnwindSafe + RefUnwindSafe>;

/// Schema migration engine.
///
/// A step applies to every field with its name, at every depth: a member of
/// a JSON object, an element or an attribute of an XML document (the name
/// with its prefix, as written).
///
/// ```
/// use legalis_interop::schema::{MigrationStep, SchemaMigration, SchemaMigrator};
///
/// let mut migrator = SchemaMigrator::new();
/// migrator.register_migration(SchemaMigration {
///     from_version: "1".into(),
///     to_version: "2".into(),
///     steps: vec![
///         MigrationStep::Rename { from: "age".into(), to: "min_age".into() },
///         MigrationStep::Transform { field: "code".into(), function: "uppercase".into() },
///     ],
/// });
/// let migrated = migrator.migrate(r#"{"page": "age", "age": 18, "code": "jp"}"#, "1", "2")?;
/// assert_eq!(migrated, r#"{"page": "age", "min_age": 18, "code": "JP"}"#);
/// # Ok::<(), legalis_interop::InteropError>(())
/// ```
pub struct SchemaMigrator {
    migrations: Vec<SchemaMigration>,
    transformations: BTreeMap<String, Transformation>,
}

/// What [`SchemaMigrator::migrate_with_report`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MigrationReport {
    /// The steps that changed the document, with the number of fields.
    pub applied: Vec<String>,
    /// The steps with nothing to do: the document has no such field, or the
    /// field to add is there already.
    pub without_effect: Vec<String>,
    /// What could not be migrated, and why. The content still has the old
    /// form in these places.
    pub not_migrated: Vec<String>,
}

impl MigrationReport {
    /// Whether every step was carried out in full.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.not_migrated.is_empty()
    }
}

impl SchemaMigrator {
    /// Creates a new schema migrator. It knows the transformations
    /// `uppercase`, `lowercase` and `trim`.
    pub fn new() -> Self {
        let mut migrator = Self {
            migrations: Vec::new(),
            transformations: BTreeMap::new(),
        };
        migrator.register_transformation("uppercase", |v| Ok(v.to_uppercase()));
        migrator.register_transformation("lowercase", |v| Ok(v.to_lowercase()));
        migrator.register_transformation("trim", |v| Ok(v.trim().to_string()));
        migrator
    }

    /// Registers a migration.
    pub fn register_migration(&mut self, migration: SchemaMigration) {
        self.migrations.push(migration);
    }

    /// Registers the function that [`MigrationStep::Transform`] calls
    /// `name`. It gets the text of the value and returns the new text, or
    /// why this value cannot be transformed.
    pub fn register_transformation(
        &mut self,
        name: impl Into<String>,
        function: impl Fn(&str) -> Result<String, String>
        + Send
        + Sync
        + UnwindSafe
        + RefUnwindSafe
        + 'static,
    ) {
        self.transformations.insert(name.into(), Box::new(function));
    }

    /// Migrates content from one schema version to another.
    ///
    /// # Errors
    ///
    /// Everything [`Self::migrate_with_report`] reports, and
    /// [`InteropError::ConversionError`] when a part of the document could
    /// not be migrated; that method returns the partial result.
    pub fn migrate(
        &self,
        content: &str,
        from_version: &str,
        to_version: &str,
    ) -> InteropResult<String> {
        let (content, report) = self.migrate_with_report(content, from_version, to_version)?;
        if report.is_complete() {
            Ok(content)
        } else {
            Err(InteropError::ConversionError(format!(
                "not everything could be migrated from {from_version} to {to_version}: {}",
                report.not_migrated.join("; ")
            )))
        }
    }

    /// Migrates what can be migrated and reports the rest.
    ///
    /// # Errors
    ///
    /// * [`InteropError::ValidationError`] when no such migration is
    ///   registered or it names an unknown transformation;
    /// * [`InteropError::ParseError`] when `content` is neither well-formed
    ///   JSON nor well-formed XML.
    pub fn migrate_with_report(
        &self,
        content: &str,
        from_version: &str,
        to_version: &str,
    ) -> InteropResult<(String, MigrationReport)> {
        let migration = self
            .migrations
            .iter()
            .find(|m| m.from_version == from_version && m.to_version == to_version)
            .ok_or_else(|| {
                InteropError::ValidationError(format!(
                    "No migration found from {from_version} to {to_version}"
                ))
            })?;
        let is_xml = content
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with('<');
        let mut report = MigrationReport::default();
        let mut content = content.to_string();
        if migration.steps.is_empty() {
            // Also a document without steps has to be one.
            if is_xml {
                xml::Document::scan(&content)?;
            } else {
                json::Document::scan(&content)?;
            }
        }
        for step in &migration.steps {
            let action = self.action(step)?;
            let mut changes = Changes::default();
            if is_xml {
                xml::Document::scan(&content)?.apply(&action, &mut changes);
            } else {
                json::Document::scan(&content)?.apply(&action, &mut changes);
            }
            let name = describe(step);
            report
                .not_migrated
                .extend(changes.refused.iter().map(|why| format!("{name}: {why}")));
            if changes.fields > 0 {
                report
                    .applied
                    .push(format!("{name}: {} field(s)", changes.fields));
            } else if changes.refused.is_empty() {
                report.without_effect.push(name);
            }
            content = changes.apply_to(&content);
        }
        Ok((content, report))
    }

    fn action<'a>(&'a self, step: &'a MigrationStep) -> InteropResult<Action<'a>> {
        Ok(match step {
            MigrationStep::Rename { from, to } => Action::Rename { from, to },
            MigrationStep::AddField {
                name,
                default_value,
            } => Action::Add {
                name,
                value: default_value,
            },
            MigrationStep::RemoveField { name } => Action::Remove { name },
            MigrationStep::Transform { field, function } => Action::Transform {
                field,
                function: self.transformations.get(function).ok_or_else(|| {
                    InteropError::ValidationError(format!(
                        "unknown transformation '{function}'; \
                         register it with register_transformation"
                    ))
                })?,
            },
        })
    }
}

impl Default for SchemaMigrator {
    fn default() -> Self {
        Self::new()
    }
}

fn describe(step: &MigrationStep) -> String {
    match step {
        MigrationStep::Rename { from, to } => format!("rename '{from}' to '{to}'"),
        MigrationStep::AddField { name, .. } => format!("add '{name}'"),
        MigrationStep::RemoveField { name } => format!("remove '{name}'"),
        MigrationStep::Transform { field, function } => {
            format!("transform '{field}' with '{function}'")
        }
    }
}

/// A step with its function looked up.
enum Action<'a> {
    Rename {
        from: &'a str,
        to: &'a str,
    },
    Add {
        name: &'a str,
        value: &'a str,
    },
    Remove {
        name: &'a str,
    },
    Transform {
        field: &'a str,
        function: &'a Transformation,
    },
}

/// The changes of one step.
#[derive(Default)]
struct Changes {
    edits: Vec<(Range<usize>, String)>,
    fields: usize,
    refused: Vec<String>,
}

impl Changes {
    fn replace(&mut self, range: Range<usize>, text: impl Into<String>) {
        self.edits.push((range, text.into()));
    }

    fn refuse(&mut self, why: impl std::fmt::Display) {
        self.refused.push(why.to_string());
    }

    /// `text` with the edits. Edits inside a removed part disappear with
    /// it; parts that overlap are removed once.
    fn apply_to(mut self, text: &str) -> String {
        self.edits
            .sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        for (range, new) in &self.edits {
            if range.start < at {
                at = at.max(range.end);
                continue;
            }
            out.push_str(text.get(at..range.start).unwrap_or_default());
            out.push_str(new);
            at = range.end;
        }
        out.push_str(text.get(at..).unwrap_or_default());
        out
    }
}

fn not_well_formed(what: &str, text: &str, at: usize) -> InteropError {
    InteropError::ParseError(format!(
        "not well-formed {what} at byte {at}: '{}'",
        excerpt(text.get(at..).unwrap_or_default())
    ))
}
