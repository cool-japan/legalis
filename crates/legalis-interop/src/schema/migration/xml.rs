//! Positions of the elements and attributes of an XML document.

use super::{Action, Changes, excerpt, not_well_formed};
use crate::InteropResult;
use quick_xml::escape;
use std::ops::Range;

struct Attribute {
    name: Range<usize>,
    /// Between the quotation marks.
    value: Range<usize>,
    /// The attribute with the white space before it.
    whole: Range<usize>,
}

struct Element {
    /// The name in the start tag and, unless the tag is empty, the end tag.
    names: Vec<Range<usize>>,
    attributes: Vec<Attribute>,
    /// Between the tags; empty at the `/` of an empty tag.
    content: Range<usize>,
    whole: Range<usize>,
    empty_tag: bool,
    /// Whether the content has markup (elements, comments, CDATA).
    markup: bool,
}

/// An XML document, scanned.
pub(super) struct Document<'t> {
    text: &'t str,
    /// In the order of the start tags: the first one is the root.
    elements: Vec<Element>,
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == ':')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.' | '\u{b7}'))
}

impl<'t> Document<'t> {
    pub(super) fn scan(text: &'t str) -> InteropResult<Self> {
        let mut document = Self {
            text,
            elements: Vec::new(),
        };
        let mut open: Vec<usize> = Vec::new();
        let mut at = 0;
        while let Some(found) = text.get(at..).and_then(|rest| rest.find('<')) {
            let start = at + found;
            document.check_text(at..start, open.is_empty())?;
            let rest = text.get(start..).unwrap_or_default();
            let skipped = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")]
                .into_iter()
                .find(|(begin, _)| rest.starts_with(begin));
            if let Some((begin, end)) = skipped {
                let length = rest
                    .get(begin.len()..)
                    .and_then(|r| r.find(end))
                    .ok_or_else(|| not_well_formed("XML", text, start))?;
                if let Some(element) = open.last().and_then(|&e| document.elements.get_mut(e)) {
                    element.markup = true;
                } else if begin == "<![CDATA[" {
                    return Err(not_well_formed("XML", text, start));
                }
                at = start + begin.len() + length + end.len();
            } else if rest.starts_with("<!") {
                if !document.elements.is_empty() {
                    return Err(not_well_formed("XML", text, start));
                }
                at = start
                    + declaration_length(rest)
                        .ok_or_else(|| not_well_formed("XML", text, start))?;
            } else if rest.starts_with("</") {
                at = document.end_tag(start, &mut open)?;
            } else {
                at = document.start_tag(start, &mut open)?;
            }
        }
        document.check_text(at..text.len(), open.is_empty())?;
        if !open.is_empty() || document.elements.is_empty() {
            return Err(not_well_formed("XML", text, text.len()));
        }
        Ok(document)
    }

    /// Outside the root element there is only white space.
    fn check_text(&self, range: Range<usize>, outside: bool) -> InteropResult<()> {
        let start = range.start;
        let text = self.text.get(range).unwrap_or_default();
        if outside && !text.trim_start_matches('\u{feff}').trim().is_empty() {
            return Err(not_well_formed("XML", self.text, start));
        }
        Ok(())
    }

    fn name_at(&self, at: usize) -> InteropResult<Range<usize>> {
        let rest = self.text.get(at..).unwrap_or_default();
        let length = rest
            .find(|c: char| c.is_whitespace() || "/>=<\"'".contains(c))
            .unwrap_or(rest.len());
        if is_name(rest.get(..length).unwrap_or_default()) {
            Ok(at..at + length)
        } else {
            Err(not_well_formed("XML", self.text, at))
        }
    }

    fn skip_space(&self, at: usize) -> usize {
        let rest = self.text.get(at..).unwrap_or_default();
        self.text.len() - rest.trim_start().len()
    }

    fn end_tag(&mut self, start: usize, open: &mut Vec<usize>) -> InteropResult<usize> {
        let malformed = || not_well_formed("XML", self.text, start);
        let name = self.name_at(start + 2)?;
        let close = self.skip_space(name.end);
        if !self.text.get(close..).unwrap_or_default().starts_with('>') {
            return Err(malformed());
        }
        let index = open.pop().ok_or_else(malformed)?;
        let expected = self.elements.get(index).and_then(|e| e.names.first());
        if expected.and_then(|r| self.text.get(r.clone())) != self.text.get(name.clone()) {
            return Err(malformed());
        }
        if let Some(element) = self.elements.get_mut(index) {
            element.names.push(name);
            element.content.end = start;
            element.whole.end = close + 1;
        }
        Ok(close + 1)
    }

    fn start_tag(&mut self, start: usize, open: &mut Vec<usize>) -> InteropResult<usize> {
        match open.last().copied() {
            Some(parent) => {
                if let Some(parent) = self.elements.get_mut(parent) {
                    parent.markup = true;
                }
            }
            None if !self.elements.is_empty() => {
                return Err(not_well_formed("XML", self.text, start));
            }
            None => {}
        }
        let name = self.name_at(start + 1)?;
        let mut at = name.end;
        let mut attributes: Vec<Attribute> = Vec::new();
        let (end, empty_tag) = loop {
            let next = self.skip_space(at);
            let rest = self.text.get(next..).unwrap_or_default();
            if rest.starts_with('>') {
                break (next + 1, false);
            }
            if rest.starts_with("/>") {
                break (next + 2, true);
            }
            let attribute = self.name_at(next)?;
            let equals = self.skip_space(attribute.end);
            let quote = self.skip_space(equals + 1);
            let malformed = || not_well_formed("XML", self.text, next);
            let mark = self.text.get(quote..).and_then(|r| r.chars().next());
            if next == at
                || !self.text.get(equals..).unwrap_or_default().starts_with('=')
                || !matches!(mark, Some('"' | '\''))
            {
                return Err(malformed());
            }
            let length = mark
                .and_then(|mark| self.text.get(quote + 1..)?.find(mark))
                .ok_or_else(malformed)?;
            let value = quote + 1..quote + 1 + length;
            let same = |other: &Attribute| {
                self.text.get(other.name.clone()) == self.text.get(attribute.clone())
            };
            if attributes.iter().any(same)
                || self
                    .text
                    .get(value.clone())
                    .unwrap_or_default()
                    .contains('<')
            {
                return Err(malformed());
            }
            attributes.push(Attribute {
                name: attribute,
                whole: at..value.end + 1,
                value,
            });
            at = attributes.last().map_or(at, |a| a.whole.end);
        };
        let content = if empty_tag { end - 2 } else { end };
        self.elements.push(Element {
            names: vec![name],
            attributes,
            content: content..content,
            whole: start..end,
            empty_tag,
            markup: false,
        });
        if !empty_tag {
            open.push(self.elements.len() - 1);
        }
        Ok(end)
    }

    fn is(&self, range: &Range<usize>, name: &str) -> bool {
        self.text.get(range.clone()) == Some(name)
    }

    fn named<'d>(&'d self, name: &'d str) -> impl Iterator<Item = (usize, &'d Element)> + 'd {
        self.elements
            .iter()
            .enumerate()
            .filter(move |(_, e)| e.names.first().is_some_and(|n| self.is(n, name)))
    }

    fn attribute<'d>(&self, element: &'d Element, name: &str) -> Option<&'d Attribute> {
        element.attributes.iter().find(|a| self.is(&a.name, name))
    }

    pub(super) fn apply(&self, action: &Action<'_>, changes: &mut Changes) {
        match action {
            Action::Rename { from, to } => self.rename(from, to, changes),
            Action::Add { name, value } => self.add(name, value, changes),
            Action::Remove { name } => {
                for (n, element) in self.named(name) {
                    if n == 0 {
                        changes.refuse("it is the root element");
                    } else {
                        changes.fields += 1;
                        changes.replace(element.whole.clone(), "");
                    }
                }
                for element in &self.elements {
                    if let Some(attribute) = self.attribute(element, name) {
                        changes.fields += 1;
                        changes.replace(attribute.whole.clone(), "");
                    }
                }
            }
            Action::Transform { field, function } => {
                let mut transform = |range: &Range<usize>, element: Option<&Element>| {
                    let raw = self.text.get(range.clone()).unwrap_or_default();
                    if element.is_some_and(|e| e.markup) {
                        changes.refuse("the element contains more than text");
                        return;
                    }
                    let new = escape::unescape(raw)
                        .map_err(|e| e.to_string())
                        .and_then(|value| function(&value));
                    match new {
                        Ok(new) => {
                            changes.fields += 1;
                            let new = escape::escape(new.as_str()).into_owned();
                            // `<a/>` has no place for a text.
                            let name = element.filter(|e| e.empty_tag && !new.is_empty());
                            match name.and_then(|e| e.names.first()) {
                                Some(name) => {
                                    let name = self.text.get(name.clone()).unwrap_or_default();
                                    let range = range.start..range.start + 2;
                                    changes.replace(range, format!(">{new}</{name}>"));
                                }
                                None => changes.replace(range.clone(), new),
                            }
                        }
                        Err(why) => changes.refuse(format!("{}: {why}", excerpt(raw))),
                    }
                };
                for (_, element) in self.named(field) {
                    transform(&element.content, Some(element));
                }
                for element in &self.elements {
                    if let Some(attribute) = self.attribute(element, field) {
                        transform(&attribute.value, None);
                    }
                }
            }
        }
    }

    fn rename(&self, from: &str, to: &str, changes: &mut Changes) {
        if from == to {
            return;
        }
        let found = |changes: &Changes| changes.fields + changes.refused.len();
        let before = found(changes);
        let taken = self.named(to).next().is_some();
        for (_, element) in self.named(from) {
            if taken {
                changes.refuse(format!("the document already has an element '{to}'"));
                continue;
            }
            changes.fields += 1;
            for name in &element.names {
                changes.replace(name.clone(), to);
            }
        }
        for element in &self.elements {
            let Some(attribute) = self.attribute(element, from) else {
                continue;
            };
            if self.attribute(element, to).is_some() {
                changes.refuse(format!("an element already has an attribute '{to}'"));
                continue;
            }
            changes.fields += 1;
            changes.replace(attribute.name.clone(), to);
        }
        if found(changes) > before && !is_name(to) {
            *changes = Changes::default();
            changes.refuse(format!("'{to}' is not an XML name"));
        }
    }

    /// Adds a child element at the end of the root.
    fn add(&self, name: &str, value: &str, changes: &mut Changes) {
        let Some(root) = self.elements.first() else {
            return;
        };
        if self.attribute(root, name).is_some() || self.is_child_of_root(name) {
            return;
        }
        if !is_name(name) {
            changes.refuse(format!("'{name}' is not an XML name"));
            return;
        }
        let child = format!("<{name}>{}</{name}>", escape::escape(value));
        changes.fields += 1;
        if root.empty_tag {
            let root_name = root
                .names
                .first()
                .and_then(|n| self.text.get(n.clone()))
                .unwrap_or_default();
            changes.replace(
                root.content.start..root.whole.end,
                format!(">{child}</{root_name}>"),
            );
        } else {
            changes.replace(root.content.end..root.content.end, child);
        }
    }

    fn is_child_of_root(&self, name: &str) -> bool {
        let mut end = 0;
        self.elements.iter().skip(1).any(|element| {
            // An element that starts inside the previous child is deeper.
            let child = element.whole.start >= end;
            if child {
                end = element.whole.end;
            }
            child && element.names.first().is_some_and(|n| self.is(n, name))
        })
    }
}

/// The length of `<!DOCTYPE ...>` with an internal subset and quoted parts.
fn declaration_length(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut brackets = 0i32;
    for (at, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') => brackets += 1,
            (None, ']') => brackets -= 1,
            (None, '>') if brackets == 0 => return Some(at + 1),
            _ => {}
        }
    }
    None
}
