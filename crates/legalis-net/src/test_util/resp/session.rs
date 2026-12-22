//! One client connection of the mock Redis server: request parsing,
//! authentication (`AUTH`, `HELLO`), protocol switching, pub/sub mode and
//! injected faults.

use std::collections::BTreeSet;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use super::reply::Reply;
use super::{Fault, FaultAction, Shared, Subscription, lock};
use crate::test_util::duplex::{Duplex, Pump};
use crate::test_util::io::Conn;

/// Longest inline command or frame header line accepted.
const MAX_LINE: usize = 64 * 1024;
/// Largest bulk string accepted (Redis's default `proto-max-bulk-len` is
/// 512 MiB; the mock keeps it smaller).
const MAX_BULK: usize = 64 * 1024 * 1024;
/// Most arguments in one command.
const MAX_ARGS: usize = 1024 * 1024;

fn parse_len(line: &[u8]) -> Option<i64> {
    std::str::from_utf8(line).ok()?.parse().ok()
}

fn line_at(data: &[u8], from: usize) -> Result<Option<(&[u8], usize)>, String> {
    let rest = data.get(from..).unwrap_or_default();
    match rest.iter().position(|&b| b == b'\n') {
        Some(at) => {
            let line = &rest[..at];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            Ok(Some((line, from + at + 1)))
        }
        None if rest.len() > MAX_LINE => Err("too big inline request".into()),
        None => Ok(None),
    }
}

/// A parsed command: its arguments and the bytes it used.
pub(super) type Parsed = (Vec<Vec<u8>>, usize);

/// Parse one command (a RESP array of bulk strings, or an inline command)
/// from the start of `data`: the arguments and the bytes used, `Ok(None)`
/// if incomplete, `Err` for a protocol error.
pub(super) fn parse_command(data: &[u8]) -> Result<Option<Parsed>, String> {
    let mut at = 0;
    loop {
        let Some((line, next)) = line_at(data, at)? else {
            return Ok(None);
        };
        let Some(count) = line.strip_prefix(b"*") else {
            let args: Vec<Vec<u8>> = line
                .split(|b| b.is_ascii_whitespace())
                .filter(|a| !a.is_empty())
                .map(<[u8]>::to_vec)
                .collect();
            at = next;
            if args.is_empty() {
                continue;
            }
            return Ok(Some((args, at)));
        };
        let count = parse_len(count)
            .filter(|n| *n <= i64::try_from(MAX_ARGS).unwrap_or(i64::MAX))
            .ok_or_else(|| "invalid multibulk length".to_string())?;
        at = next;
        if count <= 0 {
            continue;
        }
        let mut args = Vec::with_capacity(usize::try_from(count).unwrap_or(0).min(64));
        for _ in 0..count {
            let Some((header, next)) = line_at(data, at)? else {
                return Ok(None);
            };
            let Some(len) = header.strip_prefix(b"$") else {
                let got = header.first().map_or(' ', |b| char::from(*b));
                return Err(format!("expected '$', got '{got}'"));
            };
            let len = parse_len(len)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n <= MAX_BULK)
                .ok_or_else(|| "invalid bulk length".to_string())?;
            let end = next + len + 2;
            let Some(body) = data.get(next..end) else {
                return Ok(None);
            };
            if !body.ends_with(b"\r\n") {
                return Err("bulk string not terminated by CRLF".into());
            }
            args.push(body[..len].to_vec());
            at = end;
        }
        return Ok(Some((args, at)));
    }
}

enum Next {
    Continue,
    Close,
    /// Close without replying (an injected fault).
    Drop,
}

struct Session<'a> {
    shared: &'a Shared,
    id: u64,
    db: usize,
    user: Option<String>,
    protocol: u8,
    channels: BTreeSet<Vec<u8>>,
    patterns: BTreeSet<Vec<u8>>,
    outbox: mpsc::Sender<Vec<u8>>,
}

fn upper(arg: &[u8]) -> String {
    String::from_utf8_lossy(arg).to_ascii_uppercase()
}

impl Session<'_> {
    fn record(&self, args: &[Vec<u8>]) {
        let name = args.first().map(|a| upper(a)).unwrap_or_default();
        let mut hide = vec![false; args.len()];
        if name == "AUTH" {
            hide.iter_mut().skip(1).for_each(|h| *h = true);
        }
        if name == "HELLO" {
            for (i, arg) in args.iter().enumerate().skip(2) {
                if upper(arg) == "AUTH" {
                    for j in [i + 1, i + 2] {
                        if let Some(h) = hide.get_mut(j) {
                            *h = true;
                        }
                    }
                }
            }
        }
        let shown: Vec<String> = args
            .iter()
            .zip(hide)
            .map(|(a, hidden)| {
                if hidden {
                    crate::redact::REDACTED.to_string()
                } else {
                    String::from_utf8_lossy(a).into_owned()
                }
            })
            .collect();
        lock(&self.shared.commands).push(shown);
    }

    fn subscribed(&self) -> bool {
        !self.channels.is_empty() || !self.patterns.is_empty()
    }

    fn total(&self) -> i64 {
        i64::try_from(self.channels.len() + self.patterns.len()).unwrap_or(i64::MAX)
    }

    fn sync_registry(&self) {
        let mut subscribers = lock(&self.shared.subscribers);
        if self.subscribed() {
            subscribers.insert(
                self.id,
                Subscription {
                    sender: self.outbox.clone(),
                    protocol: self.protocol,
                    channels: self.channels.clone(),
                    patterns: self.patterns.clone(),
                },
            );
        } else {
            subscribers.remove(&self.id);
        }
    }

    fn confirmation(&self, kind: &str, name: Option<&[u8]>) -> Reply {
        let items = vec![
            Reply::bulk(kind),
            name.map_or(Reply::Bulk(None), Reply::bulk),
            Reply::Int(self.total()),
        ];
        if self.protocol >= 3 {
            Reply::Push(items)
        } else {
            Reply::Array(items)
        }
    }

    /// Handle one command; the replies to send (several for multi-channel
    /// subscription commands).
    fn handle(&mut self, args: &[Vec<u8>]) -> (Vec<Reply>, Next) {
        self.record(args);
        let command = args.first().map(|a| upper(a)).unwrap_or_default();
        let rest = args.get(1..).unwrap_or_default();
        match command.as_str() {
            "QUIT" => return (vec![Reply::ok()], Next::Close),
            "AUTH" => return (vec![self.auth(rest)], Next::Continue),
            "HELLO" => return (vec![self.hello(rest)], Next::Continue),
            _ => {}
        }
        if self.user.is_none() {
            return (
                vec![Reply::error("NOAUTH Authentication required.")],
                Next::Continue,
            );
        }
        if let Some(action) = self.shared.take_fault(&command) {
            match action {
                FaultAction::DropReply => {
                    // Execute, then lose the reply.
                    let _ = self.execute(&command, args, rest);
                    return (Vec::new(), Next::Drop);
                }
                FaultAction::Stall(by) => std::thread::sleep(by),
            }
        }
        (self.execute(&command, args, rest), Next::Continue)
    }

    fn execute(&mut self, command: &str, args: &[Vec<u8>], rest: &[Vec<u8>]) -> Vec<Reply> {
        let pubsub_commands = [
            "SUBSCRIBE",
            "PSUBSCRIBE",
            "UNSUBSCRIBE",
            "PUNSUBSCRIBE",
            "PING",
            "QUIT",
            "RESET",
        ];
        if self.subscribed() && self.protocol < 3 && !pubsub_commands.contains(&command) {
            return vec![Reply::error(format!(
                "ERR Can't execute '{}': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / \
                 RESET are allowed in this context",
                command.to_ascii_lowercase()
            ))];
        }
        match command {
            "PING" if self.subscribed() && self.protocol < 3 => {
                let payload = rest.first().cloned().unwrap_or_default();
                vec![Reply::Array(vec![
                    Reply::bulk("pong"),
                    Reply::bulk(payload),
                ])]
            }
            "SUBSCRIBE" | "PSUBSCRIBE" if !rest.is_empty() => {
                let pattern = command == "PSUBSCRIBE";
                let mut replies = Vec::new();
                for name in rest {
                    if pattern {
                        self.patterns.insert(name.clone());
                    } else {
                        self.channels.insert(name.clone());
                    }
                    replies.push(self.confirmation(&command.to_ascii_lowercase(), Some(name)));
                }
                self.sync_registry();
                replies
            }
            "UNSUBSCRIBE" | "PUNSUBSCRIBE" => {
                let pattern = command == "PUNSUBSCRIBE";
                let names: Vec<Vec<u8>> = if rest.is_empty() {
                    if pattern {
                        self.patterns.iter().cloned().collect()
                    } else {
                        self.channels.iter().cloned().collect()
                    }
                } else {
                    rest.to_vec()
                };
                let kind = command.to_ascii_lowercase();
                let mut replies = Vec::new();
                for name in &names {
                    if pattern {
                        self.patterns.remove(name);
                    } else {
                        self.channels.remove(name);
                    }
                    replies.push(self.confirmation(&kind, Some(name)));
                }
                if replies.is_empty() {
                    replies.push(self.confirmation(&kind, None));
                }
                self.sync_registry();
                replies
            }
            "PUBLISH" => match rest {
                [channel, message] => vec![Reply::Int(self.shared.publish(channel, message))],
                _ => vec![Reply::wrong_arity(command)],
            },
            "SELECT" => vec![match rest {
                [index] => {
                    let databases = lock(&self.shared.keyspace).databases();
                    match parse_len(index).and_then(|n| usize::try_from(n).ok()) {
                        Some(n) if n < databases => {
                            self.db = n;
                            Reply::ok()
                        }
                        Some(_) => Reply::error("ERR DB index is out of range"),
                        None => Reply::not_integer(),
                    }
                }
                _ => Reply::wrong_arity("select"),
            }],
            "CLIENT" => vec![match rest.first().map(|s| upper(s)) {
                Some(sub) if sub == "SETINFO" && rest.len() == 3 => Reply::ok(),
                Some(sub) if sub == "SETNAME" && rest.len() == 2 => {
                    *lock(&self.shared.client_names).entry(self.id).or_default() =
                        String::from_utf8_lossy(&rest[1]).into_owned();
                    Reply::ok()
                }
                Some(sub) if sub == "ID" => Reply::Int(i64::try_from(self.id).unwrap_or(i64::MAX)),
                Some(sub) => Reply::error(format!(
                    "ERR unknown subcommand '{}'. Try CLIENT HELP.",
                    sub.to_ascii_lowercase()
                )),
                None => Reply::wrong_arity("client"),
            }],
            _ => vec![lock(&self.shared.keyspace).execute(self.db, args)],
        }
    }

    fn check_credentials(&self, user: &[u8], password: &[u8]) -> Result<String, Reply> {
        let wrong =
            || Reply::error("WRONGPASS invalid username-password pair or user is disabled.");
        let user = String::from_utf8_lossy(user).into_owned();
        if user == "default" {
            return match &self.shared.password {
                Some(expected) if password == expected.as_bytes() => Ok(user),
                Some(_) => Err(wrong()),
                None if self.shared.users.is_empty() => Err(Reply::error(
                    "ERR AUTH <password> called without any password configured for the \
                     default user. Are you sure your configuration is correct?",
                )),
                None => Err(wrong()),
            };
        }
        match self.shared.users.get(&user) {
            Some(expected) if password == expected.as_bytes() => Ok(user),
            _ => Err(wrong()),
        }
    }

    fn auth(&mut self, rest: &[Vec<u8>]) -> Reply {
        let (user, password): (&[u8], &[u8]) = match rest {
            [password] => (b"default", password),
            [user, password] => (user, password),
            _ => return Reply::wrong_arity("auth"),
        };
        match self.check_credentials(user, password) {
            Ok(user) => {
                self.user = Some(user);
                Reply::ok()
            }
            Err(reply) => reply,
        }
    }

    fn hello(&mut self, rest: &[Vec<u8>]) -> Reply {
        if self.shared.resp2_only {
            let shown: Vec<String> = rest
                .iter()
                .take(1)
                .map(|a| format!("'{}'", String::from_utf8_lossy(a)))
                .collect();
            return Reply::error(format!(
                "ERR unknown command 'HELLO', with args beginning with: {}",
                shown.join(" ")
            ));
        }
        let mut protocol = self.protocol;
        let mut i = 0;
        if let Some(version) = rest.first() {
            match parse_len(version) {
                Some(v @ 2..=3) => protocol = u8::try_from(v).unwrap_or(2),
                _ => return Reply::error("NOPROTO unsupported protocol version"),
            }
            i = 1;
        }
        let mut name = None;
        let mut authenticated = None;
        while i < rest.len() {
            match (upper(&rest[i]).as_str(), rest.get(i + 1), rest.get(i + 2)) {
                ("AUTH", Some(user), Some(password)) => {
                    match self.check_credentials(user, password) {
                        Ok(user) => authenticated = Some(user),
                        Err(reply) => return reply,
                    }
                    i += 3;
                }
                ("SETNAME", Some(n), _) => {
                    name = Some(String::from_utf8_lossy(n).into_owned());
                    i += 2;
                }
                _ => return Reply::syntax(),
            }
        }
        if authenticated.is_none() && self.user.is_none() {
            return Reply::error(
                "NOAUTH HELLO must be called with the client already authenticated, otherwise \
                 the HELLO <proto> AUTH <user> <pass> option can be used to authenticate the \
                 client and select the RESP protocol version at the same time",
            );
        }
        if let Some(user) = authenticated {
            self.user = Some(user);
        }
        if let Some(name) = name {
            *lock(&self.shared.client_names).entry(self.id).or_default() = name;
        }
        self.protocol = protocol;
        self.sync_registry();
        Reply::Map(vec![
            (Reply::bulk("server"), Reply::bulk("redis")),
            (Reply::bulk("version"), Reply::bulk("7.4.0")),
            (Reply::bulk("proto"), Reply::Int(i64::from(protocol))),
            (
                Reply::bulk("id"),
                Reply::Int(i64::try_from(self.id).unwrap_or(i64::MAX)),
            ),
            (Reply::bulk("mode"), Reply::bulk("standalone")),
            (Reply::bulk("role"), Reply::bulk("master")),
            (Reply::bulk("modules"), Reply::Array(Vec::new())),
        ])
    }
}

/// Serve one connection until it closes.
pub(super) fn serve(tcp: TcpStream, shared: &Shared, shutdown: &AtomicBool) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    if let Some(tls) = &shared.tls {
        conn = match conn.into_tls(tls.clone()) {
            Ok(conn) => conn,
            Err(_) => return,
        };
        if conn.complete_handshake(shutdown).is_err() {
            lock(&shared.failures).push("TLS handshake failed".into());
            return;
        }
    }
    let (sender, receiver) = mpsc::channel();
    let Ok(mut duplex) = Duplex::new(conn, receiver, super::IDLE_LIMIT) else {
        return;
    };
    let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let epoch = shared.kill_epoch.load(Ordering::SeqCst);
    let mut session = Session {
        shared,
        id,
        db: 0,
        user: (shared.password.is_none() && shared.users.is_empty()).then(|| "default".into()),
        protocol: 2,
        channels: BTreeSet::new(),
        patterns: BTreeSet::new(),
        outbox: sender,
    };
    let mut reset = false;
    'conn: loop {
        if shared.kill_epoch.load(Ordering::SeqCst) != epoch {
            reset = true;
            break;
        }
        loop {
            let parsed = parse_command(duplex.input());
            let (args, used) = match parsed {
                Ok(Some(found)) => found,
                Ok(None) => break,
                Err(reason) => {
                    let mut out = Vec::new();
                    Reply::error(format!("ERR Protocol error: {reason}")).encode(2, &mut out);
                    let _ = duplex.write(&out);
                    break 'conn;
                }
            };
            duplex.consume(used);
            let (replies, next) = session.handle(&args);
            if matches!(next, Next::Drop) {
                reset = true;
                break 'conn;
            }
            let mut out = Vec::new();
            for reply in &replies {
                reply.encode(session.protocol, &mut out);
            }
            if duplex.write(&out).is_err() || matches!(next, Next::Close) {
                break 'conn;
            }
        }
        if duplex.pump(shutdown) == Pump::Closed {
            break;
        }
    }
    lock(&shared.subscribers).remove(&id);
    lock(&shared.client_names).remove(&id);
    let conn = duplex.into_conn();
    if reset {
        conn.reset();
    } else {
        conn.finish();
    }
}

impl Shared {
    /// Deliver `message` to every subscriber of `channel` (directly or by
    /// pattern); the number of deliveries.
    pub(super) fn publish(&self, channel: &[u8], message: &[u8]) -> i64 {
        lock(&self.keyspace).published.push((
            String::from_utf8_lossy(channel).into_owned(),
            message.to_vec(),
        ));
        let mut delivered = 0_i64;
        for subscription in lock(&self.subscribers).values() {
            let frame = |items: Vec<Reply>| {
                let reply = if subscription.protocol >= 3 {
                    Reply::Push(items)
                } else {
                    Reply::Array(items)
                };
                let mut out = Vec::new();
                reply.encode(subscription.protocol, &mut out);
                out
            };
            if subscription.channels.contains(channel) {
                let out = frame(vec![
                    Reply::bulk("message"),
                    Reply::bulk(channel),
                    Reply::bulk(message),
                ]);
                if subscription.sender.send(out).is_ok() {
                    delivered += 1;
                }
            }
            for pattern in &subscription.patterns {
                if super::glob::glob_match(pattern, channel) {
                    let out = frame(vec![
                        Reply::bulk("pmessage"),
                        Reply::bulk(pattern.clone()),
                        Reply::bulk(channel),
                        Reply::bulk(message),
                    ]);
                    if subscription.sender.send(out).is_ok() {
                        delivered += 1;
                    }
                }
            }
        }
        delivered
    }

    /// The action of the first armed fault for `command`, disarming it
    /// when its count is used up.
    fn take_fault(&self, command: &str) -> Option<FaultAction> {
        let mut faults = lock(&self.faults);
        let index = faults.iter().position(|f: &Fault| f.command == command)?;
        let action = faults[index].action;
        faults[index].remaining -= 1;
        if faults[index].remaining == 0 {
            faults.remove(index);
        }
        Some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_command;
    use proptest::prelude::*;

    #[test]
    fn parsing() {
        assert_eq!(
            parse_command(b"*2\r\n$3\r\nGET\r\n$1\r\nk\r\nrest"),
            Ok(Some((vec![b"GET".to_vec(), b"k".to_vec()], 20)))
        );
        assert_eq!(parse_command(b"*2\r\n$3\r\nGET\r\n$1\r\n"), Ok(None));
        assert_eq!(
            parse_command(b"\r\nPING  x\r\n"),
            Ok(Some((vec![b"PING".to_vec(), b"x".to_vec()], 11)))
        );
        assert!(parse_command(b"*1\r\n:1\r\n").is_err());
        assert!(parse_command(b"*1\r\n$1\r\nab\r\n").is_err());
        assert!(parse_command(b"*x\r\n").is_err());
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = parse_command(&data);
        }

        #[test]
        fn arbitrary_frames_never_panic(frame in "[*$]-?[0-9]{1,3}\r\n[ -~\r\n]{0,60}") {
            let _ = parse_command(frame.as_bytes());
        }
    }
}
