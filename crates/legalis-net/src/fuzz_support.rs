//! Mutations of valid encodings for the property tests of every parser of
//! peer input in this crate (tests only).
//!
//! A property test that draws only arbitrary bytes rarely gets past the
//! first length check. These strategies start from a valid encoding (made
//! by the crate's own encoder or mock) and apply one to four edits: a
//! truncation, single bit flips, a byte overwritten, length-like fields
//! edited (binary: big-endian 0, 1, -1, maximum and off-by-one values and
//! varint bytes; text: decimal 0, 1, -1, huge, overflowing), a segment
//! duplicated or dropped, and CR / LF / NUL / multi-byte UTF-8 inserted.
//! The deterministic helpers ([`every_truncation`], [`every_bit_flip`])
//! cover small frames exhaustively.

// Which helpers a build uses depends on the enabled protocol features.
#![allow(dead_code)]

use proptest::prelude::*;

/// Byte strings inserted into text protocols: line breaks, NUL, a lone
/// CR, the start of multi-byte UTF-8, a whole four-byte character, invalid
/// UTF-8, and separators.
const INSERTS: &[&[u8]] = &[
    b"\r",
    b"\n",
    b"\r\n",
    b"\0",
    b"\xc3",
    "\u{e9}".as_bytes(),
    "\u{1F600}".as_bytes(),
    b"\xff\xfe",
    b" ",
    b":",
    b",",
    b"\t",
];

/// Decimal numbers that stress length and count fields of text protocols.
const DECIMALS: &[&[u8]] = &[
    b"0",
    b"1",
    b"-1",
    b"-0",
    b"+1",
    b"65535",
    b"2147483647",
    b"2147483648",
    b"4294967295",
    b"4294967296",
    b"9223372036854775807",
    b"9223372036854775808",
    b"18446744073709551616",
    b"99999999999999999999999",
];

/// Big-endian / varint encodings that stress binary length fields.
fn binary_fields() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for v in [0_i16, 1, -1, -2, i16::MAX, i16::MIN, 0x7ffe] {
        out.push(v.to_be_bytes().to_vec());
    }
    for v in [
        0_i32,
        1,
        -1,
        -2,
        i32::MAX,
        i32::MIN,
        0x7fff_fffe,
        0x0100_0000,
    ] {
        out.push(v.to_be_bytes().to_vec());
    }
    for v in [0_i64, -1, i64::MAX, i64::MIN] {
        out.push(v.to_be_bytes().to_vec());
    }
    // Varints: zero, one, a maximal single byte, a continuation that never
    // ends, and over-long encodings.
    out.push(vec![0x00]);
    out.push(vec![0x01]);
    out.push(vec![0x7f]);
    out.push(vec![0x80]);
    out.push(vec![0xff, 0xff, 0xff, 0xff, 0x7f]);
    out.push(vec![0xff; 11]);
    out.push(vec![0x80, 0x80, 0x80, 0x80, 0x80, 0x01]);
    out
}

/// One edit.
#[derive(Debug, Clone)]
enum Edit {
    Truncate(prop::sample::Index),
    FlipBit(prop::sample::Index, u8),
    SetByte(prop::sample::Index, u8),
    Overwrite(prop::sample::Index, Vec<u8>),
    Insert(prop::sample::Index, Vec<u8>),
    Duplicate(prop::sample::Index, prop::sample::Index),
    Drop(prop::sample::Index, prop::sample::Index),
}

fn apply(data: &mut Vec<u8>, edit: &Edit) {
    let len = data.len();
    match edit {
        Edit::Truncate(at) => {
            if len > 0 {
                data.truncate(at.index(len));
            }
        }
        Edit::FlipBit(at, bit) => {
            if len > 0 {
                let i = at.index(len);
                data[i] ^= 1 << (bit % 8);
            }
        }
        Edit::SetByte(at, byte) => {
            if len > 0 {
                let i = at.index(len);
                data[i] = *byte;
            }
        }
        Edit::Overwrite(at, bytes) => {
            let i = if len == 0 { 0 } else { at.index(len) };
            let end = (i + bytes.len()).min(len);
            data.splice(i..end, bytes.iter().copied());
        }
        Edit::Insert(at, bytes) => {
            let i = at.index(len + 1);
            data.splice(i..i, bytes.iter().copied());
        }
        Edit::Duplicate(a, b) => {
            if len > 0 {
                let (x, y) = (a.index(len), b.index(len));
                let (start, end) = (x.min(y), x.max(y) + 1);
                let segment = data[start..end].to_vec();
                data.splice(end..end, segment);
            }
        }
        Edit::Drop(a, b) => {
            if len > 0 {
                let (x, y) = (a.index(len), b.index(len));
                data.drain(x.min(y)..=x.max(y));
            }
        }
    }
}

fn edit(text: bool) -> BoxedStrategy<Edit> {
    let fields: Vec<Vec<u8>> = if text {
        DECIMALS.iter().map(|d| d.to_vec()).collect()
    } else {
        binary_fields()
    };
    let inserts: Vec<Vec<u8>> = INSERTS.iter().map(|d| d.to_vec()).collect();
    prop_oneof![
        any::<prop::sample::Index>().prop_map(Edit::Truncate),
        (any::<prop::sample::Index>(), any::<u8>()).prop_map(|(i, b)| Edit::FlipBit(i, b)),
        (any::<prop::sample::Index>(), any::<u8>()).prop_map(|(i, b)| Edit::SetByte(i, b)),
        (
            any::<prop::sample::Index>(),
            prop::sample::select(fields.clone())
        )
            .prop_map(|(i, f)| Edit::Overwrite(i, f)),
        (any::<prop::sample::Index>(), prop::sample::select(fields))
            .prop_map(|(i, f)| Edit::Insert(i, f)),
        (any::<prop::sample::Index>(), prop::sample::select(inserts))
            .prop_map(|(i, f)| Edit::Insert(i, f)),
        (any::<prop::sample::Index>(), any::<prop::sample::Index>())
            .prop_map(|(a, b)| Edit::Duplicate(a, b)),
        (any::<prop::sample::Index>(), any::<prop::sample::Index>())
            .prop_map(|(a, b)| Edit::Drop(a, b)),
    ]
    .boxed()
}

/// `valid` after one to four edits suited to a binary protocol.
pub(crate) fn mutated_binary(valid: Vec<u8>) -> BoxedStrategy<Vec<u8>> {
    mutated(valid, false)
}

/// `valid` after one to four edits suited to a text protocol.
pub(crate) fn mutated_text(valid: Vec<u8>) -> BoxedStrategy<Vec<u8>> {
    mutated(valid, true)
}

fn mutated(valid: Vec<u8>, text: bool) -> BoxedStrategy<Vec<u8>> {
    proptest::collection::vec(edit(text), 1..5)
        .prop_map(move |edits| {
            let mut data = valid.clone();
            for e in &edits {
                apply(&mut data, e);
            }
            data
        })
        .boxed()
}

/// One of `samples`, mutated (binary edits).
pub(crate) fn one_mutated_binary(samples: Vec<Vec<u8>>) -> BoxedStrategy<Vec<u8>> {
    prop::sample::select(samples)
        .prop_flat_map(mutated_binary)
        .boxed()
}

/// One of `samples`, mutated (text edits).
pub(crate) fn one_mutated_text(samples: Vec<Vec<u8>>) -> BoxedStrategy<Vec<u8>> {
    prop::sample::select(samples)
        .prop_flat_map(mutated_text)
        .boxed()
}

/// Every proper prefix of `data` (a frame cut off at every length).
pub(crate) fn every_truncation(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    (0..data.len()).map(move |n| &data[..n])
}

/// `data` with each single bit flipped in turn.
pub(crate) fn every_bit_flip(data: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    (0..data.len() * 8).map(move |bit| {
        let mut out = data.to_vec();
        out[bit / 8] ^= 1 << (bit % 8);
        out
    })
}

/// `data` with each length-like field edit applied at every offset
/// (binary: the big-endian / varint values above; text: the decimals).
pub(crate) fn every_field_edit(data: &[u8], text: bool) -> Vec<Vec<u8>> {
    let fields: Vec<Vec<u8>> = if text {
        DECIMALS.iter().map(|d| d.to_vec()).collect()
    } else {
        binary_fields()
    };
    let mut out = Vec::new();
    for at in 0..data.len() {
        for field in &fields {
            let end = (at + field.len()).min(data.len());
            let mut edited = data.to_vec();
            edited.splice(at..end, field.iter().copied());
            out.push(edited);
        }
    }
    out
}
