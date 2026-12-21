//! RFC 4515 string filter parser.

use super::{Filter, MAX_FILTER_DEPTH};
use crate::ldap::error::LdapError;

/// Longest filter text accepted.
const MAX_FILTER_LENGTH: usize = 64 * 1024;

pub(super) fn parse(text: &str) -> Result<Filter, LdapError> {
    if text.len() > MAX_FILTER_LENGTH {
        return Err(LdapError::InvalidFilter {
            position: MAX_FILTER_LENGTH,
            reason: format!("filter longer than {MAX_FILTER_LENGTH} bytes"),
        });
    }
    let mut parser = Parser {
        s: text.as_bytes(),
        pos: 0,
    };
    let filter = if parser.peek() == Some(b'(') {
        parser.filter(0)?
    } else {
        parser.item(true)?
    };
    if parser.pos != parser.s.len() {
        return Err(parser.error("unexpected text after the filter"));
    }
    Ok(filter)
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
}

/// The comparison of a simple item.
enum Comparison {
    Equal,
    Approx,
    GreaterOrEqual,
    LessOrEqual,
}

impl Parser<'_> {
    fn error(&self, reason: impl Into<String>) -> LdapError {
        LdapError::InvalidFilter {
            position: self.pos,
            reason: reason.into(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<(), LdapError> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.error(format!("expected {:?}", char::from(byte))))
        }
    }

    fn filter(&mut self, depth: usize) -> Result<Filter, LdapError> {
        if depth > MAX_FILTER_DEPTH {
            return Err(self.error(format!(
                "filter nested deeper than {MAX_FILTER_DEPTH} levels"
            )));
        }
        self.expect(b'(')?;
        let filter = match self.peek() {
            Some(b'&') => {
                self.pos += 1;
                Filter::And(self.list(depth + 1)?)
            }
            Some(b'|') => {
                self.pos += 1;
                Filter::Or(self.list(depth + 1)?)
            }
            Some(b'!') => {
                self.pos += 1;
                Filter::Not(Box::new(self.filter(depth + 1)?))
            }
            _ => self.item(false)?,
        };
        self.expect(b')')?;
        Ok(filter)
    }

    fn list(&mut self, depth: usize) -> Result<Vec<Filter>, LdapError> {
        let mut items = Vec::new();
        while self.peek() == Some(b'(') {
            items.push(self.filter(depth)?);
        }
        if items.is_empty() {
            return Err(self.error("expected at least one filter in the list"));
        }
        Ok(items)
    }

    /// An attribute description (possibly empty) at the current position.
    fn attribute(&mut self) -> &str {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b';'))
        {
            self.pos += 1;
        }
        // Only ASCII bytes were taken.
        std::str::from_utf8(&self.s[start..self.pos]).unwrap_or_default()
    }

    /// `simple / present / substring / extensible`. With `top_level`, the
    /// item runs to the end of the text instead of to `)`.
    fn item(&mut self, top_level: bool) -> Result<Filter, LdapError> {
        let attr_start = self.pos;
        let attribute = self.attribute().to_string();
        if self.peek() == Some(b':') {
            return self.extensible(attribute, attr_start, top_level);
        }
        if !valid_attribute_description(&attribute) {
            self.pos = attr_start;
            return Err(self.error("invalid attribute description"));
        }
        let comparison = match (self.peek(), self.s.get(self.pos + 1).copied()) {
            (Some(b'='), _) => {
                self.pos += 1;
                Comparison::Equal
            }
            (Some(b'~'), Some(b'=')) => {
                self.pos += 2;
                Comparison::Approx
            }
            (Some(b'>'), Some(b'=')) => {
                self.pos += 2;
                Comparison::GreaterOrEqual
            }
            (Some(b'<'), Some(b'=')) => {
                self.pos += 2;
                Comparison::LessOrEqual
            }
            _ => return Err(self.error("expected '=', '~=', '>=' or '<='")),
        };
        let parts = self.value_parts(top_level)?;
        match comparison {
            Comparison::Equal => Ok(match parts.as_slice() {
                [single] => Filter::Equality {
                    attribute,
                    value: single.clone(),
                },
                [first, last] if first.is_empty() && last.is_empty() => {
                    Filter::Present { attribute }
                }
                many if many.iter().all(Vec::is_empty) => {
                    return Err(self.error("a substring filter needs at least one value"));
                }
                [first, middle @ .., last] => Filter::Substrings {
                    attribute,
                    initial: Some(first.clone()).filter(|v| !v.is_empty()),
                    any: middle.iter().filter(|v| !v.is_empty()).cloned().collect(),
                    final_part: Some(last.clone()).filter(|v| !v.is_empty()),
                },
                [] => return Err(self.error("missing value")),
            }),
            other => {
                let [value] = parts.as_slice() else {
                    return Err(self.error("'*' is only allowed in '=' assertions"));
                };
                let value = value.clone();
                Ok(match other {
                    Comparison::Approx => Filter::Approx { attribute, value },
                    Comparison::GreaterOrEqual => Filter::GreaterOrEqual { attribute, value },
                    _ => Filter::LessOrEqual { attribute, value },
                })
            }
        }
    }

    /// `attr [":dn"] [":" rule] ":=" value` or `[":dn"] ":" rule ":=" value`.
    fn extensible(
        &mut self,
        attribute: String,
        attr_start: usize,
        top_level: bool,
    ) -> Result<Filter, LdapError> {
        let attribute = if attribute.is_empty() {
            None
        } else if valid_attribute_description(&attribute) {
            Some(attribute)
        } else {
            self.pos = attr_start;
            return Err(self.error("invalid attribute description"));
        };
        let mut dn_attributes = false;
        let mut matching_rule: Option<String> = None;
        loop {
            self.expect(b':')?;
            if self.peek() == Some(b'=') {
                self.pos += 1;
                break;
            }
            let token_start = self.pos;
            let token = self.attribute().to_string();
            if token.eq_ignore_ascii_case("dn") && !dn_attributes && matching_rule.is_none() {
                dn_attributes = true;
            } else if matching_rule.is_none() && valid_rule(&token) {
                matching_rule = Some(token);
            } else {
                self.pos = token_start;
                return Err(self.error("invalid extensible match"));
            }
        }
        if attribute.is_none() && matching_rule.is_none() {
            return Err(self.error("an extensible match needs a type or a matching rule"));
        }
        let parts = self.value_parts(top_level)?;
        let [value] = parts.as_slice() else {
            return Err(self.error("'*' is not allowed in an extensible match"));
        };
        Ok(Filter::Extensible {
            matching_rule,
            attribute,
            value: value.clone(),
            dn_attributes,
        })
    }

    /// The assertion value up to `)` (or the end of the text), split at
    /// unescaped `*`, with `\HH` escapes decoded.
    fn value_parts(&mut self, top_level: bool) -> Result<Vec<Vec<u8>>, LdapError> {
        let mut parts = vec![Vec::new()];
        loop {
            match self.peek() {
                None if top_level => break,
                None => return Err(self.error("unterminated filter")),
                Some(b')') if !top_level => break,
                Some(b'(' | b')' | 0) => {
                    return Err(self.error("unescaped special character in value"));
                }
                Some(b'*') => {
                    self.pos += 1;
                    parts.push(Vec::new());
                }
                Some(b'\\') => {
                    let hex = self.s.get(self.pos + 1..self.pos + 3);
                    let byte = hex
                        .and_then(|h| std::str::from_utf8(h).ok())
                        .filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
                        .and_then(|h| u8::from_str_radix(h, 16).ok());
                    let Some(byte) = byte else {
                        return Err(self.error("invalid escape: expected '\\' and two hex digits"));
                    };
                    self.pos += 3;
                    if let Some(last) = parts.last_mut() {
                        last.push(byte);
                    }
                }
                Some(b) => {
                    self.pos += 1;
                    if let Some(last) = parts.last_mut() {
                        last.push(b);
                    }
                }
            }
        }
        Ok(parts)
    }
}

/// `descr` or `numericoid`, followed by `;option`s (RFC 4512 section 2.5).
pub(crate) fn valid_attribute_description(text: &str) -> bool {
    let mut pieces = text.split(';');
    let Some(kind) = pieces.next() else {
        return false;
    };
    let options_ok =
        pieces.all(|o| !o.is_empty() && o.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    options_ok && valid_rule(kind)
}

/// `descr` (`ALPHA *(ALPHA / DIGIT / "-")`) or `numericoid`.
fn valid_rule(text: &str) -> bool {
    let bytes = text.as_bytes();
    match bytes.first() {
        Some(b) if b.is_ascii_alphabetic() => bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-'),
        Some(b) if b.is_ascii_digit() => text.split('.').all(|n| {
            !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
                && (n == "0" || !n.starts_with('0'))
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Filter {
        match parse(text) {
            Ok(f) => f,
            Err(e) => panic!("{text}: {e}"),
        }
    }

    #[test]
    fn rfc4515_examples() {
        assert_eq!(
            ok("(cn=Babs Jensen)"),
            Filter::equality("cn", "Babs Jensen")
        );
        assert_eq!(
            ok("(!(cn=Tim Howes))"),
            Filter::not(Filter::equality("cn", "Tim Howes"))
        );
        assert_eq!(
            ok("(&(objectClass=Person)(|(sn=Jensen)(cn=Babs J*)))"),
            Filter::and([
                Filter::equality("objectClass", "Person"),
                Filter::or([
                    Filter::equality("sn", "Jensen"),
                    Filter::substrings("cn", Some("Babs J"), Vec::<&str>::new(), None),
                ]),
            ])
        );
        assert_eq!(
            ok("(o=univ*of*mich*)"),
            Filter::substrings("o", Some("univ"), ["of", "mich"], None)
        );
        assert_eq!(ok("(seeAlso=)"), Filter::equality("seeAlso", ""));
        assert_eq!(
            ok("(cn:caseExactMatch:=Fred Flintstone)"),
            Filter::extensible(
                Some("cn".into()),
                Some("caseExactMatch".into()),
                "Fred Flintstone",
                false
            )
        );
        assert_eq!(
            ok("(cn:=Betty Rubble)"),
            Filter::extensible(Some("cn".into()), None, "Betty Rubble", false)
        );
        assert_eq!(
            ok("(sn:dn:2.4.6.8.10:=Barney Rubble)"),
            Filter::extensible(
                Some("sn".into()),
                Some("2.4.6.8.10".into()),
                "Barney Rubble",
                true
            )
        );
        assert_eq!(
            ok("(o:dn:=Ace Industry)"),
            Filter::extensible(Some("o".into()), None, "Ace Industry", true)
        );
        assert_eq!(
            ok("(:1.2.3:=Wilma Flintstone)"),
            Filter::extensible(None, Some("1.2.3".into()), "Wilma Flintstone", false)
        );
        assert_eq!(
            ok("(:DN:2.4.6.8.10:=Dino)"),
            Filter::extensible(None, Some("2.4.6.8.10".into()), "Dino", true)
        );
        assert_eq!(
            ok(r"(o=Parens R Us \28for all your parenthetical needs\29)"),
            Filter::equality("o", "Parens R Us (for all your parenthetical needs)")
        );
        assert_eq!(
            ok(r"(cn=*\2A*)"),
            Filter::substrings("cn", None, ["*"], None)
        );
        assert_eq!(
            ok(r"(filename=C:\5cMyFile)"),
            Filter::equality("filename", r"C:\MyFile")
        );
        assert_eq!(
            ok(r"(bin=\00\00\00\04)"),
            Filter::equality("bin", [0_u8, 0, 0, 4])
        );
        assert_eq!(ok(r"(sn=Lu\c4\8di\c4\87)"), Filter::equality("sn", "Lučić"));
        assert_eq!(
            ok("(1.3.6.1.4.1.1466.0=\\04\\02\\48\\69)"),
            Filter::equality("1.3.6.1.4.1.1466.0", [4_u8, 2, 0x48, 0x69])
        );
        assert_eq!(ok("(cn=*)"), Filter::present("cn"));
        // A matching rule may itself be called "dn".
        assert_eq!(
            ok("(cn:dn:dn:=x)"),
            Filter::extensible(Some("cn".into()), Some("dn".into()), "x", true)
        );
        assert_eq!(ok("(age>=21)"), Filter::greater_or_equal("age", "21"));
        assert_eq!(ok("(age<=65)"), Filter::less_or_equal("age", "65"));
        assert_eq!(ok("(sn~=jensen)"), Filter::approx("sn", "jensen"));
        assert_eq!(ok("uid=alice"), Filter::equality("uid", "alice"));
        assert_eq!(ok("(cn;lang-en=x)"), Filter::equality("cn;lang-en", "x"));
    }

    #[test]
    fn rejects_malformed_filters() {
        for bad in [
            "",
            "(",
            "()",
            "(cn=a",
            "(cn=a))",
            "(&)",
            "(|)",
            "(!)",
            "(cn)",
            "(=a)",
            "(c n=a)",
            "(cn=a(b)",
            r"(cn=\4)",
            r"(cn=\zz)",
            "(cn>=a*)",
            "(cn~=*)",
            "(:=x)",
            "(cn:dn:rule:extra:=x)",
            "(cn:rule:dn:=x)",
            "(cn:=a*b)",
            "(1cn=x)",
            "(01.2=x)",
            "(cn;=x)",
            "(cn=a)(sn=b)",
            "(cn=**)",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn depth_is_limited() {
        let deep = format!(
            "{}(cn=x){}",
            "(!".repeat(MAX_FILTER_DEPTH + 1),
            ")".repeat(MAX_FILTER_DEPTH + 1)
        );
        assert!(parse(&deep).is_err());
        let fine = format!(
            "{}(cn=x){}",
            "(!".repeat(MAX_FILTER_DEPTH),
            ")".repeat(MAX_FILTER_DEPTH)
        );
        assert!(parse(&fine).is_ok());
    }

    #[test]
    fn display_round_trips() {
        for text in [
            "(&(objectClass=person)(|(uid=al*)(mail=*@example.org)))",
            r"(cn=a\2ab\28\29\5c\00)",
            "(cn=*mid*)",
            "(!(sn:dn:2.4.6.8.10:=x))",
            "(age>=3)",
        ] {
            let filter = ok(text);
            assert_eq!(ok(&filter.to_string()), filter, "{text}");
        }
    }
}
