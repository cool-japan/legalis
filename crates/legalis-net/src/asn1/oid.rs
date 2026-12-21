//! OBJECT IDENTIFIER contents: validation, construction from arcs, and
//! dotted-decimal display.

use std::fmt;

/// An OBJECT IDENTIFIER, held as its DER contents octets.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Oid(Vec<u8>);

impl Oid {
    pub(crate) fn from_content(content: &[u8]) -> Self {
        Self(content.to_vec())
    }

    /// Parse dotted-decimal text such as `1.2.840.113549`.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let arcs = text
            .split('.')
            .map(|arc| {
                if arc.is_empty() || !arc.bytes().all(|b| b.is_ascii_digit()) {
                    None
                } else {
                    arc.parse::<u64>().ok()
                }
            })
            .collect::<Option<Vec<u64>>>()?;
        oid_from_arcs(&arcs).map(Self)
    }

    pub(crate) fn content(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&dotted(&self.0))
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({self})")
    }
}

/// Whether `content` is a well-formed OBJECT IDENTIFIER encoding:
/// non-empty, minimal base-128 groups, last group terminated, each arc
/// within `u64`.
pub(crate) fn is_valid_oid(content: &[u8]) -> bool {
    if content.is_empty() || content.last().is_some_and(|b| b & 0x80 != 0) {
        return false;
    }
    let mut group_start = true;
    let mut group_len = 0;
    for &b in content {
        if group_start && b == 0x80 {
            return false;
        }
        group_len += 1;
        if group_len > 9 {
            return false;
        }
        group_start = b & 0x80 == 0;
        if group_start {
            group_len = 0;
        }
    }
    true
}

/// The DER contents octets of the OID with these arcs; `None` if the first
/// two arcs are invalid.
pub(crate) fn oid_from_arcs(arcs: &[u64]) -> Option<Vec<u8>> {
    let (&first, rest) = arcs.split_first()?;
    let (&second, rest) = rest.split_first()?;
    if first > 2 || (first < 2 && second >= 40) {
        return None;
    }
    let mut out = Vec::new();
    let head = first.checked_mul(40)?.checked_add(second)?;
    push_base128(&mut out, head);
    for &arc in rest {
        push_base128(&mut out, arc);
    }
    Some(out)
}

fn push_base128(out: &mut Vec<u8>, mut value: u64) {
    let mut groups = vec![(value & 0x7f) as u8];
    value >>= 7;
    while value > 0 {
        groups.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.extend(groups.iter().rev());
}

/// Dotted-decimal text of OID contents (best effort for malformed input).
pub(crate) fn dotted(content: &[u8]) -> String {
    let mut arcs: Vec<u64> = Vec::new();
    let mut value: u64 = 0;
    for &b in content {
        value = (value << 7) | u64::from(b & 0x7f);
        if b & 0x80 == 0 {
            if arcs.is_empty() {
                let (first, second) = match value {
                    0..=39 => (0, value),
                    40..=79 => (1, value - 40),
                    _ => (2, value - 80),
                };
                arcs.push(first);
                arcs.push(second);
            } else {
                arcs.push(value);
            }
            value = 0;
        }
    }
    arcs.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let rsa = oid_from_arcs(&[1, 2, 840, 113_549]);
        assert_eq!(
            rsa.as_deref(),
            Some(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d][..])
        );
        assert_eq!(
            dotted(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d]),
            "1.2.840.113549"
        );
        assert_eq!(
            Oid::parse("2.16.840.1.101.3.4.2.1").map(|o| o.to_string()),
            Some("2.16.840.1.101.3.4.2.1".to_string())
        );
        assert!(Oid::parse("1.40.1").is_none());
        assert!(Oid::parse("1..2").is_none());
        assert!(Oid::parse("x").is_none());
        assert!(is_valid_oid(&[0x2a, 0x03]));
        assert!(!is_valid_oid(&[]));
        assert!(!is_valid_oid(&[0x2a, 0x86]));
        assert!(!is_valid_oid(&[0x2a, 0x80, 0x01]));
    }
}
