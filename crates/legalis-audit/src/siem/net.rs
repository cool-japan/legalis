//! The network side of [`SyslogSender`].

use super::{SD_ID, SiemFormat, SyslogFacility, SyslogSender, SyslogSeverity, header, one_line};
use crate::bridge::Worker;
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::TlsOptions;
use legalis_net::syslog::{
    Facility, SdElement, Severity, SyslogClient, SyslogMessage, TLS_PORT, UDP_PORT,
};
use std::sync::PoisonError;
use std::time::SystemTime;

pub(super) enum Transport {
    Udp,
    Tcp,
    Tls(TlsOptions),
}

/// The client lives on a worker thread, whose runtime drives its
/// connection between sends; it is started by the first send.
pub(super) struct Connection {
    transport: Transport,
    worker: Option<Worker<SyslogClient>>,
}

impl Connection {
    pub(super) fn new(transport: Transport) -> Self {
        Self {
            transport,
            worker: None,
        }
    }

    fn worker(&mut self, destination: &str) -> AuditResult<&Worker<SyslogClient>> {
        let started = match self.worker.take() {
            Some(worker) => worker,
            None => {
                let default_port = match self.transport {
                    Transport::Udp | Transport::Tcp => UDP_PORT,
                    Transport::Tls(_) => TLS_PORT,
                };
                let (host, port) = parse_destination(destination, default_port)?;
                let builder = match &self.transport {
                    Transport::Udp => SyslogClient::udp(host, port),
                    Transport::Tcp => SyslogClient::tcp(host, port),
                    Transport::Tls(tls) => SyslogClient::tls(host, port, tls.clone()),
                };
                Worker::start(
                    "legalis-syslog",
                    move || async move { Ok(builder.build()?) },
                )?
            }
        };
        Ok(self.worker.insert(started))
    }
}

/// `host`, `host:port`, `[v6]`, `[v6]:port` or a bare IPv6 address.
fn parse_destination(text: &str, default_port: u16) -> AuditResult<(String, u16)> {
    let text = text.trim();
    if text.is_empty() {
        return Err(AuditError::not_configured("syslog destination"));
    }
    let invalid =
        || AuditError::ExportError(format!("syslog destination {text:?} is not host:port"));
    let (host, port) = if let Some(rest) = text.strip_prefix('[') {
        let (host, rest) = rest.split_once(']').ok_or_else(invalid)?;
        host.parse::<std::net::Ipv6Addr>().map_err(|_| invalid())?;
        match rest {
            "" => (host, None),
            _ => (host, Some(rest.strip_prefix(':').ok_or_else(invalid)?)),
        }
    } else if text.parse::<std::net::Ipv6Addr>().is_ok() {
        (text, None)
    } else {
        match text.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    let port = match port {
        Some(port) => port.parse::<u16>().map_err(|_| invalid())?,
        None => default_port,
    };
    let bad_host = host.is_empty() || host.contains(|c: char| c == '/' || c.is_whitespace());
    if bad_host || port == 0 {
        return Err(invalid());
    }
    Ok((host.to_string(), port))
}

fn facility(facility: SyslogFacility) -> Facility {
    match facility {
        SyslogFacility::Kernel => Facility::Kernel,
        SyslogFacility::User => Facility::User,
        SyslogFacility::Mail => Facility::Mail,
        SyslogFacility::Daemon => Facility::Daemon,
        SyslogFacility::Auth => Facility::Auth,
        SyslogFacility::Syslog => Facility::Syslog,
        SyslogFacility::Lpr => Facility::Lpr,
        SyslogFacility::News => Facility::News,
        SyslogFacility::Uucp => Facility::Uucp,
        SyslogFacility::Cron => Facility::Cron,
        SyslogFacility::Authpriv => Facility::AuthPriv,
        SyslogFacility::Ftp => Facility::Ftp,
        SyslogFacility::Local0 => Facility::Local0,
        SyslogFacility::Local1 => Facility::Local1,
        SyslogFacility::Local2 => Facility::Local2,
        SyslogFacility::Local3 => Facility::Local3,
        SyslogFacility::Local4 => Facility::Local4,
        SyslogFacility::Local5 => Facility::Local5,
        SyslogFacility::Local6 => Facility::Local6,
        SyslogFacility::Local7 => Facility::Local7,
    }
}

fn severity(severity: SyslogSeverity) -> Severity {
    match severity {
        SyslogSeverity::Emergency => Severity::Emergency,
        SyslogSeverity::Alert => Severity::Alert,
        SyslogSeverity::Critical => Severity::Critical,
        SyslogSeverity::Error => Severity::Error,
        SyslogSeverity::Warning => Severity::Warning,
        SyslogSeverity::Notice => Severity::Notice,
        SyslogSeverity::Informational => Severity::Info,
        SyslogSeverity::Debug => Severity::Debug,
    }
}

impl SyslogSender {
    fn message(&self, record: &AuditRecord) -> AuditResult<SyslogMessage> {
        let config = &self.exporter.config;
        let mut message = SyslogMessage::new(
            facility(config.facility),
            severity(self.exporter.event_type_to_severity(&record.event_type)),
        )
        .timestamp(SystemTime::from(record.timestamp))
        .hostname(&header(&config.hostname, 255))?
        .app_name(&header(&config.app_name, 48))?
        .msgid(&header(&format!("{:?}", record.event_type), 32))?;
        message = match config.format {
            SiemFormat::Syslog => {
                let mut element = SdElement::new(SD_ID)?;
                for (name, value) in self.exporter.structured_params(record) {
                    element = element.param(name, one_line(&value))?;
                }
                message
                    .structured_data(element)
                    .text(one_line(&self.exporter.build_syslog_message(record)))
            }
            SiemFormat::Cef | SiemFormat::Leef => {
                message.bytes(self.exporter.export_record(record)?.into_bytes())
            }
        };
        Ok(message)
    }

    pub(super) fn send_all(&self, records: &[AuditRecord]) -> AuditResult<()> {
        let messages = records
            .iter()
            .map(|r| self.message(r))
            .collect::<AuditResult<Vec<_>>>()?;
        let mut connection = self.client.lock().unwrap_or_else(PoisonError::into_inner);
        let worker = connection.worker(&self.destination)?;
        worker.call(move |client| {
            Box::pin(async move {
                for (sent, message) in messages.iter().enumerate() {
                    client.send(message).await.map_err(|e| {
                        AuditError::ExportError(format!(
                            "syslog: {e} ({sent} of {} records were sent before)",
                            messages.len()
                        ))
                    })?;
                }
                Ok(())
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{SiemConfig, SiemExporter};
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::syslog::MockSyslogCollector;
    use std::time::Duration;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const WAIT: Duration = Duration::from_secs(5);

    fn config(format: SiemFormat) -> SiemConfig {
        SiemConfig {
            format,
            hostname: "app01".into(),
            ..SiemConfig::default()
        }
    }

    fn address(collector: &MockSyslogCollector) -> String {
        format!("127.0.0.1:{}", collector.port())
    }

    #[test]
    fn the_sent_message_is_the_exported_one() -> TestResult {
        let collector = MockSyslogCollector::udp()?;
        let config = config(SiemFormat::Syslog);
        let record = sample(1);
        SyslogSender::new(address(&collector), config.clone()).send(&record)?;
        let received = collector.wait_for(1, WAIT)?[0].text();
        let exported = SiemExporter::new(config).export_record(&record)?;
        // The sender marks the text as UTF-8 with a byte order mark
        assert!(received.contains('\u{feff}'));
        // and names its process.
        let pid = format!(" {} AutomaticDecision [", std::process::id());
        let received = received
            .replace('\u{feff}', "")
            .replace(&pid, " - AutomaticDecision [");
        assert_eq!(received, exported);
        Ok(())
    }

    #[test]
    fn tcp_carries_cef_events_over_one_connection() -> TestResult {
        let collector = MockSyslogCollector::tcp()?;
        let config = config(SiemFormat::Cef);
        let sender = SyslogSender::tcp(address(&collector), config.clone());
        sender.send_batch(&[sample(1), sample(2)])?;
        sender.send(&sample(3))?;
        let received = collector.wait_for(3, WAIT)?;
        assert_eq!(collector.connections(), 1);
        for (n, frame) in received.iter().enumerate() {
            let cef = SiemExporter::new(config.clone()).export_record(&sample(n + 1))?;
            assert!(frame.text().starts_with("<134>1 "));
            assert!(
                frame.text().ends_with(&format!(" - {cef}")),
                "{}",
                frame.text()
            );
        }
        Ok(())
    }

    #[test]
    fn tls_verifies_the_collector() -> TestResult {
        let collector = MockSyslogCollector::tls()?;
        let options = collector.tls_options().ok_or("tls options")?;
        let sender = SyslogSender::tls(address(&collector), config(SiemFormat::Leef), options);
        sender.send(&sample(1))?;
        assert!(collector.wait_for(1, WAIT)?[0].tls());
        let distrusting = SyslogSender::tls(
            address(&collector),
            config(SiemFormat::Leef),
            TlsOptions::default(),
        );
        assert!(distrusting.send(&sample(1)).is_err());
        assert_eq!(collector.messages().len(), 1);
        Ok(())
    }

    #[test]
    fn an_unreachable_collector_is_an_error() -> TestResult {
        let port = std::net::TcpListener::bind("127.0.0.1:0")?
            .local_addr()?
            .port();
        let sender = SyslogSender::tcp(format!("127.0.0.1:{port}"), config(SiemFormat::Syslog));
        let err = sender.send(&sample(1)).err().ok_or("sent")?;
        assert!(err.to_string().contains("0 of 1"), "{err}");
        let empty = SyslogSender::new(String::new(), config(SiemFormat::Syslog));
        assert!(empty.send(&sample(1)).is_err_and(|e| e.is_not_configured()));
        Ok(())
    }

    #[test]
    fn destinations_are_parsed_strictly() {
        for (text, expected) in [
            ("localhost:1514", Some(("localhost", 1514))),
            ("log.example", Some(("log.example", 514))),
            ("[::1]:99", Some(("::1", 99))),
            ("[::1]", Some(("::1", 514))),
            ("::1", Some(("::1", 514))),
            ("host:", None),
            ("host:0", None),
            ("host:99999", None),
            (":514", None),
            ("[::1", None),
            ("[::1]99", None),
            ("[host]:1", None),
            ("udp://host:514", None),
            ("a b:1", None),
        ] {
            let parsed = parse_destination(text, 514).ok();
            assert_eq!(
                parsed.as_ref().map(|(h, p)| (h.as_str(), *p)),
                expected,
                "{text}"
            );
        }
    }
}
