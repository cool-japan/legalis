//! Where the records of a document are: the rules, articles, requirements or
//! statements that become one statute (or a few) each.
//!
//! The search is lexical, so it also works on a document that no parser
//! accepts because one of its records is malformed. A copy of the document
//! with some of its records left out ([`Records::keep`]) is what the
//! importers are given; everything outside the records stays as it is.

use crate::condition_expr::excerpt;
use crate::{LegalFormat, l4};
use std::ops::Range;

/// The records of a document, in document order.
#[derive(Debug)]
pub(crate) struct Records<'a> {
    source: &'a str,
    records: Vec<Record>,
    /// Elements that hold records and are nothing without them.
    containers: Vec<Range<usize>>,
    /// Elements of JSON arrays, which are separated by commas.
    json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Record {
    range: Range<usize>,
    /// The JSON array the record is in.
    list: usize,
}

/// How a format marks its records.
pub(crate) enum Layout {
    /// The outermost elements with one of these local names. When one of
    /// them contains elements called `inner`, those are the records.
    Xml {
        names: &'static [&'static str],
        inner: &'static [&'static str],
    },
    /// The elements of the arrays at these paths.
    Json(&'static [&'static [&'static str]]),
    /// Statements that start at a line.
    L4,
}

pub(crate) fn layout(format: LegalFormat) -> Option<Layout> {
    let xml = |names| Some(Layout::Xml { names, inner: &[] });
    match format {
        LegalFormat::AkomaNtoso | LegalFormat::LegalDocML => Some(Layout::Xml {
            names: &["article", "section", "rule", "paragraph"],
            inner: &["article", "section"],
        }),
        LegalFormat::LegalRuleML => xml(&["Rule", "LegalRule"]),
        LegalFormat::LKIF => xml(&["rule"]),
        LegalFormat::LegalCite => xml(&["citations"]),
        LegalFormat::MetaLex => xml(&["Article"]),
        LegalFormat::Mpeg21Rel => xml(&["grant"]),
        LegalFormat::Formex => xml(&["ARTICLE"]),
        LegalFormat::Niem => xml(&["Statute"]),
        LegalFormat::Bpmn => xml(&["process"]),
        LegalFormat::Dmn => xml(&["decision"]),
        LegalFormat::Cmmn => xml(&["case"]),
        LegalFormat::RuleML => xml(&["Implies"]),
        LegalFormat::Sbvr => xml(&["rule"]),
        LegalFormat::ClauseIo => Some(Layout::Json(&[&["sections"]])),
        LegalFormat::FinReg => Some(Layout::Json(&[&["requirements"]])),
        LegalFormat::Xbrl => Some(Layout::Json(&[&["facts"]])),
        LegalFormat::RegML => Some(Layout::Json(&[&["provisions"]])),
        LegalFormat::MiFID2 => Some(Layout::Json(&[&["transactions"], &["best_execution"]])),
        LegalFormat::Basel3 => Some(Layout::Json(&[
            &["capital_requirements"],
            &["liquidity_requirements"],
        ])),
        LegalFormat::SapLegal => Some(Layout::Json(&[&["obligations"], &["clauses"]])),
        LegalFormat::SalesforceContract => Some(Layout::Json(&[
            &["ContractTerms__c"],
            &["ContractClauses__c"],
        ])),
        LegalFormat::DocuSign => Some(Layout::Json(&[&["recipients", "signers"]])),
        LegalFormat::MsWordLegal => Some(Layout::Json(&[&["sections"], &["clause_library"]])),
        LegalFormat::PdfLegal => Some(Layout::Json(&[&["annotations"], &["form_fields"]])),
        LegalFormat::L4 => Some(Layout::L4),
        _ => None,
    }
}

impl<'a> Records<'a> {
    /// Finds the records of `source`; `None` when the format has none that
    /// can be told apart, or this document has none.
    pub(crate) fn find(source: &'a str, format: LegalFormat) -> Option<Self> {
        let mut found = Self {
            source,
            records: Vec::new(),
            containers: Vec::new(),
            json: false,
        };
        match layout(format)? {
            Layout::Xml { names, inner } => {
                if !source
                    .trim_start_matches('\u{feff}')
                    .trim_start()
                    .starts_with('<')
                {
                    return None;
                }
                xml::find(source, names, inner, &mut found);
            }
            Layout::Json(paths) => {
                found.json = true;
                for (list, path) in paths.iter().enumerate() {
                    for range in json::elements(source, path)? {
                        found.records.push(Record { range, list });
                    }
                }
            }
            Layout::L4 => {
                let starts = l4::statement_starts(source);
                for (n, &start) in starts.iter().enumerate() {
                    let end = starts.get(n + 1).copied().unwrap_or(source.len());
                    let range = start..end;
                    found.records.push(Record { range, list: 0 });
                }
            }
        }
        found.records.sort_by_key(|r| r.range.start);
        (!found.records.is_empty()).then_some(found)
    }

    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    /// The length of record `n` in bytes.
    pub(crate) fn size(&self, n: usize) -> usize {
        self.records.get(n).map_or(0, |r| r.range.len())
    }

    fn text(&self, range: Range<usize>) -> &'a str {
        self.source.get(range).unwrap_or_default()
    }

    /// Where record `n` is, for a message (records and lines count from 1).
    pub(crate) fn place(&self, n: usize) -> String {
        let start = self.records.get(n).map_or(0, |r| r.range.start);
        let line = self.text(0..start).matches('\n').count() + 1;
        format!("record {} of {}, line {line}", n + 1, self.len())
    }

    /// The beginning of record `n`.
    pub(crate) fn excerpt(&self, n: usize) -> String {
        let range = self.records.get(n).map_or(0..0, |r| r.range.clone());
        // Enough for the 60 characters of an excerpt, whatever they are.
        let text = self.text(range);
        let end = text
            .char_indices()
            .nth(400)
            .map_or(text.len(), |(at, _)| at);
        excerpt(text.get(..end).unwrap_or_default())
    }

    /// The document with the records for which `keep` says so, and with
    /// everything that is outside the records. An element that is left
    /// without any of its records is left out as well.
    pub(crate) fn keep(&self, keep: impl Fn(usize) -> bool) -> String {
        let mut cuts: Vec<Range<usize>> = Vec::new();
        let kept: Vec<&Record> = (0..self.len())
            .filter(|&n| keep(n))
            .filter_map(|n| self.records.get(n))
            .collect();
        if self.json {
            self.cut_json(&keep, &mut cuts);
        } else {
            for (n, record) in self.records.iter().enumerate() {
                if !keep(n) {
                    cuts.push(record.range.clone());
                }
            }
            for container in &self.containers {
                let from = kept.partition_point(|r| r.range.start < container.start);
                if kept
                    .get(from)
                    .is_none_or(|r| r.range.start >= container.end)
                {
                    cuts.push(container.clone());
                }
            }
            cuts.sort_by_key(|cut| (cut.start, std::cmp::Reverse(cut.end)));
        }
        let mut out = String::new();
        let mut at = 0;
        for cut in cuts {
            if cut.start >= at {
                out.push_str(self.text(at..cut.start));
            }
            at = at.max(cut.end);
        }
        out.push_str(self.text(at..self.source.len()));
        out
    }

    /// Cuts elements with one comma each, so that the lists stay lists.
    fn cut_json(&self, keep: &impl Fn(usize) -> bool, cuts: &mut Vec<Range<usize>>) {
        for (n, record) in self.records.iter().enumerate() {
            if keep(n) {
                continue;
            }
            let same = |m: &usize| self.records.get(*m).is_some_and(|r| r.list == record.list);
            let next = Some(n + 1).filter(same);
            // Up to the next element; the last ones back to the last that
            // is kept.
            let cut = match next.and_then(|m| self.records.get(m)) {
                Some(next) => record.range.start..next.range.start,
                None => {
                    let before = (0..n).rev().take_while(same).find(|&m| keep(m));
                    let start = before
                        .and_then(|m| self.records.get(m))
                        .map_or(record.range.start, |r| r.range.end);
                    start..record.range.end
                }
            };
            cuts.push(cut);
        }
        cuts.sort_by_key(|cut| (cut.start, std::cmp::Reverse(cut.end)));
    }
}

mod xml {
    use super::{Record, Records};
    use std::ops::Range;

    enum Tag<'a> {
        Open(&'a str),
        Close(&'a str),
        Empty(&'a str),
    }

    /// The tag at `start` (a `<`) and its end; `None` for anything else.
    fn tag(source: &str, start: usize) -> (Option<Tag<'_>>, usize) {
        let rest = source.get(start..).unwrap_or_default();
        for (open, close) in [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")] {
            if let Some(body) = rest.strip_prefix(open) {
                let end = body.find(close).map(|at| open.len() + at + close.len());
                return (None, start + end.unwrap_or(rest.len()));
            }
        }
        // The end of the tag; a `<` inside it means that it has none.
        let mut quote = None;
        let mut end = rest.len();
        let mut closed = false;
        for (at, b) in rest.bytes().enumerate().skip(1) {
            match (quote, b) {
                (_, b'<') => {
                    end = at;
                    break;
                }
                (Some(q), b) if b == q => quote = None,
                (None, b'"' | b'\'') => quote = Some(b),
                (None, b'>') => {
                    end = at + 1;
                    closed = true;
                    break;
                }
                _ => {}
            }
        }
        let inside = rest.get(1..end).unwrap_or_default();
        let inside = inside.strip_suffix('>').unwrap_or(inside);
        let (closing, name) = match inside.strip_prefix('/') {
            Some(name) => (true, name),
            None => (false, inside),
        };
        let name = name
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or_default();
        let name = name.rsplit(':').next().unwrap_or_default();
        let tag = if name.is_empty() || name.starts_with('!') {
            None
        } else if closing {
            Some(Tag::Close(name))
        } else if closed && inside.ends_with('/') {
            Some(Tag::Empty(name))
        } else {
            Some(Tag::Open(name))
        };
        (tag, start + end.max(1))
    }

    struct Candidate<'a> {
        name: &'a str,
        range: Range<usize>,
        /// Whether it has its end tag.
        closed: bool,
        /// Whether an `inner` element is somewhere inside.
        holds_inner: bool,
        parent: Option<usize>,
    }

    pub(super) fn find(source: &str, names: &[&str], inner: &[&str], found: &mut Records<'_>) {
        let mut candidates: Vec<Candidate<'_>> = Vec::new();
        // Open elements, with their candidate.
        let mut open: Vec<(&str, Option<usize>)> = Vec::new();
        let mut at = 0;
        while let Some(start) = source.get(at..).and_then(|r| r.find('<')).map(|n| at + n) {
            let (tag, end) = tag(source, start);
            at = end;
            let (name, empty) = match tag {
                Some(Tag::Open(name)) => (name, false),
                Some(Tag::Empty(name)) => (name, true),
                Some(Tag::Close(name)) => {
                    // A tag that closes nothing belongs to a malformed
                    // record; one that closes an outer element ends the
                    // elements inside it that have no end tag.
                    if let Some(from) = open.iter().rposition(|(n, _)| *n == name) {
                        for (depth, (_, candidate)) in open.drain(from..).enumerate() {
                            if let Some(c) = candidate.and_then(|c| candidates.get_mut(c)) {
                                c.range.end = if depth == 0 { end } else { start };
                                c.closed = depth == 0;
                            }
                        }
                    }
                    continue;
                }
                None => continue,
            };
            let candidate = names.contains(&name).then(|| {
                let parent = open.iter().rev().find_map(|(_, c)| *c);
                candidates.push(Candidate {
                    name,
                    range: start..if empty { end } else { source.len() },
                    closed: empty,
                    holds_inner: false,
                    parent,
                });
                candidates.len() - 1
            });
            if !empty {
                open.push((name, candidate));
            }
        }
        // An element without an end tag ends where the next record starts:
        // it does not contain it.
        for n in 0..candidates.len() {
            let next = candidates.get(n + 1).map(|c| c.range.start);
            if let Some(c) = candidates.get_mut(n)
                && !c.closed
            {
                c.range.end = next.map_or(c.range.end, |next| next.min(c.range.end));
            }
        }
        for n in 0..candidates.len() {
            // The parent may have turned out not to contain its children.
            let mut parent = candidates.get(n).and_then(|c| c.parent);
            let start = candidates.get(n).map_or(0, |c| c.range.start);
            while let Some(p) = parent.and_then(|p| candidates.get(p)) {
                if p.range.end > start {
                    break;
                }
                parent = p.parent;
            }
            let is_inner = candidates.get(n).is_some_and(|c| inner.contains(&c.name));
            if let Some(c) = candidates.get_mut(n) {
                c.parent = parent;
            }
            while let Some(p) = parent.filter(|_| is_inner) {
                let Some(p) = candidates.get_mut(p) else {
                    break;
                };
                p.holds_inner = true;
                parent = p.parent;
            }
        }
        for c in &candidates {
            let parent = c.parent.and_then(|p| candidates.get(p));
            // Inside a record nothing is a record; inside a container only
            // the `inner` elements are.
            let mut ancestor = parent;
            let mut in_record = false;
            while let Some(a) = ancestor {
                in_record |= !a.holds_inner;
                ancestor = a.parent.and_then(|p| candidates.get(p));
            }
            if in_record || (parent.is_some() && !inner.contains(&c.name)) {
                continue;
            }
            if c.holds_inner {
                found.containers.push(c.range.clone());
            } else {
                let range = c.range.clone();
                found.records.push(Record { range, list: 0 });
            }
        }
    }
}

mod json {
    use std::ops::Range;

    fn skip_space(bytes: &[u8], mut at: usize) -> usize {
        while bytes.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        at
    }

    /// The end of the value at `at`: the next `,` or closing bracket that
    /// is not inside it. What the value looks like does not matter, as long
    /// as its brackets and quotation marks are complete.
    fn end(bytes: &[u8], mut at: usize) -> Option<usize> {
        let mut open = Vec::new();
        loop {
            match *bytes.get(at)? {
                b'"' => {
                    at += 1;
                    while *bytes.get(at)? != b'"' {
                        at += if bytes.get(at) == Some(&b'\\') { 2 } else { 1 };
                    }
                }
                b'{' => open.push(b'}'),
                b'[' => open.push(b']'),
                b @ (b'}' | b']') => match open.pop() {
                    None => return Some(at),
                    Some(expected) if expected != b => return None,
                    Some(_) => {}
                },
                b',' if open.is_empty() => return Some(at),
                _ => {}
            }
            at += 1;
        }
    }

    /// The parts of the array or object at `at`, without the space around
    /// them.
    fn parts(bytes: &[u8], at: usize, brackets: [u8; 2]) -> Option<Vec<Range<usize>>> {
        let mut parts = Vec::new();
        if *bytes.get(at)? != brackets[0] {
            return None;
        }
        let mut at = skip_space(bytes, at + 1);
        if bytes.get(at) == Some(&brackets[1]) {
            return Some(parts);
        }
        loop {
            let stop = end(bytes, at)?;
            let mut last = stop;
            while last > at && bytes.get(last - 1).is_some_and(u8::is_ascii_whitespace) {
                last -= 1;
            }
            parts.push(at..last);
            match *bytes.get(stop)? {
                b',' => at = skip_space(bytes, stop + 1),
                b if b == brackets[1] => return Some(parts),
                _ => return None,
            }
        }
    }

    /// The start of the value of `key` in the object at `at`.
    fn member(source: &str, at: usize, key: &str) -> Option<Option<usize>> {
        let bytes = source.as_bytes();
        for part in parts(bytes, at, *b"{}")? {
            let text = source.get(part.clone())?;
            let Some(rest) = text
                .strip_prefix('"')
                .and_then(|t| t.strip_prefix(key))
                .and_then(|t| t.strip_prefix('"'))
            else {
                continue;
            };
            if let Some(value) = rest.trim_start().strip_prefix(':') {
                return Some(Some(part.end - value.trim_start().len()));
            }
        }
        Some(None)
    }

    /// The elements of the array at `path`; none when there is no such
    /// array, `None` when the document has no structure to find it in.
    pub(super) fn elements(source: &str, path: &[&str]) -> Option<Vec<Range<usize>>> {
        let bytes = source.as_bytes();
        let start = source.len() - source.trim_start_matches('\u{feff}').len();
        let mut at = skip_space(bytes, start);
        for key in path {
            match member(source, at, key)? {
                Some(value) => at = value,
                None => return Some(Vec::new()),
            }
        }
        if bytes.get(at) != Some(&b'[') {
            return Some(Vec::new());
        }
        parts(bytes, at, *b"[]")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(source: &str, format: LegalFormat) -> Vec<String> {
        Records::find(source, format).map_or_else(Vec::new, |found| {
            let text = |r: &Record| source[r.range.clone()].to_string();
            found.records.iter().map(text).collect()
        })
    }

    #[test]
    fn xml_records_are_found_in_a_broken_document() {
        let source = "<k:r><!-- <rule> --><k:rule id='1'>a</k:rule><rule id='2'>b\
                      <rule id=\"3><rule id='4' x='>'>c<![CDATA[</rule>]]></rule><rule/><p></r>";
        assert_eq!(
            texts(source, LegalFormat::LKIF),
            [
                "<k:rule id='1'>a</k:rule>",
                "<rule id='2'>b",
                "<rule id=\"3>",
                "<rule id='4' x='>'>c<![CDATA[</rule>]]></rule>",
                "<rule/>",
            ]
        );
        // The last record has no end tag; the end tag of the root stays.
        let source = "<r><rule>a</rule><rule>b</r>";
        assert_eq!(
            texts(source, LegalFormat::LKIF),
            ["<rule>a</rule>", "<rule>b"]
        );
        let found = Records::find(source, LegalFormat::LKIF).expect("records");
        assert_eq!(found.keep(|n| n == 0), "<r><rule>a</rule></r>");
        assert_eq!(found.keep(|n| n == 1), "<r><rule>b</r>");
    }

    #[test]
    fn a_nested_rule_belongs_to_the_rule_around_it() {
        let source = "<r><rule>a<rule>b</rule></rule><rule>c</rule></r>";
        assert_eq!(
            texts(source, LegalFormat::LKIF),
            ["<rule>a<rule>b</rule></rule>", "<rule>c</rule>"]
        );
    }

    #[test]
    fn articles_are_the_records_and_chapters_go_with_them() {
        let source = "<act><section><heading>H</heading><article>1</article>\
                      <paragraph>x</paragraph><article>2<paragraph>y</paragraph></article></section>\
                      <article>3</article><paragraph>4</paragraph></act>";
        assert_eq!(
            texts(source, LegalFormat::AkomaNtoso),
            [
                "<article>1</article>",
                "<article>2<paragraph>y</paragraph></article>",
                "<article>3</article>",
                "<paragraph>4</paragraph>",
            ]
        );
        let found = Records::find(source, LegalFormat::AkomaNtoso).expect("records");
        assert_eq!(found.keep(|n| n == 2), "<act><article>3</article></act>");
        assert!(
            found
                .keep(|n| n == 1)
                .starts_with("<act><section><heading>")
        );
        assert_eq!(found.keep(|_| true), source);
    }

    #[test]
    fn json_lists_stay_lists() {
        let source = r#"{"m": {"requirements": [0]}, "requirements": [ {"a": "],\""} , {"b" 1}, 3 ], "z": 1}"#;
        let found = Records::find(source, LegalFormat::FinReg).expect("records");
        assert_eq!(
            texts(source, LegalFormat::FinReg),
            [r#"{"a": "],\""}"#, r#"{"b" 1}"#, "3"]
        );
        let list = |kept: &[usize]| {
            let text = found.keep(|n| kept.contains(&n)).replace(r#"{"b" 1}"#, "1");
            let value: serde_json::Value = serde_json::from_str(&text).expect(&text);
            value["requirements"].as_array().map_or(0, Vec::len)
        };
        for kept in [
            &[0usize, 1, 2][..],
            &[0],
            &[1],
            &[2],
            &[0, 2],
            &[0, 1],
            &[1, 2],
            &[],
        ] {
            assert_eq!(list(kept), kept.len(), "{kept:?}");
        }
        for broken in [
            "",
            "{",
            "[",
            r#"{"requirements": [{]}"#,
            r#"{"requirements": [1"#,
        ] {
            assert!(
                Records::find(broken, LegalFormat::FinReg).is_none(),
                "{broken}"
            );
        }
        let nested = r#"{"recipients": {"signers": [1, 2]}}"#;
        assert_eq!(texts(nested, LegalFormat::DocuSign), ["1", "2"]);
    }

    #[test]
    fn l4_statements_are_records() {
        let source = "// c\nRULE a WHEN x\n THEN P MAY y\n\nRULE b\nRULE c THEN P MAY z";
        let found = Records::find(source, LegalFormat::L4).expect("records");
        assert_eq!(found.len(), 3);
        assert_eq!(found.place(1), "record 2 of 3, line 5");
        assert_eq!(
            found.keep(|n| n != 1),
            "// c\nRULE a WHEN x\n THEN P MAY y\n\nRULE c THEN P MAY z"
        );
    }

    proptest::proptest! {
        #[test]
        fn no_text_panics_and_keeping_all_changes_nothing(
            parts in proptest::collection::vec(proptest::sample::select(vec![
                "<rule", "<rule>", "</rule>", "<article>", "</article>", "<section>", "</section>",
                "<", ">", "/>", "\"", "'", "<!--", "-->", "<![CDATA[", "]]>", "<?", "é", "{", "}",
                "[", "]", ",", ":", "\"requirements\"", "\\", "RULE x\n", "THEN y\n", "\n", " ",
            ]), 0..40),
            keep: u64,
        ) {
            let source = parts.concat();
            for format in crate::LegalConverter::new().supported_imports() {
                if let Some(found) = Records::find(&source, format) {
                    proptest::prop_assert_eq!(found.keep(|_| true), source.clone());
                    let some = found.keep(|n| keep >> (n % 64) & 1 == 1);
                    proptest::prop_assert!(some.len() <= source.len());
                    for n in 0..found.len() {
                        let _ = (found.place(n), found.excerpt(n), found.size(n));
                    }
                }
            }
        }
    }
}
