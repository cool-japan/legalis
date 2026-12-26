//! Export formats for diff results.
//!
//! - Word document with tracked changes ([`generate_docx`])
//! - PDF with highlighted changes ([`generate_pdf`])
//! - HTML with highlighted changes ([`generate_html`])
//! - LaTeX redline ([`generate_latex_redline`])
//! - Listing in the style of a unified diff ([`generate_unified_diff`])
//! - Structured changelog ([`generate_changelog`])
//!
//! In every format the texts of a statute stay texts: what is markup in the
//! format is escaped.

mod docx;
#[cfg(feature = "pdf")]
mod pdf;

use crate::service_error::ServiceResult;
use crate::{Change, ChangeType, StatuteDiff};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};

/// Lists the changes in the style of a unified diff: `-` before every line of
/// an old value, `+` before every line of a new one.
///
/// It is made for reading. A diff knows neither files nor line numbers, so
/// `patch` and `git apply` cannot apply it.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::generate_unified_diff};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let diff_result = diff(&old, &new).unwrap();
/// let unified = generate_unified_diff(&diff_result);
///
/// assert!(unified.contains("---"));
/// assert!(unified.contains("+++"));
/// ```
pub fn generate_unified_diff(diff: &StatuteDiff) -> String {
    let mut output = String::new();

    let id = one_line(&diff.statute_id);
    output.push_str(&format!("--- a/{id}\n+++ b/{id}\n"));
    output.push_str(&format!("@@ Changes: {} @@\n", diff.changes.len()));

    for change in &diff.changes {
        let target = one_line(&change.target.to_string());
        if change.change_type == ChangeType::Reordered {
            output.push_str(&format!(" {target}: reordered\n"));
            continue;
        }
        let (old, new) = match change.change_type {
            ChangeType::Added => (None, change.new_value.as_deref()),
            ChangeType::Removed => (change.old_value.as_deref(), None),
            _ => (change.old_value.as_deref(), change.new_value.as_deref()),
        };
        if old.is_none() && new.is_none() {
            output.push_str(&format!(" {target}: {}\n", one_line(&change.description)));
        }
        for (sign, value) in [('-', old), ('+', new)] {
            let Some(value) = value else { continue };
            for (index, line) in value.split('\n').enumerate() {
                let line = line.trim_end_matches('\r');
                if index == 0 {
                    output.push_str(&format!("{sign}{target}: {line}\n"));
                } else {
                    output.push_str(&format!("{sign}{line}\n"));
                }
            }
        }
    }

    output
}

/// A text without line breaks, for places where one would start something
/// else.
pub(crate) fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Generates LaTeX redline format for changes.
///
/// The document needs the packages `xcolor` and `soul`. `pdflatex` sets Latin
/// script only; for other scripts use an engine and fonts that have them.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::generate_latex_redline};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let diff_result = diff(&old, &new).unwrap();
/// let latex = generate_latex_redline(&diff_result);
///
/// assert!(latex.contains("\\documentclass"));
/// assert!(latex.contains("\\textcolor"));
/// ```
pub fn generate_latex_redline(diff: &StatuteDiff) -> String {
    let mut output = String::new();

    // LaTeX preamble
    output.push_str("\\documentclass{article}\n");
    output.push_str("\\usepackage{xcolor}\n");
    output.push_str("\\usepackage{soul}\n");
    output.push_str("\\begin{document}\n\n");

    output.push_str(&format!(
        "\\section{{Changes to Statute: {}}}\n\n",
        latex_escape(&diff.statute_id)
    ));

    for change in &diff.changes {
        output.push_str("\\subsection*{");
        output.push_str(&latex_escape(&change.target.to_string()));
        output.push_str("}\n\n");

        match change.change_type {
            ChangeType::Added => {
                if let Some(new_val) = &change.new_value {
                    output.push_str(&format!(
                        "\\textcolor{{green}}{{Added: {}}}",
                        latex_escape(new_val)
                    ));
                }
            }
            ChangeType::Removed => {
                if let Some(old_val) = &change.old_value {
                    output.push_str(&format!(
                        "\\textcolor{{red}}{{\\st{{{}}}}}",
                        latex_escape(old_val)
                    ));
                }
            }
            ChangeType::Modified => {
                if let Some(old_val) = &change.old_value {
                    output.push_str(&format!(
                        "\\textcolor{{red}}{{\\st{{{}}}}}",
                        latex_escape(old_val)
                    ));
                }
                output.push_str(" $\\rightarrow$ ");
                if let Some(new_val) = &change.new_value {
                    output.push_str(&format!(
                        "\\textcolor{{green}}{{{}}}",
                        latex_escape(new_val)
                    ));
                }
            }
            ChangeType::Reordered => {
                output.push_str(&format!(
                    "\\textcolor{{blue}}{{Reordered: {}}}",
                    latex_escape(&change.description)
                ));
            }
        }

        output.push_str("\n\n");
    }

    output.push_str("\\end{document}\n");

    output
}

/// Escapes special LaTeX characters, one by one: an escape can contain
/// characters that are special themselves. Line breaks become blanks, because
/// an empty line would end the argument of a command.
fn latex_escape(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => escaped.push_str("\\textbackslash{}"),
            '~' => escaped.push_str("\\textasciitilde{}"),
            '^' => escaped.push_str("\\textasciicircum{}"),
            '&' | '%' | '$' | '#' | '_' | '{' | '}' => {
                escaped.push('\\');
                escaped.push(c);
            }
            c if c.is_control() => escaped.push(' '),
            c => escaped.push(c),
        }
    }
    escaped
}

/// Escapes a text for XML and HTML, in elements and attributes. Characters
/// that XML 1.0 does not allow become U+FFFD.
pub(crate) fn markup_escape(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            '\t' | '\n' | '\r' => escaped.push(c),
            '\0'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => escaped.push('\u{FFFD}'),
            c => escaped.push(c),
        }
    }
    escaped
}

/// Escapes a text for one line of Markdown.
pub(crate) fn markdown_escape(s: &str) -> String {
    let mut escaped = String::with_capacity(s.len());
    for c in one_line(s).chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Generates a structured changelog in Markdown format.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::generate_changelog};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let diff_result = diff(&old, &new).unwrap();
/// let changelog = generate_changelog(&diff_result, "1.1.0");
///
/// assert!(changelog.contains("# Changelog"));
/// assert!(changelog.contains("1.1.0"));
/// ```
pub fn generate_changelog(diff: &StatuteDiff, version: &str) -> String {
    generate_changelog_at(diff, version, &SystemClock)
}

/// [`generate_changelog`] with the date (UTC) of a clock.
#[must_use]
pub fn generate_changelog_at(diff: &StatuteDiff, version: &str, clock: &dyn Clock) -> String {
    let mut output = String::new();

    output.push_str("# Changelog\n\n");
    output.push_str(&format!(
        "## [{}] - {}\n\n",
        one_line(version),
        clock.now().format("%Y-%m-%d")
    ));
    output.push_str(&format!(
        "### Statute: {}\n\n",
        markdown_escape(&diff.statute_id)
    ));

    for (title, change_type) in [
        ("Added", ChangeType::Added),
        ("Changed", ChangeType::Modified),
        ("Reordered", ChangeType::Reordered),
        ("Removed", ChangeType::Removed),
    ] {
        let changes: Vec<&Change> = diff
            .changes
            .iter()
            .filter(|c| c.change_type == change_type)
            .collect();
        if changes.is_empty() {
            continue;
        }
        output.push_str(&format!("#### {title}\n\n"));
        for change in changes {
            output.push_str(&format!(
                "- {}: {}\n",
                markdown_escape(&change.target.to_string()),
                markdown_escape(&change.description)
            ));
        }
        output.push('\n');
    }

    // Add impact assessment
    if diff.impact.severity > crate::Severity::None {
        output.push_str("#### Impact\n\n");
        output.push_str(&format!("- Severity: {:?}\n", diff.impact.severity));
        if diff.impact.affects_eligibility {
            output.push_str("- Affects eligibility criteria\n");
        }
        if diff.impact.affects_outcome {
            output.push_str("- Affects outcome\n");
        }
        if diff.impact.discretion_changed {
            output.push_str("- Discretion requirements changed\n");
        }
        output.push('\n');
    }

    output
}

/// Generates the main part (`word/document.xml`) of a Word document with
/// tracked changes, dated now. [`generate_docx`] makes the whole file.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::generate_word_track_changes};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let diff_result = diff(&old, &new).unwrap();
/// let word_xml = generate_word_track_changes(&diff_result, "John Doe");
///
/// assert!(word_xml.contains("<?xml"));
/// assert!(word_xml.contains("John Doe"));
/// ```
pub fn generate_word_track_changes(diff: &StatuteDiff, author: &str) -> String {
    docx::document(diff, author, &SystemClock)
}

/// Generates a Word document (`.docx`) in which the changes are tracked:
/// accepting all of them gives the new values, rejecting all the old ones.
///
/// Changes of the order, and changes without values, are described in plain
/// text, because they have no text to insert or delete. Characters that XML
/// does not allow become U+FFFD. The clock gives the time of the changes;
/// equal input gives equal bytes.
///
/// # Examples
///
/// ```
/// use legalis_core::clock::SystemClock;
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::generate_docx};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let file = generate_docx(&diff(&old, &new)?, "Clerk", &SystemClock);
/// # #[cfg(feature = "docx")]
/// assert!(file?.starts_with(b"PK"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// [`Unsupported`](crate::service_error::ServiceError::Unsupported) without the feature `docx` (a default one).
pub fn generate_docx(
    diff: &StatuteDiff,
    author: &str,
    clock: &dyn Clock,
) -> ServiceResult<Vec<u8>> {
    #[cfg(feature = "docx")]
    {
        docx::package(&docx::document(diff, author, clock), clock)
    }
    #[cfg(not(feature = "docx"))]
    {
        let _ = (diff, author, clock);
        Err(crate::service_error::ServiceError::unsupported(
            "Word documents without the feature `docx` of legalis-diff",
        ))
    }
}

/// Configuration of the PDF and HTML export.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfConfig {
    /// Whether the colours are used. Without them, deletions are still struck
    /// through and every value has its label.
    pub syntax_highlighting: bool,
    /// Highlight color for additions (RGB)
    pub addition_color: (u8, u8, u8),
    /// Highlight color for deletions (RGB)
    pub deletion_color: (u8, u8, u8),
    /// Highlight color for modifications (RGB)
    pub modification_color: (u8, u8, u8),
}

impl Default for PdfConfig {
    fn default() -> Self {
        Self {
            syntax_highlighting: true,
            addition_color: (144, 238, 144),     // Light green
            deletion_color: (255, 182, 193),     // Light red
            modification_color: (255, 255, 153), // Light yellow
        }
    }
}

/// Generates an A4 PDF with the changes and their impact, deletions struck
/// through and changes on coloured ground.
///
/// `font` is a TrueType font (`.ttf` with `glyf` outlines). It is embedded as a
/// whole, so the file is at least as large as the font.
/// Without one the text is set in Helvetica, which has ASCII and some
/// punctuation such as `§` only. The text is set from left to right, one
/// character after the other: scripts that need shaping are not supported.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::{generate_pdf, PdfConfig}};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let file = generate_pdf(&diff(&old, &new)?, &PdfConfig::default(), None);
/// # #[cfg(feature = "pdf")]
/// assert!(file?.starts_with(b"%PDF-"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// [`Unsupported`](crate::service_error::ServiceError::Unsupported) without the feature `pdf`, for a font with
/// other outlines, and for characters above U+FFFF;
/// [`NotConfigured`](crate::service_error::ServiceError::NotConfigured) for text that needs a font when none is
/// given; [`InvalidInput`](crate::service_error::ServiceError::InvalidInput) for a font that cannot be read or
/// does not have a character of the text.
pub fn generate_pdf(
    diff: &StatuteDiff,
    config: &PdfConfig,
    font: Option<&[u8]>,
) -> ServiceResult<Vec<u8>> {
    #[cfg(feature = "pdf")]
    {
        pdf::render(diff, config, font)
    }
    #[cfg(not(feature = "pdf"))]
    {
        let _ = (diff, config, font);
        Err(crate::service_error::ServiceError::unsupported(
            "PDF files without the feature `pdf` of legalis-diff",
        ))
    }
}

/// [`generate_html`]. In spite of its name it never made a PDF.
#[deprecated(
    since = "0.1.7",
    note = "it returns HTML; use generate_html, or generate_pdf for a PDF"
)]
pub fn generate_pdf_content(diff: &StatuteDiff, config: &PdfConfig) -> String {
    generate_html(diff, config)
}

/// Generates an HTML page with the changes and their impact.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::{diff, export::{generate_html, PdfConfig}};
///
/// let old = Statute::new("law", "Old Title", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
///
/// let html = generate_html(&diff(&old, &new)?, &PdfConfig::default());
/// assert!(html.contains("<html>"));
/// assert!(html.contains("background-color"));
/// # Ok::<(), legalis_diff::DiffError>(())
/// ```
#[must_use]
pub fn generate_html(diff: &StatuteDiff, config: &PdfConfig) -> String {
    let mut output = String::new();

    output.push_str("<!DOCTYPE html>\n<html>\n<head>\n");
    output.push_str("<meta charset=\"UTF-8\">\n");
    output.push_str(&format!(
        "<title>Diff: {}</title>\n",
        markup_escape(&diff.statute_id)
    ));
    output.push_str("<style>\n");
    output.push_str("body { font-family: Arial, sans-serif; margin: 20px; }\n");
    output.push_str("h1 { color: #333; }\n");
    output.push_str(".change { margin: 10px 0; padding: 10px; border-radius: 5px; }\n");
    let ground = |(r, g, b): (u8, u8, u8)| {
        if config.syntax_highlighting {
            format!("background-color: rgb({r}, {g}, {b});")
        } else {
            String::new()
        }
    };
    output.push_str(&format!(
        ".added {{ {} }}\n.removed {{ {} text-decoration: line-through; }}\n.deleted {{ {} }}\n.modified {{ {} }}\n",
        ground(config.addition_color),
        ground(config.deletion_color),
        ground(config.deletion_color),
        ground(config.modification_color)
    ));
    output.push_str(".impact { margin-top: 20px; padding: 15px; background-color: #f0f0f0; border-left: 4px solid #333; }\n");
    output.push_str("</style>\n</head>\n<body>\n");

    output.push_str(&format!(
        "<h1>Changes to Statute: {}</h1>\n",
        markup_escape(&diff.statute_id)
    ));

    if let Some(version_info) = &diff.version_info {
        output.push_str("<p><strong>Version: </strong>");
        if let Some(old_ver) = version_info.old_version {
            output.push_str(&format!("{}", old_ver));
        } else {
            output.push_str("N/A");
        }
        output.push_str(" → ");
        if let Some(new_ver) = version_info.new_version {
            output.push_str(&format!("{}", new_ver));
        } else {
            output.push_str("N/A");
        }
        output.push_str("</p>\n");
    }

    output.push_str("<h2>Changes</h2>\n");

    for change in &diff.changes {
        let class = match change.change_type {
            ChangeType::Added => "added",
            // Only the value is struck through, not the text about it.
            ChangeType::Removed => "deleted",
            ChangeType::Modified | ChangeType::Reordered => "modified",
        };

        output.push_str(&format!("<div class=\"change {}\">\n", class));
        output.push_str(&format!(
            "<strong>{}</strong>: ",
            markup_escape(&change.target.to_string())
        ));
        output.push_str(&format!("{}<br>\n", markup_escape(&change.description)));

        if let Some(old_val) = &change.old_value {
            output.push_str(&format!(
                "<span class=\"removed\">Old: {}</span>",
                markup_escape(old_val)
            ));
        }
        if change.old_value.is_some() && change.new_value.is_some() {
            output.push_str(" → ");
        }
        if let Some(new_val) = &change.new_value {
            output.push_str(&format!(
                "<span class=\"added\">New: {}</span>",
                markup_escape(new_val)
            ));
        }

        output.push_str("</div>\n");
    }

    // Impact assessment
    output.push_str("<div class=\"impact\">\n");
    output.push_str("<h2>Impact Assessment</h2>\n");
    output.push_str(&format!(
        "<p><strong>Severity:</strong> {:?}</p>\n",
        diff.impact.severity
    ));
    output.push_str(&format!(
        "<p><strong>Affects Eligibility:</strong> {}</p>\n",
        diff.impact.affects_eligibility
    ));
    output.push_str(&format!(
        "<p><strong>Affects Outcome:</strong> {}</p>\n",
        diff.impact.affects_outcome
    ));
    output.push_str(&format!(
        "<p><strong>Discretion Changed:</strong> {}</p>\n",
        diff.impact.discretion_changed
    ));

    if !diff.impact.notes.is_empty() {
        output.push_str("<h3>Notes:</h3>\n<ul>\n");
        for note in &diff.impact.notes {
            output.push_str(&format!("<li>{}</li>\n", markup_escape(note)));
        }
        output.push_str("</ul>\n");
    }

    output.push_str("</div>\n");

    output.push_str("</body>\n</html>\n");

    output
}

#[cfg(test)]
mod tests;
