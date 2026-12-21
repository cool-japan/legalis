//! Mailboxes (addresses with an optional display name) and SMTP envelopes.
//!
//! Addresses are validated strictly enough that they can never break out
//! of `MAIL FROM:<...>`, `RCPT TO:<...>` or a header line: control
//! characters (CR, LF, NUL, ...), whitespace, angle brackets and the other
//! RFC 5322 specials are rejected.

use std::fmt;

use super::encoding::{display_name, has_forbidden_control};
use crate::error::NetError;

const MAX_LOCAL_PART: usize = 64;
const MAX_DOMAIN: usize = 255;
const MAX_ADDRESS: usize = 254;

fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c) || !c.is_ascii()
}

fn validate_local_part(local: &str) -> Result<(), String> {
    if local.is_empty() {
        return Err("the local part is empty".into());
    }
    if local.len() > MAX_LOCAL_PART {
        return Err(format!(
            "the local part is longer than {MAX_LOCAL_PART} bytes"
        ));
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return Err("the local part has a misplaced dot".into());
    }
    if let Some(bad) = local.chars().find(|&c| c != '.' && !is_atext(c)) {
        return Err(format!("the local part contains {bad:?}"));
    }
    Ok(())
}

pub(crate) fn validate_domain(domain: &str) -> Result<(), String> {
    if domain.is_empty() {
        return Err("the domain is empty".into());
    }
    if domain.len() > MAX_DOMAIN {
        return Err(format!("the domain is longer than {MAX_DOMAIN} bytes"));
    }
    if let Some(literal) = domain.strip_prefix('[') {
        let inner = literal
            .strip_suffix(']')
            .ok_or_else(|| "the address literal is not closed".to_string())?;
        if inner.is_empty()
            || !inner
                .chars()
                .all(|c| c.is_ascii_graphic() && !matches!(c, '[' | ']' | '\\'))
        {
            return Err("the address literal is malformed".into());
        }
        return Ok(());
    }
    for label in domain.split('.') {
        if label.is_empty() {
            return Err("the domain has an empty label".into());
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err("a domain label starts or ends with '-'".into());
        }
        if let Some(bad) = label
            .chars()
            .find(|&c| !(c.is_ascii_alphanumeric() || c == '-' || !c.is_ascii()))
        {
            return Err(format!("the domain contains {bad:?}"));
        }
        if label
            .chars()
            .any(|c| !c.is_ascii() && (c.is_control() || c.is_whitespace()))
        {
            return Err("the domain contains a control or space character".into());
        }
    }
    Ok(())
}

/// An email address with an optional display name.
///
/// ```
/// use legalis_net::smtp::Mailbox;
///
/// let mailbox = Mailbox::new("clerk@court.example")?.with_name("Court Clerk")?;
/// assert_eq!(mailbox.address(), "clerk@court.example");
/// assert_eq!(mailbox.domain(), "court.example");
/// assert_eq!(mailbox.to_string(), "Court Clerk <clerk@court.example>");
///
/// // Line breaks can never reach the SMTP conversation or a header.
/// assert!(Mailbox::new("a@example.com>\r\nRCPT TO:<b@example.com").is_err());
/// assert!(Mailbox::new("a@example.com")?.with_name("x\r\nBcc: y").is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Mailbox {
    name: Option<String>,
    address: String,
}

impl Mailbox {
    /// A mailbox for `address` (`local@domain`, or `local@[literal]`).
    /// Non-ASCII addresses (RFC 6531) are accepted; sending them requires
    /// a server that offers `SMTPUTF8`.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when the address is malformed or
    /// contains whitespace, control characters or RFC 5322 specials.
    pub fn new(address: impl Into<String>) -> Result<Self, NetError> {
        let address = address.into();
        let reject =
            |reason: String| NetError::invalid_request(format!("invalid email address: {reason}"));
        if address.len() > MAX_ADDRESS {
            return Err(reject(format!("longer than {MAX_ADDRESS} bytes")));
        }
        if has_forbidden_control(&address) || address.chars().any(char::is_whitespace) {
            return Err(reject("contains whitespace or a control character".into()));
        }
        let (local, domain) = address
            .rsplit_once('@')
            .ok_or_else(|| reject("no '@'".into()))?;
        validate_local_part(local).map_err(reject)?;
        validate_domain(domain).map_err(reject)?;
        Ok(Self {
            name: None,
            address,
        })
    }

    /// The same mailbox with display name `name` (encoded as RFC 2047
    /// encoded words when it is not ASCII).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when `name` contains a control
    /// character (CR, LF, NUL, ...).
    pub fn with_name(mut self, name: impl Into<String>) -> Result<Self, NetError> {
        let name = name.into();
        if has_forbidden_control(&name) {
            return Err(NetError::invalid_request(
                "invalid display name: contains a line break or control character",
            ));
        }
        self.name = (!name.trim().is_empty()).then_some(name);
        Ok(self)
    }

    /// The address (`local@domain`).
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The display name, if any.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The domain part of the address.
    pub fn domain(&self) -> &str {
        self.address
            .rsplit_once('@')
            .map_or("", |(_, domain)| domain)
    }

    /// Whether the address contains non-ASCII characters (and so needs the
    /// `SMTPUTF8` extension).
    pub fn is_internationalized(&self) -> bool {
        !self.address.is_ascii()
    }

    /// The header form: `addr` or `name <addr>` with the name quoted or
    /// encoded as needed.
    pub(crate) fn header_form(&self) -> String {
        match &self.name {
            None => self.address.clone(),
            Some(name) => format!("{} <{}>", display_name(name), self.address),
        }
    }
}

impl fmt::Display for Mailbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            None => f.write_str(&self.address),
            Some(name) => write!(f, "{name} <{}>", self.address),
        }
    }
}

/// The SMTP envelope: the reverse path (`MAIL FROM`) and the recipients
/// (`RCPT TO`), which need not match the message headers (Bcc recipients
/// appear only here).
///
/// ```
/// use legalis_net::smtp::{Envelope, Mailbox};
///
/// let envelope = Envelope::new(
///     Mailbox::new("sender@example.com")?,
///     vec![Mailbox::new("a@example.org")?, Mailbox::new("a@example.org")?],
/// )?;
/// assert_eq!(envelope.recipients().len(), 1, "duplicates are removed");
/// assert!(Envelope::new(Mailbox::new("s@example.com")?, vec![]).is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    from: Mailbox,
    recipients: Vec<Mailbox>,
}

impl Envelope {
    /// An envelope from `from` to `recipients` (duplicate addresses are
    /// sent once).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when there is no recipient.
    pub fn new(from: Mailbox, recipients: Vec<Mailbox>) -> Result<Self, NetError> {
        let mut unique: Vec<Mailbox> = Vec::with_capacity(recipients.len());
        for recipient in recipients {
            if !unique
                .iter()
                .any(|m| m.address.eq_ignore_ascii_case(&recipient.address))
            {
                unique.push(recipient);
            }
        }
        if unique.is_empty() {
            return Err(NetError::invalid_request("the envelope has no recipient"));
        }
        Ok(Self {
            from,
            recipients: unique,
        })
    }

    /// The reverse path.
    pub fn from(&self) -> &Mailbox {
        &self.from
    }

    /// The recipients, without duplicates.
    pub fn recipients(&self) -> &[Mailbox] {
        &self.recipients
    }

    /// Whether any address needs `SMTPUTF8`.
    pub(crate) fn is_internationalized(&self) -> bool {
        self.from.is_internationalized()
            || self.recipients.iter().any(Mailbox::is_internationalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_common_and_international_addresses() {
        for ok in [
            "a@example.com",
            "first.last+tag@sub.example.co.jp",
            "o'neil@example.com",
            "user@[192.0.2.1]",
            "用户@例子.广告",
        ] {
            assert!(Mailbox::new(ok).is_ok(), "{ok}");
        }
        assert!(Mailbox::new("用户@例子.广告").is_ok_and(|m| m.is_internationalized()));
    }

    #[test]
    fn rejects_injection_and_malformed_addresses() {
        for bad in [
            "",
            "plain",
            "@example.com",
            "a@",
            "a b@example.com",
            "a@example.com\r\nDATA",
            "a\0@example.com",
            "<a@example.com>",
            "a@example.com>",
            ".a@example.com",
            "a..b@example.com",
            "a@-example.com",
            "a@exa_mple.com",
            "a@example..com",
            "a@[unterminated",
            "a,b@example.com",
            "a\"b@example.com",
        ] {
            assert!(Mailbox::new(bad).is_err(), "{bad:?}");
        }
        let long_local = format!("{}@example.com", "a".repeat(65));
        assert!(Mailbox::new(long_local).is_err());
    }

    #[test]
    fn display_names_reject_control_characters() -> Result<(), NetError> {
        let mailbox = Mailbox::new("a@example.com")?;
        assert!(mailbox.clone().with_name("A\nB").is_err());
        assert!(mailbox.clone().with_name("A\u{7f}B").is_err());
        assert_eq!(mailbox.clone().with_name("  ")?.name(), None);
        assert_eq!(
            mailbox.with_name("Doe, John")?.header_form(),
            "\"Doe, John\" <a@example.com>"
        );
        Ok(())
    }
}
