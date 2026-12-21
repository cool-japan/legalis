//! The keyspace of the mock Redis server and the data commands.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// A RESP2 reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reply {
    Simple(String),
    Error(String),
    Int(i64),
    Bulk(Option<Vec<u8>>),
    Array(Vec<Reply>),
}

impl Reply {
    pub(super) fn ok() -> Self {
        Self::Simple("OK".into())
    }

    pub(super) fn error(text: impl Into<String>) -> Self {
        Self::Error(text.into())
    }

    pub(super) fn wrong_arity(command: &str) -> Self {
        Self::Error(format!(
            "ERR wrong number of arguments for '{}' command",
            command.to_ascii_lowercase()
        ))
    }

    fn wrong_type() -> Self {
        Self::error("WRONGTYPE Operation against a key holding the wrong kind of value")
    }

    fn not_integer() -> Self {
        Self::error("ERR value is not an integer or out of range")
    }

    fn syntax() -> Self {
        Self::error("ERR syntax error")
    }

    pub(super) fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Simple(text) => {
                out.push(b'+');
                out.extend_from_slice(text.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            Self::Error(text) => {
                out.push(b'-');
                out.extend_from_slice(text.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            Self::Int(n) => out.extend_from_slice(format!(":{n}\r\n").as_bytes()),
            Self::Bulk(None) => out.extend_from_slice(b"$-1\r\n"),
            Self::Bulk(Some(data)) => {
                out.extend_from_slice(format!("${}\r\n", data.len()).as_bytes());
                out.extend_from_slice(data);
                out.extend_from_slice(b"\r\n");
            }
            Self::Array(items) => {
                out.extend_from_slice(format!("*{}\r\n", items.len()).as_bytes());
                for item in items {
                    item.encode(out);
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Value {
    Str(Vec<u8>),
    Hash(Vec<(Vec<u8>, Vec<u8>)>),
}

#[derive(Debug, Clone)]
struct Entry {
    value: Value,
    expires: Option<Instant>,
}

/// Every database, the mock clock and the published messages.
#[derive(Debug)]
pub(super) struct Keyspace {
    dbs: Vec<HashMap<Vec<u8>, Entry>>,
    base: Instant,
    offset: Duration,
    pub(super) published: Vec<(String, Vec<u8>)>,
}

fn int_arg(arg: &[u8]) -> Option<i64> {
    std::str::from_utf8(arg).ok()?.parse().ok()
}

fn upper(arg: &[u8]) -> String {
    String::from_utf8_lossy(arg).to_ascii_uppercase()
}

impl Keyspace {
    pub(super) fn new(databases: usize) -> Self {
        Self {
            dbs: (0..databases).map(|_| HashMap::new()).collect(),
            base: Instant::now(),
            offset: Duration::ZERO,
            published: Vec::new(),
        }
    }

    pub(super) fn databases(&self) -> usize {
        self.dbs.len()
    }

    pub(super) fn advance(&mut self, by: Duration) {
        self.offset = self.offset.saturating_add(by);
    }

    fn now(&self) -> Instant {
        self.base + self.offset
    }

    /// The live entry for `key`, removing it first if it has expired.
    fn live(&mut self, db: usize, key: &[u8]) -> Option<&mut Entry> {
        let now = self.now();
        let map = self.dbs.get_mut(db)?;
        if map
            .get(key)
            .is_some_and(|e| e.expires.is_some_and(|at| at <= now))
        {
            map.remove(key);
        }
        map.get_mut(key)
    }

    fn insert(&mut self, db: usize, key: &[u8], entry: Entry) {
        if let Some(map) = self.dbs.get_mut(db) {
            map.insert(key.to_vec(), entry);
        }
    }

    fn remove(&mut self, db: usize, key: &[u8]) -> bool {
        let existed = self.live(db, key).is_some();
        if let Some(map) = self.dbs.get_mut(db) {
            map.remove(key);
        }
        existed
    }

    /// Execute a data command (`args[0]` is the command name).
    pub(super) fn execute(&mut self, db: usize, args: &[Vec<u8>]) -> Reply {
        let Some(name) = args.first() else {
            return Reply::error("ERR empty command");
        };
        let command = upper(name);
        let rest = &args[1..];
        match command.as_str() {
            "PING" => match rest {
                [] => Reply::Simple("PONG".into()),
                [message] => Reply::Bulk(Some(message.clone())),
                _ => Reply::wrong_arity(&command),
            },
            "ECHO" => match rest {
                [message] => Reply::Bulk(Some(message.clone())),
                _ => Reply::wrong_arity(&command),
            },
            "GET" => match rest {
                [key] => match self.live(db, key) {
                    None => Reply::Bulk(None),
                    Some(Entry {
                        value: Value::Str(data),
                        ..
                    }) => Reply::Bulk(Some(data.clone())),
                    Some(_) => Reply::wrong_type(),
                },
                _ => Reply::wrong_arity(&command),
            },
            "SET" => self.set(db, rest),
            "SETEX" | "PSETEX" => match rest {
                [key, ttl, value] => {
                    let unit = if command == "SETEX" { 1000 } else { 1 };
                    match int_arg(ttl) {
                        None => Reply::not_integer(),
                        Some(n) if n <= 0 => Reply::error(format!(
                            "ERR invalid expire time in '{}' command",
                            command.to_ascii_lowercase()
                        )),
                        Some(n) => {
                            let expires = self.now()
                                + Duration::from_millis(n.unsigned_abs().saturating_mul(unit));
                            self.insert(
                                db,
                                key,
                                Entry {
                                    value: Value::Str(value.clone()),
                                    expires: Some(expires),
                                },
                            );
                            Reply::ok()
                        }
                    }
                }
                _ => Reply::wrong_arity(&command),
            },
            "DEL" if !rest.is_empty() => {
                let removed = rest.iter().filter(|key| self.remove(db, key)).count();
                Reply::Int(i64::try_from(removed).unwrap_or(i64::MAX))
            }
            "EXISTS" if !rest.is_empty() => {
                let found = rest
                    .iter()
                    .filter(|key| self.live(db, key).is_some())
                    .count();
                Reply::Int(i64::try_from(found).unwrap_or(i64::MAX))
            }
            "EXPIRE" | "PEXPIRE" => match rest {
                [key, ttl] => {
                    let unit = if command == "EXPIRE" { 1000 } else { 1 };
                    match int_arg(ttl) {
                        None => Reply::not_integer(),
                        Some(n) if n <= 0 => Reply::Int(i64::from(self.remove(db, key))),
                        Some(n) => {
                            let expires = self.now()
                                + Duration::from_millis(n.unsigned_abs().saturating_mul(unit));
                            match self.live(db, key) {
                                Some(entry) => {
                                    entry.expires = Some(expires);
                                    Reply::Int(1)
                                }
                                None => Reply::Int(0),
                            }
                        }
                    }
                }
                _ => Reply::wrong_arity(&command),
            },
            "PERSIST" => match rest {
                [key] => match self.live(db, key) {
                    Some(entry) if entry.expires.is_some() => {
                        entry.expires = None;
                        Reply::Int(1)
                    }
                    _ => Reply::Int(0),
                },
                _ => Reply::wrong_arity(&command),
            },
            "TTL" | "PTTL" => match rest {
                [key] => {
                    let now = self.now();
                    match self.live(db, key) {
                        None => Reply::Int(-2),
                        Some(Entry { expires: None, .. }) => Reply::Int(-1),
                        Some(Entry {
                            expires: Some(at), ..
                        }) => {
                            let ms = i64::try_from(at.saturating_duration_since(now).as_millis())
                                .unwrap_or(i64::MAX);
                            Reply::Int(if command == "TTL" {
                                (ms + 500) / 1000
                            } else {
                                ms
                            })
                        }
                    }
                }
                _ => Reply::wrong_arity(&command),
            },
            "INCR" | "DECR" => match rest {
                [key] => self.add(db, key, if command == "INCR" { 1 } else { -1 }),
                _ => Reply::wrong_arity(&command),
            },
            "INCRBY" | "DECRBY" => match rest {
                [key, delta] => match int_arg(delta) {
                    None => Reply::not_integer(),
                    Some(d) if command == "INCRBY" => self.add(db, key, d),
                    Some(d) => match d.checked_neg() {
                        Some(n) => self.add(db, key, n),
                        None => Reply::error("ERR decrement would overflow"),
                    },
                },
                _ => Reply::wrong_arity(&command),
            },
            "HSET" | "HMSET" if rest.len() >= 3 && rest.len() % 2 == 1 => {
                self.hset(db, &rest[0], &rest[1..], command == "HMSET")
            }
            "HGET" => match rest {
                [key, field] => match self.live(db, key) {
                    None => Reply::Bulk(None),
                    Some(Entry {
                        value: Value::Hash(fields),
                        ..
                    }) => Reply::Bulk(
                        fields
                            .iter()
                            .find(|(f, _)| f == field)
                            .map(|(_, v)| v.clone()),
                    ),
                    Some(_) => Reply::wrong_type(),
                },
                _ => Reply::wrong_arity(&command),
            },
            "HDEL" if rest.len() >= 2 => match self.live(db, &rest[0]) {
                None => Reply::Int(0),
                Some(Entry {
                    value: Value::Hash(fields),
                    ..
                }) => {
                    let before = fields.len();
                    fields.retain(|(f, _)| !rest[1..].contains(f));
                    let removed = before - fields.len();
                    if fields.is_empty() {
                        self.remove(db, &rest[0]);
                    }
                    Reply::Int(i64::try_from(removed).unwrap_or(i64::MAX))
                }
                Some(_) => Reply::wrong_type(),
            },
            "HGETALL" => match rest {
                [key] => match self.live(db, key) {
                    None => Reply::Array(Vec::new()),
                    Some(Entry {
                        value: Value::Hash(fields),
                        ..
                    }) => Reply::Array(
                        fields
                            .iter()
                            .flat_map(|(f, v)| {
                                [Reply::Bulk(Some(f.clone())), Reply::Bulk(Some(v.clone()))]
                            })
                            .collect(),
                    ),
                    Some(_) => Reply::wrong_type(),
                },
                _ => Reply::wrong_arity(&command),
            },
            "PUBLISH" => match rest {
                [channel, message] => {
                    self.published.push((
                        String::from_utf8_lossy(channel).into_owned(),
                        message.clone(),
                    ));
                    // The mock has no subscribers.
                    Reply::Int(0)
                }
                _ => Reply::wrong_arity(&command),
            },
            "DBSIZE" => {
                let now = self.now();
                let count = self.dbs.get(db).map_or(0, |map| {
                    map.values()
                        .filter(|e| e.expires.is_none_or(|at| at > now))
                        .count()
                });
                Reply::Int(i64::try_from(count).unwrap_or(i64::MAX))
            }
            "FLUSHDB" => {
                if let Some(map) = self.dbs.get_mut(db) {
                    map.clear();
                }
                Reply::ok()
            }
            "FLUSHALL" => {
                self.dbs.iter_mut().for_each(HashMap::clear);
                Reply::ok()
            }
            "DEL" | "EXISTS" | "HSET" | "HMSET" | "HDEL" => Reply::wrong_arity(&command),
            _ => {
                let shown: Vec<String> = rest
                    .iter()
                    .take(3)
                    .map(|a| format!("'{}'", String::from_utf8_lossy(a)))
                    .collect();
                Reply::error(format!(
                    "ERR unknown command '{}', with args beginning with: {}",
                    String::from_utf8_lossy(name),
                    shown.join(" ")
                ))
            }
        }
    }

    fn set(&mut self, db: usize, rest: &[Vec<u8>]) -> Reply {
        let [key, value, options @ ..] = rest else {
            return Reply::wrong_arity("set");
        };
        let mut ttl_ms: Option<u64> = None;
        let mut nx = false;
        let mut xx = false;
        let mut keep_ttl = false;
        let mut get = false;
        let mut i = 0;
        while i < options.len() {
            match upper(&options[i]).as_str() {
                unit @ ("EX" | "PX") if ttl_ms.is_none() && !keep_ttl => {
                    let Some(n) = options.get(i + 1).and_then(|a| int_arg(a)) else {
                        return if options.get(i + 1).is_some() {
                            Reply::not_integer()
                        } else {
                            Reply::syntax()
                        };
                    };
                    if n <= 0 {
                        return Reply::error("ERR invalid expire time in 'set' command");
                    }
                    let factor = if unit == "EX" { 1000 } else { 1 };
                    ttl_ms = Some(n.unsigned_abs().saturating_mul(factor));
                    i += 1;
                }
                "NX" if !xx => nx = true,
                "XX" if !nx => xx = true,
                "KEEPTTL" if ttl_ms.is_none() => keep_ttl = true,
                "GET" => get = true,
                _ => return Reply::syntax(),
            }
            i += 1;
        }
        let existing = self.live(db, key).map(|e| (e.value.clone(), e.expires));
        let old = match &existing {
            Some((Value::Str(data), _)) => Some(data.clone()),
            Some((Value::Hash(_), _)) if get => return Reply::wrong_type(),
            _ => None,
        };
        let blocked = (nx && existing.is_some()) || (xx && existing.is_none());
        if !blocked {
            let expires = match (ttl_ms, keep_ttl) {
                (Some(ms), _) => Some(self.now() + Duration::from_millis(ms)),
                (None, true) => existing.as_ref().and_then(|(_, e)| *e),
                (None, false) => None,
            };
            self.insert(
                db,
                key,
                Entry {
                    value: Value::Str(value.clone()),
                    expires,
                },
            );
        }
        match (get, blocked) {
            (true, _) => Reply::Bulk(old),
            (false, true) => Reply::Bulk(None),
            (false, false) => Reply::ok(),
        }
    }

    fn add(&mut self, db: usize, key: &[u8], delta: i64) -> Reply {
        let (current, expires) = match self.live(db, key) {
            None => (0, None),
            Some(Entry {
                value: Value::Str(data),
                expires,
            }) => match int_arg(data) {
                Some(n) => (n, *expires),
                None => return Reply::not_integer(),
            },
            Some(_) => return Reply::wrong_type(),
        };
        let Some(next) = current.checked_add(delta) else {
            return Reply::error("ERR increment or decrement would overflow");
        };
        self.insert(
            db,
            key,
            Entry {
                value: Value::Str(next.to_string().into_bytes()),
                expires,
            },
        );
        Reply::Int(next)
    }

    fn hset(&mut self, db: usize, key: &[u8], pairs: &[Vec<u8>], legacy: bool) -> Reply {
        let added = match self.live(db, key) {
            Some(Entry {
                value: Value::Hash(fields),
                ..
            }) => {
                let mut added = 0;
                for pair in pairs.chunks(2) {
                    if let [field, value] = pair {
                        match fields.iter_mut().find(|(f, _)| f == field) {
                            Some(slot) => slot.1 = value.clone(),
                            None => {
                                fields.push((field.clone(), value.clone()));
                                added += 1;
                            }
                        }
                    }
                }
                added
            }
            Some(_) => return Reply::wrong_type(),
            None => {
                let mut fields: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
                for pair in pairs.chunks(2) {
                    if let [field, value] = pair {
                        match fields.iter_mut().find(|(f, _)| f == field) {
                            Some(slot) => slot.1 = value.clone(),
                            None => fields.push((field.clone(), value.clone())),
                        }
                    }
                }
                let added = fields.len();
                self.insert(
                    db,
                    key,
                    Entry {
                        value: Value::Hash(fields),
                        expires: None,
                    },
                );
                added
            }
        };
        if legacy {
            Reply::ok()
        } else {
            Reply::Int(i64::try_from(added).unwrap_or(i64::MAX))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(ks: &mut Keyspace, args: &[&str]) -> Reply {
        let args: Vec<Vec<u8>> = args.iter().map(|a| a.as_bytes().to_vec()).collect();
        ks.execute(0, &args)
    }

    #[test]
    fn set_options() {
        let mut ks = Keyspace::new(1);
        assert_eq!(run(&mut ks, &["SET", "k", "1", "XX"]), Reply::Bulk(None));
        assert_eq!(
            run(&mut ks, &["SET", "k", "1", "NX", "EX", "10"]),
            Reply::ok()
        );
        assert_eq!(
            run(&mut ks, &["SET", "k", "2", "GET"]),
            Reply::Bulk(Some(b"1".to_vec()))
        );
        assert_eq!(
            run(&mut ks, &["TTL", "k"]),
            Reply::Int(-1),
            "SET without KEEPTTL clears it"
        );
        assert_eq!(
            run(&mut ks, &["SET", "k", "3", "NX", "XX"]),
            Reply::syntax()
        );
        assert_eq!(run(&mut ks, &["SET", "k", "3", "EX"]), Reply::syntax());
        assert_eq!(
            run(&mut ks, &["SET", "k", "3", "EX", "x"]),
            Reply::not_integer()
        );
        assert_eq!(run(&mut ks, &["SET", "k", "3", "PX", "1500"]), Reply::ok());
        assert_eq!(run(&mut ks, &["PTTL", "k"]), Reply::Int(1500));
        assert_eq!(run(&mut ks, &["SET", "k", "4", "KEEPTTL"]), Reply::ok());
        assert_eq!(run(&mut ks, &["TTL", "k"]), Reply::Int(2));
        ks.advance(Duration::from_millis(1500));
        assert_eq!(run(&mut ks, &["GET", "k"]), Reply::Bulk(None));
    }

    #[test]
    fn counters_and_hashes() {
        let mut ks = Keyspace::new(1);
        assert_eq!(run(&mut ks, &["INCRBY", "n", "5"]), Reply::Int(5));
        assert_eq!(run(&mut ks, &["DECR", "n"]), Reply::Int(4));
        assert_eq!(
            run(&mut ks, &["SET", "max", &i64::MAX.to_string()]),
            Reply::ok()
        );
        assert!(matches!(run(&mut ks, &["INCR", "max"]), Reply::Error(_)));
        assert_eq!(
            run(&mut ks, &["HSET", "h", "a", "1", "b", "2"]),
            Reply::Int(2)
        );
        assert_eq!(run(&mut ks, &["HMSET", "h", "a", "9"]), Reply::ok());
        assert_eq!(
            run(&mut ks, &["HGET", "h", "a"]),
            Reply::Bulk(Some(b"9".to_vec()))
        );
        assert_eq!(run(&mut ks, &["HDEL", "h", "a", "b"]), Reply::Int(2));
        assert_eq!(run(&mut ks, &["EXISTS", "h"]), Reply::Int(0));
        assert_eq!(
            run(&mut ks, &["HSET", "h", "a"]),
            Reply::wrong_arity("HSET")
        );
        assert_eq!(run(&mut ks, &["INCR", "h2"]), Reply::Int(1));
        assert_eq!(run(&mut ks, &["HGET", "h2", "x"]), Reply::wrong_type());
    }

    #[test]
    fn encoding() {
        let mut out = Vec::new();
        Reply::Array(vec![
            Reply::Int(-2),
            Reply::Bulk(None),
            Reply::Bulk(Some(b"a\r\nb".to_vec())),
            Reply::Simple("OK".into()),
            Reply::error("ERR x"),
        ])
        .encode(&mut out);
        assert_eq!(
            out,
            b"*5\r\n:-2\r\n$-1\r\n$4\r\na\r\nb\r\n+OK\r\n-ERR x\r\n"
        );
    }
}
