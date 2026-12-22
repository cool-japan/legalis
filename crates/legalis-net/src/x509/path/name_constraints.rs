//! Name constraints processing (RFC 5280 sections 4.2.1.10 and 6.1.3 (b),
//! (c), 6.1.4 (g)).
//!
//! Instead of computing intersections of subtrees, every CA's permitted
//! subtrees are kept as a separate set: a name must lie within one subtree
//! of its form in *each* set that constrains that form, which is exactly
//! the intersection semantics. Excluded subtrees accumulate.

use crate::x509::extensions::NameConstraints;
use crate::x509::general_name::GeneralName;
use crate::x509::name::Name;

/// Name forms that are processed: rfc822Name (1), dNSName (2),
/// directoryName (4), uniformResourceIdentifier (6), iPAddress (7).
const SUPPORTED_FORMS: [u32; 5] = [1, 2, 4, 6, 7];

/// Why a name failed the constraints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Violation {
    /// The name is outside the permitted subtrees or inside an excluded one.
    Violates(String),
    /// A constraint of a form that is not processed applies to a name of
    /// that form.
    Unsupported(String),
}

/// The accumulated constraints along a path.
#[derive(Debug, Clone, Default)]
pub(crate) struct ConstraintState {
    permitted_sets: Vec<Vec<GeneralName>>,
    excluded: Vec<GeneralName>,
}

impl ConstraintState {
    /// Add the constraints of a CA certificate (6.1.4 (g)).
    pub(crate) fn add(&mut self, constraints: &NameConstraints) {
        if let Some(permitted) = constraints.permitted() {
            self.permitted_sets.push(permitted.to_vec());
        }
        self.excluded.extend_from_slice(constraints.excluded());
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.permitted_sets.is_empty() && self.excluded.is_empty()
    }

    /// Check the subject name, the e-mail addresses in it, and the subject
    /// alternative names (6.1.3 (b), (c)).
    pub(crate) fn check(&self, subject: &Name, alt_names: &[GeneralName]) -> Result<(), Violation> {
        if self.is_empty() {
            return Ok(());
        }
        if !subject.is_empty() {
            self.check_name(&GeneralName::DirectoryName(subject.clone()))?;
        }
        // RFC 5280 section 4.2.1.10: e-mail addresses in the subject DN are
        // subject to rfc822Name constraints when there is no SAN e-mail.
        let san_has_email = alt_names.iter().any(|n| matches!(n, GeneralName::Email(_)));
        if !san_has_email {
            for email in subject.email_addresses() {
                self.check_name(&GeneralName::Email(email))?;
            }
        }
        for name in alt_names {
            self.check_name(name)?;
        }
        Ok(())
    }

    fn check_name(&self, name: &GeneralName) -> Result<(), Violation> {
        let form = name.form();
        let constrained = self
            .permitted_sets
            .iter()
            .flatten()
            .chain(&self.excluded)
            .any(|c| c.form() == form);
        if !constrained {
            return Ok(());
        }
        if !SUPPORTED_FORMS.contains(&form) {
            return Err(Violation::Unsupported(format!(
                "a name constraint on the form of {name} cannot be processed"
            )));
        }
        for set in &self.permitted_sets {
            let of_form: Vec<&GeneralName> = set.iter().filter(|c| c.form() == form).collect();
            if !of_form.is_empty() && !of_form.iter().any(|c| within(name, c)) {
                return Err(Violation::Violates(format!(
                    "{name} is not within the permitted subtrees"
                )));
            }
        }
        if let Some(c) = self
            .excluded
            .iter()
            .filter(|c| c.form() == form)
            .find(|c| within(name, c))
        {
            return Err(Violation::Violates(format!(
                "{name} is within the excluded subtree {c}"
            )));
        }
        Ok(())
    }
}

/// Whether `name` lies within the subtree `constraint` (same form).
fn within(name: &GeneralName, constraint: &GeneralName) -> bool {
    match (name, constraint) {
        (GeneralName::Dns(n), GeneralName::Dns(c)) => dns_within(n, c),
        (GeneralName::Email(n), GeneralName::Email(c)) => email_within(n, c),
        (GeneralName::Uri(n), GeneralName::Uri(c)) => {
            uri_host(n).is_some_and(|host| host_within(&host, c))
        }
        (GeneralName::IpAddress(n), GeneralName::IpAddress(c)) => ip_within(n, c),
        (GeneralName::DirectoryName(n), GeneralName::DirectoryName(c)) => n.within_subtree(c),
        _ => false,
    }
}

fn normalize_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// dNSName: the constraint plus zero or more labels on the left; a
/// leading-dot constraint only matches subdomains.
fn dns_within(name: &str, constraint: &str) -> bool {
    let name = normalize_host(name);
    let constraint = normalize_host(constraint);
    if constraint.is_empty() {
        return true;
    }
    if let Some(domain) = constraint.strip_prefix('.') {
        return name.ends_with(&format!(".{domain}"));
    }
    name == constraint || name.ends_with(&format!(".{constraint}"))
}

/// A host against a URI or e-mail host constraint: `host` exactly, or
/// `.domain` for any host within the domain.
fn host_within(host: &str, constraint: &str) -> bool {
    let host = normalize_host(host);
    let constraint = normalize_host(constraint);
    match constraint.strip_prefix('.') {
        Some(domain) => host.ends_with(&format!(".{domain}")),
        None => host == constraint,
    }
}

/// rfc822Name: a mailbox constraint matches exactly (host case-insensitive),
/// a host matches every mailbox on that host, `.domain` every mailbox in
/// the domain.
fn email_within(name: &str, constraint: &str) -> bool {
    let Some((local, host)) = name.rsplit_once('@') else {
        return false;
    };
    match constraint.rsplit_once('@') {
        Some((c_local, c_host)) => {
            local == c_local && normalize_host(host) == normalize_host(c_host)
        }
        None => host_within(host, constraint),
    }
}

/// The host of a URI with an authority (`scheme://[user@]host[:port]...`).
fn uri_host(uri: &str) -> Option<String> {
    let (_, rest) = uri.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host_port.starts_with('[') {
        // IP literal: never within a domain constraint.
        return None;
    }
    let host = host_port.split(':').next()?;
    (!host.is_empty()).then(|| host.to_string())
}

fn ip_within(name: &[u8], constraint: &[u8]) -> bool {
    if constraint.len() != name.len() * 2 {
        return false;
    }
    let (address, mask) = constraint.split_at(name.len());
    name.iter()
        .zip(address)
        .zip(mask)
        .all(|((n, a), m)| n & m == a & m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms() {
        assert!(dns_within("host.example.com", "example.com"));
        assert!(dns_within("example.com", "example.com"));
        assert!(!dns_within("badexample.com", "example.com"));
        assert!(!dns_within("example.com", ".example.com"));
        assert!(dns_within("Host.Example.COM.", "example.com"));
        assert!(email_within("a@mail.example.com", ".example.com"));
        assert!(email_within("a@example.com", "example.com"));
        assert!(!email_within("a@mail.example.com", "example.com"));
        assert!(email_within("a@EXAMPLE.com", "a@example.com"));
        assert!(!email_within("b@example.com", "a@example.com"));
        assert_eq!(
            uri_host("http://user@host.example:80/x").as_deref(),
            Some("host.example")
        );
        assert_eq!(uri_host("urn:isbn:1"), None);
        assert!(ip_within(&[10, 1, 2, 3], &[10, 0, 0, 0, 255, 0, 0, 0]));
        assert!(!ip_within(&[11, 1, 2, 3], &[10, 0, 0, 0, 255, 0, 0, 0]));
        assert!(!ip_within(&[10, 1, 2, 3], &[0; 32]));
    }
}
