//! One SMTP submission session: the conversation from greeting to QUIT.

use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncWriteExt, BufReader};

use super::address::Envelope;
use super::client::{
    AuthMechanism, ClientConfig, RecipientResult, SendReport, SmtpCredentials, TlsMode,
};
use super::data::{dot_stuff, normalize_crlf};
use super::error::{SmtpError, SmtpStep};
use super::reply::{Reply, read_reply};
use crate::error::{NetError, TransportKind};
use crate::stream::{Stream, connect, deadline, start_tls, transport};

/// Content is written in blocks of this size, each with its own deadline.
const DATA_BLOCK: usize = 64 * 1024;

/// Extensions advertised in the `EHLO` reply.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub(crate) starttls: bool,
    pub(crate) auth: Vec<String>,
    pub(crate) size: Option<u64>,
    pub(crate) eight_bit_mime: bool,
    pub(crate) smtputf8: bool,
}

impl Capabilities {
    pub(crate) fn parse(reply: &Reply) -> Self {
        let mut caps = Self::default();
        // The first line is the server's greeting, not an extension.
        for line in reply.lines().iter().skip(1) {
            let mut words = line.split_whitespace();
            let Some(keyword) = words.next() else {
                continue;
            };
            let keyword = keyword.to_ascii_uppercase();
            match keyword.as_str() {
                "STARTTLS" => caps.starttls = true,
                "8BITMIME" => caps.eight_bit_mime = true,
                "SMTPUTF8" => caps.smtputf8 = true,
                "SIZE" => caps.size = Some(words.next().and_then(|n| n.parse().ok()).unwrap_or(0)),
                "AUTH" => caps.auth.extend(words.map(str::to_ascii_uppercase)),
                _ => {
                    // Obsolete form some servers still send: "AUTH=PLAIN LOGIN".
                    if let Some(first) = keyword.strip_prefix("AUTH=") {
                        caps.auth.push(first.to_string());
                        caps.auth.extend(words.map(str::to_ascii_uppercase));
                    }
                }
            }
        }
        caps.auth.dedup();
        caps
    }

    fn offers(&self, mechanism: AuthMechanism) -> bool {
        self.auth.iter().any(|m| m == mechanism.name())
    }
}

struct Session<'a> {
    reader: Option<BufReader<Stream>>,
    config: &'a ClientConfig,
    target: String,
    /// Strings scrubbed from every reply received during AUTH.
    secrets: Vec<String>,
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

impl Session<'_> {
    fn reader(&mut self) -> Result<&mut BufReader<Stream>, NetError> {
        self.reader
            .as_mut()
            .ok_or_else(|| NetError::protocol("the SMTP connection is no longer usable"))
    }

    fn is_tls(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| r.get_ref().is_tls())
    }

    async fn read(&mut self, step: SmtpStep, limit: Duration) -> Result<Reply, NetError> {
        let target = self.target.clone();
        let reader = self.reader()?;
        let reply = deadline(
            limit,
            &target,
            &step.to_string(),
            read_reply(reader, &target),
        )
        .await?;
        tracing::debug!(server = %target, step = %step, code = reply.code(), "SMTP reply");
        Ok(reply)
    }

    async fn write(
        &mut self,
        bytes: &[u8],
        step: SmtpStep,
        limit: Duration,
    ) -> Result<(), NetError> {
        let target = self.target.clone();
        let stream = self.reader()?.get_mut();
        deadline(limit, &target, &step.to_string(), async {
            stream
                .write_all(bytes)
                .await
                .map_err(|e| transport(&target, TransportKind::Io, e))?;
            stream
                .flush()
                .await
                .map_err(|e| transport(&target, TransportKind::Io, e))
        })
        .await
    }

    /// Send one command line and read its reply. The line is never logged
    /// (AUTH lines carry credentials).
    async fn command(&mut self, line: &str, step: SmtpStep) -> Result<Reply, NetError> {
        let limit = self.config.timeouts.command_timeout();
        let mut bytes = Vec::with_capacity(line.len() + 2);
        bytes.extend_from_slice(line.as_bytes());
        bytes.extend_from_slice(b"\r\n");
        self.write(&bytes, step, limit).await?;
        self.read(step, limit).await
    }

    fn rejected(command: SmtpStep, reply: Reply) -> NetError {
        SmtpError::Rejected { command, reply }.into()
    }

    async fn ehlo(&mut self, name: &str, helo_fallback: bool) -> Result<Capabilities, NetError> {
        let reply = self
            .command(&format!("EHLO {name}"), SmtpStep::Ehlo)
            .await?;
        if reply.code() == 250 {
            return Ok(Capabilities::parse(&reply));
        }
        if helo_fallback && matches!(reply.code(), 500 | 502) {
            let helo = self
                .command(&format!("HELO {name}"), SmtpStep::Helo)
                .await?;
            if helo.code() == 250 {
                return Ok(Capabilities::default());
            }
            return Err(Self::rejected(SmtpStep::Helo, helo));
        }
        Err(Self::rejected(SmtpStep::Ehlo, reply))
    }

    async fn upgrade_tls(&mut self) -> Result<(), NetError> {
        let reader = self
            .reader
            .take()
            .ok_or_else(|| NetError::protocol("the SMTP connection is no longer usable"))?;
        if !reader.buffer().is_empty() {
            return Err(NetError::protocol(
                "the SMTP server sent data after its STARTTLS reply; refusing to continue \
                 (possible command injection)",
            ));
        }
        let Stream::Plain(tcp) = reader.into_inner() else {
            return Err(NetError::protocol(
                "STARTTLS on a connection that already uses TLS",
            ));
        };
        let config = self
            .config
            .tls
            .clone()
            .ok_or_else(|| NetError::not_configured("SMTP TLS configuration"))?;
        let stream = start_tls(
            tcp,
            &self.config.server_name,
            config,
            self.config.timeouts.tls_handshake_timeout(),
            &self.target,
        )
        .await?;
        self.reader = Some(BufReader::new(stream));
        Ok(())
    }

    fn auth_failure(&self, mechanism: AuthMechanism, reply: Reply) -> NetError {
        let reply = reply.scrubbed(&self.secrets);
        if reply.is_transient() || reply.is_permanent() {
            SmtpError::AuthenticationFailed { mechanism, reply }.into()
        } else {
            NetError::protocol(format!(
                "unexpected SMTP reply {} during AUTH {mechanism}",
                reply.code()
            ))
        }
    }

    async fn authenticate(
        &mut self,
        credentials: &SmtpCredentials,
        mechanism: AuthMechanism,
    ) -> Result<(), NetError> {
        let user = credentials.username();
        let password = credentials.password();
        let plain_token = b64(format!("\0{user}\0{password}").as_bytes());
        let password_token = b64(password.as_bytes());
        self.secrets = vec![
            password.to_string(),
            plain_token.clone(),
            password_token.clone(),
        ];
        match mechanism {
            AuthMechanism::Plain => {
                let mut reply = self
                    .command(&format!("AUTH PLAIN {plain_token}"), SmtpStep::Auth)
                    .await?;
                if reply.code() == 334 {
                    // The server ignored the initial response; answer the
                    // empty challenge with it.
                    reply = self.command(&plain_token, SmtpStep::Auth).await?;
                }
                if reply.code() != 235 {
                    return Err(self.auth_failure(mechanism, reply));
                }
            }
            AuthMechanism::Login => {
                let reply = self.command("AUTH LOGIN", SmtpStep::Auth).await?;
                if reply.code() != 334 {
                    return Err(self.auth_failure(mechanism, reply));
                }
                let reply = self.command(&b64(user.as_bytes()), SmtpStep::Auth).await?;
                if reply.code() != 334 {
                    return Err(self.auth_failure(mechanism, reply));
                }
                let reply = self.command(&password_token, SmtpStep::Auth).await?;
                if reply.code() != 235 {
                    return Err(self.auth_failure(mechanism, reply));
                }
            }
        }
        Ok(())
    }

    fn client_name(&self) -> Result<String, NetError> {
        if let Some(name) = &self.config.client_name {
            return Ok(name.clone());
        }
        let local = self
            .reader
            .as_ref()
            .ok_or_else(|| NetError::protocol("the SMTP connection is no longer usable"))?
            .get_ref()
            .local_addr()
            .map_err(|e| transport(&self.target, TransportKind::Io, e))?;
        Ok(match local.ip() {
            std::net::IpAddr::V4(ip) => format!("[{ip}]"),
            std::net::IpAddr::V6(ip) => format!("[IPv6:{ip}]"),
        })
    }

    async fn conversation(
        &mut self,
        envelope: &Envelope,
        normalized: &[u8],
    ) -> Result<SendReport, NetError> {
        let config = self.config;
        let greeting = self
            .read(SmtpStep::Greeting, config.timeouts.greeting_timeout())
            .await?;
        if greeting.code() != 220 {
            return Err(Self::rejected(SmtpStep::Greeting, greeting));
        }
        let name = self.client_name()?;
        let helo_fallback = config.tls_mode == TlsMode::Plaintext && config.credentials.is_none();
        let mut caps = self.ehlo(&name, helo_fallback).await?;

        if config.tls_mode == TlsMode::StartTls && !self.is_tls() {
            if !caps.starttls {
                return Err(SmtpError::StartTlsUnavailable {
                    server: self.target.clone(),
                }
                .into());
            }
            let reply = self.command("STARTTLS", SmtpStep::StartTls).await?;
            if reply.code() != 220 {
                return Err(Self::rejected(SmtpStep::StartTls, reply));
            }
            self.upgrade_tls().await?;
            // RFC 3207 §4.2: forget everything learned before TLS.
            caps = self.ehlo(&name, false).await?;
        }
        let tls = self.is_tls();

        let mut auth_mechanism = None;
        if let Some(credentials) = &config.credentials {
            if !tls && !config.allow_auth_without_tls {
                return Err(SmtpError::AuthRequiresTls.into());
            }
            let mechanism = config
                .mechanisms
                .iter()
                .copied()
                .find(|m| caps.offers(*m))
                .ok_or_else(|| SmtpError::AuthUnavailable {
                    offered: caps.auth.clone(),
                })?;
            self.authenticate(credentials, mechanism).await?;
            auth_mechanism = Some(mechanism);
        }

        let size = u64::try_from(normalized.len()).unwrap_or(u64::MAX);
        if let Some(limit) = caps.size.filter(|limit| *limit > 0)
            && size > limit
        {
            return Err(SmtpError::MessageTooLarge { size, limit }.into());
        }
        let utf8 = envelope.is_internationalized();
        if utf8 && !caps.smtputf8 {
            return Err(SmtpError::Utf8Unsupported.into());
        }
        let eight_bit = normalized.iter().any(|b| *b >= 0x80);
        if eight_bit && !caps.eight_bit_mime {
            return Err(SmtpError::EightBitUnsupported.into());
        }

        let mut mail = format!("MAIL FROM:<{}>", envelope.from().address());
        if caps.size.is_some() {
            mail.push_str(&format!(" SIZE={size}"));
        }
        if eight_bit {
            mail.push_str(" BODY=8BITMIME");
        }
        if utf8 {
            mail.push_str(" SMTPUTF8");
        }
        let reply = self.command(&mail, SmtpStep::MailFrom).await?;
        if reply.code() != 250 {
            return Err(Self::rejected(SmtpStep::MailFrom, reply));
        }

        let mut accepted = Vec::new();
        let mut rejected = Vec::new();
        for recipient in envelope.recipients() {
            let reply = self
                .command(
                    &format!("RCPT TO:<{}>", recipient.address()),
                    SmtpStep::RcptTo,
                )
                .await?;
            if reply.code() == 421 {
                // The server is closing the session.
                return Err(Self::rejected(SmtpStep::RcptTo, reply));
            }
            let result = RecipientResult::new(recipient.address().to_string(), reply);
            if result.is_accepted() {
                accepted.push(result);
            } else {
                rejected.push(result);
            }
        }
        if accepted.is_empty() {
            // Abandon the transaction; the outcome is the rejection either way.
            let _ = self.command("RSET", SmtpStep::Rset).await;
            return Err(SmtpError::AllRecipientsRejected { results: rejected }.into());
        }

        let reply = self.command("DATA", SmtpStep::Data).await?;
        if reply.code() != 354 {
            return Err(Self::rejected(SmtpStep::Data, reply));
        }
        let wire = dot_stuff(normalized);
        for block in wire.chunks(DATA_BLOCK) {
            self.write(
                block,
                SmtpStep::DataTransfer,
                config.timeouts.data_block_timeout(),
            )
            .await?;
        }
        let reply = self
            .read(SmtpStep::DataEnd, config.timeouts.data_end_timeout())
            .await?;
        if reply.code() != 250 {
            return Err(Self::rejected(SmtpStep::DataEnd, reply));
        }
        Ok(SendReport {
            accepted,
            rejected,
            reply,
            tls,
            auth_mechanism,
            size,
        })
    }

    /// Say QUIT and close, ignoring failures: the outcome of the session
    /// is already decided.
    async fn quit(&mut self) {
        let _ = self.command("QUIT", SmtpStep::Quit).await;
        if let Some(reader) = self.reader.as_mut() {
            let _ = tokio::time::timeout(Duration::from_secs(1), reader.get_mut().shutdown()).await;
        }
    }
}

/// Run one submission.
pub(crate) async fn submit(
    config: &ClientConfig,
    envelope: &Envelope,
    content: &[u8],
) -> Result<SendReport, NetError> {
    let normalized = normalize_crlf(content)?;
    let target = config.target();
    let tcp = connect(
        &config.host,
        config.port,
        config.timeouts.connect_timeout(),
        &target,
    )
    .await?;
    let stream = match (config.tls_mode, &config.tls) {
        (TlsMode::Implicit, Some(tls)) => {
            start_tls(
                tcp,
                &config.server_name,
                tls.clone(),
                config.timeouts.tls_handshake_timeout(),
                &target,
            )
            .await?
        }
        (TlsMode::Implicit, None) => {
            return Err(NetError::not_configured("SMTP TLS configuration"));
        }
        _ => Stream::Plain(tcp),
    };
    let mut session = Session {
        reader: Some(BufReader::new(stream)),
        config,
        target,
        secrets: Vec::new(),
    };
    let result = session.conversation(envelope, &normalized).await;
    match &result {
        // After a refusal the connection is in a known state: end it
        // politely. After transport errors and timeouts it is not.
        Ok(_) | Err(NetError::Smtp(_)) => session.quit().await,
        Err(_) => {}
    }
    if let Ok(report) = &result {
        tracing::debug!(
            server = %session.target,
            accepted = report.accepted.len(),
            rejected = report.rejected.len(),
            "SMTP message accepted"
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_are_parsed_case_insensitively() -> Result<(), NetError> {
        let reply = Reply::parse_lines(&[
            "250-mail.example greets you",
            "250-starttls",
            "250-SIZE 10240000",
            "250-AUTH plain LOGIN",
            "250-AUTH=XOAUTH2",
            "250-8BITMIME",
            "250 SMTPUTF8",
        ])?;
        let caps = Capabilities::parse(&reply);
        assert!(caps.starttls && caps.eight_bit_mime && caps.smtputf8);
        assert_eq!(caps.size, Some(10_240_000));
        assert!(caps.offers(AuthMechanism::Plain));
        assert!(caps.offers(AuthMechanism::Login));
        assert!(caps.auth.contains(&"XOAUTH2".to_string()));
        Ok(())
    }

    #[test]
    fn the_greeting_line_is_not_an_extension() -> Result<(), NetError> {
        let caps = Capabilities::parse(&Reply::parse_lines(&["250 STARTTLS"])?);
        assert!(!caps.starttls);
        Ok(())
    }
}
