//! Rendering of audit reports (CSV per RFC 4180, escaped HTML, text).

use chrono::{DateTime, SecondsFormat, Utc};

use crate::AuditReportFormat;

/// One row of a report: section, key, value and an optional time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Row {
    pub(crate) section: &'static str,
    pub(crate) key: String,
    pub(crate) value: String,
    pub(crate) time: Option<DateTime<Utc>>,
}

impl Row {
    pub(crate) fn new(section: &'static str, key: impl Into<String>, value: impl ToString) -> Self {
        Self {
            section,
            key: key.into(),
            value: value.to_string(),
            time: None,
        }
    }

    pub(crate) fn at(mut self, time: DateTime<Utc>) -> Self {
        self.time = Some(time);
        self
    }
}

/// The CSV header of every audit report.
pub(crate) const CSV_HEADER: &str = "section,key,value,time";

fn time_text(time: Option<DateTime<Utc>>) -> String {
    time.map(|t| t.to_rfc3339_opts(SecondsFormat::Secs, true))
        .unwrap_or_default()
}

/// RFC 4180 field: quoted when it holds a comma, quote, CR or LF (quotes
/// doubled). A field starting with `=`, `+`, `-` or `@` is prefixed with
/// `'` so that spreadsheets do not run it as a formula.
pub(crate) fn csv_field(field: &str) -> String {
    let guarded = if field.starts_with(['=', '+', '-', '@']) {
        format!("'{field}")
    } else {
        field.to_string()
    };
    if guarded.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

/// HTML text and attribute escaping (`& < > " '`).
pub(crate) fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Renders `rows` under `title` in `format` (JSON reports carry no content:
/// the report itself is the JSON).
pub(crate) fn render(title: &str, rows: &[Row], format: AuditReportFormat) -> String {
    match format {
        AuditReportFormat::Json => String::new(),
        AuditReportFormat::Csv => {
            let mut out = String::from(CSV_HEADER);
            out.push_str("\r\n");
            for row in rows {
                out.push_str(&csv_field(row.section));
                out.push(',');
                out.push_str(&csv_field(&row.key));
                out.push(',');
                out.push_str(&csv_field(&row.value));
                out.push(',');
                out.push_str(&csv_field(&time_text(row.time)));
                out.push_str("\r\n");
            }
            out
        }
        AuditReportFormat::Text => {
            let mut out = format!("Audit Report: {title}\n");
            let mut section = "";
            for row in rows {
                if row.section != section {
                    section = row.section;
                    out.push_str(&format!("\n=== {section} ===\n"));
                }
                let time = time_text(row.time);
                if time.is_empty() {
                    out.push_str(&format!("{}: {}\n", row.key, row.value));
                } else {
                    out.push_str(&format!("{time} {}: {}\n", row.key, row.value));
                }
            }
            out
        }
        AuditReportFormat::Html => {
            let title = html_escape(title);
            let mut out = format!(
                "<!DOCTYPE html>\n<html lang=\"en\">\n<head><meta charset=\"utf-8\"><title>{title}</title></head>\n<body>\n<h1>{title}</h1>\n<table>\n<thead><tr><th>Section</th><th>Key</th><th>Value</th><th>Time</th></tr></thead>\n<tbody>\n"
            );
            for row in rows {
                out.push_str(&format!(
                    "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
                    html_escape(row.section),
                    html_escape(&row.key),
                    html_escape(&row.value),
                    html_escape(&time_text(row.time)),
                ));
            }
            out.push_str("</tbody>\n</table>\n</body>\n</html>\n");
            out
        }
    }
}
