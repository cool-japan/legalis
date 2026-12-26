//! The objects of a PDF file and their notation.

use super::malformed;
use crate::InteropResult;
use std::collections::BTreeMap;

/// Deepest nesting of arrays and dictionaries.
const MAX_DEPTH: usize = 100;

/// The number and generation of an object.
pub(crate) type Reference = (u32, u16);

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) enum Object {
    #[default]
    Null,
    Boolean(bool),
    Integer(i64),
    Real(f64),
    String(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Object>),
    Dictionary(Dictionary),
    Reference(Reference),
}

impl Object {
    pub(crate) fn name(name: &str) -> Self {
        Self::Name(name.as_bytes().to_vec())
    }

    pub(crate) fn integer(&self) -> Option<i64> {
        match self {
            Self::Integer(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn number(&self) -> Option<f64> {
        match self {
            Self::Integer(n) => Some(*n as f64),
            Self::Real(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn reference(&self) -> Option<Reference> {
        match self {
            Self::Reference(reference) => Some(*reference),
            _ => None,
        }
    }

    pub(crate) fn is_name(&self, name: &str) -> bool {
        matches!(self, Self::Name(n) if n == name.as_bytes())
    }

    /// Writes the object in PDF notation.
    pub(crate) fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Null => out.extend_from_slice(b"null"),
            Self::Boolean(b) => out.extend_from_slice(b.to_string().as_bytes()),
            Self::Integer(n) => out.extend_from_slice(n.to_string().as_bytes()),
            // Rust writes no exponent; with a point it stays a real number.
            Self::Real(n) if n.is_finite() => {
                out.extend_from_slice(format!("{n:?}").as_bytes());
            }
            Self::Real(_) => out.push(b'0'),
            Self::String(bytes) => write_string(bytes, out),
            Self::Name(name) => write_name(name, out),
            Self::Array(items) => {
                out.push(b'[');
                for (n, item) in items.iter().enumerate() {
                    if n > 0 {
                        out.push(b' ');
                    }
                    item.write(out);
                }
                out.push(b']');
            }
            Self::Dictionary(dictionary) => {
                out.extend_from_slice(b"<<");
                for (key, value) in &dictionary.0 {
                    write_name(key, out);
                    out.push(b' ');
                    value.write(out);
                }
                out.extend_from_slice(b">>");
            }
            Self::Reference((number, generation)) => {
                out.extend_from_slice(format!("{number} {generation} R").as_bytes());
            }
        }
    }
}

fn write_string(bytes: &[u8], out: &mut Vec<u8>) {
    if bytes.iter().any(|b| !(b' '..=b'~').contains(b)) {
        out.push(b'<');
        for byte in bytes {
            out.extend_from_slice(format!("{byte:02X}").as_bytes());
        }
        out.push(b'>');
        return;
    }
    out.push(b'(');
    for &byte in bytes {
        if matches!(byte, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(byte);
    }
    out.push(b')');
}

fn write_name(name: &[u8], out: &mut Vec<u8>) {
    out.push(b'/');
    for &byte in name {
        if byte.is_ascii_graphic() && !is_delimiter(byte) && byte != b'#' {
            out.push(byte);
        } else {
            out.extend_from_slice(format!("#{byte:02X}").as_bytes());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Dictionary(pub(crate) BTreeMap<Vec<u8>, Object>);

impl Dictionary {
    pub(crate) fn get(&self, key: &str) -> Option<&Object> {
        self.0
            .get(key.as_bytes())
            .filter(|value| **value != Object::Null)
    }

    pub(crate) fn set(&mut self, key: &str, value: Object) {
        self.0.insert(key.as_bytes().to_vec(), value);
    }

    /// The dictionary with these entries.
    pub(crate) fn of<const N: usize>(entries: [(&str, Object); N]) -> Self {
        let mut dictionary = Self::default();
        for (key, value) in entries {
            dictionary.set(key, value);
        }
        dictionary
    }
}

fn is_space(byte: u8) -> bool {
    matches!(byte, 0 | 9 | 10 | 12 | 13 | 32)
}

fn is_delimiter(byte: u8) -> bool {
    matches!(
        byte,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

/// Reads objects from bytes.
#[derive(Debug, Clone)]
pub(crate) struct Lexer<'a> {
    data: &'a [u8],
    pub(crate) at: usize,
}

impl<'a> Lexer<'a> {
    pub(crate) fn new(data: &'a [u8], at: usize) -> Self {
        Self { data, at }
    }

    fn peek(&self) -> Option<u8> {
        self.data.get(self.at).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let byte = self.peek()?;
        self.at += 1;
        Some(byte)
    }

    pub(crate) fn rest(&self) -> &'a [u8] {
        self.data.get(self.at..).unwrap_or_default()
    }

    /// Passes over white space and comments.
    pub(crate) fn skip_space(&mut self) {
        while let Some(byte) = self.peek() {
            if byte == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.at += 1;
                }
            } else if is_space(byte) {
                self.at += 1;
            } else {
                return;
            }
        }
    }

    /// Passes over the keyword `word`.
    pub(crate) fn keyword(&mut self, word: &str) -> bool {
        self.skip_space();
        let found = self.rest().strip_prefix(word.as_bytes());
        let ends = found.is_some_and(|rest| {
            rest.first()
                .is_none_or(|&b| is_space(b) || is_delimiter(b) || !b.is_ascii_alphanumeric())
        });
        if ends {
            self.at += word.len();
        }
        ends
    }

    /// The run of regular characters here.
    fn regular(&mut self) -> &'a [u8] {
        let start = self.at;
        while self
            .peek()
            .is_some_and(|b| !is_space(b) && !is_delimiter(b))
        {
            self.at += 1;
        }
        self.data.get(start..self.at).unwrap_or_default()
    }

    /// An integer without a sign.
    pub(crate) fn unsigned(&mut self) -> Option<u64> {
        self.skip_space();
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        let digits = self.data.get(start..self.at)?;
        std::str::from_utf8(digits).ok()?.parse().ok()
    }

    /// `number generation keyword`, as in `7 0 obj`.
    pub(crate) fn numbered(&mut self, word: &str) -> Option<Reference> {
        let start = self.at;
        let mut read = || {
            let number = u32::try_from(self.unsigned()?).ok()?;
            if !self.peek().is_some_and(is_space) {
                return None;
            }
            let generation = u16::try_from(self.unsigned()?).ok()?;
            self.keyword(word).then_some((number, generation))
        };
        let found = read();
        if found.is_none() {
            self.at = start;
        }
        found
    }

    pub(crate) fn object(&mut self) -> InteropResult<Object> {
        self.nested(0)
    }

    fn nested(&mut self, depth: usize) -> InteropResult<Object> {
        if depth > MAX_DEPTH {
            return Err(malformed(format!("more than {MAX_DEPTH} nested objects")));
        }
        self.skip_space();
        let start = self.at;
        let Some(first) = self.next() else {
            return Err(malformed("the file ends in an object"));
        };
        Ok(match first {
            b'/' => Object::Name(self.name()),
            b'(' => Object::String(self.literal()?),
            b'<' if self.peek() == Some(b'<') => {
                self.at += 1;
                let mut dictionary = Dictionary::default();
                loop {
                    self.skip_space();
                    match self.next() {
                        Some(b'/') => {}
                        Some(b'>') if self.next() == Some(b'>') => break,
                        _ => {
                            return Err(malformed(format!(
                                "not a key of a dictionary at byte {}",
                                self.at
                            )));
                        }
                    }
                    let key = self.name();
                    let value = self.nested(depth + 1)?;
                    dictionary.0.insert(key, value);
                }
                Object::Dictionary(dictionary)
            }
            b'<' => Object::String(self.hexadecimal()?),
            b'[' => {
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    if self.peek() == Some(b']') {
                        self.at += 1;
                        break;
                    }
                    items.push(self.nested(depth + 1)?);
                }
                Object::Array(items)
            }
            _ => {
                self.at = start;
                if first.is_ascii_digit()
                    && let Some(reference) = self.numbered("R")
                {
                    return Ok(Object::Reference(reference));
                }
                match self.regular() {
                    b"null" => Object::Null,
                    b"true" => Object::Boolean(true),
                    b"false" => Object::Boolean(false),
                    word => number(word)
                        .ok_or_else(|| malformed(format!("not an object at byte {start}")))?,
                }
            }
        })
    }

    fn name(&mut self) -> Vec<u8> {
        let raw = self.regular();
        let mut name = Vec::with_capacity(raw.len());
        let mut at = 0;
        while let Some(&byte) = raw.get(at) {
            let digits = raw.get(at + 1..at + 3).filter(|_| byte == b'#');
            match digits.and_then(|d| Some((hex(*d.first()?)?, hex(*d.get(1)?)?))) {
                Some((high, low)) => {
                    name.push(high << 4 | low);
                    at += 3;
                }
                None => {
                    name.push(byte);
                    at += 1;
                }
            }
        }
        name
    }

    fn literal(&mut self) -> InteropResult<Vec<u8>> {
        let ends = || malformed("the file ends in a string");
        let mut text = Vec::new();
        let mut open = 1;
        loop {
            let byte = self.next().ok_or_else(ends)?;
            match byte {
                b'(' => open += 1,
                b')' => {
                    open -= 1;
                    if open == 0 {
                        return Ok(text);
                    }
                }
                // Every end of line is a line feed.
                b'\r' => {
                    if self.peek() == Some(b'\n') {
                        self.at += 1;
                    }
                    text.push(b'\n');
                    continue;
                }
                b'\\' => {
                    let escaped = match self.next().ok_or_else(ends)? {
                        b'n' => b'\n',
                        b'r' => b'\r',
                        b't' => b'\t',
                        b'b' => 8,
                        b'f' => 12,
                        // A line that goes on.
                        b'\n' => continue,
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.at += 1;
                            }
                            continue;
                        }
                        digit @ b'0'..=b'7' => {
                            let mut code = u32::from(digit - b'0');
                            for _ in 0..2 {
                                match self.peek() {
                                    Some(digit @ b'0'..=b'7') => {
                                        code = code * 8 + u32::from(digit - b'0');
                                        self.at += 1;
                                    }
                                    _ => break,
                                }
                            }
                            (code & 0xff) as u8
                        }
                        other => other,
                    };
                    text.push(escaped);
                    continue;
                }
                _ => {}
            }
            text.push(byte);
        }
    }

    fn hexadecimal(&mut self) -> InteropResult<Vec<u8>> {
        let mut digits = Vec::new();
        loop {
            match self.next() {
                Some(b'>') => break,
                Some(byte) if is_space(byte) => {}
                Some(byte) => {
                    digits.push(hex(byte).ok_or_else(|| malformed("not a hexadecimal string"))?);
                }
                None => return Err(malformed("the file ends in a string")),
            }
        }
        let pairs = digits.chunks(2);
        Ok(pairs
            .map(|pair| {
                let digit = |n| pair.get(n).copied().unwrap_or(0);
                digit(0) << 4 | digit(1)
            })
            .collect())
    }
}

fn hex(byte: u8) -> Option<u8> {
    let digit = char::from(byte).to_digit(16)?;
    u8::try_from(digit).ok()
}

fn number(word: &[u8]) -> Option<Object> {
    let text = std::str::from_utf8(word).ok()?;
    if !text
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    if let Ok(n) = text.parse() {
        return Some(Object::Integer(n));
    }
    text.parse().ok().map(Object::Real)
}
