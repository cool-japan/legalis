use super::*;
#[cfg(not(feature = "pdf"))]
use crate::error::ServiceError;
use crate::registry_insights::report::{csv_field, html_escape};
use serde_json::Value;
use std::collections::BTreeMap;

#[cfg(feature = "pdf")]
mod pdf;
#[cfg(test)]
mod tests;

/// Report template type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TemplateType {
    /// Summary report (high-level statistics)
    Summary,
    /// Detailed report (full statute information)
    Detailed,
    /// Compliance report (regulatory focus)
    Compliance,
    /// Audit trail report
    AuditTrail,
    /// Custom template with name
    Custom(String),
}

/// Export format for templates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportFormat {
    /// JSON format
    Json,
    /// CSV format
    Csv,
    /// HTML format
    Html,
    /// Markdown format
    Markdown,
    /// PDF format (cargo feature `pdf`; see
    /// [`TemplateManager::export_bytes`])
    Pdf,
}

/// Report template configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportTemplate {
    /// Template name
    pub name: String,
    /// Template type
    pub template_type: TemplateType,
    /// Export format
    pub format: ExportFormat,
    /// Fields to include
    pub fields: Vec<String>,
    /// Custom filters
    pub filters: HashMap<String, String>,
    /// Sort order
    pub sort_by: Option<String>,
}

impl ReportTemplate {
    /// Creates a new report template.
    pub fn new(name: impl Into<String>, template_type: TemplateType, format: ExportFormat) -> Self {
        Self {
            name: name.into(),
            template_type,
            format,
            fields: Vec::new(),
            filters: HashMap::new(),
            sort_by: None,
        }
    }

    /// Adds a field to include.
    pub fn with_field(mut self, field: impl Into<String>) -> Self {
        self.fields.push(field.into());
        self
    }

    /// Adds a filter.
    pub fn with_filter(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.filters.insert(key.into(), value.into());
        self
    }

    /// Sets the sort order.
    pub fn with_sort_by(mut self, field: impl Into<String>) -> Self {
        self.sort_by = Some(field.into());
        self
    }

    /// Creates a summary template.
    pub fn summary(format: ExportFormat) -> Self {
        Self::new("Summary Report", TemplateType::Summary, format)
            .with_field("id")
            .with_field("title")
            .with_field("status")
            .with_field("jurisdiction")
    }

    /// Creates a detailed template.
    pub fn detailed(format: ExportFormat) -> Self {
        Self::new("Detailed Report", TemplateType::Detailed, format)
            .with_field("id")
            .with_field("title")
            .with_field("status")
            .with_field("jurisdiction")
            .with_field("tags")
            .with_field("metadata")
            .with_field("created_at")
            .with_field("modified_at")
    }

    /// Creates a compliance template.
    pub fn compliance(format: ExportFormat) -> Self {
        Self::new("Compliance Report", TemplateType::Compliance, format)
            .with_field("id")
            .with_field("title")
            .with_field("status")
            .with_field("effective_date")
            .with_field("expiry_date")
    }
}

/// Template manager.
#[derive(Debug)]
pub struct TemplateManager {
    templates: HashMap<String, ReportTemplate>,
    pdf_font: Option<Vec<u8>>,
}

impl TemplateManager {
    /// Creates a new template manager.
    pub fn new() -> Self {
        Self {
            templates: HashMap::new(),
            pdf_font: None,
        }
    }

    /// Adds a template.
    pub fn add_template(&mut self, template: ReportTemplate) {
        self.templates.insert(template.name.clone(), template);
    }

    /// Gets a template by name.
    pub fn get_template(&self, name: &str) -> Option<&ReportTemplate> {
        self.templates.get(name)
    }

    /// Removes a template.
    pub fn remove_template(&mut self, name: &str) -> bool {
        self.templates.remove(name).is_some()
    }

    /// Lists all template names.
    pub fn list_templates(&self) -> Vec<&str> {
        self.templates.keys().map(|s| s.as_str()).collect()
    }

    /// Sets the TrueType font embedded in PDF output.
    ///
    /// Without one, PDF export covers printable ASCII text only, because the
    /// built-in PDF fonts have no other glyphs. With one, every character of
    /// the Basic Multilingual Plane that the font holds can be printed.
    pub fn set_pdf_font(&mut self, font: Vec<u8>) {
        self.pdf_font = Some(font);
    }

    /// Exports registry data using a template, as text.
    ///
    /// Each row holds exactly the template's fields (`id`, `title`, `status`
    /// and `jurisdiction` when it names none), restricted to the statutes its
    /// filters accept and ordered by `sort_by`, else by id. The fields are
    /// `id`, `title`, `status`, `jurisdiction`, `tags`, `metadata`,
    /// `metadata.<key>`, `created_at`, `modified_at`, `effective_date`,
    /// `expiry_date`, `version`, `registry_id`, `etag`, `effect`,
    /// `effect_type`, `amends`, `supersedes` and `references`. A filter keeps
    /// the statutes whose field equals the value (ignoring case) or, for a
    /// list, contains it. Absent values are empty, never a placeholder. A CSV
    /// field starting with `=`, `+`, `-` or `@` is prefixed with `'`, so that
    /// a spreadsheet does not run it as a formula.
    ///
    /// # Errors
    ///
    /// An unknown template, field, filter or sort key; and
    /// [`ExportFormat::Pdf`], which is binary: use
    /// [`TemplateManager::export_bytes`].
    pub fn export(
        &self,
        registry: &StatuteRegistry,
        template_name: &str,
    ) -> Result<String, RegistryError> {
        let template = self.template_or_error(template_name)?;
        if template.format == ExportFormat::Pdf {
            return Err(RegistryError::InvalidOperation(
                "PDF is a binary format: use TemplateManager::export_bytes".to_string(),
            ));
        }
        let table = Table::select(registry, template)?;
        match template.format {
            ExportFormat::Json => table.json(),
            ExportFormat::Csv => Ok(table.csv()),
            ExportFormat::Html => Ok(table.html(&template.name)),
            _ => Ok(table.markdown(&template.name)),
        }
    }

    /// Exports registry data using a template, as bytes: a PDF document for
    /// [`ExportFormat::Pdf`] (cargo feature `pdf`), otherwise the UTF-8 text
    /// of [`TemplateManager::export`].
    ///
    /// # Errors
    ///
    /// As [`TemplateManager::export`]. For PDF also: unsupported without the
    /// `pdf` feature; not configured when the text needs a font and none was
    /// set with [`TemplateManager::set_pdf_font`]; invalid for a character the
    /// font cannot print.
    pub fn export_bytes(
        &self,
        registry: &StatuteRegistry,
        template_name: &str,
    ) -> Result<Vec<u8>, RegistryError> {
        let template = self.template_or_error(template_name)?;
        if template.format != ExportFormat::Pdf {
            return self.export(registry, template_name).map(String::into_bytes);
        }
        let table = Table::select(registry, template)?;
        self.pdf(&template.name, &table)
    }

    #[cfg(feature = "pdf")]
    fn pdf(&self, title: &str, table: &Table) -> Result<Vec<u8>, RegistryError> {
        pdf::render(title, &table.lines(), self.pdf_font.as_deref()).map_err(Into::into)
    }

    #[cfg(not(feature = "pdf"))]
    fn pdf(&self, _title: &str, _table: &Table) -> Result<Vec<u8>, RegistryError> {
        Err(
            ServiceError::unsupported("PDF export (cargo feature `pdf` of legalis-registry)")
                .into(),
        )
    }

    fn template_or_error(&self, name: &str) -> Result<&ReportTemplate, RegistryError> {
        self.get_template(name)
            .ok_or_else(|| RegistryError::InvalidOperation(format!("Template '{name}' not found")))
    }
}

/// The selected, ordered rows of a report.
struct Table {
    fields: Vec<String>,
    rows: Vec<Vec<Value>>,
}

fn text_or_null(value: Option<String>) -> Value {
    value.map_or(Value::Null, Value::String)
}

fn date(value: Option<DateTime<Utc>>) -> Value {
    text_or_null(value.map(|d| d.to_rfc3339()))
}

fn project(entry: &StatuteEntry, field: &str) -> Result<Value, RegistryError> {
    Ok(match field {
        "id" => Value::String(entry.statute.id.clone()),
        "title" => Value::String(entry.statute.title.clone()),
        "status" => Value::String(format!("{:?}", entry.status)),
        "jurisdiction" => Value::String(entry.jurisdiction.clone()),
        "tags" => Value::from(entry.tags.clone()),
        "metadata" => Value::Object(
            entry
                .metadata
                .iter()
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect(),
        ),
        "created_at" => date(Some(entry.created_at)),
        "modified_at" => date(Some(entry.modified_at)),
        "effective_date" => date(entry.effective_date),
        "expiry_date" => date(entry.expiry_date),
        "version" => Value::from(entry.version),
        "registry_id" => Value::String(entry.registry_id.to_string()),
        "etag" => Value::String(entry.etag.clone()),
        "effect" => Value::String(entry.statute.effect.description.clone()),
        "effect_type" => Value::String(format!("{:?}", entry.statute.effect.effect_type)),
        "amends" => text_or_null(entry.amends.clone()),
        "supersedes" => Value::from(entry.supersedes.clone()),
        "references" => Value::from(entry.references.clone()),
        other => match other.strip_prefix("metadata.") {
            Some(key) => text_or_null(entry.metadata.get(key).cloned()),
            None => {
                return Err(RegistryError::InvalidOperation(format!(
                    "unknown report field '{other}'"
                )));
            }
        },
    })
}

/// A value as one line of text: lists joined by `; `, objects as `key=value`.
fn cell(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(cell).collect::<Vec<_>>().join("; "),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| format!("{k}={}", cell(v)))
            .collect::<Vec<_>>()
            .join("; "),
        other => other.to_string(),
    }
}

fn accepts(value: &Value, wanted: &str) -> bool {
    let same = |v: &Value| cell(v).to_lowercase() == wanted.to_lowercase();
    match value {
        Value::Array(items) => items.iter().any(same),
        other => same(other),
    }
}

impl Table {
    fn select(
        registry: &StatuteRegistry,
        template: &ReportTemplate,
    ) -> Result<Self, RegistryError> {
        let fields: Vec<String> = if template.fields.is_empty() {
            ["id", "title", "status", "jurisdiction"]
                .map(str::to_string)
                .to_vec()
        } else {
            template.fields.clone()
        };
        // A misspelt name is an error even when no statute is registered.
        let probe = StatuteEntry::new(
            legalis_core::Statute::new(
                "probe",
                "probe",
                legalis_core::Effect::new(legalis_core::EffectType::Custom, "probe"),
            ),
            "",
        );
        let mut filters: Vec<(&String, &String)> = template.filters.iter().collect();
        filters.sort();
        for name in fields
            .iter()
            .chain(filters.iter().map(|(name, _)| *name))
            .chain(template.sort_by.iter())
        {
            project(&probe, name)?;
        }

        let mut selected = Vec::new();
        'entries: for entry in registry.iter() {
            for (name, wanted) in &filters {
                if !accepts(&project(entry, name)?, wanted) {
                    continue 'entries;
                }
            }
            let key = match &template.sort_by {
                Some(name) => project(entry, name)?,
                None => Value::Null,
            };
            selected.push((key, entry));
        }
        selected.sort_by(|(a, x), (b, y)| {
            match (a.as_u64(), b.as_u64()) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => cell(a).cmp(&cell(b)),
            }
            .then_with(|| x.statute.id.cmp(&y.statute.id))
        });
        let rows = selected
            .into_iter()
            .map(|(_, entry)| fields.iter().map(|f| project(entry, f)).collect())
            .collect::<Result<_, _>>()?;
        Ok(Self { fields, rows })
    }

    fn json(&self) -> Result<String, RegistryError> {
        let objects: Vec<serde_json::Map<String, Value>> = self
            .rows
            .iter()
            .map(|row| {
                self.fields
                    .iter()
                    .cloned()
                    .zip(row.iter().cloned())
                    .collect()
            })
            .collect();
        serde_json::to_string_pretty(&objects)
            .map_err(|e| RegistryError::InvalidOperation(format!("JSON export failed: {e}")))
    }

    fn csv(&self) -> String {
        let line = |cells: Vec<String>| {
            let cells: Vec<String> = cells.iter().map(|c| csv_field(c)).collect();
            cells.join(",") + "\n"
        };
        let mut out = line(self.fields.clone());
        for row in &self.rows {
            out.push_str(&line(row.iter().map(cell).collect()));
        }
        out
    }

    fn html(&self, title: &str) -> String {
        let title = html_escape(title);
        let mut html = format!(
            "<html><head><meta charset=\"utf-8\"><title>{title}</title></head><body>\
             <h1>{title}</h1><table border='1'><tr>"
        );
        for field in &self.fields {
            html.push_str(&format!("<th>{}</th>", html_escape(field)));
        }
        html.push_str("</tr>");
        for row in &self.rows {
            html.push_str("<tr>");
            for value in row {
                html.push_str(&format!("<td>{}</td>", html_escape(&cell(value))));
            }
            html.push_str("</tr>");
        }
        html.push_str("</table></body></html>");
        html
    }

    fn markdown(&self, title: &str) -> String {
        // One line per cell, with every character that Markdown or embedded
        // HTML would act on neutralised.
        let escape = |text: &str| {
            let mut out = String::with_capacity(text.len());
            for c in text.chars() {
                match c {
                    '\r' | '\n' => out.push(' '),
                    '<' => out.push_str("&lt;"),
                    '&' => out.push_str("&amp;"),
                    '\\' | '|' | '[' | ']' | '*' | '`' => {
                        out.push('\\');
                        out.push(c);
                    }
                    other => out.push(other),
                }
            }
            out
        };
        let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
        let mut md = format!("# {}\n\n", escape(title));
        md.push_str(&line(self.fields.iter().map(|f| escape(f)).collect()));
        md.push_str(&line(vec!["---".to_string(); self.fields.len()]));
        for row in &self.rows {
            md.push_str(&line(row.iter().map(|v| escape(&cell(v))).collect()));
        }
        md
    }

    /// `field: value` lines, one blank line after each statute.
    #[cfg(feature = "pdf")]
    fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for row in &self.rows {
            for (field, value) in self.fields.iter().zip(row) {
                lines.push(format!("{field}: {}", cell(value)));
            }
            lines.push(String::new());
        }
        lines
    }
}

impl Default for TemplateManager {
    fn default() -> Self {
        Self::new()
    }
}
