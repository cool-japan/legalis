use super::*;

mod records;
#[cfg(test)]
mod tests;

/// Supported migration formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MigrationFormat {
    /// Legacy JSON v1
    JsonV1,
    /// Legacy JSON v2
    JsonV2,
    /// Current JSON format
    JsonCurrent,
    /// Legacy XML
    XmlLegacy,
    /// Akoma Ntoso XML
    AkomaNtoso,
    /// CSV format
    Csv,
}

/// Migration result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationResult {
    /// Source format
    pub from_format: MigrationFormat,
    /// Target format
    pub to_format: MigrationFormat,
    /// Number of statutes migrated
    pub migrated: usize,
    /// Number of statutes that failed
    pub failed: usize,
    /// Errors encountered
    pub errors: Vec<String>,
    /// Migration timestamp
    pub timestamp: DateTime<Utc>,
}

impl MigrationResult {
    /// Creates a new migration result.
    pub fn new(from: MigrationFormat, to: MigrationFormat) -> Self {
        Self {
            from_format: from,
            to_format: to,
            migrated: 0,
            failed: 0,
            errors: Vec::new(),
            timestamp: Utc::now(),
        }
    }

    /// Returns success rate (0.0-1.0).
    pub fn success_rate(&self) -> f64 {
        let total = self.migrated + self.failed;
        if total == 0 {
            1.0
        } else {
            self.migrated as f64 / total as f64
        }
    }
}

/// Format migrator.
///
/// What each [`MigrationFormat`] holds (earlier releases never tied the names
/// `JsonV1`, `JsonV2` and `XmlLegacy` to a layout, so these are their
/// definitions):
///
/// * `JsonV1`: bare `legalis_core::Statute` objects, one or an
///   array, without registry data;
/// * `JsonV2`: an object with an array `statutes` of [`StatuteEntry`]s (a
///   serialized [`RegistryBackup`] reads as one; its history and events are
///   not migrated, which `errors` says);
/// * `JsonCurrent`: a [`StatuteEntry`] or an array of them;
/// * `XmlLegacy`: the statute XML of `legalis_core::formats`, several in a
///   `<statutes>` element;
/// * `AkomaNtoso`: one act per document (`akoma_ntoso`);
/// * `Csv`: the columns of
///   [`parse_source`](crate::government_import::parse_source).
///
/// A record is written only if reading the written form gives the same
/// statute and registry data (tags, metadata, status, dates, references):
/// what a target cannot hold, such as conditions in a table, makes the record
/// fail instead of being dropped. The registry's own id, version, ETag and
/// timestamps are carried by `JsonV2` and `JsonCurrent` only.
#[derive(Debug)]
pub struct FormatMigrator {
    /// Whether to validate the statutes
    validate: bool,
}

impl FormatMigrator {
    /// Creates a new format migrator.
    pub fn new() -> Self {
        Self { validate: true }
    }

    /// Whether records must also pass
    /// [`Statute::validate`] (the default).
    pub fn with_validation(mut self, validate: bool) -> Self {
        self.validate = validate;
        self
    }

    /// Migrates data from one format to another.
    ///
    /// Records that cannot be read, fail validation or cannot be held by the
    /// target are counted in `failed`, with one message each in `errors`; the
    /// output holds the others. Data already in the target format of which
    /// nothing fails or is dropped is returned unchanged; anything else is
    /// read back and compared before it is returned.
    ///
    /// # Errors
    ///
    /// The document as a whole cannot be read, no record of a non-empty one
    /// can be migrated, or several records are to go into one Akoma Ntoso
    /// act.
    pub fn migrate(
        &self,
        from_format: MigrationFormat,
        to_format: MigrationFormat,
        data: &str,
    ) -> Result<(String, MigrationResult), RegistryError> {
        let mut result = MigrationResult::new(from_format, to_format);
        let source = records::read(from_format, data).map_err(invalid)?;
        let dropped = !source.notes.is_empty();
        result.errors.extend(source.notes);

        let mut migrated = Vec::new();
        for (index, record) in source.records.into_iter().enumerate() {
            let checked = record.and_then(|entry| {
                self.check(&entry)?;
                records::check_fidelity(to_format, &entry)?;
                Ok(entry)
            });
            match checked {
                Ok(entry) => migrated.push(entry),
                Err(error) => {
                    result.failed += 1;
                    result.errors.push(format!("record {}: {error}", index + 1));
                }
            }
        }
        result.migrated = migrated.len();
        if migrated.is_empty() && result.failed > 0 {
            return Err(invalid(format!(
                "no record could be migrated: {}",
                result.errors.join("; ")
            )));
        }
        let unchanged = from_format == to_format && result.failed == 0 && !dropped;
        let output = if unchanged {
            data.to_string()
        } else {
            let output = records::write(to_format, &migrated).map_err(invalid)?;
            // Records that are fine one by one can still clash in one document.
            records::verify(to_format, &output, &migrated).map_err(invalid)?;
            output
        };
        Ok((output, result))
    }

    fn check(&self, entry: &StatuteEntry) -> Result<(), String> {
        let statute = &entry.statute;
        let conditions = statute.preconditions.iter();
        for condition in conditions.chain(statute.exceptions.iter().map(|e| &e.condition)) {
            condition.check_nesting().map_err(|e| e.to_string())?;
        }
        if statute.id.trim().is_empty() || statute.title.trim().is_empty() {
            return Err("the statute has no id or no title".to_string());
        }
        if self.validate {
            let errors = statute.validate();
            if !errors.is_empty() {
                let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
                return Err(format!("{}: {}", statute.id, errors.join(", ")));
            }
        }
        Ok(())
    }
}

fn invalid(message: String) -> RegistryError {
    RegistryError::InvalidOperation(format!("migration: {message}"))
}

impl Default for FormatMigrator {
    fn default() -> Self {
        Self::new()
    }
}
