//! The one place that writes untrusted text into HTML, XML, CSV and file
//! names. Every renderer of this crate goes through it: record fields are
//! written by whoever makes the decisions, so they are hostile input here.

use crate::{AuditError, AuditResult};

/// Escapes text for HTML element content and quoted attribute values
/// (`&`, `<`, `>`, `"`, `'`).
pub(crate) fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Escapes text for XML 1.0 element content and quoted attribute values.
/// Characters XML 1.0 cannot carry are replaced with U+FFFD.
pub(crate) fn xml_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#13;"),
            '\t' | '\n' => out.push(c),
            c if c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}') => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// JSON for the inside of an HTML `<script>` element: `<`, `>` and `&` are
/// written as `\u` escapes, so no text can close the element.
pub(crate) fn script_json(value: &serde_json::Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// One RFC 4180 field: quoted when it contains a comma, a quote or a line
/// break, with inner quotes doubled.
pub(crate) fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

/// [`csv_field`] for free text: text that a spreadsheet would evaluate as a
/// formula (it starts with `=`, `+`, `-`, `@`, a tab or a carriage return)
/// gets a leading apostrophe.
pub(crate) fn csv_text(text: &str) -> String {
    if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        csv_field(&format!("'{text}"))
    } else {
        csv_field(text)
    }
}

/// The longest encoded name [`file_stem`] keeps in full.
const MAX_STEM: usize = 120;

/// A file name part for `name`: every byte outside `[A-Za-z0-9._-]` is
/// written as `%XX`, so different names stay different and none can name
/// another directory. A long name is cut and given `suffix` (something that
/// identifies its owner).
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] for an empty name or one of dots only.
pub(crate) fn file_stem(name: &str, suffix: &str) -> AuditResult<String> {
    if name.chars().all(|c| c == '.') {
        return Err(AuditError::InvalidRecord(format!(
            "{name:?} cannot be used in a file name"
        )));
    }
    let mut out = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    if out.len() > MAX_STEM {
        out.truncate(MAX_STEM);
        out.push('~');
        out.push_str(suffix);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_stems_are_distinct_and_contain_no_separator() {
        let names = ["a/b", "a_b", "a\\b", "a%2Fb", "法", "a b"];
        let stems: std::collections::HashSet<_> = names
            .iter()
            .map(|n| file_stem(n, "id").expect("stem"))
            .collect();
        assert_eq!(stems.len(), names.len());
        assert!(stems.iter().all(|s| !s.contains(['/', '\\', ':'])));
        let long = file_stem(&"x".repeat(1000), "id").expect("stem");
        assert_eq!(long.len(), MAX_STEM + 3);
        for bad in ["", ".", "..", "..."] {
            assert!(file_stem(bad, "id").is_err());
        }
    }

    #[test]
    fn script_json_cannot_close_the_script() {
        let text = script_json(&serde_json::json!({"a": "</script><!--"}));
        assert!(!text.contains('<'));
        let back: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(back["a"], "</script><!--");
    }

    #[test]
    fn xml_text_has_no_forbidden_characters() {
        assert_eq!(xml_escape("a\u{0}<\r"), "a\u{FFFD}&lt;&#13;");
    }
}
