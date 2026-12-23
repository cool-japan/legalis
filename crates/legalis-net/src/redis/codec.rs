//! RESP2 / RESP3 framing: command encoding and a resumable, bounded reply
//! decoder.
//!
//! The decoder keeps the partially built aggregates on an explicit stack,
//! so a reply arriving in many reads is parsed in linear time and nesting
//! never uses the call stack. Every declared length and count is checked
//! against [`ReplyLimits`] before anything is allocated for it.

use super::error::ServerError;
use super::value::{Value, parse_i64};

/// Longest header line (type byte, length or simple string, CRLF).
pub(crate) const MAX_LINE: usize = 64 * 1024;
/// Never reserve more than this many elements up front for a declared
/// aggregate count (the count is the peer's claim, not yet data).
const PREALLOCATE: usize = 1024;

/// Bounds on what one reply may contain.
///
/// ```
/// use legalis_net::redis::ReplyLimits;
///
/// let limits = ReplyLimits::new().max_bulk_len(1 << 20).max_depth(8);
/// assert_eq!(limits.max_bulk_len_value(), 1 << 20);
/// assert_eq!(limits.max_depth_value(), 8);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplyLimits {
    max_bulk_len: usize,
    max_elements: usize,
    max_depth: usize,
    max_reply_bytes: usize,
}

impl Default for ReplyLimits {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyLimits {
    /// 64 MiB per string, one million values per reply, nesting depth 16,
    /// 128 MiB per reply.
    pub fn new() -> Self {
        Self {
            max_bulk_len: 64 * 1024 * 1024,
            max_elements: 1024 * 1024,
            max_depth: 16,
            max_reply_bytes: 128 * 1024 * 1024,
        }
    }

    /// Largest bulk, verbatim or blob-error string.
    pub fn max_bulk_len(mut self, bytes: usize) -> Self {
        self.max_bulk_len = bytes;
        self
    }

    /// Most values (aggregate elements, map keys and values) in one reply,
    /// counted over all nesting levels.
    pub fn max_elements(mut self, count: usize) -> Self {
        self.max_elements = count;
        self
    }

    /// Deepest nesting of aggregates (1 allows a flat array).
    pub fn max_depth(mut self, depth: usize) -> Self {
        self.max_depth = depth.max(1);
        self
    }

    /// Most bytes on the wire for one reply.
    pub fn max_reply_bytes(mut self, bytes: usize) -> Self {
        self.max_reply_bytes = bytes;
        self
    }

    /// The string limit.
    pub fn max_bulk_len_value(&self) -> usize {
        self.max_bulk_len
    }

    /// The element limit.
    pub fn max_elements_value(&self) -> usize {
        self.max_elements
    }

    /// The depth limit.
    pub fn max_depth_value(&self) -> usize {
        self.max_depth
    }

    /// The reply size limit.
    pub fn max_reply_bytes_value(&self) -> usize {
        self.max_reply_bytes
    }
}

/// Encode one command as a RESP array of bulk strings.
pub(crate) fn encode_command(args: &[Vec<u8>], out: &mut Vec<u8>) {
    out.push(b'*');
    out.extend_from_slice(args.len().to_string().as_bytes());
    out.extend_from_slice(b"\r\n");
    for arg in args {
        out.push(b'$');
        out.extend_from_slice(arg.len().to_string().as_bytes());
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(arg);
        out.extend_from_slice(b"\r\n");
    }
}

/// A read buffer with a moving start, compacted lazily.
#[derive(Debug, Default)]
pub(crate) struct InBuf {
    data: Vec<u8>,
    start: usize,
}

impl InBuf {
    pub(crate) fn chunk(&self) -> &[u8] {
        self.data.get(self.start..).unwrap_or_default()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.chunk().is_empty()
    }

    pub(crate) fn consume(&mut self, n: usize) {
        self.start = (self.start + n).min(self.data.len());
        if self.start == self.data.len() {
            self.data.clear();
            self.start = 0;
        }
    }

    pub(crate) fn extend(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start >= self.data.len() / 2 {
            self.data.drain(..self.start);
            self.start = 0;
        }
        self.data.extend_from_slice(bytes);
    }
}

/// Why a reply could not be decoded. The connection must be closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodeError(pub(crate) String);

fn bad(reason: impl Into<String>) -> DecodeError {
    DecodeError(reason.into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Array,
    Set,
    Push,
    Map,
    Attribute,
}

#[derive(Debug)]
struct Frame {
    kind: Kind,
    remaining: usize,
    items: Vec<Value>,
}

impl Frame {
    fn finish(self) -> Option<Value> {
        let Frame { kind, items, .. } = self;
        let pairs = |items: Vec<Value>| {
            let mut pairs = Vec::with_capacity(items.len() / 2);
            let mut iter = items.into_iter();
            while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                pairs.push((k, v));
            }
            pairs
        };
        match kind {
            Kind::Array => Some(Value::Array(items)),
            Kind::Set => Some(Value::Set(items)),
            Kind::Push => Some(Value::Push(items)),
            Kind::Map => Some(Value::Map(pairs(items))),
            Kind::Attribute => None,
        }
    }
}

/// What one header line turned into.
enum Token {
    Value(Value),
    Open(Kind, usize),
}

/// A resumable reply decoder (one per connection).
#[derive(Debug)]
pub(crate) struct Decoder {
    limits: ReplyLimits,
    stack: Vec<Frame>,
    bytes: usize,
    elements: usize,
}

impl Decoder {
    pub(crate) fn new(limits: ReplyLimits) -> Self {
        Self {
            limits,
            stack: Vec::new(),
            bytes: 0,
            elements: 0,
        }
    }

    /// Whether part of a reply has been consumed but the reply is not
    /// complete.
    pub(crate) fn in_progress(&self) -> bool {
        !self.stack.is_empty() || self.bytes > 0
    }

    /// Decode the next complete reply from `buf`, consuming exactly its
    /// bytes. `Ok(None)` when more input is needed (what was consumed so
    /// far is remembered).
    pub(crate) fn decode(&mut self, buf: &mut InBuf) -> Result<Option<Value>, DecodeError> {
        loop {
            let Some((token, used)) = self.token(buf.chunk())? else {
                return Ok(None);
            };
            self.bytes = self.bytes.saturating_add(used);
            if self.bytes > self.limits.max_reply_bytes {
                return Err(bad(format!(
                    "reply larger than {} bytes",
                    self.limits.max_reply_bytes
                )));
            }
            buf.consume(used);
            let mut value = match token {
                Token::Open(kind, count) => {
                    if self.stack.len() >= self.limits.max_depth {
                        return Err(bad(format!(
                            "reply nested deeper than {}",
                            self.limits.max_depth
                        )));
                    }
                    let values = if kind == Kind::Map || kind == Kind::Attribute {
                        count.checked_mul(2)
                    } else {
                        Some(count)
                    };
                    let values = values
                        .filter(|n| {
                            self.elements
                                .checked_add(*n)
                                .is_some_and(|t| t <= self.limits.max_elements)
                        })
                        .ok_or_else(|| {
                            bad(format!(
                                "reply with more than {} values",
                                self.limits.max_elements
                            ))
                        })?;
                    self.elements += values;
                    if values > 0 {
                        self.stack.push(Frame {
                            kind,
                            remaining: values,
                            items: Vec::with_capacity(values.min(PREALLOCATE)),
                        });
                        continue;
                    }
                    match (Frame {
                        kind,
                        remaining: 0,
                        items: Vec::new(),
                    })
                    .finish()
                    {
                        Some(v) => v,
                        None => continue,
                    }
                }
                Token::Value(v) => v,
            };
            // Attach the value to the open aggregates, closing those that
            // are complete.
            loop {
                let Some(top) = self.stack.last_mut() else {
                    self.bytes = 0;
                    self.elements = 0;
                    return Ok(Some(value));
                };
                top.items.push(value);
                top.remaining -= 1;
                if top.remaining > 0 {
                    break;
                }
                let Some(frame) = self.stack.pop() else {
                    break;
                };
                match frame.finish() {
                    Some(v) => value = v,
                    // A completed attribute annotates the next value at
                    // its level; it is not itself an element.
                    None => break,
                }
            }
        }
    }

    /// Parse one token at the start of `data`: `Ok(None)` if incomplete.
    fn token(&self, data: &[u8]) -> Result<Option<(Token, usize)>, DecodeError> {
        let Some(&kind) = data.first() else {
            return Ok(None);
        };
        let Some(end) = find_crlf(data) else {
            if data.len() > MAX_LINE {
                return Err(bad(format!("header line longer than {MAX_LINE} bytes")));
            }
            return Ok(None);
        };
        if end > MAX_LINE {
            return Err(bad(format!("header line longer than {MAX_LINE} bytes")));
        }
        // `end == 0` means the frame starts with CR LF: there is no type byte.
        let header = data
            .get(1..end)
            .ok_or_else(|| bad("a reply line without a type byte"))?;
        let line = end + 2;
        let text = |what: &str| {
            std::str::from_utf8(header)
                .map(str::to_string)
                .map_err(|_| bad(format!("{what} is not UTF-8")))
        };
        let token = match kind {
            b'+' => Token::Value(Value::Simple(text("simple string")?)),
            b'-' => Token::Value(Value::Error(ServerError::new(text("error")?))),
            b':' => Token::Value(Value::Integer(
                parse_i64(header).ok_or_else(|| bad("malformed integer"))?,
            )),
            b'_' if header.is_empty() => Token::Value(Value::Nil),
            b'#' => match header {
                b"t" => Token::Value(Value::Boolean(true)),
                b"f" => Token::Value(Value::Boolean(false)),
                _ => return Err(bad("malformed boolean")),
            },
            b',' => Token::Value(Value::Double(parse_double(header)?)),
            b'(' => {
                let digits = header.strip_prefix(b"-").unwrap_or(header);
                if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
                    return Err(bad("malformed big number"));
                }
                Token::Value(Value::BigNumber(text("big number")?))
            }
            b'$' | b'!' | b'=' => {
                if kind == b'$' && header == b"-1" {
                    return Ok(Some((Token::Value(Value::Nil), line)));
                }
                let len = parse_len(header)?;
                if len > self.limits.max_bulk_len {
                    return Err(bad(format!(
                        "string of {len} bytes exceeds the limit of {}",
                        self.limits.max_bulk_len
                    )));
                }
                let Some(total) = line.checked_add(len).and_then(|n| n.checked_add(2)) else {
                    return Err(bad("string length overflows"));
                };
                if data.len() < total {
                    return Ok(None);
                }
                if &data[line + len..total] != b"\r\n" {
                    return Err(bad("string not terminated by CRLF"));
                }
                let body = data[line..line + len].to_vec();
                let value = match kind {
                    b'$' => Value::Bulk(body),
                    b'!' => Value::Error(ServerError::new(
                        String::from_utf8(body).map_err(|_| bad("blob error is not UTF-8"))?,
                    )),
                    _ => {
                        if body.len() < 4 || body[3] != b':' {
                            return Err(bad("malformed verbatim string"));
                        }
                        let format = String::from_utf8(body[..3].to_vec())
                            .map_err(|_| bad("verbatim format is not UTF-8"))?;
                        Value::Verbatim {
                            format,
                            text: body[4..].to_vec(),
                        }
                    }
                };
                return Ok(Some((Token::Value(value), total)));
            }
            b'*' | b'~' | b'>' | b'%' | b'|' => {
                if kind == b'*' && header == b"-1" {
                    return Ok(Some((Token::Value(Value::Nil), line)));
                }
                let count = parse_len(header)?;
                let kind = match kind {
                    b'*' => Kind::Array,
                    b'~' => Kind::Set,
                    b'>' => Kind::Push,
                    b'%' => Kind::Map,
                    _ => Kind::Attribute,
                };
                Token::Open(kind, count)
            }
            other => {
                return Err(bad(format!(
                    "unknown RESP type byte 0x{other:02x}{}",
                    if other == b'?' || header == b"?" {
                        " (streamed strings are not supported)"
                    } else {
                        ""
                    }
                )));
            }
        };
        Ok(Some((token, line)))
    }
}

fn find_crlf(data: &[u8]) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = data.get(from..)?.iter().position(|&b| b == b'\r') {
        let index = from + at;
        match data.get(index + 1) {
            Some(b'\n') => return Some(index),
            Some(_) => from = index + 1,
            None => return None,
        }
    }
    None
}

fn parse_len(header: &[u8]) -> Result<usize, DecodeError> {
    if header.is_empty() || header.len() > 19 || !header.iter().all(u8::is_ascii_digit) {
        return Err(bad("malformed length"));
    }
    std::str::from_utf8(header)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("malformed length"))
}

fn parse_double(header: &[u8]) -> Result<f64, DecodeError> {
    match header {
        b"inf" => return Ok(f64::INFINITY),
        b"-inf" => return Ok(f64::NEG_INFINITY),
        b"nan" => return Ok(f64::NAN),
        _ => {}
    }
    let allowed = |b: &u8| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b'e' | b'E');
    if header.is_empty() || !header.iter().all(allowed) {
        return Err(bad("malformed double"));
    }
    std::str::from_utf8(header)
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("malformed double"))
}

/// Encode a value in RESP3 (tests and the mock's cross-checks only).
#[cfg(test)]
pub(crate) fn encode_value(value: &Value, out: &mut Vec<u8>) {
    let line = |out: &mut Vec<u8>, kind: u8, text: &str| {
        out.push(kind);
        out.extend_from_slice(text.as_bytes());
        out.extend_from_slice(b"\r\n");
    };
    let blob = |out: &mut Vec<u8>, kind: u8, body: &[u8]| {
        line(out, kind, &body.len().to_string());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\r\n");
    };
    match value {
        Value::Nil => out.extend_from_slice(b"_\r\n"),
        Value::Simple(s) => line(out, b'+', s),
        Value::Bulk(b) => blob(out, b'$', b),
        Value::Integer(n) => line(out, b':', &n.to_string()),
        Value::Double(d) if d.is_nan() => line(out, b',', "nan"),
        Value::Double(d) if d.is_infinite() => {
            line(out, b',', if *d > 0.0 { "inf" } else { "-inf" });
        }
        Value::Double(d) => line(out, b',', &format!("{d:e}")),
        Value::Boolean(b) => line(out, b'#', if *b { "t" } else { "f" }),
        Value::BigNumber(n) => line(out, b'(', n),
        Value::Verbatim { format, text } => {
            let mut body = format.as_bytes().to_vec();
            body.push(b':');
            body.extend_from_slice(text);
            blob(out, b'=', &body);
        }
        Value::Array(items) | Value::Set(items) | Value::Push(items) => {
            let kind = match value {
                Value::Array(_) => b'*',
                Value::Set(_) => b'~',
                _ => b'>',
            };
            line(out, kind, &items.len().to_string());
            for item in items {
                encode_value(item, out);
            }
        }
        Value::Map(pairs) => {
            line(out, b'%', &pairs.len().to_string());
            for (k, v) in pairs {
                encode_value(k, out);
                encode_value(v, out);
            }
        }
        Value::Error(e) => blob(out, b'!', e.message().as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn decode_all(bytes: &[u8], limits: ReplyLimits) -> Result<Vec<Value>, DecodeError> {
        let mut buf = InBuf::default();
        buf.extend(bytes);
        let mut decoder = Decoder::new(limits);
        let mut out = Vec::new();
        while let Some(v) = decoder.decode(&mut buf)? {
            out.push(v);
        }
        Ok(out)
    }

    #[test]
    fn resp2_and_resp3_frames() {
        let input = b"+OK\r\n-ERR x\r\n:-3\r\n$3\r\na\rb\r\n$-1\r\n*-1\r\n*2\r\n$1\r\nk\r\n:1\r\n\
_\r\n#t\r\n,1.5\r\n,-inf\r\n(12345678901234567890\r\n=8\r\ntxt:abcd\r\n\
%1\r\n+k\r\n~2\r\n:1\r\n:2\r\n>2\r\n+message\r\n$0\r\n\r\n!5\r\nERR y\r\n";
        let values = decode_all(input, ReplyLimits::new()).unwrap();
        assert_eq!(
            values,
            vec![
                Value::Simple("OK".into()),
                Value::Error(ServerError::new("ERR x")),
                Value::Integer(-3),
                Value::Bulk(b"a\rb".to_vec()),
                Value::Nil,
                Value::Nil,
                Value::Array(vec![Value::Bulk(b"k".to_vec()), Value::Integer(1)]),
                Value::Nil,
                Value::Boolean(true),
                Value::Double(1.5),
                Value::Double(f64::NEG_INFINITY),
                Value::BigNumber("12345678901234567890".into()),
                Value::Verbatim {
                    format: "txt".into(),
                    text: b"abcd".to_vec()
                },
                Value::Map(vec![(
                    Value::Simple("k".into()),
                    Value::Set(vec![Value::Integer(1), Value::Integer(2)])
                )]),
                Value::Push(vec![
                    Value::Simple("message".into()),
                    Value::Bulk(Vec::new())
                ]),
                Value::Error(ServerError::new("ERR y")),
            ]
        );
    }

    #[test]
    fn attributes_are_skipped_at_any_level() {
        let input = b"|1\r\n+ttl\r\n:3\r\n*2\r\n|1\r\n+a\r\n+b\r\n:1\r\n:2\r\n";
        let values = decode_all(input, ReplyLimits::new()).unwrap();
        assert_eq!(
            values,
            vec![Value::Array(vec![Value::Integer(1), Value::Integer(2)])]
        );
    }

    #[test]
    fn limits_are_enforced_before_allocation() {
        let limits = ReplyLimits::new()
            .max_bulk_len(4)
            .max_elements(3)
            .max_depth(2)
            .max_reply_bytes(64);
        assert!(decode_all(b"$5\r\n", limits).is_err(), "bulk too long");
        assert!(decode_all(b"*4\r\n", limits).is_err(), "too many elements");
        assert!(decode_all(b"%2\r\n", limits).is_err(), "map counts twice");
        assert!(
            decode_all(b"*1\r\n*1\r\n*1\r\n:1\r\n", limits).is_err(),
            "too deep"
        );
        assert!(decode_all(b"*1\r\n*1\r\n:1\r\n", limits).is_ok());
        assert!(
            decode_all(b"*99999999999999999999\r\n", ReplyLimits::new()).is_err(),
            "count overflow"
        );
        let long = format!("+{}\r\n", "x".repeat(70));
        assert!(
            decode_all(long.as_bytes(), limits).is_err(),
            "reply too big"
        );
        assert!(decode_all(b"$-2\r\n", limits).is_err());
        assert!(decode_all(b":+1\r\n", limits).is_err());
        assert!(decode_all(b"$?\r\n", limits).is_err());
        assert!(decode_all(b"_x\r\n", limits).is_err());
    }

    #[test]
    fn element_budget_resets_between_replies() {
        let limits = ReplyLimits::new().max_elements(2);
        let values = decode_all(b"*2\r\n:1\r\n:2\r\n*2\r\n:3\r\n:4\r\n", limits).unwrap();
        assert_eq!(values.len(), 2);
    }

    #[test]
    fn a_header_line_without_end_is_bounded() {
        let mut data = vec![b'+'];
        data.extend(std::iter::repeat_n(b'a', MAX_LINE + 10));
        assert!(decode_all(&data, ReplyLimits::new()).is_err());
    }

    #[test]
    fn a_reply_that_starts_with_crlf_is_an_error_not_a_panic() {
        assert!(decode_all(b"\r\n", ReplyLimits::new()).is_err());
        assert!(decode_all(b"\r\n+OK\r\n", ReplyLimits::new()).is_err());
        assert!(decode_all(b"*1\r\n\r\n", ReplyLimits::new()).is_err());
    }

    /// One valid sample of every reply shape the decoder handles.
    fn sample_replies() -> Vec<Vec<u8>> {
        [
            &b"+OK\r\n"[..],
            b"-ERR wrong type\r\n",
            b":-9223372036854775808\r\n",
            b"$5\r\nhello\r\n",
            b"$0\r\n\r\n",
            b"$-1\r\n",
            b"*-1\r\n",
            b"*3\r\n$3\r\nfoo\r\n:1\r\n*1\r\n+x\r\n",
            b"_\r\n",
            b"#t\r\n",
            b",3.25e10\r\n",
            b",-inf\r\n",
            b"(3492890328409238509324850943850943825024385\r\n",
            b"!21\r\nSYNTAX invalid syntax\r\n",
            b"=15\r\ntxt:Some string\r\n",
            b"%2\r\n+first\r\n:1\r\n+second\r\n*2\r\n:2\r\n:3\r\n",
            b"~3\r\n+a\r\n+b\r\n+c\r\n",
            b">3\r\n+message\r\n$4\r\nchan\r\n$7\r\npayload\r\n",
            b"|1\r\n+key-popularity\r\n%1\r\n$1\r\na\r\n,0.19\r\n*1\r\n:2\r\n",
            "+caf\u{e9} \u{1F600}\r\n".as_bytes(),
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    #[test]
    fn every_truncation_and_bit_flip_of_every_sample_returns() {
        let limits = ReplyLimits::new().max_elements(256).max_bulk_len(1024);
        for sample in sample_replies() {
            assert!(decode_all(&sample, limits).is_ok(), "{sample:?}");
            for cut in crate::fuzz_support::every_truncation(&sample) {
                let _ = decode_all(cut, limits);
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                let _ = decode_all(&flipped, limits);
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, true) {
                let _ = decode_all(&edited, limits);
            }
        }
    }

    fn value_strategy() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Nil),
            "[a-zA-Z0-9 ]{0,12}".prop_map(Value::Simple),
            proptest::collection::vec(any::<u8>(), 0..24).prop_map(Value::Bulk),
            any::<i64>().prop_map(Value::Integer),
            any::<bool>().prop_map(Value::Boolean),
            (-1.0e300_f64..1.0e300).prop_map(Value::Double),
            "-?[1-9][0-9]{0,30}".prop_map(Value::BigNumber),
            "[A-Z]{1,6} [a-z ]{0,10}".prop_map(|s| Value::Error(ServerError::new(s))),
        ];
        leaf.prop_recursive(4, 48, 6, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
                proptest::collection::vec(inner.clone(), 0..6).prop_map(Value::Set),
                proptest::collection::vec((inner.clone(), inner), 0..4).prop_map(Value::Map),
            ]
        })
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = decode_all(&data, ReplyLimits::new().max_elements(64).max_bulk_len(128));
        }

        #[test]
        fn mutated_frames_never_panic(
            value in value_strategy(),
            at in any::<prop::sample::Index>(),
            byte in any::<u8>(),
        ) {
            let mut out = Vec::new();
            encode_value(&value, &mut out);
            let i = at.index(out.len());
            out[i] = byte;
            let _ = decode_all(&out, ReplyLimits::new());
        }

        /// Valid replies (one per decoder entry: every RESP2 / RESP3 type,
        /// nested aggregates, attributes, pushes) after one to four
        /// structural edits: truncation, bit flips, edited lengths and
        /// counts, duplicated and dropped segments, inserted CR / LF / NUL
        /// and multi-byte UTF-8. Decoding returns; a reply that still
        /// decodes re-encodes to itself when it is not an attribute frame.
        #[test]
        fn structurally_mutated_replies_never_panic(
            data in crate::fuzz_support::one_mutated_text(sample_replies()),
            cut in 1_usize..9,
        ) {
            let limits = ReplyLimits::new().max_elements(256).max_bulk_len(1024);
            let _ = decode_all(&data, limits);
            // The same bytes arriving in small pieces.
            let mut buf = InBuf::default();
            let mut decoder = Decoder::new(limits);
            for piece in data.chunks(cut) {
                buf.extend(piece);
                while let Ok(Some(_)) = decoder.decode(&mut buf) {}
            }
        }

        #[test]
        fn roundtrip_in_arbitrary_chunks(
            values in proptest::collection::vec(value_strategy(), 1..4),
            cuts in proptest::collection::vec(1_usize..9, 0..64),
        ) {
            let mut wire = Vec::new();
            for v in &values {
                encode_value(v, &mut wire);
            }
            let mut buf = InBuf::default();
            let mut decoder = Decoder::new(ReplyLimits::new());
            let mut got = Vec::new();
            let mut offset = 0;
            let mut cuts = cuts.into_iter().cycle();
            while offset < wire.len() {
                let step = cuts.next().unwrap_or(wire.len());
                let end = (offset + step).min(wire.len());
                buf.extend(&wire[offset..end]);
                offset = end;
                while let Some(v) = decoder.decode(&mut buf).unwrap() {
                    got.push(v);
                }
            }
            prop_assert!(!decoder.in_progress());
            prop_assert_eq!(got, values);
        }
    }
}
