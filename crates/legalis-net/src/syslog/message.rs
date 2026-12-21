//! RFC 5424 syslog messages: priority, header fields, structured data and
//! the message body.

use std::fmt;
use std::time::SystemTime;

use super::error::SyslogError;
use crate::civil_time::CivilTime;
use crate::error::NetError;

/// The UTF-8 byte order mark that RFC 5424 §6.4 requires in front of a
/// UTF-8 `MSG`.
pub const BOM: &str = "\u{feff}";
/// The RFC 5424 `NILVALUE`.
pub const NILVALUE: &str = "-";

/// Syslog facility (RFC 5424 §6.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Facility {
    /// 0: kernel messages.
    Kernel,
    /// 1: user-level messages.
    User,
    /// 2: mail system.
    Mail,
    /// 3: system daemons.
    Daemon,
    /// 4: security / authorization messages.
    Auth,
    /// 5: messages generated internally by syslogd.
    Syslog,
    /// 6: line printer subsystem.
    Lpr,
    /// 7: network news subsystem.
    News,
    /// 8: UUCP subsystem.
    Uucp,
    /// 9: clock daemon.
    Cron,
    /// 10: security / authorization messages (private).
    AuthPriv,
    /// 11: FTP daemon.
    Ftp,
    /// 12: NTP subsystem.
    Ntp,
    /// 13: log audit.
    Audit,
    /// 14: log alert.
    Alert,
    /// 15: clock daemon (note 2).
    Clock,
    /// 16: local use 0.
    Local0,
    /// 17: local use 1.
    Local1,
    /// 18: local use 2.
    Local2,
    /// 19: local use 3.
    Local3,
    /// 20: local use 4.
    Local4,
    /// 21: local use 5.
    Local5,
    /// 22: local use 6.
    Local6,
    /// 23: local use 7.
    Local7,
}

impl Facility {
    /// The numerical code (0 to 23).
    pub fn code(self) -> u8 {
        match self {
            Self::Kernel => 0,
            Self::User => 1,
            Self::Mail => 2,
            Self::Daemon => 3,
            Self::Auth => 4,
            Self::Syslog => 5,
            Self::Lpr => 6,
            Self::News => 7,
            Self::Uucp => 8,
            Self::Cron => 9,
            Self::AuthPriv => 10,
            Self::Ftp => 11,
            Self::Ntp => 12,
            Self::Audit => 13,
            Self::Alert => 14,
            Self::Clock => 15,
            Self::Local0 => 16,
            Self::Local1 => 17,
            Self::Local2 => 18,
            Self::Local3 => 19,
            Self::Local4 => 20,
            Self::Local5 => 21,
            Self::Local6 => 22,
            Self::Local7 => 23,
        }
    }
}

/// Syslog severity (RFC 5424 §6.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Severity {
    /// 0: system is unusable.
    Emergency,
    /// 1: action must be taken immediately.
    Alert,
    /// 2: critical conditions.
    Critical,
    /// 3: error conditions.
    Error,
    /// 4: warning conditions.
    Warning,
    /// 5: normal but significant condition.
    Notice,
    /// 6: informational messages.
    Info,
    /// 7: debug-level messages.
    Debug,
}

impl Severity {
    /// The numerical code (0 to 7).
    pub fn code(self) -> u8 {
        match self {
            Self::Emergency => 0,
            Self::Alert => 1,
            Self::Critical => 2,
            Self::Error => 3,
            Self::Warning => 4,
            Self::Notice => 5,
            Self::Info => 6,
            Self::Debug => 7,
        }
    }
}

/// Check a header field: printable US-ASCII (33..=126), at most `max`
/// characters, not empty.
pub(crate) fn header_field(
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<String, NetError> {
    let invalid =
        |reason: String| -> NetError { SyslogError::InvalidField { field, reason }.into() };
    if value.is_empty() {
        return Err(invalid(
            "must not be empty (leave it unset for NILVALUE)".into(),
        ));
    }
    if value.len() > max {
        return Err(invalid(format!("longer than {max} characters")));
    }
    if !value.bytes().all(|b| (33..=126).contains(&b)) {
        return Err(invalid(
            "only printable US-ASCII without spaces is allowed".into(),
        ));
    }
    Ok(value.to_string())
}

fn sd_name(field: &'static str, value: &str) -> Result<String, NetError> {
    let name = header_field(field, value, 32)?;
    if name.contains(['=', ']', '"']) {
        return Err(SyslogError::InvalidField {
            field,
            reason: "must not contain '=', ']' or '\"'".into(),
        }
        .into());
    }
    Ok(name)
}

/// One structured-data element: `[id name="value" ...]`.
///
/// ```
/// use legalis_net::syslog::SdElement;
///
/// let element = SdElement::new("origin")?.param("ip", "192.0.2.1")?;
/// assert_eq!(element.to_string(), "[origin ip=\"192.0.2.1\"]");
/// let escaped = SdElement::new("x@32473")?.param("v", "a]b\"c\\d")?;
/// assert_eq!(escaped.to_string(), "[x@32473 v=\"a\\]b\\\"c\\\\d\"]");
/// assert!(SdElement::new("bad id").is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SdElement {
    id: String,
    params: Vec<(String, String)>,
}

impl SdElement {
    /// An element with SD-ID `id` (an IANA name such as `origin`, or a
    /// private `name@enterprise-number`).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] when the id is empty, longer than 32
    /// characters, or contains a space, `=`, `]`, `"` or a non-ASCII or
    /// control character.
    pub fn new(id: &str) -> Result<Self, NetError> {
        Ok(Self {
            id: sd_name("SD-ID", id)?,
            params: Vec::new(),
        })
    }

    /// Add a parameter; the value may be any UTF-8 (`"`, `\` and `]` are
    /// escaped).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] when the name breaks the SD-NAME rules.
    pub fn param(mut self, name: &str, value: impl Into<String>) -> Result<Self, NetError> {
        self.params
            .push((sd_name("PARAM-NAME", name)?, value.into()));
        Ok(self)
    }

    /// The SD-ID.
    pub fn id(&self) -> &str {
        &self.id
    }
}

impl fmt::Display for SdElement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}", self.id)?;
        for (name, value) in &self.params {
            write!(f, " {name}=\"")?;
            for c in value.chars() {
                if matches!(c, '"' | '\\' | ']') {
                    f.write_str("\\")?;
                }
                write!(f, "{c}")?;
            }
            f.write_str("\"")?;
        }
        f.write_str("]")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Body {
    Text(String),
    Bytes(Vec<u8>),
}

/// One syslog message. Header fields left unset take the client's
/// defaults, or the `NILVALUE` (`-`).
///
/// ```
/// use legalis_net::syslog::{Facility, Severity, SyslogMessage};
///
/// let message = SyslogMessage::new(Facility::Local0, Severity::Info)
///     .hostname("app01.example")?
///     .app_name("legalis")?
///     .msgid("EVAL")?
///     .text("ok");
/// assert_eq!(message.priority(), 134);
/// assert!(SyslogMessage::new(Facility::User, Severity::Info).hostname("has space").is_err());
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyslogMessage {
    facility: Facility,
    severity: Severity,
    timestamp: Option<SystemTime>,
    hostname: Option<String>,
    app_name: Option<String>,
    procid: Option<String>,
    msgid: Option<String>,
    structured_data: Vec<SdElement>,
    body: Option<Body>,
}

/// Field values the client fills in when a message leaves them unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Defaults {
    pub(crate) hostname: Option<String>,
    pub(crate) app_name: Option<String>,
    pub(crate) procid: Option<String>,
}

impl SyslogMessage {
    /// A message with no body.
    pub fn new(facility: Facility, severity: Severity) -> Self {
        Self {
            facility,
            severity,
            timestamp: None,
            hostname: None,
            app_name: None,
            procid: None,
            msgid: None,
            structured_data: Vec::new(),
            body: None,
        }
    }

    /// The PRI value: facility × 8 + severity.
    pub fn priority(&self) -> u8 {
        self.facility.code() * 8 + self.severity.code()
    }

    /// The time of the event (default: the client's clock when sending).
    pub fn timestamp(mut self, time: SystemTime) -> Self {
        self.timestamp = Some(time);
        self
    }

    /// HOSTNAME (at most 255 printable ASCII characters).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn hostname(mut self, hostname: &str) -> Result<Self, NetError> {
        self.hostname = Some(header_field("HOSTNAME", hostname, 255)?);
        Ok(self)
    }

    /// APP-NAME (at most 48 printable ASCII characters).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn app_name(mut self, app_name: &str) -> Result<Self, NetError> {
        self.app_name = Some(header_field("APP-NAME", app_name, 48)?);
        Ok(self)
    }

    /// PROCID (at most 128 printable ASCII characters).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn procid(mut self, procid: &str) -> Result<Self, NetError> {
        self.procid = Some(header_field("PROCID", procid, 128)?);
        Ok(self)
    }

    /// MSGID (at most 32 printable ASCII characters).
    ///
    /// # Errors
    ///
    /// [`NetError::Syslog`] for invalid characters or length.
    pub fn msgid(mut self, msgid: &str) -> Result<Self, NetError> {
        self.msgid = Some(header_field("MSGID", msgid, 32)?);
        Ok(self)
    }

    /// Add a structured-data element.
    pub fn structured_data(mut self, element: SdElement) -> Self {
        self.structured_data.push(element);
        self
    }

    /// A UTF-8 text body; it is sent after a byte order mark, as RFC 5424
    /// §6.4 requires for UTF-8 `MSG`.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.body = Some(Body::Text(text.into()));
        self
    }

    /// A body of arbitrary octets, sent as-is without a byte order mark.
    pub fn bytes(mut self, bytes: Vec<u8>) -> Self {
        self.body = Some(Body::Bytes(bytes));
        self
    }

    /// The formatted message: `<PRI>1 TIMESTAMP HOSTNAME APP-NAME PROCID
    /// MSGID SD [MSG]`.
    pub(crate) fn format(&self, now: SystemTime, defaults: &Defaults) -> Result<Vec<u8>, NetError> {
        let timestamp =
            CivilTime::from_system_time(self.timestamp.unwrap_or(now))?.rfc3339_micros();
        let field = |own: &Option<String>, fallback: &Option<String>| {
            own.clone()
                .or_else(|| fallback.clone())
                .unwrap_or_else(|| NILVALUE.to_string())
        };
        let mut head = format!(
            "<{}>1 {timestamp} {} {} {} {} ",
            self.priority(),
            field(&self.hostname, &defaults.hostname),
            field(&self.app_name, &defaults.app_name),
            field(&self.procid, &defaults.procid),
            self.msgid.as_deref().unwrap_or(NILVALUE),
        );
        if self.structured_data.is_empty() {
            head.push_str(NILVALUE);
        } else {
            for element in &self.structured_data {
                head.push_str(&element.to_string());
            }
        }
        let mut out = head.into_bytes();
        match &self.body {
            None => {}
            Some(Body::Text(text)) => {
                out.push(b' ');
                out.extend_from_slice(BOM.as_bytes());
                out.extend_from_slice(text.as_bytes());
            }
            Some(Body::Bytes(bytes)) => {
                out.push(b' ');
                out.extend_from_slice(bytes);
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn at() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_797_930_300) + Duration::from_micros(7)
    }

    #[test]
    fn minimal_message_uses_nilvalues() -> Result<(), NetError> {
        let out = SyslogMessage::new(Facility::Kernel, Severity::Emergency)
            .format(at(), &Defaults::default())?;
        assert_eq!(out, b"<0>1 2026-12-22T09:05:00.000007Z - - - - -");
        Ok(())
    }

    #[test]
    fn priority_covers_the_whole_range() {
        assert_eq!(
            SyslogMessage::new(Facility::Local7, Severity::Debug).priority(),
            191
        );
        assert_eq!(
            SyslogMessage::new(Facility::Mail, Severity::Critical).priority(),
            18
        );
    }

    #[test]
    fn explicit_fields_win_over_defaults() -> Result<(), NetError> {
        let defaults = Defaults {
            hostname: Some("default-host".into()),
            app_name: Some("default-app".into()),
            procid: Some("1".into()),
        };
        let out = SyslogMessage::new(Facility::User, Severity::Info)
            .hostname("h")?
            .timestamp(UNIX_EPOCH)
            .text("é")
            .format(at(), &defaults)?;
        assert_eq!(
            String::from_utf8_lossy(&out),
            "<14>1 1970-01-01T00:00:00.000000Z h default-app 1 - - \u{feff}é"
        );
        Ok(())
    }

    #[test]
    fn field_validation() {
        let m = || SyslogMessage::new(Facility::User, Severity::Info);
        assert!(m().hostname(&"h".repeat(256)).is_err());
        assert!(m().app_name(&"a".repeat(49)).is_err());
        assert!(m().procid("1 2").is_err());
        assert!(m().msgid("ÄUDIT").is_err());
        assert!(m().msgid("").is_err());
        assert!(m().msgid("A\r\nB").is_err());
        assert!(SdElement::new("a=b").is_err());
        assert!(SdElement::new(&"x".repeat(33)).is_err());
        assert!(SdElement::new("ok").is_ok_and(|e| e.param("bad]", "v").is_err()));
    }
}
