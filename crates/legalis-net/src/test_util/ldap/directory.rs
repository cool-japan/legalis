//! The mock directory: entries, DN handling, search scopes and filter
//! evaluation.

use crate::ldap::Filter;
use crate::ldap::SearchScope;

/// An entry of the mock directory.
///
/// The password set with [`DirectoryEntry::password`] is checked by simple
/// binds and is never returned by searches (nor can a filter match it).
///
/// ```
/// use legalis_net::test_util::ldap::DirectoryEntry;
///
/// let entry = DirectoryEntry::new("uid=alice,ou=people,dc=example,dc=org")
///     .attribute("objectClass", ["inetOrgPerson"])
///     .attribute("memberOf", ["cn=staff,ou=groups,dc=example,dc=org"])
///     .password("secret");
/// assert_eq!(entry.dn(), "uid=alice,ou=people,dc=example,dc=org");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct DirectoryEntry {
    dn: String,
    attributes: Vec<(String, Vec<Vec<u8>>)>,
    password: Option<String>,
}

impl std::fmt::Debug for DirectoryEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectoryEntry")
            .field("dn", &self.dn)
            .field("attributes", &self.attributes.len())
            .field("has_password", &self.password.is_some())
            .finish()
    }
}

impl DirectoryEntry {
    /// An entry named `dn`, without attributes or password.
    pub fn new(dn: impl Into<String>) -> Self {
        Self {
            dn: dn.into(),
            attributes: Vec::new(),
            password: None,
        }
    }

    /// Add `values` to the attribute `name`.
    pub fn attribute<V: AsRef<[u8]>>(
        mut self,
        name: impl Into<String>,
        values: impl IntoIterator<Item = V>,
    ) -> Self {
        let name = name.into();
        let values: Vec<Vec<u8>> = values.into_iter().map(|v| v.as_ref().to_vec()).collect();
        match self
            .attributes
            .iter_mut()
            .find(|(n, _)| n.eq_ignore_ascii_case(&name))
        {
            Some((_, existing)) => existing.extend(values),
            None => self.attributes.push((name, values)),
        }
        self
    }

    /// The password a simple bind as this entry must present.
    pub fn password(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// The entry's DN.
    pub fn dn(&self) -> &str {
        &self.dn
    }

    pub(super) fn password_matches(&self, candidate: &[u8]) -> bool {
        self.password
            .as_deref()
            .is_some_and(|p| p.as_bytes() == candidate)
    }

    pub(super) fn attributes(&self) -> &[(String, Vec<Vec<u8>>)] {
        &self.attributes
    }

    fn values(&self, attribute: &str) -> Option<&[Vec<u8>]> {
        let wanted = attribute.split(';').next().unwrap_or(attribute);
        if is_password_attribute(wanted) {
            return None;
        }
        self.attributes
            .iter()
            .find(|(n, _)| {
                n.split(';')
                    .next()
                    .unwrap_or(n)
                    .eq_ignore_ascii_case(wanted)
            })
            .map(|(_, v)| v.as_slice())
    }

    /// The attribute / value pairs of the entry's RDNs.
    fn dn_values(&self) -> Vec<(String, Vec<u8>)> {
        split_dn(&self.dn)
            .into_iter()
            .filter_map(|rdn| {
                let (name, value) = rdn.split_once('=')?;
                Some((name.trim().to_string(), value.trim().as_bytes().to_vec()))
            })
            .collect()
    }
}

pub(super) fn is_password_attribute(name: &str) -> bool {
    name.eq_ignore_ascii_case("userPassword")
}

/// Split a DN into RDN strings at unescaped commas.
fn split_dn(dn: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for c in dn.chars() {
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' {
            current.push(c);
            escaped = true;
        } else if c == ',' {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    if !current.trim().is_empty() || !parts.is_empty() {
        parts.push(current);
    }
    parts
}

/// A comparable form of a DN: RDNs trimmed and lower-cased.
pub(super) fn normalize_dn(dn: &str) -> String {
    split_dn(dn)
        .iter()
        .map(|rdn| match rdn.split_once('=') {
            Some((name, value)) => format!(
                "{}={}",
                name.trim().to_ascii_lowercase(),
                value.trim().to_lowercase()
            ),
            None => rdn.trim().to_lowercase(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Whether the entry named `dn` is within `scope` of `base` (both
/// normalized).
pub(super) fn in_scope(dn: &str, base: &str, scope: SearchScope) -> bool {
    if base.is_empty() {
        return scope == SearchScope::Subtree
            || (scope == SearchScope::OneLevel && !dn.contains(','));
    }
    match scope {
        SearchScope::Base => dn == base,
        SearchScope::OneLevel => dn.split_once(',').is_some_and(|(_, parent)| parent == base),
        _ => dn == base || dn.ends_with(&format!(",{base}")),
    }
}

fn fold(value: &[u8]) -> Vec<u8> {
    match std::str::from_utf8(value) {
        Ok(text) => text.to_lowercase().into_bytes(),
        Err(_) => value.to_vec(),
    }
}

fn substring_match(
    value: &[u8],
    initial: Option<&[u8]>,
    any: &[Vec<u8>],
    final_part: Option<&[u8]>,
) -> bool {
    let value = fold(value);
    let mut rest: &[u8] = &value;
    if let Some(initial) = initial {
        let initial = fold(initial);
        let Some(after) = rest.strip_prefix(initial.as_slice()) else {
            return false;
        };
        rest = after;
    }
    for part in any {
        let part = fold(part);
        let Some(at) = rest
            .windows(part.len().max(1))
            .position(|w| w == part.as_slice())
        else {
            return false;
        };
        rest = &rest[at + part.len()..];
    }
    match final_part {
        Some(final_part) => rest.ends_with(&fold(final_part)),
        None => true,
    }
}

/// Evaluate `filter` against `entry` (case-insensitive string matching,
/// as for the common `caseIgnoreMatch` attributes).
pub(super) fn matches(entry: &DirectoryEntry, filter: &Filter) -> bool {
    let any_value = |attribute: &str, test: &dyn Fn(&[u8]) -> bool| {
        entry
            .values(attribute)
            .is_some_and(|values| values.iter().any(|v| test(v)))
    };
    match filter {
        Filter::And(items) => items.iter().all(|f| matches(entry, f)),
        Filter::Or(items) => items.iter().any(|f| matches(entry, f)),
        Filter::Not(inner) => !matches(entry, inner),
        Filter::Equality { attribute, value } | Filter::Approx { attribute, value } => {
            let wanted = fold(value);
            any_value(attribute, &|v| fold(v) == wanted)
        }
        Filter::GreaterOrEqual { attribute, value } => {
            let wanted = fold(value);
            any_value(attribute, &|v| fold(v) >= wanted)
        }
        Filter::LessOrEqual { attribute, value } => {
            let wanted = fold(value);
            any_value(attribute, &|v| fold(v) <= wanted)
        }
        Filter::Present { attribute } => entry.values(attribute).is_some(),
        Filter::Substrings {
            attribute,
            initial,
            any,
            final_part,
        } => any_value(attribute, &|v| {
            substring_match(v, initial.as_deref(), any, final_part.as_deref())
        }),
        Filter::Extensible {
            attribute,
            value,
            dn_attributes,
            ..
        } => {
            let wanted = fold(value);
            let in_entry = match attribute {
                Some(attribute) => any_value(attribute, &|v| fold(v) == wanted),
                None => entry
                    .attributes
                    .iter()
                    .filter(|(n, _)| !is_password_attribute(n))
                    .any(|(_, values)| values.iter().any(|v| fold(v) == wanted)),
            };
            let in_dn = *dn_attributes
                && entry.dn_values().iter().any(|(name, v)| {
                    attribute
                        .as_deref()
                        .is_none_or(|a| a.eq_ignore_ascii_case(name))
                        && fold(v) == wanted
                });
            in_entry || in_dn
        }
        // Filter is non_exhaustive; unknown choices never match.
        #[allow(unreachable_patterns)]
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_and_filters() -> Result<(), crate::NetError> {
        let entry = DirectoryEntry::new("uid=Alice, ou=People,dc=example,dc=org")
            .attribute("uid", ["alice"])
            .attribute("cn", ["Alice Liddell"])
            .password("pw");
        let dn = normalize_dn(entry.dn());
        assert_eq!(dn, "uid=alice,ou=people,dc=example,dc=org");
        assert!(in_scope(&dn, "dc=example,dc=org", SearchScope::Subtree));
        assert!(!in_scope(&dn, "dc=example,dc=org", SearchScope::OneLevel));
        assert!(in_scope(
            &dn,
            "ou=people,dc=example,dc=org",
            SearchScope::OneLevel
        ));
        assert!(!in_scope(&dn, "dc=org", SearchScope::Base));
        for (text, expected) in [
            ("(uid=ALICE)", true),
            ("(cn=alice*)", true),
            ("(cn=*liddell)", true),
            ("(cn=a*e*l)", true),
            ("(cn=*x*)", false),
            ("(&(uid=alice)(!(cn=bob)))", true),
            ("(|(uid=bob)(mail=*))", false),
            ("(userPassword=pw)", false),
            ("(userPassword=*)", false),
            ("(ou:dn:=people)", true),
            ("(:caseIgnoreMatch:=alice)", true),
            ("(uid>=a)", true),
            ("(uid<=a)", false),
        ] {
            assert_eq!(matches(&entry, &Filter::parse(text)?), expected, "{text}");
        }
        Ok(())
    }
}
