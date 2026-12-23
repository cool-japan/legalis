//! Property tests over every parser of the crate (test builds only).
//!
//! Each parser gets arbitrary bytes / text and mutations of valid
//! encodings (truncation, bit flips, edited length fields, duplicated and
//! dropped segments, inserted CR / LF / NUL and multibyte UTF-8). The
//! property is that the parser returns (`Ok` or a typed error) without
//! panicking, looping or allocating by an unchecked input length; where an
//! encoder exists, `decode(encode(x)) == x`.
//!
//! Failing inputs are kept by proptest under `proptest-regressions/` and as
//! named regression tests next to the fix.

mod binary;
mod der;
mod samples;
mod text;

use proptest::prelude::*;

/// One mutation of an encoding.
#[derive(Debug, Clone)]
pub(crate) enum Mutation {
    Truncate(usize),
    FlipBit(usize, u8),
    SetByte(usize, u8),
    /// Overwrite four bytes at an offset with a big-endian length.
    Length(usize, u32),
    Duplicate(usize, usize),
    Drop(usize, usize),
    Insert(usize, Vec<u8>),
}

/// Bytes that break text formats: CR, LF, NUL, a multibyte character, and
/// bytes that are not UTF-8 at all.
const INSERTS: &[&[u8]] = &[
    b"\r",
    b"\n",
    b"\r\n",
    b"\0",
    "\u{e9}".as_bytes(),
    "\u{1f600}".as_bytes(),
    &[0xff],
    &[0xc3],
    b"=",
    b" ",
];

pub(crate) fn mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        any::<usize>().prop_map(Mutation::Truncate),
        (any::<usize>(), 0u8..8).prop_map(|(i, b)| Mutation::FlipBit(i, b)),
        (any::<usize>(), any::<u8>()).prop_map(|(i, b)| Mutation::SetByte(i, b)),
        (
            any::<usize>(),
            prop_oneof![
                Just(0u32),
                Just(1),
                Just(u32::MAX),
                Just(0x8000_0000),
                Just(0xffff),
                any::<u32>()
            ]
        )
            .prop_map(|(i, v)| Mutation::Length(i, v)),
        (any::<usize>(), 1usize..64).prop_map(|(i, n)| Mutation::Duplicate(i, n)),
        (any::<usize>(), 1usize..64).prop_map(|(i, n)| Mutation::Drop(i, n)),
        (
            any::<usize>(),
            prop_oneof![
                proptest::sample::select(INSERTS).prop_map(<[u8]>::to_vec),
                proptest::collection::vec(any::<u8>(), 1..8)
            ]
        )
            .prop_map(|(i, b)| Mutation::Insert(i, b)),
    ]
}

/// Applies `mutations` to `input` (offsets taken modulo the length).
pub(crate) fn mutate(input: &[u8], mutations: &[Mutation]) -> Vec<u8> {
    let mut out = input.to_vec();
    for m in mutations {
        let len = out.len();
        let at = |i: usize| if len == 0 { 0 } else { i % len };
        match m {
            Mutation::Truncate(i) => out.truncate(at(*i)),
            Mutation::FlipBit(i, b) => {
                let i = at(*i);
                if let Some(x) = out.get_mut(i) {
                    *x ^= 1 << b;
                }
            }
            Mutation::SetByte(i, v) => {
                let i = at(*i);
                if let Some(x) = out.get_mut(i) {
                    *x = *v;
                }
            }
            Mutation::Length(i, v) => {
                let i = at(*i);
                for (k, b) in v.to_be_bytes().into_iter().enumerate() {
                    if let Some(x) = out.get_mut(i + k) {
                        *x = b;
                    }
                }
            }
            Mutation::Duplicate(i, n) => {
                let i = at(*i);
                let end = (i + n).min(len);
                let seg: Vec<u8> = out.get(i..end).map(<[u8]>::to_vec).unwrap_or_default();
                let tail = out.split_off(i);
                out.extend_from_slice(&seg);
                out.extend_from_slice(&tail);
            }
            Mutation::Drop(i, n) => {
                let i = at(*i);
                let end = (i + n).min(len);
                out.drain(i..end);
            }
            Mutation::Insert(i, bytes) => {
                let i = if len == 0 { 0 } else { i % (len + 1) };
                let tail = out.split_off(i);
                out.extend_from_slice(bytes);
                out.extend_from_slice(&tail);
            }
        }
    }
    out
}

/// Up to four mutations.
pub(crate) fn mutations() -> impl Strategy<Value = Vec<Mutation>> {
    proptest::collection::vec(mutation(), 1..4)
}

/// Arbitrary bytes, up to 2 KiB.
pub(crate) fn bytes() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..2048)
}

/// A 4-byte magic and a version byte followed by arbitrary bytes, so that
/// the body parsers of the versioned formats are reached.
pub(crate) fn framed(magic: [u8; 4]) -> impl Strategy<Value = Vec<u8>> {
    (prop_oneof![Just(1u8), Just(2u8), any::<u8>()], bytes()).prop_map(move |(v, body)| {
        let mut out = magic.to_vec();
        out.push(v);
        out.extend_from_slice(&body);
        out
    })
}

/// Lossy text of mutated bytes (for text parsers).
pub(crate) fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The sweep's configuration: proptest's default of 256 cases, raised for
/// a deeper run with the `PROPTEST_CASES` environment variable.
pub(crate) fn config() -> ProptestConfig {
    ProptestConfig::default()
}
