//! Finding the objects of a file.

use super::object::Lexer;
use super::{Dictionary, HEADER, Object, Reference, malformed};
use crate::{InteropError, InteropResult};
use oxiarc_deflate::InflateReader;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::rc::Rc;

/// Most objects of a file.
const MAX_OBJECTS: usize = 1_000_000;
/// Most sections of the cross-reference table: one for each time that the
/// file was saved.
const MAX_SECTIONS: usize = 10_000;
/// Most bytes that all streams of a file are expanded to.
const MAX_EXPANDED: usize = 256 << 20;
/// How many references are followed from one object to the next.
const MAX_REFERENCES: usize = 32;
/// So many bytes of objects are read from every file, and more from a longer
/// one.
const MIN_WORK: usize = 32 << 20;

/// Where an object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Free,
    /// At this byte.
    At(usize, u16),
    /// In the object stream with this number.
    In(u32),
}

/// The bytes of a stream, as in the file.
type Raw = std::ops::Range<usize>;

/// An object, and its stream if it has one.
type Indirect = (Object, Option<Raw>);

/// A PDF file.
#[derive(Debug)]
pub(crate) struct Pdf<'a> {
    data: &'a [u8],
    places: BTreeMap<u32, Place>,
    trailer: Dictionary,
    /// Where the newest section of the cross-reference table is, and whether
    /// it is a stream. `None` when the table was unusable.
    pub(super) newest: Option<(usize, bool)>,
    expanded: Cell<usize>,
    object_streams: RefCell<HashMap<u32, Rc<ObjectStream>>>,
    /// Where the word `endstream` is.
    stream_ends: Vec<usize>,
    /// The bytes of the objects that were read, some of them often.
    work: Cell<usize>,
}

/// The objects in a stream, each with its length there.
type ObjectStream = HashMap<u32, (Object, usize)>;

fn find(data: &[u8], word: &[u8], from: usize) -> Option<usize> {
    let rest = data.get(from..)?;
    let at = rest.windows(word.len()).position(|w| w == word)?;
    Some(from + at)
}

fn positions(data: &[u8], word: &[u8]) -> Vec<usize> {
    let windows = data.windows(word.len()).enumerate();
    windows
        .filter(|(_, w)| *w == word)
        .map(|(n, _)| n)
        .collect()
}

impl<'a> Pdf<'a> {
    /// Opens a file.
    ///
    /// # Errors
    ///
    /// [`InteropError::ParseError`] when this is no PDF file or its objects
    /// cannot be found, and [`InteropError::UnsupportedFeature`] for an
    /// encrypted one.
    pub(crate) fn open(data: &'a [u8]) -> InteropResult<Self> {
        let start = data.get(..data.len().min(1024)).unwrap_or_default();
        let Some(header) = find(start, HEADER.as_bytes(), 0) else {
            return Err(malformed("this is not a PDF file"));
        };
        // Bytes before the header do not count.
        let data = data.get(header..).unwrap_or_default();
        let stream_ends = positions(data, b"endstream");
        let new = || Self {
            data,
            places: BTreeMap::new(),
            trailer: Dictionary::default(),
            newest: None,
            expanded: Cell::new(0),
            object_streams: RefCell::default(),
            stream_ends: stream_ends.clone(),
            work: Cell::new(0),
        };
        let mut pdf = new();
        let usable = pdf.read_table().is_ok() && pdf.is_consistent();
        if !usable {
            pdf = new();
            pdf.search()?;
        }
        if pdf.trailer.get("Encrypt").is_some() {
            return Err(InteropError::UnsupportedFeature(
                "the PDF file is encrypted".to_string(),
            ));
        }
        if !usable && pdf.pages_root().is_none() {
            return Err(malformed("the file has no pages"));
        }
        Ok(pdf)
    }

    pub(super) fn data(&self) -> &'a [u8] {
        self.data
    }

    /// Whether the objects had to be searched for.
    pub(crate) fn newest_is_damaged(&self) -> bool {
        self.newest.is_none()
    }

    pub(crate) fn trailer(&self) -> &Dictionary {
        &self.trailer
    }

    /// The number of a new object.
    pub(super) fn next_number(&self) -> Option<u32> {
        let known = self.places.last_key_value().map_or(0, |(n, _)| *n);
        let size = self.trailer.get("Size").and_then(Object::integer);
        let size = size.and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        known.checked_add(1).map(|n| n.max(size))
    }

    /// The document catalog.
    pub(crate) fn root(&self) -> Dictionary {
        self.dictionary(self.trailer.get("Root"))
    }

    fn pages_root(&self) -> Option<Dictionary> {
        let pages = self.dictionary(self.root().get("Pages"));
        (pages != Dictionary::default()).then_some(pages)
    }

    /// Whether the objects are where the table says.
    fn is_consistent(&self) -> bool {
        // The rest is not readable anyway; its error is a better one.
        if self.trailer.get("Encrypt").is_some() {
            return true;
        }
        self.places.iter().all(|(&number, place)| match *place {
            Place::At(at, generation) => {
                Lexer::new(self.data, at).numbered("obj") == Some((number, generation))
            }
            Place::In(stream) => matches!(self.places.get(&stream), Some(Place::At(..))),
            Place::Free => true,
        }) && self.pages_root().is_some()
    }

    fn read_table(&mut self) -> InteropResult<()> {
        let broken = || malformed("the cross-reference table is damaged");
        let tail = self.data.len().saturating_sub(2048);
        let end = self.data.get(tail..).unwrap_or_default();
        let word = b"startxref";
        let start = end.windows(word.len()).rposition(|w| w == word);
        let start = tail + start.ok_or_else(broken)? + word.len();
        let mut next = Lexer::new(self.data, start).unsigned();
        let mut read = HashSet::new();
        while let Some(at) = next {
            let at = usize::try_from(at).map_err(|_| broken())?;
            if !read.insert(at) || read.len() > MAX_SECTIONS {
                return Err(broken());
            }
            let mut lexer = Lexer::new(self.data, at);
            let is_stream = !lexer.keyword("xref");
            self.newest.get_or_insert((at, is_stream));
            let trailer = if is_stream {
                self.read_stream_section(at)?
            } else {
                self.read_table_section(&mut lexer)?
            };
            // A table for old readers and a stream for the rest.
            let hybrid = trailer.get("XRefStm").and_then(Object::integer);
            if let Some(at) = hybrid.and_then(|at| usize::try_from(at).ok()) {
                self.read_stream_section(at)?;
            }
            let previous = trailer.get("Prev").and_then(Object::number);
            next = previous.filter(|n| *n >= 0.0).map(|n| n as u64);
            // The newest section has the last word.
            for (key, value) in trailer.0 {
                self.trailer.0.entry(key).or_insert(value);
            }
        }
        Ok(())
    }

    fn place(&mut self, number: u32, place: Place) -> InteropResult<()> {
        self.places.entry(number).or_insert(place);
        if self.places.len() > MAX_OBJECTS {
            return Err(malformed(format!("more than {MAX_OBJECTS} objects")));
        }
        Ok(())
    }

    fn read_table_section(&mut self, lexer: &mut Lexer<'a>) -> InteropResult<Dictionary> {
        let broken = || malformed("the cross-reference table is damaged");
        while !lexer.keyword("trailer") {
            let first = lexer.unsigned().ok_or_else(broken)?;
            let count = lexer.unsigned().ok_or_else(broken)?;
            for n in 0..count {
                let at = lexer.unsigned().ok_or_else(broken)?;
                let generation = lexer.unsigned().ok_or_else(broken)?;
                let used = lexer.keyword("n");
                if !used && !lexer.keyword("f") {
                    return Err(broken());
                }
                let number = first.checked_add(n).and_then(|n| u32::try_from(n).ok());
                let place = match (usize::try_from(at), u16::try_from(generation)) {
                    (Ok(at), Ok(generation)) if used && at > 0 => Place::At(at, generation),
                    _ => Place::Free,
                };
                self.place(number.ok_or_else(broken)?, place)?;
            }
        }
        match lexer.object()? {
            Object::Dictionary(trailer) => Ok(trailer),
            _ => Err(broken()),
        }
    }

    fn read_stream_section(&mut self, at: usize) -> InteropResult<Dictionary> {
        let broken = || malformed("the cross-reference stream is damaged");
        let (_, (object, raw)) = self.object_at(at).ok_or_else(broken)?;
        let (Object::Dictionary(dictionary), Some(raw)) = (object, raw) else {
            return Err(broken());
        };
        if !dictionary.get("Type").is_some_and(|t| t.is_name("XRef")) {
            return Err(broken());
        }
        let content = self.expand(&dictionary, raw)?;
        let integers = |key: &str| match dictionary.get(key) {
            Some(Object::Array(items)) => items
                .iter()
                .map(|n| usize::try_from(n.integer()?).ok())
                .collect::<Option<Vec<_>>>(),
            _ => None,
        };
        let widths = integers("W").ok_or_else(broken)?;
        let [kind, second, third] = <[usize; 3]>::try_from(widths).map_err(|_| broken())?;
        if [kind, second, third].iter().any(|&w| w > 8) || kind + second + third == 0 {
            return Err(broken());
        }
        let size = dictionary.get("Size").and_then(Object::integer);
        let size = size.and_then(|n| usize::try_from(n).ok());
        let index = integers("Index").unwrap_or_else(|| vec![0, size.unwrap_or(0)]);
        let mut entries = content.chunks_exact(kind + second + third);
        for part in index.chunks_exact(2) {
            let &[first, count] = part else { continue };
            for n in 0..count {
                let Some(entry) = entries.next() else {
                    break;
                };
                let field = |from: usize, width: usize| {
                    let bytes = entry.get(from..from + width).unwrap_or_default();
                    bytes.iter().fold(0u64, |n, b| n << 8 | u64::from(*b))
                };
                let number = first.checked_add(n).and_then(|n| u32::try_from(n).ok());
                let number = number.ok_or_else(broken)?;
                let what = field(kind, second);
                let place = match if kind == 0 { 1 } else { field(0, kind) } {
                    1 => Place::At(
                        usize::try_from(what).map_err(|_| broken())?,
                        u16::try_from(field(kind + second, third)).unwrap_or(u16::MAX),
                    ),
                    2 => Place::In(u32::try_from(what).map_err(|_| broken())?),
                    _ => Place::Free,
                };
                self.place(number, place)?;
            }
        }
        Ok(dictionary)
    }

    /// Finds the objects without a table; the last one with a number counts.
    fn search(&mut self) -> InteropResult<()> {
        let mut at = 0;
        let mut catalog = None;
        let mut streams = Vec::new();
        while let Some(found) = find(self.data, b"obj", at) {
            at = found + 3;
            let Some((start, (number, generation))) = self.start_of(found) else {
                continue;
            };
            self.places.insert(number, Place::At(start, generation));
            if self.places.len() > MAX_OBJECTS {
                return Err(malformed(format!("more than {MAX_OBJECTS} objects")));
            }
            let mut lexer = Lexer::new(self.data, at);
            let object = lexer.object();
            self.search_step(lexer.at.saturating_sub(at))?;
            let Ok(object) = object else {
                continue;
            };
            at = lexer.at.max(at);
            let Object::Dictionary(dictionary) = object else {
                continue;
            };
            let kind = |name| dictionary.get("Type").is_some_and(|t| t.is_name(name));
            if kind("Catalog") {
                catalog = Some((number, generation));
            } else if kind("ObjStm") {
                streams.push(number);
            } else if kind("XRef") {
                self.add_trailer(dictionary.clone());
            }
            // What is in a stream is no object.
            if lexer.keyword("stream") {
                at = self.stream_end(lexer.at).unwrap_or(lexer.at);
            }
        }
        let mut from = 0;
        while let Some(at) = find(self.data, b"trailer", from) {
            from = at + 7;
            let mut lexer = Lexer::new(self.data, from);
            let object = lexer.object();
            self.search_step(lexer.at.saturating_sub(from))?;
            if let Ok(Object::Dictionary(trailer)) = object {
                self.add_trailer(trailer);
            }
        }
        if self.trailer.get("Encrypt").is_some() {
            return Ok(());
        }
        for number in streams {
            for &inside in self.object_stream(number).keys() {
                self.places.entry(inside).or_insert(Place::In(number));
            }
        }
        if self.root().get("Pages").is_none() {
            let inside = || {
                let mut all = self.places.keys().copied();
                all.find(|&number| {
                    let object = self.dictionary(Some(&Object::Reference((number, 0))));
                    object.get("Type").is_some_and(|t| t.is_name("Catalog"))
                })
            };
            if let Some(root) = catalog.or_else(|| inside().map(|number| (number, 0))) {
                self.trailer.set("Root", Object::Reference(root));
            }
        }
        Ok(())
    }

    fn add_trailer(&mut self, trailer: Dictionary) {
        for (key, value) in trailer.0 {
            if [&b"Root"[..], b"Info", b"Encrypt", b"ID"].contains(&key.as_slice()) {
                self.trailer.0.insert(key, value);
            }
        }
    }

    fn stream_end(&self, from: usize) -> Option<usize> {
        let next = self.stream_ends.partition_point(|&at| at < from);
        self.stream_ends.get(next).copied()
    }

    /// Adds the bytes that one step of the search read, also in vain.
    fn search_step(&self, bytes: usize) -> InteropResult<()> {
        if self.is_exhausted(bytes) {
            return Err(malformed(
                "it has no table of its objects, and too many beginnings of objects to find them",
            ));
        }
        Ok(())
    }

    /// Adds to the work done; whether there was too much of it. Objects can
    /// refer to a long one again and again.
    fn is_exhausted(&self, bytes: usize) -> bool {
        self.work.set(self.work.get().saturating_add(bytes));
        self.work.get() > MIN_WORK.max(self.data.len().saturating_mul(16))
    }

    /// An error when not everything was read.
    pub(crate) fn check_complete(&self) -> InteropResult<()> {
        if self.is_exhausted(0) {
            return Err(malformed(
                "its objects refer to each other too often to be read",
            ));
        }
        Ok(())
    }

    /// The beginning of `number generation obj`, whose keyword is at `at`.
    fn start_of(&self, at: usize) -> Option<(usize, Reference)> {
        let mut start = at;
        let mut back = |class: fn(&u8) -> bool| {
            let from = start;
            while start > 0 && self.data.get(start - 1).is_some_and(class) {
                start -= 1;
            }
            (from - start, start)
        };
        back(u8::is_ascii_whitespace);
        let (digits, _) = back(u8::is_ascii_digit);
        let (spaces, _) = back(u8::is_ascii_whitespace);
        let (more, start) = back(u8::is_ascii_digit);
        if digits == 0 || spaces == 0 || more == 0 {
            return None;
        }
        Some((start, Lexer::new(self.data, start).numbered("obj")?))
    }

    /// The object at a byte, with its number.
    fn object_at(&self, at: usize) -> Option<(Reference, Indirect)> {
        let mut lexer = Lexer::new(self.data, at);
        let reference = lexer.numbered("obj")?;
        if self.is_exhausted(0) {
            return None;
        }
        let object = lexer.object().ok()?;
        self.is_exhausted(lexer.at - at);
        let Object::Dictionary(dictionary) = &object else {
            return Some((reference, (object, None)));
        };
        if !lexer.keyword("stream") {
            return Some((reference, (object, None)));
        }
        let rest = lexer.rest();
        let line = match rest {
            [b'\r', b'\n', ..] => 2,
            [b'\r' | b'\n', ..] => 1,
            _ => 0,
        };
        let start = lexer.at + line;
        let length = match dictionary.get("Length") {
            Some(Object::Reference((number, _))) => match self.places.get(number) {
                Some(&Place::At(at, _)) => {
                    let mut lexer = Lexer::new(self.data, at);
                    lexer.numbered("obj");
                    lexer.object().ok().and_then(|n| n.integer())
                }
                _ => None,
            },
            length => length.and_then(Object::integer),
        };
        let end = length
            .and_then(|n| start.checked_add(usize::try_from(n).ok()?))
            .filter(|&end| {
                end <= self.data.len() && Lexer::new(self.data, end).keyword("endstream")
            })
            .or_else(|| self.stream_end(start))?;
        Some((reference, (object, Some(start..end))))
    }

    fn indirect(&self, number: u32) -> Option<Indirect> {
        match *self.places.get(&number)? {
            Place::Free => None,
            Place::At(at, _) => {
                let ((found, _), object) = self.object_at(at)?;
                (found == number).then_some(object)
            }
            Place::In(stream) => {
                let objects = self.object_stream(stream);
                let (object, length) = objects.get(&number)?;
                if self.is_exhausted(*length) {
                    return None;
                }
                Some((object.clone(), None))
            }
        }
    }

    /// The objects in an object stream; none when it is damaged.
    fn object_stream(&self, number: u32) -> Rc<ObjectStream> {
        if let Some(known) = self.object_streams.borrow().get(&number) {
            return Rc::clone(known);
        }
        let objects = Rc::new(self.read_object_stream(number).unwrap_or_default());
        let mut known = self.object_streams.borrow_mut();
        known.insert(number, Rc::clone(&objects));
        objects
    }

    fn read_object_stream(&self, number: u32) -> Option<ObjectStream> {
        // An object stream is not in another one.
        let Some(&Place::At(at, _)) = self.places.get(&number) else {
            return None;
        };
        let (_, (Object::Dictionary(dictionary), Some(raw))) = self.object_at(at)? else {
            return None;
        };
        let content = self.expand(&dictionary, raw).ok()?;
        let first = dictionary.get("First").and_then(Object::integer)?;
        let first = usize::try_from(first).ok()?;
        let count = dictionary.get("N").and_then(Object::integer)?;
        let mut index = Lexer::new(&content, 0);
        let mut objects = HashMap::new();
        for _ in 0..count {
            let Some((number, at)) = index.unsigned().zip(index.unsigned()) else {
                break;
            };
            let at = first.checked_add(usize::try_from(at).ok()?)?;
            let mut lexer = Lexer::new(&content, at);
            if let Ok(object) = lexer.object()
                && !self.is_exhausted(lexer.at - at)
            {
                let entry = (object, lexer.at - at);
                objects.insert(u32::try_from(number).ok()?, entry);
            }
        }
        Some(objects)
    }

    /// The content of a stream.
    fn expand(&self, dictionary: &Dictionary, raw: Raw) -> InteropResult<Vec<u8>> {
        let raw = self.data.get(raw).unwrap_or_default();
        let (filters, parameters) = (dictionary.get("Filter"), dictionary.get("DecodeParms"));
        let list = |object: Option<&Object>| match object {
            Some(Object::Array(items)) => items.clone(),
            Some(object) => vec![object.clone()],
            None => Vec::new(),
        };
        let parameters = list(parameters);
        let mut content = raw.to_vec();
        for (n, filter) in list(filters).iter().enumerate() {
            if !filter.is_name("FlateDecode") && !filter.is_name("Fl") {
                return Err(InteropError::UnsupportedFeature(
                    "a PDF stream with a filter other than FlateDecode".to_string(),
                ));
            }
            let left = MAX_EXPANDED.saturating_sub(self.expanded.get());
            let mut expanded = Vec::new();
            let mut reader = InflateReader::zlib(content.as_slice()).take(left as u64 + 1);
            // The end of a damaged stream is missing; its beginning is there.
            if let Err(error) = reader.read_to_end(&mut expanded)
                && expanded.is_empty()
            {
                return Err(malformed(format!("a damaged stream: {error}")));
            }
            if expanded.len() > left {
                return Err(malformed(format!(
                    "its streams expand to more than {MAX_EXPANDED} bytes"
                )));
            }
            self.expanded.set(self.expanded.get() + expanded.len());
            content = match parameters.get(n) {
                Some(Object::Dictionary(parameters)) => unpredict(expanded, parameters)?,
                _ => expanded,
            };
        }
        Ok(content)
    }

    /// The object that `object` stands for: itself, unless it is a
    /// reference. [`Object::Null`] for one that is not there.
    pub(crate) fn resolve(&self, object: &Object) -> Object {
        self.resolve_with_stream(object).0
    }

    fn resolve_with_stream(&self, object: &Object) -> Indirect {
        let mut found = (object.clone(), None);
        for _ in 0..MAX_REFERENCES {
            let Object::Reference((number, _)) = found.0 else {
                return found;
            };
            found = self.indirect(number).unwrap_or_default();
        }
        Indirect::default()
    }

    /// The dictionary that `object` stands for; an empty one for others.
    pub(crate) fn dictionary(&self, object: Option<&Object>) -> Dictionary {
        match object.map(|o| self.resolve(o)) {
            Some(Object::Dictionary(dictionary)) => dictionary,
            _ => Dictionary::default(),
        }
    }

    /// The items of the array that `object` stands for.
    pub(crate) fn array(&self, object: Option<&Object>) -> Vec<Object> {
        match object.map(|o| self.resolve(o)) {
            Some(Object::Array(items)) => items,
            _ => Vec::new(),
        }
    }

    pub(crate) fn integer(&self, object: Option<&Object>) -> Option<i64> {
        self.resolve(object?).integer()
    }

    /// The text of a text string or a stream of text.
    pub(crate) fn text(&self, object: Option<&Object>) -> Option<String> {
        match self.resolve_with_stream(object?) {
            (Object::String(bytes), _) => Some(super::text::decode(&bytes)),
            (Object::Dictionary(dictionary), Some(raw)) => {
                let content = self.expand(&dictionary, raw).ok()?;
                Some(super::text::decode(&content))
            }
            _ => None,
        }
    }

    /// The content of a stream.
    pub(crate) fn stream(&self, object: Option<&Object>) -> Option<Vec<u8>> {
        match self.resolve_with_stream(object?) {
            (Object::Dictionary(dictionary), Some(raw)) => self.expand(&dictionary, raw).ok(),
            _ => None,
        }
    }

    /// The pages in order, each with its reference (the pages are always
    /// indirect objects) and what it inherits.
    pub(crate) fn pages(&self) -> InteropResult<Vec<(Reference, Dictionary)>> {
        const INHERITED: [&str; 3] = ["MediaBox", "CropBox", "Rotate"];
        let mut pages = Vec::new();
        let mut seen = HashSet::new();
        let root = self.root().get("Pages").cloned();
        let mut open: Vec<(Object, Dictionary)> = root
            .into_iter()
            .map(|r| (r, Dictionary::default()))
            .collect();
        while let Some((node, inherited)) = open.pop() {
            let Some(reference) = node.reference() else {
                continue;
            };
            if !seen.insert(reference) {
                return Err(malformed("a page is its own ancestor or there twice"));
            }
            let mut dictionary = self.dictionary(Some(&node));
            if dictionary == Dictionary::default() {
                continue;
            }
            for key in INHERITED {
                if dictionary.get(key).is_none()
                    && let Some(value) = inherited.get(key)
                {
                    dictionary.set(key, value.clone());
                }
            }
            if dictionary.get("Kids").is_none() {
                pages.push((reference, dictionary));
                continue;
            }
            let kids = self.array(dictionary.get("Kids"));
            let mut passed = Dictionary::default();
            for key in INHERITED {
                if let Some(value) = dictionary.get(key) {
                    passed.set(key, value.clone());
                }
            }
            open.extend(kids.into_iter().rev().map(|kid| (kid, passed.clone())));
        }
        Ok(pages)
    }
}

/// Undoes the predictor of a stream (the filters of PNG).
fn unpredict(content: Vec<u8>, parameters: &Dictionary) -> InteropResult<Vec<u8>> {
    let integer = |key, default| parameters.get(key).map_or(Some(default), Object::integer);
    let predictor = integer("Predictor", 1);
    if predictor == Some(1) {
        return Ok(content);
    }
    let bits = integer("Colors", 1)
        .zip(integer("BitsPerComponent", 8))
        .and_then(|(colors, bits)| colors.checked_mul(bits))
        .filter(|bits| (1..=1024).contains(bits));
    let columns = integer("Columns", 1).filter(|c| (1..=1 << 20).contains(c));
    let (Some(10..=15), Some(bits), Some(columns)) = (predictor, bits, columns) else {
        return Err(InteropError::UnsupportedFeature(
            "a PDF stream with a predictor other than those of PNG".to_string(),
        ));
    };
    let pixel = usize::try_from((bits + 7) / 8).unwrap_or(1);
    let row = usize::try_from((bits * columns + 7) / 8).unwrap_or(1);
    let mut before = vec![0u8; row];
    let mut out = Vec::with_capacity(content.len());
    for line in content.chunks(row + 1) {
        let (filter, line) = line.split_first().unwrap_or((&0, &[]));
        let mut now = vec![0u8; row];
        for (n, &byte) in line.iter().enumerate() {
            let at = |of: &[u8], n: Option<usize>| {
                n.and_then(|n| of.get(n)).copied().unwrap_or_default()
            };
            let left = at(&now, n.checked_sub(pixel));
            let up = at(&before, Some(n));
            let corner = at(&before, n.checked_sub(pixel));
            let predicted = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => paeth(left, up, corner),
                _ => return Err(malformed("a damaged stream: no such PNG filter")),
            };
            if let Some(to) = now.get_mut(n) {
                *to = byte.wrapping_add(predicted);
            }
        }
        out.extend_from_slice(now.get(..line.len()).unwrap_or_default());
        before = now;
    }
    Ok(out)
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, up, corner].map(i16::from);
    let p = a + b - c;
    let (da, db, dc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if da <= db && da <= dc {
        left
    } else if db <= dc {
        up
    } else {
        corner
    }
}
