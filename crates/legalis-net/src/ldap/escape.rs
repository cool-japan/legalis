//! Escaping of untrusted text for LDAP filters (RFC 4515) and
//! distinguished names (RFC 4514).
//!
//! Always escape a value that comes from a user before putting it into a
//! filter or a DN: an unescaped `*` or `)` in a user name turns
//! `(uid=<name>)` into a wildcard or an injected sub-filter.

use std::fmt::Write as _;

/// Escape `value` for use as an assertion value in a search filter
/// (RFC 4515 section 3): `*`, `(`, `)`, `\` and NUL become `\2a`, `\28`,
/// `\29`, `\5c` and `\00`. Everything else, including non-ASCII UTF-8, is
/// kept as is.
///
/// ```
/// use legalis_net::ldap::{Filter, escape_filter_value};
///
/// let user = "*)(uid=*";
/// let filter = format!("(uid={})", escape_filter_value(user));
/// assert_eq!(filter, r"(uid=\2a\29\28uid=\2a)");
/// // The escaped value is one literal equality assertion, not a wildcard.
/// let parsed = Filter::parse(&filter)?;
/// assert_eq!(parsed, Filter::equality("uid", user));
/// # Ok::<(), legalis_net::NetError>(())
/// ```
pub fn escape_filter_value(value: &str) -> String {
    escape_filter_bytes(value.as_bytes())
}

/// Escape arbitrary bytes for use as an assertion value in a search filter
/// (binary attributes such as `objectGUID`): the RFC 4515 special
/// characters and every byte that is not printable ASCII are written as
/// `\HH`.
///
/// ```
/// use legalis_net::ldap::escape_filter_bytes;
///
/// assert_eq!(escape_filter_bytes(&[0x01, b'a', 0xff, b'*']), r"\01a\ff\2a");
/// ```
pub fn escape_filter_bytes(value: &[u8]) -> String {
    let mut out = String::with_capacity(value.len());
    match std::str::from_utf8(value) {
        Ok(text) => {
            for c in text.chars() {
                match c {
                    '*' | '(' | ')' | '\\' | '\0' => push_hex(&mut out, c as u8),
                    c if c.is_ascii_control() => push_hex(&mut out, c as u8),
                    c => out.push(c),
                }
            }
        }
        Err(_) => {
            for &b in value {
                if b.is_ascii_graphic() && !matches!(b, b'*' | b'(' | b')' | b'\\') || b == b' ' {
                    out.push(char::from(b));
                } else {
                    push_hex(&mut out, b);
                }
            }
        }
    }
    out
}

fn push_hex(out: &mut String, byte: u8) {
    // Writing to a String cannot fail.
    let _ = write!(out, "\\{byte:02x}");
}

/// Escape `value` for use as an attribute value in a distinguished name
/// (RFC 4514 section 2.4): `"`, `+`, `,`, `;`, `<`, `=`, `>` and `\` are
/// prefixed with `\`, as are a leading `#` or space and a trailing space;
/// NUL becomes `\00`.
///
/// ```
/// use legalis_net::ldap::escape_dn_value;
///
/// let dn = format!("cn={},ou=people,dc=example,dc=org", escape_dn_value("Smith, John"));
/// assert_eq!(dn, r"cn=Smith\, John,ou=people,dc=example,dc=org");
/// assert_eq!(escape_dn_value(" #admin "), r"\ #admin\ ");
/// ```
pub fn escape_dn_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 4);
    let last = value.chars().count().saturating_sub(1);
    for (i, c) in value.chars().enumerate() {
        match c {
            '"' | '+' | ',' | ';' | '<' | '=' | '>' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\0' => out.push_str("\\00"),
            '#' if i == 0 => out.push_str("\\#"),
            ' ' if i == 0 || i == last => out.push_str("\\ "),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_escaping() {
        assert_eq!(escape_filter_value("a*b(c)d\\e\0"), r"a\2ab\28c\29d\5ce\00");
        assert_eq!(escape_filter_value("Lučić"), "Lučić");
        assert_eq!(escape_filter_value("tab\there"), r"tab\09here");
        assert_eq!(escape_filter_bytes(&[0xc3, 0x28]), r"\c3\28");
    }

    #[test]
    fn dn_escaping() {
        assert_eq!(escape_dn_value("a+b"), r"a\+b");
        assert_eq!(escape_dn_value("x=y"), r"x\=y");
        assert_eq!(escape_dn_value("<\"q\">;"), r#"\<\"q\"\>\;"#);
        assert_eq!(escape_dn_value("nul\0"), r"nul\00");
        assert_eq!(escape_dn_value(" "), r"\ ");
        assert_eq!(escape_dn_value("a#b"), "a#b");
        assert_eq!(escape_dn_value(""), "");
    }
}
