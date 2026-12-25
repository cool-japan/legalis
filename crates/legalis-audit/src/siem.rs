//! SIEM (Security Information and Event Management) integration.
//!
//! [`SiemExporter`] formats records as syslog (RFC 5424), CEF or LEEF 2.0
//! text. [`SyslogSender`] sends them to a syslog collector (feature `net`)
//! over UDP, TCP or TLS; CEF and LEEF events travel as the message of a
//! syslog record.
//!
//! Syslog has no acknowledgement. A successful send means that the operating
//! system accepted the data: a UDP datagram can be lost without a trace,
//! and data written to a TCP or TLS connection can be lost when the
//! collector fails. Only TLS protects the records from being read and
//! changed on the way. Where every record must arrive, use a service that
//! confirms, for example [`crate::splunk`].
//!
//! The structured data element is `audit@32473`. 32473 is the enterprise
//! number reserved for examples (RFC 5612), as the project has none.

use crate::{AuditRecord, AuditResult, EventType};
use serde::{Deserialize, Serialize};

/// SIEM export format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SiemFormat {
    /// Syslog format (RFC 5424)
    Syslog,
    /// Common Event Format (CEF)
    Cef,
    /// Log Event Extended Format (LEEF)
    Leef,
}

/// Syslog severity levels (RFC 5424).
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub enum SyslogSeverity {
    Emergency = 0,
    Alert = 1,
    Critical = 2,
    Error = 3,
    Warning = 4,
    Notice = 5,
    Informational = 6,
    Debug = 7,
}

/// Syslog facility codes (RFC 5424).
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub enum SyslogFacility {
    Kernel = 0,
    User = 1,
    Mail = 2,
    Daemon = 3,
    Auth = 4,
    Syslog = 5,
    Lpr = 6,
    News = 7,
    Uucp = 8,
    Cron = 9,
    Authpriv = 10,
    Ftp = 11,
    Local0 = 16,
    Local1 = 17,
    Local2 = 18,
    Local3 = 19,
    Local4 = 20,
    Local5 = 21,
    Local6 = 22,
    Local7 = 23,
}

/// SIEM exporter configuration.
#[derive(Debug, Clone)]
pub struct SiemConfig {
    /// Export format
    pub format: SiemFormat,
    /// Application name (for syslog)
    pub app_name: String,
    /// Hostname (for syslog)
    pub hostname: String,
    /// Facility (for syslog)
    pub facility: SyslogFacility,
    /// Vendor (for CEF/LEEF)
    pub vendor: String,
    /// Product (for CEF/LEEF)
    pub product: String,
    /// Version (for CEF/LEEF)
    pub version: String,
}

impl Default for SiemConfig {
    fn default() -> Self {
        Self {
            format: SiemFormat::Syslog,
            app_name: "legalis-audit".to_string(),
            hostname: hostname::get()
                .ok()
                .and_then(|h| h.into_string().ok())
                .unwrap_or_else(|| "unknown".to_string()),
            facility: SyslogFacility::Local0,
            vendor: "Legalis".to_string(),
            product: "Legalis-Audit".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

const SD_ID: &str = "audit@32473";

/// `text` without control characters.
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// A syslog header field: printable ASCII without spaces, `-` when empty.
fn header(text: &str, max: usize) -> String {
    let clean: String = text
        .chars()
        .take(max)
        .map(|c| if c.is_ascii_graphic() { c } else { '_' })
        .collect();
    if clean.is_empty() { "-".into() } else { clean }
}

fn cef_header(text: &str) -> String {
    one_line(text).replace('\\', "\\\\").replace('|', "\\|")
}

fn cef_value(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('=', "\\=")
        .replace('\r', "\\r")
        .replace('\n', "\\n")
        .replace(char::is_control, " ")
}

/// SIEM event exporter.
pub struct SiemExporter {
    config: SiemConfig,
}

impl SiemExporter {
    /// Creates a new SIEM exporter with the given configuration.
    pub fn new(config: SiemConfig) -> Self {
        Self { config }
    }

    /// Creates a new SIEM exporter with default configuration.
    pub fn with_format(format: SiemFormat) -> Self {
        let config = SiemConfig {
            format,
            ..Default::default()
        };
        Self { config }
    }

    /// Exports an audit record to SIEM format.
    pub fn export_record(&self, record: &AuditRecord) -> AuditResult<String> {
        match self.config.format {
            SiemFormat::Syslog => self.to_syslog(record),
            SiemFormat::Cef => self.to_cef(record),
            SiemFormat::Leef => self.to_leef(record),
        }
    }

    /// Exports multiple audit records to SIEM format.
    pub fn export_records(&self, records: &[AuditRecord]) -> AuditResult<Vec<String>> {
        records.iter().map(|r| self.export_record(r)).collect()
    }

    /// Converts an audit record to Syslog format (RFC 5424).
    fn to_syslog(&self, record: &AuditRecord) -> AuditResult<String> {
        let severity = self.event_type_to_severity(&record.event_type);
        let priority = (self.config.facility as u8) * 8 + (severity as u8);
        Ok(format!(
            "<{priority}>1 {} {} {} - {} {} {}",
            record
                .timestamp
                .to_rfc3339_opts(chrono::SecondsFormat::Micros, true),
            header(&self.config.hostname, 255),
            header(&self.config.app_name, 48),
            header(&format!("{:?}", record.event_type), 32),
            self.build_structured_data(record),
            one_line(&self.build_syslog_message(record))
        ))
    }

    /// Converts an audit record to CEF format.
    fn to_cef(&self, record: &AuditRecord) -> AuditResult<String> {
        let event_name = format!("{:?}", record.event_type);
        let severity = self.event_type_to_cef_severity(&record.event_type);

        let mut extensions = Vec::new();
        extensions.push(format!("rt={}", record.timestamp.timestamp_millis()));
        extensions.push(format!("suid={}", record.id));
        extensions.push(format!(
            "cs1Label=StatuteID cs1={}",
            cef_value(&record.statute_id)
        ));
        extensions.push(format!("cs2Label=SubjectID cs2={}", record.subject_id));
        extensions.push(format!(
            "cs3Label=Actor cs3={}",
            cef_value(&self.format_actor(&record.actor))
        ));

        if let Some(ref prev_hash) = record.previous_hash {
            extensions.push(format!(
                "cs4Label=PreviousHash cs4={}",
                cef_value(prev_hash)
            ));
        }
        extensions.push(format!(
            "cs5Label=RecordHash cs5={}",
            cef_value(&record.record_hash)
        ));

        Ok(format!(
            "CEF:0|{}|{}|{}|{}|{}|{}|{}",
            cef_header(&self.config.vendor),
            cef_header(&self.config.product),
            cef_header(&self.config.version),
            record.id,
            event_name,
            severity,
            extensions.join(" ")
        ))
    }

    /// Converts an audit record to LEEF format.
    fn to_leef(&self, record: &AuditRecord) -> AuditResult<String> {
        let event_id = format!("{:?}", record.event_type);

        let mut fields = vec![
            ("devTime", record.timestamp.timestamp_millis().to_string()),
            ("cat", event_id.clone()),
            (
                "sev",
                self.event_type_to_leef_severity(&record.event_type)
                    .to_string(),
            ),
            ("usrName", self.format_actor(&record.actor)),
            ("auditId", record.id.to_string()),
            ("statuteId", record.statute_id.clone()),
            ("subjectId", record.subject_id.to_string()),
            ("recordHash", record.record_hash.clone()),
        ];
        if let Some(prev_hash) = &record.previous_hash {
            fields.push(("previousHash", prev_hash.clone()));
        }
        // LEEF has no escape for its delimiter (a tab), so it is replaced.
        let fields: Vec<String> = fields
            .into_iter()
            .map(|(name, value)| format!("{name}={}", one_line(&value)))
            .collect();
        let head = |text: &str| one_line(text).replace('|', " ");
        Ok(format!(
            "LEEF:2.0|{}|{}|{}|{event_id}|x09|{}",
            head(&self.config.vendor),
            head(&self.config.product),
            head(&self.config.version),
            fields.join("\t")
        ))
    }

    /// Builds structured data for syslog.
    fn build_structured_data(&self, record: &AuditRecord) -> String {
        let params: Vec<String> = self
            .structured_params(record)
            .iter()
            .map(|(name, value)| {
                let mut escaped = String::with_capacity(value.len());
                for c in value.chars() {
                    if matches!(c, '"' | '\\' | ']') {
                        escaped.push('\\');
                    }
                    escaped.push(if c.is_control() { ' ' } else { c });
                }
                format!("{name}=\"{escaped}\"")
            })
            .collect();
        format!("[{SD_ID} {}]", params.join(" "))
    }

    fn structured_params(&self, record: &AuditRecord) -> [(&'static str, String); 5] {
        [
            ("id", record.id.to_string()),
            ("statute", record.statute_id.clone()),
            ("subject", record.subject_id.to_string()),
            ("actor", self.format_actor(&record.actor)),
            ("hash", record.record_hash.clone()),
        ]
    }

    /// Builds the syslog message part.
    fn build_syslog_message(&self, record: &AuditRecord) -> String {
        format!(
            "Audit event {:?} for statute {} on subject {} by {}",
            record.event_type,
            record.statute_id,
            record.subject_id,
            self.format_actor(&record.actor)
        )
    }

    /// Formats actor for display.
    fn format_actor(&self, actor: &crate::Actor) -> String {
        match actor {
            crate::Actor::System { component } => format!("System:{}", component),
            crate::Actor::User { user_id, role } => format!("User:{}:{}", user_id, role),
            crate::Actor::External { system_id } => format!("External:{}", system_id),
        }
    }

    /// Maps event type to syslog severity.
    fn event_type_to_severity(&self, event_type: &EventType) -> SyslogSeverity {
        match event_type {
            EventType::AutomaticDecision => SyslogSeverity::Informational,
            EventType::DiscretionaryReview => SyslogSeverity::Notice,
            EventType::HumanOverride => SyslogSeverity::Warning,
            EventType::Appeal => SyslogSeverity::Notice,
            EventType::StatuteModified => SyslogSeverity::Warning,
            EventType::SimulationRun => SyslogSeverity::Debug,
        }
    }

    /// Maps event type to CEF severity (0-10).
    fn event_type_to_cef_severity(&self, event_type: &EventType) -> u8 {
        match event_type {
            EventType::AutomaticDecision => 3,
            EventType::DiscretionaryReview => 5,
            EventType::HumanOverride => 7,
            EventType::Appeal => 5,
            EventType::StatuteModified => 8,
            EventType::SimulationRun => 2,
        }
    }

    /// Maps event type to LEEF severity (0-10).
    fn event_type_to_leef_severity(&self, event_type: &EventType) -> u8 {
        self.event_type_to_cef_severity(event_type)
    }
}

/// Sends audit records to a syslog collector (see the module documentation
/// for what a successful send means).
pub struct SyslogSender {
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    exporter: SiemExporter,
    #[cfg_attr(not(feature = "net"), allow(dead_code))]
    destination: String,
    #[cfg(feature = "net")]
    client: std::sync::Mutex<net::Connection>,
}

impl SyslogSender {
    /// Creates a syslog sender over UDP, unencrypted.
    ///
    /// `destination` is `host:port`, `host` (port 514) or, for an IPv6
    /// address, `[address]:port`. It is checked by the first send.
    pub fn new(destination: String, config: SiemConfig) -> Self {
        Self {
            exporter: SiemExporter::new(config),
            destination,
            #[cfg(feature = "net")]
            client: std::sync::Mutex::new(net::Connection::new(net::Transport::Udp)),
        }
    }

    /// Creates a syslog sender over TCP, unencrypted (RFC 6587 octet
    /// counting; default port 514).
    pub fn tcp(destination: String, config: SiemConfig) -> Self {
        Self {
            exporter: SiemExporter::new(config),
            destination,
            #[cfg(feature = "net")]
            client: std::sync::Mutex::new(net::Connection::new(net::Transport::Tcp)),
        }
    }

    /// Creates a syslog sender over TLS (RFC 5425; default port 6514),
    /// which verifies the collector against the roots in `tls`.
    #[cfg(feature = "net")]
    pub fn tls(destination: String, config: SiemConfig, tls: legalis_net::TlsOptions) -> Self {
        Self {
            exporter: SiemExporter::new(config),
            destination,
            client: std::sync::Mutex::new(net::Connection::new(net::Transport::Tls(tls))),
        }
    }

    /// Sends an audit record, blocking the calling thread.
    ///
    /// # Errors
    ///
    /// A not-configured error for an empty destination;
    /// [`crate::AuditError::ExportError`] when the destination cannot be
    /// parsed or resolved, the connection fails or the message is too large;
    /// an unsupported error without the feature `net`.
    pub fn send(&self, record: &AuditRecord) -> AuditResult<()> {
        self.send_batch(std::slice::from_ref(record))
    }

    /// Sends multiple audit records in order and stops at the first error,
    /// which says how many were sent before.
    ///
    /// # Errors
    ///
    /// As [`SyslogSender::send`].
    pub fn send_batch(&self, records: &[AuditRecord]) -> AuditResult<()> {
        #[cfg(feature = "net")]
        {
            self.send_all(records)
        }
        #[cfg(not(feature = "net"))]
        {
            let _ = records;
            Err(crate::AuditError::unsupported(
                "sending syslog messages (build with the feature `net`)",
            ))
        }
    }
}

#[cfg(feature = "net")]
mod net;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn create_test_record() -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test-engine".to_string(),
            },
            "statute-123".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_syslog_export() {
        let exporter = SiemExporter::with_format(SiemFormat::Syslog);
        let record = create_test_record();

        let syslog = exporter.export_record(&record).unwrap();
        assert!(syslog.starts_with("<"));
        assert!(syslog.contains("legalis-audit"));
        assert!(syslog.contains(&record.id.to_string()));
    }

    #[test]
    fn test_cef_export() {
        let exporter = SiemExporter::with_format(SiemFormat::Cef);
        let record = create_test_record();

        let cef = exporter.export_record(&record).unwrap();
        assert!(cef.starts_with("CEF:0|"));
        assert!(cef.contains("Legalis"));
        assert!(cef.contains("Legalis-Audit"));
        assert!(cef.contains(&record.id.to_string()));
    }

    #[test]
    fn test_leef_export() {
        let exporter = SiemExporter::with_format(SiemFormat::Leef);
        let record = create_test_record();

        let leef = exporter.export_record(&record).unwrap();
        assert!(leef.starts_with("LEEF:2.0|"));
        assert!(leef.contains("Legalis"));
        assert!(leef.contains("Legalis-Audit"));
        assert!(leef.contains(&record.id.to_string()));
    }

    #[test]
    fn test_export_batch() {
        let exporter = SiemExporter::with_format(SiemFormat::Syslog);
        let records = vec![
            create_test_record(),
            create_test_record(),
            create_test_record(),
        ];

        let exported = exporter.export_records(&records).unwrap();
        assert_eq!(exported.len(), 3);
        assert!(exported.iter().all(|s| s.starts_with("<")));
    }

    /// A record whose fields try to break out of each format.
    fn hostile() -> AuditRecord {
        let mut record = crate::chain::tests::sample(1);
        record.statute_id = "a]b\"c\\d=e|f\tg\nCEF:0|x".into();
        record
    }

    #[test]
    fn syslog_text_follows_rfc_5424() {
        let config = SiemConfig {
            hostname: "my host".into(),
            app_name: String::new(),
            ..SiemConfig::default()
        };
        let text = SiemExporter::new(config).export_record(&hostile()).unwrap();
        // local0 (16) * 8 + informational (6).
        assert!(text.starts_with("<134>1 "), "{text}");
        let fields: Vec<&str> = text.splitn(7, ' ').collect();
        assert_eq!(&fields[2..6], ["my_host", "-", "-", "AutomaticDecision"]);
        assert!(
            text.contains(r#"statute="a\]b\"c\\d=e|f g CEF:0|x""#),
            "{text}"
        );
        assert!(!text.contains(char::is_control));
    }

    #[test]
    fn cef_and_leef_fields_cannot_be_forged() {
        let cef = SiemExporter::with_format(SiemFormat::Cef)
            .export_record(&hostile())
            .unwrap();
        assert!(!cef.contains(char::is_control));
        assert!(
            cef.contains(r#"cs1=a]b"c\\d\=e|f g\nCEF:0|x cs2Label"#),
            "{cef}"
        );
        let leef = SiemExporter::with_format(SiemFormat::Leef)
            .export_record(&hostile())
            .unwrap();
        assert!(!leef.contains('\n'));
        assert_eq!(
            leef.split('\t').count(),
            8 + usize::from(hostile().previous_hash.is_some())
        );
    }

    #[test]
    fn test_event_type_severities() {
        let exporter = SiemExporter::with_format(SiemFormat::Syslog);

        assert_eq!(
            exporter.event_type_to_severity(&EventType::AutomaticDecision) as u8,
            SyslogSeverity::Informational as u8
        );
        assert_eq!(
            exporter.event_type_to_severity(&EventType::HumanOverride) as u8,
            SyslogSeverity::Warning as u8
        );
        assert_eq!(
            exporter.event_type_to_severity(&EventType::SimulationRun) as u8,
            SyslogSeverity::Debug as u8
        );
    }
}
