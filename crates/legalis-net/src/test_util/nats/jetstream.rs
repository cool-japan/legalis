//! The JetStream emulation of the NATS mock: streams, durable pull
//! consumers and acknowledgements.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{Shared, lock, subject_matches};
use crate::nats::Headers;

const DEFAULT_DUPLICATE_WINDOW: Duration = Duration::from_secs(120);
const DEFAULT_ACK_WAIT: Duration = Duration::from_secs(30);

fn duration(value: Option<&Value>, default: Duration) -> Duration {
    value
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .map_or(default, Duration::from_nanos)
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

fn error(code: u16, err_code: u32, description: &str) -> Value {
    json!({ "error": { "code": code, "err_code": err_code, "description": description } })
}

struct Stored {
    subject: String,
    headers: Option<Vec<u8>>,
    payload: Vec<u8>,
    time_nanos: u64,
}

struct Pending {
    delivered: u64,
    deadline: Instant,
}

struct Pull {
    reply: String,
    remaining: u64,
    expires: Instant,
    no_wait: bool,
}

struct Consumer {
    config: Value,
    filter: Option<String>,
    ack_wait: Duration,
    max_deliver: Option<u64>,
    next_sequence: u64,
    consumer_sequence: u64,
    deliveries: HashMap<u64, u64>,
    pending: BTreeMap<u64, Pending>,
    redeliver: VecDeque<u64>,
    pulls: VecDeque<Pull>,
    acks: u64,
    ack_floor: u64,
}

impl Consumer {
    fn info(&self, stream: &str, name: &str, stream_pending: u64) -> Value {
        json!({
            "type": "io.nats.jetstream.api.v1.consumer_info_response",
            "stream_name": stream,
            "name": name,
            "config": self.config,
            "delivered": { "consumer_seq": self.consumer_sequence, "stream_seq": self.next_sequence.saturating_sub(1) },
            "ack_floor": { "consumer_seq": 0, "stream_seq": self.ack_floor },
            "num_ack_pending": self.pending.len(),
            "num_redelivered": self.deliveries.values().filter(|n| **n > 1).count(),
            "num_waiting": self.pulls.len(),
            "num_pending": stream_pending,
        })
    }
}

struct Stream {
    config: Value,
    subjects: Vec<String>,
    work_queue: bool,
    max_messages: Option<usize>,
    duplicate_window: Duration,
    messages: BTreeMap<u64, Stored>,
    last_sequence: u64,
    message_ids: HashMap<String, (u64, Instant)>,
    consumers: BTreeMap<String, Consumer>,
}

impl Stream {
    fn from_config(config: Value) -> Result<Self, Value> {
        let subjects: Vec<String> = config
            .get("subjects")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if subjects.is_empty() {
            return Err(error(400, 10052, "stream subjects required"));
        }
        Ok(Self {
            work_queue: config.get("retention").and_then(Value::as_str) == Some("workqueue"),
            max_messages: config
                .get("max_msgs")
                .and_then(Value::as_i64)
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0),
            duplicate_window: duration(config.get("duplicate_window"), DEFAULT_DUPLICATE_WINDOW),
            config,
            subjects,
            messages: BTreeMap::new(),
            last_sequence: 0,
            message_ids: HashMap::new(),
            consumers: BTreeMap::new(),
        })
    }

    fn info(&self) -> Value {
        let mut config = self.config.clone();
        config["duplicate_window"] = json!(nanos(self.duplicate_window));
        json!({
            "type": "io.nats.jetstream.api.v1.stream_info_response",
            "config": config,
            "state": {
                "messages": self.messages.len(),
                "bytes": self.messages.values().map(|m| m.payload.len()).sum::<usize>(),
                "first_seq": self.messages.keys().next().copied().unwrap_or(self.last_sequence + 1),
                "last_seq": self.last_sequence,
                "consumer_count": self.consumers.len(),
            },
        })
    }

    fn pending_for(&self, consumer: &Consumer) -> u64 {
        let count = self
            .messages
            .range(consumer.next_sequence..)
            .filter(|(_, m)| {
                consumer
                    .filter
                    .as_ref()
                    .is_none_or(|f| subject_matches(f, &m.subject))
            })
            .count();
        u64::try_from(count).unwrap_or(u64::MAX)
    }
}

/// The JetStream state of the mock.
#[derive(Default)]
pub(super) struct JsState {
    streams: BTreeMap<String, Stream>,
}

impl JsState {
    pub(super) fn message_count(&self, stream: &str) -> Option<usize> {
        self.streams.get(stream).map(|s| s.messages.len())
    }

    pub(super) fn acks(&self, stream: &str, consumer: &str) -> Option<u64> {
        self.streams
            .get(stream)?
            .consumers
            .get(consumer)
            .map(|c| c.acks)
    }
}

/// A message to route once the state lock is released.
struct Outgoing {
    subject: String,
    /// The subject shown to the receiver, when not `subject` (pull
    /// deliveries go to the inbox but carry the original subject).
    shown_as: Option<String>,
    reply: Option<String>,
    headers: Option<Vec<u8>>,
    payload: Vec<u8>,
}

fn json_reply(reply: Option<&str>, value: &Value) -> Vec<Outgoing> {
    reply
        .map(|r| Outgoing {
            subject: r.to_string(),
            shown_as: None,
            reply: None,
            headers: None,
            payload: value.to_string().into_bytes(),
        })
        .into_iter()
        .collect()
}

fn status(subject: &str, code: u16, description: &str) -> Outgoing {
    Outgoing {
        subject: subject.to_string(),
        shown_as: None,
        reply: None,
        headers: Some(format!("NATS/1.0 {code} {description}\r\n\r\n").into_bytes()),
        payload: Vec::new(),
    }
}

fn send(shared: &Shared, out: Vec<Outgoing>) {
    for o in out {
        shared.route_shown_as(
            &o.subject,
            o.shown_as.as_deref(),
            o.reply.as_deref(),
            o.headers.as_deref(),
            &o.payload,
        );
    }
}

/// Store a client publish in the stream that captures its subject and
/// acknowledge it. Returns whether a stream captured it.
pub(super) fn capture(
    shared: &Shared,
    subject: &str,
    reply: Option<&str>,
    headers: Option<&[u8]>,
    payload: &[u8],
) -> bool {
    let mut out = Vec::new();
    let captured = {
        let mut js = lock(&shared.js);
        let mut drop_ack = false;
        if shared
            .drop_pub_acks
            .load(std::sync::atomic::Ordering::SeqCst)
            > 0
        {
            shared
                .drop_pub_acks
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            drop_ack = true;
        }
        let Some((name, stream)) = js
            .streams
            .iter_mut()
            .find(|(_, s)| s.subjects.iter().any(|p| subject_matches(p, subject)))
        else {
            return false;
        };
        let parsed = headers.and_then(|h| Headers::parse(h).ok());
        let header = |key: &str| parsed.as_ref().and_then(|h| h.get(key)).map(str::to_string);
        let ack = if let Some(expected) = header("Nats-Expected-Stream").filter(|s| s != name) {
            error(
                400,
                10060,
                &format!("expected stream {expected} does not match"),
            )
        } else if let Some(expected) = header("Nats-Expected-Last-Sequence")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|s| *s != stream.last_sequence)
        {
            let _ = expected;
            error(
                400,
                10071,
                &format!("wrong last sequence: {}", stream.last_sequence),
            )
        } else {
            let now = Instant::now();
            let window = stream.duplicate_window;
            stream
                .message_ids
                .retain(|_, (_, at)| now.duration_since(*at) < window);
            match header("Nats-Msg-Id")
                .and_then(|id| stream.message_ids.get(&id).map(|(seq, _)| *seq))
            {
                Some(sequence) => json!({ "stream": name, "seq": sequence, "duplicate": true }),
                None => {
                    stream.last_sequence += 1;
                    let sequence = stream.last_sequence;
                    if let Some(id) = header("Nats-Msg-Id") {
                        stream.message_ids.insert(id, (sequence, now));
                    }
                    let time_nanos = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, nanos);
                    stream.messages.insert(
                        sequence,
                        Stored {
                            subject: subject.to_string(),
                            headers: headers.map(<[u8]>::to_vec),
                            payload: payload.to_vec(),
                            time_nanos,
                        },
                    );
                    if let Some(max) = stream.max_messages {
                        while stream.messages.len() > max {
                            stream.messages.pop_first();
                        }
                    }
                    json!({ "stream": name, "seq": sequence })
                }
            }
        };
        if !drop_ack {
            out = json_reply(reply, &ack);
        }
        true
    };
    send(shared, out);
    tick(shared);
    captured
}

fn consumer_config(body: &Value) -> Value {
    body.get("config").cloned().unwrap_or_else(|| json!({}))
}

fn same_consumer(a: &Value, b: &Value) -> bool {
    let keys = [
        "filter_subject",
        "ack_wait",
        "max_deliver",
        "deliver_policy",
        "opt_start_seq",
    ];
    keys.iter().all(|k| a.get(k) == b.get(k))
}

fn new_consumer(stream: &Stream, config: Value) -> Consumer {
    let start = match config.get("deliver_policy").and_then(Value::as_str) {
        Some("new") => stream.last_sequence + 1,
        Some("last") => stream.last_sequence.max(1),
        Some("by_start_sequence") => config
            .get("opt_start_seq")
            .and_then(Value::as_u64)
            .unwrap_or(1),
        _ => 1,
    };
    Consumer {
        filter: config
            .get("filter_subject")
            .and_then(Value::as_str)
            .map(str::to_string),
        ack_wait: duration(config.get("ack_wait"), DEFAULT_ACK_WAIT),
        max_deliver: config
            .get("max_deliver")
            .and_then(Value::as_i64)
            .and_then(|n| u64::try_from(n).ok())
            .filter(|n| *n > 0),
        config,
        next_sequence: start,
        consumer_sequence: 0,
        deliveries: HashMap::new(),
        pending: BTreeMap::new(),
        redeliver: VecDeque::new(),
        pulls: VecDeque::new(),
        acks: 0,
        ack_floor: 0,
    }
}

/// Handle a publish to `$JS.API.*` or `$JS.ACK.*`.
pub(super) fn handle_api(
    shared: &Shared,
    subject: &str,
    reply: Option<&str>,
    _headers: Option<&[u8]>,
    payload: &[u8],
) {
    let out = {
        let mut js = lock(&shared.js);
        if let Some(rest) = subject.strip_prefix("$JS.ACK.") {
            acknowledge(&mut js, rest, reply, payload)
        } else if let Some(rest) = subject.strip_prefix("$JS.API.") {
            api(&mut js, rest, reply, payload)
        } else {
            Vec::new()
        }
    };
    send(shared, out);
    tick(shared);
}

fn acknowledge(js: &mut JsState, rest: &str, reply: Option<&str>, payload: &[u8]) -> Vec<Outgoing> {
    let tokens: Vec<&str> = rest.split('.').collect();
    let [stream_name, consumer_name, _delivered, sequence, ..] = tokens.as_slice() else {
        return Vec::new();
    };
    let Ok(sequence) = sequence.parse::<u64>() else {
        return Vec::new();
    };
    let Some(stream) = js.streams.get_mut(*stream_name) else {
        return Vec::new();
    };
    let work_queue = stream.work_queue;
    let Some(consumer) = stream.consumers.get_mut(*consumer_name) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(payload);
    let text = text.trim();
    let now = Instant::now();
    let mut remove_message = false;
    if text.is_empty() || text == "+ACK" {
        if consumer.pending.remove(&sequence).is_some() {
            consumer.acks += 1;
            consumer.ack_floor = consumer.ack_floor.max(sequence);
            remove_message = work_queue;
        }
    } else if let Some(rest) = text.strip_prefix("-NAK") {
        let delay = serde_json::from_str::<Value>(rest.trim())
            .ok()
            .and_then(|v| v.get("delay").and_then(Value::as_u64))
            .map_or(Duration::ZERO, Duration::from_nanos);
        if let Some(pending) = consumer.pending.get_mut(&sequence) {
            pending.deadline = now + delay;
        }
    } else if text == "+WPI" {
        let wait = consumer.ack_wait;
        if let Some(pending) = consumer.pending.get_mut(&sequence) {
            pending.deadline = now + wait;
        }
    } else if text.starts_with("+TERM") {
        consumer.pending.remove(&sequence);
    }
    if remove_message {
        stream.messages.remove(&sequence);
    }
    reply
        .map(|r| Outgoing {
            subject: r.to_string(),
            shown_as: None,
            reply: None,
            headers: None,
            payload: Vec::new(),
        })
        .into_iter()
        .collect()
}

fn api(js: &mut JsState, rest: &str, reply: Option<&str>, payload: &[u8]) -> Vec<Outgoing> {
    let body: Value = if payload.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(payload) {
            Ok(v) => v,
            Err(_) => return json_reply(reply, &error(400, 10025, "bad request")),
        }
    };
    let tokens: Vec<&str> = rest.split('.').collect();
    let value = match tokens.as_slice() {
        ["STREAM", "CREATE", name] => {
            let mut config = body.clone();
            config["name"] = json!(name);
            match js.streams.get(*name) {
                Some(existing) if existing.config.get("subjects") == config.get("subjects") => {
                    existing.info()
                }
                Some(_) => error(
                    400,
                    10058,
                    "stream name already in use with a different configuration",
                ),
                None => match Stream::from_config(config) {
                    Ok(stream) => {
                        let info = stream.info();
                        js.streams.insert((*name).to_string(), stream);
                        info
                    }
                    Err(e) => e,
                },
            }
        }
        ["STREAM", "UPDATE", name] => match js.streams.get_mut(*name) {
            Some(stream) => {
                let mut config = body.clone();
                config["name"] = json!(name);
                match Stream::from_config(config) {
                    Ok(updated) => {
                        stream.config = updated.config;
                        stream.subjects = updated.subjects;
                        stream.work_queue = updated.work_queue;
                        stream.max_messages = updated.max_messages;
                        stream.duplicate_window = updated.duplicate_window;
                        stream.info()
                    }
                    Err(e) => e,
                }
            }
            None => error(404, 10059, "stream not found"),
        },
        ["STREAM", "INFO", name] => js
            .streams
            .get(*name)
            .map_or_else(|| error(404, 10059, "stream not found"), Stream::info),
        ["STREAM", "DELETE", name] => match js.streams.remove(*name) {
            Some(_) => json!({ "success": true }),
            None => error(404, 10059, "stream not found"),
        },
        ["CONSUMER", "CREATE", stream_name, name, ..]
        | ["CONSUMER", "DURABLE", "CREATE", stream_name, name] => {
            match js.streams.get_mut(*stream_name) {
                None => error(404, 10059, "stream not found"),
                Some(stream) => {
                    let config = consumer_config(&body);
                    if config.get("ack_policy").and_then(Value::as_str) != Some("explicit") {
                        error(
                            400,
                            10000,
                            "the mock supports only explicit acknowledgement",
                        )
                    } else {
                        match stream.consumers.get(*name) {
                            Some(existing) if same_consumer(&existing.config, &config) => {
                                existing.info(stream_name, name, stream.pending_for(existing))
                            }
                            Some(_) => error(400, 10148, "consumer already exists"),
                            None => {
                                let consumer = new_consumer(stream, config);
                                let info =
                                    consumer.info(stream_name, name, stream.pending_for(&consumer));
                                stream.consumers.insert((*name).to_string(), consumer);
                                info
                            }
                        }
                    }
                }
            }
        }
        ["CONSUMER", "INFO", stream_name, name] => match js.streams.get(*stream_name) {
            None => error(404, 10059, "stream not found"),
            Some(stream) => match stream.consumers.get(*name) {
                Some(c) => c.info(stream_name, name, stream.pending_for(c)),
                None => error(404, 10014, "consumer not found"),
            },
        },
        ["CONSUMER", "DELETE", stream_name, name] => match js.streams.get_mut(*stream_name) {
            None => error(404, 10059, "stream not found"),
            Some(stream) => match stream.consumers.remove(*name) {
                Some(consumer) => {
                    let mut out = json_reply(reply, &json!({ "success": true }));
                    out.extend(
                        consumer
                            .pulls
                            .iter()
                            .map(|p| status(&p.reply, 409, "Consumer Deleted")),
                    );
                    return out;
                }
                None => error(404, 10014, "consumer not found"),
            },
        },
        ["CONSUMER", "MSG", "NEXT", stream_name, name] => {
            let Some(reply) = reply else {
                return Vec::new();
            };
            let consumer = js
                .streams
                .get_mut(*stream_name)
                .and_then(|s| s.consumers.get_mut(*name));
            let Some(consumer) = consumer else {
                return vec![status(reply, 503, "")];
            };
            let batch = body
                .get("batch")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1);
            let no_wait = body
                .get("no_wait")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let expires = match body.get("expires").and_then(Value::as_u64) {
                Some(n) if n > 0 => Instant::now() + Duration::from_nanos(n),
                _ if no_wait => Instant::now(),
                _ => Instant::now() + Duration::from_secs(3600),
            };
            consumer.pulls.push_back(Pull {
                reply: reply.to_string(),
                remaining: batch,
                expires,
                no_wait,
            });
            return Vec::new();
        }
        _ => error(400, 10003, "unknown or unsupported API in the mock"),
    };
    json_reply(reply, &value)
}

/// Expire unacknowledged deliveries and serve waiting pulls.
pub(super) fn tick(shared: &Shared) {
    let out = {
        let mut js = lock(&shared.js);
        let mut out = Vec::new();
        let now = Instant::now();
        for (stream_name, stream) in &mut js.streams {
            let messages = &stream.messages;
            for (consumer_name, consumer) in &mut stream.consumers {
                let expired: Vec<u64> = consumer
                    .pending
                    .iter()
                    .filter(|(_, p)| p.deadline <= now)
                    .map(|(s, _)| *s)
                    .collect();
                for sequence in expired {
                    let delivered = consumer
                        .pending
                        .remove(&sequence)
                        .map_or(0, |p| p.delivered);
                    let exhausted = consumer.max_deliver.is_some_and(|max| delivered >= max);
                    if !exhausted
                        && messages.contains_key(&sequence)
                        && !consumer.redeliver.contains(&sequence)
                    {
                        consumer.redeliver.push_back(sequence);
                    }
                }
                while let Some(pull) = consumer.pulls.front_mut() {
                    // The next message: a redelivery, or the next new one.
                    let next = loop {
                        if let Some(sequence) = consumer.redeliver.pop_front() {
                            if messages.contains_key(&sequence) {
                                break Some(sequence);
                            }
                            continue;
                        }
                        let found = messages
                            .range(consumer.next_sequence..)
                            .find(|(_, m)| {
                                consumer
                                    .filter
                                    .as_ref()
                                    .is_none_or(|f| subject_matches(f, &m.subject))
                            })
                            .map(|(s, _)| *s);
                        if let Some(sequence) = found {
                            consumer.next_sequence = sequence + 1;
                        }
                        break found;
                    };
                    let Some(sequence) = next else {
                        if pull.expires <= now {
                            let code = if pull.no_wait {
                                (404, "No Messages")
                            } else {
                                (408, "Request Timeout")
                            };
                            out.push(status(&pull.reply, code.0, code.1));
                            consumer.pulls.pop_front();
                            continue;
                        }
                        break;
                    };
                    let Some(message) = messages.get(&sequence) else {
                        continue;
                    };
                    let delivered = consumer.deliveries.entry(sequence).or_insert(0);
                    *delivered += 1;
                    let delivered = *delivered;
                    consumer.consumer_sequence += 1;
                    consumer.pending.insert(
                        sequence,
                        Pending {
                            delivered,
                            deadline: now + consumer.ack_wait,
                        },
                    );
                    let remaining_in_stream = messages.range(consumer.next_sequence..).count();
                    out.push(Outgoing {
                        subject: pull.reply.clone(),
                        shown_as: Some(message.subject.clone()),
                        reply: Some(format!(
                            "$JS.ACK.{stream_name}.{consumer_name}.{delivered}.{sequence}.{}.{}.{remaining_in_stream}",
                            consumer.consumer_sequence, message.time_nanos
                        )),
                        headers: message.headers.clone(),
                        payload: message.payload.clone(),
                    });
                    pull.remaining -= 1;
                    if pull.remaining == 0 {
                        consumer.pulls.pop_front();
                    }
                }
            }
        }
        out
    };
    send(shared, out);
}
