//! `Link` headers (RFC 8288).

/// One link of a header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Link {
    /// A URI reference.
    pub(super) target: String,
    /// What the link starts from, when it is not the resource itself.
    pub(super) anchor: Option<String>,
    /// The relation types, separated by spaces.
    relations: String,
}

impl Link {
    /// Relation types are compared without regard to case (section 2.1).
    pub(super) fn has_relation(&self, relation: &str) -> bool {
        self.relations
            .split_ascii_whitespace()
            .any(|own| own.eq_ignore_ascii_case(relation))
    }
}

fn skip_space(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

/// Splits a quoted string off a text that begins after the opening quote.
fn quoted(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((value, &text[at + 1..])),
            '\\' => value.push(chars.next()?.1),
            c => value.push(c),
        }
    }
    None
}

/// Splits one parameter off a text that begins after the semicolon.
fn parameter(text: &str) -> Option<(String, String, &str)> {
    let text = skip_space(text);
    let end = text.find([' ', '\t', '=', ';', ',']).unwrap_or(text.len());
    let name = text[..end].to_ascii_lowercase();
    let rest = skip_space(&text[end..]);
    let Some(rest) = rest.strip_prefix('=') else {
        return Some((name, String::new(), rest));
    };
    let rest = skip_space(rest);
    if let Some(rest) = rest.strip_prefix('"') {
        let (value, rest) = quoted(rest)?;
        return Some((name, value, rest));
    }
    let end = rest.find([';', ',']).unwrap_or(rest.len());
    Some((name, rest[..end].trim_end().to_string(), &rest[end..]))
}

/// Splits one link off a text that begins with it.
fn link(text: &str) -> Option<(Link, &str)> {
    let (target, mut rest) = text.strip_prefix('<')?.split_once('>')?;
    let (mut relations, mut anchor) = (None, None);
    loop {
        rest = skip_space(rest);
        if let Some(after) = rest.strip_prefix(';') {
            let (name, value, after) = parameter(after)?;
            // Only the first of each counts (sections 3.2 and 3.3).
            match name.as_str() {
                "rel" => relations = relations.or(Some(value)),
                "anchor" => anchor = anchor.or(Some(value)),
                _ => {}
            }
            rest = after;
        } else if rest.is_empty() || rest.starts_with(',') {
            let link = Link {
                target: target.trim().to_string(),
                anchor,
                relations: relations.unwrap_or_default(),
            };
            return Some((link, rest));
        } else {
            return None;
        }
    }
}

/// The links of a header, up to the first that is malformed.
pub(super) fn parse(header: &str) -> Vec<Link> {
    let mut links = Vec::new();
    let mut rest = header;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        let Some((next, after)) = link(rest) else {
            return links;
        };
        links.push(next);
        rest = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn relations(header: &str) -> Vec<(String, String)> {
        parse(header)
            .into_iter()
            .map(|link| (link.target, link.relations))
            .collect()
    }

    fn pair(target: &str, relations: &str) -> (String, String) {
        (target.to_string(), relations.to_string())
    }

    #[test]
    fn the_examples_of_the_rfc_are_read() {
        // RFC 8288, section 3.5.
        let header =
            r#"<http://example.com/TheBook/chapter2>; rel="previous"; title="previous chapter""#;
        let expected = pair("http://example.com/TheBook/chapter2", "previous");
        assert_eq!(relations(header), [expected]);
        let header = r#"</TheBook/chapter2>; rel="previous"; title*=UTF-8'de'letztes%20Kapitel, </TheBook/chapter4>; rel="next"; title*=UTF-8'de'n%c3%a4chstes%20Kapitel"#;
        let expected = [
            pair("/TheBook/chapter2", "previous"),
            pair("/TheBook/chapter4", "next"),
        ];
        assert_eq!(relations(header), expected);
        let link = &parse(r##"</>; rel="copyright"; anchor="#foo""##)[0];
        assert_eq!(link.anchor.as_deref(), Some("#foo"));
        let link =
            &parse(r#"<http://example.org/>; rel="start http://example.net/relation/other""#)[0];
        assert!(
            link.has_relation("START") && link.has_relation("http://example.net/relation/other")
        );
        assert!(!link.has_relation("http://example.net/relation"));
    }

    #[test]
    fn separators_inside_of_a_link_do_not_end_it() {
        let header = r#"<a;b,c> ; title="x, <y>; rel=\"z\"" ; REL = inbox;rel=other , ,<d>"#;
        assert_eq!(relations(header), [pair("a;b,c", "inbox"), pair("d", "")]);
    }

    #[test]
    fn what_follows_a_malformed_link_is_not_guessed() {
        for (header, count) in [
            ("", 0),
            ("a; rel=inbox", 0),
            ("<a", 0),
            (r#"<a>; rel="inbox"#, 0),
            ("<a> rel=inbox", 0),
            ("<a>; rel=x, b; rel=inbox, <c>; rel=inbox", 1),
        ] {
            assert_eq!(parse(header).len(), count, "{header:?}");
        }
    }

    proptest! {
        #[test]
        fn mutated_headers_do_not_panic(
            at in 0usize..70,
            replacement in "[<>;,=\" \\\\a\u{e9}]{0,4}",
        ) {
            let valid = r#"</inbox/>; rel="a http://www.w3.org/ns/ldp#inbox"; anchor="", <b>"#;
            let at = at.min(valid.len());
            let mutated = format!("{}{replacement}{}", &valid[..at], &valid[at..]);
            prop_assert!(parse(&mutated).len() <= mutated.matches('<').count());
            let cut = format!("{}{replacement}", &valid[..at]);
            prop_assert!(parse(&cut).len() <= cut.matches('<').count());
        }

        #[test]
        fn what_is_written_is_read(
            target in "[a-z/:?=,;]{0,12}",
            relation in "[a-z]{1,8}",
            title in "[a-z,;<>\"\\\\]{0,12}",
        ) {
            let escaped = title.replace('\\', "\\\\").replace('"', "\\\"");
            let header = format!("<{target}>; title=\"{escaped}\"; rel={relation}, <x>");
            prop_assert_eq!(relations(&header), [pair(&target, &relation), pair("x", "")]);
        }
    }
}
