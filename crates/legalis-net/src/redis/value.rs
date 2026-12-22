//! The typed value model of RESP2 and RESP3 replies.

use super::error::ServerError;

/// One reply (or one element of an aggregate reply) as sent by the server.
///
/// RESP2 replies use [`Value::Nil`], [`Value::Simple`], [`Value::Bulk`],
/// [`Value::Integer`], [`Value::Array`] and [`Value::Error`] (inside
/// aggregates; a top-level error reply becomes an `Err`). RESP3 adds the
/// other variants. Attribute frames (`|`) are metadata about the next reply
/// and are skipped; push frames (`>`) appear only on a subscriber
/// connection.
///
/// ```
/// use legalis_net::redis::Value;
///
/// let v = Value::Array(vec![Value::Bulk(b"a".to_vec()), Value::Nil]);
/// assert_eq!(v.kind_name(), "array");
/// assert_eq!(Value::Integer(7).as_i64(), Some(7));
/// assert_eq!(Value::Bulk(b"x".to_vec()).as_bytes(), Some(&b"x"[..]));
/// ```
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Value {
    /// A missing value (RESP2 `$-1` / `*-1`, RESP3 `_`).
    Nil,
    /// A simple string (`+OK`).
    Simple(String),
    /// A binary-safe bulk string.
    Bulk(Vec<u8>),
    /// A signed 64-bit integer.
    Integer(i64),
    /// A double (RESP3 `,`), including infinities and NaN.
    Double(f64),
    /// A boolean (RESP3 `#`).
    Boolean(bool),
    /// An integer outside the 64-bit range, as its decimal digits (RESP3
    /// `(`).
    BigNumber(String),
    /// A verbatim string with its three-letter format (`txt`, `mkd`; RESP3
    /// `=`).
    Verbatim {
        /// The format, e.g. `txt`.
        format: String,
        /// The text.
        text: Vec<u8>,
    },
    /// An array.
    Array(Vec<Value>),
    /// A map, in the order sent (RESP3 `%`).
    Map(Vec<(Value, Value)>),
    /// A set, in the order sent (RESP3 `~`).
    Set(Vec<Value>),
    /// Out-of-band data (RESP3 `>`): pub/sub messages and invalidations.
    Push(Vec<Value>),
    /// An error reply nested inside an aggregate (for example one failed
    /// command of a `MULTI` / `EXEC` block).
    Error(ServerError),
}

impl Value {
    /// A short name of the variant, for error messages.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Simple(_) => "simple string",
            Self::Bulk(_) => "bulk string",
            Self::Integer(_) => "integer",
            Self::Double(_) => "double",
            Self::Boolean(_) => "boolean",
            Self::BigNumber(_) => "big number",
            Self::Verbatim { .. } => "verbatim string",
            Self::Array(_) => "array",
            Self::Map(_) => "map",
            Self::Set(_) => "set",
            Self::Push(_) => "push",
            Self::Error(_) => "error",
        }
    }

    /// Whether this is [`Value::Nil`].
    pub fn is_nil(&self) -> bool {
        matches!(self, Self::Nil)
    }

    /// The bytes of a bulk, simple or verbatim string.
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Bulk(data) => Some(data),
            Self::Simple(text) => Some(text.as_bytes()),
            Self::Verbatim { text, .. } => Some(text),
            _ => None,
        }
    }

    /// Consume a bulk, simple or verbatim string into its bytes.
    pub fn into_bytes(self) -> Option<Vec<u8>> {
        match self {
            Self::Bulk(data) | Self::Verbatim { text: data, .. } => Some(data),
            Self::Simple(text) => Some(text.into_bytes()),
            _ => None,
        }
    }

    /// A string value as UTF-8 text.
    pub fn as_str(&self) -> Option<&str> {
        self.as_bytes().and_then(|b| std::str::from_utf8(b).ok())
    }

    /// An integer, or a string holding a decimal integer (RESP2 has no
    /// other way to send some numbers).
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(n) => Some(*n),
            Self::Bulk(_) | Self::Simple(_) => parse_i64(self.as_bytes()?),
            _ => None,
        }
    }

    /// A double, an integer, or a string holding a decimal number.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Double(d) => Some(*d),
            #[allow(clippy::cast_precision_loss)]
            Self::Integer(n) => Some(*n as f64),
            Self::Bulk(_) | Self::Simple(_) => self.as_str()?.parse().ok(),
            _ => None,
        }
    }

    /// The elements of an array, set or push frame.
    pub fn as_slice(&self) -> Option<&[Value]> {
        match self {
            Self::Array(items) | Self::Set(items) | Self::Push(items) => Some(items),
            _ => None,
        }
    }

    /// Consume an array, set or push frame into its elements.
    pub fn into_vec(self) -> Option<Vec<Value>> {
        match self {
            Self::Array(items) | Self::Set(items) | Self::Push(items) => Some(items),
            _ => None,
        }
    }

    /// Key / value pairs of a RESP3 map, or of a RESP2 array of
    /// alternating keys and values (how `HGETALL` and `HELLO` answer in
    /// RESP2). `None` for an array of odd length or any other value.
    pub fn into_pairs(self) -> Option<Vec<(Value, Value)>> {
        match self {
            Self::Map(pairs) => Some(pairs),
            Self::Array(items) if items.len() % 2 == 0 => {
                let mut pairs = Vec::with_capacity(items.len() / 2);
                let mut iter = items.into_iter();
                while let (Some(k), Some(v)) = (iter.next(), iter.next()) {
                    pairs.push((k, v));
                }
                Some(pairs)
            }
            _ => None,
        }
    }
}

/// Parse a decimal `i64` strictly: an optional `-`, then digits.
pub(crate) fn parse_i64(bytes: &[u8]) -> Option<i64> {
    let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessors() {
        assert_eq!(Value::Bulk(b"-12".to_vec()).as_i64(), Some(-12));
        assert_eq!(Value::Bulk(b"+12".to_vec()).as_i64(), None);
        assert_eq!(Value::Bulk(b"1.5".to_vec()).as_f64(), Some(1.5));
        assert_eq!(Value::Simple("OK".into()).as_str(), Some("OK"));
        let pairs = Value::Array(vec![Value::Integer(1), Value::Integer(2)]).into_pairs();
        assert_eq!(pairs, Some(vec![(Value::Integer(1), Value::Integer(2))]));
        assert_eq!(Value::Array(vec![Value::Nil]).into_pairs(), None);
        assert_eq!(parse_i64(b"-"), None);
        assert_eq!(parse_i64(b"99999999999999999999"), None);
    }
}
