//! Header and body encodings for RFC 5322 / MIME messages: RFC 2047
//! encoded words, header folding, quoted-printable and base64 bodies
//! (RFC 2045) and RFC 2231 parameter values.
//!
//! Everything produced here is 7-bit ASCII with CRLF line endings and lines
//! of at most 78 characters where the input allows it (998 at most).

use base64::Engine as _;

use crate::error::NetError;

/// Preferred maximum line length (RFC 5322 §2.1.1).
pub(crate) const FOLD_AT: usize = 78;
/// Hard maximum line length without CRLF (RFC 5322 §2.1.1).
pub(crate) const MAX_LINE: usize = 998;
/// Bytes of UTF-8 per `B` encoded word: 42 bytes give 56 base64 characters,
/// so `=?utf-8?b?` + 56 + `?=` = 68 <= 75 (RFC 2047 §2), which also fits
/// after `Subject: ` within 78 characters.
const WORD_BYTES: usize = 42;

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Whether `text` contains a character that must never appear in a header
/// value or address: any C0 control (CR, LF, NUL, ...) other than tab, DEL,
/// or a C1 control.
pub(crate) fn has_forbidden_control(text: &str) -> bool {
    text.chars()
        .any(|c| (c.is_control() && c != '\t') || c == '\u{2028}' || c == '\u{2029}')
}

/// Encode `text` as RFC 2047 `B` encoded words of UTF-8, each at most 75
/// characters, never splitting a character.
pub(crate) fn encoded_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chunk = String::new();
    for c in text.chars() {
        if chunk.len() + c.len_utf8() > WORD_BYTES {
            words.push(format!("=?utf-8?b?{}?=", b64().encode(chunk.as_bytes())));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() || words.is_empty() {
        words.push(format!("=?utf-8?b?{}?=", b64().encode(chunk.as_bytes())));
    }
    words
}

/// Join `tokens` after `"{name}: "`, separated by `separator` and folded
/// with CRLF SP so lines stay within [`FOLD_AT`] where possible.
pub(crate) fn fold(name: &str, tokens: &[String], separator: &str) -> String {
    let mut out = format!("{name}:");
    let mut line_len = out.len();
    for (index, token) in tokens.iter().enumerate() {
        let sep = if index + 1 < tokens.len() {
            separator.trim_end()
        } else {
            ""
        };
        let piece_len = token.len() + sep.len();
        // Break before the first token too when a long header name would
        // otherwise push it past the limit.
        if line_len + 1 + piece_len > FOLD_AT && (index > 0 || piece_len < FOLD_AT) {
            out.push_str("\r\n");
            line_len = 0;
        }
        out.push(' ');
        out.push_str(token);
        out.push_str(sep);
        line_len += 1 + piece_len;
    }
    out.push_str("\r\n");
    out
}

/// An unstructured header (Subject, custom headers): printable ASCII
/// values are folded at spaces; values with non-ASCII characters or words
/// too long for a line become encoded words.
///
/// # Errors
///
/// [`NetError::InvalidRequest`] when the value contains a line break or
/// another control character, which would allow header injection.
pub(crate) fn unstructured(name: &str, value: &str) -> Result<String, NetError> {
    if has_forbidden_control(value) {
        return Err(NetError::invalid_request(format!(
            "header {name} contains a line break or control character"
        )));
    }
    let longest_word = value.split(' ').map(str::len).max().unwrap_or(0);
    let plain = value.is_ascii() && name.len() + 2 + longest_word <= MAX_LINE;
    // A plain word that looks like an encoded word would be decoded by
    // readers; encode the value instead.
    let tokens: Vec<String> = if plain && !value.contains("=?") {
        value
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        encoded_words(value)
    };
    if tokens.is_empty() {
        return Ok(format!("{name}:\r\n"));
    }
    Ok(fold(name, &tokens, " "))
}

/// The display-name form of `name`: as-is when it is made of atoms,
/// quoted when it contains specials, encoded words when it is not ASCII.
pub(crate) fn display_name(name: &str) -> String {
    let atom = |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~ ".contains(c);
    if !name.is_ascii() || name.contains("=?") {
        return encoded_words(name).join(" ");
    }
    if name.chars().all(atom) {
        return name.to_string();
    }
    let mut quoted = String::with_capacity(name.len() + 2);
    quoted.push('"');
    for c in name.chars() {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// Validate a custom header field name (RFC 5322 `ftext`: printable ASCII
/// except `:`).
pub(crate) fn validate_header_name(name: &str) -> Result<(), NetError> {
    if name.is_empty() || name.len() > 76 {
        return Err(NetError::invalid_request(
            "a header name must have 1 to 76 characters",
        ));
    }
    if !name.bytes().all(|b| (33..=126).contains(&b) && b != b':') {
        return Err(NetError::invalid_request(format!(
            "invalid header name {name:?}"
        )));
    }
    Ok(())
}

/// Split text into lines on CRLF, CR or LF.
fn lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                out.push(&text[start..i]);
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
                start = i + 1;
            }
            b'\n' => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    if start < bytes.len() {
        out.push(&text[start..]);
    }
    out
}

/// Quoted-printable encoding (RFC 2045 §6.7) of UTF-8 text, with line
/// breaks normalised to CRLF and soft line breaks keeping every line within
/// 76 characters.
pub(crate) fn quoted_printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for line in lines(text) {
        let bytes = line.as_bytes();
        let mut width = 0_usize;
        for (index, &b) in bytes.iter().enumerate() {
            let at_end = index + 1 == bytes.len();
            let literal = matches!(b, 33..=60 | 62..=126) || ((b == b' ' || b == b'\t') && !at_end);
            let piece_len = if literal { 1 } else { 3 };
            // Keep room for the soft-break '=' unless this is the last byte.
            let limit = if at_end { 76 } else { 75 };
            if width + piece_len > limit {
                out.push_str("=\r\n");
                width = 0;
            }
            if literal {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("={b:02X}"));
            }
            width += piece_len;
        }
        out.push_str("\r\n");
    }
    out
}

/// Base64 with CRLF line breaks every 76 characters (RFC 2045 §6.8).
pub(crate) fn base64_lines(data: &[u8]) -> String {
    let encoded = b64().encode(data);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 38 + 2);
    let mut rest = encoded.as_str();
    while !rest.is_empty() {
        let (head, tail) = rest.split_at(rest.len().min(76));
        out.push_str(head);
        out.push_str("\r\n");
        rest = tail;
    }
    out
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_graphic() && !"()<>@,;:\\\"/[]?=".contains(c)
}

/// Whether `value` is an RFC 2045 token.
pub(crate) fn is_token(value: &str) -> bool {
    !value.is_empty() && value.chars().all(is_token_char)
}

/// A MIME parameter `; name=value`: quoted when the value is printable
/// ASCII, RFC 2231 `name*=utf-8''%XX` (with continuations for long
/// values) otherwise. Each returned piece belongs on its own folded line.
pub(crate) fn mime_parameter(name: &str, value: &str) -> Vec<String> {
    let printable = value.chars().all(|c| c.is_ascii_graphic() || c == ' ');
    if printable && value.len() <= 60 {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        return vec![format!("{name}=\"{escaped}\"")];
    }
    let mut encoded = String::new();
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    if encoded.len() + "utf-8''".len() <= 60 {
        return vec![format!("{name}*=utf-8''{encoded}")];
    }
    // RFC 2231 §3 continuations; never split a %XX triplet.
    let mut pieces = Vec::new();
    let mut current = String::from("utf-8''");
    let mut index = 0_usize;
    let mut chars = encoded.as_str();
    while !chars.is_empty() {
        let take = if chars.starts_with('%') { 3 } else { 1 };
        let (head, tail) = chars.split_at(take.min(chars.len()));
        if current.len() + head.len() > 50 {
            pieces.push(format!("{name}*{index}*={current}"));
            index += 1;
            current.clear();
        }
        current.push_str(head);
        chars = tail;
    }
    pieces.push(format!("{name}*{index}*={current}"));
    pieces
}

/// A header with MIME parameters, each parameter folded onto its own line
/// when the line would get long.
pub(crate) fn header_with_parameters(name: &str, value: &str, params: &[String]) -> String {
    let mut out = format!("{name}: {value}");
    let mut line_len = out.len();
    for param in params {
        if line_len + 2 + param.len() > FOLD_AT {
            out.push_str(";\r\n ");
            line_len = 1;
        } else {
            out.push_str("; ");
            line_len += 2;
        }
        out.push_str(param);
        line_len += param.len();
    }
    out.push_str("\r\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_words(header_value: &str) -> String {
        let mut bytes = Vec::new();
        for word in header_value.split_whitespace() {
            let inner = word
                .strip_prefix("=?utf-8?b?")
                .and_then(|w| w.strip_suffix("?="))
                .unwrap_or_default();
            bytes.extend(b64().decode(inner).unwrap_or_default());
        }
        String::from_utf8(bytes).unwrap_or_default()
    }

    #[test]
    fn encoded_words_are_short_and_round_trip() {
        let text = "法令改正のお知らせ — Änderung des Gesetzes über die Haftung 🚀".repeat(3);
        let words = encoded_words(&text);
        assert!(words.len() > 3);
        assert!(words.iter().all(|w| w.len() <= 75 && w.is_ascii()));
        assert_eq!(decode_words(&words.join(" ")), text);
    }

    #[test]
    fn unstructured_headers_fold_and_reject_injection() -> Result<(), NetError> {
        let header = unstructured("Subject", &"word ".repeat(40))?;
        assert!(header.lines().all(|l| l.len() <= FOLD_AT));
        assert!(header.ends_with("\r\n"));
        assert!(header.starts_with("Subject: word"));
        for bad in ["a\r\nBcc: x", "a\nb", "a\rb", "a\0b", "a\u{85}b"] {
            assert!(unstructured("Subject", bad).is_err(), "{bad:?}");
        }
        let encoded = unstructured("Subject", "Grüße")?;
        assert_eq!(encoded, "Subject: =?utf-8?b?R3LDvMOfZQ==?=\r\n");
        let lookalike = unstructured("Subject", "=?utf-8?b?QQ==?=")?;
        assert!(lookalike.starts_with("Subject: =?utf-8?b?PT91dGYtOD9iP1FRPT0/PQ==?="));
        let long_token = unstructured("X-Long", &"a".repeat(1200))?;
        assert!(long_token.lines().all(|l| l.len() <= FOLD_AT));
        Ok(())
    }

    #[test]
    fn quoted_printable_rules() {
        assert_eq!(quoted_printable("a=b"), "a=3Db\r\n");
        assert_eq!(
            quoted_printable("trailing \nnext"),
            "trailing=20\r\nnext\r\n"
        );
        assert_eq!(quoted_printable("é"), "=C3=A9\r\n");
        assert_eq!(quoted_printable("a\r\nb\rc"), "a\r\nb\r\nc\r\n");
        let long = quoted_printable(&"é".repeat(60));
        assert!(long.lines().all(|l| l.len() <= 76), "{long}");
        assert!(long.lines().all(|l| !l.contains("==")));
        let plain = quoted_printable(&"x".repeat(200));
        assert!(plain.lines().all(|l| l.len() <= 76));
        assert_eq!(plain.replace("=\r\n", "").trim_end(), "x".repeat(200));
    }

    #[test]
    fn base64_lines_are_76_wide() {
        let encoded = base64_lines(&[7_u8; 200]);
        assert!(encoded.lines().all(|l| l.len() <= 76));
        assert!(encoded.ends_with("\r\n"));
    }

    #[test]
    fn mime_parameters() {
        assert_eq!(
            mime_parameter("filename", "a b.pdf"),
            ["filename=\"a b.pdf\""]
        );
        assert_eq!(mime_parameter("filename", "q\"x"), ["filename=\"q\\\"x\""]);
        assert_eq!(
            mime_parameter("filename", "résumé.pdf"),
            ["filename*=utf-8''r%C3%A9sum%C3%A9.pdf"]
        );
        let long = mime_parameter("filename", &"ü".repeat(40));
        assert!(long.len() > 1);
        assert!(long[0].starts_with("filename*0*=utf-8''"));
        assert!(long[1].starts_with("filename*1*="));
        assert!(long.iter().all(|p| p.len() < FOLD_AT));
    }

    #[test]
    fn header_names() {
        assert!(validate_header_name("X-Case-Id").is_ok());
        for bad in ["", "Bad Name", "Bad:Name", "Bad\r\nName", "Ünicode"] {
            assert!(validate_header_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn display_name_forms() {
        assert_eq!(display_name("Jane Doe"), "Jane Doe");
        assert_eq!(display_name("Doe, \"J\""), "\"Doe, \\\"J\\\"\"");
        assert!(display_name("Ünal").starts_with("=?utf-8?b?"));
    }
}
