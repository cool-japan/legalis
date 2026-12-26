//! LDAP / Active-Directory support: directory model, filters and group resolution.
//!
//! This module provides a model of an LDAP/AD directory:
//! [`DistinguishedName`] parsing, [`DirectoryEntry`] objects with multi-valued
//! attributes, an [RFC 4515](https://www.rfc-editor.org/rfc/rfc4515) search
//! [`LdapFilter`] parser/matcher, password [`DirectoryService::bind`]
//! authentication, scoped [`DirectoryService::search`], and **transitive group
//! resolution** (nested `memberOf`/`member`, as used by Active Directory).
//!
//! The [`DirectoryService`] trait abstracts the directory. [`LdapDirectory`]
//! implements it for an LDAP or Active Directory server, over
//! [`legalis_net::ldap`]; [`InMemoryDirectory`] implements it in memory.
//!
//! # Example
//!
//! ```
//! use legalis_diff::governance::directory::{
//!     DirectoryEntry, DirectoryService, InMemoryDirectory, LdapFilter, SearchScope,
//! };
//!
//! let mut dir = InMemoryDirectory::new();
//! dir.add_entry(
//!     DirectoryEntry::new("uid=alice,ou=people,dc=example,dc=com")
//!         .with_object_class("inetOrgPerson")
//!         .with_attr("uid", "alice")
//!         .with_attr("cn", "Alice Counsel")
//!         .with_attr("mail", "alice@example.com"),
//! );
//! dir.set_password("uid=alice,ou=people,dc=example,dc=com", "s3cret");
//!
//! assert!(dir.bind("uid=alice,ou=people,dc=example,dc=com", "s3cret").is_ok());
//! let filter = LdapFilter::parse("(uid=alice)").unwrap();
//! let hits = dir.search("dc=example,dc=com", SearchScope::Subtree, &filter).unwrap();
//! assert_eq!(hits.len(), 1);
//! ```

use crate::governance::{Principal, glob_match_ci};
use crate::runtime::block_on_scoped;
use crate::service_error::ServiceError;
use crate::{DiffError, DiffResult};
use legalis_crypto::secret::SecretBytes;
use legalis_net::ldap::{
    Filter, LdapClient, LdapConnection, LdapCredentials, LdapError, ResultCode, SearchRequest,
    escape_dn_value, escape_filter_value,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// A parsed distinguished name (a sequence of relative DN components).
///
/// Parses and writes the string form of RFC 4514, with its escapes (`\\,` and
/// `\\2C`). The components hold the values without escapes. Relative names with
/// several attributes (`cn=a+uid=b`) and values in the `#` form are refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DistinguishedName {
    /// Relative components as `(attribute, value)` pairs, most-specific first.
    pub components: Vec<(String, String)>,
}

impl DistinguishedName {
    /// Parses a DN string.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::DirectoryError`] if a component is missing an `=`.
    pub fn parse(dn: &str) -> DiffResult<Self> {
        let mut components = Vec::new();
        for part in split_unescaped(dn, ',') {
            let part = part.trim_start();
            if part.trim().is_empty() {
                continue;
            }
            let (attr, value) = part.split_once('=').ok_or_else(|| {
                DiffError::DirectoryError(format!("invalid DN component '{part}'"))
            })?;
            components.push((attr.trim().to_lowercase(), unescape_dn_value(value)?));
        }
        if components.is_empty() {
            return Err(DiffError::DirectoryError(
                "empty distinguished name".to_string(),
            ));
        }
        Ok(Self { components })
    }

    /// The normalized canonical form (attributes lowercased), used as a map key.
    pub fn normalized(&self) -> String {
        self.components
            .iter()
            .map(|(a, v)| format!("{a}={}", escape_dn_value(&v.to_lowercase())))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// The most-specific relative DN component (e.g. `uid=alice`).
    pub fn rdn(&self) -> Option<String> {
        self.components
            .first()
            .map(|(a, v)| format!("{a}={}", escape_dn_value(v)))
    }

    /// The parent DN (everything but the first component), if any.
    pub fn parent(&self) -> Option<DistinguishedName> {
        if self.components.len() <= 1 {
            None
        } else {
            Some(DistinguishedName {
                components: self.components[1..].to_vec(),
            })
        }
    }

    /// Returns `true` if `self` is `other` or a descendant of `other`.
    pub fn is_within(&self, other: &DistinguishedName) -> bool {
        if self.components.len() < other.components.len() {
            return false;
        }
        let offset = self.components.len() - other.components.len();
        self.components[offset..]
            .iter()
            .zip(&other.components)
            .all(|((a1, v1), (a2, v2))| a1 == a2 && v1.eq_ignore_ascii_case(v2))
    }
}

impl std::fmt::Display for DistinguishedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let joined = self
            .components
            .iter()
            .map(|(a, v)| format!("{a}={}", escape_dn_value(v)))
            .collect::<Vec<_>>()
            .join(",");
        f.write_str(&joined)
    }
}

/// Splits at a separator that no backslash precedes.
fn split_unescaped(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut escaped) = (0, false);
    for (at, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == separator {
            parts.push(&text[start..at]);
            start = at + c.len_utf8();
        }
    }
    parts.push(&text[start..]);
    parts
}

/// Decodes `\XX`, and `\c` for the characters in `special`, and gives the
/// number of bytes at the end that were written without an escape.
fn unescape(text: &str, special: &str) -> DiffResult<(String, usize)> {
    let malformed = || DiffError::DirectoryError(format!("invalid escape in '{text}'"));
    let mut bytes = Vec::with_capacity(text.len());
    let mut protected = 0;
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        if c != '\\' {
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let first = rest.next().ok_or_else(malformed)?;
        if special.contains(first) {
            bytes.extend_from_slice(first.encode_utf8(&mut [0; 4]).as_bytes());
        } else {
            let second = rest.next().ok_or_else(malformed)?;
            let high = first.to_digit(16).ok_or_else(malformed)?;
            let low = second.to_digit(16).ok_or_else(malformed)?;
            bytes.push(u8::try_from(high * 16 + low).map_err(|_| malformed())?);
        }
        protected = bytes.len();
    }
    let plain = bytes.len() - protected;
    Ok((String::from_utf8(bytes).map_err(|_| malformed())?, plain))
}

fn unescape_dn_value(raw: &str) -> DiffResult<String> {
    let raw = raw.trim_start();
    if raw.starts_with('#') || split_unescaped(raw, '+').len() > 1 {
        return Err(DiffError::DirectoryError(format!(
            "hexadecimal values and relative names with several attributes are not supported: '{raw}'"
        )));
    }
    let (mut value, plain) = unescape(raw, " \"#+,;<=>\\")?;
    // Only blanks that were not escaped are padding.
    let protected = value.len() - plain;
    let kept = value[protected..].trim_end().len();
    value.truncate(protected + kept);
    Ok(value)
}

/// A directory entry with multi-valued attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    /// The entry's distinguished name (canonical form preserved as given).
    pub dn: String,
    /// `objectClass` values.
    pub object_classes: Vec<String>,
    /// Attribute name -> values (multi-valued, as in LDAP).
    pub attributes: BTreeMap<String, Vec<String>>,
}

impl DirectoryEntry {
    /// Creates an entry with the given DN and no attributes.
    pub fn new(dn: impl Into<String>) -> Self {
        Self {
            dn: dn.into(),
            object_classes: Vec::new(),
            attributes: BTreeMap::new(),
        }
    }

    /// Adds an `objectClass`.
    #[must_use]
    pub fn with_object_class(mut self, class: impl Into<String>) -> Self {
        self.object_classes.push(class.into());
        self
    }

    /// Appends a single attribute value.
    #[must_use]
    pub fn with_attr(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.attributes
            .entry(name.into())
            .or_default()
            .push(value.into());
        self
    }

    /// Returns the first value of an attribute, if present (case-insensitive name).
    pub fn attr_first(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .and_then(|(_, v)| v.first())
            .map(String::as_str)
    }

    /// Returns all values of an attribute (case-insensitive name).
    pub fn attr_values(&self, name: &str) -> Vec<&str> {
        self.attributes
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// Returns `true` if the entry has the given `objectClass` (case-insensitive).
    pub fn has_object_class(&self, class: &str) -> bool {
        self.object_classes
            .iter()
            .any(|c| c.eq_ignore_ascii_case(class))
    }

    /// Builds a [`Principal`] from this entry, using the directly-listed
    /// `memberOf` values as groups (use [`InMemoryDirectory::principal_for`] for
    /// transitive groups).
    pub fn to_principal(&self) -> Principal {
        let subject = self
            .attr_first("uid")
            .or_else(|| self.attr_first("sAMAccountName"))
            .or_else(|| self.attr_first("cn"))
            .unwrap_or(&self.dn)
            .to_string();
        let display_name = self
            .attr_first("displayName")
            .or_else(|| self.attr_first("cn"))
            .unwrap_or(&subject)
            .to_string();
        let email = self
            .attr_first("mail")
            .or_else(|| self.attr_first("userPrincipalName"))
            .map(str::to_string);
        let groups = self
            .attr_values("memberOf")
            .into_iter()
            .map(str::to_string)
            .collect();
        Principal {
            subject,
            display_name,
            email,
            groups,
            attributes: BTreeMap::new(),
        }
    }
}

/// The scope of a directory search relative to the base DN.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchScope {
    /// Only the base entry itself.
    Base,
    /// Only the immediate children of the base.
    OneLevel,
    /// The base entry and its entire subtree.
    Subtree,
}

/// An RFC 4515 search filter (a useful subset).
///
/// Supports presence (`(a=*)`), equality (`(a=v)`), substring wildcards
/// (`(a=*v*)`) and the `&`/`|`/`!` boolean operators; other comparisons are
/// refused. Attribute matching is case-insensitive, mirroring common LDAP
/// `caseIgnoreMatch` rules. Values are held without escapes. [`Self::parse`]
/// reads `\\2a` as an asterisk in a value; a substring pattern cannot contain
/// one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LdapFilter {
    /// `(attr=*)` — attribute is present.
    Present(String),
    /// `(attr=value)` — exact (case-insensitive) match.
    Equality(String, String),
    /// `(attr=*foo*)` — substring/wildcard match.
    Substring(String, String),
    /// `(&(...)(...))` — all sub-filters must match.
    And(Vec<LdapFilter>),
    /// `(|(...)(...))` — at least one sub-filter must match.
    Or(Vec<LdapFilter>),
    /// `(!(...))` — sub-filter must not match.
    Not(Box<LdapFilter>),
}

impl LdapFilter {
    /// Parses a filter string such as `(&(objectClass=person)(uid=a*))`.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::DirectoryError`] if the filter is malformed.
    pub fn parse(input: &str) -> DiffResult<Self> {
        let chars: Vec<char> = input.chars().collect();
        let mut pos = 0usize;
        let filter = parse_filter(&chars, &mut pos, 0)?;
        // Allow trailing whitespace only.
        while pos < chars.len() {
            if !chars[pos].is_whitespace() {
                return Err(DiffError::DirectoryError(
                    "trailing characters after filter".to_string(),
                ));
            }
            pos += 1;
        }
        Ok(filter)
    }

    /// The first attribute name that no filter can contain, if there is one.
    fn unusable_name(&self) -> Option<&str> {
        match self {
            Self::Present(attr) | Self::Equality(attr, _) | Self::Substring(attr, _) => {
                (!is_attribute_name(attr)).then_some(attr)
            }
            Self::And(subs) | Self::Or(subs) => subs.iter().find_map(Self::unusable_name),
            Self::Not(inner) => inner.unusable_name(),
        }
    }

    fn check_names(&self) -> DiffResult<()> {
        self.unusable_name().map_or(Ok(()), |name| {
            Err(DiffError::DirectoryError(format!(
                "'{name}' is not an attribute name"
            )))
        })
    }

    /// The string form of RFC 4515, with the values escaped: `Equality` of a
    /// value that contains an asterisk looks for that asterisk.
    ///
    /// Attribute names cannot be escaped. If one of them has characters that a
    /// name cannot have, the whole filter becomes one that nothing matches.
    #[must_use]
    pub fn to_rfc4515(&self) -> String {
        if self.unusable_name().is_some() {
            return "(&(objectClass=*)(!(objectClass=*)))".to_string();
        }
        self.text()
    }

    fn text(&self) -> String {
        let all = |subs: &[Self]| subs.iter().map(Self::text).collect::<String>();
        match self {
            Self::Present(attr) => format!("({attr}=*)"),
            Self::Equality(attr, value) => format!("({attr}={})", escape_filter_value(value)),
            Self::Substring(attr, pattern) => {
                let parts: Vec<String> = pattern.split('*').map(escape_filter_value).collect();
                format!("({attr}={})", parts.join("*"))
            }
            Self::And(subs) => format!("(&{})", all(subs)),
            Self::Or(subs) => format!("(|{})", all(subs)),
            Self::Not(inner) => format!("(!{})", inner.text()),
        }
    }

    /// Returns `true` if `entry` satisfies this filter.
    pub fn matches(&self, entry: &DirectoryEntry) -> bool {
        match self {
            Self::Present(attr) => {
                if attr.eq_ignore_ascii_case("objectClass") {
                    !entry.object_classes.is_empty()
                } else {
                    !entry.attr_values(attr).is_empty()
                }
            }
            Self::Equality(attr, value) => self
                .attr_pool(entry, attr)
                .iter()
                .any(|v| v.eq_ignore_ascii_case(value)),
            Self::Substring(attr, pattern) => self
                .attr_pool(entry, attr)
                .iter()
                .any(|v| glob_match_ci(pattern, v)),
            Self::And(subs) => subs.iter().all(|f| f.matches(entry)),
            Self::Or(subs) => subs.iter().any(|f| f.matches(entry)),
            Self::Not(inner) => !inner.matches(entry),
        }
    }

    fn attr_pool(&self, entry: &DirectoryEntry, attr: &str) -> Vec<String> {
        if attr.eq_ignore_ascii_case("objectClass") {
            entry.object_classes.clone()
        } else {
            entry
                .attr_values(attr)
                .into_iter()
                .map(str::to_string)
                .collect()
        }
    }
}

/// Whether a filter can name this attribute without changing its own structure.
fn is_attribute_name(name: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.;".contains(c);
    !name.is_empty() && name.chars().all(allowed)
}

fn skip_ws(chars: &[char], pos: &mut usize) {
    while *pos < chars.len() && chars[*pos].is_whitespace() {
        *pos += 1;
    }
}

/// How deep a filter may be nested.
const MAX_FILTER_DEPTH: usize = 64;

fn parse_filter(chars: &[char], pos: &mut usize, depth: usize) -> DiffResult<LdapFilter> {
    if depth >= MAX_FILTER_DEPTH {
        return Err(DiffError::DirectoryError(format!(
            "the filter is nested deeper than {MAX_FILTER_DEPTH} levels"
        )));
    }
    skip_ws(chars, pos);
    if *pos >= chars.len() || chars[*pos] != '(' {
        return Err(DiffError::DirectoryError("expected '('".to_string()));
    }
    *pos += 1; // consume '('
    skip_ws(chars, pos);
    if *pos >= chars.len() {
        return Err(DiffError::DirectoryError(
            "unexpected end of filter".to_string(),
        ));
    }
    let filter = match chars[*pos] {
        '&' | '|' => {
            let op = chars[*pos];
            *pos += 1;
            let mut subs = Vec::new();
            loop {
                skip_ws(chars, pos);
                if *pos < chars.len() && chars[*pos] == '(' {
                    subs.push(parse_filter(chars, pos, depth + 1)?);
                } else {
                    break;
                }
            }
            if subs.is_empty() {
                return Err(DiffError::DirectoryError(
                    "boolean filter needs at least one operand".to_string(),
                ));
            }
            if op == '&' {
                LdapFilter::And(subs)
            } else {
                LdapFilter::Or(subs)
            }
        }
        '!' => {
            *pos += 1;
            let inner = parse_filter(chars, pos, depth + 1)?;
            LdapFilter::Not(Box::new(inner))
        }
        _ => parse_item(chars, pos)?,
    };
    skip_ws(chars, pos);
    if *pos >= chars.len() || chars[*pos] != ')' {
        return Err(DiffError::DirectoryError("expected ')'".to_string()));
    }
    *pos += 1; // consume ')'
    Ok(filter)
}

fn parse_item(chars: &[char], pos: &mut usize) -> DiffResult<LdapFilter> {
    let mut attr = String::new();
    while *pos < chars.len() && chars[*pos] != '=' && chars[*pos] != ')' {
        attr.push(chars[*pos]);
        *pos += 1;
    }
    let attr = attr.trim().to_string();
    if attr.is_empty() {
        return Err(DiffError::DirectoryError(
            "empty attribute in filter".to_string(),
        ));
    }
    if *pos >= chars.len() || chars[*pos] != '=' {
        return Err(DiffError::DirectoryError(format!(
            "expected '=' after attribute '{attr}'"
        )));
    }
    // `>=`, `<=`, `~=` and `:=` end up here as part of the name.
    if !is_attribute_name(&attr) {
        return Err(DiffError::DirectoryError(format!(
            "'{attr}=' is not a supported comparison or attribute name"
        )));
    }
    *pos += 1; // consume '='
    let mut value = String::new();
    while *pos < chars.len() && chars[*pos] != ')' {
        value.push(chars[*pos]);
        *pos += 1;
    }
    let value = value.trim().to_string();
    let (decoded, _) = unescape(&value, "")?;
    if value == "*" {
        Ok(LdapFilter::Present(attr))
    } else if !value.contains('*') {
        Ok(LdapFilter::Equality(attr, decoded))
    } else if decoded.matches('*').count() == value.matches('*').count() {
        Ok(LdapFilter::Substring(attr, decoded))
    } else {
        Err(DiffError::DirectoryError(
            "an escaped asterisk in a substring pattern is not supported".to_string(),
        ))
    }
}

/// Abstraction over a directory backend (bind + search + lookup).
///
/// Implemented by [`LdapDirectory`] for a server and in memory by
/// [`InMemoryDirectory`].
pub trait DirectoryService {
    /// Authenticates a DN with its password.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::AuthenticationFailed`] if the DN is unknown or the
    /// password is wrong.
    fn bind(&self, dn: &str, password: &str) -> DiffResult<()>;

    /// Returns the entry at `dn`, if present. `None` also when the directory
    /// cannot be asked; [`Self::try_lookup`] tells the difference.
    fn lookup(&self, dn: &str) -> Option<DirectoryEntry>;

    /// Returns the entry at `dn`, if present.
    ///
    /// # Errors
    ///
    /// When the directory cannot be asked. The provided implementation is for
    /// directories that always can, and calls [`Self::lookup`].
    fn try_lookup(&self, dn: &str) -> DiffResult<Option<DirectoryEntry>> {
        Ok(self.lookup(dn))
    }

    /// Searches the directory.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::DirectoryError`] if `base_dn` or the name of an
    /// attribute in the filter is malformed.
    fn search(
        &self,
        base_dn: &str,
        scope: SearchScope,
        filter: &LdapFilter,
    ) -> DiffResult<Vec<DirectoryEntry>>;
}

/// An in-memory directory.
#[derive(Debug, Clone, Default)]
pub struct InMemoryDirectory {
    entries: HashMap<String, DirectoryEntry>,
    credentials: HashMap<String, SecretBytes>,
}

impl InMemoryDirectory {
    /// Creates an empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) an entry, keyed by its normalized DN. While the
    /// directory holds an entry whose DN [`DistinguishedName::parse`] refuses,
    /// every search fails.
    pub fn add_entry(&mut self, entry: DirectoryEntry) {
        let key = DistinguishedName::parse(&entry.dn)
            .map(|d| d.normalized())
            .unwrap_or_else(|_| entry.dn.to_lowercase());
        self.entries.insert(key, entry);
    }

    /// Sets a bind password for a DN. With an empty password, nobody can bind.
    pub fn set_password(&mut self, dn: &str, password: impl Into<String>) {
        let key = DistinguishedName::parse(dn)
            .map(|d| d.normalized())
            .unwrap_or_else(|_| dn.to_lowercase());
        let password = SecretBytes::from_vec(password.into().into_bytes());
        self.credentials.insert(key, password);
    }

    /// The number of entries in the directory.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the directory has no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn key_for(dn: &str) -> String {
        DistinguishedName::parse(dn)
            .map(|d| d.normalized())
            .unwrap_or_else(|_| dn.to_lowercase())
    }

    /// Resolves the transitive set of group DNs the entry belongs to, following
    /// nested `memberOf` (and reverse `member`) links — as Active Directory does.
    pub fn effective_groups(&self, dn: &str) -> Vec<String> {
        let mut result: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        queue.push_back(Self::key_for(dn));
        let mut visited: HashSet<String> = HashSet::new();

        // Pre-index reverse membership: group -> members via `member` attribute.
        while let Some(current_key) = queue.pop_front() {
            if !visited.insert(current_key.clone()) {
                continue;
            }
            // Forward links: this entry's memberOf values.
            if let Some(entry) = self.entries.get(&current_key) {
                for group_dn in entry.attr_values("memberOf") {
                    result.insert(group_dn.to_string());
                    queue.push_back(Self::key_for(group_dn));
                }
            }
            // Reverse links: groups whose `member` lists this DN.
            for entry in self.entries.values() {
                if !entry.has_object_class("groupOfNames")
                    && !entry.has_object_class("group")
                    && entry.attr_values("member").is_empty()
                {
                    continue;
                }
                let is_member = entry
                    .attr_values("member")
                    .iter()
                    .any(|m| Self::key_for(m) == current_key);
                if is_member && result.insert(entry.dn.clone()) {
                    queue.push_back(Self::key_for(&entry.dn));
                }
            }
        }
        let mut groups: Vec<String> = result.into_iter().collect();
        groups.sort();
        groups
    }

    /// Returns `true` if `dn` is (transitively) a member of `group_dn`.
    pub fn is_member_of(&self, dn: &str, group_dn: &str) -> bool {
        let target = Self::key_for(group_dn);
        self.effective_groups(dn)
            .iter()
            .any(|g| Self::key_for(g) == target)
    }

    /// Builds a [`Principal`] for a DN, populating groups with the transitive
    /// [`effective_groups`](Self::effective_groups) closure.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::DirectoryError`] if the DN is not found.
    pub fn principal_for(&self, dn: &str) -> DiffResult<Principal> {
        let entry = self
            .entries
            .get(&Self::key_for(dn))
            .ok_or_else(|| DiffError::DirectoryError(format!("entry not found: {dn}")))?;
        let mut principal = entry.to_principal();
        principal.groups = self.effective_groups(dn);
        Ok(principal)
    }
}

impl DirectoryService for InMemoryDirectory {
    fn bind(&self, dn: &str, password: &str) -> DiffResult<()> {
        let key = Self::key_for(dn);
        if !self.entries.contains_key(&key) {
            return Err(DiffError::AuthenticationFailed(format!(
                "bind DN not found: {dn}"
            )));
        }
        match self.credentials.get(&key) {
            // `SecretBytes` compares in constant time.
            Some(stored)
                if !password.is_empty()
                    && *stored == SecretBytes::from_slice(password.as_bytes()) =>
            {
                Ok(())
            }
            _ => Err(DiffError::AuthenticationFailed(
                "invalid credentials".to_string(),
            )),
        }
    }

    fn lookup(&self, dn: &str) -> Option<DirectoryEntry> {
        self.entries.get(&Self::key_for(dn)).cloned()
    }

    fn search(
        &self,
        base_dn: &str,
        scope: SearchScope,
        filter: &LdapFilter,
    ) -> DiffResult<Vec<DirectoryEntry>> {
        filter.check_names()?;
        let base = DistinguishedName::parse(base_dn)?;
        let mut hits: Vec<DirectoryEntry> = Vec::new();
        for entry in self.entries.values() {
            let entry_dn = match DistinguishedName::parse(&entry.dn) {
                Ok(d) => d,
                // An answer without the entry would look complete.
                Err(err) => {
                    return Err(DiffError::DirectoryError(format!(
                        "the entry '{}' cannot be placed: {err}",
                        entry.dn
                    )));
                }
            };
            let in_scope = match scope {
                SearchScope::Base => entry_dn.normalized() == base.normalized(),
                SearchScope::OneLevel => entry_dn
                    .parent()
                    .map(|p| p.normalized() == base.normalized())
                    .unwrap_or(false),
                SearchScope::Subtree => entry_dn.is_within(&base),
            };
            if in_scope && filter.matches(entry) {
                hits.push(entry.clone());
            }
        }
        hits.sort_by(|a, b| a.dn.cmp(&b.dn));
        Ok(hits)
    }
}

/// An LDAP or Active Directory server.
///
/// Every call opens a connection of its own, binds, asks, and closes it. The
/// transport is that of the client: StartTLS with a verified certificate
/// unless it was built otherwise.
///
/// ```no_run
/// use legalis_diff::governance::directory::{DirectoryService, LdapDirectory, LdapFilter, SearchScope};
/// use legalis_net::ldap::{LdapClient, LdapCredentials};
///
/// # fn run(password: String) -> Result<(), Box<dyn std::error::Error>> {
/// let client = LdapClient::builder("ldap.example.org").build()?;
/// let directory = LdapDirectory::new(client)
///     .with_service_account(LdapCredentials::simple("cn=reader,dc=example,dc=org", password)?);
/// let people = directory.search(
///     "ou=people,dc=example,dc=org",
///     SearchScope::Subtree,
///     &LdapFilter::Equality("mail".into(), "alice@example.org".into()),
/// )?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct LdapDirectory {
    client: LdapClient,
    service_account: Option<LdapCredentials>,
}

impl LdapDirectory {
    /// A directory whose searches are anonymous.
    #[must_use]
    pub fn new(client: LdapClient) -> Self {
        Self {
            client,
            service_account: None,
        }
    }

    /// Searches as this account.
    #[must_use]
    pub fn with_service_account(mut self, credentials: LdapCredentials) -> Self {
        self.service_account = Some(credentials);
        self
    }

    async fn connect(
        &self,
        credentials: Option<&LdapCredentials>,
    ) -> Result<LdapConnection, ServiceError> {
        let mut connection = self.client.connect().await?;
        if let Some(credentials) = credentials {
            connection.bind(credentials).await?;
        }
        Ok(connection)
    }

    async fn find(&self, request: &SearchRequest) -> Result<Vec<DirectoryEntry>, ServiceError> {
        let mut connection = self.connect(self.service_account.as_ref()).await?;
        let found = connection.search(request).await?;
        // The answer is complete; how the connection ends does not matter.
        let _ = connection.unbind().await;
        Ok(found
            .into_entries()
            .iter()
            .map(|found| {
                let mut entry = DirectoryEntry::new(found.dn());
                for attribute in found.attributes() {
                    // Values that are not text (photos, certificates, SIDs)
                    // have no place in `DirectoryEntry`.
                    let values: Vec<String> = attribute.str_values().map(str::to_string).collect();
                    if attribute.name().eq_ignore_ascii_case("objectClass") {
                        entry.object_classes = values;
                    } else if !values.is_empty() {
                        entry
                            .attributes
                            .insert(attribute.name().to_string(), values);
                    }
                }
                entry
            })
            .collect())
    }
}

impl DirectoryService for LdapDirectory {
    fn bind(&self, dn: &str, password: &str) -> DiffResult<()> {
        // Refuses an empty password, which many servers accept.
        let credentials = LdapCredentials::simple(dn, password)
            .map_err(|err| DiffError::AuthenticationFailed(err.to_string()))?;
        match block_on_scoped(self.connect(Some(&credentials)))? {
            Ok(connection) => {
                // The password was accepted; the connection is not used.
                drop(connection);
                Ok(())
            }
            Err(ServiceError::Network(err))
                if err.as_ldap().is_some_and(LdapError::is_invalid_credentials) =>
            {
                Err(DiffError::AuthenticationFailed(
                    "invalid credentials".to_string(),
                ))
            }
            Err(err) => Err(err.into()),
        }
    }

    fn lookup(&self, dn: &str) -> Option<DirectoryEntry> {
        self.try_lookup(dn).ok().flatten()
    }

    fn try_lookup(&self, dn: &str) -> DiffResult<Option<DirectoryEntry>> {
        let request = SearchRequest::new(dn, Filter::parse("(objectClass=*)").map_err(network)?)
            .scope(legalis_net::ldap::SearchScope::Base);
        match block_on_scoped(self.find(&request))? {
            Ok(entries) => Ok(entries.into_iter().next()),
            Err(ServiceError::Network(err))
                if err.as_ldap().and_then(LdapError::result_code)
                    == Some(ResultCode::NoSuchObject) =>
            {
                Ok(None)
            }
            Err(err) => Err(err.into()),
        }
    }

    fn search(
        &self,
        base_dn: &str,
        scope: SearchScope,
        filter: &LdapFilter,
    ) -> DiffResult<Vec<DirectoryEntry>> {
        let scope = match scope {
            SearchScope::Base => legalis_net::ldap::SearchScope::Base,
            SearchScope::OneLevel => legalis_net::ldap::SearchScope::OneLevel,
            SearchScope::Subtree => legalis_net::ldap::SearchScope::Subtree,
        };
        filter.check_names()?;
        let filter = Filter::parse(&filter.to_rfc4515()).map_err(network)?;
        let request = SearchRequest::new(base_dn, filter).scope(scope);
        let mut entries = block_on_scoped(self.find(&request))??;
        entries.sort_by(|a, b| a.dn.cmp(&b.dn));
        Ok(entries)
    }
}

fn network(err: legalis_net::NetError) -> DiffError {
    ServiceError::from(err).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_net::ldap::LdapTlsMode;
    use legalis_net::test_util::ldap::{DirectoryEntry as ServerEntry, MockLdapServer};

    #[test]
    fn a_server_is_not_asked_with_a_name_that_is_none() {
        let filter = LdapFilter::Not(Box::new(LdapFilter::Equality(
            "uid=*)(objectClass".to_string(),
            "x".to_string(),
        )));
        assert!(Filter::parse(&filter.to_rfc4515()).is_ok());
        let client = LdapClient::builder("ldap.invalid").build().unwrap();
        let answer = LdapDirectory::new(client).search("dc=e", SearchScope::Subtree, &filter);
        assert!(matches!(answer, Err(DiffError::DirectoryError(_))));
    }

    #[test]
    fn a_server_is_asked_and_believed() {
        let server = MockLdapServer::builder()
            .entry(ServerEntry::new("cn=reader,dc=example,dc=com").password("service"))
            .entry(
                ServerEntry::new("uid=alice,ou=people,dc=example,dc=com")
                    .attribute("objectClass", ["inetOrgPerson"])
                    .attribute("cn", ["Alice (Counsel)"])
                    .attribute("memberOf", ["cn=editors,dc=example,dc=com"])
                    .password("s3cret"),
            )
            .start()
            .expect("server");
        let client = || {
            LdapClient::builder("127.0.0.1")
                .port(server.port())
                .tls_mode(LdapTlsMode::Plaintext)
                .allow_cleartext_bind(true)
                .build()
                .expect("client")
        };
        let directory = LdapDirectory::new(client()).with_service_account(
            LdapCredentials::simple("cn=reader,dc=example,dc=com", "service").expect("account"),
        );
        let alice = "uid=alice,ou=people,dc=example,dc=com";
        assert!(directory.bind(alice, "s3cret").is_ok());
        for wrong in ["wrong", ""] {
            assert!(matches!(
                directory.bind(alice, wrong),
                Err(DiffError::AuthenticationFailed(_))
            ));
        }
        let filter = LdapFilter::Equality("cn".into(), "alice (counsel)".into());
        let hits = directory
            .search("dc=example,dc=com", SearchScope::Subtree, &filter)
            .expect("searched");
        assert_eq!(hits.len(), 1);
        assert!(hits[0].has_object_class("inetOrgPerson"));
        assert_eq!(
            hits[0].to_principal().groups,
            ["cn=editors,dc=example,dc=com"]
        );
        assert_eq!(directory.lookup(alice).as_ref(), Some(&hits[0]));
        assert_eq!(
            directory
                .try_lookup("uid=nobody,dc=example,dc=com")
                .expect("answered"),
            None
        );

        let locked_out = LdapDirectory::new(client()).with_service_account(
            LdapCredentials::simple("cn=reader,dc=example,dc=com", "old").expect("account"),
        );
        assert!(locked_out.try_lookup(alice).is_err());
    }

    #[test]
    fn an_empty_password_never_binds_and_none_is_printed() {
        let mut dir = directory();
        let bob = "uid=bob,ou=people,dc=example,dc=com";
        dir.set_password(bob, "");
        assert!(dir.bind(bob, "").is_err());
        assert!(!format!("{dir:?}").contains("s3cret"));
    }

    #[test]
    fn escapes_keep_a_value_in_its_place() {
        let dn = DistinguishedName::parse(r"cn=Smith\2C John\, Jr\ ,dc=example").unwrap();
        assert_eq!(dn.components.len(), 2);
        assert_eq!(dn.components[0].1, "Smith, John, Jr ");
        assert_eq!(DistinguishedName::parse(&dn.to_string()).unwrap(), dn);
        // The value is no suffix of the directory.
        let trick = DistinguishedName::parse(r"cn=x\,dc=example").unwrap();
        assert!(!trick.is_within(&DistinguishedName::parse("dc=example").unwrap()));
        for refused in ["cn=a+uid=b,dc=c", "cn=#04024869", r"cn=a\zz", "cn=a\\"] {
            assert!(DistinguishedName::parse(refused).is_err(), "{refused}");
        }

        let filter = LdapFilter::parse(r"(cn=a\2a\28b\29)").unwrap();
        assert_eq!(filter, LdapFilter::Equality("cn".into(), "a*(b)".into()));
        assert_eq!(LdapFilter::parse(&filter.to_rfc4515()).unwrap(), filter);
        for refused in [
            r"(cn=a\2ab*)",
            "(age>=5)",
            "(age<=5)",
            "(cn~=x)",
            r"(cn=\z)",
        ] {
            assert!(LdapFilter::parse(refused).is_err(), "{refused}");
        }
        let deep = "(!".repeat(100_000);
        assert!(LdapFilter::parse(&deep).is_err());
    }

    fn directory() -> InMemoryDirectory {
        let mut dir = InMemoryDirectory::new();
        dir.add_entry(
            DirectoryEntry::new("cn=editors,ou=groups,dc=example,dc=com")
                .with_object_class("groupOfNames")
                .with_attr("cn", "editors")
                .with_attr("member", "uid=alice,ou=people,dc=example,dc=com"),
        );
        dir.add_entry(
            DirectoryEntry::new("cn=staff,ou=groups,dc=example,dc=com")
                .with_object_class("groupOfNames")
                .with_attr("cn", "staff")
                .with_attr("member", "cn=editors,ou=groups,dc=example,dc=com"),
        );
        dir.add_entry(
            DirectoryEntry::new("uid=alice,ou=people,dc=example,dc=com")
                .with_object_class("inetOrgPerson")
                .with_attr("uid", "alice")
                .with_attr("cn", "Alice Counsel")
                .with_attr("mail", "alice@example.com"),
        );
        dir.add_entry(
            DirectoryEntry::new("uid=bob,ou=people,dc=example,dc=com")
                .with_object_class("inetOrgPerson")
                .with_attr("uid", "bob")
                .with_attr("cn", "Bob Clerk"),
        );
        dir.set_password("uid=alice,ou=people,dc=example,dc=com", "s3cret");
        dir
    }

    #[test]
    fn test_dn_parse_and_parent() {
        let dn = DistinguishedName::parse("uid=alice,ou=people,dc=example,dc=com").unwrap();
        assert_eq!(dn.components.len(), 4);
        assert_eq!(dn.rdn().as_deref(), Some("uid=alice"));
        let parent = dn.parent().unwrap();
        assert_eq!(parent.rdn().as_deref(), Some("ou=people"));
        assert!(DistinguishedName::parse("bogus").is_err());
    }

    #[test]
    fn test_dn_is_within() {
        let child = DistinguishedName::parse("uid=alice,ou=people,dc=example,dc=com").unwrap();
        let base = DistinguishedName::parse("dc=example,dc=com").unwrap();
        let other = DistinguishedName::parse("dc=other,dc=com").unwrap();
        assert!(child.is_within(&base));
        assert!(child.is_within(&child));
        assert!(!child.is_within(&other));
    }

    #[test]
    fn test_filter_parse_and_match() {
        let dir = directory();
        let alice = dir.lookup("uid=alice,ou=people,dc=example,dc=com").unwrap();

        let eq = LdapFilter::parse("(uid=alice)").unwrap();
        assert!(eq.matches(&alice));

        let present = LdapFilter::parse("(mail=*)").unwrap();
        assert!(present.matches(&alice));
        let bob = dir.lookup("uid=bob,ou=people,dc=example,dc=com").unwrap();
        assert!(!present.matches(&bob));

        let substr = LdapFilter::parse("(cn=Alice*)").unwrap();
        assert!(substr.matches(&alice));

        let composite =
            LdapFilter::parse("(&(objectClass=inetOrgPerson)(|(uid=alice)(uid=carol)))").unwrap();
        assert!(composite.matches(&alice));

        let negation = LdapFilter::parse("(!(uid=bob))").unwrap();
        assert!(negation.matches(&alice));
        assert!(!negation.matches(&bob));
    }

    #[test]
    fn test_filter_parse_errors() {
        assert!(LdapFilter::parse("uid=alice").is_err()); // missing parens
        assert!(LdapFilter::parse("(uid)").is_err()); // missing '='
        assert!(LdapFilter::parse("(&)").is_err()); // empty boolean
        assert!(LdapFilter::parse("(=value)").is_err()); // empty attribute
    }

    #[test]
    fn test_bind_success_and_failure() {
        let dir = directory();
        assert!(
            dir.bind("uid=alice,ou=people,dc=example,dc=com", "s3cret")
                .is_ok()
        );
        assert!(matches!(
            dir.bind("uid=alice,ou=people,dc=example,dc=com", "wrong"),
            Err(DiffError::AuthenticationFailed(_))
        ));
        assert!(matches!(
            dir.bind("uid=ghost,ou=people,dc=example,dc=com", "x"),
            Err(DiffError::AuthenticationFailed(_))
        ));
    }

    #[test]
    fn test_search_scopes() {
        let dir = directory();
        let all = LdapFilter::parse("(objectClass=*)").unwrap();

        let subtree = dir
            .search("dc=example,dc=com", SearchScope::Subtree, &all)
            .unwrap();
        assert_eq!(subtree.len(), 4);

        let one_level = dir
            .search("ou=people,dc=example,dc=com", SearchScope::OneLevel, &all)
            .unwrap();
        assert_eq!(one_level.len(), 2); // alice + bob

        let base = dir
            .search(
                "uid=alice,ou=people,dc=example,dc=com",
                SearchScope::Base,
                &all,
            )
            .unwrap();
        assert_eq!(base.len(), 1);

        assert!(dir.search("bogus", SearchScope::Base, &all).is_err());
    }

    #[test]
    fn test_transitive_group_resolution() {
        let dir = directory();
        // alice -> editors (direct member) -> staff (editors is a member of staff)
        let groups = dir.effective_groups("uid=alice,ou=people,dc=example,dc=com");
        assert!(groups.iter().any(|g| g.starts_with("cn=editors")));
        assert!(groups.iter().any(|g| g.starts_with("cn=staff")));
        assert!(dir.is_member_of(
            "uid=alice,ou=people,dc=example,dc=com",
            "cn=staff,ou=groups,dc=example,dc=com"
        ));
        assert!(!dir.is_member_of(
            "uid=bob,ou=people,dc=example,dc=com",
            "cn=staff,ou=groups,dc=example,dc=com"
        ));
    }

    #[test]
    fn test_principal_for_includes_transitive_groups() {
        let dir = directory();
        let principal = dir
            .principal_for("uid=alice,ou=people,dc=example,dc=com")
            .unwrap();
        assert_eq!(principal.subject, "alice");
        assert_eq!(principal.display_name, "Alice Counsel");
        assert_eq!(principal.email.as_deref(), Some("alice@example.com"));
        assert!(principal.groups.iter().any(|g| g.starts_with("cn=staff")));
        assert!(dir.principal_for("uid=ghost,dc=example,dc=com").is_err());
    }

    #[test]
    fn test_entry_accessors_and_len() {
        let dir = directory();
        assert_eq!(dir.len(), 4);
        assert!(!dir.is_empty());
        let alice = dir.lookup("uid=alice,ou=people,dc=example,dc=com").unwrap();
        assert!(alice.has_object_class("inetOrgPerson"));
        assert!(!alice.has_object_class("computer"));
        assert_eq!(alice.attr_first("uid"), Some("alice"));
    }
}
