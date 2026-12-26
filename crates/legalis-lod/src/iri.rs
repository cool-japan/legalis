//! Building IRIs, SPARQL terms and RDF names from untrusted text.
//!
//! Everything in this crate that puts caller-supplied text into an IRI, a
//! SPARQL query or an RDF document goes through this module:
//!
//! - [`encode_segment`] turns an identifier into one path segment. It is
//!   injective (two different identifiers never give the same segment) and
//!   [`decode_segment`] reverses it.
//! - [`checked_iri`] accepts an absolute IRI or refuses it.
//! - [`iri_ref`] and [`string_literal`] write a SPARQL / Turtle term that no
//!   input can leave: a character that would end the term is escaped.

use crate::types::{LodError, LodResult};
use oxixml_model::{BlankNode, NamedNode, Variable};

/// Whether `c` stands for itself in a path segment (RFC 3987 `ipchar`
/// without `%`).
///
/// Bidirectional formatting characters are encoded although the grammar
/// allows them: RFC 3987 section 4.1 forbids them in IRIs.
fn is_segment_char(c: char) -> bool {
    match c {
        'a'..='z' | 'A'..='Z' | '0'..='9' => true,
        '-' | '.' | '_' | '~' | ':' | '@' => true,
        '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+' | ',' | ';' | '=' => true,
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => false,
        '\u{A0}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFEF}' => true,
        '\u{10000}'..='\u{EFFFD}' => {
            let code = u32::from(c);
            // Not a noncharacter, and (plane 14) not a language tag character.
            code & 0xFFFE != 0xFFFE && !(0xE0000..0xE1000).contains(&code)
        }
        _ => false,
    }
}

fn push_percent(out: &mut String, c: char) {
    let mut buffer = [0u8; 4];
    for byte in c.encode_utf8(&mut buffer).bytes() {
        out.push('%');
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 15)]));
    }
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Encodes an identifier as one path segment of an IRI.
///
/// Letters (of any script), digits and the punctuation RFC 3987 allows in a
/// segment stay as they are; every other character, `/` and `%` included, is
/// percent-encoded. The segments `.` and `..`, which IRI resolution would
/// remove, are encoded too. The mapping is injective.
///
/// ```
/// use legalis_lod::iri::{decode_segment, encode_segment};
/// assert_eq!(encode_segment("civil-code-90"), "civil-code-90");
/// assert_eq!(encode_segment("民法 第1条"), "民法%20第1条");
/// assert_ne!(encode_segment("a b"), encode_segment("a_b"));
/// assert_eq!(decode_segment("a%2Fb").ok().as_deref(), Some("a/b"));
/// ```
#[must_use]
pub fn encode_segment(text: &str) -> String {
    if text == "." || text == ".." {
        return text.replace('.', "%2E");
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_segment_char(c) {
            out.push(c);
        } else {
            push_percent(&mut out, c);
        }
    }
    out
}

/// Encodes every segment of a relative path with [`encode_segment`] and
/// keeps the slashes between them.
#[must_use]
pub fn encode_path(path: &str) -> String {
    path.split('/')
        .map(encode_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// Reverses [`encode_segment`].
///
/// # Errors
///
/// [`LodError::InvalidUri`] for a malformed percent escape or escapes that
/// are not UTF-8.
pub fn decode_segment(segment: &str) -> LodResult<String> {
    let bad = || LodError::InvalidUri(format!("malformed percent-encoding in {segment:?}"));
    let mut bytes = Vec::with_capacity(segment.len());
    let mut rest = segment.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'%' {
            let (hex, after) = tail.split_at_checked(2).ok_or_else(bad)?;
            let digit = |b: u8| {
                char::from(b)
                    .to_digit(16)
                    .and_then(|d| u8::try_from(d).ok())
            };
            match (digit(hex[0]), digit(hex[1])) {
                (Some(high), Some(low)) => bytes.push(high << 4 | low),
                _ => return Err(bad()),
            }
            rest = after;
        } else {
            bytes.push(first);
            rest = tail;
        }
    }
    String::from_utf8(bytes).map_err(|_| bad())
}

/// Checks that `text` is an absolute IRI.
///
/// # Errors
///
/// [`LodError::InvalidUri`] naming the text otherwise.
pub fn checked_iri(text: &str) -> LodResult<NamedNode> {
    NamedNode::new(text).map_err(|e| LodError::InvalidUri(format!("{text:?}: {e}")))
}

/// Writes `iri` as a SPARQL or Turtle IRI reference `<...>`.
///
/// The characters the grammar does not allow between the angle brackets are
/// percent-encoded, so the text cannot leave the term. This does not make an
/// invalid IRI valid; use [`checked_iri_ref`] to refuse one.
#[must_use]
pub fn iri_ref(iri: &str) -> String {
    let mut out = String::with_capacity(iri.len() + 2);
    out.push('<');
    for c in iri.chars() {
        match c {
            '\u{0}'..=' ' | '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\' => {
                push_percent(&mut out, c);
            }
            c => out.push(c),
        }
    }
    out.push('>');
    out
}

/// Whether a name of the triple model, a full IRI or a name with a standard
/// prefix, stands for an absolute IRI.
pub(crate) fn is_absolute(name: &str) -> bool {
    let full = crate::rdf_io::standard_iri(name);
    checked_iri(full.as_deref().unwrap_or(name)).is_ok()
}

/// One `PREFIX` line. Characters that a prefix cannot hold are left out.
pub(crate) fn prefix_declaration(prefix: &str, iri: &str) -> String {
    let name: String = prefix
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect();
    format!("PREFIX {name}: {}\n", iri_ref(iri))
}

/// Writes a number as an `xsd:double`, whatever its value.
pub(crate) fn double_literal(value: f64) -> String {
    let text = if value.is_nan() {
        "NaN".to_string()
    } else if value.is_infinite() {
        if value > 0.0 { "INF" } else { "-INF" }.to_string()
    } else {
        format!("{value:?}")
    };
    format!("\"{text}\"^^<http://www.w3.org/2001/XMLSchema#double>")
}

/// The IRI of a name of the `legalis:` vocabulary, as a [`crate::Triple`]
/// holds it: a prefixed name when it is one in Turtle and SPARQL, else the
/// full IRI with the name encoded as one segment.
#[must_use]
pub fn legalis_iri(name: &str) -> String {
    let plain = name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain {
        format!("legalis:{name}")
    } else {
        format!("https://legalis.dev/ontology#{}", encode_segment(name))
    }
}

/// Writes [`legalis_iri`] as a SPARQL or Turtle term.
#[must_use]
pub fn legalis_term(name: &str) -> String {
    let iri = legalis_iri(name);
    if iri.starts_with("legalis:") {
        iri
    } else {
        iri_ref(&iri)
    }
}

/// Writes `iri` as an IRI reference, refusing text that is not an absolute
/// IRI.
///
/// # Errors
///
/// [`LodError::InvalidUri`].
pub fn checked_iri_ref(iri: &str) -> LodResult<String> {
    Ok(checked_iri(iri)?.to_string())
}

/// Writes `text` as a quoted SPARQL or Turtle string literal, quotes
/// included. Reading the literal back gives exactly `text`.
#[must_use]
pub fn string_literal(text: &str) -> String {
    format!("\"{}\"", escape_string(text))
}

/// Escapes `text` for the inside of a double-quoted SPARQL, Turtle or
/// N-Triples string.
#[must_use]
pub fn escape_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            // SPARQL replaces \uXXXX before it parses, but only a backslash
            // starts one and every backslash is doubled above.
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// Checks a SPARQL variable name, with or without its `?` or `$`, and
/// returns it with `?`.
///
/// # Errors
///
/// [`LodError::InvalidUri`] when it is not a variable name.
pub fn checked_variable(name: &str) -> LodResult<String> {
    let bare = name.strip_prefix(['?', '$']).unwrap_or(name);
    Variable::new(bare)
        .map(|v| v.to_string())
        .map_err(|_| LodError::InvalidUri(format!("{name:?} is not a SPARQL variable name")))
}

/// Checks a blank node label (without `_:`).
///
/// # Errors
///
/// [`LodError::InvalidUri`] when it is not a label.
pub fn checked_blank_node(label: &str) -> LodResult<BlankNode> {
    BlankNode::new(label)
        .map_err(|_| LodError::InvalidUri(format!("{label:?} is not a blank node label")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn japanese_identifiers_keep_their_letters() {
        assert_eq!(encode_segment("民法第一条"), "民法第一条");
    }

    #[test]
    fn dot_segments_survive_resolution() {
        assert_eq!(encode_segment(".."), "%2E%2E");
        assert_eq!(decode_segment("%2E%2E").ok().as_deref(), Some(".."));
        assert_eq!(encode_segment("..."), "...");
    }

    #[test]
    fn malformed_escapes_are_refused() {
        for text in ["%", "%4", "%zz", "%FF", "a%é"] {
            assert!(decode_segment(text).is_err(), "{text}");
        }
    }

    #[test]
    fn variables_are_checked() {
        assert_eq!(checked_variable("x").ok().as_deref(), Some("?x"));
        assert_eq!(checked_variable("$x").ok().as_deref(), Some("?x"));
        assert!(checked_variable("x } DROP ALL").is_err());
    }

    proptest! {
        #[test]
        fn encoding_is_reversible_and_gives_a_valid_iri(text in any::<String>()) {
            let segment = encode_segment(&text);
            prop_assert_eq!(decode_segment(&segment).ok(), Some(text));
            prop_assert!(!segment.contains(['/', '<', '>', '"', ' ', '#', '?']));
            let iri = format!("https://example.org/statute/{segment}");
            prop_assert!(checked_iri(&iri).is_ok(), "{}", iri);
        }

        #[test]
        fn a_reference_has_exactly_one_closing_bracket(text in any::<String>()) {
            let term = iri_ref(&text);
            let inner = &term[1..term.len() - 1];
            let escaped = !inner.contains(['<', '>', '"', '{', '}', '\\', ' ', '\n']);
            prop_assert!(escaped, "{}", term);
        }
    }
}
