//! One connection of the mock LDAP server.

use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::directory::{in_scope, is_password_attribute, matches, normalize_dn};
use super::{
    FaultAction, LdapFault, LdapRequestKind, MockLdapServerBuilder, RecordedBind, RecordedSearch,
    Shared, lock,
};
use crate::asn1::{Rules, parse_header};
use crate::ldap::SearchScope;
use crate::ldap::codec::{
    BindAuth, LdapMessage, LdapResult, NOTICE_OF_DISCONNECTION_OID, ProtocolOp, START_TLS_OID,
    SearchPdu,
};
use crate::test_util::io::{Conn, sleep_unless_shutdown};

/// Largest request the mock accepts.
const MAX_REQUEST: usize = 1024 * 1024;

pub(super) fn serve(
    tcp: TcpStream,
    script: &MockLdapServerBuilder,
    tls_config: &Arc<rustls::ServerConfig>,
    shared: &Shared,
    shutdown: &AtomicBool,
) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    if script.ldaps {
        let Ok(tls) = conn.into_tls(Arc::clone(tls_config)) else {
            return;
        };
        conn = tls;
        if conn.complete_handshake(shutdown).is_err() {
            conn.finish();
            return;
        }
    }
    let mut session = Session {
        conn,
        script,
        shared,
        shutdown,
    };
    loop {
        let frame = match session.read_frame() {
            Ok(Some(frame)) => frame,
            Ok(None) => return,
            Err(e) => {
                session.note(format!("read failed: {e}"));
                return;
            }
        };
        let message = match LdapMessage::decode(&frame) {
            Ok(message) => message,
            Err(e) => {
                session.note(format!("malformed request: {e}"));
                let _ = session.notice(2, "malformed request");
                return;
            }
        };
        match session.handle(message) {
            Ok(Next::Continue) => {}
            Ok(Next::Close) | Err(_) => {
                session.conn.finish();
                return;
            }
            Ok(Next::Reset) => {
                session.conn.reset();
                return;
            }
            Ok(Next::UpgradeTls) => {
                let Session {
                    conn,
                    script,
                    shared,
                    shutdown,
                } = session;
                let Ok(mut conn) = conn.into_tls(Arc::clone(tls_config)) else {
                    return;
                };
                if conn.complete_handshake(shutdown).is_err() {
                    conn.finish();
                    return;
                }
                shared.start_tls.fetch_add(1, Ordering::SeqCst);
                session = Session {
                    conn,
                    script,
                    shared,
                    shutdown,
                };
            }
        }
    }
}

enum Next {
    Continue,
    Close,
    Reset,
    UpgradeTls,
}

struct Session<'a> {
    conn: Conn,
    script: &'a MockLdapServerBuilder,
    shared: &'a Shared,
    shutdown: &'a AtomicBool,
}

impl Session<'_> {
    fn note(&self, message: String) {
        lock(&self.shared.errors).push(message);
    }

    fn fault(&self, kind: LdapRequestKind) -> Option<&LdapFault> {
        self.script.faults.iter().find(|f| f.kind == kind)
    }

    fn read_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut frame = Vec::new();
        let header = loop {
            match self.conn.read_byte(self.shutdown)? {
                Some(b) => frame.push(b),
                None if frame.is_empty() => return Ok(None),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "closed inside a header",
                    ));
                }
            }
            match parse_header(&frame, Rules::Ber) {
                Ok(Some(header)) => break header,
                Ok(None) => {}
                Err(reason) => return Err(io::Error::new(io::ErrorKind::InvalidData, reason)),
            }
        };
        if header.content_len > MAX_REQUEST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "request too large",
            ));
        }
        let body = self
            .conn
            .read_exact_patient(header.content_len, self.shutdown)?;
        frame.extend_from_slice(&body);
        Ok(Some(frame))
    }

    fn send(&mut self, message: &LdapMessage) -> io::Result<()> {
        self.conn.write_all(&message.encode())?;
        self.conn.flush()
    }

    fn notice(&mut self, code: u32, text: &str) -> io::Result<()> {
        self.send(&LdapMessage::new(
            0,
            ProtocolOp::ExtendedResponse {
                result: LdapResult::error(code, text),
                name: Some(NOTICE_OF_DISCONNECTION_OID.to_string()),
                value: None,
            },
        ))
    }

    /// Apply a fault that replaces the normal handling; `None` when the
    /// request should be handled normally.
    fn apply_fault(
        &mut self,
        kind: LdapRequestKind,
        id: i32,
        reply: impl Fn(LdapResult) -> ProtocolOp,
    ) -> io::Result<Option<Next>> {
        let Some(fault) = self.fault(kind).cloned() else {
            return Ok(None);
        };
        match fault.action {
            FaultAction::Result {
                code,
                message,
                referral,
            } => {
                let result = LdapResult {
                    code,
                    matched_dn: String::new(),
                    message,
                    referral,
                };
                self.send(&LdapMessage::new(id, reply(result)))?;
                Ok(Some(Next::Continue))
            }
            FaultAction::Malformed => {
                // A SEQUENCE whose length runs past the data, then junk.
                self.conn
                    .write_all(&[0x30, 0x84, 0x7f, 0xff, 0xff, 0xff, 0x02])?;
                self.conn.flush()?;
                Ok(Some(Next::Close))
            }
            FaultAction::Disconnect => Ok(Some(Next::Reset)),
            FaultAction::Notice => {
                self.notice(52, "the server is going down")?;
                Ok(Some(Next::Close))
            }
            FaultAction::Stall(delay) => {
                sleep_unless_shutdown(delay, self.shutdown);
                Ok(None)
            }
            FaultAction::SizeLimit(_)
            | FaultAction::InjectAfterStartTls
            | FaultAction::References { .. } => Ok(None),
        }
    }

    fn handle(&mut self, message: LdapMessage) -> io::Result<Next> {
        let id = message.id;
        match message.op {
            ProtocolOp::ExtendedRequest { name, .. } if name == START_TLS_OID => self.start_tls(id),
            ProtocolOp::ExtendedRequest { .. } => {
                self.send(&LdapMessage::new(
                    id,
                    ProtocolOp::ExtendedResponse {
                        result: LdapResult::error(2, "unsupported extended operation"),
                        name: None,
                        value: None,
                    },
                ))?;
                Ok(Next::Continue)
            }
            ProtocolOp::BindRequest {
                version,
                name,
                auth,
            } => self.bind(id, version, &name, &auth),
            ProtocolOp::SearchRequest(search) => self.search(id, &search),
            ProtocolOp::UnbindRequest => Ok(Next::Close),
            ProtocolOp::AbandonRequest(_) => Ok(Next::Continue),
            other => {
                self.note(format!("unsupported request {other:?}"));
                self.notice(2, "unsupported operation")?;
                Ok(Next::Close)
            }
        }
    }

    fn start_tls(&mut self, id: i32) -> io::Result<Next> {
        let reply = |result| ProtocolOp::ExtendedResponse {
            result,
            name: Some(START_TLS_OID.to_string()),
            value: None,
        };
        if let Some(next) = self.apply_fault(LdapRequestKind::StartTls, id, reply)? {
            return Ok(next);
        }
        if !self.script.start_tls || self.conn.is_tls() {
            let message = if self.conn.is_tls() {
                "TLS already established"
            } else {
                "StartTLS not supported"
            };
            let code = if self.conn.is_tls() { 1 } else { 2 };
            self.send(&LdapMessage::new(
                id,
                reply(LdapResult::error(code, message)),
            ))?;
            return Ok(Next::Continue);
        }
        let mut bytes = LdapMessage::new(id, reply(LdapResult::success())).encode();
        let inject = self
            .fault(LdapRequestKind::StartTls)
            .is_some_and(|f| f.action == FaultAction::InjectAfterStartTls);
        if inject {
            // An injected search result, sent in clear before the handshake.
            bytes.extend(
                LdapMessage::new(99, ProtocolOp::SearchResultDone(LdapResult::success())).encode(),
            );
        }
        self.conn.write_all(&bytes)?;
        self.conn.flush()?;
        Ok(Next::UpgradeTls)
    }

    fn bind(&mut self, id: i32, version: u32, name: &str, auth: &BindAuth) -> io::Result<Next> {
        let password: &[u8] = match auth {
            BindAuth::Simple(p) => p,
            BindAuth::Sasl { .. } => &[],
        };
        let mut record = RecordedBind {
            dn: name.to_string(),
            password_supplied: !password.is_empty(),
            tls: self.conn.is_tls(),
            result_code: 0,
        };
        let faulted = self.apply_fault(LdapRequestKind::Bind, id, ProtocolOp::BindResponse);
        let result = match faulted {
            Ok(Some(next)) => {
                if let Some(LdapFault {
                    action: FaultAction::Result { code, .. },
                    ..
                }) = self.fault(LdapRequestKind::Bind)
                {
                    record.result_code = *code;
                    lock(&self.shared.binds).push(record);
                }
                return Ok(next);
            }
            Ok(None) => {
                let code = self.bind_result(version, name, auth, password);
                record.result_code = code;
                lock(&self.shared.binds).push(record);
                match code {
                    0 => LdapResult::success(),
                    7 => LdapResult::error(code, "only simple binds are supported"),
                    13 => LdapResult::error(code, "TLS required for binds"),
                    2 => LdapResult::error(code, "LDAPv3 only"),
                    _ => LdapResult::error(code, "invalid credentials"),
                }
            }
            Err(e) => return Err(e),
        };
        self.send(&LdapMessage::new(id, ProtocolOp::BindResponse(result)))?;
        Ok(Next::Continue)
    }

    fn bind_result(&self, version: u32, name: &str, auth: &BindAuth, password: &[u8]) -> u32 {
        if version != 3 {
            return 2;
        }
        if matches!(auth, BindAuth::Sasl { .. }) {
            return 7;
        }
        if self.script.require_tls_for_bind && !self.conn.is_tls() {
            return 13;
        }
        if password.is_empty() {
            // Anonymous (empty DN) or unauthenticated (RFC 4513 5.1.2)
            // bind: permissive servers answer success.
            return 0;
        }
        let wanted = normalize_dn(name);
        let found = self
            .script
            .entries
            .iter()
            .find(|e| normalize_dn(e.dn()) == wanted);
        match found {
            Some(entry) if entry.password_matches(password) => 0,
            _ => 49,
        }
    }

    fn search(&mut self, id: i32, search: &SearchPdu) -> io::Result<Next> {
        lock(&self.shared.searches).push(RecordedSearch {
            base: search.base.clone(),
            filter: search.filter.to_string(),
            size_limit: search.size_limit,
            attributes: search.attributes.clone(),
            tls: self.conn.is_tls(),
        });
        if let Some(next) =
            self.apply_fault(LdapRequestKind::Search, id, ProtocolOp::SearchResultDone)?
        {
            return Ok(next);
        }
        let Some(scope) = SearchScope::from_code(search.scope) else {
            self.send(&LdapMessage::new(
                id,
                ProtocolOp::SearchResultDone(LdapResult::error(2, "invalid scope")),
            ))?;
            return Ok(Next::Continue);
        };
        let base = normalize_dn(&search.base);
        let base_exists = base.is_empty()
            || self
                .script
                .entries
                .iter()
                .any(|e| normalize_dn(e.dn()) == base)
            || self
                .script
                .entries
                .iter()
                .any(|e| normalize_dn(e.dn()).ends_with(&format!(",{base}")));
        if !base_exists {
            self.send(&LdapMessage::new(
                id,
                ProtocolOp::SearchResultDone(LdapResult::error(32, "no such object")),
            ))?;
            return Ok(Next::Continue);
        }
        let mut limit = usize::try_from(search.size_limit)
            .ok()
            .filter(|l| *l > 0)
            .unwrap_or(usize::MAX);
        if let Some(LdapFault {
            action: FaultAction::SizeLimit(cap),
            ..
        }) = self.fault(LdapRequestKind::Search)
        {
            limit = limit.min(*cap);
        }
        let found: Vec<_> = self
            .script
            .entries
            .iter()
            .filter(|e| in_scope(&normalize_dn(e.dn()), &base, scope))
            .filter(|e| matches(e, &search.filter))
            .collect();
        if let Some(LdapFault {
            action: FaultAction::References { count, uri_bytes },
            ..
        }) = self.fault(LdapRequestKind::Search)
        {
            let (count, uri_bytes) = (*count, *uri_bytes);
            let prefix = "ldap://elsewhere.example/";
            let uri = format!(
                "{prefix}{}",
                "x".repeat(uri_bytes.saturating_sub(prefix.len()))
            );
            for _ in 0..count {
                if self
                    .send(&LdapMessage::new(
                        id,
                        ProtocolOp::SearchResultReference(vec![uri.clone()]),
                    ))
                    .is_err()
                {
                    // The client gave up on the flood and closed.
                    return Ok(Next::Close);
                }
            }
        }
        let selection = &search.attributes;
        let all = selection.is_empty() || selection.iter().any(|a| a == "*");
        for entry in found.iter().take(limit) {
            let attributes = entry
                .attributes()
                .iter()
                .filter(|(name, _)| !is_password_attribute(name))
                .filter(|(name, _)| {
                    all || selection
                        .iter()
                        .any(|s| s != "1.1" && s.eq_ignore_ascii_case(name))
                })
                .map(|(name, values)| {
                    let values = if search.types_only {
                        Vec::new()
                    } else {
                        values.clone()
                    };
                    (name.clone(), values)
                })
                .collect();
            self.send(&LdapMessage::new(
                id,
                ProtocolOp::SearchResultEntry {
                    dn: entry.dn().to_string(),
                    attributes,
                },
            ))?;
        }
        let result = if found.len() > limit {
            LdapResult::error(4, "size limit exceeded")
        } else {
            LdapResult::success()
        };
        self.send(&LdapMessage::new(id, ProtocolOp::SearchResultDone(result)))?;
        Ok(Next::Continue)
    }
}
