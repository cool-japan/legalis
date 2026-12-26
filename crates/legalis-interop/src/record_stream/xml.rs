//! The records of an XML document, some at a time.
//!
//! What is a record is decided as in [`crate::records`]: the outermost
//! elements with certain names, or the `inner` ones inside of them.

use super::{Limits, Part, Parts, malformed, text};
use crate::InteropResult;
use crate::xml_tree::MAX_DEPTH;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::io::BufRead;

struct Open {
    /// The start tag, as in the source, and the name in it.
    tag: Vec<u8>,
    name: Vec<u8>,
    /// Where the start tag is in the part that is being read. (In a later
    /// part all start tags are at its beginning.)
    at: usize,
    /// Whether this is one of the elements that can be records.
    candidate: bool,
    /// Whether one of the `inner` elements is inside.
    container: bool,
}

pub(crate) struct XmlParts<R: BufRead> {
    reader: Reader<R>,
    names: &'static [&'static str],
    inner: &'static [&'static str],
    limits: Limits,
    /// The part that is being read.
    part: Vec<u8>,
    records: usize,
    /// The end of the last record in `part`, or of the start tags that it
    /// begins with.
    last_end: usize,
    open: Vec<Open>,
    event: Vec<u8>,
    peak: usize,
    done: bool,
}

impl<R: BufRead> XmlParts<R> {
    pub(super) fn new(
        reader: R,
        names: &'static [&'static str],
        inner: &'static [&'static str],
        limits: Limits,
    ) -> Self {
        Self {
            reader: Reader::from_reader(reader),
            names,
            inner,
            limits,
            part: Vec::new(),
            records: 0,
            last_end: 0,
            open: Vec::new(),
            event: Vec::new(),
            peak: 0,
            done: false,
        }
    }

    /// Whether an element with this name can be a record at this place.
    fn can_be_record(&self, name: &[u8]) -> bool {
        let is_one_of = |names: &[&str]| names.iter().any(|n| n.as_bytes() == name);
        if !self.open.iter().any(|o| o.candidate) {
            return is_one_of(self.names);
        }
        is_one_of(self.inner)
    }

    fn start(&mut self, content: &[u8], full_name: &[u8], local_name: &[u8]) -> InteropResult<()> {
        if self.open.len() >= MAX_DEPTH {
            return Err(malformed(format!(
                "XML parse error: more than {MAX_DEPTH} nested elements"
            )));
        }
        let candidate = self.can_be_record(local_name);
        if candidate {
            for outer in self.open.iter_mut().filter(|o| o.candidate) {
                outer.container = true;
            }
        }
        let tag = [b"<", content, b">"].concat();
        let at = self.part.len();
        self.part.extend_from_slice(&tag);
        self.open.push(Open {
            tag,
            name: full_name.to_vec(),
            at,
            candidate,
            container: false,
        });
        Ok(())
    }

    /// Closes the innermost element; the part before it, when it was a
    /// record and that part is full.
    fn end(&mut self, content: &[u8]) -> InteropResult<Option<Part>> {
        let Some(element) = self.open.pop() else {
            return Err(malformed("XML parse error: an end tag without a start tag"));
        };
        self.part.extend_from_slice(b"</");
        self.part.extend_from_slice(content);
        self.part.push(b'>');
        if element.candidate && !element.container {
            return self.record(element.at);
        }
        Ok(None)
    }

    /// Counts the record that starts at `at` and ends here.
    fn record(&mut self, at: usize) -> InteropResult<Option<Part>> {
        let full = self.records >= self.limits.records || at >= self.limits.bytes;
        let mut finished = None;
        if full && self.records > 0 {
            finished = Some(self.cut(at)?);
        }
        self.records += 1;
        self.last_end = self.part.len();
        Ok(finished)
    }

    /// Takes the part before the record at `at`. Elements that were opened
    /// after the last record go with the new one: without a record, a
    /// section would be taken for one itself.
    fn cut(&mut self, at: usize) -> InteropResult<Part> {
        let stay = self.open.partition_point(|o| o.at < self.last_end);
        let at = self.open.get(stay).map_or(at, |o| o.at.min(at));
        let rest = self.part.split_off(at);
        let mut finished = std::mem::take(&mut self.part);
        for element in self.open.iter().take(stay).rev() {
            finished.extend_from_slice(b"</");
            finished.extend_from_slice(&element.name);
            finished.push(b'>');
        }
        for element in self.open.iter_mut().take(stay) {
            element.at = 0;
            self.part.extend_from_slice(&element.tag);
        }
        let shift = self.part.len();
        for element in self.open.iter_mut().skip(stay) {
            element.at = element.at - at + shift;
        }
        self.part.extend_from_slice(&rest);
        Ok(Part {
            text: text(finished)?,
            records: std::mem::take(&mut self.records),
            lines: 0,
        })
    }

    fn step(&mut self, event: &Event<'_>) -> InteropResult<Option<Part>> {
        let mut raw = |start: &str, content: &[u8], end: &str| {
            self.part.extend_from_slice(start.as_bytes());
            self.part.extend_from_slice(content);
            self.part.extend_from_slice(end.as_bytes());
        };
        match event {
            Event::Start(start) => {
                let name = start.name();
                self.start(start, name.as_ref(), name.local_name().as_ref())?;
            }
            Event::End(end) => return self.end(end),
            Event::Empty(element) => {
                let at = self.part.len();
                let name = element.name();
                let candidate = self.can_be_record(name.local_name().as_ref());
                self.part.push(b'<');
                self.part.extend_from_slice(element);
                self.part.extend_from_slice(b"/>");
                if candidate {
                    for outer in self.open.iter_mut().filter(|o| o.candidate) {
                        outer.container = true;
                    }
                    return self.record(at);
                }
            }
            Event::Text(content) => raw("", content, ""),
            Event::CData(content) => raw("<![CDATA[", content, "]]>"),
            Event::Comment(content) => raw("<!--", content, "-->"),
            Event::Decl(content) => raw("<?", content, "?>"),
            Event::PI(content) => raw("<?", content, "?>"),
            Event::DocType(content) => raw("<!DOCTYPE ", content, ">"),
            Event::GeneralRef(content) => raw("&", content, ";"),
            Event::Eof => {
                if let Some(element) = self.open.last() {
                    return Err(malformed(format!(
                        "XML parse error: the element '{}' is not closed",
                        String::from_utf8_lossy(&element.name)
                    )));
                }
                self.done = true;
                return Ok(Some(Part {
                    text: text(std::mem::take(&mut self.part))?,
                    records: std::mem::take(&mut self.records),
                    lines: 0,
                }));
            }
        }
        Ok(None)
    }
}

impl<R: BufRead> Parts for XmlParts<R> {
    fn next_part(&mut self) -> InteropResult<Option<Part>> {
        while !self.done {
            let mut buffer = std::mem::take(&mut self.event);
            buffer.clear();
            let event = self
                .reader
                .read_event_into(&mut buffer)
                .map_err(|e| malformed(format!("XML parse error: {e}")))?;
            let result = self.step(&event);
            drop(event);
            self.peak = self.peak.max(self.part.len() + buffer.len());
            self.event = buffer;
            let finished = result?;
            if let Some(part) = finished {
                self.peak = self.peak.max(self.part.len() + part.text.len());
                return Ok(Some(part));
            }
        }
        Ok(None)
    }

    fn peak(&self) -> usize {
        self.peak
    }
}
