//! The keyspace of the mock Redis server and the data commands.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use super::glob::glob_match;
use super::reply::Reply;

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
    /// Open `SCAN` iterations: cursor -> the last key returned.
    scans: BTreeMap<u64, Vec<u8>>,
    next_scan: u64,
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
            scans: BTreeMap::new(),
            next_scan: 1,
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
                    None => Reply::Map(Vec::new()),
                    Some(Entry {
                        value: Value::Hash(fields),
                        ..
                    }) => Reply::Map(
                        fields
                            .iter()
                            .map(|(f, v)| {
                                (Reply::Bulk(Some(f.clone())), Reply::Bulk(Some(v.clone())))
                            })
                            .collect(),
                    ),
                    Some(_) => Reply::wrong_type(),
                },
                _ => Reply::wrong_arity(&command),
            },
            "MGET" if !rest.is_empty() => Reply::Array(
                rest.iter()
                    .map(|key| match self.live(db, key) {
                        Some(Entry {
                            value: Value::Str(data),
                            ..
                        }) => Reply::Bulk(Some(data.clone())),
                        _ => Reply::Bulk(None),
                    })
                    .collect(),
            ),
            "MSET" if !rest.is_empty() && rest.len().is_multiple_of(2) => {
                for pair in rest.chunks(2) {
                    if let [key, value] = pair {
                        self.insert(
                            db,
                            key,
                            Entry {
                                value: Value::Str(value.clone()),
                                expires: None,
                            },
                        );
                    }
                }
                Reply::ok()
            }
            "STRLEN" => match rest {
                [key] => match self.live(db, key) {
                    None => Reply::Int(0),
                    Some(Entry {
                        value: Value::Str(data),
                        ..
                    }) => Reply::Int(i64::try_from(data.len()).unwrap_or(i64::MAX)),
                    Some(_) => Reply::wrong_type(),
                },
                _ => Reply::wrong_arity(&command),
            },
            "TYPE" => match rest {
                [key] => Reply::Simple(
                    match self.live(db, key).map(|e| &e.value) {
                        None => "none",
                        Some(Value::Str(_)) => "string",
                        Some(Value::Hash(_)) => "hash",
                    }
                    .into(),
                ),
                _ => Reply::wrong_arity(&command),
            },
            "KEYS" => match rest {
                [pattern] => {
                    let mut keys = self.live_keys(db);
                    keys.retain(|k| glob_match(pattern, k));
                    Reply::Array(keys.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
                }
                _ => Reply::wrong_arity(&command),
            },
            "SCAN" => self.scan(db, rest),
            "HMGET" if rest.len() >= 2 => match self.live(db, &rest[0]) {
                None => Reply::Array(rest[1..].iter().map(|_| Reply::Bulk(None)).collect()),
                Some(Entry {
                    value: Value::Hash(fields),
                    ..
                }) => Reply::Array(
                    rest[1..]
                        .iter()
                        .map(|field| {
                            Reply::Bulk(
                                fields
                                    .iter()
                                    .find(|(f, _)| f == field)
                                    .map(|(_, v)| v.clone()),
                            )
                        })
                        .collect(),
                ),
                Some(_) => Reply::wrong_type(),
            },
            "HLEN" | "HEXISTS" => {
                let (key, field) = match (command.as_str(), rest) {
                    ("HLEN", [key]) => (key, None),
                    ("HEXISTS", [key, field]) => (key, Some(field)),
                    _ => return Reply::wrong_arity(&command),
                };
                match self.live(db, key) {
                    None => Reply::Int(0),
                    Some(Entry {
                        value: Value::Hash(fields),
                        ..
                    }) => match field {
                        None => Reply::Int(i64::try_from(fields.len()).unwrap_or(i64::MAX)),
                        Some(field) => {
                            Reply::Int(i64::from(fields.iter().any(|(f, _)| f == field)))
                        }
                    },
                    Some(_) => Reply::wrong_type(),
                }
            }
            "HINCRBY" => match rest {
                [key, field, delta] => match int_arg(delta) {
                    None => Reply::not_integer(),
                    Some(delta) => self.hincr(db, key, field, delta),
                },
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
            "DEL" | "EXISTS" | "HSET" | "HMSET" | "HDEL" | "MGET" | "MSET" | "HMGET" => {
                Reply::wrong_arity(&command)
            }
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

    /// The names of the live keys of `db`, sorted.
    fn live_keys(&mut self, db: usize) -> Vec<Vec<u8>> {
        let now = self.now();
        let mut keys: Vec<Vec<u8>> = self.dbs.get(db).map_or_else(Vec::new, |map| {
            map.iter()
                .filter(|(_, e)| e.expires.is_none_or(|at| at > now))
                .map(|(k, _)| k.clone())
                .collect()
        });
        keys.sort();
        keys
    }

    /// `SCAN cursor [MATCH pattern] [COUNT n] [TYPE type]`. Keys are
    /// visited in sorted order; the cursor remembers the last key
    /// returned, so every key present for the whole iteration is returned
    /// exactly once (Redis promises at least once).
    fn scan(&mut self, db: usize, rest: &[Vec<u8>]) -> Reply {
        let Some((cursor, options)) = rest.split_first() else {
            return Reply::wrong_arity("scan");
        };
        let Some(cursor) = std::str::from_utf8(cursor)
            .ok()
            .and_then(|c| c.parse::<u64>().ok())
        else {
            return Reply::error("ERR invalid cursor");
        };
        let mut pattern: Option<&[u8]> = None;
        let mut count = 10_usize;
        let mut kind: Option<String> = None;
        let mut i = 0;
        while i < options.len() {
            let value = options.get(i + 1);
            match (upper(&options[i]).as_str(), value) {
                ("MATCH", Some(p)) => pattern = Some(p),
                ("COUNT", Some(n)) => match int_arg(n) {
                    Some(n) if n >= 1 => count = usize::try_from(n).unwrap_or(usize::MAX),
                    _ => return Reply::syntax(),
                },
                ("TYPE", Some(t)) => kind = Some(String::from_utf8_lossy(t).to_ascii_lowercase()),
                _ => return Reply::syntax(),
            }
            i += 2;
        }
        let after = if cursor == 0 {
            None
        } else {
            match self.scans.remove(&cursor) {
                Some(last) => Some(last),
                None => return Reply::error("ERR invalid cursor"),
            }
        };
        let keys = self.live_keys(db);
        let start = after.map_or(0, |last| keys.partition_point(|k| *k <= last));
        let examined: Vec<Vec<u8>> = keys.iter().skip(start).take(count).cloned().collect();
        let next = if start + examined.len() >= keys.len() {
            0
        } else {
            let id = self.next_scan;
            self.next_scan += 1;
            if let Some(last) = examined.last() {
                self.scans.insert(id, last.clone());
            }
            id
        };
        let mut found = Vec::new();
        for key in examined {
            if pattern.is_some_and(|p| !glob_match(p, &key)) {
                continue;
            }
            if let Some(kind) = &kind {
                let actual = match self.live(db, &key).map(|e| &e.value) {
                    Some(Value::Str(_)) => "string",
                    Some(Value::Hash(_)) => "hash",
                    None => continue,
                };
                if actual != kind {
                    continue;
                }
            }
            found.push(Reply::Bulk(Some(key)));
        }
        Reply::Array(vec![
            Reply::Bulk(Some(next.to_string().into_bytes())),
            Reply::Array(found),
        ])
    }

    fn hincr(&mut self, db: usize, key: &[u8], field: &[u8], delta: i64) -> Reply {
        let current = match self.live(db, key) {
            None => None,
            Some(Entry {
                value: Value::Hash(fields),
                ..
            }) => fields
                .iter()
                .find(|(f, _)| f == field)
                .map(|(_, v)| v.clone()),
            Some(_) => return Reply::wrong_type(),
        };
        let current = match current {
            None => 0,
            Some(v) => match int_arg(&v) {
                Some(n) => n,
                None => return Reply::error("ERR hash value is not an integer"),
            },
        };
        let Some(next) = current.checked_add(delta) else {
            return Reply::error("ERR increment or decrement would overflow");
        };
        let pair = [field.to_vec(), next.to_string().into_bytes()];
        match self.hset(db, key, &pair, false) {
            Reply::Int(_) => Reply::Int(next),
            other => other,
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
    fn scan_returns_every_key_once_despite_changes() {
        let mut ks = Keyspace::new(1);
        for i in 0..25 {
            run(&mut ks, &["SET", &format!("k:{i:02}"), "v"]);
        }
        run(&mut ks, &["HSET", "h:1", "f", "v"]);
        let mut cursor = "0".to_string();
        let mut seen = Vec::new();
        loop {
            let Reply::Array(parts) =
                run(&mut ks, &["SCAN", &cursor, "MATCH", "k:*", "COUNT", "7"])
            else {
                panic!("not an array");
            };
            let [Reply::Bulk(Some(next)), Reply::Array(keys)] = parts.as_slice() else {
                panic!("bad shape");
            };
            for key in keys {
                if let Reply::Bulk(Some(k)) = key {
                    seen.push(String::from_utf8_lossy(k).into_owned());
                }
            }
            // A key deleted mid-iteration does not shift the others.
            run(&mut ks, &["DEL", "k:00"]);
            cursor = String::from_utf8_lossy(next).into_owned();
            if cursor == "0" {
                break;
            }
        }
        assert_eq!(seen.len(), 25);
        assert_eq!(
            run(&mut ks, &["SCAN", "0", "TYPE", "hash", "COUNT", "100"]),
            Reply::Array(vec![
                Reply::bulk("0"),
                Reply::Array(vec![Reply::bulk("h:1")])
            ])
        );
        assert_eq!(
            run(&mut ks, &["SCAN", "999"]),
            Reply::error("ERR invalid cursor")
        );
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
}
