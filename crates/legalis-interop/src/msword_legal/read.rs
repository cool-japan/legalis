//! The content controls of a Word document (ECMA-376, WordprocessingML).

use super::{
    MsWordClause, MsWordField, MsWordLegalDocument, MsWordMetadata, MsWordSection, known_type,
};
use crate::condition_expr::excerpt;
use crate::xml_tree::{self, Element, Node};
use crate::{ConversionReport, InteropError, InteropResult, LegalFormat, zip_file};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The tags of the controls that this crate writes begin with this.
pub(super) const OWN: &str = "legalis:";

/// The beginning of the files of Word 97 to 2003, and of every document
/// with a password.
const COMPOUND_FILE: &[u8] = &[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];

/// Most tags and attributes in all parts of a document. Each takes many times
/// its bytes when it is read.
const MAX_MARKUP: usize = 8_000_000;

/// What this crate writes in front of values in its clauses and fields.
const LABELS: [&str; 11] = [
    "Id:",
    "Type:",
    "Required:",
    "Risk:",
    "Condition:",
    "Field:",
    "Value:",
    "Description:",
    "Clause library",
    ":",
    "",
];

fn check_markup<'a>(parts: impl Iterator<Item = &'a [u8]>) -> InteropResult<()> {
    let markup: usize = parts
        .map(|part| part.iter().filter(|b| matches!(b, b'<' | b'=')).count())
        .sum();
    if markup > MAX_MARKUP {
        return Err(InteropError::ParseError(format!(
            "the Word document has more than {MAX_MARKUP} tags and attributes"
        )));
    }
    Ok(())
}

pub(super) fn document(file: &[u8]) -> InteropResult<(MsWordLegalDocument, ConversionReport)> {
    if file.starts_with(COMPOUND_FILE) {
        return Err(InteropError::UnsupportedFeature(
            "the file is a Word 97-2003 document or has a password; save it as .docx without one"
                .to_string(),
        ));
    }
    let is_part = |name: &str| name.ends_with(".xml") || name.ends_with(".rels");
    let parts = zip_file::read(file, is_part)?;
    check_markup(parts.values().map(Vec::as_slice))?;
    Package::Files(parts).read()
}

/// A document that is one XML text ("Word XML document", Flat OPC).
pub(super) fn flat_document(
    source: &str,
) -> InteropResult<(MsWordLegalDocument, ConversionReport)> {
    check_markup(std::iter::once(source.as_bytes()))?;
    let mut parts = BTreeMap::new();
    for part in xml_tree::read(source)?.find_all(&["part"]) {
        let name = part.attribute("name").unwrap_or_default();
        if let Some(data) = part.child("xmlData") {
            let name = name.trim_start_matches('/').to_string();
            parts.insert(name, data.clone());
        }
    }
    Package::Elements(parts).read()
}

/// The parts of a document, by their names without the first `/`.
enum Package {
    Files(BTreeMap<String, Vec<u8>>),
    Elements(BTreeMap<String, Element>),
}

/// `target` seen from the part `source`.
fn resolve(source: &str, target: &str) -> String {
    let mut path: Vec<&str> = source.split('/').collect();
    path.pop();
    if target.starts_with('/') {
        path.clear();
    }
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => drop(path.pop()),
            segment => path.push(segment),
        }
    }
    path.join("/")
}

impl Package {
    /// The part `name`; its elements are the children of the result.
    fn part(&self, name: &str) -> InteropResult<Option<Element>> {
        match self {
            Self::Files(parts) => {
                let Some(content) = parts.get(name) else {
                    return Ok(None);
                };
                let text = match content.as_slice() {
                    [0xff, 0xfe, ..] | [0xfe, 0xff, ..] => crate::pdf_file::text::decode(content),
                    _ => std::str::from_utf8(content)
                        .map_err(|e| InteropError::ParseError(format!("Word part '{name}': {e}")))?
                        .to_string(),
                };
                let element = xml_tree::read(text.trim_start_matches('\u{feff}'))
                    .map_err(|e| InteropError::ParseError(format!("Word part '{name}': {e}")))?;
                Ok(Some(element))
            }
            Self::Elements(parts) => Ok(parts.get(name).cloned()),
        }
    }

    /// The parts that `source` refers to with the relationship `kind`.
    fn related(&self, source: &str, kind: &str) -> InteropResult<Vec<String>> {
        let (folder, file) = source.rsplit_once('/').unwrap_or(("", source));
        let slash = if folder.is_empty() { "" } else { "/" };
        let name = format!("{folder}{slash}_rels/{file}.rels");
        let Some(relationships) = self.part(&name)? else {
            return Ok(Vec::new());
        };
        // The strict and the transitional form have other addresses.
        let is_kind = |r: &&Element| {
            r.attribute("Type")
                .and_then(|t| t.rsplit('/').next())
                .is_some_and(|t| t == kind)
                && r.attribute("TargetMode") != Some("External")
        };
        let all = relationships.find_all(&["Relationship"]);
        let targets = all.into_iter().filter(is_kind);
        Ok(targets
            .filter_map(|r| r.attribute("Target"))
            .map(|target| resolve(source, target))
            .collect())
    }

    /// The first part that `source` refers to with the relationship `kind`.
    fn first(&self, source: &str, kind: &str) -> InteropResult<Option<Element>> {
        match self.related(source, kind)?.first() {
            Some(name) => self.part(name),
            None => Ok(None),
        }
    }

    fn read(self) -> InteropResult<(MsWordLegalDocument, ConversionReport)> {
        let main = self.related("", "officeDocument")?.into_iter().next();
        let main = main.ok_or_else(|| {
            InteropError::ParseError("this is no Office document: it has no main part".into())
        })?;
        let document = self.part(&main)?;
        let body = document
            .as_ref()
            .and_then(|d| d.child("document")?.child("body"))
            .ok_or_else(|| {
                InteropError::ParseError(format!("'{main}' is not the text of a Word document"))
            })?;
        let mut reader = Reader {
            headings: headings(self.first(&main, "styles")?.as_ref()),
            stores: self.stores(&main)?,
            ..Reader::default()
        };
        reader.report = ConversionReport::new(LegalFormat::MsWordLegal, LegalFormat::Legalis);
        reader.note_what_is_not_read(body);
        reader.blocks(body);
        let metadata = self.metadata()?;
        Ok(reader.finish(metadata))
    }

    /// The custom XML parts, by the id that controls refer to.
    fn stores(&self, main: &str) -> InteropResult<HashMap<String, Element>> {
        let mut stores = HashMap::new();
        for name in self.related(main, "customXml")? {
            let id = self.first(&name, "customXmlProps")?.and_then(|p| {
                Some(
                    p.child("datastoreItem")?
                        .attribute("itemID")?
                        .to_uppercase(),
                )
            });
            if let Some((id, content)) = id.zip(self.part(&name)?) {
                stores.insert(id, content);
            }
        }
        Ok(stores)
    }

    fn metadata(&self) -> InteropResult<MsWordMetadata> {
        let core = self.first("", "core-properties")?.unwrap_or_default();
        let custom = self.first("", "custom-properties")?.unwrap_or_default();
        let text = |name: &str| core.text_of(name).unwrap_or_default();
        // `Document Type`, `DocumentType` and `document_type` are the same.
        let plain = |name: &str| {
            let letters = name.chars().filter(|c| c.is_alphanumeric());
            letters.collect::<String>().to_lowercase()
        };
        let property = |name: &str| {
            let all = custom.find_all(&["property"]);
            let mut named = all
                .iter()
                .filter(|p| p.attribute("name").map(plain).as_deref() == Some(name));
            named.next().map(|p| p.text()).filter(|t| !t.is_empty())
        };
        Ok(MsWordMetadata {
            title: text("title"),
            document_type: property("documenttype").unwrap_or_else(|| text("category")),
            version: Some(text("version"))
                .filter(|v| !v.is_empty())
                .or_else(|| property("version"))
                .unwrap_or_default(),
            author: text("creator"),
            created: text("created"),
            modified: text("modified"),
            jurisdiction: property("jurisdiction"),
        })
    }
}

/// The styles that make a paragraph a heading or the title.
fn headings(styles: Option<&Element>) -> HashSet<String> {
    let styles = styles.map(|s| s.find_all(&["style"])).unwrap_or_default();
    let mut found = HashSet::from(["Title".to_string()]);
    let value = |style: &Element, name: &str| {
        style
            .child(name)
            .and_then(|n| n.attribute("val"))
            .map(str::to_string)
    };
    // A style based on a heading is one; the base may come later.
    loop {
        let before = found.len();
        for style in &styles {
            let name = value(style, "name").unwrap_or_default().to_lowercase();
            let is_based =
                value(style, "basedOn").is_some_and(|b| found.contains(&b) && b != "Title");
            if (name.starts_with("heading ") || is_based)
                && let Some(id) = style.attribute("styleId")
            {
                found.insert(id.to_string());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

#[derive(Default)]
struct Reader {
    headings: HashSet<String>,
    stores: HashMap<String, Element>,
    report: ConversionReport,
    sections: Vec<MsWordSection>,
    library: Option<Vec<MsWordClause>>,
    fields: Vec<MsWordField>,
    /// Whether the clauses that follow belong to the library.
    in_library: bool,
    ids: HashSet<String>,
}

/// A content control.
struct Control<'e> {
    properties: Option<&'e Element>,
    content: Option<&'e Element>,
}

impl<'e> Control<'e> {
    fn new(sdt: &'e Element) -> Self {
        Self {
            properties: sdt.child("sdtPr"),
            content: sdt.child("sdtContent"),
        }
    }

    fn property(&self, name: &str) -> Option<&'e Element> {
        self.properties?.child(name)
    }

    fn value(&self, name: &str) -> Option<&'e str> {
        let value = self.property(name)?.attribute("val")?.trim();
        (!value.is_empty()).then_some(value)
    }

    /// Whether what is shown is only a prompt.
    fn is_empty(&self) -> bool {
        self.property("showingPlcHdr").is_some_and(is_on)
    }
}

/// Whether a property that is on or off is on.
fn is_on(property: &Element) -> bool {
    !matches!(property.attribute("val"), Some("0" | "false" | "off"))
}

/// What is not text of the document: deleted and moved text, the second form
/// of a drawing for old programs, and the properties of elements.
fn is_invisible(element: &Element) -> bool {
    element.is(&[
        "del", "moveFrom", "Fallback", "pPr", "rPr", "sdtPr", "sectPr", "tblPr",
    ]) || (element.is(&["r"])
        && element
            .child("rPr")
            .and_then(|p| p.child("vanish"))
            .is_some_and(is_on))
}

/// The visible descendants of `element` called `name`, outermost first.
fn visible<'e>(element: &'e Element, name: &str) -> Vec<&'e Element> {
    let mut found = Vec::new();
    let mut open: Vec<&Element> = vec![element];
    while let Some(outer) = open.pop() {
        let inner: Vec<&Element> = outer.elements().filter(|e| !is_invisible(e)).collect();
        for element in inner.into_iter().rev() {
            open.push(element);
        }
        // `open` is a stack: the next in document order is at its end.
        while let Some(next) = open.pop_if(|e| e.is(&[name])) {
            found.push(next);
        }
    }
    found
}

/// The text of `element`, with a line for each paragraph.
fn text(element: &Element) -> String {
    text_where(element, |_| false)
}

/// The text of `element` without that of the elements to `skip`.
fn text_where(element: &Element, skip: impl Fn(&Element) -> bool) -> String {
    let mut out = String::new();
    let mut open: Vec<&Element> = vec![element];
    let mut paragraphs = 0;
    while let Some(element) = open.pop() {
        if is_invisible(element) || skip(element) {
            continue;
        }
        match element.name.as_str() {
            "t" => out.push_str(&element.raw_text()),
            "tab" => out.push('\t'),
            "br" | "cr" => out.push('\n'),
            "noBreakHyphen" => out.push('-'),
            name => {
                if name == "p" {
                    if paragraphs > 0 {
                        out.push('\n');
                    }
                    paragraphs += 1;
                }
                let at = open.len();
                open.extend(element.elements());
                if let Some(added) = open.get_mut(at..) {
                    added.reverse();
                }
            }
        }
    }
    out
}

/// The part of a text that stands for a number in front of a heading.
fn number(title: &str) -> (&str, &str) {
    let end = title.find(char::is_whitespace).unwrap_or(title.len());
    let (first, rest) = title.split_at(end);
    let is_number = first.starts_with(|c: char| c.is_ascii_digit())
        && first
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == ')')
        && !rest.trim().is_empty();
    if is_number {
        (first.trim_end_matches(['.', ')']), rest.trim())
    } else {
        ("", title)
    }
}

impl Reader {
    fn finish(self, metadata: MsWordMetadata) -> (MsWordLegalDocument, ConversionReport) {
        let document = MsWordLegalDocument {
            metadata,
            sections: self.sections,
            clause_library: self.library,
            fields: Some(self.fields).filter(|f| !f.is_empty()),
        };
        (document, self.report)
    }

    fn section(&mut self, id: Option<&str>, number: &str, title: &str) -> &mut MsWordSection {
        self.in_library = false;
        let n = self.sections.len();
        self.sections.push(MsWordSection {
            id: id.map_or_else(|| format!("section-{}", n + 1), str::to_string),
            title: title.to_string(),
            number: number.to_string(),
            content: String::new(),
            clauses: None,
        });
        &mut self.sections[n]
    }

    /// Names what of the text is decided or left out: a proposal is not
    /// what was agreed, and a footnote can qualify a clause.
    fn note_what_is_not_read(&mut self, body: &Element) {
        let mut found = [false; 4];
        let mut open = vec![body];
        while let Some(element) = open.pop() {
            let kind = match element.name.as_str() {
                "ins" | "del" | "moveFrom" | "moveTo" => Some(0),
                "r" if is_invisible(element) => Some(1),
                "footnoteReference" | "endnoteReference" => Some(2),
                "commentReference" => Some(3),
                _ => None,
            };
            if let Some(found) = kind.and_then(|kind| found.get_mut(kind)) {
                *found = true;
            }
            open.extend(element.elements());
        }
        let notes = [
            "the Word document has tracked changes; it was read as if they were accepted",
            "the Word document has hidden text, which was left out",
            "the footnotes and endnotes of the Word document were not read",
            "the comments of the Word document were not read",
        ];
        for (note, _) in notes.into_iter().zip(found).filter(|(_, found)| *found) {
            self.report.add_unsupported(note);
        }
    }

    /// The section that is being read.
    fn last_section(&mut self) -> &mut MsWordSection {
        if self.sections.is_empty() {
            return self.section(None, "", "");
        }
        let last = self.sections.len() - 1;
        &mut self.sections[last]
    }

    fn add_text(&mut self, text: &str) {
        let text = text.trim_end();
        if text.trim().is_empty() {
            return;
        }
        let content = &mut self.last_section().content;
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(text);
    }

    fn style<'e>(&self, paragraph: &'e Element) -> Option<&'e str> {
        let style = paragraph.child("pPr")?.child("pStyle")?.attribute("val")?;
        self.headings.contains(style).then_some(style)
    }

    fn blocks(&mut self, parent: &Element) {
        for element in parent.elements() {
            if is_invisible(element) {
                continue;
            }
            match element.name.as_str() {
                "p" => self.paragraph(element),
                "sdt" => self.block_control(element),
                _ => self.blocks(element),
            }
        }
    }

    fn paragraph(&mut self, paragraph: &Element) {
        for sdt in visible(paragraph, "sdt") {
            self.field(&Control::new(sdt));
        }
        let text = text(paragraph);
        match self.style(paragraph) {
            // The title is among the properties of the document.
            Some("Title") => {}
            Some(_) if !text.trim().is_empty() => {
                let (number, title) = number(text.trim());
                self.section(None, number, title);
            }
            _ => self.add_text(&text),
        }
    }

    /// A control around whole paragraphs.
    fn block_control(&mut self, sdt: &Element) {
        let control = Control::new(sdt);
        let Some(content) = control.content else {
            return;
        };
        if let Some(kind) = control.value("tag").and_then(|t| t.strip_prefix(OWN)) {
            return self.own(kind, &control, content);
        }
        // A table of contents or a list of sources.
        if control.property("docPartObj").is_some() {
            return;
        }
        if ["date", "checkbox", "dropDownList", "comboBox", "picture"]
            .iter()
            .any(|kind| control.property(kind).is_some())
        {
            self.field(&control);
            return self.add_text(&text(content));
        }
        // Controls around others hold the document together.
        let is_block = |sdt: &&Element| !visible(sdt, "p").is_empty();
        if visible(content, "sdt").iter().any(is_block) {
            return self.blocks(content);
        }
        self.clause(&control, content);
    }

    fn clause(&mut self, control: &Control<'_>, content: &Element) {
        let alias = control.value("alias");
        let tag = control.value("tag");
        let mut heading = None;
        let mut lines = Vec::new();
        for paragraph in visible(content, "p") {
            for sdt in visible(paragraph, "sdt") {
                self.field(&Control::new(sdt));
            }
            let text = text(paragraph);
            if heading.is_none() && self.style(paragraph).is_some() && !text.trim().is_empty() {
                heading = Some(number(text.trim()).1.to_string());
            } else if !text.trim().is_empty() {
                lines.push(text.trim_end().to_string());
            }
        }
        let shown = lines.join("\n");
        let body = self.bound(control, &shown).unwrap_or(shown);
        if control.is_empty() || (body.trim().is_empty() && heading.is_none()) {
            self.report.add_warning(format!(
                "the content control '{}' of the Word document is empty",
                alias.or(tag).unwrap_or_default()
            ));
            return;
        }
        let title = heading
            .or_else(|| alias.map(str::to_string))
            .unwrap_or_else(|| excerpt(&body));
        let names = [alias, tag].into_iter().flatten();
        let kind = names.clone().find_map(|n| Some((n, known_type(n)?)));
        if let Some((name, kind)) = kind.filter(|(name, kind)| !name.eq_ignore_ascii_case(kind)) {
            self.report.add_warning(format!(
                "the content control '{name}' of the Word document was read as a clause of the \
                 type {kind}"
            ));
        }
        let kind = kind.map(|(_, kind)| kind);
        let clause = MsWordClause {
            id: tag
                .map(str::to_string)
                .or_else(|| control.value("id").map(|id| format!("clause-{id}")))
                .unwrap_or_default(),
            clause_type: kind.or(alias).unwrap_or_default().to_string(),
            title,
            text: body,
            // Word does not let anybody delete it.
            required: matches!(
                control.value("lock"),
                Some("sdtLocked" | "sdtContentLocked")
            ),
            condition: None,
            risk_level: None,
        };
        self.add_clause(clause);
    }

    fn add_clause(&mut self, mut clause: MsWordClause) {
        if clause.id.is_empty() {
            clause.id = "clause".to_string();
        }
        let id = clause.id.clone();
        let mut n = 1;
        while !self.ids.insert(clause.id.clone()) {
            n += 1;
            clause.id = format!("{id}-{n}");
        }
        if self.in_library {
            self.library.get_or_insert_default().push(clause);
        } else {
            let section = self.last_section();
            section.clauses.get_or_insert_default().push(clause);
        }
    }

    /// The value that a control shows from a custom XML part. Word puts it
    /// in the place of what the document has.
    fn bound(&mut self, control: &Control<'_>, shown: &str) -> Option<String> {
        let binding = control.property("dataBinding")?;
        let path = binding.attribute("xpath")?;
        let store = binding.attribute("storeItemID").unwrap_or_default();
        let value = self
            .stores
            .get(&store.to_uppercase())
            .and_then(|root| select(root, path));
        if value.is_none() {
            self.report.add_warning(format!(
                "the custom XML of a content control was not found; its text was read: {path}"
            ));
        } else if value.as_deref().map(str::trim) != Some(shown.trim()) {
            self.report.add_warning(format!(
                "the text of a content control is not that of its custom XML, which counts: {path}"
            ));
        }
        value
    }

    /// A control in a paragraph, or one that is no text.
    fn field(&mut self, control: &Control<'_>) {
        let name = control.value("alias").or_else(|| control.value("tag"));
        let kinds = [
            ("date", "Date"),
            ("checkbox", "Boolean"),
            ("dropDownList", "Choice"),
            ("comboBox", "Choice"),
        ];
        if control.property("picture").is_some() {
            return;
        }
        let kind = kinds
            .iter()
            .find(|(kind, _)| control.property(kind).is_some());
        let field_type = kind.map_or("Text", |(_, name)| name);
        let shown = control.content.map(text).unwrap_or_default();
        let value = match control.property("checkbox") {
            Some(checkbox) => {
                let checked = checkbox.child("checked").is_some_and(is_on);
                Some(checked.to_string())
            }
            None => self
                .bound(control, &shown)
                .or_else(|| Some(shown).filter(|_| !control.is_empty()))
                .filter(|v| !v.trim().is_empty()),
        };
        self.fields.push(MsWordField {
            name: name.map_or_else(
                || format!("field-{}", self.fields.len() + 1),
                str::to_string,
            ),
            field_type: field_type.to_string(),
            default_value: value,
            required: matches!(
                control.value("lock"),
                Some("sdtLocked" | "sdtContentLocked")
            ),
            description: None,
        });
    }

    /// A control that this crate wrote: each of its values is in a control
    /// of its own, so that what people change there is what is read.
    fn own(&mut self, kind: &str, control: &Control<'_>, content: &Element) {
        let mut values: HashMap<&str, String> = HashMap::new();
        let mut lost: Vec<String> = text_where(content, |e| {
            e.is(&["sdt"])
                && Control::new(e)
                    .value("tag")
                    .is_some_and(|t| t.starts_with(OWN))
        })
        .split(['\n', ';'])
        .map(|rest| rest.trim().to_string())
        .filter(|rest| !LABELS.contains(&rest.as_str()))
        .collect();
        for sdt in visible(content, "sdt") {
            let inner = Control::new(sdt);
            let name = inner.value("tag").and_then(|t| t.strip_prefix(OWN));
            if let (Some(name), false, Some(content)) = (name, inner.is_empty(), inner.content) {
                let value = text(content);
                match values.entry(name) {
                    Entry::Vacant(entry) => drop(entry.insert(value)),
                    Entry::Occupied(_) => lost.push(value),
                }
            }
        }
        // What is neither of these has its blocks read below.
        if ["library", "section", "field", "clause"].contains(&kind) {
            for lost in lost.iter().filter(|l| !l.trim().is_empty()) {
                self.report.add_unsupported(format!(
                    "text of a {kind} in the Word document that is in none of its content \
                     controls: {}",
                    excerpt(lost)
                ));
            }
        }
        let mut take = |name: &str| values.remove(name).filter(|v| !v.trim().is_empty());
        let mut required = || match take("required").map(|r| r.trim().to_lowercase()).as_deref() {
            Some("yes" | "true") => (true, None),
            Some("no" | "false") | None => (false, None),
            Some(other) => (false, Some(other.to_string())),
        };
        let (required, unclear) = required();
        match kind {
            "library" => {
                self.library.get_or_insert_default();
                self.in_library = true;
            }
            "section" => {
                let (number, title) = (take("number"), take("title"));
                let (number, title) = (number.unwrap_or_default(), title.unwrap_or_default());
                self.section(control.value("alias"), &number, &title);
            }
            "field" => {
                let field = MsWordField {
                    name: take("name").unwrap_or_default(),
                    field_type: take("type").unwrap_or_default(),
                    default_value: take("value"),
                    required,
                    description: take("description"),
                };
                self.fields.push(field);
            }
            "clause" => {
                let clause = MsWordClause {
                    id: take("id").unwrap_or_default(),
                    clause_type: take("type").unwrap_or_default(),
                    title: take("title").unwrap_or_default(),
                    text: take("text").unwrap_or_default(),
                    required,
                    condition: take("condition"),
                    risk_level: take("risk"),
                };
                self.add_clause(clause);
            }
            _ => self.blocks(content),
        }
        if let Some(unclear) = unclear {
            self.report.add_warning(format!(
                "'{}' is neither yes nor no for what is required in the Word document",
                excerpt(&unclear)
            ));
        }
    }
}

/// The value at a path like `/ns0:contract[1]/ns0:rent[1]/@currency`.
fn select(root: &Element, path: &str) -> Option<String> {
    let mut element = root;
    for step in path.trim().strip_prefix('/')?.split('/') {
        let local = |name: &str| name.rsplit(':').next().unwrap_or_default().to_string();
        if let Some(attribute) = step.strip_prefix('@') {
            return element.attribute(&local(attribute)).map(str::to_string);
        }
        let (name, n) = match step.split_once('[') {
            Some((name, n)) => (name, n.strip_suffix(']')?.trim().parse().ok()?),
            None => (step, 1usize),
        };
        let name = local(name);
        if name == "text()" {
            break;
        }
        let mut named = element.elements().filter(|e| e.name == name);
        element = named.nth(n.checked_sub(1)?)?;
    }
    let mut out = String::new();
    let mut open: Vec<&Node> = element.children.iter().rev().collect();
    while let Some(node) = open.pop() {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Element(element) => open.extend(element.children.iter().rev()),
        }
    }
    Some(out)
}
