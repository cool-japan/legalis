//! The records of a JSON file, some at a time.
//!
//! The first pass finds what is outside of the records. The second one puts
//! some of the records at a time into it. The text is only taken apart here;
//! whether it is JSON is checked by the importer, on every part.

use super::{Limits, Part, Parts, malformed, text};
use crate::InteropResult;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// The path to the lists of records.
type Lists = &'static [&'static [&'static str]];

/// The longest key that is looked at; those of the paths are shorter.
const MAX_KEY: usize = 64;

/// What [`Scanner`] found.
#[derive(Debug, PartialEq, Eq)]
enum Found {
    /// The beginning of a list of records.
    List(usize),
    /// A record of the list that was begun last.
    Record(Vec<u8>),
}

/// An object or a list that is not a list of records.
struct Level {
    is_object: bool,
    /// For each path whether its first keys lead here.
    matches: Vec<bool>,
    /// The last key, and whether a value has to come now.
    key: Vec<u8>,
    in_value: bool,
}

/// Takes a document apart: what is outside of the records goes to
/// `outside`, the records come out of [`Self::next`].
struct Scanner<R> {
    reader: R,
    lists: Lists,
    levels: Vec<Level>,
    outside: Vec<u8>,
    /// Whether the scanner is inside a list of records.
    in_list: bool,
    /// Whether a record of the list was read.
    has_records: bool,
    peak: usize,
    outside_limit: usize,
}

/// Deepest nesting; serde_json has the same limit.
const MAX_DEPTH: usize = 128;

impl<R: BufRead> Scanner<R> {
    fn new(reader: R, lists: Lists, outside_limit: usize) -> Self {
        Self {
            reader,
            lists,
            levels: Vec::new(),
            outside: Vec::new(),
            in_list: false,
            has_records: false,
            peak: 0,
            outside_limit,
        }
    }

    fn byte(&mut self) -> InteropResult<Option<u8>> {
        let byte = self.reader.fill_buf()?.first().copied();
        if byte.is_some() {
            self.reader.consume(1);
        }
        Ok(byte)
    }

    /// Reads the rest of a string into `to`, with its closing quotation
    /// mark.
    fn string(&mut self, to: &mut Vec<u8>) -> InteropResult<()> {
        let mut escaped = false;
        loop {
            let byte = self.byte()?.ok_or_else(ends_early)?;
            to.push(byte);
            match byte {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => return Ok(()),
                _ => {}
            }
        }
    }

    /// The next record or list; `None` at the end of the document.
    fn next(&mut self) -> InteropResult<Option<Found>> {
        if self.in_list {
            return self.record();
        }
        loop {
            self.peak = self.peak.max(self.outside.len());
            if self.outside.len() > self.outside_limit {
                return Err(malformed("too much text outside of the records"));
            }
            let Some(byte) = self.byte()? else {
                return if self.levels.is_empty() {
                    Ok(None)
                } else {
                    Err(ends_early())
                };
            };
            self.outside.push(byte);
            match byte {
                b'"' => {
                    let mut content = Vec::new();
                    self.string(&mut content)?;
                    self.outside.extend_from_slice(&content);
                    if let Some(level) = self.levels.last_mut()
                        && level.is_object
                        && !level.in_value
                    {
                        if content.contains(&b'\\') {
                            // It may be the name of a list all the same.
                            return Err(malformed("an escape sequence in a key"));
                        }
                        content.pop();
                        content.truncate(MAX_KEY);
                        level.key = content;
                    }
                }
                b':' => {
                    if let Some(level) = self.levels.last_mut() {
                        level.in_value = true;
                    }
                }
                b',' => {
                    if let Some(level) = self.levels.last_mut() {
                        level.in_value = false;
                    }
                }
                b'{' | b'[' => {
                    if let Some(list) = self.open(byte == b'{')? {
                        self.in_list = true;
                        self.has_records = false;
                        return Ok(Some(Found::List(list)));
                    }
                }
                b'}' | b']' => match self.levels.pop() {
                    Some(level) if level.is_object == (byte == b'}') => {}
                    _ => return Err(malformed("a closing bracket without an opening one")),
                },
                _ => {}
            }
        }
    }

    /// Enters an object or a list; the number of the path when it is a list
    /// of records.
    fn open(&mut self, is_object: bool) -> InteropResult<Option<usize>> {
        if self.levels.len() >= MAX_DEPTH {
            return Err(malformed(format!("more than {MAX_DEPTH} nested values")));
        }
        let depth = self.levels.len();
        let matches: Vec<bool> = match self.levels.last() {
            // The document itself.
            None => vec![true; self.lists.len()],
            Some(level) => self
                .lists
                .iter()
                .zip(&level.matches)
                .map(|(path, &matches)| {
                    let key = path.get(depth - 1).map(|k| k.as_bytes());
                    matches && level.is_object && level.in_value && key == Some(&level.key)
                })
                .collect(),
        };
        let mut ends = self.lists.iter().zip(&matches);
        if !is_object
            && let Some(list) = ends.position(|(path, &matches)| matches && path.len() == depth)
        {
            return Ok(Some(list));
        }
        self.levels.push(Level {
            is_object,
            matches,
            key: Vec::new(),
            in_value: false,
        });
        Ok(None)
    }

    /// The next element of a list of records, or what comes after the list.
    fn record(&mut self) -> InteropResult<Option<Found>> {
        let mut record = Vec::new();
        let mut brackets = Vec::new();
        loop {
            let byte = self.byte()?.ok_or_else(ends_early)?;
            match byte {
                b'"' => {
                    record.push(byte);
                    self.string(&mut record)?;
                    self.peak = self.peak.max(self.outside.len() + record.len());
                    continue;
                }
                b'{' | b'[' => {
                    if brackets.len() >= MAX_DEPTH {
                        return Err(malformed(format!("more than {MAX_DEPTH} nested values")));
                    }
                    brackets.push(if byte == b'{' { b'}' } else { b']' });
                }
                b']' if brackets.is_empty() => {
                    self.in_list = false;
                    self.outside.push(byte);
                    let blank = record.iter().all(u8::is_ascii_whitespace);
                    return match (blank, self.has_records) {
                        (true, false) => self.next(),
                        (true, true) => Err(malformed("a comma without a value after it")),
                        (false, _) => Ok(Some(Found::Record(record))),
                    };
                }
                b'}' | b']' if brackets.pop() != Some(byte) => {
                    return Err(malformed("a closing bracket without an opening one"));
                }
                b',' if brackets.is_empty() => {
                    if record.iter().all(u8::is_ascii_whitespace) {
                        return Err(malformed("a comma without a value before it"));
                    }
                    self.has_records = true;
                    return Ok(Some(Found::Record(record)));
                }
                _ => {}
            }
            record.push(byte);
            self.peak = self.peak.max(self.outside.len() + record.len());
        }
    }
}

fn ends_early() -> crate::InteropError {
    malformed("the JSON text ends early")
}

pub(crate) struct JsonParts {
    scanner: Scanner<BufReader<File>>,
    /// The text outside of the records, without a byte order mark.
    outside: Vec<u8>,
    /// Where in `outside` each list has its records; in the order of the
    /// document.
    lists: Vec<(usize, usize)>,
    limits: Limits,
    /// The list that is being read.
    list: usize,
    /// A record that did not fit into the last part.
    waiting: Option<(usize, Vec<u8>)>,
    peak: usize,
    path: PathBuf,
}

impl JsonParts {
    /// Opens the file at `path`. `None` when it cannot be read in parts:
    /// there are no records, their lists are not in the order in which the
    /// importer reads them, there is much text outside of them, or the text
    /// is no JSON (the importer then says why).
    pub(crate) fn open(
        path: &Path,
        lists: Lists,
        limits: Limits,
        buffer: usize,
    ) -> InteropResult<Option<Self>> {
        let open = || -> std::io::Result<_> {
            Ok(BufReader::with_capacity(buffer.max(1), File::open(path)?))
        };
        // This text is in every part.
        let most = limits.bytes.max(64 * 1024);
        let mut first = Scanner::new(open()?, lists, most);
        let mut found: Vec<(usize, usize)> = Vec::new();
        let mut records = false;
        loop {
            match first.next() {
                Ok(Some(Found::List(list))) => found.push((list, first.outside.len())),
                Ok(Some(Found::Record(_))) => records = true,
                Ok(None) => break,
                Err(crate::InteropError::IoError(error)) => return Err(error.into()),
                Err(_) => return Ok(None),
            }
        }
        if !records || !found.is_sorted_by(|a, b| a.0 < b.0) {
            return Ok(None);
        }
        Ok(Some(Self {
            scanner: Scanner::new(open()?, lists, most),
            outside: first.outside,
            lists: found,
            limits,
            list: 0,
            waiting: None,
            peak: first.peak,
            path: path.to_path_buf(),
        }))
    }

    /// The next record, with its list.
    fn record(&mut self) -> InteropResult<Option<(usize, Vec<u8>)>> {
        if self.waiting.is_some() {
            return Ok(self.waiting.take());
        }
        loop {
            match self.scanner.next()? {
                Some(Found::List(list)) => self.list = list,
                Some(Found::Record(record)) => return Ok(Some((self.list, record))),
                None if self.scanner.outside != self.outside => {
                    return Err(malformed(format!(
                        "'{}' changed while it was read",
                        self.path.display()
                    )));
                }
                None => return Ok(None),
            }
        }
    }
}

impl Parts for JsonParts {
    fn next_part(&mut self) -> InteropResult<Option<Part>> {
        let mut taken: Vec<(usize, Vec<u8>)> = Vec::new();
        let mut size = 0;
        while let Some((list, record)) = self.record()? {
            let full =
                taken.len() >= self.limits.records || size + record.len() > self.limits.bytes;
            if full && !taken.is_empty() {
                self.waiting = Some((list, record));
                break;
            }
            size += record.len() + 1;
            taken.push((list, record));
        }
        if taken.is_empty() {
            return Ok(None);
        }
        let mut part = Vec::with_capacity(self.outside.len() + size);
        let mut at = 0;
        for &(list, end) in &self.lists {
            part.extend_from_slice(self.outside.get(at..end).unwrap_or_default());
            at = end;
            let records = taken.iter().filter(|(of, _)| *of == list);
            for (n, (_, record)) in records.enumerate() {
                if n > 0 {
                    part.push(b',');
                }
                part.extend_from_slice(record);
            }
        }
        part.extend_from_slice(self.outside.get(at..).unwrap_or_default());
        let waiting = self.waiting.as_ref().map_or(0, |(_, r)| r.len());
        self.peak = self
            .peak
            .max(self.scanner.peak)
            .max(part.len() + size + waiting);
        Ok(Some(Part {
            text: text(part)?,
            records: taken.len(),
            lines: 0,
        }))
    }

    fn peak(&self) -> usize {
        self.peak
    }
}
